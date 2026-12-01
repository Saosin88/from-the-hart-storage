//! JWT utility for extracting user identity from pre-verified tokens.
//!
//! **Security Note:** This service uses `jsonwebtoken::dangerous::insecure_decode`
//! to extract the `user_id` claim WITHOUT verifying the JWT signature. This is
//! intentional and safe because:
//!
//! 1. The Cloudflare Worker API Gateway (the sole entry point) validates all JWT
//!    signatures BEFORE forwarding requests to this service.
//! 2. This service is not publicly accessible — all traffic flows through the gateway.
//! 3. Signature verification here would be redundant and add latency.
//!
//! If this service is ever exposed directly, signature verification MUST be added.

use jsonwebtoken::dangerous::insecure_decode;
use serde::{Deserialize, Serialize};

use crate::error::StorageError;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claims {
    pub user_id: String,
    pub exp: Option<i64>,
    pub iat: Option<i64>,
    /// Principal-level capabilities (e.g. `["storage"]`). Absent when the
    /// Principal holds none, per the frozen JWT contract — absent == empty.
    pub entitlements: Option<Vec<String>>,
}

/// Decode the JWT payload from an authorization header into [`Claims`].
///
/// Parse-only: the signature is verified by the Cloudflare Worker API Gateway
/// before the request reaches this service (see the module-level security note).
///
/// # Errors
///
/// Returns [`StorageError::JwtParse`] if the header lacks a `Bearer ` prefix or
/// the payload cannot be decoded.
pub fn extract_claims_from_jwt(auth_header: &str) -> Result<Claims, StorageError> {
    let token = auth_header
        .strip_prefix("Bearer ")
        .ok_or_else(|| StorageError::JwtParse {
            context: "Authorization header must start with 'Bearer '".to_string(),
            source: None,
        })?;

    // SAFETY: token signature verified by Cloudflare Worker API Gateway before reaching this service
    let token_data = insecure_decode::<Claims>(token).map_err(|e| StorageError::JwtParse {
        context: "Failed to decode JWT".to_string(),
        source: Some(anyhow::Error::new(e)),
    })?;

    Ok(token_data.claims)
}

impl Claims {
    /// Exact, case-sensitive check for the `"storage"` entitlement.
    #[must_use]
    pub fn has_storage_entitlement(&self) -> bool {
        self.entitlements
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .any(|entitlement| entitlement == "storage")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use serde_json::json;

    /// Build a JWT-shaped string with a fake signature (parse-only decode ignores it).
    fn make_token(payload: &serde_json::Value) -> String {
        let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256","typ":"JWT"}"#);
        let body = URL_SAFE_NO_PAD.encode(payload.to_string());
        format!("{header}.{body}.fake_signature")
    }

    fn claims_with(entitlements: Option<Vec<String>>) -> Claims {
        Claims {
            user_id: "test-user-123".to_string(),
            exp: None,
            iat: None,
            entitlements,
        }
    }

    // ---- extract_claims_from_jwt ----

    #[test]
    fn test_extract_claims_all_fields_populated() {
        let token = make_token(&json!({
            "user_id": "test-user-123",
            "exp": 9_999_999_999i64,
            "iat": 1_700_000_000i64,
            "entitlements": ["storage"]
        }));

        let claims = extract_claims_from_jwt(&format!("Bearer {token}")).unwrap();

        assert_eq!(claims.user_id, "test-user-123");
        assert_eq!(claims.exp, Some(9_999_999_999));
        assert_eq!(claims.iat, Some(1_700_000_000));
        assert_eq!(claims.entitlements, Some(vec!["storage".to_string()]));
    }

    #[test]
    fn test_extract_claims_absent_entitlements_is_none() {
        let token = make_token(&json!({
            "user_id": "test-user-123",
            "exp": 9_999_999_999i64
        }));

        let claims = extract_claims_from_jwt(&format!("Bearer {token}")).unwrap();

        assert_eq!(claims.entitlements, None);
    }

    #[test]
    fn test_extract_claims_missing_bearer_prefix() {
        let token = make_token(&json!({"user_id": "test-user-123"}));

        let result = extract_claims_from_jwt(&token);

        assert!(matches!(result, Err(StorageError::JwtParse { .. })));
    }

    #[test]
    fn test_extract_claims_lowercase_bearer_is_rejected() {
        let token = make_token(&json!({"user_id": "test-user-123"}));

        let result = extract_claims_from_jwt(&format!("bearer {token}"));

        assert!(matches!(result, Err(StorageError::JwtParse { .. })));
    }

    #[test]
    fn test_extract_claims_invalid_jwt() {
        let result = extract_claims_from_jwt("Bearer invalid.jwt.token");

        assert!(matches!(result, Err(StorageError::JwtParse { .. })));
    }

    #[test]
    fn test_extract_claims_wrong_typed_entitlements_fails_decode() {
        let payloads = [
            json!({"user_id": "u", "entitlements": {"storage": true}}),
            json!({"user_id": "u", "entitlements": "storage"}),
            json!({"user_id": "u", "entitlements": [123]}),
            json!({"user_id": "u", "entitlements": ["storage", null]}),
        ];

        for payload in payloads {
            let token = make_token(&payload);
            let result = extract_claims_from_jwt(&format!("Bearer {token}"));
            assert!(
                matches!(result, Err(StorageError::JwtParse { .. })),
                "expected JwtParse for payload {payload}"
            );
        }
    }

    // ---- Claims::has_storage_entitlement ----

    #[test]
    fn test_has_storage_entitlement_absent_is_false() {
        assert!(!claims_with(None).has_storage_entitlement());
    }

    #[test]
    fn test_has_storage_entitlement_empty_is_false() {
        assert!(!claims_with(Some(vec![])).has_storage_entitlement());
    }

    #[test]
    fn test_has_storage_entitlement_other_is_false() {
        assert!(!claims_with(Some(vec!["other".to_string()])).has_storage_entitlement());
    }

    #[test]
    fn test_has_storage_entitlement_exact_match_is_true() {
        assert!(claims_with(Some(vec!["storage".to_string()])).has_storage_entitlement());
    }

    #[test]
    fn test_has_storage_entitlement_with_other_values_is_true() {
        assert!(
            claims_with(Some(vec!["other".to_string(), "storage".to_string()]))
                .has_storage_entitlement()
        );
    }

    #[test]
    fn test_has_storage_entitlement_near_misses_are_false() {
        for value in ["storagex", "Storage", "STORAGE", "storage ", " storage"] {
            assert!(
                !claims_with(Some(vec![value.to_string()])).has_storage_entitlement(),
                "expected false for {value:?}"
            );
        }
    }

    // ---- NFR-06: no token material in error payloads ----

    #[test]
    fn test_jwt_parse_error_does_not_leak_token() {
        let token = make_token(&json!({"user_id": "test-user-123"}));
        let result =
            extract_claims_from_jwt(&format!("Bearer {token}")).map_err(|e| format!("{e:?}"));

        // Valid token decodes; the leak check applies to the failure paths below.
        assert!(result.is_ok());

        let err = extract_claims_from_jwt("Bearer not.a.jwt")
            .map_err(|e| format!("{e:?} {e}"))
            .unwrap_err();
        assert!(
            !err.contains("not.a.jwt"),
            "error must not contain token bytes: {err}"
        );

        let err = extract_claims_from_jwt(&token)
            .map_err(|e| format!("{e:?} {e}"))
            .unwrap_err();
        assert!(
            !err.contains(&token),
            "error must not contain token bytes: {err}"
        );
    }
}

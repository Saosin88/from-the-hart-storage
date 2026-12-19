//! JWT claims extraction from gateway-verified tokens.
//!
//! Parse-only (`insecure_decode`): the API Gateway verifies signatures upstream.
//! If this service is ever exposed directly, add verification.

use jsonwebtoken::dangerous::insecure_decode;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use crate::error::StorageError;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claims {
    /// Identity ID (UUID) the Principal is acting as. Required — a token without
    /// it cannot be keyed to any Identity, so decode fails (401, not 403).
    pub acting_identity: String,
    /// Identity ID → role strings. Absent == empty, which fails closed as "not owner".
    #[serde(default)]
    pub identities: HashMap<String, Vec<String>>,
    pub exp: Option<i64>,
    pub iat: Option<i64>,
    /// Principal-level capabilities (e.g. `["storage"]`). Absent == empty.
    pub entitlements: Option<Vec<String>>,
    /// Firebase UID (Principal ID) — logging only; authorization never reads it.
    #[serde(default)]
    pub sub: Option<String>,
}

/// Decode an authorization header into [`Claims`]. Parse-only — signature verified by the gateway.
pub fn extract_claims_from_jwt(auth_header: &str) -> Result<Claims, StorageError> {
    let token = auth_header
        .strip_prefix("Bearer ")
        .ok_or_else(|| StorageError::JwtParse {
            context: "Authorization header must start with 'Bearer '".to_string(),
            source: None,
        })?;

    // gateway verified the signature upstream
    let token_data = insecure_decode::<Claims>(token).map_err(|e| StorageError::JwtParse {
        context: "Failed to decode JWT".to_string(),
        source: Some(anyhow::Error::new(e)),
    })?;

    Ok(token_data.claims)
}

impl Claims {
    /// The Identity ID this Principal is acting as.
    #[must_use]
    pub fn acting_identity(&self) -> &str {
        &self.acting_identity
    }

    /// True only when `identity_id` carries the exact, case-sensitive `"owner"` role.
    #[must_use]
    pub fn is_owner_of(&self, identity_id: &str) -> bool {
        self.identities
            .get(identity_id)
            .is_some_and(|roles| roles.iter().any(|role| role == "owner"))
    }

    /// Exact, case-sensitive check for the `"storage"` entitlement.
    #[must_use]
    pub fn has_storage_entitlement(&self) -> bool {
        self.entitlements
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .any(|entitlement| entitlement == "storage")
    }

    /// The Principal's Firebase UID — logging only; never used for authorization.
    #[must_use]
    pub fn sub(&self) -> Option<&str> {
        self.sub.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use serde_json::json;

    const IDENTITY_A: &str = "550e8400-e29b-41d4-a716-446655440000";
    const IDENTITY_B: &str = "6ba7b810-9dad-11d1-80b4-00c04fd430c8";

    /// Build a JWT-shaped string with a fake signature (parse-only decode ignores it).
    fn make_token(payload: &serde_json::Value) -> String {
        let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256","typ":"JWT"}"#);
        let body = URL_SAFE_NO_PAD.encode(payload.to_string());
        format!("{header}.{body}.fake_signature")
    }

    fn claims_with_roles(
        acting_identity: &str,
        roles: &[&str],
        entitlements: Option<Vec<String>>,
    ) -> Claims {
        Claims {
            acting_identity: acting_identity.to_string(),
            identities: if roles.is_empty() {
                HashMap::new()
            } else {
                HashMap::from([(
                    acting_identity.to_string(),
                    roles.iter().map(ToString::to_string).collect(),
                )])
            },
            exp: None,
            iat: None,
            entitlements,
            sub: None,
        }
    }

    fn owner_claims() -> Claims {
        claims_with_roles(IDENTITY_A, &["owner"], Some(vec!["storage".to_string()]))
    }

    // ---- extract_claims_from_jwt (AC-01..AC-03) ----

    #[test]
    fn test_extract_claims_all_fields_populated() {
        let token = make_token(&json!({
            "acting_identity": IDENTITY_A,
            "identities": { IDENTITY_A: ["owner"] },
            "exp": 9_999_999_999i64,
            "iat": 1_700_000_000i64,
            "entitlements": ["storage"]
        }));

        let claims = extract_claims_from_jwt(&format!("Bearer {token}")).unwrap();

        assert_eq!(claims.acting_identity, IDENTITY_A);
        assert_eq!(
            claims.identities,
            HashMap::from([(IDENTITY_A.to_string(), vec!["owner".to_string()])])
        );
        assert_eq!(claims.exp, Some(9_999_999_999));
        assert_eq!(claims.iat, Some(1_700_000_000));
        assert_eq!(claims.entitlements, Some(vec!["storage".to_string()]));
    }

    #[test]
    fn test_extract_claims_missing_acting_identity_is_error() {
        let token = make_token(&json!({
            "identities": { IDENTITY_A: ["owner"] },
            "entitlements": ["storage"]
        }));

        let result = extract_claims_from_jwt(&format!("Bearer {token}"));

        assert!(matches!(result, Err(StorageError::JwtParse { .. })));
    }

    #[test]
    fn test_extract_claims_absent_identities_is_empty_map() {
        let token = make_token(&json!({"acting_identity": IDENTITY_A}));

        let claims = extract_claims_from_jwt(&format!("Bearer {token}")).unwrap();

        assert!(claims.identities.is_empty());
    }

    #[test]
    fn test_extract_claims_identities_with_extra_keys_decodes() {
        let token = make_token(&json!({
            "acting_identity": IDENTITY_A,
            "identities": { IDENTITY_A: ["owner"], IDENTITY_B: ["viewer"] }
        }));

        let claims = extract_claims_from_jwt(&format!("Bearer {token}")).unwrap();

        assert_eq!(claims.identities.len(), 2);
        assert_eq!(claims.identities[IDENTITY_B], vec!["viewer".to_string()]);
    }

    #[test]
    fn test_extract_claims_wrong_typed_identities_fails_decode() {
        let payloads = [
            json!({"acting_identity": IDENTITY_A, "identities": { IDENTITY_A: "owner" }}),
            json!({"acting_identity": IDENTITY_A, "identities": ["owner"]}),
            json!({"acting_identity": IDENTITY_A, "identities": "owner"}),
            json!({"acting_identity": IDENTITY_A, "identities": { IDENTITY_A: [1] }}),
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

    #[test]
    fn test_extract_claims_absent_exp_and_iat_decode() {
        // parse-only trust model: expiry is parsed, never enforced by Storage
        let token = make_token(&json!({
            "acting_identity": IDENTITY_A,
            "identities": { IDENTITY_A: ["owner"] },
            "entitlements": ["storage"]
        }));

        let claims = extract_claims_from_jwt(&format!("Bearer {token}")).unwrap();

        assert_eq!(claims.exp, None);
        assert_eq!(claims.iat, None);
        assert!(claims.has_storage_entitlement());
    }

    #[test]
    fn test_extract_claims_absent_entitlements_is_none() {
        let token = make_token(&json!({
            "acting_identity": IDENTITY_A,
            "exp": 9_999_999_999i64
        }));

        let claims = extract_claims_from_jwt(&format!("Bearer {token}")).unwrap();

        assert_eq!(claims.entitlements, None);
    }

    #[test]
    fn test_extract_claims_missing_bearer_prefix() {
        let token = make_token(&json!({"acting_identity": IDENTITY_A}));

        let result = extract_claims_from_jwt(&token);

        assert!(matches!(result, Err(StorageError::JwtParse { .. })));
    }

    #[test]
    fn test_extract_claims_lowercase_bearer_is_rejected() {
        let token = make_token(&json!({"acting_identity": IDENTITY_A}));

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
            json!({"acting_identity": IDENTITY_A, "entitlements": {"storage": true}}),
            json!({"acting_identity": IDENTITY_A, "entitlements": "storage"}),
            json!({"acting_identity": IDENTITY_A, "entitlements": [123]}),
            json!({"acting_identity": IDENTITY_A, "entitlements": ["storage", null]}),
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

    // ---- Claims::acting_identity (AC-05) ----

    #[test]
    fn test_acting_identity_accessor() {
        assert_eq!(owner_claims().acting_identity(), IDENTITY_A);
    }

    // ---- Claims::is_owner_of (AC-04) ----

    #[test]
    fn test_is_owner_of_true_for_owner_role() {
        assert!(owner_claims().is_owner_of(IDENTITY_A));
    }

    #[test]
    fn test_is_owner_of_false_for_other_identity() {
        assert!(!owner_claims().is_owner_of(IDENTITY_B));
    }

    #[test]
    fn test_is_owner_of_false_when_identities_absent() {
        let claims = claims_with_roles(IDENTITY_A, &[], Some(vec!["storage".to_string()]));

        assert!(!claims.is_owner_of(IDENTITY_A));
    }

    #[test]
    fn test_is_owner_of_false_for_non_owner_roles() {
        for roles in [&["viewer"][..], &["admin"][..], &[][..]] {
            let claims = claims_with_roles(IDENTITY_A, roles, None);
            assert!(
                !claims.is_owner_of(IDENTITY_A),
                "expected not owner for roles {roles:?}"
            );
        }
    }

    #[test]
    fn test_is_owner_of_near_miss_roles_are_not_owner() {
        for role in ["Owner", "OWNER", "owner ", " owner", "owners"] {
            let claims = claims_with_roles(IDENTITY_A, &[role], None);
            assert!(
                !claims.is_owner_of(IDENTITY_A),
                "expected not owner for {role:?}"
            );
        }
    }

    #[test]
    fn test_is_owner_of_near_miss_identity_keys_are_not_owner() {
        let claims = claims_with_roles(IDENTITY_A, &["owner"], None);

        for key in [IDENTITY_B, "", "550E8400-E29B-41D4-A716-446655440000"] {
            assert!(
                !claims.is_owner_of(key),
                "expected not owner for key {key:?}"
            );
        }
    }

    #[test]
    fn test_is_owner_of_true_when_owner_among_several_roles() {
        let claims = claims_with_roles(IDENTITY_A, &["viewer", "owner"], None);

        assert!(claims.is_owner_of(IDENTITY_A));
    }

    // ---- Claims::has_storage_entitlement ----

    fn claims_with(entitlements: Option<Vec<String>>) -> Claims {
        claims_with_roles(IDENTITY_A, &["owner"], entitlements)
    }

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
        let token = make_token(&json!({"acting_identity": IDENTITY_A}));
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

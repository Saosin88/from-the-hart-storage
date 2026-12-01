//! Entitlement gate: the authoritative, fail-closed authorization boundary for
//! every protected Storage route.
//!
//! [`entitlement_gate`] decodes the JWT once, checks the `"storage"` entitlement,
//! and hands the decoded [`Claims`] to handlers through request extensions.
//! [`StorageUser`] reads that extension back, so handlers never re-decode.

use crate::{
    handler::http::error::HttpError,
    utils::jwt::{Claims, extract_claims_from_jwt},
};
use axum::{
    extract::{FromRequestParts, Request},
    http::request::Parts,
    middleware::Next,
    response::Response,
};

/// The header in which the gateway forwards the end-user JWT.
pub const AUTHORIZATION_HEADER: &str = "X-From-The-Hart-Authorization";

/// The gate. Applied via `route_layer` to the protected sub-router only.
///
/// Fails closed: a missing header, an undecodable token, or the absence of the
/// `"storage"` entitlement all short-circuit before the handler runs.
///
/// # Errors
///
/// Returns `401` if the header is missing or the token cannot be decoded, and
/// `403` if the entitlement is missing.
pub async fn entitlement_gate(mut request: Request, next: Next) -> Result<Response, HttpError> {
    let header = request
        .headers()
        .get(AUTHORIZATION_HEADER)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(HttpError::unauthorized)?;

    let claims = extract_claims_from_jwt(header)?;

    if !claims.has_storage_entitlement() {
        tracing::warn!(
            user_id = %claims.user_id,
            path = %request.uri().path(),
            "Denied: 'storage' entitlement missing"
        );
        return Err(HttpError::forbidden());
    }

    // Single decode: handlers read these claims, never the raw header.
    request.extensions_mut().insert(claims);
    Ok(next.run(request).await)
}

/// The authenticated Principal's `user_id`, produced after the gate has passed.
#[derive(Debug, Clone)]
pub struct StorageUser(pub String);

impl<S: Send + Sync> FromRequestParts<S> for StorageUser {
    type Rejection = HttpError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let claims = parts.extensions.get::<Claims>().ok_or_else(|| {
            tracing::error!("StorageUser extracted without Claims in request extensions");
            HttpError::unauthorized()
        })?;

        Ok(Self(claims.user_id.clone()))
    }
}

/// Allows `StorageUser` to appear in `aide`'s `api_route` handlers.
/// Documentation for it is intentionally empty — the 401/403 responses are
/// documented per-route.
impl aide::OperationInput for StorageUser {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::StorageError;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};

    fn parts_with(claims: Option<Claims>) -> Parts {
        let mut request = Request::builder()
            .uri("/storage/access")
            .body(Body::empty())
            .unwrap();
        if let Some(claims) = claims {
            request.extensions_mut().insert(claims);
        }
        request.into_parts().0
    }

    fn claims(user_id: &str) -> Claims {
        Claims {
            user_id: user_id.to_string(),
            exp: None,
            iat: None,
            entitlements: Some(vec!["storage".to_string()]),
        }
    }

    #[tokio::test]
    async fn test_storage_user_reads_claims_from_extensions() {
        let mut parts = parts_with(Some(claims("user-1")));

        let user = StorageUser::from_request_parts(&mut parts, &())
            .await
            .unwrap();

        assert_eq!(user.0, "user-1");
    }

    #[tokio::test]
    async fn test_storage_user_missing_extension_is_unauthorized() {
        let mut parts = parts_with(None);

        let error = StorageUser::from_request_parts(&mut parts, &())
            .await
            .unwrap_err();

        assert_eq!(error.status, StatusCode::UNAUTHORIZED);
        assert_eq!(error.response.error.code, "UNAUTHORIZED");
    }

    #[test]
    fn test_unauthorized_shape_matches_jwt_parse_mapping() {
        let from_jwt_parse = HttpError::from(StorageError::JwtParse {
            context: "x".to_string(),
            source: Some(anyhow::anyhow!("bad token")),
        });

        assert_eq!(
            serde_json::to_string(&HttpError::unauthorized().response).unwrap(),
            serde_json::to_string(&from_jwt_parse.response).unwrap()
        );
    }
}

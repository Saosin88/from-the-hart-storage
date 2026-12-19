//! Fail-closed `"storage"` entitlement gate for protected routes.
//! Decodes the JWT once and hands [`Claims`] to handlers via request extensions.

use crate::{
    handler::http::{
        correlation::{CorrelationId, RequestContext},
        error::HttpError,
    },
    repository::telemetry::new_correlation_id,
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

/// Fail-closed gate (route_layer on protected sub-router): missing header/bad
/// token → 401, no `"storage"` entitlement → 403.
pub async fn entitlement_gate(mut request: Request, next: Next) -> Result<Response, HttpError> {
    let header = request
        .headers()
        .get(AUTHORIZATION_HEADER)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| {
            tracing::error!(
                reason = "missing authorization header",
                "Authentication failed"
            );
            HttpError::unauthorized()
        })?;

    let claims = extract_claims_from_jwt(header).inspect_err(|error| {
        tracing::error!(%error, "Authentication failed: invalid token");
    })?;

    // `sub` is read for logging only; authorization stays keyed on acting_identity.
    let principal_id = claims.sub().map(str::to_string);
    let correlation_id = request
        .extensions()
        .get::<CorrelationId>()
        .map(|id| id.0.clone())
        .unwrap_or_else(new_correlation_id);

    let span = tracing::Span::current();
    if let Some(principal_id) = &principal_id {
        span.record("principal_id", principal_id.as_str());
    }
    span.record("identity_id", claims.acting_identity());

    request.extensions_mut().insert(RequestContext {
        correlation_id,
        principal_id: principal_id.clone(),
        identity_id: claims.acting_identity().to_string(),
    });

    if !claims.has_storage_entitlement() {
        tracing::warn!(
            acting_identity = %claims.acting_identity(),
            reason = "missing storage entitlement",
            path = %request.uri().path(),
            "Denied: 'storage' entitlement missing"
        );
        return Err(HttpError::forbidden());
    }

    // Single decode: handlers read these claims, never the raw header.
    request.extensions_mut().insert(claims);
    Ok(next.run(request).await)
}

/// The acting Identity ID, produced after the gate and the owner-role check have passed.
#[derive(Debug, Clone)]
pub struct StorageUser(pub String);

impl<S: Send + Sync> FromRequestParts<S> for StorageUser {
    type Rejection = HttpError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let claims = parts.extensions.get::<Claims>().ok_or_else(|| {
            tracing::error!("StorageUser extracted without Claims in request extensions");
            HttpError::unauthorized()
        })?;

        // Fail closed: a Principal acting as an Identity it does not own is denied.
        if !claims.is_owner_of(claims.acting_identity()) {
            tracing::warn!(
                acting_identity = %claims.acting_identity(),
                path = %parts.uri.path(),
                "Denied: Principal is not an owner of the acting Identity"
            );
            return Err(HttpError::forbidden());
        }

        Ok(Self(claims.acting_identity.clone()))
    }
}

// Required for `StorageUser` to be used in `api_route` handlers.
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

    const IDENTITY_A: &str = "550e8400-e29b-41d4-a716-446655440000";
    const IDENTITY_B: &str = "6ba7b810-9dad-11d1-80b4-00c04fd430c8";

    fn claims(acting_identity: &str, roles: &[&str]) -> Claims {
        Claims {
            acting_identity: acting_identity.to_string(),
            identities: if roles.is_empty() {
                std::collections::HashMap::new()
            } else {
                std::collections::HashMap::from([(
                    acting_identity.to_string(),
                    roles.iter().map(ToString::to_string).collect(),
                )])
            },
            exp: None,
            iat: None,
            entitlements: Some(vec!["storage".to_string()]),
            sub: None,
        }
    }

    #[tokio::test]
    async fn test_storage_user_yields_acting_identity_for_owner() {
        let mut parts = parts_with(Some(claims(IDENTITY_A, &["owner"])));

        let user = StorageUser::from_request_parts(&mut parts, &())
            .await
            .unwrap();

        assert_eq!(user.0, IDENTITY_A);
    }

    #[tokio::test]
    async fn test_storage_user_non_owner_is_forbidden() {
        // acting identity not a key in `identities` at all
        let mut parts = parts_with(Some(Claims {
            acting_identity: IDENTITY_A.to_string(),
            identities: std::collections::HashMap::from([(
                IDENTITY_B.to_string(),
                vec!["owner".to_string()],
            )]),
            exp: None,
            iat: None,
            entitlements: Some(vec!["storage".to_string()]),
            sub: None,
        }));

        let error = StorageUser::from_request_parts(&mut parts, &())
            .await
            .unwrap_err();

        assert_eq!(error.status, StatusCode::FORBIDDEN);
        assert_eq!(error.response.error.code, "FORBIDDEN");
    }

    #[tokio::test]
    async fn test_storage_user_without_owner_role_is_forbidden() {
        for roles in [&["viewer"][..], &["admin"][..], &[][..]] {
            let mut parts = parts_with(Some(claims(IDENTITY_A, roles)));

            let error = StorageUser::from_request_parts(&mut parts, &())
                .await
                .unwrap_err();

            assert_eq!(
                error.status,
                StatusCode::FORBIDDEN,
                "expected 403 for roles {roles:?}"
            );
        }
    }

    #[tokio::test]
    async fn test_storage_user_near_miss_owner_role_is_forbidden() {
        for role in ["Owner", "OWNER", "owner "] {
            let mut parts = parts_with(Some(claims(IDENTITY_A, &[role])));

            let error = StorageUser::from_request_parts(&mut parts, &())
                .await
                .unwrap_err();

            assert_eq!(
                error.status,
                StatusCode::FORBIDDEN,
                "expected 403 for role {role:?}"
            );
        }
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

        let mut unauthorized = HttpError::unauthorized().response.error;
        unauthorized.request_id = "normalized".to_string();
        let mut mapped = from_jwt_parse.response.error;
        mapped.request_id = "normalized".to_string();

        assert_eq!(unauthorized, mapped);
    }
}

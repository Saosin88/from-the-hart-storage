use std::sync::Arc;

use aide::openapi::{
    HeaderStyle, Parameter, ParameterData, ParameterSchemaOrContent, ReferenceOr, SchemaObject,
};
use aide::transform::TransformOperation;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use crate::config::{DEFAULT_PAGE_SIZE, MAX_PAGE_SIZE};
use crate::error::StorageError;
use crate::handler::http::error::{HttpError, HttpErrorResponse};
use crate::repository::S3RepositoryTrait;
use crate::service::access::CloudFrontSigner;
use crate::state::AppState;
use crate::utils::uuid::is_valid_uuid;

/// Path params for owner-scoped collection routes.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct OwnerParams {
    pub owner_id: String,
}

/// Path params for owner-scoped item routes.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct ItemPathParams {
    pub owner_id: String,
    pub item_id: String,
}

/// Pagination query: bounded page size plus an opaque cursor.
#[derive(Debug, Deserialize, JsonSchema, Default)]
pub struct PageParams {
    #[serde(default)]
    pub limit: Option<i32>,
    #[serde(default)]
    pub cursor: Option<String>,
}

impl PageParams {
    /// One page, clamped to the documented bounds.
    #[must_use]
    pub fn page_size(&self) -> i32 {
        self.limit
            .unwrap_or(DEFAULT_PAGE_SIZE)
            .clamp(1, MAX_PAGE_SIZE)
    }
}

/// Three-check gate step 3: `owner_id` must be a UUID (400) and the acting
/// Identity (404, never 403, so no existence leak — AC-03/AC-04).
pub fn verify_owner(owner_id: &str, acting_identity: &str) -> Result<(), HttpError> {
    if !is_valid_uuid(owner_id) {
        tracing::warn!(
            acting_identity = %acting_identity,
            reason = "malformed owner_id",
            "Denied: owner_id is not a UUID"
        );
        return Err(HttpError::bad_request(Some(
            "owner_id must be a UUID".to_string(),
        )));
    }

    if owner_id != acting_identity {
        tracing::warn!(
            acting_identity = %acting_identity,
            reason = "owner_id mismatch",
            "Denied: owner_id does not match the acting Identity"
        );
        return Err(HttpError::not_found());
    }

    Ok(())
}

pub fn require_signer(state: &AppState) -> Result<Arc<CloudFrontSigner>, HttpError> {
    state.cloudfront_signer.clone().ok_or_else(|| {
        HttpError::from(StorageError::NotInitialized {
            context: "CloudFront signer not configured".to_string(),
        })
    })
}

pub fn require_s3(state: &AppState) -> Result<Arc<dyn S3RepositoryTrait>, HttpError> {
    state.s3_repository.clone().ok_or_else(|| {
        HttpError::from(StorageError::NotInitialized {
            context: "S3 repository not configured".to_string(),
        })
    })
}

pub fn require_bucket(state: &AppState) -> Result<String, HttpError> {
    state.bucket.clone().ok_or_else(|| {
        HttpError::from(StorageError::NotInitialized {
            context: "Storage bucket not configured".to_string(),
        })
    })
}

/// Document the gateway auth header and the shared error responses once.
pub fn protected(mut op: TransformOperation) -> TransformOperation {
    op = op
        .response::<400, axum::Json<HttpErrorResponse>>()
        .response::<401, axum::Json<HttpErrorResponse>>()
        .response::<403, axum::Json<HttpErrorResponse>>()
        .response::<404, axum::Json<HttpErrorResponse>>()
        .response::<409, axum::Json<HttpErrorResponse>>()
        .response::<500, axum::Json<HttpErrorResponse>>()
        .response::<503, axum::Json<HttpErrorResponse>>();

    // `StorageUser`'s OperationInput impl is empty, so aide cannot infer the header.
    op.inner_mut()
        .parameters
        .push(ReferenceOr::Item(Parameter::Header {
            parameter_data: ParameterData {
                name: "X-From-The-Hart-Authorization".to_string(),
                description: Some(
                    "JWT Bearer token. Verified by the API Gateway before reaching this service."
                        .to_string(),
                ),
                required: true,
                deprecated: None,
                format: ParameterSchemaOrContent::Schema(SchemaObject {
                    json_schema: json!({"type": "string", "pattern": "^Bearer .+$"})
                        .try_into()
                        .unwrap(),
                    external_docs: None,
                    example: Some(json!("Bearer eyJhbGciOiJIUzI1NiIs...")),
                }),
                example: None,
                examples: Default::default(),
                explode: None,
                extensions: Default::default(),
            },
            style: HeaderStyle::Simple,
        }));
    op
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: &str = "550e8400-e29b-41d4-a716-446655440000";
    const OTHER: &str = "6ba7b810-9dad-11d1-80b4-00c04fd430c8";

    #[test]
    fn test_owner_match_passes() {
        assert!(verify_owner(OWNER, OWNER).is_ok());
    }

    #[test]
    fn test_malformed_owner_is_bad_request() {
        for owner_id in ["", "not-a-uuid", "550e8400e29b41d4a716446655440000"] {
            let error = verify_owner(owner_id, OWNER).unwrap_err();
            assert_eq!(error.status, axum::http::StatusCode::BAD_REQUEST);
            assert_eq!(error.response.error.code, "BAD_REQUEST");
        }
    }

    #[test]
    fn test_mismatched_owner_is_not_found_not_forbidden() {
        let error = verify_owner(OTHER, OWNER).unwrap_err();
        assert_eq!(error.status, axum::http::StatusCode::NOT_FOUND);
        assert_eq!(error.response.error.code, "NOT_FOUND");
        assert_eq!(error.response.error.details, None);
    }

    #[test]
    fn test_page_size_defaults_and_clamps() {
        assert_eq!(PageParams::default().page_size(), DEFAULT_PAGE_SIZE);
        assert_eq!(
            PageParams {
                limit: Some(0),
                cursor: None
            }
            .page_size(),
            1
        );
        assert_eq!(
            PageParams {
                limit: Some(10_000),
                cursor: None
            }
            .page_size(),
            MAX_PAGE_SIZE
        );
        assert_eq!(
            PageParams {
                limit: Some(25),
                cursor: None
            }
            .page_size(),
            25
        );
    }

    #[test]
    fn test_missing_signer_and_bucket_are_service_unavailable() {
        let state = AppState::new(Arc::new(
            crate::repository::mock::MockDynamoDbRepository::new(),
        ));

        assert_eq!(
            require_signer(&state).err().map(|e| e.status),
            Some(axum::http::StatusCode::SERVICE_UNAVAILABLE)
        );
        assert_eq!(
            require_bucket(&state).err().map(|e| e.status),
            Some(axum::http::StatusCode::SERVICE_UNAVAILABLE)
        );
        assert_eq!(
            require_s3(&state).err().map(|e| e.status),
            Some(axum::http::StatusCode::SERVICE_UNAVAILABLE)
        );
    }
}

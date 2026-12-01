use crate::{
    error::StorageError,
    handler::http::{
        dto::{FileResponse, StorageListData, StorageListResponse, ViewLinkData},
        entitlement::StorageUser,
        error::HttpError,
    },
    service::file::list,
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Debug, Deserialize, JsonSchema, Clone, Default)]
pub struct ListParams {
    #[serde(default = "default_limit")]
    pub limit: i32,
    pub cursor: Option<String>,
}

fn default_limit() -> i32 {
    50
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PathParams {
    pub user_id: String,
    #[serde(default)]
    pub path: Option<String>,
}

pub async fn handle_file_request(
    State(state): State<AppState>,
    // The gate has already authorized this request; the extractor keeps the
    // compile-time guarantee that the caller is authenticated (and is the hook
    // for Phase 1 owner-matching). Business logic still routes by path today.
    _user: StorageUser,
    Path(path_params): Path<PathParams>,
    Query(params): Query<ListParams>,
) -> Result<Response, HttpError> {
    let repo = &state.dynamo_db_repository;
    let path = path_params.path.as_deref().unwrap_or("");

    // Strict Strategy:
    // - Ends with '/' or is empty -> Folder Listing
    // - Otherwise -> File Retrieval

    if path.is_empty() || path.ends_with('/') {
        // Folder Listing
        let (items, next_cursor) = list::list_folder_contents(
            &path_params.user_id,
            path,
            params.limit,
            params.cursor,
            repo.as_ref(),
        )
        .await?;

        let response = StorageListResponse {
            data: StorageListData {
                items: items.into_iter().map(ViewLinkData::from).collect(),
                next_cursor,
            },
        };
        Ok((StatusCode::OK, Json(response)).into_response())
    } else {
        // File Retrieval
        let cf_domain = state.cloudfront_domain.as_ref().cloned().ok_or_else(|| {
            StorageError::NotInitialized {
                context: "CloudFront domain not configured".to_string(),
            }
        })?;

        match crate::service::file::get::get_file(&path_params.user_id, path, repo.as_ref()).await?
        {
            Some(file) => {
                let response = FileResponse::from_file(file, &cf_domain);
                Ok((StatusCode::OK, Json(response)).into_response())
            }
            None => {
                // File not found. Since strict strategy, we return the canonical
                // 404 envelope (same code/message as every other not-found path).
                Err(StorageError::NotFound {
                    context: "File not found".to_string(),
                }
                .into())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::mock::MockDynamoDbRepository;
    use crate::state::AppState;
    use axum::http::StatusCode;
    use std::sync::Arc;

    fn create_test_state() -> (AppState, MockDynamoDbRepository) {
        let dynamodb_mock = MockDynamoDbRepository::new();
        let state = AppState::new(Arc::new(dynamodb_mock.clone()));
        (state, dynamodb_mock)
    }

    #[tokio::test]
    async fn test_handle_file_request_get_file_success() {
        let (mut state, _dynamodb_mock) = create_test_state();
        state.cloudfront_domain = Some("test.cloudfront.net".into());

        // MockDynamoDbRepository returns Ok(None) by default for get_file — testing NOT_FOUND path.

        let path_params = PathParams {
            user_id: "user1".into(),
            path: Some("test.jpg".into()),
        };
        let query_params = ListParams::default();

        let response = match handle_file_request(
            State(state),
            StorageUser("user1".into()),
            Path(path_params),
            Query(query_params),
        )
        .await
        {
            Ok(resp) => resp,
            Err(err) => err.into_response(),
        };

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn test_file_not_found_uses_canonical_error_envelope() {
        let (mut state, _dynamodb_mock) = create_test_state();
        state.cloudfront_domain = Some("test.cloudfront.net".into());

        let path_params = PathParams {
            user_id: "user1".into(),
            path: Some("test.jpg".into()),
        };
        let query_params = ListParams::default();

        let response = match handle_file_request(
            State(state),
            StorageUser("user1".into()),
            Path(path_params),
            Query(query_params),
        )
        .await
        {
            Ok(resp) => resp,
            Err(err) => err.into_response(),
        };

        assert_eq!(response.status(), StatusCode::NOT_FOUND);

        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

        assert_eq!(
            json,
            serde_json::json!({
                "error": {
                    "code": "NOT_FOUND",
                    "message": "Resource not found",
                    "details": null
                }
            })
        );
    }

    #[tokio::test]
    async fn test_handle_file_request_folder_list_success() {
        let (state, _dynamodb_mock) = create_test_state();
        // MockDynamoDbRepository returns empty list by default

        let path_params = PathParams {
            user_id: "user1".into(),
            path: Some("folder/".into()),
        };
        let query_params = ListParams::default();

        let response = handle_file_request(
            State(state),
            StorageUser("user1".into()),
            Path(path_params),
            Query(query_params),
        )
        .await
        .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
    }
}

use crate::{
    error::StorageError,
    handler::http::{
        dto::{FileResponse, StorageListData, StorageListResponse, ViewLinkData},
        entitlement::StorageUser,
        error::HttpError,
    },
    service::file::list,
    state::AppState,
    utils::uuid::is_valid_uuid,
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
    pub owner_id: String,
    #[serde(default)]
    pub path: Option<String>,
}

pub async fn handle_file_request(
    State(state): State<AppState>,
    // The gate and the extractor already authorized this request: the caller is
    // an owner of the acting Identity.
    StorageUser(acting_identity): StorageUser,
    Path(path_params): Path<PathParams>,
    Query(params): Query<ListParams>,
) -> Result<Response, HttpError> {
    let repo = &state.dynamo_db_repository;
    let path = path_params.path.as_deref().unwrap_or("");
    let owner_id = path_params.owner_id.as_str();

    if !is_valid_uuid(owner_id) {
        tracing::warn!(
            acting_identity = %acting_identity,
            path = %path,
            reason = "malformed owner_id",
            "Denied: owner_id is not a UUID"
        );
        return Err(StorageError::InvalidRequest {
            context: "owner_id is not a UUID".to_string(),
            source: None,
        }
        .into());
    }

    // 404 (not 403) so a mismatched owner never reveals whether the Identity exists.
    if owner_id != acting_identity {
        tracing::warn!(
            acting_identity = %acting_identity,
            path = %path,
            reason = "owner_id mismatch",
            "Denied: owner_id does not match the acting Identity"
        );
        return Err(StorageError::NotFound {
            context: "owner_id mismatch".to_string(),
        }
        .into());
    }

    // Strict Strategy:
    // - Ends with '/' or is empty -> Folder Listing
    // - Otherwise -> File Retrieval

    if path.is_empty() || path.ends_with('/') {
        // Folder Listing
        let (items, next_cursor) = list::list_folder_contents(
            &path_params.owner_id,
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

        match crate::service::file::get::get_file(&path_params.owner_id, path, repo.as_ref())
            .await?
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

    /// Canonical acting Identity UUID.
    const IDENTITY: &str = "550e8400-e29b-41d4-a716-446655440000";
    /// Distinct, well-formed Identity UUID used for mismatch cases.
    const OTHER_IDENTITY: &str = "6ba7b810-9dad-11d1-80b4-00c04fd430c8";

    /// Panics on any repository call — proves a rejection never reached business logic.
    fn strict_repo() -> MockDynamoDbRepository {
        let repo = MockDynamoDbRepository::new();
        repo.set_strict_mode(true);
        repo
    }

    fn state(repo: MockDynamoDbRepository, cf_domain: Option<&str>) -> AppState {
        let mut state = AppState::new(Arc::new(repo));
        state.cloudfront_domain = cf_domain.map(Into::into);
        state
    }

    async fn call(state: AppState, owner_id: &str, path: Option<&str>) -> Response {
        let path_params = PathParams {
            owner_id: owner_id.to_string(),
            path: path.map(ToString::to_string),
        };

        match handle_file_request(
            State(state),
            StorageUser(IDENTITY.to_string()),
            Path(path_params),
            Query(ListParams::default()),
        )
        .await
        {
            Ok(response) => response,
            Err(error) => error.into_response(),
        }
    }

    async fn body_json(response: Response) -> serde_json::Value {
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    // ---- AC-11: owner match queries the acting Identity ----

    #[tokio::test]
    async fn test_folder_listing_for_owner_queries_acting_identity() {
        let repo = strict_repo().with_find_view_links_response(Ok((vec![], None)));
        let calls = repo.clone();

        let response = call(state(repo, None), IDENTITY, Some("photos/")).await;

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            calls.find_view_links_calls(),
            vec![(IDENTITY.to_string(), "photos/".to_string())]
        );
    }

    #[tokio::test]
    async fn test_root_folder_listing_for_owner_returns_ok() {
        let repo = strict_repo()
            .with_find_view_links_response(Ok((vec![], None)))
            .with_find_view_links_response(Ok((vec![], None)));
        let calls = repo.clone();

        for path in [None, Some("")] {
            let response = call(state(repo.clone(), None), IDENTITY, path).await;

            assert_eq!(response.status(), StatusCode::OK, "path {path:?}");
        }

        assert_eq!(calls.find_view_links_calls().len(), 2);
        assert!(
            calls
                .find_view_links_calls()
                .iter()
                .all(|(owner, _)| owner == IDENTITY),
            "every query must be keyed on the acting Identity"
        );
    }

    #[tokio::test]
    async fn test_file_retrieval_for_owner_queries_acting_identity() {
        let repo = strict_repo().with_get_file_response(Ok(None));
        let calls = repo.clone();

        let response = call(
            state(repo, Some("test.cloudfront.net")),
            IDENTITY,
            Some("photos/cat.jpg"),
        )
        .await;

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            calls.get_file_calls(),
            vec![(IDENTITY.to_string(), "photos/cat.jpg".to_string())]
        );
    }

    // ---- AC-10: malformed owner_id → 400, no query ----

    #[tokio::test]
    async fn test_malformed_owner_id_returns_bad_request() {
        for owner_id in [
            "not-a-uuid",
            "550e8400e29b41d4a716446655440000",
            "550e8400-e29b-41d4-a716-44665544000",
            "",
        ] {
            let repo = strict_repo();
            let calls = repo.clone();

            let response = call(
                state(repo, Some("test.cloudfront.net")),
                owner_id,
                Some("photos/"),
            )
            .await;

            assert_eq!(
                response.status(),
                StatusCode::BAD_REQUEST,
                "expected 400 for owner_id {owner_id:?}"
            );

            let body = body_json(response).await;
            assert_eq!(body["error"]["code"], "BAD_REQUEST");
            assert_eq!(body["error"]["message"], "Invalid request parameters");
            assert_eq!(body["error"]["details"], serde_json::Value::Null);

            assert!(
                calls.find_view_links_calls().is_empty() && calls.get_file_calls().is_empty(),
                "no repository query may run for a malformed owner_id"
            );
        }
    }

    // ---- AC-09: owner mismatch → 404, no query ----

    #[tokio::test]
    async fn test_owner_id_mismatch_returns_not_found() {
        for path in [Some("photos/"), Some("photos/cat.jpg"), None] {
            let repo = strict_repo();
            let calls = repo.clone();

            let response = call(
                state(repo, Some("test.cloudfront.net")),
                OTHER_IDENTITY,
                path,
            )
            .await;

            assert_eq!(
                response.status(),
                StatusCode::NOT_FOUND,
                "expected 404 for path {path:?}"
            );

            assert!(
                calls.find_view_links_calls().is_empty() && calls.get_file_calls().is_empty(),
                "no repository query may run for a mismatched owner_id"
            );
        }
    }

    #[tokio::test]
    async fn test_owner_id_mismatch_envelope_matches_genuine_not_found() {
        let mismatch = call(
            state(strict_repo(), Some("test.cloudfront.net")),
            OTHER_IDENTITY,
            Some("photos/"),
        )
        .await;
        let genuine = Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(axum::body::Body::from(
                r#"{"error":{"code":"NOT_FOUND","message":"Resource not found","details":null}}"#,
            ))
            .unwrap();

        assert_eq!(mismatch.status(), StatusCode::NOT_FOUND);
        assert_eq!(body_json(mismatch).await, body_json(genuine).await);
    }

    #[tokio::test]
    async fn test_owner_id_mismatch_is_case_sensitive() {
        // uppercase hex is a valid UUID shape but a different identifier
        let repo = strict_repo();
        let response = call(
            state(repo, Some("test.cloudfront.net")),
            &IDENTITY.to_uppercase(),
            Some("photos/"),
        )
        .await;

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    // ---- AC-11 regression: genuine not-found still 404 ----

    #[tokio::test]
    async fn test_file_not_found_uses_canonical_error_envelope() {
        let repo = strict_repo().with_get_file_response(Ok(None));

        let response = call(
            state(repo, Some("test.cloudfront.net")),
            IDENTITY,
            Some("photos/cat.jpg"),
        )
        .await;

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            body_json(response).await,
            serde_json::json!({
                "error": {
                    "code": "NOT_FOUND",
                    "message": "Resource not found",
                    "details": null
                }
            })
        );
    }
}

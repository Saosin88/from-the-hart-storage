use crate::{
    handler::http::{
        dto::{CreateFolderRequest, ItemDetail, ItemResponse, SigningContext},
        entitlement::StorageUser,
        error::HttpError,
        support::{protected, require_signer},
    },
    service::folder::create::create_folder,
    state::AppState,
};
use aide::transform::TransformOperation;
use axum::{
    Json,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};

/// `POST /storage/folders` — create a folder (idempotent).
pub async fn create(
    State(state): State<AppState>,
    StorageUser(acting_identity): StorageUser,
    Json(body): Json<CreateFolderRequest>,
) -> Result<Response, HttpError> {
    let folder = create_folder(
        state.dynamo_db_repository.as_ref(),
        &acting_identity,
        body.parent_id.as_deref(),
        &body.name,
    )
    .await?;

    tracing::info!(
        folder = %folder.item_id,
        parent = %folder.parent_id,
        "Folder created"
    );

    let signer = require_signer(&state)?;
    let signing = SigningContext::owner(&signer);

    Ok((
        StatusCode::OK,
        Json(ItemResponse {
            data: ItemDetail::from_item(&folder, Some(&signing)),
        }),
    )
        .into_response())
}

pub fn create_docs(op: TransformOperation) -> TransformOperation {
    protected(op)
        .description(
            "Create a folder in the caller's library (omit `parent_id` for the root).\n\n\
            Idempotent: creating an existing folder returns the existing record. \
            Name uniqueness within a parent is best-effort, not transactional.",
        )
        .summary("Create a folder")
        .tag("Storage")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::mock::MockDynamoDbRepository;
    use crate::service::access::{CloudFrontSigner, tests::VALID_TEST_KEY};
    use std::sync::Arc;

    const OWNER: &str = "550e8400-e29b-41d4-a716-446655440000";

    fn state(repo: MockDynamoDbRepository) -> AppState {
        AppState::new(Arc::new(repo)).with_http(
            Some(Arc::new(
                CloudFrontSigner::new(VALID_TEST_KEY, "K1".to_string(), "example.com".to_string())
                    .unwrap(),
            )),
            None,
        )
    }

    #[tokio::test]
    async fn test_create_root_folder() {
        let repo = MockDynamoDbRepository::new().with_query_children_response(Ok((vec![], None)));

        let response = create(
            State(state(repo.clone())),
            StorageUser(OWNER.to_string()),
            Json(CreateFolderRequest {
                parent_id: None,
                name: "media".to_string(),
            }),
        )
        .await
        .unwrap();

        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();

        assert_eq!(json["data"]["kind"], "FOLDER");
        assert_eq!(json["data"]["media_type"], "Folder");
        assert_eq!(json["data"]["parent_id"], format!("ROOT#{OWNER}"));
        assert_eq!(repo.put_item_calls().len(), 1);
    }

    #[tokio::test]
    async fn test_create_folder_rejects_invalid_name() {
        let repo = MockDynamoDbRepository::new();
        repo.set_strict_mode(true);

        let error = create(
            State(state(repo)),
            StorageUser(OWNER.to_string()),
            Json(CreateFolderRequest {
                parent_id: None,
                name: "a/b".to_string(),
            }),
        )
        .await
        .unwrap_err();

        assert_eq!(error.status, StatusCode::BAD_REQUEST);
    }
}

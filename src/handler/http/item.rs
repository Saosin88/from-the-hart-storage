use crate::{
    handler::http::{
        dto::{ItemDetail, ItemResponse, RenameRequest, SigningContext},
        entitlement::StorageUser,
        error::HttpError,
        support::{
            ItemPathParams, protected, require_bucket, require_s3, require_signer, verify_owner,
        },
    },
    service::file::{
        delete,
        rename::{self, MoveTarget},
    },
    state::AppState,
};
use aide::transform::TransformOperation;
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};

/// `PATCH /storage/{owner_id}/{item_id}` — rename and/or move.
pub async fn update(
    State(state): State<AppState>,
    StorageUser(acting_identity): StorageUser,
    Path(ItemPathParams { owner_id, item_id }): Path<ItemPathParams>,
    Json(body): Json<RenameRequest>,
) -> Result<Response, HttpError> {
    verify_owner(&owner_id, &acting_identity)?;

    if body.to_root() && body.parent_id.is_some() {
        return Err(HttpError::bad_request(Some(
            "move_to_root and parent_id are mutually exclusive".to_string(),
        )));
    }

    let destination = match (body.to_root(), body.parent_id.as_deref()) {
        (true, _) => Some(MoveTarget::Root),
        (false, Some(parent_id)) => Some(MoveTarget::Folder(parent_id)),
        (false, None) => None,
    };

    let item = rename::rename(
        state.dynamo_db_repository.as_ref(),
        &owner_id,
        &item_id,
        body.name.as_deref(),
        destination,
    )
    .await?;

    tracing::info!(
        item = %item.item_id,
        kind = item.kind.as_str(),
        name = %item.name,
        parent_id = %item.parent_id,
        renamed = body.name.is_some(),
        moved = destination.is_some(),
        "Item updated"
    );

    let signer = require_signer(&state)?;
    let signing = SigningContext::owner(&signer);

    Ok((
        StatusCode::OK,
        Json(ItemResponse {
            data: ItemDetail::from_item(&item, Some(&signing)),
        }),
    )
        .into_response())
}

/// `DELETE /storage/{owner_id}/{item_id}` — hard delete (folders must be empty).
pub async fn delete_item(
    State(state): State<AppState>,
    StorageUser(acting_identity): StorageUser,
    Path(ItemPathParams { owner_id, item_id }): Path<ItemPathParams>,
) -> Result<Response, HttpError> {
    verify_owner(&owner_id, &acting_identity)?;

    let bucket = require_bucket(&state)?;
    let s3 = require_s3(&state)?;

    delete::hard_delete(
        state.dynamo_db_repository.as_ref(),
        s3.as_ref(),
        &bucket,
        &owner_id,
        &item_id,
    )
    .await?;

    tracing::info!(item = %item_id, owner = %owner_id, "Item deleted");

    Ok(StatusCode::NO_CONTENT.into_response())
}

pub fn update_docs(op: TransformOperation) -> TransformOperation {
    protected(op)
        .description(
            "Rename and/or move a file or folder.\n\n\
            One DynamoDB write and **zero S3 operations**: the object key is \
            `{owner_id}/{item_id}` and never changes, so this is O(1) regardless \
            of subtree size. Moving a folder into itself or a descendant returns \
            400 (cycle prevention).\n\n\
            Set `move_to_root: true` to move the item to the library root; it is \
            mutually exclusive with `parent_id`.",
        )
        .summary("Rename or move an item")
        .tag("Storage")
}

pub fn delete_item_docs(op: TransformOperation) -> TransformOperation {
    protected(op)
        .description(
            "Permanently delete an item: removes the ITEM (and its index entries) \
            plus the S3 object.\n\n\
            Folders must be empty — a folder with children returns 409 \
            `FOLDER_NOT_EMPTY` (recursive delete is out of scope).\n\n\
            Idempotent: returns 204 whether the item was deleted just now, had \
            already been deleted, or never existed. The delete is safe to retry.",
        )
        .summary("Delete an item")
        .tag("Storage")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::mock::{MockDynamoDbRepository, MockS3Repository};
    use crate::service::access::{CloudFrontSigner, tests::VALID_TEST_KEY};
    use crate::service::models::Item;
    use std::sync::Arc;

    const OWNER: &str = "550e8400-e29b-41d4-a716-446655440000";

    fn state(repo: MockDynamoDbRepository, s3: MockS3Repository) -> AppState {
        AppState::new(Arc::new(repo))
            .with_storage(Arc::new(s3), "bucket".to_string())
            .with_http(
                Some(Arc::new(
                    CloudFrontSigner::new(
                        VALID_TEST_KEY,
                        "K1".to_string(),
                        "example.com".to_string(),
                    )
                    .unwrap(),
                )),
                None,
            )
    }

    fn file() -> Item {
        Item::new_file(
            "i1".into(),
            "f1".into(),
            "cat.jpg".into(),
            OWNER.into(),
            "image/jpeg".into(),
            10,
        )
    }

    #[tokio::test]
    async fn test_update_move_to_root_moves_to_the_owner_root() {
        let repo = MockDynamoDbRepository::new()
            .with_get_item_response(Ok(Some(Item {
                parent_id: "f1".into(),
                ..file()
            })))
            .with_update_item_response(Ok(Item {
                parent_id: format!("ROOT#{OWNER}"),
                ..file()
            }));

        update(
            State(state(repo.clone(), MockS3Repository::new())),
            StorageUser(OWNER.to_string()),
            Path(ItemPathParams {
                owner_id: OWNER.to_string(),
                item_id: "i1".to_string(),
            }),
            Json(RenameRequest {
                name: None,
                parent_id: None,
                move_to_root: Some(true),
            }),
        )
        .await
        .unwrap();

        assert_eq!(
            repo.update_item_calls()[0].2.as_deref(),
            Some(&*format!("ROOT#{OWNER}"))
        );
    }

    #[tokio::test]
    async fn test_update_rejects_move_to_root_with_parent_id() {
        let repo = MockDynamoDbRepository::new();
        repo.set_strict_mode(true);

        let error = update(
            State(state(repo, MockS3Repository::new())),
            StorageUser(OWNER.to_string()),
            Path(ItemPathParams {
                owner_id: OWNER.to_string(),
                item_id: "i1".to_string(),
            }),
            Json(RenameRequest {
                name: None,
                parent_id: Some("f1".to_string()),
                move_to_root: Some(true),
            }),
        )
        .await
        .unwrap_err();

        assert_eq!(error.status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn test_rename_returns_updated_detail() {
        let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(file())));

        let response = update(
            State(state(repo.clone(), MockS3Repository::new())),
            StorageUser(OWNER.to_string()),
            Path(ItemPathParams {
                owner_id: OWNER.to_string(),
                item_id: "i1".to_string(),
            }),
            Json(RenameRequest {
                name: Some("renamed.jpg".to_string()),
                parent_id: None,
                move_to_root: None,
            }),
        )
        .await
        .unwrap();

        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();

        assert_eq!(json["data"]["name"], "renamed.jpg");
        assert_eq!(repo.update_item_calls().len(), 1);
    }

    #[tokio::test]
    async fn test_delete_file_returns_no_content() {
        let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(file())));
        let s3 = MockS3Repository::new();

        let response = delete_item(
            State(state(repo.clone(), s3.clone())),
            StorageUser(OWNER.to_string()),
            Path(ItemPathParams {
                owner_id: OWNER.to_string(),
                item_id: "i1".to_string(),
            }),
        )
        .await
        .unwrap();

        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert_eq!(repo.delete_item_calls(), vec!["i1"]);
        assert_eq!(s3.delete_object_calls().len(), 1);
    }

    #[tokio::test]
    async fn test_delete_non_empty_folder_is_conflict() {
        let repo = MockDynamoDbRepository::new()
            .with_get_item_response(Ok(Some(Item::new_folder(
                "f1".into(),
                format!("ROOT#{OWNER}"),
                "media".into(),
                OWNER.into(),
            ))))
            .with_count_children_response(Ok(2));

        let error = delete_item(
            State(state(repo, MockS3Repository::new())),
            StorageUser(OWNER.to_string()),
            Path(ItemPathParams {
                owner_id: OWNER.to_string(),
                item_id: "f1".to_string(),
            }),
        )
        .await
        .unwrap_err();

        assert_eq!(error.status, StatusCode::CONFLICT);
        assert_eq!(error.response.error.code, "FOLDER_NOT_EMPTY");
    }

    #[tokio::test]
    async fn test_rename_owner_mismatch_is_not_found() {
        let repo = MockDynamoDbRepository::new();
        repo.set_strict_mode(true);

        let error = update(
            State(state(repo, MockS3Repository::new())),
            StorageUser(OWNER.to_string()),
            Path(ItemPathParams {
                owner_id: "6ba7b810-9dad-11d1-80b4-00c04fd430c8".to_string(),
                item_id: "i1".to_string(),
            }),
            Json(RenameRequest {
                name: Some("x.jpg".to_string()),
                parent_id: None,
                move_to_root: None,
            }),
        )
        .await
        .unwrap_err();

        assert_eq!(error.status, StatusCode::NOT_FOUND);
    }
}

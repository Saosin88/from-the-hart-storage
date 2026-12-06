use crate::{
    handler::http::{
        dto::{DataResponse, ItemDetail, ItemResponse, ItemSummary, SigningContext, TimelineData},
        entitlement::StorageUser,
        error::HttpError,
        support::{
            ItemPathParams, OwnerParams, PageParams, protected, require_signer, verify_owner,
        },
    },
    service::file::trash,
    state::AppState,
};
use aide::transform::TransformOperation;
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};

/// `POST /storage/{owner_id}/{item_id}/trash` — soft delete.
pub async fn trash_item(
    State(state): State<AppState>,
    StorageUser(acting_identity): StorageUser,
    Path(ItemPathParams { owner_id, item_id }): Path<ItemPathParams>,
) -> Result<Response, HttpError> {
    verify_owner(&owner_id, &acting_identity)?;

    let item = trash::trash(state.dynamo_db_repository.as_ref(), &owner_id, &item_id).await?;
    respond_with_item(&state, &item)
}

/// `POST /storage/{owner_id}/{item_id}/restore` — undo a soft delete.
pub async fn restore_item(
    State(state): State<AppState>,
    StorageUser(acting_identity): StorageUser,
    Path(ItemPathParams { owner_id, item_id }): Path<ItemPathParams>,
) -> Result<Response, HttpError> {
    verify_owner(&owner_id, &acting_identity)?;

    let item = trash::restore(state.dynamo_db_repository.as_ref(), &owner_id, &item_id).await?;
    respond_with_item(&state, &item)
}

fn respond_with_item(
    state: &AppState,
    item: &crate::service::models::Item,
) -> Result<Response, HttpError> {
    let signer = require_signer(state)?;
    let signing = SigningContext::owner(&signer);

    Ok((
        StatusCode::OK,
        Json(ItemResponse {
            data: ItemDetail::from_item(item, Some(&signing)),
        }),
    )
        .into_response())
}

/// `GET /storage/{owner_id}/trash` — trashed items, newest first.
pub async fn list_trash(
    State(state): State<AppState>,
    StorageUser(acting_identity): StorageUser,
    Path(OwnerParams { owner_id }): Path<OwnerParams>,
    Query(params): Query<PageParams>,
) -> Result<Response, HttpError> {
    verify_owner(&owner_id, &acting_identity)?;

    let signer = require_signer(&state)?;
    let signing = SigningContext::owner(&signer);

    let (items, next_cursor) = trash::list_trash(
        state.dynamo_db_repository.as_ref(),
        &owner_id,
        params.page_size(),
        params.cursor,
    )
    .await?;

    let data = TimelineData {
        items: items
            .iter()
            .map(|item| ItemSummary::from_item(item, &signing))
            .collect(),
        next_cursor,
    };

    Ok((StatusCode::OK, Json(DataResponse { data })).into_response())
}

pub fn trash_item_docs(op: TransformOperation) -> TransformOperation {
    protected(op)
        .description(
            "Move an item to the trash: sets the trash flag and a TTL, and swaps \
            the browse/timeline index keys for the trash index so it disappears \
            from listings immediately.\n\n\
            Restore it with `/restore` before the TTL purges the bytes. Idempotent.",
        )
        .summary("Trash an item")
        .tag("Storage")
}

pub fn restore_item_docs(op: TransformOperation) -> TransformOperation {
    protected(op)
        .description("Restore a trashed item, clearing its TTL. Idempotent for live items.")
        .summary("Restore an item from trash")
        .tag("Storage")
}

pub fn list_trash_docs(op: TransformOperation) -> TransformOperation {
    protected(op)
        .description("List trashed items, newest-deleted first. One sparse-index query per page.")
        .summary("List trashed items")
        .tag("Storage")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::mock::MockDynamoDbRepository;
    use crate::service::access::{CloudFrontSigner, tests::VALID_TEST_KEY};
    use crate::service::models::Item;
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
    async fn test_trash_sets_trashed_state() {
        let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(file())));

        let response = trash_item(
            State(state(repo.clone())),
            StorageUser(OWNER.to_string()),
            Path(ItemPathParams {
                owner_id: OWNER.to_string(),
                item_id: "i1".to_string(),
            }),
        )
        .await
        .unwrap();

        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json["data"]["trash"], true);
        assert_eq!(repo.set_trash_calls().len(), 1);
    }

    #[tokio::test]
    async fn test_restore_clears_trashed_state() {
        let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(Item {
            trash: true,
            ttl: Some(123),
            ..file()
        })));

        restore_item(
            State(state(repo.clone())),
            StorageUser(OWNER.to_string()),
            Path(ItemPathParams {
                owner_id: OWNER.to_string(),
                item_id: "i1".to_string(),
            }),
        )
        .await
        .unwrap();

        assert_eq!(repo.set_trash_calls()[0].1, None);
    }

    #[tokio::test]
    async fn test_list_trash_returns_items() {
        let repo = MockDynamoDbRepository::new().with_query_trash_response(Ok((
            vec![Item {
                trash: true,
                ..file()
            }],
            None,
        )));

        let response = list_trash(
            State(state(repo)),
            StorageUser(OWNER.to_string()),
            Path(OwnerParams {
                owner_id: OWNER.to_string(),
            }),
            Query(PageParams::default()),
        )
        .await
        .unwrap();

        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json["data"]["items"][0]["item_id"], "i1");
    }

    #[tokio::test]
    async fn test_trash_missing_item_is_not_found() {
        let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(None));

        let error = trash_item(
            State(state(repo)),
            StorageUser(OWNER.to_string()),
            Path(ItemPathParams {
                owner_id: OWNER.to_string(),
                item_id: "gone".to_string(),
            }),
        )
        .await
        .unwrap_err();

        assert_eq!(error.status, StatusCode::NOT_FOUND);
    }
}

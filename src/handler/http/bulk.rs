use crate::{
    handler::http::{
        dto::{BulkData, BulkItemResultData, BulkRequest, BulkResponse},
        entitlement::StorageUser,
        error::HttpError,
        support::{protected, require_bucket, require_s3},
    },
    service::file::{
        bulk::{BulkAction, bulk},
        rename::MoveTarget,
    },
    state::AppState,
};
use aide::transform::TransformOperation;
use axum::{
    Json,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};

/// `POST /storage/bulk` — multi-item delete/move with per-item results.
pub async fn bulk_items(
    State(state): State<AppState>,
    StorageUser(acting_identity): StorageUser,
    Json(body): Json<BulkRequest>,
) -> Result<Response, HttpError> {
    let action = BulkAction::parse(&body.action).ok_or_else(|| {
        HttpError::bad_request(Some(
            "action must be 'delete', 'move', 'trash' or 'restore'".to_string(),
        ))
    })?;

    if body.to_root() && body.parent_id.is_some() {
        return Err(HttpError::bad_request(Some(
            "move_to_root and parent_id are mutually exclusive".to_string(),
        )));
    }

    let bucket = require_bucket(&state)?;
    let s3 = require_s3(&state)?;

    let target = match (body.to_root(), body.parent_id.as_deref()) {
        (true, _) => Some(MoveTarget::Root),
        (false, Some(parent_id)) => Some(MoveTarget::Folder(parent_id)),
        (false, None) => None,
    };

    let results = bulk(
        state.dynamo_db_repository.as_ref(),
        s3.as_ref(),
        &bucket,
        &acting_identity,
        action,
        &body.items,
        target,
    )
    .await?;

    let ok = results
        .iter()
        .filter(|result| result.status == "ok")
        .count();
    tracing::info!(
        action = %body.action,
        owner = %acting_identity,
        ok,
        failed = results.len() - ok,
        "Bulk action completed"
    );

    let data = BulkData {
        results: results
            .into_iter()
            .map(|result| BulkItemResultData {
                item_id: result.item_id,
                status: result.status.to_string(),
                error: result.error,
            })
            .collect(),
    };

    Ok((StatusCode::OK, Json(BulkResponse { data })).into_response())
}

pub fn bulk_items_docs(op: TransformOperation) -> TransformOperation {
    protected(op)
        .description(
            "Apply one action (`delete`, `move`, `trash` or `restore`) to up to 25 items.\n\n\
            Every item is reported individually as `{item_id, status, error?}`, so a \
            partial failure is visible and retrying the same request is safe — \
            already-applied items are no-ops. Folders are only deleted when empty.\n\n\
            `move` accepts either `parent_id` (a folder) or `move_to_root: true` \
            (the library root); they are mutually exclusive. `trash` and `restore` \
            ignore any target and are idempotent.",
        )
        .summary("Bulk delete, move, trash or restore")
        .tag("Storage")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::mock::{MockDynamoDbRepository, MockS3Repository};
    use crate::service::models::Item;
    use std::sync::Arc;

    const OWNER: &str = "550e8400-e29b-41d4-a716-446655440000";

    fn state(repo: MockDynamoDbRepository, s3: MockS3Repository) -> AppState {
        AppState::new(Arc::new(repo)).with_storage(Arc::new(s3), "bucket".to_string())
    }

    fn file(id: &str) -> Item {
        Item::new_file(
            id.into(),
            "f1".into(),
            format!("{id}.jpg"),
            OWNER.into(),
            "image/jpeg".into(),
            10,
        )
    }

    #[tokio::test]
    async fn test_bulk_delete_reports_results() {
        let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(file("a"))));

        let response = bulk_items(
            State(state(repo.clone(), MockS3Repository::new())),
            StorageUser(OWNER.to_string()),
            Json(BulkRequest {
                action: "delete".to_string(),
                items: vec!["a".to_string()],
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

        assert_eq!(json["data"]["results"][0]["item_id"], "a");
        assert_eq!(json["data"]["results"][0]["status"], "ok");
        assert!(json["data"]["results"][0].get("error").is_none());
        assert_eq!(repo.delete_items_calls(), vec![vec!["a".to_string()]]);
    }

    #[tokio::test]
    async fn test_unknown_action_is_bad_request() {
        let repo = MockDynamoDbRepository::new();
        repo.set_strict_mode(true);

        let error = bulk_items(
            State(state(repo, MockS3Repository::new())),
            StorageUser(OWNER.to_string()),
            Json(BulkRequest {
                action: "copy".to_string(),
                items: vec!["a".to_string()],
                parent_id: None,
                move_to_root: None,
            }),
        )
        .await
        .unwrap_err();

        assert_eq!(error.status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn test_empty_items_is_bad_request() {
        let repo = MockDynamoDbRepository::new();
        repo.set_strict_mode(true);

        let error = bulk_items(
            State(state(repo, MockS3Repository::new())),
            StorageUser(OWNER.to_string()),
            Json(BulkRequest {
                action: "delete".to_string(),
                items: vec![],
                parent_id: None,
                move_to_root: None,
            }),
        )
        .await
        .unwrap_err();

        assert_eq!(error.status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn test_bulk_trash_reports_results() {
        let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(file("a"))));

        let response = bulk_items(
            State(state(repo.clone(), MockS3Repository::new())),
            StorageUser(OWNER.to_string()),
            Json(BulkRequest {
                action: "trash".to_string(),
                items: vec!["a".to_string()],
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
        assert_eq!(json["data"]["results"][0]["status"], "ok");
        assert_eq!(repo.set_trash_calls().len(), 1);
        assert!(repo.set_trash_calls()[0].1, "trash sets the flag");
    }

    #[tokio::test]
    async fn test_bulk_restore_reports_results() {
        let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(Item {
            trash: true,
            trashed_date: Some(1),
            ..file("a")
        })));

        let response = bulk_items(
            State(state(repo.clone(), MockS3Repository::new())),
            StorageUser(OWNER.to_string()),
            Json(BulkRequest {
                action: "restore".to_string(),
                items: vec!["a".to_string()],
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
        assert_eq!(json["data"]["results"][0]["status"], "ok");
        assert_eq!(repo.set_trash_calls().len(), 1);
        assert!(!repo.set_trash_calls()[0].1, "restore clears the flag");
    }
}

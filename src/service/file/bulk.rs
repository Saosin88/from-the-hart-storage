use crate::config::MAX_BULK_ITEMS;
use crate::error::StorageError;
use crate::repository::{DynamoDbRepositoryTrait, S3RepositoryTrait};
use crate::service::file::rename;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BulkAction {
    Delete,
    Move,
}

impl BulkAction {
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "delete" => Some(BulkAction::Delete),
            "move" => Some(BulkAction::Move),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BulkItemResult {
    pub item_id: String,
    /// `"ok"` or `"failed"`.
    pub status: &'static str,
    pub error: Option<String>,
}

impl BulkItemResult {
    fn ok(item_id: &str) -> Self {
        Self {
            item_id: item_id.to_string(),
            status: "ok",
            error: None,
        }
    }

    fn failed(item_id: &str, error: impl ToString) -> Self {
        Self {
            item_id: item_id.to_string(),
            status: "failed",
            error: Some(error.to_string()),
        }
    }
}

/// Validate the request shape before doing any work.
pub fn validate_batch(item_ids: &[String], parent_id: Option<&str>) -> Result<(), StorageError> {
    if item_ids.is_empty() {
        return Err(StorageError::InvalidRequest {
            context: "items must not be empty".to_string(),
            source: None,
        });
    }
    if item_ids.len() > MAX_BULK_ITEMS {
        return Err(StorageError::InvalidRequest {
            context: format!("at most {MAX_BULK_ITEMS} items per call"),
            source: None,
        });
    }
    if item_ids.iter().any(String::is_empty) {
        return Err(StorageError::InvalidRequest {
            context: "item ids must not be empty".to_string(),
            source: None,
        });
    }
    if parent_id.is_some_and(str::is_empty) {
        return Err(StorageError::InvalidRequest {
            context: "parent_id must not be empty".to_string(),
            source: None,
        });
    }
    Ok(())
}

/// Apply one action to many items, reporting per-item outcomes. Retrying the
/// same request is safe: already-applied items become no-ops (AC-13).
pub async fn bulk(
    repo: &(impl DynamoDbRepositoryTrait + ?Sized),
    s3_repo: &(impl S3RepositoryTrait + ?Sized),
    bucket: &str,
    owner_id: &str,
    action: BulkAction,
    item_ids: &[String],
    parent_id: Option<&str>,
) -> Result<Vec<BulkItemResult>, StorageError> {
    validate_batch(item_ids, parent_id)?;

    if action == BulkAction::Move && parent_id.is_none() {
        return Err(StorageError::InvalidRequest {
            context: "move requires parent_id".to_string(),
            source: None,
        });
    }

    match action {
        BulkAction::Delete => bulk_delete(repo, s3_repo, bucket, owner_id, item_ids).await,
        BulkAction::Move => {
            let parent_id = parent_id.expect("validated above");
            let mut results = Vec::with_capacity(item_ids.len());

            for item_id in item_ids {
                match rename::rename(repo, owner_id, item_id, None, Some(parent_id)).await {
                    Ok(_) => results.push(BulkItemResult::ok(item_id)),
                    Err(e) => results.push(BulkItemResult::failed(item_id, e)),
                }
            }

            Ok(results)
        }
    }
}

async fn bulk_delete(
    repo: &(impl DynamoDbRepositoryTrait + ?Sized),
    s3_repo: &(impl S3RepositoryTrait + ?Sized),
    bucket: &str,
    owner_id: &str,
    item_ids: &[String],
) -> Result<Vec<BulkItemResult>, StorageError> {
    let mut results = Vec::with_capacity(item_ids.len());
    let mut deletable: Vec<String> = Vec::new();

    for item_id in item_ids {
        match repo.get_item(item_id).await? {
            // Already gone: deleting again is a no-op, not an error.
            None => results.push(BulkItemResult::ok(item_id)),
            Some(item) if item.owner_id != owner_id => {
                results.push(BulkItemResult::failed(
                    item_id,
                    StorageError::NotFound {
                        context: format!("item {item_id} not visible to {owner_id}"),
                    },
                ));
            }
            Some(item) if item.is_folder() && repo.count_children(item_id).await? > 0 => {
                results.push(BulkItemResult::failed(
                    item_id,
                    StorageError::FolderNotEmpty {
                        context: format!("folder {item_id} is not empty"),
                    },
                ));
            }
            Some(item) => {
                if !item.is_folder() {
                    s3_repo.delete_object(bucket, &item.s3_key()).await?;
                }
                deletable.push(item_id.clone());
                results.push(BulkItemResult::ok(item_id));
            }
        }
    }

    if !deletable.is_empty() {
        repo.delete_items(&deletable).await?;
    }

    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::mock::{MockDynamoDbRepository, MockS3Repository};
    use crate::service::models::Item;

    const OWNER: &str = "550e8400-e29b-41d4-a716-446655440000";
    const OTHER_OWNER: &str = "6ba7b810-9dad-11d1-80b4-00c04fd430c8";

    fn file(id: &str, owner: &str) -> Item {
        Item::new_file(
            id.into(),
            "f1".into(),
            format!("{id}.jpg"),
            owner.into(),
            "image/jpeg".into(),
            10,
        )
    }

    fn folder(id: &str) -> Item {
        Item::new_folder(
            id.into(),
            Item::root_parent_id(OWNER),
            id.into(),
            OWNER.into(),
        )
    }

    #[tokio::test]
    async fn test_bulk_delete_reports_per_item_and_batches_removals() {
        let ddb = MockDynamoDbRepository::new()
            .with_get_item_response(Ok(Some(file("a", OWNER))))
            .with_get_item_response(Ok(Some(file("b", OTHER_OWNER))))
            .with_get_item_response(Ok(None));
        let s3 = MockS3Repository::new();

        let results = bulk(
            &ddb,
            &s3,
            "bucket",
            OWNER,
            BulkAction::Delete,
            &["a".into(), "b".into(), "gone".into()],
            None,
        )
        .await
        .unwrap();

        assert_eq!(results[0].status, "ok");
        assert_eq!(results[1].status, "failed");
        assert!(results[1].error.as_deref().unwrap().contains("not found"));
        assert_eq!(results[2].status, "ok", "already deleted is a no-op");
        assert_eq!(ddb.delete_items_calls(), vec![vec!["a".to_string()]]);
        assert_eq!(s3.delete_object_calls().len(), 1);
    }

    #[tokio::test]
    async fn test_bulk_delete_reports_non_empty_folder_as_failure() {
        let ddb = MockDynamoDbRepository::new()
            .with_get_item_response(Ok(Some(folder("f1"))))
            .with_count_children_response(Ok(2));
        let s3 = MockS3Repository::new();

        let results = bulk(
            &ddb,
            &s3,
            "bucket",
            OWNER,
            BulkAction::Delete,
            &["f1".into()],
            None,
        )
        .await
        .unwrap();

        assert_eq!(results[0].status, "failed");
        assert!(results[0].error.as_deref().unwrap().contains("not empty"));
        assert!(ddb.delete_items_calls().is_empty());
    }

    #[tokio::test]
    async fn test_bulk_move_reports_per_item() {
        let ddb = MockDynamoDbRepository::new()
            .with_get_item_response(Ok(Some(file("a", OWNER))))
            .with_get_item_response(Ok(Some(folder("dest"))));
        let s3 = MockS3Repository::new();

        let results = bulk(
            &ddb,
            &s3,
            "bucket",
            OWNER,
            BulkAction::Move,
            &["a".into()],
            Some("dest"),
        )
        .await
        .unwrap();

        assert_eq!(results[0].status, "ok");
        assert_eq!(ddb.update_item_calls().len(), 1);
    }

    #[tokio::test]
    async fn test_empty_or_oversized_batches_are_rejected() {
        let ddb = MockDynamoDbRepository::new();
        let s3 = MockS3Repository::new();

        let empty = bulk(&ddb, &s3, "bucket", OWNER, BulkAction::Delete, &[], None).await;
        assert!(matches!(empty, Err(StorageError::InvalidRequest { .. })));

        let too_many: Vec<String> = (0..MAX_BULK_ITEMS + 1).map(|i| format!("i{i}")).collect();
        let oversized = bulk(
            &ddb,
            &s3,
            "bucket",
            OWNER,
            BulkAction::Delete,
            &too_many,
            None,
        )
        .await;
        assert!(matches!(
            oversized,
            Err(StorageError::InvalidRequest { .. })
        ));
    }

    #[tokio::test]
    async fn test_move_without_parent_is_rejected() {
        let ddb = MockDynamoDbRepository::new();
        let s3 = MockS3Repository::new();

        let result = bulk(
            &ddb,
            &s3,
            "bucket",
            OWNER,
            BulkAction::Move,
            &["a".into()],
            None,
        )
        .await;

        assert!(matches!(result, Err(StorageError::InvalidRequest { .. })));
    }

    #[test]
    fn test_action_parsing() {
        assert_eq!(BulkAction::parse("delete"), Some(BulkAction::Delete));
        assert_eq!(BulkAction::parse("move"), Some(BulkAction::Move));
        assert_eq!(BulkAction::parse("copy"), None);
    }
}

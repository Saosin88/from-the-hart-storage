use crate::config::MAX_BULK_ITEMS;
use crate::error::StorageError;
use crate::repository::{DynamoDbRepositoryTrait, S3RepositoryTrait};
use crate::service::file::delete::delete_bytes;
use crate::service::file::rename::{self, MoveTarget};
use crate::service::file::trash;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BulkAction {
    Delete,
    Move,
    Trash,
    Restore,
}

impl BulkAction {
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "delete" => Some(BulkAction::Delete),
            "move" => Some(BulkAction::Move),
            "trash" => Some(BulkAction::Trash),
            "restore" => Some(BulkAction::Restore),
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
pub fn validate_batch(
    item_ids: &[String],
    target: Option<&MoveTarget<'_>>,
) -> Result<(), StorageError> {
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
    if matches!(target, Some(MoveTarget::Folder(parent_id)) if parent_id.is_empty()) {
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
    target: Option<MoveTarget<'_>>,
) -> Result<Vec<BulkItemResult>, StorageError> {
    validate_batch(item_ids, target.as_ref())?;

    if action == BulkAction::Move && target.is_none() {
        return Err(StorageError::InvalidRequest {
            context: "move requires parent_id or move_to_root".to_string(),
            source: None,
        });
    }

    match action {
        BulkAction::Delete => bulk_delete(repo, s3_repo, bucket, owner_id, item_ids).await,
        BulkAction::Move => {
            let target = target.expect("validated above");
            let mut results = Vec::with_capacity(item_ids.len());

            for item_id in item_ids {
                match rename::rename(repo, owner_id, item_id, None, Some(target)).await {
                    Ok(_) => results.push(BulkItemResult::ok(item_id)),
                    Err(e) => results.push(BulkItemResult::failed(item_id, e)),
                }
            }

            Ok(results)
        }
        BulkAction::Trash => bulk_trash(repo, owner_id, item_ids).await,
        BulkAction::Restore => bulk_restore(repo, owner_id, item_ids).await,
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
                // Bytes first (file + thumbnail), rows batched below — keeps the
                // S3-first-then-row ordering while avoiding N single row deletes.
                delete_bytes(s3_repo, bucket, &item).await?;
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

async fn bulk_trash(
    repo: &(impl DynamoDbRepositoryTrait + ?Sized),
    owner_id: &str,
    item_ids: &[String],
) -> Result<Vec<BulkItemResult>, StorageError> {
    let mut results = Vec::with_capacity(item_ids.len());
    for item_id in item_ids {
        match trash::trash(repo, owner_id, item_id).await {
            Ok(_) => results.push(BulkItemResult::ok(item_id)),
            Err(e) => results.push(BulkItemResult::failed(item_id, e)),
        }
    }
    Ok(results)
}

async fn bulk_restore(
    repo: &(impl DynamoDbRepositoryTrait + ?Sized),
    owner_id: &str,
    item_ids: &[String],
) -> Result<Vec<BulkItemResult>, StorageError> {
    let mut results = Vec::with_capacity(item_ids.len());
    for item_id in item_ids {
        match trash::restore(repo, owner_id, item_id).await {
            Ok(_) => results.push(BulkItemResult::ok(item_id)),
            Err(e) => results.push(BulkItemResult::failed(item_id, e)),
        }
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
    async fn test_bulk_delete_reports_per_item_and_deletes_rows() {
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
        assert!(ddb.delete_item_calls().is_empty(), "rows are batched");
        assert_eq!(s3.delete_object_calls().len(), 1);
    }

    #[tokio::test]
    async fn test_bulk_delete_also_deletes_thumbnails() {
        let thumbnailed = Item {
            thumbnail_state: crate::service::models::ThumbnailState::Ready,
            ..file("a", OWNER)
        };
        let ddb = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(thumbnailed)));
        let s3 = MockS3Repository::new();

        bulk(
            &ddb,
            &s3,
            "bucket",
            OWNER,
            BulkAction::Delete,
            &["a".into()],
            None,
        )
        .await
        .unwrap();

        assert_eq!(
            s3.delete_object_calls(),
            vec![
                ("bucket".to_string(), format!("{OWNER}/a")),
                ("bucket".to_string(), format!("{OWNER}/a_thumb")),
            ]
        );
        assert_eq!(ddb.delete_items_calls(), vec![vec!["a".to_string()]]);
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
        assert!(ddb.delete_item_calls().is_empty());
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
            Some(MoveTarget::Folder("dest")),
        )
        .await
        .unwrap();

        assert_eq!(results[0].status, "ok");
        assert_eq!(ddb.update_item_calls().len(), 1);
    }

    #[tokio::test]
    async fn test_bulk_move_to_root_targets_the_owner_root() {
        let ddb = MockDynamoDbRepository::new()
            .with_get_item_response(Ok(Some(Item {
                parent_id: "f1".into(),
                ..file("a", OWNER)
            })))
            .with_update_item_response(Ok(file("a", OWNER)));
        let s3 = MockS3Repository::new();

        let results = bulk(
            &ddb,
            &s3,
            "bucket",
            OWNER,
            BulkAction::Move,
            &["a".into()],
            Some(MoveTarget::Root),
        )
        .await
        .unwrap();

        assert_eq!(results[0].status, "ok");
        assert_eq!(
            ddb.update_item_calls()[0].2.as_deref(),
            Some(&*Item::root_parent_id(OWNER))
        );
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
    async fn test_empty_ids_and_empty_parent_are_rejected() {
        let ddb = MockDynamoDbRepository::new();
        ddb.set_strict_mode(true);
        let s3 = MockS3Repository::new();
        s3.set_strict_mode(true);

        let empty_id = bulk(
            &ddb,
            &s3,
            "bucket",
            OWNER,
            BulkAction::Delete,
            &[String::new()],
            None,
        )
        .await;
        assert!(matches!(empty_id, Err(StorageError::InvalidRequest { .. })));

        let empty_parent = bulk(
            &ddb,
            &s3,
            "bucket",
            OWNER,
            BulkAction::Move,
            &["a".into()],
            Some(MoveTarget::Folder("")),
        )
        .await;
        assert!(matches!(
            empty_parent,
            Err(StorageError::InvalidRequest { .. })
        ));
    }

    #[tokio::test]
    async fn test_bulk_move_reports_a_per_item_failure() {
        // A trashed item is not visible to rename, so that item fails while the
        // response as a whole still succeeds (AC-13).
        let ddb = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(Item {
            trash: true,
            ..file("a", OWNER)
        })));
        let s3 = MockS3Repository::new();

        let results = bulk(
            &ddb,
            &s3,
            "bucket",
            OWNER,
            BulkAction::Move,
            &["a".into()],
            Some(MoveTarget::Folder("dest")),
        )
        .await
        .unwrap();

        assert_eq!(results[0].status, "failed");
        assert!(
            results[0].error.as_deref().unwrap().contains("not found"),
            "{:?}",
            results[0].error
        );
        assert!(ddb.update_item_calls().is_empty());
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
        assert_eq!(BulkAction::parse("trash"), Some(BulkAction::Trash));
        assert_eq!(BulkAction::parse("restore"), Some(BulkAction::Restore));
        assert_eq!(BulkAction::parse("copy"), None);
    }

    #[tokio::test]
    async fn test_bulk_trash_trashes_each_item() {
        let repo = MockDynamoDbRepository::new()
            .with_get_item_response(Ok(Some(file("a", OWNER))))
            .with_get_item_response(Ok(Some(file("b", OWNER))));
        let s3 = MockS3Repository::new();

        let results = bulk(
            &repo,
            &s3,
            "bucket",
            OWNER,
            BulkAction::Trash,
            &["a".to_string(), "b".to_string()],
            None,
        )
        .await
        .unwrap();

        assert_eq!(results.len(), 2);
        assert!(results.iter().all(|r| r.status == "ok"));
        let calls = repo.set_trash_calls();
        assert_eq!(calls.len(), 2);
        assert!(
            calls.iter().all(|(_, trash)| *trash),
            "bulk trash sets the trash flag"
        );
        assert!(s3.delete_object_calls().is_empty(), "trash touches no S3");
    }

    #[tokio::test]
    async fn test_bulk_restore_restores_each_item() {
        let repo = MockDynamoDbRepository::new()
            .with_get_item_response(Ok(Some(Item {
                trash: true,
                trashed_date: Some(1),
                ..file("a", OWNER)
            })))
            .with_get_item_response(Ok(Some(Item {
                trash: true,
                trashed_date: Some(2),
                ..file("b", OWNER)
            })));
        let s3 = MockS3Repository::new();

        let results = bulk(
            &repo,
            &s3,
            "bucket",
            OWNER,
            BulkAction::Restore,
            &["a".to_string(), "b".to_string()],
            None,
        )
        .await
        .unwrap();

        assert_eq!(results.len(), 2);
        assert!(results.iter().all(|r| r.status == "ok"));
        let calls = repo.set_trash_calls();
        assert_eq!(calls.len(), 2);
        assert!(
            calls.iter().all(|(_, trash)| !*trash),
            "bulk restore clears the trash flag"
        );
    }

    #[tokio::test]
    async fn test_bulk_trash_reports_a_failure_without_failing_the_batch() {
        let repo = MockDynamoDbRepository::new()
            .with_get_item_response(Ok(Some(file("a", OWNER))))
            .with_get_item_response(Ok(None));
        let s3 = MockS3Repository::new();

        let results = bulk(
            &repo,
            &s3,
            "bucket",
            OWNER,
            BulkAction::Trash,
            &["a".to_string(), "gone".to_string()],
            None,
        )
        .await
        .unwrap();

        assert_eq!(results[0].status, "ok");
        assert_eq!(results[1].status, "failed");
        assert!(results[1].error.as_deref().unwrap().contains("not found"));
        assert_eq!(repo.set_trash_calls().len(), 1);
    }
}

use crate::error::StorageError;
use crate::repository::{DynamoDbRepositoryTrait, S3RepositoryTrait};
use crate::service::models::{Item, ThumbnailState};

/// Hard delete a file or an empty folder. Bytes first, so a DynamoDB failure
/// retries against gone bytes instead of orphaning them.
pub async fn hard_delete(
    repo: &(impl DynamoDbRepositoryTrait + ?Sized),
    s3_repo: &(impl S3RepositoryTrait + ?Sized),
    bucket: &str,
    owner_id: &str,
    item_id: &str,
) -> Result<(), StorageError> {
    let Some(item) = repo.get_item(item_id).await? else {
        // Already gone: idempotent 204 (AC-12).
        return Ok(());
    };

    if item.owner_id != owner_id {
        return Err(StorageError::NotFound {
            context: format!("item {item_id} not visible to {owner_id}"),
        });
    }

    if item.is_folder() {
        let children = repo.count_children(item_id).await?;
        if children > 0 {
            return Err(StorageError::FolderNotEmpty {
                context: format!("folder {item_id} has {children} direct children"),
            });
        }
    }

    purge_item_unchecked(repo, s3_repo, bucket, &item).await
}

/// Delete the item's bytes: the object plus its thumbnail when one exists.
/// Folders have none. Idempotent.
pub async fn delete_bytes(
    s3_repo: &(impl S3RepositoryTrait + ?Sized),
    bucket: &str,
    item: &Item,
) -> Result<(), StorageError> {
    if item.is_folder() {
        return Ok(());
    }

    let key = item.s3_key();

    // Independent objects and both idempotent: one round trip instead of two, and
    // a partial failure simply retries.
    if item.thumbnail_state == ThumbnailState::Ready {
        let thumbnail_key = item.thumbnail_key();
        tokio::try_join!(
            s3_repo.delete_object(bucket, &key),
            s3_repo.delete_object(bucket, &thumbnail_key),
        )?;
    } else {
        s3_repo.delete_object(bucket, &key).await?;
    }

    Ok(())
}

/// # Safety
/// No ownership, emptiness, or trash check — callers MUST validate first.
pub async fn purge_item_unchecked(
    repo: &(impl DynamoDbRepositoryTrait + ?Sized),
    s3_repo: &(impl S3RepositoryTrait + ?Sized),
    bucket: &str,
    item: &Item,
) -> Result<(), StorageError> {
    delete_bytes(s3_repo, bucket, item).await?;
    repo.delete_item(&item.item_id).await
}

/// Purge a trashed item: conditional row delete first (so a concurrently
/// restored item survives), then its bytes. `false` when it was restored.
pub async fn purge_trashed_item(
    repo: &(impl DynamoDbRepositoryTrait + ?Sized),
    s3_repo: &(impl S3RepositoryTrait + ?Sized),
    bucket: &str,
    item: &Item,
) -> Result<bool, StorageError> {
    if !repo.delete_item_if_trashed(&item.item_id).await? {
        tracing::info!(item = %item.item_id, "Skipping purge: item is no longer trashed");
        return Ok(false);
    }

    delete_bytes(s3_repo, bucket, item).await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::mock::{MockDynamoDbRepository, MockS3Repository};
    use crate::service::models::Item;

    const OWNER: &str = "550e8400-e29b-41d4-a716-446655440000";
    const OTHER_OWNER: &str = "6ba7b810-9dad-11d1-80b4-00c04fd430c8";

    fn file(owner: &str) -> Item {
        Item::new_file(
            "i1".into(),
            "f1".into(),
            "cat.jpg".into(),
            owner.into(),
            "image/jpeg".into(),
            10,
        )
    }

    fn folder(owner: &str) -> Item {
        Item::new_folder(
            "f1".into(),
            Item::root_parent_id(owner),
            "media".into(),
            owner.into(),
        )
    }

    async fn delete(
        ddb: &MockDynamoDbRepository,
        s3: &MockS3Repository,
        owner: &str,
        item_id: &str,
    ) -> Result<(), StorageError> {
        hard_delete(ddb, s3, "bucket", owner, item_id).await
    }

    #[tokio::test]
    async fn test_delete_file_removes_s3_object_and_item() {
        let ddb = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(file(OWNER))));
        let s3 = MockS3Repository::new();

        delete(&ddb, &s3, OWNER, "i1").await.unwrap();

        assert_eq!(
            s3.delete_object_calls(),
            vec![("bucket".to_string(), format!("{OWNER}/i1"))]
        );
        assert_eq!(ddb.delete_item_calls(), vec!["i1"]);
    }

    #[tokio::test]
    async fn test_delete_non_empty_folder_is_a_conflict_and_writes_nothing() {
        let ddb = MockDynamoDbRepository::new()
            .with_get_item_response(Ok(Some(folder(OWNER))))
            .with_count_children_response(Ok(3));
        let s3 = MockS3Repository::new();

        let error = delete(&ddb, &s3, OWNER, "f1").await.unwrap_err();

        assert!(matches!(error, StorageError::FolderNotEmpty { .. }));
        assert!(ddb.delete_item_calls().is_empty());
        assert!(s3.delete_object_calls().is_empty());
    }

    #[tokio::test]
    async fn test_delete_empty_folder_succeeds_without_s3_call() {
        let ddb = MockDynamoDbRepository::new()
            .with_get_item_response(Ok(Some(folder(OWNER))))
            .with_count_children_response(Ok(0));
        let s3 = MockS3Repository::new();

        delete(&ddb, &s3, OWNER, "f1").await.unwrap();

        assert!(
            s3.delete_object_calls().is_empty(),
            "folders have no object"
        );
        assert_eq!(ddb.delete_item_calls(), vec!["f1"]);
    }

    #[tokio::test]
    async fn test_delete_already_deleted_item_is_idempotent() {
        let ddb = MockDynamoDbRepository::new().with_get_item_response(Ok(None));
        let s3 = MockS3Repository::new();

        delete(&ddb, &s3, OWNER, "gone").await.unwrap();

        assert!(ddb.delete_item_calls().is_empty());
        assert!(s3.delete_object_calls().is_empty());
    }

    #[tokio::test]
    async fn test_delete_foreign_item_is_not_found_and_writes_nothing() {
        let ddb = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(file(OTHER_OWNER))));
        let s3 = MockS3Repository::new();

        let error = delete(&ddb, &s3, OWNER, "i1").await.unwrap_err();

        assert!(matches!(error, StorageError::NotFound { .. }));
        assert!(ddb.delete_item_calls().is_empty());
        assert!(s3.delete_object_calls().is_empty());
    }

    #[tokio::test]
    async fn test_delete_trashed_item_purges_it() {
        let ddb = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(Item {
            trash: true,
            ..file(OWNER)
        })));
        let s3 = MockS3Repository::new();

        delete(&ddb, &s3, OWNER, "i1").await.unwrap();

        assert_eq!(ddb.delete_item_calls(), vec!["i1"]);
    }

    fn thumbnailed(owner: &str) -> Item {
        Item {
            thumbnail_state: ThumbnailState::Ready,
            ..file(owner)
        }
    }

    #[tokio::test]
    async fn test_delete_file_also_deletes_its_thumbnail() {
        let ddb =
            MockDynamoDbRepository::new().with_get_item_response(Ok(Some(thumbnailed(OWNER))));
        let s3 = MockS3Repository::new();

        delete(&ddb, &s3, OWNER, "i1").await.unwrap();

        let mut deleted = s3.delete_object_calls();
        deleted.sort();
        assert_eq!(
            deleted,
            vec![
                ("bucket".to_string(), format!("{OWNER}/i1")),
                ("bucket".to_string(), format!("{OWNER}/i1_thumb")),
            ],
            "object and derivative are both removed (order is not a promise)"
        );
        assert_eq!(ddb.delete_item_calls(), vec!["i1"]);
    }

    #[tokio::test]
    async fn test_delete_skips_thumbnail_when_never_generated() {
        for state in [ThumbnailState::Pending, ThumbnailState::None] {
            let item = Item {
                thumbnail_state: state,
                ..file(OWNER)
            };
            let ddb = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(item)));
            let s3 = MockS3Repository::new();

            delete(&ddb, &s3, OWNER, "i1").await.unwrap();

            assert_eq!(s3.delete_object_calls().len(), 1, "{state:?}");
        }
    }

    #[tokio::test]
    async fn test_purge_unchecked_is_idempotent() {
        let item = thumbnailed(OWNER);
        let ddb = MockDynamoDbRepository::new();
        let s3 = MockS3Repository::new();

        purge_item_unchecked(&ddb, &s3, "bucket", &item)
            .await
            .unwrap();
        purge_item_unchecked(&ddb, &s3, "bucket", &item)
            .await
            .unwrap();

        assert_eq!(ddb.delete_item_calls(), vec!["i1", "i1"]);
    }

    #[tokio::test]
    async fn test_delete_bytes_propagates_an_s3_failure() {
        let s3 = MockS3Repository::new().with_delete_object_response(Err(StorageError::S3 {
            context: "delete failed".into(),
            source: anyhow::anyhow!("io"),
        }));

        let error = delete_bytes(&s3, "bucket", &thumbnailed(OWNER))
            .await
            .unwrap_err();

        assert!(matches!(error, StorageError::S3 { .. }));
    }

    #[tokio::test]
    async fn test_purge_unchecked_removes_bytes_before_the_row() {
        // REQ-TH1 ordering: a row-delete failure must leave no orphaned bytes.
        let ddb =
            MockDynamoDbRepository::new().with_delete_item_response(Err(StorageError::DynamoDb {
                context: "row delete failed".into(),
                source: None,
            }));
        let s3 = MockS3Repository::new();

        let error = purge_item_unchecked(&ddb, &s3, "bucket", &thumbnailed(OWNER))
            .await
            .unwrap_err();

        assert!(matches!(error, StorageError::DynamoDb { .. }));
        assert_eq!(
            s3.delete_object_calls().len(),
            2,
            "both objects were removed before the row write failed"
        );
    }

    #[tokio::test]
    async fn test_purge_trashed_item_propagates_a_repository_error() {
        let ddb = MockDynamoDbRepository::new().with_delete_item_if_trashed_response(Err(
            StorageError::DynamoDb {
                context: "conditional delete failed".into(),
                source: None,
            },
        ));
        let s3 = MockS3Repository::new();

        let error = purge_trashed_item(&ddb, &s3, "bucket", &thumbnailed(OWNER))
            .await
            .unwrap_err();

        assert!(matches!(error, StorageError::DynamoDb { .. }));
        assert!(
            s3.delete_object_calls().is_empty(),
            "bytes are untouched when the guard errors"
        );
    }

    #[tokio::test]
    async fn test_purge_trashed_item_deletes_row_then_bytes() {
        let ddb = MockDynamoDbRepository::new().with_delete_item_if_trashed_response(Ok(true));
        let s3 = MockS3Repository::new();

        let purged = purge_trashed_item(&ddb, &s3, "bucket", &thumbnailed(OWNER))
            .await
            .unwrap();

        assert!(purged);
        assert_eq!(ddb.delete_item_if_trashed_calls(), vec!["i1"]);
        assert_eq!(s3.delete_object_calls().len(), 2);
    }

    #[tokio::test]
    async fn test_purge_trashed_item_skips_a_restored_item() {
        let ddb = MockDynamoDbRepository::new().with_delete_item_if_trashed_response(Ok(false));
        let s3 = MockS3Repository::new();

        let purged = purge_trashed_item(&ddb, &s3, "bucket", &thumbnailed(OWNER))
            .await
            .unwrap();

        assert!(!purged, "restored item must survive");
        assert!(
            s3.delete_object_calls().is_empty(),
            "bytes untouched when the condition fails"
        );
    }
}

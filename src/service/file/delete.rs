use crate::error::StorageError;
use crate::repository::{DynamoDbRepositoryTrait, S3RepositoryTrait};

/// Hard delete a file or an empty folder.
///
/// Order matters: the S3 delete is idempotent and runs first, so a DynamoDB
/// failure leaves the item pointing at bytes that may already be gone (visible
/// error, retryable) instead of orphaning bytes with no metadata.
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
    } else {
        s3_repo.delete_object(bucket, &item.s3_key()).await?;
    }

    repo.delete_item(item_id).await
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
}

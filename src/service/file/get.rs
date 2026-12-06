use crate::error::StorageError;
use crate::repository::DynamoDbRepositoryTrait;
use crate::service::file::list::load_owned_item;
use crate::service::models::Item;

/// Detail read: full item including `media_metadata` (list views omit it).
/// Folders resolve too, so the breadcrumb/detail panel can share one endpoint.
pub async fn get_item(
    repo: &(impl DynamoDbRepositoryTrait + ?Sized),
    owner_id: &str,
    item_id: &str,
) -> Result<Item, StorageError> {
    load_owned_item(repo, owner_id, item_id).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::mock::MockDynamoDbRepository;
    use crate::service::models::metadata::tests::MetadataFixture;
    use crate::service::models::{MediaMetadata, MediaType};

    const OWNER: &str = "550e8400-e29b-41d4-a716-446655440000";
    const OTHER_OWNER: &str = "6ba7b810-9dad-11d1-80b4-00c04fd430c8";

    fn file(owner: &str) -> Item {
        let mut item = Item::new_file(
            "i1".into(),
            "f1".into(),
            "cat.jpg".into(),
            owner.into(),
            "image/jpeg".into(),
            10,
        );
        item.media_metadata = Some(MetadataFixture::image());
        item
    }

    #[tokio::test]
    async fn test_detail_returns_full_metadata() {
        let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(file(OWNER))));

        let item = get_item(&repo, OWNER, "i1").await.unwrap();

        assert_eq!(item.media_type, MediaType::Image);
        assert!(matches!(item.media_metadata, Some(MediaMetadata::Image(_))));
    }

    #[tokio::test]
    async fn test_missing_item_is_not_found() {
        let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(None));
        let error = get_item(&repo, OWNER, "nope").await.unwrap_err();
        assert!(matches!(error, StorageError::NotFound { .. }));
    }

    #[tokio::test]
    async fn test_foreign_item_is_not_found() {
        let repo =
            MockDynamoDbRepository::new().with_get_item_response(Ok(Some(file(OTHER_OWNER))));
        let error = get_item(&repo, OWNER, "i1").await.unwrap_err();
        assert!(matches!(error, StorageError::NotFound { .. }));
    }

    #[tokio::test]
    async fn test_trashed_item_is_not_found_from_detail() {
        let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(Item {
            trash: true,
            ..file(OWNER)
        })));
        let error = get_item(&repo, OWNER, "i1").await.unwrap_err();
        assert!(matches!(error, StorageError::NotFound { .. }));
    }

    #[tokio::test]
    async fn test_folder_detail_resolves() {
        let folder = Item::new_folder(
            "f1".into(),
            Item::root_parent_id(OWNER),
            "media".into(),
            OWNER.into(),
        );
        let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(folder.clone())));

        assert_eq!(get_item(&repo, OWNER, "f1").await.unwrap(), folder);
    }
}

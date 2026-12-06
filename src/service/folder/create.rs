use crate::error::StorageError;
use crate::repository::DynamoDbRepositoryTrait;
use crate::service::models::Item;
use crate::utils::string::validate_name;
use uuid::Uuid;

/// How many children are inspected when checking whether the folder already
/// exists. Name uniqueness is best-effort (AC-07), so first-page lookup is
/// enough; a name beyond the page is treated as new.
const IDEMPOTENCY_SCAN_LIMIT: i32 = 100;

async fn resolve_parent(
    repo: &(impl DynamoDbRepositoryTrait + ?Sized),
    owner_id: &str,
    parent_id: Option<&str>,
) -> Result<String, StorageError> {
    let Some(parent_id) = parent_id else {
        return Ok(Item::root_parent_id(owner_id));
    };

    let parent = repo
        .get_item(parent_id)
        .await?
        .filter(|parent| parent.owner_id == owner_id && !parent.trash)
        .ok_or_else(|| StorageError::NotFound {
            context: format!("parent folder {parent_id} not found"),
        })?;

    if !parent.is_folder() {
        return Err(StorageError::InvalidRequest {
            context: "parent_id must reference a folder".to_string(),
            source: None,
        });
    }

    Ok(parent.item_id)
}

/// Create a folder under `parent_id` (or the library root). Idempotent: an
/// existing folder with the same name in the same parent is returned as-is.
pub async fn create_folder(
    repo: &(impl DynamoDbRepositoryTrait + ?Sized),
    owner_id: &str,
    parent_id: Option<&str>,
    name: &str,
) -> Result<Item, StorageError> {
    validate_name(name)?;
    let parent_id = resolve_parent(repo, owner_id, parent_id).await?;

    let (siblings, _) = repo
        .query_children(&parent_id, IDEMPOTENCY_SCAN_LIMIT, None)
        .await?;

    if let Some(existing) = siblings
        .into_iter()
        .find(|item| item.name == name && item.is_folder() && item.owner_id == owner_id)
    {
        return Ok(existing);
    }

    let folder = Item::new_folder(
        Uuid::new_v4().to_string(),
        parent_id,
        name.to_string(),
        owner_id.to_string(),
    );

    repo.put_item(&folder).await?;
    Ok(folder)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::mock::MockDynamoDbRepository;

    const OWNER: &str = "550e8400-e29b-41d4-a716-446655440000";
    const OTHER_OWNER: &str = "6ba7b810-9dad-11d1-80b4-00c04fd430c8";

    #[tokio::test]
    async fn test_create_root_folder_uses_owner_root_parent() {
        let repo = MockDynamoDbRepository::new().with_query_children_response(Ok((vec![], None)));

        let folder = create_folder(&repo, OWNER, None, "media").await.unwrap();

        assert_eq!(folder.parent_id, format!("ROOT#{OWNER}"));
        assert_eq!(folder.name, "media");
        assert_eq!(folder.size_bytes, 0);
        assert!(folder.is_folder());
        assert_eq!(repo.query_children_calls()[0].0, format!("ROOT#{OWNER}"));
        assert_eq!(repo.put_item_calls().len(), 1);
    }

    #[tokio::test]
    async fn test_create_nested_folder_under_existing_parent() {
        let repo = MockDynamoDbRepository::new()
            .with_get_item_response(Ok(Some(Item::new_folder(
                "f1".into(),
                format!("ROOT#{OWNER}"),
                "media".into(),
                OWNER.into(),
            ))))
            .with_query_children_response(Ok((vec![], None)));

        let folder = create_folder(&repo, OWNER, Some("f1"), "photos")
            .await
            .unwrap();

        assert_eq!(folder.parent_id, "f1");
    }

    #[tokio::test]
    async fn test_create_folder_is_idempotent() {
        let existing = Item::new_folder(
            "f1".into(),
            Item::root_parent_id(OWNER),
            "media".into(),
            OWNER.into(),
        );
        let repo = MockDynamoDbRepository::new()
            .with_query_children_response(Ok((vec![existing.clone()], None)));

        let folder = create_folder(&repo, OWNER, None, "media").await.unwrap();

        assert_eq!(folder, existing);
        assert!(
            repo.put_item_calls().is_empty(),
            "existing folder is not rewritten"
        );
    }

    #[tokio::test]
    async fn test_missing_parent_is_not_found() {
        let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(None));

        let error = create_folder(&repo, OWNER, Some("nope"), "photos")
            .await
            .unwrap_err();

        assert!(matches!(error, StorageError::NotFound { .. }));
        assert!(repo.put_item_calls().is_empty());
    }

    #[tokio::test]
    async fn test_foreign_parent_is_not_found() {
        let repo =
            MockDynamoDbRepository::new().with_get_item_response(Ok(Some(Item::new_folder(
                "f1".into(),
                format!("ROOT#{OTHER_OWNER}"),
                "theirs".into(),
                OTHER_OWNER.into(),
            ))));

        let error = create_folder(&repo, OWNER, Some("f1"), "photos")
            .await
            .unwrap_err();
        assert!(matches!(error, StorageError::NotFound { .. }));
    }

    #[tokio::test]
    async fn test_parent_must_be_a_folder() {
        let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(Item::new_file(
            "i1".into(),
            "f1".into(),
            "cat.jpg".into(),
            OWNER.into(),
            "image/jpeg".into(),
            1,
        ))));

        let error = create_folder(&repo, OWNER, Some("i1"), "photos")
            .await
            .unwrap_err();
        assert!(matches!(error, StorageError::InvalidRequest { .. }));
    }

    #[tokio::test]
    async fn test_invalid_name_is_rejected_before_any_query() {
        let repo = MockDynamoDbRepository::new();
        repo.set_strict_mode(true);

        for name in ["", "..", "a/b", " padded"] {
            let error = create_folder(&repo, OWNER, None, name).await.unwrap_err();
            assert!(
                matches!(error, StorageError::InvalidRequest { .. }),
                "{name:?}"
            );
        }
    }
}

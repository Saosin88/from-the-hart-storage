use crate::error::StorageError;
use crate::repository::DynamoDbRepositoryTrait;
use crate::service::models::Item;
use crate::utils::string::validate_name;

/// Maximum parent-chain walk before assuming a cycle in corrupt data.
const MAX_DEPTH: usize = 64;

/// True when `ancestor_id` is `start` or one of its ancestors (walking upward
/// from the already-loaded target parent, so the parent itself is not re-read).
async fn is_self_or_ancestor(
    repo: &(impl DynamoDbRepositoryTrait + ?Sized),
    ancestor_id: &str,
    start: &Item,
) -> Result<bool, StorageError> {
    let mut current = start.clone();

    for _ in 0..MAX_DEPTH {
        if current.item_id == ancestor_id || current.parent_id == ancestor_id {
            return Ok(true);
        }
        if current.parent_id.starts_with("ROOT#") {
            return Ok(false);
        }
        current = match repo.get_item(&current.parent_id).await? {
            Some(parent) => parent,
            None => return Ok(false),
        };
    }

    // Unbounded chain: treat as a cycle rather than allowing the move.
    Ok(true)
}

/// Rename and/or move a file or folder: one write, zero S3 operations (NFR-3).
pub async fn rename(
    repo: &(impl DynamoDbRepositoryTrait + ?Sized),
    owner_id: &str,
    item_id: &str,
    name: Option<&str>,
    parent_id: Option<&str>,
) -> Result<Item, StorageError> {
    let item = repo
        .get_item(item_id)
        .await?
        .filter(|item| item.owner_id == owner_id && !item.trash)
        .ok_or_else(|| StorageError::NotFound {
            context: format!("item {item_id} not visible to {owner_id}"),
        })?;

    if let Some(name) = name {
        validate_name(name)?;
    }

    if let Some(parent_id) = parent_id {
        if parent_id == item.parent_id {
            // Same parent: nothing to validate beyond the name.
        } else {
            let parent = repo
                .get_item(parent_id)
                .await?
                .filter(|parent| parent.owner_id == owner_id && !parent.trash)
                .ok_or_else(|| StorageError::NotFound {
                    context: format!("parent {parent_id} not found"),
                })?;

            if !parent.is_folder() {
                return Err(StorageError::InvalidRequest {
                    context: "parent_id must reference a folder".to_string(),
                    source: None,
                });
            }

            if item.is_folder() && is_self_or_ancestor(repo, item_id, &parent).await? {
                return Err(StorageError::InvalidRequest {
                    context: "cannot move a folder into itself or a descendant".to_string(),
                    source: None,
                });
            }
        }
    }

    // No-op rename/move: keep it read-only.
    if name.is_none_or(|n| n == item.name)
        && parent_id.is_none_or(|parent| parent == item.parent_id)
    {
        return Ok(item);
    }

    repo.update_item(&item, name, parent_id).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::mock::MockDynamoDbRepository;

    const OWNER: &str = "550e8400-e29b-41d4-a716-446655440000";
    const OTHER_OWNER: &str = "6ba7b810-9dad-11d1-80b4-00c04fd430c8";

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

    fn folder(id: &str, parent: &str, name: &str) -> Item {
        Item::new_folder(id.into(), parent.into(), name.into(), OWNER.into())
    }

    #[tokio::test]
    async fn test_rename_file_is_one_write_and_no_s3_ops() {
        let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(file())));

        let renamed = rename(&repo, OWNER, "i1", Some("renamed.jpg"), None)
            .await
            .unwrap();

        assert_eq!(renamed.name, "renamed.jpg");
        let writes = repo.update_item_calls();
        assert_eq!(writes.len(), 1, "exactly one write");
        assert_eq!(writes[0].1.as_deref(), Some("renamed.jpg"));
        assert_eq!(writes[0].2, None);
    }

    #[tokio::test]
    async fn test_move_file_into_another_folder() {
        let repo = MockDynamoDbRepository::new()
            .with_get_item_response(Ok(Some(file())))
            .with_get_item_response(Ok(Some(folder("f9", &Item::root_parent_id(OWNER), "2024"))));

        let moved = rename(&repo, OWNER, "i1", None, Some("f9")).await.unwrap();

        assert_eq!(moved.parent_id, "f9");
        assert_eq!(repo.update_item_calls().len(), 1);
    }

    #[tokio::test]
    async fn test_move_folder_rewrites_one_write_only() {
        // SC-2: moving a folder with many children is one write, zero S3 ops.
        let repo = MockDynamoDbRepository::new()
            .with_get_item_response(Ok(Some(folder(
                "f1",
                &Item::root_parent_id(OWNER),
                "media",
            ))))
            .with_get_item_response(Ok(Some(folder(
                "f9",
                &Item::root_parent_id(OWNER),
                "archive",
            ))));

        rename(&repo, OWNER, "f1", None, Some("f9")).await.unwrap();

        assert_eq!(repo.update_item_calls().len(), 1);
    }

    #[tokio::test]
    async fn test_move_folder_into_itself_is_rejected() {
        let repo = MockDynamoDbRepository::new()
            .with_get_item_response(Ok(Some(folder(
                "f1",
                &Item::root_parent_id(OWNER),
                "media",
            ))))
            .with_get_item_response(Ok(Some(folder(
                "f1",
                &Item::root_parent_id(OWNER),
                "media",
            ))));

        let error = rename(&repo, OWNER, "f1", None, Some("f1"))
            .await
            .unwrap_err();

        assert!(matches!(error, StorageError::InvalidRequest { .. }));
        assert!(repo.update_item_calls().is_empty());
    }

    #[tokio::test]
    async fn test_move_folder_into_descendant_is_rejected() {
        // f1 → f2 → f3 ; moving f1 into f3 must fail.
        let repo = MockDynamoDbRepository::new()
            .with_get_item_response(Ok(Some(folder(
                "f1",
                &Item::root_parent_id(OWNER),
                "media",
            ))))
            .with_get_item_response(Ok(Some(folder("f3", "f2", "deep"))))
            .with_get_item_response(Ok(Some(folder("f2", "f1", "mid"))));

        let error = rename(&repo, OWNER, "f1", None, Some("f3"))
            .await
            .unwrap_err();

        assert!(matches!(error, StorageError::InvalidRequest { .. }));
        assert!(repo.update_item_calls().is_empty());
    }

    #[tokio::test]
    async fn test_move_to_missing_or_non_owned_parent_is_not_found() {
        for parent in [
            None,
            Some(Item::new_folder(
                "f9".into(),
                "ROOT#other".into(),
                "x".into(),
                OTHER_OWNER.into(),
            )),
        ] {
            let repo = MockDynamoDbRepository::new()
                .with_get_item_response(Ok(Some(file())))
                .with_get_item_response(Ok(parent));

            let error = rename(&repo, OWNER, "i1", None, Some("f9"))
                .await
                .unwrap_err();
            assert!(matches!(error, StorageError::NotFound { .. }));
            assert!(repo.update_item_calls().is_empty());
        }
    }

    #[tokio::test]
    async fn test_move_into_a_file_is_rejected() {
        let repo = MockDynamoDbRepository::new()
            .with_get_item_response(Ok(Some(folder(
                "f1",
                &Item::root_parent_id(OWNER),
                "media",
            ))))
            .with_get_item_response(Ok(Some(file())));

        let error = rename(&repo, OWNER, "f1", None, Some("i1"))
            .await
            .unwrap_err();
        assert!(matches!(error, StorageError::InvalidRequest { .. }));
    }

    #[tokio::test]
    async fn test_invalid_name_is_rejected_before_any_write() {
        for name in ["", "..", "a/b"] {
            let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(file())));
            let error = rename(&repo, OWNER, "i1", Some(name), None)
                .await
                .unwrap_err();
            assert!(
                matches!(error, StorageError::InvalidRequest { .. }),
                "{name:?} produced {error:?}"
            );
            assert!(repo.update_item_calls().is_empty());
        }
    }

    #[tokio::test]
    async fn test_unchanged_rename_is_a_no_op_write() {
        let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(file())));

        rename(&repo, OWNER, "i1", Some("cat.jpg"), None)
            .await
            .unwrap();

        assert!(repo.update_item_calls().is_empty());
    }

    #[tokio::test]
    async fn test_foreign_or_trashed_item_is_not_found() {
        for item in [
            Item {
                owner_id: OTHER_OWNER.into(),
                ..file()
            },
            Item {
                trash: true,
                ..file()
            },
        ] {
            let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(item)));
            let error = rename(&repo, OWNER, "i1", Some("x.jpg"), None)
                .await
                .unwrap_err();
            assert!(matches!(error, StorageError::NotFound { .. }));
        }
    }
}

use crate::config::TRASH_RETENTION_MS;
use crate::error::StorageError;
use crate::repository::DynamoDbRepositoryTrait;
use crate::service::models::Item;

fn load_for_mutation(
    item: Option<Item>,
    owner_id: &str,
    item_id: &str,
) -> Result<Item, StorageError> {
    let item = item.ok_or_else(|| StorageError::NotFound {
        context: format!("item {item_id} not found"),
    })?;
    if item.owner_id != owner_id {
        return Err(StorageError::NotFound {
            context: format!("item {item_id} not visible to {owner_id}"),
        });
    }
    Ok(item)
}

/// Soft delete: set `trash` + a TTL and swap the index keys, so the item is
/// invisible from browse/timeline but restorable until the TTL purge.
pub async fn trash(
    repo: &(impl DynamoDbRepositoryTrait + ?Sized),
    owner_id: &str,
    item_id: &str,
) -> Result<Item, StorageError> {
    let item = load_for_mutation(repo.get_item(item_id).await?, owner_id, item_id)?;

    if item.trash {
        // Idempotent: trashing twice keeps the original TTL.
        return Ok(item);
    }

    let ttl = crate::utils::time::now_as_unix_millis() + TRASH_RETENTION_MS;
    repo.set_trash(&item, Some(ttl)).await
}

/// Restore a trashed item. Idempotent for items that are already live.
pub async fn restore(
    repo: &(impl DynamoDbRepositoryTrait + ?Sized),
    owner_id: &str,
    item_id: &str,
) -> Result<Item, StorageError> {
    let item = load_for_mutation(repo.get_item(item_id).await?, owner_id, item_id)?;

    if !item.trash {
        return Ok(item);
    }

    repo.set_trash(&item, None).await
}

/// Trash listing, newest-deleted first (one sparse-index query).
pub async fn list_trash(
    repo: &(impl DynamoDbRepositoryTrait + ?Sized),
    owner_id: &str,
    limit: i32,
    cursor: Option<String>,
) -> Result<(Vec<Item>, Option<String>), StorageError> {
    let (items, next_cursor) = repo.query_trash(owner_id, limit, cursor).await?;

    let items = items
        .into_iter()
        .filter(|item| item.owner_id == owner_id && item.trash)
        .collect();

    Ok((items, next_cursor))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::mock::MockDynamoDbRepository;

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

    #[tokio::test]
    async fn test_trash_sets_ttl_and_swaps_index_keys() {
        let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(file(OWNER))));

        let trashed = trash(&repo, OWNER, "i1").await.unwrap();

        let calls = repo.set_trash_calls();
        assert_eq!(calls.len(), 1);
        let (item, ttl) = &calls[0];
        assert_eq!(item.item_id, "i1");
        let ttl = ttl.expect("trash must set a TTL");
        assert!(ttl > crate::utils::time::now_as_unix_millis());
        assert!(trashed.trash);
    }

    #[tokio::test]
    async fn test_trash_is_idempotent_and_does_not_rewrite() {
        let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(Item {
            trash: true,
            ttl: Some(123),
            trashed_date: Some(100),
            ..file(OWNER)
        })));

        let trashed = trash(&repo, OWNER, "i1").await.unwrap();

        assert!(trashed.trash);
        assert!(
            repo.set_trash_calls().is_empty(),
            "already-trashed item is a no-op"
        );
    }

    #[tokio::test]
    async fn test_restore_clears_trash_state() {
        let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(Item {
            trash: true,
            ttl: Some(123),
            trashed_date: Some(100),
            ..file(OWNER)
        })));

        restore(&repo, OWNER, "i1").await.unwrap();

        let calls = repo.set_trash_calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].1, None, "restore clears the TTL");
    }

    #[tokio::test]
    async fn test_restore_live_item_is_a_no_op() {
        let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(file(OWNER))));

        restore(&repo, OWNER, "i1").await.unwrap();

        assert!(repo.set_trash_calls().is_empty());
    }

    #[tokio::test]
    async fn test_trash_and_restore_reject_foreign_or_missing_items() {
        let cases: Vec<Option<Item>> = vec![None, Some(file(OTHER_OWNER))];
        for case in cases {
            let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(case.clone()));
            assert!(matches!(
                trash(&repo, OWNER, "i1").await.unwrap_err(),
                StorageError::NotFound { .. }
            ));

            let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(case));
            assert!(matches!(
                restore(&repo, OWNER, "i1").await.unwrap_err(),
                StorageError::NotFound { .. }
            ));
        }
    }

    #[tokio::test]
    async fn test_list_trash_filters_to_trashed_rows_of_this_owner() {
        let repo = MockDynamoDbRepository::new().with_query_trash_response(Ok((
            vec![
                Item {
                    trash: true,
                    ..file(OWNER)
                },
                file(OWNER),
            ],
            None,
        )));

        let (items, cursor) = list_trash(&repo, OWNER, 50, None).await.unwrap();

        assert_eq!(items.len(), 1);
        assert_eq!(cursor, None);
        assert_eq!(repo.query_trash_calls()[0].0, OWNER);
    }
}

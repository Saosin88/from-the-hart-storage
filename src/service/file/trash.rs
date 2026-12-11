use crate::config::MAX_PAGE_SIZE;
use crate::error::StorageError;
use crate::repository::{DynamoDbRepositoryTrait, S3RepositoryTrait};
use crate::service::file::delete::purge_trashed_item;
use crate::service::models::Item;

/// Upper bound on pages per trash scan (purge/restore) so a huge trash cannot
/// exhaust the HTTP worker's 10 s budget. The caller re-invokes while `truncated` is set.
const TRASH_PAGE_BUDGET: usize = 3;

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

/// Soft delete: set `trash`/`trashed_date` and swap the index keys. A folder
/// must be empty, so purging it later row-only cannot orphan children.
pub async fn trash(
    repo: &(impl DynamoDbRepositoryTrait + ?Sized),
    owner_id: &str,
    item_id: &str,
) -> Result<Item, StorageError> {
    let item = load_for_mutation(repo.get_item(item_id).await?, owner_id, item_id)?;

    if item.trash {
        // Idempotent: trashing twice keeps the original `trashed_date`.
        return Ok(item);
    }

    if item.is_folder() {
        let children = repo.count_children(item_id).await?;
        if children > 0 {
            return Err(StorageError::FolderNotEmpty {
                context: format!("folder {item_id} has {children} direct children"),
            });
        }
    }

    repo.set_trash(&item, true).await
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

    repo.set_trash(&item, false).await
}

/// One item that could not be processed; the rest of the page still completes.
#[derive(Debug)]
pub struct ItemFailure {
    pub item_id: String,
    pub error: StorageError,
}

/// Outcome of emptying the trash: successes plus per-item failures, so one bad
/// item never fails the whole request (REQ-TR1, AC-25).
#[derive(Debug, Default)]
pub struct PurgeResult {
    pub deleted: usize,
    pub failed: Vec<ItemFailure>,
    /// `true` when the budget was hit and more trashed items may remain.
    pub truncated: bool,
}

/// Purge every trashed item for `owner_id`, one page at a time. Idempotent.
pub async fn purge_all(
    repo: &(impl DynamoDbRepositoryTrait + ?Sized),
    s3_repo: &(impl S3RepositoryTrait + ?Sized),
    bucket: &str,
    owner_id: &str,
) -> Result<PurgeResult, StorageError> {
    let mut result = PurgeResult::default();
    let mut cursor: Option<String> = None;

    for _ in 0..TRASH_PAGE_BUDGET {
        let (items, next_cursor) = repo.query_trash(owner_id, MAX_PAGE_SIZE, cursor).await?;

        for item in items {
            if item.owner_id != owner_id || !item.trash {
                continue;
            }
            match purge_trashed_item(repo, s3_repo, bucket, &item).await {
                Ok(true) => result.deleted += 1,
                Ok(false) => {}
                Err(error) => result.failed.push(ItemFailure {
                    item_id: item.item_id.clone(),
                    error,
                }),
            }
        }

        match next_cursor {
            Some(next) => cursor = Some(next),
            None => return Ok(result),
        }
    }

    result.truncated = true;
    Ok(result)
}

/// Outcome of restoring every trashed item: successes plus per-item failures.
#[derive(Debug, Default)]
pub struct RestoreResult {
    pub restored: usize,
    pub failed: Vec<ItemFailure>,
    /// `true` when the budget was hit and more trashed items may remain.
    pub truncated: bool,
}

/// Restore every trashed item for `owner_id`, one page at a time. Idempotent:
/// a live item is already restored, and one purged mid-restore is skipped.
pub async fn restore_all(
    repo: &(impl DynamoDbRepositoryTrait + ?Sized),
    owner_id: &str,
) -> Result<RestoreResult, StorageError> {
    let mut result = RestoreResult::default();
    let mut cursor: Option<String> = None;

    for _ in 0..TRASH_PAGE_BUDGET {
        let (items, next_cursor) = repo.query_trash(owner_id, MAX_PAGE_SIZE, cursor).await?;

        for item in items {
            if item.owner_id != owner_id || !item.trash {
                continue;
            }
            match restore(repo, owner_id, &item.item_id).await {
                Ok(_) => result.restored += 1,
                Err(error) => result.failed.push(ItemFailure {
                    item_id: item.item_id.clone(),
                    error,
                }),
            }
        }

        match next_cursor {
            Some(next) => cursor = Some(next),
            None => return Ok(result),
        }
    }

    result.truncated = true;
    Ok(result)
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
    use crate::repository::mock::{MockDynamoDbRepository, MockS3Repository};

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

    fn folder(id: &str) -> Item {
        Item::new_folder(
            id.into(),
            Item::root_parent_id(OWNER),
            "media".into(),
            OWNER.into(),
        )
    }

    #[tokio::test]
    async fn test_trash_swaps_index_keys_and_marks_the_item() {
        let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(file(OWNER))));

        let trashed = trash(&repo, OWNER, "i1").await.unwrap();

        let calls = repo.set_trash_calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0.item_id, "i1");
        assert!(calls[0].1, "trash flag is set; expiry is the sweeper's job");
        assert!(trashed.trash);
    }

    #[tokio::test]
    async fn test_trash_refuses_a_non_empty_folder() {
        let repo = MockDynamoDbRepository::new()
            .with_get_item_response(Ok(Some(folder("f1"))))
            .with_count_children_response(Ok(2));

        let error = trash(&repo, OWNER, "f1").await.unwrap_err();

        assert!(matches!(error, StorageError::FolderNotEmpty { .. }));
        assert!(
            repo.set_trash_calls().is_empty(),
            "a folder with children must never be trashed (it could orphan them)"
        );
    }

    #[tokio::test]
    async fn test_trash_accepts_an_empty_folder() {
        let repo = MockDynamoDbRepository::new()
            .with_get_item_response(Ok(Some(folder("f1"))))
            .with_count_children_response(Ok(0));

        let trashed = trash(&repo, OWNER, "f1").await.unwrap();

        assert!(trashed.trash);
        assert_eq!(repo.set_trash_calls().len(), 1);
    }

    #[tokio::test]
    async fn test_trash_is_idempotent_and_does_not_rewrite() {
        let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(Item {
            trash: true,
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
            trashed_date: Some(100),
            ..file(OWNER)
        })));

        restore(&repo, OWNER, "i1").await.unwrap();

        let calls = repo.set_trash_calls();
        assert_eq!(calls.len(), 1);
        assert!(!calls[0].1, "restore clears the trash flag");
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
    async fn test_purge_all_deletes_every_trashed_item_and_reports_counts() {
        let repo = MockDynamoDbRepository::new()
            .with_query_trash_response(Ok((
                vec![
                    Item {
                        trash: true,
                        ..file(OWNER)
                    },
                    Item {
                        trash: true,
                        trashed_date: Some(5),
                        ..folder("f1")
                    },
                ],
                None,
            )))
            .with_delete_item_if_trashed_response(Ok(true))
            .with_delete_item_if_trashed_response(Ok(true));
        let s3 = MockS3Repository::new();

        let result = purge_all(&repo, &s3, "bucket", OWNER).await.unwrap();

        assert_eq!(result.deleted, 2);
        assert!(result.failed.is_empty());
        assert_eq!(s3.delete_object_calls().len(), 1, "folders have no bytes");
    }

    #[tokio::test]
    async fn test_purge_all_reports_per_item_failures_without_failing_the_call() {
        let repo = MockDynamoDbRepository::new()
            .with_query_trash_response(Ok((
                vec![
                    Item {
                        trash: true,
                        ..file(OWNER)
                    },
                    Item {
                        trash: true,
                        ..file(OWNER)
                    },
                ],
                None,
            )))
            .with_delete_item_if_trashed_response(Err(StorageError::DynamoDb {
                context: "boom".into(),
                source: None,
            }))
            .with_delete_item_if_trashed_response(Ok(true));
        let s3 = MockS3Repository::new();

        let result = purge_all(&repo, &s3, "bucket", OWNER).await.unwrap();

        assert_eq!(result.deleted, 1);
        assert_eq!(result.failed.len(), 1);
        assert_eq!(result.failed[0].item_id, "i1");
    }

    fn trashed(id: &str, owner: &str) -> Item {
        Item {
            trash: true,
            trashed_date: Some(1_000),
            ..Item {
                item_id: id.into(),
                ..file(owner)
            }
        }
    }

    #[tokio::test]
    async fn test_purge_all_follows_the_trash_cursor() {
        let repo = MockDynamoDbRepository::new()
            .with_query_trash_response(Ok((vec![trashed("i1", OWNER)], Some("page-2".into()))))
            .with_query_trash_response(Ok((vec![trashed("i2", OWNER)], None)))
            .with_delete_item_if_trashed_response(Ok(true))
            .with_delete_item_if_trashed_response(Ok(true));
        let s3 = MockS3Repository::new();

        let result = purge_all(&repo, &s3, "bucket", OWNER).await.unwrap();

        assert_eq!(result.deleted, 2, "both pages are purged");
        assert!(!result.truncated, "completed before the budget");
        let scans = repo.query_trash_calls();
        assert_eq!(scans.len(), 2);
        assert_eq!(scans[0].2, None);
        assert_eq!(scans[1].2.as_deref(), Some("page-2"), "cursor is threaded");
    }

    #[tokio::test]
    async fn test_purge_all_reports_truncation_when_the_budget_is_hit() {
        let repo = MockDynamoDbRepository::new()
            .with_query_trash_response(Ok((vec![trashed("i1", OWNER)], Some("p2".into()))))
            .with_query_trash_response(Ok((vec![trashed("i2", OWNER)], Some("p3".into()))))
            .with_query_trash_response(Ok((vec![trashed("i3", OWNER)], Some("p4".into()))))
            .with_delete_item_if_trashed_response(Ok(true))
            .with_delete_item_if_trashed_response(Ok(true))
            .with_delete_item_if_trashed_response(Ok(true));
        let s3 = MockS3Repository::new();

        let result = purge_all(&repo, &s3, "bucket", OWNER).await.unwrap();

        assert_eq!(result.deleted, 3);
        assert!(result.truncated, "a fourth page remains unprocessed");
        assert_eq!(repo.query_trash_calls().len(), 3, "exactly the budget");
    }

    #[tokio::test]
    async fn test_purge_all_skips_rows_that_are_not_this_owners_trash() {
        let repo = MockDynamoDbRepository::new().with_query_trash_response(Ok((
            vec![
                // A stale index row and a foreign owner's row must not be touched.
                file(OWNER),
                trashed("i2", OTHER_OWNER),
            ],
            None,
        )));
        repo.set_strict_mode(true);
        let s3 = MockS3Repository::new();
        s3.set_strict_mode(true);

        let result = purge_all(&repo, &s3, "bucket", OWNER).await.unwrap();

        assert_eq!(result.deleted, 0);
        assert!(result.failed.is_empty(), "skips are not failures");
        assert!(s3.delete_object_calls().is_empty());
    }

    #[tokio::test]
    async fn test_purge_all_on_an_empty_trash_is_a_no_op() {
        let repo = MockDynamoDbRepository::new().with_query_trash_response(Ok((vec![], None)));
        let s3 = MockS3Repository::new();
        s3.set_strict_mode(true);

        let result = purge_all(&repo, &s3, "bucket", OWNER).await.unwrap();

        assert_eq!(result.deleted, 0);
        assert!(result.failed.is_empty());
    }

    #[tokio::test]
    async fn test_purge_all_skips_an_item_restored_mid_purge() {
        let repo = MockDynamoDbRepository::new()
            .with_query_trash_response(Ok((
                vec![Item {
                    trash: true,
                    ..file(OWNER)
                }],
                None,
            )))
            .with_delete_item_if_trashed_response(Ok(false));
        let s3 = MockS3Repository::new();

        let result = purge_all(&repo, &s3, "bucket", OWNER).await.unwrap();

        assert_eq!(result.deleted, 0);
        assert!(result.failed.is_empty(), "a restored item is not a failure");
        assert!(s3.delete_object_calls().is_empty(), "bytes must survive");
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

    #[tokio::test]
    async fn test_restore_all_restores_every_trashed_item_and_reports_counts() {
        let repo = MockDynamoDbRepository::new()
            .with_query_trash_response(Ok((vec![trashed("a", OWNER), trashed("b", OWNER)], None)))
            .with_get_item_response(Ok(Some(trashed("a", OWNER))))
            .with_get_item_response(Ok(Some(trashed("b", OWNER))));

        let result = restore_all(&repo, OWNER).await.unwrap();

        assert_eq!(result.restored, 2);
        assert!(result.failed.is_empty());
        let calls = repo.set_trash_calls();
        assert_eq!(calls.len(), 2);
        assert!(
            calls.iter().all(|(_, trash)| !*trash),
            "restore clears the trash flag"
        );
    }

    #[tokio::test]
    async fn test_restore_all_reports_per_item_failures_without_failing_the_call() {
        let repo = MockDynamoDbRepository::new()
            .with_query_trash_response(Ok((
                vec![trashed("a", OWNER), trashed("gone", OWNER)],
                None,
            )))
            .with_get_item_response(Ok(Some(trashed("a", OWNER))))
            .with_get_item_response(Ok(None));

        let result = restore_all(&repo, OWNER).await.unwrap();

        assert_eq!(result.restored, 1);
        assert_eq!(result.failed.len(), 1);
        assert_eq!(result.failed[0].item_id, "gone");
    }

    #[tokio::test]
    async fn test_restore_all_reports_truncation_when_the_budget_is_hit() {
        let repo = MockDynamoDbRepository::new()
            .with_query_trash_response(Ok((vec![trashed("a", OWNER)], Some("p2".into()))))
            .with_query_trash_response(Ok((vec![trashed("b", OWNER)], Some("p3".into()))))
            .with_query_trash_response(Ok((vec![trashed("c", OWNER)], Some("p4".into()))))
            .with_get_item_response(Ok(Some(trashed("a", OWNER))))
            .with_get_item_response(Ok(Some(trashed("b", OWNER))))
            .with_get_item_response(Ok(Some(trashed("c", OWNER))));

        let result = restore_all(&repo, OWNER).await.unwrap();

        assert_eq!(result.restored, 3);
        assert!(result.truncated, "a fourth page remains unprocessed");
        assert_eq!(repo.query_trash_calls().len(), 3, "exactly the budget");
    }
}

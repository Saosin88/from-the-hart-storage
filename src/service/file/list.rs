use crate::error::StorageError;
use crate::repository::DynamoDbRepositoryTrait;
use crate::service::models::Item;

/// One ancestor of the folder being browsed, root-first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreadcrumbEntry {
    pub item_id: Option<String>,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BrowseResult {
    pub breadcrumb: Vec<BreadcrumbEntry>,
    pub items: Vec<Item>,
    pub next_cursor: Option<String>,
    /// Direct-child count from a `Select=COUNT` query (folder summary, US12).
    pub child_count: i32,
}

/// Load one item that the caller is allowed to see. Trashed items are invisible
/// from normal reads (US2), and a foreign owner is indistinguishable from absent.
pub async fn load_owned_item(
    repo: &(impl DynamoDbRepositoryTrait + ?Sized),
    owner_id: &str,
    item_id: &str,
) -> Result<Item, StorageError> {
    let item = repo
        .get_item(item_id)
        .await?
        .ok_or_else(|| StorageError::NotFound {
            context: format!("item {item_id} not found"),
        })?;

    if item.owner_id != owner_id || item.trash {
        return Err(StorageError::NotFound {
            context: format!("item {item_id} not visible to {owner_id}"),
        });
    }

    Ok(item)
}

/// Ancestor chain for a folder, root-first (excluding the folder itself).
async fn build_breadcrumb(
    repo: &(impl DynamoDbRepositoryTrait + ?Sized),
    owner_id: &str,
    folder: &Item,
) -> Result<Vec<BreadcrumbEntry>, StorageError> {
    let mut chain = Vec::new();
    let mut parent_id = folder.parent_id.clone();

    // Depth-bounded: a corrupt parent cycle cannot spin forever.
    for _ in 0..64 {
        if parent_id.starts_with("ROOT#") || parent_id.is_empty() {
            break;
        }
        let Some(parent) = repo.get_item(&parent_id).await? else {
            // Dangling parent: stop rather than fail the whole browse.
            break;
        };
        if parent.owner_id != owner_id {
            break;
        }
        chain.push(BreadcrumbEntry {
            item_id: Some(parent.item_id.clone()),
            name: parent.name.clone(),
        });
        parent_id = parent.parent_id.clone();
    }

    chain.reverse();
    Ok(chain)
}

/// Browse a folder (or the library root when `folder_id` is `None`).
pub async fn browse(
    repo: &(impl DynamoDbRepositoryTrait + ?Sized),
    owner_id: &str,
    folder_id: Option<&str>,
    limit: i32,
    cursor: Option<String>,
) -> Result<BrowseResult, StorageError> {
    let (parent_id, breadcrumb) = match folder_id {
        None => (Item::root_parent_id(owner_id), Vec::new()),
        Some(folder_id) => {
            let folder = load_owned_item(repo, owner_id, folder_id).await?;
            if !folder.is_folder() {
                return Err(StorageError::InvalidRequest {
                    context: "cannot browse a file; omit the trailing slash to fetch it"
                        .to_string(),
                    source: None,
                });
            }
            let mut breadcrumb = build_breadcrumb(repo, owner_id, &folder).await?;
            breadcrumb.push(BreadcrumbEntry {
                item_id: Some(folder.item_id.clone()),
                name: folder.name.clone(),
            });
            (folder.item_id, breadcrumb)
        }
    };

    let (items, next_cursor) = repo.query_children(&parent_id, limit, cursor).await?;
    let child_count = repo.count_children(&parent_id).await?;

    // The children index is owner-agnostic (uploader-owns), so authorization
    // happens here: never return another owner's row (AC-19).
    let items: Vec<Item> = items
        .into_iter()
        .filter(|item| item.owner_id == owner_id && !item.trash)
        .collect();
    Ok(BrowseResult {
        breadcrumb,
        items,
        next_cursor,
        child_count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::mock::MockDynamoDbRepository;
    use crate::service::models::{ItemKind, MediaType};

    const OWNER: &str = "550e8400-e29b-41d4-a716-446655440000";
    const OTHER_OWNER: &str = "6ba7b810-9dad-11d1-80b4-00c04fd430c8";

    fn folder(id: &str, parent: &str, name: &str, owner: &str) -> Item {
        Item::new_folder(id.into(), parent.into(), name.into(), owner.into())
    }

    fn file(id: &str, parent: &str, name: &str, owner: &str) -> Item {
        Item::new_file(
            id.into(),
            parent.into(),
            name.into(),
            owner.into(),
            "image/jpeg".into(),
            10,
        )
    }

    #[tokio::test]
    async fn test_browse_root_uses_owner_root_parent_and_no_breadcrumb() {
        let repo = MockDynamoDbRepository::new()
            .with_query_children_response(Ok((
                vec![file("i1", &Item::root_parent_id(OWNER), "a", OWNER)],
                None,
            )))
            .with_count_children_response(Ok(1));

        let result = browse(&repo, OWNER, None, 50, None).await.unwrap();

        assert!(result.breadcrumb.is_empty());
        assert_eq!(result.items.len(), 1);
        assert_eq!(result.child_count, 1);
        assert_eq!(
            repo.query_children_calls()[0].0,
            Item::root_parent_id(OWNER),
            "root browse queries ROOT#{{owner_id}}"
        );
    }

    #[tokio::test]
    async fn test_browse_folder_builds_root_first_breadcrumb() {
        let repo = MockDynamoDbRepository::new()
            .with_get_item_response(Ok(Some(folder("f2", "f1", "photos", OWNER))))
            .with_get_item_response(Ok(Some(folder(
                "f1",
                &Item::root_parent_id(OWNER),
                "media",
                OWNER,
            ))))
            .with_query_children_response(Ok((vec![], None)))
            .with_count_children_response(Ok(0));

        let result = browse(&repo, OWNER, Some("f2"), 50, None).await.unwrap();

        assert_eq!(
            result.breadcrumb,
            vec![
                BreadcrumbEntry {
                    item_id: Some("f1".into()),
                    name: "media".into()
                },
                BreadcrumbEntry {
                    item_id: Some("f2".into()),
                    name: "photos".into()
                },
            ]
        );
    }

    #[tokio::test]
    async fn test_browse_rejects_file_as_folder() {
        let repo = MockDynamoDbRepository::new()
            .with_get_item_response(Ok(Some(file("i1", "f1", "a.jpg", OWNER))));

        let error = browse(&repo, OWNER, Some("i1"), 50, None)
            .await
            .unwrap_err();
        assert!(matches!(error, StorageError::InvalidRequest { .. }));
    }

    #[tokio::test]
    async fn test_browse_missing_folder_is_not_found() {
        let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(None));
        let error = browse(&repo, OWNER, Some("nope"), 50, None)
            .await
            .unwrap_err();
        assert!(matches!(error, StorageError::NotFound { .. }));
        assert!(
            repo.query_children_calls().is_empty(),
            "no children query for a missing folder"
        );
    }

    #[tokio::test]
    async fn test_browse_foreign_or_trashed_folder_is_not_found() {
        for item in [
            folder("f1", &Item::root_parent_id(OTHER_OWNER), "x", OTHER_OWNER),
            Item {
                trash: true,
                ..folder("f1", &Item::root_parent_id(OWNER), "x", OWNER)
            },
        ] {
            let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(item)));
            let error = browse(&repo, OWNER, Some("f1"), 50, None)
                .await
                .unwrap_err();
            assert!(matches!(error, StorageError::NotFound { .. }));
        }
    }

    #[tokio::test]
    async fn test_browse_filters_rows_owned_by_someone_else() {
        // Owner-agnostic index: a collaborator's upload shares this parent.
        let repo = MockDynamoDbRepository::new()
            .with_query_children_response(Ok((
                vec![
                    file("mine", &Item::root_parent_id(OWNER), "mine.jpg", OWNER),
                    file(
                        "theirs",
                        &Item::root_parent_id(OWNER),
                        "theirs.jpg",
                        OTHER_OWNER,
                    ),
                ],
                None,
            )))
            .with_count_children_response(Ok(2));

        let result = browse(&repo, OWNER, None, 50, None).await.unwrap();

        assert_eq!(result.items.len(), 1);
        assert_eq!(result.items[0].item_id, "mine");
        assert_eq!(result.child_count, 2, "count includes other owners' rows");
    }

    #[tokio::test]
    async fn test_browse_filters_trashed_rows() {
        let repo = MockDynamoDbRepository::new()
            .with_query_children_response(Ok((
                vec![Item {
                    trash: true,
                    ..file("gone", &Item::root_parent_id(OWNER), "gone.jpg", OWNER)
                }],
                None,
            )))
            .with_count_children_response(Ok(0));

        let result = browse(&repo, OWNER, None, 50, None).await.unwrap();
        assert!(result.items.is_empty());
    }

    #[tokio::test]
    async fn test_browse_returns_cursor_and_keeps_folder_first_order() {
        let repo = MockDynamoDbRepository::new()
            .with_query_children_response(Ok((
                vec![
                    folder("f1", &Item::root_parent_id(OWNER), "2024", OWNER),
                    file("i1", &Item::root_parent_id(OWNER), "a.jpg", OWNER),
                ],
                Some("cursor-1".into()),
            )))
            .with_count_children_response(Ok(2));

        let result = browse(&repo, OWNER, None, 50, None).await.unwrap();

        assert_eq!(result.next_cursor.as_deref(), Some("cursor-1"));
        assert_eq!(result.items[0].kind, ItemKind::Folder);
        assert_eq!(result.items[1].kind, ItemKind::File);
        assert_eq!(result.items[1].media_type, MediaType::Image);
    }

    #[tokio::test]
    async fn test_empty_folder_returns_empty_page_and_no_cursor() {
        let repo = MockDynamoDbRepository::new()
            .with_get_item_response(Ok(Some(folder(
                "f1",
                &Item::root_parent_id(OWNER),
                "empty",
                OWNER,
            ))))
            .with_query_children_response(Ok((vec![], None)))
            .with_count_children_response(Ok(0));

        let result = browse(&repo, OWNER, Some("f1"), 50, None).await.unwrap();
        assert!(result.items.is_empty());
        assert_eq!(result.next_cursor, None);
        assert_eq!(result.breadcrumb.len(), 1);
    }
}

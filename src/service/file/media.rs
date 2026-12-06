use crate::error::StorageError;
use crate::repository::DynamoDbRepositoryTrait;
use crate::service::models::Item;

/// One page of the media timeline (images + videos), newest first by
/// `sort_date` (EXIF capture date, else upload date). Single sparse-index query.
pub async fn timeline(
    repo: &(impl DynamoDbRepositoryTrait + ?Sized),
    owner_id: &str,
    limit: i32,
    cursor: Option<String>,
) -> Result<(Vec<Item>, Option<String>), StorageError> {
    let (items, next_cursor) = repo.query_media(owner_id, limit, cursor).await?;

    // Defense in depth: the media index is owner-scoped, but a shared-library
    // merge will land here later, so filter to this owner for now.
    let items = items
        .into_iter()
        .filter(|item| item.owner_id == owner_id && !item.trash && item.is_media())
        .collect();

    Ok((items, next_cursor))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::mock::MockDynamoDbRepository;
    use crate::service::models::MediaType;

    const OWNER: &str = "550e8400-e29b-41d4-a716-446655440000";
    const OTHER_OWNER: &str = "6ba7b810-9dad-11d1-80b4-00c04fd430c8";

    fn media(id: &str, owner: &str, content_type: &str, sort_date: i64) -> Item {
        let mut item = Item::new_file(
            id.into(),
            "f1".into(),
            format!("{id}.jpg"),
            owner.into(),
            content_type.into(),
            10,
        );
        item.sort_date = sort_date;
        item
    }

    #[tokio::test]
    async fn test_timeline_is_a_single_query_paginated() {
        let repo = MockDynamoDbRepository::new().with_query_media_response(Ok((
            vec![media("new", OWNER, "image/jpeg", 2_000)],
            Some("next".into()),
        )));

        let (items, cursor) = timeline(&repo, OWNER, 50, None).await.unwrap();

        assert_eq!(items.len(), 1);
        assert_eq!(cursor.as_deref(), Some("next"));
        let calls = repo.query_media_calls();
        assert_eq!(calls.len(), 1, "timeline is one query");
        assert_eq!(calls[0].0, OWNER);
    }

    #[tokio::test]
    async fn test_timeline_excludes_non_media_and_foreign_and_trashed() {
        let repo = MockDynamoDbRepository::new().with_query_media_response(Ok((
            vec![
                media("photo", OWNER, "image/jpeg", 3),
                media("clip", OWNER, "video/mp4", 2),
                media("song", OWNER, "audio/mpeg", 1),
                media("theirs", OTHER_OWNER, "image/png", 4),
                Item {
                    trash: true,
                    ..media("binned", OWNER, "image/png", 5)
                },
            ],
            None,
        )));

        let (items, _) = timeline(&repo, OWNER, 50, None).await.unwrap();

        let ids: Vec<&str> = items.iter().map(|item| item.item_id.as_str()).collect();
        assert_eq!(ids, vec!["photo", "clip"]);
        assert_eq!(items[0].media_type, MediaType::Image);
        assert_eq!(items[1].media_type, MediaType::Video);
    }

    #[tokio::test]
    async fn test_timeline_passes_cursor_through() {
        let repo = MockDynamoDbRepository::new().with_query_media_response(Ok((vec![], None)));

        let _ = timeline(&repo, OWNER, 10, Some("cursor-2".into()))
            .await
            .unwrap();

        assert_eq!(repo.query_media_calls()[0].2.as_deref(), Some("cursor-2"));
    }

    #[tokio::test]
    async fn test_empty_library_returns_empty_page() {
        let repo = MockDynamoDbRepository::new().with_query_media_response(Ok((vec![], None)));

        let (items, cursor) = timeline(&repo, OWNER, 50, None).await.unwrap();
        assert!(items.is_empty());
        assert_eq!(cursor, None);
    }
}

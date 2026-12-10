use crate::{
    handler::http::{
        dto::{DataResponse, ItemSummary, SigningContext, TimelineData},
        entitlement::StorageUser,
        error::HttpError,
        support::{OwnerParams, PageParams, protected, require_signer, verify_owner},
    },
    service::file::media,
    state::AppState,
};
use aide::transform::TransformOperation;
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};

/// `GET /storage/{owner_id}/media` — images and videos, newest first.
pub async fn timeline(
    State(state): State<AppState>,
    StorageUser(acting_identity): StorageUser,
    Path(OwnerParams { owner_id }): Path<OwnerParams>,
    Query(params): Query<PageParams>,
) -> Result<Response, HttpError> {
    verify_owner(&owner_id, &acting_identity)?;

    let signer = require_signer(&state)?;
    let signing = SigningContext::owner(&signer);

    let (items, next_cursor) = media::timeline(
        state.dynamo_db_repository.as_ref(),
        &owner_id,
        params.page_size(),
        params.cursor,
    )
    .await?;

    let data = TimelineData {
        items: items
            .iter()
            .map(|item| ItemSummary::from_item(item, &signing))
            .collect(),
        next_cursor,
    };

    Ok((StatusCode::OK, Json(DataResponse { data })).into_response())
}

pub fn timeline_docs(op: TransformOperation) -> TransformOperation {
    protected(op)
        .description(
            "Flat chronological timeline of images and videos, newest first.\n\n\
            Ordering uses the EXIF capture date (`DateTimeOriginal`) when present \
            and the upload date otherwise. Only media items carry index keys, so \
            this is one sparse-index query per page — no materialisation.\n\n\
            Each item carries signed `thumbnail_url`, `file_url`, and `download_url` \
            values so the grid renders from a single response.",
        )
        .summary("Media timeline")
        .tag("Storage")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::mock::MockDynamoDbRepository;
    use crate::service::access::{CloudFrontSigner, tests::VALID_TEST_KEY};
    use crate::service::models::Item;
    use std::sync::Arc;

    const OWNER: &str = "550e8400-e29b-41d4-a716-446655440000";

    fn state(repo: MockDynamoDbRepository) -> AppState {
        AppState::new(Arc::new(repo)).with_http(
            Some(Arc::new(
                CloudFrontSigner::new(VALID_TEST_KEY, "K1".to_string(), "example.com".to_string())
                    .unwrap(),
            )),
            Some("example.com".to_string()),
        )
    }

    fn photo(id: &str, sort_date: i64) -> Item {
        let mut item = Item::new_file(
            id.into(),
            "f1".into(),
            format!("{id}.jpg"),
            OWNER.into(),
            "image/jpeg".into(),
            10,
        );
        item.sort_date = sort_date;
        item.thumbnail_state = crate::service::models::ThumbnailState::Ready;
        item
    }

    #[tokio::test]
    async fn test_timeline_returns_signed_items_and_cursor() {
        let repo = MockDynamoDbRepository::new().with_query_media_response(Ok((
            vec![photo("new", 2_000), photo("old", 1_000)],
            Some("cursor".into()),
        )));

        let response = timeline(
            State(state(repo.clone())),
            StorageUser(OWNER.to_string()),
            Path(OwnerParams {
                owner_id: OWNER.to_string(),
            }),
            Query(PageParams::default()),
        )
        .await
        .unwrap();

        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();

        assert_eq!(json["data"]["items"][0]["item_id"], "new");
        assert_eq!(json["data"]["next_cursor"], "cursor");
        assert!(
            json["data"]["items"][0]["thumbnail_url"]
                .as_str()
                .unwrap()
                .contains("_thumb")
        );
        assert_eq!(repo.query_media_calls().len(), 1);
    }

    #[tokio::test]
    async fn test_timeline_owner_mismatch_is_not_found() {
        let repo = MockDynamoDbRepository::new();
        repo.set_strict_mode(true);

        let error = timeline(
            State(state(repo)),
            StorageUser(OWNER.to_string()),
            Path(OwnerParams {
                owner_id: "6ba7b810-9dad-11d1-80b4-00c04fd430c8".to_string(),
            }),
            Query(PageParams::default()),
        )
        .await
        .unwrap_err();

        assert_eq!(error.status, StatusCode::NOT_FOUND);
    }
}

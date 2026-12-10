use crate::{
    handler::http::{
        dto::{
            BreadcrumbEntryData, BrowseData, DataResponse, ItemDetail, ItemResponse, ItemSummary,
            SigningContext,
        },
        entitlement::StorageUser,
        error::HttpError,
        support::{
            ItemPathParams, OwnerParams, PageParams, protected, require_signer, verify_owner,
        },
    },
    service::file::{get, list},
    state::AppState,
};
use aide::transform::TransformOperation;
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};

/// `GET /storage/{owner_id}` and `/storage/{owner_id}/` — browse the library root.
pub async fn browse_root(
    State(state): State<AppState>,
    StorageUser(acting_identity): StorageUser,
    Path(OwnerParams { owner_id }): Path<OwnerParams>,
    Query(params): Query<PageParams>,
) -> Result<Response, HttpError> {
    verify_owner(&owner_id, &acting_identity)?;
    browse(&state, &owner_id, None, params).await
}

/// `GET /storage/{owner_id}/{folder_id}/` — browse one folder.
pub async fn browse_folder(
    State(state): State<AppState>,
    StorageUser(acting_identity): StorageUser,
    Path(ItemPathParams { owner_id, item_id }): Path<ItemPathParams>,
    Query(params): Query<PageParams>,
) -> Result<Response, HttpError> {
    verify_owner(&owner_id, &acting_identity)?;
    browse(&state, &owner_id, Some(item_id), params).await
}

async fn browse(
    state: &AppState,
    owner_id: &str,
    folder_id: Option<String>,
    params: PageParams,
) -> Result<Response, HttpError> {
    let signer = require_signer(state)?;
    let signing = SigningContext::owner(&signer);

    let page = list::browse(
        state.dynamo_db_repository.as_ref(),
        owner_id,
        folder_id.as_deref(),
        params.page_size(),
        params.cursor,
    )
    .await?;

    let data = BrowseData {
        breadcrumb: page
            .breadcrumb
            .into_iter()
            .map(|entry| BreadcrumbEntryData {
                item_id: entry.item_id,
                name: entry.name,
            })
            .collect(),
        items: page
            .items
            .iter()
            .map(|item| ItemSummary::from_item(item, &signing))
            .collect(),
        next_cursor: page.next_cursor,
        child_count: page.child_count,
    };

    Ok((StatusCode::OK, Json(DataResponse { data })).into_response())
}

/// `GET /storage/{owner_id}/{item_id}` — full detail for one item.
pub async fn detail(
    State(state): State<AppState>,
    StorageUser(acting_identity): StorageUser,
    Path(ItemPathParams { owner_id, item_id }): Path<ItemPathParams>,
) -> Result<Response, HttpError> {
    verify_owner(&owner_id, &acting_identity)?;

    let signer = require_signer(&state)?;
    let signing = SigningContext::owner(&signer);

    let item = get::get_item(state.dynamo_db_repository.as_ref(), &owner_id, &item_id).await?;

    Ok((
        StatusCode::OK,
        Json(ItemResponse {
            data: ItemDetail::from_item(&item, Some(&signing)),
        }),
    )
        .into_response())
}

pub fn browse_root_docs(op: TransformOperation) -> TransformOperation {
    protected(op)
        .description(
            "List the library root: subfolders first, then files.\n\n\
            Every file carries an already-signed `file_url` and `download_url` and, \
            once generated (`thumbnail_state: \"READY\"`), a signed `thumbnail_url`, \
            so a page renders with no follow-up calls. \
            Paginate with the opaque `next_cursor`.\n\n\
            `limit` defaults to 50 and is clamped to 100.\n\n\
            The response also carries the folder summary: `child_count` (exact,\n\
            from a COUNT query).",
        )
        .summary("Browse the library root")
        .tag("Storage")
}

pub fn browse_folder_docs(op: TransformOperation) -> TransformOperation {
    protected(op)
        .description(
            "List one folder's direct children plus the breadcrumb chain.\n\n\
            The trailing slash selects folder browsing; without it the same path \
            addresses a single item.",
        )
        .summary("Browse a folder")
        .tag("Storage")
}

pub fn detail_docs(op: TransformOperation) -> TransformOperation {
    protected(op)
        .description(
            "Full metadata for one file or folder, including `media_metadata` \
            (image dimensions/EXIF/GPS, audio duration/tags, PDF page count/author), \
            `thumbnail_state`, and signed `file_url` + `download_url`.\n\n\
            Browse omits `media_metadata` to keep page payloads lean; this is the \
            detail/info panel.",
        )
        .summary("Get item detail")
        .tag("Storage")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::mock::MockDynamoDbRepository;
    use crate::service::access::CloudFrontSigner;
    use crate::service::access::tests::VALID_TEST_KEY;
    use crate::service::models::Item;
    use std::sync::Arc;

    const OWNER: &str = "550e8400-e29b-41d4-a716-446655440000";
    const OTHER: &str = "6ba7b810-9dad-11d1-80b4-00c04fd430c8";

    fn state(repo: MockDynamoDbRepository, signer: bool) -> AppState {
        let state = AppState::new(Arc::new(repo));
        if signer {
            state.with_http(
                Some(Arc::new(
                    CloudFrontSigner::new(
                        VALID_TEST_KEY,
                        "K1".to_string(),
                        "example.com".to_string(),
                    )
                    .unwrap(),
                )),
                Some("example.com".to_string()),
            )
        } else {
            state
        }
    }

    fn file(id: &str, parent: &str) -> Item {
        Item::new_file(
            id.into(),
            parent.into(),
            "cat.jpg".into(),
            OWNER.into(),
            "image/jpeg".into(),
            10,
        )
    }

    async fn body(response: Response) -> serde_json::Value {
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn test_browse_root_returns_items_with_signed_urls() {
        let repo = MockDynamoDbRepository::new()
            .with_query_children_response(Ok((
                vec![file("i1", &Item::root_parent_id(OWNER))],
                Some("next".into()),
            )))
            .with_count_children_response(Ok(1));

        let response = browse_root(
            State(state(repo.clone(), true)),
            StorageUser(OWNER.to_string()),
            Path(OwnerParams {
                owner_id: OWNER.to_string(),
            }),
            Query(PageParams::default()),
        )
        .await
        .unwrap();

        let json = body(response).await;
        assert_eq!(json["data"]["items"][0]["item_id"], "i1");
        assert!(
            json["data"]["items"][0]["file_url"]
                .as_str()
                .unwrap()
                .contains("example.com")
        );
        assert_eq!(json["data"]["next_cursor"], "next");
        assert_eq!(json["data"]["child_count"], 1);
        assert_eq!(repo.query_children_calls()[0].0, format!("ROOT#{OWNER}"));
    }

    #[tokio::test]
    async fn test_browse_root_without_signer_is_service_unavailable() {
        let repo = MockDynamoDbRepository::new();
        repo.set_strict_mode(true);

        let error = browse_root(
            State(state(repo, false)),
            StorageUser(OWNER.to_string()),
            Path(OwnerParams {
                owner_id: OWNER.to_string(),
            }),
            Query(PageParams::default()),
        )
        .await
        .unwrap_err();

        assert_eq!(error.status, StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn test_browse_folder_passes_folder_id() {
        let repo = MockDynamoDbRepository::new()
            .with_get_item_response(Ok(Some(Item::new_folder(
                "f1".into(),
                format!("ROOT#{OWNER}"),
                "media".into(),
                OWNER.into(),
            ))))
            .with_query_children_response(Ok((vec![], None)))
            .with_count_children_response(Ok(0));

        let response = browse_folder(
            State(state(repo.clone(), true)),
            StorageUser(OWNER.to_string()),
            Path(ItemPathParams {
                owner_id: OWNER.to_string(),
                item_id: "f1".to_string(),
            }),
            Query(PageParams::default()),
        )
        .await
        .unwrap();

        let json = body(response).await;
        assert_eq!(json["data"]["breadcrumb"][0]["name"], "media");
        assert_eq!(repo.query_children_calls()[0].0, "f1");
    }

    #[tokio::test]
    async fn test_owner_mismatch_is_not_found_before_any_query() {
        let repo = MockDynamoDbRepository::new();
        repo.set_strict_mode(true);

        let error = browse_root(
            State(state(repo, true)),
            StorageUser(OWNER.to_string()),
            Path(OwnerParams {
                owner_id: OTHER.to_string(),
            }),
            Query(PageParams::default()),
        )
        .await
        .unwrap_err();

        assert_eq!(error.status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn test_malformed_owner_is_bad_request() {
        let repo = MockDynamoDbRepository::new();
        repo.set_strict_mode(true);

        let error = browse_root(
            State(state(repo, true)),
            StorageUser(OWNER.to_string()),
            Path(OwnerParams {
                owner_id: "not-a-uuid".to_string(),
            }),
            Query(PageParams::default()),
        )
        .await
        .unwrap_err();

        assert_eq!(error.status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn test_detail_returns_full_metadata() {
        let mut item = file("i1", "f1");
        item.media_metadata =
            Some(crate::service::models::metadata::tests::MetadataFixture::image());
        let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(item)));

        let response = detail(
            State(state(repo, true)),
            StorageUser(OWNER.to_string()),
            Path(ItemPathParams {
                owner_id: OWNER.to_string(),
                item_id: "i1".to_string(),
            }),
        )
        .await
        .unwrap();

        let json = body(response).await;
        assert_eq!(json["data"]["item_id"], "i1");
        assert_eq!(json["data"]["media_metadata"]["type"], "image");
        assert!(json["data"]["file_url"].as_str().unwrap().contains("i1?"));
    }

    #[tokio::test]
    async fn test_detail_missing_item_is_not_found() {
        let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(None));

        let error = detail(
            State(state(repo, true)),
            StorageUser(OWNER.to_string()),
            Path(ItemPathParams {
                owner_id: OWNER.to_string(),
                item_id: "missing".to_string(),
            }),
        )
        .await
        .unwrap_err();

        assert_eq!(error.status, StatusCode::NOT_FOUND);
    }
}

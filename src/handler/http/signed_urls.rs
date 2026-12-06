use crate::{
    config::MAX_PAGE_SIZE,
    handler::http::{
        dto::{
            SignUrlRequest, SignUrlRequests, SignedUrlData, SignedUrlsData, SignedUrlsResponse,
            SigningContext,
        },
        entitlement::StorageUser,
        error::HttpError,
        support::{protected, require_signer},
    },
    service::file::list::load_owned_item,
    state::AppState,
};
use aide::transform::TransformOperation;
use axum::{
    Json,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};

/// `POST /storage/signed-urls` — sign N file/thumbnail URLs in one call.
pub async fn sign_urls(
    State(state): State<AppState>,
    StorageUser(acting_identity): StorageUser,
    Json(body): Json<SignUrlRequests>,
) -> Result<Response, HttpError> {
    if body.items.is_empty() {
        return Err(HttpError::bad_request(Some(
            "items must not be empty".to_string(),
        )));
    }
    if body.items.len() > MAX_PAGE_SIZE as usize {
        return Err(HttpError::bad_request(Some(format!(
            "at most {MAX_PAGE_SIZE} items per call"
        ))));
    }

    let signer = require_signer(&state)?;
    let signing = SigningContext::owner(&signer);

    let mut urls = Vec::with_capacity(body.items.len());
    for SignUrlRequest { item_id, thumbnail } in body.items {
        // Loading the item is also the authorization check.
        let item = load_owned_item(
            state.dynamo_db_repository.as_ref(),
            &acting_identity,
            &item_id,
        )
        .await?;

        let signed =
            signer.sign_resource(&item.owner_id, &item.item_id, thumbnail, signing.ttl_secs)?;
        urls.push(SignedUrlData {
            item_id,
            thumbnail,
            url: signed.url,
            expires_at: signed.expires_at,
        });
    }

    Ok((
        StatusCode::OK,
        Json(SignedUrlsResponse {
            data: SignedUrlsData { urls },
        }),
    )
        .into_response())
}

pub fn sign_urls_docs(op: TransformOperation) -> TransformOperation {
    protected(op)
        .description(
            "Sign up to 100 file or thumbnail URLs in one call — for galleries that \
            need URLs beyond the currently loaded page.\n\n\
            Each URL is scoped to a single object (`/{owner_id}/{item_id}` or its \
            `_thumb` derivative) and expires. There is no directory-wide signed \
            cookie endpoint.",
        )
        .summary("Batch-sign file URLs")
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
            None,
        )
    }

    fn file(id: &str) -> Item {
        Item::new_file(
            id.into(),
            "f1".into(),
            format!("{id}.jpg"),
            OWNER.into(),
            "image/jpeg".into(),
            10,
        )
    }

    #[tokio::test]
    async fn test_signs_file_and_thumbnail_urls() {
        let repo = MockDynamoDbRepository::new()
            .with_get_item_response(Ok(Some(file("i1"))))
            .with_get_item_response(Ok(Some(file("i1"))));

        let response = sign_urls(
            State(state(repo)),
            StorageUser(OWNER.to_string()),
            Json(SignUrlRequests {
                items: vec![
                    SignUrlRequest {
                        item_id: "i1".to_string(),
                        thumbnail: false,
                    },
                    SignUrlRequest {
                        item_id: "i1".to_string(),
                        thumbnail: true,
                    },
                ],
            }),
        )
        .await
        .unwrap();

        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();

        let urls = json["data"]["urls"].as_array().unwrap();
        assert_eq!(urls.len(), 2);
        assert!(urls[0]["url"].as_str().unwrap().contains("/i1?"));
        assert!(urls[1]["url"].as_str().unwrap().contains("/i1_thumb?"));
    }

    #[tokio::test]
    async fn test_foreign_item_is_not_found() {
        let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(Item {
            owner_id: "6ba7b810-9dad-11d1-80b4-00c04fd430c8".into(),
            ..file("i1")
        })));

        let error = sign_urls(
            State(state(repo)),
            StorageUser(OWNER.to_string()),
            Json(SignUrlRequests {
                items: vec![SignUrlRequest {
                    item_id: "i1".to_string(),
                    thumbnail: false,
                }],
            }),
        )
        .await
        .unwrap_err();

        assert_eq!(error.status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn test_empty_request_is_bad_request() {
        let repo = MockDynamoDbRepository::new();
        repo.set_strict_mode(true);

        let error = sign_urls(
            State(state(repo)),
            StorageUser(OWNER.to_string()),
            Json(SignUrlRequests { items: vec![] }),
        )
        .await
        .unwrap_err();

        assert_eq!(error.status, StatusCode::BAD_REQUEST);
    }
}

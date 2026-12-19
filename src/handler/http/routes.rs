use crate::{
    handler::http::{
        bulk, correlation::request_span, entitlement::entitlement_gate, folder, health, item, list,
        media, openapi::create_api_docs, signed_urls, trash, upload,
    },
    state::AppState,
};

use aide::{
    axum::{ApiRouter, routing},
    openapi::OpenApi,
    swagger::Swagger,
};
use axum::{Extension, Json, Router, middleware, response::IntoResponse};

pub fn configure_routes(state: AppState) -> Router {
    let mut api = OpenApi::default();

    // Protected: every route here requires the "storage" entitlement. Reserved
    // segments (uploads/folders/bulk/signed-urls/media/trash) are declared before
    // the `{item_id}` wildcard, which axum resolves in favour of static segments.
    let protected_router = ApiRouter::new()
        .api_route(
            "/uploads",
            routing::post_with(upload::create_uploads, upload::create_uploads_docs),
        )
        .api_route(
            "/folders",
            routing::post_with(folder::create, folder::create_docs),
        )
        .api_route(
            "/bulk",
            routing::post_with(bulk::bulk_items, bulk::bulk_items_docs),
        )
        .api_route(
            "/signed-urls",
            routing::post_with(signed_urls::sign_urls, signed_urls::sign_urls_docs),
        )
        .api_route(
            "/{owner_id}",
            routing::get_with(list::browse_root, list::browse_root_docs),
        )
        .api_route(
            "/{owner_id}/",
            routing::get_with(list::browse_root, list::browse_root_docs),
        )
        .api_route(
            "/{owner_id}/media",
            routing::get_with(media::timeline, media::timeline_docs),
        )
        .api_route(
            "/{owner_id}/trash",
            routing::get_with(trash::list_trash, trash::list_trash_docs),
        )
        .api_route(
            "/{owner_id}/trash/purge",
            routing::post_with(trash::purge_trash, trash::purge_trash_docs),
        )
        .api_route(
            "/{owner_id}/trash/restore",
            routing::post_with(trash::restore_trash, trash::restore_trash_docs),
        )
        .api_route(
            "/{owner_id}/{item_id}",
            routing::get_with(list::detail, list::detail_docs)
                .patch_with(item::update, item::update_docs)
                .delete_with(item::delete_item, item::delete_item_docs),
        )
        .api_route(
            "/{owner_id}/{item_id}/",
            routing::get_with(list::browse_folder, list::browse_folder_docs),
        )
        .api_route(
            "/{owner_id}/{item_id}/trash",
            routing::post_with(trash::trash_item, trash::trash_item_docs),
        )
        .api_route(
            "/{owner_id}/{item_id}/restore",
            routing::post_with(trash::restore_item, trash::restore_item_docs),
        )
        .route_layer(middleware::from_fn(entitlement_gate))
        .route_layer(middleware::from_fn(request_span));

    // Public surface: no gate, still correlation-scoped.
    let public_router = ApiRouter::new()
        .api_route(
            "/health",
            routing::get_with(health::health, health::health_docs),
        )
        .route(
            "/documentation/openapi.json",
            routing::get_with(
                |Extension(api): Extension<OpenApi>| async move { Json(api).into_response() },
                |op| {
                    op.description(
                        "Complete OpenAPI 3.0 specification for this API in JSON format.",
                    )
                    .summary("Get OpenAPI specification")
                    .tag("Documentation")
                },
            ),
        )
        .route(
            "/documentation",
            Swagger::new("/storage/documentation/openapi.json")
                .with_title("From The Hart Storage API")
                .axum_route(),
        )
        .route_layer(middleware::from_fn(request_span));

    let storage_router = public_router.merge(protected_router);

    ApiRouter::new()
        .nest("/storage", storage_router)
        .finish_api_with(&mut api, create_api_docs)
        .layer(Extension(api))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::mock::MockDynamoDbRepository;
    use crate::service::access::{CloudFrontSigner, tests::VALID_TEST_KEY};
    use axum::http::StatusCode;
    use axum_test::TestServer;
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use serde_json::json;
    use std::sync::Arc;

    const AUTH_HEADER: &str = "X-From-The-Hart-Authorization";
    const IDENTITY: &str = "550e8400-e29b-41d4-a716-446655440000";
    const OTHER_IDENTITY: &str = "6ba7b810-9dad-11d1-80b4-00c04fd430c8";
    const ITEM: &str = "0190b0a0-0000-7000-8000-000000000000";

    fn build_state(repo: MockDynamoDbRepository) -> AppState {
        AppState::new(Arc::new(repo))
            .with_storage(
                Arc::new(crate::repository::mock::MockS3Repository::new()),
                "bucket".to_string(),
            )
            .with_http(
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
    }

    /// Panics on any repository call — proves a denied request never reached business logic.
    fn strict_state() -> AppState {
        let repo = MockDynamoDbRepository::new();
        repo.set_strict_mode(true);
        build_state(repo)
    }

    fn bearer(payload: serde_json::Value) -> String {
        let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256","typ":"JWT"}"#);
        let body = URL_SAFE_NO_PAD.encode(payload.to_string());
        format!("Bearer {header}.{body}.fake_signature")
    }

    fn claims_json(extra: serde_json::Value) -> serde_json::Value {
        let mut base = json!({
            "acting_identity": IDENTITY,
            "identities": { IDENTITY: ["owner"] },
            "entitlements": ["storage"],
        });
        base.as_object_mut()
            .unwrap()
            .extend(extra.as_object().cloned().unwrap_or_default());
        base
    }

    fn entitled_bearer() -> String {
        bearer(claims_json(json!({})))
    }

    fn unentitled_bearer() -> String {
        bearer(claims_json(json!({"entitlements": []})))
    }

    #[tokio::test]
    async fn test_protected_route_requires_entitlement() {
        let server = TestServer::new(configure_routes(strict_state()));

        let response = server
            .get(&format!("/storage/{IDENTITY}/"))
            .add_header(AUTH_HEADER, &unentitled_bearer())
            .await;

        assert_eq!(response.status_code(), StatusCode::FORBIDDEN);
        let body: serde_json::Value = response.json();
        assert_eq!(body["error"]["code"], "FORBIDDEN");
        assert_eq!(body["error"]["requestId"].as_str().unwrap().len(), 36);
    }

    #[tokio::test]
    async fn test_missing_token_is_unauthorized() {
        let server = TestServer::new(configure_routes(strict_state()));

        let response = server.get(&format!("/storage/{IDENTITY}/")).await;
        assert_eq!(response.status_code(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn test_owner_role_is_required_for_every_protected_route() {
        let server = TestServer::new(configure_routes(strict_state()));
        let viewer = bearer(claims_json(json!({"identities": { IDENTITY: ["viewer"] }})));

        let responses = vec![
            server
                .post("/storage/uploads")
                .add_header(AUTH_HEADER, &viewer)
                .json(&json!({"files": []}))
                .await,
            server
                .post("/storage/folders")
                .add_header(AUTH_HEADER, &viewer)
                .json(&json!({"name": "media"}))
                .await,
            server
                .post("/storage/bulk")
                .add_header(AUTH_HEADER, &viewer)
                .json(&json!({"action": "delete", "items": ["a"]}))
                .await,
            server
                .post("/storage/signed-urls")
                .add_header(AUTH_HEADER, &viewer)
                .json(&json!({"items": [{"item_id": ITEM}]}))
                .await,
            server
                .get(&format!("/storage/{IDENTITY}/media"))
                .add_header(AUTH_HEADER, &viewer)
                .await,
            server
                .get(&format!("/storage/{IDENTITY}/trash"))
                .add_header(AUTH_HEADER, &viewer)
                .await,
            server
                .get(&format!("/storage/{IDENTITY}/{ITEM}"))
                .add_header(AUTH_HEADER, &viewer)
                .await,
            server
                .patch(&format!("/storage/{IDENTITY}/{ITEM}"))
                .add_header(AUTH_HEADER, &viewer)
                .json(&json!({"name": "x"}))
                .await,
            server
                .delete(&format!("/storage/{IDENTITY}/{ITEM}"))
                .add_header(AUTH_HEADER, &viewer)
                .await,
            server
                .post(&format!("/storage/{IDENTITY}/{ITEM}/trash"))
                .add_header(AUTH_HEADER, &viewer)
                .await,
            server
                .post(&format!("/storage/{IDENTITY}/trash/purge"))
                .add_header(AUTH_HEADER, &viewer)
                .await,
        ];

        for (index, response) in responses.into_iter().enumerate() {
            assert_eq!(
                response.status_code(),
                StatusCode::FORBIDDEN,
                "response {index} must be denied for a non-owner"
            );
        }
    }

    #[tokio::test]
    async fn test_owner_mismatch_is_not_found_and_malformed_is_bad_request() {
        let server = TestServer::new(configure_routes(strict_state()));
        let token = entitled_bearer();

        let mismatch = server
            .get(&format!("/storage/{OTHER_IDENTITY}/"))
            .add_header(AUTH_HEADER, &token)
            .await;
        assert_eq!(mismatch.status_code(), StatusCode::NOT_FOUND);

        for malformed in ["not-a-uuid", "550e8400e29b41d4a716446655440000"] {
            let response = server
                .get(&format!("/storage/{malformed}/"))
                .add_header(AUTH_HEADER, &token)
                .await;
            assert_eq!(
                response.status_code(),
                StatusCode::BAD_REQUEST,
                "GET with owner_id {malformed:?}"
            );
        }
    }

    #[tokio::test]
    async fn test_public_routes_bypass_the_gate() {
        let server = TestServer::new(configure_routes(strict_state()));

        for path in [
            "/storage/health",
            "/storage/documentation",
            "/storage/documentation/openapi.json",
        ] {
            let response = server
                .get(path)
                .add_header(AUTH_HEADER, "Bearer not.a.jwt")
                .await;
            assert_eq!(response.status_code(), StatusCode::OK, "GET {path}");
        }
    }

    #[tokio::test]
    async fn test_unmatched_storage_path_is_not_gated() {
        let server = TestServer::new(configure_routes(strict_state()));

        let response = server.get("/storage").await;
        assert_eq!(response.status_code(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn test_reserved_segments_route_to_their_handlers() {
        // `/media` and `/trash` are static siblings of the `{item_id}` wildcard:
        // they must hit the timeline/trash handlers, not a detail lookup.
        let repo = MockDynamoDbRepository::new()
            .with_query_media_response(Ok((vec![], None)))
            .with_query_trash_response(Ok((vec![], None)));
        let server = TestServer::new(configure_routes(build_state(repo)));
        let token = entitled_bearer();

        for path in [
            format!("/storage/{IDENTITY}/media"),
            format!("/storage/{IDENTITY}/trash"),
        ] {
            let response = server.get(&path).add_header(AUTH_HEADER, &token).await;
            assert_eq!(response.status_code(), StatusCode::OK, "GET {path}");
        }

        // POST-only reserved segments reject GET with 405, not 404.
        for path in ["/storage/uploads", "/storage/signed-urls", "/storage/bulk"] {
            let response = server.get(path).add_header(AUTH_HEADER, &token).await;
            assert_eq!(
                response.status_code(),
                StatusCode::METHOD_NOT_ALLOWED,
                "GET {path}"
            );
        }
    }

    #[tokio::test]
    async fn test_purge_endpoint_returns_counts_and_never_fails_on_one_item() {
        let repo = MockDynamoDbRepository::new()
            .with_query_trash_response(Ok((
                vec![
                    crate::service::models::Item {
                        trash: true,
                        ..crate::service::models::Item::new_file(
                            ITEM.into(),
                            format!("ROOT#{IDENTITY}"),
                            "old.jpg".into(),
                            IDENTITY.into(),
                            "image/jpeg".into(),
                            10,
                        )
                    },
                    crate::service::models::Item {
                        trash: true,
                        ..crate::service::models::Item::new_file(
                            "0190b0a0-0000-7000-8000-000000000001".into(),
                            format!("ROOT#{IDENTITY}"),
                            "old2.jpg".into(),
                            IDENTITY.into(),
                            "image/jpeg".into(),
                            10,
                        )
                    },
                ],
                None,
            )))
            .with_delete_item_if_trashed_response(Ok(true))
            .with_delete_item_if_trashed_response(Err(crate::error::StorageError::DynamoDb {
                context: "boom".into(),
                source: None,
            }));
        let server = TestServer::new(configure_routes(build_state(repo)));

        let response = server
            .post(&format!("/storage/{IDENTITY}/trash/purge"))
            .add_header(AUTH_HEADER, &entitled_bearer())
            .await;

        assert_eq!(response.status_code(), StatusCode::OK);
        let body: serde_json::Value = response.json();
        assert_eq!(body["data"]["deleted"], 1);
        assert_eq!(body["data"]["failed"].as_array().unwrap().len(), 1);
        assert_eq!(
            body["data"]["failed"][0]["item_id"],
            "0190b0a0-0000-7000-8000-000000000001"
        );
    }

    #[tokio::test]
    async fn test_purge_endpoint_is_idempotent_on_empty_trash() {
        let repo = MockDynamoDbRepository::new().with_query_trash_response(Ok((vec![], None)));
        let server = TestServer::new(configure_routes(build_state(repo)));

        let response = server
            .post(&format!("/storage/{IDENTITY}/trash/purge"))
            .add_header(AUTH_HEADER, &entitled_bearer())
            .await;

        assert_eq!(response.status_code(), StatusCode::OK);
        let body: serde_json::Value = response.json();
        assert_eq!(body["data"]["deleted"], 0);
        assert!(body["data"]["failed"].as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn test_missing_item_detail_is_not_found() {
        let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(None));
        let server = TestServer::new(configure_routes(build_state(repo)));

        let response = server
            .get(&format!("/storage/{IDENTITY}/{ITEM}"))
            .add_header(AUTH_HEADER, &entitled_bearer())
            .await;

        assert_eq!(response.status_code(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn test_openapi_documents_the_new_surface() {
        let server = TestServer::new(configure_routes(build_state(MockDynamoDbRepository::new())));
        let response = server.get("/storage/documentation/openapi.json").await;
        assert_eq!(response.status_code(), StatusCode::OK);

        let openapi: serde_json::Value = response.json();
        let paths = openapi["paths"].as_object().expect("paths");

        for path in [
            "/storage/health",
            "/storage/uploads",
            "/storage/folders",
            "/storage/bulk",
            "/storage/signed-urls",
            "/storage/{owner_id}",
            "/storage/{owner_id}/media",
            "/storage/{owner_id}/trash",
            "/storage/{owner_id}/trash/purge",
            "/storage/{owner_id}/{item_id}",
        ] {
            assert!(paths.contains_key(path), "OpenAPI must document {path}");
        }

        // The retired directory-cookie endpoint must be gone.
        assert!(
            !paths.contains_key("/storage/access"),
            "the cookie endpoint was deleted"
        );

        let item_ops = &openapi["paths"]["/storage/{owner_id}/{item_id}"];
        for verb in ["get", "patch", "delete"] {
            assert!(item_ops.get(verb).is_some(), "missing {verb}");
        }
        assert!(
            item_ops["patch"]["responses"]["409"]
                .get("description")
                .is_some(),
            "409 is documented for PATCH"
        );
    }
}

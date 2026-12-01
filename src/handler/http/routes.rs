use crate::{
    handler::http::{
        access, entitlement::entitlement_gate, folder, health, list, openapi::create_api_docs,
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

    // Protected surface: every route requires the "storage" entitlement (fail closed).
    // `route_layer` applies the gate only to routes registered here, so unmatched
    // paths still 404 and the public routes below stay outside the gate.
    let protected_router = ApiRouter::new()
        .api_route(
            "/access",
            routing::get_with(access::get_signed_access, access::get_signed_access_docs),
        )
        .api_route(
            "/folders",
            routing::post_with(folder::create_folder, folder::create_folder_docs),
        )
        .route("/{user_id}", axum::routing::get(list::handle_file_request))
        .route("/{user_id}/", axum::routing::get(list::handle_file_request))
        .route(
            "/{user_id}/{*path}",
            axum::routing::get(list::handle_file_request),
        )
        .route_layer(middleware::from_fn(entitlement_gate));

    // Public surface: no gate.
    let storage_router = ApiRouter::new()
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
                        "Returns the complete OpenAPI 3.0 specification for this API in JSON format.\n\n\
                        This endpoint provides machine-readable API documentation that can be used by:\n\
                        - API clients and SDKs\n\
                        - Documentation generators\n\
                        - Testing tools\n\
                        - Development tools and IDEs",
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
        .merge(protected_router);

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
    use crate::state::AppState;
    use axum::http::StatusCode;
    use axum_test::TestServer;
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use serde_json::json;
    use std::sync::Arc;

    const AUTH_HEADER: &str = "X-From-The-Hart-Authorization";

    fn create_test_state() -> AppState {
        AppState::new(Arc::new(MockDynamoDbRepository::new()))
    }

    /// State whose repository panics on any unexpected call — proves a denied
    /// request never reached business logic.
    fn create_strict_state(repo: MockDynamoDbRepository) -> AppState {
        repo.set_strict_mode(true);
        AppState::new(Arc::new(repo))
    }

    /// Build a `Bearer <jwt>` header value with a fake signature.
    fn bearer(payload: serde_json::Value) -> String {
        let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256","typ":"JWT"}"#);
        let body = URL_SAFE_NO_PAD.encode(payload.to_string());
        format!("Bearer {header}.{body}.fake_signature")
    }

    fn entitled_bearer() -> String {
        bearer(json!({"user_id": "user-1", "entitlements": ["storage"]}))
    }

    fn unentitled_bearer() -> String {
        bearer(json!({"user_id": "user-1"}))
    }

    // ---- T005: protected routes behind the gate ----

    #[tokio::test]
    async fn test_access_denies_token_without_storage_entitlement() {
        let server = TestServer::new(configure_routes(create_strict_state(
            MockDynamoDbRepository::new(),
        )));
        let response = server
            .get("/storage/access")
            .add_header(AUTH_HEADER, &unentitled_bearer())
            .await;

        assert_eq!(response.status_code(), StatusCode::FORBIDDEN);
        assert_eq!(
            response.text(),
            r#"{"error":{"code":"FORBIDDEN","message":"Forbidden","details":null}}"#
        );
    }

    #[tokio::test]
    async fn test_access_without_auth_header_is_unauthorized() {
        let server = TestServer::new(configure_routes(create_strict_state(
            MockDynamoDbRepository::new(),
        )));
        let response = server.get("/storage/access").await;

        assert_eq!(response.status_code(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            response.text(),
            r#"{"error":{"code":"UNAUTHORIZED","message":"Invalid or missing authentication token","details":null}}"#
        );
    }

    #[tokio::test]
    async fn test_access_malformed_token_is_unauthorized() {
        let server = TestServer::new(configure_routes(create_strict_state(
            MockDynamoDbRepository::new(),
        )));
        let response = server
            .get("/storage/access")
            .add_header(AUTH_HEADER, "Bearer invalid.token")
            .await;

        assert_eq!(response.status_code(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn test_access_entitled_token_reaches_business_logic() {
        // No CloudFront signer configured → handler returns 503 once it runs,
        // proving the gate let the request through.
        let server = TestServer::new(configure_routes(create_strict_state(
            MockDynamoDbRepository::new(),
        )));
        let response = server
            .get("/storage/access")
            .add_header(AUTH_HEADER, &entitled_bearer())
            .await;

        assert_eq!(response.status_code(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn test_create_folder_denies_without_entitlement_and_skips_business_logic() {
        let repo = MockDynamoDbRepository::new();
        let calls = repo.clone();
        let server = TestServer::new(configure_routes(create_strict_state(repo)));
        let response = server
            .post("/storage/folders")
            .add_header(AUTH_HEADER, &unentitled_bearer())
            .json(&json!({"path": "media/"}))
            .await;

        assert_eq!(response.status_code(), StatusCode::FORBIDDEN);
        assert!(
            calls.folder_exists_calls().is_empty() && calls.create_folder_calls().is_empty(),
            "business logic must not execute when the gate denies"
        );
    }

    #[tokio::test]
    async fn test_wildcard_route_denies_without_entitlement() {
        let server = TestServer::new(configure_routes(create_strict_state(
            MockDynamoDbRepository::new(),
        )));
        let response = server
            .get("/storage/user-1/")
            .add_header(AUTH_HEADER, &unentitled_bearer())
            .await;

        assert_eq!(response.status_code(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn test_wildcard_route_without_auth_header_is_unauthorized() {
        let server = TestServer::new(configure_routes(create_strict_state(
            MockDynamoDbRepository::new(),
        )));
        let response = server.get("/storage/user-1/").await;

        assert_eq!(response.status_code(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn test_unmatched_storage_path_is_not_gated() {
        let server = TestServer::new(configure_routes(create_strict_state(
            MockDynamoDbRepository::new(),
        )));

        // `/storage` matches no route, so `route_layer` never runs for it — a
        // missing credential yields 404 here, not 401/403.
        let response = server.get("/storage").await;

        assert_eq!(response.status_code(), StatusCode::NOT_FOUND);
    }

    // ---- T006: full gate matrix across the protected surface ----

    /// Entitlement payloads that must be denied (403), allowed, or rejected as
    /// undecodable (401).
    fn gate_matrix() -> Vec<(serde_json::Value, StatusCode)> {
        vec![
            // fail closed: absent, empty, other, near-miss, case-mismatch, whitespace
            (json!({"user_id": "user-1"}), StatusCode::FORBIDDEN),
            (
                json!({"user_id": "user-1", "entitlements": []}),
                StatusCode::FORBIDDEN,
            ),
            (
                json!({"user_id": "user-1", "entitlements": ["other"]}),
                StatusCode::FORBIDDEN,
            ),
            (
                json!({"user_id": "user-1", "entitlements": ["storagex"]}),
                StatusCode::FORBIDDEN,
            ),
            (
                json!({"user_id": "user-1", "entitlements": ["Storage"]}),
                StatusCode::FORBIDDEN,
            ),
            (
                json!({"user_id": "user-1", "entitlements": ["storage "]}),
                StatusCode::FORBIDDEN,
            ),
            // exact match (alone or alongside others) → gate passes
            (
                json!({"user_id": "user-1", "entitlements": ["storage"]}),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                json!({"user_id": "user-1", "entitlements": ["storage", "other"]}),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            // wrong JSON type for `entitlements` → decode fails → 401
            (
                json!({"user_id": "user-1", "entitlements": {"storage": true}}),
                StatusCode::UNAUTHORIZED,
            ),
            (
                json!({"user_id": "user-1", "entitlements": [123]}),
                StatusCode::UNAUTHORIZED,
            ),
        ]
    }

    #[tokio::test]
    async fn test_gate_matrix_on_access_route() {
        // Strict mocks: any business-logic call panics, and `/access` has no
        // signer configured, so a passing gate yields 503.
        let server = TestServer::new(configure_routes(create_strict_state(
            MockDynamoDbRepository::new(),
        )));

        for (payload, expected) in gate_matrix() {
            let response = server
                .get("/storage/access")
                .add_header(AUTH_HEADER, &bearer(payload.clone()))
                .await;

            assert_eq!(
                response.status_code(),
                expected,
                "unexpected status for payload {payload}"
            );
        }
    }

    #[tokio::test]
    async fn test_gate_matrix_on_wildcard_route() {
        let server = TestServer::new(configure_routes(create_strict_state(
            MockDynamoDbRepository::new(),
        )));

        for (payload, expected) in gate_matrix() {
            // A passing gate hits the strict repository and panics, so only the
            // denied cases are checked here (see the entitled test below).
            if expected == StatusCode::SERVICE_UNAVAILABLE {
                continue;
            }

            let response = server
                .get("/storage/user-1/")
                .add_header(AUTH_HEADER, &bearer(payload.clone()))
                .await;

            assert_eq!(
                response.status_code(),
                expected,
                "unexpected status for payload {payload}"
            );
        }
    }

    #[tokio::test]
    async fn test_wildcard_route_allows_entitled_token() {
        let repo = MockDynamoDbRepository::new().with_find_view_links_response(Ok((vec![], None)));
        let server = TestServer::new(configure_routes(create_strict_state(repo)));

        let response = server
            .get("/storage/user-1/")
            .add_header(AUTH_HEADER, &entitled_bearer())
            .await;

        assert_eq!(response.status_code(), StatusCode::OK);
    }

    #[tokio::test]
    async fn test_create_folder_allows_entitled_token_and_runs_business_logic() {
        let repo = MockDynamoDbRepository::new()
            .with_folder_exists_response(Ok(false))
            .with_create_folder_response(Ok(mock_view_link("user-1", "media/")));
        let calls = repo.clone();
        let server = TestServer::new(configure_routes(create_strict_state(repo)));

        let response = server
            .post("/storage/folders")
            .add_header(AUTH_HEADER, &entitled_bearer())
            .json(&json!({"path": "media/"}))
            .await;

        assert_eq!(response.status_code(), StatusCode::OK);
        assert_eq!(calls.create_folder_calls().len(), 1);
        assert_eq!(calls.create_folder_calls()[0].0, "user-1");
    }

    #[tokio::test]
    async fn test_lowercase_bearer_prefix_is_unauthorized() {
        let server = TestServer::new(configure_routes(create_strict_state(
            MockDynamoDbRepository::new(),
        )));

        let token = entitled_bearer();
        let header = token.replacen("Bearer ", "bearer ", 1);
        let response = server
            .get("/storage/access")
            .add_header(AUTH_HEADER, &header)
            .await;

        assert_eq!(response.status_code(), StatusCode::UNAUTHORIZED);
    }

    fn mock_view_link(user_id: &str, folder_path: &str) -> crate::service::models::ViewLink {
        use crate::service::models::ResourceId;
        crate::service::models::ViewLink {
            viewer_id: user_id.into(),
            resource_id: ResourceId::Folder(folder_path.into()),
            owner_id: user_id.into(),
            grant_id: "OWNER".into(),
            created_date: crate::utils::time::now_as_unix_millis(),
            folder_prefix: String::new(),
            name: "media".into(),
            media_type: "Folder".into(),
            size_bytes: 0,
        }
    }

    #[tokio::test]
    async fn test_handler_wired_without_gate_returns_unauthorized_not_500() {
        // Wiring defect: `StorageUser` behind no `entitlement_gate` layer.
        let app = Router::new()
            .route("/access", axum::routing::get(access::get_signed_access))
            .with_state(create_strict_state(MockDynamoDbRepository::new()));
        let server = TestServer::new(app);

        let response = server
            .get("/access")
            .add_header(AUTH_HEADER, &entitled_bearer())
            .await;

        assert_eq!(response.status_code(), StatusCode::UNAUTHORIZED);
    }

    // ---- T007: public surface stays outside the gate ----

    #[tokio::test]
    async fn test_public_endpoints_need_no_token() {
        let server = TestServer::new(configure_routes(create_strict_state(
            MockDynamoDbRepository::new(),
        )));

        for path in [
            "/storage/health",
            "/storage/documentation",
            "/storage/documentation/openapi.json",
        ] {
            let response = server.get(path).await;
            assert_eq!(response.status_code(), StatusCode::OK, "GET {path}");
        }
    }

    #[tokio::test]
    async fn test_health_ignores_malformed_auth_header() {
        // A malformed header on a public route proves the gate never ran there.
        let server = TestServer::new(configure_routes(create_strict_state(
            MockDynamoDbRepository::new(),
        )));

        let response = server
            .get("/storage/health")
            .add_header(AUTH_HEADER, "Bearer invalid.token")
            .await;

        assert_eq!(response.status_code(), StatusCode::OK);
    }

    #[tokio::test]
    async fn test_openapi_documents_403_on_protected_routes() {
        let server = TestServer::new(configure_routes(create_test_state()));
        let response = server.get("/storage/documentation/openapi.json").await;
        assert_eq!(response.status_code(), StatusCode::OK);

        let openapi: serde_json::Value = response.json();
        let paths = openapi["paths"].as_object().expect("paths");

        let cases = [
            ("/storage/access", "get"),
            ("/storage/folders", "post"),
            ("/storage/{user_id}/{path}", "get"),
        ];

        for (path, method) in cases {
            let responses = paths
                .get(path)
                .unwrap_or_else(|| panic!("missing path {path}"))
                .get(method)
                .unwrap_or_else(|| panic!("missing {method} on {path}"))
                .get("responses")
                .unwrap_or_else(|| panic!("missing responses for {method} {path}"));

            assert!(
                responses.get("403").is_some(),
                "{method} {path} must document a 403 response"
            );
        }
    }

    #[tokio::test]
    async fn test_openapi_json_endpoint_exists() {
        let app = configure_routes(create_test_state());
        let server = TestServer::new(app);
        let response = server.get("/storage/documentation/openapi.json").await;
        assert_eq!(response.status_code(), StatusCode::OK);
    }

    #[tokio::test]
    async fn test_openapi_json_contains_wildcard_file_routes() {
        let app = configure_routes(create_test_state());
        let server = TestServer::new(app);
        let response = server.get("/storage/documentation/openapi.json").await;
        assert_eq!(response.status_code(), StatusCode::OK);

        let openapi: serde_json::Value = response.json();

        assert!(
            openapi.get("paths").is_some(),
            "OpenAPI spec should have 'paths' section"
        );
        let paths = openapi["paths"]
            .as_object()
            .expect("paths should be an object");

        let has_wildcard_route = paths.contains_key("/storage/{user_id}/{path}")
            || paths.contains_key("/storage/{user_id}")
            || paths
                .iter()
                .any(|(k, _)| k.contains("{user_id}") && k.contains("{path}"));

        assert!(
            has_wildcard_route,
            "OpenAPI spec should document wildcard file/folder routes (/{{user_id}}/{{{{path}}}})"
        );
    }

    #[tokio::test]
    async fn test_openapi_json_wildcard_route_has_query_params() {
        let app = configure_routes(create_test_state());
        let server = TestServer::new(app);
        let response = server.get("/storage/documentation/openapi.json").await;
        assert_eq!(response.status_code(), StatusCode::OK);

        let openapi: serde_json::Value = response.json();
        let paths = openapi["paths"]
            .as_object()
            .expect("paths should be an object");

        let wildcard_route = paths
            .iter()
            .find(|(k, _)| k.contains("{user_id}") && (k.contains("{path}") || k.ends_with("}")))
            .expect("Should find wildcard route in OpenAPI spec");

        let get_operation = wildcard_route
            .1
            .get("get")
            .expect("Wildcard route should have GET method documented");

        let parameters = get_operation
            .get("parameters")
            .expect("GET operation should have parameters");

        let params_array = parameters
            .as_array()
            .expect("parameters should be an array");

        let has_limit = params_array
            .iter()
            .any(|p| p.get("name").and_then(|n| n.as_str()) == Some("limit"));
        let has_cursor = params_array
            .iter()
            .any(|p| p.get("name").and_then(|n| n.as_str()) == Some("cursor"));

        assert!(has_limit, "Should document 'limit' query parameter");
        assert!(has_cursor, "Should document 'cursor' query parameter");
    }

    #[tokio::test]
    async fn test_openapi_json_has_required_endpoints() {
        let app = configure_routes(create_test_state());
        let server = TestServer::new(app);
        let response = server.get("/storage/documentation/openapi.json").await;
        assert_eq!(response.status_code(), StatusCode::OK);

        let openapi: serde_json::Value = response.json();
        let paths = openapi["paths"]
            .as_object()
            .expect("paths should be an object");

        assert!(
            paths.contains_key("/storage/health"),
            "Should have /health endpoint"
        );
        assert!(
            paths.contains_key("/storage/access"),
            "Should have /access endpoint"
        );
        assert!(
            paths.contains_key("/storage/folders"),
            "Should have /folders endpoint"
        );
    }
}

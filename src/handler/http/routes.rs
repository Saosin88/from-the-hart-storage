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

    // Protected: every route here requires the "storage" entitlement; unmatched paths 404, public routes stay outside.
    let protected_router = ApiRouter::new()
        .api_route(
            "/access",
            routing::get_with(access::get_signed_access, access::get_signed_access_docs),
        )
        .api_route(
            "/folders",
            routing::post_with(folder::create_folder, folder::create_folder_docs),
        )
        .route("/{owner_id}", axum::routing::get(list::handle_file_request))
        .route(
            "/{owner_id}/",
            axum::routing::get(list::handle_file_request),
        )
        .route(
            "/{owner_id}/{*path}",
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
    const IDENTITY: &str = "550e8400-e29b-41d4-a716-446655440000";
    const OTHER_IDENTITY: &str = "6ba7b810-9dad-11d1-80b4-00c04fd430c8";

    fn create_test_state() -> AppState {
        AppState::new(Arc::new(MockDynamoDbRepository::new()))
    }

    /// Repository that panics on any call — proves a denied request never reached business logic.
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

    /// Owner claims for `IDENTITY` with any extra claim keys merged in.
    fn claims_json(extra: serde_json::Value) -> serde_json::Value {
        let mut base = json!({
            "acting_identity": IDENTITY,
            "identities": { IDENTITY: ["owner"] },
        });
        base.as_object_mut()
            .unwrap()
            .extend(extra.as_object().cloned().unwrap_or_default());
        base
    }

    /// Ensure a claims payload carries the `"storage"` entitlement.
    fn merge_entitlement(payload: serde_json::Value) -> serde_json::Value {
        let mut payload = payload;
        payload
            .as_object_mut()
            .unwrap()
            .insert("entitlements".to_string(), json!(["storage"]));
        payload
    }

    fn entitled_bearer() -> String {
        bearer(claims_json(json!({"entitlements": ["storage"]})))
    }

    fn unentitled_bearer() -> String {
        bearer(claims_json(json!({})))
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
        // no signer → 503 once handler runs = gate let it through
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
            .get(&format!("/storage/{IDENTITY}/"))
            .add_header(AUTH_HEADER, &unentitled_bearer())
            .await;

        assert_eq!(response.status_code(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn test_wildcard_route_without_auth_header_is_unauthorized() {
        let server = TestServer::new(configure_routes(create_strict_state(
            MockDynamoDbRepository::new(),
        )));
        let response = server.get(&format!("/storage/{IDENTITY}/")).await;

        assert_eq!(response.status_code(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn test_unmatched_storage_path_is_not_gated() {
        let server = TestServer::new(configure_routes(create_strict_state(
            MockDynamoDbRepository::new(),
        )));

        // /storage matches no route → gate never runs → 404 (not 401/403)
        let response = server.get("/storage").await;

        assert_eq!(response.status_code(), StatusCode::NOT_FOUND);
    }

    // ---- T006: full gate matrix across the protected surface ----

    /// Entitlement payloads: denied (403) / allowed / undecodable (401).
    fn gate_matrix() -> Vec<(serde_json::Value, StatusCode)> {
        vec![
            // fail closed: absent, empty, other, near-miss, case-mismatch, whitespace
            (claims_json(json!({})), StatusCode::FORBIDDEN),
            (
                claims_json(json!({"entitlements": []})),
                StatusCode::FORBIDDEN,
            ),
            (
                claims_json(json!({"entitlements": ["other"]})),
                StatusCode::FORBIDDEN,
            ),
            (
                claims_json(json!({"entitlements": ["storagex"]})),
                StatusCode::FORBIDDEN,
            ),
            (
                claims_json(json!({"entitlements": ["Storage"]})),
                StatusCode::FORBIDDEN,
            ),
            (
                claims_json(json!({"entitlements": ["storage "]})),
                StatusCode::FORBIDDEN,
            ),
            // exact match (alone or alongside others) → gate passes
            (
                claims_json(json!({"entitlements": ["storage"]})),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                claims_json(json!({"entitlements": ["storage", "other"]})),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            // wrong JSON type for `entitlements` → decode fails → 401
            (
                claims_json(json!({"entitlements": {"storage": true}})),
                StatusCode::UNAUTHORIZED,
            ),
            (
                claims_json(json!({"entitlements": [123]})),
                StatusCode::UNAUTHORIZED,
            ),
        ]
    }

    #[tokio::test]
    async fn test_gate_matrix_on_access_route() {
        // strict mocks panic on any business call; no signer → 503 = gate passed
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
                .get(&format!("/storage/{IDENTITY}/"))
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
            .get(&format!("/storage/{IDENTITY}/"))
            .add_header(AUTH_HEADER, &entitled_bearer())
            .await;

        assert_eq!(response.status_code(), StatusCode::OK);
    }

    #[tokio::test]
    async fn test_wildcard_root_route_allows_owner() {
        let repo = MockDynamoDbRepository::new()
            .with_find_view_links_response(Ok((vec![], None)))
            .with_find_view_links_response(Ok((vec![], None)));
        let server = TestServer::new(configure_routes(create_strict_state(repo)));

        for path in [
            format!("/storage/{IDENTITY}"),
            format!("/storage/{IDENTITY}/"),
        ] {
            let response = server
                .get(&path)
                .add_header(AUTH_HEADER, &entitled_bearer())
                .await;

            assert_eq!(response.status_code(), StatusCode::OK, "GET {path}");
        }
    }

    #[tokio::test]
    async fn test_wildcard_route_owner_mismatch_is_not_found() {
        let server = TestServer::new(configure_routes(create_strict_state(
            MockDynamoDbRepository::new(),
        )));

        for path in [
            format!("/storage/{OTHER_IDENTITY}"),
            format!("/storage/{OTHER_IDENTITY}/"),
            format!("/storage/{OTHER_IDENTITY}/photos/"),
            format!("/storage/{OTHER_IDENTITY}/photos/cat.jpg"),
        ] {
            let response = server
                .get(&path)
                .add_header(AUTH_HEADER, &entitled_bearer())
                .await;

            assert_eq!(response.status_code(), StatusCode::NOT_FOUND, "GET {path}");
            assert_eq!(
                response.text(),
                r#"{"error":{"code":"NOT_FOUND","message":"Resource not found","details":null}}"#
            );
        }
    }

    #[tokio::test]
    async fn test_wildcard_route_malformed_owner_is_bad_request() {
        let server = TestServer::new(configure_routes(create_strict_state(
            MockDynamoDbRepository::new(),
        )));

        for owner_id in [
            "not-a-uuid",
            "550e8400e29b41d4a716446655440000",
            "550e8400-e29b-41d4-a716-44665544000",
        ] {
            for path in [
                format!("/storage/{owner_id}"),
                format!("/storage/{owner_id}/photos/"),
            ] {
                let response = server
                    .get(&path)
                    .add_header(AUTH_HEADER, &entitled_bearer())
                    .await;

                assert_eq!(
                    response.status_code(),
                    StatusCode::BAD_REQUEST,
                    "GET {path}"
                );
                assert_eq!(
                    response.text(),
                    r#"{"error":{"code":"BAD_REQUEST","message":"Invalid request parameters","details":null}}"#
                );
            }
        }
    }

    #[tokio::test]
    async fn test_wildcard_route_non_owner_is_forbidden_before_owner_id_checks() {
        // extractor runs before the handler: a non-owner sees 403 even for a bogus owner_id
        let server = TestServer::new(configure_routes(create_strict_state(
            MockDynamoDbRepository::new(),
        )));

        for owner_id in ["not-a-uuid", OTHER_IDENTITY] {
            let response = server
                .get(&format!("/storage/{owner_id}/photos/"))
                .add_header(
                    AUTH_HEADER,
                    &bearer(claims_json(json!({
                        "identities": { IDENTITY: ["viewer"] },
                        "entitlements": ["storage"],
                    }))),
                )
                .await;

            assert_eq!(
                response.status_code(),
                StatusCode::FORBIDDEN,
                "owner_id {owner_id:?}"
            );
        }
    }

    #[tokio::test]
    async fn test_create_folder_allows_entitled_token_and_runs_business_logic() {
        let repo = MockDynamoDbRepository::new()
            .with_folder_exists_response(Ok(false))
            .with_create_folder_response(Ok(mock_view_link(IDENTITY, "media/")));
        let calls = repo.clone();
        let server = TestServer::new(configure_routes(create_strict_state(repo)));

        let response = server
            .post("/storage/folders")
            .add_header(AUTH_HEADER, &entitled_bearer())
            .json(&json!({"path": "media/"}))
            .await;

        assert_eq!(response.status_code(), StatusCode::OK);
        assert_eq!(calls.create_folder_calls().len(), 1);
        assert_eq!(calls.create_folder_calls()[0].0, IDENTITY);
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

    // ---- T010: full authorization matrix (AC-06..AC-12) ----

    const FORBIDDEN_BODY: &str =
        r#"{"error":{"code":"FORBIDDEN","message":"Forbidden","details":null}}"#;

    /// `"storage"`-entitled payloads that must be denied at the owner-role step.
    fn non_owner_payloads() -> Vec<(serde_json::Value, &'static str)> {
        vec![
            (claims_json(json!({"identities": {}})), "identities absent"),
            (
                claims_json(json!({"identities": { IDENTITY: [] }})),
                "empty role list",
            ),
            (
                claims_json(json!({"identities": { IDENTITY: ["viewer"] }})),
                "viewer role",
            ),
            (
                claims_json(json!({"identities": { IDENTITY: ["admin"] }})),
                "admin role",
            ),
            (
                claims_json(json!({"identities": { OTHER_IDENTITY: ["owner"] }})),
                "owner of a different Identity",
            ),
            (
                claims_json(json!({"identities": { IDENTITY: ["Owner"] }})),
                "case-mismatched owner role",
            ),
        ]
    }

    #[tokio::test]
    async fn test_owner_matrix_on_access_route() {
        // strict mock: any business call panics
        let server = TestServer::new(configure_routes(create_strict_state(
            MockDynamoDbRepository::new(),
        )));

        for (payload, reason) in non_owner_payloads() {
            let payload = merge_entitlement(payload);
            let response = server
                .get("/storage/access")
                .add_header(AUTH_HEADER, &bearer(payload.clone()))
                .await;

            assert_eq!(
                response.status_code(),
                StatusCode::FORBIDDEN,
                "expected 403 for {reason}"
            );
            assert_eq!(response.text(), FORBIDDEN_BODY, "for {reason}");
        }

        // owner passes the extractor; no signer configured → 503
        let response = server
            .get("/storage/access")
            .add_header(AUTH_HEADER, &entitled_bearer())
            .await;
        assert_eq!(response.status_code(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn test_owner_matrix_on_folders_route() {
        let server = TestServer::new(configure_routes(create_strict_state(
            MockDynamoDbRepository::new(),
        )));

        for (payload, reason) in non_owner_payloads() {
            let payload = merge_entitlement(payload);
            let response = server
                .post("/storage/folders")
                .add_header(AUTH_HEADER, &bearer(payload.clone()))
                .json(&json!({"path": "media/"}))
                .await;

            assert_eq!(
                response.status_code(),
                StatusCode::FORBIDDEN,
                "expected 403 for {reason}"
            );
            assert_eq!(response.text(), FORBIDDEN_BODY, "for {reason}");
        }
    }

    #[tokio::test]
    async fn test_owner_matrix_on_wildcard_route() {
        let server = TestServer::new(configure_routes(create_strict_state(
            MockDynamoDbRepository::new(),
        )));

        for (payload, reason) in non_owner_payloads() {
            let payload = merge_entitlement(payload);
            let response = server
                .get(&format!("/storage/{IDENTITY}/photos/"))
                .add_header(AUTH_HEADER, &bearer(payload.clone()))
                .await;

            assert_eq!(
                response.status_code(),
                StatusCode::FORBIDDEN,
                "expected 403 for {reason}"
            );
            assert_eq!(response.text(), FORBIDDEN_BODY, "for {reason}");
        }
    }

    #[tokio::test]
    async fn test_entitlement_matrix_on_folders_route() {
        let server = TestServer::new(configure_routes(create_strict_state(
            MockDynamoDbRepository::new(),
        )));

        for (payload, expected) in gate_matrix() {
            // the allowed cases need business-logic responses; covered separately
            if expected == StatusCode::SERVICE_UNAVAILABLE {
                continue;
            }

            let response = server
                .post("/storage/folders")
                .add_header(AUTH_HEADER, &bearer(payload.clone()))
                .json(&json!({"path": "media/"}))
                .await;

            assert_eq!(
                response.status_code(),
                expected,
                "unexpected status for payload {payload}"
            );
        }
    }

    #[tokio::test]
    async fn test_public_routes_bypass_the_gate_with_a_malformed_token() {
        let server = TestServer::new(configure_routes(create_strict_state(
            MockDynamoDbRepository::new(),
        )));

        // structurally invalid token: neither the gate nor the decode path may run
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

    fn mock_view_link(identity: &str, folder_path: &str) -> crate::service::models::ViewLink {
        use crate::service::models::ResourceId;
        crate::service::models::ViewLink {
            viewer_id: identity.into(),
            resource_id: ResourceId::Folder(folder_path.into()),
            owner_id: identity.into(),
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
            ("/storage/{owner_id}/{path}", "get"),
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

        let has_wildcard_route = paths.contains_key("/storage/{owner_id}/{path}")
            || paths.contains_key("/storage/{owner_id}")
            || paths
                .iter()
                .any(|(k, _)| k.contains("{owner_id}") && k.contains("{path}"));

        assert!(
            has_wildcard_route,
            "OpenAPI spec should document wildcard file/folder routes (/{{owner_id}}/{{{{path}}}})"
        );
        assert!(
            !paths.keys().any(|k| k.contains("{user_id}")),
            "no route may document the retired {{user_id}} segment"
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
            .find(|(k, _)| k.contains("{owner_id}") && (k.contains("{path}") || k.ends_with("}")))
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
    async fn test_openapi_owner_id_parameter_is_documented_as_identity_uuid() {
        let server = TestServer::new(configure_routes(create_test_state()));
        let response = server.get("/storage/documentation/openapi.json").await;
        let openapi: serde_json::Value = response.json();

        let operation = &openapi["paths"]["/storage/{owner_id}/{path}"]["get"];
        let parameters = operation["parameters"].as_array().expect("parameters");

        let owner_param = parameters
            .iter()
            .find(|p| p["name"] == "owner_id")
            .expect("owner_id path parameter must be documented");

        assert_eq!(owner_param["in"], "path");
        assert_eq!(owner_param["required"], true);
        let description = owner_param["description"]
            .as_str()
            .expect("owner_id must have a description");
        assert!(
            description.contains("Identity") && description.contains("UUID"),
            "description must explain owner_id is the owner Identity ID (UUID): {description}"
        );

        assert!(
            !parameters.iter().any(|p| p["name"] == "user_id"),
            "the retired user_id parameter must not be documented"
        );
    }

    #[tokio::test]
    async fn test_openapi_wildcard_route_documents_400_403_404() {
        let server = TestServer::new(configure_routes(create_test_state()));
        let response = server.get("/storage/documentation/openapi.json").await;
        let openapi: serde_json::Value = response.json();

        let responses = &openapi["paths"]["/storage/{owner_id}/{path}"]["get"]["responses"];

        for status in ["400", "401", "403", "404"] {
            assert!(
                responses.get(status).is_some(),
                "wildcard route must document a {status} response"
            );
        }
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

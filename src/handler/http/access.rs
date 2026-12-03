use crate::{
    error::StorageError,
    handler::http::{
        dto::{SignedAccessData, SignedAccessResponse},
        entitlement::StorageUser,
        error::HttpError,
    },
    state::AppState,
};
use aide::openapi::{
    HeaderStyle, Parameter, ParameterData, ParameterSchemaOrContent, ReferenceOr, SchemaObject,
};
use aide::transform::TransformOperation;
use axum::{
    Json,
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;

const COOKIE_DOMAIN: &str = ".fromthehart.tech";

pub async fn get_signed_access(
    State(state): State<AppState>,
    StorageUser(acting_identity): StorageUser,
) -> Result<Response, HttpError> {
    let cloudfront_signer =
        state
            .cloudfront_signer
            .as_ref()
            .ok_or_else(|| StorageError::NotInitialized {
                context: "CloudFront signer not configured".to_string(),
            })?;

    let signed_access = cloudfront_signer.sign_owner_directory(&acting_identity)?;

    let response_data = SignedAccessData {
        resource_pattern: signed_access.resource_pattern,
        expires_at: signed_access.expires_at,
        query_params: signed_access.query_params,
    };

    let now = chrono::Utc::now().timestamp();
    let max_age = (signed_access.expires_at - now).max(0);

    let mut response = (
        StatusCode::OK,
        Json(SignedAccessResponse {
            data: response_data,
        }),
    )
        .into_response();

    let response_headers = response.headers_mut();

    response_headers.insert(
        header::SET_COOKIE,
        format!(
            "CloudFront-Policy={}; Domain={}; Path=/; Secure; HttpOnly; SameSite=None; Max-Age={}",
            signed_access.policy, COOKIE_DOMAIN, max_age
        )
        .parse()
        .expect("cookie header value must be valid"),
    );

    response_headers.append(
        header::SET_COOKIE,
        format!(
            "CloudFront-Signature={}; Domain={}; Path=/; Secure; HttpOnly; SameSite=None; Max-Age={}",
            signed_access.signature, COOKIE_DOMAIN, max_age
        )
        .parse()
        .expect("cookie header value must be valid"),
    );

    response_headers.append(
        header::SET_COOKIE,
        format!(
            "CloudFront-Key-Pair-Id={}; Domain={}; Path=/; Secure; HttpOnly; SameSite=None; Max-Age={}",
            signed_access.key_pair_id, COOKIE_DOMAIN, max_age
        )
        .parse()
        .expect("cookie header value must be valid"),
    );

    Ok(response)
}

pub fn get_signed_access_docs(mut op: TransformOperation) -> TransformOperation {
    op = op.description(
        "Generate CloudFront signed access for the acting Identity's files.\n\n\
        This endpoint generates CloudFront signed URLs and sets signed cookies that grant access to all files \
        in the acting Identity's directory. The signature is valid for 1 hour.\n\n\
        **Authentication:** Requires a valid JWT token in the Authorization header (Bearer token).\n\n\
        **Usage:**\n\
        1. Call this endpoint to get signed access credentials\n\
        2. Use the returned `query_params` to append to any file URL for signed access\n\
        3. Alternatively, the browser will automatically send the signed cookies with subsequent requests\n\n\
        **Response includes:**\n\
        - Query parameters for signed URLs\n\
        - Three Set-Cookie headers (CloudFront-Policy, CloudFront-Signature, CloudFront-Key-Pair-Id)\n\n\
        **Security:**\n\
        - Cookies are set with Secure, HttpOnly, and SameSite=None attributes\n\
        - Access is limited to the acting Identity's directory pattern: `/{owner_id}/*`\n\
        - Signatures expire after 1 hour",
    )
    .summary("Get CloudFront signed access")
    .tag("Storage")
    .response::<200, Json<SignedAccessResponse>>()
    .response::<401, Json<crate::handler::http::error::HttpErrorResponse>>()
    .response::<403, Json<crate::handler::http::error::HttpErrorResponse>>()
    .response::<500, Json<crate::handler::http::error::HttpErrorResponse>>();

    // Add the auth header parameter manually: `StorageUser`'s `OperationInput` impl
    // is empty, so aide cannot infer it from the extractor.
    {
        let operation = op.inner_mut();
        operation
            .parameters
            .push(ReferenceOr::Item(Parameter::Header {
            parameter_data: ParameterData {
                name: "X-From-The-Hart-Authorization".to_string(),
                description: Some(
                    "JWT Bearer token. Validated by the API Gateway before reaching this service."
                        .to_string(),
                ),
                required: true,
                deprecated: None,
                format: ParameterSchemaOrContent::Schema(SchemaObject {
                    json_schema: json!({"type": "string", "pattern": "^Bearer .+$"})
                        .try_into()
                        .unwrap(),
                    external_docs: None,
                    example: Some(json!("Bearer eyJhbGciOiJIUzI1NiIs...")),
                }),
                example: None,
                examples: Default::default(),
                explode: None,
                extensions: Default::default(),
            },
            style: HeaderStyle::Simple,
        }));
    }

    op
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::mock::MockDynamoDbRepository;
    use crate::service::access::{CloudFrontSigner, tests::VALID_TEST_KEY};
    use axum::http::StatusCode;
    use std::sync::Arc;

    const IDENTITY: &str = "550e8400-e29b-41d4-a716-446655440000";
    const CF_DOMAIN: &str = "test.cloudfront.net";

    fn signer_state() -> AppState {
        let signer = CloudFrontSigner::new(
            VALID_TEST_KEY,
            "K1234567890ABC".to_string(),
            CF_DOMAIN.to_string(),
        )
        .unwrap();

        let mut state = AppState::new(Arc::new(MockDynamoDbRepository::new()));
        state.cloudfront_signer = Some(Arc::new(signer));
        state
    }

    #[tokio::test]
    async fn test_signed_access_scope_is_the_acting_identity() {
        let response = get_signed_access(State(signer_state()), StorageUser(IDENTITY.into()))
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);

        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

        assert_eq!(
            json["data"]["resource_pattern"],
            format!("https://{CF_DOMAIN}/{IDENTITY}/*")
        );
    }

    #[tokio::test]
    async fn test_signed_access_sets_three_scoped_cookies() {
        let response = get_signed_access(State(signer_state()), StorageUser(IDENTITY.into()))
            .await
            .unwrap();

        let cookies: Vec<String> = response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|value| value.to_str().unwrap().to_string())
            .collect();

        assert_eq!(cookies.len(), 3, "expected Policy, Signature, Key-Pair-Id");

        for cookie in &cookies {
            for attribute in ["Secure", "HttpOnly", "SameSite=None", "Path=/"] {
                assert!(
                    cookie.contains(attribute),
                    "cookie missing {attribute}: {cookie}"
                );
            }
        }
    }

    #[test]
    fn test_signed_access_docs_scope_uses_owner_id() {
        // docs must not describe the retired `{user_id}` segment
        let mut operation = aide::openapi::Operation::default();
        let _ = get_signed_access_docs(TransformOperation::new(&mut operation));
        let description = operation.description.unwrap_or_default();

        assert!(
            description.contains("/{owner_id}/*"),
            "docs must scope access to /{{owner_id}}/*: {description}"
        );
        assert!(
            !description.contains("{user_id}"),
            "docs must not mention the retired user_id segment"
        );
    }

    #[tokio::test]
    async fn test_get_signed_access_cloudfront_not_configured() {
        let dynamodb_mock = MockDynamoDbRepository::new();
        let state = AppState::new(Arc::new(dynamodb_mock));

        let response =
            match get_signed_access(State(state), StorageUser("test-user-123".into())).await {
                Ok(resp) => resp,
                Err(err) => err.into_response(),
            };
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }
}

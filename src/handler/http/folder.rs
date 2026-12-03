use crate::{
    handler::http::{
        dto::{CreateFolderRequest, CreateFolderResponse, FolderData},
        entitlement::StorageUser,
        error::HttpError,
    },
    service::folder::create,
    state::AppState,
};
use aide::openapi::{
    HeaderStyle, Parameter, ParameterData, ParameterSchemaOrContent, ReferenceOr, SchemaObject,
};
use aide::transform::TransformOperation;
use axum::{
    Json,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;

pub async fn create_folder(
    State(state): State<AppState>,
    StorageUser(acting_identity): StorageUser,
    Json(body): Json<CreateFolderRequest>,
) -> Result<Response, HttpError> {
    // Owner and viewer are the acting Identity: a folder can only be created in
    // the caller's own namespace.
    let view_link = create::create_folder(
        state.dynamo_db_repository.as_ref(),
        &acting_identity,
        &body.path,
    )
    .await?;

    let folder_data = FolderData::from(view_link);

    Ok((
        StatusCode::OK,
        Json(CreateFolderResponse { data: folder_data }),
    )
        .into_response())
}

pub fn create_folder_docs(mut op: TransformOperation) -> TransformOperation {
    op = op.description(
        "Create a new folder owned by the acting Identity.\n\n\
        This endpoint creates a new folder at the specified path. The folder path must:\n\
        - End with a trailing slash (e.g., 'media/')\n\
        - Not start with a leading slash\n\
        - Not contain '//' sequences\n\
        - Not contain '.' or '..' path segments\n\n\
        **Authentication:** Requires a valid JWT token in the X-From-The-Hart-Authorization header.\n\n\
        **Parent Folder Requirements:**\n\
        - Parent folder must exist before creating nested folders\n\
        - Root-level folders (e.g., 'media/') can be created without a parent\n\n\
        **Idempotent Operation:**\n\
        - Creating an existing folder returns the folder metadata without error\n\n\
        **Examples:**\n\
        - Root folder: {\"path\": \"media/\"}\n\
        - Nested folder: {\"path\": \"media/photos/\"} (requires 'media/' to exist)",
    )
    .summary("Create a new folder")
    .tag("Storage")
    .response::<200, Json<CreateFolderResponse>>()
    .response::<400, Json<crate::handler::http::error::HttpErrorResponse>>()
    .response::<401, Json<crate::handler::http::error::HttpErrorResponse>>()
    .response::<403, Json<crate::handler::http::error::HttpErrorResponse>>()
    .response::<404, Json<crate::handler::http::error::HttpErrorResponse>>()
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
    use crate::service::models::ViewLink;
    use crate::utils::time;
    use axum::http::StatusCode;
    use std::sync::Arc;

    fn create_test_state(mock_repo: MockDynamoDbRepository) -> AppState {
        AppState::new(Arc::new(mock_repo))
    }

    fn mock_view_link(
        identity: &str,
        folder_path: &str,
        folder_name: &str,
        parent_path: &str,
    ) -> ViewLink {
        use crate::service::models::ResourceId;
        ViewLink {
            viewer_id: identity.into(),
            resource_id: ResourceId::Folder(folder_path.into()),
            owner_id: identity.into(),
            grant_id: "OWNER".into(),
            created_date: time::now_as_unix_millis(),
            folder_prefix: parent_path.into(),
            name: folder_name.into(),
            media_type: "Folder".into(),
            size_bytes: 0,
        }
    }

    const IDENTITY: &str = "550e8400-e29b-41d4-a716-446655440000";

    fn user() -> StorageUser {
        StorageUser(IDENTITY.into())
    }

    async fn body_json(response: Response) -> serde_json::Value {
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn test_create_folder_invalid_path_no_trailing_slash() {
        let mock_repo = MockDynamoDbRepository::new();
        let state = create_test_state(mock_repo);

        let body = CreateFolderRequest {
            path: "media".to_string(),
        };

        let response = match create_folder(State(state), user(), Json(body)).await {
            Ok(resp) => resp,
            Err(err) => err.into_response(),
        };

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn test_create_folder_missing_parent() {
        let mock_repo = MockDynamoDbRepository::new().with_folder_exists_response(Ok(false));

        let state = create_test_state(mock_repo);

        let body = CreateFolderRequest {
            path: "media/photos/".to_string(),
        };

        let response = match create_folder(State(state), user(), Json(body)).await {
            Ok(resp) => resp,
            Err(err) => err.into_response(),
        };

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn test_create_folder_success() {
        let mock_repo = MockDynamoDbRepository::new()
            .with_folder_exists_response(Ok(false))
            .with_create_folder_response(Ok(mock_view_link(IDENTITY, "media/", "media", "")));

        let state = create_test_state(mock_repo);

        let body = CreateFolderRequest {
            path: "media/".to_string(),
        };

        let response = create_folder(State(state), user(), Json(body))
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn test_create_folder_owner_and_viewer_are_the_acting_identity() {
        let mock_repo = MockDynamoDbRepository::new()
            .with_folder_exists_response(Ok(false))
            .with_create_folder_response(Ok(mock_view_link(IDENTITY, "media/", "media", "")));
        let calls = mock_repo.clone();
        let state = create_test_state(mock_repo);

        let body = CreateFolderRequest {
            path: "media/".to_string(),
        };

        let response = create_folder(State(state), user(), Json(body))
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            calls.create_folder_calls(),
            vec![(IDENTITY.to_string(), "media/".to_string())],
            "the folder must be created for the acting Identity"
        );

        let json = body_json(response).await;
        assert_eq!(json["data"]["owner_id"], IDENTITY);
    }

    #[tokio::test]
    async fn test_create_folder_root_level_uses_acting_identity() {
        let mock_repo = MockDynamoDbRepository::new()
            .with_folder_exists_response(Ok(false))
            .with_create_folder_response(Ok(mock_view_link(IDENTITY, "media/", "media", "")));
        let calls = mock_repo.clone();
        let state = create_test_state(mock_repo);

        let body = CreateFolderRequest {
            path: "media/".to_string(),
        };

        create_folder(State(state), user(), Json(body))
            .await
            .unwrap();

        let created = &calls.create_folder_calls()[0];
        assert_eq!(created.0, IDENTITY);
        assert_eq!(calls.folder_exists_calls()[0].0, IDENTITY);
    }

    #[test]
    fn test_create_folder_docs_describe_identity_ownership() {
        let mut operation = aide::openapi::Operation::default();
        let _ = create_folder_docs(TransformOperation::new(&mut operation));
        let description = operation.description.unwrap_or_default();

        assert!(
            description.contains("Identity"),
            "docs must state the folder is owned by the acting Identity: {description}"
        );
        assert!(
            !description.contains("user"),
            "docs must not refer to a 'user' (canonical term is Identity): {description}"
        );
    }

    #[tokio::test]
    async fn test_create_folder_idempotent() {
        let mock_repo = MockDynamoDbRepository::new()
            .with_folder_exists_response(Ok(true))
            .with_create_folder_response(Ok(mock_view_link(IDENTITY, "media/", "media", "")));

        let state = create_test_state(mock_repo);

        let body = CreateFolderRequest {
            path: "media/".to_string(),
        };

        let response = create_folder(State(state), user(), Json(body))
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
    }
}

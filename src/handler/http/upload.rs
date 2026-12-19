use crate::{
    config::{MAX_SINGLE_PUT_BYTES, PRESIGNED_PUT_TTL_SECS},
    handler::http::{
        correlation::RequestContext,
        dto::{
            UploadFileRequest, UploadIntentData, UploadIntentRequest, UploadIntentResponse,
            UploadIntentsData,
        },
        entitlement::StorageUser,
        error::HttpError,
        support::{protected, require_bucket, require_s3},
    },
    service::models::{Intent, Item, normalize_content_type},
    state::AppState,
    utils::string::validate_name,
};
use aide::transform::TransformOperation;
use axum::{
    Json,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use uuid::Uuid;

/// Resolve and authorize a declared parent folder.
async fn resolve_parent(
    state: &AppState,
    owner_id: &str,
    parent_id: Option<&str>,
) -> Result<String, HttpError> {
    let Some(parent_id) = parent_id else {
        return Ok(Item::root_parent_id(owner_id));
    };

    let parent = state
        .dynamo_db_repository
        .get_item(parent_id)
        .await?
        .filter(|parent| parent.owner_id == owner_id && !parent.trash)
        .ok_or_else(HttpError::not_found)?;

    if !parent.is_folder() {
        return Err(HttpError::bad_request(Some(
            "parent_id must reference a folder".to_string(),
        )));
    }

    Ok(parent.item_id)
}

/// Content type to bind into the presigned `PUT` and the INTENT: allowlisted
/// types pass through normalised, everything else degrades to octet-stream.
fn validated_content_type(file: &UploadFileRequest) -> Result<String, HttpError> {
    validate_name(&file.name)?;

    if file.size <= 0 {
        return Err(HttpError::bad_request(Some(
            "size must be greater than zero".to_string(),
        )));
    }

    // Single PUT only; multipart is deferred (requirements §3.2).
    if file.size > MAX_SINGLE_PUT_BYTES {
        return Err(HttpError::bad_request(Some(format!(
            "size exceeds the {MAX_SINGLE_PUT_BYTES}-byte single-PUT limit"
        ))));
    }

    Ok(normalize_content_type(&file.content_type))
}

/// `POST /storage/uploads` — validate, write INTENT records, return presigned PUTs.
pub async fn create_uploads(
    State(state): State<AppState>,
    StorageUser(acting_identity): StorageUser,
    RequestContext {
        correlation_id,
        principal_id,
        ..
    }: RequestContext,
    Json(request): Json<UploadIntentRequest>,
) -> Result<Response, HttpError> {
    request
        .validate()
        .map_err(|e| HttpError::bad_request(Some(e)))?;

    let bucket = require_bucket(&state)?;
    let s3 = require_s3(&state)?;

    let mut intents = Vec::with_capacity(request.files.len());
    let mut uploads = Vec::with_capacity(request.files.len());
    let expires_at =
        chrono::Utc::now().timestamp() + i64::try_from(PRESIGNED_PUT_TTL_SECS).unwrap_or(900);

    for file in &request.files {
        let content_type = validated_content_type(file)?;
        let parent_id = resolve_parent(&state, &acting_identity, file.parent_id.as_deref()).await?;
        let item_id = Uuid::new_v4().to_string();

        let upload_url = s3
            .presign_put(
                &bucket,
                &format!("{acting_identity}/{item_id}"),
                &content_type,
                PRESIGNED_PUT_TTL_SECS,
            )
            .await?;

        intents.push(
            Intent::new(
                item_id.clone(),
                acting_identity.clone(),
                parent_id,
                file.name.clone(),
                content_type.clone(),
            )
            .with_trace(correlation_id.clone(), principal_id.clone()),
        );
        uploads.push(UploadIntentData {
            item_id,
            upload_url,
            content_type,
            expires_at,
        });
    }

    // One BatchWriteItem for the whole page of intents (NFR-1).
    state.dynamo_db_repository.put_intents(&intents).await?;

    tracing::info!(
        owner = %acting_identity,
        count = intents.len(),
        "Upload intents created"
    );

    Ok((
        StatusCode::OK,
        Json(UploadIntentResponse {
            data: UploadIntentsData { uploads },
        }),
    )
        .into_response())
}

pub fn create_uploads_docs(op: TransformOperation) -> TransformOperation {
    protected(op)
        .description(
            "Validate the target folder, write upload INTENT records, and return \
            presigned S3 `PUT` URLs keyed `{owner_id}/{item_id}`.\n\n\
            The client uploads bytes **directly to S3** — never through the gateway \
            or CloudFront. S3 then emits `ObjectCreated`, the SQS worker reads the \
            INTENT and indexes the item (visible in browse/timeline within seconds).\n\n\
            Limits: 50 files per request, 5 GB per file (single PUT; multipart is a \
            follow-up milestone). INTENT records expire after 24 h if never consumed.\n\n\
            `content_type` is validated against an allowlist (image/video/audio/PDF) \
            and normalised to `application/octet-stream` for anything else, so \
            arbitrary MIME types never reach S3. Each upload's response carries the \
            normalised `content_type` — the client MUST send that exact value as the \
            `Content-Type` header on the presigned PUT (it is signed against it).",
        )
        .summary("Create upload intents")
        .tag("Storage")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::mock::{MockDynamoDbRepository, MockS3Repository};
    use crate::service::models::{Intent, Item};
    use std::sync::Arc;

    const OWNER: &str = "550e8400-e29b-41d4-a716-446655440000";
    const OTHER: &str = "6ba7b810-9dad-11d1-80b4-00c04fd430c8";

    fn state(repo: MockDynamoDbRepository, s3: MockS3Repository) -> AppState {
        AppState::new(Arc::new(repo)).with_storage(Arc::new(s3), "bucket".to_string())
    }

    fn request(parent_id: Option<&str>, size: i64) -> UploadIntentRequest {
        UploadIntentRequest {
            files: vec![UploadFileRequest {
                parent_id: parent_id.map(ToString::to_string),
                name: "cat.jpg".to_string(),
                content_type: "image/jpeg".to_string(),
                size,
            }],
        }
    }

    async fn body(response: Response) -> serde_json::Value {
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    fn trace() -> RequestContext {
        RequestContext {
            correlation_id: "550e8400-e29b-41d4-a716-446655440000".to_string(),
            principal_id: Some("principal-1".to_string()),
            identity_id: OWNER.to_string(),
        }
    }

    async fn intent_for_content_type(repo: MockDynamoDbRepository, content_type: &str) -> Intent {
        let s3 = MockS3Repository::new();
        let mut request = request(None, 1024);
        request.files[0].content_type = content_type.to_string();

        create_uploads(
            State(state(repo.clone(), s3)),
            StorageUser(OWNER.to_string()),
            trace(),
            Json(request),
        )
        .await
        .unwrap();

        repo.put_intents_calls()[0][0].clone()
    }

    #[tokio::test]
    async fn test_upload_rejects_non_positive_and_oversized_files() {
        for size in [0, -1, MAX_SINGLE_PUT_BYTES + 1] {
            let repo = MockDynamoDbRepository::new();
            repo.set_strict_mode(true);

            let error = create_uploads(
                State(state(repo, MockS3Repository::new())),
                StorageUser(OWNER.to_string()),
                trace(),
                Json(request(None, size)),
            )
            .await
            .unwrap_err();

            assert_eq!(error.status, StatusCode::BAD_REQUEST, "{size}");
        }
    }

    #[tokio::test]
    async fn test_upload_requires_the_parent_to_be_a_folder() {
        let repo = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(
            crate::service::models::Item::new_file(
                "f1".into(),
                format!("ROOT#{OWNER}"),
                "not-a-folder.jpg".into(),
                OWNER.into(),
                "image/jpeg".into(),
                10,
            ),
        )));
        repo.set_strict_mode(true);

        let error = create_uploads(
            State(state(repo, MockS3Repository::new())),
            StorageUser(OWNER.to_string()),
            trace(),
            Json(request(Some("f1"), 1024)),
        )
        .await
        .unwrap_err();

        assert_eq!(error.status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn test_upload_blocks_content_types_outside_the_allowlist() {
        for hostile in ["text/html", "image/svg+xml", "image/pngx"] {
            let intent = intent_for_content_type(MockDynamoDbRepository::new(), hostile).await;

            assert_eq!(
                intent.content_type,
                crate::service::models::FALLBACK_CONTENT_TYPE,
                "{hostile} must never reach S3 typed"
            );
        }
    }

    #[tokio::test]
    async fn test_upload_keeps_allowed_content_types_and_normalises_them() {
        for (input, expected) in [
            ("image/png", "image/png"),
            ("image/PNG; charset=utf-8", "image/png"),
            ("application/pdf", "application/pdf"),
        ] {
            let intent = intent_for_content_type(MockDynamoDbRepository::new(), input).await;

            assert_eq!(intent.content_type, expected, "{input}");
        }
    }

    #[tokio::test]
    async fn test_presigned_put_is_bound_to_the_normalised_content_type() {
        let repo = MockDynamoDbRepository::new();
        let s3 = MockS3Repository::new();
        let mut request = request(None, 1024);
        request.files[0].content_type = "TEXT/HTML".to_string();

        create_uploads(
            State(state(repo, s3.clone())),
            StorageUser(OWNER.to_string()),
            trace(),
            Json(request),
        )
        .await
        .unwrap();

        assert_eq!(
            s3.presign_put_calls()[0].2,
            crate::service::models::FALLBACK_CONTENT_TYPE,
            "the signed PUT condition must match the stored intent"
        );
    }

    #[tokio::test]
    async fn test_upload_returns_the_normalised_content_type_for_the_put() {
        let repo = MockDynamoDbRepository::new();
        let s3 = MockS3Repository::new();
        let mut request = request(None, 1024);
        request.files[0].content_type = "text/html".to_string();

        let response = create_uploads(
            State(state(repo, s3)),
            StorageUser(OWNER.to_string()),
            trace(),
            Json(request),
        )
        .await
        .unwrap();

        let json = body(response).await;
        assert_eq!(
            json["data"]["uploads"][0]["content_type"].as_str().unwrap(),
            crate::service::models::FALLBACK_CONTENT_TYPE,
            "the response must tell the client which Content-Type the PUT was signed with"
        );
    }

    #[tokio::test]
    async fn test_upload_intent_returns_presigned_url_and_writes_intent() {
        let repo = MockDynamoDbRepository::new();
        let s3 = MockS3Repository::new();

        let response = create_uploads(
            State(state(repo.clone(), s3.clone())),
            StorageUser(OWNER.to_string()),
            trace(),
            Json(request(None, 161_713)),
        )
        .await
        .unwrap();

        let json = body(response).await;
        let item_id = json["data"]["uploads"][0]["item_id"].as_str().unwrap();
        assert!(crate::utils::uuid::is_valid_uuid(item_id));
        assert!(
            json["data"]["uploads"][0]["upload_url"]
                .as_str()
                .unwrap()
                .contains(item_id)
        );

        let intents = repo.put_intents_calls();
        assert_eq!(intents.len(), 1);
        assert_eq!(intents[0][0].owner_id, OWNER);
        assert_eq!(intents[0][0].parent_id, format!("ROOT#{OWNER}"));

        let presigned = s3.presign_put_calls();
        assert_eq!(presigned[0].1, format!("{OWNER}/{item_id}"));
    }

    #[tokio::test]
    async fn test_upload_intent_into_existing_folder() {
        let repo =
            MockDynamoDbRepository::new().with_get_item_response(Ok(Some(Item::new_folder(
                "f1".into(),
                format!("ROOT#{OWNER}"),
                "media".into(),
                OWNER.into(),
            ))));

        create_uploads(
            State(state(repo.clone(), MockS3Repository::new())),
            StorageUser(OWNER.to_string()),
            trace(),
            Json(request(Some("f1"), 10)),
        )
        .await
        .unwrap();

        assert_eq!(repo.put_intents_calls()[0][0].parent_id, "f1");
    }

    #[tokio::test]
    async fn test_missing_or_foreign_parent_is_not_found() {
        let missing = MockDynamoDbRepository::new().with_get_item_response(Ok(None));
        let error = create_uploads(
            State(state(missing, MockS3Repository::new())),
            StorageUser(OWNER.to_string()),
            trace(),
            Json(request(Some("nope"), 10)),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::NOT_FOUND);

        let foreign =
            MockDynamoDbRepository::new().with_get_item_response(Ok(Some(Item::new_folder(
                "f1".into(),
                format!("ROOT#{OTHER}"),
                "theirs".into(),
                OTHER.into(),
            ))));
        let error = create_uploads(
            State(state(foreign, MockS3Repository::new())),
            StorageUser(OWNER.to_string()),
            trace(),
            Json(request(Some("f1"), 10)),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn test_oversized_and_empty_batches_are_rejected() {
        let repo = MockDynamoDbRepository::new();
        repo.set_strict_mode(true);

        let oversized = create_uploads(
            State(state(repo.clone(), MockS3Repository::new())),
            StorageUser(OWNER.to_string()),
            trace(),
            Json(request(None, MAX_SINGLE_PUT_BYTES + 1)),
        )
        .await
        .unwrap_err();
        assert_eq!(oversized.status, StatusCode::BAD_REQUEST);

        let empty = create_uploads(
            State(state(repo, MockS3Repository::new())),
            StorageUser(OWNER.to_string()),
            trace(),
            Json(UploadIntentRequest { files: vec![] }),
        )
        .await
        .unwrap_err();
        assert_eq!(empty.status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn test_invalid_name_is_rejected_before_any_write() {
        let repo = MockDynamoDbRepository::new();
        repo.set_strict_mode(true);
        let s3 = MockS3Repository::new();
        s3.set_strict_mode(true);

        let mut request = request(None, 10);
        request.files[0].name = "../escape.jpg".to_string();

        let error = create_uploads(
            State(state(repo, s3)),
            StorageUser(OWNER.to_string()),
            trace(),
            Json(request),
        )
        .await
        .unwrap_err();

        assert_eq!(error.status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn test_batch_creates_one_intent_per_file() {
        let repo = MockDynamoDbRepository::new();
        let mut request = request(None, 10);
        request.files.push(UploadFileRequest {
            parent_id: None,
            name: "dog.jpg".to_string(),
            content_type: "image/jpeg".to_string(),
            size: 20,
        });

        let response = create_uploads(
            State(state(repo.clone(), MockS3Repository::new())),
            StorageUser(OWNER.to_string()),
            trace(),
            Json(request),
        )
        .await
        .unwrap();

        assert_eq!(
            body(response).await["data"]["uploads"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(repo.put_intents_calls()[0].len(), 2, "one batch write");
    }
}

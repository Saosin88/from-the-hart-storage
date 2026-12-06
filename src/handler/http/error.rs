use crate::error::StorageError;
use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Error envelope returned by every 4xx/5xx (design §5.12, AC-17).
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(description = "Error details")]
pub struct ErrorData {
    #[schemars(description = "Stable error code from the enumerated set")]
    pub code: String,
    #[schemars(description = "Human-readable error message")]
    pub message: String,
    #[schemars(description = "Optional additional details about the error")]
    pub details: Option<String>,
    #[schemars(description = "Correlation id for this request")]
    #[serde(rename = "requestId")]
    pub request_id: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(description = "Error response for failed requests")]
pub struct HttpErrorResponse {
    #[schemars(description = "Error details")]
    pub error: ErrorData,
}

#[derive(Debug)]
pub struct HttpError {
    pub status: StatusCode,
    pub response: HttpErrorResponse,
}

impl HttpError {
    #[must_use]
    pub fn new(
        status: StatusCode,
        code: &str,
        message: &str,
        details: Option<String>,
        request_id: String,
    ) -> Self {
        Self {
            status,
            response: HttpErrorResponse {
                error: ErrorData {
                    code: code.to_string(),
                    message: message.to_string(),
                    details,
                    request_id,
                },
            },
        }
    }

    /// Build an error with a fresh correlation id (also used in logs).
    #[must_use]
    pub fn with_code(code: &str, message: &str, status: StatusCode) -> Self {
        Self::new(
            status,
            code,
            message,
            None,
            uuid::Uuid::new_v4().to_string(),
        )
    }

    #[must_use]
    pub fn bad_request(details: Option<String>) -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "Invalid request parameters",
            details,
            uuid::Uuid::new_v4().to_string(),
        )
    }

    #[must_use]
    pub fn unauthorized() -> Self {
        Self::with_code(
            "UNAUTHORIZED",
            "Invalid or missing authentication token",
            StatusCode::UNAUTHORIZED,
        )
    }

    #[must_use]
    pub fn forbidden() -> Self {
        Self::with_code("FORBIDDEN", "Forbidden", StatusCode::FORBIDDEN)
    }

    #[must_use]
    pub fn not_found() -> Self {
        Self::with_code("NOT_FOUND", "Resource not found", StatusCode::NOT_FOUND)
    }

    #[must_use]
    pub fn folder_not_empty() -> Self {
        Self::with_code(
            "FOLDER_NOT_EMPTY",
            "Folder is not empty",
            StatusCode::CONFLICT,
        )
    }

    #[must_use]
    pub fn service_unavailable(context: &str) -> Self {
        tracing::error!(context = %context, "Service unavailable");
        Self::with_code(
            "SERVICE_UNAVAILABLE",
            "Service is temporarily unavailable",
            StatusCode::SERVICE_UNAVAILABLE,
        )
    }
}

impl IntoResponse for HttpError {
    fn into_response(self) -> Response {
        (self.status, Json(self.response)).into_response()
    }
}

/// Required for `Result<Response, HttpError>` handlers to register with `aide`.
impl aide::OperationOutput for HttpError {
    type Inner = Self;
}

impl From<StorageError> for HttpError {
    fn from(err: StorageError) -> Self {
        // Sanitized debug captured before `err` is consumed; never the raw token.
        let error_context = format!("{err:?}");

        let http = match err {
            StorageError::NotInitialized { context } => HttpError::service_unavailable(&context),
            StorageError::NotFound { .. } => HttpError::not_found(),
            StorageError::FolderNotEmpty { context } => HttpError::new(
                StatusCode::CONFLICT,
                "FOLDER_NOT_EMPTY",
                "Folder is not empty",
                Some(context),
                uuid::Uuid::new_v4().to_string(),
            ),
            StorageError::InvalidRequest { context, .. }
            | StorageError::InvalidFormat { context }
            | StorageError::UrlDecode { context, .. } => HttpError::bad_request(Some(context)),
            StorageError::Forbidden { .. } => HttpError::forbidden(),
            StorageError::JwtParse { .. } => HttpError::unauthorized(),
            StorageError::Ssm { .. } => HttpError::with_code(
                "SERVICE_UNAVAILABLE",
                "Configuration error",
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            StorageError::CloudFrontSigning { .. }
            | StorageError::Internal { .. }
            | StorageError::S3 { .. }
            | StorageError::DynamoDb { .. }
            | StorageError::Metadata { .. }
            | StorageError::Time { .. }
            | StorageError::Serialization { .. }
            | StorageError::Thumbnail { .. } => HttpError::with_code(
                "INTERNAL_ERROR",
                "An unexpected error occurred",
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
        };

        if http.status.is_server_error() {
            tracing::error!(
                error = %error_context,
                request_id = %http.response.error.request_id,
                "Request failed with storage error"
            );
        } else {
            tracing::warn!(
                error = %error_context,
                request_id = %http.response.error.request_id,
                "Request rejected"
            );
        }

        http
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn envelope(error: HttpError) -> serde_json::Value {
        serde_json::to_value(error.response).unwrap()
    }

    #[test]
    fn test_envelope_has_all_required_fields() {
        let json = envelope(HttpError::forbidden());
        let error = json["error"].as_object().expect("error object");

        for key in ["code", "message", "details", "requestId"] {
            assert!(error.contains_key(key), "missing {key}");
        }
        assert_eq!(error["requestId"].as_str().unwrap().len(), 36);
    }

    #[test]
    fn test_request_ids_are_unique() {
        let a = envelope(HttpError::forbidden());
        let b = envelope(HttpError::forbidden());
        assert_ne!(a["error"]["requestId"], b["error"]["requestId"]);
    }

    #[test]
    fn test_status_and_code_mapping() {
        let cases = [
            (
                StorageError::NotFound {
                    context: "x".into(),
                },
                404,
                "NOT_FOUND",
            ),
            (
                StorageError::FolderNotEmpty {
                    context: "x".into(),
                },
                409,
                "FOLDER_NOT_EMPTY",
            ),
            (
                StorageError::InvalidRequest {
                    context: "x".into(),
                    source: None,
                },
                400,
                "BAD_REQUEST",
            ),
            (
                StorageError::JwtParse {
                    context: "x".into(),
                    source: None,
                },
                401,
                "UNAUTHORIZED",
            ),
            (
                StorageError::Forbidden {
                    context: "x".into(),
                },
                403,
                "FORBIDDEN",
            ),
            (
                StorageError::Internal {
                    context: "x".into(),
                    source: None,
                },
                500,
                "INTERNAL_ERROR",
            ),
            (
                StorageError::NotInitialized {
                    context: "x".into(),
                },
                503,
                "SERVICE_UNAVAILABLE",
            ),
        ];

        for (error, status, code) in cases {
            let http = HttpError::from(error);
            assert_eq!(http.status.as_u16(), status);
            assert_eq!(http.response.error.code, code);
        }
    }

    #[test]
    fn test_not_found_never_leaks_details() {
        let http = HttpError::from(StorageError::NotFound {
            context: "owner_id mismatch for 550e8400".into(),
        });
        assert_eq!(http.response.error.details, None);
    }

    #[test]
    fn test_validation_details_are_surfaced() {
        let http = HttpError::from(StorageError::InvalidRequest {
            context: "owner_id is not a UUID".into(),
            source: None,
        });
        assert_eq!(
            http.response.error.details.as_deref(),
            Some("owner_id is not a UUID")
        );
    }

    #[test]
    fn test_internal_errors_are_sanitized() {
        let http = HttpError::from(StorageError::DynamoDb {
            context: "table from-the-hart-storage-dev exploded".into(),
            source: Some(anyhow::anyhow!("secret internal detail")),
        });
        assert_eq!(http.response.error.message, "An unexpected error occurred");
        assert_eq!(http.response.error.details, None);
    }

    #[test]
    fn test_missing_signer_is_service_unavailable() {
        let http = HttpError::from(StorageError::NotInitialized {
            context: "CloudFront signer not configured".into(),
        });
        assert_eq!(http.status, StatusCode::SERVICE_UNAVAILABLE);
    }
}

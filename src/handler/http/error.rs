use crate::error::StorageError;
use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[schemars(description = "Error details")]
pub struct ErrorData {
    #[schemars(description = "Error code indicating the type of error")]
    pub code: String,
    #[schemars(description = "Human-readable error message")]
    pub message: String,
    #[schemars(description = "Optional additional details about the error")]
    pub details: Option<String>,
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
    pub fn new(status: StatusCode, code: String, message: String, details: Option<String>) -> Self {
        Self {
            status,
            response: HttpErrorResponse {
                error: ErrorData {
                    code,
                    message,
                    details,
                },
            },
        }
    }

    #[must_use]
    pub fn unauthorized() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "UNAUTHORIZED".to_string(),
            "Invalid or missing authentication token".to_string(),
            None,
        )
    }

    #[must_use]
    pub fn forbidden() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "FORBIDDEN".to_string(),
            "Forbidden".to_string(),
            None,
        )
    }
}

impl IntoResponse for HttpError {
    fn into_response(self) -> Response {
        (self.status, Json(self.response)).into_response()
    }
}

/// Allows `Result<Response, HttpError>` handlers to register with `aide`'s
/// `api_route`. Empty — 4xx/5xx responses are documented per-route, not inferred.
impl aide::OperationOutput for HttpError {
    type Inner = Self;
}

/// Choose a log level for a mapped HTTP status: client errors are `WARN`,
/// server errors are `ERROR`.
#[must_use]
fn log_level_for_status(status: StatusCode) -> tracing::Level {
    if status.is_server_error() {
        tracing::Level::ERROR
    } else {
        tracing::Level::WARN
    }
}

impl From<StorageError> for HttpError {
    fn from(err: StorageError) -> Self {
        // Capture the sanitized Debug output (thiserror Display + context) before
        // `err` is consumed by the match below.
        let error_context = format!("{err:?}");

        let http = match err {
            StorageError::NotInitialized { .. } => HttpError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "SERVICE_UNAVAILABLE".to_string(),
                "Service is temporarily unavailable".to_string(),
                None,
            ),
            StorageError::NotFound { .. } => HttpError::new(
                StatusCode::NOT_FOUND,
                "NOT_FOUND".to_string(),
                "Resource not found".to_string(),
                None,
            ),
            StorageError::UrlDecode { .. } => HttpError::new(
                StatusCode::BAD_REQUEST,
                "BAD_REQUEST".to_string(),
                "Invalid URL encoding".to_string(),
                None,
            ),
            StorageError::InvalidFormat { .. } => HttpError::new(
                StatusCode::BAD_REQUEST,
                "BAD_REQUEST".to_string(),
                "Invalid format".to_string(),
                None,
            ),
            StorageError::InvalidRequest { .. } => HttpError::new(
                StatusCode::BAD_REQUEST,
                "BAD_REQUEST".to_string(),
                "Invalid request parameters".to_string(),
                None,
            ),
            StorageError::JwtParse { .. } => HttpError::unauthorized(),
            StorageError::Forbidden { .. } => HttpError::forbidden(),
            StorageError::CloudFrontSigning { .. } => HttpError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR".to_string(),
                "Failed to generate signed access".to_string(),
                None,
            ),
            StorageError::Ssm { .. } => HttpError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR".to_string(),
                "Configuration error".to_string(),
                None,
            ),
            StorageError::Internal { .. }
            | StorageError::S3 { .. }
            | StorageError::DynamoDb { .. }
            | StorageError::Metadata { .. }
            | StorageError::Time { .. }
            | StorageError::Serialization { .. } => HttpError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR".to_string(),
                "An unexpected error occurred".to_string(),
                None,
            ),
        };

        match log_level_for_status(http.status) {
            tracing::Level::ERROR => {
                tracing::error!(error = %error_context, "Request failed with storage error");
            }
            _ => {
                tracing::warn!(error = %error_context, "Request rejected");
            }
        }

        http
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::StorageError;

    #[test]
    fn test_not_found_to_http_error() {
        let err = StorageError::NotFound {
            context: "x".into(),
        };
        let http: HttpError = HttpError::from(err);
        assert_eq!(http.status, StatusCode::NOT_FOUND);
        assert_eq!(http.response.error.code, "NOT_FOUND");
    }

    #[test]
    fn test_not_initialized_to_http_error() {
        let err = StorageError::NotInitialized {
            context: "x".into(),
        };
        let http: HttpError = HttpError::from(err);
        assert_eq!(http.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(http.response.error.code, "SERVICE_UNAVAILABLE");
    }

    #[test]
    fn test_invalid_request_to_http_error() {
        let err = StorageError::InvalidRequest {
            context: "x".into(),
            source: Some(anyhow::anyhow!("bad param")),
        };
        let http: HttpError = HttpError::from(err);
        assert_eq!(http.status, StatusCode::BAD_REQUEST);
        assert_eq!(http.response.error.code, "BAD_REQUEST");
    }

    #[test]
    fn test_forbidden_to_http_error() {
        let err = StorageError::Forbidden {
            context: "Missing required entitlement: storage".into(),
        };
        let http: HttpError = HttpError::from(err);

        assert_eq!(http.status, StatusCode::FORBIDDEN);
        assert_eq!(http.response.error.code, "FORBIDDEN");
        assert_eq!(http.response.error.message, "Forbidden");
        assert_eq!(http.response.error.details, None);

        // Exact wire contract — an omitted `details` field would break the website contract.
        let body = serde_json::to_string(&http.response).unwrap();
        assert_eq!(
            body,
            r#"{"error":{"code":"FORBIDDEN","message":"Forbidden","details":null}}"#
        );

        // The internal context must never leak to the client (NFR-04).
        assert!(
            !body.contains("storage"),
            "context leaked into response: {body}"
        );
    }

    #[test]
    fn test_jwt_parse_to_http_error() {
        let err = StorageError::JwtParse {
            context: "x".into(),
            source: Some(anyhow::anyhow!("bad token")),
        };
        let http: HttpError = HttpError::from(err);
        assert_eq!(http.status, StatusCode::UNAUTHORIZED);
        assert_eq!(http.response.error.code, "UNAUTHORIZED");
    }

    #[test]
    fn test_internal_errors_map_to_500_without_details_leak() {
        // Every internal (server-side) variant maps to 500/INTERNAL_ERROR and
        // MUST NOT leak its internal `context` to the client.
        let cases: Vec<StorageError> = vec![
            StorageError::Internal {
                context: "oops".into(),
                source: None,
            },
            StorageError::S3 {
                context: "s3 failed".into(),
                source: anyhow::anyhow!("s3 error"),
            },
            StorageError::DynamoDb {
                context: "ddb failed".into(),
                source: Some(anyhow::anyhow!("ddb error")),
            },
            StorageError::Metadata {
                context: "meta failed".into(),
                source: None,
            },
            StorageError::Time {
                context: "clock failed".into(),
            },
            StorageError::Serialization {
                context: "ser failed".into(),
                source: anyhow::anyhow!("serde error"),
            },
        ];

        for err in cases {
            let http: HttpError = HttpError::from(err);
            assert_eq!(
                http.status,
                StatusCode::INTERNAL_SERVER_ERROR,
                "expected 500 for {:?}",
                http.response.error.code
            );
            assert_eq!(http.response.error.code, "INTERNAL_ERROR");
            assert_eq!(http.response.error.details, None, "details must not leak");
        }
    }

    #[test]
    fn test_log_level_for_status() {
        assert_eq!(
            log_level_for_status(StatusCode::BAD_REQUEST),
            tracing::Level::WARN
        );
        assert_eq!(
            log_level_for_status(StatusCode::UNAUTHORIZED),
            tracing::Level::WARN
        );
        assert_eq!(
            log_level_for_status(StatusCode::FORBIDDEN),
            tracing::Level::WARN
        );
        assert_eq!(
            log_level_for_status(StatusCode::NOT_FOUND),
            tracing::Level::WARN
        );
        assert_eq!(
            log_level_for_status(StatusCode::INTERNAL_SERVER_ERROR),
            tracing::Level::ERROR
        );
        assert_eq!(
            log_level_for_status(StatusCode::SERVICE_UNAVAILABLE),
            tracing::Level::ERROR
        );
    }
}

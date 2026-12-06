use crate::{
    handler::http::{dto::HealthResponse, error::HttpError, error::HttpErrorResponse},
    service::health,
    state::AppState,
};

use aide::transform::TransformOperation;
use axum::{
    Json,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};

pub async fn health(State(state): State<AppState>) -> Result<Response, HttpError> {
    let status = health::get_health_status(state.start_time)?;
    let response = HealthResponse::from(status);
    Ok((StatusCode::OK, Json(response)).into_response())
}

pub fn health_docs(op: TransformOperation) -> TransformOperation {
    op.description(
        "Health check endpoint that verifies the service is operational and returns detailed status information.\n\n\
        This endpoint performs diagnostic checks including:\n\
        - Service availability and initialization status\n\
        - System time functionality\n\
        - Uptime calculation\n\
        A 200 OK response indicates the service is healthy and operational.\n\
        A 503 Service Unavailable response indicates the service has encountered an error and may not be functioning correctly.",
    )
    .summary("Check service health status")
    .tag("Health")
    .response::<200, Json<HealthResponse>>()
    .response_with::<503, Json<HttpErrorResponse>, _>(|res| {
        res.description("Service is unavailable or experiencing errors")
            .example(HttpErrorResponse {
                error: crate::handler::http::error::ErrorData {
                    code: "SERVICE_NOT_INITIALIZED".to_string(),
                    message: "Service is not properly initialized".to_string(),
                    details: Some("Service start time not initialized".to_string()),
                    request_id: "example-request-id".to_string(),
                },
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handler::http::routes;
    use crate::repository::mock::MockDynamoDbRepository;
    use crate::state::AppState;
    use axum::http::StatusCode;
    use axum_test::TestServer;
    use std::sync::Arc;

    fn create_test_state() -> AppState {
        AppState::new(Arc::new(MockDynamoDbRepository::new()))
    }

    #[tokio::test]
    async fn test_health_endpoint_returns_ok_when_service_initialized() {
        let app = routes::configure_routes(create_test_state());
        let server = TestServer::new(app);
        let response = server.get("/storage/health").await;
        assert_eq!(response.status_code(), StatusCode::OK);
        let body: HealthResponse = response.json();
        assert_eq!(body.data.status, "ok");
        assert!(body.data.timestamp > 0);
    }

    #[tokio::test]
    async fn test_health_endpoint_response_structure() {
        let app = routes::configure_routes(create_test_state());
        let server = TestServer::new(app);
        let response = server.get("/storage/health").await;
        assert_eq!(response.status_code(), StatusCode::OK);
        let body: serde_json::Value = response.json();
        assert!(body.get("data").is_some());
        assert!(body["data"].get("status").is_some());
        assert!(body["data"].get("uptime").is_some());
        assert!(body["data"].get("timestamp").is_some());
    }

    #[tokio::test]
    async fn test_get_health_status_returns_ok() {
        let result = health::get_health_status(std::time::Instant::now());
        assert!(result.is_ok());
        let status = result.unwrap();
        assert!(status.timestamp > 0);
    }
}

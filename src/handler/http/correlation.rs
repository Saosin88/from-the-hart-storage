//! Request correlation ID, root `request` span, and per-request trace context.

use std::time::Instant;

use axum::{
    extract::{FromRequestParts, MatchedPath, Request},
    http::request::Parts,
    middleware::Next,
    response::Response,
};
use tracing::Instrument;

use crate::{
    handler::http::error::HttpError,
    repository::telemetry::{elapsed_ms, resolve_correlation_id},
};

pub const CORRELATION_HEADER: &str = "X-Correlation-Id";

/// Correlation ID resolved for the current request (in request extensions).
#[derive(Debug, Clone)]
pub struct CorrelationId(pub String);

/// Authenticated request trace context, inserted by the entitlement gate for handlers.
#[derive(Debug, Clone)]
pub struct RequestContext {
    pub correlation_id: String,
    pub principal_id: Option<String>,
    pub identity_id: String,
}

impl<S: Send + Sync> FromRequestParts<S> for RequestContext {
    type Rejection = HttpError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<RequestContext>()
            .cloned()
            .ok_or_else(HttpError::unauthorized)
    }
}

impl aide::OperationInput for RequestContext {}

/// Outer middleware: resolve `X-Correlation-Id`, open the root span, log the outcome.
pub async fn request_span(mut request: Request, next: Next) -> Response {
    let incoming = request
        .headers()
        .get(CORRELATION_HEADER)
        .and_then(|value| value.to_str().ok());
    let correlation_id = resolve_correlation_id(incoming);
    request
        .extensions_mut()
        .insert(CorrelationId(correlation_id.clone()));

    let method = request.method().clone();
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map(|path| path.as_str().to_string())
        .unwrap_or_default();

    let span = tracing::info_span!(
        "request",
        correlation_id = %correlation_id,
        principal_id = tracing::field::Empty,
        identity_id = tracing::field::Empty,
        method = %method,
        route = %route,
    );

    let start = Instant::now();
    let response = next.run(request).instrument(span.clone()).await;
    let duration_ms = elapsed_ms(start);
    let status = response.status().as_u16();

    span.in_scope(|| {
        tracing::info!(status, duration_ms, "request completed");
    });

    response
}

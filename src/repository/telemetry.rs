//! Correlation IDs, JSON log initialization, and slow-datasource instrumentation.

use std::future::Future;
use std::time::Instant;

use tracing_subscriber::{EnvFilter, fmt, layer::SubscriberExt, util::SubscriberInitExt};

use crate::utils::uuid::is_valid_uuid;

/// Structured JSON subscriber with flattened events so span fields
/// (`correlation_id`, `principal_id`, `identity_id`) land on every line.
pub fn init_logging() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));

    tracing_subscriber::registry()
        .with(
            fmt::layer()
                .json()
                .flatten_event(true)
                .with_ansi(false)
                .with_current_span(true)
                .with_span_list(false)
                .with_target(true)
                .with_file(true)
                .with_line_number(true)
                .with_thread_ids(true)
                .with_thread_names(true),
        )
        .with(filter)
        .with(tracing_error::ErrorLayer::default())
        .init();

    std::panic::set_hook(Box::new(|panic_info| {
        let payload = panic_info
            .payload()
            .downcast_ref::<&str>()
            .map(ToString::to_string)
            .or_else(|| panic_info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "Unknown panic payload".to_string());

        let location = panic_info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_else(|| "unknown".to_string());

        tracing::error!(
            panic = %payload,
            location = %location,
            "Application panicked"
        );
    }));
}

/// Datasource calls at or above this duration emit a `warn` line.
pub const SLOW_DATASOURCE_THRESHOLD_MS: u64 = 500;

/// True when `value` is a canonical UUIDv4 (version nibble 4, variant 8/9/a/b).
#[must_use]
pub fn is_valid_correlation_id(value: &str) -> bool {
    if !is_valid_uuid(value) {
        return false;
    }
    let bytes = value.as_bytes();
    bytes[14] == b'4' && matches!(bytes[19], b'8' | b'9' | b'a' | b'b' | b'A' | b'B')
}

/// Use a well-formed client-supplied correlation ID; otherwise mint a fresh one.
#[must_use]
pub fn resolve_correlation_id(header: Option<&str>) -> String {
    match header {
        Some(value) if is_valid_correlation_id(value) => value.to_string(),
        _ => uuid::Uuid::new_v4().to_string(),
    }
}

/// Fresh correlation ID for paths with no upstream header (e.g. legacy INTENT).
#[must_use]
pub fn new_correlation_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Milliseconds elapsed since `start`, saturating rather than truncating.
#[must_use]
pub fn elapsed_ms(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Await a datasource call and emit a `warn` when it takes >= 500 ms.
pub async fn timed<F, T, E>(
    datasource: &'static str,
    operation: &'static str,
    future: F,
) -> Result<T, E>
where
    F: Future<Output = Result<T, E>>,
{
    let start = Instant::now();
    let result = future.await;
    let duration_ms = elapsed_ms(start);

    if duration_ms >= SLOW_DATASOURCE_THRESHOLD_MS {
        tracing::warn!(
            datasource,
            operation,
            duration_ms,
            wall_clock = %chrono::Utc::now().to_rfc3339(),
            "Slow datasource call"
        );
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_valid_v4_correlation_id_is_accepted() {
        let id = "550e8400-e29b-41d4-a716-446655440000";
        assert!(is_valid_correlation_id(id));
        assert_eq!(resolve_correlation_id(Some(id)), id);
    }

    #[test]
    fn test_malformed_or_non_v4_is_replaced() {
        for bad in [
            "",
            "not-a-uuid",
            "550e8400-e29b-11d4-a716-446655440000", // version 1
            "550e8400-e29b-41d4-c716-446655440000", // bad variant
            "550e8400e29b41d4a716446655440000",
        ] {
            assert!(!is_valid_correlation_id(bad), "{bad}");
            let resolved = resolve_correlation_id(Some(bad));
            assert_ne!(resolved, bad);
            assert!(is_valid_correlation_id(&resolved), "{resolved}");
        }
    }

    #[test]
    fn test_missing_header_mints_a_valid_uuid() {
        let resolved = resolve_correlation_id(None);
        assert!(is_valid_correlation_id(&resolved));
    }

    #[tokio::test]
    async fn test_timed_passes_result_through() {
        let result: Result<u32, ()> = timed("DynamoDB", "get_item", async { Ok(7) }).await;
        assert_eq!(result, Ok(7));
    }
}

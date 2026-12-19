use serde::{Deserialize, Serialize};

use crate::utils::time;

/// API-validated upload record. Written before the client PUTs bytes and the
/// worker's only trusted source of the logical parent/name (the S3 key is opaque).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Intent {
    pub item_id: String,
    pub owner_id: String,
    pub parent_id: String,
    pub name: String,
    pub content_type: String,
    /// Request correlation ID linking the async indexing logs back to the upload.
    /// Empty on legacy records; the worker mints a fresh UUID in that case.
    #[serde(default)]
    pub correlation_id: String,
    /// JWT `sub` of the uploader (logging only, absent on legacy records).
    #[serde(default)]
    pub principal_id: Option<String>,
    /// Crash-safety expiry (Unix **seconds**, as DynamoDB TTL requires) — the
    /// intent is deleted once the item is written.
    pub ttl: i64,
}

/// Intents survive 24 h: enough to cover a stuck upload plus the indexing gap.
pub const INTENT_TTL_SECS: i64 = 24 * 60 * 60;

impl Intent {
    #[must_use]
    pub fn new(
        item_id: String,
        owner_id: String,
        parent_id: String,
        name: String,
        content_type: String,
    ) -> Self {
        Self {
            item_id,
            owner_id,
            parent_id,
            name,
            content_type,
            correlation_id: String::new(),
            principal_id: None,
            ttl: time::now_as_unix_secs() + INTENT_TTL_SECS,
        }
    }

    /// Attach the upload request's correlation context (logging only).
    #[must_use]
    pub fn with_trace(
        mut self,
        correlation_id: impl Into<String>,
        principal_id: Option<String>,
    ) -> Self {
        self.correlation_id = correlation_id.into();
        self.principal_id = principal_id;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: &str = "550e8400-e29b-41d4-a716-446655440000";

    fn intent() -> Intent {
        Intent::new(
            "i1".into(),
            OWNER.into(),
            format!("ROOT#{OWNER}"),
            "cat.jpg".into(),
            "image/jpeg".into(),
        )
    }

    #[test]
    fn test_new_intent_sets_a_24h_ttl_in_epoch_seconds() {
        let intent = intent();
        let now_secs = time::now_as_unix_secs();

        // DynamoDB TTL reads epoch seconds; millis would expire ~50,000 years out.
        assert!(intent.ttl > now_secs, "{} <= {now_secs}", intent.ttl);
        assert!(intent.ttl <= now_secs + INTENT_TTL_SECS);
        assert!(
            (intent.ttl - (now_secs + INTENT_TTL_SECS)).abs() <= 60,
            "expected now_secs + 86400, got {}",
            intent.ttl
        );
    }

    #[test]
    fn test_intent_has_no_status_field() {
        // The record is deleted on consumption; a status field would be dead state.
        let json = serde_json::to_value(intent()).unwrap();
        assert!(json.get("status").is_none());
        assert_eq!(json["owner_id"], OWNER);
    }

    #[test]
    fn test_intent_serde_roundtrip() {
        let intent = intent().with_trace("cid-1", Some("principal-1".into()));
        let json = serde_json::to_string(&intent).unwrap();
        assert_eq!(serde_json::from_str::<Intent>(&json).unwrap(), intent);
        assert_eq!(intent.correlation_id, "cid-1");
        assert_eq!(intent.principal_id.as_deref(), Some("principal-1"));
    }

    #[test]
    fn test_legacy_intent_without_trace_fields_deserializes() {
        let json = serde_json::json!({
            "item_id": "i1",
            "owner_id": OWNER,
            "parent_id": format!("ROOT#{OWNER}"),
            "name": "cat.jpg",
            "content_type": "image/jpeg",
            "ttl": 1
        });
        let intent: Intent = serde_json::from_value(json).unwrap();
        assert!(intent.correlation_id.is_empty());
        assert_eq!(intent.principal_id, None);
    }
}

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `delete` or `move`. A move needs exactly one target: `parent_id` or
/// `move_to_root: true` (they are mutually exclusive).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BulkRequest {
    pub action: String,
    pub items: Vec<String>,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub move_to_root: Option<bool>,
}

impl BulkRequest {
    #[must_use]
    pub fn to_root(&self) -> bool {
        self.move_to_root == Some(true)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct BulkItemResultData {
    pub item_id: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct BulkData {
    pub results: Vec<BulkItemResultData>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct BulkResponse {
    pub data: BulkData,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bulk_request_parses_delete_and_move() {
        let delete: BulkRequest =
            serde_json::from_str(r#"{"action":"delete","items":["a","b"]}"#).unwrap();
        assert_eq!(delete.action, "delete");
        assert_eq!(delete.parent_id, None);

        let mv: BulkRequest =
            serde_json::from_str(r#"{"action":"move","items":["a"],"parent_id":"f1"}"#).unwrap();
        assert_eq!(mv.parent_id.as_deref(), Some("f1"));
    }

    #[test]
    fn test_result_omits_error_when_absent() {
        let data = BulkItemResultData {
            item_id: "a".into(),
            status: "ok".into(),
            error: None,
        };
        let json = serde_json::to_string(&data).unwrap();
        assert!(!json.contains("error"));
    }

    #[test]
    fn test_bulk_request_rejects_unknown_fields() {
        let json = r#"{"action":"delete","items":["a"],"unknown":"x"}"#;
        assert!(serde_json::from_str::<BulkRequest>(json).is_err());
    }
}

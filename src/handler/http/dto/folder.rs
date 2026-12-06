use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Create a folder under `parent_id` (`None` = library root).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CreateFolderRequest {
    #[serde(default)]
    pub parent_id: Option<String>,
    pub name: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_root_folder_request_omits_parent() {
        let request: CreateFolderRequest = serde_json::from_str(r#"{"name":"media"}"#).unwrap();
        assert_eq!(request.parent_id, None);
        assert_eq!(request.name, "media");
    }

    #[test]
    fn test_nested_folder_request_carries_parent() {
        let request: CreateFolderRequest =
            serde_json::from_str(r#"{"parent_id":"f1","name":"photos"}"#).unwrap();
        assert_eq!(request.parent_id.as_deref(), Some("f1"));
    }
}

use crate::config::MAX_UPLOAD_BATCH;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// One file to upload. `parent_id` is `None` for the library root.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UploadFileRequest {
    #[serde(default)]
    pub parent_id: Option<String>,
    pub name: String,
    pub content_type: String,
    /// Declared size in bytes; must be ≤ 5 GB (single PUT).
    pub size: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UploadIntentRequest {
    pub files: Vec<UploadFileRequest>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct UploadIntentData {
    pub item_id: String,
    /// Presigned S3 `PUT` URL — the client uploads directly to S3.
    pub upload_url: String,
    /// Normalised content type to send as the `Content-Type` header on the PUT.
    /// The presigned URL is signed against this value; sending anything else
    /// (e.g. the original `File.type`) fails with 403.
    pub content_type: String,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct UploadIntentResponse {
    pub data: UploadIntentsData,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct UploadIntentsData {
    pub uploads: Vec<UploadIntentData>,
}

impl UploadIntentRequest {
    /// Reject batches that cannot be served in one request.
    pub fn validate(&self) -> Result<(), String> {
        if self.files.is_empty() {
            return Err("files must not be empty".to_string());
        }
        if self.files.len() > MAX_UPLOAD_BATCH {
            return Err(format!("at most {MAX_UPLOAD_BATCH} files per request"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(count: usize) -> UploadIntentRequest {
        UploadIntentRequest {
            files: (0..count)
                .map(|i| UploadFileRequest {
                    parent_id: None,
                    name: format!("file-{i}.jpg"),
                    content_type: "image/jpeg".to_string(),
                    size: 10,
                })
                .collect(),
        }
    }

    #[test]
    fn test_empty_batch_is_invalid() {
        assert!(request(0).validate().is_err());
    }

    #[test]
    fn test_oversized_batch_is_invalid() {
        assert!(request(MAX_UPLOAD_BATCH).validate().is_ok());
        assert!(request(MAX_UPLOAD_BATCH + 1).validate().is_err());
    }

    #[test]
    fn test_request_deserializes_without_parent_id() {
        let json = r#"{"files":[{"name":"a.jpg","content_type":"image/jpeg","size":1}]}"#;
        let request: UploadIntentRequest = serde_json::from_str(json).unwrap();
        assert_eq!(request.files[0].parent_id, None);
    }

    #[test]
    fn test_upload_file_request_rejects_unknown_fields() {
        let json = r#"{"name":"a.jpg","content_type":"image/jpeg","size":1,"unknown":"x"}"#;
        assert!(serde_json::from_str::<UploadFileRequest>(json).is_err());
    }

    #[test]
    fn test_upload_intent_request_rejects_unknown_fields() {
        let json =
            r#"{"files":[{"name":"a.jpg","content_type":"image/jpeg","size":1}],"unknown":"x"}"#;
        assert!(serde_json::from_str::<UploadIntentRequest>(json).is_err());
    }
}

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// One signature request: file URL, or its thumbnail derivative.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SignUrlRequest {
    pub item_id: String,
    #[serde(default)]
    pub thumbnail: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SignUrlRequests {
    pub items: Vec<SignUrlRequest>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SignedUrlData {
    pub item_id: String,
    pub thumbnail: bool,
    pub url: String,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SignedUrlsData {
    pub urls: Vec<SignedUrlData>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SignedUrlsResponse {
    pub data: SignedUrlsData,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_thumbnail_defaults_to_false() {
        let requests: SignUrlRequests =
            serde_json::from_str(r#"{"items":[{"item_id":"i1"}]}"#).unwrap();
        assert!(!requests.items[0].thumbnail);
    }

    #[test]
    fn test_sign_url_request_rejects_unknown_fields() {
        let json = r#"{"item_id":"i1","unknown":"x"}"#;
        assert!(serde_json::from_str::<SignUrlRequest>(json).is_err());
    }

    #[test]
    fn test_sign_url_requests_rejects_unknown_fields() {
        let json = r#"{"items":[{"item_id":"i1"}],"unknown":"x"}"#;
        assert!(serde_json::from_str::<SignUrlRequests>(json).is_err());
    }
}

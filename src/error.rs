use thiserror::Error;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("Invalid request: {context}")]
    InvalidRequest {
        context: String,
        #[source]
        source: Option<anyhow::Error>,
    },

    #[error("Service not initialized: {context}")]
    NotInitialized { context: String },

    #[error("Resource not found: {context}")]
    NotFound { context: String },

    #[error("Internal error: {context}")]
    Internal {
        context: String,
        #[source]
        source: Option<anyhow::Error>,
    },

    #[error("S3 error: {context}")]
    S3 {
        context: String,
        #[source]
        source: anyhow::Error,
    },

    #[error("DynamoDB error: {context}")]
    DynamoDb {
        context: String,
        #[source]
        source: Option<anyhow::Error>,
    },

    #[error("Metadata extraction error: {context}")]
    Metadata {
        context: String,
        #[source]
        source: Option<anyhow::Error>,
    },

    #[error("Time calculation error: {context}")]
    Time { context: String },

    #[error("URL decoding error: {context}")]
    UrlDecode {
        context: String,
        #[source]
        source: anyhow::Error,
    },

    #[error("Serialization error: {context}")]
    Serialization {
        context: String,
        #[source]
        source: anyhow::Error,
    },

    #[error("Invalid format: {context}")]
    InvalidFormat { context: String },

    #[error("CloudFront signing error: {context}")]
    CloudFrontSigning {
        context: String,
        #[source]
        source: anyhow::Error,
    },

    #[error("Thumbnail generation error: {context}")]
    Thumbnail {
        context: String,
        #[source]
        source: Option<anyhow::Error>,
    },

    #[error("JWT parse error: {context}")]
    JwtParse {
        context: String,
        #[source]
        source: Option<anyhow::Error>,
    },

    #[error("SSM error: {context}")]
    Ssm {
        context: String,
        #[source]
        source: Option<anyhow::Error>,
    },

    /// Authorization failure (403). `context` is for logs only and is never
    /// returned to the client.
    #[error("Forbidden: {context}")]
    Forbidden { context: String },

    /// Deleting a folder that still has direct children (409).
    #[error("Folder is not empty: {context}")]
    FolderNotEmpty { context: String },
}

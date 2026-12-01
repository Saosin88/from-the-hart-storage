use crate::repository::DynamoDbRepositoryTrait;
use std::sync::Arc;

#[cfg(feature = "sqs")]
use crate::repository::S3RepositoryTrait;

#[cfg(feature = "sqs")]
use crate::service::metadata::MetadataServiceTrait;

#[cfg(feature = "http")]
use crate::service::access::CloudFrontSigner;

#[derive(Clone)]
pub struct AppState {
    #[cfg(feature = "sqs")]
    pub s3_repository: Option<Arc<dyn S3RepositoryTrait>>,
    pub dynamo_db_repository: Arc<dyn DynamoDbRepositoryTrait>,
    #[cfg(feature = "sqs")]
    pub metadata_service: Option<Arc<dyn MetadataServiceTrait>>,
    #[cfg(feature = "http")]
    pub cloudfront_signer: Option<Arc<CloudFrontSigner>>,
    #[cfg(feature = "http")]
    pub cloudfront_domain: Option<String>,
    pub start_time: std::time::Instant,
}

impl AppState {
    /// Create the always-required core state; add domain-specific state via
    /// [`AppState::with_sqs`] and [`AppState::with_http`].
    #[must_use]
    pub fn new(dynamo_db_repository: Arc<dyn DynamoDbRepositoryTrait>) -> Self {
        Self {
            #[cfg(feature = "sqs")]
            s3_repository: None,
            dynamo_db_repository,
            #[cfg(feature = "sqs")]
            metadata_service: None,
            #[cfg(feature = "http")]
            cloudfront_signer: None,
            #[cfg(feature = "http")]
            cloudfront_domain: None,
            start_time: std::time::Instant::now(),
        }
    }

    #[cfg(feature = "sqs")]
    #[must_use]
    pub fn with_sqs(
        mut self,
        s3_repository: Option<Arc<dyn S3RepositoryTrait>>,
        metadata_service: Option<Arc<dyn MetadataServiceTrait>>,
    ) -> Self {
        self.s3_repository = s3_repository;
        self.metadata_service = metadata_service;
        self
    }

    #[cfg(feature = "http")]
    #[must_use]
    pub fn with_http(
        mut self,
        cloudfront_signer: Option<Arc<CloudFrontSigner>>,
        cloudfront_domain: Option<String>,
    ) -> Self {
        self.cloudfront_signer = cloudfront_signer;
        self.cloudfront_domain = cloudfront_domain;
        self
    }
}

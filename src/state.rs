use crate::repository::{DynamoDbRepositoryTrait, S3RepositoryTrait};
use std::sync::Arc;

#[cfg(feature = "sqs")]
use crate::repository::QueueRepositoryTrait;

#[cfg(feature = "sqs")]
use crate::service::metadata::MetadataServiceTrait;

#[cfg(feature = "sqs")]
use crate::service::thumbnail::ThumbnailServiceTrait;

#[cfg(feature = "http")]
use crate::service::access::CloudFrontSigner;

#[derive(Clone)]
pub struct AppState {
    pub dynamo_db_repository: Arc<dyn DynamoDbRepositoryTrait>,
    /// S3 access for presigning uploads, deleting objects, and writing thumbnails.
    pub s3_repository: Option<Arc<dyn S3RepositoryTrait>>,
    /// Object store bucket holding every item (`{owner_id}/{item_id}`).
    pub bucket: Option<String>,
    /// Outbound queue for thumbnail jobs (SQS worker).
    #[cfg(feature = "sqs")]
    pub queue_repository: Option<Arc<dyn QueueRepositoryTrait>>,
    #[cfg(feature = "sqs")]
    pub thumbnail_queue_url: Option<String>,
    #[cfg(feature = "sqs")]
    pub metadata_service: Option<Arc<dyn MetadataServiceTrait>>,
    #[cfg(feature = "sqs")]
    pub thumbnail_service: Option<Arc<dyn ThumbnailServiceTrait>>,
    #[cfg(feature = "http")]
    pub cloudfront_signer: Option<Arc<CloudFrontSigner>>,
    #[cfg(feature = "http")]
    pub cloudfront_domain: Option<String>,
    /// Kill switch for the expired-trash sweeper (env `SWEEPER_ENABLED`).
    pub sweeper_enabled: bool,
    pub start_time: std::time::Instant,
}

impl AppState {
    /// Create the always-required core state; add domain-specific state via
    /// [`AppState::with_storage`], [`AppState::with_sqs`], and [`AppState::with_http`].
    #[must_use]
    pub fn new(dynamo_db_repository: Arc<dyn DynamoDbRepositoryTrait>) -> Self {
        Self {
            dynamo_db_repository,
            s3_repository: None,
            bucket: None,
            #[cfg(feature = "sqs")]
            queue_repository: None,
            #[cfg(feature = "sqs")]
            thumbnail_queue_url: None,
            #[cfg(feature = "sqs")]
            metadata_service: None,
            #[cfg(feature = "sqs")]
            thumbnail_service: None,
            #[cfg(feature = "http")]
            cloudfront_signer: None,
            #[cfg(feature = "http")]
            cloudfront_domain: None,
            sweeper_enabled: false,
            start_time: std::time::Instant::now(),
        }
    }

    #[must_use]
    pub fn with_storage(
        mut self,
        s3_repository: Arc<dyn S3RepositoryTrait>,
        bucket: String,
    ) -> Self {
        self.s3_repository = Some(s3_repository);
        self.bucket = Some(bucket);
        self
    }

    /// Enabled only after the first verified end-to-end sweep (design §8.3).
    #[must_use]
    pub const fn with_sweeper(mut self, enabled: bool) -> Self {
        self.sweeper_enabled = enabled;
        self
    }

    #[cfg(feature = "sqs")]
    #[must_use]
    pub fn with_queue(
        mut self,
        queue_repository: Arc<dyn QueueRepositoryTrait>,
        thumbnail_queue_url: Option<String>,
    ) -> Self {
        self.queue_repository = Some(queue_repository);
        self.thumbnail_queue_url = thumbnail_queue_url;
        self
    }

    #[cfg(feature = "sqs")]
    #[must_use]
    pub fn with_sqs(
        mut self,
        metadata_service: Arc<dyn MetadataServiceTrait>,
        thumbnail_service: Arc<dyn ThumbnailServiceTrait>,
    ) -> Self {
        self.metadata_service = Some(metadata_service);
        self.thumbnail_service = Some(thumbnail_service);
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

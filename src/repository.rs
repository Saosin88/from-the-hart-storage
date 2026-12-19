use crate::error::StorageError;
use crate::service::models::{Grant, Intent, Item, ThumbnailState};
use async_trait::async_trait;
use aws_sdk_s3::operation::head_object::HeadObjectOutput;

pub(crate) mod aws_config;
pub mod dynamodb;
pub mod s3;
#[cfg(feature = "sqs")]
pub mod sqs;
pub mod ssm;
pub mod telemetry;
pub mod utils;

#[cfg(test)]
pub mod mock;

/// Single-table access patterns (design §4.6). Every method maps to one query,
/// one write, or one batch — no scans.
#[async_trait]
pub trait DynamoDbRepositoryTrait: Send + Sync {
    /// Write the canonical ITEM plus its GSI projections (one PutItem).
    async fn put_item(&self, item: &Item) -> Result<(), StorageError>;

    async fn get_item(&self, item_id: &str) -> Result<Option<Item>, StorageError>;

    /// Rename and/or move: one UpdateItem that rewrites the children-index keys.
    async fn update_item(
        &self,
        item: &Item,
        name: Option<&str>,
        parent_id: Option<&str>,
    ) -> Result<Item, StorageError>;

    async fn delete_item(&self, item_id: &str) -> Result<(), StorageError>;

    /// Delete the row only when it is still trashed. `false` when the item was
    /// restored (or already purged), so the caller leaves its bytes alone.
    async fn delete_item_if_trashed(&self, item_id: &str) -> Result<bool, StorageError>;

    /// Batched delete (BatchWriteItem, 25 per request).
    async fn delete_items(&self, item_ids: &[String]) -> Result<(), StorageError>;

    /// Trash or restore: swaps the children/media keys for the trash key.
    /// Trashing never writes `ttl` — the sweeper owns trashed-ITEM expiry.
    async fn set_trash(&self, item: &Item, trash: bool) -> Result<Item, StorageError>;

    /// Move the thumbnail lifecycle (one UpdateItem, no GSI keys change).
    async fn set_thumbnail_state(
        &self,
        item: &Item,
        state: ThumbnailState,
    ) -> Result<Item, StorageError>;

    async fn query_children(
        &self,
        parent_id: &str,
        limit: i32,
        cursor: Option<String>,
    ) -> Result<(Vec<Item>, Option<String>), StorageError>;

    async fn query_media(
        &self,
        owner_id: &str,
        limit: i32,
        cursor: Option<String>,
    ) -> Result<(Vec<Item>, Option<String>), StorageError>;

    async fn query_trash(
        &self,
        owner_id: &str,
        limit: i32,
        cursor: Option<String>,
    ) -> Result<(Vec<Item>, Option<String>), StorageError>;

    /// Owner-agnostic scan of `trash-index` for items trashed before
    /// `cutoff_ms`. Sparse-index scan (design §6, ADR-H2), oldest first.
    async fn scan_expired_trash(
        &self,
        cutoff_ms: i64,
        limit: i32,
        cursor: Option<String>,
    ) -> Result<(Vec<Item>, Option<String>), StorageError>;

    async fn count_children(&self, parent_id: &str) -> Result<i32, StorageError>;

    async fn query_grants_received(&self, recipient_id: &str) -> Result<Vec<Grant>, StorageError>;

    async fn query_grants_issued(&self, owner_id: &str) -> Result<Vec<Grant>, StorageError>;

    /// Batched intent write (BatchWriteItem, 25 per request).
    async fn put_intents(&self, intents: &[Intent]) -> Result<(), StorageError>;

    async fn get_intent(&self, item_id: &str) -> Result<Option<Intent>, StorageError>;

    async fn delete_intent(&self, item_id: &str) -> Result<(), StorageError>;
}

#[async_trait]
pub trait S3RepositoryTrait: Send + Sync {
    async fn get_object_metadata(
        &self,
        bucket: &str,
        key: &str,
    ) -> Result<HeadObjectOutput, StorageError>;

    async fn fetch_head_bytes(
        &self,
        bucket: &str,
        key: &str,
        num_bytes: u64,
    ) -> Result<Vec<u8>, StorageError>;

    /// Whole object body — needed to decode an image for thumbnailing.
    async fn get_object_bytes(&self, bucket: &str, key: &str) -> Result<Vec<u8>, StorageError>;

    /// Presigned S3 `PUT` URL — uploads go straight to S3, never through the gateway.
    async fn presign_put(
        &self,
        bucket: &str,
        key: &str,
        content_type: &str,
        ttl_secs: u64,
    ) -> Result<String, StorageError>;

    async fn delete_object(&self, bucket: &str, key: &str) -> Result<(), StorageError>;

    /// Upload a generated thumbnail next to the source object.
    async fn put_object(
        &self,
        bucket: &str,
        key: &str,
        body: Vec<u8>,
        content_type: &str,
    ) -> Result<(), StorageError>;
}

/// Outbound queue (thumbnail jobs). Kept behind a trait so the worker is testable.
#[cfg(feature = "sqs")]
#[async_trait]
pub trait QueueRepositoryTrait: Send + Sync {
    async fn send_message(&self, queue_url: &str, body: &str) -> Result<(), StorageError>;
}

#[async_trait]
pub trait SsmRepositoryTrait: Send + Sync {
    async fn get_parameter(
        &self,
        path: &str,
        with_decryption: bool,
    ) -> Result<String, StorageError>;
}

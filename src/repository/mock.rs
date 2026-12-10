//! Strict `VecDeque` mocks. Calls are recorded and responses queue in order.
//!
//! Strict mode panics on *any* call that has no queued response — used by tests
//! that prove an authorization failure never reached business logic. Outside
//! strict mode, reads return a "not configured" error (never a silent default)
//! while writes default to success, since their neutral outcome is observable
//! through the recorded call.

#![allow(clippy::type_complexity)] // call logs are tuples of call arguments

use crate::error::StorageError;
use crate::repository::{DynamoDbRepositoryTrait, S3RepositoryTrait, SsmRepositoryTrait};
#[cfg(feature = "sqs")]
use crate::service::metadata::MetadataServiceTrait;
use crate::service::models::{Grant, Intent, Item, ThumbnailState};
use async_trait::async_trait;
use aws_sdk_s3::operation::head_object::HeadObjectOutput;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

type Queue<T> = Arc<Mutex<VecDeque<Result<T, StorageError>>>>;

fn push_response<T>(queue: &Queue<T>, response: Result<T, StorageError>) {
    queue.lock().unwrap().push_back(response);
}

fn pop_response<T>(
    queue: &Queue<T>,
    strict: &AtomicBool,
    name: &str,
    default: impl FnOnce() -> Result<T, StorageError>,
) -> Result<T, StorageError> {
    if let Some(response) = queue.lock().unwrap().pop_front() {
        return response;
    }
    if strict.load(Ordering::SeqCst) {
        panic!("{name} called but no responses configured");
    }
    default()
}

fn not_configured(name: &str) -> StorageError {
    StorageError::DynamoDb {
        context: format!("Mock not configured for {name}"),
        source: None,
    }
}

// ---------------------------------------------------------------------------
// MockDynamoDbRepository
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
pub struct MockDynamoDbRepository {
    strict: Arc<AtomicBool>,

    put_item_calls: Arc<Mutex<Vec<Item>>>,
    get_item_calls: Arc<Mutex<Vec<String>>>,
    update_item_calls: Arc<Mutex<Vec<(Item, Option<String>, Option<String>)>>>,
    delete_item_calls: Arc<Mutex<Vec<String>>>,
    delete_item_if_trashed_calls: Arc<Mutex<Vec<String>>>,
    set_thumbnail_state_calls: Arc<Mutex<Vec<(String, ThumbnailState)>>>,
    delete_items_calls: Arc<Mutex<Vec<Vec<String>>>>,
    set_trash_calls: Arc<Mutex<Vec<(Item, bool)>>>,
    query_children_calls: Arc<Mutex<Vec<(String, i32, Option<String>)>>>,
    query_media_calls: Arc<Mutex<Vec<(String, i32, Option<String>)>>>,
    query_trash_calls: Arc<Mutex<Vec<(String, i32, Option<String>)>>>,
    count_children_calls: Arc<Mutex<Vec<String>>>,
    scan_expired_trash_calls: Arc<Mutex<Vec<(i64, i32, Option<String>)>>>,
    query_grants_received_calls: Arc<Mutex<Vec<String>>>,
    query_grants_issued_calls: Arc<Mutex<Vec<String>>>,
    put_intents_calls: Arc<Mutex<Vec<Vec<Intent>>>>,
    get_intent_calls: Arc<Mutex<Vec<String>>>,
    delete_intent_calls: Arc<Mutex<Vec<String>>>,

    put_item_responses: Queue<()>,
    get_item_responses: Queue<Option<Item>>,
    update_item_responses: Queue<Item>,
    delete_item_responses: Queue<()>,
    delete_item_if_trashed_responses: Queue<bool>,
    delete_items_responses: Queue<()>,
    set_trash_responses: Queue<Item>,
    set_thumbnail_state_responses: Queue<Item>,
    query_children_responses: Queue<(Vec<Item>, Option<String>)>,
    query_media_responses: Queue<(Vec<Item>, Option<String>)>,
    query_trash_responses: Queue<(Vec<Item>, Option<String>)>,
    count_children_responses: Queue<i32>,
    scan_expired_trash_responses: Queue<(Vec<Item>, Option<String>)>,
    query_grants_received_responses: Queue<Vec<Grant>>,
    query_grants_issued_responses: Queue<Vec<Grant>>,
    put_intents_responses: Queue<()>,
    get_intent_responses: Queue<Option<Intent>>,
    delete_intent_responses: Queue<()>,
}

impl MockDynamoDbRepository {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_strict_mode(&self, strict: bool) {
        self.strict.store(strict, Ordering::SeqCst);
    }

    #[must_use]
    pub fn with_put_item_response(self, response: Result<(), StorageError>) -> Self {
        push_response(&self.put_item_responses, response);
        self
    }

    #[must_use]
    pub fn with_get_item_response(self, response: Result<Option<Item>, StorageError>) -> Self {
        push_response(&self.get_item_responses, response);
        self
    }

    #[must_use]
    pub fn with_update_item_response(self, response: Result<Item, StorageError>) -> Self {
        push_response(&self.update_item_responses, response);
        self
    }

    #[must_use]
    pub fn with_delete_item_response(self, response: Result<(), StorageError>) -> Self {
        push_response(&self.delete_item_responses, response);
        self
    }

    #[must_use]
    pub fn with_delete_item_if_trashed_response(
        self,
        response: Result<bool, StorageError>,
    ) -> Self {
        push_response(&self.delete_item_if_trashed_responses, response);
        self
    }

    #[must_use]
    pub fn with_delete_items_response(self, response: Result<(), StorageError>) -> Self {
        push_response(&self.delete_items_responses, response);
        self
    }

    #[must_use]
    pub fn with_set_trash_response(self, response: Result<Item, StorageError>) -> Self {
        push_response(&self.set_trash_responses, response);
        self
    }

    #[must_use]
    pub fn with_set_thumbnail_state_response(self, response: Result<Item, StorageError>) -> Self {
        push_response(&self.set_thumbnail_state_responses, response);
        self
    }

    #[must_use]
    pub fn with_query_children_response(
        self,
        response: Result<(Vec<Item>, Option<String>), StorageError>,
    ) -> Self {
        push_response(&self.query_children_responses, response);
        self
    }

    #[must_use]
    pub fn with_query_media_response(
        self,
        response: Result<(Vec<Item>, Option<String>), StorageError>,
    ) -> Self {
        push_response(&self.query_media_responses, response);
        self
    }

    #[must_use]
    pub fn with_query_trash_response(
        self,
        response: Result<(Vec<Item>, Option<String>), StorageError>,
    ) -> Self {
        push_response(&self.query_trash_responses, response);
        self
    }

    #[must_use]
    pub fn with_scan_expired_trash_response(
        self,
        response: Result<(Vec<Item>, Option<String>), StorageError>,
    ) -> Self {
        push_response(&self.scan_expired_trash_responses, response);
        self
    }

    #[must_use]
    pub fn with_count_children_response(self, response: Result<i32, StorageError>) -> Self {
        push_response(&self.count_children_responses, response);
        self
    }

    #[must_use]
    pub fn with_query_grants_received_response(
        self,
        response: Result<Vec<Grant>, StorageError>,
    ) -> Self {
        push_response(&self.query_grants_received_responses, response);
        self
    }

    #[must_use]
    pub fn with_query_grants_issued_response(
        self,
        response: Result<Vec<Grant>, StorageError>,
    ) -> Self {
        push_response(&self.query_grants_issued_responses, response);
        self
    }

    #[must_use]
    pub fn with_put_intents_response(self, response: Result<(), StorageError>) -> Self {
        push_response(&self.put_intents_responses, response);
        self
    }

    #[must_use]
    pub fn with_get_intent_response(self, response: Result<Option<Intent>, StorageError>) -> Self {
        push_response(&self.get_intent_responses, response);
        self
    }

    #[must_use]
    pub fn with_delete_intent_response(self, response: Result<(), StorageError>) -> Self {
        push_response(&self.delete_intent_responses, response);
        self
    }

    #[must_use]
    pub fn put_item_calls(&self) -> Vec<Item> {
        self.put_item_calls.lock().unwrap().clone()
    }

    #[must_use]
    pub fn get_item_calls(&self) -> Vec<String> {
        self.get_item_calls.lock().unwrap().clone()
    }

    #[must_use]
    pub fn update_item_calls(&self) -> Vec<(Item, Option<String>, Option<String>)> {
        self.update_item_calls.lock().unwrap().clone()
    }

    #[must_use]
    pub fn delete_item_calls(&self) -> Vec<String> {
        self.delete_item_calls.lock().unwrap().clone()
    }

    #[must_use]
    pub fn delete_item_if_trashed_calls(&self) -> Vec<String> {
        self.delete_item_if_trashed_calls.lock().unwrap().clone()
    }

    #[must_use]
    pub fn set_thumbnail_state_calls(&self) -> Vec<(String, ThumbnailState)> {
        self.set_thumbnail_state_calls.lock().unwrap().clone()
    }

    #[must_use]
    pub fn delete_items_calls(&self) -> Vec<Vec<String>> {
        self.delete_items_calls.lock().unwrap().clone()
    }

    #[must_use]
    pub fn set_trash_calls(&self) -> Vec<(Item, bool)> {
        self.set_trash_calls.lock().unwrap().clone()
    }

    #[must_use]
    pub fn query_children_calls(&self) -> Vec<(String, i32, Option<String>)> {
        self.query_children_calls.lock().unwrap().clone()
    }

    #[must_use]
    pub fn query_media_calls(&self) -> Vec<(String, i32, Option<String>)> {
        self.query_media_calls.lock().unwrap().clone()
    }

    #[must_use]
    pub fn query_trash_calls(&self) -> Vec<(String, i32, Option<String>)> {
        self.query_trash_calls.lock().unwrap().clone()
    }

    #[must_use]
    pub fn count_children_calls(&self) -> Vec<String> {
        self.count_children_calls.lock().unwrap().clone()
    }

    #[must_use]
    pub fn scan_expired_trash_calls(&self) -> Vec<(i64, i32, Option<String>)> {
        self.scan_expired_trash_calls.lock().unwrap().clone()
    }

    #[must_use]
    pub fn query_grants_received_calls(&self) -> Vec<String> {
        self.query_grants_received_calls.lock().unwrap().clone()
    }

    #[must_use]
    pub fn query_grants_issued_calls(&self) -> Vec<String> {
        self.query_grants_issued_calls.lock().unwrap().clone()
    }

    #[must_use]
    pub fn put_intents_calls(&self) -> Vec<Vec<Intent>> {
        self.put_intents_calls.lock().unwrap().clone()
    }

    #[must_use]
    pub fn get_intent_calls(&self) -> Vec<String> {
        self.get_intent_calls.lock().unwrap().clone()
    }

    #[must_use]
    pub fn delete_intent_calls(&self) -> Vec<String> {
        self.delete_intent_calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl DynamoDbRepositoryTrait for MockDynamoDbRepository {
    async fn put_item(&self, item: &Item) -> Result<(), StorageError> {
        self.put_item_calls.lock().unwrap().push(item.clone());
        pop_response(
            &self.put_item_responses,
            &self.strict,
            "put_item",
            || Ok(()),
        )
    }

    async fn get_item(&self, item_id: &str) -> Result<Option<Item>, StorageError> {
        self.get_item_calls
            .lock()
            .unwrap()
            .push(item_id.to_string());
        pop_response(&self.get_item_responses, &self.strict, "get_item", || {
            Err(not_configured("get_item"))
        })
    }

    async fn update_item(
        &self,
        item: &Item,
        name: Option<&str>,
        parent_id: Option<&str>,
    ) -> Result<Item, StorageError> {
        self.update_item_calls.lock().unwrap().push((
            item.clone(),
            name.map(ToString::to_string),
            parent_id.map(ToString::to_string),
        ));
        pop_response(
            &self.update_item_responses,
            &self.strict,
            "update_item",
            || {
                let mut updated = item.clone();
                if let Some(name) = name {
                    updated.name = name.to_string();
                }
                if let Some(parent_id) = parent_id {
                    updated.parent_id = parent_id.to_string();
                }
                Ok(updated)
            },
        )
    }

    async fn delete_item(&self, item_id: &str) -> Result<(), StorageError> {
        self.delete_item_calls
            .lock()
            .unwrap()
            .push(item_id.to_string());
        pop_response(
            &self.delete_item_responses,
            &self.strict,
            "delete_item",
            || Ok(()),
        )
    }

    async fn delete_item_if_trashed(&self, item_id: &str) -> Result<bool, StorageError> {
        self.delete_item_if_trashed_calls
            .lock()
            .unwrap()
            .push(item_id.to_string());
        pop_response(
            &self.delete_item_if_trashed_responses,
            &self.strict,
            "delete_item_if_trashed",
            || Ok(true),
        )
    }

    async fn delete_items(&self, item_ids: &[String]) -> Result<(), StorageError> {
        self.delete_items_calls
            .lock()
            .unwrap()
            .push(item_ids.to_vec());
        pop_response(
            &self.delete_items_responses,
            &self.strict,
            "delete_items",
            || Ok(()),
        )
    }

    async fn set_trash(&self, item: &Item, trash: bool) -> Result<Item, StorageError> {
        self.set_trash_calls
            .lock()
            .unwrap()
            .push((item.clone(), trash));
        pop_response(&self.set_trash_responses, &self.strict, "set_trash", || {
            Ok(Item {
                trash,
                trashed_date: trash.then(crate::utils::time::now_as_unix_millis),
                ..item.clone()
            })
        })
    }

    async fn set_thumbnail_state(
        &self,
        item: &Item,
        state: ThumbnailState,
    ) -> Result<Item, StorageError> {
        self.set_thumbnail_state_calls
            .lock()
            .unwrap()
            .push((item.item_id.clone(), state));
        pop_response(
            &self.set_thumbnail_state_responses,
            &self.strict,
            "set_thumbnail_state",
            || {
                Ok(Item {
                    thumbnail_state: state,
                    ..item.clone()
                })
            },
        )
    }

    async fn query_children(
        &self,
        parent_id: &str,
        limit: i32,
        cursor: Option<String>,
    ) -> Result<(Vec<Item>, Option<String>), StorageError> {
        self.query_children_calls
            .lock()
            .unwrap()
            .push((parent_id.to_string(), limit, cursor));
        pop_response(
            &self.query_children_responses,
            &self.strict,
            "query_children",
            || Err(not_configured("query_children")),
        )
    }

    async fn query_media(
        &self,
        owner_id: &str,
        limit: i32,
        cursor: Option<String>,
    ) -> Result<(Vec<Item>, Option<String>), StorageError> {
        self.query_media_calls
            .lock()
            .unwrap()
            .push((owner_id.to_string(), limit, cursor));
        pop_response(
            &self.query_media_responses,
            &self.strict,
            "query_media",
            || Err(not_configured("query_media")),
        )
    }

    async fn query_trash(
        &self,
        owner_id: &str,
        limit: i32,
        cursor: Option<String>,
    ) -> Result<(Vec<Item>, Option<String>), StorageError> {
        self.query_trash_calls
            .lock()
            .unwrap()
            .push((owner_id.to_string(), limit, cursor));
        pop_response(
            &self.query_trash_responses,
            &self.strict,
            "query_trash",
            || Err(not_configured("query_trash")),
        )
    }

    async fn scan_expired_trash(
        &self,
        cutoff_ms: i64,
        limit: i32,
        cursor: Option<String>,
    ) -> Result<(Vec<Item>, Option<String>), StorageError> {
        self.scan_expired_trash_calls
            .lock()
            .unwrap()
            .push((cutoff_ms, limit, cursor));
        pop_response(
            &self.scan_expired_trash_responses,
            &self.strict,
            "scan_expired_trash",
            || Err(not_configured("scan_expired_trash")),
        )
    }

    async fn count_children(&self, parent_id: &str) -> Result<i32, StorageError> {
        self.count_children_calls
            .lock()
            .unwrap()
            .push(parent_id.to_string());
        pop_response(
            &self.count_children_responses,
            &self.strict,
            "count_children",
            || Err(not_configured("count_children")),
        )
    }

    async fn query_grants_received(&self, recipient_id: &str) -> Result<Vec<Grant>, StorageError> {
        self.query_grants_received_calls
            .lock()
            .unwrap()
            .push(recipient_id.to_string());
        pop_response(
            &self.query_grants_received_responses,
            &self.strict,
            "query_grants_received",
            || Ok(vec![]),
        )
    }

    async fn query_grants_issued(&self, owner_id: &str) -> Result<Vec<Grant>, StorageError> {
        self.query_grants_issued_calls
            .lock()
            .unwrap()
            .push(owner_id.to_string());
        pop_response(
            &self.query_grants_issued_responses,
            &self.strict,
            "query_grants_issued",
            || Ok(vec![]),
        )
    }

    async fn put_intents(&self, intents: &[Intent]) -> Result<(), StorageError> {
        self.put_intents_calls
            .lock()
            .unwrap()
            .push(intents.to_vec());
        pop_response(
            &self.put_intents_responses,
            &self.strict,
            "put_intents",
            || Ok(()),
        )
    }

    async fn get_intent(&self, item_id: &str) -> Result<Option<Intent>, StorageError> {
        self.get_intent_calls
            .lock()
            .unwrap()
            .push(item_id.to_string());
        pop_response(
            &self.get_intent_responses,
            &self.strict,
            "get_intent",
            || Err(not_configured("get_intent")),
        )
    }

    async fn delete_intent(&self, item_id: &str) -> Result<(), StorageError> {
        self.delete_intent_calls
            .lock()
            .unwrap()
            .push(item_id.to_string());
        pop_response(
            &self.delete_intent_responses,
            &self.strict,
            "delete_intent",
            || Ok(()),
        )
    }
}

// ---------------------------------------------------------------------------
// MockS3Repository
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
pub struct MockS3Repository {
    pub strict: Arc<AtomicBool>,
    head_object_calls: Arc<Mutex<Vec<(String, String)>>>,
    fetch_head_bytes_calls: Arc<Mutex<Vec<(String, String, u64)>>>,
    get_object_bytes_calls: Arc<Mutex<Vec<(String, String)>>>,
    presign_put_calls: Arc<Mutex<Vec<(String, String, String, u64)>>>,
    delete_object_calls: Arc<Mutex<Vec<(String, String)>>>,
    put_object_calls: Arc<Mutex<Vec<(String, String, Vec<u8>, String)>>>,

    head_object_responses: Queue<HeadObjectOutput>,
    fetch_head_bytes_responses: Queue<Vec<u8>>,
    get_object_bytes_responses: Queue<Vec<u8>>,
    presign_put_responses: Queue<String>,
    delete_object_responses: Queue<()>,
    put_object_responses: Queue<()>,
}

impl MockS3Repository {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_strict_mode(&self, strict: bool) {
        self.strict.store(strict, Ordering::SeqCst);
    }

    #[must_use]
    pub fn with_head_object_response(
        self,
        response: Result<HeadObjectOutput, StorageError>,
    ) -> Self {
        push_response(&self.head_object_responses, response);
        self
    }

    #[must_use]
    pub fn with_fetch_head_bytes_response(self, response: Result<Vec<u8>, StorageError>) -> Self {
        push_response(&self.fetch_head_bytes_responses, response);
        self
    }

    #[must_use]
    pub fn with_get_object_bytes_response(self, response: Result<Vec<u8>, StorageError>) -> Self {
        push_response(&self.get_object_bytes_responses, response);
        self
    }

    #[must_use]
    pub fn with_presign_put_response(self, response: Result<String, StorageError>) -> Self {
        push_response(&self.presign_put_responses, response);
        self
    }

    #[must_use]
    pub fn with_delete_object_response(self, response: Result<(), StorageError>) -> Self {
        push_response(&self.delete_object_responses, response);
        self
    }

    #[must_use]
    pub fn with_put_object_response(self, response: Result<(), StorageError>) -> Self {
        push_response(&self.put_object_responses, response);
        self
    }

    #[must_use]
    pub fn head_object_calls(&self) -> Vec<(String, String)> {
        self.head_object_calls.lock().unwrap().clone()
    }

    #[must_use]
    pub fn fetch_head_bytes_calls(&self) -> Vec<(String, String, u64)> {
        self.fetch_head_bytes_calls.lock().unwrap().clone()
    }

    #[must_use]
    pub fn get_object_bytes_calls(&self) -> Vec<(String, String)> {
        self.get_object_bytes_calls.lock().unwrap().clone()
    }

    #[must_use]
    pub fn presign_put_calls(&self) -> Vec<(String, String, String, u64)> {
        self.presign_put_calls.lock().unwrap().clone()
    }

    #[must_use]
    pub fn delete_object_calls(&self) -> Vec<(String, String)> {
        self.delete_object_calls.lock().unwrap().clone()
    }

    #[must_use]
    pub fn put_object_calls(&self) -> Vec<(String, String, Vec<u8>, String)> {
        self.put_object_calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl S3RepositoryTrait for MockS3Repository {
    async fn get_object_metadata(
        &self,
        bucket: &str,
        key: &str,
    ) -> Result<HeadObjectOutput, StorageError> {
        self.head_object_calls
            .lock()
            .unwrap()
            .push((bucket.to_string(), key.to_string()));
        pop_response(
            &self.head_object_responses,
            &self.strict,
            "get_object_metadata",
            || {
                Err(StorageError::S3 {
                    context: "Mock not configured for get_object_metadata".to_string(),
                    source: anyhow::anyhow!("Mock not configured"),
                })
            },
        )
    }

    async fn fetch_head_bytes(
        &self,
        bucket: &str,
        key: &str,
        num_bytes: u64,
    ) -> Result<Vec<u8>, StorageError> {
        self.fetch_head_bytes_calls.lock().unwrap().push((
            bucket.to_string(),
            key.to_string(),
            num_bytes,
        ));
        pop_response(
            &self.fetch_head_bytes_responses,
            &self.strict,
            "fetch_head_bytes",
            || {
                Err(StorageError::S3 {
                    context: "Mock not configured for fetch_head_bytes".to_string(),
                    source: anyhow::anyhow!("Mock not configured"),
                })
            },
        )
    }

    async fn get_object_bytes(&self, bucket: &str, key: &str) -> Result<Vec<u8>, StorageError> {
        self.get_object_bytes_calls
            .lock()
            .unwrap()
            .push((bucket.to_string(), key.to_string()));
        pop_response(
            &self.get_object_bytes_responses,
            &self.strict,
            "get_object_bytes",
            || {
                Err(StorageError::S3 {
                    context: "Mock not configured for get_object_bytes".to_string(),
                    source: anyhow::anyhow!("Mock not configured"),
                })
            },
        )
    }

    async fn presign_put(
        &self,
        bucket: &str,
        key: &str,
        content_type: &str,
        ttl_secs: u64,
    ) -> Result<String, StorageError> {
        self.presign_put_calls.lock().unwrap().push((
            bucket.to_string(),
            key.to_string(),
            content_type.to_string(),
            ttl_secs,
        ));
        pop_response(
            &self.presign_put_responses,
            &self.strict,
            "presign_put",
            || {
                Ok(format!(
                    "https://s3.local/{bucket}/{key}?X-Amz-Signature=mock"
                ))
            },
        )
    }

    async fn delete_object(&self, bucket: &str, key: &str) -> Result<(), StorageError> {
        self.delete_object_calls
            .lock()
            .unwrap()
            .push((bucket.to_string(), key.to_string()));
        pop_response(
            &self.delete_object_responses,
            &self.strict,
            "delete_object",
            || Ok(()),
        )
    }

    async fn put_object(
        &self,
        bucket: &str,
        key: &str,
        body: Vec<u8>,
        content_type: &str,
    ) -> Result<(), StorageError> {
        self.put_object_calls.lock().unwrap().push((
            bucket.to_string(),
            key.to_string(),
            body,
            content_type.to_string(),
        ));
        pop_response(
            &self.put_object_responses,
            &self.strict,
            "put_object",
            || Ok(()),
        )
    }
}

// ---------------------------------------------------------------------------
// MockMetadataService
// ---------------------------------------------------------------------------

#[cfg(feature = "sqs")]
#[derive(Clone, Default)]
pub struct MockMetadataService;

#[cfg(feature = "sqs")]
impl MockMetadataService {
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

#[cfg(feature = "sqs")]
#[async_trait]
impl MetadataServiceTrait for MockMetadataService {
    async fn extract_metadata(&self, _head_bytes: &[u8], _item: &mut Item) {}
}

// ---------------------------------------------------------------------------
// MockThumbnailService
// ---------------------------------------------------------------------------

#[cfg(feature = "sqs")]
#[derive(Clone, Default)]
pub struct MockThumbnailService {
    responses: Arc<Mutex<VecDeque<Option<crate::service::thumbnail::Thumbnail>>>>,
}

#[cfg(feature = "sqs")]
impl MockThumbnailService {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue a rendered thumbnail (`None` simulates an undecodable source).
    #[must_use]
    pub fn with_thumbnail(self, thumbnail: Option<crate::service::thumbnail::Thumbnail>) -> Self {
        self.responses.lock().unwrap().push_back(thumbnail);
        self
    }
}

#[cfg(feature = "sqs")]
#[async_trait]
impl crate::service::thumbnail::ThumbnailServiceTrait for MockThumbnailService {
    async fn generate(&self, _source: Vec<u8>) -> Option<crate::service::thumbnail::Thumbnail> {
        self.responses.lock().unwrap().pop_front().flatten()
    }
}

// ---------------------------------------------------------------------------
// MockQueueRepository
// ---------------------------------------------------------------------------

#[cfg(feature = "sqs")]
#[derive(Clone, Default)]
pub struct MockQueueRepository {
    pub strict: Arc<AtomicBool>,
    send_message_calls: Arc<Mutex<Vec<(String, String)>>>,
    send_message_responses: Queue<()>,
}

#[cfg(feature = "sqs")]
impl MockQueueRepository {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_strict_mode(&self, strict: bool) {
        self.strict.store(strict, Ordering::SeqCst);
    }

    #[must_use]
    pub fn with_send_message_response(self, response: Result<(), StorageError>) -> Self {
        push_response(&self.send_message_responses, response);
        self
    }

    #[must_use]
    pub fn send_message_calls(&self) -> Vec<(String, String)> {
        self.send_message_calls.lock().unwrap().clone()
    }
}

#[cfg(feature = "sqs")]
#[async_trait]
impl crate::repository::QueueRepositoryTrait for MockQueueRepository {
    async fn send_message(&self, queue_url: &str, body: &str) -> Result<(), StorageError> {
        self.send_message_calls
            .lock()
            .unwrap()
            .push((queue_url.to_string(), body.to_string()));
        pop_response(
            &self.send_message_responses,
            &self.strict,
            "send_message",
            || Ok(()),
        )
    }
}

// ---------------------------------------------------------------------------
// MockSsmRepository
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
pub struct MockSsmRepository {
    pub strict: Arc<AtomicBool>,
    get_parameter_calls: Arc<Mutex<Vec<(String, bool)>>>,
    get_parameter_responses: Queue<String>,
}

impl MockSsmRepository {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_strict_mode(&self, strict: bool) {
        self.strict.store(strict, Ordering::SeqCst);
    }

    #[must_use]
    pub fn with_get_parameter_response(self, response: Result<String, StorageError>) -> Self {
        push_response(&self.get_parameter_responses, response);
        self
    }

    #[must_use]
    pub fn get_parameter_calls(&self) -> Vec<(String, bool)> {
        self.get_parameter_calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl SsmRepositoryTrait for MockSsmRepository {
    async fn get_parameter(
        &self,
        path: &str,
        with_decryption: bool,
    ) -> Result<String, StorageError> {
        self.get_parameter_calls
            .lock()
            .unwrap()
            .push((path.to_string(), with_decryption));
        pop_response(
            &self.get_parameter_responses,
            &self.strict,
            "get_parameter",
            || {
                Err(StorageError::Ssm {
                    context: "Mock SSM not configured".to_string(),
                    source: Some(anyhow::anyhow!("Mock not configured")),
                })
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::models::Item;

    fn item() -> Item {
        Item::new_folder(
            "f1".into(),
            Item::root_parent_id("owner"),
            "photos".into(),
            "owner".into(),
        )
    }

    #[tokio::test]
    async fn test_configured_reads_pop_in_order() {
        let repo = MockDynamoDbRepository::new()
            .with_count_children_response(Ok(1))
            .with_count_children_response(Ok(2));

        assert_eq!(repo.count_children("a").await.unwrap(), 1);
        assert_eq!(repo.count_children("b").await.unwrap(), 2);
        assert_eq!(repo.count_children_calls(), vec!["a", "b"]);
    }

    #[tokio::test]
    async fn test_exhausted_read_without_strict_mode_is_an_error() {
        let repo = MockDynamoDbRepository::new();
        let error = repo.get_item("missing").await.unwrap_err();
        assert!(matches!(error, StorageError::DynamoDb { .. }));
    }

    #[tokio::test]
    #[should_panic(expected = "get_item called but no responses configured")]
    async fn test_strict_mode_panics_on_unconfigured_read() {
        let repo = MockDynamoDbRepository::new();
        repo.set_strict_mode(true);
        let _ = repo.get_item("x").await;
    }

    #[tokio::test]
    #[should_panic(expected = "put_item called but no responses configured")]
    async fn test_strict_mode_panics_on_unconfigured_write() {
        let repo = MockDynamoDbRepository::new();
        repo.set_strict_mode(true);
        let _ = repo.put_item(&item()).await;
    }

    #[tokio::test]
    async fn test_unconfigured_write_outside_strict_mode_succeeds_and_records() {
        let repo = MockDynamoDbRepository::new();
        repo.put_item(&item()).await.unwrap();
        assert_eq!(repo.put_item_calls().len(), 1);
    }

    #[tokio::test]
    async fn test_s3_writes_are_recorded() {
        let repo = MockS3Repository::new();
        repo.put_object("bucket", "key", vec![1, 2], "image/jpeg")
            .await
            .unwrap();
        repo.delete_object("bucket", "key").await.unwrap();

        assert_eq!(repo.put_object_calls().len(), 1);
        assert_eq!(
            repo.delete_object_calls(),
            vec![("bucket".into(), "key".into())]
        );
    }

    #[tokio::test]
    async fn test_presign_put_default_url_is_key_scoped() {
        let repo = MockS3Repository::new();
        let url = repo
            .presign_put("bucket", "owner/item", "image/png", 900)
            .await
            .unwrap();
        assert!(url.contains("owner/item"));
        assert_eq!(repo.presign_put_calls().len(), 1);
    }
}

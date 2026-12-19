use crate::{
    config::TRASH_RETENTION_MS,
    error::StorageError,
    repository::telemetry::new_correlation_id,
    service::{
        file::{
            delete::purge_trashed_item,
            index::{self, ObjectKey, parse_object_key},
        },
        models::MediaType,
        thumbnail::{ThumbnailJob, run_thumbnail_job},
    },
    state::AppState,
    utils::{string, time::now_as_unix_millis},
};
use aws_lambda_events::event::{
    s3::S3Event,
    sqs::{BatchItemFailure, SqsBatchResponse, SqsEvent},
};
use std::error::Error;
use tracing::{Instrument, error, info, warn};

/// Items scanned per page; the next tick resumes by idempotency.
const SWEEPER_PAGE_LIMIT: i32 = 100;
/// Per-invocation scan budget, so one tick stays inside the Lambda timeout.
const SWEEPER_PAGE_BUDGET: usize = 10;

/// Sweeper trigger, emitted by the EventBridge cron's input transformer.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PurgeExpiredTrashJob {
    #[serde(rename = "type")]
    pub message_type: String,
}

pub const PURGE_EXPIRED_TRASH_TYPE: &str = "purge_expired_trash";

impl PurgeExpiredTrashJob {
    /// `None` when the body is some other message.
    #[must_use]
    pub fn parse(body: &str) -> Option<Self> {
        let job: Self = serde_json::from_str(body).ok()?;
        (job.message_type == PURGE_EXPIRED_TRASH_TYPE).then_some(job)
    }
}

/// Dispatch by message type: our own jobs are JSON, everything else is expected
/// to be an S3 event notification (design §1).
enum QueueMessage {
    Thumbnail(ThumbnailJob),
    /// The trigger carries no payload; the handler derives everything.
    PurgeExpiredTrash,
    S3(S3Event),
}

fn parse_message(body: &str) -> Option<QueueMessage> {
    if let Some(job) = ThumbnailJob::parse(body) {
        return Some(QueueMessage::Thumbnail(job));
    }
    if PurgeExpiredTrashJob::parse(body).is_some() {
        return Some(QueueMessage::PurgeExpiredTrash);
    }
    serde_json::from_str::<S3Event>(body)
        .ok()
        .map(QueueMessage::S3)
}

fn failure(message_id: &str) -> BatchItemFailure {
    let mut failure = BatchItemFailure::default();
    failure.item_identifier = message_id.to_string();
    failure
}

pub async fn handle_sqs_event(
    event: SqsEvent,
    state: &AppState,
) -> Result<SqsBatchResponse, StorageError> {
    info!("Received SQS batch with {} messages", event.records.len());

    let mut failures = Vec::new();

    for record in event.records {
        let message_id = record.message_id.as_deref().unwrap_or("").to_string();

        let span = tracing::info_span!(
            "sqs_message",
            message_id = %message_id,
            correlation_id = %new_correlation_id(),
            principal_id = tracing::field::Empty,
            identity_id = tracing::field::Empty,
            message_type = tracing::field::Empty,
            event_type = tracing::field::Empty,
            key = tracing::field::Empty,
        );
        let _enter = span.enter();

        let Some(body) = record.body.as_deref() else {
            error!(message_id = %message_id, "SQS message has no body");
            failures.push(failure(&message_id));
            continue;
        };

        let Some(message) = parse_message(body) else {
            error!(message_id = %message_id, "Unrecognised message body");
            failures.push(failure(&message_id));
            continue;
        };

        match message {
            QueueMessage::Thumbnail(job) => {
                span.record("message_type", "thumbnail");
                if let Err(e) = handle_thumbnail_job(state, &job).await {
                    error!(message_id = %message_id, error = %e, "Thumbnail job failed");
                    failures.push(failure(&message_id));
                }
            }
            QueueMessage::PurgeExpiredTrash => {
                span.record("message_type", "purge_expired_trash");
                if let Err(e) = handle_purge_expired_trash(state).await {
                    error!(message_id = %message_id, error = %e, "Trash sweep failed");
                    failures.push(failure(&message_id));
                }
            }
            QueueMessage::S3(s3_event) => {
                span.record("message_type", "s3");
                if handle_s3_event(state, &s3_event, &span).await {
                    failures.push(failure(&message_id));
                }
            }
        }
    }

    let mut response = SqsBatchResponse::default();
    response.batch_item_failures = failures;
    Ok(response)
}

async fn handle_thumbnail_job(state: &AppState, job: &ThumbnailJob) -> Result<(), StorageError> {
    let (Some(s3_repo), Some(thumbnail_service), Some(bucket)) = (
        state.s3_repository.as_ref(),
        state.thumbnail_service.as_ref(),
        state.bucket.as_ref(),
    ) else {
        return Err(StorageError::NotInitialized {
            context: "thumbnail job requires S3, bucket, and thumbnail service".to_string(),
        });
    };

    match run_thumbnail_job(
        state.dynamo_db_repository.as_ref(),
        s3_repo.as_ref(),
        thumbnail_service.as_ref(),
        bucket,
        &job.item_id,
    )
    .await?
    {
        crate::service::thumbnail::ThumbnailOutcome::Generated => {
            info!(item = %job.item_id, state = "READY", "Thumbnail generated")
        }
        crate::service::thumbnail::ThumbnailOutcome::Skipped => {
            info!(item = %job.item_id, state = "NONE", "Thumbnail job skipped")
        }
    }
    Ok(())
}

/// Delete trashed items past the retention window (REQ-TR2, ADR-H1).
///
/// There is no persisted cursor: each tick starts a fresh scan and relies on
/// `purge_trashed_item` being idempotent, so a partial run simply continues on
/// the next tick.
async fn handle_purge_expired_trash(state: &AppState) -> Result<(), StorageError> {
    if !state.sweeper_enabled {
        info!("Trash sweeper disabled (SWEEPER_ENABLED unset); skipping");
        return Ok(());
    }

    let (Some(s3_repo), Some(bucket)) = (state.s3_repository.as_ref(), state.bucket.as_ref())
    else {
        return Err(StorageError::NotInitialized {
            context: "trash sweeper requires S3 and bucket".to_string(),
        });
    };

    let cutoff_ms = now_as_unix_millis() - TRASH_RETENTION_MS;
    let (mut purged, mut failed) = (0usize, 0usize);
    let mut cursor: Option<String> = None;

    for _ in 0..SWEEPER_PAGE_BUDGET {
        let (items, next) = state
            .dynamo_db_repository
            .scan_expired_trash(cutoff_ms, SWEEPER_PAGE_LIMIT, cursor)
            .await?;

        for item in items {
            match purge_trashed_item(
                state.dynamo_db_repository.as_ref(),
                s3_repo.as_ref(),
                bucket,
                &item,
            )
            .await
            {
                Ok(true) => purged += 1,
                Ok(false) => {}
                Err(e) => {
                    failed += 1;
                    error!(item = %item.item_id, error = %e, "Failed to purge expired trash");
                }
            }
        }

        let Some(next) = next else { break };
        cursor = Some(next);
    }

    info!(purged, failed, cutoff_ms, "Swept expired trash");
    Ok(())
}

/// Handle one S3 event batch. Returns true when any record failed (→ retry/DLQ).
async fn handle_s3_event(state: &AppState, s3_event: &S3Event, span: &tracing::Span) -> bool {
    let mut failed = false;

    for rec in &s3_event.records {
        let event = rec.event_name.as_deref().unwrap_or_default();
        span.record("event_type", event);

        let Some(key_raw) = rec.s3.object.key.as_deref() else {
            error!("S3 record missing object key");
            failed = true;
            continue;
        };

        let Ok(key) = string::url_decode(key_raw) else {
            error!(key = %key_raw, "Failed to URL-decode S3 object key");
            failed = true;
            continue;
        };
        span.record("key", key.as_str());

        // S3 writes a zero-byte placeholder for "folders"; there are none here.
        if key.ends_with('/') {
            info!(key = %key, "Skipping S3 folder placeholder object");
            continue;
        }

        if event.starts_with("ObjectCreated:") {
            if !handle_object_created(state, &key).await {
                failed = true;
            }
        } else if event.starts_with("ObjectRemoved:") {
            handle_object_removed(state, &key).await;
        } else {
            // Delete markers (versioning) are ObjectRemoved:* as well.
            warn!(event = %event, key = %key, "Ignoring unhandled S3 event");
        }
    }

    failed
}

/// Index one uploaded object. Returns false on failure (batch item retry).
async fn handle_object_created(state: &AppState, key: &str) -> bool {
    let (Some(s3_repo), Some(metadata_service), Some(bucket)) = (
        state.s3_repository.as_ref(),
        state.metadata_service.as_ref(),
        state.bucket.as_ref(),
    ) else {
        error!(key = %key, "SQS handler is missing S3/metadata dependencies");
        return false;
    };

    // Thumbnails are written by this worker; the job sets `thumbnail_state`.
    match parse_object_key(key) {
        Ok(ObjectKey::Thumbnail { .. }) => return true,
        Ok(ObjectKey::Upload { .. }) => {}
        Err(e) => {
            warn!(key = %key, error = %e, "Rejecting object key");
            return false;
        }
    }

    // Trace fields are recorded from the INTENT inside `index_uploaded_object`.
    let index_span = tracing::info_span!(
        "index_item",
        correlation_id = tracing::field::Empty,
        principal_id = tracing::field::Empty,
        identity_id = tracing::field::Empty,
        item_id = tracing::field::Empty,
    );

    match index::index_uploaded_object(
        state.dynamo_db_repository.as_ref(),
        s3_repo.as_ref(),
        metadata_service.as_ref(),
        bucket,
        key,
    )
    .instrument(index_span.clone())
    .await
    {
        Ok(item) => {
            let thumbnail_state = item.thumbnail_state.as_str();
            index_span.in_scope(|| {
                info!(
                    item = %item.item_id,
                    key = %key,
                    thumbnail_state,
                    "Indexed uploaded object"
                );
            });
            enqueue_thumbnail_job(state, &item).await;
            true
        }
        Err(e) => {
            index_span.in_scope(|| {
                error!(
                    key = %key,
                    error = %e,
                    error_source = ?e.source(),
                    "Failed to index uploaded object"
                );
            });
            false
        }
    }
}

/// Idempotent safety net: drop metadata if the object disappears out of band.
async fn handle_object_removed(state: &AppState, key: &str) {
    let Ok(ObjectKey::Upload { item_id, .. }) = parse_object_key(key) else {
        return;
    };

    match state.dynamo_db_repository.delete_item(&item_id).await {
        Ok(()) => info!(item = %item_id, key = %key, "Removed metadata for deleted object"),
        Err(e) => error!(item = %item_id, error = %e, "Failed to remove metadata"),
    }
}

async fn enqueue_thumbnail_job(state: &AppState, item: &crate::service::models::Item) {
    if item.media_type != MediaType::Image {
        return;
    }
    let (Some(queue), Some(queue_url)) = (
        state.queue_repository.as_ref(),
        state.thumbnail_queue_url.as_ref(),
    ) else {
        warn!(item = %item.item_id, "Thumbnail queue not configured; skipping job");
        return;
    };

    let job = ThumbnailJob::new(&item.item_id);
    let body = match serde_json::to_string(&job) {
        Ok(body) => body,
        Err(e) => {
            error!(item = %item.item_id, error = %e, "Failed to serialize thumbnail job");
            return;
        }
    };

    if let Err(e) = queue.send_message(queue_url, &body).await {
        // Indexing succeeded; a missing thumbnail is degraded, not fatal.
        error!(item = %item.item_id, error = %e, "Failed to enqueue thumbnail job");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::mock::{
        MockDynamoDbRepository, MockMetadataService, MockQueueRepository, MockS3Repository,
    };
    use crate::service::models::{Intent, Item};
    use aws_lambda_events::event::sqs::SqsMessage;
    use aws_sdk_s3::operation::head_object::HeadObjectOutput;
    use std::sync::Arc;

    const OWNER: &str = "550e8400-e29b-41d4-a716-446655440000";
    const ITEM: &str = "0190b0a0-0000-7000-8000-000000000000";
    const QUEUE_URL: &str = "https://sqs.local/thumbnails";

    fn key() -> String {
        format!("{OWNER}/{ITEM}")
    }

    fn s3_event(event_name: &str, key: &str) -> SqsEvent {
        let body = format!(
            r#"{{"Records":[{{"eventVersion":"2.0","eventSource":"aws:s3","awsRegion":"us-east-1",
            "eventTime":"1970-01-01T00:00:00.000Z","eventName":"{event_name}",
            "userIdentity":{{"principalId":"EXAMPLE"}},
            "requestParameters":{{"sourceIPAddress":"127.0.0.1"}},
            "responseElements":{{"x-amz-request-id":"EXAMPLE","x-amz-id-2":"EXAMPLE"}},
            "s3":{{"s3SchemaVersion":"1.0","configurationId":"test",
            "bucket":{{"name":"example-bucket","ownerIdentity":{{"principalId":"EXAMPLE"}},
            "arn":"arn:aws:s3:::example-bucket"}},
            "object":{{"key":"{key}","size":1024,"eTag":"0123456789abcdef","sequencer":"0A1B"}}}}}}]}}"#
        );

        let mut message = SqsMessage::default();
        message.message_id = Some("msg-id".into());
        message.body = Some(body);

        let mut event = SqsEvent::default();
        event.records = vec![message];
        event
    }

    fn thumbnail_message(item_id: &str) -> SqsEvent {
        let mut message = SqsMessage::default();
        message.message_id = Some("thumb-msg".into());
        message.body =
            Some(serde_json::to_string(&ThumbnailJob::new(item_id)).expect("thumbnail job body"));

        let mut event = SqsEvent::default();
        event.records = vec![message];
        event
    }

    fn head() -> HeadObjectOutput {
        HeadObjectOutput::builder()
            .content_type("image/jpeg")
            .content_length(2048)
            .build()
    }

    fn intent() -> Intent {
        Intent::new(
            ITEM.into(),
            OWNER.into(),
            format!("ROOT#{OWNER}"),
            "cat.jpg".into(),
            "image/jpeg".into(),
        )
    }

    fn indexed_item() -> Item {
        Item {
            thumbnail_state: crate::service::models::ThumbnailState::Pending,
            ..Item::new_file(
                ITEM.into(),
                format!("ROOT#{OWNER}"),
                "cat.jpg".into(),
                OWNER.into(),
                "image/jpeg".into(),
                2048,
            )
        }
    }

    fn state(
        ddb: MockDynamoDbRepository,
        s3: MockS3Repository,
        queue: MockQueueRepository,
    ) -> AppState {
        AppState::new(Arc::new(ddb))
            .with_storage(Arc::new(s3), "bucket".to_string())
            .with_queue(Arc::new(queue), Some(QUEUE_URL.to_string()))
            .with_sqs(
                Arc::new(MockMetadataService::new()),
                Arc::new(crate::repository::mock::MockThumbnailService::new()),
            )
    }

    #[tokio::test]
    async fn test_object_created_indexes_the_item() {
        let ddb = MockDynamoDbRepository::new()
            .with_get_intent_response(Ok(Some(intent())))
            .with_get_item_response(Ok(None));
        let s3 = MockS3Repository::new()
            .with_head_object_response(Ok(head()))
            .with_fetch_head_bytes_response(Ok(vec![]));
        let queue = MockQueueRepository::new();

        let response = handle_sqs_event(
            s3_event("ObjectCreated:Put", &key()),
            &state(ddb, s3, queue),
        )
        .await
        .unwrap();

        assert!(response.batch_item_failures.is_empty());
    }

    #[tokio::test]
    async fn test_object_created_enqueues_a_thumbnail_job() {
        let ddb = MockDynamoDbRepository::new()
            .with_get_intent_response(Ok(Some(intent())))
            .with_get_item_response(Ok(None));
        let s3 = MockS3Repository::new()
            .with_head_object_response(Ok(head()))
            .with_fetch_head_bytes_response(Ok(vec![]))
            .with_get_object_bytes_response(Ok(vec![]));
        let queue = MockQueueRepository::new();

        handle_sqs_event(
            s3_event("ObjectCreated:Put", &key()),
            &state(ddb, s3, queue.clone()),
        )
        .await
        .unwrap();

        let calls = queue.send_message_calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, QUEUE_URL);
        assert!(calls[0].1.contains(ITEM));
    }

    #[tokio::test]
    async fn test_non_uuid_prefix_fails_the_batch_item() {
        let ddb = MockDynamoDbRepository::new();
        ddb.set_strict_mode(true);
        let queue = MockQueueRepository::new();

        let response = handle_sqs_event(
            s3_event("ObjectCreated:Put", "Sheldon/test/key"),
            &state(ddb, MockS3Repository::new(), queue),
        )
        .await
        .unwrap();

        assert_eq!(response.batch_item_failures.len(), 1);
        assert_eq!(response.batch_item_failures[0].item_identifier, "msg-id");
    }

    #[tokio::test]
    async fn test_missing_intent_fails_the_batch_item() {
        let ddb = MockDynamoDbRepository::new().with_get_intent_response(Ok(None));
        ddb.set_strict_mode(true);
        let queue = MockQueueRepository::new();

        let response = handle_sqs_event(
            s3_event("ObjectCreated:Put", &key()),
            &state(ddb, MockS3Repository::new(), queue),
        )
        .await
        .unwrap();

        assert_eq!(response.batch_item_failures.len(), 1);
    }

    #[tokio::test]
    async fn test_folder_placeholder_is_skipped() {
        let ddb = MockDynamoDbRepository::new();
        ddb.set_strict_mode(true);
        let queue = MockQueueRepository::new();

        let response = handle_sqs_event(
            s3_event("ObjectCreated:Put", &format!("{OWNER}/folder/")),
            &state(ddb, MockS3Repository::new(), queue),
        )
        .await
        .unwrap();

        assert!(response.batch_item_failures.is_empty());
    }

    #[tokio::test]
    async fn test_thumbnail_object_does_not_index_an_item() {
        let ddb = MockDynamoDbRepository::new();
        ddb.set_strict_mode(true);
        let queue = MockQueueRepository::new();

        let response = handle_sqs_event(
            s3_event("ObjectCreated:Put", &format!("{OWNER}/{ITEM}_thumb")),
            &state(ddb, MockS3Repository::new(), queue),
        )
        .await
        .unwrap();

        assert!(response.batch_item_failures.is_empty());
    }

    #[tokio::test]
    async fn test_object_removed_deletes_metadata_idempotently() {
        let ddb = MockDynamoDbRepository::new();
        let queue = MockQueueRepository::new();

        let response = handle_sqs_event(
            s3_event("ObjectRemoved:Delete", &key()),
            &state(ddb.clone(), MockS3Repository::new(), queue),
        )
        .await
        .unwrap();

        assert!(response.batch_item_failures.is_empty());
        assert_eq!(ddb.delete_item_calls(), vec![ITEM]);
    }

    fn sweeper_message() -> SqsEvent {
        let mut message = SqsMessage::default();
        message.message_id = Some("sweep-msg".into());
        message.body = Some(r#"{"type":"purge_expired_trash"}"#.to_string());

        let mut event = SqsEvent::default();
        event.records = vec![message];
        event
    }

    fn trashed_item(id: &str) -> Item {
        Item {
            trash: true,
            trashed_date: Some(1_000),
            ..Item::new_file(
                id.into(),
                format!("ROOT#{OWNER}"),
                "old.jpg".into(),
                OWNER.into(),
                "image/jpeg".into(),
                10,
            )
        }
    }

    #[tokio::test]
    async fn test_sweeper_purges_every_expired_item() {
        let ddb = MockDynamoDbRepository::new()
            .with_scan_expired_trash_response(Ok((
                vec![trashed_item("a"), trashed_item("b")],
                None,
            )))
            .with_delete_item_if_trashed_response(Ok(true))
            .with_delete_item_if_trashed_response(Ok(true));
        let s3 = MockS3Repository::new();

        let state = AppState::new(Arc::new(ddb.clone()))
            .with_storage(Arc::new(s3.clone()), "bucket".to_string())
            .with_sweeper(true);

        let response = handle_sqs_event(sweeper_message(), &state).await.unwrap();

        assert!(response.batch_item_failures.is_empty());
        assert_eq!(ddb.delete_item_if_trashed_calls(), vec!["a", "b"]);
        assert_eq!(s3.delete_object_calls().len(), 2);

        let scan = &ddb.scan_expired_trash_calls()[0];
        let expected_cutoff = now_as_unix_millis() - TRASH_RETENTION_MS;
        assert!(
            (scan.0 - expected_cutoff).abs() < 5_000,
            "cutoff is now - 30 days, got {}",
            scan.0
        );
    }

    #[tokio::test]
    async fn test_sweeper_is_a_no_op_when_disabled() {
        let ddb = MockDynamoDbRepository::new();
        ddb.set_strict_mode(true);
        let s3 = MockS3Repository::new();
        s3.set_strict_mode(true);

        let state = AppState::new(Arc::new(ddb.clone()))
            .with_storage(Arc::new(s3.clone()), "bucket".to_string());

        let response = handle_sqs_event(sweeper_message(), &state).await.unwrap();

        assert!(response.batch_item_failures.is_empty());
        assert!(
            ddb.scan_expired_trash_calls().is_empty(),
            "kill switch off means no scan"
        );
    }

    #[tokio::test]
    async fn test_sweeper_leaves_a_concurrently_restored_item_alone() {
        // AC-23: the conditional delete reports "no longer trashed" — the sweep
        // must not touch that item's bytes and must not count it as purged.
        let ddb = MockDynamoDbRepository::new()
            .with_scan_expired_trash_response(Ok((vec![trashed_item("a")], None)))
            .with_delete_item_if_trashed_response(Ok(false));
        let s3 = MockS3Repository::new();
        s3.set_strict_mode(true);

        let state = AppState::new(Arc::new(ddb.clone()))
            .with_storage(Arc::new(s3.clone()), "bucket".to_string())
            .with_sweeper(true);

        let response = handle_sqs_event(sweeper_message(), &state).await.unwrap();

        assert!(response.batch_item_failures.is_empty());
        assert_eq!(ddb.delete_item_if_trashed_calls(), vec!["a"]);
        assert!(
            s3.delete_object_calls().is_empty(),
            "a restored item keeps its bytes"
        );
    }

    #[tokio::test]
    async fn test_sweeper_continues_after_a_per_item_failure() {
        let ddb = MockDynamoDbRepository::new()
            .with_scan_expired_trash_response(Ok((
                vec![trashed_item("a"), trashed_item("b")],
                None,
            )))
            .with_delete_item_if_trashed_response(Err(StorageError::DynamoDb {
                context: "boom".into(),
                source: None,
            }))
            .with_delete_item_if_trashed_response(Ok(true));
        let s3 = MockS3Repository::new();

        let state = AppState::new(Arc::new(ddb.clone()))
            .with_storage(Arc::new(s3.clone()), "bucket".to_string())
            .with_sweeper(true);

        let response = handle_sqs_event(sweeper_message(), &state).await.unwrap();

        assert!(response.batch_item_failures.is_empty());
        assert_eq!(
            ddb.delete_item_if_trashed_calls(),
            vec!["a", "b"],
            "one bad item must not stop the sweep"
        );
        assert_eq!(
            s3.delete_object_calls().len(),
            1,
            "only 'b' had bytes removed"
        );
    }

    #[test]
    fn test_purge_expired_trash_job_parses_only_its_own_message() {
        for body in [
            r#"{"type":"purge_expired_trash"}"#,
            r#"{"type":"purge_expired_trash","unexpected":"field"}"#,
        ] {
            assert!(PurgeExpiredTrashJob::parse(body).is_some(), "{body}");
        }

        for body in [
            r#"{"type":"thumbnail","item_id":"i1"}"#,
            r#"{"type":"other"}"#,
            r#"{"type":"purge_expired_trash2"}"#,
            "not json",
        ] {
            assert!(PurgeExpiredTrashJob::parse(body).is_none(), "{body}");
        }
    }

    #[tokio::test]
    async fn test_sweeper_reports_a_batch_failure_when_the_scan_fails() {
        let ddb = MockDynamoDbRepository::new().with_scan_expired_trash_response(Err(
            StorageError::DynamoDb {
                context: "scan exploded".into(),
                source: None,
            },
        ));
        let s3 = MockS3Repository::new();
        s3.set_strict_mode(true);

        let state = AppState::new(Arc::new(ddb))
            .with_storage(Arc::new(s3), "bucket".to_string())
            .with_sweeper(true);

        let response = handle_sqs_event(sweeper_message(), &state).await.unwrap();

        assert_eq!(
            response.batch_item_failures.len(),
            1,
            "an unreadable trash index must retry, not silently pass"
        );
    }

    #[tokio::test]
    async fn test_sweeper_requires_storage_dependencies() {
        // No S3/bucket on the state: the sweep cannot delete bytes, so it errors.
        let ddb = MockDynamoDbRepository::new();
        ddb.set_strict_mode(true);

        let state = AppState::new(Arc::new(ddb)).with_sweeper(true);

        let response = handle_sqs_event(sweeper_message(), &state).await.unwrap();

        assert_eq!(response.batch_item_failures.len(), 1);
    }

    #[tokio::test]
    async fn test_sweeper_stops_at_the_page_budget() {
        // Every page claims a next cursor: the budget must stop the loop (an extra
        // scan would hit the unconfigured-read error and fail the batch).
        let mut ddb = MockDynamoDbRepository::new();
        for _ in 0..SWEEPER_PAGE_BUDGET {
            ddb = ddb
                .with_scan_expired_trash_response(Ok((
                    vec![trashed_item("a")],
                    Some("more".into()),
                )))
                .with_delete_item_if_trashed_response(Ok(true));
        }
        let s3 = MockS3Repository::new();

        let state = AppState::new(Arc::new(ddb.clone()))
            .with_storage(Arc::new(s3), "bucket".to_string())
            .with_sweeper(true);

        let response = handle_sqs_event(sweeper_message(), &state).await.unwrap();

        assert!(response.batch_item_failures.is_empty());
        assert_eq!(
            ddb.scan_expired_trash_calls().len(),
            SWEEPER_PAGE_BUDGET,
            "the sweep is bounded so one tick fits the Lambda timeout"
        );
        assert_eq!(
            ddb.delete_item_if_trashed_calls().len(),
            SWEEPER_PAGE_BUDGET
        );
    }

    #[tokio::test]
    async fn test_sweeper_paginates_up_to_the_page_budget() {
        let page = (0..SWEEPER_PAGE_LIMIT)
            .map(|i| trashed_item(&format!("i{i}")))
            .collect::<Vec<_>>();

        let mut ddb = MockDynamoDbRepository::new();
        for page_number in 0..2 {
            ddb = ddb.with_scan_expired_trash_response(Ok((
                page.clone(),
                Some(format!("cursor-{page_number}")),
            )));
        }
        let mut ddb = ddb.with_scan_expired_trash_response(Ok((vec![], None)));
        for _ in 0..(2 * SWEEPER_PAGE_LIMIT) {
            ddb = ddb.with_delete_item_if_trashed_response(Ok(true));
        }
        let s3 = MockS3Repository::new();

        let state = AppState::new(Arc::new(ddb.clone()))
            .with_storage(Arc::new(s3), "bucket".to_string())
            .with_sweeper(true);

        handle_sqs_event(sweeper_message(), &state).await.unwrap();

        let scans = ddb.scan_expired_trash_calls();
        assert_eq!(scans.len(), 3, "cursor advances until the scan is empty");
        assert_eq!(scans[1].2.as_deref(), Some("cursor-0"));
        assert_eq!(scans[2].2.as_deref(), Some("cursor-1"));
    }

    #[tokio::test]
    async fn test_thumbnail_job_without_dependencies_fails_the_batch() {
        // No thumbnail service on the state: the job must retry, not pass silently.
        let ddb = MockDynamoDbRepository::new();
        ddb.set_strict_mode(true);
        let state = AppState::new(Arc::new(ddb))
            .with_storage(Arc::new(MockS3Repository::new()), "bucket".to_string());

        let response = handle_sqs_event(thumbnail_message(ITEM), &state)
            .await
            .unwrap();

        assert_eq!(response.batch_item_failures.len(), 1);
    }

    #[tokio::test]
    async fn test_thumbnail_job_for_a_settled_item_is_not_a_failure() {
        // Already READY: the job is a no-op skip, not a batch failure.
        let ddb = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(Item {
            thumbnail_state: crate::service::models::ThumbnailState::Ready,
            ..indexed_item()
        })));
        ddb.set_strict_mode(true);
        let s3 = MockS3Repository::new();
        s3.set_strict_mode(true);

        let state = AppState::new(Arc::new(ddb))
            .with_storage(Arc::new(s3), "bucket".to_string())
            .with_sqs(
                Arc::new(MockMetadataService::new()),
                Arc::new(crate::repository::mock::MockThumbnailService::new()),
            );

        let response = handle_sqs_event(thumbnail_message(ITEM), &state)
            .await
            .unwrap();

        assert!(response.batch_item_failures.is_empty());
    }

    #[tokio::test]
    async fn test_thumbnail_job_flags_the_item_ready() {
        let ddb = MockDynamoDbRepository::new()
            .with_get_item_response(Ok(Some(indexed_item())))
            .with_set_thumbnail_state_response(Ok(Item {
                thumbnail_state: crate::service::models::ThumbnailState::Ready,
                ..indexed_item()
            }));
        let s3 = MockS3Repository::new().with_get_object_bytes_response(Ok(vec![1, 2, 3]));
        let queue = MockQueueRepository::new();
        let thumbnails = crate::repository::mock::MockThumbnailService::new().with_thumbnail(Some(
            crate::service::thumbnail::Thumbnail {
                bytes: vec![0xFF, 0xD8],
                content_type: "image/jpeg".to_string(),
            },
        ));

        let state = AppState::new(Arc::new(ddb.clone()))
            .with_storage(Arc::new(s3.clone()), "bucket".to_string())
            .with_queue(Arc::new(queue), Some(QUEUE_URL.to_string()))
            .with_sqs(Arc::new(MockMetadataService::new()), Arc::new(thumbnails));

        let response = handle_sqs_event(thumbnail_message(ITEM), &state)
            .await
            .unwrap();

        assert!(response.batch_item_failures.is_empty());
        assert_eq!(s3.get_object_bytes_calls()[0].1, key());
        assert_eq!(s3.put_object_calls()[0].1, format!("{OWNER}/{ITEM}_thumb"));
    }

    #[tokio::test]
    async fn test_unknown_message_body_fails_the_batch_item() {
        let mut message = SqsMessage::default();
        message.message_id = Some("unknown-msg".into());
        message.body = Some("{\"hello\":\"world\"}".to_string());

        let mut event = SqsEvent::default();
        event.records = vec![message];

        let queue = MockQueueRepository::new();
        let response = handle_sqs_event(
            event,
            &state(
                MockDynamoDbRepository::new(),
                MockS3Repository::new(),
                queue,
            ),
        )
        .await
        .unwrap();

        assert_eq!(
            response.batch_item_failures[0].item_identifier,
            "unknown-msg"
        );
    }
}

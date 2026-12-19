use std::fmt;

use crate::config::{METADATA_HEAD_BYTES, PDF_METADATA_MAX_BYTES};
use crate::error::StorageError;
use crate::repository::{DynamoDbRepositoryTrait, S3RepositoryTrait};
use crate::service::metadata::MetadataServiceTrait;
use crate::service::models::THUMBNAIL_SUFFIX;
use crate::service::models::{Item, MediaType, ThumbnailState};
use crate::utils::uuid::is_valid_uuid;

/// Why an S3 event could not be indexed — each maps to a DLQ-visible failure.
#[derive(Debug)]
pub enum IndexError {
    /// Key is not `{owner_uuid}/{item_uuid}`.
    InvalidKey {
        context: String,
    },
    /// No INTENT record (expired, or never created through the API).
    IntentMissing {
        item_id: String,
    },
    /// The INTENT's owner differs from the key prefix (tampered upload).
    OwnerMismatch {
        key_owner: String,
        intent_owner: String,
    },
    /// The INTENT's target folder no longer exists.
    ParentMissing {
        parent_id: String,
    },
    Storage(StorageError),
}

impl fmt::Display for IndexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IndexError::InvalidKey { context } => write!(f, "INVALID_KEY: {context}"),
            IndexError::IntentMissing { item_id } => write!(f, "INTENT_MISSING: {item_id}"),
            IndexError::OwnerMismatch {
                key_owner,
                intent_owner,
            } => write!(
                f,
                "OWNER_MISMATCH: key prefix {key_owner} != intent owner {intent_owner}"
            ),
            IndexError::ParentMissing { parent_id } => {
                write!(f, "PARENT_MISSING: {parent_id}")
            }
            IndexError::Storage(e) => write!(f, "STORAGE_ERROR: {e}"),
        }
    }
}

impl std::error::Error for IndexError {}

impl From<StorageError> for IndexError {
    fn from(error: StorageError) -> Self {
        IndexError::Storage(error)
    }
}

/// Classification of an S3 object key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObjectKey {
    /// The source object written by a client PUT.
    Upload { owner_id: String, item_id: String },
    /// The thumbnail derivative written by the worker itself.
    Thumbnail { owner_id: String, item_id: String },
}

/// Parse `{owner_id}/{item_id}` (optionally with the `_thumb` suffix).
pub fn parse_object_key(key: &str) -> Result<ObjectKey, IndexError> {
    let trimmed = key.trim_start_matches('/');
    let segments: Vec<&str> = trimmed.split('/').collect();

    if segments.len() != 2 {
        return Err(IndexError::InvalidKey {
            context: format!("expected 2 segments, got {}", segments.len()),
        });
    }
    let (owner_id, object) = (segments[0], segments[1]);

    if !is_valid_uuid(owner_id) {
        return Err(IndexError::InvalidKey {
            context: "owner segment is not a UUID".to_string(),
        });
    }

    let (item_id, is_thumbnail) = match object.strip_suffix(THUMBNAIL_SUFFIX) {
        Some(stripped) => (stripped, true),
        None => (object, false),
    };

    if !is_valid_uuid(item_id) {
        return Err(IndexError::InvalidKey {
            context: "item segment is not a UUID".to_string(),
        });
    }

    Ok(if is_thumbnail {
        ObjectKey::Thumbnail {
            owner_id: owner_id.to_string(),
            item_id: item_id.to_string(),
        }
    } else {
        ObjectKey::Upload {
            owner_id: owner_id.to_string(),
            item_id: item_id.to_string(),
        }
    })
}

/// Index one uploaded object: INTENT → ITEM → delete INTENT.
///
/// Idempotent: a replayed SQS event finds the existing ITEM and only cleans up
/// the INTENT. Rejects a key whose prefix does not match the INTENT owner.
pub async fn index_uploaded_object(
    ddb: &(impl DynamoDbRepositoryTrait + ?Sized),
    s3: &(impl S3RepositoryTrait + ?Sized),
    metadata: &(impl MetadataServiceTrait + ?Sized),
    bucket: &str,
    key: &str,
) -> Result<Item, IndexError> {
    let ObjectKey::Upload { owner_id, item_id } = parse_object_key(key)? else {
        return Err(IndexError::InvalidKey {
            context: "thumbnail objects are not indexed as items".to_string(),
        });
    };

    let intent = ddb
        .get_intent(&item_id)
        .await?
        .ok_or_else(|| IndexError::IntentMissing {
            item_id: item_id.clone(),
        })?;

    let span = tracing::Span::current();
    let correlation_id = if intent.correlation_id.is_empty() {
        crate::repository::telemetry::new_correlation_id()
    } else {
        intent.correlation_id.clone()
    };
    span.record("correlation_id", correlation_id.as_str());
    span.record("item_id", item_id.as_str());
    span.record("identity_id", intent.owner_id.as_str());
    if let Some(principal_id) = &intent.principal_id {
        span.record("principal_id", principal_id.as_str());
    }

    if intent.owner_id != owner_id {
        return Err(IndexError::OwnerMismatch {
            key_owner: owner_id,
            intent_owner: intent.owner_id,
        });
    }

    if !intent.parent_id.starts_with("ROOT#") {
        match ddb.get_item(&intent.parent_id).await? {
            Some(parent) if parent.is_folder() => {}
            _ => {
                return Err(IndexError::ParentMissing {
                    parent_id: intent.parent_id,
                });
            }
        }
    }

    // SQS is at-least-once: a duplicate event must not rewrite the ITEM.
    if let Some(existing) = ddb.get_item(&item_id).await? {
        ddb.delete_intent(&item_id).await?;
        return Ok(existing);
    }

    let head = s3.get_object_metadata(bucket, key).await?;

    let mut item = Item::new_file(
        item_id.clone(),
        intent.parent_id.clone(),
        intent.name.clone(),
        owner_id.clone(),
        head.content_type
            .clone()
            .unwrap_or_else(|| intent.content_type.clone()),
        head.content_length.unwrap_or_default(),
    );

    // Upload time, not file mtime: the timeline falls back to this.
    item.created_date = crate::utils::time::now_as_unix_millis();
    item.sort_date = item.created_date;

    // Only images keep their metadata in the head. A PDF's page count/author live
    // in the trailer, and tail-indexed audio tags (ID3v1, some M4A) sit past the
    // head, so both are read whole — bounded by the same cap (REQ-MD1).
    let metadata_read =
        if item.media_type == MediaType::Document || item.media_type == MediaType::Audio {
            PDF_METADATA_MAX_BYTES
        } else {
            METADATA_HEAD_BYTES
        };

    match s3.fetch_head_bytes(bucket, key, metadata_read).await {
        Ok(bytes) => metadata.extract_metadata(&bytes, &mut item).await,
        // Extraction is best-effort: the item is still indexed (REQ-Metadata).
        Err(e) => tracing::info!(
            item = %item.item_id,
            reason = %e,
            "Metadata extraction skipped"
        ),
    }

    // Terminal NONE for non-images keeps clients from waiting on a derivative
    // that will never exist; images start PENDING until the worker decides.
    item.thumbnail_state = if item.media_type == MediaType::Image {
        ThumbnailState::Pending
    } else {
        ThumbnailState::None
    };

    ddb.put_item(&item).await?;
    ddb.delete_intent(&item_id).await?;

    Ok(item)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::mock::{MockDynamoDbRepository, MockMetadataService, MockS3Repository};
    use crate::service::models::Intent;
    use aws_sdk_s3::operation::head_object::HeadObjectOutput;

    const OWNER: &str = "550e8400-e29b-41d4-a716-446655440000";
    const OTHER_OWNER: &str = "6ba7b810-9dad-11d1-80b4-00c04fd430c8";
    const ITEM: &str = "0190b0a0-0000-7000-8000-000000000000";

    fn key() -> String {
        format!("{OWNER}/{ITEM}")
    }

    fn intent(parent: &str) -> Intent {
        Intent::new(
            ITEM.into(),
            OWNER.into(),
            parent.into(),
            "cat.jpg".into(),
            "image/jpeg".into(),
        )
    }

    fn head() -> HeadObjectOutput {
        HeadObjectOutput::builder()
            .content_type("image/jpeg")
            .content_length(1024)
            .build()
    }

    #[test]
    fn test_parse_object_key_accepts_upload_keys() {
        assert_eq!(
            parse_object_key(&key()).unwrap(),
            ObjectKey::Upload {
                owner_id: OWNER.into(),
                item_id: ITEM.into()
            }
        );
    }

    #[test]
    fn test_parse_object_key_detects_thumbnail_derivative() {
        assert_eq!(
            parse_object_key(&format!("{OWNER}/{ITEM}_thumb")).unwrap(),
            ObjectKey::Thumbnail {
                owner_id: OWNER.into(),
                item_id: ITEM.into()
            }
        );
    }

    #[test]
    fn test_parse_object_key_rejects_legacy_and_malformed_keys() {
        for key in [
            "Sheldon/test/key".to_string(),
            format!("{OWNER}/{ITEM}/extra"),
            format!("{OWNER}/not-a-uuid"),
            format!("not-a-uuid/{ITEM}"),
            "no-separator".to_string(),
            format!("{OWNER}/{ITEM}_thumb.jpg"),
        ] {
            assert!(
                matches!(parse_object_key(&key), Err(IndexError::InvalidKey { .. })),
                "{key}"
            );
        }
    }

    #[tokio::test]
    async fn test_index_writes_one_item_and_consumes_intent() {
        let ddb = MockDynamoDbRepository::new()
            .with_get_intent_response(Ok(Some(intent(&format!("ROOT#{OWNER}")))))
            .with_get_item_response(Ok(None));
        let s3 = MockS3Repository::new()
            .with_head_object_response(Ok(head()))
            .with_fetch_head_bytes_response(Ok(vec![]));
        let metadata = MockMetadataService::new();

        let item = index_uploaded_object(&ddb, &s3, &metadata, "bucket", &key())
            .await
            .unwrap();

        assert_eq!(item.item_id, ITEM);
        assert_eq!(item.owner_id, OWNER);
        assert_eq!(item.name, "cat.jpg");
        assert_eq!(item.size_bytes, 1024);
        assert_eq!(item.content_type, "image/jpeg");
        assert_eq!(ddb.put_item_calls().len(), 1, "exactly one ITEM write");
        assert_eq!(ddb.delete_intent_calls(), vec![ITEM]);
        assert_eq!(
            s3.fetch_head_bytes_calls()[0].2,
            METADATA_HEAD_BYTES,
            "head-only read for metadata"
        );
    }

    #[tokio::test]
    async fn test_index_marks_images_pending_and_non_images_none() {
        let image = index_uploaded_object(
            &MockDynamoDbRepository::new()
                .with_get_intent_response(Ok(Some(intent(&format!("ROOT#{OWNER}")))))
                .with_get_item_response(Ok(None)),
            &MockS3Repository::new()
                .with_head_object_response(Ok(head()))
                .with_fetch_head_bytes_response(Ok(vec![])),
            &MockMetadataService::new(),
            "bucket",
            &key(),
        )
        .await
        .unwrap();
        assert_eq!(image.thumbnail_state, ThumbnailState::Pending);

        let document = index_uploaded_object(
            &MockDynamoDbRepository::new()
                .with_get_intent_response(Ok(Some(Intent::new(
                    ITEM.into(),
                    OWNER.into(),
                    format!("ROOT#{OWNER}"),
                    "doc.pdf".into(),
                    "application/pdf".into(),
                ))))
                .with_get_item_response(Ok(None)),
            &MockS3Repository::new()
                .with_head_object_response(Ok(HeadObjectOutput::builder()
                    .content_type("application/pdf")
                    .content_length(2048)
                    .build()))
                .with_fetch_head_bytes_response(Ok(vec![])),
            &MockMetadataService::new(),
            "bucket",
            &key(),
        )
        .await
        .unwrap();
        assert_eq!(document.thumbnail_state, ThumbnailState::None);
    }

    #[tokio::test]
    async fn test_index_reads_whole_pdf_not_just_head() {
        let ddb = MockDynamoDbRepository::new()
            .with_get_intent_response(Ok(Some(intent(&format!("ROOT#{OWNER}")))))
            .with_get_item_response(Ok(None));
        let s3 = MockS3Repository::new()
            .with_head_object_response(Ok(HeadObjectOutput::builder()
                .content_type("application/pdf")
                .content_length(2 * 1024 * 1024)
                .build()))
            .with_fetch_head_bytes_response(Ok(vec![]));

        index_uploaded_object(&ddb, &s3, &MockMetadataService::new(), "bucket", &key())
            .await
            .unwrap();

        assert_eq!(
            s3.fetch_head_bytes_calls()[0].2,
            PDF_METADATA_MAX_BYTES,
            "PDFs are read whole so the trailer/xref is reachable"
        );
    }

    #[tokio::test]
    async fn test_index_reads_audio_whole_object_for_tail_indexed_tags() {
        let ddb = MockDynamoDbRepository::new()
            .with_get_intent_response(Ok(Some(Intent::new(
                ITEM.into(),
                OWNER.into(),
                format!("ROOT#{OWNER}"),
                "song.mp3".into(),
                "audio/mpeg".into(),
            ))))
            .with_get_item_response(Ok(None));
        let s3 = MockS3Repository::new()
            .with_head_object_response(Ok(HeadObjectOutput::builder()
                .content_type("audio/mpeg")
                .content_length(3 * 1024 * 1024)
                .build()))
            .with_fetch_head_bytes_response(Ok(vec![]));

        index_uploaded_object(&ddb, &s3, &MockMetadataService::new(), "bucket", &key())
            .await
            .unwrap();

        assert_eq!(
            s3.fetch_head_bytes_calls()[0].2,
            PDF_METADATA_MAX_BYTES,
            "ID3v1/MP4 atoms can live past the head, so audio is read whole"
        );
    }

    #[tokio::test]
    async fn test_index_uses_intent_parent_and_name_not_the_key() {
        let ddb = MockDynamoDbRepository::new()
            .with_get_intent_response(Ok(Some(intent("f9"))))
            .with_get_item_response(Ok(Some(Item::new_folder(
                "f9".into(),
                format!("ROOT#{OWNER}"),
                "shared".into(),
                OTHER_OWNER.into(),
            ))))
            .with_get_item_response(Ok(None));
        let s3 = MockS3Repository::new()
            .with_head_object_response(Ok(head()))
            .with_fetch_head_bytes_response(Ok(vec![]));

        let item = index_uploaded_object(&ddb, &s3, &MockMetadataService::new(), "bucket", &key())
            .await
            .unwrap();

        // Uploader-owns: the creator owns it even inside someone else's folder.
        assert_eq!(item.owner_id, OWNER);
        assert_eq!(item.parent_id, "f9");
    }

    #[tokio::test]
    async fn test_index_missing_intent_is_rejected_before_any_write() {
        let ddb = MockDynamoDbRepository::new().with_get_intent_response(Ok(None));
        ddb.set_strict_mode(true);
        let s3 = MockS3Repository::new();

        let error = index_uploaded_object(&ddb, &s3, &MockMetadataService::new(), "bucket", &key())
            .await
            .unwrap_err();

        assert!(matches!(error, IndexError::IntentMissing { .. }));
        assert!(error.to_string().starts_with("INTENT_MISSING"));
    }

    #[tokio::test]
    async fn test_index_owner_mismatch_is_rejected() {
        let mut mismatched = intent(&format!("ROOT#{OWNER}"));
        mismatched.owner_id = OTHER_OWNER.into();

        let ddb = MockDynamoDbRepository::new().with_get_intent_response(Ok(Some(mismatched)));
        ddb.set_strict_mode(true);
        let s3 = MockS3Repository::new();

        let error = index_uploaded_object(&ddb, &s3, &MockMetadataService::new(), "bucket", &key())
            .await
            .unwrap_err();

        assert!(matches!(error, IndexError::OwnerMismatch { .. }));
    }

    #[tokio::test]
    async fn test_index_missing_parent_is_rejected() {
        let ddb = MockDynamoDbRepository::new()
            .with_get_intent_response(Ok(Some(intent("f9"))))
            .with_get_item_response(Ok(None));
        ddb.set_strict_mode(true);

        let error = index_uploaded_object(
            &ddb,
            &MockS3Repository::new(),
            &MockMetadataService::new(),
            "bucket",
            &key(),
        )
        .await
        .unwrap_err();

        assert!(matches!(error, IndexError::ParentMissing { .. }));
    }

    #[tokio::test]
    async fn test_duplicate_event_skips_the_write() {
        let existing = Item::new_file(
            ITEM.into(),
            format!("ROOT#{OWNER}"),
            "cat.jpg".into(),
            OWNER.into(),
            "image/jpeg".into(),
            1024,
        );

        let ddb = MockDynamoDbRepository::new()
            .with_get_intent_response(Ok(Some(intent(&format!("ROOT#{OWNER}")))))
            .with_get_item_response(Ok(Some(existing.clone())));
        let s3 = MockS3Repository::new();

        let item = index_uploaded_object(&ddb, &s3, &MockMetadataService::new(), "bucket", &key())
            .await
            .unwrap();

        assert_eq!(item, existing);
        assert!(
            ddb.put_item_calls().is_empty(),
            "duplicate must not rewrite"
        );
        assert_eq!(ddb.delete_intent_calls(), vec![ITEM]);
        assert!(s3.head_object_calls().is_empty(), "no S3 read on replay");
    }

    #[tokio::test]
    async fn test_metadata_read_failure_still_indexes_the_item() {
        let ddb = MockDynamoDbRepository::new()
            .with_get_intent_response(Ok(Some(intent(&format!("ROOT#{OWNER}")))))
            .with_get_item_response(Ok(None));
        let s3 = MockS3Repository::new()
            .with_head_object_response(Ok(head()))
            .with_fetch_head_bytes_response(Err(StorageError::S3 {
                context: "range read failed".into(),
                source: anyhow::anyhow!("io"),
            }));

        let item = index_uploaded_object(&ddb, &s3, &MockMetadataService::new(), "bucket", &key())
            .await
            .unwrap();

        assert_eq!(item.item_id, ITEM);
        assert_eq!(ddb.put_item_calls().len(), 1);
    }
}

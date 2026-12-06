use async_trait::async_trait;
use std::io::Cursor;

/// Thumbnail source ceiling: larger images are skipped rather than resized
/// inside a Lambda invocation (US8 edge case).
pub const MAX_THUMBNAIL_SOURCE_BYTES: i64 = 50 * 1024 * 1024;
/// Longest edge of the generated thumbnail.
pub const THUMBNAIL_MAX_EDGE: u32 = 512;
/// JPEG encoder quality for thumbnails.
const THUMBNAIL_JPEG_QUALITY: u8 = 80;
/// Wall-clock ceiling for one thumbnail job; slower sources are skipped rather
/// than risking the Lambda timeout (US8 edge case).
const THUMBNAIL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thumbnail {
    pub bytes: Vec<u8>,
    pub content_type: String,
}

#[async_trait]
pub trait ThumbnailServiceTrait: Send + Sync {
    /// Render a thumbnail from source bytes. `None` when the bytes are not a
    /// decodable image — the caller leaves `thumbnail_ready` false.
    async fn generate(&self, source: Vec<u8>) -> Option<Thumbnail>;
}

pub struct ThumbnailService;

impl ThumbnailService {
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

impl Default for ThumbnailService {
    fn default() -> Self {
        Self::new()
    }
}

/// Resize to fit `THUMBNAIL_MAX_EDGE` and re-encode as JPEG. Blocking work —
/// callers run it inside `spawn_blocking`.
#[must_use]
pub fn render_thumbnail(source: &[u8]) -> Option<Thumbnail> {
    let image = image::load_from_memory(source).ok()?;
    let thumbnail = if image.width() > THUMBNAIL_MAX_EDGE || image.height() > THUMBNAIL_MAX_EDGE {
        image.thumbnail(THUMBNAIL_MAX_EDGE, THUMBNAIL_MAX_EDGE)
    } else {
        image
    };

    let mut bytes = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(
        Cursor::new(&mut bytes),
        THUMBNAIL_JPEG_QUALITY,
    );
    if encoder.encode_image(&thumbnail).is_err() {
        return None;
    }

    Some(Thumbnail {
        bytes,
        content_type: "image/jpeg".to_string(),
    })
}

#[async_trait]
impl ThumbnailServiceTrait for ThumbnailService {
    async fn generate(&self, source: Vec<u8>) -> Option<Thumbnail> {
        // Decoding is CPU-bound: keep it off the async runtime's core threads.
        tokio::task::spawn_blocking(move || render_thumbnail(&source))
            .await
            .ok()
            .flatten()
    }
}

/// Outcome of a thumbnail job, so the worker can log/skip precisely.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThumbnailOutcome {
    Generated,
    /// Not an image, too large, or already generated.
    Skipped,
}

/// Generate and store the thumbnail for one item, then flag `thumbnail_ready`.
/// Never fails on undecodable input: `thumbnail_ready` simply stays false.
pub async fn run_thumbnail_job(
    ddb: &(impl crate::repository::DynamoDbRepositoryTrait + ?Sized),
    s3: &(impl crate::repository::S3RepositoryTrait + ?Sized),
    thumbnails: &(impl ThumbnailServiceTrait + ?Sized),
    bucket: &str,
    item_id: &str,
) -> Result<ThumbnailOutcome, crate::error::StorageError> {
    use crate::service::models::MediaType;

    let Some(item) = ddb.get_item(item_id).await? else {
        tracing::warn!(item = %item_id, "Thumbnail job for a vanished item");
        return Ok(ThumbnailOutcome::Skipped);
    };

    if item.media_type != MediaType::Image || item.thumbnail_ready {
        return Ok(ThumbnailOutcome::Skipped);
    }
    if item.size_bytes > MAX_THUMBNAIL_SOURCE_BYTES {
        tracing::info!(
            item = %item_id,
            size_bytes = item.size_bytes,
            "Skipping thumbnail: source exceeds the size ceiling"
        );
        return Ok(ThumbnailOutcome::Skipped);
    }

    let source = s3.get_object_bytes(bucket, &item.s3_key()).await?;
    let Some(thumbnail) = tokio::time::timeout(THUMBNAIL_TIMEOUT, thumbnails.generate(source))
        .await
        .ok()
        .flatten()
    else {
        tracing::warn!(item = %item_id, "Thumbnail rendering failed or timed out");
        return Ok(ThumbnailOutcome::Skipped);
    };

    s3.put_object(
        bucket,
        &item.thumbnail_key(),
        thumbnail.bytes,
        &thumbnail.content_type,
    )
    .await?;

    ddb.set_thumbnail_ready(&item).await?;

    Ok(ThumbnailOutcome::Generated)
}

/// Message on the `thumbnails` queue. The `type` tag lets the worker dispatch
/// thumbnail jobs and S3 events from the same binary (design §1).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ThumbnailJob {
    #[serde(rename = "type")]
    pub message_type: String,
    pub item_id: String,
}

pub const THUMBNAIL_MESSAGE_TYPE: &str = "thumbnail";

impl ThumbnailJob {
    #[must_use]
    pub fn new(item_id: &str) -> Self {
        Self {
            message_type: THUMBNAIL_MESSAGE_TYPE.to_string(),
            item_id: item_id.to_string(),
        }
    }

    /// `None` when the body is not a thumbnail job (so the caller can try S3).
    #[must_use]
    pub fn parse(body: &str) -> Option<Self> {
        let job: Self = serde_json::from_str(body).ok()?;
        (job.message_type == THUMBNAIL_MESSAGE_TYPE).then_some(job)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png_bytes(width: u32, height: u32) -> Vec<u8> {
        let image = image::RgbImage::from_fn(width, height, |x, y| {
            image::Rgb([
                u8::try_from(x % 256).unwrap_or_default(),
                u8::try_from(y % 256).unwrap_or_default(),
                128,
            ])
        });
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgb8(image)
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        bytes
    }

    #[test]
    fn test_thumbnail_key_derives_from_item_key() {
        let item = Item::new_file(
            "i1".into(),
            "f1".into(),
            "cat.png".into(),
            "owner".into(),
            "image/png".into(),
            1,
        );
        assert_eq!(item.thumbnail_key(), "owner/i1_thumb");
    }

    #[test]
    fn test_render_thumbnail_downscales_and_encodes_jpeg() {
        let thumbnail = render_thumbnail(&png_bytes(1200, 800)).expect("thumbnail");

        assert_eq!(thumbnail.content_type, "image/jpeg");
        assert_eq!(&thumbnail.bytes[..2], &[0xFF, 0xD8], "JPEG SOI marker");

        let dimensions = imagesize::blob_size(&thumbnail.bytes).unwrap();
        assert!(dimensions.width <= THUMBNAIL_MAX_EDGE as usize);
        assert!(dimensions.height <= THUMBNAIL_MAX_EDGE as usize);
    }

    #[test]
    fn test_render_thumbnail_keeps_small_images_small() {
        let thumbnail = render_thumbnail(&png_bytes(64, 64)).expect("thumbnail");
        let dimensions = imagesize::blob_size(&thumbnail.bytes).unwrap();
        assert_eq!((dimensions.width, dimensions.height), (64, 64));
    }

    #[test]
    fn test_render_thumbnail_returns_none_for_corrupt_input() {
        assert!(render_thumbnail(b"not an image").is_none());
    }

    #[test]
    fn test_render_thumbnail_returns_none_for_non_image_bytes() {
        assert!(render_thumbnail(b"%PDF-1.4\n").is_none());
    }

    #[test]
    fn test_thumbnail_job_roundtrip_and_type_tag() {
        let job = ThumbnailJob::new("item-1");
        let body = serde_json::to_string(&job).unwrap();

        assert!(body.contains("\"type\":\"thumbnail\""));
        assert_eq!(ThumbnailJob::parse(&body), Some(job));
    }

    #[test]
    fn test_thumbnail_job_parse_rejects_other_messages() {
        assert_eq!(ThumbnailJob::parse("{\"Records\":[]}"), None);
        assert_eq!(
            ThumbnailJob::parse("{\"type\":\"other\",\"item_id\":\"i\"}"),
            None
        );
        assert_eq!(ThumbnailJob::parse("not json"), None);
    }

    // ---- run_thumbnail_job ----

    use crate::repository::mock::{MockDynamoDbRepository, MockS3Repository};
    use crate::service::models::{Item, MediaType};

    const OWNER: &str = "550e8400-e29b-41d4-a716-446655440000";

    fn image_item() -> Item {
        let mut item = Item::new_file(
            "i1".into(),
            "f1".into(),
            "cat.png".into(),
            OWNER.into(),
            "image/png".into(),
            1024,
        );
        item.media_type = MediaType::Image;
        item
    }

    struct FixedThumbnails(Option<Thumbnail>);

    #[async_trait]
    impl ThumbnailServiceTrait for FixedThumbnails {
        async fn generate(&self, _source: Vec<u8>) -> Option<Thumbnail> {
            self.0.clone()
        }
    }

    #[tokio::test]
    async fn test_job_generates_stores_and_flags_ready() {
        let ddb = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(image_item())));
        let s3 = MockS3Repository::new().with_get_object_bytes_response(Ok(vec![1, 2, 3]));
        let thumbnails = FixedThumbnails(Some(Thumbnail {
            bytes: vec![0xFF, 0xD8],
            content_type: "image/jpeg".to_string(),
        }));

        let outcome = run_thumbnail_job(&ddb, &s3, &thumbnails, "bucket", "i1")
            .await
            .unwrap();

        assert_eq!(outcome, ThumbnailOutcome::Generated);
        let put = &s3.put_object_calls()[0];
        assert_eq!(put.1, format!("{OWNER}/i1_thumb"));
        assert_eq!(put.3, "image/jpeg");
        assert!(ddb.put_item_calls().is_empty(), "flag uses UpdateItem");
    }

    #[tokio::test]
    async fn test_job_skips_non_images_and_unsized_sources() {
        let mut audio = image_item();
        audio.media_type = MediaType::Audio;
        let mut huge = image_item();
        huge.size_bytes = MAX_THUMBNAIL_SOURCE_BYTES + 1;
        let mut already = image_item();
        already.thumbnail_ready = true;

        for item in [audio, huge, already] {
            let ddb = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(item)));
            ddb.set_strict_mode(true);
            let s3 = MockS3Repository::new();
            s3.set_strict_mode(true);

            let outcome = run_thumbnail_job(&ddb, &s3, &FixedThumbnails(None), "bucket", "i1")
                .await
                .unwrap();

            assert_eq!(outcome, ThumbnailOutcome::Skipped);
        }
    }

    #[tokio::test]
    async fn test_job_leaves_flag_false_when_rendering_fails() {
        let ddb = MockDynamoDbRepository::new().with_get_item_response(Ok(Some(image_item())));
        let s3 = MockS3Repository::new().with_get_object_bytes_response(Ok(vec![0, 1]));

        let outcome = run_thumbnail_job(&ddb, &s3, &FixedThumbnails(None), "bucket", "i1")
            .await
            .unwrap();

        assert_eq!(outcome, ThumbnailOutcome::Skipped);
        assert!(s3.put_object_calls().is_empty());
        assert!(ddb.put_item_calls().is_empty());
    }

    #[tokio::test]
    async fn test_job_for_missing_item_is_skipped() {
        let ddb = MockDynamoDbRepository::new().with_get_item_response(Ok(None));
        ddb.set_strict_mode(true);
        let s3 = MockS3Repository::new();
        s3.set_strict_mode(true);

        let outcome = run_thumbnail_job(&ddb, &s3, &FixedThumbnails(None), "bucket", "gone")
            .await
            .unwrap();

        assert_eq!(outcome, ThumbnailOutcome::Skipped);
    }
}

use async_trait::async_trait;
use std::time::Duration;

use crate::service::models::ThumbnailState;

/// Thumbnail source ceiling: larger images are skipped rather than resized
/// inside a Lambda invocation (US8 edge case).
pub const MAX_THUMBNAIL_SOURCE_BYTES: i64 = 50 * 1024 * 1024;
/// Longest edge of the generated thumbnail.
pub const THUMBNAIL_MAX_EDGE: u32 = 512;
/// Lossy WebP quality for opaque thumbnails (lossy is 25–34% smaller than JPEG).
const THUMBNAIL_WEBP_QUALITY: f32 = 80.0;
/// Wall-clock ceiling for one thumbnail job; slower sources are skipped rather
/// than risking the Lambda timeout (US8 edge case).
const THUMBNAIL_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thumbnail {
    pub bytes: Vec<u8>,
    pub content_type: String,
}

#[async_trait]
pub trait ThumbnailServiceTrait: Send + Sync {
    /// Render a thumbnail from source bytes. `None` when the bytes are not a
    /// decodable image, so the caller can record a terminal `NONE`.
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

/// Downscale to `THUMBNAIL_MAX_EDGE`, then encode lossy (opaque) or lossless
/// (alpha). Blocking — callers wrap it in `spawn_blocking`.
#[must_use]
pub fn render_thumbnail(source: &[u8]) -> Option<Thumbnail> {
    let image = image::load_from_memory(source).ok()?;
    let resized = if image.width() > THUMBNAIL_MAX_EDGE || image.height() > THUMBNAIL_MAX_EDGE {
        image.thumbnail(THUMBNAIL_MAX_EDGE, THUMBNAIL_MAX_EDGE)
    } else {
        image
    };

    // libwebp imports only RGB/RGBA buffers. Most decoders already hand us one,
    // so only the luma variants pay for a colour-space conversion.
    let thumbnail = match resized {
        img @ (image::DynamicImage::ImageRgb8(_) | image::DynamicImage::ImageRgba8(_)) => img,
        img if img.color().has_alpha() => image::DynamicImage::ImageRgba8(img.to_rgba8()),
        img => image::DynamicImage::ImageRgb8(img.to_rgb8()),
    };

    let encoder = webp::Encoder::from_image(&thumbnail).ok()?;
    let bytes = if thumbnail.color().has_alpha() {
        encoder.encode_lossless()
    } else {
        encoder.encode(THUMBNAIL_WEBP_QUALITY)
    };

    Some(Thumbnail {
        bytes: bytes.to_vec(),
        content_type: "image/webp".to_string(),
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
    /// Derivative stored and `thumbnail_state` set `READY`.
    Generated,
    /// Not an image, already settled, or a deterministic skip (state `NONE`).
    Skipped,
}

/// Record the terminal `NONE` state so clients stop waiting for a derivative,
/// then report the skip. The caller logs the reason (NFR-9).
async fn skip_permanently(
    ddb: &(impl crate::repository::DynamoDbRepositoryTrait + ?Sized),
    item: &crate::service::models::Item,
) -> Result<ThumbnailOutcome, crate::error::StorageError> {
    ddb.set_thumbnail_state(item, ThumbnailState::None).await?;
    Ok(ThumbnailOutcome::Skipped)
}

/// Generate and store one item's thumbnail. Every deterministic skip writes the
/// terminal `NONE` state, so clients stop waiting for a derivative.
pub async fn run_thumbnail_job(
    ddb: &(impl crate::repository::DynamoDbRepositoryTrait + ?Sized),
    s3: &(impl crate::repository::S3RepositoryTrait + ?Sized),
    thumbnails: &(impl ThumbnailServiceTrait + ?Sized),
    bucket: &str,
    item_id: &str,
) -> Result<ThumbnailOutcome, crate::error::StorageError> {
    use crate::service::models::{MediaMetadata, MediaType};

    let Some(item) = ddb.get_item(item_id).await? else {
        tracing::warn!(item = %item_id, "Thumbnail job for a vanished item");
        return Ok(ThumbnailOutcome::Skipped);
    };

    if item.media_type != MediaType::Image || item.thumbnail_state != ThumbnailState::Pending {
        return Ok(ThumbnailOutcome::Skipped);
    }

    if item.size_bytes > MAX_THUMBNAIL_SOURCE_BYTES {
        tracing::info!(
            item = %item_id,
            state = "NONE",
            size_bytes = item.size_bytes,
            reason = "source exceeds the size ceiling",
            "Thumbnail skipped"
        );
        return skip_permanently(ddb, &item).await;
    }

    // Dimension gate: a source that already fits needs no derivative, and the
    // dimensions come from metadata, so no S3 read is required.
    let fits = matches!(
        &item.media_metadata,
        Some(MediaMetadata::Image(image))
            if image.width <= THUMBNAIL_MAX_EDGE && image.height <= THUMBNAIL_MAX_EDGE
    );
    if fits {
        tracing::info!(
            item = %item_id,
            state = "NONE",
            reason = "source fits within the thumbnail edge",
            "Thumbnail skipped"
        );
        return skip_permanently(ddb, &item).await;
    }

    let source = s3.get_object_bytes(bucket, &item.s3_key()).await?;
    let source_len = source.len();
    let Some(thumbnail) = tokio::time::timeout(THUMBNAIL_TIMEOUT, thumbnails.generate(source))
        .await
        .ok()
        .flatten()
    else {
        tracing::info!(
            item = %item_id,
            state = "NONE",
            reason = "rendering failed or timed out",
            "Thumbnail skipped"
        );
        return skip_permanently(ddb, &item).await;
    };

    // Byte gate: a derivative that does not shrink the source is pure waste.
    if thumbnail.bytes.len() >= source_len {
        tracing::info!(
            item = %item_id,
            state = "NONE",
            derivative_bytes = thumbnail.bytes.len(),
            source_bytes = source_len,
            reason = "derivative is not smaller than the source",
            "Thumbnail skipped"
        );
        return skip_permanently(ddb, &item).await;
    }

    s3.put_object(
        bucket,
        &item.thumbnail_key(),
        thumbnail.bytes,
        &thumbnail.content_type,
    )
    .await?;

    ddb.set_thumbnail_state(&item, ThumbnailState::Ready)
        .await?;

    tracing::info!(item = %item_id, state = "READY", "Thumbnail ready");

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
    use std::io::Cursor;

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

    fn rgba_png_bytes(width: u32, height: u32, alpha: u8) -> Vec<u8> {
        let image = image::RgbaImage::from_fn(width, height, |x, y| {
            image::Rgba([
                u8::try_from(x % 256).unwrap_or_default(),
                u8::try_from(y % 256).unwrap_or_default(),
                64,
                alpha,
            ])
        });
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        bytes
    }

    /// FourCC of the first payload chunk: `VP8 ` (lossy) or `VP8L` (lossless).
    fn webp_chunk(bytes: &[u8]) -> String {
        String::from_utf8(bytes[12..16].to_vec()).unwrap()
    }

    #[test]
    fn test_render_thumbnail_downscales_and_encodes_lossy_webp() {
        let thumbnail = render_thumbnail(&png_bytes(1200, 800)).expect("thumbnail");

        assert_eq!(thumbnail.content_type, "image/webp");
        assert_eq!(&thumbnail.bytes[..4], b"RIFF", "RIFF container");
        assert_eq!(&thumbnail.bytes[8..12], b"WEBP", "WebP payload");
        assert_eq!(
            webp_chunk(&thumbnail.bytes),
            "VP8 ",
            "opaque sources are lossy"
        );

        let dimensions = imagesize::blob_size(&thumbnail.bytes).unwrap();
        assert!(dimensions.width <= THUMBNAIL_MAX_EDGE as usize);
        assert!(dimensions.height <= THUMBNAIL_MAX_EDGE as usize);
    }

    #[test]
    fn test_render_thumbnail_keeps_alpha_via_lossless_webp() {
        let thumbnail = render_thumbnail(&rgba_png_bytes(64, 64, 0)).expect("thumbnail");

        assert_eq!(thumbnail.content_type, "image/webp");
        assert_eq!(
            webp_chunk(&thumbnail.bytes),
            "VP8L",
            "alpha-bearing sources are lossless"
        );

        let decoded = image::load_from_memory(&thumbnail.bytes).expect("decode webp");
        assert!(decoded.color().has_alpha(), "alpha channel survives");
        assert_eq!(
            decoded.to_rgba8().get_pixel(10, 10)[3],
            0,
            "transparent pixel stays transparent"
        );
    }

    fn luma_png_bytes(width: u32, height: u32) -> Vec<u8> {
        let image = image::GrayImage::from_fn(width, height, |x, y| {
            image::Luma([u8::try_from((x + y) % 256).unwrap_or_default()])
        });
        let mut bytes = Vec::new();
        image::DynamicImage::ImageLuma8(image)
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        bytes
    }

    #[test]
    fn test_render_thumbnail_converts_grayscale_sources() {
        // libwebp imports only RGB/RGBA, so luma sources take the conversion branch.
        let thumbnail = render_thumbnail(&luma_png_bytes(1200, 800)).expect("thumbnail");

        assert_eq!(thumbnail.content_type, "image/webp");
        let dimensions = imagesize::blob_size(&thumbnail.bytes).unwrap();
        assert!(dimensions.width <= THUMBNAIL_MAX_EDGE as usize);

        let decoded = image::load_from_memory(&thumbnail.bytes).expect("decode webp");
        assert!(!decoded.color().has_alpha(), "no alpha was invented");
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
    use crate::service::models::{Item, MediaType, ThumbnailState};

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
        item.thumbnail_state = ThumbnailState::Pending;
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
    async fn test_service_generate_renders_off_the_async_runtime() {
        let service = <ThumbnailService as Default>::default();

        let thumbnail = service
            .generate(png_bytes(900, 600))
            .await
            .expect("thumbnail");
        assert_eq!(thumbnail.content_type, "image/webp");
        assert_eq!(&thumbnail.bytes[8..12], b"WEBP");

        assert!(
            service.generate(b"not an image".to_vec()).await.is_none(),
            "undecodable bytes are not an error, just no thumbnail"
        );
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
    async fn test_job_skips_non_images_and_already_settled_items_without_writing() {
        let mut audio = image_item();
        audio.media_type = MediaType::Audio;
        let mut already = image_item();
        already.thumbnail_state = ThumbnailState::Ready;
        let mut done = image_item();
        done.thumbnail_state = ThumbnailState::None;

        for item in [audio, already, done] {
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

    fn image_item_with_dimensions(width: u32, height: u32) -> Item {
        let mut item = image_item();
        item.media_metadata = Some(crate::service::models::MediaMetadata::Image(
            crate::service::models::ImageMetadata {
                width,
                height,
                exif: None,
                gps: None,
            },
        ));
        item
    }

    fn fixed_thumbnail(size: usize) -> FixedThumbnails {
        FixedThumbnails(Some(Thumbnail {
            bytes: vec![0u8; size],
            content_type: "image/webp".to_string(),
        }))
    }

    #[tokio::test]
    async fn test_job_marks_none_when_rendering_fails() {
        let ddb = MockDynamoDbRepository::new()
            .with_get_item_response(Ok(Some(image_item())))
            .with_set_thumbnail_state_response(Ok(image_item()));
        let s3 = MockS3Repository::new().with_get_object_bytes_response(Ok(vec![0, 1]));

        let outcome = run_thumbnail_job(&ddb, &s3, &FixedThumbnails(None), "bucket", "i1")
            .await
            .unwrap();

        assert_eq!(outcome, ThumbnailOutcome::Skipped);
        assert!(s3.put_object_calls().is_empty());
        assert_eq!(
            ddb.set_thumbnail_state_calls(),
            vec![("i1".to_string(), ThumbnailState::None)],
            "a terminal NONE stops clients waiting for a derivative"
        );
    }

    #[tokio::test]
    async fn test_job_skips_small_sources_without_reading_s3() {
        for (width, height) in [(512, 512), (10, 400), (0, 0), (512, 1)] {
            let item = image_item_with_dimensions(width, height);
            let ddb = MockDynamoDbRepository::new()
                .with_get_item_response(Ok(Some(item.clone())))
                .with_set_thumbnail_state_response(Ok(item));
            let s3 = MockS3Repository::new();
            s3.set_strict_mode(true);

            let outcome = run_thumbnail_job(&ddb, &s3, &fixed_thumbnail(10), "bucket", "i1")
                .await
                .unwrap();

            assert_eq!(outcome, ThumbnailOutcome::Skipped, "{width}x{height}");
            assert!(
                s3.get_object_bytes_calls().is_empty(),
                "{width}x{height}: dimension gate must not read the source"
            );
            assert_eq!(
                ddb.set_thumbnail_state_calls(),
                vec![("i1".to_string(), ThumbnailState::None)],
                "{width}x{height}"
            );
        }
    }

    #[tokio::test]
    async fn test_job_generates_when_either_edge_exceeds_the_max() {
        for (width, height) in [(513, 512), (512, 513), (1024, 512)] {
            let item = image_item_with_dimensions(width, height);
            let ddb = MockDynamoDbRepository::new()
                .with_get_item_response(Ok(Some(item.clone())))
                .with_set_thumbnail_state_response(Ok(item));
            let s3 = MockS3Repository::new().with_get_object_bytes_response(Ok(vec![0u8; 100]));

            let outcome = run_thumbnail_job(&ddb, &s3, &fixed_thumbnail(10), "bucket", "i1")
                .await
                .unwrap();

            assert_eq!(outcome, ThumbnailOutcome::Generated, "{width}x{height}");
        }
    }

    #[tokio::test]
    async fn test_job_discards_a_derivative_that_is_not_smaller() {
        for derivative_size in [100, 101] {
            let ddb = MockDynamoDbRepository::new()
                .with_get_item_response(Ok(Some(image_item_with_dimensions(2000, 2000))))
                .with_set_thumbnail_state_response(Ok(image_item()));
            let s3 = MockS3Repository::new().with_get_object_bytes_response(Ok(vec![7u8; 100]));

            let outcome =
                run_thumbnail_job(&ddb, &s3, &fixed_thumbnail(derivative_size), "bucket", "i1")
                    .await
                    .unwrap();

            assert_eq!(
                outcome,
                ThumbnailOutcome::Skipped,
                "derivative of {derivative_size} bytes vs 100-byte source"
            );
            assert!(
                s3.put_object_calls().is_empty(),
                "a bigger derivative must not be stored"
            );
            assert_eq!(
                ddb.set_thumbnail_state_calls(),
                vec![("i1".to_string(), ThumbnailState::None)]
            );
        }
    }

    #[tokio::test]
    async fn test_job_marks_none_for_oversized_sources() {
        let mut item = image_item_with_dimensions(2000, 2000);
        item.size_bytes = MAX_THUMBNAIL_SOURCE_BYTES + 1;
        let ddb = MockDynamoDbRepository::new()
            .with_get_item_response(Ok(Some(item.clone())))
            .with_set_thumbnail_state_response(Ok(item));
        let s3 = MockS3Repository::new();
        s3.set_strict_mode(true);

        let outcome = run_thumbnail_job(&ddb, &s3, &fixed_thumbnail(10), "bucket", "i1")
            .await
            .unwrap();

        assert_eq!(outcome, ThumbnailOutcome::Skipped);
        assert!(s3.get_object_bytes_calls().is_empty());
        assert_eq!(
            ddb.set_thumbnail_state_calls(),
            vec![("i1".to_string(), ThumbnailState::None)]
        );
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

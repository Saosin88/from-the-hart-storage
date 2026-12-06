use async_trait::async_trait;
use exif::Reader;
use std::collections::HashMap;

use super::extractor::MetadataExtractor;
use crate::service::models::{GpsCoordinates, ImageMetadata, Item, MediaMetadata, MediaType};
use crate::utils::{gps, string, time};

pub struct ImageMetadataExtractor;

impl ImageMetadataExtractor {
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    /// Capture date from EXIF, most specific tag first. Becomes `sort_date`.
    fn extract_capture_date(&self, exif_tags: &HashMap<String, String>) -> Option<i64> {
        let date_offset_pairs = [
            ("DateTimeOriginal", "OffsetTimeOriginal"),
            ("DateTimeDigitized", "OffsetTimeDigitized"),
            ("DateTime", "OffsetTime"),
            ("CreateDate", "OffsetTime"),
            ("ModifyDate", "OffsetTime"),
        ];

        for (date_tag, offset_tag) in &date_offset_pairs {
            if let Some(date_str) = exif_tags.get(*date_tag) {
                let offset = exif_tags.get(*offset_tag).map(String::as_str);
                if let Some(timestamp) =
                    time::parse_media_datetime_with_offset(date_str, offset, None)
                {
                    return Some(timestamp);
                }
            }
        }

        None
    }

    fn extract_gps_coordinates(
        &self,
        exif_tags: &HashMap<String, String>,
    ) -> Option<GpsCoordinates> {
        let lat_str = exif_tags.get("GPSLatitude")?;
        let lat_ref = exif_tags.get("GPSLatitudeRef").map(String::as_str);
        let lon_str = exif_tags.get("GPSLongitude")?;
        let lon_ref = exif_tags.get("GPSLongitudeRef").map(String::as_str);

        let latitude = gps::parse_coordinate_with_ref(lat_str, lat_ref)?;
        let longitude = gps::parse_coordinate_with_ref(lon_str, lon_ref)?;
        let altitude = exif_tags.get("GPSAltitude").and_then(|alt_str| {
            let alt_ref = exif_tags.get("GPSAltitudeRef").map(String::as_str);
            gps::parse_altitude_with_ref(alt_str, alt_ref)
        });

        Some(GpsCoordinates {
            latitude,
            longitude,
            altitude,
        })
    }

    fn parse_exif(&self, bytes: &[u8]) -> Option<HashMap<String, String>> {
        let mut cursor = std::io::Cursor::new(bytes);

        match Reader::new().read_from_container(&mut cursor) {
            Ok(reader) => {
                let mut exif_tags: HashMap<String, String> = HashMap::new();
                for field in reader.fields() {
                    exif_tags.insert(
                        field.tag.to_string(),
                        string::clean_value(&field.display_value().to_string()),
                    );
                }
                Some(exif_tags)
            }
            Err(e) => {
                tracing::debug!(error = %e, "EXIF container parse failed");
                None
            }
        }
    }
}

impl Default for ImageMetadataExtractor {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl MetadataExtractor for ImageMetadataExtractor {
    fn can_handle(&self, extension: &str, content_type: Option<&str>) -> bool {
        match content_type {
            Some(content_type) if !content_type.is_empty() => {
                content_type.to_lowercase().starts_with("image/")
            }
            _ => matches!(
                extension.to_lowercase().as_str(),
                "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp" | "tiff" | "tif"
            ),
        }
    }

    async fn extract_and_enrich(&self, head_bytes: &[u8], item: &mut Item) {
        item.media_type = MediaType::Image;

        let (width, height) = match imagesize::blob_size(head_bytes) {
            Ok(size) => {
                #[allow(clippy::cast_possible_truncation)]
                {
                    // Image dimensions beyond u32::MAX are not realistic.
                    (size.width as u32, size.height as u32)
                }
            }
            Err(e) => {
                tracing::warn!(item = %item.item_id, error = %e, "Failed to read image size");
                (0, 0)
            }
        };

        let exif_tags = self.parse_exif(head_bytes);
        let mut gps_coords = None;

        if let Some(ref tags) = exif_tags {
            // Upload time stays `created_date`; capture date drives the timeline.
            if let Some(captured_date) = self.extract_capture_date(tags) {
                item.sort_date = captured_date;
            }
            gps_coords = self.extract_gps_coordinates(tags);
        }

        item.media_metadata = Some(MediaMetadata::Image(ImageMetadata {
            width,
            height,
            exif: exif_tags,
            gps: gps_coords,
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item() -> Item {
        Item::new_file(
            "i1".into(),
            "f1".into(),
            "cat.jpg".into(),
            "owner".into(),
            "image/jpeg".into(),
            10,
        )
    }

    #[test]
    fn test_can_handle_by_content_type_and_extension() {
        let extractor = ImageMetadataExtractor::new();
        assert!(extractor.can_handle("", Some("image/png")));
        assert!(extractor.can_handle("JPG", None));
        assert!(extractor.can_handle("tiff", Some("")));
        assert!(!extractor.can_handle("mp3", Some("audio/mpeg")));
        assert!(!extractor.can_handle("pdf", Some("application/pdf")));
    }

    #[test]
    fn test_capture_date_prefers_datetime_original() {
        let extractor = ImageMetadataExtractor::new();
        let tags = HashMap::from([
            (
                "DateTimeOriginal".to_string(),
                "2024:05:01 10:00:00".to_string(),
            ),
            ("DateTime".to_string(), "2023:01:01 00:00:00".to_string()),
        ]);

        let captured = extractor.extract_capture_date(&tags).expect("capture date");
        let expected = time::parse_media_datetime_with_offset("2024:05:01 10:00:00", None, None);

        assert_eq!(Some(captured), expected);
    }

    #[test]
    fn test_capture_date_absent_returns_none() {
        let extractor = ImageMetadataExtractor::new();
        assert_eq!(extractor.extract_capture_date(&HashMap::new()), None);
    }

    #[tokio::test]
    async fn test_corrupt_image_sets_type_without_panicking() {
        let extractor = ImageMetadataExtractor::new();
        let mut item = item();

        extractor
            .extract_and_enrich(b"\xFF\xD8\xFF corrupt", &mut item)
            .await;

        assert_eq!(item.media_type, MediaType::Image);
        let Some(MediaMetadata::Image(metadata)) = item.media_metadata else {
            panic!("image metadata must be present")
        };
        assert_eq!(metadata.width, 0);
        assert!(metadata.exif.is_none());
    }
}

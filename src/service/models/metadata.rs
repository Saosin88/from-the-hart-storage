use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Content-derived metadata, varying by media type. Stored on the base item
/// only — never projected into a list index (detail endpoint returns it).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum MediaMetadata {
    Image(ImageMetadata),
    Audio(AudioMetadata),
    Document(DocumentMetadata),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ImageMetadata {
    pub width: u32,
    pub height: u32,
    pub exif: Option<HashMap<String, String>>,
    pub gps: Option<GpsCoordinates>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AudioMetadata {
    pub duration_ms: u64,
    pub bitrate: Option<u32>,
    pub sample_rate: Option<u32>,
    pub artist: Option<String>,
    pub title: Option<String>,
    pub album: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DocumentMetadata {
    pub page_count: u32,
    pub author: Option<String>,
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GpsCoordinates {
    pub latitude: f64,
    pub longitude: f64,
    pub altitude: Option<f64>,
}

impl GpsCoordinates {
    #[must_use]
    pub fn new(latitude: f64, longitude: f64, altitude: Option<f64>) -> Self {
        Self {
            latitude,
            longitude,
            altitude,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn test_image_metadata_roundtrip() {
        let metadata = MetadataFixture::image();
        let json = serde_json::to_value(&metadata).unwrap();
        assert_eq!(json["type"], "image");
        assert_eq!(
            serde_json::from_value::<MediaMetadata>(json).unwrap(),
            metadata
        );
    }

    #[test]
    fn test_audio_metadata_roundtrip() {
        let metadata = MetadataFixture::audio();
        let json = serde_json::to_value(&metadata).unwrap();
        assert_eq!(json["type"], "audio");
        assert_eq!(
            serde_json::from_value::<MediaMetadata>(json).unwrap(),
            metadata
        );
    }

    #[test]
    fn test_document_metadata_roundtrip() {
        let metadata = MetadataFixture::document();
        let json = serde_json::to_value(&metadata).unwrap();
        assert_eq!(json["type"], "document");
        assert_eq!(
            serde_json::from_value::<MediaMetadata>(json).unwrap(),
            metadata
        );
    }

    pub(crate) struct MetadataFixture;

    impl MetadataFixture {
        pub(crate) fn image() -> MediaMetadata {
            MediaMetadata::Image(ImageMetadata {
                width: 1920,
                height: 1080,
                exif: Some(HashMap::from([("Make".to_string(), "Canon".to_string())])),
                gps: Some(GpsCoordinates::new(37.7749, -122.4194, Some(30.0))),
            })
        }

        pub(crate) fn audio() -> MediaMetadata {
            MediaMetadata::Audio(AudioMetadata {
                duration_ms: 213_000,
                bitrate: Some(320),
                sample_rate: Some(44_100),
                artist: Some("Artist".to_string()),
                title: Some("Title".to_string()),
                album: None,
            })
        }

        pub(crate) fn document() -> MediaMetadata {
            MediaMetadata::Document(DocumentMetadata {
                page_count: 12,
                author: Some("Author".to_string()),
                title: None,
            })
        }
    }
}

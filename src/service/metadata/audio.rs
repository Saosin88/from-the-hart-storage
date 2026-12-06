use async_trait::async_trait;
use lofty::prelude::{Accessor, AudioFile, TaggedFileExt};
use lofty::probe::Probe;
use std::io::Cursor;

use super::extractor::MetadataExtractor;
use crate::service::models::{AudioMetadata, Item, MediaMetadata, MediaType};

pub struct AudioMetadataExtractor;

impl AudioMetadataExtractor {
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    /// Parse tags/properties from the object's head bytes (ID3/mp4 headers live first).
    fn parse(&self, head_bytes: &[u8]) -> Option<lofty::file::TaggedFile> {
        Probe::new(Cursor::new(head_bytes))
            .guess_file_type()
            .ok()?
            .read()
            .ok()
    }
}

impl Default for AudioMetadataExtractor {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl MetadataExtractor for AudioMetadataExtractor {
    fn can_handle(&self, extension: &str, content_type: Option<&str>) -> bool {
        match content_type {
            Some(content_type) if !content_type.is_empty() => {
                content_type.to_lowercase().starts_with("audio/")
            }
            _ => matches!(
                extension.to_lowercase().as_str(),
                "mp3" | "m4a" | "aac" | "flac" | "ogg" | "wav"
            ),
        }
    }

    async fn extract_and_enrich(&self, head_bytes: &[u8], item: &mut Item) {
        item.media_type = MediaType::Audio;

        let Some(tagged_file) = self.parse(head_bytes) else {
            tracing::debug!(item = %item.item_id, "Audio parse failed or unsupported");
            return;
        };

        let properties = tagged_file.properties();
        let tag = tagged_file
            .primary_tag()
            .or_else(|| tagged_file.first_tag());

        #[allow(clippy::cast_possible_truncation)]
        // Milliseconds in a u128 comfortably fit u64 for any real audio file.
        let duration_ms = properties.duration().as_millis() as u64;

        item.media_metadata = Some(MediaMetadata::Audio(AudioMetadata {
            duration_ms,
            bitrate: properties.audio_bitrate(),
            sample_rate: properties.sample_rate(),
            artist: tag.and_then(|tag| tag.artist().map(|value| value.to_string())),
            title: tag.and_then(|tag| tag.title().map(|value| value.to_string())),
            album: tag.and_then(|tag| tag.album().map(|value| value.to_string())),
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
            "song.mp3".into(),
            "owner".into(),
            "audio/mpeg".into(),
            10,
        )
    }

    #[test]
    fn test_can_handle_by_content_type_and_extension() {
        let extractor = AudioMetadataExtractor::new();
        assert!(extractor.can_handle("", Some("audio/mpeg")));
        assert!(extractor.can_handle("FLAC", None));
        assert!(!extractor.can_handle("jpg", Some("image/jpeg")));
        assert!(!extractor.can_handle("pdf", Some("application/pdf")));
    }

    #[tokio::test]
    async fn test_corrupt_audio_is_a_noop_but_sets_type() {
        let extractor = AudioMetadataExtractor::new();
        let mut item = item();

        extractor
            .extract_and_enrich(b"not really an mp3", &mut item)
            .await;

        assert_eq!(item.media_type, MediaType::Audio);
        assert_eq!(item.media_metadata, None, "extraction failure is non-fatal");
    }
}

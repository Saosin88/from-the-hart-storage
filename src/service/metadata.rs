pub mod audio;
pub mod document;
pub mod extractor;
pub mod image;

use crate::service::models::Item;
use extractor::MetadataExtractor;

use std::path::Path;

use async_trait::async_trait;

#[async_trait]
pub trait MetadataServiceTrait: Send + Sync {
    /// Enrich `item` with content-derived metadata. Never fails: extraction is
    /// best-effort so a corrupt file is still indexed (REQ-Metadata).
    async fn extract_metadata(&self, head_bytes: &[u8], item: &mut Item);
}

pub struct MetadataService {
    extractors: Vec<Box<dyn MetadataExtractor>>,
}

impl MetadataService {
    #[must_use]
    pub fn new() -> Self {
        let extractors: Vec<Box<dyn MetadataExtractor>> = vec![
            Box::new(image::ImageMetadataExtractor::new()),
            Box::new(audio::AudioMetadataExtractor::new()),
            Box::new(document::DocumentMetadataExtractor::new()),
        ];

        Self { extractors }
    }
}

#[async_trait]
impl MetadataServiceTrait for MetadataService {
    async fn extract_metadata(&self, head_bytes: &[u8], item: &mut Item) {
        let extension = Path::new(&item.name)
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("")
            .to_string();

        let mut matched = false;
        for extractor in &self.extractors {
            if extractor.can_handle(&extension, Some(&item.content_type)) {
                extractor.extract_and_enrich(head_bytes, item).await;
                matched = true;
            }
        }

        if !matched {
            tracing::debug!(
                item = %item.item_id,
                content_type = %item.content_type,
                extension = %extension,
                "No metadata extractor matched this item"
            );
        }
    }
}

impl Default for MetadataService {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::mock::MockMetadataService;
    use crate::service::models::{Item, MediaType};

    fn item(content_type: &str, name: &str) -> Item {
        Item::new_file(
            "i1".into(),
            "f1".into(),
            name.into(),
            "owner".into(),
            content_type.into(),
            10,
        )
    }

    #[tokio::test]
    async fn test_unsupported_content_type_is_a_noop() {
        let service = MetadataService::new();
        let mut item = item("application/octet-stream", "blob.bin");

        service
            .extract_metadata(b"not a known format", &mut item)
            .await;

        assert_eq!(item.media_type, MediaType::Unknown);
        assert_eq!(item.media_metadata, None);
    }

    #[tokio::test]
    async fn test_corrupt_image_degrades_gracefully() {
        let service = MetadataService::new();
        let mut item = item("image/jpeg", "broken.jpg");

        service
            .extract_metadata(b"\xFF\xD8\xFF not really a jpeg", &mut item)
            .await;

        // Indexing still succeeded — metadata may be partial or absent.
        assert_eq!(item.media_type, MediaType::Image);
    }

    #[tokio::test]
    async fn test_mock_metadata_service_leaves_item_untouched() {
        let service = MockMetadataService::new();
        let mut item = item("image/jpeg", "cat.jpg");
        let before = item.clone();

        service.extract_metadata(b"", &mut item).await;

        assert_eq!(item, before);
    }
}

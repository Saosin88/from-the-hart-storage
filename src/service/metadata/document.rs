use async_trait::async_trait;
use lopdf::Document;

use super::extractor::MetadataExtractor;
use crate::service::models::{DocumentMetadata, Item, MediaMetadata, MediaType};

pub struct DocumentMetadataExtractor;

impl DocumentMetadataExtractor {
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    fn info_string(document: &Document, key: &[u8]) -> Option<String> {
        let info = document.trailer.get(b"Info").ok()?;
        let info_ref = info.as_reference().ok()?;
        let dictionary = document.get_object(info_ref).ok()?.as_dict().ok()?;
        let value = dictionary.get(key).ok()?;
        let bytes = value.as_str().ok()?;
        Some(String::from_utf8_lossy(bytes).trim().to_string())
    }
}

impl Default for DocumentMetadataExtractor {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl MetadataExtractor for DocumentMetadataExtractor {
    /// "Document" is PDF-only in this release (requirements §10.10).
    fn can_handle(&self, extension: &str, content_type: Option<&str>) -> bool {
        match content_type {
            Some(content_type) if !content_type.is_empty() => {
                content_type.eq_ignore_ascii_case("application/pdf")
            }
            _ => extension.eq_ignore_ascii_case("pdf"),
        }
    }

    async fn extract_and_enrich(&self, head_bytes: &[u8], item: &mut Item) {
        item.media_type = MediaType::Document;

        // `load_mem` needs the whole file structure; a head-only read fails and
        // stays metadata-less (extraction failure is non-fatal).
        let Ok(document) = Document::load_mem(head_bytes) else {
            tracing::debug!(item = %item.item_id, "PDF parse failed (truncated or corrupt)");
            return;
        };

        #[allow(clippy::cast_possible_truncation)]
        // A PDF with more than u32::MAX pages is not a real document.
        let page_count = document.get_pages().len() as u32;

        item.media_metadata = Some(MediaMetadata::Document(DocumentMetadata {
            page_count,
            author: Self::info_string(&document, b"Author"),
            title: Self::info_string(&document, b"Title"),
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
            "report.pdf".into(),
            "owner".into(),
            "application/pdf".into(),
            10,
        )
    }

    #[test]
    fn test_can_handle_only_pdf() {
        let extractor = DocumentMetadataExtractor::new();
        assert!(extractor.can_handle("", Some("application/pdf")));
        assert!(extractor.can_handle("PDF", None));
        assert!(!extractor.can_handle("doc", Some("application/msword")));
        assert!(!extractor.can_handle("jpg", Some("image/jpeg")));
    }

    #[tokio::test]
    async fn test_corrupt_pdf_is_a_noop_but_sets_type() {
        let extractor = DocumentMetadataExtractor::new();
        let mut item = item();

        extractor
            .extract_and_enrich(b"%PDF-1.7 truncated", &mut item)
            .await;

        assert_eq!(item.media_type, MediaType::Document);
        assert_eq!(item.media_metadata, None);
    }

    /// Build a real single-page PDF (with an Info dictionary) using lopdf.
    fn single_page_pdf() -> Vec<u8> {
        use lopdf::{Document, Object, dictionary};

        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page_id.into()],
                "Count" => 1,
            }),
        );
        let catalog_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        doc.trailer.set("Root", catalog_id);
        let info_id = doc.add_object(dictionary! {
            "Author" => Object::string_literal("Ada"),
            "Title" => Object::string_literal("Notes"),
        });
        doc.trailer.set("Info", info_id);

        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).expect("serialize PDF");
        bytes
    }

    #[tokio::test]
    async fn test_minimal_pdf_reports_page_count() {
        let pdf = single_page_pdf();

        let extractor = DocumentMetadataExtractor::new();
        let mut item = item();
        extractor.extract_and_enrich(&pdf, &mut item).await;

        let Some(MediaMetadata::Document(metadata)) = item.media_metadata else {
            panic!("document metadata must be present for a parseable PDF")
        };
        assert_eq!(metadata.page_count, 1);
        assert_eq!(metadata.author.as_deref(), Some("Ada"));
        assert_eq!(metadata.title.as_deref(), Some("Notes"));
    }
}

use async_trait::async_trait;

use crate::service::models::Item;

/// One content-type family. `can_handle` decides by MIME type first, extension
/// second; `extract_and_enrich` mutates the item in place (never fails).
#[async_trait]
pub trait MetadataExtractor: Send + Sync {
    fn can_handle(&self, extension: &str, content_type: Option<&str>) -> bool;

    async fn extract_and_enrich(&self, head_bytes: &[u8], item: &mut Item);
}

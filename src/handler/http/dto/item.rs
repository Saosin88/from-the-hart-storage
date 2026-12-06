use crate::config::{OWNER_SIGNED_URL_TTL_SECS, SHARED_SIGNED_URL_TTL_SECS};
use crate::service::access::CloudFrontSigner;
use crate::service::models::{Item, MediaMetadata};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Signed-URL issuer plus TTL policy. Owners get longer-lived URLs than shared
/// recipients (requirements §10.9); today every request is owner-scoped.
pub struct SigningContext<'a> {
    pub signer: &'a CloudFrontSigner,
    pub ttl_secs: i64,
}

impl<'a> SigningContext<'a> {
    #[must_use]
    pub fn owner(signer: &'a CloudFrontSigner) -> Self {
        Self {
            signer,
            ttl_secs: OWNER_SIGNED_URL_TTL_SECS,
        }
    }

    #[must_use]
    pub fn shared(signer: &'a CloudFrontSigner) -> Self {
        Self {
            signer,
            ttl_secs: SHARED_SIGNED_URL_TTL_SECS,
        }
    }

    /// Sign for the **item's** owner, never the requesting owner (AC-20).
    fn file_url(&self, item: &Item) -> Option<String> {
        self.signer
            .sign_resource(&item.owner_id, &item.item_id, false, self.ttl_secs)
            .ok()
            .map(|signed| signed.url)
    }

    fn thumbnail_url(&self, item: &Item) -> Option<String> {
        if !item.thumbnail_ready {
            return None;
        }
        self.signer
            .sign_resource(&item.owner_id, &item.item_id, true, self.ttl_secs)
            .ok()
            .map(|signed| signed.url)
    }
}

/// List-level item: enough to render a page with no follow-up calls.
/// `media_metadata` is deliberately absent (detail-only, design §4.5).
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ItemSummary {
    pub item_id: String,
    pub kind: String,
    pub name: String,
    pub size_bytes: i64,
    /// `Image` | `Video` | `Audio` | `Document` | `Unknown` | `Folder`.
    pub media_type: String,
    pub content_type: String,
    pub created_date: i64,
    /// Timeline order: EXIF capture date, else upload date (used for grouping).
    pub sort_date: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_url: Option<String>,
}

impl ItemSummary {
    #[must_use]
    pub fn from_item(item: &Item, signing: &SigningContext<'_>) -> Self {
        let is_folder = item.is_folder();
        Self {
            item_id: item.item_id.clone(),
            kind: item.kind.as_str().to_string(),
            name: item.name.clone(),
            size_bytes: item.size_bytes,
            media_type: media_type_label(item),
            content_type: item.content_type.clone(),
            created_date: item.created_date,
            sort_date: item.sort_date,
            thumbnail_url: if is_folder {
                None
            } else {
                signing.thumbnail_url(item)
            },
            file_url: if is_folder {
                None
            } else {
                signing.file_url(item)
            },
        }
    }
}

/// Full item for the detail/info panel, including extracted metadata.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ItemDetail {
    pub item_id: String,
    pub owner_id: String,
    pub parent_id: String,
    pub kind: String,
    pub name: String,
    pub size_bytes: i64,
    pub media_type: String,
    pub content_type: String,
    pub created_date: i64,
    pub sort_date: i64,
    pub trash: bool,
    pub thumbnail_ready: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_metadata: Option<MediaMetadata>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_url: Option<String>,
}

impl ItemDetail {
    #[must_use]
    pub fn from_item(item: &Item, signing: Option<&SigningContext<'_>>) -> Self {
        let is_folder = item.is_folder();
        Self {
            item_id: item.item_id.clone(),
            owner_id: item.owner_id.clone(),
            parent_id: item.parent_id.clone(),
            kind: item.kind.as_str().to_string(),
            name: item.name.clone(),
            size_bytes: item.size_bytes,
            media_type: media_type_label(item),
            content_type: item.content_type.clone(),
            created_date: item.created_date,
            sort_date: item.sort_date,
            trash: item.trash,
            thumbnail_ready: item.thumbnail_ready,
            media_metadata: item.media_metadata.clone(),
            thumbnail_url: match (is_folder, signing) {
                (false, Some(signing)) => signing.thumbnail_url(item),
                _ => None,
            },
            file_url: match (is_folder, signing) {
                (false, Some(signing)) => signing.file_url(item),
                _ => None,
            },
        }
    }
}

/// Folders report `Folder`; files report their extracted media type.
#[must_use]
fn media_type_label(item: &Item) -> String {
    if item.is_folder() {
        "Folder".to_string()
    } else {
        item.media_type.as_str().to_string()
    }
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct BreadcrumbEntryData {
    pub item_id: Option<String>,
    pub name: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct BrowseData {
    pub breadcrumb: Vec<BreadcrumbEntryData>,
    pub items: Vec<ItemSummary>,
    pub next_cursor: Option<String>,
    /// Direct-child count of the browsed folder (folder summary, US12).
    pub child_count: i32,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct TimelineData {
    pub items: Vec<ItemSummary>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ItemResponse {
    pub data: ItemDetail,
}

/// PATCH body: rename, move, or both.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct RenameRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub parent_id: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::access::tests::VALID_TEST_KEY;

    const OWNER: &str = "550e8400-e29b-41d4-a716-446655440000";

    fn signer() -> CloudFrontSigner {
        CloudFrontSigner::new(
            VALID_TEST_KEY,
            "K1234567890ABC".to_string(),
            "example.com".to_string(),
        )
        .unwrap()
    }

    fn file(owner: &str) -> Item {
        let mut item = Item::new_file(
            "i1".into(),
            "f1".into(),
            "cat.jpg".into(),
            OWNER.into(),
            "image/jpeg".into(),
            161_713,
        );
        item.owner_id = owner.to_string();
        item
    }

    #[test]
    fn test_summary_carries_signed_urls_for_files() {
        let signer = signer();
        let summary = ItemSummary::from_item(&file(OWNER), &SigningContext::owner(&signer));

        let file_url = summary.file_url.as_deref().expect("file url");
        assert!(file_url.starts_with(&format!("https://example.com/{OWNER}/i1?")));
        assert!(summary.thumbnail_url.is_none(), "no thumbnail until ready");
        assert_eq!(summary.media_type, "Image");
        assert_eq!(summary.kind, "FILE");
    }

    #[test]
    fn test_summary_thumbnail_url_present_when_ready() {
        let signer = signer();
        let item = Item {
            thumbnail_ready: true,
            ..file(OWNER)
        };

        let summary = ItemSummary::from_item(&item, &SigningContext::owner(&signer));
        assert!(
            summary
                .thumbnail_url
                .as_deref()
                .unwrap()
                .contains("/i1_thumb?")
        );
    }

    #[test]
    fn test_folder_summary_has_no_urls_and_folder_media_type() {
        let signer = signer();
        let folder = Item::new_folder(
            "f1".into(),
            Item::root_parent_id(OWNER),
            "media".into(),
            OWNER.into(),
        );

        let summary = ItemSummary::from_item(&folder, &SigningContext::owner(&signer));

        assert_eq!(summary.media_type, "Folder");
        assert!(summary.file_url.is_none());
        assert!(summary.thumbnail_url.is_none());
    }

    #[test]
    fn test_urls_are_signed_for_the_item_owner_not_the_requester() {
        // AC-20: an upload into a shared folder is signed for its own owner.
        let signer = signer();
        let collaborator = "6ba7b810-9dad-11d1-80b4-00c04fd430c8";
        let item = file(collaborator);

        let summary = ItemSummary::from_item(&item, &SigningContext::owner(&signer));

        assert!(
            summary
                .file_url
                .as_deref()
                .unwrap()
                .starts_with(&format!("https://example.com/{collaborator}/i1?")),
            "{:?}",
            summary.file_url
        );
    }

    #[test]
    fn test_shared_ttl_is_shorter_than_owner_ttl() {
        let signer = signer();
        let owner = SigningContext::owner(&signer);
        let shared = SigningContext::shared(&signer);

        assert!(shared.ttl_secs < owner.ttl_secs);
        assert_eq!(owner.ttl_secs, OWNER_SIGNED_URL_TTL_SECS);
        assert_eq!(shared.ttl_secs, SHARED_SIGNED_URL_TTL_SECS);
    }

    #[test]
    fn test_detail_includes_media_metadata_and_owner() {
        let signer = signer();
        let mut item = file(OWNER);
        item.media_metadata =
            Some(crate::service::models::metadata::tests::MetadataFixture::image());

        let detail = ItemDetail::from_item(&item, Some(&SigningContext::owner(&signer)));

        assert!(detail.media_metadata.is_some());
        assert_eq!(detail.owner_id, OWNER);
        assert_eq!(detail.parent_id, "f1");
        assert!(!detail.trash);
        assert_eq!(detail.media_type, "Image");
    }

    #[test]
    fn test_detail_without_signer_has_no_urls() {
        let detail = ItemDetail::from_item(&file(OWNER), None);
        assert!(detail.file_url.is_none());
        assert!(detail.thumbnail_url.is_none());
    }
}

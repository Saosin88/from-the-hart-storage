use crate::config::{OWNER_SIGNED_URL_TTL_SECS, SHARED_SIGNED_URL_TTL_SECS};
use crate::service::access::CloudFrontSigner;
use crate::service::models::{Item, MediaMetadata, ThumbnailState};
use crate::utils::string::content_disposition;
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

    /// Both URLs for a file, from **one** signature: downloading is the same
    /// signed URL with S3's `response-content-disposition` appended, so it costs
    /// zero extra RSA signatures (NFR-6). `None` for folders and on signing
    /// failure — they are always present or absent together.
    ///
    /// Signs for the **item's** owner, never the requesting owner (AC-20).
    fn file_urls(&self, item: &Item) -> Option<FileUrls> {
        if item.is_folder() {
            return None;
        }

        let file =
            match self
                .signer
                .sign_resource(&item.owner_id, &item.item_id, false, self.ttl_secs)
            {
                Ok(signed) => signed,
                Err(e) => {
                    tracing::warn!(item = %item.item_id, error = %e, "File signing failed");
                    return None;
                }
            };

        // The disposition must be part of the signed resource — CloudFront
        // rejects any query parameter the signature does not cover.
        let disposition = content_disposition(&item.name, &item.item_id);
        let query = format!(
            "response-content-disposition={}",
            urlencoding::encode(&disposition)
        );
        let download = match self.signer.sign_resource_with_query(
            &item.owner_id,
            &item.item_id,
            false,
            self.ttl_secs,
            &query,
        ) {
            Ok(signed) => signed,
            Err(e) => {
                tracing::warn!(item = %item.item_id, error = %e, "Download signing failed");
                return None;
            }
        };

        Some(FileUrls {
            file: file.url,
            download: download.url,
        })
    }

    fn thumbnail_url(&self, item: &Item) -> Option<String> {
        if item.thumbnail_state != ThumbnailState::Ready {
            return None;
        }
        self.signer
            .sign_resource(&item.owner_id, &item.item_id, true, self.ttl_secs)
            .ok()
            .map(|signed| signed.url)
    }
}

/// One signature, two URLs. A named struct rather than a tuple of two
/// same-typed `Option<String>`s that could be swapped silently.
struct FileUrls {
    file: String,
    download: String,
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
    /// Omitted for folders — `kind` is the discriminator there (REQ-WR2).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    pub created_date: i64,
    /// Timeline order: EXIF capture date, else upload date (used for grouping).
    pub sort_date: i64,
    /// `PENDING` | `READY` | `NONE` — `thumbnail_url` exists only when `READY`.
    pub thumbnail_state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_url: Option<String>,
    /// Use verbatim: the signed file URL with a sanitized attachment filename.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download_url: Option<String>,
}

impl ItemSummary {
    #[must_use]
    pub fn from_item(item: &Item, signing: &SigningContext<'_>) -> Self {
        let (file_url, download_url) = match signing.file_urls(item) {
            Some(FileUrls { file, download }) => (Some(file), Some(download)),
            None => (None, None),
        };

        Self {
            item_id: item.item_id.clone(),
            kind: item.kind.as_str().to_string(),
            name: item.name.clone(),
            size_bytes: item.size_bytes,
            media_type: media_type_label(item),
            content_type: content_type_label(item),
            created_date: item.created_date,
            sort_date: item.sort_date,
            thumbnail_state: item.thumbnail_state.as_str().to_string(),
            thumbnail_url: if item.is_folder() {
                None
            } else {
                signing.thumbnail_url(item)
            },
            file_url,
            download_url,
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
    /// Omitted for folders — `kind` is the discriminator there (REQ-WR2).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    pub created_date: i64,
    pub sort_date: i64,
    pub trash: bool,
    /// `PENDING` | `READY` | `NONE` — `thumbnail_url` exists only when `READY`.
    pub thumbnail_state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_metadata: Option<MediaMetadata>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_url: Option<String>,
    /// Use verbatim: the signed file URL with a sanitized attachment filename.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download_url: Option<String>,
}

impl ItemDetail {
    #[must_use]
    pub fn from_item(item: &Item, signing: Option<&SigningContext<'_>>) -> Self {
        let (file_url, download_url) = match signing.and_then(|signing| signing.file_urls(item)) {
            Some(FileUrls { file, download }) => (Some(file), Some(download)),
            None => (None, None),
        };
        let thumbnail_url = match signing {
            Some(signing) if !item.is_folder() => signing.thumbnail_url(item),
            _ => None,
        };

        Self {
            item_id: item.item_id.clone(),
            owner_id: item.owner_id.clone(),
            parent_id: item.parent_id.clone(),
            kind: item.kind.as_str().to_string(),
            name: item.name.clone(),
            size_bytes: item.size_bytes,
            media_type: media_type_label(item),
            content_type: content_type_label(item),
            created_date: item.created_date,
            sort_date: item.sort_date,
            trash: item.trash,
            thumbnail_state: item.thumbnail_state.as_str().to_string(),
            media_metadata: item.media_metadata.clone(),
            thumbnail_url,
            file_url,
            download_url,
        }
    }
}

/// Folders have no content type on the wire; files always do.
#[must_use]
fn content_type_label(item: &Item) -> Option<String> {
    (!item.is_folder()).then(|| item.content_type.clone())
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

/// PATCH body: rename, move, or both. `move_to_root` moves the item to the
/// owner's library root and is mutually exclusive with `parent_id`.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct RenameRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub move_to_root: Option<bool>,
}

impl RenameRequest {
    /// `true` when the caller asked to move to the root. Absent or `false` means
    /// an ordinary `parent_id` move.
    #[must_use]
    pub fn to_root(&self) -> bool {
        self.move_to_root == Some(true)
    }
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
            thumbnail_state: ThumbnailState::Ready,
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
    fn test_thumbnail_url_absent_unless_ready() {
        let signer = signer();

        for state in [ThumbnailState::Pending, ThumbnailState::None] {
            let item = Item {
                thumbnail_state: state,
                ..file(OWNER)
            };
            let summary = ItemSummary::from_item(&item, &SigningContext::owner(&signer));
            let detail = ItemDetail::from_item(&item, Some(&SigningContext::owner(&signer)));

            assert!(summary.thumbnail_url.is_none(), "{state:?}");
            assert!(detail.thumbnail_url.is_none(), "{state:?}");
        }
    }

    #[test]
    fn test_both_dtos_report_thumbnail_state() {
        let signer = signer();
        let item = Item {
            thumbnail_state: ThumbnailState::Pending,
            ..file(OWNER)
        };

        let summary = ItemSummary::from_item(&item, &SigningContext::owner(&signer));
        let detail = ItemDetail::from_item(&item, Some(&SigningContext::owner(&signer)));

        assert_eq!(summary.thumbnail_state, "PENDING");
        assert_eq!(detail.thumbnail_state, "PENDING");
    }

    #[test]
    fn test_file_download_url_carries_a_sanitized_signed_disposition() {
        let signer = signer();
        let mut item = file(OWNER);
        item.name = "holiday photo.jpg".to_string();

        let summary = ItemSummary::from_item(&item, &SigningContext::owner(&signer));
        let detail = ItemDetail::from_item(&item, Some(&SigningContext::owner(&signer)));

        for download_url in [
            summary.download_url.as_deref().expect("summary download"),
            detail.download_url.as_deref().expect("detail download"),
        ] {
            // The disposition is signed into the resource, so it precedes the
            // signature params: `.../i1?response-content-disposition=<enc>&Policy=…`.
            let encoded = download_url
                .split_once("?response-content-disposition=")
                .expect("disposition param")
                .1
                .split_once('&')
                .map(|(value, _)| value)
                .expect("disposition ends at the Policy param");

            // Two layers: the query value is pct-encoded once, and the RFC 5987
            // ext-value inside it carries its own pct-encoded filename.
            assert_eq!(
                urlencoding::decode(encoded).unwrap().into_owned(),
                "attachment; filename*=UTF-8''holiday%20photo.jpg"
            );
        }
    }

    #[test]
    fn test_download_url_and_content_type_are_omitted_for_folders() {
        let signer = signer();
        let folder = Item::new_folder(
            "f1".into(),
            Item::root_parent_id(OWNER),
            "media".into(),
            OWNER.into(),
        );

        let summary = ItemSummary::from_item(&folder, &SigningContext::owner(&signer));
        let detail = ItemDetail::from_item(&folder, Some(&SigningContext::owner(&signer)));

        assert!(summary.download_url.is_none());
        assert!(detail.download_url.is_none());
        assert!(summary.content_type.is_none(), "folders omit content_type");
        assert!(detail.content_type.is_none(), "folders omit content_type");
    }

    #[test]
    fn test_file_responses_keep_their_content_type() {
        let signer = signer();
        let summary = ItemSummary::from_item(&file(OWNER), &SigningContext::owner(&signer));
        let detail = ItemDetail::from_item(&file(OWNER), None);

        assert_eq!(summary.content_type.as_deref(), Some("image/jpeg"));
        assert_eq!(detail.content_type.as_deref(), Some("image/jpeg"));
    }

    #[test]
    fn test_download_url_falls_back_to_the_item_id_for_unusable_names() {
        let signer = signer();
        let mut item = file(OWNER);
        item.name = "///".to_string();

        let summary = ItemSummary::from_item(&item, &SigningContext::owner(&signer));

        let encoded = summary
            .download_url
            .as_deref()
            .unwrap()
            .split_once("?response-content-disposition=")
            .expect("disposition param")
            .1
            .split_once('&')
            .map(|(value, _)| value)
            .expect("disposition ends at the Policy param");
        assert_eq!(
            urlencoding::decode(encoded).unwrap().into_owned(),
            "attachment; filename*=UTF-8''i1",
            "unusable names fall back to the item id"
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

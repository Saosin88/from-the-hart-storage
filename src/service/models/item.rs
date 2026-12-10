use serde::{Deserialize, Serialize};

use super::metadata::MediaMetadata;
use crate::utils::time;

/// Suffix of the thumbnail derivative object: `{owner_id}/{item_id}_thumb`.
pub const THUMBNAIL_SUFFIX: &str = "_thumb";

/// Persisted thumbnail lifecycle. `None` is terminal — no derivative will ever
/// exist for the item, so clients stop waiting for one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ThumbnailState {
    /// Queued; the worker has not finished yet.
    Pending,
    /// The derivative exists at `thumbnail_key()`.
    Ready,
    /// Not an image, or generation was skipped/failed for good.
    #[default]
    None,
}

impl ThumbnailState {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            Self::Ready => "READY",
            Self::None => "NONE",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Self {
        match value {
            "PENDING" => Self::Pending,
            "READY" => Self::Ready,
            _ => Self::None,
        }
    }
}

/// Canonical record for a file or folder. `item_id` is stable for the item's
/// lifetime; the S3 key is `{owner_id}/{item_id}` and never moves on rename.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub item_id: String,
    pub kind: ItemKind,
    /// Parent folder `item_id`, or `ROOT#{owner_id}` for a top-level item.
    pub parent_id: String,
    pub name: String,
    /// Uploader's Identity ID (uploader-owns).
    pub owner_id: String,
    pub size_bytes: i64,
    pub media_type: MediaType,
    pub content_type: String,
    pub created_date: i64,
    /// Timeline order: EXIF capture date when present, else `created_date`.
    pub sort_date: i64,
    pub media_metadata: Option<MediaMetadata>,
    pub thumbnail_state: ThumbnailState,
    pub trash: bool,
    /// When the item was trashed (Unix ms) — the sole expiry signal, and the
    /// sort key of the trash index.
    pub trashed_date: Option<i64>,
}

impl Item {
    /// Synthetic parent id for an owner's library root.
    #[must_use]
    pub fn root_parent_id(owner_id: &str) -> String {
        format!("ROOT#{owner_id}")
    }

    #[must_use]
    pub fn new_file(
        item_id: String,
        parent_id: String,
        name: String,
        owner_id: String,
        content_type: String,
        size_bytes: i64,
    ) -> Self {
        let now = time::now_as_unix_millis();
        Self {
            item_id,
            kind: ItemKind::File,
            parent_id,
            name,
            owner_id,
            size_bytes,
            media_type: MediaType::from_content_type(&content_type, None),
            content_type,
            created_date: now,
            sort_date: now,
            media_metadata: None,
            thumbnail_state: ThumbnailState::None,
            trash: false,
            trashed_date: None,
        }
    }

    #[must_use]
    pub fn new_folder(item_id: String, parent_id: String, name: String, owner_id: String) -> Self {
        let now = time::now_as_unix_millis();
        Self {
            item_id,
            kind: ItemKind::Folder,
            parent_id,
            name,
            owner_id,
            size_bytes: 0,
            media_type: MediaType::Unknown,
            content_type: String::new(),
            created_date: now,
            sort_date: now,
            media_metadata: None,
            thumbnail_state: ThumbnailState::None,
            trash: false,
            trashed_date: None,
        }
    }

    #[must_use]
    pub fn is_folder(&self) -> bool {
        self.kind == ItemKind::Folder
    }

    /// Only images and videos carry media-index keys (the index is sparse).
    #[must_use]
    pub fn is_media(&self) -> bool {
        self.kind == ItemKind::File
            && matches!(self.media_type, MediaType::Image | MediaType::Video)
    }

    #[must_use]
    pub fn s3_key(&self) -> String {
        format!("{}/{}", self.owner_id, self.item_id)
    }

    #[must_use]
    pub fn thumbnail_key(&self) -> String {
        format!("{}/{}{THUMBNAIL_SUFFIX}", self.owner_id, self.item_id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ItemKind {
    File,
    Folder,
}

impl ItemKind {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            ItemKind::File => "FILE",
            ItemKind::Folder => "FOLDER",
        }
    }

    /// Folders sort before files on the children index (ascending scan).
    #[must_use]
    pub fn type_rank(&self) -> &'static str {
        match self {
            ItemKind::File => "1",
            ItemKind::Folder => "0",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "FILE" => Some(ItemKind::File),
            "FOLDER" => Some(ItemKind::Folder),
            _ => None,
        }
    }
}

/// MIME types the service accepts verbatim. Exact match only — a prefix match
/// would let `image/pngx` slip through. Keep in step with `MediaType`.
pub const ALLOWED_CONTENT_TYPES: &[&str] = &[
    "image/jpeg",
    "image/png",
    "image/gif",
    "image/webp",
    "image/bmp",
    "image/tiff",
    "image/heic",
    "image/heif",
    "video/mp4",
    "video/quicktime",
    "video/webm",
    "video/x-msvideo",
    "video/x-matroska",
    "audio/mpeg",
    "audio/mp4",
    "audio/x-m4a",
    "audio/aac",
    "audio/flac",
    "audio/ogg",
    "audio/wav",
    "audio/x-wav",
    "application/pdf",
];

/// Unrecognised types are stored as this, so a client-declared `text/html` can
/// never be served inline (REQ-SEC1, ADR-H6).
pub const FALLBACK_CONTENT_TYPE: &str = "application/octet-stream";

/// Allowlist match, returning the canonical (lowercase) allowlist spelling, so
/// `image/PNG; charset=utf-8` becomes `image/png`. No prefix matching — `image/pngx`
/// must not match `image/png`. One allocation: the lookup borrows.
#[must_use]
pub fn normalize_content_type(input: &str) -> String {
    let (mime, _parameters) = input.split_once(';').unwrap_or((input, ""));

    ALLOWED_CONTENT_TYPES
        .iter()
        .find(|allowed| allowed.eq_ignore_ascii_case(mime.trim()))
        .map_or_else(
            || FALLBACK_CONTENT_TYPE.to_owned(),
            |allowed| (*allowed).to_owned(),
        )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MediaType {
    Image,
    Video,
    Audio,
    Document,
    Unknown,
}

impl MediaType {
    /// Classify from MIME type, falling back to the filename extension.
    #[must_use]
    pub fn from_content_type(content_type: &str, file_name: Option<&str>) -> Self {
        let mime = content_type.to_ascii_lowercase();
        if mime.starts_with("image/") {
            return MediaType::Image;
        }
        if mime.starts_with("video/") {
            return MediaType::Video;
        }
        if mime.starts_with("audio/") {
            return MediaType::Audio;
        }
        // "Document" is PDF-only in this release.
        if mime == "application/pdf" {
            return MediaType::Document;
        }

        let Some(name) = file_name else {
            return MediaType::Unknown;
        };
        let extension = name
            .rsplit_once('.')
            .map(|(_, ext)| ext.to_ascii_lowercase())
            .unwrap_or_default();

        match extension.as_str() {
            "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp" | "tif" | "tiff" | "heic" => {
                MediaType::Image
            }
            "mp4" | "mov" | "avi" | "mkv" | "webm" | "m4v" => MediaType::Video,
            "mp3" | "m4a" | "aac" | "flac" | "ogg" | "wav" => MediaType::Audio,
            "pdf" => MediaType::Document,
            _ => MediaType::Unknown,
        }
    }

    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            MediaType::Image => "Image",
            MediaType::Video => "Video",
            MediaType::Audio => "Audio",
            MediaType::Document => "Document",
            MediaType::Unknown => "Unknown",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Self {
        match value {
            "Image" => MediaType::Image,
            "Video" => MediaType::Video,
            "Audio" => MediaType::Audio,
            "Document" => MediaType::Document,
            _ => MediaType::Unknown,
        }
    }
}

impl std::fmt::Display for MediaType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: &str = "550e8400-e29b-41d4-a716-446655440000";

    #[test]
    fn test_new_folder_has_zero_size_and_is_not_media() {
        let folder = Item::new_folder(
            "f1".into(),
            Item::root_parent_id(OWNER),
            "photos".into(),
            OWNER.into(),
        );

        assert!(folder.is_folder());
        assert_eq!(folder.size_bytes, 0);
        assert!(!folder.is_media());
        assert_eq!(folder.media_type, MediaType::Unknown);
        assert_eq!(folder.parent_id, format!("ROOT#{OWNER}"));
        assert_eq!(folder.kind.type_rank(), "0");
    }

    #[test]
    fn test_new_file_defaults_thumbnail_none_and_not_trashed() {
        let file = Item::new_file(
            "i1".into(),
            "f1".into(),
            "cat.jpg".into(),
            OWNER.into(),
            "image/jpeg".into(),
            10,
        );

        assert!(!file.is_folder());
        assert_eq!(file.thumbnail_state, ThumbnailState::None);
        assert!(!file.trash);
        assert_eq!(file.trashed_date, None);
        assert_eq!(file.media_metadata, None);
        assert_eq!(file.media_type, MediaType::Image);
        assert_eq!(file.sort_date, file.created_date);
        assert_eq!(file.kind.type_rank(), "1");
        assert_eq!(file.s3_key(), format!("{OWNER}/i1"));
    }

    #[test]
    fn test_thumbnail_state_roundtrip_and_parse() {
        for state in [
            ThumbnailState::Pending,
            ThumbnailState::Ready,
            ThumbnailState::None,
        ] {
            assert_eq!(ThumbnailState::parse(state.as_str()), state);
            assert_eq!(
                serde_json::to_string(&state).unwrap(),
                format!("\"{}\"", state.as_str())
            );
        }
        assert_eq!(ThumbnailState::parse("BOGUS"), ThumbnailState::None);
        assert_eq!(ThumbnailState::parse(""), ThumbnailState::None);
    }

    #[test]
    fn test_unknown_media_type_for_unrecognised_content() {
        let item = Item::new_file(
            "i2".into(),
            "f1".into(),
            "archive.zip".into(),
            OWNER.into(),
            "application/zip".into(),
            1,
        );

        assert_eq!(item.media_type, MediaType::Unknown);
        assert!(!item.is_media());
    }

    #[test]
    fn test_is_media_only_for_images_and_videos() {
        for (content_type, name, expected) in [
            ("image/png", "a.png", true),
            ("video/mp4", "a.mp4", true),
            ("audio/mpeg", "a.mp3", false),
            ("application/pdf", "a.pdf", false),
            ("application/octet-stream", "a.bin", false),
        ] {
            let item = Item::new_file(
                "i3".into(),
                "f1".into(),
                name.into(),
                OWNER.into(),
                content_type.into(),
                1,
            );
            assert_eq!(item.is_media(), expected, "{content_type}");
        }
    }

    #[test]
    fn test_media_type_falls_back_to_extension() {
        assert_eq!(
            MediaType::from_content_type("application/octet-stream", Some("photo.JPG")),
            MediaType::Image
        );
        assert_eq!(
            MediaType::from_content_type("", Some("song.flac")),
            MediaType::Audio
        );
        assert_eq!(
            MediaType::from_content_type("", Some("doc.pdf")),
            MediaType::Document
        );
        assert_eq!(
            MediaType::from_content_type("", Some("no-extension")),
            MediaType::Unknown
        );
        assert_eq!(
            MediaType::from_content_type("application/msword", Some("letter.doc")),
            MediaType::Unknown,
            "non-PDF documents are Unknown in this release"
        );
    }

    #[test]
    fn test_item_kind_roundtrip() {
        for kind in [ItemKind::File, ItemKind::Folder] {
            assert_eq!(ItemKind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(ItemKind::parse("SYMLINK"), None);
    }

    #[test]
    fn test_normalize_content_type_allows_known_types() {
        for mime in [
            "image/jpeg",
            "image/png",
            "image/gif",
            "image/webp",
            "video/mp4",
            "video/quicktime",
            "audio/mpeg",
            "audio/flac",
            "audio/ogg",
            "audio/wav",
            "audio/x-wav",
            "application/pdf",
        ] {
            assert_eq!(normalize_content_type(mime), mime, "{mime}");
        }

        assert_eq!(normalize_content_type("image/PNG"), "image/png");
        assert_eq!(
            normalize_content_type("image/png; charset=utf-8"),
            "image/png"
        );
        assert_eq!(normalize_content_type("  audio/MPEG  "), "audio/mpeg");
    }

    #[test]
    fn test_normalize_content_type_blocks_everything_else() {
        // Stored XSS surface: an inline HTML upload must never reach S3 typed.
        for hostile in [
            "text/html",
            "text/html; charset=utf-8",
            "application/javascript",
            "image/svg+xml",
            "image/pngx",
            "image/",
            "",
            "   ",
            "application/octet-stream",
        ] {
            assert_eq!(
                normalize_content_type(hostile),
                FALLBACK_CONTENT_TYPE,
                "{hostile:?}"
            );
        }
    }

    #[test]
    fn test_every_allowed_mime_classifies_without_falling_back_to_extension() {
        // The allowlist and MediaType must not drift apart.
        for mime in ALLOWED_CONTENT_TYPES {
            assert_ne!(
                MediaType::from_content_type(mime, None),
                MediaType::Unknown,
                "{mime} is allowed but unclassified"
            );
        }
    }

    #[test]
    fn test_media_type_roundtrip() {
        for media_type in [
            MediaType::Image,
            MediaType::Video,
            MediaType::Audio,
            MediaType::Document,
            MediaType::Unknown,
        ] {
            assert_eq!(MediaType::parse(media_type.as_str()), media_type);
            assert_eq!(media_type.to_string(), media_type.as_str());
        }
        assert_eq!(MediaType::parse("Folder"), MediaType::Unknown);
    }
}

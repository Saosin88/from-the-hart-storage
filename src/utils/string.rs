use crate::error::StorageError;

pub fn url_decode(s: &str) -> Result<String, StorageError> {
    urlencoding::decode(s)
        .map(std::borrow::Cow::into_owned)
        .map_err(|e| StorageError::UrlDecode {
            context: format!("Failed to decode '{}'", s),
            source: e.into(),
        })
}

#[must_use]
pub fn clean_value(raw: &str) -> String {
    let mut v = raw.trim().to_string();

    if v.starts_with("Some(") && v.ends_with(')') {
        v = v[5..v.len() - 1].to_string();
    }

    if v.starts_with('"') && v.ends_with('"') && v.len() >= 2 {
        v = v[1..v.len() - 1].to_string();
    }

    v.trim().to_string()
}

/// Longest accepted item name.
pub const MAX_NAME_LENGTH: usize = 255;

/// Validate a file/folder name: a single path segment, no traversal, no
/// control characters. Names live only in DynamoDB now, but a bare name is
/// still the only thing a client controls in a namespace key.
pub fn validate_name(name: &str) -> Result<(), StorageError> {
    let trimmed = name.trim();

    if trimmed.is_empty() {
        return Err(StorageError::InvalidRequest {
            context: "name must not be empty".to_string(),
            source: None,
        });
    }
    if trimmed != name {
        return Err(StorageError::InvalidRequest {
            context: "name must not have leading or trailing whitespace".to_string(),
            source: None,
        });
    }
    if name.chars().count() > MAX_NAME_LENGTH {
        return Err(StorageError::InvalidRequest {
            context: format!("name must be at most {MAX_NAME_LENGTH} characters"),
            source: None,
        });
    }
    if name.contains('/') || name.contains('\\') {
        return Err(StorageError::InvalidRequest {
            context: "name must not contain path separators".to_string(),
            source: None,
        });
    }
    if name == "." || name == ".." {
        return Err(StorageError::InvalidRequest {
            context: "name must not be '.' or '..'".to_string(),
            source: None,
        });
    }
    if name.chars().any(char::is_control) {
        return Err(StorageError::InvalidRequest {
            context: "name must not contain control characters".to_string(),
            source: None,
        });
    }

    Ok(())
}

/// Longest filename kept pre-encoding; longer names are truncated.
const MAX_DISPOSITION_NAME_CHARS: usize = 200;

/// Sanitized `Content-Disposition` for a download, RFC 5987 encoded. Strips
/// control characters, quotes, backslashes, and path separators so a name can
/// never inject a header or a path; falls back to `fallback` when nothing usable
/// remains (REQ-WR3).
#[must_use]
pub fn content_disposition(name: &str, fallback: &str) -> String {
    let sanitized: String = name
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '"' | '\\' | '/'))
        .take(MAX_DISPOSITION_NAME_CHARS)
        .collect();
    let trimmed = sanitized.trim();

    let safe = if trimmed.is_empty() {
        fallback
    } else {
        trimmed
    };

    format!("attachment; filename*=UTF-8''{}", urlencoding::encode(safe))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_content_disposition_is_rfc_5987_attachment() {
        assert_eq!(
            content_disposition("cat.jpg", "i1"),
            "attachment; filename*=UTF-8''cat.jpg"
        );
        assert_eq!(
            content_disposition("holiday photo.jpg", "i1"),
            "attachment; filename*=UTF-8''holiday%20photo.jpg"
        );
        assert_eq!(
            content_disposition("caf\u{e9}.jpg", "i1"),
            "attachment; filename*=UTF-8''caf%C3%A9.jpg"
        );
    }

    #[test]
    fn test_content_disposition_strips_header_and_path_characters() {
        for (hostile, expected) in [
            ("evil\r\nX-Injected: 1.jpg", "evilX-Injected%3A%201.jpg"),
            ("quo\"te.jpg", "quote.jpg"),
            ("back\\slash.jpg", "backslash.jpg"),
            ("path/sep.jpg", "pathsep.jpg"),
            ("nul\u{0}.jpg", "nul.jpg"),
        ] {
            assert_eq!(
                content_disposition(hostile, "i1"),
                format!("attachment; filename*=UTF-8''{expected}"),
                "{hostile:?}"
            );
        }
    }

    #[test]
    fn test_content_disposition_falls_back_and_truncates() {
        assert_eq!(
            content_disposition("", "i1"),
            "attachment; filename*=UTF-8''i1"
        );
        assert_eq!(
            content_disposition("   ", "i1"),
            "attachment; filename*=UTF-8''i1"
        );
        assert_eq!(
            content_disposition("\"\"\\//", "i1"),
            "attachment; filename*=UTF-8''i1",
            "sanitizing to nothing falls back to the item id"
        );

        let long = "a".repeat(500);
        let encoded = content_disposition(&long, "i1");
        assert_eq!(
            encoded,
            format!("attachment; filename*=UTF-8''{}", "a".repeat(200))
        );
    }

    #[test]
    fn test_validate_name_accepts_ordinary_names() {
        for name in ["cat.jpg", "2024 Summer", "a", "Ünïcödé.png", "x.tar.gz"] {
            assert!(validate_name(name).is_ok(), "{name}");
        }
    }

    #[test]
    fn test_validate_name_rejects_empty_and_whitespace() {
        for name in ["", " ", "  padded", "padded  "] {
            assert!(validate_name(name).is_err(), "{name:?}");
        }
    }

    #[test]
    fn test_validate_name_rejects_traversal_and_separators() {
        for name in [".", "..", "a/b", "..\\b", "photos/"] {
            assert!(validate_name(name).is_err(), "{name:?}");
        }
    }

    #[test]
    fn test_validate_name_rejects_control_characters() {
        assert!(validate_name("bad\u{0}name").is_err());
        assert!(validate_name("line\nbreak").is_err());
    }

    #[test]
    fn test_validate_name_rejects_overlong_names() {
        let long = "a".repeat(MAX_NAME_LENGTH + 1);
        assert!(validate_name(&long).is_err());
        assert!(validate_name(&"a".repeat(MAX_NAME_LENGTH)).is_ok());
    }
}

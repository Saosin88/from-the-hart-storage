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

#[cfg(test)]
mod tests {
    use super::*;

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

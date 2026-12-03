//! Shape-only UUID validation shared by the URL `owner_id` guard and the SQS
//! S3-key-prefix guard. No `uuid` crate: 36 chars, `8-4-4-4-12` hex, hyphenated.

/// Returns true when `s` is a canonical `8-4-4-4-12` hex UUID of any version.
#[must_use]
pub fn is_valid_uuid(s: &str) -> bool {
    let bytes = s.as_bytes();
    // O(1) reject: a 36-char canonical UUID is the only accepted width.
    if bytes.len() != 36 {
        return false;
    }

    bytes.iter().enumerate().all(|(index, byte)| {
        if matches!(index, 8 | 13 | 18 | 23) {
            *byte == b'-'
        } else {
            byte.is_ascii_hexdigit()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const V4: &str = "550e8400-e29b-41d4-a716-446655440000";

    #[test]
    fn test_is_valid_uuid_v4_is_valid() {
        assert!(is_valid_uuid(V4));
    }

    #[test]
    fn test_is_valid_uuid_other_versions_are_valid() {
        // v1 and v7 — shape-only check accepts any version
        assert!(is_valid_uuid("6ba7b810-9dad-11d1-80b4-00c04fd430c8"));
        assert!(is_valid_uuid("0190b0a0-0000-7000-8000-000000000000"));
    }

    #[test]
    fn test_is_valid_uuid_uppercase_hex_is_valid() {
        assert!(is_valid_uuid("550E8400-E29B-41D4-A716-446655440000"));
        assert!(is_valid_uuid("550e8400-E29B-41d4-A716-446655440000"));
    }

    #[test]
    fn test_is_valid_uuid_empty_is_invalid() {
        assert!(!is_valid_uuid(""));
    }

    #[test]
    fn test_is_valid_uuid_wrong_lengths_are_invalid() {
        let cases = [
            "550e8400-e29b-41d4-a716-44665544000",   // 35
            "550e8400-e29b-41d4-a716-4466554400000", // 37
            "550e8400-e29b-41d4-a716",               // 23
        ];
        for case in cases {
            assert!(!is_valid_uuid(case), "expected invalid for {case:?}");
        }
    }

    #[test]
    fn test_is_valid_uuid_missing_hyphens_is_invalid() {
        assert!(!is_valid_uuid("550e8400e29b41d4a716446655440000"));
    }

    #[test]
    fn test_is_valid_uuid_wrong_hyphen_positions_are_invalid() {
        let cases = [
            "550e840-0e29b-41d4-a716-446655440000",
            "550e8400-e29b-41d4a716-446655440000",
            "-50e8400-e29b-41d4-a716-446655440000",
            "550e8400-e29b-41d4-a716-44665544000-",
        ];
        for case in cases {
            assert!(!is_valid_uuid(case), "expected invalid for {case:?}");
        }
    }

    #[test]
    fn test_is_valid_uuid_non_hex_and_injection_chars_are_invalid() {
        let cases = [
            "550e8400-e29b-41d4-a716-44665544000g",
            "550e8400-e29b-41d4-a716-44665544000#",
            "550e8400-e29b-41d4-a716-44665544000/",
            "550e8400-e29b-41d4-a716-44665544000*",
            "../etc/passwd",
            "..",
            ".",
            " ",
            "550e8400 e29b 41d4 a716 446655440000",
            "550e8400-e29b-41d4-a716-44665544000é",
            "not-a-uuid",
            "FOLDER#photos/",
        ];
        for case in cases {
            assert!(!is_valid_uuid(case), "expected invalid for {case:?}");
        }
    }

    #[test]
    fn test_is_valid_uuid_very_long_input_is_invalid() {
        // length check must reject without scanning the whole input
        let long = "a".repeat(1_000_000);
        assert!(!is_valid_uuid(&long));
    }
}

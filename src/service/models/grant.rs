use serde::{Deserialize, Serialize};

use crate::utils::time;
use uuid::Uuid;

/// Sharing permission from an owner to a recipient, resolved at read time.
/// Endpoints are deferred; the record and its indexes exist so sharing is additive.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Grant {
    pub grant_id: String,
    pub owner_id: String,
    pub recipient_id: String,
    pub scope_type: ScopeType,
    /// `None` for `LIBRARY`; a folder or file `item_id` otherwise.
    pub scope_id: Option<String>,
    pub permission: Permission,
    pub created_date: i64,
}

impl Grant {
    #[must_use]
    pub fn new(
        owner_id: String,
        recipient_id: String,
        scope_type: ScopeType,
        scope_id: Option<String>,
        permission: Permission,
    ) -> Self {
        Self {
            grant_id: Uuid::new_v4().to_string(),
            owner_id,
            recipient_id,
            scope_type,
            scope_id,
            permission,
            created_date: time::now_as_unix_millis(),
        }
    }

    #[must_use]
    pub fn library(owner_id: String, recipient_id: String, permission: Permission) -> Self {
        Self::new(owner_id, recipient_id, ScopeType::Library, None, permission)
    }

    #[must_use]
    pub fn folder(
        owner_id: String,
        recipient_id: String,
        folder_id: String,
        permission: Permission,
    ) -> Self {
        Self::new(
            owner_id,
            recipient_id,
            ScopeType::Folder,
            Some(folder_id),
            permission,
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScopeType {
    Library,
    Folder,
    File,
}

impl ScopeType {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            ScopeType::Library => "LIBRARY",
            ScopeType::Folder => "FOLDER",
            ScopeType::File => "FILE",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "LIBRARY" => Some(ScopeType::Library),
            "FOLDER" => Some(ScopeType::Folder),
            "FILE" => Some(ScopeType::File),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Permission {
    Read,
    ReadWrite,
}

impl Permission {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Permission::Read => "READ",
            Permission::ReadWrite => "READ_WRITE",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "READ" => Some(Permission::Read),
            "READ_WRITE" => Some(Permission::ReadWrite),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::uuid::is_valid_uuid;

    const OWNER: &str = "550e8400-e29b-41d4-a716-446655440000";
    const RECIPIENT: &str = "6ba7b810-9dad-11d1-80b4-00c04fd430c8";

    #[test]
    fn test_library_grant_has_no_scope_id() {
        let grant = Grant::library(OWNER.into(), RECIPIENT.into(), Permission::Read);

        assert_eq!(grant.scope_type, ScopeType::Library);
        assert_eq!(grant.scope_id, None);
        assert_eq!(grant.permission, Permission::Read);
        assert!(is_valid_uuid(&grant.grant_id), "grant_id must be a UUID");
        assert!(grant.created_date > 0);
    }

    #[test]
    fn test_folder_grant_carries_scope_id() {
        let grant = Grant::folder(
            OWNER.into(),
            RECIPIENT.into(),
            "folder-id".into(),
            Permission::ReadWrite,
        );

        assert_eq!(grant.scope_type, ScopeType::Folder);
        assert_eq!(grant.scope_id.as_deref(), Some("folder-id"));
        assert_eq!(grant.permission, Permission::ReadWrite);
    }

    #[test]
    fn test_grant_ids_are_unique() {
        let a = Grant::library(OWNER.into(), RECIPIENT.into(), Permission::Read);
        let b = Grant::library(OWNER.into(), RECIPIENT.into(), Permission::Read);
        assert_ne!(a.grant_id, b.grant_id);
    }

    #[test]
    fn test_scope_and_permission_roundtrip() {
        for scope in [ScopeType::Library, ScopeType::Folder, ScopeType::File] {
            assert_eq!(ScopeType::parse(scope.as_str()), Some(scope));
        }
        for permission in [Permission::Read, Permission::ReadWrite] {
            assert_eq!(Permission::parse(permission.as_str()), Some(permission));
        }
        assert_eq!(ScopeType::parse("ALBUM"), None);
        assert_eq!(Permission::parse("read"), None);
    }

    #[test]
    fn test_grant_serde_roundtrip() {
        let grant = Grant::folder(
            OWNER.into(),
            RECIPIENT.into(),
            "folder-id".into(),
            Permission::Read,
        );
        let json = serde_json::to_string(&grant).unwrap();
        assert_eq!(serde_json::from_str::<Grant>(&json).unwrap(), grant);
    }
}

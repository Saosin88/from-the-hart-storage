use aws_sdk_dynamodb::types::AttributeValue;
use std::collections::HashMap;

use crate::error::StorageError;
use crate::service::models::{
    Grant, Intent, Item, ItemKind, MediaType, Permission, ScopeType, ThumbnailState,
};

/// Largest 13-digit millisecond value — the anchor for inverted date sort keys.
const MAX_SORT_MS: i64 = 9_999_999_999_999;

#[must_use]
pub fn item_pk(item_id: &str) -> String {
    format!("ITEM#{item_id}")
}

#[must_use]
pub fn intent_pk(item_id: &str) -> String {
    format!("INTENT#{item_id}")
}

#[must_use]
pub fn owner_pk(owner_id: &str) -> String {
    format!("OWNER#{owner_id}")
}

#[must_use]
pub fn children_gsi_pk(parent_id: &str) -> String {
    format!("PARENT#{parent_id}")
}

#[must_use]
pub fn media_gsi_pk(owner_id: &str) -> String {
    format!("OWNER#{owner_id}#MEDIA")
}

#[must_use]
pub fn trash_gsi_pk(owner_id: &str) -> String {
    format!("TRASH#{owner_id}")
}

#[must_use]
pub fn shared_with_me_gsi_pk(recipient_id: &str) -> String {
    format!("RECIPIENT#{recipient_id}")
}

/// `{type_rank}#{sort}#{item_id}` — folders first (rank 0, A–Z) then files
/// (rank 1, newest-first via an inverted timestamp).
#[must_use]
pub fn children_gsi_sk(item: &Item) -> String {
    let sort = match item.kind {
        ItemKind::Folder => item.name.clone(),
        ItemKind::File => format!("{:013}", MAX_SORT_MS - item.created_date),
    };
    format!("{}#{}#{}", item.kind.type_rank(), sort, item.item_id)
}

#[must_use]
pub fn media_gsi_sk(item: &Item) -> String {
    format!("{:013}#{}", item.sort_date, item.item_id)
}

#[must_use]
pub fn trash_gsi_sk(item: &Item) -> String {
    format!(
        "{:013}#{}",
        item.trashed_date.unwrap_or(item.created_date),
        item.item_id
    )
}

/// Exclusive upper bound for the expired-trash scan, encoded in the same
/// zero-padded shape as `trash_gsi_sk`. The trailing `#` sorts after any
/// `{cutoff_ms}#{item_id}`, so an item trashed exactly at the cutoff is excluded.
#[must_use]
pub fn trash_expiry_cutoff(cutoff_ms: i64) -> String {
    format!("{cutoff_ms:013}#")
}

#[must_use]
pub fn grant_gsi_sk(grant: &Grant) -> String {
    format!(
        "GRANT#{:013}#{}#{}",
        grant.created_date, grant.owner_id, grant.grant_id
    )
}

#[must_use]
pub fn item_to_dynamo_item(item: &Item) -> HashMap<String, AttributeValue> {
    let mut attrs = HashMap::new();

    attrs.insert("PK".to_string(), s(item_pk(&item.item_id)));
    attrs.insert("SK".to_string(), s("META".to_string()));
    attrs.insert("item_type".to_string(), s("ITEM".to_string()));
    attrs.insert("item_id".to_string(), s(item.item_id.clone()));
    attrs.insert("kind".to_string(), s(item.kind.as_str().to_string()));
    attrs.insert("parent_id".to_string(), s(item.parent_id.clone()));
    attrs.insert("name".to_string(), s(item.name.clone()));
    attrs.insert("owner_id".to_string(), s(item.owner_id.clone()));
    attrs.insert("size_bytes".to_string(), n(item.size_bytes));
    attrs.insert(
        "media_type".to_string(),
        s(item.media_type.as_str().to_string()),
    );
    attrs.insert("content_type".to_string(), s(item.content_type.clone()));
    attrs.insert("created_date".to_string(), n(item.created_date));
    attrs.insert("sort_date".to_string(), n(item.sort_date));
    attrs.insert(
        "thumbnail_state".to_string(),
        s(item.thumbnail_state.as_str().to_string()),
    );
    attrs.insert("trash".to_string(), AttributeValue::Bool(item.trash));

    if let Some(metadata) = &item.media_metadata {
        match serde_json::to_string(metadata) {
            Ok(json) => {
                attrs.insert("media_metadata".to_string(), s(json));
            }
            Err(e) => tracing::warn!(error = %e, "Failed to serialize media metadata"),
        }
    }
    if let Some(trashed_date) = item.trashed_date {
        attrs.insert("trashed_date".to_string(), n(trashed_date));
    }

    // Sparse indexes: live items carry children (+ media when applicable);
    // trashed items carry only the trash key.
    if item.trash {
        attrs.insert("GSI4PK".to_string(), s(trash_gsi_pk(&item.owner_id)));
        attrs.insert("GSI4SK".to_string(), s(trash_gsi_sk(item)));
    } else {
        attrs.insert("GSI1PK".to_string(), s(children_gsi_pk(&item.parent_id)));
        attrs.insert("GSI1SK".to_string(), s(children_gsi_sk(item)));
        if item.is_media() {
            attrs.insert("GSI2PK".to_string(), s(media_gsi_pk(&item.owner_id)));
            attrs.insert("GSI2SK".to_string(), s(media_gsi_sk(item)));
        }
    }

    attrs
}

fn required_str(
    attrs: &HashMap<String, AttributeValue>,
    key: &str,
) -> Result<String, StorageError> {
    attrs
        .get(key)
        .and_then(|value| value.as_s().ok())
        .cloned()
        .ok_or_else(|| StorageError::DynamoDb {
            context: format!("Missing required attribute '{key}'"),
            source: None,
        })
}

fn optional_str(attrs: &HashMap<String, AttributeValue>, key: &str) -> Option<String> {
    attrs.get(key).and_then(|value| value.as_s().ok()).cloned()
}

fn optional_i64(attrs: &HashMap<String, AttributeValue>, key: &str) -> Option<i64> {
    attrs
        .get(key)
        .and_then(|value| value.as_n().ok())
        .and_then(|value| value.parse::<i64>().ok())
}

fn required_i64(attrs: &HashMap<String, AttributeValue>, key: &str) -> Result<i64, StorageError> {
    optional_i64(attrs, key).ok_or_else(|| StorageError::DynamoDb {
        context: format!("Missing required numeric attribute '{key}'"),
        source: None,
    })
}

fn optional_bool(attrs: &HashMap<String, AttributeValue>, key: &str) -> Option<bool> {
    attrs
        .get(key)
        .and_then(|value| value.as_bool().ok())
        .copied()
}

pub fn dynamo_item_to_item(attrs: &HashMap<String, AttributeValue>) -> Result<Item, StorageError> {
    let kind =
        ItemKind::parse(&required_str(attrs, "kind")?).ok_or_else(|| StorageError::DynamoDb {
            context: "Invalid 'kind' attribute".to_string(),
            source: None,
        })?;
    let created_date = required_i64(attrs, "created_date")?;

    let media_metadata = match optional_str(attrs, "media_metadata") {
        Some(json) => serde_json::from_str(&json).map_err(|e| StorageError::DynamoDb {
            context: "Invalid 'media_metadata' JSON".to_string(),
            source: Some(e.into()),
        })?,
        None => None,
    };

    Ok(Item {
        item_id: required_str(attrs, "item_id")?,
        kind,
        parent_id: optional_str(attrs, "parent_id").unwrap_or_default(),
        name: required_str(attrs, "name")?,
        owner_id: required_str(attrs, "owner_id")?,
        size_bytes: optional_i64(attrs, "size_bytes").unwrap_or(0),
        media_type: MediaType::parse(
            &optional_str(attrs, "media_type").unwrap_or_else(|| "Unknown".to_string()),
        ),
        content_type: optional_str(attrs, "content_type").unwrap_or_default(),
        created_date,
        sort_date: optional_i64(attrs, "sort_date").unwrap_or(created_date),
        media_metadata,
        thumbnail_state: optional_str(attrs, "thumbnail_state")
            .map_or(ThumbnailState::None, |state| ThumbnailState::parse(&state)),
        trash: optional_bool(attrs, "trash").unwrap_or(false),
        trashed_date: optional_i64(attrs, "trashed_date"),
    })
}

#[must_use]
pub fn grant_to_dynamo_item(grant: &Grant) -> HashMap<String, AttributeValue> {
    let mut attrs = HashMap::new();

    attrs.insert("PK".to_string(), s(owner_pk(&grant.owner_id)));
    attrs.insert("SK".to_string(), s(format!("GRANT#{}", grant.grant_id)));
    attrs.insert("item_type".to_string(), s("GRANT".to_string()));
    attrs.insert("grant_id".to_string(), s(grant.grant_id.clone()));
    attrs.insert("owner_id".to_string(), s(grant.owner_id.clone()));
    attrs.insert("recipient_id".to_string(), s(grant.recipient_id.clone()));
    attrs.insert(
        "scope_type".to_string(),
        s(grant.scope_type.as_str().to_string()),
    );
    if let Some(scope_id) = &grant.scope_id {
        attrs.insert("scope_id".to_string(), s(scope_id.clone()));
    }
    attrs.insert(
        "permission".to_string(),
        s(grant.permission.as_str().to_string()),
    );
    attrs.insert("created_date".to_string(), n(grant.created_date));
    attrs.insert(
        "GSI3PK".to_string(),
        s(shared_with_me_gsi_pk(&grant.recipient_id)),
    );
    attrs.insert("GSI3SK".to_string(), s(grant_gsi_sk(grant)));

    attrs
}

pub fn dynamo_item_to_grant(
    attrs: &HashMap<String, AttributeValue>,
) -> Result<Grant, StorageError> {
    let scope_type = ScopeType::parse(&required_str(attrs, "scope_type")?).ok_or_else(|| {
        StorageError::DynamoDb {
            context: "Invalid 'scope_type' attribute".to_string(),
            source: None,
        }
    })?;
    let permission = Permission::parse(&required_str(attrs, "permission")?).ok_or_else(|| {
        StorageError::DynamoDb {
            context: "Invalid 'permission' attribute".to_string(),
            source: None,
        }
    })?;

    Ok(Grant {
        grant_id: required_str(attrs, "grant_id")?,
        owner_id: required_str(attrs, "owner_id")?,
        recipient_id: required_str(attrs, "recipient_id")?,
        scope_type,
        scope_id: optional_str(attrs, "scope_id"),
        permission,
        created_date: required_i64(attrs, "created_date")?,
    })
}

#[must_use]
pub fn intent_to_dynamo_item(intent: &Intent) -> HashMap<String, AttributeValue> {
    let mut attrs = HashMap::new();

    attrs.insert("PK".to_string(), s(intent_pk(&intent.item_id)));
    attrs.insert("SK".to_string(), s("META".to_string()));
    attrs.insert("item_type".to_string(), s("INTENT".to_string()));
    attrs.insert("item_id".to_string(), s(intent.item_id.clone()));
    attrs.insert("owner_id".to_string(), s(intent.owner_id.clone()));
    attrs.insert("parent_id".to_string(), s(intent.parent_id.clone()));
    attrs.insert("name".to_string(), s(intent.name.clone()));
    attrs.insert("content_type".to_string(), s(intent.content_type.clone()));
    if !intent.correlation_id.is_empty() {
        attrs.insert(
            "correlation_id".to_string(),
            s(intent.correlation_id.clone()),
        );
    }
    if let Some(principal_id) = &intent.principal_id {
        attrs.insert("principal_id".to_string(), s(principal_id.clone()));
    }
    attrs.insert("ttl".to_string(), n(intent.ttl));

    attrs
}

pub fn dynamo_item_to_intent(
    attrs: &HashMap<String, AttributeValue>,
) -> Result<Intent, StorageError> {
    Ok(Intent {
        item_id: required_str(attrs, "item_id")?,
        owner_id: required_str(attrs, "owner_id")?,
        parent_id: required_str(attrs, "parent_id")?,
        name: required_str(attrs, "name")?,
        content_type: required_str(attrs, "content_type")?,
        correlation_id: optional_str(attrs, "correlation_id").unwrap_or_default(),
        principal_id: optional_str(attrs, "principal_id"),
        ttl: required_i64(attrs, "ttl")?,
    })
}

#[must_use]
pub fn dynamo_key_to_json(key: &HashMap<String, AttributeValue>) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    for (k, v) in key {
        map.insert(k.clone(), attribute_value_to_json(v));
    }
    serde_json::Value::Object(map)
}

pub fn json_to_dynamo_key(
    json: &serde_json::Value,
) -> Result<HashMap<String, AttributeValue>, anyhow::Error> {
    if let serde_json::Value::Object(map) = json {
        let mut key = HashMap::new();
        for (k, v) in map {
            key.insert(k.clone(), json_to_attribute_value(v)?);
        }
        Ok(key)
    } else {
        Err(anyhow::anyhow!("Invalid cursor JSON format"))
    }
}

fn attribute_value_to_json(av: &AttributeValue) -> serde_json::Value {
    match av {
        AttributeValue::S(value) => serde_json::Value::String(value.clone()),
        // Numbers stay strings to avoid f64 precision loss on 13-digit dates.
        AttributeValue::N(value) => serde_json::Value::String(value.clone()),
        AttributeValue::Bool(value) => serde_json::Value::Bool(*value),
        AttributeValue::Null(_) => serde_json::Value::Null,
        AttributeValue::M(map) => {
            let mut object = serde_json::Map::new();
            for (k, v) in map {
                object.insert(k.clone(), attribute_value_to_json(v));
            }
            serde_json::Value::Object(object)
        }
        AttributeValue::L(list) => {
            serde_json::Value::Array(list.iter().map(attribute_value_to_json).collect())
        }
        _ => serde_json::Value::Null,
    }
}

fn json_to_attribute_value(json: &serde_json::Value) -> Result<AttributeValue, anyhow::Error> {
    match json {
        serde_json::Value::String(value) => Ok(AttributeValue::S(value.clone())),
        serde_json::Value::Bool(value) => Ok(AttributeValue::Bool(*value)),
        serde_json::Value::Null => Ok(AttributeValue::Null(true)),
        serde_json::Value::Object(map) => {
            let mut attributes = HashMap::new();
            for (k, v) in map {
                attributes.insert(k.clone(), json_to_attribute_value(v)?);
            }
            Ok(AttributeValue::M(attributes))
        }
        serde_json::Value::Array(list) => {
            let mut values = Vec::new();
            for v in list {
                values.push(json_to_attribute_value(v)?);
            }
            Ok(AttributeValue::L(values))
        }
        serde_json::Value::Number(value) => Ok(AttributeValue::N(value.to_string())),
    }
}

fn s(value: String) -> AttributeValue {
    AttributeValue::S(value)
}

fn n(value: i64) -> AttributeValue {
    AttributeValue::N(value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::models::metadata::tests::MetadataFixture;

    const OWNER: &str = "550e8400-e29b-41d4-a716-446655440000";
    const RECIPIENT: &str = "6ba7b810-9dad-11d1-80b4-00c04fd430c8";

    fn file_item(content_type: &str, name: &str) -> Item {
        Item::new_file(
            "i1".into(),
            "f1".into(),
            name.into(),
            OWNER.into(),
            content_type.into(),
            1024,
        )
    }

    #[test]
    fn test_file_item_roundtrip_preserves_metadata() {
        let mut item = file_item("image/jpeg", "cat.jpg");
        item.media_metadata = Some(MetadataFixture::image());
        item.thumbnail_state = ThumbnailState::Ready;
        item.sort_date = 1_600_000_000_000;

        let attrs = item_to_dynamo_item(&item);
        assert_eq!(attrs["PK"].as_s().unwrap(), "ITEM#i1");
        assert_eq!(attrs["SK"].as_s().unwrap(), "META");
        assert_eq!(attrs["item_type"].as_s().unwrap(), "ITEM");

        let result = dynamo_item_to_item(&attrs).unwrap();
        assert_eq!(result, item);
    }

    #[test]
    fn test_folder_item_roundtrip_has_no_media_keys() {
        let folder = Item::new_folder(
            "f1".into(),
            Item::root_parent_id(OWNER),
            "photos".into(),
            OWNER.into(),
        );

        let attrs = item_to_dynamo_item(&folder);
        assert!(!attrs.contains_key("GSI2PK"), "folders are not media");
        assert_eq!(
            dynamo_item_to_item(&attrs).unwrap(),
            folder,
            "folders round-trip"
        );
    }

    #[test]
    fn test_children_gsi_key_sorts_folders_first() {
        let folder = Item::new_folder("f1".into(), "root".into(), "zebra".into(), OWNER.into());
        let mut file = file_item("image/jpeg", "a.jpg");
        file.created_date = 1_000;

        let folder_sk = children_gsi_sk(&folder);
        let file_sk = children_gsi_sk(&file);

        assert!(folder_sk.starts_with("0#zebra#"), "{folder_sk}");
        assert!(file_sk.starts_with('1'), "{file_sk}");
        assert!(folder_sk < file_sk, "rank 0 sorts before rank 1");
    }

    #[test]
    fn test_children_gsi_key_inverts_created_date_for_files() {
        let mut newer = file_item("image/jpeg", "new.jpg");
        newer.item_id = "new".into();
        newer.created_date = 2_000;
        let mut older = file_item("image/jpeg", "old.jpg");
        older.item_id = "old".into();
        older.created_date = 1_000;

        // Ascending scan must yield newest-first: older gets the larger SK.
        assert!(children_gsi_sk(&newer) < children_gsi_sk(&older));

        let newer_sk = children_gsi_sk(&newer);
        let inverted = newer_sk.split('#').nth(1).unwrap();
        assert_eq!(inverted.len(), 13, "sort key must be zero-padded");
    }

    #[test]
    fn test_media_keys_only_for_images_and_videos() {
        for (content_type, has_media) in [
            ("image/png", true),
            ("video/mp4", true),
            ("audio/mpeg", false),
            ("application/pdf", false),
        ] {
            let attrs = item_to_dynamo_item(&file_item(content_type, "x"));
            assert_eq!(attrs.contains_key("GSI2PK"), has_media, "{content_type}");
        }
    }

    #[test]
    fn test_media_and_trash_gsi_keys_are_zero_padded() {
        let mut item = file_item("image/png", "x.png");
        item.sort_date = 1_700_000_000_000;
        item.trashed_date = Some(1_700_000_000_001);

        let attrs = item_to_dynamo_item(&item);
        assert_eq!(
            attrs["GSI2PK"].as_s().unwrap(),
            &format!("OWNER#{OWNER}#MEDIA")
        );
        assert_eq!(attrs["GSI2SK"].as_s().unwrap(), "1700000000000#i1");

        let trashed = Item {
            trash: true,
            ..item
        };
        let attrs = item_to_dynamo_item(&trashed);
        assert_eq!(attrs["GSI4PK"].as_s().unwrap(), &format!("TRASH#{OWNER}"));
        assert_eq!(attrs["GSI4SK"].as_s().unwrap(), "1700000000001#i1");
    }

    #[test]
    fn test_trashed_item_drops_children_and_media_keys() {
        let trashed = Item {
            trash: true,
            trashed_date: Some(1_700_000_000_000),
            ..file_item("image/png", "x.png")
        };

        let attrs = item_to_dynamo_item(&trashed);
        assert!(!attrs.contains_key("GSI1PK"), "trashed items leave browse");
        assert!(
            !attrs.contains_key("GSI2PK"),
            "trashed items leave timeline"
        );
        assert!(attrs.contains_key("GSI4PK"));
    }

    #[test]
    fn test_trashed_item_carries_no_ttl() {
        let trashed = Item {
            trash: true,
            trashed_date: Some(1_700_000_000_000),
            ..file_item("image/png", "x.png")
        };

        let attrs = item_to_dynamo_item(&trashed);

        assert!(
            !attrs.contains_key("ttl"),
            "DynamoDB TTL owns INTENTs only; the sweeper owns trashed ITEMs"
        );
        assert_eq!(
            dynamo_item_to_item(&attrs).unwrap().trashed_date,
            Some(1_700_000_000_000)
        );
    }

    #[test]
    fn test_live_item_has_no_trash_keys() {
        let attrs = item_to_dynamo_item(&file_item("image/png", "x.png"));
        assert!(!attrs.contains_key("GSI4PK"));
        assert!(!attrs.contains_key("ttl"));
        assert!(!attrs.contains_key("trashed_date"));
    }

    #[test]
    fn test_thumbnail_state_roundtrips_through_dynamo() {
        for state in [
            ThumbnailState::Pending,
            ThumbnailState::Ready,
            ThumbnailState::None,
        ] {
            let mut item = file_item("image/png", "x.png");
            item.thumbnail_state = state;

            let attrs = item_to_dynamo_item(&item);
            assert_eq!(attrs["thumbnail_state"].as_s().unwrap(), state.as_str());
            assert_eq!(dynamo_item_to_item(&attrs).unwrap().thumbnail_state, state);
        }
    }

    #[test]
    fn test_absent_or_unknown_thumbnail_state_reads_as_none() {
        let mut attrs = item_to_dynamo_item(&file_item("image/png", "x.png"));

        attrs.remove("thumbnail_state");
        assert_eq!(
            dynamo_item_to_item(&attrs).unwrap().thumbnail_state,
            ThumbnailState::None
        );

        attrs.insert("thumbnail_state".into(), s("BOGUS".into()));
        assert_eq!(
            dynamo_item_to_item(&attrs).unwrap().thumbnail_state,
            ThumbnailState::None
        );
    }

    #[test]
    fn test_missing_required_attribute_is_an_error() {
        let mut attrs = item_to_dynamo_item(&file_item("image/png", "x.png"));
        attrs.remove("name");

        let error = dynamo_item_to_item(&attrs).unwrap_err();
        assert!(matches!(error, StorageError::DynamoDb { .. }));
    }

    #[test]
    fn test_grant_roundtrip_library_scope() {
        let grant = Grant::library(OWNER.into(), RECIPIENT.into(), Permission::ReadWrite);
        let attrs = grant_to_dynamo_item(&grant);

        assert_eq!(attrs["PK"].as_s().unwrap(), &format!("OWNER#{OWNER}"));
        assert_eq!(
            attrs["SK"].as_s().unwrap(),
            &format!("GRANT#{}", grant.grant_id)
        );
        assert_eq!(
            attrs["GSI3PK"].as_s().unwrap(),
            &format!("RECIPIENT#{RECIPIENT}")
        );
        assert!(!attrs.contains_key("scope_id"), "library scope has no id");
        assert_eq!(dynamo_item_to_grant(&attrs).unwrap(), grant);
    }

    #[test]
    fn test_grant_roundtrip_folder_scope() {
        let grant = Grant::folder(
            OWNER.into(),
            RECIPIENT.into(),
            "folder-1".into(),
            Permission::Read,
        );
        let attrs = grant_to_dynamo_item(&grant);
        assert_eq!(attrs["scope_id"].as_s().unwrap(), "folder-1");
        assert_eq!(dynamo_item_to_grant(&attrs).unwrap(), grant);
    }

    #[test]
    fn test_intent_roundtrip() {
        let intent = Intent::new(
            "i1".into(),
            OWNER.into(),
            "f1".into(),
            "cat.jpg".into(),
            "image/jpeg".into(),
        )
        .with_trace("cid-1", Some("principal-1".into()));
        let attrs = intent_to_dynamo_item(&intent);

        assert_eq!(attrs["PK"].as_s().unwrap(), "INTENT#i1");
        assert!(attrs.contains_key("ttl"));
        assert_eq!(attrs["correlation_id"].as_s().unwrap(), "cid-1");
        assert_eq!(attrs["principal_id"].as_s().unwrap(), "principal-1");
        assert_eq!(dynamo_item_to_intent(&attrs).unwrap(), intent);
    }

    #[test]
    fn test_intent_without_trace_fields_roundtrips() {
        let intent = Intent::new(
            "i2".into(),
            OWNER.into(),
            "f1".into(),
            "dog.jpg".into(),
            "image/jpeg".into(),
        );
        let attrs = intent_to_dynamo_item(&intent);
        assert!(!attrs.contains_key("correlation_id"));
        assert!(!attrs.contains_key("principal_id"));
        let read = dynamo_item_to_intent(&attrs).unwrap();
        assert!(read.correlation_id.is_empty());
        assert_eq!(read.principal_id, None);
    }

    #[test]
    fn test_trash_expiry_cutoff_excludes_items_trashed_exactly_at_the_cutoff() {
        let cutoff_ms = 1_700_000_000_000i64;
        let cutoff = trash_expiry_cutoff(cutoff_ms);

        let expired = Item {
            trash: true,
            trashed_date: Some(cutoff_ms - 1),
            ..file_item("image/png", "x.png")
        };
        let boundary = Item {
            trash: true,
            trashed_date: Some(cutoff_ms),
            ..file_item("image/png", "x.png")
        };
        let recent = Item {
            trash: true,
            trashed_date: Some(cutoff_ms + 1),
            ..file_item("image/png", "x.png")
        };

        assert_eq!(cutoff, "1700000000000#");
        assert!(trash_gsi_sk(&expired) < cutoff, "past the 30-day window");
        assert!(
            trash_gsi_sk(&boundary) >= cutoff,
            "exactly at the cutoff is still inside the window"
        );
        assert!(trash_gsi_sk(&recent) >= cutoff);
    }

    #[test]
    fn test_cursor_key_roundtrip() {
        let mut key = HashMap::new();
        key.insert("PK".to_string(), s("ITEM#i1".into()));
        key.insert("SK".to_string(), s("META".into()));
        key.insert("GSI1SK".to_string(), s("1#0000000001000#i1".into()));

        let json = dynamo_key_to_json(&key);
        let result = json_to_dynamo_key(&json).unwrap();

        assert_eq!(key, result);
    }
}

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// One item that could not be purged; the rest of the batch still completes.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PurgeFailureData {
    pub item_id: String,
    pub error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PurgeData {
    pub deleted: usize,
    pub failed: Vec<PurgeFailureData>,
    /// `true` when more trashed items remain; call again until it is `false`.
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RestoreData {
    pub restored: usize,
    pub failed: Vec<PurgeFailureData>,
    /// `true` when more trashed items remain; call again until it is `false`.
    pub truncated: bool,
}

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

use crate::domain::{Fingerprint, SourceMetadata, SubscriptionRecord};

#[derive(Clone, Debug, Default)]
pub struct CreateOptions {
    pub id: Option<Uuid>,
    pub fragment_id: Option<Uuid>,
    pub title: String,
    pub folder: Option<String>,
    pub tags: Vec<String>,
    pub language: String,
    pub source_language: Option<String>,
    pub fragment_title: Option<String>,
    /// Names the managed file, which is otherwise named after `title`.
    pub file_title: Option<String>,
    /// Marks the fragment as following a remote file that `content` came from.
    pub subscription: Option<SubscriptionRecord>,
    pub content: String,
    pub note: Option<String>,
    pub readme: Option<String>,
    pub pinned: bool,
    pub locked: bool,
    pub created_at: Option<String>,
    pub source: Option<SourceMetadata>,
}

#[derive(Clone, Debug, Default)]
pub struct EditOptions {
    pub title: Option<String>,
    pub folder: Option<String>,
    pub tags: Option<Vec<String>>,
    pub pinned: Option<bool>,
    pub locked: Option<bool>,
    pub fragment_selector: Option<String>,
    pub fragment_title: Option<String>,
    pub language: Option<String>,
    pub content: Option<String>,
    pub note: Option<Option<String>>,
    pub readme: Option<Option<String>>,
    pub if_hash: Option<Fingerprint>,
    pub force: bool,
}

#[derive(Clone, Debug, Default)]
pub struct FragmentAddOptions {
    pub id: Option<Uuid>,
    pub title: String,
    pub language: String,
    pub source_language: Option<String>,
    pub content: String,
    pub note: Option<String>,
    pub if_hash: Option<Fingerprint>,
    pub force: bool,
}

#[derive(Clone, Debug, Default)]
pub struct FragmentEditOptions {
    pub title: Option<String>,
    pub language: Option<String>,
    pub content: Option<String>,
    pub note: Option<Option<String>>,
    pub if_hash: Option<Fingerprint>,
    pub force: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct DoctorReport {
    pub checked: usize,
    /// Trash entries that had both `trash.toml` and `package/` and were
    /// therefore validated; malformed entries are counted in `errors` instead.
    pub checked_trash: usize,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub pending_transactions: Vec<String>,
    pub repaired: Vec<String>,
    pub ok: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct TrashEntry {
    pub entry_id: String,
    pub deleted_at: String,
    pub original_path: String,
    pub snippet_id: Uuid,
    pub title: String,
    pub package_path: PathBuf,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct TrashMetadata {
    pub(crate) schema_version: u32,
    pub(crate) entry_id: String,
    pub(crate) deleted_at: String,
    pub(crate) original_path: String,
    #[serde(flatten)]
    pub(crate) extra: toml::Table,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct TransactionState {
    pub(crate) schema_version: u32,
    pub(crate) operation: String,
    pub(crate) original_path: String,
    pub(crate) target_path: String,
    #[serde(flatten)]
    pub(crate) extra: toml::Table,
}

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

pub const FORMAT_NAME: &str = "snip-library";
pub const SCHEMA_VERSION: u32 = 1;

/// Display name for snippets that live at the library root with no folder.
/// Every surface (CLI output, HTML preview, TUI) uses this one label.
pub const UNCATEGORIZED: &str = "Uncategorized";

/// Human-facing folder name: the folder path itself, or [`UNCATEGORIZED`] at the root.
pub fn folder_label(folder: &str) -> &str {
    if folder.is_empty() {
        UNCATEGORIZED
    } else {
        folder
    }
}

/// RFC 3339 to whole-second precision for the compact read shapes. Input that
/// does not parse is preserved rather than dropped from otherwise valid output.
pub fn timestamp_seconds(value: Option<&str>) -> Option<String> {
    value.map(|value| {
        OffsetDateTime::parse(value, &Rfc3339)
            .ok()
            .and_then(|timestamp| timestamp.replace_nanosecond(0).ok())
            .and_then(|timestamp| timestamp.format(&Rfc3339).ok())
            .unwrap_or_else(|| value.to_owned())
    })
}

/// A folder restriction shared by `snip list`, `snip search`, and the TUI sidebar,
/// so "in folder X" means the same thing on every surface.
///
/// Descendants are included by default because that is how folders read to a
/// person: picking `Code` in the sidebar shows what is in `Code/Rust` too. Pass
/// [`FolderFilter::exact`] for the narrower "directly in this folder" question.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FolderFilter<'a> {
    pub path: &'a str,
    pub include_descendants: bool,
}

impl<'a> FolderFilter<'a> {
    pub fn recursive(path: &'a str) -> Self {
        Self {
            path,
            include_descendants: true,
        }
    }

    pub fn exact(path: &'a str) -> Self {
        Self {
            path,
            include_descendants: false,
        }
    }

    pub fn new(path: &'a str, include_descendants: bool) -> Self {
        Self {
            path,
            include_descendants,
        }
    }

    /// Matching is case-insensitive. An empty path means the library root
    /// (`Uncategorized`) and never matches descendants — otherwise it would
    /// silently select the entire library.
    pub fn matches(&self, folder: &str) -> bool {
        if self.path.is_empty() {
            return folder.is_empty();
        }
        if self.path.is_ascii() && folder.is_ascii() {
            if folder.eq_ignore_ascii_case(self.path) {
                return true;
            }
            if !self.include_descendants {
                return false;
            }
            return folder.len() > self.path.len()
                && folder.as_bytes()[self.path.len()] == b'/'
                && folder.as_bytes()[..self.path.len()].eq_ignore_ascii_case(self.path.as_bytes());
        }
        let filter = self.path.to_lowercase();
        let candidate = folder.to_lowercase();
        if candidate == filter {
            return true;
        }
        if !self.include_descendants || filter.is_empty() {
            return false;
        }
        candidate
            .strip_prefix(&filter)
            .is_some_and(|rest| rest.starts_with('/'))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LibraryManifest {
    pub format: String,
    pub schema_version: u32,
    pub id: Uuid,
    pub name: String,
    pub created_at: String,
    #[serde(flatten)]
    pub extra: toml::Table,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TagDefinition {
    pub id: Uuid,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    #[serde(flatten)]
    pub extra: toml::Table,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TagRegistry {
    pub schema_version: u32,
    #[serde(default)]
    pub tags: Vec<TagDefinition>,
    #[serde(flatten)]
    pub extra: toml::Table,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SourceMetadata {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_at: Option<String>,
    #[serde(flatten)]
    pub extra: toml::Table,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RemoteRecord {
    pub kind: String,
    pub host: String,
    pub id: String,
    pub url: String,
    #[serde(default)]
    pub public: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub include_notes: bool,
    #[serde(default = "default_true")]
    pub include_readme: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pushed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pushed_digest: Option<String>,
    #[serde(flatten)]
    pub extra: toml::Table,
}

fn default_true() -> bool {
    true
}

/// When a subscribed fragment follows its upstream.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateRule {
    /// Only an explicit pull contacts the upstream.
    Manual,
    /// Report that an update is available without writing it.
    #[default]
    Check,
    /// Write upstream changes as soon as they are seen.
    Apply,
}

/// Accepted [`UpdateRule`] names, for error messages.
pub const UPDATE_RULE_VALUES: &str = "manual, check, or apply";

impl UpdateRule {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Check => "check",
            Self::Apply => "apply",
        }
    }
}

impl std::str::FromStr for UpdateRule {
    type Err = ();

    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        match value {
            "manual" => Ok(Self::Manual),
            "check" => Ok(Self::Check),
            "apply" => Ok(Self::Apply),
            _ => Err(()),
        }
    }
}

/// Marks a fragment whose content follows a remote text file.
///
/// Missing strings load as empty, and `update` stays a string, so a damaged or
/// newer record never hides the snippet; writers and doctor validate it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SubscriptionRecord {
    #[serde(default)]
    pub url: String,
    /// BLAKE3 of the exact fragment bytes last written from upstream.
    #[serde(default)]
    pub digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<String>,
    #[serde(flatten)]
    pub extra: toml::Table,
}

impl SubscriptionRecord {
    /// This record's own rule. `None` means it follows the configuration, which
    /// is also how an unrecognized value reads.
    pub fn rule(&self) -> Option<UpdateRule> {
        self.update.as_deref().and_then(|value| value.parse().ok())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FragmentManifest {
    pub id: Uuid,
    pub title: String,
    pub language: String,
    pub file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription: Option<SubscriptionRecord>,
    #[serde(flatten)]
    pub extra: toml::Table,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SnippetManifest {
    pub schema_version: u32,
    pub id: Uuid,
    pub title: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub locked: bool,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<SourceMetadata>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remotes: Vec<RemoteRecord>,
    pub fragments: Vec<FragmentManifest>,
    #[serde(flatten)]
    pub extra: toml::Table,
}

impl SnippetManifest {
    /// The subscribed fragment's zero-based index and its record. Valid
    /// snippets have at most one; the first wins otherwise.
    pub fn subscribed_fragment(&self) -> Option<(usize, &SubscriptionRecord)> {
        self.fragments
            .iter()
            .enumerate()
            .find_map(|(index, fragment)| Some((index, fragment.subscription.as_ref()?)))
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Fingerprint(pub String);

impl Fingerprint {
    /// Shortest `--if-hash` value accepted; the 16-character form is what brief
    /// listings print.
    pub const MIN_EXPECTED_LEN: usize = 16;
    pub const SHORT_LEN: usize = 16;

    /// Parse a user-supplied `--if-hash`: lowercase hex, 16 to 64 characters.
    pub fn expected(value: &str) -> crate::error::Result<Self> {
        let value = value.trim().to_ascii_lowercase();
        let valid = (Self::MIN_EXPECTED_LEN..=64).contains(&value.len())
            && value.bytes().all(|byte| byte.is_ascii_hexdigit());
        if !valid {
            return Err(crate::error::SnipError::usage(
                "--if-hash needs at least 16 hex characters of the fingerprint",
            ));
        }
        Ok(Self(value))
    }

    /// The 16-character prefix printed by brief outputs.
    pub fn short(&self) -> &str {
        &self.0[..Self::SHORT_LEN.min(self.0.len())]
    }
}

impl std::fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Fragment {
    #[serde(flatten)]
    pub manifest: FragmentManifest,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_content: Option<String>,
    pub absolute_path: PathBuf,
}

impl std::ops::Deref for Fragment {
    type Target = FragmentManifest;

    fn deref(&self) -> &Self::Target {
        &self.manifest
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Snippet {
    #[serde(flatten)]
    pub manifest: SnippetManifest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub readme: Option<String>,
    pub folder: String,
    pub package_path: PathBuf,
    pub modified_at: Option<String>,
    pub fingerprint: Fingerprint,
    pub loaded_fragments: Vec<Fragment>,
}

impl Snippet {
    /// README + every fragment's content + every note, in UTF-8 bytes: what a
    /// full read of the snippet costs in text.
    pub fn content_bytes(&self) -> usize {
        self.readme.as_ref().map_or(0, String::len)
            + self
                .loaded_fragments
                .iter()
                .map(|fragment| {
                    fragment.content.len() + fragment.note_content.as_ref().map_or(0, String::len)
                })
                .sum::<usize>()
    }

    /// Distinct fragment languages, in fragment order.
    pub fn languages(&self) -> Vec<String> {
        let mut languages: Vec<String> = Vec::new();
        for fragment in &self.loaded_fragments {
            if !languages.contains(&fragment.language) {
                languages.push(fragment.language.clone());
            }
        }
        languages
    }
}

impl std::ops::Deref for Snippet {
    type Target = SnippetManifest;

    fn deref(&self) -> &Self::Target {
        &self.manifest
    }
}

#[derive(Debug)]
struct CatalogIndex {
    by_id: HashMap<Uuid, usize>,
    sorted_ids: Vec<u128>,
}

impl CatalogIndex {
    fn build(snippets: &[Snippet]) -> Self {
        let mut by_id = HashMap::with_capacity(snippets.len());
        for (pos, snippet) in snippets.iter().enumerate() {
            by_id.entry(snippet.id).or_insert(pos);
        }
        let sorted_ids =
            build_sorted_ids(snippets.iter().map(|snippet| snippet.id), snippets.len());
        Self { by_id, sorted_ids }
    }
}

pub(crate) fn build_sorted_ids(ids: impl Iterator<Item = Uuid>, capacity: usize) -> Vec<u128> {
    let mut sorted_ids = Vec::with_capacity(capacity);
    sorted_ids.extend(ids.map(|id| id.as_u128()));
    sorted_ids.sort_unstable();
    sorted_ids.dedup();
    sorted_ids
}

pub(crate) fn citation_prefix_from_neighbors(
    pred: Option<u128>,
    succ: Option<u128>,
    id: Uuid,
) -> String {
    let own = id.as_u128();
    let shared = [pred, succ]
        .into_iter()
        .flatten()
        .map(|other| ((own ^ other).leading_zeros() / 4) as usize)
        .max()
        .unwrap_or(0);
    let length = (shared + 1).clamp(8, 32);
    let mut buf = [0u8; 32];
    id.simple().encode_lower(&mut buf)[..length].to_owned()
}

pub(crate) fn citation_prefix_from_sorted_ids(sorted_ids: &[u128], id: Uuid) -> String {
    let own = id.as_u128();
    let (pred, succ) = match sorted_ids.binary_search(&own) {
        Ok(pos) => (
            pos.checked_sub(1).map(|index| sorted_ids[index]),
            sorted_ids.get(pos + 1).copied(),
        ),
        Err(insert) => (
            insert.checked_sub(1).map(|index| sorted_ids[index]),
            sorted_ids.get(insert).copied(),
        ),
    };
    citation_prefix_from_neighbors(pred, succ, id)
}

#[derive(Debug, Default)]
struct LazyCatalogIndex(OnceLock<CatalogIndex>);

impl Clone for LazyCatalogIndex {
    fn clone(&self) -> Self {
        Self::default()
    }
}

#[derive(Debug, Default)]
struct LazySortedIds(OnceLock<Vec<u128>>);

impl Clone for LazySortedIds {
    fn clone(&self) -> Self {
        Self::default()
    }
}

#[derive(Debug, Default)]
struct LazyTrigramIndex(Option<Arc<crate::cache::TrigramIndex>>);

impl Clone for LazyTrigramIndex {
    fn clone(&self) -> Self {
        Self(None)
    }
}

/// Lightweight per-snippet metadata without fragment or README bodies.
#[derive(Clone, Debug)]
pub struct SnippetMeta {
    pub id: Uuid,
    pub title: String,
    pub folder: String,
    pub tags: Vec<String>,
    pub pinned: bool,
    pub locked: bool,
    pub created_at: String,
    pub modified_at: Option<String>,
    pub fingerprint: Fingerprint,
    pub fragments: usize,
    pub content_bytes: usize,
    /// A fragment's content follows a remote file.
    pub subscribed: bool,
    pub package_path: PathBuf,
}

/// Metadata-only view of a library catalog used by listing and info commands
/// without reading or decoding snippet content blobs.
#[derive(Clone, Debug)]
pub struct MetadataCatalog {
    pub library: LibraryManifest,
    pub root: PathBuf,
    pub snippets: Vec<SnippetMeta>,
    pub folders: Vec<String>,
    pub tags: Vec<String>,
    sorted_ids: LazySortedIds,
}

impl MetadataCatalog {
    pub fn new(
        library: LibraryManifest,
        root: PathBuf,
        snippets: Vec<SnippetMeta>,
        folders: Vec<String>,
        tags: Vec<String>,
    ) -> Self {
        Self {
            library,
            root,
            snippets,
            folders,
            tags,
            sorted_ids: LazySortedIds::default(),
        }
    }

    pub fn from_snapshot(snapshot: CatalogSnapshot) -> Self {
        let snippets = snapshot
            .snippets
            .into_iter()
            .map(|snippet| {
                let content_bytes = snippet.content_bytes();
                let fragments = snippet.loaded_fragments.len();
                let subscribed = snippet.subscribed_fragment().is_some();
                SnippetMeta {
                    id: snippet.manifest.id,
                    title: snippet.manifest.title,
                    folder: snippet.folder,
                    tags: snippet.manifest.tags,
                    pinned: snippet.manifest.pinned,
                    locked: snippet.manifest.locked,
                    created_at: snippet.manifest.created_at,
                    modified_at: snippet.modified_at,
                    fingerprint: snippet.fingerprint,
                    fragments,
                    content_bytes,
                    subscribed,
                    package_path: snippet.package_path,
                }
            })
            .collect();
        Self::new(
            snapshot.library,
            snapshot.root,
            snippets,
            snapshot.folders,
            snapshot.tags,
        )
    }

    fn sorted_ids(&self) -> &[u128] {
        self.sorted_ids.0.get_or_init(|| {
            build_sorted_ids(
                self.snippets.iter().map(|snippet| snippet.id),
                self.snippets.len(),
            )
        })
    }

    /// The shortest prefix of the snippet's simple UUID that no other live snippet
    /// shares, never shorter than 8 hex digits.
    pub fn citation_prefix(&self, id: Uuid) -> String {
        citation_prefix_from_sorted_ids(self.sorted_ids(), id)
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct CatalogSnapshot {
    pub library: LibraryManifest,
    pub root: PathBuf,
    pub snippets: Vec<Snippet>,
    pub folders: Vec<String>,
    pub tags: Vec<String>,
    #[serde(skip)]
    index: LazyCatalogIndex,
    #[serde(skip)]
    trigrams: LazyTrigramIndex,
}

impl CatalogSnapshot {
    pub fn new(
        library: LibraryManifest,
        root: PathBuf,
        snippets: Vec<Snippet>,
        folders: Vec<String>,
        tags: Vec<String>,
    ) -> Self {
        Self {
            library,
            root,
            snippets,
            folders,
            tags,
            index: LazyCatalogIndex::default(),
            trigrams: LazyTrigramIndex::default(),
        }
    }

    pub(crate) fn with_trigrams(mut self, trigrams: Arc<crate::cache::TrigramIndex>) -> Self {
        self.trigrams = LazyTrigramIndex(Some(trigrams));
        self
    }

    pub(crate) fn trigrams(&self) -> Option<&Arc<crate::cache::TrigramIndex>> {
        self.trigrams.0.as_ref()
    }

    fn index(&self) -> &CatalogIndex {
        self.index
            .0
            .get_or_init(|| CatalogIndex::build(&self.snippets))
    }

    /// Discards the cached lookup/citation index so subsequent queries reflect
    /// direct mutations to `self.snippets`.
    pub fn invalidate_index(&mut self) {
        self.index = LazyCatalogIndex::default();
        self.trigrams = LazyTrigramIndex::default();
    }

    pub fn get(&self, id: Uuid) -> Option<&Snippet> {
        self.index()
            .by_id
            .get(&id)
            .and_then(|&pos| self.snippets.get(pos))
    }

    /// The shortest prefix of the snippet's simple UUID that no other live snippet
    /// shares, never shorter than 8 hex digits. This is what `Y` copies and what the
    /// `citation` JSON field reports, so `snip show <citation>` always resolves.
    pub fn citation_prefix(&self, id: Uuid) -> String {
        citation_prefix_from_sorted_ids(&self.index().sorted_ids, id)
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct ChangeSet {
    pub fields: Vec<String>,
    pub old_fingerprint: Option<Fingerprint>,
    pub new_fingerprint: Option<Fingerprint>,
    pub old_path: Option<PathBuf>,
    pub new_path: Option<PathBuf>,
}

/// Which part of a snippet a search looked at, used both to narrow a search
/// (`snip search --field`) and to report where each hit came from.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
#[value(rename_all = "lowercase")]
pub enum SearchField {
    Title,
    Tag,
    Readme,
    Content,
    Note,
}

impl SearchField {
    pub const ALL: [Self; 5] = [
        Self::Title,
        Self::Tag,
        Self::Readme,
        Self::Content,
        Self::Note,
    ];
}

#[derive(Clone, Debug, Serialize)]
pub struct SearchResult {
    pub snippet_id: Uuid,
    pub title: String,
    pub folder: String,
    /// The snippet's fingerprint at scan time, so a metadata change (retag, move,
    /// rename, delete) can go straight to `--if-hash` without a second read.
    /// Replacing content still needs the content, so read it before overwriting.
    pub fingerprint: Fingerprint,
    pub field: SearchField,
    pub fragment_id: Option<Uuid>,
    pub fragment_title: Option<String>,
    pub line: Option<usize>,
    pub excerpt: String,
    /// Lines immediately before/after the match, present only when context was
    /// requested. Empty vectors are omitted from JSON.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context_before: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context_after: Vec<String>,
    pub score: u32,
}

/// Where a brief search hit matched inside one fragment.
#[derive(Clone, Debug, Serialize)]
pub struct MatchedFragment {
    /// 1-based, what `--fragment` takes.
    pub index: usize,
    /// Up to five matching content line numbers.
    pub lines: Vec<usize>,
}

/// One snippet in a brief search: everything needed to pick a follow-up read
/// and nothing that repeats per matching line.
#[derive(Clone, Debug, Serialize)]
pub struct BriefHit {
    pub id: Uuid,
    /// Shortest unique UUID prefix (≥ 8 hex digits); a valid selector.
    pub citation: String,
    pub title: String,
    pub folder: String,
    pub tags: Vec<String>,
    pub languages: Vec<String>,
    pub fragments: usize,
    pub bytes: usize,
    /// 16-character prefix, accepted by `--if-hash`.
    pub fingerprint: String,
    pub modified_at: Option<String>,
    pub fields: Vec<SearchField>,
    pub matched_fragments: Vec<MatchedFragment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct BriefSearch {
    /// Matching snippets before `--limit`.
    pub total: usize,
    pub results: Vec<BriefHit>,
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEGACY_MANIFEST: &str = r#"schema_version = 1
id = "a5792745-36aa-36ea-9966-f301ff14f3f0"
title = "Skill"
tags = []
pinned = false
locked = false
created_at = "2026-03-15T10:20:00Z"

[[fragments]]
id = "f22e0f61-ef44-4021-9380-5ec4842b80b5"
title = "One"
language = "text"
file = "fragments/001-One.txt"

[[fragments]]
id = "f22e0f61-ef44-4021-9380-5ec4842b80b6"
title = "Two"
language = "text"
file = "fragments/002-Two.txt"
"#;

    #[test]
    fn manifests_without_a_subscription_serialize_byte_for_byte_as_before() {
        let manifest: SnippetManifest = toml::from_str(LEGACY_MANIFEST).unwrap();
        assert!(manifest.subscribed_fragment().is_none());
        assert_eq!(toml::to_string_pretty(&manifest).unwrap(), LEGACY_MANIFEST);
    }

    #[test]
    fn subscription_records_round_trip_and_tolerate_unknown_values() {
        let text = format!(
            "{LEGACY_MANIFEST}\n[fragments.subscription]\nurl = \"https://example.com/a\"\n\
             digest = \"00\"\nupdate = \"hourly\"\nfuture = \"kept\"\n"
        );
        let mut manifest: SnippetManifest = toml::from_str(&text).unwrap();
        assert_eq!(toml::to_string_pretty(&manifest).unwrap(), text);
        let (index, record) = manifest.subscribed_fragment().unwrap();
        assert_eq!((index, record.url.as_str()), (1, "https://example.com/a"));
        assert_eq!(record.rule(), None);
        assert_eq!(record.extra["future"].as_str(), Some("kept"));

        let record = manifest.fragments[1].subscription.as_mut().unwrap();
        for rule in [UpdateRule::Manual, UpdateRule::Check, UpdateRule::Apply] {
            record.update = Some(rule.label().to_owned());
            assert_eq!(record.rule(), Some(rule));
        }
        record.update = None;
        assert_eq!(record.rule(), None);
        assert_eq!(UpdateRule::default(), UpdateRule::Check);

        let incomplete = format!("{LEGACY_MANIFEST}\n[fragments.subscription]\n");
        let manifest: SnippetManifest = toml::from_str(&incomplete).unwrap();
        assert!(manifest.subscribed_fragment().is_some());
    }

    #[test]
    fn folder_filter_includes_descendants_but_not_partial_components() {
        let filter = FolderFilter::recursive("Code");
        assert!(filter.matches("Code"));
        assert!(filter.matches("Code/Rust"));
        assert!(filter.matches("Code/Rust/Async"));
        assert!(filter.matches("code/rust"), "matching is case-insensitive");
        // "Codebase" starts with "Code" textually but is a different folder.
        assert!(!filter.matches("Codebase"));
        assert!(!filter.matches(""));
    }

    #[test]
    fn exact_folder_filter_stops_at_the_folder_itself() {
        let filter = FolderFilter::exact("Code");
        assert!(filter.matches("Code"));
        assert!(!filter.matches("Code/Rust"));
    }

    #[test]
    fn the_library_root_never_matches_descendants() {
        // An empty path means Uncategorized. Treating it as a prefix would make
        // `--folder ""` select the entire library instead.
        for filter in [FolderFilter::recursive(""), FolderFilter::exact("")] {
            assert!(filter.matches(""));
            assert!(!filter.matches("Code"));
        }
    }

    #[test]
    fn folder_label_names_the_root_the_way_every_surface_prints_it() {
        assert_eq!(folder_label(""), UNCATEGORIZED);
        assert_eq!(folder_label("Code/Rust"), "Code/Rust");
    }

    #[test]
    fn multibyte_folder_names_do_not_split_characters() {
        let filter = FolderFilter::recursive("图床");
        assert!(filter.matches("图床/配置"));
        assert!(!filter.matches("图床配置"));
        let accent = FolderFilter::recursive("Café");
        assert!(accent.matches("café/Notes"));
        assert!(!accent.matches("cafeteria"));
        let turkish = FolderFilter::exact("İstanbul");
        assert!(turkish.matches("i\u{307}stanbul"));
    }

    #[test]
    fn folder_filter_ascii_fast_path_handles_case_and_boundaries() {
        let recursive = FolderFilter::recursive("Work/Rust");
        assert!(recursive.matches("work/rust"));
        assert!(recursive.matches("WORK/RUST/Async"));
        assert!(!recursive.matches("work/rustacean"));
        assert!(!recursive.matches("work"));
        assert!(!FolderFilter::exact("Work/Rust").matches("work/rust/async"));
        assert!(!FolderFilter::recursive("").matches("anything"));
    }

    fn test_catalog(ids: &[Uuid]) -> CatalogSnapshot {
        let snippets = ids
            .iter()
            .enumerate()
            .map(|(index, &id)| Snippet {
                manifest: SnippetManifest {
                    schema_version: SCHEMA_VERSION,
                    id,
                    title: format!("Snippet {index}"),
                    tags: Vec::new(),
                    pinned: false,
                    locked: false,
                    created_at: "2026-01-01T00:00:00Z".to_owned(),
                    source: None,
                    remotes: Vec::new(),
                    fragments: Vec::new(),
                    extra: toml::Table::new(),
                },
                readme: None,
                folder: String::new(),
                package_path: PathBuf::from(format!("snippets/s-{index}")),
                modified_at: None,
                fingerprint: Fingerprint(String::new()),
                loaded_fragments: Vec::new(),
            })
            .collect();
        CatalogSnapshot::new(
            LibraryManifest {
                format: FORMAT_NAME.to_owned(),
                schema_version: SCHEMA_VERSION,
                id: Uuid::nil(),
                name: "Test".to_owned(),
                created_at: "2026-01-01T00:00:00Z".to_owned(),
                extra: toml::Table::new(),
            },
            PathBuf::new(),
            snippets,
            Vec::new(),
            Vec::new(),
        )
    }

    fn brute_force_citation_prefix(catalog: &CatalogSnapshot, id: Uuid) -> String {
        let own = id.as_u128();
        let shared = catalog
            .snippets
            .iter()
            .filter(|snippet| snippet.id != id)
            .map(|snippet| ((own ^ snippet.id.as_u128()).leading_zeros() / 4) as usize)
            .max()
            .unwrap_or(0);
        let length = (shared + 1).clamp(8, 32);
        id.simple().to_string()[..length].to_owned()
    }

    #[test]
    fn catalog_get_finds_snippets_and_survives_cloning() {
        let a = Uuid::from_u128(0x1111_1111_0000_0000_0000_0000_0000_0001);
        let b = Uuid::from_u128(0x2222_2222_0000_0000_0000_0000_0000_0002);
        let missing = Uuid::from_u128(0x3333_3333_0000_0000_0000_0000_0000_0003);

        let empty = test_catalog(&[]);
        assert!(empty.get(a).is_none());

        let catalog = test_catalog(&[a, b]);
        let cloned_before = catalog.clone();
        assert_eq!(catalog.get(a).map(|snippet| snippet.id), Some(a));
        assert_eq!(catalog.get(b).map(|snippet| snippet.id), Some(b));
        assert!(catalog.get(missing).is_none());
        let cloned_after = catalog.clone();
        assert_eq!(cloned_before.get(b).map(|snippet| snippet.id), Some(b));
        assert_eq!(cloned_after.get(a).map(|snippet| snippet.id), Some(a));
        assert!(cloned_after.get(missing).is_none());
    }

    #[test]
    fn citation_prefix_matches_brute_force_across_all_edge_cases() {
        let probe = Uuid::from_u128(0x937c_aecb_a111_4000_8000_0000_0000_0001);

        // 0 snippets
        let empty = test_catalog(&[]);
        assert_eq!(
            empty.citation_prefix(probe),
            brute_force_citation_prefix(&empty, probe)
        );

        // 1 snippet (member and non-member)
        let one = test_catalog(&[probe]);
        assert_eq!(
            one.citation_prefix(probe),
            brute_force_citation_prefix(&one, probe)
        );
        let non_member = Uuid::from_u128(0x937c_aecb_a111_4000_8000_0000_0000_0002);
        assert_eq!(
            one.citation_prefix(non_member),
            brute_force_citation_prefix(&one, non_member)
        );

        // 2 snippets with 31 shared nibbles -> full 32 chars
        let two = test_catalog(&[probe, non_member]);
        assert_eq!(two.citation_prefix(probe).len(), 32);
        assert_eq!(
            two.citation_prefix(probe),
            brute_force_citation_prefix(&two, probe)
        );
        assert_eq!(
            two.citation_prefix(non_member),
            brute_force_citation_prefix(&two, non_member)
        );

        // Synthetic duplicate UUIDs
        let dupes = test_catalog(&[probe, probe]);
        assert_eq!(
            dupes.citation_prefix(probe),
            brute_force_citation_prefix(&dupes, probe)
        );

        // Large mixed set covering 0..31 shared leading nibbles
        let base: u128 = 0xabcd_ef01_2345_6789_0123_4567_89ab_cdef;
        let mut ids = vec![Uuid::from_u128(base)];
        for shift in 0..32 {
            ids.push(Uuid::from_u128(base ^ (1u128 << (shift * 4))));
            ids.push(Uuid::from_u128(base ^ (0x5u128 << (shift * 4))));
        }
        // Plus deterministic pseudo-random spread
        let mut state: u128 = 0x1234_5678_9abc_def0_0fed_cba9_8765_4321;
        for _ in 0..64 {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ids.push(Uuid::from_u128(state));
        }
        let many = test_catalog(&ids);
        for &id in &ids {
            assert_eq!(
                many.citation_prefix(id),
                brute_force_citation_prefix(&many, id),
                "mismatch for {id}"
            );
        }
        let outside = Uuid::from_u128(base ^ 0x8000_0000_0000_0000_0000_0000_0000_0000);
        assert_eq!(
            many.citation_prefix(outside),
            brute_force_citation_prefix(&many, outside)
        );
    }

    #[test]
    fn catalog_snapshot_serialization_skips_lazy_index() {
        let id = Uuid::from_u128(0x1111_1111_0000_0000_0000_0000_0000_0001);
        let catalog = test_catalog(&[id]);
        let trigrams = Arc::new(crate::cache::TrigramIndex::build(&catalog.snippets));
        let catalog = catalog.with_trigrams(trigrams);
        assert!(catalog.trigrams().is_some());
        let before = serde_json::to_value(&catalog).unwrap();
        assert!(catalog.get(id).is_some());
        let after = serde_json::to_value(&catalog).unwrap();
        assert_eq!(before, after);
        assert!(after.get("index").is_none());
        assert!(after.get("trigrams").is_none());
    }

    #[test]
    fn clone_and_invalidate_index_reflect_mutated_snippets() {
        let first = Uuid::from_u128(0x937c_aecb_a111_4000_8000_0000_0000_0001);
        let second = Uuid::from_u128(0x937c_aecb_a222_4000_8000_0000_0000_0002);
        let added = Uuid::from_u128(0x937c_aecb_a333_4000_8000_0000_0000_0003);

        let initial = test_catalog(&[first]);
        let trigrams = Arc::new(crate::cache::TrigramIndex::build(&initial.snippets));
        let mut original = initial.with_trigrams(trigrams);
        // Populate the lazy index on `original` before cloning.
        assert_eq!(original.get(first).map(|snippet| snippet.id), Some(first));
        assert_eq!(original.citation_prefix(first), "937caecb");
        assert!(original.trigrams().is_some());

        // Cloning drops the cached index and trigrams so mutating `cloned.snippets` rebuilds cleanly.
        let mut cloned = original.clone();
        assert!(cloned.trigrams().is_none());
        cloned.snippets.extend(test_catalog(&[second]).snippets);
        assert_eq!(cloned.get(second).map(|snippet| snippet.id), Some(second));
        assert_eq!(cloned.citation_prefix(first), "937caecba1");
        assert_eq!(cloned.citation_prefix(second), "937caecba2");

        // Direct mutation followed by `invalidate_index` rebuilds the index in place.
        original.snippets.clear();
        original.snippets.extend(test_catalog(&[added]).snippets);
        original.invalidate_index();
        assert!(original.trigrams().is_none());
        assert!(original.get(first).is_none());
        assert_eq!(original.get(added).map(|snippet| snippet.id), Some(added));
        assert_eq!(original.citation_prefix(added), "937caecb");
    }

    #[test]
    fn timestamps_for_brief_output_drop_fractional_seconds() {
        assert_eq!(
            timestamp_seconds(Some("2026-08-03T02:43:09.381911935Z")).as_deref(),
            Some("2026-08-03T02:43:09Z")
        );
        assert_eq!(
            timestamp_seconds(Some("2026-08-03T02:43:09Z")).as_deref(),
            Some("2026-08-03T02:43:09Z")
        );
        assert_eq!(
            timestamp_seconds(Some("not a timestamp")).as_deref(),
            Some("not a timestamp")
        );
        assert_eq!(timestamp_seconds(None), None);
    }
}

pub mod budget;
pub(crate) mod cache;
pub mod clipboard;
pub mod config;
pub mod domain;
pub mod error;
pub mod external_editor;
pub mod filesystem;
pub mod gist;
pub mod git;
pub mod importer;
#[cfg(feature = "tui")]
pub mod keys;
pub mod language;
pub(crate) mod parallel;
pub mod render;
pub mod search;
pub mod service;
pub mod sort;
pub mod subscribe;
pub mod theme;
#[cfg(feature = "tui")]
pub mod tui;

pub use config::{
    AppConfig, ColorSetting, EditorCwdSetting, GitConfig, OutputSetting, PreviewRenderSetting,
    SubscribeConfig, TuiConfig, TuiDensitySetting, TuiThemeSetting, config_path,
};
pub use domain::{
    CatalogSnapshot, ChangeSet, Fingerprint, Fragment, FragmentManifest, LibraryManifest,
    MetadataCatalog, RemoteRecord, SearchResult, Snippet, SnippetManifest, SnippetMeta,
    SourceMetadata, SubscriptionRecord, TagDefinition, TagRegistry, UNCATEGORIZED, UpdateRule,
    folder_label,
};
pub use error::{ErrorKind, Result, SnipError};
pub use filesystem::Library;
pub use search::{MemoryIndex, SearchIndex};
pub use sort::SortMode;

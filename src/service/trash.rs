use std::fs;
use uuid::Uuid;

use super::folder_tag::validate_folder;
use super::helpers::{ensure_keep_for_empty_parents, path_to_slashes, remove_keep_file};
use super::snippet::{ensure_hash, ensure_mutable};
use super::types::{TrashEntry, TrashMetadata};
use crate::domain::{Fingerprint, SCHEMA_VERSION, Snippet};
use crate::error::{Result, SnipError};
use crate::filesystem::io::{reject_symlink, validate_rfc3339, validate_schema};
use crate::filesystem::paths::resolve_relative_path;
use crate::filesystem::{Library, atomic_write, now_rfc3339, package_name, safe_component};

pub fn delete_snippet(
    library: &Library,
    selector: &str,
    if_hash: Option<&Fingerprint>,
    force: bool,
) -> Result<TrashEntry> {
    let _lock = library.lock()?;
    let catalog = library.scan()?;
    let snippet = library.resolve_snippet(&catalog, selector)?.clone();
    ensure_mutable(&snippet, force)?;
    ensure_hash(&snippet, if_hash)?;
    let entry_id = Uuid::new_v4().simple().to_string();
    let deleted_at = now_rfc3339()?;
    let stamp = deleted_at
        .chars()
        .filter(|ch| ch.is_ascii_digit())
        .take(14)
        .collect::<String>();
    let entry_dir = library.trash_dir().join(format!(
        "{stamp}-{}-{entry_id}",
        safe_component(&snippet.title)
    ));
    fs::create_dir_all(&entry_dir)?;
    let original_path = snippet
        .package_path
        .strip_prefix(library.root())
        .map(path_to_slashes)
        .map_err(|_| SnipError::validation("snippet path is outside library"))?;
    let metadata = TrashMetadata {
        schema_version: SCHEMA_VERSION,
        entry_id: entry_id.clone(),
        deleted_at: deleted_at.clone(),
        original_path: original_path.clone(),
        extra: toml::Table::new(),
    };
    atomic_write(
        &entry_dir.join("trash.toml"),
        toml::to_string_pretty(&metadata)?.as_bytes(),
    )?;
    let package_path = entry_dir.join("package");
    if let Err(error) = fs::rename(&snippet.package_path, &package_path) {
        let _ = fs::remove_dir_all(&entry_dir);
        return Err(SnipError::io(format!(
            "cannot move snippet to trash: {error}"
        )));
    }
    ensure_keep_for_empty_parents(library, snippet.package_path.parent());
    Ok(TrashEntry {
        entry_id,
        deleted_at,
        original_path,
        snippet_id: snippet.id,
        title: snippet.title.clone(),
        package_path,
    })
}

/// Counts valid-looking trash entry directories without parsing manifests or
/// loading snippet packages.
///
/// Mirrors [`trash_entries`]'s directory filter (`is_dir()` containing both a
/// `trash.toml` file and a `package/` directory).
pub fn trash_count(library: &Library) -> Result<usize> {
    let mut count = 0;
    for entry in fs::read_dir(library.trash_dir())? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let path = entry.path();
        if path.join("trash.toml").is_file() && path.join("package").is_dir() {
            count += 1;
        }
    }
    Ok(count)
}

pub fn trash_entries(library: &Library) -> Result<Vec<TrashEntry>> {
    let mut result = Vec::new();
    let mut entries =
        fs::read_dir(library.trash_dir())?.collect::<std::result::Result<Vec<_>, _>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let metadata_path = entry.path().join("trash.toml");
        let package_path = entry.path().join("package");
        if !metadata_path.is_file() || !package_path.is_dir() {
            continue;
        }
        reject_symlink(&metadata_path)?;
        let metadata: TrashMetadata = toml::from_str(&fs::read_to_string(&metadata_path)?)?;
        validate_trash_metadata(library, &metadata, &metadata_path)?;
        let snippet = library.load_snippet(&package_path)?;
        result.push(TrashEntry {
            entry_id: metadata.entry_id,
            deleted_at: metadata.deleted_at,
            original_path: metadata.original_path,
            snippet_id: snippet.id,
            title: snippet.title.clone(),
            package_path,
        });
    }
    Ok(result)
}

pub fn restore_snippet(
    library: &Library,
    selector: &str,
    target_folder: Option<&str>,
) -> Result<Snippet> {
    let _lock = library.lock()?;
    let entries = trash_entries(library)?;
    let entry = resolve_trash_entry(&entries, selector)?.clone();
    let target = if let Some(folder) = target_folder {
        let parent = library.snippets_dir().join(validate_folder(folder)?);
        fs::create_dir_all(&parent)?;
        let snippet = library.load_snippet(&entry.package_path)?;
        parent.join(package_name(&snippet.title, snippet.id))
    } else {
        resolve_original_path(library, &entry.original_path)?
    };
    if target.exists() {
        return Err(SnipError::conflict(format!(
            "restore target already exists: {}; pass --folder",
            target.display()
        )));
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
        remove_keep_file(parent);
    }
    fs::rename(&entry.package_path, &target)?;
    if let Some(wrapper) = entry.package_path.parent() {
        let _ = fs::remove_file(wrapper.join("trash.toml"));
        let _ = fs::remove_dir(wrapper);
    }
    library.load_snippet(&target)
}

pub(super) fn validate_trash_metadata(
    library: &Library,
    metadata: &TrashMetadata,
    metadata_path: &std::path::Path,
) -> Result<()> {
    validate_schema(metadata.schema_version, metadata_path)?;
    if metadata.entry_id.len() != 32
        || !metadata
            .entry_id
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(SnipError::validation(format!(
            "{} has an invalid trash entry_id",
            metadata_path.display()
        )));
    }
    validate_rfc3339(&metadata.deleted_at, "deleted_at", metadata_path)?;
    resolve_original_path(library, &metadata.original_path)?;
    Ok(())
}

fn resolve_original_path(library: &Library, relative: &str) -> Result<std::path::PathBuf> {
    let path = resolve_relative_path(library.root(), relative)?;
    if path == library.snippets_dir() || !path.starts_with(library.snippets_dir()) {
        return Err(SnipError::validation(format!(
            "trash original_path must name a package below snippets/: {relative:?}"
        )));
    }
    Ok(path)
}

pub fn purge_snippet(library: &Library, selector: &str) -> Result<TrashEntry> {
    let _lock = library.lock()?;
    let entries = trash_entries(library)?;
    let entry = resolve_trash_entry(&entries, selector)?.clone();
    let wrapper = entry
        .package_path
        .parent()
        .ok_or_else(|| SnipError::validation("trash entry has no wrapper directory"))?;
    fs::remove_dir_all(wrapper)?;
    Ok(entry)
}

fn resolve_trash_entry<'a>(entries: &'a [TrashEntry], selector: &str) -> Result<&'a TrashEntry> {
    let lower = selector.to_lowercase();
    let matches = entries
        .iter()
        .filter(|entry| {
            entry.entry_id.starts_with(&lower)
                || entry
                    .snippet_id
                    .simple()
                    .to_string()
                    .starts_with(&lower.replace('-', ""))
                || entry.title == selector
        })
        .collect::<Vec<_>>();
    match matches.as_slice() {
        [] => Err(SnipError::not_found(format!(
            "no trash entry matches {selector:?}"
        ))),
        [entry] => Ok(*entry),
        _ => Err(SnipError::not_found(format!(
            "ambiguous trash selector {selector:?}: {} matches",
            matches.len()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::{CreateOptions, create_snippet};

    #[test]
    fn trash_count_matches_valid_entries_and_skips_incomplete_dirs_or_files() {
        let dir = tempfile::tempdir().unwrap();
        let library = Library::init(&dir.path().join("Lib.sniplib"), Some("Test")).unwrap();
        assert_eq!(trash_count(&library).unwrap(), 0);

        let first = create_snippet(
            &library,
            &CreateOptions {
                title: "One".to_owned(),
                content: "one\n".to_owned(),
                ..CreateOptions::default()
            },
        )
        .unwrap();
        let second = create_snippet(
            &library,
            &CreateOptions {
                title: "Two".to_owned(),
                content: "two\n".to_owned(),
                ..CreateOptions::default()
            },
        )
        .unwrap();
        delete_snippet(&library, &first.id.to_string(), None, false).unwrap();
        delete_snippet(&library, &second.id.to_string(), None, false).unwrap();

        // Noise that trash_entries also ignores: stray file, dir without package, dir without trash.toml
        fs::write(library.trash_dir().join("stray.txt"), b"x").unwrap();
        fs::create_dir_all(library.trash_dir().join("missing-package")).unwrap();
        fs::write(library.trash_dir().join("missing-package/trash.toml"), b"").unwrap();
        fs::create_dir_all(library.trash_dir().join("missing-meta/package")).unwrap();

        assert_eq!(trash_count(&library).unwrap(), 2);
        assert_eq!(trash_entries(&library).unwrap().len(), 2);
    }
}

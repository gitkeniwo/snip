use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use uuid::Uuid;

use super::snippet::replace_manifest_in_place;
use crate::domain::{Snippet, TagDefinition};
use crate::error::{Result, SnipError};
use crate::filesystem::paths::{validate_portable_relative_path, validate_relative_path};
use crate::filesystem::{Library, atomic_write, normalize_tags};

pub fn create_folder(library: &Library, folder: &str) -> Result<PathBuf> {
    let _lock = library.lock()?;
    let relative = validate_folder(folder)?;
    if relative.as_os_str().is_empty() {
        return Err(SnipError::usage("folder path cannot be empty"));
    }
    let path = library.snippets_dir().join(relative);
    if path.exists() {
        return Err(SnipError::conflict(format!(
            "folder already exists: {}",
            path.display()
        )));
    }
    fs::create_dir_all(&path)?;
    atomic_write(&path.join(".keep"), b"")?;
    Ok(path)
}

pub fn move_folder(library: &Library, source: &str, target: &str) -> Result<PathBuf> {
    let _lock = library.lock()?;
    let source = library
        .snippets_dir()
        .join(validate_existing_folder(source)?);
    let target = library.snippets_dir().join(validate_folder(target)?);
    if source == library.snippets_dir() || target == library.snippets_dir() {
        return Err(SnipError::usage("cannot move the snippets root"));
    }
    if !source.is_dir() {
        return Err(SnipError::not_found(format!(
            "folder does not exist: {}",
            source.display()
        )));
    }
    if target.exists() {
        return Err(SnipError::conflict(format!(
            "target folder already exists: {}",
            target.display()
        )));
    }
    if target.starts_with(&source) {
        return Err(SnipError::usage("cannot move a folder inside itself"));
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::rename(&source, &target)?;
    Ok(target)
}

pub fn delete_folder(library: &Library, folder: &str) -> Result<()> {
    let _lock = library.lock()?;
    let path = library
        .snippets_dir()
        .join(validate_existing_folder(folder)?);
    if path == library.snippets_dir() {
        return Err(SnipError::usage("cannot delete the snippets root"));
    }
    if !path.is_dir() {
        return Err(SnipError::not_found(format!(
            "folder does not exist: {}",
            path.display()
        )));
    }
    let entries = fs::read_dir(&path)?
        .collect::<std::result::Result<Vec<_>, _>>()?
        .into_iter()
        .filter(|entry| entry.file_name() != ".keep")
        .collect::<Vec<_>>();
    if !entries.is_empty() {
        return Err(SnipError::conflict(format!(
            "folder is not empty: {}",
            path.display()
        )));
    }
    let keep = path.join(".keep");
    if keep.exists() {
        fs::remove_file(keep)?;
    }
    fs::remove_dir(path)?;
    Ok(())
}

fn update_matching_snippet_tags(
    snippets: &[Snippet],
    rewrite: impl Fn(&[String]) -> Result<Option<Vec<String>>>,
) -> Result<usize> {
    let updates = snippets
        .iter()
        .filter_map(|snippet| match rewrite(&snippet.tags) {
            Ok(Some(tags)) => Some(Ok((snippet, tags))),
            Ok(None) => None,
            Err(error) => Some(Err(error)),
        })
        .collect::<Result<Vec<_>>>()?;
    crate::parallel::map_parallel(&updates, |(snippet, tags)| {
        replace_manifest_in_place(snippet, |manifest| {
            manifest.tags = tags.clone();
            Ok(())
        })
    })?;
    Ok(updates.len())
}

pub fn rename_tag(library: &Library, old: &str, new: &str) -> Result<usize> {
    let replacement = new.trim();
    if replacement.is_empty() {
        return Err(SnipError::usage("new tag cannot be empty"));
    }
    let _lock = library.lock()?;
    let catalog = library.scan()?;
    let changed = update_matching_snippet_tags(&catalog.snippets, |tags| {
        if !tags.iter().any(|tag| tag.eq_ignore_ascii_case(old)) {
            return Ok(None);
        }
        let mapped = tags
            .iter()
            .map(|tag| {
                if tag.eq_ignore_ascii_case(old) {
                    replacement.to_owned()
                } else {
                    tag.clone()
                }
            })
            .collect::<Vec<_>>();
        normalize_tags(&mapped).map(Some)
    })?;
    let mut registry = library.tag_registry()?;
    let mut registry_changed = false;
    if let Some(tag) = registry
        .tags
        .iter_mut()
        .find(|tag| tag.name.eq_ignore_ascii_case(old))
    {
        if tag.name != replacement {
            tag.name = replacement.to_owned();
            registry_changed = true;
        }
    } else if changed > 0
        && !registry
            .tags
            .iter()
            .any(|tag| tag.name.eq_ignore_ascii_case(replacement))
    {
        registry.tags.push(TagDefinition {
            id: Uuid::new_v4(),
            name: replacement.to_owned(),
            color: None,
            source_id: None,
            extra: toml::Table::new(),
        });
        registry.tags.sort_by_key(|left| left.name.to_lowercase());
        registry_changed = true;
    }
    let before = registry.tags.len();
    let mut seen = HashSet::new();
    registry
        .tags
        .retain(|tag| seen.insert(tag.name.to_lowercase()));
    if registry.tags.len() != before {
        registry_changed = true;
    }
    if registry_changed {
        library.write_tag_registry(&registry)?;
    }
    Ok(changed)
}

pub fn delete_tag(library: &Library, tag_to_delete: &str) -> Result<usize> {
    let _lock = library.lock()?;
    let catalog = library.scan()?;
    let changed = update_matching_snippet_tags(&catalog.snippets, |tags| {
        if !tags
            .iter()
            .any(|tag| tag.eq_ignore_ascii_case(tag_to_delete))
        {
            return Ok(None);
        }
        let remaining = tags
            .iter()
            .filter(|tag| !tag.eq_ignore_ascii_case(tag_to_delete))
            .cloned()
            .collect::<Vec<_>>();
        normalize_tags(&remaining).map(Some)
    })?;
    let mut registry = library.tag_registry()?;
    let before = registry.tags.len();
    registry
        .tags
        .retain(|tag| !tag.name.eq_ignore_ascii_case(tag_to_delete));
    if registry.tags.len() != before {
        library.write_tag_registry(&registry)?;
    }
    Ok(changed)
}

pub(crate) fn validate_folder(folder: &str) -> Result<PathBuf> {
    validate_folder_with(folder, true)
}

fn validate_existing_folder(folder: &str) -> Result<PathBuf> {
    validate_folder_with(folder, false)
}

fn validate_folder_with(folder: &str, portable: bool) -> Result<PathBuf> {
    let relative = folder.trim_matches('/');
    if relative.is_empty() {
        return Ok(PathBuf::new());
    }
    if portable {
        validate_portable_relative_path(relative)?;
    } else {
        validate_relative_path(relative)?;
    }
    let path = Path::new(relative);
    if path.is_absolute()
        || path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(SnipError::validation(format!(
            "folder must be a relative path without . or ..: {folder:?}"
        )));
    }
    Ok(path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::{CreateOptions, create_snippet};

    fn test_library() -> (tempfile::TempDir, Library) {
        let dir = tempfile::tempdir().unwrap();
        let library = Library::init(&dir.path().join("Lib.sniplib"), Some("Test")).unwrap();
        (dir, library)
    }

    #[test]
    fn rename_and_delete_tag_update_locked_snippets_merge_and_clean_registry() {
        let (_dir, library) = test_library();
        let s1 = create_snippet(
            &library,
            &CreateOptions {
                title: "First".to_owned(),
                tags: vec!["alpha".to_owned(), "shared".to_owned()],
                locked: true,
                content: "one\n".to_owned(),
                ..CreateOptions::default()
            },
        )
        .unwrap();
        let s2 = create_snippet(
            &library,
            &CreateOptions {
                title: "Second".to_owned(),
                tags: vec!["Alpha".to_owned(), "beta".to_owned()],
                content: "two\n".to_owned(),
                ..CreateOptions::default()
            },
        )
        .unwrap();

        // Rename alpha -> BETA (merges case-insensitively with existing beta)
        let changed = rename_tag(&library, "ALPHA", "BETA").unwrap();
        assert_eq!(changed, 2);

        let catalog = library.scan().unwrap();
        let loaded1 = catalog.get(s1.id).unwrap();
        assert_eq!(loaded1.tags, vec!["BETA", "shared"]);
        assert!(loaded1.locked);
        let loaded2 = catalog.get(s2.id).unwrap();
        assert_eq!(loaded2.tags, vec!["BETA"]);

        let registry = library.tag_registry().unwrap();
        assert_eq!(
            registry
                .tags
                .iter()
                .filter(|t| t.name.eq_ignore_ascii_case("beta"))
                .count(),
            1
        );

        // Unused tag in registry only: rename then delete
        library
            .write_tag_registry(&crate::domain::TagRegistry {
                schema_version: crate::domain::SCHEMA_VERSION,
                tags: vec![
                    TagDefinition {
                        id: Uuid::new_v4(),
                        name: "BETA".to_owned(),
                        color: None,
                        source_id: None,
                        extra: toml::Table::new(),
                    },
                    TagDefinition {
                        id: Uuid::new_v4(),
                        name: "shared".to_owned(),
                        color: None,
                        source_id: None,
                        extra: toml::Table::new(),
                    },
                    TagDefinition {
                        id: Uuid::new_v4(),
                        name: "unused".to_owned(),
                        color: None,
                        source_id: None,
                        extra: toml::Table::new(),
                    },
                ],
                extra: toml::Table::new(),
            })
            .unwrap();
        assert_eq!(rename_tag(&library, "unused", "dormant").unwrap(), 0);
        assert!(
            library
                .tag_registry()
                .unwrap()
                .tags
                .iter()
                .any(|t| t.name == "dormant")
        );
        assert_eq!(delete_tag(&library, "dormant").unwrap(), 0);
        assert!(
            !library
                .tag_registry()
                .unwrap()
                .tags
                .iter()
                .any(|t| t.name == "dormant")
        );

        // Delete beta from both snippets (including locked s1) and registry
        assert_eq!(delete_tag(&library, "beta").unwrap(), 2);
        let catalog = library.scan().unwrap();
        assert_eq!(catalog.get(s1.id).unwrap().tags, vec!["shared"]);
        assert!(catalog.get(s2.id).unwrap().tags.is_empty());
        assert!(
            !library
                .tag_registry()
                .unwrap()
                .tags
                .iter()
                .any(|t| t.name.eq_ignore_ascii_case("beta"))
        );
    }

    #[test]
    fn rename_tag_registers_unregistered_snippet_tag_in_sorted_order() {
        let (_dir, library) = test_library();
        let s1 = create_snippet(
            &library,
            &CreateOptions {
                title: "One".to_owned(),
                tags: vec!["zzz".to_owned()],
                content: "x\n".to_owned(),
                ..CreateOptions::default()
            },
        )
        .unwrap();
        // Remove zzz from tags.toml while leaving it on the snippet
        library
            .write_tag_registry(&crate::domain::TagRegistry {
                schema_version: crate::domain::SCHEMA_VERSION,
                tags: vec![TagDefinition {
                    id: Uuid::new_v4(),
                    name: "mmm".to_owned(),
                    color: None,
                    source_id: None,
                    extra: toml::Table::new(),
                }],
                extra: toml::Table::new(),
            })
            .unwrap();

        assert_eq!(rename_tag(&library, "zzz", "aaa").unwrap(), 1);
        let catalog = library.scan().unwrap();
        assert_eq!(catalog.get(s1.id).unwrap().tags, vec!["aaa"]);
        let names = library
            .tag_registry()
            .unwrap()
            .tags
            .into_iter()
            .map(|t| t.name)
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["aaa", "mmm"]);
    }

    #[test]
    fn rename_and_delete_tag_preserve_unknown_fields_across_parallel_batch() {
        let (_dir, library) = test_library();
        let mut ids = Vec::new();
        for index in 0..18 {
            let created = create_snippet(
                &library,
                &CreateOptions {
                    title: format!("Batch {index:02}"),
                    tags: vec!["bulk".to_owned(), "keep".to_owned()],
                    content: format!("echo {index}\n"),
                    ..CreateOptions::default()
                },
            )
            .unwrap();
            let manifest_path = created.package_path.join("snippet.toml");
            let mut parsed: toml::Table =
                toml::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
            parsed.insert(
                "custom_bulk".to_owned(),
                toml::Value::String(format!("ext-{index}")),
            );
            fs::write(&manifest_path, toml::to_string_pretty(&parsed).unwrap()).unwrap();
            ids.push((created.id, format!("ext-{index}")));
        }

        assert_eq!(rename_tag(&library, "bulk", "renamed-bulk").unwrap(), 18);
        let after_rename = library.scan().unwrap();
        for (id, expected_extra) in &ids {
            let loaded = after_rename.get(*id).unwrap();
            assert_eq!(loaded.tags, vec!["renamed-bulk", "keep"]);
            assert_eq!(
                loaded
                    .manifest
                    .extra
                    .get("custom_bulk")
                    .and_then(toml::Value::as_str),
                Some(expected_extra.as_str())
            );
        }

        assert_eq!(delete_tag(&library, "renamed-bulk").unwrap(), 18);
        let after_delete = library.scan().unwrap();
        for (id, expected_extra) in &ids {
            let loaded = after_delete.get(*id).unwrap();
            assert_eq!(loaded.tags, vec!["keep"]);
            assert_eq!(
                loaded
                    .manifest
                    .extra
                    .get("custom_bulk")
                    .and_then(toml::Value::as_str),
                Some(expected_extra.as_str())
            );
        }
    }

    #[test]
    fn rename_tag_with_invalid_legacy_metadata_returns_hint_and_preserves_disk() {
        let (_dir, library) = test_library();
        let created = create_snippet(
            &library,
            &CreateOptions {
                title: "Legacy Tag".to_owned(),
                tags: vec!["legacy".to_owned()],
                content: "echo hi\n".to_owned(),
                ..CreateOptions::default()
            },
        )
        .unwrap();
        let manifest_path = created.package_path.join("snippet.toml");
        let broken = fs::read_to_string(&manifest_path)
            .unwrap()
            .replace(&created.created_at, "2026-03-15 10:20:00");
        fs::write(&manifest_path, &broken).unwrap();

        let error = rename_tag(&library, "legacy", "modern").unwrap_err();
        assert_eq!(error.kind, crate::error::ErrorKind::Validation);
        assert!(error.message.contains(&manifest_path.display().to_string()));
        assert_eq!(
            error.hint.as_deref(),
            Some("run snip doctor to list metadata that blocks writes, then fix it by hand")
        );
        assert_eq!(fs::read_to_string(&manifest_path).unwrap(), broken);
    }
}

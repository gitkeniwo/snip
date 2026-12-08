use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use uuid::Uuid;

use super::snippet::replace_package;
use crate::domain::TagDefinition;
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

pub fn rename_tag(library: &Library, old: &str, new: &str) -> Result<usize> {
    let replacement = new.trim();
    if replacement.is_empty() {
        return Err(SnipError::usage("new tag cannot be empty"));
    }
    let _lock = library.lock()?;
    let catalog = library.scan()?;
    let mut changed = 0;
    for snippet in &catalog.snippets {
        if snippet.tags.iter().any(|tag| tag.eq_ignore_ascii_case(old)) {
            let mapped = snippet
                .tags
                .iter()
                .map(|tag| {
                    if tag.eq_ignore_ascii_case(old) {
                        replacement.to_owned()
                    } else {
                        tag.clone()
                    }
                })
                .collect::<Vec<_>>();
            let tags = normalize_tags(&mapped)?;
            replace_package(
                library,
                snippet,
                &snippet.package_path,
                |_stage, manifest| {
                    manifest.tags = tags;
                    Ok(())
                },
            )?;
            changed += 1;
        }
    }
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
    let mut changed = 0;
    for snippet in &catalog.snippets {
        if snippet
            .tags
            .iter()
            .any(|tag| tag.eq_ignore_ascii_case(tag_to_delete))
        {
            let remaining = snippet
                .tags
                .iter()
                .filter(|tag| !tag.eq_ignore_ascii_case(tag_to_delete))
                .cloned()
                .collect::<Vec<_>>();
            let tags = normalize_tags(&remaining)?;
            replace_package(
                library,
                snippet,
                &snippet.package_path,
                |_stage, manifest| {
                    manifest.tags = tags;
                    Ok(())
                },
            )?;
            changed += 1;
        }
    }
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
}

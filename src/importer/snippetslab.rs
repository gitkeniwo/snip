pub mod decoder;
pub mod mapping;
pub mod storage;
pub mod types;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use uuid::Uuid;

use crate::domain::{
    FragmentManifest, SCHEMA_VERSION, SnippetManifest, SourceMetadata, TagDefinition, TagRegistry,
};
use crate::error::{Result, SnipError};
use crate::filesystem::io::{validate_snippet_manifest, validate_snippet_metadata};
use crate::filesystem::{
    Library, fragment_relative_path, normalize_tags, note_relative_path, now_rfc3339, package_name,
    resolve_managed_path,
};
use crate::service::doctor;
use crate::service::folder_tag::validate_folder;
use crate::service::helpers::remove_keep_file;

pub use types::ImportReport;

use decoder::parse_uuid;
use mapping::{build_folder_paths, count_files, map_language};
use storage::LegacyLibrary;
use types::{LegacyPart, UNCATEGORIZED_UUID};

pub fn import_snippetslab(
    source: &Path,
    destination: &Path,
    dry_run: bool,
) -> Result<ImportReport> {
    let source = LegacyLibrary::open(source)?;
    let library_id = source.identifier()?;
    let format_version = source.version()?;
    let folders = source.folders()?;
    let tags = source.tags()?;
    let snippets = source.snippets()?;
    let attachments = count_files(&source.root.join("Database/Attachments"))?;
    let folder_paths = build_folder_paths(&folders);
    let mut normalized_tags = Vec::new();
    let tag_map = tags
        .iter()
        .map(|tag| {
            let trimmed = tag.title.trim().to_owned();
            if trimmed != tag.title {
                normalized_tags.push(format!("{:?} -> {:?}", tag.title, trimmed));
            }
            (tag.uuid.clone(), trimmed)
        })
        .collect::<HashMap<_, _>>();
    let fragment_count = snippets.iter().map(|snippet| snippet.parts.len()).sum();
    let note_count = snippets
        .iter()
        .flat_map(|snippet| &snippet.parts)
        .filter(|part| !part.note.is_empty())
        .count();
    let mut warnings = Vec::new();
    if attachments > 0 {
        warnings.push(format!(
            "{attachments} attachment file(s) were found; attachment relationship import is not supported in schema v1"
        ));
    }
    let report = ImportReport {
        source: source.root.clone(),
        destination: destination.to_path_buf(),
        dry_run,
        library_id: library_id.clone(),
        format_version: format_version.clone(),
        snippets: snippets.len(),
        folders: folders.len(),
        tags: tags.len(),
        fragments: fragment_count,
        notes: note_count,
        attachments,
        normalized_tags,
        warnings,
    };
    if dry_run {
        return Ok(report);
    }
    if destination.exists() {
        return Err(SnipError::conflict(format!(
            "import destination already exists: {}",
            destination.display()
        )));
    }
    let parent = destination.parent().ok_or_else(|| {
        SnipError::usage(format!(
            "destination has no parent: {}",
            destination.display()
        ))
    })?;
    fs::create_dir_all(parent)?;
    let stage = parent.join(format!(".snip-import-{}", Uuid::new_v4().simple()));
    let imported = (|| -> Result<()> {
        let library = Library::init(
            &stage,
            destination.file_stem().and_then(|value| value.to_str()),
        )?;
        let mut registry = TagRegistry {
            schema_version: SCHEMA_VERSION,
            tags: tags
                .iter()
                .map(|tag| {
                    Ok(TagDefinition {
                        id: parse_uuid(&tag.uuid, "tag")?,
                        name: tag.title.trim().to_owned(),
                        color: tag.color,
                        source_id: Some(tag.uuid.clone()),
                        extra: toml::Table::new(),
                    })
                })
                .collect::<Result<Vec<_>>>()?,
            extra: toml::Table::new(),
        };
        let mut known_tags = registry
            .tags
            .iter()
            .map(|tag| tag.name.to_lowercase())
            .collect::<HashSet<_>>();
        let mut added_tags = false;
        for folder in folder_paths.values() {
            if !folder.is_empty() {
                let path = library.snippets_dir().join(folder);
                fs::create_dir_all(&path)?;
                fs::write(path.join(".keep"), b"")?;
            }
        }
        let default_part = [LegacyPart {
            uuid: None,
            title: Some("Fragment".to_owned()),
            language: Some("TextLexer".to_owned()),
            content: String::new(),
            note: String::new(),
        }];
        for legacy in &snippets {
            let title = legacy.title.trim();
            if title.is_empty() {
                return Err(SnipError::usage("snippet title cannot be empty"));
            }
            let folder_str = legacy
                .folder_uuid
                .as_ref()
                .filter(|uuid| uuid.as_str() != UNCATEGORIZED_UUID)
                .and_then(|uuid| folder_paths.get(uuid).map(String::as_str))
                .unwrap_or("");
            let folder = validate_folder(folder_str)?;
            let parent = if folder.as_os_str().is_empty() {
                library.snippets_dir()
            } else {
                library.snippets_dir().join(&folder)
            };
            fs::create_dir_all(&parent).map_err(|error| {
                SnipError::io(format!(
                    "cannot create folder {}: {error}",
                    parent.display()
                ))
            })?;
            remove_keep_file(&parent);

            let id = parse_uuid(&legacy.uuid, "snippet")?;
            let package_path = parent.join(package_name(title, id));
            if package_path.exists() {
                return Err(SnipError::conflict(format!(
                    "snippet package already exists: {}",
                    package_path.display()
                )));
            }
            fs::create_dir_all(package_path.join("fragments"))?;
            fs::create_dir_all(package_path.join("notes"))?;
            fs::create_dir_all(package_path.join("attachments"))?;

            let raw_tags = legacy
                .tag_uuids
                .iter()
                .map(|uuid| tag_map.get(uuid).cloned().unwrap_or_else(|| uuid.clone()))
                .collect::<Vec<_>>();
            let snippet_tags = normalize_tags(&raw_tags)?;

            let parts: &[LegacyPart] = if legacy.parts.is_empty() {
                &default_part
            } else {
                &legacy.parts
            };
            let mut fragments = Vec::with_capacity(parts.len());
            for (pos, part) in parts.iter().enumerate() {
                let index = pos + 1;
                let original_language = part
                    .language
                    .clone()
                    .unwrap_or_else(|| "TextLexer".to_owned());
                let mapped_language = map_language(&original_language);
                let raw_title = part.title.as_deref().unwrap_or("Fragment");
                let (fragment_file, fragment_title, language) = if index == 1 {
                    let language = if mapped_language.trim().is_empty() {
                        "text"
                    } else {
                        mapped_language.trim()
                    };
                    (
                        fragment_relative_path(1, title, language),
                        raw_title.to_owned(),
                        language.to_owned(),
                    )
                } else {
                    if raw_title.trim().is_empty() || mapped_language.trim().is_empty() {
                        return Err(SnipError::usage(
                            "fragment title and language cannot be empty",
                        ));
                    }
                    (
                        fragment_relative_path(index, raw_title, mapped_language),
                        raw_title.trim().to_owned(),
                        mapped_language.trim().to_owned(),
                    )
                };
                let fragment_id = part
                    .uuid
                    .as_deref()
                    .map(|value| parse_uuid(value, "fragment"))
                    .transpose()?
                    .unwrap_or_else(Uuid::new_v4);
                fs::write(
                    resolve_managed_path(&package_path, &fragment_file)?,
                    part.content.as_bytes(),
                )?;
                let note = if !part.note.is_empty() {
                    let relative = note_relative_path(index);
                    fs::write(
                        resolve_managed_path(&package_path, &relative)?,
                        part.note.as_bytes(),
                    )?;
                    Some(relative)
                } else {
                    None
                };
                fragments.push(FragmentManifest {
                    id: fragment_id,
                    title: fragment_title,
                    language,
                    file: fragment_file,
                    note,
                    source_language: Some(original_language),
                    subscription: None,
                    extra: toml::Table::new(),
                });
            }

            let created_at = match &legacy.created {
                Some(value) => value.clone(),
                None => now_rfc3339()?,
            };
            let manifest = SnippetManifest {
                schema_version: SCHEMA_VERSION,
                id,
                title: title.to_owned(),
                tags: snippet_tags,
                pinned: legacy.pinned,
                locked: legacy.locked,
                created_at,
                source: Some(SourceMetadata {
                    kind: "snippetslab".to_owned(),
                    library_id: Some(library_id.clone()),
                    original_id: Some(legacy.uuid.clone()),
                    format_version: Some(format_version.clone()),
                    modified_at: legacy.modified.clone(),
                    extra: toml::Table::new(),
                }),
                remotes: Vec::new(),
                fragments,
                extra: toml::Table::new(),
            };
            let manifest_path = package_path.join("snippet.toml");
            validate_snippet_manifest(&manifest, &manifest_path)?;
            validate_snippet_metadata(&manifest, &manifest_path)?;
            fs::write(
                &manifest_path,
                toml::to_string_pretty(&manifest)?.as_bytes(),
            )?;

            for tag_name in &manifest.tags {
                if known_tags.insert(tag_name.to_lowercase()) {
                    registry.tags.push(TagDefinition {
                        id: Uuid::new_v4(),
                        name: tag_name.clone(),
                        color: None,
                        source_id: None,
                        extra: toml::Table::new(),
                    });
                    added_tags = true;
                }
            }
        }
        if added_tags {
            registry.tags.sort_by_key(|left| left.name.to_lowercase());
        }
        library.write_tag_registry(&registry)?;
        let validation = doctor(&library, false);
        if !validation.ok {
            return Err(SnipError::validation(format!(
                "imported library failed validation: {}",
                validation.errors.join("; ")
            )));
        }
        Ok(())
    })();
    if let Err(error) = imported {
        let _ = fs::remove_dir_all(&stage);
        return Err(error);
    }
    fs::rename(&stage, destination).map_err(|error| {
        let _ = fs::remove_dir_all(&stage);
        SnipError::io(format!(
            "cannot publish imported library {}: {error}",
            destination.display()
        ))
    })?;
    Ok(report)
}

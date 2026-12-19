use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

use super::folder_tag::validate_folder;
use super::fragment::resolve_fragment_index;
use super::helpers::{
    copy_tree, ensure_keep_for_empty_parents, relative_to_root, remove_keep_file,
};
use super::types::{CreateOptions, EditOptions, TransactionState};
use crate::domain::{
    ChangeSet, Fingerprint, FragmentManifest, SCHEMA_VERSION, Snippet, SnippetManifest,
};
use crate::error::{ErrorKind, Result, SnipError};
use crate::filesystem::io::reject_symlink;
use crate::filesystem::{
    Library, atomic_write, extension_for_language, fragment_relative_path, normalize_tags,
    note_relative_path, now_rfc3339, package_name, resolve_managed_path, write_snippet_manifest,
};

const VALIDATION_WRITE_HINT: &str =
    "run snip doctor to list metadata that blocks writes, then fix it by hand";

pub fn create_snippet(library: &Library, options: &CreateOptions) -> Result<Snippet> {
    let _lock = library.lock()?;
    create_snippet_unlocked(library, options)
}

pub(crate) fn create_snippet_unlocked(
    library: &Library,
    options: &CreateOptions,
) -> Result<Snippet> {
    let title = options.title.trim();
    if title.is_empty() {
        return Err(SnipError::usage("snippet title cannot be empty"));
    }
    let language = if options.language.trim().is_empty() {
        "text"
    } else {
        options.language.trim()
    };
    let folder = validate_folder(options.folder.as_deref().unwrap_or(""))?;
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

    let id = options.id.unwrap_or_else(Uuid::new_v4);
    let final_path = parent.join(package_name(title, id));
    if final_path.exists() {
        return Err(SnipError::conflict(format!(
            "snippet package already exists: {}",
            final_path.display()
        )));
    }
    let stage = parent.join(format!(".snip-stage-{}", Uuid::new_v4().simple()));
    fs::create_dir_all(stage.join("fragments"))?;
    fs::create_dir_all(stage.join("notes"))?;
    fs::create_dir_all(stage.join("attachments"))?;

    let fragment_id = options.fragment_id.unwrap_or_else(Uuid::new_v4);
    let fragment_title = options.fragment_title.as_deref().unwrap_or("Fragment");
    let fragment_file =
        fragment_relative_path(1, options.file_title.as_deref().unwrap_or(title), language);
    atomic_write(
        &resolve_managed_path(&stage, &fragment_file)?,
        options.content.as_bytes(),
    )?;
    let note_path = if let Some(note) = &options.note {
        let path = note_relative_path(1);
        atomic_write(&resolve_managed_path(&stage, &path)?, note.as_bytes())?;
        Some(path)
    } else {
        None
    };
    if let Some(readme) = &options.readme {
        atomic_write(&stage.join("README.md"), readme.as_bytes())?;
    }
    let manifest = SnippetManifest {
        schema_version: SCHEMA_VERSION,
        id,
        title: title.to_owned(),
        tags: normalize_tags(&options.tags)?,
        pinned: options.pinned,
        locked: options.locked,
        created_at: options.created_at.clone().unwrap_or(now_rfc3339()?),
        source: options.source.clone(),
        remotes: Vec::new(),
        fragments: vec![FragmentManifest {
            id: fragment_id,
            title: fragment_title.to_owned(),
            language: language.to_owned(),
            file: fragment_file,
            note: note_path,
            source_language: options.source_language.clone(),
            subscription: options.subscription.clone(),
            extra: toml::Table::new(),
        }],
        extra: toml::Table::new(),
    };
    write_snippet_manifest(&stage.join("snippet.toml"), &manifest)?;
    if let Err(error) = library.load_snippet(&stage) {
        let _ = fs::remove_dir_all(&stage);
        return Err(error);
    }
    fs::rename(&stage, &final_path).map_err(|error| {
        let _ = fs::remove_dir_all(&stage);
        SnipError::io(format!(
            "cannot commit snippet {}: {error}",
            final_path.display()
        ))
    })?;
    library.register_tags(&manifest.tags)?;
    library.load_snippet(&final_path)
}

pub fn edit_snippet(
    library: &Library,
    selector: &str,
    options: &EditOptions,
) -> Result<(Snippet, ChangeSet)> {
    let _lock = library.lock()?;
    let snippet = library.resolve_one(selector)?;
    // Before the lock check, whose advice to pass --force would not help here.
    if options.content.is_some() {
        ensure_content_editable(&snippet, options.fragment_selector.as_deref())?;
    }
    if !is_unlock_only(options) {
        ensure_mutable(&snippet, options.force)?;
    }
    ensure_hash(&snippet, options.if_hash.as_ref())?;
    if !has_edit_changes(options) {
        return Err(SnipError::usage("no changes requested"));
    }
    let old_fingerprint = snippet.fingerprint.clone();
    let old_path = snippet.package_path.clone();
    let mut fields = Vec::new();

    let result = if is_manifest_only_edit(options) {
        replace_manifest_in_place(&snippet, |manifest| {
            apply_snippet_manifest_fields(manifest, options, &mut fields)?;
            if let Some(title) = &options.fragment_title {
                let index = resolve_fragment_index(manifest, options.fragment_selector.as_deref())?;
                apply_fragment_title_edit(
                    &mut manifest.fragments[index],
                    index,
                    title,
                    &mut fields,
                )?;
            }
            Ok(())
        })?;
        library.load_snippet(&snippet.package_path)?
    } else {
        let mut target_folder = PathBuf::from(&snippet.folder);
        if let Some(folder) = &options.folder {
            target_folder = validate_folder(folder)?;
        }
        let target_parent = if target_folder.as_os_str().is_empty() {
            library.snippets_dir()
        } else {
            library.snippets_dir().join(&target_folder)
        };
        fs::create_dir_all(&target_parent)?;
        remove_keep_file(&target_parent);
        let target_title = options.title.as_deref().unwrap_or(&snippet.title);
        let target_path = if options.title.is_some() || options.folder.is_some() {
            target_parent.join(package_name(target_title, snippet.id))
        } else {
            snippet.package_path.clone()
        };

        replace_package(library, &snippet, &target_path, |stage, manifest| {
            if let Some(title) = &options.title {
                if title.trim().is_empty() {
                    return Err(SnipError::usage("snippet title cannot be empty"));
                }
                manifest.title = title.trim().to_owned();
                fields.push("title".to_owned());
            }
            if options.folder.is_some() {
                fields.push("folder".to_owned());
            }
            apply_snippet_manifest_fields(manifest, options, &mut fields)?;
            if let Some(readme) = &options.readme {
                let path = stage.join("README.md");
                match readme {
                    Some(value) => atomic_write(&path, value.as_bytes())?,
                    None if path.exists() => fs::remove_file(&path)?,
                    None => {}
                }
                fields.push("readme".to_owned());
            }
            if options.fragment_title.is_some()
                || options.language.is_some()
                || options.content.is_some()
                || options.note.is_some()
            {
                let index = resolve_fragment_index(manifest, options.fragment_selector.as_deref())?;
                let fragment = &mut manifest.fragments[index];
                if let Some(title) = &options.fragment_title {
                    apply_fragment_title_edit(fragment, index, title, &mut fields)?;
                }
                if let Some(language) = &options.language {
                    if language.trim().is_empty() {
                        return Err(SnipError::usage("fragment language cannot be empty"));
                    }
                    let language = language.trim();
                    let current_name = Path::new(&fragment.file)
                        .file_name()
                        .and_then(|value| value.to_str())
                        .unwrap_or(&fragment.title);
                    let prefix = format!("{:03}-", index + 1);
                    let current_title = current_name.strip_prefix(&prefix).unwrap_or(current_name);
                    let derived_title = extension_for_language(&fragment.language)
                        .and_then(|extension| current_title.strip_suffix(&format!(".{extension}")))
                        .unwrap_or(current_title);
                    let new_file = fragment_relative_path(index + 1, derived_title, language);
                    if new_file != fragment.file {
                        let old_path = resolve_managed_path(stage, &fragment.file)?;
                        let new_path = resolve_managed_path(stage, &new_file)?;
                        if let Some(parent) = new_path.parent() {
                            fs::create_dir_all(parent)?;
                        }
                        fs::rename(old_path, new_path)?;
                        fragment.file = new_file;
                    }
                    fragment.language = language.to_owned();
                    fields.push(format!("fragments[{}].language", index + 1));
                }
                if let Some(content) = &options.content {
                    atomic_write(
                        &resolve_managed_path(stage, &fragment.file)?,
                        content.as_bytes(),
                    )?;
                    fields.push(format!("fragments[{}].content", index + 1));
                }
                if let Some(note) = &options.note {
                    match note {
                        Some(value) => {
                            let relative = fragment
                                .note
                                .clone()
                                .unwrap_or_else(|| note_relative_path(index + 1));
                            atomic_write(
                                &resolve_managed_path(stage, &relative)?,
                                value.as_bytes(),
                            )?;
                            fragment.note = Some(relative);
                        }
                        None => {
                            if let Some(relative) = fragment.note.take() {
                                let path = resolve_managed_path(stage, &relative)?;
                                if path.exists() {
                                    fs::remove_file(path)?;
                                }
                            }
                        }
                    }
                    fields.push(format!("fragments[{}].note", index + 1));
                }
            }
            Ok(())
        })?
    };
    library.register_tags(&result.tags)?;
    Ok((
        result.clone(),
        ChangeSet {
            fields,
            old_fingerprint: Some(old_fingerprint),
            new_fingerprint: Some(result.fingerprint.clone()),
            old_path: Some(old_path),
            new_path: Some(result.package_path.clone()),
        },
    ))
}

pub fn replace_manifest_text(
    library: &Library,
    selector: &str,
    manifest_text: &str,
    if_hash: Option<&Fingerprint>,
    force: bool,
) -> Result<(Snippet, ChangeSet)> {
    let _lock = library.lock()?;
    let snippet = library.resolve_one(selector)?;
    ensure_mutable(&snippet, force)?;
    ensure_hash(&snippet, if_hash)?;
    let replacement: SnippetManifest = toml::from_str(manifest_text)?;
    if replacement.id != snippet.id {
        return Err(SnipError::conflict(
            "editing snippet.toml cannot change the snippet UUID",
        ));
    }
    if replacement.fragments.len() != snippet.fragments.len()
        || replacement.fragments.iter().any(|fragment| {
            !snippet
                .fragments
                .iter()
                .any(|old| old.id == fragment.id && old.file == fragment.file)
        })
    {
        return Err(SnipError::conflict(
            "metadata editor cannot add fragments or change fragment file paths; use snip fragment",
        ));
    }
    let target_folder = PathBuf::from(&snippet.folder);
    let target_parent = if target_folder.as_os_str().is_empty() {
        library.snippets_dir()
    } else {
        library.snippets_dir().join(target_folder)
    };
    let target_path = if replacement.title != snippet.title {
        target_parent.join(package_name(&replacement.title, replacement.id))
    } else {
        snippet.package_path.clone()
    };
    let old_fingerprint = snippet.fingerprint.clone();
    let result = replace_package(library, &snippet, &target_path, |_stage, manifest| {
        *manifest = replacement;
        Ok(())
    })?;
    library.register_tags(&result.tags)?;
    Ok((
        result.clone(),
        ChangeSet {
            fields: vec!["manifest".to_owned()],
            old_fingerprint: Some(old_fingerprint),
            new_fingerprint: Some(result.fingerprint.clone()),
            old_path: Some(snippet.package_path.clone()),
            new_path: Some(result.package_path.clone()),
        },
    ))
}

/// Atomically replaces `snippet.toml` in place when only manifest fields change.
pub(crate) fn replace_manifest_in_place<F>(snippet: &Snippet, mutate: F) -> Result<()>
where
    F: FnOnce(&mut SnippetManifest) -> Result<()>,
{
    let manifest_path = snippet.package_path.join("snippet.toml");
    reject_symlink(&manifest_path)?;
    let mut manifest: SnippetManifest = toml::from_str(&fs::read_to_string(&manifest_path)?)?;
    mutate(&mut manifest)?;
    write_snippet_manifest(&manifest_path, &manifest).map_err(|error| {
        if error.kind == ErrorKind::Validation {
            error.with_hint(VALIDATION_WRITE_HINT.to_owned())
        } else {
            error
        }
    })
}

pub(crate) fn replace_package<F>(
    library: &Library,
    snippet: &Snippet,
    target_path: &Path,
    mutate: F,
) -> Result<Snippet>
where
    F: FnOnce(&Path, &mut SnippetManifest) -> Result<()>,
{
    if target_path != snippet.package_path && target_path.exists() {
        return Err(SnipError::conflict(format!(
            "target package already exists: {}",
            target_path.display()
        )));
    }
    let transaction_id = Uuid::new_v4().simple().to_string();
    let transaction_dir = library.transactions_dir().join(&transaction_id);
    let stage = transaction_dir.join("staged");
    let backup = transaction_dir.join("backup");
    fs::create_dir_all(&transaction_dir)?;
    copy_tree(&snippet.package_path, &stage)?;
    let manifest_path = stage.join("snippet.toml");
    let mut manifest: SnippetManifest = toml::from_str(&fs::read_to_string(&manifest_path)?)?;
    if let Err(error) = mutate(&stage, &mut manifest) {
        let _ = fs::remove_dir_all(&transaction_dir);
        return Err(error);
    }
    if let Err(mut error) = write_snippet_manifest(&manifest_path, &manifest) {
        let _ = fs::remove_dir_all(&transaction_dir);
        if error.kind == ErrorKind::Validation {
            let source_manifest = snippet.package_path.join("snippet.toml");
            error.message = error.message.replacen(
                &manifest_path.display().to_string(),
                &source_manifest.display().to_string(),
                1,
            );
            error = error.with_hint(VALIDATION_WRITE_HINT.to_owned());
        }
        return Err(error);
    }
    if let Err(error) = library.load_snippet(&stage) {
        let _ = fs::remove_dir_all(&transaction_dir);
        return Err(error);
    }
    if let Some(parent) = target_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let state = TransactionState {
        schema_version: SCHEMA_VERSION,
        operation: "replace".to_owned(),
        original_path: relative_to_root(library, &snippet.package_path)?,
        target_path: relative_to_root(library, target_path)?,
        extra: toml::Table::new(),
    };
    atomic_write(
        &transaction_dir.join("transaction.toml"),
        toml::to_string_pretty(&state)?.as_bytes(),
    )?;
    fs::rename(&snippet.package_path, &backup)?;
    if let Err(error) = fs::rename(&stage, target_path) {
        let _ = fs::rename(&backup, &snippet.package_path);
        return Err(SnipError::io(format!("cannot commit transaction: {error}")));
    }
    let loaded = match library.load_snippet(target_path) {
        Ok(value) => value,
        Err(error) => {
            let _ = fs::remove_dir_all(target_path);
            let _ = fs::rename(&backup, &snippet.package_path);
            return Err(error);
        }
    };
    let _ = fs::remove_dir_all(&backup);
    let _ = fs::remove_dir_all(&transaction_dir);
    if snippet.package_path != target_path {
        ensure_keep_for_empty_parents(library, snippet.package_path.parent());
    }
    Ok(loaded)
}

pub(crate) fn ensure_hash(snippet: &Snippet, expected: Option<&Fingerprint>) -> Result<()> {
    if let Some(expected) = expected
        && !snippet.fingerprint.0.starts_with(&expected.0)
    {
        return Err(SnipError::conflict(format!(
            "snippet changed since it was read: expected {}, found {}",
            expected, snippet.fingerprint
        )));
    }
    Ok(())
}

pub(crate) fn ensure_mutable(snippet: &Snippet, force: bool) -> Result<()> {
    if snippet.locked && !force {
        return Err(SnipError::conflict(format!(
            "snippet {} is locked; pass --force to modify it",
            snippet.id
        )));
    }
    Ok(())
}

/// A subscribed fragment mirrors its upstream, so its content is read-only here
/// whether or not the caller passes `force`. Also worth calling before opening
/// an editor, so that nothing is typed in vain.
pub fn ensure_content_editable(snippet: &Snippet, fragment_selector: Option<&str>) -> Result<()> {
    let index = resolve_fragment_index(snippet, fragment_selector)?;
    if let Some(subscription) = &snippet.fragments[index].subscription {
        return Err(SnipError::conflict(format!(
            "fragment {} of {} is read-only: its content follows {}",
            index + 1,
            snippet.title,
            subscription.url
        ))
        .with_hint("run snip subscribe detach <selector> to edit it locally"));
    }
    Ok(())
}

/// Releasing the lock is the one edit a locked snippet accepts without
/// `force`; any other change riding along is still refused.
fn is_unlock_only(options: &EditOptions) -> bool {
    options.locked == Some(false)
        && !has_edit_changes(&EditOptions {
            locked: None,
            ..options.clone()
        })
}

fn is_manifest_only_edit(options: &EditOptions) -> bool {
    options.title.is_none()
        && options.folder.is_none()
        && options.readme.is_none()
        && options.language.is_none()
        && options.content.is_none()
        && options.note.is_none()
}

fn apply_snippet_manifest_fields(
    manifest: &mut SnippetManifest,
    options: &EditOptions,
    fields: &mut Vec<String>,
) -> Result<()> {
    if let Some(tags) = &options.tags {
        manifest.tags = normalize_tags(tags)?;
        fields.push("tags".to_owned());
    }
    if let Some(pinned) = options.pinned {
        manifest.pinned = pinned;
        fields.push("pinned".to_owned());
    }
    if let Some(locked) = options.locked {
        manifest.locked = locked;
        fields.push("locked".to_owned());
    }
    Ok(())
}

fn apply_fragment_title_edit(
    fragment: &mut FragmentManifest,
    index: usize,
    title: &str,
    fields: &mut Vec<String>,
) -> Result<()> {
    if title.trim().is_empty() {
        return Err(SnipError::usage("fragment title cannot be empty"));
    }
    fragment.title = title.trim().to_owned();
    fields.push(format!("fragments[{}].title", index + 1));
    Ok(())
}

fn has_edit_changes(options: &EditOptions) -> bool {
    options.title.is_some()
        || options.folder.is_some()
        || options.tags.is_some()
        || options.pinned.is_some()
        || options.locked.is_some()
        || options.fragment_title.is_some()
        || options.language.is_some()
        || options.content.is_some()
        || options.note.is_some()
        || options.readme.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_library() -> (tempfile::TempDir, Library) {
        let dir = tempfile::tempdir().unwrap();
        let library = Library::init(&dir.path().join("Lib.sniplib"), Some("Test")).unwrap();
        (dir, library)
    }

    #[test]
    fn manifest_only_edit_preserves_unknown_fields_and_updates_fingerprint() {
        let (_dir, library) = test_library();
        let created = create_snippet(
            &library,
            &CreateOptions {
                title: "Manifest Only".to_owned(),
                language: "rust".to_owned(),
                tags: vec!["alpha".to_owned()],
                content: "fn main() {}\n".to_owned(),
                ..CreateOptions::default()
            },
        )
        .unwrap();

        let manifest_path = created.package_path.join("snippet.toml");
        let original_toml = fs::read_to_string(&manifest_path).unwrap();
        let mut parsed: toml::Table = toml::from_str(&original_toml).unwrap();
        parsed.insert(
            "custom_top".to_owned(),
            toml::Value::String("preserve-me".to_owned()),
        );
        if let Some(toml::Value::Array(fragments)) = parsed.get_mut("fragments")
            && let Some(toml::Value::Table(fragment)) = fragments.first_mut()
        {
            fragment.insert("custom_frag".to_owned(), toml::Value::Integer(42));
        }
        fs::write(&manifest_path, toml::to_string_pretty(&parsed).unwrap()).unwrap();

        let before = library.load_snippet(&created.package_path).unwrap();
        assert_eq!(
            before
                .manifest
                .extra
                .get("custom_top")
                .and_then(toml::Value::as_str),
            Some("preserve-me")
        );

        let (updated, changes) = edit_snippet(
            &library,
            &before.id.to_string(),
            &EditOptions {
                pinned: Some(true),
                tags: Some(vec!["beta".to_owned()]),
                fragment_title: Some("Entrypoint".to_owned()),
                if_hash: Some(before.fingerprint.clone()),
                ..EditOptions::default()
            },
        )
        .unwrap();

        assert!(updated.pinned);
        assert_eq!(updated.tags, vec!["beta"]);
        assert_eq!(updated.loaded_fragments[0].title, "Entrypoint");
        assert_ne!(updated.fingerprint, before.fingerprint);
        assert_eq!(
            updated.fingerprint,
            library
                .load_snippet(&updated.package_path)
                .unwrap()
                .fingerprint
        );
        assert_eq!(changes.old_fingerprint, Some(before.fingerprint));
        assert_eq!(changes.new_fingerprint, Some(updated.fingerprint.clone()));
        assert_eq!(changes.fields, vec!["tags", "pinned", "fragments[1].title"]);
        assert_eq!(
            updated
                .manifest
                .extra
                .get("custom_top")
                .and_then(toml::Value::as_str),
            Some("preserve-me")
        );
        assert_eq!(
            updated.loaded_fragments[0]
                .extra
                .get("custom_frag")
                .and_then(toml::Value::as_integer),
            Some(42)
        );
        assert!(
            fs::read_dir(library.transactions_dir())
                .unwrap()
                .next()
                .is_none(),
            "manifest-only edit must not create package transactions"
        );
    }

    #[test]
    fn manifest_only_edit_with_invalid_legacy_metadata_leaves_disk_untouched() {
        let (_dir, library) = test_library();
        let created = create_snippet(
            &library,
            &CreateOptions {
                title: "Legacy".to_owned(),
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

        let current = library.scan().unwrap().snippets.remove(0);
        let error = edit_snippet(
            &library,
            &current.id.to_string(),
            &EditOptions {
                pinned: Some(true),
                if_hash: Some(current.fingerprint),
                ..EditOptions::default()
            },
        )
        .unwrap_err();

        assert_eq!(error.kind, ErrorKind::Validation);
        assert!(error.message.contains(&manifest_path.display().to_string()));
        assert_eq!(error.hint.as_deref(), Some(VALIDATION_WRITE_HINT));
        assert_eq!(fs::read_to_string(&manifest_path).unwrap(), broken);
        assert!(
            fs::read_dir(library.transactions_dir())
                .unwrap()
                .next()
                .is_none()
        );
    }

    #[cfg(unix)]
    #[test]
    fn replace_manifest_in_place_rejects_symlink_manifest() {
        use std::os::unix::fs::symlink;

        let (dir, library) = test_library();
        let created = create_snippet(
            &library,
            &CreateOptions {
                title: "Symlink".to_owned(),
                content: "echo hi\n".to_owned(),
                ..CreateOptions::default()
            },
        )
        .unwrap();

        let target = dir.path().join("outside.toml");
        let manifest_path = created.package_path.join("snippet.toml");
        fs::rename(&manifest_path, &target).unwrap();
        symlink(&target, &manifest_path).unwrap();
        let target_before = fs::read_to_string(&target).unwrap();

        let error = replace_manifest_in_place(&created, |manifest| {
            manifest.pinned = true;
            Ok(())
        })
        .unwrap_err();

        assert_eq!(error.kind, ErrorKind::Validation);
        assert_eq!(fs::read_to_string(&target).unwrap(), target_before);
    }
}

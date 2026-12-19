use serde_json::json;
use snip::Library;
use snip::budget::{LineRange, splice_lines};
use snip::config::AppConfig;
use snip::domain::{CatalogSnapshot, Fingerprint, Snippet};
use snip::error::{ErrorKind, Result, SnipError};
use snip::external_editor::{
    EditorTargetKind, editor_dir_for_target, launch_editor, resolve_editor_cwd,
};
use snip::service::{
    CreateOptions, EditOptions, FragmentAddOptions, FragmentEditOptions, add_fragment,
    create_snippet, delete_snippet, edit_fragment, edit_snippet, ensure_content_editable,
    remove_fragment, reorder_fragment, replace_manifest_text,
};
use std::fs;
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use tempfile::Builder;

use super::output::{print_mutation, print_record};
use crate::cli::{
    CreateArgs, DeleteArgs, EditArgs, FragmentArgs, FragmentCommand, OptimisticArgs, OutputMode,
};

pub fn command_create(
    library: &Library,
    args: &CreateArgs,
    output: OutputMode,
    config: &AppConfig,
) -> Result<()> {
    let tags = if args.tags.is_empty() {
        config.default_tags.clone()
    } else {
        args.tags.clone()
    };
    let snippet = create_snippet(
        library,
        &CreateOptions {
            title: args.title.clone(),
            folder: args
                .folder
                .clone()
                .or_else(|| config.default_folder.clone()),
            tags,
            language: args
                .language
                .clone()
                .or_else(|| config.default_language.clone())
                .unwrap_or_else(|| "text".to_owned()),
            source_language: None,
            fragment_title: Some(args.fragment_title.clone()),
            content: read_optional_text(args.content.as_deref(), args.content_file.as_deref())?
                .unwrap_or_default(),
            note: read_optional_text(args.note.as_deref(), args.note_file.as_deref())?,
            readme: read_optional_text(args.readme.as_deref(), args.readme_file.as_deref())?,
            pinned: args.pin,
            locked: args.lock,
            ..CreateOptions::default()
        },
    )?;
    print_mutation("created", &snippet, None, args.brief, output)
}

pub fn command_edit(
    library: &Library,
    args: &EditArgs,
    output: OutputMode,
    config: &AppConfig,
) -> Result<()> {
    if args.create && edit_has_create_incompatible_changes(args) {
        return Err(SnipError::usage(
            "--create cannot be combined with structured changes; use snip create instead",
        ));
    }
    if args.create && args.optimistic.if_hash.is_some() {
        return Err(SnipError::usage(
            "--create cannot be combined with --if-hash",
        ));
    }
    if args.lines.is_some() && args.content.is_none() && args.content_file.is_none() {
        return Err(SnipError::usage(
            "--lines replaces part of a fragment; pass the new lines with --content or --content-file",
        ));
    }
    let cited_args;
    let args = if args.create {
        // Under `--create` the selector is a title being created, so it is never split.
        args
    } else {
        let (snippet, fragment) =
            library.resolve_one_with_fragment(&args.selector, args.fragment.as_deref())?;
        // Before the terminal check and the editor, so nothing is typed in vain.
        if !edit_has_structured_changes(args) && edits_content(args) {
            ensure_content_editable(&snippet, fragment.as_deref())?;
        }
        let mut resolved = args.clone();
        resolved.selector = snippet.id.to_string();
        resolved.fragment = fragment;
        cited_args = resolved;
        &cited_args
    };
    if args.create || !edit_has_structured_changes(args) {
        return edit_external(library, args, output, config);
    }
    let (content, if_hash) = replacement_content(
        library,
        &args.selector,
        args.fragment.as_deref(),
        args.lines.as_deref(),
        read_optional_text(args.content.as_deref(), args.content_file.as_deref())?,
        &args.optimistic,
    )?;
    let options = EditOptions {
        title: args.title.clone(),
        folder: args.folder.clone(),
        tags: if args.clear_tags {
            Some(Vec::new())
        } else if !args.tags.is_empty() {
            Some(args.tags.clone())
        } else {
            None
        },
        pinned: args.pin.then_some(true).or(args.unpin.then_some(false)),
        locked: args.lock.then_some(true).or(args.unlock.then_some(false)),
        fragment_selector: args.fragment.clone(),
        fragment_title: args.fragment_title.clone(),
        language: args.language.clone(),
        content,
        note: if args.clear_note {
            Some(None)
        } else {
            read_optional_text(args.note.as_deref(), args.note_file.as_deref())?.map(Some)
        },
        readme: if args.clear_readme {
            Some(None)
        } else {
            read_optional_text(args.readme.as_deref(), args.readme_file.as_deref())?.map(Some)
        },
        if_hash,
        force: args.optimistic.force,
    };
    let (snippet, changes) = edit_snippet(library, &args.selector, &options)?;
    print_mutation("updated", &snippet, Some(&changes), args.brief, output)
}

pub fn command_fragment(
    library: &Library,
    fragment_args: &FragmentArgs,
    output: OutputMode,
    config: &AppConfig,
) -> Result<()> {
    let args = fragment_args;
    let (snippet, changes) = match &args.command {
        FragmentCommand::Add(args) => add_fragment(
            library,
            &args.selector,
            &FragmentAddOptions {
                title: args.title.clone(),
                language: args
                    .language
                    .clone()
                    .or_else(|| config.default_language.clone())
                    .unwrap_or_else(|| "text".to_owned()),
                source_language: None,
                content: read_optional_text(args.content.as_deref(), args.content_file.as_deref())?
                    .unwrap_or_default(),
                note: read_optional_text(args.note.as_deref(), args.note_file.as_deref())?,
                if_hash: fingerprint(args.optimistic.if_hash.as_deref())?,
                force: args.optimistic.force,
                ..FragmentAddOptions::default()
            },
        )?,
        FragmentCommand::Edit(args) => {
            let content =
                read_optional_text(args.content.as_deref(), args.content_file.as_deref())?;
            if args.lines.is_some() && content.is_none() {
                return Err(SnipError::usage(
                    "--lines replaces part of a fragment; pass the new lines with --content or --content-file",
                ));
            }
            let (content, if_hash) = replacement_content(
                library,
                &args.selector,
                Some(&args.fragment),
                args.lines.as_deref(),
                content,
                &args.optimistic,
            )?;
            edit_fragment(
                library,
                &args.selector,
                &args.fragment,
                &FragmentEditOptions {
                    title: args.title.clone(),
                    language: args.language.clone(),
                    content,
                    note: if args.clear_note {
                        Some(None)
                    } else {
                        read_optional_text(args.note.as_deref(), args.note_file.as_deref())?
                            .map(Some)
                    },
                    if_hash,
                    force: args.optimistic.force,
                },
            )?
        }
        FragmentCommand::Remove(args) => remove_fragment(
            library,
            &args.selector,
            &args.fragment,
            fingerprint(args.optimistic.if_hash.as_deref())?.as_ref(),
            args.optimistic.force,
        )?,
        FragmentCommand::Reorder(args) => reorder_fragment(
            library,
            &args.selector,
            &args.fragment,
            args.position,
            fingerprint(args.optimistic.if_hash.as_deref())?.as_ref(),
            args.optimistic.force,
        )?,
    };
    print_mutation(
        "updated",
        &snippet,
        Some(&changes),
        fragment_args.brief,
        output,
    )
}

pub fn command_delete(library: &Library, args: &DeleteArgs, output: OutputMode) -> Result<()> {
    let entry = delete_snippet(
        library,
        &args.selector,
        fingerprint(args.optimistic.if_hash.as_deref())?.as_ref(),
        args.optimistic.force,
    )?;
    if output == OutputMode::Human {
        println!("moved to trash: {} ({})", entry.title, entry.entry_id);
    } else {
        print_record(&entry, output)?;
    }
    Ok(())
}

fn edit_external(
    library: &Library,
    args: &EditArgs,
    output: OutputMode,
    config: &AppConfig,
) -> Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(SnipError::usage(
            "external editing requires an interactive terminal; pass a structured change instead, such as --content, --content-file, --title, or --tag",
        ));
    }
    let mut created = false;
    let resolved = if args.create {
        library.resolve_one_literal(&args.selector)
    } else {
        library.resolve_one(&args.selector)
    };
    let original = match resolved {
        Ok(snippet) => {
            if args.create && edit_has_creation_options(args) {
                return Err(SnipError::usage(
                    "--folder, --tag, and --language are only used when --create creates a missing snippet",
                ));
            }
            snippet
        }
        // `--create` depends on the resolver contract that only ambiguity carries a hint.
        // Adding a hint to ordinary not-found errors would silently disable creation.
        Err(error) if args.create && error.kind == ErrorKind::NotFound && error.hint.is_none() => {
            let catalog = library.scan()?;
            let (snippet, is_new) = create_external_snippet(library, &catalog, args, config)?;
            created = is_new;
            snippet
        }
        Err(error) => return Err(error),
    };
    if edits_content(args) {
        ensure_content_editable(&original, args.fragment.as_deref())?;
    }
    let expected = fingerprint(args.optimistic.if_hash.as_deref())?
        .unwrap_or_else(|| original.fingerprint.clone());
    if !original.fingerprint.0.starts_with(&expected.0) {
        return Err(SnipError::conflict(format!(
            "snippet changed since it was read: expected {expected}, found {}",
            original.fingerprint
        )));
    }
    let (initial, suffix, target, fragment_path, note_relative_path) = if args.metadata_editor {
        (
            fs::read_to_string(original.package_path.join("snippet.toml"))?,
            ".toml".to_owned(),
            ExternalTarget::Metadata,
            None,
            None,
        )
    } else if args.readme_editor {
        (
            original.readme.clone().unwrap_or_default(),
            ".md".to_owned(),
            ExternalTarget::Readme,
            None,
            None,
        )
    } else {
        let fragment = library.resolve_fragment(&original, args.fragment.as_deref())?;
        if args.note_editor {
            (
                fragment.note_content.clone().unwrap_or_default(),
                ".md".to_owned(),
                ExternalTarget::Note(fragment.id.to_string()),
                None,
                fragment.note.clone(),
            )
        } else {
            let suffix = Path::new(&fragment.file)
                .extension()
                .and_then(|value| value.to_str())
                .map(|value| format!(".{value}"))
                .unwrap_or_default();
            (
                fragment.content.clone(),
                suffix,
                ExternalTarget::Content(fragment.id.to_string()),
                Some(fragment.absolute_path.clone()),
                None,
            )
        }
    };
    let leaf_dir = external_target_dir(
        &original.package_path,
        fragment_path.as_deref(),
        note_relative_path.as_deref(),
        &target,
    );
    let cwd = resolve_editor_cwd(
        library.root(),
        &original.package_path,
        leaf_dir.as_deref(),
        config.editor_cwd.unwrap_or_default(),
    );
    let mut temp = Builder::new()
        .prefix("snip-edit-")
        .suffix(&suffix)
        .tempfile()?;
    temp.write_all(initial.as_bytes())?;
    temp.as_file().sync_all()?;
    launch_editor(temp.path(), cwd.as_deref(), config.editor.as_deref())?;
    let edited = fs::read_to_string(temp.path())?;
    if edited == initial {
        // A snippet created for this edit exists even when the editor saved nothing.
        if created {
            return print_mutation("created", &original, None, args.brief, output);
        }
        if output == OutputMode::Human {
            println!("unchanged: {}", original.id);
        } else {
            print_record(&json!({"unchanged": true, "id": original.id}), output)?;
        }
        return Ok(());
    }
    let fresh = library.resolve_one(&original.id.to_string())?;
    if fresh.fingerprint != original.fingerprint {
        return Err(SnipError::conflict(format!(
            "snippet changed while the editor was open: expected {}, found {}",
            original.fingerprint, fresh.fingerprint
        )));
    }
    let (snippet, changes) = match target {
        ExternalTarget::Metadata => replace_manifest_text(
            library,
            &original.id.to_string(),
            &edited,
            Some(&expected),
            args.optimistic.force,
        )?,
        ExternalTarget::Readme => edit_snippet(
            library,
            &original.id.to_string(),
            &EditOptions {
                readme: Some(Some(edited)),
                if_hash: Some(expected),
                force: args.optimistic.force,
                ..EditOptions::default()
            },
        )?,
        ExternalTarget::Content(fragment) => edit_snippet(
            library,
            &original.id.to_string(),
            &EditOptions {
                fragment_selector: Some(fragment),
                content: Some(edited),
                if_hash: Some(expected),
                force: args.optimistic.force,
                ..EditOptions::default()
            },
        )?,
        ExternalTarget::Note(fragment) => edit_snippet(
            library,
            &original.id.to_string(),
            &EditOptions {
                fragment_selector: Some(fragment),
                note: Some(Some(edited)),
                if_hash: Some(expected),
                force: args.optimistic.force,
                ..EditOptions::default()
            },
        )?,
    };
    let action = if created { "created" } else { "updated" };
    print_mutation(action, &snippet, Some(&changes), args.brief, output)
}

fn create_external_snippet(
    library: &Library,
    catalog: &CatalogSnapshot,
    args: &EditArgs,
    config: &AppConfig,
) -> Result<(Snippet, bool)> {
    let (selector_folder, title) = split_create_selector(&args.selector)?;
    let folder = selector_folder
        .or_else(|| args.folder.clone())
        .or_else(|| config.default_folder.clone());
    if let Some(snippet) =
        library.find_by_folder_and_title(catalog, folder.as_deref().unwrap_or_default(), &title)?
    {
        return Ok((snippet.clone(), false));
    }
    let tags = if args.tags.is_empty() {
        config.default_tags.clone()
    } else {
        args.tags.clone()
    };
    create_snippet(
        library,
        &CreateOptions {
            title,
            folder,
            tags,
            language: args
                .language
                .clone()
                .or_else(|| config.default_language.clone())
                .unwrap_or_else(|| "text".to_owned()),
            ..CreateOptions::default()
        },
    )
    .map(|snippet| (snippet, true))
}

fn split_create_selector(selector: &str) -> Result<(Option<String>, String)> {
    let Some((folder, title)) = selector.rsplit_once('/') else {
        return Ok((None, selector.to_owned()));
    };
    if title.is_empty() {
        return Err(SnipError::usage(
            "cannot create a snippet from a selector with an empty title",
        ));
    }
    Ok((Some(folder.to_owned()), title.to_owned()))
}

enum ExternalTarget {
    Metadata,
    Readme,
    Content(String),
    Note(String),
}

fn external_target_dir(
    package_path: &Path,
    fragment_path: Option<&Path>,
    note_relative_path: Option<&str>,
    target: &ExternalTarget,
) -> Option<PathBuf> {
    editor_dir_for_target(
        package_path,
        fragment_path,
        note_relative_path,
        external_target_kind(target),
    )
}

fn external_target_kind(target: &ExternalTarget) -> EditorTargetKind {
    match target {
        ExternalTarget::Metadata => EditorTargetKind::Metadata,
        ExternalTarget::Readme => EditorTargetKind::Readme,
        ExternalTarget::Content(_) => EditorTargetKind::Content,
        ExternalTarget::Note(_) => EditorTargetKind::Note,
    }
}

fn read_optional_text(inline: Option<&str>, path: Option<&str>) -> Result<Option<String>> {
    match inline {
        Some(value) => Ok(Some(value.to_owned())),
        None => read_optional_file(path),
    }
}

fn read_optional_file(path: Option<&str>) -> Result<Option<String>> {
    let Some(path) = path else {
        return Ok(None);
    };
    if path == "-" {
        let mut value = String::new();
        io::stdin().read_to_string(&mut value)?;
        return Ok(Some(value));
    }
    fs::read_to_string(path)
        .map(Some)
        .map_err(|error| SnipError::io(format!("cannot read {path:?}: {error}")))
}

/// Whether the external editor would open a fragment's content.
fn edits_content(args: &EditArgs) -> bool {
    !(args.metadata_editor || args.readme_editor || args.note_editor)
}

fn edit_has_create_incompatible_changes(args: &EditArgs) -> bool {
    args.title.is_some()
        || args.clear_tags
        || args.pin
        || args.unpin
        || args.lock
        || args.unlock
        || args.fragment_title.is_some()
        || args.content.is_some()
        || args.content_file.is_some()
        || args.note.is_some()
        || args.note_file.is_some()
        || args.clear_note
        || args.readme.is_some()
        || args.readme_file.is_some()
        || args.clear_readme
}

fn edit_has_creation_options(args: &EditArgs) -> bool {
    args.folder.is_some() || !args.tags.is_empty() || args.language.is_some()
}

fn edit_has_structured_changes(args: &EditArgs) -> bool {
    args.title.is_some()
        || args.folder.is_some()
        || !args.tags.is_empty()
        || args.clear_tags
        || args.pin
        || args.unpin
        || args.lock
        || args.unlock
        || args.fragment_title.is_some()
        || args.language.is_some()
        || args.content.is_some()
        || args.content_file.is_some()
        || args.note.is_some()
        || args.note_file.is_some()
        || args.clear_note
        || args.readme.is_some()
        || args.readme_file.is_some()
        || args.clear_readme
}

/// The fragment content and `--if-hash` a structured edit writes with. With
/// `--lines`, the replacement is spliced into the fragment as read now, and the
/// write is pinned to that read's fingerprint unless `--if-hash` or `--force`
/// already says otherwise, so lines cannot land in a fragment that moved.
fn replacement_content(
    library: &Library,
    selector: &str,
    fragment: Option<&str>,
    lines: Option<&str>,
    content: Option<String>,
    optimistic: &OptimisticArgs,
) -> Result<(Option<String>, Option<Fingerprint>)> {
    let if_hash = fingerprint(optimistic.if_hash.as_deref())?;
    let (Some(lines), Some(replacement)) = (lines, content.as_deref()) else {
        return Ok((content, if_hash));
    };
    let range = LineRange::parse(lines)?;
    let snippet = library.resolve_one(selector)?;
    let current = library.resolve_fragment(&snippet, fragment)?;
    let spliced = splice_lines(&current.content, range, replacement)?;
    let pinned = if optimistic.force {
        if_hash
    } else {
        Some(if_hash.unwrap_or_else(|| snippet.fingerprint.clone()))
    };
    Ok((Some(spliced), pinned))
}

fn fingerprint(value: Option<&str>) -> Result<Option<Fingerprint>> {
    value.map(Fingerprint::expected).transpose()
}

#[cfg(test)]
mod tests {
    use super::{EditorTargetKind, ExternalTarget, external_target_kind, split_create_selector};

    #[test]
    fn external_edit_targets_map_to_shared_target_kinds() {
        assert_eq!(
            external_target_kind(&ExternalTarget::Metadata),
            EditorTargetKind::Metadata
        );
        assert_eq!(
            external_target_kind(&ExternalTarget::Readme),
            EditorTargetKind::Readme
        );
        assert_eq!(
            external_target_kind(&ExternalTarget::Content(String::new())),
            EditorTargetKind::Content
        );
        assert_eq!(
            external_target_kind(&ExternalTarget::Note(String::new())),
            EditorTargetKind::Note
        );
    }

    #[test]
    fn create_selector_splits_nested_folders_and_rejects_trailing_slashes() {
        assert_eq!(
            split_create_selector("foo/bar").unwrap(),
            (Some("foo".to_owned()), "bar".to_owned())
        );
        assert_eq!(
            split_create_selector("a/b/c").unwrap(),
            (Some("a/b".to_owned()), "c".to_owned())
        );
        assert_eq!(
            split_create_selector("title").unwrap(),
            (None, "title".to_owned())
        );
        assert!(split_create_selector("foo/").is_err());
    }
}

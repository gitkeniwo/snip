use std::path::PathBuf;

use uuid::Uuid;

use crate::domain::FolderFilter;
use crate::error::{Result, SnipError};
use crate::external_editor::{EditorTargetKind, editor_dir_for_target, resolve_editor_cwd};
use crate::git::GitAction;
use crate::service::{
    CreateOptions, EditOptions, FragmentEditOptions, create_folder, create_snippet, delete_folder,
    delete_snippet, delete_tag, edit_fragment, edit_snippet, move_folder, purge_snippet,
    remove_fragment, rename_tag,
};

use crate::tui::app::input::gist::GistAction;
use crate::tui::app::types::{App, Effect};
use crate::tui::editor::{EditRequest, EditTarget};
use crate::tui::modal::{Modal, ModalAction, PickerModal};
use crate::tui::state::{Pane, StatusLevel};

const SYMLINK_NOTICE: &str = " · update symlinks to it";

impl App {
    pub(super) fn perform_modal_action(
        &mut self,
        action: ModalAction,
        value: Option<&str>,
    ) -> Result<(Vec<Effect>, String)> {
        let input = || {
            value
                .map(str::trim)
                .ok_or_else(|| SnipError::usage("modal input is unavailable"))
        };
        let message = match action {
            ModalAction::RenameSnippet { id } => {
                let before = self.subscribed_path(id);
                let (updated, _) = edit_snippet(
                    &self.library,
                    &id.to_string(),
                    &EditOptions {
                        title: Some(input()?.to_owned()),
                        ..EditOptions::default()
                    },
                )?;
                self.apply_snippet_update(updated);
                return Ok((
                    Vec::new(),
                    self.with_symlink_notice("snippet renamed", id, before),
                ));
            }
            ModalAction::RenameFragment { id, fragment_index } => {
                let title = input()?;
                if title.is_empty() {
                    return Err(SnipError::usage("fragment title cannot be empty"));
                }
                let (updated, _) = edit_fragment(
                    &self.library,
                    &id.to_string(),
                    &(fragment_index + 1).to_string(),
                    &FragmentEditOptions {
                        title: Some(title.to_owned()),
                        ..FragmentEditOptions::default()
                    },
                )?;
                self.apply_snippet_update(updated);
                return Ok((Vec::new(), "fragment renamed".to_owned()));
            }
            ModalAction::DeleteFragment { id, fragment_index } => {
                let (updated, _) = remove_fragment(
                    &self.library,
                    &id.to_string(),
                    &(fragment_index + 1).to_string(),
                    None,
                    false,
                )?;
                self.apply_snippet_update(updated);
                return Ok((Vec::new(), "fragment deleted".to_owned()));
            }
            ModalAction::MoveSnippet { id } => {
                let before = self.subscribed_path(id);
                let (updated, _) = edit_snippet(
                    &self.library,
                    &id.to_string(),
                    &EditOptions {
                        folder: Some(input()?.to_owned()),
                        ..EditOptions::default()
                    },
                )?;
                self.apply_snippet_update(updated);
                return Ok((
                    Vec::new(),
                    self.with_symlink_notice("snippet moved", id, before),
                ));
            }
            ModalAction::EditTags { id } => {
                let tags = input()?
                    .split(',')
                    .map(str::trim)
                    .filter(|tag| !tag.is_empty())
                    .map(ToOwned::to_owned)
                    .collect::<Vec<_>>();
                let (updated, _) = edit_snippet(
                    &self.library,
                    &id.to_string(),
                    &EditOptions {
                        tags: Some(tags),
                        ..EditOptions::default()
                    },
                )?;
                self.apply_snippet_update(updated);
                return Ok((Vec::new(), "tags updated".to_owned()));
            }
            ModalAction::EditLanguage { id, fragment_index } => {
                let before = self.subscribed_path(id);
                let (updated, _) = edit_snippet(
                    &self.library,
                    &id.to_string(),
                    &EditOptions {
                        fragment_selector: Some((fragment_index + 1).to_string()),
                        language: Some(input()?.to_owned()),
                        ..EditOptions::default()
                    },
                )?;
                self.apply_snippet_update(updated);
                return Ok((
                    Vec::new(),
                    self.with_symlink_notice("language updated", id, before),
                ));
            }
            ModalAction::DeleteSnippet { id } => {
                delete_snippet(&self.library, &id.to_string(), None, false)?;
                self.apply_snippet_delete(id);
                return Ok((Vec::new(), "snippet moved to trash".to_owned()));
            }
            ModalAction::ForceEdit(request) => {
                return Ok((vec![Effect::ForceSave(request)], String::new()));
            }
            ModalAction::GitCommit => {
                let message = input()?;
                if message.is_empty() {
                    return Err(SnipError::usage("commit message cannot be empty"));
                }
                self.git_effect(GitAction::Commit {
                    message: Some(message.to_owned()),
                });
                return Ok((Vec::new(), String::new()));
            }
            ModalAction::GitAutoCommitInterval => {
                let minutes = input()?.parse::<u32>().map_err(|_| {
                    SnipError::usage("automatic commit interval must be whole minutes")
                })?;
                self.persist_git_settings(Some(minutes), None, None, None)?;
                return Ok((Vec::new(), format!("automatic interval: {minutes} min")));
            }
            ModalAction::PickTheme => {
                let name = input()?;
                self.preview_theme(name)?;
                self.theme_preview = None;
                let appearance = self.theme_source.appearance;
                let mut config = match crate::config::AppConfig::load_from(&self.config_path) {
                    Ok(config) => config,
                    Err(error) => {
                        self.set_status(
                            format!("theme changed for this session: {error}"),
                            StatusLevel::Error,
                        );
                        return Ok((Vec::new(), String::new()));
                    }
                };
                let tui = config
                    .tui
                    .get_or_insert_with(crate::config::TuiConfig::default);
                match appearance {
                    crate::theme::Appearance::Light => {
                        tui.light_theme = Some(name.to_owned());
                        self.theme_config.light_theme = Some(name.to_owned());
                    }
                    crate::theme::Appearance::Dark => {
                        tui.dark_theme = Some(name.to_owned());
                        self.theme_config.dark_theme = Some(name.to_owned());
                    }
                }
                if let Err(error) = config.save_to(&self.config_path) {
                    self.set_status(
                        format!("theme changed for this session: {error}"),
                        StatusLevel::Error,
                    );
                    return Ok((Vec::new(), String::new()));
                }
                return Ok((Vec::new(), format!("theme: {name}")));
            }
            ModalAction::CreateTitle => {
                let title = input()?;
                if title.is_empty() {
                    return Err(SnipError::usage("snippet title cannot be empty"));
                }
                self.open_create_folder_picker(ModalAction::CreateFolder {
                    title: title.to_owned(),
                });
                return Ok((Vec::new(), String::new()));
            }
            ModalAction::CreateFolder { title } => {
                let current = self.default_language.clone();
                let mut picker = PickerModal::new(
                    "Language",
                    self.language_picker_items(),
                    ModalAction::CreateLanguage {
                        title,
                        folder: input()?.to_owned(),
                    },
                )
                .allow_custom()
                .with_current_value(current.clone());
                if let Some(language) = crate::language::info(&current) {
                    picker.select_value(language.aliases[0]);
                } else {
                    picker.set_filter(current);
                }
                self.modal = Some(Modal::Picker(picker));
                return Ok((Vec::new(), String::new()));
            }
            ModalAction::CreateLanguage { title, folder } => {
                let created = create_snippet(
                    &self.library,
                    &CreateOptions {
                        title,
                        folder: (!folder.is_empty()).then_some(folder),
                        tags: self.default_tags.clone(),
                        language: input()?.to_owned(),
                        content: String::new(),
                        ..CreateOptions::default()
                    },
                )?;
                let fragment = created
                    .loaded_fragments
                    .first()
                    .ok_or_else(|| SnipError::validation("new snippet has no fragment"))?;
                let suffix = std::path::Path::new(&fragment.file)
                    .extension()
                    .and_then(|value| value.to_str())
                    .unwrap_or("txt")
                    .to_owned();
                let request = EditRequest {
                    snippet_id: created.id,
                    target: EditTarget::Content {
                        fragment_id: fragment.id,
                    },
                    expected: created.fingerprint.clone(),
                    original: fragment.content.clone(),
                    edited: None,
                    suffix,
                };
                let leaf_dir = editor_dir_for_target(
                    &created.package_path,
                    Some(&fragment.absolute_path),
                    fragment.note.as_deref(),
                    EditorTargetKind::Content,
                );
                let cwd = resolve_editor_cwd(
                    self.library.root(),
                    &created.package_path,
                    leaf_dir.as_deref(),
                    self.editor_cwd,
                );
                self.rescan()?;
                self.selected_id = Some(created.id);
                if let Some(index) = self
                    .visible
                    .iter()
                    .position(|row| row.snippet_id == created.id)
                {
                    self.list_state.select(Some(index));
                }
                self.focus = Pane::List;
                return Ok((
                    vec![Effect::SpawnEditor { request, cwd }],
                    "snippet created".to_owned(),
                ));
            }
            ModalAction::CreateFolderUnder { .. } => {
                create_folder(&self.library, input()?)?;
                "folder created".to_owned()
            }
            // Mirrors `snip folder rename`: the new name is a single path component and
            // the folder keeps its parent. Reparenting is `MoveFolder` / `snip folder move`.
            ModalAction::RenameFolder { path } => {
                let name = input()?;
                if name.is_empty() {
                    return Err(SnipError::usage("folder name cannot be empty"));
                }
                if std::path::Path::new(name).components().count() != 1 {
                    return Err(SnipError::usage(
                        "new folder name must be one path component",
                    ));
                }
                let target = std::path::Path::new(&path)
                    .parent()
                    .unwrap_or_else(|| std::path::Path::new(""))
                    .join(name);
                let target = target.to_string_lossy().replace('\\', "/");
                let notice = self.folder_symlink_notice(&path);
                move_folder(&self.library, &path, &target)?;
                format!("folder renamed{notice}")
            }
            // Mirrors `snip folder move`: the picked destination becomes the new parent.
            ModalAction::MoveFolder { path } => {
                let parent = input()?;
                let name = std::path::Path::new(&path)
                    .file_name()
                    .and_then(|value| value.to_str())
                    .ok_or_else(|| SnipError::usage("folder has no name"))?;
                let target = if parent.is_empty() {
                    name.to_owned()
                } else {
                    format!("{parent}/{name}")
                };
                if target == path {
                    return Err(SnipError::usage("folder is already in that location"));
                }
                let notice = self.folder_symlink_notice(&path);
                move_folder(&self.library, &path, &target)?;
                format!("folder moved{notice}")
            }
            ModalAction::DeleteFolder { path } => {
                delete_folder(&self.library, &path)?;
                "folder deleted".to_owned()
            }
            ModalAction::RenameTag { tag } => {
                let count = rename_tag(&self.library, &tag, input()?)?;
                format!("tag renamed in {count} snippets")
            }
            ModalAction::DeleteTag { tag } => {
                let count = delete_tag(&self.library, &tag)?;
                format!("tag removed from {count} snippets")
            }
            ModalAction::PurgeSnippet { entry_id } => {
                purge_snippet(&self.library, &entry_id)?;
                self.trash.reload(&self.library)?;
                "trash entry permanently deleted".to_owned()
            }
            ModalAction::GistAttach { id } => {
                let gist = input()?.to_owned();
                crate::gist::parse_gist_id(&gist)?;
                self.spawn_gist(GistAction::Attach(gist), id.to_string());
                return Ok((Vec::new(), String::new()));
            }
            ModalAction::GistDelete { id } => {
                self.spawn_gist(GistAction::Delete, id.to_string());
                return Ok((Vec::new(), String::new()));
            }
            ModalAction::GistDetach { .. } => {
                self.detach_gist();
                return Ok((Vec::new(), String::new()));
            }
            ModalAction::GistPushPublic { id } => {
                let snippet = self.catalog.get(id).cloned();
                if let Some(snippet) = snippet {
                    self.spawn_push(&snippet, true);
                }
                return Ok((Vec::new(), String::new()));
            }
            ModalAction::SubscribeTitle { candidate } => {
                let title = input()?;
                if title.is_empty() {
                    return Err(SnipError::usage("snippet title cannot be empty"));
                }
                self.open_create_folder_picker(ModalAction::SubscribeFolder {
                    candidate,
                    title: title.to_owned(),
                });
                return Ok((Vec::new(), String::new()));
            }
            ModalAction::SubscribeDetach { id } => {
                let (updated, _) = crate::subscribe::ops::detach(&self.library, &id.to_string())?;
                self.keeping_preview_scroll(|app| app.apply_snippet_update(updated));
                return Ok((
                    Vec::new(),
                    "subscription detached; the content is editable".to_owned(),
                ));
            }
            // These stay open while they work; see `submit_subscribe_prompt`.
            ModalAction::SubscribeUrl { .. }
            | ModalAction::SubscribeFile { .. }
            | ModalAction::SubscribeFolder { .. } => return Ok((Vec::new(), String::new())),
        };
        self.rescan()?;
        Ok((Vec::new(), message))
    }

    /// The file that symlinks to a subscribed snippet would point at.
    fn subscribed_path(&self, id: Uuid) -> Option<PathBuf> {
        let snippet = self.catalog.get(id)?;
        let (index, _) = snippet.subscribed_fragment()?;
        let fragment = snippet.loaded_fragments.get(index)?;
        Some(fragment.absolute_path.clone())
    }

    fn with_symlink_notice(&self, message: &str, id: Uuid, before: Option<PathBuf>) -> String {
        if before.is_some() && before != self.subscribed_path(id) {
            format!("{message}{SYMLINK_NOTICE}")
        } else {
            message.to_owned()
        }
    }

    /// Moving a folder moves every package under it.
    fn folder_symlink_notice(&self, folder: &str) -> &'static str {
        let holds_subscription = self.catalog.snippets.iter().any(|snippet| {
            snippet.subscribed_fragment().is_some()
                && FolderFilter::recursive(folder).matches(&snippet.folder)
        });
        if holds_subscription {
            SYMLINK_NOTICE
        } else {
            ""
        }
    }
}

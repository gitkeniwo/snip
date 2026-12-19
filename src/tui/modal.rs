mod confirm;
mod input;
mod picker;
mod render;
mod url;

use std::sync::Arc;

use uuid::Uuid;

use super::editor::EditRequest;
use crate::subscribe::{Candidate, GistFiles};

pub use confirm::ConfirmModal;
pub use input::{InputModal, TextInput};
pub use picker::{PickerItem, PickerModal};
pub use render::draw_modal;
pub use url::{Recognized, UrlModal};

#[derive(Clone, Debug)]
pub enum Modal {
    Input(InputModal),
    Confirm(ConfirmModal),
    Picker(PickerModal),
    Url(UrlModal),
}

impl Modal {
    pub fn action(&self) -> &ModalAction {
        match self {
            Self::Input(modal) => &modal.action,
            Self::Confirm(modal) => &modal.action,
            Self::Picker(modal) => &modal.action,
            Self::Url(modal) => &modal.action,
        }
    }

    /// Shows that the answer is being worked on. The prompt stays open, so that
    /// an error can be corrected in it.
    pub fn set_busy(&mut self, label: &'static str) {
        match self {
            Self::Picker(modal) => modal.busy = Some(label),
            Self::Url(modal) => modal.busy = Some(label),
            Self::Input(_) | Self::Confirm(_) => {}
        }
    }

    pub fn is_busy(&self) -> bool {
        match self {
            Self::Picker(modal) => modal.busy.is_some(),
            Self::Url(modal) => modal.busy.is_some(),
            Self::Input(_) | Self::Confirm(_) => false,
        }
    }

    /// Ends the work started with [`Modal::set_busy`].
    pub fn fail(&mut self, message: String, hint: Option<String>) {
        match self {
            Self::Picker(modal) => modal.busy = None,
            Self::Url(modal) => {
                modal.busy = None;
                modal.hint = hint;
            }
            Self::Input(_) | Self::Confirm(_) => {}
        }
        self.set_error(message);
    }

    pub fn set_error(&mut self, error: impl Into<String>) {
        let error = Some(error.into());
        match self {
            Self::Input(modal) => modal.error = error,
            Self::Confirm(modal) => modal.error = error,
            Self::Picker(modal) => modal.error = error,
            Self::Url(modal) => modal.error = error,
        }
    }
}

#[derive(Clone, Debug)]
pub enum ModalAction {
    RenameSnippet {
        id: Uuid,
    },
    RenameFragment {
        id: Uuid,
        fragment_index: usize,
    },
    DeleteFragment {
        id: Uuid,
        fragment_index: usize,
    },
    MoveSnippet {
        id: Uuid,
    },
    EditTags {
        id: Uuid,
    },
    EditLanguage {
        id: Uuid,
        fragment_index: usize,
    },
    DeleteSnippet {
        id: Uuid,
    },
    ForceEdit(EditRequest),
    CreateTitle,
    CreateFolder {
        title: String,
    },
    CreateLanguage {
        title: String,
        folder: String,
    },
    CreateFolderUnder {
        parent: String,
    },
    RenameFolder {
        path: String,
    },
    MoveFolder {
        path: String,
    },
    DeleteFolder {
        path: String,
    },
    RenameTag {
        tag: String,
    },
    DeleteTag {
        tag: String,
    },
    PurgeSnippet {
        entry_id: String,
    },
    GitCommit,
    GitAutoCommitInterval,
    PickTheme,
    GistAttach {
        id: Uuid,
    },
    GistDelete {
        id: Uuid,
    },
    GistDetach {
        id: Uuid,
    },
    GistPushPublic {
        id: Uuid,
    },
    /// `attach` is the snippet to subscribe, or `None` to create one.
    SubscribeUrl {
        attach: Option<Uuid>,
    },
    SubscribeFile {
        attach: Option<Uuid>,
        gist: Arc<GistFiles>,
    },
    SubscribeTitle {
        candidate: Arc<Candidate>,
    },
    SubscribeFolder {
        candidate: Arc<Candidate>,
        title: String,
    },
    SubscribeDetach {
        id: Uuid,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn language_picker() -> PickerModal {
        PickerModal::new(
            "Language",
            vec![
                PickerItem::with_keywords("JavaScript", "javascript", ["js", "node"]),
                PickerItem::with_keywords("C", "c", ["c"]),
                PickerItem::with_keywords("TypeScript", "typescript", ["ts"]),
            ],
            ModalAction::CreateTitle,
        )
        .allow_custom()
        .with_current_value("javascript")
    }

    #[test]
    fn picker_ranks_exact_primary_matches_before_substrings() {
        let mut picker = language_picker();
        picker.set_filter("c");
        let filtered = picker.filtered();
        assert_eq!(filtered[0].label, "C");
        assert_eq!(filtered[1].label, "JavaScript");
    }

    #[test]
    fn picker_searches_keywords_and_only_offers_custom_values_without_an_exact_match() {
        let mut picker = language_picker();
        picker.set_filter("ts");
        let filtered = picker.filtered();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].value, "typescript");

        picker.set_filter("my-dsl");
        let filtered = picker.filtered();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].label, "use “my-dsl”");
        assert_eq!(filtered[0].value, "my-dsl");
        assert_eq!(
            picker.title(),
            "Language (javascript) · 0 matches · ⏎ direct use"
        );
    }

    #[test]
    fn picker_title_reports_current_value_and_real_match_count() {
        let mut picker = language_picker();
        picker.set_filter("script");
        assert_eq!(picker.title(), "Language (javascript) · 2 matches");
    }

    #[test]
    fn replacing_items_rebuilds_the_filtered_cache() {
        let mut picker = language_picker();
        picker.set_filter("python");
        picker.replace_items(vec![PickerItem::new("Python", "python")]);
        assert_eq!(picker.filtered().len(), 1);
        assert_eq!(picker.filtered()[0].value, "python");
    }
}

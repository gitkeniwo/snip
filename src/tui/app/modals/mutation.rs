use crate::domain::Snippet;
use crate::error::Result;
use crate::service::{EditOptions, edit_snippet};

use crate::tui::app::types::App;
use crate::tui::state::StatusLevel;

impl App {
    pub(in super::super) fn toggle_pin(&mut self) {
        let Some(snippet) = self.selected_snippet().cloned() else {
            return;
        };
        let result = edit_snippet(
            &self.library,
            &snippet.id.to_string(),
            &EditOptions {
                pinned: Some(!snippet.pinned),
                force: snippet.locked,
                ..EditOptions::default()
            },
        );
        self.finish_snippet_mutation(result.map(|(updated, _)| updated));
    }

    pub(in super::super) fn toggle_lock(&mut self) {
        let Some(snippet) = self.selected_snippet().cloned() else {
            return;
        };
        let result = edit_snippet(
            &self.library,
            &snippet.id.to_string(),
            &EditOptions {
                locked: Some(!snippet.locked),
                force: snippet.locked,
                ..EditOptions::default()
            },
        );
        self.finish_snippet_mutation(result.map(|(updated, _)| updated));
    }

    fn finish_snippet_mutation(&mut self, result: Result<Snippet>) {
        match result {
            Ok(updated) => {
                self.apply_snippet_update(updated);
                self.set_status("snippet updated", StatusLevel::Info);
            }
            Err(error) => self.set_status(error.to_string(), StatusLevel::Error),
        }
    }

    pub(in super::super) fn mutable_selected(&mut self) -> Option<Snippet> {
        let snippet = self.selected_snippet()?.clone();
        if snippet.locked {
            self.set_status("snippet is locked", StatusLevel::Error);
            None
        } else {
            Some(snippet)
        }
    }
}

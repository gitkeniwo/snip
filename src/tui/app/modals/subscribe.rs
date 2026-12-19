use std::sync::Arc;

use uuid::Uuid;

use crate::error::{Result, SnipError};
use crate::subscribe::{AddOptions, AttachTarget, parse};

use crate::tui::app::subscribe::Wanted;
use crate::tui::app::types::App;
use crate::tui::modal::{Modal, ModalAction};

impl App {
    /// Handles the prompts that stay open while their answer is worked on, so
    /// that an error leaves what was typed in place. Returns whether the open
    /// modal is one of them.
    pub(super) fn submit_subscribe_prompt(&mut self) -> bool {
        let Some(modal) = &self.modal else {
            return false;
        };
        let action = match modal.action() {
            action @ (ModalAction::SubscribeUrl { .. }
            | ModalAction::SubscribeFile { .. }
            | ModalAction::SubscribeFolder { .. }) => action.clone(),
            _ => return false,
        };
        if modal.is_busy() {
            return true;
        }
        let value = match modal {
            Modal::Url(url) => Some(url.input.value.trim().to_owned()),
            Modal::Picker(picker) => picker.selected_value(),
            Modal::Input(_) | Modal::Confirm(_) => None,
        };
        let started = value
            .ok_or_else(|| SnipError::usage("no matching item"))
            .and_then(|value| self.start_prompt_work(action, &value));
        if let Some(modal) = &mut self.modal {
            match started {
                Ok(label) => modal.set_busy(label),
                Err(error) => modal.fail(error.message, error.hint),
            }
        }
        true
    }

    fn start_prompt_work(&mut self, action: ModalAction, value: &str) -> Result<&'static str> {
        let unavailable = || SnipError::io("subscriptions are unavailable");
        match action {
            ModalAction::SubscribeUrl { attach } => {
                parse(value)?;
                let target = self.attach_target(attach)?;
                self.start_search(Wanted::Url(value.to_owned()), target)
                    .then_some("fetching…")
                    .ok_or_else(unavailable)
            }
            ModalAction::SubscribeFile { attach, gist } => {
                let choice = value
                    .parse::<usize>()
                    .ok()
                    .and_then(|index| gist.files.get(index))
                    .ok_or_else(|| SnipError::usage("no matching item"))?;
                let wanted = Wanted::GistFile(Box::new(choice.clone()), gist.notices.clone());
                let target = self.attach_target(attach)?;
                self.start_search(wanted, target)
                    .then_some("fetching…")
                    .ok_or_else(unavailable)
            }
            ModalAction::SubscribeFolder { candidate, title } => {
                let options = AddOptions {
                    title: Some(title),
                    folder: (!value.is_empty()).then(|| value.to_owned()),
                    tags: self.default_tags.clone(),
                    update: None,
                };
                self.start_add(Arc::clone(&candidate), options)
                    .then_some("creating…")
                    .ok_or_else(unavailable)
            }
            _ => Err(unavailable()),
        }
    }

    /// Taken when the fetch starts, so that the diff compares with the text
    /// that is on screen at that time.
    fn attach_target(&self, id: Option<Uuid>) -> Result<Option<AttachTarget>> {
        let Some(id) = id else {
            return Ok(None);
        };
        let snippet = self
            .catalog
            .get(id)
            .ok_or_else(|| SnipError::not_found("the snippet no longer exists"))?;
        AttachTarget::of(snippet).map(Some)
    }
}

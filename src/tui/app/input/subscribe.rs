use uuid::Uuid;

use crate::domain::UpdateRule;
use crate::subscribe::{SubState, Subscription, Target, ops, parse};
use crate::tui::app::subscribe::{DiffPurpose, RunKind};
use crate::tui::app::types::{App, Effect};
use crate::tui::modal::{ConfirmModal, Modal, ModalAction, UrlModal};
use crate::tui::state::StatusLevel;

impl App {
    pub(in super::super) fn toggle_subscribed_filter(&mut self) {
        self.flip_subscribed_filter();
        self.set_status(
            if self.filter.subscribed {
                "showing subscribed snippets only"
            } else {
                "showing all snippets"
            },
            StatusLevel::Info,
        );
    }

    pub(in super::super) fn open_subscribe_panel(&mut self) {
        self.show_help = false;
        self.help.close();
        self.search.active = false;
        self.trash.open = false;
        self.git.open = false;
        self.gist.open = false;
        self.subscribe.open = true;
        self.subscribe.direct = false;
        self.subscribe.scroll = 0;
    }

    pub(in super::super) fn close_subscribe_panel(&mut self) {
        self.subscribe.open = false;
        self.subscribe.view = None;
        self.subscribe.direct = false;
        self.subscribe.abandon_request();
    }

    /// Closes the diff first, then the panel. A diff that was opened from the
    /// list closes both.
    pub(in super::super) fn dismiss_subscribe_panel(&mut self) {
        if self.subscribe.direct || self.subscribe.view.take().is_none() {
            self.close_subscribe_panel();
        }
    }

    fn selected_subscription(&self) -> Option<Subscription> {
        self.selected_snippet().and_then(Subscription::of)
    }

    pub(in super::super) fn update_subscription(&mut self) {
        if self.subscribe.view.is_some() {
            return self.apply_reviewed_diff();
        }
        let Some(subscription) = self.selected_subscription() else {
            return;
        };
        // Pulling would replace the local edits, so show what would be lost.
        let edited = self
            .subscriptions
            .get(&subscription.snippet_id)
            .is_some_and(|badge| badge.state == SubState::Edited);
        if edited {
            self.review_subscription();
        } else {
            self.start_run(RunKind::UpdateOne, vec![subscription]);
        }
    }

    pub(in super::super) fn review_subscription(&mut self) {
        if self.subscribe.is_writing() {
            return;
        }
        let Some(subscription) = self.selected_subscription() else {
            return;
        };
        if !self.subscribe.open {
            self.open_subscribe_panel();
            self.subscribe.direct = true;
        }
        self.start_review(subscription);
    }

    pub(in super::super) fn apply_reviewed_diff(&mut self) {
        let Some(view) = &mut self.subscribe.view else {
            return;
        };
        view.notice = None;
        match view.reviewed.purpose.clone() {
            DiffPurpose::Pull {
                subscription,
                digest,
            } => self.start_apply(*subscription, digest),
            DiffPurpose::Attach { target, candidate } => {
                self.start_attach(*target, candidate, true);
            }
        }
    }

    pub(in super::super) fn cycle_subscription_rule(&mut self) {
        let Some(subscription) = self.selected_subscription() else {
            return;
        };
        let next = match subscription.record.rule() {
            None => Some(UpdateRule::Manual),
            Some(UpdateRule::Manual) => Some(UpdateRule::Check),
            Some(UpdateRule::Check) => Some(UpdateRule::Apply),
            Some(UpdateRule::Apply) => None,
        };
        match ops::set_rule(&self.library, &subscription.snippet_id.to_string(), next) {
            Ok((updated, _)) => {
                self.keeping_preview_scroll(|app| app.apply_snippet_update(updated));
                let rule = rule_text(next, self.subscribe.default_rule);
                self.set_status(format!("update rule: {rule}"), StatusLevel::Info);
            }
            Err(error) => self.set_status(error.to_string(), StatusLevel::Error),
        }
    }

    pub(in super::super) fn cycle_startup_rule(&mut self) {
        let next = match self.subscribe.default_rule {
            UpdateRule::Manual => UpdateRule::Check,
            UpdateRule::Check => UpdateRule::Apply,
            UpdateRule::Apply => UpdateRule::Manual,
        };
        match self.persist_startup_rule(next) {
            Ok(()) => self.set_status(
                format!("sync on startup: {}", next.label()),
                StatusLevel::Info,
            ),
            Err(error) => self.set_status(error.to_string(), StatusLevel::Error),
        }
    }

    fn persist_startup_rule(&mut self, rule: UpdateRule) -> crate::error::Result<()> {
        let mut config = crate::config::AppConfig::load_from(&self.config_path)?;
        config
            .subscribe
            .get_or_insert_with(crate::config::SubscribeConfig::default)
            .update = rule;
        config.save_to(&self.config_path)?;
        self.subscribe.default_rule = rule;
        Ok(())
    }

    pub(in super::super) fn open_subscription_detach(&mut self) {
        let Some(snippet) = self.selected_snippet() else {
            return;
        };
        let id = snippet.id;
        self.modal = Some(Modal::Confirm(ConfirmModal::new(
            "Detach this subscription?",
            "The snippet stops following its source. The content stays and can be edited again.",
            ModalAction::SubscribeDetach { id },
            false,
        )));
    }

    pub(in super::super) fn check_subscription(&mut self) {
        if let Some(subscription) = self.selected_subscription() {
            self.start_run(RunKind::CheckOne, vec![subscription]);
        }
    }

    pub(in super::super) fn check_subscriptions(&mut self) {
        let items = self.all_subscriptions();
        self.start_run(RunKind::Check, items);
    }

    pub(in super::super) fn update_all_subscriptions(&mut self) {
        let items = self.all_subscriptions();
        self.start_run(RunKind::UpdateAll, items);
    }

    fn all_subscriptions(&self) -> Vec<Subscription> {
        self.catalog
            .snippets
            .iter()
            .filter_map(Subscription::of)
            .collect()
    }

    /// `attach` is the snippet to subscribe, or `None` to create one.
    pub(in super::super) fn open_subscribe_url(&mut self, attach: Option<Uuid>) {
        let title = if attach.is_some() {
            "Subscribe this snippet to a URL"
        } else {
            "New snippet from a URL"
        };
        self.modal = Some(Modal::Url(UrlModal::new(
            title,
            ModalAction::SubscribeUrl { attach },
        )));
    }

    pub(in super::super) fn open_subscribe_attach(&mut self) {
        if let Some(id) = self.selected_snippet().map(|snippet| snippet.id) {
            self.open_subscribe_url(Some(id));
        }
    }

    fn subscription_url(&self) -> Option<&str> {
        let (_, record) = self.selected_snippet()?.subscribed_fragment()?;
        Some(&record.url)
    }

    pub(in super::super) fn copy_subscription_url(&mut self) -> Vec<Effect> {
        self.subscription_url()
            .map(|url| Effect::CopyToClipboard {
                text: url.to_owned(),
                label: "source URL".to_owned(),
            })
            .into_iter()
            .collect()
    }

    pub(in super::super) fn open_subscription_in_browser(&mut self) -> Vec<Effect> {
        let Some(parsed) = self.subscription_url().map(parse) else {
            return Vec::new();
        };
        // A manifest can hold anything; only a URL that parses is handed on.
        match parsed.map(|parsed| parsed.target) {
            Ok(Target::File(source)) => vec![Effect::OpenUrl(source.browser_url)],
            Ok(Target::Gist(page)) => vec![Effect::OpenUrl(page.browser_url)],
            Err(error) => {
                self.set_status(error.to_string(), StatusLevel::Error);
                Vec::new()
            }
        }
    }
}

/// A subscription's rule, naming the one it inherits.
pub(crate) fn rule_text(rule: Option<UpdateRule>, default: UpdateRule) -> String {
    match rule {
        Some(rule) => rule.label().to_owned(),
        None => format!("same as library ({})", default.label()),
    }
}

/// What a rule does on startup, in a few words.
pub(crate) fn rule_summary(rule: UpdateRule) -> &'static str {
    match rule {
        UpdateRule::Manual => "do nothing until you check or update",
        UpdateRule::Check => "look for updates, leave files alone",
        UpdateRule::Apply => "look for updates and write them",
    }
}

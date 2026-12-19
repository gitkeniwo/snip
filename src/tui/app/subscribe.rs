//! Background work for subscriptions: what is running, how its results reach
//! the app, and the sync on start.
//!
//! There are two independent slots. A *run* goes through one or more existing
//! subscriptions, a *request* serves a prompt or the diff view. Nothing here
//! waits for a thread; results arrive as [`SubscribeEvent`]s.

use std::sync::Arc;
use std::sync::mpsc::Sender;

use uuid::Uuid;

use crate::domain::{Snippet, UpdateRule};
use crate::error::SnipError;
use crate::filesystem::Library;
use crate::git::RepoState;
use crate::subscribe::ops;
use crate::subscribe::{
    Action, AddOptions, AttachOptions, AttachTarget, Cancel, Candidate, Diff, Fetcher, GistChoice,
    GistFiles, ItemResult, Located, Notice, PullOptions, Reason, Subscription, SyncOptions,
};

use super::super::event::AppEvent;
use super::super::modal::{InputModal, Modal, ModalAction, PickerItem, PickerModal};
use super::super::state::{Filter, Pane, StatusLevel};
use super::super::subscribe_panel::DiffView;
use super::types::App;

pub struct SubscribeState {
    pub open: bool,
    /// `subscribe.update` from the configuration.
    pub default_rule: UpdateRule,
    pub run: Option<SubscribeRun>,
    /// Shown inside the panel, in place of its overview.
    pub view: Option<DiffView>,
    /// The panel was opened for a diff alone: closing it, or having no diff
    /// to show, goes back to where the user was.
    pub direct: bool,
    /// First visible row of the overview, for terminals too short for it.
    pub scroll: usize,
    request: Option<Request>,
    fetcher: Fetcher,
    sender: Option<Sender<AppEvent>>,
    startup_pending: bool,
    last_id: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RunKind {
    /// The sync on start. It never sets a status message.
    Startup,
    Check,
    UpdateAll,
    UpdateOne,
    CheckOne,
}

pub struct SubscribeRun {
    pub id: u64,
    pub kind: RunKind,
    pub total: usize,
    pub done: usize,
    cancel: Cancel,
    tally: Tally,
    /// The message for a run over a single subscription.
    single: Option<(String, StatusLevel)>,
}

#[derive(Default)]
struct Tally {
    updated: usize,
    available: usize,
    edited: usize,
    locked: usize,
    failed: usize,
}

struct Request {
    id: u64,
    label: &'static str,
    /// It changes the library, so quitting waits for it and nothing may
    /// replace it. It never waits for the network.
    writing: bool,
}

/// What a diff would change when it is applied.
#[derive(Clone, Debug)]
pub enum DiffPurpose {
    Pull {
        subscription: Box<Subscription>,
        /// The upstream version that the diff shows.
        digest: String,
    },
    Attach {
        target: Box<AttachTarget>,
        candidate: Arc<Candidate>,
    },
}

#[derive(Clone, Debug)]
pub struct ReviewedDiff {
    pub purpose: DiffPurpose,
    pub diff: Diff,
}

/// An error that can be sent between threads.
#[derive(Clone, Debug)]
pub struct Failure {
    pub message: String,
    pub hint: Option<String>,
}

impl From<SnipError> for Failure {
    fn from(error: SnipError) -> Self {
        Self {
            message: error.message,
            hint: error.hint,
        }
    }
}

/// What a prompt asks the network for.
#[derive(Clone, Debug)]
pub(crate) enum Wanted {
    Url(String),
    GistFile(Box<GistChoice>, Vec<Notice>),
}

#[derive(Clone, Debug)]
pub enum Found {
    Choose(GistFiles),
    New(Arc<Candidate>),
    Attach {
        target: Box<AttachTarget>,
        candidate: Arc<Candidate>,
        diff: Diff,
    },
}

#[derive(Clone, Debug)]
pub enum SubscribeEvent {
    /// One subscription of a run is settled.
    Item {
        run: u64,
        item: Box<ItemResult>,
    },
    /// Applying a diff found something newer. Nothing was written.
    Outdated {
        reviewed: Box<ReviewedDiff>,
        message: String,
    },
    RunFinished {
        run: u64,
    },
    Found {
        request: u64,
        /// The snippet to subscribe, or `None` for a new one.
        attach: Option<Uuid>,
        result: Result<Found, Failure>,
    },
    Reviewed {
        request: u64,
        id: Uuid,
        result: Result<Box<ReviewedDiff>, Failure>,
    },
    /// A snippet was created or attached, or could not be.
    Saved {
        request: u64,
        created: bool,
        notices: Vec<Notice>,
        result: Result<Box<Snippet>, Failure>,
    },
}

impl SubscribeState {
    pub(super) fn new(default_rule: UpdateRule) -> Self {
        Self {
            open: false,
            default_rule,
            run: None,
            view: None,
            direct: false,
            scroll: 0,
            request: None,
            fetcher: Fetcher::from_env(),
            sender: None,
            startup_pending: true,
            last_id: 0,
        }
    }

    #[cfg(all(test, unix))]
    pub(crate) fn set_fetcher(&mut self, fetcher: Fetcher) {
        self.fetcher = fetcher;
    }

    pub(crate) fn is_writing(&self) -> bool {
        self.request.as_ref().is_some_and(|request| request.writing)
    }

    /// What the current request is doing, for the panel.
    pub(crate) fn request_label(&self) -> Option<&'static str> {
        self.request.as_ref().map(|request| request.label)
    }

    /// Ignore the result of a request that nobody is waiting for any more.
    pub(crate) fn abandon_request(&mut self) {
        if !self.is_writing() {
            self.request = None;
        }
    }

    pub(crate) fn cancel_run(&self) {
        if let Some(run) = &self.run {
            run.cancel.cancel();
        }
    }

    pub(crate) fn scroll_by(&mut self, rows: isize) {
        match &mut self.view {
            Some(view) => view.scroll_by(rows),
            None => self.scroll = self.scroll.saturating_add_signed(rows),
        }
    }

    pub(crate) fn scroll_to(&mut self, row: usize) {
        match &mut self.view {
            Some(view) => view.scroll = row,
            None => self.scroll = row,
        }
    }

    pub(crate) fn scroll_half_page(&mut self, direction: isize) {
        let rows = self.view.as_ref().map_or(10, DiffView::half_page);
        self.scroll_by(direction * isize::try_from(rows).unwrap_or(10));
    }

    fn next_id(&mut self) -> u64 {
        self.last_id += 1;
        self.last_id
    }

    /// Registers a request in place of the previous one.
    fn begin(&mut self, label: &'static str, writing: bool) -> Option<(u64, Sender<AppEvent>)> {
        let sender = self.sender.clone()?;
        let id = self.next_id();
        self.request = Some(Request { id, label, writing });
        Some((id, sender))
    }

    /// Ends the request if it is still the one being waited for.
    fn settle(&mut self, id: u64) -> bool {
        let current = self
            .request
            .as_ref()
            .is_some_and(|request| request.id == id);
        if current {
            self.request = None;
        }
        current
    }
}

impl App {
    pub fn set_subscribe_sender(&mut self, sender: Sender<AppEvent>) {
        self.subscribe.sender = Some(sender);
    }

    // -----------------------------------------------------------------------
    // Runs

    /// Starts the sync on start once Git has settled, so that it works on the
    /// library as pulled. Returns whether there is something new to draw.
    pub(crate) fn tick_startup_sync(&mut self) -> bool {
        if !self.subscribe.startup_pending
            || self.should_quit
            || self.pending_quit
            || self.subscribe.run.is_some()
            || self.git_is_settling()
        {
            return false;
        }
        self.subscribe.startup_pending = false;
        let unresolved = self.git.status.as_ref().is_some_and(|status| {
            !status.conflicted.is_empty() || status.state != RepoState::Clean
        });
        if unresolved {
            return false;
        }
        let default_rule = self.subscribe.default_rule;
        let due = self
            .catalog
            .snippets
            .iter()
            .filter(|snippet| {
                !snippet.locked
                    && snippet.subscribed_fragment().is_some_and(|(_, record)| {
                        record.rule().unwrap_or(default_rule) != UpdateRule::Manual
                    })
            })
            .filter_map(Subscription::of)
            .collect();
        self.start_run(RunKind::Startup, due);
        self.subscribe.run.is_some()
    }

    /// Whether the state of the repository is not known yet or about to change.
    fn git_is_settling(&self) -> bool {
        let git = &self.git;
        git.probe_in_flight
            || git.pull_in_flight
            || git.status_in_flight
            || git.auto_commit_in_flight
            || git.operation_queued
            || (git.repo.is_none() && git.unavailable.is_none())
            || (git.repo.is_some() && git.status.is_none())
    }

    /// Does nothing when there is nothing to do or another run is active.
    pub(super) fn start_run(&mut self, kind: RunKind, items: Vec<Subscription>) {
        if items.is_empty() || self.subscribe.run.is_some() || self.pending_quit {
            return;
        }
        let Some(sender) = self.subscribe.sender.clone() else {
            return;
        };
        let id = self.begin_run(kind, items.len());
        let cancel = self.run_cancel();
        let library = self.library.clone();
        let fetcher = self.subscribe.fetcher.clone();
        let default_rule = self.subscribe.default_rule;
        std::thread::spawn(move || {
            let mut progress = |item: &ItemResult| {
                let item = Box::new(item.clone());
                let _ = sender.send(AppEvent::Subscribe(SubscribeEvent::Item { run: id, item }));
            };
            match kind {
                RunKind::Startup => {
                    let options = SyncOptions {
                        default_rule,
                        cancel,
                    };
                    ops::sync(&library, &fetcher, &items, &options, &mut progress);
                }
                RunKind::Check | RunKind::CheckOne => {
                    ops::check(&library, &fetcher, &items, &cancel, &mut progress);
                }
                RunKind::UpdateAll | RunKind::UpdateOne => {
                    let options = PullOptions {
                        cancel,
                        ..PullOptions::default()
                    };
                    // Fails only for an `expected` version, which is not given.
                    let _ = ops::pull(&library, &fetcher, &items, &options, &mut progress);
                }
            }
            let _ = sender.send(AppEvent::Subscribe(SubscribeEvent::RunFinished { run: id }));
        });
    }

    /// Writes the version that was reviewed, or fetches a new diff if that is
    /// no longer what upstream or the library has.
    pub(super) fn start_apply(&mut self, subscription: Subscription, digest: String) {
        let Some(sender) = self.subscribe.sender.clone() else {
            return;
        };
        let id = self.begin_run(RunKind::UpdateOne, 1);
        let cancel = self.run_cancel();
        let library = self.library.clone();
        let fetcher = self.subscribe.fetcher.clone();
        std::thread::spawn(move || {
            let send = |event| {
                let _ = sender.send(AppEvent::Subscribe(event));
            };
            match apply_reviewed(&library, &fetcher, subscription, digest, &cancel) {
                Some(Applied::Item(item)) => send(SubscribeEvent::Item { run: id, item }),
                Some(Applied::Outdated(reviewed, message)) => {
                    send(SubscribeEvent::Outdated { reviewed, message });
                }
                None => {}
            }
            send(SubscribeEvent::RunFinished { run: id });
        });
    }

    fn begin_run(&mut self, kind: RunKind, total: usize) -> u64 {
        let id = self.subscribe.next_id();
        self.subscribe.run = Some(SubscribeRun {
            id,
            kind,
            total,
            done: 0,
            cancel: Cancel::default(),
            tally: Tally::default(),
            single: None,
        });
        self.subscription_check_running = true;
        id
    }

    fn run_cancel(&self) -> Cancel {
        self.subscribe
            .run
            .as_ref()
            .map(|run| run.cancel.clone())
            .unwrap_or_default()
    }

    /// Stops the run before exiting. Waits for a write in progress, never for
    /// the network; the thread is left to end with the process.
    pub(crate) fn finish_subscription_run(&mut self) {
        if let Some(run) = self.subscribe.run.take() {
            let _ = run.cancel.finish(&self.library);
            self.subscription_check_running = false;
        }
    }

    // -----------------------------------------------------------------------
    // Requests

    /// Fetch what a prompt names. `attach` is the snippet to compare it with.
    pub(super) fn start_search(&mut self, wanted: Wanted, attach: Option<AttachTarget>) -> bool {
        let Some((request, sender)) = self.subscribe.begin("fetching the file…", false) else {
            return false;
        };
        let fetcher = self.subscribe.fetcher.clone();
        std::thread::spawn(move || {
            let id = attach.as_ref().map(|target| target.snippet_id);
            let result = find(&fetcher, wanted, attach).map_err(Failure::from);
            let _ = sender.send(AppEvent::Subscribe(SubscribeEvent::Found {
                request,
                attach: id,
                result,
            }));
        });
        true
    }

    pub(super) fn start_review(&mut self, subscription: Subscription) -> bool {
        let Some((request, sender)) = self.subscribe.begin("fetching the diff…", false) else {
            return false;
        };
        let library = self.library.clone();
        let fetcher = self.subscribe.fetcher.clone();
        std::thread::spawn(move || {
            let id = subscription.snippet_id;
            let result = review(&library, &fetcher, subscription)
                .map(Box::new)
                .map_err(Failure::from);
            let _ = sender.send(AppEvent::Subscribe(SubscribeEvent::Reviewed {
                request,
                id,
                result,
            }));
        });
        true
    }

    pub(super) fn start_add(&mut self, candidate: Arc<Candidate>, options: AddOptions) -> bool {
        let Some((request, sender)) = self.subscribe.begin("creating the snippet…", true) else {
            return false;
        };
        let library = self.library.clone();
        std::thread::spawn(move || {
            let result = ops::add(&library, &candidate, &options)
                .map(Box::new)
                .map_err(Failure::from);
            let _ = sender.send(AppEvent::Subscribe(SubscribeEvent::Saved {
                request,
                created: true,
                notices: candidate.notices.clone(),
                result,
            }));
        });
        true
    }

    /// `confirmed` says that the user has seen what the content changes to.
    pub(super) fn start_attach(
        &mut self,
        target: AttachTarget,
        candidate: Arc<Candidate>,
        confirmed: bool,
    ) -> bool {
        let Some((request, sender)) = self.subscribe.begin("subscribing…", true) else {
            return false;
        };
        let library = self.library.clone();
        std::thread::spawn(move || {
            let send = |event| {
                let _ = sender.send(AppEvent::Subscribe(event));
            };
            let options = AttachOptions {
                force: confirmed,
                ..AttachOptions::default()
            };
            let result = ops::attach(&library, &target, &candidate, &options);
            if let Err(error) = &result
                && let Ok(now) = ops::attach_target(&library, &target.snippet_id.to_string())
                && now.content != target.content
            {
                send(SubscribeEvent::Outdated {
                    message: error.message.clone(),
                    reviewed: Box::new(ReviewedDiff {
                        diff: now.diff(&candidate),
                        purpose: DiffPurpose::Attach {
                            target: Box::new(now),
                            candidate: Arc::clone(&candidate),
                        },
                    }),
                });
            }
            send(SubscribeEvent::Saved {
                request,
                created: false,
                notices: candidate.notices.clone(),
                result: result.map(Box::new).map_err(Failure::from),
            });
        });
        true
    }

    // -----------------------------------------------------------------------
    // Results

    pub(crate) fn handle_subscribe_event(&mut self, event: SubscribeEvent) {
        match event {
            SubscribeEvent::Item { run, item } => self.settle_item(run, *item),
            SubscribeEvent::RunFinished { run } => self.finish_run(run),
            SubscribeEvent::Outdated { reviewed, message } => {
                self.refresh_subscription(reviewed.snippet_id());
                // Closing the diff meanwhile means not being interested.
                if let Some(view) = &mut self.subscribe.view
                    && view.snippet_id() == reviewed.snippet_id()
                {
                    *view = DiffView::new(*reviewed);
                    view.notice = Some(format!("{message}. This is the current diff."));
                }
            }
            SubscribeEvent::Found {
                request,
                attach,
                result,
            } => {
                if self.subscribe.settle(request) {
                    self.show_found(attach, result);
                }
            }
            SubscribeEvent::Reviewed {
                request,
                id,
                result,
            } => {
                self.refresh_subscription(id);
                if self.subscribe.settle(request) {
                    self.show_reviewed(result);
                }
            }
            SubscribeEvent::Saved {
                request,
                created,
                notices,
                result,
            } => {
                let current = self.subscribe.settle(request);
                self.show_saved(current, created, &notices, result);
            }
        }
    }

    fn settle_item(&mut self, run: u64, mut item: ItemResult) {
        match item.snippet.take() {
            // It may have been moved to the trash since it was written.
            Some(snippet) if self.catalog.get(item.id).is_some() => {
                self.keeping_preview_scroll(|app| app.apply_snippet_update(*snippet));
            }
            _ => self.refresh_subscription(item.id),
        }
        // A sync on start can report on the snippet whose diff is open.
        let applying = self
            .subscribe
            .run
            .as_ref()
            .is_some_and(|active| active.id == run && active.kind == RunKind::UpdateOne);
        let closes_diff =
            item.action == Action::Updated || (applying && item.action == Action::Unchanged);
        let mut close_direct = false;
        if let Some(view) = &mut self.subscribe.view
            && view.snippet_id() == item.id
        {
            if closes_diff {
                self.subscribe.view = None;
                close_direct = self.subscribe.direct;
            } else if applying && item.action == Action::Failed {
                view.notice = item.message.clone();
            }
        }
        if close_direct {
            self.close_subscribe_panel();
        }
        let Some(run) = self
            .subscribe
            .run
            .as_mut()
            .filter(|active| active.id == run)
        else {
            return;
        };
        run.done += 1;
        run.tally.count(&item);
        if matches!(run.kind, RunKind::UpdateOne | RunKind::CheckOne) {
            run.single = Some(single_message(&item));
        }
    }

    fn finish_run(&mut self, run: u64) {
        if self
            .subscribe
            .run
            .as_ref()
            .is_none_or(|active| active.id != run)
        {
            return;
        }
        self.subscription_check_running = false;
        let Some(run) = self.subscribe.run.take() else {
            return;
        };
        let message = match run.kind {
            RunKind::Startup => None,
            RunKind::UpdateOne | RunKind::CheckOne => run.single,
            RunKind::Check | RunKind::UpdateAll => Some(run.tally.summary(run.kind, run.done)),
        };
        if let Some((text, level)) = message {
            self.set_status(text, level);
        }
    }

    fn show_found(&mut self, attach: Option<Uuid>, result: Result<Found, Failure>) {
        match result {
            Err(failure) => {
                if let Some(modal) = &mut self.modal {
                    modal.fail(failure.message, failure.hint);
                }
            }
            Ok(Found::Choose(gist)) => {
                let items = gist
                    .files
                    .iter()
                    .enumerate()
                    .map(|(index, file)| PickerItem::new(file.name.clone(), index.to_string()))
                    .collect();
                self.modal = Some(Modal::Picker(PickerModal::new(
                    "File to follow",
                    items,
                    ModalAction::SubscribeFile {
                        attach,
                        gist: Arc::new(gist),
                    },
                )));
            }
            Ok(Found::New(candidate)) => {
                self.modal = Some(Modal::Input(InputModal::new(
                    "Title",
                    candidate.names.snippet_title.clone(),
                    ModalAction::SubscribeTitle { candidate },
                )));
            }
            Ok(Found::Attach {
                target,
                candidate,
                diff,
            }) => {
                if !target.differs(&candidate) {
                    if let Some(modal) = &mut self.modal {
                        modal.set_busy("subscribing…");
                    }
                    self.start_attach(*target, candidate, false);
                    return;
                }
                self.modal = None;
                self.show_diff(ReviewedDiff {
                    purpose: DiffPurpose::Attach { target, candidate },
                    diff,
                });
            }
        }
    }

    fn show_reviewed(&mut self, result: Result<Box<ReviewedDiff>, Failure>) {
        let nothing_to_show = match &result {
            Ok(reviewed) => reviewed.diff.is_empty(),
            Err(_) => true,
        };
        if nothing_to_show && self.subscribe.direct {
            self.close_subscribe_panel();
        }
        match result {
            Err(failure) => self.set_status(failure.message, StatusLevel::Error),
            Ok(reviewed) if reviewed.diff.is_empty() => {
                let text = match &reviewed.purpose {
                    DiffPurpose::Pull {
                        subscription,
                        digest,
                    } if subscription.record.digest != *digest => {
                        "the local content already matches upstream; an update records it"
                    }
                    _ => "no changes upstream",
                };
                self.set_status(text, StatusLevel::Info);
            }
            Ok(reviewed) => self.show_diff(*reviewed),
        }
    }

    fn show_diff(&mut self, reviewed: ReviewedDiff) {
        if !self.subscribe.open {
            self.open_subscribe_panel();
        }
        self.subscribe.view = Some(DiffView::new(reviewed));
    }

    fn show_saved(
        &mut self,
        current: bool,
        created: bool,
        notices: &[Notice],
        result: Result<Box<Snippet>, Failure>,
    ) {
        // The prompt that started this stays open until now. If the user has
        // closed it, another one may be open instead.
        let prompt = self
            .modal
            .as_mut()
            .filter(|modal| current && modal.is_busy());
        match result {
            Err(failure) => {
                if let Some(modal) = prompt {
                    modal.fail(failure.message, failure.hint);
                } else if let Some(view) = &mut self.subscribe.view {
                    view.notice.get_or_insert(failure.message);
                } else {
                    self.set_status(failure.message, StatusLevel::Error);
                }
            }
            Ok(snippet) => {
                if prompt.is_some() {
                    self.modal = None;
                }
                let id = snippet.id;
                self.keeping_preview_scroll(|app| app.apply_snippet_update(*snippet));
                if created {
                    self.close_subscribe_panel();
                    self.reveal_snippet(id);
                } else {
                    self.subscribe.view = None;
                }
                let mut text = "subscribed".to_owned();
                // A notice is long enough to need the whole line.
                if notices.is_empty()
                    && let Some(badge) = self.subscriptions.get(&id)
                {
                    text.push_str(" to ");
                    text.push_str(&crate::subscribe::joined_source(&badge.place, &badge.path));
                }
                for notice in notices {
                    text.push_str("; ");
                    text.push_str(&notice.message());
                }
                self.set_status(text, StatusLevel::Info);
            }
        }
    }

    /// Selects a snippet in the list, dropping filters that would hide it.
    fn reveal_snippet(&mut self, id: Uuid) {
        self.selected_id = Some(id);
        self.refresh_visible();
        if self.selected_id != Some(id) {
            self.filter = Filter::default();
            self.search.query.clear();
            self.selected_id = Some(id);
            self.refresh_visible();
        }
        self.trash.open = false;
        self.focus = Pane::List;
    }
}

impl ReviewedDiff {
    pub fn snippet_id(&self) -> Uuid {
        match &self.purpose {
            DiffPurpose::Pull { subscription, .. } => subscription.snippet_id,
            DiffPurpose::Attach { target, .. } => target.snippet_id,
        }
    }
}

impl Tally {
    fn count(&mut self, item: &ItemResult) {
        match (item.action, item.reason) {
            (_, Some(Reason::Edited)) => self.edited += 1,
            (_, Some(Reason::Locked)) => self.locked += 1,
            (Action::Created | Action::Updated, _) => self.updated += 1,
            (Action::UpdateAvailable, _) => self.available += 1,
            (Action::Failed, _) => self.failed += 1,
            (Action::Unchanged | Action::Skipped, _) => {}
        }
    }

    fn summary(&self, kind: RunKind, done: usize) -> (String, StatusLevel) {
        let plural = |count: usize, one: &str, many: &str| {
            format!("{count} {}", if count == 1 { one } else { many })
        };
        let mut parts = Vec::new();
        for (count, one, many) in [
            (self.updated, "updated", "updated"),
            (self.available, "update available", "updates available"),
            (self.edited, "edited locally", "edited locally"),
            (self.locked, "locked", "locked"),
            (self.failed, "failed", "failed"),
        ] {
            if count > 0 {
                parts.push(plural(count, one, many));
            }
        }
        if parts.is_empty() {
            parts.push("all up to date".to_owned());
        }
        let verb = if kind == RunKind::Check {
            "checked "
        } else {
            ""
        };
        let level = if self.failed > 0 {
            StatusLevel::Error
        } else {
            StatusLevel::Info
        };
        let total = plural(done, "subscription", "subscriptions");
        (format!("{verb}{total}: {}", parts.join(", ")), level)
    }
}

fn single_message(item: &ItemResult) -> (String, StatusLevel) {
    let title = &item.title;
    match item.action {
        Action::Updated => (format!("{title} updated"), StatusLevel::Info),
        Action::Unchanged => (format!("{title} is up to date"), StatusLevel::Info),
        // Only a check reports an update without applying it.
        Action::UpdateAvailable if item.reason == Some(Reason::AlreadyMatches) => (
            format!("{title} already matches upstream; an update records it"),
            StatusLevel::Info,
        ),
        Action::UpdateAvailable => (format!("{title} has an update"), StatusLevel::Info),
        Action::Skipped if item.reason == Some(Reason::Edited) => (
            format!("{title}: the local content was modified"),
            StatusLevel::Info,
        ),
        _ => (
            item.message
                .clone()
                .unwrap_or_else(|| format!("{title}: {}", item.action.label())),
            StatusLevel::Error,
        ),
    }
}

// ---------------------------------------------------------------------------
// On the background thread

fn find(
    fetcher: &Fetcher,
    wanted: Wanted,
    attach: Option<AttachTarget>,
) -> crate::error::Result<Found> {
    let candidate = match wanted {
        Wanted::Url(url) => match ops::fetch_candidate(fetcher, &url, None)? {
            Located::Choose(gist) => return Ok(Found::Choose(gist)),
            Located::Ready(candidate) => *candidate,
        },
        Wanted::GistFile(choice, notices) => {
            let mut candidate = ops::fetch_choice(fetcher, &choice)?;
            candidate.notices = notices;
            candidate
        }
    };
    Ok(match attach {
        None => Found::New(Arc::new(candidate)),
        Some(target) => Found::Attach {
            diff: target.diff(&candidate),
            target: Box::new(target),
            candidate: Arc::new(candidate),
        },
    })
}

fn review(
    library: &Library,
    fetcher: &Fetcher,
    subscription: Subscription,
) -> crate::error::Result<ReviewedDiff> {
    let review = ops::review(library, fetcher, &subscription)?;
    Ok(ReviewedDiff {
        purpose: DiffPurpose::Pull {
            subscription: Box::new(subscription),
            digest: review.digest,
        },
        diff: review.diff,
    })
}

/// `None` when it was cancelled before anything was asked.
fn apply_reviewed(
    library: &Library,
    fetcher: &Fetcher,
    subscription: Subscription,
    digest: String,
    cancel: &Cancel,
) -> Option<Applied> {
    let options = PullOptions {
        // The diff showed what becomes of local edits.
        force: subscription.is_edited(),
        expected: Some(digest),
        cancel: cancel.clone(),
    };
    let id = subscription.snippet_id.to_string();
    let mut results = ops::pull(
        library,
        fetcher,
        std::slice::from_ref(&subscription),
        &options,
        &mut |_| {},
    )
    .ok()?;
    let item = results.pop()?;
    let current = match item.reason {
        Some(Reason::UpstreamChanged) => Some(subscription),
        Some(Reason::LocalChanged) => ops::find(library, &id).ok(),
        _ => None,
    };
    Some(
        match current.map(|current| review(library, fetcher, current)) {
            Some(Ok(reviewed)) if !reviewed.diff.is_empty() => {
                let message = item.message.unwrap_or_default();
                Applied::Outdated(Box::new(reviewed), message)
            }
            _ => Applied::Item(Box::new(item)),
        },
    )
}

enum Applied {
    Item(Box<ItemResult>),
    Outdated(Box<ReviewedDiff>, String),
}

//! Subscription operations for the CLI and the TUI. Nothing here prints.
//!
//! Every operation that needs the network works in two steps. The fetch takes
//! no library lock and changes nothing but `.snip/cache`. The commit takes the
//! lock, reads the snippet again, and writes only if it is still what the fetch
//! started from. Everything here may run on a background thread; callbacks are
//! called on the thread that called the operation.

use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde::Serialize;
use uuid::Uuid;

use super::diff::{Diff, unified};
use super::fetch::{Fetch, FetchFailure, Fetched, Fetcher, GistChoice};
use super::naming::{Names, suggest_names};
use super::source::{FileSource, Notice, Target, joined_source, parse};
use super::state::{CachedState, Problem, StateStore, SubState, Transport, digest, evaluate};
use crate::domain::{
    Fingerprint, FragmentManifest, Snippet, SnippetManifest, SubscriptionRecord, UpdateRule,
};
use crate::error::{ErrorKind, Result, SnipError};
use crate::filesystem::library::LibraryLock;
use crate::filesystem::{Library, atomic_write, now_rfc3339, resolve_managed_path};
use crate::gist;
use crate::service::snippet::{
    create_snippet_unlocked, ensure_hash, ensure_mutable, replace_manifest_in_place,
    replace_package,
};
use crate::service::types::CreateOptions;

/// Upper bound on simultaneous requests.
const MAX_REQUESTS: usize = 4;
/// How long a commit waits for another process to release the library, so that
/// a finished download is not wasted on a momentary collision.
const LOCK_PATIENCE: Duration = Duration::from_secs(3);
const LOCK_RETRY: Duration = Duration::from_millis(20);

/// A subscribed fragment as it was read from the library. Commits compare it
/// with the library again, so one that has gone stale is never written over.
#[derive(Clone, Debug)]
pub struct Subscription {
    pub snippet_id: Uuid,
    pub fragment_id: Uuid,
    /// Zero-based.
    pub fragment_index: usize,
    pub title: String,
    pub folder: String,
    pub locked: bool,
    pub record: SubscriptionRecord,
    pub content: String,
}

impl Subscription {
    /// `None` when the snippet has no subscribed fragment.
    pub fn of(snippet: &Snippet) -> Option<Self> {
        let (index, record) = snippet.subscribed_fragment()?;
        let fragment = snippet.loaded_fragments.get(index)?;
        Some(Self {
            snippet_id: snippet.id,
            fragment_id: fragment.id,
            fragment_index: index,
            title: snippet.title.clone(),
            folder: snippet.folder.clone(),
            locked: snippet.locked,
            record: record.clone(),
            content: fragment.content.clone(),
        })
    }

    /// The subscription's own rule, or else the configured one.
    pub fn effective_rule(&self, default: UpdateRule) -> UpdateRule {
        self.record.rule().unwrap_or(default)
    }

    pub fn is_edited(&self) -> bool {
        digest(self.content.as_bytes()) != self.record.digest
    }

    fn state(&self, cached: Option<&CachedState>) -> SubState {
        evaluate(&self.record.digest, self.content.as_bytes(), cached)
    }

    /// The source to fetch. It keeps the URL exactly as recorded, since that is
    /// what cached states are filed under.
    fn source(&self) -> Result<FileSource> {
        match parse(&self.record.url)?.target {
            Target::File(source) => Ok(FileSource {
                url: self.record.url.clone(),
                ..source
            }),
            Target::Gist(_) => Err(SnipError::validation(
                "the subscription names a whole gist, not one of its files",
            )
            .with_hint("run snip subscribe detach <selector>, then attach one file")),
        }
    }
}

/// Every subscription outside the trash.
pub fn list(library: &Library) -> Result<Vec<Subscription>> {
    Ok(library
        .scan()?
        .snippets
        .iter()
        .filter_map(Subscription::of)
        .collect())
}

/// The subscription of one snippet; an error when it has none.
pub fn find(library: &Library, selector: &str) -> Result<Subscription> {
    let snippet = library.resolve_one(selector)?;
    Subscription::of(&snippet).ok_or_else(|| not_subscribed(&snippet))
}

/// Stops a running [`pull`], [`sync`], or [`check`] from another thread.
#[derive(Clone, Debug, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    /// No further request or write is started. The operation itself returns
    /// only when the requests already running have ended, so do not join it.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    /// Cancel, and return once a write in progress has finished. Never waits
    /// for the network. Call this before exiting.
    pub fn finish(&self, library: &Library) -> Result<()> {
        self.cancel();
        // Writers check for cancellation after they have taken this lock.
        wait_for_lock(library).map(drop)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Created,
    Updated,
    Unchanged,
    UpdateAvailable,
    Skipped,
    Failed,
}

impl Action {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Updated => "updated",
            Self::Unchanged => "unchanged",
            Self::UpdateAvailable => "update available",
            Self::Skipped => "skipped",
            Self::Failed => "failed",
        }
    }
}

/// Why an item ended as it did, for callers that act on it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// The rule is `manual`.
    Manual,
    /// The snippet is locked.
    Locked,
    /// The local content was changed.
    Edited,
    /// The local content is already what upstream has; only the digest differs.
    AlreadyMatches,
    /// Upstream is no longer the version in [`PullOptions::expected`]. Show the
    /// new one with [`review`].
    UpstreamChanged,
    /// The snippet was changed, detached, or deleted during the fetch.
    LocalChanged,
    /// Upstream answered with something that cannot be used.
    UpstreamProblem,
    /// Upstream could not be reached.
    Unreachable,
    /// [`Cancel`] was used before the write.
    Cancelled,
    /// Anything else, such as a damaged URL or a failed write.
    Error,
}

/// What happened to one subscription.
#[derive(Clone, Debug, Serialize)]
pub struct ItemResult {
    pub id: Uuid,
    pub title: String,
    pub folder: String,
    pub url: String,
    pub action: Action,
    /// State after the operation.
    pub state: SubState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// The kind of error behind [`Action::Failed`].
    #[serde(skip)]
    pub error: Option<ErrorKind>,
    /// The snippet as written, after [`Action::Updated`].
    #[serde(skip)]
    pub snippet: Option<Box<Snippet>>,
}

impl ItemResult {
    fn new(subscription: &Subscription, action: Action, state: SubState) -> Self {
        Self {
            id: subscription.snippet_id,
            title: subscription.title.clone(),
            folder: subscription.folder.clone(),
            url: subscription.record.url.clone(),
            action,
            state,
            reason: None,
            message: None,
            hint: None,
            error: None,
            snippet: None,
        }
    }

    fn because(mut self, reason: Reason, message: impl Into<String>) -> Self {
        self.reason = Some(reason);
        self.message = Some(message.into());
        self
    }

    fn refused(subscription: &Subscription, state: SubState, refusal: Refusal) -> Self {
        let mut result = Self::new(subscription, Action::Failed, state)
            .because(refusal.reason, refusal.error.message);
        result.hint = refusal.error.hint;
        result.error = Some(refusal.error.kind);
        result
    }

    /// The failure as an error, for a caller that asked for this item alone.
    pub fn as_error(&self) -> Option<SnipError> {
        let error = SnipError::new(self.error?, self.message.clone().unwrap_or_default());
        Some(match &self.hint {
            Some(hint) => error.with_hint(hint),
            None => error,
        })
    }
}

/// An error together with the reason that [`ItemResult`] reports.
#[derive(Debug)]
struct Refusal {
    reason: Reason,
    error: SnipError,
}

impl Refusal {
    fn new(reason: Reason, error: SnipError) -> Self {
        Self { reason, error }
    }

    fn edited() -> Self {
        Self::new(
            Reason::Edited,
            SnipError::conflict("the local content was modified").with_hint(
                "see the changes with snip subscribe diff <selector>; \
                 pull --force replaces them with the upstream version",
            ),
        )
    }

    fn locked() -> Self {
        Self::new(
            Reason::Locked,
            SnipError::conflict("the snippet is locked").with_hint("pass --force to update it"),
        )
    }

    fn local_changed(what: &str) -> Self {
        Self::new(
            Reason::LocalChanged,
            SnipError::conflict(format!(
                "{what} while upstream was being fetched; nothing was written"
            )),
        )
    }
}

impl From<SnipError> for Refusal {
    fn from(error: SnipError) -> Self {
        Self::new(Reason::Error, error)
    }
}

impl From<FetchFailure> for Refusal {
    fn from(failure: FetchFailure) -> Self {
        let reason = match failure {
            FetchFailure::Problem(_) => Reason::UpstreamProblem,
            FetchFailure::Transient(_) => Reason::Unreachable,
        };
        Self::new(reason, failure.into())
    }
}

// ---------------------------------------------------------------------------
// Adding and attaching

/// What a URL turned out to be.
#[derive(Clone, Debug)]
pub enum Located {
    Ready(Box<Candidate>),
    /// A gist with several files: choose one and pass it to [`fetch_choice`].
    Choose(GistFiles),
}

#[derive(Clone, Debug)]
pub struct GistFiles {
    /// In name order.
    pub files: Vec<GistChoice>,
    pub notices: Vec<Notice>,
}

/// A fetched file that nothing follows yet.
#[derive(Clone, Debug)]
pub struct Candidate {
    pub source: FileSource,
    /// How the link was changed, for the user to know.
    pub notices: Vec<Notice>,
    /// Defaults for the titles and the language.
    pub names: Names,
    pub body: Fetched,
    fetched_at: String,
}

/// Fetch what a URL names. `file` picks one file of a gist by name.
pub fn fetch_candidate(fetcher: &Fetcher, url: &str, file: Option<&str>) -> Result<Located> {
    let parsed = parse(url)?;
    let page = match parsed.target {
        Target::File(_) if file.is_some() => {
            return Err(SnipError::usage(
                "a file name can only be given for the link to a whole gist",
            ));
        }
        Target::File(source) => {
            return fetch_source(fetcher, source, parsed.notices)
                .map(|candidate| Located::Ready(Box::new(candidate)));
        }
        Target::Gist(page) => page,
    };
    let mut files = fetcher.list_gist(&page)?;
    let chosen = match file {
        Some(name) => {
            let index = files.iter().position(|choice| choice.name == name);
            Some(index.ok_or_else(|| {
                SnipError::not_found(format!("the gist has no file named {name:?}"))
                    .with_hint(gist_files_hint(&files))
            })?)
        }
        None => (files.len() == 1).then_some(0),
    };
    match chosen {
        Some(index) => fetch_source(fetcher, files.swap_remove(index).source, parsed.notices)
            .map(|candidate| Located::Ready(Box::new(candidate))),
        None => Ok(Located::Choose(GistFiles {
            files,
            notices: parsed.notices,
        })),
    }
}

/// Fetch one file offered by [`Located::Choose`].
pub fn fetch_choice(fetcher: &Fetcher, choice: &GistChoice) -> Result<Candidate> {
    fetch_source(fetcher, choice.source.clone(), Vec::new())
}

fn fetch_source(fetcher: &Fetcher, source: FileSource, notices: Vec<Notice>) -> Result<Candidate> {
    let body = fetch_body(fetcher, &source)?;
    Ok(Candidate {
        names: suggest_names(&source, &body.text),
        source,
        notices,
        body,
        fetched_at: now_rfc3339()?,
    })
}

fn fetch_body(
    fetcher: &Fetcher,
    source: &FileSource,
) -> std::result::Result<Fetched, FetchFailure> {
    match fetcher.fetch(source, None)? {
        Fetch::Content(body) => Ok(body),
        Fetch::NotModified => unreachable!("only a conditional request can be not modified"),
    }
}

/// The names to offer when a gist file has to be chosen.
pub fn gist_files_hint(files: &[GistChoice]) -> String {
    files
        .iter()
        .fold("it has these files:".to_owned(), |mut hint, choice| {
            hint.push_str("\n  ");
            hint.push_str(&choice.name);
            hint
        })
}

#[derive(Clone, Debug, Default)]
pub struct AddOptions {
    /// Defaults to [`Names::snippet_title`].
    pub title: Option<String>,
    pub folder: Option<String>,
    pub tags: Vec<String>,
    /// `None` follows the configuration.
    pub update: Option<UpdateRule>,
}

/// Create a snippet from a fetched file and subscribe it.
pub fn add(library: &Library, candidate: &Candidate, options: &AddOptions) -> Result<Snippet> {
    let names = &candidate.names;
    let title = options.title.as_ref().unwrap_or(&names.snippet_title);
    let snippet = {
        let _lock = wait_for_lock(library)?;
        create_snippet_unlocked(
            library,
            &CreateOptions {
                title: title.clone(),
                folder: options.folder.clone(),
                tags: options.tags.clone(),
                language: names.language.clone(),
                fragment_title: Some(names.fragment_title.clone()),
                file_title: Some(names.fragment_title.clone()),
                subscription: Some(candidate.record(options.update)),
                content: candidate.body.text.clone(),
                ..CreateOptions::default()
            },
        )?
    };
    candidate.remember(library, snippet.fragments[0].id);
    Ok(snippet)
}

impl Candidate {
    fn record(&self, update: Option<UpdateRule>) -> SubscriptionRecord {
        SubscriptionRecord {
            url: self.source.url.clone(),
            digest: self.body.digest.clone(),
            update: update.map(|rule| rule.label().to_owned()),
            extra: toml::Table::new(),
        }
    }

    /// Keep the ETag. Losing it only costs a download, so this cannot fail.
    fn remember(&self, library: &Library, fragment: Uuid) {
        let _ = StateStore::new(library.root()).record(
            fragment,
            &self.source.url,
            &self.body.digest,
            &Ok(Fetch::Content(self.body.clone())),
            &self.fetched_at,
        );
    }
}

/// A snippet that can be subscribed, as read before the fetch.
#[derive(Clone, Debug)]
pub struct AttachTarget {
    pub snippet_id: Uuid,
    pub title: String,
    pub content: String,
    pub fingerprint: Fingerprint,
    fragment_id: Uuid,
}

impl AttachTarget {
    /// The snippet as it was read, or the reason why it cannot be subscribed.
    pub fn of(snippet: &Snippet) -> Result<Self> {
        attachable(snippet)
    }

    /// What attaching would change in the local content. Empty when the texts
    /// are identical, in which case no confirmation is needed.
    pub fn diff(&self, candidate: &Candidate) -> Diff {
        unified(&self.content, &candidate.body.text)
    }

    pub fn differs(&self, candidate: &Candidate) -> bool {
        self.content != candidate.body.text
    }
}

#[derive(Clone, Debug, Default)]
pub struct AttachOptions {
    /// `None` follows the configuration.
    pub update: Option<UpdateRule>,
    pub if_hash: Option<Fingerprint>,
    /// Replace local content that differs from upstream, and ignore the lock.
    pub force: bool,
}

/// Check that a snippet can be subscribed, before anything is fetched.
pub fn attach_target(library: &Library, selector: &str) -> Result<AttachTarget> {
    attachable(&library.resolve_one(selector)?)
}

fn attachable(snippet: &Snippet) -> Result<AttachTarget> {
    if let Some((_, record)) = snippet.subscribed_fragment() {
        return Err(SnipError::conflict(format!(
            "snippet {} is already subscribed to {}",
            snippet.title, record.url
        ))
        .with_hint("run snip subscribe detach <selector> first"));
    }
    if let Some(record) = gist::find(snippet) {
        return Err(SnipError::conflict(format!(
            "snippet {} is published as gist {} and cannot be subscribed",
            snippet.title, record.id
        ))
        .with_hint("run snip gist detach <selector> first"));
    }
    let [fragment] = snippet.loaded_fragments.as_slice() else {
        return Err(SnipError::conflict(format!(
            "snippet {} has {} fragments; only a snippet with one fragment can be subscribed",
            snippet.title,
            snippet.loaded_fragments.len()
        ))
        .with_hint("create a separate snippet with snip subscribe add <URL>"));
    };
    Ok(AttachTarget {
        snippet_id: snippet.id,
        title: snippet.title.clone(),
        content: fragment.content.clone(),
        fingerprint: snippet.fingerprint.clone(),
        fragment_id: fragment.id,
    })
}

/// Subscribe an existing snippet. Its titles, language, and paths stay.
pub fn attach(
    library: &Library,
    target: &AttachTarget,
    candidate: &Candidate,
    options: &AttachOptions,
) -> Result<Snippet> {
    let record = candidate.record(options.update);
    let updated = {
        let _lock = wait_for_lock(library)?;
        let snippet = library.resolve_one(&target.snippet_id.to_string())?;
        let now = attachable(&snippet)?;
        ensure_mutable(&snippet, options.force)?;
        ensure_hash(&snippet, options.if_hash.as_ref())?;
        // Even with `force`: the user agreed to lose the content they saw.
        if now.fragment_id != target.fragment_id || now.content != target.content {
            return Err(Refusal::local_changed("the snippet was changed").error);
        }
        if !target.differs(candidate) {
            write_record(library, &snippet, target.fragment_id, |slot| {
                *slot = Some(record);
            })?
        } else if options.force {
            write_content(
                library,
                &snippet,
                target.fragment_id,
                &target.content,
                &candidate.body.text,
                |slot| *slot = Some(record),
            )
            .map_err(|refusal| refusal.error)?
        } else {
            return Err(SnipError::conflict(format!(
                "the content of {} differs from {}",
                snippet.title, candidate.source.url
            ))
            .with_hint(
                "compare the two first; --force replaces the local content with the upstream version",
            ));
        }
    };
    candidate.remember(library, target.fragment_id);
    Ok(updated)
}

// ---------------------------------------------------------------------------
// Local changes to the record

/// Stop following upstream. The content stays and can be edited again.
pub fn detach(library: &Library, selector: &str) -> Result<(Snippet, SubscriptionRecord)> {
    let _lock = library.lock()?;
    let snippet = library.resolve_one(selector)?;
    let subscription = Subscription::of(&snippet).ok_or_else(|| not_subscribed(&snippet))?;
    let updated = write_record(library, &snippet, subscription.fragment_id, |slot| {
        *slot = None;
    })?;
    StateStore::new(library.root()).remove(subscription.fragment_id);
    Ok((updated, subscription.record))
}

/// Set a subscription's own rule; `None` makes it follow the configuration.
/// Returns whether anything had to be written.
pub fn set_rule(
    library: &Library,
    selector: &str,
    rule: Option<UpdateRule>,
) -> Result<(Snippet, bool)> {
    let _lock = library.lock()?;
    let snippet = library.resolve_one(selector)?;
    let subscription = Subscription::of(&snippet).ok_or_else(|| not_subscribed(&snippet))?;
    let update = rule.map(|rule| rule.label().to_owned());
    if subscription.record.update == update {
        return Ok((snippet, false));
    }
    let updated = write_record(library, &snippet, subscription.fragment_id, |slot| {
        if let Some(record) = slot {
            record.update = update;
        }
    })?;
    Ok((updated, true))
}

fn not_subscribed(snippet: &Snippet) -> SnipError {
    SnipError::not_found(format!("snippet {} has no subscription", snippet.title))
        .with_hint("run snip subscribe attach <selector> <URL>")
}

// ---------------------------------------------------------------------------
// Status

/// What is known locally about a subscription.
#[derive(Clone, Debug, Serialize)]
pub struct Status {
    pub id: Uuid,
    pub title: String,
    pub folder: String,
    /// 1-based index of the subscribed fragment.
    pub fragment: usize,
    pub url: String,
    /// Short description of the source, such as `o/r  a/b.md`.
    pub source: String,
    pub state: SubState,
    /// The subscription's own rule; `None` when it follows the configuration.
    pub rule: Option<UpdateRule>,
    pub effective_rule: UpdateRule,
    pub locked: bool,
    pub digest: String,
    pub upstream_digest: Option<String>,
    /// When upstream last answered.
    pub checked_at: Option<String>,
    pub via: Option<Transport>,
    pub problem: Option<Problem>,
    pub last_error: Option<String>,
}

/// Read a subscription's status without using the network.
pub fn status(library: &Library, subscription: &Subscription, default: UpdateRule) -> Status {
    let record = &subscription.record;
    let cached = StateStore::new(library.root()).load(subscription.fragment_id, &record.url);
    let source = subscription.source();
    let state = subscription.state(cached.as_ref());
    let cached = cached.unwrap_or_default();
    Status {
        id: subscription.snippet_id,
        title: subscription.title.clone(),
        folder: subscription.folder.clone(),
        fragment: subscription.fragment_index + 1,
        url: record.url.clone(),
        source: source.map_or_else(
            |_| record.url.clone(),
            |source| joined_source(&source.place, &source.path),
        ),
        state,
        rule: record.rule(),
        effective_rule: subscription.effective_rule(default),
        locked: subscription.locked,
        digest: record.digest.clone(),
        via: cached.checked_at.is_some().then_some(cached.via),
        upstream_digest: cached.upstream_digest,
        checked_at: cached.checked_at,
        problem: cached.problem,
        last_error: cached.last_error,
    }
}

// ---------------------------------------------------------------------------
// Fetching and committing updates

/// Upstream's version next to the local one.
#[derive(Clone, Debug)]
pub struct Review {
    /// Pass this as [`PullOptions::expected`] to apply exactly this version.
    pub digest: String,
    pub text: String,
    pub state: SubState,
    /// From the local content to upstream's.
    pub diff: Diff,
}

/// Fetch upstream's version to show it. Writes nothing to the library.
pub fn review(library: &Library, fetcher: &Fetcher, subscription: &Subscription) -> Result<Review> {
    let observed = observe(library, fetcher, subscription, true);
    let upstream = observed.upstream.map_err(|refusal| refusal.error)?;
    let text = match upstream.text {
        Some(text) => text,
        None => subscription.content.clone(),
    };
    Ok(Review {
        digest: upstream.digest,
        state: observed.state,
        diff: unified(&subscription.content, &text),
        text,
    })
}

#[derive(Clone, Debug, Default)]
pub struct PullOptions {
    /// Replace local edits, and ignore the lock.
    pub force: bool,
    /// Write only this upstream digest, the one the user reviewed. If upstream
    /// has moved on, the item fails with [`Reason::UpstreamChanged`]. Only for
    /// a single subscription.
    pub expected: Option<String>,
    pub cancel: Cancel,
}

#[derive(Clone, Debug, Default)]
pub struct SyncOptions {
    /// The configured rule, for subscriptions without their own.
    pub default_rule: UpdateRule,
    pub cancel: Cancel,
}

/// Update subscriptions now, whatever their rules say.
///
/// `progress` gets each result as it arrives. The returned list has the same
/// results in the order of `subscriptions`; after a cancellation, only those
/// that were reached.
pub fn pull(
    library: &Library,
    fetcher: &Fetcher,
    subscriptions: &[Subscription],
    options: &PullOptions,
    progress: &mut dyn FnMut(&ItemResult),
) -> Result<Vec<ItemResult>> {
    if options.expected.is_some() && subscriptions.len() != 1 {
        return Err(SnipError::usage(
            "an expected version can only be given for one subscription",
        ));
    }
    Ok(run(
        subscriptions,
        &options.cancel,
        |item| observe(library, fetcher, item, options.force),
        |item, observed| pull_one(library, item, observed, options),
        progress,
    ))
}

fn pull_one(
    library: &Library,
    item: &Subscription,
    observed: Observed,
    options: &PullOptions,
) -> ItemResult {
    let state = observed.state;
    let upstream = match observed.upstream {
        Ok(upstream) => upstream,
        Err(refusal) => return ItemResult::refused(item, state, refusal),
    };
    if let Some(expected) = &options.expected
        && *expected != upstream.digest
    {
        let error = SnipError::conflict("upstream changed again since it was reviewed");
        return ItemResult::refused(item, state, Refusal::new(Reason::UpstreamChanged, error));
    }
    let change = Change::between(item, &upstream);
    let refusal = match change {
        Change::None => return ItemResult::new(item, Action::Unchanged, state),
        _ if options.force => None,
        _ if item.locked => Some(Refusal::locked()),
        Change::Overwrite => Some(Refusal::edited()),
        _ => None,
    };
    match refusal {
        Some(refusal) => ItemResult::refused(item, state, refusal),
        None => finish(
            library,
            item,
            state,
            change,
            &upstream,
            options.force,
            &options.cancel,
        ),
    }
}

/// Follow each subscription's rule: `manual` is left alone, `check` only
/// reports, and `apply` updates. Never replaces local edits or changes a locked
/// snippet. Progress and results are as for [`pull`].
pub fn sync(
    library: &Library,
    fetcher: &Fetcher,
    subscriptions: &[Subscription],
    options: &SyncOptions,
    progress: &mut dyn FnMut(&ItemResult),
) -> Vec<ItemResult> {
    let skip = |item: &Subscription| {
        if item.effective_rule(options.default_rule) == UpdateRule::Manual {
            Some((Reason::Manual, "its rule is manual"))
        } else if item.locked {
            Some((Reason::Locked, "the snippet is locked"))
        } else {
            None
        }
    };
    run(
        subscriptions,
        &options.cancel,
        |item| {
            skip(item)
                .is_none()
                .then(|| observe(library, fetcher, item, false))
        },
        |item, observed| {
            let Some(observed) = observed else {
                let store = StateStore::new(library.root());
                let cached = store.load(item.fragment_id, &item.record.url);
                let result = ItemResult::new(item, Action::Skipped, item.state(cached.as_ref()));
                return match skip(item) {
                    Some((reason, message)) => result.because(reason, message),
                    None => result,
                };
            };
            let apply = item.effective_rule(options.default_rule) == UpdateRule::Apply;
            let mut result = report_or_apply(library, item, observed, apply, &options.cancel);
            // Being overtaken by the user is not a failure of the sync.
            if matches!(result.reason, Some(Reason::Locked | Reason::LocalChanged)) {
                result.action = Action::Skipped;
            }
            result
        },
        progress,
    )
}

/// Ask upstream about each subscription, whatever its rule, and only report.
/// Progress and results are as for [`pull`].
pub fn check(
    library: &Library,
    fetcher: &Fetcher,
    subscriptions: &[Subscription],
    cancel: &Cancel,
    progress: &mut dyn FnMut(&ItemResult),
) -> Vec<ItemResult> {
    run(
        subscriptions,
        cancel,
        |item| observe(library, fetcher, item, false),
        |item, observed| report_or_apply(library, item, observed, false, cancel),
        progress,
    )
}

fn report_or_apply(
    library: &Library,
    item: &Subscription,
    observed: Observed,
    apply: bool,
    cancel: &Cancel,
) -> ItemResult {
    let state = observed.state;
    let upstream = match observed.upstream {
        Ok(upstream) => upstream,
        Err(refusal) => return ItemResult::refused(item, state, refusal),
    };
    match Change::between(item, &upstream) {
        Change::None => ItemResult::new(item, Action::Unchanged, state),
        Change::Overwrite => ItemResult::new(item, Action::Skipped, state)
            .because(Reason::Edited, "the local content was modified"),
        change if apply => finish(library, item, state, change, &upstream, false, cancel),
        Change::Record => ItemResult::new(item, Action::UpdateAvailable, state).because(
            Reason::AlreadyMatches,
            "the local content already matches upstream; pull records that",
        ),
        Change::Write => ItemResult::new(item, Action::UpdateAvailable, state),
    }
}

/// What bringing a subscription up to date takes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Change {
    None,
    /// The content is already right; only the digest is not.
    Record,
    Write,
    /// The content has local edits, which would be lost.
    Overwrite,
}

impl Change {
    fn between(item: &Subscription, upstream: &Upstream) -> Self {
        let local = digest(item.content.as_bytes());
        if local == upstream.digest {
            if item.record.digest == upstream.digest {
                Self::None
            } else {
                Self::Record
            }
        } else if local == item.record.digest {
            Self::Write
        } else {
            Self::Overwrite
        }
    }
}

struct Upstream {
    digest: String,
    /// Present whenever it differs from the local content and could be needed.
    text: Option<String>,
}

struct Observed {
    state: SubState,
    upstream: std::result::Result<Upstream, Refusal>,
}

/// Ask upstream about one subscription and cache the answer. `over_edits` says
/// that the text is needed even if the local content has been edited.
fn observe(
    library: &Library,
    fetcher: &Fetcher,
    item: &Subscription,
    over_edits: bool,
) -> Observed {
    let store = StateStore::new(library.root());
    let upstream = ask(&store, fetcher, item, over_edits);
    let cached = store.load(item.fragment_id, &item.record.url);
    Observed {
        state: item.state(cached.as_ref()),
        upstream,
    }
}

fn ask(
    store: &StateStore,
    fetcher: &Fetcher,
    item: &Subscription,
    over_edits: bool,
) -> std::result::Result<Upstream, Refusal> {
    let source = item.source()?;
    let id = item.fragment_id;
    let recorded = &item.record.digest;
    let (state, answer) = store.check(fetcher, id, &source, recorded, &now_rfc3339()?)?;
    let upstream = match answer? {
        Fetch::Content(body) => {
            return Ok(Upstream {
                digest: body.digest,
                text: Some(body.text),
            });
        }
        Fetch::NotModified => Upstream {
            text: store.pending_body(id, &state),
            // `check` only accepts a 304 when this is known.
            digest: state.upstream_digest.unwrap_or_else(|| recorded.clone()),
        },
    };
    let local = digest(item.content.as_bytes());
    let needed = upstream.digest != local && (over_edits || local == *recorded);
    if upstream.text.is_some() || !needed {
        return Ok(upstream);
    }
    // Not modified, but the body is not kept once it has been applied.
    let answer = fetch_body(fetcher, &source).map(Fetch::Content);
    store.record(id, &source.url, recorded, &answer, &now_rfc3339()?)?;
    match answer? {
        Fetch::Content(body) => Ok(Upstream {
            digest: body.digest,
            text: Some(body.text),
        }),
        Fetch::NotModified => Ok(upstream),
    }
}

/// Commit, and turn the outcome into a result.
fn finish(
    library: &Library,
    item: &Subscription,
    state: SubState,
    change: Change,
    upstream: &Upstream,
    force: bool,
    cancel: &Cancel,
) -> ItemResult {
    match commit(library, item, change, upstream, force, cancel) {
        Ok(Some(snippet)) => {
            let mut result = ItemResult::new(item, Action::Updated, SubState::Current);
            if change == Change::Record {
                result = result.because(
                    Reason::AlreadyMatches,
                    "the local content already matched upstream",
                );
            }
            result.snippet = Some(Box::new(snippet));
            result
        }
        Ok(None) => ItemResult::new(item, Action::Skipped, state)
            .because(Reason::Cancelled, "cancelled before it was written"),
        Err(refusal) => ItemResult::refused(item, state, refusal),
    }
}

/// Write one update, if the library still holds what `item` describes. `None`
/// means that it was cancelled first.
fn commit(
    library: &Library,
    item: &Subscription,
    change: Change,
    upstream: &Upstream,
    force: bool,
    cancel: &Cancel,
) -> std::result::Result<Option<Snippet>, Refusal> {
    let store = StateStore::new(library.root());
    let _lock = wait_for_lock(library)?;
    if cancel.is_cancelled() {
        return Ok(None);
    }
    let snippet = match library.resolve_one(&item.snippet_id.to_string()) {
        Err(error) if error.kind == ErrorKind::NotFound => {
            return Err(Refusal::local_changed("the snippet was deleted"));
        }
        other => other?,
    };
    let now = match Subscription::of(&snippet) {
        Some(now) if now.fragment_id == item.fragment_id => now,
        _ => {
            store.remove(item.fragment_id);
            return Err(Refusal::local_changed("the snippet was detached"));
        }
    };
    if now.record.url != item.record.url {
        return Err(Refusal::local_changed("the subscription's URL was changed"));
    }
    if now.record.digest != item.record.digest || now.content != item.content {
        return Err(Refusal::local_changed("the local content was changed"));
    }
    if now.locked && !force {
        return Err(Refusal::locked());
    }
    let set_digest = |slot: &mut Option<SubscriptionRecord>| {
        if let Some(record) = slot {
            record.digest.clone_from(&upstream.digest);
        }
    };
    let updated = match (change, &upstream.text) {
        (Change::None, _) => snippet,
        (Change::Record, _) => write_record(library, &snippet, item.fragment_id, set_digest)?,
        (Change::Write | Change::Overwrite, Some(text)) => write_content(
            library,
            &snippet,
            item.fragment_id,
            &item.content,
            text,
            set_digest,
        )?,
        (Change::Write | Change::Overwrite, None) => {
            return Err(SnipError::io("the upstream content was not kept; try again").into());
        }
    };
    store.clear_body(item.fragment_id);
    Ok(Some(updated))
}

// ---------------------------------------------------------------------------
// Writing. The caller holds the library lock.

/// Change only the subscription record, leaving every other file untouched.
fn write_record(
    library: &Library,
    snippet: &Snippet,
    fragment: Uuid,
    change: impl FnOnce(&mut Option<SubscriptionRecord>),
) -> Result<Snippet> {
    replace_manifest_in_place(snippet, |manifest| {
        change(&mut fragment_mut(manifest, fragment)?.subscription);
        Ok(())
    })?;
    library.load_snippet(&snippet.package_path)
}

/// Replace a fragment's content and its record together. The package and the
/// file keep their paths, so symlinks to the file stay valid.
fn write_content(
    library: &Library,
    snippet: &Snippet,
    fragment: Uuid,
    previous: &str,
    content: &str,
    change: impl FnOnce(&mut Option<SubscriptionRecord>),
) -> std::result::Result<Snippet, Refusal> {
    let package = &snippet.package_path;
    let overtaken = Cell::new(false);
    replace_package(library, snippet, package, |stage, manifest| {
        let fragment = fragment_mut(manifest, fragment)?;
        change(&mut fragment.subscription);
        atomic_write(
            &resolve_managed_path(stage, &fragment.file)?,
            content.as_bytes(),
        )?;
        // An editor working through a symlink takes no lock, so look once more
        // right before the package is swapped.
        let current = std::fs::read(resolve_managed_path(package, &fragment.file)?)?;
        overtaken.set(current != previous.as_bytes());
        if overtaken.get() {
            return Err(Refusal::local_changed("the local content was changed").error);
        }
        Ok(())
    })
    .map_err(|error| {
        let reason = match overtaken.get() {
            true => Reason::LocalChanged,
            false => Reason::Error,
        };
        Refusal::new(reason, error)
    })
}

fn fragment_mut(manifest: &mut SnippetManifest, id: Uuid) -> Result<&mut FragmentManifest> {
    manifest
        .fragments
        .iter_mut()
        .find(|fragment| fragment.id == id)
        .ok_or_else(|| Refusal::local_changed("the fragment was removed").error)
}

/// The library lock is refused at once when it is taken; keep asking.
fn wait_for_lock(library: &Library) -> Result<LibraryLock> {
    let expires = Instant::now() + LOCK_PATIENCE;
    loop {
        match library.lock() {
            Err(error) if error.kind == ErrorKind::Conflict && Instant::now() < expires => {
                std::thread::sleep(LOCK_RETRY);
            }
            result => return result,
        }
    }
}

// ---------------------------------------------------------------------------
// Bounded concurrency

/// Fetch on up to [`MAX_REQUESTS`] threads, and settle each item on this one as
/// its fetch arrives. Commits are therefore never concurrent with each other.
fn run<T: Send>(
    items: &[Subscription],
    cancel: &Cancel,
    fetch: impl Fn(&Subscription) -> T + Sync,
    settle: impl Fn(&Subscription, T) -> ItemResult,
    progress: &mut dyn FnMut(&ItemResult),
) -> Vec<ItemResult> {
    let mut results: Vec<Option<ItemResult>> = items.iter().map(|_| None).collect();
    fetch_each(items, cancel, fetch, |index, fetched| {
        let result = settle(&items[index], fetched);
        progress(&result);
        results[index] = Some(result);
    });
    results.into_iter().flatten().collect()
}

fn fetch_each<I: Sync, T: Send>(
    items: &[I],
    cancel: &Cancel,
    fetch: impl Fn(&I) -> T + Sync,
    mut arrived: impl FnMut(usize, T),
) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let (sender, receiver) = mpsc::channel();
        for _ in 0..items.len().min(MAX_REQUESTS) {
            let (sender, next, fetch) = (sender.clone(), &next, &fetch);
            scope.spawn(move || {
                while !cancel.is_cancelled() {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(index) else { break };
                    if sender.send((index, fetch(item))).is_err() {
                        break;
                    }
                }
            });
        }
        drop(sender);
        for (index, fetched) in receiver {
            arrived(index, fetched);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_most_four_fetches_run_at_once_and_all_arrive() {
        let items: Vec<usize> = (0..14).collect();
        let (running, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let mut arrived = Vec::new();
        fetch_each(
            &items,
            &Cancel::default(),
            |item| {
                let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                most.fetch_max(now, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(25));
                running.fetch_sub(1, Ordering::SeqCst);
                item * 2
            },
            |index, value| arrived.push((index, value)),
        );
        arrived.sort_unstable();
        let expected: Vec<_> = items.iter().map(|item| (*item, item * 2)).collect();
        assert_eq!(arrived, expected);
        assert_eq!(most.into_inner(), MAX_REQUESTS);
    }

    #[test]
    fn cancelling_starts_nothing_new() {
        let items: Vec<usize> = (0..50).collect();
        let cancel = Cancel::default();
        let mut arrived = 0;
        fetch_each(
            &items,
            &cancel,
            |_| std::thread::sleep(Duration::from_millis(5)),
            |_, ()| {
                arrived += 1;
                cancel.cancel();
            },
        );
        assert!(arrived < 2 * MAX_REQUESTS + 1, "{arrived}");
    }

    #[test]
    fn an_edit_after_the_package_was_read_is_not_overwritten() {
        let root = tempfile::tempdir().unwrap();
        let library = Library::init(&root.path().join("A.sniplib"), None).unwrap();
        let options = CreateOptions {
            title: "A".to_owned(),
            content: "read\n".to_owned(),
            ..CreateOptions::default()
        };
        let snippet = crate::service::create_snippet(&library, &options).unwrap();
        let fragment = &snippet.loaded_fragments[0];
        std::fs::write(&fragment.absolute_path, "edited\n").unwrap();
        let _lock = library.lock().unwrap();
        let refusal = write_content(&library, &snippet, fragment.id, "read\n", "new\n", |_| {});
        assert_eq!(refusal.unwrap_err().reason, Reason::LocalChanged);
        let now = std::fs::read_to_string(&fragment.absolute_path).unwrap();
        assert_eq!(now, "edited\n");
        let mut left = std::fs::read_dir(library.transactions_dir()).unwrap();
        assert!(left.next().is_none());
    }

    #[test]
    fn finishing_waits_for_the_writer() {
        let root = tempfile::tempdir().unwrap();
        let library = Library::init(&root.path().join("A.sniplib"), None).unwrap();
        let lock = library.lock().unwrap();
        let released = AtomicBool::new(false);
        let cancel = Cancel::default();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(100));
                released.store(true, Ordering::SeqCst);
                drop(lock);
            });
            cancel.finish(&library).unwrap();
            assert!(released.load(Ordering::SeqCst));
        });
        assert!(cancel.is_cancelled());
    }
}

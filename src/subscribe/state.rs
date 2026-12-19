//! What this machine knows about a subscription's upstream. Not part of the
//! library's content: deleting it only causes another fetch.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::fetch::{Fetch, FetchFailure, Fetched, Fetcher, UpstreamProblem};
use super::source::FileSource;
use crate::error::Result;
use crate::filesystem::atomic_write;

const STATE_DIR: [&str; 3] = [".snip", "cache", "subscriptions"];

/// Which tool the last successful fetch used.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    #[default]
    Curl,
    Gh,
}

/// A definite problem with upstream, as opposed to a failure to reach it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "message")]
pub enum Problem {
    Gone,
    Invalid(String),
}

impl From<UpstreamProblem> for Problem {
    fn from(problem: UpstreamProblem) -> Self {
        match problem {
            UpstreamProblem::Gone { .. } => Self::Gone,
            other => Self::Invalid(other.message().to_owned()),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct CachedState {
    pub url: String,
    #[serde(default)]
    pub etag: Option<String>,
    /// Digest of the body fetched last, whether or not it was applied.
    #[serde(default)]
    pub upstream_digest: Option<String>,
    /// RFC 3339 time at which upstream last gave an answer.
    #[serde(default)]
    pub checked_at: Option<String>,
    #[serde(default)]
    pub via: Transport,
    #[serde(default)]
    pub problem: Option<Problem>,
    /// Why the latest attempt learned nothing. Does not affect [`SubState`].
    #[serde(default)]
    pub last_error: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SubState {
    Current,
    Update,
    Edited,
    Problem,
}

/// Lowercase hex BLAKE3, the form in which manifests record a body.
pub fn digest(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

/// The one place that decides a subscription's state. `cached` must belong to
/// the URL in the manifest, as [`StateStore::load`] makes sure.
pub fn evaluate(record_digest: &str, local: &[u8], cached: Option<&CachedState>) -> SubState {
    if digest(local) != record_digest {
        return SubState::Edited;
    }
    let Some(cached) = cached else {
        return SubState::Current;
    };
    if cached.problem.is_some() {
        return SubState::Problem;
    }
    match &cached.upstream_digest {
        Some(upstream) if upstream != record_digest => SubState::Update,
        _ => SubState::Current,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NotModifiedAction {
    Current,
    Update,
    /// Upstream differs from the manifest but its body is not here, for example
    /// after a Git rollback. Forget the ETag and fetch again.
    Refetch,
}

/// What a 304 means. The server only compared against the ETag, which says
/// nothing about what the manifest currently records.
pub fn on_not_modified(
    record_digest: &str,
    upstream_digest: Option<&str>,
    has_pending_body: bool,
) -> NotModifiedAction {
    if upstream_digest == Some(record_digest) {
        NotModifiedAction::Current
    } else if upstream_digest.is_some() && has_pending_body {
        NotModifiedAction::Update
    } else {
        NotModifiedAction::Refetch
    }
}

/// The state after one fetch, as saved.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Recorded {
    pub state: CachedState,
    /// The 304 could not be used; fetch again without an ETag.
    pub refetch: bool,
}

/// State files under a library's `.snip/cache/subscriptions`.
#[derive(Clone, Debug)]
pub struct StateStore {
    dir: PathBuf,
}

impl StateStore {
    pub fn new(library_root: &Path) -> Self {
        let mut dir = library_root.to_path_buf();
        dir.extend(STATE_DIR);
        Self { dir }
    }

    /// The state for a fragment, or `None` when it is missing, unreadable, or
    /// about another URL.
    pub fn load(&self, fragment: Uuid, url: &str) -> Option<CachedState> {
        let bytes = fs::read(self.state_path(fragment)).ok()?;
        let state: CachedState = serde_json::from_slice(&bytes).ok()?;
        (state.url == url).then_some(state)
    }

    pub fn save(&self, fragment: Uuid, state: &CachedState) -> Result<()> {
        atomic_write(
            &self.state_path(fragment),
            &serde_json::to_vec_pretty(state)?,
        )
    }

    /// The body that was fetched but not applied yet, if it is the one `state`
    /// describes.
    pub fn pending_body(&self, fragment: Uuid, state: &CachedState) -> Option<String> {
        let expected = state.upstream_digest.as_deref()?;
        let bytes = fs::read(self.body_path(fragment)).ok()?;
        if digest(&bytes) != expected {
            return None;
        }
        String::from_utf8(bytes).ok()
    }

    /// Drop the pending body once it has been applied.
    pub fn clear_body(&self, fragment: Uuid) {
        let _ = fs::remove_file(self.body_path(fragment));
    }

    /// Forget a fragment that is no longer subscribed.
    pub fn remove(&self, fragment: Uuid) {
        let _ = fs::remove_file(self.state_path(fragment));
        self.clear_body(fragment);
    }

    /// Save what a fetch of `url` learned. `now` is an RFC 3339 time.
    pub fn record(
        &self,
        fragment: Uuid,
        url: &str,
        record_digest: &str,
        result: &std::result::Result<Fetch, FetchFailure>,
        now: &str,
    ) -> Result<Recorded> {
        let mut state = self
            .load(fragment, url)
            .unwrap_or_else(|| CachedState::for_url(url));
        let mut refetch = false;
        match result {
            Ok(Fetch::Content(fetched)) => {
                // Body first: until the state names it, its digest does not
                // match and it is ignored.
                if fetched.digest == record_digest {
                    self.clear_body(fragment);
                } else {
                    atomic_write(&self.body_path(fragment), fetched.text.as_bytes())?;
                }
                state.accept(fetched, now);
            }
            Ok(Fetch::NotModified) => {
                let has_body = self.pending_body(fragment, &state).is_some();
                let upstream = state.upstream_digest.as_deref();
                if on_not_modified(record_digest, upstream, has_body) == NotModifiedAction::Refetch
                {
                    state.etag = None;
                    refetch = true;
                } else {
                    state.checked_at = Some(now.to_owned());
                    state.problem = None;
                    state.last_error = None;
                }
            }
            Err(FetchFailure::Problem(problem)) => {
                state.checked_at = Some(now.to_owned());
                state.problem = Some((*problem).into());
                state.last_error = None;
            }
            Err(FetchFailure::Transient(transient)) => {
                state.last_error = Some(transient.message());
            }
        }
        self.save(fragment, &state)?;
        Ok(Recorded { state, refetch })
    }

    /// Ask upstream once, with the stored ETag, and save the answer. Fetches a
    /// second time only when a 304 cannot be used. Takes no library lock and
    /// changes nothing outside the cache.
    ///
    /// The inner result is the fetch itself, for its message and hint; a
    /// failure there has already been recorded in the returned state.
    pub fn check(
        &self,
        fetcher: &Fetcher,
        fragment: Uuid,
        source: &FileSource,
        record_digest: &str,
        now: &str,
    ) -> Result<(CachedState, std::result::Result<Fetch, FetchFailure>)> {
        let etag = self
            .load(fragment, &source.url)
            .and_then(|state| state.etag);
        let mut result = fetcher.fetch(source, etag.as_deref());
        let mut recorded = self.record(fragment, &source.url, record_digest, &result, now)?;
        if recorded.refetch {
            result = fetcher.fetch(source, None);
            recorded = self.record(fragment, &source.url, record_digest, &result, now)?;
        }
        Ok((recorded.state, result))
    }

    fn state_path(&self, fragment: Uuid) -> PathBuf {
        self.dir.join(format!("{fragment}.json"))
    }

    fn body_path(&self, fragment: Uuid) -> PathBuf {
        self.dir.join(format!("{fragment}.body"))
    }
}

impl CachedState {
    /// A state for a URL that has not been checked.
    pub fn for_url(url: &str) -> Self {
        Self {
            url: url.to_owned(),
            ..Self::default()
        }
    }

    fn accept(&mut self, fetched: &Fetched, now: &str) {
        self.etag.clone_from(&fetched.etag);
        self.upstream_digest = Some(fetched.digest.clone());
        self.checked_at = Some(now.to_owned());
        self.via = fetched.via;
        self.problem = None;
        self.last_error = None;
    }
}

#[cfg(test)]
mod tests {
    use super::super::fetch::Transient;
    use super::*;

    const URL: &str = "https://example.com/a.md";
    const T1: &str = "2026-12-19T10:00:00Z";
    const T2: &str = "2026-12-19T11:00:00Z";
    const ID: Uuid = Uuid::from_u128(7);

    fn store() -> (tempfile::TempDir, StateStore) {
        let root = tempfile::tempdir().unwrap();
        let store = StateStore::new(root.path());
        (root, store)
    }

    fn content(text: &str) -> std::result::Result<Fetch, FetchFailure> {
        Ok(Fetch::Content(Fetched {
            text: text.to_owned(),
            digest: digest(text.as_bytes()),
            etag: Some(format!("\"{text}\"")),
            via: Transport::Curl,
        }))
    }

    /// State of a fragment whose manifest and local file both hold `text`.
    fn state_of(store: &StateStore, text: &str) -> SubState {
        let record = digest(text.as_bytes());
        evaluate(&record, text.as_bytes(), store.load(ID, URL).as_ref())
    }

    #[test]
    fn evaluation_follows_its_priority() {
        let record = digest(b"one");
        let state = |upstream: Option<&str>, problem: Option<Problem>| CachedState {
            upstream_digest: upstream.map(|text| digest(text.as_bytes())),
            problem,
            last_error: Some("offline".to_owned()),
            ..CachedState::for_url(URL)
        };
        for (local, cached, expected) in [
            ("one", None, SubState::Current),
            ("one", Some(state(None, None)), SubState::Current),
            ("one", Some(state(Some("one"), None)), SubState::Current),
            ("one", Some(state(Some("two"), None)), SubState::Update),
            (
                "one",
                Some(state(Some("two"), Some(Problem::Gone))),
                SubState::Problem,
            ),
            ("mine", None, SubState::Edited),
            (
                "mine",
                Some(state(Some("two"), Some(Problem::Gone))),
                SubState::Edited,
            ),
        ] {
            assert_eq!(
                evaluate(&record, local.as_bytes(), cached.as_ref()),
                expected,
                "{local} {cached:?}"
            );
        }
    }

    #[test]
    fn not_modified_is_judged_against_the_manifest() {
        use NotModifiedAction::*;
        for (upstream, body, expected) in [
            (Some("a"), false, Current),
            (Some("a"), true, Current),
            (Some("b"), true, Update),
            (Some("b"), false, Refetch),
            (None, true, Refetch),
            (None, false, Refetch),
        ] {
            assert_eq!(on_not_modified("a", upstream, body), expected);
        }
    }

    #[test]
    fn state_round_trips_and_is_tied_to_its_url() {
        let (root, store) = store();
        assert_eq!(store.load(ID, URL), None);
        let state = CachedState {
            url: URL.to_owned(),
            etag: Some("W/\"x\"".to_owned()),
            upstream_digest: Some(digest(b"x")),
            checked_at: Some(T1.to_owned()),
            via: Transport::Gh,
            problem: Some(Problem::Invalid("the file is empty".to_owned())),
            last_error: Some("offline".to_owned()),
        };
        store.save(ID, &state).unwrap();
        assert_eq!(store.load(ID, URL), Some(state));
        assert_eq!(store.load(ID, "https://example.com/b.md"), None);
        assert_eq!(store.load(Uuid::from_u128(8), URL), None);
        let path = root
            .path()
            .join(format!(".snip/cache/subscriptions/{ID}.json"));
        assert!(path.is_file());

        store.remove(ID);
        assert!(!path.exists());
        store.remove(ID);
    }

    #[test]
    fn unreadable_files_count_as_missing_and_are_replaced() {
        let (_root, store) = store();
        fs::create_dir_all(&store.dir).unwrap();
        for garbage in ["", "{", "[]", "{\"url\": 3}", "{\"etag\": \"x\"}"] {
            fs::write(store.state_path(ID), garbage).unwrap();
            assert_eq!(store.load(ID, URL), None, "{garbage}");
        }
        fs::write(store.state_path(ID), format!("{{\"url\": \"{URL}\"}}")).unwrap();
        assert_eq!(store.load(ID, URL), Some(CachedState::for_url(URL)));

        fs::write(store.state_path(ID), "{").unwrap();
        store
            .record(ID, URL, &digest(b"one"), &content("one"), T1)
            .unwrap();
        assert_eq!(state_of(&store, "one"), SubState::Current);
    }

    #[test]
    fn a_pending_body_must_match_the_recorded_digest() {
        let (_root, store) = store();
        let record = digest(b"one");
        let state = store
            .record(ID, URL, &record, &content("two\r\n"), T1)
            .unwrap()
            .state;
        assert_eq!(store.pending_body(ID, &state).as_deref(), Some("two\r\n"));
        fs::write(store.body_path(ID), "damaged").unwrap();
        assert_eq!(store.pending_body(ID, &state), None);
        store.clear_body(ID);
        assert_eq!(store.pending_body(ID, &state), None);
    }

    #[test]
    fn content_moves_between_current_and_update() {
        let (_root, store) = store();
        let record = digest(b"one");
        let first = store.record(ID, URL, &record, &content("one"), T1).unwrap();
        assert!(!first.refetch);
        assert_eq!(first.state.checked_at.as_deref(), Some(T1));
        assert!(!store.body_path(ID).exists(), "nothing to apply");
        assert_eq!(state_of(&store, "one"), SubState::Current);

        store.record(ID, URL, &record, &content("two"), T2).unwrap();
        assert!(store.body_path(ID).exists());
        assert_eq!(state_of(&store, "one"), SubState::Update);
        // Applying it changes the manifest, not this state.
        assert_eq!(state_of(&store, "two"), SubState::Current);

        store.record(ID, URL, &record, &content("one"), T2).unwrap();
        assert!(!store.body_path(ID).exists(), "upstream went back");
        assert_eq!(state_of(&store, "one"), SubState::Current);
    }

    #[test]
    fn not_modified_keeps_or_refetches() {
        let (_root, store) = store();
        let one = digest(b"one");
        let two = digest(b"two");
        store.record(ID, URL, &one, &content("two"), T1).unwrap();

        let kept = store
            .record(ID, URL, &one, &Ok(Fetch::NotModified), T2)
            .unwrap();
        assert!(!kept.refetch);
        assert_eq!(kept.state.checked_at.as_deref(), Some(T2));
        assert_eq!(state_of(&store, "one"), SubState::Update);

        store.clear_body(ID);
        let applied = store
            .record(ID, URL, &two, &Ok(Fetch::NotModified), T2)
            .unwrap();
        assert!(!applied.refetch);
        assert!(applied.state.etag.is_some());

        // The manifest went back to "one", as a Git rollback would do.
        let rolled_back = store
            .record(ID, URL, &one, &Ok(Fetch::NotModified), T2)
            .unwrap();
        assert!(rolled_back.refetch);
        assert_eq!(rolled_back.state.etag, None);
        assert_eq!(store.load(ID, URL).unwrap().etag, None);
    }

    #[test]
    fn problems_are_kept_until_upstream_recovers() {
        let (_root, store) = store();
        let record = digest(b"one");
        store.record(ID, URL, &record, &content("two"), T1).unwrap();
        for (problem, expected) in [
            (UpstreamProblem::Gone { github: true }, Problem::Gone),
            (
                UpstreamProblem::Html,
                Problem::Invalid(UpstreamProblem::Html.message().to_owned()),
            ),
        ] {
            let state = store
                .record(ID, URL, &record, &Err(problem.into()), T2)
                .unwrap()
                .state;
            assert_eq!(state.problem, Some(expected));
            assert_eq!(state.checked_at.as_deref(), Some(T2));
            assert_eq!(state_of(&store, "one"), SubState::Problem);
            assert!(store.pending_body(ID, &state).is_some());
        }

        // Being offline does not clear a problem that is already known.
        store
            .record(ID, URL, &record, &Err(Transient::Offline.into()), T2)
            .unwrap();
        assert_eq!(state_of(&store, "one"), SubState::Problem);

        store
            .record(ID, URL, &record, &Ok(Fetch::NotModified), T2)
            .unwrap();
        assert_eq!(state_of(&store, "one"), SubState::Update);
    }

    #[test]
    fn transient_errors_never_change_the_state() {
        let (_root, store) = store();
        let record = digest(b"one");
        let offline = Err(Transient::Offline.into());
        let state = store.record(ID, URL, &record, &offline, T1).unwrap().state;
        assert_eq!(state.checked_at, None, "nothing was learned");
        assert_eq!(state_of(&store, "one"), SubState::Current);

        store.record(ID, URL, &record, &content("two"), T1).unwrap();
        let state = store.record(ID, URL, &record, &offline, T2).unwrap().state;
        assert_eq!(state.last_error, Some(Transient::Offline.message()));
        assert_eq!(state.checked_at.as_deref(), Some(T1));
        assert_eq!(state_of(&store, "one"), SubState::Update);

        let state = store
            .record(ID, URL, &record, &Ok(Fetch::NotModified), T2)
            .unwrap()
            .state;
        assert_eq!(state.last_error, None);
    }

    #[test]
    fn a_new_url_starts_from_nothing() {
        let (_root, store) = store();
        let record = digest(b"one");
        store.record(ID, URL, &record, &content("two"), T1).unwrap();
        let other = "https://example.com/b.md";
        let state = store
            .record(ID, other, &record, &Err(Transient::Timeout.into()), T2)
            .unwrap()
            .state;
        assert_eq!(state.url, other);
        assert_eq!(state.etag, None);
        assert_eq!(state.upstream_digest, None);
        assert_eq!(store.load(ID, URL), None);
    }
}

//! Remote sources for subscribed fragments: what a URL means, how to fetch it,
//! how to name it, and what is known locally about it.
//!
//! Only [`ops`] reads or writes a library outside `.snip/cache/subscriptions`.

pub mod diff;
pub mod fetch;
pub mod naming;
pub mod ops;
pub mod source;
pub mod state;

pub use diff::{Diff, DiffLine, Hunk, LineKind, unified};
pub use fetch::{Fetch, FetchFailure, Fetched, Fetcher, GistChoice, Transient, UpstreamProblem};
pub use naming::{Names, suggest_names};
pub use ops::{
    Action, AddOptions, AttachOptions, AttachTarget, Cancel, Candidate, GistFiles, ItemResult,
    Located, PullOptions, Reason, Review, Status, Subscription, SyncOptions,
};
pub use source::{
    FileSource, GistPage, Notice, Origin, ParsedSource, Target, joined_source, parse,
};
pub use state::{
    CachedState, NotModifiedAction, Problem, Recorded, StateStore, SubState, Transport, digest,
    evaluate, on_not_modified,
};

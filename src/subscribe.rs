//! Remote sources for subscribed fragments: what a URL means, how to fetch it,
//! how to name it, and what is known locally about it.
//!
//! Nothing here reads or writes a library outside `.snip/cache/subscriptions`.

pub mod naming;
pub mod source;

pub use naming::{Names, suggest_names};
pub use source::{FileSource, GistPage, Notice, Origin, ParsedSource, Target, parse};

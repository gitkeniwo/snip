use std::cmp::Ordering;

use clap::ValueEnum;
use serde::{Deserialize, Serialize};

use crate::domain::Snippet;

/// Snippet ordering shared by `snip list --sort`, the `[tui] sort` config key, and
/// the TUI sort cycle, so every surface names and applies the same orders.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
#[value(rename_all = "lowercase")]
pub enum SortMode {
    /// Most recently modified first. Legacy `manual` config values migrate here.
    #[default]
    #[serde(alias = "manual")]
    Modified,
    /// Case-insensitive title, ascending.
    Title,
    /// Most recently created first.
    Created,
}

impl SortMode {
    pub fn next(self) -> Self {
        match self {
            Self::Modified => Self::Created,
            Self::Created => Self::Title,
            Self::Title => Self::Modified,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Modified => "modified",
            Self::Title => "title",
            Self::Created => "created",
        }
    }

    /// Pinned snippets always sort first; the mode only breaks ties after that.
    pub fn compare(self, left: &Snippet, right: &Snippet) -> Ordering {
        (!left.pinned)
            .cmp(&(!right.pinned))
            .then_with(|| match self {
                Self::Modified => compare_optional_desc(&left.modified_at, &right.modified_at),
                Self::Title => cmp_ignore_case(&left.title, &right.title),
                // `created_at` is emitted in RFC3339 UTC form by snip, so lexical ordering is
                // chronological. Imported snippets with mixed offsets may differ slightly.
                Self::Created => right.created_at.cmp(&left.created_at),
            })
    }
}

/// Case-insensitive string ordering matching `.to_lowercase().cmp(...)`
/// without heap allocations when both inputs are ASCII.
pub(crate) fn cmp_ignore_case(left: &str, right: &str) -> Ordering {
    if left.is_ascii() && right.is_ascii() {
        left.bytes()
            .map(|byte| byte.to_ascii_lowercase())
            .cmp(right.bytes().map(|byte| byte.to_ascii_lowercase()))
    } else {
        left.to_lowercase().cmp(&right.to_lowercase())
    }
}

/// Newest first, with missing timestamps last.
fn compare_optional_desc(left: &Option<String>, right: &Option<String>) -> Ordering {
    match (left, right) {
        (Some(left), Some(right)) => right.cmp(left),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

#[cfg(test)]
mod tests {
    use super::{SortMode, cmp_ignore_case};

    #[test]
    fn default_and_cycle_prefer_recently_modified_snippets() {
        assert_eq!(SortMode::default(), SortMode::Modified);
        assert_eq!(SortMode::Modified.next(), SortMode::Created);
        assert_eq!(SortMode::Created.next(), SortMode::Title);
        assert_eq!(SortMode::Title.next(), SortMode::Modified);
    }

    #[test]
    fn cmp_ignore_case_matches_unicode_lowercase_ordering() {
        let samples = [
            "", "a", "A", "ab", "ABC", "alpha", "Beta", "j",
            "\u{0130}", // Turkish capital I with dot above -> "i\u{307}"
            "ä", "Ä", "Z", "图床",
        ];
        for left in samples {
            for right in samples {
                assert_eq!(
                    cmp_ignore_case(left, right),
                    left.to_lowercase().cmp(&right.to_lowercase()),
                    "left={left:?} right={right:?}"
                );
            }
        }
    }
}

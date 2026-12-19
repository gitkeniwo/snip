//! A unified line diff as data, so that every interface can draw it its own way.

use std::time::Duration;

use serde::Serialize;
use similar::{ChangeTag, TextDiff};

/// Unchanged lines shown around each change.
const CONTEXT_LINES: usize = 3;
/// After this long the diff stops looking for the smallest set of changes. The
/// result is still correct, only longer than necessary.
const SEARCH_LIMIT: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LineKind {
    Context,
    Removed,
    Added,
}

impl LineKind {
    /// The column that unified diffs start each line with.
    pub const fn marker(self) -> char {
        match self {
            Self::Context => ' ',
            Self::Removed => '-',
            Self::Added => '+',
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct DiffLine {
    pub kind: LineKind,
    /// The line without its `\n`. Use [`DiffLine::display_text`] on a terminal.
    pub text: String,
    /// 1-based position in the old text; absent for added lines.
    pub old_line: Option<usize>,
    /// 1-based position in the new text; absent for removed lines.
    pub new_line: Option<usize>,
    /// The text ends here without a final newline.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub no_newline: bool,
}

impl DiffLine {
    /// The text with control characters made visible, as in `^M`. Tabs stay.
    /// This shows changed line endings, and keeps text that nobody has reviewed
    /// yet from sending escape sequences to the terminal.
    pub fn display_text(&self) -> String {
        let mut shown = String::with_capacity(self.text.len());
        for ch in self.text.chars() {
            match ch {
                '\t' => shown.push(ch),
                '\0'..='\x1f' => {
                    shown.push('^');
                    shown.push(char::from(ch as u8 + b'@'));
                }
                '\x7f' => shown.push_str("^?"),
                // C1 controls, and characters that reorder the text around them.
                '\u{80}'..='\u{9f}'
                | '\u{200e}'
                | '\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}' => {
                    shown.push_str(&format!("<U+{:04X}>", ch as u32));
                }
                _ => shown.push(ch),
            }
        }
        shown
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Hunk {
    /// 1-based, or the line before the hunk when it has no old lines.
    pub old_start: usize,
    pub old_lines: usize,
    pub new_start: usize,
    pub new_lines: usize,
    pub lines: Vec<DiffLine>,
}

impl Hunk {
    /// `@@ -1,4 +1,5 @@`
    pub fn header(&self) -> String {
        format!(
            "@@ -{},{} +{},{} @@",
            self.old_start, self.old_lines, self.new_start, self.new_lines
        )
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub struct Diff {
    pub added: usize,
    pub removed: usize,
    /// Empty when the texts are identical.
    pub hunks: Vec<Hunk>,
}

impl Diff {
    pub fn is_empty(&self) -> bool {
        self.hunks.is_empty()
    }
}

/// Compare two texts line by line. Only `\n` ends a line, so a change of line
/// endings shows up as changed lines.
pub fn unified(old: &str, new: &str) -> Diff {
    let old: Vec<&str> = old.split_inclusive('\n').collect();
    let new: Vec<&str> = new.split_inclusive('\n').collect();
    let text_diff = TextDiff::configure()
        .timeout(SEARCH_LIMIT)
        .diff_slices(&old, &new);
    let mut diff = Diff::default();
    for group in text_diff.grouped_ops(CONTEXT_LINES) {
        let mut lines = Vec::new();
        let (mut old_lines, mut new_lines) = (0, 0);
        for change in group.iter().flat_map(|op| text_diff.iter_changes(op)) {
            let kind = match change.tag() {
                ChangeTag::Equal => LineKind::Context,
                ChangeTag::Delete => LineKind::Removed,
                ChangeTag::Insert => LineKind::Added,
            };
            diff.added += usize::from(kind == LineKind::Added);
            diff.removed += usize::from(kind == LineKind::Removed);
            old_lines += usize::from(kind != LineKind::Added);
            new_lines += usize::from(kind != LineKind::Removed);
            let value = change.value();
            let text = value.strip_suffix('\n');
            lines.push(DiffLine {
                kind,
                text: text.unwrap_or(value).to_owned(),
                old_line: change.old_index().map(|index| index + 1),
                new_line: change.new_index().map(|index| index + 1),
                no_newline: text.is_none(),
            });
        }
        let Some(first) = group.first() else {
            continue;
        };
        diff.hunks.push(Hunk {
            old_start: first.old_range().start + usize::from(old_lines > 0),
            old_lines,
            new_start: first.new_range().start + usize::from(new_lines > 0),
            new_lines,
            lines,
        });
    }
    diff
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rendered(old: &str, new: &str) -> Vec<String> {
        let mut out = Vec::new();
        for hunk in unified(old, new).hunks {
            out.push(hunk.header());
            for line in hunk.lines {
                out.push(format!("{}{}", line.kind.marker(), line.display_text()));
                if line.no_newline {
                    out.push("\\".to_owned());
                }
            }
        }
        out
    }

    #[test]
    fn equal_texts_have_no_hunks() {
        for text in ["", "a", "a\nb\n"] {
            assert!(unified(text, text).is_empty());
        }
    }

    #[test]
    fn changes_keep_three_lines_of_context_and_both_numberings() {
        let old = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";
        let new = "1\n2\n3\n4\nfive\n5b\n6\n7\n8\n9\n";
        assert_eq!(
            rendered(old, new),
            [
                "@@ -2,7 +2,8 @@",
                " 2",
                " 3",
                " 4",
                "-5",
                "+five",
                "+5b",
                " 6",
                " 7",
                " 8"
            ]
        );
        let diff = unified(old, new);
        assert_eq!((diff.added, diff.removed), (2, 1));
        let last = diff.hunks[0].lines.last().unwrap();
        assert_eq!((last.old_line, last.new_line), (Some(8), Some(9)));
        assert_eq!(diff.hunks[0].lines[3].new_line, None);
    }

    #[test]
    fn distant_changes_are_separate_hunks() {
        let old: String = (0..40).map(|n| format!("{n}\n")).collect();
        let new = old.replace("3\n", "three\n").replace("35\n", "x\n");
        assert!(unified(&old, &new).hunks.len() > 1);
    }

    #[test]
    fn empty_sides_start_at_zero() {
        assert_eq!(rendered("", "a\n"), ["@@ -0,0 +1,1 @@", "+a"]);
        assert_eq!(rendered("a\n", ""), ["@@ -1,1 +0,0 @@", "-a"]);
    }

    #[test]
    fn line_endings_and_missing_final_newlines_are_visible() {
        assert_eq!(
            rendered("a\r\nb\n", "a\nb"),
            ["@@ -1,2 +1,2 @@", "-a^M", "-b", "+a", "+b", "\\"]
        );
    }

    #[test]
    fn control_characters_cannot_reach_the_terminal() {
        let diff = unified("", "\tred\x1b[31m\x7f\u{9b}\u{202e}é\n");
        let line = &diff.hunks[0].lines[0];
        assert_eq!(line.display_text(), "\tred^[[31m^?<U+009B><U+202E>é");
        assert!(line.text.contains('\x1b'), "the data itself is untouched");
    }

    #[test]
    fn very_different_large_texts_finish_quickly() {
        let side = |salt: usize| -> String {
            (0..60_000)
                .map(|n| format!("{}\n", (n * 7919 + salt * n * n) % 9973))
                .collect()
        };
        let started = std::time::Instant::now();
        assert!(!unified(&side(1), &side(2)).is_empty());
        assert!(started.elapsed() < Duration::from_secs(20));
    }
}

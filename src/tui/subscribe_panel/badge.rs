use std::collections::HashMap;

use ratatui::style::{Modifier, Style};
use ratatui::text::Span;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use crate::domain::Snippet;
use crate::subscribe::{Problem, StateStore, SubState, Target, evaluate, parse};

use super::super::theme::TuiTheme;

/// Everything the draw path shows about one subscription, gathered ahead of
/// time so that drawing never reads a file or hashes content.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubscriptionBadge {
    pub state: SubState,
    /// Where it comes from, or the URL itself when it cannot be resolved.
    pub place: String,
    /// The file at that place; empty when there is none to name.
    pub path: String,
    /// Unix time of the last check that upstream answered.
    pub checked_at: Option<i64>,
    /// What is wrong upstream.
    pub problem: Option<String>,
    /// Why the latest check learned nothing, such as being offline.
    pub last_error: Option<String>,
}

/// The badge for a single snippet, or `None` when it has no subscription.
pub fn compute(store: &StateStore, snippet: &Snippet) -> Option<SubscriptionBadge> {
    let (index, record) = snippet.subscribed_fragment()?;
    let fragment = snippet.loaded_fragments.get(index)?;
    let cached = store.load(fragment.id, &record.url);
    let (place, path) = match parse(&record.url).map(|parsed| parsed.target) {
        Ok(Target::File(file)) => (file.place, file.path),
        _ => (record.url.clone(), String::new()),
    };
    Some(SubscriptionBadge {
        state: evaluate(&record.digest, fragment.content.as_bytes(), cached.as_ref()),
        place,
        path,
        checked_at: cached
            .as_ref()
            .and_then(|state| state.checked_at.as_deref())
            .and_then(|value| OffsetDateTime::parse(value, &Rfc3339).ok())
            .map(OffsetDateTime::unix_timestamp),
        problem: cached
            .as_ref()
            .and_then(|state| state.problem.as_ref())
            .map(|problem| match problem {
                Problem::Gone => "the file no longer exists at this URL".to_owned(),
                Problem::Invalid(message) => message.clone(),
            }),
        last_error: cached.and_then(|state| state.last_error),
    })
}

/// The badge map for a whole catalog, keyed by snippet id. Snippets without a
/// subscription are simply absent from the map.
pub fn compute_all(store: &StateStore, snippets: &[Snippet]) -> HashMap<Uuid, SubscriptionBadge> {
    snippets
        .iter()
        .filter_map(|snippet| compute(store, snippet).map(|badge| (snippet.id, badge)))
        .collect()
}

/// The two cells of a badge, drawn in the same slot as the gist badge.
pub fn glyph(state: SubState, theme: TuiTheme) -> [Span<'static>; 2] {
    let (mark, color) = match state {
        SubState::Current => ("✓", theme.success),
        SubState::Update => ("↓", theme.accent),
        SubState::Edited => ("+", theme.warning),
        SubState::Problem => ("!", theme.error),
    };
    let style = Style::default().fg(color).add_modifier(Modifier::BOLD);
    [
        Span::styled("S", style.fg(theme.subscribe)),
        Span::styled(mark, style),
    ]
}

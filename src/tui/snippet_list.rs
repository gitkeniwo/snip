use super::selection::text_width;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::ListItem;
use regex::{Regex, RegexBuilder};

use super::app::App;
use super::icons::snippet_badge;
use super::widgets;
use crate::config::TuiDensitySetting;

/// Minimum display cells the title keeps before decoration gives way.
const MIN_TITLE_WIDTH: usize = 10;
const BADGE_COLUMN_WIDTH: usize = 4;
const DATE_COLUMN_WIDTH: usize = 7;
const REMOTE_COLUMN_WIDTH: usize = 3;
const COMPACT_PIN_WIDTH: usize = 2;
const LOCKED_MARKER_WIDTH: usize = 2;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VisibleListSummary {
    pub any_badge: bool,
    pub any_pinned: bool,
    pub flags_mask: u8,
}

impl VisibleListSummary {
    #[inline]
    pub(crate) fn record(&mut self, has_badge: bool, has_date: bool, locked: bool, pinned: bool) {
        self.any_badge |= has_badge;
        self.any_pinned |= pinned;
        let bit = (u8::from(has_date) << 1) | u8::from(locked);
        self.flags_mask |= 1 << bit;
    }
}

#[derive(Clone, Debug)]
pub(crate) enum SearchHighlighter {
    Ascii(String),
    Unicode(Regex),
}

impl SearchHighlighter {
    pub(crate) fn new(query: &str) -> Option<Self> {
        if query.is_empty() {
            return None;
        }
        if query.is_ascii() {
            Some(Self::Ascii(query.to_ascii_lowercase()))
        } else {
            RegexBuilder::new(&regex::escape(query))
                .case_insensitive(true)
                .build()
                .ok()
                .map(Self::Unicode)
        }
    }

    fn find(&self, haystack: &str) -> Option<(usize, usize)> {
        match self {
            Self::Ascii(needle) => {
                find_ascii_case_insensitive(haystack.as_bytes(), needle.as_bytes())
            }
            Self::Unicode(regex) => regex.find(haystack).map(|m| (m.start(), m.end())),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct CachedSearchMatcher {
    query: String,
    matcher: Option<SearchHighlighter>,
}

impl CachedSearchMatcher {
    pub(crate) fn sync(&mut self, query: &str) {
        if self.query == query {
            return;
        }
        self.query.clear();
        self.query.push_str(query);
        self.matcher = SearchHighlighter::new(query);
    }

    fn matches(&self, query: &str) -> bool {
        self.query == query
    }

    fn as_ref(&self) -> Option<&SearchHighlighter> {
        self.matcher.as_ref()
    }
}

enum MatcherRef<'a> {
    Borrowed(&'a SearchHighlighter),
    Owned(SearchHighlighter),
}

impl MatcherRef<'_> {
    fn as_ref(&self) -> &SearchHighlighter {
        match self {
            Self::Borrowed(matcher) => matcher,
            Self::Owned(matcher) => matcher,
        }
    }
}

fn find_ascii_case_insensitive(haystack: &[u8], needle_lower: &[u8]) -> Option<(usize, usize)> {
    let needle_len = needle_lower.len();
    if needle_len == 0 || haystack.len() < needle_len {
        return None;
    }
    let first = needle_lower[0];
    let search_end = haystack.len() - needle_len + 1;
    let mut pos = 0;
    while pos < search_end {
        let rel = if first.is_ascii_lowercase() {
            memchr::memchr2(
                first,
                first.to_ascii_uppercase(),
                &haystack[pos..search_end],
            )
        } else {
            memchr::memchr(first, &haystack[pos..search_end])
        }?;
        let idx = pos + rel;
        if needle_len == 1 || haystack[idx..idx + needle_len].eq_ignore_ascii_case(needle_lower) {
            return Some((idx, idx + needle_len));
        }
        pos = idx + 1;
    }
    None
}

/// Optional row columns, removed in priority order to protect the title.
struct RowColumns {
    date: bool,
    remote: bool,
    badge: bool,
}

struct TableColumns {
    remote: bool,
    badge: bool,
    pin_gutter: bool,
}

/// Chooses decoration by its measured display width rather than a terminal-width
/// threshold. The date gives way first, then the gist or
/// subscription column, then the language
/// badge; `reserved` is state that must always remain visible.
fn row_columns(
    width: usize,
    date_available: bool,
    remote_available: bool,
    badge_available: bool,
    reserved: usize,
) -> RowColumns {
    let mut columns = RowColumns {
        date: date_available,
        remote: remote_available,
        badge: badge_available,
    };
    let fits = |columns: &RowColumns| {
        reserved
            + MIN_TITLE_WIDTH
            + usize::from(columns.date) * DATE_COLUMN_WIDTH
            + usize::from(columns.remote) * REMOTE_COLUMN_WIDTH
            + usize::from(columns.badge) * BADGE_COLUMN_WIDTH
            <= width
    };
    if !fits(&columns) {
        columns.date = false;
    }
    if !fits(&columns) {
        columns.remote = false;
    }
    if !fits(&columns) {
        columns.badge = false;
    }
    columns
}

/// Optional gutters that shift aligned row content use one conservative
/// decision for the whole table. Dates remain per-row because they are
/// right-aligned.
fn table_columns_from_summary(
    width: usize,
    compact: bool,
    summary: VisibleListSummary,
) -> TableColumns {
    let fixed_width = |locked| {
        usize::from(compact) * COMPACT_PIN_WIDTH + usize::from(locked) * LOCKED_MARKER_WIDTH
    };
    let mut remote = compact && summary.any_badge;
    if remote {
        for combo in 0..4u8 {
            if summary.flags_mask & (1 << combo) != 0 {
                let date_available = (combo & 0b10) != 0;
                let locked = (combo & 0b01) != 0;
                if !row_columns(width, date_available, true, true, fixed_width(locked)).remote {
                    remote = false;
                    break;
                }
            }
        }
    }
    let mut badge = true;
    for combo in 0..4u8 {
        if summary.flags_mask & (1 << combo) != 0 {
            let date_available = (combo & 0b10) != 0;
            let locked = (combo & 0b01) != 0;
            if !row_columns(width, date_available, remote, true, fixed_width(locked)).badge {
                badge = false;
                break;
            }
        }
    }
    TableColumns {
        remote,
        badge,
        pin_gutter: summary.any_pinned,
    }
}

#[cfg(test)]
fn table_columns<I>(width: usize, remote_available: bool, compact: bool, rows: I) -> TableColumns
where
    I: IntoIterator<Item = (bool, bool, bool)>,
{
    let mut summary = VisibleListSummary {
        any_badge: remote_available,
        ..VisibleListSummary::default()
    };
    for (date_available, locked, pinned) in rows {
        summary.record(false, date_available, locked, pinned);
    }
    table_columns_from_summary(width, compact, summary)
}

/// The gist or subscription badge of a row; a snippet never has both. It takes
/// one leading space plus the glyph, and is rendered immediately before the
/// locked marker, so both reserve the same space in the row arithmetic.
fn remote_marker(app: &App, snippet: &crate::domain::Snippet) -> Option<[Span<'static>; 2]> {
    app.gist_badges
        .get(&snippet.id)
        .map(|badge| crate::tui::gist_panel::glyph(*badge, app.theme))
        .or_else(|| {
            app.subscriptions
                .get(&snippet.id)
                .map(|badge| crate::tui::subscribe_panel::glyph(badge.state, app.theme))
        })
}

fn fallback_visible_summary(app: &App) -> VisibleListSummary {
    let mut summary = VisibleListSummary::default();
    let has_any_badges = app.has_row_badges();
    for row in &app.visible {
        if let Some(snippet) = app.catalog.get(row.snippet_id) {
            summary.record(
                has_any_badges && app.has_row_badge(row.snippet_id),
                snippet_date_yymmdd_bytes(snippet).is_some(),
                snippet.locked,
                snippet.pinned,
            );
        }
    }
    summary
}

/// Comfortable rows use two terminal lines; compact rows use one. Mouse
/// hit-testing derives the row height from the same density setting.
pub fn items(app: &App, width: u16) -> Vec<ListItem<'static>> {
    visible_items(app, width, 0..app.visible.len())
}

/// Builds `ListItem`s only for `range` in `app.visible`, preserving the global
/// item index for retained-selection styling while avoiding work for offscreen rows.
pub(crate) fn visible_items(
    app: &App,
    width: u16,
    range: std::ops::Range<usize>,
) -> Vec<ListItem<'static>> {
    let start = range.start.min(app.visible.len());
    let end = range.end.min(app.visible.len());
    if start >= end {
        return Vec::new();
    }
    let width = width as usize;
    let search_matcher = if app.search.query.is_empty() {
        None
    } else if app.search_matcher.matches(&app.search.query) {
        app.search_matcher.as_ref().map(MatcherRef::Borrowed)
    } else {
        SearchHighlighter::new(&app.search.query).map(MatcherRef::Owned)
    };
    let matcher_ref = search_matcher.as_ref().map(MatcherRef::as_ref);
    // Compact rows reserve the badge cell for every row so the date column stays
    // aligned, but only when some visible snippet is actually published
    // or subscribed — a library with neither gives up no width at all.
    let summary = if app.visible_summary.flags_mask != 0 {
        app.visible_summary
    } else {
        fallback_visible_summary(app)
    };
    // Language and remote columns shift every title, while the pin gutter shifts the
    // second line. All three are table decisions so mixed state stays aligned.
    let table_columns =
        table_columns_from_summary(width, app.density == TuiDensitySetting::Compact, summary);
    let mut rendered = Vec::with_capacity(end - start);
    for (rel_index, row) in app.visible[start..end].iter().enumerate() {
        let index = start + rel_index;
        let Some(snippet) = app.catalog.get(row.snippet_id) else {
            continue;
        };
        let date_bytes = snippet_date_yymmdd_bytes(snippet);
        if app.density == TuiDensitySetting::Compact {
            let columns = row_columns(
                width,
                date_bytes.is_some(),
                table_columns.remote,
                table_columns.badge,
                COMPACT_PIN_WIDTH + usize::from(snippet.locked) * LOCKED_MARKER_WIDTH,
            );
            let line = compact_line(
                app,
                snippet,
                width,
                date_bytes.filter(|_| columns.date),
                columns.remote,
                columns.badge,
                matcher_ref,
            );
            let line = if app.focus != super::state::Pane::List
                && app.list_state.selected() == Some(index)
            {
                retained_line(line, app.theme)
            } else {
                line
            };
            rendered.push(ListItem::new(line));
            continue;
        }
        // Comfortable rows carry the badge at the end of line two, so line
        // one reserves nothing for it.
        let badge = remote_marker(app, snippet);
        let badge_width = badge
            .as_ref()
            .map_or(0, |_| crate::tui::gist_panel::GLYPH_WIDTH + 1);
        let marker_width = usize::from(snippet.locked) * LOCKED_MARKER_WIDTH;
        let columns = row_columns(
            width,
            date_bytes.is_some(),
            false,
            table_columns.badge,
            marker_width,
        );
        let left_width = usize::from(columns.badge) * BADGE_COLUMN_WIDTH;
        let date_width = usize::from(columns.date) * DATE_COLUMN_WIDTH;
        let title_width = width.saturating_sub(left_width + date_width + marker_width);
        let title = truncate_end_guarded(
            &snippet.title,
            title_width,
            date_width == 0 && marker_width == 0,
        );
        let used = left_width + text_width(&title) as usize + date_width + marker_width;
        let padding = " ".repeat(width.saturating_sub(used));
        let mut first = Vec::new();
        if columns.badge {
            first.extend([
                Span::styled(
                    format!("{:<3}", snippet_badge(snippet)),
                    Style::default().fg(app.theme.accent_alt),
                ),
                Span::raw(" "),
            ]);
        }
        first.extend(search_spans(
            app,
            matcher_ref,
            &title,
            Style::default().add_modifier(Modifier::BOLD),
        ));
        first.push(Span::raw(padding));
        if let Some(date) = date_bytes.filter(|_| columns.date) {
            first.push(Span::styled(
                format_date_prefix(date),
                Style::default().fg(app.theme.muted),
            ));
        }
        if snippet.locked {
            first.push(Span::styled(" ⊘", Style::default().fg(app.theme.error)));
        }

        // The second line is built into a narrowed width so the badge has
        // somewhere to sit, then right-aligned into the tail it left free.
        let second_width = width.saturating_sub(badge_width);
        let indent = second_line_indent(columns.badge, table_columns.pin_gutter, second_width);
        let mut second = if let Some(excerpt) = row.excerpt.as_ref() {
            let excerpt = truncate_search_excerpt(
                excerpt,
                second_width.saturating_sub(indent),
                badge.is_none(),
                matcher_ref,
            );
            let mut spans = vec![pin_gutter(app, snippet.pinned, indent)];
            spans.extend(search_spans(
                app,
                matcher_ref,
                &excerpt,
                Style::default().fg(app.theme.muted),
            ));
            Line::from(spans)
        } else {
            metadata_line(
                app,
                snippet,
                second_width,
                indent,
                badge.is_none(),
                matcher_ref,
            )
        };
        if let Some(spans) = badge {
            let pad = width.saturating_sub(second.width() + crate::tui::gist_panel::GLYPH_WIDTH);
            second.spans.push(Span::raw(" ".repeat(pad)));
            second.spans.extend(spans);
        }
        let first = Line::from(first);
        let first =
            if app.focus != super::state::Pane::List && app.list_state.selected() == Some(index) {
                retained_line(first, app.theme)
            } else {
                first
            };
        rendered.push(ListItem::new(vec![first, second]));
    }
    rendered
}

fn retained_line(mut line: Line<'static>, theme: super::theme::TuiTheme) -> Line<'static> {
    for span in &mut line.spans {
        let preferred = span.style.fg.unwrap_or(theme.accent);
        span.style = span
            .style
            .fg(theme.legible_on(theme.retained_bg, preferred))
            .bg(theme.retained_bg)
            .add_modifier(Modifier::BOLD);
    }
    line
}

fn compact_line(
    app: &App,
    snippet: &crate::domain::Snippet,
    width: usize,
    date: Option<[u8; 6]>,
    show_remote: bool,
    show_badge: bool,
    search_matcher: Option<&SearchHighlighter>,
) -> Line<'static> {
    let badge_width = usize::from(show_badge) * BADGE_COLUMN_WIDTH;
    let date_width = usize::from(date.is_some()) * DATE_COLUMN_WIDTH;
    let remote_width = usize::from(show_remote) * REMOTE_COLUMN_WIDTH;
    let marker_width = usize::from(snippet.locked) * LOCKED_MARKER_WIDTH;
    let available = width
        .saturating_sub(badge_width + COMPACT_PIN_WIDTH + date_width + remote_width + marker_width);
    let folder = format!(
        " [{}]",
        crate::domain::folder_label(&snippet.folder).replace('/', " > ")
    );
    let tags = snippet
        .tags
        .iter()
        .map(|tag| format!(" #{tag}"))
        .collect::<String>();
    let (title, folder, tags) = compact_fields(
        &snippet.title,
        &folder,
        &tags,
        available,
        date.is_none() && !show_remote && !snippet.locked,
    );
    let used = badge_width
        + COMPACT_PIN_WIDTH
        + text_width(&title) as usize
        + text_width(&folder) as usize
        + text_width(&tags) as usize
        + date_width
        + remote_width
        + marker_width;

    let mut spans = Vec::new();
    if show_badge {
        spans.extend([
            Span::styled(
                format!("{:<3}", snippet_badge(snippet)),
                Style::default().fg(app.theme.accent_alt),
            ),
            Span::raw(" "),
        ]);
    }
    spans.push(compact_pin(snippet.pinned, app.theme.warning));
    spans.extend(search_spans(
        app,
        search_matcher,
        &title,
        Style::default().add_modifier(Modifier::BOLD),
    ));
    spans.extend(search_spans(
        app,
        search_matcher,
        &folder,
        Style::default().fg(app.theme.muted),
    ));
    spans.extend(search_spans(
        app,
        search_matcher,
        &tags,
        Style::default().fg(app.theme.muted),
    ));
    spans.push(Span::raw(" ".repeat(width.saturating_sub(used))));
    // Ahead of the date, and padded to a constant width when any row carries a
    // badge, so the six-digit date column lines up down the whole list.
    if show_remote {
        match remote_marker(app, snippet) {
            Some(badge) => {
                spans.push(Span::raw(" "));
                spans.extend(badge);
            }
            None => spans.push(Span::raw("   ")),
        }
    }
    if let Some(date) = date {
        spans.push(Span::styled(
            format_date_prefix(date),
            Style::default().fg(app.theme.muted),
        ));
    }
    if snippet.locked {
        spans.push(Span::styled(" ⊘", Style::default().fg(app.theme.error)));
    }
    Line::from(spans)
}

fn compact_fields(
    title: &str,
    folder: &str,
    tags: &str,
    available: usize,
    guard_trailing_ellipsis: bool,
) -> (String, String, String) {
    // Compact mode spends width in semantic priority order. A long title may
    // intentionally consume the row before folder and tag metadata.
    let available = if guard_trailing_ellipsis
        && text_width(title) as usize + text_width(folder) as usize + text_width(tags) as usize
            > available
    {
        available.saturating_sub(1)
    } else {
        available
    };
    let title = widgets::truncate_end(title, available);
    let remaining = available.saturating_sub(text_width(&title) as usize);
    let folder = widgets::truncate_end(folder, remaining);
    let remaining = remaining.saturating_sub(text_width(&folder) as usize);
    let tags = widgets::truncate_end(tags, remaining);
    (title, folder, tags)
}

fn compact_pin(pinned: bool, color: ratatui::style::Color) -> Span<'static> {
    if pinned {
        Span::styled(
            "★ ",
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        )
    } else {
        Span::raw("  ")
    }
}

/// Compiles the literal, case-insensitive matcher once per rendered list.
#[cfg(test)]
fn literal_search_matcher(query: &str) -> Option<SearchHighlighter> {
    SearchHighlighter::new(query)
}

/// Splits visible search matches into their own spans. The warning background
/// makes matches obvious on ordinary rows; underlining survives the list's
/// selected-row style, which intentionally owns foreground and background.
fn search_spans(
    app: &App,
    matcher: Option<&SearchHighlighter>,
    value: &str,
    base: Style,
) -> Vec<Span<'static>> {
    let Some(matcher) = matcher else {
        return vec![Span::styled(value.to_owned(), base)];
    };
    if value.is_empty() {
        return vec![Span::styled(value.to_owned(), base)];
    }
    let Some((mut m_start, mut m_end)) = matcher.find(value) else {
        return vec![Span::styled(value.to_owned(), base)];
    };

    let matched = base
        .fg(app
            .theme
            .legible_on(app.theme.warning, app.theme.selection_fg))
        .bg(app.theme.warning)
        .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
    let mut spans = Vec::with_capacity(4);
    let mut cursor = 0;
    loop {
        if cursor < m_start {
            spans.push(Span::styled(value[cursor..m_start].to_owned(), base));
        }
        spans.push(Span::styled(value[m_start..m_end].to_owned(), matched));
        cursor = m_end;
        if cursor >= value.len() {
            break;
        }
        let Some((rel_start, rel_end)) = matcher.find(&value[cursor..]) else {
            break;
        };
        m_start = cursor + rel_start;
        m_end = cursor + rel_end;
    }
    if cursor < value.len() {
        spans.push(Span::styled(value[cursor..].to_owned(), base));
    }
    spans
}

/// Truncates a matching line from the left when its first match would otherwise
/// fall outside the pane. Search results should always show why they matched.
fn truncate_search_excerpt(
    value: &str,
    width: usize,
    guard_trailing_ellipsis: bool,
    matcher: Option<&SearchHighlighter>,
) -> String {
    if text_width(value) as usize <= width {
        return value.to_owned();
    }
    let width = if guard_trailing_ellipsis {
        width.saturating_sub(1)
    } else {
        width
    };
    let Some((found_start, found_end)) = matcher.and_then(|matcher| matcher.find(value)) else {
        return widgets::truncate_end(value, width);
    };
    if text_width(&value[..found_end]) as usize <= width {
        return widgets::truncate_end(value, width);
    }
    if width <= 1 {
        return "…".chars().take(width).collect();
    }
    format!(
        "…{}",
        widgets::truncate_end(&value[found_start..], width - 1)
    )
}

/// When an ellipsis would be the last visible cell in a pane, keep one blank
/// cell after it. Some terminal fonts draw the glyph slightly outside its cell,
/// which otherwise makes it appear to overwrite the right border.
fn truncate_end_guarded(value: &str, width: usize, guard_trailing_ellipsis: bool) -> String {
    let truncated = text_width(value) as usize > width;
    let width = if truncated && guard_trailing_ellipsis {
        width.saturating_sub(1)
    } else {
        width
    };
    widgets::truncate_end(value, width)
}

fn second_line_indent(show_badge: bool, reserve_pin_gutter: bool, width: usize) -> usize {
    (usize::from(show_badge) * BADGE_COLUMN_WIDTH)
        .max(usize::from(reserve_pin_gutter) * COMPACT_PIN_WIDTH)
        .min(width)
}

#[inline]
pub(crate) fn snippet_date_yymmdd_bytes(snippet: &crate::domain::Snippet) -> Option<[u8; 6]> {
    let timestamp = snippet
        .modified_at
        .as_deref()
        .unwrap_or_else(|| snippet.created_at.as_str());
    let bytes = timestamp.as_bytes();
    if bytes.len() >= 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[0..4].iter().all(u8::is_ascii_digit)
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[8..10].iter().all(u8::is_ascii_digit)
    {
        Some([bytes[2], bytes[3], bytes[5], bytes[6], bytes[8], bytes[9]])
    } else {
        None
    }
}

fn format_date_prefix(date: [u8; 6]) -> String {
    let bytes = [b' ', date[0], date[1], date[2], date[3], date[4], date[5]];
    String::from_utf8(bytes.to_vec()).expect("ASCII digits are valid UTF-8")
}

#[cfg(test)]
fn snippet_date_yymmdd(snippet: &crate::domain::Snippet) -> Option<String> {
    snippet_date_yymmdd_bytes(snippet)
        .map(|bytes| String::from_utf8(bytes.to_vec()).expect("ASCII digits are valid UTF-8"))
}

fn metadata_line(
    app: &App,
    snippet: &crate::domain::Snippet,
    width: usize,
    indent: usize,
    guard_trailing_ellipsis: bool,
    search_matcher: Option<&SearchHighlighter>,
) -> Line<'static> {
    let folder_path = crate::domain::folder_label(&snippet.folder).replace('/', " > ");
    let folder = format!("[{folder_path}]");
    let natural_width = indent
        + text_width(&folder) as usize
        + snippet
            .tags
            .iter()
            .enumerate()
            .map(|(index, tag)| {
                text_width(&format!("{}#{tag}", if index == 0 { " · " } else { " " })) as usize
            })
            .sum::<usize>();
    let width = if guard_trailing_ellipsis && natural_width > width {
        width.saturating_sub(1)
    } else {
        width
    };
    // `items` matches this to the table-wide badge column, while reserving two
    // cells when a pin must survive after that column is removed.
    let indent = indent.min(width);
    let folder = widgets::truncate_end(&folder, width.saturating_sub(indent));
    let mut spans = vec![pin_gutter(app, snippet.pinned, indent)];
    spans.extend(search_spans(
        app,
        search_matcher,
        &folder,
        Style::default().fg(app.theme.muted),
    ));
    let mut used = indent + text_width(&folder) as usize;
    for tag in &snippet.tags {
        let text = if used == indent {
            format!("#{tag}")
        } else if spans.len() == 2 {
            format!(" · #{tag}")
        } else {
            format!(" #{tag}")
        };
        let text_w = text_width(&text) as usize;
        if used + text_w > width {
            if used < width {
                spans.push(Span::styled("…", Style::default().fg(app.theme.muted)));
            }
            break;
        }
        used += text_w;
        let separator_len = text.find('#').unwrap_or(0);
        if separator_len > 0 {
            spans.push(Span::styled(
                text[..separator_len].to_owned(),
                Style::default().fg(app.theme.muted),
            ));
        }
        spans.extend(search_spans(
            app,
            search_matcher,
            &text[separator_len..],
            Style::default().fg(app.theme.tag),
        ));
    }
    Line::from(spans)
}

fn pin_gutter(app: &App, pinned: bool, width: usize) -> Span<'static> {
    let pin_style = Style::default()
        .fg(app.theme.warning)
        .add_modifier(Modifier::BOLD);
    match (pinned, width) {
        (_, 0) => Span::raw(""),
        (true, 1) => Span::styled("★", pin_style),
        (true, 2) => Span::styled("★ ", pin_style),
        (true, _) => Span::styled(format!(" ★ {}", " ".repeat(width - 3)), pin_style),
        (false, _) => Span::raw(" ".repeat(width)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_test_snippet(created_at: &str, modified_at: Option<&str>) -> crate::domain::Snippet {
        use crate::domain::{Fingerprint, Snippet, SnippetManifest};
        use uuid::Uuid;

        Snippet {
            manifest: SnippetManifest {
                schema_version: 1,
                id: Uuid::new_v4(),
                title: "Test".to_owned(),
                tags: vec![],
                pinned: false,
                locked: false,
                created_at: created_at.to_owned(),
                source: None,
                remotes: vec![],
                fragments: vec![],
                extra: Default::default(),
            },
            readme: None,
            folder: String::new(),
            package_path: std::path::PathBuf::new(),
            modified_at: modified_at.map(String::from),
            fingerprint: Fingerprint("abc".to_owned()),
            loaded_fragments: vec![],
        }
    }

    #[test]
    fn test_snippet_date_yymmdd_modified_at() {
        let snippet = make_test_snippet("2025-01-01T00:00:00Z", Some("2026-07-23T21:17:18Z"));
        assert_eq!(snippet_date_yymmdd(&snippet), Some("260723".to_owned()));
    }

    #[test]
    fn test_snippet_date_yymmdd_created_at_fallback() {
        let snippet = make_test_snippet("2025-11-04T12:34:56Z", None);
        assert_eq!(snippet_date_yymmdd(&snippet), Some("251104".to_owned()));
    }

    #[test]
    fn test_snippet_date_yymmdd_invalid_format() {
        let snippet = make_test_snippet("invalid-date", None);
        assert_eq!(snippet_date_yymmdd(&snippet), None);
    }

    #[test]
    fn test_snippet_date_alignment_with_cjk_title() {
        let mut snippet = make_test_snippet("2026-07-26T12:00:00Z", None);
        snippet.manifest.title = "SQL LEETCODE 题型总结".to_owned();
        let date_str = snippet_date_yymmdd(&snippet);
        assert_eq!(date_str, Some("260726".to_owned()));

        for width in [30, 20, 14] {
            let columns = row_columns(width, true, false, true, 0);
            let left_width = usize::from(columns.badge) * BADGE_COLUMN_WIDTH;
            let date_width = usize::from(columns.date) * DATE_COLUMN_WIDTH;
            let title = widgets::truncate_end(
                &snippet.manifest.title,
                width.saturating_sub(left_width + date_width),
            );
            let title_w = text_width(&title) as usize;
            let used = left_width + title_w + date_width;
            let padding_len = width.saturating_sub(used);
            assert_eq!(left_width + title_w + padding_len + date_width, width);
            assert!(title_w >= MIN_TITLE_WIDTH, "width: {width}");
        }
    }

    #[test]
    fn row_columns_protect_the_title_in_priority_order() {
        let full = row_columns(21, true, false, true, 0);
        assert!(full.date);
        assert!(full.badge);

        let without_date = row_columns(20, true, false, true, 0);
        assert!(!without_date.date);
        assert!(without_date.badge);

        let without_badge = row_columns(13, true, false, true, 0);
        assert!(!without_badge.date);
        assert!(!without_badge.badge);

        let compact_full = row_columns(26, true, true, true, COMPACT_PIN_WIDTH);
        assert!(compact_full.date);
        assert!(compact_full.remote);
        assert!(compact_full.badge);

        let compact_without_date = row_columns(25, true, true, true, COMPACT_PIN_WIDTH);
        assert!(!compact_without_date.date);
        assert!(compact_without_date.remote);
        assert!(compact_without_date.badge);

        let compact_without_gist = row_columns(18, true, true, true, COMPACT_PIN_WIDTH);
        assert!(!compact_without_gist.date);
        assert!(!compact_without_gist.remote);
        assert!(compact_without_gist.badge);
    }

    #[test]
    fn shifting_columns_are_whole_list_decisions() {
        let comfortable =
            table_columns(14, false, false, [(true, true, true), (true, false, false)]);
        assert!(!comfortable.badge);
        assert!(comfortable.pin_gutter);

        let compact = table_columns(16, false, true, [(true, true, true), (true, false, false)]);
        assert!(!compact.badge);

        assert!(table_columns(20, true, true, [(false, false, false)]).remote);
        assert!(
            !table_columns(20, true, true, [(false, false, false), (true, true, false)]).remote
        );
    }

    #[test]
    fn compact_fields_spend_width_on_title_before_metadata() {
        let (title, folder, tags) =
            compact_fields("Compress Video", " [Video CLI]", " #ffmpeg", 14, false);
        assert_eq!(title, "Compress Video");
        assert!(folder.is_empty());
        assert!(tags.is_empty());

        let (title, folder, tags) = compact_fields("Alpha", " [AI]", " #rust", 14, false);
        assert_eq!(title, "Alpha");
        assert_eq!(folder, " [AI]");
        assert_eq!(tags, " #r…");
    }

    #[test]
    fn compact_pin_uses_a_fixed_visible_gutter() {
        let color = ratatui::style::Color::Yellow;
        let pin = compact_pin(true, color);
        assert_eq!(pin.content.as_ref(), "★ ");
        assert!(pin.style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(compact_pin(false, color).content.as_ref(), "  ");
    }

    #[test]
    fn trailing_ellipsis_keeps_one_cell_clear_of_the_border() {
        assert_eq!(truncate_end_guarded("Alpha", 4, false), "Alp…");
        assert_eq!(truncate_end_guarded("Alpha", 4, true), "Al…");

        let temporary = tempfile::tempdir().unwrap();
        let library =
            crate::filesystem::Library::init(&temporary.path().join("Test.sniplib"), None).unwrap();
        let app = App::new(library, &crate::config::AppConfig::default()).unwrap();
        let mut snippet = make_test_snippet("2026-07-26T12:00:00Z", None);
        snippet.manifest.title = "A title that needs truncating".to_owned();
        snippet.folder = "A folder that needs truncating".to_owned();

        let compact = compact_line(&app, &snippet, 14, None, false, false, None);
        let compact_text = compact
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>();
        assert_eq!(text_width(&compact_text), 14);
        assert!(compact_text.ends_with(' '));

        let metadata = metadata_line(&app, &snippet, 12, 0, true, None);
        assert_eq!(metadata.width(), 11);
        assert!(metadata.spans.last().unwrap().content.ends_with('…'));
    }

    #[test]
    fn search_excerpt_keeps_a_late_match_inside_the_visible_window() {
        let matcher = literal_search_matcher("brew").unwrap();
        let excerpt = truncate_search_excerpt(
            "Reminders, not the older tool in homebrew-core",
            20,
            false,
            Some(&matcher),
        );

        assert!(excerpt.starts_with('…'));
        assert!(excerpt.contains("brew"));
        assert!(text_width(&excerpt) <= 20);
    }

    #[test]
    fn second_line_follows_the_badge_column_without_losing_a_pin() {
        assert_eq!(second_line_indent(true, false, 12), 4);
        assert_eq!(second_line_indent(false, false, 12), 0);
        assert_eq!(second_line_indent(false, true, 12), 2);

        let temporary = tempfile::tempdir().unwrap();
        let library =
            crate::filesystem::Library::init(&temporary.path().join("Test.sniplib"), None).unwrap();
        let app = App::new(library, &crate::config::AppConfig::default()).unwrap();
        assert_eq!(pin_gutter(&app, true, 2).content.as_ref(), "★ ");

        let mut snippet = make_test_snippet("2026-07-26T12:00:00Z", None);
        snippet.folder = "Code".to_owned();
        let unindented = metadata_line(&app, &snippet, 12, 0, false, None)
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>();
        assert!(unindented.starts_with("[Code]"));

        let aligned_unpinned = metadata_line(&app, &snippet, 12, 2, false, None)
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>();
        assert!(aligned_unpinned.starts_with("  [Code]"));

        snippet.manifest.pinned = true;
        let pinned_line = metadata_line(&app, &snippet, 12, 2, false, None);
        let pinned = pinned_line
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>();
        assert!(pinned.starts_with("★ [Code]"));
        assert!(
            pinned_line.spans[0]
                .style
                .add_modifier
                .contains(Modifier::BOLD)
        );
    }

    #[test]
    fn compact_state_markers_survive_after_optional_columns_are_removed() {
        let temporary = tempfile::tempdir().unwrap();
        let library =
            crate::filesystem::Library::init(&temporary.path().join("Test.sniplib"), None).unwrap();
        let app = App::new(library, &crate::config::AppConfig::default()).unwrap();
        let mut snippet = make_test_snippet("2026-07-26T12:00:00Z", None);
        snippet.manifest.title = "A title that needs truncating".to_owned();
        snippet.manifest.pinned = true;
        snippet.manifest.locked = true;

        let line = compact_line(&app, &snippet, 14, None, false, false, None);
        let text = line
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>();
        assert!(text.contains("★ "));
        assert!(text.contains(" ⊘"));
        assert_eq!(text_width(&text), 14);
    }

    #[test]
    fn table_columns_from_summary_matches_bruteforce_across_all_flag_masks() {
        for flags_mask in 0..16u8 {
            let mut rows = Vec::new();
            for combo in 0..4u8 {
                if flags_mask & (1 << combo) != 0 {
                    let has_date = (combo & 0b10) != 0;
                    let locked = (combo & 0b01) != 0;
                    rows.push((has_date, locked));
                }
            }
            for any_badge in [false, true] {
                for any_pinned in [false, true] {
                    for compact in [false, true] {
                        for width in 0..=40 {
                            let summary = VisibleListSummary {
                                any_badge,
                                any_pinned,
                                flags_mask,
                            };
                            let fast = table_columns_from_summary(width, compact, summary);

                            let fixed_width = |locked| {
                                usize::from(compact) * COMPACT_PIN_WIDTH
                                    + usize::from(locked) * LOCKED_MARKER_WIDTH
                            };
                            let expected_gist = compact
                                && any_badge
                                && rows.iter().all(|&(d, l)| {
                                    row_columns(width, d, true, true, fixed_width(l)).remote
                                });
                            let expected_badge = rows.iter().all(|&(d, l)| {
                                row_columns(width, d, expected_gist, true, fixed_width(l)).badge
                            });
                            assert_eq!(fast.remote, expected_gist);
                            assert_eq!(fast.badge, expected_badge);
                            assert_eq!(fast.pin_gutter, any_pinned);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn ascii_search_highlighter_matches_regex_for_ascii_and_mixed_haystacks() {
        let temporary = tempfile::tempdir().unwrap();
        let library =
            crate::filesystem::Library::init(&temporary.path().join("SearchHL.sniplib"), None)
                .unwrap();
        let app = App::new(library, &crate::config::AppConfig::default()).unwrap();
        let base = Style::default().fg(app.theme.muted);

        for (query, haystack) in [
            ("brew", "Reminders in homebrew-core and BREW"),
            ("aa", "aaa"),
            ("1", "101 Dalmatians"),
            ("foo", "中文 Foo bar foo_baz"),
            ("café", "CAFÉ latte café"),
        ] {
            let hl = SearchHighlighter::new(query).unwrap();
            let regex = RegexBuilder::new(&regex::escape(query))
                .case_insensitive(true)
                .build()
                .unwrap();
            let got = search_spans(&app, Some(&hl), haystack, base);
            let expected_matches: Vec<(usize, usize)> = regex
                .find_iter(haystack)
                .map(|m| (m.start(), m.end()))
                .collect();
            let mut cursor = 0;
            let mut reconstructed = String::new();
            let mut got_matches = Vec::new();
            for span in &got {
                let len = span.content.len();
                reconstructed.push_str(span.content.as_ref());
                if span.style.add_modifier.contains(Modifier::UNDERLINED) {
                    got_matches.push((cursor, cursor + len));
                }
                cursor += len;
            }
            assert_eq!(reconstructed, haystack);
            assert_eq!(got_matches, expected_matches, "{query:?} in {haystack:?}");
        }
    }
}

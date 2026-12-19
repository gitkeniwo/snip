use std::sync::Arc;

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use time::OffsetDateTime;

use crate::domain::{Fragment, Snippet};
use crate::keys::{Keymap, Mode};
use crate::tui::command::CommandId;

use super::super::app::App;
use super::super::icons;
use super::super::key_labels;
use super::super::selection::{SelectionKey, text_width};
use super::super::state::Pane;
use super::super::subscribe_panel::{SubscriptionBadge, source_spans, source_width};
use super::super::theme::TuiTheme;
use super::super::widgets;
use super::{PreviewTarget, has_readme};

/// The tree row and status-line label for snippet-level prose. It is the
/// filename the gist publisher writes, and it is its own icon.
const README_LABEL: &str = "README.md";

const FRAGMENT_LIST_MAX_ROWS: usize = 12;
const PREVIEW_MIN_CONTENT_ROWS: u16 = 3;

pub fn draw_preview(frame: &mut Frame<'_>, app: &mut App, area: Rect) {
    let catalog = Arc::clone(&app.catalog);
    let snippet = app.selected_id.and_then(|id| catalog.get(id));
    let accent = app.theme.accent;
    draw_preview_of(frame, app, area, snippet, accent);
}

/// Renders the preview pane for an explicit snippet, so the trash view can show
/// a deleted package through exactly the same path as a live one.
pub fn draw_preview_of(
    frame: &mut Frame<'_>,
    app: &mut App,
    area: Rect,
    snippet: Option<&Snippet>,
    accent: ratatui::style::Color,
) {
    let block = widgets::preview_block_tinted(
        app.focus == Pane::Preview,
        app.theme,
        accent,
        snippet,
        app.preview_target,
        area.width,
    );
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let Some(snippet) = snippet else {
        app.layout.preview_fragments = Rect::default();
        frame.render_widget(
            Paragraph::new("No snippets match the current filter")
                .style(Style::default().fg(app.theme.muted))
                .alignment(Alignment::Center),
            inner,
        );
        return;
    };
    let has_tags = !snippet.tags.is_empty();
    let total_fragments = snippet.loaded_fragments.len();
    let expanded = app.fragments_expanded && total_fragments > 0;
    let subscribed = app.subscriptions.contains_key(&snippet.id);
    let fragment_rows = if expanded {
        // Sized on rows, not fragments: a snippet at the cap must not lose its
        // README row silently.
        let rows = total_fragments + usize::from(has_readme(snippet));
        let wanted = 1 + rows.min(FRAGMENT_LIST_MAX_ROWS) as u16;
        let fixed = 2 + u16::from(subscribed) + u16::from(has_tags) + 1;
        let budget = inner
            .height
            .saturating_sub(fixed)
            .saturating_sub(PREVIEW_MIN_CONTENT_ROWS)
            .max(1);
        wanted.min(budget)
    } else {
        1
    };
    let mut constraints = vec![Constraint::Length(1), Constraint::Length(1)];
    constraints.extend(subscribed.then_some(Constraint::Length(1)));
    constraints.push(Constraint::Length(fragment_rows));
    constraints.extend(has_tags.then_some(Constraint::Length(1)));
    constraints.extend([Constraint::Length(1), Constraint::Min(0)]);
    let regions = Layout::vertical(constraints).split(inner);
    let mut regions = regions.iter().copied();
    let mut next = || regions.next().unwrap_or_default();
    let title_area = next();
    let metadata_area = next();
    let source_area = subscribed.then(&mut next);
    let fragment_area = next();
    let tags_area = has_tags.then(&mut next);
    let rule_area = next();
    let raw_content_area = next();
    let content_area = if app.show_line_numbers {
        raw_content_area
    } else {
        widgets::inset_left(raw_content_area, 1)
    };
    app.layout.preview_fragments = widgets::inset_left(fragment_area, 1);
    app.layout.preview_content = content_area;
    draw_preview_header(
        frame,
        app,
        snippet,
        PreviewHeaderAreas {
            title: title_area,
            metadata: metadata_area,
            source: source_area,
            fragment: fragment_area,
            tags: tags_area,
            rule: rule_area,
        },
    );
    let mut preview_cache = std::mem::take(&mut app.preview);
    match preview_cache.get(
        snippet,
        app.preview_target,
        content_area.width.max(1),
        app.show_line_numbers,
        &app.highlighter,
        app.theme,
    ) {
        Ok((rendered, rebuilt)) => {
            let selection_key = SelectionKey {
                snippet_id: snippet.id,
                target: app.preview_target,
                fingerprint: snippet.fingerprint.0.clone(),
            };
            if rebuilt
                || !app.preview_selection.is_prepared_for(&selection_key)
                || !app.preview_selection.shares_rows(&rendered.rows)
            {
                app.preview_selection
                    .prepare(selection_key, Arc::clone(&rendered.rows));
            } else {
                app.preview_selection.reclamp();
            }
            let max_scroll = rendered
                .text
                .lines
                .len()
                .saturating_sub(content_area.height as usize)
                .min(u16::MAX as usize) as u16;
            app.preview_scroll = app.preview_scroll.min(max_scroll);
            for (offset, line) in rendered
                .text
                .lines
                .iter()
                .skip(usize::from(app.preview_scroll))
                .take(content_area.height as usize)
                .enumerate()
            {
                frame.render_widget(
                    line,
                    Rect::new(
                        content_area.x,
                        content_area.y.saturating_add(offset as u16),
                        content_area.width,
                        1,
                    ),
                );
            }
            draw_preview_selection(frame, app, content_area);
        }
        Err(error) => {
            app.preview_selection.clear();
            frame.render_widget(
                Paragraph::new(error.to_string()).style(Style::default().fg(app.theme.error)),
                content_area,
            );
        }
    }
    app.preview = preview_cache;
}

struct PreviewHeaderAreas {
    title: Rect,
    metadata: Rect,
    /// Present only for a subscribed snippet.
    source: Option<Rect>,
    fragment: Rect,
    tags: Option<Rect>,
    rule: Rect,
}

fn draw_preview_header(
    frame: &mut Frame<'_>,
    app: &mut App,
    snippet: &Snippet,
    areas: PreviewHeaderAreas,
) {
    let title_area = widgets::inset_left(areas.title, 1);
    let metadata_area = widgets::inset_left(areas.metadata, 1);
    let fragment_area = widgets::inset_left(areas.fragment, 1);
    let tags_area = areas.tags.map(|area| widgets::inset_left(area, 1));
    let rule_area = widgets::inset_left(areas.rule, 1);
    // Markers are flush right, and separators appear only *between* markers that
    // are actually present — an unconditional one leaves an orphan dot.
    let mut markers: Vec<Span<'static>> = Vec::new();
    let push_marker = |span: Span<'static>, markers: &mut Vec<Span<'static>>| {
        if !markers.is_empty() {
            markers.push(Span::styled(" · ", Style::default().fg(app.theme.muted)));
        }
        markers.push(span);
    };
    if snippet.pinned {
        push_marker(
            Span::styled("★ pinned", Style::default().fg(app.theme.warning)),
            &mut markers,
        );
    }
    if snippet.locked {
        push_marker(
            Span::styled("⊘ locked", Style::default().fg(app.theme.warning)),
            &mut markers,
        );
    }
    if let Some(badge) = app
        .gist_badges
        .get(&snippet.id)
        .copied()
        .map(|badge| crate::tui::gist_panel::glyph(badge, app.theme))
    {
        let [mark, status] = badge;
        push_marker(mark, &mut markers);
        markers.push(status);
    }
    if let Some(badge) = app.subscriptions.get(&snippet.id) {
        let [mark, status] = crate::tui::subscribe_panel::glyph(badge.state, app.theme);
        push_marker(mark, &mut markers);
        markers.push(status);
    }
    // Flush right, matching the dates on the metadata line directly below.
    // Widths are measured in display cells (`text_width`), not characters:
    // a wide glyph such as CJK text occupies two cells, and char-counting
    // would under-size the title and overrun the right edge.
    let marker_width = markers
        .iter()
        .map(|span| text_width(&span.content) as usize)
        .sum::<usize>();
    let available = title_area.width as usize;
    // The tag of a subscribed snippet stays when the title is truncated.
    let subscribed = app.subscriptions.contains_key(&snippet.id);
    let tag = if subscribed { "[sub] " } else { "" };
    // One cell always separates the title from the first marker.
    let title_width = available.saturating_sub(tag.len() + marker_width + 1);
    let title = widgets::truncate_end(&snippet.title, title_width);
    let used = tag.len() + text_width(&title) as usize + marker_width;
    let padding = available.saturating_sub(used);
    let mut spans = vec![
        Span::styled(
            tag,
            Style::default()
                .fg(app.theme.subscribe)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(title, Style::default().add_modifier(Modifier::BOLD)),
        Span::raw(" ".repeat(padding)),
    ];
    spans.append(&mut markers);
    frame.render_widget(Paragraph::new(Line::from(spans)), title_area);
    // The fingerprint is the line's anchor, so a wide folder gives way to it
    // rather than pushing it off the right edge.
    const FINGERPRINT_CELLS: usize = 8;
    let folder = widgets::truncate_end(
        crate::domain::folder_label(&snippet.folder),
        (metadata_area.width as usize).saturating_sub(FINGERPRINT_CELLS + 3),
    );
    let mut metadata = vec![
        Span::styled(folder, Style::default().fg(app.theme.muted)),
        Span::styled(" · ", Style::default().fg(app.theme.muted)),
        Span::styled(
            snippet
                .fingerprint
                .0
                .chars()
                .take(FINGERPRINT_CELLS)
                .collect::<String>(),
            Style::default().fg(app.theme.muted),
        ),
    ];
    // Dates ride the right edge of the same line rather than costing a row, and
    // drop the less useful half before disappearing entirely on a narrow pane.
    let added = yymmdd(Some(&snippet.created_at)).map(|date| format!("added {date}"));
    let edited = yymmdd(snippet.modified_at.as_deref()).map(|date| format!("edited {date}"));
    let used: usize = metadata
        .iter()
        .map(|span| text_width(&span.content) as usize)
        .sum();
    let available = metadata_area.width as usize;
    let candidates = [
        match (&added, &edited) {
            (Some(added), Some(edited)) => Some(format!("{added}  {edited}")),
            _ => None,
        },
        edited.clone(),
        added.clone(),
    ];
    if let Some(dates) = candidates
        .into_iter()
        .flatten()
        .find(|dates| used + text_width(dates) as usize + 2 <= available)
    {
        let dates_width = text_width(&dates) as usize;
        let padding = available.saturating_sub(used + dates_width);
        metadata.push(Span::raw(" ".repeat(padding)));
        metadata.push(Span::styled(dates, Style::default().fg(app.theme.muted)));
    }
    frame.render_widget(Paragraph::new(Line::from(metadata)), metadata_area);
    if let Some((area, badge)) = areas.source.zip(app.subscriptions.get(&snippet.id)) {
        let now = OffsetDateTime::now_utc().unix_timestamp();
        draw_source_line(frame, widgets::inset_left(area, 1), badge, now, app.theme);
    }

    let total_fragments = snippet.loaded_fragments.len();
    app.layout.fragment_rows.clear();
    if app.fragments_expanded && total_fragments > 0 {
        draw_fragment_tree(frame, app, snippet, fragment_area);
    } else {
        draw_fragment_line(frame, app, snippet, fragment_area);
    }

    if let Some(tags_area) = tags_area {
        let mut tags = Vec::new();
        for tag in &snippet.tags {
            if !tags.is_empty() {
                tags.push(Span::raw(" "));
            }
            tags.push(Span::styled(
                format!("#{tag}"),
                Style::default().fg(app.theme.tag),
            ));
        }
        frame.render_widget(Paragraph::new(Line::from(tags)), tags_area);
    }
    widgets::draw_rule(frame, rule_area, app.theme);
}

/// Where a subscribed snippet comes from, with the last check flush right. The
/// time goes before the path is shortened.
fn draw_source_line(
    frame: &mut Frame<'_>,
    area: Rect,
    badge: &SubscriptionBadge,
    now: i64,
    theme: TuiTheme,
) {
    let available = usize::from(area.width);
    let checked = badge.checked_at.map_or_else(
        || "not checked yet".to_owned(),
        |at| format!("checked {}", crate::git::relative_time(at, now)),
    );
    let used = source_width(&badge.place, &badge.path);
    let checked_width = usize::from(text_width(&checked));
    let mut spans = source_spans(&badge.place, &badge.path, available, theme);
    if used + 2 + checked_width <= available {
        spans.push(Span::raw(" ".repeat(available - used - checked_width)));
        spans.push(Span::styled(checked, Style::default().fg(theme.muted)));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// Explicit titles are kept verbatim; only filename fallbacks lose an index prefix.
pub(crate) fn fragment_label(fragment: &Fragment) -> String {
    if !fragment.title.trim().is_empty() {
        return fragment.title.clone();
    }
    let Some(stem) = std::path::Path::new(&fragment.file)
        .file_stem()
        .and_then(|value| value.to_str())
    else {
        return "untitled".to_owned();
    };
    let digit_count = stem.chars().take_while(char::is_ascii_digit).count();
    let label = stem
        .get(digit_count..)
        .and_then(|rest| {
            rest.chars()
                .next()
                .filter(|separator| matches!(separator, '-' | '_' | ' '))
                .map(|separator| &rest[separator.len_utf8()..])
        })
        .unwrap_or(stem);
    if label.is_empty() {
        "untitled".to_owned()
    } else {
        label.to_owned()
    }
}

fn spans_width(spans: &[Span<'_>]) -> u16 {
    spans.iter().fold(0, |width, span| {
        width.saturating_add(text_width(span.content.as_ref()))
    })
}

fn spans_fit_with_gap(left: &[Span<'_>], right: &[Span<'_>], width: u16) -> bool {
    spans_width(left).saturating_add(if right.is_empty() {
        0
    } else {
        2u16.saturating_add(spans_width(right))
    }) <= width
}

fn fragment_has_note(fragment: &Fragment) -> bool {
    fragment
        .note_content
        .as_deref()
        .is_some_and(|note| !note.is_empty())
}

#[derive(Clone, Copy)]
struct FragmentLineOptions {
    hint: bool,
    note: bool,
    lines: bool,
    title: bool,
    title_width: Option<usize>,
}

fn make_fragment_line(
    theme: TuiTheme,
    keymap: &Keymap,
    stack: &[Mode],
    target: PreviewTarget,
    snippet: &Snippet,
    options: FragmentLineOptions,
) -> (Vec<Span<'static>>, Vec<Span<'static>>) {
    let total = snippet.loaded_fragments.len();
    let Some(current_index) = target.fragment_index() else {
        return make_readme_line(theme, keymap, stack, snippet, options);
    };
    let current = current_index.saturating_add(1).min(total);
    let fragment = snippet.loaded_fragments.get(current_index);
    let mut left = vec![Span::styled(
        if total > 0 { "+ " } else { "  " },
        Style::default()
            .fg(theme.warning)
            .add_modifier(Modifier::BOLD),
    )];
    left.push(Span::styled(
        if total == 1 { "fragment" } else { "fragments" },
        Style::default().fg(theme.accent),
    ));
    if total > 1 {
        left.push(Span::raw("  "));
        left.push(Span::styled(
            format!("{current}/{total}"),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ));
    }
    if options.title {
        left.push(Span::styled(" · ", Style::default().fg(theme.rule)));
        let label = fragment
            .map(fragment_label)
            .unwrap_or_else(|| "untitled".to_owned());
        left.push(Span::styled(
            options
                .title_width
                .map_or(label.clone(), |width| widgets::truncate_end(&label, width)),
            Style::default()
                .fg(theme.bar_fg)
                .add_modifier(Modifier::BOLD),
        ));
    }
    if let Some(fragment) = fragment {
        if options.lines {
            left.push(Span::raw("  "));
            left.push(Span::styled(
                widgets::count_lines(&fragment.content).to_string(),
                Style::default().fg(theme.accent),
            ));
            left.push(Span::styled(" L", Style::default().fg(theme.muted)));
        }
        if options.note && fragment_has_note(fragment) {
            left.push(Span::styled(
                "  +n",
                Style::default()
                    .fg(theme.accent_alt)
                    .add_modifier(Modifier::BOLD),
            ));
        }
    }
    let hint = if options.hint && total > 0 {
        switch_and_expand_hint(theme, keymap, stack)
    } else {
        Vec::new()
    };
    (left, hint)
}

/// The README's collapsed line. It carries no `x/y` counter — the README is
/// outside the fragment count, so there is no position to report — no note
/// marker, and no language badge.
fn make_readme_line(
    theme: TuiTheme,
    keymap: &Keymap,
    stack: &[Mode],
    snippet: &Snippet,
    options: FragmentLineOptions,
) -> (Vec<Span<'static>>, Vec<Span<'static>>) {
    let mut left = vec![Span::styled(
        "+ ",
        Style::default()
            .fg(theme.warning)
            .add_modifier(Modifier::BOLD),
    )];
    if options.title {
        left.push(Span::styled(
            options.title_width.map_or_else(
                || README_LABEL.to_owned(),
                |width| widgets::truncate_end(README_LABEL, width),
            ),
            Style::default()
                .fg(theme.bar_fg)
                .add_modifier(Modifier::BOLD),
        ));
    }
    if options.lines {
        left.push(Span::styled("  ·  ", Style::default().fg(theme.rule)));
        left.push(Span::styled(
            widgets::count_lines(snippet.readme.as_deref().unwrap_or_default()).to_string(),
            Style::default().fg(theme.accent),
        ));
        left.push(Span::styled(" L", Style::default().fg(theme.muted)));
    }
    let hint = if options.hint {
        switch_and_expand_hint(theme, keymap, stack)
    } else {
        Vec::new()
    };
    (left, hint)
}

fn action_hint(label: String, action: &'static str, theme: TuiTheme) -> Vec<Span<'static>> {
    if label.is_empty() {
        return Vec::new();
    }
    vec![
        Span::styled(
            label,
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!(" {action}"), Style::default().fg(theme.muted)),
    ]
}

fn join_action_hints<const N: usize>(groups: [Vec<Span<'static>>; N]) -> Vec<Span<'static>> {
    let mut joined = Vec::new();
    for group in groups.into_iter().filter(|group| !group.is_empty()) {
        if !joined.is_empty() {
            joined.push(Span::raw("  "));
        }
        joined.extend(group);
    }
    joined
}

fn switch_and_expand_hint(theme: TuiTheme, keymap: &Keymap, stack: &[Mode]) -> Vec<Span<'static>> {
    let switch = key_labels::display_primary_bindings(
        keymap,
        stack,
        &[
            (Mode::Global, CommandId::PreviewPreviousItem),
            (Mode::Global, CommandId::PreviewNextItem),
        ],
    );
    let expand = key_labels::display_primary_bindings(
        keymap,
        stack,
        &[(Mode::Preview, CommandId::PreviewExpandFragments)],
    );
    join_action_hints([
        action_hint(switch, "switch", theme),
        action_hint(expand, "expand", theme),
    ])
}

#[cfg(test)]
fn fragment_line_spans(
    theme: TuiTheme,
    target: PreviewTarget,
    snippet: &Snippet,
    width: u16,
) -> (Vec<Span<'static>>, Vec<Span<'static>>) {
    let keymap = Keymap::defaults();
    fragment_line_spans_with_keymap(
        theme,
        &keymap,
        &[Mode::Preview, Mode::Global],
        target,
        snippet,
        width,
    )
}

fn fragment_line_spans_with_keymap(
    theme: TuiTheme,
    keymap: &Keymap,
    stack: &[Mode],
    target: PreviewTarget,
    snippet: &Snippet,
    width: u16,
) -> (Vec<Span<'static>>, Vec<Span<'static>>) {
    let mut options = FragmentLineOptions {
        hint: true,
        note: true,
        lines: true,
        title: true,
        title_width: None,
    };
    let fits = |left: &[Span<'_>], hint: &[Span<'_>]| spans_fit_with_gap(left, hint, width);
    let mut parts = make_fragment_line(theme, keymap, stack, target, snippet, options);
    if !fits(&parts.0, &parts.1) {
        options.hint = false;
        parts = make_fragment_line(theme, keymap, stack, target, snippet, options);
    }
    if !fits(&parts.0, &parts.1) {
        options.note = false;
        parts = make_fragment_line(theme, keymap, stack, target, snippet, options);
    }
    if !fits(&parts.0, &parts.1) {
        options.lines = false;
        parts = make_fragment_line(theme, keymap, stack, target, snippet, options);
    }
    if !fits(&parts.0, &parts.1) {
        // Measured from the label this target actually renders, not from a
        // separator literal: the README's separator is not the fragment's.
        let natural = match target {
            PreviewTarget::Fragment(index) => snippet
                .loaded_fragments
                .get(index)
                .map(fragment_label)
                .map_or(8, |label| text_width(&label) as usize),
            PreviewTarget::Readme => text_width(README_LABEL) as usize,
        };
        let without_title = spans_width(&parts.0).saturating_sub(natural as u16);
        options.title_width = Some(usize::from(width.saturating_sub(without_title)).max(8));
        parts = make_fragment_line(theme, keymap, stack, target, snippet, options);
    }
    if !fits(&parts.0, &parts.1) {
        options.title = false;
        parts = make_fragment_line(theme, keymap, stack, target, snippet, options);
    }
    parts
}

fn draw_fragment_line(frame: &mut Frame<'_>, app: &App, snippet: &Snippet, area: Rect) {
    let (left, hint) = fragment_line_spans_with_keymap(
        app.theme,
        &app.keymap,
        &Mode::stack(app),
        app.preview_target,
        snippet,
        area.width,
    );
    frame.render_widget(Paragraph::new(Line::from(left)), area);
    if !hint.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::from(hint)).alignment(Alignment::Right),
            area,
        );
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct FragmentTreeColumns {
    note: bool,
    lines: bool,
    badge: bool,
    title_width: usize,
}

fn fragment_tree_columns(
    width: u16,
    idx_width: usize,
    line_width: usize,
    natural_title_width: usize,
) -> FragmentTreeColumns {
    let base = 2 + 2 + 1 + idx_width + 2;
    let mut columns = FragmentTreeColumns {
        note: true,
        lines: true,
        badge: true,
        title_width: 8,
    };
    let required = |columns: FragmentTreeColumns| {
        base + 8
            + usize::from(columns.note) * 4
            + usize::from(columns.lines) * (2 + line_width + 2)
            + usize::from(columns.badge) * (2 + 3)
    };
    if required(columns) > width as usize {
        columns.note = false;
    }
    if required(columns) > width as usize {
        columns.lines = false;
    }
    if required(columns) > width as usize {
        columns.badge = false;
    }
    let fixed = base
        + usize::from(columns.note) * 4
        + usize::from(columns.lines) * (2 + line_width + 2)
        + usize::from(columns.badge) * (2 + 3);
    let budget = (width as usize).saturating_sub(fixed);
    columns.title_width = natural_title_width.clamp(8, budget.max(8));
    columns
}

fn draw_fragment_tree(frame: &mut Frame<'_>, app: &mut App, snippet: &Snippet, area: Rect) {
    let total = snippet.loaded_fragments.len();
    let header = vec![
        Span::styled(
            "- ",
            Style::default()
                .fg(app.theme.warning)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            if total == 1 { "fragment" } else { "fragments" },
            Style::default().fg(app.theme.accent),
        ),
        Span::raw("  "),
        Span::styled(
            total.to_string(),
            Style::default()
                .fg(app.theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    let stack = Mode::stack(app);
    let collapse_hint = action_hint(
        key_labels::display_primary_bindings(
            &app.keymap,
            &stack,
            &[(Mode::Preview, CommandId::PreviewCollapseFragments)],
        ),
        "collapse",
        app.theme,
    );
    let readme = has_readme(snippet);
    let rows = total + usize::from(readme);
    let switch_hint = if rows > 1 {
        action_hint(
            key_labels::display_primary_bindings(
                &app.keymap,
                &stack,
                &[
                    (Mode::Global, CommandId::PreviewPreviousItem),
                    (Mode::Global, CommandId::PreviewNextItem),
                ],
            ),
            "switch",
            app.theme,
        )
    } else {
        Vec::new()
    };
    let (hint, fallback_hint) = if app.fragment_grab.is_some() {
        let drop = action_hint(
            key_labels::display_primary_bindings(
                &app.keymap,
                &stack,
                &[(Mode::FragmentGrab, CommandId::GrabDrop)],
            ),
            "drop",
            app.theme,
        );
        let cancel = action_hint(
            key_labels::display_primary_bindings(
                &app.keymap,
                &stack,
                &[(Mode::FragmentGrab, CommandId::UiDismiss)],
            ),
            "cancel",
            app.theme,
        );
        (join_action_hints([drop, cancel.clone()]), cancel)
    } else {
        (
            join_action_hints([switch_hint, collapse_hint.clone()]),
            collapse_hint,
        )
    };
    let header_area = Rect { height: 1, ..area };
    frame.render_widget(Paragraph::new(Line::from(header.clone())), header_area);
    if spans_fit_with_gap(&header, &hint, area.width) {
        frame.render_widget(
            Paragraph::new(Line::from(hint)).alignment(Alignment::Right),
            header_area,
        );
    } else {
        if spans_fit_with_gap(&header, &fallback_hint, area.width) {
            frame.render_widget(
                Paragraph::new(Line::from(fallback_hint)).alignment(Alignment::Right),
                header_area,
            );
        }
    }

    let readme_lines = if readme {
        widgets::count_lines(snippet.readme.as_deref().unwrap_or_default())
    } else {
        0
    };
    let visible = area.height.saturating_sub(1) as usize;
    let selected_display = app.fragment_grab.map_or_else(
        || match app.preview_target {
            PreviewTarget::Fragment(index) => index,
            PreviewTarget::Readme => total,
        },
        |grab| grab.current,
    );
    let scroll = selected_display
        .saturating_sub(visible.saturating_sub(1))
        .min(rows.saturating_sub(visible));
    // The README has no number and must not widen the index column.
    let idx_width = total.to_string().len();
    let line_width = snippet
        .loaded_fragments
        .iter()
        .map(|fragment| widgets::count_lines(&fragment.content))
        .chain(readme.then_some(readme_lines))
        .map(|count| count.to_string().len())
        .max()
        .unwrap_or(1)
        .max(3);
    let natural_title_width = snippet
        .loaded_fragments
        .iter()
        .map(fragment_label)
        .map(|label| text_width(&label) as usize)
        .chain(readme.then(|| text_width(README_LABEL) as usize))
        .max()
        .unwrap_or(8);
    let columns = fragment_tree_columns(area.width, idx_width, line_width, natural_title_width);

    let order = app.fragment_grab.map_or_else(
        || (0..total).collect(),
        |grab| super::super::app::types::grab_order(total, grab.origin, grab.current),
    );
    for (screen_index, display) in (scroll..scroll.saturating_add(visible).min(rows)).enumerate() {
        // The README is always the last row, and is never grabbed or reordered.
        let is_readme = display == total;
        let target = if is_readme {
            PreviewTarget::Readme
        } else {
            PreviewTarget::Fragment(order[display])
        };
        let fragment = target
            .fragment_index()
            .map(|index| &snippet.loaded_fragments[index]);
        let grabbed = app
            .fragment_grab
            .is_some_and(|grab| !is_readme && display == grab.current);
        let selected = app.fragment_grab.is_none() && target == app.preview_target;
        let last = display == rows.saturating_sub(1);
        let connector = match (last, selected || grabbed) {
            (true, true) => "└>",
            (true, false) => "└─",
            (false, true) => "├>",
            (false, false) => "├─",
        };
        let index_column = match target {
            PreviewTarget::Fragment(_) => format!("{display:>idx_width$}", display = display + 1),
            PreviewTarget::Readme => " ".repeat(idx_width),
        };
        let label = widgets::truncate_end(
            &fragment.map_or_else(|| README_LABEL.to_owned(), fragment_label),
            columns.title_width,
        );
        let label_padding = columns
            .title_width
            .saturating_sub(text_width(&label) as usize);
        let badge = fragment.map_or("md", |fragment| icons::language_badge(&fragment.language));
        let line_count = fragment.map_or(readme_lines, |fragment| {
            widgets::count_lines(&fragment.content)
        });
        let mut spans = vec![
            Span::raw("  "),
            Span::styled(
                connector,
                Style::default()
                    .fg(if grabbed {
                        app.theme.accent_alt
                    } else if selected {
                        app.theme.accent
                    } else {
                        app.theme.rule
                    })
                    .add_modifier(if selected || grabbed {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
            ),
            Span::raw(" "),
            Span::styled(
                index_column,
                Style::default()
                    .fg(if grabbed {
                        app.theme.accent_alt
                    } else if selected {
                        app.theme.accent
                    } else {
                        app.theme.muted
                    })
                    .add_modifier(if selected || grabbed {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
            ),
            Span::raw("  "),
            Span::raw(format!("{label}{}", " ".repeat(label_padding))),
        ];
        if columns.badge {
            spans.push(Span::raw("  "));
            spans.push(Span::styled(
                format!("{badge:<3}"),
                Style::default().fg(app.theme.accent_alt),
            ));
        }
        if columns.lines {
            spans.push(Span::raw("  "));
            spans.push(Span::styled(
                format!("{line_count:>line_width$}"),
                Style::default().fg(app.theme.accent),
            ));
            spans.push(Span::styled(" L", Style::default().fg(app.theme.muted)));
        }
        if columns.note {
            spans.push(if fragment.is_some_and(fragment_has_note) {
                Span::styled(
                    "  +n",
                    Style::default()
                        .fg(app.theme.accent_alt)
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                Span::raw("    ")
            });
        }
        let used = spans_width(&spans);
        if used < area.width {
            spans.push(Span::raw(" ".repeat((area.width - used) as usize)));
        }
        if selected {
            for span in &mut spans {
                let preferred = span.style.fg.unwrap_or(app.theme.selection_fg);
                span.style = span
                    .style
                    .fg(app.theme.legible_on(app.theme.selection_bg, preferred))
                    .bg(app.theme.selection_bg)
                    .add_modifier(Modifier::BOLD);
            }
        }
        let y = area.y.saturating_add(1 + screen_index as u16);
        app.layout.fragment_rows.push((y, target));
        frame.render_widget(
            Paragraph::new(Line::from(spans)),
            Rect {
                y,
                height: 1,
                ..area
            },
        );
    }
}

fn draw_preview_selection(frame: &mut Frame<'_>, app: &App, area: Rect) {
    for screen_row in 0..area.height {
        let logical_row = app.preview_scroll as usize + screen_row as usize;
        for column in 0..area.width {
            if app.preview_selection.contains(logical_row, column) {
                let cell = &mut frame.buffer_mut()[(area.x + column, area.y + screen_row)];
                cell.fg = app.theme.selection_fg;
                cell.bg = app.theme.selection_bg;
            }
        }
    }
}

/// Six-digit `YYMMDD` from an RFC 3339 timestamp, matching the snippet list's
/// date column. Returns `None` when the value is absent or not a date.
fn yymmdd(timestamp: Option<&str>) -> Option<String> {
    let timestamp = timestamp?;
    let bytes = timestamp.as_bytes();
    if bytes.len() < 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    if !bytes[2..4].iter().all(u8::is_ascii_digit)
        || !bytes[5..7].iter().all(u8::is_ascii_digit)
        || !bytes[8..10].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    Some(format!(
        "{}{}{}",
        &timestamp[2..4],
        &timestamp[5..7],
        &timestamp[8..10]
    ))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use uuid::Uuid;

    use super::{
        PreviewTarget, README_LABEL, fragment_label, fragment_line_spans,
        fragment_line_spans_with_keymap, fragment_tree_columns, spans_fit_with_gap, spans_width,
    };
    use crate::domain::{Fingerprint, Fragment, FragmentManifest, Snippet, SnippetManifest};
    use crate::keys::{Keymap, Mode};
    use crate::tui::theme::TuiTheme;

    fn fragment(title: &str, file: &str, note: bool) -> Fragment {
        Fragment {
            manifest: FragmentManifest {
                id: Uuid::new_v4(),
                title: title.to_owned(),
                language: "markdown".to_owned(),
                file: file.to_owned(),
                note: None,
                source_language: None,
                subscription: None,
                extra: toml::Table::new(),
            },
            content: "first\nsecond\n".to_owned(),
            note_content: note.then(|| "note".to_owned()),
            absolute_path: PathBuf::from(file),
        }
    }

    fn snippet() -> Snippet {
        let fragments = vec![
            fragment("output-contract", "fragments/001-output-contract.md", true),
            fragment("severity-rubric", "fragments/002-severity-rubric.md", false),
        ];
        Snippet {
            manifest: SnippetManifest {
                schema_version: 1,
                id: Uuid::new_v4(),
                title: "Code Review".to_owned(),
                tags: Vec::new(),
                pinned: false,
                locked: false,
                created_at: "2026-01-01T00:00:00Z".to_owned(),
                source: None,
                remotes: Vec::new(),
                fragments: fragments
                    .iter()
                    .map(|value| value.manifest.clone())
                    .collect(),
                extra: toml::Table::new(),
            },
            readme: None,
            folder: String::new(),
            package_path: PathBuf::new(),
            modified_at: None,
            fingerprint: Fingerprint("test".to_owned()),
            loaded_fragments: fragments,
        }
    }

    fn text(spans: &[ratatui::text::Span<'_>]) -> String {
        spans.iter().map(|span| span.content.as_ref()).collect()
    }

    #[test]
    fn explicit_titles_are_kept_verbatim_and_filenames_lose_their_index_prefix() {
        assert_eq!(
            fragment_label(&fragment(
                "01-explicit",
                "fragments/999-ignored-title.md",
                false
            )),
            "01-explicit"
        );
        assert_eq!(
            fragment_label(&fragment("  ", "fragments/001-Code Review.md", false)),
            "Code Review"
        );
        assert_eq!(fragment_label(&fragment("", "", false)), "untitled");
    }

    #[test]
    fn a_narrow_fragment_line_drops_hint_then_note_then_metadata() {
        let snippet = snippet();
        let theme = TuiTheme::from(&crate::theme::load("dark-default").unwrap());
        let (full_left, full_hint) =
            fragment_line_spans(theme, PreviewTarget::Fragment(0), &snippet, u16::MAX);
        let full_width = spans_width(&full_left) + 2 + spans_width(&full_hint);
        assert!(!text(&full_left).contains("md"));

        let (without_hint, hint) =
            fragment_line_spans(theme, PreviewTarget::Fragment(0), &snippet, full_width - 1);
        assert!(hint.is_empty());
        assert!(text(&without_hint).contains("+n"));
        assert!(text(&without_hint).contains(" L"));

        let (without_note, _) = fragment_line_spans(
            theme,
            PreviewTarget::Fragment(0),
            &snippet,
            spans_width(&without_hint) - 1,
        );
        assert!(!text(&without_note).contains("+n"));
        assert!(text(&without_note).contains(" L"));

        let (without_lines, _) = fragment_line_spans(
            theme,
            PreviewTarget::Fragment(0),
            &snippet,
            spans_width(&without_note) - 1,
        );
        assert!(!text(&without_lines).contains(" L"));
        assert!(text(&without_lines).contains("output-contract"));
    }

    #[test]
    fn collapsed_fragment_hints_use_effective_preview_bindings() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("keys.toml");
        std::fs::write(
            &path,
            r#"
                [global]
                "preview.previous-item" = "alt-h"
                "preview.next-item" = "alt-l"

                [preview]
                "preview.expand-fragments" = "x"
            "#,
        )
        .unwrap();
        let (keymap, diagnostics) = Keymap::load_from(&path).unwrap();
        assert!(diagnostics.is_empty());
        let (_, hint) = fragment_line_spans_with_keymap(
            TuiTheme::from(&crate::theme::load("dark-default").unwrap()),
            &keymap,
            &[Mode::Preview, Mode::Global],
            PreviewTarget::Fragment(0),
            &snippet(),
            u16::MAX,
        );
        let hint = text(&hint);

        assert!(hint.contains("Alt-h / Alt-l switch"));
        assert!(hint.contains("x expand"));
        assert!(!hint.contains("[ ]"));
        assert!(!hint.contains('='));
    }

    #[test]
    fn a_narrow_fragment_tree_header_drops_its_hint_before_overlap() {
        let header = vec![ratatui::text::Span::raw("- fragments  5")];
        let hint = vec![ratatui::text::Span::raw("- collapse")];
        let needed = spans_width(&header) + 2 + spans_width(&hint);

        assert!(spans_fit_with_gap(&header, &hint, needed));
        assert!(!spans_fit_with_gap(&header, &hint, needed - 1));
    }

    #[test]
    fn narrow_fragment_tree_rows_drop_note_then_lines_then_badge() {
        let idx_width = 1;
        let line_width = 3;
        let full_width = 2 + 2 + 1 + idx_width + 2 + 8 + 4 + (2 + line_width + 2) + (2 + 3);

        let full = fragment_tree_columns(full_width as u16, idx_width, line_width, 20);
        assert!(full.note && full.lines && full.badge);

        let without_note =
            fragment_tree_columns((full_width - 1) as u16, idx_width, line_width, 20);
        assert!(!without_note.note && without_note.lines && without_note.badge);

        let lines_threshold = full_width - 4;
        let without_lines =
            fragment_tree_columns((lines_threshold - 1) as u16, idx_width, line_width, 20);
        assert!(!without_lines.note && !without_lines.lines && without_lines.badge);

        let badge_threshold = lines_threshold - (2 + line_width + 2);
        let without_badge =
            fragment_tree_columns((badge_threshold - 1) as u16, idx_width, line_width, 20);
        assert!(!without_badge.note && !without_badge.lines && !without_badge.badge);
    }

    /// Renders a preview pane into a test backend and returns its rows as
    /// strings, so assertions read the same cells a terminal would show.
    fn preview_rows(snippet: Snippet, width: u16, expanded: bool) -> Vec<String> {
        use crate::tui::preview::draw_preview_of;
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use ratatui::layout::Rect;

        let temporary = tempfile::tempdir().unwrap();
        let library =
            crate::filesystem::library::Library::init(&temporary.path().join("T.sniplib"), None)
                .unwrap();
        let mut app =
            crate::tui::app::App::new(library, &crate::config::AppConfig::default()).unwrap();
        app.gist_badges
            .insert(snippet.id, crate::tui::gist_panel::GistBadge::Synced);
        app.fragments_expanded = expanded;

        let height = 24u16;
        let accent = app.theme.accent;
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| {
                draw_preview_of(
                    frame,
                    &mut app,
                    Rect::new(0, 0, width, height),
                    Some(&snippet),
                    accent,
                );
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect()
    }

    #[test]
    fn preview_header_keeps_flush_right_markers_and_dates_with_wide_glyphs() {
        let mut snippet = snippet();
        snippet.manifest.pinned = true;
        snippet.manifest.locked = true;
        snippet.manifest.title = "代码评审 Code Review 备份".to_owned();
        snippet.folder = "工作/文档".to_owned();
        snippet.manifest.created_at = "2026-01-01T00:00:00Z".to_owned();
        snippet.modified_at = Some("2026-02-03T04:05:06Z".to_owned());
        snippet.fingerprint = Fingerprint("0123456789abcdef".to_owned());

        let rows = preview_rows(snippet, 44, false);
        let title_row = &rows[1];
        let metadata_row = &rows[2];
        assert!(title_row.contains("pinned"), "title row: {title_row:?}");
        assert!(title_row.contains("locked"), "title row: {title_row:?}");
        assert!(
            metadata_row.contains("edited 260203"),
            "metadata row: {metadata_row:?}"
        );
    }

    #[test]
    fn preview_header_keeps_zwj_titles_on_cluster_boundaries() {
        let mut snippet = snippet();
        snippet.manifest.title = "👨\u{200d}💻 my snippet title".to_owned();

        let rows = preview_rows(snippet, 11, false);
        let title_row = &rows[1];
        assert!(
            title_row.contains("👨\u{200d}💻"),
            "title row: {title_row:?}"
        );
        assert!(
            !title_row.contains("👨\u{200d}…"),
            "title row: {title_row:?}"
        );
        assert!(title_row.contains("G✓"), "title row: {title_row:?}");
    }

    #[test]
    fn preview_metadata_keeps_the_fingerprint_when_the_folder_is_wide() {
        let mut snippet = snippet();
        snippet.folder = "工作文档归档目录很长很长很长很长很长很长很长".to_owned();
        snippet.fingerprint = Fingerprint("0123456789abcdef".to_owned());

        let rows = preview_rows(snippet, 44, false);
        let metadata_row = &rows[2];
        assert!(
            metadata_row.contains("01234567"),
            "metadata row: {metadata_row:?}"
        );
    }

    /// The README sorts to the bottom like a gist file, carries no index, and
    /// is not counted in the header.
    #[test]
    fn readme_row_is_last_and_unnumbered() {
        let mut snippet = snippet();
        snippet
            .loaded_fragments
            .push(fragment("third", "fragments/003-third.md", false));
        snippet.readme = Some("prose\n".repeat(38));

        let rows = preview_rows(snippet, 60, true);
        let header = rows
            .iter()
            .find(|row| row.contains("fragments"))
            .expect("the tree header");
        assert!(header.contains(" 3"), "header: {header:?}");
        let tree = rows
            .iter()
            .filter(|row| row.contains('├') || row.contains('└'))
            .collect::<Vec<_>>();
        assert_eq!(tree.len(), 4, "rows: {rows:#?}");
        let last = tree[3];
        assert!(last.contains(README_LABEL), "readme row: {last:?}");
        assert!(last.contains("38 L"), "readme row: {last:?}");
        // The index column is blank: the README is neither numbered nor counted.
        let connector = last.find('└').expect("the readme connector");
        assert!(
            last[connector..].starts_with("└─   "),
            "readme row: {last:?}"
        );
    }

    #[test]
    fn no_readme_row_without_a_readme() {
        let mut snippet = snippet();
        snippet.readme = None;
        snippet
            .loaded_fragments
            .push(fragment("third", "fragments/003-third.md", false));

        let rows = preview_rows(snippet, 60, true);
        let tree = rows
            .iter()
            .filter(|row| row.contains('├') || row.contains('└'))
            .count();
        assert_eq!(tree, 3, "rows: {rows:#?}");
    }

    #[test]
    fn readme_status_line() {
        let mut snippet = snippet();
        snippet.readme = Some("prose\n".repeat(38));
        let theme = TuiTheme::from(&crate::theme::load("dark-default").unwrap());

        let (left, _) = fragment_line_spans(theme, PreviewTarget::Readme, &snippet, u16::MAX);
        assert_eq!(text(&left), "+ README.md  ·  38 L");

        // Narrowing drops the count, then truncates, but never mangles a label
        // that still fits: the width budget is measured from `README.md`, not
        // from the fragment line's separator.
        for width in 11..20 {
            let (left, _) = fragment_line_spans(theme, PreviewTarget::Readme, &snippet, width);
            assert_eq!(text(&left), "+ README.md", "width {width}");
        }
    }

    #[test]
    fn expanded_fragment_rows_keep_their_line_counts_with_wide_labels() {
        let mut snippet = snippet();
        for (index, fragment) in snippet.loaded_fragments.iter_mut().enumerate() {
            fragment.manifest.title = format!("片段标题很长的一个例子 {index}");
            fragment.content = "line\n".repeat(12);
        }

        // A narrow pane forces the label to be truncated to the title column.
        let rows = preview_rows(snippet, 38, true);
        // Every fragment row keeps the flush-right line-count column: a
        // char-counted truncation would double the label's real width and push
        // it off the pane.
        let fragment_rows = rows
            .iter()
            .filter(|row| row.contains("├") || row.contains("└"))
            .collect::<Vec<_>>();
        assert_eq!(fragment_rows.len(), 2, "rows: {rows:#?}");
        for row in fragment_rows {
            assert!(row.contains("12 L"), "fragment row: {row:?}");
        }
    }
}

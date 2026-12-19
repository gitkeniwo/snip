use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph};
use unicode_segmentation::UnicodeSegmentation;
use uuid::Uuid;

use crate::keys::Mode;
use crate::subscribe::{Diff, LineKind};
use crate::tui::command::CommandId;

use super::super::app::App;
use super::super::app::subscribe::{DiffPurpose, ReviewedDiff};
use super::super::help::wrap_words;
use super::super::panel_text::binding_label;
use super::super::selection::cluster_width;
use super::super::theme::TuiTheme;
use super::super::widgets;
use super::location::source_spans;
use super::text::key_style;

const MAX_WIDTH: u16 = 110;
const TAB: &str = "    ";

/// A diff that waits to be applied or closed.
#[derive(Debug)]
pub struct DiffView {
    pub reviewed: ReviewedDiff,
    /// First visible row. Clamped when drawn.
    pub scroll: usize,
    /// Why the diff was refreshed, or why applying it failed.
    pub notice: Option<String>,
    rows: Vec<Row>,
    /// The width that `rows` were wrapped for.
    rows_width: usize,
    visible_rows: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RowKind {
    Hunk,
    Text(LineKind),
}

#[derive(Debug)]
struct Row {
    kind: RowKind,
    text: String,
}

impl DiffView {
    pub fn new(reviewed: ReviewedDiff) -> Self {
        Self {
            reviewed,
            scroll: 0,
            notice: None,
            rows: Vec::new(),
            rows_width: 0,
            visible_rows: 0,
        }
    }

    pub fn snippet_id(&self) -> Uuid {
        self.reviewed.snippet_id()
    }

    pub(crate) fn scroll_by(&mut self, rows: isize) {
        self.scroll = self.scroll.saturating_add_signed(rows);
    }

    pub(crate) fn half_page(&self) -> usize {
        (self.visible_rows / 2).max(1)
    }

    fn lay_out(&mut self, width: usize, height: usize) {
        if self.rows_width != width || self.rows.is_empty() {
            self.rows = rows(&self.reviewed.diff, width);
            self.rows_width = width;
        }
        self.visible_rows = height;
        self.scroll = self.scroll.min(self.rows.len().saturating_sub(height));
    }
}

/// Long lines are wrapped, not cut: what is applied must have been visible.
fn rows(diff: &Diff, width: usize) -> Vec<Row> {
    let mut rows = Vec::new();
    for hunk in &diff.hunks {
        rows.push(Row {
            kind: RowKind::Hunk,
            text: widgets::truncate_end(&hunk.header(), width),
        });
        for line in &hunk.lines {
            let kind = RowKind::Text(line.kind);
            let text = line.display_text().replace('\t', TAB);
            let parts = wrap_cells(&text, width.saturating_sub(2).max(1));
            for (index, part) in parts.into_iter().enumerate() {
                let marker = if index == 0 { line.kind.marker() } else { ' ' };
                rows.push(Row {
                    kind,
                    text: format!("{marker} {part}"),
                });
            }
            if line.no_newline {
                rows.push(Row {
                    kind: RowKind::Hunk,
                    text: widgets::truncate_end("\\ no newline at the end of the file", width),
                });
            }
        }
    }
    rows
}

fn wrap_cells(text: &str, width: usize) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut used = 0;
    for cluster in text.graphemes(true) {
        let cells = usize::from(cluster_width(cluster));
        if used + cells > width && used > 0 {
            parts.push(String::new());
            used = 0;
        }
        if let Some(part) = parts.last_mut() {
            part.push_str(cluster);
        }
        used += cells;
    }
    parts
}

pub(super) fn draw_diff(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    let theme = app.theme;
    // The top and bottom bars stay visible.
    let height = area.height.saturating_sub(2).max(area.height.min(5));
    let popup = widgets::centered_rect(MAX_WIDTH, height, area);
    let footer = footer(app);
    let applying = app.subscribe.run.is_some() || app.subscribe.is_writing();
    let Some(view) = &mut app.subscribe.view else {
        return;
    };
    let (title, place, path, effect) = match &view.reviewed.purpose {
        DiffPurpose::Pull { subscription, .. } => {
            let (place, path) = app.subscriptions.get(&subscription.snippet_id).map_or_else(
                || (subscription.record.url.as_str(), ""),
                |badge| (badge.place.as_str(), badge.path.as_str()),
            );
            (&subscription.title, place, path, "update from")
        }
        DiffPurpose::Attach { target, candidate } => {
            let source = &candidate.source;
            (
                &target.title,
                source.place.as_str(),
                source.path.as_str(),
                "replace with",
            )
        }
    };
    frame.render_widget(Clear, popup);
    widgets::fill_surface(frame, popup, theme);
    let title_width = usize::from(popup.width.saturating_sub(12));
    let block = Block::default()
        .title(Line::from(format!(
            " Diff of {} ",
            widgets::truncate_end(title, title_width)
        )))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(theme.subscribe))
        .title_style(Style::default().fg(theme.subscribe))
        .padding(Padding::horizontal(1));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let width = usize::from(inner.width);

    let diff = &view.reviewed.diff;
    let counts = [
        Span::styled(
            format!("+{}", diff.added),
            Style::default().fg(theme.success),
        ),
        Span::styled(
            format!(" −{}", diff.removed),
            Style::default().fg(theme.error),
        ),
    ];
    let used: usize = counts.iter().map(Span::width).sum();
    let mut summary = counts.to_vec();
    let effect = format!("  {effect} ");
    let room = width.saturating_sub(used + effect.len());
    summary.push(Span::styled(effect, Style::default().fg(theme.muted)));
    summary.extend(source_spans(place, path, room, theme));
    let mut header = vec![Line::from(summary)];
    if applying {
        header.push(Line::styled("applying…", Style::default().fg(theme.accent)));
    } else if let Some(notice) = &view.notice {
        header.extend(
            wrap_words(notice, width)
                .into_iter()
                .take(3)
                .map(|part| Line::styled(part.text, Style::default().fg(theme.warning))),
        );
    }
    let [header_area, body, footer_area] = Layout::vertical([
        Constraint::Length(u16::try_from(header.len()).unwrap_or(1)),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(inner);
    frame.render_widget(Paragraph::new(header), header_area);

    view.lay_out(width, usize::from(body.height));
    let lines: Vec<Line<'_>> = view
        .rows
        .iter()
        .skip(view.scroll)
        .take(usize::from(body.height))
        .map(|row| Line::styled(row.text.as_str(), row_style(row.kind, theme)))
        .collect();
    frame.render_widget(Paragraph::new(lines), body);

    let last = (view.scroll + usize::from(body.height)).min(view.rows.len());
    let position = format!("{last}/{}", view.rows.len());
    // The keys matter more than the position.
    let place_width = if footer.width() + position.len() < width {
        position.len()
    } else {
        0
    };
    let [keys, place] = Layout::horizontal([
        Constraint::Min(0),
        Constraint::Length(u16::try_from(place_width).unwrap_or(0)),
    ])
    .areas(footer_area);
    frame.render_widget(Paragraph::new(footer), keys);
    frame.render_widget(
        Paragraph::new(Line::styled(position, Style::default().fg(theme.muted))),
        place,
    );
}

fn row_style(kind: RowKind, theme: TuiTheme) -> Style {
    match kind {
        RowKind::Hunk => Style::default()
            .fg(theme.accent_alt)
            .add_modifier(Modifier::BOLD),
        RowKind::Text(LineKind::Added) => Style::default().fg(theme.success),
        RowKind::Text(LineKind::Removed) => Style::default().fg(theme.error),
        RowKind::Text(LineKind::Context) => Style::default().fg(theme.muted),
    }
}

fn footer(app: &App) -> Line<'static> {
    let mut spans = Vec::new();
    for (id, label) in [
        (CommandId::SubscribeApplyDiff, "  apply    "),
        (CommandId::UiDismiss, "  close"),
    ] {
        let key = binding_label(&app.keymap, &[(Mode::Subscribe, id)]);
        spans.push(Span::styled(key, key_style(app.theme)));
        spans.push(Span::styled(label, Style::default().fg(app.theme.muted)));
    }
    Line::from(spans)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subscribe::unified;

    #[test]
    fn long_lines_are_wrapped_and_control_characters_are_shown() {
        let diff = unified("a\n", "\u{1b}[31mabcdefgh\r\n\tx\n");
        let shown: Vec<String> = rows(&diff, 10).into_iter().map(|row| row.text).collect();
        assert_eq!(
            shown,
            ["@@ -1,1 +…", "- a", "+ ^[[31mab", "  cdefgh^M", "+     x",]
        );
    }
}

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use time::OffsetDateTime;

use crate::domain::UpdateRule;
use crate::keys::Mode;
use crate::subscribe::SubState;
use crate::tui::command::{self, CommandId, CommandState};
use crate::tui::help::wrap_words;

use super::super::app::App;
use super::super::app::input::subscribe::{rule_summary, rule_text};
use super::super::app::subscribe::RunKind;
use super::super::panel_text::{binding_label, key_value, section_in};
use super::super::selection::text_width;
use super::super::theme::TuiTheme;
use super::super::widgets;
use super::location::source_spans;

/// Where [`key_value`] starts its values.
const KEY_WIDTH: usize = 14;

pub(super) fn overview_text(app: &App, width: usize) -> Text<'static> {
    let section = |label| section_in(label, width, app.theme.subscribe, app.theme);
    let mut lines = verdict_lines(app, width);
    lines.push(Line::raw(""));
    lines.push(section("THIS SNIPPET"));
    lines.extend(snippet_lines(app, width));
    lines.push(Line::raw(""));
    lines.push(section("SYNC ON STARTUP"));
    lines.extend(startup_rule_lines(app, width));
    lines.push(Line::raw(""));
    lines.push(section("LIBRARY"));
    lines.extend(library_lines(app, width));
    lines.push(Line::raw(""));
    lines.push(close_footer(app));
    Text::from(lines)
}

#[derive(Default)]
struct Counts {
    current: usize,
    update: usize,
    edited: usize,
    problem: usize,
    unreachable: usize,
    checked_at: Option<i64>,
}

impl Counts {
    fn of(app: &App) -> Self {
        let mut counts = Self::default();
        for badge in app.subscriptions.values() {
            match badge.state {
                SubState::Current => counts.current += 1,
                SubState::Update => counts.update += 1,
                SubState::Edited => counts.edited += 1,
                SubState::Problem => counts.problem += 1,
            }
            counts.unreachable += usize::from(badge.last_error.is_some());
            counts.checked_at = counts.checked_at.max(badge.checked_at);
        }
        counts
    }

    fn total(&self) -> usize {
        self.current + self.update + self.edited + self.problem
    }
}

fn verdict_lines(app: &App, width: usize) -> Vec<Line<'static>> {
    let theme = app.theme;
    let counts = Counts::of(app);
    let plural = |count: usize, one: &str, many: &str| {
        format!("{count} {}", if count == 1 { one } else { many })
    };
    let (verdict, color) = if counts.total() == 0 {
        ("nothing is subscribed yet".to_owned(), theme.muted)
    } else if counts.problem > 0 {
        let text = plural(
            counts.problem,
            "source has a problem",
            "sources have a problem",
        );
        (text, theme.error)
    } else if counts.update > 0 {
        let text = plural(counts.update, "update available", "updates available");
        (text, theme.accent)
    } else if counts.edited > 0 {
        let text = plural(
            counts.edited,
            "snippet was edited locally",
            "snippets were edited locally",
        );
        (text, theme.warning)
    } else {
        ("everything is up to date".to_owned(), theme.success)
    };
    let mut lines = vec![Line::from(vec![
        Span::styled("● ", Style::default().fg(color)),
        Span::styled(
            widgets::truncate_end(&verdict, width.saturating_sub(2)),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ),
    ])];
    if counts.total() > 0 {
        // Only what differs from all current is worth a number of its own.
        let parts: Vec<String> = [
            (counts.update, "to update"),
            (counts.edited, "edited"),
            (counts.problem, "broken"),
        ]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, label)| format!("{count} {label}"))
        .collect();
        let mut summary = vec![format!("{} subscribed", counts.total())];
        summary.extend((!parts.is_empty()).then(|| parts.join(", ")));
        lines.extend(
            summary
                .iter()
                .flat_map(|text| wrap_words(text, width.saturating_sub(2)))
                .map(|part| {
                    Line::styled(format!("  {}", part.text), Style::default().fg(theme.muted))
                }),
        );
    }
    lines
}

fn snippet_lines(app: &App, width: usize) -> Vec<Line<'static>> {
    let theme = app.theme;
    let muted = Style::default().fg(theme.muted);
    let Some(snippet) = app.selected_snippet() else {
        return vec![Line::styled("  no snippet selected", muted)];
    };
    let mut lines = vec![value_line(
        "title",
        &snippet.title,
        theme.bar_fg,
        width,
        theme,
    )];
    let subscription = snippet
        .subscribed_fragment()
        .map(|(_, record)| record)
        .zip(app.subscriptions.get(&snippet.id));
    let Some((record, badge)) = subscription else {
        let text = match (command::get(CommandId::SubscribeAttach).state)(app) {
            CommandState::Disabled(reason) if !app.subscribe.is_writing() => reason,
            _ => "not subscribed",
        };
        lines.push(value_line("state", text, theme.bar_fg, width, theme));
        return lines;
    };
    let (state, color) = match badge.state {
        SubState::Current => ("current", theme.success),
        SubState::Update => ("update available", theme.accent),
        SubState::Edited => ("edited locally", theme.warning),
        SubState::Problem => ("problem upstream", theme.error),
    };
    let mut line = vec![Span::styled(format!("  {:<12}", "state"), muted)];
    line.extend(super::glyph(badge.state, theme));
    let locked = if snippet.locked { ", locked" } else { "" };
    line.push(Span::styled(
        widgets::truncate_end(
            &format!(" {state}{locked}"),
            width.saturating_sub(KEY_WIDTH + 2),
        ),
        Style::default().fg(color),
    ));
    lines.push(Line::from(line));
    let mut source = vec![Span::styled(format!("  {:<12}", "source"), muted)];
    source.extend(source_spans(
        &badge.place,
        &badge.path,
        width.saturating_sub(KEY_WIDTH),
        theme,
    ));
    lines.push(Line::from(source));
    let mut rule = rule_text(record.rule(), app.subscribe.default_rule);
    if let Some(own) = record.rule() {
        let explained = format!("{rule}  {}", rule_summary(own));
        if usize::from(text_width(&explained)) <= width.saturating_sub(KEY_WIDTH) {
            rule = explained;
        }
    }
    lines.push(key_value("rule", rule, width, theme));
    for (key, text) in [
        ("problem", badge.problem.as_deref()),
        ("last error", badge.last_error.as_deref()),
    ] {
        if let Some(text) = text {
            lines.push(value_line(key, text, theme.error, width, theme));
        }
    }
    if let Some(label) = app.subscribe.request_label() {
        lines.push(key_value("network", label.to_owned(), width, theme));
    }
    lines.push(Line::raw(""));
    lines.extend(action_lines(
        app,
        &[
            (CommandId::SubscribeUpdate, "update"),
            (CommandId::SubscribeCheck, "check"),
            (CommandId::SubscribeDiff, "diff"),
            (CommandId::SubscribeCycleRule, "rule"),
            (CommandId::SubscribeOpenInBrowser, "open"),
            (CommandId::SubscribeCopyUrl, "copy url"),
            (CommandId::SubscribeDetach, "detach"),
        ],
        width,
    ));
    lines
}

fn library_lines(app: &App, width: usize) -> Vec<Line<'static>> {
    let theme = app.theme;
    let counts = Counts::of(app);
    let mut lines = Vec::new();
    if let Some(run) = &app.subscribe.run {
        let verb = match run.kind {
            RunKind::Startup | RunKind::Check | RunKind::CheckOne => "checking",
            RunKind::UpdateAll | RunKind::UpdateOne => "updating",
        };
        let progress = format!("{verb} {}/{}", run.done, run.total);
        lines.push(value_line(
            "progress",
            &progress,
            theme.accent,
            width,
            theme,
        ));
    }
    if counts.total() > 0 {
        let checked = counts.checked_at.map_or_else(
            || "never".to_owned(),
            |at| crate::git::relative_time(at, OffsetDateTime::now_utc().unix_timestamp()),
        );
        lines.push(key_value("last check", checked, width, theme));
    }
    if counts.unreachable > 0 {
        let text = format!("{} could not be checked", counts.unreachable);
        lines.push(value_line("errors", &text, theme.error, width, theme));
    }
    lines.push(Line::raw(""));
    lines.extend(action_lines(
        app,
        &[
            (CommandId::SubscribeCheckAll, "check all"),
            (CommandId::SubscribeUpdateAll, "update all"),
            (CommandId::SubscribeNew, "new from url"),
            (CommandId::SubscribeAttach, "subscribe this snippet"),
        ],
        width,
    ));
    lines
}

/// The configured rule as one choice per line, wrapping what each one does.
fn startup_rule_lines(app: &App, width: usize) -> Vec<Line<'static>> {
    // `  [x] ` and the rule name in a column of its own.
    const INDENT: usize = 14;
    let theme = app.theme;
    let key = binding_label(
        &app.keymap,
        &[(Mode::Subscribe, CommandId::SubscribeCycleStartupRule)],
    );
    let mut lines = vec![Line::from(vec![
        Span::raw("  "),
        Span::styled(key, key_style(theme)),
        Span::styled("  change", Style::default().fg(theme.muted)),
    ])];
    for rule in [UpdateRule::Manual, UpdateRule::Check, UpdateRule::Apply] {
        let chosen = rule == app.subscribe.default_rule;
        let (mark, color) = if chosen {
            ("  [x] ", theme.success)
        } else {
            ("  [ ] ", theme.muted)
        };
        let parts = wrap_words(rule_summary(rule), width.saturating_sub(INDENT));
        for (index, part) in parts.into_iter().enumerate() {
            let mut spans = if index == 0 {
                vec![
                    Span::styled(mark, Style::default().fg(color)),
                    Span::styled(
                        format!("{:<8}", rule.label()),
                        Style::default().fg(theme.bar_fg),
                    ),
                ]
            } else {
                vec![Span::raw(" ".repeat(INDENT))]
            };
            spans.push(Span::styled(part.text, Style::default().fg(theme.muted)));
            lines.push(Line::from(spans));
        }
    }
    lines
}

/// The actions that apply now, in as many columns as fit.
fn action_lines(
    app: &App,
    actions: &[(CommandId, &'static str)],
    width: usize,
) -> Vec<Line<'static>> {
    const INDENT: usize = 2;
    const GAP: usize = 3;
    let theme = app.theme;
    let entries: Vec<(String, &str)> = actions
        .iter()
        .filter(|(id, _)| (command::get(*id).state)(app) == CommandState::Enabled)
        .map(|(id, label)| {
            let key = binding_label(&app.keymap, &[(Mode::Subscribe, *id)]);
            (key, *label)
        })
        .collect();
    let cells =
        |(key, label): &(String, &str)| usize::from(text_width(key) + text_width(label)) + 2;
    let available = width.saturating_sub(INDENT);
    let column_widths = |columns: usize| -> Vec<usize> {
        (0..columns)
            .map(|column| {
                let entries = entries.iter().skip(column).step_by(columns);
                entries.map(cells).max().unwrap_or(0)
            })
            .collect()
    };
    let widths = [3, 2]
        .into_iter()
        .map(column_widths)
        .find(|widths| widths.iter().sum::<usize>() + GAP * (widths.len() - 1) <= available)
        .unwrap_or_else(|| vec![0]);
    entries
        .chunks(widths.len())
        .map(|row| {
            let mut spans = vec![Span::raw(" ".repeat(INDENT))];
            for (index, (entry, column)) in row.iter().zip(&widths).enumerate() {
                let padding = if index + 1 < row.len() {
                    column + GAP - cells(entry)
                } else {
                    0
                };
                spans.push(Span::styled(entry.0.clone(), key_style(theme)));
                spans.push(Span::styled(
                    format!("  {}{}", entry.1, " ".repeat(padding)),
                    Style::default().fg(theme.muted),
                ));
            }
            Line::from(spans)
        })
        .collect()
}

pub(super) fn key_style(theme: TuiTheme) -> Style {
    Style::default()
        .fg(theme.warning)
        .add_modifier(Modifier::BOLD)
}

fn value_line(
    key: &str,
    value: &str,
    color: Color,
    width: usize,
    theme: TuiTheme,
) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("  {key:<12}"), Style::default().fg(theme.muted)),
        Span::styled(
            widgets::truncate_end(value, width.saturating_sub(KEY_WIDTH)),
            Style::default().fg(color),
        ),
    ])
}

fn close_footer(app: &App) -> Line<'static> {
    let keys = binding_label(
        &app.keymap,
        &[
            (Mode::Subscribe, CommandId::UiDismiss),
            (Mode::Global, CommandId::SubscribeTogglePanel),
        ],
    );
    Line::from(vec![
        Span::styled(keys, key_style(app.theme)),
        Span::styled("  close", Style::default().fg(app.theme.muted)),
    ])
    .centered()
}

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use super::selection::text_width;
use super::theme::TuiTheme;
use super::widgets;
use crate::keys::{Keymap, Mode};
use crate::tui::command::CommandId;

pub fn title_line(name: &str, theme: TuiTheme) -> Line<'static> {
    Line::from(Span::styled(
        name.to_owned(),
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
    ))
    .centered()
}

pub fn section(label: &str, width: usize, theme: TuiTheme) -> Line<'static> {
    section_in(label, width, theme.accent_alt, theme)
}

/// A [`section`] whose label takes a panel's own colour.
pub fn section_in(label: &str, width: usize, color: Color, theme: TuiTheme) -> Line<'static> {
    // Two cells, so the label starts in the same column as the indented
    // key/value and checkbox rows beneath it.
    let prefix = "─ ";
    let suffix_width =
        width.saturating_sub(text_width(prefix) as usize + text_width(label) as usize + 1);
    Line::from(vec![
        Span::styled(prefix, Style::default().fg(theme.rule)),
        Span::styled(
            label.to_owned(),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" {}", "─".repeat(suffix_width)),
            Style::default().fg(theme.rule),
        ),
    ])
}

pub fn key_value(key: &str, value: String, width: usize, theme: TuiTheme) -> Line<'static> {
    let key = format!("  {key:<12}");
    let value = widgets::truncate_end(&value, width.saturating_sub(key.len()));
    Line::from(vec![
        Span::styled(key, Style::default().fg(theme.muted)),
        Span::styled(value, Style::default().fg(theme.bar_fg)),
    ])
}

/// Every chord of some commands, or a dash when they have none.
pub(super) fn binding_label(keymap: &Keymap, bindings: &[(Mode, CommandId)]) -> String {
    let mut labels = Vec::new();
    for (mode, command) in bindings {
        for chord in keymap.chords_for(&[*mode], *command) {
            let label = chord.display();
            if !labels.contains(&label) {
                labels.push(label);
            }
        }
    }
    if labels.is_empty() {
        "—".to_owned()
    } else {
        labels.join(" / ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column_of(line: &Line<'_>, needle: &str) -> usize {
        let text = line
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>();
        let byte = text.find(needle).unwrap();
        text_width(&text[..byte]) as usize
    }

    #[test]
    fn section_labels_align_with_the_rows_beneath_them() {
        let theme = TuiTheme::default_for(crate::theme::Appearance::Dark);
        let heading = section("WORKTREE", 54, theme);
        let row = key_value("branch", "main".to_owned(), 54, theme);
        assert_eq!(column_of(&heading, "WORKTREE"), column_of(&row, "branch"));
        assert_eq!(heading.width(), 54);
    }
}

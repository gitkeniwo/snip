use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, List, ListItem, Paragraph, Wrap};

use super::Modal;
use crate::tui::theme::TuiTheme;
use crate::tui::widgets;

pub fn draw_modal(frame: &mut Frame<'_>, area: Rect, modal: &mut Modal, theme: TuiTheme) {
    match modal {
        Modal::Input(_) => {}
        Modal::Url(url) => url.draw(frame, area, theme),
        Modal::Confirm(confirm) => {
            let popup = widgets::centered_rect(62, 8, area);
            frame.render_widget(Clear, popup);
            super::super::widgets::fill_surface(frame, popup, theme);
            let border = if confirm.destructive {
                theme.error
            } else {
                theme.accent
            };
            let mut lines = vec![Line::from(confirm.message.clone()), Line::default()];
            if let Some(error) = &confirm.error {
                lines.push(Line::from(Span::styled(
                    error.clone(),
                    Style::default().fg(theme.error),
                )));
                lines.push(Line::default());
            }
            // Repeated inside the box: on a tall terminal the bottom bar is far
            // enough away that a modal can appear with no visible way out.
            let key = |label: &str, color| {
                Span::styled(
                    label.to_owned(),
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                )
            };
            lines.push(
                Line::from(vec![
                    key("y", border),
                    Span::styled(" / ", Style::default().fg(theme.muted)),
                    key("Enter", border),
                    Span::styled("  confirm", Style::default().fg(theme.muted)),
                    Span::styled("     ", Style::default()),
                    key("n", theme.muted),
                    Span::styled(" / ", Style::default().fg(theme.muted)),
                    key("Esc", theme.muted),
                    Span::styled("  cancel", Style::default().fg(theme.muted)),
                ])
                .centered(),
            );
            frame.render_widget(
                Paragraph::new(lines)
                    .block(
                        Block::default()
                            .title(format!(" {} ", confirm.title))
                            .borders(Borders::ALL)
                            .border_type(BorderType::Rounded)
                            .border_style(Style::default().fg(border)),
                    )
                    .wrap(Wrap { trim: false }),
                popup,
            );
        }
        Modal::Picker(picker) => {
            let popup = widgets::centered_rect(62, 18, area);
            frame.render_widget(Clear, popup);
            super::super::widgets::fill_surface(frame, popup, theme);
            let filtered = picker.filtered();
            let items = filtered
                .iter()
                .map(|item| ListItem::new(item.label.clone()))
                .collect::<Vec<_>>();
            let mut state = ratatui::widgets::ListState::default();
            state.select((!items.is_empty()).then_some(picker.selected));
            frame.render_stateful_widget(
                List::new(items)
                    .block(
                        Block::default()
                            .title(format!(" {} ", picker.title()))
                            .title_bottom(format!(
                                " /{} ",
                                if picker.filter().is_empty() {
                                    "type to filter"
                                } else {
                                    picker.filter()
                                }
                            ))
                            .borders(Borders::ALL)
                            .border_type(BorderType::Rounded)
                            .border_style(Style::default().fg(theme.accent)),
                    )
                    .highlight_symbol("▌ ")
                    .highlight_style(theme.selected()),
                popup,
                &mut state,
            );
            let message = match (&picker.error, picker.busy) {
                (Some(error), _) => Some((error.clone(), theme.error)),
                (None, Some(label)) => Some((label.to_owned(), theme.muted)),
                (None, None) => None,
            };
            if let Some((message, color)) = message {
                let error_area = Rect {
                    x: popup.x.saturating_add(2),
                    y: popup.bottom().saturating_sub(2),
                    width: popup.width.saturating_sub(4),
                    height: 1,
                };
                frame.render_widget(
                    Paragraph::new(message).style(Style::default().fg(color)),
                    error_area,
                );
            }
        }
    }
}

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph};

use super::super::app::App;
use super::super::widgets;
use super::diff_view::draw_diff;
use super::text::overview_text;

pub fn draw_subscribe(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    if app.subscribe.view.is_some() {
        return draw_diff(frame, area, app);
    }
    if app.subscribe.direct {
        return draw_fetching(frame, area, app);
    }
    let popup_width = 68.min(area.width);
    // Two border cells plus the padding on each side.
    let side = if popup_width < 50 { 1 } else { 4 };
    let content_width = usize::from(popup_width.saturating_sub(2 + 2 * side));
    let text = overview_text(app, content_width);
    let content_height = u16::try_from(text.lines.len()).unwrap_or(u16::MAX);
    let popup = widgets::centered_rect(popup_width, content_height.saturating_add(2), area);
    let visible = usize::from(popup.height.saturating_sub(2));
    let hidden = text.lines.len().saturating_sub(visible);
    app.subscribe.scroll = app.subscribe.scroll.min(hidden);

    frame.render_widget(Clear, popup);
    widgets::fill_surface(frame, popup, app.theme);
    let mut block = Block::default()
        .title(
            Line::from(" Subscriptions ")
                .style(
                    Style::default()
                        .fg(app.theme.subscribe)
                        .add_modifier(Modifier::BOLD),
                )
                .centered(),
        )
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(app.theme.subscribe))
        .padding(Padding::horizontal(side));
    if app.subscribe.scroll < hidden {
        block = block.title_bottom(Line::from(" ↓ more ").right_aligned());
    }
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let scroll = u16::try_from(app.subscribe.scroll).unwrap_or(u16::MAX);
    frame.render_widget(Paragraph::new(text).scroll((scroll, 0)), inner);
}

/// Stands in for a diff that was asked for from the list.
fn draw_fetching(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let popup = widgets::centered_rect(32.min(area.width), 3, area);
    frame.render_widget(Clear, popup);
    widgets::fill_surface(frame, popup, app.theme);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(app.theme.subscribe));
    let label = app.subscribe.request_label().unwrap_or_default();
    frame.render_widget(Paragraph::new(label).centered().block(block), popup);
}

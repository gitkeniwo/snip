use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, List, ListItem, ListState};

use super::app::App;
use super::bottom_bar;
use super::gist_panel;
use super::git_panel;
use super::help;
use super::modal;
use super::palette;
use super::preview;
use super::selection::text_width;
use super::snippet_list;
use super::state::Pane;
use super::subscribe_panel;
use super::top_bar;
use super::trash;
use super::widgets;
use crate::subscribe::SubState;

pub fn draw(frame: &mut Frame<'_>, app: &mut App) {
    let area = frame.area();
    if let Some(style) = app.theme.surface_style() {
        frame.render_widget(Block::default().style(style), area);
    }
    let vertical = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .split(area);
    let (sidebar_area, list_area, preview_area) = if app.show_sidebar {
        let panes = Layout::horizontal([
            Constraint::Length(24),
            Constraint::Percentage(30),
            Constraint::Min(0),
        ])
        .split(vertical[1]);
        (panes[0], panes[1], panes[2])
    } else {
        let panes =
            Layout::horizontal([Constraint::Percentage(38), Constraint::Min(0)]).split(vertical[1]);
        (Rect::ZERO, panes[0], panes[1])
    };
    app.layout.top_bar = vertical[0];
    app.layout.bottom_bar = vertical[2];
    app.layout.sidebar = sidebar_area;
    app.layout.list = list_area;
    app.layout.preview = preview_area;
    app.layout.reset_fragment_rows();
    top_bar::draw_top_bar(frame, app, vertical[0]);
    if app.show_sidebar {
        draw_sidebar(frame, app, sidebar_area);
    }
    if app.trash.open {
        // The trash takes over the two right panes rather than covering them,
        // so the sidebar stays usable and the entry can be previewed.
        trash::draw_trash_list(frame, app, list_area);
        let preview = app.trash.preview.clone();
        let accent = app.theme.accent_alt;
        preview::draw_preview_of(frame, app, preview_area, preview.as_deref(), accent);
    } else {
        draw_list(frame, app, list_area);
        preview::draw_preview(frame, app, preview_area);
    }

    bottom_bar::draw_bottom_bar(frame, app, vertical[2]);
    if app.show_help && app.modal.is_none() {
        help::draw_help(frame, area, app);
    }
    if app.git.open && app.modal.is_none() {
        git_panel::draw_git(frame, area, app);
    }
    if app.gist.open && app.modal.is_none() {
        gist_panel::draw_gist(frame, area, app);
    }
    if app.subscribe.open && app.modal.is_none() {
        subscribe_panel::draw_subscribe(frame, area, app);
    }
    palette::draw_palette(frame, area, app);
    if let Some(ref mut modal) = app.modal {
        modal::draw_modal(frame, area, modal, app.theme);
    }
}

fn draw_sidebar(frame: &mut Frame<'_>, app: &mut App, area: Rect) {
    let content_width = area.width.saturating_sub(3) as usize;
    let updates = app
        .subscriptions
        .values()
        .filter(|badge| badge.state == SubState::Update)
        .count();
    let subscribed_marker = if app.subscription_check_running {
        Some(("…".to_owned(), app.theme.muted))
    } else {
        (updates > 0).then(|| (format!("↓{updates}"), app.theme.accent))
    };
    let items = app
        .sidebar
        .rows
        .iter()
        .map(|row| {
            if row.item == super::state::SidebarItem::Header {
                let label = format!("{} ", row.label);
                let remaining = content_width.saturating_sub(label.chars().count());
                return ListItem::new(Line::from(vec![
                    Span::styled(label, Style::default().fg(app.theme.bar_fg)),
                    Span::styled("─".repeat(remaining), Style::default().fg(app.theme.border)),
                ]));
            }

            let (icon, icon_style, label_style) = match &row.item {
                super::state::SidebarItem::All => (
                    "≡ ",
                    Style::default().fg(app.theme.accent),
                    Style::default()
                        .fg(app.theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                super::state::SidebarItem::Uncategorized => (
                    "∅ ",
                    Style::default().fg(app.theme.muted),
                    Style::default().fg(app.theme.muted),
                ),
                super::state::SidebarItem::Published | super::state::SidebarItem::Subscribed => {
                    // Two cells, like every other sidebar icon, so the labels
                    // stay in one column; filled means the filter is on.
                    let on = if row.item == super::state::SidebarItem::Published {
                        app.filter.published
                    } else {
                        app.filter.subscribed
                    };
                    let (marker, marker_style) = if on {
                        ("◉ ", Style::default().fg(app.theme.accent))
                    } else {
                        ("○ ", Style::default().fg(app.theme.muted))
                    };
                    let label_style = if on {
                        Style::default()
                            .fg(app.theme.accent)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default()
                    };
                    (marker, marker_style, label_style)
                }
                super::state::SidebarItem::Trash => (
                    "× ",
                    Style::default().fg(app.theme.muted),
                    Style::default().fg(app.theme.muted),
                ),
                super::state::SidebarItem::Tag(_) => {
                    ("# ", Style::default().fg(app.theme.tag), Style::default())
                }
                super::state::SidebarItem::Folder(_) => {
                    let branch = if row.has_children {
                        if row.expanded { "▾ " } else { "▸ " }
                    } else {
                        "  "
                    };
                    (branch, Style::default(), Style::default())
                }
                super::state::SidebarItem::Header => unreachable!(),
            };

            let indent = if matches!(row.item, super::state::SidebarItem::Folder(_)) {
                "  ".repeat(row.depth)
            } else {
                String::new()
            };

            let count = row.count.to_string();
            let used = text_width(&indent) as usize
                + text_width(icon) as usize
                + text_width(&row.label) as usize
                + count.len();
            // The marker goes before the count, and only when the label, the
            // marker and the count still have a space between each of them.
            let marker = subscribed_marker.as_ref().filter(|(marker, _)| {
                row.item == super::state::SidebarItem::Subscribed
                    && used + usize::from(text_width(marker)) + 2 <= content_width
            });
            let marker_width = marker.map_or(0, |(marker, _)| usize::from(text_width(marker)) + 1);
            let padding = " ".repeat(content_width.saturating_sub(used + marker_width).max(1));

            let mut spans = vec![
                Span::raw(indent),
                Span::styled(icon, icon_style),
                Span::styled(format!("{}{}", row.label, padding), label_style),
            ];
            if let Some((marker, color)) = marker {
                spans.push(Span::styled(
                    format!("{marker} "),
                    Style::default().fg(*color),
                ));
            }
            spans.push(Span::styled(count, Style::default().fg(app.theme.muted)));
            ListItem::new(Line::from(spans))
        })
        .collect::<Vec<_>>();
    let list = List::new(items)
        .block(widgets::pane_block(
            "Library",
            app.focus == Pane::Sidebar,
            app.theme,
        ))
        .highlight_style(if app.focus == Pane::Sidebar {
            app.theme.selected()
        } else {
            app.theme.retained_selection()
        })
        .highlight_symbol(" ");
    frame.render_stateful_widget(list, area, &mut app.sidebar.list_state);
}

fn draw_list(frame: &mut Frame<'_>, app: &mut App, area: Rect) {
    let title = if app.search.query.is_empty() {
        format!("Snippets ({})", app.visible.len())
    } else {
        format!("Results ({})", app.visible.len())
    };
    let block = widgets::pane_block(&title, app.focus == Pane::List, app.theme);
    let inner_area = block.inner(area);
    let highlight_style = if app.focus == Pane::List {
        app.theme.selected()
    } else {
        Style::default()
    };
    if inner_area.is_empty() || app.visible.is_empty() {
        let list = List::new(Vec::<ListItem<'static>>::new())
            .block(block)
            .highlight_style(highlight_style)
            .highlight_symbol(" ");
        frame.render_stateful_widget(list, area, &mut app.list_state);
        return;
    }

    let len = app.visible.len();
    if app.list_state.selected().is_some_and(|s| s >= len) {
        app.list_state.select(Some(len - 1));
    }
    let selected = app.list_state.selected();
    let inner_height = inner_area.height as usize;
    let row_height = app.density.row_height() as usize;
    let viewport_rows = (inner_height / row_height).max(1);

    let mut offset = app.list_state.offset().min(len.saturating_sub(1));
    if let Some(sel) = selected {
        if sel < offset {
            offset = sel;
        } else if (sel - offset + 1) * row_height > inner_height {
            offset = sel + 1 - viewport_rows;
        }
    }
    *app.list_state.offset_mut() = offset;

    let start = offset;
    let end = (offset + viewport_rows + 1).min(len);
    let local_selected = selected
        .and_then(|s| s.checked_sub(start))
        .filter(|&rel| rel < end - start);
    let mut local_state = ListState::default().with_selected(local_selected);

    let content_width = area.width.saturating_sub(3);
    let list = List::new(snippet_list::visible_items(app, content_width, start..end))
        .block(block)
        .highlight_style(highlight_style)
        .highlight_symbol(" ");
    frame.render_stateful_widget(list, area, &mut local_state);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::style::Color;

    #[test]
    fn screen_corner_caps_are_filled_with_their_pills_instead_of_the_bar() {
        let temporary = tempfile::tempdir().unwrap();
        let library =
            crate::filesystem::Library::init(&temporary.path().join("Corner Caps.sniplib"), None)
                .unwrap();
        let mut app = App::new(library, &crate::config::AppConfig::default()).unwrap();
        app.theme.background = Some(Color::Black);
        app.theme.pill_primary = Color::Cyan;
        app.theme.pill_secondary = Color::Blue;
        app.theme.bar_bg = Color::Red;

        let width = 80;
        let height = 12;
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        let buffer = terminal.backend().buffer();

        assert_eq!(buffer[(0, 0)].bg, app.theme.pill_primary);
        assert_ne!(buffer[(0, 0)].bg, app.theme.bar_bg);
        assert_eq!(buffer[(width - 1, height - 1)].bg, app.theme.pill_secondary);
        assert_ne!(buffer[(width - 1, height - 1)].bg, app.theme.bar_bg);
    }

    #[test]
    fn virtualized_draw_list_matches_full_list_render_pixel_for_pixel() {
        use crate::config::TuiDensitySetting;
        use crate::service::{CreateOptions, create_snippet};

        let temporary = tempfile::tempdir().unwrap();
        let library =
            crate::filesystem::Library::init(&temporary.path().join("VirtualList.sniplib"), None)
                .unwrap();
        for idx in 0..25 {
            create_snippet(
                &library,
                &CreateOptions {
                    title: format!("Snippet {idx:02}"),
                    folder: (idx % 3 == 0).then(|| "Code/Rust".to_owned()),
                    tags: if idx % 2 == 0 {
                        vec!["rust".to_owned()]
                    } else {
                        Vec::new()
                    },
                    pinned: idx == 2,
                    locked: idx % 5 == 0,
                    language: "rust".to_owned(),
                    content: format!("let x = {idx};\n"),
                    ..CreateOptions::default()
                },
            )
            .unwrap();
        }

        let mut app = App::new(library, &crate::config::AppConfig::default()).unwrap();

        for density in [TuiDensitySetting::Compact, TuiDensitySetting::Comfortable] {
            app.density = density;
            for focus in [Pane::List, Pane::Sidebar] {
                app.focus = focus;
                for height in [4u16, 5, 7, 10, 15] {
                    for (selected, offset) in [
                        (None, 0),
                        (Some(0), 0),
                        (Some(3), 10),
                        (Some(18), 0),
                        (Some(24), 5),
                        (Some(24), 50),
                    ] {
                        app.list_state.select(selected);
                        *app.list_state.offset_mut() = offset;

                        let mut virt_term = Terminal::new(TestBackend::new(40, height)).unwrap();
                        virt_term
                            .draw(|frame| draw_list(frame, &mut app, frame.area()))
                            .unwrap();
                        let virt_selected = app.list_state.selected();
                        let virt_offset = app.list_state.offset();

                        let mut full_state = ListState::default().with_selected(selected);
                        *full_state.offset_mut() = offset;
                        let mut full_term = Terminal::new(TestBackend::new(40, height)).unwrap();
                        full_term
                            .draw(|frame| {
                                let area = frame.area();
                                let title = format!("Snippets ({})", app.visible.len());
                                let highlight_style = if app.focus == Pane::List {
                                    app.theme.selected()
                                } else {
                                    Style::default()
                                };
                                app.list_state.select(full_state.selected());
                                let list = List::new(snippet_list::items(
                                    &app,
                                    area.width.saturating_sub(3),
                                ))
                                .block(widgets::pane_block(
                                    &title,
                                    app.focus == Pane::List,
                                    app.theme,
                                ))
                                .highlight_style(highlight_style)
                                .highlight_symbol(" ");
                                frame.render_stateful_widget(list, area, &mut full_state);
                            })
                            .unwrap();

                        assert_eq!(
                            virt_term.backend().buffer(),
                            full_term.backend().buffer(),
                            "mismatch for density={density:?} focus={focus:?} height={height} sel={selected:?} off={offset}"
                        );
                        assert_eq!(
                            virt_selected,
                            full_state.selected(),
                            "selected mismatch for density={density:?} height={height} sel={selected:?} off={offset}"
                        );
                        assert_eq!(
                            virt_offset,
                            full_state.offset(),
                            "offset mismatch for density={density:?} height={height} sel={selected:?} off={offset}"
                        );
                    }
                }
            }
        }

        // Out-of-bounds selection is clamped before retained-line rendering.
        app.focus = Pane::Sidebar;
        app.density = TuiDensitySetting::Compact;
        app.list_state.select(Some(99));
        *app.list_state.offset_mut() = 50;
        let mut oob_term = Terminal::new(TestBackend::new(40, 4)).unwrap();
        oob_term
            .draw(|frame| draw_list(frame, &mut app, frame.area()))
            .unwrap();
        assert_eq!(app.list_state.selected(), Some(24));
        assert_eq!(app.list_state.offset(), 24);
    }
}

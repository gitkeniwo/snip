use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph};
use unicode_segmentation::UnicodeSegmentation;

use super::{ModalAction, TextInput};
use crate::subscribe::{Target, parse};
use crate::tui::help::wrap_words;
use crate::tui::selection::text_width;
use crate::tui::subscribe_panel::source_spans;
use crate::tui::theme::TuiTheme;
use crate::tui::widgets;

const WIDTH: u16 = 72;

/// A prompt for a link. It says what the link was recognised as while it is
/// being typed.
#[derive(Clone, Debug)]
pub struct UrlModal {
    pub title: String,
    pub input: TextInput,
    pub action: ModalAction,
    pub recognized: Recognized,
    pub error: Option<String>,
    pub hint: Option<String>,
    /// Set while the link is being fetched.
    pub busy: Option<&'static str>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Recognized {
    Nothing,
    Source {
        place: String,
        path: String,
        /// How the link will be changed.
        notices: Vec<String>,
    },
    Unusable(String),
}

impl Recognized {
    fn of(url: &str) -> Self {
        if url.trim().is_empty() {
            return Self::Nothing;
        }
        match parse(url) {
            Ok(parsed) => {
                let (place, path) = match parsed.target {
                    Target::File(source) => (source.place, source.path),
                    Target::Gist(page) => (page.place, String::new()),
                };
                Self::Source {
                    place,
                    path,
                    notices: parsed
                        .notices
                        .iter()
                        .map(|notice| notice.message())
                        .collect(),
                }
            }
            Err(error) => Self::Unusable(error.message),
        }
    }
}

impl UrlModal {
    pub fn new(title: impl Into<String>, action: ModalAction) -> Self {
        Self {
            title: title.into(),
            input: TextInput::default(),
            action,
            recognized: Recognized::Nothing,
            error: None,
            hint: None,
            busy: None,
        }
    }

    /// Call after the text was edited.
    pub fn changed(&mut self) {
        self.recognized = Recognized::of(&self.input.value);
        self.error = None;
        self.hint = None;
        self.busy = None;
    }

    pub(super) fn draw(&self, frame: &mut Frame<'_>, area: Rect, theme: TuiTheme) {
        let width = WIDTH.min(area.width);
        // Two border cells and two cells of padding.
        let inner_width = usize::from(width.saturating_sub(4));
        let (input, cursor) = visible_part(&self.input, inner_width);
        let mut lines = vec![Line::raw(input), Line::raw("")];
        lines.extend(self.messages(inner_width, theme));

        let height = u16::try_from(lines.len()).unwrap_or(u16::MAX);
        let popup = widgets::centered_rect(width, height.saturating_add(2), area);
        frame.render_widget(Clear, popup);
        widgets::fill_surface(frame, popup, theme);
        let block = Block::default()
            .title(format!(
                " {} ",
                widgets::truncate_end(&self.title, inner_width)
            ))
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(match self.action {
                ModalAction::SubscribeUrl { .. } => theme.subscribe,
                _ => theme.accent,
            }))
            .padding(Padding::horizontal(1));
        let inner = block.inner(popup);
        frame.render_widget(block, popup);
        frame.render_widget(Paragraph::new(lines), inner);
        if !inner.is_empty() {
            let column = u16::try_from(cursor).unwrap_or(u16::MAX);
            let x = inner.x.saturating_add(column).min(inner.right() - 1);
            frame.set_cursor_position((x, inner.y));
        }
    }

    fn messages(&self, width: usize, theme: TuiTheme) -> Vec<Line<'static>> {
        let muted = Style::default().fg(theme.muted);
        let mut messages: Vec<(&str, Style)> = Vec::new();
        let mut found = None;
        if let Some(error) = &self.error {
            messages.push((error, Style::default().fg(theme.error)));
            messages.extend(self.hint.as_deref().map(|hint| (hint, muted)));
        } else {
            match &self.recognized {
                Recognized::Nothing => messages.push((
                    "Paste the link to a text file: a GitHub page, a gist, or any https:// URL.",
                    muted,
                )),
                Recognized::Source {
                    place,
                    path,
                    notices,
                } => {
                    found = Some(Line::from(source_spans(place, path, width, theme)));
                    let changed = Style::default().fg(theme.warning);
                    messages.extend(notices.iter().map(|notice| (notice.as_str(), changed)));
                }
                // Expected while typing, so not shown as an error yet.
                Recognized::Unusable(message) => messages.push((message, muted)),
            }
            messages.extend(self.busy.map(|label| (label, muted)));
        }
        let wrapped = messages.into_iter().flat_map(|(text, style)| {
            wrap_words(text, width)
                .into_iter()
                .map(move |line| Line::styled(line.text, style))
        });
        found.into_iter().chain(wrapped).collect()
    }
}

/// The part of the text around the cursor that fits, and the cursor's column.
fn visible_part(input: &TextInput, width: usize) -> (String, usize) {
    let split = input
        .value
        .char_indices()
        .nth(input.cursor)
        .map_or(input.value.len(), |(index, _)| index);
    let (before, after) = input.value.split_at(split);
    let mut start = split;
    let mut column = 0;
    for cluster in before.graphemes(true).rev() {
        let cells = usize::from(text_width(cluster));
        // One cell is left for the cursor behind the text.
        if column + cells >= width {
            break;
        }
        column += cells;
        start -= cluster.len();
    }
    let mut used = column;
    let mut end = split;
    for cluster in after.graphemes(true) {
        used += usize::from(text_width(cluster));
        if used > width {
            break;
        }
        end += cluster.len();
    }
    (input.value[start..end].to_owned(), column)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_link_scrolls_with_the_cursor() {
        let mut input = TextInput::new("https://example.com/a/long/path.md");
        assert_eq!(visible_part(&input, 10), ("g/path.md".to_owned(), 9));
        input.cursor = 0;
        assert_eq!(visible_part(&input, 10), ("https://ex".to_owned(), 0));
        assert_eq!(visible_part(&input, 80).0, input.value);
    }
}

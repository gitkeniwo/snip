use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use syntect::easy::HighlightLines;
use syntect::highlighting::{FontStyle, Theme};
use syntect::parsing::SyntaxSet;
use syntect::util::LinesWithEndings;
use unicode_segmentation::UnicodeSegmentation;

use crate::domain::Fragment;
use crate::error::{Result, SnipError};
use crate::render::find_syntax;

use super::selection::{cluster_width, text_width};
use super::theme::TuiTheme;

const PREVIEW_TAB_WIDTH: u16 = 4;

pub struct Highlighter {
    syntaxes: &'static SyntaxSet,
    theme: Theme,
}

impl Highlighter {
    pub fn new(theme: &crate::theme::Theme) -> Result<Self> {
        let syntaxes = crate::render::shared_syntax_set();
        let theme = crate::theme::syntax::resolve(theme)?;
        Ok(Self { syntaxes, theme })
    }

    pub fn set_theme(&mut self, theme: &crate::theme::Theme) -> Result<()> {
        self.theme = crate::theme::syntax::resolve(theme)?;
        Ok(())
    }

    /// Tabs are expanded after highlighting, so syntect always parses the
    /// original bytes. No bundled syntax is known to need that — a Makefile
    /// recipe highlights identically either way — but the order costs nothing
    /// and keeps a tab-sensitive syntax from silently breaking later.
    pub fn fragment(&self, fragment: &Fragment) -> Result<Text<'static>> {
        let syntax = find_syntax(self.syntaxes, &fragment.language, &fragment.file);
        let mut highlighter = HighlightLines::new(syntax, &self.theme);
        let mut lines = Vec::new();
        for source in LinesWithEndings::from(&fragment.content) {
            let ranges = highlighter
                .highlight_line(source, self.syntaxes)
                .map_err(|error| {
                    SnipError::validation(format!("cannot highlight {}: {error}", fragment.title))
                })?;
            let spans = ranges
                .into_iter()
                .map(|(style, value)| {
                    let mut modifiers = Modifier::empty();
                    if style.font_style.contains(FontStyle::BOLD) {
                        modifiers |= Modifier::BOLD;
                    }
                    if style.font_style.contains(FontStyle::ITALIC) {
                        modifiers |= Modifier::ITALIC;
                    }
                    if style.font_style.contains(FontStyle::UNDERLINE) {
                        modifiers |= Modifier::UNDERLINED;
                    }
                    Span::styled(
                        value.trim_end_matches(['\r', '\n']).to_owned(),
                        Style::default()
                            .fg(Color::Rgb(
                                style.foreground.r,
                                style.foreground.g,
                                style.foreground.b,
                            ))
                            .add_modifier(modifiers),
                    )
                })
                .collect::<Vec<_>>();
            let mut line = Line::from(spans);
            expand_preview_tabs(&mut line);
            lines.push(line);
        }
        if lines.is_empty() {
            lines.push(Line::default());
        }
        Ok(Text::from(lines))
    }

    pub fn markdown(&self, source: &str, theme: TuiTheme) -> Text<'static> {
        markdown(source, theme)
    }
}

pub fn markdown(markdown: &str, theme: TuiTheme) -> Text<'static> {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_FOOTNOTES;
    let mut lines = vec![Line::default()];
    let mut style = Style::default();
    for event in Parser::new_ext(markdown, options) {
        match event {
            Event::Start(Tag::Strong) => style = style.add_modifier(Modifier::BOLD),
            Event::End(TagEnd::Strong) => style = style.remove_modifier(Modifier::BOLD),
            Event::Start(Tag::Emphasis) => style = style.add_modifier(Modifier::ITALIC),
            Event::End(TagEnd::Emphasis) => style = style.remove_modifier(Modifier::ITALIC),
            Event::Start(Tag::Heading { .. }) => {
                style = style.fg(theme.accent).add_modifier(Modifier::BOLD)
            }
            Event::End(TagEnd::Heading(_)) => {
                style = Style::default();
                lines.push(Line::default());
            }
            Event::Start(Tag::Item) => {
                push_span(&mut lines, "• ", Style::default().fg(theme.muted))
            }
            Event::Text(value) => push_span(&mut lines, value.as_ref(), style),
            Event::Code(value) => push_span(
                &mut lines,
                value.as_ref(),
                Style::default().fg(theme.warning),
            ),
            Event::SoftBreak | Event::HardBreak => lines.push(Line::default()),
            Event::End(TagEnd::Paragraph | TagEnd::Item) => lines.push(Line::default()),
            Event::Rule => {
                push_span(
                    &mut lines,
                    "────────────────",
                    Style::default().fg(theme.muted),
                );
                lines.push(Line::default());
            }
            _ => {}
        }
    }
    while lines.len() > 1 && lines.last().is_some_and(|line| line.spans.is_empty()) {
        lines.pop();
    }
    for line in &mut lines {
        expand_preview_tabs(line);
    }
    Text::from(lines)
}

fn expand_preview_tabs(line: &mut Line<'static>) {
    if !line.spans.iter().any(|span| span.content.contains('\t')) {
        return;
    }
    let mut column = 0_u16;
    for span in &mut line.spans {
        if span.content.contains('\t') {
            let mut expanded = String::with_capacity(span.content.len());
            for cluster in span.content.graphemes(true) {
                if cluster == "\t" {
                    let padding = PREVIEW_TAB_WIDTH - (column % PREVIEW_TAB_WIDTH);
                    expanded.extend(std::iter::repeat_n(' ', usize::from(padding)));
                    column = column.saturating_add(padding);
                } else {
                    expanded.push_str(cluster);
                    column = column.saturating_add(cluster_width(cluster));
                }
            }
            span.content = expanded.into();
        } else {
            column = column.saturating_add(text_width(&span.content));
        }
    }
}

fn push_span(lines: &mut Vec<Line<'static>>, value: &str, style: Style) {
    let mut parts = value.split('\n').peekable();
    while let Some(part) = parts.next() {
        if !part.is_empty() {
            lines
                .last_mut()
                .expect("markdown always has a line")
                .spans
                .push(Span::styled(part.to_owned(), style));
        }
        if parts.peek().is_some() {
            lines.push(Line::default());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{Fragment, FragmentManifest};
    use std::path::PathBuf;
    use uuid::Uuid;

    fn fragment(language: &str, file: &str, content: &str) -> Fragment {
        Fragment {
            manifest: FragmentManifest {
                id: Uuid::new_v4(),
                title: "Test".to_owned(),
                language: language.to_owned(),
                file: file.to_owned(),
                note: None,
                source_language: None,
                subscription: None,
                extra: toml::Table::new(),
            },
            content: content.to_owned(),
            note_content: None,
            absolute_path: PathBuf::from(file),
        }
    }

    fn line_text(line: &Line<'_>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    #[test]
    fn markdown_maps_emphasis_and_rust_gets_non_default_styles() {
        let source = crate::theme::load("dark-default").unwrap();
        let theme = TuiTheme::from(&source);
        let markdown = markdown("# Heading\n\n**bold** and `code`", theme);
        assert!(
            markdown
                .lines
                .iter()
                .flat_map(|line| &line.spans)
                .any(|span| span.style != Style::default())
        );

        let fragment = fragment(
            "rust",
            "fragments/main.rs",
            "fn main() { let answer = 42; }\n",
        );
        let highlighted = Highlighter::new(&source)
            .unwrap()
            .fragment(&fragment)
            .unwrap();
        assert!(
            highlighted
                .lines
                .iter()
                .flat_map(|line| &line.spans)
                .any(|span| span.style != Style::default())
        );
    }

    #[test]
    fn tabs_expand_to_four_cell_stops() {
        for (input, expected) in [
            ("\tfoo", "    foo"),
            ("a\tb", "a   b"),
            ("abcd\te", "abcd    e"),
            ("中\tx", "中  x"),
        ] {
            let mut line = Line::raw(input.to_owned());
            expand_preview_tabs(&mut line);
            assert_eq!(line_text(&line), expected, "{input:?}");
        }
    }

    #[test]
    fn tab_stops_carry_across_span_boundaries() {
        let red = Style::default().fg(Color::Red);
        let blue = Style::default().fg(Color::Blue);
        let mut line = Line::from(vec![Span::styled("a", red), Span::styled("\tb", blue)]);

        expand_preview_tabs(&mut line);

        assert_eq!(line_text(&line), "a   b");
        assert_eq!(line.spans[0].style, red);
        assert_eq!(line.spans[1].style, blue);
    }

    #[test]
    fn makefile_recipe_expands_its_leading_tab_and_stays_highlighted() {
        let source = crate::theme::load("dark-default").unwrap();
        let highlighted = Highlighter::new(&source)
            .unwrap()
            .fragment(&fragment("makefile", "Makefile", "all:\n\t@echo ok\n"))
            .unwrap();
        let recipe = &highlighted.lines[1];

        assert_eq!(line_text(recipe), "    @echo ok");
        assert!(
            recipe
                .spans
                .iter()
                .any(|span| span.style != Style::default())
        );
    }

    #[test]
    fn lines_without_tabs_remain_unchanged_after_expand_fast_path() {
        let mut line = Line::from(vec![
            Span::styled("let ", Style::default().fg(Color::Blue)),
            Span::raw("msg = \"hello 中文\";"),
        ]);
        let original = line.clone();
        expand_preview_tabs(&mut line);
        assert_eq!(line, original);
    }
}

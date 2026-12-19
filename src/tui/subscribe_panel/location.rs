//! Where a subscription comes from, as two parts: the place in the
//! subscription colour and the path in the muted one.

use ratatui::style::Style;
use ratatui::text::Span;
use unicode_segmentation::UnicodeSegmentation;

use super::super::selection::text_width;
use super::super::theme::TuiTheme;
use super::super::widgets;

const GAP: usize = 2;

/// The two parts in at most `width` cells. The path loses its leading folders
/// first, so that the file name survives.
pub(crate) fn source_spans(
    place: &str,
    path: &str,
    width: usize,
    theme: TuiTheme,
) -> Vec<Span<'static>> {
    let place_style = Style::default().fg(theme.subscribe);
    if path.is_empty() {
        return vec![Span::styled(
            widgets::truncate_end(place, width),
            place_style,
        )];
    }
    // The place gives way only when not even the file name would fit beside it.
    let file = cells(path.rsplit('/').next().unwrap_or(path)) + 2;
    let place_room = width
        .saturating_sub(GAP + file.min(cells(path)))
        .max(width / 3);
    let place = widgets::truncate_end(place, place_room);
    let path = shorten_path(path, width.saturating_sub(cells(&place) + GAP));
    vec![
        Span::styled(place, place_style),
        Span::raw(" ".repeat(GAP)),
        Span::styled(path, Style::default().fg(theme.muted)),
    ]
}

/// The cells both parts take when nothing is shortened.
pub(crate) fn source_width(place: &str, path: &str) -> usize {
    cells(&crate::subscribe::joined_source(place, path))
}

fn cells(text: &str) -> usize {
    usize::from(text_width(text))
}

/// `skills/pinax/SKILL.md`, `…/pinax/SKILL.md`, `…/SKILL.md`, `…L.md`.
fn shorten_path(path: &str, width: usize) -> String {
    if cells(path) <= width {
        return path.to_owned();
    }
    if let Some(tail) = path
        .match_indices('/')
        .map(|(index, _)| format!("…{}", &path[index..]))
        .find(|tail| cells(tail) <= width)
    {
        return tail;
    }
    if width == 0 {
        return String::new();
    }
    let mut used = 1;
    let mut start = path.len();
    for cluster in path.graphemes(true).rev() {
        used += cells(cluster);
        if used > width {
            break;
        }
        start -= cluster.len();
    }
    format!("…{}", &path[start..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_narrow_path_keeps_its_file_name() {
        let path = "skills/pinax/SKILL.md";
        for (width, expected) in [
            (21, "skills/pinax/SKILL.md"),
            (20, "…/pinax/SKILL.md"),
            (15, "…/SKILL.md"),
            (8, "…KILL.md"),
            (1, "…"),
            (0, ""),
        ] {
            assert_eq!(shorten_path(path, width), expected, "{width}");
        }
    }

    #[test]
    fn the_place_gives_way_only_to_keep_the_file_name() {
        let theme = TuiTheme::default_for(crate::theme::Appearance::Dark);
        let text = |width| {
            source_spans("owner/repository", "skills/pinax/SKILL.md", width, theme)
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>()
        };
        assert_eq!(text(80), "owner/repository  skills/pinax/SKILL.md");
        assert_eq!(text(30), "owner/repository  …/SKILL.md");
        assert!(text(20).ends_with("…/SKILL.md"), "{}", text(20));
        assert!(cells(&text(20)) <= 20);
    }
}

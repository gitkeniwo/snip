use ratatui::text::Text;
use uuid::Uuid;

use crate::domain::Snippet;
use crate::error::Result;

use super::super::highlight::Highlighter;
use super::super::theme::TuiTheme;
use super::layout::{WrappedPreview, compose_preview, wrap_preview};
use super::{PreviewTarget, has_readme};

/// The preview pane's content, in exactly one of its three shapes. Parallel
/// fields would let a fragment body carry a README tail; this enum cannot.
#[derive(Clone, Debug, Default)]
pub enum PreviewDocument {
    Fragment {
        note: Option<Text<'static>>,
        body: Text<'static>,
    },
    Readme(Text<'static>),
    #[default]
    Empty,
}

const MAX_ENTRIES: usize = 32;

struct CacheKey {
    snippet_id: Uuid,
    fingerprint: String,
    target: PreviewTarget,
    content_width: u16,
    show_line_numbers: bool,
}

struct CacheEntry {
    key: CacheKey,
    preview: WrappedPreview,
}

#[derive(Default)]
pub struct PreviewCache {
    entries: Vec<CacheEntry>,
}

impl PreviewCache {
    pub fn invalidate(&mut self) {
        self.entries.clear();
    }

    /// Theme changes rely on callers explicitly invalidating this cache.
    pub fn get(
        &mut self,
        snippet: &Snippet,
        target: PreviewTarget,
        content_width: u16,
        show_line_numbers: bool,
        highlighter: &Highlighter,
        theme: TuiTheme,
    ) -> Result<(&WrappedPreview, bool)> {
        if let Some(pos) = self.entries.iter().rposition(|entry| {
            entry.key.target == target
                && entry.key.content_width == content_width
                && entry.key.show_line_numbers == show_line_numbers
                && entry.key.snippet_id == snippet.id
                && entry.key.fingerprint == snippet.fingerprint.0
        }) {
            let last = self.entries.len() - 1;
            if pos != last {
                let entry = self.entries.remove(pos);
                self.entries.push(entry);
            }
            return Ok((&self.entries[last].preview, false));
        }
        let document = build(snippet, target, highlighter, theme)?;
        let lines = compose_preview(document, show_line_numbers, theme, content_width);
        let preview = wrap_preview(lines, content_width, show_line_numbers);
        if self.entries.len() >= MAX_ENTRIES {
            self.entries.remove(0);
        }
        self.entries.push(CacheEntry {
            key: CacheKey {
                snippet_id: snippet.id,
                fingerprint: snippet.fingerprint.0.clone(),
                target,
                content_width,
                show_line_numbers,
            },
            preview,
        });
        Ok((
            &self
                .entries
                .last()
                .expect("preview was just cached")
                .preview,
            true,
        ))
    }
}

fn build(
    snippet: &Snippet,
    target: PreviewTarget,
    highlighter: &Highlighter,
    theme: TuiTheme,
) -> Result<PreviewDocument> {
    let Some(fragment_index) = target.fragment_index() else {
        // Gated on `has_readme`, the same predicate the tree row and the
        // switching order use, so an empty README is absent everywhere.
        return Ok(if has_readme(snippet) {
            PreviewDocument::Readme(
                highlighter.markdown(snippet.readme.as_deref().unwrap_or_default(), theme),
            )
        } else {
            PreviewDocument::Empty
        });
    };
    let Some(fragment) = snippet.loaded_fragments.get(fragment_index) else {
        return Ok(PreviewDocument::Empty);
    };
    // A fragment preview never reads the README: snippet-level prose has its own
    // target and must not trail the fragment body.
    Ok(PreviewDocument::Fragment {
        note: fragment
            .note_content
            .as_deref()
            .map(|note| highlighter.markdown(note, theme)),
        body: highlighter.fragment(fragment)?,
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use uuid::Uuid;

    use super::*;
    use crate::domain::{Fingerprint, Fragment, FragmentManifest, SnippetManifest};

    fn snippet(readme: Option<&str>) -> Snippet {
        let manifest = FragmentManifest {
            id: Uuid::new_v4(),
            title: "body".to_owned(),
            language: "markdown".to_owned(),
            file: "fragments/001-body.md".to_owned(),
            note: None,
            source_language: None,
            subscription: None,
            extra: toml::Table::new(),
        };
        let fragment = Fragment {
            manifest: manifest.clone(),
            content: "fragment body\n".to_owned(),
            note_content: Some("a note".to_owned()),
            absolute_path: PathBuf::from("fragments/001-body.md"),
        };
        Snippet {
            manifest: SnippetManifest {
                schema_version: 1,
                id: Uuid::new_v4(),
                title: "Snippet".to_owned(),
                tags: Vec::new(),
                pinned: false,
                locked: false,
                created_at: "2026-01-01T00:00:00Z".to_owned(),
                source: None,
                remotes: Vec::new(),
                fragments: vec![manifest],
                extra: toml::Table::new(),
            },
            readme: readme.map(str::to_owned),
            folder: String::new(),
            package_path: PathBuf::new(),
            modified_at: None,
            fingerprint: Fingerprint("test".to_owned()),
            loaded_fragments: vec![fragment],
        }
    }

    fn highlighter() -> (Highlighter, TuiTheme) {
        let source = crate::theme::load("dark-default").unwrap();
        (Highlighter::new(&source).unwrap(), TuiTheme::from(&source))
    }

    fn plain(text: &Text<'static>) -> String {
        text.lines
            .iter()
            .flat_map(|line| line.spans.iter().map(|span| span.content.as_ref()))
            .collect()
    }

    fn assert_no_tabs(text: &Text<'static>) {
        assert!(
            text.lines
                .iter()
                .flat_map(|line| &line.spans)
                .all(|span| !span.content.contains('\t'))
        );
    }

    #[test]
    fn fragment_document_omits_readme() {
        let (highlighter, theme) = highlighter();
        let snippet = snippet(Some("snippet level prose\n"));
        let document = build(&snippet, PreviewTarget::Fragment(0), &highlighter, theme).unwrap();

        let PreviewDocument::Fragment { note, body } = document else {
            panic!("a fragment target must build a fragment document");
        };
        assert!(!plain(&body).contains("snippet level prose"));
        assert!(!plain(&note.unwrap()).contains("snippet level prose"));
    }

    #[test]
    fn readme_target_builds_a_readme_document() {
        let (highlighter, theme) = highlighter();
        let document = build(
            &snippet(Some("snippet level prose\n")),
            PreviewTarget::Readme,
            &highlighter,
            theme,
        )
        .unwrap();

        let PreviewDocument::Readme(text) = document else {
            panic!("a readme target must build a readme document");
        };
        assert!(plain(&text).contains("snippet level prose"));
    }

    /// An empty README is no README, on the same predicate the tree row and the
    /// switching order use.
    #[test]
    fn a_missing_or_empty_readme_builds_an_empty_document() {
        let (highlighter, theme) = highlighter();
        for readme in [None, Some("")] {
            let document =
                build(&snippet(readme), PreviewTarget::Readme, &highlighter, theme).unwrap();
            assert!(matches!(document, PreviewDocument::Empty), "{readme:?}");
        }
    }

    #[test]
    fn built_fragment_and_markdown_documents_expand_tabs() {
        let (highlighter, theme) = highlighter();
        let mut snippet = snippet(Some("```\n\treadme\n```\n"));
        snippet.loaded_fragments[0].content = "\tfragment\n".to_owned();
        snippet.loaded_fragments[0].note_content = Some("```\n\tnote\n```\n".to_owned());

        let fragment = build(&snippet, PreviewTarget::Fragment(0), &highlighter, theme).unwrap();
        let PreviewDocument::Fragment { note, body } = fragment else {
            panic!("a fragment target must build a fragment document");
        };
        assert_no_tabs(&body);
        assert_no_tabs(note.as_ref().expect("fixture has a note"));
        assert!(plain(&body).contains("    fragment"));
        assert!(plain(note.as_ref().unwrap()).contains("    note"));

        let readme = build(&snippet, PreviewTarget::Readme, &highlighter, theme).unwrap();
        let PreviewDocument::Readme(readme) = readme else {
            panic!("a README target must build a README document");
        };
        assert_no_tabs(&readme);
        assert!(plain(&readme).contains("    readme"));
    }

    #[test]
    fn cjk_before_a_tab_wraps_at_the_expanded_display_column() {
        let (highlighter, theme) = highlighter();
        let mut snippet = snippet(None);
        snippet.loaded_fragments[0].content = "中\tx\n".to_owned();
        snippet.loaded_fragments[0].note_content = None;
        let document = build(&snippet, PreviewTarget::Fragment(0), &highlighter, theme).unwrap();
        let wrapped = wrap_preview(compose_preview(document, false, theme, 4), 4, false);
        let lines = wrapped
            .text
            .lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>();

        assert_eq!(lines, ["中  ", "x"]);
    }

    #[test]
    fn cache_retains_distinct_targets_and_evicts_lru_beyond_capacity() {
        let (highlighter, theme) = highlighter();
        let snippet = snippet(Some("snippet level prose\n"));
        let mut cache = PreviewCache::default();

        let (frag_preview, rebuilt) = cache
            .get(
                &snippet,
                PreviewTarget::Fragment(0),
                40,
                false,
                &highlighter,
                theme,
            )
            .unwrap();
        assert!(rebuilt);
        assert!(plain(&frag_preview.text).contains("fragment body"));

        let (readme_preview, rebuilt) = cache
            .get(
                &snippet,
                PreviewTarget::Readme,
                40,
                false,
                &highlighter,
                theme,
            )
            .unwrap();
        assert!(rebuilt);
        assert!(plain(&readme_preview.text).contains("snippet level prose"));

        // Switching back to Fragment(0) is now an LRU hit and still returns the fragment, not Readme.
        let (frag_again, rebuilt) = cache
            .get(
                &snippet,
                PreviewTarget::Fragment(0),
                40,
                false,
                &highlighter,
                theme,
            )
            .unwrap();
        assert!(!rebuilt);
        assert!(plain(&frag_again.text).contains("fragment body"));

        // Touch Fragment(0) so Readme becomes LRU, then fill 31 additional distinct widths
        // (total 33 distinct keys) so Readme is evicted while Fragment(0) survives.
        for width in 41..(41 + MAX_ENTRIES as u16 - 1) {
            let (_, rebuilt) = cache
                .get(
                    &snippet,
                    PreviewTarget::Fragment(0),
                    width,
                    false,
                    &highlighter,
                    theme,
                )
                .unwrap();
            assert!(rebuilt, "width {width} should populate cache");
        }
        assert_eq!(cache.entries.len(), MAX_ENTRIES);

        // Fragment(0) at width 40 was promoted to MRU before the 31 insertions, wait:
        // After Fragment(0) width 40, Readme width 40, Fragment(0) width 40 -> LRU is Readme!
        // Inserting 30 more widths leaves Fragment(0) width 40 at index 1 and Readme evicted!
        // With 31 insertions (41..72), total 33 misses -> both Readme and Fragment(0) w=40 evicted;
        // let's check both eviction at MAX_ENTRIES and MRU survival explicitly!
        let mut lru = PreviewCache::default();
        assert!(
            lru.get(
                &snippet,
                PreviewTarget::Readme,
                40,
                false,
                &highlighter,
                theme
            )
            .unwrap()
            .1
        );
        assert!(
            lru.get(
                &snippet,
                PreviewTarget::Fragment(0),
                40,
                false,
                &highlighter,
                theme
            )
            .unwrap()
            .1
        );
        // Promote Readme to MRU.
        assert!(
            !lru.get(
                &snippet,
                PreviewTarget::Readme,
                40,
                false,
                &highlighter,
                theme
            )
            .unwrap()
            .1
        );
        // Add 30 more distinct entries -> total 32, Fragment(0) is at front (LRU).
        for width in 41..(41 + MAX_ENTRIES as u16 - 2) {
            assert!(
                lru.get(
                    &snippet,
                    PreviewTarget::Fragment(0),
                    width,
                    false,
                    &highlighter,
                    theme
                )
                .unwrap()
                .1
            );
        }
        // Adding one more entry evicts Fragment(0) width 40 while keeping Readme width 40!
        assert!(
            lru.get(
                &snippet,
                PreviewTarget::Fragment(0),
                200,
                false,
                &highlighter,
                theme
            )
            .unwrap()
            .1
        );
        assert!(
            !lru.get(
                &snippet,
                PreviewTarget::Readme,
                40,
                false,
                &highlighter,
                theme
            )
            .unwrap()
            .1
        );
        assert!(
            lru.get(
                &snippet,
                PreviewTarget::Fragment(0),
                40,
                false,
                &highlighter,
                theme
            )
            .unwrap()
            .1
        );
    }
}

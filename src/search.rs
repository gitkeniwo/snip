use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::{Arc, OnceLock};

use regex::{Regex, RegexBuilder};
use uuid::Uuid;

use crate::cache::TrigramIndex;
use crate::domain::{
    BriefHit, BriefSearch, CatalogSnapshot, FolderFilter, Fragment, MatchedFragment, SearchField,
    SearchResult, Snippet, timestamp_seconds,
};
use crate::error::{Result, SnipError};

pub trait SearchIndex {
    fn search(&self, query: &SearchQuery<'_>) -> Vec<SearchResult>;
}

#[derive(Clone, Debug)]
struct SubstringMatcher {
    needle_lower: String,
    is_ascii: bool,
    first_lower: u8,
    first_upper: u8,
    has_newline: bool,
}

impl SubstringMatcher {
    fn new(pattern: &str) -> Self {
        let needle_lower = pattern.to_lowercase();
        let is_ascii = needle_lower.is_ascii();
        let bytes = needle_lower.as_bytes();
        let (first_lower, first_upper) = if is_ascii && !bytes.is_empty() {
            (bytes[0], bytes[0].to_ascii_uppercase())
        } else {
            (0, 0)
        };
        let has_newline = bytes.contains(&b'\n');
        Self {
            needle_lower,
            is_ascii,
            first_lower,
            first_upper,
            has_newline,
        }
    }

    fn is_match(&self, haystack: &str) -> bool {
        if self.needle_lower.is_empty() {
            return true;
        }
        if self.is_ascii && haystack.is_ascii() {
            find_ascii_ci(
                self.needle_lower.as_bytes(),
                self.first_lower,
                self.first_upper,
                haystack.as_bytes(),
            )
            .is_some()
        } else if !self.is_ascii && haystack.is_ascii() {
            // Every ASCII byte lowercases to an ASCII byte, so an ASCII
            // haystack can never contain a non-ASCII lowercased needle.
            false
        } else {
            haystack.to_lowercase().contains(self.needle_lower.as_str())
        }
    }

    fn is_exact(&self, haystack: &str) -> bool {
        if self.needle_lower.is_empty() {
            return haystack.is_empty();
        }
        if self.is_ascii && haystack.is_ascii() {
            haystack.eq_ignore_ascii_case(&self.needle_lower)
        } else if !self.is_ascii && haystack.is_ascii() {
            false
        } else {
            haystack.to_lowercase() == self.needle_lower
        }
    }

    fn visit_ascii_matching_lines<'a>(
        &self,
        mut text: &'a str,
        max_line_exclusive: Option<usize>,
        mut on_match: impl FnMut(usize, &'a str) -> ControlFlow<()>,
    ) {
        debug_assert!(self.is_ascii && text.is_ascii());
        if self.has_newline || max_line_exclusive.is_some_and(|max| max <= 1) {
            return;
        }
        if let Some(max) = max_line_exclusive
            && max <= 64
            && let Some(nl) = memchr::memchr_iter(b'\n', text.as_bytes()).nth(max - 2)
        {
            text = &text[..=nl];
        }
        if self.needle_lower.is_empty() {
            for (index, line) in text.lines().enumerate() {
                let line_number = index + 1;
                if max_line_exclusive.is_some_and(|max| line_number >= max) {
                    break;
                }
                if on_match(line_number, line).is_break() {
                    break;
                }
            }
            return;
        }

        let needle = self.needle_lower.as_bytes();
        let bytes = text.as_bytes();
        if needle.len() > bytes.len() {
            return;
        }

        let tail = &needle[1..];
        let search_end = bytes.len() - needle.len() + 1;
        let mut scan_pos = 0usize;
        // Invariant: `line_pos` is 0 or immediately after a `b'\n'`,
        // `line_pos <= scan_pos`, and `line_number` is the 1-based line at `line_pos`.
        let mut line_pos = 0usize;
        let mut line_number = 1usize;

        while scan_pos < search_end {
            let found = if self.first_lower == self.first_upper {
                memchr::memchr(self.first_lower, &bytes[scan_pos..search_end])
            } else {
                memchr::memchr2(
                    self.first_lower,
                    self.first_upper,
                    &bytes[scan_pos..search_end],
                )
            };
            let Some(offset) = found else {
                break;
            };
            let hit = scan_pos + offset;
            if !bytes[hit + 1..hit + needle.len()].eq_ignore_ascii_case(tail) {
                scan_pos = hit + 1;
                continue;
            }

            let line_start = memchr::memrchr(b'\n', &bytes[line_pos..hit])
                .map_or(line_pos, |rel| line_pos + rel + 1);
            if line_start > line_pos {
                line_number += memchr::memchr_iter(b'\n', &bytes[line_pos..line_start]).count();
            }
            if max_line_exclusive.is_some_and(|max| line_number >= max) {
                break;
            }

            let (line_end, next_line_start, has_nl) = match memchr::memchr(b'\n', &bytes[hit..]) {
                Some(rel_nl) => {
                    let nl = hit + rel_nl;
                    let end = if nl > line_start && bytes[nl - 1] == b'\r' {
                        nl - 1
                    } else {
                        nl
                    };
                    (end, nl + 1, true)
                }
                None => (bytes.len(), bytes.len(), false),
            };

            // Only emit when the entire match lies inside `str::lines()`'s line
            // bounds; a needle ending in `\r` can straddle `\r\n` without
            // actually matching the stripped line.
            if hit + needle.len() <= line_end {
                let line = &text[line_start..line_end];
                if on_match(line_number, line).is_break() {
                    break;
                }
            }

            if !has_nl {
                break;
            }
            scan_pos = next_line_start;
            line_pos = next_line_start;
            line_number += 1;
        }
    }
}

#[inline]
fn find_ascii_ci(
    needle: &[u8],
    first_lower: u8,
    first_upper: u8,
    haystack: &[u8],
) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    if needle.len() > haystack.len() {
        return None;
    }
    let tail = &needle[1..];
    let search_end = haystack.len() - needle.len() + 1;
    let mut pos = 0;
    if first_lower == first_upper {
        while let Some(offset) = memchr::memchr(first_lower, &haystack[pos..search_end]) {
            let start = pos + offset;
            if haystack[start + 1..start + needle.len()].eq_ignore_ascii_case(tail) {
                return Some(start);
            }
            pos = start + 1;
        }
    } else {
        while let Some(offset) =
            memchr::memchr2(first_lower, first_upper, &haystack[pos..search_end])
        {
            let start = pos + offset;
            if haystack[start + 1..start + needle.len()].eq_ignore_ascii_case(tail) {
                return Some(start);
            }
            pos = start + 1;
        }
    }
    None
}

/// How a pattern is compared against text. Both forms are case-insensitive, which
/// is what people expect when searching their own notes; a regex can opt out
/// inline with `(?-i)` rather than needing another flag.
#[derive(Clone, Debug)]
enum Matcher {
    Substring(SubstringMatcher),
    Regex(Box<Regex>),
}

impl Matcher {
    fn new(pattern: &str, regex: bool) -> Result<Self> {
        if !regex {
            return Ok(Self::Substring(SubstringMatcher::new(pattern)));
        }
        RegexBuilder::new(pattern)
            .case_insensitive(true)
            .build()
            .map(|regex| Self::Regex(Box::new(regex)))
            .map_err(|error| SnipError::usage(format!("invalid regular expression: {error}")))
    }

    fn is_match(&self, haystack: &str) -> bool {
        match self {
            Self::Substring(sub) => sub.is_match(haystack),
            Self::Regex(regex) => regex.is_match(haystack),
        }
    }

    /// Whether the pattern covers the whole value, which is what earns a title
    /// the top score.
    fn is_exact(&self, haystack: &str) -> bool {
        match self {
            Self::Substring(sub) => sub.is_exact(haystack),
            Self::Regex(regex) => regex
                .find(haystack)
                .is_some_and(|found| found.start() == 0 && found.end() == haystack.len()),
        }
    }

    fn visit_matching_lines<'a>(
        &self,
        text: &'a str,
        on_match: impl FnMut(usize, &'a str) -> ControlFlow<()>,
    ) {
        self.visit_matching_lines_until(text, None, on_match);
    }

    fn visit_matching_lines_until<'a>(
        &self,
        text: &'a str,
        max_line_exclusive: Option<usize>,
        mut on_match: impl FnMut(usize, &'a str) -> ControlFlow<()>,
    ) {
        if max_line_exclusive.is_some_and(|max| max <= 1) {
            return;
        }
        match self {
            Self::Substring(sub) if sub.is_ascii && text.is_ascii() => {
                sub.visit_ascii_matching_lines(text, max_line_exclusive, on_match);
            }
            Self::Substring(sub) => {
                if sub.has_newline || (!sub.is_ascii && text.is_ascii()) {
                    return;
                }
                for (index, line) in text.lines().enumerate() {
                    let line_number = index + 1;
                    if max_line_exclusive.is_some_and(|max| line_number >= max) {
                        break;
                    }
                    if sub.is_match(line) && on_match(line_number, line).is_break() {
                        break;
                    }
                }
            }
            // Regex without `multi_line` evaluates `^`/`$` per line, so avoid a
            // whole-blob prefilter that could skip valid per-line anchor hits.
            Self::Regex(_) => {
                for (index, line) in text.lines().enumerate() {
                    let line_number = index + 1;
                    if max_line_exclusive.is_some_and(|max| line_number >= max) {
                        break;
                    }
                    if self.is_match(line) && on_match(line_number, line).is_break() {
                        break;
                    }
                }
            }
        }
    }
}

/// A complete search request. Built once and shared by `snip search` and the TUI
/// so both surfaces match, score, and filter identically.
#[derive(Clone, Debug)]
pub struct SearchQuery<'a> {
    matcher: Matcher,
    folder: Option<FolderFilter<'a>>,
    tag: Option<&'a str>,
    fields: Vec<SearchField>,
    context_lines: usize,
    limit: Option<usize>,
}

impl<'a> SearchQuery<'a> {
    /// Fails only when `regex` is set and the pattern does not compile.
    pub fn new(pattern: &str, regex: bool) -> Result<Self> {
        Ok(Self {
            matcher: Matcher::new(pattern, regex)?,
            folder: None,
            tag: None,
            fields: Vec::new(),
            context_lines: 0,
            limit: None,
        })
    }

    pub fn folder(mut self, folder: Option<FolderFilter<'a>>) -> Self {
        self.folder = folder;
        self
    }

    pub fn tag(mut self, tag: Option<&'a str>) -> Self {
        self.tag = tag;
        self
    }

    /// An empty selection searches everything.
    pub fn fields(mut self, fields: &[SearchField]) -> Self {
        self.fields = fields.to_vec();
        self
    }

    pub fn context_lines(mut self, lines: usize) -> Self {
        self.context_lines = lines;
        self
    }

    pub fn limit(mut self, limit: Option<usize>) -> Self {
        self.limit = limit;
        self
    }

    fn wants(&self, field: SearchField) -> bool {
        self.fields.is_empty() || self.fields.contains(&field)
    }

    pub(crate) fn ascii_trigram_needle(&self) -> Option<&[u8]> {
        let Matcher::Substring(sub) = &self.matcher else {
            return None;
        };
        if !sub.is_ascii {
            return None;
        }
        let bytes = sub.needle_lower.as_bytes();
        if bytes.len() < 3 || bytes.iter().any(|&byte| byte == b'\n' || byte == b'\r') {
            return None;
        }
        Some(bytes)
    }

    pub(crate) fn matches_filters(&self, folder: &str, tags: &[String]) -> bool {
        if self.folder.is_some_and(|filter| !filter.matches(folder)) {
            return false;
        }
        if self.tag.is_some_and(|tag| {
            !tags
                .iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(tag))
        }) {
            return false;
        }
        true
    }
}

/// Evaluates `query` in brief shape against `library`, using the selective-blob
/// trigram index cache when eligible and falling back to a full scan otherwise.
pub fn search_brief(
    library: &crate::Library,
    query: &SearchQuery<'_>,
    limit: Option<usize>,
) -> Result<BriefSearch> {
    if let Some(brief) = crate::cache::search_brief_cached(library, query, limit)? {
        return Ok(brief);
    }
    let catalog = Arc::new(library.scan()?);
    Ok(MemoryIndex::new(catalog).search_brief(query, limit))
}

struct PendingBriefHit<'a> {
    snippet: &'a Snippet,
    catalog_pos: usize,
    best_score: u32,
    best_line: Option<usize>,
    best_excerpt: Cow<'a, str>,
    fields_mask: [bool; 5],
    matched_fragments: Vec<MatchedFragment>,
}

fn evaluate_brief_hit<'a>(
    catalog_pos: usize,
    snippet: &'a Snippet,
    query: &SearchQuery<'_>,
) -> Option<PendingBriefHit<'a>> {
    let want_title = query.wants(SearchField::Title);
    let want_tag = query.wants(SearchField::Tag);
    let want_readme = query.wants(SearchField::Readme);
    let want_note = query.wants(SearchField::Note);
    let want_content = query.wants(SearchField::Content);

    let mut fields_mask = [false; 5];
    let mut best_score = 0u32;
    let mut best_line: Option<usize> = None;
    let mut best_excerpt: Option<Cow<'_, str>> = None;
    let mut matched_fragments = Vec::new();

    if want_title && query.matcher.is_match(&snippet.title) {
        fields_mask[0] = true;
        best_score = if query.matcher.is_exact(&snippet.title) {
            100
        } else {
            80
        };
        best_excerpt = Some(Cow::Borrowed(snippet.title.as_str()));
    }

    if want_tag
        && let Some(tag) = snippet
            .tags
            .iter()
            .find(|candidate| query.matcher.is_match(candidate))
    {
        fields_mask[1] = true;
        if best_score < 65 {
            best_score = 65;
            best_line = None;
            best_excerpt = Some(Cow::Owned(format!("tag: {tag}")));
        }
    }

    if want_readme && let Some(readme) = &snippet.readme {
        let mut first_hit: Option<(usize, &str)> = None;
        query
            .matcher
            .visit_matching_lines(readme, |line_number, line| {
                first_hit = Some((line_number, line.trim()));
                ControlFlow::Break(())
            });
        if let Some((line_number, excerpt)) = first_hit {
            fields_mask[2] = true;
            if best_score < 50 {
                best_score = 50;
                best_line = Some(line_number);
                best_excerpt = Some(Cow::Borrowed(excerpt));
            }
        }
    }

    if want_note || want_content {
        for (frag_idx, fragment) in snippet.loaded_fragments.iter().enumerate() {
            let mut content_lines = Vec::new();
            if want_content {
                query
                    .matcher
                    .visit_matching_lines(&fragment.content, |line_number, line| {
                        if content_lines.is_empty() {
                            fields_mask[4] = true;
                            if best_score < 40
                                || (best_score == 40
                                    && best_line.is_none_or(|best| line_number < best))
                            {
                                best_score = 40;
                                best_line = Some(line_number);
                                best_excerpt = Some(Cow::Borrowed(line.trim()));
                            }
                        }
                        content_lines.push(line_number);
                        if content_lines.len() >= LINES_PER_FRAGMENT {
                            ControlFlow::Break(())
                        } else {
                            ControlFlow::Continue(())
                        }
                    });
            }

            let mut note_matched = false;
            if want_note && let Some(note) = &fragment.note_content {
                query
                    .matcher
                    .visit_matching_lines(note, |line_number, line| {
                        note_matched = true;
                        fields_mask[3] = true;
                        if best_score < 45
                            || (best_score == 45 && best_line.is_none_or(|best| line_number < best))
                        {
                            best_score = 45;
                            best_line = Some(line_number);
                            best_excerpt = Some(Cow::Borrowed(line.trim()));
                        }
                        ControlFlow::Break(())
                    });
            }

            if !content_lines.is_empty() || note_matched {
                matched_fragments.push(MatchedFragment {
                    index: frag_idx + 1,
                    lines: content_lines,
                });
            }
        }
    }

    let best_excerpt = best_excerpt?;
    Some(PendingBriefHit {
        snippet,
        catalog_pos,
        best_score,
        best_line,
        best_excerpt,
        fields_mask,
        matched_fragments,
    })
}

fn finalize_brief_search(
    mut pending: Vec<PendingBriefHit<'_>>,
    limit: Option<usize>,
    citation_for: impl Fn(Uuid) -> String,
) -> BriefSearch {
    const FIELD_ORDER: [SearchField; 5] = [
        SearchField::Title,
        SearchField::Tag,
        SearchField::Readme,
        SearchField::Note,
        SearchField::Content,
    ];

    let total = pending.len();
    pending.sort_by(|left, right| {
        right
            .best_score
            .cmp(&left.best_score)
            .then_with(|| crate::sort::cmp_ignore_case(&left.snippet.title, &right.snippet.title))
            .then_with(|| left.best_line.cmp(&right.best_line))
            .then_with(|| left.catalog_pos.cmp(&right.catalog_pos))
    });
    if let Some(limit) = limit {
        pending.truncate(limit);
    }

    let results = pending
        .into_iter()
        .map(|hit| {
            let snippet = hit.snippet;
            let mut fields = Vec::with_capacity(5);
            for (index, &matched) in hit.fields_mask.iter().enumerate() {
                if matched {
                    fields.push(FIELD_ORDER[index]);
                }
            }
            let excerpt = if hit.best_excerpt.len() <= EXCERPT_CHARS
                && hit.best_excerpt.as_ref() == snippet.title
            {
                None
            } else {
                let truncated = hit
                    .best_excerpt
                    .chars()
                    .take(EXCERPT_CHARS)
                    .collect::<String>();
                (truncated != snippet.title).then_some(truncated)
            };
            BriefHit {
                id: snippet.id,
                citation: citation_for(snippet.id),
                title: snippet.title.clone(),
                folder: snippet.folder.clone(),
                tags: snippet.tags.clone(),
                languages: snippet.languages(),
                fragments: snippet.loaded_fragments.len(),
                bytes: snippet.content_bytes(),
                fingerprint: snippet.fingerprint.short().to_owned(),
                modified_at: timestamp_seconds(snippet.modified_at.as_deref()),
                fields,
                matched_fragments: hit.matched_fragments,
                excerpt,
            }
        })
        .collect();

    BriefSearch { total, results }
}

pub(crate) fn search_brief_candidates(
    candidates: &[(usize, Snippet)],
    sorted_ids: &[u128],
    query: &SearchQuery<'_>,
    limit: Option<usize>,
) -> BriefSearch {
    let mut pending = Vec::new();
    for (catalog_pos, snippet) in candidates {
        if matches_query_filters(snippet, query)
            && let Some(hit) = evaluate_brief_hit(*catalog_pos, snippet, query)
        {
            pending.push(hit);
        }
    }
    finalize_brief_search(pending, limit, |id| {
        crate::domain::citation_prefix_from_sorted_ids(sorted_ids, id)
    })
}

#[derive(Clone, Debug)]
pub struct MemoryIndex {
    catalog: Arc<CatalogSnapshot>,
    trigrams: OnceLock<Arc<TrigramIndex>>,
}

impl MemoryIndex {
    pub fn new(catalog: Arc<CatalogSnapshot>) -> Self {
        let trigrams = OnceLock::new();
        if let Some(cached) = catalog.trigrams()
            && cached.matches_snippets(&catalog.snippets)
        {
            let _ = trigrams.set(Arc::clone(cached));
        }
        Self { catalog, trigrams }
    }

    pub fn catalog(&self) -> &CatalogSnapshot {
        &self.catalog
    }

    #[cfg(all(test, feature = "tui"))]
    pub(crate) fn catalog_arc(&self) -> &Arc<CatalogSnapshot> {
        &self.catalog
    }

    fn trigrams(&self) -> &TrigramIndex {
        self.trigrams
            .get_or_init(|| Arc::new(TrigramIndex::build(&self.catalog.snippets)))
    }

    fn candidate_indices(&self, query: &SearchQuery<'_>) -> Option<Vec<usize>> {
        let Matcher::Substring(sub) = &query.matcher else {
            return None;
        };
        if !sub.is_ascii {
            return Some(self.trigrams().non_ascii_indices());
        }
        self.trigrams().candidates(sub.needle_lower.as_bytes())
    }

    fn visit_candidates<'a>(
        &'a self,
        query: &SearchQuery<'_>,
        mut visit: impl FnMut(usize, &'a Snippet),
    ) {
        if let Some(indices) = self.candidate_indices(query) {
            for idx in indices {
                if let Some(snippet) = self.catalog.snippets.get(idx)
                    && matches_query_filters(snippet, query)
                {
                    visit(idx, snippet);
                }
            }
        } else {
            for (idx, snippet) in self.catalog.snippets.iter().enumerate() {
                if matches_query_filters(snippet, query) {
                    visit(idx, snippet);
                }
            }
        }
    }

    /// Directly evaluates matching snippets in brief shape without allocating or
    /// sorting per-line `SearchResult` rows. Applies `limit` after recording
    /// `total`, matching `brief(self.search(&query), self.catalog(), limit)`
    /// when `query` has no row limit.
    pub fn search_brief(&self, query: &SearchQuery<'_>, limit: Option<usize>) -> BriefSearch {
        let mut pending = Vec::new();
        self.visit_candidates(query, |catalog_pos, snippet| {
            if let Some(hit) = evaluate_brief_hit(catalog_pos, snippet, query) {
                pending.push(hit);
            }
        });
        finalize_brief_search(pending, limit, |id| self.catalog.citation_prefix(id))
    }

    /// Evaluates allowed snippets and returns the single highest-scoring
    /// `(snippet_id, excerpt, score)` per matching snippet, sorted by
    /// `(score desc, title asc)`. Stops at the highest-scoring matching field
    /// for each snippet.
    pub fn search_best_per_snippet<F>(
        &self,
        query: &SearchQuery<'_>,
        allow: F,
    ) -> Vec<(Uuid, String, u32)>
    where
        F: Fn(&Snippet) -> bool,
    {
        struct BestMatch<'a> {
            snippet: &'a Snippet,
            catalog_pos: usize,
            best_line: Option<usize>,
            excerpt: Cow<'a, str>,
            score: u32,
        }

        let want_title = query.wants(SearchField::Title);
        let want_tag = query.wants(SearchField::Tag);
        let want_readme = query.wants(SearchField::Readme);
        let want_note = query.wants(SearchField::Note);
        let want_content = query.wants(SearchField::Content);

        let mut matches: Vec<BestMatch<'_>> = Vec::new();
        self.visit_candidates(query, |catalog_pos, snippet| {
            if !allow(snippet) {
                return;
            }

            if want_title && query.matcher.is_match(&snippet.title) {
                let score = if query.matcher.is_exact(&snippet.title) {
                    100
                } else {
                    80
                };
                matches.push(BestMatch {
                    snippet,
                    catalog_pos,
                    best_line: None,
                    excerpt: Cow::Borrowed(snippet.title.as_str()),
                    score,
                });
                return;
            }

            if want_tag
                && let Some(tag) = snippet
                    .tags
                    .iter()
                    .find(|candidate| query.matcher.is_match(candidate))
            {
                matches.push(BestMatch {
                    snippet,
                    catalog_pos,
                    best_line: None,
                    excerpt: Cow::Owned(format!("tag: {tag}")),
                    score: 65,
                });
                return;
            }

            if want_readme && let Some(readme) = &snippet.readme {
                let mut first_hit: Option<(usize, &str)> = None;
                query
                    .matcher
                    .visit_matching_lines(readme, |line_number, line| {
                        first_hit = Some((line_number, line.trim()));
                        ControlFlow::Break(())
                    });
                if let Some((line_number, excerpt)) = first_hit {
                    matches.push(BestMatch {
                        snippet,
                        catalog_pos,
                        best_line: Some(line_number),
                        excerpt: Cow::Borrowed(excerpt),
                        score: 50,
                    });
                    return;
                }
            }

            if want_note
                && let Some((line_number, excerpt)) = best_fragment_line_match(
                    &snippet.loaded_fragments,
                    &query.matcher,
                    |fragment| fragment.note_content.as_deref(),
                )
            {
                matches.push(BestMatch {
                    snippet,
                    catalog_pos,
                    best_line: Some(line_number),
                    excerpt: Cow::Borrowed(excerpt),
                    score: 45,
                });
                return;
            }

            if want_content
                && let Some((line_number, excerpt)) = best_fragment_line_match(
                    &snippet.loaded_fragments,
                    &query.matcher,
                    |fragment| Some(fragment.content.as_str()),
                )
            {
                matches.push(BestMatch {
                    snippet,
                    catalog_pos,
                    best_line: Some(line_number),
                    excerpt: Cow::Borrowed(excerpt),
                    score: 40,
                });
            }
        });

        matches.sort_by(|left, right| {
            right
                .score
                .cmp(&left.score)
                .then_with(|| {
                    crate::sort::cmp_ignore_case(&left.snippet.title, &right.snippet.title)
                })
                .then_with(|| left.best_line.cmp(&right.best_line))
                .then_with(|| left.catalog_pos.cmp(&right.catalog_pos))
        });

        matches
            .into_iter()
            .map(|item| (item.snippet.id, item.excerpt.into_owned(), item.score))
            .collect()
    }
}

fn best_fragment_line_match<'a>(
    fragments: &'a [Fragment],
    matcher: &Matcher,
    select_text: impl Fn(&'a Fragment) -> Option<&'a str>,
) -> Option<(usize, &'a str)> {
    let mut best: Option<(usize, &'a str)> = None;
    for fragment in fragments {
        let Some(text) = select_text(fragment) else {
            continue;
        };
        let max_line = best.map(|(line, _)| line);
        matcher.visit_matching_lines_until(text, max_line, |line_number, line| {
            best = Some((line_number, line.trim()));
            ControlFlow::Break(())
        });
        if best.is_some_and(|(line, _)| line == 1) {
            break;
        }
    }
    best
}

fn matches_query_filters(snippet: &Snippet, query: &SearchQuery<'_>) -> bool {
    query.matches_filters(&snippet.folder, &snippet.tags)
}

impl SearchIndex for MemoryIndex {
    fn search(&self, query: &SearchQuery<'_>) -> Vec<SearchResult> {
        let mut results = Vec::new();
        self.visit_candidates(query, |_, snippet| {
            if query.wants(SearchField::Title) && query.matcher.is_match(&snippet.title) {
                results.push(base_result(
                    snippet,
                    SearchField::Title,
                    None,
                    None,
                    snippet.title.clone(),
                    if query.matcher.is_exact(&snippet.title) {
                        100
                    } else {
                        80
                    },
                ));
            }
            if query.wants(SearchField::Tag)
                && let Some(tag) = snippet
                    .tags
                    .iter()
                    .find(|candidate| query.matcher.is_match(candidate))
            {
                results.push(base_result(
                    snippet,
                    SearchField::Tag,
                    None,
                    None,
                    format!("tag: {tag}"),
                    65,
                ));
            }
            if query.wants(SearchField::Readme)
                && let Some(readme) = &snippet.readme
            {
                push_line_matches(
                    &mut results,
                    snippet,
                    SearchField::Readme,
                    None,
                    readme,
                    query,
                    50,
                );
            }
            for fragment in &snippet.loaded_fragments {
                let source = Some((fragment.id, fragment.title.as_str()));
                if query.wants(SearchField::Content) {
                    push_line_matches(
                        &mut results,
                        snippet,
                        SearchField::Content,
                        source,
                        &fragment.content,
                        query,
                        40,
                    );
                }
                if query.wants(SearchField::Note)
                    && let Some(note) = &fragment.note_content
                {
                    push_line_matches(
                        &mut results,
                        snippet,
                        SearchField::Note,
                        source,
                        note,
                        query,
                        45,
                    );
                }
            }
        });
        results.sort_by(|left, right| {
            right
                .score
                .cmp(&left.score)
                .then_with(|| crate::sort::cmp_ignore_case(&left.title, &right.title))
                .then_with(|| left.line.cmp(&right.line))
        });
        if let Some(limit) = query.limit {
            results.truncate(limit);
        }
        results
    }
}

const EXCERPT_CHARS: usize = 160;
const LINES_PER_FRAGMENT: usize = 5;

/// Collapse row-per-match results into one row per snippet. `results` must be
/// in `MemoryIndex::search` order (best score first); `limit` applies to
/// snippets, and `total` counts them beforehand.
pub fn brief(
    results: Vec<SearchResult>,
    catalog: &CatalogSnapshot,
    limit: Option<usize>,
) -> BriefSearch {
    let mut hits: Vec<BriefHit> = Vec::new();
    let mut index_by_id: HashMap<Uuid, usize> = HashMap::new();
    for result in results {
        let position = match index_by_id.get(&result.snippet_id) {
            Some(&position) => position,
            None => {
                let Some(snippet) = catalog.get(result.snippet_id) else {
                    continue;
                };
                let excerpt = result
                    .excerpt
                    .chars()
                    .take(EXCERPT_CHARS)
                    .collect::<String>();
                let position = hits.len();
                hits.push(BriefHit {
                    id: snippet.id,
                    citation: catalog.citation_prefix(snippet.id),
                    title: snippet.title.clone(),
                    folder: snippet.folder.clone(),
                    tags: snippet.tags.clone(),
                    languages: snippet.languages(),
                    fragments: snippet.loaded_fragments.len(),
                    bytes: snippet.content_bytes(),
                    fingerprint: snippet.fingerprint.short().to_owned(),
                    modified_at: timestamp_seconds(snippet.modified_at.as_deref()),
                    fields: Vec::new(),
                    matched_fragments: Vec::new(),
                    excerpt: (excerpt != snippet.title).then_some(excerpt),
                });
                index_by_id.insert(result.snippet_id, position);
                position
            }
        };
        let hit = &mut hits[position];
        if !hit.fields.contains(&result.field) {
            hit.fields.push(result.field);
        }
        let Some(fragment_id) = result.fragment_id else {
            continue;
        };
        let Some(snippet) = catalog.get(result.snippet_id) else {
            continue;
        };
        let Some(index) = snippet
            .loaded_fragments
            .iter()
            .position(|fragment| fragment.id == fragment_id)
        else {
            continue;
        };
        let index = index + 1;
        let slot = match hit
            .matched_fragments
            .iter()
            .position(|matched| matched.index == index)
        {
            Some(slot) => slot,
            None => {
                hit.matched_fragments.push(MatchedFragment {
                    index,
                    lines: Vec::new(),
                });
                hit.matched_fragments.len() - 1
            }
        };
        let lines = &mut hit.matched_fragments[slot].lines;
        if result.field == SearchField::Content
            && let Some(line) = result.line
            && lines.len() < LINES_PER_FRAGMENT
            && !lines.contains(&line)
        {
            lines.push(line);
        }
    }
    for hit in &mut hits {
        hit.matched_fragments.sort_by_key(|matched| matched.index);
        for matched in &mut hit.matched_fragments {
            matched.lines.sort_unstable();
        }
    }
    let total = hits.len();
    if let Some(limit) = limit {
        hits.truncate(limit);
    }
    BriefSearch {
        total,
        results: hits,
    }
}

fn base_result(
    snippet: &Snippet,
    field: SearchField,
    fragment: Option<(Uuid, &str)>,
    line: Option<usize>,
    excerpt: String,
    score: u32,
) -> SearchResult {
    SearchResult {
        snippet_id: snippet.id,
        title: snippet.title.clone(),
        folder: snippet.folder.clone(),
        fingerprint: snippet.fingerprint.clone(),
        field,
        fragment_id: fragment.map(|value| value.0),
        fragment_title: fragment.map(|value| value.1.to_owned()),
        line,
        excerpt,
        context_before: Vec::new(),
        context_after: Vec::new(),
        score,
    }
}

fn push_line_matches(
    results: &mut Vec<SearchResult>,
    snippet: &Snippet,
    field: SearchField,
    fragment: Option<(Uuid, &str)>,
    text: &str,
    query: &SearchQuery<'_>,
    score: u32,
) {
    if query.context_lines == 0 {
        query
            .matcher
            .visit_matching_lines(text, |line_number, line| {
                results.push(base_result(
                    snippet,
                    field,
                    fragment,
                    Some(line_number),
                    line.trim().to_owned(),
                    score,
                ));
                ControlFlow::Continue(())
            });
        return;
    }

    if let Matcher::Substring(sub) = &query.matcher {
        if sub.has_newline || (!sub.is_ascii && text.is_ascii()) {
            return;
        }
        if sub.is_ascii && text.is_ascii() && !sub.needle_lower.is_empty() && !sub.is_match(text) {
            return;
        }
    }

    let mut first_match = None;
    for (index, line) in text.lines().enumerate() {
        if query.matcher.is_match(line) {
            first_match = Some(index);
            break;
        }
    }
    let Some(first_index) = first_match else {
        return;
    };

    let lines = text.lines().collect::<Vec<_>>();
    for (index, line) in lines.iter().enumerate().skip(first_index) {
        if index != first_index && !query.matcher.is_match(line) {
            continue;
        }
        let mut result = base_result(
            snippet,
            field,
            fragment,
            Some(index + 1),
            line.trim().to_owned(),
            score,
        );
        let start = index.saturating_sub(query.context_lines);
        let end = (index + query.context_lines + 1).min(lines.len());
        result.context_before = lines[start..index]
            .iter()
            .map(|line| (*line).to_owned())
            .collect();
        result.context_after = lines[index + 1..end]
            .iter()
            .map(|line| (*line).to_owned())
            .collect();
        results.push(result);
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::domain::{
        FORMAT_NAME, Fingerprint, Fragment, FragmentManifest, LibraryManifest, SCHEMA_VERSION,
        SnippetManifest,
    };

    fn make_fragment(index: usize, content: &str, note: Option<&str>) -> Fragment {
        let id = Uuid::from_u128(0x0001_0000_0000_0000_0000_0000_0000_0000 + index as u128);
        Fragment {
            manifest: FragmentManifest {
                id,
                title: format!("Frag {index}"),
                language: if index.is_multiple_of(2) {
                    "rust".to_owned()
                } else {
                    "bash".to_owned()
                },
                file: format!("fragments/{index:03}.txt"),
                note: note.map(|_| format!("notes/{index:03}.md")),
                source_language: None,
                subscription: None,
                extra: toml::Table::new(),
            },
            content: content.to_owned(),
            note_content: note.map(str::to_owned),
            absolute_path: PathBuf::from(format!("fragments/{index:03}.txt")),
        }
    }

    fn make_snippet(
        seed: u128,
        title: &str,
        folder: &str,
        tags: Vec<&str>,
        readme: Option<&str>,
        fragments: Vec<Fragment>,
    ) -> Snippet {
        let id = Uuid::from_u128(0x937c_0000_0000_0000_0000_0000_0000_0000 + seed);
        Snippet {
            manifest: SnippetManifest {
                schema_version: SCHEMA_VERSION,
                id,
                title: title.to_owned(),
                tags: tags.into_iter().map(str::to_owned).collect(),
                pinned: false,
                locked: false,
                created_at: "2026-01-01T00:00:00Z".to_owned(),
                source: None,
                remotes: Vec::new(),
                fragments: fragments.iter().map(|f| f.manifest.clone()).collect(),
                extra: toml::Table::new(),
            },
            readme: readme.map(str::to_owned),
            folder: folder.to_owned(),
            package_path: PathBuf::from(format!("snippets/s-{seed}")),
            modified_at: Some("2026-02-01T10:20:30.123456789Z".to_owned()),
            fingerprint: Fingerprint(format!("{seed:064x}")),
            loaded_fragments: fragments,
        }
    }

    fn make_catalog(snippets: Vec<Snippet>) -> Arc<CatalogSnapshot> {
        Arc::new(CatalogSnapshot::new(
            LibraryManifest {
                format: FORMAT_NAME.to_owned(),
                schema_version: SCHEMA_VERSION,
                id: Uuid::nil(),
                name: "Test".to_owned(),
                created_at: "2026-01-01T00:00:00Z".to_owned(),
                extra: toml::Table::new(),
            },
            PathBuf::new(),
            snippets,
            Vec::new(),
            Vec::new(),
        ))
    }

    #[test]
    fn substring_matcher_matches_to_lowercase_across_ascii_and_unicode() {
        let patterns = [
            "", "a", "A", "kubectl", "KubeCtl", "123-_$", "aaab", "café", "CAFÉ", "图床",
            "\u{212A}", // Kelvin sign lowercases to "k"
            "\u{0130}", // Turkish I-dot lowercases to "i\u{307}"
            "a\nb", "\r", "a\r",
        ];
        let haystacks = [
            "",
            "a",
            "A",
            "kubectl apply",
            "KUBECTL",
            "aaaab",
            "123-_$",
            "café au lait",
            "CAFÉ",
            "图床配置",
            "\u{212A}",
            "kelvin \u{212A} test",
            "\u{0130}stanbul",
            "i\u{307}stanbul",
            "line1\nline2",
            "cr\rinside",
            "trailing\r",
        ];

        for pattern in patterns {
            let matcher = Matcher::new(pattern, false).unwrap();
            let needle = pattern.to_lowercase();
            for haystack in haystacks {
                let lowered = haystack.to_lowercase();
                assert_eq!(
                    matcher.is_match(haystack),
                    lowered.contains(&needle),
                    "is_match mismatch for pattern={pattern:?} haystack={haystack:?}"
                );
                assert_eq!(
                    matcher.is_exact(haystack),
                    lowered == needle,
                    "is_exact mismatch for pattern={pattern:?} haystack={haystack:?}"
                );
            }
        }

        // Every ASCII codepoint lowercases to ASCII, so a non-ASCII needle
        // never matches any pure-ASCII string.
        let non_ascii_matcher = Matcher::new("café", false).unwrap();
        let all_ascii: String = (0u8..=127u8).map(char::from).collect();
        assert!(!non_ascii_matcher.is_match(&all_ascii));
        assert!(!non_ascii_matcher.is_exact(&all_ascii));
    }

    #[test]
    fn line_matching_preserves_crlf_bare_cr_empty_and_regex_anchor_semantics() {
        let texts = [
            "",
            "\n",
            "\r\n",
            "\r",
            "needle",
            "  NEEDLE  ",
            "no match here",
            "first needle second needle\nother\n  Needle  \r\nlast",
            "a\r\nb\r\nNEEDLE\r\nc\r\n",
            "a\rneedle\r\n",
            "a\r\rb\r\n",
            "needle\r",
            "a\r\n\r\nneedle",
            "foo\nneedle\nbar\nbaz\nqux\nneedle2",
            "unicode café\nASCII needle\nKelvin \u{212A}\n",
        ];
        let queries = [
            ("", false),
            ("needle", false),
            ("NEEDLE", false),
            ("e", false),
            ("\r", false),
            ("needle\r", false),
            ("line\nbreak", false),
            ("café", false),
            ("k", false),
            ("^needle", true),
            ("needle$", true),
            ("^\\s*needle\\s*$", true),
            ("(?-i)NEEDLE", true),
        ];

        for (text_idx, text) in texts.iter().enumerate() {
            let snippet = make_snippet(
                text_idx as u128 + 1,
                "Unrelated",
                "",
                vec![],
                None,
                vec![make_fragment(1, text, None)],
            );
            let index = MemoryIndex::new(make_catalog(vec![snippet]));

            for &(pattern, is_regex) in &queries {
                for context_lines in [0usize, 2usize] {
                    let query = SearchQuery::new(pattern, is_regex)
                        .unwrap()
                        .fields(&[SearchField::Content])
                        .context_lines(context_lines);
                    let got = index.search(&query);

                    // Reference evaluation via `text.lines().collect::<Vec<_>>()`.
                    let regex = is_regex.then(|| {
                        RegexBuilder::new(pattern)
                            .case_insensitive(true)
                            .build()
                            .unwrap()
                    });
                    let needle = pattern.to_lowercase();
                    let lines: Vec<&str> = text.lines().collect();
                    let mut expected = Vec::new();
                    for (i, line) in lines.iter().enumerate() {
                        let matched = match &regex {
                            Some(re) => re.is_match(line),
                            None => line.to_lowercase().contains(&needle),
                        };
                        if !matched {
                            continue;
                        }
                        let start = i.saturating_sub(context_lines);
                        let end = (i + context_lines + 1).min(lines.len());
                        expected.push((
                            i + 1,
                            line.trim().to_owned(),
                            if context_lines > 0 {
                                lines[start..i].iter().map(|s| (*s).to_owned()).collect()
                            } else {
                                Vec::new()
                            },
                            if context_lines > 0 {
                                lines[i + 1..end].iter().map(|s| (*s).to_owned()).collect()
                            } else {
                                Vec::new()
                            },
                        ));
                    }

                    let actual: Vec<_> = got
                        .into_iter()
                        .map(|r| {
                            (
                                r.line.unwrap(),
                                r.excerpt,
                                r.context_before,
                                r.context_after,
                            )
                        })
                        .collect();
                    assert_eq!(
                        actual, expected,
                        "mismatch for text={text:?} pattern={pattern:?} regex={is_regex} context={context_lines}"
                    );
                }
            }
        }
    }

    fn rich_parity_catalog() -> Arc<CatalogSnapshot> {
        let long_title = format!("Needle {}", "x".repeat(200));
        let many_lines = (1..=10)
            .map(|line| format!("  line {line} has needle and extra  \n"))
            .collect::<String>();

        let snippets = vec![
            // Exact title match (score 100) + tag + readme + multi-fragment note/content
            make_snippet(
                1,
                "Needle",
                "Ops/K8s",
                vec!["needle", "ops"],
                Some("readme line 1\nreadme needle line 2\nreadme needle line 3"),
                vec![
                    make_fragment(1, &many_lines, Some("note line 1\nnote needle line 2")),
                    make_fragment(2, "clean\ncontent needle", Some("note needle line 1")),
                ],
            ),
            // Substring title match (score 80) + long title > 160 chars
            make_snippet(
                2,
                &long_title,
                "Ops",
                vec!["other"],
                None,
                vec![make_fragment(1, "no match", None)],
            ),
            // Tag match (score 65)
            make_snippet(
                3,
                "Alpha",
                "Code/Rust",
                vec!["first", "my-needle-tag"],
                None,
                vec![make_fragment(1, "something\nneedle", Some("note needle"))],
            ),
            // Readme match (score 50)
            make_snippet(
                4,
                "Beta",
                "Code/Rust",
                vec!["rust"],
                Some("intro\n  readme needle here  \nmore"),
                vec![make_fragment(1, "needle", None)],
            ),
            // Note-only match in fragment 2 + content match in fragment 1 ->
            // excerpt must come from fragment 2 note (score 45 > 40), and
            // matched_fragments must list #1 (with lines) AND #2 (empty lines).
            make_snippet(
                5,
                "Note vs Content",
                "Code",
                vec!["rust"],
                None,
                vec![
                    make_fragment(1, "  content needle line 1  \nline 2", None),
                    make_fragment(
                        2,
                        "nothing here",
                        Some("first note\n  note needle line 2  "),
                    ),
                ],
            ),
            // Multi-fragment Note tie-breaking: frag 1 matches on line 4, frag 2 on line 2
            make_snippet(
                6,
                "Note Tie Break",
                "Code",
                vec![],
                None,
                vec![
                    make_fragment(1, "x", Some("1\n2\n3\n  frag1 note needle line 4  ")),
                    make_fragment(2, "x", Some("1\n  frag2 note needle line 2  ")),
                    make_fragment(3, "x", Some("1\n  frag3 note needle line 2  ")),
                ],
            ),
            // Duplicate-title snippets (case-insensitive) matching content on different lines
            make_snippet(
                7,
                "Same Title",
                "",
                vec![],
                None,
                vec![make_fragment(1, "a\nb\nc\n  late needle line 4  ", None)],
            ),
            make_snippet(
                8,
                "same title",
                "",
                vec![],
                None,
                vec![make_fragment(1, "  early needle line 1  \nb", None)],
            ),
            // Content line matching snippet title identically
            make_snippet(
                9,
                "needle line",
                "",
                vec![],
                None,
                vec![make_fragment(1, "  needle line  \nother", None)],
            ),
            // Non-ASCII snippet (Unicode café, CJK, Kelvin sign)
            make_snippet(
                10,
                "Café 图床 \u{212A}",
                "Docs",
                vec!["café"],
                Some("readme \u{212A} line"),
                vec![make_fragment(
                    1,
                    "  café 图床 line 1  \n  kelvin \u{212A}  ",
                    Some("note café"),
                )],
            ),
        ];
        make_catalog(snippets)
    }

    #[test]
    fn search_brief_has_exact_json_parity_with_search_then_brief() {
        let index = MemoryIndex::new(rich_parity_catalog());
        let field_sets: &[&[SearchField]] = &[
            &[],
            &[SearchField::Title],
            &[SearchField::Tag],
            &[SearchField::Readme],
            &[SearchField::Note],
            &[SearchField::Content],
            &[SearchField::Note, SearchField::Content],
            &[SearchField::Title, SearchField::Content],
        ];
        let folders = [
            None,
            Some(FolderFilter::recursive("Code")),
            Some(FolderFilter::exact("Ops")),
            Some(FolderFilter::exact("")),
        ];
        let tags = [None, Some("RUST"), Some("ops")];
        let limits = [None, Some(0), Some(1), Some(3), Some(20)];
        let patterns = [
            ("needle", false),
            ("NEEDLE", false),
            ("needle line", false),
            ("café", false),
            ("图床", false),
            ("k", false),
            ("", false),
            ("needle.*line", true),
            ("^  early", true),
        ];

        for &(pattern, is_regex) in &patterns {
            for fields in field_sets {
                for folder in folders {
                    for tag in tags {
                        let query = SearchQuery::new(pattern, is_regex)
                            .unwrap()
                            .fields(fields)
                            .folder(folder)
                            .tag(tag);
                        let raw_results = index.search(&query);
                        for limit in limits {
                            let expected = brief(raw_results.clone(), index.catalog(), limit);
                            let actual = index.search_brief(&query, limit);
                            assert_eq!(
                                serde_json::to_value(&actual).unwrap(),
                                serde_json::to_value(&expected).unwrap(),
                                "brief parity mismatch for pattern={pattern:?} regex={is_regex} fields={fields:?} folder={folder:?} tag={tag:?} limit={limit:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn search_best_per_snippet_matches_search_aggregation() {
        let index = MemoryIndex::new(rich_parity_catalog());
        let field_sets: &[&[SearchField]] = &[
            &[],
            &[SearchField::Title],
            &[SearchField::Tag],
            &[SearchField::Readme],
            &[SearchField::Note],
            &[SearchField::Content],
            &[SearchField::Note, SearchField::Content],
        ];
        let patterns = [
            ("needle", false),
            ("NEEDLE", false),
            ("café", false),
            ("k", false),
            ("", false),
            ("needle.*line", true),
        ];

        for &(pattern, is_regex) in &patterns {
            for fields in field_sets {
                for allow_root_only in [false, true] {
                    let allow = |snippet: &Snippet| {
                        !allow_root_only || snippet.folder.is_empty() || snippet.folder == "Code"
                    };
                    let query = SearchQuery::new(pattern, is_regex).unwrap().fields(fields);

                    // Reference aggregation mirroring the previous TUI `refresh_visible`.
                    let mut best: HashMap<Uuid, (String, u32, Option<usize>, usize)> =
                        HashMap::new();
                    let pos_by_id: HashMap<Uuid, usize> = index
                        .catalog()
                        .snippets
                        .iter()
                        .enumerate()
                        .map(|(i, s)| (s.id, i))
                        .collect();
                    for result in index.search(&query) {
                        let Some(snippet) = index.catalog().get(result.snippet_id) else {
                            continue;
                        };
                        if !allow(snippet) {
                            continue;
                        }
                        best.entry(result.snippet_id).or_insert((
                            result.excerpt,
                            result.score,
                            result.line,
                            pos_by_id[&result.snippet_id],
                        ));
                    }
                    let mut expected: Vec<(Uuid, String, u32, Option<usize>, usize)> = best
                        .into_iter()
                        .map(|(id, (excerpt, score, line, pos))| (id, excerpt, score, line, pos))
                        .collect();
                    expected.sort_by(|left, right| {
                        right
                            .2
                            .cmp(&left.2)
                            .then_with(|| {
                                crate::sort::cmp_ignore_case(
                                    &index.catalog().get(left.0).unwrap().title,
                                    &index.catalog().get(right.0).unwrap().title,
                                )
                            })
                            .then_with(|| left.3.cmp(&right.3))
                            .then_with(|| left.4.cmp(&right.4))
                    });
                    let expected: Vec<(Uuid, String, u32)> = expected
                        .into_iter()
                        .map(|(id, excerpt, score, _, _)| (id, excerpt, score))
                        .collect();

                    let actual = index.search_best_per_snippet(&query, allow);
                    assert_eq!(
                        actual, expected,
                        "search_best_per_snippet mismatch for pattern={pattern:?} regex={is_regex} fields={fields:?} allow_root_only={allow_root_only}"
                    );
                }
            }
        }
    }

    #[test]
    fn brief_aggregates_many_snippets_and_deduplicates_lines() {
        let snippets: Vec<Snippet> = (0..250)
            .map(|i| {
                make_snippet(
                    i as u128 + 100,
                    &format!("Snippet {i:03}"),
                    "Batch",
                    vec!["batch"],
                    None,
                    vec![make_fragment(
                        1,
                        "needle one\nneedle two\nneedle three\nneedle four\nneedle five\nneedle six",
                        None,
                    )],
                )
            })
            .collect();
        let index = MemoryIndex::new(make_catalog(snippets));
        let query = SearchQuery::new("needle", false).unwrap();
        let from_brief = brief(index.search(&query), index.catalog(), Some(25));
        let direct = index.search_brief(&query, Some(25));
        assert_eq!(from_brief.total, 250);
        assert_eq!(from_brief.results.len(), 25);
        assert_eq!(
            serde_json::to_value(&from_brief).unwrap(),
            serde_json::to_value(&direct).unwrap()
        );
        for hit in &from_brief.results {
            assert_eq!(hit.matched_fragments[0].lines, vec![1, 2, 3, 4, 5]);
        }
    }

    #[test]
    fn best_per_snippet_prunes_deep_fragments_and_handles_single_and_symbol_needles() {
        let mut lines_90 = (1..=90)
            .map(|i| format!("filler line {i}\n"))
            .collect::<Vec<_>>();
        lines_90[79] = "  hit on line 80  \n".to_owned();
        let frag_80 = make_fragment(1, &lines_90.concat(), None);

        let mut lines_70 = (1..=90)
            .map(|i| format!("filler line {i}\n"))
            .collect::<Vec<_>>();
        lines_70[69] = "  hit on line 70  \n".to_owned();
        let frag_70 = make_fragment(2, &lines_70.concat(), None);

        let mut lines_85 = (1..=90)
            .map(|i| format!("filler line {i}\n"))
            .collect::<Vec<_>>();
        lines_85[84] = "  hit on line 85  \n".to_owned();
        let frag_85 = make_fragment(3, &lines_85.concat(), None);

        // Fragment 1 has line 1 match; Fragment 2 should be skipped immediately.
        let frag_line1 = make_fragment(4, "  hit on line 1  \nfiller\n", None);
        let frag_other = make_fragment(5, "  hit on line 1  \n", None);

        // False-positive first byte and non-letter first byte (`first_lower == first_upper`).
        let frag_symbols = make_fragment(6, "-----\n  _@@_token  \n-----\n", None);

        let deep = make_snippet(1, "Deep", "", vec![], None, vec![frag_80, frag_70, frag_85]);
        let early = make_snippet(2, "Early", "", vec![], None, vec![frag_line1, frag_other]);
        let sym = make_snippet(3, "Sym", "", vec![], None, vec![frag_symbols]);
        let index = MemoryIndex::new(make_catalog(vec![deep.clone(), early.clone(), sym.clone()]));

        let hit_query = SearchQuery::new("hit", false).unwrap();
        assert_eq!(
            index.search_best_per_snippet(&hit_query, |_| true),
            vec![
                (deep.id, "hit on line 70".to_owned(), 40),
                (early.id, "hit on line 1".to_owned(), 40),
            ]
        );

        for pattern in ["_@@_", "@", "-"] {
            let q = SearchQuery::new(pattern, false).unwrap();
            let got = index.search_best_per_snippet(&q, |_| true);
            assert_eq!(got.len(), 1, "pattern={pattern:?}");
            assert_eq!(got[0].0, sym.id);
        }
    }

    #[test]
    fn randomized_catalog_search_brief_and_best_per_snippet_parity() {
        let mut state: u64 = 0x517c_c1b7_2722_0a95;
        let mut next_u64 = || -> u64 {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            state
        };

        let folders = ["", "Code", "Code/Rust", "Ops", "Docs/Café"];
        let tag_pool = ["rust", "ops", "cli", "café", "Deploy", "x"];
        let words = [
            "alpha",
            "ALPHA",
            "beta",
            "kubectl",
            "Deploy",
            "café",
            "图床",
            "123_tag",
            "\u{212A}elvin",
            "needle",
        ];

        let mut snippets = Vec::with_capacity(48);
        for i in 0..48u128 {
            let folder = folders[(next_u64() as usize) % folders.len()];
            let tag_count = (next_u64() as usize) % 4;
            let mut tags: Vec<&str> = Vec::new();
            for _ in 0..tag_count {
                let t = tag_pool[(next_u64() as usize) % tag_pool.len()];
                if !tags.iter().any(|existing| existing.eq_ignore_ascii_case(t)) {
                    tags.push(t);
                }
            }
            let title = if next_u64().is_multiple_of(5) {
                // Deliberate duplicate titles to exercise tie-breakers.
                words[(next_u64() as usize) % words.len()].to_owned()
            } else {
                format!(
                    "{} {} {}",
                    words[(next_u64() as usize) % words.len()],
                    words[(next_u64() as usize) % words.len()],
                    i % 7
                )
            };
            let readme = next_u64().is_multiple_of(2).then(|| {
                let line_count = 1 + (next_u64() as usize) % 5;
                (0..line_count)
                    .map(|_| {
                        format!(
                            "  {} {}  ",
                            words[(next_u64() as usize) % words.len()],
                            words[(next_u64() as usize) % words.len()]
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(if next_u64().is_multiple_of(2) {
                        "\n"
                    } else {
                        "\r\n"
                    })
            });
            let frag_count = (next_u64() as usize) % 4;
            let mut fragments = Vec::new();
            for f in 0..frag_count {
                let line_count = (next_u64() as usize) % 16;
                let sep = if next_u64().is_multiple_of(2) {
                    "\n"
                } else {
                    "\r\n"
                };
                let mut content = (0..line_count)
                    .map(|_| {
                        format!(
                            "  {} {}  ",
                            words[(next_u64() as usize) % words.len()],
                            words[(next_u64() as usize) % words.len()]
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(sep);
                if next_u64().is_multiple_of(2) && !content.is_empty() {
                    content.push_str(sep);
                }
                let note = next_u64().is_multiple_of(2).then(|| {
                    let n_lines = 1 + (next_u64() as usize) % 6;
                    (0..n_lines)
                        .map(|_| format!("note {} ", words[(next_u64() as usize) % words.len()]))
                        .collect::<Vec<_>>()
                        .join("\n")
                });
                fragments.push(make_fragment(
                    (i as usize) * 10 + f + 1,
                    &content,
                    note.as_deref(),
                ));
            }
            snippets.push(make_snippet(
                i + 1,
                &title,
                folder,
                tags,
                readme.as_deref(),
                fragments,
            ));
        }

        let index = MemoryIndex::new(make_catalog(snippets));
        let queries = [
            ("alpha", false),
            ("ALPHA", false),
            ("123_", false),
            ("café", false),
            ("图床", false),
            ("k", false),
            ("", false),
            ("^\\s*note", true),
            ("(beta|deploy)", true),
        ];
        let field_sets: &[&[SearchField]] = &[
            &[],
            &[SearchField::Title],
            &[SearchField::Content],
            &[SearchField::Note, SearchField::Content],
        ];
        let folders_filter = [
            None,
            Some(FolderFilter::recursive("Code")),
            Some(FolderFilter::exact("")),
        ];

        for &(pattern, is_regex) in &queries {
            for fields in field_sets {
                for folder in folders_filter {
                    let query = SearchQuery::new(pattern, is_regex)
                        .unwrap()
                        .fields(fields)
                        .folder(folder);
                    let raw = index.search(&query);
                    for limit in [None, Some(5), Some(12)] {
                        let expected = brief(raw.clone(), index.catalog(), limit);
                        let actual = index.search_brief(&query, limit);
                        assert_eq!(
                            serde_json::to_value(&actual).unwrap(),
                            serde_json::to_value(&expected).unwrap(),
                            "randomized brief parity failed: pattern={pattern:?} regex={is_regex} fields={fields:?} folder={folder:?} limit={limit:?}"
                        );
                    }

                    let mut expected_best: HashMap<Uuid, (String, u32, Option<usize>, usize)> =
                        HashMap::new();
                    let pos_by_id: HashMap<Uuid, usize> = index
                        .catalog()
                        .snippets
                        .iter()
                        .enumerate()
                        .map(|(i, s)| (s.id, i))
                        .collect();
                    for result in raw {
                        expected_best.entry(result.snippet_id).or_insert((
                            result.excerpt,
                            result.score,
                            result.line,
                            pos_by_id[&result.snippet_id],
                        ));
                    }
                    let mut expected_vec: Vec<_> = expected_best
                        .into_iter()
                        .map(|(id, (excerpt, score, line, pos))| (id, excerpt, score, line, pos))
                        .collect();
                    expected_vec.sort_by(|left, right| {
                        right
                            .2
                            .cmp(&left.2)
                            .then_with(|| {
                                crate::sort::cmp_ignore_case(
                                    &index.catalog().get(left.0).unwrap().title,
                                    &index.catalog().get(right.0).unwrap().title,
                                )
                            })
                            .then_with(|| left.3.cmp(&right.3))
                            .then_with(|| left.4.cmp(&right.4))
                    });
                    let expected_vec: Vec<(Uuid, String, u32)> = expected_vec
                        .into_iter()
                        .map(|(id, excerpt, score, _, _)| (id, excerpt, score))
                        .collect();
                    assert_eq!(
                        index.search_best_per_snippet(&query, |_| true),
                        expected_vec,
                        "randomized best_per_snippet parity failed: pattern={pattern:?} regex={is_regex} fields={fields:?} folder={folder:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn trigram_index_prepopulated_and_lazy_match_brute_force_across_unicode_and_edge_queries() {
        let snippets = vec![
            make_snippet(
                1,
                "Kubectl Deploy",
                "Ops/K8s",
                vec!["k8s", "deploy"],
                Some("readme line\nkubectl apply -f deploy.yaml"),
                vec![make_fragment(
                    1,
                    "kubectl get pods\nECHO DONE",
                    Some("note about kubectl"),
                )],
            ),
            make_snippet(
                2,
                "Kelvin \u{212A}elvin",
                "Science",
                vec!["physics"],
                None,
                vec![make_fragment(1, "temperature \u{212A}el", None)],
            ),
            make_snippet(
                3,
                "\u{0130}stanbul Notes",
                "Travel",
                vec!["café"],
                Some("visiting \u{0130}stanbul café"),
                vec![make_fragment(
                    1,
                    "图床配置\nTurkish i\u{307}stanbul",
                    Some("note 图床"),
                )],
            ),
            make_snippet(
                4,
                "Short ab",
                "",
                vec!["x"],
                None,
                vec![make_fragment(1, "ab\ncd\nef", None)],
            ),
        ];

        let catalog_lazy = make_catalog(snippets.clone());
        let prebuilt_trigrams = Arc::new(TrigramIndex::build(&snippets));
        let catalog_pre = Arc::new(
            CatalogSnapshot::new(
                catalog_lazy.library.clone(),
                catalog_lazy.root.clone(),
                snippets,
                Vec::new(),
                Vec::new(),
            )
            .with_trigrams(prebuilt_trigrams),
        );

        let lazy_index = MemoryIndex::new(catalog_lazy);
        let pre_index = MemoryIndex::new(catalog_pre);

        // Verify empty/short/regex queries don't even require trigram initialization until needed.
        assert!(lazy_index.trigrams.get().is_none());
        assert!(pre_index.trigrams.get().is_some());

        let queries = [
            ("", false),
            ("a", false),
            ("ab", false),
            ("k", false),
            ("kel", false),
            ("KEL", false),
            ("kelvin", false),
            ("kubectl", false),
            ("KUBECTL", false),
            ("pods", false),
            ("café", false),
            ("图床", false),
            ("i\u{307}st", false),
            ("\u{0130}st", false),
            ("ab\ncd", false),
            ("notfoundxyz", false),
            ("^kubectl", true),
            ("(kubectl|图床)", true),
            ("(?-i)ECHO", true),
        ];

        for &(pattern, is_regex) in &queries {
            for fields in [
                &[][..],
                &[SearchField::Title],
                &[SearchField::Content],
                &[SearchField::Note],
            ] {
                let query = SearchQuery::new(pattern, is_regex).unwrap().fields(fields);

                // Brute-force reference directly over catalog snippets without trigram pruning.
                let mut expected = Vec::new();
                for snippet in &lazy_index.catalog().snippets {
                    if !matches_query_filters(snippet, &query) {
                        continue;
                    }
                    if query.wants(SearchField::Title) && query.matcher.is_match(&snippet.title) {
                        expected.push(base_result(
                            snippet,
                            SearchField::Title,
                            None,
                            None,
                            snippet.title.clone(),
                            if query.matcher.is_exact(&snippet.title) {
                                100
                            } else {
                                80
                            },
                        ));
                    }
                    if query.wants(SearchField::Tag)
                        && let Some(tag) = snippet
                            .tags
                            .iter()
                            .find(|candidate| query.matcher.is_match(candidate))
                    {
                        expected.push(base_result(
                            snippet,
                            SearchField::Tag,
                            None,
                            None,
                            format!("tag: {tag}"),
                            65,
                        ));
                    }
                    if query.wants(SearchField::Readme)
                        && let Some(readme) = &snippet.readme
                    {
                        push_line_matches(
                            &mut expected,
                            snippet,
                            SearchField::Readme,
                            None,
                            readme,
                            &query,
                            50,
                        );
                    }
                    for fragment in &snippet.loaded_fragments {
                        let source = Some((fragment.id, fragment.title.as_str()));
                        if query.wants(SearchField::Content) {
                            push_line_matches(
                                &mut expected,
                                snippet,
                                SearchField::Content,
                                source,
                                &fragment.content,
                                &query,
                                40,
                            );
                        }
                        if query.wants(SearchField::Note)
                            && let Some(note) = &fragment.note_content
                        {
                            push_line_matches(
                                &mut expected,
                                snippet,
                                SearchField::Note,
                                source,
                                note,
                                &query,
                                45,
                            );
                        }
                    }
                }
                expected.sort_by(|left, right| {
                    right
                        .score
                        .cmp(&left.score)
                        .then_with(|| crate::sort::cmp_ignore_case(&left.title, &right.title))
                        .then_with(|| left.line.cmp(&right.line))
                });

                let lazy_res = lazy_index.search(&query);
                let pre_res = pre_index.search(&query);
                assert_eq!(
                    serde_json::to_value(&lazy_res).unwrap(),
                    serde_json::to_value(&expected).unwrap(),
                    "lazy search mismatch for pattern={pattern:?} regex={is_regex} fields={fields:?}"
                );
                assert_eq!(
                    serde_json::to_value(&pre_res).unwrap(),
                    serde_json::to_value(&expected).unwrap(),
                    "pre-populated search mismatch for pattern={pattern:?} regex={is_regex} fields={fields:?}"
                );
                assert_eq!(
                    serde_json::to_value(lazy_index.search_brief(&query, None)).unwrap(),
                    serde_json::to_value(brief(expected.clone(), lazy_index.catalog(), None))
                        .unwrap(),
                    "brief mismatch for pattern={pattern:?} regex={is_regex} fields={fields:?}"
                );
                assert_eq!(
                    lazy_index.search_best_per_snippet(&query, |_| true),
                    pre_index.search_best_per_snippet(&query, |_| true),
                    "best_per_snippet mismatch for pattern={pattern:?} regex={is_regex} fields={fields:?}"
                );
            }
        }
    }

    #[test]
    fn memory_index_ignores_stale_cached_trigrams_after_direct_snippets_mutation() {
        let original = make_catalog(vec![make_snippet(
            1,
            "Initial",
            "",
            vec![],
            None,
            vec![make_fragment(1, "alpha", None)],
        )]);
        let prebuilt = Arc::new(TrigramIndex::build(&original.snippets));
        let mut mutated = (*original).clone().with_trigrams(prebuilt);
        mutated.snippets = vec![make_snippet(
            2,
            "Replaced",
            "",
            vec![],
            None,
            vec![make_fragment(2, "needle in mutated catalog", None)],
        )];

        let index = MemoryIndex::new(Arc::new(mutated));
        let hits = index.search(&SearchQuery::new("needle", false).unwrap());
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "Replaced");
    }
}

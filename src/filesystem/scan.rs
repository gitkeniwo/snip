use std::collections::{BTreeSet, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use crate::domain::{
    CatalogSnapshot, Fingerprint, Fragment, MetadataCatalog, Snippet, SnippetManifest,
};
use crate::error::{Result, SnipError};

use super::io::{
    collect_package_dirs_and_reject_symlinks, hash_entry, read_optional_regular_file_with_metadata,
    read_regular_file_with_metadata, reject_symlinks_recursive,
    validate_and_resolve_snippet_manifest,
};
use super::library::Library;
use super::paths::{path_to_slashes, system_time_rfc3339};

pub(crate) const SNIPPET_MANIFEST: &str = "snippet.toml";

impl Library {
    pub fn scan(&self) -> Result<CatalogSnapshot> {
        crate::cache::load_full_catalog(self)
    }

    /// Loads metadata-only catalog fields when the sectioned cache is clean,
    /// falling back to [`Self::scan`] when stale or absent.
    pub fn scan_metadata(&self) -> Result<MetadataCatalog> {
        if let Some(meta_catalog) = crate::cache::load_validated_metadata(self)? {
            return Ok(meta_catalog);
        }
        self.scan().map(MetadataCatalog::from_snapshot)
    }

    pub fn load_snippet(&self, package_path: &Path) -> Result<Snippet> {
        load_snippet_inner(self, package_path, false).map(|(snippet, _)| snippet)
    }

    pub(crate) fn load_snippet_with_stats(
        &self,
        package_path: &Path,
    ) -> Result<(Snippet, crate::cache::PackageStats)> {
        load_snippet_inner(self, package_path, true).map(|(snippet, stats)| {
            (
                snippet,
                stats.expect("collect_stats = true always produces PackageStats"),
            )
        })
    }

    /// Resolves a whole-snippet selector directly on disk when the metadata cache
    /// can uniquely identify the target package, falling back to [`Self::scan`].
    pub fn resolve_one(&self, selector: &str) -> Result<Snippet> {
        self.resolve_one_with_citation(selector)
            .map(|(snippet, _)| snippet)
    }

    /// Resolves a literal selector with no `#fragment` citation handling, using
    /// the targeted single-package fast path when possible.
    pub fn resolve_one_literal(&self, selector: &str) -> Result<Snippet> {
        self.resolve_one_literal_with_citation(selector)
            .map(|(snippet, _)| snippet)
    }

    /// Resolves a whole-snippet selector and computes its shortest unique
    /// citation prefix without reading unrelated snippet bodies.
    pub fn resolve_one_with_citation(&self, selector: &str) -> Result<(Snippet, String)> {
        if split_citation(selector).is_some() {
            if let Some(meta_cache) = crate::cache::load_metadata_only(self)? {
                match crate::cache::resolve_one_fast(self, &meta_cache, selector, true)? {
                    crate::cache::ResolveOneFast::Hit(snippet, citation) => {
                        return Ok((*snippet, citation));
                    }
                    crate::cache::ResolveOneFast::LiteralNotFound => {
                        return Err(citation_not_allowed_error(selector));
                    }
                    crate::cache::ResolveOneFast::Fallback => {}
                }
            }
            let catalog = self.scan()?;
            let snippet = self.resolve_snippet(&catalog, selector)?.clone();
            let citation = catalog.citation_prefix(snippet.id);
            return Ok((snippet, citation));
        }
        self.resolve_one_literal_with_citation(selector)
    }

    /// Resolves `<snippet>[#<fragment>]` and returns `(snippet, cited_fragment, citation_prefix)`.
    pub fn resolve_one_citation(
        &self,
        selector: &str,
    ) -> Result<(Snippet, Option<String>, String)> {
        if let Some((left, fragment)) = split_citation(selector) {
            if let Some(meta_cache) = crate::cache::load_metadata_only(self)? {
                match crate::cache::resolve_one_fast(self, &meta_cache, selector, true)? {
                    crate::cache::ResolveOneFast::Hit(snippet, citation) => {
                        return Ok((*snippet, None, citation));
                    }
                    crate::cache::ResolveOneFast::LiteralNotFound => {
                        if let crate::cache::ResolveOneFast::Hit(snippet, citation) =
                            crate::cache::resolve_one_fast(self, &meta_cache, left, false)?
                        {
                            return Ok((*snippet, Some(fragment.to_owned()), citation));
                        }
                    }
                    crate::cache::ResolveOneFast::Fallback => {}
                }
            }
            let catalog = self.scan()?;
            let (snippet, cited) = self.resolve_citation(&catalog, selector)?;
            let citation = catalog.citation_prefix(snippet.id);
            return Ok((snippet.clone(), cited.map(str::to_owned), citation));
        }
        let (snippet, citation) = self.resolve_one_literal_with_citation(selector)?;
        Ok((snippet, None, citation))
    }

    /// Resolves `<snippet>[#<fragment>]` plus an optional explicit `--fragment`,
    /// rejecting a fragment supplied twice.
    pub fn resolve_one_with_fragment(
        &self,
        selector: &str,
        explicit_fragment: Option<&str>,
    ) -> Result<(Snippet, Option<String>)> {
        let (snippet, cited, _) = self.resolve_one_citation(selector)?;
        if cited.is_some() && explicit_fragment.is_some() {
            return Err(SnipError::usage(
                "fragment given twice (`#n` and `--fragment`)",
            ));
        }
        Ok((
            snippet,
            cited.or_else(|| explicit_fragment.map(str::to_owned)),
        ))
    }

    fn resolve_one_literal_with_citation(&self, selector: &str) -> Result<(Snippet, String)> {
        if let Some(meta_cache) = crate::cache::load_metadata_only(self)?
            && let crate::cache::ResolveOneFast::Hit(snippet, citation) =
                crate::cache::resolve_one_fast(self, &meta_cache, selector, false)?
        {
            return Ok((*snippet, citation));
        }
        let catalog = self.scan()?;
        let snippet = self.resolve_snippet_literal(&catalog, selector)?.clone();
        let citation = catalog.citation_prefix(snippet.id);
        Ok((snippet, citation))
    }

    /// Resolves a selector for a command that acts on a whole snippet. A citation's
    /// `#fragment` part is rejected with a usage error rather than a confusing not-found.
    pub fn resolve_snippet<'a>(
        &self,
        catalog: &'a CatalogSnapshot,
        selector: &str,
    ) -> Result<&'a Snippet> {
        self.resolve_snippet_literal(catalog, selector)
            .map_err(|error| {
                if is_plain_not_found(&error) && split_citation(selector).is_some() {
                    citation_not_allowed_error(selector)
                } else {
                    error
                }
            })
    }

    /// Resolves `<snippet>[#<fragment>]`. A selector that resolves as written wins, so
    /// titles and paths containing `#` keep working.
    pub fn resolve_citation<'a, 's>(
        &self,
        catalog: &'a CatalogSnapshot,
        selector: &'s str,
    ) -> Result<(&'a Snippet, Option<&'s str>)> {
        match self.resolve_snippet_literal(catalog, selector) {
            Ok(snippet) => Ok((snippet, None)),
            Err(error) if is_plain_not_found(&error) => match split_citation(selector) {
                Some((left, fragment)) => {
                    Ok((self.resolve_snippet_literal(catalog, left)?, Some(fragment)))
                }
                None => Err(error),
            },
            Err(error) => Err(error),
        }
    }

    /// Resolves the selector exactly as written, with no citation handling.
    pub fn resolve_snippet_literal<'a>(
        &self,
        catalog: &'a CatalogSnapshot,
        selector: &str,
    ) -> Result<&'a Snippet> {
        let normalized_path = selector.trim_start_matches("snippets/").trim_matches('/');
        let path_matches = catalog
            .snippets
            .iter()
            .filter(|snippet| {
                snippet
                    .package_path
                    .strip_prefix(self.snippets_dir())
                    .map(path_to_slashes)
                    .is_ok_and(|path| path == normalized_path)
            })
            .collect::<Vec<_>>();
        if let [snippet] = path_matches.as_slice() {
            return Ok(snippet);
        }

        let compact = selector.replace('-', "").to_lowercase();
        if compact.len() >= 8 && compact.chars().all(|ch| ch.is_ascii_hexdigit()) {
            let id_matches = catalog
                .snippets
                .iter()
                .filter(|snippet| {
                    snippet
                        .id
                        .simple()
                        .to_string()
                        .starts_with(compact.as_str())
                })
                .collect::<Vec<_>>();
            return one_match(id_matches, "snippet UUID", selector);
        }

        let mut title_matches = catalog
            .snippets
            .iter()
            .filter(|snippet| snippet.title == selector)
            .collect::<Vec<_>>();
        match title_matches.as_mut_slice() {
            [] => {
                // `folder/title` is the spelling `edit --create` files a new snippet under,
                // so every selector reads it back. An exact title containing `/` wins above.
                // The selector as written comes first, because that is what `--create`
                // splits; the `snippets/`-stripped spelling is tried after it, so a path
                // copied from `snip path` resolves even without the package suffix.
                let snippets_dir = self.snippets_dir();
                for candidate in [selector, normalized_path] {
                    if let Some((folder, title)) = candidate.rsplit_once('/')
                        && let Some(snippet) = find_snippet_by_folder_and_title(
                            &catalog.snippets,
                            &snippets_dir,
                            folder,
                            title,
                        )?
                    {
                        return Ok(snippet);
                    }
                }
                Err(SnipError::not_found(format!(
                    "no snippet title matches {selector:?}"
                )))
            }
            [snippet] => Ok(*snippet),
            _ => {
                let snippets_dir = self.snippets_dir();
                Err(ambiguous_snippet_error(
                    &mut title_matches,
                    &snippets_dir,
                    selector,
                ))
            }
        }
    }

    pub fn find_by_folder_and_title<'a>(
        &self,
        catalog: &'a CatalogSnapshot,
        folder: &str,
        title: &str,
    ) -> Result<Option<&'a Snippet>> {
        let snippets_dir = self.snippets_dir();
        find_snippet_by_folder_and_title(&catalog.snippets, &snippets_dir, folder, title)
    }

    pub fn resolve_fragment<'a>(
        &self,
        snippet: &'a Snippet,
        selector: Option<&str>,
    ) -> Result<&'a Fragment> {
        let Some(selector) = selector else {
            return snippet.loaded_fragments.first().ok_or_else(|| {
                SnipError::validation(format!("snippet {} has no fragments", snippet.id))
            });
        };
        if let Ok(index) = selector.parse::<usize>() {
            if index == 0 {
                return Err(SnipError::usage("fragment indices start at 1"));
            }
            return snippet.loaded_fragments.get(index - 1).ok_or_else(|| {
                SnipError::not_found(format!(
                    "fragment index {index} is out of range; snippet has {} fragment(s)",
                    snippet.loaded_fragments.len()
                ))
            });
        }
        let compact = selector.replace('-', "").to_lowercase();
        if compact.len() < 8 || !compact.chars().all(|ch| ch.is_ascii_hexdigit()) {
            return Err(SnipError::usage(
                "fragment selector must be a 1-based index or UUID prefix of at least 8 hex digits",
            ));
        }
        let matches = snippet
            .loaded_fragments
            .iter()
            .filter(|fragment| {
                fragment
                    .id
                    .simple()
                    .to_string()
                    .starts_with(compact.as_str())
            })
            .collect::<Vec<_>>();
        one_match(matches, "fragment UUID", selector)
    }
}

fn find_snippet_by_folder_and_title<'a>(
    snippets: &'a [Snippet],
    snippets_dir: &Path,
    folder: &str,
    title: &str,
) -> Result<Option<&'a Snippet>> {
    let mut matches = snippets
        .iter()
        .filter(|snippet| snippet.folder == folder && snippet.title == title)
        .collect::<Vec<_>>();
    match matches.as_mut_slice() {
        [] => Ok(None),
        [snippet] => Ok(Some(*snippet)),
        _ => Err(ambiguous_snippet_error(&mut matches, snippets_dir, title)),
    }
}

fn ambiguous_snippet_error(
    matches: &mut Vec<&Snippet>,
    snippets_dir: &Path,
    label: &str,
) -> SnipError {
    matches.sort_by(|left, right| left.package_path.cmp(&right.package_path));
    let count = matches.len();
    let candidates = matches
        .iter()
        .take(10)
        .map(|snippet| {
            let path = snippet
                .package_path
                .strip_prefix(snippets_dir)
                .map(path_to_slashes)
                .unwrap_or_else(|_| path_to_slashes(&snippet.package_path));
            (path, snippet.folder.as_str())
        })
        .collect::<Vec<_>>();
    let width = candidates
        .iter()
        .map(|(path, _)| path.len())
        .max()
        .unwrap_or_default();
    let mut hint = String::from("pass a package path to pick one:");
    for (path, folder) in candidates {
        if folder.is_empty() {
            write!(hint, "\n  {path:<width$}  (uncategorized)")
                .expect("writing to a String cannot fail");
        } else {
            write!(hint, "\n  {path:<width$}  (folder: {folder})")
                .expect("writing to a String cannot fail");
        }
    }
    if count > 10 {
        write!(hint, "\n  … and {} more", count - 10).expect("writing to a String cannot fail");
    }
    SnipError::not_found(format!(
        "ambiguous snippet title {label:?}: {count} matches"
    ))
    .with_hint(hint)
}

fn load_snippet_inner(
    library: &Library,
    package_path: &Path,
    collect_stats: bool,
) -> Result<(Snippet, Option<crate::cache::PackageStats>)> {
    let pkg_dirs = if collect_stats {
        Some(collect_package_dirs_and_reject_symlinks(package_path)?)
    } else {
        reject_symlinks_recursive(package_path)?;
        None
    };

    let manifest_path = package_path.join(SNIPPET_MANIFEST);
    let (manifest_bytes, manifest_meta) = read_regular_file_with_metadata(&manifest_path)?;
    let mut modified = manifest_meta.modified().ok();
    let mut managed_files = Vec::new();
    if collect_stats {
        managed_files.push((
            SNIPPET_MANIFEST.to_owned(),
            crate::cache::FsStat::from_metadata(&manifest_meta),
        ));
    }

    let manifest_text = std::str::from_utf8(&manifest_bytes).map_err(|error| {
        SnipError::validation(format!("{} is not UTF-8: {error}", manifest_path.display()))
    })?;
    let mut manifest: SnippetManifest = toml::from_str(manifest_text).map_err(|error| {
        SnipError::validation(format!("cannot parse {}: {error}", manifest_path.display()))
    })?;
    let validated = validate_and_resolve_snippet_manifest(&manifest, &manifest_path, package_path)?;
    manifest.tags = validated.tags;

    let mut hasher = blake3::Hasher::new();
    hash_entry(&mut hasher, SNIPPET_MANIFEST, &manifest_bytes);

    let readme_path = package_path.join("README.md");
    let readme = if let Some((bytes, readme_meta)) =
        read_optional_regular_file_with_metadata(&readme_path)?
    {
        update_modified_time(&mut modified, readme_meta.modified().ok());
        hash_entry(&mut hasher, "README.md", &bytes);
        if collect_stats {
            push_managed_file(
                &mut managed_files,
                "README.md",
                crate::cache::FsStat::from_metadata(&readme_meta),
            );
        }
        Some(String::from_utf8(bytes).map_err(|error| {
            SnipError::validation(format!("{} is not UTF-8: {error}", readme_path.display()))
        })?)
    } else {
        None
    };

    let mut fragment_ids =
        (manifest.fragments.len() > 1).then(|| HashSet::with_capacity(manifest.fragments.len()));
    let mut loaded_fragments = Vec::with_capacity(manifest.fragments.len());
    for (fragment, (content_path, note_path)) in
        manifest.fragments.iter().zip(validated.fragment_paths)
    {
        if let Some(ids) = fragment_ids.as_mut()
            && !ids.insert(fragment.id)
        {
            return Err(SnipError::validation(format!(
                "{} has duplicate fragment UUID {}",
                manifest_path.display(),
                fragment.id
            )));
        }
        let (bytes, content_meta) = read_regular_file_with_metadata(&content_path)?;
        update_modified_time(&mut modified, content_meta.modified().ok());
        hash_entry(&mut hasher, &fragment.file, &bytes);
        if collect_stats {
            push_managed_file(
                &mut managed_files,
                &fragment.file,
                crate::cache::FsStat::from_metadata(&content_meta),
            );
        }
        let content = String::from_utf8(bytes).map_err(|error| {
            SnipError::validation(format!("{} is not UTF-8: {error}", content_path.display()))
        })?;
        let note_content = if let Some(note) = &fragment.note {
            let note_path = note_path.expect("validated manifest resolved note path");
            let (bytes, note_meta) = read_regular_file_with_metadata(&note_path)?;
            update_modified_time(&mut modified, note_meta.modified().ok());
            hash_entry(&mut hasher, note, &bytes);
            if collect_stats {
                push_managed_file(
                    &mut managed_files,
                    note,
                    crate::cache::FsStat::from_metadata(&note_meta),
                );
            }
            Some(String::from_utf8(bytes).map_err(|error| {
                SnipError::validation(format!("{} is not UTF-8: {error}", note_path.display()))
            })?)
        } else {
            None
        };
        loaded_fragments.push(Fragment {
            manifest: fragment.clone(),
            content,
            note_content,
            absolute_path: content_path,
        });
    }
    let snippets_dir = library.snippets_dir();
    let folder = package_path
        .parent()
        .and_then(|parent| parent.strip_prefix(&snippets_dir).ok())
        .map(path_to_slashes)
        .unwrap_or_default();
    let digest = hasher.finalize();
    let stats = if let Some(pkg_dirs) = pkg_dirs {
        let rel_path = package_path
            .strip_prefix(&snippets_dir)
            .map(path_to_slashes)
            .unwrap_or_default();
        Some(crate::cache::PackageStats {
            rel_path,
            pkg_dirs,
            managed_files,
            fingerprint_bytes: *digest.as_bytes(),
        })
    } else {
        None
    };
    let snippet = Snippet {
        manifest,
        readme,
        folder,
        package_path: package_path.to_path_buf(),
        modified_at: modified.and_then(system_time_rfc3339),
        fingerprint: Fingerprint(digest.to_hex().to_string()),
        loaded_fragments,
    };
    Ok((snippet, stats))
}

fn push_managed_file(
    managed_files: &mut Vec<(String, crate::cache::FsStat)>,
    rel_path: &str,
    stat: crate::cache::FsStat,
) {
    if !managed_files
        .iter()
        .any(|(existing, _)| existing == rel_path)
    {
        managed_files.push((rel_path.to_owned(), stat));
    }
}

pub(crate) fn sort_snippet_entries<T>(entries: &mut Vec<(Snippet, T)>) {
    if entries
        .iter()
        .all(|(snippet, _)| snippet.folder.is_ascii() && snippet.title.is_ascii())
    {
        entries.sort_by(|(left, _), (right, _)| {
            crate::sort::cmp_ignore_case(&left.folder, &right.folder)
                .then_with(|| crate::sort::cmp_ignore_case(&left.title, &right.title))
                .then_with(|| left.id.cmp(&right.id))
        });
    } else {
        let keys = entries
            .iter()
            .map(|(snippet, _)| {
                (
                    snippet.folder.to_lowercase(),
                    snippet.title.to_lowercase(),
                    snippet.id,
                )
            })
            .collect::<Vec<_>>();
        let mut order = (0..entries.len()).collect::<Vec<_>>();
        order.sort_by(|&left, &right| keys[left].cmp(&keys[right]));
        let mut slots = entries.drain(..).map(Some).collect::<Vec<_>>();
        entries.extend(
            order
                .into_iter()
                .map(|index| slots[index].take().expect("each index visited once")),
        );
    }
}

pub(crate) struct WalkedSnippets {
    pub(crate) package_paths: Vec<PathBuf>,
    pub(crate) folders: BTreeSet<String>,
    pub(crate) watched_dirs: Vec<(String, crate::cache::FsStat)>,
}

pub(crate) fn walk_snippets_with_stats(root: &Path) -> Result<WalkedSnippets> {
    let mut package_paths = Vec::new();
    let mut folders = BTreeSet::new();
    let mut watched_dirs = Vec::new();
    walk_snippets_inner(
        root,
        root,
        &mut package_paths,
        &mut folders,
        &mut watched_dirs,
    )?;
    package_paths.sort();
    watched_dirs.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(WalkedSnippets {
        package_paths,
        folders,
        watched_dirs,
    })
}

fn walk_snippets_inner(
    root: &Path,
    directory: &Path,
    packages: &mut Vec<PathBuf>,
    folders: &mut BTreeSet<String>,
    watched_dirs: &mut Vec<(String, crate::cache::FsStat)>,
) -> Result<()> {
    let metadata = fs::symlink_metadata(directory).map_err(|error| {
        SnipError::validation(format!("cannot inspect {}: {error}", directory.display()))
    })?;
    if metadata.file_type().is_symlink() {
        return Err(SnipError::validation(format!(
            "symbolic links are not allowed in managed paths: {}",
            directory.display()
        )));
    }
    if directory.join(SNIPPET_MANIFEST).is_file() {
        packages.push(directory.to_path_buf());
        return Ok(());
    }
    let rel = if directory == root {
        String::new()
    } else {
        let rel = path_to_slashes(directory.strip_prefix(root).map_err(|_| {
            SnipError::validation(format!("{} is outside snippets root", directory.display()))
        })?);
        folders.insert(rel.clone());
        rel
    };
    watched_dirs.push((rel, crate::cache::FsStat::from_metadata(&metadata)));
    let mut entries = fs::read_dir(directory)
        .map_err(|error| SnipError::io(format!("cannot read {}: {error}", directory.display())))?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|error| {
            SnipError::io(format!("cannot enumerate {}: {error}", directory.display()))
        })?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let file_type = entry.file_type().map_err(|error| {
            SnipError::io(format!(
                "cannot inspect {}: {error}",
                entry.path().display()
            ))
        })?;
        if file_type.is_symlink() {
            return Err(SnipError::validation(format!(
                "symbolic links are not allowed in managed snippets: {}",
                entry.path().display()
            )));
        }
        if file_type.is_dir() {
            walk_snippets_inner(root, &entry.path(), packages, folders, watched_dirs)?;
        }
    }
    Ok(())
}

fn update_modified_time(
    value: &mut Option<std::time::SystemTime>,
    candidate: Option<std::time::SystemTime>,
) {
    if let Some(candidate) = candidate
        && value.is_none_or(|current| candidate > current)
    {
        *value = Some(candidate);
    }
}

fn is_plain_not_found(error: &SnipError) -> bool {
    error.kind == crate::error::ErrorKind::NotFound && error.hint.is_none()
}

fn citation_not_allowed_error(selector: &str) -> SnipError {
    SnipError::usage(format!(
        "{selector:?} names a fragment, but this command acts on a whole snippet; drop the `#n` part"
    ))
}

/// Splits `<snippet-prefix>#<fragment>` into its two selectors.
/// Returns `None` for anything that is not a citation, so ordinary
/// selectors, including titles that contain `#`, pass through untouched.
pub fn split_citation(selector: &str) -> Option<(&str, &str)> {
    let (left, right) = selector.split_once('#')?;
    if right.contains('#') {
        return None;
    }
    let is_hex = |text: &str| {
        let compact = text.replace('-', "");
        compact.len() >= 8 && compact.chars().all(|ch| ch.is_ascii_hexdigit())
    };
    let fragment_ok =
        (!right.is_empty() && right.chars().all(|ch| ch.is_ascii_digit())) || is_hex(right);
    (is_hex(left) && fragment_ok).then_some((left, right))
}

fn one_match<'a, T>(matches: Vec<&'a T>, kind: &str, selector: &str) -> Result<&'a T> {
    match matches.as_slice() {
        [] => Err(SnipError::not_found(format!(
            "no {kind} matches {selector:?}"
        ))),
        [item] => Ok(*item),
        _ => Err(SnipError::not_found(format!(
            "ambiguous {kind} {selector:?}: {} matches",
            matches.len()
        ))),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn split_citation_accepts_only_citation_shapes() {
        use super::split_citation;
        assert_eq!(split_citation("937caecb#2"), Some(("937caecb", "2")));
        assert_eq!(
            split_citation("937caecb#0a1b2c3d"),
            Some(("937caecb", "0a1b2c3d"))
        );
        for rejected in [
            "937caecb",
            "937caec#2",
            "937caecb#",
            "937caecb#2#3",
            "Bug #2",
            "#2",
            "937caecb#xyz",
        ] {
            assert_eq!(split_citation(rejected), None, "{rejected}");
        }
    }

    use super::{Library, find_snippet_by_folder_and_title};
    use crate::domain::{
        CatalogSnapshot, FORMAT_NAME, Fingerprint, LibraryManifest, SCHEMA_VERSION, Snippet,
        SnippetManifest,
    };
    use crate::error::ErrorKind;
    use std::path::{Path, PathBuf};
    use uuid::Uuid;

    #[test]
    fn create_lookup_matches_nested_folder_and_title() {
        let snippets = vec![
            snippet("scratch", "notes", "notes--11111111"),
            snippet("archive", "notes", "notes--22222222"),
        ];

        let found =
            find_snippet_by_folder_and_title(&snippets, Path::new("snippets"), "scratch", "notes")
                .unwrap()
                .unwrap();

        assert_eq!(
            found.package_path,
            PathBuf::from("snippets/scratch/notes--11111111")
        );
    }

    #[test]
    fn create_lookup_matches_flat_selector_with_resolved_folder() {
        let snippets = vec![snippet("default", "notes", "notes--11111111")];

        let found =
            find_snippet_by_folder_and_title(&snippets, Path::new("snippets"), "default", "notes")
                .unwrap()
                .unwrap();

        assert_eq!(found.title, "notes");
    }

    #[test]
    fn create_lookup_matches_uncategorized_empty_folder() {
        let snippets = vec![snippet("", "notes", "notes--11111111")];

        let found = find_snippet_by_folder_and_title(&snippets, Path::new("snippets"), "", "notes")
            .unwrap()
            .unwrap();

        assert!(found.folder.is_empty());
    }

    #[test]
    fn create_lookup_rejects_duplicate_folder_and_title() {
        let snippets = vec![
            snippet("scratch", "notes", "notes--11111111"),
            snippet("scratch", "notes", "notes--22222222"),
        ];

        let error =
            find_snippet_by_folder_and_title(&snippets, Path::new("snippets"), "scratch", "notes")
                .unwrap_err();

        assert_eq!(error.kind, ErrorKind::NotFound);
        assert_eq!(
            error.message,
            "ambiguous snippet title \"notes\": 2 matches"
        );
        assert_eq!(
            error.hint.as_deref(),
            Some(
                "pass a package path to pick one:\n  scratch/notes--11111111  (folder: scratch)\n  scratch/notes--22222222  (folder: scratch)"
            )
        );
    }

    #[test]
    fn create_lookup_returns_none_for_missing_snippet() {
        let snippets = vec![snippet("scratch", "other", "other--11111111")];

        let found =
            find_snippet_by_folder_and_title(&snippets, Path::new("snippets"), "scratch", "notes")
                .unwrap();

        assert!(found.is_none());
    }

    #[test]
    fn resolve_and_create_lookup_ambiguity_hints_are_byte_identical() {
        let library = library();
        let catalog = CatalogSnapshot::new(
            library.manifest.clone(),
            library.root.clone(),
            vec![
                snippet("scratch", "notes", "notes--11111111"),
                snippet("scratch", "notes", "notes--22222222"),
            ],
            vec!["scratch".to_owned()],
            Vec::new(),
        );

        let resolve_error = library.resolve_snippet(&catalog, "notes").unwrap_err();
        let create_error = find_snippet_by_folder_and_title(
            &catalog.snippets,
            Path::new("snippets"),
            "scratch",
            "notes",
        )
        .unwrap_err();

        assert_eq!(resolve_error.hint, create_error.hint);
    }

    fn catalog_of(library: &Library, snippets: Vec<Snippet>) -> CatalogSnapshot {
        CatalogSnapshot::new(
            library.manifest.clone(),
            library.root.clone(),
            snippets,
            Vec::new(),
            Vec::new(),
        )
    }

    #[test]
    fn resolve_accepts_folder_and_title() {
        let library = library();
        let catalog = catalog_of(
            &library,
            vec![
                snippet("work", "notes", "notes--11111111"),
                snippet("personal", "notes", "notes--22222222"),
                snippet("deep/nested", "thing", "thing--33333333"),
            ],
        );

        let found = library.resolve_snippet(&catalog, "work/notes").unwrap();
        assert_eq!(found.folder, "work");
        let nested = library
            .resolve_snippet(&catalog, "deep/nested/thing")
            .unwrap();
        assert_eq!(nested.title, "thing");
    }

    #[test]
    fn resolve_accepts_a_snippets_prefixed_folder_and_title() {
        let library = library();
        let catalog = catalog_of(&library, vec![snippet("work", "notes", "notes--11111111")]);

        // The same spelling `snip path` prints, minus the package suffix.
        let found = library
            .resolve_snippet(&catalog, "snippets/work/notes")
            .unwrap();
        assert_eq!(found.folder, "work");
    }

    #[test]
    fn resolve_prefers_a_folder_literally_named_snippets() {
        let library = library();
        let catalog = catalog_of(
            &library,
            vec![
                snippet("snippets/work", "notes", "notes--11111111"),
                snippet("work", "notes", "notes--22222222"),
            ],
        );

        // The selector as written is what `--create` files under, so it wins.
        let found = library
            .resolve_snippet(&catalog, "snippets/work/notes")
            .unwrap();
        assert_eq!(found.folder, "snippets/work");
    }

    #[test]
    fn resolve_prefers_an_exact_title_containing_a_slash() {
        let library = library();
        let catalog = catalog_of(
            &library,
            vec![
                snippet("", "work/notes", "work-notes--11111111"),
                snippet("work", "notes", "notes--22222222"),
            ],
        );

        let found = library.resolve_snippet(&catalog, "work/notes").unwrap();
        assert!(found.folder.is_empty());
    }

    #[test]
    fn resolve_missing_folder_and_title_is_a_hintless_not_found() {
        let library = library();
        let catalog = catalog_of(&library, vec![snippet("work", "notes", "notes--11111111")]);

        // `edit --create` creates only on a not-found without a hint.
        let error = library
            .resolve_snippet(&catalog, "scratch/notes")
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::NotFound);
        assert!(error.hint.is_none());
    }

    #[test]
    fn parallel_scan_and_doctor_preserve_order_and_handle_many_packages() {
        let temporary = tempfile::tempdir().unwrap();
        let library = Library::init(&temporary.path().join("Parallel.sniplib"), None).unwrap();
        let mut expected_titles = Vec::new();
        for index in 0..24 {
            let title = if index % 7 == 0 {
                format!("Übersicht {index:02}")
            } else if index % 2 == 0 {
                format!("beta-{index:02}")
            } else {
                format!("Alpha-{index:02}")
            };
            let folder = if index % 3 == 0 {
                Some("Work/Rust".to_owned())
            } else if index % 3 == 1 {
                Some("alpha/async".to_owned())
            } else {
                None
            };
            let created = crate::service::create_snippet(
                &library,
                &crate::service::CreateOptions {
                    title: title.clone(),
                    folder,
                    language: "rust".to_owned(),
                    content: format!("fn item_{index}() {{}}\n"),
                    readme: (index % 4 == 0).then(|| format!("# {title}\n")),
                    note: (index % 5 == 0).then(|| format!("note {index}\n")),
                    ..crate::service::CreateOptions::default()
                },
            )
            .unwrap();
            expected_titles.push((created.folder, created.manifest.title, created.manifest.id));
        }

        let catalog = library.scan().unwrap();
        assert_eq!(catalog.snippets.len(), 24);
        expected_titles.sort_by(|left, right| {
            left.0
                .to_lowercase()
                .cmp(&right.0.to_lowercase())
                .then_with(|| left.1.to_lowercase().cmp(&right.1.to_lowercase()))
                .then_with(|| left.2.cmp(&right.2))
        });
        let actual_titles = catalog
            .snippets
            .iter()
            .map(|snippet| (snippet.folder.clone(), snippet.title.clone(), snippet.id))
            .collect::<Vec<_>>();
        assert_eq!(actual_titles, expected_titles);

        let report = crate::service::doctor(&library, false);
        assert!(report.ok, "errors: {:?}", report.errors);
        assert_eq!(report.checked, 24);
    }

    #[test]
    fn parallel_scan_ascii_path_and_deterministic_error() {
        let temporary = tempfile::tempdir().unwrap();
        let library = Library::init(&temporary.path().join("Ascii.sniplib"), None).unwrap();
        let mut packages = Vec::new();
        for index in 0..20 {
            let created = crate::service::create_snippet(
                &library,
                &crate::service::CreateOptions {
                    title: format!("Item-{:02}", 20 - index),
                    folder: Some(if index % 2 == 0 { "Alpha" } else { "beta" }.to_owned()),
                    language: "text".to_owned(),
                    content: format!("body {index}\n"),
                    ..crate::service::CreateOptions::default()
                },
            )
            .unwrap();
            packages.push(created.package_path);
        }

        let catalog = library.scan().unwrap();
        assert_eq!(catalog.snippets.len(), 20);
        // Verify sorted order by folder (case-insensitive) then title.
        assert_eq!(catalog.snippets[0].folder, "Alpha");
        assert_eq!(catalog.snippets[0].title, "Item-02");

        // Break two packages and verify the lowest sorted path's error is reported deterministically.
        packages.sort();
        std::fs::write(packages[1].join("snippet.toml"), "broken = [").unwrap();
        std::fs::write(packages[15].join("snippet.toml"), "broken = [").unwrap();
        let error = library.scan().unwrap_err();
        assert_eq!(error.kind, ErrorKind::Validation);
        assert!(
            error.message.contains(&packages[1].display().to_string()),
            "expected lowest-index package error {}, got {}",
            packages[1].display(),
            error.message
        );
    }

    #[cfg(unix)]
    #[test]
    fn load_snippet_rejects_readme_symlink_and_non_regular_managed_files() {
        use std::os::unix::fs::symlink;

        let temporary = tempfile::tempdir().unwrap();
        let library = Library::init(&temporary.path().join("Safe.sniplib"), None).unwrap();
        let snippet = crate::service::create_snippet(
            &library,
            &crate::service::CreateOptions {
                title: "Symlink test".to_owned(),
                language: "text".to_owned(),
                content: "hello\n".to_owned(),
                ..crate::service::CreateOptions::default()
            },
        )
        .unwrap();

        // Directory masquerading as README.md must be rejected as non-regular.
        let readme_path = snippet.package_path.join("README.md");
        std::fs::create_dir(&readme_path).unwrap();
        let error = library.load_snippet(&snippet.package_path).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Validation);
        std::fs::remove_dir(&readme_path).unwrap();

        // Symlinked README.md must be rejected.
        symlink("/etc/hosts", &readme_path).unwrap();
        let error = library.load_snippet(&snippet.package_path).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Validation);
        std::fs::remove_file(&readme_path).unwrap();

        // Directory masquerading as fragment file must be rejected.
        let content_path = &snippet.loaded_fragments[0].absolute_path;
        std::fs::remove_file(content_path).unwrap();
        std::fs::create_dir(content_path).unwrap();
        let error = library.load_snippet(&snippet.package_path).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Validation);
    }

    fn library() -> Library {
        Library {
            root: PathBuf::new(),
            manifest: LibraryManifest {
                format: FORMAT_NAME.to_owned(),
                schema_version: SCHEMA_VERSION,
                id: Uuid::nil(),
                name: String::new(),
                created_at: String::new(),
                extra: toml::Table::new(),
            },
            restored: Vec::new(),
        }
    }

    fn snippet(folder: &str, title: &str, package: &str) -> Snippet {
        let package_path = if folder.is_empty() {
            PathBuf::from("snippets").join(package)
        } else {
            PathBuf::from("snippets").join(folder).join(package)
        };
        Snippet {
            manifest: SnippetManifest {
                schema_version: 1,
                id: Uuid::nil(),
                title: title.to_owned(),
                tags: Vec::new(),
                pinned: false,
                locked: false,
                created_at: String::new(),
                source: None,
                remotes: Vec::new(),
                fragments: Vec::new(),
                extra: toml::Table::new(),
            },
            readme: None,
            folder: folder.to_owned(),
            package_path,
            modified_at: None,
            fingerprint: Fingerprint(String::new()),
            loaded_fragments: Vec::new(),
        }
    }
}

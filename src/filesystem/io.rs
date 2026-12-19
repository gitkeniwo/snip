use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use crate::domain::{FragmentManifest, SCHEMA_VERSION, SnippetManifest, UPDATE_RULE_VALUES};
use crate::error::{Result, SnipError};

use super::paths::{normalize_tags, resolve_managed_path};

pub fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| SnipError::validation(format!("path has no parent: {}", path.display())))?;
    fs::create_dir_all(parent)
        .map_err(|error| SnipError::io(format!("cannot create {}: {error}", parent.display())))?;
    let permissions = fs::metadata(path).ok().map(|value| value.permissions());
    let mut temp = NamedTempFile::new_in(parent).map_err(|error| {
        SnipError::io(format!(
            "cannot create temporary file in {}: {error}",
            parent.display()
        ))
    })?;
    temp.write_all(data).map_err(|error| {
        SnipError::io(format!(
            "cannot write temporary file for {}: {error}",
            path.display()
        ))
    })?;
    temp.as_file().sync_all().map_err(|error| {
        SnipError::io(format!(
            "cannot sync temporary file for {}: {error}",
            path.display()
        ))
    })?;
    if let Some(permissions) = permissions {
        temp.as_file()
            .set_permissions(permissions)
            .map_err(|error| {
                SnipError::io(format!(
                    "cannot preserve permissions for {}: {error}",
                    path.display()
                ))
            })?;
    }
    temp.persist(path).map_err(|error| {
        SnipError::io(format!(
            "cannot replace {}: {}",
            path.display(),
            error.error
        ))
    })?;
    if let Ok(directory) = File::open(parent) {
        let _ = directory.sync_all();
    }
    Ok(())
}

pub fn write_snippet_manifest(path: &Path, manifest: &SnippetManifest) -> Result<()> {
    validate_snippet_manifest(manifest, path)?;
    validate_snippet_metadata(manifest, path)?;
    let data = toml::to_string_pretty(manifest)?;
    atomic_write(path, data.as_bytes())
}

pub(crate) fn validate_schema(version: u32, path: &Path) -> Result<()> {
    if version > SCHEMA_VERSION {
        return Err(SnipError::validation(format!(
            "{} uses schema version {version}, but this snip supports up to {SCHEMA_VERSION}",
            path.display()
        )));
    }
    if version == 0 {
        return Err(SnipError::validation(format!(
            "{} has invalid schema version 0",
            path.display()
        )));
    }
    Ok(())
}

pub(crate) struct ValidatedManifest {
    pub(crate) tags: Vec<String>,
    pub(crate) fragment_paths: Vec<(PathBuf, Option<PathBuf>)>,
}

pub(crate) fn validate_snippet_manifest(manifest: &SnippetManifest, path: &Path) -> Result<()> {
    let package = path.parent().unwrap_or_else(|| Path::new("."));
    validate_and_resolve_snippet_manifest(manifest, path, package).map(|_| ())
}

pub(crate) fn validate_and_resolve_snippet_manifest(
    manifest: &SnippetManifest,
    manifest_path: &Path,
    package_path: &Path,
) -> Result<ValidatedManifest> {
    validate_schema(manifest.schema_version, manifest_path)?;
    if manifest.title.trim().is_empty() {
        return Err(SnipError::validation(format!(
            "{} has an empty title",
            manifest_path.display()
        )));
    }
    if manifest.fragments.is_empty() {
        return Err(SnipError::validation(format!(
            "{} must contain at least one fragment",
            manifest_path.display()
        )));
    }
    let tags = normalize_tags(&manifest.tags)?;
    let mut fragment_paths = Vec::with_capacity(manifest.fragments.len());
    for fragment in &manifest.fragments {
        fragment_paths.push(validate_and_resolve_fragment(
            fragment,
            manifest_path,
            package_path,
        )?);
    }
    Ok(ValidatedManifest {
        tags,
        fragment_paths,
    })
}

/// Semantic checks added after schema v1 libraries already existed.
///
/// Reads stay tolerant so one hand-edited metadata value does not hide an
/// otherwise usable library. Writers call this before persisting a manifest,
/// and `doctor` reports violations in existing libraries.
pub(crate) fn validate_snippet_metadata(manifest: &SnippetManifest, path: &Path) -> Result<()> {
    validate_rfc3339(&manifest.created_at, "created_at", path)?;
    if let Some(source) = &manifest.source {
        if source.kind.trim().is_empty() {
            return Err(SnipError::validation(format!(
                "{} has source metadata with an empty kind",
                path.display()
            )));
        }
        if let Some(modified_at) = &source.modified_at {
            validate_rfc3339(modified_at, "source.modified_at", path)?;
        }
    }
    let mut remote_kinds = std::collections::HashSet::new();
    for remote in &manifest.remotes {
        let kind = remote.kind.trim();
        if kind.is_empty() {
            return Err(SnipError::validation(format!(
                "{} has a remote with an empty kind",
                path.display()
            )));
        }
        if !remote_kinds.insert(kind) {
            return Err(SnipError::validation(format!(
                "{} has duplicate remote kind {kind:?}",
                path.display()
            )));
        }
        for (field, value) in [
            ("host", remote.host.as_str()),
            ("id", remote.id.as_str()),
            ("url", remote.url.as_str()),
        ] {
            if value.trim().is_empty() {
                return Err(SnipError::validation(format!(
                    "{} has a remote with an empty {field}",
                    path.display()
                )));
            }
        }
        if let Some(pushed_at) = &remote.pushed_at {
            validate_rfc3339(pushed_at, "remotes.pushed_at", path)?;
        }
        let mut filenames = std::collections::HashSet::new();
        for filename in &remote.files {
            if filename.trim().is_empty() || !filenames.insert(filename) {
                return Err(SnipError::validation(format!(
                    "{} has an empty or duplicate remote filename",
                    path.display()
                )));
            }
        }
        if let Some(digest) = &remote.pushed_digest
            && !is_blake3_hex(digest)
        {
            return Err(SnipError::validation(format!(
                "{} has an invalid remote pushed_digest",
                path.display()
            )));
        }
    }
    validate_subscriptions(manifest, path)
}

fn validate_subscriptions(manifest: &SnippetManifest, path: &Path) -> Result<()> {
    let invalid = |reason: &str| {
        Err(SnipError::validation(format!(
            "{} {reason}",
            path.display()
        )))
    };
    let mut records = manifest
        .fragments
        .iter()
        .filter_map(|fragment| fragment.subscription.as_ref());
    let Some(record) = records.next() else {
        return Ok(());
    };
    if records.next().is_some() {
        return invalid("has more than one subscribed fragment");
    }
    if manifest
        .remotes
        .iter()
        .any(|remote| remote.kind.trim() == "gist")
    {
        return invalid("has both a subscription and a gist remote");
    }
    if !record
        .url
        .strip_prefix("https://")
        .is_some_and(|rest| !rest.trim().is_empty())
    {
        return invalid("has a subscription whose url is not a non-empty https:// URL");
    }
    if !is_blake3_hex(&record.digest) {
        return invalid("has an invalid subscription digest");
    }
    if let Some(update) = &record.update
        && record.rule().is_none()
    {
        return invalid(&format!(
            "has unknown subscription update {update:?}; expected {UPDATE_RULE_VALUES}"
        ));
    }
    Ok(())
}

fn is_blake3_hex(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

pub(crate) fn validate_rfc3339(value: &str, field: &str, path: &Path) -> Result<()> {
    OffsetDateTime::parse(value, &Rfc3339).map_err(|error| {
        SnipError::validation(format!(
            "{} has invalid RFC 3339 {field} {value:?}: {error}",
            path.display()
        ))
    })?;
    Ok(())
}

fn validate_and_resolve_fragment(
    fragment: &FragmentManifest,
    manifest_path: &Path,
    package_path: &Path,
) -> Result<(PathBuf, Option<PathBuf>)> {
    if fragment.title.trim().is_empty() {
        return Err(SnipError::validation(format!(
            "{} has a fragment with an empty title",
            manifest_path.display()
        )));
    }
    if fragment.language.trim().is_empty() {
        return Err(SnipError::validation(format!(
            "{} has a fragment with an empty language",
            manifest_path.display()
        )));
    }
    let content_path = resolve_managed_path(package_path, &fragment.file)?;
    let note_path = fragment
        .note
        .as_deref()
        .map(|note| resolve_managed_path(package_path, note))
        .transpose()?;
    Ok((content_path, note_path))
}

/// Reads a regular file and its metadata using a single `open` + `fstat`.
///
/// Callers must have already verified that no symlinks exist anywhere under the
/// containing package tree (via `reject_symlinks_recursive`) and that `path` is
/// a lexically safe relative path inside the package.
pub(crate) fn read_regular_file_with_metadata(path: &Path) -> Result<(Vec<u8>, fs::Metadata)> {
    let mut file = File::open(path).map_err(|error| {
        SnipError::validation(format!("cannot read {}: {error}", path.display()))
    })?;
    read_opened_regular_file(path, &mut file)
}

/// Optional variant of [`read_regular_file_with_metadata`] that returns `Ok(None)`
/// on `NotFound` without a separate `exists()` syscall.
pub(crate) fn read_optional_regular_file_with_metadata(
    path: &Path,
) -> Result<Option<(Vec<u8>, fs::Metadata)>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(SnipError::validation(format!(
                "cannot read {}: {error}",
                path.display()
            )));
        }
    };
    read_opened_regular_file(path, &mut file).map(Some)
}

fn read_opened_regular_file(path: &Path, file: &mut File) -> Result<(Vec<u8>, fs::Metadata)> {
    let metadata = file.metadata().map_err(|error| {
        SnipError::validation(format!("cannot inspect {}: {error}", path.display()))
    })?;
    if !metadata.is_file() {
        return Err(SnipError::validation(format!(
            "managed file is not a regular file: {}",
            path.display()
        )));
    }
    let capacity = usize::try_from(metadata.len()).unwrap_or(0);
    let mut bytes = Vec::with_capacity(capacity.saturating_add(1));
    file.read_to_end(&mut bytes).map_err(|error| {
        SnipError::validation(format!("cannot read {}: {error}", path.display()))
    })?;
    Ok((bytes, metadata))
}

pub(crate) fn reject_symlink(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        SnipError::validation(format!("cannot inspect {}: {error}", path.display()))
    })?;
    if metadata.file_type().is_symlink() {
        return Err(SnipError::validation(format!(
            "symbolic links are not allowed in managed paths: {}",
            path.display()
        )));
    }
    Ok(())
}

pub(crate) fn reject_symlinks_recursive(path: &Path) -> Result<()> {
    visit_dirs_reject_symlinks(path, &mut |_, _| {})
}

pub(crate) fn collect_package_dirs_and_reject_symlinks(
    path: &Path,
) -> Result<Vec<(String, crate::cache::FsStat)>> {
    let mut dirs = Vec::new();
    visit_dirs_reject_symlinks(path, &mut |rel, metadata| {
        dirs.push((rel, crate::cache::FsStat::from_metadata(metadata)));
    })?;
    dirs.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(dirs)
}

fn visit_dirs_reject_symlinks(
    path: &Path,
    on_dir: &mut impl FnMut(String, &fs::Metadata),
) -> Result<()> {
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        SnipError::validation(format!("cannot inspect {}: {error}", path.display()))
    })?;
    if metadata.file_type().is_symlink() {
        return Err(SnipError::validation(format!(
            "symbolic links are not allowed in managed paths: {}",
            path.display()
        )));
    }
    if !metadata.is_dir() {
        return Ok(());
    }
    on_dir(String::new(), &metadata);
    visit_dirs_below(path, "", on_dir)
}

fn visit_dirs_below(
    path: &Path,
    rel_prefix: &str,
    on_dir: &mut impl FnMut(String, &fs::Metadata),
) -> Result<()> {
    for entry in fs::read_dir(path).map_err(|error| {
        SnipError::validation(format!("cannot enumerate {}: {error}", path.display()))
    })? {
        let entry = entry.map_err(|error| {
            SnipError::validation(format!("cannot enumerate {}: {error}", path.display()))
        })?;
        let file_type = entry.file_type().map_err(|error| {
            SnipError::validation(format!(
                "cannot inspect {}: {error}",
                entry.path().display()
            ))
        })?;
        if file_type.is_symlink() {
            return Err(SnipError::validation(format!(
                "symbolic links are not allowed in managed paths: {}",
                entry.path().display()
            )));
        }
        if file_type.is_dir() {
            let sub_path = entry.path();
            let sub_meta = entry.metadata().map_err(|error| {
                SnipError::validation(format!("cannot inspect {}: {error}", sub_path.display()))
            })?;
            if sub_meta.file_type().is_symlink() {
                return Err(SnipError::validation(format!(
                    "symbolic links are not allowed in managed paths: {}",
                    sub_path.display()
                )));
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let rel = if rel_prefix.is_empty() {
                name.into_owned()
            } else {
                format!("{rel_prefix}/{name}")
            };
            on_dir(rel.clone(), &sub_meta);
            visit_dirs_below(&sub_path, &rel, on_dir)?;
        }
    }
    Ok(())
}

pub(crate) fn hash_entry(hasher: &mut blake3::Hasher, name: &str, data: &[u8]) {
    hasher.update(&(name.len() as u64).to_le_bytes());
    hasher.update(name.as_bytes());
    hasher.update(&(data.len() as u64).to_le_bytes());
    hasher.update(data);
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIGEST: &str = "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262";

    fn manifest(subscriptions: &[String], remote: bool) -> SnippetManifest {
        let mut text = String::from(
            "schema_version = 1\nid = \"a5792745-36aa-36ea-9966-f301ff14f3f0\"\n\
             title = \"T\"\ncreated_at = \"2026-03-15T10:20:00Z\"\n",
        );
        if remote {
            text.push_str(
                "[[remotes]]\nkind = \"gist\"\nhost = \"github.com\"\nid = \"a\"\nurl = \"u\"\n",
            );
        }
        for (index, subscription) in subscriptions.iter().enumerate() {
            text.push_str(&format!(
                "[[fragments]]\nid = \"f22e0f61-ef44-4021-9380-5ec4842b80b{index}\"\n\
                 title = \"F\"\nlanguage = \"text\"\nfile = \"fragments/{index}\"\n\
                 [fragments.subscription]\n{subscription}\n"
            ));
        }
        toml::from_str(&text).unwrap()
    }

    fn record(url: &str, digest: &str, rest: &str) -> String {
        format!("url = {url:?}\ndigest = {digest:?}\n{rest}")
    }

    fn check(subscriptions: &[String], remote: bool) -> std::result::Result<(), String> {
        validate_snippet_metadata(&manifest(subscriptions, remote), Path::new("snippet.toml"))
            .map_err(|error| error.message)
    }

    #[test]
    fn subscription_metadata_is_validated() {
        let url = "https://example.com/a";
        let valid = record(url, DIGEST, "");
        check(std::slice::from_ref(&valid), false).unwrap();
        for rule in ["manual", "check", "apply"] {
            check(&[record(url, DIGEST, &format!("update = {rule:?}"))], false).unwrap();
        }

        for url in [
            "",
            "https://",
            "https://  ",
            "http://example.com/a",
            "file:///a",
        ] {
            let error = check(&[record(url, DIGEST, "")], false).unwrap_err();
            assert!(error.contains("https:// URL"), "{url:?}: {error}");
        }
        for digest in ["", &DIGEST[1..], &DIGEST.to_uppercase(), &"g".repeat(64)] {
            let error = check(&[record(url, digest, "")], false).unwrap_err();
            assert!(error.contains("digest"), "{digest:?}: {error}");
        }
        let error = check(&[record(url, DIGEST, "update = \"hourly\"")], false).unwrap_err();
        assert!(error.contains("\"hourly\""), "{error}");
        let error = check(&[valid.clone(), valid.clone()], false).unwrap_err();
        assert!(error.contains("more than one"), "{error}");
        let error = check(&[valid], true).unwrap_err();
        assert!(error.contains("gist"), "{error}");
    }
}

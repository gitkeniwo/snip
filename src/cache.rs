use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use uuid::Uuid;

use crate::domain::{
    BriefSearch, CatalogSnapshot, Fingerprint, Fragment, FragmentManifest, MetadataCatalog,
    RemoteRecord, Snippet, SnippetManifest, SnippetMeta, SourceMetadata, SubscriptionRecord,
    build_sorted_ids, citation_prefix_from_neighbors,
};
use crate::error::{Result, SnipError};
use crate::filesystem::Library;
use crate::filesystem::paths::path_to_slashes;
use crate::filesystem::scan::{SNIPPET_MANIFEST, sort_snippet_entries, walk_snippets_with_stats};
use crate::search::{SearchQuery, search_brief_candidates};

const CACHE_DIR_REL: &str = ".snip/cache";
const CACHE_FILE_NAME: &str = "catalog.v1.bin";
const MAGIC: [u8; 10] = *b"SNIPCACHE\0";
const CACHE_VERSION: u32 = 2;
const HEADER_LEN: usize = 10 + 4 + 8 + 4 + (8 + 8 + 32) * 3; // 170 bytes

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct FsStat {
    pub(crate) mtime_secs: i64,
    pub(crate) mtime_nanos: u32,
    pub(crate) size: u64,
    pub(crate) ctime_secs: i64,
    pub(crate) ctime_nanos: u32,
    pub(crate) ino: u64,
}

impl FsStat {
    pub(crate) fn from_metadata(metadata: &fs::Metadata) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Self {
                mtime_secs: metadata.mtime(),
                mtime_nanos: u32::try_from(metadata.mtime_nsec()).unwrap_or(0),
                size: metadata.size(),
                ctime_secs: metadata.ctime(),
                ctime_nanos: u32::try_from(metadata.ctime_nsec()).unwrap_or(0),
                ino: metadata.ino(),
            }
        }
        #[cfg(not(unix))]
        {
            let (mtime_secs, mtime_nanos) = metadata
                .modified()
                .ok()
                .map(system_time_to_secs_nanos)
                .unwrap_or((0, 0));
            Self {
                mtime_secs,
                mtime_nanos,
                size: metadata.len(),
                ctime_secs: 0,
                ctime_nanos: 0,
                ino: 0,
            }
        }
    }

    pub(crate) fn is_racy(&self, cache_written_secs: i64, cache_written_nanos: u32) -> bool {
        if is_timestamp_racy(
            self.mtime_secs,
            self.mtime_nanos,
            cache_written_secs,
            cache_written_nanos,
        ) {
            return true;
        }
        #[cfg(unix)]
        if self.ctime_secs != 0
            && is_timestamp_racy(
                self.ctime_secs,
                self.ctime_nanos,
                cache_written_secs,
                cache_written_nanos,
            )
        {
            return true;
        }
        false
    }
}

fn is_timestamp_racy(secs: i64, nanos: u32, cache_secs: i64, cache_nanos: u32) -> bool {
    if nanos == 0 || cache_nanos == 0 {
        secs >= cache_secs
    } else {
        (secs, nanos) >= (cache_secs, cache_nanos)
    }
}

fn system_time_to_secs_nanos(time: SystemTime) -> (i64, u32) {
    match time.duration_since(UNIX_EPOCH) {
        Ok(duration) => (
            i64::try_from(duration.as_secs()).unwrap_or(i64::MAX),
            duration.subsec_nanos(),
        ),
        Err(error) => {
            let duration = error.duration();
            let secs = i64::try_from(duration.as_secs()).unwrap_or(i64::MAX);
            let nanos = duration.subsec_nanos();
            if nanos == 0 {
                (-secs, 0)
            } else {
                (-secs - 1, 1_000_000_000 - nanos)
            }
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct PackageStats {
    pub(crate) rel_path: String,
    pub(crate) pkg_dirs: Vec<(String, FsStat)>,
    pub(crate) managed_files: Vec<(String, FsStat)>,
    pub(crate) fingerprint_bytes: [u8; 32],
}

#[derive(Clone, Debug)]
pub(crate) struct CachedPackageMeta {
    pub(crate) rel_path: String,
    pub(crate) folder: String,
    pub(crate) pkg_dirs: Vec<(String, FsStat)>,
    pub(crate) managed_files: Vec<(String, FsStat)>,
    pub(crate) manifest: SnippetManifest,
    pub(crate) modified_at: Option<String>,
    pub(crate) fingerprint_bytes: [u8; 32],
    pub(crate) fingerprint: String,
    pub(crate) content_bytes: usize,
    pub(crate) has_readme: bool,
    pub(crate) content_blob_offset: u64,
    pub(crate) content_blob_len: u64,
}

#[derive(Clone, Debug)]
pub(crate) struct CachedMeta {
    pub(crate) library_id: Uuid,
    pub(crate) tags_stat: Option<FsStat>,
    pub(crate) registered_tags: Vec<String>,
    pub(crate) watched_dirs: Vec<(String, FsStat)>,
    pub(crate) folders: Vec<String>,
    pub(crate) tags: Vec<String>,
    pub(crate) packages: Vec<CachedPackageMeta>,
}

#[derive(Debug)]
pub(crate) struct ValidatedMetadataCache {
    #[allow(dead_code)]
    pub(crate) cache_path: PathBuf,
    pub(crate) cache_written_secs: i64,
    pub(crate) cache_written_nanos: u32,
    pub(crate) trigram_offset: u64,
    pub(crate) trigram_len: u64,
    pub(crate) trigram_hash: [u8; 32],
    pub(crate) content_offset: u64,
    pub(crate) content_len: u64,
    #[allow(dead_code)]
    pub(crate) content_hash: [u8; 32],
    pub(crate) meta: CachedMeta,
}

#[derive(Clone, Debug)]
struct CacheHeader {
    cache_written_secs: i64,
    cache_written_nanos: u32,
    meta_offset: u64,
    meta_len: u64,
    meta_hash: [u8; 32],
    trigram_offset: u64,
    trigram_len: u64,
    trigram_hash: [u8; 32],
    content_offset: u64,
    content_len: u64,
    content_hash: [u8; 32],
}

impl CacheHeader {
    fn encode(&self) -> [u8; HEADER_LEN] {
        let mut out = Vec::with_capacity(HEADER_LEN);
        out.extend_from_slice(&MAGIC);
        out.extend_from_slice(&CACHE_VERSION.to_le_bytes());
        out.extend_from_slice(&self.cache_written_secs.to_le_bytes());
        out.extend_from_slice(&self.cache_written_nanos.to_le_bytes());
        out.extend_from_slice(&self.meta_offset.to_le_bytes());
        out.extend_from_slice(&self.meta_len.to_le_bytes());
        out.extend_from_slice(&self.meta_hash);
        out.extend_from_slice(&self.trigram_offset.to_le_bytes());
        out.extend_from_slice(&self.trigram_len.to_le_bytes());
        out.extend_from_slice(&self.trigram_hash);
        out.extend_from_slice(&self.content_offset.to_le_bytes());
        out.extend_from_slice(&self.content_len.to_le_bytes());
        out.extend_from_slice(&self.content_hash);
        out.try_into().expect("header length is exact")
    }

    fn decode(bytes: &[u8], file_len: u64) -> Option<Self> {
        let mut reader = Reader::new(bytes.get(..HEADER_LEN)?);
        if reader.read_slice(MAGIC.len())? != MAGIC {
            return None;
        }
        if reader.read_u32()? != CACHE_VERSION {
            return None;
        }
        let cache_written_secs = reader.read_i64()?;
        let cache_written_nanos = reader.read_u32()?;
        let meta_offset = reader.read_u64()?;
        let meta_len = reader.read_u64()?;
        let meta_hash = reader.read_array32()?;
        let trigram_offset = reader.read_u64()?;
        let trigram_len = reader.read_u64()?;
        let trigram_hash = reader.read_array32()?;
        let content_offset = reader.read_u64()?;
        let content_len = reader.read_u64()?;
        let content_hash = reader.read_array32()?;

        if !valid_section_range(meta_offset, meta_len, file_len)
            || !valid_section_range(trigram_offset, trigram_len, file_len)
            || !valid_section_range(content_offset, content_len, file_len)
        {
            return None;
        }

        Some(Self {
            cache_written_secs,
            cache_written_nanos,
            meta_offset,
            meta_len,
            meta_hash,
            trigram_offset,
            trigram_len,
            trigram_hash,
            content_offset,
            content_len,
            content_hash,
        })
    }
}

fn valid_section_range(offset: u64, len: u64, file_len: u64) -> bool {
    offset >= HEADER_LEN as u64 && offset.checked_add(len).is_some_and(|end| end <= file_len)
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct TrigramIndex {
    signature: u64,
    entries: Vec<(u32, u32, u32)>,
    postings: Vec<u32>,
    non_ascii_snippets: Vec<u32>,
}

impl TrigramIndex {
    pub(crate) fn build(snippets: &[Snippet]) -> Self {
        let signature = snippets_signature(snippets);
        let mut pairs: Vec<u64> = Vec::new();
        let mut per_snippet: Vec<u32> = Vec::new();
        let mut non_ascii_snippets: Vec<u32> = Vec::new();

        for (index, snippet) in snippets.iter().enumerate() {
            let Ok(idx) = u32::try_from(index) else {
                break;
            };
            per_snippet.clear();
            let mut has_non_ascii = false;
            collect_ascii_trigrams(
                snippet.title.as_bytes(),
                &mut per_snippet,
                &mut has_non_ascii,
            );
            for tag in &snippet.tags {
                collect_ascii_trigrams(tag.as_bytes(), &mut per_snippet, &mut has_non_ascii);
            }
            if let Some(readme) = &snippet.readme {
                collect_ascii_trigrams(readme.as_bytes(), &mut per_snippet, &mut has_non_ascii);
            }
            for fragment in &snippet.loaded_fragments {
                collect_ascii_trigrams(
                    fragment.content.as_bytes(),
                    &mut per_snippet,
                    &mut has_non_ascii,
                );
                if let Some(note) = &fragment.note_content {
                    collect_ascii_trigrams(note.as_bytes(), &mut per_snippet, &mut has_non_ascii);
                }
            }
            if has_non_ascii {
                non_ascii_snippets.push(idx);
            }
            per_snippet.sort_unstable();
            per_snippet.dedup();
            let idx_u64 = u64::from(idx);
            pairs.reserve(per_snippet.len());
            for &trigram in &per_snippet {
                pairs.push((u64::from(trigram) << 32) | idx_u64);
            }
        }

        pairs.sort_unstable();
        let mut entries = Vec::new();
        let mut postings = Vec::with_capacity(pairs.len());
        let mut cursor = 0usize;
        while cursor < pairs.len() {
            let trigram = (pairs[cursor] >> 32) as u32;
            let start = postings.len() as u32;
            while cursor < pairs.len() && ((pairs[cursor] >> 32) as u32) == trigram {
                postings.push(pairs[cursor] as u32);
                cursor += 1;
            }
            let len = postings.len() as u32 - start;
            entries.push((trigram, start, len));
        }

        Self {
            signature,
            entries,
            postings,
            non_ascii_snippets,
        }
    }

    pub(crate) fn matches_snippets(&self, snippets: &[Snippet]) -> bool {
        self.signature == snippets_signature(snippets)
    }

    pub(crate) fn matches_packages(&self, packages: &[CachedPackageMeta]) -> bool {
        self.signature == packages_signature(packages)
    }

    pub(crate) fn non_ascii_indices(&self) -> Vec<usize> {
        self.non_ascii_snippets
            .iter()
            .map(|&idx| idx as usize)
            .collect()
    }

    pub(crate) fn candidates(&self, ascii_needle_lower: &[u8]) -> Option<Vec<usize>> {
        if ascii_needle_lower.len() < 3
            || ascii_needle_lower
                .iter()
                .any(|&byte| byte >= 0x80 || byte == b'\n' || byte == b'\r')
        {
            return None;
        }

        let mut query_trigrams = Vec::with_capacity(ascii_needle_lower.len() - 2);
        for window in ascii_needle_lower.windows(3) {
            let packed = (u32::from(window[0].to_ascii_lowercase()) << 16)
                | (u32::from(window[1].to_ascii_lowercase()) << 8)
                | u32::from(window[2].to_ascii_lowercase());
            query_trigrams.push(packed);
        }
        query_trigrams.sort_unstable();
        query_trigrams.dedup();

        let mut lists: Vec<&[u32]> = Vec::with_capacity(query_trigrams.len());
        for trigram in query_trigrams {
            let Ok(pos) = self.entries.binary_search_by_key(&trigram, |entry| entry.0) else {
                return Some(self.non_ascii_indices());
            };
            let (_, start, len) = self.entries[pos];
            let start = start as usize;
            let end = start + len as usize;
            lists.push(&self.postings[start..end]);
        }
        if lists.is_empty() {
            return None;
        }

        lists.sort_unstable_by_key(|list| list.len());
        let mut intersected = lists[0].to_vec();
        for list in &lists[1..] {
            if intersected.is_empty() {
                break;
            }
            intersect_sorted_in_place(&mut intersected, list);
        }

        if self.non_ascii_snippets.is_empty() {
            return Some(intersected.into_iter().map(|idx| idx as usize).collect());
        }
        Some(union_sorted_to_usize(
            &intersected,
            &self.non_ascii_snippets,
        ))
    }

    fn encode(&self) -> Option<Vec<u8>> {
        let entry_count = u32::try_from(self.entries.len()).ok()?;
        let postings_count = u32::try_from(self.postings.len()).ok()?;
        let non_ascii_count = u32::try_from(self.non_ascii_snippets.len()).ok()?;
        let byte_len = 20usize
            .checked_add(self.entries.len().checked_mul(12)?)?
            .checked_add(self.postings.len().checked_mul(4)?)?
            .checked_add(self.non_ascii_snippets.len().checked_mul(4)?)?;
        let mut writer = Writer::with_capacity(byte_len);
        writer.write_u64(self.signature);
        writer.write_u32(entry_count);
        writer.write_u32(postings_count);
        writer.write_u32(non_ascii_count);
        for &(trigram, start, len) in &self.entries {
            writer.write_u32(trigram);
            writer.write_u32(start);
            writer.write_u32(len);
        }
        for &idx in &self.postings {
            writer.write_u32(idx);
        }
        for &idx in &self.non_ascii_snippets {
            writer.write_u32(idx);
        }
        Some(writer.into_inner())
    }

    fn decode(bytes: &[u8], num_snippets: usize) -> Option<Self> {
        let mut reader = Reader::new(bytes);
        let signature = reader.read_u64()?;
        let entry_count = usize::try_from(reader.read_u32()?).ok()?;
        let postings_count = usize::try_from(reader.read_u32()?).ok()?;
        let non_ascii_count = usize::try_from(reader.read_u32()?).ok()?;

        let expected_bytes = entry_count
            .checked_mul(12)?
            .checked_add(postings_count.checked_mul(4)?)?
            .checked_add(non_ascii_count.checked_mul(4)?)?;
        if reader.remaining() != expected_bytes {
            return None;
        }

        let mut entries = Vec::with_capacity(entry_count);
        let mut prev_trigram: Option<u32> = None;
        for _ in 0..entry_count {
            let trigram = reader.read_u32()?;
            let start = reader.read_u32()?;
            let len = reader.read_u32()?;
            if let Some(prev) = prev_trigram
                && trigram <= prev
            {
                return None;
            }
            prev_trigram = Some(trigram);
            let end = usize::try_from(start)
                .ok()?
                .checked_add(usize::try_from(len).ok()?)?;
            if end > postings_count || len == 0 {
                return None;
            }
            entries.push((trigram, start, len));
        }

        let mut postings = Vec::with_capacity(postings_count);
        for _ in 0..postings_count {
            let idx = reader.read_u32()?;
            if usize::try_from(idx).ok()? >= num_snippets {
                return None;
            }
            postings.push(idx);
        }
        for &(_, start, len) in &entries {
            let slice = &postings[start as usize..(start + len) as usize];
            if slice.windows(2).any(|pair| pair[0] >= pair[1]) {
                return None;
            }
        }

        let mut non_ascii_snippets = Vec::with_capacity(non_ascii_count);
        let mut prev_idx: Option<u32> = None;
        for _ in 0..non_ascii_count {
            let idx = reader.read_u32()?;
            if usize::try_from(idx).ok()? >= num_snippets {
                return None;
            }
            if let Some(prev) = prev_idx
                && idx <= prev
            {
                return None;
            }
            prev_idx = Some(idx);
            non_ascii_snippets.push(idx);
        }

        if reader.remaining() != 0 {
            return None;
        }
        Some(Self {
            signature,
            entries,
            postings,
            non_ascii_snippets,
        })
    }
}

fn mix64(mut x: u64) -> u64 {
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

fn snippet_signature_item(
    id: Uuid,
    title: &str,
    tags_len: usize,
    content_bytes: usize,
    fingerprint: &str,
) -> u64 {
    let id_u128 = id.as_u128();
    let mut h = mix64(id_u128 as u64) ^ mix64((id_u128 >> 64) as u64);
    h = mix64(h ^ (title.len() as u64));
    for &byte in title.as_bytes() {
        h = h.rotate_left(5).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ u64::from(byte);
    }
    h = mix64(h ^ (tags_len as u64));
    h = mix64(h ^ (content_bytes as u64));
    h = mix64(h ^ (fingerprint.len() as u64));
    for &byte in fingerprint.as_bytes().iter().take(16) {
        h = h.rotate_left(7) ^ u64::from(byte);
    }
    h
}

fn snippets_signature(snippets: &[Snippet]) -> u64 {
    let mut acc = mix64(snippets.len() as u64);
    for snippet in snippets {
        let h = snippet_signature_item(
            snippet.id,
            &snippet.title,
            snippet.tags.len(),
            snippet.content_bytes(),
            &snippet.fingerprint.0,
        );
        acc = mix64(acc.wrapping_add(h));
    }
    acc
}

fn packages_signature(packages: &[CachedPackageMeta]) -> u64 {
    let mut acc = mix64(packages.len() as u64);
    for pkg in packages {
        let h = snippet_signature_item(
            pkg.manifest.id,
            &pkg.manifest.title,
            pkg.manifest.tags.len(),
            pkg.content_bytes,
            &pkg.fingerprint,
        );
        acc = mix64(acc.wrapping_add(h));
    }
    acc
}

fn collect_ascii_trigrams(bytes: &[u8], out: &mut Vec<u32>, has_non_ascii: &mut bool) {
    let mut run_len = 0usize;
    let mut acc = 0u32;
    for &byte in bytes {
        if byte < 0x80 {
            if byte == b'\n' || byte == b'\r' {
                run_len = 0;
                acc = 0;
            } else {
                acc = ((acc << 8) | u32::from(byte.to_ascii_lowercase())) & 0x00FF_FFFF;
                run_len += 1;
                if run_len >= 3 {
                    out.push(acc);
                }
            }
        } else {
            *has_non_ascii = true;
            run_len = 0;
            acc = 0;
        }
    }
}

fn intersect_sorted_in_place(current: &mut Vec<u32>, other: &[u32]) {
    if other.len() > current.len().saturating_mul(8) {
        let mut lo = 0usize;
        current.retain(|&target| {
            let slice = &other[lo..];
            let pos = slice.partition_point(|&val| val < target);
            lo += pos;
            lo < other.len() && other[lo] == target
        });
        return;
    }

    let mut read = 0usize;
    let mut write = 0usize;
    let mut j = 0usize;
    while read < current.len() && j < other.len() {
        let left = current[read];
        let right = other[j];
        match left.cmp(&right) {
            std::cmp::Ordering::Less => read += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                current[write] = left;
                write += 1;
                read += 1;
                j += 1;
            }
        }
    }
    current.truncate(write);
}

fn union_sorted_to_usize(left: &[u32], right: &[u32]) -> Vec<usize> {
    let mut out = Vec::with_capacity(left.len() + right.len());
    let mut i = 0usize;
    let mut j = 0usize;
    while i < left.len() && j < right.len() {
        match left[i].cmp(&right[j]) {
            std::cmp::Ordering::Less => {
                out.push(left[i] as usize);
                i += 1;
            }
            std::cmp::Ordering::Greater => {
                out.push(right[j] as usize);
                j += 1;
            }
            std::cmp::Ordering::Equal => {
                out.push(left[i] as usize);
                i += 1;
                j += 1;
            }
        }
    }
    out.extend(left[i..].iter().map(|&idx| idx as usize));
    out.extend(right[j..].iter().map(|&idx| idx as usize));
    out
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PkgValidation {
    Clean,
    Dirty,
    RemovedOrMoved,
}

fn cache_dir_path(library: &Library) -> PathBuf {
    library.root().join(CACHE_DIR_REL)
}

fn cache_file_path(library: &Library) -> PathBuf {
    cache_dir_path(library).join(CACHE_FILE_NAME)
}

pub(crate) fn invalidate(library: &Library) {
    let _ = fs::remove_file(cache_file_path(library));
}

pub(crate) fn remove_if_corrupt(library: &Library) {
    let cache_path = cache_file_path(library);
    match fs::symlink_metadata(&cache_path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => invalidate(library),
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                invalidate(library);
            } else if metadata.is_dir() {
                let _ = fs::remove_dir_all(&cache_path);
            } else if !metadata.is_file() || !is_cache_file_valid(library, &cache_path) {
                invalidate(library);
            }
        }
    }
}

fn is_cache_file_valid(library: &Library, cache_path: &Path) -> bool {
    let Ok(mut file) = File::open(cache_path) else {
        return false;
    };
    let Ok(file_meta) = file.metadata() else {
        return false;
    };
    if !file_meta.is_file() {
        return false;
    }
    let capacity = usize::try_from(file_meta.len()).unwrap_or(0);
    let mut bytes = Vec::with_capacity(capacity);
    if file.read_to_end(&mut bytes).is_err() {
        return false;
    }
    let Some(header) = CacheHeader::decode(&bytes, bytes.len() as u64) else {
        return false;
    };
    let Some(meta_slice) = slice_section(&bytes, header.meta_offset, header.meta_len) else {
        return false;
    };
    let Some(trigram_slice) = slice_section(&bytes, header.trigram_offset, header.trigram_len)
    else {
        return false;
    };
    let Some(content_slice) = slice_section(&bytes, header.content_offset, header.content_len)
    else {
        return false;
    };
    if blake3::hash(meta_slice).as_bytes() != &header.meta_hash
        || blake3::hash(trigram_slice).as_bytes() != &header.trigram_hash
        || blake3::hash(content_slice).as_bytes() != &header.content_hash
    {
        return false;
    }
    let Some(meta) = CachedMeta::decode(meta_slice) else {
        return false;
    };
    if meta.library_id != library.manifest().id || meta.watched_dirs.is_empty() {
        return false;
    }
    let Some(trigrams) = TrigramIndex::decode(trigram_slice, meta.packages.len()) else {
        return false;
    };
    if !trigrams.matches_packages(&meta.packages) {
        return false;
    }
    meta.packages.iter().all(|pkg| {
        pkg.content_blob_offset
            .checked_add(pkg.content_blob_len)
            .is_some_and(|end| end <= header.content_len)
    })
}

pub(crate) fn load_metadata_only(library: &Library) -> Result<Option<ValidatedMetadataCache>> {
    Ok(load_metadata_only_with_file(library)?.map(|(cache, _)| cache))
}

fn load_metadata_only_with_file(
    library: &Library,
) -> Result<Option<(ValidatedMetadataCache, File)>> {
    let cache_dir = cache_dir_path(library);
    let Ok(dir_meta) = fs::symlink_metadata(&cache_dir) else {
        return Ok(None);
    };
    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
        return Ok(None);
    }
    let cache_path = cache_file_path(library);
    let Ok(link_meta) = fs::symlink_metadata(&cache_path) else {
        return Ok(None);
    };
    if link_meta.file_type().is_symlink() || !link_meta.is_file() {
        return Ok(None);
    }
    let Ok(mut file) = File::open(&cache_path) else {
        return Ok(None);
    };
    let Ok(file_meta) = file.metadata() else {
        return Ok(None);
    };
    if !file_meta.is_file() || file_meta.len() < HEADER_LEN as u64 {
        return Ok(None);
    }

    let mut header_buf = [0u8; HEADER_LEN];
    if file.read_exact(&mut header_buf).is_err() {
        return Ok(None);
    }
    let Some(header) = CacheHeader::decode(&header_buf, file_meta.len()) else {
        return Ok(None);
    };
    let Ok(meta_len) = usize::try_from(header.meta_len) else {
        return Ok(None);
    };
    if header.meta_offset != HEADER_LEN as u64
        && file.seek(SeekFrom::Start(header.meta_offset)).is_err()
    {
        return Ok(None);
    }
    let mut meta_bytes = vec![0u8; meta_len];
    if file.read_exact(&mut meta_bytes).is_err() {
        return Ok(None);
    }
    if blake3::hash(&meta_bytes).as_bytes() != &header.meta_hash {
        return Ok(None);
    }
    let Some(meta) = CachedMeta::decode(&meta_bytes) else {
        return Ok(None);
    };
    if meta.library_id != library.manifest().id || meta.watched_dirs.is_empty() {
        return Ok(None);
    }
    let snippets_dir = library.snippets_dir();
    if !are_watched_dirs_clean(
        &snippets_dir,
        &meta.watched_dirs,
        header.cache_written_secs,
        header.cache_written_nanos,
    ) {
        return Ok(None);
    }

    Ok(Some((
        ValidatedMetadataCache {
            cache_path,
            cache_written_secs: header.cache_written_secs,
            cache_written_nanos: header.cache_written_nanos,
            trigram_offset: header.trigram_offset,
            trigram_len: header.trigram_len,
            trigram_hash: header.trigram_hash,
            content_offset: header.content_offset,
            content_len: header.content_len,
            content_hash: header.content_hash,
            meta,
        },
        file,
    )))
}

pub(crate) fn load_validated_metadata(library: &Library) -> Result<Option<MetadataCatalog>> {
    let Some(validated) = load_metadata_only(library)? else {
        return Ok(None);
    };
    if !is_tags_stat_clean(
        library,
        &validated.meta.tags_stat,
        validated.cache_written_secs,
        validated.cache_written_nanos,
    ) {
        return Ok(None);
    }
    let snippets_dir = library.snippets_dir();
    let clean_flags = crate::parallel::map_parallel_infallible(&validated.meta.packages, |pkg| {
        validate_cached_package(
            &snippets_dir,
            pkg,
            validated.cache_written_secs,
            validated.cache_written_nanos,
        ) == PkgValidation::Clean
    });
    if !clean_flags.into_iter().all(|clean| clean) {
        return Ok(None);
    }

    let snippets = validated
        .meta
        .packages
        .into_iter()
        .map(|pkg| SnippetMeta {
            subscribed: pkg.manifest.subscribed_fragment().is_some(),
            id: pkg.manifest.id,
            title: pkg.manifest.title,
            folder: pkg.folder,
            tags: pkg.manifest.tags,
            pinned: pkg.manifest.pinned,
            locked: pkg.manifest.locked,
            created_at: pkg.manifest.created_at,
            modified_at: pkg.modified_at,
            fingerprint: Fingerprint(pkg.fingerprint),
            fragments: pkg.manifest.fragments.len(),
            content_bytes: pkg.content_bytes,
            package_path: join_slash_path(&snippets_dir, &pkg.rel_path),
        })
        .collect();

    Ok(Some(MetadataCatalog::new(
        library.manifest.clone(),
        library.root.clone(),
        snippets,
        validated.meta.folders,
        validated.meta.tags,
    )))
}

pub(crate) enum ResolveOneFast {
    Hit(Box<Snippet>, String),
    LiteralNotFound,
    Fallback,
}

pub(crate) fn resolve_one_fast(
    library: &Library,
    meta_cache: &ValidatedMetadataCache,
    selector: &str,
    check_manifests_on_miss: bool,
) -> Result<ResolveOneFast> {
    let snippets_dir = library.snippets_dir();
    let normalized_path = selector.trim_start_matches("snippets/").trim_matches('/');

    let path_matches = meta_cache
        .meta
        .packages
        .iter()
        .enumerate()
        .filter_map(|(idx, pkg)| (pkg.rel_path == normalized_path).then_some(idx))
        .collect::<Vec<_>>();
    if let [idx] = path_matches.as_slice() {
        return load_matched_package(library, &snippets_dir, &meta_cache.meta.packages, *idx);
    }

    let compact = selector.replace('-', "").to_lowercase();
    if compact.len() >= 8 && compact.chars().all(|ch| ch.is_ascii_hexdigit()) {
        let id_matches = meta_cache
            .meta
            .packages
            .iter()
            .enumerate()
            .filter_map(|(idx, pkg)| uuid_matches_prefix(pkg.manifest.id, &compact).then_some(idx))
            .collect::<Vec<_>>();
        return match id_matches.as_slice() {
            [idx] => load_matched_package(library, &snippets_dir, &meta_cache.meta.packages, *idx),
            _ => Ok(ResolveOneFast::Fallback),
        };
    }

    if !are_all_manifest_stats_clean(
        &snippets_dir,
        &meta_cache.meta.packages,
        meta_cache.cache_written_secs,
        meta_cache.cache_written_nanos,
    ) {
        return Ok(ResolveOneFast::Fallback);
    }

    let title_matches = meta_cache
        .meta
        .packages
        .iter()
        .enumerate()
        .filter_map(|(idx, pkg)| (pkg.manifest.title == selector).then_some(idx))
        .collect::<Vec<_>>();
    match title_matches.as_slice() {
        [idx] => load_matched_package(library, &snippets_dir, &meta_cache.meta.packages, *idx),
        [] => {
            for candidate in [selector, normalized_path] {
                if let Some((folder, title)) = candidate.rsplit_once('/') {
                    let folder_matches = meta_cache
                        .meta
                        .packages
                        .iter()
                        .enumerate()
                        .filter_map(|(idx, pkg)| {
                            (pkg.folder == folder && pkg.manifest.title == title).then_some(idx)
                        })
                        .collect::<Vec<_>>();
                    match folder_matches.as_slice() {
                        [] => continue,
                        [idx] => {
                            return load_matched_package(
                                library,
                                &snippets_dir,
                                &meta_cache.meta.packages,
                                *idx,
                            );
                        }
                        _ => return Ok(ResolveOneFast::Fallback),
                    }
                }
            }
            if check_manifests_on_miss {
                Ok(ResolveOneFast::LiteralNotFound)
            } else {
                Ok(ResolveOneFast::Fallback)
            }
        }
        _ => Ok(ResolveOneFast::Fallback),
    }
}

fn load_matched_package(
    library: &Library,
    snippets_dir: &Path,
    packages: &[CachedPackageMeta],
    idx: usize,
) -> Result<ResolveOneFast> {
    let pkg = &packages[idx];
    let pkg_path = join_slash_path(snippets_dir, &pkg.rel_path);
    match fs::symlink_metadata(&pkg_path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            // Let `load_snippet` emit the exact symlink validation error.
        }
        Ok(_) => {
            if let Err(error) = fs::symlink_metadata(pkg_path.join(SNIPPET_MANIFEST))
                && error.kind() == std::io::ErrorKind::NotFound
            {
                return Ok(ResolveOneFast::Fallback);
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ResolveOneFast::Fallback);
        }
        Err(_) => {}
    }
    let loaded = library.load_snippet(&pkg_path)?;
    if loaded.id != pkg.manifest.id {
        return Ok(ResolveOneFast::Fallback);
    }
    let citation = citation_prefix_for_meta(packages, loaded.id);
    Ok(ResolveOneFast::Hit(Box::new(loaded), citation))
}

fn uuid_matches_prefix(id: Uuid, compact_lower: &str) -> bool {
    let mut buf = [0u8; 32];
    id.simple()
        .encode_lower(&mut buf)
        .starts_with(compact_lower)
}

fn citation_prefix_for_meta(packages: &[CachedPackageMeta], id: Uuid) -> String {
    let own = id.as_u128();
    let mut pred: Option<u128> = None;
    let mut succ: Option<u128> = None;
    for pkg in packages {
        let other = pkg.manifest.id.as_u128();
        if other < own && pred.is_none_or(|best| other > best) {
            pred = Some(other);
        } else if other > own && succ.is_none_or(|best| other < best) {
            succ = Some(other);
        }
    }
    citation_prefix_from_neighbors(pred, succ, id)
}

fn are_all_manifest_stats_clean(
    snippets_dir: &Path,
    packages: &[CachedPackageMeta],
    cache_written_secs: i64,
    cache_written_nanos: u32,
) -> bool {
    let statuses = crate::parallel::map_parallel_infallible(packages, |pkg| {
        is_manifest_stat_clean(snippets_dir, pkg, cache_written_secs, cache_written_nanos)
    });
    statuses.into_iter().all(|clean| clean)
}

fn is_manifest_stat_clean(
    snippets_dir: &Path,
    pkg: &CachedPackageMeta,
    cache_written_secs: i64,
    cache_written_nanos: u32,
) -> bool {
    let Some((rel_file, cached_stat)) = pkg.managed_files.first() else {
        return false;
    };
    if rel_file != SNIPPET_MANIFEST {
        return false;
    }
    let manifest_path = join_slash_path(snippets_dir, &pkg.rel_path).join(SNIPPET_MANIFEST);
    let Ok(metadata) = fs::symlink_metadata(&manifest_path) else {
        return false;
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return false;
    }
    let stat = FsStat::from_metadata(&metadata);
    stat == *cached_stat && !stat.is_racy(cache_written_secs, cache_written_nanos)
}

pub(crate) fn search_brief_cached(
    library: &Library,
    query: &SearchQuery<'_>,
    limit: Option<usize>,
) -> Result<Option<BriefSearch>> {
    let Some(needle) = query.ascii_trigram_needle() else {
        return Ok(None);
    };
    let Some((validated, mut file)) = load_metadata_only_with_file(library)? else {
        return Ok(None);
    };
    if !is_tags_stat_clean(
        library,
        &validated.meta.tags_stat,
        validated.cache_written_secs,
        validated.cache_written_nanos,
    ) {
        return Ok(None);
    }
    let snippets_dir = library.snippets_dir();
    let clean_flags = crate::parallel::map_parallel_infallible(&validated.meta.packages, |pkg| {
        validate_cached_package(
            &snippets_dir,
            pkg,
            validated.cache_written_secs,
            validated.cache_written_nanos,
        ) == PkgValidation::Clean
    });
    if !clean_flags.into_iter().all(|clean| clean) {
        return Ok(None);
    }

    let Ok(trigram_len) = usize::try_from(validated.trigram_len) else {
        return Ok(None);
    };
    if file
        .seek(SeekFrom::Start(validated.trigram_offset))
        .is_err()
    {
        return Ok(None);
    }
    let mut trigram_bytes = vec![0u8; trigram_len];
    if file.read_exact(&mut trigram_bytes).is_err() {
        return Ok(None);
    }
    if blake3::hash(&trigram_bytes).as_bytes() != &validated.trigram_hash {
        return Ok(None);
    }
    let Some(trigrams) = TrigramIndex::decode(&trigram_bytes, validated.meta.packages.len()) else {
        return Ok(None);
    };
    if !trigrams.matches_packages(&validated.meta.packages) {
        return Ok(None);
    }

    let Some(raw_candidates) = trigrams.candidates(needle) else {
        return Ok(None);
    };
    let candidates = raw_candidates
        .into_iter()
        .filter(|&idx| {
            validated
                .meta
                .packages
                .get(idx)
                .is_some_and(|pkg| query.matches_filters(&pkg.folder, &pkg.manifest.tags))
        })
        .collect::<Vec<_>>();

    if candidates.is_empty() {
        return Ok(Some(BriefSearch {
            total: 0,
            results: Vec::new(),
        }));
    }

    if candidates.len() > validated.meta.packages.len() / 2 && candidates.len() > 128 {
        return Ok(None);
    }

    let mut candidate_snippets = Vec::with_capacity(candidates.len());
    let mut blob_buf = Vec::new();
    for idx in candidates {
        let pkg = &validated.meta.packages[idx];
        let Some(end) = pkg.content_blob_offset.checked_add(pkg.content_blob_len) else {
            return Ok(None);
        };
        if end > validated.content_len {
            return Ok(None);
        }
        let Some(abs_offset) = validated
            .content_offset
            .checked_add(pkg.content_blob_offset)
        else {
            return Ok(None);
        };
        let Ok(blob_len) = usize::try_from(pkg.content_blob_len) else {
            return Ok(None);
        };
        if file.seek(SeekFrom::Start(abs_offset)).is_err() {
            return Ok(None);
        }
        blob_buf.resize(blob_len, 0);
        if file.read_exact(&mut blob_buf).is_err() {
            return Ok(None);
        }
        let Some(snippet) = decode_snippet_from_blob(&snippets_dir, pkg, &blob_buf) else {
            return Ok(None);
        };
        if snippet.content_bytes() != pkg.content_bytes {
            return Ok(None);
        }
        candidate_snippets.push((idx, snippet));
    }

    let sorted_ids = build_sorted_ids(
        validated.meta.packages.iter().map(|pkg| pkg.manifest.id),
        validated.meta.packages.len(),
    );
    Ok(Some(search_brief_candidates(
        &candidate_snippets,
        &sorted_ids,
        query,
        limit,
    )))
}

pub(crate) fn load_full_catalog(library: &Library) -> Result<CatalogSnapshot> {
    if let Some((file_bytes, header, cached_meta)) = try_read_and_decode_meta(library) {
        let snippets_dir = library.snippets_dir();
        let tags_clean = is_tags_stat_clean(
            library,
            &cached_meta.tags_stat,
            header.cache_written_secs,
            header.cache_written_nanos,
        );
        let topology_clean = are_watched_dirs_clean(
            &snippets_dir,
            &cached_meta.watched_dirs,
            header.cache_written_secs,
            header.cache_written_nanos,
        );
        let validations = crate::parallel::map_parallel_infallible(&cached_meta.packages, |pkg| {
            validate_cached_package(
                &snippets_dir,
                pkg,
                header.cache_written_secs,
                header.cache_written_nanos,
            )
        });

        let trigram_slice = slice_section(&file_bytes, header.trigram_offset, header.trigram_len);
        let content_slice = slice_section(&file_bytes, header.content_offset, header.content_len);

        if tags_clean
            && topology_clean
            && validations
                .iter()
                .all(|&status| status == PkgValidation::Clean)
            && let (Some(trigram_slice), Some(content_slice)) = (trigram_slice, content_slice)
            && blake3::hash(trigram_slice).as_bytes() == &header.trigram_hash
            && blake3::hash(content_slice).as_bytes() == &header.content_hash
            && let Some(trigrams) = TrigramIndex::decode(trigram_slice, cached_meta.packages.len())
            && let Some(snippets) = cached_meta
                .packages
                .iter()
                .map(|pkg| decode_snippet_from_meta(&snippets_dir, pkg, content_slice))
                .collect::<Option<Vec<_>>>()
        {
            return Ok(CatalogSnapshot::new(
                library.manifest.clone(),
                library.root.clone(),
                snippets,
                cached_meta.folders,
                cached_meta.tags,
            )
            .with_trigrams(Arc::new(trigrams)));
        }

        if let Some(snapshot) = try_partial_reload(
            library,
            &file_bytes,
            &header,
            cached_meta,
            &validations,
            tags_clean,
            topology_clean,
        )? {
            return Ok(snapshot);
        }
    }

    cold_scan_and_cache(library)
}

fn try_read_and_decode_meta(library: &Library) -> Option<(Vec<u8>, CacheHeader, CachedMeta)> {
    let cache_dir = cache_dir_path(library);
    let dir_meta = fs::symlink_metadata(&cache_dir).ok()?;
    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
        return None;
    }
    let cache_path = cache_file_path(library);
    let link_meta = fs::symlink_metadata(&cache_path).ok()?;
    if link_meta.file_type().is_symlink() || !link_meta.is_file() {
        return None;
    }
    let mut file = File::open(&cache_path).ok()?;
    let file_meta = file.metadata().ok()?;
    if !file_meta.is_file() {
        return None;
    }
    let capacity = usize::try_from(file_meta.len()).unwrap_or(0);
    let mut bytes = Vec::with_capacity(capacity);
    file.read_to_end(&mut bytes).ok()?;

    let header = CacheHeader::decode(&bytes, bytes.len() as u64)?;
    let meta_slice = slice_section(&bytes, header.meta_offset, header.meta_len)?;
    if blake3::hash(meta_slice).as_bytes() != &header.meta_hash {
        return None;
    }
    let meta = CachedMeta::decode(meta_slice)?;
    if meta.library_id != library.manifest().id || meta.watched_dirs.is_empty() {
        return None;
    }
    Some((bytes, header, meta))
}

fn try_partial_reload(
    library: &Library,
    file_bytes: &[u8],
    header: &CacheHeader,
    cached_meta: CachedMeta,
    validations: &[PkgValidation],
    tags_clean: bool,
    topology_clean: bool,
) -> Result<Option<CatalogSnapshot>> {
    let snippets_dir = library.snippets_dir();
    let has_removed_or_moved = validations.contains(&PkgValidation::RemovedOrMoved);
    let walk_needed = !topology_clean || has_removed_or_moved;

    let (current_package_paths, current_folders, current_watched_dirs) = if walk_needed {
        let walked = walk_snippets_with_stats(&snippets_dir)?;
        (
            walked.package_paths,
            walked.folders.into_iter().collect(),
            walked.watched_dirs,
        )
    } else {
        let paths = cached_meta
            .packages
            .iter()
            .map(|pkg| join_slash_path(&snippets_dir, &pkg.rel_path))
            .collect();
        (paths, cached_meta.folders, cached_meta.watched_dirs)
    };

    let mut cached_by_rel = HashMap::with_capacity(cached_meta.packages.len());
    for (idx, pkg) in cached_meta.packages.iter().enumerate() {
        cached_by_rel.insert(pkg.rel_path.as_str(), idx);
    }

    let mut clean_indices: Vec<usize> = Vec::new();
    let mut reload_paths: Vec<PathBuf> = Vec::new();

    for pkg_path in &current_package_paths {
        let rel_path = pkg_path
            .strip_prefix(&snippets_dir)
            .map(path_to_slashes)
            .unwrap_or_default();
        if let Some(&cache_idx) = cached_by_rel.get(rel_path.as_str())
            && validations[cache_idx] == PkgValidation::Clean
        {
            clean_indices.push(cache_idx);
        } else {
            reload_paths.push(pkg_path.clone());
        }
    }

    // Verify Section 3 checksum before decoding any cached snippets.
    let mut clean_decoded = Vec::with_capacity(clean_indices.len());
    if !clean_indices.is_empty() {
        let Some(content_slice) =
            slice_section(file_bytes, header.content_offset, header.content_len)
        else {
            return Ok(None);
        };
        if blake3::hash(content_slice).as_bytes() != &header.content_hash {
            return Ok(None);
        }
        for cache_idx in clean_indices {
            let pkg = &cached_meta.packages[cache_idx];
            let Some(snippet) = decode_snippet_from_meta(&snippets_dir, pkg, content_slice) else {
                return Ok(None);
            };
            let stats = PackageStats {
                rel_path: pkg.rel_path.clone(),
                pkg_dirs: pkg.pkg_dirs.clone(),
                managed_files: pkg.managed_files.clone(),
                fingerprint_bytes: pkg.fingerprint_bytes,
            };
            clean_decoded.push((snippet, stats));
        }
    }

    let reloaded =
        crate::parallel::map_parallel(&reload_paths, |path| library.load_snippet_with_stats(path))?;

    let (registered_tags, tags_stat) = if tags_clean {
        (cached_meta.registered_tags, cached_meta.tags_stat)
    } else {
        let (registry, stat) = library.tag_registry_with_stat()?;
        (
            registry.tags.into_iter().map(|tag| tag.name).collect(),
            stat,
        )
    };

    let snippets_unchanged =
        reload_paths.is_empty() && current_package_paths.len() == cached_meta.packages.len();

    let mut entries = Vec::with_capacity(clean_decoded.len() + reloaded.len());
    entries.extend(clean_decoded);
    entries.extend(reloaded);
    sort_snippet_entries(&mut entries);
    check_duplicate_uuids(&entries)?;

    let (snippets, stats_list): (Vec<_>, Vec<_>) = entries.into_iter().unzip();
    let tags = compute_catalog_tags(&registered_tags, &snippets);

    let reused_trigrams = if snippets_unchanged
        && let Some(trigram_slice) =
            slice_section(file_bytes, header.trigram_offset, header.trigram_len)
        && blake3::hash(trigram_slice).as_bytes() == &header.trigram_hash
    {
        TrigramIndex::decode(trigram_slice, snippets.len())
    } else {
        None
    };
    let trigrams = Arc::new(reused_trigrams.unwrap_or_else(|| TrigramIndex::build(&snippets)));

    write_cache_best_effort(
        library,
        &registered_tags,
        tags_stat,
        &current_watched_dirs,
        &current_folders,
        &tags,
        &snippets,
        &stats_list,
        &trigrams,
    );

    Ok(Some(
        CatalogSnapshot::new(
            library.manifest.clone(),
            library.root.clone(),
            snippets,
            current_folders,
            tags,
        )
        .with_trigrams(trigrams),
    ))
}

fn cold_scan_and_cache(library: &Library) -> Result<CatalogSnapshot> {
    let snippets_dir = library.snippets_dir();
    let walked = walk_snippets_with_stats(&snippets_dir)?;
    let mut entries = crate::parallel::map_parallel(&walked.package_paths, |path| {
        library.load_snippet_with_stats(path)
    })?;
    sort_snippet_entries(&mut entries);
    check_duplicate_uuids(&entries)?;

    let (registry, tags_stat) = library.tag_registry_with_stat()?;
    let registered_tags: Vec<String> = registry.tags.into_iter().map(|tag| tag.name).collect();

    let (snippets, stats_list): (Vec<_>, Vec<_>) = entries.into_iter().unzip();
    let folders: Vec<String> = walked.folders.into_iter().collect();
    let tags = compute_catalog_tags(&registered_tags, &snippets);
    let trigrams = Arc::new(TrigramIndex::build(&snippets));

    write_cache_best_effort(
        library,
        &registered_tags,
        tags_stat,
        &walked.watched_dirs,
        &folders,
        &tags,
        &snippets,
        &stats_list,
        &trigrams,
    );

    Ok(CatalogSnapshot::new(
        library.manifest.clone(),
        library.root.clone(),
        snippets,
        folders,
        tags,
    )
    .with_trigrams(trigrams))
}

fn check_duplicate_uuids(entries: &[(Snippet, PackageStats)]) -> Result<()> {
    let mut ids = HashSet::with_capacity(entries.len());
    for (snippet, _) in entries {
        if !ids.insert(snippet.id) {
            return Err(SnipError::validation(format!(
                "duplicate snippet UUID: {}",
                snippet.id
            )));
        }
    }
    Ok(())
}

fn compute_catalog_tags(registered_tags: &[String], snippets: &[Snippet]) -> Vec<String> {
    let mut tag_map = BTreeMap::<String, String>::new();
    for tag in registered_tags {
        tag_map.insert(tag.to_lowercase(), tag.clone());
    }
    for snippet in snippets {
        for tag in &snippet.tags {
            tag_map
                .entry(tag.to_lowercase())
                .or_insert_with(|| tag.clone());
        }
    }
    tag_map.into_values().collect()
}

fn is_tags_stat_clean(
    library: &Library,
    cached_stat: &Option<FsStat>,
    cache_written_secs: i64,
    cache_written_nanos: u32,
) -> bool {
    let tags_path = library.root().join("tags.toml");
    match fs::symlink_metadata(&tags_path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => cached_stat.is_none(),
        Err(_) => false,
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_file() {
                return false;
            }
            let stat = FsStat::from_metadata(&metadata);
            cached_stat.as_ref() == Some(&stat)
                && !stat.is_racy(cache_written_secs, cache_written_nanos)
        }
    }
}

fn are_watched_dirs_clean(
    snippets_dir: &Path,
    watched_dirs: &[(String, FsStat)],
    cache_written_secs: i64,
    cache_written_nanos: u32,
) -> bool {
    for (rel_dir, cached_stat) in watched_dirs {
        let dir_path = join_slash_path(snippets_dir, rel_dir);
        let Ok(metadata) = fs::symlink_metadata(&dir_path) else {
            return false;
        };
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return false;
        }
        let stat = FsStat::from_metadata(&metadata);
        if stat != *cached_stat || stat.is_racy(cache_written_secs, cache_written_nanos) {
            return false;
        }
    }
    true
}

fn validate_cached_package(
    snippets_dir: &Path,
    pkg: &CachedPackageMeta,
    cache_written_secs: i64,
    cache_written_nanos: u32,
) -> PkgValidation {
    if pkg.pkg_dirs.is_empty() {
        return PkgValidation::Dirty;
    }
    let pkg_path = join_slash_path(snippets_dir, &pkg.rel_path);
    let mut any_dir_dirty = false;
    for (rel_sub, cached_stat) in &pkg.pkg_dirs {
        let sub_path = join_slash_path(&pkg_path, rel_sub);
        match fs::symlink_metadata(&sub_path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && rel_sub.is_empty() => {
                return PkgValidation::RemovedOrMoved;
            }
            Err(_) => {
                any_dir_dirty = true;
                break;
            }
            Ok(metadata) => {
                if metadata.file_type().is_symlink() || !metadata.is_dir() {
                    return PkgValidation::Dirty;
                }
                let stat = FsStat::from_metadata(&metadata);
                if stat != *cached_stat || stat.is_racy(cache_written_secs, cache_written_nanos) {
                    any_dir_dirty = true;
                }
            }
        }
    }
    if any_dir_dirty {
        if let Err(error) = fs::symlink_metadata(pkg_path.join(SNIPPET_MANIFEST))
            && error.kind() == std::io::ErrorKind::NotFound
        {
            return PkgValidation::RemovedOrMoved;
        }
        return PkgValidation::Dirty;
    }

    for (rel_file, cached_stat) in &pkg.managed_files {
        let file_path = join_slash_path(&pkg_path, rel_file);
        match fs::symlink_metadata(&file_path) {
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound && rel_file == SNIPPET_MANIFEST =>
            {
                return PkgValidation::RemovedOrMoved;
            }
            Err(_) => return PkgValidation::Dirty,
            Ok(metadata) => {
                if metadata.file_type().is_symlink() || !metadata.is_file() {
                    return PkgValidation::Dirty;
                }
                let stat = FsStat::from_metadata(&metadata);
                if stat != *cached_stat || stat.is_racy(cache_written_secs, cache_written_nanos) {
                    return PkgValidation::Dirty;
                }
            }
        }
    }

    PkgValidation::Clean
}

#[allow(clippy::too_many_arguments)]
fn write_cache_best_effort(
    library: &Library,
    registered_tags: &[String],
    tags_stat: Option<FsStat>,
    watched_dirs: &[(String, FsStat)],
    folders: &[String],
    tags: &[String],
    snippets: &[Snippet],
    stats_list: &[PackageStats],
    trigrams: &TrigramIndex,
) {
    let _ = try_write_cache(
        library,
        registered_tags,
        tags_stat,
        watched_dirs,
        folders,
        tags,
        snippets,
        stats_list,
        trigrams,
    );
}

#[allow(clippy::too_many_arguments)]
fn try_write_cache(
    library: &Library,
    registered_tags: &[String],
    tags_stat: Option<FsStat>,
    watched_dirs: &[(String, FsStat)],
    folders: &[String],
    tags: &[String],
    snippets: &[Snippet],
    stats_list: &[PackageStats],
    trigrams: &TrigramIndex,
) -> Option<()> {
    let mut content_writer = Writer::with_capacity(snippets.len() * 256);
    let mut blob_ranges = Vec::with_capacity(snippets.len());
    for snippet in snippets {
        let start = u64::try_from(content_writer.len()).ok()?;
        encode_content_blob(&mut content_writer, snippet)?;
        let len = u64::try_from(content_writer.len())
            .ok()?
            .checked_sub(start)?;
        blob_ranges.push((start, len));
    }
    let content_bytes = content_writer.into_inner();

    let meta_bytes = encode_meta_section(
        library.manifest().id,
        tags_stat,
        registered_tags,
        watched_dirs,
        folders,
        tags,
        snippets,
        stats_list,
        &blob_ranges,
    )?;

    let trigram_bytes = trigrams.encode()?;

    let meta_offset = HEADER_LEN as u64;
    let meta_len = u64::try_from(meta_bytes.len()).ok()?;
    let trigram_offset = meta_offset.checked_add(meta_len)?;
    let trigram_len = u64::try_from(trigram_bytes.len()).ok()?;
    let content_offset = trigram_offset.checked_add(trigram_len)?;
    let content_len = u64::try_from(content_bytes.len()).ok()?;

    let meta_hash = *blake3::hash(&meta_bytes).as_bytes();
    let trigram_hash = *blake3::hash(&trigram_bytes).as_bytes();
    let content_hash = *blake3::hash(&content_bytes).as_bytes();

    let cache_dir = cache_dir_path(library);
    fs::create_dir_all(&cache_dir).ok()?;
    let mut temp = tempfile::NamedTempFile::new_in(&cache_dir).ok()?;
    let (cache_written_secs, cache_written_nanos) = temp
        .as_file()
        .metadata()
        .map(|metadata| {
            let stat = FsStat::from_metadata(&metadata);
            (stat.mtime_secs, stat.mtime_nanos)
        })
        .unwrap_or_else(|_| system_time_to_secs_nanos(SystemTime::now()));

    let header = CacheHeader {
        cache_written_secs,
        cache_written_nanos,
        meta_offset,
        meta_len,
        meta_hash,
        trigram_offset,
        trigram_len,
        trigram_hash,
        content_offset,
        content_len,
        content_hash,
    }
    .encode();

    temp.as_file_mut().write_all(&header).ok()?;
    temp.as_file_mut().write_all(&meta_bytes).ok()?;
    temp.as_file_mut().write_all(&trigram_bytes).ok()?;
    temp.as_file_mut().write_all(&content_bytes).ok()?;
    temp.persist(cache_file_path(library)).ok()?;
    Some(())
}

fn encode_content_blob(writer: &mut Writer, snippet: &Snippet) -> Option<()> {
    writer.write_opt_str(&snippet.readme)?;
    let frag_len = u32::try_from(snippet.loaded_fragments.len()).ok()?;
    writer.write_u32(frag_len);
    for fragment in &snippet.loaded_fragments {
        writer.write_str(&fragment.content)?;
        writer.write_opt_str(&fragment.note_content)?;
    }
    Some(())
}

#[allow(clippy::too_many_arguments)]
fn encode_meta_section(
    library_id: Uuid,
    tags_stat: Option<FsStat>,
    registered_tags: &[String],
    watched_dirs: &[(String, FsStat)],
    folders: &[String],
    tags: &[String],
    snippets: &[Snippet],
    stats_list: &[PackageStats],
    blob_ranges: &[(u64, u64)],
) -> Option<Vec<u8>> {
    let mut writer = Writer::with_capacity(snippets.len() * 256 + 256);
    writer.write_uuid(library_id);
    writer.write_opt_stat(&tags_stat);
    writer.write_str_list(registered_tags)?;
    writer.write_stat_pairs(watched_dirs)?;
    writer.write_str_list(folders)?;
    writer.write_str_list(tags)?;

    let pkg_count = u32::try_from(snippets.len()).ok()?;
    writer.write_u32(pkg_count);
    for ((snippet, stats), &(blob_offset, blob_len)) in
        snippets.iter().zip(stats_list).zip(blob_ranges)
    {
        writer.write_str(&stats.rel_path)?;
        writer.write_str(&snippet.folder)?;
        writer.write_stat_pairs(&stats.pkg_dirs)?;
        writer.write_stat_pairs(&stats.managed_files)?;
        encode_manifest(&mut writer, &snippet.manifest)?;
        writer.write_opt_str(&snippet.modified_at)?;
        writer.write_raw(&stats.fingerprint_bytes);
        writer.write_u64(u64::try_from(snippet.content_bytes()).ok()?);
        writer.write_bool(snippet.readme.is_some());
        writer.write_u64(blob_offset);
        writer.write_u64(blob_len);
    }
    Some(writer.into_inner())
}

fn encode_manifest(writer: &mut Writer, manifest: &SnippetManifest) -> Option<()> {
    writer.write_u32(manifest.schema_version);
    writer.write_uuid(manifest.id);
    writer.write_str(&manifest.title)?;
    writer.write_str_list(&manifest.tags)?;
    writer.write_bool(manifest.pinned);
    writer.write_bool(manifest.locked);
    writer.write_str(&manifest.created_at)?;
    match &manifest.source {
        None => writer.write_u8(0),
        Some(source) => {
            writer.write_u8(1);
            writer.write_str(&source.kind)?;
            writer.write_opt_str(&source.library_id)?;
            writer.write_opt_str(&source.original_id)?;
            writer.write_opt_str(&source.format_version)?;
            writer.write_opt_str(&source.modified_at)?;
            writer.write_extra(&source.extra)?;
        }
    }
    writer.write_u32(u32::try_from(manifest.remotes.len()).ok()?);
    for remote in &manifest.remotes {
        writer.write_str(&remote.kind)?;
        writer.write_str(&remote.host)?;
        writer.write_str(&remote.id)?;
        writer.write_str(&remote.url)?;
        writer.write_bool(remote.public);
        writer.write_opt_str(&remote.description)?;
        writer.write_str_list(&remote.files)?;
        writer.write_bool(remote.include_notes);
        writer.write_bool(remote.include_readme);
        writer.write_opt_str(&remote.pushed_at)?;
        writer.write_opt_str(&remote.pushed_digest)?;
        writer.write_extra(&remote.extra)?;
    }
    writer.write_u32(u32::try_from(manifest.fragments.len()).ok()?);
    for fragment in &manifest.fragments {
        writer.write_uuid(fragment.id);
        writer.write_str(&fragment.title)?;
        writer.write_str(&fragment.language)?;
        writer.write_str(&fragment.file)?;
        writer.write_opt_str(&fragment.note)?;
        writer.write_opt_str(&fragment.source_language)?;
        match &fragment.subscription {
            None => writer.write_u8(0),
            Some(subscription) => {
                writer.write_u8(1);
                writer.write_str(&subscription.url)?;
                writer.write_str(&subscription.digest)?;
                writer.write_opt_str(&subscription.update)?;
                writer.write_extra(&subscription.extra)?;
            }
        }
        writer.write_extra(&fragment.extra)?;
    }
    writer.write_extra(&manifest.extra)
}

impl CachedMeta {
    fn decode(bytes: &[u8]) -> Option<Self> {
        let mut reader = Reader::new(bytes);
        let library_id = reader.read_uuid()?;
        let tags_stat = reader.read_opt_stat()?;
        let registered_tags = reader.read_str_list()?;
        let watched_dirs = reader.read_stat_pairs()?;
        let folders = reader.read_str_list()?;
        let tags = reader.read_str_list()?;

        let pkg_count = reader.read_count(16)?;
        let mut packages = Vec::with_capacity(pkg_count);
        for _ in 0..pkg_count {
            let rel_path = reader.read_str()?;
            let folder = reader.read_str()?;
            let pkg_dirs = reader.read_stat_pairs()?;
            let managed_files = reader.read_stat_pairs()?;
            let manifest = decode_manifest(&mut reader)?;
            let modified_at = reader.read_opt_str()?;
            let fingerprint_bytes = reader.read_array32()?;
            let fingerprint = encode_hex_lower(&fingerprint_bytes);
            let content_bytes = usize::try_from(reader.read_u64()?).ok()?;
            let has_readme = reader.read_bool()?;
            let content_blob_offset = reader.read_u64()?;
            let content_blob_len = reader.read_u64()?;
            packages.push(CachedPackageMeta {
                rel_path,
                folder,
                pkg_dirs,
                managed_files,
                manifest,
                modified_at,
                fingerprint_bytes,
                fingerprint,
                content_bytes,
                has_readme,
                content_blob_offset,
                content_blob_len,
            });
        }
        if reader.remaining() != 0 {
            return None;
        }
        Some(Self {
            library_id,
            tags_stat,
            registered_tags,
            watched_dirs,
            folders,
            tags,
            packages,
        })
    }
}

fn decode_manifest(reader: &mut Reader<'_>) -> Option<SnippetManifest> {
    let schema_version = reader.read_u32()?;
    let id = reader.read_uuid()?;
    let title = reader.read_str()?;
    let tags = reader.read_str_list()?;
    let pinned = reader.read_bool()?;
    let locked = reader.read_bool()?;
    let created_at = reader.read_str()?;
    let source = match reader.read_u8()? {
        0 => None,
        1 => Some(SourceMetadata {
            kind: reader.read_str()?,
            library_id: reader.read_opt_str()?,
            original_id: reader.read_opt_str()?,
            format_version: reader.read_opt_str()?,
            modified_at: reader.read_opt_str()?,
            extra: reader.read_extra()?,
        }),
        _ => return None,
    };
    let remote_count = reader.read_count(16)?;
    let mut remotes = Vec::with_capacity(remote_count);
    for _ in 0..remote_count {
        remotes.push(RemoteRecord {
            kind: reader.read_str()?,
            host: reader.read_str()?,
            id: reader.read_str()?,
            url: reader.read_str()?,
            public: reader.read_bool()?,
            description: reader.read_opt_str()?,
            files: reader.read_str_list()?,
            include_notes: reader.read_bool()?,
            include_readme: reader.read_bool()?,
            pushed_at: reader.read_opt_str()?,
            pushed_digest: reader.read_opt_str()?,
            extra: reader.read_extra()?,
        });
    }
    let frag_count = reader.read_count(32)?;
    let mut fragments = Vec::with_capacity(frag_count);
    for _ in 0..frag_count {
        fragments.push(FragmentManifest {
            id: reader.read_uuid()?,
            title: reader.read_str()?,
            language: reader.read_str()?,
            file: reader.read_str()?,
            note: reader.read_opt_str()?,
            source_language: reader.read_opt_str()?,
            subscription: match reader.read_u8()? {
                0 => None,
                1 => Some(SubscriptionRecord {
                    url: reader.read_str()?,
                    digest: reader.read_str()?,
                    update: reader.read_opt_str()?,
                    extra: reader.read_extra()?,
                }),
                _ => return None,
            },
            extra: reader.read_extra()?,
        });
    }
    let extra = reader.read_extra()?;
    Some(SnippetManifest {
        schema_version,
        id,
        title,
        tags,
        pinned,
        locked,
        created_at,
        source,
        remotes,
        fragments,
        extra,
    })
}

fn decode_snippet_from_meta(
    snippets_dir: &Path,
    pkg: &CachedPackageMeta,
    content_section: &[u8],
) -> Option<Snippet> {
    let blob = slice_section(
        content_section,
        pkg.content_blob_offset,
        pkg.content_blob_len,
    )?;
    decode_snippet_from_blob(snippets_dir, pkg, blob)
}

fn decode_snippet_from_blob(
    snippets_dir: &Path,
    pkg: &CachedPackageMeta,
    blob: &[u8],
) -> Option<Snippet> {
    let mut reader = Reader::new(blob);
    let readme = reader.read_opt_str()?;
    if readme.is_some() != pkg.has_readme {
        return None;
    }
    let frag_count = reader.read_count(5)?;
    if frag_count != pkg.manifest.fragments.len() {
        return None;
    }
    let package_path = join_slash_path(snippets_dir, &pkg.rel_path);
    let mut loaded_fragments = Vec::with_capacity(frag_count);
    for frag_manifest in &pkg.manifest.fragments {
        let content = reader.read_str()?;
        let note_content = reader.read_opt_str()?;
        if note_content.is_some() != frag_manifest.note.is_some() {
            return None;
        }
        let absolute_path = join_slash_path(&package_path, &frag_manifest.file);
        loaded_fragments.push(Fragment {
            manifest: frag_manifest.clone(),
            content,
            note_content,
            absolute_path,
        });
    }
    if reader.remaining() != 0 {
        return None;
    }

    Some(Snippet {
        manifest: pkg.manifest.clone(),
        readme,
        folder: pkg.folder.clone(),
        package_path,
        modified_at: pkg.modified_at.clone(),
        fingerprint: Fingerprint(pkg.fingerprint.clone()),
        loaded_fragments,
    })
}

fn slice_section(bytes: &[u8], offset: u64, len: u64) -> Option<&[u8]> {
    let start = usize::try_from(offset).ok()?;
    let len = usize::try_from(len).ok()?;
    let end = start.checked_add(len)?;
    bytes.get(start..end)
}

pub(crate) fn join_slash_path(base: &Path, rel: &str) -> PathBuf {
    let mut out = base.to_path_buf();
    for component in rel.split('/').filter(|part| !part.is_empty()) {
        out.push(component);
    }
    out
}

fn encode_hex_lower(bytes: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = vec![0u8; 64];
    for (index, &byte) in bytes.iter().enumerate() {
        out[index * 2] = HEX[(byte >> 4) as usize];
        out[index * 2 + 1] = HEX[(byte & 0x0f) as usize];
    }
    String::from_utf8(out).expect("hex bytes are ASCII UTF-8")
}

struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            buf: Vec::with_capacity(capacity),
        }
    }

    fn len(&self) -> usize {
        self.buf.len()
    }

    fn into_inner(self) -> Vec<u8> {
        self.buf
    }

    fn write_raw(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    fn write_u8(&mut self, value: u8) {
        self.buf.push(value);
    }

    fn write_bool(&mut self, value: bool) {
        self.buf.push(u8::from(value));
    }

    fn write_u32(&mut self, value: u32) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    fn write_i64(&mut self, value: i64) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    fn write_u64(&mut self, value: u64) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    fn write_uuid(&mut self, id: Uuid) {
        self.buf.extend_from_slice(id.as_bytes());
    }

    fn write_str(&mut self, value: &str) -> Option<()> {
        let len = u32::try_from(value.len()).ok()?;
        self.write_u32(len);
        self.buf.extend_from_slice(value.as_bytes());
        Some(())
    }

    fn write_opt_str(&mut self, value: &Option<String>) -> Option<()> {
        match value {
            None => {
                self.write_u8(0);
                Some(())
            }
            Some(text) => {
                self.write_u8(1);
                self.write_str(text)
            }
        }
    }

    fn write_str_list(&mut self, items: &[String]) -> Option<()> {
        let len = u32::try_from(items.len()).ok()?;
        self.write_u32(len);
        for item in items {
            self.write_str(item)?;
        }
        Some(())
    }

    fn write_stat(&mut self, stat: &FsStat) {
        self.write_i64(stat.mtime_secs);
        self.write_u32(stat.mtime_nanos);
        self.write_u64(stat.size);
        self.write_i64(stat.ctime_secs);
        self.write_u32(stat.ctime_nanos);
        self.write_u64(stat.ino);
    }

    fn write_opt_stat(&mut self, stat: &Option<FsStat>) {
        match stat {
            None => self.write_u8(0),
            Some(value) => {
                self.write_u8(1);
                self.write_stat(value);
            }
        }
    }

    fn write_stat_pairs(&mut self, pairs: &[(String, FsStat)]) -> Option<()> {
        let len = u32::try_from(pairs.len()).ok()?;
        self.write_u32(len);
        for (path, stat) in pairs {
            self.write_str(path)?;
            self.write_stat(stat);
        }
        Some(())
    }

    fn write_extra(&mut self, extra: &toml::Table) -> Option<()> {
        if extra.is_empty() {
            self.write_u8(0);
            Some(())
        } else {
            let encoded = toml::to_string(extra).ok()?;
            self.write_u8(1);
            self.write_str(&encoded)
        }
    }
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    fn read_slice(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(len)?;
        let slice = self.buf.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }

    fn read_array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.read_slice(N)?.try_into().ok()
    }

    fn read_array32(&mut self) -> Option<[u8; 32]> {
        self.read_array::<32>()
    }

    fn read_u8(&mut self) -> Option<u8> {
        Some(self.read_array::<1>()?[0])
    }

    fn read_bool(&mut self) -> Option<bool> {
        match self.read_u8()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    fn read_u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.read_array::<4>()?))
    }

    fn read_i64(&mut self) -> Option<i64> {
        Some(i64::from_le_bytes(self.read_array::<8>()?))
    }

    fn read_u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.read_array::<8>()?))
    }

    fn read_uuid(&mut self) -> Option<Uuid> {
        Some(Uuid::from_bytes(self.read_array::<16>()?))
    }

    fn read_count(&mut self, min_bytes_per_item: usize) -> Option<usize> {
        let count = usize::try_from(self.read_u32()?).ok()?;
        let min_total = count.checked_mul(min_bytes_per_item)?;
        if min_total > self.remaining() {
            return None;
        }
        Some(count)
    }

    fn read_str_slice(&mut self) -> Option<&'a str> {
        let len = usize::try_from(self.read_u32()?).ok()?;
        let bytes = self.read_slice(len)?;
        std::str::from_utf8(bytes).ok()
    }

    fn read_str(&mut self) -> Option<String> {
        self.read_str_slice().map(str::to_owned)
    }

    fn read_opt_str(&mut self) -> Option<Option<String>> {
        match self.read_u8()? {
            0 => Some(None),
            1 => Some(Some(self.read_str()?)),
            _ => None,
        }
    }

    fn read_str_list(&mut self) -> Option<Vec<String>> {
        let count = self.read_count(4)?;
        let mut items = Vec::with_capacity(count);
        for _ in 0..count {
            items.push(self.read_str()?);
        }
        Some(items)
    }

    fn read_stat(&mut self) -> Option<FsStat> {
        Some(FsStat {
            mtime_secs: self.read_i64()?,
            mtime_nanos: self.read_u32()?,
            size: self.read_u64()?,
            ctime_secs: self.read_i64()?,
            ctime_nanos: self.read_u32()?,
            ino: self.read_u64()?,
        })
    }

    fn read_opt_stat(&mut self) -> Option<Option<FsStat>> {
        match self.read_u8()? {
            0 => Some(None),
            1 => Some(Some(self.read_stat()?)),
            _ => None,
        }
    }

    fn read_stat_pairs(&mut self) -> Option<Vec<(String, FsStat)>> {
        let count = self.read_count(44)?;
        let mut pairs = Vec::with_capacity(count);
        for _ in 0..count {
            let path = self.read_str()?;
            let stat = self.read_stat()?;
            pairs.push((path, stat));
        }
        Some(pairs)
    }

    fn read_extra(&mut self) -> Option<toml::Table> {
        match self.read_u8()? {
            0 => Some(toml::Table::new()),
            1 => {
                let text = self.read_str_slice()?;
                toml::from_str::<toml::Table>(text).ok()
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::SCHEMA_VERSION;
    use crate::error::ErrorKind;
    use crate::service::{CreateOptions, create_snippet, delete_snippet};
    use std::thread;
    use std::time::Duration;

    fn assert_catalog_eq(left: &CatalogSnapshot, right: &CatalogSnapshot) {
        assert_eq!(left.library.id, right.library.id);
        assert_eq!(left.root, right.root);
        assert_eq!(left.folders, right.folders);
        assert_eq!(left.tags, right.tags);
        assert_eq!(left.snippets.len(), right.snippets.len());
        for (a, b) in left.snippets.iter().zip(&right.snippets) {
            assert_eq!(a.id, b.id);
            assert_eq!(a.schema_version, b.schema_version);
            assert_eq!(a.title, b.title);
            assert_eq!(a.tags, b.tags);
            assert_eq!(a.pinned, b.pinned);
            assert_eq!(a.locked, b.locked);
            assert_eq!(a.created_at, b.created_at);
            assert_eq!(a.readme, b.readme);
            assert_eq!(a.folder, b.folder);
            assert_eq!(a.package_path, b.package_path);
            assert_eq!(a.modified_at, b.modified_at);
            assert_eq!(a.fingerprint, b.fingerprint);
            assert_eq!(a.extra, b.extra);
            assert_eq!(
                a.source.as_ref().map(|s| &s.kind),
                b.source.as_ref().map(|s| &s.kind)
            );
            assert_eq!(
                a.source.as_ref().map(|s| &s.extra),
                b.source.as_ref().map(|s| &s.extra)
            );
            assert_eq!(a.remotes.len(), b.remotes.len());
            for (ra, rb) in a.remotes.iter().zip(&b.remotes) {
                assert_eq!(ra.kind, rb.kind);
                assert_eq!(ra.host, rb.host);
                assert_eq!(ra.id, rb.id);
                assert_eq!(ra.url, rb.url);
                assert_eq!(ra.public, rb.public);
                assert_eq!(ra.description, rb.description);
                assert_eq!(ra.files, rb.files);
                assert_eq!(ra.include_notes, rb.include_notes);
                assert_eq!(ra.include_readme, rb.include_readme);
                assert_eq!(ra.pushed_at, rb.pushed_at);
                assert_eq!(ra.pushed_digest, rb.pushed_digest);
                assert_eq!(ra.extra, rb.extra);
            }
            assert_eq!(a.loaded_fragments.len(), b.loaded_fragments.len());
            for (fa, fb) in a.loaded_fragments.iter().zip(&b.loaded_fragments) {
                assert_eq!(fa.id, fb.id);
                assert_eq!(fa.title, fb.title);
                assert_eq!(fa.language, fb.language);
                assert_eq!(fa.file, fb.file);
                assert_eq!(fa.note, fb.note);
                assert_eq!(fa.source_language, fb.source_language);
                assert_eq!(fa.subscription, fb.subscription);
                assert_eq!(fa.extra, fb.extra);
                assert_eq!(fa.content, fb.content);
                assert_eq!(fa.note_content, fb.note_content);
                assert_eq!(fa.absolute_path, fb.absolute_path);
            }
        }
    }

    /// Populate `.snip/cache/catalog.v1.bin` strictly after the filesystem's
    /// coarse timestamp tick advances past any recently created or mutated
    /// library entries so racy-stat validation treats the cache as warm on
    /// every OS (including Linux ext4 coarse jiffy clocks and Windows NTFS).
    fn warm_cache(library: &Library) -> CatalogSnapshot {
        for _ in 0..80 {
            thread::sleep(Duration::from_millis(15));
            let catalog = library.scan().unwrap();
            if load_validated_metadata(library).unwrap().is_some() {
                return catalog;
            }
        }
        panic!("cache remained racy after waiting for filesystem clock tick");
    }

    #[test]
    fn cold_warm_round_trip_preserves_every_field_and_extra_toml() {
        let temporary = tempfile::tempdir().unwrap();
        let library = Library::init(&temporary.path().join("Cache.sniplib"), None).unwrap();

        let s1 = create_snippet(
            &library,
            &CreateOptions {
                title: "Docker Compose".to_owned(),
                folder: Some("Ops/Container".to_owned()),
                tags: vec!["docker".to_owned(), "ops".to_owned()],
                language: "yaml".to_owned(),
                content: "services:\n  web:\n    image: nginx\n".to_owned(),
                readme: Some("# Docker\nOverview\n".to_owned()),
                note: Some("Use buildkit\n".to_owned()),
                pinned: true,
                source: Some(SourceMetadata {
                    kind: "snippetslab".to_owned(),
                    library_id: Some("LIB-1".to_owned()),
                    original_id: Some("ORIG-1".to_owned()),
                    format_version: Some("2.6".to_owned()),
                    modified_at: Some("2026-01-02T03:04:05Z".to_owned()),
                    extra: toml::from_str("custom_source = 42\n").unwrap(),
                }),
                source_language: Some("YAMLLexer".to_owned()),
                ..CreateOptions::default()
            },
        )
        .unwrap();

        // Inject unknown TOML fields + remote record into snippet.toml.
        let manifest_path = s1.package_path.join("snippet.toml");
        let mut raw = fs::read_to_string(&manifest_path).unwrap();
        raw = raw.replace(
            "created_at = ",
            "custom_flag = true\ncustom_count = 7\ncreated_at = ",
        );
        raw = raw.replace(
            "[[fragments]]",
            "[custom_nested]\nkey = \"val\"\narr = [1, 2]\n\n[[remotes]]\nkind = \"gist\"\nhost = \"github.com\"\nid = \"abc\"\nurl = \"https://gist.github.com/abc\"\npublic = true\nfiles = [\"compose.yaml\"]\nextra_remote = \"keep-me\"\n\n[[fragments]]",
        );
        raw.push_str("frag_extra = \"preserve-frag\"\n");
        raw.push_str(
            "\n[fragments.subscription]\nurl = \"https://example.com/a\"\ndigest = \"ab\"\nupdate = \"hourly\"\nsub_extra = 9\n",
        );
        fs::write(&manifest_path, raw).unwrap();

        // Also create an empty folder with .keep.
        fs::create_dir_all(library.snippets_dir().join("EmptyFolder")).unwrap();
        fs::write(library.snippets_dir().join("EmptyFolder/.keep"), b"").unwrap();

        // Cold scan writes cache (wait past coarse FS tick so warm-cache assertions are deterministic).
        let cold = warm_cache(&library);
        assert!(cache_file_path(&library).is_file());

        // Warm scan loads identically from cache.
        let warm = library.scan().unwrap();
        assert_catalog_eq(&cold, &warm);
        assert_eq!(warm.snippets[0].extra["custom_flag"].as_bool(), Some(true));
        assert_eq!(
            warm.snippets[0].extra["custom_nested"]["key"].as_str(),
            Some("val")
        );
        assert_eq!(
            warm.snippets[0].remotes[0].extra["extra_remote"].as_str(),
            Some("keep-me")
        );
        assert_eq!(
            warm.snippets[0].loaded_fragments[0].extra["frag_extra"].as_str(),
            Some("preserve-frag")
        );
        let (index, record) = warm.snippets[0].subscribed_fragment().unwrap();
        assert_eq!(index, 0);
        assert_eq!(record.url, "https://example.com/a");
        assert_eq!(record.digest, "ab");
        assert_eq!(record.update.as_deref(), Some("hourly"));
        assert_eq!(record.extra["sub_extra"].as_integer(), Some(9));

        // Metadata-only loader sees identical metadata and valid content_bytes.
        let meta_only = load_metadata_only(&library).unwrap().unwrap();
        assert_eq!(meta_only.meta.packages.len(), 1);
        assert_eq!(
            meta_only.meta.packages[0].content_bytes,
            warm.snippets[0].content_bytes()
        );
        assert!(meta_only.meta.packages[0].has_readme);
    }

    #[test]
    fn external_edits_to_manifest_readme_fragment_and_note_invalidate_accurately() {
        let temporary = tempfile::tempdir().unwrap();
        let library = Library::init(&temporary.path().join("Edits.sniplib"), None).unwrap();
        let snippet = create_snippet(
            &library,
            &CreateOptions {
                title: "Editable".to_owned(),
                language: "rust".to_owned(),
                content: "fn old() {}\n".to_owned(),
                readme: Some("old readme\n".to_owned()),
                note: Some("old note\n".to_owned()),
                ..CreateOptions::default()
            },
        )
        .unwrap();

        let _ = library.scan().unwrap();
        // Ensure subsequent writes land strictly outside any same-tick ambiguity as well,
        // and verify immediate same-second writes work via racy-stat + nanosecond mtimes.
        let frag_path = snippet.loaded_fragments[0].absolute_path.clone();
        let note_path = snippet
            .package_path
            .join(snippet.loaded_fragments[0].note.as_deref().unwrap());
        let readme_path = snippet.package_path.join("README.md");
        let manifest_path = snippet.package_path.join("snippet.toml");

        // 1. Edit fragment content externally.
        fs::write(&frag_path, "fn new_content() {}\n").unwrap();
        let c1 = library.scan().unwrap();
        assert_eq!(
            c1.snippets[0].loaded_fragments[0].content,
            "fn new_content() {}\n"
        );
        assert_ne!(c1.snippets[0].fingerprint, snippet.fingerprint);

        // 2. Edit note externally.
        fs::write(&note_path, "new note\n").unwrap();
        let c2 = library.scan().unwrap();
        assert_eq!(
            c2.snippets[0].loaded_fragments[0].note_content.as_deref(),
            Some("new note\n")
        );
        assert_ne!(c2.snippets[0].fingerprint, c1.snippets[0].fingerprint);

        // 3. Edit README externally.
        fs::write(&readme_path, "new readme\n").unwrap();
        let c3 = library.scan().unwrap();
        assert_eq!(c3.snippets[0].readme.as_deref(), Some("new readme\n"));
        assert_ne!(c3.snippets[0].fingerprint, c2.snippets[0].fingerprint);

        // 4. Edit snippet.toml externally (retitle).
        let text = fs::read_to_string(&manifest_path)
            .unwrap()
            .replace("title = \"Editable\"", "title = \"Retitled\"");
        fs::write(&manifest_path, text).unwrap();
        let c4 = library.scan().unwrap();
        assert_eq!(c4.snippets[0].title, "Retitled");
        assert_ne!(c4.snippets[0].fingerprint, c3.snippets[0].fingerprint);
    }

    #[cfg(unix)]
    #[test]
    fn warm_cache_rejects_externally_injected_symlinks_everywhere() {
        use std::os::unix::fs::symlink;

        let temporary = tempfile::tempdir().unwrap();
        let library = Library::init(&temporary.path().join("Symlinks.sniplib"), None).unwrap();
        let snippet = create_snippet(
            &library,
            &CreateOptions {
                title: "Target".to_owned(),
                folder: Some("Folder".to_owned()),
                language: "bash".to_owned(),
                content: "echo hi\n".to_owned(),
                ..CreateOptions::default()
            },
        )
        .unwrap();

        // Warm the cache.
        assert_eq!(warm_cache(&library).snippets.len(), 1);

        // 1. Symlink injected in attachments/
        let attach_link = snippet.package_path.join("attachments/evil");
        symlink("/etc/hosts", &attach_link).unwrap();
        assert_eq!(library.scan().unwrap_err().kind, ErrorKind::Validation);
        fs::remove_file(&attach_link).unwrap();
        assert_eq!(library.scan().unwrap().snippets.len(), 1);

        // 2. Symlink injected in fragments/
        let frag_link = snippet.package_path.join("fragments/evil-frag");
        symlink("/etc/hosts", &frag_link).unwrap();
        assert_eq!(library.scan().unwrap_err().kind, ErrorKind::Validation);
        fs::remove_file(&frag_link).unwrap();
        assert_eq!(library.scan().unwrap().snippets.len(), 1);

        // 3. Symlink injected in package root
        let root_link = snippet.package_path.join("README.md");
        symlink("/etc/hosts", &root_link).unwrap();
        assert_eq!(library.scan().unwrap_err().kind, ErrorKind::Validation);
        fs::remove_file(&root_link).unwrap();
        assert_eq!(library.scan().unwrap().snippets.len(), 1);

        // 4. Symlink injected in snippets/ folder
        let dir_link = library.snippets_dir().join("Folder/bad-link");
        symlink("/etc/hosts", &dir_link).unwrap();
        assert_eq!(library.scan().unwrap_err().kind, ErrorKind::Validation);
        fs::remove_file(&dir_link).unwrap();
        assert_eq!(library.scan().unwrap().snippets.len(), 1);

        // 5. Symlinked fragment file replacing existing regular file
        let content_path = &snippet.loaded_fragments[0].absolute_path;
        let saved = fs::read_to_string(content_path).unwrap();
        fs::remove_file(content_path).unwrap();
        symlink("/etc/hosts", content_path).unwrap();
        assert_eq!(library.scan().unwrap_err().kind, ErrorKind::Validation);
        fs::remove_file(content_path).unwrap();
        fs::write(content_path, saved).unwrap();
        assert_eq!(library.scan().unwrap().snippets.len(), 1);
    }

    #[test]
    fn external_package_addition_deletion_and_manifest_removal_are_detected() {
        let temporary = tempfile::tempdir().unwrap();
        let library = Library::init(&temporary.path().join("AddDel.sniplib"), None).unwrap();
        let s1 = create_snippet(
            &library,
            &CreateOptions {
                title: "First".to_owned(),
                language: "text".to_owned(),
                content: "one\n".to_owned(),
                ..CreateOptions::default()
            },
        )
        .unwrap();
        assert_eq!(library.scan().unwrap().snippets.len(), 1);

        // Delete package externally.
        fs::remove_dir_all(&s1.package_path).unwrap();
        assert!(library.scan().unwrap().snippets.is_empty());

        // Add package via service & warm cache.
        let s2 = create_snippet(
            &library,
            &CreateOptions {
                title: "Second".to_owned(),
                language: "text".to_owned(),
                content: "two\n".to_owned(),
                ..CreateOptions::default()
            },
        )
        .unwrap();
        assert_eq!(library.scan().unwrap().snippets.len(), 1);

        // Remove snippet.toml externally so package becomes an ordinary folder tree.
        fs::remove_file(s2.package_path.join("snippet.toml")).unwrap();
        let after = library.scan().unwrap();
        assert!(after.snippets.is_empty());
        assert!(
            after
                .folders
                .iter()
                .any(|folder| folder.contains("Second--"))
        );

        // Re-create and delete via trash service.
        let s3 = create_snippet(
            &library,
            &CreateOptions {
                title: "Third".to_owned(),
                language: "text".to_owned(),
                content: "three\n".to_owned(),
                ..CreateOptions::default()
            },
        )
        .unwrap();
        assert_eq!(library.scan().unwrap().snippets.len(), 1);
        delete_snippet(&library, &s3.id.to_string(), None, false).unwrap();
        assert!(library.scan().unwrap().snippets.is_empty());
    }

    #[test]
    fn corrupt_or_truncated_cache_falls_back_cleanly_and_heals() {
        let temporary = tempfile::tempdir().unwrap();
        let library = Library::init(&temporary.path().join("Corrupt.sniplib"), None).unwrap();
        create_snippet(
            &library,
            &CreateOptions {
                title: "Healthy".to_owned(),
                language: "rust".to_owned(),
                content: "fn ok() {}\n".to_owned(),
                ..CreateOptions::default()
            },
        )
        .unwrap();

        let expected = warm_cache(&library);
        let path = cache_file_path(&library);
        let valid_bytes = fs::read(&path).unwrap();
        assert!(valid_bytes.len() > HEADER_LEN);

        // Bad magic
        let mut bad_magic = valid_bytes.clone();
        bad_magic[0] = b'X';
        fs::write(&path, &bad_magic).unwrap();
        assert!(load_metadata_only(&library).unwrap().is_none());
        assert_catalog_eq(&library.scan().unwrap(), &expected);

        // Wrong version
        let mut bad_version = valid_bytes.clone();
        bad_version[10..14].copy_from_slice(&99u32.to_le_bytes());
        fs::write(&path, &bad_version).unwrap();
        assert!(load_metadata_only(&library).unwrap().is_none());
        assert_catalog_eq(&library.scan().unwrap(), &expected);

        // Version 1 predates subscriptions, so its fragments decode differently.
        let mut old_version = valid_bytes.clone();
        old_version[10..14].copy_from_slice(&1u32.to_le_bytes());
        fs::write(&path, &old_version).unwrap();
        assert!(load_metadata_only(&library).unwrap().is_none());
        assert_catalog_eq(&library.scan().unwrap(), &expected);
        assert_eq!(
            fs::read(&path).unwrap()[10..14],
            CACHE_VERSION.to_le_bytes()
        );

        // Truncated file
        fs::write(&path, &valid_bytes[..HEADER_LEN + 5]).unwrap();
        assert!(load_metadata_only(&library).unwrap().is_none());
        assert_catalog_eq(&library.scan().unwrap(), &expected);

        // Corrupted payload byte (caught by BLAKE3 section checksum)
        let mut flipped = valid_bytes.clone();
        let last = flipped.len() - 1;
        flipped[last] ^= 0xFF;
        fs::write(&path, &flipped).unwrap();
        assert_catalog_eq(&library.scan().unwrap(), &expected);

        // Healed file is valid again
        assert_eq!(fs::read(&path).unwrap().len(), valid_bytes.len());
        assert!(load_metadata_only(&library).unwrap().is_some());

        // Invalidate removes the file cleanly
        invalidate(&library);
        assert!(!path.exists());
        assert_catalog_eq(&library.scan().unwrap(), &expected);
        assert!(path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn read_only_cache_directory_degrades_gracefully() {
        use std::os::unix::fs::PermissionsExt;

        let temporary = tempfile::tempdir().unwrap();
        let library = Library::init(&temporary.path().join("ReadOnly.sniplib"), None).unwrap();
        create_snippet(
            &library,
            &CreateOptions {
                title: "RO".to_owned(),
                language: "text".to_owned(),
                content: "readonly\n".to_owned(),
                ..CreateOptions::default()
            },
        )
        .unwrap();

        let cache_dir = cache_dir_path(&library);
        let original_mode = fs::metadata(&cache_dir).unwrap().permissions();
        let mut ro_mode = original_mode.clone();
        ro_mode.set_mode(0o555);
        fs::set_permissions(&cache_dir, ro_mode).unwrap();

        let result = library.scan();
        // Restore permissions so tempdir cleans up cleanly.
        let _ = fs::set_permissions(&cache_dir, original_mode);

        let catalog = result.expect("read-only cache dir must not fail scan");
        assert_eq!(catalog.snippets.len(), 1);
        assert!(!cache_file_path(&library).exists());
    }

    #[test]
    fn racy_stat_guard_handles_nanosecond_and_coarse_timestamps() {
        let stat = FsStat {
            mtime_secs: 100,
            mtime_nanos: 500,
            size: 10,
            ctime_secs: 100,
            ctime_nanos: 500,
            ino: 1,
        };
        assert!(!stat.is_racy(100, 501));
        assert!(stat.is_racy(100, 500));
        assert!(stat.is_racy(100, 499));
        assert!(stat.is_racy(99, 999_999_999));

        // Coarse 1s filesystem (nanos == 0) treats whole same-second as racy.
        let coarse = FsStat {
            mtime_secs: 100,
            mtime_nanos: 0,
            size: 10,
            ctime_secs: 100,
            ctime_nanos: 0,
            ino: 1,
        };
        assert!(coarse.is_racy(100, 500_000_000));
        assert!(!coarse.is_racy(101, 500_000_000));
    }

    #[test]
    fn extra_toml_table_round_trip_handles_nested_values() {
        let mut table = toml::Table::new();
        table.insert("str".to_owned(), toml::Value::String("hello".to_owned()));
        table.insert("num".to_owned(), toml::Value::Integer(-42));
        table.insert("flag".to_owned(), toml::Value::Boolean(true));
        table.insert(
            "arr".to_owned(),
            toml::Value::Array(vec![
                toml::Value::String("a".to_owned()),
                toml::Value::Integer(2),
            ]),
        );
        let mut sub = toml::Table::new();
        sub.insert("nested".to_owned(), toml::Value::Float(3.5));
        table.insert("sub".to_owned(), toml::Value::Table(sub));

        let mut writer = Writer::with_capacity(128);
        writer.write_extra(&table).unwrap();
        let buf = writer.into_inner();
        let mut reader = Reader::new(&buf);
        let decoded = reader.read_extra().unwrap();
        assert_eq!(decoded, table);
        assert_eq!(reader.remaining(), 0);
    }

    #[test]
    fn trigram_index_kelvin_and_non_ascii_soundness() {
        let snippet_kelvin = Snippet {
            manifest: SnippetManifest {
                schema_version: SCHEMA_VERSION,
                id: Uuid::from_u128(1),
                title: "\u{212A}elvin".to_owned(),
                tags: Vec::new(),
                pinned: false,
                locked: false,
                created_at: "2026-01-01T00:00:00Z".to_owned(),
                source: None,
                remotes: Vec::new(),
                fragments: Vec::new(),
                extra: toml::Table::new(),
            },
            readme: None,
            folder: String::new(),
            package_path: PathBuf::from("snippets/kelvin"),
            modified_at: None,
            fingerprint: Fingerprint(String::new()),
            loaded_fragments: Vec::new(),
        };
        let index = TrigramIndex::build(&[snippet_kelvin]);
        // Even though "kel" trigram does not exist in ASCII bytes, snippet 0 is in non_ascii_snippets.
        assert_eq!(index.candidates(b"kel"), Some(vec![0]));
        assert_eq!(index.non_ascii_indices(), vec![0]);

        let encoded = index.encode().unwrap();
        let decoded = TrigramIndex::decode(&encoded, 1).unwrap();
        assert_eq!(decoded, index);
    }

    #[test]
    fn tags_toml_changes_and_partial_reload_preserve_accuracy() {
        let temporary = tempfile::tempdir().unwrap();
        let library = Library::init(&temporary.path().join("TagsPartial.sniplib"), None).unwrap();

        let s1 = create_snippet(
            &library,
            &CreateOptions {
                title: "Clean One".to_owned(),
                tags: vec!["alpha".to_owned()],
                language: "text".to_owned(),
                content: "keep me intact\n".to_owned(),
                ..CreateOptions::default()
            },
        )
        .unwrap();
        let s2 = create_snippet(
            &library,
            &CreateOptions {
                title: "Dirty Two".to_owned(),
                tags: vec!["beta".to_owned()],
                language: "text".to_owned(),
                content: "before edit\n".to_owned(),
                ..CreateOptions::default()
            },
        )
        .unwrap();

        let initial = library.scan().unwrap();
        assert_eq!(initial.tags, vec!["alpha", "beta"]);

        // External tags.toml addition (unused registered tag) with clean packages.
        let mut reg = library.tag_registry().unwrap();
        reg.tags.push(crate::domain::TagDefinition {
            id: Uuid::new_v4(),
            name: "registered-only".to_owned(),
            color: Some(3),
            source_id: None,
            extra: toml::Table::new(),
        });
        library.write_tag_registry(&reg).unwrap();
        let after_tag_add = library.scan().unwrap();
        assert_eq!(after_tag_add.tags, vec!["alpha", "beta", "registered-only"]);

        // Remove tags.toml completely.
        fs::remove_file(library.root().join("tags.toml")).unwrap();
        let after_tag_rm = library.scan().unwrap();
        assert_eq!(after_tag_rm.tags, vec!["alpha", "beta"]);

        // Edit only s2 while s1 stays clean -> partial reload must keep s1 and reload s2.
        fs::write(
            &s2.loaded_fragments[0].absolute_path,
            "after partial edit\n",
        )
        .unwrap();
        let after_partial = library.scan().unwrap();
        assert_eq!(
            after_partial.get(s1.id).unwrap().loaded_fragments[0].content,
            "keep me intact\n"
        );
        assert_eq!(
            after_partial.get(s2.id).unwrap().loaded_fragments[0].content,
            "after partial edit\n"
        );
    }

    #[test]
    fn parallel_cache_round_trip_partial_reload_and_search_parity() {
        use crate::search::{MemoryIndex, SearchIndex, SearchQuery};

        let temporary = tempfile::tempdir().unwrap();
        let library = Library::init(&temporary.path().join("ParallelCache.sniplib"), None).unwrap();

        let mut created = Vec::new();
        for index in 0..24 {
            let folder = match index % 3 {
                0 => Some("alpha".to_owned()),
                1 => Some("Beta/Sub".to_owned()),
                _ => None,
            };
            let title = if index % 6 == 0 {
                format!("Übersicht {index:02}")
            } else {
                format!("Item-{index:02}")
            };
            let snippet = create_snippet(
                &library,
                &CreateOptions {
                    title,
                    folder,
                    tags: vec![format!("tag-{}", index % 4)],
                    language: "rust".to_owned(),
                    content: format!("fn item_{index:02}() {{ println!(\"kubectl {index}\"); }}\n"),
                    readme: (index % 2 == 0).then(|| format!("# Readme {index:02}\n")),
                    note: (index % 3 == 0).then(|| format!("note line {index}\n")),
                    ..CreateOptions::default()
                },
            )
            .unwrap();
            created.push(snippet);
        }

        // Cold scan builds cache and pre-populates TrigramIndex.
        let cold = library.scan().unwrap();
        assert_eq!(cold.snippets.len(), 24);
        assert!(cold.trigrams().is_some());

        // Warm scan exercises parallel stat validation (>= 16 packages) and cache fast path.
        let warm = library.scan().unwrap();
        assert!(warm.trigrams().is_some());
        assert_catalog_eq(&cold, &warm);

        // Search on warm catalog's MemoryIndex matches expected results.
        let idx = MemoryIndex::new(Arc::new(warm.clone()));
        let hits = idx.search(&SearchQuery::new("kubectl 17", false).unwrap());
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "Item-17");

        // Trigger partial reload where folder ASCII order ("Beta") != case-insensitive order ("alpha")
        // by changing tags.toml while all 24 packages are clean.
        let mut reg = library.tag_registry().unwrap();
        reg.tags.push(crate::domain::TagDefinition {
            id: Uuid::new_v4(),
            name: "z-unused".to_owned(),
            color: None,
            source_id: None,
            extra: toml::Table::new(),
        });
        library.write_tag_registry(&reg).unwrap();
        let after_tags = library.scan().unwrap();
        assert_eq!(after_tags.snippets.len(), 24);
        assert!(after_tags.tags.contains(&"z-unused".to_owned()));
        let idx_after_tags = MemoryIndex::new(Arc::new(after_tags));
        assert_eq!(
            idx_after_tags
                .search(&SearchQuery::new("kubectl 17", false).unwrap())
                .len(),
            1
        );

        // Dirty 1 package out of 24 + partial reload.
        fs::write(
            &created[19].loaded_fragments[0].absolute_path,
            "fn updated_19() { println!(\"special_token_19\"); }\n",
        )
        .unwrap();
        let after_one = library.scan().unwrap();
        assert_eq!(after_one.snippets.len(), 24);
        let idx_after_one = MemoryIndex::new(Arc::new(after_one));
        let updated_hits =
            idx_after_one.search(&SearchQuery::new("special_token_19", false).unwrap());
        assert_eq!(updated_hits.len(), 1);
        assert_eq!(updated_hits[0].snippet_id, created[19].id);
    }

    #[test]
    fn scan_metadata_matches_scan_and_skips_section3_when_warm() {
        let temporary = tempfile::tempdir().unwrap();
        let library = Library::init(&temporary.path().join("ScanMeta.sniplib"), None).unwrap();

        let mut created = Vec::new();
        for index in 0..20 {
            let folder = match index % 3 {
                0 => Some("Ops/Docker".to_owned()),
                1 => Some("Lang/Rust".to_owned()),
                _ => None,
            };
            let snippet = create_snippet(
                &library,
                &CreateOptions {
                    title: format!("Meta-{index:02}"),
                    folder,
                    tags: vec![format!("t{}", index % 4)],
                    language: if index % 2 == 0 { "rust" } else { "bash" }.to_owned(),
                    content: format!("line 1 of {index}\nline 2 of {index}\n"),
                    readme: (index % 2 == 0).then(|| format!("# Readme {index}\n")),
                    note: (index % 3 == 0).then(|| format!("note {index}\n")),
                    pinned: index == 5,
                    ..CreateOptions::default()
                },
            )
            .unwrap();
            created.push(snippet);
        }

        let full = warm_cache(&library);

        let meta_catalog = load_validated_metadata(&library).unwrap().unwrap();
        assert_eq!(meta_catalog.library.id, full.library.id);
        assert_eq!(meta_catalog.folders, full.folders);
        assert_eq!(meta_catalog.tags, full.tags);
        assert_eq!(meta_catalog.snippets.len(), full.snippets.len());
        for (meta, snippet) in meta_catalog.snippets.iter().zip(&full.snippets) {
            assert_eq!(meta.id, snippet.id);
            assert_eq!(meta.title, snippet.title);
            assert_eq!(meta.folder, snippet.folder);
            assert_eq!(meta.tags, snippet.tags);
            assert_eq!(meta.pinned, snippet.pinned);
            assert_eq!(meta.locked, snippet.locked);
            assert_eq!(meta.created_at, snippet.created_at);
            assert_eq!(meta.modified_at, snippet.modified_at);
            assert_eq!(meta.fingerprint, snippet.fingerprint);
            assert_eq!(meta.fragments, snippet.loaded_fragments.len());
            assert_eq!(meta.content_bytes, snippet.content_bytes());
            assert_eq!(meta.package_path, snippet.package_path);
            assert_eq!(
                meta_catalog.citation_prefix(meta.id),
                full.citation_prefix(snippet.id)
            );
        }

        // Verify `load_validated_metadata` does not read Section 3 at all:
        // corrupting a byte in Section 3 leaves `load_validated_metadata` succeeding,
        // whereas `library.scan()` detects the Section 3 hash mismatch and heals.
        let path = cache_file_path(&library);
        let original_cache = fs::read(&path).unwrap();
        let mut corrupted_section3 = original_cache.clone();
        let last = corrupted_section3.len() - 1;
        corrupted_section3[last] ^= 0x55;
        fs::write(&path, &corrupted_section3).unwrap();
        assert!(load_validated_metadata(&library).unwrap().is_some());

        // Restore valid cache, then test external edit detection by `scan_metadata()`.
        fs::write(&path, &original_cache).unwrap();
        fs::write(
            &created[3].loaded_fragments[0].absolute_path,
            "externally updated body\n",
        )
        .unwrap();
        assert!(load_validated_metadata(&library).unwrap().is_none());
        let after_edit = library.scan_metadata().unwrap();
        let edited_meta = after_edit
            .snippets
            .iter()
            .find(|s| s.id == created[3].id)
            .unwrap();
        assert_eq!(
            edited_meta.content_bytes,
            "externally updated body\n".len()
                + created[3].readme.as_ref().map_or(0, String::len)
                + created[3].loaded_fragments[0]
                    .note_content
                    .as_ref()
                    .map_or(0, String::len)
        );
    }

    #[cfg(unix)]
    #[test]
    fn scan_metadata_catches_injected_symlink_in_attachments() {
        use std::os::unix::fs::symlink;

        let temporary = tempfile::tempdir().unwrap();
        let library = Library::init(&temporary.path().join("MetaSymlink.sniplib"), None).unwrap();
        let target = create_snippet(
            &library,
            &CreateOptions {
                title: "Safe".to_owned(),
                content: "ok\n".to_owned(),
                ..CreateOptions::default()
            },
        )
        .unwrap();

        let _ = warm_cache(&library);
        assert!(load_validated_metadata(&library).unwrap().is_some());

        let evil = target.package_path.join("attachments/evil");
        symlink("/etc/hosts", &evil).unwrap();
        assert!(load_validated_metadata(&library).unwrap().is_none());
        assert_eq!(
            library.scan_metadata().unwrap_err().kind,
            ErrorKind::Validation
        );
    }

    #[test]
    fn resolve_one_warm_cache_covers_all_selectors_external_edits_and_errors() {
        let temporary = tempfile::tempdir().unwrap();
        let library = Library::init(&temporary.path().join("ResolveOne.sniplib"), None).unwrap();

        let id_a = Uuid::parse_str("937caecb-a111-4000-8000-000000000001").unwrap();
        let id_b = Uuid::parse_str("937caecb-a222-4000-8000-000000000002").unwrap();
        let id_deadbeef = Uuid::parse_str("deadbeef-0000-4000-8000-000000000003").unwrap();

        let s_a = create_snippet(
            &library,
            &CreateOptions {
                id: Some(id_a),
                title: "Shared".to_owned(),
                folder: Some("FolderA".to_owned()),
                language: "rust".to_owned(),
                content: "fn a() {}\n".to_owned(),
                ..CreateOptions::default()
            },
        )
        .unwrap();
        let s_b = create_snippet(
            &library,
            &CreateOptions {
                id: Some(id_b),
                title: "Shared".to_owned(),
                folder: Some("FolderB".to_owned()),
                language: "bash".to_owned(),
                content: "echo b\n".to_owned(),
                ..CreateOptions::default()
            },
        )
        .unwrap();
        let s_deadbeef = create_snippet(
            &library,
            &CreateOptions {
                id: Some(id_deadbeef),
                title: "Literal#Title".to_owned(),
                folder: Some("Deep/Nested".to_owned()),
                language: "text".to_owned(),
                content: "first frag\n".to_owned(),
                ..CreateOptions::default()
            },
        )
        .unwrap();
        crate::service::add_fragment(
            &library,
            &s_deadbeef.id.to_string(),
            &crate::service::FragmentAddOptions {
                title: "Frag2".to_owned(),
                language: "text".to_owned(),
                content: "second frag\n".to_owned(),
                ..Default::default()
            },
        )
        .unwrap();
        let s_hash_title = create_snippet(
            &library,
            &CreateOptions {
                title: "deadbeef#2".to_owned(),
                language: "text".to_owned(),
                content: "literal hash title\n".to_owned(),
                ..CreateOptions::default()
            },
        )
        .unwrap();
        let mut extra_other = None;
        for index in 0..16 {
            let item = create_snippet(
                &library,
                &CreateOptions {
                    title: format!("Filler-{index:02}"),
                    folder: Some("Filler".to_owned()),
                    content: format!("filler {index}\n"),
                    ..CreateOptions::default()
                },
            )
            .unwrap();
            if index == 7 {
                extra_other = Some(item);
            }
        }
        let other = extra_other.unwrap();

        let catalog = warm_cache(&library);
        assert!(load_metadata_only(&library).unwrap().is_some());

        // 1. Full UUID (hyphenated and simple)
        assert_eq!(library.resolve_one(&id_a.to_string()).unwrap().id, id_a);
        assert_eq!(
            library.resolve_one(&id_b.simple().to_string()).unwrap().id,
            id_b
        );

        // 2. 8-char and shared 10-char UUID prefix + citation
        assert_eq!(library.resolve_one("deadbeef").unwrap().id, id_deadbeef);
        let (resolved_a, cit_a) = library.resolve_one_with_citation("937caecba1").unwrap();
        assert_eq!(resolved_a.id, id_a);
        assert_eq!(cit_a, "937caecba1");
        assert_eq!(cit_a, catalog.citation_prefix(id_a));

        // 3. Package path (with and without `snippets/` prefix)
        let rel_b = s_b
            .package_path
            .strip_prefix(library.snippets_dir())
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        assert_eq!(library.resolve_one(&rel_b).unwrap().id, id_b);
        assert_eq!(
            library
                .resolve_one(&format!("snippets/{rel_b}"))
                .unwrap()
                .id,
            id_b
        );

        // 4. Exact title & folder/title
        assert_eq!(
            library.resolve_one("Literal#Title").unwrap().id,
            id_deadbeef
        );
        assert_eq!(library.resolve_one("FolderA/Shared").unwrap().id, id_a);
        assert_eq!(
            library.resolve_one("Deep/Nested/Literal#Title").unwrap().id,
            id_deadbeef
        );

        // 5. `#n` citation vs literal title with `#`
        let (cited_snip, cited_frag, cit_dead) =
            library.resolve_one_citation("deadbeef#2").unwrap();
        assert_eq!(cited_snip.id, s_hash_title.id);
        assert_eq!(cited_frag, None);
        assert_eq!(cit_dead, catalog.citation_prefix(s_hash_title.id));

        let (cited_snip, cited_frag, cit_prefix) =
            library.resolve_one_citation("937caecba1#1").unwrap();
        assert_eq!(cited_snip.id, id_a);
        assert_eq!(cited_frag.as_deref(), Some("1"));
        assert_eq!(cit_prefix, "937caecba1");

        let err_whole = library.resolve_one("937caecba1#1").unwrap_err();
        assert_eq!(err_whole.kind, ErrorKind::Usage);
        assert!(err_whole.message.contains("whole snippet"));

        let err_twice = library
            .resolve_one_with_fragment("937caecba1#1", Some("1"))
            .unwrap_err();
        assert_eq!(err_twice.kind, ErrorKind::Usage);

        // 6. Ambiguous title produces byte-identical error & hint
        let expected_ambig = library.resolve_snippet(&catalog, "Shared").unwrap_err();
        let actual_ambig = library.resolve_one("Shared").unwrap_err();
        assert_eq!(actual_ambig.kind, expected_ambig.kind);
        assert_eq!(actual_ambig.message, expected_ambig.message);
        assert_eq!(actual_ambig.hint, expected_ambig.hint);

        // 7. Non-existent selector
        let expected_missing = library
            .resolve_snippet(&catalog, "DoesNotExist")
            .unwrap_err();
        let actual_missing = library.resolve_one("DoesNotExist").unwrap_err();
        assert_eq!(actual_missing.kind, expected_missing.kind);
        assert_eq!(actual_missing.message, expected_missing.message);
        assert_eq!(actual_missing.hint, expected_missing.hint);

        // 8. External edit to target snippet's content with warm cache
        fs::write(&s_a.loaded_fragments[0].absolute_path, "fn a_v2() {}\n").unwrap();
        let loaded_a = library.resolve_one("FolderA/Shared").unwrap();
        assert_eq!(loaded_a.loaded_fragments[0].content, "fn a_v2() {}\n");
        assert_ne!(loaded_a.fingerprint, s_a.fingerprint);

        // 9. External edit to a DIFFERENT snippet's title in snippet.toml
        let _ = warm_cache(&library);
        let other_manifest = other.package_path.join("snippet.toml");
        let retitled_toml = fs::read_to_string(&other_manifest)
            .unwrap()
            .replace("title = \"Filler-07\"", "title = \"ExternallyRenamed07\"");
        fs::write(&other_manifest, retitled_toml).unwrap();
        assert_eq!(
            library.resolve_one("ExternallyRenamed07").unwrap().id,
            other.id
        );
        assert_eq!(
            library.resolve_one("Filler-07").unwrap_err().kind,
            ErrorKind::NotFound
        );

        // 10. Hand-editing UUID inside snippet.toml falls back cleanly.
        let _ = warm_cache(&library);
        let edited_uuid = Uuid::parse_str("feedface-0000-4000-8000-000000000099").unwrap();
        let mutated_toml = fs::read_to_string(&other_manifest)
            .unwrap()
            .replace(&other.id.to_string(), &edited_uuid.to_string());
        fs::write(&other_manifest, mutated_toml).unwrap();
        assert_eq!(
            library.resolve_one(&edited_uuid.to_string()).unwrap().id,
            edited_uuid
        );
        assert_eq!(
            library.resolve_one(&other.id.to_string()).unwrap_err().kind,
            ErrorKind::NotFound
        );
    }

    #[cfg(unix)]
    #[test]
    fn resolve_one_rejects_injected_symlink_in_target_package_with_warm_cache() {
        use std::os::unix::fs::symlink;

        let temporary = tempfile::tempdir().unwrap();
        let library = Library::init(&temporary.path().join("ResolveSym.sniplib"), None).unwrap();
        let target = create_snippet(
            &library,
            &CreateOptions {
                title: "SymlinkTarget".to_owned(),
                folder: Some("Sec".to_owned()),
                content: "echo ok\n".to_owned(),
                ..CreateOptions::default()
            },
        )
        .unwrap();

        let _ = warm_cache(&library);
        assert!(load_metadata_only(&library).unwrap().is_some());

        let evil = target.package_path.join("attachments/evil");
        symlink("/etc/hosts", &evil).unwrap();
        assert_eq!(
            library
                .resolve_one(&target.id.to_string())
                .unwrap_err()
                .kind,
            ErrorKind::Validation
        );
        assert_eq!(
            library.resolve_one("SymlinkTarget").unwrap_err().kind,
            ErrorKind::Validation
        );
    }

    #[test]
    fn immediate_write_read_consistency_without_sleep() {
        let temporary = tempfile::tempdir().unwrap();
        let library = Library::init(&temporary.path().join("Immediate.sniplib"), None).unwrap();

        let seed = create_snippet(
            &library,
            &CreateOptions {
                title: "Seed".to_owned(),
                content: "seed\n".to_owned(),
                ..CreateOptions::default()
            },
        )
        .unwrap();
        let _ = library.scan().unwrap();

        // create -> immediate resolve_one
        let created = create_snippet(
            &library,
            &CreateOptions {
                title: "FreshlyCreated".to_owned(),
                folder: Some("NewDir".to_owned()),
                content: "fresh\n".to_owned(),
                ..CreateOptions::default()
            },
        )
        .unwrap();
        assert_eq!(
            library.resolve_one("FreshlyCreated").unwrap().id,
            created.id
        );
        assert_eq!(
            library.resolve_one(&created.id.to_string()).unwrap().id,
            created.id
        );

        // Re-warm and edit content -> immediate resolve_one
        let _ = library.scan().unwrap();
        let (edited, _) = crate::service::edit_snippet(
            &library,
            "FreshlyCreated",
            &crate::service::EditOptions {
                content: Some("updated body\n".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
        let got = library.resolve_one("FreshlyCreated").unwrap();
        assert_eq!(got.loaded_fragments[0].content, "updated body\n");
        assert_eq!(got.fingerprint, edited.fingerprint);

        // Re-warm and edit title -> immediate resolve_one(new_title) & NotFound(old_title)
        let _ = library.scan().unwrap();
        crate::service::edit_snippet(
            &library,
            &created.id.to_string(),
            &crate::service::EditOptions {
                title: Some("RenamedTitle".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(library.resolve_one("RenamedTitle").unwrap().id, created.id);
        assert_eq!(
            library.resolve_one("FreshlyCreated").unwrap_err().kind,
            ErrorKind::NotFound
        );

        // Re-warm and delete -> immediate resolve_one returns NotFound
        let _ = library.scan().unwrap();
        delete_snippet(&library, &seed.id.to_string(), None, false).unwrap();
        assert_eq!(
            library.resolve_one("Seed").unwrap_err().kind,
            ErrorKind::NotFound
        );
        assert_eq!(
            library.resolve_one(&seed.id.to_string()).unwrap_err().kind,
            ErrorKind::NotFound
        );
    }

    #[test]
    fn search_brief_cached_matches_memory_index_across_queries_and_filters() {
        use crate::domain::FolderFilter;
        use crate::search::{MemoryIndex, SearchQuery};

        let temporary = tempfile::tempdir().unwrap();
        let library = Library::init(&temporary.path().join("BriefSearch.sniplib"), None).unwrap();

        let shared_a = Uuid::parse_str("abcdef01-1111-4000-8000-000000000001").unwrap();
        let shared_b = Uuid::parse_str("abcdef01-2222-4000-8000-000000000002").unwrap();

        create_snippet(
            &library,
            &CreateOptions {
                id: Some(shared_a),
                title: "Kube Rollout".to_owned(),
                folder: Some("Ops/K8s".to_owned()),
                tags: vec!["k8s".to_owned(), "deploy".to_owned()],
                language: "bash".to_owned(),
                content: "kubectl rollout status deploy/web\n".to_owned(),
                readme: Some("Run kubectl carefully\n".to_owned()),
                ..CreateOptions::default()
            },
        )
        .unwrap();
        create_snippet(
            &library,
            &CreateOptions {
                id: Some(shared_b),
                title: "Übersicht Script".to_owned(),
                folder: Some("Ops/Misc".to_owned()),
                tags: vec!["ops".to_owned()],
                language: "bash".to_owned(),
                content: "echo kubectl café\n".to_owned(),
                note: Some("kubectl note line\n".to_owned()),
                ..CreateOptions::default()
            },
        )
        .unwrap();
        for index in 0..24 {
            create_snippet(
                &library,
                &CreateOptions {
                    title: format!("Generic-{index:02}"),
                    folder: Some(if index % 2 == 0 { "Dev" } else { "Ops/K8s" }.to_owned()),
                    tags: vec![if index % 3 == 0 { "rust" } else { "misc" }.to_owned()],
                    language: "rust".to_owned(),
                    content: format!("fn generic_{index}() {{ let x = {index}; }}\n"),
                    ..CreateOptions::default()
                },
            )
            .unwrap();
        }

        let catalog = Arc::new(warm_cache(&library));
        assert!(load_metadata_only(&library).unwrap().is_some());

        let index = MemoryIndex::new(Arc::clone(&catalog));
        let queries = vec![
            (SearchQuery::new("kubectl", false).unwrap(), None),
            (SearchQuery::new("kubectl", false).unwrap(), Some(1)),
            (
                SearchQuery::new("kubectl", false)
                    .unwrap()
                    .folder(Some(FolderFilter::exact("Ops/K8s"))),
                None,
            ),
            (
                SearchQuery::new("kubectl", false)
                    .unwrap()
                    .tag(Some("deploy")),
                None,
            ),
            (SearchQuery::new("café", false).unwrap(), None),
            (
                SearchQuery::new("xyznonexistenttoken", false).unwrap(),
                None,
            ),
            (SearchQuery::new("generic_15", false).unwrap(), None),
        ];

        for (query, limit) in &queries {
            let expected = serde_json::to_value(index.search_brief(query, *limit)).unwrap();
            let actual_via_public =
                serde_json::to_value(crate::search::search_brief(&library, query, *limit).unwrap())
                    .unwrap();
            assert_eq!(actual_via_public, expected);
            if query.ascii_trigram_needle().is_some() {
                let actual_cached = search_brief_cached(&library, query, *limit)
                    .unwrap()
                    .expect("ASCII trigram query should use selective-blob cache");
                assert_eq!(serde_json::to_value(actual_cached).unwrap(), expected);
            } else {
                assert!(
                    search_brief_cached(&library, query, *limit)
                        .unwrap()
                        .is_none()
                );
            }
        }

        // Verify short (<3 chars) and regex queries fall back cleanly and match parity.
        let short_q = SearchQuery::new("x", false).unwrap();
        assert!(
            search_brief_cached(&library, &short_q, None)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            serde_json::to_value(crate::search::search_brief(&library, &short_q, None).unwrap())
                .unwrap(),
            serde_json::to_value(index.search_brief(&short_q, None)).unwrap()
        );

        // Verify selective-blob read skips unrelated Section 3 blobs:
        // corrupt a byte inside package 0's ("Generic-00") content blob in Section 3.
        let meta = load_metadata_only(&library).unwrap().unwrap();
        assert_eq!(meta.meta.packages[0].manifest.title, "Generic-00");
        let corrupt_pos =
            usize::try_from(meta.content_offset + meta.meta.packages[0].content_blob_offset + 5)
                .unwrap();
        let path = cache_file_path(&library);
        let saved_cache = fs::read(&path).unwrap();
        let mut modified_cache = saved_cache.clone();
        modified_cache[corrupt_pos] ^= 0x55;
        fs::write(&path, &modified_cache).unwrap();

        let miss_q = SearchQuery::new("xyznonexistenttoken", false).unwrap();
        assert_eq!(
            search_brief_cached(&library, &miss_q, None)
                .unwrap()
                .unwrap()
                .total,
            0
        );
        let rare_q = SearchQuery::new("generic_15", false).unwrap();
        let rare_cached = search_brief_cached(&library, &rare_q, None)
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::to_value(rare_cached).unwrap(),
            serde_json::to_value(index.search_brief(&rare_q, None)).unwrap()
        );
        fs::write(&path, &saved_cache).unwrap();
    }

    #[test]
    fn doctor_repair_removes_corrupt_cache_and_keeps_valid_cache() {
        let temporary = tempfile::tempdir().unwrap();
        let library = Library::init(&temporary.path().join("DoctorCache.sniplib"), None).unwrap();
        create_snippet(
            &library,
            &CreateOptions {
                title: "DoctorTarget".to_owned(),
                content: "echo ok\n".to_owned(),
                ..CreateOptions::default()
            },
        )
        .unwrap();

        let _ = library.scan().unwrap();
        let path = cache_file_path(&library);
        let valid_bytes = fs::read(&path).unwrap();

        // Healthy cache stays untouched on doctor --repair, with no spurious repaired lines.
        let healthy = crate::service::doctor(&library, true);
        assert!(healthy.ok);
        assert!(healthy.repaired.is_empty());
        assert!(path.exists());

        // Corrupt cache: doctor(..., false) does not remove it; doctor(..., true) removes it cleanly.
        let mut corrupt = valid_bytes.clone();
        let last = corrupt.len() - 1;
        corrupt[last] ^= 0xFF;
        fs::write(&path, &corrupt).unwrap();

        let check_only = crate::service::doctor(&library, false);
        assert!(check_only.ok);
        assert!(path.exists());

        let repaired = crate::service::doctor(&library, true);
        assert!(repaired.ok);
        assert!(repaired.repaired.is_empty());
        assert!(!path.exists());
    }
}

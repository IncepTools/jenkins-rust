use std::collections::BTreeMap;
use std::ops::Bound;

use serde::{Deserialize, Serialize};

use crate::{ArtifactError, ArtifactPath};

/// Current format of `manifest.json`. Bump it, and keep reading old versions, when the layout
/// changes (R9).
pub const MANIFEST_FORMAT: u32 = 1;
/// Current format of an upload's `meta.json`.
pub const UPLOAD_FORMAT: u32 = 1;
/// Length of an upload id: 16 random bytes as lowercase hex.
pub(crate) const UPLOAD_ID_LEN: usize = 32;

/// Per-build index of committed artifacts: relative path to file. Readers trust only what the
/// manifest lists; uploads it does not name are invisible.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// Format version, see [`MANIFEST_FORMAT`].
    pub format: u32,
    /// Committed files by relative path, sorted.
    pub files: BTreeMap<String, FileEntry>,
}

/// One committed file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileEntry {
    /// Upload holding the bytes (`uploads/<id>/` under the build prefix).
    pub upload: String,
    /// File size in bytes.
    pub size: u64,
    /// SHA-256 of the whole file, lowercase hex.
    pub sha256: String,
}

/// Record of one finished upload, written after all its chunks (`uploads/<id>/meta.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UploadRecord {
    /// Format version, see [`UPLOAD_FORMAT`].
    pub format: u32,
    /// Relative path the upload was sent for.
    pub path: String,
    /// File size in bytes.
    pub size: u64,
    /// SHA-256 of the whole file, lowercase hex.
    pub sha256: String,
    /// Bytes per chunk; every chunk but the last is exactly this long.
    pub chunk_bytes: u64,
    /// SHA-256 of each chunk in order, lowercase hex.
    pub chunks: Vec<String>,
}

impl Default for Manifest {
    fn default() -> Self {
        Self {
            format: MANIFEST_FORMAT,
            files: BTreeMap::new(),
        }
    }
}

/// Kind of a path inside an archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    /// A committed file.
    File,
    /// A directory: some file lies below it.
    Directory,
}

/// One entry returned by [`Manifest::list`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListEntry {
    /// Child name, or the path relative to the root when listing recursively.
    pub name: String,
    /// File or directory.
    pub kind: EntryKind,
    /// File size (0 for directories).
    pub size: u64,
    /// File SHA-256 as lowercase hex (`None` for directories).
    pub sha256: Option<String>,
}

/// What [`Manifest::stat`] found at a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatInfo {
    /// Whether the build has a committed archive at all.
    pub archived: bool,
    /// `None` if nothing is archived at the path.
    pub kind: Option<EntryKind>,
    /// File size (0 otherwise).
    pub size: u64,
    /// File SHA-256 as lowercase hex.
    pub sha256: Option<String>,
}

/// One page of a listing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ListPage {
    /// Entries, sorted by name.
    pub entries: Vec<ListEntry>,
    /// Token for the next page; `None` on the last page.
    pub next_page_token: Option<String>,
    /// Whether the build has a committed archive.
    pub archived: bool,
}

impl Manifest {
    /// Checks the format and every recorded path, upload id and hash.
    pub fn validate(&self) -> Result<(), ArtifactError> {
        if self.format != MANIFEST_FORMAT {
            return Err(ArtifactError::UnsupportedFormat(self.format));
        }
        for (path, entry) in &self.files {
            ArtifactPath::new(path.as_str())
                .map_err(|_| ArtifactError::Corrupt(format!("manifest lists bad path {path:?}")))?;
            if !is_upload_id(&entry.upload) || !is_sha256_hex(&entry.sha256) {
                return Err(ArtifactError::Corrupt(format!(
                    "manifest entry {path:?} is malformed"
                )));
            }
        }
        Ok(())
    }

    /// Total bytes of all files.
    pub fn total_bytes(&self) -> u64 {
        self.files
            .values()
            .fold(0u64, |sum, e| sum.saturating_add(e.size))
    }

    /// Describes `path` (`None` is the root directory).
    pub fn stat(&self, path: Option<&ArtifactPath>) -> StatInfo {
        let mut info = StatInfo {
            archived: true,
            kind: None,
            size: 0,
            sha256: None,
        };
        let Some(path) = path else {
            info.kind = Some(EntryKind::Directory);
            return info;
        };
        if let Some(entry) = self.files.get(path.as_str()) {
            info.kind = Some(EntryKind::File);
            info.size = entry.size;
            info.sha256 = Some(entry.sha256.clone());
        } else if self.below(Some(path)).next().is_some() {
            info.kind = Some(EntryKind::Directory);
        }
        info
    }

    /// Lists `dir` (`None` is the root): its direct children, or with `recursive` every file
    /// below it. Returns at most `limit` entries (at least 1) after `page_token`.
    pub fn list(
        &self,
        dir: Option<&ArtifactPath>,
        page_token: &str,
        limit: usize,
        recursive: bool,
    ) -> ListPage {
        let limit = limit.max(1);
        let after = if page_token.is_empty() {
            Bound::Unbounded
        } else {
            Bound::Excluded(page_token)
        };
        let all: BTreeMap<&str, ListEntry> = if recursive {
            self.below(dir)
                .map(|(path, e)| (path.as_str(), file_entry(path.clone(), e)))
                .collect()
        } else {
            let skip = dir.map_or(0, |d| d.as_str().len().saturating_add(1));
            let mut children = BTreeMap::new();
            for (path, e) in self.below(dir) {
                let rest = path.get(skip..).unwrap_or_default();
                match rest.split_once('/') {
                    Some((name, _)) => {
                        children.entry(name).or_insert_with(|| ListEntry {
                            name: name.to_owned(),
                            kind: EntryKind::Directory,
                            size: 0,
                            sha256: None,
                        });
                    }
                    None => {
                        children.insert(rest, file_entry(rest.to_owned(), e));
                    }
                }
            }
            children
        };
        let mut page = all.range::<str, _>((after, Bound::Unbounded));
        let entries: Vec<ListEntry> = page.by_ref().take(limit).map(|(_, e)| e.clone()).collect();
        let next_page_token = match (page.next(), entries.last()) {
            (Some(_), Some(last)) => Some(last.name.clone()),
            _ => None,
        };
        ListPage {
            entries,
            next_page_token,
            archived: true,
        }
    }

    /// Files strictly below `dir` (every file for the root), in path order.
    fn below<'a>(
        &'a self,
        dir: Option<&ArtifactPath>,
    ) -> impl Iterator<Item = (&'a String, &'a FileEntry)> + 'a {
        let prefix = dir.map_or_else(String::new, |d| format!("{}/", d.as_str()));
        self.files
            .range::<str, _>((Bound::Included(prefix.as_str()), Bound::Unbounded))
            .take_while(move |(p, _)| p.starts_with(&prefix))
    }
}

fn file_entry(name: String, e: &FileEntry) -> ListEntry {
    ListEntry {
        name,
        kind: EntryKind::File,
        size: e.size,
        sha256: Some(e.sha256.clone()),
    }
}

impl UploadRecord {
    /// Checks the format and that the chunk list matches the size.
    pub fn validate(&self) -> Result<(), ArtifactError> {
        if self.format != UPLOAD_FORMAT {
            return Err(ArtifactError::UnsupportedFormat(self.format));
        }
        if self.chunk_bytes == 0 {
            return Err(ArtifactError::Corrupt(
                "upload record has chunk_bytes 0".into(),
            ));
        }
        let expected = self.size.div_ceil(self.chunk_bytes);
        if u64::try_from(self.chunks.len()).ok() != Some(expected) {
            return Err(ArtifactError::Corrupt(format!(
                "upload record lists {} chunks for {} bytes",
                self.chunks.len(),
                self.size
            )));
        }
        if !is_sha256_hex(&self.sha256) || !self.chunks.iter().all(|c| is_sha256_hex(c)) {
            return Err(ArtifactError::Corrupt(
                "upload record has a bad hash".into(),
            ));
        }
        Ok(())
    }
}

/// Whether `id` has the server's upload id format.
pub(crate) fn is_upload_id(id: &str) -> bool {
    id.len() == UPLOAD_ID_LEN && is_lower_hex(id)
}

fn is_sha256_hex(text: &str) -> bool {
    text.len() == 64 && is_lower_hex(text)
}

fn is_lower_hex(text: &str) -> bool {
    text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Lowercase hex of `bytes`.
pub(crate) fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        // Both nibbles are below 16, so `from_digit` always succeeds.
        out.push(char::from_digit(u32::from(b >> 4), 16).unwrap_or('0'));
        out.push(char::from_digit(u32::from(b & 0x0f), 16).unwrap_or('0'));
    }
    out
}

/// Parses 64 lowercase hex digits into 32 bytes.
pub(crate) fn unhex32(text: &str) -> Option<[u8; 32]> {
    if !is_sha256_hex(text) {
        return None;
    }
    let mut out = [0u8; 32];
    for (slot, pair) in out.iter_mut().zip(text.as_bytes().chunks_exact(2)) {
        let s = std::str::from_utf8(pair).ok()?;
        *slot = u8::from_str_radix(s, 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(size: u64) -> FileEntry {
        FileEntry {
            upload: "0".repeat(32),
            size,
            sha256: "a".repeat(64),
        }
    }

    fn manifest(paths: &[&str]) -> Manifest {
        let mut m = Manifest::default();
        for p in paths {
            m.files.insert((*p).to_owned(), entry(1));
        }
        m
    }

    fn names(page: &ListPage) -> Vec<&str> {
        page.entries.iter().map(|e| e.name.as_str()).collect()
    }

    #[test]
    fn lists_children_sorted_with_implied_directories() {
        let m = manifest(&["a-x", "a/b", "a/c/d", "z"]);
        let root = m.list(None, "", 10, false);
        assert_eq!(names(&root), ["a", "a-x", "z"]);
        assert_eq!(root.entries[0].kind, EntryKind::Directory);
        let a = ArtifactPath::new("a").unwrap();
        assert_eq!(names(&m.list(Some(&a), "", 10, false)), ["b", "c"]);
        assert_eq!(names(&m.list(Some(&a), "", 10, true)), ["a/b", "a/c/d"]);
    }

    #[test]
    fn pages_follow_the_token() {
        let m = manifest(&["a", "b", "c"]);
        let p1 = m.list(None, "", 2, false);
        assert_eq!(names(&p1), ["a", "b"]);
        let token = p1.next_page_token.unwrap();
        let p2 = m.list(None, &token, 2, false);
        assert_eq!(names(&p2), ["c"]);
        assert!(p2.next_page_token.is_none());
    }

    #[test]
    fn stat_kinds() {
        let m = manifest(&["dir/file"]);
        let p = |s: &str| ArtifactPath::new(s).unwrap();
        assert_eq!(m.stat(None).kind, Some(EntryKind::Directory));
        assert_eq!(m.stat(Some(&p("dir"))).kind, Some(EntryKind::Directory));
        assert_eq!(m.stat(Some(&p("dir/file"))).kind, Some(EntryKind::File));
        assert_eq!(m.stat(Some(&p("di"))).kind, None);
    }

    #[test]
    fn manifest_format_is_pinned() {
        let m = manifest(&["x"]);
        let json = serde_json::to_string(&m).unwrap();
        assert_eq!(
            json,
            format!(
                "{{\"format\":1,\"files\":{{\"x\":{{\"upload\":\"{}\",\"size\":1,\"sha256\":\"{}\"}}}}}}",
                "0".repeat(32),
                "a".repeat(64)
            )
        );
    }

    #[test]
    fn hex_roundtrip() {
        let bytes = [0xab_u8; 32];
        assert_eq!(unhex32(&hex(&bytes)), Some(bytes));
        assert_eq!(unhex32("zz"), None);
    }
}

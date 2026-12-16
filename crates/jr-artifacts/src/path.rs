use std::fmt;

use crate::ArtifactError;

/// Maximum length of an artifact path, in bytes of UTF-8.
pub const MAX_PATH_BYTES: usize = 4096;
/// Maximum length of one path segment (a file or directory name), in bytes of UTF-8.
pub const MAX_SEGMENT_BYTES: usize = 255;

/// A validated, relative artifact path such as `target/app.jar`.
///
/// Paths are `/`-separated and relative to the build's archive root. Unlike a storage
/// [`jr_storage::Key`], they may hold any Unicode file name, because they only live inside the
/// manifest; file bytes are stored under server-chosen keys. The same traversal rules as for
/// keys apply, and this is a security boundary (`docs/08-security.md`): rejected are empty
/// paths, a leading or trailing `/` (absolute paths), empty, `.` and `..` segments, `\`
/// (a Windows separator), NUL and other control characters, a Windows drive (`C:`) as the
/// first segment, a segment over [`MAX_SEGMENT_BYTES`] and a path over [`MAX_PATH_BYTES`].
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ArtifactPath(String);

impl ArtifactPath {
    /// Validates and creates a path.
    pub fn new(path: impl Into<String>) -> Result<Self, ArtifactError> {
        let path = path.into();
        validate(&path)?;
        Ok(Self(path))
    }

    /// The path as a string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Validates a directory for `List` and `Stat`: `""` (the root) or a valid [`ArtifactPath`].
pub fn parse_dir(dir: &str) -> Result<Option<ArtifactPath>, ArtifactError> {
    if dir.is_empty() {
        Ok(None)
    } else {
        ArtifactPath::new(dir).map(Some)
    }
}

fn validate(path: &str) -> Result<(), ArtifactError> {
    let bad = |why: &str| Err(ArtifactError::InvalidPath(why.to_owned()));
    if path.is_empty() {
        return bad("path is empty");
    }
    if path.len() > MAX_PATH_BYTES {
        return bad("path is longer than 4096 bytes");
    }
    if path.chars().any(|c| c == '\\' || c.is_control()) {
        return bad("path contains '\\' or a control character");
    }
    if path.starts_with('/') {
        return bad("path is absolute");
    }
    for (i, segment) in path.split('/').enumerate() {
        if segment.is_empty() || segment == "." || segment == ".." {
            return bad("path has an empty, '.' or '..' segment");
        }
        if segment.len() > MAX_SEGMENT_BYTES {
            return bad("a path segment is longer than 255 bytes");
        }
        if i == 0 && is_drive(segment) {
            return bad("path starts with a drive letter");
        }
    }
    Ok(())
}

fn is_drive(segment: &str) -> bool {
    let b = segment.as_bytes();
    b.len() == 2 && b.first().is_some_and(u8::is_ascii_alphabetic) && b.get(1) == Some(&b':')
}

impl fmt::Display for ArtifactPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for ArtifactPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ArtifactPath({:?})", self.0)
    }
}

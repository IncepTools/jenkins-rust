use std::fmt;

/// Maximum key length in bytes. Matches common object-store limits.
pub const MAX_KEY_LEN: usize = 1024;

/// A validated storage key such as `builds/6a6f62/42/seg-000000.zst`.
///
/// Keys are `/`-separated segments of ASCII letters, digits, `-`, `_` and `.`. A key can never
/// escape its store: empty segments, `.` and `..` segments, leading or trailing `/`, and any
/// other character are rejected. This is a security boundary
/// (see `docs/08-security.md`, path traversal).
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Key(String);

/// Suffix reserved for temporary files written by [`crate::LocalFsStore`].
pub(crate) const RESERVED_SUFFIX: &str = ".jr-tmp";

/// Why a key was rejected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeyError {
    /// The key is empty.
    #[error("key is empty")]
    Empty,
    /// The key is longer than [`MAX_KEY_LEN`].
    #[error("key is longer than the maximum of 1024 bytes")]
    TooLong,
    /// A segment is empty, `.` or `..`.
    #[error("key has an empty, '.' or '..' segment")]
    BadSegment,
    /// The key contains a character outside the allowed set.
    #[error("key contains a forbidden character {0:?}")]
    BadChar(char),
    /// The key ends with a suffix reserved for internal temporary files.
    #[error("key uses a reserved suffix")]
    Reserved,
}

impl Key {
    /// Validates and creates a key.
    pub fn new(key: impl Into<String>) -> Result<Self, KeyError> {
        let key = key.into();
        if key.is_empty() {
            return Err(KeyError::Empty);
        }
        if key.len() > MAX_KEY_LEN {
            return Err(KeyError::TooLong);
        }
        if let Some(c) = key
            .chars()
            .find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/')))
        {
            return Err(KeyError::BadChar(c));
        }
        if key
            .split('/')
            .any(|s| s.is_empty() || s == "." || s == "..")
        {
            return Err(KeyError::BadSegment);
        }
        if key.ends_with(RESERVED_SUFFIX) {
            return Err(KeyError::Reserved);
        }
        Ok(Self(key))
    }

    /// Appends one or more `/`-separated segments, validating the result.
    pub fn join(&self, rest: &str) -> Result<Self, KeyError> {
        Self::new(format!("{}/{rest}", self.0))
    }

    /// The key as a string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Key({:?})", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_normal_keys() {
        for k in [
            "a",
            "builds/6a6f62/42/manifest.json",
            "seg-000001.zst",
            "A_b-c.d/e",
        ] {
            assert!(Key::new(k).is_ok(), "{k}");
        }
    }

    #[test]
    fn rejects_traversal_and_odd_paths() {
        assert_eq!(Key::new(""), Err(KeyError::Empty));
        for k in ["..", "a/../b", "./a", "a/.", "/a", "a/", "a//b"] {
            assert_eq!(Key::new(k), Err(KeyError::BadSegment), "{k}");
        }
    }

    #[test]
    fn rejects_forbidden_characters() {
        for (k, c) in [
            ("a b", ' '),
            ("a\\b", '\\'),
            ("a:b", ':'),
            ("é", 'é'),
            ("a\0b", '\0'),
        ] {
            assert_eq!(Key::new(k), Err(KeyError::BadChar(c)), "{k:?}");
        }
    }

    #[test]
    fn rejects_too_long() {
        assert_eq!(
            Key::new("a".repeat(MAX_KEY_LEN + 1)),
            Err(KeyError::TooLong)
        );
        assert!(Key::new("a".repeat(MAX_KEY_LEN)).is_ok());
    }

    #[test]
    fn rejects_reserved_suffix() {
        assert_eq!(Key::new("a/b.jr-tmp"), Err(KeyError::Reserved));
    }

    #[test]
    fn join_validates() {
        let base = Key::new("builds/1").unwrap();
        assert_eq!(base.join("log").unwrap().as_str(), "builds/1/log");
        assert!(base.join("../x").is_err());
    }
}

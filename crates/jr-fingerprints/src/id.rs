//! [`FingerprintId`]: the validated MD5 id of a fingerprint, and its storage key.

use std::fmt;

use jr_storage::{Key, KeyError};

use crate::FingerprintError;

/// Length of an id in characters: an MD5 digest in hex.
pub const ID_LEN: usize = 32;

/// Top-level key prefix of every fingerprint record.
pub(crate) const ROOT: &str = "fp";

/// The id of a fingerprint: the file's MD5 as exactly 32 lowercase hex characters.
///
/// This is the form `hudson.model.Fingerprint.getHashString()` returns (`Util.toHexString`,
/// which uses `java.util.HexFormat.of()`, lowercase). Anything else is rejected, so an id can
/// never escape its storage key.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FingerprintId(String);

impl FingerprintId {
    /// Validates `id`.
    ///
    /// # Errors
    ///
    /// [`FingerprintError::InvalidId`] unless `id` is 32 characters of `0-9a-f`.
    pub fn parse(id: &str) -> Result<Self, FingerprintError> {
        let valid =
            id.len() == ID_LEN && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        if valid {
            Ok(Self(id.to_owned()))
        } else {
            Err(FingerprintError::InvalidId(describe(id)))
        }
    }

    /// The id as a string.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The storage key: `fp/<xx>/<yy>/<id>`, where `xx` and `yy` are the first two pairs of
    /// characters of the id. This mirrors the `fingerprints/<xx>/<yy>/` sharding of Jenkins'
    /// `FileFingerprintStorage`, so no prefix holds more than 1/65536 of the records.
    pub fn key(&self) -> Result<Key, KeyError> {
        Key::new(format!(
            "{ROOT}/{}/{}/{}",
            self.shard(),
            self.0.get(2..4).unwrap_or_default(),
            self.0
        ))
    }

    /// The first-level shard: the first two characters of the id.
    pub(crate) fn shard(&self) -> &str {
        self.0.get(..2).unwrap_or_default()
    }

    /// The largest possible id in first-level shard `shard` (`<xx>` followed by `f`s).
    pub(crate) fn last_in_shard(shard: u8) -> Self {
        Self(format!("{shard:02x}{}", "f".repeat(ID_LEN - 2)))
    }

    /// The first-level shard as a number.
    pub(crate) fn shard_index(&self) -> u8 {
        u8::from_str_radix(self.shard(), 16).unwrap_or(0)
    }

    /// Parses the id back from a storage key, if `key` has exactly the layout of [`Self::key`].
    pub(crate) fn from_key(key: &Key) -> Option<Self> {
        let mut parts = key.as_str().split('/');
        let (root, xx, yy, id, rest) = (
            parts.next()?,
            parts.next()?,
            parts.next()?,
            parts.next()?,
            parts.next(),
        );
        let id = Self::parse(id).ok()?;
        let layout_ok =
            root == ROOT && rest.is_none() && xx == id.shard() && Some(yy) == id.0.get(2..4);
        layout_ok.then_some(id)
    }
}

/// A short, safe description of a rejected id for error messages: length and up to 40
/// characters, with control characters escaped by `{:?}`.
fn describe(id: &str) -> String {
    let shown: String = id.chars().take(40).collect();
    let more = if id.chars().count() > 40 { "..." } else { "" };
    format!(
        "{shown:?}{more} ({} bytes); expected {ID_LEN} lowercase hex characters",
        id.len()
    )
}

impl fmt::Display for FingerprintId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for FingerprintId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FingerprintId({})", self.0)
    }
}

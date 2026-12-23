//! SHA-256 for stored chunks and whole files.
//!
//! Uses `ring`'s SHA-256, which is already linked into the binary for TLS (rustls with the
//! `ring` provider). It has assembly for the common CPUs (SHA extensions where present, AVX2
//! or NEON otherwise), where the portable `sha2` code it replaces does not. The digest is the
//! same SHA-256, so stored hashes, the record format and the wire contract do not change.
//! Measured locally on one machine (Apple M-series, 1 MiB): `sha2` 1.80 ms, `ring` 0.31 ms. See
//! `docs/components/artifacts.md`, "Read path performance".

use ring::digest::{Context, SHA256};

/// SHA-256 of `data`.
pub(crate) fn sha256(data: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    out.copy_from_slice(ring::digest::digest(&SHA256, data).as_ref());
    out
}

/// Incremental SHA-256 of a whole file.
#[derive(Clone)]
pub(crate) struct FileHasher(Context);

impl Default for FileHasher {
    fn default() -> Self {
        Self(Context::new(&SHA256))
    }
}

impl FileHasher {
    /// Adds `data`.
    pub(crate) fn update(&mut self, data: &[u8]) {
        self.0.update(data);
    }

    /// The digest of everything added.
    pub(crate) fn finish(self) -> [u8; 32] {
        let mut out = [0u8; 32];
        out.copy_from_slice(self.0.finish().as_ref());
        out
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;
    use crate::manifest::hex;

    /// FIPS 180-2 test vectors, so a library change cannot change the stored hashes.
    #[test]
    fn known_answers() {
        assert_eq!(
            hex(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let mut h = FileHasher::default();
        for part in [
            &b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"[..20],
            &b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"[20..],
        ] {
            h.update(part);
        }
        assert_eq!(
            hex(&h.finish()),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    /// Same digest as the `sha2` crate used before, on chunk-sized random-looking data.
    #[test]
    fn matches_sha2() {
        use sha2::Digest;
        let data: Vec<u8> = (0..300_000u32)
            .map(|i| i.wrapping_mul(2_654_435_761).to_le_bytes()[1])
            .collect();
        assert_eq!(
            sha256(&data).as_slice(),
            sha2::Sha256::digest(&data).as_slice()
        );
    }
}

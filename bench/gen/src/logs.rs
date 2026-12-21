//! Console log text.
//!
//! # Console notes
//!
//! Stock Jenkins hides machine-readable notes in a console log. `hudson.console.ConsoleNote`
//! (in `jenkins/core/src/main/java/hudson/console/ConsoleNote.java`) frames each one as
//! `PREAMBLE_STR` (`ESC[8mha:`), then base64 text, then `POSTAMBLE_STR` (`ESC[0m`). Inside the
//! base64, `encodeToBytes` writes, with `DataOutputStream` (big-endian):
//!
//! | Field | Size | Value written by Jenkins |
//! |---|---|---|
//! | MAC length | 4 bytes | `-mac.length` (negative marks the signed format) |
//! | MAC | `mac.length` bytes | HMAC of the payload under the controller key `ConsoleNote.MAC` |
//! | payload length | 4 bytes | `sz` |
//! | payload | `sz` bytes | gzip'd Java serialization of the note object |
//!
//! When the HTML console page renders, `ConsoleAnnotationOutputStream` calls
//! `ConsoleNote.readFrom`, which allocates `new byte[macSz]` and `new byte[sz]` straight from
//! those two length fields, *then* checks the postamble, and only then verifies the MAC
//! (`MAC.checkMac`, throwing `IOException("MAC mismatch")`). The caller catches the exception,
//! logs it at `FINE` and drops the note. The plain-text console uses `ConsoleNote.skip`, which
//! skips the same two lengths.
//!
//! A real, signed note can't be generated here: the key behind `ConsoleNote.MAC` is the
//! controller's own (`HMACConfidentialKey` generates and stores it in the confidential store
//! under `$JENKINS_HOME/secrets/`, which tools must never read). So the generator writes notes
//! that are **well-formed, with a MAC that doesn't verify**: the signed layout, a 32-byte MAC field (the
//! length of an `HmacSHA256` code, the `HMACConfidentialKey` default), a payload length that
//! matches the bytes that follow and is at most [`MAX_NOTE_PAYLOAD`], and random MAC and
//! payload bytes. Jenkins reads the whole note, allocates at most a few hundred bytes, fails
//! the MAC check and drops the note, as it does for a note from another controller.
//!
//! The total encoded length is kept a multiple of 3, so the base64 has no `=` padding and the
//! postamble starts right after the last base64 group. Real notes are 150 to 250 base64
//! characters; these are 148 to 240.
//!
//! An earlier version wrote `////` plus random base64. That decodes to a random payload
//! length, so `readFrom` allocated arrays up to 2 GiB per note: in the Phase 0 benchmark the
//! HTML console page spent most of its time in full GCs.

use crate::rng::Rng;
use crate::spec::LogShape;

const PREAMBLE: &[u8] = b"\x1b[8mha:";
const POSTAMBLE: &[u8] = b"\x1b[0m";
const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Length of the MAC field: an `HmacSHA256` code, which `ConsoleNote.MAC` doesn't shorten.
pub const NOTE_MAC_LEN: usize = 32;

/// Largest payload length a generated note declares, so a reader never allocates more.
pub const MAX_NOTE_PAYLOAD: usize = 256;

/// Smallest generated payload; payloads are `MIN + 3k` bytes so the encoded note has no
/// base64 padding (4 + 32 + 4 + 71 = 111 bytes, a multiple of 3).
const MIN_NOTE_PAYLOAD: usize = 71;

/// Number of payload sizes (`MIN_NOTE_PAYLOAD + 3k` for `k` in `0..NOTE_PAYLOAD_STEPS`).
const NOTE_PAYLOAD_STEPS: usize = 24;

// The largest generated payload (140 bytes) stays within the declared bound.
const _: () = assert!(MIN_NOTE_PAYLOAD + 3 * (NOTE_PAYLOAD_STEPS - 1) <= MAX_NOTE_PAYLOAD);

/// Standard base64 with `=` padding, as `java.util.Base64.getEncoder()` writes it.
fn base64(data: &[u8], out: &mut Vec<u8>) {
    let sym = |v: u32| {
        B64.get(usize::try_from(v & 0x3f).unwrap_or(0))
            .copied()
            .unwrap_or(b'A')
    };
    for chunk in data.chunks(3) {
        let b0 = u32::from(chunk.first().copied().unwrap_or(0));
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(sym(n >> 18));
        out.push(sym(n >> 12));
        out.push(if chunk.len() > 1 { sym(n >> 6) } else { b'=' });
        out.push(if chunk.len() > 2 { sym(n) } else { b'=' });
    }
}

/// A console log being written, with the byte offsets Pipeline's `log-index` needs.
#[derive(Debug)]
pub struct Log<'r> {
    rng: &'r mut Rng,
    shape: LogShape,
    bytes: Vec<u8>,
}

impl<'r> Log<'r> {
    /// Starts an empty log.
    pub fn new(rng: &'r mut Rng, shape: LogShape, capacity: usize) -> Self {
        Self {
            rng,
            shape,
            bytes: Vec::with_capacity(capacity),
        }
    }

    /// Current length in bytes.
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Whether nothing was written.
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// A plain line.
    pub fn line(&mut self, text: &str) {
        self.bytes.extend_from_slice(text.as_bytes());
        self.bytes.push(b'\n');
    }

    /// A hidden console note (only in the `pipeline` shape). See the module docs for the
    /// layout and why its lengths are bounded.
    fn note(&mut self) {
        if self.shape != LogShape::Pipeline {
            return;
        }
        let steps = u64::try_from(NOTE_PAYLOAD_STEPS).unwrap_or(1);
        let steps = usize::try_from(self.rng.below(steps)).unwrap_or(0);
        let sz = MIN_NOTE_PAYLOAD + 3 * steps;
        // Both lengths are small constants, so the conversions can't fail.
        let mac_len = i32::try_from(NOTE_MAC_LEN).unwrap_or(0);
        let sz_field = i32::try_from(sz).unwrap_or(0);
        let mut mac = [0u8; NOTE_MAC_LEN];
        self.rng.fill(&mut mac);
        let mut payload = vec![0u8; sz];
        self.rng.fill(&mut payload);
        let mut raw = Vec::with_capacity(4 + NOTE_MAC_LEN + 4 + sz);
        raw.extend_from_slice(&(-mac_len).to_be_bytes());
        raw.extend_from_slice(&mac);
        raw.extend_from_slice(&sz_field.to_be_bytes());
        raw.extend_from_slice(&payload);
        self.bytes.extend_from_slice(PREAMBLE);
        base64(&raw, &mut self.bytes);
        self.bytes.extend_from_slice(POSTAMBLE);
    }

    /// A line with a console note in front, as Pipeline writes `[Pipeline] ...` lines.
    pub fn noted_line(&mut self, text: &str) {
        self.note();
        self.line(text);
    }

    /// Build-tool output until the log reaches `target` bytes.
    pub fn body(&mut self, target: usize) {
        let mut n: u64 = 0;
        while self.bytes.len() < target {
            n += 1;
            let colour = self.shape != LogShape::Plain && self.rng.chance(25);
            let text = match self.rng.below(6) {
                0 => format!("+ make -j4 target-{n}"),
                1 => format!(
                    "[INFO] Compiling module-{} ({} source files)",
                    self.rng.below(64),
                    self.rng.below(500)
                ),
                2 => format!(
                    "    at com.example.service.Handler{}.process(Handler.java:{})",
                    self.rng.below(40),
                    self.rng.below(900)
                ),
                3 => format!(
                    "Downloaded from central: https://repo.example.invalid/maven2/org/example/lib-{}/1.{}/lib.jar ({} kB)",
                    self.rng.below(300),
                    self.rng.below(20),
                    self.rng.below(5000)
                ),
                4 => format!(
                    "test_case_{n} ... ok ({}.{:03}s)",
                    self.rng.below(3),
                    self.rng.below(1000)
                ),
                _ => format!(
                    "[WARNING] deprecated API used in file{}.c:{}",
                    n % 97,
                    n % 811
                ),
            };
            if colour {
                let code = match self.rng.below(3) {
                    0 => "32",
                    1 => "33",
                    _ => "1;31",
                };
                self.line(&format!("\x1b[{code}m{text}\x1b[0m"));
            } else {
                self.line(&text);
            }
        }
    }

    /// The finished bytes.
    pub fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_has_no_escapes_and_reaches_target() {
        let mut rng = Rng::new(1);
        let mut log = Log::new(&mut rng, LogShape::Plain, 0);
        log.noted_line("[Pipeline] stage");
        log.body(4096);
        let bytes = log.finish();
        assert!(bytes.len() >= 4096);
        assert!(!bytes.contains(&0x1b));
        assert!(bytes.ends_with(b"\n"));
    }

    #[test]
    fn pipeline_notes_use_console_note_framing() {
        let mut rng = Rng::new(1);
        let mut log = Log::new(&mut rng, LogShape::Pipeline, 0);
        log.noted_line("[Pipeline] stage");
        let bytes = log.finish();
        // The encoded MAC length -32 (0xFFFFFFE0) starts with "////4", as in real notes.
        assert!(bytes.starts_with(b"\x1b[8mha:////4"));
        let end = bytes.windows(4).position(|w| w == b"\x1b[0m").unwrap();
        assert_eq!(&bytes[end + 4..], b"[Pipeline] stage\n");
    }

    #[test]
    fn base64_matches_rfc_4648_vectors() {
        for (input, expected) in [
            (&b""[..], &b""[..]),
            (b"f", b"Zg=="),
            (b"fo", b"Zm8="),
            (b"foo", b"Zm9v"),
            (b"foob", b"Zm9vYg=="),
            (b"foobar", b"Zm9vYmFy"),
            (&[0xff, 0xff, 0xff, 0xe0], b"////4A=="),
        ] {
            let mut out = Vec::new();
            base64(input, &mut out);
            assert_eq!(out, expected);
        }
    }

    #[test]
    fn note_lengths_are_self_consistent_and_bounded() {
        let mut rng = Rng::new(5);
        let mut log = Log::new(&mut rng, LogShape::Pipeline, 0);
        for _ in 0..200 {
            log.noted_line("x");
        }
        let bytes = log.finish();
        for line in bytes.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
            let body = line
                .strip_prefix(PREAMBLE)
                .and_then(|l| l.strip_suffix(b"x"))
                .and_then(|l| l.strip_suffix(POSTAMBLE))
                .unwrap();
            // No padding, so the decoded length is exactly 3/4 of the text.
            assert_eq!(body.len() % 4, 0);
            assert!(!body.contains(&b'='));
            let decoded = body.len() / 4 * 3;
            assert!(decoded >= 4 + NOTE_MAC_LEN + 4 + MIN_NOTE_PAYLOAD);
            assert!(decoded <= 4 + NOTE_MAC_LEN + 4 + MAX_NOTE_PAYLOAD);
            assert!((148..=240).contains(&body.len()), "{}", body.len());
        }
    }
}

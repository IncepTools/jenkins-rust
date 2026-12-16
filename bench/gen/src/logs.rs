//! Console log text.
//!
//! Console notes use the framing of `hudson.console.ConsoleNote` (`PREAMBLE_STR` =
//! `ESC[8mha:`, `POSTAMBLE_STR` = `ESC[0m`) around base64 text of realistic length. The
//! payload is random, not a serialized, signed note: Jenkins can't decode it and drops it when
//! rendering, as it does for any note it can't read. The bytes on disk, which is what storage
//! benchmarks measure, have the real shape.

use crate::rng::Rng;
use crate::spec::LogShape;

const PREAMBLE: &[u8] = b"\x1b[8mha:";
const POSTAMBLE: &[u8] = b"\x1b[0m";
const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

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

    /// A hidden console note (only in the `pipeline` shape).
    fn note(&mut self) {
        if self.shape != LogShape::Pipeline {
            return;
        }
        self.bytes.extend_from_slice(PREAMBLE);
        // Real notes start with "////" (the encoded length prefix) and are 150–250 chars.
        self.bytes.extend_from_slice(b"////");
        let len = 150 + self.rng.below(100);
        for _ in 0..len {
            let i = usize::try_from(self.rng.below(64)).unwrap_or(0);
            self.bytes.push(B64.get(i).copied().unwrap_or(b'A'));
        }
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
        assert!(bytes.starts_with(b"\x1b[8mha:////"));
        let end = bytes.windows(4).position(|w| w == b"\x1b[0m").unwrap();
        assert_eq!(&bytes[end + 4..], b"[Pipeline] stage\n");
    }
}

//! Byte-for-byte comparison of two bodies that arrive as chunks of any size.
//!
//! [`ByteStreams`] holds at most one unmatched chunk of one side, so memory does not grow with
//! body size: a 2 GiB console log is compared in the same space as a 2 KiB one.

use bytes::Bytes;
use serde::Serialize;

/// Bytes of each side shown from the first differing offset.
pub const WINDOW: usize = 32;

/// The first offset where the two bodies differ.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FirstDifference {
    /// Offset from the start of the body.
    pub offset: u64,
    /// Up to [`WINDOW`] left bytes from `offset`. Empty when the left body ends there; may be
    /// shorter than `WINDOW` at a chunk boundary.
    pub left: Vec<u8>,
    /// Up to [`WINDOW`] right bytes from `offset`, as for `left`.
    pub right: Vec<u8>,
}

/// Result of comparing two bodies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BytesOutcome {
    /// Total left length.
    pub left_len: u64,
    /// Total right length.
    pub right_len: u64,
    /// `None` when the bodies are identical.
    pub first: Option<FirstDifference>,
}

impl BytesOutcome {
    /// True when the bodies are byte-identical.
    pub fn is_equal(&self) -> bool {
        self.first.is_none()
    }
}

/// Which side [`ByteStreams`] wants next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// Push the next left chunk (or `None` at its end).
    Left,
    /// Push the next right chunk (or `None` at its end).
    Right,
    /// Both sides are finished; call [`ByteStreams::finish`].
    Done,
}

/// Incremental comparer. Drive it with [`ByteStreams::need`] and the `push_*` methods.
///
/// After the first difference it keeps asking for chunks only to count both lengths.
#[derive(Debug, Default)]
pub struct ByteStreams {
    left: Bytes,
    right: Bytes,
    left_done: bool,
    right_done: bool,
    left_len: u64,
    right_len: u64,
    matched: u64,
    first: Option<FirstDifference>,
}

impl ByteStreams {
    /// A comparer with nothing seen yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// The side to push next.
    pub fn need(&self) -> Need {
        if self.first.is_some() {
            if !self.left_done {
                Need::Left
            } else if !self.right_done {
                Need::Right
            } else {
                Need::Done
            }
        } else if self.left.is_empty() && !self.left_done {
            Need::Left
        } else if self.right.is_empty() && !self.right_done {
            Need::Right
        } else {
            Need::Done
        }
    }

    /// Adds the next left chunk; `None` marks the end of the left body.
    pub fn push_left(&mut self, chunk: Option<Bytes>) {
        match chunk {
            None => self.left_done = true,
            Some(c) => {
                self.left_len = self.left_len.saturating_add(c.len() as u64);
                if self.first.is_none() {
                    self.left = join(&self.left, c);
                }
            }
        }
        self.advance();
    }

    /// Adds the next right chunk; `None` marks the end of the right body.
    pub fn push_right(&mut self, chunk: Option<Bytes>) {
        match chunk {
            None => self.right_done = true,
            Some(c) => {
                self.right_len = self.right_len.saturating_add(c.len() as u64);
                if self.first.is_none() {
                    self.right = join(&self.right, c);
                }
            }
        }
        self.advance();
    }

    /// The outcome. Meaningful once [`ByteStreams::need`] returns [`Need::Done`].
    pub fn finish(self) -> BytesOutcome {
        BytesOutcome {
            left_len: self.left_len,
            right_len: self.right_len,
            first: self.first,
        }
    }

    fn advance(&mut self) {
        if self.first.is_some() {
            return;
        }
        let n = self.left.len().min(self.right.len());
        let (l, r) = (self.left.slice(..n), self.right.slice(..n));
        if let Some(i) = l.iter().zip(r.iter()).position(|(a, b)| a != b) {
            self.found(i);
            return;
        }
        self.matched = self.matched.saturating_add(n as u64);
        self.left = self.left.slice(n..);
        self.right = self.right.slice(n..);
        // One side has ended while the other still has bytes: the shorter body is a prefix.
        let left_ended = self.left.is_empty() && self.left_done;
        let right_ended = self.right.is_empty() && self.right_done;
        if (left_ended && !self.right.is_empty()) || (right_ended && !self.left.is_empty()) {
            self.found(0);
        }
    }

    /// Records a difference at `i` bytes past the matched prefix, then drops pending bytes.
    fn found(&mut self, i: usize) {
        let window = |b: &Bytes| {
            let end = i.saturating_add(WINDOW).min(b.len());
            b.get(i..end).map(<[u8]>::to_vec).unwrap_or_default()
        };
        self.first = Some(FirstDifference {
            offset: self.matched.saturating_add(i as u64),
            left: window(&self.left),
            right: window(&self.right),
        });
        self.left = Bytes::new();
        self.right = Bytes::new();
    }
}

/// Appends `c` to a pending chunk. The comparer only asks for a side whose pending chunk is
/// empty, so this copies only when a caller pushes out of turn.
fn join(pending: &Bytes, c: Bytes) -> Bytes {
    if pending.is_empty() {
        c
    } else {
        let mut v = Vec::with_capacity(pending.len().saturating_add(c.len()));
        v.extend_from_slice(pending);
        v.extend_from_slice(&c);
        Bytes::from(v)
    }
}

/// Compares two bodies given as in-memory chunk lists (tests and recorded fixtures).
pub fn compare_chunks<L, R>(left: L, right: R) -> BytesOutcome
where
    L: IntoIterator<Item = Bytes>,
    R: IntoIterator<Item = Bytes>,
{
    let (mut left, mut right) = (left.into_iter(), right.into_iter());
    let mut s = ByteStreams::new();
    loop {
        match s.need() {
            Need::Left => s.push_left(left.next()),
            Need::Right => s.push_right(right.next()),
            Need::Done => return s.finish(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunks(parts: &[&[u8]]) -> Vec<Bytes> {
        parts.iter().map(|p| Bytes::copy_from_slice(p)).collect()
    }

    #[test]
    fn equal_bodies_with_different_chunking() {
        let o = compare_chunks(chunks(&[b"ab", b"cde", b""]), chunks(&[b"a", b"bcd", b"e"]));
        assert!(o.is_equal());
        assert_eq!((o.left_len, o.right_len), (5, 5));
    }

    #[test]
    fn first_difference_offset_and_window() {
        let o = compare_chunks(
            chunks(&[b"hello ", b"world"]),
            chunks(&[b"hello w", b"Xrld"]),
        );
        let f = o.first.unwrap();
        assert_eq!(f.offset, 7);
        assert_eq!(f.left, b"orld");
        assert_eq!(f.right, b"Xrld");
    }

    #[test]
    fn prefix_is_a_difference_at_the_shorter_length() {
        let o = compare_chunks(chunks(&[b"abc"]), chunks(&[b"abc\n"]));
        let f = o.first.clone().unwrap();
        assert_eq!(f.offset, 3);
        assert_eq!(f.left, b"");
        assert_eq!(f.right, b"\n");
        assert_eq!((o.left_len, o.right_len), (3, 4));
    }

    #[test]
    fn both_empty_is_equal() {
        assert!(compare_chunks(Vec::new(), Vec::new()).is_equal());
        let o = compare_chunks(Vec::new(), chunks(&[b"x"]));
        assert_eq!(o.first.unwrap().offset, 0);
    }

    #[test]
    fn lengths_are_counted_after_the_difference() {
        let o = compare_chunks(chunks(&[b"x", b"yyyy"]), chunks(&[b"z", b"y"]));
        assert_eq!(o.first.unwrap().offset, 0);
        assert_eq!((o.left_len, o.right_len), (5, 2));
    }

    #[test]
    fn out_of_turn_push_is_still_correct() {
        let mut s = ByteStreams::new();
        s.push_left(Some(Bytes::from_static(b"ab")));
        s.push_left(Some(Bytes::from_static(b"cd")));
        s.push_left(None);
        s.push_right(Some(Bytes::from_static(b"abcd")));
        s.push_right(None);
        assert_eq!(s.need(), Need::Done);
        assert!(s.finish().is_equal());
    }
}

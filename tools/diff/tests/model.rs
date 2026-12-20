//! The streaming byte comparer against a plain in-memory model, for any chunking.

#![allow(clippy::indexing_slicing)]

use bytes::Bytes;
use jr_diff::{WINDOW, compare_chunks};
use proptest::prelude::*;

/// Splits `data` at the given cut points (taken modulo its length).
fn split(data: &[u8], cuts: &[usize]) -> Vec<Bytes> {
    let mut points: Vec<usize> = cuts
        .iter()
        .map(|c| if data.is_empty() { 0 } else { c % data.len() })
        .collect();
    points.push(0);
    points.push(data.len());
    points.sort_unstable();
    points
        .windows(2)
        .map(|w| Bytes::copy_from_slice(&data[w[0]..w[1]]))
        .collect()
}

fn model(a: &[u8], b: &[u8]) -> Option<usize> {
    let common = a.iter().zip(b).position(|(x, y)| x != y);
    match common {
        Some(i) => Some(i),
        None if a.len() == b.len() => None,
        None => Some(a.len().min(b.len())),
    }
}

proptest! {
    #[test]
    fn matches_the_model(
        a in proptest::collection::vec(0u8..4, 0..200),
        b in proptest::collection::vec(0u8..4, 0..200),
        ca in proptest::collection::vec(any::<usize>(), 0..8),
        cb in proptest::collection::vec(any::<usize>(), 0..8),
    ) {
        let o = compare_chunks(split(&a, &ca), split(&b, &cb));
        prop_assert_eq!(o.left_len, a.len() as u64);
        prop_assert_eq!(o.right_len, b.len() as u64);
        let want = model(&a, &b);
        prop_assert_eq!(o.first.as_ref().map(|f| f.offset), want.map(|i| i as u64));
        if let (Some(f), Some(i)) = (o.first, want) {
            // The window starts at the difference; it may be cut short at a chunk boundary.
            prop_assert!(f.left.len() <= WINDOW && f.right.len() <= WINDOW);
            prop_assert!(a[i..].starts_with(&f.left));
            prop_assert!(b[i..].starts_with(&f.right));
        }
    }

    #[test]
    fn identical_bodies_are_equal_whatever_the_chunking(
        a in proptest::collection::vec(any::<u8>(), 0..300),
        ca in proptest::collection::vec(any::<usize>(), 0..8),
        cb in proptest::collection::vec(any::<usize>(), 0..8),
    ) {
        prop_assert!(compare_chunks(split(&a, &ca), split(&a, &cb)).is_equal());
    }
}

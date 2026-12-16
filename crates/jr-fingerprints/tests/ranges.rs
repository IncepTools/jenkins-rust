//! The `RangeSet` port against Jenkins' `hudson.model.Fingerprint.RangeSet`: examples taken
//! from its behaviour, plus property tests against a model (a set of build numbers).

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::BTreeSet;

use jr_fingerprints::{Range, RangeError, RangeSet};
use proptest::prelude::*;

fn set(ranges: &[(i32, i32)]) -> RangeSet {
    RangeSet::from_ranges(
        ranges
            .iter()
            .map(|&(s, e)| Range::new(s, e).unwrap())
            .collect(),
    )
}

fn pairs(rs: &RangeSet) -> Vec<(i32, i32)> {
    rs.ranges().iter().map(|r| (r.start(), r.end())).collect()
}

/// The canonical range set of `numbers`: sorted, no overlaps, adjacent runs joined.
fn canonical(numbers: &BTreeSet<i32>) -> RangeSet {
    let mut out: Vec<(i32, i32)> = Vec::new();
    for &n in numbers {
        match out.last_mut() {
            Some(last) if last.1 == n => last.1 = n + 1,
            _ => out.push((n, n + 1)),
        }
    }
    set(&out)
}

fn numbers(rs: &RangeSet) -> BTreeSet<i32> {
    rs.ranges()
        .iter()
        .flat_map(|r| r.start()..r.end())
        .collect()
}

fn is_canonical(rs: &RangeSet) -> bool {
    rs.ranges().windows(2).all(|w| w[0].end() < w[1].start())
}

#[test]
fn add_extends_and_collapses_like_jenkins() {
    let mut rs = RangeSet::new();
    for n in [1, 2, 3, 5] {
        rs.add(n).unwrap();
    }
    assert_eq!(pairs(&rs), [(1, 4), (5, 6)]);
    // Example from RangeSet.ConverterImpl.serialize's Javadoc: builds 1,2,3,5 -> "1-3,5".
    assert_eq!(rs.to_jenkins_string(), "1-3,5");
    rs.add(4).unwrap(); // fills the gap: expandRight + checkCollapse
    assert_eq!(pairs(&rs), [(1, 6)]);
    rs.add(0).unwrap(); // expandLeft
    assert_eq!(pairs(&rs), [(0, 6)]);
    rs.add(3).unwrap(); // already included: no-op
    assert_eq!(pairs(&rs), [(0, 6)]);
    rs.add(10).unwrap();
    rs.add(8).unwrap(); // inserted before a bigger range
    assert_eq!(pairs(&rs), [(0, 6), (8, 9), (10, 11)]);
    assert_eq!(rs.to_jenkins_string(), "0-5,8,10");
    assert!(rs.includes(5) && !rs.includes(6) && rs.includes(10));
}

#[test]
fn add_max_build_number_is_an_error_not_a_wrapped_range() {
    let mut rs = set(&[(1, 2)]);
    assert_eq!(rs.add(i32::MAX), Err(RangeError::Overflow(i32::MAX)));
    assert_eq!(pairs(&rs), [(1, 2)]);
    assert!(Range::new(5, 5).is_err());
    assert!(Range::new(6, 5).is_err());
}

#[test]
fn add_set_merges_overlapping_and_adjacent() {
    let mut rs = set(&[(1, 3), (10, 12)]);
    rs.add_set(&set(&[(3, 5), (7, 8), (11, 20), (30, 31)]));
    assert_eq!(pairs(&rs), [(1, 5), (7, 8), (10, 20), (30, 31)]);
}

#[test]
fn non_canonical_input_is_kept_like_jenkins() {
    // RangeSet.fromString("1,2") gives [1,2),[2,3); Jenkins' add(RangeSet) does not normalise
    // ranges that come before every range of `this`.
    let mut rs = set(&[(10, 20)]);
    rs.add_set(&set(&[(1, 2), (2, 3)]));
    assert_eq!(pairs(&rs), [(1, 2), (2, 3), (10, 20)]);
    assert_eq!(rs.to_jenkins_string(), "1,2,10-19");
}

#[test]
fn proto_conversion_checks_ranges() {
    let rs = set(&[(1, 4), (6, 7)]);
    let back = RangeSet::from_proto(&rs.to_proto()).unwrap();
    assert_eq!(back, rs);
    let bad = [jr_proto::fingerprints::v1::Range { start: 3, end: 3 }];
    assert!(RangeSet::from_proto(&bad).is_err());
}

fn numbers_strategy() -> impl Strategy<Value = BTreeSet<i32>> {
    // Small values make adjacency and overlap common.
    proptest::collection::btree_set(-5..60i32, 0..30)
}

proptest! {
    /// add(n) on a canonical set: the model gains n, and the result stays canonical.
    #[test]
    fn add_matches_model(start in numbers_strategy(), adds in proptest::collection::vec(-5..60i32, 0..30)) {
        let mut rs = canonical(&start);
        let mut model = start;
        for n in adds {
            rs.add(n).unwrap();
            model.insert(n);
            prop_assert!(is_canonical(&rs), "{:?}", pairs(&rs));
            prop_assert_eq!(numbers(&rs), model.clone());
        }
        prop_assert_eq!(rs, canonical(&model));
    }

    /// add(RangeSet) of two canonical sets is their union, in canonical form.
    #[test]
    fn add_set_is_union(a in numbers_strategy(), b in numbers_strategy()) {
        let mut rs = canonical(&a);
        rs.add_set(&canonical(&b));
        let union: BTreeSet<i32> = a.union(&b).copied().collect();
        prop_assert!(is_canonical(&rs), "{:?}", pairs(&rs));
        prop_assert_eq!(rs, canonical(&union));
    }

    /// Adding a set equals adding its numbers one by one.
    #[test]
    fn add_set_equals_repeated_add(a in numbers_strategy(), b in numbers_strategy()) {
        let mut bulk = canonical(&a);
        bulk.add_set(&canonical(&b));
        let mut one_by_one = canonical(&a);
        for n in &b {
            one_by_one.add(*n).unwrap();
        }
        prop_assert_eq!(bulk, one_by_one);
    }

    /// includes() agrees with the model.
    #[test]
    fn includes_matches_model(a in numbers_strategy(), probe in -10..70i32) {
        prop_assert_eq!(canonical(&a).includes(probe), a.contains(&probe));
    }
}

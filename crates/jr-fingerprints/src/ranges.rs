//! Build-number ranges: a port of Jenkins' `hudson.model.Fingerprint.Range` and
//! `hudson.model.Fingerprint.RangeSet` (`core/src/main/java/hudson/model/Fingerprint.java` in
//! the pinned `jenkins/` submodule).
//!
//! The service stores the ranges it is sent exactly as sent (byte-exact, rule R1); it never
//! normalises them. This module is for code that has to *change* a usage list the way Jenkins
//! would: [`RangeSet::add`] ports `RangeSet.add(int)` and [`RangeSet::add_set`] ports
//! `RangeSet.add(RangeSet)`, step for step, including their behaviour on inputs that are not in
//! canonical form (Jenkins' `RangeSet.fromString` can produce adjacent ranges, for example
//! `"1,2"` becomes `[1,2),[2,3)`, and both methods leave such ranges as they are).
//!
//! One deliberate difference: Jenkins computes `n + 1` with Java `int` overflow, so adding
//! `Integer.MAX_VALUE` builds a range whose end is negative. Here that is an error instead.

use std::fmt::Write as _;

use jr_proto::fingerprints::v1 as pb;

/// Build numbers `[start, end)`. Invariant: `start < end`. Jenkins `Fingerprint.Range`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Range {
    start: i32,
    end: i32,
}

/// Why a range or range set was rejected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RangeError {
    /// `start >= end`: Jenkins' `Range` constructor asserts `start < end`.
    #[error("range [{start},{end}) is empty or reversed")]
    Empty {
        /// Start of the range.
        start: i32,
        /// End of the range.
        end: i32,
    },
    /// The build number is `i32::MAX`, so `[n, n + 1)` cannot be represented.
    #[error("build number {0} is too large")]
    Overflow(i32),
}

impl Range {
    /// `[start, end)`.
    ///
    /// # Errors
    ///
    /// [`RangeError::Empty`] unless `start < end`.
    pub fn new(start: i32, end: i32) -> Result<Self, RangeError> {
        if start < end {
            Ok(Self { start, end })
        } else {
            Err(RangeError::Empty { start, end })
        }
    }

    /// The single build `[n, n + 1)`.
    ///
    /// # Errors
    ///
    /// [`RangeError::Overflow`] for `i32::MAX`.
    pub fn single(n: i32) -> Result<Self, RangeError> {
        let end = n.checked_add(1).ok_or(RangeError::Overflow(n))?;
        Ok(Self { start: n, end })
    }

    /// First build number (inclusive).
    pub fn start(self) -> i32 {
        self.start
    }

    /// End (exclusive).
    pub fn end(self) -> i32 {
        self.end
    }

    /// `Range.includes(int)`.
    pub fn includes(self, n: i32) -> bool {
        self.start <= n && n < self.end
    }

    /// `Range.isBiggerThan(int)`: every number in the range is greater than `n`.
    fn is_bigger_than(self, n: i32) -> bool {
        n < self.start
    }

    /// `Range.isIndependent(Range)`: the two can't be combined into a single range.
    fn is_independent(self, that: Self) -> bool {
        self.end < that.start || that.end < self.start
    }

    /// `Range.combine(Range)`: the smallest range covering both (they must not be independent).
    fn combine(self, that: Self) -> Self {
        Self {
            start: self.start.min(that.start),
            end: self.end.max(that.end),
        }
    }

    /// `Range.isSingle()`.
    fn is_single(self) -> bool {
        // `start < end`, so `start + 1` cannot overflow.
        self.start.checked_add(1) == Some(self.end)
    }
}

impl From<Range> for pb::Range {
    fn from(r: Range) -> Self {
        Self {
            start: r.start,
            end: r.end,
        }
    }
}

/// The builds of one job: Jenkins `Fingerprint.RangeSet`, a list of ranges kept sorted by the
/// operations that build it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct RangeSet {
    ranges: Vec<Range>,
}

impl RangeSet {
    /// An empty set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes `ranges` as they are, like Jenkins does when it reads stored ranges (no sorting or
    /// merging).
    pub fn from_ranges(ranges: Vec<Range>) -> Self {
        Self { ranges }
    }

    /// Converts wire ranges, checking each one.
    ///
    /// # Errors
    ///
    /// [`RangeError::Empty`] for a range with `start >= end`.
    pub fn from_proto(ranges: &[pb::Range]) -> Result<Self, RangeError> {
        let ranges = ranges
            .iter()
            .map(|r| Range::new(r.start, r.end))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self { ranges })
    }

    /// The ranges, in order.
    pub fn ranges(&self) -> &[Range] {
        &self.ranges
    }

    /// The ranges as wire messages.
    pub fn to_proto(&self) -> Vec<pb::Range> {
        self.ranges.iter().copied().map(pb::Range::from).collect()
    }

    /// `RangeSet.isEmpty()`.
    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    /// `RangeSet.includes(int)`.
    pub fn includes(&self, n: i32) -> bool {
        self.ranges.iter().any(|r| r.includes(n))
    }

    /// `RangeSet.add(int)`: adds one build number. A no-op if it is already included.
    ///
    /// # Errors
    ///
    /// [`RangeError::Overflow`] for `i32::MAX` (Jenkins would store a malformed range).
    pub fn add(&mut self, n: i32) -> Result<(), RangeError> {
        let single = Range::single(n)?;
        let mut i = 0;
        while let Some(r) = self.ranges.get(i).copied() {
            if r.includes(n) {
                return Ok(()); // already included
            }
            if r.end == n {
                self.set(
                    i,
                    Range {
                        start: r.start,
                        end: single.end,
                    },
                );
                self.check_collapse(i);
                return Ok(());
            }
            if r.start == single.end {
                self.set(
                    i,
                    Range {
                        start: n,
                        end: r.end,
                    },
                );
                if let Some(prev) = i.checked_sub(1) {
                    self.check_collapse(prev);
                }
                return Ok(());
            }
            if r.is_bigger_than(n) {
                // needs to insert a single-value range
                self.ranges.insert(i, single);
                return Ok(());
            }
            i += 1;
        }
        self.ranges.push(single);
        Ok(())
    }

    /// `RangeSet.add(RangeSet)`: adds every build of `that`, merging overlapping and adjacent
    /// ranges as Jenkins does.
    pub fn add_set(&mut self, that: &Self) {
        let (mut lhs, mut rhs) = (0, 0);
        while let (Some(lr), Some(rr)) =
            (self.ranges.get(lhs).copied(), that.ranges.get(rhs).copied())
        {
            // no overlap
            if lr.end < rr.start {
                lhs += 1;
                continue;
            }
            if rr.end < lr.start {
                self.ranges.insert(lhs, rr);
                lhs += 1;
                rhs += 1;
                continue;
            }
            // overlap: merge the two
            let mut m = lr.combine(rr);
            rhs += 1;
            // the expanded range may now overlap the ranges after it
            while let Some(next) = self.ranges.get(lhs + 1).copied() {
                if m.is_independent(next) {
                    break;
                }
                m = m.combine(next);
                self.ranges.remove(lhs + 1);
            }
            self.set(lhs, m);
        }
        // whatever is left in `that` comes after everything here
        self.ranges
            .extend_from_slice(that.ranges.get(rhs..).unwrap_or_default());
    }

    /// `RangeSet.ConverterImpl.serialize`: the compact text form Jenkins writes to XML, for
    /// example builds 1, 2, 3 and 5 as `1-3,5` (the end of `M-N` is inclusive).
    pub fn to_jenkins_string(&self) -> String {
        let mut out = String::with_capacity(self.ranges.len() * 10);
        for r in &self.ranges {
            if !out.is_empty() {
                out.push(',');
            }
            if r.is_single() {
                let _ = write!(out, "{}", r.start);
            } else {
                // `start < end`, so `end - 1` cannot overflow.
                let _ = write!(out, "{}-{}", r.start, r.end.saturating_sub(1));
            }
        }
        out
    }

    /// `RangeSet.checkCollapse(int)`: joins range `i` with range `i + 1` if they touch.
    fn check_collapse(&mut self, i: usize) {
        let (Some(lhs), Some(rhs)) = (self.ranges.get(i).copied(), self.ranges.get(i + 1).copied())
        else {
            return;
        };
        if lhs.end == rhs.start {
            self.set(
                i,
                Range {
                    start: lhs.start,
                    end: rhs.end,
                },
            );
            self.ranges.remove(i + 1);
        }
    }

    fn set(&mut self, i: usize, r: Range) {
        if let Some(slot) = self.ranges.get_mut(i) {
            *slot = r;
        }
    }
}

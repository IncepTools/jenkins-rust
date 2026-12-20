//! Jenkinsfile checking: files come from repositories and editors, so any bytes are possible.
//!
//! Oracles:
//! - `check` never panics, never overflows the stack, and returns in bounded time;
//! - every diagnostic position is inside the input, and the list is sorted;
//! - the result is deterministic.
#![no_main]

use jr_jenkinsfile::{Limits, check};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let limits = Limits {
        max_depth: 64,
        ..Limits::default()
    };
    let report = check(data, &limits);
    let lines = data.iter().filter(|&&b| b == b'\n').count() + 1;
    let mut last = None;
    for d in &report.diagnostics {
        assert!(
            d.start.line >= 1 && d.start.line <= lines,
            "line out of range"
        );
        assert!(
            d.end.line >= 1 && d.end.line <= lines,
            "end line out of range"
        );
        assert!(d.start.column >= 1 && d.start <= d.end, "bad range");
        assert!(last.is_none_or(|l| l <= d.start), "not sorted");
        last = Some(d.start);
    }
    assert_eq!(check(data, &limits), report, "not deterministic");
});

//! Jenkinsfile checking: files come from repositories and editors, so any bytes are possible.
//!
//! Oracles:
//! - `check` never panics, never overflows the stack, and returns in bounded time;
//! - every diagnostic position is inside the input, and the list is sorted;
//! - the result is deterministic;
//! - checking against a complete catalogue finds every problem the built-in one finds, at
//!   least as severe;
//! - reading the same bytes as a step catalogue never panics.
#![no_main]

use std::sync::OnceLock;

use jr_jenkinsfile::{BUILTIN_JSON, Catalog, Limits, check, check_with};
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

    static COMPLETE: OnceLock<Catalog> = OnceLock::new();
    let complete = COMPLETE.get_or_init(|| Catalog::from_json(BUILTIN_JSON).unwrap_or_default());
    let strict = check_with(data, &limits, complete);
    if strict.omitted == 0 {
        // The complete catalogue may know more (tool installations), never less.
        for a in &report.diagnostics {
            assert!(
                strict
                    .diagnostics
                    .iter()
                    .any(|b| (b.code, b.start) == (a.code, a.start) && b.severity <= a.severity),
                "a complete catalogue lost or weakened {}",
                a.code
            );
        }
    }

    if let Ok(text) = std::str::from_utf8(data) {
        let _ = Catalog::from_json(text);
    }
});

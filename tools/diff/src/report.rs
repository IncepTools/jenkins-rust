//! What `jr-diff run` found: per step, the status (or exit code), header, body and standard
//! error comparison.

use std::fmt::Write as _;

use serde::Serialize;

use crate::bytes_diff::BytesOutcome;
use crate::json_diff::JsonDifference;

/// A compared header whose values differ. Values are shown as lossy UTF-8.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HeaderDifference {
    /// Header name, lowercase.
    pub name: String,
    /// Every left value, in order (empty when absent).
    pub left: Vec<String>,
    /// Every right value, in order (empty when absent).
    pub right: Vec<String>,
}

/// Result of the body comparison of one step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum BodyOutcome {
    /// The step's body mode is `ignore`, or the step failed before the body.
    Ignored,
    /// Byte comparison (mode `bytes`, or `json` when a side is not valid JSON; see the
    /// step's notes).
    Bytes(BytesOutcome),
    /// Byte comparison after the `regex` rules (mode `text`).
    Text(BytesOutcome),
    /// Hash comparison (mode `sha256`).
    Sha256 {
        /// Left length.
        left_len: u64,
        /// Right length.
        right_len: u64,
        /// Left SHA-256, lowercase hex.
        left_sha256: String,
        /// Right SHA-256, lowercase hex.
        right_sha256: String,
    },
    /// Structural comparison after normalisation (mode `json`).
    Json {
        /// The first differences.
        differences: Vec<JsonDifference>,
        /// How many differences there are in total.
        total: usize,
    },
}

impl BodyOutcome {
    /// True when the bodies count as equal.
    pub fn is_equal(&self) -> bool {
        match self {
            Self::Ignored => true,
            Self::Bytes(b) | Self::Text(b) => b.is_equal(),
            Self::Sha256 {
                left_len,
                right_len,
                left_sha256,
                right_sha256,
            } => left_len == right_len && left_sha256 == right_sha256,
            Self::Json { total, .. } => *total == 0,
        }
    }
}

/// The comparison of one step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StepReport {
    /// Step name.
    pub name: String,
    /// Step path, or `cli: <arguments>` for a CLI step.
    pub path: String,
    /// Left HTTP status code or CLI exit code, when an answer came (a CLI killed by a
    /// signal has none).
    pub left_status: Option<i32>,
    /// Right HTTP status code or CLI exit code, as for `left_status`.
    pub right_status: Option<i32>,
    /// Compared headers that differ.
    pub headers: Vec<HeaderDifference>,
    /// Body (HTTP) or standard output (CLI) comparison.
    pub body: BodyOutcome,
    /// Standard error comparison after the `regex` rules (CLI steps only).
    pub stderr: Option<BytesOutcome>,
    /// Facts worth knowing that are not differences by themselves (for example a `json`
    /// step that fell back to bytes).
    pub notes: Vec<String>,
    /// Why the step could not be compared (transport error, body too large). Never contains
    /// credentials.
    pub error: Option<String>,
}

impl StepReport {
    /// True when the step ran and nothing differs.
    pub fn is_equal(&self) -> bool {
        self.error.is_none()
            && self.left_status == self.right_status
            && self.headers.is_empty()
            && self.body.is_equal()
            && self.stderr.as_ref().is_none_or(BytesOutcome::is_equal)
    }
}

/// The comparison of a whole scenario.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    /// Scenario component.
    pub component: String,
    /// Golden-corpus case id.
    pub case: String,
    /// One entry per step that ran, in order.
    pub steps: Vec<StepReport>,
    /// Steps not run because an earlier step failed.
    pub skipped: Vec<String>,
}

impl Report {
    /// True when every step ran and nothing differs.
    pub fn is_equal(&self) -> bool {
        self.skipped.is_empty() && self.steps.iter().all(StepReport::is_equal)
    }

    /// True when at least one step could not be compared.
    pub fn has_errors(&self) -> bool {
        self.steps.iter().any(|s| s.error.is_some()) || !self.skipped.is_empty()
    }

    /// A plain-text report, one block per step.
    pub fn render_text(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "scenario {} / case {}", self.component, self.case);
        for s in &self.steps {
            let verdict = if s.error.is_some() {
                "ERROR"
            } else if s.is_equal() {
                "same"
            } else {
                "DIFFERENT"
            };
            let _ = writeln!(out, "{verdict:9} {} {}", s.name, s.path);
            if let Some(e) = &s.error {
                let _ = writeln!(out, "  error: {e}");
            }
            for n in &s.notes {
                let _ = writeln!(out, "  note: {n}");
            }
            if s.left_status != s.right_status {
                let _ = writeln!(
                    out,
                    "  status: {} vs {}",
                    show_status(s.left_status),
                    show_status(s.right_status)
                );
            }
            for h in &s.headers {
                let _ = writeln!(out, "  header {}: {:?} vs {:?}", h.name, h.left, h.right);
            }
            render_body(&mut out, &s.body);
            if let Some(e) = s.stderr.as_ref().filter(|e| !e.is_equal()) {
                render_bytes(&mut out, "stderr", e);
            }
        }
        for name in &self.skipped {
            let _ = writeln!(out, "{:9} {name} (an earlier step failed)", "SKIPPED");
        }
        let differing = self.steps.iter().filter(|s| !s.is_equal()).count();
        let _ = writeln!(
            out,
            "{} of {} steps differ or failed, {} skipped",
            differing,
            self.steps.len(),
            self.skipped.len()
        );
        out
    }
}

fn render_bytes(out: &mut String, what: &str, b: &BytesOutcome) {
    let _ = writeln!(out, "  {what} length: {} vs {}", b.left_len, b.right_len);
    if let Some(f) = &b.first {
        let _ = writeln!(
            out,
            "  {what} first difference at byte {}: \"{}\" vs \"{}\"",
            f.offset,
            escape(&f.left),
            escape(&f.right)
        );
    }
}

fn show_status(s: Option<i32>) -> String {
    s.map_or_else(|| "none".to_owned(), |c| c.to_string())
}

fn render_body(out: &mut String, body: &BodyOutcome) {
    if body.is_equal() {
        return;
    }
    match body {
        BodyOutcome::Ignored => {}
        BodyOutcome::Bytes(b) => render_bytes(out, "body", b),
        BodyOutcome::Text(b) => render_bytes(out, "normalised body", b),
        BodyOutcome::Sha256 {
            left_len,
            right_len,
            left_sha256,
            right_sha256,
        } => {
            let _ = writeln!(out, "  body length: {left_len} vs {right_len}");
            let _ = writeln!(out, "  sha256: {left_sha256} vs {right_sha256}");
        }
        BodyOutcome::Json { differences, total } => {
            for d in differences {
                let _ = writeln!(
                    out,
                    "  json {}: {}",
                    if d.pointer.is_empty() {
                        "/"
                    } else {
                        &d.pointer
                    },
                    serde_json::to_string(&d.kind).unwrap_or_default()
                );
            }
            if *total > differences.len() {
                let _ = writeln!(out, "  … {} more", total - differences.len());
            }
        }
    }
}

/// Escapes bytes so control characters (ANSI colour codes, `\r`) are visible.
fn escape(bytes: &[u8]) -> String {
    bytes
        .iter()
        .flat_map(|b| std::ascii::escape_default(*b))
        .map(char::from)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bytes_diff::FirstDifference;

    fn step(body: BodyOutcome) -> StepReport {
        StepReport {
            name: "s".into(),
            path: "/p".into(),
            left_status: Some(200),
            right_status: Some(200),
            headers: Vec::new(),
            body,
            stderr: None,
            notes: Vec::new(),
            error: None,
        }
    }

    #[test]
    fn text_shows_escaped_window_and_counts() {
        let r = Report {
            component: "jr-logd".into(),
            case: "c".into(),
            steps: vec![
                step(BodyOutcome::Ignored),
                step(BodyOutcome::Bytes(BytesOutcome {
                    left_len: 3,
                    right_len: 3,
                    first: Some(FirstDifference {
                        offset: 1,
                        left: b"\x1b[".to_vec(),
                        right: b"x".to_vec(),
                    }),
                })),
            ],
            skipped: Vec::new(),
        };
        assert!(!r.is_equal());
        assert!(!r.has_errors());
        let t = r.render_text();
        assert!(
            t.contains("body first difference at byte 1: \"\\x1b[\" vs \"x\""),
            "{t}"
        );
        assert!(t.contains("1 of 2 steps differ"), "{t}");
    }

    #[test]
    fn status_or_error_makes_a_step_unequal() {
        let mut s = step(BodyOutcome::Ignored);
        assert!(s.is_equal());
        s.right_status = Some(404);
        assert!(!s.is_equal());
        let mut e = step(BodyOutcome::Ignored);
        e.error = Some("left: timeout".into());
        assert!(!e.is_equal());
        let mut c = step(BodyOutcome::Ignored);
        c.stderr = Some(BytesOutcome {
            left_len: 1,
            right_len: 0,
            first: Some(FirstDifference {
                offset: 0,
                left: b"w".to_vec(),
                right: Vec::new(),
            }),
        });
        assert!(!c.is_equal());
        assert!(
            Report {
                component: "jr-logd".into(),
                case: "c".into(),
                steps: vec![c],
                skipped: Vec::new(),
            }
            .render_text()
            .contains("stderr first difference at byte 0")
        );
    }
}

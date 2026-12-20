//! `jr-jenkinsfile`: checks Jenkinsfiles offline, without a controller.
//!
//! [`check`] reads a Jenkinsfile and returns a [`Report`]: whether it is a Declarative or a
//! Scripted Pipeline, and every problem found, each with a line and column.
//!
//! - **Groovy syntax, both kinds:** unterminated strings and comments, unbalanced brackets,
//!   stray characters.
//! - **Declarative structure:** the section and directive rules of the
//!   `pipeline-model-definition` plugin that need no knowledge of installed plugins (required
//!   sections, allowed sections, `stage` shape, `steps`, `post` conditions, `environment`,
//!   `input`, `matrix`, nesting of `parallel` and `matrix`).
//!
//! The input is untrusted: size and nesting are bounded by [`Limits`], nothing panics, and
//! nothing touches the network. Design: `docs/components/jenkinsfile.md`.

#![forbid(unsafe_code)]

mod declarative;
mod diag;
mod lexer;
mod parser;

use std::fmt::Write as _;

use serde::Serialize;

pub use diag::{Diagnostic, Position, Severity};
use diag::{LineIndex, Sink, Span};

/// Bounds on the input. Larger or deeper input gets a `jr.limits.*` diagnostic instead of
/// being processed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Largest accepted file, in bytes.
    pub max_bytes: usize,
    /// Deepest accepted nesting of brackets, braces and `${}` interpolations.
    pub max_depth: usize,
    /// Most diagnostics kept per file; the rest are counted in [`Report::omitted`].
    pub max_diagnostics: usize,
}

impl Default for Limits {
    /// 1 MiB, 128 levels, 500 diagnostics.
    fn default() -> Self {
        Self {
            max_bytes: 1024 * 1024,
            max_depth: 128,
            max_diagnostics: 500,
        }
    }
}

/// Which kind of Pipeline a file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PipelineKind {
    /// Has a top-level `pipeline { }` block: syntax and Declarative structure were checked.
    Declarative,
    /// No top-level `pipeline` block: only the syntax was checked.
    Scripted,
    /// The file could not be parsed at all (not UTF-8, too large, or nested too deeply).
    Unknown,
}

/// The result of checking one file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    /// Declarative, Scripted, or unknown.
    pub kind: PipelineKind,
    /// Problems found, sorted by position.
    pub diagnostics: Vec<Diagnostic>,
    /// Diagnostics dropped because of [`Limits::max_diagnostics`].
    pub omitted: usize,
}

impl Report {
    /// True when any diagnostic is an error.
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
            || self.omitted > 0
    }
}

/// Checks the bytes of one Jenkinsfile.
///
/// Never fails: unreadable input (over [`Limits::max_bytes`], or not UTF-8) is reported as a
/// diagnostic at line 1, column 1. A leading UTF-8 byte order mark is ignored.
pub fn check(input: &[u8], limits: &Limits) -> Report {
    if input.len() > limits.max_bytes {
        return single(
            PipelineKind::Unknown,
            "jr.limits.size",
            format!(
                "File is larger than the limit of {} bytes",
                limits.max_bytes
            ),
        );
    }
    let input = input.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(input);
    let src = match std::str::from_utf8(input) {
        Ok(s) => s,
        Err(e) => {
            return single(
                PipelineKind::Unknown,
                "jr.input.not-utf8",
                format!("File is not valid UTF-8 (byte {})", e.valid_up_to()),
            );
        }
    };
    check_str(src, limits)
}

/// Checks Jenkinsfile text. Same as [`check`], for input that is already a string.
pub fn check_str(src: &str, limits: &Limits) -> Report {
    if src.len() > limits.max_bytes {
        return check(src.as_bytes(), limits);
    }
    let mut sink = Sink::default();
    let (tokens, lex_fatal) = lexer::tokenize(src, limits.max_depth, &mut sink);
    let (tree, parse_fatal) = parser::parse(src, &tokens, limits.max_depth, &mut sink);
    let kind = if lex_fatal || parse_fatal {
        PipelineKind::Unknown
    } else if declarative::check(src, &tree, &mut sink).declarative {
        PipelineKind::Declarative
    } else {
        PipelineKind::Scripted
    };

    let index = LineIndex::new(src);
    let mut raw = sink.diags;
    raw.sort_by_key(|d| (d.span.start, d.span.end));
    let omitted = raw.len().saturating_sub(limits.max_diagnostics);
    raw.truncate(limits.max_diagnostics);
    let diagnostics = raw
        .into_iter()
        .map(|d| Diagnostic {
            severity: d.severity,
            code: d.code,
            message: d.message,
            start: index.position(d.span.start),
            end: index.position(d.span.end),
        })
        .collect();
    Report {
        kind,
        diagnostics,
        omitted,
    }
}

fn single(kind: PipelineKind, code: &'static str, message: String) -> Report {
    let start = LineIndex::new("").position(0);
    let mut sink = Sink::default();
    sink.error(code, Span::new(0, 0), message);
    Report {
        kind,
        diagnostics: sink
            .diags
            .into_iter()
            .map(|d| Diagnostic {
                severity: d.severity,
                code: d.code,
                message: d.message,
                start,
                end: start,
            })
            .collect(),
        omitted: 0,
    }
}

/// Renders a report as text, one line per diagnostic:
/// `path:line:column: error[code]: message`.
pub fn render_text(path: &str, report: &Report) -> String {
    let mut out = String::new();
    for d in &report.diagnostics {
        let _ = writeln!(
            out,
            "{path}:{}:{}: {}[{}]: {}",
            d.start.line,
            d.start.column,
            d.severity.as_str(),
            d.code,
            d.message
        );
    }
    if report.omitted > 0 {
        let _ = writeln!(out, "{path}: {} more diagnostics not shown", report.omitted);
    }
    out
}

/// One file's entry in the JSON output.
#[derive(Debug, Serialize)]
pub struct FileReport<'a> {
    /// Path as given on the command line (`-` for standard input).
    pub path: &'a str,
    /// The report for that file.
    #[serde(flatten)]
    pub report: &'a Report,
}

/// Renders reports as one JSON document: `{"files": [{"path", "kind", "diagnostics",
/// "omitted"}]}`. The format is versioned by the `version` field (currently 1).
pub fn render_json(files: &[FileReport<'_>]) -> String {
    #[derive(Serialize)]
    struct Doc<'a> {
        version: u32,
        files: &'a [FileReport<'a>],
    }
    serde_json::to_string(&Doc { version: 1, files })
        .unwrap_or_else(|e| format!("{{\"error\":\"{e}\"}}"))
}

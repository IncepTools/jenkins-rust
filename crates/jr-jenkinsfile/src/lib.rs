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
//! - **Against a step catalogue** ([`Catalog`]): step names and parameters, agent types and
//!   their options, `when` conditions, options, triggers and parameter types.
//!
//! Reports render as text, JSON ([`render_json`]) or SARIF 2.1.0 ([`render_sarif`]).
//!
//! The input is untrusted: size and nesting are bounded by [`Limits`], nothing panics, and
//! nothing touches the network. Design: `docs/components/jenkinsfile.md`.

#![forbid(unsafe_code)]

mod catalog;
mod declarative;
mod diag;
mod lexer;
mod parser;

use std::fmt::Write as _;

use serde::Serialize;

pub use catalog::{
    AgentType, BUILTIN_JSON, Catalog, CatalogError, FORMAT_VERSION, Param, Step, ToolType,
};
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

/// Checks the bytes of one Jenkinsfile against the built-in catalogue ([`Catalog::builtin`]).
///
/// Never fails: unreadable input (over [`Limits::max_bytes`], or not UTF-8) is reported as a
/// diagnostic at line 1, column 1. A leading UTF-8 byte order mark is ignored.
pub fn check(input: &[u8], limits: &Limits) -> Report {
    check_with(input, limits, Catalog::builtin())
}

/// Checks the bytes of one Jenkinsfile against `catalog`. Same as [`check`] otherwise.
pub fn check_with(input: &[u8], limits: &Limits, catalog: &Catalog) -> Report {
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
    check_str_with(src, limits, catalog)
}

/// Checks Jenkinsfile text. Same as [`check`], for input that is already a string.
pub fn check_str(src: &str, limits: &Limits) -> Report {
    check_str_with(src, limits, Catalog::builtin())
}

/// Checks Jenkinsfile text against `catalog`. Same as [`check_with`], for a string.
pub fn check_str_with(src: &str, limits: &Limits, catalog: &Catalog) -> Report {
    if src.len() > limits.max_bytes {
        return check_with(src.as_bytes(), limits, catalog);
    }
    let mut sink = Sink::default();
    let (tokens, lex_fatal) = lexer::tokenize(src, limits.max_depth, &mut sink);
    let (tree, parse_fatal) = parser::parse(src, &tokens, limits.max_depth, &mut sink);
    let kind = if lex_fatal || parse_fatal {
        PipelineKind::Unknown
    } else if declarative::check(src, &tree, catalog, &mut sink).declarative {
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

/// Where the rules are documented; the SARIF `informationUri` and every rule's `helpUri`.
const DOCS_URI: &str =
    "https://github.com/IncepTools/jenkins-rust/blob/main/docs/components/jenkinsfile.md";

/// Renders reports as one SARIF 2.1.0 log with one run, for GitHub code scanning and other
/// SARIF consumers.
///
/// Every distinct diagnostic code is a rule (`tool.driver.rules`), and every diagnostic a
/// result with `ruleId`, `ruleIndex`, `level` and one physical location: the path as a
/// relative URI and a region with 1-based start and end lines and columns. Columns count
/// Unicode code points, so the run says `"columnKind": "unicodeCodePoints"`. Diagnostics left
/// out because of [`Limits::max_diagnostics`] are reported as a tool notification.
pub fn render_sarif(files: &[FileReport<'_>]) -> String {
    use serde_json::{Value, json};

    let mut rules: Vec<(&str, Severity)> = Vec::new();
    let mut results: Vec<Value> = Vec::new();
    let mut notifications: Vec<Value> = Vec::new();
    for file in files {
        let uri = sarif_uri(file.path);
        for d in &file.report.diagnostics {
            let index = if let Some(i) = rules.iter().position(|(c, _)| *c == d.code) {
                i
            } else {
                rules.push((d.code, d.severity));
                rules.len() - 1
            };
            let end = if d.end < d.start { d.start } else { d.end };
            results.push(json!({
                "ruleId": d.code,
                "ruleIndex": index,
                "level": d.severity.as_str(),
                "message": { "text": d.message },
                "locations": [{
                    "physicalLocation": {
                        "artifactLocation": { "uri": uri },
                        "region": {
                            "startLine": d.start.line,
                            "startColumn": d.start.column,
                            "endLine": end.line,
                            "endColumn": end.column,
                        }
                    }
                }],
            }));
        }
        if file.report.omitted > 0 {
            notifications.push(json!({
                "level": "error",
                "message": {
                    "text": format!("{}: {} more diagnostics not shown", file.path, file.report.omitted)
                },
                "locations": [{
                    "physicalLocation": { "artifactLocation": { "uri": uri } }
                }],
            }));
        }
    }
    let rules: Vec<Value> = rules
        .iter()
        .map(|(code, severity)| {
            json!({
                "id": code,
                "name": code,
                "shortDescription": { "text": rule_description(code) },
                "helpUri": DOCS_URI,
                "defaultConfiguration": { "level": severity.as_str() },
            })
        })
        .collect();
    let log = json!({
        "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
        "version": "2.1.0",
        "runs": [{
            "tool": {
                "driver": {
                    "name": "jr-jenkinsfile",
                    "version": env!("CARGO_PKG_VERSION"),
                    "informationUri": DOCS_URI,
                    "rules": rules,
                }
            },
            "columnKind": "unicodeCodePoints",
            "invocations": [{
                "executionSuccessful": true,
                "toolExecutionNotifications": notifications,
            }],
            "results": results,
        }]
    });
    serde_json::to_string(&log).unwrap_or_else(|e| format!("{{\"error\":\"{e}\"}}"))
}

/// A short description of a rule, from where its code comes from.
fn rule_description(code: &str) -> String {
    if code.starts_with("jr.") {
        format!("jr-jenkinsfile rule {code}")
    } else {
        format!("Declarative Pipeline validator message {code}")
    }
}

/// A path as a relative URI reference: `/` separators, no leading `./`, and every byte
/// outside the URI unreserved set (and `/`) percent-encoded.
fn sarif_uri(path: &str) -> String {
    let path = path.replace('\\', "/");
    let path = path.strip_prefix("./").unwrap_or(&path);
    let mut out = String::with_capacity(path.len());
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sarif_uris_are_relative_and_encoded() {
        assert_eq!(sarif_uri("./a/Jenkinsfile"), "a/Jenkinsfile");
        assert_eq!(sarif_uri("a b/č%.groovy"), "a%20b/%C4%8D%25.groovy");
        assert_eq!(sarif_uri("dir\\Jenkinsfile"), "dir/Jenkinsfile");
    }
}

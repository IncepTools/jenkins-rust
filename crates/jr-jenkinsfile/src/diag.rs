//! Diagnostics, source positions and the byte-offset to line/column conversion.

use serde::Serialize;

/// A byte range in the source text, `start..end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Span {
    pub(crate) start: usize,
    pub(crate) end: usize,
}

impl Span {
    pub(crate) fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    /// The smallest span covering both.
    pub(crate) fn to(self, other: Span) -> Span {
        Span::new(self.start.min(other.start), self.end.max(other.end))
    }
}

/// How serious a diagnostic is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// The controller would reject the Jenkinsfile, or it is not valid Groovy.
    Error,
    /// Suspicious, but the controller would accept it.
    Warning,
}

impl Severity {
    /// Lower-case name, as printed in reports.
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
        }
    }
}

/// A 1-based line and column. Columns count Unicode scalar values (a tab is one column).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Position {
    /// Line number, starting at 1.
    pub line: usize,
    /// Column number, starting at 1.
    pub column: usize,
}

/// One problem found in a Jenkinsfile.
///
/// `code` is stable. Codes that start with `ModelParser.`, `ModelValidatorImpl.` or `Parser.`
/// are the message keys of the `pipeline-model-definition` plugin's validator, and the message
/// uses that key's text. Codes that start with `jr.` are this tool's own (Groovy syntax, input
/// limits, and the step catalogue).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    /// Error or warning.
    pub severity: Severity,
    /// Stable identifier of the rule.
    pub code: &'static str,
    /// Human-readable message.
    pub message: String,
    /// Where the problem starts.
    pub start: Position,
    /// Where the problem ends (exclusive).
    pub end: Position,
}

/// A diagnostic still in byte offsets, before line/column conversion.
#[derive(Debug, Clone)]
pub(crate) struct RawDiag {
    pub(crate) severity: Severity,
    pub(crate) code: &'static str,
    pub(crate) message: String,
    pub(crate) span: Span,
}

/// Collects diagnostics while lexing, parsing and validating.
#[derive(Debug, Default)]
pub(crate) struct Sink {
    pub(crate) diags: Vec<RawDiag>,
}

impl Sink {
    pub(crate) fn error(&mut self, code: &'static str, span: Span, message: impl Into<String>) {
        self.push(Severity::Error, code, span, message);
    }

    pub(crate) fn push(
        &mut self,
        severity: Severity,
        code: &'static str,
        span: Span,
        message: impl Into<String>,
    ) {
        self.diags.push(RawDiag {
            severity,
            code,
            message: message.into(),
            span,
        });
    }
}

/// Maps byte offsets to 1-based line and column.
pub(crate) struct LineIndex<'a> {
    src: &'a str,
    /// Byte offset of the start of each line.
    starts: Vec<usize>,
}

impl<'a> LineIndex<'a> {
    pub(crate) fn new(src: &'a str) -> Self {
        let mut starts = vec![0];
        starts.extend(
            src.bytes()
                .enumerate()
                .filter(|&(_, b)| b == b'\n')
                .map(|(i, _)| i + 1),
        );
        Self { src, starts }
    }

    /// The position of `offset`. Offsets past the end, or inside a UTF-8 sequence, are clamped
    /// to the nearest valid place before them.
    pub(crate) fn position(&self, offset: usize) -> Position {
        let mut offset = offset.min(self.src.len());
        while offset > 0 && !self.src.is_char_boundary(offset) {
            offset -= 1;
        }
        // `starts[0] == 0 <= offset`, so the partition point is at least 1.
        let line_idx = self
            .starts
            .partition_point(|&s| s <= offset)
            .saturating_sub(1);
        let line_start = self.starts.get(line_idx).copied().unwrap_or(0);
        let column = self
            .src
            .get(line_start..offset)
            .map_or(0, |s| s.chars().count());
        Position {
            line: line_idx + 1,
            column: column + 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_are_one_based_and_count_chars() {
        let idx = LineIndex::new("ab\nčd\n\nx");
        assert_eq!(idx.position(0), Position { line: 1, column: 1 });
        assert_eq!(idx.position(2), Position { line: 1, column: 3 });
        assert_eq!(idx.position(3), Position { line: 2, column: 1 });
        // 'č' is two bytes; 'd' is the second character.
        assert_eq!(idx.position(5), Position { line: 2, column: 2 });
        assert_eq!(idx.position(7), Position { line: 3, column: 1 });
        assert_eq!(idx.position(8), Position { line: 4, column: 1 });
    }

    #[test]
    fn offsets_out_of_range_or_mid_char_are_clamped() {
        let idx = LineIndex::new("čx");
        assert_eq!(idx.position(1), Position { line: 1, column: 1 });
        assert_eq!(idx.position(99), Position { line: 1, column: 3 });
        assert_eq!(
            LineIndex::new("").position(5),
            Position { line: 1, column: 1 }
        );
    }

    #[test]
    fn span_to_covers_both() {
        assert_eq!(Span::new(4, 6).to(Span::new(1, 2)), Span::new(1, 6));
        assert_eq!(Severity::Warning.as_str(), "warning");
    }
}

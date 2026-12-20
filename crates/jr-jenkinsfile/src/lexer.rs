//! Groovy tokens, as far as Jenkinsfiles need them.
//!
//! Comments and horizontal white space are dropped. Newlines are kept, because Groovy ends a
//! statement at a newline. Strings are one token each, including `GStrings` with `${...}`
//! interpolation (the interpolated expression is scanned only to find where the string ends).
//! The lexer never fails: problems become diagnostics, and lexing goes on where that is safe.

use crate::diag::{Sink, Span};

/// Kinds of token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Identifier or keyword.
    Ident,
    /// Integer or decimal literal.
    Number,
    /// Any string literal: `'…'`, `"…"`, `'''…'''`, `"""…"""`, `/…/`, `$/…/$`.
    Str,
    /// Operator or other punctuation, such as `=`, `.`, `->`.
    Op,
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    Comma,
    Semi,
    Newline,
}

/// One token: a kind and where it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Token {
    pub(crate) kind: Kind,
    pub(crate) span: Span,
}

/// Groovy operators, longest first so the first match is the longest.
const OPERATORS: &[&str] = &[
    ">>>=", "...", "..<", "<=>", "===", "!==", "**=", "<<=", ">>=", ">>>", "==~", "?.", "*.", ".&",
    ".@", "?:", "->", "=~", "==", "!=", "<=", ">=", "&&", "||", "++", "--", "+=", "-=", "*=", "/=",
    "%=", "&=", "|=", "^=", "<<", ">>", "..", "::", "**", "+", "-", "*", "/", "%", "=", "<", ">",
    "!", "~", "?", ":", ".", "&", "|", "^", "@",
];

/// Keywords after which a `/` starts a slashy string rather than a division.
const KEYWORDS_BEFORE_VALUE: &[&str] = &[
    "return", "case", "in", "assert", "throw", "else", "if", "while", "for", "new", "yield",
];

/// Tokenises `src`. Stops early (with a diagnostic) only when `GString` nesting exceeds
/// `max_depth`; `fatal` is then true.
pub(crate) fn tokenize(src: &str, max_depth: usize, sink: &mut Sink) -> (Vec<Token>, bool) {
    let mut lx = Lexer {
        src,
        bytes: src.as_bytes(),
        pos: 0,
        depth: 0,
        max_depth,
        fatal: false,
        prev_allows_division: false,
        sink,
    };
    let mut out = Vec::new();
    while let Some(tok) = lx.next_token() {
        out.push(tok);
    }
    (out, lx.fatal)
}

struct Lexer<'a, 's> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    /// Current `GString` interpolation nesting.
    depth: usize,
    max_depth: usize,
    fatal: bool,
    /// True when the previous token ends a value, so `/` means division.
    prev_allows_division: bool,
    sink: &'s mut Sink,
}

impl Lexer<'_, '_> {
    fn byte(&self, at: usize) -> Option<u8> {
        self.bytes.get(at).copied()
    }

    fn starts_with(&self, s: &str) -> bool {
        self.bytes
            .get(self.pos..)
            .is_some_and(|rest| rest.starts_with(s.as_bytes()))
    }

    fn peek_char(&self) -> Option<char> {
        self.src.get(self.pos..).and_then(|s| s.chars().next())
    }

    /// Advances over one character (not one byte), so `pos` stays on a char boundary.
    fn bump_char(&mut self) {
        if let Some(c) = self.peek_char() {
            self.pos += c.len_utf8();
        } else {
            self.pos = self.bytes.len();
        }
    }

    fn token(&mut self, kind: Kind, start: usize) -> Token {
        self.prev_allows_division = match kind {
            Kind::Ident => {
                let text = self.src.get(start..self.pos).unwrap_or("");
                !KEYWORDS_BEFORE_VALUE.contains(&text)
            }
            Kind::Number | Kind::Str | Kind::RParen | Kind::RBracket | Kind::RBrace => true,
            _ => false,
        };
        Token {
            kind,
            span: Span::new(start, self.pos),
        }
    }

    fn next_token(&mut self) -> Option<Token> {
        loop {
            if self.fatal {
                return None;
            }
            let start = self.pos;
            let b = self.byte(start)?;
            match b {
                b' ' | b'\t' | b'\r' | 0x0c => self.pos += 1,
                b'\n' => {
                    self.pos += 1;
                    return Some(self.token(Kind::Newline, start));
                }
                b'\\' if matches!(self.byte(start + 1), Some(b'\n')) => self.pos += 2,
                b'\\'
                    if self.byte(start + 1) == Some(b'\r')
                        && self.byte(start + 2) == Some(b'\n') =>
                {
                    self.pos += 3;
                }
                b'#' if start == 0 && self.byte(1) == Some(b'!') => self.skip_line(),
                b'/' if self.byte(start + 1) == Some(b'/') => self.skip_line(),
                b'/' if self.byte(start + 1) == Some(b'*') => {
                    if let Some(tok) = self.block_comment(start) {
                        return Some(tok);
                    }
                }
                b'\'' | b'"' => {
                    self.quoted(b);
                    return Some(self.token(Kind::Str, start));
                }
                b'$' if self.byte(start + 1) == Some(b'/') => {
                    self.pos += 2;
                    self.dollar_slashy(start);
                    return Some(self.token(Kind::Str, start));
                }
                b'/' if !self.prev_allows_division => {
                    self.pos += 1;
                    self.slashy(start);
                    return Some(self.token(Kind::Str, start));
                }
                b'0'..=b'9' => {
                    self.number();
                    return Some(self.token(Kind::Number, start));
                }
                b'(' => return Some(self.single(Kind::LParen)),
                b')' => return Some(self.single(Kind::RParen)),
                b'[' => return Some(self.single(Kind::LBracket)),
                b']' => return Some(self.single(Kind::RBracket)),
                b'{' => return Some(self.single(Kind::LBrace)),
                b'}' => return Some(self.single(Kind::RBrace)),
                b',' => return Some(self.single(Kind::Comma)),
                b';' => return Some(self.single(Kind::Semi)),
                _ => {
                    if self.peek_char().is_some_and(is_ident_start) {
                        self.ident();
                        return Some(self.token(Kind::Ident, start));
                    }
                    if let Some(op) = OPERATORS.iter().find(|op| self.starts_with(op)) {
                        self.pos += op.len();
                        return Some(self.token(Kind::Op, start));
                    }
                    self.bump_char();
                    let text = self.src.get(start..self.pos).unwrap_or("?");
                    self.sink.error(
                        "jr.syntax.unexpected-character",
                        Span::new(start, self.pos),
                        format!("Unexpected character {text:?}"),
                    );
                }
            }
        }
    }

    fn single(&mut self, kind: Kind) -> Token {
        let start = self.pos;
        self.pos += 1;
        self.token(kind, start)
    }

    fn skip_line(&mut self) {
        while let Some(b) = self.byte(self.pos) {
            if b == b'\n' {
                break;
            }
            self.pos += 1;
        }
    }

    /// Skips `/* … */`. A comment that spans lines counts as a newline.
    fn block_comment(&mut self, start: usize) -> Option<Token> {
        self.pos += 2;
        let rest = self.bytes.get(self.pos..).unwrap_or(&[]);
        let Some(end) = rest.windows(2).position(|w| w == b"*/") else {
            self.pos = self.bytes.len();
            self.sink.error(
                "jr.syntax.unterminated-comment",
                Span::new(start, start + 2),
                "Unterminated /* comment",
            );
            return None;
        };
        let body = rest.get(..end).unwrap_or(&[]);
        self.pos += end + 2;
        body.contains(&b'\n')
            .then(|| self.token(Kind::Newline, start))
    }

    fn ident(&mut self) {
        while self.peek_char().is_some_and(is_ident_part) {
            self.bump_char();
        }
    }

    fn number(&mut self) {
        let digits = |lx: &mut Self| {
            while lx
                .byte(lx.pos)
                .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                // Hex digits, exponent markers and type suffixes are all alphanumeric.
                if matches!(lx.byte(lx.pos), Some(b'e' | b'E'))
                    && matches!(lx.byte(lx.pos + 1), Some(b'+' | b'-'))
                {
                    lx.pos += 1;
                }
                lx.pos += 1;
            }
        };
        digits(self);
        // A decimal point only when a digit follows: `1..3` is a range, `1.abs()` a call.
        if self.byte(self.pos) == Some(b'.')
            && self.byte(self.pos + 1).is_some_and(|b| b.is_ascii_digit())
        {
            self.pos += 1;
            digits(self);
        }
    }

    /// Single-, double- and triple-quoted strings. `pos` is on the opening quote.
    fn quoted(&mut self, quote: u8) {
        let start = self.pos;
        let triple = self.byte(start + 1) == Some(quote) && self.byte(start + 2) == Some(quote);
        let interpolates = quote == b'"';
        self.pos += if triple { 3 } else { 1 };
        loop {
            let Some(b) = self.byte(self.pos) else {
                self.unterminated(start, "string literal");
                return;
            };
            match b {
                b'\\' => {
                    self.pos += 1;
                    self.bump_char();
                }
                b'\n' if !triple => {
                    // A single-line string cannot contain a raw newline. End it here so the
                    // following lines are still checked.
                    self.unterminated(start, "string literal");
                    return;
                }
                b'$' if interpolates && self.byte(self.pos + 1) == Some(b'{') => {
                    if !self.interpolation() {
                        return;
                    }
                }
                _ if b == quote => {
                    if !triple {
                        self.pos += 1;
                        return;
                    }
                    if self.byte(self.pos + 1) == Some(quote)
                        && self.byte(self.pos + 2) == Some(quote)
                    {
                        self.pos += 3;
                        return;
                    }
                    self.pos += 1;
                }
                _ => self.bump_char(),
            }
        }
    }

    /// `/…/`. `pos` is just after the opening slash.
    fn slashy(&mut self, start: usize) {
        loop {
            let Some(b) = self.byte(self.pos) else {
                self.unterminated(start, "slashy string");
                return;
            };
            match b {
                b'\\' if self.byte(self.pos + 1) == Some(b'/') => self.pos += 2,
                b'/' => {
                    self.pos += 1;
                    return;
                }
                b'$' if self.byte(self.pos + 1) == Some(b'{') => {
                    if !self.interpolation() {
                        return;
                    }
                }
                _ => self.bump_char(),
            }
        }
    }

    /// `$/…/$`. `pos` is just after the opening `$/`.
    fn dollar_slashy(&mut self, start: usize) {
        loop {
            let Some(b) = self.byte(self.pos) else {
                self.unterminated(start, "dollar-slashy string");
                return;
            };
            match b {
                b'$' if matches!(self.byte(self.pos + 1), Some(b'$' | b'/')) => self.pos += 2,
                b'$' if self.byte(self.pos + 1) == Some(b'{') => {
                    if !self.interpolation() {
                        return;
                    }
                }
                b'/' if self.byte(self.pos + 1) == Some(b'$') => {
                    self.pos += 2;
                    return;
                }
                _ => self.bump_char(),
            }
        }
    }

    /// Skips a `${ … }` interpolation, `pos` on the `$`. Returns false when the string cannot
    /// continue (end of input, or the nesting limit was hit).
    fn interpolation(&mut self) -> bool {
        let open = self.pos;
        self.pos += 2;
        if self.depth >= self.max_depth {
            self.sink.error(
                "jr.limits.depth",
                Span::new(open, self.pos),
                format!("Nesting deeper than {} levels", self.max_depth),
            );
            self.fatal = true;
            self.pos = self.bytes.len();
            return false;
        }
        self.depth += 1;
        let saved = self.prev_allows_division;
        self.prev_allows_division = false;
        let mut braces = 1usize;
        let closed = loop {
            match self.next_token() {
                None => break false,
                Some(t) if t.kind == Kind::LBrace => braces += 1,
                Some(t) if t.kind == Kind::RBrace => {
                    braces -= 1;
                    if braces == 0 {
                        break true;
                    }
                }
                Some(_) => {}
            }
        };
        self.depth -= 1;
        self.prev_allows_division = saved;
        if !closed && !self.fatal {
            self.sink.error(
                "jr.syntax.unterminated-interpolation",
                Span::new(open, open + 2),
                "Unterminated ${ interpolation",
            );
        }
        closed
    }

    fn unterminated(&mut self, start: usize, what: &str) {
        let end = (start + 1).min(self.bytes.len());
        self.sink.error(
            "jr.syntax.unterminated-string",
            Span::new(start, end),
            format!("Unterminated {what}"),
        );
    }
}

fn is_ident_start(c: char) -> bool {
    c == '_' || c == '$' || c.is_alphabetic()
}

fn is_ident_part(c: char) -> bool {
    c == '_' || c == '$' || c.is_alphanumeric()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn lex(src: &str) -> (Vec<(Kind, &str)>, Vec<&'static str>) {
        let mut sink = Sink::default();
        let (toks, _) = tokenize(src, 8, &mut sink);
        let toks = toks
            .iter()
            .map(|t| (t.kind, &src[t.span.start..t.span.end]))
            .collect();
        (toks, sink.diags.iter().map(|d| d.code).collect())
    }

    #[test]
    fn strings_of_every_kind_are_one_token() {
        for s in [
            "'a\\'b'",
            r#""x ${ "}" + y } z""#,
            "'''multi\nline'''",
            "\"\"\"a \"\" b\nc\"\"\"",
            "/a\\/b ${x}/",
            "$/a/b$/c$$/$",
        ] {
            let (toks, diags) = lex(s);
            assert_eq!(toks, vec![(Kind::Str, s)], "{s}");
            assert!(diags.is_empty(), "{s}: {diags:?}");
        }
    }

    #[test]
    fn slash_after_a_value_is_division() {
        let (toks, _) = lex("a / b / 2");
        assert!(toks.iter().all(|t| t.0 != Kind::Str));
        let (toks, _) = lex("x = /re/");
        assert_eq!(toks.last(), Some(&(Kind::Str, "/re/")));
        let (toks, _) = lex("return /re/");
        assert_eq!(toks.last(), Some(&(Kind::Str, "/re/")));
    }

    #[test]
    fn comments_shebang_and_continuations_are_skipped() {
        let (toks, diags) = lex("#!/usr/bin/env groovy\na // c\n/* x */ b /* \n */ c \\\n d");
        let kinds: Vec<_> = toks.iter().map(|t| t.0).collect();
        assert_eq!(
            kinds,
            vec![
                Kind::Newline,
                Kind::Ident,
                Kind::Newline,
                Kind::Ident,
                Kind::Newline,
                Kind::Ident,
                Kind::Ident
            ]
        );
        assert_eq!(diags, Vec::<&str>::new());
    }

    #[test]
    fn numbers_and_operators() {
        let (toks, _) = lex("1..3 0xFF 1.5e-3d 10L ?. ?: -> == =");
        let texts: Vec<_> = toks.iter().map(|t| t.1).collect();
        assert_eq!(
            texts,
            vec![
                "1", "..", "3", "0xFF", "1.5e-3d", "10L", "?.", "?:", "->", "==", "="
            ]
        );
    }

    #[test]
    fn unterminated_things_are_reported() {
        assert_eq!(lex("'abc").1, vec!["jr.syntax.unterminated-string"]);
        assert_eq!(lex("\"abc\nx").1, vec!["jr.syntax.unterminated-string"]);
        assert_eq!(lex("'''abc").1, vec!["jr.syntax.unterminated-string"]);
        assert_eq!(lex("x = /abc").1, vec!["jr.syntax.unterminated-string"]);
        assert_eq!(lex("$/abc").1, vec!["jr.syntax.unterminated-string"]);
        assert_eq!(lex("/* abc").1, vec!["jr.syntax.unterminated-comment"]);
        let (_, d) = lex("\"${abc");
        assert!(d.contains(&"jr.syntax.unterminated-interpolation"), "{d:?}");
        assert_eq!(lex("a # b").1, vec!["jr.syntax.unexpected-character"]);
    }

    #[test]
    fn unicode_identifiers_and_strings() {
        let (toks, diags) = lex("čas = 'ž'");
        assert_eq!(toks.first(), Some(&(Kind::Ident, "čas")));
        assert_eq!(diags, Vec::<&str>::new());
    }

    #[test]
    fn gstring_nesting_is_bounded() {
        let src = "\"${".repeat(50);
        let mut sink = Sink::default();
        let (_, fatal) = tokenize(&src, 8, &mut sink);
        assert!(fatal);
        assert!(sink.diags.iter().any(|d| d.code == "jr.limits.depth"));
    }

    proptest! {
        /// Tokens are in order, do not overlap, stay inside the input and sit on char
        /// boundaries, for any input.
        #[test]
        fn tokens_are_ordered_and_in_bounds(src in "\\PC{0,200}") {
            let mut sink = Sink::default();
            let (toks, _) = tokenize(&src, 16, &mut sink);
            let mut last = 0;
            for t in toks {
                prop_assert!(t.span.start >= last && t.span.start < t.span.end);
                prop_assert!(t.span.end <= src.len());
                prop_assert!(src.is_char_boundary(t.span.start) && src.is_char_boundary(t.span.end));
                last = t.span.end;
            }
            for d in sink.diags {
                prop_assert!(d.span.end <= src.len());
            }
        }
    }
}

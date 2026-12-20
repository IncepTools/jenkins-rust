//! An error-tolerant token tree: blocks of statements, with `(…)`, `[…]` and `{…}` nested.
//!
//! This is deliberately not a full Groovy grammar. It finds statement boundaries and bracket
//! structure, which is all the Declarative checks need, and reports unbalanced brackets. It
//! never rejects an expression it does not understand, so valid Scripted Pipelines don't get
//! false errors from it.

use crate::diag::{Sink, Span};
use crate::lexer::{Kind, Token};

/// `{ statements }`, or the whole file.
#[derive(Debug, Clone)]
pub(crate) struct Block {
    pub(crate) stmts: Vec<Stmt>,
    /// The `{`; `None` for the file itself.
    pub(crate) open: Option<Span>,
    /// The `}`; `None` when missing (already reported).
    pub(crate) close: Option<Span>,
}

impl Block {
    pub(crate) fn span(&self) -> Span {
        let open = self.open.unwrap_or(Span::new(0, 0));
        match (self.close, self.stmts.last()) {
            (Some(c), _) => open.to(c),
            (None, Some(s)) => open.to(s.span()),
            (None, None) => open,
        }
    }
}

/// One statement: a non-empty run of items up to a statement end.
#[derive(Debug, Clone)]
pub(crate) struct Stmt {
    pub(crate) items: Vec<Item>,
}

impl Stmt {
    pub(crate) fn span(&self) -> Span {
        match (self.items.first(), self.items.last()) {
            (Some(a), Some(b)) => a.span().to(b.span()),
            _ => Span::new(0, 0),
        }
    }
}

/// A `(…)` or `[…]` group. Newlines inside do not end statements.
#[derive(Debug, Clone)]
pub(crate) struct Group {
    pub(crate) items: Vec<Item>,
    pub(crate) open: Span,
    pub(crate) close: Option<Span>,
}

/// An element of a statement.
#[derive(Debug, Clone)]
pub(crate) enum Item {
    Tok(Token),
    Paren(Group),
    Bracket(Group),
    Brace(Block),
}

impl Item {
    pub(crate) fn span(&self) -> Span {
        match self {
            Item::Tok(t) => t.span,
            Item::Paren(g) | Item::Bracket(g) => {
                let last = g.items.last().map_or(g.open, Item::span);
                g.open.to(g.close.unwrap_or(last))
            }
            Item::Brace(b) => b.span(),
        }
    }
}

/// Operators that cannot end an expression, so a newline after them continues the statement.
const CONTINUING_OPS: &[&str] = &[
    "=", "+", "-", "*", "/", "%", "**", "==", "!=", "===", "!==", "<", ">", "<=", ">=", "<=>",
    "&&", "||", "&", "|", "^", "<<", ">>", ">>>", "=~", "==~", "+=", "-=", "*=", "/=", "%=", "**=",
    "&=", "|=", "^=", "<<=", ">>=", ">>>=", "?", ":", "?:", ".", "?.", "*.", ".&", ".@", "->",
    "..", "..<", "!", "~", "::",
];

/// Operators that, at the start of the next line, continue the previous statement.
const LEADING_CONTINUATION_OPS: &[&str] =
    &[".", "?.", "*.", ".&", ".@", "?:", "&&", "||", "?", ":"];

/// Parses the whole token stream. `fatal` is set when the nesting limit was hit; the tree is
/// then incomplete.
pub(crate) fn parse(src: &str, toks: &[Token], max_depth: usize, sink: &mut Sink) -> (Block, bool) {
    let mut p = Parser {
        src,
        toks,
        pos: 0,
        depth: 0,
        max_depth,
        fatal: false,
        sink,
    };
    let block = p.block_body(None);
    (block, p.fatal)
}

struct Parser<'a, 's> {
    src: &'a str,
    toks: &'a [Token],
    pos: usize,
    depth: usize,
    max_depth: usize,
    fatal: bool,
    sink: &'s mut Sink,
}

impl Parser<'_, '_> {
    fn peek(&self) -> Option<Token> {
        self.toks.get(self.pos).copied()
    }

    fn text(&self, t: Token) -> &str {
        self.src.get(t.span.start..t.span.end).unwrap_or("")
    }

    /// The next token that is not a newline, without consuming anything.
    fn peek_past_newlines(&self) -> Option<Token> {
        self.toks
            .get(self.pos..)?
            .iter()
            .find(|t| t.kind != Kind::Newline)
            .copied()
    }

    fn enter(&mut self, at: Span) -> bool {
        if self.depth >= self.max_depth {
            if !self.fatal {
                self.sink.error(
                    "jr.limits.depth",
                    at,
                    format!("Nesting deeper than {} levels", self.max_depth),
                );
            }
            self.fatal = true;
            return false;
        }
        self.depth += 1;
        true
    }

    /// Statements until the matching `}` (or the end of input for the file).
    fn block_body(&mut self, open: Option<Span>) -> Block {
        let mut stmts = Vec::new();
        let mut close = None;
        loop {
            if self.fatal {
                break;
            }
            let Some(t) = self.peek() else {
                if let Some(o) = open {
                    self.sink
                        .error("jr.syntax.unclosed", o, "Missing '}' for this '{'");
                }
                break;
            };
            match t.kind {
                Kind::Newline | Kind::Semi => self.pos += 1,
                Kind::RBrace if open.is_some() => {
                    self.pos += 1;
                    close = Some(t.span);
                    break;
                }
                Kind::RBrace | Kind::RParen | Kind::RBracket => {
                    self.pos += 1;
                    let text = self.text(t).to_owned();
                    self.sink.error(
                        "jr.syntax.unexpected-close",
                        t.span,
                        format!("Unexpected '{text}' with no matching opening bracket"),
                    );
                }
                _ => {
                    let stmt = self.stmt();
                    if !stmt.items.is_empty() {
                        stmts.push(stmt);
                    }
                }
            }
        }
        Block { stmts, open, close }
    }

    fn stmt(&mut self) -> Stmt {
        let mut items: Vec<Item> = Vec::new();
        loop {
            if self.fatal {
                break;
            }
            let Some(t) = self.peek() else { break };
            match t.kind {
                Kind::Semi | Kind::RBrace | Kind::RParen | Kind::RBracket => break,
                Kind::Newline => {
                    if self.continues(&items) {
                        while self.peek().is_some_and(|t| t.kind == Kind::Newline) {
                            self.pos += 1;
                        }
                    } else {
                        break;
                    }
                }
                _ => {
                    if let Some(item) = self.item() {
                        items.push(item);
                    }
                }
            }
        }
        Stmt { items }
    }

    /// One item starting at the current (non-closing) token.
    fn item(&mut self) -> Option<Item> {
        let t = self.peek()?;
        match t.kind {
            Kind::LParen => self.group(Kind::RParen).map(Item::Paren),
            Kind::LBracket => self.group(Kind::RBracket).map(Item::Bracket),
            Kind::LBrace => {
                self.pos += 1;
                if !self.enter(t.span) {
                    return None;
                }
                let b = self.block_body(Some(t.span));
                self.depth -= 1;
                Some(Item::Brace(b))
            }
            _ => {
                self.pos += 1;
                Some(Item::Tok(t))
            }
        }
    }

    fn group(&mut self, closer: Kind) -> Option<Group> {
        let open = self.peek()?.span;
        self.pos += 1;
        if !self.enter(open) {
            return None;
        }
        let mut items = Vec::new();
        let mut close = None;
        loop {
            if self.fatal {
                break;
            }
            let Some(t) = self.peek() else {
                self.report_unclosed(open, closer);
                break;
            };
            match t.kind {
                Kind::Newline | Kind::Semi => self.pos += 1,
                k if k == closer => {
                    self.pos += 1;
                    close = Some(t.span);
                    break;
                }
                Kind::RParen | Kind::RBracket | Kind::RBrace => {
                    // Wrong closer: leave it for the enclosing level.
                    self.report_unclosed(open, closer);
                    break;
                }
                _ => {
                    if let Some(item) = self.item() {
                        items.push(item);
                    }
                }
            }
        }
        self.depth -= 1;
        Some(Group { items, open, close })
    }

    fn report_unclosed(&mut self, open: Span, closer: Kind) {
        let (o, c) = if closer == Kind::RParen {
            ('(', ')')
        } else {
            ('[', ']')
        };
        self.sink.error(
            "jr.syntax.unclosed",
            open,
            format!("Missing '{c}' for this '{o}'"),
        );
    }

    /// Whether a newline after `items` continues the same statement.
    fn continues(&self, items: &[Item]) -> bool {
        let Some(last) = items.last() else {
            return false;
        };
        let is_import = matches!(items.first(), Some(Item::Tok(t)) if self.text(*t) == "import");
        if let Item::Tok(t) = last {
            if t.kind == Kind::Comma
                || (t.kind == Kind::Op && !is_import && CONTINUING_OPS.contains(&self.text(*t)))
            {
                return true;
            }
        }
        let Some(next) = self.peek_past_newlines() else {
            return false;
        };
        match next.kind {
            Kind::Op => LEADING_CONTINUATION_OPS.contains(&self.text(next)),
            Kind::Ident => matches!(self.text(next), "else" | "catch" | "finally"),
            // Allman style: `stage('x')` or `pipeline` with the `{` on the next line.
            Kind::LBrace => {
                matches!(last, Item::Paren(_))
                    || (items.len() == 1 && matches!(last, Item::Tok(t) if t.kind == Kind::Ident))
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::tokenize;

    fn run(src: &str, depth: usize) -> (Block, Vec<&'static str>, bool) {
        let mut sink = Sink::default();
        let (toks, _) = tokenize(src, depth, &mut sink);
        let (b, fatal) = parse(src, &toks, depth, &mut sink);
        (b, sink.diags.iter().map(|d| d.code).collect(), fatal)
    }

    #[test]
    fn statements_split_on_newlines_and_semicolons() {
        let (b, d, _) = run("a 1\nb(2); c\n\nd = [1,\n 2]", 16);
        assert_eq!(b.stmts.len(), 4);
        assert_eq!(d, Vec::<&str>::new());
    }

    #[test]
    fn continuation_rules() {
        // Trailing operator, leading dot, else on the next line, Allman braces.
        let src =
            "x = 1 +\n 2\nfoo()\n .bar()\nif (a) {\n}\nelse {\n}\nstage('s')\n{\n}\npipeline\n{\n}";
        let (b, d, _) = run(src, 16);
        assert_eq!(b.stmts.len(), 5, "{b:#?}");
        assert_eq!(d, Vec::<&str>::new());
        // An import ending in `*` does not swallow the next line.
        let (b, _, _) = run("import a.b.*\npipeline {}", 16);
        assert_eq!(b.stmts.len(), 2);
    }

    #[test]
    fn unbalanced_brackets_are_reported() {
        assert_eq!(run("a {", 16).1, vec!["jr.syntax.unclosed"]);
        assert_eq!(run("a }", 16).1, vec!["jr.syntax.unexpected-close"]);
        assert_eq!(run("f(1, 2", 16).1, vec!["jr.syntax.unclosed"]);
        assert_eq!(
            run("x = [1, 2)", 16).1,
            vec!["jr.syntax.unclosed", "jr.syntax.unexpected-close"]
        );
        assert_eq!(run("a { f( }", 16).1, vec!["jr.syntax.unclosed"]);
    }

    #[test]
    fn nesting_limit_stops_parsing() {
        let src = "{".repeat(100_000);
        let (_, d, fatal) = run(&src, 32);
        assert!(fatal);
        assert_eq!(d, vec!["jr.limits.depth"]);
        let (_, d, fatal) = run(&"f(".repeat(100), 32);
        assert!(fatal);
        assert_eq!(d, vec!["jr.limits.depth"]);
    }

    #[test]
    fn spans_cover_items() {
        let (b, _, _) = run("a (1) [2] { x }", 16);
        let s = b.stmts.first().unwrap();
        assert_eq!(s.span(), Span::new(0, 15));
        assert_eq!(b.span(), Span::new(0, 15));
        let (b, _, _) = run("a { x", 16);
        assert_eq!(b.stmts[0].span(), Span::new(0, 5));
    }
}

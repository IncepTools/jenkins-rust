//! Declarative Pipeline structure checks.
//!
//! Every rule here mirrors one in the `pipeline-model-definition` plugin (checked against
//! version 2.2293.v6e7193cec599: its `Messages.properties`, `ast-schema.json`, and the string
//! constants of the compiled `ModelParser` and `ModelValidatorImpl`). The diagnostic code is
//! the plugin's message key and the message is that key's text. Where the plugin's exact
//! argument for a placeholder could not be read from the compiled classes, the docs say so
//! (`docs/components/jenkinsfile.md`).
//!
//! Rules that depend on what is installed on a controller (step names and parameters, agent
//! types, `when` conditions, options, triggers, parameter types) use the step catalogue
//! ([`Catalog`]). With a complete catalogue they are errors, as on that controller; otherwise
//! warnings. An unknown step is always a warning: the controller's validator accepts it (it may
//! be a shared library's global variable) and the build fails only when it runs.

use std::collections::HashSet;

use crate::catalog::{Catalog, nearest};
use crate::diag::{Severity, Sink, Span};
use crate::lexer::{Kind, Token};
use crate::parser::{Block, Group, Item, Stmt};

/// Sections allowed directly in `pipeline { }` (`ModelParser.parsePipelineStep`).
const PIPELINE_SECTIONS: &[&str] = &[
    "agent",
    "environment",
    "libraries",
    "options",
    "parameters",
    "post",
    "stages",
    "tools",
    "triggers",
];

/// Sections allowed in `stage { }` (`ModelParser.parseStage`).
const STAGE_SECTIONS: &[&str] = &[
    "agent",
    "environment",
    "failFast",
    "input",
    "matrix",
    "options",
    "parallel",
    "post",
    "stages",
    "steps",
    "tools",
    "when",
];

/// Sections allowed in `matrix { }` (`ModelParser.parseMatrix`).
const MATRIX_SECTIONS: &[&str] = &[
    "agent",
    "axes",
    "environment",
    "excludes",
    "input",
    "options",
    "post",
    "stages",
    "tools",
    "when",
];

/// Fields allowed in `input { }` (`ModelParser.parseInput`).
const INPUT_FIELDS: &[&str] = &[
    "id",
    "message",
    "ok",
    "parameters",
    "submitter",
    "submitterParameter",
];

/// Build conditions for `post`, ordered as the plugin orders them (descending `@Extension`
/// ordinal of the classes in `model.conditions`).
const POST_CONDITIONS: &[&str] = &[
    "always",
    "changed",
    "fixed",
    "regression",
    "aborted",
    "success",
    "unsuccessful",
    "unstable",
    "failure",
    "notBuilt",
    "cleanup",
];

/// `when` options that are not conditions (`ModelASTWhen` fields).
const WHEN_OPTIONS: &[&str] = &["beforeAgent", "beforeInput", "beforeOptions"];

/// `when` conditions of the plugin that hold other conditions.
const NESTED_WHEN: &[&str] = &["allOf", "anyOf", "not"];

/// `when` conditions of the plugin that take arguments and no block (`expression` takes a
/// block of code, not conditions).
const SIMPLE_WHEN: &[&str] = &[
    "branch",
    "buildingTag",
    "changeRequest",
    "changelog",
    "changeset",
    "environment",
    "equals",
    "isRestartedRun",
    "tag",
    "triggeredBy",
];

/// Groovy keywords: a statement starting with one is not a step.
const KEYWORDS: &[&str] = &[
    "abstract",
    "assert",
    "break",
    "case",
    "catch",
    "class",
    "continue",
    "def",
    "default",
    "do",
    "else",
    "enum",
    "final",
    "finally",
    "for",
    "if",
    "import",
    "interface",
    "new",
    "package",
    "private",
    "protected",
    "public",
    "return",
    "static",
    "switch",
    "synchronized",
    "throw",
    "trait",
    "try",
    "var",
    "while",
];

/// What a statement looks like, as far as Declarative cares.
enum Shape<'t> {
    /// `name`, `name args`, `name(args)`, each optionally followed by `{ block }`.
    Call {
        name: Token,
        paren: Option<&'t Group>,
        command: &'t [Item],
        block: Option<&'t Block>,
    },
    /// `NAME = value`.
    Assign { name: Token },
    /// `obj.method(...)`, `obj.field = x`, and similar.
    Member { name: Token },
    /// Anything else (keyword statements, expressions, declarations).
    Other,
}

impl Shape<'_> {
    fn call_name(&self) -> Option<Token> {
        match self {
            Shape::Call { name, .. } => Some(*name),
            _ => None,
        }
    }
}

/// The result of looking for a Declarative Pipeline.
pub(crate) struct Outcome {
    /// True when the file has a top-level `pipeline` statement.
    pub(crate) declarative: bool,
}

/// Runs the Declarative checks on the file's top-level block.
pub(crate) fn check(src: &str, file: &Block, catalog: &Catalog, sink: &mut Sink) -> Outcome {
    let mut v = Validator {
        src,
        catalog,
        sink,
        inside_parallel: false,
        declarative: false,
    };
    for stmt in &file.stmts {
        let shape = v.shape(stmt);
        let name = shape.call_name().filter(|n| v.text(*n) == "pipeline");
        if let Some(name) = name {
            v.declarative = true;
            match shape {
                Shape::Call {
                    block: Some(b),
                    paren: None,
                    command: [],
                    ..
                } => v.pipeline(b),
                _ => v.sink.error(
                    "ModelParser.PipelineStepWithoutBlock",
                    name.span,
                    "Expected a block with the \"pipeline\" step",
                ),
            }
        } else if let Some(body) = Validator::method_body(stmt) {
            v.library_pipelines(body);
        } else {
            v.find_nested_pipelines(stmt);
        }
    }
    Outcome {
        declarative: v.declarative,
    }
}

struct Validator<'a, 's> {
    src: &'a str,
    catalog: &'a Catalog,
    sink: &'s mut Sink,
    /// True while checking the stages of a `parallel` or a `matrix`, at any depth.
    inside_parallel: bool,
    /// True once a `pipeline { }` was checked.
    declarative: bool,
}

impl<'a> Validator<'a, '_> {
    /// Severity of a problem found through the catalogue.
    fn catalog_severity(&self) -> Severity {
        if self.catalog.is_complete() {
            Severity::Error
        } else {
            Severity::Warning
        }
    }

    fn text(&self, t: Token) -> &'a str {
        self.src.get(t.span.start..t.span.end).unwrap_or("")
    }

    fn source(&self, span: Span) -> String {
        let raw = self.src.get(span.start..span.end).unwrap_or("");
        let one_line: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        if one_line.chars().count() > 80 {
            let cut: String = one_line.chars().take(77).collect();
            format!("{cut}...")
        } else {
            one_line
        }
    }

    fn shape<'t>(&self, stmt: &'t Stmt) -> Shape<'t> {
        let Some(Item::Tok(first)) = stmt.items.first() else {
            return Shape::Other;
        };
        if first.kind != Kind::Ident || KEYWORDS.contains(&self.text(*first)) {
            return Shape::Other;
        }
        let rest = stmt.items.get(1..).unwrap_or(&[]);
        if let Some(Item::Tok(t)) = rest.first() {
            if t.kind == Kind::Op {
                return match self.text(*t) {
                    "=" => Shape::Assign { name: *first },
                    "." | "?." | "*." | ".&" | ".@" => Shape::Member { name: *first },
                    _ => Shape::Other,
                };
            }
        }
        let (paren, rest) = match rest.split_first() {
            Some((Item::Paren(g), tail)) => (Some(g), tail),
            _ => (None, rest),
        };
        let (block, command) = match rest.split_last() {
            Some((Item::Brace(b), head)) => (Some(b), head),
            _ => (None, rest),
        };
        if paren.is_some() && !command.is_empty() {
            // `f(x).g()`, `f(x) + 1`: an expression, not a single call.
            return match command.first() {
                Some(Item::Tok(t)) if matches!(self.text(*t), "." | "?." | "*.") => {
                    Shape::Member { name: *first }
                }
                _ => Shape::Other,
            };
        }
        // `String x = 'a'` is a declaration; `x++`, `x += 1` are expressions.
        let declares = command
            .iter()
            .any(|i| matches!(i, Item::Tok(t) if t.kind == Kind::Op && self.text(*t) == "="));
        let starts_with_op = matches!(command.first(), Some(Item::Tok(t)) if t.kind == Kind::Op);
        if declares || starts_with_op {
            return Shape::Other;
        }
        Shape::Call {
            name: *first,
            paren,
            command,
            block,
        }
    }

    /// `'echo' 'x'`, `"sh"('x')`: Groovy calls a method named by a plain string literal, and
    /// the plugin accepts it as a step. Its name and arguments are not checked.
    fn string_call(&self, stmt: &Stmt) -> bool {
        match stmt.items.as_slice() {
            [Item::Tok(name), next, ..] if name.kind == Kind::Str => {
                let text = self.text(*name);
                let plain = (text.starts_with('\'') || text.starts_with('"'))
                    && !text.contains("${")
                    && !text.starts_with("'''")
                    && !text.starts_with("\"\"\"");
                plain && !matches!(next, Item::Tok(t) if t.kind == Kind::Op)
            }
            _ => false,
        }
    }

    /// The body of a method definition such as `def call(Map args) { ... }`: at least one
    /// name before the method name, then parameters, then the body.
    fn method_body(stmt: &Stmt) -> Option<&Block> {
        match stmt.items.as_slice() {
            [
                head @ ..,
                Item::Tok(name),
                Item::Paren(_),
                Item::Brace(body),
            ] if name.kind == Kind::Ident
                && !head.is_empty()
                && head.iter().all(|i| match i {
                    Item::Tok(t) => matches!(t.kind, Kind::Ident | Kind::Op),
                    _ => false,
                })
                && matches!(head.first(), Some(Item::Tok(t)) if t.kind == Kind::Ident) =>
            {
                Some(body)
            }
            _ => None,
        }
    }

    /// A shared library's `vars/*.groovy` defines its Pipeline inside `call()`, possibly in an
    /// `if`: the plugin checks such a `pipeline { }` as if it were at the top level.
    fn library_pipelines(&mut self, block: &Block) {
        for stmt in &block.stmts {
            match self.shape(stmt) {
                Shape::Call {
                    name,
                    block: Some(b),
                    paren: None,
                    command: [],
                } if self.text(name) == "pipeline" => {
                    self.declarative = true;
                    self.pipeline(b);
                }
                _ => {
                    for item in &stmt.items {
                        if let Item::Brace(b) = item {
                            self.library_pipelines(b);
                        }
                    }
                }
            }
        }
    }

    /// Reports `pipeline { }` blocks that are not at the top level.
    fn find_nested_pipelines(&mut self, stmt: &Stmt) {
        for item in &stmt.items {
            match item {
                Item::Brace(b) => {
                    for s in &b.stmts {
                        let nested = match self.shape(s) {
                            Shape::Call {
                                name,
                                block: Some(_),
                                ..
                            } if self.text(name) == "pipeline" => Some(name),
                            _ => None,
                        };
                        if let Some(name) = nested {
                            self.sink.error(
                                "ModelParser.PipelineBlockNotAtTop",
                                name.span,
                                "pipeline block must be at the top-level, not within another block.",
                            );
                        }
                        self.find_nested_pipelines(s);
                    }
                }
                Item::Paren(g) | Item::Bracket(g) => {
                    let inner = Stmt {
                        items: g.items.clone(),
                    };
                    self.find_nested_pipelines(&inner);
                }
                Item::Tok(_) => {}
            }
        }
    }

    fn pipeline(&mut self, block: &Block) {
        let mut seen = HashSet::new();
        for stmt in &block.stmts {
            let shape = self.shape(stmt);
            let Some(name) = shape.call_name() else {
                self.find_nested_pipelines(stmt);
                self.sink.error(
                    "jr.declarative.expected-section",
                    stmt.span(),
                    format!(
                        "Expected a section such as \"stages\" or \"agent\", found \"{}\"",
                        self.source(stmt.span())
                    ),
                );
                continue;
            };
            let text = self.text(name).to_owned();
            if let Some(msg) = renamed_section(&text) {
                self.sink.error(renamed_code(&text), name.span, msg);
                continue;
            }
            if !PIPELINE_SECTIONS.contains(&text.as_str()) {
                self.sink.error(
                    "Parser.UndefinedSection",
                    name.span,
                    format!("Undefined section \"{text}\""),
                );
                continue;
            }
            self.once(&mut seen, name, &text);
            self.section(stmt, &shape, &text, false);
        }
        for required in ["stages", "agent"] {
            if !seen.contains(required) {
                self.sink.error(
                    "ModelValidatorImpl.RequiredSection",
                    block.open.unwrap_or(block.span()),
                    format!("Missing required section \"{required}\""),
                );
            }
        }
    }

    /// Records a section and reports a repeat.
    fn once(&mut self, seen: &mut HashSet<String>, name: Token, text: &str) {
        if !seen.insert(text.to_owned()) {
            self.sink.error(
                "Parser.MultipleOfSection",
                name.span,
                format!("Multiple occurrences of the {text} section"),
            );
        }
    }

    /// Checks one section shared by `pipeline`, `stage` and `matrix`. `in_stage` is false only
    /// for the sections of `pipeline` itself.
    fn section(&mut self, stmt: &Stmt, shape: &Shape<'_>, name: &str, in_stage: bool) {
        let Shape::Call {
            name: tok,
            paren,
            command,
            block,
        } = shape
        else {
            return;
        };
        if name == "agent" {
            self.agent(*tok, *paren, command, *block);
            return;
        }
        if name == "failFast" {
            return;
        }
        let Some(block) = block else {
            self.sink.error(
                "ModelParser.InvalidSectionDefinition",
                stmt.span(),
                format!(
                    "Not a valid section definition: \"{}\". Some extra configuration is required.",
                    self.source(stmt.span())
                ),
            );
            return;
        };
        match name {
            "stages" => self.stages(*tok, block, false),
            "parallel" => {
                let outer = std::mem::replace(&mut self.inside_parallel, true);
                self.stages(*tok, block, true);
                self.inside_parallel = outer;
            }
            "steps" => self.steps(*tok, block, true),
            "post" => {
                if block.stmts.is_empty() {
                    self.sink.error(
                        "ModelValidatorImpl.EmptySection",
                        tok.span,
                        "post can not be empty",
                    );
                }
                self.post(block);
            }
            "environment" => self.environment(*tok, block),
            "when" => {
                if block.stmts.is_empty() {
                    self.sink.error(
                        "ModelValidatorImpl.EmptyWhen",
                        tok.span,
                        "Empty when closure, remove the property or add some content.",
                    );
                }
                self.when_conditions(block);
            }
            "tools" => {
                if block.stmts.is_empty() {
                    self.sink
                        .error("ModelValidatorImpl.NoTools", tok.span, "No tools specified");
                }
                self.tools(block);
            }
            "options" | "triggers" | "parameters" | "libraries" => {
                if block.stmts.is_empty() {
                    self.sink.error(
                        "ModelValidatorImpl.EmptySection",
                        tok.span,
                        format!("{name} can not be empty"),
                    );
                }
                match name {
                    "options" => self.entries(*tok, block, "Options", "option"),
                    "triggers" => self.entries(*tok, block, "Triggers", "trigger"),
                    "parameters" => self.entries(*tok, block, "Build parameters", ""),
                    _ => self.libraries(*tok, block),
                }
                let catalog = self.catalog;
                match name {
                    "options" if in_stage => {
                        self.section_types(block, "option", catalog.stage_options());
                    }
                    "options" => self.section_types(block, "option", catalog.options()),
                    "triggers" => self.section_types(block, "trigger", catalog.triggers()),
                    "parameters" => {
                        self.section_types(block, "parameter", catalog.parameter_types());
                    }
                    _ => {}
                }
            }
            "input" => self.input(*tok, block),
            "matrix" => {
                let outer = std::mem::replace(&mut self.inside_parallel, true);
                self.matrix(*tok, block);
                self.inside_parallel = outer;
            }
            _ => {}
        }
    }

    fn agent(
        &mut self,
        tok: Token,
        paren: Option<&Group>,
        command: &[Item],
        block: Option<&Block>,
    ) {
        if let Some(b) = block {
            if paren.is_some() || !command.is_empty() {
                self.invalid_agent(tok);
                return;
            }
            match b.stmts.as_slice() {
                [] => self
                    .sink
                    .error("ModelParser.ExpectedAgent", tok.span, "Expected an agent"),
                [only] => self.agent_type(only),
                _ => self.sink.error(
                    "ModelParser.OneAgentMax",
                    tok.span,
                    "Only one agent type is allowed per agent section",
                ),
            }
            return;
        }
        let args: &[Item] = match paren {
            Some(g) => &g.items,
            None => command,
        };
        match args {
            [] => self.sink.error(
                "ModelParser.NoArgForAgent",
                tok.span,
                "No argument for agent",
            ),
            [Item::Tok(t)] if t.kind == Kind::Ident && matches!(self.text(*t), "any" | "none") => {}
            _ => self.invalid_agent(tok),
        }
    }

    /// The one entry of `agent { }`: a known type, and known options in its block.
    fn agent_type(&mut self, stmt: &Stmt) {
        let types = self.catalog.agent_types();
        if types.is_empty() {
            return;
        }
        let Shape::Call { name, block, .. } = self.shape(stmt) else {
            return;
        };
        let text = self.text(name).to_owned();
        let severity = self.catalog_severity();
        let Some(agent) = types.iter().find(|a| a.name == text) else {
            let valid = list(types.iter().map(|a| a.name.as_str()));
            self.sink.push(
                severity,
                "ModelValidatorImpl.InvalidAgentType",
                name.span,
                format!("Invalid agent type \"{text}\" specified. Must be one of {valid}"),
            );
            return;
        };
        let (Some(params), Some(block)) = (&agent.parameters, block) else {
            return;
        };
        for s in &block.stmts {
            let Some(key) = self.shape(s).call_name() else {
                continue;
            };
            let k = self.text(key);
            if !params.iter().any(|p| p.name == k) {
                let msg = format!(
                    "Invalid config option \"{k}\" for agent type \"{text}\". Valid config options are {}",
                    list(params.iter().map(|p| p.name.as_str()))
                );
                self.sink.push(
                    severity,
                    "ModelValidatorImpl.InvalidAgentParameter",
                    key.span,
                    msg,
                );
            }
        }
    }

    /// `tools { type 'installation' }`: known types, and installations configured on the
    /// catalogue's controller.
    fn tools(&mut self, block: &Block) {
        for stmt in &block.stmts {
            if let Shape::Call {
                paren: None,
                command: [],
                block: None,
                ..
            } = self.shape(stmt)
            {
                self.sink.error(
                    "ModelParser.ExpectedTool",
                    stmt.span(),
                    "Expected to find \u{2018}someTool \"someVersion\"\u{2019}",
                );
            }
        }
        let tools = self.catalog.tools();
        if tools.is_empty() {
            return;
        }
        let severity = self.catalog_severity();
        for stmt in &block.stmts {
            let Shape::Call {
                name,
                paren,
                command,
                ..
            } = self.shape(stmt)
            else {
                continue;
            };
            let text = self.text(name);
            let Some(tool) = tools.iter().find(|t| t.name == text) else {
                let msg = format!(
                    "Invalid tool type \"{text}\". Valid tool types: {}",
                    list(tools.iter().map(|t| t.name.as_str()))
                );
                self.sink.push(
                    severity,
                    "ModelValidatorImpl.InvalidSectionType",
                    name.span,
                    msg,
                );
                continue;
            };
            let args: &[Item] = paren.map_or(command, |g| g.items.as_slice());
            let (Some(installs), [Item::Tok(value)]) = (&tool.installations, args) else {
                continue;
            };
            let raw = self.text(*value);
            if value.kind != Kind::Str || raw.contains("${") || raw.starts_with('/') {
                continue;
            }
            let wanted = unquote(raw);
            if !installs.iter().any(|i| i == wanted) {
                let near = nearest(wanted, installs.iter().map(String::as_str)).unwrap_or("null");
                let msg = format!(
                    "Tool type \"{text}\" does not have an install of \"{wanted}\" configured - did you mean \"{near}\"?"
                );
                self.sink.push(
                    severity,
                    "ModelValidatorImpl.NoToolVersion",
                    value.span,
                    msg,
                );
            }
        }
    }

    /// The entries of `options`, `triggers` or `parameters` against the catalogue's types.
    fn section_types(&mut self, block: &Block, kind: &str, valid: &[String]) {
        if valid.is_empty() {
            return;
        }
        let severity = self.catalog_severity();
        for stmt in &block.stmts {
            let Some(name) = self.shape(stmt).call_name() else {
                continue;
            };
            let text = self.text(name);
            if !valid.iter().any(|v| v == text) {
                let msg = format!(
                    "Invalid {kind} type \"{text}\". Valid {kind} types: {}",
                    list(valid.iter().map(String::as_str))
                );
                self.sink.push(
                    severity,
                    "ModelValidatorImpl.InvalidSectionType",
                    name.span,
                    msg,
                );
            }
        }
    }

    /// `when` conditions, including those nested in `not`, `allOf` and `anyOf`.
    fn when_conditions(&mut self, block: &Block) {
        let valid = self.catalog.when_conditions();
        let severity = self.catalog_severity();
        for stmt in &block.stmts {
            let Shape::Call {
                name,
                block: inner,
                paren,
                command,
            } = self.shape(stmt)
            else {
                continue;
            };
            let text = self.text(name);
            if WHEN_OPTIONS.contains(&text) {
                continue;
            }
            let has_args = paren.is_some() || !command.is_empty();
            let children = inner.map_or(0, |b| b.stmts.len());
            let nesting = if NESTED_WHEN.contains(&text) {
                if has_args {
                    Some((
                        "ModelValidatorImpl.NestedWhenNoArgs",
                        format!(
                            "No additional arguments are allowed for children when condition \"{text}\"."
                        ),
                    ))
                } else if children == 0 {
                    Some((
                        "ModelValidatorImpl.NestedWhenWithoutChildren",
                        format!(
                            "Nested when condition \"{text}\" requires at least one child condition."
                        ),
                    ))
                } else if text == "not" && children != 1 {
                    Some((
                        "ModelValidatorImpl.NestedWhenWrongChildrenCount",
                        format!(
                            "Nested when condition \"{text}\" requires exactly 1 child condition(s)."
                        ),
                    ))
                } else {
                    None
                }
            } else if inner.is_some() && SIMPLE_WHEN.contains(&text) {
                Some((
                    "ModelValidatorImpl.NoNestedWhenAllowed",
                    format!(
                        "No children when conditions are allowed for when condition \"{text}\"."
                    ),
                ))
            } else {
                None
            };
            if let Some((code, msg)) = nesting {
                self.sink.error(code, name.span, msg);
            }
            if !valid.is_empty() && !valid.iter().any(|v| v == text) {
                let msg = format!(
                    "Unknown conditional {text}. Valid conditionals are: {}",
                    valid.join(", ")
                );
                self.sink.push(
                    severity,
                    "ModelValidatorImpl.UnknownWhenConditional",
                    name.span,
                    msg,
                );
            } else if let (Some(b), "not" | "allOf" | "anyOf") = (inner, text) {
                self.when_conditions(b);
            }
        }
    }

    fn invalid_agent(&mut self, tok: Token) {
        self.sink.error(
            "ModelParser.InvalidAgent",
            tok.span,
            "Only \"agent none\", \"agent any\" or \"agent {...}\" are allowed.",
        );
    }

    /// A `stages` or `parallel` block: a list of `stage` entries.
    fn stages(&mut self, tok: Token, block: &Block, nested: bool) {
        if block.stmts.is_empty() {
            self.sink.error(
                "ModelValidatorImpl.NoStages",
                tok.span,
                "No stages specified",
            );
            return;
        }
        let mut names = HashSet::new();
        for stmt in &block.stmts {
            let shape = self.shape(stmt);
            match shape.call_name() {
                Some(n) if self.text(n) == "stage" => {}
                _ => {
                    self.sink
                        .error("ModelParser.ExpectedStage", stmt.span(), "Expected a stage");
                    continue;
                }
            }
            let Shape::Call {
                name,
                paren,
                command,
                block,
            } = shape
            else {
                continue;
            };
            let stage_name = self.stage_name(paren, command);
            match &stage_name {
                None => self.sink.error(
                    "ModelParser.ExpectedStageName",
                    name.span,
                    "Expected a stage name but did not find any",
                ),
                Some(n) => {
                    if !names.insert(n.clone()) {
                        self.sink.error(
                            "ModelValidatorImpl.DuplicateStageName",
                            name.span,
                            format!("Duplicate stage name: \"{n}\""),
                        );
                    }
                }
            }
            let Some(body) = block else {
                self.sink.error(
                    "ModelParser.StageWithoutBlock",
                    name.span,
                    "Stage does not have a block",
                );
                continue;
            };
            self.stage(name, stage_name.as_deref().unwrap_or(""), body, nested);
        }
    }

    /// The stage name: one string argument, in parentheses or not.
    fn stage_name(&self, paren: Option<&Group>, command: &[Item]) -> Option<String> {
        let args: &[Item] = match paren {
            Some(g) => &g.items,
            None => command,
        };
        match args {
            [Item::Tok(t)] if t.kind == Kind::Str => Some(unquote(self.text(*t)).to_owned()),
            // A name that is not a plain string (a variable, an expression): present, but
            // its value is not known here.
            [_, ..] => Some(self.source(args_span(args))),
            [] => None,
        }
    }

    fn stage(&mut self, tok: Token, stage_name: &str, body: &Block, nested: bool) {
        let mut seen = HashSet::new();
        let mut kinds: Vec<&str> = Vec::new();
        let mut agent = None;
        let mut tools = None;
        for stmt in &body.stmts {
            let shape = self.shape(stmt);
            let Some(name) = shape.call_name() else {
                self.find_nested_pipelines(stmt);
                self.sink.error(
                    "ModelParser.UnknownStageSection",
                    stmt.span(),
                    format!(
                        "Unknown stage section \"{}\". Starting with version 0.5, steps in a stage must be in a \u{2018}steps\u{2019} block.",
                        self.source(stmt.span())
                    ),
                );
                continue;
            };
            let text = self.text(name).to_owned();
            let Some(&known) = STAGE_SECTIONS.iter().find(|s| **s == text) else {
                self.sink.error(
                    "ModelParser.UnknownStageSection",
                    name.span,
                    format!(
                        "Unknown stage section \"{text}\". Starting with version 0.5, steps in a stage must be in a \u{2018}steps\u{2019} block."
                    ),
                );
                continue;
            };
            self.once(&mut seen, name, &text);
            match known {
                "steps" | "stages" | "parallel" | "matrix" => kinds.push(known),
                "agent" => agent = Some(name),
                "tools" => tools = Some(name),
                _ => {}
            }
            if (nested || self.inside_parallel) && matches!(known, "parallel" | "matrix") {
                self.sink.error(
                    "ModelValidatorImpl.NoNestedWithinNestedStages",
                    name.span,
                    "\"matrix\" or \"parallel\" cannot be nested inside another \"matrix\" or \"parallel\".",
                );
            }
            self.section(stmt, &shape, known, true);
        }
        match kinds.len() {
            0 => self.sink.error(
                "ModelValidatorImpl.NothingForStage",
                tok.span,
                format!(
                    "Expected one of \"steps\", \"stages\", or \"parallel\" for stage \"{stage_name}\""
                ),
            ),
            1 => {}
            _ => self.sink.error(
                "ModelValidatorImpl.TwoOfStepsStagesParallel",
                tok.span,
                format!(
                    "Only one of \"matrix\", \"parallel\", \"stages\", or \"steps\" allowed for stage \"{stage_name}\""
                ),
            ),
        }
        if kinds.iter().any(|k| matches!(*k, "parallel" | "matrix")) {
            if let Some(a) = agent {
                self.sink.error(
                    "ModelValidatorImpl.AgentInNestedStages",
                    a.span,
                    format!(
                        "\"agent\" is not allowed in stage \"{stage_name}\" as it contains parallel or matrix stages"
                    ),
                );
            }
            if let Some(t) = tools {
                self.sink.error(
                    "ModelValidatorImpl.ToolsInNestedStages",
                    t.span,
                    format!(
                        "\"tools\" is not allowed in stage \"{stage_name}\" as it contains parallel or matrix stages"
                    ),
                );
            }
        }
    }

    /// A branch: `steps { }` (`stage` true) or a `post` condition block.
    fn steps(&mut self, tok: Token, block: &Block, stage: bool) {
        if block.stmts.is_empty() {
            self.sink.error(
                "ModelValidatorImpl.NoSteps",
                tok.span,
                "No steps specified for branch",
            );
            return;
        }
        self.step_list(block, stage);
    }

    /// The statements of a `steps` block (`top` true) or of a block step inside one.
    fn step_list(&mut self, block: &Block, top: bool) {
        let sole = block.stmts.len() == 1;
        for stmt in &block.stmts {
            match self.shape(stmt) {
                // A bare name is a variable in Groovy, not a method call.
                Shape::Call {
                    paren: None,
                    command: [],
                    block: None,
                    ..
                } => self
                    .sink
                    .error("ModelParser.ExpectedStep", stmt.span(), "Expected a step"),
                Shape::Call {
                    name,
                    paren,
                    command,
                    block,
                } => {
                    let text = self.text(name).to_owned();
                    if text == "pipeline" && block.is_some() {
                        self.sink.error(
                            "ModelParser.PipelineBlockNotAtTop",
                            name.span,
                            "pipeline block must be at the top-level, not within another block.",
                        );
                    } else if text == "script" {
                        // Scripted Pipeline: only syntax applies.
                        self.find_nested_pipelines(stmt);
                    } else if let Some(why) = blocked_step(&text, top && sole) {
                        self.find_nested_pipelines(stmt);
                        let msg = format!(
                            "Invalid step \"{text}\" used - not allowed in this context - {why}"
                        );
                        self.sink
                            .error("ModelValidatorImpl.BlockedStep", name.span, msg);
                    } else {
                        self.step_call(name, paren, command);
                        if let Some(b) = block {
                            // A block-scoped step such as `dir('x') { … }` holds steps too.
                            self.step_list(b, false);
                        } else {
                            self.find_nested_pipelines(stmt);
                        }
                    }
                }
                Shape::Member { name } => self.sink.error(
                    "ModelParser.ObjectMethodCall",
                    name.span,
                    "Method calls on objects not allowed outside \"script\" blocks.",
                ),
                Shape::Other if self.string_call(stmt) => self.find_nested_pipelines(stmt),
                Shape::Assign { .. } | Shape::Other => {
                    self.find_nested_pipelines(stmt);
                    self.sink
                        .error("ModelParser.ExpectedStep", stmt.span(), "Expected a step");
                }
            }
        }
    }

    /// One named argument of the `parallel` step: a closure, or `failFast: true|false`.
    fn parallel_branch(&mut self, key: Token, name: &str, value: &[Item]) {
        if name == "failFast" {
            let boolean =
                matches!(value, [Item::Tok(t)] if matches!(self.text(*t), "true" | "false"));
            if !boolean {
                self.sink.error(
                    "ModelParser.ExpectedBoolean",
                    key.span,
                    "Expected a boolean with failFast",
                );
            }
        } else if !matches!(value, [Item::Brace(_)]) {
            self.sink.error(
                "ModelParser.ExpectedClosureOrFailFast",
                key.span,
                "Expected closure or failFast",
            );
        }
    }

    /// The arguments of one step call, against the catalogue.
    fn step_call(&mut self, name: Token, paren: Option<&Group>, command: &[Item]) {
        let args: &[Item] = paren.map_or(command, |g| g.items.as_slice());
        let mut named: Vec<(Token, String)> = Vec::new();
        let mut unnamed = 0usize;
        let is_parallel = self.text(name) == "parallel";
        for arg in args.split(|i| matches!(i, Item::Tok(t) if t.kind == Kind::Comma)) {
            match arg {
                [] => {}
                [Item::Tok(k), Item::Tok(colon), value @ ..]
                    if matches!(k.kind, Kind::Ident | Kind::Str)
                        && colon.kind == Kind::Op
                        && self.text(*colon) == ":" =>
                {
                    let key = unquote(self.text(*k)).to_owned();
                    if is_parallel {
                        self.parallel_branch(*k, &key, value);
                    }
                    if named.iter().any(|(_, n)| *n == key) {
                        // A Groovy compilation error, whatever the step.
                        self.sink.error(
                            "jr.syntax.duplicate-named-argument",
                            k.span,
                            format!("Duplicate named parameter '{key}' found."),
                        );
                    }
                    named.push((*k, key));
                }
                _ => unnamed += 1,
            }
        }
        let text = self.text(name).to_owned();
        if !self.catalog.knows_steps() {
            return;
        }
        let Some(step) = self.catalog.step(&text) else {
            self.sink.push(
                Severity::Warning,
                "jr.catalog.unknown-step",
                name.span,
                format!(
                    "Unknown step \"{text}\": not in the step catalogue (a plugin that is not installed, a shared library variable, or a typo)"
                ),
            );
            return;
        };
        // `parallel` takes its branches as named arguments of any name.
        let Some(params) = step.parameters.as_ref().filter(|_| text != "parallel") else {
            return;
        };
        let severity = self.catalog_severity();
        if unnamed > 1 || (unnamed == 1 && !named.is_empty()) {
            self.sink.push(
                severity,
                "ModelValidatorImpl.TooManyUnnamedParameters",
                name.span,
                format!("Arguments to \"{text}\" must be explicitly named."),
            );
            return;
        }
        if unnamed == 1 {
            if params.iter().filter(|p| p.required).count() != 1 {
                self.sink.push(
                    severity,
                    "ModelValidatorImpl.NotSingleRequiredParameter",
                    name.span,
                    "Step does not take a single required parameter - use named parameters instead",
                );
            }
            return;
        }
        let mut all_known = true;
        for (key, k) in &named {
            if !params.iter().any(|p| p.name == *k) {
                all_known = false;
                let near = nearest(k, params.iter().map(|p| p.name.as_str())).unwrap_or("");
                self.sink.push(
                    severity,
                    "ModelValidatorImpl.InvalidStepParameter",
                    key.span,
                    format!("Invalid parameter \"{k}\", did you mean \"{near}\"?"),
                );
            }
        }
        // The plugin reports missing parameters only when every given one is valid.
        for p in params.iter().filter(|p| p.required && all_known) {
            if !named.iter().any(|(_, k)| *k == p.name) {
                self.sink.push(
                    severity,
                    "ModelValidatorImpl.MissingRequiredStepParameter",
                    name.span,
                    format!("Missing required parameter: \"{}\"", p.name),
                );
            }
        }
    }

    fn post(&mut self, block: &Block) {
        let mut seen = HashSet::new();
        let valid = format!("[{}]", POST_CONDITIONS.join(", "));
        for stmt in &block.stmts {
            let shape = self.shape(stmt);
            let Shape::Call {
                name,
                paren: None,
                command: [],
                block: Some(body),
            } = shape
            else {
                self.sink.error(
                    "ModelParser.InvalidBuildCondition",
                    stmt.span(),
                    format!(
                        "The \u{2018}post\u{2019} section can only contain build condition names with code blocks. Valid condition names are {valid}"
                    ),
                );
                continue;
            };
            let text = self.text(name).to_owned();
            if !POST_CONDITIONS.contains(&text.as_str()) {
                self.sink.error(
                    "ModelValidatorImpl.InvalidBuildCondition",
                    name.span,
                    format!("Invalid condition \"{text}\" - valid conditions are {valid}"),
                );
            } else if !seen.insert(text.clone()) {
                self.sink.error(
                    "ModelValidatorImpl.DuplicateBuildCondition",
                    name.span,
                    format!("Duplicate build condition name: \"{text}\""),
                );
            }
            self.steps(name, body, false);
        }
    }

    fn environment(&mut self, tok: Token, block: &Block) {
        if block.stmts.is_empty() {
            self.sink.error(
                "ModelValidatorImpl.NoEnvVars",
                tok.span,
                "No variables specified for environment",
            );
            return;
        }
        let mut seen = HashSet::new();
        for stmt in &block.stmts {
            let Shape::Assign { name } = self.shape(stmt) else {
                self.sink.error(
                    "ModelParser.InvalidEnvironmentIdentifier",
                    stmt.span(),
                    format!(
                        "\"{}\" is not a valid environment expression. Use \"key = value\" pairs with valid Java/shell keys.",
                        self.source(stmt.span())
                    ),
                );
                continue;
            };
            let text = self.text(name).to_owned();
            if !is_env_identifier(&text) {
                self.sink.error(
                    "ModelValidatorImpl.InvalidIdentifierInEnv",
                    name.span,
                    format!(
                        "\"{text}\" is not a valid identifier and cannot be used for an environment variable. Identifiers must start with a letter or underscore and can contain only letters, numbers or underscores."
                    ),
                );
            } else if !seen.insert(text.clone()) {
                self.sink.error(
                    "ModelParser.DuplicateEnvVar",
                    name.span,
                    format!("Duplicate environment variable name: \"{text}\""),
                );
            }
        }
    }

    fn input(&mut self, tok: Token, block: &Block) {
        let mut has_message = false;
        let mut seen = HashSet::new();
        for stmt in &block.stmts {
            let shape = self.shape(stmt);
            let Some(name) = shape.call_name() else {
                continue;
            };
            let text = self.text(name).to_owned();
            if text == "message" {
                has_message = true;
            }
            if !seen.insert(text.clone()) {
                self.sink.error(
                    "Parser.MultipleOfSection",
                    tok.span,
                    format!("Multiple occurrences of the {text} section"),
                );
            }
            if let ("parameters", Shape::Call { block: Some(b), .. }) = (text.as_str(), &shape) {
                self.entries(name, b, "Build parameters", "");
                let types = self.catalog.parameter_types();
                self.section_types(b, "parameter", types);
            }
            if !INPUT_FIELDS.contains(&text.as_str()) {
                self.sink.error(
                    "ModelParser.InvalidInputField",
                    name.span,
                    format!("Not a valid field for input: \"{text}\""),
                );
            }
        }
        if !has_message {
            self.sink.error(
                "ModelValidatorImpl.MissingInputMessage",
                tok.span,
                "No message specified for input",
            );
        }
    }

    /// The `axis { name '...'; values '...' }` entries of `axes` or of an `exclude`
    /// (`exclude` true: `notValues` instead of `values` is allowed, and names may repeat
    /// across excludes but not within one).
    fn axes(&mut self, block: &Block, exclude: bool) {
        let mut names = HashSet::new();
        for stmt in &block.stmts {
            let Shape::Call {
                name: axis,
                block: Some(body),
                ..
            } = self.shape(stmt)
            else {
                continue;
            };
            if self.text(axis) != "axis" {
                continue;
            }
            let mut fields: Vec<&str> = Vec::new();
            for field in &body.stmts {
                let Shape::Call {
                    name: key,
                    paren,
                    command,
                    ..
                } = self.shape(field)
                else {
                    continue;
                };
                let k = self.text(key);
                let args: &[Item] = paren.map_or(command, |g| g.items.as_slice());
                let values = match self
                    .literals(args, k != "name")
                    .map_err(|e| e.unwrap_or(key.span))
                {
                    Ok(v) => Some(v),
                    Err(at) => {
                        if matches!(k, "name" | "values" | "notValues") {
                            self.sink.error(
                                "ModelParser.ExpectedStringLiteral",
                                at,
                                "Expected string literal",
                            );
                        }
                        None
                    }
                };
                match k {
                    "name" => {
                        fields.push("name");
                        if let Some([(span, v)]) = values.as_deref() {
                            if !is_env_identifier(v) {
                                self.sink.error(
                                    "ModelValidatorImpl.InvalidIdentifierInEnv",
                                    *span,
                                    format!(
                                        "\"{v}\" is not a valid identifier and cannot be used for an environment variable. Identifiers must start with a letter or underscore and can contain only letters, numbers or underscores."
                                    ),
                                );
                            } else if !names.insert(v.clone()) {
                                self.sink.error(
                                    "ModelValidatorImpl.DuplicateAxisName",
                                    *span,
                                    format!("Duplicate axis name: \"{v}\""),
                                );
                            }
                        }
                    }
                    "values" | "notValues" => {
                        fields.push(if k == "values" { "values" } else { "notValues" });
                        let mut seen = HashSet::new();
                        for (span, v) in values.iter().flatten() {
                            if !seen.insert(v.clone()) {
                                self.sink.error(
                                    "ModelValidatorImpl.DuplicateAxisValue",
                                    *span,
                                    format!("Duplicate axis value: \"{v}\""),
                                );
                            }
                        }
                    }
                    _ => {}
                }
            }
            let has = |f: &str| fields.contains(&f);
            if !has("name") {
                self.required(axis, "name");
            }
            if exclude && has("values") && has("notValues") {
                self.sink.error(
                    "ModelParser.MatrixExcludeAxisValuesOrNotValues",
                    axis.span,
                    "Exclude axis must contain either \"values\" or \"notValues\"",
                );
            } else if !(has("values") || (exclude && has("notValues"))) {
                self.required(axis, "values");
            }
        }
    }

    fn required(&mut self, tok: Token, section: &str) {
        self.sink.error(
            "ModelValidatorImpl.RequiredSection",
            tok.span,
            format!("Missing required section \"{section}\""),
        );
    }

    /// Comma-separated literals: plain strings (no `${}`), and with `scalars` also numbers
    /// and `true`/`false`. `Err` holds where the first other argument is, `None` when there
    /// are no arguments.
    fn literals(&self, args: &[Item], scalars: bool) -> Result<Vec<(Span, String)>, Option<Span>> {
        let mut out = Vec::new();
        for arg in args.split(|i| matches!(i, Item::Tok(t) if t.kind == Kind::Comma)) {
            match arg {
                [] => {}
                [Item::Tok(t)] if t.kind == Kind::Str && !self.text(*t).contains("${") => {
                    out.push((t.span, unquote(self.text(*t)).to_owned()));
                }
                [Item::Tok(t)]
                    if scalars
                        && (t.kind == Kind::Number
                            || matches!(self.text(*t), "true" | "false")) =>
                {
                    out.push((t.span, self.text(*t).to_owned()));
                }
                [first, ..] => return Err(Some(first.span())),
            }
        }
        if out.is_empty() { Err(None) } else { Ok(out) }
    }

    /// The entries of `options`, `triggers` or `parameters`: method calls, without a block,
    /// not repeated (options and triggers), arguments either all named or all not.
    fn entries(&mut self, tok: Token, block: &Block, label: &str, kind: &str) {
        let mut seen = HashSet::new();
        for stmt in &block.stmts {
            if let Some(Item::Bracket(_)) = stmt.items.first() {
                self.sink.error(
                    "ModelParser.MapNotAllowed",
                    stmt.span(),
                    format!("{label} cannot be defined as maps"),
                );
                continue;
            }
            let Shape::Call {
                name,
                paren,
                command,
                block,
            } = self.shape(stmt)
            else {
                continue;
            };
            if block.is_some() {
                self.sink.error(
                    "ModelParser.CannotHaveBlocks",
                    stmt.span(),
                    format!("{label} definitions cannot have blocks"),
                );
                continue;
            }
            let args: &[Item] = paren.map_or(command, |g| g.items.as_slice());
            let (named, unnamed) = self.count_args(args);
            if named > 0 && unnamed > 0 {
                self.sink.error(
                    "ModelValidatorImpl.MixedNamedAndUnnamedParameters",
                    name.span,
                    "Cannot mix named and unnamed arguments",
                );
            }
            self.method_args(args);
            let text = self.text(name).to_owned();
            if !kind.is_empty() && !seen.insert(text.clone()) {
                let (code, what) = if kind == "option" {
                    ("ModelValidatorImpl.DuplicateOptionName", "option")
                } else {
                    ("ModelValidatorImpl.DuplicateTriggerName", "trigger")
                };
                self.sink
                    .error(code, tok.span, format!("Duplicate {what} name: \"{text}\""));
            }
        }
    }

    /// Named and unnamed arguments of a call.
    fn count_args(&self, args: &[Item]) -> (usize, usize) {
        let mut named = 0;
        let mut unnamed = 0;
        for arg in args.split(|i| matches!(i, Item::Tok(t) if t.kind == Kind::Comma)) {
            match arg {
                [] => {}
                [Item::Tok(k), Item::Tok(c), ..]
                    if matches!(k.kind, Kind::Ident | Kind::Str)
                        && c.kind == Kind::Op
                        && self.text(*c) == ":" =>
                {
                    named += 1;
                }
                _ => unnamed += 1,
            }
        }
        (named, unnamed)
    }

    /// Arguments of a directive's method call (`cron(...)`, `logRotator(...)`): no closures,
    /// and none of the steps the plugin blocks.
    fn method_args(&mut self, items: &[Item]) {
        for (i, item) in items.iter().enumerate() {
            match item {
                Item::Brace(b) => {
                    let at = match i.checked_sub(1).and_then(|j| items.get(j)) {
                        Some(Item::Tok(t)) if t.kind == Kind::Ident => t.span,
                        _ => b.span(),
                    };
                    self.sink.error(
                        "ModelParser.MethodCallWithClosure",
                        at,
                        "Method call arguments",
                    );
                }
                Item::Paren(g) | Item::Bracket(g) => {
                    if let (Item::Paren(_), Some(Item::Tok(t))) =
                        (item, i.checked_sub(1).and_then(|j| items.get(j)))
                    {
                        let callee = self.text(*t);
                        let why = if callee == "node" {
                            Some(
                                "The node step cannot be called as an argument to a method in Declarative Pipelines",
                            )
                        } else if t.kind == Kind::Ident {
                            blocked_step(callee, false)
                        } else {
                            None
                        };
                        if let Some(why) = why {
                            let msg = format!(
                                "Invalid step \"{callee}\" used - not allowed in this context - {why}"
                            );
                            self.sink
                                .error("ModelValidatorImpl.BlockedStep", t.span, msg);
                        }
                    }
                    self.method_args(&g.items);
                }
                Item::Tok(_) => {}
            }
        }
    }

    /// `libraries { lib('name@version') }`: nothing but `lib(...)` calls.
    fn libraries(&mut self, tok: Token, block: &Block) {
        for stmt in &block.stmts {
            let ok = matches!(
                self.shape(stmt),
                Shape::Call { name, paren: Some(_), command: [], block: None } if self.text(name) == "lib"
            );
            if !ok {
                let msg = format!(
                    "Expected a \"lib(...)\" but got {}",
                    self.source(stmt.span())
                );
                self.sink
                    .error("ModelParser.ExpectedLibrary", tok.span, msg);
            }
        }
    }

    fn matrix(&mut self, tok: Token, block: &Block) {
        let mut seen = HashSet::new();
        for stmt in &block.stmts {
            let shape = self.shape(stmt);
            let Some(name) = shape.call_name() else {
                self.sink.error(
                    "jr.declarative.expected-section",
                    stmt.span(),
                    format!(
                        "Expected a matrix section such as \"axes\" or \"stages\", found \"{}\"",
                        self.source(stmt.span())
                    ),
                );
                continue;
            };
            let text = self.text(name).to_owned();
            let Some(&known) = MATRIX_SECTIONS.iter().find(|s| **s == text) else {
                self.sink.error(
                    "Parser.UndefinedSection",
                    name.span,
                    format!("Undefined section \"{text}\""),
                );
                continue;
            };
            self.once(&mut seen, name, &text);
            match (known, &shape) {
                ("axes", Shape::Call { block: Some(b), .. }) => {
                    if b.stmts.is_empty() {
                        self.sink.error(
                            "ModelValidatorImpl.NoAxes",
                            name.span,
                            "No axis directives specified",
                        );
                    }
                    self.axes(b, false);
                }
                ("excludes", Shape::Call { block: Some(b), .. }) => {
                    if b.stmts.is_empty() {
                        self.sink.error(
                            "ModelValidatorImpl.NoExcludes",
                            name.span,
                            "No exclude directives specified",
                        );
                    }
                    for ex in &b.stmts {
                        if let Shape::Call {
                            name,
                            block: Some(body),
                            ..
                        } = self.shape(ex)
                        {
                            if self.text(name) == "exclude" {
                                if body.stmts.is_empty() {
                                    self.sink.error(
                                        "ModelValidatorImpl.NoAxes",
                                        name.span,
                                        "No axis directives specified",
                                    );
                                }
                                self.axes(body, true);
                            }
                        }
                    }
                }
                // Stages of a matrix are nested stages: no parallel or matrix inside.
                ("stages", Shape::Call { block: Some(b), .. }) => self.stages(name, b, true),
                _ => self.section(stmt, &shape, known, true),
            }
        }
        for required in ["axes", "stages"] {
            if !seen.contains(required) {
                self.sink.error(
                    "ModelValidatorImpl.RequiredSection",
                    tok.span,
                    format!("Missing required section \"{required}\""),
                );
            }
        }
    }
}

/// Why a step is not allowed in Declarative `steps` (`ModelASTStep.blockedSteps`), or `None`.
/// `parallel` is allowed only as the only step of a stage's `steps`.
fn blocked_step(name: &str, sole_top_level: bool) -> Option<&'static str> {
    match name {
        "stage" => Some("The stage step cannot be used in Declarative Pipelines"),
        "properties" => Some("The properties step cannot be used in Declarative Pipelines"),
        // The plugin's text has "a stage's step block"; MessageFormat drops the quote.
        "parallel" if !sole_top_level => Some(
            "The parallel step can only be used as the only top-level step in a stages step block",
        ),
        _ => None,
    }
}

/// `[a, b, c]`, as Java prints a list.
fn list<'i>(items: impl Iterator<Item = &'i str>) -> String {
    format!("[{}]", items.collect::<Vec<_>>().join(", "))
}

fn renamed_section(name: &str) -> Option<&'static str> {
    Some(match name {
        "jobProperties" => {
            "The \u{2018}jobProperties\u{2019} section has been renamed as of version 0.7. Use \u{2018}properties\u{2019} instead."
        }
        "notifications" => {
            "The \u{2018}notifications\u{2019} section has been removed as of version 0.6. Use \u{2018}post\u{2019} for all post-build actions."
        }
        "postBuild" => {
            "The \u{2018}postBuild\u{2019} section has been renamed as of version 0.6. Use \u{2018}post\u{2019} for all post-build actions."
        }
        "properties" => {
            "The \u{2018}properties\u{2019} section has been renamed as of version 0.8. Use \u{2018}options\u{2019} instead."
        }
        "wrappers" => {
            "The 'wrappers' section has been removed as of version 0.8. Use 'options' instead."
        }
        _ => return None,
    })
}

fn renamed_code(name: &str) -> &'static str {
    match name {
        "jobProperties" => "ModelParser.RenamedJobProperties",
        "notifications" => "ModelParser.RenamedNotifications",
        "postBuild" => "ModelParser.RenamedPostBuild",
        "properties" => "ModelParser.RenamedProperties",
        // The plugin has no message key for this one; the text is a literal in ModelParser.
        _ => "jr.declarative.removed-wrappers",
    }
}

/// `[A-Za-z_][A-Za-z0-9_]*`, the rule in `ModelValidatorImpl.InvalidIdentifierInEnv`.
fn is_env_identifier(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Strips the delimiters of a string literal token.
fn unquote(s: &str) -> &str {
    for (open, close) in [
        ("'''", "'''"),
        ("\"\"\"", "\"\"\""),
        ("$/", "/$"),
        ("'", "'"),
        ("\"", "\""),
        ("/", "/"),
    ] {
        if s.len() >= open.len() + close.len() {
            if let Some(inner) = s.strip_prefix(open).and_then(|r| r.strip_suffix(close)) {
                return inner;
            }
        }
    }
    s
}

fn args_span(args: &[Item]) -> Span {
    match (args.first(), args.last()) {
        (Some(a), Some(b)) => a.span().to(b.span()),
        _ => Span::new(0, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unquote_handles_every_delimiter() {
        assert_eq!(unquote("'a'"), "a");
        assert_eq!(unquote("\"a\""), "a");
        assert_eq!(unquote("'''a'''"), "a");
        assert_eq!(unquote("\"\"\"a\"\"\""), "a");
        assert_eq!(unquote("/a/"), "a");
        assert_eq!(unquote("$/a/$"), "a");
        assert_eq!(unquote("''"), "");
        assert_eq!(unquote("'"), "'");
    }

    #[test]
    fn env_identifiers() {
        assert!(is_env_identifier("_A1"));
        assert!(!is_env_identifier("1A"));
        assert!(!is_env_identifier("A-B"));
        assert!(!is_env_identifier(""));
        assert!(!is_env_identifier("č"));
    }

    #[test]
    fn renamed_sections_have_codes() {
        for n in [
            "jobProperties",
            "notifications",
            "postBuild",
            "properties",
            "wrappers",
        ] {
            assert!(renamed_section(n).is_some());
            assert!(renamed_code(n).contains('.'));
        }
        assert!(renamed_section("stages").is_none());
    }
}

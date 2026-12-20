//! Declarative Pipeline structure checks.
//!
//! Every rule here mirrors one in the `pipeline-model-definition` plugin (checked against
//! version 2.2293.v6e7193cec599: its `Messages.properties`, `ast-schema.json`, and the string
//! constants of the compiled `ModelParser` and `ModelValidatorImpl`). The diagnostic code is
//! the plugin's message key and the message is that key's text. Where the plugin's exact
//! argument for a placeholder could not be read from the compiled classes, the docs say so
//! (`docs/components/jenkinsfile.md`).
//!
//! Rules that depend on what is installed on a controller (step names, agent types, `when`
//! conditions from plugins, option names) are not here: they need the step catalogue.

use std::collections::HashSet;

use crate::diag::{Sink, Span};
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

/// Agent types built into the plugin (`agent.impl`: `any`, `none`, and `label`/`node` on one
/// class). Plugins add more, such as `docker`.
const CORE_AGENT_TYPES: &str = "[any, label, node, none]";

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
pub(crate) fn check(src: &str, file: &Block, sink: &mut Sink) -> Outcome {
    let mut v = Validator { src, sink };
    let mut declarative = false;
    for stmt in &file.stmts {
        let shape = v.shape(stmt);
        let name = shape.call_name().filter(|n| v.text(*n) == "pipeline");
        if let Some(name) = name {
            declarative = true;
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
        } else {
            v.find_nested_pipelines(stmt);
        }
    }
    Outcome { declarative }
}

struct Validator<'a, 's> {
    src: &'a str,
    sink: &'s mut Sink,
}

impl Validator<'_, '_> {
    fn text(&self, t: Token) -> &str {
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
            self.section(stmt, &shape, &text);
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

    /// Checks one section shared by `pipeline`, `stage` and `matrix`.
    fn section(&mut self, stmt: &Stmt, shape: &Shape<'_>, name: &str) {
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
            "parallel" => self.stages(*tok, block, true),
            "steps" => self.steps(*tok, block),
            "post" => self.post(block),
            "environment" => self.environment(*tok, block),
            "when" => {
                if block.stmts.is_empty() {
                    self.sink.error(
                        "ModelValidatorImpl.EmptyWhen",
                        tok.span,
                        "Empty when closure, remove the property or add some content.",
                    );
                }
            }
            "tools" => {
                if block.stmts.is_empty() {
                    self.sink
                        .error("ModelValidatorImpl.NoTools", tok.span, "No tools specified");
                }
            }
            "options" | "triggers" | "parameters" | "libraries" => {
                if block.stmts.is_empty() {
                    self.sink.error(
                        "ModelValidatorImpl.EmptySection",
                        tok.span,
                        format!("{name} can not be empty"),
                    );
                }
            }
            "input" => self.input(*tok, block),
            "matrix" => self.matrix(*tok, block),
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
            let types = b.stmts.len();
            if types == 0 {
                self.sink.error(
                    "ModelValidatorImpl.NoAgentType",
                    tok.span,
                    format!("No agent type specified. Must be one of {CORE_AGENT_TYPES}"),
                );
            } else if types > 1 {
                self.sink.error(
                    "ModelParser.OneAgentMax",
                    tok.span,
                    "Only one agent type is allowed per agent section",
                );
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
            if nested && matches!(known, "parallel" | "matrix") {
                self.sink.error(
                    "ModelValidatorImpl.NoNestedWithinNestedStages",
                    name.span,
                    "\"matrix\" or \"parallel\" cannot be nested inside another \"matrix\" or \"parallel\".",
                );
            }
            self.section(stmt, &shape, known);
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

    /// A branch: `steps { }` or a `post` condition block.
    fn steps(&mut self, tok: Token, block: &Block) {
        if block.stmts.is_empty() {
            self.sink.error(
                "ModelValidatorImpl.NoSteps",
                tok.span,
                "No steps specified for branch",
            );
            return;
        }
        self.step_list(block);
    }

    fn step_list(&mut self, block: &Block) {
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
                Shape::Call { name, block, .. } => {
                    let text = self.text(name);
                    if text == "pipeline" && block.is_some() {
                        self.sink.error(
                            "ModelParser.PipelineBlockNotAtTop",
                            name.span,
                            "pipeline block must be at the top-level, not within another block.",
                        );
                    } else if text == "script" {
                        // Scripted Pipeline: only syntax applies.
                        self.find_nested_pipelines(stmt);
                    } else if let Some(b) = block {
                        // A block-scoped step such as `dir('x') { … }` holds steps too.
                        self.step_list(b);
                    } else {
                        self.find_nested_pipelines(stmt);
                    }
                }
                Shape::Member { name } => self.sink.error(
                    "ModelParser.ObjectMethodCall",
                    name.span,
                    "Method calls on objects not allowed outside \"script\" blocks.",
                ),
                Shape::Assign { .. } | Shape::Other => {
                    self.find_nested_pipelines(stmt);
                    self.sink
                        .error("ModelParser.ExpectedStep", stmt.span(), "Expected a step");
                }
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
            self.steps(name, body);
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
        for stmt in &block.stmts {
            let Some(name) = self.shape(stmt).call_name() else {
                continue;
            };
            let text = self.text(name).to_owned();
            if text == "message" {
                has_message = true;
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
                }
                ("excludes", Shape::Call { block: Some(b), .. }) => {
                    if b.stmts.is_empty() {
                        self.sink.error(
                            "ModelValidatorImpl.NoExcludes",
                            name.span,
                            "No exclude directives specified",
                        );
                    }
                }
                // Stages of a matrix are nested stages: no parallel or matrix inside.
                ("stages", Shape::Call { block: Some(b), .. }) => self.stages(name, b, true),
                _ => self.section(stmt, &shape, known),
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

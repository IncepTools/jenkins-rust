//! Property tests: any input is handled without panicking and with in-range positions;
//! generated valid Declarative Pipelines produce no diagnostics; breaking their brackets
//! always produces an error.

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use jr_jenkinsfile::{Limits, PipelineKind, check, check_str};
use proptest::prelude::*;

const STEPS: &[&str] = &[
    "sh 'make'",
    "echo \"value ${env.X}\"",
    "sh(script: 'ls', returnStdout: true)",
    "junit '**/*.xml'",
    "deleteDir()",
    "script { def x = [a: 1]; if (x) { echo 'y' } }",
    "dir('sub') { sh 'true' }",
    "sh '''\n multi\n line\n'''",
];

const CONDITIONS: &[&str] = &[
    "always", "changed", "fixed", "success", "failure", "unstable", "cleanup",
];

/// A stage tree: leaves hold steps; inner nodes hold sequential stages or parallel stages.
#[derive(Debug, Clone)]
enum Node {
    Steps(Vec<usize>),
    Stages(Vec<Node>),
    Parallel(Vec<Node>),
}

fn node() -> impl Strategy<Value = Node> {
    let leaf = prop::collection::vec(0..STEPS.len(), 1..4).prop_map(Node::Steps);
    leaf.prop_recursive(3, 12, 3, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 1..3).prop_map(Node::Stages),
            // Parallel children must not themselves hold parallel stages.
            prop::collection::vec(
                prop::collection::vec(0..STEPS.len(), 1..3).prop_map(Node::Steps),
                1..3
            )
            .prop_map(Node::Parallel),
        ]
    })
}

#[derive(Debug, Clone)]
struct Style {
    allman: bool,
    comments: bool,
    indent: usize,
}

fn style() -> impl Strategy<Value = Style> {
    (any::<bool>(), any::<bool>(), 1..5usize).prop_map(|(allman, comments, indent)| Style {
        allman,
        comments,
        indent,
    })
}

struct Writer<'a> {
    out: String,
    style: &'a Style,
    depth: usize,
    next_stage: usize,
}

impl Writer<'_> {
    fn line(&mut self, text: &str) {
        self.out
            .push_str(&" ".repeat(self.depth * self.style.indent));
        self.out.push_str(text);
        self.out.push('\n');
    }

    fn open(&mut self, head: &str) {
        if self.style.allman {
            self.line(head);
            self.line("{");
        } else {
            self.line(&format!("{head} {{"));
        }
        self.depth += 1;
        if self.style.comments {
            self.line("// comment { not a brace");
        }
    }

    fn close(&mut self) {
        self.depth -= 1;
        self.line("}");
    }

    fn stage_list(&mut self, kind: &str, children: &[Node]) {
        self.open(kind);
        for child in children {
            let name = self.next_stage;
            self.next_stage += 1;
            self.open(&format!("stage('Stage {name}')"));
            self.node(child);
            self.close();
        }
        self.close();
    }

    fn node(&mut self, node: &Node) {
        match node {
            Node::Steps(steps) => {
                self.open("steps");
                for &s in steps {
                    self.line(STEPS[s]);
                }
                self.close();
            }
            Node::Stages(children) => self.stage_list("stages", children),
            Node::Parallel(children) => self.stage_list("parallel", children),
        }
    }
}

fn pipeline() -> impl Strategy<Value = String> {
    (
        prop::collection::vec(node(), 1..4),
        prop::collection::btree_set(0..CONDITIONS.len(), 0..4),
        prop::collection::btree_set("[A-Z_][A-Z0-9_]{0,6}", 0..4),
        style(),
    )
        .prop_map(|(stages, conds, env, style)| {
            let mut w = Writer {
                out: String::new(),
                style: &style,
                depth: 0,
                next_stage: 0,
            };
            w.open("pipeline");
            w.line("agent any");
            if !env.is_empty() {
                w.open("environment");
                for name in &env {
                    w.line(&format!("{name} = 'v'"));
                }
                w.close();
            }
            w.stage_list("stages", &stages);
            if !conds.is_empty() {
                w.open("post");
                for &c in &conds {
                    w.open(CONDITIONS[c]);
                    w.line("echo 'post'");
                    w.close();
                }
                w.close();
            }
            w.close();
            w.out
        })
}

proptest! {
    #[test]
    fn any_text_is_handled(src in "\\PC{0,400}") {
        let report = check_str(&src, &Limits::default());
        let lines = src.split('\n').count();
        let mut last = None;
        for d in &report.diagnostics {
            prop_assert!(d.start.line >= 1 && d.start.line <= lines);
            prop_assert!(d.start.column >= 1);
            prop_assert!(d.start <= d.end);
            prop_assert!(last.is_none_or(|l| l <= d.start), "not sorted");
            last = Some(d.start);
        }
    }

    #[test]
    fn any_bytes_are_handled(bytes in prop::collection::vec(any::<u8>(), 0..400)) {
        let report = check(&bytes, &Limits::default());
        if std::str::from_utf8(&bytes).is_err()
            && std::str::from_utf8(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes)).is_err()
        {
            prop_assert_eq!(report.kind, PipelineKind::Unknown);
            prop_assert_eq!(report.diagnostics[0].code, "jr.input.not-utf8");
        }
    }

    /// Token soup made of Groovy's own pieces finds more parser paths than random text.
    #[test]
    fn groovy_fragments_are_handled(parts in prop::collection::vec(
        prop::sample::select(vec![
            "pipeline", "stages", "stage", "steps", "agent", "post", "{", "}", "(", ")", "[",
            "]", "'s'", "\"${", "\"", "/", "$/", "/$", "=", ".", "\n", " ", ";", ",", "x",
            "always", "environment", "matrix", "parallel", "//", "/*", "*/", "'''", "\\",
        ]),
        0..80,
    )) {
        let src: String = parts.concat();
        let _ = check_str(&src, &Limits { max_depth: 16, ..Limits::default() });
    }

    #[test]
    fn generated_valid_pipelines_are_clean(src in pipeline()) {
        let report = check_str(&src, &Limits::default());
        prop_assert_eq!(report.kind, PipelineKind::Declarative);
        prop_assert!(report.diagnostics.is_empty(), "{:?}\n{}", report.diagnostics, src);
    }

    #[test]
    fn removing_a_brace_is_an_error(src in pipeline(), pick in any::<prop::sample::Index>()) {
        let braces: Vec<usize> = src
            .char_indices()
            .filter(|&(i, c)| (c == '{' || c == '}') && !in_comment_or_string(&src, i))
            .map(|(i, _)| i)
            .collect();
        let at = braces[pick.index(braces.len())];
        let mut broken = src.clone();
        broken.remove(at);
        let report = check_str(&broken, &Limits::default());
        prop_assert!(report.has_errors(), "no error after removing byte {}:\n{}", at, broken);
    }

    #[test]
    fn truncation_never_panics(src in pipeline(), cut in any::<prop::sample::Index>()) {
        let mut at = cut.index(src.len());
        while !src.is_char_boundary(at) {
            at -= 1;
        }
        let report = check_str(&src[..at], &Limits::default());
        // Between the pipeline's `{` and its `}`, a brace is always left open.
        let open = src.find('{').unwrap_or(0);
        let close = src.rfind('}').unwrap_or(0);
        if at > open && at <= close {
            prop_assert!(report.has_errors(), "no error when cut at {}", at);
        }
    }
}

/// Whether byte `i` is inside a `//` comment or a quoted string on its line (the generator
/// puts braces in both, and removing those is not a syntax error).
fn in_comment_or_string(src: &str, i: usize) -> bool {
    let line_start = src[..i].rfind('\n').map_or(0, |p| p + 1);
    let before = &src[line_start..i];
    before.contains("//")
        || before.matches('\'').count() % 2 == 1
        || before.matches('"').count() % 2 == 1
}

#[test]
fn oversized_input_is_refused_without_parsing() {
    let limits = Limits {
        max_bytes: 10,
        ..Limits::default()
    };
    let report = check(b"pipeline { agent any }", &limits);
    assert_eq!(report.kind, PipelineKind::Unknown);
    assert_eq!(report.diagnostics[0].code, "jr.limits.size");
    assert_eq!(
        check_str("pipeline { agent any }", &limits).kind,
        PipelineKind::Unknown
    );
}

#[test]
fn deep_nesting_is_bounded_not_a_stack_overflow() {
    let src = format!("{}{}", "a { ".repeat(200_000), "}".repeat(200_000));
    let report = check_str(&src, &Limits::default());
    assert_eq!(report.kind, PipelineKind::Unknown);
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(report.diagnostics[0].code, "jr.limits.depth");
}

#[test]
fn diagnostics_are_capped() {
    let src = "}\n".repeat(50);
    let limits = Limits {
        max_diagnostics: 10,
        ..Limits::default()
    };
    let report = check_str(&src, &limits);
    assert_eq!(report.diagnostics.len(), 10);
    assert_eq!(report.omitted, 40);
    assert!(report.has_errors());
    let text = jr_jenkinsfile::render_text("f", &report);
    assert!(
        text.ends_with("f: 40 more diagnostics not shown\n"),
        "{text}"
    );
}

#[test]
fn bom_is_ignored_and_json_is_versioned() {
    let report = check(
        b"\xEF\xBB\xBFpipeline {\n agent any\n stages { stage('a') { steps { echo 'x' } } }\n}\n",
        &Limits::default(),
    );
    assert_eq!(report.kind, PipelineKind::Declarative);
    assert_eq!(report.diagnostics, vec![]);
    let json = jr_jenkinsfile::render_json(&[jr_jenkinsfile::FileReport {
        path: "Jenkinsfile",
        report: &check_str("x = '", &Limits::default()),
    }]);
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["version"], 1);
    assert_eq!(v["files"][0]["path"], "Jenkinsfile");
    assert_eq!(v["files"][0]["kind"], "scripted");
    let d = &v["files"][0]["diagnostics"][0];
    assert_eq!(d["code"], "jr.syntax.unterminated-string");
    assert_eq!(d["severity"], "error");
    assert_eq!(d["start"]["line"], 1);
    assert_eq!(d["start"]["column"], 5);
}

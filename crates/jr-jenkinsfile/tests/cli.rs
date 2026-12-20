//! The `jr-jenkinsfile check` command: output formats and exit status.

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

fn corpus(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/corpus")
        .join(path)
}

fn run(args: &[&str], stdin: Option<&[u8]>) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_jr-jenkinsfile"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    input.write_all(stdin.unwrap_or_default()).unwrap();
    drop(input);
    child.wait_with_output().unwrap()
}

#[test]
fn valid_file_exits_zero_with_no_output() {
    let valid = corpus("valid/minimal.Jenkinsfile");
    let out = run(&["check", valid.to_str().unwrap()], None);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(out.stdout, b"");
}

#[test]
fn errors_exit_one_with_file_line_column() {
    let invalid = corpus("invalid/missing-required-sections.Jenkinsfile");
    let out = run(&["check", invalid.to_str().unwrap()], None);
    assert_eq!(out.status.code(), Some(1));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains(
            "missing-required-sections.Jenkinsfile:1:10: error[ModelValidatorImpl.RequiredSection]"
        ),
        "{text}"
    );
}

#[test]
fn json_lists_every_file() {
    let valid = corpus("valid/minimal.Jenkinsfile");
    let invalid = corpus("invalid/agent.Jenkinsfile");
    let out = run(
        &[
            "check",
            "--format",
            "json",
            valid.to_str().unwrap(),
            invalid.to_str().unwrap(),
        ],
        None,
    );
    assert_eq!(out.status.code(), Some(1));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["files"].as_array().unwrap().len(), 2);
    assert_eq!(v["files"][0]["kind"], "declarative");
    assert_eq!(
        v["files"][1]["diagnostics"][0]["code"],
        "ModelParser.InvalidAgent"
    );
}

#[test]
fn stdin_is_read_with_a_dash() {
    let out = run(&["check", "-"], Some(b"node {\n  echo 'x'\n"));
    assert_eq!(out.status.code(), Some(1));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.starts_with("-:1:6: error[jr.syntax.unclosed]"),
        "{text}"
    );
}

#[test]
fn oversized_input_is_reported_not_loaded() {
    let out = run(&["check", "--max-bytes", "4", "-"], Some(b"node { }"));
    assert_eq!(out.status.code(), Some(1));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("jr.limits.size"), "{text}");
    assert!(text.contains("larger than the limit of 4 bytes"), "{text}");
}

#[test]
fn unreadable_file_exits_two_and_still_checks_the_rest() {
    let valid = corpus("valid/minimal.Jenkinsfile");
    let out = run(
        &[
            "check",
            "does-not-exist.Jenkinsfile",
            valid.to_str().unwrap(),
        ],
        None,
    );
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(err.contains("reading does-not-exist.Jenkinsfile"), "{err}");
}

/// Checks the parts of SARIF 2.1.0 that GitHub code scanning requires, and that every
/// result's rule and location are consistent.
fn assert_sarif_structure(v: &serde_json::Value) {
    assert_eq!(v["version"], "2.1.0");
    assert_eq!(
        v["$schema"],
        "https://json.schemastore.org/sarif-2.1.0.json"
    );
    let runs = v["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    let run = &runs[0];
    let driver = &run["tool"]["driver"];
    assert_eq!(driver["name"], "jr-jenkinsfile");
    assert!(driver["version"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(
        driver["informationUri"]
            .as_str()
            .unwrap()
            .starts_with("https://")
    );
    assert_eq!(run["columnKind"], "unicodeCodePoints");
    let rules = driver["rules"].as_array().unwrap();
    let mut ids: Vec<&str> = rules.iter().map(|r| r["id"].as_str().unwrap()).collect();
    for r in rules {
        assert!(r["shortDescription"]["text"].as_str().is_some());
        assert!(matches!(
            r["defaultConfiguration"]["level"].as_str().unwrap(),
            "error" | "warning"
        ));
    }
    let count = ids.len();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), count, "rule ids are unique");
    for result in run["results"].as_array().unwrap() {
        let id = result["ruleId"].as_str().unwrap();
        let index = usize::try_from(result["ruleIndex"].as_u64().unwrap()).unwrap();
        assert_eq!(rules[index]["id"], id, "ruleIndex points at ruleId");
        assert!(matches!(
            result["level"].as_str().unwrap(),
            "error" | "warning" | "note" | "none"
        ));
        assert_ne!(result["message"]["text"].as_str().unwrap(), "");
        let locations = result["locations"].as_array().unwrap();
        assert_eq!(locations.len(), 1);
        let physical = &locations[0]["physicalLocation"];
        let uri = physical["artifactLocation"]["uri"].as_str().unwrap();
        assert!(!uri.is_empty() && !uri.contains('\\') && !uri.contains(' '));
        let region = &physical["region"];
        let n = |k: &str| region[k].as_u64().unwrap();
        assert!(n("startLine") >= 1 && n("startColumn") >= 1);
        assert!(n("endLine") >= n("startLine"));
        if n("endLine") == n("startLine") {
            assert!(n("endColumn") >= n("startColumn"));
        }
    }
}

#[test]
fn sarif_has_rules_results_and_regions() {
    let valid = corpus("valid/minimal.Jenkinsfile");
    let invalid = corpus("invalid/step-arguments.Jenkinsfile");
    let out = run(
        &[
            "check",
            "--format",
            "sarif",
            valid.to_str().unwrap(),
            invalid.to_str().unwrap(),
        ],
        None,
    );
    assert_eq!(out.status.code(), Some(1));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_sarif_structure(&v);
    let results = v["runs"][0]["results"].as_array().unwrap();
    // Same diagnostics as the text report, in the same order.
    let text = run(&["check", invalid.to_str().unwrap()], None);
    let lines = String::from_utf8(text.stdout).unwrap();
    assert_eq!(results.len(), lines.lines().count());
    let first = &results[0];
    assert_eq!(
        first["ruleId"],
        "ModelValidatorImpl.TooManyUnnamedParameters"
    );
    assert_eq!(first["level"], "warning");
    let region = &first["locations"][0]["physicalLocation"]["region"];
    assert_eq!(region["startLine"], 7);
    assert_eq!(region["startColumn"], 17);
    assert_eq!(region["endLine"], 7);
    assert_eq!(region["endColumn"], 19);
    assert!(
        first["locations"][0]["physicalLocation"]["artifactLocation"]["uri"]
            .as_str()
            .unwrap()
            .ends_with("invalid/step-arguments.Jenkinsfile")
    );
    assert!(results.iter().any(|r| r["level"] == "error"));
}

#[test]
fn sarif_for_clean_files_has_no_results() {
    let valid = corpus("valid/minimal.Jenkinsfile");
    let out = run(
        &["check", "--format", "sarif", valid.to_str().unwrap()],
        None,
    );
    assert_eq!(out.status.code(), Some(0));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_sarif_structure(&v);
    assert_eq!(v["runs"][0]["results"], serde_json::json!([]));
    assert_eq!(
        v["runs"][0]["tool"]["driver"]["rules"],
        serde_json::json!([])
    );
}

#[test]
fn sarif_reports_omitted_diagnostics_as_a_notification() {
    let many = "pipeline {\n  agent any\n".to_owned() + &"  foo\n".repeat(600) + "}\n";
    let out = run(&["check", "--format", "sarif", "-"], Some(many.as_bytes()));
    assert_eq!(out.status.code(), Some(1));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_sarif_structure(&v);
    let notes = v["runs"][0]["invocations"][0]["toolExecutionNotifications"]
        .as_array()
        .unwrap();
    assert_eq!(notes.len(), 1);
    assert!(
        notes[0]["message"]["text"]
            .as_str()
            .unwrap()
            .contains("more diagnostics not shown")
    );
}

#[test]
fn a_complete_catalogue_turns_catalogue_warnings_into_errors() {
    let file = corpus("catalog/unknown-names.Jenkinsfile");
    let builtin = run(&["check", file.to_str().unwrap()], None);
    assert_eq!(builtin.status.code(), Some(0), "warnings only");
    let export = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("catalog/builtin.json");
    let complete = run(
        &[
            "check",
            "--catalog",
            export.to_str().unwrap(),
            file.to_str().unwrap(),
        ],
        None,
    );
    assert_eq!(complete.status.code(), Some(1));
    let text = String::from_utf8(complete.stdout).unwrap();
    assert!(
        text.contains("error[ModelValidatorImpl.UnknownWhenConditional]"),
        "{text}"
    );
    // The controller accepts an unknown step, so it stays a warning.
    assert!(text.contains("warning[jr.catalog.unknown-step]"), "{text}");
}

#[test]
fn catalogues_merge_and_builtin_can_be_named() {
    let file = corpus("catalog/unknown-names.Jenkinsfile");
    let dir = std::env::temp_dir().join(format!("jr-jenkinsfile-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let extra = dir.join("library.json");
    std::fs::write(
        &extra,
        r#"{"version": 1, "steps": [{"name": "noSuchStep"}], "whenConditions": ["noSuchCondition"]}"#,
    )
    .unwrap();
    let out = run(
        &[
            "check",
            "--catalog",
            "builtin",
            "--catalog",
            extra.to_str().unwrap(),
            file.to_str().unwrap(),
        ],
        None,
    );
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(!text.contains("noSuchStep"), "{text}");
    assert!(!text.contains("noSuchCondition"), "{text}");
    assert!(text.contains("noSuchOption"), "{text}");

    let bad = dir.join("bad.json");
    std::fs::write(&bad, r#"{"version": 9}"#).unwrap();
    let out = run(
        &[
            "check",
            "--catalog",
            bad.to_str().unwrap(),
            file.to_str().unwrap(),
        ],
        None,
    );
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(err.contains("unsupported catalogue version 9"), "{err}");
    std::fs::remove_dir_all(&dir).unwrap();
}

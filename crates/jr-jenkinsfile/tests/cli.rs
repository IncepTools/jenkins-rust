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

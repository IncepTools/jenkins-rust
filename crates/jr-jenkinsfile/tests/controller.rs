//! Replays the controller's verdicts offline.
//!
//! `tests/corpus/controller-verdicts.json` records what the stock Declarative validator
//! (`/pipeline-model-converter/validate`) answered for every corpus file. It is written by
//! `tests/jenkinsfile/compare.py --record` against the reference controller (compose profile
//! `jenkinsfile`), whose catalogue export is `catalog/builtin.json`. Here each file is checked
//! with that catalogue as a **complete** one, as `compare.py` does, and the verdicts must agree
//! except for the disagreements listed below, each with its reason. A disagreement that is
//! fixed must be removed from the list; a new one fails the test.

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::path::Path;

use jr_jenkinsfile::{BUILTIN_JSON, Catalog, Limits, check_with};
use serde_json::Value;

/// Files where jr-jenkinsfile and the controller disagree on valid versus invalid, and why.
/// Empty: every Declarative corpus file agrees (docs/components/jenkinsfile.md).
const KNOWN_DISAGREEMENTS: &[(&str, &str)] = &[];

fn record() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/controller-verdicts.json");
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn record_and_catalogue_come_from_the_same_controller() {
    let record = record();
    let catalog: Value = serde_json::from_str(BUILTIN_JSON).unwrap();
    assert_eq!(
        record["controller"]["jenkins"], catalog["source"]["jenkins"],
        "re-export catalog/builtin.json and re-record the verdicts together"
    );
    assert_eq!(
        record["controller"]["pipeline-model-definition"],
        catalog["source"]["plugins"]["pipeline-model-definition"]
    );
}

#[test]
fn verdicts_agree_with_the_controller() {
    let catalog = Catalog::from_json(BUILTIN_JSON).unwrap();
    assert!(catalog.is_complete());
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let record = record();
    let cases = record["cases"].as_object().unwrap();
    assert!(cases.len() >= 30, "the record covers the corpus");

    let mut disagreements = Vec::new();
    let mut compared = 0;
    for (path, case) in cases {
        if case["not_declarative"].as_bool().unwrap() || case["controller_error"].as_bool().unwrap()
        {
            continue;
        }
        compared += 1;
        let report = check_with(
            &fs::read(root.join(path)).unwrap(),
            &Limits::default(),
            &catalog,
        );
        let controller_valid = case["valid"].as_bool().unwrap();
        if controller_valid == report.has_errors() {
            disagreements.push(path.clone());
        }
    }
    assert!(compared >= 30);
    let mut known: Vec<String> = KNOWN_DISAGREEMENTS
        .iter()
        .map(|(p, _)| (*p).to_owned())
        .collect();
    known.sort();
    disagreements.sort();
    assert_eq!(
        disagreements, known,
        "verdicts that differ from the controller's"
    );
}

#[test]
fn every_corpus_file_is_in_the_record() {
    let record = record();
    let cases = record["cases"].as_object().unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    for dir in ["valid", "invalid", "catalog"] {
        for entry in fs::read_dir(root.join(dir)).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "Jenkinsfile") {
                let key = format!("{dir}/{}", path.file_name().unwrap().to_string_lossy());
                assert!(
                    cases.contains_key(&key),
                    "{key} has no controller verdict: run make jenkinsfile-validate"
                );
            }
        }
    }
}

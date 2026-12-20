//! Corpus of example Jenkinsfiles with their expected diagnostics.
//!
//! `tests/corpus/valid/*.Jenkinsfile` must produce no diagnostics. Every
//! `tests/corpus/invalid/*.Jenkinsfile` must produce at least one. For each file,
//! `<name>.expected` holds the exact report: a `kind:` line, then the text output.
//! `tests/corpus/catalog/*.Jenkinsfile` hold problems only a step catalogue can find: with the
//! built-in catalogue, which is not complete, each must produce warnings and no error.
//!
//! Files are checked against the built-in catalogue plus `tests/corpus/catalog-extra.json`
//! (a plugin agent type the built-in export does not have), which also exercises merging.
//!
//! After an intended change, regenerate with `JR_BLESS=1 cargo test -p jr-jenkinsfile --test
//! corpus` and review the diff. Cases are added, never removed (docs/12 §12.6).

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::path::{Path, PathBuf};

use std::sync::OnceLock;

use jr_jenkinsfile::{Catalog, Limits, PipelineKind, check_with, render_text};

fn catalog() -> &'static Catalog {
    static CATALOG: OnceLock<Catalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let mut c = Catalog::builtin().clone();
        let extra = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/catalog-extra.json");
        c.merge(Catalog::from_json(&fs::read_to_string(extra).unwrap()).unwrap());
        c
    })
}

fn cases(dir: &str) -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/corpus")
        .join(dir);
    let mut files: Vec<PathBuf> = fs::read_dir(&root)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "Jenkinsfile"))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no cases in {}", root.display());
    files
}

fn render(dir: &str, path: &Path) -> (String, jr_jenkinsfile::Report) {
    let report = check_with(&fs::read(path).unwrap(), &Limits::default(), catalog());
    let name = format!("{dir}/{}", path.file_name().unwrap().to_string_lossy());
    let kind = match report.kind {
        PipelineKind::Declarative => "declarative",
        PipelineKind::Scripted => "scripted",
        PipelineKind::Unknown => "unknown",
    };
    (
        format!("kind: {kind}\n{}", render_text(&name, &report)),
        report,
    )
}

fn compare(dir: &str) -> Vec<(PathBuf, jr_jenkinsfile::Report)> {
    let bless = std::env::var_os("JR_BLESS").is_some();
    let mut mismatches = Vec::new();
    let mut out = Vec::new();
    for path in cases(dir) {
        let (actual, report) = render(dir, &path);
        let expected_path = path.with_extension("expected");
        if bless {
            fs::write(&expected_path, &actual).unwrap();
        } else {
            let expected = fs::read_to_string(&expected_path).unwrap_or_default();
            if expected != actual {
                mismatches.push(format!(
                    "{}\n--- expected\n{expected}--- actual\n{actual}",
                    path.display()
                ));
            }
        }
        out.push((path, report));
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
    out
}

#[test]
fn valid_jenkinsfiles_have_no_diagnostics() {
    for (path, report) in compare("valid") {
        assert_eq!(report.diagnostics, vec![], "{}", path.display());
        assert_ne!(report.kind, PipelineKind::Unknown, "{}", path.display());
    }
}

#[test]
fn invalid_jenkinsfiles_match_expected_diagnostics() {
    for (path, report) in compare("invalid") {
        assert!(report.has_errors(), "{} has no errors", path.display());
    }
}

#[test]
fn catalogue_findings_are_warnings_with_the_builtin_catalogue() {
    for (path, report) in compare("catalog") {
        assert!(!report.diagnostics.is_empty(), "{}", path.display());
        assert!(!report.has_errors(), "{} has errors", path.display());
    }
}

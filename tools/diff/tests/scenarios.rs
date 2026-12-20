//! Every scenario file in `tests/equivalence/` parses, is named for its component, and names
//! a golden-corpus case for that component.

use std::path::Path;

use jr_diff::{Corpus, Scenario};

#[test]
fn every_scenario_file_is_valid() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let corpus = Corpus::load(&root.join("tests/golden/corpus.toml")).unwrap();
    let mut seen = 0;
    for entry in std::fs::read_dir(root.join("tests/equivalence")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "toml") {
            let s = Scenario::load(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            corpus
                .check(&s)
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            seen += 1;
        }
    }
    assert!(seen > 0, "no scenario files found");
}

//! The golden corpus (`tests/golden/corpus.toml`), read only to check that a scenario points
//! at a real case for its component.

use std::path::Path;

use serde::Deserialize;

use crate::scenario::{MAX_FILE_BYTES, Scenario};

/// Why the corpus could not be used, or a scenario does not match it.
#[derive(Debug, thiserror::Error)]
pub enum CorpusError {
    /// The corpus file could not be read or is too large.
    #[error("reading corpus {path}: {message}")]
    Read {
        /// File path.
        path: String,
        /// Cause.
        message: String,
    },
    /// The corpus TOML did not parse.
    #[error("parsing corpus: {0}")]
    Parse(String),
    /// The scenario names a case that is not in the corpus.
    #[error("case {0:?} is not in the golden corpus")]
    UnknownCase(String),
    /// The case exists but does not list the scenario's component.
    #[error("case {case:?} does not list component {component:?}")]
    WrongComponent {
        /// Case id.
        case: String,
        /// Scenario component.
        component: String,
    },
}

/// One golden-corpus case (only the fields `jr-diff` needs).
#[derive(Debug, Clone, Deserialize)]
pub struct CorpusCase {
    /// Case id, for example `log-unicode-ansi`.
    pub id: String,
    /// Components the case applies to.
    pub component: Vec<String>,
}

/// The parsed golden corpus.
#[derive(Debug, Clone, Deserialize)]
pub struct Corpus {
    /// All cases.
    #[serde(rename = "case")]
    pub cases: Vec<CorpusCase>,
}

impl Corpus {
    /// Parses corpus TOML.
    pub fn parse(text: &str) -> Result<Self, CorpusError> {
        toml::from_str(text).map_err(|e| CorpusError::Parse(e.to_string()))
    }

    /// Reads and parses a corpus file.
    pub fn load(path: &Path) -> Result<Self, CorpusError> {
        let read_err = |message: String| CorpusError::Read {
            path: path.display().to_string(),
            message,
        };
        let len = std::fs::metadata(path)
            .map_err(|e| read_err(e.to_string()))?
            .len();
        if len > MAX_FILE_BYTES {
            return Err(read_err(format!("larger than {MAX_FILE_BYTES} bytes")));
        }
        let text = std::fs::read_to_string(path).map_err(|e| read_err(e.to_string()))?;
        Self::parse(&text)
    }

    /// Checks that the scenario's case exists and lists the scenario's component.
    pub fn check(&self, scenario: &Scenario) -> Result<(), CorpusError> {
        let case = self
            .cases
            .iter()
            .find(|c| c.id == scenario.case)
            .ok_or_else(|| CorpusError::UnknownCase(scenario.case.clone()))?;
        if case.component.iter().any(|c| c == &scenario.component) {
            Ok(())
        } else {
            Err(CorpusError::WrongComponent {
                case: case.id.clone(),
                component: scenario.component.clone(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CORPUS: &str = r#"
[[case]]
id = "log-unicode-ansi"
component = ["jr-logd"]
what = "x"
check = "y"
"#;

    fn scenario(component: &str, case: &str) -> Scenario {
        Scenario::parse(&format!(
            "version = 1\ncomponent = \"{component}\"\ncase = \"{case}\"\nwhat = \"w\"\n\
             [[step]]\nname = \"s\"\npath = \"/\"\nbody = \"ignore\"\n"
        ))
        .unwrap()
    }

    #[test]
    fn matching_case_passes() {
        let c = Corpus::parse(CORPUS).unwrap();
        c.check(&scenario("jr-logd", "log-unicode-ansi")).unwrap();
    }

    #[test]
    fn unknown_case_and_wrong_component_fail() {
        let c = Corpus::parse(CORPUS).unwrap();
        assert!(matches!(
            c.check(&scenario("jr-logd", "nope")),
            Err(CorpusError::UnknownCase(_))
        ));
        assert!(matches!(
            c.check(&scenario("jr-artifacts", "log-unicode-ansi")),
            Err(CorpusError::WrongComponent { .. })
        ));
    }
}

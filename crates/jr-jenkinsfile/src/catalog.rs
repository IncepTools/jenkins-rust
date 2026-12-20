//! The step catalogue: which steps, parameters, agent types, `when` conditions, options,
//! triggers and parameter types a controller knows.
//!
//! A catalogue is a JSON file (format version 1) exported from a controller by
//! `catalog/export-catalog.groovy`. The crate embeds one, [`Catalog::builtin`], exported from
//! the reference validator controller (`compose.yaml`, profile `jenkinsfile`). Catalogues can
//! be merged, so a small hand-written file can add a shared library's steps to an export.

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::Deserialize;

/// The embedded catalogue, as exported (`catalog/builtin.json`).
pub const BUILTIN_JSON: &str = include_str!("../catalog/builtin.json");

/// The only catalogue format version this crate reads.
pub const FORMAT_VERSION: u32 = 1;

/// A catalogue that could not be read.
#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    /// Not valid JSON, or not the expected shape.
    #[error("invalid catalogue: {0}")]
    Json(#[from] serde_json::Error),
    /// A format version this crate does not know.
    #[error("unsupported catalogue version {0} (supported: {FORMAT_VERSION})")]
    Version(u32),
}

/// One parameter of a step or an agent type.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Param {
    /// Parameter name, as used in a named argument.
    pub name: String,
    /// True when the step cannot be called without it.
    #[serde(default)]
    pub required: bool,
}

/// One Pipeline step.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Step {
    /// The name the step is called by (its function name or `@Symbol`).
    pub name: String,
    /// True when the step takes a block (`dir('x') { ... }`).
    #[serde(default)]
    pub block: bool,
    /// Parameters, in the controller's order. `None` when unknown: the arguments are then not
    /// checked.
    #[serde(default)]
    pub parameters: Option<Vec<Param>>,
}

/// A Declarative agent type such as `docker`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AgentType {
    /// The name used in `agent { name ... }`.
    pub name: String,
    /// Configuration options of the block form, in the controller's order; `None` when
    /// unknown.
    #[serde(default)]
    pub parameters: Option<Vec<Param>>,
}

/// A tool type for `tools { }`, such as `maven`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ToolType {
    /// The name used in `tools { name 'installation' }`.
    pub name: String,
    /// Names of the installations configured on the controller; `None` when unknown.
    #[serde(default)]
    pub installations: Option<Vec<String>>,
}

/// The file format. Unknown fields are ignored, so a newer exporter can add some.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct File {
    version: u32,
    #[serde(default)]
    complete: bool,
    #[serde(default)]
    steps: Vec<Step>,
    #[serde(default)]
    agent_types: Vec<AgentType>,
    #[serde(default)]
    when_conditions: Vec<String>,
    #[serde(default)]
    options: Vec<String>,
    #[serde(default)]
    stage_options: Vec<String>,
    #[serde(default)]
    triggers: Vec<String>,
    #[serde(default)]
    parameter_types: Vec<String>,
    #[serde(default)]
    tools: Vec<ToolType>,
}

/// What a controller knows: steps and the Declarative extension points.
///
/// A list that is empty means "not known", and its check is skipped. When the catalogue is
/// **complete** (exported from the controller that will run the Pipeline), problems it finds
/// are errors, as on that controller; otherwise they are warnings, because the plugins and
/// their versions may differ.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Catalog {
    complete: bool,
    steps: HashMap<String, Step>,
    agent_types: Vec<AgentType>,
    when_conditions: Vec<String>,
    options: Vec<String>,
    stage_options: Vec<String>,
    triggers: Vec<String>,
    parameter_types: Vec<String>,
    tools: Vec<ToolType>,
}

impl Catalog {
    /// A catalogue that knows nothing: only the checks that need no catalogue run.
    pub fn empty() -> Self {
        Self::default()
    }

    /// The embedded catalogue, marked **not** complete: the controller that runs a Pipeline
    /// has its own plugins. Tool installation names are dropped: they are configuration of
    /// the controller the catalogue came from, not something plugins define.
    pub fn builtin() -> &'static Catalog {
        static BUILTIN: OnceLock<Catalog> = OnceLock::new();
        BUILTIN.get_or_init(|| {
            // Parsing the embedded file is covered by a test; an empty catalogue is the safe
            // fallback, never a panic.
            let mut c = Catalog::from_json(BUILTIN_JSON).unwrap_or_default();
            c.complete = false;
            for t in &mut c.tools {
                t.installations = None;
            }
            c
        })
    }

    /// Reads a catalogue file.
    pub fn from_json(text: &str) -> Result<Self, CatalogError> {
        let file: File = serde_json::from_str(text)?;
        if file.version != FORMAT_VERSION {
            return Err(CatalogError::Version(file.version));
        }
        Ok(Self {
            complete: file.complete,
            steps: file
                .steps
                .into_iter()
                .map(|s| (s.name.clone(), s))
                .collect(),
            agent_types: file.agent_types,
            when_conditions: file.when_conditions,
            options: file.options,
            stage_options: file.stage_options,
            triggers: file.triggers,
            parameter_types: file.parameter_types,
            tools: file.tools,
        })
    }

    /// Adds `other` to this catalogue. A step `other` also defines replaces this one's; list
    /// entries are added once. The result is complete when either is.
    pub fn merge(&mut self, other: Catalog) {
        self.complete |= other.complete;
        self.steps.extend(other.steps);
        for a in other.agent_types {
            if let Some(existing) = self.agent_types.iter_mut().find(|e| e.name == a.name) {
                *existing = a;
            } else {
                self.agent_types.push(a);
            }
        }
        add_unique(&mut self.when_conditions, other.when_conditions);
        add_unique(&mut self.options, other.options);
        add_unique(&mut self.stage_options, other.stage_options);
        add_unique(&mut self.triggers, other.triggers);
        add_unique(&mut self.parameter_types, other.parameter_types);
        for t in other.tools {
            if let Some(existing) = self.tools.iter_mut().find(|e| e.name == t.name) {
                *existing = t;
            } else {
                self.tools.push(t);
            }
        }
    }

    /// True when the catalogue lists everything installed on its controller.
    pub fn is_complete(&self) -> bool {
        self.complete
    }

    /// Marks the catalogue complete or not.
    pub fn set_complete(&mut self, complete: bool) {
        self.complete = complete;
    }

    /// The step called `name`.
    pub fn step(&self, name: &str) -> Option<&Step> {
        self.steps.get(name)
    }

    /// True when the catalogue lists any step, so an unknown one is worth reporting.
    pub fn knows_steps(&self) -> bool {
        !self.steps.is_empty()
    }

    /// Number of steps.
    pub fn step_count(&self) -> usize {
        self.steps.len()
    }

    /// Declarative agent types; empty when unknown.
    pub fn agent_types(&self) -> &[AgentType] {
        &self.agent_types
    }

    /// `when` conditions; empty when unknown.
    pub fn when_conditions(&self) -> &[String] {
        &self.when_conditions
    }

    /// Options allowed in `pipeline { options { } }`; empty when unknown.
    pub fn options(&self) -> &[String] {
        &self.options
    }

    /// Options allowed in a stage's `options { }`; empty when unknown.
    pub fn stage_options(&self) -> &[String] {
        &self.stage_options
    }

    /// Trigger types; empty when unknown.
    pub fn triggers(&self) -> &[String] {
        &self.triggers
    }

    /// Tool types for `tools { }`; empty when unknown.
    pub fn tools(&self) -> &[ToolType] {
        &self.tools
    }

    /// Build parameter types; empty when unknown.
    pub fn parameter_types(&self) -> &[String] {
        &self.parameter_types
    }
}

fn add_unique(into: &mut Vec<String>, from: Vec<String>) {
    for s in from {
        if !into.contains(&s) {
            into.push(s);
        }
    }
}

/// Levenshtein distance over characters, as Jenkins core's `hudson.util.EditDistance`.
pub(crate) fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let mut cost: Vec<usize> = (0..=a.len()).collect();
    let mut back = vec![0; a.len() + 1];
    for (j, cb) in b.chars().enumerate() {
        std::mem::swap(&mut cost, &mut back);
        if let Some(c0) = cost.first_mut() {
            *c0 = j + 1;
        }
        for (i, ca) in a.iter().enumerate() {
            let m = usize::from(*ca != cb);
            let diag = back.get(i).copied().unwrap_or(0).saturating_add(m);
            let left = cost.get(i).copied().unwrap_or(0).saturating_add(1);
            let up = back.get(i + 1).copied().unwrap_or(0).saturating_add(1);
            if let Some(c) = cost.get_mut(i + 1) {
                *c = diag.min(left).min(up);
            }
        }
    }
    cost.get(a.len()).copied().unwrap_or(0)
}

/// The entry of `group` nearest to `key`; the first one on a tie (`EditDistance.findNearest`).
pub(crate) fn nearest<'g>(key: &str, group: impl IntoIterator<Item = &'g str>) -> Option<&'g str> {
    let mut best: Option<(usize, &str)> = None;
    for g in group {
        let d = edit_distance(key, g);
        if best.is_none_or(|(b, _)| d < b) {
            best = Some((d, g));
        }
    }
    best.map(|(_, g)| g)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_catalogue_parses_and_is_not_complete() {
        let parsed = Catalog::from_json(BUILTIN_JSON).unwrap();
        assert!(parsed.is_complete(), "the export says complete");
        let b = Catalog::builtin();
        assert!(!b.is_complete());
        assert!(b.step_count() > 50);
        let sh = b.step("sh").unwrap();
        assert_eq!(sh.parameters.as_ref().unwrap()[0].name, "script");
        assert!(b.when_conditions().iter().any(|c| c == "branch"));
        assert!(b.agent_types().iter().any(|a| a.name == "docker"));
        assert_ne!(b.stage_options(), [] as [String; 0]);
        assert!(b.tools().iter().any(|t| t.name == "maven"));
        assert!(b.tools().iter().all(|t| t.installations.is_none()));
    }

    #[test]
    fn version_and_shape_are_checked() {
        assert!(matches!(
            Catalog::from_json(r#"{"version": 2}"#),
            Err(CatalogError::Version(2))
        ));
        assert!(Catalog::from_json("[]").is_err());
        let c = Catalog::from_json(r#"{"version": 1, "future": 1}"#).unwrap();
        assert_eq!(c, Catalog::empty());
    }

    #[test]
    fn merge_adds_and_replaces() {
        let mut a = Catalog::from_json(
            r#"{"version":1,"steps":[{"name":"x","parameters":[]}],"options":["o"]}"#,
        )
        .unwrap();
        let b = Catalog::from_json(
            r#"{"version":1,"complete":true,"steps":[{"name":"x"},{"name":"y"}],"options":["o","p"]}"#,
        )
        .unwrap();
        a.merge(b);
        assert!(a.is_complete());
        assert_eq!(a.step("x").unwrap().parameters, None);
        assert!(a.step("y").is_some());
        assert_eq!(a.options(), ["o", "p"]);
    }

    #[test]
    fn edit_distance_matches_jenkins() {
        assert_eq!(edit_distance("", "abc"), 3);
        assert_eq!(edit_distance("abc", ""), 3);
        assert_eq!(edit_distance("kitten", "sitting"), 3);
        assert_eq!(edit_distance("foo", "label"), 5);
        // `sh foo: 1` on the controller: did you mean "label"?
        assert_eq!(
            nearest(
                "foo",
                [
                    "script",
                    "encoding",
                    "label",
                    "returnStatus",
                    "returnStdout"
                ]
            ),
            Some("label")
        );
        assert_eq!(nearest("x", []), None);
    }
}

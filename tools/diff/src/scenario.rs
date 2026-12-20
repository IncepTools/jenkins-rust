//! Scenario files: `tests/equivalence/<component>-<name>.toml`.
//!
//! A scenario is parsed and then validated as a whole, so a bad file is refused before any
//! request is sent. The format is described in `tests/equivalence/README.md`.

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;

use crate::json_diff::PointerPattern;
use crate::text_norm::TextRule;

/// The only scenario format version this build reads.
pub const FORMAT_VERSION: u32 = 1;
/// Largest scenario file read, in bytes.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// Most steps in one scenario.
pub const MAX_STEPS: usize = 1000;
/// Most headers compared in one step.
pub const MAX_HEADERS: usize = 32;
/// Most normalisation rules in one scenario.
pub const MAX_NORMALISE: usize = 256;
/// Longest step path, in bytes.
pub const MAX_PATH_BYTES: usize = 4096;
/// Most CLI arguments in one step.
pub const MAX_CLI_ARGS: usize = 64;
/// Longest wait an `until` may ask for.
pub const MAX_UNTIL_SECS: u64 = 3600;
/// Shortest poll interval an `until` may ask for.
pub const MIN_INTERVAL_MS: u64 = 100;
/// Longest `range` value, in bytes.
const MAX_RANGE_BYTES: usize = 256;

/// Why a scenario was refused.
#[derive(Debug, thiserror::Error)]
pub enum ScenarioError {
    /// The file could not be read.
    #[error("reading {path}: {source}")]
    Read {
        /// File path.
        path: String,
        /// Cause.
        source: std::io::Error,
    },
    /// The file is larger than [`MAX_FILE_BYTES`].
    #[error("{path}: larger than {MAX_FILE_BYTES} bytes")]
    TooLarge {
        /// File path.
        path: String,
    },
    /// The TOML did not parse into a scenario (unknown keys are errors).
    #[error("parsing scenario: {0}")]
    Parse(String),
    /// The scenario parsed but breaks a rule.
    #[error("invalid scenario: {0}")]
    Invalid(String),
}

/// How a step's response body (or a CLI step's standard output) is compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BodyMode {
    /// Byte for byte, streamed: reports the first differing offset and both lengths. No
    /// normalisation applies.
    Bytes,
    /// Length and SHA-256 of each side, streamed; for bodies too large to be worth a byte
    /// window (artifacts, multi-GiB logs). No normalisation applies.
    Sha256,
    /// Parsed as JSON and compared by structure: object key order is ignored, array order is
    /// not. The scenario's `pointer` rules apply first. Buffered, up to a size limit.
    Json,
    /// Compared byte for byte after the scenario's `regex` rules (HTML pages, CLI output).
    /// Buffered, up to a size limit.
    Text,
    /// The body is not compared (status and named headers only).
    Ignore,
}

/// HTTP method of a step. Only the two Jenkins' read and trigger URLs need.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Method {
    /// Read.
    #[default]
    Get,
    /// Trigger (for example `/job/x/build`). A CSRF crumb is fetched and sent when the
    /// controller issues one.
    Post,
}

/// Repeat a step on each side until a JSON field has a value, then compare the last answer.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Until {
    /// JSON Pointer (RFC 6901, no wildcards) to the field to watch.
    pub pointer: String,
    /// The value that ends the wait.
    pub equals: toml::Value,
    /// Longest wait, per side, in seconds.
    pub timeout_secs: u64,
    /// Pause between polls, in milliseconds.
    #[serde(default = "default_interval")]
    pub interval_ms: u64,
}

fn default_interval() -> u64 {
    1000
}

impl Until {
    /// The value to wait for, as JSON.
    pub fn equals_json(&self) -> serde_json::Value {
        toml_to_json(&self.equals)
    }

    /// The timeout as a duration.
    pub fn timeout(&self) -> Duration {
        Duration::from_secs(self.timeout_secs)
    }

    /// The poll interval as a duration.
    pub fn interval(&self) -> Duration {
        Duration::from_millis(self.interval_ms)
    }
}

/// One request sent to both controllers, or one CLI command run against both.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// Unique name inside the scenario, used in the report and by `steps` in rules.
    pub name: String,
    /// HTTP step: path and query relative to the controller's base URL; starts with one `/`.
    #[serde(default)]
    pub path: Option<String>,
    /// HTTP method (HTTP steps only).
    #[serde(default)]
    pub method: Method,
    /// CLI step: arguments appended to the `--cli` launcher, for example `["who-am-i"]`.
    #[serde(default)]
    pub cli: Option<Vec<String>>,
    /// Response headers to compare (HTTP steps only; names, case-insensitive).
    #[serde(default)]
    pub headers: Vec<String>,
    /// How the body (HTTP) or standard output (CLI) is compared.
    pub body: BodyMode,
    /// Poll until a JSON field has a value (HTTP `GET` steps with `body = "json"` only).
    #[serde(default)]
    pub until: Option<Until>,
    /// `Range` request header for a `GET` step, for example `bytes=0-99` or `bytes=-100`.
    /// The only request header a scenario can set, so a step can't carry credentials.
    #[serde(default)]
    pub range: Option<String>,
}

impl Step {
    /// True for a CLI step.
    pub fn is_cli(&self) -> bool {
        self.cli.is_some()
    }

    /// The path for an HTTP step, or the CLI arguments joined by spaces, for reports.
    pub fn target(&self) -> String {
        match (&self.path, &self.cli) {
            (Some(p), _) => p.clone(),
            (None, Some(args)) => format!("cli: {}", args.join(" ")),
            (None, None) => String::new(),
        }
    }
}

/// One entry of the reviewed list of volatile fields. Exactly one of `pointer` and `regex`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Normalise {
    /// JSON Pointer (RFC 6901) to a field of `json` bodies; a segment `*` matches any one key
    /// or array index.
    #[serde(default)]
    pub pointer: Option<String>,
    /// Regular expression over `text` bodies, CLI standard error, and compared header values.
    /// The first capture group is replaced when there is one, the whole match otherwise.
    #[serde(default)]
    pub regex: Option<String>,
    /// Steps the rule applies to; empty means every step.
    #[serde(default)]
    pub steps: Vec<String>,
    /// Why the value may differ between the two controllers. Required and non-empty.
    pub reason: String,
}

impl Normalise {
    /// True when the rule applies to the named step.
    pub fn applies_to(&self, step: &str) -> bool {
        self.steps.is_empty() || self.steps.iter().any(|s| s == step)
    }
}

/// A parsed, validated scenario.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    /// Format version; must be [`FORMAT_VERSION`].
    pub version: u32,
    /// The component under test, for example `jr-logd`.
    pub component: String,
    /// Id of the golden-corpus case this scenario checks (`tests/golden/corpus.toml`).
    pub case: String,
    /// One line on what the scenario proves.
    pub what: String,
    /// Steps, run in order.
    #[serde(rename = "step")]
    pub steps: Vec<Step>,
    /// Reviewed volatile fields.
    #[serde(default, rename = "normalise")]
    pub normalise: Vec<Normalise>,
}

impl Scenario {
    /// Parses and validates scenario TOML.
    pub fn parse(text: &str) -> Result<Self, ScenarioError> {
        let s: Self = toml::from_str(text).map_err(|e| ScenarioError::Parse(e.to_string()))?;
        s.validate()?;
        Ok(s)
    }

    /// Reads, parses and validates a scenario file, and checks that its file name is
    /// `<component>-<name>.toml`.
    pub fn load(path: &Path) -> Result<Self, ScenarioError> {
        let shown = path.display().to_string();
        let len = std::fs::metadata(path)
            .map_err(|source| ScenarioError::Read {
                path: shown.clone(),
                source,
            })?
            .len();
        if len > MAX_FILE_BYTES {
            return Err(ScenarioError::TooLarge { path: shown });
        }
        let text = std::fs::read_to_string(path).map_err(|source| ScenarioError::Read {
            path: shown.clone(),
            source,
        })?;
        let s = Self::parse(&text)?;
        let file = path.file_name().and_then(|f| f.to_str()).unwrap_or("");
        let prefix = format!("{}-", s.component);
        let named_right = file
            .strip_suffix(".toml")
            .and_then(|stem| stem.strip_prefix(&prefix))
            .is_some_and(|rest| !rest.is_empty());
        if !named_right {
            return Err(ScenarioError::Invalid(format!(
                "file name {file:?} must be {prefix}<name>.toml"
            )));
        }
        Ok(s)
    }

    /// True when any step is a CLI step (the run then needs `--cli`).
    pub fn has_cli_steps(&self) -> bool {
        self.steps.iter().any(Step::is_cli)
    }

    /// The JSON pointer rules that apply to a step, compiled.
    pub fn pointer_rules(&self, step: &str) -> Result<Vec<PointerPattern>, ScenarioError> {
        self.normalise
            .iter()
            .filter(|n| n.applies_to(step))
            .filter_map(|n| n.pointer.as_deref())
            .map(|p| PointerPattern::parse(p).map_err(ScenarioError::Invalid))
            .collect()
    }

    /// The regex rules that apply to a step, compiled.
    pub fn text_rules(&self, step: &str) -> Result<Vec<TextRule>, ScenarioError> {
        self.normalise
            .iter()
            .filter(|n| n.applies_to(step))
            .filter_map(|n| n.regex.as_deref())
            .map(|r| TextRule::new(r).map_err(ScenarioError::Invalid))
            .collect()
    }

    fn validate(&self) -> Result<(), ScenarioError> {
        let bad = |m: String| Err(ScenarioError::Invalid(m));
        if self.version != FORMAT_VERSION {
            return bad(format!(
                "version {} is not supported (expected {FORMAT_VERSION})",
                self.version
            ));
        }
        if !is_component(&self.component) {
            return bad(format!(
                "component {:?} must be jr-<name> in lowercase letters, digits and dashes",
                self.component
            ));
        }
        if self.case.trim().is_empty() {
            return bad("case must name a golden-corpus case id".into());
        }
        if self.what.trim().is_empty() {
            return bad("what must say what the scenario proves".into());
        }
        if self.steps.is_empty() || self.steps.len() > MAX_STEPS {
            return bad(format!("needs 1 to {MAX_STEPS} steps"));
        }
        let mut names = BTreeSet::new();
        for step in &self.steps {
            if step.name.trim().is_empty() {
                return bad("a step has an empty name".into());
            }
            if !names.insert(step.name.as_str()) {
                return bad(format!("step name {:?} is used twice", step.name));
            }
            if let Err(m) = check_step(step) {
                return bad(format!("step {:?}: {m}", step.name));
            }
        }
        if self.normalise.len() > MAX_NORMALISE {
            return bad(format!("more than {MAX_NORMALISE} normalise rules"));
        }
        for n in &self.normalise {
            let shown = n.pointer.as_deref().or(n.regex.as_deref()).unwrap_or("");
            if n.reason.trim().is_empty() {
                return bad(format!(
                    "normalise {shown:?} has no reason; every entry needs one"
                ));
            }
            match (&n.pointer, &n.regex) {
                (Some(p), None) => {
                    if let Err(m) = PointerPattern::parse(p) {
                        return bad(m);
                    }
                }
                (None, Some(r)) => {
                    if let Err(m) = TextRule::new(r) {
                        return bad(m);
                    }
                }
                _ => {
                    return bad(format!(
                        "normalise {shown:?} needs exactly one of pointer and regex"
                    ));
                }
            }
            for s in &n.steps {
                if !names.contains(s.as_str()) {
                    return bad(format!("normalise {shown:?} names unknown step {s:?}"));
                }
            }
        }
        Ok(())
    }
}

fn check_step(step: &Step) -> Result<(), String> {
    match (&step.path, &step.cli) {
        (Some(path), None) => check_path(path)?,
        (None, Some(args)) => {
            if args.is_empty() || args.len() > MAX_CLI_ARGS {
                return Err(format!("cli needs 1 to {MAX_CLI_ARGS} arguments"));
            }
            if args.iter().any(|a| a.contains('\0')) {
                return Err("cli arguments must not contain NUL".into());
            }
            if step.method != Method::Get {
                return Err("method applies to HTTP steps only".into());
            }
            if !step.headers.is_empty() {
                return Err("headers apply to HTTP steps only".into());
            }
            if step.until.is_some() {
                return Err("until applies to HTTP steps only".into());
            }
            if step.range.is_some() {
                return Err("range applies to HTTP steps only".into());
            }
        }
        _ => return Err("needs exactly one of path and cli".into()),
    }
    if step.headers.len() > MAX_HEADERS {
        return Err(format!("more than {MAX_HEADERS} headers"));
    }
    for h in &step.headers {
        if reqwest::header::HeaderName::from_bytes(h.as_bytes()).is_err() {
            return Err(format!("bad header name {h:?}"));
        }
    }
    if let Some(r) = &step.range {
        check_range(r)?;
        if step.method != Method::Get || step.until.is_some() {
            return Err("range needs method GET and no until".into());
        }
    }
    if let Some(u) = &step.until {
        if step.method != Method::Get || step.body != BodyMode::Json {
            return Err("until needs method GET and body \"json\"".into());
        }
        let p = PointerPattern::parse(&u.pointer)?;
        if p.has_wildcard() {
            return Err("until pointer must not contain '*'".into());
        }
        if u.timeout_secs == 0 || u.timeout_secs > MAX_UNTIL_SECS {
            return Err(format!("until timeout_secs must be 1 to {MAX_UNTIL_SECS}"));
        }
        if u.interval_ms < MIN_INTERVAL_MS {
            return Err(format!(
                "until interval_ms must be at least {MIN_INTERVAL_MS}"
            ));
        }
        if matches!(u.equals, toml::Value::Datetime(_)) {
            return Err("until equals must be a string, number, boolean, array or table".into());
        }
    }
    Ok(())
}

/// A `range` is `bytes=` and then digits, `-` and `,` only (RFC 9110 §14.1.2 byte ranges),
/// so it is a well-formed header value and nothing else.
fn check_range(r: &str) -> Result<(), String> {
    let spec = r
        .strip_prefix("bytes=")
        .ok_or_else(|| format!("range {r:?} must start with \"bytes=\""))?;
    if spec.is_empty()
        || r.len() > MAX_RANGE_BYTES
        || !spec
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b'-' || b == b',')
    {
        return Err(format!(
            "range {r:?} must be bytes= then digits, '-' and ',' (at most {MAX_RANGE_BYTES} bytes)"
        ));
    }
    Ok(())
}

fn is_component(s: &str) -> bool {
    s.strip_prefix("jr-").is_some_and(|rest| {
        !rest.is_empty()
            && rest
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    })
}

/// A step path must stay on the controller it is sent to: one leading `/`, no `//` start
/// (which a URL parser reads as a host), and only visible ASCII.
fn check_path(path: &str) -> Result<(), String> {
    if path.len() > MAX_PATH_BYTES {
        return Err(format!("path longer than {MAX_PATH_BYTES} bytes"));
    }
    if !path.starts_with('/') || path.starts_with("//") {
        return Err(format!("path {path:?} must start with exactly one '/'"));
    }
    if !path.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(format!(
            "path {path:?} must be visible ASCII; percent-encode the rest"
        ));
    }
    if path.contains('#') {
        return Err(format!("path {path:?} must not contain a fragment"));
    }
    Ok(())
}

fn toml_to_json(v: &toml::Value) -> serde_json::Value {
    use serde_json::Value as J;
    match v {
        toml::Value::String(s) => J::String(s.clone()),
        toml::Value::Integer(i) => J::from(*i),
        toml::Value::Float(f) => serde_json::Number::from_f64(*f).map_or(J::Null, J::Number),
        toml::Value::Boolean(b) => J::Bool(*b),
        toml::Value::Datetime(d) => J::String(d.to_string()),
        toml::Value::Array(a) => J::Array(a.iter().map(toml_to_json).collect()),
        toml::Value::Table(t) => J::Object(
            t.iter()
                .map(|(k, v)| (k.clone(), toml_to_json(v)))
                .collect(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"
version = 1
component = "jr-logd"
case = "log-unicode-ansi"
what = "console bytes match"

[[step]]
name = "console"
path = "/job/a/1/consoleText"
headers = ["Content-Type"]
body = "bytes"

[[step]]
name = "wait"
path = "/job/a/1/api/json"
body = "json"
until = { pointer = "/building", equals = false, timeout_secs = 60 }

[[step]]
name = "who"
cli = ["who-am-i"]
body = "text"

[[normalise]]
pointer = "/url"
reason = "absolute URL holds the host"

[[normalise]]
regex = "port [0-9]+"
steps = ["who"]
reason = "each controller listens on its own port"
"#;

    fn with(from: &str, to: &str) -> String {
        assert!(GOOD.contains(from), "{from}");
        GOOD.replacen(from, to, 1)
    }

    #[test]
    fn good_scenario_parses() {
        let s = Scenario::parse(GOOD).unwrap();
        assert_eq!(s.steps.len(), 3);
        assert_eq!(s.steps[0].body, BodyMode::Bytes);
        assert_eq!(s.steps[0].method, Method::Get);
        assert!(s.has_cli_steps());
        assert_eq!(s.pointer_rules("console").unwrap().len(), 1);
        assert_eq!(s.text_rules("console").unwrap().len(), 0, "scoped to who");
        assert_eq!(s.text_rules("who").unwrap().len(), 1);
        let u = s.steps[1].until.as_ref().unwrap();
        assert_eq!(u.equals_json(), serde_json::json!(false));
        assert_eq!(u.interval(), Duration::from_secs(1));
    }

    #[test]
    fn every_rule_is_enforced() {
        let cases = [
            with("version = 1", "version = 2"),
            with("\"jr-logd\"", "\"logd\""),
            with("\"jr-logd\"", "\"jr-Logd\""),
            with("\"log-unicode-ansi\"", "\" \""),
            with("\"console bytes match\"", "\"\""),
            with("\"/job/a/1/consoleText\"", "\"job/a\""),
            with("\"/job/a/1/consoleText\"", "\"//evil.example/x\""),
            with("\"/job/a/1/consoleText\"", "\"/a b\""),
            with("\"/job/a/1/consoleText\"", "\"/a#frag\""),
            with("\"Content-Type\"", "\"Bad Header\""),
            with("\"absolute URL holds the host\"", "\"  \""),
            with("\"/url\"", "\"url\""),
            with("body = \"bytes\"", "body = \"text-ish\""),
            with("body = \"bytes\"", "body = \"bytes\"\nextra = 1"),
            with("name = \"console\"", "name = \"\""),
            // A step is HTTP or CLI, never both or neither.
            with(
                "cli = [\"who-am-i\"]",
                "cli = [\"who-am-i\"]\npath = \"/x\"",
            ),
            with("cli = [\"who-am-i\"]", ""),
            with("cli = [\"who-am-i\"]", "cli = []"),
            with(
                "cli = [\"who-am-i\"]",
                "cli = [\"who-am-i\"]\nheaders = [\"Date\"]",
            ),
            with(
                "cli = [\"who-am-i\"]",
                "cli = [\"who-am-i\"]\nmethod = \"POST\"",
            ),
            with("body = \"bytes\"", "body = \"bytes\"\nmethod = \"DELETE\""),
            // until: json GET only, sane bounds, no wildcard.
            with("body = \"json\"", "body = \"bytes\""),
            with("body = \"json\"", "body = \"json\"\nmethod = \"POST\""),
            with("timeout_secs = 60", "timeout_secs = 0"),
            with("timeout_secs = 60", "timeout_secs = 99999"),
            with("timeout_secs = 60", "timeout_secs = 60, interval_ms = 1"),
            with("pointer = \"/building\"", "pointer = \"/*\""),
            // range: GET only, without until, bytes= and digits only, never on a CLI step.
            with(
                "body = \"bytes\"",
                "body = \"bytes\"\nrange = \"items=0-1\"",
            ),
            with("body = \"bytes\"", "body = \"bytes\"\nrange = \"bytes=\""),
            with(
                "body = \"bytes\"",
                "body = \"bytes\"\nrange = \"bytes=0-1\\r\\nAuthorization: x\"",
            ),
            with(
                "body = \"bytes\"",
                "body = \"bytes\"\nrange = \"bytes=0-1\"\nmethod = \"POST\"",
            ),
            with("body = \"json\"", "body = \"json\"\nrange = \"bytes=0-1\""),
            with(
                "cli = [\"who-am-i\"]",
                "cli = [\"who-am-i\"]\nrange = \"bytes=0-1\"",
            ),
            // A rule is pointer or regex, names real steps, and compiles.
            with(
                "regex = \"port [0-9]+\"",
                "regex = \"port [0-9]+\"\npointer = \"/x\"",
            ),
            with("regex = \"port [0-9]+\"", ""),
            with("regex = \"port [0-9]+\"", "regex = \"port [0-9\""),
            with("steps = [\"who\"]", "steps = [\"nope\"]"),
        ];
        for text in cases {
            assert!(Scenario::parse(&text).is_err(), "accepted:\n{text}");
        }
    }

    #[test]
    fn range_is_accepted_on_a_get_step() {
        for r in ["bytes=0-99", "bytes=-100", "bytes=100-", "bytes=0-0,5-9"] {
            let text = with(
                "body = \"bytes\"",
                &format!("body = \"bytes\"\nrange = \"{r}\""),
            );
            let s = Scenario::parse(&text).unwrap();
            assert_eq!(s.steps[0].range.as_deref(), Some(r));
        }
    }

    #[test]
    fn duplicate_step_names_are_refused() {
        let text =
            format!("{GOOD}\n[[step]]\nname = \"console\"\npath = \"/x\"\nbody = \"ignore\"\n");
        assert!(Scenario::parse(&text).is_err());
    }

    #[test]
    fn file_name_must_carry_the_component() {
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("jr-logd-unicode.toml");
        let bad = dir.path().join("logd-unicode.toml");
        std::fs::write(&good, GOOD).unwrap();
        std::fs::write(&bad, GOOD).unwrap();
        assert!(Scenario::load(&good).is_ok());
        assert!(Scenario::load(&bad).is_err());
    }
}

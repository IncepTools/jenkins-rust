//! Running a scenario against two controllers: HTTP requests through `reqwest`, CLI steps as
//! child processes. Everything here is bounded: every request and process has a timeout, and
//! buffered bodies have a size limit.

use std::fmt;
use std::process::Stdio;
use std::time::Duration;

use bytes::Bytes;
use reqwest::header::{COOKIE, HeaderMap, HeaderName, HeaderValue, SET_COOKIE};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt as _};
use tokio::time::Instant;

use crate::bytes_diff::{ByteStreams, BytesOutcome, Need, compare_chunks};
use crate::json_diff::{PointerPattern, diff_json, normalise};
use crate::report::{BodyOutcome, HeaderDifference, Report, StepReport};
use crate::scenario::{BodyMode, Method, Scenario, ScenarioError, Step, Until};
use crate::text_norm::{TextRule, normalise_text};

/// Placeholder in `--cli-arg` values replaced by the side's base URL.
pub const URL_PLACEHOLDER: &str = "{url}";

/// Why a run could not start. Problems during a step go into the report instead.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    /// The HTTP client could not be built.
    #[error("building the HTTP client: {0}")]
    Client(String),
    /// A base URL was refused.
    #[error("{0}")]
    Target(String),
    /// The scenario's rules did not compile.
    #[error(transparent)]
    Scenario(#[from] ScenarioError),
    /// The scenario has CLI steps but no launcher was given.
    #[error("the scenario has CLI steps; give the launcher with --cli")]
    NoCli,
}

/// A secret string. `Debug` shows `<redacted>`.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    /// Wraps a value.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

/// Jenkins user and API token, sent to both controllers (they share one snapshot, so one
/// user database).
#[derive(Debug, Clone)]
pub struct Credentials {
    /// User name.
    pub user: String,
    /// API token.
    pub token: Secret,
}

/// One controller's base URL, validated.
#[derive(Debug, Clone)]
pub struct Target {
    base: String,
}

impl Target {
    /// Accepts an `http` or `https` URL without user info, query or fragment. A trailing `/`
    /// is dropped, so a context path (`http://host/jenkins`) works.
    pub fn parse(url: &str) -> Result<Self, RunError> {
        let bad = |m: &str| Err(RunError::Target(format!("base URL: {m}")));
        let Ok(u) = reqwest::Url::parse(url) else {
            return bad("not a URL");
        };
        if !matches!(u.scheme(), "http" | "https") {
            return bad("scheme must be http or https");
        }
        if !u.username().is_empty() || u.password().is_some() {
            return bad("put credentials in JR_DIFF_USER / JR_DIFF_TOKEN, not in the URL");
        }
        if u.query().is_some() || u.fragment().is_some() {
            return bad("no query or fragment");
        }
        Ok(Self {
            base: u.as_str().trim_end_matches('/').to_owned(),
        })
    }

    /// The base URL, without a trailing `/`.
    pub fn as_str(&self) -> &str {
        &self.base
    }
}

/// How CLI steps are run: `program args... step-args...`. `{url}` in an argument becomes
/// the side's base URL; `JENKINS_URL` (and, with credentials, `JENKINS_USER_ID` and
/// `JENKINS_API_TOKEN`) are set in the child's environment, as `jenkins-cli.jar` reads them.
#[derive(Debug, Clone)]
pub struct CliLauncher {
    /// Program to run, for example `java`.
    pub program: String,
    /// Arguments before the step's, for example `["-jar", "jenkins-cli.jar", "-s", "{url}"]`.
    pub args: Vec<String>,
}

/// Run settings.
#[derive(Debug, Clone)]
pub struct RunOptions {
    /// Connect timeout and idle-read timeout of each request.
    pub request_timeout: Duration,
    /// Longest time one step may take on both sides (an `until` wait is added to it).
    pub step_timeout: Duration,
    /// Largest `json` / `text` body, or CLI output stream, held in memory.
    pub max_buffered_bytes: usize,
    /// Credentials for both controllers.
    pub credentials: Option<Credentials>,
    /// Launcher for CLI steps.
    pub cli: Option<CliLauncher>,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            request_timeout: Duration::from_secs(30),
            step_timeout: Duration::from_secs(600),
            max_buffered_bytes: 64 * 1024 * 1024,
            credentials: None,
            cli: None,
        }
    }
}

/// Installs rustls' `ring` provider as the process default. reqwest is built without a
/// provider of its own. Calling it again is harmless.
#[allow(deprecated)]
pub fn install_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// Env vars `jr-diff` reads itself; removed from CLI children's environment.
const OWN_ENV: [&str; 2] = ["JR_DIFF_USER", "JR_DIFF_TOKEN"];

/// One side: controller URL, and the CSRF crumb once fetched.
struct Side {
    label: &'static str,
    target: Target,
    crumb: Option<HeaderMap>,
}

/// A fully read answer (status or exit code, headers, body or stdout, stderr).
struct Answer {
    status: Option<i32>,
    headers: HeaderMap,
    body: Bytes,
    stderr: Option<Bytes>,
}

/// Runs every step in order against both controllers. Steps whose comparison differs do not
/// stop the run; a step that fails (transport error, timeout, size limit) does, and the
/// remaining steps are listed as skipped.
pub async fn run_scenario(
    scenario: &Scenario,
    left: &Target,
    right: &Target,
    opts: &RunOptions,
) -> Result<Report, RunError> {
    if scenario.has_cli_steps() && opts.cli.is_none() {
        return Err(RunError::NoCli);
    }
    install_crypto_provider();
    let client = reqwest::Client::builder()
        .connect_timeout(opts.request_timeout)
        .read_timeout(opts.request_timeout)
        // A redirect (for example to a login page) is an answer to compare, not to follow.
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("jr-diff/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| RunError::Client(e.to_string()))?;
    let mut sides = [
        Side {
            label: "left",
            target: left.clone(),
            crumb: None,
        },
        Side {
            label: "right",
            target: right.clone(),
            crumb: None,
        },
    ];
    let mut report = Report {
        component: scenario.component.clone(),
        case: scenario.case.clone(),
        steps: Vec::new(),
        skipped: Vec::new(),
    };
    for step in &scenario.steps {
        if report.has_errors() {
            report.skipped.push(step.name.clone());
            continue;
        }
        let pointers = scenario.pointer_rules(&step.name)?;
        let texts = scenario.text_rules(&step.name)?;
        let ctx = Ctx {
            client: &client,
            opts,
            pointers: &pointers,
            texts: &texts,
        };
        let mut limit = opts.step_timeout;
        if let Some(u) = &step.until {
            limit = limit.saturating_add(u.timeout());
        }
        let mut sr = empty_report(step);
        match tokio::time::timeout(limit, ctx.step(&mut sides, step, &mut sr)).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => sr.error = Some(e),
            Err(_) => sr.error = Some(format!("step took longer than {} s", limit.as_secs())),
        }
        report.steps.push(sr);
    }
    Ok(report)
}

fn empty_report(step: &Step) -> StepReport {
    StepReport {
        name: step.name.clone(),
        path: step.target(),
        left_status: None,
        right_status: None,
        headers: Vec::new(),
        body: BodyOutcome::Ignored,
        stderr: None,
        notes: Vec::new(),
        error: None,
    }
}

struct Ctx<'a> {
    client: &'a reqwest::Client,
    opts: &'a RunOptions,
    pointers: &'a [PointerPattern],
    texts: &'a [TextRule],
}

impl Ctx<'_> {
    async fn step(
        &self,
        sides: &mut [Side; 2],
        step: &Step,
        sr: &mut StepReport,
    ) -> Result<(), String> {
        if let Some(args) = &step.cli {
            let [l, r] = &*sides;
            let (l_ans, r_ans) = tokio::join!(self.cli(l, args), self.cli(r, args));
            self.compare_answers(step, &l_ans?, &r_ans?, sr);
            return Ok(());
        }
        let path = step.path.as_deref().unwrap_or("/");
        if step.method == Method::Post {
            for side in sides.iter_mut() {
                if side.crumb.is_none() {
                    side.crumb = Some(self.fetch_crumb(side).await?);
                }
            }
        }
        let [left, right] = &*sides;
        if let Some(u) = &step.until {
            let (l_ans, r_ans) = tokio::join!(self.poll(left, path, u), self.poll(right, path, u));
            self.compare_answers(step, &l_ans?, &r_ans?, sr);
            return Ok(());
        }
        let (l_resp, r_resp) = tokio::join!(
            self.send_range(left, step.method, path, step.range.as_deref()),
            self.send_range(right, step.method, path, step.range.as_deref())
        );
        let (l_resp, r_resp) = (l_resp?, r_resp?);
        sr.left_status = Some(i32::from(l_resp.status().as_u16()));
        sr.right_status = Some(i32::from(r_resp.status().as_u16()));
        sr.headers = self.compare_headers(&step.headers, l_resp.headers(), r_resp.headers());
        sr.body = match step.body {
            BodyMode::Ignore => BodyOutcome::Ignored,
            BodyMode::Bytes => BodyOutcome::Bytes(compare_byte_streams(l_resp, r_resp).await?),
            BodyMode::Sha256 => {
                let (l_hash, r_hash) =
                    tokio::join!(hash_stream("left", l_resp), hash_stream("right", r_resp));
                sha_outcome(l_hash?, r_hash?)
            }
            BodyMode::Json | BodyMode::Text => {
                let cap = self.opts.max_buffered_bytes;
                let (l_body, r_body) = tokio::join!(
                    read_capped("left", l_resp, cap),
                    read_capped("right", r_resp, cap)
                );
                self.compare_buffered(step.body, &l_body?, &r_body?, &mut sr.notes)
            }
        };
        Ok(())
    }

    fn compare_answers(&self, step: &Step, a: &Answer, b: &Answer, sr: &mut StepReport) {
        sr.left_status = a.status;
        sr.right_status = b.status;
        sr.headers = self.compare_headers(&step.headers, &a.headers, &b.headers);
        sr.body = match step.body {
            BodyMode::Ignore => BodyOutcome::Ignored,
            BodyMode::Bytes => {
                BodyOutcome::Bytes(compare_chunks([a.body.clone()], [b.body.clone()]))
            }
            BodyMode::Sha256 => sha_outcome(
                (a.body.len() as u64, hex(&Sha256::digest(&a.body))),
                (b.body.len() as u64, hex(&Sha256::digest(&b.body))),
            ),
            BodyMode::Json | BodyMode::Text => {
                self.compare_buffered(step.body, &a.body, &b.body, &mut sr.notes)
            }
        };
        if let (Some(x), Some(y)) = (&a.stderr, &b.stderr) {
            sr.stderr = Some(compare_chunks(
                [Bytes::from(normalise_text(x, self.texts))],
                [Bytes::from(normalise_text(y, self.texts))],
            ));
        }
    }

    /// `json` and `text` comparison of fully read bodies.
    fn compare_buffered(
        &self,
        mode: BodyMode,
        a: &[u8],
        b: &[u8],
        notes: &mut Vec<String>,
    ) -> BodyOutcome {
        if mode == BodyMode::Text {
            return BodyOutcome::Text(compare_chunks(
                [Bytes::from(normalise_text(a, self.texts))],
                [Bytes::from(normalise_text(b, self.texts))],
            ));
        }
        match (
            serde_json::from_slice::<Value>(a),
            serde_json::from_slice::<Value>(b),
        ) {
            (Ok(mut x), Ok(mut y)) => {
                normalise(&mut x, self.pointers);
                normalise(&mut y, self.pointers);
                let (differences, total) = diff_json(&x, &y);
                BodyOutcome::Json { differences, total }
            }
            (x, y) => {
                for (side, r) in [("left", x), ("right", y)] {
                    if let Err(e) = r {
                        notes.push(format!("{side} body is not JSON ({e}); compared as bytes"));
                    }
                }
                BodyOutcome::Bytes(compare_chunks(
                    [Bytes::copy_from_slice(a)],
                    [Bytes::copy_from_slice(b)],
                ))
            }
        }
    }

    fn compare_headers(
        &self,
        names: &[String],
        a: &HeaderMap,
        b: &HeaderMap,
    ) -> Vec<HeaderDifference> {
        let values = |m: &HeaderMap, name: &str| -> Vec<String> {
            m.get_all(name)
                .iter()
                .map(|v| {
                    String::from_utf8_lossy(&normalise_text(v.as_bytes(), self.texts)).into_owned()
                })
                .collect()
        };
        names
            .iter()
            .filter_map(|n| {
                let name = n.to_ascii_lowercase();
                let (left, right) = (values(a, &name), values(b, &name));
                (left != right).then_some(HeaderDifference { name, left, right })
            })
            .collect()
    }

    fn request(&self, side: &Side, method: Method, path: &str) -> reqwest::RequestBuilder {
        let url = format!("{}{path}", side.target.as_str());
        let mut req = match method {
            Method::Get => self.client.get(url),
            Method::Post => self.client.post(url),
        };
        if let Some(c) = &self.opts.credentials {
            req = req.basic_auth(&c.user, Some(c.token.expose()));
        }
        if method == Method::Post {
            if let Some(h) = &side.crumb {
                req = req.headers(h.clone());
            }
        }
        req
    }

    async fn send(
        &self,
        side: &Side,
        method: Method,
        path: &str,
    ) -> Result<reqwest::Response, String> {
        self.send_range(side, method, path, None).await
    }

    /// As [`Self::send`], with an optional `Range` request header (validated by the scenario).
    async fn send_range(
        &self,
        side: &Side,
        method: Method,
        path: &str,
        range: Option<&str>,
    ) -> Result<reqwest::Response, String> {
        let mut req = self.request(side, method, path);
        if let Some(r) = range {
            req = req.header(reqwest::header::RANGE, r);
        }
        req.send().await.map_err(|e| transport(side.label, &e))
    }

    /// Gets a crumb from `/crumbIssuer/api/json`, with the session cookie it is bound to. A
    /// 404 means CSRF protection is off: no crumb, no error.
    async fn fetch_crumb(&self, side: &Side) -> Result<HeaderMap, String> {
        let err = |m: String| format!("{}: fetching the CSRF crumb: {m}", side.label);
        let resp = self
            .send(side, Method::Get, "/crumbIssuer/api/json")
            .await?;
        let mut out = HeaderMap::new();
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(out);
        }
        if !resp.status().is_success() {
            return Err(err(format!("HTTP {}", resp.status())));
        }
        let cookies: Vec<String> = resp
            .headers()
            .get_all(SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .filter_map(|v| v.split(';').next())
            .map(str::to_owned)
            .collect();
        let body = read_capped(side.label, resp, 64 * 1024).await?;
        let json: Value =
            serde_json::from_slice(&body).map_err(|e| err(format!("bad JSON: {e}")))?;
        let field = json
            .get("crumbRequestField")
            .and_then(Value::as_str)
            .ok_or_else(|| err("no crumbRequestField".into()))?;
        let crumb = json
            .get("crumb")
            .and_then(Value::as_str)
            .ok_or_else(|| err("no crumb".into()))?;
        let name = HeaderName::from_bytes(field.as_bytes())
            .map_err(|_| err("invalid crumb field name".into()))?;
        let value = HeaderValue::from_str(crumb).map_err(|_| err("invalid crumb value".into()))?;
        out.insert(name, value);
        if !cookies.is_empty() {
            let value = HeaderValue::from_str(&cookies.join("; "))
                .map_err(|_| err("invalid session cookie".into()))?;
            out.insert(COOKIE, value);
        }
        Ok(out)
    }

    /// Repeats a GET until the JSON field equals the wanted value. Transport errors, error
    /// statuses and bodies that are not JSON are retried until the deadline (a build that
    /// does not exist yet answers 404).
    async fn poll(&self, side: &Side, path: &str, until: &Until) -> Result<Answer, String> {
        let pointer = PointerPattern::parse(&until.pointer)?;
        let want = until.equals_json();
        let deadline = Instant::now() + until.timeout();
        loop {
            let last = match self.send(side, Method::Get, path).await {
                Ok(resp) => {
                    let status = resp.status();
                    let headers = resp.headers().clone();
                    let body = read_capped(side.label, resp, self.opts.max_buffered_bytes).await?;
                    let got = serde_json::from_slice::<Value>(&body)
                        .ok()
                        .and_then(|v| pointer.lookup(&v).cloned());
                    if status.is_success() && got.as_ref() == Some(&want) {
                        return Ok(Answer {
                            status: Some(i32::from(status.as_u16())),
                            headers,
                            body,
                            stderr: None,
                        });
                    }
                    match got {
                        Some(v) => format!("HTTP {}, {} = {v}", status.as_u16(), until.pointer),
                        None => format!(
                            "HTTP {}, no {} in a JSON body",
                            status.as_u16(),
                            until.pointer
                        ),
                    }
                }
                Err(e) => e,
            };
            if Instant::now() + until.interval() > deadline {
                return Err(format!(
                    "{}: {} did not become {want} within {} s (last: {last})",
                    side.label, until.pointer, until.timeout_secs
                ));
            }
            tokio::time::sleep(until.interval()).await;
        }
    }

    async fn cli(&self, side: &Side, args: &[String]) -> Result<Answer, String> {
        let launcher = self.opts.cli.as_ref().ok_or("no --cli launcher")?;
        let url = side.target.as_str();
        let mut cmd = tokio::process::Command::new(&launcher.program);
        cmd.args(launcher.args.iter().map(|a| a.replace(URL_PLACEHOLDER, url)))
            .args(args)
            .env("JENKINS_URL", url)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // The step timeout drops this future; the child must not outlive it.
            .kill_on_drop(true);
        for v in OWN_ENV {
            cmd.env_remove(v);
        }
        if let Some(c) = &self.opts.credentials {
            cmd.env("JENKINS_USER_ID", &c.user)
                .env("JENKINS_API_TOKEN", c.token.expose());
        }
        let label = side.label;
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("{label}: starting {:?}: {e}", launcher.program))?;
        let cap = self.opts.max_buffered_bytes;
        let out = child.stdout.take().ok_or("no stdout pipe")?;
        let err = child.stderr.take().ok_or("no stderr pipe")?;
        let (out, err, status) = tokio::join!(
            read_stream(label, "stdout", out, cap),
            read_stream(label, "stderr", err, cap),
            child.wait()
        );
        let status = status.map_err(|e| format!("{label}: waiting for the CLI: {e}"))?;
        Ok(Answer {
            status: status.code(),
            headers: HeaderMap::new(),
            body: out?,
            stderr: Some(err?),
        })
    }
}

fn transport(side: &str, e: &reqwest::Error) -> String {
    let kind = if e.is_timeout() {
        "timeout"
    } else if e.is_connect() {
        "connect"
    } else {
        "request"
    };
    // Without the URL: the report must not depend on, or leak, where each side runs.
    format!("{side}: {kind} error: {}", WithoutUrl(e))
}

struct WithoutUrl<'a>(&'a reqwest::Error);

impl fmt::Display for WithoutUrl<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut e: &dyn std::error::Error = self.0;
        let mut first = true;
        // The top-level message names the URL; its sources say what actually happened.
        while let Some(s) = e.source() {
            if !first {
                f.write_str(": ")?;
            }
            write!(f, "{s}")?;
            first = false;
            e = s;
        }
        if first {
            f.write_str("no detail")?;
        }
        Ok(())
    }
}

/// Compares two response bodies byte for byte as they stream in, holding at most one chunk.
pub async fn compare_byte_streams(
    mut left: reqwest::Response,
    mut right: reqwest::Response,
) -> Result<BytesOutcome, String> {
    let mut s = ByteStreams::new();
    loop {
        match s.need() {
            Need::Left => s.push_left(left.chunk().await.map_err(|e| transport("left", &e))?),
            Need::Right => s.push_right(right.chunk().await.map_err(|e| transport("right", &e))?),
            Need::Done => return Ok(s.finish()),
        }
    }
}

async fn hash_stream(side: &str, mut resp: reqwest::Response) -> Result<(u64, String), String> {
    let mut h = Sha256::new();
    let mut len = 0u64;
    while let Some(c) = resp.chunk().await.map_err(|e| transport(side, &e))? {
        len = len.saturating_add(c.len() as u64);
        h.update(&c);
    }
    Ok((len, hex(&h.finalize())))
}

fn sha_outcome(a: (u64, String), b: (u64, String)) -> BodyOutcome {
    BodyOutcome::Sha256 {
        left_len: a.0,
        right_len: b.0,
        left_sha256: a.1,
        right_sha256: b.1,
    }
}

async fn read_capped(side: &str, mut resp: reqwest::Response, cap: usize) -> Result<Bytes, String> {
    let mut buf = Vec::new();
    while let Some(c) = resp.chunk().await.map_err(|e| transport(side, &e))? {
        if buf.len().saturating_add(c.len()) > cap {
            return Err(format!("{side}: body larger than {cap} bytes"));
        }
        buf.extend_from_slice(&c);
    }
    Ok(Bytes::from(buf))
}

async fn read_stream<R: AsyncRead + Unpin>(
    side: &str,
    what: &str,
    r: R,
    cap: usize,
) -> Result<Bytes, String> {
    let mut buf = Vec::new();
    let limit = u64::try_from(cap).unwrap_or(u64::MAX).saturating_add(1);
    r.take(limit)
        .read_to_end(&mut buf)
        .await
        .map_err(|e| format!("{side}: reading CLI {what}: {e}"))?;
    if buf.len() > cap {
        return Err(format!("{side}: CLI {what} larger than {cap} bytes"));
    }
    Ok(Bytes::from(buf))
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(bytes.len().saturating_mul(2));
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_are_validated() {
        assert_eq!(
            Target::parse("http://127.0.0.1:1/jenkins/")
                .unwrap()
                .as_str(),
            "http://127.0.0.1:1/jenkins"
        );
        for bad in [
            "ftp://h/",
            "http://u:p@h/",
            "http://h/?a=1",
            "http://h/#x",
            "not a url",
        ] {
            assert!(Target::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn secrets_are_redacted() {
        let c = Credentials {
            user: "u".into(),
            token: Secret::new("s3cr3t"),
        };
        assert!(!format!("{c:?}").contains("s3cr3t"));
    }

    #[test]
    fn hex_is_lowercase() {
        assert_eq!(hex(&[0x00, 0xab, 0xff]), "00abff");
    }
}

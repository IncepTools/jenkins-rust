//! Requests to a Jenkins controller: build triggers and page reads, with API-token auth and
//! CSRF crumbs.

use std::fmt::Write as _;
use std::time::Duration;

use reqwest::header::{COOKIE, HeaderMap, HeaderValue, SET_COOKIE};

use crate::secret::Credentials;
use crate::stats::Outcome;

/// Client setup errors.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// The HTTP client could not be built.
    #[error("building the HTTP client: {0}")]
    Build(String),
    /// The crumb request failed.
    #[error("fetching the CSRF crumb: {0}")]
    Crumb(String),
}

/// Installs rustls' `ring` provider as the process default. reqwest is built without a
/// provider of its own. Calling it again is harmless.
/// rustls marks `ring` deprecated (no post-quantum key exchange); it is still the provider the
/// workspace uses (see jr-logd's `install_crypto_provider`).
#[allow(deprecated)]
pub fn install_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// Builds an HTTP client with a per-request timeout and no redirects followed (a redirect to
/// a login page must count as an answer, not be hidden).
pub fn http_client(timeout: Duration) -> Result<reqwest::Client, ClientError> {
    install_crypto_provider();
    reqwest::Client::builder()
        .timeout(timeout)
        .connect_timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("jr-bench-driver/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| ClientError::Build(e.to_string()))
}

/// URL path of a job from its full name: `a/b` → `/job/a/job/b`. Each name is
/// percent-encoded.
pub fn job_path(full_name: &str) -> String {
    let mut out = String::new();
    for part in full_name.split('/').filter(|p| !p.is_empty()) {
        out.push_str("/job/");
        out.push_str(&encode_segment(part));
    }
    out
}

/// Percent-encodes everything but RFC 3986 unreserved characters.
pub fn encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            // Writing to a String cannot fail.
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// A Jenkins controller: base URL, optional credentials and the crumb headers.
#[derive(Debug, Clone)]
pub struct Jenkins {
    client: reqwest::Client,
    base: String,
    credentials: Option<Credentials>,
    /// Crumb header and session cookie, when the controller issues crumbs.
    extra: HeaderMap,
}

impl Jenkins {
    /// Connects lazily: nothing is sent until [`Jenkins::fetch_crumb`] or a request.
    pub fn new(client: reqwest::Client, base: &str, credentials: Option<Credentials>) -> Self {
        Self {
            client,
            base: base.trim_end_matches('/').to_owned(),
            credentials,
            extra: HeaderMap::new(),
        }
    }

    fn auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.credentials {
            Some(c) => req.basic_auth(&c.user, Some(c.token.expose())),
            None => req,
        }
    }

    /// Gets a crumb from `/crumbIssuer/api/json` and keeps it, with the session cookie it is
    /// bound to, for every later POST. A 404 means CSRF protection is off: no crumb.
    /// (Requests authenticated with an API token don't need a crumb, but sending one is
    /// harmless and also covers session-based setups.)
    pub async fn fetch_crumb(&mut self) -> Result<bool, ClientError> {
        let url = format!("{}/crumbIssuer/api/json", self.base);
        let resp = self
            .auth(self.client.get(&url))
            .send()
            .await
            .map_err(|e| ClientError::Crumb(e.without_url().to_string()))?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(false);
        }
        if !resp.status().is_success() {
            return Err(ClientError::Crumb(format!("HTTP {}", resp.status())));
        }
        let cookies: Vec<String> = resp
            .headers()
            .get_all(SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .filter_map(|v| v.split(';').next())
            .map(str::to_owned)
            .collect();
        let body = resp
            .bytes()
            .await
            .map_err(|e| ClientError::Crumb(e.without_url().to_string()))?;
        let json: serde_json::Value = serde_json::from_slice(&body)
            .map_err(|e| ClientError::Crumb(format!("bad JSON: {e}")))?;
        let field = json
            .get("crumbRequestField")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| ClientError::Crumb("no crumbRequestField".into()))?;
        let crumb = json
            .get("crumb")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| ClientError::Crumb("no crumb".into()))?;
        let name = reqwest::header::HeaderName::from_bytes(field.as_bytes())
            .map_err(|_| ClientError::Crumb("invalid crumb field name".into()))?;
        let value = HeaderValue::from_str(crumb)
            .map_err(|_| ClientError::Crumb("invalid crumb value".into()))?;
        self.extra.insert(name, value);
        if !cookies.is_empty() {
            let value = HeaderValue::from_str(&cookies.join("; "))
                .map_err(|_| ClientError::Crumb("invalid session cookie".into()))?;
            self.extra.insert(COOKIE, value);
        }
        Ok(true)
    }

    /// Triggers a build of `job` (full name): `POST /job/.../build?delay=0sec`. Jenkins
    /// answers 201 with the queue item in `Location`.
    pub async fn trigger(&self, job: &str) -> Outcome {
        let url = format!("{}{}/build?delay=0sec", self.base, job_path(job));
        let req = self.auth(self.client.post(url)).headers(self.extra.clone());
        outcome(req.send().await).await
    }

    /// Reads a page or API path (`/job/x/api/json?tree=...`), discarding the body.
    pub async fn get(&self, path: &str) -> Outcome {
        let sep = if path.starts_with('/') { "" } else { "/" };
        let url = format!("{}{sep}{path}", self.base);
        outcome(self.auth(self.client.get(url)).send().await).await
    }
}

/// Turns a response into an outcome, reading the body so the full transfer is timed.
pub async fn outcome(result: Result<reqwest::Response, reqwest::Error>) -> Outcome {
    match result {
        Ok(resp) => {
            let status = resp.status();
            let body = resp.bytes().await;
            if body.is_err() {
                return Outcome::Transport("body");
            }
            if status.is_success() || status.is_redirection() {
                Outcome::Ok(status.as_u16())
            } else {
                Outcome::Status(status.as_u16())
            }
        }
        Err(e) if e.is_timeout() => Outcome::Transport("timeout"),
        Err(e) if e.is_connect() => Outcome::Transport("connect"),
        Err(_) => Outcome::Transport("request"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_paths() {
        assert_eq!(
            job_path("folder-0001/job-00002"),
            "/job/folder-0001/job/job-00002"
        );
        assert_eq!(job_path("my job/ü"), "/job/my%20job/job/%C3%BC");
        assert_eq!(job_path(""), "");
    }
}

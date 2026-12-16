//! Secrets read from the environment. They are never printed: `Debug` shows `<redacted>`,
//! and they are not part of any report.

use std::fmt;

/// Env var with the Jenkins user name for API-token auth.
pub const ENV_USER: &str = "JR_BENCH_JENKINS_USER";
/// Env var with the Jenkins API token.
pub const ENV_TOKEN: &str = "JR_BENCH_JENKINS_TOKEN";
/// Env var with the webhook secret for `X-Hub-Signature-256`.
pub const ENV_WEBHOOK_SECRET: &str = "JR_BENCH_WEBHOOK_SECRET";

/// A secret string.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    /// Wraps a value.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Reads an env var; `None` when it is unset or empty.
    pub fn from_env(name: &str) -> Option<Self> {
        std::env::var(name).ok().filter(|v| !v.is_empty()).map(Self)
    }

    /// The value, for building a request.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

/// Jenkins user and API token.
#[derive(Debug, Clone)]
pub struct Credentials {
    /// User name.
    pub user: String,
    /// API token.
    pub token: Secret,
}

/// Reads [`ENV_USER`] and [`ENV_TOKEN`]: both or neither.
pub fn credentials_from_env() -> Result<Option<Credentials>, String> {
    let user = std::env::var(ENV_USER).ok().filter(|v| !v.is_empty());
    let token = Secret::from_env(ENV_TOKEN);
    match (user, token) {
        (Some(user), Some(token)) => Ok(Some(Credentials { user, token })),
        (None, None) => Ok(None),
        _ => Err(format!("set both {ENV_USER} and {ENV_TOKEN}, or neither")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_is_redacted() {
        let c = Credentials {
            user: "u".into(),
            token: Secret::new("s3cr3t-value"),
        };
        let shown = format!("{c:?}");
        assert!(!shown.contains("s3cr3t-value"));
        assert!(shown.contains("<redacted>"));
    }
}

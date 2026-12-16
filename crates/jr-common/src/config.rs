//! Loading service configuration from TOML files.
//!
//! Every service defines its own configuration struct with `#[serde(default)]` so that an
//! empty or missing file gives a working default. Unknown keys are rejected by
//! `#[serde(deny_unknown_fields)]` on the service's struct, so typos fail loudly at start-up.

use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;

/// Errors raised while loading configuration.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The file could not be read.
    #[error("cannot read config file {path}: {source}")]
    Read {
        /// File that failed.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// The file is not valid TOML for this service.
    #[error("invalid config file {path}: {source}")]
    Parse {
        /// File that failed.
        path: PathBuf,
        /// Underlying parse error.
        #[source]
        source: toml::de::Error,
    },
}

/// Loads `T` from a TOML file, or returns `T::default()` when `path` is `None`.
pub fn load_config<T>(path: Option<&Path>) -> Result<T, ConfigError>
where
    T: DeserializeOwned + Default,
{
    let Some(path) = path else {
        return Ok(T::default());
    };
    let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    toml::from_str(&text).map_err(|source| ConfigError::Parse {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use std::io::Write;

    #[derive(Debug, Default, Deserialize, PartialEq)]
    #[serde(default, deny_unknown_fields)]
    struct Sample {
        name: String,
        port: u16,
    }

    #[test]
    fn missing_path_gives_default() {
        let cfg: Sample = load_config(None).unwrap();
        assert_eq!(cfg, Sample::default());
    }

    #[test]
    fn reads_values_and_keeps_defaults() {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        writeln!(f, "port = 8080").unwrap();
        let cfg: Sample = load_config(Some(f.path())).unwrap();
        assert_eq!(
            cfg,
            Sample {
                name: String::new(),
                port: 8080
            }
        );
    }

    #[test]
    fn unknown_key_is_an_error() {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        writeln!(f, "prot = 8080").unwrap();
        let err = load_config::<Sample>(Some(f.path())).unwrap_err();
        assert!(matches!(err, ConfigError::Parse { .. }));
    }

    #[test]
    fn unreadable_file_is_an_error() {
        let err = load_config::<Sample>(Some(Path::new("/nonexistent/jr.toml"))).unwrap_err();
        assert!(matches!(err, ConfigError::Read { .. }));
    }
}

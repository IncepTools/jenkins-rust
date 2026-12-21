//! What to generate: presets from docs/06 §6.2 and per-field overrides.

use std::fmt;
use std::str::FromStr;

/// KiB in bytes.
const KIB: u64 = 1024;
/// MiB in bytes.
const MIB: u64 = 1024 * KIB;

/// The shape of console log lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogShape {
    /// Plain text only: no escape sequences.
    Plain,
    /// Plain text with ANSI colour codes on some lines (as from the `AnsiColor` plugin or tools
    /// that colour their output).
    Ansi,
    /// ANSI colour plus hidden console notes (`ESC[8mha:...ESC[0m`) and `[Pipeline]` step
    /// lines in Pipeline builds, the way Pipeline writes its logs. The notes are well-formed
    /// but carry a MAC that doesn't verify, so Jenkins drops them cheaply (see [`crate::logs`]).
    Pipeline,
}

impl FromStr for LogShape {
    type Err = SpecError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "plain" => Ok(Self::Plain),
            "ansi" => Ok(Self::Ansi),
            "pipeline" => Ok(Self::Pipeline),
            other => Err(SpecError::Unknown("log shape", other.to_owned())),
        }
    }
}

impl fmt::Display for LogShape {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Plain => "plain",
            Self::Ansi => "ansi",
            Self::Pipeline => "pipeline",
        })
    }
}

/// Size presets. `S`, `M` and `L` are the sizes in docs/06 §6.2; `Tiny` is for tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    /// A few jobs and builds, a few KiB: tests and smoke runs.
    Tiny,
    /// Size S.
    Small,
    /// Size M.
    Medium,
    /// Size L.
    Large,
}

impl FromStr for Preset {
    type Err = SpecError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "tiny" => Ok(Self::Tiny),
            "s" | "small" => Ok(Self::Small),
            "m" | "medium" => Ok(Self::Medium),
            "l" | "large" => Ok(Self::Large),
            other => Err(SpecError::Unknown("preset", other.to_owned())),
        }
    }
}

/// Invalid generator input.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SpecError {
    /// An unknown name for an enumerated option.
    #[error("unknown {0} {1:?}")]
    Unknown(&'static str, String),
    /// A value outside its allowed range.
    #[error("{0}")]
    OutOfRange(String),
}

/// Everything that decides the generated `JENKINS_HOME`, together with the seed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    /// Number of jobs (Pipeline and freestyle).
    pub jobs: u32,
    /// Number of folders (`CloudBees` Folders plugin), nested up to `max_folder_depth`.
    pub folders: u32,
    /// Deepest folder nesting; 1 means folders only at the top level.
    pub max_folder_depth: u32,
    /// Builds kept per job.
    pub builds_per_job: u32,
    /// Average console log size in bytes; each build varies between 50% and 150%.
    pub avg_log_bytes: u64,
    /// Log line shape.
    pub log_shape: LogShape,
    /// Archived artifacts per build.
    pub artifacts_per_build: u32,
    /// Size of each artifact in bytes.
    pub artifact_bytes: u64,
    /// Fingerprint records under `fingerprints/`.
    pub fingerprints: u64,
    /// Share of Pipeline jobs in percent; the rest are freestyle.
    pub pipeline_percent: u8,
}

impl Spec {
    /// The values of a preset.
    pub fn preset(preset: Preset) -> Self {
        let base = Self {
            jobs: 0,
            folders: 0,
            max_folder_depth: 3,
            builds_per_job: 0,
            avg_log_bytes: 0,
            log_shape: LogShape::Pipeline,
            artifacts_per_build: 0,
            artifact_bytes: 0,
            fingerprints: 0,
            // docs/06 §6.2 asks for 60% Pipeline, 20% multibranch, 20% freestyle. Multibranch
            // projects are not generated yet (they need branch-api's layout and an SCM source),
            // so their share goes to Pipeline.
            pipeline_percent: 80,
        };
        match preset {
            Preset::Tiny => Self {
                jobs: 4,
                folders: 2,
                builds_per_job: 2,
                avg_log_bytes: 2 * KIB,
                artifacts_per_build: 1,
                artifact_bytes: KIB,
                fingerprints: 5,
                ..base
            },
            Preset::Small => Self {
                jobs: 200,
                folders: 20,
                builds_per_job: 50,
                avg_log_bytes: 200 * KIB,
                artifacts_per_build: 2,
                artifact_bytes: MIB,
                fingerprints: 10_000,
                ..base
            },
            Preset::Medium => Self {
                jobs: 2_000,
                folders: 200,
                builds_per_job: 200,
                avg_log_bytes: MIB,
                artifacts_per_build: 5,
                artifact_bytes: 5 * MIB,
                fingerprints: 500_000,
                ..base
            },
            Preset::Large => Self {
                jobs: 10_000,
                folders: 1_000,
                builds_per_job: 500,
                avg_log_bytes: 5 * MIB,
                artifacts_per_build: 10,
                artifact_bytes: 20 * MIB,
                fingerprints: 5_000_000,
                ..base
            },
        }
    }

    /// Checks the values that would make generation fail or loop.
    pub fn validate(&self) -> Result<(), SpecError> {
        if self.pipeline_percent > 100 {
            return Err(SpecError::OutOfRange(
                "pipeline percent must be 0..=100".to_owned(),
            ));
        }
        if self.folders > 0 && self.max_folder_depth == 0 {
            return Err(SpecError::OutOfRange(
                "max folder depth must be at least 1 when folders are generated".to_owned(),
            ));
        }
        if self.builds_per_job >= i32::MAX as u32 {
            // Jenkins stores build numbers as `int`.
            return Err(SpecError::OutOfRange("too many builds per job".to_owned()));
        }
        Ok(())
    }

    /// Rough number of bytes the generation writes: logs and artifacts dominate.
    pub fn estimated_bytes(&self) -> u128 {
        let builds = u128::from(self.jobs) * u128::from(self.builds_per_job);
        let per_build = u128::from(self.avg_log_bytes)
            + u128::from(self.artifacts_per_build) * u128::from(self.artifact_bytes)
            + 2048;
        builds * per_build + u128::from(self.fingerprints) * 400
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_match_docs_06() {
        let s = Spec::preset(Preset::Small);
        assert_eq!((s.jobs, s.folders, s.builds_per_job), (200, 20, 50));
        assert_eq!(s.avg_log_bytes, 200 * KIB);
        assert_eq!((s.artifacts_per_build, s.artifact_bytes), (2, MIB));
        assert_eq!(s.fingerprints, 10_000);

        let m = Spec::preset(Preset::Medium);
        assert_eq!((m.jobs, m.folders, m.builds_per_job), (2_000, 200, 200));
        assert_eq!(m.avg_log_bytes, MIB);
        assert_eq!((m.artifacts_per_build, m.artifact_bytes), (5, 5 * MIB));
        assert_eq!(m.fingerprints, 500_000);

        let l = Spec::preset(Preset::Large);
        assert_eq!((l.jobs, l.folders, l.builds_per_job), (10_000, 1_000, 500));
        assert_eq!(l.avg_log_bytes, 5 * MIB);
        assert_eq!((l.artifacts_per_build, l.artifact_bytes), (10, 20 * MIB));
        assert_eq!(l.fingerprints, 5_000_000);
    }

    #[test]
    fn names_parse() {
        assert_eq!("S".parse::<Preset>(), Ok(Preset::Small));
        assert_eq!("large".parse::<Preset>(), Ok(Preset::Large));
        assert!("xl".parse::<Preset>().is_err());
        assert_eq!("ansi".parse::<LogShape>(), Ok(LogShape::Ansi));
        assert!("html".parse::<LogShape>().is_err());
    }

    #[test]
    fn validate_rejects_bad_values() {
        let mut s = Spec::preset(Preset::Tiny);
        assert!(s.validate().is_ok());
        s.pipeline_percent = 101;
        assert!(s.validate().is_err());
        let mut s = Spec::preset(Preset::Tiny);
        s.max_folder_depth = 0;
        assert!(s.validate().is_err());
    }
}

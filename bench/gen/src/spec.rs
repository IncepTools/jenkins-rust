//! What to generate: presets from docs/06 §6.2 and per-field overrides.
//!
//! S is unchanged since the Phase 0 baseline, so its reports stay comparable. M and L were
//! redefined on 2026-12-23 to fit the benchmark machine's disk: they scale the counts that load
//! the controller (jobs, folders, build records, fingerprints, artifacts) and keep full-size
//! logs and artifacts only on each job's newest builds. [`crate::size`] estimates the bytes and
//! inodes a spec writes, and [`Preset::disk_budget`] is the limit each preset is tested against.

use std::fmt;
use std::str::FromStr;

/// KiB in bytes.
const KIB: u64 = 1024;
/// MiB in bytes.
const MIB: u64 = 1024 * KIB;
/// GiB in bytes.
const GIB: u64 = 1024 * MIB;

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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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

impl Preset {
    /// Every preset, smallest first.
    pub const ALL: [Self; 4] = [Self::Tiny, Self::Small, Self::Medium, Self::Large];

    /// Most on-disk bytes the generated `JENKINS_HOME` may take, as [`crate::size`] estimates
    /// them (4 KiB blocks), or `None` when the preset has no budget.
    ///
    /// The benchmark machine has a 150 GB disk with about 78 GB free. M and L must each fit
    /// beside the S home (about 22 GB), the plugins and B4's 10.5 GiB of archives per run, so M
    /// gets 40 GiB and L 56 GiB. S has no budget: it is kept as it was for comparable reports.
    pub fn disk_budget(self) -> Option<u64> {
        match self {
            Self::Tiny => Some(MIB),
            Self::Small => None,
            Self::Medium => Some(40 * GIB),
            Self::Large => Some(56 * GIB),
        }
    }

    /// Most files and directories (inodes) the generated home may use, or `None` when the
    /// preset has no budget. An ext4 file system made with default options has one inode per
    /// 16 KiB, about 9.2 million on a 150 GB disk (an estimate: the benchmark VM's file system
    /// options were not recorded); L takes at most about half of them.
    pub fn inode_budget(self) -> Option<u64> {
        match self {
            Self::Tiny => Some(1_000),
            Self::Small => None,
            Self::Medium => Some(3_000_000),
            Self::Large => Some(5_000_000),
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
    /// Average console log size in bytes of a job's newest builds (see `full_log_builds`); each
    /// build varies between 50% and 150%.
    pub avg_log_bytes: u64,
    /// How many of each job's newest builds get `avg_log_bytes` logs; `None` means every build.
    /// Older builds get `old_log_bytes` logs. A budget rule of the generator, not a Jenkins
    /// feature: Jenkins never shortens a stored log.
    pub full_log_builds: Option<u32>,
    /// Average console log size in bytes of the builds older than `full_log_builds`; each build
    /// varies between 50% and 150%.
    pub old_log_bytes: u64,
    /// Log line shape.
    pub log_shape: LogShape,
    /// Archived artifacts per build.
    pub artifacts_per_build: u32,
    /// Size of each artifact in bytes.
    pub artifact_bytes: u64,
    /// How many of each job's newest builds keep their artifacts; `None` means every build.
    /// Older builds have none, as if a `LogRotator` with `artifactNumToKeep` had run (the job
    /// config doesn't carry one, so Jenkins deletes nothing during a benchmark).
    pub artifact_builds: Option<u32>,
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
            full_log_builds: None,
            old_log_bytes: 0,
            log_shape: LogShape::Pipeline,
            artifacts_per_build: 0,
            artifact_bytes: 0,
            artifact_builds: None,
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
            // M and L: docs/06 §6.2 gives the evidence for each number.
            Preset::Medium => Self {
                jobs: 2_000,
                folders: 200,
                builds_per_job: 150,
                avg_log_bytes: MIB,
                full_log_builds: Some(5),
                old_log_bytes: 2 * KIB,
                artifacts_per_build: 5,
                artifact_bytes: 256 * KIB,
                artifact_builds: Some(5),
                fingerprints: 500_000,
                ..base
            },
            Preset::Large => Self {
                jobs: 10_000,
                folders: 1_000,
                builds_per_job: 60,
                avg_log_bytes: 2 * MIB,
                full_log_builds: Some(1),
                old_log_bytes: 2 * KIB,
                artifacts_per_build: 10,
                artifact_bytes: 64 * KIB,
                artifact_builds: Some(2),
                fingerprints: 1_000_000,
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

    /// Whether build `number` (1-based) of a job gets a full-size log.
    pub fn has_full_log(&self, number: u32) -> bool {
        newest(number, self.builds_per_job, self.full_log_builds)
    }

    /// Whether build `number` (1-based) of a job keeps its artifacts.
    pub fn keeps_artifacts(&self, number: u32) -> bool {
        newest(number, self.builds_per_job, self.artifact_builds)
    }

    /// Builds per job with a full-size log.
    pub fn full_log_builds_per_job(&self) -> u32 {
        self.full_log_builds
            .map_or(self.builds_per_job, |n| n.min(self.builds_per_job))
    }

    /// Builds per job that keep their artifacts.
    pub fn artifact_builds_per_job(&self) -> u32 {
        self.artifact_builds
            .map_or(self.builds_per_job, |n| n.min(self.builds_per_job))
    }
}

/// Whether `number` is among the newest `keep` of `builds` (all of them when `keep` is `None`).
fn newest(number: u32, builds: u32, keep: Option<u32>) -> bool {
    keep.is_none_or(|k| number > builds.saturating_sub(k))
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

        // S is the Phase 0 baseline: every build keeps a full log and its artifacts.
        assert_eq!((s.full_log_builds, s.artifact_builds), (None, None));

        let m = Spec::preset(Preset::Medium);
        assert_eq!((m.jobs, m.folders, m.builds_per_job), (2_000, 200, 150));
        assert_eq!((m.avg_log_bytes, m.full_log_builds), (MIB, Some(5)));
        assert_eq!(m.old_log_bytes, 2 * KIB);
        assert_eq!((m.artifacts_per_build, m.artifact_bytes), (5, 256 * KIB));
        assert_eq!(m.artifact_builds, Some(5));
        assert_eq!(m.fingerprints, 500_000);

        let l = Spec::preset(Preset::Large);
        assert_eq!((l.jobs, l.folders, l.builds_per_job), (10_000, 1_000, 60));
        assert_eq!((l.avg_log_bytes, l.full_log_builds), (2 * MIB, Some(1)));
        assert_eq!(l.old_log_bytes, 2 * KIB);
        assert_eq!((l.artifacts_per_build, l.artifact_bytes), (10, 64 * KIB));
        assert_eq!(l.artifact_builds, Some(2));
        assert_eq!(l.fingerprints, 1_000_000);
    }

    #[test]
    fn newest_builds_get_full_logs_and_artifacts() {
        let mut s = Spec::preset(Preset::Tiny);
        s.builds_per_job = 10;
        assert!((1..=10).all(|n| s.has_full_log(n) && s.keeps_artifacts(n)));
        s.full_log_builds = Some(3);
        s.artifact_builds = Some(0);
        let full: Vec<u32> = (1..=10).filter(|&n| s.has_full_log(n)).collect();
        assert_eq!(full, [8, 9, 10]);
        assert!((1..=10).all(|n| !s.keeps_artifacts(n)));
        assert_eq!(
            (s.full_log_builds_per_job(), s.artifact_builds_per_job()),
            (3, 0)
        );
        // More than there are builds: all of them.
        s.full_log_builds = Some(50);
        assert!((1..=10).all(|n| s.has_full_log(n)));
        assert_eq!(s.full_log_builds_per_job(), 10);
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

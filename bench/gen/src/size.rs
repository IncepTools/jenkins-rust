//! A cheap estimate of what a [`Spec`] writes: files, directories, bytes and disk use.
//!
//! The estimate is computed from the spec alone, without writing anything, so a preset can be
//! checked against its budget ([`crate::Preset::disk_budget`]) in a unit test. The integration
//! tests compare it with a real, scaled-down generation.
//!
//! **Disk model.** Every file takes its length rounded up to a whole [`BLOCK`], and every
//! directory one block. That is how ext4 with 4 KiB blocks and no inline data stores small files
//! and directories (the default for a new ext4 file system). Large directories take more
//! than one block and the file system has its own overhead, so the budgets leave a margin. The
//! model is an estimate, not a measurement of a particular file system.
//!
//! The sizes of the small XML files are averages of what the generator writes, rounded up; they
//! only matter for `bytes`, because each of those files fits in one block.

use crate::spec::{LogShape, Spec};

/// File system block size assumed by the disk model (ext4's default).
pub const BLOCK: u64 = 4096;

/// Apparent sizes of the small files, in bytes.
const FOLDER_CONFIG: u64 = 225;
const PIPELINE_CONFIG: u64 = 500;
const FREESTYLE_CONFIG: u64 = 1_050;
const PIPELINE_BUILD_XML: u64 = 1_290;
const FREESTYLE_BUILD_XML: u64 = 700;
const LOG_INDEX: u64 = 14;
const FLOW_NODE_STORE: u64 = 3_820;
const FINGERPRINT: u64 = 560;

/// Pipeline log framing: the `[Pipeline]` lines before the `sh` output (with their console
/// notes), the lines after it, and the extra lines when the build archives. See
/// `generate::write_build`.
const PIPELINE_HEAD: u64 = 911;
const PIPELINE_TAIL: u64 = 693;
const PIPELINE_ARCHIVE_TAIL: u64 = 253;
/// Bytes of one console note in the `pipeline` shape, on average (preamble, 148 to 240
/// base64 characters, postamble).
const NOTE: u64 = 205;
/// Number of console notes in a Pipeline log, without and with the archive step.
const PIPELINE_NOTES: u64 = 7;
/// Freestyle log framing before and after the build tool's output.
const FREESTYLE_HEAD: u64 = 160;
const FREESTYLE_TAIL: u64 = 38;
/// The body stops at the first line that reaches the target: about half a line past it.
const OVERSHOOT: u64 = 30;
/// Where the body stops, relative to the target, for Pipeline and freestyle logs.
const PIPELINE_BODY_SLACK: u64 = 300;
const FREESTYLE_BODY_SLACK: u64 = 100;
/// Number of points sampled from a log size's 50%..150% range.
const LOG_SAMPLES: u64 = 32;

/// What a spec writes, estimated. See the module docs for the disk model.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SizeEstimate {
    /// Regular files.
    pub files: u64,
    /// Directories, including the output directory itself.
    pub dirs: u64,
    /// Sum of file lengths.
    pub bytes: u64,
    /// Bytes on disk: files rounded up to whole blocks, plus one block per directory.
    pub disk_bytes: u64,
}

impl SizeEstimate {
    /// Files plus directories: the inodes the home needs.
    pub fn inodes(&self) -> u64 {
        self.files.saturating_add(self.dirs)
    }

    fn add(&mut self, count: u64, len: u64) {
        self.files = self.files.saturating_add(count);
        self.bytes = self.bytes.saturating_add(count.saturating_mul(len));
        self.disk_bytes = self
            .disk_bytes
            .saturating_add(count.saturating_mul(blocks(len)));
    }

    fn add_dirs(&mut self, count: u64) {
        self.dirs = self.dirs.saturating_add(count);
        self.disk_bytes = self.disk_bytes.saturating_add(count.saturating_mul(BLOCK));
    }

    /// Adds `count` logs whose target size is uniform in 50%..150% of `avg`.
    fn add_logs(&mut self, count: u64, avg: u64, pipeline: bool, shape: LogShape, archive: bool) {
        if count == 0 {
            return;
        }
        let (mut bytes, mut disk) = (0u64, 0u64);
        for i in 0..LOG_SAMPLES {
            // The generator draws `avg / 2 + below(avg + 1)`; sample the middle of each slice.
            let target = avg / 2 + avg.saturating_mul(2 * i + 1) / (2 * LOG_SAMPLES);
            let len = log_len(target, pipeline, shape, archive);
            bytes = bytes.saturating_add(len);
            disk = disk.saturating_add(blocks(len));
        }
        self.files = self.files.saturating_add(count);
        self.bytes = self
            .bytes
            .saturating_add(count.saturating_mul(bytes) / LOG_SAMPLES);
        self.disk_bytes = self
            .disk_bytes
            .saturating_add(count.saturating_mul(disk) / LOG_SAMPLES);
    }
}

/// Bytes on disk of a file of `len` bytes: whole blocks; an empty file takes none.
pub fn blocks(len: u64) -> u64 {
    len.div_ceil(BLOCK).saturating_mul(BLOCK)
}

/// Expected log length for a target size (see `generate::write_build`).
fn log_len(target: u64, pipeline: bool, shape: LogShape, archive: bool) -> u64 {
    // Without console notes (`plain`, `ansi`), the Pipeline framing is shorter by the notes.
    let notes = if shape == LogShape::Pipeline {
        0
    } else {
        NOTE * (PIPELINE_NOTES + u64::from(archive))
    };
    if pipeline {
        let tail = PIPELINE_TAIL + if archive { PIPELINE_ARCHIVE_TAIL } else { 0 };
        (target
            .saturating_sub(PIPELINE_BODY_SLACK)
            .max(PIPELINE_HEAD)
            + OVERSHOOT
            + tail)
            .saturating_sub(notes)
    } else {
        let tail = FREESTYLE_TAIL - if archive { 0 } else { 20 };
        target
            .saturating_sub(FREESTYLE_BODY_SLACK)
            .max(FREESTYLE_HEAD)
            + OVERSHOOT
            + tail
    }
}

/// Expected number of distinct values among `n` uniform draws from `buckets` values.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)] // An estimate: the counts are far below 2^52, and the result is in 0..=buckets.
fn distinct(n: u64, buckets: u64) -> u64 {
    if n == 0 || buckets == 0 {
        return 0;
    }
    let b = buckets as f64;
    (b * (1.0 - (-(n as f64) / b).exp())).round() as u64
}

/// Estimates what `generate(spec, ..)` writes. The Pipeline/freestyle split is random per job,
/// so it is taken at its expected value; everything else follows the generator's structure.
pub fn estimate(spec: &Spec) -> SizeEstimate {
    let mut e = SizeEstimate::default();
    let jobs = u64::from(spec.jobs);
    let folders = u64::from(spec.folders);
    let pipeline_jobs = jobs * u64::from(spec.pipeline_percent.min(100)) / 100;
    let freestyle_jobs = jobs - pipeline_jobs;
    let archive = spec.artifacts_per_build > 0;

    // The output directory, and `jobs/` when there is any item.
    e.add_dirs(1 + u64::from(jobs + folders > 0));
    // Each folder: its directory, `config.xml`, and `jobs/` (assumed to hold a child).
    e.add_dirs(2 * folders);
    e.add(folders, FOLDER_CONFIG);

    // Each job: its directory and `builds/`, `config.xml` and `nextBuildNumber`.
    let next = u64::try_from(spec.builds_per_job.saturating_add(1).to_string().len() + 1)
        .unwrap_or(u64::MAX);
    e.add_dirs(2 * jobs);
    e.add(pipeline_jobs, PIPELINE_CONFIG);
    e.add(freestyle_jobs, FREESTYLE_CONFIG);
    e.add(jobs, next);

    let builds = u64::from(spec.builds_per_job);
    let full = u64::from(spec.full_log_builds_per_job());
    for (count, pipeline) in [(pipeline_jobs, true), (freestyle_jobs, false)] {
        let runs = count * builds;
        // `builds/<n>/`, plus `workflow-completed/` for Pipeline.
        e.add_dirs(runs * if pipeline { 2 } else { 1 });
        if pipeline {
            e.add(runs, PIPELINE_BUILD_XML);
            e.add(runs, LOG_INDEX);
            e.add(runs, FLOW_NODE_STORE);
        } else {
            e.add(runs, FREESTYLE_BUILD_XML);
        }
        let shape = spec.log_shape;
        e.add_logs(count * full, spec.avg_log_bytes, pipeline, shape, archive);
        e.add_logs(
            count * (builds - full),
            spec.old_log_bytes,
            pipeline,
            shape,
            archive,
        );
    }

    // `archive/target/artifact-<k>.bin` on the builds that keep artifacts.
    if archive {
        let keeping = jobs * u64::from(spec.artifact_builds_per_job());
        e.add_dirs(2 * keeping);
        e.add(
            keeping * u64::from(spec.artifacts_per_build),
            spec.artifact_bytes,
        );
    }

    // `fingerprints/xx/yy/<rest>.xml`, written only when there are builds to point at.
    if jobs > 0 && builds > 0 && spec.fingerprints > 0 {
        let n = spec.fingerprints;
        e.add_dirs(1 + distinct(n, 256) + distinct(n, 65_536));
        e.add(n, FINGERPRINT);
    }
    e
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::Preset;

    #[test]
    fn blocks_round_up() {
        assert_eq!(blocks(0), 0);
        assert_eq!(blocks(1), BLOCK);
        assert_eq!(blocks(BLOCK), BLOCK);
        assert_eq!(blocks(BLOCK + 1), 2 * BLOCK);
    }

    #[test]
    fn distinct_is_bounded() {
        assert_eq!(distinct(0, 256), 0);
        assert_eq!(distinct(1, 256), 1);
        assert_eq!(distinct(10_000_000, 256), 256);
    }

    #[test]
    fn every_budgeted_preset_fits() {
        for preset in Preset::ALL {
            let e = estimate(&Spec::preset(preset));
            if let Some(budget) = preset.disk_budget() {
                assert!(e.disk_bytes <= budget, "{preset:?}: {e:?} > {budget}");
            }
            if let Some(budget) = preset.inode_budget() {
                assert!(e.inodes() <= budget, "{preset:?}: {e:?} > {budget}");
            }
        }
    }

    #[test]
    fn larger_presets_stress_more() {
        let [_, s, m, l] = Preset::ALL.map(Spec::preset);
        let builds = |x: &Spec| u64::from(x.jobs) * u64::from(x.builds_per_job);
        let artifacts = |x: &Spec| {
            u64::from(x.jobs)
                * u64::from(x.artifact_builds_per_job())
                * u64::from(x.artifacts_per_build)
        };
        for (small, big) in [(&s, &m), (&m, &l)] {
            assert!(big.jobs > small.jobs);
            assert!(big.folders > small.folders);
            assert!(builds(big) > builds(small));
            assert!(artifacts(big) > artifacts(small));
            assert!(big.fingerprints > small.fingerprints);
            assert!(estimate(big).inodes() > estimate(small).inodes());
        }
    }
}

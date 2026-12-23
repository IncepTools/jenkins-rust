//! `jr-bench-gen`: writes a synthetic `JENKINS_HOME`. See `bench/README.md`.

use std::io::Write as _;
use std::path::PathBuf;

use anyhow::Context as _;
use clap::Parser;
use jr_bench_gen::{LogShape, Preset, Spec, estimate, generate};

/// Writes a deterministic, synthetic `JENKINS_HOME` in the stock on-disk formats.
#[derive(Debug, Parser)]
#[command(version)]
struct Args {
    /// Output directory; must be missing or empty.
    #[arg(long)]
    out: PathBuf,
    /// Size preset: tiny, s, m or l (docs/06 §6.2).
    #[arg(long, default_value = "tiny")]
    preset: Preset,
    /// Seed. The same seed and options give byte-identical output.
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Override: number of jobs.
    #[arg(long)]
    jobs: Option<u32>,
    /// Override: number of folders.
    #[arg(long)]
    folders: Option<u32>,
    /// Override: deepest folder nesting.
    #[arg(long)]
    max_folder_depth: Option<u32>,
    /// Override: builds per job.
    #[arg(long)]
    builds: Option<u32>,
    /// Override: average log size in bytes of each job's newest builds.
    #[arg(long)]
    log_bytes: Option<u64>,
    /// Override: how many of each job's newest builds get `--log-bytes` logs (the rest get
    /// `--old-log-bytes`). A value at or above `--builds` means every build.
    #[arg(long)]
    full_log_builds: Option<u32>,
    /// Override: average log size in bytes of the older builds.
    #[arg(long)]
    old_log_bytes: Option<u64>,
    /// Override: log line shape: plain, ansi or pipeline.
    #[arg(long)]
    log_shape: Option<LogShape>,
    /// Override: artifacts per build.
    #[arg(long)]
    artifacts: Option<u32>,
    /// Override: bytes per artifact.
    #[arg(long)]
    artifact_bytes: Option<u64>,
    /// Override: how many of each job's newest builds keep artifacts. A value at or above
    /// `--builds` means every build.
    #[arg(long)]
    artifact_builds: Option<u32>,
    /// Override: fingerprint records.
    #[arg(long)]
    fingerprints: Option<u64>,
    /// Override: share of Pipeline jobs in percent (the rest are freestyle).
    #[arg(long)]
    pipeline_percent: Option<u8>,
    /// Print the resolved spec and estimated size, write nothing.
    #[arg(long)]
    dry_run: bool,
}

impl Args {
    fn spec(&self) -> Spec {
        let mut s = Spec::preset(self.preset);
        s.jobs = self.jobs.unwrap_or(s.jobs);
        s.folders = self.folders.unwrap_or(s.folders);
        s.max_folder_depth = self.max_folder_depth.unwrap_or(s.max_folder_depth);
        s.builds_per_job = self.builds.unwrap_or(s.builds_per_job);
        s.avg_log_bytes = self.log_bytes.unwrap_or(s.avg_log_bytes);
        s.full_log_builds = self.full_log_builds.or(s.full_log_builds);
        s.old_log_bytes = self.old_log_bytes.unwrap_or(s.old_log_bytes);
        s.log_shape = self.log_shape.unwrap_or(s.log_shape);
        s.artifacts_per_build = self.artifacts.unwrap_or(s.artifacts_per_build);
        s.artifact_bytes = self.artifact_bytes.unwrap_or(s.artifact_bytes);
        s.artifact_builds = self.artifact_builds.or(s.artifact_builds);
        s.fingerprints = self.fingerprints.unwrap_or(s.fingerprints);
        s.pipeline_percent = self.pipeline_percent.unwrap_or(s.pipeline_percent);
        s
    }
}

fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let spec = args.spec();
    spec.validate()?;
    let mut out = std::io::stdout().lock();
    let size = estimate(&spec);
    #[allow(clippy::cast_precision_loss)] // An estimate for humans.
    let gib = |b: u64| b as f64 / f64::from(1u32 << 30);
    writeln!(out, "spec: {spec:?}, seed {}", args.seed)?;
    writeln!(
        out,
        "estimate: {:.2} GiB in files, {:.2} GiB on disk (4 KiB blocks), {} files, {} directories",
        gib(size.bytes),
        gib(size.disk_bytes),
        size.files,
        size.dirs
    )?;
    if let (Some(disk), Some(inodes)) = (args.preset.disk_budget(), args.preset.inode_budget()) {
        writeln!(
            out,
            "preset budget: {:.2} GiB on disk, {inodes} inodes{}",
            gib(disk),
            if size.disk_bytes > disk || size.inodes() > inodes {
                " (EXCEEDED by the overrides)"
            } else {
                ""
            }
        )?;
    }
    if args.dry_run {
        return Ok(());
    }
    let summary = generate(&spec, args.seed, &args.out)
        .with_context(|| format!("generating into {}", args.out.display()))?;
    writeln!(out, "wrote {summary:?}")?;
    Ok(())
}

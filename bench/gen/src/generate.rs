//! Walks the spec and writes the `JENKINS_HOME`.

use std::fs;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

use crate::formats::{self, BuildInfo, Cause, FingerprintInfo};
use crate::logs::Log;
use crate::rng::Rng;
use crate::spec::{Spec, SpecError};

/// 2026-01-01T00:00:00Z in ms: the generated history starts here, so output never depends on
/// the clock.
pub const EPOCH_MS: u64 = 1_767_225_600_000;
/// Stage name in every Pipeline build.
const STAGE: &str = "Build";
/// Shell command of every job.
const COMMAND: &str = "make all";
/// Archive pattern used by jobs that archive artifacts.
const ARCHIVE_GLOB: &str = "target/*.bin";

/// Generation failures.
#[derive(Debug, thiserror::Error)]
pub enum GenError {
    /// The spec is invalid.
    #[error(transparent)]
    Spec(#[from] SpecError),
    /// The output directory exists and is not empty.
    #[error("output directory {0} is not empty")]
    NotEmpty(PathBuf),
    /// A file could not be written.
    #[error("writing {path}: {source}")]
    Io {
        /// The file or directory.
        path: PathBuf,
        /// The error.
        source: io::Error,
    },
}

/// Counts of what was written.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Summary {
    /// Folders.
    pub folders: u64,
    /// Pipeline jobs.
    pub pipeline_jobs: u64,
    /// Freestyle jobs.
    pub freestyle_jobs: u64,
    /// Builds.
    pub builds: u64,
    /// Artifacts.
    pub artifacts: u64,
    /// Fingerprint records.
    pub fingerprints: u64,
    /// Bytes written to files.
    pub bytes: u64,
}

/// One folder or job in the item tree.
#[derive(Debug, Clone)]
struct Item {
    /// Full name, `/`-separated (`folder-0001/job-00003`).
    full_name: String,
    /// Directory under `JENKINS_HOME`.
    dir: PathBuf,
    depth: u32,
}

/// Writes a `JENKINS_HOME` for `spec` and `seed` into `out`, which must be missing or empty.
pub fn generate(spec: &Spec, seed: u64, out: &Path) -> Result<Summary, GenError> {
    spec.validate()?;
    ensure_empty(out)?;
    let root = Rng::new(seed);
    let mut summary = Summary::default();

    // Folders: each one goes under the root or under an earlier folder that is not too deep.
    let mut tree_rng = root.derive(1);
    let mut folders: Vec<Item> = Vec::new();
    for i in 0..spec.folders {
        let name = format!("folder-{:04}", i + 1);
        let parents: Vec<&Item> = folders
            .iter()
            .filter(|f| f.depth < spec.max_folder_depth)
            .collect();
        // About a third of the folders sit at the top level.
        let parent = if parents.is_empty() || tree_rng.chance(34) {
            None
        } else {
            tree_rng.pick(&parents).copied()
        };
        let item = child(parent, &name, out);
        write(
            &item.dir.join("config.xml"),
            formats::folder_config().as_bytes(),
            &mut summary,
        )?;
        summary.folders += 1;
        folders.push(item);
    }

    // Jobs: one in ten at the top level, the rest in a random folder.
    let mut jobs: Vec<String> = Vec::new();
    for j in 0..spec.jobs {
        let name = format!("job-{:05}", j + 1);
        let parent = if folders.is_empty() || tree_rng.chance(10) {
            None
        } else {
            tree_rng.pick(&folders)
        };
        let item = child(parent, &name, out);
        let mut rng = root.derive(1_000 + u64::from(j));
        let pipeline = rng.chance(u64::from(spec.pipeline_percent));
        write_job(spec, &item, pipeline, j, &mut rng, &mut summary)?;
        jobs.push(item.full_name);
    }

    write_fingerprints(spec, &root, &jobs, out, &mut summary)?;
    Ok(summary)
}

fn child(parent: Option<&Item>, name: &str, home: &Path) -> Item {
    match parent {
        Some(p) => Item {
            full_name: format!("{}/{name}", p.full_name),
            dir: p.dir.join("jobs").join(name),
            depth: p.depth + 1,
        },
        None => Item {
            full_name: name.to_owned(),
            dir: home.join("jobs").join(name),
            depth: 1,
        },
    }
}

fn pipeline_script(archive: bool) -> String {
    let mut s = format!("stage('{STAGE}') {{\n  sh '{COMMAND}'\n");
    if archive {
        s.push_str("  archiveArtifacts artifacts: '");
        s.push_str(ARCHIVE_GLOB);
        s.push_str("'\n");
    }
    s.push_str("}\n");
    s
}

fn write_job(
    spec: &Spec,
    item: &Item,
    pipeline: bool,
    index: u32,
    rng: &mut Rng,
    summary: &mut Summary,
) -> Result<(), GenError> {
    let archive = spec.artifacts_per_build > 0;
    let script = pipeline_script(archive);
    let config = if pipeline {
        summary.pipeline_jobs += 1;
        formats::pipeline_config(&script)
    } else {
        summary.freestyle_jobs += 1;
        formats::freestyle_config(COMMAND, archive.then_some(ARCHIVE_GLOB))
    };
    write(&item.dir.join("config.xml"), config.as_bytes(), summary)?;
    // `Job.saveNextBuildNumber`: the number and a newline.
    let next = format!("{}\n", spec.builds_per_job + 1);
    write(&item.dir.join("nextBuildNumber"), next.as_bytes(), summary)?;

    let builds_dir = item.dir.join("builds");
    if spec.builds_per_job == 0 {
        return create_dir(&builds_dir);
    }
    // Builds of one job run an hour apart, jobs are offset by a minute.
    let mut time = EPOCH_MS + u64::from(index) * 60_000;
    for number in 1..=spec.builds_per_job {
        time += 3_600_000 + rng.below(600_000);
        let result = match rng.below(100) {
            0..=84 => "SUCCESS",
            85..=94 => "FAILURE",
            _ if pipeline => "FAILURE",
            _ => "UNSTABLE",
        };
        let info = BuildInfo {
            number,
            queue_id: u64::from(index) * u64::from(spec.builds_per_job) + u64::from(number),
            timestamp_ms: time,
            start_ms: time + 5 + rng.below(50),
            duration_ms: 1_000 + rng.below(600_000),
            result,
            cause: if rng.chance(70) {
                Cause::Timer
            } else {
                Cause::User
            },
            workspace: format!("/var/jenkins_home/workspace/{}", item.full_name),
        };
        let dir = builds_dir.join(number.to_string());
        write_build(spec, item, pipeline, &info, &script, &dir, rng, summary)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn write_build(
    spec: &Spec,
    item: &Item,
    pipeline: bool,
    info: &BuildInfo,
    script: &str,
    dir: &Path,
    rng: &mut Rng,
    summary: &mut Summary,
) -> Result<(), GenError> {
    // Log size varies between 50% and 150% of the average. Builds older than the newest
    // `full_log_builds` get the short average; the same random draws are made either way.
    let avg = if spec.has_full_log(info.number) {
        spec.avg_log_bytes
    } else {
        spec.old_log_bytes
    };
    let target = usize::try_from(avg / 2 + rng.below(avg.saturating_add(1))).unwrap_or(usize::MAX);
    let archive = spec.artifacts_per_build > 0;
    let mut log_rng = rng.derive(u64::from(info.number));
    let mut log = Log::new(&mut log_rng, spec.log_shape, target.saturating_add(512));
    let started = match info.cause {
        Cause::User => format!("Started by user {}", formats::BENCH_USER),
        Cause::Timer => "Started by timer".to_owned(),
    };
    log.line(&started);

    if pipeline {
        log.noted_line("[Pipeline] Start of Pipeline");
        log.noted_line("[Pipeline] stage");
        log.noted_line(&format!("[Pipeline] {{ ({STAGE})"));
        log.noted_line("[Pipeline] sh");
        let sh_start = log.len();
        log.line(&format!("+ {COMMAND}"));
        log.body(target.saturating_sub(300));
        let sh_end = log.len();
        if archive {
            log.noted_line("[Pipeline] archiveArtifacts");
            log.line("Archiving artifacts");
        }
        log.noted_line("[Pipeline] }");
        log.noted_line("[Pipeline] // stage");
        log.noted_line("[Pipeline] End of Pipeline");
        log.line(&format!("Finished: {}", info.result));
        write(&dir.join("log"), &log.finish(), summary)?;
        // `log-index`: "<offset> <node id>" when a node's output starts, "<offset>" when it
        // ends (format read by workflow-api's FileLogStorage).
        let index = format!("{sh_start} {}\n{sh_end}\n", formats::PIPELINE_SH_NODE);
        write(&dir.join("log-index"), index.as_bytes(), summary)?;
        write(
            &dir.join("build.xml"),
            formats::pipeline_build(info, script).as_bytes(),
            summary,
        )?;
        write(
            &dir.join("workflow-completed").join("flowNodeStore.xml"),
            formats::flow_node_store(info, STAGE, COMMAND).as_bytes(),
            summary,
        )?;
    } else {
        log.line("Running as SYSTEM");
        log.line(&format!("Building in workspace {}", info.workspace));
        let short = item.full_name.rsplit('/').next().unwrap_or(&item.full_name);
        log.line(&format!(
            "[{short}] $ /bin/sh -xe /tmp/jenkins{}.sh",
            1_000_000 + rng.below(9_000_000)
        ));
        log.line(&format!("+ {COMMAND}"));
        log.body(target.saturating_sub(100));
        if archive {
            log.line("Archiving artifacts");
        }
        log.line(&format!("Finished: {}", info.result));
        write(&dir.join("log"), &log.finish(), summary)?;
        write(
            &dir.join("build.xml"),
            formats::freestyle_build(info).as_bytes(),
            summary,
        )?;
    }
    summary.builds += 1;

    // Artifacts live in `builds/<n>/archive/` (`Run.getArtifactsDir`), read by the default
    // `StandardArtifactManager`.
    // Builds older than the newest `artifact_builds` have none, as after `artifactNumToKeep`.
    if !spec.keeps_artifacts(info.number) {
        return Ok(());
    }
    let archive_dir = dir.join("archive").join("target");
    for k in 0..spec.artifacts_per_build {
        write_random(
            &archive_dir.join(format!("artifact-{}.bin", k + 1)),
            spec.artifact_bytes,
            rng,
            summary,
        )?;
        summary.artifacts += 1;
    }
    Ok(())
}

fn write_fingerprints(
    spec: &Spec,
    root: &Rng,
    jobs: &[String],
    out: &Path,
    summary: &mut Summary,
) -> Result<(), GenError> {
    if jobs.is_empty() || spec.builds_per_job == 0 {
        return Ok(());
    }
    let mut rng = root.derive(2);
    let builds = spec.builds_per_job;
    for i in 0..spec.fingerprints {
        let md5 = format!("{:016x}{:016x}", rng.next_u64(), rng.next_u64());
        let owner = rng.pick(jobs).cloned().unwrap_or_default();
        let number = 1 + u32::try_from(rng.below(u64::from(builds))).unwrap_or(0);
        let mut usages = vec![(owner.clone(), vec![(number, number + 1)])];
        for _ in 0..rng.below(3) {
            let job = rng.pick(jobs).cloned().unwrap_or_default();
            if usages.iter().any(|(j, _)| *j == job) {
                continue;
            }
            let start = 1 + u32::try_from(rng.below(u64::from(builds))).unwrap_or(0);
            let len = 1 + u32::try_from(rng.below(5)).unwrap_or(0);
            usages.push((job, vec![(start, (start + len).min(builds + 1))]));
        }
        // Jenkins keeps usages sorted by job name (a TreeMap).
        usages.sort_by(|a, b| a.0.cmp(&b.0));
        let f = FingerprintInfo {
            md5,
            timestamp_ms: EPOCH_MS + i * 1_000,
            original: (owner, number),
            file_name: format!("lib-{}.jar", rng.below(10_000)),
            usages,
        };
        // `FileFingerprintStorage.getFingerprintFile`: fingerprints/xx/yy/<rest>.xml.
        let (a, rest) = f.md5.split_at(2);
        let (b, rest) = rest.split_at(2);
        let path = out
            .join("fingerprints")
            .join(a)
            .join(b)
            .join(format!("{rest}.xml"));
        write(&path, formats::fingerprint(&f).as_bytes(), summary)?;
        summary.fingerprints += 1;
    }
    Ok(())
}

fn ensure_empty(out: &Path) -> Result<(), GenError> {
    match fs::read_dir(out) {
        Ok(mut entries) => {
            if entries.next().is_some() {
                return Err(GenError::NotEmpty(out.to_owned()));
            }
            Ok(())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => create_dir(out),
        Err(source) => Err(GenError::Io {
            path: out.to_owned(),
            source,
        }),
    }
}

fn create_dir(dir: &Path) -> Result<(), GenError> {
    fs::create_dir_all(dir).map_err(|source| GenError::Io {
        path: dir.to_owned(),
        source,
    })
}

fn write(path: &Path, bytes: &[u8], summary: &mut Summary) -> Result<(), GenError> {
    if let Some(parent) = path.parent() {
        create_dir(parent)?;
    }
    fs::write(path, bytes).map_err(|source| GenError::Io {
        path: path.to_owned(),
        source,
    })?;
    summary.bytes += bytes.len() as u64;
    Ok(())
}

fn write_random(
    path: &Path,
    len: u64,
    rng: &mut Rng,
    summary: &mut Summary,
) -> Result<(), GenError> {
    if let Some(parent) = path.parent() {
        create_dir(parent)?;
    }
    let io_err = |source| GenError::Io {
        path: path.to_owned(),
        source,
    };
    let file = fs::File::create(path).map_err(io_err)?;
    let mut w = BufWriter::new(file);
    let mut buf = vec![0u8; 64 * 1024];
    let mut left = len;
    while left > 0 {
        let n = usize::try_from(left.min(buf.len() as u64)).unwrap_or(buf.len());
        let chunk = buf.get_mut(..n).unwrap_or_default();
        rng.fill(chunk);
        w.write_all(chunk).map_err(io_err)?;
        left -= n as u64;
    }
    w.flush().map_err(io_err)?;
    summary.bytes += len;
    Ok(())
}

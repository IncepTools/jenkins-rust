//! `jr-bench-driver`: fixed-rate load against a Jenkins controller. See `bench/README.md`.
//!
//! Credentials come from `JR_BENCH_JENKINS_USER` / `JR_BENCH_JENKINS_TOKEN` and
//! `JR_BENCH_WEBHOOK_SECRET`, never from flags (flags end up in shell history and process
//! lists).

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, bail};
use clap::{Args, Parser, Subcommand};
use jr_bench_driver::jenkins::{Jenkins, http_client};
use jr_bench_driver::secret::{ENV_WEBHOOK_SECRET, Secret, credentials_from_env};
use jr_bench_driver::{Pace, Report, run, webhook};

#[derive(Debug, Parser)]
#[command(version, about = "Fixed-rate load driver for Jenkins benchmarks")]
struct Cli {
    #[command(subcommand)]
    mode: Mode,
}

#[derive(Debug, Args)]
struct Common {
    /// Requests per second.
    #[arg(long, default_value_t = 1.0)]
    rate: f64,
    /// How long to send, in seconds.
    #[arg(long, default_value_t = 60.0)]
    duration_secs: f64,
    /// Most requests in flight; slots that find none free are skipped and counted.
    #[arg(long, default_value_t = 16)]
    concurrency: usize,
    /// Timeout per request, in seconds.
    #[arg(long, default_value_t = 30)]
    timeout_secs: u64,
    /// Write the JSON report here instead of stdout.
    #[arg(long)]
    out: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
enum Mode {
    /// Trigger builds: POST /job/.../build, round-robin over the jobs.
    Builds {
        /// Jenkins base URL, e.g. `http://localhost:8080` (or with a context path).
        #[arg(long)]
        jenkins: String,
        /// Job full name (`folder/job`); repeat for several.
        #[arg(long = "job")]
        jobs: Vec<String>,
        /// File with one job full name per line (`#` starts a comment).
        #[arg(long)]
        jobs_file: Option<PathBuf>,
        #[command(flatten)]
        common: Common,
    },
    /// Read UI and API pages: GET, round-robin over the paths.
    Pages {
        /// Jenkins base URL.
        #[arg(long)]
        jenkins: String,
        /// Path below the base URL, e.g. `/job/x/api/json?tree=builds[number]`; repeat.
        #[arg(long = "path", required = true)]
        paths: Vec<String>,
        #[command(flatten)]
        common: Common,
    },
    /// Send GitHub-style push webhooks, signed with X-Hub-Signature-256.
    Webhooks {
        /// Webhook endpoint, e.g. `http://localhost:8080/github-webhook/`.
        #[arg(long)]
        url: String,
        /// Number of distinct repositories in the payloads.
        #[arg(long, default_value_t = 100)]
        repos: u64,
        /// Send without a signature (otherwise `JR_BENCH_WEBHOOK_SECRET` is required).
        #[arg(long)]
        unsigned: bool,
        #[command(flatten)]
        common: Common,
    },
}

fn pace(c: &Common) -> anyhow::Result<Pace> {
    if !(c.duration_secs.is_finite() && c.duration_secs > 0.0) {
        bail!("duration must be a positive number of seconds");
    }
    Ok(Pace {
        rate: c.rate,
        duration: Duration::from_secs_f64(c.duration_secs),
        concurrency: c.concurrency,
    })
}

fn read_jobs(mut jobs: Vec<String>, file: Option<&PathBuf>) -> anyhow::Result<Vec<String>> {
    if let Some(f) = file {
        let text =
            std::fs::read_to_string(f).with_context(|| format!("reading {}", f.display()))?;
        jobs.extend(
            text.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
                .map(str::to_owned),
        );
    }
    if jobs.is_empty() {
        bail!("no jobs: use --job or --jobs-file");
    }
    Ok(jobs)
}

fn pick(items: &[String], i: u64) -> &str {
    let len = u64::try_from(items.len()).unwrap_or(1).max(1);
    let idx = usize::try_from(i % len).unwrap_or(0);
    items.get(idx).map_or("", String::as_str)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let (report, out) = match cli.mode {
        Mode::Builds {
            jenkins,
            jobs,
            jobs_file,
            common,
        } => {
            let jobs = Arc::new(read_jobs(jobs, jobs_file.as_ref())?);
            let client = http_client(Duration::from_secs(common.timeout_secs))?;
            let mut j = Jenkins::new(
                client,
                &jenkins,
                credentials_from_env().map_err(anyhow::Error::msg)?,
            );
            j.fetch_crumb().await?;
            let j = Arc::new(j);
            let report = run("builds", pace(&common)?, move |i| {
                let j = Arc::clone(&j);
                let jobs = Arc::clone(&jobs);
                async move { j.trigger(pick(&jobs, i)).await }
            })
            .await?;
            (report, common.out)
        }
        Mode::Pages {
            jenkins,
            paths,
            common,
        } => {
            let paths = Arc::new(paths);
            let client = http_client(Duration::from_secs(common.timeout_secs))?;
            let j = Arc::new(Jenkins::new(
                client,
                &jenkins,
                credentials_from_env().map_err(anyhow::Error::msg)?,
            ));
            let report = run("pages", pace(&common)?, move |i| {
                let j = Arc::clone(&j);
                let paths = Arc::clone(&paths);
                async move { j.get(pick(&paths, i)).await }
            })
            .await?;
            (report, common.out)
        }
        Mode::Webhooks {
            url,
            repos,
            unsigned,
            common,
        } => {
            let secret = Secret::from_env(ENV_WEBHOOK_SECRET);
            if secret.is_none() && !unsigned {
                bail!("set {ENV_WEBHOOK_SECRET}, or pass --unsigned");
            }
            let client = http_client(Duration::from_secs(common.timeout_secs))?;
            let shared = Arc::new((client, url, secret));
            let report = run("webhooks", pace(&common)?, move |i| {
                let shared = Arc::clone(&shared);
                async move {
                    let (client, url, secret) = &*shared;
                    webhook::send(client, url, secret.as_ref(), i, repos).await
                }
            })
            .await?;
            (report, common.out)
        }
    };
    write_report(&report, out.as_ref())
}

fn write_report(report: &Report, out: Option<&PathBuf>) -> anyhow::Result<()> {
    let json = serde_json::to_string_pretty(report)?;
    match out {
        Some(path) => std::fs::write(path, json + "\n")
            .with_context(|| format!("writing {}", path.display()))?,
        None => writeln!(std::io::stdout().lock(), "{json}")?,
    }
    Ok(())
}

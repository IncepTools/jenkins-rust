//! `jr-diff`: runs an equivalence scenario against two Jenkins controllers and reports every
//! difference. See `tests/equivalence/README.md`.
//!
//! Credentials come from `JR_DIFF_USER` / `JR_DIFF_TOKEN`, never from flags (flags end up in
//! shell history and process lists).
//!
//! Exit status: 0 when everything matches, 1 when something differs, 2 when a scenario is
//! invalid or a step could not be compared.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context as _, bail};
use clap::{Parser, Subcommand, ValueEnum};
use jr_diff::{
    CliLauncher, Corpus, Credentials, RunOptions, Scenario, Secret, Target, run_scenario,
};

const ENV_USER: &str = "JR_DIFF_USER";
const ENV_TOKEN: &str = "JR_DIFF_TOKEN";
const DEFAULT_CORPUS: &str = "tests/golden/corpus.toml";

#[derive(Debug, Parser)]
#[command(
    version,
    about = "Equivalence checker: one scenario, two controllers, every difference"
)]
struct Cli {
    #[command(subcommand)]
    mode: Mode,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Format {
    Text,
    Json,
}

#[derive(Debug, Subcommand)]
enum Mode {
    /// Validate scenario files offline, and check each names a golden-corpus case for its
    /// component.
    Check {
        /// Golden corpus file.
        #[arg(long, default_value = DEFAULT_CORPUS)]
        corpus: PathBuf,
        /// Scenario files (`<component>-<name>.toml`).
        #[arg(required = true)]
        scenarios: Vec<PathBuf>,
    },
    /// Run a scenario against two controllers and report the differences.
    Run {
        /// Stock controller base URL, for example `http://127.0.0.1:18080`.
        #[arg(long)]
        left: String,
        /// Controller with the component enabled, from the same `JENKINS_HOME` snapshot.
        #[arg(long)]
        right: String,
        /// Golden corpus file.
        #[arg(long, default_value = DEFAULT_CORPUS)]
        corpus: PathBuf,
        /// Launcher program for CLI steps, for example `java`.
        #[arg(long)]
        cli: Option<String>,
        /// Launcher argument before the step's own; repeat. `{url}` becomes the side's URL.
        #[arg(long = "cli-arg", allow_hyphen_values = true)]
        cli_args: Vec<String>,
        /// Connect and idle-read timeout per request, in seconds.
        #[arg(long, default_value_t = 30)]
        request_timeout_secs: u64,
        /// Longest time one step may take, in seconds (an `until` wait is added to it).
        #[arg(long, default_value_t = 600)]
        step_timeout_secs: u64,
        /// Largest `json` / `text` body or CLI output held in memory, in bytes.
        #[arg(long, default_value_t = 64 * 1024 * 1024)]
        max_buffered_bytes: usize,
        /// Report format on stdout.
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
        /// Also write the JSON report to this file.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Scenario file.
        scenario: PathBuf,
    },
}

fn main() -> ExitCode {
    match real_main() {
        Ok(code) => code,
        Err(e) => {
            let _ = writeln!(std::io::stderr(), "jr-diff: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn load(path: &Path, corpus: &Corpus) -> anyhow::Result<Scenario> {
    let s = Scenario::load(path).with_context(|| path.display().to_string())?;
    corpus
        .check(&s)
        .with_context(|| path.display().to_string())?;
    Ok(s)
}

fn credentials() -> anyhow::Result<Option<Credentials>> {
    let get = |n| std::env::var(n).ok().filter(|v: &String| !v.is_empty());
    match (get(ENV_USER), get(ENV_TOKEN)) {
        (Some(user), Some(token)) => Ok(Some(Credentials {
            user,
            token: Secret::new(token),
        })),
        (None, None) => Ok(None),
        _ => bail!("set both {ENV_USER} and {ENV_TOKEN}, or neither"),
    }
}

fn real_main() -> anyhow::Result<ExitCode> {
    match Cli::parse().mode {
        Mode::Check { corpus, scenarios } => {
            let corpus = Corpus::load(&corpus)?;
            let mut out = std::io::stdout().lock();
            for path in &scenarios {
                let s = load(path, &corpus)?;
                writeln!(
                    out,
                    "ok {} ({} steps, {} normalise rules)",
                    path.display(),
                    s.steps.len(),
                    s.normalise.len()
                )?;
            }
            Ok(ExitCode::SUCCESS)
        }
        Mode::Run {
            left,
            right,
            corpus,
            cli,
            cli_args,
            request_timeout_secs,
            step_timeout_secs,
            max_buffered_bytes,
            format,
            out,
            scenario,
        } => {
            let corpus = Corpus::load(&corpus)?;
            let scenario = load(&scenario, &corpus)?;
            if cli.is_none() && !cli_args.is_empty() {
                bail!("--cli-arg needs --cli");
            }
            let opts = RunOptions {
                request_timeout: Duration::from_secs(request_timeout_secs),
                step_timeout: Duration::from_secs(step_timeout_secs),
                max_buffered_bytes,
                credentials: credentials()?,
                cli: cli.map(|program| CliLauncher {
                    program,
                    args: cli_args,
                }),
            };
            let (left, right) = (Target::parse(&left)?, Target::parse(&right)?);
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .context("starting the async runtime")?;
            let report = rt.block_on(run_scenario(&scenario, &left, &right, &opts))?;
            let json = serde_json::to_string_pretty(&report)?;
            if let Some(path) = out {
                std::fs::write(&path, &json).with_context(|| path.display().to_string())?;
            }
            let mut stdout = std::io::stdout().lock();
            match format {
                Format::Text => stdout.write_all(report.render_text().as_bytes())?,
                Format::Json => writeln!(stdout, "{json}")?,
            }
            Ok(if report.has_errors() {
                ExitCode::from(2)
            } else if report.is_equal() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        }
    }
}

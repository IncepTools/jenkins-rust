//! `jr-jenkinsfile`: checks Jenkinsfiles offline.
//!
//! Exit status: 0 when no file has an error, 1 when at least one has, 2 when a file could not
//! be read.

use std::io::{Read as _, Write as _};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Context as _;
use clap::{Parser, Subcommand, ValueEnum};
use jr_jenkinsfile::{FileReport, Limits, Report, check, render_json, render_text};

#[derive(Debug, Parser)]
#[command(
    version,
    about = "Offline Jenkinsfile checker: syntax and Declarative structure"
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
    /// Check Jenkinsfiles and report problems with line and column.
    Check {
        /// Report format on stdout.
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
        /// Largest accepted file, in bytes.
        #[arg(long, default_value_t = Limits::default().max_bytes)]
        max_bytes: usize,
        /// Files to check; `-` reads standard input.
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => code,
        Err(e) => {
            let _ = writeln!(std::io::stderr(), "jr-jenkinsfile: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn run(cli: Cli) -> anyhow::Result<ExitCode> {
    let Mode::Check {
        format,
        max_bytes,
        files,
    } = cli.mode;
    let limits = Limits {
        max_bytes,
        ..Limits::default()
    };
    let mut reports: Vec<(String, Report)> = Vec::new();
    let mut unreadable = false;
    for path in &files {
        let name = path.display().to_string();
        match read_bounded(path, max_bytes) {
            Ok(bytes) => reports.push((name, check(&bytes, &limits))),
            Err(e) => {
                unreadable = true;
                writeln!(std::io::stderr(), "jr-jenkinsfile: {e:#}")?;
            }
        }
    }

    let mut stdout = std::io::stdout().lock();
    match format {
        Format::Text => {
            for (path, report) in &reports {
                stdout.write_all(render_text(path, report).as_bytes())?;
            }
        }
        Format::Json => {
            let files: Vec<FileReport<'_>> = reports
                .iter()
                .map(|(path, report)| FileReport { path, report })
                .collect();
            writeln!(stdout, "{}", render_json(&files))?;
        }
    }
    stdout.flush()?;

    Ok(if unreadable {
        ExitCode::from(2)
    } else if reports.iter().any(|(_, r)| r.has_errors()) {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    })
}

/// Reads at most `max_bytes + 1` bytes, so an oversized file is reported, not loaded.
fn read_bounded(path: &std::path::Path, max_bytes: usize) -> anyhow::Result<Vec<u8>> {
    let limit = u64::try_from(max_bytes)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut buf = Vec::new();
    if path.as_os_str() == "-" {
        std::io::stdin()
            .lock()
            .take(limit)
            .read_to_end(&mut buf)
            .context("reading standard input")?;
    } else {
        std::fs::File::open(path)
            .and_then(|f| f.take(limit).read_to_end(&mut buf))
            .with_context(|| format!("reading {}", path.display()))?;
    }
    Ok(buf)
}

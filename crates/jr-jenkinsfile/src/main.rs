//! `jr-jenkinsfile`: checks Jenkinsfiles offline.
//!
//! Exit status: 0 when no file has an error, 1 when at least one has, 2 when a file could not
//! be read.

use std::io::{Read as _, Write as _};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Context as _;
use clap::{Parser, Subcommand, ValueEnum};
use jr_jenkinsfile::{
    Catalog, FileReport, Limits, Report, check_with, render_json, render_sarif, render_text,
};

/// Largest accepted catalogue file. A full export from a controller with a few hundred plugins
/// is well under 1 MiB.
const MAX_CATALOG_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Parser)]
#[command(
    version,
    about = "Offline Jenkinsfile checker: syntax, Declarative structure, steps and their parameters"
)]
struct Cli {
    #[command(subcommand)]
    mode: Mode,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Format {
    Text,
    Json,
    /// SARIF 2.1.0, for GitHub code scanning.
    Sarif,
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
        /// Step catalogue (JSON) to check steps, agent types, `when` conditions and options
        /// against; repeat to merge several. `builtin` names the embedded one, which is used
        /// when this option is not given.
        #[arg(long = "catalog", value_name = "FILE")]
        catalogs: Vec<PathBuf>,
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
        catalogs,
        files,
    } = cli.mode;
    let catalog = load_catalogs(&catalogs)?;
    let limits = Limits {
        max_bytes,
        ..Limits::default()
    };
    let mut reports: Vec<(String, Report)> = Vec::new();
    let mut unreadable = false;
    for path in &files {
        let name = path.display().to_string();
        match read_bounded(path, max_bytes) {
            Ok(bytes) => reports.push((name, check_with(&bytes, &limits, &catalog))),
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
        Format::Json | Format::Sarif => {
            let files: Vec<FileReport<'_>> = reports
                .iter()
                .map(|(path, report)| FileReport { path, report })
                .collect();
            let doc = if matches!(format, Format::Json) {
                render_json(&files)
            } else {
                render_sarif(&files)
            };
            writeln!(stdout, "{doc}")?;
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

/// The built-in catalogue, or the merge of the given ones (`builtin` names the built-in).
fn load_catalogs(paths: &[PathBuf]) -> anyhow::Result<Catalog> {
    if paths.is_empty() {
        return Ok(Catalog::builtin().clone());
    }
    let mut catalog = Catalog::empty();
    for path in paths {
        if path.as_os_str() == "builtin" {
            catalog.merge(Catalog::builtin().clone());
            continue;
        }
        let bytes = read_bounded(path, MAX_CATALOG_BYTES)?;
        anyhow::ensure!(
            bytes.len() <= MAX_CATALOG_BYTES,
            "catalogue {} is larger than {MAX_CATALOG_BYTES} bytes",
            path.display()
        );
        let text = std::str::from_utf8(&bytes)
            .with_context(|| format!("catalogue {} is not UTF-8", path.display()))?;
        let one = Catalog::from_json(text)
            .with_context(|| format!("reading catalogue {}", path.display()))?;
        catalog.merge(one);
    }
    Ok(catalog)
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

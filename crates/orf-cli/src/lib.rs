//! The `orf` command line, shared by the `orf` binary and `factory orf`.
//!
//! Exit codes: 0 ok (warnings allowed); 1 errors, a refused append or a failed check;
//! 2 usage or I/O; 3 the log has no `diff` event yet, so there is no view.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Subcommand;
use orf::{
    AppendError, Diagnostic, FoldOptions, Severity, append, check_anchors, fold, no_open_blocking,
    parse_log, parse_unified_diff, tag_below, to_pretty,
};
use serde_json::Value;

const OK: u8 = 0;
const FAILED: u8 = 1;
const USAGE_OR_IO: u8 = 2;
const INCOMPLETE: u8 = 3;

/// Open Review Format logs and views.
#[derive(Subcommand, Debug)]
pub enum OrfCommand {
    /// Append one event (a file holding one JSON object) to a log.
    Append {
        /// The `*.review.jsonl` log; created when missing.
        log: PathBuf,
        /// File holding the event.
        event: PathBuf,
    },
    /// Fold a log and print the view.
    View {
        /// The `*.review.jsonl` log.
        log: PathBuf,
        /// Unified diff to check anchors against.
        #[arg(long)]
        diff: Option<PathBuf>,
    },
    /// Gate checks over the folded view.
    Check {
        /// The `*.review.jsonl` log.
        log: PathBuf,
        #[command(subcommand)]
        check: CheckCommand,
    },
}

/// The checks of Open Factory Profile §2.
#[derive(Subcommand, Debug)]
pub enum CheckCommand {
    /// Fail while a blocking thread is open.
    NoOpenBlocking,
    /// Fail unless every value of this tag, on the diff and on open threads, is strictly below `value`.
    TagBelow {
        /// Exact tag id.
        id: String,
        /// Threshold, 0 to 1.
        #[arg(value_parser = unit_interval)]
        value: f64,
    },
}

/// Run one `orf` command; diagnostics and failures go to stderr, a view to stdout.
pub fn run(command: OrfCommand) -> ExitCode {
    ExitCode::from(match command {
        OrfCommand::Append { log, event } => run_append(&log, &event),
        OrfCommand::View { log, diff } => run_view(&log, diff.as_deref()),
        OrfCommand::Check { log, check } => run_check(&log, &check),
    })
}

fn unit_interval(text: &str) -> Result<f64, String> {
    match text.parse::<f64>() {
        Ok(value) if (0.0..=1.0).contains(&value) => Ok(value),
        _ => Err("expected a number from 0 to 1".into()),
    }
}

fn run_append(log: &Path, event: &Path) -> u8 {
    let text = match read(event) {
        Ok(text) => text,
        Err(code) => return code,
    };
    let event: Value = match serde_json::from_str(&text) {
        Ok(event) => event,
        Err(error) => {
            eprintln!("orf: {} is not one JSON value: {error}", event.display());
            return USAGE_OR_IO;
        }
    };
    match append(log, &event) {
        Ok(_) => OK,
        Err(AppendError::Io(error)) => {
            eprintln!("orf: {}: {error}", log.display());
            USAGE_OR_IO
        }
        Err(AppendError::Refused(diagnostics)) => {
            report(&diagnostics);
            FAILED
        }
    }
}

fn run_view(log: &Path, diff: Option<&Path>) -> u8 {
    let (view, mut diagnostics) = match load(log) {
        Ok(loaded) => loaded,
        Err(code) => return code,
    };
    // Read and parse the diff before reporting anything, so an unusable one is only a usage error.
    let diff = match diff.map(|path| {
        let text = read(path)?;
        parse_unified_diff(&text).map_err(|error| {
            eprintln!("orf: {}: {error}", path.display());
            USAGE_OR_IO
        })
    }) {
        Some(Err(code)) => return code,
        Some(Ok(diff)) => Some(diff),
        None => None,
    };
    if let (Some(view), Some(diff)) = (&view, &diff) {
        diagnostics.extend(check_anchors(view, diff));
    }
    let Some(view) = settle(view, &diagnostics) else {
        return outcome(&diagnostics);
    };
    match io::stdout().lock().write_all(to_pretty(&view).as_bytes()) {
        Ok(()) => OK,
        Err(error) => {
            eprintln!("orf: cannot write the view: {error}");
            USAGE_OR_IO
        }
    }
}

fn run_check(log: &Path, check: &CheckCommand) -> u8 {
    let (view, diagnostics) = match load(log) {
        Ok(loaded) => loaded,
        Err(code) => return code,
    };
    let Some(view) = settle(view, &diagnostics) else {
        return outcome(&diagnostics);
    };
    let failures: Vec<String> = match check {
        CheckCommand::NoOpenBlocking => no_open_blocking(&view)
            .into_iter()
            .map(|id| format!("no-open-blocking: thread {id} is blocking and open"))
            .collect(),
        CheckCommand::TagBelow { id, value } => tag_below(&view, id, *value)
            .into_iter()
            .map(|failure| format!("tag-below: {failure}, not below {value}"))
            .collect(),
    };
    for failure in &failures {
        eprintln!("{failure}");
    }
    if failures.is_empty() { OK } else { FAILED }
}

/// Fold the log as a reader does (with deferral); report its diagnostics.
fn load(log: &Path) -> Result<(Option<Value>, Vec<Diagnostic>), u8> {
    let text = read(log)?;
    let (events, mut diagnostics) = parse_log(&text);
    let folded = fold(&events, FoldOptions::default());
    diagnostics.extend(folded.diagnostics);
    Ok((folded.view, diagnostics))
}

/// Report the diagnostics; the view survives only when none of them is an error.
fn settle(view: Option<Value>, diagnostics: &[Diagnostic]) -> Option<Value> {
    report(diagnostics);
    if has_errors(diagnostics) {
        return None;
    }
    if view.is_none() {
        eprintln!("orf: the log has no `diff` event yet, so there is no view");
    }
    view
}

/// Exit code for a log that gave no view: errors win over incompleteness.
fn outcome(diagnostics: &[Diagnostic]) -> u8 {
    if has_errors(diagnostics) {
        FAILED
    } else {
        INCOMPLETE
    }
}

fn has_errors(diagnostics: &[Diagnostic]) -> bool {
    diagnostics.iter().any(|d| d.severity() == Severity::Error)
}

fn report(diagnostics: &[Diagnostic]) {
    for diagnostic in diagnostics {
        eprintln!("{diagnostic}");
    }
}

fn read(path: &Path) -> Result<String, u8> {
    fs::read_to_string(path).map_err(|error| {
        eprintln!("orf: cannot read {}: {error}", path.display());
        USAGE_OR_IO
    })
}

//! The `orf` command line, shared by the `orf` binary and `factory orf`.
//!
//! Exit codes: 0 ok (warnings allowed); 1 errors (events left out of the view), a refused
//! append or a failed check; 2 usage or I/O; 3 the log has no `diff` event yet, so there is no
//! view.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

mod github;
mod serve;

pub use serve::{DiffText, serve_ref};

use clap::{ArgGroup, Args, Subcommand};
use orf::{
    AppendError, Diagnostic, Failure, RefLog, Severity, append, check_anchors, every_hunk, fold,
    fold_sources, has_tag, no_open_blocking, parse_log, parse_unified_diff, tag_below, to_pretty,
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
    #[command(
        override_usage = "orf append <LOG> <EVENT>\n       orf append --ref <REF> [--repo <DIR>] <EVENT>"
    )]
    Append {
        /// The `*.review.jsonl` log (created when missing), then the file holding the event;
        /// with `--ref`, only the event file.
        #[arg(value_name = "LOG|EVENT", num_args = 1..=2, required = true)]
        files: Vec<PathBuf>,
        #[command(flatten)]
        at: RefArgs,
    },
    /// Fold one log, or several together, and print the view.
    ///
    /// The view goes to standard output also when events were left out of it; what was left
    /// out, and every other finding, goes to standard error. Exit codes: 0 no errors; 1 errors;
    /// 2 usage or I/O; 3 no `diff` event yet (nothing printed).
    #[command(group = ArgGroup::new("source").required(true))]
    View {
        /// The `*.review.jsonl` logs, folded together as one.
        #[arg(group = "source", value_name = "LOG")]
        logs: Vec<PathBuf>,
        #[command(flatten)]
        at: RefArgs,
        /// Unified diff to check anchors against.
        #[arg(long)]
        diff: Option<PathBuf>,
    },
    /// Show the review page: served on 127.0.0.1 until Ctrl-C, read again on every request, or
    /// written once with `--out`.
    ///
    /// Exit codes with `--out`: 0 written; 1 the log or anchors have errors (the page is still
    /// written, listing them); 2 usage or I/O; 3 no `diff` event yet (nothing written).
    #[command(group = ArgGroup::new("source").required(true))]
    Serve {
        /// The `*.review.jsonl` log.
        #[arg(group = "source")]
        log: Option<PathBuf>,
        #[command(flatten)]
        at: RefArgs,
        /// The unified diff the page shows; without it, threads on lines are listed apart.
        #[arg(long)]
        diff: Option<PathBuf>,
        /// Order the hunks by this tag.
        #[arg(long, value_name = "ID", default_value = orf::DEFAULT_TAG)]
        tag: String,
        /// Listen on this port [default: a free one].
        #[arg(long, conflicts_with = "out")]
        port: Option<u16>,
        /// Write the page to this file (`-` for standard output) and exit.
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
    },
    /// Post the view on a GitHub pull request through `gh api`, by ORF's GitHub mapping.
    ///
    /// Run it in a clone of the pull request's repository: `gh` fills in `{owner}/{repo}`.
    /// What the pull request already has is read first and not posted again.
    ///
    /// Exit codes: 0 posted (or nothing to post); 1 the log has errors, the pull request is at
    /// another commit than the review's diff, or a request failed halfway (run it again to post
    /// the rest); 2 usage, I/O, no `gh` or a failing read; 3 no `diff` event yet.
    #[command(group = ArgGroup::new("source").required(true))]
    Github {
        /// The `*.review.jsonl` log.
        #[arg(group = "source")]
        log: Option<PathBuf>,
        #[command(flatten)]
        at: RefArgs,
        /// The pull request's number.
        #[arg(long, value_name = "N")]
        pr: u64,
        /// Read the pull request, then print the requests as JSON lines instead of sending them.
        #[arg(long)]
        dry_run: bool,
        /// Order the hunks in the review of threads outside any review by this tag.
        #[arg(long, value_name = "ID", default_value = orf::DEFAULT_TAG)]
        tag: String,
        /// End every review, comment and reply with a blank line and this text, above ORF's
        /// hidden block.
        #[arg(long, value_name = "TEXT", allow_hyphen_values = true)]
        footer: Option<String>,
    },
    /// Gate checks over the folded view.
    #[command(group = ArgGroup::new("source").required(true))]
    Check {
        /// The `*.review.jsonl` log.
        #[arg(group = "source")]
        log: Option<PathBuf>,
        #[command(flatten)]
        at: RefArgs,
        #[command(subcommand)]
        check: CheckCommand,
    },
}

/// A log under a git ref instead of a file: every append is a commit on the ref.
#[derive(Args, Debug)]
pub struct RefArgs {
    /// Use the log under this git ref, as in `refs/orf/<id>`, instead of a file.
    #[arg(long = "ref", value_name = "REF", group = "source")]
    pub git_ref: Option<String>,
    /// The repository holding the ref [default: the current directory].
    #[arg(long, value_name = "DIR", requires = "git_ref")]
    pub repo: Option<PathBuf>,
}

/// The checks of Open Factory Profile §2.
#[derive(Subcommand, Debug)]
pub enum CheckCommand {
    /// Fail while a blocking thread is open.
    NoOpenBlocking,
    /// Fail unless this tag has a value, on the diff or on an open thread, and every value is
    /// strictly below `value`.
    TagBelow {
        /// Exact tag id.
        id: String,
        /// Threshold, 0 to 1.
        #[arg(value_parser = unit_interval)]
        value: f64,
    },
    /// Fail unless this tag has a value, on the diff or on an open thread.
    HasTag {
        /// Exact tag id.
        id: String,
    },
    /// Fail unless every hunk of the diff has a current annotation with a value for this tag
    /// on one of its lines, and a current value on the diff is not below the highest of them.
    /// Each hunk without one is named.
    EveryHunk {
        /// Exact tag id.
        id: String,
        /// The run's unified diff, base to the current head.
        #[arg(long, value_name = "FILE")]
        diff: PathBuf,
    },
}

/// Run one `orf` command; diagnostics and failures go to stderr, a view to stdout.
pub fn run(command: OrfCommand) -> ExitCode {
    ExitCode::from(match command {
        OrfCommand::Append { files, at } => run_append(files, at),
        OrfCommand::View { logs, at, diff } => run_view(logs, at, diff.as_deref()),
        OrfCommand::Check { log, at, check } => run_check(log, at, &check),
        OrfCommand::Github {
            log,
            at,
            pr,
            dry_run,
            tag,
            footer,
        } => match Log::locate(log, at) {
            Ok(log) => github::run(log, pr, dry_run, &tag, footer.as_deref()),
            Err(code) => code,
        },
        OrfCommand::Serve {
            log,
            at,
            diff,
            tag,
            port,
            out,
        } => match Log::locate(log, at) {
            Ok(log) => serve::run(log, diff.map(serve::diff_file), &tag, port, out.as_deref()),
            Err(code) => code,
        },
    })
}

/// Where a log is: a file, or a ref in a repository.
enum Log {
    File(PathBuf),
    Ref(RefLog),
}

impl Log {
    /// Clap allows exactly one of a file and `--ref` for `view` and `check`; `append` is
    /// checked here, and so is `--repo` beside a file, which clap's `requires` lets through
    /// once the file conflicts with `--ref`.
    fn locate(file: Option<PathBuf>, at: RefArgs) -> Result<Log, u8> {
        match (file, at.git_ref) {
            (Some(_), None) if at.repo.is_some() => Err(usage("--repo goes with --ref")),
            (Some(file), None) => Ok(Log::File(file)),
            (None, Some(name)) => {
                let repo = at.repo.unwrap_or_else(|| PathBuf::from("."));
                RefLog::new(repo, &name).map(Log::Ref).map_err(|error| {
                    eprintln!("orf: {error}");
                    USAGE_OR_IO
                })
            }
            (Some(_), Some(_)) => Err(usage("give either a log file or --ref, not both")),
            (None, None) => Err(usage("give a log file or --ref")),
        }
    }

    /// What the log holds; a ref that doesn't exist yet is an empty log.
    fn bytes(&self) -> Result<Vec<u8>, u8> {
        self.read_bytes().map_err(|message| {
            eprintln!("orf: {message}");
            USAGE_OR_IO
        })
    }

    fn read_bytes(&self) -> Result<Vec<u8>, String> {
        match self {
            Log::File(path) => {
                fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))
            }
            Log::Ref(log) => match log.read() {
                Ok(snapshot) => Ok(snapshot.map(|s| s.text.into_bytes()).unwrap_or_default()),
                Err(error) => Err(error.to_string()),
            },
        }
    }
}

fn usage(message: &str) -> u8 {
    eprintln!("orf: {message}");
    USAGE_OR_IO
}

fn unit_interval(text: &str) -> Result<f64, String> {
    match text.parse::<f64>() {
        Ok(value) if (0.0..=1.0).contains(&value) => Ok(value),
        _ => Err("expected a number from 0 to 1".into()),
    }
}

fn run_append(mut files: Vec<PathBuf>, at: RefArgs) -> u8 {
    let event = files.pop().expect("clap requires at least one file");
    let log = match Log::locate(files.pop(), at) {
        Ok(log) => log,
        Err(code) => return code,
    };
    let text = match read(&event) {
        Ok(text) => text,
        Err(code) => return code,
    };
    let parsed: Value = match orf::parse_event(&text) {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("orf: {} is not one JSON value: {error}", event.display());
            return USAGE_OR_IO;
        }
    };
    let appended = match &log {
        Log::File(path) => append(path, &parsed).map_err(|error| match error {
            AppendError::Io(error) => AppendError::Io(io::Error::new(
                error.kind(),
                format!("{}: {error}", path.display()),
            )),
            other => other,
        }),
        Log::Ref(log) => log.append(&parsed),
    };
    match appended {
        Ok(_) => OK,
        Err(AppendError::Refused(diagnostics)) => {
            report(&diagnostics);
            FAILED
        }
        Err(error) => {
            eprintln!("orf: {error}");
            USAGE_OR_IO
        }
    }
}

fn run_view(logs: Vec<PathBuf>, at: RefArgs, diff: Option<&Path>) -> u8 {
    let (view, mut diagnostics) = match load_all(logs, at) {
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
    report(&diagnostics);
    // The fold leaves out what would break the view, so the view is valid whatever was reported.
    let Some(view) = view else {
        eprintln!("orf: the log has no `diff` event yet, so there is no view");
        return outcome(&diagnostics);
    };
    match io::stdout().lock().write_all(to_pretty(&view).as_bytes()) {
        Ok(()) if has_errors(&diagnostics) => FAILED,
        Ok(()) => OK,
        Err(error) => {
            eprintln!("orf: cannot write the view: {error}");
            USAGE_OR_IO
        }
    }
}

/// Fold one log under a ref, or the files together (ORF 4.1: sources are folded as one log).
/// A parse finding of one of several files names the file.
fn load_all(logs: Vec<PathBuf>, at: RefArgs) -> Result<(Option<Value>, Vec<Diagnostic>), u8> {
    if logs.len() <= 1 {
        return load(logs.into_iter().next(), at);
    }
    if at.repo.is_some() {
        return Err(usage("--repo goes with --ref"));
    }
    let mut sources = Vec::new();
    let mut diagnostics = Vec::new();
    for path in &logs {
        let (events, found) = parse_log(&Log::File(path.clone()).bytes()?);
        diagnostics.extend(found.into_iter().map(|mut d| {
            d.at = format!("{} {}", path.display(), d.at);
            d
        }));
        sources.push(events);
    }
    let folded = fold_sources(&sources);
    diagnostics.extend(folded.diagnostics);
    Ok((folded.view, diagnostics))
}

fn run_check(log: Option<PathBuf>, at: RefArgs, check: &CheckCommand) -> u8 {
    // An unusable diff is a usage error, before the log is read.
    let diff = match check {
        CheckCommand::EveryHunk { diff, .. } => match read(diff).and_then(|text| {
            parse_unified_diff(&text).map_err(|error| {
                eprintln!("orf: {}: {error}", diff.display());
                USAGE_OR_IO
            })
        }) {
            Ok(parsed) => Some(parsed),
            Err(code) => return code,
        },
        _ => None,
    };
    let (view, diagnostics) = match load(log, at) {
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
            .map(|failure| match failure {
                Failure::NotBelow { .. } => format!("tag-below: {failure}, not below {value}"),
                Failure::NoValue { .. } => format!("tag-below: {failure}"),
            })
            .collect(),
        CheckCommand::HasTag { id } => {
            if has_tag(&view, id) {
                Vec::new()
            } else {
                vec![format!("has-tag: {}", Failure::NoValue { id: id.clone() })]
            }
        }
        CheckCommand::EveryHunk { id, .. } => match &diff {
            Some(diff) => every_hunk(&view, diff, id)
                .into_iter()
                .map(|failure| format!("every-hunk: {failure}"))
                .collect(),
            None => unreachable!("the diff was read above"),
        },
    };
    for failure in &failures {
        eprintln!("{failure}");
    }
    if failures.is_empty() { OK } else { FAILED }
}

/// Fold the log; its diagnostics are those of reading it and of the fold.
fn load(log: Option<PathBuf>, at: RefArgs) -> Result<(Option<Value>, Vec<Diagnostic>), u8> {
    let (events, mut diagnostics) = parse_log(&Log::locate(log, at)?.bytes()?);
    let folded = fold(&events);
    diagnostics.extend(folded.diagnostics);
    Ok((folded.view, diagnostics))
}

/// Report the diagnostics; the view survives only when none of them is an error, so a gate or
/// an export never passes on a log that had events left out.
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

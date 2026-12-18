//! `factory review append`: a worker's only way to the run's review log (DESIGN §4).

use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::ExitCode;

use clap::Subcommand;
use orf::{AppendError, RefLog};
use runtime::{Clock, PsProcesses, SystemClock, WorkerProcess};
use serde_json::{Value, json};

const APPENDED: u8 = 0;
const REFUSED: u8 = 1;
const OTHER: u8 = 2;

#[derive(Subcommand, Debug)]
pub enum ReviewCommand {
    /// Append one ORF event to the review of the run whose worker you are, as that worker.
    ///
    /// `actor`, `at`, the author of a review or comment and every tag's `by` are set to you;
    /// `eid` when missing, and a review's `head` to the diff's when missing. Exit codes: 0 appended; 1 refused by ORF's writer rules; 2 anything
    /// else, also when not called from a worker.
    Append {
        /// A file holding the event, `-` to read it from stdin, or the JSON event itself.
        event: String,
    },
}

pub fn run(command: ReviewCommand) -> ExitCode {
    let ReviewCommand::Append { event } = command;
    match append(&event) {
        Ok(()) => ExitCode::from(APPENDED),
        Err((code, message)) => {
            eprintln!("factory review append: {message}");
            ExitCode::from(code)
        }
    }
}

/// The worker whose process tree this process is in, or why there is none. `patient` for a
/// command only workers give, which may come before the launcher has recorded the worker.
pub fn calling_worker(
    patient: bool,
) -> Result<Option<(std::path::PathBuf, WorkerProcess)>, String> {
    let here = std::env::current_dir().map_err(|e| e.to_string())?;
    let Ok(repo) = runtime::product_repo(&here) else {
        return Ok(None);
    };
    let find = if patient {
        runtime::find_worker_patiently
    } else {
        runtime::find_worker
    };
    let found = find(&repo, &PsProcesses).map_err(|e| e.to_string())?;
    Ok(found.map(|worker| (repo, worker)))
}

fn append(source: &str) -> Result<(), (u8, String)> {
    let other = |message: String| (OTHER, message);
    let Some((repo, worker)) = calling_worker(true).map_err(other)? else {
        return Err(other(
            "this command is for workers the runtime started, and this is not one; a person appends with `factory orf append --ref refs/orf/<run> <event>`".into(),
        ));
    };
    let state = worker.store.state().map_err(|e| other(e.to_string()))?;
    let loaded = profile::load(Path::new(&state.factory.reference));
    let factory = loaded
        .factory
        .filter(|f| f.name == state.factory.name && f.version == state.factory.version)
        .ok_or_else(|| {
            other(format!(
                "the run's factory {} {} can't be loaded from {}",
                state.factory.name, state.factory.version, state.factory.reference
            ))
        })?;
    let name = factory
        .blueprint
        .stage(&worker.stage)
        .map(|stage| stage.worker.clone())
        .ok_or_else(|| other(format!("stage {} is not in the factory", worker.stage)))?;
    let version = factory
        .workers
        .get(&name)
        .map(|w| w.version.clone())
        .ok_or_else(|| other(format!("worker {name} is not in the factory")))?;

    let mut event = read_event(source).map_err(other)?;
    runtime::sign(&mut event, &name, &version, &SystemClock.now()).map_err(other)?;
    let log = RefLog::new(&repo, &format!("refs/orf/{}", worker.run))
        .map_err(|e| other(e.to_string()))?;
    let text = log
        .read()
        .map_err(|e| other(e.to_string()))?
        .map(|snapshot| snapshot.text)
        .unwrap_or_default();
    runtime::fill_head(&mut event, &text);
    if event.get("eid").is_none() {
        let (events, _) = orf::parse_log(&text);
        let mut number = events.len() + 1;
        let eid = loop {
            // The pid keeps two appends of one worker at the same moment apart.
            let eid = format!(
                "{name}:{}-{}:{}-{number}",
                worker.stage,
                worker.round,
                std::process::id()
            );
            if !events.iter().any(|e| e["eid"] == eid.as_str()) {
                break eid;
            }
            number += 1;
        };
        if let Some(fields) = event.as_object_mut() {
            fields.insert("eid".into(), json!(eid));
        }
    }
    match log.append(&event) {
        Ok(_) => {
            println!("{}", event["eid"].as_str().unwrap_or_default());
            Ok(())
        }
        Err(AppendError::Refused(diagnostics)) => {
            let lines: Vec<String> = diagnostics.iter().map(ToString::to_string).collect();
            Err((REFUSED, lines.join("\n")))
        }
        Err(error) => Err(other(error.to_string())),
    }
}

fn read_event(source: &str) -> Result<Value, String> {
    let (what, text) = if source == "-" {
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .map_err(|e| format!("stdin: {e}"))?;
        ("stdin".to_string(), text)
    } else if source.trim_start().starts_with('{') {
        ("the argument".to_string(), source.to_string())
    } else {
        let text = fs::read_to_string(source).map_err(|e| format!("{source}: {e}"))?;
        (source.to_string(), text)
    };
    serde_json::from_str(&text).map_err(|e| format!("{what} is not one JSON value: {e}"))
}

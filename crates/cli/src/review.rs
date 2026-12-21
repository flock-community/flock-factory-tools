//! `factory review append`: a worker's only way to the run's review log (DESIGN §4).

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use clap::Subcommand;
use runtime::{
    Clock, NotAppended, Phase, PsProcesses, RefReview, Store, SystemClock, WorkerProcess,
};
use serde_json::Value;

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
pub fn calling_worker(patient: bool) -> Result<Option<(PathBuf, WorkerProcess)>, String> {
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
    if let Some(outbox) = std::env::var_os(runtime::OUTBOX) {
        return through_outbox(Path::new(&outbox), source);
    }
    let other = |message: String| (OTHER, message);
    let Some((repo, worker)) = calling_worker(true).map_err(other)? else {
        return Err(other(
            "this command is for workers the runtime started, and this is not one; a person appends with `factory orf append --ref refs/orf/<run> <event>`".into(),
        ));
    };
    let state = worker.store.state().map_err(|e| other(e.to_string()))?;
    let factory = crate::run::run_factory(&worker.store, &state).map_err(other)?;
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

    let event = read_event(source).map_err(other)?;
    let review = RefReview::new(&repo, &worker.run).map_err(|e| other(e.to_string()))?;
    // The pid keeps two appends of one worker at the same moment apart.
    let salt = std::process::id().to_string();
    let who = runtime::Appender {
        worker: &name,
        version: &version,
        stage: &worker.stage,
        round: worker.round,
        salt: &salt,
    };
    match runtime::append_as(&review, &factory, event, &who, &SystemClock.now()) {
        Ok(eid) => {
            println!("{eid}");
            Ok(())
        }
        Err(NotAppended::Refused(lines)) => Err((REFUSED, lines)),
        Err(NotAppended::Other(message)) => Err(other(message)),
    }
}

/// How long a confined worker waits for the driver to answer: it serves its outboxes every
/// few milliseconds while a worker runs, so only a driver that is gone takes this long.
const REPLY_WAIT: Duration = Duration::from_secs(600);
const LOOK_AGAIN: Duration = Duration::from_millis(20);

/// DESIGN §8: under confinement the log's ref is read-only, so the event goes to the driver
/// through this start's outbox, and the driver's reply is printed as this command would.
/// Who appends follows from the outbox, not from anything in the request.
fn through_outbox(outbox: &Path, source: &str) -> Result<(), (u8, String)> {
    let other = |message: String| (OTHER, message);
    let event = read_event(source).map_err(other)?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    let id = format!("{nanos:024}-{}", std::process::id());
    let request = outbox.join(format!("{id}{}", runtime::REQUEST));
    let reply = outbox.join(format!("{id}{}", runtime::REPLY));
    let temp = outbox.join(format!("{id}.request.tmp"));
    fs::write(&temp, event.to_string())
        .and_then(|()| fs::rename(&temp, &request))
        .map_err(|e| {
            other(format!(
                "cannot hand the event to the driver in {}: {e}",
                outbox.display()
            ))
        })?;
    let since = Instant::now();
    let text = loop {
        if let Ok(text) = fs::read_to_string(&reply) {
            break text;
        }
        if since.elapsed() > REPLY_WAIT {
            return Err(other(format!(
                "the driver did not answer in {} s; nothing was appended",
                REPLY_WAIT.as_secs()
            )));
        }
        thread::sleep(LOOK_AGAIN);
    };
    let _ = fs::remove_file(&request);
    let _ = fs::remove_file(&reply);
    let answer: Value = serde_json::from_str(&text)
        .map_err(|e| other(format!("the driver's reply is not JSON: {e}")))?;
    print!("{}", answer["stdout"].as_str().unwrap_or_default());
    match answer["code"].as_u64() {
        Some(0) => Ok(()),
        code => Err((
            code.and_then(|c| u8::try_from(c).ok()).unwrap_or(OTHER),
            answer["stderr"].as_str().unwrap_or_default().to_string(),
        )),
    }
}

/// The worker a confined process belongs to, from what its launcher put in the environment:
/// the walk up the parent processes ends at the confinement's own first process. `None` outside
/// a confined stage start, or when that stage no longer runs in that round.
pub fn confined_worker() -> Result<Option<(PathBuf, WorkerProcess)>, String> {
    let var = |name: &str| std::env::var_os(name).map(|v| v.to_string_lossy().into_owned());
    let (Some(dir), Some(stage), Some(round)) = (
        var(runtime::RUN_DIR),
        var(runtime::STAGE),
        var(runtime::ROUND),
    ) else {
        return Ok(None);
    };
    let Ok(round) = round.parse::<u64>() else {
        return Ok(None);
    };
    let store = Store::open(&dir);
    let state = store.state().map_err(|e| e.to_string())?;
    let running = state
        .stages
        .get(&stage)
        .is_some_and(|node| node.round == round && node.phase == Phase::Running);
    if !running {
        return Ok(None);
    }
    let here = std::env::current_dir().map_err(|e| e.to_string())?;
    let repo = runtime::product_repo(&here).map_err(|e| e.to_string())?;
    Ok(Some((
        repo,
        WorkerProcess {
            run: state.id.clone(),
            store,
            stage,
            round,
            pid: 0,
        },
    )))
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

//! Who is calling: a worker the runtime started, found by walking up the caller's parent
//! processes to a `pid` file the launcher wrote (DESIGN §4). There is no token, so a worker
//! has nothing to read, forge or pass on.

use std::fs;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use crate::error::Error;
use crate::seam::Processes;
use crate::state::Phase;
use crate::store::{LockFile, Store};

/// More ancestors than any shell, harness and tool call nest.
const MAX_DEPTH: usize = 64;

/// A worker process, and the run and stage it was started for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerProcess {
    /// The run.
    pub run: String,
    /// The run's directory.
    pub store: Store,
    /// The stage whose worker it is.
    pub stage: String,
    /// The stage's round.
    pub round: u64,
    /// The worker's process id, as its `pid` file records it.
    pub pid: u32,
}

/// How long [`find_worker_patiently`] looks again: a worker's first command can come before
/// its launcher has written the `pid` file, never this much later.
const PATIENCE: Duration = Duration::from_millis(300);
const LOOK_AGAIN: Duration = Duration::from_millis(30);

/// [`find_worker`], looking again for up to [`PATIENCE`] while nothing is found. For a
/// command only workers give; a hook that runs on every tool call can't wait.
pub fn find_worker_patiently(
    repo: &Path,
    processes: &dyn Processes,
) -> Result<Option<WorkerProcess>, Error> {
    let since = Instant::now();
    loop {
        let found = find_worker(repo, processes)?;
        if found.is_some() || since.elapsed() >= PATIENCE {
            return Ok(found);
        }
        thread::sleep(LOOK_AGAIN);
    }
}

/// The worker whose process tree the caller is in, among the runs of the product repository
/// `repo`, or `None` when the caller is in no worker's tree. Only a stage's worker counts, not
/// the foreman choosing an edge, and only while the run says that stage runs.
pub fn find_worker(repo: &Path, processes: &dyn Processes) -> Result<Option<WorkerProcess>, Error> {
    let seam = |source| Error::Seam {
        seam: "process table",
        source,
    };
    let workers = recorded(repo);
    if workers.is_empty() {
        return Ok(None);
    }
    let mut pid = processes.own_pid();
    for _ in 0..MAX_DEPTH {
        for (store, dir, held) in workers.iter().filter(|(_, _, held)| held.pid == pid) {
            // A record without a start time is the launcher's first, written right after
            // the spawn: its pid is this ancestor's, not yet one reused by another process.
            if !held.started.is_empty()
                && processes.start_time(pid).map_err(seam)?.as_ref() != Some(&held.started)
            {
                continue;
            }
            if let Some(found) = identify(store, dir, pid)? {
                return Ok(Some(found));
            }
        }
        match processes.parent(pid).map_err(seam)? {
            Some(parent) if parent > 1 && parent != pid => pid = parent,
            _ => break,
        }
    }
    Ok(None)
}

/// Every readable `.factory/runs/*/workers/*/pid`, with its run and its directory's name.
fn recorded(repo: &Path) -> Vec<(Store, String, LockFile)> {
    let mut found = Vec::new();
    let Ok(runs) = fs::read_dir(repo.join(".factory").join("runs")) else {
        return found;
    };
    for run in runs.flatten() {
        let Ok(dirs) = fs::read_dir(run.path().join("workers")) else {
            continue;
        };
        for dir in dirs.flatten() {
            let held = fs::read_to_string(dir.path().join("pid"))
                .ok()
                .and_then(|text| serde_json::from_str::<LockFile>(&text).ok());
            if let Some(held) = held {
                let name = dir.file_name().to_string_lossy().into_owned();
                found.push((Store::open(run.path()), name, held));
            }
        }
    }
    found
}

/// `workers/<stage>-<round>/` of a stage that runs in that round.
fn identify(store: &Store, dir: &str, pid: u32) -> Result<Option<WorkerProcess>, Error> {
    let state = store.state()?;
    let found = state.stages.iter().find(|(name, node)| {
        format!("{name}-{}", node.round) == dir && node.phase == Phase::Running
    });
    Ok(found.map(|(stage, node)| WorkerProcess {
        run: state.id.clone(),
        store: store.clone(),
        stage: stage.clone(),
        round: node.round,
        pid,
    }))
}

//! What each worker printed, kept as `output.jsonl` beside its input. It can hold code and secrets, so
//! only its owner reads it; it can grow large, so the oldest finished runs lose theirs first.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use crate::store::Store;

/// The file in a worker's directory.
pub const OUTPUT: &str = "output.jsonl";
/// Left in its place once it was removed to save space.
pub const OUTPUT_REMOVED: &str = "output.removed";

/// The worker's `output.jsonl`, to append to.
pub fn output_log(worker_dir: &Path) -> io::Result<File> {
    fs::create_dir_all(worker_dir)?;
    OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(worker_dir.join(OUTPUT))
}

/// Removes outputs until those of all runs in `runs` take at most `max` bytes together: a whole run
/// at a time, the oldest first, and only of runs that are over. Everything else a run has stays.
pub fn trim_logs(runs: &Path, max: u64) -> io::Result<()> {
    let mut kept: Vec<(PathBuf, Vec<PathBuf>, u64)> = Vec::new();
    for run in folders(runs)? {
        let logs: Vec<PathBuf> = folders(&run.join("workers"))?
            .into_iter()
            .map(|dir| dir.join(OUTPUT))
            .collect();
        let size = logs.iter().filter_map(|log| fs::metadata(log).ok());
        let size = size.map(|meta| meta.len()).sum();
        kept.push((run, logs, size));
    }
    let mut total: u64 = kept.iter().map(|(_, _, size)| size).sum();
    // Run ids are start times.
    kept.sort();
    for (run, logs, size) in kept {
        if total <= max {
            break;
        }
        // Read only here: it takes the whole of a run's events.
        let over = Store::open(&run).state().is_ok_and(|s| s.status.finished());
        if size == 0 || !over {
            continue;
        }
        for log in logs.iter().filter(|log| log.is_file()) {
            fs::write(log.with_file_name(OUTPUT_REMOVED), "")?;
            match fs::remove_file(log) {
                // Another driver was first.
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
        total -= size;
    }
    Ok(())
}

fn folders(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(dir) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let paths = entries.flatten().map(|entry| entry.path());
    Ok(paths.filter(|path| path.is_dir()).collect())
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::os::unix::fs::PermissionsExt;

    use serde_json::json;

    use super::*;

    fn run(runs: &Path, id: &str, over: bool) -> PathBuf {
        let at = "2026-12-24T10:00:00Z";
        let mut events = vec![json!({
            "at": at, "type": "run-created", "id": id, "ticket": null, "branch": "b", "input": "x",
            "factory": { "ref": "f", "name": "f", "version": "1.0.0" },
        })];
        if over {
            events.push(json!({ "at": at, "type": "run-started", "base": "a", "head": "a" }));
            events.push(json!({ "at": at, "type": "run-done" }));
        }
        let worker = runs.join(id).join("workers/build-1");
        let mut log = output_log(&worker).unwrap();
        log.write_all(&[b'x'; 100]).unwrap();
        let events: String = events.iter().map(|e| format!("{e}\n")).collect();
        fs::write(runs.join(id).join("events.jsonl"), events).unwrap();
        worker
    }

    #[test]
    fn the_oldest_finished_runs_lose_their_outputs_and_nothing_else() {
        let runs = std::env::temp_dir().join(format!("factory-logs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&runs);
        trim_logs(&runs, 0).unwrap();
        let going = run(&runs, "20261224-100000", false);
        let oldest = run(&runs, "20261224-110000", true);
        let latest = run(&runs, "20261224-120000", true);
        let mode = fs::metadata(going.join(OUTPUT)).unwrap().permissions();
        assert_eq!(mode.mode() & 0o777, 0o600);

        trim_logs(&runs, 300).unwrap();
        assert!(oldest.join(OUTPUT).exists(), "there is room for all");
        trim_logs(&runs, 299).unwrap();
        assert!(!oldest.join(OUTPUT).exists() && oldest.join(OUTPUT_REMOVED).exists());
        assert!(latest.join(OUTPUT).exists());
        trim_logs(&runs, 0).unwrap();
        assert!(!latest.join(OUTPUT).exists());
        assert!(going.join(OUTPUT).exists(), "it is not over");
        assert!(runs.join("20261224-110000/events.jsonl").exists());
        fs::remove_dir_all(&runs).unwrap();
    }
}

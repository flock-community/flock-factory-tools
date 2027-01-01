//! The run directory of DESIGN §3, as files. The driver is the only writer of everything in it
//! except `answers/` and `closed/`.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::documents::Handout;
use crate::error::Error;
use crate::event::Record;
use crate::seam::{CommandResult, Processes};
use crate::state::{AnswerSource, RunState, rebuild};

/// One run's directory, `.factory/runs/<run-id>/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Store {
    dir: PathBuf,
}

/// `answers/<id>.json`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub(crate) struct AnswerFile {
    pub id: String,
    pub answer: String,
    pub notes: Option<String>,
    /// `None` in a file from before answers had a source: unknown, not a terminal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<AnswerSource>,
}

/// `closed/<n>.json`: a review thread a person closed, written once by `run close`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub(crate) struct CloseFile {
    pub thread: String,
    pub status: String,
    pub reason: String,
    pub source: AnswerSource,
}

/// `lock`, and a worker's `pid` file.
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
pub(crate) struct LockFile {
    pub pid: u32,
    /// Empty in a worker's first record, written before `ps` could be asked: it matches no
    /// process's start time, so nothing is ever ended on its word.
    #[serde(default)]
    pub started: String,
}

/// The run's lock, held by this process until dropped.
pub(crate) struct Lock {
    dir: PathBuf,
    content: String,
}

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> Error {
    let path = path.to_path_buf();
    move |source| Error::Io { path, source }
}

/// Serialises the short moments in which a directory's lock file or run list is read and
/// changed. Not the run's lock: that one is `lock`, with a process id, as DESIGN §3 has it.
pub(crate) fn exclusive(dir: &Path) -> Result<File, Error> {
    let guard = File::open(dir).map_err(io_error(dir))?;
    guard.lock().map_err(io_error(dir))?;
    Ok(guard)
}

impl Store {
    /// The store of the run in this directory. Nothing is read yet.
    pub fn open(dir: impl Into<PathBuf>) -> Store {
        Store { dir: dir.into() }
    }

    /// The run directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Holds off every other holder until dropped. The driver holds it while it appends a step,
    /// `run close` while it checks the run is not over and records the close: so a close is
    /// either recorded before the step that ends the run, or refused.
    pub(crate) fn guard(&self) -> Result<File, Error> {
        exclusive(&self.dir)
    }

    /// `worktree/`: the run's git worktree.
    pub fn worktree(&self) -> PathBuf {
        self.dir.join("worktree")
    }

    /// `factory/`: the factory tree the run was started with.
    pub fn factory_copy(&self) -> PathBuf {
        self.dir.join("factory")
    }

    /// `synced/`: what `sync` wrote for the workers when the run started, laid out as in the
    /// product repository (`.factory/sync.lock`, `.factory/workers/<name>/`,
    /// `.claude/factory.json`).
    pub fn synced_copy(&self) -> PathBuf {
        self.dir.join("synced")
    }

    /// `addons/`: the accepted add-ons of the commit the run started from, at their paths in
    /// the product repository.
    pub fn addons_copy(&self) -> PathBuf {
        self.dir.join("addons")
    }

    fn documents_file(&self) -> PathBuf {
        self.dir.join("documents.json")
    }

    /// `documents.json`: what each worker is given of the product's documents, as they are at
    /// the commit the run started from. Empty for a run of a factory without `x-documents`.
    pub(crate) fn documents(&self) -> Result<BTreeMap<String, Handout>, Error> {
        let path = self.documents_file();
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(error) => return Err(io_error(&path)(error)),
        };
        serde_json::from_str(&text).map_err(|error| Error::Corrupt {
            path,
            message: error.to_string(),
        })
    }

    pub(crate) fn write_documents(
        &self,
        documents: &BTreeMap<String, Handout>,
    ) -> Result<(), Error> {
        let path = self.documents_file();
        let text = serde_json::to_string_pretty(documents).map_err(io::Error::from);
        self.write(&path, &(text.map_err(io_error(&path))? + "\n"))
    }

    /// Where the run's factory is loaded from: its own copy, or, for a run created before runs
    /// kept one, the directory recorded at `run start`, as it is now.
    pub fn factory_dir(&self, state: &RunState) -> PathBuf {
        if state.factory.kept {
            self.factory_copy()
        } else {
            PathBuf::from(&state.factory.reference)
        }
    }

    /// `workers/<stage>-<n>/`.
    pub fn worker_dir(&self, stage: &str, round: u64) -> PathBuf {
        self.dir.join("workers").join(format!("{stage}-{round}"))
    }

    fn events_file(&self) -> PathBuf {
        self.dir.join("events.jsonl")
    }

    fn state_file(&self) -> PathBuf {
        self.dir.join("run.json")
    }

    fn answer_file(&self, id: &str) -> PathBuf {
        self.dir.join("answers").join(format!("{id}.json"))
    }

    /// Every line of `events.jsonl`.
    pub fn events(&self) -> Result<Vec<Record>, Error> {
        let path = self.events_file();
        let text = fs::read(&path).map_err(io_error(&path))?;
        let whole = &text[..whole_until(&text)];
        parse_events(&path, &String::from_utf8_lossy(whole))
    }

    /// The whole lines of `events.jsonl`, for a reader beside the driver: it can look in the
    /// middle of an append, and what is not a whole line yet is there at its next look.
    pub(crate) fn whole_events(&self) -> Result<Vec<Record>, Error> {
        let path = self.events_file();
        let mut bytes = fs::read(&path).map_err(io_error(&path))?;
        let end = bytes
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |at| at + 1);
        bytes.truncate(end);
        let text = String::from_utf8(bytes)
            .map_err(|error| io_error(&path)(io::Error::new(io::ErrorKind::InvalidData, error)))?;
        parse_events(&path, &text)
    }

    /// The run's state. The events are the truth; `run.json` is their snapshot, and one that
    /// is missing or behind (a driver died between the two writes) is not used.
    pub fn state(&self) -> Result<RunState, Error> {
        let events = self.events()?;
        rebuild(events.iter().map(|record| &record.event)).ok_or_else(|| Error::Corrupt {
            path: self.events_file(),
            message: "the first event is not run-created".into(),
        })
    }

    /// What `run.json` holds, if it can be read.
    pub(crate) fn snapshot(&self) -> Option<RunState> {
        from_json(&fs::read_to_string(self.state_file()).ok()?).ok()
    }

    /// Replaces `run.json` in one step, so a reader never sees half of it.
    pub(crate) fn write_state(&self, state: &RunState) -> Result<(), Error> {
        let (path, temp) = (self.state_file(), self.dir.join("run.json.tmp"));
        let text = serde_json::to_string_pretty(state).map_err(io::Error::from);
        let text = text.map_err(io_error(&path))?;
        write_through(&temp, &(text + "\n")).map_err(io_error(&temp))?;
        fs::rename(&temp, &path).map_err(io_error(&path))
    }

    /// Appends the events of one step in one write, so a step is in the file whole or not.
    pub(crate) fn append(&self, records: &[Record]) -> Result<(), Error> {
        let path = self.events_file();
        let mut lines = String::new();
        for record in records {
            let line = serde_json::to_string(record).map_err(io::Error::from);
            lines.push_str(&line.map_err(io_error(&path))?);
            lines.push('\n');
        }
        let write = || -> io::Result<()> {
            let mut file = OpenOptions::new()
                .read(true)
                .append(true)
                .create(true)
                .open(&path)?;
            let mut before = Vec::new();
            file.read_to_end(&mut before)?;
            let whole = whole_until(&before);
            if whole < before.len() {
                file.set_len(whole as u64)?;
            } else if !before.is_empty() && !before.ends_with(b"\n") {
                file.write_all(b"\n")?;
            }
            file.write_all(lines.as_bytes())?;
            file.sync_data()
        };
        write().map_err(io_error(&path))
    }

    /// Writes a file, with its directory.
    pub(crate) fn write(&self, path: &Path, text: &str) -> Result<(), Error> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(io_error(parent))?;
        }
        write_through(path, text).map_err(io_error(path))
    }

    /// Adds one `run` check's or analyser's output to `checks/<stage>-<n>.log`.
    pub(crate) fn log_check(
        &self,
        stage: &Option<String>,
        round: u64,
        command: &str,
        result: &CommandResult,
    ) -> Result<(), Error> {
        let name = match stage {
            Some(stage) => format!("{stage}-{round}.log"),
            None => "start.log".to_string(),
        };
        let path = self.dir.join("checks").join(name);
        let mut text = fs::read_to_string(&path).unwrap_or_default();
        text.push_str(&format!("$ {command}\n"));
        for printed in [&result.output, &result.stdout] {
            text.push_str(printed);
            if !printed.is_empty() && !printed.ends_with('\n') {
                text.push('\n');
            }
        }
        text.push_str(if result.passed {
            "-- passed\n"
        } else if result.interrupted {
            "-- interrupted\n"
        } else {
            "-- failed\n"
        });
        self.write(&path, &text)
    }

    /// Every `pid` file under `workers/`, with the process it names when it can be read.
    pub(crate) fn worker_pids(&self) -> Result<Vec<(PathBuf, Option<LockFile>)>, Error> {
        let mut found = Vec::new();
        let mut dirs = vec![self.dir.join("workers")];
        while let Some(dir) = dirs.pop() {
            let entries = match fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(io_error(&dir)(error)),
            };
            for entry in entries {
                let path = entry.map_err(io_error(&dir))?.path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path.file_name().is_some_and(|name| name == "pid") {
                    let held = fs::read_to_string(&path)
                        .ok()
                        .and_then(|text| serde_json::from_str(&text).ok());
                    found.push((path, held));
                }
            }
        }
        found.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(found)
    }

    /// Every `closed/<n>.json`, by number.
    pub(crate) fn closes(&self) -> Result<Vec<(String, CloseFile)>, Error> {
        let dir = self.dir.join("closed");
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(io_error(&dir)(error)),
        };
        let mut found = Vec::new();
        for entry in entries {
            let path = entry.map_err(io_error(&dir))?.path();
            let Some(number) = path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_suffix(".json"))
                .and_then(|n| n.parse::<u64>().ok())
            else {
                continue;
            };
            let text = fs::read_to_string(&path).map_err(io_error(&path))?;
            let file = serde_json::from_str(&text).map_err(|error| Error::Corrupt {
                path: path.clone(),
                message: error.to_string(),
            })?;
            found.push((number, file));
        }
        found.sort_by_key(|(number, _)| *number);
        Ok(found
            .into_iter()
            .map(|(number, file)| (number.to_string(), file))
            .collect())
    }

    /// Writes the next `closed/<n>.json`, whole, and returns its number.
    pub(crate) fn write_close(&self, close: &CloseFile) -> Result<String, Error> {
        let text = serde_json::to_string(close).map_err(io::Error::from);
        let dir = self.dir.join("closed");
        let text = text.map_err(io_error(&dir))? + "\n";
        let mut number = self.closes()?.len() + 1;
        loop {
            let path = dir.join(format!("{number}.json"));
            let temp = path.with_extension(format!("{}.tmp", std::process::id()));
            self.write(&temp, &text)?;
            // Like `create_new`: two closes at once get two numbers.
            let linked = fs::hard_link(&temp, &path);
            let _ = fs::remove_file(&temp);
            match linked {
                Ok(()) => return Ok(number.to_string()),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => number += 1,
                Err(error) => return Err(io_error(&path)(error)),
            }
        }
    }

    pub(crate) fn has_answer(&self, id: &str) -> bool {
        self.answer_file(id).exists()
    }

    pub(crate) fn read_answer(&self, id: &str) -> Result<Option<AnswerFile>, Error> {
        let path = self.answer_file(id);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error(&path)(error)),
        };
        match serde_json::from_str::<AnswerFile>(&text) {
            Ok(answer) if answer.id == id => Ok(Some(answer)),
            Ok(_) => Err(Error::Corrupt {
                path,
                message: "the answer is for another id".into(),
            }),
            Err(error) => Err(Error::Corrupt {
                path,
                message: error.to_string(),
            }),
        }
    }

    /// Writes `answers/<id>.json` once. The file appears whole or not at all: a driver that
    /// polls must never read half an answer.
    pub(crate) fn write_answer(&self, answer: &AnswerFile) -> Result<(), Error> {
        let path = self.answer_file(&answer.id);
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        let text = serde_json::to_string(answer).map_err(io::Error::from);
        self.write(&temp, &(text.map_err(io_error(&path))? + "\n"))?;
        // Like `create_new`, a hard link fails when the name exists.
        let linked = fs::hard_link(&temp, &path);
        let _ = fs::remove_file(&temp);
        match linked {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                Err(Error::AlreadyAnswered {
                    id: answer.id.clone(),
                })
            }
            Err(error) => Err(io_error(&path)(error)),
        }
    }

    /// Who drives the run, by `lock`: its process, a process that is gone or whose id now
    /// belongs to a process with another start time (the lock `drive` refuses and `resume`
    /// takes over), or nobody, since a driver that stops removes its lock.
    pub fn driver(&self, processes: &dyn Processes) -> Result<DriverLock, Error> {
        let path = self.dir.join("lock");
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(DriverLock::Absent),
            Err(error) => return Err(io_error(&path)(error)),
        };
        let Ok(held) = serde_json::from_str::<LockFile>(&text) else {
            return Ok(DriverLock::Stale(0));
        };
        let started = processes
            .start_time(held.pid)
            .map_err(|source| Error::Seam {
                seam: "process table",
                source,
            })?;
        Ok(if started == Some(held.started) {
            DriverLock::Held(held.pid)
        } else {
            DriverLock::Stale(held.pid)
        })
    }

    /// Takes `lock` for this process. Refused while the process in it is alive with the start
    /// time in it. A lock whose process is gone, or whose process id belongs to a process with
    /// another start time, is stale: taken over with `takeover`, refused without.
    pub(crate) fn lock(&self, processes: &dyn Processes, takeover: bool) -> Result<Lock, Error> {
        let seam = |source| Error::Seam {
            seam: "process table",
            source,
        };
        let _guard = exclusive(&self.dir)?;
        let path = self.dir.join("lock");
        match fs::read_to_string(&path) {
            Ok(text) => {
                // A lock nobody can read names no process: stale.
                let held: Option<LockFile> = serde_json::from_str(&text).ok();
                let pid = held.as_ref().map_or(0, |held| held.pid);
                if let Some(held) = held
                    && processes.start_time(held.pid).map_err(seam)? == Some(held.started)
                {
                    return Err(Error::Locked { pid });
                }
                if !takeover {
                    return Err(Error::StaleLock { pid });
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_error(&path)(error)),
        }
        let pid = processes.own_pid();
        let started = processes.start_time(pid).map_err(seam)?.ok_or_else(|| {
            seam(format!("process {pid}, this one, is not in the process table").into())
        })?;
        let content = serde_json::to_string(&LockFile { pid, started }).map_err(io::Error::from);
        let content = content.map_err(io_error(&path))?;
        fs::write(&path, &content).map_err(io_error(&path))?;
        Ok(Lock {
            dir: self.dir.clone(),
            content,
        })
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _guard = exclusive(&self.dir);
        let path = self.dir.join("lock");
        // Only our own: after a takeover the file is someone else's.
        if fs::read_to_string(&path).is_ok_and(|text| text == self.content) {
            let _ = fs::remove_file(&path);
        }
    }
}

/// Writes a file and waits until the disk has it: a rename after it must not come first when the
/// machine loses its power.
pub(crate) fn write_through(path: &Path, text: &str) -> io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()
}

/// Where the last whole event ends: a machine that lost its power can leave a part of one.
fn whole_until(events: &[u8]) -> usize {
    let line = events
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |at| at + 1);
    match serde_json::from_slice::<serde_json::Value>(&events[line..]) {
        Ok(_) => events.len(),
        Err(_) => line,
    }
}

fn parse_events(path: &Path, text: &str) -> Result<Vec<Record>, Error> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(index, line)| {
            from_json(line).map_err(|error| Error::Corrupt {
                path: path.to_path_buf(),
                message: format!("line {}: {error}", index + 1),
            })
        })
        .collect()
}

/// Who drives a run, as its `lock` says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriverLock {
    /// This process drives it.
    Held(u32),
    /// The process in the lock is gone; 0 when the lock can't be read.
    Stale(u32),
    /// No lock: nobody drives it.
    Absent,
}

/// Reads a runtime file through a `Value`. The workspace builds serde_json with
/// `arbitrary_precision` (ORF compares numbers by their digits), under which a number read straight
/// into a tagged or flattened type arrives as a map; through a `Value` it arrives as a number.
pub(crate) fn from_json<T: serde::de::DeserializeOwned>(text: &str) -> serde_json::Result<T> {
    serde_json::from_value(serde_json::from_str(text)?)
}

//! Products as `factory` leaves them on the disk, made with the runtime's own types where it lets
//! others make them, and otherwise line by line as `events.jsonl` has them.

#![allow(dead_code)]

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use runtime::{Clock, Keep, NewRun, QueueFile, Store, Ticket};
use serde_json::{Value, json};

pub const MINUTE: u64 = 60_000;

pub fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    u64::try_from(since.as_millis()).unwrap()
}

/// The profile's own example, the flock-factory of its time.
pub fn example_factory() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../profile/spec/open-factory-profile/examples/flock-factory")
        .canonicalize()
        .unwrap()
}

/// RFC 3339, from milliseconds since the epoch.
pub fn written(at: u64) -> String {
    // Days to a date, after Howard Hinnant's `civil_from_days`.
    let days = (at / 86_400_000) as i64 + 719_468;
    let era = days / 146_097;
    let of_era = days % 146_097;
    let year = (of_era - of_era / 1_460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let shifted = (5 * of_year + 2) / 153;
    let day = of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    let year = year + era * 400 + i64::from(month <= 2);
    let (seconds, millis) = (at / 1_000 % 86_400, at % 1_000);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        seconds / 3_600,
        seconds / 60 % 60,
        seconds % 60
    )
}

struct At(u64);

impl Clock for At {
    fn now(&self) -> String {
        written(self.0)
    }
}

/// A product repository, without git: nothing here asks for it.
pub struct Shop {
    pub repo: PathBuf,
}

impl Shop {
    pub fn new(repo: &Path) -> Shop {
        let _ = fs::remove_dir_all(repo);
        fs::create_dir_all(repo.join(".factory")).unwrap();
        Shop {
            repo: repo.canonicalize().unwrap(),
        }
    }

    pub fn add(&self, ticket: Ticket) {
        let added = QueueFile::of(&self.repo).change(|queue| queue.add(ticket));
        added.unwrap();
    }

    /// Changes a ticket that is in the queue.
    pub fn with(&self, key: &str, change: impl FnOnce(&mut Ticket)) {
        let changed = QueueFile::of(&self.repo).change(|queue| {
            change(queue.ticket_mut(key).unwrap());
            Ok(())
        });
        changed.unwrap();
    }

    /// A run that began `ago` minutes ago.
    pub fn run(
        &self,
        id: &str,
        factory: &Path,
        ticket: Option<&str>,
        input: &str,
        ago: u64,
    ) -> Script {
        let loaded = profile::load(factory);
        let factory_loaded = loaded.factory.expect("the factory loads");
        let at = now() - ago * MINUTE;
        let keep = Keep {
            factory: factory.to_path_buf(),
            ..Keep::default()
        };
        let new = NewRun {
            id,
            factory: &factory_loaded,
            factory_ref: &factory.display().to_string(),
            input,
            input_file: None,
            ticket,
            branch: &format!("factory/{id}"),
            started_from: Some("main"),
            keep: Some(&keep),
            entry: None,
            isolation: None,
        };
        let store = runtime::create(&self.repo.join(".factory/runs"), &new, &At(at)).unwrap();
        let mut script = Script { store, at };
        script.event(json!({ "type": "run-started", "base": "aaa", "head": "aaa" }));
        script
    }
}

/// A ticket with this key and this first line.
pub fn ticket(key: &str, title: &str, after: &[&str]) -> Ticket {
    Ticket {
        key: key.to_string(),
        input: format!("# {key}. {title}\n\n**Goal:** {title}."),
        after: after.iter().map(ToString::to_string).collect(),
        ..Ticket::default()
    }
}

/// A run's events, one after the other, with the time each took.
pub struct Script {
    pub store: Store,
    pub at: u64,
}

impl Script {
    pub fn event(&mut self, event: Value) -> &mut Self {
        let mut line = json!({ "at": written(self.at) });
        line.as_object_mut()
            .unwrap()
            .extend(event.as_object().unwrap().clone());
        let path = self.store.dir().join("events.jsonl");
        let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
        writeln!(file, "{line}").unwrap();
        self
    }

    pub fn later(&mut self, minutes: f64) -> &mut Self {
        self.at += (minutes * MINUTE as f64) as u64;
        self
    }

    /// The worker of `stage` starts, and has a process.
    pub fn starts(&mut self, stage: &str, worker: &str, round: u64) -> &mut Self {
        let dir = self.store.worker_dir(stage, round);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("pid"), "{}").unwrap();
        self.event(json!({
            "type": "stage-started", "stage": stage, "worker": worker, "round": round,
            "launch": 1, "session": "a-session", "mode": "start",
        }))
    }

    pub fn exits(
        &mut self,
        stage: &str,
        round: u64,
        minutes: f64,
        cost: f64,
        outcome: Value,
    ) -> &mut Self {
        let _ = fs::remove_file(self.store.worker_dir(stage, round).join("pid"));
        self.event(json!({
            "type": "worker-exited", "stage": stage, "round": round, "launch": 1,
            "session": "a-session", "exit_code": 0, "is_error": false, "timed_out": false,
            "cost_usd": cost, "turns": 12, "millis": (minutes * MINUTE as f64) as u64,
            "command_line": "claude --secret-of-the-command-line", "outcome": outcome,
        }))
    }

    /// The worker starts, works that long and says this.
    pub fn works(
        &mut self,
        stage: &str,
        worker: &str,
        round: u64,
        minutes: f64,
        cost: f64,
        summary: &str,
    ) -> &mut Self {
        self.starts(stage, worker, round).later(minutes).exits(
            stage,
            round,
            minutes,
            cost,
            json!({ "status": "done", "summary": summary }),
        )
    }

    /// The checks of `stage`: each with whether it passed, and what it printed.
    pub fn checks(&mut self, stage: &str, round: u64, checks: &[(&str, bool, &str)]) -> &mut Self {
        let results: Vec<Value> = checks
            .iter()
            .map(|(check, passed, detail)| {
                let millis = if check.starts_with("run: ") {
                    95_000
                } else {
                    0
                };
                json!({ "check": check, "passed": passed, "detail": detail, "millis": millis })
            })
            .collect();
        self.event(json!({
            "type": "checks-evaluated", "stage": stage, "round": round, "purpose": "checks", "results": results,
        }))
    }

    /// The last of its checks failed it.
    pub fn sent_back(
        &mut self,
        stage: &str,
        round: u64,
        to: &str,
        check: &str,
        detail: &str,
    ) -> &mut Self {
        self.checks(stage, round, &[(check, false, detail)]);
        self.event(json!({
            "type": "stage-failed", "stage": stage, "round": round, "to": to,
            "causes": [{ "kind": "check-failed", "stage": stage, "round": round, "check": check, "detail": detail }],
        }))
    }

    pub fn goes(&mut self, stage: Option<&str>, round: u64, to: &[&str]) -> &mut Self {
        self.event(json!({
            "type": "edges-followed", "stage": stage, "round": round, "to": to, "causes": [],
        }))
    }

    pub fn asks(&mut self, item: Value) -> &mut Self {
        let mut event = json!({ "type": "item-opened" });
        event
            .as_object_mut()
            .unwrap()
            .extend(item.as_object().unwrap().clone());
        self.event(event)
    }

    /// The run is over, with this pull request.
    pub fn done(&mut self, pull_request: &str) -> &mut Self {
        self.event(json!({ "type": "run-done" }));
        self.event(json!({ "type": "published", "pushed": true, "note": "", "pull_request": pull_request }))
    }

    /// This process drives it.
    pub fn driven(&mut self) -> &mut Self {
        use runtime::{Processes, PsProcesses};
        let pid = PsProcesses.own_pid();
        let started = PsProcesses.start_time(pid).unwrap().unwrap();
        let lock = json!({ "pid": pid, "started": started });
        fs::write(self.store.dir().join("lock"), lock.to_string()).unwrap();
        self
    }
}

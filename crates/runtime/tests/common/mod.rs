//! Scripted fakes for every seam, and a `World` that holds one run of the fixture factory.

#![allow(dead_code)]

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use profile::Factory;
use runtime::{
    AnswerSource, ChangedFile, Clock, CommandRequest, CommandResult, Commands, Driver, Error, Ids,
    Item, ItemKind, LaunchRequest, LaunchResult, Launcher, NewRun, Processes, Progress,
    Publication, PublishRequest, Publisher, Purpose, Record, Review, RunState, SeamResult, Seams,
    Store, Workspace, WriteRules,
};
use serde_json::{Value, json};

pub const INPUT: &str = "Add a price endpoint for a store.";

/// The flock-factory example tree, the blueprint every scenario runs on.
pub fn fixture() -> Factory {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../profile/spec/open-factory-profile/examples/flock-factory");
    let loaded = profile::load(&dir);
    assert!(!loaded.has_errors(), "{:?}", loaded.diagnostics);
    loaded.factory.expect("the fixture loads")
}

/// The fixture built as a factory must be now that a grade counts only for the head it was
/// given to (flock-factory 8.0.0): `qa-run` before `risk`, and `risk`, the stage that grades,
/// carries the `tagBelow` edge that `qa-run` had.
pub fn graded_last() -> Factory {
    let mut factory = fixture();
    let stages = &mut factory.blueprint.stages;
    let at =
        |stages: &[profile::Stage], name: &str| stages.iter().position(|s| s.name == name).unwrap();
    let (verify, risk, qa) = (
        at(stages, "verify-build"),
        at(stages, "risk"),
        at(stages, "qa-run"),
    );
    let edges = std::mem::replace(
        &mut stages[qa].to,
        profile::Edges::To(profile::Target::Stage("risk".into())),
    );
    stages[risk].to = edges;
    stages[verify].to = profile::Edges::To(profile::Target::Stage("qa-run".into()));
    factory
}

/// An empty directory under the target's temp dir.
pub fn temp(name: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "runtime-{name}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

pub fn wait_until(what: &str, condition: impl Fn() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out waiting until {what}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

// ---- results a scripted worker can end with

pub fn output(structured_output: Value) -> LaunchResult {
    LaunchResult {
        exit_code: 0,
        is_error: false,
        structured_output: Some(structured_output),
        session_id: None,
        cost_usd: Some(0.25),
        turns: Some(4),
        timed_out: false,
        command_line: None,
        ..LaunchResult::default()
    }
}

pub fn done(summary: &str) -> LaunchResult {
    output(json!({ "status": "done", "summary": summary }))
}

pub fn questions(questions: &[&str]) -> LaunchResult {
    output(json!({ "status": "questions", "questions": questions }))
}

pub fn choice(stage: &str) -> LaunchResult {
    output(json!({ "choice": stage }))
}

pub fn exit(code: i32) -> LaunchResult {
    LaunchResult {
        exit_code: code,
        structured_output: None,
        ..done("")
    }
}

// ---- clock, ids, processes

/// One second later on every call, so every event has its own time and the ORF fold keeps the
/// order of writing.
#[derive(Default)]
pub struct FakeClock(AtomicU64);

impl Clock for FakeClock {
    fn now(&self) -> String {
        let n = self.0.fetch_add(1, Ordering::SeqCst);
        format!(
            "2026-12-18T{:02}:{:02}:{:02}Z",
            n / 3600,
            n / 60 % 60,
            n % 60
        )
    }
}

pub struct FakeIds(AtomicU64);

impl Ids for FakeIds {
    fn session_id(&self) -> String {
        format!("session-{}", self.0.fetch_add(1, Ordering::SeqCst) + 1)
    }
}

pub const OWN_PID: u32 = 100;

/// A process table: this process, and whatever a test says is alive, with their parents.
pub struct FakeProcesses(
    Mutex<HashMap<u32, String>>,
    Mutex<Vec<u32>>,
    Mutex<HashMap<u32, u32>>,
);

impl FakeProcesses {
    pub fn new() -> Self {
        FakeProcesses(
            Mutex::new(HashMap::from([(OWN_PID, "boot".to_string())])),
            Mutex::new(Vec::new()),
            Mutex::new(HashMap::new()),
        )
    }

    /// `pid`, started at `started`, is a child of `parent`.
    pub fn child(&self, pid: u32, started: &str, parent: u32) {
        self.alive(pid, started);
        self.2.lock().unwrap().insert(pid, parent);
    }

    /// The process groups ended so far.
    pub fn ended(&self) -> Vec<u32> {
        self.1.lock().unwrap().clone()
    }

    pub fn alive(&self, pid: u32, started: &str) {
        self.0.lock().unwrap().insert(pid, started.to_string());
    }

    pub fn gone(&self, pid: u32) {
        self.0.lock().unwrap().remove(&pid);
    }
}

impl Processes for FakeProcesses {
    fn own_pid(&self) -> u32 {
        OWN_PID
    }

    fn start_time(&self, pid: u32) -> SeamResult<Option<String>> {
        Ok(self.0.lock().unwrap().get(&pid).cloned())
    }

    fn end_tree(&self, pid: u32) -> SeamResult<()> {
        self.1.lock().unwrap().push(pid);
        self.gone(pid);
        Ok(())
    }

    fn parent(&self, pid: u32) -> SeamResult<Option<u32>> {
        if !self.0.lock().unwrap().contains_key(&pid) {
            return Ok(None);
        }
        Ok(Some(self.2.lock().unwrap().get(&pid).copied().unwrap_or(1)))
    }
}

// ---- workspace

/// A worktree without git: `touch` stands for a worker changing files, `write` for changing
/// one path, `commit_behind` for a worker that commits on its own.
pub struct FakeWorkspace {
    head: Mutex<u64>,
    touched: AtomicBool,
    paths: Mutex<BTreeSet<String>>,
    commits: Mutex<Vec<(String, String)>>,
    commit_calls: AtomicUsize,
    restores: AtomicUsize,
    resets: Mutex<Vec<String>>,
    finished: Mutex<Vec<bool>>,
    frozen: AtomicBool,
    /// What `diff` and `changed_files` answer, for any two commits.
    diff: Mutex<String>,
    changed: Mutex<Vec<ChangedFile>>,
    /// What `files` answers for a path.
    files: Mutex<HashMap<String, String>>,
    /// Every `(from, to)` asked of `diff` and `changed_files`.
    compared: Mutex<Vec<(String, String)>>,
}

impl FakeWorkspace {
    pub fn touch(&self) {
        if !self.frozen.load(Ordering::SeqCst) {
            self.touched.store(true, Ordering::SeqCst);
        }
    }

    /// From now on workers change nothing, as one that only writes tickets.
    pub fn freeze(&self) {
        self.frozen.store(true, Ordering::SeqCst);
    }

    pub fn write(&self, path: &str) {
        self.paths.lock().unwrap().insert(path.to_string());
        self.touch();
    }

    /// A worker's own commit: the head moves without the runtime.
    pub fn commit_behind(&self) {
        *self.head.lock().unwrap() += 1000;
    }

    /// The heads `reset` went back to.
    pub fn resets(&self) -> Vec<String> {
        self.resets.lock().unwrap().clone()
    }

    fn clear(&self) {
        self.touched.store(false, Ordering::SeqCst);
        self.paths.lock().unwrap().clear();
    }

    /// `(message, new head)` of every commit that moved the head.
    pub fn commits(&self) -> Vec<(String, String)> {
        self.commits.lock().unwrap().clone()
    }

    pub fn commit_calls(&self) -> usize {
        self.commit_calls.load(Ordering::SeqCst)
    }

    pub fn restores(&self) -> usize {
        self.restores.load(Ordering::SeqCst)
    }

    /// Every `finish`, with whether it deleted the branch.
    pub fn finished(&self) -> Vec<bool> {
        self.finished.lock().unwrap().clone()
    }

    pub fn current(&self) -> String {
        format!("c{}", self.head.lock().unwrap())
    }

    /// From now on `diff` answers this text.
    pub fn set_diff(&self, text: &str) {
        *self.diff.lock().unwrap() = text.to_string();
    }

    /// From now on the worktree holds this file.
    pub fn set_file(&self, path: &str, text: &str) {
        let mut files = self.files.lock().unwrap();
        files.insert(path.to_string(), text.to_string());
    }

    /// From now on `changed_files` answers these.
    pub fn set_changed(&self, files: Vec<ChangedFile>) {
        *self.changed.lock().unwrap() = files;
    }

    /// Every `(from, to)` that `diff` and `changed_files` were asked for.
    pub fn compared(&self) -> Vec<(String, String)> {
        self.compared.lock().unwrap().clone()
    }
}

impl Workspace for FakeWorkspace {
    fn head(&self) -> SeamResult<String> {
        Ok(self.current())
    }

    fn commit(&self, message: &str) -> SeamResult<String> {
        self.commit_calls.fetch_add(1, Ordering::SeqCst);
        self.paths.lock().unwrap().clear();
        if self.touched.swap(false, Ordering::SeqCst) {
            *self.head.lock().unwrap() += 1;
            self.commits
                .lock()
                .unwrap()
                .push((message.to_string(), self.current()));
        }
        Ok(self.current())
    }

    fn restore(&self) -> SeamResult<()> {
        self.clear();
        self.restores.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn changes(&self) -> SeamResult<Vec<String>> {
        Ok(self.paths.lock().unwrap().iter().cloned().collect())
    }

    fn reset(&self, head: &str) -> SeamResult<()> {
        let number = head.strip_prefix('c').and_then(|n| n.parse().ok());
        *self.head.lock().unwrap() = number.ok_or("not a fake head")?;
        self.resets.lock().unwrap().push(head.to_string());
        self.clear();
        Ok(())
    }

    fn finish(&self, delete_branch: bool) -> SeamResult<()> {
        self.finished.lock().unwrap().push(delete_branch);
        Ok(())
    }

    fn diff(&self, base: &str, head: &str) -> SeamResult<String> {
        self.compared
            .lock()
            .unwrap()
            .push((base.to_string(), head.to_string()));
        Ok(self.diff.lock().unwrap().clone())
    }

    fn changed_files(&self, from: &str, to: &str) -> SeamResult<Vec<ChangedFile>> {
        self.compared
            .lock()
            .unwrap()
            .push((from.to_string(), to.to_string()));
        Ok(self.changed.lock().unwrap().clone())
    }
    // Only by its whole path: the add-on folder's quiet-point check is tested with git, in the
    // command line's tests.
    fn files(&self, path: &str) -> SeamResult<Vec<(String, Vec<u8>)>> {
        let files = self.files.lock().unwrap();
        let found = files.get(path);
        Ok(found
            .map(|text| (path.to_string(), text.as_bytes().to_vec()))
            .into_iter()
            .collect())
    }

    fn in_commit(&self, _commit: &str, _path: &str) -> SeamResult<bool> {
        Ok(false)
    }
}

/// Every path is covered until `allow` gives a worker its first rule; from then on a worker
/// covers only the prefixes it was given.
pub struct FakeWriteRules(Mutex<Option<HashMap<String, Vec<String>>>>);

impl FakeWriteRules {
    pub fn allow(&self, worker: &str, prefix: &str) {
        self.0
            .lock()
            .unwrap()
            .get_or_insert_default()
            .entry(worker.to_string())
            .or_default()
            .push(prefix.to_string());
    }
}

impl WriteRules for FakeWriteRules {
    fn covers(&self, worker: &str, path: &str) -> bool {
        match &*self.0.lock().unwrap() {
            None => true,
            Some(rules) => rules
                .get(worker)
                .is_some_and(|prefixes| prefixes.iter().any(|p| path.starts_with(p.as_str()))),
        }
    }
}

// ---- review

/// The run's ORF log in memory. It appends only what `orf::check_append` accepts, like the
/// real ref store will.
pub struct FakeReview {
    log: Mutex<String>,
    clock: Arc<FakeClock>,
    next: AtomicU64,
}

impl FakeReview {
    pub fn text(&self) -> String {
        self.log.lock().unwrap().clone()
    }

    pub fn events(&self) -> Vec<Value> {
        let (events, diagnostics) = orf::parse_log(&self.text());
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        events
    }

    pub fn view(&self) -> Value {
        orf::fold(&self.events())
            .view
            .expect("the log has a diff event")
    }

    pub fn write(&self, worker: &str, mut event: Value) {
        let n = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        event["eid"] = json!(format!("{worker}-{n}"));
        event["at"] = json!(self.clock.now());
        event["actor"] = json!({ "name": worker, "type": "agent", "version": "1.0.0" });
        self.append(&event)
            .expect("a scripted worker writes valid ORF");
    }

    /// The `risk` worker's tag on the whole diff.
    pub fn risk(&self, value: f64) {
        self.write(
            "risk",
            json!({ "type": "tag", "target": "diff",
                    "tag": { "id": "risk", "by": "risk@1.0.0", "value": value } }),
        );
    }

    /// The `risk` worker's grade of one hunk: an annotation with a `risk` value.
    pub fn grade(&self, id: &str, value: f64) {
        self.write(
            "risk",
            json!({ "type": "comment", "comment": { "id": id, "body": "",
                    "path": "src/Price.kt", "side": "RIGHT", "line": 3,
                    "tags": [{ "id": "risk", "by": "risk@1.0.0", "value": value }] } }),
        );
    }

    pub fn blocking(&self, id: &str, worker: &str, body: &str) {
        self.write(
            worker,
            json!({ "type": "comment",
                    "comment": { "id": id, "kind": "issue", "blocking": true, "body": body } }),
        );
    }

    pub fn resolve(&self, id: &str, worker: &str) {
        self.write(
            worker,
            json!({ "type": "status", "comment": id, "status": "resolved" }),
        );
    }
}

impl Review for FakeReview {
    fn read(&self) -> SeamResult<String> {
        Ok(self.text())
    }

    fn append(&self, event: &Value) -> SeamResult<()> {
        self.append_all(std::slice::from_ref(event))?
            .map_err(|refused| refused.join("; ").into())
    }

    fn append_all(&self, events: &[Value]) -> SeamResult<Result<(), Vec<String>>> {
        let mut log = self.log.lock().unwrap();
        let (mut existing, diagnostics) = orf::parse_log(log.as_str());
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let mut longer = log.clone();
        for event in events {
            if let Err(refused) = orf::check_append(&existing, event) {
                return Ok(Err(refused.iter().map(ToString::to_string).collect()));
            }
            longer.push_str(&serde_json::to_string(event).unwrap());
            longer.push('\n');
            existing.push(event.clone());
        }
        *log = longer;
        Ok(Ok(()))
    }
}

// ---- launcher

pub type Play = Arc<dyn Fn(&LaunchRequest) -> LaunchResult + Send + Sync>;

const CHOICE: &str = "\u{0}choice";

/// What each stage's worker does: a queue of plays per stage, used one per launch, then the
/// stage's `always` play, then "done". The foreman's choices are a queue of their own, and an
/// unscripted choice is a test failure, so "no worker is asked" needs no assertion.
pub struct ScriptedLauncher {
    workspace: Arc<FakeWorkspace>,
    queues: Mutex<HashMap<String, VecDeque<Play>>>,
    defaults: Mutex<HashMap<String, Play>>,
    calls: Mutex<Vec<LaunchRequest>>,
    running: Arc<AtomicUsize>,
    most: Arc<AtomicUsize>,
    no_shell: Mutex<BTreeSet<String>>,
    unchanging: Mutex<BTreeSet<String>>,
}

impl ScriptedLauncher {
    /// This stage, or every stage of this worker, changes no files, so its end commits nothing.
    /// The `risk` worker is one from the start: a real one has no write rule.
    pub fn changes_nothing(&self, stage_or_worker: &str) {
        self.unchanging
            .lock()
            .unwrap()
            .insert(stage_or_worker.to_string());
    }

    /// This worker has no shell, as a Claude Code worker whose tools leave out `Bash`.
    pub fn without_shell(&self, worker: &str) {
        self.no_shell.lock().unwrap().insert(worker.to_string());
    }

    pub fn then(
        &self,
        stage: &str,
        play: impl Fn(&LaunchRequest) -> LaunchResult + Send + Sync + 'static,
    ) {
        self.queues
            .lock()
            .unwrap()
            .entry(stage.to_string())
            .or_default()
            .push_back(Arc::new(play));
    }

    pub fn always(
        &self,
        stage: &str,
        play: impl Fn(&LaunchRequest) -> LaunchResult + Send + Sync + 'static,
    ) {
        self.defaults
            .lock()
            .unwrap()
            .insert(stage.to_string(), Arc::new(play));
    }

    /// The foreman's next answer when asked to choose an edge.
    pub fn choose(&self, stage: &str) {
        let stage = stage.to_string();
        self.then(CHOICE, move |_| choice(&stage));
    }

    pub fn choose_with(
        &self,
        play: impl Fn(&LaunchRequest) -> LaunchResult + Send + Sync + 'static,
    ) {
        self.then(CHOICE, play);
    }

    pub fn calls(&self) -> Vec<LaunchRequest> {
        self.calls.lock().unwrap().clone()
    }

    /// Every launch of this stage's worker, in order.
    pub fn stage(&self, stage: &str) -> Vec<LaunchRequest> {
        self.calls()
            .into_iter()
            .filter(|c| c.purpose == Purpose::Stage && c.stage.as_deref() == Some(stage))
            .collect()
    }

    pub fn choices(&self) -> Vec<LaunchRequest> {
        self.calls()
            .into_iter()
            .filter(|c| matches!(c.purpose, Purpose::Choice { .. }))
            .collect()
    }

    /// The stages whose workers were launched, in order.
    pub fn order(&self) -> Vec<String> {
        self.calls()
            .into_iter()
            .filter(|c| c.purpose == Purpose::Stage)
            .filter_map(|c| c.stage)
            .collect()
    }

    /// The most workers that ever ran at the same time, to watch from inside a play.
    pub fn peak(&self) -> Arc<AtomicUsize> {
        self.most.clone()
    }

    /// The most workers that ever ran at the same time.
    pub fn most(&self) -> usize {
        self.most.load(Ordering::SeqCst)
    }
}

impl Launcher for ScriptedLauncher {
    fn shell(&self, worker: &str) -> bool {
        !self.no_shell.lock().unwrap().contains(worker)
    }

    fn launch(&self, request: &LaunchRequest) -> LaunchResult {
        self.calls.lock().unwrap().push(request.clone());
        let key = match &request.purpose {
            Purpose::Stage => request
                .stage
                .clone()
                .expect("a stage launch names its stage"),
            Purpose::Choice { .. } => CHOICE.to_string(),
        };
        let play = self
            .queues
            .lock()
            .unwrap()
            .get_mut(&key)
            .and_then(VecDeque::pop_front)
            .or_else(|| self.defaults.lock().unwrap().get(&key).cloned());
        let running = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(running, Ordering::SeqCst);
        let result = match (play, &request.purpose) {
            (Some(play), _) => play(request),
            (None, Purpose::Stage) => done(&format!("{key} done")),
            (None, Purpose::Choice { eligible, .. }) => {
                panic!("the foreman was asked to choose among {eligible:?}, which no test scripted")
            }
        };
        let unchanging = self.unchanging.lock().unwrap();
        let changes = !unchanging.contains(&request.worker)
            && !request
                .stage
                .as_ref()
                .is_some_and(|s| unchanging.contains(s));
        if request.purpose == Purpose::Stage && changes {
            self.workspace.touch();
        }
        drop(unchanging);
        self.running.fetch_sub(1, Ordering::SeqCst);
        result
    }
}

// ---- commands and publisher

/// `run` checks: a queue of results per command, then "passed".
pub struct ScriptedCommands {
    queues: Mutex<HashMap<String, VecDeque<CommandResult>>>,
    calls: Mutex<Vec<CommandRequest>>,
    stops: Mutex<Option<Arc<AtomicBool>>>,
}

impl ScriptedCommands {
    /// A command that something else ended before it was done, as a machine that shuts down does.
    pub fn interrupted(&self, command: &str) {
        let mut queues = self.queues.lock().unwrap();
        let queue = queues.entry(command.to_string()).or_default();
        queue.push_back(CommandResult {
            interrupted: true,
            output: "half a line".to_string(),
            ..CommandResult::default()
        });
    }

    /// The next command asks the driver to stop, by its flag, while it runs.
    pub fn stops(&self, flag: &Arc<AtomicBool>) {
        *self.stops.lock().unwrap() = Some(flag.clone());
    }

    pub fn then(&self, command: &str, passed: bool, output: &str) {
        self.queues
            .lock()
            .unwrap()
            .entry(command.to_string())
            .or_default()
            .push_back(CommandResult {
                passed,
                output: output.to_string(),
                ..CommandResult::default()
            });
    }

    /// An analyser that ends well and prints `stdout`.
    pub fn prints(&self, command: &str, stdout: &str) {
        self.queues
            .lock()
            .unwrap()
            .entry(command.to_string())
            .or_default()
            .push_back(CommandResult {
                passed: true,
                stdout: stdout.to_string(),
                ..CommandResult::default()
            });
    }

    pub fn calls(&self) -> Vec<CommandRequest> {
        self.calls.lock().unwrap().clone()
    }
}

impl Commands for ScriptedCommands {
    fn run(&self, request: &CommandRequest) -> SeamResult<CommandResult> {
        self.calls.lock().unwrap().push(request.clone());
        if let Some(flag) = self.stops.lock().unwrap().take() {
            flag.store(true, Ordering::SeqCst);
        }
        let scripted = self
            .queues
            .lock()
            .unwrap()
            .get_mut(&request.command)
            .and_then(VecDeque::pop_front);
        Ok(scripted.unwrap_or(CommandResult {
            passed: true,
            output: "BUILD SUCCESSFUL\n".to_string(),
            ..CommandResult::default()
        }))
    }
}

pub struct FakePublisher(Mutex<Vec<PublishRequest>>);

impl FakePublisher {
    pub fn calls(&self) -> Vec<PublishRequest> {
        self.0.lock().unwrap().clone()
    }
}

impl Publisher for FakePublisher {
    fn publish(&self, request: &PublishRequest) -> SeamResult<Publication> {
        self.0.lock().unwrap().push(request.clone());
        Ok(Publication {
            pushed: true,
            pull_request: Some("https://example.com/pr/1".into()),
            note: "published".into(),
            changed: true,
            ..Publication::default()
        })
    }
}

// ---- the world

/// One run of a factory in a temp directory, with every seam faked.
pub struct World {
    pub factory: Factory,
    pub runs: PathBuf,
    pub store: Store,
    pub clock: Arc<FakeClock>,
    pub workspace: Arc<FakeWorkspace>,
    pub review: Arc<FakeReview>,
    pub launcher: ScriptedLauncher,
    pub commands: ScriptedCommands,
    pub publisher: FakePublisher,
    pub ids: FakeIds,
    pub processes: FakeProcesses,
    pub write_rules: FakeWriteRules,
}

impl Drop for World {
    fn drop(&mut self) {
        // A failed test keeps its run directory, to look at.
        if !std::thread::panicking()
            && let Some(dir) = self.runs.parent()
        {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

impl World {
    /// A created run `run-1` of the fixture factory, without a ticket key.
    pub fn new(name: &str) -> World {
        World::with(name, fixture(), None)
    }

    pub fn with(name: &str, factory: Factory, ticket: Option<&str>) -> World {
        World::at(temp(name).join("runs"), factory, ticket)
    }

    /// A run in `<repo>/.factory/runs`, as a product repository has it.
    pub fn in_repo(name: &str) -> (World, PathBuf) {
        let repo = temp(name);
        let world = World::at(repo.join(".factory/runs"), fixture(), None);
        (world, repo)
    }

    /// A run of `factory` that kept these add-on files at its start, as `run start` keeps the
    /// accepted ones.
    pub fn with_addons(
        name: &str,
        factory: Factory,
        ticket: Option<&str>,
        addons: &[(&str, &str)],
    ) -> World {
        let keep = runtime::Keep {
            factory: factory.root.clone(),
            synced: None,
            addons: addons
                .iter()
                .map(|(path, text)| (path.to_string(), text.as_bytes().to_vec()))
                .collect(),
            ..runtime::Keep::default()
        };
        World::kept(temp(name).join("runs"), factory, ticket, Some(&keep))
    }

    /// A run of the fixture factory that kept these documents for `worker` at its start, and
    /// none for the others.
    pub fn with_documents(name: &str, worker: &str, handout: runtime::Handout) -> World {
        let factory = fixture();
        let mut documents: std::collections::BTreeMap<_, _> = factory
            .workers
            .keys()
            .map(|worker| (worker.clone(), runtime::Handout::default()))
            .collect();
        documents.insert(worker.into(), handout);
        let keep = runtime::Keep {
            factory: factory.root.clone(),
            documents,
            ..runtime::Keep::default()
        };
        World::kept(temp(name).join("runs"), factory, None, Some(&keep))
    }

    /// A run that enters the blueprint at `entry`, as a trial of the eval does.
    pub fn entering(name: &str, factory: Factory, entry: &str) -> World {
        World::kept_entering(temp(name).join("runs"), factory, None, None, Some(entry))
    }

    fn at(runs: PathBuf, factory: Factory, ticket: Option<&str>) -> World {
        World::kept(runs, factory, ticket, None)
    }

    fn kept(
        runs: PathBuf,
        factory: Factory,
        ticket: Option<&str>,
        keep: Option<&runtime::Keep>,
    ) -> World {
        World::kept_entering(runs, factory, ticket, keep, None)
    }

    fn kept_entering(
        runs: PathBuf,
        factory: Factory,
        ticket: Option<&str>,
        keep: Option<&runtime::Keep>,
        entry: Option<&str>,
    ) -> World {
        let clock = Arc::new(FakeClock(AtomicU64::new(0)));
        let store = runtime::create(
            &runs,
            &NewRun {
                id: "run-1",
                factory: &factory,
                factory_ref: "examples/flock-factory",
                input: INPUT,
                input_file: None,
                ticket,
                branch: "factory/run-1",
                started_from: None,
                keep,
                entry,
                isolation: None,
            },
            clock.as_ref(),
        )
        .expect("the run is created");
        let workspace = Arc::new(FakeWorkspace {
            head: Mutex::new(0),
            touched: AtomicBool::new(false),
            paths: Mutex::new(BTreeSet::new()),
            commits: Mutex::new(Vec::new()),
            commit_calls: AtomicUsize::new(0),
            restores: AtomicUsize::new(0),
            resets: Mutex::new(Vec::new()),
            finished: Mutex::new(Vec::new()),
            frozen: AtomicBool::new(false),
            diff: Mutex::new(String::new()),
            changed: Mutex::new(Vec::new()),
            files: Mutex::new(HashMap::new()),
            compared: Mutex::new(Vec::new()),
        });
        World {
            factory,
            runs,
            store,
            review: Arc::new(FakeReview {
                log: Mutex::new(String::new()),
                clock: clock.clone(),
                next: AtomicU64::new(0),
            }),
            launcher: ScriptedLauncher {
                workspace: workspace.clone(),
                queues: Mutex::new(HashMap::new()),
                defaults: Mutex::new(HashMap::new()),
                calls: Mutex::new(Vec::new()),
                running: Arc::new(AtomicUsize::new(0)),
                most: Arc::new(AtomicUsize::new(0)),
                no_shell: Mutex::new(BTreeSet::new()),
                unchanging: Mutex::new(BTreeSet::from(["risk".to_string()])),
            },
            clock,
            workspace,
            commands: ScriptedCommands {
                queues: Mutex::new(HashMap::new()),
                calls: Mutex::new(Vec::new()),
                stops: Mutex::new(None),
            },
            publisher: FakePublisher(Mutex::new(Vec::new())),
            ids: FakeIds(AtomicU64::new(0)),
            processes: FakeProcesses::new(),
            write_rules: FakeWriteRules(Mutex::new(None)),
        }
    }

    pub fn seams(&self) -> Seams<'_> {
        Seams {
            launcher: &self.launcher,
            workspace: self.workspace.as_ref(),
            review: self.review.as_ref(),
            commands: &self.commands,
            publisher: &self.publisher,
            clock: self.clock.as_ref(),
            ids: &self.ids,
            processes: &self.processes,
            write_rules: &self.write_rules,
        }
    }

    /// A driver built from what is on disk, as the command line builds one per call.
    pub fn driver(&self) -> Driver<'_> {
        Driver::open(&self.factory, self.store.clone(), self.seams()).expect("the run opens")
    }

    pub fn try_drive(&self) -> Result<Progress, Error> {
        let progress = self.driver().drive();
        self.check_snapshot();
        progress
    }

    pub fn try_resume(&self) -> Result<Progress, Error> {
        let progress = self.driver().resume();
        self.check_snapshot();
        progress
    }

    pub fn drive(&self) -> Progress {
        self.try_drive().expect("drive works")
    }

    pub fn resume(&self) -> Progress {
        self.try_resume().expect("resume works")
    }

    /// `run.json` is a snapshot: at every stop it equals the events folded from the start.
    pub fn check_snapshot(&self) {
        let text = fs::read_to_string(self.store.dir().join("run.json")).unwrap();
        let snapshot: RunState = serde_json::from_str(&text).unwrap();
        let events: Vec<_> = self.records().into_iter().map(|r| r.event).collect();
        assert_eq!(Some(snapshot), runtime::rebuild(&events));
    }

    pub fn state(&self) -> RunState {
        self.store.state().unwrap()
    }

    pub fn round(&self, stage: &str) -> u64 {
        self.state().stages.get(stage).map_or(0, |s| s.round)
    }

    pub fn records(&self) -> Vec<Record> {
        self.store.events().unwrap()
    }

    /// The events as the JSON written to `events.jsonl`.
    pub fn events(&self) -> Vec<Value> {
        fs::read_to_string(self.store.dir().join("events.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    pub fn types(&self) -> Vec<String> {
        self.events()
            .iter()
            .map(|e| e["type"].as_str().unwrap().to_string())
            .collect()
    }

    /// Events of one type.
    pub fn of(&self, kind: &str) -> Vec<Value> {
        self.events()
            .into_iter()
            .filter(|e| e["type"] == kind)
            .collect()
    }

    pub fn open(&self) -> Vec<Item> {
        runtime::questions(&self.store).unwrap()
    }

    /// The one open item, which must be of this kind.
    pub fn only(&self, kind: ItemKind) -> Item {
        let open = self.open();
        assert_eq!(open.len(), 1, "{open:?}");
        assert_eq!(open[0].kind, kind);
        open[0].clone()
    }

    pub fn answer(&self, id: &str, answer: &str, notes: Option<&str>) {
        runtime::answer(&self.store, id, answer, notes, &AnswerSource::Terminal)
            .expect("the answer is accepted");
    }

    /// Answers the one open gate.
    pub fn answer_gate(&self, gate: &str, answer: &str, notes: Option<&str>) {
        let item = self.only(ItemKind::Gate);
        assert_eq!(item.gate.as_deref(), Some(gate));
        self.answer(&item.id, answer, notes);
    }

    /// Scripts the deliver flow up to the review: the foreman starts at `prepare`, and the
    /// `risk` worker tags the diff with this value in every round.
    pub fn deliver(&self, risk: f64) {
        self.launcher.choose("prepare");
        let review = self.review.clone();
        self.launcher.always("risk", move |_| {
            review.risk(risk);
            done("risk tagged")
        });
    }
}

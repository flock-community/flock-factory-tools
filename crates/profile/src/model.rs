//! What a loaded factory looks like to the runtime: typed where it acts on a fact, raw `Value`
//! where it only passes something on.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::Value;

use crate::rule::{Diagnostic, Severity};

/// The result of [`crate::load`].
#[derive(Debug)]
pub struct Loaded {
    /// The factory, present only when no diagnostic is an error.
    pub factory: Option<Factory>,
    /// Errors and warnings, sorted by file, then line.
    pub diagnostics: Vec<Diagnostic>,
}

impl Loaded {
    /// Whether any diagnostic is an error.
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity() == Severity::Error)
    }
}

/// A factory tree that passed every M2 rule.
#[derive(Debug, Clone)]
pub struct Factory {
    /// The directory holding `factory.yaml`, as given to [`crate::load`].
    pub root: PathBuf,
    /// `name`.
    pub name: String,
    /// `x-version`.
    pub version: String,
    /// The whole `factory.yaml` document.
    pub document: Value,
    /// Every `workers/<name>/worker.md`, by directory name.
    pub workers: BTreeMap<String, Worker>,
    /// The blueprint; the loader rejects a factory without one.
    pub blueprint: Blueprint,
    /// Factory-level hook sources (`hooks`). OFS appends them after every worker's own list.
    pub hooks: Vec<HookDir>,
    /// `workerDefaults`, raw; [`Worker`] already has it applied.
    pub worker_defaults: Value,
    /// Factory-level `mcpServers`, raw.
    pub mcp_servers: Option<Value>,
    /// Factory-level `secrets` (names only), raw.
    pub secrets: Option<Value>,
    /// `x-learning`, passed on unchecked.
    pub learning: Option<Value>,
    /// `x-skill-sources`, passed on unchecked.
    pub skill_sources: Option<Value>,
    /// `x-tags`, in the order written; empty when omitted.
    pub tags: Vec<TagDefinition>,
    /// `x-addons.path`: the product's add-on folder, from its root; `None` without `x-addons`.
    pub addons: Option<String>,
}

impl Factory {
    /// A worker's effective hook sources in OFS order: its own (or `workerDefaults`) list,
    /// then the factory-level list.
    pub fn hooks_for<'a>(&'a self, worker: &'a Worker) -> impl Iterator<Item = &'a HookDir> {
        worker.hooks.iter().chain(&self.hooks)
    }
}

/// One `x-tags` entry: an ORF tag definition the runtime writes to every run's log.
#[derive(Debug, Clone, PartialEq)]
pub struct TagDefinition {
    /// `id`.
    pub id: String,
    /// `description`.
    pub description: String,
    /// `bands`, sorted and not overlapping; empty when omitted.
    pub bands: Vec<Band>,
    /// The entry as written, which is what goes into the log.
    pub raw: Value,
}

/// One band of a [`TagDefinition`]: `min` inclusive, `max` exclusive, except 1 in the last.
#[derive(Debug, Clone, PartialEq)]
pub struct Band {
    /// `min`.
    pub min: f64,
    /// `max`.
    pub max: f64,
    /// `meaning`.
    pub meaning: String,
}

/// One `workers/<name>/worker.md`.
#[derive(Debug, Clone)]
pub struct Worker {
    /// The directory name, which is the worker's identity.
    pub name: String,
    /// `x-version`.
    pub version: String,
    /// `workerRole`, `custom` when omitted or null.
    pub role: String,
    /// The frontmatter as written.
    pub frontmatter: Value,
    /// The Markdown body after the closing fence: the worker's system prompt.
    pub prompt: String,
    /// The worker's own `hooks`, or `workerDefaults.hooks` when it declares none.
    pub hooks: Vec<HookDir>,
    /// Harness and model after applying `workerDefaults`.
    pub harness: Harness,
    /// The worker's `mcpServers`, or `workerDefaults.mcpServers` when it declares none.
    pub mcp_servers: Option<Value>,
    /// The worker's `secrets`, or `workerDefaults.secrets` when it declares none.
    pub secrets: Option<Value>,
}

/// The effective harness of a worker (OFS §4).
#[derive(Debug, Clone, PartialEq)]
pub struct Harness {
    /// `harness.type`; `None` means the runtime's default harness (`model:` shorthand).
    pub kind: Option<String>,
    /// The model id; an empty string defers to the harness's own default.
    pub model: Option<String>,
    /// `harness.reasoningLevel`, when set.
    pub reasoning_level: Option<String>,
    /// `harness.auth`, raw.
    pub auth: Option<Value>,
}

/// A `claude-code` hook source whose directory and `settings.json` were found.
#[derive(Debug, Clone)]
pub struct HookDir {
    /// `format`; always `claude-code` after loading.
    pub format: String,
    /// `path` as declared, relative to the factory root.
    pub path: String,
    /// The directory on disk.
    pub dir: PathBuf,
    /// `strict` (default false).
    pub strict: bool,
    /// `onAsk` (default `deny`).
    pub on_ask: String,
    /// The parsed `settings.json`.
    pub settings: Value,
    /// The declaration as written.
    pub source: Value,
}

/// `blueprint`: the root scope.
#[derive(Debug, Clone)]
pub struct Blueprint {
    /// `blueprint.worker`, the foreman.
    pub worker: String,
    /// `start.to`; targets are always stages, never `end`.
    pub start: Edges,
    /// The stages, in the order written.
    pub stages: Vec<Stage>,
}

impl Blueprint {
    /// The stage with this name.
    pub fn stage(&self, name: &str) -> Option<&Stage> {
        self.stages.iter().find(|s| s.name == name)
    }
}

/// A leaf stage.
#[derive(Debug, Clone)]
pub struct Stage {
    /// The key in `stages`.
    pub name: String,
    /// `worker`.
    pub worker: String,
    /// The inline prompt, or the content of the prompt file.
    pub prompt: String,
    /// `inputs`.
    pub inputs: Option<String>,
    /// `outputs`.
    pub outputs: Option<String>,
    /// `gates`, in the order written.
    pub gates: Vec<Gate>,
    /// `to`.
    pub to: Edges,
    /// `x-check`.
    pub check: Option<StageCheck>,
    /// `x-max-rounds`, 3 when omitted.
    pub max_rounds: u64,
    /// `x-parallel`.
    pub parallel: bool,
    /// `x-join`, empty when omitted.
    pub join: Vec<String>,
    /// `x-questions`: the worker may end with questions for a human (default false).
    pub questions: bool,
    /// `x-review`: the worker must leave an ORF review before it ends (default false).
    pub review: bool,
    /// The stage as written.
    pub raw: Value,
}

/// A human gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gate {
    /// The key in `gates`.
    pub name: String,
    /// What to show the human.
    pub prompt: String,
    /// The answers the gate expects, as prose for the human.
    pub outputs: String,
    /// `x-answers`: the only answers the runtime accepts, in the order written.
    pub answers: Vec<String>,
}

/// A `to` value.
#[derive(Debug, Clone, PartialEq)]
pub enum Edges {
    /// `to: <target>`: unconditional.
    To(Target),
    /// `to: [{ stage, when, x-when }, …]`, in order.
    When(Vec<Edge>),
}

impl Edges {
    /// Every target, in order.
    pub fn targets(&self) -> Vec<&Target> {
        match self {
            Edges::To(target) => vec![target],
            Edges::When(edges) => edges.iter().map(|e| &e.target).collect(),
        }
    }
}

/// One entry of a conditional `to` list.
#[derive(Debug, Clone, PartialEq)]
pub struct Edge {
    /// `stage`.
    pub target: Target,
    /// `when`, for the foreman to choose among the edges without `x-when`.
    pub when: String,
    /// `x-when`: when this holds the edge is followed and no worker is asked.
    pub x_when: Option<When>,
}

/// An edge's `x-when`.
#[derive(Debug, Clone, PartialEq)]
pub enum When {
    /// A check of Open Factory Profile §2 passes.
    Check(Check),
    /// `{ gate, answer }`: a gate of the same stage got this answer in this visit of the stage.
    Gate {
        /// The gate's key in the stage's `gates`.
        gate: String,
        /// One of that gate's `x-answers`.
        answer: String,
    },
    /// `{ ticket: true|false }`: the run was started with, or without, a ticket key.
    Ticket(bool),
}

/// Where an edge goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A sibling stage.
    Stage(String),
    /// `end`: the run is finished.
    End,
}

/// `x-check`.
#[derive(Debug, Clone, PartialEq)]
pub struct StageCheck {
    /// The checks; all must pass before an edge is followed.
    pub checks: Vec<Check>,
    /// `onFail`, defaulted to the stage itself.
    pub on_fail: String,
}

/// A check of Open Factory Profile §2.
#[derive(Debug, Clone, PartialEq)]
pub enum Check {
    /// `{ run, timeout? }`: the command exits 0 in the run's workspace.
    Run {
        /// The shell command.
        command: String,
        /// Seconds.
        timeout: Option<u64>,
    },
    /// `{ orf: no-open-blocking }`.
    NoOpenBlocking,
    /// `{ orf: no-own-open-blocking }`: only thread roots whose author is the stage's worker.
    NoOwnOpenBlocking,
    /// `{ orf: { tagBelow: { id, value } } }`.
    TagBelow {
        /// The exact tag id.
        id: String,
        /// Strict upper bound, 0 to 1.
        value: f64,
    },
    /// `{ orf: { hasTag: <tag> } }`: the tag has at least one value.
    HasTag {
        /// The exact tag id.
        id: String,
    },
    /// `{ orf: { everyHunk: <tag> } }`: every hunk of the run's diff has a current grade for
    /// the tag, and the diff's value is not below the highest.
    EveryHunk {
        /// The exact tag id.
        id: String,
    },
}

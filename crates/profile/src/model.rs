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
    /// `x-learning`, as written.
    pub learning: Option<Value>,
    /// `x-learning.accept`: how the eval decides whether a version of the factory is worse.
    pub accept: Option<Accept>,
    /// Every `benchmarks/<slug>/suite.yaml`, by slug.
    pub suites: Vec<Suite>,
    /// `x-skill-sources`, passed on unchecked.
    pub skill_sources: Option<Value>,
    /// `x-tags`, in the order written; empty when omitted.
    pub tags: Vec<TagDefinition>,
    /// `x-addons.path`: the product's add-on folder, from its root; `None` without `x-addons`.
    pub addons: Option<String>,
    /// `x-addons.guides`, in the order written: a role, and the workers of another role that
    /// are given its guides too.
    pub shared_guides: Vec<(String, Vec<String>)>,
    /// `x-documents`, in the order written; empty when omitted.
    pub documents: Vec<Document>,
    /// `x-tickets`; `None` without it, and then no ticket is counted.
    pub tickets: Option<Tickets>,
    /// `x-limits`; without it the factory limits nothing.
    pub limits: Limits,
    /// `x-stacks`, in the order written; `None` without `x-stacks`.
    pub stacks: Option<Vec<Stack>>,
    /// `x-analysers`, in the order written; empty when omitted.
    pub analysers: Vec<Analyser>,
    /// What the tree declares that these tools check and never start.
    pub not_run: NotRun,
}

/// One entry of `x-documents` (profile §15).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    /// `file`: a path pattern, read as [`crate::matches`] does.
    pub file: String,
    /// `given`.
    pub given: Given,
    /// `workers`: who is given it.
    pub workers: Vec<String>,
}

/// `x-limits` (profile §17): what one start of a worker may take, where the factory says so.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Limits {
    /// `timeout`, in seconds.
    pub timeout: Option<u64>,
    /// `maxUsd`.
    pub max_usd: Option<f64>,
    /// `maxTokens`.
    pub max_tokens: Option<u64>,
}

/// `x-tickets` (profile §16).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tickets {
    /// `files`: a path pattern, read as [`crate::matches`] does.
    pub files: String,
    /// `maxExamples`, 1 or more.
    pub max_examples: u64,
}

/// When a worker is given a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Given {
    /// At every start.
    Always,
    /// When the run's input, or a document given because it is linked, links to it.
    Linked,
}

impl Factory {
    /// The suite in `benchmarks/<slug>/`; `x-learning.accept.suite` names a suite this way.
    pub fn suite(&self, slug: &str) -> Option<&Suite> {
        self.suites.iter().find(|s| s.slug == slug)
    }

    /// A worker's effective hook sources in OFS order: its own (or `workerDefaults`) list,
    /// then the factory-level list.
    pub fn hooks_for<'a>(&'a self, worker: &'a Worker) -> impl Iterator<Item = &'a HookDir> {
        worker.hooks.iter().chain(&self.hooks)
    }

    /// The analyser with this id.
    pub fn analyser(&self, id: &str) -> Option<&Analyser> {
        self.analysers.iter().find(|a| a.id == id)
    }

    /// Whether `analyser` declares the tag id `tag`, and so may write it (profile §13).
    pub fn declares(&self, analyser: &Analyser, tag: &str) -> bool {
        analyser
            .tags
            .iter()
            .any(|entry| match entry.strip_suffix("/*") {
                Some(namespace) => {
                    tag.strip_prefix(namespace)
                        .is_some_and(|rest| rest.starts_with('/'))
                        && self.tags.iter().any(|t| t.id == tag)
                }
                None => entry == tag,
            })
    }

    /// The analyser that declares the tag id `tag`, if one does: no worker may write it
    /// (profile §13).
    pub fn declared_by(&self, tag: &str) -> Option<&Analyser> {
        self.analysers.iter().find(|a| self.declares(a, tag))
    }
}

/// One `x-analysers` entry (profile §13): a command without a model that tags the hunks of a
/// run's diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Analyser {
    /// `id`: the name of the actor that writes its result.
    pub id: String,
    /// `run`, a shell command: the hunks on stdin, the tags on stdout.
    pub run: String,
    /// `tags`: exact ids, and `ns/*` for the ids under `ns/` that `x-tags` defines.
    pub tags: Vec<String>,
    /// `timeout` in seconds, when set.
    pub timeout: Option<u64>,
}

/// The automations, runners, webhooks and scorers of a tree, by name: validated, never started
/// (DESIGN §8).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NotRun {
    /// `automations/<name>/`.
    pub automations: Vec<String>,
    /// `runners/<name>.yaml`.
    pub runners: Vec<String>,
    /// `webhooks/<name>.yaml`.
    pub webhooks: Vec<String>,
    /// `scorers/<slug>/`.
    pub scorers: Vec<String>,
}

impl NotRun {
    /// `1 automation, 2 runners`, leaving out what the tree has none of; `None` when it has none.
    pub fn summary(&self) -> Option<String> {
        let parts: Vec<String> = [
            (self.automations.len(), "automation"),
            (self.runners.len(), "runner"),
            (self.webhooks.len(), "webhook"),
            (self.scorers.len(), "scorer"),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, kind)| format!("{n} {kind}{}", if n == 1 { "" } else { "s" }))
        .collect();
        (!parts.is_empty()).then(|| parts.join(", "))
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

/// One `x-stacks` entry (profile §12): what the check of a product on the stack must contain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stack {
    /// The key.
    pub name: String,
    /// `when`: the stack applies to a repository with a tracked file this pattern matches.
    pub when: String,
    /// `gate`, in the order written; never empty.
    pub gate: Vec<Requirement>,
}

impl Stack {
    /// The kinds no requirement of the gate has, in [`Kind::ALL`]'s order.
    pub fn not_required(&self) -> Vec<Kind> {
        Kind::ALL
            .into_iter()
            .filter(|kind| self.gate.iter().all(|r| r.kind != *kind))
            .collect()
    }
}

/// One requirement of a stack's gate: it holds when `run` exits 0 within `timeout`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Requirement {
    /// `kind`.
    pub kind: Kind,
    /// `name`, unique within the gate.
    pub name: String,
    /// `run`, a shell command.
    pub run: String,
    /// `timeout` in seconds, when set.
    pub timeout: Option<u64>,
}

/// The four kinds of check that need no input chosen for a defect (profile §12).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Checker {
    /// `lint`.
    Lint,
    /// `static-analysis`.
    StaticAnalysis,
    /// `architecture-test`.
    ArchitectureTest,
    /// `coverage`.
    Coverage,
}

impl Checker {
    /// All four, in the profile's order.
    pub const ALL: [Checker; 4] = [
        Checker::Lint,
        Checker::StaticAnalysis,
        Checker::ArchitectureTest,
        Checker::Coverage,
    ];

    /// The word `kind` takes.
    pub fn word(self) -> &'static str {
        match self {
            Checker::Lint => "lint",
            Checker::StaticAnalysis => "static-analysis",
            Checker::ArchitectureTest => "architecture-test",
            Checker::Coverage => "coverage",
        }
    }
}

/// What a gate can require (profile §12).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// One of the four checkers.
    Checker(Checker),
    /// `dependencies`: a known vulnerability in one. No checker, as its answer changes without the
    /// code.
    Dependencies,
}

impl Kind {
    /// All five, in the profile's order.
    pub const ALL: [Kind; 5] = [
        Kind::Checker(Checker::Lint),
        Kind::Checker(Checker::StaticAnalysis),
        Kind::Checker(Checker::ArchitectureTest),
        Kind::Checker(Checker::Coverage),
        Kind::Dependencies,
    ];

    /// The word `kind` takes.
    pub fn word(self) -> &'static str {
        match self {
            Kind::Checker(checker) => checker.word(),
            Kind::Dependencies => "dependencies",
        }
    }

    /// The kind `word` names.
    pub fn from_word(word: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|kind| kind.word() == word)
    }
}

/// What could have caught a fixed finding (profile §14).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Catcher {
    /// One of the four checkers.
    Checker(Checker),
    /// A test with an input chosen for the defect.
    Test,
    /// A reader only.
    Review,
}

impl Catcher {
    /// The namespace of the six tags. All of it is reserved.
    pub const NAMESPACE: &'static str = "catcher/";

    /// All six, in the profile's order: the first that would have caught a defect is its
    /// catcher.
    pub const ALL: [Catcher; 6] = [
        Catcher::Checker(Checker::Lint),
        Catcher::Checker(Checker::StaticAnalysis),
        Catcher::Checker(Checker::ArchitectureTest),
        Catcher::Checker(Checker::Coverage),
        Catcher::Test,
        Catcher::Review,
    ];

    /// The tag's id without the namespace.
    pub fn word(self) -> &'static str {
        match self {
            Catcher::Checker(kind) => kind.word(),
            Catcher::Test => "test",
            Catcher::Review => "review",
        }
    }

    /// The tag's id.
    pub fn tag(self) -> String {
        format!("{}{}", Catcher::NAMESPACE, self.word())
    }

    /// The catcher whose tag `id` is.
    pub fn from_tag(id: &str) -> Option<Catcher> {
        let word = id.strip_prefix(Catcher::NAMESPACE)?;
        Catcher::ALL.into_iter().find(|c| c.word() == word)
    }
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
    /// `x-required-skills`, in its order: the skills whose whole text is in the worker's prompt.
    pub required_skills: Vec<String>,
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
    /// `x-analyse`: what runs before the worker starts.
    pub analyse: Option<Analyse>,
    /// `x-classify`: the worker must say of every fixed finding what could have caught it
    /// (default false).
    pub classify: bool,
    /// The stage as written.
    pub raw: Value,
}

/// `x-analyse` (profile §13).
#[derive(Debug, Clone, PartialEq)]
pub struct Analyse {
    /// `analysers`: ids of `x-analysers` entries, in the order written; never empty.
    pub analysers: Vec<String>,
    /// `require.checks`; empty without `require`.
    pub require: Vec<Check>,
    /// `require.onFail`, defaulted to the stage itself: where a failed analyser or check of
    /// `require` sends the run.
    pub on_fail: String,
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
    /// `{ tickets: sized }`: the run added or changed a ticket file, and each of those has at
    /// least one example and at most [`Tickets::max_examples`].
    TicketsSized,
}

/// `x-learning.accept` (profile §8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accept {
    /// `suite`: a suite's slug, the name of its folder.
    pub suite: String,
    /// `runs`: trials per task and version, 3 when omitted.
    pub runs: u64,
    /// `rule`.
    pub rule: AcceptRule,
}

/// `x-learning.accept.rule`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcceptRule {
    /// `no-regression`: no task got worse.
    NoRegression,
    /// `improves`: no task got worse and the mean pass rate is higher.
    Improves,
}

/// One `benchmarks/<slug>/suite.yaml` (OFS §5.8).
#[derive(Debug, Clone, PartialEq)]
pub struct Suite {
    /// The folder name.
    pub slug: String,
    /// `name`, the suite's identity.
    pub name: String,
    /// What the suite benchmarks.
    pub target: SuiteTarget,
    /// The tasks in the order the suite's `tasks` lists them.
    pub tasks: Vec<Task>,
    /// The file as written.
    pub raw: Value,
}

/// What a suite benchmarks: exactly one of `stage`, `worker` and `scopeMode`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SuiteTarget {
    /// `stage`: a trial's run enters the blueprint at this stage.
    Stage(String),
    /// `worker`: a trial runs this worker alone.
    Worker(String),
    /// `scopeMode`: the whole task tree.
    ScopeMode(String),
}

/// One `benchmarks/<slug>/tasks/<task>.yaml`.
#[derive(Debug, Clone, PartialEq)]
pub struct Task {
    /// The file name without `.yaml`.
    pub slug: String,
    /// `title`.
    pub title: String,
    /// `prompt`: the run's input.
    pub prompt: String,
    /// `startingRepoRefs`, then `x-starting-repo-refs`, in the order written.
    pub starting_refs: Vec<RepoRef>,
    /// `x-hidden-tests`.
    pub hidden_tests: Option<HiddenTests>,
    /// `x-check`'s checks; `None` without `x-check`. A task's `x-check` has no `onFail`: no
    /// stage follows a trial.
    pub checks: Option<Vec<Check>>,
    /// The file as written.
    pub raw: Value,
}

/// A repository at a commit, from either starting-ref list and either OFS form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoRef {
    /// The host of the short form, or `codeForge`.
    pub forge: String,
    /// The owner, possibly a nested namespace.
    pub owner: String,
    /// The repository name.
    pub repo: String,
    /// The full commit name: 40 or 64 hexadecimal characters.
    pub commit: String,
}

/// `x-hidden-tests`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HiddenTests {
    /// A folder of the factory, from its root.
    pub from: String,
    /// Where it goes, from the workspace's root.
    pub to: String,
}

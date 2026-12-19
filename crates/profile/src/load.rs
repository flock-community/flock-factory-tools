//! Reading a factory tree and applying the M2 rules.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Component, Path};

use serde_json::{Map, Value};

use crate::model::{
    Blueprint, Check, Edge, Edges, Factory, Gate, Harness, HookDir, Loaded, Stage, StageCheck,
    Target, When, Worker,
};
use crate::rule::{self, Diagnostic, Rule};
use crate::schema;
use crate::yaml::{self, Document, YamlError, escape};

const FACTORY_FILE: &str = "factory.yaml";
const SCHEMA_VERSION: &str = "0.2.0";
const PROFILE: &str = "open-factory-profile@0.1";
const HOOK_FORMAT: &str = "claude-code";
const DEFAULT_MAX_ROUNDS: u64 = 3;

/// Load the factory tree rooted at `dir` and check what a run depends on.
///
/// `factory` is `Some` only when no diagnostic is an error.
pub fn load(dir: &Path) -> Loaded {
    let mut cx = Cx {
        root: dir,
        diagnostics: Vec::new(),
    };
    let factory = cx.factory();
    rule::sort(&mut cx.diagnostics);
    let mut loaded = Loaded {
        factory,
        diagnostics: cx.diagnostics,
    };
    if loaded.has_errors() {
        loaded.factory = None;
    }
    loaded
}

/// One YAML document and the file it came from, for reporting.
struct Source<'a> {
    file: String,
    doc: &'a Document,
}

struct Cx<'a> {
    root: &'a Path,
    diagnostics: Vec<Diagnostic>,
}

impl Cx<'_> {
    fn report(&mut self, rule: Rule, file: &str, line: Option<usize>, path: &str, message: String) {
        self.diagnostics.push(Diagnostic {
            rule,
            file: file.to_string(),
            line,
            path: path.to_string(),
            message,
        });
    }

    fn at(&mut self, rule: Rule, source: &Source<'_>, pointer: &str, message: String) {
        let line = source.doc.line(pointer);
        self.report(rule, &source.file, line, pointer, message);
    }

    fn errors(&self) -> usize {
        self.diagnostics.len()
    }

    fn factory(&mut self) -> Option<Factory> {
        let doc = self.factory_document()?;
        let source = Source {
            file: FACTORY_FILE.into(),
            doc: &doc,
        };
        if !self.declared_versions(&source) {
            return None;
        }
        let before = self.errors();
        for e in schema::validate_factory(&doc.value) {
            self.at(Rule::FactorySchema, &source, &e.pointer, e.message);
        }
        let valid = self.errors() == before;
        let value = &doc.value;

        let factory_hooks = if valid {
            self.hook_list(&source, "/hooks", value.get("hooks"))
        } else {
            Vec::new()
        };
        let default_hooks = if valid {
            self.hook_list(
                &source,
                "/workerDefaults/hooks",
                value.pointer("/workerDefaults/hooks"),
            )
        } else {
            Vec::new()
        };
        let defaults = value.get("workerDefaults").cloned().unwrap_or(Value::Null);
        let (workers, present) = self.workers(valid.then_some((&defaults, &default_hooks)));
        let blueprint = if valid {
            self.blueprint(&source, &present)
        } else {
            None
        };

        Some(Factory {
            root: self.root.to_path_buf(),
            name: str_at(value, "/name"),
            version: str_at(value, "/x-version"),
            document: value.clone(),
            workers,
            blueprint: blueprint?,
            hooks: factory_hooks,
            worker_defaults: defaults,
            mcp_servers: value.get("mcpServers").cloned(),
            secrets: value.get("secrets").cloned(),
            learning: value.get("x-learning").cloned(),
            skill_sources: value.get("x-skill-sources").cloned(),
        })
    }

    fn factory_document(&mut self) -> Option<Document> {
        let path = self.root.join(FACTORY_FILE);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound || !self.root.is_dir() => {
                self.report(
                    Rule::MissingFactoryYaml,
                    FACTORY_FILE,
                    None,
                    "",
                    format!("no factory.yaml in {}", self.root.display()),
                );
                return None;
            }
            Err(e) => {
                self.report(
                    Rule::InvalidYaml,
                    FACTORY_FILE,
                    None,
                    "",
                    format!("cannot be read: {e}"),
                );
                return None;
            }
        };
        let Ok(text) = String::from_utf8(bytes) else {
            self.report(
                Rule::InvalidYaml,
                FACTORY_FILE,
                None,
                "",
                "is not UTF-8".into(),
            );
            return None;
        };
        self.yaml(FACTORY_FILE, &yaml::normalize_newlines(&text), 1)
    }

    fn yaml(&mut self, file: &str, text: &str, first_line: usize) -> Option<Document> {
        match yaml::parse(text, first_line) {
            Ok(doc) => Some(doc),
            Err(YamlError::Invalid { line, message }) => {
                self.report(Rule::InvalidYaml, file, Some(line), "", message);
                None
            }
            Err(YamlError::Unsupported { line, message }) => {
                self.report(Rule::UnsupportedYaml, file, Some(line), "", message);
                None
            }
        }
    }

    /// The loader implements one OFS revision and one profile; OFS says the declared version
    /// selects the schema, so nothing else is checked against a version it does not declare.
    fn declared_versions(&mut self, source: &Source<'_>) -> bool {
        let mut ok = true;
        for (pointer, expected, rule) in [
            (
                "/schemaVersion",
                SCHEMA_VERSION,
                Rule::UnsupportedSchemaVersion,
            ),
            ("/x-profile", PROFILE, Rule::UnsupportedProfile),
        ] {
            let found = source.doc.value.pointer(pointer);
            if found.and_then(Value::as_str) != Some(expected) {
                let shown = found.map_or("nothing".into(), Value::to_string);
                let line = source.doc.line_of(pointer);
                self.report(
                    rule,
                    &source.file,
                    line,
                    pointer,
                    format!("declares {shown}; this loader implements only \"{expected}\""),
                );
                ok = false;
            }
        }
        ok
    }

    // --- hooks ---

    fn hook_list(
        &mut self,
        source: &Source<'_>,
        pointer: &str,
        list: Option<&Value>,
    ) -> Vec<HookDir> {
        let Some(Value::Array(items)) = list else {
            return Vec::new();
        };
        items
            .iter()
            .enumerate()
            .filter_map(|(i, item)| self.hook(source, &format!("{pointer}/{i}"), item))
            .collect()
    }

    fn hook(&mut self, source: &Source<'_>, pointer: &str, decl: &Value) -> Option<HookDir> {
        let format = str_at(decl, "/format");
        if format != HOOK_FORMAT {
            self.at(
                Rule::UnsupportedFeature,
                source,
                &format!("{pointer}/format"),
                format!("hook format `{format}` is not supported; this runtime enforces only `{HOOK_FORMAT}`"),
            );
            return None;
        }
        if decl.get("repository").is_none() {
            self.at(
                Rule::UnsupportedFeature,
                source,
                pointer,
                "a hook source without `repository` is an absolute path on the runner; only hook directories in the factory's repository are supported".into(),
            );
            return None;
        }
        let path = str_at(decl, "/path");
        let path_pointer = format!("{pointer}/path");
        if !inside(&path) {
            self.at(
                Rule::PathOutsideFactory,
                source,
                &path_pointer,
                format!("hook path `{path}` must be relative and have no `..` segment"),
            );
            return None;
        }
        let dir = self.root.join(&path);
        if !dir.is_dir() {
            self.at(
                Rule::MissingHookDir,
                source,
                &path_pointer,
                format!("hook directory `{path}` does not exist"),
            );
            return None;
        }
        let settings_file = format!("{}/settings.json", path.trim_end_matches('/'));
        let settings = match fs::read_to_string(dir.join("settings.json")) {
            Err(e) => {
                self.report(
                    Rule::InvalidHookSettings,
                    &settings_file,
                    None,
                    "",
                    format!("cannot be read: {e}"),
                );
                return None;
            }
            Ok(text) => match serde_json::from_str::<Value>(&text) {
                Err(e) => {
                    self.report(
                        Rule::InvalidHookSettings,
                        &settings_file,
                        Some(e.line()),
                        "",
                        format!("is not JSON: {e}"),
                    );
                    return None;
                }
                Ok(settings) if !settings.is_object() => {
                    self.report(
                        Rule::InvalidHookSettings,
                        &settings_file,
                        None,
                        "",
                        "must hold a JSON object".into(),
                    );
                    return None;
                }
                Ok(settings) => settings,
            },
        };
        Some(HookDir {
            format,
            path,
            dir,
            strict: decl.get("strict").and_then(Value::as_bool).unwrap_or(false),
            on_ask: decl
                .get("onAsk")
                .and_then(Value::as_str)
                .unwrap_or("deny")
                .to_string(),
            settings,
            source: decl.clone(),
        })
    }

    // --- workers ---

    /// Every `workers/<name>/worker.md`, and the names whose file exists at all (valid or not),
    /// so a broken worker is not also reported as missing.
    fn workers(
        &mut self,
        defaults: Option<(&Value, &Vec<HookDir>)>,
    ) -> (BTreeMap<String, Worker>, BTreeSet<String>) {
        let mut names = BTreeSet::new();
        if let Ok(entries) = fs::read_dir(self.root.join("workers")) {
            for entry in entries.flatten() {
                if let Some(name) = entry.file_name().to_str()
                    && entry.path().join("worker.md").is_file()
                {
                    names.insert(name.to_string());
                }
            }
        }
        let workers = names
            .iter()
            .filter_map(|name| self.worker(name, defaults))
            .map(|w| (w.name.clone(), w))
            .collect();
        (workers, names)
    }

    fn worker(&mut self, name: &str, defaults: Option<(&Value, &Vec<HookDir>)>) -> Option<Worker> {
        let file = format!("workers/{name}/worker.md");
        let Ok(text) = fs::read(self.root.join(&file)).map(String::from_utf8) else {
            self.report(
                Rule::InvalidFrontmatter,
                &file,
                None,
                "",
                "cannot be read".into(),
            );
            return None;
        };
        let Ok(text) = text else {
            self.report(
                Rule::InvalidFrontmatter,
                &file,
                None,
                "",
                "is not UTF-8".into(),
            );
            return None;
        };
        let text = yaml::normalize_newlines(&text);
        let front = match yaml::split_frontmatter(&text) {
            Ok(front) => front,
            Err(message) => {
                self.report(Rule::InvalidFrontmatter, &file, Some(1), "", message);
                return None;
            }
        };
        let mut doc = self.yaml(&file, front.yaml, front.first_line)?;
        if doc.value.is_null() {
            doc.value = Value::Object(Map::new());
        }
        let source = Source {
            file: file.clone(),
            doc: &doc,
        };
        let before = self.errors();
        for e in schema::validate_worker(&doc.value) {
            self.at(Rule::WorkerSchema, &source, &e.pointer, e.message);
        }
        if self.errors() != before {
            return None;
        }
        let fm = &doc.value;
        if fm.get("extends").is_some() {
            self.at(
                Rule::UnsupportedFeature,
                &source,
                "/extends",
                "extending a shared worker is not supported; the worker must carry its own prompt"
                    .into(),
            );
            return None;
        }
        let own_hooks = fm
            .get("hooks")
            .map(|list| self.hook_list(&source, "/hooks", Some(list)));
        let (defaults, default_hooks) = defaults?;
        let inherit = |key: &str| fm.get(key).or_else(|| defaults.get(key)).cloned();
        Some(Worker {
            name: name.to_string(),
            version: str_at(fm, "/x-version"),
            role: fm
                .get("workerRole")
                .and_then(Value::as_str)
                .unwrap_or("custom")
                .to_string(),
            frontmatter: fm.clone(),
            prompt: front.body.to_string(),
            hooks: own_hooks.unwrap_or_else(|| default_hooks.clone()),
            harness: harness(defaults, fm),
            mcp_servers: inherit("mcpServers"),
            secrets: inherit("secrets"),
        })
    }

    // --- blueprint ---

    fn blueprint(&mut self, source: &Source<'_>, workers: &BTreeSet<String>) -> Option<Blueprint> {
        let Some(bp) = source.doc.value.get("blueprint") else {
            self.report(
                Rule::UnsupportedFeature,
                &source.file,
                None,
                "",
                "the factory has no blueprint; this runtime only runs blueprints".into(),
            );
            return None;
        };
        if bp.get("extends").is_some() {
            self.at(
                Rule::UnsupportedFeature,
                source,
                "/blueprint/extends",
                "shared blueprints are not supported".into(),
            );
            return None;
        }
        let foreman = str_at(bp, "/worker");
        self.worker_ref(source, "/blueprint/worker", &foreman, workers);

        let empty = Map::new();
        let stage_values = bp
            .get("stages")
            .and_then(Value::as_object)
            .unwrap_or(&empty);
        let siblings: BTreeSet<&str> = stage_values.keys().map(String::as_str).collect();

        let start = edges(&bp["start"]["to"]);
        self.edge_targets(source, "/blueprint/start/to", &start, &siblings, false);
        self.gate_edges(source, "/blueprint/start", "`start`", &[], &start);

        let stages: Vec<Stage> = stage_values
            .iter()
            .filter_map(|(name, value)| self.stage(source, name, value, &siblings, workers))
            .collect();
        self.joins(source, &stages, &siblings);

        Some(Blueprint {
            worker: foreman,
            start,
            stages,
        })
    }

    fn worker_ref(
        &mut self,
        source: &Source<'_>,
        pointer: &str,
        name: &str,
        workers: &BTreeSet<String>,
    ) {
        if name.contains(['/', '@']) {
            self.at(
                Rule::UnsupportedFeature,
                source,
                pointer,
                format!("shared worker `{name}` is not supported; name a local worker"),
            );
        } else if !workers.contains(name) {
            self.at(
                Rule::MissingWorker,
                source,
                pointer,
                format!("worker `{name}` has no workers/{name}/worker.md"),
            );
        }
    }

    fn stage(
        &mut self,
        source: &Source<'_>,
        name: &str,
        value: &Value,
        siblings: &BTreeSet<&str>,
        workers: &BTreeSet<String>,
    ) -> Option<Stage> {
        let base = format!("/blueprint/stages/{}", escape(name));
        if value.get("extends").is_some() {
            self.at(
                Rule::UnsupportedFeature,
                source,
                &format!("{base}/extends"),
                format!(
                    "stage `{name}` imports a shared blueprint; imported scopes are not supported"
                ),
            );
            return None;
        }
        if value.get("stages").is_some() {
            self.at(
                Rule::UnsupportedFeature,
                source,
                &format!("{base}/stages"),
                format!("stage `{name}` is a nested scope; nested scopes are not supported yet"),
            );
            return None;
        }
        let worker = str_at(value, "/worker");
        self.worker_ref(source, &format!("{base}/worker"), &worker, workers);
        let prompt = self.prompt(source, &base, &value["prompt"]);

        let gates: Vec<Gate> = value
            .get("gates")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .map(|(gate, g)| Gate {
                name: gate.clone(),
                prompt: str_at(g, "/prompt"),
                outputs: str_at(g, "/outputs"),
                answers: strings(g.get("x-answers")),
            })
            .collect();

        let to = edges(&value["to"]);
        self.edge_targets(source, &format!("{base}/to"), &to, siblings, true);
        self.gate_edges(source, &base, &format!("stage `{name}`"), &gates, &to);

        let check = value.get("x-check").map(|c| {
            let on_fail = c
                .get("onFail")
                .and_then(Value::as_str)
                .unwrap_or(name)
                .to_string();
            if !siblings.contains(on_fail.as_str()) {
                self.at(
                    Rule::UnknownOnFailStage,
                    source,
                    &format!("{base}/x-check/onFail"),
                    format!("onFail `{on_fail}` is not a stage in the same scope"),
                );
            }
            StageCheck {
                checks: c["checks"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(check)
                    .collect(),
                on_fail,
            }
        });

        let join = strings(value.get("x-join"));
        for (i, joined) in join.iter().enumerate() {
            let problem = if joined == name {
                Some("a stage cannot wait for itself".to_string())
            } else if !siblings.contains(joined.as_str()) {
                Some(format!("`{joined}` is not a stage in the same scope"))
            } else {
                None
            };
            if let Some(message) = problem {
                self.at(
                    Rule::UnknownJoinStage,
                    source,
                    &format!("{base}/x-join/{i}"),
                    message,
                );
            }
        }

        Some(Stage {
            name: name.to_string(),
            worker,
            prompt: prompt?,
            inputs: value
                .get("inputs")
                .and_then(Value::as_str)
                .map(str::to_string),
            outputs: value
                .get("outputs")
                .and_then(Value::as_str)
                .map(str::to_string),
            gates,
            to,
            check,
            max_rounds: value
                .get("x-max-rounds")
                .and_then(Value::as_u64)
                .unwrap_or(DEFAULT_MAX_ROUNDS),
            parallel: value
                .get("x-parallel")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            join,
            questions: value
                .get("x-questions")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            review: value
                .get("x-review")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            raw: value.clone(),
        })
    }

    fn prompt(&mut self, source: &Source<'_>, base: &str, prompt: &Value) -> Option<String> {
        let file = match prompt {
            Value::String(text) => return Some(text.clone()),
            other => str_at(other, "/file"),
        };
        let pointer = format!("{base}/prompt/file");
        if !inside(&file) {
            self.at(
                Rule::PathOutsideFactory,
                source,
                &pointer,
                format!("prompt file `{file}` must be relative and have no `..` segment"),
            );
            return None;
        }
        match fs::read(self.root.join(&file)).map(String::from_utf8) {
            Ok(Ok(text)) => Some(yaml::normalize_newlines(&text)),
            Ok(Err(_)) => {
                self.at(
                    Rule::MissingPromptFile,
                    source,
                    &pointer,
                    format!("prompt file `{file}` is not UTF-8"),
                );
                None
            }
            Err(e) => {
                self.at(
                    Rule::MissingPromptFile,
                    source,
                    &pointer,
                    format!("prompt file `{file}` cannot be read: {e}"),
                );
                None
            }
        }
    }

    fn edge_targets(
        &mut self,
        source: &Source<'_>,
        pointer: &str,
        edges: &Edges,
        siblings: &BTreeSet<&str>,
        end_allowed: bool,
    ) {
        for (at, target) in edge_pointers(pointer, edges) {
            let problem = match target {
                Target::End if !end_allowed => Some("`start` cannot go to `end`".to_string()),
                Target::End => None,
                Target::Stage(name) if siblings.contains(name.as_str()) => None,
                Target::Stage(name) => Some(format!("`{name}` is not a stage in the same scope")),
            };
            if let Some(message) = problem {
                self.at(Rule::UnknownEdgeTarget, source, &at, message);
            }
        }
    }

    /// After a gate the human's answer, never a worker, decides where the run goes: each answer
    /// needs an edge to follow, and no edge may bypass the answer. An unconditional `to` follows
    /// every answer.
    fn gate_edges(
        &mut self,
        source: &Source<'_>,
        base: &str,
        owner: &str,
        gates: &[Gate],
        to: &Edges,
    ) {
        let Edges::When(list) = to else {
            return;
        };
        let mut followed = BTreeSet::new();
        for (i, edge) in list.iter().enumerate() {
            let at = format!("{base}/to/{i}");
            match &edge.x_when {
                Some(When::Gate { gate, answer }) => {
                    match gates.iter().find(|g| &g.name == gate) {
                        None => self.at(
                            Rule::UnknownGate,
                            source,
                            &format!("{at}/x-when/gate"),
                            format!("{owner} has no gate `{gate}`"),
                        ),
                        Some(g) if !g.answers.contains(answer) => self.at(
                            Rule::UnknownGateAnswer,
                            source,
                            &format!("{at}/x-when/answer"),
                            format!("gate `{gate}` has no answer `{answer}` in its x-answers"),
                        ),
                        Some(_) => {
                            followed.insert((gate.as_str(), answer.as_str()));
                        }
                    }
                }
                Some(When::Check(_)) if !gates.is_empty() => self.at(
                    Rule::EdgeWithoutGateAnswer,
                    source,
                    &format!("{at}/x-when"),
                    format!("{owner} has a gate, so this edge must follow one of its answers, not a check"),
                ),
                None if !gates.is_empty() => self.at(
                    Rule::EdgeWithoutGateAnswer,
                    source,
                    &at,
                    format!("{owner} has a gate, so this edge needs an x-when naming one of its answers"),
                ),
                _ => {}
            }
        }
        for gate in gates {
            for (j, answer) in gate.answers.iter().enumerate() {
                if !followed.contains(&(gate.name.as_str(), answer.as_str())) {
                    self.at(
                        Rule::GateAnswerWithoutEdge,
                        source,
                        &format!("{base}/gates/{}/x-answers/{j}", escape(&gate.name)),
                        format!(
                            "no edge of {owner} follows answer `{answer}` of gate `{}`",
                            gate.name
                        ),
                    );
                }
            }
        }
    }

    /// A stage listed in `x-join` must go to the join and nowhere else: then every branch the
    /// runtime starts arrives at the join, which can neither wait for a branch that left nor
    /// run beside one that is still going elsewhere.
    fn joins(&mut self, source: &Source<'_>, stages: &[Stage], siblings: &BTreeSet<&str>) {
        for join in stages {
            for joined in &join.join {
                if joined == &join.name || !siblings.contains(joined.as_str()) {
                    continue;
                }
                let Some(listed) = stages.iter().find(|s| &s.name == joined) else {
                    continue;
                };
                let base = format!("/blueprint/stages/{}/to", escape(joined));
                for (at, target) in edge_pointers(&base, &listed.to) {
                    if *target != Target::Stage(join.name.clone()) {
                        self.at(
                            Rule::JoinNotReached,
                            source,
                            &at,
                            format!(
                                "`{joined}` is joined at `{}`, so every edge out of it must go there",
                                join.name
                            ),
                        );
                    }
                }
            }
        }
    }
}

/// Each target with the pointer of the value naming it.
fn edge_pointers<'e>(pointer: &str, edges: &'e Edges) -> Vec<(String, &'e Target)> {
    match edges {
        Edges::To(target) => vec![(pointer.to_string(), target)],
        Edges::When(list) => list
            .iter()
            .enumerate()
            .map(|(i, e)| (format!("{pointer}/{i}/stage"), &e.target))
            .collect(),
    }
}

fn str_at(value: &Value, pointer: &str) -> String {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// Relative, non-empty and without `..`: OFS forbids `..` in hook paths and keeps prompt files
/// inside the factory root.
fn inside(path: &str) -> bool {
    !path.is_empty()
        && Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

fn target(name: &str) -> Target {
    if name == "end" {
        Target::End
    } else {
        Target::Stage(name.to_string())
    }
}

fn edges(value: &Value) -> Edges {
    match value {
        Value::Array(items) => Edges::When(
            items
                .iter()
                .map(|e| Edge {
                    target: target(&str_at(e, "/stage")),
                    when: str_at(e, "/when"),
                    x_when: e.get("x-when").map(when),
                })
                .collect(),
        ),
        other => Edges::To(target(other.as_str().unwrap_or_default())),
    }
}

fn strings(list: Option<&Value>) -> Vec<String> {
    list.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

fn when(value: &Value) -> When {
    match value.get("gate") {
        Some(gate) => When::Gate {
            gate: gate.as_str().unwrap_or_default().to_string(),
            answer: str_at(value, "/answer"),
        },
        None => When::Check(check(value)),
    }
}

fn check(value: &Value) -> Check {
    if let Some(command) = value.get("run").and_then(Value::as_str) {
        return Check::Run {
            command: command.to_string(),
            timeout: value.get("timeout").and_then(Value::as_u64),
        };
    }
    match value.pointer("/orf/tagBelow") {
        Some(tag) => Check::TagBelow {
            id: str_at(tag, "/id"),
            value: tag.get("value").and_then(Value::as_f64).unwrap_or_default(),
        },
        None if value["orf"] == "no-own-open-blocking" => Check::NoOwnOpenBlocking,
        None => Check::NoOpenBlocking,
    }
}

/// OFS §4: an omitted or null field inherits, a null `reasoningLevel` or `auth` clears, and
/// `model:` alone selects the runtime's default harness.
fn harness(defaults: &Value, worker: &Value) -> Harness {
    let text = |v: Option<&Value>| v.and_then(Value::as_str).map(str::to_string);
    let mut base = match (defaults.get("harness"), defaults.get("model")) {
        (Some(h), _) => Harness {
            kind: text(h.get("type")),
            model: text(h.get("model")),
            reasoning_level: text(h.get("reasoningLevel")).filter(|s| !s.is_empty()),
            auth: h.get("auth").filter(|a| !a.is_null()).cloned(),
        },
        (None, model) => Harness {
            kind: None,
            model: text(model),
            reasoning_level: None,
            auth: None,
        },
    };
    if let Some(model) = worker.get("model").and_then(Value::as_str) {
        return Harness {
            kind: None,
            model: Some(model.to_string()),
            reasoning_level: None,
            auth: None,
        };
    }
    if let Some(h) = worker.get("harness") {
        if let Some(kind) = text(h.get("type")) {
            base.kind = Some(kind);
        }
        if let Some(model) = text(h.get("model")) {
            base.model = Some(model);
        }
        if let Some(level) = h.get("reasoningLevel") {
            base.reasoning_level = level.as_str().filter(|s| !s.is_empty()).map(str::to_string);
        }
        if let Some(auth) = h.get("auth") {
            base.auth = (!auth.is_null()).then(|| auth.clone());
        }
    }
    base
}

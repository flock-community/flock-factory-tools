//! Reading a factory tree and applying the M2 and M5 rules.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::io;
use std::path::{Component, Path};

use serde_json::{Map, Value};

use crate::model::{
    self, Accept, AcceptRule, Analyse, Analyser, Band, Blueprint, Catcher, Check, Edge, Edges,
    Factory, Gate, Given, Harness, HiddenTests, HookDir, Kind, Limits, Loaded, NotRun, RepoRef,
    Requirement, Stack, Stage, StageCheck, Suite, SuiteTarget, TagDefinition, Target, Task,
    Tickets, When, Worker,
};
use crate::rule::{self, Diagnostic, Rule};
use crate::schema;
use crate::yaml::{self, Document, YamlError, escape};

const FACTORY_FILE: &str = "factory.yaml";
const SCHEMA_VERSION: &str = "0.2.0";
const PROFILE: &str = "open-factory-profile@0.1";
const HOOK_FORMAT: &str = "claude-code";
const HARNESS: &str = "claude-code";
/// Headers that carry credentials; OFS §5.6 names `Authorization` and `Cookie` as examples.
const CREDENTIAL_HEADERS: [&str; 4] = [
    "authorization",
    "proxy-authorization",
    "cookie",
    "set-cookie",
];
const DEFAULT_MAX_ROUNDS: u64 = 3;
const DEFAULT_ACCEPT_RUNS: u64 = 3;

/// Load the factory tree rooted at `dir` and check what a run depends on.
///
/// `factory` is `Some` only when no diagnostic is an error.
pub fn load(dir: &Path) -> Loaded {
    let mut cx = Cx {
        root: dir,
        diagnostics: Vec::new(),
        worker_docs: BTreeMap::new(),
        repos: None,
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
    /// Each loaded worker's frontmatter, kept for the lines of later findings about it.
    worker_docs: BTreeMap<String, Document>,
    /// `repositories`, once `factory.yaml` passed its schema; until then no reference to one is
    /// judged, so a broken `factory.yaml` is not also reported at every reference.
    repos: Option<Vec<Repo>>,
}

/// One entry of `repositories`, with the forge it is on when that is known.
struct Repo {
    owner: String,
    name: String,
    forge: Option<String>,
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
        if valid {
            self.repositories(&source);
            self.harness_support(&source, "/workerDefaults/harness");
        }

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
        let tags = if valid {
            self.tags(&source)
        } else {
            Vec::new()
        };
        let stacks = if valid { self.stacks(&source) } else { None };
        let analysers = if valid {
            self.analysers(&source, &tags)
        } else {
            Vec::new()
        };
        let defaults = value.get("workerDefaults").cloned().unwrap_or(Value::Null);
        let (workers, present) = self.workers(valid.then_some((&defaults, &default_hooks)));
        let (shared_guides, documents) = if valid {
            (
                self.shared_guides(&source, &present),
                self.documents(&source, &present),
            )
        } else {
            Default::default()
        };
        let (entries, suites, not_run) = if valid {
            self.files(&source, &workers, &present)
        } else {
            (BTreeSet::new(), Vec::new(), NotRun::default())
        };
        let blueprint = if valid {
            let before = self.errors();
            let declared: BTreeSet<String> = analysers.iter().map(|a| a.id.clone()).collect();
            let blueprint = self.blueprint(&source, &present, &declared);
            if let Some(bp) = &blueprint {
                // Counting paths over a graph with a broken edge or a dropped stage would only
                // repeat that error as unreachable stages.
                if self.errors() == before {
                    self.flow(&source, bp, &entries);
                }
                self.foreman(&source, &bp.worker, &workers);
                if value.get("x-tickets").is_none() {
                    self.sized_without_tickets(&source, bp);
                }
            }
            blueprint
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
            accept: value.pointer("/x-learning/accept").map(|a| Accept {
                suite: str_at(a, "/suite"),
                runs: a
                    .get("runs")
                    .and_then(Value::as_u64)
                    .unwrap_or(DEFAULT_ACCEPT_RUNS),
                rule: if a["rule"] == "improves" {
                    AcceptRule::Improves
                } else {
                    AcceptRule::NoRegression
                },
            }),
            suites,
            skill_sources: value.get("x-skill-sources").cloned(),
            tags,
            addons: value
                .pointer("/x-addons/path")
                .and_then(Value::as_str)
                .map(|path| path.trim_end_matches('/').to_string()),
            shared_guides,
            documents,
            limits: Limits {
                timeout: value.pointer("/x-limits/timeout").and_then(Value::as_u64),
                max_usd: value.pointer("/x-limits/maxUsd").and_then(Value::as_f64),
                max_tokens: value.pointer("/x-limits/maxTokens").and_then(Value::as_u64),
            },
            tickets: value.get("x-tickets").map(|t| Tickets {
                files: str_at(t, "/files"),
                max_examples: t["maxExamples"].as_u64().unwrap_or_default(),
            }),
            stacks,
            analysers,
            not_run,
        })
    }

    /// OFS §5.1: with more than one forge, a repository cannot inherit one.
    fn repositories(&mut self, source: &Source<'_>) {
        let value = &source.doc.value;
        let forges = strings(value.get("codeForges"));
        let mut repos = Vec::new();
        for (i, r) in value
            .get("repositories")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
        {
            let own = r.get("codeForge").and_then(Value::as_str);
            if own.is_none() && forges.len() > 1 {
                self.at(
                    Rule::MissingCodeForge,
                    source,
                    &format!("/repositories/{i}"),
                    format!(
                        "repository {}/{} declares no codeForge, and codeForges lists {}",
                        str_at(r, "/owner"),
                        str_at(r, "/name"),
                        forges.join(", ")
                    ),
                );
            }
            repos.push(Repo {
                owner: str_at(r, "/owner"),
                name: str_at(r, "/name"),
                forge: own
                    .map(str::to_string)
                    .or_else(|| (forges.len() == 1).then(|| forges[0].clone())),
            });
        }
        self.repos = Some(repos);
    }

    /// Whether `reference` (`{ owner, name, codeForge? }`) names exactly one entry of
    /// `repositories` (OFS §4, §5.1); reports it when not.
    fn attached(&mut self, source: &Source<'_>, pointer: &str, reference: &Value) -> bool {
        let Some(repos) = &self.repos else {
            return true;
        };
        let (owner, name) = (str_at(reference, "/owner"), str_at(reference, "/name"));
        let forge = reference.get("codeForge").and_then(Value::as_str);
        let found = repos
            .iter()
            .filter(|r| r.owner == owner && r.name == name)
            .filter(|r| forge.is_none_or(|f| r.forge.as_deref().is_none_or(|own| own == f)))
            .count();
        let problem = match found {
            1 => return true,
            0 => format!(
                "repository {owner}/{name}{} is not in `repositories` of factory.yaml",
                forge.map(|f| format!(" on {f}")).unwrap_or_default()
            ),
            _ => format!(
                "repository {owner}/{name} is in `repositories` on more than one code forge; name its codeForge"
            ),
        };
        self.at(Rule::UnknownRepository, source, pointer, problem);
        false
    }

    fn required_repos(&mut self, source: &Source<'_>) {
        let list = source.doc.value.get("requiredRepos").cloned();
        for (i, r) in list
            .as_ref()
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
        {
            self.attached(source, &format!("/requiredRepos/{i}"), r);
        }
    }

    /// Every worker runs in Claude Code, which takes no reasoning level from these tools: a
    /// harness or level they would drop is refused rather than ignored.
    fn harness_support(&mut self, source: &Source<'_>, pointer: &str) {
        let harness = source.doc.value.pointer(pointer);
        if let Some(kind) = harness
            .and_then(|h| h.get("type"))
            .and_then(Value::as_str)
            .filter(|k| *k != HARNESS)
        {
            self.at(
                Rule::UnsupportedFeature,
                source,
                &format!("{pointer}/type"),
                format!("harness `{kind}` is not supported; these tools run every worker with `{HARNESS}`"),
            );
        }
        if harness
            .and_then(|h| h.get("reasoningLevel"))
            .and_then(Value::as_str)
            .is_some_and(|level| !level.is_empty())
        {
            self.at(
                Rule::UnsupportedFeature,
                source,
                &format!("{pointer}/reasoningLevel"),
                "`reasoningLevel` is not supported; these tools pass no reasoning level to Claude Code".into(),
            );
        }
    }

    /// `x-addons.guides`, after the schema: the workers must exist.
    fn shared_guides(
        &mut self,
        source: &Source<'_>,
        present: &BTreeSet<String>,
    ) -> Vec<(String, Vec<String>)> {
        let written = source.doc.value.pointer("/x-addons/guides");
        let mut guides = Vec::new();
        for (role, workers) in written.and_then(Value::as_object).into_iter().flatten() {
            let workers = strings(Some(workers));
            for (i, worker) in workers.iter().enumerate() {
                let pointer = format!("/x-addons/guides/{role}/{i}");
                self.worker_ref(source, &pointer, worker, present);
            }
            guides.push((role.clone(), workers));
        }
        guides
    }

    /// `x-documents`, after the schema: the workers must exist.
    fn documents(
        &mut self,
        source: &Source<'_>,
        present: &BTreeSet<String>,
    ) -> Vec<model::Document> {
        let written = source.doc.value.get("x-documents");
        let mut documents = Vec::new();
        for (i, document) in written
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
        {
            let workers = strings(document.get("workers"));
            for (j, worker) in workers.iter().enumerate() {
                let pointer = format!("/x-documents/{i}/workers/{j}");
                self.worker_ref(source, &pointer, worker, present);
            }
            documents.push(model::Document {
                file: str_at(document, "/file"),
                given: if document["given"] == "always" {
                    Given::Always
                } else {
                    Given::Linked
                },
                workers,
            });
        }
        documents
    }

    /// `x-stacks`, after the schema: what it cannot say is a name used twice in one gate.
    fn stacks(&mut self, source: &Source<'_>) -> Option<Vec<Stack>> {
        let written = source.doc.value.get("x-stacks")?.as_object()?.clone();
        let mut stacks = Vec::new();
        for (name, stack) in &written {
            let mut gate = Vec::new();
            let mut first: BTreeMap<String, usize> = BTreeMap::new();
            for (i, requirement) in stack["gate"].as_array().into_iter().flatten().enumerate() {
                let named = str_at(requirement, "/name");
                if let Some(earlier) = first.get(&named) {
                    self.at(
                        Rule::RequirementNamedTwice,
                        source,
                        &format!("/x-stacks/{name}/gate/{i}"),
                        format!(
                            "stack `{name}` already has a requirement `{named}`, at /x-stacks/{name}/gate/{earlier}"
                        ),
                    );
                } else {
                    first.insert(named.clone(), i);
                }
                gate.push(Requirement {
                    kind: Kind::from_word(&str_at(requirement, "/kind"))?,
                    name: named,
                    run: str_at(requirement, "/run"),
                    timeout: requirement.get("timeout").and_then(Value::as_u64),
                });
            }
            stacks.push(Stack {
                name: name.clone(),
                when: str_at(stack, "/when"),
                gate,
            });
        }
        Some(stacks)
    }

    /// `x-analysers`, after the schema: an id used twice, and a tag entry that is neither a core
    /// ORF tag nor defined in `x-tags`.
    fn analysers(&mut self, source: &Source<'_>, tags: &[TagDefinition]) -> Vec<Analyser> {
        let written: Vec<Value> = source
            .doc
            .value
            .get("x-analysers")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut first: BTreeMap<String, usize> = BTreeMap::new();
        let mut analysers = Vec::new();
        for (i, written) in written.iter().enumerate() {
            let id = str_at(written, "/id");
            if let Some(earlier) = first.get(&id) {
                self.at(
                    Rule::AnalyserNamedTwice,
                    source,
                    &format!("/x-analysers/{i}/id"),
                    format!("analyser `{id}` is already declared at /x-analysers/{earlier}"),
                );
            } else {
                first.insert(id.clone(), i);
            }
            let entries = strings(written.get("tags"));
            for (k, entry) in entries.iter().enumerate() {
                if entry.starts_with(Catcher::NAMESPACE) {
                    self.reserved_tag(source, &format!("/x-analysers/{i}/tags/{k}"), entry);
                    continue;
                }
                let problem = match entry.strip_suffix("/*") {
                    Some(namespace) => (!tags
                        .iter()
                        .any(|t| t.id.starts_with(&format!("{namespace}/"))))
                    .then(|| format!("`{entry}` covers no tag that x-tags defines")),
                    None => (!orf::CORE_TAGS.contains(&entry.as_str())
                        && !tags.iter().any(|t| &t.id == entry))
                    .then(|| format!("`{entry}` is neither a core ORF tag nor defined in x-tags")),
                };
                if let Some(message) = problem {
                    self.at(
                        Rule::AnalyserTagUndefined,
                        source,
                        &format!("/x-analysers/{i}/tags/{k}"),
                        message,
                    );
                }
            }
            analysers.push(Analyser {
                id,
                run: str_at(written, "/run"),
                tags: entries,
                timeout: written.get("timeout").and_then(Value::as_u64),
            });
        }
        analysers
    }

    /// Profile §14: `catcher/*` is written by the worker of a stage with `x-classify` and
    /// defined by the runtime.
    fn reserved_tag(&mut self, source: &Source<'_>, pointer: &str, tag: &str) {
        self.at(
            Rule::ReservedTag,
            source,
            pointer,
            format!(
                "`{tag}` is reserved: the runtime defines `{}*`, and only the worker of a stage \
                 with x-classify writes it",
                Catcher::NAMESPACE
            ),
        );
    }

    /// `x-tags`, judged by the ORF module's own view rules, so a definition the run's log would
    /// refuse is refused here, before any run starts.
    fn tags(&mut self, source: &Source<'_>) -> Vec<TagDefinition> {
        let written: Vec<Value> = source
            .doc
            .value
            .get("x-tags")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut kept = Vec::new();
        for (i, tag) in written.iter().enumerate() {
            let schema = orf::validate_view(&definitions_view(std::slice::from_ref(tag)));
            // The factory schema has already reported a definition of the wrong shape.
            if !schema.iter().any(|d| d.rule == orf::Rule::ViewSchema) {
                kept.push(i);
            }
        }
        let view = definitions_view(&kept.iter().map(|&i| written[i].clone()).collect::<Vec<_>>());
        let mut first: BTreeMap<&str, usize> = BTreeMap::new();
        for &i in &kept {
            let id = written[i]["id"].as_str().unwrap_or_default();
            if id.starts_with(Catcher::NAMESPACE) {
                self.reserved_tag(source, &format!("/x-tags/{i}/id"), id);
            }
            if let Some(earlier) = first.get(id) {
                self.at(
                    Rule::TagDefinedTwice,
                    source,
                    &format!("/x-tags/{i}"),
                    format!("tag `{id}` is already defined at /x-tags/{earlier}"),
                );
            } else {
                first.insert(id, i);
            }
        }
        for d in orf::validate_view(&view) {
            if !matches!(
                d.rule,
                orf::Rule::BandMinNotBelowMax | orf::Rule::BandsUnsorted | orf::Rule::BandsOverlap
            ) {
                continue;
            }
            let Some(rest) = d.at.strip_prefix("/definitions/tags/") else {
                continue;
            };
            let (k, band) = rest.split_once('/').unwrap_or((rest, ""));
            let Some(&i) = k.parse::<usize>().ok().and_then(|k| kept.get(k)) else {
                continue;
            };
            let message = d.message.trim_end_matches('.').to_string();
            self.at(
                Rule::TagBands,
                source,
                &format!("/x-tags/{i}/{band}"),
                message,
            );
        }
        written
            .iter()
            .map(|tag| TagDefinition {
                id: str_at(tag, "/id"),
                description: str_at(tag, "/description"),
                bands: tag
                    .get("bands")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|b| Band {
                        min: b["min"].as_f64().unwrap_or_default(),
                        max: b["max"].as_f64().unwrap_or_default(),
                        meaning: str_at(b, "/meaning"),
                    })
                    .collect(),
                raw: tag.clone(),
            })
            .collect()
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
        let Some(repository) = decl.get("repository") else {
            self.at(
                Rule::UnsupportedFeature,
                source,
                pointer,
                "a hook source without `repository` is an absolute path on the runner; only hook directories in the factory's repository are supported".into(),
            );
            return None;
        };
        // OFS gives no way to tell which attached repository holds the factory itself, so
        // the directory is looked up in this tree; `missing-hook-dir` below covers the rest.
        if !self.attached(source, &format!("{pointer}/repository"), repository) {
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
        // Headless workers are never asked, so `deny` is what `dontAsk` already does; ending the
        // whole run on an ask has nothing in Claude Code to hang on.
        if decl.get("onAsk").and_then(Value::as_str) == Some("fail_run") {
            self.at(
                Rule::UnsupportedFeature,
                source,
                &format!("{pointer}/onAsk"),
                "`onAsk: fail_run` is not supported; a worker's ask is denied and the worker goes on (`onAsk: deny`)".into(),
            );
        }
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

    /// A Markdown file with frontmatter (OFS §3): the frontmatter, `{}` when empty, and the body.
    fn markdown(&mut self, file: &str) -> Option<(Document, String)> {
        let Ok(text) = fs::read(self.root.join(file)).map(String::from_utf8) else {
            self.report(
                Rule::InvalidFrontmatter,
                file,
                None,
                "",
                "cannot be read".into(),
            );
            return None;
        };
        let Ok(text) = text else {
            self.report(
                Rule::InvalidFrontmatter,
                file,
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
                self.report(Rule::InvalidFrontmatter, file, Some(1), "", message);
                return None;
            }
        };
        let mut doc = self.yaml(file, front.yaml, front.first_line)?;
        if doc.value.is_null() {
            doc.value = Value::Object(Map::new());
        }
        Some((doc, front.body.to_string()))
    }

    /// A YAML file of the tree (OFS §3).
    fn yaml_file(&mut self, file: &str) -> Option<Document> {
        match fs::read(self.root.join(file)).map(String::from_utf8) {
            Ok(Ok(text)) => self.yaml(file, &yaml::normalize_newlines(&text), 1),
            Ok(Err(_)) => {
                self.report(Rule::InvalidYaml, file, None, "", "is not UTF-8".into());
                None
            }
            Err(e) => {
                self.report(
                    Rule::InvalidYaml,
                    file,
                    None,
                    "",
                    format!("cannot be read: {e}"),
                );
                None
            }
        }
    }

    fn worker(&mut self, name: &str, defaults: Option<(&Value, &Vec<HookDir>)>) -> Option<Worker> {
        let file = format!("workers/{name}/worker.md");
        let (doc, body) = self.markdown(&file)?;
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
        self.harness_support(&source, "/harness");
        self.required_repos(&source);
        let own_hooks = fm
            .get("hooks")
            .map(|list| self.hook_list(&source, "/hooks", Some(list)));
        let (defaults, default_hooks) = defaults?;
        let inherit = |key: &str| fm.get(key).or_else(|| defaults.get(key)).cloned();
        let worker = Worker {
            name: name.to_string(),
            version: str_at(fm, "/x-version"),
            role: fm
                .get("workerRole")
                .and_then(Value::as_str)
                .unwrap_or("custom")
                .to_string(),
            frontmatter: fm.clone(),
            prompt: body,
            hooks: own_hooks.unwrap_or_else(|| default_hooks.clone()),
            harness: harness(defaults, fm),
            mcp_servers: inherit("mcpServers"),
            secrets: inherit("secrets"),
            required_skills: strings(fm.get("x-required-skills")),
        };
        self.worker_docs.insert(name.to_string(), doc);
        Some(worker)
    }

    // --- blueprint ---

    fn blueprint(
        &mut self,
        source: &Source<'_>,
        workers: &BTreeSet<String>,
        analysers: &BTreeSet<String>,
    ) -> Option<Blueprint> {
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
            .filter_map(|(name, value)| {
                self.stage(source, name, value, &siblings, workers, analysers)
            })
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
        analysers: &BTreeSet<String>,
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

        let analyse = value.get("x-analyse").map(|a| {
            let named = strings(a.get("analysers"));
            for (i, id) in named.iter().enumerate() {
                if !analysers.contains(id) {
                    self.at(
                        Rule::UnknownAnalyser,
                        source,
                        &format!("{base}/x-analyse/analysers/{i}"),
                        format!("analyser `{id}` is not declared in x-analysers"),
                    );
                }
            }
            let on_fail = a
                .pointer("/require/onFail")
                .and_then(Value::as_str)
                .unwrap_or(name)
                .to_string();
            if !siblings.contains(on_fail.as_str()) {
                self.at(
                    Rule::UnknownOnFailStage,
                    source,
                    &format!("{base}/x-analyse/require/onFail"),
                    format!("onFail `{on_fail}` is not a stage in the same scope"),
                );
            }
            Analyse {
                analysers: named,
                require: a
                    .pointer("/require/checks")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(self::check)
                    .collect(),
                on_fail,
            }
        });

        let flag = |key: &str| value.get(key).and_then(Value::as_bool).unwrap_or(false);
        let (review, classify) = (flag("x-review"), flag("x-classify"));
        if classify && (review || !gates.is_empty()) {
            let (what, why) = if review {
                (
                    "x-review",
                    "its worker judges the findings and not the change",
                )
            } else {
                (
                    "a gate",
                    "the stage is passed over when nothing was fixed, so nobody might be asked",
                )
            };
            self.at(
                Rule::ClassifyWithJudgement,
                source,
                &format!("{base}/x-classify"),
                format!("stage `{name}` has x-classify and {what}: {why}"),
            );
        }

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
            parallel: flag("x-parallel"),
            join,
            questions: flag("x-questions"),
            review,
            analyse,
            classify,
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
                Some(When::Ticket(_)) if !gates.is_empty() => self.at(
                    Rule::EdgeWithoutGateAnswer,
                    source,
                    &format!("{at}/x-when"),
                    format!("{owner} has a gate, so this edge must follow one of its answers, not the ticket key"),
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

    // --- M5: foreman, flow, files around the blueprint ---

    /// OFS §5.2: exactly one worker has `workerRole: foreman`; §5.3: the root scope's worker is it.
    /// A worker that failed to load is left out: its own error comes first.
    fn foreman(&mut self, source: &Source<'_>, named: &str, workers: &BTreeMap<String, Worker>) {
        let Some(worker) = workers.get(named) else {
            return;
        };
        let foremen: Vec<&str> = workers
            .values()
            .filter(|w| w.role == "foreman")
            .map(|w| w.name.as_str())
            .collect();
        if worker.role != "foreman" {
            let found = match foremen.as_slice() {
                [] => "no worker has `workerRole: foreman`".to_string(),
                [one] => {
                    format!("the foreman is `{one}`, the one worker with `workerRole: foreman`")
                }
                many => format!(
                    "`{}` all have `workerRole: foreman`, and a factory has exactly one",
                    many.join("`, `")
                ),
            };
            self.at(
                Rule::Foreman,
                source,
                "/blueprint/worker",
                format!("`blueprint.worker` names `{named}`, but {found}"),
            );
            return;
        }
        for other in foremen.into_iter().filter(|f| *f != named) {
            let file = format!("workers/{other}/worker.md");
            let line = self
                .worker_docs
                .get(other)
                .and_then(|d| d.line("/workerRole"));
            self.report(
                Rule::Foreman,
                &file,
                line,
                "/workerRole",
                format!("a second foreman: a factory has exactly one, and `blueprint.worker` names `{named}`"),
            );
        }
    }

    /// Profile §16: the check needs to know which files are tickets and how many examples fit.
    fn sized_without_tickets(&mut self, source: &Source<'_>, bp: &Blueprint) {
        let mut checks = edge_checks("/blueprint/start/to", &bp.start);
        for stage in &bp.stages {
            let base = format!("/blueprint/stages/{}", escape(&stage.name));
            let own = stage.check.as_ref().map(|c| ("x-check", &c.checks));
            let before = stage
                .analyse
                .as_ref()
                .map(|a| ("x-analyse/require", &a.require));
            for (key, list) in own.into_iter().chain(before) {
                let at = |i| format!("{base}/{key}/checks/{i}");
                checks.extend(list.iter().enumerate().map(|(i, check)| (at(i), check)));
            }
            checks.extend(edge_checks(&format!("{base}/to"), &stage.to));
        }
        for (pointer, _) in checks.iter().filter(|(_, c)| **c == Check::TicketsSized) {
            self.at(
                Rule::MissingXTickets,
                source,
                pointer,
                "the check `tickets: sized` needs `x-tickets`, with `files` and `maxExamples`"
                    .into(),
            );
        }
    }

    /// `entries`: the stages an automation or a benchmark suite starts at (PROFILE §3).
    fn flow(&mut self, source: &Source<'_>, bp: &Blueprint, entries: &BTreeSet<String>) {
        for stage in bp.stages.iter().filter(|s| s.parallel) {
            let edges = stage.to.targets().len();
            if edges < 2 {
                self.at(
                    Rule::ParallelSingleEdge,
                    source,
                    &format!("/blueprint/stages/{}/x-parallel", escape(&stage.name)),
                    format!("stage `{}` follows all its edges at once, but has {edges}; give it at least two or drop x-parallel", stage.name),
                );
            }
        }

        let (_, end) = reachable(bp, &BTreeSet::new());
        let (reached, _) = reachable(bp, entries);
        if !end {
            self.at(
                Rule::EndUnreachable,
                source,
                "/blueprint/start",
                "`end` cannot be reached from `start` over edges and onFail".into(),
            );
        }
        for stage in &bp.stages {
            if !reached.contains(stage.name.as_str()) {
                self.at(
                    Rule::UnreachableStage,
                    source,
                    &format!("/blueprint/stages/{}", escape(&stage.name)),
                    format!(
                        "stage `{}` cannot be reached over edges and onFail from `start` or from a stage an automation or a benchmark suite enters",
                        stage.name
                    ),
                );
            }
        }

        let counts = checking_to_end(bp);
        let count = |target: &Target| match target {
            Target::End => Some(0),
            Target::Stage(name) => counts.get(name.as_str()).copied(),
        };
        // A parallel stage follows every edge, so none of them can skip anything.
        for stage in bp.stages.iter().filter(|s| !s.parallel) {
            let Edges::When(list) = &stage.to else {
                continue;
            };
            let Some((most, most_target)) = list
                .iter()
                .filter_map(|e| count(&e.target).map(|c| (c, &e.target)))
                .max_by_key(|(c, _)| *c)
            else {
                continue;
            };
            for (i, edge) in list.iter().enumerate() {
                let Some(c) = count(&edge.target) else {
                    continue;
                };
                if c < most && edge.x_when.is_none() {
                    self.at(
                        Rule::LessCheckingWithoutXWhen,
                        source,
                        &format!("/blueprint/stages/{}/to/{i}", escape(&stage.name)),
                        format!(
                            "this edge reaches `end` past {c} checked stage(s), the edge to `{}` past {most}; an edge to less checking needs x-when",
                            target_name(most_target)
                        ),
                    );
                }
            }
        }
    }

    /// Runners, webhooks, scorers, benchmarks, skills and automations: what `factory.yaml` and
    /// these files name must exist, and each file passes its schema. Returns the stages
    /// automations and suites enter, the suites, and what the tools do not run.
    fn files(
        &mut self,
        source: &Source<'_>,
        workers: &BTreeMap<String, Worker>,
        present: &BTreeSet<String>,
    ) -> (BTreeSet<String>, Vec<Suite>, NotRun) {
        let mut entered = BTreeSet::new();
        let mut not_run = NotRun::default();
        let value = &source.doc.value;
        let runners: BTreeSet<String> = entries(&self.root.join("runners"))
            .into_iter()
            .filter_map(|f| f.strip_suffix(".yaml").map(str::to_string))
            .collect();
        for runner in &runners {
            let file = format!("runners/{runner}.yaml");
            if let Some(doc) = self.yaml_file(&file) {
                let runner = Source { file, doc: &doc };
                for e in schema::validate_runner(&doc.value) {
                    self.at(Rule::RunnerSchema, &runner, &e.pointer, e.message);
                }
            }
        }
        not_run.runners = runners.iter().cloned().collect();
        not_run.webhooks = self.webhooks();
        // Without an inline blueprint the stages are unknown, and that is already an error.
        let stages: Option<BTreeSet<String>> = value
            .get("blueprint")
            .filter(|bp| bp.get("extends").is_none())
            .map(|bp| {
                bp.get("stages")
                    .and_then(Value::as_object)
                    .map(|m| m.keys().cloned().collect())
                    .unwrap_or_default()
            });

        for pointer in ["/workerDefaults/runner", "/scorerDefaults/runner"] {
            self.runner_ref(source, pointer, &runners);
        }
        for name in workers.keys() {
            if let Some(doc) = self.worker_docs.remove(name) {
                let worker_source = Source {
                    file: format!("workers/{name}/worker.md"),
                    doc: &doc,
                };
                self.runner_ref(&worker_source, "/runner", &runners);
                self.spawnable_by(&worker_source, present, value.get("blueprint").is_some());
                self.worker_docs.insert(name.clone(), doc);
            }
        }
        if let Some(proposer) = value
            .pointer("/x-learning/proposer")
            .and_then(Value::as_str)
            && !present.contains(proposer)
        {
            self.at(
                Rule::MissingWorker,
                source,
                "/x-learning/proposer",
                format!("worker `{proposer}` has no workers/{proposer}/worker.md"),
            );
        }

        for name in entries(&self.root.join("automations")) {
            let file = format!("automations/{name}/automation.md");
            if !self.root.join(&file).is_file() {
                continue;
            }
            not_run.automations.push(name);
            let Some((doc, _)) = self.markdown(&file) else {
                continue;
            };
            let automation = Source { file, doc: &doc };
            let before = self.errors();
            for e in schema::validate_automation(&doc.value) {
                self.at(Rule::AutomationSchema, &automation, &e.pointer, e.message);
            }
            if self.errors() == before {
                self.schedules(&automation);
                self.required_repos(&automation);
            }
            entered.extend(self.targets(&automation, stages.as_ref(), present));
            self.runner_ref(&automation, "/runner", &runners);
        }
        not_run.scorers = self.scorers(stages.as_ref(), present, &runners);

        let suites = self.suites(stages.as_ref(), present, &mut entered);
        // A slug, the folder's name, as the profile schema describes `accept.suite`.
        if let Some(suite) = value
            .pointer("/x-learning/accept/suite")
            .and_then(Value::as_str)
            && !(entries(&self.root.join("benchmarks"))
                .iter()
                .any(|s| s == suite)
                && self
                    .root
                    .join(format!("benchmarks/{suite}/suite.yaml"))
                    .is_file())
        {
            self.at(
                Rule::MissingBenchmarkSuite,
                source,
                "/x-learning/accept/suite",
                format!(
                    "no benchmarks/{suite}/suite.yaml: `accept.suite` names a suite by its folder"
                ),
            );
        }

        let mut skills: Vec<String> = entries(&self.root.join("skills"))
            .into_iter()
            .map(|s| format!("skills/{s}/SKILL.md"))
            .collect();
        for worker in entries(&self.root.join("workers")) {
            skills.extend(
                entries(&self.root.join(format!("workers/{worker}/skills")))
                    .into_iter()
                    .map(|s| format!("workers/{worker}/skills/{s}/SKILL.md")),
            );
        }
        for file in skills {
            if !self.root.join(&file).is_file() {
                continue;
            }
            let Some((doc, _)) = self.markdown(&file) else {
                continue;
            };
            let skill = Source { file, doc: &doc };
            for e in schema::validate_skill(&doc.value) {
                self.at(Rule::SkillSchema, &skill, &e.pointer, e.message);
            }
        }
        for worker in workers.values() {
            self.required_skills(worker, value.get("x-skill-sources"));
        }
        (entered, suites, not_run)
    }

    /// Profile §6: a worker requires only skills it has.
    fn required_skills(&mut self, worker: &Worker, sources: Option<&Value>) {
        let own = format!("worker:{}", worker.name);
        let downloaded: BTreeSet<String> = sources
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|s| {
                s["into"]
                    .as_str()
                    .is_some_and(|into| into == "shared" || into == own)
            })
            .flat_map(|s| strings(s.get("include")))
            .filter_map(|path| path.rsplit('/').next().map(str::to_string))
            .collect();
        for (i, skill) in worker.required_skills.iter().enumerate() {
            let here = |dir: String| self.root.join(dir).join(skill).join("SKILL.md").is_file();
            if downloaded.contains(skill)
                || here("skills".into())
                || here(format!("workers/{}/skills", worker.name))
            {
                continue;
            }
            // Taken out while in use: `at` needs all of `self`.
            let Some(doc) = self.worker_docs.remove(&worker.name) else {
                continue;
            };
            let source = Source {
                file: format!("workers/{}/worker.md", worker.name),
                doc: &doc,
            };
            self.at(
                Rule::UnknownSkill,
                &source,
                &format!("/x-required-skills/{i}"),
                format!("skill `{skill}` is neither shared nor one of this worker's own"),
            );
            self.worker_docs.insert(worker.name.clone(), doc);
        }
    }

    /// OFS §5.2: the names must be workers, and a blueprint decides who spawns whom instead.
    fn spawnable_by(&mut self, source: &Source<'_>, present: &BTreeSet<String>, blueprint: bool) {
        let Some(list) = source.doc.value.get("spawnableBy") else {
            return;
        };
        for (i, name) in strings(Some(list)).iter().enumerate() {
            if !present.contains(name) {
                self.at(
                    Rule::MissingWorker,
                    source,
                    &format!("/spawnableBy/{i}"),
                    format!("worker `{name}` has no workers/{name}/worker.md"),
                );
            }
        }
        if blueprint {
            self.at(
                Rule::SpawnableByWithBlueprint,
                source,
                "/spawnableBy",
                "`spawnableBy` is not allowed in a factory with a blueprint: the blueprint decides which worker starts which".into(),
            );
        }
    }

    /// OFS §5.4: one inline schedule of an automation may go without a name, so each is told
    /// apart.
    fn schedules(&mut self, source: &Source<'_>) {
        let mut unnamed = 0;
        for (i, trigger) in source
            .doc
            .value
            .get("triggers")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
        {
            let Some(schedule) = trigger.get("schedule") else {
                continue;
            };
            if schedule
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|n| !n.trim().is_empty())
            {
                continue;
            }
            unnamed += 1;
            if unnamed > 1 {
                self.at(
                    Rule::UnnamedSchedules,
                    source,
                    &format!("/triggers/{i}/schedule"),
                    "a second schedule without `name`; at most one schedule of an automation may omit it".into(),
                );
            }
        }
    }

    /// Every `webhooks/<name>.yaml` (OFS §5.6). Returns their names.
    fn webhooks(&mut self) -> Vec<String> {
        let names: Vec<String> = entries(&self.root.join("webhooks"))
            .into_iter()
            .filter_map(|f| f.strip_suffix(".yaml").map(str::to_string))
            .collect();
        for name in &names {
            let file = format!("webhooks/{name}.yaml");
            let Some(doc) = self.yaml_file(&file) else {
                continue;
            };
            let webhook = Source { file, doc: &doc };
            for e in schema::validate_webhook(&doc.value) {
                self.at(Rule::WebhookSchema, &webhook, &e.pointer, e.message);
            }
            if let Some(header) = doc.value.get("deliveryIdHeader").and_then(Value::as_str) {
                let problem = if !is_header_name(header) {
                    Some(format!("`{header}` is not an HTTP header name"))
                } else if CREDENTIAL_HEADERS.contains(&header.to_ascii_lowercase().as_str()) {
                    Some(format!(
                        "`{header}` carries credentials; a delivery id must come from another header"
                    ))
                } else {
                    None
                };
                if let Some(message) = problem {
                    self.at(
                        Rule::WebhookDeliveryHeader,
                        &webhook,
                        "/deliveryIdHeader",
                        message,
                    );
                }
            }
        }
        names
    }

    /// Every `scorers/<slug>/scorer.md` (OFS §5.7). Returns their slugs.
    fn scorers(
        &mut self,
        stages: Option<&BTreeSet<String>>,
        workers: &BTreeSet<String>,
        runners: &BTreeSet<String>,
    ) -> Vec<String> {
        let mut slugs = Vec::new();
        let mut names: BTreeMap<String, String> = BTreeMap::new();
        for slug in entries(&self.root.join("scorers")) {
            let file = format!("scorers/{slug}/scorer.md");
            if !self.root.join(&file).is_file() {
                continue;
            }
            slugs.push(slug.clone());
            let Some((doc, body)) = self.markdown(&file) else {
                continue;
            };
            let scorer = Source { file, doc: &doc };
            let before = self.errors();
            for e in schema::validate_scorer(&doc.value) {
                self.at(Rule::ScorerSchema, &scorer, &e.pointer, e.message);
            }
            let valid = self.errors() == before;
            if body.trim().is_empty() {
                self.report(
                    Rule::EmptyScorerRubric,
                    &scorer.file,
                    None,
                    "",
                    "the scorer has no rubric: the text after its frontmatter is empty".into(),
                );
            }
            let value = &doc.value;
            if let Some(name) = value.get("name").and_then(Value::as_str) {
                if let Some(first) = names.get(name) {
                    let message = format!(
                        "scorer name `{name}` is also the name of scorers/{first}/scorer.md"
                    );
                    self.at(Rule::ScorerNamedTwice, &scorer, "/name", message);
                } else {
                    names.insert(name.to_string(), slug.clone());
                }
            }
            if valid {
                self.labels(&scorer);
            }
            for (i, worker) in strings(value.get("workers")).iter().enumerate() {
                if !workers.contains(worker) {
                    self.at(
                        Rule::MissingWorker,
                        &scorer,
                        &format!("/workers/{i}"),
                        format!("worker `{worker}` has no workers/{worker}/worker.md"),
                    );
                }
            }
            if let Some(stages) = stages {
                for (i, stage) in strings(value.get("stages")).iter().enumerate() {
                    if !stages.contains(stage) {
                        self.at(
                            Rule::UnknownStage,
                            &scorer,
                            &format!("/stages/{i}"),
                            format!("the blueprint has no stage `{stage}`"),
                        );
                    }
                }
            }
            self.runner_ref(&scorer, "/runner", runners);
        }
        slugs
    }

    /// OFS §5.7: label values are unique, and `passingScore` splits them into a pass and a fail.
    fn labels(&mut self, source: &Source<'_>) {
        let value = &source.doc.value;
        let passing = value["passingScore"].as_f64().unwrap_or_default();
        let labels = value["labels"].as_array().cloned().unwrap_or_default();
        let mut seen = BTreeSet::new();
        for (i, label) in labels.iter().enumerate() {
            let text = str_at(label, "/value");
            if !seen.insert(text.clone()) {
                self.at(
                    Rule::ScorerLabels,
                    source,
                    &format!("/labels/{i}/value"),
                    format!("label `{text}` is already a value of an earlier label"),
                );
            }
        }
        let score = |l: &Value| l["score"].as_f64().unwrap_or_default();
        let passes = labels.iter().any(|l| score(l) >= passing);
        let fails = labels.iter().any(|l| score(l) < passing);
        if !(passes && fails) {
            self.at(
                Rule::ScorerLabels,
                source,
                "/labels",
                format!(
                    "no label scores {} passingScore {passing}; a scorer needs a label that passes and one that fails",
                    if passes { "below" } else { "at or above" }
                ),
            );
        }
    }

    /// Every `benchmarks/<slug>/`: the suite and each task file. Returns the suites that name
    /// a target, and whether a `suite.yaml` could not be read.
    fn suites(
        &mut self,
        stages: Option<&BTreeSet<String>>,
        present: &BTreeSet<String>,
        entered: &mut BTreeSet<String>,
    ) -> Vec<Suite> {
        let mut suites = Vec::new();
        let mut names: BTreeMap<String, String> = BTreeMap::new();
        for slug in entries(&self.root.join("benchmarks")) {
            let file = format!("benchmarks/{slug}/suite.yaml");
            let present_file = self.root.join(&file).is_file();
            let doc = if present_file {
                self.yaml_file(&file)
            } else {
                None
            };
            let mut tasks = BTreeMap::new();
            for name in entries(&self.root.join(format!("benchmarks/{slug}/tasks"))) {
                let Some(task) = name.strip_suffix(".yaml") else {
                    continue;
                };
                if let Some(task) = self.task(&slug, task) {
                    tasks.insert(task.slug.clone(), task);
                }
            }
            if present_file && doc.is_none() {
                continue;
            }
            let listed: Vec<String> = doc
                .as_ref()
                .map(|d| strings(d.value.get("tasks")))
                .unwrap_or_default();
            for task in tasks.keys().filter(|t| !listed.contains(t)) {
                self.report(
                    Rule::UnlistedBenchmarkTask,
                    &format!("benchmarks/{slug}/tasks/{task}.yaml"),
                    Some(1),
                    "",
                    format!("task `{task}` is not in the `tasks` list of {file}"),
                );
            }
            let Some(doc) = doc else { continue };
            let suite = Source { file, doc: &doc };
            for e in schema::validate_suite(&doc.value) {
                self.at(Rule::BenchmarkSuiteSchema, &suite, &e.pointer, e.message);
            }
            entered.extend(self.targets(&suite, stages, present));
            if let Some(name) = doc.value.get("name").and_then(Value::as_str) {
                if let Some(first) = names.get(name) {
                    let message = format!(
                        "suite name `{name}` is also the name of benchmarks/{first}/suite.yaml"
                    );
                    self.at(Rule::SuiteNamedTwice, &suite, "/name", message);
                } else {
                    names.insert(name.to_string(), slug.clone());
                }
            }
            self.configurations(&suite, present);
            for (i, task) in doc
                .value
                .get("tasks")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .enumerate()
            {
                let Some(task) = task.as_str() else { continue };
                if !self
                    .root
                    .join(format!("benchmarks/{slug}/tasks/{task}.yaml"))
                    .is_file()
                {
                    self.at(
                        Rule::MissingBenchmarkTask,
                        &suite,
                        &format!("/tasks/{i}"),
                        format!("task `{task}` has no benchmarks/{slug}/tasks/{task}.yaml"),
                    );
                }
            }
            let value = &doc.value;
            let target = [
                ("stage", SuiteTarget::Stage as fn(String) -> SuiteTarget),
                ("worker", SuiteTarget::Worker),
                ("scopeMode", SuiteTarget::ScopeMode),
            ]
            .into_iter()
            .find_map(|(key, make)| {
                value
                    .get(key)
                    .and_then(Value::as_str)
                    .map(|v| make(v.into()))
            });
            // The suite schema has already reported a suite with no target.
            if let Some(target) = target {
                suites.push(Suite {
                    slug: slug.clone(),
                    name: str_at(value, "/name"),
                    target,
                    tasks: listed.iter().filter_map(|t| tasks.remove(t)).collect(),
                    raw: value.clone(),
                });
            }
        }
        suites
    }

    /// OFS §5.8: configuration names are unique in the suite and name existing workers.
    fn configurations(&mut self, source: &Source<'_>, workers: &BTreeSet<String>) {
        let configurations = source
            .doc
            .value
            .get("configurations")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut seen = BTreeSet::new();
        for (i, configuration) in configurations.iter().enumerate() {
            if let Some(name) = configuration.get("name").and_then(Value::as_str)
                && !seen.insert(name.to_string())
            {
                self.at(
                    Rule::ConfigurationNamedTwice,
                    source,
                    &format!("/configurations/{i}/name"),
                    format!("configuration `{name}` is already defined in this suite"),
                );
            }
            for (j, worker) in configuration
                .get("workers")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .enumerate()
            {
                let Some(worker) = worker.get("worker").and_then(Value::as_str) else {
                    continue;
                };
                if !workers.contains(worker) {
                    self.at(
                        Rule::MissingWorker,
                        source,
                        &format!("/configurations/{i}/workers/{j}/worker"),
                        format!("worker `{worker}` has no workers/{worker}/worker.md"),
                    );
                }
            }
        }
    }

    /// One task file: its schema, its starting refs and its hidden tests.
    fn task(&mut self, suite: &str, slug: &str) -> Option<Task> {
        let file = format!("benchmarks/{suite}/tasks/{slug}.yaml");
        let doc = self.yaml_file(&file)?;
        let source = Source { file, doc: &doc };
        for e in schema::validate_task(&doc.value) {
            self.at(Rule::BenchmarkTaskSchema, &source, &e.pointer, e.message);
        }
        let value = &doc.value;
        let ofs: Vec<RepoRef> = value
            .get("startingRepoRefs")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|r| match r {
                Value::String(short) => short_ref(short),
                object => Some(RepoRef {
                    forge: str_at(object, "/codeForge"),
                    owner: str_at(object, "/owner"),
                    repo: str_at(object, "/repo"),
                    commit: str_at(object, "/ref"),
                }),
            })
            .collect();
        let mut starting_refs = ofs.clone();
        for (i, short) in strings(value.get("x-starting-repo-refs"))
            .iter()
            .enumerate()
        {
            let Some(r) = short_ref(short) else { continue };
            if ofs
                .iter()
                .any(|o| (&o.forge, &o.owner, &o.repo) == (&r.forge, &r.owner, &r.repo))
            {
                self.at(
                    Rule::StartingRepoInBothLists,
                    &source,
                    &format!("/x-starting-repo-refs/{i}"),
                    format!(
                        "repository {}:{}/{} is also in startingRepoRefs; a task names it in one of the two lists",
                        r.forge, r.owner, r.repo
                    ),
                );
            }
            starting_refs.push(r);
        }
        let hidden_tests = value.get("x-hidden-tests").map(|h| HiddenTests {
            from: str_at(h, "/from"),
            to: str_at(h, "/to"),
        });
        if let Some(HiddenTests { to, .. }) = &hidden_tests
            && !to.is_empty()
            && !inside(to)
        {
            self.at(
                Rule::HiddenTestsOutsideWorkspace,
                &source,
                "/x-hidden-tests/to",
                format!("x-hidden-tests.to `{to}` must be relative to the workspace and have no `..` segment"),
            );
        }
        if let Some(HiddenTests { from, .. }) = &hidden_tests
            && !from.is_empty()
        {
            let pointer = "/x-hidden-tests/from";
            if !inside(from) {
                self.at(
                    Rule::PathOutsideFactory,
                    &source,
                    pointer,
                    format!(
                        "x-hidden-tests.from `{from}` must be relative and have no `..` segment"
                    ),
                );
            } else if !self.root.join(from).is_dir() {
                self.at(
                    Rule::MissingHiddenTests,
                    &source,
                    pointer,
                    format!("x-hidden-tests.from `{from}` is not a folder of the factory"),
                );
            }
        }
        Some(Task {
            slug: slug.to_string(),
            title: str_at(value, "/title"),
            prompt: str_at(value, "/prompt"),
            starting_refs,
            hidden_tests,
            checks: value
                .pointer("/x-check/checks")
                .and_then(Value::as_array)
                .map(|checks| checks.iter().map(check).collect()),
            raw: value.clone(),
        })
    }

    fn runner_ref(&mut self, source: &Source<'_>, pointer: &str, runners: &BTreeSet<String>) {
        if let Some(runner) = source.doc.value.pointer(pointer).and_then(Value::as_str)
            && !runners.contains(runner)
        {
            self.at(
                Rule::MissingRunner,
                source,
                pointer,
                format!("runner `{runner}` has no runners/{runner}.yaml"),
            );
        }
    }

    /// The `stage` or `worker` an automation or a benchmark suite targets (OFS §5.4, §5.8).
    /// Returns the stage it names.
    fn targets(
        &mut self,
        source: &Source<'_>,
        stages: Option<&BTreeSet<String>>,
        workers: &BTreeSet<String>,
    ) -> Option<String> {
        let value = &source.doc.value;
        if let Some(stage) = value.get("stage").and_then(Value::as_str)
            && let Some(stages) = stages
            && !stages.contains(stage)
        {
            self.at(
                Rule::UnknownStage,
                source,
                "/stage",
                format!("the blueprint has no stage `{stage}`"),
            );
        }
        // A shared worker reference cannot be resolved offline; the runtime runs no automation
        // or suite, so it is not refused here either.
        if let Some(worker) = value.get("worker").and_then(Value::as_str)
            && !worker.contains(['/', '@'])
            && !workers.contains(worker)
        {
            self.at(
                Rule::MissingWorker,
                source,
                "/worker",
                format!("worker `{worker}` has no workers/{worker}/worker.md"),
            );
        }
        value
            .get("stage")
            .and_then(Value::as_str)
            .map(str::to_string)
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

/// The checks edges have as their `x-when`.
fn edge_checks<'e>(pointer: &str, edges: &'e Edges) -> Vec<(String, &'e Check)> {
    let Edges::When(list) = edges else {
        return Vec::new();
    };
    list.iter()
        .enumerate()
        .filter_map(|(i, edge)| match &edge.x_when {
            Some(When::Check(check)) => Some((format!("{pointer}/{i}/x-when"), check)),
            _ => None,
        })
        .collect()
}

/// The smallest ORF view that holds these definitions, for the ORF module to judge.
fn definitions_view(tags: &[Value]) -> Value {
    serde_json::json!({
        "format": "open-review-format",
        "version": "0.1",
        "diff": { "base": "base", "head": "head" },
        "definitions": { "tags": tags },
        "comments": [],
    })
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

/// An HTTP field name: one or more token characters (RFC 9110 §5.1).
fn is_header_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c))
}

/// `<host>:<owner>/<repo>@<commit>`, the short form both starting-ref lists use; the owner may
/// be a nested namespace. `None` for a string the task schema has already refused.
fn short_ref(short: &str) -> Option<RepoRef> {
    let (place, commit) = short.rsplit_once('@')?;
    let (forge, path) = place.split_once(':')?;
    let (owner, repo) = path.rsplit_once('/')?;
    Some(RepoRef {
        forge: forge.to_string(),
        owner: owner.to_string(),
        repo: repo.to_string(),
        commit: commit.to_string(),
    })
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
    if let Some(ticket) = value.get("ticket") {
        return When::Ticket(ticket.as_bool().unwrap_or_default());
    }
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
    // The schema allows one value, `sized`.
    if value.get("tickets").is_some() {
        return Check::TicketsSized;
    }
    if let Some(id) = value.pointer("/orf/everyHunk") {
        return Check::EveryHunk {
            id: id.as_str().unwrap_or_default().to_string(),
        };
    }
    if let Some(id) = value.pointer("/orf/hasTag") {
        return Check::HasTag {
            id: id.as_str().unwrap_or_default().to_string(),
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

/// Names in `dir`, sorted; none when it does not exist.
fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(str::to_string))
        .collect();
    names.sort();
    names
}

fn target_name(target: &Target) -> &str {
    match target {
        Target::End => "end",
        Target::Stage(name) => name,
    }
}

/// The stages a path over edges and `onFail` reaches from `start` and from `entries`, and whether
/// it reaches `end`.
fn reachable<'a>(bp: &'a Blueprint, entries: &'a BTreeSet<String>) -> (BTreeSet<&'a str>, bool) {
    let mut stages = BTreeSet::new();
    let mut end = false;
    let mut queue: VecDeque<&str> = entries.iter().map(String::as_str).collect();
    fn follow<'a>(edges: &'a Edges, queue: &mut VecDeque<&'a str>) -> bool {
        let mut end = false;
        for target in edges.targets() {
            match target {
                Target::End => end = true,
                Target::Stage(name) => queue.push_back(name),
            }
        }
        end
    }
    follow(&bp.start, &mut queue);
    while let Some(name) = queue.pop_front() {
        let Some(stage) = bp.stage(name) else {
            continue;
        };
        if !stages.insert(stage.name.as_str()) {
            continue;
        }
        end |= follow(&stage.to, &mut queue);
        if let Some(check) = &stage.check {
            queue.push_back(&check.on_fail);
        }
        if let Some(analyse) = &stage.analyse {
            queue.push_back(&analyse.on_fail);
        }
    }
    (stages, end)
}

/// Per stage that can reach `end` over edges (not `onFail`): the stages with `x-check`,
/// `x-review` or a gate on its shortest path there, itself included (PROFILE §4). When several
/// paths are shortest, the one with the least checking counts.
fn checking_to_end(bp: &Blueprint) -> BTreeMap<&str, usize> {
    let checked = |s: &Stage| usize::from(s.check.is_some() || s.review || !s.gates.is_empty());
    // Walking back from `end` one edge at a time finds every stage at its shortest distance, and
    // a stage found at that distance only ever follows stages already counted.
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    let mut frontier: Vec<Target> = vec![Target::End];
    while !frontier.is_empty() {
        let mut next: BTreeMap<&str, usize> = BTreeMap::new();
        for stage in &bp.stages {
            if counts.contains_key(stage.name.as_str()) {
                continue;
            }
            let best = stage
                .to
                .targets()
                .into_iter()
                .filter(|t| frontier.contains(t))
                .map(|t| match t {
                    Target::End => 0,
                    Target::Stage(name) => counts[name.as_str()],
                })
                .min();
            if let Some(best) = best {
                next.insert(stage.name.as_str(), best + checked(stage));
            }
        }
        frontier = next
            .keys()
            .map(|n| Target::Stage((*n).to_string()))
            .collect();
        counts.extend(next);
    }
    counts
}

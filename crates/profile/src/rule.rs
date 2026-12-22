//! Rules, severities and diagnostics: the single vocabulary the loader reports in.

use std::fmt;

/// How serious a [`Rule`] violation is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// The tree cannot be run.
    Error,
    /// The tree can be run, but something looks wrong.
    Warning,
}

impl Severity {
    /// Lower-case label used in rendered diagnostics.
    pub fn label(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
        }
    }
}

// One table defines the enum, `ALL`, `code` and `severity`, so a variant cannot go missing.
macro_rules! rules {
    ($($(#[doc = $doc:literal])+ $variant:ident => $code:literal, $severity:ident;)+) => {
        /// Every rule the loader can report.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Rule {
            $(
                $(#[doc = $doc])+
                $variant,
            )+
        }

        impl Rule {
            /// All rules, in declaration order.
            pub const ALL: &'static [Rule] = &[$(Rule::$variant),+];

            /// Stable kebab-case code used in rendered diagnostics.
            pub fn code(self) -> &'static str {
                match self { $(Rule::$variant => $code),+ }
            }

            /// Whether violating this rule is an error or a warning.
            pub fn severity(self) -> Severity {
                match self { $(Rule::$variant => Severity::$severity),+ }
            }
        }
    };
}

rules! {
    /// `missing-factory-yaml`: the directory has no `factory.yaml`.
    MissingFactoryYaml => "missing-factory-yaml", Error;
    /// `invalid-yaml`: a YAML file of the tree or a frontmatter block is not valid YAML
    /// (duplicate keys included).
    InvalidYaml => "invalid-yaml", Error;
    /// `unsupported-yaml`: valid YAML a factory does not need: anchors, aliases, tags,
    /// several documents, non-string keys, `.inf`/`.nan`.
    UnsupportedYaml => "unsupported-yaml", Error;
    /// `invalid-frontmatter`: a `worker.md`, `automation.md`, `scorer.md` or `SKILL.md` without
    /// its `---` fences, or not UTF-8.
    InvalidFrontmatter => "invalid-frontmatter", Error;
    /// `unsupported-schema-version`: `schemaVersion` is missing or not `0.2.0`.
    UnsupportedSchemaVersion => "unsupported-schema-version", Error;
    /// `unsupported-profile`: `x-profile` is missing or not `open-factory-profile@0.1`.
    UnsupportedProfile => "unsupported-profile", Error;
    /// `factory-schema`: `factory.yaml` fails the profile's factory schema.
    FactorySchema => "factory-schema", Error;
    /// `worker-schema`: a worker's frontmatter fails the profile's worker schema.
    WorkerSchema => "worker-schema", Error;
    /// `unsupported-feature`: valid OFS this runtime cannot honour, rejected rather than ignored:
    /// a nested or imported scope, `extends`, a hook format or harness other than `claude-code`,
    /// `reasoningLevel`, a hook directory outside the factory's tree.
    UnsupportedFeature => "unsupported-feature", Error;
    /// `missing-worker`: a stage, the blueprint, an automation, a benchmark suite or one of its
    /// configurations, a scorer, a `spawnableBy` list, `x-learning.proposer`, `x-addons.guides`
    /// or `x-documents` names a worker without `workers/<name>/worker.md`.
    MissingWorker => "missing-worker", Error;
    /// `missing-prompt-file`: a stage's prompt file does not exist or cannot be read.
    MissingPromptFile => "missing-prompt-file", Error;
    /// `path-outside-factory`: a prompt file or hook path is absolute or has a `..` segment.
    PathOutsideFactory => "path-outside-factory", Error;
    /// `missing-hook-dir`: a hook source names a directory that does not exist.
    MissingHookDir => "missing-hook-dir", Error;
    /// `invalid-hook-settings`: a hook directory has no `settings.json` holding a JSON object.
    InvalidHookSettings => "invalid-hook-settings", Error;
    /// `unknown-edge-target`: an edge names neither a sibling stage nor, outside `start`, `end`.
    UnknownEdgeTarget => "unknown-edge-target", Error;
    /// `unknown-on-fail-stage`: `x-check.onFail` names no sibling stage.
    UnknownOnFailStage => "unknown-on-fail-stage", Error;
    /// `unknown-join-stage`: `x-join` names no sibling stage, or the stage itself.
    UnknownJoinStage => "unknown-join-stage", Error;
    /// `join-not-reached`: a stage listed in `x-join` has an edge that does not go to the join.
    JoinNotReached => "join-not-reached", Error;
    /// `unknown-gate`: an edge follows an answer of a gate its own stage does not have.
    UnknownGate => "unknown-gate", Error;
    /// `unknown-gate-answer`: an edge follows an answer that is not in the gate's `x-answers`.
    UnknownGateAnswer => "unknown-gate-answer", Error;
    /// `gate-answer-without-edge`: no outgoing edge follows this answer, and `to` is a list.
    GateAnswerWithoutEdge => "gate-answer-without-edge", Error;
    /// `edge-without-gate-answer`: in a stage with a gate, a conditional edge follows no answer.
    EdgeWithoutGateAnswer => "edge-without-gate-answer", Error;
    /// `foreman`: `blueprint.worker` does not name the one worker with `workerRole: foreman`
    /// (OFS §5.2, §5.3), or a second worker has that role.
    Foreman => "foreman", Error;
    /// `parallel-single-edge`: a stage with `x-parallel: true` has fewer than two edges.
    ParallelSingleEdge => "parallel-single-edge", Error;
    /// `end-unreachable`: no path over edges and `onFail` leads from `start` to `end`.
    EndUnreachable => "end-unreachable", Error;
    /// `unreachable-stage`: no path over edges and `onFail` leads to this stage from `start` or
    /// from a stage an automation or a benchmark suite enters.
    UnreachableStage => "unreachable-stage", Error;
    /// `less-checking-without-x-when`: an edge leads to less checking than a sibling edge, counted
    /// as Open Factory Profile §4 says, and has no `x-when`.
    LessCheckingWithoutXWhen => "less-checking-without-x-when", Error;
    /// `missing-runner`: a runner is named without `runners/<name>.yaml`.
    MissingRunner => "missing-runner", Error;
    /// `missing-benchmark-suite`: `x-learning.accept.suite` names no `benchmarks/<slug>/suite.yaml`.
    MissingBenchmarkSuite => "missing-benchmark-suite", Error;
    /// `missing-benchmark-task`: a suite lists a task without `tasks/<task>.yaml` next to it.
    MissingBenchmarkTask => "missing-benchmark-task", Error;
    /// `benchmark-task-schema`: a benchmark task fails the profile's benchmark-task schema.
    BenchmarkTaskSchema => "benchmark-task-schema", Error;
    /// `benchmark-suite-schema`: a `suite.yaml` fails the OFS benchmark-suite schema.
    BenchmarkSuiteSchema => "benchmark-suite-schema", Error;
    /// `unlisted-benchmark-task`: a file in a suite's `tasks/` that the suite's `tasks` list
    /// does not name, so no eval would ever run it.
    UnlistedBenchmarkTask => "unlisted-benchmark-task", Error;
    /// `starting-repo-in-both-lists`: a task names one repository in `startingRepoRefs` and in
    /// `x-starting-repo-refs` (profile §11).
    StartingRepoInBothLists => "starting-repo-in-both-lists", Error;
    /// `missing-hidden-tests`: a task's `x-hidden-tests.from` is not a folder of the factory.
    MissingHiddenTests => "missing-hidden-tests", Error;
    /// `skill-schema`: a `SKILL.md` frontmatter fails the profile's skill schema.
    SkillSchema => "skill-schema", Error;
    /// `unknown-stage`: an automation, a benchmark suite or a scorer names a stage the blueprint
    /// lacks.
    UnknownStage => "unknown-stage", Error;
    /// `tag-defined-twice`: two `x-tags` entries have the same `id`; ORF has one definition per id.
    TagDefinedTwice => "tag-defined-twice", Error;
    /// `tag-bands`: an `x-tags` entry's bands are not as ORF defines them: each `min` below its
    /// `max`, sorted, not overlapping.
    TagBands => "tag-bands", Error;
    /// `automation-schema`: an `automation.md` frontmatter fails OFS's automation schema (§5.4).
    AutomationSchema => "automation-schema", Error;
    /// `runner-schema`: a `runners/<name>.yaml` fails OFS's runner schema (§5.5).
    RunnerSchema => "runner-schema", Error;
    /// `webhook-schema`: a `webhooks/<name>.yaml` fails OFS's webhook schema (§5.6).
    WebhookSchema => "webhook-schema", Error;
    /// `scorer-schema`: a `scorer.md` frontmatter fails OFS's scorer schema (§5.7).
    ScorerSchema => "scorer-schema", Error;
    /// `unnamed-schedules`: more than one inline schedule of an automation omits `name` (OFS §5.4).
    UnnamedSchedules => "unnamed-schedules", Error;
    /// `webhook-delivery-header`: `deliveryIdHeader` is not an HTTP header name, or names a
    /// header that carries credentials (OFS §5.6).
    WebhookDeliveryHeader => "webhook-delivery-header", Error;
    /// `empty-scorer-rubric`: a `scorer.md` has no text after its frontmatter (OFS §5.7).
    EmptyScorerRubric => "empty-scorer-rubric", Error;
    /// `scorer-named-twice`: two scorers have the same `name` (OFS §5.7).
    ScorerNamedTwice => "scorer-named-twice", Error;
    /// `scorer-labels`: a scorer's label values repeat, or no label passes or none fails at
    /// `passingScore` (OFS §5.7).
    ScorerLabels => "scorer-labels", Error;
    /// `unknown-repository`: a `requiredRepos` entry or a hook source's `repository` matches no
    /// entry of `repositories`, or more than one without `codeForge` (OFS §4, §5.1).
    UnknownRepository => "unknown-repository", Error;
    /// `missing-code-forge`: `codeForges` lists more than one forge and a repository declares
    /// none (OFS §5.1).
    MissingCodeForge => "missing-code-forge", Error;
    /// `spawnable-by-with-blueprint`: a worker declares `spawnableBy` in a factory with a
    /// blueprint (OFS §5.2).
    SpawnableByWithBlueprint => "spawnable-by-with-blueprint", Error;
    /// `suite-named-twice`: two suites have the same `name` (OFS §5.8).
    SuiteNamedTwice => "suite-named-twice", Error;
    /// `configuration-named-twice`: two `configurations` of one suite have the same `name`
    /// (OFS §5.8).
    ConfigurationNamedTwice => "configuration-named-twice", Error;
    /// `hidden-tests-outside-workspace`: a task's `x-hidden-tests.to` is absolute or has a `..`
    /// segment.
    HiddenTestsOutsideWorkspace => "hidden-tests-outside-workspace", Error;
    /// `requirement-named-twice`: two requirements of one stack's gate in `x-stacks` have the
    /// same `name`, so a report could not tell them apart (profile §12).
    RequirementNamedTwice => "requirement-named-twice", Error;
    /// `analyser-named-twice`: two entries of `x-analysers` have the same `id`, so their
    /// results would be written as one actor (profile §13).
    AnalyserNamedTwice => "analyser-named-twice", Error;
    /// `unknown-analyser`: a stage's `x-analyse.analysers` names an id that `x-analysers` does
    /// not declare (profile §13).
    UnknownAnalyser => "unknown-analyser", Error;
    /// `unknown-skill`: a worker's `x-required-skills` names a skill that is neither shared nor
    /// its own (profile §6).
    UnknownSkill => "unknown-skill", Error;
    /// `analyser-tag-undefined`: an entry of an analyser's `tags` is neither a core ORF tag nor
    /// defined in `x-tags`, or an `ns/*` entry covers no id `x-tags` defines (profile §13).
    AnalyserTagUndefined => "analyser-tag-undefined", Error;
    /// `reserved-tag`: `x-tags` defines a tag under `catcher/`, or an analyser declares one:
    /// only the worker of a stage with `x-classify` writes them (profile §14).
    ReservedTag => "reserved-tag", Error;
    /// `classify-with-judgement`: a stage with `x-classify` also has `x-review` or a gate
    /// (profile §14).
    ClassifyWithJudgement => "classify-with-judgement", Error;
    /// `missing-x-tickets`: the blueprint has the check `{ tickets: sized }` and `factory.yaml`
    /// no `x-tickets` to say which files and how many examples (profile §16).
    MissingXTickets => "missing-x-tickets", Error;
}

/// One finding: which rule, where, and a one-sentence explanation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    /// The violated rule.
    pub rule: Rule,
    /// File the finding is about, relative to the factory directory, with `/` separators.
    pub file: String,
    /// 1-based line in `file`, when known.
    pub line: Option<usize>,
    /// JSON pointer into the file's YAML or JSON document, or empty.
    pub path: String,
    /// One sentence naming what is wrong.
    pub message: String,
}

impl Diagnostic {
    /// Severity of the rule this diagnostic reports.
    pub fn severity(&self) -> Severity {
        self.rule.severity()
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}[{}] {}",
            self.severity().label(),
            self.rule.code(),
            self.file
        )?;
        if let Some(line) = self.line {
            write!(f, ":{line}")?;
        }
        if !self.path.is_empty() {
            write!(f, " {}", self.path)?;
        }
        write!(f, ": {}", self.message)
    }
}

/// Orders diagnostics by file, then line (unknown lines first), then rule order.
pub(crate) fn sort(diagnostics: &mut [Diagnostic]) {
    let position = |rule: Rule| Rule::ALL.iter().position(|r| *r == rule);
    diagnostics.sort_by(|a, b| {
        (&a.file, a.line, position(a.rule), &a.path, &a.message).cmp(&(
            &b.file,
            b.line,
            position(b.rule),
            &b.path,
            &b.message,
        ))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn codes_are_unique_and_kebab_case() {
        let mut seen = HashSet::new();
        for rule in Rule::ALL {
            let code = rule.code();
            assert!(seen.insert(code), "duplicate code {code}");
            assert!(
                !code.is_empty()
                    && !code.starts_with('-')
                    && !code.ends_with('-')
                    && !code.contains("--")
                    && code.chars().all(|c| c.is_ascii_lowercase() || c == '-'),
                "{code} is not kebab-case"
            );
        }
    }

    #[test]
    fn every_rule_is_an_error() {
        assert!(Rule::ALL.iter().all(|r| r.severity() == Severity::Error));
    }

    fn diagnostic(file: &str, line: Option<usize>, path: &str) -> Diagnostic {
        Diagnostic {
            rule: Rule::MissingWorker,
            file: file.into(),
            line,
            path: path.into(),
            message: "m".into(),
        }
    }

    #[test]
    fn display_shows_file_line_and_path_when_known() {
        assert_eq!(
            diagnostic("factory.yaml", Some(96), "/blueprint/stages/build/worker").to_string(),
            "error[missing-worker] factory.yaml:96 /blueprint/stages/build/worker: m"
        );
        assert_eq!(
            diagnostic("factory.yaml", None, "").to_string(),
            "error[missing-worker] factory.yaml: m"
        );
    }

    #[test]
    fn sorted_by_file_then_line() {
        let mut found = vec![
            diagnostic("workers/qa/worker.md", Some(2), ""),
            diagnostic("factory.yaml", Some(30), ""),
            diagnostic("factory.yaml", Some(4), ""),
            diagnostic("factory.yaml", None, ""),
        ];
        sort(&mut found);
        let order: Vec<(&str, Option<usize>)> =
            found.iter().map(|d| (d.file.as_str(), d.line)).collect();
        assert_eq!(
            order,
            [
                ("factory.yaml", None),
                ("factory.yaml", Some(4)),
                ("factory.yaml", Some(30)),
                ("workers/qa/worker.md", Some(2)),
            ]
        );
    }
}

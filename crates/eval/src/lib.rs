//! The eval of DESIGN §7: runs a factory's benchmark suite on two versions of the factory and
//! says by `x-learning.accept` whether the newer one is worse (profile §8, §11).
//!
//! The eval owns the trials: the versions, the clones, the hidden tests and checks, the kept
//! results and the verdict. Loading, syncing and running go through a [`Runner`], which the
//! command line fills with the same functions `factory validate`, `factory sync` and
//! `factory run` use, so a trial's run is started and driven as any run is.

mod git;
mod ground;
mod report;
mod trial;
mod version;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use profile::{AcceptRule, Check, Factory, SuiteTarget, Task};
use runtime::{Commands, Isolation};

pub use ground::Ground;
pub use report::{
    Found, FoundMeans, FoundPerVersion, Proposed, Report, Stats, TaskRow, Trial, Verdict, Version,
    rule_name, verdict,
};
pub use trial::{CheckOutcome, StartAddons, TrialResult};
pub use version::Ref;

/// What `factory eval` was asked.
#[derive(Debug, Clone)]
pub struct Plan {
    /// The factory directory: the repository's root or a folder of it.
    pub factory: PathBuf,
    pub base: Ref,
    pub head: Ref,
    /// Default: head's `x-learning.accept.suite`.
    pub suite: Option<String>,
    /// Default: head's `x-learning.accept.runs`, else 3.
    pub runs: Option<u64>,
    /// Only these tasks; empty for all of the suite's.
    pub tasks: Vec<String>,
    /// `owner/name` → the local path of the product repository.
    pub repos: Vec<(String, PathBuf)>,
    pub out: PathBuf,
    /// Run every trial again, kept or not.
    pub fresh: bool,
    /// The confinement of every trial and check, as `run start` takes it. Part of what a kept
    /// result is for.
    pub isolation: Isolation,
}

/// What a trial needs from outside the eval: the same loading, sync and run as the command
/// line's.
pub trait Runner {
    /// The factory written out at `dir`, loaded and validated as `factory validate` does; the
    /// errors otherwise.
    fn load(&self, dir: &Path) -> Result<Factory, String>;
    /// `factory sync` of `factory` (written out at `dir`) into `clone`.
    fn sync(&self, dir: &Path, factory: &Factory, clone: &Path) -> Result<(), String>;
    /// A run in `clone`, created as `factory run start` does but entering at `stage` with
    /// `input`, and driven until it is done, has failed or waits for a person, publishing
    /// nothing and answering nothing. The run's directory; an error when it could not be
    /// created or was interrupted.
    fn run(
        &self,
        dir: &Path,
        factory: &Factory,
        clone: &Path,
        stage: &str,
        input: &str,
    ) -> Result<PathBuf, String>;
    /// The eval was asked to stop (Ctrl-C): no further trial starts, and one under way leaves
    /// no result.
    fn stopped(&self) -> bool {
        false
    }
}

/// Why the eval could not run (exit 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stop(pub String);

impl std::fmt::Display for Stop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for Stop {
    fn from(message: String) -> Stop {
        Stop(message)
    }
}

/// Runs the eval: every check that needs no trial first, then each trial not kept, one at a
/// time, then the report, written to `report.json` and `report.md` under `plan.out`. `note`
/// hears what the eval is doing, a line at a time.
pub fn evaluate(
    plan: &Plan,
    runner: &dyn Runner,
    commands: &dyn Commands,
    note: &mut dyn FnMut(&str),
) -> Result<Report, Stop> {
    fs::create_dir_all(&plan.out).map_err(|e| format!("{}: {e}", plan.out.display()))?;
    let out = fs::canonicalize(&plan.out).map_err(|e| format!("{}: {e}", plan.out.display()))?;
    let factory_dir =
        fs::canonicalize(&plan.factory).map_err(|e| format!("{}: {e}", plan.factory.display()))?;

    // 1. Both versions written out, loaded and validated before any trial.
    let mut versions = Vec::new();
    for (label, at) in [("base", &plan.base), ("head", &plan.head)] {
        let dir = out.join("versions").join(label);
        let commit = version::write_out(&factory_dir, at, &dir, &out)
            .map_err(|e| format!("{label} ({}): {e}", at.text()))?;
        let factory = runner.load(&dir).map_err(|errors| {
            format!(
                "the factory at {label} ({}) does not validate:\n{}",
                at.text(),
                errors.trim_end()
            )
        })?;
        let hash = version::tree_hash(&dir)?;
        versions.push(Side {
            label,
            given: at.text().to_string(),
            commit,
            dir,
            factory,
            hash,
        });
    }
    let head = &versions[1];

    // 2. Suite, tasks and hidden tests are read from head, for both versions.
    let accept = head.factory.accept.as_ref();
    let slug = match (&plan.suite, accept) {
        (Some(slug), _) => slug.clone(),
        (None, Some(accept)) => accept.suite.clone(),
        (None, None) => {
            return Err(Stop(
                "give --suite: the factory at head has no x-learning.accept to name one".into(),
            ));
        }
    };
    let runs = plan.runs.or(accept.map(|a| a.runs)).unwrap_or(3);
    if runs == 0 {
        return Err(Stop("--runs takes at least 1".into()));
    }
    let rule = accept.map_or(AcceptRule::NoRegression, |a| a.rule);
    let suite = head.factory.suite(&slug).ok_or_else(|| {
        Stop(format!(
            "the factory at head has no suite `{slug}` (benchmarks/{slug}/suite.yaml)"
        ))
    })?;
    let stage = match &suite.target {
        SuiteTarget::Stage(stage) => stage.clone(),
        SuiteTarget::Worker(worker) => {
            return Err(Stop(format!(
                "suite `{slug}` runs the worker `{worker}` alone; these tools run only suites that enter at a stage"
            )));
        }
        SuiteTarget::ScopeMode(mode) => {
            return Err(Stop(format!(
                "suite `{slug}` runs scope mode `{mode}`; these tools run only suites that enter at a stage"
            )));
        }
    };
    if suite.raw.get("configurations").is_some() {
        return Err(Stop(format!(
            "suite `{slug}` has configurations; these tools do not run them"
        )));
    }
    for side in &versions {
        if side.factory.blueprint.stage(&stage).is_none() {
            return Err(Stop(format!(
                "the factory at {} ({}) has no stage `{stage}` for suite `{slug}` to enter at",
                side.label, side.given
            )));
        }
    }
    let known: BTreeSet<&str> = suite.tasks.iter().map(|t| t.slug.as_str()).collect();
    if let Some(unknown) = plan.tasks.iter().find(|t| !known.contains(t.as_str())) {
        return Err(Stop(format!("suite `{slug}` has no task `{unknown}`")));
    }
    let chosen: Vec<&Task> = suite
        .tasks
        .iter()
        .filter(|t| plan.tasks.is_empty() || plan.tasks.contains(&t.slug))
        .collect();
    if chosen.is_empty() {
        return Err(Stop(format!("suite `{slug}` has no tasks")));
    }
    let mut tasks = Vec::new();
    for task in chosen {
        tasks.push(prepare(task, &slug, head, plan)?);
    }

    let isolation = normal(&plan.isolation);
    let identity = |side: &Side, task: &Prepared<'_>, number: u64| {
        trial::Identity {
            version: &side.hash,
            task_file: &task.file,
            hidden_tests: task.hidden_hash.as_deref(),
            stage: &stage,
            commit: &task.commit,
            number,
        }
        .hash()
    };
    let trials_dir = out.join("trials");
    fs::create_dir_all(&trials_dir).map_err(|e| format!("{}: {e}", trials_dir.display()))?;
    let kept_file = |identity: &str| trials_dir.join(format!("{identity}.json"));

    // 3. The ground: a task with a trial to run first passes its own checks at its starting
    //    commit, so an environment that cannot build is not taken for the factory's result.
    for task in &tasks {
        let all_kept = !plan.fresh
            && (1..=runs).all(|number| {
                versions.iter().all(|side| {
                    read_kept(&kept_file(&identity(side, task, number)), &isolation).is_ok()
                })
            });
        if all_kept {
            continue;
        }
        if runner.stopped() {
            return Err(Stop(format!(
                "stopped before the ground check of task `{}`",
                task.task.slug
            )));
        }
        note(&format!(
            "{}: checking the ground (its checks at its starting commit)",
            task.task.slug
        ));
        let ground = ground::Task {
            slug: &task.task.slug,
            repo: &task.repo,
            commit: &task.commit,
            file: &task.file,
            checks: &task.checks,
        };
        let ran = ground::check(&ground, &isolation, commands, &out, plan.fresh).map_err(Stop)?;
        if runner.stopped() {
            return Err(Stop("the eval was stopped".into()));
        }
        if !ran {
            note(&format!(
                "{}: ground kept, not checked again",
                task.task.slug
            ));
        }
    }

    // 4. The trials, interleaved by number so that an eval cut off has seen every task.
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut listed: Vec<Trial> = Vec::new();
    for number in 1..=runs {
        for task in &tasks {
            for side in &versions {
                let identity = identity(side, task, number);
                let label = format!("{} {} #{number}", side.label, task.task.slug);
                // Base and head with the same tree: one trial, counted once.
                if !seen.insert(identity.clone()) {
                    let first = listed
                        .iter()
                        .find(|t| t.result.identity == identity)
                        .map(|t| t.result.clone())
                        .ok_or_else(|| Stop(format!("trial {label} lost its result")))?;
                    note(&format!("{label}: the same trial as the other version's"));
                    listed.push(Trial {
                        version: side.label.to_string(),
                        reused: false,
                        shared: true,
                        result: first,
                    });
                    continue;
                }
                let kept_file = kept_file(&identity);
                if !plan.fresh {
                    match read_kept(&kept_file, &isolation) {
                        Ok(result) => {
                            note(&format!("{label}: kept, not run again"));
                            listed.push(Trial {
                                version: side.label.to_string(),
                                reused: true,
                                shared: false,
                                result,
                            });
                            continue;
                        }
                        Err(Some(other)) => note(&format!(
                            "{label}: kept from another confinement ({other}), run again"
                        )),
                        Err(None) => {}
                    }
                }
                if runner.stopped() {
                    return Err(Stop(format!("stopped before trial {label}")));
                }
                note(&format!("{label}: running"));
                let result = run_trial(
                    runner, commands, side, task, &stage, &identity, number, head, &out,
                )
                .map_err(|why| {
                    Stop(format!(
                        "trial {label} could not run, so it has no result and runs again next time: {why}"
                    ))
                })?;
                note(&format!(
                    "{label}: {}",
                    if result.passed {
                        "passed"
                    } else {
                        "did not pass"
                    }
                ));
                write_kept(&kept_file, &result)?;
                listed.push(Trial {
                    version: side.label.to_string(),
                    reused: false,
                    shared: false,
                    result,
                });
            }
        }
    }

    // 5. The report.
    let rows: Vec<TaskRow> = tasks
        .iter()
        .map(|task| {
            let of = |version: &str| {
                Stats::of(
                    listed
                        .iter()
                        .filter(|t| t.version == version && t.result.task == task.task.slug)
                        .map(|t| &t.result),
                )
            };
            TaskRow {
                task: task.task.slug.clone(),
                base: of("base"),
                head: of("head"),
            }
        })
        .collect();
    let verdict = verdict(rule, &rows);
    let side = |s: &Side| Version {
        given: s.given.clone(),
        commit: s.commit.clone(),
        factory: format!("{} {}", s.factory.name, s.factory.version),
    };
    let found = |version: &str| {
        Found::of(
            listed
                .iter()
                .filter(|t| t.version == version)
                .map(|t| &t.result),
        )
    };
    let findings = FoundPerVersion {
        base: found("base"),
        head: found("head"),
    };
    let report = Report {
        factory: factory_dir.display().to_string(),
        suite: slug,
        stage,
        runs,
        base: side(&versions[0]),
        head: side(&versions[1]),
        tasks: rows,
        findings,
        trials: listed,
        verdict,
    };
    let json = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
    write(&out.join("report.json"), &(json + "\n"))?;
    write(&out.join("report.md"), &report.markdown())?;
    Ok(report)
}

/// One version of the factory, written out and loaded.
struct Side {
    label: &'static str,
    given: String,
    commit: Option<String>,
    dir: PathBuf,
    factory: Factory,
    hash: String,
}

/// A task, checked to be runnable before any trial.
struct Prepared<'a> {
    task: &'a Task,
    file: Vec<u8>,
    hidden_hash: Option<String>,
    repo: PathBuf,
    commit: String,
    checks: Vec<Check>,
}

fn prepare<'a>(
    task: &'a Task,
    suite: &str,
    head: &Side,
    plan: &Plan,
) -> Result<Prepared<'a>, Stop> {
    let name = &task.slug;
    let [start] = task.starting_refs.as_slice() else {
        return Err(Stop(format!(
            "task `{name}` names {} starting repositories; these tools run a task on exactly one",
            task.starting_refs.len()
        )));
    };
    let wanted = format!("{}/{}", start.owner, start.repo);
    let repo = plan
        .repos
        .iter()
        .find(|(name, _)| *name == wanted)
        .map(|(_, path)| path.clone())
        .ok_or_else(|| {
            Stop(format!(
                "task `{name}` starts from {wanted}, which has no --repo {wanted}=<path>"
            ))
        })?;
    let exists = git::holds(
        &repo,
        &["cat-file", "-e", &format!("{}^{{commit}}", start.commit)],
    )
    .map_err(Stop)?;
    if !exists {
        return Err(Stop(format!(
            "task `{name}` starts from commit {} of {wanted}, which {} does not have",
            start.commit,
            repo.display()
        )));
    }
    let checks = task.checks.clone().unwrap_or_default();
    if checks.iter().any(|c| !matches!(c, Check::Run { .. })) {
        return Err(Stop(format!(
            "task `{name}`'s x-check has a check that is not `run`; these tools run only `run` checks after a trial"
        )));
    }
    let path = head
        .dir
        .join("benchmarks")
        .join(suite)
        .join("tasks")
        .join(format!("{name}.yaml"));
    let file = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let hidden_hash = match &task.hidden_tests {
        Some(hidden) => Some(version::hash_dir(&head.dir.join(&hidden.from), &|_| false)?),
        None => None,
    };
    Ok(Prepared {
        task,
        file,
        hidden_hash,
        repo,
        commit: start.commit.clone(),
        checks,
    })
}

#[allow(clippy::too_many_arguments)]
fn run_trial(
    runner: &dyn Runner,
    commands: &dyn Commands,
    side: &Side,
    task: &Prepared<'_>,
    stage: &str,
    identity: &str,
    number: u64,
    head: &Side,
    out: &Path,
) -> Result<TrialResult, String> {
    let clone = out.join("clones").join(identity);
    trial::clone(&task.repo, &task.commit, &clone)?;
    runner.sync(&side.dir, &side.factory, &clone)?;
    trial::commit_sync(
        &clone,
        &format!("{} {}", side.factory.name, side.factory.version),
    )?;
    let run_dir = runner.run(&side.dir, &side.factory, &clone, stage, &task.task.prompt)?;
    let (mut result, branch) =
        trial::read_run(&run_dir, &task.task.slug, number, identity, &clone)?;
    result.findings = Some(trial::findings(&run_dir, &side.factory, &clone)?);
    if let Some(branch) = branch {
        let hidden = task
            .task
            .hidden_tests
            .as_ref()
            .map(|h| (h, head.dir.as_path()));
        result.checks = trial::check(&clone, &branch, hidden, &task.checks, commands)?;
        result.passed = result.checks.iter().all(|c| c.passed);
    }
    // Ctrl-C reaches a check too, and a check it ended is no result.
    if runner.stopped() {
        return Err("the eval was stopped".into());
    }
    trial::clean(&clone, Some(&run_dir))?;
    Ok(result)
}

/// A kept result for `isolation`; else, when one is kept for another confinement, that one's
/// description.
fn read_kept(file: &Path, isolation: &Isolation) -> Result<TrialResult, Option<String>> {
    let text = fs::read_to_string(file).map_err(|_| None)?;
    let result: TrialResult = serde_json::from_str(&text).map_err(|_| None)?;
    match &result.isolation {
        Some(kept) if normal(kept) == *isolation => Ok(result),
        Some(kept) => Err(Some(ground::describe(kept))),
        None => Err(Some("not recorded".into())),
    }
}

/// The same confinement whatever order its folders and names were given in.
fn normal(isolation: &Isolation) -> Isolation {
    let mut normal = isolation.clone();
    normal.writable.sort();
    normal.writable.dedup();
    normal.private.sort();
    normal.private.dedup();
    normal.env.sort();
    normal.env.dedup();
    normal
}

/// Written whole or not at all: a result file that exists is a finished trial.
fn write_kept(file: &Path, result: &TrialResult) -> Result<(), Stop> {
    let json = serde_json::to_string_pretty(result).map_err(|e| e.to_string())?;
    write(file, &(json + "\n"))
}

pub(crate) fn write(file: &Path, text: &str) -> Result<(), Stop> {
    let partial = file.with_extension("partial");
    fs::write(&partial, text).map_err(|e| format!("{}: {e}", partial.display()))?;
    fs::rename(&partial, file).map_err(|e| Stop(format!("{}: {e}", file.display())))
}

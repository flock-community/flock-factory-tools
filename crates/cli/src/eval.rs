//! `factory eval`: is the factory at one ref worse than at another on its own benchmark suite
//! (DESIGN §7)? Parses the arguments and fills the eval's seams with the functions `factory
//! validate`, `factory sync` and `factory run` use; the eval crate does the rest.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use clap::Args;
use eval::{Plan, Ref, Runner};
use profile::Factory;
use runtime::{ConfinedCommands, Confinement, Isolation, NoPublisher, Progress, Store};

use crate::run::{
    DriveArgs, Driving, Fail, IsolationArgs, Starting, create_run, describe, drive_store,
};

#[derive(Args, Debug)]
pub struct EvalArgs {
    /// The directory holding `factory.yaml`, in a git repository.
    factory: PathBuf,
    /// The older version: a commit of the factory repository, or `WORKTREE` for its files as
    /// they are.
    #[arg(long, value_name = "REF")]
    base: String,
    /// The newer version, as `--base`. The suite, its tasks and hidden tests are read here.
    #[arg(long, value_name = "REF")]
    head: String,
    /// The suite's slug, its folder under `benchmarks/` [default: head's
    /// `x-learning.accept.suite`].
    #[arg(long, value_name = "SLUG")]
    suite: Option<String>,
    /// Trials per task and version [default: head's `x-learning.accept.runs`, else 3].
    #[arg(long, value_name = "N")]
    runs: Option<u64>,
    /// Only these tasks of the suite.
    #[arg(long = "task", value_name = "SLUG", num_args = 1..)]
    tasks: Vec<String>,
    /// Where a task's product repository is on this machine; trials clone it from there.
    #[arg(long = "repo", value_name = "OWNER/NAME=PATH")]
    repos: Vec<String>,
    /// Where results, clones and the report are kept.
    #[arg(long, value_name = "DIR", default_value = ".factory/eval")]
    out: PathBuf,
    /// Run every trial again, also those with a kept result.
    #[arg(long)]
    fresh: bool,
    /// Every trial's run, and its hidden tests, are confined as `run start` would confine them.
    #[command(flatten)]
    isolation: IsolationArgs,
}

pub fn eval(args: EvalArgs) -> ExitCode {
    match evaluate(args) {
        Ok(code) => ExitCode::from(code),
        Err(Fail(code, message)) => {
            eprintln!("factory eval: {}", message.trim_end());
            ExitCode::from(code)
        }
    }
}

fn evaluate(args: EvalArgs) -> Result<u8, Fail> {
    let isolation = args.isolation.resolve()?;
    let mut repos = Vec::new();
    for given in &args.repos {
        let Some((name, path)) = given.split_once('=') else {
            return Err(Fail::usage(format!(
                "--repo {given}: give it as <owner>/<name>=<path>"
            )));
        };
        let path = std::fs::canonicalize(path)
            .map_err(|e| Fail::usage(format!("--repo {given}: {path}: {e}")))?;
        repos.push((name.to_string(), path));
    }
    let plan = Plan {
        factory: args.factory,
        base: Ref::parse(&args.base),
        head: Ref::parse(&args.head),
        suite: args.suite,
        runs: args.runs,
        tasks: args.tasks,
        repos,
        out: args.out,
        fresh: args.fresh,
        isolation: isolation.clone(),
    };
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    ctrlc::set_handler(move || flag.store(true, Ordering::SeqCst))
        .map_err(|e| Fail::usage(format!("cannot handle Ctrl-C: {e}")))?;
    // A hidden test runs in the trial's clone, which has no run around it.
    let commands = ConfinedCommands(Confinement {
        isolation: isolation.clone(),
        repo: None,
        run_dir: None,
        // No agent wrote what runs here, and the two versions may differ in their policy.
        network: None,
    });
    let runner = Trials { stop, isolation };
    let report = eval::evaluate(&plan, &runner, &commands, &mut |line| {
        eprintln!("factory eval: {line}");
    })
    .map_err(|stop| Fail::usage(stop.0))?;
    print!("{}", report.markdown());
    Ok(if report.verdict.holds { 0 } else { 1 })
}

/// A trial's load, sync and run, by the command line's own functions.
struct Trials {
    stop: Arc<AtomicBool>,
    isolation: Isolation,
}

impl Runner for Trials {
    fn load(&self, dir: &Path) -> Result<Factory, String> {
        let loaded = profile::load(dir);
        let mut errors: Vec<String> = loaded
            .diagnostics
            .iter()
            .filter(|d| d.severity() == profile::Severity::Error)
            .map(ToString::to_string)
            .collect();
        if let Some(factory) = &loaded.factory {
            errors.extend(
                claude_code::validate(factory)
                    .into_iter()
                    .map(|problem| format!("error[claude-code-settings] {problem}")),
            );
        }
        match loaded.factory {
            Some(factory) if errors.is_empty() => Ok(factory),
            _ if errors.is_empty() => Err("it can't be loaded".into()),
            _ => Err(errors.join("\n")),
        }
    }

    fn sync(&self, _: &Path, factory: &Factory, clone: &Path) -> Result<(), String> {
        crate::sync::sync_into(factory, clone, "factory eval")
            .map(|_| ())
            .map_err(|Fail(_, message)| message)
    }

    fn run(
        &self,
        dir: &Path,
        factory: &Factory,
        clone: &Path,
        stage: &str,
        input: &str,
    ) -> Result<PathBuf, String> {
        let fail = |Fail(_, message)| message;
        let (id, _) = create_run(
            clone,
            &Starting {
                factory_dir: dir,
                factory,
                input,
                input_file: None,
                ticket: None,
                entry: Some(stage),
                isolation: &self.isolation,
                again: None,
                at: None,
            },
        )
        .map_err(fail)?;
        let store = Store::open(clone.join(".factory/runs").join(&id));
        let run_dir = store.dir().to_path_buf();
        let state = store.state().map_err(|e| e.to_string())?;
        // Nobody answers: a run that waits ends the trial.
        let args = DriveArgs {
            no_wait: true,
            ..DriveArgs::default()
        };
        let (progress, _) = drive_store(
            "drive",
            &args,
            clone,
            store,
            &state,
            &Driving {
                publisher: &NoPublisher,
                stop: &self.stop,
                resume: false,
                observe: |record| eprintln!("  {}", describe(record)),
            },
        )
        .map_err(fail)?;
        match progress {
            Progress::Done | Progress::Failed | Progress::Waiting => Ok(run_dir),
            Progress::Interrupted => Err(format!(
                "its run was interrupted; it stays in {}",
                run_dir.display()
            )),
        }
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }
}

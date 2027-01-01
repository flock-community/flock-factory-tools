//! `factory`: command-line front end to the flock factory tooling.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use orf_cli::OrfCommand;
use runtime::egress;

mod analyse;
mod ask;
mod board;
mod doctor;
mod eval;
mod flow;
mod hook;
mod items;
mod logs;
mod queue;
mod review;
mod run;
mod service;
mod settings;
mod stats;
mod sync;
mod view;
mod watch;
mod work;

#[derive(Parser, Debug)]
#[command(name = "factory", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Open Review Format logs and views (the same as the `orf` command).
    Orf {
        #[command(subcommand)]
        command: OrfCommand,
    },
    /// Load a factory tree and check what a run depends on.
    ///
    /// Exit codes: 0 no errors (warnings allowed); 1 errors; 2 usage or an unreadable directory.
    Validate {
        /// The directory holding `factory.yaml`.
        dir: PathBuf,
    },
    /// Run a factory's benchmark suite on two versions of the factory and say whether the newer
    /// is worse, by the rule of its `x-learning.accept`.
    ///
    /// Each trial clones its product repository from `--repo` at the task's commit, syncs the
    /// version into the clone, runs it from the suite's stage with nothing published and nobody
    /// answering, and for a run that is done runs the task's checks with its hidden tests. Results
    /// are kept under `--out` and reused. The report is printed and written there.
    ///
    /// Exit codes: 0 the rule holds; 1 it does not; 2 the eval could not run.
    Eval(eval::EvalArgs),
    /// Analysers for a factory's `x-analysers`: the hunks of a run's diff on stdin, ORF tags per
    /// hunk on stdout.
    ///
    /// Exit codes: 0 done; 1 nothing can be said, with why on stderr; 2 usage.
    Analyse {
        #[command(subcommand)]
        command: analyse::AnalyseCommand,
    },
    /// Run a factory in the product repository you are in.
    Run {
        #[command(subcommand)]
        command: run::RunCommand,
    },
    /// Tickets in, their runs started one after another or a few at once; you answer and merge.
    Queue {
        #[command(subcommand)]
        command: queue::QueueCommand,
    },
    /// Follow a run, or every unfinished run here, from its files. Changes nothing, so it can be
    /// closed and opened at will.
    ///
    /// For a person it prints where each run is, every event as it comes and what waits; on a
    /// terminal with a bell and, where the system has it, a notification. It ends with the named
    /// run, or on Ctrl-C. Exit codes: 0 the run is done; 1 it failed; 2 another error, also
    /// inside a worker. With `--until-waiting`, for an agent, it prints nothing until something
    /// waits, a run ends or its driver is gone, says which, and exits 0; 2 is an error.
    Watch(watch::WatchArgs),
    /// Show a run's stages as a list: who does each, where the run is and how long it all takes.
    ///
    /// On a terminal it follows the run until `q`; `t` switches to a timeline. Elsewhere it prints
    /// once. Changes nothing. Exit codes: 0 shown; 1 the factory has errors; 2 another error, also
    /// inside a worker.
    Flow(flow::FlowArgs),
    /// What agents and stages took and cost: starts, time, cost, turns and tokens.
    ///
    /// Of one run, or of the last finished ones together. Exit codes: 0 shown; 2 an error, also
    /// inside a worker.
    Stats(stats::StatsArgs),
    /// What a stage's agent said and did.
    ///
    /// Exit codes: 0 shown; 1 there is no output, as in runs from before it was kept; 2 another
    /// error, also inside a worker.
    Logs(logs::LogsArgs),
    /// Write the workers' files, skills and control room into a product repository.
    ///
    /// Exit codes: 0 synced; 1 the factory or its settings are invalid; 2 anything else.
    Sync {
        /// The directory holding `factory.yaml`.
        factory: PathBuf,
        /// The product repository [default: the git repository you are in].
        product_repo: Option<PathBuf>,
    },
    /// Check what a product repository needs before its first run.
    ///
    /// Exit codes: 0 every item ok (skips allowed); 1 an item failed; 2 not a git repository or
    /// no factory to check against.
    Doctor {
        /// The product repository [default: the git repository you are in].
        repo: Option<PathBuf>,
        /// The directory holding `factory.yaml` [default: the one the repository was synced with].
        #[arg(long)]
        factory: Option<PathBuf>,
        /// Skip what needs the network: branch protection.
        #[arg(long)]
        offline: bool,
        /// Don't run the factory's `run` checks or its stacks' gate; still check that the checks'
        /// programs exist.
        #[arg(long)]
        no_run: bool,
        /// The `run` checks and the gate run confined as `run start` with these options would
        /// confine them.
        #[command(flatten)]
        isolation: run::IsolationArgs,
    },
    /// Write the files doctor looks for that are missing, from templates; never overwrites.
    ///
    /// Exit codes: 0 done; 2 not a git repository or a file can't be written.
    Init {
        /// The product repository [default: the git repository you are in].
        repo: Option<PathBuf>,
    },
    /// Claude Code hooks of the control room, run by Claude Code with the hook's JSON on stdin.
    Hook {
        #[command(subcommand)]
        command: hook::HookCommand,
    },
    /// Show a run's review page: served on 127.0.0.1 until Ctrl-C, or written with `--out`.
    ///
    /// Exit codes: as for `factory orf serve`; 2 also when there is no such run.
    View {
        /// The run [default: the only unfinished run, or else the last one].
        run: Option<String>,
        /// Listen on this port [default: a free one].
        #[arg(long, conflicts_with = "out")]
        port: Option<u16>,
        /// Write the page to this file (`-` for standard output) and exit.
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
    },
    /// For workers: write to the run's review as yourself.
    Review {
        #[command(subcommand)]
        command: review::ReviewCommand,
    },
    #[command(hide = true, name = egress::ENTER)]
    EnterNetwork {
        socket: PathBuf,
        #[arg(last = true)]
        command: Vec<std::ffi::OsString>,
    },
    #[command(hide = true, name = runtime::seatbelt::SUPERVISE)]
    SuperviseSandbox {
        #[arg(last = true)]
        command: Vec<std::ffi::OsString>,
    },
    #[command(hide = true, name = egress::BRIDGE)]
    BridgeNetwork { socket: PathBuf },
    /// For workers: change the run's worktree where your tools can't.
    Work {
        #[command(subcommand)]
        command: work::WorkCommand,
    },
}

fn main() -> ExitCode {
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if let Err(why) = settings::apply(&args) {
        eprintln!("factory queue run: {why}");
        return ExitCode::from(2);
    }
    match Cli::parse().command {
        Command::Orf { command } => orf_cli::run(command),
        Command::Validate { dir } => validate(&dir),
        Command::Analyse { command } => analyse::run(command),
        Command::Run { command } => run::run(command),
        Command::Queue { command } => queue::run(command),
        Command::Eval(args) => eval::eval(args),
        Command::Watch(args) => watch::run(&args),
        Command::Flow(args) => flow::run(&args),
        Command::Stats(args) => stats::run(&args),
        Command::Logs(args) => logs::run(&args),
        Command::Hook { command } => hook::run(command),
        Command::View { run, port, out } => view::view(run, port, out),
        Command::EnterNetwork { socket, command } => {
            let error = egress::enter(&socket, &command);
            let program = command.first().map(|p| p.to_string_lossy().into_owned());
            eprintln!(
                "factory: cannot start {}: {error}",
                program.unwrap_or_default()
            );
            ExitCode::from(127)
        }
        Command::SuperviseSandbox { command } => match runtime::seatbelt::supervise(&command) {
            Ok(code) => ExitCode::from(code),
            Err(error) => {
                let program = command.first().map(|p| p.to_string_lossy().into_owned());
                eprintln!(
                    "factory: cannot start {}: {error}",
                    program.unwrap_or_default()
                );
                ExitCode::from(127)
            }
        },
        Command::BridgeNetwork { socket } => match egress::bridge(&socket) {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::FAILURE,
        },
        Command::Review { command } => review::run(command),
        Command::Work { command } => work::run(command),
        Command::Sync {
            factory,
            product_repo,
        } => sync::run(&factory, product_repo),
        Command::Doctor {
            repo,
            factory,
            offline,
            no_run,
            isolation,
        } => doctor::doctor(repo, factory, offline, no_run, isolation),
        Command::Init { repo } => doctor::init(repo),
    }
}

fn validate(dir: &Path) -> ExitCode {
    if let Err(e) = fs::read_dir(dir) {
        eprintln!(
            "factory validate: cannot read directory {}: {e}",
            dir.display()
        );
        return ExitCode::from(2);
    }
    let loaded = profile::load(dir);
    for diagnostic in &loaded.diagnostics {
        eprintln!("{diagnostic}");
    }
    match loaded.factory {
        Some(factory) => {
            // Claude Code ignores a settings file it finds invalid, and every deny rule with it.
            let problems = claude_code::validate(&factory);
            for problem in &problems {
                eprintln!("error[claude-code-settings] {problem}");
            }
            if !problems.is_empty() {
                return ExitCode::from(1);
            }
            println!(
                "{} {}: {} stages, {} workers",
                factory.name,
                factory.version,
                factory.blueprint.stages.len(),
                factory.workers.len()
            );
            // On stderr, so stdout stays the one summary line scripts read.
            if let Some(summary) = factory.not_run.summary() {
                eprintln!("note: not run by these tools: {summary}");
            }
            // Easy to take for something the worker has: nothing makes it open one.
            for (worker, skills) in claude_code::on_offer(&factory) {
                eprintln!(
                    "note: {worker} may never open: {} (not in its x-required-skills)",
                    skills.join(", ")
                );
            }
            ExitCode::SUCCESS
        }
        None => ExitCode::from(1),
    }
}

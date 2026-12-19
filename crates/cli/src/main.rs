//! `factory`: command-line front end to the flock factory tooling.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use orf_cli::OrfCommand;

mod hook;
mod review;
mod run;
mod sync;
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
    /// Run a factory in the product repository you are in.
    Run {
        #[command(subcommand)]
        command: run::RunCommand,
    },
    /// Write the workers' files, skills and control room into a product repository.
    ///
    /// Exit codes: 0 synced; 1 the factory or its settings are invalid; 2 anything else.
    Sync {
        /// The directory holding `factory.yaml`.
        factory: PathBuf,
        /// The product repository [default: the git repository you are in].
        product_repo: Option<PathBuf>,
    },
    /// Claude Code hooks of the control room, run by Claude Code with the hook's JSON on stdin.
    Hook {
        #[command(subcommand)]
        command: hook::HookCommand,
    },
    /// For workers: write to the run's review as yourself.
    Review {
        #[command(subcommand)]
        command: review::ReviewCommand,
    },
    /// For workers: change the run's worktree where your tools can't.
    Work {
        #[command(subcommand)]
        command: work::WorkCommand,
    },
}

fn main() -> ExitCode {
    match Cli::parse().command {
        Command::Orf { command } => orf_cli::run(command),
        Command::Validate { dir } => validate(&dir),
        Command::Run { command } => run::run(command),
        Command::Hook { command } => hook::run(command),
        Command::Review { command } => review::run(command),
        Command::Work { command } => work::run(command),
        Command::Sync {
            factory,
            product_repo,
        } => sync::run(&factory, product_repo),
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
            ExitCode::SUCCESS
        }
        None => ExitCode::from(1),
    }
}

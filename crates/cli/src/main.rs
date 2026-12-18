//! `factory`: command-line front end to the flock factory tooling.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use orf_cli::OrfCommand;

mod review;
mod run;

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
    /// For workers: write to the run's review as yourself.
    Review {
        #[command(subcommand)]
        command: review::ReviewCommand,
    },
}

fn main() -> ExitCode {
    match Cli::parse().command {
        Command::Orf { command } => orf_cli::run(command),
        Command::Validate { dir } => validate(&dir),
        Command::Run { command } => run::run(command),
        Command::Review { command } => review::run(command),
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

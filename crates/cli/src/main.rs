//! `factory`: command-line front end to the flock factory tooling.

use std::process::ExitCode;

use clap::{Parser, Subcommand};
use orf_cli::OrfCommand;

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
}

fn main() -> ExitCode {
    match Cli::parse().command {
        Command::Orf { command } => orf_cli::run(command),
    }
}

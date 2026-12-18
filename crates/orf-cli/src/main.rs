//! `orf`: the Open Review Format command line.

use std::process::ExitCode;

use clap::Parser;
use orf_cli::OrfCommand;

#[derive(Parser, Debug)]
#[command(name = "orf", version)]
struct Cli {
    #[command(subcommand)]
    command: OrfCommand,
}

fn main() -> ExitCode {
    orf_cli::run(Cli::parse().command)
}

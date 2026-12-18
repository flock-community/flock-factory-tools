//! `factory`: command-line front end to the flock factory tooling.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Parser, Debug)]
#[command(name = "factory", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Open Review Format logs and views.
    Orf {
        #[command(subcommand)]
        command: Orf,
    },
}

#[derive(Subcommand, Debug)]
enum Orf {
    /// Append one event (a JSON file) to a log.
    Append { log: PathBuf, event: PathBuf },
    /// Fold a log and print the view.
    View {
        log: PathBuf,
        /// Unified diff to check anchors against.
        #[arg(long)]
        diff: Option<PathBuf>,
    },
    /// Gate checks over the folded view.
    Check {
        log: PathBuf,
        #[command(subcommand)]
        check: Check,
    },
}

#[derive(Subcommand, Debug)]
enum Check {
    /// Fail while a blocking thread is open.
    NoOpenBlocking,
    /// Fail unless every tag with this id is strictly below the value.
    TagBelow { id: String, value: f64 },
}

fn main() {
    let cli = Cli::parse();
    match cli.command {
        Command::Orf { command } => match command {
            Orf::Append { .. } | Orf::View { .. } | Orf::Check { .. } => todo!(),
        },
    }
}

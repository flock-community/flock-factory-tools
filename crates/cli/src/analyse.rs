//! `factory analyse`: the analysers of the `analyse` crate as commands for `x-analysers`.

use std::io::Read;
use std::process::ExitCode;

use analyse::Format;
use clap::{ArgGroup, Args, Subcommand};

#[derive(Subcommand, Debug)]
pub enum AnalyseCommand {
    /// Tag each hunk and the diff `untested`: the share of the added lines a coverage report
    /// counts that no test ran.
    ///
    /// Several reports count as one: a line is covered when any of them ran it. Globs are
    /// relative to the current directory; `**` is any number of folders, `*` and `?` stay within
    /// a name. A file the reports don't list, or that can't be told from another, gets no tag and
    /// is counted in the diff's `x_uncounted`.
    Coverage(CoverageArgs),
}

#[derive(Args, Debug)]
#[command(group(ArgGroup::new("report").required(true).args(["jacoco", "lcov"])))]
pub struct CoverageArgs {
    /// JaCoCo XML reports.
    #[arg(long, value_name = "GLOB", num_args = 1..)]
    jacoco: Vec<String>,
    /// LCOV tracefiles.
    #[arg(long, value_name = "GLOB", num_args = 1..)]
    lcov: Vec<String>,
}

pub fn run(command: AnalyseCommand) -> ExitCode {
    let AnalyseCommand::Coverage(args) = command;
    match coverage(&args) {
        Ok(output) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Err(why) => {
            eprintln!("factory analyse coverage: {why}");
            ExitCode::from(1)
        }
    }
}

fn coverage(args: &CoverageArgs) -> Result<String, String> {
    let (format, globs) = if args.jacoco.is_empty() {
        (Format::Lcov, &args.lcov)
    } else {
        (Format::Jacoco, &args.jacoco)
    };
    let dir = std::env::current_dir().map_err(|e| format!("the current directory: {e}"))?;
    let mut input = String::new();
    std::io::stdin()
        .read_to_string(&mut input)
        .map_err(|e| format!("stdin: {e}"))?;
    analyse::coverage(&input, &dir, format, globs).map(|output| output.to_string())
}

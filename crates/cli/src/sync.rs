//! `factory sync`: writes what headless workers and the control room need into a product
//! repository (DESIGN §4, "What a worker may do").

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use claude_code::{Error, Options};

use crate::run::{Fail, product};

pub fn run(factory_dir: &Path, product_repo: Option<PathBuf>) -> ExitCode {
    match sync(factory_dir, product_repo) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Fail(code, message)) => {
            eprintln!("factory sync: {}", message.trim_end());
            ExitCode::from(code)
        }
    }
}

fn sync(factory_dir: &Path, product_repo: Option<PathBuf>) -> Result<(), Fail> {
    let repo = match product_repo {
        Some(repo) => repo,
        None => product()?,
    };
    if !factory_dir.join("factory.yaml").is_file() {
        return Err(Fail(
            1,
            format!("no factory.yaml in {}", factory_dir.display()),
        ));
    }
    let loaded = profile::load(factory_dir);
    for diagnostic in &loaded.diagnostics {
        eprintln!("{diagnostic}");
    }
    let factory = match loaded.factory {
        Some(factory) if !loaded.has_errors() => factory,
        _ => {
            return Err(Fail(
                1,
                format!("the factory in {} has errors", factory_dir.display()),
            ));
        }
    };
    let report = sync_into(&factory, &repo, "factory sync")?;
    if report.changed.is_empty() && report.removed.is_empty() {
        println!(
            "{} {} is already synced into {}: nothing changed",
            factory.name,
            factory.version,
            repo.display()
        );
        return Ok(());
    }
    println!(
        "synced {} {} into {}",
        factory.name,
        factory.version,
        repo.display()
    );
    for (what, paths) in [
        ("written", &report.changed),
        ("removed", &report.removed),
        ("fetched", &report.fetched),
    ] {
        if !paths.is_empty() {
            println!("{what}:");
            for path in paths {
                println!("  {path}");
            }
        }
    }
    // The workers' files stay on this machine; only what is under `.claude/` is committed.
    let committed = |path: &String| path.starts_with(".claude/");
    if report.changed.iter().chain(&report.removed).any(committed) {
        println!(
            "now commit .claude/ (`git add .claude && git commit`): a run's worktree has only what is committed"
        );
    }
    Ok(())
}

/// `factory sync` of a loaded factory into `repo`, saying nothing but a warning on stderr
/// under `command`'s name; what it wrote.
pub(crate) fn sync_into(
    factory: &profile::Factory,
    repo: &Path,
    command: &str,
) -> Result<claude_code::Report, Fail> {
    let installed = claude_code::check_version(Path::new("claude")).map_err(Fail::usage)?;
    if let Some(warning) = installed.warning() {
        eprintln!("{command}: warning: {warning}");
    }
    // The workers' files land in `.factory/`; `git add .` after a sync must not take them.
    runtime::exclude_run_directory(repo).map_err(|e| Fail::usage(e.to_string()))?;
    let mut options = Options::from_env().map_err(|e| Fail::usage(e.to_string()))?;
    options.claude_code = Some(installed.version);
    claude_code::sync(factory, repo, &options).map_err(|error| match error {
        Error::Invalid(_) => Fail(1, error.to_string()),
        _ => Fail::usage(error.to_string()),
    })
}

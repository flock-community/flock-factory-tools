//! `factory doctor` and `factory init` (DESIGN §5).

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use doctor::{Options, Written};
use profile::Factory;
use runtime::IsolationKind;

use crate::run::{Fail, IsolationArgs};

/// The main checkout of the git repository holding `repo`, or the one you are in.
fn repository(repo: Option<PathBuf>) -> Result<PathBuf, Fail> {
    let here = match repo {
        Some(repo) => repo,
        None => std::env::current_dir().map_err(|e| Fail::usage(e.to_string()))?,
    };
    let repo = runtime::product_repo(&here).map_err(|e| Fail::usage(e.to_string()))?;
    if let Ok(Some(note)) = runtime::other_checkout(&here) {
        eprintln!("note: {note}");
    }
    Ok(repo)
}

fn load(dir: &Path) -> Result<Factory, Fail> {
    if !dir.join("factory.yaml").is_file() {
        return Err(Fail::usage(format!("no factory.yaml in {}", dir.display())));
    }
    let loaded = profile::load(dir);
    for diagnostic in &loaded.diagnostics {
        eprintln!("{diagnostic}");
    }
    match loaded.factory {
        Some(factory) if !loaded.has_errors() => Ok(factory),
        _ => Err(Fail::usage(format!(
            "the factory in {} has errors",
            dir.display()
        ))),
    }
}

pub fn doctor(
    repo: Option<PathBuf>,
    factory: Option<PathBuf>,
    offline: bool,
    no_run: bool,
    isolation: IsolationArgs,
) -> ExitCode {
    let checked = || -> Result<bool, Fail> {
        let isolation = isolation.resolve_or_none()?;
        let repo = repository(repo)?;
        let dir = match factory.or_else(|| doctor::synced_factory(&repo)) {
            Some(dir) => dir,
            None if repo.join(".claude/factory.json").is_file() => {
                return Err(Fail::usage(format!(
                    "{} was synced, but never on this machine, so there is no factory to check it against: run `factory sync <factory>`, or give one with --factory <dir>",
                    repo.display()
                )));
            }
            None => {
                return Err(Fail::usage(format!(
                    "{} was never synced, so there is no factory to check it against; give one with --factory <dir>",
                    repo.display()
                )));
            }
        };
        let factory = load(&dir)?;
        let sign_in = (isolation.kind == IsolationKind::Seatbelt).then(|| {
            if offline || no_run {
                return Ok(None);
            }
            crate::run::sign_in(isolation.kind).map_err(|Fail(_, why)| why)
        });
        let options = Options {
            sign_in,
            offline,
            no_run,
            isolation,
        };
        Ok(doctor::doctor(&factory, &repo, &options, &mut |item| {
            println!("{item}")
        }))
    };
    match checked() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(Fail(code, message)) => {
            eprintln!("factory doctor: {}", message.trim_end());
            ExitCode::from(code)
        }
    }
}

pub fn init(repo: Option<PathBuf>) -> ExitCode {
    let done = || -> Result<(), Fail> {
        let repo = repository(repo)?;
        // CODEOWNERS gets an example line per protected path when the synced factory loads,
        // and the add-on folder its README.
        let factory = doctor::synced_factory(&repo)
            .map(|dir| profile::load(&dir))
            .and_then(|loaded| loaded.factory);
        let protected = factory.as_ref().map(doctor::protected_paths);
        let addons = factory.as_ref().and_then(|f| f.addons.as_deref());
        let written = doctor::init(&repo, protected.as_deref(), addons)
            .map_err(|e| Fail::usage(e.to_string()))?;
        for file in written {
            match file {
                Written::Wrote(path) => println!("wrote {path}"),
                Written::Kept(path) => println!("kept {path} (exists)"),
            }
        }
        Ok(())
    };
    match done() {
        Ok(()) => ExitCode::SUCCESS,
        Err(Fail(code, message)) => {
            eprintln!("factory init: {}", message.trim_end());
            ExitCode::from(code)
        }
    }
}

//! The gate a stack owes (profile §12, DESIGN §11.1): every requirement of every stack that
//! applies runs as a run's check would, in a clean copy of `HEAD`.

use std::ffi::OsString;
use std::fs;
use std::path::Path;

use profile::{Factory, Requirement, Stack};
use runtime::{CommandRequest, Commands, ConfinedCommands, Confinement, IsolationKind};

use crate::clean::{self, Clean};
use crate::{Item, Options, git, one_line};

const NAME: &str = "gate";

/// Names the factory's tree for a gate command, so a command too long for one line can be a
/// file of the factory.
const FACTORY_DIR: &str = "FACTORY_DIR";

pub(crate) fn gate(
    factory: &Factory,
    repo: &Path,
    clean: &mut Clean,
    options: &Options,
    emit: &mut dyn FnMut(Item),
) {
    let Some(stacks) = &factory.stacks else {
        emit(Item::note(NAME, "the factory declares none"));
        return;
    };
    let tracked = match git(repo, &["ls-files", "-z"]) {
        Ok(listed) => listed,
        Err(error) => {
            emit(Item::fail(
                NAME,
                format!("cannot list the repository's files: {}", one_line(&error)),
                "check that `git` is installed",
            ));
            return;
        }
    };
    let tracked: Vec<&str> = tracked.split('\0').filter(|p| !p.is_empty()).collect();
    let applying: Vec<(&Stack, &str)> = stacks
        .iter()
        .filter_map(|stack| {
            let file = tracked.iter().find(|f| profile::matches(&stack.when, f))?;
            Some((stack, *file))
        })
        .collect();
    if applying.is_empty() {
        let declared: Vec<String> = stacks
            .iter()
            .map(|s| format!("`{}` (when `{}`)", s.name, s.when))
            .collect();
        emit(Item::fail(
            NAME,
            format!(
                "no stack of the factory applies to this repository, so its check is unverified: {}",
                declared.join(", ")
            ),
            "add a stack to the factory's x-stacks whose `when` matches a tracked file of this repository, or correct the `when` of the stack it is on; `/factory-doctor` in Claude Code finds out what this project needs and writes that entry",
        ));
        return;
    }
    for (stack, _) in &applying {
        let missing: Vec<&str> = stack.not_required().iter().map(|k| k.word()).collect();
        let note = if missing.is_empty() {
            format!("applies by `{}`; every kind is required", stack.when)
        } else {
            format!(
                "applies by `{}`; not required by the factory: {}",
                stack.when,
                missing.join(", ")
            )
        };
        emit(Item::note(format!("{NAME} {}", stack.name), note));
        for requirement in &stack.gate {
            let name = item_name(stack, requirement);
            if options.no_run {
                emit(Item::skip(name, "--no-run"));
                continue;
            }
            emit(match clean.head() {
                Ok(worktree) => run(factory, repo, worktree, stack, requirement, options),
                Err(error) => clean::cannot(name, &error),
            });
        }
    }
}

fn item_name(stack: &Stack, requirement: &Requirement) -> String {
    format!(
        "{NAME} {} {} `{}`",
        stack.name,
        requirement.kind.word(),
        requirement.name
    )
}

/// One requirement, from `HEAD`, through the check runner `run start` confines checks with.
fn run(
    factory: &Factory,
    repo: &Path,
    worktree: &Path,
    stack: &Stack,
    requirement: &Requirement,
    options: &Options,
) -> Item {
    let name = item_name(stack, requirement);
    // A relative factory path would name nothing from the worktree.
    let factory_dir = fs::canonicalize(&factory.root).unwrap_or_else(|_| factory.root.clone());
    let request = CommandRequest {
        command: requirement.run.clone(),
        timeout: Some(
            requirement
                .timeout
                .unwrap_or(runtime::CHECK_TIMEOUT.as_secs()),
        ),
        worktree: worktree.to_path_buf(),
        env: vec![(FACTORY_DIR.into(), OsString::from(factory_dir))],
        ..CommandRequest::default()
    };
    let commands = ConfinedCommands(Confinement {
        isolation: options.isolation.clone(),
        repo: Some(repo.to_path_buf()),
        run_dir: None,
        network: runtime::egress::factory_network(factory),
    });
    let fix = format!(
        "make it hold in the repository, or correct the requirement in the factory: stack `{}` requires it of every product on it; it ran in a worktree of HEAD{}",
        stack.name,
        match options.isolation.kind {
            IsolationKind::Bwrap | IsolationKind::Seatbelt => format!(
                " as a run's check would, in {}, so a folder it writes outside the worktree needs `--writable` and a variable it reads `--env`",
                options.isolation.describe()
            ),
            IsolationKind::None => String::new(),
        }
    );
    match commands.run(&request) {
        Ok(result) if result.passed => Item::ok(name),
        Ok(result) => Item::fail(
            name,
            if result.output.trim().is_empty() {
                "it did not hold and printed nothing"
            } else {
                "it did not hold; the last lines of its output"
            },
            fix,
        )
        .with_output(&result.output),
        Err(error) => Item::fail(
            name,
            format!("cannot run it: {error}"),
            "check that `sh` is installed",
        ),
    }
}

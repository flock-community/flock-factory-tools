//! `factory queue` (DESIGN §3): tickets in, their runs started and driven one after another or a
//! few at once, until a person has to answer or to merge.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, IsTerminal, Read as _, Write as _};
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use clap::{Args, Subcommand};
use profile::Factory;
use runtime::{
    AnswerSource, DriverLock, End, GATHER, Gather, GitPublisher, Isolation, Item, ItemKind, Look,
    Moved, Onto, Processes as _, PsProcesses, Queue, QueueFile, Stand, Status, Step, Store,
    SystemClock, Ticket, Upstream,
};

use crate::board::{Board, Card, Column};
use crate::items;
use crate::run::{
    Fail, IsolationArgs, LaunchArgs, Starting, create_run, human, load, on_ctrl_c, product,
    run_factory, show_item_short, unserved, write_rules,
};
use crate::service::System;
use crate::watch::{how_to_answer, notify, printable};

const POLL: Duration = Duration::from_millis(500);
/// Between two looks at `origin` and its pull requests.
const REMOTE_EVERY: Duration = Duration::from_secs(60);
/// After a provider ended a run, or a drive went wrong, before the next try.
const PAUSE: Duration = Duration::from_secs(15 * 60);
/// What a driver of the queue prints, in its run's directory.
const DRIVE_LOG: &str = "drive.log";
/// Characters of a ticket's title on its card.
const CARD_TITLE: usize = 60;

#[derive(Subcommand, Debug)]
pub enum QueueCommand {
    /// Put a ticket at the end of the queue.
    ///
    /// A ticket that is merged in this repository (the factory's `x-tickets`) is built as it is.
    /// From any other text the factory first writes such tickets, and asks what it needs to know;
    /// once you merged those they are in the queue. Exit codes: 0 added; 1 refused; 2 another error.
    Add {
        /// The ticket's key, such as `PROJ-12` [default: the file's name, or `idea-<n>`].
        key: Option<String>,
        /// The ticket as text.
        #[arg(long, required_unless_present = "input", conflicts_with = "input")]
        idea: Option<String>,
        /// The ticket from a file, `-` for standard input.
        #[arg(long, value_name = "FILE")]
        input: Option<PathBuf>,
        /// A ticket in the queue that must be merged before this one starts.
        #[arg(long, value_name = "KEY", num_args = 1..)]
        after: Vec<String>,
        /// A ticket in the queue that must be merged before this one is built. An idea is written
        /// out at once, beside the builds, and the tickets that come of it wait.
        #[arg(long, value_name = "KEY", num_args = 1..)]
        build_after: Vec<String>,
    },
    /// Show each ticket and how it stands.
    List,
    /// Take a ticket out of the queue. Its branch and pull request stay.
    ///
    /// Exit codes: 0 done; 1 refused: its run goes on, or another ticket waits for it.
    Remove {
        /// The ticket.
        key: String,
    },
    /// Build a ticket again in a new run, from the latest default branch: after it failed, or
    /// when its pull request was closed or conflicts.
    ///
    /// Exit codes: 0 done; 1 refused: its run goes on, or it is merged.
    Again {
        /// The ticket.
        key: String,
    },
    /// Have a ticket split into smaller ones before it is built: you see that it is too big for
    /// one run. You approve the tickets, as with an idea.
    ///
    /// Exit codes: 0 done; 1 refused: its run goes on, or it is merged.
    Split {
        /// The ticket.
        key: String,
    },
    /// Have a ticket built right after another, before what waited for that one.
    ///
    /// What waited for the moved ticket waits for what that one waited for. Exit codes: 0 done;
    /// 1 refused: it has a run or is merged, or tickets would wait for each other.
    Move {
        /// The ticket.
        key: String,
        /// The ticket that must be merged before it.
        #[arg(long, value_name = "KEY")]
        after: String,
    },
    /// Work through the queue, in the foreground until Ctrl-C.
    ///
    /// Every ticket starts from the latest default branch of `origin`. A run that waits for you
    /// makes place for the next ticket and goes on after your answer. You merge; the queue sees
    /// it. When no pull request can be opened from here (`gh` is missing or has no access) it
    /// merges finished tickets into the branch `factory-work` instead, with git, and you merge
    /// that one when it suits you. Exit codes: 3 stopped, or the provider ended a run with `--no-wait`; 2 an error. With
    /// `--no-wait` also: 0 nothing is wrong; 1 a ticket failed or can't start; 4 one waits for
    /// an answer.
    Run(RunArgs),
    /// Start `queue run` in the background: it goes on when the terminal or the session that
    /// started it closes, and prints to `.factory/queue.log`. A Claude Code session may start it
    /// too, since that answers and approves nothing; a worker may not.
    ///
    /// Exit codes: 0 it runs; 2 it ended at once, or another error.
    Start,
    /// Let what has begun be finished, start nothing new, and then end `queue run`.
    ///
    /// A run that waits for you is left as it is. It holds over a restart of the machine, until
    /// `queue run` is started by hand. To stop at once: Ctrl-C in the terminal of `queue run`.
    Stop {
        /// Take it back.
        #[arg(long)]
        undo: bool,
    },
    /// Leave the queue alone: it approves, and settles what is stuck, without waiting for you.
    ///
    /// A gate gets the answer that goes on, once its checks passed. A stuck run gets one more try,
    /// and then its ticket is thought through again; after that happened twice it does wait for
    /// you. Only while finished tickets go to a branch of their own: merging that is still yours.
    /// It holds until you take it back. Only a person can do this.
    Alone {
        /// Take it back: from now on it asks you again.
        #[arg(long)]
        undo: bool,
    },
    /// Print a service that starts the queue by itself after a crash and after a restart of the
    /// machine, and how to put it in place. Installs nothing.
    Service,
}

#[derive(Args, Debug)]
pub struct RunArgs {
    /// How many tickets are built at once. Each needs the memory of a build; one that is still
    /// to be written out needs none and doesn't count.
    #[arg(
        long,
        value_name = "N",
        env = "FACTORY_PARALLEL",
        default_value_t = 1,
        value_parser = clap::value_parser!(u16).range(1..)
    )]
    parallel: u16,
    /// End when nothing goes on without a person, instead of waiting for them.
    #[arg(long)]
    no_wait: bool,
    /// Ask you every question of a run, also one whose worker says what it would take. Without
    /// this the queue takes that, and the gate after it shows what was taken.
    #[arg(long)]
    ask: bool,
    /// Merge each finished ticket into this branch, and start the next one from there: you merge
    /// the branch, not every ticket. It stays so until you did [default: `factory-work` when no
    /// pull request can be opened from here, else none].
    #[arg(long, value_name = "BRANCH", env = "FACTORY_ONTO")]
    onto: Option<String>,
    /// Started by the system and not by a person: a `queue stop` from before still holds.
    #[arg(long)]
    unattended: bool,
    /// The directory holding `factory.yaml` [default: the one `factory sync` last used here].
    #[arg(long, value_name = "DIR")]
    factory: Option<PathBuf>,
    #[command(flatten)]
    isolation: IsolationArgs,
    #[command(flatten)]
    how: LaunchArgs,
}

pub fn run(command: QueueCommand) -> ExitCode {
    let (name, result) = match command {
        QueueCommand::Add {
            key,
            idea,
            input,
            after,
            build_after,
        } => (
            "add",
            no_worker().and_then(|()| add(key, idea, input, after, build_after)),
        ),
        QueueCommand::List => ("list", list()),
        QueueCommand::Remove { key } => (
            "remove",
            no_worker().and_then(|()| change(&key, "is out of the queue", Queue::remove)),
        ),
        QueueCommand::Again { key } => (
            "again",
            no_worker().and_then(|()| change(&key, "will be built again", Queue::again)),
        ),
        QueueCommand::Split { key } => (
            "split",
            no_worker().and_then(|()| change(&key, "will be split", Queue::split_first)),
        ),
        QueueCommand::Move { key, after } => (
            "move",
            no_worker().and_then(|()| {
                change(&key, &format!("comes after {after}"), |queue, key| {
                    queue.move_after(key, &after)
                })
            }),
        ),
        QueueCommand::Run(args) => ("run", human().and_then(|()| work(&args))),
        QueueCommand::Start => ("start", no_worker().and_then(|()| start())),
        QueueCommand::Stop { undo } => ("stop", no_worker().and_then(|()| stop(undo))),
        QueueCommand::Alone { undo } => (
            "alone",
            human().and_then(|()| {
                println!("{}", leave_alone(&product()?, !undo).map_err(Fail::usage)?);
                Ok(0)
            }),
        ),
        QueueCommand::Service => ("service", no_worker().and_then(|()| service())),
    };
    match result {
        Ok(code) => ExitCode::from(code),
        Err(Fail(code, message)) => {
            eprintln!("factory queue {name}: {message}");
            ExitCode::from(code)
        }
    }
}

/// A chat may fill the queue; a worker, which reads what others wrote, may not.
fn no_worker() -> Result<(), Fail> {
    let worker = std::env::var_os(runtime::CONFINED).is_some()
        || crate::review::calling_worker(false)
            .map_err(Fail::usage)?
            .is_some();
    match worker {
        true => Err(Fail::usage("refused: this runs inside a worker")),
        false => Ok(()),
    }
}

fn refused(error: runtime::Error) -> Fail {
    match error {
        runtime::Error::Refused(message) => Fail(1, message),
        other => other.into(),
    }
}

fn add(
    key: Option<String>,
    idea: Option<String>,
    input: Option<PathBuf>,
    after: Vec<String>,
    build_after: Vec<String>,
) -> Result<u8, Fail> {
    let repo = product()?;
    runtime::exclude_run_directory(&repo).map_err(|e| Fail::usage(e.to_string()))?;
    let file = QueueFile::of(&repo);
    let (text, from) = match (idea, input) {
        (Some(idea), _) => (idea, None),
        (None, Some(path)) if path.as_os_str() == "-" => {
            let mut text = String::new();
            let read = io::stdin().read_to_string(&mut text);
            read.map_err(|e| Fail::usage(format!("standard input: {e}")))?;
            (text, None)
        }
        (None, Some(path)) => (
            fs::read_to_string(&path)
                .map_err(|e| Fail::usage(format!("{}: {e}", path.display())))?,
            Some(path),
        ),
        (None, None) => return Err(Fail::usage("give --idea or --input")),
    };
    let named = from.as_deref().and_then(Path::file_stem);
    let named = key.or_else(|| named.map(|stem| stem.to_string_lossy().into_owned()));
    let added = file
        .change(|queue| {
            let key = named.unwrap_or_else(|| queue.idea_key());
            queue.add(Ticket {
                key: key.clone(),
                input: text,
                input_file: from.map(|path| in_product(&repo, &path)),
                after,
                build_after,
                ..Ticket::default()
            })?;
            Ok(key)
        })
        .map_err(refused)?;
    println!("{added} is in the queue");
    if !file.worked() {
        eprintln!("{NOBODY}");
    }
    Ok(0)
}

/// The file's path from the product's root, when it is in there.
fn in_product(repo: &Path, path: &Path) -> String {
    let real = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let path = real(path);
    let inside = path.strip_prefix(real(repo)).map(Path::to_path_buf);
    inside.unwrap_or(path).display().to_string()
}

const NOBODY: &str = "nobody works through the queue: start it with `factory queue start`, here or in a Claude Code session";

/// How long a queue that can't start has to say so.
const SAYS_WHY: Duration = Duration::from_secs(8);

pub(crate) enum Launched {
    /// It works, and prints to this file.
    Runs(PathBuf),
    /// It ended at once: how, and what it said.
    Ended(String),
}

/// Starts `factory queue run` as a process of its own, which outlives who asked for it. What it
/// prints goes where the service's goes.
pub(crate) fn launch(repo: &Path) -> Result<Launched, String> {
    let program = runtime::this_program().map_err(|e| e.to_string())?;
    let path = repo.join(".factory/queue.log");
    let at = |e: io::Error| format!("{}: {e}", path.display());
    fs::create_dir_all(repo.join(".factory")).map_err(at)?;
    let log = File::options()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(at)?;
    let before = log.metadata().map_err(at)?.len() as usize;
    // A Mac that sleeps builds nothing.
    let awake = Path::new("/usr/bin/caffeinate");
    let mut command = if awake.is_file() {
        let mut command = Command::new(awake);
        command.arg("-is").arg(&program);
        command
    } else {
        Command::new(&program)
    };
    command
        .args(["queue", "run"])
        .current_dir(repo)
        .stdin(Stdio::null())
        .stdout(log.try_clone().map_err(at)?)
        .stderr(log)
        .process_group(0);
    // Whoever called this may start it, and what is started is no part of a session.
    for name in ["CLAUDECODE", "AI_AGENT", "CLAUDE_PROJECT_DIR"] {
        command.env_remove(name);
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", program.display()))?;
    let since = Instant::now();
    while since.elapsed() < SAYS_WHY {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            let text = fs::read(&path).map_err(at)?;
            let said = String::from_utf8_lossy(text.get(before..).unwrap_or_default());
            return Ok(Launched::Ended(format!(
                "it ended at once ({status}). It said:\n{}",
                said.trim()
            )));
        }
        sleep(Duration::from_millis(100));
    }
    Ok(Launched::Runs(path))
}

fn start() -> Result<u8, Fail> {
    match launch(&product()?).map_err(Fail::usage)? {
        Launched::Runs(log) => {
            println!(
                "the queue runs, also when this closes; it prints to {}",
                log.display()
            );
            Ok(0)
        }
        Launched::Ended(why) => Err(Fail::usage(why)),
    }
}

fn change(
    key: &str,
    done: &str,
    change: impl Fn(&mut Queue, &str) -> Result<(), runtime::Error>,
) -> Result<u8, Fail> {
    let repo = product()?;
    QueueFile::of(&repo)
        .change(|queue| {
            if let Some(ticket) = queue.ticket(key)
                && let Some(seen) = Seen::of(&repo, ticket)
                && !seen.look.run.status.finished()
            {
                return Err(runtime::Error::Refused(format!(
                    "its run {} is not over",
                    seen.look.run.id
                )));
            }
            change(queue, key)
        })
        .map_err(refused)?;
    println!("{key} {done}");
    Ok(0)
}

// ---- how the tickets stand

/// A ticket's run as its files show it.
struct Seen {
    store: Store,
    look: Look,
    driver: DriverLock,
    answered: bool,
}

impl Seen {
    fn of(repo: &Path, ticket: &Ticket) -> Option<Seen> {
        let store = Store::open(repo.join(".factory/runs").join(ticket.run.as_ref()?));
        // The driver before the events: one that ended since has written its last by then.
        let driver = store.driver(&PsProcesses).ok()?;
        let look = runtime::look(&store).ok()??;
        Some(Seen {
            answered: runtime::answered(&store, &look),
            store,
            look,
            driver,
        })
    }
}

fn stand_of(queue: &Queue, ticket: &Ticket, seen: Option<&Seen>) -> Stand {
    let run = seen.map(|seen| (&seen.look, seen.driver, seen.answered));
    runtime::stand(queue, ticket, run)
}

/// How a ticket stands, on one line.
fn line(ticket: &Ticket, stand: &Stand, seen: Option<&Seen>) -> String {
    let key = &ticket.key;
    let run = ticket.run.as_deref().unwrap_or_default();
    let what = match stand {
        Stand::Waits(first) => format!("waits until {} is merged", first.join(" and ")),
        Stand::Next | Stand::Paused if ticket.trouble.is_some() => format!(
            "can't go on: {}",
            ticket.trouble.as_deref().unwrap_or_default()
        ),
        Stand::Next if ticket.outgrew.is_some() => format!(
            "waits its turn, to be split: it ran past the time limit in `{}`",
            ticket.outgrew.as_deref().unwrap_or_default()
        ),
        Stand::Next if ticket.rethink.is_some() => {
            "waits its turn, to be thought through again: its solution did not work out".to_string()
        }
        Stand::Next if ticket.split => "waits its turn, to be split: you asked for it".to_string(),
        Stand::Next => "waits its turn".to_string(),
        Stand::Building => {
            let stages = seen.map(|seen| seen.look.run.current.join(", "));
            let stages = stages.filter(|stages| !stages.is_empty());
            let doing = if ticket.refines {
                "is being written out"
            } else {
                "is being built"
            };
            let stages = stages.map_or_else(String::new, |stages| format!(": {stages}"));
            format!("{doing}{stages} (run {run})")
        }
        Stand::Asks(_) => format!("waits for your answer (run {run})"),
        Stand::Paused => format!("goes on when there is a place (run {run})"),
        Stand::Failed(why) => format!(
            "failed: {why}; see `factory run status {run}`, and `factory queue again {key}` builds it again"
        ),
        Stand::ToMerge {
            pull_request,
            missing,
        } => {
            let where_ = match pull_request {
                Some(url) => url.clone(),
                None => seen.map_or_else(String::new, |s| format!("branch {}", s.look.run.branch)),
            };
            let whose = match ticket.refines {
                true => "is written out, its tickets are ",
                false => "is ",
            };
            let mut text = format!("{whose}ready to merge: {where_}");
            if ticket.conflicts {
                let _ = write!(
                    text,
                    ", but it conflicts: solve that there, or `factory queue again {key}` builds it again"
                );
            }
            if pull_request.is_none() && !missing.is_empty() {
                let _ = write!(
                    text,
                    ", no pull request yet: {}; `factory run publish {run}` tries again",
                    missing[missing.len() - 1].why
                );
            }
            text
        }
        Stand::Closed => format!(
            "was closed without a merge; `factory queue again {key}` builds it again, `factory queue remove {key}` drops it"
        ),
        Stand::Merged if !ticket.made.is_empty() => {
            format!("is merged, as {}", ticket.made.join(", "))
        }
        Stand::Merged => "is merged".to_string(),
    };
    format!("{key} {}", what.replace('\n', " "))
}

/// The ticket's card, once it has a run and so a worktree.
fn card(ticket: &Ticket, stand: &Stand, seen: &Seen) -> Card {
    let title = ticket
        .input
        .lines()
        .map(|l| l.trim_start_matches('#').trim());
    let title = title.into_iter().find(|line| !line.is_empty());
    let title: String = title.unwrap_or_default().chars().take(CARD_TITLE).collect();
    let state = &seen.look.run;
    let (text, column) = match stand {
        Stand::Building => {
            let stages = state
                .current
                .iter()
                .map(|stage| match state.stage(stage).round {
                    0 | 1 => stage.clone(),
                    round => format!("{stage}, round {round}"),
                });
            let stages: Vec<String> = stages.collect();
            let doing = if ticket.refines {
                "writing tickets"
            } else {
                "building"
            };
            let text = match stages.is_empty() {
                true => doing.to_string(),
                false => format!("{doing}: {}", stages.join("; ")),
            };
            (text, Column::InProgress)
        }
        Stand::Asks(_) => ("waits for your answer".to_string(), Column::InProgress),
        Stand::Failed(why) => (format!("failed: {why}"), Column::InProgress),
        Stand::ToMerge { pull_request, .. } => {
            let what = match ticket.conflicts {
                true => "conflicts",
                false => "ready to merge",
            };
            let at = pull_request.as_ref().unwrap_or(&state.branch);
            (format!("{what}: {at}"), Column::InReview)
        }
        Stand::Closed => ("closed without a merge".to_string(), Column::InReview),
        Stand::Merged => ("merged".to_string(), Column::Completed),
        Stand::Waits(_) | Stand::Next | Stand::Paused => match &ticket.trouble {
            Some(why) => (format!("can't go on: {why}"), Column::InProgress),
            None => ("waits its turn".to_string(), Column::InProgress),
        },
    };
    Card {
        worktree: seen.store.worktree(),
        name: format!("{} {title}", ticket.key),
        text,
        column,
        unread: matches!(
            stand,
            Stand::Asks(_) | Stand::Failed(_) | Stand::ToMerge { .. }
        ),
        pull_request: match stand {
            Stand::ToMerge { pull_request, .. } => pull_request.clone(),
            _ => None,
        },
    }
}

fn stop(undo: bool) -> Result<u8, Fail> {
    let file = QueueFile::of(&product()?);
    file.stop(!undo)?;
    let worked = file.worked();
    println!(
        "{}",
        match (undo, worked) {
            (false, true) =>
                "nothing new starts; the queue ends when what has begun is finished or waits for you",
            (false, false) =>
                "nobody works through the queue now, and a service starts nothing new; `factory queue run` does",
            (true, true) => "the queue goes on with new tickets",
            (true, false) => NOBODY,
        }
    );
    Ok(0)
}

/// Hands a person's decisions over to the queue, or takes them back. Returns what holds now.
pub(crate) fn leave_alone(repo: &Path, alone: bool) -> Result<&'static str, String> {
    let file = QueueFile::of(repo);
    file.leave_alone(alone).map_err(|e| e.to_string())?;
    Ok(if alone {
        ALONE
    } else {
        "the queue asks you again"
    })
}

const ALONE: &str = "the queue decides by itself, until `factory queue alone --undo`; finished tickets go to a branch of their own, and merging that is yours";

fn service() -> Result<u8, Fail> {
    let program = runtime::this_program().map_err(|e| Fail::usage(e.to_string()))?;
    let shell = std::env::var("SHELL").unwrap_or_default();
    let known = shell.ends_with("/bash") || shell.ends_with("/zsh");
    let shell = if known { &shell } else { "/bin/bash" };
    let made = crate::service::service(System::here(), &product()?, &program, shell);
    let made = made.map_err(Fail::usage)?;
    print!("{}", made.file);
    // Apart, so that the file can be written with `>`.
    eprint!("{}", made.how);
    Ok(0)
}

/// How every ticket that is not merged stands, with its run.
pub(crate) fn standing(repo: &Path) -> Result<Vec<(Option<String>, String)>, Fail> {
    let queue = QueueFile::of(repo).read()?;
    let mut lines = Vec::new();
    for ticket in &queue.tickets {
        let seen = Seen::of(repo, ticket);
        let stand = stand_of(&queue, ticket, seen.as_ref());
        if stand != Stand::Merged {
            lines.push((ticket.run.clone(), line(ticket, &stand, seen.as_ref())));
        }
    }
    Ok(lines)
}

fn list() -> Result<u8, Fail> {
    let repo = product()?;
    let file = QueueFile::of(&repo);
    let queue = file.read()?;
    let mut out = String::new();
    let mut merged = 0;
    for ticket in &queue.tickets {
        let seen = Seen::of(&repo, ticket);
        let stand = stand_of(&queue, ticket, seen.as_ref());
        if stand == Stand::Merged {
            merged += 1;
            continue;
        }
        let _ = writeln!(out, "{}", line(ticket, &stand, seen.as_ref()));
    }
    if merged > 0 {
        let _ = writeln!(out, "{merged} merged");
    }
    if let Some(text) = to_merge(&repo, &queue) {
        let _ = writeln!(out, "{text}");
    }
    if queue.tickets.is_empty() {
        out.push_str("the queue is empty; `factory queue add` puts a ticket in\n");
    }
    print!("{}", printable(&out));
    if merged < queue.tickets.len() {
        match (file.worked(), file.stopping()) {
            _ if file.alone() && file.worked() && !file.stopping() => println!("{ALONE}"),
            (true, true) => println!("stopping: nothing new starts"),
            (true, false) => {}
            (false, _) => println!("{NOBODY}"),
        }
    }
    Ok(0)
}

/// What a person still has to merge themselves: the branch that gathers the tickets. By what this
/// clone knows, without asking `origin`.
fn to_merge(repo: &Path, queue: &Queue) -> Option<String> {
    let onto = queue.onto.as_ref()?;
    let gather = Gather::named(repo, &onto.branch).ok()?;
    let main = &onto.into;
    let known = format!("refs/remotes/origin/{main}");
    gather.open(repo, &known).ok()?.then(|| {
        format!(
            "`{0}` has merged tickets that `{main}` lacks; to put them in: git switch {main} && git pull && git merge {0} && git push",
            gather.branch
        )
    })
}

// ---- working through it

fn work(args: &RunArgs) -> Result<u8, Fail> {
    args.how.checked_limits(None)?;
    let repo = product()?;
    let file = QueueFile::of(&repo);
    let place = take_place(&file)?;
    if !args.unattended {
        file.stop(false)?;
    }
    let factory = args
        .factory
        .clone()
        .or_else(|| claude_code::recorded_factory_path(&repo))
        .ok_or_else(|| Fail::usage("give --factory or run `factory sync <factory>` first"))?;
    let isolation = args.isolation.resolve()?;
    if args.how.launcher.is_none() {
        // Said now, and not by every ticket's run.
        crate::run::sign_in(isolation.kind)?;
    }
    let program = runtime::this_program().map_err(|e| Fail::usage(e.to_string()))?;
    let mut runner = Runner {
        installed: installed(&program),
        renewed: None,
        program,
        isolation,
        github: GitPublisher::new(&repo),
        stop: on_ctrl_c()?,
        alerts: io::stdout().is_terminal(),
        args,
        repo,
        file,
        factory,
        upstream: None,
        gather: None,
        warned: None,
        latest: Err(String::new()),
        looked: None,
        drives: BTreeMap::new(),
        not_before: BTreeMap::new(),
        paused: None,
        stopping: false,
        said: BTreeMap::new(),
        asked: BTreeSet::new(),
        weighed: BTreeSet::new(),
        shown: false,
        board: Board::here(),
    };
    runner.choose()?;
    // What was merged before is no news.
    let queue = runner.file.read()?;
    for (ticket, stand, seen) in runner.stands(&queue) {
        if stand == Stand::Merged {
            let text = line(ticket, &stand, seen.as_ref());
            runner.said.insert(ticket.key.clone(), text);
        }
    }
    let code = runner.work();
    drop(place);
    code
}

/// Whether the queue merges the finished ticket itself. Not one with a pull request to another
/// branch, which a person has in hand; and written tickets only when a person approved them at a
/// gate, since every one of them is built as it is.
fn gathers(ticket: &Ticket, seen: &Seen, gather: &Gather, reviewed: bool) -> bool {
    let state = &seen.look.run;
    let elsewhere = reviewed && state.started_from.as_deref() != Some(&gather.branch);
    let approved = || {
        let mut items = state.items.iter();
        items.any(|item| item.kind == ItemKind::Gate && item.answer.is_some())
    };
    !elsewhere && (!ticket.refines || approved())
}

/// The one place for a runner. Another command only looks whether it is taken, for a moment.
fn take_place(file: &QueueFile) -> Result<File, Fail> {
    for _ in 0..10 {
        if let Some(place) = file.take()? {
            return Ok(place);
        }
        sleep(Duration::from_millis(50));
    }
    Err(Fail::usage(
        "another `factory queue run` works through this queue already",
    ))
}

/// Which program is in place: an update moves another file there.
fn installed(program: &Path) -> Option<(u64, u64, i64)> {
    let file = fs::metadata(program).ok()?;
    Some((file.ino(), file.len(), file.mtime()))
}

/// How often a ticket may have had a run before the queue leaves it to a person, though it was left
/// alone: one that was thought through twice and still doesn't work out only costs money.
const RUNS_ALONE: usize = 4;
/// What a stuck run hears first. Often what it lacked was put there since.
const LOOK_AGAIN: &str = "No person looked at this. Read what failed, and every open thread that asks a person for something: it may be there by now, so look for it again before you say it is missing. Otherwise choose the simplest way that keeps the ticket's examples.";
/// For a question whose worker had no answer to suggest.
const DECIDE: &str = "Nobody is there to ask. Take what is easiest to change later, and write down in the ticket what you chose and why.";

/// What the queue answers for the person who left it alone, with its notes. A gate gets the first of
/// its answers, which is the one that goes on; its checks have passed. A stuck run gets one more
/// try and then ends, which has its ticket thought through again.
fn decision<'i>(
    ticket: &Ticket,
    item: &'i Item,
    all: &[Item],
) -> Option<(&'i str, Option<&'static str>)> {
    if ticket.earlier.len() >= RUNS_ALONE {
        return None;
    }
    Some(match item.kind {
        ItemKind::Question => (DECIDE, None),
        ItemKind::Gate => (item.answers.first()?, None),
        ItemKind::Escalation => {
            let before = |other: &&Item| {
                other.kind == ItemKind::Escalation
                    && other.answer.as_ref().is_some_and(|answer| answer.taken)
            };
            match all.iter().find(before) {
                None => ("rework", Some(LOOK_AGAIN)),
                Some(_) => ("stop", None),
            }
        }
    })
}

struct Runner<'a> {
    args: &'a RunArgs,
    /// This program, and which one was there at the start.
    program: PathBuf,
    installed: Option<(u64, u64, i64)>,
    /// Another one that was there at the last look.
    renewed: Option<(u64, u64, i64)>,
    repo: PathBuf,
    file: QueueFile,
    factory: PathBuf,
    isolation: Isolation,
    github: GitPublisher,
    stop: Arc<AtomicBool>,
    alerts: bool,
    /// Known once `origin` could be asked.
    upstream: Option<Upstream>,
    /// The branch that finished tickets are merged into, when a person doesn't merge each.
    gather: Option<Gather>,
    /// What was last said to be wrong with it.
    warned: Option<String>,
    /// The latest commit a ticket starts from, or why nothing can start.
    latest: Result<String, String>,
    looked: Option<Instant>,
    /// By ticket, the drivers this process started.
    drives: BTreeMap<String, Child>,
    /// By ticket, when to try again what went wrong.
    not_before: BTreeMap<String, Instant>,
    /// The provider ended a run: nothing goes on until then.
    paused: Option<Instant>,
    /// A person asked that nothing new starts.
    stopping: bool,
    /// What was last printed, by ticket.
    said: BTreeMap<String, String>,
    asked: BTreeSet<String>,
    /// The tickets of which is known whether they are to be refined, at the latest commit.
    weighed: BTreeSet<String>,
    /// How the tickets stood at the start was printed.
    shown: bool,
    /// The tickets' cards, in a terminal of Orca.
    board: Option<Board>,
}

impl Runner<'_> {
    fn work(&mut self) -> Result<u8, Fail> {
        loop {
            if self.stop.load(Ordering::SeqCst) {
                self.end_drives();
                eprintln!("factory queue: stopped; `factory queue run` goes on where it was");
                return Ok(3);
            }
            self.reap()?;
            let stopping = self.file.stopping();
            if !stopping {
                self.renew();
            }
            if stopping && !self.stopping {
                println!("stopping: what has begun is finished, and nothing new starts");
            }
            self.stopping = stopping;
            if self.looked.is_none_or(|at| at.elapsed() >= REMOTE_EVERY) {
                self.look_upstream()?;
            }
            self.split()?;
            self.weigh()?;
            let queue = self.file.read()?;
            self.answer_open(&queue)?;
            let stands = self.stands(&queue);
            self.report(&stands);
            if self.paused.is_some_and(|until| Instant::now() >= until) {
                self.paused = None;
            }
            let mut steps = self.steps(&stands);
            if self.stopping {
                steps.retain(|step| matches!(step, Step::GoOn(_)));
                // A driver that outlived an earlier queue is not in `drives`.
                let building = stands.iter().any(|(_, s, _)| *s == Stand::Building);
                if steps.is_empty() && !building && self.paused.is_none() {
                    println!("the queue has stopped; `factory queue run` goes on where it was");
                    return Ok(0);
                }
            }
            if steps.is_empty() && self.args.no_wait && self.drives.is_empty() {
                return self.verdict(&stands);
            }
            for step in steps {
                match step {
                    Step::Start(key) => self.start(&queue, &key)?,
                    Step::GoOn(key) => self.go_on(&queue, &key)?,
                }
            }
            self.nap();
        }
    }

    /// After an update, goes on as the new program, in this process. Drivers are the new one from
    /// then on, and this one can't read what they write if that changed: it took a run for gone.
    /// The drivers that run stay, and are seen by their lock. Returns when nothing changed, or the
    /// new one does not work.
    fn renew(&mut self) {
        let now = installed(&self.program);
        if now.is_none() || now == self.installed {
            return;
        }
        // One that is still being written is another one at the next look.
        if now != self.renewed {
            self.renewed = now;
            return;
        }
        self.installed = now;
        let mut works = Command::new(&self.program);
        let works = works.arg("--version").stdout(Stdio::null()).status();
        if !works.is_ok_and(|status| status.success()) {
            println!("the factory was updated, but the new one does not start: going on as before");
            return;
        }
        println!("the factory was updated: the queue goes on as the new one");
        let _ = io::stdout().flush();
        let error = Command::new(&self.program)
            .args(std::env::args_os().skip(1))
            .exec();
        println!("it can't be started, going on as before: {error}");
    }

    /// Shorter than a poll when a driver ends or Ctrl-C comes.
    fn nap(&mut self) {
        let since = Instant::now();
        while since.elapsed() < POLL && !self.stop.load(Ordering::SeqCst) {
            sleep(Duration::from_millis(50));
        }
    }

    fn stands<'q>(&self, queue: &'q Queue) -> Vec<(&'q Ticket, Stand, Option<Seen>)> {
        let mut all = Vec::new();
        for ticket in &queue.tickets {
            let seen = Seen::of(&self.repo, ticket);
            let mut stand = stand_of(queue, ticket, seen.as_ref());
            // Its driver has the lock in a moment, or has just given it back.
            if self.drives.contains_key(&ticket.key) {
                stand = Stand::Building;
            }
            all.push((ticket, stand, seen));
        }
        all
    }

    fn steps(&self, stands: &[(&Ticket, Stand, Option<Seen>)]) -> Vec<Step> {
        if self.paused.is_some() {
            return Vec::new();
        }
        let now = Instant::now();
        let held = |key: &str| self.not_before.get(key).is_some_and(|until| now < *until);
        let ready: Vec<(&Ticket, &Stand)> = stands
            .iter()
            .filter(|(ticket, stand, _)| *stand == Stand::Building || !held(&ticket.key))
            // Without the latest commit nothing starts; what runs goes on.
            .filter(|(_, stand, _)| *stand != Stand::Next || self.latest.is_ok())
            .map(|(ticket, stand, _)| (*ticket, stand))
            .collect();
        runtime::steps(&ready, usize::from(self.args.parallel))
    }

    /// The exit code when nothing goes on without a person.
    fn verdict(&self, stands: &[(&Ticket, Stand, Option<Seen>)]) -> Result<u8, Fail> {
        if self.paused.is_some() {
            return Ok(3);
        }
        if let Err(why) = &self.latest {
            return Err(Fail::usage(why.clone()));
        }
        let any = |wanted: fn(&Ticket, &Stand) -> bool| {
            stands
                .iter()
                .any(|(ticket, stand, _)| wanted(ticket, stand))
        };
        Ok(if any(|_, stand| matches!(stand, Stand::Asks(_))) {
            4
        } else if any(|ticket, stand| match stand {
            Stand::Failed(_) => true,
            Stand::Next | Stand::Paused => ticket.trouble.is_some(),
            _ => false,
        }) {
            1
        } else {
            0
        })
    }

    /// Prints what changed.
    fn report(&mut self, stands: &[(&Ticket, Stand, Option<Seen>)]) {
        let first = !std::mem::replace(&mut self.shown, true);
        let mut news = Vec::new();
        for (ticket, stand, seen) in stands {
            let text = line(ticket, stand, seen.as_ref());
            // One that can go on does so in a moment, or waits for no more than a place.
            let passing = *stand == Stand::Paused && ticket.trouble.is_none();
            // One that was merged before this runner came has had its last card.
            let past = *stand == Stand::Merged && self.said.get(&ticket.key) == Some(&text);
            if let (Some(board), Some(seen)) = (&mut self.board, seen)
                && !passing
                && !past
            {
                board.show(&ticket.key, card(ticket, stand, seen));
            }
            if !passing && self.said.get(&ticket.key) != Some(&text) {
                self.said.insert(ticket.key.clone(), text.clone());
                println!("{}", printable(&text));
                let for_a_person = matches!(
                    stand,
                    Stand::Asks(_) | Stand::Failed(_) | Stand::ToMerge { .. }
                );
                if for_a_person && !first {
                    news.push(text);
                }
            }
            // Also while another stage of the run still works.
            for item in seen.iter().flat_map(|seen| &seen.look.open) {
                if self.asked.insert(item.id.clone()) {
                    print!(
                        "{}{}",
                        printable(&show_item_short(item)),
                        how_to_answer(item)
                    );
                }
            }
        }
        if self.alerts && !news.is_empty() {
            print!("\x07");
            for text in &news {
                notify(text);
            }
        }
        let _ = io::stdout().flush();
    }

    /// What became of the drivers that ended.
    fn reap(&mut self) -> Result<(), Fail> {
        let mut ended = Vec::new();
        for (key, child) in &mut self.drives {
            if let Some(status) = child.try_wait().map_err(|e| Fail::usage(e.to_string()))? {
                ended.push((key.clone(), status.code()));
            }
        }
        if self.gather.is_some() && !ended.is_empty() {
            // The next ticket needn't wait a minute for the merge.
            self.looked = None;
        }
        for (key, code) in ended {
            self.drives.remove(&key);
            let queue = self.file.read()?;
            let Some(ticket) = queue.ticket(&key) else {
                continue;
            };
            let seen = Seen::of(&self.repo, ticket);
            let open = stand_of(&queue, ticket, seen.as_ref()) == Stand::Paused;
            match (code, seen) {
                // It says nothing about the other tickets, which go on.
                (Some(3), Some(seen)) if open && seen.look.run.held.is_some() => {
                    let why = seen.look.run.held.clone().unwrap_or_default();
                    self.trouble(&key, &why, PAUSE)?;
                }
                (Some(3), Some(seen)) if open => {
                    println!(
                        "{key} was interrupted{}; the queue goes on in {} minutes",
                        printable(&unserved(&seen.look.run)),
                        PAUSE.as_secs() / 60
                    );
                    self.paused = Some(Instant::now() + PAUSE);
                }
                // It ended for an answer that has come since, or did its work.
                (Some(4), _) | (_, None) => {}
                (_, Some(seen)) if open => {
                    let log = fs::read_to_string(seen.store.dir().join(DRIVE_LOG));
                    let log = log.unwrap_or_default();
                    let last = log.lines().rev().find(|line| !line.trim().is_empty());
                    self.trouble(&key, last.unwrap_or("its driver ended"), PAUSE)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Remembers why a ticket can't go on, and when to try again.
    fn trouble(&mut self, key: &str, why: &str, wait: Duration) -> Result<(), Fail> {
        self.not_before
            .insert(key.to_string(), Instant::now() + wait);
        self.with(key, |ticket| ticket.trouble = Some(why.to_string()))
    }

    fn with(&self, key: &str, change: impl FnOnce(&mut Ticket)) -> Result<(), Fail> {
        // One that was taken out meanwhile needs no change.
        self.file.change(|queue| {
            if let Some(ticket) = queue.ticket_mut(key) {
                change(ticket);
            }
            Ok(())
        })?;
        Ok(())
    }

    /// Profile §17: a ticket that ran past the time limit is too big, and is split. One whose
    /// solution did not work out is thought through again.
    fn split(&mut self) -> Result<(), Fail> {
        let queue = self.file.read()?;
        for ticket in &queue.tickets {
            let key = &ticket.key;
            if ticket.end.is_some() || self.drives.contains_key(key) {
                continue;
            }
            let seen = Seen::of(&self.repo, ticket);
            let Some(run) = seen.map(|seen| seen.look.run) else {
                continue;
            };
            if let Some(stage) = run.outgrown {
                self.file.change(|queue| queue.split(key, &stage))?;
            } else if let Some(wrong) = run.rethink {
                self.file.change(|queue| queue.rethink(key, &wrong))?;
            }
        }
        Ok(())
    }

    /// Answers a run's questions with what their worker would take, so that nobody waits for a
    /// person who would say yes. The gate after it shows them. What has no suggestion waits, unless
    /// a person left the queue alone. While stopping, what waits is left as it is.
    fn answer_open(&self, queue: &Queue) -> Result<(), Fail> {
        if self.stopping {
            return Ok(());
        }
        // Only with a branch in between: what is in the default branch is a person's.
        let alone = self.file.alone() && self.gather.is_some();
        for ticket in &queue.tickets {
            let Some(seen) = Seen::of(&self.repo, ticket).filter(|_| ticket.end.is_none()) else {
                continue;
            };
            for item in &seen.look.open {
                let suggested = item
                    .suggested
                    .as_deref()
                    .filter(|_| alone || !self.args.ask);
                let given = match suggested {
                    Some(suggested) => Some((suggested, Some(items::SUGGESTED))),
                    None if alone => decision(ticket, item, &seen.look.run.items),
                    None => None,
                };
                let Some((answer, notes)) = given else {
                    continue;
                };
                match runtime::answer(&seen.store, &item.id, answer, notes, &AnswerSource::Queue) {
                    Ok(()) => println!(
                        "{}: the queue answered {} itself: {}",
                        ticket.key,
                        item.id,
                        printable(answer)
                    ),
                    // A person was just before it.
                    Err(runtime::Error::Refused(_)) => {}
                    Err(error) => return Err(error.into()),
                }
            }
        }
        Ok(())
    }

    /// Finds out which of the new tickets are to be refined first: all but those the product has
    /// merged as its own, and that fit. Only those were held against its decisions, and approved.
    /// Those are read as they are now. A factory that can't be read is said when a ticket starts.
    fn weigh(&mut self) -> Result<(), Fail> {
        let queue = self.file.read()?;
        let new: Vec<&Ticket> = queue
            .tickets
            .iter()
            .filter(|t| t.run.is_none() && !self.weighed.contains(&t.key))
            .collect();
        let Ok(commit) = self.latest.clone() else {
            return Ok(());
        };
        if new.is_empty() {
            return Ok(());
        }
        let Some(factory) = profile::load(&self.factory).factory else {
            return Ok(());
        };
        for ticket in new {
            self.weighed.insert(ticket.key.clone());
            let own = match (&factory.tickets, &ticket.input_file) {
                (Some(tickets), Some(path)) if profile::matches(&tickets.files, path) => {
                    runtime::files_at(&self.repo, &commit, &[path])
                        .map_err(|e| Fail::usage(e.to_string()))?
                        .pop()
                        .map(|(_, bytes)| String::from_utf8_lossy(&bytes).into_owned())
                }
                _ => None,
            };
            let refines = match &own {
                Some(text) => runtime::needs_refining(&factory, text),
                None => factory.tickets.is_some(),
            };
            self.with(&ticket.key, |ticket| {
                ticket.refines =
                    refines || ticket.outgrew.is_some() || ticket.rethink.is_some() || ticket.split;
                if let Some(text) = own {
                    ticket.input = text;
                }
            })?;
        }
        Ok(())
    }

    // ---- the runs

    fn start(&mut self, queue: &Queue, key: &str) -> Result<(), Fail> {
        // A merge since the last look counts: the ticket starts from the latest there is.
        self.fetch(true);
        let (Some(ticket), Ok(commit), Some(upstream)) =
            (queue.ticket(key), &self.latest, &self.upstream)
        else {
            return Ok(());
        };
        let branch = self.gather.as_ref().map_or(&upstream.branch, |g| &g.branch);
        let at = (commit.as_str(), branch.as_str());
        if ticket.starting.is_none() {
            let runs = crate::items::runs(&self.repo).into_iter();
            let newest = runs.map(|(id, _)| id).max().unwrap_or_default();
            self.with(key, |ticket| ticket.starting = Some(newest))?;
        }
        match self.create(ticket, at) {
            Ok(run) => {
                self.with(key, |ticket| {
                    ticket.starting = None;
                    ticket.run = Some(run);
                    ticket.trouble = None;
                })?;
                self.drive(key)
            }
            Err(Fail(_, why)) => {
                self.with(key, |ticket| ticket.starting = None)?;
                self.trouble(key, &why, REMOTE_EVERY)
            }
        }
    }

    /// Creates the ticket's run; its id.
    fn create(&self, ticket: &Ticket, at: (&str, &str)) -> Result<String, Fail> {
        let dir = fs::canonicalize(&self.factory)
            .map_err(|e| Fail::usage(format!("{}: {e}", self.factory.display())))?;
        let factory: Factory = load(&dir, 1)?;
        let refines = ticket.refines;
        let (key, text) = (&ticket.key, &ticket.input);
        // A run without a ticket key is named by its first line.
        let input = if refines && !text.contains(key) && !key.starts_with("idea-") {
            let text = text.trim_start().trim_start_matches('#').trim_start();
            format!("{key}: {text}")
        } else {
            text.clone()
        };
        let input = match (&ticket.outgrew, ticket.earlier.last()) {
            (Some(stage), Some(run)) if refines => format!(
                "{}\n\n---\n\nThis is ticket {key}. Building it ran past the time limit in `{stage}`, so \
                 it is too big for one run: split it into as few tickets as will each fit well \
                 within that limit, the first under the key {key}. Every ticket is built, checked \
                 and reviewed on its own, so keep together what works on the same part of the \
                 product: a split into two to four is usual. What was built is not merged; it is on the branch \
                 `factory/{run}`.\n",
                input.trim_end()
            ),
            (None, Some(run)) if refines && ticket.rethink.is_some() => format!(
                "{}\n\n---\n\nThis is ticket {key}. It was built and did not work out, so its solution is \
                 too complex or doesn't fit what it has to do. Think it through again: find what \
                 the findings below have in common, choose another or a simpler solution instead \
                 of adding a rule per finding, and write the ticket anew under the key {key}, \
                 with a proposed ADR for a decision that changes. Say in your summary what went \
                 wrong and what is different now. What was built is not merged; it is on the \
                 branch `factory/{run}`.\n\n## What went wrong\n\n{}\n",
                input.trim_end(),
                ticket.rethink.as_deref().unwrap_or_default().trim_end()
            ),
            _ if refines && ticket.split => format!(
                "{}\n\n---\n\nThis is ticket {key}. A person judged it too big for one run: split it \
                 into as few tickets as will each fit well within one, the first under the key \
                 {key}. Every ticket is built, checked and reviewed on its own, so keep together \
                 what works on the same part of the product: a split into two to four is usual.\n",
                input.trim_end()
            ),
            _ => input,
        };
        let named = (!refines).then_some(key.as_str());
        if let Some(run) = self.left_behind(ticket, named, &input) {
            return Ok(run);
        }
        let (run, _) = create_run(
            &self.repo,
            &Starting {
                factory_dir: &dir,
                factory: &factory,
                input: &input,
                input_file: ticket.input_file.as_deref(),
                ticket: named,
                entry: None,
                isolation: &self.isolation,
                again: None,
                at: Some(at),
            },
        )?;
        Ok(run)
    }

    /// The run that a queue created for the ticket and was killed before it could note: a second one
    /// for the same ticket would be refused. One that a person started by hand is theirs.
    fn left_behind(&self, ticket: &Ticket, named: Option<&str>, input: &str) -> Option<String> {
        let before = ticket.starting.as_ref()?;
        let runs = crate::items::runs(&self.repo).into_iter();
        let mut new = runs.filter(|(id, _)| id > before);
        let mine = new.find(|(_, store)| {
            store.state().is_ok_and(|state| {
                state.ticket.as_deref() == named
                    && state.input.trim() == input.trim()
                    && !state.status.finished()
                    && state.again.is_none()
            })
        });
        mine.map(|(id, _)| id)
    }

    fn go_on(&mut self, queue: &Queue, key: &str) -> Result<(), Fail> {
        if queue.ticket(key).is_some_and(|t| t.trouble.is_some()) {
            self.with(key, |ticket| ticket.trouble = None)?;
        }
        self.drive(key)
    }

    /// Starts a driver for the ticket's run: a process of its own, as in a terminal of its own.
    fn drive(&mut self, key: &str) -> Result<(), Fail> {
        let queue = self.file.read()?;
        let Some(seen) = queue.ticket(key).and_then(|t| Seen::of(&self.repo, t)) else {
            return Ok(());
        };
        let state = &seen.look.run;
        let command = match state.status {
            Status::Created => "drive",
            _ => "resume",
        };
        let started = || -> io::Result<Child> {
            let log = seen.store.dir().join(DRIVE_LOG);
            let log = File::options().create(true).append(true).open(log)?;
            runtime::spawn_group(
                Command::new(runtime::this_program()?)
                    .current_dir(&self.repo)
                    .args(["run", command, &state.id, "--no-wait"])
                    .args(self.args.how.as_options())
                    .stdin(Stdio::null())
                    .stdout(log.try_clone()?)
                    .stderr(log),
            )
        };
        match started() {
            Ok(child) => {
                self.drives.insert(key.to_string(), child);
                Ok(())
            }
            Err(error) => {
                let why = format!("its driver could not be started: {error}");
                self.trouble(key, &why, PAUSE)
            }
        }
    }

    /// Passes Ctrl-C on, and waits: each driver ends its workers and leaves its run to go on.
    fn end_drives(&mut self) {
        let mut inherited = self.inherited();
        for pid in self.drives.values().map(Child::id).chain(inherited.clone()) {
            let _ = runtime::interrupt(pid);
        }
        for child in self.drives.values_mut() {
            let _ = child.wait();
        }
        while !inherited.is_empty() {
            sleep(Duration::from_millis(50));
            inherited = self.inherited();
        }
    }

    /// The drivers this process started before it went on as another program.
    fn inherited(&self) -> Vec<u32> {
        let queue = self.file.read().unwrap_or_default();
        let others = queue.tickets.iter();
        let others = others.filter(|ticket| !self.drives.contains_key(&ticket.key));
        others
            .filter_map(|ticket| match Seen::of(&self.repo, ticket)?.driver {
                DriverLock::Held(pid) => Some(pid),
                _ => None,
            })
            .filter(|pid| PsProcesses.parent(*pid).ok().flatten() == Some(std::process::id()))
            .collect()
    }

    // ---- origin

    /// Whether the tickets are gathered on a branch, and on which. One that still holds work which
    /// nobody merged is kept, whatever else is asked: what is built on it isn't anywhere else.
    fn choose(&mut self) -> Result<(), Fail> {
        let said = |e: runtime::SeamError| Fail::usage(e.to_string());
        let named = |name: &str| Gather::named(&self.repo, name).map_err(said);
        let asked = self.args.onto.as_deref().map(named).transpose()?;
        let known = self.file.read()?.onto;
        let before = known.as_ref().map(|onto| named(&onto.branch));
        let before = before.transpose()?;
        let upstream = Upstream::of(&self.repo);
        let open = match &before {
            // Without `origin` to compare with it is taken to be open.
            Some(gather) => upstream
                .as_ref()
                .map_err(|e| e.to_string().into())
                .and_then(|upstream| upstream.latest(&self.repo))
                .and_then(|main| gather.open(&self.repo, &main))
                .unwrap_or(true),
            None => false,
        };
        let mut why = String::new();
        self.gather = match (asked, before) {
            (Some(asked), Some(before)) if open && asked != before => {
                return Err(Fail(
                    1,
                    format!(
                        "`{}` still has tickets that are not in the default branch: merge that one first, or go on with it",
                        before.branch
                    ),
                ));
            }
            (Some(asked), _) => Some(asked),
            (None, Some(before)) if open => Some(before),
            _ if upstream.as_ref().is_ok_and(|upstream| !upstream.remote) => None,
            _ => match self.github.unusable() {
                Some(cause) => {
                    why = format!(", since no pull request can be opened from here ({cause})");
                    Some(named(GATHER)?)
                }
                None => None,
            },
        };
        let into = match (upstream, known) {
            (Ok(upstream), _) => upstream.branch,
            (Err(_), Some(onto)) => onto.into,
            (Err(_), None) => runtime::default_branch(&self.repo).unwrap_or_default(),
        };
        let onto = self.gather.as_ref().map(|gather| Onto {
            branch: gather.branch.clone(),
            into,
        });
        if let Some(Onto { branch, .. }) = &onto {
            println!(
                "{}",
                printable(&format!(
                    "finished tickets are merged into `{branch}`{why}; you merge that branch"
                ))
            );
        }
        self.file.change(|queue| {
            queue.onto = onto;
            Ok(())
        })?;
        Ok(())
    }

    /// `starting`: a ticket starts from it now.
    fn fetch(&mut self, starting: bool) {
        let mut trouble = None;
        let mut latest = || -> runtime::SeamResult<(Upstream, String)> {
            let upstream = match &self.upstream {
                Some(upstream) => upstream.clone(),
                None => Upstream::of(&self.repo)?,
            };
            let mut commit = upstream.latest(&self.repo)?;
            if let Some(gather) = &self.gather {
                let gathered = gather.refresh(&self.repo, &upstream, &commit, starting)?;
                commit = gathered.commit;
                trouble = gathered.trouble;
            }
            Ok((upstream, commit))
        };
        let before = self.latest.as_ref().err().cloned();
        let latest = latest();
        if trouble != self.warned {
            if let Some(trouble) = &trouble {
                eprintln!("factory queue: {}", printable(trouble));
            }
            self.warned = trouble;
        }
        match latest {
            Ok((upstream, commit)) => {
                self.upstream = Some(upstream);
                if self.latest.as_ref() != Ok(&commit) {
                    self.weighed.clear();
                }
                self.latest = Ok(commit);
            }
            Err(error) => {
                let why = format!("no new ticket can start: {error}");
                if before.as_ref() != Some(&why) {
                    eprintln!("factory queue: {}", printable(&why));
                }
                self.latest = Err(why);
            }
        }
    }

    /// What became of every pull request.
    fn look_upstream(&mut self) -> Result<(), Fail> {
        self.looked = Some(Instant::now());
        self.fetch(false);
        let queue = self.file.read()?;
        for ticket in &queue.tickets {
            if ticket.end == Some(End::Merged) {
                continue;
            }
            // Also one that was closed: it may have been opened again.
            let open = Ticket {
                end: None,
                ..ticket.clone()
            };
            let Some(seen) = Seen::of(&self.repo, ticket) else {
                continue;
            };
            if let Stand::ToMerge { pull_request, .. } = stand_of(&queue, &open, Some(&seen))
                && let Err(why) = self.settle(ticket, &seen, pull_request.as_deref())
            {
                eprintln!("factory queue: {}: {}", ticket.key, printable(&why));
            }
        }
        Ok(())
    }

    fn settle(&mut self, ticket: &Ticket, seen: &Seen, url: Option<&str>) -> Result<(), String> {
        let Ok(commit) = self.latest.clone() else {
            return Ok(());
        };
        let text = |e: runtime::SeamError| e.to_string();
        let said = |Fail(_, why): Fail| why;
        let Some(head) = seen.look.run.head.as_deref() else {
            return Ok(());
        };
        if runtime::holds(&self.repo, &commit, head).map_err(text)? {
            return self.merged(ticket, seen, &commit);
        }
        let mut theirs = false;
        // A pull request that can't be looked at from here is no reason not to gather its branch.
        let pull = url.map(|url| self.github.pull(url)).transpose();
        let pull = match self.gather {
            Some(_) => pull.unwrap_or_default(),
            None => pull?,
        };
        let reviewed = pull.is_some();
        if let Some(pull) = pull {
            if pull.merged {
                // Merged since the fetch, or squashed into a commit of its own.
                self.fetch(false);
                let commit = self.latest.clone()?;
                return self.merged(ticket, seen, &commit);
            }
            let end = (!pull.open).then_some(End::Closed);
            if ticket.end != end {
                self.with(&ticket.key, |t| t.end = end).map_err(said)?;
            }
            if end.is_some() {
                return Ok(());
            }
            theirs = pull.head != head;
        }
        let conflicts = !theirs && runtime::conflicts(&self.repo, &commit, head).map_err(text)?;
        // Once it is known to be a person's, it is not tried again every minute.
        if conflicts && !ticket.conflicts {
            match self.send_back(ticket, seen, &commit) {
                Ok(()) => return Ok(()),
                Err(why) => eprintln!(
                    "factory queue: {} conflicts, and its run can't solve that: {}",
                    ticket.key,
                    printable(&why)
                ),
            }
        }
        if let Some(gather) = self.gather.clone()
            && !conflicts
            && !theirs
            && gathers(ticket, seen, &gather, reviewed)
        {
            let what = format!("Merge {} (run {})", ticket.key, seen.look.run.id);
            let merged = gather.merge(&self.repo, &commit, head, &what);
            let commit = merged.map_err(text)?;
            self.latest = Ok(commit.clone());
            self.weighed.clear();
            self.merged(ticket, seen, &commit)?;
            // Pushes it.
            self.fetch(false);
            return Ok(());
        }
        if conflicts != ticket.conflicts {
            self.with(&ticket.key, |t| t.conflicts = conflicts)
                .map_err(said)?;
        }
        Ok(())
    }

    /// Has the ticket's run solve what conflicts, as a new round of the stage that wrote it.
    fn send_back(&self, ticket: &Ticket, seen: &Seen, commit: &str) -> Result<(), String> {
        let state = &seen.look.run;
        let factory = run_factory(&seen.store, state)?;
        let how = &self.args.how;
        let rules = write_rules(&self.repo, how, &factory, &seen.store, state);
        let rules = rules.map_err(|Fail(_, why)| why)?;
        let main = self.upstream.as_ref().map_or("", |u| u.branch.as_str());
        let branch = self.gather.as_ref().map_or(main, |g| g.branch.as_str());
        let conflict = runtime::send_back(
            &seen.store,
            &self.repo,
            &factory,
            rules.as_ref(),
            Moved { branch, commit },
            &PsProcesses,
            &SystemClock,
        );
        let conflict = conflict.map_err(|e| e.to_string())?;
        println!(
            "{}",
            printable(&format!(
                "{} goes back to `{}`, since `{branch}` changed the same code: {}",
                ticket.key,
                conflict.stage,
                conflict.paths.join(", ")
            ))
        );
        Ok(())
    }

    /// The ticket is in. One that was refined gives its place to the tickets it was made into.
    fn merged(&self, ticket: &Ticket, seen: &Seen, commit: &str) -> Result<(), String> {
        let written = match ticket.refines {
            true => self.written(seen, commit)?,
            false => Vec::new(),
        };
        let changed = self.file.change(|queue| {
            if let Some(ticket) = queue.ticket_mut(&ticket.key) {
                ticket.end = Some(End::Merged);
                ticket.conflicts = false;
            }
            queue.made(&ticket.key, written);
            Ok(())
        });
        changed.map_err(|e| e.to_string())
    }

    /// The ticket files the run wrote, as they were merged.
    fn written(&self, seen: &Seen, commit: &str) -> Result<Vec<Ticket>, String> {
        let state = &seen.look.run;
        let factory = run_factory(&seen.store, state)?;
        let (Some(tickets), Some(base), Some(head)) = (&factory.tickets, &state.base, &state.head)
        else {
            return Ok(Vec::new());
        };
        let mut written = Vec::new();
        for path in runtime::changed(&self.repo, base, head).map_err(|e| e.to_string())? {
            if !profile::matches(&tickets.files, &path) {
                continue;
            }
            let files = runtime::files_at(&self.repo, commit, &[&path]);
            for (path, bytes) in files.map_err(|e| e.to_string())? {
                let key = Path::new(&path).file_stem().unwrap_or_default();
                written.push(Ticket {
                    key: key.to_string_lossy().into_owned(),
                    input: String::from_utf8_lossy(&bytes).into_owned(),
                    input_file: Some(path),
                    ..Ticket::default()
                });
            }
        }
        Ok(written)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: ItemKind, answers: &[&str]) -> Item {
        Item {
            id: "r.1".into(),
            kind,
            stage: Some("ticket".into()),
            round: 1,
            launch: 1,
            gate: None,
            prompt: String::new(),
            answers: answers.iter().map(ToString::to_string).collect(),
            suggested: None,
            evidence: String::new(),
            answer: None,
        }
    }

    #[test]
    fn a_stuck_run_gets_one_more_try_and_a_ticket_not_more_runs_than_help() {
        let stuck = item(ItemKind::Escalation, &["continue", "rework", "stop"]);
        let gate = item(ItemKind::Gate, &["approved", "revise"]);
        let mut ticket = Ticket::default();
        let decided = |ticket: &Ticket, item: &Item, before: &[Item]| {
            decision(ticket, item, before).map(|(answer, _)| answer.to_string())
        };
        assert_eq!(decided(&ticket, &gate, &[]).unwrap(), "approved");
        assert_eq!(decided(&ticket, &stuck, &[]).unwrap(), "rework");

        // What a person answered before is not its own try.
        let mut before = stuck.clone();
        let mut answer = runtime::Answer {
            answer: "continue".into(),
            notes: None,
            taken: false,
        };
        before.answer = Some(answer.clone());
        assert_eq!(
            decided(&ticket, &stuck, &[before.clone()]).unwrap(),
            "rework"
        );
        answer.taken = true;
        before.answer = Some(answer);
        assert_eq!(decided(&ticket, &stuck, &[before]).unwrap(), "stop");

        ticket.earlier = vec![String::new(); RUNS_ALONE];
        assert_eq!(decided(&ticket, &gate, &[]), None);
    }
}

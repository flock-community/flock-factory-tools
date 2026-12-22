//! `factory watch`: follows runs from their files (DESIGN §3), for a person in a terminal or,
//! with `--until-waiting`, for the control room's session. It drives and answers nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, IsTerminal, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::thread::{self, sleep};
use std::time::Duration;

use clap::Args;
use runtime::{DriverLock, Item, Look, PsProcesses, Status, Store};

use crate::ask;
use crate::items;
use crate::run::{Fail, describe_in, go_on, headline, product, resolve, show_item};

const POLL: Duration = Duration::from_secs(1);
/// Looks per look at the process table, which starts a program.
const DRIVER_EVERY: u64 = 5;
/// Characters of a question in a notification.
const NOTICE_CHARS: usize = 120;

const DONE: u8 = 0;
const FAILED: u8 = 1;
const NO_DRIVER: u8 = 3;
const WAITING: u8 = 4;

#[derive(Args, Debug)]
pub struct WatchArgs {
    /// The run [default: every unfinished run here].
    run: Option<String>,
    /// Print nothing until something waits for a person, a run ends or its driver is gone; then
    /// print that and exit.
    #[arg(long)]
    until_waiting: bool,
    /// An item the person put off: it is not waited at.
    #[arg(long, value_name = "ID", num_args = 1.., requires = "until_waiting")]
    skip: Vec<String>,
}

pub fn run(args: &WatchArgs) -> ExitCode {
    match watch(args) {
        Ok(code) => ExitCode::from(code),
        Err(Fail(code, message)) => {
            eprintln!("factory watch: {message}");
            ExitCode::from(code)
        }
    }
}

/// The command that watches `run` for an agent, past what the person put off.
pub fn command(run: &str, skip: &BTreeSet<String>) -> String {
    let mut command = format!("factory watch {run} --until-waiting");
    if !skip.is_empty() {
        command.push_str(" --skip");
    }
    for id in skip {
        command.push(' ');
        command.push_str(id);
    }
    command
}

fn watch(args: &WatchArgs) -> Result<u8, Fail> {
    // Inside a confinement the walk up the parent processes ends before the driver.
    let worker = std::env::var_os(runtime::CONFINED).is_some()
        || crate::review::calling_worker(false)
            .map_err(Fail::usage)?
            .is_some();
    if worker {
        return Err(Fail::usage(
            "refused: this runs inside a worker, whose run is not its to watch",
        ));
    }
    let repo = product()?;
    let named = match &args.run {
        Some(run) => Some(resolve(&repo, Some(run.clone()))?),
        None => None,
    };
    let mut runs = Runs {
        repo,
        named,
        over: BTreeSet::new(),
        tick: 0,
    };
    if args.until_waiting {
        until_waiting(&mut runs, &args.skip.iter().cloned().collect())
    } else {
        follow(&mut runs)
    }
}

/// The runs a watch follows: the named one, or every run that was unfinished at the first look
/// or is new since.
struct Runs {
    repo: PathBuf,
    named: Option<Store>,
    /// Runs that ended; nothing more comes from them.
    over: BTreeSet<String>,
    tick: u64,
}

/// One run at one look.
struct Seen {
    store: Store,
    look: Look,
    /// Known at every [`DRIVER_EVERY`]th look only.
    driver: Option<DriverLock>,
}

impl Seen {
    fn id(&self) -> &str {
        &self.look.run.id
    }

    /// The run is over and its driver has nothing left to do for it: a done run is still to be
    /// published, which is what the person hears about.
    fn ended(&self) -> bool {
        let run = &self.look.run;
        match run.status {
            Status::Done => run.published || self.undriven(),
            Status::Failed => true,
            _ => false,
        }
    }

    fn undriven(&self) -> bool {
        matches!(self.driver, Some(DriverLock::Stale(_) | DriverLock::Absent))
    }

    /// Someone drove the run and nobody does now. One that was never driven is waited for.
    fn abandoned(&self) -> bool {
        let run = &self.look.run;
        let never = run.status == Status::Created && run.options.is_none();
        !run.status.finished() && !never && self.undriven()
    }

    fn code(&self) -> u8 {
        match self.look.run.status {
            Status::Done => DONE,
            _ => FAILED,
        }
    }
}

impl Runs {
    fn look(&mut self) -> Result<Vec<Seen>, Fail> {
        let first = self.tick == 0;
        let with_driver = self.tick.is_multiple_of(DRIVER_EVERY);
        self.tick += 1;
        let stores = match &self.named {
            Some(store) => vec![(String::new(), store.clone())],
            None => items::runs(&self.repo),
        };
        let mut found = Vec::new();
        for (id, store) in stores {
            if self.over.contains(&id) {
                continue;
            }
            // The driver before the events: one that ended since has written its last by then,
            // so a run is never called abandoned for the moment in between.
            let seen = || -> Result<_, runtime::Error> {
                let driver = match with_driver {
                    true => Some(store.driver(&PsProcesses)?),
                    false => None,
                };
                Ok((driver, runtime::look(&store)?))
            };
            match seen() {
                Ok((driver, Some(look))) => {
                    if self.named.is_none() && first && look.run.status.finished() {
                        self.over.insert(id);
                        continue;
                    }
                    found.push(Seen {
                        store,
                        look,
                        driver,
                    });
                }
                Ok((_, None)) => {}
                Err(error) if self.named.is_some() => return Err(error.into()),
                // One broken run directory must not hide the others.
                Err(_) => {}
            }
        }
        Ok(found)
    }
}

// ---- for an agent

fn until_waiting(runs: &mut Runs, skip: &BTreeSet<String>) -> Result<u8, Fail> {
    loop {
        let seen = runs.look()?;
        if seen.is_empty() && runs.named.is_none() {
            return Err(Fail::usage(
                "no unfinished run; start one with `factory run start`",
            ));
        }
        let mut out = String::new();
        let mut codes = BTreeSet::new();
        let mut open: Vec<Item> = Vec::new();
        for run in &seen {
            let waiting: Vec<Item> = run
                .look
                .open
                .iter()
                .filter(|item| !skip.contains(&item.id))
                .cloned()
                .collect();
            if run.ended() {
                codes.insert(run.code());
                out.push_str(&ending(run));
            } else if !waiting.is_empty() {
                codes.insert(WAITING);
                let driver = run.store.driver(&PsProcesses)?;
                out.push_str(&headline(&run.look.run, Some(driver)));
                for item in &waiting {
                    out.push_str(&show_item(item));
                }
                out.push('\n');
                open.extend(waiting);
            } else if run.abandoned() {
                codes.insert(NO_DRIVER);
                let mine: BTreeSet<String> = skip
                    .iter()
                    .filter(|id| items::run_of(id) == run.id())
                    .cloned()
                    .collect();
                out.push_str(&headline(&run.look.run, run.driver));
                out.push_str(&format!(
                    "Tell the person: `{}` in a terminal of their own drives it again. When they \
                     have, start the watch again: `{}`\n",
                    go_on(&run.look.run),
                    command(run.id(), &mine)
                ));
            }
        }
        // What waits for a person goes first, then a failure.
        if let Some(code) = [WAITING, FAILED, DONE, NO_DRIVER]
            .into_iter()
            .find(|code| codes.contains(code))
        {
            if !open.is_empty() {
                out.push_str(&ask::how_to_ask(&open));
            }
            print!("{}", printable(&out));
            return Ok(code);
        }
        sleep(POLL);
    }
}

fn ending(run: &Seen) -> String {
    let mut out = headline(&run.look.run, None);
    if let Some(failure) = &run.look.run.failure {
        out.push_str(&format!("  failure: {failure}\n"));
    }
    let published = (0..run.look.events.len())
        .rev()
        .find(|&at| matches!(run.look.events[at].event, runtime::Event::Published { .. }));
    if let Some(at) = published {
        out.push_str(&format!("  {}\n", describe_in(&run.look.events, at)));
    }
    out.push_str(&format!(
        "Tell the person. The result is in {}.\n",
        run.store.dir().join("result.md").display()
    ));
    out
}

// ---- for a person

/// What a person was shown of one run.
#[derive(Default)]
struct Shown {
    events: usize,
    items: BTreeSet<String>,
    /// Said that nobody drives it any more, and nobody has since.
    abandoned: bool,
}

fn follow(runs: &mut Runs) -> Result<u8, Fail> {
    let alerts = io::stdout().is_terminal();
    let every = runs.named.is_none();
    let mut shown: BTreeMap<String, Shown> = BTreeMap::new();
    let mut first = true;
    loop {
        let seen = runs.look()?;
        if first && seen.is_empty() {
            println!("no unfinished run yet; waiting for one");
        }
        let mut news: Vec<String> = Vec::new();
        let mut ended = None;
        for run in &seen {
            let id = run.id().to_string();
            let before = shown.entry(id.clone()).or_default();
            let mut out = String::new();
            if first {
                out.push_str(&headline(
                    &run.look.run,
                    run.driver.filter(|_| !run.look.run.status.finished()),
                ));
                before.events = run.look.events.len();
                before.abandoned = run.abandoned();
            }
            let label = if every {
                format!("[{id}] ")
            } else {
                String::new()
            };
            for at in before.events..run.look.events.len() {
                out.push_str(&format!("{label}{}\n", describe_in(&run.look.events, at)));
            }
            before.events = run.look.events.len();
            let new: Vec<&Item> = run
                .look
                .open
                .iter()
                .filter(|item| before.items.insert(item.id.clone()))
                .collect();
            for item in &new {
                out.push_str(&show_item(item));
                out.push_str(&how_to_answer(item));
            }
            if run.driver.is_some() {
                if run.abandoned() && !before.abandoned {
                    out.push_str(&headline(&run.look.run, run.driver));
                }
                before.abandoned = run.abandoned();
            }
            print!("{}", printable(&out));
            if let ([item, rest @ ..], false) = (new.as_slice(), first) {
                let more = match rest.len() {
                    0 => String::new(),
                    n => format!(" (and {n} more)"),
                };
                let first_line = item.prompt.lines().next().unwrap_or_default();
                let line: String = first_line.chars().take(NOTICE_CHARS).collect();
                news.push(format!("run {id} waits for you: {line}{more}"));
            }
            if run.ended() {
                let how = if run.code() == DONE {
                    "is done"
                } else {
                    "failed"
                };
                news.push(format!("run {id} {how}"));
                ended = Some(run.code());
                runs.over.insert(id);
            }
        }
        if alerts && !first && !news.is_empty() {
            print!("\x07");
            for text in &news {
                notify(text);
            }
        }
        let _ = io::stdout().flush();
        if let (Some(code), false) = (ended, every) {
            return Ok(code);
        }
        first = false;
        sleep(POLL);
    }
}

fn how_to_answer(item: &Item) -> String {
    let id = &item.id;
    if !item.answers.is_empty() {
        let answers = item.answers.join("|");
        return format!("  answer with: factory run answer {id} <{answers}> [notes]\n");
    }
    let suggested = match item.suggested {
        Some(_) => format!(
            ", or every suggestion of this run at once: factory run answer --suggested {}",
            items::run_of(id)
        ),
        None => String::new(),
    };
    format!("  answer with: factory run answer {id} \"<answer>\"{suggested}\n")
}

/// Workers' texts go to a terminal: a control sequence in one must not reach it.
fn printable(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\n' | '\t' => c,
            c if c.is_control() => '\u{fffd}',
            c => c,
        })
        .collect()
}

/// A desktop notification where the system has a program for it. It is an extra: whatever goes
/// wrong with it is no reason to say or stop anything.
fn notify(text: &str) {
    let Some(path) = std::env::var_os("PATH") else {
        return;
    };
    let found = ["osascript", "notify-send"].into_iter().find_map(|name| {
        std::env::split_paths(&path)
            // A relative entry would run what a product repository holds.
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(name))
            .find(|program| program.is_file())
    });
    let Some(program) = found else { return };
    let started = Command::new(&program)
        .args(notice(&program, text))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    if let Ok(mut child) = started {
        thread::spawn(move || child.wait());
    }
}

/// The program's arguments. `text` holds a worker's words: it is only ever an argument, one that
/// can't be read as an option since it starts with our own, and never part of a script.
fn notice(program: &Path, text: &str) -> Vec<String> {
    let text = printable(text).replace(['\n', '\t'], " ");
    let args: Vec<&str> = if program.ends_with("osascript") {
        vec![
            "-e",
            "on run argv",
            "-e",
            "display notification (item 1 of argv) with title \"factory\"",
            "-e",
            "end run",
            &text,
        ]
    } else {
        // Its body is markup, where a worker could write a link.
        let body = text
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        return vec!["factory".to_string(), body];
    };
    args.into_iter().map(str::to_string).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worker_cannot_write_a_script_an_option_or_markup_in_a_notification() {
        let text = "run r waits for you: \" & (do shell script \"x\")\n<b>-e</b>\u{1b}]52;c\u{7}\0";
        let mac = notice(Path::new("/usr/bin/osascript"), text);
        assert_eq!(mac.len(), 7);
        assert!(mac[..6].iter().all(|arg| !arg.contains("shell")), "{mac:?}");
        assert_eq!(
            mac[6],
            "run r waits for you: \" & (do shell script \"x\") <b>-e</b>\u{fffd}]52;c\u{fffd}\u{fffd}"
        );
        assert_eq!(
            notice(Path::new("/usr/bin/notify-send"), "run r: <a href=\"x\">&"),
            ["factory", "run r: &lt;a href=\"x\"&gt;&amp;"]
        );
    }
}

//! The cards of the queue's tickets in Orca (DESIGN §3): each run has a worktree of its own, and
//! Orca shows a worktree as a card with a name, a line of text and a column.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{Sender, channel};
use std::thread::{self, JoinHandle, sleep};
use std::time::{Duration, Instant};

use crate::watch::printable;

/// Orca sets this in its terminals: the program that talks to it.
const PROGRAM: &str = "ORCA_CLI_COMMAND";
/// How often one card is tried: Orca may not know a new worktree yet.
const TRIES: u32 = 3;
const BETWEEN: Duration = Duration::from_secs(1);
/// One that takes longer hangs.
const LIMIT: Duration = Duration::from_secs(10);

/// What a card shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    pub worktree: PathBuf,
    pub name: String,
    pub text: String,
    pub column: Column,
    /// Something new waits for the person.
    pub unread: bool,
    pub pull_request: Option<String>,
}

/// The columns Orca has unless told otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Column {
    InProgress,
    InReview,
    Completed,
}

impl Card {
    /// The program's arguments. The texts hold a worker's or a ticket's words: each is the value
    /// of an option in one argument, so it can't be read as an option itself.
    fn args(&self) -> Vec<String> {
        let one_line = |text: &str| printable(text).replace(['\n', '\t'], " ");
        let mut args = vec![
            "worktree".to_string(),
            "set".to_string(),
            format!("--worktree=path:{}", self.worktree.display()),
            format!("--display-name={}", one_line(&self.name)),
            format!("--comment={}", one_line(&self.text)),
            format!(
                "--workspace-status={}",
                match self.column {
                    Column::InProgress => "in-progress",
                    Column::InReview => "in-review",
                    Column::Completed => "completed",
                }
            ),
        ];
        let number = self.pull_request.as_deref().and_then(|url| {
            let last = url.rsplit('/').next()?;
            last.parse::<u64>().ok()
        });
        if let Some(number) = number {
            args.push(format!("--pr={number}"));
        }
        if self.unread {
            args.push("--unread".to_string());
        }
        args
    }
}

/// Keeps the cards. It is an extra: whatever goes wrong with it is no reason to say or stop
/// anything, and the queue never waits for it but at its own end.
pub struct Board {
    cards: Option<Sender<Vec<String>>>,
    teller: Option<JoinHandle<()>>,
    told: BTreeMap<String, Card>,
}

impl Board {
    /// The board of the Orca this terminal is in, if any.
    pub fn here() -> Option<Board> {
        let program = PathBuf::from(std::env::var_os(PROGRAM)?);
        // A relative path would run what a product repository holds.
        if !program.is_absolute() || !program.is_file() {
            return None;
        }
        let (cards, to_tell) = channel::<Vec<String>>();
        // One after another, so that an older text never lands on a newer one.
        let teller = thread::spawn(move || {
            for args in to_tell {
                for attempt in 1..=TRIES {
                    if tell(&program, &args) {
                        break;
                    }
                    if attempt < TRIES {
                        sleep(BETWEEN);
                    }
                }
            }
        });
        Some(Board {
            cards: Some(cards),
            teller: Some(teller),
            told: BTreeMap::new(),
        })
    }

    /// Tells Orca what is new on the ticket's card.
    pub fn show(&mut self, key: &str, card: Card) {
        if self.told.get(key) == Some(&card) {
            return;
        }
        if let Some(cards) = &self.cards {
            let _ = cards.send(card.args());
        }
        self.told.insert(key.to_string(), card);
    }
}

impl Drop for Board {
    /// The last cards are still told.
    fn drop(&mut self) {
        self.cards = None;
        if let Some(teller) = self.teller.take() {
            let _ = teller.join();
        }
    }
}

fn tell(program: &PathBuf, args: &[String]) -> bool {
    let started = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = started else { return false };
    let since = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if since.elapsed() < LIMIT => sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ticket_cannot_write_an_option_or_a_control_sequence_on_its_card() {
        let card = Card {
            worktree: PathBuf::from("/p/worktree"),
            name: "P-1 --parent-worktree active\n--issue 1".to_string(),
            text: "failed: \u{1b}]52;c\u{7}".to_string(),
            column: Column::InProgress,
            unread: true,
            pull_request: Some("https://github.com/a/b/pull/x".to_string()),
        };
        assert_eq!(
            card.args(),
            [
                "worktree",
                "set",
                "--worktree=path:/p/worktree",
                "--display-name=P-1 --parent-worktree active --issue 1",
                "--comment=failed: \u{fffd}]52;c\u{fffd}",
                "--workspace-status=in-progress",
                "--unread"
            ]
        );
    }
}

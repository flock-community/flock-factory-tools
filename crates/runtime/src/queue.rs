//! The queue of DESIGN §3: the tickets that wait, in their order, and the run each has now.
//!
//! It decides nothing about a run: [`stand`] reads how a ticket stands from its run's files, and
//! [`steps`] says what to start or go on with.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use profile::Factory;
use serde::{Deserialize, Serialize};

use crate::error::Error;
use crate::event::Event;
use crate::run::Look;
use crate::seam::Missing;
use crate::state::{Item, Status};
use crate::store::{DriverLock, Store, exclusive, from_json, write_through};
use crate::tickets::unfit;

/// A ticket in the queue.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    /// Its key, unique in the queue.
    pub key: String,
    /// Its text, as it was given.
    pub input: String,
    /// The file the text came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_file: Option<String>,
    /// The tickets that are merged before this one starts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<String>,
    /// The tickets that are merged before this one is built. An idea is written out before that:
    /// the tickets that come of it wait.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub build_after: Vec<String>,
    /// The run that builds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    /// Set while its run is being created: the newest run there was before. A queue that finds it
    /// was killed at that moment, and its run may be there without being noted in `run`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starting: Option<String>,
    /// The runs before that one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub earlier: Vec<String>,
    /// Its run writes tickets from it, or will: it is not one yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub refines: bool,
    /// The stage in which building it ran past the time limit: it is to be split.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outgrew: Option<String>,
    /// What went wrong with the solution it asked for: it is to be thought through again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rethink: Option<String>,
    /// A person asked to have it split before it is built.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub split: bool,
    /// The tickets that run wrote.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub made: Vec<String>,
    /// Its pull request conflicts, and that is a person's to solve.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub conflicts: bool,
    /// Why it can't start or go on, at the last try.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trouble: Option<String>,
    /// How its pull request ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<End>,
}

/// How a ticket's work left the queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum End {
    /// It is in the default branch, or in the branch that gathers tickets.
    Merged,
    /// Its pull request was closed without a merge.
    Closed,
}

/// Where finished tickets go when a person doesn't merge each.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Onto {
    /// The branch the queue merges them into.
    pub branch: String,
    /// The default branch, which a person merges that one into.
    pub into: String,
}

/// The queue: `.factory/queue.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Queue {
    /// Its tickets, the first one first.
    #[serde(default)]
    pub tickets: Vec<Ticket>,
    /// The branch finished tickets are merged into, until a person merges that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub onto: Option<Onto>,
}

/// How a ticket stands.
#[derive(Debug, Clone, PartialEq)]
pub enum Stand {
    /// These are to be merged first.
    Waits(Vec<String>),
    /// Nothing is in its way.
    Next,
    /// A driver has its run.
    Building,
    /// Its run waits for a person's answer.
    Asks(Vec<Item>),
    /// Its run can go on, and nobody drives it.
    Paused,
    /// Its run failed, or is gone.
    Failed(String),
    /// Its run is done, and a person merges it.
    ToMerge {
        /// The pull request.
        pull_request: Option<String>,
        /// What could not be published.
        missing: Vec<Missing>,
    },
    /// Its pull request was closed.
    Closed,
    /// It is in the default branch.
    Merged,
}

/// What a runner of the queue does next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Start a run for this ticket.
    Start(String),
    /// Go on with this ticket's run.
    GoOn(String),
}

/// How `ticket` stands, with its run as its files show it: `None` when it can't be read.
pub fn stand(queue: &Queue, ticket: &Ticket, run: Option<(&Look, DriverLock, bool)>) -> Stand {
    match ticket.end {
        Some(End::Merged) => return Stand::Merged,
        Some(End::Closed) => return Stand::Closed,
        None => {}
    }
    if let Some(id) = &ticket.run {
        let Some((look, driver, answered)) = run else {
            return Stand::Failed(format!("its run {id} is gone"));
        };
        let state = &look.run;
        if state.status == Status::Failed {
            let why = state.failure.as_deref().unwrap_or("no reason recorded");
            return Stand::Failed(why.lines().next().unwrap_or_default().to_string());
        }
        if state.status == Status::Done && state.published {
            let pull_request = look.events.iter().rev().find_map(|r| match &r.event {
                Event::Published { publication, .. } => Some(publication.pull_request.clone()),
                _ => None,
            });
            return Stand::ToMerge {
                pull_request: pull_request.flatten(),
                missing: state.unpublished.clone(),
            };
        }
        if matches!(driver, DriverLock::Held(_)) {
            return Stand::Building;
        }
        if !look.open.is_empty() && !answered {
            return Stand::Asks(look.open.clone());
        }
        return Stand::Paused;
    }
    let first = queue.waits_for(ticket);
    if first.is_empty() {
        Stand::Next
    } else {
        Stand::Waits(first)
    }
}

/// What fits beside what is building, at most `parallel` at once: a run that can go on before a
/// new ticket, and the first in the queue first. Refinement has a place of its own, so that a
/// person who answers it doesn't wait for a build.
pub fn steps(stands: &[(&Ticket, &Stand)], parallel: usize) -> Vec<Step> {
    let of = |refines: bool, wanted: Stand| {
        stands
            .iter()
            .filter(move |(ticket, stand)| ticket.refines == refines && **stand == wanted)
            .map(|(ticket, _)| ticket.key.clone())
    };
    let lane = |refines: bool, places: usize| {
        let free = places.saturating_sub(of(refines, Stand::Building).count());
        of(refines, Stand::Paused)
            .map(Step::GoOn)
            .chain(of(refines, Stand::Next).map(Step::Start))
            .take(free)
            .collect::<Vec<_>>()
    };
    [lane(true, 1), lane(false, parallel)].concat()
}

/// Whether the ticket `text` has to be split or completed first: it does not fit the factory's
/// `x-tickets`.
pub fn needs_refining(factory: &Factory, text: &str) -> bool {
    factory
        .tickets
        .as_ref()
        .is_some_and(|tickets| unfit(text, tickets).is_some())
}

fn refused(why: String) -> Error {
    Error::Refused(why)
}

impl Queue {
    /// The ticket with this key.
    pub fn ticket(&self, key: &str) -> Option<&Ticket> {
        self.tickets.iter().find(|ticket| ticket.key == key)
    }

    /// The same, to change.
    pub fn ticket_mut(&mut self, key: &str) -> Option<&mut Ticket> {
        self.tickets.iter_mut().find(|ticket| ticket.key == key)
    }

    /// Whether the ticket is merged, with every ticket made from it.
    fn settled(&self, key: &str) -> bool {
        self.ticket(key).is_some_and(|ticket| {
            ticket.end == Some(End::Merged) && ticket.made.iter().all(|made| self.settled(made))
        })
    }

    /// Whether `key` no longer holds `ticket` back. A ticket split from `key`, which kept its own
    /// key, waits for `key` alone: it is one of those made from it, so it would wait for itself.
    fn lets(&self, ticket: &Ticket, key: &str) -> bool {
        match self.ticket(key) {
            Some(other) if other.made.contains(&ticket.key) => other.end == Some(End::Merged),
            _ => self.settled(key),
        }
    }

    /// What `ticket` still waits for. Two refinements from the same commit would give their
    /// tickets and decisions the same numbers, so one waits for the merge of the other.
    fn waits_for(&self, ticket: &Ticket) -> Vec<String> {
        let refined = self.tickets.iter().filter(|other| {
            ticket.refines && other.refines && other.run.is_some() && other.end.is_none()
        });
        // An idea is written out before what it builds on is merged; a ticket is not built.
        let build_after = ticket.build_after.iter().filter(|_| !ticket.refines);
        let after = ticket.after.iter().chain(build_after);
        after
            .filter(|key| !self.lets(ticket, key))
            .chain(refined.map(|other| &other.key))
            .cloned()
            .collect()
    }

    /// The next free key for an idea.
    pub fn idea_key(&self) -> String {
        (1..)
            .map(|n| format!("idea-{n}"))
            .find(|key| self.ticket(key).is_none())
            .expect("some number is free")
    }

    /// Puts a ticket at the end.
    pub fn add(&mut self, ticket: Ticket) -> Result<(), Error> {
        let key = &ticket.key;
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
        if !key.starts_with(|c: char| c.is_ascii_alphanumeric()) || !key.chars().all(plain) {
            return Err(refused(format!(
                "`{key}` is no ticket key: use letters, digits, `.`, `_` and `-`"
            )));
        }
        if ticket.input.trim().is_empty() {
            return Err(refused(format!("{key} has no text")));
        }
        if self.ticket(key).is_some() {
            return Err(refused(format!(
                "{key} is in the queue already; `factory queue again {key}` builds it again, \
                 `factory queue remove {key}` takes it out"
            )));
        }
        let mut others = ticket.after.iter().chain(&ticket.build_after);
        if let Some(other) = others.find(|k| self.ticket(k).is_none()) {
            return Err(refused(format!(
                "{other} is not in the queue: add it first, or leave it out when it is merged"
            )));
        }
        self.tickets.push(ticket);
        Ok(())
    }

    /// Takes a ticket out. Its run is the caller's to have looked at.
    pub fn remove(&mut self, key: &str) -> Result<(), Error> {
        self.known(key)?;
        let waiting: Vec<&str> = self
            .tickets
            .iter()
            .filter(|other| other.end.is_none())
            .filter(|other| {
                other
                    .after
                    .iter()
                    .chain(&other.build_after)
                    .any(|k| k == key)
            })
            .map(|other| other.key.as_str())
            .collect();
        if !waiting.is_empty() && !self.settled(key) {
            return Err(refused(format!(
                "{} waits for {key}; take that out first",
                waiting.join(", ")
            )));
        }
        self.tickets.retain(|ticket| ticket.key != key);
        for other in &mut self.tickets {
            other.after.retain(|k| k != key);
            other.build_after.retain(|k| k != key);
            other.made.retain(|k| k != key);
        }
        Ok(())
    }

    /// Makes a ticket wait for a new run. Its last one is the caller's to have looked at.
    pub fn again(&mut self, key: &str) -> Result<(), Error> {
        self.known(key)?;
        let ticket = self.ticket_mut(key).expect("it is known");
        if ticket.end == Some(End::Merged) {
            return Err(refused(format!(
                "{key} is merged; what is wrong with it is a new ticket"
            )));
        }
        let run = ticket.run.take();
        ticket.earlier.extend(run);
        ticket.end = None;
        ticket.conflicts = false;
        ticket.trouble = None;
        Ok(())
    }

    /// Sends a ticket whose run ran past the time limit in `stage` back to be split.
    pub fn split(&mut self, key: &str, stage: &str) -> Result<(), Error> {
        self.again(key)?;
        let ticket = self.ticket_mut(key).expect("it is known");
        ticket.refines = true;
        ticket.outgrew = Some(stage.to_string());
        Ok(())
    }

    /// Sends a ticket whose solution did not work out back to be thought through again, with what
    /// went wrong.
    pub fn rethink(&mut self, key: &str, wrong: &str) -> Result<(), Error> {
        self.again(key)?;
        let ticket = self.ticket_mut(key).expect("it is known");
        ticket.refines = true;
        ticket.rethink = Some(wrong.to_string());
        Ok(())
    }

    /// Has a ticket split before it is built, as a person asked. Its last run is the caller's to
    /// have looked at.
    pub fn split_first(&mut self, key: &str) -> Result<(), Error> {
        self.again(key)?;
        let ticket = self.ticket_mut(key).expect("it is known");
        ticket.refines = true;
        ticket.split = true;
        Ok(())
    }

    /// Has a ticket built right after `after`, before what waited for that. What waited for the
    /// moved ticket waits for what that one waited for. A ticket that has a run stays as it is.
    pub fn move_after(&mut self, key: &str, after: &str) -> Result<(), Error> {
        self.known(key)?;
        self.known(after)?;
        if key == after {
            return Err(refused(format!("{key} can't come after itself")));
        }
        let ticket = self.ticket(key).expect("it is known");
        if ticket.end == Some(End::Merged) {
            return Err(refused(format!("{key} is merged")));
        }
        if let Some(run) = &ticket.run {
            return Err(refused(format!("{key} has a run already: {run}")));
        }
        let mut moved = self.clone();
        let at = moved.tickets.iter().position(|t| t.key == key);
        let mut ticket = moved.tickets.remove(at.expect("it is known"));
        let waited_for = std::mem::replace(&mut ticket.after, vec![after.to_string()]);
        let waiting = |t: &&mut Ticket| t.run.is_none() && t.end.is_none();
        for other in moved.tickets.iter_mut().filter(waiting) {
            for keys in [&mut other.after, &mut other.build_after] {
                put_in_place(keys, key, &waited_for);
                put_in_place(keys, after, &[key.to_string()]);
            }
        }
        let at = moved.tickets.iter().position(|t| t.key == after);
        moved.tickets.insert(at.expect("it is known") + 1, ticket);
        let stuck = moved.never_built();
        if !stuck.is_empty() {
            return Err(refused(format!(
                "{key} can't come after {after}: {} would wait for each other",
                stuck.join(", ")
            )));
        }
        *self = moved;
        Ok(())
    }

    /// The tickets whose turn never comes, also when all others are merged one by one.
    fn never_built(&self) -> Vec<String> {
        let mut rest = self.clone();
        for ticket in &mut rest.tickets {
            // Closed, or being written out: it can still be merged.
            ticket.end = ticket.end.filter(|end| *end == End::Merged);
            ticket.refines = false;
        }
        loop {
            let open = rest.tickets.iter().filter(|t| t.end.is_none());
            let (free, stuck): (Vec<&Ticket>, Vec<&Ticket>) =
                open.partition(|t| rest.waits_for(t).is_empty());
            if free.is_empty() {
                return stuck.into_iter().map(|t| t.key.clone()).collect();
            }
            let free: Vec<String> = free.into_iter().map(|t| t.key.clone()).collect();
            for ticket in &mut rest.tickets {
                if free.contains(&ticket.key) {
                    ticket.end = Some(End::Merged);
                }
            }
        }
    }

    fn known(&self, key: &str) -> Result<(), Error> {
        match self.ticket(key) {
            Some(_) => Ok(()),
            None => Err(refused(format!("{key} is not in the queue"))),
        }
    }

    /// The tickets that `key`'s run wrote, merged, take its place: in the order of their keys and
    /// each after the one before, the first after what the refined one builds on. One the queue
    /// has already stays as it is.
    pub fn made(&mut self, key: &str, mut written: Vec<Ticket>) {
        let Some(at) = self.tickets.iter().position(|ticket| ticket.key == key) else {
            return;
        };
        let mut before = self.tickets[at].build_after.clone();
        // The refined ticket may keep its key: then it is the first one to build.
        if let Some(same) = written.iter().position(|ticket| ticket.key == key) {
            let refined = written.remove(same);
            let ticket = &mut self.tickets[at];
            ticket.input = refined.input;
            ticket.input_file = refined.input_file;
            ticket.refines = false;
            ticket.outgrew = None;
            ticket.rethink = None;
            ticket.split = false;
            ticket.end = None;
            let run = ticket.run.take();
            ticket.earlier.extend(run);
            before = vec![key.to_string()];
        }
        written.retain(|ticket| self.ticket(&ticket.key).is_none());
        written.sort_by_key(|ticket| by_number(&ticket.key));
        for (n, mut ticket) in written.into_iter().enumerate() {
            ticket.after = before;
            before = vec![ticket.key.clone()];
            self.tickets[at].made.push(ticket.key.clone());
            self.tickets.insert(at + 1 + n, ticket);
        }
    }
}

/// Puts `new` where `old` stands in `keys`, each key once.
fn put_in_place(keys: &mut Vec<String>, old: &str, new: &[String]) {
    let Some(at) = keys.iter().position(|key| key == old) else {
        return;
    };
    keys.remove(at);
    let new = new.iter().filter(|key| !keys.contains(key));
    let new: Vec<String> = new.cloned().collect();
    keys.splice(at..at, new);
}

/// `SR-9` before `SR-10`.
fn by_number(key: &str) -> (String, u64) {
    let text = key.trim_end_matches(|c: char| c.is_ascii_digit());
    (text.to_string(), key[text.len()..].parse().unwrap_or(0))
}

/// The queue of the product repository `repo`, on its disk.
#[derive(Debug, Clone)]
pub struct QueueFile {
    dir: PathBuf,
}

impl QueueFile {
    /// The queue of `repo`. Nothing is read yet.
    pub fn of(repo: &Path) -> QueueFile {
        QueueFile {
            dir: repo.join(".factory"),
        }
    }

    fn path(&self) -> PathBuf {
        self.dir.join("queue.json")
    }

    /// The queue as it is now; empty when nothing was ever added.
    pub fn read(&self) -> Result<Queue, Error> {
        let path = self.path();
        match fs::read_to_string(&path) {
            Ok(text) => from_json(&text).map_err(|e| Error::Corrupt {
                path,
                message: e.to_string(),
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Queue::default()),
            Err(source) => Err(Error::Io { path, source }),
        }
    }

    /// Changes the queue, with every other change held off. A refused change changes nothing.
    pub fn change<T>(
        &self,
        change: impl FnOnce(&mut Queue) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let at = |path: &Path| {
            let path = path.to_path_buf();
            move |source| Error::Io { path, source }
        };
        fs::create_dir_all(&self.dir).map_err(at(&self.dir))?;
        let _guard = exclusive(&self.dir)?;
        let mut queue = self.read()?;
        let before = queue.clone();
        let result = change(&mut queue)?;
        if queue != before {
            let (path, temp) = (self.path(), self.dir.join("queue.json.tmp"));
            let text = serde_json::to_string_pretty(&queue).map_err(io::Error::from);
            let text = text.map_err(at(&path))?;
            write_through(&temp, &(text + "\n")).map_err(at(&temp))?;
            fs::rename(&temp, &path).map_err(at(&path))?;
        }
        Ok(result)
    }

    /// Takes the queue's one place for a runner, until the file is dropped or the process ends.
    /// `None` when another process has it.
    pub fn take(&self) -> Result<Option<fs::File>, Error> {
        let path = self.dir.join("queue.lock");
        let at = |source| Error::Io {
            path: path.clone(),
            source,
        };
        fs::create_dir_all(&self.dir).map_err(at)?;
        let file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(at)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(source)) => Err(at(source)),
        }
    }

    fn stop_file(&self) -> PathBuf {
        self.dir.join("queue.stop")
    }

    /// Whether a person asked that nothing new starts. It is kept over a restart.
    pub fn stopping(&self) -> bool {
        self.stop_file().exists()
    }

    /// Asks for that, or takes it back.
    pub fn stop(&self, stop: bool) -> Result<(), Error> {
        self.mark(self.stop_file(), stop)
    }

    fn mark(&self, path: PathBuf, set: bool) -> Result<(), Error> {
        let done = match set {
            true => fs::create_dir_all(&self.dir).and_then(|()| write_through(&path, "")),
            false => match fs::remove_file(&path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                removed => removed,
            },
        };
        done.map_err(|source| Error::Io { path, source })
    }

    fn alone_file(&self) -> PathBuf {
        self.dir.join("queue.alone")
    }

    /// Whether a person handed their decisions over to the queue. It is kept over a restart.
    pub fn alone(&self) -> bool {
        self.alone_file().exists()
    }

    /// Hands them over, or takes them back.
    pub fn leave_alone(&self, alone: bool) -> Result<(), Error> {
        self.mark(self.alone_file(), alone)
    }

    /// Whether a process works through the queue now.
    pub fn worked(&self) -> bool {
        self.dir.join("queue.lock").is_file() && matches!(self.take(), Ok(None))
    }

    /// Whether the queue's runner drives `run`, or will when there is a place: then that nobody
    /// has it at this moment is no news.
    pub fn drives(&self, run: &str) -> bool {
        self.worked()
            && self.read().is_ok_and(|queue| {
                let mut tickets = queue.tickets.iter();
                tickets.any(|ticket| ticket.run.as_deref() == Some(run))
            })
    }
}

/// Whether the run in `store` has an answer that its driver has not seen.
pub fn answered(store: &Store, look: &Look) -> bool {
    look.run.open_items().any(|item| store.has_answer(&item.id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket(key: &str, after: &[&str]) -> Ticket {
        Ticket {
            key: key.into(),
            input: format!("Do {key}."),
            after: after.iter().map(|k| k.to_string()).collect(),
            ..Ticket::default()
        }
    }

    fn queue(tickets: &[(&str, &[&str])]) -> Queue {
        let mut queue = Queue::default();
        for (key, after) in tickets {
            queue.add(ticket(key, after)).unwrap();
        }
        queue
    }

    fn keys(queue: &Queue) -> Vec<&str> {
        queue.tickets.iter().map(|t| t.key.as_str()).collect()
    }

    fn stands(queue: &Queue) -> Vec<Stand> {
        let tickets = queue.tickets.iter();
        tickets.map(|t| stand(queue, t, None)).collect()
    }

    #[test]
    fn a_ticket_waits_until_what_it_comes_after_is_merged() {
        let mut queue = queue(&[("A-1", &[]), ("A-2", &["A-1"]), ("A-3", &[])]);
        assert_eq!(
            stands(&queue),
            [Stand::Next, Stand::Waits(vec!["A-1".into()]), Stand::Next]
        );
        queue.ticket_mut("A-1").unwrap().end = Some(End::Closed);
        assert_eq!(stands(&queue)[1], Stand::Waits(vec!["A-1".into()]));
        queue.ticket_mut("A-1").unwrap().end = Some(End::Merged);
        assert_eq!(stands(&queue), [Stand::Merged, Stand::Next, Stand::Next]);
    }

    #[test]
    fn what_a_refinement_wrote_takes_its_place_one_after_the_other() {
        let mut queue = queue(&[("J-5", &[]), ("J-6", &["J-5"]), ("SR-9", &[])]);
        queue.ticket_mut("J-5").unwrap().end = Some(End::Merged);
        assert_eq!(stands(&queue)[1], Stand::Next);
        let written = ["SR-10", "SR-8", "SR-9"].map(|key| ticket(key, &[]));
        queue.made("J-5", written.to_vec());

        assert_eq!(keys(&queue), ["J-5", "SR-8", "SR-10", "J-6", "SR-9"]);
        assert_eq!(queue.ticket("SR-10").unwrap().after, ["SR-8"]);
        // What waited for the first ticket waits for all that came of it.
        let waits = Stand::Waits(vec!["J-5".into()]);
        assert_eq!(stand(&queue, queue.ticket("J-6").unwrap(), None), waits);
        for key in ["SR-8", "SR-10"] {
            queue.ticket_mut(key).unwrap().end = Some(End::Merged);
        }
        assert_eq!(
            stand(&queue, queue.ticket("J-6").unwrap(), None),
            Stand::Next
        );
    }

    #[test]
    fn what_was_split_from_a_ticket_waits_for_that_ticket_and_not_for_itself() {
        let mut queue = queue(&[("SR-50", &[]), ("SR-51", &["SR-50"])]);
        let written = ["SR-50", "SR-75", "SR-76"].map(|key| ticket(key, &[]));
        queue.made("SR-50", written.to_vec());
        let waits = |on: &str| Stand::Waits(vec![on.into()]);
        let of = |queue: &Queue, key: &str| stand(queue, queue.ticket(key).unwrap(), None);
        assert_eq!(of(&queue, "SR-75"), waits("SR-50"));

        for (merged, next) in [("SR-50", "SR-75"), ("SR-75", "SR-76"), ("SR-76", "SR-51")] {
            assert_eq!(of(&queue, "SR-51"), waits("SR-50"));
            queue.ticket_mut(merged).unwrap().end = Some(End::Merged);
            assert_eq!(of(&queue, next), Stand::Next, "after {merged}");
        }
    }

    #[test]
    fn what_an_idea_builds_on_holds_its_tickets_back_and_not_the_writing_of_them() {
        let mut queue = queue(&[("J-1", &[]), ("SR-2", &[])]);
        let idea = Ticket {
            build_after: vec!["J-1".into()],
            refines: true,
            ..ticket("J-3", &[])
        };
        queue.add(idea).unwrap();
        assert_eq!(stands(&queue)[2], Stand::Next, "it is written out now");
        queue.ticket_mut("J-3").unwrap().end = Some(End::Merged);
        queue.made("J-3", ["SR-7", "SR-8"].map(|key| ticket(key, &[])).to_vec());
        assert_eq!(queue.ticket("SR-7").unwrap().after, ["J-1"]);
        assert_eq!(queue.ticket("SR-8").unwrap().after, ["SR-7"]);

        // J-1 is an idea too: all that came of it is merged first.
        queue.ticket_mut("J-1").unwrap().end = Some(End::Merged);
        queue.made("J-1", vec![ticket("SR-5", &[])]);
        let first = |queue: &Queue| stand(queue, queue.ticket("SR-7").unwrap(), None);
        assert_eq!(first(&queue), Stand::Waits(vec!["J-1".into()]));
        queue.ticket_mut("SR-5").unwrap().end = Some(End::Merged);
        assert_eq!(first(&queue), Stand::Next);
    }

    #[test]
    fn what_a_ticket_builds_on_holds_it_back_when_there_is_nothing_to_write() {
        let mut queue = queue(&[("SR-1", &[])]);
        let on = |key: &str, other: &str| Ticket {
            build_after: vec![other.into()],
            ..ticket(key, &[])
        };
        queue.add(on("SR-2", "SR-1")).unwrap();
        assert_eq!(stands(&queue)[1], Stand::Waits(vec!["SR-1".into()]));
        let refused = queue.add(on("SR-3", "SR-9")).unwrap_err().to_string();
        assert!(refused.contains("SR-9 is not in the queue"), "{refused}");
        let refused = queue.remove("SR-1").unwrap_err().to_string();
        assert!(refused.contains("SR-2 waits for SR-1"), "{refused}");

        // One that was refined and keeps its key waits as the ticket it now is.
        let refined = queue.ticket_mut("SR-2").unwrap();
        refined.refines = true;
        refined.end = Some(End::Merged);
        queue.made("SR-2", vec![ticket("SR-2", &[])]);
        assert_eq!(stands(&queue)[1], Stand::Waits(vec!["SR-1".into()]));
        queue.ticket_mut("SR-1").unwrap().end = Some(End::Merged);
        queue.remove("SR-1").unwrap();
        assert_eq!(stands(&queue), [Stand::Next]);
    }

    #[test]
    fn a_refined_ticket_that_keeps_its_key_is_built_first() {
        let mut queue = queue(&[("SR-5", &[])]);
        let refined = queue.ticket_mut("SR-5").unwrap();
        refined.run = Some("r1".into());
        refined.refines = true;
        refined.end = Some(End::Merged);
        queue.made(
            "SR-5",
            ["SR-4", "SR-5"].map(|key| ticket(key, &[])).to_vec(),
        );

        assert_eq!(keys(&queue), ["SR-5", "SR-4"]);
        let first = queue.ticket("SR-5").unwrap();
        assert_eq!((first.run.as_ref(), first.refines), (None, false));
        assert_eq!(first.earlier, ["r1"]);
        assert_eq!(
            stands(&queue),
            [Stand::Next, Stand::Waits(vec!["SR-5".into()])]
        );
    }

    #[test]
    fn a_run_that_can_go_on_comes_before_a_new_ticket_and_both_within_the_limit() {
        let queue = queue(&[("A", &[]), ("B", &[]), ("C", &[]), ("D", &[])]);
        let all = [Stand::Building, Stand::Next, Stand::Paused, Stand::Next];
        let stands: Vec<_> = queue.tickets.iter().zip(&all).collect();
        assert_eq!(steps(&stands, 1), []);
        assert_eq!(steps(&stands, 2), [Step::GoOn("C".into())]);
        assert_eq!(
            steps(&stands, 9),
            [
                Step::GoOn("C".into()),
                Step::Start("B".into()),
                Step::Start("D".into())
            ]
        );
    }

    #[test]
    fn refinement_has_a_place_of_its_own_and_one_at_a_time() {
        let mut queue = queue(&[("A", &[]), ("J-1", &[]), ("J-2", &[])]);
        queue.ticket_mut("J-1").unwrap().refines = true;
        queue.ticket_mut("J-2").unwrap().refines = true;
        let all = [Stand::Building, Stand::Next, Stand::Next];
        let next: Vec<_> = queue.tickets.iter().zip(&all).collect();
        assert_eq!(steps(&next, 1), [Step::Start("J-1".into())]);

        queue.ticket_mut("J-1").unwrap().run = Some("r1".into());
        assert_eq!(stands(&queue)[2], Stand::Waits(vec!["J-1".into()]));
        let all = [Stand::Building, Stand::Paused, Stand::Waits(vec![])];
        let next: Vec<_> = queue.tickets.iter().zip(&all).collect();
        assert_eq!(steps(&next, 1), [Step::GoOn("J-1".into())]);
        queue.ticket_mut("J-1").unwrap().end = Some(End::Merged);
        assert_eq!(stands(&queue)[2], Stand::Next);
    }

    #[test]
    fn a_moved_ticket_leaves_its_chain_whole_and_goes_before_what_waited() {
        let mut queue = queue(&[
            ("A-1", &[]),
            ("A-2", &["A-1"]),
            ("A-3", &["A-2"]),
            ("A-4", &["A-3"]),
            ("A-5", &["A-4"]),
        ]);
        queue.move_after("A-4", "A-1").unwrap();
        assert_eq!(keys(&queue), ["A-1", "A-4", "A-2", "A-3", "A-5"]);
        let after = |key: &str| queue.ticket(key).unwrap().after.clone();
        assert_eq!(after("A-4"), ["A-1"]);
        assert_eq!(after("A-2"), ["A-4"], "what waited for A-1 comes after it");
        assert_eq!(after("A-3"), ["A-2"]);
        assert_eq!(
            after("A-5"),
            ["A-3"],
            "what waited for it waits for what it waited for"
        );
    }

    #[test]
    fn a_ticket_being_built_keeps_what_it_waits_for_when_another_is_moved() {
        let mut queue = queue(&[("A-1", &[]), ("A-2", &["A-1"]), ("A-3", &[])]);
        queue.ticket_mut("A-2").unwrap().run = Some("r".into());
        queue.move_after("A-3", "A-1").unwrap();
        assert_eq!(queue.ticket("A-2").unwrap().after, ["A-1"]);
    }

    #[test]
    fn a_move_that_makes_no_sense_changes_nothing() {
        let mut queue = queue(&[("A-1", &[]), ("A-2", &["A-1"]), ("A-3", &["A-2"])]);
        queue.ticket_mut("A-1").unwrap().end = Some(End::Merged);
        queue.made("A-1", vec![ticket("A-7", &[])]);
        let mut said = |key: &str, after: &str| {
            let before = queue.clone();
            let why = queue.move_after(key, after).unwrap_err().to_string();
            assert_eq!(queue, before);
            why
        };
        assert!(said("A-9", "A-1").contains("A-9 is not in the queue"));
        assert!(said("A-3", "A-9").contains("A-9 is not in the queue"));
        assert!(said("A-3", "A-3").contains("after itself"));
        assert!(said("A-1", "A-3").contains("A-1 is merged"));
        // A-2 waits for A-1 with all that was made from it, and so for A-7.
        assert!(said("A-7", "A-2").contains("would wait for each other"));
        queue.ticket_mut("A-2").unwrap().run = Some("r".into());
        let why = queue.move_after("A-2", "A-7").unwrap_err().to_string();
        assert!(why.contains("A-2 has a run"), "{why}");
    }

    #[test]
    fn what_makes_no_sense_is_refused() {
        let mut queue = queue(&[("A-1", &[]), ("A-2", &["A-1"])]);
        let mut said = |change: &dyn Fn(&mut Queue) -> Result<(), Error>| {
            let before = queue.clone();
            let why = change(&mut queue).unwrap_err().to_string();
            assert_eq!(queue, before);
            why
        };
        assert!(said(&|q| q.add(ticket("A-1", &[]))).contains("already"));
        assert!(said(&|q| q.add(ticket("A-3", &["X-9"]))).contains("X-9 is not in the queue"));
        assert!(said(&|q| q.add(ticket("../x", &[]))).contains("no ticket key"));
        assert!(said(&|q| q.remove("A-1")).contains("A-2 waits for A-1"));
        assert!(said(&|q| q.remove("A-9")).contains("not in the queue"));
        queue.ticket_mut("A-1").unwrap().end = Some(End::Merged);
        assert!(queue.again("A-1").is_err());
        queue.remove("A-1").unwrap();
        assert_eq!(queue.tickets[0].after, Vec::<String>::new());
        assert_eq!(queue.idea_key(), "idea-1");
    }
}

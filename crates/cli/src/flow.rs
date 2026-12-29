//! `factory flow`: a factory's stages as a list, and where a run is in it (DESIGN §3). Like
//! `watch` it reads the run's files and changes nothing.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::io::{self, IsTerminal, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use clap::Args;
use crossterm::event::{self, Event as Input, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::{cursor, execute, queue, style, terminal};
use runtime::{
    Beside, DriverLock, Event, Kind, Look, Mark, Moment, Phase, Row, Stats, Store, flow, outline,
};

use crate::items;
use crate::logs::{Follow, entries, missing};
use crate::queue::standing;
use crate::run::{
    Fail, cut, headline, load, product, resolve_or_last, run_factory, status_word, took,
};
use crate::stats::{agents, now, stages};
use crate::watch::{driver, how_to_answer, not_a_worker, printable};

const POLL: Duration = Duration::from_secs(1);
/// Looks per look at the process table, which starts a program.
const DRIVER_EVERY: u64 = 5;
/// A worker's `pid` file is written a moment after its stage has started.
const PID_GRACE: u64 = 3_000;
/// Columns when the output is no terminal.
const WIDTH: usize = 100;
/// Between two looks at all runs, which read more than one.
const OVERVIEW_EVERY: Duration = Duration::from_secs(5);
/// Lines of a log that can be scrolled back to; `factory logs` has them all.
const LOG_LINES: usize = 5_000;
/// The title of a page and the empty line under it.
const HEAD_LINES: usize = 2;

#[derive(Args, Debug)]
pub struct FlowArgs {
    /// The run [default: the only unfinished run, or else the last one].
    #[arg(conflicts_with = "factory")]
    run: Option<String>,
    /// Show the stages of the factory in this directory instead of a run.
    #[arg(long, value_name = "DIR")]
    factory: Option<PathBuf>,
    /// Start with the timeline: when each stage ran, and what ran beside it.
    #[arg(long, conflicts_with = "factory")]
    timeline: bool,
    /// Every stage still to come, instead of the next one and a count.
    #[arg(long)]
    all: bool,
    /// Print it once, also on a terminal.
    #[arg(long)]
    once: bool,
}

pub fn run(args: &FlowArgs) -> ExitCode {
    match show(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Fail(code, message)) => {
            eprintln!("factory flow: {message}");
            ExitCode::from(code)
        }
    }
}

fn show(args: &FlowArgs) -> Result<(), Fail> {
    let screen = io::stdout().is_terminal();
    let colour = screen && std::env::var_os("NO_COLOR").is_none();
    if let Some(dir) = &args.factory {
        let factory = load(dir, 1)?;
        let rows = outline(&factory.blueprint);
        let mut lines = vec![
            format!("{} {}", factory.name, factory.version),
            String::new(),
        ];
        lines.extend(list(&rows, true, None, width(screen), colour).0);
        println!("{}", lines.join("\n"));
        return Ok(());
    }
    not_a_worker()?;
    let repo = product()?;
    let view = View {
        timeline: args.timeline,
        all: args.all,
        ..View::default()
    };
    let watched = match one(&repo, args.run.clone())? {
        Some(store) => Some(Watched::open(repo.clone(), store)?),
        None => None,
    };
    if args.once || !screen || !io::stdin().is_terminal() {
        let lines = match watched {
            Some(mut watched) => watched.look()?.lines(&view, width(screen), colour).0,
            None => Overview::new(repo)
                .look()?
                .lines(None, width(screen), colour),
        };
        println!("{}", lines.join("\n"));
        return Ok(());
    }
    let mut live = Live {
        overview: watched.is_none().then(|| Overview::new(repo.clone())),
        chosen: 0,
        watched,
        view,
        log: None,
        said: None,
        colour,
        repo,
    };
    let last = {
        let _screen = Screen::enter()?;
        live.run()?
    };
    // What the person last saw stays behind in their terminal.
    println!("{}", last.join("\n"));
    Ok(())
}

/// The run to show; `None` when there are several, or tickets that wait: then the list of them.
fn one(repo: &Path, run: Option<String>) -> Result<Option<Store>, Fail> {
    if run.is_none() {
        let entries = Overview::new(repo.to_path_buf()).look()?.entries;
        if entries.len() > 1 || entries.iter().any(|entry| !entry.active) {
            return Ok(None);
        }
    }
    let store = resolve_or_last(repo, run).map_err(|Fail(code, message)| {
        Fail(
            code,
            format!("{message}; `--factory <dir>` shows a factory's stages"),
        )
    })?;
    Ok(Some(store))
}

fn width(screen: bool) -> usize {
    match terminal::size() {
        Ok((columns, _)) if screen && columns > 0 => columns.into(),
        _ => WIDTH,
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Panel {
    #[default]
    Closed,
    Agents,
    Stages,
}

#[derive(Default)]
struct View {
    timeline: bool,
    all: bool,
    panel: Panel,
    /// The stage the person has chosen.
    chosen: Option<String>,
}

// ---- the live screen

/// The terminal as the live screen needs it, put back however the screen ends.
struct Screen;

impl Screen {
    fn enter() -> Result<Screen, Fail> {
        terminal::enable_raw_mode().map_err(terminal_failed)?;
        let screen = Screen;
        execute!(io::stdout(), terminal::EnterAlternateScreen, cursor::Hide)
            .map_err(terminal_failed)?;
        Ok(screen)
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), cursor::Show, terminal::LeaveAlternateScreen);
        let _ = terminal::disable_raw_mode();
    }
}

fn terminal_failed(error: io::Error) -> Fail {
    Fail::usage(format!("the terminal: {error}"))
}

/// The list of runs, a run opened from it or shown alone, and the log of one of its stages: the
/// innermost one that is open is on the screen.
struct Live {
    repo: PathBuf,
    colour: bool,
    overview: Option<Overview>,
    /// The entry of the overview that is chosen.
    chosen: usize,
    watched: Option<Watched>,
    view: View,
    log: Option<Log>,
    /// Why the last key did nothing.
    said: Option<String>,
}

struct Page {
    lines: Vec<String>,
    /// The line that has to be in sight.
    focus: usize,
    keys: &'static str,
    /// What the arrows go through: the runs, or the stages that have started.
    choices: Vec<String>,
}

struct Log {
    stage: String,
    round: u64,
    follow: Follow,
    lines: VecDeque<String>,
    there: bool,
    /// Lines scrolled back from the end.
    back: usize,
}

impl Log {
    fn open(store: &Store, stage: &str, round: u64) -> Log {
        Log {
            stage: stage.to_string(),
            round,
            follow: Follow::new(&store.worker_dir(stage, round)),
            lines: VecDeque::new(),
            there: false,
            back: 0,
        }
    }
}

impl Live {
    fn run(&mut self) -> Result<Vec<String>, Fail> {
        loop {
            let mut page = self.page()?;
            if let Some(said) = self.said.take() {
                page.lines.extend([String::new(), said]);
            }
            draw(&page).map_err(terminal_failed)?;
            if !event::poll(POLL).map_err(terminal_failed)? {
                continue;
            }
            let Input::Key(key) = event::read().map_err(terminal_failed)? else {
                continue;
            };
            if key.kind != KeyEventKind::Press {
                continue;
            }
            let control = key.modifiers.contains(KeyModifiers::CONTROL);
            match key.code {
                KeyCode::Char('c') if control => return Ok(page.lines),
                KeyCode::Char('q') => return Ok(page.lines),
                KeyCode::Esc if !self.leave() => return Ok(page.lines),
                code => self.press(code, &page.choices)?,
            }
        }
    }

    /// Back to what was on the screen before; `false` when nothing was.
    fn leave(&mut self) -> bool {
        if self.log.take().is_some() {
            return true;
        }
        if self.overview.is_some() && self.watched.take().is_some() {
            self.view.chosen = None;
            return true;
        }
        false
    }

    fn page(&mut self) -> Result<Page, Fail> {
        let width = width(true);
        if let (Some(watched), Some(log)) = (&self.watched, &mut self.log) {
            return log_page(watched, log, width);
        }
        if let Some(watched) = &mut self.watched {
            let seen = watched.look()?;
            let (lines, focus) = seen.lines(&self.view, width, self.colour);
            let started = seen.rows.iter().filter(|row| row.round > 0);
            return Ok(Page {
                lines,
                focus,
                keys: "↑↓ choose, enter its log   t timeline   tab stats   a all stages   esc back   q quit",
                choices: started.map(|row| row.stage.clone()).collect(),
            });
        }
        let Some(overview) = &mut self.overview else {
            return Err(Fail::usage("nothing to show"));
        };
        let runs = overview.look()?;
        self.chosen = self.chosen.min(runs.entries.len().saturating_sub(1));
        Ok(Page {
            lines: runs.lines(Some(self.chosen), width, self.colour),
            focus: self.chosen + HEAD_LINES,
            keys: "↑↓ choose, enter opens the run   q quit",
            choices: runs
                .entries
                .iter()
                .map(|e| e.run.clone().unwrap_or_default())
                .collect(),
        })
    }

    fn press(&mut self, key: KeyCode, choices: &[String]) -> Result<(), Fail> {
        if let (Some(watched), Some(log)) = (&self.watched, &mut self.log) {
            let page = log_room();
            match key {
                KeyCode::Up => log.back += 1,
                KeyCode::Down => log.back = log.back.saturating_sub(1),
                KeyCode::PageUp => log.back += page,
                KeyCode::PageDown => log.back = log.back.saturating_sub(page),
                KeyCode::Home => log.back = usize::MAX,
                KeyCode::End => log.back = 0,
                KeyCode::Left if log.round > 1 => {
                    *log = Log::open(&watched.store, &log.stage, log.round - 1);
                }
                KeyCode::Right if log.round < watched.round(&log.stage)? => {
                    *log = Log::open(&watched.store, &log.stage, log.round + 1);
                }
                _ => {}
            }
            return Ok(());
        }
        let last = choices.len().saturating_sub(1);
        if let Some(watched) = &self.watched {
            let view = &mut self.view;
            let at = |name: &String| choices.iter().position(|choice| choice == name);
            let at = view.chosen.as_ref().and_then(at);
            match key {
                KeyCode::Char('t') => view.timeline = !view.timeline,
                KeyCode::Char('a') => view.all = !view.all,
                KeyCode::Tab => {
                    view.panel = match view.panel {
                        Panel::Closed => Panel::Agents,
                        Panel::Agents => Panel::Stages,
                        Panel::Stages => Panel::Closed,
                    }
                }
                KeyCode::Up => {
                    let up = at.map_or(last, |at| at.saturating_sub(1));
                    view.chosen = choices.get(up).cloned();
                }
                KeyCode::Down => {
                    let down = at.map_or(0, |at| (at + 1).min(last));
                    view.chosen = choices.get(down).cloned();
                }
                KeyCode::Enter => match at.and_then(|at| choices.get(at)) {
                    Some(stage) => {
                        self.log = Some(Log::open(&watched.store, stage, watched.round(stage)?));
                    }
                    None => self.said = Some("choose a stage with ↑ and ↓ first".to_string()),
                },
                _ => {}
            }
            return Ok(());
        }
        match key {
            KeyCode::Up => self.chosen = self.chosen.saturating_sub(1),
            KeyCode::Down => self.chosen = (self.chosen + 1).min(last),
            KeyCode::Enter => match choices.get(self.chosen).filter(|run| !run.is_empty()) {
                Some(run) => match self.open(run) {
                    Ok(watched) => self.watched = Some(watched),
                    // One that can't be read is no reason to close the list.
                    Err(Fail(_, why)) => self.said = Some(printable(&why)),
                },
                None => self.said = Some("it has no run yet".to_string()),
            },
            _ => {}
        }
        Ok(())
    }

    fn open(&self, run: &str) -> Result<Watched, Fail> {
        let store = resolve_or_last(&self.repo, Some(run.to_string()))?;
        let mut watched = Watched::open(self.repo.clone(), store)?;
        watched.look()?;
        Ok(watched)
    }
}

/// Lines of a log on the screen: all but its head and the keys.
fn log_room() -> usize {
    let height = terminal::size().map_or(24, |(_, height)| height);
    usize::from(height).saturating_sub(HEAD_LINES + 2).max(1)
}

fn log_page(watched: &Watched, log: &mut Log, width: usize) -> Result<Page, Fail> {
    let lines = &mut log.lines;
    let read = log.follow.read(|line| {
        lines.extend(entries(line));
        let over = lines.len().saturating_sub(LOG_LINES);
        lines.drain(..over);
    });
    log.there |= read.map_err(|e| Fail::usage(format!("the log of {}: {e}", log.stage)))?;
    let rounds = watched.round(&log.stage)?;
    let mut page = vec![format!("{}   round {} of {rounds}", log.stage, log.round)];
    page.push(String::new());
    if !log.there {
        page.push(missing(&watched.store.worker_dir(&log.stage, log.round)).to_string());
    }
    let wrapped: Vec<String> = log.lines.iter().flat_map(|l| wrap(l, width)).collect();
    let room = log_room();
    log.back = log.back.min(wrapped.len().saturating_sub(room));
    let end = wrapped.len() - log.back;
    page.extend_from_slice(&wrapped[end.saturating_sub(room)..end]);
    Ok(Page {
        lines: page,
        focus: 0,
        keys: "↑↓ scroll   end newest   ←→ round   esc back   q quit",
        choices: Vec::new(),
    })
}

/// A line in as many as it takes, broken at spaces where it can.
fn wrap(line: &str, width: usize) -> Vec<String> {
    let width = width.max(10);
    let mut rest: Vec<char> = line.chars().collect();
    let mut lines = Vec::new();
    while rest.len() > width {
        let space = rest[..width].iter().rposition(|c| *c == ' ');
        let at = space.filter(|at| *at > width / 2).unwrap_or(width);
        let after = rest.split_off(at);
        lines.push(rest.into_iter().collect());
        rest = after.into_iter().skip_while(|c| *c == ' ').collect();
    }
    lines.push(rest.into_iter().collect());
    lines
}

/// Written over what was there, line by line: clearing the screen first makes it flicker.
fn draw(page: &Page) -> io::Result<()> {
    let mut out = io::stdout().lock();
    let (width, height) = terminal::size()?;
    let room = usize::from(height).saturating_sub(2).max(1);
    let above = (page.focus + 1).saturating_sub(room);
    queue!(out, cursor::MoveTo(0, 0))?;
    for line in page.lines.iter().skip(above).take(room) {
        queue!(
            out,
            style::Print(line),
            terminal::Clear(terminal::ClearType::UntilNewLine),
            style::Print("\r\n")
        )?;
    }
    queue!(
        out,
        terminal::Clear(terminal::ClearType::FromCursorDown),
        style::Print("\r\n"),
        style::Print(cut(page.keys, width.into()))
    )?;
    out.flush()
}

// ---- all runs

/// The runs that go on and the tickets that are not merged.
struct Overview {
    repo: PathBuf,
    /// Runs that are over: they stay that way, and there can be many.
    over: BTreeSet<String>,
    runs: Runs,
    looked: Option<Instant>,
}

#[derive(Clone, Default)]
struct Runs {
    entries: Vec<Entry>,
}

#[derive(Clone)]
struct Entry {
    run: Option<String>,
    /// Its run goes on.
    active: bool,
    mark: Mark,
    text: String,
}

impl Overview {
    fn new(repo: PathBuf) -> Overview {
        Overview {
            repo,
            over: BTreeSet::new(),
            runs: Runs::default(),
            looked: None,
        }
    }

    fn look(&mut self) -> Result<Runs, Fail> {
        if self.looked.is_some_and(|at| at.elapsed() < OVERVIEW_EVERY) {
            return Ok(self.runs.clone());
        }
        let mut entries = Vec::new();
        for (id, store) in items::runs(&self.repo) {
            if self.over.contains(&id) {
                continue;
            }
            // One that can't be read is `run status`'s to report.
            let Ok(Some(look)) = runtime::look(&store) else {
                continue;
            };
            if look.run.status.finished() || look.run.again.is_some() {
                self.over.insert(id);
                continue;
            }
            let driven = matches!(driver(&self.repo, &store)?, DriverLock::Held(_));
            entries.push(active(id, &look, driven));
        }
        for (run, line) in standing(&self.repo)? {
            if run.is_none() || !entries.iter().any(|entry| entry.run == run) {
                entries.push(Entry {
                    run,
                    active: false,
                    mark: Mark::Waiting,
                    text: line,
                });
            }
        }
        self.runs = Runs { entries };
        self.looked = Some(Instant::now());
        Ok(self.runs.clone())
    }
}

fn active(id: String, look: &Look, driven: bool) -> Entry {
    let (mark, how) = match (look.open.is_empty(), driven) {
        (false, _) => (Mark::NeedsYou, "needs you"),
        (true, true) => (Mark::Running, "running"),
        (true, false) => (Mark::Stopped, "nobody drives it"),
    };
    let name = look.run.ticket.as_deref().unwrap_or(&id);
    let now = now();
    let mut text = format!("{name}   {how}");
    if !look.run.current.is_empty() {
        text.push_str(&format!(": {}", look.run.current.join(", ")));
    }
    text.push_str(&format!(
        "   {}",
        took(now.saturating_sub(began(look, now)))
    ));
    if let Some(cost) = cost(look) {
        text.push_str(&format!("   ${cost:.2}"));
    }
    Entry {
        run: Some(id),
        active: true,
        mark,
        text,
    }
}

impl Runs {
    fn lines(&self, chosen: Option<usize>, width: usize, colour: bool) -> Vec<String> {
        let active = self.entries.iter().filter(|entry| entry.active).count();
        let waiting = self.entries.len() - active;
        let plural = |n: usize, what: &str| match n {
            1 => format!("1 {what}"),
            n => format!("{n} {what}s"),
        };
        let head = format!(
            "{} going on, {} besides",
            plural(active, "run"),
            plural(waiting, "ticket")
        );
        let mut lines = vec![paint(&head, "1", colour), String::new()];
        for (at, entry) in self.entries.iter().enumerate() {
            let (sign, tone) = sign(entry.mark);
            let text = cut(&printable(&entry.text), width.saturating_sub(2).max(1));
            lines.push(match chosen == Some(at) {
                true => paint(&format!("{sign} {text}"), CHOSEN, true),
                false => format!("{} {text}", paint(sign, tone, colour)),
            });
        }
        lines
    }
}

// ---- one look at the run

struct Watched {
    repo: PathBuf,
    store: Store,
    blueprint: profile::Blueprint,
    driver: DriverLock,
    tick: u64,
}

struct Seen {
    look: Look,
    rows: Vec<Row>,
    moment: Moment,
    driver: DriverLock,
}

impl Watched {
    fn open(repo: PathBuf, store: Store) -> Result<Watched, Fail> {
        // The factory the run keeps: the one it was started with, whatever has changed since.
        let factory = run_factory(&store, &store.state()?).map_err(Fail::usage)?;
        Ok(Watched {
            repo,
            store,
            blueprint: factory.blueprint,
            driver: DriverLock::Absent,
            tick: 0,
        })
    }

    fn look(&mut self) -> Result<Seen, Fail> {
        // Before the events: a driver that ended since has written its last by then.
        if self.tick.is_multiple_of(DRIVER_EVERY) {
            self.driver = driver(&self.repo, &self.store)?;
        }
        self.tick += 1;
        let look = runtime::look(&self.store)?
            .ok_or_else(|| Fail::usage("the run is just being created"))?;
        let now = now();
        let moment = Moment {
            now,
            driven: matches!(self.driver, DriverLock::Held(_)),
            ended: ended(&self.store, &look, now),
        };
        Ok(Seen {
            rows: flow(&self.blueprint, &look, &moment),
            look,
            moment,
            driver: self.driver,
        })
    }
}

impl Watched {
    /// The stage's last round.
    fn round(&self, stage: &str) -> Result<u64, Fail> {
        Ok(self.store.state()?.stage(stage).round)
    }
}

fn epoch_millis(time: SystemTime) -> u64 {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
}

/// The running stages whose worker has ended: its launcher removes its `pid` file then, which is
/// also the last change to its directory.
fn ended(store: &Store, look: &Look, now: u64) -> BTreeMap<String, u64> {
    let running = look
        .run
        .stages
        .iter()
        .filter(|(_, s)| s.phase == Phase::Running);
    let gone = |dir: &Path| {
        if dir.join("pid").exists() {
            return None;
        }
        let changed = epoch_millis(fs::metadata(dir).ok()?.modified().ok()?);
        (now.saturating_sub(changed) >= PID_GRACE).then_some(changed)
    };
    running
        .filter_map(|(name, s)| Some((name.clone(), gone(&store.worker_dir(name, s.round))?)))
        .collect()
}

impl Seen {
    /// With the line of the chosen stage.
    fn lines(&self, view: &View, width: usize, colour: bool) -> (Vec<String>, usize) {
        let mut lines = self.head(colour);
        lines.push(String::new());
        let mut focus = 0;
        if view.timeline {
            lines.extend(timeline(
                &self.rows,
                self.began(),
                self.until(),
                width,
                colour,
            ));
        } else {
            let all = view.all || self.look.run.status.finished();
            let chosen = view.chosen.as_deref();
            let (list, at) = list(&self.rows, all, chosen, width, colour);
            focus = at.map_or(0, |at| lines.len() + at);
            lines.extend(list);
        }
        let stats = || Stats::of(&runtime::own(&self.look.events), self.moment.now);
        let panel = match view.panel {
            Panel::Closed => Vec::new(),
            Panel::Agents => agents(&stats()),
            Panel::Stages => stages(&stats()),
        };
        if !panel.is_empty() {
            lines.push(String::new());
        }
        lines.extend(panel.iter().map(|line| cut(line, width)));
        for item in &self.look.open {
            let first = item.prompt.lines().next().unwrap_or_default();
            lines.push(String::new());
            lines.push(cut(&printable(first), width));
            // Whole, however long: a command cut short can't be copied.
            lines.push(printable(how_to_answer(item).trim_end()));
        }
        (lines, focus)
    }

    fn head(&self, colour: bool) -> Vec<String> {
        let run = &self.look.run;
        let mut line = match &run.ticket {
            Some(ticket) => format!("{ticket}   run {}", run.id),
            None => format!("run {}", run.id),
        };
        line.push_str(&format!(
            "   {}   {}",
            status_word(run),
            took(self.until().saturating_sub(self.began()))
        ));
        if let Some(cost) = cost(&self.look) {
            line.push_str(&format!("   ${cost:.2}"));
        }
        let mut lines = vec![paint(&printable(&line), "1", colour)];
        let undriven = !run.status.finished() && !self.moment.driven;
        if undriven {
            lines.push(headline(run, Some(self.driver)).trim_end().to_string());
        }
        if let Some(failure) = &run.failure {
            lines.push(printable(failure.lines().next().unwrap_or_default()));
        }
        lines
    }

    fn began(&self) -> u64 {
        began(&self.look, self.moment.now)
    }

    /// Now, or when the run ended.
    fn until(&self) -> u64 {
        if !self.look.run.status.finished() {
            return self.moment.now;
        }
        let end =
            |r: &&runtime::Record| matches!(r.event, Event::RunDone | Event::RunFailed { .. });
        let ended = self.look.events.iter().find(end);
        ended
            .and_then(runtime::Record::at_millis)
            .unwrap_or(self.moment.now)
    }
}

fn began(look: &Look, now: u64) -> u64 {
    let first = look.events.first();
    first.and_then(runtime::Record::at_millis).unwrap_or(now)
}

/// What the ended workers cost; `None` when none of them said.
fn cost(look: &Look) -> Option<f64> {
    let costs = look.events.iter().filter_map(|record| match record.event {
        Event::WorkerExited { cost_usd, .. } | Event::ChoiceExited { cost_usd, .. } => cost_usd,
        _ => None,
    });
    costs.fold(None, |sum, cost| Some(sum.unwrap_or(0.0) + cost))
}

// ---- the list

/// The rows as lines, and at which the chosen stage is.
fn list(
    rows: &[Row],
    all: bool,
    chosen: Option<&str>,
    width: usize,
    colour: bool,
) -> (Vec<String>, Option<usize>) {
    let names = widest(rows.iter().map(|row| &row.stage));
    let workers = widest(rows.iter().map(|row| &row.worker));
    let mut lines = Vec::new();
    let mut at = None;
    let mut to_come = 0;
    for row in rows {
        if row.mark == Mark::Waiting && row.note.is_empty() && !all {
            to_come += 1;
            // One that is folded alone would save no line.
            if to_come > 1 {
                continue;
            }
        }
        if chosen == Some(row.stage.as_str()) {
            at = Some(lines.len());
            let line = list_line(row, names, workers, width, false);
            lines.push(paint(&line, CHOSEN, true));
        } else {
            lines.push(list_line(row, names, workers, width, colour));
        }
    }
    if to_come > 1 {
        let more = to_come - 1;
        let plural = if more == 1 { "" } else { "s" };
        let line = format!("· at most {more} more stage{plural}");
        lines.push(paint(&line, DIM, colour));
    }
    (lines, at)
}

fn list_line(row: &Row, names: usize, workers: usize, width: usize, colour: bool) -> String {
    let (sign, tone) = sign(row.mark);
    let beside = match row.beside {
        Beside::Alone => "",
        Beside::Among => "├ ",
        Beside::Last => "└ ",
    };
    let name = format!("{beside}{}", row.stage);
    let time = match row.spent {
        0 => String::new(),
        spent => took(spent),
    };
    let mut note = row.note.clone();
    if row.round > 1 {
        let round = format!("round {}", row.round);
        note = match note.is_empty() {
            true => round,
            false => format!("{round}, {note}"),
        };
    }
    let names = names + 2;
    let facts = format!("{name:<names$}  {:<workers$}  {time:>10}", row.worker);
    let used = facts.chars().count() + 5;
    let note = cut(&printable(&note), width.saturating_sub(used).max(1));
    let facts = match row.mark {
        Mark::Waiting => paint(&facts, DIM, colour),
        _ => facts,
    };
    let line = format!(
        "{} {facts}   {}",
        paint(sign, tone, colour),
        paint(&note, tone, colour)
    );
    line.trim_end().to_string()
}

const DIM: &str = "2";
/// The other way round, which is no colour.
const CHOSEN: &str = "7";

fn sign(mark: Mark) -> (&'static str, &'static str) {
    match mark {
        Mark::Waiting => ("·", DIM),
        Mark::Running => ("●", "36"),
        Mark::Ended => ("○", "32"),
        Mark::Stopped => ("■", "33"),
        Mark::NeedsYou => ("?", "1;33"),
        Mark::Passed => ("✓", "32"),
        Mark::Failed => ("✗", "31"),
        Mark::Skipped => ("-", DIM),
    }
}

fn paint(text: &str, tone: &str, colour: bool) -> String {
    match colour && !text.is_empty() {
        true => format!("\u{1b}[{tone}m{text}\u{1b}[0m"),
        false => text.to_string(),
    }
}

fn widest<'a>(texts: impl Iterator<Item = &'a String>) -> usize {
    texts.map(|text| text.chars().count()).max().unwrap_or(0)
}

// ---- the timeline

/// Minutes between two ticks, the first that leaves room for its label.
const STEPS: [u64; 12] = [1, 2, 5, 10, 15, 30, 60, 120, 240, 480, 1_440, 10_080];
const TICK_ROOM: u64 = 10;

fn timeline(rows: &[Row], began: u64, until: u64, width: usize, colour: bool) -> Vec<String> {
    let ran: Vec<&Row> = rows.iter().filter(|row| !row.spans.is_empty()).collect();
    if ran.is_empty() {
        return vec!["nothing has run yet".to_string()];
    }
    let names = widest(ran.iter().map(|row| &row.stage));
    let cells = width.saturating_sub(names + 3).max(20) as u64;
    let total = until.saturating_sub(began).max(1);
    let cell = |at: u64| (at.saturating_sub(began).min(total) * cells / total).min(cells - 1);
    let mut lines = Vec::new();
    for row in ran {
        let mut line = vec![None; cells as usize];
        for span in &row.spans {
            // The last cell is the one it ends in, unless it ends where the next begins.
            let (from, to) = (cell(span.from), cell(span.to.saturating_sub(1)));
            for at in from..=to.max(from) {
                line[at as usize] = Some(span.kind);
            }
        }
        let (_, tone) = sign(row.mark);
        let bar: String = line
            .into_iter()
            .map(|kind| match kind {
                None => " ",
                Some(Kind::Work) => "█",
                Some(Kind::Check) => "▒",
                Some(Kind::Person) => "·",
            })
            .collect();
        let bar = paint(bar.trim_end(), tone, colour);
        lines.push(format!("{:<names$}  {bar}", row.stage));
    }
    lines.extend(axis(total, cells, names, colour));
    let legend = "█ agent   ▒ checks   · waiting for you";
    lines.push(format!("{:names$}  {}", "", paint(legend, DIM, colour)));
    lines
}

fn axis(total: u64, cells: u64, names: usize, colour: bool) -> [String; 2] {
    let minute = 60_000;
    // Past the last step, weeks at a time: a run can lie waiting for months.
    let weeks = (2..).map(|n| n * STEPS[STEPS.len() - 1]);
    let step = STEPS
        .into_iter()
        .chain(weeks)
        .find(|step| step * minute * cells / total >= TICK_ROOM)
        .unwrap_or(total)
        * minute;
    let (mut ticks, mut labels) = (String::new(), String::new());
    for at in (0..).map(|n| n * step).take_while(|at| *at < total) {
        let cell = (at * cells / total) as usize;
        ticks.extend(std::iter::repeat_n('─', cell - ticks.chars().count()));
        ticks.push('▏');
        let label = took(at);
        let written = labels.chars().count();
        let free = written == 0 || written < cell;
        if free && cell + label.chars().count() <= cells as usize {
            labels.push_str(&" ".repeat(cell - written));
            labels.push_str(&label);
        }
    }
    ticks.extend(std::iter::repeat_n(
        '─',
        cells as usize - ticks.chars().count(),
    ));
    [ticks, labels].map(|line| format!("{:names$}  {}", "", paint(&line, DIM, colour)))
}

#[cfg(test)]
mod tests {
    use runtime::Span;

    use super::*;

    const MINUTE: u64 = 60_000;

    fn row(stage: &str, beside: Beside, mark: Mark, minutes: &[(u64, u64)]) -> Row {
        let span = |(from, to): &(u64, u64)| Span {
            from: from * MINUTE,
            to: to * MINUTE,
            kind: Kind::Work,
        };
        let spans: Vec<Span> = minutes.iter().map(span).collect();
        Row {
            stage: stage.to_string(),
            worker: "w".to_string(),
            beside,
            mark,
            round: 1,
            spent: spans.iter().map(|s| s.to - s.from).sum(),
            note: String::new(),
            spans,
        }
    }

    fn rows() -> Vec<Row> {
        vec![
            row("prepare", Beside::Alone, Mark::Passed, &[(0, 2)]),
            Row {
                round: 2,
                note: "running".to_string(),
                ..row("build", Beside::Among, Mark::Running, &[(2, 20), (36, 40)])
            },
            row("tests", Beside::Last, Mark::Passed, &[(2, 11)]),
            row("risk", Beside::Alone, Mark::Waiting, &[]),
            row("review", Beside::Alone, Mark::Waiting, &[]),
            row("handover", Beside::Alone, Mark::Waiting, &[]),
        ]
    }

    #[test]
    fn the_list_has_a_line_per_stage_and_folds_what_is_to_come() {
        assert_eq!(
            list(&rows(), false, None, 80, false).0,
            [
                "✓ prepare     w       2 min",
                "● ├ build     w      22 min   round 2, running",
                "✓ └ tests     w       9 min",
                "· risk        w",
                "· at most 2 more stages",
            ]
        );
        assert_eq!(list(&rows(), true, None, 80, false).0.len(), 6);
        let (lines, at) = list(&rows(), false, Some("tests"), 80, false);
        assert_eq!(at, Some(2));
        assert!(lines[2].starts_with("\u{1b}[7m✓ └ tests"), "{lines:?}");
    }

    #[test]
    fn no_line_is_wider_than_the_terminal() {
        let mut rows = rows();
        rows[1].note = "a very long note ".repeat(20);
        for line in list(&rows, true, None, 60, false).0 {
            assert!(line.chars().count() <= 60, "{line}");
        }
        for line in timeline(&rows, 0, 40 * MINUTE, 60, false) {
            assert!(line.chars().count() <= 60, "{line}");
        }
    }

    #[test]
    fn a_long_line_of_a_log_goes_on_below() {
        assert_eq!(wrap("one two three four", 10), ["one two", "three four"]);
        assert_eq!(wrap("", 10), [""]);
        assert_eq!(wrap(&"x".repeat(25), 10).len(), 3);
    }

    #[test]
    fn a_note_cannot_drive_the_terminal() {
        let mut rows = rows();
        rows[1].note = "\u{1b}]52;c;x\u{7}".to_string();
        let text = list(&rows, true, None, 80, false).0.join("\n");
        assert!(!text.contains(['\u{1b}', '\u{7}']), "{text:?}");
    }

    #[test]
    fn the_timeline_puts_what_ran_together_under_each_other() {
        // 40 cells for 40 minutes.
        let lines = timeline(&rows(), 0, 40 * MINUTE, 50, false);
        assert_eq!(
            lines[..5],
            [
                "prepare  ██",
                "build      ██████████████████                ████",
                "tests      █████████",
                "         ▏─────────▏─────────▏─────────▏─────────",
                "         0 s       10 min    20 min    30 min",
            ]
        );
    }

    #[test]
    fn a_timeline_of_any_length_has_an_axis() {
        for minutes in [1, 7, 90, 3_000, 200_000] {
            let rows = [row("build", Beside::Alone, Mark::Passed, &[(0, minutes)])];
            let lines = timeline(&rows, 0, minutes * MINUTE, 80, false);
            assert!(lines[1].contains('▏'), "{minutes}: {lines:?}");
        }
    }
}

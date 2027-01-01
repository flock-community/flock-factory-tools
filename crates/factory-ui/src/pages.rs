//! What each page shows, as JSON. Only what is named here leaves this program: no command lines,
//! no sessions, no paths of files a page could ask for.
//!
//! Nothing here holds the time of the look: what still goes on has the moment it began, and the
//! page counts from there. So an answer changes only when the files do.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::sync::Arc;

use profile::{Factory, Stage};
use runtime::{
    DriverLock, Event, Item, ItemKind, Mark, Moment, Queue, QueueFile, Stand, Status, Store, Ticket,
};
use serde::Serialize;

use crate::board::{Board, Known, Read, Seen};
use crate::discover::Product;
use crate::graph::{Track, tracks};
use crate::rounds::{Round, began_at, followed, rounds};
use crate::words;

/// Characters of a prompt or a ticket that are shown.
const TEXT: usize = 12_000;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Overview {
    products: Vec<Card>,
    factories: Vec<FactoryLink>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Card {
    id: String,
    name: String,
    path: String,
    factory: Option<FactoryLink>,
    /// Somebody works through the queue.
    worked: bool,
    /// Nothing new starts: a person asked for that.
    stopping: bool,
    counts: BTreeMap<&'static str, usize>,
    now: Vec<Active>,
    needs: Vec<Need>,
    /// Finished tickets go to a branch that a person merges.
    onto: Option<OntoBranch>,
    cost_usd: Option<f64>,
    /// Not every cost was recorded.
    cost_partial: bool,
    /// The time of the runs that are over, and when each of the others began.
    millis: u64,
    since: Vec<u64>,
    runs: usize,
    trouble: Option<String>,
}

#[derive(Serialize)]
struct OntoBranch {
    branch: String,
    into: String,
}

/// A factory as a product or a run names it.
#[derive(Serialize)]
struct FactoryLink {
    name: String,
    version: String,
    /// The page of it, if this machine has it.
    page: Option<String>,
    /// The version of that page, when it is another.
    other: Option<String>,
}

/// A run that goes on.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Active {
    run: String,
    ticket: Option<String>,
    title: String,
    began: Option<u64>,
    driven: bool,
    stages: Vec<ActiveStage>,
}

#[derive(Serialize)]
struct ActiveStage {
    name: String,
    round: u64,
}

/// Something that only a person can do.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Need {
    kind: &'static str,
    ticket: Option<String>,
    run: Option<String>,
    title: String,
    stage: Option<String>,
    /// What is asked, or what is wrong.
    text: String,
    /// What to judge it by.
    evidence: Option<String>,
    /// The answer its worker would take.
    suggested: Option<String>,
    link: Option<String>,
    command: Option<String>,
    since: Option<u64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProductPage {
    #[serde(flatten)]
    card: Card,
    tickets: Vec<TicketRow>,
    history: Vec<RunRow>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TicketRow {
    key: String,
    title: String,
    stand: &'static str,
    says: String,
    /// It is an idea or a big ticket that is written out first.
    refines: bool,
    waits_for: Vec<String>,
    run: Option<String>,
    earlier: usize,
    link: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RunRow {
    id: String,
    ticket: Option<String>,
    title: String,
    state: &'static str,
    /// The stages it is in, or why it failed.
    says: String,
    began: Option<u64>,
    ended: Option<u64>,
    cost_usd: Option<f64>,
    factory: String,
    rerun_of: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunPage {
    product: String,
    #[serde(flatten)]
    row: RunRow,
    factory_link: FactoryLink,
    branch: String,
    link: Option<String>,
    failure: Option<String>,
    waited_millis: u64,
    turns: Option<u64>,
    input: String,
    needs: Vec<Need>,
    tracks: Vec<Track>,
    stages: Vec<StagePart>,
    /// The edges it has followed.
    followed: BTreeSet<(String, String)>,
    /// Why there is no flow.
    trouble: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FactoryPage {
    name: String,
    version: String,
    path: String,
    description: String,
    tracks: Vec<Track>,
    stages: Vec<StagePart>,
    trouble: Option<String>,
}

/// A stage: what the spec says of it, and in a run how it is with it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StagePart {
    name: String,
    spec: Option<Spec>,
    live: Option<Live>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Spec {
    worker: String,
    /// Who that is, in the factory's own words.
    about: String,
    model: Option<String>,
    effort: Option<String>,
    skills: Vec<String>,
    needs: Option<String>,
    delivers: Option<String>,
    around: Vec<String>,
    /// What must hold before its worker starts, and after it.
    before: Vec<String>,
    before_back: Option<String>,
    checks: Vec<String>,
    checks_back: Option<String>,
    gates: Vec<GatePart>,
    prompt: String,
}

#[derive(Serialize)]
struct GatePart {
    name: String,
    prompt: String,
    answers: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Live {
    mark: &'static str,
    note: String,
    round: u64,
    /// Milliseconds its worker and checks took, without what goes on now.
    spent: u64,
    /// Since when that goes on.
    since: Option<u64>,
    cost_usd: Option<f64>,
    turns: Option<u64>,
    rounds: Vec<Round>,
}

/// One run with what the pages of its product say of it.
struct Run {
    id: String,
    store: Store,
    read: Arc<Read>,
    driver: DriverLock,
}

impl Run {
    fn seen(&self) -> Option<&Seen> {
        match self.read.as_ref() {
            Read::Run(seen) => Some(seen),
            _ => None,
        }
    }

    fn driven(&self) -> bool {
        matches!(self.driver, DriverLock::Held(_))
    }
}

/// A product at one moment.
struct State {
    queue: Queue,
    trouble: Option<String>,
    worked: bool,
    stopping: bool,
    runs: Vec<Run>,
}

impl State {
    fn of(board: &mut Board, product: &Product) -> State {
        let (queue, trouble) = match board.queue(product) {
            Ok(queue) => (queue, None),
            Err(why) => (Queue::default(), Some(why)),
        };
        let runs = board.runs(product).into_iter().map(|(id, store, read)| {
            let driver = match read.as_ref() {
                Read::Run(seen) => board.driver(&store, seen),
                _ => DriverLock::Absent,
            };
            Run {
                id,
                store,
                read,
                driver,
            }
        });
        State {
            runs: runs.collect(),
            worked: board.worked(product),
            stopping: QueueFile::of(&product.repo).stopping(),
            queue,
            trouble,
        }
    }

    fn run(&self, id: &str) -> Option<&Run> {
        self.runs.iter().find(|run| run.id == id)
    }

    fn stands(&self) -> Vec<(&Ticket, Stand, Option<&Run>)> {
        let tickets = self.queue.tickets.iter();
        tickets
            .map(|ticket| {
                let run = ticket.run.as_deref().and_then(|id| self.run(id));
                let seen = run.and_then(|run| {
                    let seen = run.seen()?;
                    Some((&seen.look, run.driver, seen.answered))
                });
                (ticket, runtime::stand(&self.queue, ticket, seen), run)
            })
            .collect()
    }

    /// What waits for a person: first what holds a run up, then what is ready, then what is wrong.
    fn needs(&self) -> Vec<Need> {
        let mut needs: Vec<Need> = self.runs.iter().rev().flat_map(asked).collect();
        let stands = self.stands();
        let to_merge = |(ticket, stand, run): &(&Ticket, Stand, Option<&Run>)| {
            let Stand::ToMerge {
                pull_request,
                missing,
            } = stand
            else {
                return None;
            };
            let mut need = of_ticket("merge", ticket, *run);
            need.link = pull_request.clone();
            need.text = match (ticket.conflicts, pull_request, missing.last()) {
                (true, ..) => {
                    "Its pull request conflicts: solve that there, or build it again.".into()
                }
                (_, Some(_), _) => "Built and reviewed. Read it and merge it.".into(),
                (_, None, Some(missing)) => {
                    format!(
                        "Done, but there is no pull request yet: {}",
                        words::first_line(&missing.why)
                    )
                }
                (_, None, None) => "Done; the branch is ready to merge.".into(),
            };
            need.command = match (ticket.conflicts, pull_request, &ticket.run) {
                (true, ..) => Some(format!("factory queue again {}", ticket.key)),
                (_, None, Some(run)) if !missing.is_empty() => {
                    Some(format!("factory run publish {run}"))
                }
                _ => None,
            };
            need.since = run.and_then(Run::seen).and_then(|seen| seen.ended);
            Some(need)
        };
        needs.extend(stands.iter().filter_map(to_merge));
        for (ticket, stand, run) in &stands {
            let stuck = matches!(stand, Stand::Next | Stand::Paused);
            let (kind, text) = match stand {
                Stand::Failed(why) => ("failed", why.clone()),
                Stand::Closed => (
                    "failed",
                    "Its pull request was closed without a merge.".to_string(),
                ),
                _ if stuck && ticket.trouble.is_some() => {
                    ("stuck", ticket.trouble.clone().unwrap_or_default())
                }
                _ => continue,
            };
            let mut need = of_ticket(kind, ticket, *run);
            need.text = words::sentence(&words::clean(&text, 500));
            need.command =
                (kind == "failed").then(|| format!("factory queue again {}", ticket.key));
            need.since = run.and_then(Run::seen).and_then(|seen| seen.ended);
            needs.push(need);
        }
        needs.extend(self.runs.iter().filter_map(|run| self.left(run)));
        needs
    }

    /// A run that nobody drives and no queue will go on with.
    fn left(&self, run: &Run) -> Option<Need> {
        let look = &run.seen()?.look;
        let mut tickets = self.queue.tickets.iter();
        let queued = self.worked && tickets.any(|t| t.run.as_deref() == Some(&run.id));
        let over = look.run.status.finished() || look.run.again.is_some();
        if over || run.driven() || queued || !look.open.is_empty() {
            return None;
        }
        let how = match look.run.status {
            Status::Created => "drive",
            _ => "resume",
        };
        Some(Need {
            text: "Nobody drives this run, so nothing happens in it.".to_string(),
            command: Some(format!("factory run {how} {}", run.id)),
            since: run.seen()?.last,
            ..of_run("stuck", run)
        })
    }
}

fn of_run(kind: &'static str, run: &Run) -> Need {
    let state = run.seen().map(|seen| &seen.look.run);
    let ticket = state.and_then(|run| run.ticket.clone());
    Need {
        kind,
        title: state.map_or_else(String::new, |run| {
            words::title(&run.input, ticket.as_deref())
        }),
        ticket,
        run: Some(run.id.clone()),
        stage: None,
        text: String::new(),
        evidence: None,
        suggested: None,
        link: None,
        command: None,
        since: None,
    }
}

fn of_ticket(kind: &'static str, ticket: &Ticket, run: Option<&Run>) -> Need {
    Need {
        kind,
        ticket: Some(ticket.key.clone()),
        run: run.map(|run| run.id.clone()),
        title: words::title(&ticket.input, Some(&ticket.key)),
        stage: None,
        text: String::new(),
        evidence: None,
        suggested: None,
        link: None,
        command: None,
        since: None,
    }
}

/// The run's open questions, gates and escalations.
fn asked(run: &Run) -> Vec<Need> {
    let Some(seen) = run.seen() else {
        return Vec::new();
    };
    let opened = |item: &Item| {
        seen.look
            .events
            .iter()
            .find_map(|record| match &record.event {
                Event::ItemOpened(other) if other.id == item.id => record.at_millis(),
                _ => None,
            })
    };
    let need = |item: &Item| Need {
        stage: item.stage.clone(),
        text: words::clean(&item.prompt, 2_000),
        evidence: Some(words::clean(&item.evidence, TEXT)).filter(|text| !text.trim().is_empty()),
        suggested: item
            .suggested
            .as_deref()
            .map(|text| words::clean(text, 2_000)),
        command: Some(words::how_to_answer(item)),
        since: opened(item),
        ..of_run(
            match item.kind {
                ItemKind::Gate => "gate",
                ItemKind::Question => "question",
                ItemKind::Escalation => "escalation",
            },
            run,
        )
    };
    seen.look.open.iter().map(need).collect()
}

pub(crate) fn overview(board: &mut Board) -> Overview {
    let known = board.factories();
    let products = board.products();
    Overview {
        products: products
            .iter()
            .map(|product| {
                let state = State::of(board, product);
                card(product, &state, &known)
            })
            .collect(),
        factories: known
            .iter()
            .map(|factory| link(&known, &factory.name, &factory.version))
            .collect(),
    }
}

fn card(product: &Product, state: &State, known: &[Known]) -> Card {
    let mut counts = BTreeMap::new();
    for (_, stand, _) in state.stands() {
        *counts.entry(word(&stand)).or_default() += 1;
    }
    let seen: Vec<(&Run, &Seen)> = state
        .runs
        .iter()
        .filter_map(|run| Some((run, run.seen()?)))
        .collect();
    let costs = seen.iter().filter_map(|(_, seen)| seen.total.cost_usd);
    let over = |seen: &Seen| Some(seen.ended?.saturating_sub(seen.began?));
    let goes_on = |seen: &Seen| !seen.look.run.status.finished();
    Card {
        id: product.id.clone(),
        name: product.name.clone(),
        path: product.repo.display().to_string(),
        factory: set_up(product)
            .or_else(|| {
                let of = &seen.first()?.1.look.run.factory;
                Some((of.name.clone(), of.version.clone()))
            })
            .map(|(name, version)| link(known, &name, &version)),
        worked: state.worked,
        stopping: state.stopping,
        counts,
        now: seen
            .iter()
            .filter(|(_, seen)| goes_on(seen) && seen.look.run.again.is_none())
            .map(|(run, seen)| Active {
                run: run.id.clone(),
                ticket: seen.look.run.ticket.clone(),
                title: words::title(&seen.look.run.input, seen.look.run.ticket.as_deref()),
                began: seen.began,
                driven: run.driven(),
                stages: stages_now(seen),
            })
            .collect(),
        needs: state.needs(),
        onto: state.queue.onto.as_ref().map(|onto| OntoBranch {
            branch: onto.branch.clone(),
            into: onto.into.clone(),
        }),
        cost_usd: costs.reduce(|a, b| a + b),
        cost_partial: seen.iter().any(|(_, seen)| seen.total.without_cost > 0),
        millis: seen.iter().filter_map(|(_, seen)| over(seen)).sum(),
        since: seen
            .iter()
            .filter(|(_, s)| goes_on(s))
            .filter_map(|(_, s)| s.began)
            .collect(),
        runs: state.runs.len(),
        trouble: state.trouble.clone(),
    }
}

fn stages_now(seen: &Seen) -> Vec<ActiveStage> {
    let run = &seen.look.run;
    run.current
        .iter()
        .map(|name| ActiveStage {
            name: name.clone(),
            round: run.stage(name).round,
        })
        .collect()
}

/// The factory the product's files are set up for, which its next run uses.
fn set_up(product: &Product) -> Option<(String, String)> {
    let text = fs::read_to_string(product.repo.join(".claude/factory.json")).ok()?;
    let record: serde_json::Value = serde_json::from_str(&text).ok()?;
    let of = |key: &str| Some(record.get("factory")?.get(key)?.as_str()?.to_string());
    Some((of("name")?, of("version")?))
}

/// The page of that factory, else of another version of it.
fn link(known: &[Known], name: &str, version: &str) -> FactoryLink {
    let same = known.iter().filter(|factory| factory.name == name);
    let page = same
        .clone()
        .find(|f| f.version == version)
        .or(same.clone().next());
    FactoryLink {
        name: name.to_string(),
        version: version.to_string(),
        page: page.map(|factory| factory.id.clone()),
        other: page
            .map(|f| f.version.clone())
            .filter(|other| other != version),
    }
}

fn word(stand: &Stand) -> &'static str {
    match stand {
        Stand::Waits(_) => "waits",
        Stand::Next => "next",
        Stand::Building => "building",
        Stand::Asks(_) => "asks",
        Stand::Paused => "paused",
        Stand::Failed(_) => "failed",
        Stand::ToMerge { .. } => "toMerge",
        Stand::Closed => "closed",
        Stand::Merged => "merged",
    }
}

pub(crate) fn product(board: &mut Board, id: &str) -> Option<ProductPage> {
    let product = find(board, id)?;
    let known = board.factories();
    let state = State::of(board, &product);
    Some(ProductPage {
        card: card(&product, &state, &known),
        tickets: state
            .stands()
            .iter()
            .map(|(ticket, stand, run)| row(ticket, stand, *run))
            .collect(),
        history: state.runs.iter().map(run_row).collect(),
    })
}

fn find(board: &mut Board, id: &str) -> Option<Product> {
    board
        .products()
        .iter()
        .find(|product| product.id == id)
        .cloned()
}

fn row(ticket: &Ticket, stand: &Stand, run: Option<&Run>) -> TicketRow {
    let stages = || {
        let seen = run.and_then(Run::seen);
        let names: Vec<String> = seen
            .map(stages_now)
            .into_iter()
            .flatten()
            .map(|s| s.name)
            .collect();
        names.join(" and ")
    };
    let says = match stand {
        Stand::Waits(first) => format!("Waits until {} is merged", first.join(" and ")),
        Stand::Next | Stand::Paused if ticket.trouble.is_some() => {
            format!(
                "Can't go on: {}",
                ticket.trouble.as_deref().unwrap_or_default()
            )
        }
        Stand::Next if ticket.outgrew.is_some() || ticket.split => {
            "Its turn next, to be split".into()
        }
        Stand::Next if ticket.rethink.is_some() => {
            "Its turn next, to be thought through again".into()
        }
        Stand::Next => "Its turn next".into(),
        Stand::Building if ticket.refines => format!("Is being written out: {}", stages()),
        Stand::Building => format!("Is being built: {}", stages()),
        Stand::Asks(_) => "Waits for your answer".into(),
        Stand::Paused => "Goes on when there is a place".into(),
        Stand::Failed(why) => why.clone(),
        Stand::ToMerge { .. } if ticket.conflicts => "Ready, but its pull request conflicts".into(),
        Stand::ToMerge { .. } => "Ready for you to merge".into(),
        Stand::Closed => "Closed without a merge".into(),
        Stand::Merged if !ticket.made.is_empty() => format!("Became {}", ticket.made.join(", ")),
        Stand::Merged => "Merged".into(),
    };
    TicketRow {
        key: ticket.key.clone(),
        title: words::title(&ticket.input, Some(&ticket.key)),
        stand: word(stand),
        says: words::sentence(&words::clean(&says, 500)),
        refines: ticket.refines,
        waits_for: match stand {
            Stand::Waits(first) => first.clone(),
            _ => Vec::new(),
        },
        run: run.map(|run| run.id.clone()),
        earlier: ticket.earlier.len(),
        link: match stand {
            Stand::ToMerge { pull_request, .. } => pull_request.clone(),
            _ => None,
        },
    }
}

fn run_row(run: &Run) -> RunRow {
    let empty = |state, says: String| RunRow {
        id: run.id.clone(),
        ticket: None,
        title: String::new(),
        state,
        says,
        began: None,
        ended: None,
        cost_usd: None,
        factory: String::new(),
        rerun_of: None,
    };
    let seen = match run.read.as_ref() {
        Read::Run(seen) => seen,
        Read::New => return empty("new", "It is just being created".into()),
        Read::Broken(why) => return empty("broken", format!("Its events can't be read: {why}")),
    };
    let state = &seen.look.run;
    let stages: Vec<String> = stages_now(seen)
        .into_iter()
        .map(|stage| stage.name)
        .collect();
    let (word, says) = match state.status {
        Status::Done => ("done", String::new()),
        Status::Failed => {
            let why = state.failure.as_deref().unwrap_or("no reason recorded");
            ("failed", words::clean(words::first_line(why), 500))
        }
        _ if !seen.look.open.is_empty() => ("needsYou", stages.join(", ")),
        _ if run.driven() => ("running", stages.join(", ")),
        _ => ("stopped", stages.join(", ")),
    };
    RunRow {
        ticket: state.ticket.clone(),
        title: words::title(&state.input, state.ticket.as_deref()),
        began: seen.began,
        ended: seen.ended,
        cost_usd: seen.total.cost_usd,
        factory: format!("{} {}", state.factory.name, state.factory.version),
        rerun_of: state
            .again
            .as_ref()
            .map(|again| format!("{} of {}", again.stage, again.run)),
        ..empty(word, says)
    }
}

pub(crate) fn run(board: &mut Board, product: &str, id: &str) -> Option<RunPage> {
    let product = find(board, product)?;
    let known = board.factories();
    let (id, store, read) = board
        .runs(&product)
        .into_iter()
        .find(|(run, ..)| run == id)?;
    let Read::Run(seen) = read.as_ref() else {
        let run = Run {
            id,
            store,
            read,
            driver: DriverLock::Absent,
        };
        let row = run_row(&run);
        return Some(RunPage {
            product: product.name,
            factory_link: link(&known, "", ""),
            branch: String::new(),
            link: None,
            failure: None,
            waited_millis: 0,
            turns: None,
            input: String::new(),
            needs: Vec::new(),
            tracks: Vec::new(),
            stages: Vec::new(),
            followed: BTreeSet::new(),
            trouble: Some(row.says.clone()),
            row,
        });
    };
    let factory = board.factory_of(&store, seen);
    let run = Run {
        id,
        driver: board.driver(&store, seen),
        store,
        read: read.clone(),
    };
    let state = &seen.look.run;
    let factory_ref = factory.as_ref().as_ref();
    Some(RunPage {
        product: product.name,
        row: run_row(&run),
        factory_link: link(&known, &state.factory.name, &state.factory.version),
        branch: state.branch.clone(),
        link: seen
            .look
            .events
            .iter()
            .rev()
            .find_map(|record| match &record.event {
                Event::Published { publication, .. } => publication.pull_request.clone(),
                _ => None,
            }),
        failure: state.failure.as_deref().map(|why| words::clean(why, 4_000)),
        waited_millis: seen.stats.waited_millis,
        turns: seen.total.turns,
        input: words::clean(&state.input, TEXT),
        needs: asked(&run),
        tracks: factory_ref.map_or_else(
            |_| Vec::new(),
            |factory| {
                tracks(
                    &factory.blueprint,
                    Some(state.ticket.is_some()),
                    began_at(&seen.look).as_deref(),
                )
            },
        ),
        stages: stages(factory_ref.ok(), &run, seen),
        followed: followed(&seen.look),
        trouble: factory_ref.err().map(|why| words::clean(why, 1_000)),
    })
}

fn stages(factory: Option<&Factory>, run: &Run, seen: &Seen) -> Vec<StagePart> {
    let blueprint = factory.map(|factory| &factory.blueprint);
    let mut rounds = rounds(blueprint, &seen.look);
    let share = |name: &str| {
        seen.stats
            .stages
            .iter()
            .find(|s| s.share.name == name)
            .map(|s| &s.share)
    };
    let Some(factory) = factory else {
        // Without the spec there is still what happened.
        let names: Vec<String> = seen
            .stats
            .stages
            .iter()
            .map(|s| s.share.name.clone())
            .collect();
        return names
            .into_iter()
            .filter_map(|name| {
                let rounds = rounds.remove(&name)?;
                let share = share(&name);
                Some(StagePart {
                    spec: None,
                    live: Some(Live {
                        mark: match rounds.last().and_then(|round| round.outcome) {
                            Some("done") => "passed",
                            Some("failed") => "failed",
                            _ => "ended",
                        },
                        note: String::new(),
                        round: rounds.last().map_or(0, |round| round.round),
                        spent: share.map_or(0, |share| share.millis),
                        since: None,
                        cost_usd: share.and_then(|share| share.cost_usd),
                        turns: share.and_then(|share| share.turns),
                        rounds,
                    }),
                    name,
                })
            })
            .collect();
    };
    // With no time of its own: what goes on is then a stretch without a length, from its start.
    let moment = Moment {
        now: 0,
        driven: run.driven(),
        ended: seen.ended_beside(&run.store),
    };
    let rows = runtime::flow(&factory.blueprint, &seen.look, &moment);
    // No row: a run that is done went another way, one that failed never got there.
    let untouched = match seen.look.run.status {
        Status::Failed => "waiting",
        _ => "off",
    };
    let live = |stage: &Stage| {
        let row = rows.iter().find(|row| row.stage == stage.name);
        let share = share(&stage.name);
        let since = row
            .filter(|row| matches!(row.mark, Mark::Running | Mark::NeedsYou))
            .and_then(|row| row.spans.last())
            .filter(|span| span.from == span.to);
        Live {
            mark: row.map_or(untouched, |row| mark(row.mark)),
            note: row.map_or_else(String::new, |row| words::clean(&row.note, 300)),
            round: row.map_or(0, |row| row.round),
            spent: row.map_or(0, |row| row.spent),
            since: since.map(|span| span.from),
            cost_usd: share.and_then(|share| share.cost_usd),
            turns: share.and_then(|share| share.turns),
            rounds: Vec::new(),
        }
    };
    let stages = factory.blueprint.stages.iter();
    stages
        .map(|stage| StagePart {
            name: stage.name.clone(),
            spec: Some(spec(factory, stage)),
            live: Some(Live {
                rounds: rounds.remove(&stage.name).unwrap_or_default(),
                ..live(stage)
            }),
        })
        .collect()
}

fn mark(mark: Mark) -> &'static str {
    match mark {
        Mark::Waiting => "waiting",
        Mark::Running => "running",
        Mark::Ended => "ended",
        Mark::Stopped => "stopped",
        Mark::NeedsYou => "needsYou",
        Mark::Passed => "passed",
        Mark::Failed => "failed",
        Mark::Skipped => "skipped",
    }
}

fn spec(factory: &Factory, stage: &Stage) -> Spec {
    let worker = factory.workers.get(&stage.worker);
    let about = worker.and_then(|worker| worker.frontmatter.get("description")?.as_str());
    let set = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
    let analyse = stage.analyse.as_ref();
    let marks = analyse.into_iter().flat_map(|analyse| &analyse.analysers);
    let marks = marks.map(|id| format!("The analyser {id} has marked the change"));
    let require = analyse.into_iter().flat_map(|analyse| &analyse.require);
    Spec {
        worker: stage.worker.clone(),
        about: about.unwrap_or_default().to_string(),
        model: worker.and_then(|worker| set(&worker.harness.model)),
        effort: worker.and_then(|worker| set(&worker.harness.reasoning_level)),
        skills: worker.map_or_else(Vec::new, |worker| worker.required_skills.clone()),
        needs: stage.inputs.clone(),
        delivers: stage.outputs.clone(),
        around: words::around(stage),
        before: marks.chain(require.map(words::check)).collect(),
        before_back: analyse.map(|analyse| analyse.on_fail.clone()),
        checks: stage
            .check
            .iter()
            .flat_map(|c| &c.checks)
            .map(words::check)
            .collect(),
        checks_back: stage.check.as_ref().map(|check| check.on_fail.clone()),
        gates: stage
            .gates
            .iter()
            .map(|gate| GatePart {
                name: gate.name.clone(),
                prompt: gate.prompt.clone(),
                answers: gate.answers.clone(),
            })
            .collect(),
        prompt: words::clean(&stage.prompt, TEXT),
    }
}

pub(crate) fn factory(board: &mut Board, id: &str) -> Option<FactoryPage> {
    let known = board
        .factories()
        .into_iter()
        .find(|factory| factory.id == id)?;
    let loaded = board.factory(&known);
    let factory = loaded.as_ref().as_ref();
    let described = factory
        .ok()
        .and_then(|f| f.document.get("description")?.as_str());
    Some(FactoryPage {
        path: known.dir.display().to_string(),
        description: described.unwrap_or_default().to_string(),
        tracks: factory.map_or_else(
            |_| Vec::new(),
            |factory| tracks(&factory.blueprint, None, None),
        ),
        stages: factory.map_or_else(
            |_| Vec::new(),
            |factory| {
                let stages = factory.blueprint.stages.iter();
                stages
                    .map(|stage| StagePart {
                        name: stage.name.clone(),
                        spec: Some(spec(factory, stage)),
                        live: None,
                    })
                    .collect()
            },
        ),
        trouble: factory.err().map(|why| words::clean(why, 2_000)),
        name: known.name,
        version: known.version,
    })
}

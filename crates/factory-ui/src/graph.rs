//! A blueprint as a drawing: which stage stands in which row and column, and the lines between them.
//!
//! The rows follow the work, so the way through is read from top to bottom. A line that passes
//! rows gets a place in each, as a stage has, so it crosses no stage. What sends work back is kept
//! apart: it says where to, and is no part of the way.

use std::collections::{BTreeMap, BTreeSet};

use profile::{Blueprint, Edges, Stage, Target};
use serde::Serialize;

use crate::words;

const START: &str = "(start)";
const END: &str = "(end)";

/// A way through the blueprint that shares no stage with another one.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Track {
    /// When a run takes it; empty when there is one way only.
    pub when: String,
    pub places: Vec<Place>,
    pub lines: Vec<Line>,
    pub backs: Vec<Back>,
    /// How many columns wide it is.
    pub columns: f64,
    pub rows: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Place {
    pub id: String,
    pub kind: PlaceKind,
    pub row: usize,
    /// Its column; halves stand between two.
    pub column: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum PlaceKind {
    Start,
    Stage,
    /// Where a line passes a row.
    Pass,
    End,
}

/// A piece of the way, between two places in rows that follow each other.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Line {
    pub from: String,
    pub to: String,
    /// The edges that run over it.
    pub edges: Vec<Way>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub(crate) struct Way {
    pub from: String,
    pub to: String,
    /// One of several, of which one is chosen.
    pub choice: bool,
    /// When it is taken; empty for the only one.
    pub when: String,
}

/// An edge that sends work back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Back {
    pub from: String,
    pub to: String,
    /// What sends it back.
    pub why: Vec<String>,
}

/// The tracks a run of this kind can take: `ticket` says whether it has one, `began` where it
/// began once it has. `None` twice is the spec alone.
pub(crate) fn tracks(
    blueprint: &Blueprint,
    ticket: Option<bool>,
    began: Option<&[String]>,
) -> Vec<Track> {
    let forward = Forward::of(blueprint);
    let mut groups: Vec<(Vec<Way>, BTreeSet<String>)> = Vec::new();
    for way in ways(START, &blueprint.start) {
        let mut found = (vec![way.clone()], forward.reach(&way.to));
        // Starts whose ways meet are drawn together, in the order written.
        groups.retain_mut(|group| {
            let apart = group.1.is_disjoint(&found.1);
            if !apart {
                found.0.splice(0..0, group.0.drain(..));
                found.1.append(&mut group.1);
            }
            apart
        });
        groups.push(found);
    }
    let all = groups.len();
    let takes = |starts: &[Way]| match (began, ticket) {
        (Some(began), _) => starts.iter().any(|way| began.contains(&way.to)),
        (None, Some(ticket)) => starts.iter().any(|way| suits(blueprint, &way.to, ticket)),
        (None, None) => true,
    };
    // A run can enter at a stage that no start leads to.
    let known = groups.iter().any(|(starts, _)| takes(starts));
    groups
        .iter()
        .filter(|(starts, _)| !known || takes(starts))
        .map(|(starts, stages)| {
            let when = match starts.as_slice() {
                [only] if all > 1 => only.when.clone(),
                _ => String::new(),
            };
            forward.track(blueprint, when, starts, stages)
        })
        .collect()
}

fn suits(blueprint: &Blueprint, to: &str, ticket: bool) -> bool {
    let Edges::When(edges) = &blueprint.start else {
        return true;
    };
    edges
        .iter()
        .filter(|edge| name(&edge.target) == to)
        .any(|edge| match &edge.x_when {
            Some(profile::When::Ticket(wanted)) => *wanted == ticket,
            _ => true,
        })
}

fn name(target: &Target) -> &str {
    match target {
        Target::Stage(name) => name,
        Target::End => END,
    }
}

fn ways(from: &str, edges: &Edges) -> Vec<Way> {
    let way = |to: &Target, choice, when| Way {
        from: from.to_string(),
        to: name(to).to_string(),
        choice,
        when,
    };
    match edges {
        Edges::To(target) => vec![way(target, false, String::new())],
        Edges::When(edges) => edges
            .iter()
            .map(|edge| {
                let when = words::when(&edge.when, edge.x_when.as_ref());
                way(&edge.target, edges.len() > 1, when)
            })
            .collect(),
    }
}

/// A stage's edges; those of one that starts them all are no choice.
fn ways_of(stage: &Stage) -> Vec<Way> {
    let mut ways = ways(&stage.name, &stage.to);
    if stage.parallel {
        ways.iter_mut().for_each(|way| way.choice = false);
    }
    ways
}

/// Every edge that leads on, and those that lead back to a stage on the way to them.
struct Forward {
    on: BTreeMap<String, Vec<Way>>,
    back: Vec<Way>,
}

impl Forward {
    fn of(blueprint: &Blueprint) -> Forward {
        let mut forward = Forward {
            on: BTreeMap::new(),
            back: Vec::new(),
        };
        let mut above = Vec::new();
        let starts = ways(START, &blueprint.start);
        let stages = blueprint.stages.iter().map(|stage| stage.name.as_str());
        for name in starts.iter().map(|way| way.to.as_str()).chain(stages) {
            forward.visit(blueprint, name, &mut above);
        }
        forward
    }

    fn visit(&mut self, blueprint: &Blueprint, name: &str, above: &mut Vec<String>) {
        let Some(stage) = blueprint.stage(name) else {
            return;
        };
        if self.on.contains_key(name) {
            return;
        }
        above.push(name.to_string());
        let (back, on): (Vec<Way>, Vec<Way>) = ways_of(stage)
            .into_iter()
            .partition(|way| above.contains(&way.to));
        self.back.extend(back);
        self.on.insert(name.to_string(), on.clone());
        for way in &on {
            self.visit(blueprint, &way.to, above);
        }
        above.pop();
    }

    /// The stages from `name` on, with it.
    fn reach(&self, name: &str) -> BTreeSet<String> {
        let mut open = vec![name.to_string()];
        let mut found = BTreeSet::new();
        while let Some(name) = open.pop() {
            if let Some(ways) = self.on.get(&name)
                && found.insert(name)
            {
                open.extend(ways.iter().map(|way| way.to.clone()));
            }
        }
        found
    }

    fn track(
        &self,
        blueprint: &Blueprint,
        when: String,
        starts: &[Way],
        stages: &BTreeSet<String>,
    ) -> Track {
        let mut all: Vec<Way> = starts.to_vec();
        if let [only] = all.as_mut_slice() {
            // The track's own title says when.
            only.choice = false;
        }
        for stage in &blueprint.stages {
            if stages.contains(&stage.name) {
                all.extend(self.on[&stage.name].iter().cloned());
            }
        }
        let rows = rows(&all);
        let (mut places, lines) = lay(blueprint, &all, &rows);
        let least = places
            .iter()
            .map(|p| p.column)
            .fold(f64::INFINITY, f64::min);
        places.iter_mut().for_each(|place| place.column -= least);
        let most = places.iter().map(|p| p.column).fold(0.0, f64::max);
        Track {
            when,
            rows: rows.values().max().map_or(0, |last| last + 1),
            columns: most + 1.0,
            backs: self.backs(blueprint, stages),
            places,
            lines,
        }
    }

    fn backs(&self, blueprint: &Blueprint, stages: &BTreeSet<String>) -> Vec<Back> {
        let mut backs: Vec<Back> = Vec::new();
        let mut add = |from: &str, to: &str, why: String| match backs
            .iter_mut()
            .find(|back| back.from == from && back.to == to)
        {
            Some(back) => back.why.push(why),
            None => backs.push(Back {
                from: from.to_string(),
                to: to.to_string(),
                why: vec![why],
            }),
        };
        let inside = |stage: &&Stage| stages.contains(&stage.name);
        for stage in blueprint.stages.iter().filter(inside) {
            if let Some(analyse) = &stage.analyse {
                for check in &analyse.require {
                    add(&stage.name, &analyse.on_fail, words::check(check));
                }
            }
            for check in stage.check.iter().flat_map(|check| &check.checks) {
                let to = stage
                    .check
                    .as_ref()
                    .map_or("", |check| check.on_fail.as_str());
                add(&stage.name, to, words::check(check));
            }
            for way in self.back.iter().filter(|way| way.from == stage.name) {
                add(&stage.name, &way.to, way.when.clone());
            }
        }
        backs
    }
}

/// The row of every stage: under all that lead to it.
fn rows(ways: &[Way]) -> BTreeMap<String, usize> {
    let mut rows = BTreeMap::from([(START.to_string(), 0)]);
    // No way leads back here, so this ends.
    let mut moved = true;
    while moved {
        moved = false;
        for way in ways {
            let Some(above) = rows.get(&way.from).copied() else {
                continue;
            };
            let row = rows.entry(way.to.clone()).or_insert(0);
            if *row <= above {
                *row = above + 1;
                moved = true;
            }
        }
    }
    let last = rows
        .iter()
        .filter(|(name, _)| *name != END)
        .map(|(_, row)| row + 1)
        .max();
    if let (Some(end), Some(last)) = (rows.get_mut(END), last) {
        *end = last;
    }
    rows
}

fn lay(
    blueprint: &Blueprint,
    ways: &[Way],
    rows: &BTreeMap<String, usize>,
) -> (Vec<Place>, Vec<Line>) {
    let mut lines: Vec<Line> = Vec::new();
    let mut names: Vec<(String, PlaceKind, usize)> = vec![(START.to_string(), PlaceKind::Start, 0)];
    for stage in blueprint
        .stages
        .iter()
        .filter(|stage| rows.contains_key(&stage.name))
    {
        names.push((stage.name.clone(), PlaceKind::Stage, rows[&stage.name]));
    }
    if let Some(row) = rows.get(END) {
        names.push((END.to_string(), PlaceKind::End, *row));
    }
    for way in ways {
        let (from, to) = (rows[&way.from], rows[&way.to]);
        let mut at = way.from.clone();
        for row in from + 1..=to {
            // Lines to one stage come together as soon as they can.
            let next = match row == to {
                true => way.to.clone(),
                false => format!("{}@{row}", way.to),
            };
            if row < to && !names.iter().any(|(name, ..)| *name == next) {
                names.push((next.clone(), PlaceKind::Pass, row));
            }
            match lines
                .iter_mut()
                .find(|line| line.from == at && line.to == next)
            {
                Some(line) if line.edges.contains(way) => {}
                Some(line) => line.edges.push(way.clone()),
                None => lines.push(Line {
                    from: at,
                    to: next.clone(),
                    edges: vec![way.clone()],
                }),
            }
            at = next;
        }
    }
    let mut columns: BTreeMap<String, f64> = BTreeMap::new();
    let mut places = Vec::new();
    for row in 0..=rows.values().max().copied().unwrap_or(0) {
        let mut wanted: Vec<(f64, &str, PlaceKind)> = names
            .iter()
            .filter(|(.., at)| *at == row)
            .map(|(name, kind, _)| {
                let above = lines.iter().filter(|line| line.to == *name);
                let above: Vec<f64> = above
                    .filter_map(|l| columns.get(&l.from).copied())
                    .collect();
                let column = match kind {
                    // Straight down from where the first one came.
                    PlaceKind::Pass => above.iter().copied().fold(f64::INFINITY, f64::min),
                    _ if above.is_empty() => 0.0,
                    _ => above.iter().sum::<f64>() / above.len() as f64,
                };
                (column, name.as_str(), *kind)
            })
            .collect();
        wanted.sort_by(|a, b| a.0.total_cmp(&b.0));
        let columns_here = spread(
            &wanted
                .iter()
                .map(|(column, ..)| *column)
                .collect::<Vec<_>>(),
        );
        for ((_, name, kind), column) in wanted.into_iter().zip(columns_here) {
            columns.insert(name.to_string(), column);
            places.push(Place {
                id: name.to_string(),
                kind,
                row,
                column,
            });
        }
    }
    (places, lines)
}

/// The columns nearest to the wanted ones, sorted, with at least one between each two.
fn spread(wanted: &[f64]) -> Vec<f64> {
    let mut columns: Vec<f64> = Vec::new();
    for column in wanted {
        let least = columns.last().map_or(f64::NEG_INFINITY, |last| last + 1.0);
        columns.push(column.max(least));
    }
    let over: f64 = columns
        .iter()
        .zip(wanted)
        .map(|(got, want)| got - want)
        .sum();
    let shift = over / columns.len().max(1) as f64;
    columns.iter().map(|column| column - shift).collect()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn example() -> Blueprint {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../profile/spec/open-factory-profile/examples/flock-factory");
        profile::load(&dir)
            .factory
            .expect("the example loads")
            .blueprint
    }

    fn place<'a>(track: &'a Track, id: &str) -> &'a Place {
        track
            .places
            .iter()
            .find(|p| p.id == id)
            .unwrap_or_else(|| panic!("no {id}"))
    }

    fn delivery(blueprint: &Blueprint) -> Track {
        let mut found = tracks(blueprint, None, Some(&["prepare".to_string()]));
        assert_eq!(found.len(), 1);
        found.remove(0)
    }

    #[test]
    fn an_idea_and_a_ticket_go_their_own_ways() {
        let mut blueprint = example();
        let both = tracks(&blueprint, None, None);
        assert_eq!(both.len(), 2);
        assert!(both.iter().all(|track| !track.when.is_empty()));
        let stages: usize = both
            .iter()
            .flat_map(|track| &track.places)
            .filter(|place| place.kind == PlaceKind::Stage)
            .count();
        assert_eq!(stages, blueprint.stages.len());
        let one = delivery(&blueprint);
        assert_eq!(place(&one, "build").kind, PlaceKind::Stage);
        assert!(one.places.iter().all(|place| place.id != "ticket"));
        // The spec says with a condition that a run with a ticket goes one way.
        let Edges::When(starts) = &mut blueprint.start else {
            panic!()
        };
        starts[0].x_when = Some(profile::When::Ticket(false));
        assert_eq!(tracks(&blueprint, Some(true), None), [one]);
        // One that began where no start leads is shown whole.
        assert_eq!(
            tracks(&blueprint, None, Some(&["risk".to_string()])).len(),
            2
        );
    }

    #[test]
    fn parallel_stages_stand_beside_each_other_and_a_join_under_both() {
        let track = &delivery(&example());
        let (build, tests) = (place(track, "build"), place(track, "acceptance-tests"));
        let join = place(track, "verify-build");
        assert_eq!(build.row, tests.row);
        assert_eq!((tests.column - build.column).abs(), 1.0);
        assert_eq!(join.row, build.row + 1);
        assert_eq!(join.column, (build.column + tests.column) / 2.0);
    }

    #[test]
    fn no_two_places_overlap_and_every_line_goes_one_row_down() {
        for track in tracks(&example(), None, None) {
            for (at, one) in track.places.iter().enumerate() {
                for other in &track.places[at + 1..] {
                    let apart = (one.column - other.column).abs() >= 1.0;
                    assert!(one.row != other.row || apart, "{one:?} {other:?}");
                }
            }
            for line in &track.lines {
                assert_eq!(
                    place(&track, &line.to).row,
                    place(&track, &line.from).row + 1
                );
            }
        }
    }

    #[test]
    fn what_sends_work_back_is_no_part_of_the_way() {
        let track = &delivery(&example());
        let back = track
            .backs
            .iter()
            .find(|back| back.from == "verify-build")
            .unwrap();
        assert!(back.why[0].contains("succeeds"), "{back:?}");
        assert!(
            track
                .lines
                .iter()
                .all(|line| line.from != "verify-build" || line.to != back.to)
        );
    }
}

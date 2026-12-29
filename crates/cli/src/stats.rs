//! `factory stats`: what agents and stages took and cost (DESIGN §3). The runs' events are the only
//! place these numbers are kept; `--json` and `--csv` give them to other programs.

use std::fmt::Write as _;
use std::path::Path;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use clap::Args;
use runtime::{Share, StageShare, Stats, Store};

use crate::items;
use crate::run::{Fail, product, resolve, took};
use crate::watch::{not_a_worker, printable};

#[derive(Args, Debug)]
pub struct StatsArgs {
    /// One run, also one that goes on [default: the last finished ones together].
    run: Option<String>,
    /// How many finished runs, the latest first.
    #[arg(long, value_name = "N", default_value_t = 20, conflicts_with = "run", value_parser = clap::value_parser!(u16).range(1..))]
    last: u16,
    /// As JSON, times in milliseconds.
    #[arg(long, conflicts_with = "csv")]
    json: bool,
    /// As CSV: a row per agent and a row per stage, told apart by the first column.
    #[arg(long)]
    csv: bool,
}

pub fn run(args: &StatsArgs) -> ExitCode {
    match text(args) {
        Ok(text) => {
            print!("{text}");
            ExitCode::SUCCESS
        }
        Err(Fail(code, message)) => {
            eprintln!("factory stats: {message}");
            ExitCode::from(code)
        }
    }
}

fn text(args: &StatsArgs) -> Result<String, Fail> {
    not_a_worker()?;
    let repo = product()?;
    let stats = match &args.run {
        Some(_) => of(&resolve(&repo, args.run.clone())?, now())?,
        None => last(&repo, args.last.into())?,
    };
    if args.json {
        let text = serde_json::to_string_pretty(&stats);
        return Ok(text.map_err(|e| Fail::usage(e.to_string()))? + "\n");
    }
    if args.csv {
        return Ok(csv(&stats));
    }
    let mut out = match &args.run {
        Some(run) => format!("run {run}"),
        None if stats.runs == 1 => "the last finished run".to_string(),
        None => format!("the last {} finished runs", stats.runs),
    };
    let _ = writeln!(
        out,
        ": {}{}, of which {} waiting for a person\n",
        took(stats.millis),
        if stats.runs > 1 { " together" } else { "" },
        took(stats.waited_millis)
    );
    for line in agents(&stats).iter().chain([&String::new()]) {
        let _ = writeln!(out, "{line}");
    }
    for line in stages(&stats) {
        let _ = writeln!(out, "{line}");
    }
    Ok(out)
}

pub(crate) fn now() -> u64 {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
}

/// A run's own numbers: a rerun begins with the events of the run it does again.
fn of(store: &Store, now: u64) -> Result<Stats, Fail> {
    Ok(Stats::of(&runtime::own(&store.events()?), now))
}

fn last(repo: &Path, last: usize) -> Result<Stats, Fail> {
    let mut stats = Stats::default();
    for (_, store) in items::runs(repo).into_iter().rev() {
        if stats.runs as usize == last {
            break;
        }
        // One that can't be read is `run status`'s to report.
        if let Ok(state) = store.state()
            && state.again.is_none()
            && state.status.finished()
        {
            stats.add(&of(&store, 0)?);
        }
    }
    if stats.runs == 0 {
        return Err(Fail::usage(
            "no run has finished here; name one that goes on",
        ));
    }
    Ok(stats)
}

// ---- as tables

/// The table per agent.
pub(crate) fn agents(stats: &Stats) -> Vec<String> {
    let head = [
        "agent", "starts", "failed", "time", "average", "cost", "turns", "read", "cached",
        "written",
    ];
    let row = |share: &Share| {
        let (read, cached, written) = tokens(share);
        vec![
            printable(&share.name),
            share.starts.to_string(),
            share.failed.to_string(),
            took(share.millis),
            average(share),
            cost(share),
            number(share.turns),
            read,
            cached,
            written,
        ]
    };
    let mut rows = vec![head.map(str::to_string).to_vec()];
    rows.extend(stats.agents.iter().map(row));
    rows.push(row(&Share::sum("together", stats.agents.iter())));
    let mut lines = table(&rows);
    lines.push("read, cached and written are tokens; - was not recorded".to_string());
    lines
}

/// The table per stage, and what sent work back.
pub(crate) fn stages(stats: &Stats) -> Vec<String> {
    let head = [
        "stage", "starts", "rounds", "failed", "time", "average", "checks", "cost", "turns",
    ];
    let row = |share: &Share, rounds: u64, checks: u64| {
        vec![
            printable(&share.name),
            share.starts.to_string(),
            rounds.to_string(),
            share.failed.to_string(),
            took(share.millis),
            average(share),
            took(checks),
            cost(share),
            number(share.turns),
        ]
    };
    let mut rows = vec![head.map(str::to_string).to_vec()];
    let all = &stats.stages;
    rows.extend(
        all.iter()
            .map(|stage| row(&stage.share, stage.rounds, stage.check_millis)),
    );
    rows.push(row(
        &Share::sum("together", all.iter().map(|stage| &stage.share)),
        all.iter().map(|stage| stage.rounds).sum(),
        all.iter().map(|stage| stage.check_millis).sum(),
    ));
    let mut lines = table(&rows);
    let back = |stage: &StageShare| -> Vec<(u64, String)> {
        let name = &stage.share.name;
        let line = |(why, times): (&String, &u64)| (*times, format!("{name}: {why}"));
        stage.sent_back.iter().map(line).collect()
    };
    let mut back: Vec<(u64, String)> = all.iter().flat_map(back).collect();
    back.sort_by_key(|(times, _)| std::cmp::Reverse(*times));
    if !back.is_empty() {
        lines.extend([String::new(), "sent work back:".to_string()]);
    }
    for (times, why) in back {
        let why = why.lines().next().unwrap_or_default();
        lines.push(format!("{times:>4} x {}", printable(why)));
    }
    lines
}

/// The first column to the left, numbers to the right.
fn table(rows: &[Vec<String>]) -> Vec<String> {
    let columns = rows.first().map_or(0, Vec::len);
    let wide = |at: usize| rows.iter().map(|row| row[at].chars().count()).max();
    let widths: Vec<usize> = (0..columns).map(|at| wide(at).unwrap_or(0)).collect();
    let line = |row: &Vec<String>| {
        let mut line = format!("{:<1$}", row[0], widths[0]);
        for (cell, width) in row.iter().zip(&widths).skip(1) {
            let _ = write!(line, "  {cell:>width$}");
        }
        line
    };
    rows.iter().map(line).collect()
}

fn average(share: &Share) -> String {
    match share.starts {
        0 => "-".to_string(),
        starts => took(share.millis / starts),
    }
}

fn cost(share: &Share) -> String {
    let least = if share.without_cost > 0 { "≥" } else { "" };
    match share.cost_usd {
        Some(cost) => format!("{least}${cost:.2}"),
        None => "-".to_string(),
    }
}

fn number(number: Option<u64>) -> String {
    number.map_or("-".to_string(), |n| n.to_string())
}

fn tokens(share: &Share) -> (String, String, String) {
    let least = if share.without_tokens > 0 { "≥" } else { "" };
    let short = |n: u64| match n {
        0..1_000 => format!("{least}{n}"),
        1_000..1_000_000 => format!("{least}{:.1}k", n as f64 / 1e3),
        _ => format!("{least}{:.1}M", n as f64 / 1e6),
    };
    match share.tokens {
        Some(t) => (
            short(t.input + t.cache_write),
            short(t.cache_read),
            short(t.output),
        ),
        None => ("-".to_string(), "-".to_string(), "-".to_string()),
    }
}

// ---- for other programs

fn csv(stats: &Stats) -> String {
    let mut out = String::from(
        "per,name,starts,failed,millis,cost_usd,turns,input_tokens,cache_write_tokens,cache_read_tokens,output_tokens,rounds,check_millis,sent_back\n",
    );
    let shared = |per: &str, share: &Share| {
        let tokens = share.tokens;
        let count = |of: fn(runtime::Tokens) -> u64| {
            tokens.map_or(String::new(), |tokens| of(tokens).to_string())
        };
        [
            per.to_string(),
            field(&share.name),
            share.starts.to_string(),
            share.failed.to_string(),
            share.millis.to_string(),
            share.cost_usd.map_or(String::new(), |usd| usd.to_string()),
            share.turns.map_or(String::new(), |turns| turns.to_string()),
            count(|t| t.input),
            count(|t| t.cache_write),
            count(|t| t.cache_read),
            count(|t| t.output),
        ]
        .join(",")
    };
    for agent in &stats.agents {
        let _ = writeln!(out, "{},,,", shared("agent", agent));
    }
    for stage in &stats.stages {
        let _ = writeln!(
            out,
            "{},{},{},{}",
            shared("stage", &stage.share),
            stage.rounds,
            stage.check_millis,
            stage.sent_back.values().sum::<u64>()
        );
    }
    out
}

fn field(text: &str) -> String {
    match text.contains([',', '"', '\n', '\r']) {
        true => format!("\"{}\"", text.replace('"', "\"\"")),
        false => text.to_string(),
    }
}

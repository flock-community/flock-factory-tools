---
title: Follow a run
description: Where a run is, what it takes and costs, and what each agent does.
---

These commands only read. Open and close them whenever you like, in your project's folder, next to the terminal where the factory runs.

## Where it is

```bash
factory flow
```

A line per stage, with its agent, its time and what is going on. Stages between `├` and `└` run at the same time. When several runs go on or tickets wait, you get the list of those first.

| Key | What it does |
|---|---|
| `↑` `↓`, then `Enter` | Open a run, or the log of a stage |
| `t` | The timeline: when each stage ran, and what ran beside it |
| `Tab` | The stats, per agent and then per stage |
| `a` | All stages still to come |
| `Esc` | Back |
| `q` | Quit |

To see the stages of a factory without a run:

```bash
factory flow --factory ~/flock-factory
```

## What it takes and costs

```bash
factory stats
```

Time, cost, turns and tokens of the last 20 finished runs, per agent and per stage, and what sent work back. Name a run to see only that one. The time you took to answer is shown apart and is in nobody's time. A `-` was not recorded, as in older runs.

For a spreadsheet:

```bash
factory stats --csv > stats.csv
```

## What an agent does

```bash
factory logs build --follow
```

What the agent of that stage says, the tools it uses and how they answer. Without `--follow` it prints what there is.

Logs can hold code and secrets. They stay on your machine, out of git, and only you can read them. Together they take at most 2 GB per project: the oldest finished runs lose theirs first, and the stats always stay. For another limit, set `FACTORY_LOGS_GB` before you start the factory:

```bash
export FACTORY_LOGS_GB=5
```

---
title: Flock factory
description: What the factory does, what you need, and where to start.
---

The factory turns an idea into tickets, and a ticket into a pull request. Agents write the tests and the code; programs decide whether the work may go on; you decide what is built and what is merged.

```text
your idea  ─► tickets ─► you approve
one ticket ─► build and tests ─► checks ─► try it out
           ─► risk ─► review ─► pull request ─► you merge
```

- **You are asked, not surprised.** The factory asks its questions before it writes tickets, waits for your approval, and never merges.
- **A failed check goes back to the builder**, at most three times. Then it asks you.
- **Agents are locked in.** They can write only in the run's own copy of your project, and can't reach your SSH keys or your GitHub login. They do have internet access and can read the Claude token they work with, so use a machine that holds nothing else of value.

## What it can build today

Kotlin projects built with Gradle. Another language needs its own checks and instructions in the factory first.

It has built one product so far, [storm-review](https://github.com/flock-community/storm-review). Expect rough edges, and read what it makes before you merge.

## What you need

| | |
|---|---|
| A machine | Debian 13, x64, 4 cores, 8 GB of memory, 40 GB of disk. A real virtual machine (KVM), not a container: the agents' isolation needs the kernel. |
| Claude | A paid Claude plan, or an API key |
| GitHub | An account, and a repository for your project |

A ticket of storm-review cost 4 to 9 dollars at API prices. On a Claude plan it counts towards your usage limits instead.

## Where to start

1. [Install it on Debian](./install/)
2. [Set up your first project](./first-project/)
3. [Build your first ticket](./first-ticket/)

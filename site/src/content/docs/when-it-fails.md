---
title: When something fails
description: What to do when a run stops.
---

Always start here. It says how each ticket stands and what you can do:

```bash
factory queue list
```

And for everything about one run:

```bash
factory run status <run>
```

What the agent of a stage did, up to where it stopped:

```bash
factory logs <run> <stage>
```

| What happened | What to do |
|---|---|
| The terminal closed, the factory crashed, or the machine restarted | `factory queue run`. The step it was in starts again; everything before it is kept. [Or let it start by itself](#start-by-itself-after-a-restart). |
| You reached your Claude limit, or Claude can't be reached | The queue says so, waits 15 minutes and tries again. |
| The build or a test fails | Nothing. It goes back to the builder until it passes, and that uses up no round. If repairing takes longer than an hour, the ticket is thought through again. |
| A check fails again and nobody found anything to repair | The cause is probably your machine. The ticket waits without using up a round, and its check runs again every 15 minutes, three times at most. The other tickets go on. |
| A check fails before anything was built | `factory doctor`. It is your machine or your project, not the ticket. |
| `the networkPolicy refused <host>` | The build wanted to download something from a place that isn't allowed. Run the build once yourself, and `factory queue again <ticket>`. If it's a package registry you need, add it under `networkPolicy` in the factory's `factory.yaml`. |
| The review or QA sent it back three times | Nothing yet. The ticket probably asks for a solution that is too complex or doesn't fit, so the queue has it thought through again, with everything that was found. You approve the new ticket. |
| You see that a ticket is too big for one run | `factory queue split <ticket>` has it split first, and you approve the smaller tickets. |
| Two tickets changed the same code | Nothing. The second goes back to its builder, who joins both in the same run, and all checks run again. Only after three times, or when nobody in the factory may change the file, `factory queue list` says that it conflicts: solve that on its branch. |
| A ticket failed, or you closed its pull request | `factory queue again <ticket>` builds it again. `factory queue remove <ticket>` drops it. |
| A reviewer is wrong | `factory run close <thread> wontfix "<why>"`. The ids are in `factory run status <run>`. |
| The pull request is missing | `factory run publish <run>`. |

## Start by itself after a restart

```bash
factory queue service
```

It prints a service for your system and the commands to put it in place; it installs nothing itself. The system then starts the queue after a crash and after a restart: on Linux at boot, on a Mac when you log in.

It uses your login shell, so `claude` and `gh` must be on the `PATH` there and signed in. On a Mac that is what `~/.zprofile` sets, not `~/.zshrc`. Stop a `factory queue run` in your terminal first: a project has one at a time.

## Where to look

Everything of a run is in `.factory/runs/<run>/` in your project. `result.md` is the summary, `checks/` has the output of the builds, `events.jsonl` every step, and `workers/` what each agent was given and printed.

## Disk

The agents' logs [keep themselves small](../follow/#what-an-agent-does).

The copy of your project that a run works in is removed when it's done. A run that failed keeps it, so you can look. When you no longer need it, use its own id:

```bash
git worktree remove --force .factory/runs/<run>/worktree
```

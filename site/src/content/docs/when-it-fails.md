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
| The terminal closed, or the machine restarted | `factory queue run`. The step it was in starts again; everything before it is kept. |
| You reached your Claude limit, or Claude can't be reached | The queue says so, waits 15 minutes and tries again. |
| A check fails before anything was built | `factory doctor`. It is your machine or your project, not the ticket. |
| `the networkPolicy refused <host>` | The build wanted to download something from a place that isn't allowed. Run the build once yourself, and `factory queue again <ticket>`. If it's a package registry you need, add it under `networkPolicy` in the factory's `factory.yaml`. |
| It failed three times and asks you | Read the failure in `factory run questions`. Often the ticket is unclear or too big: stop, and split it. |
| You see that a ticket is too big for one run | `factory queue split <ticket>` has it split first, and you approve the smaller tickets. |
| A ticket failed, or you closed its pull request | `factory queue again <ticket>` builds it again. `factory queue remove <ticket>` drops it. |
| A reviewer is wrong | `factory run close <thread> wontfix "<why>"`. The ids are in `factory run status <run>`. |
| The pull request is missing | `factory run publish <run>`. |

## Where to look

Everything of a run is in `.factory/runs/<run>/` in your project. `result.md` is the summary, `checks/` has the output of the builds, `events.jsonl` every step, and `workers/` what each agent was given and printed.

## Disk

The agents' logs [keep themselves small](../follow/#what-an-agent-does).

The copy of your project that a run works in is removed when it's done. A run that failed keeps it, so you can look. When you no longer need it, use its own id:

```bash
git worktree remove --force .factory/runs/<run>/worktree
```

---
title: When something fails
description: What to do when a run stops.
---

Always start here. It says where the run is and what you can do:

```bash
factory run status
```

| What happened | What to do |
|---|---|
| The terminal closed, or the machine restarted | `factory run resume`. The step it was in starts again; everything before it is kept. |
| You reached your Claude limit, or Claude can't be reached | The run stops and says why. Later: `factory run resume`. |
| A check fails before anything was built | `factory doctor`. It is your machine or your project, not the ticket. |
| `the networkPolicy refused <host>` | The build wanted to download something from a place that isn't allowed. Run the build once yourself, then `factory run resume`. If it's a package registry you need, add it under `networkPolicy` in the factory's `factory.yaml`. |
| It failed three times and asks you | Read the failure in `factory run questions`. Often the ticket is unclear or too big: stop, and split it. |
| A reviewer is wrong | `factory run close <thread> wontfix "<why>"`. The ids are in `factory run status <run>`. |
| The pull request is missing | `factory run publish`. |

## Where to look

Everything of a run is in `.factory/runs/<run>/` in your project. `result.md` is the summary, `checks/` has the output of the builds, and `events.jsonl` every step.

## Disk

The copy of your project that a run works in is removed when it's done. A run that failed keeps it, so you can look. When you no longer need it, use its own id:

```bash
git worktree remove --force .factory/runs/<run>/worktree
```

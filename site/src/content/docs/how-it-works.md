---
title: How it works
description: The steps of a run, and who does what.
---

A run takes one idea, or one ticket, through a fixed line of steps. The line is the same every time: no agent can skip a step or decide that a check doesn't matter.

| Step | Who | What happens |
|---|---|---|
| Ticket | agent, then you | An idea becomes tickets with examples. It asks what it can't know. You approve. |
| Build | agent | Writes the code and its unit tests |
| Acceptance tests | another agent, at the same time | Writes tests from the ticket's examples |
| Check | program | `./gradlew check`: tests, lint, types, architecture, coverage |
| QA | agent | Runs the result and tries every example |
| Risk | agent | Grades each part of the change, so that you know where to look |
| Review | agent, with fresh eyes | Low risk gets one light review, the rest a full one, and each finding is verified |
| Pull request | program | You read and merge it |

A failed check or a blocking finding goes back to the builder, three times at most. Then it asks you.

## What the agents can reach

They run in a closed box (`bubblewrap`, or the sandbox of macOS), in the run's own copy of your project. They can't commit, push, answer questions or finish a run. They can't reach your SSH keys or your GitHub login.

They have no internet. An agent that builds can reach a short list of package registries, the others only Claude itself. An agent that misses knowledge says which skill it needed: the pull request lists that under *Skills asked for*, and you decide whether to [teach it](../teach/).

They can read the Claude token they work with, so use a machine that holds nothing else of value.

## What it costs

At API prices, the first five tickets on the starter cost 1.60 to 3 dollars each. Tickets of [storm-review](https://github.com/flock-community/storm-review), a bigger product, cost 4 to 9. On a Claude plan it counts towards your usage limits instead.

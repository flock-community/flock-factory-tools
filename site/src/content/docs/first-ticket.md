---
title: Build your first ticket
description: From an idea to a pull request.
---

You put ideas and tickets in a queue, and the factory works through it. You answer its questions and merge its pull requests.

## 1. Start the factory

It lives in your terminal and stops when that closes. So work in `tmux`, in your project's folder:

```bash
tmux new -s factory
```

```bash
factory queue run
```

Leave with <kbd>Ctrl</kbd>+<kbd>B</kbd>, then <kbd>D</kbd>. Come back with `tmux attach -t factory`. Leave it running: it picks up everything you add.

## 2. Give it an idea

In another terminal, in the same folder:

```bash
factory queue add --idea "Greet several people in one call"
```

The factory reads your product brief, asks what it can't know, and writes the tickets. [Answer](../answer/) its questions and approve the tickets. You get a pull request with them; merge it.

From then on it builds them by itself, one after the other. Each ends with a pull request, and the next one starts when you [merged it](../review-and-merge/).

Do the first one small. One idea, one or two examples.

## See where everything is

```bash
factory queue list
```

To [follow a run](../follow/) stage by stage:

```bash
factory flow
```

The first five tickets on the starter took 4 to 9 minutes each. On a bigger project it was 10 to 30, because builds are slower.

### In Orca

Working in [Orca](https://orca.dev)? Then every ticket has a card there that says where it is: which stage it is in, that it waits for your answer, that it is ready to merge. Add the project once, in its folder:

```bash
orca repo add --path "$PWD"
```

```bash
orca repo set --repo path:"$PWD" --external-worktree-visibility show
```

Then start `factory queue run` in a terminal of Orca. A ticket gets its card when it starts.

## Tickets from Jira, or your own

Start `claude` in your project, with the Jira connector switched on, and type:

```text
/factory PROJ-12 and PROJ-14, 14 needs 12
```

Claude reads them and puts them in the queue. It also takes an idea, or "the next three of the sprint". The factory's questions then appear in that session. `/factory` alone shows where everything is.

Without Claude, from a file; its name is the ticket's key:

```bash
factory queue add --input PROJ-12.md
```

The factory treats such a ticket as an idea: it checks it against what your project has decided, asks what is unclear, and writes its own tickets for you to approve. A ticket you wrote and merged yourself in `docs/tickets/` is built as it is. It needs a goal, at most ten examples in the form Given, When, Then, and what is not part of it.

When a ticket needs another one, say so, and it waits until that one is merged: `--after PROJ-12`.

## Several at once

```bash
factory queue run --parallel 2
```

Each ticket has its own copy of the code. Two builds at once need twice the memory, and you reach your Claude limit sooner, so start with one. When two tickets change the same code, the factory builds the second one again after you merged the first, and closes its old pull request.

## One run at a time, by hand

`factory run start` and `factory run drive` do a single run without the queue. It starts from what you have checked out.

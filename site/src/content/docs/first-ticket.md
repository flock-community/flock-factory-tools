---
title: Build your first ticket
description: From an idea to a pull request.
---

There are two kinds of runs. A **define** run turns an idea into tickets. A **deliver** run builds one ticket. Start each in your project's folder.

## 1. Keep it running when you log out

A run lives in your terminal and stops when that closes. So work in `tmux`:

```bash
tmux new -s factory
```

Leave with <kbd>Ctrl</kbd>+<kbd>B</kbd>, then <kbd>D</kbd>. Come back with `tmux attach -t factory`.

## 2. From an idea to tickets

```bash
factory run start --idea "Greet several people in one call"
```

```bash
factory run drive
```

The factory reads your product brief, asks what it can't know, writes the tickets, and waits for your approval. [Answer](../answer/) in a second terminal; the run goes on by itself.

When it's done there is a pull request with the tickets. Merge it, and get them:

```bash
git pull
```

Do the first one small. One idea, one or two examples.

## 3. From a ticket to code

Use your own ticket's file and key:

```bash
factory run start --input docs/tickets/APP-1.md --ticket APP-1
```

```bash
factory run drive
```

You see each step as it happens. The first five tickets on the starter took 4 to 9 minutes each. On a bigger project it was 10 to 30, because builds are slower. It ends with the address of a pull request: [review and merge it](../review-and-merge/).

You can also write a ticket yourself. It needs a goal, at most ten numbered examples in the form Given, When, Then, and what is not part of it.

## Follow along from Claude Code

Start `claude` in your project and type:

```text
/factory Greet several people in one call
```

It starts the run, shows you the `factory run drive` command for another terminal, and brings the factory's questions to you in the session. `/factory` alone shows where everything is.

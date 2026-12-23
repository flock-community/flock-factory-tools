---
title: Answer the factory
description: Questions, approvals, and how to know when one is waiting.
---

The factory waits for you at three moments: a question about your idea, the approval of tickets, and a ticket that failed three times. Nothing goes on until you answer, and only you can: agents are refused.

## See what waits

```bash
factory run questions
```

Each item has an id and shows the answers you can give. To be told instead of looking, leave this open; it rings the terminal's bell:

```bash
factory watch
```

## Answer

Take the number from the list:

```bash
factory run answer 1 "Names in the order they were given"
```

An approval takes one of its own words, with your notes after it:

```bash
factory run answer 3 revise "Leave out the option for a file"
```

When the factory suggested answers and you agree with all of them:

```bash
factory run answer --suggested
```

The queue picks the answer up by itself. While it waits for you it builds the next ticket.

## In Claude Code

If you started with `/factory`, the questions appear in the session and you choose there. Or type `/gate 1 <answer>`.

The pull request lists every answer and where it came from, so you can see that nobody answered for you.

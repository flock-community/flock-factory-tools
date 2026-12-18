---
name: ticket-with-examples
description: Structure of a flock-factory ticket. Use when writing or revising a Jira ticket for the factory.
metadata:
  version: "1.0.0"
---

# Ticket with examples

```
Goal: one sentence, in domain words from the glossary.
Examples:
  Given … When … Then …     (one per behaviour, including the unhappy paths)
Non-goals: what this ticket deliberately doesn't do.
Module: where the change lives.
Decisions: links to ADRs; propose a new ADR instead of deciding in the ticket.
```

A ticket without examples is not ready. Never invent an example the requester didn't confirm.

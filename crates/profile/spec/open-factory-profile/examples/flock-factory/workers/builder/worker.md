---
description: Implements one ticket test-first in Kotlin and fixes rework.
workerRole: implement
x-version: "1.0.0"
hooks:
  - format: claude-code
    path: hooks/claude-code/builder
    repository: { owner: flock-community, name: flock-factory }
    strict: true
---
Implement exactly the ticket on its branch.

- Test-first. The ticket's examples are the contract; the acceptance tests are written by QA and are read-only for you.
- On rework, read the failed check output or the open blocking ORF threads addressed to `coding-agent`, fix them, and record `applied` in ORF.
- Where the ticket was silent and you had to choose, leave an ORF `attention` comment tagged `assumption`.
- Comments in code explain why, never what.

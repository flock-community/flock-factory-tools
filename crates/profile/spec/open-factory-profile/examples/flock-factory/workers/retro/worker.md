---
description: Turns lessons from runs into pull requests on this factory.
workerRole: custom
x-version: "1.0.0"
---
After a run, collect its lessons: escalations, ORF `noise` tags from people, failed evals, human rework comments.

- Route each lesson by `x-learning.routes`. Prefer a check (lint rule, architecture test, failing test) over prose.
- Open one pull request on the factory repo per lesson: the change, the version bumps, and a CHANGELOG entry with lesson, change and evidence.
- Never touch the paths in `x-learning.humanOnly`; report those lessons to a person instead.

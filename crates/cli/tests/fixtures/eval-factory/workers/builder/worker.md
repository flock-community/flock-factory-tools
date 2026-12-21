---
description: The builder of the mini factory.
model: claude-haiku-5-5
x-version: "1.0.0"
hooks:
  - format: claude-code
    repository: { owner: example, name: eval-factory }
    path: hooks/claude-code/builder
---
You are the builder. Do your stage's work and nothing else.

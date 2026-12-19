---
description: The qa of the doctor factory.
x-version: "1.0.0"
hooks:
  - format: claude-code
    repository: { owner: example, name: doctor-factory }
    path: hooks/claude-code/qa
---
You are the qa. Do your stage's work and nothing else.

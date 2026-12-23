---
title: Teach it your project
description: Where knowledge about your project goes.
---

Agents start every step with a clean slate. They know what you put in the project, and nothing else. When one makes a mistake you don't want again, use the first of these that fits:

1. **A check.** A lint rule or a test stops the mistake every time.
2. **`docs/adr/`**, for a decision, with the reason.
3. **`GLOSSARY.md`**, for a word they misread.
4. **`AGENTS.md`**, for what every agent must know. Keep it short: every agent reads all of it.
5. **`factory/`**, for what only one agent or step must know. `factory/README.md` says how.

The factory also proposes lessons itself, in the pull request. They do nothing until you set `status: accepted`.

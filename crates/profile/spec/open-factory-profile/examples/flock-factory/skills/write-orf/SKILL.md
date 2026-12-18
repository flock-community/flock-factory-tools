---
name: write-orf
description: How to record review results, risk grades and assumptions as Open Review Format events. Use whenever you comment on, grade or resolve anything in a diff.
metadata:
  version: "1.0.0"
---

# Write ORF

Append events to the run's review log; never edit the view.

- Anchor every comment: `path`, `side`, `line` (and `start_line` for ranges), plus `selected_text` copied exactly.
- `kind`: `issue` for problems, `question` when you need an answer, `attention` for your own assumptions or risky spots.
- `blocking: true` only when the change must not merge without a fix. Address it with `to` (`coding-agent` for rework).
- Tags: `risk`, `confidence`, `assumption` are core; namespace your own (`perf/…`). Values are 0–1, higher means more of the tag's name.
- Never resolve a blocking thread you didn't write. Reply instead.

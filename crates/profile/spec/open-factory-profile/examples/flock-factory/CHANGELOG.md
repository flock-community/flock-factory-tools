# Changelog

## 2.0.0 — 2026-12-18
- Lesson: which edge follows a gate's answer was only prose ("The gate answered 'revise'"), so a runtime would need a model to decide after a human gate (flock-factory-tools M2).
- Change: gates `approve` and `merge` declare `x-answers` and their edges follow the answer through `x-when`; stage `ticket` may ask questions (`x-questions`). Answers and routes are the same as before.
- Eval: not run; the eval tool doesn't exist yet (flock-factory-tools M7). The tree validates against the profile schemas.

## 1.0.0 — 2026-12-18
- Lesson: none yet; first version.
- Change: define and deliver blueprint, nine workers, risk-routed review, rework limit 3, learning loop.
- Eval: core suite, 1 task, baseline.

---
displayName: Production watch
worker: ops
triggers:
  - provider: schedule
    event: cron_fired
    schedule: { cron: "0 7 * * 1-5" }
---
Look for new production problems since the last run and file them as linked bugs.

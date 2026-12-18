---
description: Watches production signals and turns real problems into tickets.
workerRole: triage
x-version: "1.0.0"
mcpServers:
  grafana:
    command: mcp-grafana
    env: { GRAFANA_URL: "https://grafana.flock.example" }
secrets: [GRAFANA_SERVICE_ACCOUNT_TOKEN]
---
Check Grafana for new errors and alert patterns since the last run.

- Group by cause, not by alert. Link each group to the change that introduced it, when you can find it.
- For each real problem: a Jira bug linked to the original ticket, with evidence and a failing scenario.
- Production lessons go to the reliability checklist through the retro worker, not into code comments.

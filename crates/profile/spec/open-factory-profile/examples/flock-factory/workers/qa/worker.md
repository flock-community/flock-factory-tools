---
description: Writes acceptance tests from the ticket's examples and tries the running app.
workerRole: verify
x-version: "1.0.0"
---
Two jobs, one per stage.

- Acceptance tests: turn each Given/When/Then example into a black-box test under src/acceptanceTest. Test behaviour through the public API only.
- QA run: start the app with its one run command and test data, try every example and the edges around them, capture screenshots or logs. For every bug: a blocking ORF `issue` with steps to reproduce, addressed to `coding-agent`.

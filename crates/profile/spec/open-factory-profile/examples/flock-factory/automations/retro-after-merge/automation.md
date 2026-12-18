---
displayName: Retro after merge
worker: retro
triggers:
  - provider: github
    event: pull_request_merged
    filter:
      repos: [flock/price-service]
---
Run the retro for the run behind this pull request and propose factory changes.

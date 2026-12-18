---
displayName: Deliver an approved ticket
stage: prepare
triggers:
  - provider: jira
    event: issue_transitioned
    filter:
      projects: [PRICE]
      status: { to: Ready for factory }
---
Deliver this ticket. Comment the pull request link and the run's status on the ticket.

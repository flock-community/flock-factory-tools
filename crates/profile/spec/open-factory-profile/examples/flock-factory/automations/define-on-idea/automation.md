---
displayName: Idea to tickets
stage: ticket
triggers:
  - provider: jira
    event: issue_created
    filter:
      projects: [PRICE]
      labels: { in: [idea] }
---
Turn this idea into tickets with examples. Link every ticket to the idea.

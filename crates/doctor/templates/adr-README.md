# Architecture decision records

An ADR records one decision that shapes this product: what was decided, why, and what it costs.
People and agents read them before changing the area they cover. A decision that changes later
gets a new ADR that supersedes the old one; an ADR is never rewritten.

## Numbering

One file per decision: `NNNN-short-title.md`, numbered from `0001` in the order they are made.
A number is never reused.

## Format

```markdown
# NNNN. <Title>

Status: proposed | accepted | superseded by NNNN
Date: YYYY-MM-DD

## Context
<What forces the decision: the problem, the constraints.>

## Decision
<What we do.>

## Consequences
<What gets easier, what gets harder, what we must watch.>
```

There are no decisions recorded yet: add the first one as `0001-<title>.md`.

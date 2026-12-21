# Open Factory Profile 0.1

A profile of the [Open Factory Spec](https://github.com/warpdotdev/open-factory-spec) (OFS) **v0.2.0**. OFS defines the factory as files: workers, skills, stage prompts, blueprint, automations, runners, scorers, benchmarks. This profile adds what a factory needs to be **checked by code** and to **improve itself safely**:

- deterministic checks to leave a stage, and deterministic edges;
- parallel stages and a limit on rework rounds;
- human gates with fixed answers, and stages that may ask a human;
- review results in [Open Review Format](https://github.com/flock-community/open-review-format) (ORF);
- skills from other repositories, pinned to a commit;
- versions for the factory, its workers and its skills, and a changelog;
- a learning loop: lessons become pull requests on the factory, accepted only when the eval holds;
- a `claude-code` hook format.

Everything is an OFS `x-` extension, so a factory using this profile is still a valid OFS tree. The key words MUST, SHOULD and MAY are used as in RFC 2119. Schemas: `schema/factory.schema.json`, `worker.schema.json`, `benchmark-task.schema.json` and `skill.schema.json` combine the OFS schema of each file with the profile keys and reject unknown `x-` keys (except `x-warp`). In `factory.yaml` and worker frontmatter that holds for every object in which OFS allows extension keys: a profile key is valid only where its section places it. A name in a free-form map (an MCP server, its `env` and `headers`, a stage, a gate, a param) is not an extension key. `open-factory-profile-0.1.schema.json` defines the keys themselves.

**Design rule.** Code owns the flow; agents may add work, never skip it. A worker may choose *which* edge to follow, but leaving a stage, skipping work and closing findings are decided by checks, not by a model.

## 1. Declaring the profile

`factory.yaml` declares `x-profile: "open-factory-profile@0.1"`.

A runtime that implements this profile MUST enforce every profile key that governs a run (checks, stage, gate and edge keys, skill sources, hooks), or reject the run before any worker starts. `x-learning` and the benchmark keys govern how the factory changes, not a run. A runtime that doesn't implement it will ignore the `x-` keys (OFS lets it), so authors SHOULD back their most important checks with [hooks](#9-hook-format-claude-code) as well, which OFS runtimes must enforce or reject.

## 2. Checks

A **check** is evaluated by the runtime, never by a worker. One of:

| Check | Passes when |
|---|---|
| `{ run: "<command>" }` | The command exits 0 in the run's workspace. `timeout` (seconds) MAY be set |
| `{ orf: "no-open-blocking" }` | The run's review has no open thread with `blocking: true`. A thread is open unless its status is `resolved` or `wontfix`: no `status` is open, and so is `orphaned`. No `blocking` is not blocking. An annotation (empty body, no kind) is not a thread |
| `{ orf: "no-own-open-blocking" }` | The same, counting only thread roots whose author is this stage's worker. For a stage that comes before another reviewer's next turn: only a thread's author closes it, so a check that counts everyone's threads there can never pass |
| `{ orf: { tagBelow: { id: "<tag>", value: <0–1> } } }` | The tag has at least one value that counts, and every such value is below `value`: strictly less, from every `by`, for exactly that tag id. What counts: the tags on the diff and on annotations that were given to the diff's current head, and the tags on open thread roots. A tag of an earlier head is stale and doesn't count, nor does a tag without a value. So a grade stops deciding an edge as soon as a later stage changes the code |
| `{ orf: { hasTag: "<tag>" } }` | The tag has at least one value that counts, as for `tagBelow`. For a stage whose job is to grade: without it a worker that wrote nothing passes unnoticed. As an edge condition it asks whether the grades are still those of the current head |
| `{ orf: { everyHunk: "<tag>" } }` | Every hunk of the run's diff (base to the current head, as `git diff` shows it with its default context) has at least one current annotation anchored on a line of that hunk, on that line's side, that carries a value for the tag. And a value for the tag on the diff itself, of the current head, is not below the highest of those. For a stage whose job is to grade every hunk; the failure names the hunks without a grade. A binary or hunk-less file needs no grade; a diff without hunks still needs the value on the diff |

The output of a failed `run` check (last 200 lines) and the failing ORF threads are passed as input to the stage that handles the failure.

## 3. Stage keys

| Key | Meaning |
|---|---|
| `x-check` | `{ checks: [<check>, …], onFail?: <stage> }`. All checks MUST pass before any outgoing edge is followed. `onFail` names the sibling stage that handles a failure; default: the stage itself |
| `x-max-rounds` | How often the stage may start in one run (default 3). One more start opens the [escalation gate](#escalation) instead |
| `x-parallel` | `true`: follow **all** outgoing edges at once instead of the first that holds. Every edge's `when` still documents why |
| `x-join` | List of sibling stages this stage waits for. It starts when each listed stage has finished at least once and none is running |
| `x-questions` | `true`: the stage's worker may end with [questions](#questions) for a human instead of its outputs |
| `x-review` | `true`: the stage's worker MUST leave a [review](#review-stages) in the run's ORF log before it ends |

Every stage is one run of its worker, started by the runtime. That also holds for a stage whose worker is the blueprint's `worker`: OFS would run it inside that worker's session, but under this profile a session never spans stages, so the flow between stages stays with the runtime.

A stage or gate name MUST NOT start with `x-`.

`end` MUST be reachable from `start`. Every stage MUST be reachable, over edges and `onFail`, from `start` or from a stage that an automation or a benchmark suite enters directly. OFS permits a stage nothing leads to; under this profile it is an error, because it is a guard or a step the author believes is there.

### Review stages

A review that exists only in a worker's last message is lost to every check. With `x-review: true` the stage's worker MUST append an ORF `review` event (a verdict) to the run's log while the stage runs. A `REJECT` MUST come with at least one open thread root with `blocking: true` by that worker, so that what must change is where `no-open-blocking` and the next round find it. A worker that ends without a review, or with a `REJECT` and no such thread, has failed the stage, like any failed worker. The runtime checks this before the stage's checks.

### Gates

The runtime asks a stage's gates after its checks pass; a failed check goes to `onFail` and no gate is asked. The run pauses until a human has answered. The runtime MUST NOT accept an answer from a worker.

| Key | Meaning |
|---|---|
| `x-answers` | On a gate: the answers it accepts, for example `[approved, revise]`. Every gate MUST have it. The runtime refuses any other answer. An answer MAY carry notes; they go as input to the stage the run continues with |

An edge follows an answer through `x-when: { gate: "<gate>", answer: "<answer>" }`. It names a gate of the same stage and one of that gate's answers, and passes when that was the answer in this visit of the stage.

- Every answer of a gate MUST be named by at least one outgoing edge, unless the stage's `to` is a single stage.
- In a stage with a gate, every entry of a conditional `to` list MUST have such an `x-when`, so a worker never overrules a human's answer.
- A gate MUST NOT have `when`: whether a gate opens is not a worker's decision.
- A stage with `x-parallel: true` MUST NOT have a gate: it follows all its edges, so there is nothing for an answer to choose.

### Questions

With `x-questions: true` a stage's worker may end with questions instead of its outputs. The run pauses until a human has answered them; the runtime then continues the same worker session with the answers. That is not a new start of the stage, so it doesn't count toward `x-max-rounds`. The stage's checks and gates wait until the worker ends with its outputs.

A worker that ends with questions in a stage without `x-questions` has failed the stage. How a worker hands over its questions is a runtime concern.

### Escalation

When `x-max-rounds` is exceeded, or a stage ends with no [edge to follow](#4-edge-key) (no `x-when` passes and every edge has one), the run pauses at an implicit human gate. Its prompt says which of the two happened (the stage has started `<n>` times, which is its limit; a start that recorded a verdict counts like one that failed), attaches what the last start left, and asks for `continue` (one more round), `rework` (one more round, with your note as input) or `stop` (end the run as failed). One more round raises every stage's limit by one, so a rework loop of several stages needs one answer.

## 4. Edge key

`x-when` on an entry of a conditional `to` list is a [check](#2-checks), a [gate answer](#gates), or `{ ticket: true }` / `{ ticket: false }`: the run was started with, or without, a ticket key. The last one lets the blueprint's `start` tell an approved ticket from an idea without asking a worker. When one or more edges with `x-when` pass, the runtime follows the first of them in the list and asks no worker: a condition that holds is the decision. Only when none passes do the edges without `x-when` count: the runtime follows a single one without asking, and among several the blueprint's worker chooses by their natural-language `when`; the runtime refuses any other choice. So a worker never decides whether a shortcut is taken, only between edges nobody put a condition on.

An edge that leads to **less** checking than a sibling edge (light review instead of full review, skipping QA) MUST have `x-when`. Edges toward more work don't need one. Less is counted: the number of stages with `x-check`, `x-review` or a gate on the shortest path from the edge's target to `end`, the target included and `onFail` not followed. Among several shortest paths the one with the fewest such stages counts. An edge with a lower count than a sibling's needs `x-when`. Exempt are the edges of the blueprint's `start`, which choose what the run is for, and those of an `x-parallel` stage, which are all followed.

## 5. Review results (ORF)

Each run has one ORF event log, folded by the runtime. Workers append to it; `orf` checks read its view, with `diff.head` set to the branch head and `diff.ticket` and `diff.run` set by the runtime.

- A worker writes ORF as itself: `author.name` = worker name, `author.version` = the worker's `x-version`, tag `by` = `<worker>@<x-version>`.
- `x-tags` in `factory.yaml` holds the factory's ORF tag definitions: a list of `{ id, description, bands? }`, as ORF defines them (`bands`: sorted, not overlapping, `min` inclusive, `max` exclusive, the last one including 1). The runtime MUST write each to a run's log (ORF `define_tag`) before any worker starts, with `defined_by` = `<factory name>@<x-version>`. A tag's scale is then the same in every run and no worker has to remember to define it; a reader finds what a value means (for `risk`: how carefully to read) in the log itself. A worker MUST NOT define a tag the factory defines: ORF has one definition per tag id.
- A worker MUST NOT set `resolved` or `wontfix` on a blocking thread it didn't author. The runtime refuses such events (ORF's close-thread policy). The author of a thread is its root's `author.name`; an actor of type `human` may close any thread.

## 6. Skills from other repositories

```yaml
x-skill-sources:
  - repo: github:mattpocock/skills
    commit: 61703f8f71d668e40369940cc95e0d758d02e67b
    include: [engineering/tdd, engineering/code-review]
    into: shared            # or worker:<name>
```

- `commit` MUST be a full 40-character SHA. Branches and tags are not allowed: a skill change is a factory change.
- `include` lists skill directories relative to the source's skill root (`skills/` when present, else the repo root). The skill keeps its directory name.
- `into: shared` behaves as `skills/<name>`; `into: worker:<name>` as `workers/<name>/skills/<name>`. A local skill with the same name wins, which is how a factory overrides a downloaded skill.
- Vendoring (copying the skill into `skills/`) is equally valid. Record the source and commit in the skill's `metadata`.

## 7. Versions and changelog

| What | Where | Format |
|---|---|---|
| The factory | `x-version` in `factory.yaml`, and a git tag `v<version>` on the factory repo | SemVer |
| A worker | `x-version` in its frontmatter | SemVer |
| A local skill | `metadata.version` in its `SKILL.md` frontmatter ([Agent Skills](https://github.com/agentskills/agentskills)) | SemVer |
| A downloaded skill | its `commit` in `x-skill-sources` | SHA |

Changing a worker's prompt or frontmatter bumps its `x-version`; changing a local skill bumps its `metadata.version`. Any change to the tree bumps the factory's `x-version`: **major** for a changed blueprint or check, **minor** for a new worker, skill or stage, **patch** for wording.

`CHANGELOG.md` sits next to `factory.yaml`, newest first, one section per factory version:

```markdown
## 1.4.0 — 2026-12-18
- Lesson: reviewer missed unchecked path variables (PRICE-123, run-42, ORF c4)
- Change: reviewer 1.2.0 → 1.3.0, adds an input-validation step
- Eval: core suite, pass rate 0.82 → 0.86, 5 runs per task; no task regressed
```

Every entry names its lesson, its change and its eval result. Git holds the diff; the changelog holds the *why* and the *evidence*.

## 8. Learning

`x-learning` in `factory.yaml` makes improvement part of the factory:

```yaml
x-learning:
  sources: [retro, orf-noise, eval-failure, escalation]
  proposer: retro
  routes:
    repeated-review-finding: lint-or-architecture-test
    escaped-bug: failing-test-then-fix
    misread-domain-word: glossary
    broken-convention: agents-md
    skill-missed-step: skill
    unclear-ticket: ticket-template
    production-lesson: reliability-checklist
    gate-too-strict-or-loose: human-only
  accept:
    suite: core
    runs: 5
    rule: no-regression
  humanOnly: [factory.yaml, hooks/**, CHANGELOG.md]
```

| Field | Meaning |
|---|---|
| `sources` | Where lessons come from: `retro` (after each run), `orf-noise` (human `noise` tags in ORF), `eval-failure`, `escalation` (an exceeded `x-max-rounds`) |
| `proposer` | The worker that turns lessons into a pull request on the factory repo |
| `routes` | Lesson kind → where the fix goes. A check is preferred over prose. `human-only` means: report, don't propose |
| `accept` | A proposal merges only when this benchmark suite, run `runs` times per task on the old and new factory version, shows no task getting worse (`no-regression`) or a mean pass-rate gain (`improves`) |
| `humanOnly` | Paths the proposer MUST NOT change. Checks, gates and hooks are never changed by the factory itself |

A proposal is a pull request with a version bump and a changelog entry. A human merges it; the eval result is attached as evidence. Auto-merge is out of scope for 0.1.

### Where a lesson goes

One question decides it: **would this lesson still hold for a different product on a different stack?**

| Tier | The lesson is about | It goes to |
|---|---|---|
| 1. Product | This product's domain, files, commands or decisions | The product repository: a check first (lint rule, architecture test, failing test), else a decision record or `AGENTS.md` |
| 2. Stack | A stack or library, true for any product on it | A skill in the factory that is loaded per stack |
| 3. Factory | How workers work, whatever the product | The factory: a check first, else a worker prompt or a permission |

- The default is the product: a worker may write there, and a wrong lesson hurts only one product.
- A lesson moves up to the factory when it is about worker behaviour, or when a second product shows the same thing.
- Moving up is a proposal, as above, that a person or the eval (`accept`) accepts. No worker writes to the factory.

## 9. Hook format `claude-code`

`hooks: [{ format: claude-code, path: … }]` names a directory holding a `settings.json` with Claude Code's `hooks` and `permissions` keys, and nothing else. The runtime passes the settings of the factory's and the worker's own directories to every Claude Code session it starts for that worker. Hook events are Claude Code's (`PreToolUse`, `PostToolUse`, `Stop`, `SubagentStop`, …); a hook that exits 2 denies the action.

- `permissions.allow` rules from all sources add up, and so do `permissions.deny` rules. A deny wins, and a later source cannot remove it. `permissions.ask` is not allowed: a worker runs unattended, so what no allow rule covers is denied.
- A path in a rule is relative to the workspace root: it doesn't start with `/` or `~` and has no `..`.
- A runtime MUST reject settings it can't apply exactly. Claude Code ignores a settings file it finds invalid, and every deny rule with it.

## 10. Benchmarks with hidden tests

A benchmark task MAY add:

- `x-hidden-tests`: `{ from, to }`. The directory `from` (relative to the factory root) is copied to `to` (relative to the workspace) **after** the trial's worker finishes, so the worker never sees it;
- `x-check`: [checks](#2-checks) that decide success deterministically. When present, `successCriteria` is only the human-readable description.

## 11. Out of scope

Run state, evidence storage, the controller's API, and the GitHub or Jira wiring are runtime concerns. This profile defines files, not tooling.

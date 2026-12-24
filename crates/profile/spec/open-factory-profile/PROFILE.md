# Open Factory Profile 0.1

A profile of the [Open Factory Spec](https://github.com/warpdotdev/open-factory-spec) (OFS) **v0.2.0**. OFS defines the factory as files: workers, skills, stage prompts, blueprint, automations, runners, scorers, benchmarks. This profile adds what a factory needs to be **checked by code** and to **improve itself safely**:

- deterministic checks to leave a stage, and deterministic edges;
- parallel stages and a limit on rework rounds;
- human gates with fixed answers, and stages that may ask a human;
- review results in [Open Review Format](https://github.com/flock-community/open-review-format) (ORF);
- skills from other repositories, pinned to a commit;
- versions for the factory, its workers and its skills, and a changelog;
- a learning loop: lessons become pull requests on the factory, accepted only when the eval holds;
- product add-ons: text a product adds to the factory's prompts, loaded by the runtime;
- the size of a ticket: counted by the runtime, never estimated by a worker;
- documents: the product's decisions, glossary and specifications in a worker's context, whole, put there by the runtime;
- stacks: the checks a product on a stack must have, verified by the runtime;
- analysers: commands without a model that state facts about each hunk before a stage's worker starts, and checks on those facts;
- a `claude-code` hook format.

Everything is an OFS `x-` extension, so a factory using this profile is still a valid OFS tree. The key words MUST, SHOULD and MAY are used as in RFC 2119. Schemas: `schema/factory.schema.json`, `worker.schema.json`, `benchmark-task.schema.json` and `skill.schema.json` combine the OFS schema of each file with the profile keys and reject unknown `x-` keys (except `x-warp`). In `factory.yaml` and worker frontmatter that holds for every object in which OFS allows extension keys: a profile key is valid only where its section places it. A name in a free-form map (an MCP server, its `env` and `headers`, a stage, a gate, a param) is not an extension key. `open-factory-profile-0.1.schema.json` defines the keys themselves.

**Design rule.** Code owns the flow; agents may add work, never skip it. A worker may choose *which* edge to follow, but leaving a stage, skipping work and closing findings are decided by checks, not by a model.

## 1. Declaring the profile

`factory.yaml` declares `x-profile: "open-factory-profile@0.1"`.

A runtime that implements this profile MUST enforce every profile key that governs a run (checks, stage, gate and edge keys, analysers, skill sources, add-ons, documents, size of a ticket, limits, hooks), or reject the run before any worker starts. `x-learning` and the benchmark keys govern how the factory changes, not a run; `x-stacks` governs a product repository, not a run. A runtime that doesn't implement it will ignore the `x-` keys (OFS lets it), so authors SHOULD back their most important checks with [hooks](#10-hook-format-claude-code) as well, which OFS runtimes must enforce or reject.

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
| `{ tickets: "sized" }` | The run added or changed at least one ticket file, and each of those has at least one example and at most `maxExamples` ([section 16](#16-size-of-a-ticket)). For a stage that writes tickets; the failure names each file with its count |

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
| `x-analyse` | `{ analysers: [<id>, …], require?: { checks: [<check>, …], onFail?: <stage> } }`. Before the worker starts, the runtime runs these [analysers](#13-analysers) on every hunk and evaluates `require`; a failure fails the stage as a failed `x-check` does, and the worker is not started. See [section 13](#stage-key-x-analyse) |
| `x-classify` | `true`: the stage's worker MUST say of every fixed finding of the run what could have caught it. See [section 14](#14-classifying-findings) |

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

**Required skills.** A harness offers a skill by its name and description, and the model opens it when it thinks of it, or never. What a worker needs in every run is therefore not left to it: the worker names it in its frontmatter.

```yaml
x-required-skills: [quality-bar, kotlin-craft]    # workers/<name>/worker.md
```

- The runtime MUST put the whole text of each (the body of `SKILL.md`, without its frontmatter) in the worker's context at every start, after the worker's prompt and in the order given, or refuse the run before any worker starts. The worker does not have to open it.
- A name MUST be a skill this worker has: a shared one, or one of its own. A shared skill may be required by several workers, so that a builder and a reviewer work from one and the same text.
- Every other skill a worker has stays on offer, for what it needs now and then.
- Other files of a required skill are not loaded; its text says when to read them.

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

What `accept` compares is defined in [Benchmarks](#11-benchmarks-with-hidden-tests). A task gets worse when its pass rate on the new version is lower than on the old one. `no-regression` holds when no task got worse; `improves` holds when no task got worse and the mean of the tasks' pass rates is higher. Cost, time and rework are reported next to the verdict and don't decide it. With few runs one unlucky trial fails the rule: that is a reason to run again or for a person to decide, not to loosen the rule.

### Where a lesson goes

One question decides it: **would this lesson still hold for a different product on a different stack?**

| Tier | The lesson is about | It goes to |
|---|---|---|
| 1. Product | This product's domain, files, commands or decisions | The product repository: a check first (lint rule, architecture test, failing test), else a decision record, the glossary, `AGENTS.md` for what every worker needs, or a lesson [add-on](#9-product-add-ons) for what one role, worker or stage needs |
| 2. Stack | A stack or library, true for any product on it | A skill in the factory that is loaded per stack |
| 3. Factory | How workers work, whatever the product | The factory: a check first, else a worker prompt or a permission |

- The default is the product: a worker may write there, and a wrong lesson hurts only one product.
- A lesson moves up to the factory when it is about worker behaviour, or when a second product shows the same thing.
- Moving up is a proposal, as above, that a person or the eval (`accept`) accepts. No worker writes to the factory.

## 9. Product add-ons

A product can add text to the factory's prompts: what its reviewers must weigh, what a run taught, what a good ticket looks like here. The factory says where it looks, the product owns the files, and the runtime loads them. A worker never loads an add-on itself.

```yaml
x-addons:
  path: factory        # a folder in the product repository
  guides:              # who is also given the guides of a role that is not its own
    review: [builder, qa]
```

`path` is relative to the root of the product repository: it doesn't start with `/` or `~`, has no `..`, and is not inside `.git`, `.claude` or `.factory`. A factory without `x-addons` has no add-ons; a product without the folder has none either.

`guides` is optional: a map from a role to workers of another role. Each of them is given the accepted guides of `roles/<role>/` too, after those of its own places. So who builds knows what the review weighs, from the one file the product keeps. Lessons and examples are not shared: they say how to do that role's work.

### Places

Inside the folder the names mirror the factory's own, at three levels, from broad to narrow:

```
<path>/
  roles/<workerRole>/      every worker with that role
  workers/<worker>/        that worker, in every stage it runs
  stages/<stage>/          that stage only
```

- `<workerRole>` is one of OFS's role names: `foreman`, `triage`, `spec`, `implement`, `review`, `verify`, `custom`. A worker without a role is `custom`, as in OFS.
- `<worker>` and `<stage>` name a worker and a blueprint stage of the factory. A stage inside a nested scope is `stages/<scope>/<stage>/`; a scope's folder holds stage folders only.
- The folder holds nothing else, except a `README.md` at its root for people.

### Files

One add-on per file, named `<kind>-<number>-<name>.md`: `lesson-01-only-in-lines.md`, `guide-01-review-priorities.md`, `example-01-good-ticket.md`.

| Kind | What it is | Who writes it | Who retires it |
|---|---|---|---|
| `lesson` | Learned from a run | A worker proposes it in the run's pull request; a person or the eval accepts it | A person or the eval |
| `guide` | Standing guidance | A person | A person |
| `example` | Something to show, not to obey | A person | A person |

The kinds are a closed set. `<number>` has two digits or more and counts from 01 per kind and per place. A number is never reused: a retired add-on stays as a file. `<name>` is lowercase letters, digits and hyphens.

A file is a header that code reads, then the text:

```markdown
---
status: accepted        # proposed | accepted | retired
run: 20261221-092625    # a lesson: the run it came from
ticket: SR-1b           # a lesson, when that run had a ticket
---
Parse what the real tool writes before you call a format reader done.

SR-1b followed the decision record to the letter and stopped reading real `diff -ru` output. No hand-written example had shown it.
```

- `status` is required. `run` is required on a lesson; `run` and `ticket` are not allowed on a guide or an example. There are no other keys. Schema: `schema/addon.schema.json`.
- The text is one short instruction and one or two sentences of why. An example says what it shows, then shows it.
- Caps: the text of a lesson or a guide is at most 600 characters, of an example at most 3000. A place holds at most 10 accepted add-ons.

### Loading

At every stage start the runtime gives the worker the accepted add-ons of three places, in this order: its role, the worker, the stage. Within a place: guides, then lessons, then examples, each in number order.

- They are read from the commit the run started from. So every round of a run is given the same add-ons, and a lesson proposed in a run is never loaded in that run.
- They are appended to the stage's input after the factory's own text, under one heading that says they come from the product and that the factory's instructions win where the two conflict. Each is given with its path.
- An add-on adds and never overrides. It can't change a check, a gate, an edge, a round limit or a permission, and a worker MUST NOT read one as leave to skip work.
- A start that only chooses an edge is given none.
- The run's result lists, for every start, the add-ons it was given, by path: that is what lets the eval measure which of them help.
- Nothing else carries text from one run to the next. A runtime MUST turn off a harness's own memory of earlier sessions (for Claude Code: auto memory).

### Proposing, accepting, moving, retiring

- **Proposing.** A worker MAY add lesson files in its run: new files only, with `status: proposed` and the `run` (and `ticket`) of its own run. The factory's write rules allow `<path>/**/lesson-*.md` for the workers it chooses. When a stage ends, the runtime checks that nothing else under the folder changed: no guide or example, no existing file, no other status. Anything else fails the stage.
- **Where.** A lesson is filed with the one who must act differently next time, at the narrowest place that is still true: a stage before a worker, a worker before a role. In `x-learning.routes` its target is `addon`.
- **Accepting.** A person or the eval sets `status: accepted`. Merging the pull request doesn't accept a lesson: until its status says so it is not loaded.
- **Moving up.** When a second place needs the lesson it moves one level up: a new file in the broader place, and the narrower ones retired. When a second product shows the same thing it moves to the factory ([Where a lesson goes](#where-a-lesson-goes)) and the product's file is retired.
- **Retiring.** `status: retired`. A person retires a guide or an example; a person or the eval retires a lesson.

The order of [Where a lesson goes](#where-a-lesson-goes) holds: what a test or a lint rule can enforce becomes that check, a decision goes to a decision record, a domain word to the glossary, and `AGENTS.md` stays the file for what every worker needs. An add-on is for what one role, worker or stage must be told. There is no general lessons file.

### Review add-ons

The places of a worker whose role is `review` (`roles/review/`, that worker's folder, the folders of the stages it runs) decide what a review lets through. They MUST have an owner in the product's `CODEOWNERS`. A review worker MUST file a change that weakens one of them (it is removed, retired or made softer) as a blocking finding.

### When the folder is wrong

A runtime MUST refuse to start a run, naming each file and its rule, when the folder at the run's start commit has:

- a file whose name is not `<kind>-<number>-<name>.md` with a known kind, or a file outside a place;
- a folder that names no role, worker or stage of the factory;
- a header that breaks the rules above, or a text over its cap;
- more than 10 accepted add-ons in one place;
- a number used twice for one kind in one place;
- the same text in two places (file it once, one level up);
- a review place without an owner in `CODEOWNERS`.

An add-on that is skipped without a word looks the same as one that didn't help, so nothing is skipped: a doctor reports these before a run, and a run doesn't start with them.

**Left out on purpose**, as later extensions: a manifest with slots for commands and paths (that is configuration, a separate step); choosing add-ons by the paths a change touches or by a tag in the review log; reference files a worker opens itself.

## 10. Hook format `claude-code`

`hooks: [{ format: claude-code, path: … }]` names a directory holding a `settings.json` with Claude Code's `hooks` and `permissions` keys, and nothing else. The runtime passes the settings of the factory's and the worker's own directories to every Claude Code session it starts for that worker. Hook events are Claude Code's (`PreToolUse`, `PostToolUse`, `Stop`, `SubagentStop`, …); a hook that exits 2 denies the action.

- `permissions.allow` rules from all sources add up, and so do `permissions.deny` rules. A deny wins, and a later source cannot remove it. `permissions.ask` is not allowed: a worker runs unattended, so what no allow rule covers is denied.
- A path in a rule is relative to the workspace root: it doesn't start with `/` or `~` and has no `..`.
- A runtime MUST reject settings it can't apply exactly. Claude Code ignores a settings file it finds invalid, and every deny rule with it.

## 11. Benchmarks with hidden tests

A benchmark task MAY add:

- `x-hidden-tests`: `{ from, to }`. The directory `from` (relative to the factory root) is copied to `to` (relative to the workspace) **after** the trial's worker finishes, so the worker never sees it;
- `x-check`: [checks](#2-checks) that decide success deterministically. When present, `successCriteria` is only the human-readable description;
- `x-starting-repo-refs`: like OFS's `startingRepoRefs` in its short form, `"<host>:<owner>/<repo>@<commit>"`, for a repository whose commit names are SHA-256: 64 hexadecimal characters, which OFS's 40 cannot hold. A task names a repository in one of the two lists, not in both.

A trial is one run of the factory on one task, and nobody watches it:

- It starts from the task's commit, enters at the suite's `stage` (or runs the suite's `worker` alone) with the task's `prompt` as input, and publishes nothing: no branch, no pull request, no review.
- A trial whose run waits for a person (a gate, a question, an escalation) ends there as `escalated`. Nothing answers for the person.
- A trial passes when its run ended `done` and, with the hidden tests copied in, every check of `x-check` passes. An `escalated` or failed run has not passed; its checks are not run.
- A trial's result says, besides passed or not: how the run ended, how often a stage started again after its first start, the escalations, the cost, the turns, the time, the [add-ons](#9-product-add-ons) each start was given, how many findings were raised, fixed and left open, and the fixed ones by [catcher](#14-classifying-findings).

A suite's result for one version of the factory is, per task, the share of its trials that passed (the pass rate) and the means of the other numbers.

Over all its trials it also is the fixed findings by catcher and the **checkable share**: of the fixed findings that have a catcher, the share whose catcher is one of the four [checkers](#12-stacks-and-their-gate). The share decides nothing in `accept`. It is read before a reviewer is changed: a high share says the defects are a check's to catch.

## 12. Stacks and their gate

`x-stacks` in `factory.yaml` says what the check of a product on a stack must contain. What a product's check contains is the product's; what it must contain on a stack is the same for every product on it, so the factory declares it.

```yaml
x-stacks:
  kotlin-gradle:
    when: "gradlew"
    gate:
      - kind: lint
        name: detekt runs in check for every module and fails it
        run: "<command>"
        timeout: 900
```

A map from a stack's name to `{ when, gate }`:

- `when`: a path pattern, relative to the product repository's root, read as a write rule's: `**` is any number of path segments, `*` any characters within one segment, `?` one character. A pattern without a `/` matches at any depth; one with a `/` is anchored at the root. It doesn't start with `/` or `~`, has no `..` segment and doesn't end with `/`. The stack **applies** to a repository that has a tracked file the pattern matches.
- `gate`: one or more requirements `{ kind, name, run, timeout? }`. `name` is unique within the gate. `run` is a shell command, `timeout` its limit in seconds. A requirement **holds** when `run` exits 0 within it.
- `kind` is one of four **checkers**, which need no input chosen for a defect, or `dependencies`:

| Kind | Catches |
|---|---|
| `lint` | what a rule over the source text or its syntax can tell |
| `static-analysis` | what a rule that needs types or data flow can tell, compiler warnings included |
| `architecture-test` | what a rule about what may depend on what, and about names and places of files, can tell |
| `coverage` | changed lines that no test ran |
| `dependencies` | a dependency with a known vulnerability |

`dependencies` is no checker: its answer changes when a vulnerability is published, not when the code does, so no finding on a change is one it would have caught ([catcher tags](#14-classifying-findings)).

A requirement SHOULD show that a rule works in **every** module, not that its tool runs in one: plant what the rule forbids in each, and see each fail. A tool that runs with its rules switched off looks the same from outside.

The runtime's check of a product repository (a doctor, run before a product's first run and when the factory changes) MUST:

- run every requirement of every stack that applies, in a copy of the repository's `HEAD` that it throws away afterwards, so a command may change files: it can ask the build what its check runs, or break a rule and see the check fail. Between two commands the copy is put back to `HEAD`; files the repository ignores stay;
- set `FACTORY_DIR` for the command to the factory's tree, so a command can run a file of the factory;
- report each requirement by kind, name and whether it holds, and per stack that applies the kinds it has no requirement for;
- fail when the factory has `x-stacks` and no stack applies to the repository: its check is unverified.

A gate is a check: `x-stacks` is in `factory.yaml`, which no worker changes.

## 13. Analysers

An **analyser** is a command without a model that states facts about the hunks of a run's diff, as ORF tags. The factory declares its analysers; a stage names those that run at its start, and may require checks on what they wrote before its worker starts. So what code can establish is never a model's guess, and what code can refuse costs no model.

### Factory key `x-analysers`

```yaml
x-analysers:
  - id: coverage
    run: "<command>"
    tags: [untested]
    timeout: 1800
```

A list of `{ id, run, tags, timeout? }`:

- `id`: unique in the list; lowercase letters, digits and hyphens. It names the actor that writes the analyser's result.
- `run`: a shell command, run in the run's workspace as a `run` check is ([section 2](#2-checks)). On standard input it reads `{ base, head, hunks: [{ id, path, old: { start, lines }, new: { start, lines }, text }] }`: every hunk of the diff, its `id` unique within this input, `path` the file as ORF anchors on it (the new path; the old one for a deleted file), `old` and `new` the line ranges its header gives, and `text` its lines as the diff shows them, each with its mark (` `, `-`, `+` or `\`), joined by line feeds. On standard output it prints `{ hunks: [{ id, tags: [<tag>, …] }], diff?: [<tag>, …] }`, each tag an ORF tag without `by` and `head`. A hunk it has nothing to say about may be left out.
- `tags`: the tag ids it may write; `ns/*` covers every id under `ns/` that `x-tags` defines. Each entry MUST be a core ORF tag or defined in `x-tags`; an `ns/*` entry MUST cover at least one id.
- `timeout`: its limit in seconds; without it the runtime's limit for a `run` check applies.

The runtime writes the result to the run's ORF log: for every hunk that got tags one annotation, anchored on the hunk's first new-side line (`RIGHT`), or on its first old-side line (`LEFT`) for a hunk with no new lines, and the tags of `diff` on the diff. It writes them as an actor of type `agent` without a `model`, whose `name` is the analyser's `id` and whose `version` is the factory's `x-version`, each tag given to the head the analyser read.

An analyser **fails** when `run` exits non-zero or runs past its limit, when what it prints is not of the shape above, names a hunk id that was not in its input or carries a tag id outside its `tags`, and when the log refuses what it wrote. A failed analyser fails the stage that asked for it, as a failed check does: see `require` below for where the run goes.

A worker MUST NOT write a tag id that an analyser of the factory declares; the runtime refuses such an event. So a tag id says whether code or a model stands behind it.

### Stage key `x-analyse`

```yaml
risk:
  worker: risk
  prompt: { file: stages/risk.md }
  x-analyse:
    analysers: [coverage]
    require:
      checks: [{ orf: { tagBelow: { id: untested, value: 0.5 } } }]
      onFail: build
```

`{ analysers: [<id>, …], require?: { checks: [<check>, …], onFail?: <stage> } }`. `analysers` names one or more entries of `x-analysers`. `require.checks` holds one or more [checks](#2-checks); `onFail` names a sibling stage.

- At every start of the stage, before its worker starts, the runtime runs the listed analysers on every hunk of the run's diff (base to the current head, as `git diff` shows it with its default context). Facts are then those of the current head in every round. An analyser that already wrote its result for the current head in this log is not run again, so a second start at the same head, as after an interruption, writes nothing twice. A session that goes on with the answers to its questions is not a start.
- `require` is evaluated after the analysers and before the worker. When an analyser or a check fails, the worker is not started and the stage has failed as with a failed `x-check`: the start counts as a round, and `onFail` names the stage that handles it (default: the stage itself). That stage is given, for a failed ORF tag check, the annotations and the tags on the diff that failed it, each with its place, value and reason; for a failed `run` check its output, as for any `run` check; for a failed analyser why it failed.

Example: with a coverage analyser that writes `untested` on every hunk and on the diff, valued as the share of the hunk's added lines its report counts that no test ran, the stage above starts its worker only when no hunk has half or more of those lines untested. Tags of an earlier head are stale and don't count, so after a fix only the new head's facts decide.

## 14. Classifying findings

A defect a check could have caught is no reason to change a reviewer. So a factory may have every fixed finding of a run say what could have caught it.

- A **finding** of a run is a thread in its ORF log whose root was written by the worker of a stage with `x-review`, or by an actor of type `human`.
- It is **fixed** when its status is `resolved`, and **open** as ORF defines it. A thread closed as `wontfix` is neither.

### Stage key `x-classify`

```yaml
retro:
  worker: retro
  prompt: { file: stages/retro.md }
  x-classify: true
```

- At the stage's start the runtime gives its worker every fixed finding: the root, its replies, and the change between the head it was raised at and the head it was resolved at. A worker's own fix is committed only when it ends: a finding it resolved itself counts as resolved at the head of that commit. Where the changes together are too long for one input, whole files may be left out of them, each named.
- Before it ends, the worker MUST leave exactly one of these tags on the root of each fixed finding, the first in this order that would have caught the defect:

| Tag | It would have been caught by | The tag's `reason` says |
|---|---|---|
| `catcher/lint`, `catcher/static-analysis`, `catcher/architecture-test`, `catcher/coverage` | the checker of that [kind](#12-stacks-and-their-gate), with no input chosen for the defect | what the rule would have seen |
| `catcher/test` | a test with an input chosen for the defect | the input |
| `catcher/review` | a reader only | why no check could |

- A checker's tag MUST have `x_rule`: `{ rule, file }`, the rule by its id where the tool has one, and the path in the product of the file it goes in.
- A worker that ends with a fixed finding that has none of these tags of its own or more than one, one without a `reason`, or a checker's tag without `x_rule`, has failed the stage, like a review stage without a review. The runtime checks this before the stage's checks.
- Without a fixed finding the stage's worker is not started, nothing of the stage is evaluated, and the stage counts as finished: its edges are followed. It is a start all the same for `x-max-rounds`, so a loop over such a stage ends too.
- A stage with `x-classify` MUST NOT have `x-review` or a gate: its worker judges findings and not the change, and a stage that may be passed over is no place to ask a person.

`catcher/*` is reserved. The runtime writes the six definitions to the log before such a stage starts and refuses these tags from a worker of any other stage. A factory MUST NOT define them in `x-tags` or give them to an analyser.

The worker MUST NOT change a file; when it did, its stage has failed and the change is not kept, whatever its write rules allow. When a run has more than one such stage, the tag of the last worker that judged a finding counts.

When the run is published, the runtime lists the checks proposed (kind, rule, file, and the finding each would have caught) where the person who decides about the change reads them: a product's checks are a person's.

## 15. Documents

What a product has decided is in its decision records, its glossary and its specifications. A worker that is told to read them opens them, or does not; one that gets them retold by another worker gets that worker's reading. So the runtime gives them, word for word.

```yaml
x-documents:
  - { file: GLOSSARY.md, given: always, workers: [builder, reviewer] }
  - { file: "docs/adr/*.md", given: linked, workers: [builder, qa, reviewer, verifier] }
```

- `file`: a path pattern relative to the product repository's root, read as `when` of a [stack](#12-stacks-and-their-gate).
- `given`: `always`, or `linked`: only a document the run's input links to, or a document given to that worker because it is linked links to.
- `workers`: the workers of the factory that are given it.

**A link** is a Markdown link to a file of the repository, or inline code that is exactly the path of one from the root (`docs/adr/0001-money.md`): people name a document both ways. In a document a Markdown link is relative to that document, and one that starts with `/` is from the root. In the run's input, which may come from outside the repository, a Markdown link's leading `./` and `../` are dropped and it names the one tracked file whose path is that or ends with `/` and that; a link that fits no file or several gives nothing. A link with a `#fragment` gives only the section under that heading, up to the next heading of the same or a higher level; a fragment that names no heading gives the whole document. A document linked both ways is given whole.

At every start of a stage the runtime gives its worker the documents that are for it:

- as they are at the commit the run started from, so every round gets the same ones and a run cannot rewrite what it is held to;
- whole and unchanged, each once, with its path, after the add-ons and before the run's input, under one heading that says they need not be opened;
- those given `always` first, in the order of the list and then of their paths, then the linked ones in the order they are linked.

A document (or section) of more than 40,000 characters is not given, nor one that would bring a start over 120,000 in total; the input names each of those with the words that the worker has to open it. A start that only chooses an edge, or that goes on in a session that has them, is given none again.

The run's record and its result list for every start the documents it was given, by path and fragment, and those left out: what a worker had in front of it is then a fact, not a guess.

A runtime MUST refuse to start a run, naming the file, when a `file` without a wildcard that is given `always` is not in the start commit. A symbolic link is not a document. A doctor reports a missing file before a run, and one that is given `always` and is too long to give.

## 16. Size of a ticket

A worker cannot tell how long work takes, so a limit in days or points means nothing. The examples of a ticket can be counted, and each is behaviour someone has to build, test and review.

```yaml
x-tickets:
  files: "docs/tickets/*.md"
  maxExamples: 10
```

- `files`: a path pattern in the product repository, read as `when` of a [stack](#12-stacks-and-their-gate).
- `maxExamples`: 1 or more.

**An example** is a top-level item of a list in the ticket's examples: what stands under a heading `Examples`, up to the next heading of the same or a higher level, or after a paragraph that is only `**Examples**`, up to the next heading or the next paragraph that starts with bold text. A colon after the word and the case of its letters don't matter. A nested item belongs to its example.

The runtime counts at two moments:

- A stage with the check `{ tickets: "sized" }` fails when a ticket is too big or has no example, and its worker splits or completes it. A gate on that stage opens only after the check holds, so a person is never asked to approve such a ticket.
- A runtime MUST refuse to start a run with a ticket key when its input has no example or more than `maxExamples`, and name the count and the limit. A run without a ticket key is not counted.

A factory with the check but without `x-tickets` is an error.

## 17. Limits of a worker

```yaml
x-limits:
  timeout: 3600
```

What one start of a worker may take, for every stage alike. Each key is optional, and a factory that doesn't write one doesn't set that limit:

- `timeout`: seconds. A runtime MAY have a time limit of its own for a factory that sets none, so that a worker that hangs doesn't hang forever.
- `maxUsd`: US dollars. A runtime MUST NOT limit money or tokens when neither the factory nor a person asks for it: such a limit ends a worker in the middle of its work, often with little left to do, and the next start pays for it again.
- `maxTokens`: the tokens the model read for the first time, plus those it wrote. What it reads again from its cache at every step is not counted: that says how many steps there were, not how much work.

**A ticket that takes too long is too big.** When a worker of a run with a ticket key runs past the time limit and the factory has [`x-tickets`](#16-size-of-a-ticket), the runtime MUST NOT start its stage again: the run ends as failed and says that the ticket is to be split. What was built stays on the run's branch. A runtime that takes tickets from a queue SHOULD give the ticket to the stage that writes tickets, with the reason. In a run without a ticket key, and without `x-tickets`, running past the limit is a failure of the worker like any other.

## 18. Out of scope

Run state, evidence storage, the controller's API, and the GitHub or Jira wiring are runtime concerns. This profile defines files, not tooling.

So is isolation. An OFS runner says which environment a worker needs; for Linux it names an image, which describes a file system and its tools. Whether a runtime gives that environment as a process on a prepared machine, a container or a virtual machine is the runtime's choice, made where a run is started. A factory says nothing about it and works the same under each.

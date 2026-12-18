# flock-factory-tools: design

Tools that run a software factory defined in [Open Factory Spec](https://github.com/warpdotdev/open-factory-spec) v0.2.0 with the [Open Factory Profile](https://github.com/flock-community/open-factory-profile) 0.1, and record reviews in [Open Review Format](https://github.com/flock-community/open-review-format) 0.1. The first user is [flock-factory](https://github.com/flock-community/flock-factory).

## Principles

1. **Code owns the flow; agents may add work, never skip it.** Every check, gate, round limit and shortcut is decided by this tool, never by a model.
2. **The specs are the contract.** This repo implements OFS + profile + ORF; it doesn't extend them. A missing feature is a PR on the spec first.
3. **Files, not services.** Run state, events and reviews are files in the product repo's `.factory/`. No server is needed to run a factory.
4. **Claude Code first.** Workers run as Claude Code agents. Other harnesses come later.

## Components

| Component | What it does | Milestone |
|---|---|---|
| `orf` | Append, fold, validate and query Open Review Format logs | M1 |
| `profile` | Load and validate a factory tree: OFS + profile schemas and cross-file rules | M2 |
| `runtime` | The controller: run state, next step, checks, edges, gates, rounds | M3 |
| `claude-code` | `sync` (agents, skills, hooks into `.claude/`), the `/factory` command, hook entry points | M4 |
| `doctor`, `init` | Check whether a repo is factory-ready; write the files it needs once | M5 |
| `viewer` | Graded diff: hunks ordered by `risk`, with ORF threads; export ORF to a GitHub review | M6 |
| `eval` | Run benchmark suites on two factory versions and compare | M7 |

One CLI, `factory`, exposes all of them.

## 1. ORF (`factory orf …`)

| Command | Behaviour |
|---|---|
| `orf append <log> <event.json>` | Validates the event against the ORF event schema and the writer rules (no duplicate ids, no event that makes the view invalid). Appends one line under a file lock |
| `orf view <log> [--diff <file>]` | Folds the log: dedupe by `eid`, order by `at`, **defer** events whose target doesn't exist yet. Prints the view; with `--diff` also checks anchors |
| `orf check <log> no-open-blocking` | Exit 0 when no thread root is `blocking` and `open` |
| `orf check <log> tag-below <id> <value>` | Exit 0 when every value of the tag, on the diff and on open roots, is below `value` |
| `orf github <log> --pr <n>` | Posts the view as a GitHub review using ORF's GitHub mapping |

Policy enforced on append: a worker may not set `resolved` or `wontfix` on a blocking thread it didn't author. Humans may.

**Done when:** the three ORF examples (`minimal`, `full`, `rework`) fold exactly into their views; `rework` fails without deferral; every validation error and warning in ORF's spec has a test.

## 2. Profile (`factory validate <factory-dir>`)

- Schema validation with the profile's per-file schemas (`factory`, `worker`, `benchmark-task`, `skill`) and OFS schemas for the rest. Schemas are bundled, pinned to the spec commits, and resolved offline.
- Cross-file rules: exactly one foreman; every worker, prompt file, hook directory, runner and benchmark task exists; `onFail` and `x-join` name sibling stages; joined stages lead to the join; `x-parallel` stages have several edges; `end` reachable; every stage reachable via edges or `onFail`; an edge to less checking has `x-when`; skill sources resolve at their commit.
- Output: errors and warnings with file and path, exit 1 on errors.

**Done when:** the flock-factory tree validates clean, and each rule above has a failing fixture.

## 3. Runtime (`factory run …`)

A **run** is one pass of one input (an idea or a ticket) through the blueprint. State lives in `.factory/runs/<run-id>/` in the product repo:

| File | Content |
|---|---|
| `run.json` | factory ref and version, ticket, branch, status (`running`, `waiting`, `escalated`, `done`, `failed`), current stages, rounds per stage, gate answers |
| `events.jsonl` | Every transition, check result and gate answer, with time and commit. The audit trail |
| `review.jsonl` | The run's ORF log. `diff.head` follows the branch; `diff.ticket` and `diff.run` are set at start |
| `checks/<stage>-<n>.log` | Output of each `run` check |

### Commands

| Command | Behaviour |
|---|---|
| `run start <factory> --ticket <key> \| --idea <text>` | Creates the run, picks the start edge (deterministic when the input type decides it) |
| `run next` | Prints the next action as JSON: `stage` (worker, prompt, inputs), `choose` (eligible edges with their `when`), `gate` (prompt, expected outputs), `escalation`, or `done` |
| `run done <stage>` | The worker says it finished. The runtime runs `x-check`; on failure it routes to `onFail` with the failure output as input; on success it evaluates edges |
| `run choose <stage> <target>` | The worker picks among eligible edges. Refused if the target isn't eligible |
| `run answer <stage> <gate> <answer>` | A human answers a gate. Only accepted from a human session (see M4) |
| `run status` | Human-readable state and history |

### Stepping rules

1. Leaving a stage requires all `x-check` checks to pass.
2. An edge is **eligible** when its `x-when` passes (or it has none). One eligible edge, or an unconditional `to`: follow it. Several: the worker chooses with `run choose`.
3. `x-parallel`: start every edge's target at once. `x-join`: a stage starts when each listed stage has finished at least once and none is running.
4. Each stage start increments its round. Past `x-max-rounds`: status `escalated`, open the escalation gate (`continue`, `rework`, `stop`).
5. Gates pause the run (`waiting`) until `run answer`. Edges may then read the answer.
6. Every step appends to `events.jsonl`; nothing is overwritten.

**Done when:** the flock-factory blueprint runs as a state-machine test with fake workers: happy path, failing check to `onFail`, low and high risk routing, parallel build and acceptance tests with join, round limit to escalation, gate revise loop.

## 4. Claude Code integration

### `factory sync <factory> <product-repo>`

Writes what Claude Code needs into the product repo, and records it in `.factory/sync.lock` (factory version, skill commits, file hashes):

| From the factory | To Claude Code |
|---|---|
| `workers/<name>/worker.md` | `.claude/agents/<name>.md`: `name`, `description`, `model` from the harness; body = worker prompt |
| `skills/`, `workers/<name>/skills/`, `x-skill-sources` | `.claude/skills/<name>/` (sources fetched at their commit into a cache). Worker-scoped skills: listed in that agent's prompt |
| `hooks` with `format: claude-code` | Merged into `.claude/settings.json`: hooks appended, `permissions.deny` combined |
| Runtime hooks | `Stop` → `factory hook stop`, `SubagentStop` → `factory hook subagent-stop`, `UserPromptSubmit` → `factory hook user-prompt`, `PreToolUse` → `factory hook pre-tool` |

### Running a ticket (in one session)

1. You type `/factory PRICE-123` in Claude Code. The command runs `factory run start` and tells the main agent to loop: `run next` → do the action → `run done`.
2. A `stage` action: the main agent calls the stage's worker as a subagent with the stage prompt and inputs. `x-parallel`: subagents in parallel.
3. `factory hook subagent-stop`: validates the worker's ORF events and that it touched only allowed files.
4. `factory hook stop`: if the run isn't `done`, `waiting` or `escalated`, it exits 2 with the next action. The main agent cannot stop halfway.
5. A gate: the main agent shows the gate prompt and evidence to you. You answer with `/gate <answer> [notes]`. A `UserPromptSubmit` hook (`factory hook user-prompt`) sees your message before the model does and records it with `run answer`. The agent can never answer: a `PreToolUse` hook denies `factory run answer` from any tool call.

Later, option B: the runtime starts a headless Claude Code session per stage in a worktree, for parallel and unattended runs. Same state files, same commands.

**Done when:** one real ticket in a sample Kotlin repo goes from `/factory` to a pull request with ORF review, with one rework round.

## 5. Doctor and init

`factory doctor <repo>` checks the repository requirements and prints pass/fail per item, exit 1 on any fail:

- one check command exists and passes; acceptance-test source set exists;
- protected paths denied in `.claude/settings.json` and owned in `CODEOWNERS`;
- branch protection on `main`: required checks, dismissed approvals on new commits (via `gh api`);
- `docs/adr/`, `GLOSSARY.md`, product brief, `AGENTS.md` present;
- lock files present; no secrets (gitleaks).

`factory init <repo>` writes the missing files from templates, once. It never overwrites. The Flock Kotlin stack (detekt rules, Byterails, Wirespec, KMapper) is **not** part of init: that's `flock-kotlin-conventions`.

## 6. Viewer

`factory view <run>`: a local web page with the run's diff, hunks ordered by `risk` (read carefully / read / skim from the tag's bands), each with its reason, question and ORF threads. Plus `orf github` for the same on a pull request.

## 7. Eval

`factory eval <factory> --base <ref> --head <ref> --suite core --runs 5`:

1. For each task: a worktree of the product repo at `startingRepoRefs`.
2. Run the factory at each ref, entering at the suite's `stage`, with the task's `prompt` as input.
3. After the worker finishes: copy `x-hidden-tests`, run the task's `x-check`.
4. Report per task and per ref: pass rate, rework rounds, escalations, cost, time. Verdict per `x-learning.accept.rule`.

Runs on every pull request to the factory repo, posting the report as a comment.

## Technology

Kotlin, JVM 21, Gradle with the Flock conventions. One Gradle module per component, plus `cli`. JSON with kotlinx.serialization, keeping unknown `x_`/`x-` fields; YAML via a parser that keeps line numbers for error messages; JSON Schema 2020-12 validation with bundled schemas. The CLI ships as a runnable jar; a native image is optional later, if hook start-up time matters.

## Build order

M1 ORF → M2 profile → M3 runtime → M4 Claude Code → first real ticket → M5 doctor/init → M6 viewer → M7 eval (after about 20 tickets).

## Open decisions

- Native image or JVM jar for the hooks (start-up time per hook call).
- Where the skill cache lives (`~/.cache/flock-factory` or in the repo).
- How `run answer` proves a human typed it in option B (no live session).

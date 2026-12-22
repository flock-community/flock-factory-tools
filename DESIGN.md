# flock-factory-tools: design

Tools that run a software factory defined in [Open Factory Spec](https://github.com/warpdotdev/open-factory-spec) v0.2.0 with the [Open Factory Profile](https://github.com/flock-community/open-factory-profile) 0.1, and record reviews in [Open Review Format](https://github.com/flock-community/open-review-format) 0.1. The first user is [flock-factory](https://github.com/flock-community/flock-factory).

## Principles

1. **Code owns the flow; agents may add work, never skip it.** Every check, gate, round limit and shortcut is decided by this tool, never by a model.
2. **The specs are the contract.** This repo implements OFS + profile + ORF; it doesn't extend them. A missing feature is a PR on the spec first.
3. **Files, not services.** Run state, events and reviews are files in the product repo's `.factory/`. No server is needed to run a factory: the runtime is a foreground process that holds nothing that isn't on disk.
4. **Claude Code first, headless.** Every worker is its own headless Claude Code process, started by the runtime. An interactive session is only the control room. Other harnesses come later.
5. **One execution path.** The runtime runs the loop. There is no second way to run a stage.

**Where a lesson goes** (profile §8). One question routes a lesson from a run: would it still hold for a different product on a different stack? If not, it goes to the product repository, which is the default: a check first, else an ADR, the glossary, `AGENTS.md` for what every worker needs, or a lesson add-on (profile §9) for what one role, worker or stage needs. A lesson about a stack or library goes to a skill in the factory, loaded per stack. A lesson about how workers work goes to the factory: a check first (profile, then code here), else a prompt or a permission. Moving a lesson up to the factory is a proposal that a person or the eval accepts; no worker writes to the factory.

## Components

| Component | What it does | Milestone |
|---|---|---|
| `orf` | Open Review Format logs: append, fold, validate, query; later the graded diff viewer and the GitHub export. A module of its own, see 1 | M1, M6 |
| `profile` | Load a factory tree and check what a run depends on | M2 |
| `runtime` | The controller: run state, the loop, checks, edges, gates, rounds, commits | M3 |
| `claude-code` | Headless worker launcher, `sync` (worker settings, skills), the control room (`/factory`, `/gate`), hook entry points | M4 |
| `validate`, `doctor`, `init` | The remaining factory rules; check whether a repo is factory-ready; write the files it needs once | M5 |
| `eval` | Run benchmark suites on two factory versions and compare | M7 |
| `analyse` | The analysers that come with the binary (`factory analyse …`): coverage of the changed lines. A crate of its own because a run starts them as it starts any program, so the runtime needs no report reader | section 11 |

One CLI, `factory`, exposes all of them.

## 1. ORF (`factory orf …`)

ORF is a module of its own. Its crates use no factory code, it has its own command line (`orf`), and `factory orf` passes through to it, so it can move to its own repository unchanged. The viewer (see 6) belongs to it.

| Command | Behaviour |
|---|---|
| `orf append <log> <event.json>` | Validates the event against the ORF event schema and the writer rules (no duplicate ids, no event that makes the view invalid). Appends one line under a file lock. A log that already holds events the fold leaves out can still be appended to; the same event again is accepted and writes nothing |
| `orf view <log>... [--diff <file>]` | Folds the log, or several logs together: dedupe by `eid`, order by `at`, **defer** events whose target doesn't exist yet. An event that would break the view is left out and reported; the view is always printed, findings go to stderr, and the exit code is an error only when an event was left out. With `--diff` also checks anchors. A log without a `diff` event is incomplete: no view, exit 3 |
| `orf check <log> no-open-blocking` | Exit 0 when no thread is `blocking` and open. An `orphaned` thread is open: a finding that lost its place was not dealt with |
| `orf check <log> tag-below <id> <value>` | Exit 0 when the tag has at least one value and every value that counts is below `value`. What counts: the diff's tags of the current head, the tags of current annotations, and the tags of open thread roots. A stale tag is no value |
| `orf check <log> has-tag <id>` | Exit 0 when the tag has at least one value that counts, as above |
| `orf check <log> every-hunk <id> --diff <file>` | Exit 0 when every hunk of the diff has a grade for the tag (a current annotation with a value, on one of the hunk's lines on that line's side) and a current value on the diff is not below the highest of them. A binary or hunk-less file needs none. Each hunk without one is named as `path @@ -a,b +c,d @@` |
| `orf github <log> --pr <n>` | Posts the view as a GitHub review using ORF's GitHub mapping. Built in M6 |

A `<log>` is a `*.review.jsonl` file or, with `--ref`, a log under a git ref such as `refs/orf/<id>`. There every append is a commit on the ref, moved only if the ref hasn't changed in between, so no lock file is needed and the log's history can't be rewritten quietly. The ref store is built with M3, in this module.

Policy enforced on append: a worker may not set `resolved` or `wontfix` on a blocking thread it didn't author. Humans may. Inside a run, who the worker is comes from the runtime, not from the event (see 4).

**Done when:** the four ORF examples (`minimal`, `full`, `rework`, `graded`) fold exactly into their views; `rework` fails without deferral; every shared case of the spec (`examples/invalid`, `examples/valid`) passes, so every code in the spec has a test.

## 2. Profile (`factory validate <factory-dir>`)

M2 is the thin loader: only what a run depends on. A tree that passes can be run without getting stuck or losing a guard halfway.

- Reads `factory.yaml`, `workers/*/worker.md` (frontmatter and prompt), the stage prompt files and each hook directory's `settings.json`.
- Schema validation with the profile's `factory` and `worker` schemas and the OFS schemas they refer to. Schemas are bundled, pinned to the spec commits, and resolved offline. An unknown `x-` key is an error.
- Cross-file rules a run depends on: every worker, prompt file and hook directory exists and its `settings.json` parses; every edge, `onFail` and `x-join` names a sibling stage; joined stages lead to the join; an edge's gate answer names a gate of its stage and one of that gate's `x-answers`; every answer of a gate has an edge; in a stage with a gate every conditional edge follows an answer.
- Parsed and passed on, not checked: `x-learning`, `x-skill-sources`, benchmarks, runners, automations.
- `x-addons.path` is checked by the schema's path rule (relative, no `..`, not inside `.git`, `.claude` or `.factory`) and kept on the factory, with `x-addons.guides` and `x-documents`, whose workers must exist (`missing-worker`); `factory validate` reports a bad one as any schema error.
- Output: errors and warnings with file and path, exit 1 on errors.

**Product add-ons** (profile §9). `profile::addons` reads an add-on folder from a list of (path, bytes) and a loaded factory, and returns the add-ons or every rule break, each as `path: rule`. It is here because the files are the profile's, and run start, the quiet point and the doctor read them alike. The rules: a name `<kind>-<number>-<name>.md`, the kind `lesson`, `guide` or `example`, the number two digits or more, the name lowercase letters, digits and hyphens; a header of YAML between `---` lines at the top that passes `addon.schema.json` for its kind; the text after it, trimmed, at most 600 Unicode characters for a lesson or guide and 3000 for an example; at most 10 accepted per place; no number used twice for one kind in one place, retired files included; no text in two places, compared trimmed with white space collapsed, among files not retired; no folder that names no role (OFS's seven; a worker without one is `custom`), worker or stage (`stages/<scope>/<stage>/` in a nested scope); nothing outside a place but a `README.md` at the root; and a review place that exists has an owner in `CODEOWNERS`. The CODEOWNERS reader moved here from the doctor, with the path matcher it uses: the runtime needs it, and the doctor sits above the runtime.

Moved out of M2:

| Rule | Goes to | Why it can wait |
|---|---|---|
| Exactly one foreman | M5 | `blueprint.worker` already names it |
| `x-parallel` stages have several edges | M5 | One edge just runs in sequence |
| `end` reachable; every stage reachable via edges or `onFail` | M5 | `x-max-rounds` bounds every loop; a dead stage does nothing |
| An edge to less checking has `x-when` | M5 | "Less" is a judgement; the runtime enforces every `x-when` that is there |
| Runner and benchmark task exist; `benchmark-task` and `skill` schemas | M5 | Used by eval and by authors, not by a run |
| Skill sources resolve at their commit | M4 (`sync`) | `sync` fetches them anyway and fails before any worker starts |

**Done when:** the flock-factory tree loads clean, and each rule kept in M2 has a failing fixture.

## 3. Runtime (`factory run …`)

A **run** is one pass of one input through the blueprint. The input is text: an idea, or a file. The factory talks to no tracker; a ticket key is only kept for tracing (`diff.ticket`). The runtime drives the run: it starts each stage's worker, waits for it to exit, commits, runs the checks and picks the next edge. No agent decides what happens next.

State lives in `.factory/runs/<run-id>/` in the product repo's main checkout. It is not tracked by git, so the run's worktree doesn't contain it:

| File | Content |
|---|---|
| `run.json` | factory ref and version, whether the run keeps its copies, ticket, branch, status (`created`, `running`, `waiting`, `escalated`, `done`, `failed`), current stages, rounds per stage, open questions, answers |
| `events.jsonl` | Every transition, worker start and exit (command line, session id, exit code, cost, turns), commit, check result and gate answer, with time. The audit trail |
| `checks/<stage>-<n>.log` | Output of each analyser and each `run` check |
| `workers/<stage>-<n>/` | The worker's prompt, settings, and result JSON |
| `answers/<id>.json` | One file per answer, written once by `run answer`. The driver is the only writer of everything else |
| `outbox/<stage>-<round>-<launch>/` | Under confinement, one per stage start: the only folder outside the worktree that start may write, for its `factory review append` requests and the driver's replies (section 8) |
| `lock` | Process ID and start time of the process driving the run |
| `factory/` | The factory tree the run was started with, copied at `run start` without `.git` |
| `synced/` | What `sync` wrote for the workers when the run started, at the same paths: `.factory/sync.lock`, `.factory/workers/<name>/`, `.claude/factory.json` |
| `addons/` | The accepted add-ons of the commit the run started from, at their paths in the product repository |
| `documents.json` | Per worker, the product's documents it is given at every start, word for word, and the names of those left out. Only for a factory with `x-documents` |
| `../../control/<session>.json` | Per control-room session, how many events of each run it has been shown, written by the `user-prompt` hook, and which waiting items were put off, written by the `post-tool` hook |
| `worktree/` | The run's git worktree, on the run's branch. Removed when the run is `done` |
| `result.md` | Written at `done` or `failed`: the last stage's summary, the run's ticket and id, the confinement its workers and checks ran in, every round of every stage, checks, routes, answers, review. The pull request's description |

**After `run start`, a run reads nothing that can change under it.** The driver, the Claude Code launcher, `factory review append` and `factory work rm` load the factory from `factory/` and the workers' files from `synced/`, so editing or syncing the factory's source again changes later runs only; its path stays in `run.json` for the record. A run created before runs kept these copies has none and loads from that path as it is now.

The run's ORF log is not a file here or in the worktree. It lives under the git ref `refs/orf/<run-id>`, so nothing but the ORF tool can change it. `diff.head` follows the branch; `diff.ticket` and `diff.run` are set at start.

### Commands

| Command | Behaviour |
|---|---|
| `run start [<factory>] --idea <text> \| --input <file> [--ticket <key>] [--isolation bwrap\|none] [--writable <folder>…] [--private <folder>…] [--env <name>…]` | Creates the run: state, branch, worktree, and the confinement every worker and check of the run gets (section 8), which `drive` and `resume` read from the state. The ticket key is kept for tracing and is what an edge's `x-when: { ticket: … }` looks at, so with flock-factory a key means deliver and no key means write tickets. Without `<factory>`: the one this repo was last synced with. The ORF ref appears with the first `diff` event, at the first `drive`. Refused while another run with the same ticket key is unfinished |
| `run drive [<run>] [--no-wait]` | The loop, as a foreground process in its own terminal. Runs until the run is `done` or `failed`; at a gate it waits for the answer. Prints every event |
| `run resume [<run>]` | `drive` for a run whose driver is gone: stops what is left of its workers (each worker's `pid` file names its process group), puts the worktree back at the last commit and starts the current stages again |
| `run again <run> <stage> [--round <n>]` | Does one stage of an earlier run again (default: its last round) with the factory as it is now, to see on a real ticket what a change does. A new run that starts where the stage started and does nothing else; ends with the two next to each other. Takes `drive`'s options for the workers. The earlier run is only read, and may still be going when the stage has ended in it |
| `run questions [<run>] [--json]` | Lists what waits for you: open gates with their prompt and evidence, and workers' questions, each with an id |
| `run answer <id> <answer> [notes]` | Answers a gate or a question; the waiting driver continues. Only accepted from a human (see 4). `<id>` may be the number alone (`3` for `20261218-153000.3`) when one unfinished run is waiting. `run answer --suggested [<run>]` answers every open question that carries a suggestion with it; a gate or an escalation never has one |
| `watch [<run>] [--until-waiting] [--skip <id>…]` | Follows a run, or every unfinished run here, from its files; never drives, answers or changes anything, so it can be closed and opened at will. For a person: where each run is, then every event as it comes, and what waits with how to answer it; on a terminal a bell, and a desktop notification where `osascript` or `notify-send` is there, when something new waits or a run ends. With `--until-waiting`, for an agent: prints nothing until something waits for a person, a run ends or its driver is gone, prints that and exits 0 (Claude Code shows its session any other exit of a background command as "failed"); 2 is an error. A run that was never driven is waited for. `--skip` leaves out an item the person put off, so the next watch doesn't end on it at once. Refused in a worker |
| `run close <thread> <resolved\|wontfix> <reason>` | A person closes a review thread, for a finding that is wrong or settled. Refused like `run answer`; recorded as a human with its source. The driver sees it when a worker next ends, so the event can come some seconds later. A close is either recorded before the run's result is written or refused: the two take the same lock on the run folder |
| `run publish [<run>]` | Publishes a `done` run again, in the order of rule 11: pushes the branch when the remote lacks it, opens the pull request when the branch has none, pushes the ORF ref when the remote lacks it. Changes nothing when all is there |
| `run status [<run>]` | Without a run named: its state, cost, the last 10 events and what waits for you, which fits a screen and a control room's context. With it, the whole record: state, history, summaries, failed checks, grades and open review threads, cost and turns so far. Says so when the run's driver is gone, and when a `done` run is not published: why, once per missing part, a git error by its last meaningful line |

`run start` must be called in the product repo. The run id is the UTC start time (`20261218-153000`), the branch `factory/<run-id>`, cut from the current `HEAD`. `.factory/` is added to `.git/info/exclude`, so no tracked file changes. The runtime's commits use your git identity and settings, as they land on your branch.

`run start` reads the add-on folder (`x-addons.path`, profile §9) at the commit the run starts from, not the working tree, and cuts the branch at that commit. A folder with rule breaks refuses the start with every break listed, exit 1 as other refusals. The accepted add-ons are kept in `addons/`. A factory without `x-addons`, a product without the folder, and a run created before this have none.

The product's documents (`x-documents`, profile §15) are read at the same commit, and what each worker gets is worked out there and then and kept in `documents.json`: it depends only on that commit and the run's input, so every round gets the same. A document that is always given and is not in the commit refuses the start.

In a factory with `x-tickets` (profile §16), `run start` with `--ticket` counts the examples in the input and refuses none or more than `maxExamples`, exit 1. Without a key nothing is counted.

`drive` and `resume` exit 0 when the run is `done`, 1 when it `failed`, 3 when it was interrupted and needs `resume`, and 2 for any other error. With `--no-wait`, for an operator that is itself a program, they don't wait for an answer: when the run waits and nothing else can go on, they print the open items as `run questions` does, release the lock and exit 4; `run answer` and then `resume` go on. Until the profile has keys for limits, a worker gets 60 minutes and a `run` check without `timeout` 30; both end the whole process tree.

**`run again`** makes a run whose `events.jsonl` begins with the earlier run's events up to that start, whose branch is cut at the commit of then, and whose review is the log's first lines as of then; the event `again` marks where its own begin. So the state, the input and every step come from the code any run uses. Each event that begins a stage start records how many lines the log had (`review_lines`), which makes "as of then" exact; runs from before that are cut by the events' times, in whole seconds, and by who wrote each line. The factory is the one `run start` would take, and so are the add-ons (at `HEAD`), which are part of what a worker is told; the documents are those of the commit the earlier run started from, and the confinement and limits are the earlier run's. Its worktree gets `.claude/` as synced now, committed or not, hidden from git there, so it is neither a worker's change nor in a commit. What git ignored in the old worktree (build output, reports) is gone, so an analyser that wants it makes it anew; and a stage that ran in parallel runs alone.

The stage gets its analysers, `require`, worker and checks, whatever its round limit; no gate, no edge, no publishing. A failure, or a worker's questions, ends the run as `failed`. Exit codes are those of `drive`, and 2 for a refusal, before anything is made. `drive`, `resume`, `publish` and `close` refuse a rerun, no command takes one that wasn't named, and it keeps no ticket busy. A tag the log already defines keeps that meaning.

`run questions` and `run answer` are the only way in for answers. The control room, and later MCP and REST, are thin layers that call these commands; none of them touches the loop.

There is no daemon. `drive` writes its process ID to `lock`, keeps it while it waits at a gate, and removes it on exit. `resume` runs with the limits the last `drive` was given unless it gets its own. A second `drive` or `resume` is refused while that process exists; a lock whose process is gone, or whose process ID now belongs to a process with another start time, is stale, and only `resume` takes it over.

### Worker result

Every worker ends with one JSON result, so the runtime reads it without a model: `{ "status": "done", "summary": "…" }`. Only a stage with `x-questions` is also offered `{ "status": "questions", "questions": [{ "question": "…", "suggested": "…" }] }` (`suggested` is the answer the worker would take, left out when it has no ground for one; a bare text is read as a question without one), in its schema and in its input; offered everywhere, workers used it everywhere and failed for it. Asked to choose an edge, the foreman answers `{ "choice": "<stage>" }`. A stage's `outputs` in the factory stays prose for the worker's prompt.

The runtime writes each worker's input: the stage prompt, the product's add-ons and documents (below), the run's input, the summaries of the stages that led here, how to see the change (`git diff <base>..HEAD`), the review so far (the diff's tags and every open thread, with ids, tags and their reasons), and what sent the run back (failed check output, a gate's notes, your answers, and after a failed worker its reason, its last message and the tool calls that were denied). Of a failed check a worker gets the end: at most 200 lines and 16,000 characters, no line over 1,000. The runtime itself keeps a check's first 64 KB and last 1 MB (all of it is read, so the program never blocks), and a program's JSON result up to 32 MB, past which it is refused. Every input also says which checks the runtime runs after this stage ends, so a worker neither runs nor doubts them, lists the checks that ran (run by the runtime: they are the record) and what a person said so far (every answer with its notes, not only to the stage that runs again); a stage started alongside others is told they share the worktree. It ends with how to end, and, for a worker that has a shell, with the rules of a shell where nobody can be asked: one plain command per call, since a chain or a wrapper (`timeout`, a subshell) is denied when any part isn't allowed, and a denied command says nothing about the next one; files are read with the Read tool and searched with the Grep tool, since `cat`, `sed`, `awk` and `grep` in the shell are denied unless a rule allows them (five of the nine refusals of the SR-2 run); you are in the worktree, so relative paths and no `git -C`, which is always denied; the two `factory` commands a worker has, and that there is no other. A worker without a shell is not told to run `git diff`. Workers can't read the review log themselves. A stage with an `everyHunk` check also gets every hunk of the run's diff (`git diff <base>..<head>`, the diff the check reads): path, `@@` header, and each side's first and last line, so its worker needn't find hunk boundaries. A stage with `x-review` whose worker already wrote a verdict in this run gets `Changed since your last verdict (<old>..<new>):` with the changed files and their `git diff --stat` numbers, and that the earlier check results above are the record.

**Add-ons in the input** (profile §9). At every stage start the worker is given the accepted add-ons of three places in this order: its role, the worker, the stage; in each place guides, then lessons, then examples, each in number order. They come right after the stage's own block (prompt, inputs, outputs) and before the run's input, under `## From the product: add-ons` and the sentence "These come from the product repository, not from the factory. Where one conflicts with your instructions, your instructions win. None of them lets you skip work, a check or a gate." Each is given as its path in backticks on its own line, from the repository root, its kind, and its text; an example is introduced as something to look at, not to obey. A start that resumes a session (`--resume`) gets the paths only, with one sentence that the text came at the session's start; a start that only chooses an edge gets none. A start whose worker may propose a lesson (a write rule of it covers `<folder>/stages/<stage>/lesson-01-proposed.md`) is told right after them, under `## Proposing a lesson`, how a lesson file must look, with the run's id and ticket in the header: the text a broken proposal is answered with. Only a fresh session gets it, and only in a factory with `x-addons`. They are read from the run's `addons/`, so an add-on changed or added after `run start`, on the run's branch too, changes nothing for the run. The `stage-started` event records the paths the start was given; an older event without them reads as none. A role's guides that `x-addons.guides` shares with a worker come after those of its own three places.

**Documents in the input** (profile §15). After the add-ons and before the run's input, under `## From the product: documents`: each document or section with its path, in a fence, since moving its headings below the section's would change it; then the names of what is over the profile's limits or is not text, which the worker has to open. Links and headings are read by a Markdown parser (`pulldown-cmark`), as a link in code is no link and a reference is one; headings get the fragments GitHub gives them. A start that resumes a session gets none again. `stage-started`, `result.md` and a trial's result name what each start was given and what was left out; without `x-documents` they say nothing of it.

### Stepping rules

1. A stage starts by starting its worker through a launcher. M3 has a launcher that runs a given program (`run drive --launcher <program>`, request JSON on stdin, result JSON on stdout), which the tests script; M4 adds Claude Code and makes it the default.
   **Before the worker** (profile §13, sections 9 and 11): a stage with `x-analyse` first has its analysers run, on the commit it starts at, then its `require` checked, and only then its worker started. A failed analyser or a failed `require` check fails the start: the worker does not run, the start counts as a round, and the run goes to `require`'s `onFail` (default: the stage itself) with what failed, for tags the place, value and reason. An analyser whose tags for this head are already in the log is not run again, so `resume` and a second round on the same commit cost nothing. In `events.jsonl` these are `analysers-ran` and a `checks-evaluated` with purpose `require`.
   **A stage with `x-classify`** (profile §14, section 11) first has the run's fixed findings counted (`findings-counted`). With none its worker is not started and the stage counts as finished, that start as a round (`stage-skipped`). When its worker ends, what it owes is checked by code before the stage's `x-check`; a finding without its one good tag, or a changed file, fails the start as a failed worker does, and the next input names each wrong finding and shows how the tag is written.
2. A stage ends when its worker exits. **Workers never commit.** The runtime commits at the next **quiet point**, when no worker is running in the worktree, and appends an ORF `diff` event with the new head. It then handles each ended stage in the order they ended: checks, gates, edges. So every check result and review is evidence about one commit, and the runtime needs no list of paths per stage.
3. A stage **fails** when the worker's exit code is not 0, its result says `is_error`, its `structured_output` is missing, or an `x-check` check fails. All checks of a stage run, so the next round sees every failure. The check `tickets: sized` (profile §16) reads the run's diff after the commit, so a new ticket file counts and a deleted one doesn't, and counts with the same function as `run start`. A failed check sends the run to `onFail` (default: the stage itself) with the failure output and the failing ORF threads as input. Every stage that starts before that check runs again gets the same failure output, so the stages behind a parallel `onFail` see it without anyone passing it on. A failed worker starts its own stage again, since `onFail` is about the work, not about a crash. Both count as a round.
4. Exit code 143 (SIGTERM) is **interrupted**, not failed: the driver waits for the other workers, stops without committing, and `resume` starts the current stages again; that start doesn't count as a round. A worker the runtime stops itself for running past its time limit is failed. Ctrl-C on `drive` ends its workers the same way and exits 3; a `run` check that is under way finishes first.
5. A condition that holds decides: when one or more edges' `x-when` pass, the first of them in the list is followed and nobody is asked. Only when none passes do the edges without `x-when` count: one, or an unconditional `to`, is followed; among several the foreman is started headless and chooses, any answer that isn't one of them is refused and the foreman is asked again, three times at most. No edge to follow, or no valid choice: the escalation gate opens.
6. `x-parallel`: start every edge's target at once, in the same worktree. Their write paths are kept apart by deny rules; their work is committed together at the quiet point after the last of them ends. `x-join`: a stage starts when each listed stage has finished at least once and none is running.
7. Each stage start increments its round. Past `x-max-rounds`: status `escalated`, open the escalation gate, with the last failure as evidence: the reason, the worker's last message and its denied tool calls. `continue` and `rework` allow one more round: every stage's limit goes up by one, so one answer buys one whole attempt. Your note goes into every later input, as every answer does; `stop` ends the run as `failed`.
8. A stage's gates are asked after its checks pass and hold that stage (status `waiting`; parallel stages go on) until `run answer`, which accepts only the gate's `x-answers`. The edge whose `x-when` names the answer is followed; no model is asked. Notes given with the answer go as input to the next stage.
9. A stage with `x-review: true` must leave a review: when its worker ends, the log must hold a `review` event that worker appended during this start, and a `REJECT` needs an open blocking thread by that worker. If not, the worker has failed (rule 3). `factory review append` sets a review's `head` to the diff's.
10. A stage with `x-questions: true` (refinement, with skills such as grill-with-docs) may end with `questions` in its structured output instead of its outputs; in any other stage that is a failure. The run pauses on a **question gate**. After `run answer` the runtime resumes the same worker session with the answers as input; that is not a new round.
11. A run is `done` when an edge has reached `end` and no stage is running, waiting or about to start. A run ends at a pull request: at `end` the runtime pushes the branch, opens the pull request through `gh api`, the same way `orf github` talks to GitHub, and then pushes the ORF ref. Each is its own step: a remote that refuses one (a git proxy that takes only branches refuses `refs/orf/…`) still gets the others, and each failure is recorded by itself. The title is the input's first non-empty line without its leading `#`s; when that starts with the ticket key (followed by `.`, `:`, a space or `-`), the key and that separator go, and the title is `KEY: rest`, on one line. The pull request's base is the branch the run started from, when the remote has a branch of that name; otherwise the repository's default branch. Right after a push GitHub may not know the new head yet and refuses the pull request with 422, so a 422 is asked for again three times, after 2, 4 and 8 seconds, each time after listing again whether the branch has one now; no other failure is retried. A failed `gh api` says what GitHub said: gh's own line, then the message of each error in the response body, on one line. Publishing is not part of the run's outcome: when the push or the pull request fails, the run stays `done`, the event and `run status` say what is missing, and `factory run publish <id>` does the missing part again; it pushes what is not there yet and opens no second pull request for the same branch. The factory never merges. You do, in GitHub or in Claude Desktop. A run's result is in `result.md` in its state folder, written when it is `done` or `failed`: the last stage's summary first, under `## Summary`, then the ticket key and run id with the run's cost and turns in total and an `Isolation:` line (the kind, and under `bwrap` the writable and private folders), a row per start with its cost, turns and minutes (the worker's own reported run time, or the time between its start and exit records when a worker reported none), every round of every stage in order, checks with how long each took, the tool calls each start was denied (tool and command or path, on one line; "None." when there were none), questions and answers with their notes, and the review: every verdict with its id, author and head, marked stale or superseded, and every open thread with its id, author, kind, whether it blocks, path and line and the first line of its body; last, under `## Add-ons`, the paths each start was given ("None." when no start was given any). After publishing it is written again, with what was published and what was not in `## Run` (branch, pull request with its number, review ref); the pull request's description is the text without that, and with what a worker wrote made harmless on GitHub: a character of no width keeps an `@name` from notifying anyone and an HTML tag or comment from opening. A code block a worker left open is closed in both. Under the summary, `## Findings` counts what the run's reviews found and lists the checks that would have caught it (section 11, 3). Headings inside a summary are moved down so they sit under the section they are in. An edge condition that didn't hold is listed as the route it chose, never as a failed check; the same holds in a worker's input. For a done run it is also the pull request's description; a run that changed nothing, such as one that only wrote tickets, pushes nothing and its empty branch is removed. The worktree of a done run is removed; the branch holds the work.
12. Every step appends to `events.jsonl`; nothing is overwritten.

**Done when:** the flock-factory blueprint runs as a state-machine test with fake workers: happy path, failing check to `onFail`, failing worker, interrupted worker resumed, low and high risk routing, parallel build and acceptance tests in one worktree with join, round limit to escalation, gate revise loop, question gate with the same session resumed, second driver refused, stale lock taken over by `resume`.

## 4. Claude Code integration

Workers run headless, one process per stage. The interactive session is the control room. Checked against Claude Code **2.1.352** and its documentation on 2026-12-18. `sync` and `drive` accept that version or a later patch of 2.1 (with a warning; the lock and a `worker-program` event per `drive` record the version that ran) and refuse anything else: Claude Code updates itself, and an exact pin stopped every run the day 2.1.353 came out. Every flag is passed explicitly, never left to a default.

### Starting a worker

The runtime starts each worker in the run's worktree with the stage prompt and inputs on stdin:

| Flag | Value |
|---|---|
| `-p` | Non-interactive. Never `--bare`: it turns off all hooks, including those passed with `--settings`, and may become the default for `-p` |
| `--settings` | Generated by `sync`: the factory's hooks plus the worker's own `claude-code` hook folder, with all `permissions.deny` rules combined and the runtime's own added |
| `--setting-sources project,local` | Your own user settings can't widen a worker's permissions. The project's deny rules, hooks and skills still load |
| `--tools`, `--disallowedTools` | The built-in tools the worker's allow rules name; the deny rules that name a tool without a path. Such a tool is removed, so using it leaves no denial in the result |
| `--permission-mode dontAsk --permission-prompts none` | Nobody is asked. What isn't allowed up front is denied, the worker carries on, and the denials are in the result |
| `--model` | From the worker's harness |
| `--append-system-prompt-file` | The worker's prompt, with its required skills whole and the others listed |
| `--strict-mcp-config`, `--mcp-config` | Only the worker's `mcpServers` |
| `--json-schema` | The runtime's worker result schema (see 3), inline; the answer comes back as `structured_output` |
| `--output-format json` | One result: `is_error`, `subtype`, `structured_output`, `permission_denials`, `num_turns`, `total_cost_usd` |
| `--max-turns`, `--max-budget-usd` | Limits per stage start: 100 turns and 5 USD unless `drive` is given others. Claude Code has no time limit, so the runtime keeps one |
| `--session-id <uuid>` | Chosen and recorded by the runtime, new for every launch: Claude Code refuses an id that exists. `claude --resume <id>` opens any worker's session afterwards |
| `--resume <session-id>` | Instead of `--session-id`, after a question gate: the same session goes on, with your answers on stdin. Every other flag is passed again |

The process gets `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1`, which turns Claude Code's auto memory off: add-ons are the only text that carries from one run to the next (profile §9). It gets `CLAUDE_CODE_DISABLE_BACKGROUND_TASKS=1`, so a worker can't put a command in the background: a headless session that ends its turn to wait has to hand in its result at once, and QA once rejected a good ticket that way, with its check still running. `BASH_DEFAULT_TIMEOUT_MS=600000` makes a slow check something it waits for.

It starts in the run's confinement (section 8). Under `bwrap` it gets the base environment there, the variables Claude Code may sign in with where they are set (`ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_BASE_URL`, `CLAUDE_CODE_OAUTH_TOKEN`), the secrets the factory names for the worker, each `--env` name of the run, and the launcher's own; nothing else of the driver's. Claude Code signs in from `~/.claude.json`, which stays read-only, and writes its sessions to `~/.claude/projects`, the one folder of the home it may write; its own sandbox stays off.

The runtime reads, in this order: the exit code; whether stdout is one JSON object (a refused session id or a SIGTERM leaves it empty); `is_error` and `subtype`; `structured_output`, which can be `null` on `success` and is then a failure (stepping rule 3). `permission_denials` go into the events. A worker past its time limit gets SIGINT first, which still yields a result, and then its whole process tree is ended: Claude Code runs shell commands in process groups of their own. Under `bwrap` the SIGINT goes to the program inside, as bubblewrap passes no signal on and dies of it.

### What a worker may do

Fixed before the run, by `factory sync <factory> <product-repo>`:

| From the factory | To |
|---|---|
| `hooks` with `format: claude-code`, factory-wide and per worker | `.factory/workers/<name>/settings.json`: hooks, `permissions.allow` and `permissions.deny`. A deny from any source stays |
| `workers/<name>/worker.md` | `.factory/workers/<name>/prompt.md` and the model |
| `mcpServers` of the factory and the worker | `.factory/workers/<name>/mcp.json` |
| `skills/`, `workers/<name>/skills/`, `x-skill-sources` | `.claude/skills/<name>/` (sources fetched at their commit into a cache). The whole text of a worker's `x-required-skills` is in its `prompt.md`; the others it has are listed there by name, and opened when it thinks of one: in 100 builder sessions none of its six was |
| Control room | `.claude/commands/` (`/factory`, `/gate`) and, in `.claude/settings.json`, three hooks (`UserPromptSubmit` → `factory hook user-prompt`, `PreToolUse` → `factory hook pre-tool`, `PostToolUse` on `AskUserQuestion` → `factory hook post-tool`) and a `permissions.deny` rule for every path the factory denies to all workers, so the control room can't change it either |

`sync` records what it wrote in two files. `.claude/factory.json` is committed with the files it describes: the factory's name and version, skill commits, the hash of every file `sync` wrote under `.claude/`, and its deny rules. `.factory/sync.lock` stays on the machine: where the factory is, the Claude Code version, and the hashes of the worker files under `.factory/`. So a fresh clone of a synced repo knows which files are `sync`'s and can be synced; without the committed record `sync` refused there, because the files existed and nothing said who wrote them. `drive` refuses a repo that was never synced on this machine or whose records are for another factory version, and no worker starts whose files don't match them. A run checks and reads the copy of these files it took at `run start` (see 3).

- **Allow-list.** With `dontAsk`, a call that changes something and that no allow rule covers is denied. Read-only shell commands (`cat`, `ls`, `git status`) run without an allow rule, so only a worker whose tools leave out `Bash` has no shell. All allow rules are in the `--settings` file: Claude Code ignores a project file's allow rules in a folder nobody has trusted.
- **Settings are validated by `sync` and by `factory validate`.** A hook folder's `settings.json` may hold `hooks` and `permissions` only, in the shapes Claude Code expects. Claude Code silently ignores a settings file it finds invalid, and every deny rule with it.
- **Added for every worker:** deny every `factory run`, `factory hook` and `factory orf` command and `orf` itself, deny git commands that always change something (`commit`, `push`, `checkout`, `reset`, …), deny reading and writing `.factory/**` and writing `.claude/**`. Workers may read git, not change it. `git branch`, `tag`, `remote` and `config` are not on the list: a deny rule would also take their read-only forms (`git branch --show-current`), and without an allow rule `dontAsk` denies the forms that change something.
- **Checked again at the quiet point:** the branch head must be where the runtime left it, and every changed path must be covered by a write rule of a stage that just ended. Path rules are read as Claude Code reads them: one without a `/` matches at any depth, one with a `/` from the worktree's root. If not, those stages have failed and the worktree goes back to the last commit. Deny rules are best effort inside a shell; this check isn't. On top of the write rules, a run may only propose lessons under the add-on folder: every changed path there must be a new file, not in the run's start commit, that is a lesson in a valid place with `status: proposed`, `run` this run's id and `ticket` the run's ticket (absent without one), and the folder with it must keep every rule (a number already used, the same text as another, a cap). Anything else fails those stages the same way, and the failure names each file and rule and says how a lesson file must look.
- **ORF.** `factory review append <event>` is a worker's only way to the review log; the launcher puts the folder of the running `factory` first on the worker's `PATH`, so it is the same program that drives the run. The event is a file, `-` for standard input, or the JSON itself. A review worker may write no file and Claude Code denies a here-document, so it passes the JSON itself, in single quotes. It walks up its parent processes to one the runtime started (the worker's `pid` file, written right after the start; the command looks again for up to 300 ms, since a quick worker can be there first), takes the run, the worker name and its `x-version` from there, sets `actor` (type `agent`), and hands the event to the ORF module. There is no token, so there is nothing to read or pass on; outside a worker's process tree the command refuses. A worker can't close a thread as someone else, and the ORF module needs to know nothing about runs. Under confinement the command walks nothing: it writes the event whole (by rename) as a request into the start's outbox, which `FACTORY_OUTBOX` names, and waits for the driver's reply. The driver serves the outbox while it waits for the worker, and once more before the stage's checks, with the code path above and the actor of that start (worker name and `x-version`); nothing in the request sets the actor. The reply is the event id, or the refusal with exit 1.
- **Deleting.** `factory work rm <path>…` deletes files in the run's worktree that the calling worker's write rules cover; every worker with a shell is allowed it. Under confinement it takes the run, stage and round from the environment the start was given, and the stage must be running in that round. No worker is allowed `rm`: a probe test or scratch file nobody could delete was committed and then blocked the run.
- **Answers.** `run answer`, `run close`, `drive` and `resume` refuse to run inside a worker's process tree, inside a run's confinement (`FACTORY_CONFINED` is set there) or from a Claude Code tool call (`CLAUDECODE` is set there), whatever the deny rules say.
- **Synced files are committed.** `.claude/skills/`, `.claude/commands/` and the hooks and deny rules in `.claude/settings.json` are written in the product repo and you commit them, so every run's worktree has them. `sync` only touches its own entries: `.claude/factory.json` records which files and deny rules it wrote, so a rule the factory drops goes and a rule you wrote stays. `run start` refuses when they don't match the committed record. A repo synced before the record existed is synced once more in the checkout that still has its old lock, and the record committed; a clone made before that can't be synced.
- **`Stop` hooks.** One that exits 2 keeps a worker going until `--max-turns`. A hook should let the worker stop when its input says `stop_hook_active`.

### The control room

1. `/factory <idea or file>` runs `run start` and shows the command for the terminal: `factory run drive`. The command file names no factory path, so it is the same on every machine. Both command files are closed to the model (`disable-model-invocation`), so workers don't see them as skills. `/factory` alone shows `run status` and `run questions`: state, failed checks, open review threads, what waits for you.
2. The terminal running `drive` shows the run live.
3. `factory hook user-prompt` runs on every message you type, before the model sees it. It adds every event from `events.jsonl` since your last message to the context ("gate open: approve", "ticket has 3 questions", "verify-build failed, round 2/3"). The model never polls.
4. A gate or a question: you answer with `factory run answer` in any terminal, or with `/gate <id> <answer> [notes]` in the session. `/gate suggested` takes every suggestion of the run. There the same hook answers it, shows you the outcome and blocks the message (exit 2), so no model turn runs, except after the last open answer: that message goes through, so the session starts the watch again. Either way the waiting driver continues.
5. `factory hook pre-tool` denies a shell command that runs `factory run answer`, `drive` or `resume` or `factory hook`, and any file-tool write under `.factory/`. The agent in the control room can start a run and read its status, nothing else. It matches command text, so it is best effort: a write to `.factory/` from a shell gets past it.

6. **A question reaches you in the session's own question box, and code records what you chose.** `/factory` starts `factory watch --until-waiting` as a background command. It costs no tokens while it waits, and Claude Code wakes the session when it exits. Its end is a message to the session, so `user-prompt` runs too: both tell Claude to show the evidence of a gate and to call `AskUserQuestion` with up to four questions, each with an item's id as its text and nothing else that counts. Then:
   - `factory hook pre-tool` writes the call itself (`updatedInput`): the question as the runtime recorded it, with its id. A worker's question gets "Use the suggestion" (when it has one, with its text), "Explain first" and "Not now". A gate or an escalation gets its own answers and, where four options allow it, "Not now"; never a suggestion. A call that already carries `answers`, mixes ids with other questions, or names an item that isn't open is denied. A call without an id is Claude's own and passes untouched. In the first live test Claude asked the run's questions that way, in its own words, where a click records nothing. So `user-prompt` says how to ask at every message while something waits, and `post-tool` tells Claude after a box of its own that no run got an answer.
   - `factory hook pre-tool` also allows `factory watch`, `run status` and `run questions` without a permission prompt, as plain words only and never for a worker. Not an allow rule in the project's settings: every worker loads those.
   - An item with more than four answers can't go in the box; it is denied there and points to `/gate`. An unattended or cloud session ends a background command after 30 minutes unless given more, two hours at most, so `/factory` asks for two hours and says to start a stopped watch again.
   - `factory hook post-tool` (`PostToolUse` on `AskUserQuestion`) records each answer as `/gate` would, from the tool's response, when the question is still word for word the one the runtime recorded. Typed text answers a question as it is; for a gate its first word is the answer and the rest the notes. "Not now", "Explain first", a cancelled box and one that closed by a timeout record nothing. The hook tells Claude what was recorded, what was refused, and the `watch` command to start next, with `--skip` for what was put off (kept per session in `.factory/control/<session>.json`).

   Claude never holds the pen: it can neither rephrase a question, nor answer it, nor run `run answer`. `drive` stays in a terminal of its own: a run must not end because a session does.

   Checked on Claude Code 2.1.354, interactive, on 2026-12-22: both hooks fire for `AskUserQuestion`; `updatedInput` replaces the questions shown; `tool_response.answers` maps each question's text to the chosen label or the typed text; a model that fills in `answers` itself does reach the hook, and exit 2 stops it; cancelling fires no `PostToolUse`; the box fires `Notification` (`permission_prompt`); a background command that exits wakes an idle session. Run through live the same day, from `/factory <idea>` to an approved ticket: questions accepted, typed, explained and put off, a gate sent back with a note, the session woken by itself each time. Not checked: Claude Desktop.

Workers load the same project hooks. In a worker, `user-prompt` is silent; `pre-tool` denies the same commands and lets a worker edit only its own run's worktree.

Claude Code gives a hook nothing a model couldn't set itself (`CLAUDECODE` is set for hooks and tool calls alike), so nothing here is proof that a person answered. The rules above keep a model from answering by accident. For the rest there is the record: every answer is kept with where it came from, a terminal or a control-room session, and the pull request lists them, so an answer you didn't give shows before you merge.

**Done when:** one real ticket in a sample Kotlin repo goes from `/factory` to a pull request with an ORF review and one rework round, with every stage run as a headless worker.

## 5. Validate, doctor and init

`factory validate` gains the rules M2 left out (see 2), each with a failing fixture: `blueprint.worker` names the one worker with the foreman's role; an `x-parallel` stage has several edges; `end` can be reached from `start`, and every stage from `start` or from a stage an automation or a benchmark suite enters; an edge to less checking has `x-when`, counted as the profile says; every runner, worker and stage that `factory.yaml`, an automation or a suite names exists, every task a suite lists exists, and benchmark tasks and skills pass their schemas.

`factory doctor [<repo>] [--factory <dir>] [--offline] [--no-run] [--isolation bwrap|none] [--writable <folder>…] [--private <folder>…] [--env <name>…]` checks what a product repo needs before its first run and prints pass or fail per item, with what to do about a fail; exit 1 on any fail. The factory is the one the repo was synced with unless given. Nothing in it knows Kotlin: what to look for comes from the factory.

- synced, and the synced files match the lock; Claude Code is a version the tools accept; `factory` is on `PATH`;
- every secret the factory names, or a worker a run starts names, is set where the doctor runs (names only are printed; a worker only an automation names is not counted);
- every `run` check of the factory names a program that exists, and passes (`--no-run` skips running them). It runs through the runtime's check runner in the confinement `run start` with the same `--isolation`, `--writable`, `--private` and `--env` would give (the same default; where bubblewrap is missing and no kind is given, `none`), so a build that cannot run confined fails here and not in a run. `require` checks count too; an analyser's program only has to exist, since it needs a run's hunks;
- gate (profile §12, section 11): without `x-stacks` it passes with "the factory declares none"; it fails as unverified when no stack's `when` matches a tracked file. For each stack that applies it names the kinds "not required by the factory" and gives each requirement a line, run through the check runner and confinement of the item above, with `FACTORY_DIR` set to the factory's tree, in a worktree of `HEAD` under `.factory/doctor/` that goes back to `HEAD` between commands (ignored files kept) and is removed after. `--no-run` skips the commands;
- every folder or file a worker's write rule names exists (for flock-factory: `src`, `src/test`, `src/acceptanceTest`, `build.gradle.kts`, `settings.gradle.kts`, `gradle/libs.versions.toml`);
- every path the factory denies to all workers is also denied in the repo's `.claude/settings.json` (`sync` writes those rules) and has an owner in `CODEOWNERS`;
- the default branch is protected, by classic branch protection or by rulesets: required checks, approvals dismissed on new commits (`gh api`; `--offline` skips it and says so). Where GitHub does not offer protection for the repository (a private repository on a plan without it), the item fails with that reason and the two ways out: make the repository public or change the plan;
- `docs/adr/`, `GLOSSARY.md`, a product brief (`docs/product-brief.md`) and `AGENTS.md` are present, and none still has a line of `init`'s template to fill in;
- add-ons: with `x-addons`, the folder exists (the factory's write rule for proposing a lesson names it) and has no rule break, read from the working tree by the reader `run start` uses, review places without an owner included; without `x-addons` it passes with "none";
- documents: with `x-documents`, every one that is always given and has no wildcard is in `HEAD`, where a run would start; without the key there is no line;
- a lock file next to every dependency manifest it knows (Gradle, npm, Cargo, Go, Python);
- no secrets in the history (`gitleaks git`; a fail lists each finding as file, line and rule, never the secret; not installed is a fail that says how to get it);
- isolation: always passes, and says what keeps a worker from the rest of the machine: the kind a run started here with the same options would get, its writable and private folders and variables, and that the checks above ran in it (section 8).

`factory init [<repo>]` writes the files doctor misses from templates: `docs/adr/README.md`, `GLOSSARY.md`, `docs/product-brief.md`, `AGENTS.md`, `CODEOWNERS`, and for a synced factory with `x-addons`, `<path>/README.md` (what the folder is, the three levels, the three kinds, that only accepted files are loaded and that a person accepts a lesson by changing its status) with a `CODEOWNERS` line for `<path>/**`, in the form and for the owner of the protected paths. It never overwrites and says what it wrote and what it left. The Flock Kotlin stack (detekt rules, Byterails, Wirespec, KMapper) is **not** part of init: that's `flock-kotlin-conventions`.

**Done when:** every validate rule has a failing fixture and the flock-factory tree still loads clean; doctor fails on an empty repo with every item named, and passes on a sample repo after `init`, `sync` and the changes its hints ask for.

## 6. Viewer and GitHub export (in the ORF module)

Both read a folded log and a unified diff. Neither knows runs or factories.

### The page

`orf serve <log> [--diff <file>] [--tag <id>] [--port <n>] [--out <file>]` shows one page: the change, ordered for reading. It listens on `127.0.0.1` only, on a free port unless one is given, prints the address, and renders the page again on every request, so a reload during a run shows what was added. `--out` writes the same page to a file and exits. Without `--diff` there are no hunks: the page lists the threads with where they point. The page is one HTML file without script or network, and read-only: a person closes a thread with `factory run close`.

- **Top.** What the diff is (repo, base, head, ticket, run); each review with its verdict, a stale one marked; the diff's own tags; how many hunks each group has; the open blocking threads, as links; every warning of the fold and of the anchor check.
- **Hunks, in groups.** The unit is the hunk. A thread root belongs to the hunk that holds its `line` on its `side`. A grade is a current annotation with a value for `risk`: a root with an empty body and no kind, whose tag is of the diff's head. An annotation is not a thread, and one of an earlier head is left out. A hunk's grade is the highest in it. The groups are the bands of the tag's definition, highest first, each under the band's `meaning`; without a definition there is one group. Hunks nobody graded are a group of their own, placed second: unknown is not low. A value that falls in no band comes last, under its own heading. In a group: highest value first, then the diff's order. `--tag` orders by another tag.
- **A hunk** shows its file and header; each grade with its value, who gave it, the `reason` and `factors`, the reason holding the question for the reader; its lines with old and new numbers; and under the line they point at, the other threads: kind, blocking, author, tags, replies, suggestion. A closed thread is folded shut, with its status and reason.
- **Not on a hunk.** Threads on the whole diff and on a file come before the hunks. Orphaned threads and those whose anchor is not in the diff come last, with where they pointed.

Every word on the page comes from the log: tag ids, band meanings, kinds. The tool has no thresholds. A factory defines its tags in `x-tags` (flock-factory: `risk` with the bands skim, read, read carefully) and the runtime writes them to each run's log before the first worker starts.

`factory view [<run>] [--port <n>] [--out <file>]` finds the run's log (`refs/orf/<run-id>`), makes the diff (`git diff <base>..<head>`, the head being where the run's branch is) and calls the same code.

### GitHub

`orf github <log> --pr <n> [--dry-run] [--footer <text>]` posts the view on a pull request through `gh`, by ORF's GitHub mapping, one way. What goes beyond the mapping's table is in the ORF spec too; in short:

- A review whose `head` is the diff's head becomes a GitHub review on that commit. A stale review is not posted; the output names it.
- Open threads that belong to no review (a coding agent's notes) and the current annotations (the grades) go into one more review, a `COMMENT` of the tool's own, whose body lists the hunks by group as the page does.
- A comment is posted on its line only when the pull request's diff (`gh pr diff`) has that line. Otherwise it is a line of the review body, with its path and line. Closed threads are not posted; the body says how many there were.
- GitHub refuses a verdict from the pull request's author. When `gh`'s user opened the pull request, every review is posted as `COMMENT` with the verdict as the body's first line.
- Posting twice changes nothing: each body ends with ORF's hidden block, which holds the review's id and head, and the tool first reads what the pull request already has. Replies follow their review.
- The pull request's head must be the diff's head; otherwise nothing is posted and the command says both.
- A request that fails stops the rest; the command says what was posted, and running it again posts only what is missing.
- `--dry-run` prints the requests and sends nothing.
- `--footer <text>` ends every review, comment and reply it posts with a blank line and the text, above ORF's hidden block, which stays at the end of the body as the mapping says. The runtime does not pass it.

**Done when:** the `graded` example renders with its hunks in the order read carefully, not graded, read, skim, and every spec example renders; `factory view` shows a finished run of the rehearsal; `orf github --dry-run` gives, for each example, the requests the mapping asks for, and against a stand-in for `gh` a second post sends nothing. Posting on a real pull request is confirmed with the first real ticket.

## 7. Eval

`factory eval <factory> --base <ref> --head <ref> [--suite <slug>] [--runs <n>] [--task <slug>…] --repo <owner>/<name>=<path>… [--out <dir>] [--fresh] [--isolation bwrap|none] [--writable <folder>…] [--private <folder>…] [--env <name>…]`

It answers one question with numbers: is the factory at `head` worse than at `base` on its own benchmark suite (profile §8 `accept`, §11)? The suite and the number of runs default to `x-learning.accept`. A ref is a commit of the factory repository, or `WORKTREE` for its files as they are.

**A trial** is one run on one task with one version of the factory (profile §11):

1. The factory's tree at the ref is written out with `git archive`, loaded and validated. A version that doesn't load fails the eval before any trial.
2. The product repository of the task's starting ref is cloned from the local path `--repo` gives for it (`git clone --local`, which keeps a SHA-256 repository one), and the clone is put at the task's commit. Nothing is fetched from a network, and the clone has no remote, so a trial can't push. It commits as the source repository does. A task whose repository has no `--repo`, whose commit that repository lacks, or that names more than one repository fails the eval before any trial.
3. `factory sync` of that factory into the clone, committed there. Then a run is created that enters at the suite's `stage` with the task's `prompt` as input and the eval's `--isolation`, `--writable`, `--private` and `--env` (with the default of `run start`), and driven with a publisher that does nothing.
4. The run is driven until it is done, has failed, or waits for a person. Waiting ends the trial as `escalated`; nothing answers.
5. For a run that is done: the run's branch is checked out in the clone (the driver removes the worktree when a run ends), the task's `x-hidden-tests` are copied in, then its `x-check` runs there with the runtime's own check runner, confined as the trial's run was. The trial passed when every check passed. Only `run` checks: a task with an ORF check fails the eval before any trial.
6. The trial's result is one JSON file: passed, how the run ended, restarts (starts of a stage after its first), escalations, cost, turns, minutes, the checks with their output on failure, the add-ons each start was given, the confinement the run had (kind, writable and private folders, variable names), and where the run's files are.
7. **A trial's clone keeps no build output.** When the trial has its result, untracked and ignored files in the clone other than `.factory/` are removed (`git clean -fdx -e .factory`), and the ignored ones in a worktree a run left behind: the run's records and the history stay, a Gradle build directory does not. Each trial is a full build, and disk runs out first.

**The ground is checked first.** Before any trial of a task runs, the task's `x-check` runs once in a clone at its starting commit, without the hidden tests, through the same check runner and in the same confinement (`--isolation`, `--writable`, `--private`, `--env`) as its trials. No worker has run, so a check that fails there is the environment's fault or the task's, never the factory's: the eval stops with exit 2 before it spends, and names the task and the check with the end of its output and the confinement in use. A passing ground is kept under `--out` (`ground/`) and not checked again while the task's file, the starting commit, the checks and the confinement are the same; `--fresh` checks it again, and a task whose trials are all kept is not checked. The clone's build output is removed as a trial's is. So a task's checks must be the product's own (`./gradlew check`), which run the hidden tests once they are copied in; a check that is itself a hidden file cannot pass its ground.

**A trial that could not run is not a failed trial.** When the clone, the sync or the run's start fails, or the run is interrupted (Ctrl-C), the eval stops with exit 2 and names the trial; it writes no result for it, so the next call tries again. A run that ends `failed` is a result: it did not pass.

**Both versions run the same tasks:** the suite, its tasks and their hidden tests are read from `head`. `x-learning.accept.suite` names a suite by its slug, the folder's name. Without `accept`, `--suite` is needed, `runs` is 3 and the rule `no-regression`.

**Results are kept and reused.** A trial is identified by the SHA-256 of what a run reads of the factory (its tree without `benchmarks/` and without the markdown files at its root), the task's file and hidden tests, the stage it enters at, the starting commit and its number (1 to `runs`). Two versions with the same tree share their trials. The confinement is what a result is for, not part of its identity: a kept result is reused only when it was had in the same confinement as now (kind, writable and private folders and variable names, in any order); otherwise the trial runs again and its result replaces the kept one, and a result from before the confinement was recorded is never reused. Under `--out` (default `.factory/eval/` where it is called) a finished trial of the same identity is not run again, so the base of yesterday's eval is today's for free, and an eval that was cut off goes on where it stopped. `--fresh` runs everything again. Trials run one at a time: each is already several workers and a Gradle build.

**The report** is written as `report.json` and `report.md`, and the markdown goes to stdout: per task and per version the pass rate and the means of restarts, escalations, cost, turns, minutes and findings; per version, over all its trials, the findings and what could have caught them (section 11, 3), which the verdict does not look at; the trials that did not pass with their reason (how the run ended, or the first failing check with the end of its output); how many trials were run now, how many were reused from an earlier eval (and which) and how many are shared by base and head, counted as runs, not rows; and the verdict by the rule of `x-learning.accept`, as the profile defines worse (any drop of a task's pass rate). Exit 0 when the rule holds, 1 when it doesn't, 2 when the eval could not run.

**What the runtime gets for it**, each usable without the eval:

- a run may enter at a named stage instead of `blueprint.start` (OFS lets a benchmark do that); the stage must exist;
- a run may start at a named commit instead of `HEAD`;
- a publisher that does nothing, chosen in code, never by a flag of `factory run`;
- one function that gives a run's numbers from its events and state (restarts, escalations, cost, turns, minutes, add-ons), which `result.md` and the eval both use. A restart is every start of a stage after its first: a new round, a start after an interruption and a session resumed with answers alike.

**What the profile crate gets:** suites and tasks as data (the starting refs of both lists, the hidden tests, the task's checks, `x-learning.accept`), `suite.yaml` checked against the OFS suite schema, and a task file that its suite doesn't list reported.

**Not in this milestone:** running on every pull request to the factory repo and posting the report as a comment (it needs a CI runner with Claude Code, which is wiring, not this tool); suites that target one `worker` or `scopeMode: task` and `configurations` (the eval says so, exit 2); OFS scorers.

The eval is what accepts a promotion: a lesson that moves up from a product to the factory is a pull request there, and it merges on this report's verdict or a person's.

## 8. What the tools do not do

An audit against OFS v0.2.0 and the profile (2026-12-21) found the run semantics implemented and tested, and the gaps below. The rule for each: what a run depends on is done or refused loudly; nothing is accepted silently.

**Isolation is not the tools' and not the factory's** (profile §12). An OFS runner names the environment a worker needs; `factory validate` checks the file and its schema, and nothing starts a container or a virtual machine. A run executes on the machine where `factory run drive` is called: that machine is the boundary to everything outside the run. `factory doctor` says so.

**A worker is confined by the runtime** (decided 2026-12-21 from experiments with Claude Code 2.1.353, built the same day). Without it a worker's process and the checks run as the user who drives, with that user's environment and home: a build a worker may run can read the user's credentials and write the run's own files, answers included. Deny rules and the write check stop a worker that follows its tools; they do not stop code it runs.

Every worker process, every analyser and every `run` check starts through one function (`spawn_confined` in the runtime), and that function puts it in the confinement the run was started with: `factory run start --isolation <kind> --writable <folder>… --private <folder>… --env <name>…`, kept in the run's state, used by `drive`, `resume` and the eval, and named in `result.md`. A run from before reads as `none`. Two kinds:

- `bwrap`, on Linux, the default where bubblewrap is installed. The whole process tree runs in it. The machine is read-only. Writable are the run's worktree without its `.claude/` and `.git` (each where it exists), a temporary folder of its own as `/tmp`, for a worker Claude Code's session folder (a resumed session needs it) and its start's outbox, and each folder given with `--writable` (a build cache such as `~/.gradle`). The product repository, also under `/tmp`, stays visible and read-only. The user's credential folders and files are empty there where they exist: a folder is a fresh `tmpfs`, a file an empty regular file the runtime creates for the run (in its state folder; without a run, one per user in the system's temp folder, used only while it is that user's, read-only and empty), bound read-only, so a build that reads it finds nothing rather than an error. Not `/dev/null`: bubblewrap's binds are `nodev`, and opening a device node there is refused (seen in the first real eval: yarn failed every `./gradlew check` on `~/.npmrc`). They are `~/.ssh`, `~/.aws`, `~/.config/gh`, `~/.config/gcloud`, `~/.azure`, `~/.gnupg`, `~/.docker`, `~/.kube`, `~/.netrc`, `~/.git-credentials` and `~/.npmrc`; a check also loses `~/.claude` and `~/.claude.json`. The environment is a list, not the driver's: the base (`PATH`, `HOME`, `USER`, `LOGNAME`, `SHELL`, `LANG`, `LC_*`, `TERM`, `TZ`, the proxy variables in both cases, `SSL_CERT_FILE`, `SSL_CERT_DIR`, `NODE_EXTRA_CA_CERTS`, `REQUESTS_CA_BUNDLE`, `CURL_CA_BUNDLE`, `JAVA_HOME`, `JAVA_TOOL_OPTIONS`, `GRADLE_USER_HOME`, `GRADLE_OPTS`, and `TMPDIR` set to `/tmp`), for a worker Claude Code's sign-in variables and the secrets the factory names for it (section 4), each name given with `--env`, and the variables the launcher sets. `GH_TOKEN` and `GITHUB_TOKEN` are not on it. The values reach the process through bubblewrap's own environment, not its command line, so no value is listed in `ps`. The product's `.git` is read-only, so a worker cannot commit whatever its rules allow, nor plant a hook the driver's git would run. The process tree gets its own process ids and ends with its start, so a build daemon does not outlive a stage. It has no capabilities and `/proc/sys` is read-only, also when root drives: seen on 2026-12-21, root's capabilities let a confined process remount the machine writable, and root without them could still change the kernel's settings. A Gradle check needs `--writable ~/.gradle` (or the folder `GRADLE_USER_HOME` names) and `--private` for where its daemons register.
  Each folder given with `--private` is an empty `tmpfs` in every confined process, mounted after the writable ones, inside one of them or not: what a process writes there is seen by nothing outside and is gone when it ends. It is for the part of a writable folder where running services register. Seen on 2026-12-21 with `--writable ~/.gradle` alone: a confined build found the address and token of an idle daemon started outside, the build ran in that daemon and wrote a file the confinement refuses; the other way round, a build outside connected to a confined daemon and failed on its read-only disk. For Gradle that is `~/.gradle/daemon`, and for the Kotlin compiler's daemon `~/.local/share/kotlin/daemon`. The tools know neither: the person names them. As with `--writable`, the folder must exist; one that holds a writable folder or the repository is refused, since it would hide it.
- `none`: as today, and `--writable` and `--private` do nothing. It must be asked for. Where bubblewrap is missing, `run start` without `--isolation none` refuses and says how to install it; the doctor's isolation item names the kind a run would get.

**The review log is the driver's to write.** With a read-only `.git`, `factory review append` inside a worker cannot write the log's ref. Under confinement it puts the event in a folder only that start can write and waits for the answer; the driver checks and appends it as that stage's worker and writes the refusal or the acceptance back. Who wrote an event then follows from which start's folder it came through, not from a walk up the process tree, and a build that a worker runs can write events as that worker and as nobody else. Reading the log needs no driver.

**What confinement does not do.** The network is the machine's: `networkPolicy` stays read and not enforced. So a service outside that listens without a secret can still be reached and can do work for a confined process; `--private` only takes away the addresses and tokens found in a folder. The rest of a `--writable` folder stays shared both ways. The harness's own sign-in stays within a worker's reach, because Claude Code runs inside the confinement and needs it: its credential file and the sign-in variables. A check gets neither. The rest of the machine stays readable apart from the hidden folders. It is not a virtual machine: a kernel bug is not in its way. A container or a virtual machine per run is a third kind behind the same function, to build when a machine without bubblewrap (macOS) must drive; the factory and the specs know nothing of any kind.

Rejected, each for what the experiments showed:

- *Claude Code's own sandbox.* It confines the shell commands of a worker and nothing else: the checks the driver runs itself execute the same code outside it. Without bubblewrap it ran every command unconfined and exited 0, and in a cloud container its own "fail if unavailable" setting was overridden. It leaves the product's `.git` writable. `CLAUDE_CODE_SUBPROCESS_ENV_SCRUB=1`, meant to hide credentials, switched the write limits off. Inside bubblewrap it starts and then fails every command with exit 0, so the runtime leaves it off, and `run start` under `bwrap` (and an eval's trial) refuses a product whose `.claude/settings.json` or `.claude/settings.local.json` sets `sandbox.enabled: true`.
- *A second Unix user.* Needs root and set-up on every machine, and hides no file the first user can read.
- *Making the log's storage writable for the worker* (the product's `.git`, or a repository of its own for the log). Git runs hooks and configured commands from a repository; the driver would run what a worker's build planted there.

**Refused by `factory validate`, because the tools can't do them:** a nested scope, an imported scope, `blueprint.extends`; a `harness.type` other than `claude-code`; `reasoningLevel`; a hook source whose `repository` is not attached to the factory (OFS has no way to say which attached repository holds the factory, so the hook directory must also exist in the factory tree). `factory sync` refuses two skills of one name, a worker's and a factory-wide one included: OFS gives the worker's copy precedence, and one shared `.claude/skills/` cannot.

**Validated, and not run:** automations, webhooks, scorers and runners are checked against their OFS schemas (duplicate keys included) and against the names they refer to. The tools start nothing from them, and `validate` says once which of these a factory has.

**Read, and not enforced:** `secrets` (the doctor checks that each named one is set where the run is driven; nothing is injected, and under `bwrap` a worker gets only the ones named for it), `harness.auth` (a worker's Claude Code uses the credentials of the environment it is driven in, whatever the source says), `networkPolicy`, `requiredRepos` beyond its names.

**`strict` on a hook source** (decided and built 2026-12-21): `factory sync` writes `"onFailure": "block"` on every hook command of a source with `strict: true`. Seen on Claude Code 2.1.353: a hook that exits 1, whose command is missing or that runs past its timeout then denies the action; without the key each of the three let it through. A hook that exits 0 and prints something Claude Code cannot read is not a failure to it, so a strict hook must decide by its exit code. A source that cannot load already fails `sync`. `onAsk: deny` is what `dontAsk` does; `onAsk: fail_run` is refused by `factory validate`.

## 9. Diff analysis before review (items 1 and 2 built)

Recorded 2026-12-21; items 1 and 2 below built 2026-12-21, the rest is design only. Order: isolation and hook `strict` (section 8), the eval (section 7), the gate (section 11, which builds this section's hunks, analysers and classification first), then the rest of this: the stage's worker, carrying, delegation and the specialised reviewers. It changes flock-factory's blueprint, so it goes in only when the eval shows that the new version passes `sr-2-paths` more often than the old one (that task holds a bug the full review approved) and that no task got worse. Its other keys are a proposal in the profile repository (`proposals/hunk-delegation.md`), not profile text, until they are built. ORF does not change.

**What it is.** One stage after the build and the QA run, `analysis`, leaves tags on every hunk of the run's diff in the review log. Code then gives each review stage the hunks that are its, with the tags that made them its. It replaces the `risk` stage. What that stage gave: a list of grades in every reviewer's input, one prompt line asking to start with the highest, and one decision in code, light or full review for the whole diff. In the two runs looked at, the reviewer read the diff folder by folder.

**Three kinds of tag, told apart by their id.**

| Kind | Written by | Tags |
|---|---|---|
| Facts | analysers: programs without a model | `change/area/*` (what the hunk touches, by path rules: test, docs, build, dependency, config, migration, source), `change/mechanical/*` (what code proved: format-only, moved, generated, repeated), `change/size`, `change/churn`, the core tag `untested` |
| Concerns | the stage's worker, from a closed list the factory defines | `change/concern/outside-input`, `change/concern/api`, `change/concern/stored-data`, `change/concern/concurrency`, `change/concern/security`; none is a valid answer |
| Risk | the stage's worker, which is given the facts | the core tag `risk`, with its reason, on every hunk and on the diff |

The runtime refuses a worker's event that carries a tag id an analyser declares, so nobody reading a tag id takes a model's guess for what code established. A value is 0 to 1 as ORF wants; a count (lines, commits) goes in an `x_` field of the tag and in its reason. Areas and mechanical proofs are the taxonomy researched for storm-review (`docs/research/categorisation.md` there); concerns are new, and are what a specialised reviewer is chosen by. The categorisation agent asked for earlier is this stage's worker, on the model the `risk` worker has now.

**Delegation is code.** A review stage names its hunks in the blueprint (`x-hunks`): those with a tag, those with a tag at or above a value, or the rest. For flock-factory: the hunks with `change/concern/outside-input` go to a reviewer that tries to break them with real tool output and variations of it (the parked draft; it needs QA's rights to write scratch files and run the product, which a reviewer lacks today); the hunks with `risk` at or above 0.3 go to the full review; the rest to the light review. A hunk can be two stages'. No model chooses a reviewer or a hunk.

**What the runtime needs.**

1. *Hunks as data* (built 2026-12-21). One function, `UnifiedDiff::hunks` in `orf`, gives the hunks of a diff, base to head with default context: path, line ranges per side, text. `everyHunk` and the analysers use it; carrying and delegation will. A hunk of one head **is the same** as a hunk of another when its path and its lines are equal; the numbers in its header do not count.
2. *Analysers* (built 2026-12-21: the protocol, profile §13, and `coverage`; the other generic ones are not). A command the factory declares (`x-analysers`): it gets the hunks as JSON on standard input and answers tags per hunk. The runtime checks that it used only the tag ids it declared and writes them, one annotation per hunk, as an actor without a model named after the analyser. The generic ones are commands of this binary (`factory analyse area|mechanical|size|churn|coverage`; coverage reads a JaCoCo or LCOV report); a stack can add its own. At every start of a stage with `x-analyse`, its analysers run on every hunk before the worker starts. They cost no model, so facts are always those of the current head.
3. *Carrying.* A tag counts for one head (ORF), so after a fix nothing of the earlier analysis counts. Before the worker starts, for each hunk that is the same as a hunk of an earlier head, the runtime writes that worker's concerns and `risk` again for the current head, as itself, with whose they were and from which head in `x_carried_from`. The worker is given only the hunks left, each with its facts. So a round asks the model about what changed and nothing else; in the SR-2b run the grader regraded 26 hunks in 31 turns after a fix to three files.
4. *A stage's hunks.* At each start of a stage with `x-hunks`: the hunks its selector holds for, from the tags that count now. Those that are the same as when this stage's worker last reviewed them are listed as seen; the others are its work, each with path, lines, tags and reasons, and the diff of those hunks only. Its own open threads come with it. A stage with nothing to work on and no open thread of its own is not started, and counts as finished.
5. *What a reviewer was not given is in the log.* When the review of a stage with `x-hunks` is recorded, the runtime adds the core tag `unexamined`, by that worker and with the reason (`given to review-full`), on every hunk of the diff that was not the stage's. Any ORF reader then shows that review as covering its hunks and not the diff.
6. *Coverage*, a check: `{ orf: every-hunk-reviewed }`. Every hunk of the current diff was examined in the text it has now: there is a review, of this head or an earlier one, whose author had no `unexamined` on that hunk, at a head where the hunk was the same. The failure names the hunks. It proves that no hunk was skipped, without a second review of what did not change.
7. *Order.* Review stages run one after another, each to the next, and the last one branches on open blocking findings as `review-full` does now. A reviewer that runs the product shares the worktree and the build folder with the others.
8. *The handover line* (built 2026-12-22, with section 11, 3), written by code when the run is published, under the worker's description: how many findings the run raised, how many were fixed, in which files, and how many are open (`Findings during the run: 5 raised, 5 fixed (UnifiedDiff.kt 3, Launcher.kt 2), 0 open`; a file by its path when another has the same name, and those closed without a fix when there are any). In the SR-2b run the worker's own count left out the bug QA had found and the builder had fixed.
9. *Numbers for the eval and the retro*, from the log, in a run's numbers and a trial's result: per worker the findings raised, blocking, fixed and closed without a fix; per file the rounds in which it changed after its first review. Earlier rounds stay in the log; the pull request shows the last one, as the export does today (closed threads as a count, a stale review not at all).
10. *`factory analyse <factory> --base <ref> [--head <ref>] --log <file>`*: the analysis of a diff outside a run, by the same functions: the analysers, and with `--worker` the stage's worker. storm-review shows a run's log as it is; its standalone mode calls this command and shows the result. No analyser is written a second time in Kotlin.

**Rejected.**

- *A worker assigns hunks to reviewers.* A model would decide what gets checked, and differently each time.
- *All tags in one reviewer's input.* That is today plus more text; the grades in the input did not change how the reviewer read.
- *Staleness per hunk in ORF*, a tag staying valid while its lines are unchanged. Every reader would need both versions of the files. ORF already has the writer who holds both versions move threads; carrying is the same for tags.
- *Analysing every hunk again each round.* The cost above, for the same answers.
- *A `reviewed` mark per hunk by each reviewer.* ORF says the opposite with a tag it has (`unexamined`), and a record of what code handed out proves more than a model's mark on its own work.
- *The analysers inside storm-review*, as the research recommended while the factory had no use for them. The factory now delegates by them, so they are the factory's, and storm-review calls them.
- *Review stages side by side.* See 7.
- *Analysers named in the profile.* The profile would have to define each one; a command and a protocol keep it small.
- *`risk` by a formula over the facts.* There are no numbers yet to weigh them with. The log will hold facts and grades side by side, and ORF leaves combining to the consumer.

## 10. Models from another provider (planned)

Design only, recorded 2026-12-21, after a question about running workers on DeepSeek. To build after the first real eval.

**What OFS has.** `harness: { type, model, reasoningLevel, auth }`, as the factory's default and per worker. `type` is the agent program (`claude-code`, `codex`, `pi`, …), `model` a string that program understands, `auth` where the key comes from: a named secret or the environment. There is no field for a provider or an endpoint, and none is needed: which model does which job is the factory's, and where a model is served is the machine's, like isolation. A benchmark suite's `configurations` are named variants of worker, model and harness to compare on the same tasks.

**A model is not a harness.** DeepSeek serves the Anthropic Messages API at an endpoint of its own, and Claude Code can be pointed at an endpoint. So a worker on such a model keeps `type: claude-code`, and everything the runtime relies on (permissions, hooks, the outbox, the result) stays as it is:

- In the factory: `harness: { type: claude-code, model: <id>, auth: { source: secret, secretName: <NAME> } }`. Pinned ids, no aliases such as `latest`: the eval compares versions, and an alias changes under it.
- Where a run is started: `--provider <model pattern>=<base URL>`, kept in the run like `--isolation`. For a worker whose model matches, the launcher sets the endpoint and passes the worker's named secret as the key, to that worker only. `run start` refuses a worker whose `auth` names a secret and whose model has no provider there, and a provider for a model no worker has.
- In the eval: `configurations` are run, each as its own version of the factory with the configuration's harness in place of the worker's. The report then compares configurations as it compares base and head.

**Before any of it is built**, one real worker on that endpoint must show what the documentation leaves open: that `--json-schema` gives a `structured_output`, that tool calls, deny rules and hooks behave, and what a stage costs. Anthropic states that it does not support Claude Code on other models, so each accepted Claude Code version is tried again. If the structured result does not come through, the worker's result is read another way for such a model, or the model is refused; that is decided on what the trial shows.

**Another agent program** (`codex`, `pi`) is a second launcher behind the same start function, and every worker's permissions and hooks in that program's format (OFS hook sources already carry a `format`). Only when a model that matters cannot be reached through Claude Code.

## 11. The gate before the reviewers (built)

Recorded 2026-12-21; parts 1 and 2 built 2026-12-21, part 3 built 2026-12-22. A finding that a checker could have raised is no reason to change a reviewer: it is a reason to add the check. So before review stages are tuned (the delegation and the specialised reviewers of section 9), three things show how much of the work is a checker's and move it there. The first two are code. The third is a worker the factory has and that never ran. `x-stacks` (§12), `x-analysers` and `x-analyse` with `require` (§13) and `x-classify` (§14) are profile text. ORF does not change: a tag may go on any comment, and `untested` is a core tag.

**Measured by hand first**, on storm-review and its five delivery runs:

- Its gate is strong on architecture (Konsist, byterails and the flock detekt rules fail the build) and weak on the rest: detekt runs on one module of eight, without type resolution; no compiler warning fails the build; there is no coverage report and so no threshold.
- Of 10 findings raised and fixed in the runs, 1 was a checker's (a forbidden-call lint rule), 9 needed a test with the right input. Of 21 bugs found after the factory approved, none was a checker's: 12 needed a test with the right input, 7 of those real tool output, and 9 a reviewer. Those looked at line by line all sat on lines the tests ran.

So on this product the checkable share is 0.1, and closing the gate will not make the reviewers better. It is built all the same, small and first, because the number must come from every eval and not from one count by hand, and because a second product may show the opposite.

**Four kinds of check**, fixed by the profile and used by all three parts (a gate can also require `dependencies`: no known vulnerability in one): `lint`, `static-analysis`, `architecture-test`, `coverage`. With `test` (a test with the right input) and `review` (no check could) they are the six things that can catch a defect.

### 1. Doctor item `gate` (built 2026-12-21)

The factory declares its stacks (`x-stacks`): a name, a path pattern that says a repository is on the stack, and the stack's gate, a list of requirements. A requirement has one of those four kinds or `dependencies`, a name and a command.

- For every stack whose pattern matches a file of the repository, the doctor runs each requirement's command in the confinement its check item uses. Exit 0 means the requirement holds; a fail prints the end of the command's output.
- The commands run in a worktree of `HEAD` that the doctor makes for them and removes after, so a command may change files. That is how "the linter fails the build" is shown without the tools reading a build file: the stack's command asks the build what its check runs (`./gradlew check --dry-run`), or plants a violation and sees the check fail. Between two commands the worktree is put back to `HEAD`; ignored files stay, so the build output is shared.
- `FACTORY_DIR` names the factory's tree for a command too long for one line.
- The item prints one line per requirement, and names the kinds no requirement of the stack has as "not required by the factory", so a gap in the declaration shows.
- A factory with `x-stacks` and a repository none of them matches fails the item: its check is unverified. A factory without `x-stacks` passes with "none". `--no-run` skips the commands and says so.

Nothing here knows a build tool. What a Kotlin product's check must contain is text in flock-factory.

### 2. Coverage of changed lines (built 2026-12-21)

A check, at the front of the stage that analyses the diff, before any model is asked about it.

- **The analyser** is `factory analyse coverage --jacoco <glob>… | --lcov <glob>…`, declared by the factory as an analyser (section 9, 2) behind the command that makes the product's report. On every hunk with lines the report counts, it writes `untested` with a value: the share of the hunk's new lines the report counts that no test ran. `x_lines` and `x_uncovered` hold the counts and the reason names the lines. On the diff it writes the same over all hunks, and 0 when the report counts no changed line.
- Lines the report does not count make no claim: tests, generated code, a target the coverage tool cannot measure. A JaCoCo report names a package and a file name; that is matched to the end of a changed path, and a file whose ending matches two entries gets no claim, nor does a file whose folder leaves out part of its package. The diff's tag counts both in `x_uncounted`.
- No report is a failed analyser, which fails the stage.
- **`require`** on `x-analyse`: checks the runtime evaluates after the analysers and before the stage's worker starts. A failing one fails the stage as a failed `x-check` does (the same round count, its own `onFail`) and the worker is not started. The stage that handles the failure gets the annotations that failed it: place, value, reason.
- For flock-factory: `require: { checks: [{ orf: { tagBelow: { id: untested, value: 0.5 } } }], onFail: build }`, on the `risk` stage now and on `analysis` when section 9 replaces it. A hunk fails when no test ran half or more of its new production lines.

This needs items 1 and 2 of section 9 (hunks as data, analysers), which are built here and not there.

A benchmark task that starts from a commit without a coverage report cannot pass a version with this check. The suite's tasks move to starting commits that have one: the old commit plus the commit that adds the report, on a branch the product keeps for the benchmark.

### 3. Which check could have caught it (built 2026-12-22)

- **Stage key `x-classify: true`.** At the stage's start the runtime gives its worker every fixed finding of the run: a thread with status `resolved` whose root was written by the worker of a stage with `x-review`, or by a person. Each comes with its replies and the change between the head it was raised at and the head it was resolved at. A stage's input leaves closed threads out everywhere else.
- The worker must leave exactly one tag of `catcher/lint`, `catcher/static-analysis`, `catcher/architecture-test`, `catcher/coverage`, `catcher/test` or `catcher/review` on each of those roots: the first in that order that would have caught it. The reason says what: for the first four the rule, by its id where the tool has it, and the file in the product it goes in (also in `x_rule`); for `test` the input the test needs; for `review` why no check could. A worker that ends with a finding unclassified, or a checker class without `x_rule`, has failed the stage, as a review stage without a review has.
- With no fixed finding the stage is not started and counts as finished. The runtime refuses a `catcher/*` tag from any other stage. It writes the six definitions into the log itself, when a stage of the factory classifies.
- A finding a worker resolved itself is fixed in the commit made after that worker, so the change shown runs to that commit. Changes over 100,000 characters together lose whole files, those without a finding first, each named with the command that shows it.
- The worker writes nothing but these tags. **Proposing is code:** when the run is published, the runtime adds to the pull request's description, under the handover line of section 9 (item 8, built with this), the checks proposed: kind, rule, file, and the finding each would have caught. The gate's files are a person's in a product (`CODEOWNERS`), so a proposal reaches the person who reads the pull request, in the product, as a check first (tier 1).
- **Numbers.** A run's `## Findings` and a trial's result get the findings raised, fixed and open, and the trial's the fixed ones by catcher too. The eval's report gives per version, over all its trials: the fixed findings by catcher, the **checkable share** (those with one of the four checker classes, of all classified), and the proposed checks, the most frequent first. With 10 or more fixed findings that have a catcher and a share of 0.3 or more it says in one line that the gate comes before the reviewers; with fewer than 10 it says there are too few to tell. The verdict and the exit code stay those of `x-learning.accept`. A result kept from before findings were counted is still used; the report says how many are not in these numbers.

For flock-factory the stage is `retro`, worker `retro`, between the last review and `handover`. It has to be a stage of the run: the tools start nothing from an automation, a trial never merges, and the eval needs the classes in every trial.

**Rejected.**

- *The tools know what a linter is* (find detekt in a build file, read its `ignoreFailures`). Every stack and every way to switch a tool off would be code here. A command from the stack is one mechanism, and the stack's author knows the build.
- *The gate declared by the product.* A product could leave a kind out and pass. What a stack owes is the same for every product on it, so it is the factory's (tier 2).
- *A file per stack in the factory* (`stacks/<name>/`). A new kind of path in the tree, and one more to protect; the commands are a line each and `factory.yaml` is already a person's.
- *Requiring all four kinds of every stack.* A stack may have no architecture tool. The doctor prints the missing kinds instead.
- *Checking the gate at `run start`.* It runs the build several times; the doctor is run when a product or the factory changes, not per run.
- *A coverage threshold in the product's build* (`koverVerify`) as the hard check. It measures the whole code base, so new code hides behind old, and it says nothing in the review log.
- *Failing on any line no test ran.* A defensive branch and a platform's own code would send every change back; and line coverage would have caught none of the 39 defects counted, so strictness buys nothing yet. The value is one line of the factory, and the eval decides whether it moves.
- *One threshold over the whole diff.* One untested file hides behind a well-tested large one.
- *A stage of its own for the coverage check.* Under the profile every stage is a run of a worker: it would start a model to do nothing.
- *Classification after merge, by the automation.* Nothing fires it under these tools, the retro worker cannot read a finished run, and an eval's trials never merge.
- *A script that classifies by keywords.* Whether a rule over syntax could have seen a defect is a judgment. It is a model's, it decides no edge and no check, and the reason it must give is read by the person who gets the proposal.
- *The retro worker writes the rule.* Lint configuration and architecture tests are a person's in a product. It proposes; a person or a ticket adds the rule.
- *A new worker that judges the gate.* The doctor's item is code, and the retro worker exists.

## Technology

Rust, stable toolchain pinned in `rust-toolchain.toml`, one Cargo workspace. One crate per component, plus `cli`; the ORF crates depend on no other crate in the workspace. JSON with `serde_json`, keeping key order and unknown `x_`/`x-` fields; YAML via a parser that keeps line numbers for error messages; JSON Schema 2020-12 validation with bundled schemas, no network. The CLI ships as one native binary, `factory`. The factories it runs build Kotlin products; nothing Kotlin-specific lives in the tools.

## Build order

M1 ORF → M2 thin profile → M3 runtime → M4 headless workers and control room → first real ticket → M5 validate/doctor/init → M6 ORF viewer and GitHub export → M7 eval, with worker isolation and hook `strict` (section 8) before the first real eval → the gate before the reviewers (section 11: the doctor's `gate` item, coverage of changed lines, the catcher of every fixed finding) → the analysis worker, delegation and specialised reviewers (section 9). M7 was planned for after about 20 tickets and is built after 6: five versions of the factory had shipped with "Eval: not run", and three of three pull requests that got an independent review had a real bug the factory had approved. Without numbers nothing shows whether a change to the factory helps.

## Open decisions

Worker isolation and hook `strict` are decided and built (section 8).

Settled:

- Who answers, for local runs: a human, with `factory run answer` in a terminal or `/gate` in the control room, where the `UserPromptSubmit` hook sees the typed line before the model does. Workers have neither, and no tool call may run `factory run answer`.
- The in-session subagent loop is gone. It needed the main agent's cooperation to keep going, and one settings file for all workers.
- Commits happen at quiet points, not per stage. The factory has no list of write paths per stage, so the runtime can't split a shared worktree into one commit per parallel stage.
- One worker result shape for all stages. A stage's `outputs` is prose in OFS, so no schema can be derived from it.

Open:

- Remote gates: answering from Slack or a phone without a Claude session. MCP and REST layers over `run questions` and `run answer`.
- Auto-merge, as factory configuration. Today a run ends at a pull request and a human merges.
- A background service (launchd, systemd) instead of a terminal, for unattended runs.
- Where the skill cache lives (`~/.cache/flock-factory` or in the repo).
- Stage limits (turns, budget, time): runtime defaults until the profile has keys for them.

Confirmed by running Claude Code 2.1.352 headless on 2026-12-18 (about 45 runs):

- Every flag in the table works and they combine. `--max-turns` and `--append-system-prompt-file` aren't in `--help` but work.
- `--setting-sources project,local` keeps user settings out and the project's deny rules, hooks and skills in.
- Deny rules in `--settings` beat any allow. `Edit(path)` rules also cover the `Write` tool.
- Hooks fire under `-p` in a fresh folder, from the project file and from `--settings`. A hook's block is listed as a denial.
- Project skills load under `-p`, also in a git worktree.
- `--resume` with all flags continues a session, also from another directory.
- SIGTERM: exit 143, no output, no child left. SIGINT: exit 0 with an error result.
- An allow rule `Bash(factory review append:*)` covers the command with inline JSON, also over several lines, and behind a pipe. A here-document is denied whatever the rule, and so is a chain (`&&`) with a command that isn't allowed. `--tools` accepts `Skill`.
- `UserPromptSubmit` fires for the prompt, and its output reaches the model. A turn Claude Code starts by itself (after a `Stop` hook) doesn't reach it. Its input has no field for who typed.

- The project's hooks also run in every worker, so a hook command that fails there blocks the worker's tool calls. `--disallowedTools ''` is accepted. A real two-stage run (write a file, append one review comment) ended `done` for 0.0024 USD.
- `--json-schema` refuses `anyOf`, `oneOf` and `allOf` at the top level, so the result is one object and the runtime checks what goes with which `status`.
- `UserPromptSubmit` gets `/gate …` as typed, not the expanded command. Exit 2 blocks the prompt, shows the hook's stderr and runs no model turn; exit 1 lets the prompt through and drops the hook's output.
- `PreToolUse` denies with exit 2 and the reason on stderr; the call is listed in `permission_denials`.
- A hook process and a tool call both get `CLAUDECODE=1`. Only a hook gets `CLAUDE_PROJECT_DIR`; `AI_AGENT` ends in `_harness` for a hook and `_agent` for a tool call.

Confirmed by running Claude Code 2.1.353 under bubblewrap on 2026-12-21: with the base environment and none of the `ANTHROPIC_*` or `CLAUDE_CODE_*` variables, Claude Code signs in from a read-only `~/.claude.json`. The two-stage smoke run on haiku ended `done` for 0.0055 USD, the reviewer's `factory review append` going through its outbox from the shell.

Still to confirm, in the interactive app: how a `/gate` blocked by the hook looks, and `/factory`.

Found by rehearsing flock-factory 3.0.1 on a sample Kotlin project with headless workers (two runs, 0.11 USD), and changed since: the result offered `questions` to every stage; a deny on `git branch` took a read-only command with it, after which the worker gave up on its shell; chains and `timeout` wrappers around `./gradlew` were denied; a reviewer left its blocking finding only in its last message and `no-open-blocking` passed (now `x-review`); the input named no diff base; the escalation showed no cause; a ticket run left its result only in the events.

A second rehearsal on 4.0.0 (four runs, 0.40 USD) confirmed those and found: a reviewer's blocking thread could never close, because QA's check counted it before the reviewer's next turn (now `no-own-open-blocking`); no worker could delete a file; `resume` forgot the limits; a worker without a shell was told to use one; an escalation note reached only one stage; a person had no command to close a wrong finding.

A third on 5.0.0 (12 runs, 0.86 USD; all 10 delivery runs `done`, none escalated) found: `git -C` is always denied and cost workers a round; the foreman sent an approved ticket to the ticket stage twice (now `x-when: { ticket }`); a risk worker that wrote no tag passed (now `hasTag`); the foreman wrote "not verified" into the pull request because it summarises before the check runs; shared skills were listed in no prompt, so the builder didn't know how to reply to a thread; a `run close` made just before the run ended could have been lost (the rehearsed one was recorded, 21 s later, when the running worker ended). The reviewer on the cheap model never blocked anything, so a reviewer's blocking finding closing in a later round was still unseen.

A fourth on 6.1.0 (6 runs, 0.59 USD) walked the first-time path (doctor, init, sync, doctor green offline), saw both starts chosen by ticket key without a foreman, the factory's tags in every log, every hunk graded, and for the first time a reviewer's blocking finding raised, reproduced, fixed and closed by its author. It found: a ticket that changes what an older acceptance test pins could not be delivered (flock-factory 7.0.0: the failed check goes to both sides); an edge condition that didn't hold was shown to workers and in `result.md` as a failed check; the escalation left out the worker's own explanation; `result.md` kept only the last round of a stage; `run status` after an interrupt still said `running`; doctor passed docs that were unfilled templates.

A fifth on 7.0.0 (5 runs, 0.54 USD, all `done` in one round) delivered the ticket that had got stuck (QA changed the older test itself), graded every diff at its highest hunk and reached the light review three times. It found that a model chose that shortcut: with the condition holding, the edge without a condition was eligible too and the foreman was asked (now: a condition that holds decides). A handover reported having written the description instead of writing it; grades counted as open threads in every pull request; one denied command made a worker give up its shell. Not seen with real workers: a failed build check going to both sides, an escalation's text, a reply in a thread, a dependency change.

Before the first product (storm-review), ORF 0.1 decided every point it had left open, and this module became the first implementation of the decided text: 150 shared cases of the spec run against it. What it showed: a number kept "as written" cannot be met by a JSON reader that rewrites exponents (the spec now has one form for numbers); a tag is of the head it was given to, so a grade stopped counting at the next commit and the edge that chose the light review after the QA run could never hold (flock-factory 8.0.0: the grading stage chooses the review, and a `regrade` stage follows a verifier that changed code); appends from parallel workers could run out of attempts under load (now a time budget with backoff). A pull request's base is the branch the run started from. Not seen with real workers: any of it.

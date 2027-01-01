# flock-factory-tools: design

Tools that run a software factory defined in [Open Factory Spec](https://github.com/warpdotdev/open-factory-spec) (OFS) v0.2.0 with the [Open Factory Profile](https://github.com/flock-community/open-factory-profile) 0.1, and record reviews in [Open Review Format](https://github.com/flock-community/open-review-format) (ORF) 0.1. The first user is [flock-factory](https://github.com/flock-community/flock-factory).

This says what the tools do now, and why where that is not obvious. What a spec says is not repeated: "profile §9" points to it, and a bare (8) is a section of this file. What is not built stands under a heading that says so. Facts about Claude Code were seen on 2.1.352 unless another version is named.

## Principles

1. **Code owns the flow; agents may add work, never skip it.** Every check, gate, round limit and shortcut is decided by this tool, never by a model.
2. **The specs are the contract.** This repo implements them and doesn't extend them. A missing feature is a change to the spec first.
3. **Files, not services.** Run state, events and reviews are in the product's repository. The runtime holds nothing that isn't on disk.
4. **Claude Code first, headless.** Every worker is its own headless process. An interactive session is only the control room.
5. **One execution path.** There is no second way to run a stage.

## Components

One binary, `factory`, exposes all of them.

| Crate | What it does | Section |
|---|---|---|
| `orf`, `orf-cli` | Review logs, the review page, the GitHub export | 1, 6 |
| `profile` | Loads and checks a factory tree and a product's add-ons | 2 |
| `bubblewrap` | Bubblewrap's sources, built and carried on Linux | 8 |
| `runtime` | The loop: run state, checks, gates, commits, confinement, publishing | 3, 8 |
| `claude-code` | The headless launcher and `factory sync` | 4 |
| `doctor` | `factory doctor` and `factory init` | 5 |
| `eval` | Compares two factory versions on a benchmark suite | 7 |
| `analyse` | The analysers in the binary, which a run starts as any program | 11.2 |
| `cli` | The command line and the hooks | 4 |
| `factory-ui` | A program of its own: one local page with every factory's state | 12 |

## 1. ORF (`factory orf …`)

ORF is a module of its own: its crates use no factory code, and `factory orf` passes through to its own command line, `orf`, so it can move to its own repository unchanged. Folding, the writer's checks and the close rule are the spec's (ORF "Folding", "Writing").

| Command | Behaviour |
|---|---|
| `orf append <log> <event.json>` | Appends one event by the writer's checks, under a file lock |
| `orf view <log>… [--diff <file>]` | Folds one log, or several together. An event that would break the view is left out and reported on stderr. `--diff` also checks anchors |
| `orf check <log> <check>` | `no-open-blocking`, `tag-below <id> <value>`, `has-tag <id>` or `every-hunk <id> --diff <file>`, as profile §2 defines them |
| `orf serve`, `orf github` | See 6 |

Exit codes: 0 ok, warnings allowed; 1 an event was left out, an append refused or a check failed; 2 usage or I/O; 3 no `diff` event yet, so no view. A check never passes on a log that had an event left out.

A `<log>` is a `*.review.jsonl` file or, with `--ref`, a log under a git ref such as `refs/orf/<id>`. There every append is one commit, and the ref moves only when it hasn't changed in between: no lock file is needed and history can't be rewritten quietly. A writer that lost the race checks its event again on the new log and retries for up to a minute, with a growing random wait; with a fixed number of attempts one of many writers could lose every round.

The actor is what the event says; inside a run the runtime sets it, not the worker (4).

## 2. Profile (`factory validate <factory-dir>`)

One loader for every command: a tree that loads can be run without getting stuck or losing a guard halfway. Every rule is an error with file, line and path; `crates/profile/src/rule.rs` lists them.

- Schemas are bundled, pinned to the spec commits, and resolved offline. An unknown `x-` key is an error, and so are duplicate YAML keys and YAML a factory does not need (anchors, tags).
- Every file and name the tree refers to must exist. A path may not leave the factory.
- The flow follows profile §3 and §4. Besides: joined stages lead to the join, an `x-parallel` stage has several edges, and `blueprint.worker` names the one foreman.
- A task file its suite doesn't list is an error: no eval would ever run it.
- `x-skill-sources` is passed on unchecked: `sync` checks and fetches it, and fails before any worker starts.

**Product add-ons** (profile §9). `profile::addons` reads the folder and returns the add-ons or every break as `path: rule`; `run start`, the quiet point and the doctor all use it. Beyond the profile's text: a text is trimmed and counted in Unicode characters, and two texts are the same when equal with white space collapsed, retired files left out.

## 3. Runtime (`factory run …`)

A **run** is one pass of one input, an idea or a file, through the blueprint. The runtime starts each stage's worker, waits for it to exit, commits, runs the checks and picks the next edge. The factory talks to no tracker; a ticket key is for tracing and for `x-when: { ticket: … }`: in flock-factory a run with one delivers, a run without one writes tickets.

State lives in `.factory/runs/<run-id>/` in the product's main checkout. `.git/info/exclude` ignores it, so no tracked file changes and the run's worktree doesn't contain it:

| File | Content |
|---|---|
| `run.json` | The state: factory path and version, ticket, branch, confinement, status (`created`, `running`, `waiting`, `escalated`, `done`, `failed`), stages, rounds, open items, answers |
| `events.jsonl` | Every transition, worker start and exit, commit, check result and answer, with time. The audit trail |
| `checks/<stage>-<n>.log` | Output of each analyser and each `run` check |
| `workers/<stage>-<n>/` | The worker's `input.md`, `result.json` and `pid`, and the foreman's choices; those for the start edges in `workers/start/` |
| `answers/<id>.json`, `closed/<n>.json` | One file per answer and per closed thread, written once by `run answer` and `run close`. The driver writes everything else |
| `outbox/<stage>-<round>-<launch>/` | Under confinement, the start's way to the review log (8) |
| `lock` | Process id and start time of the driver |
| `factory/`, `synced/`, `addons/`, `documents.json` | What the run keeps from its start |
| `worktree/` | The run's git worktree, on the run's branch |
| `result.md` | The run's result (rule 11) |

`.factory/control/<session>.json` holds, per control-room session, the events it was shown and the items put off.

**After `run start`, a run reads nothing that can change under it.** It keeps the factory's tree, what `sync` wrote for the workers, the accepted add-ons, and per worker the product's documents. A run from before runs kept copies loads from the factory's path.

The run's ORF log lives under the git ref `refs/orf/<run-id>`, so nothing but the ORF tool changes it. The runtime sets `diff.head`, `diff.ticket` and `diff.run`.

### Commands

Without `<run>`: the only unfinished one; `publish` and `status` then take the last.

| Command | Behaviour |
|---|---|
| `run start [<factory>] --idea <text> \| --input <file> [--ticket <key>]` and the confinement's options (8) | Creates the run: state, branch, worktree. Without `<factory>`: the one this repo was last synced with. Refused while another unfinished run has that ticket key |
| `run drive [<run>] [--no-wait]` | The loop, in the foreground of its own terminal, until the run is `done` or `failed`. Waits at a gate; prints every event |
| `run resume [<run>]` | `drive` for a run whose driver is gone: stops what is left of its workers, puts the worktree back at the last commit and starts the current stages again |
| `run again <run> <stage> [--round <n>]` | Does one stage of an earlier run again, its last round unless named, see below |
| `run questions [<run>] [--json]` | What waits for you: gates with their evidence, questions and escalations, each with an id |
| `run answer <id> <answer> [notes]` | Answers one item, once. The number alone (`3` for `20261218-153000.3`) will do when one run waits. `--suggested [<run>]` answers every open question that has a suggestion with it; a gate or an escalation never has one |
| `run close <thread> <resolved\|wontfix> <reason>` | A person closes a review thread that is wrong or settled. The driver sees it when a worker next ends. Recorded before the run's result is written, or refused |
| `run publish [<run>]` | Does again what rule 11 could not publish |
| `run status [<run>]` | Without a run named: state, cost, the last 10 events and what waits, to fit a session's context. With it, everything. Says when nobody drives the run and how to go on, and what of a `done` run is not published and why |
| `run times [--last <n>]` | Where the time of the last finished runs went (20 unless told otherwise): each step's average and sum, how long they waited for a person, and which checks sent work back |
| `factory watch [<run>] [--until-waiting] [--skip <id>…]` | Follows one run or every unfinished one and changes nothing: each event, with a bell and a desktop notification when something waits or a run ends. `--until-waiting`, for an agent, is silent until something waits, a run ends or its driver is gone, then says which and exits 0, since Claude Code shows any other exit of a background command as "failed". It waits for a run that was never driven. `--skip` leaves out an item the person put off. Refused in a worker |
| `factory flow [<run>] [--timeline] [--all] [--once]` | The run's stages as a list that follows it on a terminal: worker, state, round and time, stages that run beside each other bracketed, the route not taken left out. Its keys: a timeline, the numbers of `stats`, a stage's log. A stage's time is its worker, analysers and checks over all rounds, never a person's. Exits of stages beside each other are recorded together, so that one has ended is seen by its `pid` file. Without a run named, and with several going on or tickets waiting: the list of those. With `--factory <dir>`: the stages of a factory and where each can lead. Changes nothing; refused in a worker, as are the next two |
| `factory stats [<run>] [--last <n>] [--json \| --csv]` | Per agent and per stage: starts, failures, time, cost, turns and tokens; per stage also rounds, check time and what sent work back. Of one run, or of the last 20 finished ones. Counted from the events, which are the only place the numbers are kept; one that was not recorded is no 0 |
| `factory logs [<run>] <stage> [--round <n>] [--follow] [--json]` | What the stage's agent said and did, from its `output.jsonl` |

`run questions` and `run answer` are the only way in for answers; the control room is a thin layer over them.

**`run start`** works on the main checkout, wherever in the repository it is called. The run id is the UTC start time, the branch `factory/<run-id>`, cut from the current `HEAD`. Commits use your git identity, hooks and settings. Add-ons and documents are read at that commit, not from the working tree. It refuses, with exit 1, a broken add-on folder (profile §9), a missing document (§15) and, with a ticket key, an input whose examples don't fit `x-tickets` (§16).

**Exit codes** of `drive`, `resume` and `again`: 0 `done`, 1 `failed`, 3 interrupted, 2 any other error. With `--no-wait`, for an operator that is itself a program, a run that waits prints its open items, releases the lock and exits 4; `run answer` and then `resume` go on.

**Limits.** What one start of a worker may take is the factory's `x-limits` (profile §17), which `--worker-timeout` and `--max-budget-usd` replace for a run; `--max-turns` is only an option. Without any of them a worker gets 60 minutes, so that one that hangs ends, and turns and money are not limited: with a default of 5 USD, which no person had asked for, two builders of storm-review were cut off with only lint findings left, past the `Stop` hook that would have sent them back, and each cost a round; `resume` keeps those of the last `drive`. A `run` check without `timeout` gets 30 minutes, and at its limit its whole process tree is ended.

**Checks go before workers.** What a worker starts runs at a lower priority (`nice` 10), so a build beside a check costs that check less.

**Checks take turns.** A build uses every core, so with several runs beside each other the workers go on together and the `run` checks and analysers wait for a place: one for every 8 cores of the machine, or `--checks <n>` (`FACTORY_CHECKS`). Four checks of storm-review at once, on a Mac with 15 cores, took 35 minutes each and three of them failed on their tests' time limits; alone one takes under ten. A place is a locked file in `~/.cache/factory/checks`, so the runs of all products share them and one that is killed gives its place back. Waiting does not count for a check's time limit, and its log says how long it was. What a worker builds itself inside its session is not counted.

**There is no daemon.** `drive` holds `lock` until it exits, also while it waits at a gate, and a second driver is refused. A lock whose process is gone, or whose id now belongs to a process with another start time, is stale, and only `resume` takes it over.

**`run again`** shows on a real ticket what a change to the factory does. Its new run begins with the earlier run's events, commit and review log as they were at that start, so every step is the code any run uses. The event `again` marks where its own begin.

- As of now: the factory and the add-ons (at `HEAD`), since they are what is tried. As of then: the documents, the confinement and the limits.
- The worktree gets `.claude/` as synced now, committed or not, hidden from git there, so it is no worker's change. What git ignored in the old worktree is gone. A tag the log already defines keeps that meaning.
- The stage gets its analysers, `require`, worker and checks, alone and whatever its round limit; no gate, no edge, no publishing. Questions end the run as `failed`.
- It ends with the two starts next to each other, also on top of `result.md`.
- The earlier run is only read, and may still be going when the stage has ended in it. `drive`, `resume`, `publish` and `close` refuse a rerun, no command takes one that wasn't named, and it keeps no ticket busy.

### The queue

`factory queue` takes tickets in and starts their runs, so that a person only answers and merges. It adds no way to run a stage: each ticket is a run, created and driven as by hand. `.factory/queue.json` holds the tickets in their order, each with its text, what it waits for and its runs.

| Command | Behaviour |
|---|---|
| `queue add [<key>] --idea <text> \| --input <file> [--after <key>…] [--build-after <key>…]` | Puts a ticket at the end. The key is the file's name when none is given, `idea-<n>` for an idea. Refused for a key the queue has, and for an `--after` or `--build-after` it doesn't have |
| `queue list` | Each ticket and how it stands: what it waits for, building, what it asks, failed, ready to merge with its pull request. Merged ones are counted |
| `queue split <key>` | Has a ticket written out as smaller ones before it is built, when a person sees it is too big for one run. Refused while its run goes on |
| `queue move <key> --after <key>` | Has a ticket built right after another, before what waited for that one; what waited for the moved ticket waits for what that waited for. Refused when it has a run or is merged, and when tickets would wait for each other |
| `queue remove <key>`, `queue again <key>` | Takes a ticket out; builds it again in a new run. Refused while its run goes on, and `remove` while another ticket waits for it |
| `queue run [--parallel <n>] [--no-wait] [--onto <branch>]`, the confinement's options (8) and `drive`'s limits | Works through the queue in the foreground until Ctrl-C, one ticket at a time unless told otherwise (`FACTORY_PARALLEL`). One per repository. `--no-wait` ends when nothing goes on without a person: 0 nothing is wrong, 1 a ticket failed or can't start, 4 one waits for an answer; stopped is 3 |
| `queue start` | Starts `queue run` in the background and returns; 2 when it ended at once, with what it said |
| `queue alone [--undo]` | The queue approves and settles by itself what else waits for a person, until taken back. A person's to say, as `run answer` is |
| `queue stop [--undo]` | What has begun is finished, nothing new starts, and then `queue run` ends with 0. A run that waits for a person is left as it is. `.factory/queue.stop` keeps it over a restart, until `queue run` is started by hand |
| `queue service` | Prints a service (systemd, launchd on a Mac) that runs `queue run --unattended` at boot or login and again after a crash, and on standard error how to put it in place. It installs nothing: what starts by itself is a person's to decide |

- **Every ticket starts from the latest default branch** of `origin`, fetched just before, whatever this checkout is on, and its pull request goes there. Without an `origin`: from the branch checked out. What `sync` wrote here must be what that commit has, else the ticket can't start and says so.
- **`--after` waits for the merge**, not for the pull request: only then does the next ticket start from that code. It holds the writing of an idea back too; `--build-after` lets that go on beside the builds and holds back only the tickets that come of it. Without either, tickets of one idea are built beside those of another it builds on: twice the same code, and a conflict to solve.
- **What comes from outside goes to refinement first.** Only a ticket file that is merged in the product (`x-tickets`) and fits is built as it is, read as it is by then. Any other text was never held against the product's decisions, however clear: a Jira ticket with good examples contradicted one, which no builder may change, and three rounds went to nothing. Its run has no ticket key, so the blueprint asks its questions and writes the tickets. When a person has merged those, the queue takes them in where the first one stood, each after the one before, since they were cut from one piece. What waits for the first ticket waits for all of them.
- **Refinement has a place of its own**, so that who answers it doesn't wait for a build. One at a time and until its merge: two from the same commit would give their tickets the same numbers.
- **A run that waits for a person takes no place.** The queue drives with `--no-wait`; an answer brings the run back, before any new ticket.
- **Merged** is: the run's last commit is in the default branch, or GitHub says so (a squash). Looked at once a minute.
- **Without `gh` the tickets are gathered on one branch**, `factory-work`, with git alone. The queue merges each finished ticket into it and pushes it; the next one starts from there, and a person merges the branch when it suits them. `--onto <branch>` (`FACTORY_ONTO`) asks for the same with a `gh` that works, and pull requests then go to that branch. It is chosen when `queue run` starts, and only where `gh` is missing, not signed in, or may not write to the repository: a GitHub that doesn't answer for a moment changes nothing.
  - *It holds until the branch is merged*, also over a restart and when `gh` works again (`onto` in `queue.json`): the next tickets build on what is only there. Merged as one commit counts too; the branch then begins again at the default branch.
  - *The default branch is merged into it* whenever that has something new. When those conflict, the queue says so and goes on without it: a person merges it in.
  - *The checks ran on the ticket's own branch*, not on the merge. One ticket at a time that is the same code, unless the default branch moved; with `--parallel` two that merge cleanly can still break each other.
  - *A gate stays a person's.* Written tickets are gathered only when a person approved them at one. A ticket with a pull request to another branch is left to whoever has it.
  - *No checkout is touched*: the merge is made without one, and the queue refuses to write the branch while somebody has it checked out.
- **A ticket whose solution doesn't work out is thought through again**, not built once more. The rounds are there to find such a ticket: one that reviews go on sending back, or whose build never passes, mostly asks for something too complex or that doesn't fit. At that limit the run ends as failed (`run-failed` with `rethink`: every finding of every round and the build that failed), and the queue gives that to refinement with the branch of what was built. Nobody is asked first: storm-review's owner was, four times for one ticket, and each `continue` found another case of the same flaw. What a person does see is the new ticket, to approve, so this can't go round without one. A run whose factory writes no tickets, or that has none, still asks (rule 7).
- **A ticket that runs past the time limit is split** (profile §17), not tried again: its run ends as failed (`run-failed` with `outgrown`, the stage), and the queue gives the ticket to refinement with the reason and the branch of what was built. A person approves the smaller tickets as always.
- **The queue goes on as the new program after an update.** Its drivers are the new one from then on, and an old queue could not read what they wrote: it took a run for gone and left its ticket standing. It starts itself again in the same process, once the new program was seen to start; drivers that run stay, known by their lock.
- **Work that conflicts goes back to who built it, in the same run.** When the branch a finished ticket goes to changed the same code, the queue merges that branch into the run's own and opens the run again (`conflicted`), as after a failed check. It is a new round of the builder: the first stage that ran of a worker with the role `implement`, or else the one whose worker may change most of the files. All checks and reviews behind it run again, and so do its gates. The pull request stays.
  - *The merge is committed with its markers*, so that this round is like any other: what a worker changes is what differs from the last commit. Nothing of it is pushed before it is solved: a round that leaves a marker has failed.
  - *The run's change is counted from the merged commit* from then on, so a reviewer sees this ticket and not everybody's.
  - *One worker solves all of it*, since who knows the change joins both sides best. For that round it may change every file that conflicts, also an acceptance test that another worker wrote: the launcher leaves out the deny rules that cover those files, and the quiet point still refuses any other file. The stages behind it are told what was solved, so QA reads it again.
  - *It costs the run none of its rounds*, and happens three times at most. After that, when no worker of the run may change one of the files, or when somebody else pushed to the branch, the queue says that it conflicts and a person solves it.
- When the provider ends a run (a usage limit), everything waits 15 minutes and goes on.
- Each driver is a process of its own that writes to `drive.log` in its run's directory. It gets Ctrl-C passed on; when the queue is killed it finishes, and the next `queue run` finds it.
- **A machine that loses its power** leaves more behind than a killed process, and the next `queue run` clears it up: a part of an event at the end of `events.jsonl` is dropped, the locks of a git that died in the run's worktree are removed once its workers are gone, and a run that was created and not yet noted in the queue is found by the mark `starting`. `run.json`, `queue.json` and the events are on the disk before anything builds on them.
- **It is started from the session too**, by a person with a message that is only `factory start`, or by the session with `queue start`: starting answers and approves nothing, and a queue that stood still until somebody typed a word cost a day. Both start `queue run` as a process of its own (under `caffeinate` on a Mac, which else falls asleep), so it outlives the session; it prints to `.factory/queue.log`. A worker may not.
- **A question whose worker says what it would take waits for nobody.** The queue takes the suggestion, records itself as the source, and the gate after it shows each question with what was taken: a person judges the ticket and not five details before it. A question without a suggestion, a gate and an escalation still wait. `--ask` asks everything; a run outside the queue always does.
- **A person can leave the queue alone** (`queue alone`, or `factory alone` as a message; `--undo` or `factory ask me` takes it back), for when a factory is tried out and nobody is there. A gate then gets the first of its `x-answers` once its checks passed, a question without a suggestion is given back to its worker to decide, and a stuck run gets one more try and is then stopped, which has its ticket thought through again. After four runs of one ticket it waits after all. Each such answer has the queue as its source. It holds only while tickets are gathered on a branch, so the default branch stays a person's. `.factory/queue.alone` keeps it over a restart. Turning it on is a person's, checked as for `/gate`: a session that could would approve its own work.
- **What this machine needs is in `~/.config/factory/queue.env`**, `NAME=value` a line: `JAVA_HOME`, a `CHROME_BIN`, and of the factory's own `FACTORY_PARALLEL`, `FACTORY_CHECKS` and `FACTORY_ENV`. `queue run` starts itself again with them, before the environment's; an option goes before both. What loosens the confinement can't be set there, since nobody would see it.
- **`--unattended`** says that the system started the queue and not a person: a `queue stop` from before still holds.
- **In a terminal of [Orca](https://orca.dev)** (`ORCA_CLI_COMMAND`) each ticket's worktree has a card, and `queue run` keeps its name, text, column and pull request up to date: the stage it is in, a question, ready to merge, merged. It is an extra like the notification: it goes through Orca's own command, one card after the other, and whatever goes wrong with it stops nothing. A ticket without a run has no worktree and so no card.
- `add`, `list`, `remove` and `again` are open to an agent, so a chat can fill the queue from a tracker; `run` is not. Workers have none of it.

### Worker result

Every worker ends with one JSON result, so the runtime reads it without a model: `{ "status": "done", "summary": "…" }`. Only a stage with `x-questions` is also offered `{ "status": "questions", "questions": [{ "question": "…", "suggested": "…" }] }`, because workers offered it everywhere used it everywhere. `suggested` is the answer the worker would take, left out when it has no ground for one; a bare text is a question without one. With `done` a worker may add `skills`: what it had to guess about a library, a tool or a convention for want of a skill, a line each. `result.md` and the pull request list them, and a person decides whether the factory or the product gets one. The foreman choosing an edge answers `{ "choice": "<stage>" }`. Claude Code's `--json-schema` refuses a top-level `anyOf`, `oneOf` or `allOf`, so the runtime checks what goes with which status.

The runtime writes each start's input: the stage's prompt; the product's add-ons and documents; the run's input; the earlier stages' summaries; what sent the run here; the change so far; the checks that ran and the routes taken; what a person said, to any stage; the review so far; and how to end, with the checks that run after it. Rules in it:

- What sent the run here is failed check output, a gate's notes, your answers, and after a failed worker its reason, its last message (2,000 characters) and its denied tool calls.
- The checks that ran are the record, so a worker neither runs nor doubts them. Of a failed one it gets the end: at most 200 lines and 16,000 characters, no line over 1,000. The log keeps the first 64 KB and the last 1 MB. A program's JSON result over 32 MB is refused.
- Workers can't read the review log, so they are given it: the diff's tags and the open threads, blocking first, at most 50 of 2,000 characters per comment. A stage with `everyHunk` also gets every hunk with its header and each side's first and last line; a reviewer that already gave a verdict what changed since; a stage with `x-classify` the fixed findings (11.3).
- A stage started alongside others is told they share the worktree.
- Only a worker with a shell is told about `git diff` and the shell's rules, above all one plain command per call: Claude Code denies a chain or wrapper when any part is denied, and `git -C` always.
- Add-ons and documents are given as profile §9 and §15 say. A worker whose write rules cover a lesson file is told how one must look. A document is in a fence, since moving its headings would change it; a link in a code block is no link. A resumed session gets the add-ons' paths only.

### Stepping rules

1. A stage starts by starting its worker through a launcher: Claude Code, or a program given with `--launcher` (request JSON on stdin, result JSON on stdout), which the tests use. Before the worker, `x-analyse` (profile §13; all analysers run, also after one failed) and the count of fixed findings for `x-classify` (§14).
2. A stage ends when its worker exits. **Workers never commit.** The runtime commits at the next **quiet point**, when no worker is running in the worktree, and appends an ORF `diff` event with the new head. Then it handles each stage in the order they ended: checks, gates, edges. So every check result and review is about one commit.
3. A stage **fails** when its worker fails (section 4) or a check of `x-check` does. All checks run, so the next round sees every failure. A failed check sends the run to `onFail`, and every stage that starts before that check runs again gets its output, also behind a parallel `onFail`. A failed worker starts its own stage again: `onFail` is about the work, not about a crash. A failed worker counts as a round, and so does what a review sends back.
   - *A failed command is part of building, so it costs no round.* When only commands failed, every stage's limit goes up by one: the rounds are for what a reviewer or QA finds. A time limit ends it instead: from the first failure until the commands pass, the workers and those checks may take as long as one worker may (`--worker-timeout`, else 60 minutes). After that the ticket is thought through again, or a person is asked (rule 7), whatever rounds are left. A repair counts for at least five minutes, since many quick ones cost as much as a few long ones.
   - *The cause may be the machine.* When every failed check is a command and the commit is the one the stage's commands failed on before, who had to repair it changed nothing. Then no stage starts again: the run is held (`checks-held`) as if interrupted, and `resume` runs the checks again. Three times at most; after that a person is asked, and no worker starts for nothing. A queue tries such a ticket again after 15 minutes and goes on with the others.
   - *Such a round is given back.* Once a stage's commands are judged a second time on one commit, whatever the outcome, every stage's limit goes up by one, once per commit, unless its first failure already did that.
4. Exit code 143 (SIGTERM) is **interrupted**, not failed, and so is a session that the model's provider ended (Claude Code's `terminal_reason: api_error`: a usage limit, a lost sign-in, no connection), as it says nothing about the work and trying again at once would only use up the rounds; the reason is shown with how to go on. One end is repaired at once: when this machine's own login (section 8) ran out under a worker, the launcher renews it and goes on with the same session, once per start. When interrupted, the driver waits for the other workers and stops without committing; `resume` starts the current stages again, which is no new round. Ctrl-C on `drive` does the same, after a `run` check that is under way. A `run` check or analyser that ends this way, or that fails while the driver is being stopped, judged nothing: no result is recorded, its log says `-- interrupted`, and `resume` runs it again. A worker stopped for its time limit has failed.
5. A condition that holds decides (profile §4). A choice of the foreman that isn't one of the edges is refused and asked again, three times at most. No edge to follow, or no valid choice, opens the escalation gate.
6. `x-parallel` stages share the worktree; deny rules keep their write paths apart.
7. Past `x-max-rounds` a ticket that reviews sent back, or whose build was never repaired, ends its run as failed and is thought through again ("The queue"). Any other run is `escalated` (profile §3), with the last failure as evidence: the reason, the worker's last message and its denied tool calls. One answer buys one whole attempt, as it raises every stage's limit; for a build that did not get on it gives repairing its whole time again. Only `rework` carries your note, which goes into every later input.
8. A stage's gates hold that stage; parallel stages go on. The answer picks the edge; no model is asked.
9. A stage with `x-review` must leave a review during this start (profile §3). If not, the worker has failed. `factory review append` sets a review's `head` to the diff's, which the worker can't know.
10. Questions are the profile's (§3): after the answers the same session goes on, which is no new round.
11. A run is `done` when an edge has reached `end` and no stage is running, waiting or about to start. It ends at a pull request.
    - **Publishing**, each its own step, since a remote may refuse one (a git proxy that takes only branches refuses `refs/orf/…`): push the branch, open the pull request through `gh api`, push the ORF ref. Never with force. **The factory never merges; you do.**
    - A failed step leaves the run `done`. The event, `run status` and `result.md` say what is missing and why, and `run publish` does it again. A branch that ever had a pull request gets no second one.
    - The title is the input's first non-empty line without its `#`s; with a ticket key `KEY: rest`. The base is the branch the run started from when the remote has it, else the default branch.
    - Right after a push GitHub may not know the new head and answers 422. That is asked again after 2, 4 and 8 seconds, each time after listing the branch's pull requests; no other failure is.
    - A run that changed nothing pushes nothing, and its empty branch and review ref are removed. The worktree of a `done` run is removed; that of a `failed` one stays.
    - `result.md` is written at `done` and `failed`: the last stage's summary; the findings (9, 11.3); the skills asked for; cost, failure, confinement and what was published; every start with its numbers and, except the last one, its full summary; checks, routes and denied tool calls; every answer and closed thread with its source; every verdict and open thread; and per start the add-ons and documents given.
    - The pull request's description is that text without what was published. A person reads its top: the handover, what reviews found, the skills asked for and every answer given. The rest, from `## Run` on, is folded away. It is made harmless on GitHub: no `@name` notifies anyone and no HTML tag or comment opens. A code block a worker left open is closed in both. GitHub takes at most 65,536 characters: a longer text leaves out the oldest reports, as many as it must, and says so; `result.md` always has them all.
    - An edge condition that didn't hold is told as the route it chose, never as a failed check, here and in a worker's input.
12. Every step appends to `events.jsonl`; nothing is overwritten.

## 4. Claude Code integration

`sync` and `drive` accept Claude Code **2.1.352**, or a later patch of 2.1 with a warning, and refuse anything else; an exact pin stopped every run when Claude Code updated itself. The version that ran is recorded.

### Starting a worker

The runtime starts each worker in the run's worktree with its input on stdin. Every flag is passed explicitly, never left to a default, in this order:

| Flag | Value |
|---|---|
| `-p` | Never with `--bare`, which turns off all hooks |
| `--settings` | Written by `sync`: the hooks and permissions of the factory and the worker, and the runtime's own deny rules |
| `--setting-sources project,local` | Your own user settings can't widen a worker's permissions; the project's deny rules, hooks and skills still load |
| `--tools`, `--disallowedTools` | Glob, Grep, Read, Skill and the built-in tools the allow rules name; the deny rules that name a tool without a path. Using a tool left out leaves no denial in the result |
| `--permission-mode dontAsk --permission-prompts none` | Nobody is asked. What isn't allowed up front is denied, and the worker carries on |
| `--model` | The worker's |
| `--append-system-prompt-file` | Its prompt, with the required skills whole and the others listed by name |
| `--strict-mcp-config`, `--mcp-config` | Only the `mcpServers` of the factory and the worker |
| `--json-schema` | The worker result's schema (3); the answer comes back as `structured_output` |
| `--output-format stream-json --verbose` | Each message as it comes, kept as `output.jsonl` (see below). The last line is the result, with the denials, turns, tokens and cost |
| `--include-partial-messages` | Only with `maxTokens` in `x-limits`: Claude Code has no option for tokens, so the launcher counts them as they are printed, and stops the worker past the limit |
| `--max-turns`, `--max-budget-usd` | The limits per start (3). Claude Code has no time limit, so the runtime keeps one |
| `--session-id <uuid>` | New for every launch, since Claude Code refuses an id that exists, and recorded: `claude --resume <id>` opens any worker's session afterwards |
| `--resume <session-id>` | Instead of `--session-id`, after questions: the same session goes on, with your answers on stdin |

`--max-turns` and `--append-system-prompt-file` work but are not in `--help`.

The environment adds `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1` (no usage reports or update checks), `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1` (only add-ons carry text from one run to the next, profile §9), `CLAUDE_CODE_DISABLE_BACKGROUND_TASKS=1` (a headless session that ends its turn to wait for a background command has to hand in its result at once) and `BASH_DEFAULT_TIMEOUT_MS=1800000` with `BASH_MAX_TIMEOUT_MS=1800000` (so a slow check is waited for, up to half an hour; the default alone does not lift the ten minutes a worker may ask for itself). The rest of its environment is the confinement's (8).

**`output.jsonl`**, in the worker's directory, is all a worker printed, over every launch of its round. It can hold code and secrets, so only you can read it, and like all of `.factory/` it is never committed. All runs of a project together keep 2 GB, or what `FACTORY_LOGS_GB` says: when a drive ends, the oldest finished runs lose theirs first, and `output.removed` says so. A run that is not over keeps its own, whatever it takes, and events are never removed. A `--launcher` program has none.

The runtime reads, in this order: the exit code; whether the last line of stdout is a result (a refused session id or a SIGTERM leaves none); `is_error` and `subtype`; `structured_output`, which can be `null` on `success` and is then a failure. A worker past its time limit gets SIGINT first, which still yields a result; then its process tree is ended, since Claude Code runs shell commands in process groups of their own. bubblewrap passes no signal on, so the SIGINT goes to the program inside.

### What a worker may do

Fixed before the run, by `factory sync <factory> <product-repo>`:

| From the factory | To |
|---|---|
| `hooks`, factory-wide and per worker | `.factory/workers/<name>/settings.json`: hooks and permissions. A deny from any source stays |
| `workers/<name>/worker.md` | `.factory/workers/<name>/prompt.md`, and `worker.json` with version, model, tools and write rules |
| `mcpServers` | `.factory/workers/<name>/mcp.json` |
| Skills: the factory's, a worker's, and `x-skill-sources` at their commit | `.claude/skills/<name>/`. One that is only listed may never be opened, hence `x-required-skills` (profile §6) |
| The control room | `.claude/commands/` (`/factory`, `/gate`) and in `.claude/settings.json` its three hooks and a deny rule for every path the factory denies to all workers, so the control room can't change it either |

You commit what `sync` writes under `.claude/`, so every worktree has it, with its record `.claude/factory.json`: factory name and version, skill commits, the hash of every file, and its deny rules. So a fresh clone knows which files are `sync`'s; a rule the factory drops goes and a rule you wrote stays. A second record, `.factory/sync.lock`, stays on the machine: where the factory is, the Claude Code version, the hashes of the worker files. `run start` refuses files that don't match the records or are not committed, and no worker starts whose files don't match the run's copy.

- **Allow-list.** With `dontAsk`, a call that changes something and that no allow rule covers is denied. Read-only shell commands (`cat`, `git status`) need no rule, so only a worker without `Bash` has no shell. All allow rules are in the `--settings` file: Claude Code ignores a project file's in a folder nobody has trusted. Deny rules beat any allow, and an `Edit(path)` rule also covers Write.
- **Settings are validated** by `sync` and `factory validate`: a hook folder's `settings.json` may hold `hooks` and `permissions` only, in the shapes Claude Code expects. Claude Code silently ignores a settings file it finds invalid, and every deny rule with it.
- **Denied to every worker:** `factory run`, `queue`, `hook`, `orf` and `sync`, and `orf`; the git commands that always change something (`commit`, `push`, `checkout`, …); reading and writing `.factory/**`; writing `.claude/**`. Not `git branch`, `tag`, `remote` and `config`: a deny would take their read-only forms too, and `dontAsk` denies the rest.
- **Checked again at the quiet point.** The branch head must be where the runtime left it, and every changed path covered by a write rule of a stage that just ended. If not, those stages have failed and the worktree goes back to the last commit. Deny rules are best effort inside a shell; this check isn't. As in Claude Code, a path rule without a `/` matches at any depth, one with a `/` from the root. Under the add-on folder a run may only add proposed lessons of its own (profile §9).
- **Review log.** `factory review append <event>` is a worker's only way to it. The event is a file, `-` for stdin, or the JSON itself in single quotes, as a review worker may write no file and Claude Code always denies a here-document. The command walks up its parent processes to one the runtime started (by the worker's `pid` file, looking again for up to 300 ms) and takes the actor from there, so there is no token to read or pass on. Outside a worker it refuses. Under confinement it goes through the outbox (8). The folder of the running `factory` is first on the worker's `PATH`.
- **Deleting.** `factory work rm <path>…` deletes files that the worker's write rules cover: all of them or none, no folders. Every worker with a shell may use it and none may use `rm`; without it scratch files were committed.
- **Answers.** **Workers never answer questions or finish a run.** `run answer`, `close`, `drive`, `resume` and `again`, and `queue run`, refuse to run inside a worker's process tree, inside a run's confinement, or from a Claude Code tool call (`CLAUDECODE` is set there), whatever the deny rules say.
- **`Stop` hooks.** One that exits 2 keeps a worker going until its limit; it should let go when its input says `stop_hook_active`.

### The control room

0. `/factory-doctor` is `factory doctor` plus what takes reading: which frameworks a project uses, whether its own check catches a planted mistake of every kind in each part of it, and whether the agents have the knowledge for each framework. The user gets a few lines and the question whether to fix it; the work list for the agent that does goes to `docs/factory-doctor.md`, and for a stack the factory doesn't know the `x-stacks` entry, so that code checks it from then on. It names no language or tool.
1. `/factory <idea, file or ticket key>` puts it in the queue (3) and, when nobody works through that, shows the command for your terminal, `factory queue run`: a run must not end because a session does. **The chat is where a tracker comes in:** the session reads a ticket with the tool you gave it (a Jira connector) and adds its text as it is; the factory itself talks to no tracker. `/factory` alone shows `queue list`, `run status` and `run questions`. All three command files are closed to the model (`disable-model-invocation`), so workers don't see them as skills.
2. **No model polls.** `factory hook user-prompt` runs on every message you type, before the model sees it. It adds where each unfinished run is at a session's first message, and later every new event, at most 60 lines; while something waits, also how to ask it (point 5 below).
3. You answer with `factory run answer` in any terminal, or with `/gate <id> <answer> [notes]` or `/gate suggested` in the session. The hook records the answer, shows the outcome and blocks the message (exit 2), so no model turn runs; except after the last open answer, so that the session starts its watch again.
4. `factory hook pre-tool` denies a shell command that runs one of the commands under "Answers" or `factory hook`, and any file-tool write under `.factory/`. It reads command text, so it is best effort. It allows `factory watch`, `run status`, `run times` and `run questions` as plain words without a prompt, never for a worker; as an allow rule in the project's settings every worker would load it.
5. **A question reaches you in the session's own question box, and code records what you chose.** `/factory` starts `factory watch --until-waiting` in the background, which costs no tokens and wakes the session when it exits. The session then shows a gate's evidence and calls `AskUserQuestion` with an item's id as each question's text.
   - `pre-tool` rewrites the call to the question as recorded. A worker's question gets "Use the suggestion" when it has one, "Explain first" and "Not now"; a gate or escalation its own answers and, where four options allow it, "Not now", never a suggestion. It denies a call that already carries answers, mixes ids with other questions or names an item that isn't open, and points an item with more than four answers to `/gate`. A call without an id is Claude's own and passes.
   - `factory hook post-tool` records each answer as `/gate` would, when the question is still word for word the recorded one. Typed text answers a question; for a gate its first word is the answer and the rest the notes. "Not now", "Explain first", a cancelled box and a timeout record nothing. It tells Claude what was recorded and which `watch` to start next; after a box of Claude's own, that no run got an answer.
   - An unattended or cloud session ends a background command after 30 minutes unless given more, so `/factory` asks for the most it allows, two hours.
   - Seen on 2.1.354, interactive. Not checked: Claude Desktop.

The project's hooks run in workers too, and one that fails there blocks the worker's tool calls. There `user-prompt` is silent, and `pre-tool` denies the same commands and lets a worker edit only its own run's worktree.

**Nothing proves that a person answered:** Claude Code gives a hook nothing a model couldn't set itself. The rules above prevent an accident. For the rest every answer is recorded with its source, a terminal or a control-room session, and the pull request lists them, so an answer you didn't give shows before you merge.

## 5. Validate, doctor and init

`factory validate` loads the tree (2) and checks what `sync` would refuse in hook settings and models; exit 1 on an error. It notes what these tools don't run (8), and which of a worker's own skills it doesn't require and so may never open.

`factory doctor [<repo>] [--factory <dir>] [--offline] [--no-run]` and the confinement's options (8) checks what a product repo needs before its first run: pass, fail or skip per item, with what to do about a fail; exit 1 on any fail. The factory is the one the repo was synced with unless given, and says what to look for. In this order:

1. the synced files match the records and are committed;
2. Claude Code is a version the tools accept, and on a Mac it answers one small question confined and signed in as an agent is (`--offline` and `--no-run` skip that);
3. `factory` is on `PATH`;
4. every secret the factory or a worker that a run starts names is set (only names are printed);
5. every `run` check, `require` checks included, names a program that exists, and passes, in a clean copy of `HEAD` and in the confinement `run start` with the same options would give (`none` where bubblewrap is missing and no kind is given). So a build that cannot run confined fails here and not in a run, and nothing that only this checkout has decides, such as old build output or a file nobody committed. A command's program is its first word after the shell's own grammar. `--no-run` skips the running;
6. an analyser's program exists; it is not run, since it needs a run's hunks;
7. the gate (11.1);
8. every folder or file a worker's write rule names exists, unless git ignores it: such a folder is in no clone, and whoever writes there makes it;
9. with `x-addons`, the folder exists and has no break, read from the working tree;
10. with `x-documents`, every document that is always given is in `HEAD`, is text and is not too long;
11. every path the factory denies to all workers is denied in `.claude/settings.json` too;
12. and has an owner in `CODEOWNERS`;
13. the default branch is protected, by classic protection or rulesets: a required status check, and approvals dismissed on new commits. `--offline` skips it. A private repository on a plan without protection fails, with the two ways out;
14. `docs/adr/`, `GLOSSARY.md`, `docs/product-brief.md` and `AGENTS.md` are there, without a template line still to fill in;
15. a lock file next to every dependency manifest it knows (Gradle, npm, Cargo, Go, Python);
16. no secrets in the history (`gitleaks git`): file, line and rule, never the secret. Not installed is a fail;
17. isolation: always passes, and says which confinement a run started here would get.

`factory init [<repo>]` writes from templates what is missing: the four of item 14, `.github/CODEOWNERS` and, for a synced factory with `x-addons`, the add-on folder's `README.md`. In `CODEOWNERS` the protected paths and the add-ons are commented examples, as only a person knows the owner. It never overwrites. A Kotlin stack's own tools are not its job but that of `flock-kotlin-conventions`.

## 6. Viewer and GitHub export (in the ORF module)

Both read a folded log and a unified diff. Neither knows runs or factories.

### The page

`orf serve <log> [--diff <file>] [--tag <id>] [--port <n>] [--out <file>]` shows the change, ordered for reading. It listens on `127.0.0.1` only and renders again on every request, so a reload during a run shows what was added; `--out` writes a file and exits. The page is one HTML file without script or network, and read-only. Without `--diff` it lists the threads.

- **Top.** The diff and its own tags; each review with its verdict, a stale one marked; how many hunks each group has; the open blocking threads; every finding of the fold and the anchor check.
- **Hunks, in groups.** A thread belongs to the hunk that holds its `line` on its `side`. A **grade** is a current annotation with a value for `risk` (or `--tag`); a hunk's grade is the highest in it. The groups are the bands of the tag's definition, highest first, under the band's `meaning`; without a definition there is one group. Hunks nobody graded come second: unknown is not low. A value in no band comes last. In a group: highest value first, then the diff's order.
- **A hunk** shows each grade with who gave it, its reason and factors, its lines, and under them the threads. A closed thread is folded shut, with its status and reason.
- **Not on a hunk.** Threads on the whole diff or a file come before the hunks; orphaned ones and those whose anchor is not in the diff come last. An annotation of an earlier head is left out.

Every word on the page comes from the log, and the tool has no thresholds: a factory defines its tags in `x-tags`. `factory view [<run>] [--port <n>] [--out <file>]` shows a run's log and its diff, by the same code.

### GitHub

`orf github <log> --pr <n> [--dry-run] [--tag <id>] [--footer <text>]` posts the view on a pull request through `gh`, one way, by ORF's GitHub mapping. That says what goes where and how posting twice changes nothing. What this command adds:

- The pull request's head must be the diff's head; otherwise nothing is posted.
- The output names a stale review, which is not posted.
- The tool's own review, with the open threads of no review and the current annotations, lists the hunks by group as the page does.
- A request that fails stops the rest; running it again posts what is missing. `--dry-run` sends nothing.
- `--footer` ends everything it posts with the text, above ORF's hidden block, which must stay last. The runtime does not pass it.

## 7. Eval

`factory eval <factory> --base <ref> --head <ref> [--suite <slug>] [--runs <n>] [--task <slug>…] --repo <owner>/<name>=<path>… [--out <dir>] [--fresh]` and the confinement's options (8)

Is the factory at `head` worse than at `base` on its own benchmark suite (profile §8 `accept`, §11)? A ref is a commit of the factory repository, or `WORKTREE` for its files as they are. Suite and runs default to `x-learning.accept`; without it `--suite` is needed, `runs` is 3 and the rule `no-regression`. A lesson moves up to the factory on this report's verdict, or on a person's.

**Both versions run the same tasks:** the suite (named by its folder), its tasks and hidden tests are read from `head`. Both versions are validated before any trial, and so are the tasks: each needs one repository, given with `--repo`, that has its commit, and only `run` checks.

**A trial** (profile §11) goes like this:

1. The product is cloned from the local path at the task's commit, without a remote: nothing is fetched and a trial can't push.
2. The factory is synced into the clone and committed there. A run enters at the suite's stage and is driven until it is done, has failed or waits for a person.
3. For a run that is done, its branch is checked out, the hidden tests are copied in, and the task's checks run, confined as the run was.
4. The result is one JSON file: what the profile asks, the failed checks with their output, and the confinement.
5. The clone's untracked and ignored files are removed, except `.factory/`: disk runs out first.

**The ground is checked first.** Before a task's first trial its checks run once at its starting commit, without the hidden tests, in the trials' confinement. A failure is then the environment's or the task's, and the eval stops before it spends. A passing ground is kept while the task's file, commit, checks and confinement are the same. So a task's checks must be the product's own, which run the hidden tests once they are copied in.

**A trial that could not run is not a failed trial.** When the clone, the sync or the start fails, or the run is interrupted, the eval stops without a result, and the next call tries again. A run that ends `failed` is a result.

**Results are kept and reused** under `--out` (default `.factory/eval/`). A trial is identified by what a run reads of the factory (its tree without `benchmarks/` and the markdown files at its root), the task's file and hidden tests, the stage, the starting commit and its number, so two versions with the same tree share their trials. A result from another confinement is not reused but replaced. `--fresh` runs everything again. Trials run one at a time: each is already several workers and a build.

**The report** is `report.json` and `report.md`, also printed: per task and version the pass rate and the means of the other numbers; per version the findings (11.3); why trials did not pass; how many were reused; and the verdict. Exit 0 when the rule holds, 1 when it doesn't, 2 when the eval could not run.

For this the runtime can enter a run at a named stage and start it at a named commit; neither is a flag of `factory run`. A restart is every start of a stage after its first: a new round, a start after an interruption, a session resumed with answers.

**Not built:** suites that target a `worker` or `scopeMode: task`, and `configurations` (refused, exit 2); OFS scorers; running on every pull request to the factory, which is wiring of a CI runner.

## 8. What the tools do not do

What a run depends on is done or refused loudly; nothing is accepted silently.

**Isolation is not the specs' and not the factory's** (profile §18). A run executes on the machine where `factory run drive` is called, and that machine is the boundary to everything outside the run.

### Confinement

**The runtime confines every worker.** Deny rules and the write check stop a worker that follows its tools, not a build it runs: that could read your credentials and write the run's own files, answers included.

Every worker, analyser and `run` check starts through one function, `spawn_confined`, in the confinement the run was started with: `--isolation <kind> --cache <folder>… --writable <folder>… --private <folder>… --env <name>…`. Each option can also be set for the machine, as `FACTORY_ISOLATION`, `FACTORY_CACHES`, `FACTORY_WRITABLE`, `FACTORY_PRIVATE` and `FACTORY_ENV` (several with a `:` between them), since what a build needs is the same for every run there and `/factory` in a session gives none; an option on the command line replaces it. It is kept in the run's state and named in `result.md`. A run from before reads as `none`. Without the option a run gets what the machine has: nothing has to be installed for it. Three kinds:

- **`bwrap`**, on Linux. The whole process tree runs in it. `factory` carries bubblewrap (`crates/bubblewrap`, its sources unchanged) and uses that one where none is installed or the installed one has no overlays. `run start` tries it first. Where the system lets no sandbox be made it refuses with the reason; Ubuntu 24.04 wants an administrator to allow the program once, and the refusal has the command.
  - *Files.* The machine is read-only. Writable are the worktree without its `.claude/` and `.git`, a `/tmp` of its own, each `--writable` folder, and for a worker its outbox and `~/.claude/projects`, where Claude Code keeps sessions. The product's repository stays visible, also under `/tmp`, with its `.git` read-only: so a worker can't commit whatever its rules allow, nor plant a hook the driver's git would run.
  - *Network.* The factory's `networkPolicy` (OFS) decides. A worker's own replaces the factory's; checks and analysers have the factory's; without any, the network is the machine's. With one, a process has a network of its own with only itself in it, so not even a service on this machine answers, and `/run`, where Docker and others listen on a socket, is empty. Its one way out is a proxy on its own localhost, which the driver serves over a unix socket: it opens https connections to the `allowedHosts` and, for a worker, to the model's provider, and answers any other host with a 403 that says why. It sees names, not contents. A host's addresses are tried beside each other, IPv6 and IPv4 by turns, as many a server has an IPv6 address that leads nowhere. A refused host is recorded as a denial and shows in the check's log and `result.md`. The variables that point at the proxy are set for the process, for Gradle and Maven too.
  - *`--cache`* is for a build cache such as `~/.gradle`. Each process finds it as it is on the machine, and what it changes there is its own and gone when it ends (an overlay; bubblewrap 0.11). So no agent's build can change what a later one or you build with. It is needed next to a closed network: Gradle asks another build for a lock over localhost, which it can't reach there, so with the cache shared as `--writable` the second of two builds fails after a minute. What a run downloads is downloaded again by its next process, until you build once yourself.
  - *Credentials.* Empty where they exist: `~/.ssh`, `~/.aws`, `~/.config/gh`, `~/.config/gcloud`, `~/.azure`, `~/.gnupg`, `~/.docker`, `~/.kube`, `~/.netrc`, `~/.git-credentials` and `~/.npmrc`; for a check also `~/.claude` and `~/.claude.json`. A hidden file is an empty regular file, not `/dev/null`: bubblewrap's binds are `nodev`, so opening a device there fails.
  - *Environment.* A list, not the driver's: a base of paths, locale, proxy, certificate, Java and Gradle settings (`BASE_ENV` in `confine.rs`), what the launcher sets, and each `--env` name. A worker also gets Claude Code's sign-in variables (`ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_BASE_URL`, `CLAUDE_CODE_OAUTH_TOKEN`) and the secrets the factory names for it. `GH_TOKEN` and `GITHUB_TOKEN` are not on it. No value shows in `ps`. Without the variables Claude Code signs in from `~/.claude.json`, read-only (2.1.353).
  - *Processes.* The tree has its own process ids and ends with its start, so a build daemon does not outlive a stage. It has no capabilities and `/proc/sys` is read-only: root's capabilities let a confined process remount the machine writable, and root without them could still change kernel settings.
  - *`--private`* is an empty folder in every confined process, mounted after the others and gone when it ends. It is for the part of such a folder where daemons register: with `~/.gradle` alone and an open network a confined build found an idle daemon outside and ran there, unconfined. For Gradle that is `~/.gradle/daemon`, for the Kotlin compiler `~/.local/share/kotlin/daemon`. The tools know neither; you name them.
  - A folder given must exist. A private one that would hide a writable folder or the repository is refused.
- **`seatbelt`**, on a Mac: `sandbox-exec` with a profile, both part of macOS. What a worker and a check may do is as under `bwrap`, with these differences, since macOS mounts nothing and has no process ids or network of a sandbox's own:
  - *Files.* What `bwrap` empties is refused here, and so are the Keychain, cookies and the browsers' folders. `TMPDIR` is a folder of the process's own; `/tmp` can be read and not written.
  - *Sign-in.* The Keychain has every sign-in of a person, so it is closed to Claude Code too. A worker gets the driver's sign-in variables, or the token in `~/.config/factory/claude-token`, a file hidden in every confined process. Without either the driver takes Claude Code's own entry out of the Keychain, as `claude` itself does, and hands the worker the token in it that lasts a few hours; the part that renews the login never leaves the driver. It looks for each worker, and has `claude` renew a login that is nearly over. One that ends while a worker is busy counts as a provider that refuses: the run waits, goes on in the same session, and no round is lost. A Mac without a login: a drive refuses and says so.
  - *`--cache`* is a copy (a clone of the whole folder at once, so it takes a second and hardly any disk; it is removed in the background) that the build is pointed at with its own variable. So only `.gradle`, `.m2/repository`, `.npm` and `.cargo` can be one.
  - *`--private`* is empty in such a copy and refused elsewhere.
  - *Network.* With a `networkPolicy`, only the proxy and this machine's localhost can be reached. **So a service on localhost answers a confined process**; Gradle needs localhost, and the profile can't tell one port's owner from another. The registries of Gradle's and Kotlin's daemons are closed, so no daemon outside is found. A socket that is a file, Docker's or tmux's, is refused always.
  - *Services.* Only the system services on a list can be asked for anything, so nothing outside is made to do the work: no launchd, no AppleScript, no opening of an app.
  - *Processes.* The hidden `factory supervise-sandbox` runs the command and then ends whatever it left, also a daemon in a session of its own. It tries every process id; the profile lets a signal through to its own sandbox only, and it starts nothing where that doesn't hold. A build that kills it on purpose can leave a process behind, still in the sandbox.
  - *npm and Yarn.* A hidden file is refused and not empty, and Yarn stops on a `~/.npmrc` it sees above the worktree and may not open. So Node programs are started with `NODE_OPTIONS` that make that one file look empty; its content stays closed.
  - *Java.* `JAVA_TOOL_OPTIONS` is set, as a JVM on a Mac finds its temporary folder no other way; each JVM then prints a line about it.
- **The usual caches.** Given no `--cache`, `--writable` or `--private`, a run gets the cache of the build tool that the product has in its root (`gradlew`, `pom.xml`, `package.json`, `Cargo.toml`), where it exists, with the daemons' registries private.
- **`none`**: the process runs as you, with your environment and home; the other three options do nothing. It must be asked for: where the machine can't confine, `run start` without `--isolation none` refuses and says what to do.

**The review log is the driver's to write.** With a read-only `.git`, `factory review append` puts the event as a request in its start's outbox (`FACTORY_OUTBOX`) and waits. The driver appends it as that start's worker, whatever the request says, while it waits for the worker and once more before the stage's checks. So a build a worker runs can write as that worker and as nobody else. `factory work rm` takes run, stage and round from the environment, and the stage must be running in that round.

**What confinement does not do.** Without a `networkPolicy` a worker reaches the internet and the machine's own services. An allowed host can be sent something in a request, so list package registries and not places where anyone can write. The rest of a `--writable` folder is shared both ways, and the machine is readable apart from the hidden folders. Claude Code's own sign-in is within a worker's reach, since Claude Code runs inside; a check gets none. A kernel bug is not in its way.

Rejected:

- *Claude Code's own sandbox* (2.1.353). It confines a worker's shell commands and not the checks, leaves the product's `.git` writable, and without bubblewrap ran everything unconfined and exited 0. Inside bubblewrap it fails every command with exit 0. So it stays off, and `run start` under `bwrap`, a trial's too, refuses a product whose `.claude/settings.json` or `settings.local.json` sets `sandbox.enabled: true`.
- *A second Unix user.* Needs root on every machine, and hides no file the first user can read.
- *Making the log's storage writable for the worker.* git runs hooks and configured commands from a repository; the driver would run what a worker's build planted there.

### Refused, not run, not enforced

**Refused by `factory validate`:** a nested or imported scope, `blueprint.extends`; a harness other than `claude-code`; `reasoningLevel`; `onAsk: fail_run`; a hook source whose `repository` is not attached to the factory. The hook folder must also be in the factory's tree, as OFS can't say which attached repository holds the factory. `sync` refuses two skills of one name, a worker's and a shared one included: OFS gives the worker's precedence, and one `.claude/skills/` cannot.

**Validated, and not run:** automations, webhooks, scorers and runners. They are checked against their schemas and names, and `validate` says which of these a factory has.

**Read, and not enforced:** `secrets` (the doctor checks that they are set; nothing is injected, and under `bwrap` a worker gets only those named for it), `harness.auth` (Claude Code uses the credentials of the environment it is driven in), `networkPolicy` under `--isolation none`, and `requiredRepos` beyond its names.

**`strict` on a hook source:** `sync` writes `"onFailure": "block"` on each of its hook commands. Without it a hook that exits 1, is missing or times out lets the action through (seen on 2.1.353). A hook that exits 0 and prints something unreadable is no failure to Claude Code, so a strict hook must decide by its exit code. `onAsk: deny` is what `dontAsk` does.

**Not built:** a container or virtual machine per run, as another kind behind the same function. Apple calls `sandbox-exec` deprecated; it would take its place on a Mac.

## 9. Diff analysis before review (mostly not built)

The idea: one stage before the reviews leaves tags on every hunk of the diff, facts from programs and concerns and risk from a worker, and code gives each review stage its hunks. Item numbers are those of the full design, [docs/diff-analysis.md](docs/diff-analysis.md).

**Built:**

1. *Hunks as data.* One function, `UnifiedDiff::hunks` in `orf`, gives the hunks of a diff: path, line ranges per side, text. `everyHunk` and the analysers use it. A hunk of one head is the same as a hunk of another when its path and its lines are equal; the numbers in its header do not count.
2. *Analysers*, by the protocol of profile §13, and one that comes with the binary, `factory analyse coverage` (11.2).

And of the later items one:

8. *The handover line*, written by code when the run is published, under the worker's description, since a worker's own count left findings out: `Findings during the run: 5 raised, 5 fixed (UnifiedDiff.kt 3, Launcher.kt 2), 0 open`. A file is named by its path when another has the same name; findings closed without a fix are added when there are any.

**Not built, on hold:** the analysers `area`, `mechanical`, `size` and `churn` (rest of 2); carrying tags to the same hunk of a new head (3); a review stage's own hunks, `x-hunks` (4), with `unexamined` on the others (5); the check `every-hunk-reviewed` (6); the order of the review stages (7); numbers per worker and per file (9); `factory analyse` outside a run (10). The reasons and the rejected alternatives are in that file. When it goes into flock-factory is in that repository's `ROADMAP.md`.

## 10. Models from another provider (not built)

A plan. Which model does which job is the factory's; where a model is served is the machine's, like isolation, so OFS's `harness` needs no endpoint. A model is not a harness: DeepSeek serves the Anthropic Messages API and Claude Code can be pointed at an endpoint, so such a worker keeps `type: claude-code`, with its permissions, hooks, outbox and result as they are.

- In the factory: `harness: { type: claude-code, model: <id>, auth: { source: secret, secretName: <NAME> } }`. Pinned ids, no aliases such as `latest`: an alias changes under the eval.
- Where a run is started: `--provider <model pattern>=<base URL>`, kept in the run like `--isolation`. For a worker whose model matches, the launcher sets the endpoint and passes the worker's named secret as the key, to that worker only. `run start` refuses a worker whose `auth` names a secret and whose model has no provider there, and a provider for a model no worker has.
- In the eval: a suite's `configurations` are run, each as its own version of the factory with that harness, and compared as base and head are.

First one real worker there must show that `--json-schema` gives a `structured_output` (else it is read another way, or the model is refused), that tool calls, deny rules and hooks behave, and what a stage costs. Anthropic does not support Claude Code on other models, so each accepted version is tried again.

Another agent program (`codex`, `pi`) would be a second launcher with every worker's permissions and hooks in its format; only when a model that matters cannot be reached through Claude Code.

## 11. The gate before the reviewers

A finding that a checker could have raised is a reason to add the check, not to change a reviewer. Three things move such work to a checker: two are code, the third is a worker. The kinds of check and of catcher are the profile's (§12, §14).

### 1. Doctor item `gate`

The factory declares its stacks and what each one's check must contain (`x-stacks`); profile §12 says how the doctor runs and reports them. So a command may plant a violation and see the check fail, and these tools need not read a build file or know a build tool.

- The commands go through the check runner and the confinement of the doctor's other checks. The copy of `HEAD` is a worktree under `.factory/doctor/`, one for all of them, put back between two; ignored files stay, so they share the build's output.
- A kind the stack has no requirement for is printed as "not required by the factory", so a gap in the declaration shows.
- Without `x-stacks` the item passes and says that the factory declares none. `--no-run` skips the commands and says so.

### 2. Coverage of changed lines

`factory analyse coverage --jacoco <glob>… | --lcov <glob>…` is an analyser (profile §13), run behind the command that makes the product's report. A stage's `require` on its tag stops the run before a model is asked about the diff.

- On every hunk with added lines the report counts, it writes `untested`: the share of those lines no test ran, with the counts in `x_lines` and `x_uncovered` and the lines in the reason. On the diff it writes the same over all hunks, and 0 when the report counts no changed line. A line is covered when any of several reports ran it.
- What the report does not count makes no claim: tests, generated code, a target the tool cannot measure. A JaCoCo report names a package and a file name, which are matched to the end of a changed path; a file that fits two entries, or whose folder leaves out part of its package, gets no claim. The diff's `x_uncounted` says how many files got none.
- No report is a failed analyser.
- flock-factory requires `tagBelow: { id: untested, value: 0.5 }` with `onFail: build`: a hunk fails when no test ran half or more of its new lines. Its benchmark tasks must therefore start from commits whose build makes a report.

### 3. Which check could have caught it

Profile §14 (`x-classify`). In flock-factory the stage is `retro`, before `handover`.

- When the changes shown exceed 100,000 characters together, files without a finding are left out first, each named with the command that shows it.
- **Proposing is code.** The proposed checks are listed in the pull request under the handover line of 9.
- **Numbers.** The eval's report has the findings, the catchers and the checkable share per version, and the proposed checks, the most frequent first. With 10 or more classified findings and a share of 0.3 or more it says that the gate comes before the reviewers; with fewer than 10, that there are too few to tell. The verdict does not look at it. A kept result from before findings were counted is still used, and the report says how many.

### Rejected

- *The tools know what a linter is.* Every stack and every way to switch a tool off would be code here.
- *The gate declared by the product.* A product could leave a kind out and pass.
- *A file per stack in the factory.* One more kind of path to protect, for one line.
- *Requiring every kind of every stack.* A stack may have no architecture tool.
- *Checking the gate at `run start`.* It runs the build several times, and changes only with the product or the factory.
- *A coverage threshold in the product's build.* New code hides behind old, and the review log says nothing.
- *Failing on any line no test ran.* A defensive branch would send every change back, and the defects looked at sat on lines the tests ran.
- *One threshold over the whole diff.* One untested file hides behind a well-tested large one.
- *A stage of its own for coverage.* It would start a model to do nothing.
- *Classification after merge, by an automation.* Nothing fires one, and a trial never merges.
- *Classifying by keywords.* Whether a rule could have seen a defect is a judgment. A model may make it: it decides no edge and no check, and a person reads its reason.
- *The retro worker writes the rule.* Lint configuration and architecture tests are a person's in a product.
- *A new worker that judges the gate.* The doctor's item is code, and the retro worker exists.

## 12. The dashboard (`factory-ui`)

A program beside `factory`, which doesn't know it. It shows every product's queue and runs, and a run or a factory as a flow, from the files `factory` keeps, read with `runtime` and `profile`. How to start it and rebuild its page: [its README](crates/factory-ui/README.md).

- **It only looks.** No request changes anything; what a person can do is shown as the `factory` command to run. To see whether somebody works through a queue it tries the queue's lock, as `factory flow` does, at most every 4 seconds.
- **Only this machine.** It listens on `127.0.0.1`, answers only a `GET` with its own `Host`, and takes names of products and runs it found itself, never a path. The page loads nothing from elsewhere.
- **Texts of a run are untrusted**: shown as text, never as HTML. Command lines and session ids are left out. Tokens are masked by their known forms, which can miss one.
- **The page asks every 2 seconds** and gets an empty answer when nothing changed. A run is read again only when its files changed.
- **The built page is in the repository**, so that a build needs no Node.

## Technology

Rust, stable toolchain pinned in `rust-toolchain.toml`. JSON keeps key order and unknown `x_`/`x-` fields; YAML keeps line numbers for error messages; JSON Schema 2020-12 with bundled schemas, no network. Nothing specific to Kotlin lives in the tools.

## Decisions

Settled, with what was rejected:

- The runtime runs the loop. Rejected: subagents in one session, where the main agent had to cooperate to keep going and all workers shared one settings file.
- Commits at quiet points. Rejected: a commit per stage, since parallel stages share a worktree and no list says whose file is whose.
- One result shape for all stages. Rejected: a schema per stage, since a stage's `outputs` is prose in OFS.
- Skill sources are cached on the machine, by repository and commit (`$XDG_CACHE_HOME/flock-factory/skills`, else `~/.cache/flock-factory/skills`), not in the product's repository.

Open, not built:

- Remote gates: answering from Slack or a phone without a Claude session, by MCP and REST layers over `run questions` and `run answer`.
- Auto-merge, as factory configuration.
- A background service (launchd, systemd) instead of a terminal, for unattended runs.

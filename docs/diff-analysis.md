# Diff analysis before review

The design behind section 9 of [DESIGN.md](../DESIGN.md), moved here as it was written. It is on hold and not built, except items 1 and 8 and part of item 2, which DESIGN.md describes. "Section 7" and the like are sections of DESIGN.md.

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

1. *Hunks as data*: built, see DESIGN.md section 9.
2. *Analysers* (built 2026-12-21: the protocol, profile §13, and `coverage`; the other generic ones are not). A command the factory declares (`x-analysers`): it gets the hunks as JSON on standard input and answers tags per hunk. The runtime checks that it used only the tag ids it declared and writes them, one annotation per hunk, as an actor without a model named after the analyser. The generic ones are commands of this binary (`factory analyse area|mechanical|size|churn|coverage`; coverage reads a JaCoCo or LCOV report); a stack can add its own. At every start of a stage with `x-analyse`, its analysers run on every hunk before the worker starts. They cost no model, so facts are always those of the current head.
3. *Carrying.* A tag counts for one head (ORF), so after a fix nothing of the earlier analysis counts. Before the worker starts, for each hunk that is the same as a hunk of an earlier head, the runtime writes that worker's concerns and `risk` again for the current head, as itself, with whose they were and from which head in `x_carried_from`. The worker is given only the hunks left, each with its facts. So a round asks the model about what changed and nothing else; in the SR-2b run the grader regraded 26 hunks in 31 turns after a fix to three files.
4. *A stage's hunks.* At each start of a stage with `x-hunks`: the hunks its selector holds for, from the tags that count now. Those that are the same as when this stage's worker last reviewed them are listed as seen; the others are its work, each with path, lines, tags and reasons, and the diff of those hunks only. Its own open threads come with it. A stage with nothing to work on and no open thread of its own is not started, and counts as finished.
5. *What a reviewer was not given is in the log.* When the review of a stage with `x-hunks` is recorded, the runtime adds the core tag `unexamined`, by that worker and with the reason (`given to review-full`), on every hunk of the diff that was not the stage's. Any ORF reader then shows that review as covering its hunks and not the diff.
6. *Coverage*, a check: `{ orf: every-hunk-reviewed }`. Every hunk of the current diff was examined in the text it has now: there is a review, of this head or an earlier one, whose author had no `unexamined` on that hunk, at a head where the hunk was the same. The failure names the hunks. It proves that no hunk was skipped, without a second review of what did not change.
7. *Order.* Review stages run one after another, each to the next, and the last one branches on open blocking findings as `review-full` does now. A reviewer that runs the product shares the worktree and the build folder with the others.
8. *The handover line*: built, see DESIGN.md section 9.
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

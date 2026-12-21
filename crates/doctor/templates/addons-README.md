# Add-ons

Text this product adds to the factory's prompts (Open Factory Profile §9). The runtime gives
them to the workers at every stage start; a worker never loads one itself.

The places, from broad to narrow:

- `roles/<workerRole>/`: every worker with that role
- `workers/<worker>/`: that worker, in every stage it runs
- `stages/<stage>/`: that stage only

One add-on per file, named `<kind>-<number>-<name>.md`, with a header and then one short
instruction and one or two sentences of why. The kinds:

- `lesson`: learned from a run; a worker proposes it in the run's pull request
- `guide`: standing guidance a person writes
- `example`: something to show, not to obey

Only files with `status: accepted` are loaded. A person accepts a lesson by changing its
`status` from `proposed` to `accepted`; merging the pull request doesn't. A retired add-on keeps
its file, so its number is never used again. `factory doctor` checks this folder.

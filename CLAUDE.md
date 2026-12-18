# Working in flock-factory-tools

- Start from `DESIGN.md`. Build one milestone at a time, in its order; a milestone is done when its "Done when" holds.
- Tests first. The spec examples (ORF `examples/`, the flock-factory tree) are the first fixtures.
- The specs are the contract: OFS v0.2.0, Open Factory Profile 0.1, ORF 0.1. If something can't be implemented as specified, stop and propose a spec change instead of working around it.
- Code owns the flow: never let a model decide a check, a gate, a round limit or a shortcut.
- Rust, one Cargo workspace. One crate per component plus `cli`. No scripts outside the build.
- Keep docs short. Comments explain why, never what.

//! Open Factory Spec v0.2.0 with Open Factory Profile 0.1: load a factory tree and check what a
//! run depends on (milestone M2, the thin loader).

pub mod addons;
mod codeowners;
mod load;
mod model;
mod pattern;
pub mod rule;
mod schema;
mod yaml;

pub use addons::{Addon, Break};
pub use codeowners::{CODEOWNERS, owns};
pub use load::load;
pub use model::{
    Accept, AcceptRule, Analyse, Analyser, Band, Blueprint, Catcher, Check, Checker, Document,
    Edge, Edges, Factory, Gate, Given, Harness, HiddenTests, HookDir, Kind, Limits, Loaded, NotRun,
    RepoRef, Requirement, Stack, Stage, StageCheck, Suite, SuiteTarget, TagDefinition, Target,
    Task, Tickets, When, Worker,
};
pub use pattern::{literal_path, matches};
pub use rule::{Diagnostic, Rule, Severity};

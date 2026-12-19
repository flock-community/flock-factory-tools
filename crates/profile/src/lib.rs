//! Open Factory Spec v0.2.0 with Open Factory Profile 0.1: load a factory tree and check what a
//! run depends on (milestone M2, the thin loader).

mod load;
mod model;
pub mod rule;
mod schema;
mod yaml;

pub use load::load;
pub use model::{
    Band, Blueprint, Check, Edge, Edges, Factory, Gate, Harness, HookDir, Loaded, Stage,
    StageCheck, TagDefinition, Target, When, Worker,
};
pub use rule::{Diagnostic, Rule, Severity};

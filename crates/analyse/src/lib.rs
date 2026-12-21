//! The analysers the tools bring themselves (Open Factory Profile §13): each reads the hunks of
//! a run's diff on stdin and prints ORF tags. They know report formats, never a build tool.
//!
//! A crate of its own: a run starts them as programs like any other analyser, so neither the
//! runtime nor its dependencies need to know them.

mod coverage;
mod hunks;
mod report;

pub use coverage::coverage;
pub use report::Format;

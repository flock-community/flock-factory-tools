//! A local dashboard over the files that `factory` keeps: every product's queue and runs, and the
//! factory spec as a flow. It only reads; `factory` does not know it.

mod board;
mod discover;
mod graph;
pub mod http;
mod pages;
mod rounds;
mod words;

pub use board::Board;
pub use discover::{Product, Roots};

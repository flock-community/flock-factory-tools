//! Open Review Format 0.1: fold, validate and append review event logs.

pub mod append;
pub mod check;
pub mod diff;
pub mod event;
pub mod fold;
pub mod github;
pub mod page;
mod reading;
pub mod refstore;
pub mod rule;
pub mod schema;
pub mod view;

pub use append::{AppendError, Appended, append, check_append};
pub use check::{Failure, has_tag, no_open_blocking, tag_below};
pub use diff::{
    DiffFile, Hunk, HunkLine, LineKind, UnifiedDiff, check_anchors, parse_unified_diff,
};
pub use event::{instant, parse_log, same_json};
pub use fold::{FoldOptions, Folded, State, fold, fold_state, to_pretty};
pub use github::{Export, OnGitHub, Request, github_export, hidden_block, inline_comment_ids};
pub use page::{DEFAULT_TAG, render_incomplete, render_page};
pub use reading::is_grade;
pub use refstore::{RefError, RefLog, Snapshot};
pub use rule::{Diagnostic, Rule, Severity};
pub use schema::{validate_event_schema, validate_view_schema};
pub use view::validate_view;

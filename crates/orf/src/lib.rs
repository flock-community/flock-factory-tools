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
pub use check::{Failure, HunkFailure, every_hunk, has_tag, no_open_blocking, tag_below};
pub use diff::{
    DiffFile, Hunk, HunkAt, HunkLine, LineKind, UnifiedDiff, check_anchors, parse_unified_diff,
};
pub use event::{
    Instant, MAX_EVENT_LEVELS, MAX_EXPONENT, MAX_VIEW_LEVELS, actor_id, check_event, instant,
    one_form, parse_event, parse_log, same_json, whole_number,
};
pub use fold::{Folded, State, fold, fold_sources, fold_state, to_pretty};
pub use github::{Export, OnGitHub, Request, github_export, hidden_block, inline_comment_ids};
pub use page::{DEFAULT_TAG, render_incomplete, render_page};
pub use reading::{
    Derived, ReviewState, RootKind, RootState, TagState, derive, is_annotation, is_current,
    is_grade, is_open, is_stale,
};
pub use refstore::{RefError, RefLog, Snapshot};
pub use rule::{Diagnostic, Rule, Severity};
pub use schema::{validate_event_schema, validate_view_schema};
pub use view::{CORE_TAGS, core_tag_meaning, validate_view};

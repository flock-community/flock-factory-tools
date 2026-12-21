//! One test per `Rule`: the exhaustive match below makes a missing case a compile error.

mod diff;
mod fold;
mod view;
mod writer;

use orf::{Diagnostic, Rule, Severity};

fn diagnostics_for(rule: Rule) -> Vec<Diagnostic> {
    match rule {
        Rule::ViewSchema => view::view_schema(),
        Rule::DuplicateReviewId => view::duplicate_review_id(),
        Rule::DuplicateCommentId => view::duplicate_comment_id(),
        Rule::ReplyToMissing => view::reply_to_missing(),
        Rule::ReviewIdMissing => view::review_id_missing(),
        Rule::ReplyToCycle => view::reply_to_cycle(),
        Rule::RootOnlyFieldOnReply => view::root_only_field_on_reply(),
        Rule::ThreadFieldOnAnnotation => view::thread_field_on_annotation(),
        Rule::ReplyToAnnotation => view::reply_to_annotation(),
        Rule::StartLineAfterLine => view::start_line_after_line(),
        Rule::SuggestionWithoutLine => view::suggestion_without_line(),
        Rule::TagDefinedTwice => view::tag_defined_twice(),
        Rule::BandMinNotBelowMax => view::band_min_not_below_max(),
        Rule::BandsUnsorted => view::bands_unsorted(),
        Rule::BandsOverlap => view::bands_overlap(),
        Rule::TagAppliedTwice => view::tag_applied_twice(),
        Rule::StaleReview => view::stale_review(),
        Rule::WontfixWithoutReason => view::wontfix_without_reason(),
        Rule::BandGap => view::band_gap(),
        Rule::TagUndefined => view::tag_undefined(),
        Rule::TagNotNamespacedOrCore => view::tag_not_namespaced_or_core(),
        Rule::PathNotInDiff => diff::path_not_in_diff(),
        Rule::LineNotInFile => diff::line_not_in_file(),
        Rule::SelectedTextMismatch => diff::selected_text_mismatch(),
        Rule::InvalidJson => fold::invalid_json(),
        Rule::EventSchema => fold::event_schema(),
        Rule::ByNotActor => fold::by_not_actor(),
        Rule::EidReused => fold::eid_reused(),
        Rule::TargetNeverAppeared => fold::target_never_appeared(),
        Rule::StatusOnReply => fold::status_on_reply(),
        Rule::AnchorOnReply => fold::anchor_on_reply(),
        Rule::TargetMissing => writer::target_missing(),
        Rule::TagRedefined => writer::tag_redefined(),
        Rule::CloseNotAllowed => writer::close_not_allowed(),
    }
}

/// Error rules: the errors are exactly this rule. Warning rules: no errors, and this rule is reported.
fn assert_case(rule: Rule) {
    let diagnostics = diagnostics_for(rule);
    match rule.severity() {
        Severity::Error => {
            let errors: Vec<Rule> = diagnostics
                .iter()
                .filter(|d| d.severity() == Severity::Error)
                .map(|d| d.rule)
                .collect();
            assert!(!errors.is_empty(), "{}: no error reported", rule.code());
            assert!(
                errors.iter().all(|r| *r == rule),
                "{}: unexpected errors {:?}",
                rule.code(),
                diagnostics
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
            );
        }
        Severity::Warning => {
            assert!(
                diagnostics
                    .iter()
                    .all(|d| d.severity() == Severity::Warning),
                "{}: unexpected errors {:?}",
                rule.code(),
                diagnostics
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
            );
            assert!(
                diagnostics.iter().any(|d| d.rule == rule),
                "{}: warning not reported",
                rule.code()
            );
        }
    }
}

macro_rules! rule_tests {
    ($($name:ident => $rule:ident),+ $(,)?) => {
        $( #[test] fn $name() { assert_case(Rule::$rule); } )+
    };
}

rule_tests! {
    view_schema => ViewSchema,
    duplicate_review_id => DuplicateReviewId,
    duplicate_comment_id => DuplicateCommentId,
    reply_to_missing => ReplyToMissing,
    review_id_missing => ReviewIdMissing,
    reply_to_cycle => ReplyToCycle,
    root_only_field_on_reply => RootOnlyFieldOnReply,
    thread_field_on_annotation => ThreadFieldOnAnnotation,
    reply_to_annotation => ReplyToAnnotation,
    start_line_after_line => StartLineAfterLine,
    suggestion_without_line => SuggestionWithoutLine,
    tag_defined_twice => TagDefinedTwice,
    band_min_not_below_max => BandMinNotBelowMax,
    bands_unsorted => BandsUnsorted,
    bands_overlap => BandsOverlap,
    tag_applied_twice => TagAppliedTwice,
    stale_review => StaleReview,
    wontfix_without_reason => WontfixWithoutReason,
    band_gap => BandGap,
    tag_undefined => TagUndefined,
    tag_not_namespaced_or_core => TagNotNamespacedOrCore,
    path_not_in_diff => PathNotInDiff,
    line_not_in_file => LineNotInFile,
    selected_text_mismatch => SelectedTextMismatch,
    invalid_json => InvalidJson,
    event_schema => EventSchema,
    by_not_actor => ByNotActor,
    eid_reused => EidReused,
    target_never_appeared => TargetNeverAppeared,
    status_on_reply => StatusOnReply,
    anchor_on_reply => AnchorOnReply,
    target_missing => TargetMissing,
    tag_redefined => TagRedefined,
    close_not_allowed => CloseNotAllowed,
}

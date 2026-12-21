//! Rules, severities and diagnostics: the single vocabulary every ORF check reports in.

use std::fmt;

/// How serious a [`Rule`] violation is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    /// The view or log is invalid.
    Error,
    /// Valid, but suspicious.
    Warning,
}

impl Severity {
    /// Lower-case label used in rendered diagnostics.
    pub fn label(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
        }
    }
}

// One table defines the enum, `ALL`, `code` and `severity`, so a variant cannot go missing.
macro_rules! rules {
    ($($variant:ident => $code:literal, $severity:ident;)+) => {
        /// Every rule ORF can report, in specification order.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Rule {
            $(
                #[doc = concat!("`", $code, "`")]
                $variant,
            )+
        }

        impl Rule {
            /// All rules, in declaration order.
            pub const ALL: &'static [Rule] = &[$(Rule::$variant),+];

            /// Stable kebab-case code used in rendered diagnostics.
            pub fn code(self) -> &'static str {
                match self { $(Rule::$variant => $code),+ }
            }

            /// Whether violating this rule is an error or a warning.
            pub fn severity(self) -> Severity {
                match self { $(Rule::$variant => Severity::$severity),+ }
            }
        }
    };
}

rules! {
    ViewSchema => "view-schema", Error;
    DuplicateReviewId => "duplicate-review-id", Error;
    DuplicateCommentId => "duplicate-comment-id", Error;
    ReplyToMissing => "reply-to-missing", Error;
    ReviewIdMissing => "review-id-missing", Error;
    ReplyToCycle => "reply-to-cycle", Error;
    RootOnlyFieldOnReply => "root-only-field-on-reply", Error;
    ThreadFieldOnAnnotation => "thread-field-on-annotation", Error;
    ReplyToAnnotation => "reply-to-annotation", Error;
    StartLineAfterLine => "start-line-after-line", Error;
    SuggestionWithoutLine => "suggestion-without-line", Error;
    TagDefinedTwice => "tag-defined-twice", Error;
    BandMinNotBelowMax => "band-min-not-below-max", Error;
    BandsUnsorted => "bands-unsorted", Error;
    BandsOverlap => "bands-overlap", Error;
    TagAppliedTwice => "tag-applied-twice", Error;
    StaleReview => "stale-review", Warning;
    WontfixWithoutReason => "wontfix-without-reason", Warning;
    BandGap => "band-gap", Warning;
    TagUndefined => "tag-undefined", Warning;
    TagNotNamespacedOrCore => "tag-not-namespaced-or-core", Warning;
    PathNotInDiff => "path-not-in-diff", Error;
    LineNotInFile => "line-not-in-file", Error;
    SelectedTextMismatch => "selected-text-mismatch", Error;
    InvalidJson => "invalid-json", Error;
    EventSchema => "event-schema", Error;
    ByNotActor => "by-not-actor", Error;
    EidReused => "eid-reused", Error;
    TargetNeverAppeared => "target-never-appeared", Error;
    StatusOnReply => "status-on-reply", Error;
    AnchorOnReply => "anchor-on-reply", Error;
    TargetMissing => "target-missing", Error;
    TagRedefined => "tag-redefined", Error;
    CloseNotAllowed => "close-not-allowed", Error;
}

/// One finding: which rule, where, and a one-sentence explanation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    /// The violated rule.
    pub rule: Rule,
    /// JSON pointer into the view (`/comments/3/line`), or `event <eid>` / `line <n>` for log problems.
    pub at: String,
    /// One sentence naming the ids involved.
    pub message: String,
}

impl Diagnostic {
    /// Severity of the rule this diagnostic reports.
    pub fn severity(&self) -> Severity {
        self.rule.severity()
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}[{}] {}: {}",
            self.severity().label(),
            self.rule.code(),
            self.at,
            self.message
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn codes_are_unique_and_kebab_case() {
        let mut seen = HashSet::new();
        for rule in Rule::ALL {
            let code = rule.code();
            assert!(seen.insert(code), "duplicate code {code}");
            assert!(
                !code.is_empty()
                    && !code.starts_with('-')
                    && !code.ends_with('-')
                    && !code.contains("--")
                    && code.chars().all(|c| c.is_ascii_lowercase() || c == '-'),
                "{code} is not kebab-case"
            );
        }
    }

    #[test]
    fn exactly_the_five_view_warnings_are_warnings() {
        let warnings: Vec<_> = Rule::ALL
            .iter()
            .filter(|r| r.severity() == Severity::Warning)
            .copied()
            .collect();
        assert_eq!(
            warnings,
            [
                Rule::StaleReview,
                Rule::WontfixWithoutReason,
                Rule::BandGap,
                Rule::TagUndefined,
                Rule::TagNotNamespacedOrCore
            ]
        );
    }

    #[test]
    fn diagnostic_renders_severity_code_location_message() {
        let d = Diagnostic {
            rule: Rule::DuplicateCommentId,
            at: "/comments/3".into(),
            message: "message".into(),
        };
        assert_eq!(
            d.to_string(),
            "error[duplicate-comment-id] /comments/3: message"
        );
        let w = Diagnostic {
            rule: Rule::StaleReview,
            at: "/".into(),
            message: "m".into(),
        };
        assert_eq!(w.to_string(), "warning[stale-review] /: m");
    }
}

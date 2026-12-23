//! The two ORF JSON schemas, embedded and compiled once, validating offline.

use std::sync::OnceLock;

use jsonschema::{Draft, Registry, Validator};
use serde_json::Value;

use crate::event::{MAX_VIEW_LEVELS, levels, too_deep};
use crate::rule::{Diagnostic, Rule};

const VIEW_ID: &str = "urn:open-review-format:0.1";
const VIEW_SCHEMA: &str =
    include_str!("../spec/open-review-format/schema/open-review-format-0.1.schema.json");
const EVENT_SCHEMA: &str =
    include_str!("../spec/open-review-format/schema/open-review-format-events-0.1.schema.json");

struct Validators {
    view: Validator,
    event: Validator,
}

fn validators() -> &'static Validators {
    static CELL: OnceLock<Validators> = OnceLock::new();
    CELL.get_or_init(|| {
        let view: Value = serde_json::from_str(VIEW_SCHEMA).expect("embedded view schema is JSON");
        let event: Value =
            serde_json::from_str(EVENT_SCHEMA).expect("embedded event schema is JSON");
        // The event schema refs the view schema by URN; registering it keeps resolution offline.
        let registry = Registry::new()
            .add(VIEW_ID, view.clone())
            .expect("view schema registers")
            .prepare()
            .expect("registry prepares");
        let build = |schema: &Value| {
            jsonschema::options()
                .with_draft(Draft::Draft202012)
                .with_registry(&registry)
                .should_validate_formats(true)
                .build(schema)
                .expect("embedded schema compiles")
        };
        Validators {
            view: build(&view),
            event: build(&event),
        }
    })
}

fn run(validator: &Validator, rule: Rule, instance: &Value) -> Vec<Diagnostic> {
    validator
        .iter_errors(instance)
        .map(|e| {
            let path = e.instance_path().as_str();
            Diagnostic {
                rule,
                at: if path.is_empty() {
                    "/".into()
                } else {
                    path.to_string()
                },
                message: format!("schema keyword `{}` failed: {e}", e.kind().keyword()),
            }
        })
        .collect()
}

/// Validate a review view against the ORF view schema, and against how deep a view may be nested,
/// which JSON Schema cannot say.
pub fn validate_view_schema(view: &Value) -> Vec<Diagnostic> {
    if levels(view) > MAX_VIEW_LEVELS {
        return vec![Diagnostic {
            rule: Rule::ViewSchema,
            at: "the view".to_string(),
            message: too_deep(MAX_VIEW_LEVELS),
        }];
    }
    run(&validators().view, Rule::ViewSchema, view)
}

/// Validate one log event against the ORF event schema.
pub fn validate_event_schema(event: &Value) -> Vec<Diagnostic> {
    run(&validators().event, Rule::EventSchema, event)
}

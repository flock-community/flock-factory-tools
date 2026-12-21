//! The profile's schemas and the OFS schemas they refer to, embedded and resolved offline.

use std::sync::OnceLock;

use jsonschema::error::ValidationErrorKind;
use jsonschema::{Draft, Registry, Retrieve, Uri, ValidationError, Validator};
use serde_json::Value;

use crate::yaml::escape;

/// The commit the profile schemas `$ref` OFS at; the vendored OFS copy is taken from it.
const OFS_BASE: &str = "https://raw.githubusercontent.com/warpdotdev/open-factory-spec/b1eb020dfc8de1c475c6bfdc8d2a9b6274370785/schemas/";
/// The profile schemas' own `$id` base. It names `main`, not a commit; the vendored copy is the pin.
const PROFILE_BASE: &str =
    "https://raw.githubusercontent.com/flock-community/open-factory-profile/main/schema/";

const OFS: [(&str, &str); 9] = [
    (
        "factory.schema.json",
        include_str!("../spec/open-factory-spec/schemas/factory.schema.json"),
    ),
    (
        "worker.schema.json",
        include_str!("../spec/open-factory-spec/schemas/worker.schema.json"),
    ),
    (
        "common.schema.json",
        include_str!("../spec/open-factory-spec/schemas/common.schema.json"),
    ),
    (
        "benchmark-task.schema.json",
        include_str!("../spec/open-factory-spec/schemas/benchmark-task.schema.json"),
    ),
    (
        "benchmark-suite.schema.json",
        include_str!("../spec/open-factory-spec/schemas/benchmark-suite.schema.json"),
    ),
    (
        "automation.schema.json",
        include_str!("../spec/open-factory-spec/schemas/automation.schema.json"),
    ),
    (
        "runner.schema.json",
        include_str!("../spec/open-factory-spec/schemas/runner.schema.json"),
    ),
    (
        "webhook.schema.json",
        include_str!("../spec/open-factory-spec/schemas/webhook.schema.json"),
    ),
    (
        "scorer.schema.json",
        include_str!("../spec/open-factory-spec/schemas/scorer.schema.json"),
    ),
];

const PROFILE_KEYS: &str =
    include_str!("../spec/open-factory-profile/schema/open-factory-profile-0.1.schema.json");
const PROFILE_FACTORY: &str =
    include_str!("../spec/open-factory-profile/schema/factory.schema.json");
const PROFILE_WORKER: &str = include_str!("../spec/open-factory-profile/schema/worker.schema.json");
const PROFILE_TASK: &str =
    include_str!("../spec/open-factory-profile/schema/benchmark-task.schema.json");
const PROFILE_SKILL: &str = include_str!("../spec/open-factory-profile/schema/skill.schema.json");
const PROFILE_ADDON: &str = include_str!("../spec/open-factory-profile/schema/addon.schema.json");

/// One schema failure: where in the instance, and what failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SchemaError {
    pub pointer: String,
    pub message: String,
}

/// Refuses every retrieval, so a `$ref` outside the bundle fails the build instead of fetching.
struct Offline;

impl Retrieve for Offline {
    fn retrieve(
        &self,
        uri: &Uri<String>,
    ) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
        Err(format!(
            "{} is not bundled and the loader never fetches",
            uri.as_str()
        )
        .into())
    }
}

fn json(text: &str) -> Value {
    serde_json::from_str(text).expect("embedded schema is JSON")
}

fn registry() -> &'static Registry<'static> {
    static CELL: OnceLock<Registry<'static>> = OnceLock::new();
    CELL.get_or_init(|| {
        let mut resources: Vec<(String, Value)> = OFS
            .iter()
            .map(|(name, text)| (format!("{OFS_BASE}{name}"), json(text)))
            .collect();
        for (name, text) in [
            ("open-factory-profile-0.1.schema.json", PROFILE_KEYS),
            ("factory.schema.json", PROFILE_FACTORY),
            ("worker.schema.json", PROFILE_WORKER),
            ("benchmark-task.schema.json", PROFILE_TASK),
            ("skill.schema.json", PROFILE_SKILL),
            ("addon.schema.json", PROFILE_ADDON),
        ] {
            resources.push((format!("{PROFILE_BASE}{name}"), json(text)));
        }
        Registry::new()
            .retriever(Offline)
            .extend(resources)
            .expect("bundled schemas register")
            .prepare()
            .expect("bundled schemas resolve offline")
    })
}

/// Compile `schema` against the bundle with no way to reach the network.
pub(crate) fn compile(schema: &Value) -> Result<Validator, String> {
    jsonschema::options()
        .with_draft(Draft::Draft202012)
        .with_registry(registry())
        .with_retriever(Offline)
        .should_validate_formats(true)
        .build(schema)
        .map_err(|e| e.to_string())
}

struct Validators {
    factory: Validator,
    worker: Validator,
    task: Validator,
    suite: Validator,
    automation: Validator,
    runner: Validator,
    webhook: Validator,
    scorer: Validator,
    skill: Validator,
    lesson: Validator,
    standing: Validator,
}

fn validators() -> &'static Validators {
    static CELL: OnceLock<Validators> = OnceLock::new();
    CELL.get_or_init(|| Validators {
        factory: compile(&json(PROFILE_FACTORY)).expect("factory schema compiles"),
        worker: compile(&json(PROFILE_WORKER)).expect("worker schema compiles"),
        task: compile(&json(PROFILE_TASK)).expect("benchmark task schema compiles"),
        suite: ofs("benchmark-suite"),
        automation: ofs("automation"),
        runner: ofs("runner"),
        webhook: ofs("webhook"),
        scorer: ofs("scorer"),
        skill: compile(&json(PROFILE_SKILL)).expect("skill schema compiles"),
        lesson: compile(&addon_def("lesson")).expect("lesson header schema compiles"),
        standing: compile(&addon_def("standing")).expect("guide header schema compiles"),
    })
}

/// An OFS schema used as it is: the profile adds no keys to these files.
fn ofs(name: &str) -> Validator {
    compile(&serde_json::json!({ "$ref": format!("{OFS_BASE}{name}.schema.json") }))
        .unwrap_or_else(|e| panic!("OFS {name} schema compiles: {e}"))
}

/// The add-on schema's `oneOf` can't tell a lesson from a guide; the file name can, so each
/// header is held to its own `$defs` entry.
fn addon_def(name: &str) -> Value {
    serde_json::json!({ "$ref": format!("{PROFILE_BASE}addon.schema.json#/$defs/{name}") })
}

/// Validate `factory.yaml` against the profile's factory schema.
pub(crate) fn validate_factory(document: &Value) -> Vec<SchemaError> {
    run(&validators().factory, document)
}

/// Validate a worker's frontmatter against the profile's worker schema.
pub(crate) fn validate_worker(frontmatter: &Value) -> Vec<SchemaError> {
    run(&validators().worker, frontmatter)
}

/// Validate a benchmark task file against the profile's benchmark-task schema.
pub(crate) fn validate_task(task: &Value) -> Vec<SchemaError> {
    run(&validators().task, task)
}

/// Validate a `suite.yaml` against OFS's suite schema; the profile adds no suite keys.
pub(crate) fn validate_suite(suite: &Value) -> Vec<SchemaError> {
    run(&validators().suite, suite)
}

/// Validate an `automation.md` frontmatter against OFS's automation schema.
pub(crate) fn validate_automation(frontmatter: &Value) -> Vec<SchemaError> {
    run(&validators().automation, frontmatter)
}

/// Validate a `runners/<name>.yaml` against OFS's runner schema.
pub(crate) fn validate_runner(runner: &Value) -> Vec<SchemaError> {
    run(&validators().runner, runner)
}

/// Validate a `webhooks/<name>.yaml` against OFS's webhook schema.
pub(crate) fn validate_webhook(webhook: &Value) -> Vec<SchemaError> {
    run(&validators().webhook, webhook)
}

/// Validate a `scorer.md` frontmatter against OFS's scorer schema.
pub(crate) fn validate_scorer(frontmatter: &Value) -> Vec<SchemaError> {
    run(&validators().scorer, frontmatter)
}

/// Validate a `SKILL.md` frontmatter against the profile's skill schema.
pub(crate) fn validate_skill(frontmatter: &Value) -> Vec<SchemaError> {
    run(&validators().skill, frontmatter)
}

/// Validate an add-on's header: a lesson's, or a guide's or an example's (`standing`).
pub(crate) fn validate_addon(header: &Value, lesson: bool) -> Vec<SchemaError> {
    let validators = validators();
    run(
        if lesson {
            &validators.lesson
        } else {
            &validators.standing
        },
        header,
    )
}

fn run(validator: &Validator, instance: &Value) -> Vec<SchemaError> {
    validator.iter_errors(instance).map(|e| error(&e)).collect()
}

fn error(e: &ValidationError<'_>) -> SchemaError {
    let at = e.instance_path().as_str().to_string();
    // Point at the offending key itself, so its line is the one reported.
    let (pointer, message) = match e.kind() {
        ValidationErrorKind::PropertyNames { error } => {
            let key = error.instance().as_str().unwrap_or_default().to_string();
            (
                format!("{at}/{}", escape(&key)),
                format!("key `{key}` is not allowed here"),
            )
        }
        ValidationErrorKind::AdditionalProperties { unexpected } if unexpected.len() == 1 => (
            format!("{at}/{}", escape(&unexpected[0])),
            format!("key `{}` is not allowed here", unexpected[0]),
        ),
        _ => (at, e.masked().to_string()),
    };
    SchemaError {
        pointer,
        message: format!("schema keyword `{}`: {message}", e.kind().keyword()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bundled_schemas_compile_offline() {
        validators();
    }

    #[test]
    fn a_ref_outside_the_bundle_is_a_build_error_not_a_fetch() {
        let err = compile(&json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "$ref": "https://example.invalid/elsewhere.schema.json"
        }))
        .expect_err("unknown ref must not compile");
        assert!(err.contains("example.invalid"), "{err}");
    }

    #[test]
    fn a_ref_to_an_unbundled_ofs_schema_is_a_build_error() {
        let err = compile(&json!({ "$ref": format!("{OFS_BASE}blueprint.schema.json") }))
            .expect_err("OFS has no blueprint schema to bundle");
        assert!(err.contains("blueprint.schema.json"), "{err}");
    }

    #[test]
    fn unknown_x_key_points_at_the_key() {
        let found = validate_worker(&json!({ "x-version": "1.0.0", "x-typo": 1 }));
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].pointer, "/x-typo");
        assert!(
            found[0]
                .message
                .starts_with("schema keyword `propertyNames`"),
            "{}",
            found[0].message
        );
    }

    #[test]
    fn x_warp_is_allowed_and_x_version_required() {
        assert_eq!(
            validate_worker(&json!({ "x-version": "1.0.0", "x-warp": { "any": 1 } })),
            vec![]
        );
        let found = validate_worker(&json!({}));
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].message.contains("required"), "{found:?}");
    }

    fn factory_with_blueprint(blueprint: Value) -> Value {
        json!({
            "schemaVersion": "0.2.0",
            "name": "factory",
            "x-profile": "open-factory-profile@0.1",
            "x-version": "1.0.0",
            "repositories": [{ "owner": "flock", "name": "price-service" }],
            "workerDefaults": { "model": "claude-opus-5-5" },
            "blueprint": blueprint,
        })
    }

    // The loader stops at `extends` as unsupported, so only the schema can show these maps.
    #[test]
    fn names_in_the_import_maps_and_params_are_not_extension_keys() {
        let imported = factory_with_blueprint(json!({
            "extends": "warp/core@^1",
            "params": { "x-stage": { "x-param": "formal" } },
            "staffing": { "x-stage": "builder" },
            "gateOverrides": { "x-stage": { "x-gate": null } },
        }));
        assert_eq!(validate_factory(&imported), vec![]);
        let worker = json!({
            "x-version": "1.0.0",
            "extends": "warp/core/qa@^1",
            "params": { "x-tone": "formal" },
        });
        assert_eq!(validate_worker(&worker), vec![]);
    }

    #[test]
    fn an_imported_blueprint_takes_no_profile_key() {
        let found = validate_factory(&factory_with_blueprint(json!({
            "extends": "warp/core@^1",
            "x-max-rounds": 2,
        })));
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].pointer, "/blueprint/x-max-rounds");
    }

    #[test]
    fn everything_under_x_warp_stays_free() {
        let worker = json!({
            "x-version": "1.0.0",
            "networkPolicy": { "x-warp": { "x-anything": { "x-deeper": 1 } } },
        });
        assert_eq!(validate_worker(&worker), vec![]);
    }

    #[test]
    fn unknown_core_key_points_at_the_key() {
        let found = validate_worker(&json!({ "x-version": "1.0.0", "colour": "red" }));
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].pointer, "/colour");
    }
}

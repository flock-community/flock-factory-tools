//! `x-limits` (profile §17), as the loader reads and refuses it.

mod common;

use common::{edit, fixture};
use profile::{Limits, Loaded, Rule};

/// The example factory with `keys` after `x-version`.
fn with(name: &str, keys: &str) -> Loaded {
    let dir = fixture(name);
    let version = "x-version: \"2.0.0\"\n";
    edit(&dir, "factory.yaml", version, &format!("{version}{keys}"));
    profile::load(&dir)
}

#[test]
fn each_limit_is_there_only_when_it_is_written() {
    for (n, (keys, timeout, max_usd, max_tokens)) in [
        ("", None, None, None),
        ("x-limits: { timeout: 3600 }\n", Some(3600), None, None),
        ("x-limits: { maxUsd: 2.5 }\n", None, Some(2.5), None),
        (
            "x-limits: { timeout: 60, maxUsd: 3 }\n",
            Some(60),
            Some(3.0),
            None,
        ),
        (
            "x-limits: { maxTokens: 500000 }\n",
            None,
            None,
            Some(500_000),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let loaded = with(&format!("limits-{n}"), keys);
        assert!(!loaded.has_errors(), "{keys}: {:?}", loaded.diagnostics);
        let limits = loaded.factory.unwrap().limits;
        assert_eq!(
            limits,
            Limits {
                timeout,
                max_usd,
                max_tokens
            },
            "{keys}"
        );
    }
}

#[test]
fn a_limit_that_limits_nothing_or_that_nobody_keeps_is_refused() {
    for (n, keys) in [
        "x-limits: {}\n",
        "x-limits: { timeout: 0 }\n",
        "x-limits: { maxUsd: 0 }\n",
        "x-limits: { maxTokens: 0 }\n",
        "x-limits: { maxTurns: 100 }\n",
    ]
    .into_iter()
    .enumerate()
    {
        let loaded = with(&format!("limits-refused-{n}"), keys);
        let schema = |d: &profile::Diagnostic| d.rule == Rule::FactorySchema;
        assert!(
            loaded.diagnostics.iter().any(schema),
            "{keys}: {:?}",
            loaded.diagnostics
        );
    }
}

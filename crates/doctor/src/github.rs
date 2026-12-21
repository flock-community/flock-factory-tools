//! Branch protection of the default branch, through `gh api`.

use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::Value;

/// `owner/name` of a GitHub remote URL, or `None` for another host.
pub fn repository(url: &str) -> Option<(String, String)> {
    let url = url.trim();
    let path = [
        "https://github.com/",
        "http://github.com/",
        "ssh://git@github.com/",
        "git@github.com:",
        "git://github.com/",
    ]
    .iter()
    .find_map(|prefix| url.strip_prefix(prefix))?;
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (owner, name) = path.split_once('/')?;
    (!owner.is_empty() && !name.is_empty() && !name.contains('/'))
        .then(|| (owner.to_string(), name.to_string()))
}

/// Whether a source requires a status check, and whether it dismisses approvals on new commits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Meets {
    pub checks: bool,
    pub dismissal: bool,
}

impl Meets {
    pub fn both(self) -> bool {
        self.checks && self.dismissal
    }
}

/// From classic branch protection (`branches/{b}/protection`).
pub fn classic(protection: &Value) -> Meets {
    let checks = &protection["required_status_checks"];
    let named = |key: &str| checks[key].as_array().is_some_and(|a| !a.is_empty());
    Meets {
        checks: named("contexts") || named("checks"),
        dismissal: protection["required_pull_request_reviews"]["dismiss_stale_reviews"]
            == Value::Bool(true),
    }
}

/// From the active rules of a branch (`rules/branches/{b}`), whatever rulesets they come from.
pub fn rules(rules: &Value) -> Meets {
    let mut meets = Meets::default();
    for rule in rules.as_array().into_iter().flatten() {
        let parameters = &rule["parameters"];
        match rule["type"].as_str() {
            Some("required_status_checks") => {
                meets.checks |= parameters["required_status_checks"]
                    .as_array()
                    .is_some_and(|a| !a.is_empty());
            }
            Some("pull_request") => {
                meets.dismissal |= parameters["dismiss_stale_reviews_on_push"] == Value::Bool(true);
            }
            _ => {}
        }
    }
    meets
}

/// What neither source meets, one entry each; empty when the branch has what a run needs.
pub fn gaps(classic_protection: Option<&Value>, branch_rules: Option<&Value>) -> Vec<String> {
    let a = classic_protection.map(classic).unwrap_or_default();
    let b = branch_rules.map(rules).unwrap_or_default();
    let mut gaps = Vec::new();
    if !(a.checks || b.checks) {
        gaps.push("no required status check".to_string());
    }
    if !(a.dismissal || b.dismissal) {
        gaps.push("approvals are not dismissed when new commits are pushed".to_string());
    }
    gaps
}

pub(crate) enum Gh {
    Ok(Value),
    /// `gh` isn't installed.
    Missing,
    /// It ran and failed: its exit code, and what it printed.
    Failed(Option<i32>, String),
}

/// Whether `gh api` failed because the repository is private on a plan without branch
/// protection: HTTP 403 with "Upgrade to GitHub Pro or make this repository public to enable
/// this feature." The plan's name is left out of the match so a rename doesn't break it.
pub(crate) fn plan_lacks_protection(text: &str) -> bool {
    text.contains("403") && text.to_lowercase().contains("to enable this feature")
}

pub(crate) fn api(repo: &Path, path: &str) -> Gh {
    let output = Command::new("gh")
        .args(["api", path])
        .current_dir(repo)
        .stdin(Stdio::null())
        .output();
    let output = match output {
        Ok(output) => output,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Gh::Missing,
        Err(error) => return Gh::Failed(None, error.to_string()),
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let text = format!("{}\n{}", stderr.trim(), stdout.trim());
        return Gh::Failed(output.status.code(), text.trim().to_string());
    }
    match serde_json::from_str(&stdout) {
        Ok(value) => Gh::Ok(value),
        Err(error) => Gh::Failed(Some(0), format!("not JSON: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn github_remotes() {
        let want = Some(("flock".to_string(), "price-service".to_string()));
        assert_eq!(
            repository("https://github.com/flock/price-service.git"),
            want
        );
        assert_eq!(repository("https://github.com/flock/price-service"), want);
        assert_eq!(repository("git@github.com:flock/price-service.git"), want);
        assert_eq!(
            repository("ssh://git@github.com/flock/price-service.git\n"),
            want
        );
        assert_eq!(
            repository("https://gitlab.com/flock/price-service.git"),
            None
        );
        assert_eq!(repository("/srv/git/price-service.git"), None);
        assert_eq!(repository("https://github.com/flock"), None);
    }

    const NO_CHECK: &str = "no required status check";
    const NO_DISMISSAL: &str = "approvals are not dismissed when new commits are pushed";

    fn classic_full() -> Value {
        json!({
            "required_status_checks": { "contexts": ["build"], "checks": [{ "context": "build" }] },
            "required_pull_request_reviews": { "dismiss_stale_reviews": true }
        })
    }

    fn rules_full() -> Value {
        json!([
            { "type": "deletion" },
            { "type": "required_status_checks", "parameters": {
                "strict_required_status_checks_policy": false,
                "required_status_checks": [{ "context": "build" }] } },
            { "type": "pull_request", "parameters": {
                "required_approving_review_count": 1, "dismiss_stale_reviews_on_push": true } }
        ])
    }

    #[test]
    fn classic_protection_alone() {
        assert!(gaps(Some(&classic_full()), None).is_empty());
        let only_checks = json!({ "required_status_checks": { "checks": [{ "context": "b" }] },
            "required_pull_request_reviews": { "dismiss_stale_reviews": true } });
        assert!(gaps(Some(&only_checks), None).is_empty());
        let bare = json!({ "required_status_checks": { "contexts": [] } });
        assert_eq!(gaps(Some(&bare), None), vec![NO_CHECK, NO_DISMISSAL]);
    }

    #[test]
    fn rulesets_alone() {
        assert!(gaps(None, Some(&rules_full())).is_empty());
        assert_eq!(gaps(None, Some(&json!([]))), vec![NO_CHECK, NO_DISMISSAL]);
        let weak = json!([
            { "type": "required_status_checks", "parameters": { "required_status_checks": [] } },
            { "type": "pull_request", "parameters": { "dismiss_stale_reviews_on_push": false } }
        ]);
        assert_eq!(gaps(None, Some(&weak)), vec![NO_CHECK, NO_DISMISSAL]);
    }

    #[test]
    fn each_need_is_met_by_either_source() {
        let classic_checks = json!({ "required_status_checks": { "contexts": ["build"] } });
        let rule_dismissal = json!([{ "type": "pull_request",
            "parameters": { "dismiss_stale_reviews_on_push": true } }]);
        assert!(gaps(Some(&classic_checks), Some(&rule_dismissal)).is_empty());
        assert_eq!(
            gaps(Some(&classic_checks), Some(&json!([]))),
            vec![NO_DISMISSAL]
        );
        assert_eq!(gaps(None, Some(&rule_dismissal)), vec![NO_CHECK]);
        assert_eq!(gaps(None, None), vec![NO_CHECK, NO_DISMISSAL]);
    }
}

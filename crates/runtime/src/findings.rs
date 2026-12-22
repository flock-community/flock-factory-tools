//! The findings of a run and what could have caught them (Open Factory Profile §14): which
//! threads are findings, whether the worker of a stage with `x-classify` did what it owes, and
//! what its tags add up to. Everything here is read from the review log, so it says the same
//! when it is read again.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

use profile::{Catcher, Factory, Stage};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::OffsetDateTime;

/// A checker's tag's field for the rule it proposes.
const RULE: &str = "x_rule";

/// One finding: a thread whose root a reviewing worker or a person wrote.
pub(crate) struct Finding {
    /// The thread's root, as the log's view holds it.
    pub(crate) root: Value,
    /// Its replies, replies to replies too, in log order.
    pub(crate) replies: Vec<Value>,
    /// The diff's head when the root was written.
    pub(crate) raised: String,
    /// Fixed, open, or closed without a fix.
    pub(crate) end: End,
    /// Who last wrote a `catcher/*` tag on it.
    judge: Option<String>,
}

/// Where a finding stands.
pub(crate) enum End {
    /// `resolved`.
    Fixed(Resolved),
    /// Neither `resolved` nor `wontfix`.
    Open,
    /// `wontfix`.
    Unfixed,
}

/// A thread's last `resolved`.
#[derive(Clone, Default)]
pub(crate) struct Resolved {
    /// The diff's head at that moment.
    head: String,
    /// The next head in the log.
    next: Option<String>,
    /// The moment.
    at: Option<OffsetDateTime>,
    /// An agent did it, so what it did about the finding may be uncommitted still.
    by_agent: bool,
}

/// What one worker said could have caught a finding, as the profile asks for it.
pub(crate) struct Caught {
    pub(crate) catcher: Catcher,
    /// `x_rule`'s rule and file, for a checker.
    pub(crate) rule: Option<(String, String)>,
}

impl Finding {
    pub(crate) fn id(&self) -> &str {
        self.root["id"].as_str().unwrap_or_default()
    }

    pub(crate) fn fixed(&self) -> bool {
        matches!(self.end, End::Fixed(_))
    }

    /// The head the fix is in: `commits` are the run's quiet points with their heads. A worker
    /// resolves a thread before the runtime commits what it did about it, so its fix is in the
    /// next head, unless a quiet point has passed since that changed nothing.
    pub(crate) fn resolved_at(&self, commits: &[(OffsetDateTime, String)]) -> &str {
        let End::Fixed(resolved) = &self.end else {
            return &self.raised;
        };
        let unchanged = || {
            commits
                .iter()
                .any(|(when, head)| Some(*when) > resolved.at && *head == resolved.head)
        };
        match &resolved.next {
            Some(next) if resolved.by_agent && !unchanged() => next,
            _ => &resolved.head,
        }
    }

    /// What `worker` said could have caught it, or what is wrong with that.
    fn caught(&self, worker: &str) -> Result<Caught, String> {
        let tags: Vec<(Catcher, &Value)> = self.root["tags"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|tag| author_of(tag) == worker)
            .filter_map(|tag| Some((Catcher::from_tag(tag["id"].as_str()?)?, tag)))
            .collect();
        let (catcher, tag) = match tags.as_slice() {
            [] => return Err("it has no `catcher/*` tag of yours".into()),
            [one] => *one,
            more => {
                let names: Vec<String> =
                    more.iter().map(|(c, _)| format!("`{}`", c.tag())).collect();
                return Err(format!(
                    "it has {} of your `catcher/*` tags, {}: keep the first that would have \
                     caught it and take the rest away",
                    more.len(),
                    names.join(" and ")
                ));
            }
        };
        let word = |value: &Value| {
            let text = value.as_str().unwrap_or_default().trim();
            (!text.is_empty()).then(|| text.to_string())
        };
        let mut missing = Vec::new();
        if word(&tag["reason"]).is_none() {
            missing.push("no `reason`");
        }
        let mut rule = None;
        if let Catcher::Checker(_) = catcher {
            rule = word(&tag[RULE]["rule"]).zip(word(&tag[RULE]["file"]));
            if rule.is_none() {
                missing.push("no `x_rule` with a `rule` and a `file`");
            }
        }
        if missing.is_empty() {
            Ok(Caught { catcher, rule })
        } else {
            Err(format!(
                "its `{}` has {}",
                catcher.tag(),
                missing.join(" and ")
            ))
        }
    }

    /// What could have caught it by the last worker that judged it; `None` when nobody did as
    /// the profile asks.
    fn catcher(&self) -> Option<Caught> {
        self.caught(self.judge.as_deref()?).ok()
    }
}

/// The name in a tag's `by`, without the version.
fn author_of(tag: &Value) -> &str {
    let by = tag["by"].as_str().unwrap_or_default();
    by.split('@').next().unwrap_or_default()
}

/// Whether this author's threads are findings: a person's and a reviewing worker's are.
fn reviews(factory: &Factory, author: &Value) -> bool {
    author["type"] == "human"
        || factory
            .blueprint
            .stages
            .iter()
            .any(|stage| stage.review && author["name"] == stage.worker.as_str())
}

/// The run's findings in the order of the log. A log that doesn't fold cleanly gives what is
/// readable of it: the checks that decide an edge are the ones that refuse such a log.
pub(crate) fn findings(factory: &Factory, log: &str) -> Vec<Finding> {
    let (events, _) = orf::parse_log(log);
    let Some(view) = orf::fold(&events).view else {
        return Vec::new();
    };
    let past = Past::of(&events);
    let comments: Vec<Value> = view["comments"].as_array().cloned().unwrap_or_default();
    comments
        .iter()
        .filter(|c| {
            c["reply_to"].is_null() && !orf::is_annotation(c) && reviews(factory, &c["author"])
        })
        .map(|root| {
            let id = root["id"].as_str().unwrap_or_default();
            let raised = past.raised.get(id).cloned().unwrap_or_default();
            let end = match root["status"].as_str() {
                Some("resolved") => {
                    End::Fixed(past.resolved.get(id).cloned().unwrap_or_else(|| Resolved {
                        head: raised.clone(),
                        ..Resolved::default()
                    }))
                }
                Some("wontfix") => End::Unfixed,
                _ => End::Open,
            };
            Finding {
                replies: crate::input::replies(&comments, id)
                    .into_iter()
                    .cloned()
                    .collect(),
                raised,
                end,
                judge: past.judged.get(id).cloned(),
                root: root.clone(),
            }
        })
        .collect()
}

/// What the view no longer says: the head at each thread's root and last `resolved`, and who
/// judged it last.
#[derive(Default)]
struct Past {
    raised: HashMap<String, String>,
    resolved: HashMap<String, Resolved>,
    judged: HashMap<String, String>,
}

impl Past {
    fn of(events: &[Value]) -> Past {
        let instant = |event: &Value| event["at"].as_str().and_then(orf::instant);
        // The fold's order: by time, and as written where that is the same.
        let mut ordered: Vec<&Value> = events.iter().collect();
        ordered.sort_by_key(|event| instant(event));
        let head_of = |event: &Value| event["diff"]["head"].as_str().map(str::to_string);
        // Only a log out of order has anything before its first diff.
        let mut head = ordered
            .iter()
            .find_map(|event| head_of(event))
            .unwrap_or_default();
        let mut past = Past::default();
        for event in ordered {
            let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
            match event["type"].as_str() {
                Some("diff") => {
                    head = head_of(event).unwrap_or(head);
                    for resolved in past.resolved.values_mut() {
                        resolved.next.get_or_insert_with(|| head.clone());
                    }
                }
                Some("comment") => {
                    let id = text(&event["comment"]["id"]);
                    past.raised.entry(id).or_insert_with(|| head.clone());
                }
                Some("status") if event["status"] == "resolved" => {
                    past.resolved.insert(
                        text(&event["comment"]),
                        Resolved {
                            head: head.clone(),
                            next: None,
                            at: instant(event),
                            by_agent: event["actor"]["type"] == "agent",
                        },
                    );
                }
                Some("tag") => {
                    let tag = &event["tag"];
                    let catcher = tag["id"].as_str().and_then(Catcher::from_tag);
                    let root = event["target"]
                        .as_str()
                        .and_then(|target| target.strip_prefix("comment:"));
                    if let (Some(_), Some(root)) = (catcher, root) {
                        past.judged.insert(root.into(), author_of(tag).into());
                    }
                }
                _ => {}
            }
        }
        past
    }
}

/// Why the worker of a stage with `x-classify` has failed it, if it has: which fixed findings
/// it did not classify as the profile asks, and how to put that right. It is read in the
/// stage's next start.
pub(crate) fn unclassified(stage: &Stage, findings: &[Finding]) -> Option<String> {
    let fixed: Vec<&Finding> = findings.iter().filter(|f| f.fixed()).collect();
    let wrong: Vec<(&str, String)> = fixed
        .iter()
        .filter_map(|f| Some((f.id(), f.caught(&stage.worker).err()?)))
        .collect();
    let (first, _) = wrong.first()?;
    let mut text = format!(
        "`{}` has `x-classify`, and its worker `{}` ended with {} of {} fixed findings not \
         classified as they must be:\n\n",
        stage.name,
        stage.worker,
        wrong.len(),
        fixed.len()
    );
    for (id, what) in &wrong {
        let _ = writeln!(text, "- `{id}`: {what}.");
    }
    let _ = write!(
        text,
        "\nYour tags on the other findings stand. Put these right before you end.\n\n{}",
        how_to_tag(first)
    );
    Some(text)
}

/// The command that says what could have caught the finding `id`, with everything a tag needs.
pub(crate) fn how_to_tag(id: &str) -> String {
    let command = |kind: &str, tag: Value| {
        format!(
            "    factory review append '{}'\n",
            json!({ "type": kind, "target": format!("comment:{id}"), "tag": tag })
        )
    };
    let checker = json!({
        "id": "catcher/lint",
        "reason": "What the rule would have seen.",
        RULE: { "rule": "<rule id>", "file": "<path in the product>" },
    });
    let other = json!({ "id": "catcher/test", "reason": "The input the test needs." });
    let mut text = String::from(
        "A tag goes on the finding's root. Take the first of these that would have caught it:\n\n",
    );
    for (at, catcher) in Catcher::ALL.into_iter().enumerate() {
        let _ = writeln!(
            text,
            "{}. `{}`: {} The `reason` says {}.",
            at + 1,
            catcher.tag(),
            meaning(catcher),
            match catcher {
                Catcher::Checker(_) => "what the rule would have seen",
                Catcher::Test => "the input",
                Catcher::Review => "why no check could",
            }
        );
    }
    let _ = write!(
        text,
        "\nThe first four also need `x_rule`: the rule, by its id where the tool has one, and the \
         file in the product it goes in.\n\n{}\nThe other two have a `reason` alone:\n\n{}\n\
         Writing the same tag again replaces it. Take one of yours away with:\n\n{}",
        command("tag", checker),
        command("tag", other),
        command("untag", json!({ "id": "catcher/test" })),
    );
    text
}

/// What a catcher's definition in the log says.
pub(crate) fn meaning(catcher: Catcher) -> &'static str {
    use profile::Checker::{ArchitectureTest, Coverage, Lint, StaticAnalysis};
    match catcher {
        Catcher::Checker(Lint) => "A linter's rule would have caught it.",
        Catcher::Checker(StaticAnalysis) => "Static analysis would have caught it.",
        Catcher::Checker(ArchitectureTest) => "An architecture test would have caught it.",
        Catcher::Checker(Coverage) => "A bound on test coverage would have caught it.",
        Catcher::Test => "A test with an input chosen for it would have caught it.",
        Catcher::Review => "No check could have caught it: it takes a reader.",
    }
}

/// The findings of one run, or of several added up.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Findings {
    /// The verdicts of those whose threads are findings: with none, nobody looked.
    #[serde(default)]
    pub verdicts: u64,
    /// How many there are.
    pub raised: u64,
    /// Those that are `resolved`.
    pub fixed: u64,
    /// Those still open.
    pub open: u64,
    /// Those closed as `wontfix`.
    #[serde(default)]
    pub wontfix: u64,
    /// The fixed ones by file. One on the whole change is in none of them.
    #[serde(default)]
    pub files: BTreeMap<String, u64>,
    /// The fixed ones by what could have caught them, by the tag id without `catcher/`. A
    /// fixed finding nobody classified is in none of them.
    #[serde(default)]
    pub catchers: BTreeMap<String, u64>,
    /// The checks the fixed findings ask for.
    #[serde(default)]
    pub proposed: Vec<ProposedCheck>,
}

/// A check that would have caught fixed findings.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ProposedCheck {
    /// `lint`, `static-analysis`, `architecture-test` or `coverage`.
    pub kind: String,
    /// The rule.
    pub rule: String,
    /// The file in the product it goes in.
    pub file: String,
    /// The findings it would have caught.
    pub findings: Vec<FindingAt>,
}

/// One finding by its place.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct FindingAt {
    /// The thread root's id.
    pub id: String,
    /// The file; `None` for a finding on the whole change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The line in it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
}

impl Findings {
    /// The findings in a run's review log.
    pub fn of(factory: &Factory, log: &str) -> Findings {
        let (events, _) = orf::parse_log(log);
        let verdicts = events
            .iter()
            .filter(|event| event["type"] == "review" && reviews(factory, &event["actor"]))
            .count();
        let mut sum = Findings {
            verdicts: verdicts as u64,
            ..Findings::default()
        };
        let mut proposed: BTreeMap<(Catcher, String, String), Vec<FindingAt>> = BTreeMap::new();
        for finding in findings(factory, log) {
            sum.raised += 1;
            match finding.end {
                End::Fixed(_) => sum.fixed += 1,
                End::Open => sum.open += 1,
                End::Unfixed => sum.wontfix += 1,
            }
            if !finding.fixed() {
                continue;
            }
            if let Some(path) = finding.root["path"].as_str() {
                *sum.files.entry(path.into()).or_default() += 1;
            }
            let Some(caught) = finding.catcher() else {
                continue;
            };
            *sum.catchers
                .entry(caught.catcher.word().into())
                .or_default() += 1;
            if let Some((rule, file)) = caught.rule {
                let at = FindingAt {
                    id: finding.id().to_string(),
                    path: finding.root["path"].as_str().map(str::to_string),
                    line: finding.root["line"].as_u64(),
                };
                let check = (caught.catcher, rule, file);
                proposed.entry(check).or_default().push(at);
            }
        }
        let mut proposed: Vec<ProposedCheck> = proposed
            .into_iter()
            .map(|((catcher, rule, file), findings)| ProposedCheck {
                kind: catcher.word().into(),
                rule,
                file,
                findings,
            })
            .collect();
        // Stable: by kind, rule and file where the count is the same.
        proposed.sort_by_key(|check| std::cmp::Reverse(check.findings.len()));
        sum.proposed = proposed;
        sum
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixed(head: &str, next: Option<&str>, by_agent: bool) -> Finding {
        Finding {
            root: Value::Null,
            replies: Vec::new(),
            raised: "c1".into(),
            end: End::Fixed(Resolved {
                head: head.into(),
                next: next.map(str::to_string),
                at: orf::instant("2026-12-22T10:00:05Z"),
                by_agent,
            }),
            judge: None,
        }
    }

    #[test]
    fn a_fix_is_in_the_commit_that_follows_unless_the_resolver_changed_nothing() {
        let commit = |second: u8, head: &str| {
            let at = format!("2026-12-22T10:00:{second:02}Z");
            (orf::instant(&at).unwrap(), head.to_string())
        };
        // The builder: resolved, then its work was committed.
        let own = [commit(1, "c1"), commit(9, "c2")];
        assert_eq!(fixed("c1", Some("c2"), true).resolved_at(&own), "c2");
        // The reviewer: its stage ended without a change, and a later one changed something.
        let later = [commit(1, "c2"), commit(9, "c2"), commit(20, "c3")];
        assert_eq!(fixed("c2", Some("c3"), true).resolved_at(&later), "c2");
        assert_eq!(fixed("c2", None, true).resolved_at(&later), "c2");
        // A person commits nothing in the run.
        assert_eq!(fixed("c1", Some("c2"), false).resolved_at(&own), "c1");
        // In the same second it can't be told whose quiet point it was: rather too much.
        let tie = [commit(5, "c1"), commit(9, "c2")];
        assert_eq!(fixed("c1", Some("c2"), true).resolved_at(&tie), "c2");
    }
}

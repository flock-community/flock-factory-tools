//! `.claude/skills/`: the factory's own, each worker's, and `x-skill-sources` from local git
//! repositories standing in for GitHub.

mod common;

use std::collections::BTreeMap;
use std::fs;

use claude_code::{Error, sync};
use common::*;

#[test]
fn local_worker_and_downloaded_skills_land_in_claude_skills() {
    let sources = fixture_with_sources();
    let repo = temp("repo");
    let report = sync(&load(&sources.factory), &repo, &options(sources.repos)).unwrap();
    let mut names: Vec<String> = fs::read_dir(repo.join(".claude/skills"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "code-review",
            "diagnosing-bugs",
            "domain-modeling",
            "grill-with-docs",
            "implement",
            "kotlin-backend-jpa-entity-mapping",
            "receiving-code-review",
            "retro",
            "systematic-debugging",
            "tdd",
            "ticket-with-examples",
            "to-tickets",
            "verification-before-completion",
            "write-orf",
        ]
    );
    assert_eq!(
        read(&repo, ".claude/skills/write-orf/SKILL.md"),
        read(&example(), "skills/write-orf/SKILL.md")
    );
    assert_eq!(
        read(&repo, ".claude/skills/ticket-with-examples/SKILL.md"),
        read(
            &example(),
            "workers/ticket-writer/skills/ticket-with-examples/SKILL.md"
        )
    );
    // The pinned commit, not the newest one.
    assert!(read(&repo, ".claude/skills/tdd/SKILL.md").contains("engineering/tdd, first"));
    assert!(read(&repo, ".claude/skills/systematic-debugging/SKILL.md").contains(", first"));
    assert_eq!(
        read(&repo, ".claude/skills/tdd/reference/notes.md"),
        "notes for tdd\n"
    );
    assert_eq!(report.fetched.len(), 3, "{:?}", report.fetched);
}

#[test]
fn a_local_skill_wins_over_a_downloaded_one() {
    let sources = fixture_with_sources();
    write(
        &sources.factory,
        "skills/tdd/SKILL.md",
        "---\nname: tdd\ndescription: \"Our own TDD\"\nmetadata:\n  version: \"1.0.0\"\n---\nlocal\n",
    );
    let repo = temp("repo");
    sync(&load(&sources.factory), &repo, &options(sources.repos)).unwrap();
    assert_eq!(
        read(&repo, ".claude/skills/tdd/SKILL.md"),
        "---\nname: tdd\ndescription: \"Our own TDD\"\nmetadata:\n  version: \"1.0.0\"\n---\nlocal\n"
    );
    assert!(!repo.join(".claude/skills/tdd/reference").exists());
    // The source put it in the builder's prompt; the local version's description is shown.
    assert!(read(&repo, ".factory/workers/builder/prompt.md").contains("- `tdd`: Our own TDD\n"));
}

#[test]
fn a_cached_commit_is_not_fetched_again() {
    let sources = fixture_with_sources();
    let factory = load(&sources.factory);
    let options = options(sources.repos.clone());
    let repo = temp("repo");
    sync(&factory, &repo, &options).unwrap();
    let first = snapshot(&repo);
    for dir in sources.repos.values() {
        fs::remove_dir_all(dir).unwrap();
    }
    let report = sync(&factory, &repo, &options).unwrap();
    assert_eq!(report.fetched, Vec::<String>::new());
    assert_eq!(snapshot(&repo), first);
}

#[test]
fn a_skill_the_factory_dropped_disappears_and_one_the_user_added_stays() {
    let sources = fixture_with_sources();
    let options = options(sources.repos);
    let repo = temp("repo");
    sync(&load(&sources.factory), &repo, &options).unwrap();
    write(&repo, ".claude/skills/my-own/SKILL.md", "mine\n");
    write(&repo, ".claude/skills/write-orf/my-notes.md", "mine too\n");

    fs::remove_dir_all(sources.factory.join("workers/ticket-writer/skills")).unwrap();
    edit(
        &sources.factory,
        "factory.yaml",
        "    include: [engineering/retro]\n    into: worker:retro\n",
        "    include: [engineering/to-tickets]\n    into: worker:retro\n",
    );
    edit(
        &sources.factory,
        "factory.yaml",
        "include: [engineering/grill-with-docs, engineering/to-tickets, engineering/domain-modeling]",
        "include: [engineering/grill-with-docs, engineering/domain-modeling]",
    );
    let report = sync(&load(&sources.factory), &repo, &options).unwrap();

    assert_eq!(
        report.removed,
        [
            ".claude/skills/retro/SKILL.md",
            ".claude/skills/retro/reference/notes.md",
            ".claude/skills/ticket-with-examples/SKILL.md",
        ]
    );
    assert!(!repo.join(".claude/skills/retro").exists());
    assert!(!repo.join(".claude/skills/ticket-with-examples").exists());
    assert!(repo.join(".claude/skills/to-tickets/SKILL.md").is_file());
    assert_eq!(read(&repo, ".claude/skills/my-own/SKILL.md"), "mine\n");
    assert_eq!(
        read(&repo, ".claude/skills/write-orf/my-notes.md"),
        "mine too\n"
    );
    assert!(read(&repo, ".factory/workers/retro/prompt.md").contains("`to-tickets`"));
    claude_code::verify(&repo, &repo).unwrap();
}

fn single_source(
    include: &str,
    commit: Option<&str>,
) -> (std::path::PathBuf, BTreeMap<String, std::path::PathBuf>) {
    let source = SourceRepo::new("source");
    source.skill("good", "a good skill");
    let head = source.commit("first");
    let dir = factory_without_sources();
    let commit = commit.unwrap_or(&head);
    let text = read(&dir, "factory.yaml").replace(
        "x-learning:",
        &format!("x-skill-sources:\n  - {{ repo: github:t/s, commit: {commit}, include: [{include}], into: shared }}\nx-learning:"),
    );
    write(&dir, "factory.yaml", &text);
    let repos = BTreeMap::from([("github:t/s".to_string(), source.dir.clone())]);
    (dir, repos)
}

fn source_error(factory_dir: &std::path::Path, options: &claude_code::Options) -> String {
    let repo = temp("repo");
    let result = sync(&load(factory_dir), &repo, options);
    assert!(snapshot(&repo).is_empty(), "a failed fetch writes nothing");
    match result {
        Err(Error::Source(message)) => message,
        other => panic!("expected a source error, got {other:?}"),
    }
}

#[test]
fn a_source_that_cannot_be_fetched_is_named() {
    let (dir, mut repos) = single_source("good", None);
    let missing = temp("gone");
    fs::remove_dir_all(&missing).unwrap();
    repos.insert("github:t/s".to_string(), missing);
    let options = options(repos);
    let message = source_error(&dir, &options);
    assert!(
        message.starts_with("x-skill-sources[0] (github:t/s@"),
        "{message}"
    );
    assert!(message.contains("cannot fetch commit"), "{message}");
    // Nothing half-fetched looks cached.
    let cached: Vec<_> = snapshot(&options.cache_dir).into_keys().collect();
    assert_eq!(cached, Vec::<String>::new());
}

#[test]
fn a_commit_that_does_not_exist_is_named() {
    let (dir, repos) = single_source("good", Some("0123456789abcdef0123456789abcdef01234567"));
    let message = source_error(&dir, &options(repos));
    assert!(
        message.starts_with(
            "x-skill-sources[0] (github:t/s@0123456789abcdef0123456789abcdef01234567): cannot fetch commit"
        ),
        "{message}"
    );
}

#[test]
fn an_include_without_skill_md_is_named() {
    let (dir, repos) = single_source("nothing/here", None);
    let message = source_error(&dir, &options(repos));
    assert!(
        message.ends_with(": include `nothing/here` has no SKILL.md at that commit"),
        "{message}"
    );
}

#[test]
fn an_unknown_repo_form_is_refused_by_the_default_locator() {
    assert_eq!(
        claude_code::github("github:mattpocock/skills"),
        Ok("https://github.com/mattpocock/skills.git".to_string())
    );
    for repo in [
        "gitlab:a/b",
        "github:a",
        "github:a/b/c",
        "github:../b",
        "github:a/b c",
    ] {
        assert!(claude_code::github(repo).is_err(), "{repo}");
    }
}

#[test]
fn every_prompt_lists_the_shared_skills_after_the_workers_own() {
    let sources = fixture_with_sources();
    let repo = temp("repo");
    sync(&load(&sources.factory), &repo, &options(sources.repos)).unwrap();
    let write_orf = "- `write-orf`: How to record review results, risk grades and assumptions as Open Review Format events.";
    let builder = read(&repo, ".factory/workers/builder/prompt.md");
    let own = builder.find("- `tdd`").expect("its own skill");
    let shared = builder.find(write_orf).expect("the shared skill");
    assert!(own < shared, "{builder}");
    // A worker with no skill of its own still has the shared ones.
    let verifier = read(&repo, ".factory/workers/verifier/prompt.md");
    assert!(
        verifier.contains("## Skills to open when you need them\n\n"),
        "{verifier}"
    );
    assert!(verifier.contains(write_orf), "{verifier}");
    // Listed once, though it is everyone's.
    assert_eq!(builder.matches("`write-orf`").count(), 1, "{builder}");
}

#[test]
fn a_required_skill_is_in_the_prompt_whole_and_not_on_offer() {
    let sources = fixture_with_sources();
    edit(
        &sources.factory,
        "workers/reviewer/worker.md",
        "workerRole: review\n",
        "workerRole: review\nx-required-skills: [write-orf]\n",
    );
    edit(
        &sources.factory,
        "workers/builder/worker.md",
        "workerRole: implement\n",
        "workerRole: implement\nx-required-skills: [tdd, write-orf]\n",
    );
    let repo = temp("repo");
    sync(&load(&sources.factory), &repo, &options(sources.repos)).unwrap();

    let reviewer = read(&repo, ".factory/workers/reviewer/prompt.md");
    let skill = read(&sources.factory, "skills/write-orf/SKILL.md");
    let body = skill.splitn(3, "---\n").nth(2).unwrap().trim();
    assert!(
        reviewer.contains(&format!("<skill name=\"write-orf\">\n{body}\n</skill>\n")),
        "{reviewer}"
    );
    assert!(!reviewer.contains("- `write-orf`: "), "{reviewer}");
    // The frontmatter says when to open a skill, which no longer matters.
    assert!(
        !reviewer.contains("description: How to record"),
        "{reviewer}"
    );

    // In the order the worker gives, a downloaded one like a local one.
    let builder = read(&repo, ".factory/workers/builder/prompt.md");
    let tdd = builder.find("<skill name=\"tdd\">").expect("downloaded");
    assert!(tdd < builder.find("<skill name=\"write-orf\">").unwrap());
    assert!(!builder.contains("- `tdd`"), "{builder}");

    // Who does not require it still finds it on offer.
    let foreman = read(&repo, ".factory/workers/foreman/prompt.md");
    assert!(foreman.contains("- `write-orf`: "), "{foreman}");
}

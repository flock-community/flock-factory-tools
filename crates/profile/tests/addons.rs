//! The add-on folder reader (profile §9): one failing fixture per rule, and a tree that loads.

mod common;

use common::{edit, fixture};
use profile::addons::{self, Kind, Place, Status};
use profile::{Break, Factory};

/// The example factory with `x-addons: { path: factory }`.
fn factory() -> Factory {
    let dir = fixture("addons");
    edit(
        &dir,
        "factory.yaml",
        "x-version: \"2.0.0\"\n",
        "x-version: \"2.0.0\"\nx-addons: { path: factory }\n",
    );
    let loaded = profile::load(&dir);
    assert!(!loaded.has_errors(), "{:?}", loaded.diagnostics);
    loaded.factory.unwrap()
}

fn files(list: &[(&str, &str)]) -> Vec<(String, Vec<u8>)> {
    list.iter()
        .map(|(path, text)| (path.to_string(), text.as_bytes().to_vec()))
        .collect()
}

fn accepted(text: &str) -> String {
    format!("---\nstatus: accepted\n---\n{text}\n")
}

fn lesson(status: &str, text: &str) -> String {
    format!("---\nstatus: {status}\nrun: 20261221-092625\nticket: SR-1b\n---\n{text}\n")
}

/// What reading these files breaks, as `path: rule`.
fn broken(list: &[(&str, &str)], codeowners: Option<&str>) -> Vec<String> {
    match addons::read(&factory(), &files(list), codeowners) {
        Ok(found) => panic!("expected breaks, read {found:?}"),
        Err(breaks) => breaks.iter().map(Break::to_string).collect(),
    }
}

fn reads(list: &[(&str, &str)], codeowners: Option<&str>) -> Vec<profile::Addon> {
    addons::read(&factory(), &files(list), codeowners).unwrap_or_else(|breaks| {
        panic!(
            "{}",
            breaks
                .iter()
                .map(Break::to_string)
                .collect::<Vec<_>>()
                .join("\n")
        )
    })
}

#[test]
fn a_tree_loads_in_role_worker_stage_order_and_by_kind_then_number() {
    let lesson_text = lesson("accepted", "Parse what the real tool writes.");
    let found = reads(
        &[
            ("factory/README.md", "For people."),
            (
                "factory/stages/build/guide-01-stage.md",
                &accepted("Stage guide."),
            ),
            ("factory/workers/builder/lesson-01-worker.md", &lesson_text),
            (
                "factory/roles/implement/example-01-shown.md",
                &accepted("An example."),
            ),
            (
                "factory/roles/implement/lesson-01-role.md",
                &lesson("accepted", "Role lesson."),
            ),
            (
                "factory/roles/implement/guide-10-later.md",
                &accepted("Guide ten."),
            ),
            (
                "factory/roles/implement/guide-02-second.md",
                &accepted("Guide two."),
            ),
            (
                "factory/roles/implement/lesson-02-proposed.md",
                &lesson("proposed", "Not yet."),
            ),
            (
                "factory/workers/builder/guide-01-retired.md",
                "---\nstatus: retired\n---\nNo longer.\n",
            ),
            // Another role's, worker's and stage's: not this start's.
            (
                "factory/roles/review/guide-01-other.md",
                &accepted("Other."),
            ),
            (
                "factory/stages/qa-run/guide-01-other.md",
                &accepted("Other stage."),
            ),
        ],
        Some("/factory/** @owners\n"),
    );
    let given: Vec<&str> = addons::for_start(&found, &[], "implement", "builder", "build")
        .iter()
        .map(|a| a.path.as_str())
        .collect();
    assert_eq!(
        given,
        [
            "factory/roles/implement/guide-02-second.md",
            "factory/roles/implement/guide-10-later.md",
            "factory/roles/implement/lesson-01-role.md",
            "factory/roles/implement/example-01-shown.md",
            "factory/workers/builder/lesson-01-worker.md",
            "factory/stages/build/guide-01-stage.md",
        ]
    );
    let worker = found
        .iter()
        .find(|a| a.path == "factory/workers/builder/lesson-01-worker.md")
        .unwrap();
    assert_eq!(worker.place, Place::Worker("builder".into()));
    assert_eq!(worker.kind, Kind::Lesson);
    assert_eq!(worker.number, 1);
    assert_eq!(worker.status, Status::Accepted);
    assert_eq!(worker.run.as_deref(), Some("20261221-092625"));
    assert_eq!(worker.ticket.as_deref(), Some("SR-1b"));
    assert_eq!(worker.text, "Parse what the real tool writes.");
}

#[test]
fn the_guides_of_a_shared_role_come_after_the_workers_own_places() {
    let found = reads(
        &[
            (
                "factory/roles/review/guide-01-weigh.md",
                &accepted("Weigh the risk."),
            ),
            (
                "factory/roles/review/guide-02-retired.md",
                "---\nstatus: retired\n---\nNo longer.\n",
            ),
            (
                "factory/roles/review/lesson-01-how.md",
                &lesson("accepted", "How a reviewer works."),
            ),
            (
                "factory/roles/review/example-01-shown.md",
                &accepted("A review."),
            ),
            (
                "factory/stages/build/guide-01-stage.md",
                &accepted("The stage's."),
            ),
        ],
        Some("/factory/** @owners\n"),
    );
    let given = |guides: &[(String, Vec<String>)], role: &str, worker: &str, stage: &str| {
        addons::for_start(&found, guides, role, worker, stage)
            .iter()
            .map(|a| a.path.clone())
            .collect::<Vec<_>>()
    };
    let guides = [(
        "review".to_string(),
        vec!["builder".to_string(), "reviewer".to_string()],
    )];
    assert_eq!(
        given(&guides, "implement", "builder", "build"),
        [
            "factory/stages/build/guide-01-stage.md",
            "factory/roles/review/guide-01-weigh.md",
        ]
    );
    // Not named there; and its own role's come once, where they always did.
    assert!(given(&guides, "implement", "qa", "qa-run").is_empty());
    assert_eq!(
        given(&guides, "review", "reviewer", "review-full"),
        given(&[], "review", "reviewer", "review-full")
    );
}

#[test]
fn a_factory_without_x_addons_has_none() {
    let loaded = profile::load(&fixture("no-addons"));
    let factory = loaded.factory.unwrap();
    assert_eq!(factory.addons, None);
    let found = addons::read(&factory, &files(&[("factory/anything.txt", "x")]), None);
    assert_eq!(found, Ok(Vec::new()));
}

#[test]
fn a_readme_at_the_root_is_no_add_on_and_files_outside_the_folder_are_left_alone() {
    let found = reads(
        &[
            ("factory/README.md", "# Add-ons\n"),
            ("src/Main.kt", "fun main() {}"),
            ("factoryx/guide-01-x.md", "not ours"),
        ],
        None,
    );
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn an_unknown_kind_is_named() {
    assert_eq!(
        broken(
            &[("factory/roles/implement/note-01-x.md", &accepted("A note."))],
            None
        ),
        [
            "factory/roles/implement/note-01-x.md: unknown kind `note`: the kinds are lesson, guide and example"
        ]
    );
}

#[test]
fn a_name_that_is_not_kind_number_name_md() {
    let shape = "the name is not `<kind>-<number>-<name>.md`, with a number of two digits or more and a name of lowercase letters, digits and hyphens";
    for name in [
        "guide-1-one-digit.md",
        "guide-01-Upper.md",
        "guide-01-x.txt",
        "guide-01.md",
        "guide-0a-x.md",
        "guide.md",
    ] {
        let path = format!("factory/roles/implement/{name}");
        assert_eq!(
            broken(&[(&path, &accepted("A guide."))], None),
            [format!("{path}: {shape}")],
            "{name}"
        );
    }
}

#[test]
fn a_file_outside_a_place() {
    assert_eq!(
        broken(
            &[
                ("factory/notes.md", "notes"),
                ("factory/roles/guide-01-x.md", &accepted("x")),
                (
                    "factory/roles/implement/deeper/guide-01-x.md",
                    &accepted("y")
                ),
                ("factory/stages/build/deeper/guide-01-x.md", &accepted("z")),
            ],
            None
        ),
        [
            "factory/notes.md: a file outside a place: only a README.md may be at the folder's root",
            "factory/roles/guide-01-x.md: a file outside a place: a place is a folder under roles/, workers/ or stages/",
            "factory/roles/implement/deeper/guide-01-x.md: a file outside a place: a place holds add-on files, not folders",
            "factory/stages/build/deeper/guide-01-x.md: a file outside a place: a place holds add-on files, not folders",
        ]
    );
}

#[test]
fn a_folder_that_names_no_role() {
    assert_eq!(
        broken(
            &[
                ("factory/roles/tester/guide-01-x.md", &accepted("x")),
                ("factory/roles/tester/guide-02-y.md", &accepted("y")),
            ],
            None
        ),
        [
            "factory/roles/tester: a folder that names no role: the roles are foreman, triage, spec, implement, review, verify and custom"
        ]
    );
}

#[test]
fn a_folder_that_names_no_worker() {
    assert_eq!(
        broken(
            &[("factory/workers/nobody/guide-01-x.md", &accepted("x"))],
            None
        ),
        ["factory/workers/nobody: a folder that names no worker of the factory"]
    );
}

#[test]
fn a_folder_that_names_no_stage() {
    assert_eq!(
        broken(
            &[("factory/stages/nowhere/guide-01-x.md", &accepted("x"))],
            None
        ),
        ["factory/stages/nowhere: a folder that names no stage of the factory"]
    );
}

#[test]
fn a_folder_that_names_no_level() {
    assert_eq!(
        broken(&[("factory/misc/guide-01-x.md", &accepted("x"))], None),
        [
            "factory/misc: a folder that names no role, worker or stage: places are under roles/, workers/ and stages/"
        ]
    );
}

#[test]
fn a_header_must_be_there() {
    assert_eq!(
        broken(
            &[("factory/roles/implement/guide-01-x.md", "Just text.\n")],
            None
        ),
        [
            "factory/roles/implement/guide-01-x.md: the header: the file must begin with a `---` frontmatter fence; a header is YAML between `---` lines at the top"
        ]
    );
}

#[test]
fn a_header_that_is_not_yaml() {
    let found = broken(
        &[(
            "factory/roles/implement/guide-01-x.md",
            "---\nstatus: [accepted\n---\nText.\n",
        )],
        None,
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with(
            "factory/roles/implement/guide-01-x.md: the header is not valid YAML at line "
        ),
        "{found:?}"
    );
}

#[test]
fn a_header_that_breaks_its_kinds_schema() {
    let found = broken(
        &[
            // A guide has no run.
            (
                "factory/roles/implement/guide-01-run.md",
                "---\nstatus: accepted\nrun: 20261221-092625\n---\nText one.\n",
            ),
            // A lesson needs one.
            (
                "factory/roles/implement/lesson-01-no-run.md",
                "---\nstatus: accepted\n---\nText two.\n",
            ),
            // Three statuses only.
            (
                "factory/roles/implement/example-01-status.md",
                "---\nstatus: done\n---\nText three.\n",
            ),
            // No status at all.
            (
                "factory/roles/implement/guide-02-empty.md",
                "---\n---\nText four.\n",
            ),
        ],
        None,
    );
    assert_eq!(found.len(), 4, "{found:#?}");
    for (at, (path, words)) in [
        ("factory/roles/implement/example-01-status.md", "/status"),
        ("factory/roles/implement/guide-01-run.md", "/run"),
        ("factory/roles/implement/guide-02-empty.md", "required"),
        ("factory/roles/implement/lesson-01-no-run.md", "required"),
    ]
    .iter()
    .enumerate()
    {
        assert!(
            found[at].starts_with(&format!("{path}: the header")) && found[at].contains(words),
            "{}",
            found[at]
        );
    }
    assert!(
        found[1].contains("breaks the guide header rule"),
        "{}",
        found[1]
    );
    assert!(
        found[3].contains("breaks the lesson header rule"),
        "{}",
        found[3]
    );
}

#[test]
fn a_text_over_its_cap_counted_in_characters() {
    let at_cap = "é".repeat(600);
    let over = "x".repeat(601);
    let example_over = "x".repeat(3001);
    assert_eq!(
        reads(
            &[
                (
                    "factory/roles/implement/guide-01-cap.md",
                    &accepted(&at_cap)
                ),
                (
                    "factory/roles/implement/example-01-cap.md",
                    &accepted(&"y".repeat(3000))
                ),
            ],
            None
        )
        .len(),
        2
    );
    assert_eq!(
        broken(
            &[
                (
                    "factory/roles/implement/lesson-01-long.md",
                    &lesson("accepted", &over)
                ),
                (
                    "factory/roles/implement/example-01-long.md",
                    &accepted(&example_over)
                ),
                // Trimmed before it is counted.
                (
                    "factory/roles/implement/guide-01-padded.md",
                    &accepted(&format!("\n\n{}\n\n", "z".repeat(600)))
                ),
            ],
            None
        ),
        [
            "factory/roles/implement/example-01-long.md: the text has 3001 characters; the cap for an example is 3000",
            "factory/roles/implement/lesson-01-long.md: the text has 601 characters; the cap for a lesson is 600",
        ]
    );
}

#[test]
fn more_than_ten_accepted_in_one_place() {
    let texts: Vec<(String, String)> = (1..=11)
        .map(|n| {
            (
                format!("factory/workers/builder/guide-{n:02}-g.md"),
                accepted(&format!("Guide {n}.")),
            )
        })
        .collect();
    let list: Vec<(&str, &str)> = texts
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    assert_eq!(
        broken(&list, None),
        ["factory/workers/builder: 11 accepted add-ons; a place holds at most 10"]
    );
    // A proposed or retired one doesn't count.
    let mut fewer = list.clone();
    let proposed = lesson("proposed", "Proposed.");
    let retired = "---\nstatus: retired\n---\nRetired.\n";
    fewer[10] = ("factory/workers/builder/lesson-01-p.md", &proposed);
    fewer.push(("factory/workers/builder/guide-12-r.md", retired));
    assert_eq!(reads(&fewer, None).len(), 12);
}

#[test]
fn a_number_used_twice_for_one_kind_in_one_place() {
    let retired = "---\nstatus: retired\n---\nOld.\n";
    assert_eq!(
        broken(
            &[
                ("factory/stages/build/guide-01-a.md", retired),
                ("factory/stages/build/guide-001-b.md", &accepted("New.")),
            ],
            None
        ),
        [
            "factory/stages/build/guide-001-b.md: number 01 of kind guide is also used by `factory/stages/build/guide-01-a.md` in this place; a number is never reused, retired files included",
            "factory/stages/build/guide-01-a.md: number 01 of kind guide is also used by `factory/stages/build/guide-001-b.md` in this place; a number is never reused, retired files included",
        ]
    );
    // Another kind, or another place, has numbers of its own.
    assert_eq!(
        reads(
            &[
                ("factory/stages/build/guide-01-a.md", &accepted("One.")),
                (
                    "factory/stages/build/lesson-01-b.md",
                    &lesson("accepted", "Two.")
                ),
                ("factory/workers/builder/guide-01-c.md", &accepted("Three.")),
            ],
            None
        )
        .len(),
        3
    );
}

#[test]
fn the_same_text_in_two_places() {
    assert_eq!(
        broken(
            &[
                (
                    "factory/roles/implement/guide-01-a.md",
                    &accepted("Run the  build\nfirst.")
                ),
                (
                    "factory/workers/builder/lesson-01-b.md",
                    &lesson("proposed", "  Run the build first.  ")
                ),
            ],
            None
        ),
        [
            "factory/roles/implement/guide-01-a.md: the same text as `factory/workers/builder/lesson-01-b.md` in another place; file it once, one level up",
            "factory/workers/builder/lesson-01-b.md: the same text as `factory/roles/implement/guide-01-a.md` in another place; file it once, one level up",
        ]
    );
    // A retired file's text is free again.
    assert_eq!(
        reads(
            &[
                (
                    "factory/roles/implement/guide-01-a.md",
                    "---\nstatus: retired\n---\nRun the build first.\n"
                ),
                (
                    "factory/workers/builder/guide-01-b.md",
                    &accepted("Run the build first.")
                ),
            ],
            None
        )
        .len(),
        2
    );
}

#[test]
fn a_review_place_without_an_owner_in_codeowners() {
    let list = [
        ("factory/roles/review/guide-01-a.md", accepted("Role.")),
        // `risk` has the role `review`.
        ("factory/workers/risk/guide-01-b.md", accepted("Worker.")),
        // `review-full` is run by `reviewer`, a review worker.
        (
            "factory/stages/review-full/guide-01-c.md",
            accepted("Stage."),
        ),
        // Not a review place.
        (
            "factory/workers/builder/guide-01-d.md",
            accepted("Builder."),
        ),
    ];
    let list: Vec<(&str, &str)> = list.iter().map(|(p, t)| (*p, t.as_str())).collect();
    let unowned = [
        "factory/roles/review: a review place without an owner in CODEOWNERS",
        "factory/stages/review-full: a review place without an owner in CODEOWNERS",
        "factory/workers/risk: a review place without an owner in CODEOWNERS",
    ];
    assert_eq!(broken(&list, None), unowned);
    assert_eq!(broken(&list, Some("/docs/ @owners\n")), unowned);
    assert_eq!(
        broken(&list, Some("/factory/roles/ @owners\n")),
        unowned[1..]
    );
    assert_eq!(reads(&list, Some("/factory/** @owners\n")).len(), 4);
}

#[test]
fn a_file_that_is_not_utf8() {
    let found = addons::read(
        &factory(),
        &[(
            "factory/roles/implement/guide-01-x.md".to_string(),
            vec![0xff, 0xfe],
        )],
        None,
    )
    .unwrap_err();
    assert_eq!(
        found.iter().map(Break::to_string).collect::<Vec<_>>(),
        ["factory/roles/implement/guide-01-x.md: is not UTF-8"]
    );
}

#[test]
fn every_break_is_reported_at_once() {
    let found = broken(
        &[
            ("factory/roles/tester/guide-01-x.md", &accepted("x")),
            ("factory/workers/builder/note-01-y.md", &accepted("y")),
            ("factory/roles/review/guide-01-z.md", &accepted("z")),
        ],
        None,
    );
    assert_eq!(found.len(), 3, "{found:#?}");
}

#[test]
fn a_kept_copy_is_read_without_codeowners() {
    let found = addons::read_kept(
        &factory(),
        &files(&[("factory/roles/review/guide-01-z.md", &accepted("z"))]),
    )
    .unwrap();
    assert_eq!(found.len(), 1);
}

#[test]
fn a_bad_x_addons_path_is_a_schema_error() {
    for path in [
        "/abs",
        "~/home",
        "a/../b",
        "..",
        ".git/x",
        ".claude",
        ".factory/addons",
        "with space",
    ] {
        let dir = fixture("addons-path");
        edit(
            &dir,
            "factory.yaml",
            "x-version: \"2.0.0\"\n",
            &format!(
                "x-version: \"2.0.0\"\nx-addons: {{ path: {} }}\n",
                serde_json::json!(path)
            ),
        );
        let loaded = profile::load(&dir);
        let errors: Vec<String> = loaded.diagnostics.iter().map(ToString::to_string).collect();
        assert_eq!(errors.len(), 1, "{path}: {errors:#?}");
        assert!(
            errors[0].starts_with("error[factory-schema] factory.yaml:7 /x-addons/path: "),
            "{path}: {errors:#?}"
        );
    }
    let dir = fixture("addons-extra-key");
    edit(
        &dir,
        "factory.yaml",
        "x-version: \"2.0.0\"\n",
        "x-version: \"2.0.0\"\nx-addons: { path: factory, other: 1 }\n",
    );
    assert!(profile::load(&dir).has_errors());
}

#[test]
fn a_trailing_slash_is_not_part_of_the_folder() {
    let dir = fixture("addons-slash");
    edit(
        &dir,
        "factory.yaml",
        "x-version: \"2.0.0\"\n",
        "x-version: \"2.0.0\"\nx-addons: { path: docs/factory/ }\n",
    );
    let loaded = profile::load(&dir);
    assert!(!loaded.has_errors(), "{:?}", loaded.diagnostics);
    assert_eq!(
        loaded.factory.unwrap().addons.as_deref(),
        Some("docs/factory")
    );
}

#[test]
fn the_route_target_addon_is_accepted() {
    let dir = fixture("addons-route");
    edit(
        &dir,
        "factory.yaml",
        "    agent-misbehaved: worker-prompt\n",
        "    agent-misbehaved: worker-prompt\n    stage-lesson: addon\n",
    );
    let loaded = profile::load(&dir);
    assert!(!loaded.has_errors(), "{:?}", loaded.diagnostics);
    edit(
        &dir,
        "factory.yaml",
        "stage-lesson: addon",
        "stage-lesson: add-on",
    );
    assert!(profile::load(&dir).has_errors());
}

//! `factory queue …` end to end (DESIGN §3), with a bare `origin` and the fake `gh`.

use super::*;

/// The product with an `origin` that has its `main`, and a factory whose tickets need examples.
fn env(name: &str) -> Env {
    let env = Env::new(name);
    let yaml = env.factory.join("factory.yaml");
    let text = fs::read_to_string(&yaml).unwrap();
    fs::write(
        &yaml,
        format!("{text}\nx-tickets:\n  files: \"docs/tickets/*.md\"\n  maxExamples: 5\n"),
    )
    .unwrap();
    let origin = env.origin();
    env.git_in(&origin, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    env.git(&["push", "-q", "origin", "main"]);
    env
}

/// Each run writes the file named after its ticket, or all the same one.
fn plays(shell: &str) -> Value {
    json!({
        "choice:start": choice("prepare"),
        "build": [{ "shell": shell, "write": { "status.txt": "ok\n" } }],
        "risk": risk(0.8),
    })
}

const OWN_FILE: &str = "echo built > $(git branch --show-current | tr / -).txt";
const SAME_FILE: &str = "git branch --show-current > price.txt";

fn ticket(title: &str) -> String {
    format!("# {title}\n\n**Examples**\n\n- Given a store, When asked, Then its price\n")
}

impl Env {
    /// A ticket the product has: its file is merged.
    fn add(&self, key: &str, more: &[&str]) {
        let path = format!("docs/tickets/{key}.md");
        fs::create_dir_all(self.repo.join("docs/tickets")).unwrap();
        fs::write(self.repo.join(&path), ticket(&format!("Price {key}"))).unwrap();
        self.git(&["add", "docs"]);
        self.git(&["commit", "-q", "-m", key]);
        self.git(&["push", "-q", "origin", "main"]);
        let mut args = vec!["queue", "add", "--input", &path];
        args.extend_from_slice(more);
        assert_eq!(self.ok(&args), format!("{key} is in the queue\n"));
    }

    fn queue_args<'a>(&'a self, more: &[&'a str]) -> Vec<&'a str> {
        let mut args = vec![
            "queue",
            "run",
            "--factory",
            self.factory.to_str().unwrap(),
            "--launcher",
            env!("CARGO_BIN_EXE_factory-test-worker"),
        ];
        args.extend_from_slice(more);
        args
    }

    /// Works through the queue until only a person can go on.
    fn work(&self, code: i32) -> Output {
        let output = self.run(&self.queue_args(&["--no-wait"]));
        assert_eq!(output.code, code, "{}\n{}", output.stdout, output.stderr);
        output
    }

    fn queue(&self) -> Value {
        let text = fs::read_to_string(self.repo.join(".factory/queue.json")).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    fn queued(&self, key: &str) -> Value {
        let queue = self.queue();
        let mut tickets = queue["tickets"].as_array().unwrap().iter();
        tickets.find(|t| t["key"] == key).unwrap().clone()
    }

    fn run_of(&self, key: &str) -> String {
        self.queued(key)["run"].as_str().unwrap().to_string()
    }

    /// Answers the merge gate of the ticket's run.
    fn approve(&self, key: &str) {
        let run = self.run_of(key);
        let gate = self.wait_item(&run, "gate", "merge");
        self.answer(gate["id"].as_str().unwrap(), "merge", None);
    }

    /// Merges a run's branch on `origin`, as the button on GitHub does.
    fn merge(&self, run: &str, how: &str) {
        let clone = self.root.join(format!("merge-{run}"));
        let origin = self.root.join("origin.git");
        self.git_in(
            &self.root,
            &[
                "clone",
                "-q",
                origin.to_str().unwrap(),
                clone.to_str().unwrap(),
            ],
        );
        let who = ["-c", "user.name=O", "-c", "user.email=o@example.com"];
        let branch = format!("origin/factory/{run}");
        let mut merge = who.to_vec();
        merge.extend(["merge", "-q", how, &branch]);
        self.git_in(&clone, &merge);
        if how == "--squash" {
            let mut commit = who.to_vec();
            commit.extend(["commit", "-q", "-m", "squashed"]);
            self.git_in(&clone, &commit);
            self.pull(run, "merged", json!(true));
            self.pull(run, "state", json!("closed"));
        }
        self.git_in(&clone, &["push", "-q", "origin", "main"]);
    }

    /// Changes the fake GitHub's pull request of a run.
    fn pull(&self, run: &str, field: &str, value: Value) {
        let file = self.root.join("gh.jsonl.pulls");
        let mut pulls: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        let head = format!("factory/{run}");
        let mut all = pulls.as_array_mut().unwrap().iter_mut();
        all.find(|p| p["head"]["ref"] == head.as_str()).unwrap()[field] = value;
        fs::write(&file, pulls.to_string()).unwrap();
    }
}

#[test]
fn tickets_are_built_in_order_and_one_that_needs_another_starts_from_its_merge() {
    let env = env("queue-order");
    env.plays(plays(OWN_FILE));
    env.add("P-1", &[]);
    env.add("P-2", &["--after", "P-1"]);
    env.add("P-3", &[]);
    // The queue takes what `origin` has, whatever this checkout is on.
    env.git(&["checkout", "-q", "-b", "mine"]);
    fs::write(env.repo.join("mine.txt"), "mine\n").unwrap();
    env.git(&["add", "."]);
    env.git(&["commit", "-q", "-m", "mine"]);

    // P-1 stops at its gate, which makes place for P-3; P-2 waits for the merge.
    let out = env.work(4).stdout;
    assert!(out.contains("P-2 waits until P-1 is merged"), "{out}");
    let (first, third) = (env.run_of("P-1"), env.run_of("P-3"));
    assert!(first < third, "{first} {third}");
    assert_eq!(env.queued("P-2")["run"], Value::Null);
    assert_eq!(env.state(&first)["ticket"], "P-1");
    let main = env.git(&["rev-parse", "origin/main"]).trim().to_string();
    assert_eq!(env.state(&first)["base"], main);

    env.approve("P-1");
    let out = env.work(4).stdout;
    let pull = "P-1 is ready to merge: https://github.example/flock/price-service/pull/7";
    assert!(out.contains(pull), "{out}");
    assert_eq!(env.queued("P-2")["run"], Value::Null);
    let opened = env.gh_calls();
    let opened = opened.iter().find(|c| c["stdin"] != "").unwrap();
    assert!(
        opened["stdin"]
            .as_str()
            .unwrap()
            .contains("\"base\":\"main\"")
    );

    env.merge(&first, "--no-ff");
    let out = env.work(4).stdout;
    assert!(out.contains("P-1 is merged"), "{out}");
    let second = env.state(&env.run_of("P-2"));
    let main = env.git(&["rev-parse", "origin/main"]).trim().to_string();
    assert_eq!(second["base"], main);
    let listed = env.ok(&["queue", "list"]);
    assert!(listed.contains("P-2 waits for your answer"), "{listed}");
    assert!(listed.contains("1 merged"), "{listed}");
    assert!(
        listed.contains("nobody works through the queue"),
        "{listed}"
    );
    // Nothing here changed under the person's hands.
    assert_eq!(env.git(&["branch", "--show-current"]).trim(), "mine");
    assert_eq!(env.git(&["status", "--porcelain"]), "");
}

#[test]
fn no_more_tickets_are_built_at_once_than_asked_for() {
    for parallel in ["1", "2"] {
        let env = env(&format!("queue-parallel-{parallel}"));
        // Each build says it is there, and how many are.
        let seen = env.root.join("seen");
        fs::create_dir_all(&seen).unwrap();
        let dir = seen.display();
        env.plays(plays(&format!(
            "touch {dir}/$$; ls {dir} | grep -c -v count >> {dir}/count; sleep 1; rm {dir}/$$"
        )));
        for key in ["P-1", "P-2", "P-3"] {
            env.add(key, &[]);
        }
        let output = env.run(&env.queue_args(&["--no-wait", "--parallel", parallel]));
        assert_eq!(output.code, 4, "{}{}", output.stdout, output.stderr);
        let counts = fs::read_to_string(seen.join("count")).unwrap();
        assert_eq!(counts.lines().count(), 3, "{counts}");
        assert_eq!(counts.lines().max(), Some(parallel), "{counts}");
    }
}

#[test]
fn a_pull_request_that_conflicts_is_built_again_from_the_latest() {
    let env = env("queue-conflict");
    env.plays(plays(SAME_FILE));
    env.add("P-1", &[]);
    env.add("P-2", &[]);
    env.work(4);
    env.approve("P-1");
    env.approve("P-2");
    env.work(0);
    let (first, old) = (env.run_of("P-1"), env.run_of("P-2"));
    // A squash leaves none of the run's commits behind: GitHub says that it is merged.
    env.merge(&first, "--squash");

    let out = env.work(4).stdout;
    assert!(out.contains("P-1 is merged"), "{out}");
    let new = env.run_of("P-2");
    assert_ne!(new, old);
    assert_eq!(env.queued("P-2")["earlier"], json!([old]));
    let main = env.git(&["rev-parse", "origin/main"]).trim().to_string();
    assert_eq!(env.state(&new)["base"], main);
    let calls = env.gh_calls();
    let sent = |text: &str| {
        calls
            .iter()
            .any(|c| c["stdin"].as_str().unwrap().contains(text))
    };
    assert!(sent(r#"{"state":"closed"}"#), "{calls:?}");
    assert!(sent("The factory builds P-2 again"), "{calls:?}");
}

#[test]
fn somebody_elses_work_on_a_pull_request_is_not_thrown_away() {
    let env = env("queue-theirs");
    env.plays(plays(SAME_FILE));
    env.add("P-1", &[]);
    env.add("P-2", &[]);
    env.work(4);
    env.approve("P-1");
    env.approve("P-2");
    env.work(0);
    let (first, second) = (env.run_of("P-1"), env.run_of("P-2"));
    let clone = env.root.join("theirs");
    let origin = env.root.join("origin.git");
    let branch = format!("factory/{second}");
    let args = [
        "clone",
        "-q",
        "-b",
        &branch,
        origin.to_str().unwrap(),
        clone.to_str().unwrap(),
    ];
    env.git_in(&env.root, &args);
    let who = ["-c", "user.name=O", "-c", "user.email=o@example.com"];
    let commit = ["commit", "-q", "--allow-empty", "-m", "theirs"];
    env.git_in(&clone, &[&who[..], &commit[..]].concat());
    env.git_in(&clone, &["push", "-q", "origin", &branch]);
    env.merge(&first, "--no-ff");

    env.work(0);
    assert_eq!(env.run_of("P-2"), second);

    // Closed by a person, it is theirs to say what happens; opened again it is back.
    env.pull(&second, "state", json!("closed"));
    let out = env.work(0).stdout;
    assert!(out.contains("P-2 was closed without a merge"), "{out}");
    env.pull(&second, "state", json!("open"));
    let out = env.work(0).stdout;
    assert!(out.contains("P-2 is ready to merge"), "{out}");
}

#[test]
fn what_is_no_ticket_yet_is_refined_and_its_tickets_take_its_place() {
    let env = env("queue-refine");
    env.plays(json!({
        "choice:start": choice("ticket"),
        "ticket": [{ "write": {
            "docs/tickets/SR-10.md": ticket("Second"),
            "docs/tickets/SR-9.md": ticket("First"),
            "docs/adr/0001.md": "Prices are in euro.\n",
        } }],
    }));
    let vague = [
        "queue",
        "add",
        "PROJ-12",
        "--idea",
        "# Show prices\n\nPer store.",
    ];
    env.ok(&vague);
    // However clear: nobody held it against what the product decided.
    let clear = ticket("Show shops");
    env.ok(&["queue", "add", "PROJ-13", "--idea", &clear]);
    env.add("P-2", &["--after", "PROJ-12"]);
    env.add("P-3", &["--build-after", "P-2"]);

    let out = env.work(4).stdout;
    assert!(
        out.contains("PROJ-13 waits until PROJ-12 is merged"),
        "{out}"
    );
    env.ok(&["queue", "remove", "PROJ-13"]);
    let run = env.run_of("PROJ-12");
    let state = env.state(&run);
    assert_eq!(state["ticket"], Value::Null);
    assert_eq!(state["input"], "PROJ-12: Show prices\n\nPer store.");
    let gate = env.wait_item(&run, "gate", "ticket");
    env.answer(gate["id"].as_str().unwrap(), "approved", None);
    let out = env.work(0).stdout;
    assert!(
        out.contains("PROJ-12 is written out, its tickets are ready to merge"),
        "{out}"
    );
    env.merge(&run, "--no-ff");

    env.plays(plays(OWN_FILE));
    let out = env.work(4).stdout;
    assert!(out.contains("PROJ-12 is merged, as SR-9, SR-10"), "{out}");
    assert!(out.contains("SR-10 waits until SR-9 is merged"), "{out}");
    assert!(out.contains("P-2 waits until PROJ-12 is merged"), "{out}");
    assert!(out.contains("P-3 waits until P-2 is merged"), "{out}");
    let first = env.state(&env.run_of("SR-9"));
    assert_eq!(first["ticket"], "SR-9");
    assert_eq!(first["input"], ticket("First"));
    assert_eq!(first["input_file"], "docs/tickets/SR-9.md");
}

#[test]
fn a_ticket_that_failed_is_said_and_built_again_when_asked() {
    let env = env("queue-failed");
    env.plays(json!({
        "choice:start": choice("prepare"),
        "prepare": [{ "exit": 1 }],
    }));
    env.add("P-1", &[]);
    let out = env.work(4);
    // The rounds are used up: the runtime asks, and `stop` ends the run.
    let run = env.run_of("P-1");
    let open = env.questions(&run);
    assert_eq!(open.len(), 1, "{}", out.stdout);
    let refused = env.run(&["queue", "again", "P-1"]);
    assert_eq!(refused.code, 1);
    assert!(refused.stderr.contains("is not over"), "{}", refused.stderr);
    env.answer(open[0]["id"].as_str().unwrap(), "stop", None);
    let out = env.work(1).stdout;
    assert!(out.contains("P-1 failed: "), "{out}");
    assert!(out.contains("factory queue again P-1"), "{out}");

    env.plays(plays(OWN_FILE));
    env.ok(&["queue", "again", "P-1"]);
    env.work(4);
    assert_ne!(env.run_of("P-1"), run);
}

#[test]
fn the_queue_waits_for_answers_and_ctrl_c_leaves_everything_to_go_on() {
    let env = env("queue-foreground");
    let mut script = plays(OWN_FILE);
    script["qa-run"] = json!([{ "sleep_ms": 30000 }, {}]);
    env.plays(script);
    env.add("P-1", &[]);
    let args = env.queue_args(&[]);
    let (out, err) = (env.root.join("q.out"), env.root.join("q.err"));
    let start = || Background {
        child: common::Spawned(
            env.factory_command(&env.repo, &args)
                .stdout(File::create(&out).unwrap())
                .stderr(File::create(&err).unwrap())
                .spawn()
                .unwrap(),
        ),
        out: out.clone(),
        err: err.clone(),
    };
    let queue = start();
    wait_for("the third stage", || {
        env.calls("qa-run").first().map(|_| ())
    });
    let run = env.run_of("P-1");
    let second = env.run(&args);
    assert_eq!(second.code, 2);
    assert!(second.stderr.contains("already"), "{}", second.stderr);
    let listed = env.ok(&["queue", "list"]);
    assert!(listed.contains("P-1 is being built: qa-run"), "{listed}");
    assert!(!listed.contains("nobody works"), "{listed}");

    let pid = queue.child.id().to_string();
    assert!(
        Command::new("kill")
            .args(["-INT", &pid])
            .status()
            .unwrap()
            .success()
    );
    let stopped = queue.wait();
    assert_eq!(stopped.code, 3, "{}{}", stopped.stdout, stopped.stderr);
    let status = env.ok(&["run", "status", &run]);
    assert!(status.contains("interrupted"), "{status}");

    // It goes on, waits at the gate with nobody driving, and hears the answer.
    let queue = start();
    wait_for("the question", || {
        let text = fs::read_to_string(&out).unwrap();
        text.contains("factory run answer").then_some(())
    });
    env.approve("P-1");
    wait_for("the pull request", || {
        let text = fs::read_to_string(&out).unwrap();
        text.contains("P-1 is ready to merge").then_some(())
    });
    drop(queue);
    assert_eq!(env.of(&run, "run-created").len(), 1);
}

/// A queue runs for days, and an update puts a new program in place of the one it was started from.
#[test]
fn a_queue_goes_on_after_the_factory_was_updated() {
    let env = env("queue-updated");
    env.plays(plays(OWN_FILE));
    env.add("P-1", &[]);
    let built = env!("CARGO_BIN_EXE_factory");
    let installed = env.root.join("installed");
    fs::create_dir(&installed).unwrap();
    let program = installed.join("factory");
    // `cp` and not this process: a test next to this one that starts a program while the copy is
    // still open for writing keeps it open, and then nothing can run it.
    let copy = |to: &Path| {
        let copied = Command::new("cp").arg(built).arg(to).status().unwrap();
        assert!(copied.success());
    };
    copy(&program);
    let (out, err) = (env.root.join("q.out"), env.root.join("q.err"));
    let queue = Background {
        child: common::Spawned(
            env.command(program.to_str().unwrap(), &env.repo)
                .args(env.queue_args(&["--isolation", "none"]))
                .stdout(File::create(&out).unwrap())
                .stderr(File::create(&err).unwrap())
                .spawn()
                .unwrap(),
        ),
        out: out.clone(),
        err,
    };
    wait_for("the question", || {
        let text = fs::read_to_string(&out).unwrap();
        text.contains("factory run answer").then_some(())
    });

    // As `cargo install` does it: written next to it, then moved over it.
    let new = installed.join("factory.new");
    copy(&new);
    fs::rename(&new, &program).unwrap();
    env.approve("P-1");
    wait_for("the queue to go on", || {
        let text = fs::read_to_string(&out).unwrap();
        assert!(!text.contains("can't go on"), "{text}");
        text.contains("P-1 is ready to merge").then_some(())
    });
    drop(queue);
}

#[test]
fn a_usage_limit_lets_the_whole_queue_wait() {
    let env = env("queue-limit");
    let mut script = plays(OWN_FILE);
    script["qa-run"] = json!([{ "exit": 143 }]);
    env.plays(script);
    env.add("P-1", &[]);
    env.add("P-2", &[]);
    let out = env.work(3).stdout;
    assert!(out.contains("the queue goes on in 15 minutes"), "{out}");
    assert_eq!(env.queued("P-2")["run"], Value::Null);
}

#[test]
fn what_cannot_start_says_why_and_holds_nothing_else_up() {
    let env = env("queue-trouble");
    env.plays(plays(OWN_FILE));
    env.add("P-1", &[]);
    let refused = env.run(&["queue", "add", "P-1", "--idea", "x"]);
    assert_eq!(refused.code, 1);
    assert!(refused.stderr.contains("already"), "{}", refused.stderr);
    env.add("P-2", &[]);
    // Somebody started that ticket by hand.
    let text = ticket("Price P-1");
    let factory = env.factory.to_str().unwrap();
    env.ok(&["run", "start", factory, "--idea", &text, "--ticket", "P-1"]);

    let out = env.work(4).stdout;
    assert!(out.contains("P-1 can't go on: "), "{out}");
    assert!(out.contains("P-2 waits for your answer"), "{out}");
    let listed = env.ok(&["queue", "list"]);
    assert!(listed.contains("P-1 can't go on: "), "{listed}");
    env.ok(&["queue", "remove", "P-1"]);
    let refused = env.run(&["queue", "remove", "P-2"]);
    assert_eq!(refused.code, 1);
}

#[test]
fn an_agent_may_fill_the_queue_but_not_work_through_it_and_a_worker_may_do_neither() {
    let mut env = env("queue-who");
    env.extra_env = vec![("CLAUDECODE", "1".into())];
    env.add("P-1", &[]);
    let refused = env.run(&env.queue_args(&["--no-wait"]));
    assert_eq!(refused.code, 2);
    assert!(refused.stderr.contains("CLAUDECODE"), "{}", refused.stderr);
    env.extra_env = vec![(runtime::CONFINED, "1".into())];
    for args in [["again", "P-1"], ["remove", "P-1"]] {
        let refused = env.run(&["queue", args[0], args[1]]);
        assert_eq!(refused.code, 2);
        assert!(refused.stderr.contains("worker"), "{}", refused.stderr);
    }
    assert_eq!(env.run(&["queue", "add", "P-2", "--idea", "x"]).code, 2);
    assert_eq!(env.queue()["tickets"].as_array().unwrap().len(), 1);
}

#[test]
fn a_watch_waits_for_the_queue_and_says_to_go_on_watching() {
    let env = env("queue-watch");
    env.plays(plays(OWN_FILE));
    let nothing = env.run(&["watch", "--until-waiting"]);
    assert_eq!(nothing.code, 2, "{}", nothing.stdout);
    env.add("P-1", &[]);
    env.add("P-2", &["--after", "P-1"]);
    let out = env.root.join("w.out");
    let watch = Background {
        child: common::Spawned(
            env.factory_command(&env.repo, &["watch", "--until-waiting"])
                .stdout(File::create(&out).unwrap())
                .stderr(File::create(env.root.join("w.err")).unwrap())
                .spawn()
                .unwrap(),
        ),
        out,
        err: env.root.join("w.err"),
    };
    env.work(4);
    let heard = watch.wait();
    assert_eq!(heard.code, 0, "{}", heard.stderr);
    assert!(
        heard.stdout.contains("gate merge of merge"),
        "{}",
        heard.stdout
    );
}

/// In a terminal of Orca each ticket's worktree has a card there, which says how it stands.
#[test]
fn in_orca_the_card_of_each_ticket_follows_it() {
    use std::os::unix::fs::PermissionsExt;
    let env = env("queue-orca");
    // Long enough to be seen building.
    env.plays(plays(&format!("sleep 2; {OWN_FILE}")));
    env.add("P-1", &[]);
    let told = env.root.join("orca.log");
    let orca = env.root.join("orca");
    // The first call fails, as when Orca doesn't know the new worktree yet.
    let script = format!(
        "#!/bin/sh\necho noise\nif [ ! -e '{0}' ]; then : > '{0}'; exit 1; fi\nfor a; do printf '%s|' \"$a\"; done >> '{0}'\necho >> '{0}'\n",
        told.display()
    );
    fs::write(&orca, script).unwrap();
    fs::set_permissions(&orca, fs::Permissions::from_mode(0o755)).unwrap();
    let work = |code: i32| {
        let output = env
            .factory_command(&env.repo, &env.queue_args(&["--no-wait"]))
            .env("ORCA_CLI_COMMAND", &orca)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        assert!(!String::from_utf8_lossy(&output.stdout).contains("noise"));
        fs::read_to_string(&told).unwrap()
    };

    let text = work(4);
    let run = env.run_of("P-1");
    let card = format!(
        "worktree|set|--worktree=path:{}|--display-name=P-1 Price P-1|",
        env.repo
            .join(".factory/runs")
            .join(&run)
            .join("worktree")
            .display()
    );
    assert!(text.lines().all(|line| line.starts_with(&card)), "{text}");
    assert!(text.contains("|--comment=building: "), "{text}");
    let last = text.lines().last().unwrap();
    assert!(
        last.ends_with("|--comment=waits for your answer|--workspace-status=in-progress|--unread|"),
        "{text}"
    );

    env.approve("P-1");
    let text = work(0);
    let last = text.lines().last().unwrap();
    assert!(
        last.contains("|--comment=ready to merge: http")
            && last.contains("|--workspace-status=in-review|--pr="),
        "{text}"
    );

    env.merge(&run, "--no-ff");
    let text = work(0);
    let last = text.lines().last().unwrap();
    assert!(
        last.contains("|--comment=merged|--workspace-status=completed|"),
        "{text}"
    );
    // What was merged before is no news.
    assert_eq!(work(0), text);
}

#[test]
fn a_ticket_that_runs_past_the_time_limit_is_split_and_not_tried_again() {
    let env = env("queue-outgrown");
    let yaml = env.factory.join("factory.yaml");
    let text = fs::read_to_string(&yaml).unwrap();
    // Long enough for what does nothing, also on a busy machine.
    fs::write(&yaml, format!("{text}\nx-limits: {{ timeout: 8 }}\n")).unwrap();
    env.plays(json!({
        "choice:start": [choice("prepare")[0], choice("ticket")[0]],
        "build": [{ "shell": "sleep 60" }],
        "ticket": [{ "write": {
            "docs/tickets/P-1.md": ticket("The first half"),
            "docs/tickets/P-3.md": ticket("The other half"),
        } }],
    }));
    env.add("P-1", &[]);
    env.add("P-2", &["--after", "P-1"]);

    let out = env.work(4).stdout;
    let said = "P-1 waits its turn, to be split: it ran past the time limit in `build`";
    assert!(out.contains(said), "{out}");
    let queued = env.queued("P-1");
    let old = queued["earlier"][0].as_str().unwrap();
    assert_eq!(env.state(old)["status"], "failed");
    let builds = env.of(old, "worker-exited");
    let builds = builds.iter().filter(|exit| exit["stage"] == "build");
    assert_eq!(builds.count(), 1, "more time is not what it needs");

    // The ticket writer gets it, with why and with what was built.
    let run = env.run_of("P-1");
    let state = env.state(&run);
    assert_eq!(state["ticket"], Value::Null);
    let input = state["input"].as_str().unwrap();
    for part in [
        "Price P-1",
        "time limit",
        "as few tickets as",
        &format!("factory/{old}"),
    ] {
        assert!(input.contains(part), "{part}: {input}");
    }
    let gate = env.wait_item(&run, "gate", "ticket");
    env.answer(gate["id"].as_str().unwrap(), "approved", None);
    env.work(0);
    env.merge(&run, "--no-ff");

    fs::write(&yaml, text).unwrap();
    env.plays(plays(OWN_FILE));
    let out = env.work(4).stdout;
    assert!(out.contains("P-3 waits until P-1 is merged"), "{out}");
    let halved = env.queued("P-1");
    assert_eq!(halved["outgrew"], Value::Null);
    assert_eq!(env.state(&env.run_of("P-1"))["ticket"], "P-1");
}

#[test]
fn a_person_has_a_ticket_split_before_it_is_built() {
    let env = env("queue-split");
    env.plays(json!({
        "choice:start": [choice("ticket")[0]],
        "ticket": [{ "write": {
            "docs/tickets/P-1.md": ticket("The first half"),
            "docs/tickets/P-3.md": ticket("The other half"),
        } }],
    }));
    env.add("P-1", &[]);
    env.add("P-2", &["--after", "P-1"]);

    let out = env.ok(&["queue", "split", "P-1"]);
    assert!(out.contains("P-1 will be split"), "{out}");
    let out = env.ok(&["queue", "list"]);
    assert!(
        out.contains("P-1 waits its turn, to be split: you asked for it"),
        "{out}"
    );

    env.work(4);
    let run = env.run_of("P-1");
    let state = env.state(&run);
    assert_eq!(state["ticket"], Value::Null, "it is not built as it is");
    let input = state["input"].as_str().unwrap();
    for part in [
        "Price P-1",
        "too big for one run",
        "the first under the key P-1",
    ] {
        assert!(input.contains(part), "{part}: {input}");
    }
    assert!(!input.contains("time limit in"), "nothing ran: {input}");
    let gate = env.wait_item(&run, "gate", "ticket");
    env.answer(gate["id"].as_str().unwrap(), "approved", None);
    env.work(0);
    env.merge(&run, "--no-ff");

    env.plays(plays(OWN_FILE));
    let out = env.work(4).stdout;
    assert!(out.contains("P-3 waits until P-1 is merged"), "{out}");
    assert_eq!(env.queued("P-1")["split"], Value::Null);
    assert_eq!(env.state(&env.run_of("P-1"))["ticket"], "P-1");
}

#[test]
fn a_person_moves_a_ticket_forward() {
    let env = env("queue-move");
    env.plays(plays(OWN_FILE));
    env.add("P-1", &[]);
    env.add("P-2", &["--after", "P-1"]);
    env.add("P-3", &["--after", "P-2"]);

    let out = env.ok(&["queue", "move", "P-3", "--after", "P-1"]);
    assert_eq!(out, "P-3 comes after P-1\n");
    let out = env.ok(&["queue", "list"]);
    assert!(out.contains("P-3 waits until P-1 is merged"), "{out}");
    assert!(out.contains("P-2 waits until P-3 is merged"), "{out}");

    let refused = env.run(&["queue", "move", "P-1", "--after", "P-9"]);
    assert_eq!(refused.code, 1, "{}", refused.stderr);
    assert!(
        refused.stderr.contains("P-9 is not in the queue"),
        "{}",
        refused.stderr
    );
}

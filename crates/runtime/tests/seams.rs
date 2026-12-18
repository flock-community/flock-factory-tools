//! The real implementations behind the small seams: clock, ids, process table and its lock.

mod common;

use std::collections::HashSet;

use common::World;
use runtime::{
    Clock, Driver, Ids, Processes, Progress, PsProcesses, RandomIds, Seams, SystemClock,
};
use serde_json::Value;

#[test]
fn the_system_clock_writes_rfc_3339() {
    let now = SystemClock.now();
    assert!(orf::instant(&now).is_some(), "{now}");
    assert!(now.ends_with('Z'));
}

#[test]
fn session_ids_are_distinct_uuids() {
    let ids: HashSet<String> = (0..200).map(|_| RandomIds.session_id()).collect();
    assert_eq!(ids.len(), 200);
    for id in &ids {
        let parts: Vec<&str> = id.split('-').collect();
        let lengths: Vec<usize> = parts.iter().map(|part| part.len()).collect();
        assert_eq!(lengths, [8, 4, 4, 4, 12], "{id}");
        assert!(
            id.chars().all(|c| c == '-' || c.is_ascii_hexdigit()),
            "{id}"
        );
        assert!(parts[2].starts_with('4'), "{id}");
        assert!(matches!(&parts[3][..1], "8" | "9" | "a" | "b"), "{id}");
    }
}

#[test]
fn ps_knows_this_process_and_not_one_that_is_gone() {
    let processes = PsProcesses;
    let own = processes.own_pid();
    assert_eq!(own, std::process::id());
    let started = processes.start_time(own).unwrap();
    assert!(started.as_deref().is_some_and(|text| !text.is_empty()));
    assert_eq!(processes.start_time(own).unwrap(), started, "stable");

    let mut child = std::process::Command::new("true").spawn().unwrap();
    let pid = child.id();
    child.wait().unwrap();
    assert_eq!(processes.start_time(pid).unwrap(), None);
}

#[test]
fn the_lock_holds_the_real_process_and_is_released() {
    let w = World::new("real-lock");
    w.launcher.choose("ticket");
    let lock = w.store.dir().join("lock");
    let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let (path, written) = (lock.clone(), seen.clone());
    w.launcher.then("ticket", move |_| {
        *written.lock().unwrap() = std::fs::read_to_string(&path).unwrap();
        common::done("tickets written")
    });

    let seams = Seams {
        processes: &PsProcesses,
        ..w.seams()
    };
    let mut driver = Driver::open(&w.factory, w.store.clone(), seams).unwrap();
    assert_eq!(driver.drive().unwrap(), Progress::Waiting);

    let held: Value = serde_json::from_str(&seen.lock().unwrap()).unwrap();
    assert_eq!(held["pid"], std::process::id());
    assert_eq!(
        held["started"].as_str(),
        PsProcesses
            .start_time(std::process::id())
            .unwrap()
            .as_deref()
    );
    assert!(!lock.exists());

    // A lock left by a process that is gone: `drive` refuses, `resume` takes it over.
    std::fs::write(
        &lock,
        r#"{"pid":4000000,"started":"Thu Jan  1 00:00:00 1970"}"#,
    )
    .unwrap();
    assert!(driver.drive().is_err());
    assert_eq!(driver.resume().unwrap(), Progress::Waiting);
    assert!(!lock.exists());
}

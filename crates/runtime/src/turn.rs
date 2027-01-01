//! Checks one after the other, on the whole machine (DESIGN §3): a build takes every core there is,
//! so runs beside each other whose checks go at once all pass their time limits.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::seam::{CommandRequest, CommandResult, Commands, SeamResult};

const POLL: Duration = Duration::from_millis(500);
/// A wait shorter than this explains nothing.
const WORTH_SAYING: Duration = Duration::from_secs(5);
/// What one build is counted for.
const CORES: usize = 8;

/// How many checks go at once when nobody says: one for every eight cores.
pub fn checks_at_once() -> usize {
    std::thread::available_parallelism().map_or(1, |cores| (cores.get() / CORES).max(1))
}

/// The folder in the user's cache where the drivers of this machine take turns.
pub fn turns_dir() -> io::Result<PathBuf> {
    Ok(crate::confine::cache_dir()?.join("checks"))
}

/// Runs what `commands` runs, at most `places` at once among all who share `dir`.
pub struct InTurn<'a, C> {
    pub commands: C,
    pub dir: PathBuf,
    pub places: usize,
    /// Set when the driver has to stop: then the wait ends too.
    pub stop: &'a AtomicBool,
}

impl<C: Commands> Commands for InTurn<'_, C> {
    fn run(&self, request: &CommandRequest) -> SeamResult<CommandResult> {
        let since = Instant::now();
        let Some(_turn) = take(&self.dir, self.places, self.stop)? else {
            return Ok(CommandResult {
                interrupted: true,
                ..CommandResult::default()
            });
        };
        let waited = since.elapsed();
        let mut result = self.commands.run(request)?;
        if waited >= WORTH_SAYING {
            let said = format!(
                "[factory: waited {} s for another check on this machine]\n",
                waited.as_secs()
            );
            result.output.insert_str(0, &said);
        }
        Ok(result)
    }
}

/// Waits for a free place, which is held until the file is dropped or the process ends. `None`
/// once `stop` is set.
fn take(dir: &Path, places: usize, stop: &AtomicBool) -> io::Result<Option<File>> {
    fs::create_dir_all(dir)?;
    loop {
        for place in 0..places.max(1) {
            let mut options = OpenOptions::new();
            let file = options.create(true).append(true);
            let file = file.open(dir.join(format!("{place}.lock")))?;
            match file.try_lock() {
                Ok(()) => return Ok(Some(file)),
                Err(TryLockError::WouldBlock) => {}
                Err(TryLockError::Error(error)) => return Err(error),
            }
        }
        if stop.load(Ordering::SeqCst) {
            return Ok(None);
        }
        sleep(POLL);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    struct Counting(AtomicUsize, AtomicUsize);

    impl Commands for &Counting {
        fn run(&self, _: &CommandRequest) -> SeamResult<CommandResult> {
            let now = self.0.fetch_add(1, Ordering::SeqCst) + 1;
            self.1.fetch_max(now, Ordering::SeqCst);
            sleep(Duration::from_millis(50));
            self.0.fetch_sub(1, Ordering::SeqCst);
            Ok(CommandResult {
                passed: true,
                ..CommandResult::default()
            })
        }
    }

    fn request() -> CommandRequest {
        CommandRequest {
            command: "true".into(),
            timeout: None,
            worktree: PathBuf::new(),
            env: Vec::new(),
            input: None,
        }
    }

    #[test]
    fn no_more_checks_go_at_once_than_there_are_places() {
        for places in [1, 2] {
            let name = format!("factory-turns-{}-{places}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            let (counting, stop) = (Counting(0.into(), 0.into()), AtomicBool::new(false));
            std::thread::scope(|scope| {
                for _ in 0..4 {
                    scope.spawn(|| {
                        let commands = InTurn {
                            commands: &counting,
                            dir: dir.clone(),
                            places,
                            stop: &stop,
                        };
                        assert!(commands.run(&request()).unwrap().passed);
                    });
                }
            });
            assert!(counting.1.load(Ordering::SeqCst) <= places);
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_driver_that_stops_does_not_wait_for_its_turn() {
        let dir = std::env::temp_dir().join(format!("factory-turns-{}-stop", std::process::id()));
        let held = take(&dir, 1, &AtomicBool::new(false)).unwrap();
        assert!(held.is_some());
        let stop = AtomicBool::new(true);
        let commands = InTurn {
            commands: &Counting(0.into(), 0.into()),
            dir: dir.clone(),
            places: 1,
            stop: &stop,
        };
        let result = commands.run(&request()).unwrap();
        assert!(result.interrupted && !result.passed);
        stop.store(false, Ordering::SeqCst);
        drop(held);
        assert!(commands.run(&request()).unwrap().passed);
        fs::remove_dir_all(dir).unwrap();
    }
}

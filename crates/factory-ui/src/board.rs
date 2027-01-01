//! What is on the disk, read again only when it changed.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use profile::Factory;
use runtime::{DriverLock, Look, Phase, PsProcesses, Queue, QueueFile, Share, Stats, Store};

use crate::discover::{Product, Roots, slug, unique};

/// Between two searches for products.
const SEARCH_EVERY: Duration = Duration::from_secs(10);
/// Between two looks at whether somebody works: at the process table, and at the queue's lock,
/// which a look holds for a moment.
const ALIVE_EVERY: Duration = Duration::from_secs(4);
/// Between two readings of a factory that can be edited.
const FACTORY_EVERY: Duration = Duration::from_secs(30);
/// A worker's `pid` file is written a moment after its stage has started.
const PID_GRACE: u64 = 3_000;

/// Everything the page can show.
pub struct Board {
    roots: Roots,
    products: Kept<Arc<Vec<Product>>>,
    runs: HashMap<PathBuf, (Stamp, Arc<Read>)>,
    factories: HashMap<PathBuf, (Instant, bool, Loaded)>,
    drivers: HashMap<PathBuf, (Instant, DriverLock)>,
    worked: HashMap<PathBuf, (Instant, bool)>,
}

type Kept<T> = Option<(Instant, T)>;
/// A factory, or why it can't be read.
pub(crate) type Loaded = Arc<Result<Factory, String>>;

/// What a run's files looked like when they were read.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    events: Option<(u64, SystemTime)>,
    answers: Option<SystemTime>,
}

/// A run's files, and what is counted from them.
pub(crate) enum Read {
    /// It is just being created.
    New,
    Broken(String),
    Run(Box<Seen>),
}

pub(crate) struct Seen {
    pub look: Look,
    pub stats: Stats,
    /// What all its agents took.
    pub total: Share,
    /// When it was created, last changed, and ended, in milliseconds since the epoch.
    pub began: Option<u64>,
    pub last: Option<u64>,
    pub ended: Option<u64>,
    pub answered: bool,
}

/// A factory that has a page.
#[derive(Clone)]
pub(crate) struct Known {
    pub id: String,
    pub name: String,
    pub version: String,
    pub dir: PathBuf,
}

impl Board {
    pub fn new(roots: Roots) -> Board {
        Board {
            roots,
            products: None,
            runs: HashMap::new(),
            factories: HashMap::new(),
            drivers: HashMap::new(),
            worked: HashMap::new(),
        }
    }

    pub(crate) fn products(&mut self) -> Arc<Vec<Product>> {
        if let Some((at, products)) = &self.products
            && at.elapsed() < SEARCH_EVERY
        {
            return products.clone();
        }
        let products = Arc::new(self.roots.products());
        self.products = Some((Instant::now(), products.clone()));
        products
    }

    /// Every run of the product, by id, the newest first.
    pub(crate) fn runs(&mut self, product: &Product) -> Vec<(String, Store, Arc<Read>)> {
        let entries = fs::read_dir(product.repo.join(".factory/runs"));
        let mut found: Vec<(String, Store)> = entries
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let id = entry.file_name().into_string().ok()?;
                // As the runtime names them; and what is no name of a run can't be asked for.
                let named = slug(&id) == id && !id.starts_with('.');
                (named && entry.path().is_dir()).then(|| (id, Store::open(entry.path())))
            })
            .collect();
        found.sort_by(|a, b| b.0.cmp(&a.0));
        found
            .into_iter()
            .map(|(id, store)| {
                let read = self.read(&store);
                (id, store, read)
            })
            .collect()
    }

    fn read(&mut self, store: &Store) -> Arc<Read> {
        let stamp = Stamp {
            events: fs::metadata(store.dir().join("events.jsonl"))
                .ok()
                .and_then(|file| Some((file.len(), file.modified().ok()?))),
            answers: fs::metadata(store.dir().join("answers"))
                .and_then(|dir| dir.modified())
                .ok(),
        };
        if let Some((before, read)) = self.runs.get(store.dir())
            && *before == stamp
        {
            return read.clone();
        }
        let read = Arc::new(match (&stamp.events, runtime::look(store)) {
            (None, _) | (_, Ok(None)) => Read::New,
            (_, Err(error)) => Read::Broken(error.to_string()),
            (_, Ok(Some(look))) => Read::Run(Box::new(Seen::of(store, look))),
        });
        self.runs
            .insert(store.dir().to_path_buf(), (stamp, read.clone()));
        read
    }

    /// Who drives the run.
    pub(crate) fn driver(&mut self, store: &Store, seen: &Seen) -> DriverLock {
        if seen.look.run.status.finished() || !store.dir().join("lock").exists() {
            return DriverLock::Absent;
        }
        if let Some((at, driver)) = self.drivers.get(store.dir())
            && at.elapsed() < ALIVE_EVERY
        {
            return *driver;
        }
        let driver = store.driver(&PsProcesses).unwrap_or(DriverLock::Absent);
        self.drivers
            .insert(store.dir().to_path_buf(), (Instant::now(), driver));
        driver
    }

    pub(crate) fn queue(&self, product: &Product) -> Result<Queue, String> {
        QueueFile::of(&product.repo)
            .read()
            .map_err(|e| e.to_string())
    }

    /// Whether somebody works through the queue.
    pub(crate) fn worked(&mut self, product: &Product) -> bool {
        if let Some((at, worked)) = self.worked.get(&product.repo)
            && at.elapsed() < ALIVE_EVERY
        {
            return *worked;
        }
        let worked = QueueFile::of(&product.repo).worked();
        self.worked
            .insert(product.repo.clone(), (Instant::now(), worked));
        worked
    }

    /// The factory in `dir`; one that a run keeps never changes.
    fn load(&mut self, dir: &Path, kept: bool) -> Loaded {
        if let Some((at, kept, factory)) = self.factories.get(dir)
            && (*kept || at.elapsed() < FACTORY_EVERY)
        {
            return factory.clone();
        }
        let loaded = profile::load(dir);
        let factory = Arc::new(loaded.factory.ok_or_else(|| {
            let why: Vec<String> = loaded.diagnostics.iter().map(ToString::to_string).collect();
            format!(
                "the factory in {} can't be read: {}",
                dir.display(),
                why.join("; ")
            )
        }));
        self.factories
            .insert(dir.to_path_buf(), (Instant::now(), kept, factory.clone()));
        factory
    }

    /// The factory the run uses, as it was when the run began.
    pub(crate) fn factory_of(&mut self, store: &Store, seen: &Seen) -> Loaded {
        let of = &seen.look.run.factory;
        let loaded = self.load(&store.factory_dir(&seen.look.run), of.kept);
        match loaded.as_ref() {
            Ok(factory) if (&factory.name, &factory.version) != (&of.name, &of.version) => {
                Arc::new(Err(format!(
                    "the run used {} {}, which is no longer on this machine",
                    of.name, of.version
                )))
            }
            _ => loaded,
        }
    }

    pub(crate) fn factory(&mut self, known: &Known) -> Loaded {
        self.load(&known.dir, false)
    }

    /// The factories beside the products, and those only a run still has.
    pub(crate) fn factories(&mut self) -> Vec<Known> {
        let mut found: Vec<(String, String, PathBuf)> = Vec::new();
        for dir in self.roots.factories() {
            let name = dir
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            found.push(match self.load(&dir, false).as_ref() {
                Ok(factory) => (factory.name.clone(), factory.version.clone(), dir),
                Err(_) => (name, String::new(), dir),
            });
        }
        for product in self.products().iter() {
            for (_, store, read) in self.runs(product) {
                let Read::Run(seen) = read.as_ref() else {
                    continue;
                };
                let of = &seen.look.run.factory;
                let there = |(name, version, _): &(String, String, PathBuf)| {
                    *name == of.name && *version == of.version
                };
                if !found.iter().any(there) && self.factory_of(&store, seen).is_ok() {
                    let dir = store.factory_dir(&seen.look.run);
                    found.push((of.name.clone(), of.version.clone(), dir));
                }
            }
        }
        found.sort_by(|a, b| (&a.0, by_number(&b.1)).cmp(&(&b.0, by_number(&a.1))));
        let mut ids = BTreeSet::new();
        found
            .into_iter()
            .map(|(name, version, dir)| Known {
                id: unique(slug(&format!("{name}-{version}")), &mut ids),
                name,
                version,
                dir,
            })
            .collect()
    }
}

/// `19.10.0` after `19.9.0`.
fn by_number(version: &str) -> Vec<u64> {
    version
        .split('.')
        .map(|part| part.parse().unwrap_or(0))
        .collect()
}

impl Seen {
    fn of(store: &Store, look: Look) -> Seen {
        let at = |record: Option<&runtime::Record>| record.and_then(runtime::Record::at_millis);
        let over = runtime::ended(&look.events);
        let last = at(look.events.last());
        // Up to the last event, so that nothing here changes while the files don't.
        let stats = Stats::of(&look.events, last.unwrap_or_default());
        Seen {
            total: Share::sum("", stats.agents.iter()),
            stats,
            began: at(look.events.first()),
            last,
            ended: at(over),
            answered: runtime::answered(store, &look),
            look,
        }
    }

    /// The running stages whose worker has ended beside one that goes on, and when: its launcher
    /// removes its `pid` file then, which is also the last change to its directory.
    pub(crate) fn ended_beside(&self, store: &Store) -> BTreeMap<String, u64> {
        let now = millis(SystemTime::now());
        let running = self
            .look
            .run
            .stages
            .iter()
            .filter(|(_, s)| s.phase == Phase::Running);
        running
            .filter_map(|(name, stage)| {
                let dir = store.worker_dir(name, stage.round);
                if dir.join("pid").exists() {
                    return None;
                }
                let changed = millis(fs::metadata(&dir).ok()?.modified().ok()?);
                (now.saturating_sub(changed) >= PID_GRACE).then(|| (name.clone(), changed))
            })
            .collect()
    }
}

fn millis(time: SystemTime) -> u64 {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
}

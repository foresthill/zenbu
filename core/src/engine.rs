//! Keeps the index in step with the disk and answers searches.
//!
//! Startup: load the snapshot (searchable at once), start watching, then rescan
//! in the background and swap. The rescan makes missed changes self-heal.

use crate::index::Index;
use crate::scan::{self, Excludes, Progress};
use crate::search::{self, Hit, Sort};
use notify::{EventKind, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use unicode_normalization::UnicodeNormalization;

const DEBOUNCE: Duration = Duration::from_millis(100);
const SAVE_EVERY: Duration = Duration::from_secs(300);
const MAX_LIMIT: usize = 100_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub roots: Vec<PathBuf>,
    pub exclude: Vec<String>,
    pub hotkey: String,
    #[serde(skip)]
    pub data_dir: PathBuf,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            roots: vec!["/".into()],
            // /System/Volumes/Data is the same disk again; /Volumes may be slow network shares.
            exclude: ["/System/Volumes", "/Volumes", "/dev", "/proc", "/sys", "/.vol", "/.nofollow", "/.resolve"]
                .map(String::from)
                .into(),
            hotkey: "Alt+Shift+Space".into(),
            data_dir: default_data_dir(),
        }
    }
}

fn default_data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("ZENBU_DATA_DIR") {
        return d.into();
    }
    let home = PathBuf::from(home());
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/Zenbu")
    } else {
        home.join(".local/share/zenbu")
    }
}

pub fn home() -> String {
    std::env::var("HOME").unwrap_or_else(|_| "/".into())
}

impl Config {
    /// Reads `config.json`, writing the defaults on first run.
    pub fn load() -> Result<Config, String> {
        let dir = default_data_dir();
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let file = dir.join("config.json");
        match std::fs::read(&file) {
            Ok(b) => {
                let mut c: Config = serde_json::from_slice(&b).map_err(|e| format!("{}: {e}", file.display()))?;
                c.data_dir = dir;
                Ok(c)
            }
            Err(_) => {
                let c = Config::default();
                let _ = std::fs::write(&file, serde_json::to_vec_pretty(&c).unwrap_or_default());
                Ok(c)
            }
        }
    }

    pub fn index_file(&self) -> PathBuf {
        self.data_dir.join("index.bin")
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct Request {
    pub query: String,
    pub sort: Sort,
    pub descending: bool,
    pub limit: usize,
}

impl Default for Request {
    fn default() -> Self {
        Request { query: String::new(), sort: Sort::Relevance, descending: false, limit: 1000 }
    }
}

#[derive(Debug, Default, Serialize)]
pub struct Response {
    pub total: usize,
    pub hits: Vec<Hit>,
    pub micros: u64,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Status {
    pub entries: usize,
    pub scanning: bool,
    pub scanned: usize,
    /// Bumped whenever results may have changed.
    pub revision: u64,
    pub error: Option<String>,
}

enum Msg {
    Fs(notify::Result<notify::Event>),
    Rescan,
    Stop(Sender<()>),
}

struct Shared {
    index: RwLock<Index>,
    progress: Progress,
    scanning: AtomicBool,
    revision: AtomicU64,
    error: Mutex<Option<String>>,
}

pub struct Engine {
    shared: Arc<Shared>,
    tx: Sender<Msg>,
}

/// Lets another thread look at the index without keeping the engine running.
#[derive(Clone)]
pub struct Reader(Arc<Shared>);

impl Reader {
    pub fn read<T>(&self, f: impl FnOnce(&Index) -> T) -> T {
        f(&self.0.index.read().unwrap())
    }

    pub fn revision(&self) -> u64 {
        self.0.revision.load(Ordering::Relaxed)
    }

    pub fn is_scanning(&self) -> bool {
        self.0.scanning.load(Ordering::Relaxed)
    }
}

pub fn run_search(ix: &Index, r: &Request) -> Response {
    let t = Instant::now();
    let q = match crate::query::parse(&r.query, &home()) {
        Ok(q) => q,
        Err(e) => return Response { error: Some(e), ..Default::default() },
    };
    let (total, ids) = search::search(ix, &q, r.sort, r.descending, r.limit.min(MAX_LIMIT));
    let hits = ids.into_iter().map(|id| search::hit(ix, &q, id)).collect();
    Response { total, hits, micros: t.elapsed().as_micros() as u64, error: None }
}

pub fn scan_pool() -> io::Result<rayon::ThreadPool> {
    // Separate from the search pool, so searches stay fast during a scan.
    let n = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 16);
    rayon::ThreadPoolBuilder::new().num_threads(n).build().map_err(io::Error::other)
}

impl Engine {
    pub fn start(mut config: Config) -> io::Result<Engine> {
        scan::never_download_cloud_files();
        std::fs::create_dir_all(&config.data_dir)?;
        // File events carry canonical paths (/private/var, not /var).
        for r in &mut config.roots {
            *r = r.canonicalize().map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", r.display())))?;
        }
        // Our own writes would otherwise wake us up again.
        config.data_dir = config.data_dir.canonicalize()?;
        config.exclude.push(config.data_dir.to_string_lossy().into_owned());

        let index = Index::load(&config.index_file())
            .ok()
            .filter(|ix| ix.roots().map(|r| ix.path(r)).eq(config.roots.iter().map(|r| r.to_string_lossy())))
            .unwrap_or_default();
        let shared = Arc::new(Shared {
            index: RwLock::new(index),
            progress: Progress { seen: AtomicUsize::new(0), cancel: AtomicBool::new(false) },
            scanning: AtomicBool::new(true),
            revision: AtomicU64::new(1),
            error: Mutex::new(None),
        });
        let (tx, rx) = channel();
        let worker = Worker {
            ex: Excludes::new(&config.exclude),
            pool: scan_pool()?,
            shared: shared.clone(),
            config,
        };
        let events = tx.clone();
        std::thread::Builder::new().name("zenbu-index".into()).spawn(move || worker.run(rx, events))?;
        Ok(Engine { shared, tx })
    }

    pub fn search(&self, r: &Request) -> Response {
        run_search(&self.shared.index.read().unwrap(), r)
    }

    pub fn reader(&self) -> Reader {
        Reader(self.shared.clone())
    }

    pub fn status(&self) -> Status {
        let s = &self.shared;
        Status {
            entries: s.index.read().unwrap().len(),
            scanning: s.scanning.load(Ordering::Relaxed),
            scanned: s.progress.seen.load(Ordering::Relaxed),
            revision: s.revision.load(Ordering::Relaxed),
            error: s.error.lock().unwrap().clone(),
        }
    }

    pub fn rescan(&self) {
        let _ = self.tx.send(Msg::Rescan);
    }

    /// Saves the index and stops the worker.
    pub fn stop(&self) {
        self.shared.progress.cancel.store(true, Ordering::Relaxed);
        let (tx, rx) = channel();
        if self.tx.send(Msg::Stop(tx)).is_ok() {
            let _ = rx.recv_timeout(Duration::from_secs(10));
        }
    }
}

struct Worker {
    config: Config,
    ex: Excludes,
    pool: rayon::ThreadPool,
    shared: Arc<Shared>,
}

/// Directory -> names inside it that an event mentioned.
type Dirty = BTreeMap<PathBuf, HashSet<String>>;

impl Worker {
    fn run(self, rx: Receiver<Msg>, events: Sender<Msg>) {
        // Watch first: anything that changes during the scan is queued and replayed after it.
        let watcher = notify::recommended_watcher(move |e| {
            let _ = events.send(Msg::Fs(e));
        })
        .and_then(|mut w| {
            for r in &self.config.roots {
                w.watch(r, RecursiveMode::Recursive)?;
            }
            Ok(w)
        });
        if let Err(e) = &watcher {
            self.fail(format!("変更の監視を開始できません: {e}"));
        }

        let mut rescan = true;
        let mut unsaved = false;
        let mut last_save = Instant::now();
        loop {
            if std::mem::take(&mut rescan) {
                unsaved |= self.full_scan();
            }
            if unsaved && (last_save.elapsed() >= SAVE_EVERY || !self.config.index_file().exists()) {
                self.save();
                unsaved = false;
                last_save = Instant::now();
            }

            let mut dirty = Dirty::new();
            let mut stop = None;
            let mut msg = match rx.recv_timeout(Duration::from_secs(30)) {
                Ok(m) => Some(m),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            let until = Instant::now() + DEBOUNCE;
            while let Some(m) = msg.take() {
                match m {
                    Msg::Fs(Ok(e)) if e.need_rescan() => rescan = true,
                    Msg::Fs(Ok(e)) => self.collect(e, &mut dirty),
                    Msg::Fs(Err(_)) => rescan = true,
                    Msg::Rescan => rescan = true,
                    Msg::Stop(done) => {
                        stop = Some(done);
                        break;
                    }
                }
                msg = rx.recv_timeout(until.saturating_duration_since(Instant::now())).ok();
            }
            if !rescan && !dirty.is_empty() {
                match self.apply(dirty) {
                    Ok(changed) => {
                        if changed {
                            unsaved = true;
                            self.shared.revision.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    Err(e) => self.fail(e.to_string()),
                }
            }
            if let Some(done) = stop {
                if unsaved {
                    self.save();
                }
                let _ = done.send(());
                return;
            }
        }
    }

    fn fail(&self, message: String) {
        *self.shared.error.lock().unwrap() = Some(message);
        self.shared.revision.fetch_add(1, Ordering::Relaxed);
    }

    fn save(&self) {
        if let Err(e) = self.shared.index.read().unwrap().save(&self.config.index_file()) {
            self.fail(format!("索引を保存できません: {e}"));
        }
    }

    fn full_scan(&self) -> bool {
        let s = &self.shared;
        s.progress.seen.store(0, Ordering::Relaxed);
        s.scanning.store(true, Ordering::Relaxed);
        let result = scan::scan(&self.config.roots, &self.ex, &self.pool, &s.progress);
        let ok = match result {
            Ok(ix) => {
                let old = std::mem::replace(&mut *s.index.write().unwrap(), ix);
                drop(old); // Freed after the lock is released.
                true
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => false,
            Err(e) => {
                self.fail(format!("スキャンに失敗しました: {e}"));
                false
            }
        };
        s.scanning.store(false, Ordering::Relaxed);
        s.revision.fetch_add(1, Ordering::Relaxed);
        ok
    }

    fn collect(&self, e: notify::Event, dirty: &mut Dirty) {
        if matches!(e.kind, EventKind::Access(_)) {
            return;
        }
        for p in e.paths {
            let Some(root) = self.config.roots.iter().find(|r| p.starts_with(r)) else { continue };
            if self.ex.covers(&p, root) {
                continue;
            }
            if p != *root {
                if let (Some(dir), Some(name)) = (p.parent(), p.file_name()) {
                    dirty.entry(dir.into()).or_default().insert(name.to_string_lossy().nfc().collect());
                }
            }
            // The event may also mean "something in this directory changed".
            let ix = self.shared.index.read().unwrap();
            if ix.lookup(&p).is_some_and(|id| ix.is_dir(id)) {
                dirty.entry(p).or_default();
            }
        }
    }

    /// Compares each dirty directory with the disk. Event order and event type
    /// are deliberately ignored: the disk is the only source of truth.
    fn apply(&self, mut dirty: Dirty) -> io::Result<bool> {
        let mut changed = false;
        while let Some((dir, touched)) = dirty.pop_first() {
            let known = {
                let ix = self.shared.index.read().unwrap();
                ix.lookup(&dir)
                    .filter(|d| ix.is_dir(*d))
                    .map(|d| (d, ix.children(d).map(|c| (c, ix.name(c).to_string(), ix.is_dir(c))).collect::<Vec<_>>()))
            };
            let mut up = || {
                // Unknown or vanished: its parent has to be compared instead.
                if let (Some(p), Some(n)) = (dir.parent(), dir.file_name()) {
                    if self.config.roots.iter().any(|r| p.starts_with(r)) {
                        dirty.entry(p.into()).or_default().insert(n.to_string_lossy().nfc().collect());
                    }
                }
            };
            let Some((id, known)) = known else {
                // Only climb if it exists; otherwise the event about its removal covers it.
                if dir.is_dir() {
                    up();
                }
                continue;
            };
            let names = match scan::list_names(&dir, &self.ex) {
                Ok(n) => n,
                Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
                    up();
                    continue;
                }
                Err(_) => continue,
            };

            let present: HashSet<&str> = names.iter().map(String::as_str).collect();
            let mut remove = vec![];
            let mut update = vec![];
            let mut have = HashSet::new();
            for (c, name, was_dir) in &known {
                if !present.contains(name.as_str()) {
                    remove.push(*c);
                    continue;
                }
                if touched.contains(&name.nfc().collect::<String>()) {
                    match scan::meta(&dir.join(name)) {
                        Ok(m) if m.dir == *was_dir => update.push((*c, m)),
                        // Replaced by something else, or gone: treat as new, if still there.
                        _ => {
                            remove.push(*c);
                            continue;
                        }
                    }
                }
                have.insert(name.as_str());
            }
            let mut add = vec![];
            for name in names.iter().filter(|n| !have.contains(n.as_str())) {
                let path = dir.join(name);
                let Ok(m) = scan::meta(&path) else { continue };
                let sub = if m.dir {
                    scan::scan(&[path], &self.ex, &self.pool, &self.shared.progress).ok()
                } else {
                    None
                };
                add.push((name, m, sub));
            }

            // All disk access is done; hold the write lock only to apply the result.
            let mut ix = self.shared.index.write().unwrap();
            for c in remove {
                ix.remove(c);
                changed = true;
            }
            for (c, m) in update {
                let old = ix.meta(c);
                if (old.size, old.mtime) != (if m.dir { 0 } else { m.size }, m.mtime) {
                    ix.update(c, m);
                    changed = true;
                }
            }
            for (name, m, sub) in add {
                let c = ix.insert(id, name, m)?;
                if let Some(sub) = sub {
                    ix.graft(c, &sub)?;
                }
                changed = true;
            }
        }
        self.shared.index.write().unwrap().compact_if_needed()?;
        Ok(changed)
    }
}

/// Paths reach the shell only through here: absolute and existing.
pub fn checked_path(p: &str) -> Result<&Path, String> {
    let path = Path::new(p);
    if !path.is_absolute() {
        return Err("絶対パスではありません".into());
    }
    path.symlink_metadata().map_err(|_| format!("見つかりません: {p}"))?;
    Ok(path)
}

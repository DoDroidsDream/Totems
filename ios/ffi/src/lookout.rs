//! Finding what was copied in. A phone has no file watcher that sees into
//! an app's folder, so one thread looks at the folders' dates while the app
//! is in front.

use super::*;

/// What the thread that looks for changed folders (`look_out`) is told, and tells.
pub(super) struct Lookout {
    /// The app is in front (`totems_front`): only then is anything looked at.
    pub(super) front: AtomicBool,
    pub(super) stop: AtomicBool,
    /// The playlist folder's files have changed: `poll` reads them again.
    pub(super) playlists: AtomicBool,
}

/// How often the folders are looked at, and how long copying that never
/// pauses goes without a scan.
pub(super) const LOOK_EVERY: Duration = Duration::from_millis(500);
pub(super) const LOOK_OVERDUE: Duration = Duration::from_secs(10);

pub(super) fn modified(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// Every folder in `root` (and `root`) but `skip`, with its date: a folder's
/// date moves when a file or folder in it comes, goes or is renamed.
pub(super) fn folder_dates(root: &Path, skip: &Path) -> Vec<(PathBuf, Option<SystemTime>)> {
    let mut out = Vec::new();
    let mut todo = vec![root.to_path_buf()];
    while let Some(dir) = todo.pop() {
        // The date before the listing: what comes after it shows next time.
        let at = modified(&dir);
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) && e.path() != skip {
                todo.push(e.path());
            }
        }
        out.push((dir, at));
    }
    out
}

/// The playlist folder's files: name, size and date.
pub(super) fn list_dates(dir: &Path) -> Vec<(std::ffi::OsString, u64, Option<SystemTime>)> {
    let mut out: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.metadata().ok().map(|m| (e.file_name(), m.len(), m.modified().ok())))
        .collect();
    out.sort();
    out
}

/// In place of the core's watcher, which on an iPhone (kqueue) keeps every
/// file open and loses changes in a burst (docs/ARCHITECTURE.md). While the
/// app is in front the folders' dates are looked at twice a second, one
/// descriptor at a time, and when one has moved the index is scanned again
/// as soon as the copying pauses: a scan loses nothing. The playlist folder
/// is looked at file by file, and read again when it has changed.
pub(super) fn look_out(root: PathBuf, lists: PathBuf, since: SystemTime, indexer: Arc<Indexer>, me: Arc<Lookout>) {
    let mut folders = folder_dates(&root, &lists);
    let mut files = list_dates(&lists);
    // Since when the folders have been other than the index has them. A
    // folder that changed after the first scan had listed it and before
    // this first look is in neither: its date tells.
    let mut changed = folders.iter().any(|(_, at)| at.is_some_and(|t| t >= since)).then(Instant::now);
    let mut every = LOOK_EVERY;
    loop {
        let front = me.front.load(SeqCst);
        std::thread::park_timeout(if front { every } else { Duration::from_secs(3600) });
        if me.stop.load(SeqCst) {
            return;
        }
        if !me.front.load(SeqCst) {
            continue;
        }
        let began = Instant::now();
        let now = list_dates(&lists);
        if now != files {
            files = now;
            me.playlists.store(true, SeqCst);
        }
        let quiet = folders.iter().all(|(dir, at)| modified(dir) == *at);
        if !quiet {
            folders = folder_dates(&root, &lists);
            changed.get_or_insert(began);
        }
        if changed.is_some_and(|c| quiet || c.elapsed() >= LOOK_OVERDUE) && !indexer.scanning.load(SeqCst) {
            changed = None;
            indexer.rescan();
        }
        // Never more than a fiftieth of one core.
        every = LOOK_EVERY.max(began.elapsed() * 50);
    }
}

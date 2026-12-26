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
/// How long after a scan the files are looked at once more (`settled`).
pub(super) const LOOK_AGAIN: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 10 });

/// How many files the folders hold, their bytes and their newest date: by
/// this a file that is still being written shows, which no folder's date does.
fn all_files(folders: &[(PathBuf, Option<SystemTime>)]) -> (usize, u64, Option<SystemTime>) {
    let (mut count, mut bytes, mut newest) = (0, 0u64, None);
    for (dir, _) in folders {
        for m in std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| e.metadata().ok()).filter(|m| m.is_file()) {
            count += 1;
            bytes = bytes.wrapping_add(m.len());
            newest = newest.max(m.modified().ok());
        }
    }
    (count, bytes, newest)
}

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
    // So does a file's, one that grew meanwhile.
    let first = all_files(&folders);
    let mut changed = (folders.iter().any(|(_, at)| at.is_some_and(|t| t >= since)) || first.2.is_some_and(|t| t >= since)).then(Instant::now);
    // A folder's date moves when a file is made in it, not when the file
    // is whole: one copied in place (a cable copy of a long file) was
    // scanned a second after it began, with the size it had then, and
    // nothing looked again. So after a scan the files themselves are
    // looked at every `LOOK_AGAIN`, and scanned again, until two looks agree.
    // From the start: a copy may have been under way before the app was.
    let mut settling = Some((Instant::now(), first));
    let mut wait = LOOK_EVERY;
    loop {
        let front = me.front.load(SeqCst);
        std::thread::park_timeout(if front { wait } else { Duration::from_secs(3600) });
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
        // Never more than a fiftieth of one core. (Without the count of
        // the files below, once in `LOOK_AGAIN` at most: with 50,000 of
        // them the next look would be some 10 s away.)
        wait = LOOK_EVERY.max(began.elapsed() * 50);
        if changed.is_some_and(|c| quiet || c.elapsed() >= LOOK_OVERDUE) && !indexer.scanning.load(SeqCst) {
            changed = None;
            // (Counted before the scan: what grows during it then shows.)
            settling = Some((Instant::now(), all_files(&folders)));
            indexer.rescan();
        } else if let Some((at, was)) = settling
            && at.elapsed() >= LOOK_AGAIN
            && !indexer.scanning.load(SeqCst)
        {
            let now = all_files(&folders);
            settling = (now != was).then(|| (Instant::now(), now));
            if now != was {
                indexer.rescan();
            }
        }
    }
}

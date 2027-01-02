//! Keeps the index current: loads the on-disk cache instantly at startup,
//! rescans in the background, then follows file system changes live.

use crate::index::{Index, ScanSink, audio_ext_id, norm_lower};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use notify::Watcher;
use parking_lot::RwLock;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*};
use std::time::{Duration, Instant};

type Repaint = Arc<dyn Fn() + Send + Sync>;

enum Cmd {
    Rescan,
    Roots(Scope),
    /// Changed paths; `true` marks structural events (create / rename /
    /// remove) that may require rescanning a folder.
    Changed(Vec<(PathBuf, bool)>),
    /// Every file named by a playlist: those outside the roots are kept in
    /// the index too (stat'ed, never watched).
    Extras(Vec<PathBuf>),
    /// There is something in `Indexer::looked`.
    Looked,
}

/// A folder is looked at again once the search box has named it for this
/// long: on the way to `F:\Music\Foley`, `F:\` and `F:\Music` are named too.
const LOOK_QUIET: Duration = Duration::from_millis(150);
/// A look gives up past this many folders: `F:\` in the search box is not a
/// wish to read the whole drive (that's Rebuild Index).
const LOOK_MAX: usize = 50_000;

pub struct Indexer {
    current: RwLock<Option<Arc<Index>>>,
    pub version: AtomicU64,
    pub scanning: AtomicBool,
    pub scanned: AtomicUsize,
    /// Folders listed by the scan under way (moves even where there's no audio).
    pub scanned_dirs: AtomicUsize,
    restart: AtomicBool,
    /// Why the cache couldn't be written, until the UI has shown it.
    save_error: parking_lot::Mutex<Option<String>>,
    tx: Sender<Cmd>,
    /// False: no watcher (`start_unwatched`).
    watch: bool,
    /// What the published index was made for (`publish`).
    scope: RwLock<Scope>,
    /// What looking at a folder found to be different (`look_at`), for the
    /// indexer to apply at once: in the middle of a scan too.
    looked: parking_lot::Mutex<Vec<(PathBuf, bool)>>,
    look_tx: Sender<Vec<PathBuf>>,
    /// A scan waits while this is set.
    #[cfg(test)]
    hold: AtomicBool,
}

/// What gets indexed: the folders switched on, and the listed folders
/// switched off. A folder goes with the deepest listed folder it is, or is
/// in: `F:\Samples` off inside `F:\` on is left out, and `F:\Samples\Kicks`
/// on inside that is indexed again.
#[derive(Clone, Default)]
pub struct Scope {
    pub on: Vec<PathBuf>,
    pub off: Vec<PathBuf>,
    /// Every listed folder: (key as `lower_key` makes it, on).
    keys: Vec<(String, bool)>,
    /// Folders inside a root that its walk never enters: links, and the
    /// names `skip_dir` leaves out. Only the ones that matter are known,
    /// those with a listed folder or a playlist's file at or below them
    /// (`cut_off`).
    cuts: Vec<(String, PathBuf)>,
}

impl Scope {
    /// Cleaned like `normalize_roots`. A folder that's off only matters
    /// inside one that's on: elsewhere it is the same as not listed, so
    /// unticking a whole root and removing it give the same scope.
    pub fn new(on: &[PathBuf], off: &[PathBuf]) -> Scope {
        let on = normalize_roots(on);
        let on_keys: Vec<String> = on.iter().map(|r| lower_key(r)).collect();
        let off = normalize_roots(off)
            .into_iter()
            .filter(|o| {
                let k = lower_key(o);
                !on_keys.contains(&k) && on_keys.iter().any(|r| under(&k, r))
            })
            .collect();
        Scope::raw(on, off)
    }

    /// The lists as given.
    fn raw(on: Vec<PathBuf>, off: Vec<PathBuf>) -> Scope {
        let keys = on.iter().map(|r| (lower_key(r), true)).chain(off.iter().map(|r| (lower_key(r), false))).collect();
        Scope { on, off, keys, cuts: Vec::new() }
    }

    /// Every listed folder, on or off: a walk stops at each one inside it.
    fn listed(&self) -> Vec<PathBuf> {
        self.on.iter().chain(&self.off).cloned().collect()
    }

    /// The deepest listed folder `key` is, or is in: (its key's length, on).
    fn owner(&self, key: &str) -> Option<(usize, bool)> {
        self.keys.iter().filter(|(k, _)| under(key, k)).map(|(k, on)| (k.len(), *on)).max()
    }

    /// Is the folder `key` (lower-cased, `/`, no trailing one) indexed: does
    /// it go with a folder that's on, whose walk isn't known to stop short
    /// of it?
    fn covers(&self, key: &str) -> bool {
        self.owner(key).is_some_and(|(len, on)| on && !self.cuts.iter().any(|(c, _)| c.len() > len && under(key, c)))
    }

    /// Find where the walks stop on the way to each of `folders` (a link, or
    /// a name `skip_dir` leaves out), and check again the places known. By
    /// its path alone, a junction to another drive counted as in its root:
    /// added to the folders it was never scanned, taken off again its files
    /// stayed.
    fn cut_off(&mut self, folders: &[PathBuf]) {
        let known = std::mem::take(&mut self.cuts);
        let mut seen: HashMap<&Path, bool> = HashMap::new();
        for p in known.iter().map(|(_, p)| p).chain(folders) {
            let Some((len, true)) = self.owner(&lower_key(p)) else { continue };
            let below: Vec<&Path> = p.ancestors().take_while(|a| lower_key(a).len() > len).collect();
            let stop = below.into_iter().rev().find(|a| *seen.entry(a).or_insert_with(|| never_walked(a)));
            if let Some(a) = stop {
                let k = lower_key(a);
                if !self.cuts.iter().any(|(c, _)| *c == k) {
                    self.cuts.push((k, a.to_path_buf()));
                }
            }
        }
    }

    fn same(&self, other: &Scope) -> bool {
        let sorted = |s: &Scope| {
            let mut k = s.keys.clone();
            k.sort();
            k
        };
        sorted(self) == sorted(other)
    }

    /// The way from an index complete for `self` to one for `want` without
    /// scanning everything again: the folders to scan (each walk leaves out
    /// the listed folders inside it), and the scope the index is complete
    /// for until they are in: `want` with those folders off. Everything
    /// else `want` covers, `self` covered too.
    fn toward(&self, want: &Scope) -> (Scope, Vec<PathBuf>) {
        let (mut old, mut want) = (self.clone(), want.clone());
        let listed: Vec<PathBuf> = self.listed().into_iter().chain(want.listed()).collect();
        want.cuts = self.cuts.clone();
        old.cut_off(&listed);
        want.cut_off(&listed);
        // On now and not covered before; or off before and covered now
        // (ticked again, or taken off the list inside a folder that's on).
        let mut trees: Vec<(String, PathBuf)> = Vec::new();
        let new = want.on.iter().filter(|n| !old.covers(&lower_key(n)));
        let back = old.off.iter().filter(|o| want.covers(&lower_key(o)));
        for t in new.chain(back) {
            let k = lower_key(t);
            if !trees.iter().any(|(have, _)| *have == k) {
                trees.push((k, t.clone()));
            }
        }
        // A folder inside another one's walk comes with it, unless a listed
        // folder lies between them, where that walk stops.
        let keys: Vec<String> = trees.iter().map(|(k, _)| k.clone()).collect();
        trees.retain(|(t, _)| {
            !keys.iter().any(|u| u != t && under(t, u) && want.owner(t).is_none_or(|(len, _)| len <= u.len()))
        });
        let pending = |p: &PathBuf| trees.iter().any(|(k, _)| *k == lower_key(p));
        let on = want.on.iter().filter(|r| !pending(r)).cloned().collect();
        let off = want.off.iter().cloned().chain(trees.iter().map(|(_, t)| t.clone())).collect();
        let mid = Scope { cuts: want.cuts.clone(), ..Scope::raw(on, off) };
        (mid, trees.into_iter().map(|(_, t)| t).collect())
    }
}

/// The cache is the whole index (193 MB for 2.3M files), so a live change
/// doesn't rewrite it at once: after `SAVE_QUIET` without another change, or
/// `SAVE_MAX` after the first unsaved one (a recording keeps changing). Lost
/// on a crash: nothing, the next start rescans anyway.
const SAVE_QUIET: Duration = Duration::from_secs(60);
const SAVE_MAX: Duration = Duration::from_secs(300);
/// After a change to the folders: soon, so the next start loads a cache
/// for these folders, but not once per tick clicked.
const SAVE_SOON: Duration = Duration::from_secs(2);
/// A failed save is tried again after this long, doubling up to `SAVE_RETRY_MAX`.
const SAVE_RETRY: Duration = Duration::from_secs(30);
const SAVE_RETRY_MAX: Duration = Duration::from_secs(600);

/// When the cache is next written.
struct SaveClock {
    /// The oldest change not saved yet.
    first: Option<Instant>,
    last: Instant,
    quiet: Duration,
    /// Set by a failed save: not before then.
    retry: Option<Instant>,
    fails: u32,
}

impl SaveClock {
    fn new(now: Instant) -> Self {
        Self { first: None, last: now, quiet: SAVE_QUIET, retry: None, fails: 0 }
    }

    fn changed(&mut self, now: Instant) {
        self.first.get_or_insert(now);
        self.last = now;
    }

    fn soon(&mut self, now: Instant) {
        self.changed(now);
        self.quiet = SAVE_SOON;
    }

    /// How long until a save is due (zero: now); None: nothing to save.
    fn due_in(&self, now: Instant) -> Option<Duration> {
        let first = self.first?;
        let at = self.retry.unwrap_or_else(|| (self.last + self.quiet).min(first + SAVE_MAX));
        Some(at.saturating_duration_since(now))
    }

    fn saved(&mut self) {
        *self = Self::new(self.last);
    }

    /// Returns whether this is the first failure in a row (worth telling
    /// the user once, not at every retry).
    fn failed(&mut self, now: Instant) -> bool {
        self.first.get_or_insert(now);
        self.retry = Some(now + (SAVE_RETRY * 2u32.pow(self.fails.min(8))).min(SAVE_RETRY_MAX));
        self.fails += 1;
        self.fails == 1
    }
}

/// What the indexer thread has been told and hasn't acted on yet.
struct Inbox {
    want: Scope,
    need_scan: bool,
    /// The playlists' files; until the UI sends them, none.
    extras: Vec<PathBuf>,
    extras_new: bool,
    changes: HashMap<PathBuf, bool>,
    last_change: Instant,
    /// When the oldest unapplied change arrived: a long copy keeps
    /// resetting `last_change`, but the index still updates every 10 s.
    first_change: Option<Instant>,
}

impl Inbox {
    fn take(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Rescan => self.need_scan = true,
            // Only the latest list matters: a superseded one is never
            // scanned (B39).
            Cmd::Roots(s) => self.want = s,
            Cmd::Extras(e) => {
                self.extras = e;
                self.extras_new = true;
            }
            Cmd::Changed(paths) => {
                for (p, structural) in paths {
                    *self.changes.entry(p).or_default() |= structural;
                }
                self.last_change = Instant::now();
                self.first_change.get_or_insert(self.last_change);
            }
            Cmd::Looked => {}
        }
    }
}

/// The temp folder by its real name: on a Mac it is reached through a link
/// (/var is /private/var), and the watcher reports the real path. On Windows
/// `canonicalize` would answer with a `\\?\` path.
#[cfg(test)]
pub(crate) fn real_temp() -> PathBuf {
    let t = std::env::temp_dir();
    if cfg!(windows) { t } else { t.canonicalize().unwrap_or(t) }
}

pub fn cache_path() -> PathBuf {
    if cfg!(any(test, feature = "test-support")) {
        #[cfg(any(test, feature = "test-support"))]
        sweep_test_temp();
        // Tests must never overwrite the user's real index (B11).
        return std::env::temp_dir().join(format!("totems-test-cache-{}", std::process::id())).join("index.bin");
    }
    if let Some(dir) = crate::preview_dir() {
        return dir.join("own").join("index.bin");
    }
    dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("totems").join("index.bin")
}

/// Test runs leave `%TEMP%\totems-*` files and folders behind (a test can't
/// tidy a folder that parallel tests still use). Once per test process,
/// remove ones older than an hour. Totems itself keeps nothing in the temp
/// folder.
#[cfg(any(test, feature = "test-support"))]
pub fn sweep_test_temp() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let Ok(rd) = std::fs::read_dir(std::env::temp_dir()) else { return };
        for e in rd.flatten() {
            let old = e
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > std::time::Duration::from_secs(3600));
            if old && e.file_name().to_string_lossy().starts_with("totems-") {
                let p = e.path();
                let _ = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
            }
        }
    });
}

/// A folder as a root: no trailing separator (`F:\Samples\` lists its files
/// under `F:\Samples\`, which lookups of `F:\Samples\x.wav` never match,
/// B38), and `D:` (drive-relative) means the drive.
pub fn clean_root(p: &Path) -> PathBuf {
    let mut c: PathBuf = p.components().collect();
    if cfg!(windows) && c.to_str().is_some_and(|s| s.len() == 2 && s.ends_with(':')) {
        c.push("\\");
    }
    c
}

fn lower_key(p: &Path) -> String {
    // Lossy, never empty: an empty key would count as above every path.
    norm_lower(&p.to_string_lossy()).trim_end_matches('/').to_string()
}

/// The drives there are, a bit per letter. Asks Windows' own list: no drive
/// is touched, so one that sleeps goes on sleeping.
#[cfg(windows)]
fn letters() -> u32 {
    // SAFETY: takes nothing, returns a number.
    unsafe { windows_sys::Win32::Storage::FileSystem::GetLogicalDrives() }
}

/// `p`'s drive letter as a bit of `letters`; None: it has none (a network
/// share, or not Windows).
#[cfg(windows)]
fn letter_bit(p: &Path) -> Option<u32> {
    use std::path::{Component, Prefix};
    let Some(Component::Prefix(x)) = p.components().next() else { return None };
    match x.kind() {
        Prefix::Disk(l) | Prefix::VerbatimDisk(l) if l.is_ascii_alphabetic() => {
            Some(1 << (l.to_ascii_uppercase() - b'A'))
        }
        _ => None,
    }
}

/// Is the drive (or share) `p` is on not there: unplugged, switched off, not
/// ready? Its files are then away, not deleted. Without drive letters or
/// shares (not Windows) nothing tells the two apart: never.
#[cfg(windows)]
fn drive_away(p: &Path) -> bool {
    if letter_bit(p).is_some_and(|b| letters() & b == 0) {
        return true;
    }
    let Some(std::path::Component::Prefix(x)) = p.components().next() else { return false };
    let mut top = x.as_os_str().to_os_string();
    top.push("\\");
    std::fs::metadata(top).is_err()
}

#[cfg(not(windows))]
fn drive_away(_: &Path) -> bool {
    false
}

/// Could the listed folder `r` have gone without an event naming it? With
/// its drive letter; what has no letter has to be looked at.
#[cfg(windows)]
fn may_be_gone(r: &Path) -> bool {
    letter_bit(r).is_none_or(|b| letters() & b == 0)
}

#[cfg(not(windows))]
fn may_be_gone(_: &Path) -> bool {
    true
}

/// A listed folder that isn't there, polled until it is.
struct Missing {
    root: PathBuf,
    /// Its drive isn't there either: the index keeps its files, and it isn't
    /// read again when it's back.
    away: bool,
}

fn missing_of(on: &[PathBuf]) -> Vec<Missing> {
    on.iter().filter(|r| !r.exists()).map(|r| Missing { root: r.clone(), away: drive_away(r) }).collect()
}

/// Does `ix` have a file under `root`?
fn holds(ix: &Index, root: &Path) -> bool {
    let k = lower_key(root);
    ix.dirs_lower.iter().any(|d| under(d.trim_end_matches('/'), &k))
}

/// Put `cur`'s files of the folder `root` into `sink` as they are, for a
/// walk that can't be made. Folders of their own inside it are left out,
/// like its walk leaves them out, and so are the playlists' extra files.
fn keep_files(cur: &Index, root: &Path, scope: &Scope, sink: &mut ScanSink) {
    let key = lower_key(root);
    let mut ids: Vec<Option<u32>> = vec![None; cur.dirs.len()];
    for (d, id) in ids.iter_mut().enumerate() {
        let k = cur.dirs_lower[d].trim_end_matches('/');
        let outside = cur.outside.get(d).copied().unwrap_or(false);
        if !outside && under(k, &key) && scope.owner(k) == Some((key.len(), true)) {
            *id = Some(sink.dir_id(Path::new(&*cur.dirs[d])));
        }
    }
    for i in 0..cur.len() {
        if let Some(dir) = ids[cur.dir[i] as usize] {
            sink.entries.push(crate::index::RawEntry {
                dir,
                name: cur.name(i).to_string(),
                size: cur.size[i],
                mtime: cur.mtime[i],
            });
        }
    }
}

/// Take back what a walk put into `sink` since it held this many files: its
/// drive went away under it, and half a folder is worse than an old one.
fn undo_walk(sink: &mut ScanSink, files: usize) {
    sink.entries.truncate(files);
}

/// In a preview copy: its own library, whatever the settings it was given
/// list (`crate::preview_dir`).
fn caged(roots: Vec<PathBuf>) -> Vec<PathBuf> {
    match crate::preview_dir() {
        Some(dir) => vec![dir.join("library")],
        None => roots,
    }
}

/// `p` (lower-cased, '/') equals `base` or lies below it.
fn under(p: &str, base: &str) -> bool {
    p == base || (p.starts_with(base) && p.as_bytes().get(base.len()) == Some(&b'/'))
}

/// The roots actually scanned: cleaned, and each folder once whatever its
/// spelling (B43: `lib` and `LIB` indexed the same files twice). A root
/// inside another is kept: the outer walk may never reach it (a junction,
/// or inside a skipped folder like `Installer`, B48), so instead the outer
/// walk skips it (`nested_in`) and it is scanned on its own.
pub fn normalize_roots(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for r in roots.iter().map(|r| clean_root(r)) {
        let l = lower_key(&r);
        if !out.iter().any(|o| lower_key(o) == l) {
            out.push(r);
        }
    }
    out
}

/// The roots strictly inside `dir`, as (lower-cased last name, lower-cased
/// path): a walk of `dir` leaves them to their own scans. Given every
/// listed folder (`Scope::listed`), the walk also leaves out the ones
/// switched off.
pub fn nested_in(dir: &Path, roots: &[PathBuf]) -> Vec<(String, String)> {
    let d = lower_key(dir);
    roots
        .iter()
        .map(|r| lower_key(r))
        .filter(|k| *k != d && under(k, &d))
        .map(|k| (k.rsplit('/').next().unwrap_or_default().to_string(), k))
        .collect()
}

/// Is `p` one of `nested` (from `nested_in`)? Cheap when there are none.
pub fn is_nested_root(p: &Path, name: &str, nested: &[(String, String)]) -> bool {
    if nested.is_empty() {
        return false;
    }
    let n = crate::index::lower(name);
    nested.iter().any(|(last, key)| *last == n && lower_key(p) == *key)
}

/// Does the walk of the folder above leave `p` out (see `walk_dir`)?
fn never_walked(p: &Path) -> bool {
    let (Some(parent), Some(name)) = (p.parent(), p.file_name()) else { return false };
    name.to_str().is_none_or(|n| crate::index::skip_dir(n, parent))
        || is_own(p)
        || std::fs::symlink_metadata(p).is_ok_and(|md| md.is_symlink())
}

/// Totems' own folders (index cache, region exports): never indexed, by
/// full scans or live updates alike (B40).
pub fn own_dirs() -> &'static [String] {
    static OWN: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    OWN.get_or_init(|| {
        [cache_path().parent().map(Path::to_path_buf), crate::region::regions_dir().parent().map(Path::to_path_buf)]
            .into_iter()
            .flatten()
            .map(|p| lower_key(&p))
            .collect()
    })
}

/// Is `p` one of Totems' own folders or inside one?
pub fn is_own(p: &Path) -> bool {
    let l = lower_key(p);
    own_dirs().iter().any(|o| under(&l, o))
}

impl Indexer {
    /// `roots`: the folders to index. `off`: listed folders switched off;
    /// one inside a root is left out of it.
    pub fn start(roots: Vec<PathBuf>, off: Vec<PathBuf>, repaint: Repaint) -> Arc<Indexer> {
        Self::start_with(roots, off, repaint, true)
    }

    /// `start` without a watcher: the index follows the disk only when
    /// `rescan` is called. For where a watcher costs too much: an iPhone's
    /// (kqueue) keeps every file open and loses changes in a burst, so the
    /// app there looks for changes itself (ios/ffi).
    pub fn start_unwatched(roots: Vec<PathBuf>, off: Vec<PathBuf>, repaint: Repaint) -> Arc<Indexer> {
        Self::start_with(roots, off, repaint, false)
    }

    fn start_with(roots: Vec<PathBuf>, off: Vec<PathBuf>, repaint: Repaint, watch: bool) -> Arc<Indexer> {
        let scope = Scope::new(&caged(roots), &off);
        let (tx, rx) = crossbeam_channel::unbounded();
        let (look_tx, look_rx) = crossbeam_channel::unbounded();
        let me = Arc::new(Indexer {
            current: RwLock::new(None),
            version: AtomicU64::new(0),
            scanning: AtomicBool::new(true),
            scanned: AtomicUsize::new(0),
            scanned_dirs: AtomicUsize::new(0),
            restart: AtomicBool::new(false),
            save_error: Default::default(),
            tx: tx.clone(),
            watch,
            scope: RwLock::new(scope.clone()),
            looked: Default::default(),
            look_tx,
            #[cfg(test)]
            hold: AtomicBool::new(false),
        });
        let m = me.clone();
        std::thread::Builder::new().name("look".into()).spawn(move || m.look(look_rx)).expect("spawn look");
        let m = me.clone();
        std::thread::Builder::new()
            .name("indexer".into())
            .spawn(move || m.run(scope, rx, tx, repaint))
            .expect("spawn indexer");
        me
    }

    pub fn index(&self) -> Option<Arc<Index>> {
        self.current.read().clone()
    }

    pub fn rescan(&self) {
        self.restart.store(true, SeqCst);
        let _ = self.tx.send(Cmd::Rescan);
    }

    /// The folders changed. Not a rescan: what is no longer wanted leaves
    /// the index at once, and only what is newly wanted is scanned.
    pub fn set_roots(&self, roots: Vec<PathBuf>, off: Vec<PathBuf>) {
        self.restart.store(true, SeqCst);
        let _ = self.tx.send(Cmd::Roots(Scope::new(&caged(roots), &off)));
    }

    /// The playlists' files (all of them; the indexer keeps the ones
    /// outside the roots).
    pub fn set_extras(&self, paths: Vec<PathBuf>) {
        let _ = self.tx.send(Cmd::Extras(paths));
    }

    /// The search box names these files or folders (none: no longer). They
    /// are looked at on the disk, and nothing else is: what came, went or
    /// changed in them is in the index without waiting for a scan that's
    /// under way, or for the watcher.
    pub fn look_at(&self, paths: Vec<PathBuf>) {
        let _ = self.look_tx.send(paths);
    }

    /// The `look` thread. Only the newest request matters: it ends the walk
    /// of the one before.
    fn look(&self, rx: Receiver<Vec<PathBuf>>) {
        while let Ok(mut paths) = rx.recv() {
            while let Ok(newer) = rx.recv_timeout(LOOK_QUIET) {
                paths = newer;
            }
            for p in &paths {
                if !rx.is_empty() {
                    break;
                }
                let Some(ix) = self.index() else { break };
                let scope = self.scope.read().clone();
                let found = differences(&ix, p, &scope, &mut |s| rx.is_empty() && s.folders.load(Relaxed) <= LOOK_MAX);
                if !found.is_empty() {
                    self.looked.lock().extend(found);
                    let _ = self.tx.send(Cmd::Looked);
                }
            }
        }
    }

    /// Put what `look` found into the index; returns it. Each path is asked
    /// of the disk again, so it does no harm that the index has moved on.
    fn apply_looked(&self, scope: &mut Scope, extras: &[PathBuf], repaint: &Repaint) -> Vec<(PathBuf, bool)> {
        let batch = std::mem::take(&mut *self.looked.lock());
        if !batch.is_empty()
            && let Some(cur) = self.index()
            && let Some(ix) = apply_changes_in(&cur, &batch, scope)
        {
            let ix = restore_extras(&cur, ix, scope, extras);
            self.publish(ix, scope, repaint);
        }
        batch
    }

    /// In the middle of a scan: what `look` found goes into the index on show.
    /// The scan may have been there before, so it is applied after it again.
    fn look_meanwhile(&self, have: &mut Option<Scope>, inbox: &mut Inbox, repaint: &Repaint) {
        let mut look = || {
            if let Some(have) = have {
                let found = self.apply_looked(have, &inbox.extras, repaint);
                inbox.changes.extend(found);
            }
        };
        look();
        #[cfg(test)]
        while self.hold.load(SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
            look();
        }
    }

    /// Why the cache couldn't be written, once per run of failures (it is
    /// retried by itself).
    pub fn take_save_error(&self) -> Option<String> {
        self.save_error.lock().take()
    }

    /// Publish `ix`, its outside-the-roots folders marked.
    fn publish(&self, mut ix: Index, scope: &Scope, repaint: &Repaint) {
        ix.outside = outside_dirs(&ix, scope);
        *self.scope.write() = scope.clone();
        *self.current.write() = Some(Arc::new(ix));
        self.version.fetch_add(1, SeqCst);
        repaint();
    }

    fn write_cache(&self, ix: &Index, scope: &Scope, clock: &mut SaveClock, repaint: &Repaint) {
        match ix.save(&cache_path(), &scope.on, &scope.off) {
            Ok(()) => clock.saved(),
            Err(e) => {
                if clock.failed(Instant::now()) {
                    *self.save_error.lock() = Some(e.to_string());
                    repaint();
                }
            }
        }
    }

    fn scan_started(&self, repaint: &Repaint) {
        self.scanning.store(true, SeqCst);
        self.scanned.store(0, SeqCst);
        self.scanned_dirs.store(0, SeqCst);
        repaint();
    }

    fn run(self: Arc<Self>, want: Scope, rx: Receiver<Cmd>, tx: Sender<Cmd>, repaint: Repaint) {
        let cache = cache_path();
        // The scope the published index is complete for. None: there is no
        // index yet, or only a partial one from a first scan under way.
        // **A partial index never replaces a complete one**: once this is
        // set, the index only ever changes by whole steps.
        let mut have: Option<Scope> = None;
        if let Some(ix) = Index::load(&cache, &want.on, &want.off) {
            self.publish(ix, &want, &repaint);
            have = Some(want.clone());
        }
        let mut inbox = Inbox {
            want,
            need_scan: true,
            extras: Vec::new(),
            extras_new: false,
            changes: HashMap::new(),
            last_change: Instant::now(),
            first_change: None,
        };
        let mut watcher: Option<notify::RecommendedWatcher> = None;
        let mut watched: Vec<(PathBuf, notify::RecursiveMode)> = Vec::new();
        let watch_keys = RootKeys::default();
        // Roots that don't exist (deleted, drive unplugged): polled, and
        // watched again when they come back.
        let mut missing: Vec<Missing> = Vec::new();
        // Folders whose walk was due while their drive was away: walked when
        // it's back, unlike the rest of it.
        let mut unread: Vec<PathBuf> = Vec::new();
        let mut save = SaveClock::new(Instant::now());

        loop {
            // Cleared before the queue is read: a command sent after this
            // either is in the queue below or stops the scan it missed.
            self.restart.store(false, SeqCst);
            for cmd in rx.try_iter() {
                inbox.take(cmd);
            }

            // The folders changed and there is a complete index: no full
            // scan. What is no longer wanted goes now; what is newly wanted
            // (`trees`) is scanned below and merged in.
            let mut trees: Vec<PathBuf> = Vec::new();
            if let Some((mut mid, t)) = have.as_ref().filter(|h| !h.same(&inbox.want)).map(|h| h.toward(&inbox.want)) {
                // Watch before scanning, and keep the watches that stay.
                if self.watch {
                    rewatch(&mut watcher, &mut watched, watches(&inbox.want.on), &watch_keys, &tx);
                }
                missing = missing_of(&inbox.want.on);
                if let Some(cur) = self.index()
                    && let Some(ix) = keep_extras(&cur, &mut mid, &inbox.extras)
                {
                    self.publish(ix, &mid, &repaint);
                }
                inbox.extras_new = false;
                have = Some(if t.is_empty() { Scope { cuts: mid.cuts, ..inbox.want.clone() } } else { mid });
                trees = t;
                save.soon(Instant::now());
            }

            if inbox.need_scan {
                inbox.need_scan = false;
                let mut scope = inbox.want.clone();
                self.scan_started(&repaint);
                // Watch before scanning: changes made during a long first
                // scan queue up and are applied once it's done.
                watcher = self.watch.then(|| start_watcher(&watches(&scope.on), &watch_keys, tx.clone())).flatten();
                watched = watches(&scope.on);
                missing = missing_of(&scope.on);
                unread.clear();
                let before = have.as_ref().and_then(|_| self.index());
                let listed = scope.listed();
                let mut sink = ScanSink::default();
                let mut last_pub = Instant::now();
                // Files in the last partial index published (None: none yet).
                let mut pub_len: Option<usize> = None;
                let first_run = have.is_none();
                let mut cancelled = false;
                for root in &scope.on {
                    let mut progress = |s: &ScanSink| {
                        self.look_meanwhile(&mut have, &mut inbox, &repaint);
                        self.scanned.store(s.entries.len(), Relaxed);
                        self.scanned_dirs.store(s.folders.load(Relaxed), Relaxed);
                        // First run: make results searchable while still
                        // scanning. The first one goes out even if empty, so
                        // the UI shows a count instead of a blank "Indexing…".
                        if first_run && last_pub.elapsed() > Duration::from_millis(1500) && pub_len != Some(s.entries.len()) {
                            last_pub = Instant::now();
                            pub_len = Some(s.entries.len());
                            self.publish(Index::build(s.dirs.clone(), s.entries.clone()), &scope, &repaint);
                        } else {
                            repaint();
                        }
                        !self.restart.load(Relaxed)
                    };
                    sink.skip = nested_in(root, &listed);
                    let files = sink.entries.len();
                    if !drive_away(root) && !sink.scan(root, &mut progress) {
                        cancelled = true;
                        break;
                    }
                    // Away files are not deleted ones. Asked again after the
                    // walk: a drive that drops out ends it early, silently.
                    if drive_away(root) {
                        undo_walk(&mut sink, files);
                        if !missing.iter().any(|m| m.root == *root) {
                            missing.push(Missing { root: root.clone(), away: true });
                        }
                        if let Some(cur) = &before {
                            keep_files(cur, root, &scope, &mut sink);
                        }
                    }
                }
                if cancelled {
                    // Start over with whatever asked for the restart.
                    inbox.need_scan = true;
                    self.scanning.store(false, SeqCst);
                    continue;
                }
                let ix = Index::build(sink.dirs, sink.entries);
                save.changed(Instant::now());
                self.write_cache(&ix, &scope, &mut save, &repaint);
                let ix = keep_extras(&ix, &mut scope, &inbox.extras).unwrap_or(ix);
                self.publish(ix, &scope, &repaint);
                inbox.extras_new = false;
                have = Some(scope);
                self.scanning.store(false, SeqCst);
                repaint();
            } else if let Some(mid) = have.clone().filter(|_| !trees.is_empty()) {
                self.scan_started(&repaint);
                let mut scope = Scope { cuts: mid.cuts.clone(), ..inbox.want.clone() };
                let listed = scope.listed();
                let mut sink = ScanSink::default();
                let mut cancelled = false;
                for t in &trees {
                    let mut progress = |s: &ScanSink| {
                        self.look_meanwhile(&mut have, &mut inbox, &repaint);
                        self.scanned.store(s.entries.len(), Relaxed);
                        self.scanned_dirs.store(s.folders.load(Relaxed), Relaxed);
                        repaint();
                        !self.restart.load(Relaxed)
                    };
                    sink.skip = nested_in(t, &listed);
                    let files = sink.entries.len();
                    if !sink.scan(t, &mut progress) {
                        cancelled = true;
                        break;
                    }
                    if drive_away(t) {
                        undo_walk(&mut sink, files);
                        unread.push(t.clone());
                        missing = missing_of(&inbox.want.on);
                    }
                }
                self.scanning.store(false, SeqCst);
                if cancelled {
                    // The index is still complete for `mid`: the next round
                    // works out what is missing from there.
                    continue;
                }
                if let Some(cur) = self.index() {
                    // Anything already indexed in a folder that just came
                    // into scope is a playlist's file from when it was
                    // outside: the walk found it again, perhaps spelled
                    // another way.
                    let stale: Vec<bool> = cur
                        .dirs_lower
                        .iter()
                        .map(|d| {
                            let d = d.trim_end_matches('/');
                            !mid.covers(d) && scope.covers(d)
                        })
                        .collect();
                    let ScanSink { dirs, entries, .. } = sink;
                    let add = entries.into_iter().map(|e| (dirs[e.dir as usize].clone(), e)).collect();
                    let ix = cur.with_changes(|i| stale[cur.dir[i] as usize], add);
                    let ix = keep_extras(&ix, &mut scope, &inbox.extras).unwrap_or(ix);
                    self.publish(ix, &scope, &repaint);
                }
                inbox.extras_new = false;
                have = Some(scope);
                save.soon(Instant::now());
                repaint();
            }

            // Sleep until there is something to do.
            let mut wait: Option<Duration> = None;
            let mut by = |d: Duration| wait = Some(wait.map_or(d, |w| w.min(d)));
            if inbox.extras_new || !self.looked.lock().is_empty() {
                by(Duration::ZERO);
            }
            if !inbox.changes.is_empty() {
                by(Duration::from_millis(250));
            }
            if !missing.is_empty() {
                by(Duration::from_secs(2));
            }
            if let Some(d) = save.due_in(Instant::now()) {
                by(d);
            }
            let cmd = match wait {
                Some(d) => rx.recv_timeout(d),
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match cmd {
                Ok(cmd) => inbox.take(cmd),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            let Some(scope) = have.as_mut().filter(|h| !inbox.need_scan && h.same(&inbox.want)) else { continue };
            if inbox.extras_new {
                inbox.extras_new = false;
                if let Some(cur) = self.index()
                    && let Some(ix) = keep_extras(&cur, scope, &inbox.extras)
                {
                    self.publish(ix, scope, &repaint);
                }
            }
            if !self.apply_looked(scope, &inbox.extras, &repaint).is_empty() {
                save.changed(Instant::now());
            }
            // Back, or known to be deleted now that its drive is there: what
            // to look at. [Liam] A drive that comes back is not read again:
            // the files it had are in the index. Only what never got there is.
            let mut look: Vec<PathBuf> = Vec::new();
            let mut back = false;
            let cur = self.index();
            missing.retain_mut(|m| {
                if m.root.exists() {
                    back = true;
                    if !m.away || !cur.as_ref().is_some_and(|ix| holds(ix, &m.root)) {
                        look.push(m.root.clone());
                    }
                    return false;
                }
                if m.away && !drive_away(&m.root) {
                    m.away = false;
                    look.push(m.root.clone());
                }
                true
            });
            drop(cur);
            if back {
                unread.retain(|t| {
                    let there = t.exists();
                    if there {
                        look.push(t.clone());
                    }
                    !there
                });
                watcher = self.watch.then(|| start_watcher(&watches(&scope.on), &watch_keys, tx.clone())).flatten();
                watched = watches(&scope.on);
            }
            if !look.is_empty() {
                inbox.first_change = Some(Instant::now().checked_sub(Duration::from_secs(10)).unwrap_or_else(Instant::now)); // apply now
                inbox.changes.extend(look.into_iter().map(|r| (r, true)));
            }
            let quiet = inbox.last_change.elapsed() >= Duration::from_millis(200);
            let overdue = inbox.first_change.is_some_and(|t| t.elapsed() >= Duration::from_secs(10));
            if !inbox.changes.is_empty() && (quiet || overdue) {
                inbox.first_change = None;
                let batch: Vec<(PathBuf, bool)> = inbox.changes.drain().collect();
                let structural = batch.iter().any(|(_, structural)| *structural);
                // A root deleted (or its drive unplugged) is polled until it
                // comes back; its watch is dead. Only what an event names, or
                // whose drive letter has gone, is looked at: asking for every
                // root woke a sleeping drive at each change on another one.
                let named: Vec<String> = batch.iter().filter(|(_, s)| *s).map(|(p, _)| lower_key(p)).collect();
                for r in &scope.on {
                    if !structural || missing.iter().any(|m| m.root == *r) {
                        continue;
                    }
                    let k = lower_key(r);
                    let ask = may_be_gone(r) || named.iter().any(|n| under(&k, n));
                    if ask && !r.exists() {
                        missing.push(Missing { root: r.clone(), away: drive_away(r) });
                    }
                }
                if structural {
                    // A root renamed away took its watch along: what is
                    // there now needs one of its own, before it's scanned.
                    if let Some(w) = &mut watcher {
                        let moved: HashSet<String> = batch.iter().filter(|(_, s)| *s).map(|(p, _)| lower_key(p)).collect();
                        for r in scope.on.iter().filter(|r| moved.contains(&lower_key(r))) {
                            let _ = w.unwatch(r);
                            let _ = w.watch(r, notify::RecursiveMode::Recursive);
                        }
                    }
                    // A link may be a plain folder by now: as long as it
                    // counts as a link, its files are hidden from searches.
                    if !scope.cuts.is_empty() {
                        scope.cut_off(&[]);
                    }
                }
                if let Some(cur) = self.index()
                    && let Some(mut ix) = apply_changes_in(&cur, &batch, scope)
                {
                    if structural {
                        ix = restore_extras(&cur, ix, scope, &inbox.extras);
                    }
                    self.publish(ix, scope, &repaint);
                    save.changed(Instant::now());
                }
            }
            // Due means now, whatever else is waiting: the sleep above is
            // zero until this has run.
            if save.due_in(Instant::now()).is_some_and(|d| d.is_zero()) {
                match self.index() {
                    Some(cur) => self.write_cache(&cur, scope, &mut save, &repaint),
                    None => save.saved(),
                }
            }
        }
    }
}

/// What to watch for `roots`: each with everything in it, and the folder it
/// is in by itself (unless a root covers that too): a root renamed away, or
/// another folder put in its place, is news only there.
fn watches(roots: &[PathBuf]) -> Vec<(PathBuf, notify::RecursiveMode)> {
    use notify::RecursiveMode::{NonRecursive, Recursive};
    let keys: Vec<String> = roots.iter().map(|r| lower_key(r)).collect();
    let mut out: Vec<(PathBuf, notify::RecursiveMode)> = roots.iter().map(|r| (r.clone(), Recursive)).collect();
    let mut above: HashSet<String> = HashSet::new();
    for p in roots.iter().filter_map(|r| r.parent()) {
        let k = lower_key(p);
        if !keys.iter().any(|r| under(&k, r)) && above.insert(k) {
            out.push((p.to_path_buf(), NonRecursive));
        }
    }
    out
}

/// Watch `want`, keeping the watches that stay: a new watcher misses what
/// happens between the old one going and it starting, and after a change to
/// the folders no full scan follows to pick that up.
/// On a Mac nothing can be kept: notify 8.2.2 stops its whole stream and starts
/// another from "now" in every `watch` and `unwatch`, and what happens between
/// is missed. No app of ours watches there (the phone has `start_unwatched`);
/// one that did would have to rescan the roots after this.
fn rewatch(
    w: &mut Option<notify::RecommendedWatcher>,
    watched: &mut Vec<(PathBuf, notify::RecursiveMode)>,
    want: Vec<(PathBuf, notify::RecursiveMode)>,
    keys: &RootKeys,
    tx: &Sender<Cmd>,
) {
    match w {
        Some(w) => {
            *keys.write() = root_keys(&want);
            // New ones first: a folder that was in a watched one and is now
            // watched by itself is never without. A folder has one watch,
            // so one that changes its mode has to go before it comes.
            let (again, new): (Vec<_>, Vec<_>) =
                want.iter().filter(|x| !watched.contains(x)).partition(|x| watched.iter().any(|o| o.0 == x.0));
            for x in new {
                let _ = w.watch(&x.0, x.1);
            }
            for x in watched.iter().filter(|x| !want.contains(x)) {
                let _ = w.unwatch(&x.0);
            }
            for x in again {
                let _ = w.watch(&x.0, x.1);
            }
        }
        None => *w = start_watcher(&want, keys, tx.clone()),
    }
    *watched = want;
}

/// The roots being watched, as `lower_key` makes them: shared with the
/// watcher's callback, which outlives a change to the folders (`rewatch`).
type RootKeys = Arc<RwLock<Vec<String>>>;

fn root_keys(watches: &[(PathBuf, notify::RecursiveMode)]) -> Vec<String> {
    watches.iter().filter(|(_, m)| *m == notify::RecursiveMode::Recursive).map(|(p, _)| lower_key(p)).collect()
}

fn start_watcher(
    watches: &[(PathBuf, notify::RecursiveMode)],
    keys: &RootKeys,
    tx: Sender<Cmd>,
) -> Option<notify::RecommendedWatcher> {
    *keys.write() = root_keys(watches);
    let keys = keys.clone();
    let mut w = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        let Ok(ev) = res else { return };
        use notify::EventKind as K;
        use notify::event::ModifyKind;
        let structural = match ev.kind {
            K::Access(_) => return,
            K::Modify(ModifyKind::Data(_) | ModifyKind::Metadata(_)) => false,
            // A folder reported as merely "modified" means its contents
            // changed; the children get their own events.
            K::Modify(ModifyKind::Any | ModifyKind::Other) => false,
            _ => true,
        };
        let paths: Vec<(PathBuf, bool)> = ev
            .paths
            .into_iter()
            // A changed file that isn't audio is nothing to the index:
            // don't wake up.
            .filter(|p| structural || p.file_name().and_then(|n| n.to_str()).and_then(audio_ext_id).is_some())
            // Nor is what lies beside a root, in the folder watched for the
            // root's own sake: a busy one (Downloads) held up real changes,
            // which wait for a quiet moment.
            .filter(|p| {
                let l = lower_key(p);
                keys.read().iter().any(|r| under(&l, r))
            })
            .filter(|p| !is_own(p))
            .map(|p| (p, structural))
            .collect();
        if !paths.is_empty() {
            let _ = tx.send(Cmd::Changed(paths));
        }
    })
    .ok()?;
    for (p, mode) in watches {
        let _ = w.watch(p, *mode);
    }
    Some(w)
}

/// On-disk spelling of event paths. Windows reports a case-only rename with
/// both spellings, and both exist; listing the parent tells which is real.
/// Each parent is listed once per batch.
#[derive(Default)]
struct Spelling {
    dirs: HashMap<PathBuf, Option<Listing>>,
}

/// A folder's entries by exact name, and lower-cased name to the name (None
/// when two names differ only by case).
type Listing = (HashMap<OsString, std::fs::DirEntry>, HashMap<String, Option<OsString>>);

/// Each changed path is looked up in its folder's listing, read once per
/// batch: that gives the on-disk spelling (Windows reports a case-only
/// rename with both spellings, and both exist), and on Windows the size and
/// mtime come with the listing, so a copy of thousands of files costs no
/// stat per file (it was 36 us each).
impl Spelling {
    /// Is `p`'s exact name in its folder's listing?
    fn listed(&mut self, p: &Path) -> bool {
        let (Some(parent), Some(name)) = (p.parent(), p.file_name()) else { return p.exists() };
        if !self.dirs.contains_key(parent) {
            let _ = self.metadata(&parent.join(name));
        }
        self.dirs.get(parent).and_then(|l| l.as_ref()).is_some_and(|(exact, _)| exact.contains_key(name))
    }

    /// The path as spelled on disk and its metadata (links not followed);
    /// NotFound if it doesn't exist.
    fn metadata(&mut self, p: &Path) -> std::io::Result<(PathBuf, std::fs::Metadata)> {
        let stat = |p: &Path| std::fs::symlink_metadata(p).map(|md| (p.to_path_buf(), md));
        let (Some(parent), Some(name)) = (p.parent(), p.file_name()) else { return stat(p) };
        let listing = self.dirs.entry(parent.to_path_buf()).or_insert_with(|| {
            let rd = std::fs::read_dir(parent).ok()?;
            let mut exact = HashMap::new();
            let mut lower: HashMap<String, Option<OsString>> = HashMap::new();
            for e in rd.flatten() {
                let n = e.file_name();
                if let Some(l) = n.to_str().map(crate::index::lower) {
                    // Two names differing only by case: ambiguous.
                    lower.entry(l).and_modify(|v| *v = None).or_insert_with(|| Some(n.clone()));
                }
                exact.insert(n, e);
            }
            Some((exact, lower))
        });
        // The folder can't be listed (gone, or no access): ask directly.
        let Some((exact, lower)) = listing else { return stat(p) };
        let real = if exact.contains_key(name) {
            Some(name.to_os_string())
        } else if std::fs::symlink_metadata(p).is_ok() {
            // It exists under another case: the folder is case-insensitive.
            // (In a case-sensitive one, a deleted Kick.wav must not resolve
            // to a surviving kick.wav, B54.)
            name.to_str().and_then(|n| lower.get(&crate::index::lower(n))).cloned().flatten()
        } else {
            None
        };
        match real.and_then(|r| exact.get(&r).map(|e| (r, e))) {
            Some((r, e)) => match e.metadata() {
                Ok(md) => Ok((parent.join(r), md)),
                Err(_) => stat(&parent.join(r)),
            },
            None => Err(std::io::ErrorKind::NotFound.into()),
        }
    }
}

/// Per folder of `ix`: not in scope (outside every root, or in a folder
/// that's switched off). Empty when none is.
fn outside_dirs(ix: &Index, scope: &Scope) -> Vec<bool> {
    let v: Vec<bool> = ix.dirs_lower.iter().map(|d| !scope.covers(d.trim_end_matches('/'))).collect();
    if v.iter().any(|&o| o) { v } else { Vec::new() }
}

/// `with_extras`, after a look at why a playlist's file isn't in the index:
/// it may be inside a root but where the walk never gets (behind a junction,
/// under `Installer`). Such a file is outside the scope like any other.
/// Files the index has cost a lookup, not a trip to the disk.
fn keep_extras(ix: &Index, scope: &mut Scope, extras: &[PathBuf]) -> Option<Index> {
    let lost: HashSet<&Path> = extras.iter().filter(|p| ix.find(p).is_none()).filter_map(|p| p.parent()).collect();
    scope.cut_off(&lost.into_iter().map(Path::to_path_buf).collect::<Vec<_>>());
    with_extras(ix, scope, extras)
}

/// `ix`, made from `cur` by a live batch, with the playlists' files back in
/// it that a rescanned folder took along (its walk doesn't come to them).
/// Only those are looked for on disk, and mostly there are none: a playlist
/// may name files on a drive that can't be reached, where each look waits
/// for a time-out, and live updates with it.
fn restore_extras(cur: &Index, mut ix: Index, scope: &mut Scope, extras: &[PathBuf]) -> Index {
    let lost = cur.has_outside() && (0..cur.len()).any(|i| cur.is_outside(i) && ix.find(&cur.full_path(i)).is_none());
    if !lost {
        return ix;
    }
    // The ones still in `ix` too: `with_extras` drops what isn't named.
    let held: Vec<PathBuf> = extras.iter().filter(|p| cur.find(p).is_some_and(|i| cur.is_outside(i))).cloned().collect();
    ix.outside = outside_dirs(&ix, scope);
    keep_extras(&ix, scope, &held).unwrap_or(ix)
}

/// `ix` with the playlists' files outside the scope (`extras`) in it, and
/// no other outside files: None if it already is, marks included (so this
/// is also how a folder that was switched off leaves the index). New ones are stat'ed (a
/// file that isn't there is left out: the playlist shows it as missing).
/// Full scans, folder changes and playlist changes call this with every
/// playlist's files; live updates only when a rescanned folder took outside
/// files along, and only with the ones the index had (`restore_extras`).
fn with_extras(ix: &Index, scope: &Scope, extras: &[PathBuf]) -> Option<Index> {
    let inside = |dir: &str| scope.covers(dir);
    // Wanted: path key → path, and the folders they are in.
    let mut want: HashMap<String, &PathBuf> = HashMap::new();
    let mut want_dirs: HashSet<String> = HashSet::new();
    for p in extras {
        let (Some(dir), Some(name)) = (p.parent(), p.file_name().and_then(|n| n.to_str())) else { continue };
        let d = lower_key(dir);
        if d.is_empty() || inside(&d) || audio_ext_id(name).is_none() || is_own(p) {
            continue;
        }
        want.entry(format!("{d}/{}", crate::index::lower(name))).or_insert(p);
        want_dirs.insert(d);
    }
    let outside = outside_dirs(ix, scope);
    let mut have: HashSet<String> = HashSet::new();
    let mut drop: Vec<bool> = Vec::new();
    if !outside.is_empty() {
        drop = vec![false; ix.len()];
        for (i, gone) in drop.iter_mut().enumerate() {
            if !outside[ix.dir[i] as usize] {
                continue;
            }
            let d = ix.dirs_lower[ix.dir[i] as usize].trim_end_matches('/');
            // A whole root switched off is a million of these: only a
            // folder a playlist names costs a key (123 ms became 30).
            if !want_dirs.contains(d) {
                *gone = true;
                continue;
            }
            let k = format!("{d}/{}", String::from_utf8_lossy(ix.name_lower(i)));
            if want.contains_key(&k) {
                have.insert(k);
            } else {
                *gone = true;
            }
        }
    }
    let mut add = Vec::new();
    for (k, p) in &want {
        if have.contains(k) {
            continue;
        }
        let Ok(md) = std::fs::metadata(p) else { continue };
        if !md.is_file() {
            continue;
        }
        let (Some(dir), Some(name)) = (p.parent(), p.file_name().and_then(|n| n.to_str())) else { continue };
        let entry = crate::index::RawEntry { dir: 0, name: name.to_string(), size: md.len(), mtime: crate::index::mtime_of(&md) };
        add.push((dir.to_string_lossy().into_owned(), entry));
    }
    // Nothing in or out, but a folder may have changed sides with all its
    // files named by playlists: the marks still have to follow.
    if add.is_empty() && !drop.contains(&true) && outside == ix.outside {
        return None;
    }
    Some(ix.with_changes(|i| drop.get(i).copied().unwrap_or(false), add))
}

/// Where the file or folder `p` on the disk isn't what `ix` has: the files
/// to apply as changes. Only `p` is read, with what is in it, and the
/// listings of the folders it is in, for the way it is spelled on the disk.
/// Nothing when `progress` ends the walk.
fn differences(ix: &Index, p: &Path, scope: &Scope, progress: &mut dyn FnMut(&ScanSink) -> bool) -> Vec<(PathBuf, bool)> {
    let p = clean_root(p);
    let key = lower_key(&p);
    let Some(root) = scope.on.iter().filter(|r| under(&key, &lower_key(r))).max_by_key(|r| lower_key(r).len()) else {
        return Vec::new();
    };
    if !scope.covers(&key) || drive_away(root) {
        return Vec::new();
    }
    // `p` as the index would spell it: the root's way, then the disk's.
    let mut real = Some((root.clone(), true));
    let mut spelling = Spelling::default();
    for c in p.components().skip(root.components().count()) {
        real = match real {
            Some((dir, true)) => {
                // Left out of every walk, or a link, which none follows.
                if c.as_os_str().to_str().is_none_or(|n| crate::index::skip_dir(n, &dir)) {
                    return Vec::new();
                }
                match spelling.metadata(&dir.join(c)) {
                    Ok((_, md)) if md.file_type().is_symlink() => return Vec::new(),
                    Ok((p, md)) => Some((p, md.is_dir())),
                    Err(_) => None,
                }
            }
            _ => None,
        };
    }
    let mut sink = ScanSink { aside: true, ..Default::default() };
    match real {
        // A file, or what was one: its own path says it all.
        Some((file, false)) => return vec![(file, true)],
        Some((dir, true)) => {
            // Its walk stops at the roots inside it: they have their own.
            let listed = scope.listed();
            let inside = scope.on.iter().filter(|r| {
                let r = lower_key(r);
                r != key && under(&r, &key)
            });
            for t in std::iter::once(&dir).chain(inside) {
                sink.skip = nested_in(t, &listed);
                if !sink.scan(t, progress) {
                    return Vec::new();
                }
            }
        }
        // Gone: the file itself, or the files of the folder below.
        None if ix.find(&p).is_some() => return vec![(p, true)],
        None => {}
    }

    // What the index has there. A playlist's files that no walk gets to are
    // not for this one to miss.
    let mut dirs = vec![false; ix.dirs.len()];
    let sorted = ix.sorted_dirs();
    let at = |k: &str| sorted.partition_point(|&d| *ix.dirs_lower[d as usize] < *k);
    let below = format!("{key}/");
    let own = sorted[at(&key)..].iter().take_while(|&&d| *ix.dirs_lower[d as usize] == *key);
    let inner = sorted[at(&below)..].iter().take_while(|&&d| ix.dirs_lower[d as usize].starts_with(&*below));
    let mut any = false;
    for &d in own.chain(inner) {
        dirs[d as usize] = !ix.outside.get(d as usize).copied().unwrap_or(false);
        any |= dirs[d as usize];
    }
    let had: Vec<usize> = if any { (0..ix.len()).filter(|&i| dirs[ix.dir[i] as usize]).collect() } else { Vec::new() };

    let mut there: HashMap<(&str, &str), (u64, i64)> = sink
        .entries
        .iter()
        .map(|e| ((sink.dirs[e.dir as usize].as_str(), e.name.as_str()), (e.size, e.mtime)))
        .collect();
    let mut out = Vec::new();
    let mut gone = Vec::new();
    for i in had {
        match there.remove(&(ix.dir_str(i), ix.name(i))) {
            Some(now) if now == (ix.size[i], ix.mtime[i]) => {}
            Some(_) => out.push((ix.full_path(i), true)),
            None => gone.push(i),
        }
    }
    // Left in `there`: new, or spelled another way in the index.
    let new: HashSet<String> = there.keys().map(|(d, n)| lower_key(&Path::new(d).join(n))).collect();
    // A folder that changed its case only still opens by its old spelling,
    // and would come back under it.
    let moved = |i: usize| {
        let p = ix.full_path(i);
        new.contains(&lower_key(&p)) && !sink.dir_ids.contains_key(Path::new(ix.dir_str(i)))
    };
    out.extend(gone.into_iter().filter(|&i| !moved(i)).map(|i| (ix.full_path(i), true)));
    out.extend(there.keys().map(|(d, n)| (Path::new(d).join(n), true)));
    out
}

/// `apply_changes_in` with nothing switched off.
#[cfg(test)]
fn apply_changes(ix: &Index, paths: &[(PathBuf, bool)], roots: &[PathBuf]) -> Option<Index> {
    apply_changes_in(ix, paths, &Scope::raw(roots.to_vec(), Vec::new()))
}

/// Apply a batch of changed paths. Returns None if nothing relevant changed.
fn apply_changes_in(ix: &Index, paths: &[(PathBuf, bool)], scope: &Scope) -> Option<Index> {
    let roots = &scope.on[..];
    let listed = scope.listed();
    let root_l: Vec<String> =
        roots.iter().map(|r| r.to_str().map(norm_lower).unwrap_or_default().trim_end_matches('/').to_string()).collect();
    // The root `p` (lower-cased) lies in: equal to it, or below it at a '/'.
    let root_of = |p: &str| {
        root_l
            .iter()
            .enumerate()
            .filter(|(_, r)| p == r.as_str() || (p.starts_with(r.as_str()) && p.as_bytes().get(r.len()) == Some(&b'/')))
            .max_by_key(|(_, r)| r.len())
            .map(|(i, _)| i)
    };

    // Does any indexed folder equal or live under `p`? Binary search over
    // the sorted folder list: folders under p/ are contiguous.
    let sorted = ix.sorted_dirs();
    let dl = |k: u32| &*ix.dirs_lower[k as usize];
    let has_indexed_under = |p: &str| {
        let p = p.trim_end_matches('/');
        let i = sorted.partition_point(|&d| dl(d) < p);
        sorted[i..].iter().map(|&d| dl(d)).take_while(|d| d.starts_with(p)).any(|d| d.len() == p.len() || d.as_bytes()[p.len()] == b'/')
    };
    // Only folders below the root count: a root may itself sit inside a
    // folder named like a skipped one (D:\Installer\Samples).
    let in_skipped = |p: &Path, root: &Path| {
        let mut parent = root.to_path_buf();
        for c in p.components().skip(root.components().count()) {
            if c.as_os_str().to_str().is_some_and(|n| crate::index::skip_dir(n, &parent)) {
                return true;
            }
            parent.push(c);
        }
        false
    };

    let mut remove_ids: HashSet<usize> = HashSet::new();
    // Folders to drop, as (lower-cased key without a trailing '/', the path
    // as spelled by the event or on disk).
    let mut remove_trees: Vec<(String, PathBuf)> = Vec::new();
    let mut add_files: Vec<(PathBuf, std::fs::Metadata)> = Vec::new();
    let mut add_trees: Vec<PathBuf> = Vec::new();
    let mut spelling = Spelling::default();

    for (p, structural) in paths {
        let Some(ps) = p.to_str() else { continue };
        let pl = norm_lower(ps);
        let Some(ri) = root_of(&pl) else { continue };
        // Spelled from its root: a nested root typed in another case has a
        // watch of its own reporting its spelling, and the same file must
        // not be added twice (B53).
        let rest: PathBuf = p.components().skip(roots[ri].components().count()).collect();
        // The event is for a root itself: keep the root's own spelling (its
        // files are spelled from it, B55).
        let is_root = rest.as_os_str().is_empty();
        let respelled = if is_root { roots[ri].clone() } else { roots[ri].join(rest) };
        let key = pl.trim_end_matches('/').to_string(); // `q:/` -> `q:` (B57)
        let p = &respelled;
        let name = p.file_name().and_then(|n| n.to_str());
        let is_audio = name.and_then(audio_ext_id).is_some();
        if !is_audio && !structural {
            continue; // content change of a non-audio file or a folder
        }
        if in_skipped(p, &roots[ri]) || is_own(p) {
            continue;
        }
        // By the lists alone: a link known to cut the walk short may be a
        // plain folder by now.
        if !scope.owner(&key).is_some_and(|(_, on)| on) {
            // In a folder that's switched off, or that folder itself:
            // nothing of its own is indexed. If it's gone, so are the roots
            // inside it.
            if *structural && has_indexed_under(&pl) && std::fs::symlink_metadata(p).is_err() && !drive_away(p) {
                remove_trees.push((key, p.clone()));
            }
            continue;
        }
        // A root may be a link (a junction to another drive): its walk goes
        // in, so what counts is what it leads to.
        let found = if is_root { std::fs::metadata(p).map(|md| (p.clone(), md)) } else { spelling.metadata(p) };
        match found {
            Ok((p, md)) if md.is_file() => {
                if !is_audio {
                    continue;
                }
                let real = p.file_name().and_then(|n| n.to_str());
                let found = ix.find(&p);
                let same = found.is_some_and(|i| {
                    Some(ix.name(i)) == real && ix.size[i] == md.len() && ix.mtime[i] == crate::index::mtime_of(&md)
                });
                if !same {
                    remove_ids.extend(found);
                    add_files.push((p, md));
                }
            }
            Ok((real, md)) if md.is_dir() => {
                // Could be a folder moved in: (re)scan it.
                let real = if is_root { p.clone() } else { real };
                if has_indexed_under(&pl) {
                    remove_trees.push((key, real.clone()));
                }
                add_trees.push(real);
            }
            Ok(_) => {}
            // Not deleted: its drive went. The files stay, for when it's back.
            Err(_) if drive_away(p) => {}
            Err(_) => {
                if is_audio {
                    // Gone. Drop the exact entry; one differing only by case
                    // only if it's gone too (a case-sensitive folder can hold
                    // both).
                    match ix.find_exact(p) {
                        Some(i) => {
                            remove_ids.insert(i);
                        }
                        None => remove_ids
                            .extend(ix.find_all(p).filter(|&i| std::fs::symlink_metadata(ix.full_path(i)).is_err())),
                    }
                }
                if has_indexed_under(&pl) {
                    remove_trees.push((key, p.clone()));
                }
            }
        }
    }
    // A rescanned tree may hold roots of its own, which its walk skips: they
    // were removed with it, so rescan them too (B52).
    for t in add_trees.clone() {
        let lt = lower_key(&t);
        add_trees.extend(roots.iter().filter(|r| {
            let lr = lower_key(r);
            lr != lt && under(&lr, &lt)
        }).cloned());
    }
    add_trees.sort();
    add_trees.dedup();
    // An event inside a rescanned tree may carry a stale parent spelling
    // (a case-only rename of the parent in the same batch): the tree's
    // walk covers it. Roots stay: the outer walk skips them.
    let tree_keys: Vec<String> = add_trees.iter().map(|t| lower_key(t)).collect();
    let root_keys: Vec<String> = roots.iter().map(|r| lower_key(r)).collect();
    let in_other_tree = |l: &str| tree_keys.iter().any(|k| *k != l && under(l, k));
    add_trees.retain(|t| {
        let l = lower_key(t);
        root_keys.contains(&l) || !in_other_tree(&l)
    });
    add_files.retain(|(p, _)| !in_other_tree(&lower_key(p)));

    // New folders that contain no audio don't change anything.
    let mut extra = ScanSink::default();
    for t in &add_trees {
        let mut keep_going = |_: &ScanSink| true;
        extra.skip = nested_in(t, &listed);
        let files = extra.entries.len();
        extra.scan(t, &mut keep_going);
        // The drive went in the middle: what was indexed stays.
        if drive_away(t) {
            undo_walk(&mut extra, files);
            let k = lower_key(t);
            remove_trees.retain(|(r, _)| !under(r, &k));
        }
    }
    if remove_ids.is_empty() && remove_trees.is_empty() && add_files.is_empty() && extra.entries.is_empty() {
        return None;
    }

    // A folder goes with a removed tree if it's spelled like it, or if it
    // differs in case and its own spelling is no longer listed (a case-only
    // rename). In a case-sensitive folder, `sub` stays when `Sub` goes (B56).
    // Deleting a big folder reports every subfolder too: a tree inside
    // another with the same spelling adds nothing, and checking every
    // folder against thousands of trees took seconds.
    remove_trees.sort_by(|a, b| a.0.cmp(&b.0));
    let mut kept: Vec<(String, PathBuf)> = Vec::with_capacity(remove_trees.len());
    for t in remove_trees {
        if !kept.iter().rev().take(64).any(|k| under(&t.0, &k.0) && t.1.starts_with(&k.1)) {
            kept.push(t);
        }
    }
    let remove_trees = kept;
    let dir_removed: Vec<bool> = (0..ix.dirs.len())
        .map(|i| {
            let d = &*ix.dirs_lower[i];
            remove_trees.iter().any(|(key, exact)| {
                if !under(d, key) {
                    return false;
                }
                let ds = &*ix.dirs[i];
                if let Some(es) = exact.to_str()
                    && ds.starts_with(es)
                    && (ds.len() == es.len() || es.ends_with(['\\', '/']) || matches!(ds.as_bytes()[es.len()], b'\\' | b'/'))
                {
                    return true;
                }
                // Differs in case somewhere: a distinct folder only if the
                // index's spelling is still listed at the level it differs.
                let mut prefix = PathBuf::new();
                for (a, b) in Path::new(ds).components().zip(exact.components()) {
                    prefix.push(a);
                    if a != b && spelling.listed(&prefix) {
                        return false;
                    }
                }
                true
            })
        })
        .collect();
    let mut add: Vec<(String, crate::index::RawEntry)> = Vec::with_capacity(add_files.len() + extra.entries.len());
    for (p, md) in &add_files {
        if let (Some(dir), Some(name)) = (p.parent(), p.file_name().and_then(|n| n.to_str())) {
            let e = crate::index::RawEntry { dir: 0, name: name.to_string(), size: md.len(), mtime: crate::index::mtime_of(md) };
            add.push((dir.to_string_lossy().into_owned(), e));
        }
    }
    for e in extra.entries {
        add.push((extra.dirs[e.dir as usize].clone(), e));
    }
    let gone = |i: usize| dir_removed[ix.dir[i] as usize] || remove_ids.contains(&i);
    if add.is_empty() && !(0..ix.len()).any(gone) {
        return None;
    }
    Some(ix.with_changes(gone, add))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(ix: &Index) -> Vec<String> {
        let mut v: Vec<String> = (0..ix.len()).map(|i| ix.full_path(i).to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    fn wait_for(me: &Indexer, pred: impl Fn(&Index) -> bool) -> bool {
        for _ in 0..100 {
            if let Some(ix) = me.index()
                && pred(&ix)
            {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    /// A playlist's file outside the roots is indexed (marked outside),
    /// kept through live updates, and dropped when no playlist names it.
    /// Files inside the roots, missing files and non-audio are left alone.
    #[test]
    fn playlist_files_outside_roots_are_indexed() {
        let base = crate::indexer::real_temp().join(format!("totems-extras-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (root, outside) = (base.join("lib"), base.join("away"));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(root.join("in.wav"), b"x").unwrap();
        std::fs::write(outside.join("far.wav"), b"xyz").unwrap();
        std::fs::write(outside.join("far.txt"), b"x").unwrap();

        let me = Indexer::start(vec![root.clone()], Vec::new(), Arc::new(|| {}));
        assert!(wait_for(&me, |ix| ix.len() == 1));
        me.set_extras(vec![root.join("in.wav"), outside.join("far.wav"), outside.join("far.txt"), outside.join("gone.wav")]);
        assert!(wait_for(&me, |ix| ix.len() == 2), "the outside file joins the index");
        let ix = me.index().unwrap();
        let far = ix.find(&outside.join("far.wav")).expect("indexed");
        assert!(ix.is_outside(far));
        assert_eq!(ix.size[far], 3);
        assert!(!ix.is_outside(ix.find(&root.join("in.wav")).unwrap()));

        // A live update inside the root keeps it.
        std::fs::write(root.join("new.wav"), b"x").unwrap();
        assert!(wait_for(&me, |ix| ix.len() == 3), "live update");
        let ix = me.index().unwrap();
        assert!(ix.find(&outside.join("far.wav")).is_some_and(|i| ix.is_outside(i)));

        // No playlist names it any more: gone.
        me.set_extras(Vec::new());
        assert!(wait_for(&me, |ix| ix.len() == 2 && !ix.has_outside()));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A scan counts every folder it lists, audio or not: on a drive with
    /// little audio the file count sat still for minutes and the status bar
    /// looked stuck.
    #[test]
    fn scan_counts_folders_without_audio() {
        let b = tmpdir("foldercount");
        for i in 0..40 {
            std::fs::create_dir_all(b.join(format!("empty{i}"))).unwrap();
        }
        put(&b.join("sfx").join("a.wav"), 1);
        let mut s = ScanSink::default();
        let mut calls = 0;
        assert!(s.scan(&b, &mut |_| {
            calls += 1;
            true
        }));
        let _ = std::fs::remove_dir_all(&b);
        assert_eq!(s.entries.len(), 1);
        assert_eq!(s.folders.load(Relaxed), 42, "the root, 40 empty folders and sfx");
        assert!(calls >= 1);
    }

    #[test]
    fn live_updates() {
        let base = crate::indexer::real_temp().join(format!("totems-live-{}", std::process::id()));
        let root = base.join("lib");
        let outside = base.join("outside");
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::create_dir_all(outside.join("pack")).unwrap();
        std::fs::write(root.join("a/one.wav"), b"x").unwrap();
        std::fs::write(root.join("a/notes.txt"), b"x").unwrap();
        std::fs::write(root.join("a/._one.wav"), b"x").unwrap(); // macOS metadata
        std::fs::create_dir_all(outside.join("pack/__MACOSX")).unwrap();
        std::fs::write(outside.join("pack/two.flac"), b"x").unwrap();
        std::fs::write(outside.join("pack/._two.flac"), b"x").unwrap();
        std::fs::write(outside.join("pack/__MACOSX/._two.flac"), b"x").unwrap();

        let me = Indexer::start(vec![root.clone()], Vec::new(), Arc::new(|| {}));
        assert!(wait_for(&me, |ix| ix.len() == 1));
        while me.scanning.load(SeqCst) {
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(200)); // watcher armed

        std::fs::write(root.join("a/._three.mp3"), b"x").unwrap();
        std::fs::write(root.join("a/three.mp3"), b"x").unwrap();
        assert!(wait_for(&me, |ix| ix.len() == 2), "new file");

        std::fs::rename(outside.join("pack"), root.join("pack")).unwrap();
        assert!(wait_for(&me, |ix| ix.len() == 3), "folder moved in");

        std::fs::rename(root.join("a"), root.join("b")).unwrap();
        assert!(
            wait_for(&me, |ix| names(ix).iter().all(|n| !n.contains("/a/")) && ix.len() == 3),
            "folder renamed: {:?}",
            me.index().map(|ix| names(&ix))
        );

        std::fs::remove_file(root.join("b/one.wav")).unwrap();
        assert!(wait_for(&me, |ix| ix.len() == 2), "file deleted");
        let all = names(&me.index().unwrap());
        assert!(
            all.iter().all(|n| Path::new(n)
                .components()
                .all(|c| !c.as_os_str().to_string_lossy().starts_with("._") && c.as_os_str() != "__MACOSX")),
            "macOS metadata indexed: {all:?}"
        );
        let _ = std::fs::remove_dir_all(base);
    }


    fn tmpdir(tag: &str) -> PathBuf {
        let d = crate::indexer::real_temp().join(format!("totems-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    fn put(p: &Path, n: usize) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, vec![0u8; n]).unwrap();
    }
    fn scan(roots: &[PathBuf]) -> Index {
        let mut s = ScanSink::default();
        for r in roots {
            s.scan(r, &mut |_| true);
        }
        Index::build(s.dirs, s.entries)
    }
    /// Applying `events` to `before` must give exactly what a fresh full scan gives.
    fn assert_incremental(roots: &[PathBuf], before: &Index, events: &[(PathBuf, bool)]) {
        let inc = apply_changes(before, events, roots);
        let inc = inc.as_ref().unwrap_or(before);
        let paths = |ix: &Index| (0..ix.len()).map(|i| ix.full_path(i)).collect::<Vec<_>>();
        assert_eq!(paths(inc), paths(&scan(roots)));
    }

    /// [Liam] A folder's path in the search box: that folder is looked at
    /// again, and only that one. Without a watcher, so nothing else can have
    /// noticed.
    #[test]
    fn a_folder_looked_at_is_current_and_nothing_else_is() {
        let b = tmpdir("look");
        let (here, other) = (b.join("lib/here"), b.join("lib/other"));
        for f in ["one.wav", "two.wav", "sub/three.wav", "old/four.wav"] {
            put(&here.join(f), 1);
        }
        put(&other.join("five.wav"), 1);
        let me = Indexer::start_unwatched(vec![b.join("lib")], Vec::new(), Arc::new(|| {}));
        assert!(wait_for(&me, |ix| ix.len() == 5));
        while me.scanning.load(SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }

        std::fs::remove_file(here.join("one.wav")).unwrap();
        std::fs::remove_dir_all(here.join("old")).unwrap();
        put(&here.join("sub/three.wav"), 2);
        put(&here.join("new/six.wav"), 1);
        std::fs::remove_file(other.join("five.wav")).unwrap();
        me.look_at(vec![here.clone()]);
        assert!(wait_for(&me, |ix| ix.find(&here.join("new/six.wav")).is_some()), "{:?}", me.index().map(|ix| names(&ix)));
        let ix = me.index().unwrap();
        assert_eq!(ix.len(), 4, "{:?}", names(&ix));
        assert_eq!(ix.size[ix.find(&here.join("sub/three.wav")).unwrap()], 2);
        assert!(ix.find(&other.join("five.wav")).is_some(), "the other folder wasn't asked for");

        // Nothing new: no new index, and no search run again for it.
        let v = me.version.load(SeqCst);
        me.look_at(vec![here.clone()]);
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(me.version.load(SeqCst), v);

        // The folder itself gone, and a single file.
        std::fs::remove_dir_all(&here).unwrap();
        me.look_at(vec![here.clone(), other.join("five.wav")]);
        assert!(wait_for(&me, |ix| ix.is_empty()), "{:?}", me.index().map(|ix| names(&ix)));
        let _ = std::fs::remove_dir_all(&b);
    }

    /// Liam's case: files gone while Totems was closed stayed listed until
    /// the start-up scan had been through every drive (45 s).
    #[test]
    fn a_folder_is_looked_at_in_the_middle_of_a_scan() {
        let b = tmpdir("lookscan");
        let root = b.join("lib");
        put(&root.join("a/one.wav"), 1);
        put(&root.join("a/two.wav"), 1);
        let me = Indexer::start_unwatched(vec![root.clone()], Vec::new(), Arc::new(|| {}));
        assert!(wait_for(&me, |ix| ix.len() == 2));
        while me.scanning.load(SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        me.hold.store(true, SeqCst);
        me.rescan();
        while !me.scanning.load(SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(200)); // the walk has read both files
        std::fs::remove_file(root.join("a/one.wav")).unwrap();
        me.look_at(vec![root.join("a")]);
        assert!(wait_for(&me, |ix| ix.len() == 1), "gone while the scan runs");
        assert!(me.scanning.load(SeqCst));
        // The scan's own result still has it, and must not bring it back.
        me.hold.store(false, SeqCst);
        assert!(wait_for(&me, |_| !me.scanning.load(SeqCst)));
        assert!(wait_for(&me, |ix| ix.len() == 1), "and after it");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// What a look must leave alone: a folder switched off, roots inside the
    /// folder, a path outside every root, one typed in another case, and a
    /// walk that was called off.
    #[test]
    fn differences_keep_to_the_scope() {
        let b = tmpdir("lookscope");
        let root = b.join("lib");
        for f in ["a/one.wav", "a/off/two.wav", "a/off/on/three.wav"] {
            put(&root.join(f), 1);
        }
        put(&b.join("elsewhere/four.wav"), 1);
        let scope = Scope::new(&[root.clone(), root.join("a/off/on")], &[root.join("a/off")]);
        let listed = scope.listed();
        let mut s = ScanSink::default();
        for r in &scope.on {
            s.skip = nested_in(r, &listed);
            s.scan(r, &mut |_| true);
        }
        let ix = Index::build(s.dirs, s.entries);
        assert_eq!(ix.len(), 2);
        let look = |p: &Path| differences(&ix, p, &scope, &mut |_| true);
        assert_eq!(look(&root.join("a")), []);
        assert_eq!(look(&root), []);
        assert_eq!(look(&root.join("a/off")), []);
        assert_eq!(look(&b.join("elsewhere")), []);
        assert_eq!(look(&root.join("a/nothing here")), []);
        if cfg!(windows) {
            assert_eq!(look(&b.join("LIB/A")), []);
        }
        std::fs::remove_file(root.join("a/off/on/three.wav")).unwrap();
        assert_eq!(look(&root.join("a")), [(root.join("a/off/on/three.wav"), true)]);
        assert_eq!(differences(&ix, &root.join("a"), &scope, &mut |_| false), []);
        let _ = std::fs::remove_dir_all(&b);
    }

    /// A look at a folder of 2,000 files in a 1M-file index, 1 file gone:
    /// `cargo test --release bench_look -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_look() {
        let b = tmpdir("benchlook");
        let here = b.join("here");
        for i in 0..2000 {
            put(&here.join(format!("d{}", i % 40)).join(format!("f{i}.wav")), 1);
        }
        let mut s = ScanSink::default();
        s.scan(&here, &mut |_| true);
        for d in 0..20_000 {
            let dir = s.dir_id(&b.join(format!("x{d}")));
            s.entries.extend((0..50).map(|i| crate::index::RawEntry { dir, name: format!("Sound {d} {i}.wav"), size: 1, mtime: 0 }));
        }
        let ix = Index::build(s.dirs, s.entries);
        let scope = Scope::raw(vec![b.clone()], Vec::new());
        ix.sorted_dirs();
        let t = Instant::now();
        assert_eq!(differences(&ix, &here, &scope, &mut |_| true), []);
        println!("look, nothing changed: {:?}", t.elapsed());
        std::fs::remove_file(here.join("d7/f7.wav")).unwrap();
        let t = Instant::now();
        let found = differences(&ix, &here, &scope, &mut |_| true);
        let new = apply_changes_in(&ix, &found, &scope).unwrap();
        println!("look and apply, one file gone: {:?}", t.elapsed());
        assert_eq!(new.len(), ix.len() - 1);
        let _ = std::fs::remove_dir_all(&b);
    }

    /// B10: a case-only folder rename indexed its whole subtree twice.
    #[test]
    fn case_only_folder_rename_does_not_duplicate() {
        let b = tmpdir("caseren");
        let root = b.join("lib");
        put(&root.join("Drums").join("Kick.wav"), 1);
        let ix = scan(std::slice::from_ref(&root));
        std::fs::rename(root.join("Drums"), root.join("drums")).unwrap();
        // Exactly what notify reports on Windows (checked with a real watcher).
        let ev = [(root.join("Drums"), true), (root.join("drums"), true)];
        let r = std::panic::catch_unwind(|| assert_incremental(std::slice::from_ref(&root), &ix, &ev));
        let _ = std::fs::remove_dir_all(b);
        r.unwrap();
    }

    /// B13: a case-only file rename kept the old spelling.
    #[test]
    fn case_only_file_rename_updates_name() {
        let b = tmpdir("casefile");
        let root = b.join("lib");
        put(&root.join("Kick.wav"), 1);
        let ix = scan(std::slice::from_ref(&root));
        std::fs::rename(root.join("Kick.wav"), root.join("kick.wav")).unwrap();
        let ev = [(root.join("Kick.wav"), true), (root.join("kick.wav"), true)];
        let r = std::panic::catch_unwind(|| assert_incremental(std::slice::from_ref(&root), &ix, &ev));
        let _ = std::fs::remove_dir_all(b);
        r.unwrap();
    }

    /// B14: a sibling folder sharing the root's prefix (lib2 vs lib) was indexed.
    #[test]
    fn change_in_sibling_sharing_root_prefix_is_ignored() {
        let b = tmpdir("prefix");
        let root = b.join("lib");
        put(&root.join("a.wav"), 1);
        let ix = scan(std::slice::from_ref(&root));
        put(&b.join("lib2").join("x.wav"), 1);
        let ev = [(b.join("lib2").join("x.wav"), true)];
        let r = std::panic::catch_unwind(|| assert_incremental(std::slice::from_ref(&root), &ix, &ev));
        let _ = std::fs::remove_dir_all(b);
        r.unwrap();
    }

    /// B15: a root inside a folder named like a skipped one got no live adds.
    #[test]
    fn live_add_under_root_inside_skip_named_folder() {
        let b = tmpdir("skipanc");
        let root = b.join("Installer").join("lib");
        put(&root.join("a.wav"), 1);
        let ix = scan(std::slice::from_ref(&root));
        put(&root.join("new.wav"), 1);
        let ev = [(root.join("new.wav"), true)];
        let r = std::panic::catch_unwind(|| assert_incremental(std::slice::from_ref(&root), &ix, &ev));
        let _ = std::fs::remove_dir_all(b);
        r.unwrap();
    }

    /// B16: in a case-sensitive folder, changing Kick.wav dropped kick.wav.
    #[test]
    fn case_sensitive_folder_keeps_case_siblings() {
        let b = tmpdir("cssib");
        let root = b.join("lib");
        std::fs::create_dir_all(&root).unwrap();
        let cs = std::process::Command::new("fsutil")
            .args(["file", "setCaseSensitiveInfo"])
            .arg(&root)
            .arg("enable")
            .output()
            .is_ok_and(|o| o.status.success());
        if !cs {
            return; // needs Windows 10+ case-sensitive folders
        }
        put(&root.join("kick.wav"), 1);
        put(&root.join("Kick.wav"), 2);
        let ix = scan(std::slice::from_ref(&root));
        put(&root.join("Kick.wav"), 3);
        let ev = [(root.join("Kick.wav"), false)];
        let r = std::panic::catch_unwind(|| assert_incremental(std::slice::from_ref(&root), &ix, &ev));
        let _ = std::fs::remove_dir_all(b);
        r.unwrap();
    }

    /// B38: a root typed with a trailing separator listed its own files
    /// under `lib\`, which lookups of `lib\a.wav` never match: a modified
    /// file was indexed twice and a deleted one stayed.
    #[test]
    fn root_with_trailing_separator_live_modify_and_delete() {
        let b = tmpdir("trail");
        let root = b.join("lib");
        put(&root.join("a.wav"), 1);
        let mut s = root.as_os_str().to_owned();
        s.push(std::path::MAIN_SEPARATOR_STR);
        let roots = normalize_roots(&[PathBuf::from(s)]);
        assert_eq!(roots, vec![root.clone()]);
        let ix = scan(&roots);
        put(&root.join("a.wav"), 5);
        let n = apply_changes(&ix, &[(root.join("a.wav"), false)], &roots).map_or(ix.len(), |i| i.len());
        std::fs::remove_file(root.join("a.wav")).unwrap();
        let res = std::panic::catch_unwind(|| assert_incremental(&roots, &ix, &[(root.join("a.wav"), true)]));
        let _ = std::fs::remove_dir_all(b);
        assert_eq!(n, 1, "modify duplicated the entry");
        res.unwrap();
    }

    /// B43: the same folder under two spellings, or a folder inside another
    /// root, was indexed twice.
    #[test]
    fn roots_are_normalised() {
        let p = |s: &str| PathBuf::from(s);
        if cfg!(windows) {
            assert_eq!(normalize_roots(&[p(r"C:\Lib\"), p(r"c:\lib")]), vec![p(r"C:\Lib")]);
            // Nested roots stay (B48); the outer walk skips them instead.
            assert_eq!(normalize_roots(&[p(r"c:\samples"), p(r"C:\")]), vec![p(r"c:\samples"), p(r"C:\")]);
            assert_eq!(normalize_roots(&[p(r"F:\lib"), p(r"F:\lib2")]), vec![p(r"F:\lib"), p(r"F:\lib2")]);
            assert_eq!(clean_root(&p("D:")), p(r"D:\"));
            assert_eq!(nested_in(&p(r"C:\"), &[p(r"C:\"), p(r"c:\Samples"), p(r"D:\x")]), vec![("samples".into(), "c:/samples".into())]);
        }
        let b = tmpdir("casedup");
        put(&b.join("lib/a.wav"), 1);
        let n = scan(&normalize_roots(&[b.join("lib"), b.join("LIB")])).len();
        let _ = std::fs::remove_dir_all(b);
        assert_eq!(n, 1);
    }

    /// B48: a root inside another root was dropped as covered, but the
    /// outer walk never reaches a junction or a folder under a skipped name
    /// (`Installer`): such roots were silently never indexed. Plain nested
    /// roots must still not index anything twice.
    #[test]
    fn nested_roots_are_scanned_once_each() {
        let b = tmpdir("nested");
        let lib = b.join("lib");
        put(&lib.join("top.wav"), 1);
        put(&lib.join("Installer").join("Sounds").join("inst.wav"), 1);
        put(&lib.join("sub").join("sub.wav"), 1);
        put(&b.join("elsewhere").join("linked.wav"), 1);
        let junction = cfg!(windows)
            && std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(lib.join("Linked"))
                .arg(b.join("elsewhere"))
                .output()
                .is_ok_and(|o| o.status.success());
        let mut roots = vec![lib.clone(), lib.join("Installer").join("Sounds"), lib.join("SUB")];
        if junction {
            roots.push(lib.join("Linked"));
        }
        let me = Indexer::start(roots, Vec::new(), Arc::new(|| {}));
        let want = if junction { 4 } else { 3 };
        let ok = wait_for(&me, |ix| ix.len() == want);
        while me.scanning.load(SeqCst) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let got = me.index().map(|ix| names(&ix));
        let _ = std::fs::remove_dir(lib.join("Linked"));
        let _ = std::fs::remove_dir_all(&b);
        assert!(ok, "{got:?}");
        assert_eq!(got.map(|v| v.len()), Some(want), "each file once");
    }

    /// B39: set_roots calls that queued up during a scan were each scanned
    /// in full, including superseded lists.
    #[test]
    fn queued_set_roots_skip_superseded_roots() {
        let b = tmpdir("coalesce");
        let (r0, a, bb) = (b.join("r0"), b.join("a"), b.join("b"));
        for i in 0..3000 {
            put(&r0.join(format!("d{}/r{i}.wav", i % 30)), 0);
        }
        put(&a.join("a_only.wav"), 1);
        put(&bb.join("b_only.wav"), 1);
        let slot: Arc<std::sync::OnceLock<Arc<Indexer>>> = Default::default();
        let saw_a = Arc::new(AtomicBool::new(false));
        let (s2, sa) = (slot.clone(), saw_a.clone());
        let me = Indexer::start(
            vec![r0],
            Vec::new(),
            Arc::new(move || {
                if let Some(me) = s2.get()
                    && let Some(ix) = me.index()
                    && (0..ix.len()).any(|i| ix.name(i) == "a_only.wav")
                {
                    sa.store(true, SeqCst);
                }
            }),
        );
        let _ = slot.set(me.clone());
        me.set_roots(vec![a], Vec::new());
        me.set_roots(vec![bb], Vec::new());
        let ok = wait_for(&me, |ix| ix.len() == 1 && ix.name(0) == "b_only.wav");
        let _ = std::fs::remove_dir_all(&b);
        assert!(ok);
        assert!(!saw_a.load(SeqCst), "superseded roots were scanned and published");
    }

    /// B40: Totems' own folder (index cache, region exports) was indexed by
    /// full scans while live changes there were ignored, so ghosts stayed.
    #[test]
    fn own_folder_never_indexed() {
        let own = cache_path().parent().unwrap().to_path_buf();
        let outer = tmpdir("ownparent");
        put(&outer.join("keep.wav"), 1);
        // A root that contains the app's folder, and one inside it.
        let inside = own.join("lib");
        put(&inside.join("ghost.wav"), 1);
        let n_inside = scan(std::slice::from_ref(&inside)).len();
        assert!(is_own(&inside) && is_own(&own) && !is_own(&outer));
        let mut sibling = own.clone().into_os_string();
        sibling.push("Foo");
        assert!(!is_own(Path::new(&sibling)), "prefix without a separator");
        let _ = std::fs::remove_dir_all(&inside);
        let _ = std::fs::remove_dir_all(&outer);
        assert_eq!(n_inside, 0, "files in the app's own folder were indexed");
    }

    /// B11: running the tests overwrote the user's real index cache.
    #[test]
    fn tests_never_write_the_real_cache() {
        assert!(cache_path().starts_with(std::env::temp_dir()), "{}", cache_path().display());
    }

    /// B12: after a root was deleted and re-created, live updates were dead
    /// for it until the next launch.
    #[test]
    fn root_deleted_and_recreated_is_indexed_again() {
        let b = tmpdir("rootback");
        let root = b.join("lib");
        put(&root.join("a.wav"), 1);
        let me = Indexer::start(vec![root.clone()], Vec::new(), Arc::new(|| {}));
        assert!(wait_for(&me, |ix| ix.len() == 1));
        while me.scanning.load(SeqCst) {
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(200));
        std::fs::remove_dir_all(&root).unwrap();
        assert!(wait_for(&me, |ix| ix.is_empty()), "root deleted");
        put(&root.join("back.wav"), 1);
        let ok = wait_for(&me, |ix| ix.len() == 1 && ix.name(0) == "back.wav");
        let _ = std::fs::remove_dir_all(b);
        assert!(ok, "re-created root not indexed: {:?}", me.index().map(|ix| names(&ix)));
    }

    /// Live update cost on a 1M-file index (one file deleted):
    /// `cargo test --release bench_apply_changes -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_apply_changes() {
        let base = std::env::temp_dir().join("totems-bench-apply");
        let dirs: Vec<String> = (0..20_000).map(|d| base.join(format!("d{d}")).to_string_lossy().into_owned()).collect();
        let entries: Vec<crate::index::RawEntry> = (0..1_000_000u32)
            .map(|i| crate::index::RawEntry { dir: i % 20_000, name: format!("Sound {i:07}.wav"), size: i as u64, mtime: 0 })
            .collect();
        let ix = Index::build(dirs, entries);
        let gone = base.join("d7").join("Sound 0000007.wav");
        assert!(ix.find(&gone).is_some());
        let t = std::time::Instant::now();
        let new = apply_changes(&ix, &[(gone, true)], std::slice::from_ref(&base)).unwrap();
        println!("apply_changes, 1M entries, 1 delete: {:?}", t.elapsed());
        assert_eq!(new.len(), 999_999);
        // Every publish marks folders outside the roots (20k folders, 3 roots).
        let roots = [base.join("d1"), base.join("x"), base];
        let t = std::time::Instant::now();
        let out = outside_dirs(&new, &Scope::new(&roots, &[]));
        println!("outside_dirs, 20k folders, 3 roots: {:?}", t.elapsed());
        assert!(out.is_empty());
    }
    /// A big copy landing: 5,000 new files in 50 folders, applied to a
    /// 250k-entry index: `cargo test --release bench_apply_copy -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_apply_copy() {
        let b = tmpdir("benchcopy");
        let root = b.join("lib");
        for i in 0..5000 {
            put(&root.join(format!("d{}", i % 50)).join(format!("f{i}.wav")), 1);
        }
        let dirs: Vec<String> = (0..2000).map(|d| root.join(format!("old{d}")).to_string_lossy().into_owned()).collect();
        let entries: Vec<crate::index::RawEntry> = (0..250_000u32)
            .map(|i| crate::index::RawEntry { dir: i % 2000, name: format!("o{i}.wav"), size: 1, mtime: 0 })
            .collect();
        let ix = Index::build(dirs, entries);
        let events: Vec<(PathBuf, bool)> =
            (0..5000).map(|i| (root.join(format!("d{}", i % 50)).join(format!("f{i}.wav")), true)).collect();
        let roots = vec![root.clone()];
        let _ = apply_changes(&ix, &events, &roots); // warm the OS cache
        let t = std::time::Instant::now();
        let n = apply_changes(&ix, &events, &roots).map(|ix| ix.len());
        println!("apply_changes, 5k new files on 250k: {:?} -> {n:?}", t.elapsed());
        let _ = std::fs::remove_dir_all(&b);
        assert_eq!(n, Some(255_000));
    }
    /// B52: rescanning a folder above a nested root (here a case-only
    /// rename) dropped the nested root's files until the next full scan.
    #[test]
    fn live_rescan_of_folder_above_nested_root_keeps_its_files() {
        let b = tmpdir("nestlive");
        let lib = b.join("lib");
        put(&lib.join("top.wav"), 1);
        put(&lib.join("Sub").join("mid.wav"), 1);
        put(&lib.join("Sub").join("deep").join("deep.wav"), 1);
        let roots = normalize_roots(&[lib.clone(), lib.join("Sub").join("deep")]);
        let full = |roots: &[PathBuf]| {
            let mut s = ScanSink::default();
            for r in roots {
                s.skip = nested_in(r, roots);
                s.scan(r, &mut |_| true);
            }
            Index::build(s.dirs, s.entries)
        };
        let ix = full(&roots);
        assert_eq!(ix.len(), 3);
        std::fs::rename(lib.join("Sub"), lib.join("sub")).unwrap();
        let ev = [(lib.join("Sub"), true), (lib.join("sub"), true)];
        let got = apply_changes(&ix, &ev, &roots).map(|ix| {
            let mut v: Vec<String> = (0..ix.len()).map(|i| ix.name(i).to_lowercase()).collect();
            v.sort();
            v
        });
        let _ = std::fs::remove_dir_all(&b);
        assert_eq!(got, Some(vec!["deep.wav".to_string(), "mid.wav".into(), "top.wav".into()]));
    }
    /// B53: a nested root typed in another case than on disk has its own
    /// watch, which reports paths in its spelling: new files were added twice.
    #[test]
    fn live_add_in_nested_root_typed_in_other_case_indexed_once() {
        if !cfg!(windows) {
            return;
        }
        let b = tmpdir("nestcase");
        let lib = b.join("Lib");
        put(&lib.join("Sub").join("old.wav"), 1);
        let roots = vec![lib.clone(), b.join("lib").join("sub")];
        let me = Indexer::start(roots, Vec::new(), Arc::new(|| {}));
        assert!(wait_for(&me, |ix| ix.len() == 1));
        while me.scanning.load(SeqCst) {
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(300)); // watchers armed
        put(&lib.join("Sub").join("new.wav"), 1);
        let _ = wait_for(&me, |ix| ix.len() >= 2);
        std::thread::sleep(Duration::from_millis(800)); // let every batch land
        let got = me.index().map(|ix| names(&ix));
        drop(me);
        let _ = std::fs::remove_dir_all(&b);
        assert_eq!(got.as_ref().map(|v| v.len()), Some(2), "{got:#?}");
    }
    /// B54: in a case-sensitive folder holding Kick.wav and kick.wav, deleting
    /// Kick.wav resolved to the survivor by case-insensitive lookup: the
    /// deleted entry stayed.
    #[test]
    fn delete_in_case_sensitive_folder_removes_entry() {
        let b = tmpdir("csdel");
        let root = b.join("lib");
        std::fs::create_dir_all(&root).unwrap();
        let cs = !cfg!(windows)
            || std::process::Command::new("fsutil")
                .args(["file", "setCaseSensitiveInfo"])
                .arg(&root)
                .arg("enable")
                .output()
                .is_ok_and(|o| o.status.success());
        if !cs {
            return;
        }
        put(&root.join("kick.wav"), 1);
        put(&root.join("Kick.wav"), 2);
        // One file where the disk doesn't tell them apart, as most Macs' do.
        if std::fs::read_dir(&root).unwrap().count() == 1 {
            let _ = std::fs::remove_dir_all(b);
            return;
        }
        let ix = scan(std::slice::from_ref(&root));
        assert_eq!(ix.len(), 2);
        std::fs::remove_file(root.join("Kick.wav")).unwrap();
        let ev = [(root.join("Kick.wav"), true)];
        let r = std::panic::catch_unwind(|| assert_incremental(std::slice::from_ref(&root), &ix, &ev));
        let _ = std::fs::remove_dir_all(b);
        r.unwrap();
    }

    fn full_scan(roots: &[PathBuf]) -> Index {
        let mut s = ScanSink::default();
        for r in roots {
            s.skip = nested_in(r, roots);
            s.scan(r, &mut |_| true);
        }
        Index::build(s.dirs, s.entries)
    }

    /// B55: a nested root typed in another case than on disk, whose folder
    /// and a file in it change in one batch: the folder was rescanned under
    /// the disk's spelling and the file added under the root's, twice.
    #[test]
    fn nested_root_folder_and_file_events_in_one_batch_index_once() {
        let b = tmpdir("nestcopy");
        let lib = b.join("Lib");
        put(&lib.join("top.wav"), 1);
        let roots = normalize_roots(&[lib.clone(), b.join("lib").join("sub")]);
        let ix = full_scan(&roots);
        put(&lib.join("Sub").join("a.wav"), 1);
        let ev = [(lib.join("Sub"), true), (lib.join("Sub").join("a.wav"), true)];
        let got = apply_changes(&ix, &ev, &roots).map(|ix| names(&ix));
        let want = names(&full_scan(&roots));
        let _ = std::fs::remove_dir_all(&b);
        assert_eq!(got, Some(want));
    }

    fn case_sensitive(dir: &Path) -> bool {
        !cfg!(windows)
            || std::process::Command::new("fsutil")
                .args(["file", "setCaseSensitiveInfo"])
                .arg(dir)
                .arg("enable")
                .output()
                .is_ok_and(|o| o.status.success())
    }

    /// B56: folder removal ignored case: in a case-sensitive folder holding
    /// `sub` and `Sub`, deleting `Sub` (or moving a new `Sub` in) dropped
    /// `sub`'s files too.
    #[test]
    fn folder_changes_in_case_sensitive_folder_keep_sibling() {
        let b = tmpdir("csdeldir");
        let root = b.join("lib");
        std::fs::create_dir_all(&root).unwrap();
        if !case_sensitive(&root) {
            return;
        }
        put(&root.join("sub").join("keep.wav"), 1);
        put(&root.join("Sub").join("gone.wav"), 2);
        let ix = scan(std::slice::from_ref(&root));
        assert_eq!(ix.len(), 2);
        std::fs::remove_dir_all(root.join("Sub")).unwrap();
        let ev = [(root.join("Sub").join("gone.wav"), true), (root.join("Sub"), true)];
        let r1 = std::panic::catch_unwind(|| assert_incremental(std::slice::from_ref(&root), &ix, &ev));
        // A folder `Sub` moved in next to `sub`.
        let ix = scan(std::slice::from_ref(&root));
        put(&b.join("incoming").join("new.wav"), 3);
        std::fs::rename(b.join("incoming"), root.join("Sub")).unwrap();
        let ev = [(root.join("Sub"), true)];
        let r2 = std::panic::catch_unwind(|| assert_incremental(std::slice::from_ref(&root), &ix, &ev));
        let _ = std::fs::remove_dir_all(b);
        r1.unwrap();
        r2.unwrap();
    }

    /// B57: an event for a drive root itself (a drive coming back) never
    /// removed anything below it: its key kept the trailing '/' (`q:/`).
    #[cfg(windows)]
    #[test]
    fn drive_root_event_rescans_the_drive() {
        let b = tmpdir("substroot");
        put(&b.join("a").join("deep.wav"), 1);
        let Some(letter) = ('P'..='Y').rev().find(|c| !Path::new(&format!("{c}:\\")).exists()) else { return };
        let drive = format!("{letter}:");
        let ok = std::process::Command::new("subst").arg(&drive).arg(&b).output().is_ok_and(|o| o.status.success());
        if !ok {
            let _ = std::fs::remove_dir_all(&b);
            return;
        }
        let root = PathBuf::from(format!("{drive}\\"));
        let roots = normalize_roots(std::slice::from_ref(&root));
        let ix = full_scan(&roots);
        std::fs::rename(root.join("a"), root.join("A")).unwrap();
        std::fs::remove_file(root.join("A").join("deep.wav")).unwrap();
        put(&root.join("A").join("new.wav"), 1);
        let got = apply_changes(&ix, &[(root.clone(), true)], &roots).map(|ix| names(&ix));
        let want = names(&full_scan(&roots));
        let _ = std::process::Command::new("subst").arg(&drive).arg("/d").output();
        let _ = std::fs::remove_dir_all(&b);
        assert_eq!(got, Some(want));
    }
}

#[cfg(test)]
mod live_update_tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = crate::indexer::real_temp().join(format!("totems-live-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    fn put(p: &Path, n: usize) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, vec![0u8; n]).unwrap();
    }
    fn fscan(roots: &[PathBuf]) -> Index {
        let mut s = ScanSink::default();
        for r in roots {
            s.skip = nested_in(r, roots);
            s.scan(r, &mut |_| true);
        }
        Index::build(s.dirs, s.entries)
    }
    fn paths(ix: &Index) -> Vec<PathBuf> {
        (0..ix.len()).map(|i| ix.full_path(i)).collect()
    }
    /// Apply, compare with a fresh scan, clean up, then assert.
    fn check(b: &Path, roots: &[PathBuf], before: &Index, ev: &[(PathBuf, bool)]) {
        let inc = apply_changes(before, ev, roots);
        let got = paths(inc.as_ref().unwrap_or(before));
        let want = paths(&fscan(roots));
        let _ = std::fs::remove_dir_all(b);
        assert_eq!(got, want);
    }
    fn tree(root: &Path) {
        put(&root.join("top.wav"), 1);
        put(&root.join("Drums").join("Kick.wav"), 1);
        put(&root.join("Drums").join("Snares").join("Snare.wav"), 1);
        put(&root.join("Drums").join("Snares").join("Rim").join("Rim.wav"), 1);
        put(&root.join("Keys").join("Piano.wav"), 1);
    }

    #[test]
    fn live_folder_deleted() {
        let b = tmpdir("del");
        let r = b.join("lib");
        tree(&r);
        let roots = normalize_roots(std::slice::from_ref(&r));
        let ix = fscan(&roots);
        std::fs::remove_dir_all(r.join("Drums")).unwrap();
        check(&b, &roots, &ix, &[(r.join("Drums"), true)]);
    }
    #[test]
    fn live_folder_deleted_bottom_up_events() {
        let b = tmpdir("delnest");
        let r = b.join("lib");
        tree(&r);
        let roots = normalize_roots(std::slice::from_ref(&r));
        let ix = fscan(&roots);
        std::fs::remove_dir_all(r.join("Drums")).unwrap();
        let d = r.join("Drums");
        let ev = [
            (d.join("Snares").join("Rim").join("Rim.wav"), true),
            (d.join("Snares").join("Rim"), true),
            (d.join("Snares").join("Snare.wav"), true),
            (d.join("Snares"), true),
            (d.join("Kick.wav"), true),
            (d.clone(), true),
        ];
        check(&b, &roots, &ix, &ev);
    }
    #[test]
    fn live_folder_renamed() {
        let b = tmpdir("ren");
        let r = b.join("lib");
        tree(&r);
        let roots = normalize_roots(std::slice::from_ref(&r));
        let ix = fscan(&roots);
        std::fs::rename(r.join("Drums"), r.join("Percussion")).unwrap();
        check(&b, &roots, &ix, &[(r.join("Drums"), true), (r.join("Percussion"), true)]);
    }
    #[test]
    fn live_case_only_rename_nested() {
        let b = tmpdir("caseonly");
        let r = b.join("lib");
        tree(&r);
        let roots = normalize_roots(std::slice::from_ref(&r));
        let ix = fscan(&roots);
        std::fs::rename(r.join("Drums"), r.join("DRUMS")).unwrap();
        check(&b, &roots, &ix, &[(r.join("Drums"), true), (r.join("DRUMS"), true)]);
    }
    #[test]
    fn live_case_only_rename_inner_and_outer_same_batch() {
        let b = tmpdir("caseonly2");
        let r = b.join("lib");
        tree(&r);
        let roots = normalize_roots(std::slice::from_ref(&r));
        let ix = fscan(&roots);
        std::fs::rename(r.join("Drums").join("Snares"), r.join("Drums").join("snares")).unwrap();
        std::fs::rename(r.join("Drums"), r.join("drums")).unwrap();
        let ev = [
            (r.join("Drums").join("Snares"), true),
            (r.join("Drums").join("snares"), true),
            (r.join("Drums"), true),
            (r.join("drums"), true),
        ];
        check(&b, &roots, &ix, &ev);
    }
    #[test]
    fn live_moved_out_and_in() {
        let b = tmpdir("mv");
        let r = b.join("lib");
        tree(&r);
        put(&b.join("outside").join("Pack").join("x.wav"), 1);
        let roots = normalize_roots(std::slice::from_ref(&r));
        let ix = fscan(&roots);
        std::fs::rename(r.join("Keys"), b.join("Keys")).unwrap();
        std::fs::rename(b.join("outside").join("Pack"), r.join("Pack")).unwrap();
        check(&b, &roots, &ix, &[(r.join("Keys"), true), (r.join("Pack"), true)]);
    }
    #[test]
    fn live_folder_replaced_by_same_name() {
        let b = tmpdir("repl");
        let r = b.join("lib");
        tree(&r);
        put(&b.join("new").join("fresh.wav"), 1);
        let roots = normalize_roots(std::slice::from_ref(&r));
        let ix = fscan(&roots);
        std::fs::rename(r.join("Drums"), b.join("old")).unwrap();
        std::fs::rename(b.join("new"), r.join("Drums")).unwrap();
        check(&b, &roots, &ix, &[(r.join("Drums"), true), (r.join("Drums"), true)]);
    }
    #[test]
    fn live_root_deleted() {
        let b = tmpdir("rootdel");
        let r = b.join("lib");
        tree(&r);
        let roots = normalize_roots(std::slice::from_ref(&r));
        let ix = fscan(&roots);
        std::fs::remove_dir_all(&r).unwrap();
        let inc = apply_changes(&ix, &[(r.clone(), true)], &roots).unwrap();
        let _ = std::fs::remove_dir_all(&b);
        assert_eq!(inc.len(), 0);
    }
    #[test]
    fn live_root_deleted_and_recreated_one_batch() {
        let b = tmpdir("rootre");
        let r = b.join("lib");
        tree(&r);
        let roots = normalize_roots(std::slice::from_ref(&r));
        let ix = fscan(&roots);
        std::fs::remove_dir_all(&r).unwrap();
        put(&r.join("back.wav"), 1);
        check(&b, &roots, &ix, &[(r.clone(), true), (r.clone(), true)]);
    }
    #[test]
    fn live_root_typed_in_other_case_event() {
        let b = tmpdir("rootcase");
        let r = b.join("Lib");
        tree(&r);
        let typed = b.join("lib");
        let roots = normalize_roots(std::slice::from_ref(&typed));
        let ix = fscan(&roots);
        std::fs::remove_dir_all(r.join("Drums")).unwrap();
        put(&r.join("Keys").join("Organ.wav"), 1);
        // The watch was armed on the typed spelling.
        check(&b, &roots, &ix, &[(typed.join("Drums"), true), (typed.join("Keys"), true), (typed.clone(), true)]);
    }
    #[test]
    fn live_many_folders_deleted_one_batch() {
        let b = tmpdir("many");
        let r = b.join("lib");
        for i in 0..200 {
            put(&r.join(format!("F{i}")).join("s").join("a.wav"), 1);
        }
        put(&r.join("keep").join("k.wav"), 1);
        let roots = normalize_roots(std::slice::from_ref(&r));
        let ix = fscan(&roots);
        let mut ev = Vec::new();
        for i in 0..200 {
            std::fs::remove_dir_all(r.join(format!("F{i}"))).unwrap();
            ev.push((r.join(format!("F{i}")).join("s").join("a.wav"), true));
            ev.push((r.join(format!("F{i}")).join("s"), true));
            ev.push((r.join(format!("F{i}")), true));
        }
        check(&b, &roots, &ix, &ev);
    }
    #[test]
    fn live_nested_root_deleted_with_parent() {
        let b = tmpdir("nestdel");
        let lib = b.join("lib");
        tree(&lib);
        put(&lib.join("Drums").join("Snares").join("deep.wav"), 1);
        let roots = normalize_roots(&[lib.clone(), lib.join("Drums").join("Snares")]);
        let ix = fscan(&roots);
        std::fs::remove_dir_all(lib.join("Drums")).unwrap();
        check(&b, &roots, &ix, &[(lib.join("Drums"), true)]);
    }

    /// Nested root whose spelling differs from the outer root's in an
    /// intermediate component (here the outer root's own name). A folder
    /// above the nested root is replaced (moved out, another moved in).
    #[test]
    fn live_nested_root_other_case_ancestor_replaced() {
        let b = tmpdir("nestanc");
        let lib = b.join("lib");
        put(&lib.join("sub").join("deep").join("d.wav"), 1);
        put(&lib.join("sub").join("mid.wav"), 1);
        let roots = normalize_roots(&[lib.clone(), b.join("LIB").join("sub").join("deep")]);
        assert_eq!(roots.len(), 2);
        let ix = fscan(&roots);
        // A same-named folder moved in over it.
        std::fs::rename(lib.join("sub"), b.join("old")).unwrap();
        put(&b.join("new").join("deep").join("d2.wav"), 1);
        std::fs::rename(b.join("new"), lib.join("sub")).unwrap();
        check(&b, &roots, &ix, &[(lib.join("sub"), true), (lib.join("sub"), true)]);
    }

    /// Same, but the only difference is the drive letter's case.
    #[cfg(windows)]
    #[test]
    fn live_nested_root_drive_letter_case() {
        let b = tmpdir("nestdrv");
        let s = b.to_string_lossy().into_owned();
        let lower_drive = PathBuf::from(format!("{}{}", s[..1].to_ascii_lowercase(), &s[1..]));
        let upper_drive = PathBuf::from(format!("{}{}", s[..1].to_ascii_uppercase(), &s[1..]));
        let lib = upper_drive.join("lib");
        put(&lib.join("sub").join("deep").join("d.wav"), 1);
        let roots = normalize_roots(&[lib.clone(), lower_drive.join("lib").join("sub").join("deep")]);
        let ix = fscan(&roots);
        std::fs::rename(lib.join("sub"), b.join("old")).unwrap();
        put(&b.join("new").join("deep").join("d.wav"), 1);
        std::fs::rename(b.join("new"), lib.join("sub")).unwrap();
        check(&b, &roots, &ix, &[(lib.join("sub"), true)]);
    }
}

#[cfg(test)]
mod live_update_bench {
    use super::*;
    fn synth(base: &Path, sub: &str) -> Index {
        let dirs: Vec<String> =
            (0..20_000).map(|d| base.join(sub).join(format!("d{d}")).to_string_lossy().into_owned()).collect();
        let entries: Vec<crate::index::RawEntry> = (0..1_000_000u32)
            .map(|i| crate::index::RawEntry { dir: i % 20_000, name: format!("Sound {i:07}.wav"), size: i as u64, mtime: 0 })
            .collect();
        Index::build(dirs, entries)
    }
    fn time(label: &str, ix: &Index, ev: &[(PathBuf, bool)], roots: &[PathBuf]) {
        let _ = apply_changes(ix, ev, roots);
        let mut best = std::time::Duration::MAX;
        let mut n = None;
        for _ in 0..3 {
            let t = std::time::Instant::now();
            n = apply_changes(ix, ev, roots).map(|ix| ix.len());
            best = best.min(t.elapsed());
        }
        println!("live update {label}: {best:?} -> {n:?}");
    }
    #[test]
    #[ignore]
    fn bench_live_delete_20k_subfolders() {
        let base = std::env::temp_dir().join(format!("totems-livebench-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let roots = vec![base.clone()];
        let ix = synth(&base, "Big");
        time("delete top only", &ix, &[(base.join("Big"), true)], &roots);
        let mut ev: Vec<(PathBuf, bool)> = (0..20_000).map(|d| (base.join("Big").join(format!("d{d}")), true)).collect();
        ev.push((base.join("Big"), true));
        time("delete, 20k folder events", &ix, &ev, &roots);
        std::fs::create_dir_all(base.join("big")).unwrap();
        time("case-only rename", &ix, &[(base.join("Big"), true), (base.join("big"), true)], &roots);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Unticking a folder: its files leave a 1M-file index with no scan.
    /// `cargo test --release bench_folder_off -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_folder_off() {
        let base = std::env::temp_dir().join("totems-offbench");
        let mut ix = synth(&base, "Big");
        let all = Scope::new(std::slice::from_ref(&base), &[]);
        ix.outside = outside_dirs(&ix, &all);
        for (what, off) in [("one folder", base.join("Big").join("d1")), ("the whole root", base.join("Big"))] {
            let (mid, trees) = all.toward(&Scope::new(std::slice::from_ref(&base), &[off]));
            assert!(trees.is_empty());
            // With a playlist file in there, as there may be.
            let extras = [base.join("Big").join("d1").join("Sound 0000001.wav")];
            let mut best = std::time::Duration::MAX;
            let mut n = 0;
            for _ in 0..5 {
                let t = std::time::Instant::now();
                n = with_extras(&ix, &mid, &extras).map_or(ix.len(), |i| i.len());
                best = best.min(t.elapsed());
            }
            println!("switched off, {what}: {best:?}, 1000000 -> {n} files");
        }
    }
}

#[cfg(test)]
mod review_tests2 {
    use super::*;
    /// A file added inside a folder, then the folder case-renamed, in one
    /// batch: the file's event carries the old parent spelling.
    #[test]
    fn live_file_added_then_parent_case_renamed() {
        let b = std::env::temp_dir().join(format!("totems-live-stalefile-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&b);
        let r = b.join("lib");
        std::fs::create_dir_all(r.join("Drums")).unwrap();
        std::fs::write(r.join("Drums").join("Kick.wav"), b"x").unwrap();
        let roots = normalize_roots(std::slice::from_ref(&r));
        let full = |roots: &[PathBuf]| {
            let mut s = ScanSink::default();
            for x in roots {
                s.skip = nested_in(x, roots);
                s.scan(x, &mut |_| true);
            }
            Index::build(s.dirs, s.entries)
        };
        let ix = full(&roots);
        std::fs::write(r.join("Drums").join("New.wav"), b"x").unwrap();
        std::fs::rename(r.join("Drums"), r.join("drums")).unwrap();
        let ev = [(r.join("Drums").join("New.wav"), true), (r.join("Drums"), true), (r.join("drums"), true)];
        let inc = apply_changes(&ix, &ev, &roots).unwrap();
        let p = |ix: &Index| (0..ix.len()).map(|i| ix.full_path(i)).collect::<Vec<_>>();
        let (got, want) = (p(&inc), p(&full(&roots)));
        let _ = std::fs::remove_dir_all(&b);
        assert_eq!(got, want);
    }
}

#[cfg(test)]
mod scope_tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = crate::indexer::real_temp().join(format!("totems-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }
    fn put(p: &Path) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"x").unwrap();
    }
    fn file_names(ix: &Index) -> Vec<String> {
        let mut v: Vec<String> = (0..ix.len()).map(|i| ix.name(i).to_string()).collect();
        v.sort();
        v
    }
    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }
    fn scope(on: &[&str], off: &[&str]) -> Scope {
        Scope::new(&on.iter().map(|s| p(s)).collect::<Vec<_>>(), &off.iter().map(|s| p(s)).collect::<Vec<_>>())
    }
    fn wait_for(me: &Indexer, pred: impl Fn(&Index) -> bool) -> bool {
        for _ in 0..200 {
            if !me.scanning.load(SeqCst)
                && let Some(ix) = me.index()
                && pred(&ix)
            {
                return true;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        false
    }

    #[test]
    fn the_deepest_listed_folder_decides() {
        let s = scope(&["/lib", "/lib/off/kicks"], &["/lib/off", "/elsewhere/off"]);
        assert!(s.covers("/lib") && s.covers("/lib/a/b"));
        assert!(!s.covers("/lib/off") && !s.covers("/lib/off/x"));
        assert!(s.covers("/lib/off/kicks") && s.covers("/lib/off/kicks/808"));
        assert!(!s.covers("/library"), "a sibling that shares the prefix");
        assert!(!s.covers("/other"));
        assert_eq!(s.off.len(), 1, "off outside every root is the same as not listed");
        assert!(scope(&["/a"], &["/b"]).same(&scope(&["/a"], &[])));
        assert!(!scope(&["/a"], &["/a/b"]).same(&scope(&["/a"], &[])));
        // Listed both ways (the app never does): on wins.
        assert!(scope(&["/a"], &["/a"]).covers("/a/x"));
    }

    /// What a change to the folders leaves to scan.
    #[test]
    fn a_folder_change_scans_only_what_is_new() {
        let step = |old: &Scope, new: &Scope| {
            let (mid, trees) = old.toward(new);
            let mut t: Vec<String> = trees.iter().map(|t| lower_key(t)).collect();
            t.sort();
            // Until they are scanned, none of them counts as indexed.
            assert!(trees.iter().all(|t| !mid.covers(&lower_key(t))), "{t:?}");
            t
        };
        let none: Vec<String> = Vec::new();
        // Unticked, or removed: nothing to scan.
        assert_eq!(step(&scope(&["/lib"], &[]), &scope(&["/lib"], &["/lib/x"])), none);
        assert_eq!(step(&scope(&["/lib", "/b"], &[]), &scope(&["/lib"], &[])), none);
        // A root inside another taken off the list: the outer one has it.
        assert_eq!(step(&scope(&["/lib", "/lib/x"], &[]), &scope(&["/lib"], &[])), none);
        // Ticked again, as a root of its own or by leaving the list.
        assert_eq!(step(&scope(&["/lib"], &["/lib/x"]), &scope(&["/lib", "/lib/x"], &[])), ["/lib/x"]);
        assert_eq!(step(&scope(&["/lib"], &["/lib/x"]), &scope(&["/lib"], &[])), ["/lib/x"]);
        // A new root, with a folder off inside it: one walk, which skips it.
        assert_eq!(step(&scope(&["/a"], &[]), &scope(&["/a", "/b"], &["/b/x"])), ["/b"]);
        // A root inside a folder that was off, which leaves the list: the
        // folder's walk stops at the root, so both are walked.
        assert_eq!(
            step(&scope(&["/lib"], &["/lib/x"]), &scope(&["/lib", "/lib/x/y"], &[])),
            ["/lib/x", "/lib/x/y"]
        );
        // A folder that was off inside a new, wider root comes with its walk.
        assert_eq!(step(&scope(&["/r/lib"], &["/r/lib/x"]), &scope(&["/r"], &[])), ["/r"]);
        // Still off under the wider root: not walked.
        assert_eq!(step(&scope(&["/r/lib"], &["/r/lib/x"]), &scope(&["/r"], &["/r/lib/x"])), ["/r"]);
    }

    #[test]
    fn the_cache_is_saved_after_a_quiet_minute() {
        let t0 = Instant::now();
        let s = |n: u64| t0 + Duration::from_secs(n);
        let secs = |n: u64| Some(Duration::from_secs(n));
        let mut c = SaveClock::new(t0);
        assert_eq!(c.due_in(s(0)), None, "nothing to save");
        c.changed(s(0));
        assert_eq!(c.due_in(s(0)), secs(60));
        assert_eq!(c.due_in(s(70)), secs(0));
        // A change every 10 s (a recording): still saved, 5 minutes in.
        for n in 1..=29 {
            c.changed(s(n * 10));
        }
        assert_eq!(c.due_in(s(290)), secs(10));
        assert_eq!(c.due_in(s(300)), secs(0));
        // A failed save: told once, tried again after 30 s, 60 s ... 10 min.
        assert!(c.failed(s(300)));
        assert_eq!(c.due_in(s(300)), secs(30));
        c.changed(s(301));
        assert_eq!(c.due_in(s(301)), secs(29), "a change doesn't bring the retry forward");
        assert!(!c.failed(s(330)));
        assert_eq!(c.due_in(s(330)), secs(60));
        for _ in 0..20 {
            assert!(!c.failed(s(400)));
        }
        assert_eq!(c.due_in(s(400)), secs(600));
        c.saved();
        assert_eq!(c.due_in(s(2000)), None);
        // After the folders changed: soon.
        c.soon(s(2000));
        assert_eq!(c.due_in(s(2000)), secs(2));
        c.saved();
        c.changed(s(2100));
        assert_eq!(c.due_in(s(2100)), secs(60));
        assert!(c.failed(s(2100)), "a new run of failures is told again");
    }

    /// [Liam] A folder unticked inside a ticked one is not indexed, by scans
    /// or live updates; a ticked one inside that is. Ticking it scans only
    /// that folder and never shows fewer files meanwhile; unticking drops
    /// its files with no scan at all.
    #[test]
    fn a_folder_inside_a_root_switches_off_and_on() {
        let b = tmpdir("offinside");
        let (lib, off) = (b.join("lib"), b.join("lib").join("off"));
        let kicks = off.join("kicks");
        put(&lib.join("keep.wav"));
        put(&off.join("skip.wav"));
        put(&off.join("deep").join("skip2.wav"));
        put(&kicks.join("kick.wav"));
        // The fewest files any published index held, once armed.
        let slot: Arc<std::sync::OnceLock<Arc<Indexer>>> = Default::default();
        let fewest = Arc::new(AtomicUsize::new(usize::MAX));
        let (s2, f2) = (slot.clone(), fewest.clone());
        let me = Indexer::start(
            vec![lib.clone(), kicks.clone()],
            vec![off.clone()],
            Arc::new(move || {
                if let Some(ix) = s2.get().and_then(|me| me.index()) {
                    f2.fetch_min(ix.len(), SeqCst);
                }
            }),
        );
        let _ = slot.set(me.clone());
        assert!(wait_for(&me, |ix| file_names(ix) == ["keep.wav", "kick.wav"]), "{:?}", me.index().map(|i| file_names(&i)));
        std::thread::sleep(Duration::from_millis(200)); // watcher armed

        // Live: a new file in the folder that's off stays out.
        put(&off.join("late.wav"));
        put(&lib.join("new.wav"));
        assert!(wait_for(&me, |ix| ix.len() == 3));
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(file_names(&me.index().unwrap()), ["keep.wav", "kick.wav", "new.wav"]);

        // A playlist's file in there is indexed like any outside file.
        me.set_extras(vec![off.join("skip.wav")]);
        assert!(wait_for(&me, |ix| ix.len() == 4));
        let ix = me.index().unwrap();
        assert!(ix.is_outside(ix.find(&off.join("skip.wav")).unwrap()));
        assert!(!ix.is_outside(ix.find(&kicks.join("kick.wav")).unwrap()));

        // Ticked: its three files join; `kicks` is not walked again.
        fewest.store(usize::MAX, SeqCst);
        me.set_roots(vec![lib.clone(), kicks.clone(), off.clone()], Vec::new());
        assert!(wait_for(&me, |ix| ix.len() == 6), "{:?}", me.index().map(|i| file_names(&i)));
        assert!(!me.index().unwrap().has_outside());
        assert_eq!(me.scanned_dirs.load(SeqCst), 2, "only `off` and `off/deep` were listed");
        assert!(fewest.load(SeqCst) >= 4, "a partial index was shown: {}", fewest.load(SeqCst));

        // Unticked: gone, the playlist's file aside, and nothing scanned.
        me.set_roots(vec![lib.clone(), kicks.clone()], vec![off.clone()]);
        assert!(wait_for(&me, |ix| ix.len() == 4), "{:?}", me.index().map(|i| file_names(&i)));
        assert_eq!(me.scanned_dirs.load(SeqCst), 2, "switching off scanned something");
        me.set_extras(Vec::new());
        assert!(wait_for(&me, |ix| file_names(ix) == ["keep.wav", "kick.wav", "new.wav"]));

        // A whole root off and on again: the other root's files never leave.
        fewest.store(usize::MAX, SeqCst);
        me.set_roots(vec![kicks.clone()], Vec::new());
        assert!(wait_for(&me, |ix| file_names(ix) == ["kick.wav"]));
        me.set_roots(vec![lib.clone(), kicks.clone()], vec![off.clone()]);
        assert!(wait_for(&me, |ix| ix.len() == 3));
        assert_eq!(fewest.load(SeqCst), 1);
        let _ = std::fs::remove_dir_all(&b);
    }

    /// Events in a folder that's off change nothing; when the folder goes,
    /// the root inside it goes with it.
    #[test]
    fn live_events_in_a_folder_switched_off() {
        let b = tmpdir("offlive");
        let (lib, off) = (b.join("lib"), b.join("lib").join("off"));
        put(&lib.join("keep.wav"));
        put(&off.join("skip.wav"));
        put(&off.join("kicks").join("kick.wav"));
        let sc = Scope::new(&[lib.clone(), off.join("kicks")], std::slice::from_ref(&off));
        let mut s = ScanSink::default();
        for r in &sc.on {
            s.skip = nested_in(r, &sc.listed());
            s.scan(r, &mut |_| true);
        }
        let ix = Index::build(s.dirs, s.entries);
        assert_eq!(file_names(&ix), ["keep.wav", "kick.wav"]);
        put(&off.join("sub").join("new.wav"));
        let quiet = [(off.join("skip.wav"), false), (off.join("sub"), true), (off.join("sub").join("new.wav"), true), (off.clone(), true)];
        assert!(apply_changes_in(&ix, &quiet, &sc).is_none());
        // A rescan of the root above (a rename, say) still leaves it out.
        let got = apply_changes_in(&ix, &[(lib.clone(), true)], &sc).map(|i| file_names(&i));
        assert!(got.is_none_or(|g| g == ["keep.wav", "kick.wav"]));
        std::fs::remove_dir_all(&off).unwrap();
        let got = apply_changes_in(&ix, &[(off.clone(), true)], &sc).map(|i| file_names(&i));
        let _ = std::fs::remove_dir_all(&b);
        assert_eq!(got, Some(vec!["keep.wav".to_string()]));
    }
}

#[cfg(test)]
#[path = "indexer_edge_tests.rs"]
mod edge_tests;

/// A drive that is away (`subst` makes one that can be taken out).
#[cfg(all(test, windows))]
mod away_tests {
    use super::*;

    /// A made-up drive over a temp folder: out and in again at will.
    struct Drive {
        dir: PathBuf,
        letter: String,
    }

    impl Drive {
        /// One letter per test: they run at the same time.
        fn new(letter: char) -> Option<Drive> {
            let d = Drive {
                dir: std::env::temp_dir().join(format!("totems-away-{letter}-{}", std::process::id())),
                letter: format!("{letter}:"),
            };
            let _ = std::fs::remove_dir_all(&d.dir);
            std::fs::create_dir_all(&d.dir).unwrap();
            if letters() & letter_bit(Path::new(&d.letter)).unwrap() != 0 {
                return None;
            }
            d.plug();
            Some(d)
        }
        fn subst(&self, what: &std::ffi::OsStr) {
            let ok = std::process::Command::new("subst").arg(&self.letter).arg(what).output().unwrap().status.success();
            assert!(ok, "subst {} {what:?}", self.letter);
        }
        fn plug(&self) {
            self.subst(self.dir.as_os_str());
        }
        fn pull(&self) {
            self.subst("/d".as_ref());
        }
        fn put(&self, name: &str) {
            let p = self.dir.join(name);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b"x").unwrap();
        }
        fn root(&self, name: &str) -> PathBuf {
            PathBuf::from(format!("{}\\{name}", self.letter))
        }
    }

    impl Drop for Drive {
        fn drop(&mut self) {
            let _ = std::process::Command::new("subst").arg(&self.letter).arg("/d").output();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn names(me: &Indexer) -> Vec<String> {
        let mut n: Vec<String> = me.index().map(|ix| (0..ix.len()).map(|i| ix.name(i).to_string()).collect()).unwrap_or_default();
        n.sort();
        n
    }

    #[track_caller]
    fn wait(me: &Indexer, want: &[&str]) {
        let t = Instant::now();
        while names(me) != want || me.scanning.load(SeqCst) {
            assert!(t.elapsed() < Duration::from_secs(20), "have {:?}, want {want:?}", names(me));
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Still so after everything pending had its time (the poll is 2 s).
    #[track_caller]
    fn stays(me: &Indexer, want: &[&str]) {
        std::thread::sleep(Duration::from_millis(3500));
        wait(me, want);
    }

    fn rescan(me: &Indexer) {
        let v = me.version.load(SeqCst);
        me.rescan();
        let t = Instant::now();
        while me.version.load(SeqCst) == v || me.scanning.load(SeqCst) {
            assert!(t.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Pulled and put back while Totems runs, with a rescan in between: the
    /// files stay, the drive isn't read again, and is watched again.
    #[test]
    fn a_drive_away_keeps_its_files_and_is_not_read_when_back() {
        let Some(d) = Drive::new('P') else { return };
        d.put("lib/a.wav");
        d.put("lib/sub/b.wav");
        let me = Indexer::start(vec![d.root("lib")], Vec::new(), Arc::new(|| {}));
        wait(&me, &["a.wav", "b.wav"]);
        d.pull();
        rescan(&me);
        assert_eq!(names(&me), ["a.wav", "b.wav"], "rescanned without its drive");
        d.put("lib/unseen.wav");
        std::fs::remove_file(d.dir.join("lib").join("a.wav")).unwrap();
        d.plug();
        stays(&me, &["a.wav", "b.wav"]);
        d.put("lib/live.wav");
        std::fs::write(d.root("lib").join("live.wav"), b"xy").unwrap();
        wait(&me, &["a.wav", "b.wav", "live.wav"]);
        rescan(&me);
        assert_eq!(names(&me), ["b.wav", "live.wav", "unseen.wav"], "rescanned with it");
    }

    /// An event for the folder, or a file in it, that comes as the drive
    /// goes deletes nothing; the same event with the drive there does.
    #[test]
    fn an_event_from_a_drive_that_went_deletes_nothing() {
        let Some(d) = Drive::new('R') else { return };
        d.put("lib/a.wav");
        d.put("lib/sub/b.wav");
        let roots = [d.root("lib")];
        let mut s = ScanSink::default();
        s.scan(&roots[0], &mut |_| true);
        let ix = Index::build(s.dirs, s.entries);
        assert_eq!(ix.len(), 2);
        d.pull();
        for p in [d.root("lib"), d.root("lib\\sub"), d.root("lib\\a.wav")] {
            assert!(apply_changes(&ix, &[(p.clone(), true)], &roots).is_none(), "{}", p.display());
        }
        std::fs::remove_dir_all(d.dir.join("lib")).unwrap();
        d.plug();
        assert_eq!(apply_changes(&ix, &[(roots[0].clone(), true)], &roots).map(|ix| ix.len()), Some(0));
    }

    /// Deleted while the drive was away: gone once the drive says so.
    #[test]
    fn a_folder_deleted_elsewhere_goes_when_the_drive_is_back() {
        let Some(d) = Drive::new('S') else { return };
        d.put("lib/a.wav");
        let me = Indexer::start(vec![d.root("lib")], Vec::new(), Arc::new(|| {}));
        wait(&me, &["a.wav"]);
        d.pull();
        rescan(&me);
        std::fs::remove_dir_all(d.dir.join("lib")).unwrap();
        d.plug();
        wait(&me, &[]);
        d.put("lib/new.wav");
        wait(&me, &["new.wav"]);
    }

    /// What was never read is read when its drive comes: first seen without
    /// it, or ticked while it was away beside a folder that was known.
    #[test]
    fn what_was_never_read_is_read_when_the_drive_comes() {
        let Some(d) = Drive::new('T') else { return };
        d.put("lib/a.wav");
        d.put("lib/off/b.wav");
        d.pull();
        let (lib, off) = (d.root("lib"), d.root("lib\\off"));
        let me = Indexer::start(vec![lib.clone()], vec![off.clone()], Arc::new(|| {}));
        stays(&me, &[]);
        d.plug();
        wait(&me, &["a.wav"]);
        d.pull();
        rescan(&me);
        me.set_roots(vec![lib], Vec::new());
        stays(&me, &["a.wav"]);
        d.plug();
        wait(&me, &["a.wav", "b.wav"]);
    }

    /// Folders of their own inside one that's away: each file once, and what
    /// is switched off stays off.
    #[test]
    fn nested_folders_of_a_drive_away_are_kept_once() {
        let Some(d) = Drive::new('U') else { return };
        d.put("a.wav");
        d.put("in/b.wav");
        d.put("off/c.wav");
        let me = Indexer::start(vec![d.root(""), d.root("in")], vec![d.root("off")], Arc::new(|| {}));
        wait(&me, &["a.wav", "b.wav"]);
        d.pull();
        rescan(&me);
        assert_eq!(names(&me), ["a.wav", "b.wav"]);
    }

    /// Totems closed and started again and again without the drive, and once
    /// with it: in a process of its own, as the tests of one process share
    /// (and overwrite) one saved index.
    #[test]
    fn starts_without_the_drive_lose_nothing() {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "indexer::away_tests::starts_alone", "--ignored", "--nocapture"])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && text.contains("1 passed"), "{text}\n{}", String::from_utf8_lossy(&out.stderr));
    }

    #[test]
    #[ignore = "run by starts_without_the_drive_lose_nothing"]
    fn starts_alone() {
        let Some(d) = Drive::new('Q') else { return };
        d.put("lib/a.wav");
        d.put("lib/sub/b.wav");
        // Another drive's folder, which goes on changing.
        let here = d.dir.with_extension("here");
        std::fs::create_dir_all(&here).unwrap();
        std::fs::write(here.join("0.wav"), b"x").unwrap();
        let roots = vec![d.root("lib"), here.clone()];
        let start = || Indexer::start(roots.clone(), Vec::new(), Arc::new(|| {}));
        wait(&start(), &["0.wav", "a.wav", "b.wav"]);
        d.pull();
        let mut want = vec!["0.wav".to_string(), "a.wav".into(), "b.wav".into()];
        for n in 1..=4 {
            let new = format!("{n}.wav");
            std::fs::write(here.join(&new), b"x").unwrap();
            want.push(new);
            want.sort();
            let want: Vec<&str> = want.iter().map(|s| s.as_str()).collect();
            wait(&start(), &want);
            let saved = Index::load(&cache_path(), &roots, &[]).unwrap();
            assert_eq!(saved.len(), want.len(), "saved by start {n}");
        }
        // Back under a running one: not read. The next start reads it.
        let me = start();
        d.put("lib/unseen.wav");
        d.plug();
        let list: Vec<&str> = want.iter().map(|s| s.as_str()).collect();
        stays(&me, &list);
        let mut list = list;
        list.push("unseen.wav");
        wait(&start(), &list);
        let _ = std::fs::remove_dir_all(here);
    }

    /// Asking whether a drive is there doesn't look for it on a letter that
    /// isn't in Windows' list, and knows a share from a letter.
    #[test]
    fn drives_away_and_there() {
        assert!(!drive_away(&std::env::temp_dir()));
        assert!(!drive_away(&std::env::temp_dir().join("totems-no-such-folder")));
        let free = (b'D'..=b'O').rev().find(|l| letters() & (1 << (l - b'A')) == 0).unwrap() as char;
        assert!(drive_away(Path::new(&format!("{free}:\\x\\y"))));
        assert!(may_be_gone(Path::new(&format!("{free}:\\x"))) && !may_be_gone(&std::env::temp_dir()));
        assert!(may_be_gone(Path::new(r"\\server\share\x")));
    }
}

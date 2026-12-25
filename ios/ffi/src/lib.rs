//! C interface to totems-core for the iPhone proof app: index one folder,
//! search it, play a result through the core's own engine, go on to the next
//! file as the desktop does, and keep playlists. The header is
//! `include/totems.h`.
//!
//! What plays next, and what the playlist commands do, follows the desktop's
//! `App` (src/app.rs: `autoplay_next`, `add_to_playlist`, `remove_from_playlist`,
//! `move_in_playlist`, `pump_playlists`). One file is selected at a time: the
//! one last played (`shown`), which the playlist commands act on.

use std::collections::HashSet;
use std::ffi::{CStr, CString, c_char};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};
use totems_core::index::Index;
use totems_core::indexer::Indexer;
use totems_core::player::{Player, State};
use totems_core::playlist::{self, Done, Io, Loaded, Playlist, Playlists, Seen, next_row, playlist_query, shuffled_row};
use totems_core::query::{self, Options, Query, SortKey};
use totems_core::workers::Waves;

/// As the desktop's (src/app.rs).
const FOLLOWERS: usize = 100;
const MAX_NEXT_FAILS: u32 = 20;
const MAX_PLAYLIST_ADD: usize = 100_000;
/// How many files Previous can go back through while shuffling.
const MAX_BEFORE: usize = 1000;

pub struct Totems {
    indexer: Arc<Indexer>,
    waves: Arc<Waves>,
    inner: Mutex<Inner>,
    lookout: Arc<Lookout>,
    looking: Option<JoinHandle<()>>,
}

/// What the thread that looks for changed folders (`look_out`) is told, and tells.
struct Lookout {
    /// The app is in front (`totems_front`): only then is anything looked at.
    front: AtomicBool,
    stop: AtomicBool,
    /// The playlist folder's files have changed: `poll` reads them again.
    playlists: AtomicBool,
}

/// How often the folders are looked at, and how long copying that never
/// pauses goes without a scan.
const LOOK_EVERY: Duration = Duration::from_millis(500);
const LOOK_OVERDUE: Duration = Duration::from_secs(10);

fn modified(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// Every folder in `root` (and `root`) but `skip`, with its date: a folder's
/// date moves when a file or folder in it comes, goes or is renamed.
fn folder_dates(root: &Path, skip: &Path) -> Vec<(PathBuf, Option<SystemTime>)> {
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
fn list_dates(dir: &Path) -> Vec<(std::ffi::OsString, u64, Option<SystemTime>)> {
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
fn look_out(root: PathBuf, lists: PathBuf, since: SystemTime, indexer: Arc<Indexer>, me: Arc<Lookout>) {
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

/// The Playback menu's ticks (`totems_set_option`).
#[derive(Default, Clone, Copy)]
struct Opts {
    autoplay_next: bool,
    shuffle_playlist: bool,
    loop_playlist: bool,
    looping: bool,
}

/// Whether the playlist folder has been read. Until it has, nothing is edited.
#[derive(Clone, Copy, PartialEq, Debug)]
enum PlRead {
    Waiting,
    Failed,
    Done,
}

/// A row taken out of a playlist: where it was, to put it back.
struct Removed {
    list: String,
    at: usize,
    path: PathBuf,
}

struct Inner {
    player: Player,
    /// The latest search: its text, the index it ran on, the files found, the
    /// playlists they all come from (a `pl:` search), and its number.
    query: String,
    index: Option<Arc<Index>>,
    rows: Vec<u32>,
    lists: Vec<String>,
    missing: usize,
    seq: u32,
    /// The selected file: the one last played. The waveform shows it, also
    /// once stopped, and the playlist commands act on it.
    shown: Option<PathBuf>,
    shown_gen: u32,
    /// Its row in `rows`, if it is there.
    row: Option<usize>,
    opts: Opts,
    /// The files ticked to add to a playlist (or take out of one) in one go,
    /// in the order they were ticked. They stay ticked through other
    /// searches, so files of several can go in together.
    multi: Vec<PathBuf>,
    multi_gen: u32,
    /// A finger is on the waveform: nothing moves on until it is lifted.
    hold: bool,
    /// The load whose ending has been seen.
    advanced_gen: u64,
    next_fails: u32,
    /// Shuffle Playlist: the files that have had their turn this round, the
    /// playlists that round is of, and the files left behind (for Previous).
    shuffle_played: HashSet<PathBuf>,
    shuffle_for: Vec<String>,
    shuffle_before: Vec<PathBuf>,
    rng: u64,
    /// The playing file taken out of its playlists: its load, the playlists,
    /// and the files that followed it, to go on from when it ends.
    removed_playing: Option<(u64, Vec<String>, Vec<PathBuf>)>,
    pls: Arc<Playlists>,
    io: Io,
    pl_read: PlRead,
    pl_edits: u64,
    pl_asked: u64,
    pl_gen: u32,
    undo: Vec<Vec<Removed>>,
    /// For the status bar: (an error, the words).
    notice: Option<(bool, String)>,
}

/// What `totems_wave` found.
#[repr(C)]
#[derive(Default, Debug, Clone, Copy)]
pub struct TotemsWave {
    /// Columns filled so far, from the left.
    pub filled: u32,
    /// The whole file has been read: nothing more will come.
    pub done: u8,
    pub failed: u8,
    /// The file's length in seconds as read (the header's until `done`); 0 if not known.
    pub duration: f64,
}

#[repr(C)]
#[derive(Default, Debug, Clone, Copy)]
pub struct TotemsStatus {
    pub index_version: u64,
    pub files: u32,
    pub scanning: u8,
    pub state: u8,
    pub loading: u8,
    /// A removal from a playlist can be undone.
    pub undo: u8,
    pub position: f64,
    pub duration: f64,
    /// The number of the search that `row` is a row of.
    pub seq: u32,
    /// The selected file's row; -1 if it isn't in those results.
    pub row: i32,
    /// Goes up when another file is selected (`totems_shown`).
    pub shown: u32,
    /// Goes up when the playlists change: search again.
    pub playlists: u32,
    /// The playlist folder has been read: playlists can be edited.
    pub playlists_ready: u8,
    /// How many files are ticked, and a number that goes up when the ticks
    /// change (`totems_selected`).
    pub selected: u32,
    pub selection: u32,
}

fn text(s: *const c_char) -> Option<String> {
    if s.is_null() {
        return None;
    }
    // SAFETY: the caller passes a NUL-terminated string (totems.h).
    unsafe { CStr::from_ptr(s) }.to_str().ok().map(str::to_owned)
}

fn give(s: String) -> *mut c_char {
    CString::new(s.replace('\0', " ")).map(CString::into_raw).unwrap_or(std::ptr::null_mut())
}

/// A field of a line of the text this library gives.
fn clean(x: &str) -> String {
    x.replace(['\t', '\n', '\r'], " ")
}

/// 1234567 as "1,234,567".
fn fmt_int(n: usize) -> String {
    let digits = n.to_string();
    let mut s = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            s.push(',');
        }
        s.push(c);
    }
    s
}

pub fn start(root: &Path) -> Totems {
    let since = SystemTime::now();
    let quiet: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
    let dir = root.join("Playlists");
    let mut inner = Inner {
        player: Player::start(quiet.clone(), None),
        query: String::new(),
        index: None,
        rows: Vec::new(),
        lists: Vec::new(),
        missing: 0,
        seq: 0,
        shown: None,
        shown_gen: 0,
        row: None,
        opts: Opts::default(),
        multi: Vec::new(),
        multi_gen: 0,
        hold: false,
        advanced_gen: 0,
        next_fails: 0,
        shuffle_played: HashSet::new(),
        shuffle_for: Vec::new(),
        shuffle_before: Vec::new(),
        rng: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64) | 1,
        removed_playing: None,
        pls: Arc::new(Playlists { dir, lists: Vec::new() }),
        io: Io::start(quiet.clone()),
        pl_read: PlRead::Waiting,
        pl_edits: 0,
        pl_asked: 0,
        pl_gen: 0,
        undo: Vec::new(),
        notice: None,
    };
    inner.reload_playlists();
    let lists = inner.pls.dir.clone();
    let indexer = Indexer::start_unwatched(vec![root.to_path_buf()], Vec::new(), quiet.clone());
    let lookout = Arc::new(Lookout { front: AtomicBool::new(true), stop: AtomicBool::new(false), playlists: AtomicBool::new(false) });
    let (root, ix, me) = (root.to_path_buf(), indexer.clone(), lookout.clone());
    let looking = std::thread::Builder::new().name("lookout".into()).spawn(move || look_out(root, lists, since, ix, me)).ok();
    Totems { indexer, waves: Waves::new(quiet), inner: Mutex::new(inner), lookout, looking }
}

impl Drop for Totems {
    /// Wait for the playlists that are still to be saved, 3 s at most.
    fn drop(&mut self) {
        self.lookout.stop.store(true, SeqCst);
        if let Some(t) = self.looking.take() {
            t.thread().unpark();
            let _ = t.join();
        }
        self.lock().io.finish(Duration::from_secs(3));
    }
}

impl Inner {
    fn say(&mut self, text: impl Into<String>) {
        self.notice = Some((false, text.into()));
    }

    fn fail(&mut self, text: impl Into<String>) {
        self.notice = Some((true, text.into()));
    }

    fn entry_path(&self, row: usize) -> Option<PathBuf> {
        let ix = self.index.as_ref()?;
        Some(ix.full_path(*self.rows.get(row)? as usize))
    }

    fn row_of(&self, path: &Path) -> Option<usize> {
        let id = self.index.as_ref()?.find(path)?;
        self.rows.iter().position(|&x| x as usize == id)
    }

    /// Select `path`.
    fn show(&mut self, path: PathBuf) {
        if self.shown.as_ref() != Some(&path) {
            self.shown_gen += 1;
            self.shown = Some(path);
        }
    }

    fn play_row(&mut self, row: usize) -> bool {
        let Some(path) = self.entry_path(row) else { return false };
        self.show(path.clone());
        self.row = Some(row);
        self.player.play(path, 0.0);
        true
    }

    /// Tick row `row` and play it (the desktop's Ctrl+click), or untick it.
    /// Whether it is ticked now.
    fn toggle_tick(&mut self, row: usize) -> Option<bool> {
        let path = self.entry_path(row)?;
        self.multi_gen += 1;
        if let Some(i) = self.multi.iter().position(|p| *p == path) {
            self.multi.remove(i);
            return Some(false);
        }
        if self.multi.len() >= MAX_PLAYLIST_ADD {
            self.fail(format!("Too many files selected (most is {})", fmt_int(MAX_PLAYLIST_ADD)));
            return Some(false);
        }
        self.multi.push(path);
        self.play_row(row);
        Some(true)
    }

    fn clear_ticks(&mut self) {
        if !self.multi.is_empty() {
            self.multi.clear();
            self.multi_gen += 1;
        }
    }

    /// The rows of the latest search that are ticked.
    fn ticked_rows(&self) -> Vec<usize> {
        let Some(ix) = self.index.as_ref().filter(|_| !self.multi.is_empty()) else { return Vec::new() };
        let ids: HashSet<usize> = self.multi.iter().filter_map(|p| ix.find(p)).collect();
        self.rows.iter().enumerate().filter(|(_, id)| ids.contains(&(**id as usize))).map(|(row, _)| row).collect()
    }

    /// Take in what a search found.
    fn found(&mut self, text: &str, index: Arc<Index>, found: query::Found) {
        // The same rows again (the playlists changed, this search's didn't)
        // keep their number: a tap on one of them still counts.
        let same = self.index.as_ref().is_some_and(|old| Arc::ptr_eq(old, &index)) && self.rows == found.ids && self.lists == found.lists;
        self.query = text.to_owned();
        self.index = Some(index);
        (self.rows, self.lists, self.missing) = (found.ids, found.lists, found.missing);
        if !same {
            self.seq += 1;
        }
        self.row = self.shown.clone().and_then(|p| self.row_of(&p));
    }

    /// The latest search again, at once: the playlists have changed, and the
    /// next command goes by the rows as they are now.
    fn search_again(&mut self, indexer: &Indexer) {
        let text = self.query.clone();
        if let (Some(ix), Ok(q)) = (indexer.index(), Query::parse(&text, &Options::default())) {
            let found = query::search_in(&ix, &q, sort_for(&text), true, &self.pls);
            self.found(&text, ix, found);
        }
    }

    /// Shuffle Playlist: the row to play after `row` (the file `cur`), which
    /// has had its turn.
    fn shuffled(&mut self, row: Option<usize>, cur: Option<&Path>, loop_pl: bool) -> Option<usize> {
        if self.shuffle_for != self.lists {
            self.shuffle_for = self.lists.clone();
            self.shuffle_played.clear();
            self.shuffle_before.clear();
        }
        if let Some(cur) = cur {
            self.shuffle_played.insert(cur.to_path_buf());
        }
        // xorshift: no need for more.
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        let (next, again) =
            shuffled_row(row, self.rows.len(), loop_pl, |i| self.entry_path(i).is_some_and(|p| self.shuffle_played.contains(&p)), x);
        // The round is over, whether another follows by itself or the next
        // file to be started begins one.
        if again || next.is_none() {
            self.shuffle_played.clear();
        }
        if let (Some(_), Some(cur)) = (next, cur) {
            self.shuffle_before.push(cur.to_path_buf());
            if self.shuffle_before.len() > MAX_BEFORE {
                self.shuffle_before.remove(0);
            }
        }
        next
    }

    /// The row after the file that is playing once it has been taken out of
    /// the playlists shown: the first of the files that followed it.
    fn after_removed(&self, removed: Option<(u64, Vec<String>, Vec<PathBuf>)>, load_gen: u64) -> Option<usize> {
        let (_, _, next) = removed.filter(|(load, lists, _)| *load == load_gen && *lists == self.lists)?;
        Some(next.iter().find_map(|p| self.row_of(p)).unwrap_or(self.rows.len()))
    }

    /// Autoplay Next: a file that played to its end (not one that was
    /// stopped) moves on one row and plays it. Files that won't play are
    /// skipped, up to `MAX_NEXT_FAILS` in a row. In a playlist view, Shuffle
    /// Playlist and Loop Playlist carry on too, Autoplay Next on or not. Loop
    /// wins over all three.
    fn autoplay_next(&mut self) {
        if self.player.state() != State::Ended || self.hold {
            return;
        }
        let Some(cur) = self.player.current.clone() else { return };
        if cur.load_gen == self.advanced_gen {
            return;
        }
        // Each ending is seen once, setting on or off: switching it on later
        // doesn't jump on from a file that ended long ago.
        self.advanced_gen = cur.load_gen;
        let removed = self.removed_playing.take();
        let in_pl = !self.lists.is_empty();
        let (shuffle, loop_pl) = (in_pl && self.opts.shuffle_playlist, in_pl && self.opts.loop_playlist);
        // Nor while files are ticked, as on the desktop with several rows
        // selected: a tap there ticks, and the list is being picked from.
        if !(self.opts.autoplay_next || shuffle || loop_pl) || self.opts.looping || !self.multi.is_empty() {
            return;
        }
        // A file with no audio in it ends without an error.
        let failed = self.player.error().is_some() || self.player.played_nothing();
        self.next_fails = if failed { self.next_fails + 1 } else { 0 };
        if self.next_fails >= MAX_NEXT_FAILS {
            self.next_fails = 0;
            self.fail(format!("Autoplay Next stopped: {MAX_NEXT_FAILS} files in a row wouldn't play"));
            return;
        }
        let row = self.row_of(&cur.path);
        let after = row.map(|r| r + 1).or_else(|| self.after_removed(removed, cur.load_gen));
        let next = match after.filter(|_| cur.end.is_none()) {
            Some(_) if shuffle => self.shuffled(row, Some(&cur.path), loop_pl),
            Some(after) => next_row(after, loop_pl, self.rows.len()),
            None => None, // the file is not in these results
        };
        if let Some(next) = next {
            self.play_row(next);
        }
    }

    /// The Next and Previous buttons: the row below or above the selected
    /// file (with none in the list: the first). In a playlist view they
    /// follow Loop Playlist round the ends, and Shuffle Playlist: Next is
    /// the file that would follow if this one ended, Previous the one before.
    fn step(&mut self, forward: bool) {
        let n = self.rows.len();
        if n == 0 {
            return;
        }
        let in_pl = !self.lists.is_empty();
        let (shuffle, loop_pl) = (in_pl && self.opts.shuffle_playlist, in_pl && self.opts.loop_playlist);
        let next = match (self.row, forward) {
            (row, true) if shuffle => {
                let cur = self.shown.clone();
                self.shuffled(row, cur.as_deref(), loop_pl)
            }
            (_, false) if shuffle => {
                let mut back = None;
                while back.is_none() {
                    let Some(p) = self.shuffle_before.pop() else { break };
                    back = self.row_of(&p);
                }
                back
            }
            (Some(r), true) => next_row(r + 1, loop_pl, n),
            (Some(r), false) => r.checked_sub(1).or_else(|| loop_pl.then(|| n - 1)),
            (None, _) => {
                let load = self.player.current.as_ref().map(|c| c.load_gen);
                let after = load.and_then(|l| self.after_removed(self.removed_playing.clone(), l)).filter(|_| forward);
                match after {
                    Some(after) => next_row(after, loop_pl, n),
                    None => Some(0),
                }
            }
        };
        if let Some(next) = next {
            self.play_row(next);
        }
    }

    // ----------------------------------------------------------- playlists

    fn reload_playlists(&mut self) {
        self.pl_asked = self.pl_edits;
        self.io.load(self.pls.dir.clone(), self.pl_edits);
    }

    /// The playlists are other ones now.
    fn playlists_changed(&mut self, indexer: &Indexer) {
        self.pl_gen += 1;
        indexer.set_extras(self.pls.all_paths());
        self.search_again(indexer);
    }

    /// Take in playlists read in the background (at the start, and when the
    /// app comes back to the front), unless edited since they were asked for.
    fn pump_playlists(&mut self, indexer: &Indexer) {
        while let Ok(done) = self.io.rx.try_recv() {
            match done {
                Done::Loaded(tag, Loaded { mut pls, unread, mut seen }) if tag == self.pl_edits => {
                    let lost = pls.keep(&self.pls, unread);
                    seen.forget(&lost);
                    self.io.accept(seen);
                    if let Some(f) = lost.first() {
                        self.fail(format!("Couldn't read {}", f.display()));
                    }
                    self.pl_read = PlRead::Done;
                    if pls != *self.pls {
                        self.pls = Arc::new(pls);
                        self.playlists_changed(indexer);
                    } else {
                        // Always: the indexer drops outside files no
                        // playlist names any more.
                        indexer.set_extras(self.pls.all_paths());
                    }
                }
                // No folder and nothing in memory: no playlists yet.
                Done::NoFolder(tag) if tag == self.pl_edits && self.pls.lists.is_empty() => {
                    self.pl_read = PlRead::Done;
                    self.io.accept(Seen::nothing(self.pls.dir.clone()));
                    indexer.set_extras(Vec::new());
                }
                // Otherwise what's in memory stays, and goes back on the disk.
                Done::NoFolder(tag) if tag == self.pl_edits => {
                    self.fail("The playlist folder is gone");
                    self.pls.lists.iter().for_each(|l| self.io.save_relative(l));
                }
                Done::NotLoaded(tag, e) if tag == self.pl_edits => {
                    if self.pl_read != PlRead::Done {
                        self.pl_read = PlRead::Failed;
                    }
                    self.fail(format!("Couldn't read the playlist folder: {e}"));
                }
                // Edited since: look again.
                Done::Loaded(..) | Done::NotLoaded(..) | Done::NoFolder(_) => {
                    if self.pl_asked != self.pl_edits {
                        self.reload_playlists();
                    }
                }
                Done::Failed(e) => self.fail(e),
                Done::Exists(file, why) => {
                    let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    self.fail(format!("Not saved: {name} {why}"));
                    // Show that one instead of ours.
                    Arc::make_mut(&mut self.pls).lists.retain(|l| l.file != file);
                    self.pl_edits += 1;
                    self.reload_playlists();
                    self.playlists_changed(indexer);
                }
            }
        }
    }

    /// Whether the playlists can be edited; says so if not.
    fn playlists_ready(&mut self) -> bool {
        let why = match self.pl_read {
            PlRead::Done => return true,
            PlRead::Waiting => "Playlists still loading",
            PlRead::Failed => "Couldn't read the playlist folder",
        };
        self.fail(why);
        false
    }

    /// Change playlist `name` (made if new) and save it in the background,
    /// its files written from the folder (`Io::save_relative`): the app's
    /// own folder is somewhere else after an install. Call
    /// `playlists_changed` after the last edit.
    fn edit_playlist<R>(&mut self, name: &str, f: impl FnOnce(&mut Playlist) -> R) -> R {
        let list = Arc::make_mut(&mut self.pls).get_or_create(name);
        let r = f(list);
        self.io.save_relative(list);
        self.pl_edits += 1;
        r
    }

    /// Add the ticked files, in the order they were ticked (with none ticked:
    /// the selected file; `all`: every result) to `name`. The ticks are
    /// cleared: the files are where they were wanted.
    fn add_to_playlist(&mut self, indexer: &Indexer, name: &str, all: bool) -> bool {
        if !self.playlists_ready() {
            return false;
        }
        let name = self.pls.get(name).map_or_else(|| playlist::clean_name(name), |l| l.name.clone());
        if name.is_empty() {
            return false;
        }
        let ticked = !all && !self.multi.is_empty();
        let paths: Vec<PathBuf> = if ticked {
            self.multi.clone()
        } else if !all {
            self.shown.iter().cloned().collect()
        } else if self.rows.len() > MAX_PLAYLIST_ADD {
            self.fail(format!("Too many results to add (most is {})", fmt_int(MAX_PLAYLIST_ADD)));
            return false;
        } else {
            (0..self.rows.len()).filter_map(|r| self.entry_path(r)).collect()
        };
        if paths.is_empty() {
            self.say(if all { "No results to add" } else { "Play a file first" });
            return false;
        }
        let tried = paths.len();
        let added = self.edit_playlist(&name, |l| l.add(paths));
        if ticked {
            self.clear_ticks();
        }
        self.playlists_changed(indexer);
        self.say(match (added, tried) {
            (0, 1) => format!("Already in {name}"),
            (0, _) => format!("All already in {name}"),
            (1, _) => format!("Added to {name}"),
            (a, _) => format!("Added {} to {name}", fmt_int(a)),
        });
        true
    }

    /// In a playlist view: take the ticked files (with none ticked: the
    /// selected file) out of the playlists shown, never off the disk. One
    /// `undo_remove` puts them all back.
    fn remove_from_playlist(&mut self, indexer: &Indexer) {
        let several = !self.multi.is_empty();
        let paths: Vec<PathBuf> = match (several, self.row, self.shown.clone()) {
            (true, ..) => self.multi.clone(),
            (false, Some(_), Some(path)) => vec![path],
            _ => return,
        };
        if self.lists.is_empty() || !self.playlists_ready() {
            return;
        }
        let mut undo = Vec::new();
        for name in self.lists.clone() {
            if self.pls.get(&name).is_some_and(|l| l.holds_any(&paths)) {
                let gone = self.edit_playlist(&name, |l| l.remove_all(&paths));
                undo.extend(gone.into_iter().map(|(at, path)| Removed { list: name.clone(), at, path }));
            }
        }
        if undo.is_empty() {
            return;
        }
        let mut names: Vec<&str> = undo.iter().map(|u| u.list.as_str()).collect();
        names.dedup();
        let names = names.join(", ");
        let gone: HashSet<&PathBuf> = undo.iter().map(|u| &u.path).collect();
        self.notice = Some((false, match gone.len() {
            1 => format!("Removed from {names}"),
            n => format!("Removed {} from {names}", fmt_int(n)),
        }));
        self.undo.push(undo);
        if self.undo.len() > 100 {
            self.undo.remove(0);
        }
        // Still playing: when it ends, the file that followed it is next.
        if let Some((load_gen, playing)) = self.player.current.as_ref().map(|c| (c.load_gen, c.path.clone()))
            && paths.contains(&playing)
            && let Some(at) = self.row_of(&playing)
        {
            let after = (at + 1..self.rows.len()).take(FOLLOWERS + paths.len());
            let next = after.filter_map(|r| self.entry_path(r)).filter(|p| !paths.contains(p)).take(FOLLOWERS).collect();
            self.removed_playing = Some((load_gen, self.lists.clone(), next));
        }
        self.clear_ticks();
        self.playlists_changed(indexer);
    }

    /// Put the rows last removed back where they were.
    fn undo_remove(&mut self, indexer: &Indexer) {
        if !self.playlists_ready() {
            return;
        }
        let Some(group) = self.undo.pop() else { return };
        // Each playlist's rows are together, in the order they went.
        let mut group = group.into_iter().peekable();
        while let Some(u) = group.next() {
            let mut gone = vec![(u.at, u.path)];
            while let Some(v) = group.next_if(|v| v.list == u.list) {
                gone.push((v.at, v.path));
            }
            self.edit_playlist(&u.list, |l| l.put_back(gone));
        }
        self.playlists_changed(indexer);
        self.say("Put back");
    }

    /// In a playlist view: swap the selected file with the one above or
    /// below it in their playlist.
    fn move_in_playlist(&mut self, indexer: &Indexer, up: bool) {
        if self.lists.is_empty() || !self.playlists_ready() {
            return;
        }
        let (Some(row), Some(a)) = (self.row, self.shown.clone()) else { return };
        let other = if up { row.checked_sub(1) } else { Some(row + 1).filter(|&r| r < self.rows.len()) };
        let Some(b) = other.and_then(|o| self.entry_path(o)) else { return };
        let both = |l: &Playlist| l.index_of(&a).is_some() && l.index_of(&b).is_some();
        match self.lists.iter().find(|n| self.pls.get(n).is_some_and(both)).cloned() {
            Some(name) => {
                self.edit_playlist(&name, |l| {
                    if let (Some(i), Some(j)) = (l.index_of(&a), l.index_of(&b)) {
                        l.paths.swap(i, j);
                    }
                });
                self.playlists_changed(indexer);
            }
            None => self.say("Those two are in different playlists"),
        }
    }
}

/// A `pl:` search shows the playlist's own order.
fn sort_for(text: &str) -> SortKey {
    if query::mentions_playlist(text) { SortKey::Playlist } else { SortKey::Name }
}

/// The lines of `rows`: "<name>\t<folder>".
fn lines(ix: &Index, rows: &[u32]) -> String {
    let mut s = String::new();
    for &i in rows {
        s.push_str(&format!("\n{}\t{}", clean(ix.name(i as usize)), clean(ix.dir_str(i as usize))));
    }
    s
}

impl Totems {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn poll(&self) -> TotemsStatus {
        let mut g = self.lock();
        g.player.poll();
        if self.lookout.playlists.swap(false, SeqCst) {
            g.reload_playlists();
        }
        g.pump_playlists(&self.indexer);
        g.autoplay_next();
        TotemsStatus {
            index_version: self.indexer.version.load(SeqCst),
            files: self.indexer.index().map_or(0, |ix| ix.len() as u32),
            scanning: self.indexer.scanning.load(SeqCst) as u8,
            state: match g.player.state() {
                State::Idle => 0,
                State::Playing => 1,
                State::Paused => 2,
                State::Ended => 3,
            },
            loading: g.player.loading() as u8,
            undo: !g.undo.is_empty() as u8,
            position: g.player.position(),
            duration: g.player.info().and_then(|i| i.duration).unwrap_or(0.0),
            seq: g.seq,
            row: g.row.map_or(-1, |r| r as i32),
            shown: g.shown_gen,
            playlists: g.pl_gen,
            playlists_ready: (g.pl_read == PlRead::Done) as u8,
            selected: g.multi.len() as u32,
            selection: g.multi_gen,
        }
    }

    /// Search, and keep what was found: "ok\t<found>\t<microseconds>\t<seq>\t
    /// <missing>" and the playlists every result comes from, then the first
    /// `limit` rows. The player isn't held up meanwhile.
    pub fn search(&self, text: &str, limit: usize) -> Result<String, String> {
        let ix = self.indexer.index().ok_or("No index yet")?;
        let pls = self.lock().pls.clone();
        let t = Instant::now();
        let q = Query::parse(text, &Options::default())?;
        let found = query::search_in(&ix, &q, sort_for(text), true, &pls);
        let took = t.elapsed();
        let mut g = self.lock();
        g.found(text, ix.clone(), found);
        let mut s = format!("ok\t{}\t{}\t{}\t{}", g.rows.len(), took.as_micros(), g.seq, g.missing);
        for l in &g.lists {
            s.push('\t');
            s.push_str(&clean(l));
        }
        s.push_str(&lines(&ix, &g.rows[..g.rows.len().min(limit)]));
        Ok(s)
    }

    /// `count` rows of search `seq` from row `from`, a line each; None if
    /// there has been another search since.
    pub fn rows(&self, seq: u32, from: usize, count: usize) -> Option<String> {
        let g = self.lock();
        let ix = g.index.as_ref().filter(|_| g.seq == seq)?;
        let from = from.min(g.rows.len());
        Some(lines(ix, &g.rows[from..g.rows.len().min(from.saturating_add(count))]).trim_start_matches('\n').to_owned())
    }

    pub fn play(&self, seq: u32, row: u32) -> bool {
        let mut g = self.lock();
        g.seq == seq && g.play_row(row as usize)
    }

    /// Go to `secs` in the file shown. Stopped or at its end, it plays from there.
    pub fn seek(&self, secs: f64) {
        let mut g = self.lock();
        match (g.player.current.is_some(), g.shown.clone()) {
            (true, _) => g.player.seek(secs),
            (false, Some(path)) => g.player.play(path, secs.max(0.0)),
            (false, None) => {}
        }
    }

    /// Pause, or go on. At the end, or stopped: play the file shown from its start.
    pub fn toggle_pause(&self) {
        let mut g = self.lock();
        match (g.player.state(), g.shown.clone()) {
            (State::Idle, Some(path)) => g.player.play(path, 0.0),
            _ => g.player.toggle_pause(),
        }
    }

    /// The Playback menu's ticks, by number: 0 Autoplay Next, 1 Shuffle
    /// Playlist, 2 Loop Playlist, 3 Loop, 4 Crossfade Loop.
    pub fn set_option(&self, option: u32, on: bool) {
        let mut g = self.lock();
        match option {
            0 => g.opts.autoplay_next = on,
            1 => g.opts.shuffle_playlist = on,
            2 => g.opts.loop_playlist = on,
            3 => {
                g.opts.looping = on;
                g.player.set_loop(on);
            }
            4 => g.player.set_loop_crossfade(on),
            _ => {}
        }
    }

    /// "<name>\t<folder>" of the selected file.
    pub fn shown(&self) -> Option<String> {
        let g = self.lock();
        let p = g.shown.as_ref()?;
        let part = |x: Option<&std::ffi::OsStr>| clean(&x.unwrap_or_default().to_string_lossy());
        Some(format!("{}\t{}", part(p.file_name()), part(p.parent().map(Path::as_os_str))))
    }

    /// "ok" (or "waiting", "failed": the folder hasn't been read) and the
    /// folder, then a line a playlist: its name, how many files, its search.
    pub fn playlists(&self) -> String {
        let g = self.lock();
        let state = match g.pl_read {
            PlRead::Done => "ok",
            PlRead::Waiting => "waiting",
            PlRead::Failed => "failed",
        };
        let mut s = format!("{state}\t{}", clean(&g.pls.dir.to_string_lossy()));
        for l in &g.pls.lists {
            s.push_str(&format!("\n{}\t{}\t{}", clean(&l.name), l.paths.len(), clean(&playlist_query(&[&l.name]))));
        }
        s
    }

    /// The waveform of the file shown, as the desktop draws it unzoomed:
    /// `out` takes a (min, max) pair for each column.
    pub fn wave(&self, out: &mut [f32]) -> TotemsWave {
        let g = self.lock();
        let Some(path) = g.shown.clone() else { return TotemsWave::default() };
        let stamp = self.indexer.index().and_then(|ix| ix.find(&path).map(|i| (ix.size[i], ix.mtime[i]))).unwrap_or((0, 0));
        let wave = self.waves.get(&path, stamp);
        let cols = out.len() / 2;
        let mut filled = 0;
        {
            let peaks = wave.peaks.read();
            let expected = wave.expected_blocks.read().unwrap_or(peaks.len()).max(1);
            for x in 0..cols {
                let from = x * expected / cols;
                if from >= peaks.len() {
                    break;
                }
                let to = ((x + 1) * expected / cols).max(from + 1).min(peaks.len());
                let (lo, hi) = peaks[from..to].iter().fold((0f32, 0f32), |(lo, hi), &(a, b)| (lo.min(a), hi.max(b)));
                (out[x * 2], out[x * 2 + 1]) = (lo.clamp(-1.0, 1.0), hi.clamp(-1.0, 1.0));
                filled = x + 1;
            }
        }
        // One length for the file, as on the desktop: what was read, once it
        // has been, and the player goes by that too.
        let p = &g.player;
        let info = p.current.as_ref().filter(|c| c.path == path).and_then(|_| p.info());
        let read = wave.read_frames();
        if let (Some(n), Some(_)) = (read, &info) {
            p.correct_length(n);
        }
        let rate = info.as_ref().map_or(0, |i| i.rate);
        let duration = read.filter(|_| rate > 0).map(|n| n as f64 / rate as f64).or(info.and_then(|i| i.duration)).unwrap_or(0.0);
        let failed = wave.failed.load(SeqCst);
        TotemsWave { filled: filled as u32, done: (wave.done.load(SeqCst) || failed) as u8, failed: failed as u8, duration }
    }

    pub fn error(&self) -> Option<String> {
        let g = self.lock();
        g.player.error().or_else(|| g.player.device_error.clone())
    }
}

/// # Safety
/// `root` is a NUL-terminated string or NULL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_start(root: *const c_char) -> *mut Totems {
    match text(root) {
        Some(r) => Box::into_raw(Box::new(start(Path::new(&r)))),
        None => std::ptr::null_mut(),
    }
}

/// # Safety
/// `t` came from `totems_start` and isn't used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_free(t: *mut Totems) {
    if !t.is_null() {
        // SAFETY: see above.
        drop(unsafe { Box::from_raw(t) });
    }
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_front(t: *mut Totems, on: i32) {
    // SAFETY: see above.
    if let Some(t) = unsafe { t.as_ref() } {
        t.lookout.front.store(on != 0, SeqCst);
        if let Some(l) = &t.looking {
            l.thread().unpark();
        }
    }
}

/// # Safety
/// `t` came from `totems_start`; `out` points to a `TotemsStatus`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_poll(t: *mut Totems, out: *mut TotemsStatus) {
    // SAFETY: see above.
    if let (Some(t), Some(out)) = unsafe { (t.as_ref(), out.as_mut()) } {
        *out = t.poll();
    }
}

/// # Safety
/// `t` came from `totems_start`; `query` is a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_search(t: *mut Totems, query: *const c_char, limit: u32) -> *mut c_char {
    // SAFETY: see above.
    let (Some(t), Some(q)) = (unsafe { t.as_ref() }, text(query)) else { return give("error\tBad call".into()) };
    give(t.search(&q, limit as usize).unwrap_or_else(|e| format!("error\t{e}")))
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_rows(t: *mut Totems, seq: u32, from: u32, count: u32) -> *mut c_char {
    // SAFETY: see above.
    unsafe { t.as_ref() }.and_then(|t| t.rows(seq, from as usize, count as usize)).map_or(std::ptr::null_mut(), give)
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_play(t: *mut Totems, seq: u32, row: u32) -> i32 {
    // SAFETY: see above.
    unsafe { t.as_ref() }.is_some_and(|t| t.play(seq, row)) as i32
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_select(t: *mut Totems, seq: u32, row: u32) -> i32 {
    // SAFETY: see above.
    let Some(t) = (unsafe { t.as_ref() }) else { return -1 };
    let mut g = t.lock();
    let ticked = if g.seq == seq { g.toggle_tick(row as usize) } else { None };
    ticked.map_or(-1, |on| on as i32)
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_select_clear(t: *mut Totems) {
    // SAFETY: see above.
    if let Some(t) = unsafe { t.as_ref() } {
        t.lock().clear_ticks();
    }
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_selected(t: *mut Totems, seq: u32) -> *mut c_char {
    // SAFETY: see above.
    let Some(t) = (unsafe { t.as_ref() }) else { return std::ptr::null_mut() };
    let g = t.lock();
    if g.seq != seq {
        return std::ptr::null_mut();
    }
    give(g.ticked_rows().iter().map(usize::to_string).collect::<Vec<_>>().join("\n"))
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_step(t: *mut Totems, forward: i32) {
    // SAFETY: see above.
    if let Some(t) = unsafe { t.as_ref() } {
        t.lock().step(forward != 0);
    }
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_stop(t: *mut Totems) {
    // SAFETY: see above.
    if let Some(t) = unsafe { t.as_ref() } {
        t.lock().player.stop();
    }
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_seek(t: *mut Totems, secs: f64) {
    // SAFETY: see above.
    if let Some(t) = unsafe { t.as_ref() } {
        t.seek(secs);
    }
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_hold(t: *mut Totems, on: i32) {
    // SAFETY: see above.
    if let Some(t) = unsafe { t.as_ref() } {
        t.lock().hold = on != 0;
    }
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_toggle_pause(t: *mut Totems) {
    // SAFETY: see above.
    if let Some(t) = unsafe { t.as_ref() } {
        t.toggle_pause();
    }
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_set_option(t: *mut Totems, option: u32, on: i32) {
    // SAFETY: see above.
    if let Some(t) = unsafe { t.as_ref() } {
        t.set_option(option, on != 0);
    }
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_shown(t: *mut Totems) -> *mut c_char {
    // SAFETY: see above.
    unsafe { t.as_ref() }.and_then(Totems::shown).map_or(std::ptr::null_mut(), give)
}

/// # Safety
/// `t` came from `totems_start`; `minmax` has room for `2 * columns` numbers;
/// `out` points to a `TotemsWave`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_wave(t: *mut Totems, minmax: *mut f32, columns: u32, out: *mut TotemsWave) {
    // SAFETY: see above.
    let (Some(t), Some(out)) = (unsafe { t.as_ref() }, unsafe { out.as_mut() }) else { return };
    if minmax.is_null() {
        return;
    }
    // SAFETY: see above.
    *out = t.wave(unsafe { std::slice::from_raw_parts_mut(minmax, columns as usize * 2) });
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_set_volume_db(t: *mut Totems, db: f32) {
    // SAFETY: see above.
    if let Some(t) = unsafe { t.as_ref() } {
        t.lock().player.set_volume_db(db);
    }
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_playlists(t: *mut Totems) -> *mut c_char {
    // SAFETY: see above.
    unsafe { t.as_ref() }.map_or(std::ptr::null_mut(), |t| give(t.playlists()))
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_playlists_reload(t: *mut Totems) {
    // SAFETY: see above.
    if let Some(t) = unsafe { t.as_ref() } {
        t.lock().reload_playlists();
    }
}

/// # Safety
/// `t` came from `totems_start`; `name` is a NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_playlist_add(t: *mut Totems, name: *const c_char, all: i32) -> i32 {
    // SAFETY: see above.
    let (Some(t), Some(name)) = (unsafe { t.as_ref() }, text(name)) else { return 0 };
    t.lock().add_to_playlist(&t.indexer, &name, all != 0) as i32
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_playlist_remove(t: *mut Totems) {
    // SAFETY: see above.
    if let Some(t) = unsafe { t.as_ref() } {
        t.lock().remove_from_playlist(&t.indexer);
    }
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_playlist_undo(t: *mut Totems) {
    // SAFETY: see above.
    if let Some(t) = unsafe { t.as_ref() } {
        t.lock().undo_remove(&t.indexer);
    }
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_playlist_move(t: *mut Totems, up: i32) {
    // SAFETY: see above.
    if let Some(t) = unsafe { t.as_ref() } {
        t.lock().move_in_playlist(&t.indexer, up != 0);
    }
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_notice(t: *mut Totems) -> *mut c_char {
    // SAFETY: see above.
    let said = unsafe { t.as_ref() }.and_then(|t| t.lock().notice.take());
    said.map_or(std::ptr::null_mut(), |(error, text)| give(format!("{}\t{}", if error { "error" } else { "info" }, clean(&text))))
}

/// # Safety
/// `t` came from `totems_start`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_error(t: *mut Totems) -> *mut c_char {
    // SAFETY: see above.
    unsafe { t.as_ref() }.and_then(Totems::error).map_or(std::ptr::null_mut(), give)
}

/// # Safety
/// `s` came from this library and isn't used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_string_free(s: *mut c_char) {
    if !s.is_null() {
        // SAFETY: see above.
        drop(unsafe { CString::from_raw(s) });
    }
}

/// # Safety
/// `dir` is a NUL-terminated string or NULL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_seed_demo(dir: *const c_char) -> i32 {
    text(dir).map_or(0, |d| seed_demo(Path::new(&d)) as i32)
}

/// Four short sounds, so there is something to find on a phone with no
/// files yet. 44.1 kHz on purpose: a phone plays at 48 kHz, so they go
/// through the resampler.
pub fn seed_demo(dir: &Path) -> usize {
    const RATE: f64 = 44100.0;
    let tau = std::f64::consts::TAU;
    /// Seconds in and white noise to a sample.
    type Wave<'a> = &'a dyn Fn(f64, f64) -> f64;
    let sounds: [(&str, f64, Wave); 4] = [
        ("Kick 808.wav", 0.6, &|t, _| (tau * (45.0 * t + 12.0 * (1.0 - (-t * 30.0).exp()))).sin() * (-t * 6.0).exp()),
        ("Tone 440.wav", 1.5, &|t, _| (tau * 440.0 * t).sin() * 0.5),
        ("Sweep Up.wav", 2.0, &|t, _| (tau * (200.0 * t + 400.0 * t * t)).sin() * 0.5),
        ("Snare Noise.wav", 0.4, &|t, n| (n * 0.7 + (tau * 190.0 * t).sin() * 0.3) * (-t * 14.0).exp()),
    ];
    let mut written = 0;
    for (name, secs, f) in sounds {
        let frames = (secs * RATE) as u32;
        let mut seed = 0x2545_F491u32;
        let mut wav = Vec::with_capacity(44 + frames as usize * 2);
        wav.extend(b"RIFF");
        wav.extend((36 + frames * 2).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes()); // PCM
        wav.extend(1u16.to_le_bytes()); // mono
        wav.extend((RATE as u32).to_le_bytes());
        wav.extend((RATE as u32 * 2).to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend((frames * 2).to_le_bytes());
        for i in 0..frames {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let noise = seed as f64 / u32::MAX as f64 * 2.0 - 1.0;
            let t = i as f64 / RATE;
            // 5 ms off the end, so no sound stops on a step.
            let tail = ((secs - t) / 0.005).min(1.0);
            wav.extend((((f(t, noise) * tail).clamp(-1.0, 1.0) * 32767.0 * 0.8) as i16).to_le_bytes());
        }
        if std::fs::create_dir_all(dir).and_then(|_| std::fs::write(dir.join(name), wav)).is_ok() {
            written += 1;
        }
    }
    written
}

// --------------------------------------------------------------- Phone Sync

/// One sync with the PC (the core's `sync::phone`): the app only moves the
/// bytes. Its own lock, so that files can be handed over from any thread.
pub struct TotemsSync {
    sync: Mutex<totems_core::sync::phone::Sync>,
    /// The playlists the PC offers: name, lines.
    lists: Vec<(String, usize)>,
}

impl TotemsSync {
    fn lock(&self) -> MutexGuard<'_, totems_core::sync::phone::Sync> {
        self.sync.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// What a sync would do; nothing has been done.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TotemsSyncTodo {
    pub fetch_bytes: u64,
    pub remove_bytes: u64,
    pub fetch: u32,
    pub remove: u32,
    pub remove_named: u32,
    pub replaced: u32,
    pub dropped: u32,
    pub dropped_changed: u32,
    pub missing: u32,
    pub there: u32,
    pub unplaceable: u32,
}

/// What a sync did.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TotemsSyncDone {
    pub placed: u32,
    pub removed: u32,
    pub left: u32,
    pub playlists: u32,
}

/// # Safety
/// `manifest` is `len` bytes; `root` and `kept` are NUL-terminated strings;
/// `error` is NULL or takes a string to free with `totems_string_free`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_sync_plan(manifest: *const u8, len: usize, root: *const c_char, kept: *const c_char, error: *mut *mut c_char) -> *mut TotemsSync {
    use totems_core::sync::{manifest::Manifest, phone::Sync};
    let planned = (|| {
        let (Some(root), Some(kept)) = (text(root), text(kept)) else { return Err("no folder".to_string()) };
        if manifest.is_null() {
            return Err("no list".into());
        }
        // SAFETY: see above.
        let json = unsafe { std::slice::from_raw_parts(manifest, len) };
        let lists = Manifest::parse(json)?.playlists.into_iter().map(|l| (l.name, l.files.len())).collect();
        Ok(TotemsSync { sync: Mutex::new(Sync::plan(json, Path::new(&root), Path::new(&kept))?), lists })
    })();
    match planned {
        Ok(sync) => Box::into_raw(Box::new(sync)),
        Err(why) => {
            if !error.is_null() {
                // SAFETY: see above.
                unsafe { *error = give(clean(&why)) };
            }
            std::ptr::null_mut()
        }
    }
}

/// # Safety
/// `s` came from `totems_sync_plan`; `out` points to a `TotemsSyncTodo`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_sync_todo(s: *const TotemsSync, out: *mut TotemsSyncTodo) {
    // SAFETY: see above.
    let (Some(s), Some(out)) = (unsafe { s.as_ref() }, unsafe { out.as_mut() }) else { return };
    let g = s.lock();
    let t = &g.todo;
    *out = TotemsSyncTodo {
        fetch_bytes: t.fetch_bytes,
        remove_bytes: t.remove_bytes,
        fetch: t.fetch.len() as u32,
        remove: t.remove.len() as u32,
        remove_named: t.remove_named as u32,
        replaced: t.replaced.len() as u32,
        dropped: t.dropped.len() as u32,
        dropped_changed: t.dropped_changed.len() as u32,
        missing: t.missing as u32,
        there: t.there as u32,
        unplaceable: t.unplaceable.len() as u32,
    };
}

/// # Safety
/// `s` came from `totems_sync_plan`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_sync_names(s: *const TotemsSync, which: u32) -> *mut c_char {
    // SAFETY: see above.
    let Some(s) = (unsafe { s.as_ref() }) else { return std::ptr::null_mut() };
    let g = s.lock();
    let lines: Vec<String> = match which {
        0 => s.lists.iter().map(|(name, files)| format!("{}\t{files}", clean(name))).collect(),
        1 => g.todo.replaced.iter().map(|n| clean(n)).collect(),
        2 => g.todo.dropped_changed.iter().map(|n| clean(n)).collect(),
        3 => g.todo.unplaceable.iter().map(|n| clean(n)).collect(),
        4 => vec![clean(g.pc())],
        _ => Vec::new(),
    };
    give(lines.join("\n"))
}

/// # Safety
/// `s` came from `totems_sync_plan`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_sync_fetch(s: *const TotemsSync, from: u32, max: u32) -> *mut c_char {
    // SAFETY: see above.
    let Some(s) = (unsafe { s.as_ref() }) else { return std::ptr::null_mut() };
    let g = s.lock();
    let lines: Vec<String> = g.todo.fetch.iter().skip(from as usize).take(max as usize).map(|f| format!("{}\t{}", clean(&f.id), f.size)).collect();
    give(lines.join("\n"))
}

/// # Safety
/// `s` came from `totems_sync_plan`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_sync_clear(s: *mut TotemsSync) -> u32 {
    // SAFETY: see above.
    unsafe { s.as_ref() }.map_or(0, |s| s.lock().clear() as u32)
}

/// # Safety
/// `s` came from `totems_sync_plan`; `id` and `tmp` are NUL-terminated strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_sync_place(s: *mut TotemsSync, id: *const c_char, tmp: *const c_char) -> *mut c_char {
    // SAFETY: see above.
    let (Some(s), Some(id), Some(tmp)) = (unsafe { s.as_ref() }, text(id), text(tmp)) else { return give("no file".into()) };
    match s.lock().place(&id, Path::new(&tmp)) {
        Ok(()) => std::ptr::null_mut(),
        Err(e) => give(clean(&e.to_string())),
    }
}

/// # Safety
/// `s` came from `totems_sync_plan`; `out` points to a `TotemsSyncDone`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_sync_finish(s: *mut TotemsSync, out: *mut TotemsSyncDone) -> *mut c_char {
    // SAFETY: see above.
    let Some(s) = (unsafe { s.as_ref() }) else { return std::ptr::null_mut() };
    let done = s.lock().finish();
    // SAFETY: see above.
    if let Some(out) = unsafe { out.as_mut() } {
        *out = TotemsSyncDone { placed: done.new as u32, removed: done.removed as u32, left: done.left as u32, playlists: done.playlists as u32 };
    }
    done.error.map_or(std::ptr::null_mut(), |e| give(clean(&e)))
}

/// # Safety
/// `s` came from `totems_sync_plan` and isn't used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_sync_free(s: *mut TotemsSync) {
    if !s.is_null() {
        // SAFETY: see above.
        drop(unsafe { Box::from_raw(s) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    fn wait(what: &str, most: Duration, mut done: impl FnMut() -> bool) {
        let t = Instant::now();
        while !done() {
            assert!(t.elapsed() < most, "timed out: {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn c(s: &str) -> CString {
        CString::new(s).unwrap()
    }

    fn lines(p: *mut c_char) -> Vec<String> {
        assert!(!p.is_null());
        // SAFETY: `p` is a string this library just gave.
        let s = unsafe { CStr::from_ptr(p) }.to_str().unwrap().to_owned();
        unsafe { totems_string_free(p) };
        s.lines().map(str::to_owned).collect()
    }

    fn poll(t: *mut Totems) -> TotemsStatus {
        let mut st = TotemsStatus::default();
        unsafe { totems_poll(t, &mut st) };
        st
    }

    /// A search: its number, the playlists of its header, and the names found.
    fn search(t: *mut Totems, q: &str) -> (u32, Vec<String>, Vec<String>) {
        let all = lines(unsafe { totems_search(t, c(q).as_ptr(), 100) });
        let head: Vec<&str> = all[0].split('\t').collect();
        assert_eq!(head[0], "ok", "{q}: {all:?}");
        assert_eq!(head[1].parse::<usize>().unwrap(), all.len() - 1, "{q}: {all:?}");
        let names = all[1..].iter().map(|l| l.split('\t').next().unwrap().to_owned()).collect();
        (head[3].parse().unwrap(), head[5..].iter().map(|s| s.to_string()).collect(), names)
    }

    fn notice(t: *mut Totems) -> String {
        let p = unsafe { totems_notice(t) };
        if p.is_null() { String::new() } else { lines(p).remove(0) }
    }

    fn shown(t: *mut Totems) -> String {
        let p = unsafe { totems_shown(t) };
        if p.is_null() { String::new() } else { lines(p)[0].split('\t').next().unwrap().to_owned() }
    }

    /// A folder of the four demo sounds, indexed. Quiet (-40 dB). The bool:
    /// there is a sound card to play through.
    fn rig(tag: &str) -> (PathBuf, *mut Totems, bool) {
        let dir: PathBuf = std::env::temp_dir().join(format!("totems-ffi-{tag}-{}", std::process::id())).join("Documents");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
        assert_eq!(unsafe { totems_seed_demo(c(dir.to_str().unwrap()).as_ptr()) }, 4);
        let mut files = 4;
        if tag == "play" {
            std::fs::create_dir_all(dir.join("Drums")).unwrap();
            std::fs::copy(dir.join("Snare Noise.wav"), dir.join("Drums").join("Hat.wav")).unwrap();
            files = 5;
        }
        let t = unsafe { totems_start(c(dir.to_str().unwrap()).as_ptr()) };
        wait("the index", Duration::from_secs(10), || {
            let st = poll(t);
            st.scanning == 0 && st.files == files && st.playlists_ready == 1
        });
        let me = unsafe { &*t };
        let mut g = me.lock();
        g.player.finish_opening();
        g.player.set_volume_db(-40.0);
        let sound = g.player.device_error.is_none();
        if !sound {
            eprintln!("no audio output: playing not checked ({:?})", g.player.device_error);
        }
        drop(g);
        (dir, t, sound)
    }

    fn done(dir: &Path, t: *mut Totems) {
        unsafe { totems_stop(t) };
        unsafe { totems_free(t) };
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    /// Files and playlists copied in while the app runs (a cable, the Files
    /// app) are found without a watcher, a burst of them too, and a tree
    /// exported by the PC (docs: Export for Phone) reads as it was written.
    #[test]
    fn what_is_copied_in_is_found() {
        let (dir, t, _) = rig("copy");
        let files = |n: u32, what: &str| wait(what, Duration::from_secs(30), || poll(t).files == n && poll(t).scanning == 0);
        let put = |rel: &str| {
            let p = dir.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, [0u8; 64]).unwrap();
        };
        // The PC's export: files where they were on the PC, drive letter
        // first, and a playlist that names them from its own folder.
        put("F/Samples/Kicks/a.wav");
        put("F/Samples/100% #1 Ünï kick.wav");
        put("UNC/server/share/b.flac");
        // A file the export is still copying has this name: not a sound yet.
        put("F/Samples/Kicks/c.wav.totems-part");
        files(7, "three files in new folders");
        // One file named twice has two lines; here a third names a file
        // that isn't there (the export leaves such a line out).
        let list = "#EXTM3U\r\n../F/Samples/Kicks/a.wav\r\n../F/Samples/100% #1 Ünï kick.wav\r\n../UNC/server/share/b.flac\r\n../F/Samples/Kicks/a.wav\r\n../F/Gone/x.wav\r\n";
        std::fs::create_dir_all(dir.join("Playlists")).unwrap();
        std::fs::write(dir.join("Playlists/Mix.m3u8"), list).unwrap();
        wait("the playlist, not asked for", Duration::from_secs(10), || {
            poll(t);
            // Five lines; the search below lists each file once.
            lines(unsafe { totems_playlists(t) }).get(1).is_some_and(|l| l == "Mix\t5\tpl:Mix ")
        });
        assert_eq!(search(t, "pl:Mix").2, ["a.wav", "100% #1 Ünï kick.wav", "b.flac"]);
        let head = lines(unsafe { totems_search(t, c("pl:Mix").as_ptr(), 100) }).remove(0);
        assert!(head.starts_with("ok\t3\t") && head.ends_with("\t1\tMix"), "three found, the one left out missing: {head}");
        // The same playlist changed where it is: one line fewer.
        std::fs::write(dir.join("Playlists/Mix.m3u8"), "#EXTM3U\r\n../UNC/server/share/b.flac\r\n").unwrap();
        wait("the playlist written over", Duration::from_secs(10), || {
            poll(t);
            lines(unsafe { totems_playlists(t) }).get(1).is_some_and(|l| l == "Mix\t1\tpl:Mix ")
        });

        // A burst: 2,000 files by 8 writers into 40 new folders.
        let began = Instant::now();
        std::thread::scope(|s| {
            for w in 0..8 {
                let dir = &dir;
                s.spawn(move || {
                    for i in 0..250 {
                        let p = dir.join(format!("Burst/{:02}/w{w} {i}.wav", (w * 250 + i) % 40));
                        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                        std::fs::write(p, [0u8; 64]).unwrap();
                    }
                });
            }
        });
        files(2007, "every file of the burst");
        eprintln!("2,000 files in 40 folders: all indexed {:.2} s after the first was written", began.elapsed().as_secs_f64());
        // Renamed, and a folder gone.
        std::fs::rename(dir.join("F/Samples/Kicks/a.wav"), dir.join("F/Samples/Kicks/z.wav")).unwrap();
        std::fs::remove_dir_all(dir.join("Burst/07")).unwrap();
        files(1957, "a folder of 50 gone");
        assert_eq!(search(t, "z.wav").2, ["z.wav"]);
        assert_eq!(search(t, "a.wav").2, [""; 0]);

        // Not in front: nothing is looked at. In front again: at once.
        unsafe { totems_front(t, 0) };
        std::thread::sleep(Duration::from_millis(700));
        put("Later/c.wav");
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(poll(t).files, 1957);
        unsafe { totems_front(t, 1) };
        files(1958, "the file that came meanwhile");
        done(&dir, t);
    }

    /// What the PC's exporter itself writes (core's export::run, the code
    /// behind File › Export for Phone) into Documents while the app runs:
    /// found, listed, searched and played with nothing asked of the app.
    /// Only the PC's own look at its drives (export::plan) isn't run here.
    #[test]
    fn the_pcs_export_is_read_as_it_is_written() {
        use totems_core::export::{Item, Outcome, Plan, Progress, mirror, run};
        let (dir, t, sound) = rig("export");
        // The PC's files: real sounds, outside what the phone indexes.
        let pc = dir.parent().unwrap().join("pc");
        assert_eq!(unsafe { totems_seed_demo(c(pc.to_str().unwrap()).as_ptr()) }, 4);
        let item = |name: &str, on_pc: &str| {
            let src = pc.join(name);
            let meta = std::fs::metadata(&src).unwrap();
            let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_500_000_000);
            std::fs::File::options().write(true).open(&src).unwrap().set_modified(old).unwrap();
            Item { src, rel: mirror(on_pc).unwrap().iter().collect(), size: meta.len(), modified: Some(old) }
        };
        let items = vec![
            item("Tone 440.wav", r"F:\Samples\Tones\Tone 440.wav"),
            item("Kick 808.wav", r"f:\Samples\100% #1 Ünï kick.wav"),
            item("Sweep Up.wav", r"\\nas\sfx\Sweep Up.wav"),
        ];
        let bytes = items.iter().map(|i| i.size).sum();
        // Mix names one file twice; Sweeps shares a file with it.
        let plan = Plan { items, lists: vec![("Mix".into(), vec![0, 1, 2, 0]), ("Sweeps".into(), vec![2])], bytes, missing: 1 };
        let out = run(&plan, &dir, &Progress::default());
        assert_eq!(out, Outcome { files: 3, bytes, missing: 1, ..Default::default() });

        wait("the export's files and playlists", Duration::from_secs(30), || {
            let st = poll(t);
            st.files == 7 && st.scanning == 0 && lines(unsafe { totems_playlists(t) })[1..] == ["Mix\t4\tpl:Mix ", "Sweeps\t1\tpl:Sweeps "]
        });
        assert_eq!(search(t, "pl:Mix").2, ["Tone 440.wav", "100% #1 Ünï kick.wav", "Sweep Up.wav"]);
        let head = lines(unsafe { totems_search(t, c("pl:Mix").as_ptr(), 100) }).remove(0);
        assert!(head.ends_with("\t0\tMix"), "every line names a file that is there: {head}");
        assert_eq!(search(t, "pl:Sweeps").2, ["Sweep Up.wav"]);
        assert_eq!(search(t, r"\unc\nas\sfx\").2, ["Sweep Up.wav"], "where it was on the PC");
        // The tree: the drive in capitals, the playlist as the PC writes it.
        assert!(dir.join("F/Samples/100% #1 Ünï kick.wav").is_file() && dir.join("UNC/nas/sfx/Sweep Up.wav").is_file());
        let text = std::fs::read_to_string(dir.join("Playlists/Mix.m3u8")).unwrap();
        assert_eq!(text, "#EXTM3U\r\n../F/Samples/Tones/Tone 440.wav\r\n../F/Samples/100% #1 Ünï kick.wav\r\n../UNC/nas/sfx/Sweep Up.wav\r\n../F/Samples/Tones/Tone 440.wav\r\n");
        // An export again copies nothing: the dates came across.
        assert_eq!(run(&plan, &dir, &Progress::default()).kept, 3);
        if sound {
            let (seq, _, _) = search(t, "pl:Mix");
            assert_eq!(unsafe { totems_play(t, seq, 0) }, 1);
            let mut st = poll(t);
            wait("the exported sound to start", Duration::from_secs(5), || {
                st = poll(t);
                st.state == 1 && st.loading == 0 && st.position > 0.2
            });
            assert!((st.duration - 1.5).abs() < 0.01, "{st:?}");
            assert_eq!(shown(t), "Tone 440.wav");
        }
        done(&dir, t);
    }

    /// A sync through the C interface, as the app does one: the PC's list
    /// (the core's own `manifest::build`), the plan, the files handed over
    /// one by one, the playlists. The running phone finds it all without
    /// being asked; what sync didn't write is never removed.
    #[test]
    fn a_sync_through_the_c_interface() {
        use totems_core::sync::manifest::{Built, Served, build};
        let (dir, t, _) = rig("sync");
        let top = dir.parent().unwrap().to_path_buf();
        let pc = top.join("pc");
        assert_eq!(unsafe { totems_seed_demo(c(pc.to_str().unwrap()).as_ptr()) }, 4);
        let kept = top.join("sync-kept.txt");
        let (tone, kick, sweep) = (("F/Samples/Tone 440.wav", "Tone 440.wav"), ("F/Samples/100% #1 Ünï kick.wav", "Kick 808.wav"), ("UNC/nas/sfx/Sweep Up.wav", "Sweep Up.wav"));
        let offer = |lists: &[(&str, &[(&str, &str)])]| {
            let served: Vec<Served> = lists.iter().map(|(name, files)| Served { name: name.to_string(), files: files.iter().map(|(rel, src)| (rel.to_string(), pc.join(src))).collect() }).collect();
            build(&served, "STUDIO-PC", "0123")
        };
        let plan = |built: &Built| {
            let mut why = std::ptr::null_mut();
            let s = unsafe { totems_sync_plan(built.json.as_ptr(), built.json.len(), c(dir.to_str().unwrap()).as_ptr(), c(kept.to_str().unwrap()).as_ptr(), &mut why) };
            assert!(!s.is_null(), "{:?}", (!why.is_null()).then(|| lines(why)));
            s
        };
        let todo = |s: *mut TotemsSync| {
            let mut t = TotemsSyncTodo::default();
            unsafe { totems_sync_todo(s, &mut t) };
            t
        };
        let names = |s: *mut TotemsSync, which: u32| lines(unsafe { totems_sync_names(s, which) });
        // What the app's downloads do: a file in a temp place, handed over.
        let place = |s: *mut TotemsSync, built: &Built, id: &str| {
            let tmp = top.join(format!("tmp-{id}"));
            std::fs::copy(built.src.get(id).unwrap_or(&pc.join("Tone 440.wav")), &tmp).unwrap();
            let said = unsafe { totems_sync_place(s, c(id).as_ptr(), c(tmp.to_str().unwrap()).as_ptr()) };
            if said.is_null() { String::new() } else { lines(said).remove(0) }
        };
        let fetch = |s: *mut TotemsSync| -> Vec<String> { lines(unsafe { totems_sync_fetch(s, 0, 100) }).iter().map(|l| l.split('\t').next().unwrap().to_owned()).collect() };
        let finish = |s: *mut TotemsSync| {
            let mut done = TotemsSyncDone::default();
            let said = unsafe { totems_sync_finish(s, &mut done) };
            assert!(said.is_null(), "{:?}", lines(said));
            unsafe { totems_sync_free(s) };
            done
        };
        let phone = |files: u32, lists: &[&str], what: &str| {
            wait(what, Duration::from_secs(30), || {
                let st = poll(t);
                st.files == files && st.scanning == 0 && lines(unsafe { totems_playlists(t) })[1..].iter().map(|l| l.rsplit_once('\t').unwrap().0).eq(lists.iter().copied())
            })
        };

        // The first sync: three files, one of them named twice, and one the
        // PC can't read now.
        let built = offer(&[("Mix", &[tone, kick, sweep, tone, ("I/x/gone.wav", "gone.wav")]), ("Kicks", &[kick])]);
        let s = plan(&built);
        let size = |name: &str| std::fs::metadata(pc.join(name)).unwrap().len();
        let all = size("Tone 440.wav") + size("Kick 808.wav") + size("Sweep Up.wav");
        assert_eq!(todo(s), TotemsSyncTodo { fetch: 3, fetch_bytes: all, missing: 1, ..Default::default() });
        assert_eq!(names(s, 0), ["Mix\t5", "Kicks\t1"]);
        assert_eq!(names(s, 4), ["STUDIO-PC"]);
        let ids = fetch(s);
        assert_eq!(ids.len(), 3);
        assert_eq!(place(s, &built, &ids[0]), "clear comes first");
        assert_eq!(unsafe { totems_sync_clear(s) }, 0);
        // Cut short on the way, and a file that is none of this sync's.
        let short = top.join("short");
        std::fs::write(&short, [0u8; 9]).unwrap();
        let said = unsafe { totems_sync_place(s, c(&ids[0]).as_ptr(), c(short.to_str().unwrap()).as_ptr()) };
        assert_eq!(lines(said), ["not the size the PC said"]);
        assert_eq!(place(s, &built, "0000000000000000"), "not a file of this sync");
        for id in &ids {
            assert_eq!(place(s, &built, id), "");
        }
        assert_eq!(finish(s), TotemsSyncDone { placed: 3, removed: 0, left: 0, playlists: 2 });
        phone(7, &["Kicks\t1", "Mix\t4"], "the first sync, not asked for");
        assert_eq!(search(t, "pl:Mix").2, ["Tone 440.wav", "100% #1 Ünï kick.wav", "Sweep Up.wav"]);
        // The same again: nothing to do.
        let s = plan(&built);
        assert_eq!(todo(s), TotemsSyncTodo { there: 3, missing: 1, ..Default::default() });
        unsafe { totems_sync_free(s) };

        // On the phone meanwhile: a file copied in by cable, and Mix changed.
        std::fs::write(dir.join("F/Samples/mine.wav"), [0u8; 64]).unwrap();
        std::fs::write(dir.join("Playlists/Mix.m3u8"), "#EXTM3U\r\n../F/Samples/mine.wav\r\n").unwrap();
        // On the PC: Kicks is unticked, Mix is the tone alone.
        let built = offer(&[("Mix", &[tone])]);
        let s = plan(&built);
        let gone = size("Kick 808.wav") + size("Sweep Up.wav");
        assert_eq!(todo(s), TotemsSyncTodo { remove: 2, remove_bytes: gone, replaced: 1, dropped: 1, there: 1, ..Default::default() });
        assert_eq!(names(s, 1), ["Mix"]);
        assert_eq!(unsafe { totems_sync_clear(s) }, 2);
        assert_eq!(finish(s), TotemsSyncDone { placed: 0, removed: 2, left: 0, playlists: 1 });
        phone(6, &["Mix\t1"], "what the PC no longer lists is gone");
        assert!(dir.join("F/Samples/mine.wav").is_file(), "a file sync never wrote");
        assert!(!dir.join("UNC").exists(), "the folders it leaves empty go too");
        assert_eq!(search(t, "pl:Mix").2, ["Tone 440.wav"]);

        // A sync stopped after one file of two: the playlist names what is there.
        let built = offer(&[("Mix", &[tone, kick, sweep])]);
        let s = plan(&built);
        let ids = fetch(s);
        assert_eq!((todo(s).fetch, ids.len()), (2, 2));
        unsafe { totems_sync_clear(s) };
        assert_eq!(place(s, &built, &ids[0]), "");
        assert_eq!(finish(s), TotemsSyncDone { placed: 1, removed: 0, left: 1, playlists: 1 });
        phone(7, &["Mix\t2"], "a stopped sync fits together");
        // The next one fetches the rest.
        let s = plan(&built);
        assert_eq!((todo(s).fetch, todo(s).there, fetch(s)), (1, 2, vec![ids[1].clone()]));
        unsafe { totems_sync_free(s) };

        // No list at all: said, not crashed.
        let mut why = std::ptr::null_mut();
        let none = unsafe { totems_sync_plan(b"{}".as_ptr(), 2, c(dir.to_str().unwrap()).as_ptr(), c(kept.to_str().unwrap()).as_ptr(), &mut why) };
        assert!(none.is_null() && lines(why)[0].starts_with("The PC's list can't be read"));
        done(&dir, t);
    }

    /// The whole of the proof app, through the C interface: index a folder,
    /// search it, play a result. With no sound card the playing part is skipped.
    #[test]
    fn search_then_play_through_the_c_interface() {
        let (dir, t, sound) = rig("play");

        assert_eq!(search(t, "").2.len(), 5);
        assert_eq!(search(t, "kick").2, ["Kick 808.wav"]);
        // Folders are searched with either slash, as on Windows.
        for q in ["drums/", r"\drums\", r"drums\hat"] {
            assert_eq!(search(t, q).2, ["Hat.wav"], "{q}");
        }
        assert!(lines(unsafe { totems_search(t, c("regex:(").as_ptr(), 100) })[0].starts_with("error\t"));
        // Rows are asked for a few at a time.
        let (seq, _, names) = search(t, "");
        assert_eq!(lines(unsafe { totems_rows(t, seq, 3, 100) }).iter().map(|l| l.split('\t').next().unwrap()).collect::<Vec<_>>(), names[3..]);
        assert!(unsafe { totems_rows(t, seq + 1, 0, 100) }.is_null(), "another search's rows");
        assert_eq!(unsafe { totems_play(t, seq, 99) }, 0, "a row the search never gave");
        assert_eq!(unsafe { totems_play(t, seq + 1, 0) }, 0, "a row of another search");

        let (seq, _, _) = search(t, "tone");
        if !sound {
            return done(&dir, t);
        }
        assert_eq!(unsafe { totems_play(t, seq, 0) }, 1);
        let mut st = poll(t);
        wait("the sound to start", Duration::from_secs(5), || {
            st = poll(t);
            st.state == 1 && st.loading == 0 && st.position > 0.2
        });
        assert!((st.duration - 1.5).abs() < 0.01, "{st:?}");
        assert_eq!((st.row, st.seq, shown(t).as_str()), (0, seq, "Tone 440.wav"));
        assert!(unsafe { totems_error(t) }.is_null());
        // The waveform: 100 columns of a 0.4 tone (0.5, times the 0.8 of the demo files).
        let mut cols = [0f32; 200];
        let mut w = TotemsWave::default();
        wait("the waveform", Duration::from_secs(5), || {
            unsafe { totems_wave(t, cols.as_mut_ptr(), 100, &mut w) };
            w.done == 1
        });
        assert_eq!((w.filled, w.failed), (100, 0), "{w:?}");
        assert!((w.duration - 1.5).abs() < 0.01, "{w:?}");
        assert!(cols[..196].chunks(2).all(|c| (c[0] + 0.4).abs() < 0.01 && (c[1] - 0.4).abs() < 0.01), "{cols:?}");
        // Pause holds the position; going on moves it again.
        unsafe { totems_toggle_pause(t) };
        let held = poll(t).position;
        std::thread::sleep(Duration::from_millis(150));
        st = poll(t);
        assert_eq!(st.state, 2);
        assert!((st.position - held).abs() < 0.03, "moved while paused: {held} -> {}", st.position);
        unsafe { totems_seek(t, 1.2) };
        unsafe { totems_toggle_pause(t) };
        wait("the seek", Duration::from_secs(5), || {
            st = poll(t);
            st.state == 1 && st.position > 1.25
        });
        wait("the sound to end", Duration::from_secs(5), || poll(t).state == 3);
        // Stopped, the file is still the one shown: play starts it again, a seek plays from there.
        unsafe { totems_stop(t) };
        assert_eq!(poll(t).state, 0);
        unsafe { totems_toggle_pause(t) };
        wait("play after stop", Duration::from_secs(5), || {
            st = poll(t);
            st.state == 1 && st.loading == 0
        });
        unsafe { totems_stop(t) };
        unsafe { totems_seek(t, 1.0) };
        wait("a seek after stop", Duration::from_secs(5), || {
            st = poll(t);
            st.state == 1 && st.position > 1.05
        });
        done(&dir, t);
    }

    /// Playlists as the desktop keeps them: add, a `pl:` search in the
    /// playlist's order, move, remove and put back; one made elsewhere is
    /// read; and all of them still find their files after the folder has
    /// moved, as an iPhone app's does.
    #[test]
    fn playlists_through_the_c_interface() {
        let (dir, t, _) = rig("lists");
        let file = |name: &str| std::fs::read_to_string(dir.join("Playlists").join(name)).unwrap_or_default();
        let saved = |name: &str, text: &str| wait(&format!("{name} saved as {text:?}, was {:?}", file(name)), Duration::from_secs(5), || file(name) == text);
        let add = |name: &str, all: bool| unsafe { totems_playlist_add(t, c(name).as_ptr(), all as i32) };

        // The names, in name order: Kick 808, Snare Noise, Sweep Up, Tone 440.
        let (seq, lists, names) = search(t, "");
        assert_eq!((names.len(), lists.len()), (4, 0));
        assert_eq!(add("Mix", false), 0, "no file selected yet");
        assert_eq!(notice(t), "info\tPlay a file first");
        assert_eq!(unsafe { totems_play(t, seq, 3) }, 1);
        assert_eq!((add(" Mix? ", false), notice(t).as_str()), (1, "info\tAdded to Mix"));
        assert_eq!(unsafe { totems_play(t, seq, 0) }, 1);
        assert_eq!((add("mix", false), notice(t).as_str()), (1, "info\tAdded to Mix"));
        assert_eq!((add("MIX", false), notice(t).as_str()), (1, "info\tAlready in Mix"));
        assert_eq!(add(" ? ", false), 0, "no name");
        unsafe { totems_stop(t) };
        // Written from the playlists' folder.
        saved("Mix.m3u8", "#EXTM3U\r\n../Tone 440.wav\r\n../Kick 808.wav\r\n");
        assert_eq!(lines(unsafe { totems_playlists(t) })[1..], ["Mix\t2\tpl:Mix "]);

        // Its own order; the selected file (the kick) is its second row.
        let (seq, lists, names) = search(t, "pl:mix");
        assert_eq!((lists, names), (vec!["Mix".to_string()], vec!["Tone 440.wav".to_string(), "Kick 808.wav".to_string()]));
        let st = poll(t);
        assert_eq!((st.seq, st.row, st.undo), (seq, 1, 0));
        // Move it up: the rows are the new ones at once.
        unsafe { totems_playlist_move(t, 1) };
        let st = poll(t);
        assert_eq!((st.seq, st.row), (seq + 1, 0));
        assert_eq!(search(t, "pl:mix").2, ["Kick 808.wav", "Tone 440.wav"]);
        unsafe { totems_playlist_move(t, 1) }; // the first row stays
        unsafe { totems_playlist_move(t, 0) };
        unsafe { totems_playlist_move(t, 0) }; // the last row stays
        assert_eq!(search(t, "pl:mix").2, ["Tone 440.wav", "Kick 808.wav"]);
        unsafe { totems_playlist_move(t, 1) };
        saved("Mix.m3u8", "#EXTM3U\r\n../Kick 808.wav\r\n../Tone 440.wav\r\n");

        // Take it out, and put it back where it was.
        unsafe { totems_playlist_remove(t) };
        assert_eq!(notice(t), "info\tRemoved from Mix");
        let st = poll(t);
        assert_eq!((st.row, st.undo), (-1, 1));
        assert_eq!(search(t, "pl:mix").2, ["Tone 440.wav"]);
        unsafe { totems_playlist_remove(t) }; // not in the list: nothing to take out
        assert_eq!(search(t, "pl:mix").2, ["Tone 440.wav"]);
        unsafe { totems_playlist_undo(t) };
        assert_eq!(notice(t), "info\tPut back");
        assert_eq!(search(t, "pl:mix").2, ["Kick 808.wav", "Tone 440.wav"]);
        let st = poll(t);
        assert_eq!((st.row, st.undo), (0, 0));

        // Several at once: ticked in two searches, added in the order ticked.
        let tick = |seq: u32, row: u32| unsafe { totems_select(t, seq, row) };
        let ticked = |seq: u32| lines(unsafe { totems_selected(t, seq) }).join(",");
        let (seq, _, _) = search(t, "");
        assert_eq!((tick(seq, 3), shown(t).as_str()), (1, "Tone 440.wav"), "a tick plays the file");
        assert_eq!((tick(seq, 1), tick(seq, 2), tick(seq, 2)), (1, 1, 0), "and a second touch takes it off");
        assert_eq!((tick(seq, 99), tick(seq + 1, 0)), (-1, -1));
        assert_eq!((poll(t).selected, ticked(seq).as_str()), (2, "1,3"));
        let (seq, _, _) = search(t, "kick");
        assert_eq!(ticked(seq), "", "none of the ticked files is in this search");
        assert_eq!(tick(seq, 0), 1);
        assert_eq!(poll(t).selected, 3);
        assert_eq!((add("Three", false), notice(t).as_str()), (1, "info\tAdded 3 to Three"));
        assert_eq!(poll(t).selected, 0, "the ticks are cleared");
        assert_eq!(search(t, "pl:three").2, ["Tone 440.wav", "Snare Noise.wav", "Kick 808.wav"]);
        // Two of them out in one go, and back with one undo.
        let (seq, _, _) = search(t, "pl:three");
        assert_eq!((tick(seq, 0), tick(seq, 2)), (1, 1));
        unsafe { totems_playlist_remove(t) };
        assert_eq!(notice(t), "info\tRemoved 2 from Three");
        assert_eq!((poll(t).selected, search(t, "pl:three").2), (0, vec!["Snare Noise.wav".to_string()]));
        unsafe { totems_playlist_undo(t) };
        assert_eq!(search(t, "pl:three").2, ["Tone 440.wav", "Snare Noise.wav", "Kick 808.wav"]);
        assert_eq!(poll(t).undo, 0, "one step");
        unsafe { totems_select(t, search(t, "").0, 0) };
        unsafe { totems_select_clear(t) };
        assert_eq!(poll(t).selected, 0);
        unsafe { totems_stop(t) };

        // Every result at once.
        search(t, "sweep | snare");
        assert_eq!((add("Two", true), notice(t).as_str()), (1, "info\tAdded 2 to Two"));
        assert_eq!(search(t, "pl:two").2, ["Snare Noise.wav", "Sweep Up.wav"]);
        assert_eq!(search(t, "pl:").2.len(), 4, "every playlist, each file once");
        saved("Two.m3u8", "#EXTM3U\r\n../Snare Noise.wav\r\n../Sweep Up.wav\r\n");

        // One made elsewhere (copied in with the Files app), a file of it gone.
        std::fs::write(dir.join("Playlists").join("Other.m3u8"), "../Sweep Up.wav\n../Gone.wav\n").unwrap();
        let before = poll(t).playlists;
        unsafe { totems_playlists_reload(t) };
        wait("the new playlist", Duration::from_secs(5), || poll(t).playlists != before);
        assert_eq!(lines(unsafe { totems_playlists(t) })[1..], ["Mix\t2\tpl:Mix ", "Other\t2\tpl:Other ", "Three\t3\tpl:Three ", "Two\t2\tpl:Two "]);
        let other = lines(unsafe { totems_search(t, c("pl:other").as_ptr(), 100) });
        assert!(other[0].starts_with("ok\t1\t") && other[0].ends_with("\t1\tOther"), "one found, one missing: {other:?}");

        // The folder moves (another install): the playlists still find their files.
        unsafe { totems_free(t) };
        let moved = dir.parent().unwrap().join("Moved");
        std::fs::rename(&dir, &moved).unwrap();
        let t = unsafe { totems_start(c(moved.to_str().unwrap()).as_ptr()) };
        wait("the index there", Duration::from_secs(10), || {
            let st = poll(t);
            st.scanning == 0 && st.files == 4 && st.playlists_ready == 1
        });
        assert_eq!(search(t, "pl:mix").2, ["Kick 808.wav", "Tone 440.wav"]);
        assert_eq!(search(t, "pl:two").2, ["Snare Noise.wav", "Sweep Up.wav"]);
        done(&moved, t);
    }

    /// What plays when a file ends, as on the desktop: nothing; with Autoplay
    /// Next the next row; in a playlist view Loop Playlist goes round and
    /// Shuffle Playlist plays each file once; Loop wins. And the Next and
    /// Previous buttons.
    #[test]
    fn what_plays_next() {
        let (dir, t, sound) = rig("next");
        if !sound {
            return done(&dir, t);
        }
        let option = |which: u32, on: bool| unsafe { totems_set_option(t, which, on as i32) };
        let (autoplay_next, shuffle, loop_playlist, looping) = (0, 1, 2, 3);
        let playing = |what: &str, name: &str| {
            wait(&format!("{what}: {name} playing, was {} {:?}", shown(t), poll(t)), Duration::from_secs(6), || {
                let st = poll(t);
                st.state == 1 && st.loading == 0 && shown(t) == name
            })
        };
        let ended = |what: &str| wait(what, Duration::from_secs(6), || poll(t).state == 3);
        // Nothing follows: not at once, and not a third of a second later.
        let stays = |what: &str, name: &str| {
            ended(what);
            std::thread::sleep(Duration::from_millis(300));
            let st = poll(t);
            assert_eq!((st.state, shown(t).as_str()), (3, name), "{what}");
        };

        // Kick 808 (0.6 s), Snare Noise (0.4 s), Sweep Up (2 s), Tone 440 (1.5 s).
        let (seq, _, _) = search(t, "");
        unsafe { totems_play(t, seq, 1) };
        stays("no Autoplay Next", "Snare Noise.wav");
        // Switched on now, it doesn't go on from a file that has ended.
        option(autoplay_next, true);
        stays("Autoplay Next ticked later", "Snare Noise.wav");

        unsafe { totems_play(t, seq, 0) };
        playing("the first", "Kick 808.wav");
        playing("Autoplay Next", "Snare Noise.wav");
        assert_eq!(poll(t).row, 1);
        playing("Autoplay Next again", "Sweep Up.wav");
        // A finger on the waveform holds it at the end.
        unsafe { totems_hold(t, 1) };
        unsafe { totems_seek(t, 1.9) };
        stays("held", "Sweep Up.wav");
        unsafe { totems_hold(t, 0) };
        playing("let go", "Tone 440.wav");
        // The last row is the end; Loop Playlist is for playlist views.
        option(loop_playlist, true);
        option(shuffle, true);
        unsafe { totems_seek(t, 1.4) };
        stays("the last row", "Tone 440.wav");
        // A file that was stopped doesn't go on.
        unsafe { totems_play(t, seq, 0) };
        playing("the kick", "Kick 808.wav");
        unsafe { totems_stop(t) };
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!((poll(t).state, shown(t).as_str()), (0, "Kick 808.wav"));
        option(shuffle, false);
        option(loop_playlist, false);

        // While files are ticked nothing moves on.
        assert_eq!(unsafe { totems_select(t, seq, 1) }, 1);
        stays("a file ticked", "Snare Noise.wav");
        unsafe { totems_select_clear(t) };

        // Loop wins over Autoplay Next: the snare goes round.
        option(looping, true);
        unsafe { totems_play(t, seq, 1) };
        playing("the snare", "Snare Noise.wav");
        std::thread::sleep(Duration::from_millis(900));
        let st = poll(t);
        assert_eq!((st.state, st.row), (1, 1), "{st:?}");
        option(looping, false);
        unsafe { totems_stop(t) };

        // The buttons go by the list, and stop at its ends.
        option(autoplay_next, false);
        unsafe { totems_play(t, seq, 2) };
        unsafe { totems_step(t, 1) };
        assert_eq!(shown(t), "Tone 440.wav");
        unsafe { totems_step(t, 1) };
        assert_eq!(shown(t), "Tone 440.wav");
        for name in ["Sweep Up.wav", "Snare Noise.wav", "Kick 808.wav", "Kick 808.wav"] {
            unsafe { totems_step(t, 0) };
            assert_eq!(shown(t), name);
        }
        unsafe { totems_stop(t) };

        // A playlist of the two short ones: snare, kick.
        unsafe { totems_play(t, seq, 1) };
        assert_eq!(unsafe { totems_playlist_add(t, c("Short").as_ptr(), 0) }, 1);
        unsafe { totems_play(t, seq, 0) };
        assert_eq!(unsafe { totems_playlist_add(t, c("Short").as_ptr(), 0) }, 1);
        unsafe { totems_stop(t) };
        let (seq, _, names) = search(t, "pl:Short");
        assert_eq!(names, ["Snare Noise.wav", "Kick 808.wav"]);
        // Neither ticked: its last file is the end.
        unsafe { totems_play(t, seq, 1) };
        stays("a playlist, nothing ticked", "Kick 808.wav");
        // Loop Playlist alone: on to the next, and from the last to the first.
        option(loop_playlist, true);
        unsafe { totems_play(t, seq, 0) };
        playing("the snare", "Snare Noise.wav");
        playing("Loop Playlist: the next", "Kick 808.wav");
        playing("Loop Playlist: round to the first", "Snare Noise.wav");
        // The buttons go round too.
        unsafe { totems_step(t, 0) };
        assert_eq!(shown(t), "Kick 808.wav");
        unsafe { totems_step(t, 1) };
        assert_eq!(shown(t), "Snare Noise.wav");
        option(loop_playlist, false);
        unsafe { totems_stop(t) };

        // Shuffle Playlist: each file once, then it stops.
        option(shuffle, true);
        unsafe { totems_play(t, seq, 0) };
        playing("the snare", "Snare Noise.wav");
        playing("Shuffle Playlist: the other one", "Kick 808.wav");
        stays("Shuffle Playlist: every file has played", "Kick 808.wav");
        // Next picks as an ending does; Previous goes back the way it came.
        unsafe { totems_step(t, 1) };
        assert_eq!(shown(t), "Snare Noise.wav");
        unsafe { totems_step(t, 0) };
        assert_eq!(shown(t), "Kick 808.wav");
        unsafe { totems_stop(t) };
        option(shuffle, false);

        // The playing file is taken out of the playlist: when it ends, the
        // file that followed it plays.
        option(autoplay_next, true);
        let (seq, _, _) = search(t, "pl:Short");
        unsafe { totems_play(t, seq, 0) };
        playing("the snare", "Snare Noise.wav");
        unsafe { totems_playlist_remove(t) };
        assert_eq!(poll(t).row, -1);
        playing("after the file taken out", "Kick 808.wav");
        done(&dir, t);
    }
}

//! C interface to totems-core for the iPhone proof app: index one folder,
//! search it, play a result through the core's own engine, go on to the next
//! file as the desktop does, and keep playlists. The header is
//! `include/totems.h`.
//!
//! What plays next, and what the playlist commands do, follows the desktop's
//! `App` (src/app.rs: `autoplay_next`, `add_to_playlist`, `remove_from_playlist`,
//! `move_in_playlist`, `pump_playlists`). One file is selected at a time: the
//! one last played (`shown`), which the playlist commands act on.
//!
//! Where things are: this file has the state (`Totems`, `Inner`), starting
//! and stopping, and what the app asks in Rust's own terms (`impl Totems`);
//! `c.rs` is the C interface to it; `lookout.rs` finds what was copied in;
//! `playback.rs` is the results, the ticks and what plays next;
//! `waves.rs` keeps the waveforms on the disk and reads files ahead;
//! `playlists.rs` the playlist commands; `sync.rs` Phone Sync's C interface;
//! `panel.rs` the analyser's frames and the picture for the section above
//! the waveform; `watch.rs` naming a stall;
//! `demo.rs` the four test sounds.

mod c;
mod demo;
mod lookout;
mod panel;
mod playback;
mod playlists;
mod sync;
mod watch;
mod waves;
#[cfg(test)]
mod tests;

pub use c::*;
pub use demo::seed_demo;
pub use panel::*;
pub use sync::*;
pub use watch::totems_watch;

use lookout::*;
use std::collections::HashSet;
use std::ffi::{CStr, CString, c_char};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};
use totems_core::decode::Info;
use totems_core::index::Index;
use totems_core::indexer::Indexer;
use totems_core::player::{Player, State};
use totems_core::playlist::{self, Done, Io, Loaded, Playlist, Playlists, Seen, next_row, playlist_query, shuffled_row};
use totems_core::query::{self, Options, Query, SortKey};
use totems_core::workers::{Stamp, Want, Waves};
use waves::*;

/// As the desktop's (src/app.rs).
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
    /// Wakes the thread that reads ahead (waves.rs).
    wake_reader: Arc<dyn Fn() + Send + Sync>,
    /// For `totems_watch`: where the engine is, and the thread that reads it.
    watch: Arc<watch::Watch>,
    watching: Mutex<Option<JoinHandle<()>>>,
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
#[derive(Clone)]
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
    /// The selected file taken out of its playlists: its `shown_gen`, and
    /// where it was, to go on from there.
    removed_shown: Option<(u32, Vec<Removed>)>,
    /// The size and date the index last had for the selected file: once it
    /// is no longer in the index its waveform stays, and is not read anew.
    stamp: Option<(PathBuf, Stamp)>,
    /// How many frames the selected file turned out to have, once it has
    /// been read or its waveform was kept.
    length: Option<(PathBuf, u64)>,
    /// The selected file's kept waveform, and the files read ahead (waves.rs).
    fetch: Fetch,
    ahead: Ahead,
    pls: Arc<Playlists>,
    io: Io,
    pl_read: PlRead,
    pl_edits: u64,
    pl_asked: u64,
    pl_gen: u32,
    undo: Vec<Vec<Removed>>,
    /// For the status bar: (an error, the words).
    notice: Option<(bool, String)>,
    /// A playlist view by name instead of in the playlist's own order
    /// (`totems_playlist_order`).
    by_name: bool,
    /// The analyser, while its tick is on (`totems_spectrum_on`).
    spectrum: Option<totems_core::spectrum::Spectrum>,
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
    start_with(root, false)
}

/// `resting`: the output is at rest from the start (`Player::start_resting`),
/// as after `rest_output`: it takes no audio session until it is woken.
pub fn start_with(root: &Path, resting: bool) -> Totems {
    start_in(root, resting, waves::folder(), waves::LAST)
}

/// `waves`: the folder the waveforms are kept in; `class`: the class of
/// threads that files are read ahead in (waves.rs). Both are the tests' to
/// choose: threads of the last class got no turn for minutes on a Mac busy
/// with other things.
fn start_in(root: &Path, resting: bool, waves: PathBuf, class: u32) -> Totems {
    let since = SystemTime::now();
    let quiet: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
    let dir = root.join("Playlists");
    let lookout = Arc::new(Lookout { front: AtomicBool::new(true), stop: AtomicBool::new(false), playlists: AtomicBool::new(false) });
    let (fetch, ahead) = waves::start(root, waves, class, lookout.clone());
    let wake_reader = ahead.waker();
    let mut inner = Inner {
        player: if resting { Player::start_resting(quiet.clone(), None) } else { Player::start(quiet.clone(), None) },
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
        removed_shown: None,
        stamp: None,
        length: None,
        fetch,
        ahead,
        pls: Arc::new(Playlists { dir, lists: Vec::new() }),
        io: Io::start(quiet.clone()),
        pl_read: PlRead::Waiting,
        pl_edits: 0,
        pl_asked: 0,
        pl_gen: 0,
        undo: Vec::new(),
        notice: None,
        by_name: false,
        spectrum: None,
    };
    // [Liam, 2026-12-27] No test is to be heard: they play through the
    // speakers of the machine he works on.
    #[cfg(test)]
    inner.player.set_volume_db(totems_core::player::MIN_DB);
    inner.reload_playlists();
    let lists = inner.pls.dir.clone();
    let indexer = Indexer::start_unwatched(vec![root.to_path_buf()], Vec::new(), quiet);
    let (root, ix, me) = (root.to_path_buf(), indexer.clone(), lookout.clone());
    let looking = std::thread::Builder::new().name("lookout".into()).spawn(move || look_out(root, lists, since, ix, me)).ok();
    let waves = Waves::wanting(wake_reader.clone(), WANT);
    Totems { indexer, waves, inner: Mutex::new(inner), lookout, looking, wake_reader, watch: Arc::new(watch::Watch::new()), watching: Mutex::new(None) }
}

impl Drop for Totems {
    /// Wait for the playlists that are still to be saved, 3 s at most.
    fn drop(&mut self) {
        self.lookout.stop.store(true, SeqCst);
        self.watch.stop.store(true, SeqCst);
        let watching = self.watching.lock().unwrap_or_else(|e| e.into_inner()).take();
        for t in self.looking.take().into_iter().chain(watching) {
            t.thread().unpark();
            let _ = t.join();
        }
        self.lock().ahead.stop();
        self.lock().io.finish(Duration::from_secs(3));
    }
}

/// A `pl:` search shows the playlist's own order, unless it is asked for
/// by name.
fn sort_for(text: &str, by_name: bool) -> SortKey {
    if query::mentions_playlist(text) && !by_name { SortKey::Playlist } else { SortKey::Name }
}

/// The lines of `rows`: "<name>\t<folder>", and with `places` (one for each
/// row, 0 for none) "\t<place>" after it.
fn lines(ix: &Index, rows: &[u32], places: &[usize]) -> String {
    let mut s = String::new();
    for (n, &i) in rows.iter().enumerate() {
        s.push_str(&format!("\n{}\t{}", clean(ix.name(i as usize)), clean(ix.dir_str(i as usize))));
        match places.get(n) {
            Some(0) => s.push('\t'),
            Some(place) => s.push_str(&format!("\t{place}")),
            None => {}
        }
    }
    s
}

impl Totems {
    /// The engine's lock; who took it last is kept for `totems_watch`.
    #[track_caller]
    fn lock(&self) -> MutexGuard<'_, Inner> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        self.watch.took(std::panic::Location::caller());
        g
    }

    pub fn poll(&self) -> TotemsStatus {
        self.watch.enter();
        let mut g = self.lock();
        self.watch.stage(1);
        g.player.poll();
        self.watch.stage(2);
        if self.lookout.playlists.swap(false, SeqCst) {
            g.reload_playlists();
        }
        self.watch.stage(3);
        g.pump_playlists(&self.indexer);
        self.watch.stage(4);
        g.autoplay_next();
        self.watch.stage(5);
        g.plan_ahead(&self.indexer);
        let status = TotemsStatus {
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
            duration: g.info().and_then(|i| i.duration).unwrap_or(0.0),
            seq: g.seq,
            row: g.row.map_or(-1, |r| r as i32),
            shown: g.shown_gen,
            playlists: g.pl_gen,
            playlists_ready: (g.pl_read == PlRead::Done) as u8,
            selected: g.multi.len() as u32,
            selection: g.multi_gen,
        };
        self.watch.leave();
        status
    }

    /// Search, and keep what was found: "ok\t<found>\t<microseconds>\t<seq>\t
    /// <missing>" and the playlists every result comes from, then the first
    /// `limit` rows. The player isn't held up meanwhile.
    pub fn search(&self, text: &str, limit: usize) -> Result<String, String> {
        let ix = self.indexer.index().ok_or("No index yet")?;
        let (pls, by_name) = {
            let g = self.lock();
            (g.pls.clone(), g.by_name)
        };
        let t = Instant::now();
        let q = Query::parse(text, &Options::default())?;
        let found = query::search_in(&ix, &q, sort_for(text, by_name), true, &pls);
        let took = t.elapsed();
        let mut g = self.lock();
        g.found(text, ix.clone(), found);
        let mut s = format!("ok\t{}\t{}\t{}\t{}", g.rows.len(), took.as_micros(), g.seq, g.missing);
        for l in &g.lists {
            s.push('\t');
            s.push_str(&clean(l));
        }
        let to = g.rows.len().min(limit);
        s.push_str(&lines(&ix, &g.rows[..to], &g.places(0, to)));
        Ok(s)
    }

    /// `count` rows of search `seq` from row `from`, a line each; None if
    /// there has been another search since.
    pub fn rows(&self, seq: u32, from: usize, count: usize) -> Option<String> {
        let g = self.lock();
        let ix = g.index.as_ref().filter(|_| g.seq == seq)?;
        let from = from.min(g.rows.len());
        let to = g.rows.len().min(from.saturating_add(count));
        Some(lines(ix, &g.rows[from..to], &g.places(from, to)).trim_start_matches('\n').to_owned())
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
    /// `out` takes a (min, max) pair for each column, and `loud` how loud
    /// the column is (its RMS, 0..1), which the phone draws too. All of it
    /// at once if it is kept on the disk (waves.rs); otherwise the file is
    /// read, and it comes from the left.
    pub fn wave(&self, out: &mut [f32], loud: &mut [f32]) -> TotemsWave {
        let mut g = self.lock();
        let Some(path) = g.shown.clone() else { return TotemsWave::default() };
        if let Some(now) = self.indexer.index().and_then(|ix| ix.find(&path).map(|i| (ix.size[i], ix.mtime[i]))) {
            g.stamp = Some((path.clone(), now));
        }
        let stamp = g.stamp.as_ref().filter(|(of, _)| *of == path).map_or((0, 0), |(_, s)| *s);
        let Some((mut g, kept)) = self.kept_wave(g, &path, stamp) else { return TotemsWave::default() };
        let (filled, done, failed, read) = if let Some(kept) = &kept {
            (kept.columns(out, loud), true, false, Some(kept.frames))
        } else {
            let wave = self.waves.get(&path, stamp);
            g.ahead.mine(&path, stamp, &wave);
            waves::so_far(&wave, out, loud)
        };
        // One length for the file, as on the desktop: what was read, once it
        // has been, and the player goes by that too (`Inner::info`).
        g.length = read.map(|n| (path.clone(), n));
        let info = g.info().filter(|_| g.player.current.as_ref().is_some_and(|c| c.path == path));
        let rate = info.as_ref().map(|i| i.rate).filter(|r| *r > 0).or(kept.map(|k| k.rate)).unwrap_or(0);
        let duration = read.filter(|_| rate > 0).map(|n| n as f64 / rate as f64).or(info.and_then(|i| i.duration)).unwrap_or(0.0);
        TotemsWave { filled: filled as u32, done: done as u8, failed: failed as u8, duration }
    }

    pub fn error(&self) -> Option<String> {
        let g = self.lock();
        g.player.error().or_else(|| g.player.device_error.clone())
    }
}

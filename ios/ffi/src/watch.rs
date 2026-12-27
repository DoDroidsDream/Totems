//! Naming a stall. When the app stops answering there is not always a
//! sampler at hand (a phone; a test runner that kills the app), so one
//! thread writes down what the engine was doing: `totems_watch`.

use super::*;
use std::io::Write;
use std::panic::Location;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicPtr, AtomicU32, AtomicU64};

const EVERY: Duration = Duration::from_millis(500);
/// The app polls 30 times a second: this long without is a stall.
const STALLED_MS: u64 = 2000;
/// What `Totems::poll` is at, by `Watch::stage`.
const STAGES: [&str; 6] = ["waiting for the lock", "in Player::poll", "reading the playlists again", "saving playlists", "starting the next file", "reading the status"];

/// Where the engine is. Kept by every call (a few atomic stores), read by
/// the watching thread only.
pub(super) struct Watch {
    since: Instant,
    /// The call that took the lock last: its holder, if it is held.
    holder: AtomicPtr<Location<'static>>,
    /// When `poll` came in, in ms since `since` and never 0; 0 while it is
    /// not inside. Where it is inside, and when the last one came in.
    inside: AtomicU64,
    stage: AtomicU32,
    last: AtomicU64,
    pub(super) stop: AtomicBool,
}

impl Watch {
    pub(super) fn new() -> Self {
        Watch { since: Instant::now(), holder: AtomicPtr::new(std::ptr::null_mut()), inside: AtomicU64::new(0), stage: AtomicU32::new(0), last: AtomicU64::new(0), stop: AtomicBool::new(false) }
    }

    fn now(&self) -> u64 {
        self.since.elapsed().as_millis() as u64 + 1
    }

    pub(super) fn took(&self, at: &'static Location<'static>) {
        self.holder.store(std::ptr::from_ref(at).cast_mut(), Relaxed);
    }

    pub(super) fn enter(&self) {
        let now = self.now();
        self.last.store(now, Relaxed);
        self.stage.store(0, Relaxed);
        self.inside.store(now, Relaxed);
    }

    pub(super) fn stage(&self, stage: u32) {
        self.stage.store(stage, Relaxed);
    }

    pub(super) fn leave(&self) {
        self.inside.store(0, Relaxed);
    }

    /// What has stopped, if anything has.
    fn stalled(&self) -> Option<String> {
        let (now, inside, last) = (self.now(), self.inside.load(Relaxed), self.last.load(Relaxed));
        // SAFETY: null, or a `Location` that lives as long as the program.
        let holder = unsafe { self.holder.load(Relaxed).as_ref() }.map_or("nowhere".to_owned(), |l| format!("{}:{}", l.file(), l.line()));
        if inside != 0 && now.saturating_sub(inside) >= STALLED_MS {
            let at = STAGES.get(self.stage.load(Relaxed) as usize).unwrap_or(&"?");
            Some(format!("totems_poll has not returned for {} ms: {at}; the lock was last taken at {holder}", now - inside))
        } else if inside == 0 && last != 0 && now.saturating_sub(last) >= STALLED_MS {
            Some(format!("no totems_poll for {} ms: the thread that calls it is busy elsewhere; the lock was last taken at {holder}", now - last))
        } else {
            None
        }
    }
}

fn say(report: &Path, what: &str) {
    let at = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    eprintln!("totems: {what}");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(report) {
        // (In one go: who reads the report sees no half of a line.)
        let _ = f.write_all(format!("{at}\t{what}\n").as_bytes());
    }
}

/// A line in `report` when a stall begins and one when it is over.
fn watch(w: Arc<Watch>, report: PathBuf) {
    let (mut told, mut woke) = (false, Instant::now());
    while !w.stop.load(SeqCst) {
        std::thread::park_timeout(EVERY);
        // This thread slept on as well: the whole app was suspended, which
        // is no stall.
        let late = woke.elapsed() > EVERY * 3;
        woke = Instant::now();
        if late || w.stop.load(SeqCst) {
            continue;
        }
        match (w.stalled(), told) {
            (Some(what), false) => {
                say(&report, &what);
                told = true;
            }
            (None, true) => {
                say(&report, "it went on");
                told = false;
            }
            _ => {}
        }
    }
}

/// Watch for a stall from now on, for an app that polls 30 times a second:
/// when `totems_poll` has not returned, or has not been called, for 2 s, a
/// line in the file `report` (and on stderr) says which, where `poll` was
/// and which call took the engine's lock last. Once for each engine.
///
/// # Safety
/// `t` from totems_start; `report` is a NUL-terminated path.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_watch(t: *mut Totems, report: *const c_char) {
    let (Some(t), false) = (unsafe { t.as_ref() }, report.is_null()) else { return };
    let Ok(report) = unsafe { CStr::from_ptr(report) }.to_str().map(PathBuf::from) else { return };
    let mut watching = t.watching.lock().unwrap_or_else(|e| e.into_inner());
    if watching.is_none() {
        let w = t.watch.clone();
        *watching = std::thread::Builder::new().name("watch".into()).spawn(move || watch(w, report)).ok();
    }
}

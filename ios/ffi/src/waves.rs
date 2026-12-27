//! The waveform at once. The core reads a file for its waveform at some
//! 1,000 times real time on a phone (0.6 s for 13 minutes) and keeps 64 of
//! them, in memory: every start of the app began from nothing. Here each
//! wave that has been read is kept on the disk, and while the app is in
//! front the files that have none yet are read ahead.
//!
//! Two threads. `Fetch`'s gets a file's kept wave from the disk; it is asked
//! when the file is selected (`Inner::show`), so that the first
//! `totems_wave` after a touch finds it there. `Reader` writes the waves
//! down and has files read ahead, one at a time, by a `Waves` of the core
//! whose thread is in the class the system runs last. The main thread
//! tells both through channels and waits for no lock of the reader's: it
//! can't come to wait for a thread that itself waits for all the others.

use super::*;
use std::fs::File;
use std::io::{self, Read, Write};
use std::sync::Weak;
use std::sync::atomic::AtomicU32;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::Thread;
use totems_core::decode::Source;
use totems_core::index::mtime_of;
use totems_core::indexer;
use totems_core::workers::Wave;

/// What the strip draws: it never zooms, and it shows the loudness.
pub(super) const WANT: Want = Want { fine: false, power: true };
/// How long `totems_wave` waits for the disk, once a selection: a third of
/// a frame. And how long after the selection the file is read as if none
/// was kept, should the disk not have answered. (Longer in the tests: they
/// ask whether it comes, on a machine that may be busy with anything.)
pub(super) const WAIT: Duration = Duration::from_millis(if cfg!(test) { 1000 } else { 5 });
pub(super) const LATE: Duration = Duration::from_millis(if cfg!(test) { 3000 } else { 250 });
/// How old something in the folder must be to go, if it is no file's wave.
pub(super) const LONG: Duration = Duration::from_secs(30 * 24 * 3600);

/// Both threads, for the files in `root`. The waves are kept in `dir`, and
/// files are read ahead in `class`.
pub(super) fn start(root: &Path, dir: PathBuf, class: u32, lookout: Arc<Lookout>) -> (Fetch, Ahead) {
    let kept = Arc::new(Kept::new(dir, root));
    (Fetch::start(kept.clone()), Ahead::start(kept, class, lookout))
}

// ------------------------------------------------------------- the picture

/// A wave as it is kept: the core's blocks, and its length.
pub(super) struct Picture {
    peaks: Vec<(f32, f32)>,
    power: Vec<f32>,
    pub(super) frames: u64,
    /// The file's, as the player has it; 0 if the file states none.
    pub(super) rate: u32,
}

impl Picture {
    /// See `columns`.
    pub(super) fn columns(&self, out: &mut [f32], loud: &mut [f32]) -> usize {
        columns(&self.peaks, &self.power, self.peaks.len(), out, loud)
    }
}

/// The blocks read so far, of `expected` the file will have, as columns:
/// `out` takes a (min, max) pair for each, `loud` its RMS. How many are filled.
pub(super) fn columns(peaks: &[(f32, f32)], power: &[f32], expected: usize, out: &mut [f32], loud: &mut [f32]) -> usize {
    let cols = (out.len() / 2).min(loud.len());
    let expected = expected.max(1);
    let mut filled = 0;
    for x in 0..cols {
        let from = x * expected / cols;
        if from >= peaks.len() {
            break;
        }
        let to = ((x + 1) * expected / cols).max(from + 1).min(peaks.len());
        let (lo, hi) = peaks[from..to].iter().fold((0f32, 0f32), |(lo, hi), &(a, b)| (lo.min(a), hi.max(b)));
        (out[x * 2], out[x * 2 + 1]) = (lo.clamp(-1.0, 1.0), hi.clamp(-1.0, 1.0));
        let part = power.get(from..to).unwrap_or(&[]);
        loud[x] = if part.is_empty() { 0.0 } else { (part.iter().sum::<f32>() / part.len() as f32).sqrt().min(1.0) };
        filled = x + 1;
    }
    filled
}

/// What there is of a wave that is being read, as `columns`: how many are
/// filled, whether it is done, whether it failed, and its frames once done.
pub(super) fn so_far(wave: &Wave, out: &mut [f32], loud: &mut [f32]) -> (usize, bool, bool, Option<u64>) {
    // Whether it is done before what there is of it. The other way round the
    // last blocks could come in between, and a picture without them was the
    // last one asked for. (And once more after `failed`: a file that is
    // tried again is neither from then on.)
    let done = wave.done.load(SeqCst);
    let failed = done && wave.failed.load(SeqCst);
    let done = failed || done && wave.done.load(SeqCst);
    #[cfg(test)]
    if let Some(happens) = BETWEEN.take() {
        happens();
    }
    // In this order the two are as long as each other (workers.rs).
    let peaks = wave.peaks.read();
    let power = wave.power.read();
    let expected = wave.expected_blocks.read().unwrap_or(peaks.len());
    (columns(&peaks, &power, expected, out, loud), done, failed, wave.read_frames().filter(|_| done))
}

#[cfg(test)]
thread_local! {
    /// What a test has happen in the middle of its next `so_far`.
    pub(super) static BETWEEN: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
}

/// Steps from silence to full scale for a block's lowest and highest sample.
const STEPS: u32 = 723;

/// One block in 32 bits: its lowest and its highest sample, 724 values each
/// (19 bits), and its RMS (`pack_rms`). The strip is 1,200 pixels high at
/// most, 600 to full scale, and no column of it may move by half a pixel:
/// these move by 0.42 at most. The blocks stay as many as they are: with
/// pairs of them made into one, a column would end where another block does.
fn pack(lo: f32, hi: f32, power: f32) -> u32 {
    let step = |v: f32| (v.clamp(0.0, 1.0) * STEPS as f32).round() as u32;
    ((step(-lo) * (STEPS + 1) + step(hi)) << 13) | pack_rms(power.sqrt())
}

fn unpack(block: u32) -> ((f32, f32), f32) {
    let (lo, hi) = ((block >> 13) / (STEPS + 1), (block >> 13) % (STEPS + 1));
    let rms = unpack_rms(block & 0x1fff);
    ((-(lo as f32) / STEPS as f32, hi as f32 / STEPS as f32), rms * rms)
}

/// An RMS in 13 bits: steps of 1/1024 up to 2, and twice as wide with every
/// doubling from there. A file of floats can be louder than full scale, and
/// it counts how much: a column's loudness is the mean of up to 8,192
/// blocks. The most is 128: one such block among 8,192 silent ones still
/// makes a column of full scale.
fn pack_rms(rms: f32) -> u32 {
    let mut steps = rms.min(128.0) * 1024.0;
    let mut doubled = 0;
    while steps.round() >= 2048.0 && doubled < 6 {
        steps *= 0.5;
        doubled += 1;
    }
    doubled * 1024 + (steps.round() as u32).min(2047)
}

fn unpack_rms(x: u32) -> f32 {
    let doubled = (x / 1024).saturating_sub(1);
    ((x - doubled * 1024) << doubled) as f32 / 1024.0
}

// ------------------------------------------------------------- on the disk

/// Where the waves are kept: beside the index, in the app's caches. On an
/// iPhone that is Library/Caches: not in the phone's backup, and iOS may
/// empty it when room is short (the files are read again then).
pub(super) fn folder() -> PathBuf {
    let dir = indexer::cache_path().with_file_name("waves");
    if cfg!(test) {
        // Each start its own: the demo sounds of one test are another's.
        static N: AtomicU32 = AtomicU32::new(0);
        return dir.join(N.fetch_add(1, SeqCst).to_string());
    }
    dir
}

/// How a kept wave begins. The last digit is the format's number: another
/// one for any change to what follows, or to how it is rounded.
const MAGIC: [u8; 8] = *b"totwave1";
/// What `Kept::bytes` writes around the path and the blocks.
const FRAME: usize = 8 + 8 + 8 + 8 + 4 + 4 + 8;
/// The most blocks a wave has (MAX_PEAKS in the core's workers.rs).
const MOST: usize = 8192;

/// A checksum, a word at a time. Every step can be undone, so one word
/// changed always shows.
pub(super) fn sum(bytes: &[u8]) -> u64 {
    let (words, rest) = bytes.as_chunks::<8>();
    let mut last = [0; 8];
    last[..rest.len()].copy_from_slice(rest);
    words.iter().chain([&last]).fold(bytes.len() as u64, |h, word| {
        let h = (h ^ u64::from_le_bytes(*word)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        h ^ (h >> 32)
    })
}

/// A file's size and date as the index has them.
pub(super) fn stamp_of(path: &Path) -> Option<Stamp> {
    std::fs::metadata(path).ok().map(|m| (m.len(), mtime_of(&m)))
}

/// The folder of kept waves, of the files in `root`.
pub(super) struct Kept {
    dir: PathBuf,
    root: PathBuf,
}

impl Kept {
    pub(super) fn new(dir: PathBuf, root: &Path) -> Kept {
        Kept { dir, root: root.to_path_buf() }
    }

    /// What a file is called here: its path inside the app's folder. The
    /// path to that folder is another after every update of the app.
    fn key<'a>(&self, path: &'a Path) -> &'a [u8] {
        path.strip_prefix(&self.root).unwrap_or(path).as_os_str().as_encoded_bytes()
    }

    /// The name of its kept wave: format, size, date and path in one number
    /// (FNV-1a). So a listing of the folder says which files have one, and
    /// none has to be opened for it.
    pub(super) fn name(&self, path: &Path, stamp: Stamp) -> u64 {
        let (size, date) = (stamp.0.to_le_bytes(), stamp.1.to_le_bytes());
        let all = MAGIC.iter().chain(&size).chain(&date).chain(self.key(path));
        all.fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ *b as u64).wrapping_mul(0x100_0000_01b3))
    }

    pub(super) fn file(&self, name: u64) -> PathBuf {
        self.dir.join(format!("{name:016x}.wave"))
    }

    /// The whole of a kept wave: `MAGIC`, the file's size and date, its
    /// frames, its rate, how many blocks, its path, the blocks, and `sum` of
    /// all that; numbers with their lowest byte first.
    pub(super) fn bytes(&self, path: &Path, stamp: Stamp, frames: u64, rate: u32, peaks: &[(f32, f32)], power: &[f32]) -> Vec<u8> {
        let key = self.key(path);
        let mut b = Vec::with_capacity(FRAME + key.len() + peaks.len() * 4);
        b.extend_from_slice(&MAGIC);
        b.extend_from_slice(&stamp.0.to_le_bytes());
        b.extend_from_slice(&stamp.1.to_le_bytes());
        b.extend_from_slice(&frames.to_le_bytes());
        b.extend_from_slice(&rate.to_le_bytes());
        b.extend_from_slice(&(peaks.len() as u32).to_le_bytes());
        b.extend_from_slice(key);
        for (&(lo, hi), &power) in peaks.iter().zip(power) {
            b.extend_from_slice(&pack(lo, hi, power).to_le_bytes());
        }
        b.extend_from_slice(&sum(&b).to_le_bytes());
        b
    }

    /// The kept wave of `path`, as it was with this size and date. What is
    /// not to the byte what `bytes` made counts as not there: a file cut
    /// short or damaged, another format, another file.
    pub(super) fn load(&self, path: &Path, stamp: Stamp) -> Option<Picture> {
        // No longer than the longest there can be, whatever its size is now.
        let most = FRAME + self.key(path).len() + MOST * 4;
        let mut b = Vec::with_capacity(most + 1);
        File::open(self.file(self.name(path, stamp))).ok()?.take(most as u64 + 1).read_to_end(&mut b).ok()?;
        self.read(&b, path, stamp)
    }

    fn read(&self, b: &[u8], path: &Path, stamp: Stamp) -> Option<Picture> {
        let (b, end) = b.split_last_chunk()?;
        if u64::from_le_bytes(*end) != sum(b) {
            return None;
        }
        let (size, b) = b.strip_prefix(&MAGIC)?.split_first_chunk()?;
        let (date, b) = b.split_first_chunk()?;
        let (frames, b) = b.split_first_chunk()?;
        let (rate, b) = b.split_first_chunk()?;
        let (count, b) = b.split_first_chunk()?;
        let (blocks, rest) = b.strip_prefix(self.key(path))?.as_chunks::<4>();
        let whole = rest.is_empty() && !blocks.is_empty() && blocks.len() == u32::from_le_bytes(*count) as usize;
        if !whole || (u64::from_le_bytes(*size), i64::from_le_bytes(*date)) != stamp {
            return None;
        }
        let (peaks, power) = blocks.iter().map(|x| unpack(u32::from_le_bytes(*x))).unzip();
        Some(Picture { peaks, power, frames: u64::from_le_bytes(*frames), rate: u32::from_le_bytes(*rate) })
    }

    /// Take the place of a wave that is yet to be read.
    fn place(&self, name: u64) -> io::Result<Place> {
        std::fs::create_dir_all(&self.dir)?;
        let to = self.file(name);
        let new = to.with_extension("new");
        Ok(Place { file: File::create(&new)?, new, to })
    }
}

/// The place of a kept wave: `<name>.new`, which takes the wave's own name
/// once all of it is written, and goes if nothing comes of it. (Nothing is
/// forced out to the disk: should the phone go down in between, `sum` says
/// that the wave isn't whole.)
struct Place {
    file: File,
    new: PathBuf,
    to: PathBuf,
}

impl Place {
    fn fill(mut self, bytes: &[u8]) -> io::Result<()> {
        self.file.write_all(bytes)?;
        std::fs::rename(&self.new, &self.to)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        // (No longer there once it has its own name.)
        let _ = std::fs::remove_file(&self.new);
    }
}

// ------------------------------------------------- the selected file's wave

/// A kept wave that is wanted, and where to send it.
struct Ask {
    path: PathBuf,
    stamp: Stamp,
    back: Sender<Option<Picture>>,
}

/// The selected file's kept wave: which file's it is, and the wave, once it
/// has come and if there is one.
pub(super) struct Fetch {
    ask: Sender<Ask>,
    of: Option<(PathBuf, Stamp)>,
    coming: Option<Coming>,
    here: Option<Arc<Picture>>,
}

struct Coming {
    wave: Receiver<Option<Picture>>,
    since: Instant,
    waited: bool,
}

impl Fetch {
    fn start(kept: Arc<Kept>) -> Fetch {
        let (ask, asked) = channel::<Ask>();
        // (Without the thread none is ever found, and each file is read.)
        let _ = std::thread::Builder::new().name("keptwave".into()).spawn(move || {
            run_as(FIRST);
            for ask in asked {
                let _ = ask.back.send(kept.load(&ask.path, ask.stamp));
            }
        });
        Fetch { ask, of: None, coming: None, here: None }
    }

    /// Have `path`'s kept wave on its way, if it isn't yet.
    pub(super) fn ask(&mut self, path: &Path, stamp: Stamp) {
        if !self.is_of(path, stamp) {
            let (back, wave) = channel();
            let asked = self.ask.send(Ask { path: path.to_path_buf(), stamp, back }).is_ok();
            self.of = Some((path.to_path_buf(), stamp));
            self.coming = asked.then(|| Coming { wave, since: Instant::now(), waited: false });
            self.here = None;
        }
    }

    fn is_of(&self, path: &Path, stamp: Stamp) -> bool {
        self.of.as_ref().is_some_and(|(p, s)| p == path && *s == stamp)
    }

    /// No wave is on its way, or a call is waiting for it just now.
    #[cfg(test)]
    pub(super) fn taken(&self) -> bool {
        self.coming.is_none()
    }
}

impl Totems {
    /// The selected file's kept wave, if there is one. None: the disk is
    /// still at it, ask again. It has had since the file was selected; what
    /// is left is waited for here, `WAIT` at most and once: the picture is
    /// to be in the first frame, and a disk that is busy or worse must not
    /// hold the main thread up. Nor anyone else: the engine's lock, `g`, is
    /// let go of meanwhile, and taken again.
    pub(super) fn kept_wave<'a>(&'a self, mut g: MutexGuard<'a, Inner>, path: &Path, stamp: Stamp) -> Option<(MutexGuard<'a, Inner>, Option<Arc<Picture>>)> {
        g.fetch.ask(path, stamp);
        if let Some(coming) = g.fetch.coming.take() {
            drop(g);
            let got = coming.wave.recv_timeout(if coming.waited { Duration::ZERO } else { WAIT });
            g = self.lock();
            if !g.fetch.is_of(path, stamp) {
                return None; // another file was selected meanwhile
            }
            match got {
                Ok(wave) => g.fetch.here = wave.map(Arc::new),
                Err(RecvTimeoutError::Timeout) if coming.since.elapsed() < LATE => {
                    g.fetch.coming = Some(Coming { waited: true, ..coming });
                    return None;
                }
                Err(_) => {}
            }
        }
        let here = g.fetch.here.clone();
        Some((g, here))
    }
}

// ----------------------------------------------------------- reading ahead

/// Apple's classes of threads (`<sys/qos.h>`), by which the system picks who
/// runs first, and on which cores. USER_INTERACTIVE, the main thread's own,
/// for the thread it waits for. UTILITY for the reader, which writes down
/// what the user has looked at: it has little to do, and that isn't to wait
/// for everything else. BACKGROUND for the reading ahead itself, and nothing
/// above it: on an M1 Max UTILITY ran on the performance cores throughout,
/// where the main thread and the decoder run, and BACKGROUND for less than a
/// millisecond a file, while its thread was starting.
const FIRST: u32 = 0x21;
const LOW: u32 = 0x11;
pub(super) const LAST: u32 = 0x09;

/// Put this thread into `class`. A new thread is in the default one (0x15),
/// whatever class its maker is in.
fn run_as(class: u32) {
    #[cfg(target_vendor = "apple")]
    {
        unsafe extern "C" {
            fn pthread_set_qos_class_self_np(class: u32, relative: i32) -> i32;
        }
        // SAFETY: it takes two numbers and changes only the calling thread.
        unsafe { pthread_set_qos_class_self_np(class, 0) };
    }
    #[cfg(not(target_vendor = "apple"))]
    let _ = class;
}

/// What the main thread tells the reader.
enum Told {
    /// This file is being read for the user, as the core's wave.
    Mine(PathBuf, Stamp, Arc<Wave>),
    Plan(Plan),
}

/// The files to read ahead: the rows of the list, in that order, then the
/// whole index (None while it is being made). `version` is the index's.
struct Plan {
    version: u64,
    list: Option<(Arc<Index>, Vec<u32>)>,
    all: Option<Arc<Index>>,
}

/// The engine's line to the reader.
pub(super) struct Ahead {
    tell: Sender<Told>,
    reader: Option<JoinHandle<()>>,
    /// The wave it was told of last, and what its last plan was made from.
    mine: Weak<Wave>,
    plan: Option<(u64, bool, u32, u32, Option<usize>)>,
    #[cfg(test)]
    pub(super) did: Arc<Did>,
}

impl Ahead {
    fn start(kept: Arc<Kept>, class: u32, lookout: Arc<Lookout>) -> Ahead {
        let (tell, told) = channel();
        #[cfg(test)]
        let did = Arc::new(Did::default());
        let reader = Reader {
            told,
            lookout,
            kept,
            class,
            looked: false,
            have: HashSet::new(),
            left: HashSet::new(),
            mine: None,
            hand: None,
            plan: None,
            row: 0,
            rest: (0, 0),
            all_read: None,
            full: false,
            #[cfg(test)]
            did: did.clone(),
        };
        // (Without the thread nothing is kept, and nothing read ahead.)
        let reader = std::thread::Builder::new().name("readahead".into()).spawn(move || reader.run()).ok();
        Ahead {
            tell,
            reader,
            mine: Weak::new(),
            plan: None,
            #[cfg(test)]
            did,
        }
    }

    /// Wakes the reader: when the app comes to the front or leaves it, and
    /// whenever the core's waveform thread has got on.
    pub(super) fn waker(&self) -> Arc<dyn Fn() + Send + Sync> {
        match self.reader.as_ref().map(|r| r.thread().clone()) {
            Some(reader) => Arc::new(move || reader.unpark()),
            None => Arc::new(|| {}),
        }
    }

    fn tell(&self, what: Told) {
        if self.tell.send(what).is_ok()
            && let Some(r) = &self.reader
        {
            r.thread().unpark();
        }
    }

    /// The user's file has no kept wave: the core has `wave` for it, read or
    /// being read. (Asked again for the same one, there is nothing to tell.)
    pub(super) fn mine(&mut self, path: &Path, stamp: Stamp, wave: &Arc<Wave>) {
        let new = Arc::downgrade(wave);
        if !self.mine.ptr_eq(&new) {
            self.mine = new;
            self.tell(Told::Mine(path.to_path_buf(), stamp, wave.clone()));
        }
    }

    /// The reader ends; `Lookout::stop` is set.
    pub(super) fn stop(&mut self) {
        if let Some(r) = self.reader.take() {
            r.thread().unpark();
            let _ = r.join();
        }
    }
}

impl Inner {
    /// Tell the reader what to read ahead, if that is something else now:
    /// the rows after the selected one (Autoplay Next goes there), those
    /// before it, and then every file. Nothing while the folders are being
    /// scanned: then the index may be half of one, or about to change.
    pub(super) fn plan_ahead(&mut self, indexer: &Indexer) {
        // The version before the index: if one is published in between, the
        // next poll finds another version and tells it.
        let (version, scanning) = (indexer.version.load(SeqCst), indexer.scanning.load(SeqCst));
        let now = Some((version, scanning, self.seq, self.shown_gen, self.row));
        if self.ahead.plan == now {
            return;
        }
        self.ahead.plan = now;
        let list = self.index.clone().map(|ix| {
            let (before, after) = self.rows.split_at(self.row.map_or(0, |r| r + 1).min(self.rows.len()));
            (ix, [after, before].concat())
        });
        self.ahead.tell(Told::Plan(Plan { version, list, all: indexer.index().filter(|_| !scanning) }));
    }
}

/// The thread that writes waves down and has files read ahead. Parked
/// whenever there is nothing to do; whoever changes something wakes it.
struct Reader {
    told: Receiver<Told>,
    /// For `front` (only then a file is begun) and `stop`.
    lookout: Arc<Lookout>,
    kept: Arc<Kept>,
    /// The class files are read ahead in.
    class: u32,
    /// The folder has been listed (`look`).
    looked: bool,
    /// The files (`Kept::name`) known to have a kept wave, and those that
    /// are left alone until the app starts again: nothing came of them.
    have: HashSet<u64>,
    left: HashSet<u64>,
    /// The user's file whose wave the core has, until it is kept.
    mine: Option<(PathBuf, Stamp, Arc<Wave>)>,
    /// The file being read ahead.
    hand: Option<Hand>,
    plan: Option<Plan>,
    /// How far the plan's list is through, and its index of which version.
    row: usize,
    rest: (u64, usize),
    /// Every file of this version of the index has been seen to.
    all_read: Option<u64>,
    /// The disk took no more. Nothing is read ahead until the app comes to
    /// the front again: it would be read for nothing.
    full: bool,
    #[cfg(test)]
    did: Arc<Did>,
}

impl Reader {
    fn run(mut self) {
        run_as(LOW);
        #[cfg(test)]
        self.did.class.store(class_now(), SeqCst);
        loop {
            #[cfg(test)]
            self.did.turns.fetch_add(1, SeqCst);
            while let Ok(told) = self.told.try_recv() {
                self.hear(told);
            }
            if self.lookout.stop.load(SeqCst) {
                return;
            }
            if !self.step() {
                #[cfg(test)]
                self.did.full.store(self.full, SeqCst);
                std::thread::park();
            }
        }
    }

    fn hear(&mut self, told: Told) {
        match told {
            // The one before may have been read to its end just now. If it
            // wasn't, the core has let go of it for this one.
            Told::Mine(path, stamp, wave) => {
                if let Some((path, stamp, wave)) = self.mine.replace((path, stamp, wave)) {
                    self.keep(&path, stamp, &wave, None);
                }
            }
            Told::Plan(plan) => {
                if let Some(all) = plan.all.as_ref().filter(|all| !self.looked && !all.is_empty()) {
                    self.looked = true;
                    self.look(all);
                }
                if self.rest.0 != plan.version {
                    self.rest = (plan.version, 0);
                }
                self.row = 0;
                self.plan = Some(plan).filter(|p| self.all_read != Some(p.version));
            }
        }
    }

    /// One thing done; false if there is nothing to do until it is woken.
    fn step(&mut self) -> bool {
        if let Some((path, stamp, wave)) = &self.mine {
            if !wave.done.load(SeqCst) {
                // The user's own file first: the one in hand is put back.
                self.hand = None;
                return false;
            }
            // (One that failed stays: the core may read it yet.)
            if wave.read_frames().is_some() {
                let (path, stamp, wave) = (path.clone(), *stamp, wave.clone());
                self.mine = None;
                self.keep(&path, stamp, &wave, None);
                return true;
            }
        }
        if let Some(hand) = &mut self.hand {
            if !hand.over() {
                // Not in front, the app is put to sleep at any moment and
                // may be ended in its sleep. That isn't this file's doing:
                // its place goes (see `begin`; `keep` takes it again).
                if !self.lookout.front.load(SeqCst) {
                    hand.place = None;
                }
                return false;
            }
            let (path, stamp, wave, place) = (hand.path.clone(), hand.stamp, hand.wave.clone(), hand.place.take());
            self.hand = None;
            self.keep(&path, stamp, &wave, place);
            let name = self.kept.name(&path, stamp);
            if !self.have.contains(&name) && !self.full {
                self.left.insert(name);
            }
            return true;
        }
        if !self.lookout.front.load(SeqCst) {
            self.full = false;
            return false;
        }
        if self.full {
            return false;
        }
        let Some((path, stamp)) = self.next_file() else { return false };
        self.begin(path, stamp);
        true
    }

    /// The next file without a kept wave. None: every file has been seen to
    /// (and the index is let go), or the index isn't there yet.
    fn next_file(&mut self) -> Option<(PathBuf, Stamp)> {
        let plan = self.plan.as_ref()?;
        let all = plan.all.as_ref()?;
        let wanted = |ix: &Index, i: usize| {
            let (path, stamp) = (ix.full_path(i), (ix.size[i], ix.mtime[i]));
            let name = self.kept.name(&path, stamp);
            (!self.have.contains(&name) && !self.left.contains(&name)).then_some((path, stamp))
        };
        if let Some((ix, rows)) = &plan.list {
            while let Some(&i) = rows.get(self.row) {
                if let Some(file) = wanted(ix, i as usize) {
                    return Some(file);
                }
                self.row += 1;
            }
        }
        while self.rest.1 < all.len() {
            if let Some(file) = wanted(all, self.rest.1) {
                return Some(file);
            }
            self.rest.1 += 1;
        }
        self.all_read = Some(plan.version);
        self.plan = None;
        None
    }

    /// Take a file in hand.
    fn begin(&mut self, path: PathBuf, stamp: Stamp) {
        let name = self.kept.name(&path, stamp);
        if self.kept.file(name).exists() {
            self.have.insert(name); // from before it was in the index
        } else if stamp_of(&path) != Some(stamp) {
            self.left.insert(name); // written to since: it comes with another date
        } else {
            // Its place is taken before it is read. A disk that is full or
            // can't be written to shows now, not after the reading. And if
            // the app goes down with this file in hand, the place is still
            // there at the next start, and the file is left alone (`look`):
            // one that the decoder can't survive would end the app each
            // time it is opened.
            match self.kept.place(name) {
                Ok(place) => {
                    #[cfg(test)]
                    self.did.begun.lock().unwrap().push(path.clone());
                    self.hand = Some(Hand::take(path, stamp, place, self.class));
                }
                Err(_) => self.full = true,
            }
        }
    }

    /// Write down `wave` if it has been read to the file's end, and the file
    /// is still what it was when it was asked for: one that was written to
    /// meanwhile is asked for again, with the size and date it has then.
    fn keep(&mut self, path: &Path, stamp: Stamp, wave: &Wave, place: Option<Place>) {
        let Some(frames) = wave.read_frames() else { return };
        // A wave doesn't say its rate, by which its frames are a length.
        // This is where the player has it from.
        let Ok(rate) = Source::try_open(path).map(|s| s.info.rate) else { return };
        if stamp_of(path) != Some(stamp) {
            return;
        }
        let name = self.kept.name(path, stamp);
        let bytes = self.kept.bytes(path, stamp, frames, rate, &wave.peaks.read(), &wave.power.read());
        match place.map_or_else(|| self.kept.place(name), Ok).and_then(|p| p.fill(&bytes)) {
            Ok(()) => {
                self.have.insert(name);
            }
            Err(_) => self.full = true,
        }
    }

    /// List what is kept, once a start; and the rule by which the folder
    /// doesn't grow without end: what is no wave of a file in the index
    /// (the file is gone, or has another size or date, or the wave another
    /// format) goes when it is `LONG` old. So does the place of a file that
    /// the app went down with, and that file is tried again.
    fn look(&mut self, all: &Index) {
        let names: HashSet<u64> = (0..all.len()).map(|i| self.kept.name(&all.full_path(i), (all.size[i], all.mtime[i]))).collect();
        for e in std::fs::read_dir(&self.kept.dir).into_iter().flatten().flatten() {
            let file = e.path();
            let name = file.file_stem().and_then(|n| u64::from_str_radix(n.to_str()?, 16).ok()).filter(|n| names.contains(n));
            let whole = file.extension().is_some_and(|x| x == "wave");
            if let Some(name) = name.filter(|_| whole) {
                self.have.insert(name);
            } else if modified(&file).and_then(|at| at.elapsed().ok()).is_some_and(|age| age > LONG) {
                let _ = std::fs::remove_file(&file);
            } else if let Some(name) = name {
                self.left.insert(name);
            }
        }
    }
}

/// The file in hand. It is read by a `Waves` of its own, whose thread and
/// one wave go with it: the user's `Waves` reads one file at a time and
/// keeps 64, and neither is to be taken up by files nobody has asked for.
struct Hand {
    path: PathBuf,
    stamp: Stamp,
    place: Option<Place>,
    wave: Arc<Wave>,
    waves: Arc<Waves>,
    gone: Arc<AtomicBool>,
}

impl Hand {
    fn take(path: PathBuf, stamp: Stamp, place: Place, class: u32) -> Hand {
        /// Let go of when the core's thread ends, however it does: a
        /// decoder that panics would leave the reader waiting for good.
        struct Gone(Arc<AtomicBool>, Thread);
        impl Drop for Gone {
            fn drop(&mut self) {
                self.0.store(true, SeqCst);
                self.1.unpark();
            }
        }
        let (ready, gone) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let (set, reader) = (ready.clone(), Gone(gone.clone(), std::thread::current()));
        #[cfg(test)]
        let file = path.clone();
        // The core's thread is in the default class, and takes itself out
        // of it here: this is called on it after each job. The first is no
        // file at all. (Asked for in one go with the second it would be
        // passed over: the latest wins.) The reader, which waits for that,
        // is woken before the class changes: a thread of the last class may
        // get no turn for long.
        let waves = Waves::wanting(
            Arc::new(move || {
                let first = !set.swap(true, SeqCst);
                reader.1.unpark();
                if first {
                    run_as(class);
                }
                #[cfg(test)]
                {
                    CLASSES.lock().unwrap().push((file.clone(), class_now()));
                    assert!(!file.ends_with(PANICS), "as a decoder might");
                }
            }),
            WANT,
        );
        waves.get(Path::new(""), (0, 0));
        while !ready.load(SeqCst) && !gone.load(SeqCst) {
            std::thread::park();
        }
        let wave = waves.get(&path, stamp);
        Hand { path, stamp, place: Some(place), wave, waves, gone }
    }

    /// It has been read, or won't be.
    fn over(&self) -> bool {
        self.wave.done.load(SeqCst) || self.gone.load(SeqCst)
    }
}

impl Drop for Hand {
    fn drop(&mut self) {
        // Asked for another, the core's thread lets go of a file it is still
        // reading; then there is no more to come, and it ends.
        self.waves.get(Path::new(""), (0, 1));
    }
}

/// What the reader did, for the tests: the files it took in hand, in that
/// order; how often it went round; its class; and, whenever it had nothing
/// left to do, whether that was for a disk that took no more.
#[cfg(test)]
#[derive(Default)]
pub(super) struct Did {
    pub(super) begun: Mutex<Vec<PathBuf>>,
    pub(super) turns: AtomicU32,
    pub(super) class: AtomicU32,
    pub(super) full: AtomicBool,
}

/// The class the core's thread was in each time it said how far it was with
/// a file read ahead, in every test so far.
#[cfg(test)]
pub(super) static CLASSES: Mutex<Vec<(PathBuf, u32)>> = Mutex::new(Vec::new());

/// A file of this name ends the thread that reads it ahead.
#[cfg(test)]
pub(super) const PANICS: &str = "panics.wav";

#[cfg(test)]
fn class_now() -> u32 {
    #[cfg(target_vendor = "apple")]
    {
        unsafe extern "C" {
            fn qos_class_self() -> u32;
        }
        // SAFETY: it only says which class the calling thread is in.
        unsafe { qos_class_self() }
    }
    #[cfg(not(target_vendor = "apple"))]
    0
}

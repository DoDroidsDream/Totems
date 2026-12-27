//! Background workers: per-file header info (for the Length column) and
//! waveform overviews. Both favour the most recent request so the UI stays
//! responsive while scrolling.

use crate::decode::{Info, Source};
use crossbeam_channel::RecvTimeoutError;
use parking_lot::{Condvar, Mutex, RwLock};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

type Repaint = Arc<dyn Fn() + Send + Sync>;

/// A file's (size, mtime) from the index. Cached info and waveforms are
/// only good for the stamp they were made from: a file rewritten in place
/// (a re-rendered take) gets probed and drawn again.
pub type Stamp = (u64, i64);

/// A file that couldn't be read (locked, unplugged, gone): how many tries
/// that makes, and when to have the next. One that isn't audio gets none.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Retry {
    tries: u32,
    next: Instant,
}

impl Retry {
    /// After another failure: 1 s, 2, 4... up to 32 s apart.
    fn after(last: Option<Retry>) -> Retry {
        let tries = last.map_or(0, |r| r.tries) + 1;
        Retry { tries, next: Instant::now() + Duration::from_secs(1 << (tries - 1).min(5)) }
    }

    fn due(&self) -> bool {
        Instant::now() >= self.next
    }
}

// ------------------------------------------------------------------ info

/// Probed files kept (~200 B each); the oldest are dropped first. Far more
/// than any screen of rows, so only long scroll sessions ever re-probe.
const INFO_CAP: usize = 20_000;

#[derive(Default)]
struct InfoState {
    done: HashMap<PathBuf, (Stamp, Option<Info>)>,
    /// The files of `done` that couldn't be read.
    failed: HashMap<PathBuf, Retry>,
    /// When the next tries are due: the UI is repainted then, and asks for
    /// the ones it still shows.
    wakes: BTreeSet<Instant>,
    /// Keys of `done` in insertion order, for eviction.
    order: VecDeque<PathBuf>,
    queue: VecDeque<(PathBuf, Stamp)>,
    /// Asked for and not answered yet: in `queue`, or with a worker.
    queued: HashSet<PathBuf>,
}

impl InfoState {
    /// A worker's answer. Only now may the file be queued again: a drive
    /// that takes seconds to fail was asked for anew each frame meanwhile,
    /// until every worker hung on the same file.
    fn finish(&mut self, path: PathBuf, stamp: Stamp, info: Option<Info>, unreadable: bool) {
        self.queued.remove(&path);
        if unreadable {
            let retry = Retry::after(self.failed.get(&path).copied());
            self.failed.insert(path.clone(), retry);
            self.wakes.insert(retry.next);
        } else {
            self.failed.remove(&path);
        }
        self.insert(path, stamp, info);
    }

    fn insert(&mut self, path: PathBuf, stamp: Stamp, info: Option<Info>) {
        if self.done.insert(path.clone(), (stamp, info)).is_none() {
            self.order.push_back(path);
            while self.order.len() > INFO_CAP {
                if let Some(old) = self.order.pop_front() {
                    self.done.remove(&old);
                    self.failed.remove(&old);
                }
            }
        }
    }
}

pub struct InfoCache {
    state: Mutex<InfoState>,
    cv: Condvar,
}

impl InfoCache {
    pub fn new(threads: usize, repaint: Repaint) -> Arc<Self> {
        let me = Arc::new(Self { state: Mutex::new(InfoState::default()), cv: Condvar::new() });
        for i in 0..threads {
            let me = me.clone();
            let repaint = repaint.clone();
            std::thread::Builder::new()
                .name(format!("info{i}"))
                .spawn(move || {
                    loop {
                        let job = {
                            let mut s = me.state.lock();
                            loop {
                                if let Some(job) = s.queue.pop_back() {
                                    break Some(job);
                                }
                                let Some(&wake) = s.wakes.first() else {
                                    me.cv.wait(&mut s);
                                    continue;
                                };
                                let now = Instant::now();
                                if wake <= now {
                                    s.wakes.retain(|w| *w > now);
                                    break None;
                                }
                                me.cv.wait_until(&mut s, wake);
                            }
                        };
                        if let Some((path, stamp)) = job {
                            let got = Source::try_open(&path);
                            let unreadable = got.as_ref().is_err_and(|e| e.unreadable);
                            let info = got.ok().map(|s| s.info);
                            me.state.lock().finish(path, stamp, info, unreadable);
                        }
                        repaint();
                    }
                })
                .expect("spawn info worker");
        }
        me
    }

    /// `None` while unknown (and queues a probe); `Some(None)` if there is
    /// none to be had (yet: a file that couldn't be read is tried again).
    pub fn get(&self, path: &Path, stamp: Stamp) -> Option<Option<Info>> {
        let mut s = self.state.lock();
        let known = s.done.get(path).filter(|(st, _)| *st == stamp).map(|(_, i)| i.clone());
        if known.is_some() && !(matches!(known, Some(None)) && s.failed.get(path).is_some_and(Retry::due)) {
            return known;
        }
        if !s.queued.contains(path) {
            s.queued.insert(path.to_path_buf());
            s.queue.push_back((path.to_path_buf(), stamp));
            while s.queue.len() > 256 {
                if let Some((old, _)) = s.queue.pop_front() {
                    s.queued.remove(&old);
                }
            }
            self.cv.notify_one();
        }
        known
    }

    /// Record info the player already has, unless this file is known.
    pub fn put(&self, path: &Path, stamp: Stamp, info: &Info) {
        let mut s = self.state.lock();
        if !matches!(s.done.get(path), Some((st, Some(_))) if *st == stamp) {
            s.failed.remove(path);
            s.insert(path.to_path_buf(), stamp, Some(info.clone()));
        }
    }

}

// -------------------------------------------------------------- waveform

/// What a wave holds besides its peaks. Both apps draw the loudness; only
/// the desktop's strip zooms and wants the finer blocks.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Want {
    /// `Wave::fine`: about 0.5 MB for a long file, 1 MB at most; half as
    /// much again with `power`.
    pub fine: bool,
    /// `Wave::power`, and `Wave::fine_power` where there is `Wave::fine`.
    pub power: bool,
}

pub struct Wave {
    /// (min, max) per block of `block` frames.
    pub peaks: RwLock<Vec<(f32, f32)>>,
    /// How loud each block of `peaks` is, where that was asked for
    /// (`Want::power`; empty otherwise): the mean of the squares of its
    /// samples, every channel alike. Never negative, never NaN or infinite;
    /// its square root is the block's RMS. As long as `peaks` and block for
    /// block with it, for a reader who holds `peaks`' lock while reading this
    /// one: the two are written together under that lock.
    pub power: RwLock<Vec<f32>>,
    want: Want,
    pub block: RwLock<usize>,
    pub expected_blocks: RwLock<Option<usize>>,
    /// Long files: the same, `FINE` times finer, for a zoomed view. Empty
    /// for the rest (a close-up of a short file is read in no time), and
    /// where it wasn't asked for (`Want::fine`).
    pub fine: RwLock<Vec<(f32, f32)>>,
    /// `power` for the blocks of `fine`, in the same way.
    pub fine_power: RwLock<Vec<f32>>,
    /// The frames there were, once `done`: a header can claim more or fewer.
    pub frames: AtomicU64,
    pub done: AtomicBool,
    pub failed: AtomicBool,
    /// Set along with `failed` if the file couldn't be read.
    retry: Mutex<Option<Retry>>,
}

impl Wave {
    #[cfg(test)]
    fn new() -> Self {
        Self::wanting(Want { fine: true, power: false })
    }

    #[cfg(test)]
    fn with_power() -> Self {
        Self::wanting(Want { fine: true, power: true })
    }

    fn wanting(want: Want) -> Self {
        Self {
            peaks: RwLock::new(Vec::new()),
            power: RwLock::new(Vec::new()),
            want,
            block: RwLock::new(256),
            expected_blocks: RwLock::new(None),
            fine: RwLock::new(Vec::new()),
            fine_power: RwLock::new(Vec::new()),
            frames: AtomicU64::new(0),
            done: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            retry: Mutex::new(None),
        }
    }

    /// The file's length in frames as read to its end, once it has been.
    pub fn read_frames(&self) -> Option<u64> {
        let done = self.done.load(Ordering::Acquire) && !self.failed.load(Ordering::Relaxed);
        done.then(|| self.frames.load(Ordering::Relaxed)).filter(|&n| n > 0)
    }
}

pub struct Waves {
    cache: Mutex<VecDeque<(PathBuf, Stamp, Arc<Wave>)>>,
    tx: crossbeam_channel::Sender<(PathBuf, Arc<Wave>)>,
    want: Want,
}

impl Waves {
    /// All there is, as the desktop draws it.
    pub fn new(repaint: Repaint) -> Arc<Self> {
        Self::wanting(repaint, Want { fine: true, power: true })
    }

    /// Waves that hold what `want` says and no more: the finer peaks of 64
    /// long files are 34 MB (67 at most) that a strip which never zooms
    /// never reads.
    pub fn wanting(repaint: Repaint, want: Want) -> Arc<Self> {
        let (tx, rx) = crossbeam_channel::unbounded::<(PathBuf, Arc<Wave>)>();
        let me = Arc::new(Self { cache: Mutex::new(VecDeque::new()), tx, want });
        let weak = Arc::downgrade(&me);
        std::thread::Builder::new()
            .name("waveform".into())
            .spawn(move || {
                // Drop an unfinished wave from the cache, so asking for its
                // file again starts it afresh.
                let forget = |wave: &Arc<Wave>| {
                    if let Some(me) = weak.upgrade() {
                        me.cache.lock().retain(|(_, _, w)| !Arc::ptr_eq(w, wave));
                    }
                };
                // When the last file that couldn't be read is due for
                // another try: the UI is repainted then, and asks for it if
                // it still shows it.
                let mut wake: Option<Instant> = None;
                loop {
                    let mut job = match wake.map_or_else(|| rx.recv().map_err(Into::into), |t| rx.recv_deadline(t)) {
                        Ok(job) => job,
                        Err(RecvTimeoutError::Timeout) => {
                            wake = None;
                            repaint();
                            continue;
                        }
                        Err(RecvTimeoutError::Disconnected) => return,
                    };
                    // Latest request wins; the skipped ones are forgotten
                    // (B33: they stayed cached, empty, never computed).
                    while let Ok(j) = rx.try_recv() {
                        forget(&job.1);
                        job = j;
                    }
                    let (path, wave) = job;
                    if !compute(&path, &wave, &rx, &repaint) {
                        forget(&wave); // cancelled midway
                    }
                    wake = wave.retry.lock().map(|r| r.next).or(wake);
                    repaint();
                }
            })
            .expect("spawn waveform worker");
        me
    }

    pub fn get(&self, path: &Path, stamp: Stamp) -> Arc<Wave> {
        let mut c = self.cache.lock();
        if let Some(i) = c.iter().position(|(p, _, _)| p == path) {
            let item = c.remove(i).unwrap();
            if item.1 == stamp {
                let w = item.2.clone();
                c.push_back(item);
                let mut retry = w.retry.lock();
                if let Some(r) = retry.as_mut().filter(|r| r.due()) {
                    r.next += Duration::from_secs(3600); // asked for: not again until it fails
                    let _ = self.tx.send((path.to_path_buf(), w.clone()));
                }
                drop(retry);
                return w;
            }
        }
        let w = Arc::new(Wave::wanting(self.want));
        c.push_back((path.to_path_buf(), stamp, w.clone()));
        while c.len() > 64 {
            c.pop_front();
        }
        let _ = self.tx.send((path.to_path_buf(), w.clone()));
        w
    }
}

/// Most peaks a wave holds. The block size comes from the header's frame
/// count (~4096 blocks), but a header can lie: past this, pairs of peaks
/// merge and the block doubles, so memory and per-frame drawing stay bounded.
const MAX_PEAKS: usize = 8192;

/// How many blocks of `Wave::fine` make one of `Wave::peaks`, and the least
/// frames in one of those for a file to have them: about 95 s at 44.1 kHz.
/// They are 520 KB a file, 1 MB at most (a header that undercounts).
pub const FINE: usize = 16;
const FINE_FROM: usize = 1024;

/// (min, max) of `x`, and of 0: a block's range always includes silence.
/// Written as 16 lanes of compare-and-select so it vectorises; NaN is
/// ignored, as `f32::min` / `f32::max` do.
fn min_max(x: &[f32]) -> (f32, f32) {
    let (chunks, tail) = x.as_chunks::<16>();
    let (mut lo, mut hi) = ([0f32; 16], [0f32; 16]);
    for c in chunks {
        for j in 0..16 {
            lo[j] = if c[j] < lo[j] { c[j] } else { lo[j] };
            hi[j] = if c[j] > hi[j] { c[j] } else { hi[j] };
        }
    }
    let (mut l, mut h) = (0f32, 0f32);
    for &v in lo.iter().chain(tail) {
        l = l.min(v);
    }
    for &v in hi.iter().chain(tail) {
        h = h.max(v);
    }
    (l, h)
}

/// The sum of the squares of `x`, for a block's loudness. 16 lanes, as in
/// `min_max`. The lanes are f32 (`x` is one packet at most) and the blocks
/// add them up in f64. A sample whose square is no finite number (NaN, an
/// infinity, a float beyond 1.8e19) counts as silence: one of those in a
/// float file would make its whole block's loudness NaN.
fn sum_sq(x: &[f32]) -> f64 {
    let (chunks, tail) = x.as_chunks::<16>();
    let mut acc = [0f32; 16];
    for c in chunks {
        for j in 0..16 {
            let s = c[j] * c[j];
            acc[j] += if s < f32::INFINITY { s } else { 0.0 };
        }
    }
    let mut sum = 0f64;
    for &s in &acc {
        sum += s as f64;
    }
    for &v in tail {
        let s = v * v;
        sum += if s < f32::INFINITY { s as f64 } else { 0.0 };
    }
    sum
}

/// `Wave::power` of a block: the mean of `count` squares that add up to
/// `sum`. Finite whatever the file held (lanes of huge floats can add up to
/// infinity), and 0 for no samples.
fn mean_sq(sum: f64, count: u64) -> f32 {
    if count == 0 {
        return 0.0;
    }
    ((sum / count as f64) as f32).min(f32::MAX)
}

/// Returns false if cancelled by a newer request.
fn compute(
    path: &Path,
    wave: &Wave,
    rx: &crossbeam_channel::Receiver<(PathBuf, Arc<Wave>)>,
    repaint: &Repaint,
) -> bool {
    let mut src = match Source::try_open(path) {
        Ok(s) => s,
        Err(e) => {
            let mut retry = wave.retry.lock();
            *retry = e.unreadable.then(|| Retry::after(*retry));
            wave.failed.store(true, Ordering::Release);
            wave.done.store(true, Ordering::Release);
            return true;
        }
    };
    // It may have failed before: only now is it any different.
    *wave.retry.lock() = None;
    wave.done.store(false, Ordering::Release);
    wave.failed.store(false, Ordering::Release);
    let mut block = match src.info.frames {
        Some(f) if f > 0 => ((f / 4096) as usize).max(16),
        _ => 256,
    };
    let per = if block >= FINE_FROM && wave.want.fine { FINE } else { 1 };
    block -= block % per;
    let expected = src.info.frames.map(|f| (f as usize).div_ceil(block));
    *wave.block.write() = block;
    *wave.expected_blocks.write() = expected;
    if per > 1 {
        let blocks = expected.unwrap_or(0).min(MAX_PEAKS) * per;
        *wave.fine.write() = Vec::with_capacity(blocks);
        *wave.fine_power.write() = Vec::with_capacity(if wave.want.power { blocks } else { 0 });
    }
    let mut buf = Vec::new();
    let mut local: Vec<(f32, f32)> = Vec::new();
    // `Wave::power`, pushed wherever `local` is: the squares of the block
    // being read, added up, and how many samples they are. `Wave::fine_power`
    // the same way, beside `fine`: `sq` then holds the units that are done.
    let with_power = wave.want.power;
    let mut local_power: Vec<f32> = Vec::new();
    let mut fine_power: Vec<f32> = Vec::new();
    let (mut sq, mut count) = (0f64, 0u64);
    let (mut unit_sq, mut unit_count) = (0f64, 0u64);
    // Read a unit at a time: a block of `fine` if it's kept (`per` of them
    // add up to one of `peaks`), or else a block.
    let mut unit = block / per;
    let mut fine: Vec<(f32, f32)> = Vec::new();
    let (mut sum, mut units) = ((0f32, 0f32), 0usize);
    let mut frames = 0u64;
    let (mut lo, mut hi, mut n) = (0f32, 0f32, 0usize);
    let mut packets = 0usize;
    let mut published = 0usize;
    let mut last_flush = std::time::Instant::now();
    while let Some(ch) = src.next(&mut buf) {
        let mut rest = &buf[..buf.len() / ch * ch];
        frames += (rest.len() / ch) as u64;
        while !rest.is_empty() {
            let take = (unit - n).min(rest.len() / ch);
            let (seg, tail) = rest.split_at(take * ch);
            rest = tail;
            let (a, b) = min_max(seg);
            lo = lo.min(a);
            hi = hi.max(b);
            n += take;
            if with_power {
                unit_sq += sum_sq(seg);
                unit_count += seg.len() as u64;
                if n == unit {
                    if per > 1 {
                        fine_power.push(mean_sq(unit_sq, unit_count));
                    }
                    (sq, count) = (sq + unit_sq, count + unit_count);
                    (unit_sq, unit_count) = (0.0, 0);
                }
            }
            if n == unit && per > 1 {
                fine.push((lo, hi));
                sum = (sum.0.min(lo), sum.1.max(hi));
                units += 1;
                (lo, hi, n) = (0.0, 0.0, 0);
                if units == per {
                    (lo, hi, n) = (sum.0, sum.1, unit);
                    (sum, units) = ((0.0, 0.0), 0);
                }
            }
            if n == unit {
                local.push((lo, hi));
                lo = 0.0;
                hi = 0.0;
                n = 0;
                if with_power {
                    local_power.push(mean_sq(sq, count));
                    (sq, count) = (0.0, 0);
                }
                if published + local.len() >= MAX_PEAKS {
                    // The header undercounted: halve the resolution.
                    let mut p = wave.peaks.write();
                    p.extend(local.drain(..));
                    let mut power = wave.power.write();
                    power.append(&mut local_power);
                    if p.len() % 2 == 1 {
                        // The odd last block carries on as half a new one.
                        let half = p.pop().unwrap_or_default();
                        if per > 1 {
                            (sum, units) = (half, per / 2);
                        } else {
                            (lo, hi) = half;
                            n = block;
                        }
                        if let Some(mean) = power.pop() {
                            count = (block * ch) as u64;
                            sq = mean as f64 * count as f64;
                        }
                    }
                    let merged = |p: &[(f32, f32)]| -> Vec<(f32, f32)> {
                        p.as_chunks::<2>().0.iter().map(|[a, b]| (a.0.min(b.0), a.1.max(b.1))).collect()
                    };
                    *p = merged(&p);
                    published = p.len();
                    // Two blocks of as many samples: the mean of their means.
                    let mean = |p: &[f32]| -> Vec<f32> { p.as_chunks::<2>().0.iter().map(|[a, b]| (a + b) * 0.5).collect() };
                    *power = mean(&power);
                    drop(power);
                    if per > 1 {
                        // Always whole blocks' worth here, so an even number.
                        let mut f = wave.fine.write();
                        f.append(&mut fine);
                        *f = merged(&f);
                        let mut power = wave.fine_power.write();
                        power.append(&mut fine_power);
                        *power = mean(&power);
                    }
                    block *= 2;
                    unit *= 2;
                    *wave.block.write() = block;
                    *wave.expected_blocks.write() = None; // header was wrong
                }
            }
        }
        packets += 1;
        if packets.is_multiple_of(32) {
            if !rx.is_empty() {
                return false;
            }
            if last_flush.elapsed().as_millis() > 40 {
                published += local.len();
                let mut p = wave.peaks.write();
                p.extend(local.drain(..));
                wave.power.write().append(&mut local_power);
                drop(p);
                if per > 1 {
                    let mut f = wave.fine.write();
                    f.append(&mut fine);
                    wave.fine_power.write().append(&mut fine_power);
                }
                last_flush = std::time::Instant::now();
                repaint();
            }
        }
    }
    (sq, count) = (sq + unit_sq, count + unit_count);
    if per > 1 {
        if n > 0 {
            fine.push((lo, hi));
            if with_power {
                fine_power.push(mean_sq(unit_sq, unit_count));
            }
        }
        let mut f = wave.fine.write();
        f.append(&mut fine);
        f.shrink_to_fit();
        let mut power = wave.fine_power.write();
        power.append(&mut fine_power);
        power.shrink_to_fit();
        drop((power, f));
        // The last block is what's left over in units.
        (lo, hi, n) = (lo.min(sum.0), hi.max(sum.1), n + units);
    }
    if n > 0 {
        local.push((lo, hi));
        if with_power {
            local_power.push(mean_sq(sq, count));
        }
    }
    let mut p = wave.peaks.write();
    p.extend(local);
    wave.power.write().append(&mut local_power);
    *wave.expected_blocks.write() = Some(p.len());
    wave.frames.store(frames, Ordering::Relaxed);
    wave.done.store(true, Ordering::Release);
    true
}

// ------------------------------------------------------ waveform close-up

/// Which close-up: frames `from..to` of a file, in `bins` (min, max) pairs.
#[derive(Clone, PartialEq, Debug)]
pub struct DetailKey {
    pub path: PathBuf,
    pub stamp: Stamp,
    pub from: u64,
    pub to: u64,
    pub bins: usize,
}

type Peaks = Arc<Vec<(f32, f32)>>;

/// Peaks for the zoomed-in waveform. The overview (`Wave`) holds about
/// 4,096 blocks for the whole file, 65,536 if it's a long one: too few once
/// a small part of it fills the strip, so the part in view is decoded again
/// at the strip's own resolution. One at a time, latest wins, off the UI
/// thread.
pub struct Details {
    ready: Mutex<Option<(DetailKey, Peaks)>>,
    asked: Mutex<Option<DetailKey>>,
    /// The last one couldn't be read (the file is locked, or gone).
    failed: Mutex<Option<(DetailKey, Retry)>>,
    tx: crossbeam_channel::Sender<DetailKey>,
}

impl Details {
    pub fn new(repaint: Repaint) -> Arc<Self> {
        let (tx, rx) = crossbeam_channel::unbounded::<DetailKey>();
        let me = Arc::new(Self { ready: Mutex::new(None), asked: Mutex::new(None), failed: Mutex::new(None), tx });
        let weak = Arc::downgrade(&me);
        std::thread::Builder::new()
            .name("wavezoom".into())
            .spawn(move || {
                while let Ok(mut key) = rx.recv() {
                    while let Ok(k) = rx.try_recv() {
                        key = k;
                    }
                    let got = detail(&key, &rx);
                    let Some(me) = weak.upgrade() else { return };
                    match got {
                        Ok(peaks) => {
                            *me.failed.lock() = None;
                            *me.ready.lock() = Some((key, Arc::new(peaks)));
                        }
                        Err(NoDetail::Unreadable) => {
                            let mut f = me.failed.lock();
                            let retry = Retry::after(f.take().filter(|(k, _)| *k == key).map(|(_, r)| r));
                            *f = Some((key, retry));
                        }
                        Err(NoDetail::Superseded) => continue, // the newer one is next
                    }
                    repaint();
                }
            })
            .expect("spawn waveform close-up worker");
        me
    }

    /// The close-up for `key` if it's ready. If not, it is asked for (once)
    /// and the UI is repainted when it arrives.
    pub fn get(&self, key: &DetailKey) -> Option<Peaks> {
        if let Some((k, p)) = &*self.ready.lock()
            && k == key
        {
            return Some(p.clone());
        }
        let mut asked = self.asked.lock();
        if asked.as_ref() != Some(key) || self.retry_in(key).is_some_and(|d| d.is_zero()) {
            if let Some((k, retry)) = &mut *self.failed.lock()
                && k == key
            {
                retry.next = Instant::now() + Duration::from_secs(3600); // asked for: not again until it fails
            }
            *asked = Some(key.clone());
            let _ = self.tx.send(key.clone());
        }
        None
    }

    /// If `key` couldn't be read: how long until `get` has another try. Look
    /// again then.
    pub fn retry_in(&self, key: &DetailKey) -> Option<Duration> {
        let failed = self.failed.lock();
        failed.as_ref().filter(|(k, _)| k == key).map(|(_, r)| r.next.saturating_duration_since(Instant::now()))
    }
}

/// Why there is no close-up.
#[derive(PartialEq, Debug)]
enum NoDetail {
    /// A newer request came in.
    Superseded,
    /// The file won't open or seek, or stops well short of the part asked
    /// for: the overview shows more than that would.
    Unreadable,
}

/// Decode `key`'s frames into its bins.
fn detail(key: &DetailKey, rx: &crossbeam_channel::Receiver<DetailKey>) -> Result<Vec<(f32, f32)>, NoDetail> {
    let len = key.to.saturating_sub(key.from);
    let bins = key.bins.min(len as usize);
    let mut out = vec![(0f32, 0f32); bins];
    if bins == 0 {
        return Ok(out);
    }
    let mut src = Source::open(&key.path).map_err(|_| NoDetail::Unreadable)?;
    let rate = src.info.rate as u64;
    if rate == 0 || src.seek(key.from as f64 / rate as f64).is_err() {
        return Err(NoDetail::Unreadable);
    }
    let mut buf = Vec::new();
    let (mut pos, mut packets) = (0u64, 0usize);
    while pos < len
        && let Some(ch) = src.next(&mut buf)
    {
        let mut rest = &buf[..buf.len() / ch * ch];
        while !rest.is_empty() && pos < len {
            // The bin `pos` is in, and the frames left in it.
            let bin = (pos * bins as u64 / len) as usize;
            let end = ((bin as u64 + 1) * len).div_ceil(bins as u64);
            let take = ((end - pos) as usize).min(rest.len() / ch).max(1);
            let (seg, tail) = rest.split_at(take * ch);
            rest = tail;
            let (a, b) = min_max(seg);
            out[bin] = (out[bin].0.min(a), out[bin].1.max(b));
            pos += take as u64;
        }
        packets += 1;
        if packets.is_multiple_of(32) && !rx.is_empty() {
            return Err(NoDetail::Superseded);
        }
    }
    // A damaged file may end a few packets sooner than it was read to.
    if pos == 0 || pos + rate / 10 < len { Err(NoDetail::Unreadable) } else { Ok(out) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A close-up's bins hold the frames they stand for: a ramp read back
    /// from the middle of a file, with fewer bins than frames and the same
    /// number.
    #[test]
    fn close_up_peaks_are_the_frames_asked_for() {
        crate::indexer::sweep_test_temp();
        let p = std::env::temp_dir().join(format!("totems-detail-{}.wav", std::process::id()));
        let n = 4800u32;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + n * 2).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&48000u32.to_le_bytes());
        b.extend_from_slice(&96000u32.to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(n * 2).to_le_bytes());
        for i in 0..n {
            b.extend_from_slice(&(i as i16).to_le_bytes()); // sample i is i
        }
        std::fs::write(&p, b).unwrap();
        let (_tx, rx) = crossbeam_channel::unbounded();
        let v = |x: f32| (x * 32768.0).round() as i64;
        let key = DetailKey { path: p.clone(), stamp: (0, 0), from: 1000, to: 3000, bins: 200 };
        let got = detail(&key, &rx).unwrap();
        assert_eq!(got.len(), 200);
        for (i, (lo, hi)) in got.iter().enumerate() {
            // Bin i is frames 1000 + 10 i .. + 10; `lo` also counts silence.
            assert_eq!((v(*lo), v(*hi)), (0, 1000 + 10 * i as i64 + 9), "bin {i}");
        }
        // More bins asked for than there are frames: one per frame.
        let got = detail(&DetailKey { from: 4000, to: 4010, bins: 500, ..key.clone() }, &rx).unwrap();
        assert_eq!(got.iter().map(|x| v(x.1)).collect::<Vec<_>>(), (4000..4010).collect::<Vec<_>>());
        // Past the end, and a file that isn't there: silence, no panic.
        let got = detail(&DetailKey { from: 4700, to: 5200, bins: 5, ..key.clone() }, &rx).unwrap();
        assert_eq!((v(got[0].1), v(got[4].1)), (4799, 0));
        let gone = detail(&DetailKey { path: p.with_extension("none"), ..key }, &rx);
        assert_eq!(gone, Err(NoDetail::Unreadable));
        let _ = std::fs::remove_file(p);
    }

    /// A file locked or unplugged when a close-up was wanted got a flat
    /// line for one, for good. It gets none, and another try.
    #[test]
    fn a_close_up_that_cannot_be_read_is_tried_again() {
        crate::indexer::sweep_test_temp();
        let p = std::env::temp_dir().join(format!("totems-detail-lock-{}.wav", std::process::id()));
        let (away, frames) = (p.with_extension("away"), 48_000);
        saw_wav(&p, 1.0);
        std::fs::rename(&p, &away).unwrap();
        let made = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let m = made.clone();
        let d = Details::new(Arc::new(move || _ = m.fetch_add(1, Ordering::SeqCst)));
        let key = DetailKey { path: p.clone(), stamp: (0, 0), from: 0, to: frames, bins: 100 };
        let t = Instant::now();
        while made.load(Ordering::SeqCst) == 0 {
            assert!(d.get(&key).is_none() && t.elapsed().as_secs() < 5);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(d.get(&key).is_none(), "no flat line");
        let wait = d.retry_in(&key).expect("another try");
        assert!(wait > Duration::from_millis(500) && wait <= Duration::from_secs(1), "{wait:?}");
        std::fs::rename(&away, &p).unwrap();
        while d.get(&key).is_none() {
            assert!(t.elapsed().as_secs() < 5, "never recovered");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(d.retry_in(&key).is_none());
        assert_eq!(made.load(Ordering::SeqCst), 2, "one try a second, not one a frame");
        let _ = std::fs::remove_file(p);
    }

    /// A file locked or unplugged when it was first looked at had "No
    /// preview" and no Length from then on. Both get another try, asked for
    /// by the repaint when it's due; a file that isn't audio doesn't.
    #[test]
    fn waveform_and_length_of_an_unreadable_file_are_tried_again() {
        crate::indexer::sweep_test_temp();
        let p = std::env::temp_dir().join(format!("totems-retry-{}.wav", std::process::id()));
        let away = p.with_extension("away");
        saw_wav(&away, 1.0);
        let stamp = (1, 1);
        let counter = || {
            let n = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let m = n.clone();
            (n, Arc::new(move || _ = m.fetch_add(1, Ordering::SeqCst)) as Repaint)
        };
        let ((wave_paints, a), (info_paints, b)) = (counter(), counter());
        let (waves, infos) = (Waves::new(a), InfoCache::new(4, b));
        let until = |what: &str, ok: &dyn Fn() -> bool| {
            let t = Instant::now();
            while !ok() {
                assert!(t.elapsed().as_secs() < 5, "never: {what}");
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        let paints = |n: &Arc<std::sync::atomic::AtomicUsize>| n.load(Ordering::SeqCst);
        let wave = waves.get(&p, stamp);
        until("a waveform failed", &|| wave.done.load(Ordering::Acquire));
        until("a length failed", &|| infos.get(&p, stamp).is_some());
        assert!(wave.failed.load(Ordering::Relaxed) && infos.get(&p, stamp).unwrap().is_none());
        until("both repainted", &|| paints(&wave_paints) == 1 && paints(&info_paints) == 1);
        std::fs::rename(&away, &p).unwrap();
        // Nothing until it's due, however often it's asked for.
        for _ in 0..100 {
            waves.get(&p, stamp);
            infos.get(&p, stamp);
        }
        std::thread::sleep(Duration::from_millis(300));
        assert!(wave.failed.load(Ordering::Relaxed) && infos.get(&p, stamp).unwrap().is_none());
        assert_eq!((paints(&wave_paints), paints(&info_paints)), (1, 1));
        // Then the UI is woken, and asks.
        until("woken for the next try", &|| paints(&wave_paints) == 2 && paints(&info_paints) == 2);
        waves.get(&p, stamp);
        until("the waveform", &|| waves.get(&p, stamp).read_frames() == Some(48_000));
        until("the length", &|| infos.get(&p, stamp).flatten().is_some_and(|i| i.duration == Some(1.0)));
        assert!(Arc::ptr_eq(&wave, &waves.get(&p, stamp)), "the same waveform, filled in");
        // Not audio: final, and nobody is woken for it.
        std::fs::write(&p, b"RIFF....WAVEnot really a wav file").unwrap();
        let (n, m) = (paints(&wave_paints), paints(&info_paints));
        let wave = waves.get(&p, (2, 2));
        until("a waveform failed", &|| wave.done.load(Ordering::Acquire));
        until("a length failed", &|| infos.get(&p, (2, 2)).is_some());
        std::thread::sleep(Duration::from_millis(1300));
        assert!(wave.failed.load(Ordering::Relaxed) && wave.retry.lock().is_none() && infos.state.lock().failed.is_empty());
        assert!(paints(&wave_paints) <= n + 2 && paints(&info_paints) == m + 1, "woken for a file that can't be read as audio");
        let _ = std::fs::remove_file(p);
    }

    /// The finer level of a long file holds what's in the file, adds up to
    /// the overview, and survives a header that undercounts; a short file
    /// has none, and its overview is as it was.
    #[test]
    fn long_files_get_finer_peaks_too() {
        crate::indexer::sweep_test_temp();
        let p = std::env::temp_dir().join(format!("totems-fine-{}.wav", std::process::id()));
        let read = |p: &Path| {
            let wave = Wave::new();
            let (_tx, rx) = crossbeam_channel::unbounded();
            let repaint: Repaint = Arc::new(|| {});
            assert!(compute(p, &wave, &rx, &repaint));
            wave
        };
        let naive = |x: &[f32], block: usize| x.chunks(block).map(min_max).collect::<Vec<_>>();
        let decoded = |p: &Path| {
            let (mut s, mut buf, mut x) = (Source::open(p).unwrap(), Vec::new(), Vec::new());
            while s.next(&mut buf).is_some() {
                x.extend_from_slice(&buf);
            }
            x
        };
        // 100.013 s: neither level comes out even.
        saw_wav(&p, 100.013);
        let (wave, x) = (read(&p), decoded(&p));
        let block = *wave.block.read();
        assert!(block >= FINE_FROM && block.is_multiple_of(FINE), "{block}");
        assert_eq!(*wave.fine.read(), naive(&x, block / FINE));
        assert_eq!(*wave.peaks.read(), naive(&x, block));
        assert!((4096..4200).contains(&wave.peaks.read().len()));
        assert_eq!(wave.read_frames(), Some(x.len() as u64));
        // Just short of having one.
        saw_wav(&p, 87.0);
        let (wave, x) = (read(&p), decoded(&p));
        assert!(wave.fine.read().is_empty());
        assert_eq!(*wave.block.read(), x.len() / 4096);
        assert_eq!(*wave.peaks.read(), naive(&x, x.len() / 4096));
        let _ = std::fs::remove_file(&p);

        // A FLAC whose header states 100 s of its 420: halved twice.
        let p = p.with_extension("flac");
        let ok = std::process::Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", "aevalsrc='0.4*sin(2*PI*(0.02*t*t))':d=420:s=48000", "-c:a", "flac"])
            .arg(&p)
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            eprintln!("ffmpeg not found; skipping the rest");
            return;
        }
        let mut b = std::fs::read(&p).unwrap();
        let v = u64::from_be_bytes(b[18..26].try_into().unwrap());
        b[18..26].copy_from_slice(&((v & !((1u64 << 36) - 1)) | 4_800_000).to_be_bytes());
        std::fs::write(&p, b).unwrap();
        let (wave, x) = (read(&p), decoded(&p));
        assert_eq!(x.len(), 420 * 48000);
        let block = *wave.block.read();
        assert_eq!(block, 4_800_000 / 4096 / FINE * FINE * 4);
        assert_eq!(*wave.fine.read(), naive(&x, block / FINE));
        assert_eq!(*wave.peaks.read(), naive(&x, block));
        assert_eq!(wave.read_frames(), Some(x.len() as u64));
        let _ = std::fs::remove_file(p);
    }

    /// The loudness asked for is the mean of the squares of each block's
    /// samples, every channel alike, block for block with the peaks: in a
    /// long file (and for its finer peaks), a short one, a stereo one, and
    /// after a header that undercounts has halved the blocks. Not asked for,
    /// there is none, and the peaks are the same either way.
    #[test]
    fn loudness_is_the_mean_square_of_each_block() {
        crate::indexer::sweep_test_temp();
        let p = std::env::temp_dir().join(format!("totems-power-{}.wav", std::process::id()));
        let read = |p: &Path, power: bool| {
            let wave = if power { Wave::with_power() } else { Wave::new() };
            let (_tx, rx) = crossbeam_channel::unbounded();
            let repaint: Repaint = Arc::new(|| {});
            assert!(compute(p, &wave, &rx, &repaint));
            wave
        };
        let decoded = |p: &Path| {
            let (mut s, mut buf, mut x) = (Source::open(p).unwrap(), Vec::new(), Vec::new());
            while s.next(&mut buf).is_some() {
                x.extend_from_slice(&buf);
            }
            x
        };
        // `n` samples a block: frames times channels.
        let naive = |x: &[f32], n: usize| -> Vec<f32> {
            x.chunks(n).map(|c| (c.iter().map(|&v| v as f64 * v as f64).sum::<f64>() / c.len() as f64) as f32).collect()
        };
        let check = |p: &Path, ch: usize, what: &str| {
            let (wave, plain, x) = (read(p, true), read(p, false), decoded(p));
            let block = *wave.block.read();
            let same = |power: &[f32], peaks: usize, n: usize, what: &str| {
                let want = naive(&x, n);
                assert_eq!((power.len(), peaks), (want.len(), want.len()), "{what}: one for each block");
                for (i, (a, b)) in power.iter().zip(&want).enumerate() {
                    assert!((a - b).abs() <= 1e-5 * b.max(1e-3), "{what}, block {i}: {a} for {b}");
                }
            };
            let power = wave.power.read();
            same(&power, wave.peaks.read().len(), block * ch, what);
            if block >= FINE_FROM {
                same(&wave.fine_power.read(), wave.fine.read().len(), block / FINE * ch, &format!("{what}, finer"));
            } else {
                assert!(wave.fine_power.read().is_empty(), "{what}");
            }
            assert_eq!(*plain.peaks.read(), *wave.peaks.read(), "{what}: the peaks do not depend on it");
            assert_eq!(*plain.fine.read(), *wave.fine.read(), "{what}");
            assert!(plain.power.read().is_empty() && plain.fine_power.read().is_empty(), "{what}: none unless asked for");
            // The quietest block: a saw is never silent.
            (block, power.iter().fold(f32::MAX, |m, &v| m.min(v)))
        };
        saw_wav(&p, 100.013);
        let (block, least) = check(&p, 1, "long");
        assert!(block >= FINE_FROM && least > 0.06, "{block}, {least}");
        saw_wav(&p, 87.0);
        let (block, least) = check(&p, 1, "short");
        assert!(block < FINE_FROM && least > 0.06, "{block}, {least}");
        // The saw on the left and silence on the right: half as loud, since
        // every channel counts alike.
        saw_wav_of(&p, 20.0, 2);
        assert!(check(&p, 2, "stereo").1 > 0.03);
        let (mono, stereo) = (p.with_extension("mono.wav"), read(&p, true));
        saw_wav(&mono, 20.0);
        let (one, two) = (read(&mono, true), stereo.power.read());
        assert!((one.power.read()[7] - 2.0 * two[7]).abs() < 1e-6, "{} and {}", one.power.read()[7], two[7]);
        drop(two);
        let _ = std::fs::remove_file(&mono);
        let _ = std::fs::remove_file(&p);

        // A FLAC whose header states 100 s of its 420: halved twice.
        let p = p.with_extension("flac");
        let ok = std::process::Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", "aevalsrc='0.4*sin(2*PI*(0.02*t*t))':d=420:s=48000", "-c:a", "flac"])
            .arg(&p)
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            eprintln!("ffmpeg not found; skipping the rest");
            return;
        }
        let mut b = std::fs::read(&p).unwrap();
        let v = u64::from_be_bytes(b[18..26].try_into().unwrap());
        b[18..26].copy_from_slice(&((v & !((1u64 << 36) - 1)) | 4_800_000).to_be_bytes());
        std::fs::write(&p, b).unwrap();
        assert_eq!(check(&p, 1, "halved").0, 4_800_000 / 4096 / FINE * FINE * 4);
        let _ = std::fs::remove_file(p);
    }

    /// Without the finer peaks (`Want::fine` off, as the phone app asks) a
    /// long file has none, and its overview and loudness are what is in the
    /// file, block for block; a short file is the same either way.
    #[test]
    fn a_wave_holds_no_finer_peaks_where_none_are_wanted() {
        crate::indexer::sweep_test_temp();
        let p = std::env::temp_dir().join(format!("totems-nofine-{}.wav", std::process::id()));
        let read = |p: &Path, want: Want| {
            let wave = Wave::wanting(want);
            let (_tx, rx) = crossbeam_channel::unbounded();
            let repaint: Repaint = Arc::new(|| {});
            assert!(compute(p, &wave, &rx, &repaint));
            wave
        };
        let phone = Want { fine: false, power: true };
        saw_wav(&p, 100.013);
        let (mut s, mut buf, mut x) = (Source::open(&p).unwrap(), Vec::new(), Vec::new());
        while s.next(&mut buf).is_some() {
            x.extend_from_slice(&buf);
        }
        let (wave, desktop) = (read(&p, phone), read(&p, Want { fine: true, power: false }));
        let block = *wave.block.read();
        assert!(block >= FINE_FROM, "a long file: {block}");
        assert!(wave.fine.read().is_empty() && !desktop.fine.read().is_empty());
        assert_eq!(*wave.peaks.read(), x.chunks(block).map(min_max).collect::<Vec<_>>());
        assert_eq!(wave.power.read().len(), wave.peaks.read().len());
        for (i, (a, c)) in wave.power.read().iter().zip(x.chunks(block)).enumerate() {
            let want = (c.iter().map(|&v| v as f64 * v as f64).sum::<f64>() / c.len() as f64) as f32;
            assert!((a - want).abs() <= 1e-5 * want.max(1e-3), "block {i}: {a} for {want}");
        }
        assert_eq!(wave.read_frames(), Some(x.len() as u64));
        assert!((4096..4200).contains(&wave.peaks.read().len()), "{}", wave.peaks.read().len());
        // A short file: the same waves, wanted or not.
        saw_wav(&p, 20.0);
        let (a, b) = (read(&p, phone), read(&p, Want { fine: true, power: true }));
        assert!(a.fine.read().is_empty() && b.fine.read().is_empty());
        assert_eq!((&*a.peaks.read(), &*a.power.read()), (&*b.peaks.read(), &*b.power.read()));
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn sum_of_squares_matches_naive_and_stays_finite() {
        let x: Vec<f32> = (0..1000).map(|i| ((i * 7919) % 2001) as f32 / 1000.0 - 1.0).collect();
        for n in [0, 1, 15, 16, 17, 999, 1000] {
            let s = &x[..n];
            let naive: f64 = s.iter().map(|&v| v as f64 * v as f64).sum();
            assert!((sum_sq(s) - naive).abs() <= 1e-5 * naive.max(1.0), "{n}: {} for {naive}", sum_sq(s));
        }
        // What is no finite number counts as silence: in the tail, and in the lanes.
        assert_eq!(sum_sq(&[f32::NAN, 0.5, f32::INFINITY, -0.5, 1e30, f32::NEG_INFINITY]), 0.5);
        let mut y = vec![0.5f32; 40];
        (y[3], y[20], y[21], y[38]) = (f32::NAN, f32::INFINITY, -1e30, f32::NAN);
        assert_eq!(sum_sq(&y), 36.0 * 0.25);
        // A block's figure is finite whatever its lanes added up to.
        assert_eq!(mean_sq(sum_sq(&[1.5e19; 64]), 64), f32::MAX);
        assert_eq!(mean_sq(0.0, 0), 0.0);
        assert_eq!(mean_sq(2.0, 8), 0.25);
    }

    #[test]
    fn info_cache_is_capped_oldest_first() {
        let c = InfoCache::new(0, Arc::new(|| {}));
        let p = |i: usize| PathBuf::from(format!("/x/{i}.wav"));
        for i in 0..INFO_CAP + 10 {
            c.put(&p(i), (1, 1), &Info::default());
        }
        // Re-putting a known file neither duplicates nor reorders it.
        c.put(&p(INFO_CAP + 9), (1, 1), &Info::default());
        let s = c.state.lock();
        assert_eq!(s.done.len(), INFO_CAP);
        assert_eq!(s.order.len(), INFO_CAP);
        assert!(!s.done.contains_key(&p(9)));
        assert!(s.done.contains_key(&p(10)));
        assert!(s.done.contains_key(&p(INFO_CAP + 9)));
    }

    /// While a worker waits on a slow drive, the UI asking every frame must
    /// not queue the same file again: all the workers hung on it, and each
    /// one's failure doubled the time to the next try. (No worker threads
    /// here: the test takes the job and answers it.)
    #[test]
    fn a_file_being_probed_is_not_queued_again() {
        let c = InfoCache::new(0, Arc::new(|| {}));
        let p = Path::new("/slow/a.wav");
        for tries in 1..=3 {
            c.get(p, (1, 1));
            let (path, stamp) = c.state.lock().queue.pop_back().expect("asked for");
            for _ in 0..100 {
                c.get(p, (1, 1));
            }
            assert!(c.state.lock().queue.is_empty(), "queued again while a worker has it");
            c.state.lock().finish(path, stamp, None, true);
            assert_eq!(c.state.lock().failed[p].tries, tries);
            assert!(matches!(c.get(p, (1, 1)), Some(None)));
            assert!(c.state.lock().queue.is_empty(), "not before the next try is due");
            c.state.lock().failed.get_mut(p).unwrap().next = Instant::now();
        }
        // Rewritten meanwhile: the new stamp is asked for once it's free.
        c.get(p, (1, 1));
        let (path, stamp) = c.state.lock().queue.pop_back().unwrap();
        c.get(p, (2, 2));
        assert!(c.state.lock().queue.is_empty());
        c.state.lock().finish(path, stamp, Some(Info::default()), false);
        assert!(c.get(p, (2, 2)).is_none());
        assert_eq!(c.state.lock().queue.len(), 1);
    }

    /// B20: the peak count came from the header's frame count, so a FLAC
    /// claiming 16 frames gave block 16 and 360k peaks for 2 minutes (612 MB
    /// for 6 hours), all walked by the UI every frame. Needs ffmpeg.
    #[test]
    fn waveform_size_ignores_lying_frame_count() {
        let p = std::env::temp_dir().join(format!("totems-wave-lie-{}.flac", std::process::id()));
        let ok = std::process::Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", "sine=f=100:r=48000:d=120", "-ac", "1", "-c:a", "flac"])
            .arg(&p)
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            eprintln!("ffmpeg not found; skipping");
            return;
        }
        let mut b = std::fs::read(&p).unwrap(); // STREAMINFO total_samples: low 36 bits of bytes 18..26
        let mut v = u64::from_be_bytes(b[18..26].try_into().unwrap());
        v = (v & !((1u64 << 36) - 1)) | 16;
        b[18..26].copy_from_slice(&v.to_be_bytes());
        std::fs::write(&p, b).unwrap();
        let wave = Wave::new();
        let (_tx, rx) = crossbeam_channel::unbounded();
        let repaint: Repaint = Arc::new(|| {});
        assert!(compute(&p, &wave, &rx, &repaint));
        let peaks = wave.peaks.read();
        let block = *wave.block.read();
        assert!(peaks.len() <= MAX_PEAKS, "{} peaks for 2 min of audio (block {block})", peaks.len());
        // Still the whole file, at the published block size.
        assert_eq!(peaks.len(), (120 * 48000usize).div_ceil(block));
        assert_eq!(*wave.expected_blocks.read(), Some(peaks.len()));
        // ffmpeg's sine is at 1/8 scale; every whole block spans a period.
        assert!(peaks[..peaks.len() - 1].iter().all(|&(lo, hi)| lo < -0.12 && hi > 0.12));
        let _ = std::fs::remove_file(&p);
    }

    /// Close-up cost at three zooms: `TOTEMS_WAVE=file cargo test --release
    /// bench_wave_close_up -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_wave_close_up() {
        let p = PathBuf::from(std::env::var("TOTEMS_WAVE").expect("set TOTEMS_WAVE"));
        let _ = std::fs::read(&p);
        let frames = Source::open(&p).unwrap().info.frames.expect("frame count");
        let (_tx, rx) = crossbeam_channel::unbounded();
        // The least zoom that needs a close-up on a 1,900 point strip
        // (2.2 times), then 20 times and 1,000 times, from the middle.
        for zoom in [2.2f64, 20.0, 1000.0] {
            let from = frames / 2;
            let key = DetailKey { path: p.clone(), stamp: (0, 0), from, to: from + (frames as f64 / zoom) as u64, bins: 1900 };
            let t = std::time::Instant::now();
            let got = detail(&key, &rx).unwrap();
            println!("zoom {zoom:>6}: {:?} for {} frames, {} bins", t.elapsed(), key.to - key.from, got.len());
        }
    }

    /// Waveform cost vs plain decoding: `TOTEMS_WAVE=file cargo test
    /// --release bench_waveform -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_waveform() {
        let p = PathBuf::from(std::env::var("TOTEMS_WAVE").expect("set TOTEMS_WAVE"));
        let _ = std::fs::read(&p);
        let t = std::time::Instant::now();
        let mut s = Source::open(&p).unwrap();
        let mut buf = Vec::new();
        let (mut n, mut chans) = (0, 1);
        while let Some(ch) = s.next(&mut buf) {
            n += buf.len();
            chans = ch;
        }
        let decode = t.elapsed();
        let wave = Wave::new();
        let (_tx, rx) = crossbeam_channel::unbounded();
        let repaint: Repaint = Arc::new(|| {});
        let t = std::time::Instant::now();
        assert!(compute(&p, &wave, &rx, &repaint));
        println!("decode only {decode:?} ({n} samples); waveform {:?}, {} peaks, {} fine", t.elapsed(), wave.peaks.read().len(), wave.fine.read().len());
        // With the loudness and without, turn about: the least of five each.
        let (mut plain, mut loud) = (f64::MAX, f64::MAX);
        for _ in 0..5 {
            for (wave, best) in [(Wave::new(), &mut plain), (Wave::with_power(), &mut loud)] {
                let t = std::time::Instant::now();
                assert!(compute(&p, &wave, &rx, &repaint));
                *best = best.min(t.elapsed().as_secs_f64() * 1e3);
            }
        }
        println!("least of 5: waveform {plain:.1} ms, with loudness {loud:.1} ms (+{:.1} ms)", loud - plain);
        // As the phone app asks: the loudness, no finer peaks.
        let mut phone = f64::MAX;
        for _ in 0..5 {
            let wave = Wave::wanting(Want { fine: false, power: true });
            let t = std::time::Instant::now();
            assert!(compute(&p, &wave, &rx, &repaint));
            phone = phone.min(t.elapsed().as_secs_f64() * 1e3);
        }
        println!("least of 5: loudness and no finer peaks {phone:.1} ms; the finer peaks are {} KB", wave.fine.read().len() * 8 / 1024);
        // The two passes alone, over as many samples in pieces the size the
        // blocks cut this file's packets to: the least of five each.
        let block = *wave.block.read();
        let piece = block / if block >= FINE_FROM { FINE } else { 1 } * chans;
        let seg: Vec<f32> = (0..piece).map(|i| ((i * 7919) % 2001) as f32 / 1000.0 - 1.0).collect();
        let time = |f: &dyn Fn(&[f32]) -> f64| {
            (0..5)
                .map(|_| {
                    let t = std::time::Instant::now();
                    let mut acc = 0f64;
                    for _ in 0..n / piece {
                        acc += f(std::hint::black_box(&seg));
                    }
                    std::hint::black_box(acc);
                    t.elapsed().as_secs_f64() * 1e3
                })
                .fold(f64::MAX, f64::min)
        };
        let (peaks, squares) = (time(&|x| min_max(x).1 as f64), time(&|x| sum_sq(x)));
        println!("alone, {n} samples in pieces of {piece}: min_max {peaks:.1} ms, sum_sq {squares:.1} ms");
    }

    #[test]
    fn min_max_matches_naive() {
        let x: Vec<f32> = (0..1000).map(|i| ((i * 7919) % 2001) as f32 / 1000.0 - 1.0).collect();
        for n in [0, 1, 15, 16, 17, 999, 1000] {
            let s = &x[..n];
            let naive = s.iter().fold((0f32, 0f32), |(l, h), &v| (l.min(v), h.max(v)));
            assert_eq!(min_max(s), naive, "{n}");
        }
        assert_eq!(min_max(&[f32::NAN, 0.5, -0.25]), (-0.25, 0.5));
    }

    fn saw_wav(path: &Path, secs: f64) {
        saw_wav_of(path, secs, 1);
    }

    /// The saw in the first channel, silence in the others.
    fn saw_wav_of(path: &Path, secs: f64, ch: u16) {
        let n = (48000.0 * secs) as usize;
        let data = (n * 2 * ch as usize) as u32;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        for v in [1u16, ch] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(&48000u32.to_le_bytes());
        b.extend_from_slice(&(96000 * ch as u32).to_le_bytes());
        for v in [2 * ch, 16] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data.to_le_bytes());
        for i in 0..n {
            b.extend_from_slice(&(((i % 100) as i16 - 50) * 300).to_le_bytes());
            b.extend(std::iter::repeat_n(0u8, 2 * (ch as usize - 1)));
        }
        std::fs::write(path, b).unwrap();
    }

    fn wait_done(w: &Wave, secs: u64) -> bool {
        let t = std::time::Instant::now();
        while !w.done.load(Ordering::Acquire) && t.elapsed() < std::time::Duration::from_secs(secs) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        w.done.load(Ordering::Acquire)
    }

    fn fresh() -> Arc<Wave> {
        Arc::new(Wave::new())
    }

    /// B33: a waveform request skipped by "latest wins" stayed cached,
    /// empty and never computed: going back to that file showed nothing.
    #[test]
    fn skipped_waveform_requests_are_computed_later() {
        let d = std::env::temp_dir().join(format!("totems-waves-skip-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let (a, b, c) = (d.join("a.wav"), d.join("b.wav"), d.join("c.wav"));
        saw_wav(&a, 600.0);
        saw_wav(&b, 1.0);
        saw_wav(&c, 1.0);
        let waves = Waves::new(Arc::new(|| {}));
        let wa = waves.get(&a, (1, 1));
        while wa.expected_blocks.read().is_none() {
            std::thread::yield_now();
        }
        let wc = fresh();
        {
            // What get(B) then get(C) do; holding the lock pins the worker
            // inside A's cancel check, so both land in one drain.
            let mut cache = waves.cache.lock();
            let wb = fresh();
            cache.push_back((b.clone(), (1, 1), wb.clone()));
            waves.tx.send((b.clone(), wb)).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(20));
            cache.push_back((c.clone(), (1, 1), wc.clone()));
            waves.tx.send((c.clone(), wc.clone())).unwrap();
        }
        assert!(wait_done(&wc, 5));
        let t = std::time::Instant::now();
        let mut done = false;
        while !done && t.elapsed() < std::time::Duration::from_secs(3) {
            done = waves.get(&b, (1, 1)).done.load(Ordering::Acquire);
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
        // The worker may still hold A (55 MB) open for a moment.
        drop(waves);
        for _ in 0..100 {
            if std::fs::remove_dir_all(&d).is_ok() || !d.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(done, "B's waveform never computed");
    }

    /// B34: a file rewritten in place (new size/mtime in the index) kept its
    /// old waveform and Length.
    #[test]
    fn rewritten_file_gets_new_waveform_and_length() {
        let d = std::env::temp_dir().join(format!("totems-stale-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let a = d.join("render.wav");
        saw_wav(&a, 1.0);
        let waves = Waves::new(Arc::new(|| {}));
        let w1 = waves.get(&a, (96044, 1));
        assert!(wait_done(&w1, 3));
        let infos = InfoCache::new(1, Arc::new(|| {}));
        let probe = |stamp: Stamp| {
            let t = std::time::Instant::now();
            loop {
                if let Some(i) = infos.get(&a, stamp) {
                    return i.and_then(|i| i.duration);
                }
                assert!(t.elapsed() < std::time::Duration::from_secs(3));
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        assert_eq!(probe((96044, 1)), Some(1.0));
        saw_wav(&a, 4.0);
        let w2 = waves.get(&a, (384044, 2));
        assert!(wait_done(&w2, 3));
        let (n1, n2) = (w1.peaks.read().len(), w2.peaks.read().len());
        let after = probe((384044, 2));
        let _ = std::fs::remove_dir_all(d);
        assert_ne!(n2, n1, "old waveform served for a rewritten file");
        assert_eq!(after, Some(4.0), "Length column keeps the old duration");
    }
}

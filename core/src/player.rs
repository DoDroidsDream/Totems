//! Low-latency preview engine.
//!
//! A decoder thread streams PCM into a lock-free ring buffer that the audio
//! callback drains. Switching sounds never waits on a handshake: the decoder
//! appends new audio right after the old and posts a marker saying where the
//! new sound begins. The callback fades the old sound out over ~5 ms, skips
//! to the marker and starts the new sound on the very next sample, so the
//! time from keypress to sound is one audio buffer.

use crate::decode::{Info, Source};
use crate::dsp::{Resampler, map_channels};
use crate::tap::Tap;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use parking_lot::Mutex;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::*};
use std::time::Duration;

#[derive(Clone, Copy, Debug)]
enum Marker {
    /// New sound `generation` starts once `at` samples have been consumed.
    Start { generation: u64, at: u64, base: f64, fade_in: bool },
    /// Sound `generation` ends once `at` samples have been consumed.
    End { generation: u64, at: u64 },
    /// Looping: sound `generation` starts its next pass once `at` samples
    /// have been consumed. No fade, no switch: only the position display
    /// goes back to `base`, and from then on wraps every `period` seconds.
    Wrap { generation: u64, at: u64, base: f64, period: f64 },
}

/// Loop crossfade length in seconds (equal-power), when it's switched on.
pub const LOOP_XFADE: f64 = 0.010;

/// State published by the audio callback for the UI.
#[derive(Default)]
pub struct Shared {
    pub cur_gen: AtomicU64,
    pub frames_out: AtomicU64,
    pub base_bits: AtomicU64,
    pub finished_gen: AtomicU64,
    /// Latest generation the decoder has queued at least `SHOWN_AFTER` of
    /// audio for. Set by the decoder thread, read by the UI only (the
    /// callback never touches it).
    pub fed_gen: AtomicU64,
    pub paused: AtomicBool,
    pub dead: AtomicBool,
    /// Which output stream is current; an error from an older one (its
    /// callback can still fire after it was replaced) is ignored.
    pub stream_id: AtomicU64,
    /// Samples the callback has consumed (played or skipped) from the ring,
    /// published once per callback: the decoder counts as queued only the
    /// audio after the latest Start that hasn't been consumed yet.
    pub popped: AtomicU64,
    pub error: Mutex<Option<(u64, String)>>,
    pub info: Mutex<Option<(u64, Info)>>,
    /// Output volume as linear gain (f32 bits).
    pub volume: Volume,
    /// Soft-clip (true) or hard-clip (false) when boosting above 0 dB.
    pub soft_clip: AtomicBool,
    /// Loop the sound (or the range being auditioned). Read by the decoder
    /// when it reaches the end of a pass.
    pub looping: AtomicBool,
    /// Crossfade each loop join over `LOOP_XFADE`; off, the loop is
    /// sample-exact.
    pub loop_xfade: AtomicBool,
    /// While looping, the position display wraps every this many seconds
    /// (f64 bits; 0: no wrap). Set by the callback at a `Wrap` marker.
    pub period_bits: AtomicU64,
    /// What the spectrum analyser listens to (off unless it's shown).
    pub tap: Tap,
}

pub struct Volume(AtomicU32);

impl Default for Volume {
    fn default() -> Self {
        Self(AtomicU32::new(1f32.to_bits()))
    }
}

impl Volume {
    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Relaxed))
    }
    pub fn set(&self, g: f32) {
        self.0.store(g.to_bits(), Relaxed)
    }
}

/// Lowest slider position; treated as silence (-inf dB).
pub const MIN_DB: f32 = -60.0;
/// [Liam] +24 dB, for quiet files (soft or hard clip keeps it under full
/// scale).
pub const MAX_DB: f32 = 24.0;

/// Volume changes glide toward the target with this time constant: long
/// enough that a dragged fader (a new value every frame) flows instead of
/// stepping, short enough to feel immediate.
const VOL_GLIDE: f32 = 0.03;

fn vol_coef(rate: u32) -> f32 {
    1.0 - (-1.0 / (rate as f32 * VOL_GLIDE)).exp()
}

pub fn db_to_gain(db: f32) -> f32 {
    if db.is_nan() {
        return 1.0; // a NaN gain would stick in the callback's glide
    }
    let db = db.min(MAX_DB);
    if db <= MIN_DB { 0.0 } else if db == 0.0 { 1.0 } else { 10f32.powf(db / 20.0) }
}

/// Soft knee starting at -1 dBFS: identical to the input below the knee,
/// smooth (C1-continuous) above it, and never exceeding full scale.
#[inline]
pub fn soft_clip(x: f32) -> f32 {
    const T: f32 = 0.891_250_9; // -1 dBFS
    let a = x.abs();
    if a <= T {
        x
    } else {
        (T + (1.0 - T) * ((a - T) / (1.0 - T)).tanh()).copysign(x)
    }
}

enum Cmd {
    /// Play `path` from `start`; with `end`, stop there (with a short fade).
    Load { path: PathBuf, generation: u64, start: f64, end: Option<f64> },
    /// With `keep_range`, a seek inside the range being auditioned keeps
    /// its end and loop start; otherwise seeking leaves range playback.
    Seek { generation: u64, secs: f64, keep_range: bool },
    Stop { generation: u64 },
    Output(Box<Output>),
}

struct Output {
    data: rtrb::Producer<f32>,
    markers: rtrb::Producer<Marker>,
    rate: u32,
    ch: usize,
}

pub struct Player {
    stream: Option<cpal::Stream>,
    tx: Sender<Cmd>,
    pub shared: Arc<Shared>,
    pub out_rate: u32,
    /// The channel count of the output that is open.
    out_ch: usize,
    next_gen: u64,
    /// Generation the UI last requested, with the file and its duration.
    pub current: Option<Current>,
    pub device_error: Option<String>,
    reopened_at: Option<std::time::Instant>,
    /// The chosen output device (`OutDevice::id`); None: the system default,
    /// followed when it changes.
    device: Option<String>,
    /// The device being opened on a thread of its own at start-up.
    opening: Option<Receiver<Opened>>,
    /// The chosen device couldn't be opened (unplugged): playing through the
    /// system default until it's back.
    pub on_fallback: bool,
    /// At rest (`rest_output`, or from the start: `start_resting`) and not
    /// woken since. Nothing is opened then, by `poll` or by a play, and an
    /// output that is missing counts as there (`has_output`): the wake opens
    /// what is needed.
    resting: bool,
}

type Opened = Result<(cpal::Stream, Output, bool), String>;

/// An output device, as listed in Playback › Output and saved in the config.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct OutDevice {
    /// cpal's id ("wasapi:{0.0.0...}"): the same from run to run.
    pub id: String,
    pub name: String,
}

/// The connected output devices, by name. Asks the OS (a few ms): call it
/// when the menu opens, not per frame.
pub fn output_devices() -> Vec<OutDevice> {
    let Ok(devices) = cpal::default_host().devices() else { return Vec::new() };
    let mut v: Vec<OutDevice> = devices
        .filter(|d| d.supports_output())
        .filter_map(|d| Some(OutDevice { id: d.id().ok()?.to_string(), name: d.description().ok()?.name().to_string() }))
        .collect();
    v.sort_by_cached_key(|d| natural_key(&d.name));
    v
}

/// Sort key that puts "Analog (3+4)" before "Analog (11+12)": lower case,
/// with every run of digits padded to the same width.
fn natural_key(name: &str) -> String {
    let mut key = String::new();
    let mut digits = String::new();
    for c in name.to_lowercase().chars().chain(std::iter::once('\0')) {
        if c.is_ascii_digit() {
            digits.push(c);
            continue;
        }
        if !digits.is_empty() {
            key.push_str(&format!("{digits:0>8}"));
            digits.clear();
        }
        key.push(c);
    }
    key
}

#[cfg(test)]
#[test]
fn devices_sort_by_number_not_by_digit() {
    let mut v = vec!["Analog (11+12)", "analog (3+4)", "ADAT (1+2)", "Speakers"];
    v.sort_by_cached_key(|n| natural_key(n));
    assert_eq!(v, ["ADAT (1+2)", "analog (3+4)", "Analog (11+12)", "Speakers"]);
}

#[derive(Clone)]
pub struct Current {
    pub generation: u64,
    pub path: PathBuf,
    pub requested_pos: f64,
    /// Generation of the Load that opened this file (seeks keep it).
    pub load_gen: u64,
    /// Range end in seconds while auditioning a selection (a seek clears it).
    pub end: Option<f64>,
    /// Range start (where a loop goes back to) while auditioning a selection.
    pub range_start: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Idle,
    Playing,
    Paused,
    Ended,
}

impl Player {
    /// `device`: an `OutDevice::id` to play through, or None for the system
    /// default.
    ///
    /// It opens on a thread of its own (20-50 ms), so the first frame needn't
    /// wait for it. `poll` takes it in; a sound asked for sooner waits for it
    /// (`ensure_output`).
    pub fn start(repaint: Arc<dyn Fn() + Send + Sync>, device: Option<String>) -> Player {
        Self::start_with(repaint, device, false)
    }

    /// As `start`, at rest from the first moment: no output is opened until
    /// the first `wake_output`. For the phone app. A started audio unit
    /// takes the app's audio session, and with it stops the music of
    /// whatever app was playing: only opening Totems did that. And an output
    /// opened before the session is the app's is built for whatever shape
    /// another app has the route in (a headset in a call: 16 kHz mono), and
    /// kept. Until the first wake it is as after `rest_output`: a sound
    /// asked for says Playing with a still playhead, and nothing is opened.
    pub fn start_resting(repaint: Arc<dyn Fn() + Send + Sync>, device: Option<String>) -> Player {
        Self::start_with(repaint, device, true)
    }

    fn start_with(repaint: Arc<dyn Fn() + Send + Sync>, device: Option<String>, resting: bool) -> Player {
        let (tx, rx) = crossbeam_channel::unbounded();
        let shared = Arc::new(Shared::default());
        {
            let (shared, repaint) = (shared.clone(), repaint.clone());
            std::thread::Builder::new()
                .name("decoder".into())
                .spawn(move || decoder_thread(rx, shared, repaint))
                .expect("spawn decoder");
        }
        let opening = (!resting).then(|| {
            shared.stream_id.fetch_add(1, SeqCst);
            let (otx, opening) = crossbeam_channel::bounded(1);
            let (to_shared, want) = (shared.clone(), device.clone());
            std::thread::Builder::new()
                .name("open output".into())
                .spawn(move || {
                    let _ = otx.send(build_output(to_shared, want.as_deref()));
                    repaint();
                })
                .expect("spawn output opener");
            opening
        });
        Player {
            stream: None,
            tx,
            shared,
            out_rate: 48000,
            out_ch: 2,
            next_gen: 1,
            current: None,
            device_error: None,
            reopened_at: None,
            device,
            opening,
            on_fallback: false,
            resting,
        }
    }

    /// `start`, with the output open on return.
    #[cfg(any(test, feature = "test-support"))]
    pub fn new(repaint: Arc<dyn Fn() + Send + Sync>, device: Option<String>) -> Player {
        let mut p = Self::start(repaint, device);
        p.finish_opening();
        p
    }

    /// Wait for the output being opened at start-up, if it still is.
    pub fn finish_opening(&mut self) {
        if let Some(rx) = self.opening.take() {
            self.opened(rx.recv().unwrap_or_else(|_| Err("No audio output device".into())));
        }
    }

    fn open_output(&mut self) {
        self.finish_opening(); // never two at once
        self.stream = None;
        self.shared.stream_id.fetch_add(1, SeqCst);
        self.shared.dead.store(false, SeqCst);
        self.on_fallback = false;
        self.resting = false; // a new stream runs
        let got = build_output(self.shared.clone(), self.device.as_deref());
        self.opened(got);
    }

    fn opened(&mut self, got: Opened) {
        match got {
            Ok((stream, out, fallback)) => {
                (self.out_rate, self.out_ch) = (out.rate, out.ch);
                self.stream = Some(stream);
                self.device_error = None;
                self.on_fallback = fallback;
                let _ = self.tx.send(Cmd::Output(Box::new(out)));
            }
            Err(e) => self.device_error = Some(e),
        }
    }

    /// Play through `device` (an `OutDevice::id`), or the system default
    /// (None). A sound that's playing carries on from the same spot. Also
    /// the way back to a chosen device that was missing and has returned.
    pub fn set_device(&mut self, device: Option<String>) {
        self.finish_opening();
        if self.device == device && !self.on_fallback && self.stream.is_some() {
            return;
        }
        self.device = device;
        self.reopened_at = Some(std::time::Instant::now());
        self.reopen();
    }

    /// Open the output again and carry on from the same spot.
    fn reopen(&mut self) {
        let state = self.state();
        let resume = matches!(state, State::Playing | State::Paused).then(|| self.current.clone()).flatten();
        let pos = self.position();
        self.open_output();
        if let Some(c) = resume
            && self.stream.is_some()
        {
            self.resume(c, pos, state == State::Paused);
        }
    }

    /// Play `c` again from `pos`, as it was: a selection being auditioned
    /// keeps its end and the start its loop goes back to.
    fn resume(&mut self, c: Current, pos: f64, paused: bool) {
        match (c.range_start, c.end.filter(|e| *e > pos)) {
            // Loaded as the selection, then moved to `pos` inside it: a
            // Load at `pos` would make `pos` the loop start.
            (Some(a), Some(b)) => {
                self.play_range(c.path, a, Some(b));
                if pos > a {
                    self.seek_in_range(pos);
                }
            }
            (_, end) => self.play_range(c.path, pos, end),
        }
        // Paused stays paused, ready to go on from the same spot.
        self.shared.paused.store(paused, SeqCst);
    }

    /// Call once per UI frame. If the output stream died (the device was
    /// unplugged, the driver reset, or the system default changed while we
    /// follow it), open the output again and carry on from the same spot,
    /// rather than showing ▶ with a frozen playhead forever. A chosen device
    /// that's gone falls back to the system default.
    pub fn poll(&mut self) {
        if self.opening.as_ref().is_some_and(|rx| !rx.is_empty()) {
            self.finish_opening();
        }
        // Not while it rests: an open starts the output, which is what the
        // rest was to prevent. The wake opens a dead one.
        if self.stream.is_none() || self.resting || !self.shared.dead.load(SeqCst) {
            return;
        }
        // A device that keeps failing is retried once a second, not per frame.
        if self.reopened_at.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
            return;
        }
        self.reopened_at = Some(std::time::Instant::now());
        self.reopen();
    }

    /// Start the output again: after a rest, or if the system stopped it
    /// without a word. An iPhone does: when another app takes the audio session whole (an
    /// interruption: a dictation keyboard, a call), cpal stops the audio
    /// unit, and starts it again only if the system later says the
    /// interruption has ended and playback may resume. When that never comes
    /// the stream is alive and silent: a sound asked for says Playing with a
    /// still playhead. The phone app calls this before it plays, resumes or
    /// seeks after an interruption, once its audio session is active again
    /// (a unit can't start in an inactive one).
    ///
    /// **At rest** it also opens what is needed, since nothing else does
    /// then: an output if there is none (`start_resting`), a new one if the
    /// held one died, or if one opened now would have another rate or
    /// channel count (the route changed while it rested, and a change of
    /// route is no dead stream on an iPhone). That blocks for the open (20
    /// to 50 ms on Windows), and the sound that was asked for, or paused,
    /// goes on from its spot. Err: no output could be opened, or the stream
    /// would not start. The player then stays at rest, so that the next wake
    /// tries again and no play opens anything meanwhile; `device_error` has
    /// the reason for an open that failed.
    ///
    /// Awake, a running output is left as it is, and with no output there is
    /// nothing to wake: the next play opens one, and an open starts its own.
    ///
    /// An output still being opened at start-up is waited for, as a play
    /// waits for it.
    pub fn wake_output(&mut self) -> Result<(), String> {
        self.finish_opening();
        if self.resting && self.stale() {
            self.reopened_at = Some(std::time::Instant::now());
            self.reopen();
            if self.stream.is_none() {
                self.resting = true;
                return Err(self.device_error.clone().unwrap_or_else(|| "No audio output device".into()));
            }
            return Ok(());
        }
        if let Some(stream) = &self.stream {
            stream.play().map_err(|e| e.to_string())?;
        }
        self.resting = false;
        Ok(())
    }

    /// The output held is not the one an open would give now: there is none,
    /// it died, or the device's rate or channel count is another.
    fn stale(&self) -> bool {
        self.stream.is_none()
            || self.shared.dead.load(SeqCst)
            || format_now(self.device.as_deref()).is_some_and(|f| f != (self.out_rate, self.out_ch))
    }

    /// Stop the output while nothing plays, so that the system has its audio
    /// back. On an iPhone a running audio unit holds the app's audio session,
    /// playing or silent, and another app that wants the microphone waits for
    /// it: a dictation keyboard listened 1.03 to 1.30 s after it was asked
    /// with Totems' session active, 0.20 to 0.23 s without (the phone app's
    /// log against Liam's recordings, 2026-12-26). The phone app calls this
    /// when nothing has played for a few seconds, and then lets its session
    /// go. The desktop never does: its stream runs from start to exit, so
    /// that a sound starts with no wait.
    ///
    /// The stream is kept, and `wake_output` starts it again. Until then it
    /// plays nothing, and the player opens and starts nothing by itself,
    /// neither in `poll` nor for a sound that is asked for (an open starts a
    /// unit, and on a phone the session is not the app's then): such a sound
    /// says Playing with a still playhead, also when the output has died or
    /// there is none. So the caller wakes it before it asks for sound, or
    /// right after, once its session is active.
    ///
    /// Err, and nothing is rested, while a sound is playing or about to.
    /// With no output the player is at rest all the same.
    pub fn rest_output(&mut self) -> Result<(), String> {
        self.finish_opening();
        if self.state() == State::Playing {
            return Err("A sound is playing".into());
        }
        if let Some(stream) = &self.stream {
            stream.pause().map_err(|e| e.to_string())?;
        }
        self.resting = true;
        Ok(())
    }

    fn ensure_output(&mut self) {
        self.finish_opening();
        // At rest nothing is opened: the wake does that.
        if self.resting {
            return;
        }
        // Opening a device blocks for tens of ms: one that keeps failing (or
        // none at all) is retried at most once a second, not per key press.
        if (self.stream.is_none() || self.shared.dead.load(SeqCst))
            && !self.reopened_at.is_some_and(|t| t.elapsed() < Duration::from_secs(1))
        {
            self.reopened_at = Some(std::time::Instant::now());
            self.open_output();
        }
    }

    fn next_generation(&mut self) -> u64 {
        self.next_gen += 1;
        self.next_gen
    }

    pub fn play(&mut self, path: PathBuf, start: f64) {
        self.play_range(path, start, None);
    }

    /// Play from `start`, stopping at `end` if given (auditioning a selection).
    pub fn play_range(&mut self, path: PathBuf, start: f64, end: Option<f64>) {
        self.ensure_output();
        let generation = self.next_generation();
        self.shared.paused.store(false, SeqCst);
        self.current = Some(Current { generation, path: path.clone(), requested_pos: start, load_gen: generation, end, range_start: end.map(|_| start) });
        self.tell(Cmd::Load { path, generation, start, end });
    }

    /// Send the decoder `cmd`, unless the player is at rest with no output.
    /// The decoder has nowhere to put a sound then: it would call a Load an
    /// error, and would take a Seek for one in the last file it was given,
    /// which may have failed. The wake opens an output and plays `current`
    /// from where it stands.
    fn tell(&self, cmd: Cmd) {
        if !self.resting || self.stream.is_some() {
            let _ = self.tx.send(cmd);
        }
    }

    pub fn seek(&mut self, secs: f64) {
        let Some(cur) = self.current.clone() else { return };
        let secs = secs.max(0.0);
        if self.state() == State::Ended || self.state() == State::Idle {
            self.play(cur.path, secs);
            return;
        }
        let generation = self.next_generation();
        self.current = Some(Current { generation, path: cur.path, requested_pos: secs, load_gen: cur.load_gen, end: None, range_start: None });
        self.tell(Cmd::Seek { generation, secs, keep_range: false });
    }

    /// Play the range `a..b` of `path` from `at` (clicking inside a waveform
    /// selection): it still stops, or loops back to `a`, at `b`. While that
    /// range is already playing or paused, this is a plain seek within it
    /// (paused stays paused).
    pub fn play_range_from(&mut self, path: PathBuf, a: f64, b: f64, at: f64) {
        let at = at.clamp(a.max(0.0), b);
        let same = self.current.as_ref().is_some_and(|c| c.path == path && c.end == Some(b) && c.range_start == Some(a))
            && matches!(self.state(), State::Playing | State::Paused);
        if !same {
            self.play_range(path, a, Some(b));
            if at <= a {
                return;
            }
        }
        self.seek_in_range(at);
    }

    /// Move to `at` inside the range being played, keeping its end and its
    /// loop start.
    fn seek_in_range(&mut self, at: f64) {
        let Some(cur) = self.current.clone() else { return };
        let generation = self.next_generation();
        self.current = Some(Current { generation, requested_pos: at, ..cur });
        self.tell(Cmd::Seek { generation, secs: at, keep_range: true });
    }

    pub fn stop(&mut self) {
        let generation = self.next_generation();
        if let Some(c) = &mut self.current {
            c.generation = generation;
            c.requested_pos = 0.0;
        }
        self.shared.paused.store(false, SeqCst);
        self.tell(Cmd::Stop { generation });
        self.current = None;
    }

    /// Volume in dB; `MIN_DB` or below is silence.
    pub fn set_volume_db(&self, db: f32) {
        self.shared.volume.set(db_to_gain(db));
    }

    pub fn set_soft_clip(&self, soft: bool) {
        self.shared.soft_clip.store(soft, Relaxed);
    }

    /// Loop the sound (or the range): takes effect at the end of the pass
    /// being decoded, ~0.25 s ahead of what's heard.
    pub fn set_loop(&self, on: bool) {
        self.shared.looping.store(on, Relaxed);
    }

    pub fn set_loop_crossfade(&self, on: bool) {
        self.shared.loop_xfade.store(on, Relaxed);
    }

    pub fn toggle_pause(&mut self) {
        match self.state() {
            State::Playing => self.shared.paused.store(true, SeqCst),
            State::Paused => self.shared.paused.store(false, SeqCst),
            State::Ended => {
                if let Some(c) = self.current.clone() {
                    self.play(c.path, 0.0);
                }
            }
            State::Idle => {}
        }
    }

    pub fn state(&self) -> State {
        state_of(&self.shared, self.current.as_ref(), self.has_output())
    }

    /// At rest an output that is missing counts as there: the wake opens it,
    /// and until then a sound asked for is Playing with a still playhead.
    fn has_output(&self) -> bool {
        self.stream.is_some() || self.resting
    }

    /// A file was asked to play but its audio hasn't started yet (the
    /// decoder is opening it and has queued no audio yet, or the callback
    /// hasn't reached its Start marker). `state()` already says Playing; displays wait for this to
    /// clear so a file that ends or fails at once never flashes ▶.
    pub fn loading(&self) -> bool {
        loading_of(&self.shared, self.current.as_ref(), self.has_output())
    }

    /// The current sound is over and not one sample of it was heard: an
    /// empty file ends without an error.
    pub fn played_nothing(&self) -> bool {
        self.state() == State::Ended && self.shared.frames_out.load(Acquire) == 0
    }

    /// Current playback position in seconds.
    pub fn position(&self) -> f64 {
        let Some(c) = &self.current else { return 0.0 };
        if self.shared.cur_gen.load(Acquire) != c.generation {
            return c.requested_pos;
        }
        let base = f64::from_bits(self.shared.base_bits.load(Acquire));
        let t = self.shared.frames_out.load(Acquire) as f64 / self.out_rate as f64;
        base + wrap_time(t, f64::from_bits(self.shared.period_bits.load(Acquire)))
    }

    /// Seconds until the current sound (or range) ends, if its length is
    /// known. The UI wakes itself then: the audio callback never asks for a
    /// repaint (that takes egui's context lock and posts a window message).
    pub fn time_left(&self) -> Option<f64> {
        let end = self.current.as_ref()?.end.or(self.info()?.duration)?;
        Some(time_left(self.position(), end))
    }

    /// What the current file is. After a seek the decoder takes a moment to
    /// say so again: until then what it said before, of the same file, or the
    /// times blink out at every seek.
    pub fn info(&self) -> Option<Info> {
        let c = self.current.as_ref()?;
        let g = self.shared.info.lock();
        g.as_ref().filter(|(generation, _)| (c.load_gen..=c.generation).contains(generation)).map(|(_, i)| i.clone())
    }

    /// The current file turned out to hold `frames` frames, not what its
    /// header says: the times shown and `time_left` go by that.
    pub fn correct_length(&self, frames: u64) {
        let Some(c) = &self.current else { return };
        let mut g = self.shared.info.lock();
        if let Some((_, i)) = g.as_mut().filter(|(generation, i)| *generation == c.generation && i.rate > 0)
            && i.frames != Some(frames)
        {
            (i.frames, i.duration) = (Some(frames), Some(frames as f64 / i.rate as f64));
        }
    }

    pub fn error(&self) -> Option<String> {
        let c = self.current.as_ref()?;
        let g = self.shared.error.lock();
        g.as_ref().filter(|(generation, _)| *generation == c.generation).map(|(_, e)| e.clone())
    }
}

/// Seconds into the current pass, `t` seconds after the last loop join
/// (the passes after it are `period` long; 0: not looping).
fn wrap_time(t: f64, period: f64) -> f64 {
    if period > 0.0 { t % period } else { t }
}

fn time_left(pos: f64, end: f64) -> f64 {
    (end - pos).max(0.0)
}

#[cfg(test)]
#[test]
fn time_left_counts_down_to_zero() {
    assert_eq!(time_left(1.0, 3.5), 2.5);
    assert_eq!(time_left(4.0, 3.5), 0.0);
}

fn state_of(shared: &Shared, cur: Option<&Current>, has_output: bool) -> State {
    let Some(c) = cur else { return State::Idle };
    if !has_output {
        return State::Idle;
    }
    if shared.finished_gen.load(Acquire) == c.generation
        || shared.error.lock().as_ref().is_some_and(|(g, _)| *g == c.generation)
    {
        return State::Ended;
    }
    if shared.paused.load(Relaxed) { State::Paused } else { State::Playing }
}

/// A sound is shown as playing only once this much of it is queued: anything
/// shorter is over before the UI could show it, and would only flash ▶.
const SHOWN_AFTER: f64 = 0.1;

fn loading_of(shared: &Shared, cur: Option<&Current>, has_output: bool) -> bool {
    let Some(c) = cur else { return false };
    // The Start marker is queued before the file is even opened, so also
    // wait for real audio: an empty, broken or very short file never gets
    // enough.
    state_of(shared, cur, has_output) == State::Playing
        && (shared.cur_gen.load(Acquire) < c.load_gen || shared.fed_gen.load(Acquire) < c.load_gen)
}

// --------------------------------------------------------------- output

#[cfg(test)]
thread_local! {
    /// Set by a test: an open on this thread finds no device.
    static NO_DEVICE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Open `want` (an `OutDevice::id`), or the system default. A wanted device
/// that's missing or won't open falls back to the default: the `bool` says so.
fn build_output(shared: Arc<Shared>, want: Option<&str>) -> Result<(cpal::Stream, Output, bool), String> {
    #[cfg(test)]
    if NO_DEVICE.get() {
        return Err("No audio output device".into());
    }
    let host = cpal::default_host();
    let chosen = want.and_then(|w| w.parse::<cpal::DeviceId>().ok()).and_then(|id| host.device_by_id(&id));
    if let Some(device) = chosen
        && let Ok((stream, out)) = open_device(&shared, device)
    {
        return Ok((stream, out, false));
    }
    let device = host.default_output_device().ok_or("No audio output device")?;
    let (stream, out) = open_device(&shared, device)?;
    Ok((stream, out, want.is_some()))
}

/// The rate and channel count an output opened now would have (`want` as
/// for `build_output`). None: there is no device to ask.
fn format_now(want: Option<&str>) -> Option<(u32, usize)> {
    let host = cpal::default_host();
    let chosen = want.and_then(|w| w.parse::<cpal::DeviceId>().ok()).and_then(|id| host.device_by_id(&id));
    let config = chosen.or_else(|| host.default_output_device())?.default_output_config().ok()?;
    Some((config.sample_rate(), config.channels() as usize))
}

fn open_device(shared: &Arc<Shared>, device: cpal::Device) -> Result<(cpal::Stream, Output), String> {
    let supported = device.default_output_config().map_err(|e| e.to_string())?;
    let rate = supported.sample_rate();
    let ch = supported.channels() as usize;
    let fmt = supported.sample_format();
    // Small fixed buffer for low latency where the device allows it.
    let want = (rate / 100).next_power_of_two().clamp(256, 1024); // ~10 ms
    let buffer_size = match supported.buffer_size() {
        cpal::SupportedBufferSize::Range { min, max } if want >= *min && want <= *max => {
            cpal::BufferSize::Fixed(want)
        }
        _ => cpal::BufferSize::Default,
    };
    let cap = rate as usize * ch * 2;
    let make = |buffer_size| -> Result<(cpal::Stream, Output), String> {
        let (dp, dc) = rtrb::RingBuffer::new(cap);
        let (mp, mc) = rtrb::RingBuffer::new(256);
        let renderer = Renderer {
            data: dc,
            markers: mc,
            ch,
            gain: 0.0,
            step: 1.0 / (rate as f32 * 0.005),
            popped: 0,
            active: false,
            sounding: false,
            end_at: None,
            wrap_at: None,
            shared: shared.clone(),
            scratch: vec![0.0; scratch_len(rate, ch)],
            vol: shared.volume.get(),
            vol_coef: vol_coef(rate),
        };
        shared.popped.store(0, SeqCst); // a new ring: consumption starts over
        let config = cpal::StreamConfig { channels: ch as u16, sample_rate: rate, buffer_size };
        let stream = match fmt {
            cpal::SampleFormat::F32 => run::<f32>(&device, config, renderer, shared.clone()),
            cpal::SampleFormat::I16 => run::<i16>(&device, config, renderer, shared.clone()),
            cpal::SampleFormat::I32 => run::<i32>(&device, config, renderer, shared.clone()),
            cpal::SampleFormat::U16 => run::<u16>(&device, config, renderer, shared.clone()),
            cpal::SampleFormat::F64 => run::<f64>(&device, config, renderer, shared.clone()),
            cpal::SampleFormat::I24 => run::<cpal::I24>(&device, config, renderer, shared.clone()),
            f => Err(format!("Unsupported device format {f}")),
        }?;
        stream.play().map_err(|e| e.to_string())?;
        Ok((stream, Output { data: dp, markers: mp, rate, ch }))
    };
    match make(buffer_size) {
        Ok(v) => Ok(v),
        Err(_) if buffer_size != cpal::BufferSize::Default => make(cpal::BufferSize::Default),
        Err(e) => Err(e),
    }
}

/// Callback scratch size in samples: half a second, far above the 1024-frame
/// fixed buffer we ask for and any driver default period.
fn scratch_len(rate: u32, ch: usize) -> usize {
    (rate as usize / 2).max(4096) * ch
}

#[cfg(test)]
#[test]
fn scratch_covers_every_buffer_we_request() {
    for rate in [8000, 22050, 44100, 48000, 96000, 192000, 384000] {
        for ch in 1..=8 {
            assert!(scratch_len(rate, ch) >= 1024 * ch, "{rate} Hz x {ch}");
        }
    }
}

/// The stream `id` reported a fatal error: mark the output dead, unless a
/// newer stream has replaced it (then a second, needless restart would
/// follow).
fn stream_failed(shared: &Shared, id: u64) {
    if shared.stream_id.load(SeqCst) == id {
        shared.dead.store(true, SeqCst);
    }
}

#[cfg(test)]
#[test]
fn stale_stream_errors_are_ignored() {
    let shared = Shared::default();
    shared.stream_id.store(5, SeqCst);
    stream_failed(&shared, 4);
    assert!(!shared.dead.load(SeqCst), "an old stream's error killed the new one");
    stream_failed(&shared, 5);
    assert!(shared.dead.load(SeqCst));
}

/// cpal's words for a change of route on an iPhone (0.18.2,
/// `host/coreaudio/ios/session_event_manager.rs`).
const ROUTE_CHANGED: &str = "Audio route changed";

/// Whether a stream error means the output is gone and has to be opened
/// again. A late buffer and a refused real-time priority never do.
///
/// Nor does a change of route on an iPhone. cpal reports one as an error
/// (`StreamInvalidated`, [`ROUTE_CHANGED`]) although the audio unit plays on
/// and the system has already moved it: another app took the microphone (a
/// dictation keyboard, which turns our sound down while it listens), or the
/// session's settings changed. Opening the output again there cuts the sound,
/// loads it again, and asks the session for its buffer size once more under
/// the app that caused the change. The same kind with other words (the media
/// services were reset) is a stream that is gone.
fn fatal(kind: cpal::ErrorKind, message: Option<&str>, iphone: bool) -> bool {
    use cpal::ErrorKind::*;
    match kind {
        Xrun | RealtimeDenied => false,
        StreamInvalidated if iphone && message == Some(ROUTE_CHANGED) => false,
        _ => true,
    }
}

#[cfg(test)]
#[test]
fn a_change_of_route_on_an_iphone_leaves_the_output_alone() {
    use cpal::ErrorKind::*;
    // The dictation case: the unit plays on, so nothing is opened again.
    assert!(!fatal(StreamInvalidated, Some("Audio route changed"), true));
    // The same kind where the stream is gone: a reset on the phone, and any
    // invalidated stream elsewhere (a device pulled out under WASAPI).
    assert!(fatal(StreamInvalidated, Some("Audio media services were reset"), true));
    assert!(fatal(StreamInvalidated, None, true));
    assert!(fatal(StreamInvalidated, Some("Audio route changed"), false));
    assert!(fatal(StreamInvalidated, None, false));
    for iphone in [false, true] {
        // The old device went away (headphones pulled): opened again, as before.
        assert!(fatal(DeviceChanged, Some("Audio route changed"), iphone));
        assert!(fatal(DeviceNotAvailable, Some("Audio media services were lost"), iphone));
        assert!(fatal(DeviceNotAvailable, None, iphone));
        assert!(!fatal(Xrun, None, iphone));
        assert!(!fatal(RealtimeDenied, None, iphone));
    }
}

/// `fatal` tells a change of route from a reset by cpal's own words. With
/// another cpal, read `src/host/coreaudio/ios/session_event_manager.rs`
/// again (`route_change_error`): the kind and the words for
/// `CategoryChange`, `Override` and `RouteConfigurationChange`, and that the
/// unit is still left running. Then change the version here.
#[cfg(test)]
#[test]
fn the_route_change_rule_was_read_in_this_cpal() {
    let lock = include_str!("../../Cargo.lock");
    let mut lines = lock.lines().map(str::trim);
    let version = lines.by_ref().find(|l| *l == r#"name = "cpal""#).and_then(|_| lines.next());
    assert_eq!(version, Some(r#"version = "0.18.2""#), "cpal changed: see this test's note");
}

fn run<T: SizedSample + FromSample<f32> + Send + 'static>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut r: Renderer,
    shared: Arc<Shared>,
) -> Result<cpal::Stream, String> {
    let id = shared.stream_id.load(SeqCst);
    device
        .build_output_stream(
            config,
            move |out: &mut [T], _| {
                // Preallocated for 0.5 s; growing (an allocation on the
                // real-time thread) is only a fallback for odd drivers.
                if r.scratch.len() < out.len() {
                    r.scratch.resize(out.len(), 0.0);
                }
                let mut buf = std::mem::take(&mut r.scratch);
                r.render(&mut buf[..out.len()]);
                for (o, s) in out.iter_mut().zip(&buf) {
                    *o = T::from_sample(*s);
                }
                r.scratch = buf;
            },
            move |e: cpal::Error| {
                if fatal(e.kind(), e.message(), cfg!(target_os = "ios")) {
                    stream_failed(&shared, id);
                }
            },
            None,
        )
        .map_err(|e| e.to_string())
}

struct Renderer {
    data: rtrb::Consumer<f32>,
    markers: rtrb::Consumer<Marker>,
    ch: usize,
    gain: f32,
    step: f32,
    popped: u64,
    active: bool,
    /// The current sound has produced audio since its Start: an underrun
    /// after that fades back in, while a sound's own attack never does.
    sounding: bool,
    /// An End marker taken off the queue, applied when playback reaches it.
    /// Holding it here (not at the queue's head) lets a Start queued behind
    /// it be seen at once (B61).
    end_at: Option<(u64, u64)>,
    /// A loop join (`Wrap`) taken off the queue like `end_at`, applied when
    /// playback reaches it: generation, at, base, period.
    wrap_at: Option<(u64, u64, f64, f64)>,
    shared: Arc<Shared>,
    scratch: Vec<f32>,
    /// Smoothed output volume and its one-pole coefficient.
    vol: f32,
    vol_coef: f32,
}

impl Renderer {
    /// Volume and clipping, after all other processing. At exactly 0 dB this
    /// leaves samples untouched (bit-exact output).
    fn apply_volume(&mut self, out: &mut [f32]) {
        let target = self.shared.volume.get();
        if self.vol == 1.0 && target == 1.0 {
            return; // 0 dB: untouched
        }
        let soft = self.shared.soft_clip.load(Relaxed);
        let ch = self.ch;
        for frame in out.chunks_exact_mut(ch) {
            if self.vol != target {
                self.vol += (target - self.vol) * self.vol_coef;
                if (self.vol - target).abs() < 1e-5 {
                    self.vol = target;
                }
            }
            let v = self.vol;
            if v == 1.0 {
                continue;
            }
            if v > 1.0 && soft {
                for s in frame.iter_mut() {
                    *s = soft_clip(*s * v);
                }
            } else {
                for s in frame.iter_mut() {
                    *s = (*s * v).clamp(-1.0, 1.0);
                }
            }
        }
    }

    fn render(&mut self, out: &mut [f32]) {
        let ch = self.ch;
        let paused = self.shared.paused.load(Relaxed);
        let mut frames_out = 0u64;
        let frames = out.len() / ch;
        let mut f = 0;
        while f < frames {
            self.reach_wrap(&mut frames_out);
            // Steady playback at full gain: copy whole runs (bit-exact; the
            // gain is exactly 1). The fill level is read before the markers
            // are peeked: the decoder pushes a marker before the audio after
            // it, so with none visible, none applies within these frames. A
            // loop join waiting ahead only shortens the run.
            if self.active && !paused && self.gain == 1.0 && self.end_at.is_none() {
                let mut avail = self.data.slots() / ch;
                if let Some((_, at, _, _)) = self.wrap_at {
                    avail = avail.min((at.saturating_sub(self.popped) / ch as u64) as usize);
                }
                if avail > 0
                    && self.markers.peek().is_err()
                    && let Ok(chunk) = self.data.read_chunk(avail.min(frames - f) * ch)
                {
                    let n = chunk.len() / ch;
                    let (a, b) = chunk.as_slices();
                    let dst = &mut out[f * ch..(f + n) * ch];
                    dst[..a.len()].copy_from_slice(a);
                    dst[a.len()..].copy_from_slice(b);
                    chunk.commit_all();
                    self.popped += (n * ch) as u64;
                    frames_out += n as u64;
                    self.sounding = true;
                    f += n;
                    continue;
                }
            }
            self.render_frame(&mut out[f * ch..(f + 1) * ch], paused, &mut frames_out);
            f += 1;
        }
        self.shared.frames_out.fetch_add(frames_out, Release);
        self.shared.popped.store(self.popped, Release);
        self.apply_volume(out);
        // Last, so the analyser gets exactly what the device does.
        self.shared.tap.write(out, ch);
    }

    /// One frame through markers, fades and switches.
    fn render_frame(&mut self, frame: &mut [f32], paused: bool, frames_out: &mut u64) {
        let ch = self.ch;
        // Apply any markers we've reached; note if a switch is pending.
        let mut switch_at = None;
        loop {
            match self.markers.peek().ok().copied() {
                Some(Marker::Start { generation, at, base, fade_in }) => {
                    if self.popped >= at || (!self.active && self.gain == 0.0) {
                        // Discard whatever old audio precedes the marker.
                        self.skip_to(at);
                        let _ = self.markers.pop();
                        self.shared.frames_out.fetch_add(*frames_out, Release);
                        *frames_out = 0;
                        self.shared.base_bits.store(base.to_bits(), Release);
                        self.shared.frames_out.store(0, Release);
                        self.shared.cur_gen.store(generation, Release);
                        self.active = true;
                        // A sound queued while paused (device reopened) waits silently.
                        self.gain = if fade_in || paused { 0.0 } else { 1.0 };
                        self.sounding = false;
                        self.end_at = None;
                        self.wrap_at = None;
                        self.shared.period_bits.store(0, Release);
                        continue;
                    }
                    switch_at = Some(at);
                }
                Some(Marker::End { generation, at }) => {
                    let _ = self.markers.pop();
                    self.end_at = Some((generation, at));
                    continue;
                }
                Some(Marker::Wrap { generation, at, base, period }) => {
                    // One join is held at a time; a later one queued meanwhile
                    // (passes shorter than the queue) is dropped: the period
                    // already wraps the display.
                    let _ = self.markers.pop();
                    if self.wrap_at.is_none() {
                        self.wrap_at = Some((generation, at, base, period));
                    }
                    continue;
                }
                None => {}
            }
            break;
        }
        if switch_at.is_none() {
            self.reach_wrap(frames_out);
        }
        if let Some((generation, at)) = self.end_at
            && self.popped >= at
        {
            self.end_at = None;
            if self.shared.cur_gen.load(Relaxed) == generation {
                self.active = false;
                // What was played first: whoever sees the end may ask
                // (`Player::played_nothing`).
                self.shared.frames_out.fetch_add(std::mem::take(frames_out), Release);
                self.shared.finished_gen.store(generation, Release);
            }
        }
        let target = if switch_at.is_some() || paused || !self.active { 0.0 } else { 1.0 };
        if let Some(at) = switch_at
            && self.gain <= 0.0
        {
            // Faded out: drop the rest of the old sound, the marker
            // fires on the next frame.
            self.skip_to(at);
            frame.fill(0.0);
            return;
        }
        if target == 0.0 && self.gain <= 0.0 {
            frame.fill(0.0);
            return;
        }
        let limit = switch_at.unwrap_or(u64::MAX);
        let mut played = false;
        if self.data.slots() >= ch && self.popped + ch as u64 <= limit {
            played = true;
            for s in frame.iter_mut() {
                *s = self.data.pop().unwrap_or(0.0) * self.gain;
            }
            self.popped += ch as u64;
            if switch_at.is_none() {
                *frames_out += 1;
                self.sounding = true;
            }
        } else {
            frame.fill(0.0); // underrun
            if self.sounding && switch_at.is_none() {
                // Ran dry mid-sound: come back with a fade, not at full level.
                self.gain = 0.0;
            }
        }
        // Fade in only over real audio: ramping up over silence while a
        // seek's audio was still being read let it enter at full level (B62).
        if self.gain < target && played {
            self.gain = (self.gain + self.step).min(1.0);
        } else if self.gain > target {
            self.gain = (self.gain - self.step).max(0.0);
        }
    }

    /// At a held loop join: the display starts the next pass.
    fn reach_wrap(&mut self, frames_out: &mut u64) {
        let Some((generation, at, base, period)) = self.wrap_at else { return };
        if self.popped < at {
            return;
        }
        self.wrap_at = None;
        if self.shared.cur_gen.load(Relaxed) == generation {
            *frames_out = 0;
            self.shared.base_bits.store(base.to_bits(), Release);
            self.shared.period_bits.store(period.to_bits(), Release);
            self.shared.frames_out.store(0, Release);
        }
    }

    fn skip_to(&mut self, at: u64) {
        let n = (at.saturating_sub(self.popped) as usize).min(self.data.slots());
        if n > 0 {
            if let Ok(c) = self.data.read_chunk(n) {
                c.commit_all();
            }
            self.popped += n as u64;
        }
    }
}

// -------------------------------------------------------------- decoder

struct Playing {
    generation: u64,
    src: Source,
    resampler: Option<Resampler>,
    done: bool,
    end_posted: bool,
    /// Source frames left before the range end, when playing a range.
    remaining: Option<u64>,
    /// Looping: where each pass starts (the range start, or 0), the range's
    /// length in source frames, the source frame this pass started at (a
    /// seek: past `loop_start`) and the frames decoded in it.
    loop_start: f64,
    range_frames: Option<u64>,
    pass_start: u64,
    pass_frames: u64,
    /// Crossfaded looping: the newest `LOOP_XFADE` of decoded audio, held
    /// back until it's known whether the pass ends there.
    hold: Vec<f32>,
    /// The last pass's tail being crossfaded into the new pass, and how
    /// many of its frames are done.
    xf_tail: Vec<f32>,
    xf_done: usize,
    /// Channels of the decoded audio (and of `hold`).
    ch: usize,
}

impl Playing {
    /// Nothing to play from where it was asked to (past the end): the pass
    /// is over at once, and looping, the next one follows.
    fn at_end(&mut self) {
        self.remaining = Some(0);
    }

    /// A new pass from source frame `at`: nothing held or fading.
    fn new_pass(&mut self, at: u64) {
        self.pass_start = at;
        self.pass_frames = 0;
        self.hold.clear();
        self.xf_tail.clear();
        self.xf_done = 0;
    }
}

/// Mix the start of a new loop pass (`buf`) with the last pass's `tail`
/// (equal-power: cos/sin), from frame `done` of the fade on. Returns the
/// fade's frames done after `buf`.
fn crossfade(buf: &mut [f32], tail: &[f32], ch: usize, done: usize) -> usize {
    let n = tail.len() / ch;
    let mut k = done;
    for frame in buf.chunks_exact_mut(ch) {
        if k >= n {
            break;
        }
        let g = (k as f64 + 0.5) / n as f64 * std::f64::consts::FRAC_PI_2;
        let (fade_in, fade_out) = (g.sin() as f32, g.cos() as f32);
        for (c, s) in frame.iter_mut().enumerate() {
            *s = *s * fade_in + tail[k * ch + c] * fade_out;
        }
        k += 1;
    }
    k
}

/// Map `src` (interleaved, `src_ch` channels) to the device's channels and
/// rate, appending to `pending`.
fn convert(p: &mut Playing, o: &Output, src: &[f32], src_ch: usize, mapped: &mut Vec<f32>, pending: &mut Vec<f32>) {
    if src.is_empty() {
        return;
    }
    mapped.clear();
    map_channels(src, src_ch, o.ch, mapped);
    let rate = p.src.info.rate;
    if rate != o.rate && rate > 0 {
        let r = p.resampler.get_or_insert_with(|| Resampler::new(rate, o.rate, o.ch));
        r.process(mapped, pending);
    } else if pending.is_empty() {
        std::mem::swap(pending, mapped);
    } else {
        pending.extend_from_slice(mapped);
    }
}

fn decoder_thread(rx: Receiver<Cmd>, shared: Arc<Shared>, repaint: Arc<dyn Fn() + Send + Sync>) {
    let mut out: Option<Output> = None;
    let mut playing: Option<Playing> = None;
    let mut pushed: u64 = 0;
    // `pushed` when the latest Start was posted: audio before it belongs to
    // sounds the callback is about to skip, so it doesn't count as queued.
    let mut start_at: u64 = 0;
    // A new sound's audio is held back until ~50 ms of it is decoded (or all
    // of it), then queued in one go: queued packet by packet, a callback
    // landing between the first (often short, trimmed) packet and the next
    // cut the new sound to silence (B63). Its Start marker is posted at once,
    // so the old sound fades straight away however slow the open (B64).
    let mut gathering = false;
    // Samples queued for the current Load (and its seeks), up to `SHOWN_AFTER`.
    let mut fed = 0usize;
    // Generation of the last Load, Seek or Stop handled.
    let mut last_gen = 0u64;
    let mut pending: Vec<f32> = Vec::new();
    let mut pending_off = 0usize;
    let mut decoded = Vec::new();
    let mut mapped = Vec::new();

    loop {
        // Collect commands: block when idle, poll when there's work.
        let mut cmds = Vec::new();
        let busy = out.is_some()
            && (playing.as_ref().is_some_and(|p| !p.end_posted) || pending_off < pending.len());
        // Seconds of the current sound queued for the callback (B50: the
        // ring's fill level also held the old sound, about to be skipped, so
        // after a switch the decoder pushed too little and slept while the
        // callback ran dry).
        let queued = out.as_ref().map_or(0.0, |o| {
            let ahead = pushed.saturating_sub(shared.popped.load(Acquire).max(start_at));
            ahead as f64 / (o.rate as usize * o.ch) as f64
        });
        // The ring itself can be full of audio the callback hasn't skipped
        // yet (no callback running: the device is gone). Then there's no
        // room whatever `queued` says (B51: the decoder spun at 100% CPU).
        let ring_full = out.as_ref().is_some_and(|o| o.data.slots() < o.ch * 1024)
            || (!gathering && pending_off < pending.len());
        let room = queued < 0.25 && !ring_full; // keep ~250 ms queued
        if busy && room {
            cmds.extend(rx.try_iter());
        } else if busy {
            // Full: sleep until 150 ms are left (a command still wakes us
            // at once), then top up in one burst: ~10 wake-ups a second
            // instead of one per 3 ms, with margin for drivers that pull
            // big blocks.
            let wait = if ring_full { 0.05 } else { (queued - 0.15).clamp(0.003, 0.1) };
            #[cfg(test)]
            tests::DECODER_SLEEPS.fetch_add(1, Relaxed);
            match rx.recv_timeout(Duration::from_secs_f64(wait)) {
                Ok(c) => {
                    cmds.push(c);
                    cmds.extend(rx.try_iter());
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else {
            match rx.recv() {
                Ok(c) => {
                    cmds.push(c);
                    cmds.extend(rx.try_iter());
                }
                Err(_) => return,
            }
        }

        // Only the last Load matters; everything queued before it is stale.
        if let Some(last_load) = cmds.iter().rposition(|c| matches!(c, Cmd::Load { .. })) {
            let mut i = 0;
            cmds.retain(|c| {
                let keep = i >= last_load || matches!(c, Cmd::Output(_));
                i += 1;
                keep
            });
        }

        for cmd in cmds {
            match cmd {
                Cmd::Output(o) => {
                    crate::dsp::prewarm(o.rate);
                    out = Some(*o);
                    pushed = 0;
                    start_at = 0;
                    gathering = false;
                    pending.clear();
                    pending_off = 0;
                    playing = None;
                }
                Cmd::Stop { generation } => {
                    last_gen = generation;
                    gathering = false;
                    pending.clear();
                    pending_off = 0;
                    playing = None;
                    if let Some(o) = &mut out {
                        let _ = o.markers.push(Marker::Start { generation, at: pushed, base: 0.0, fade_in: false });
                        start_at = pushed;
                        let _ = o.markers.push(Marker::End { generation, at: pushed });
                    }
                }
                Cmd::Load { path, generation, start, end } => {
                    pending.clear();
                    pending_off = 0;
                    playing = None;
                    fed = 0;
                    last_gen = generation;
                    let Some(o) = &mut out else {
                        *shared.error.lock() = Some((generation, "No audio output device".into()));
                        continue;
                    };
                    let _ = o.markers.push(Marker::Start { generation, at: pushed, base: start, fade_in: start > 0.0 });
                    start_at = pushed;
                    gathering = false;
                    match Source::open(&path) {
                        Ok(mut src) => {
                            // Starting at or past the end plays nothing (a
                            // failed seek would otherwise leave it at 0). Not
                            // judged by the stated length: a chained Ogg or
                            // an MP3 with no Xing header goes on past it.
                            let past_end = start > 0.0 && src.seek(start).is_err();
                            *shared.info.lock() = Some((generation, src.info.clone()));
                            let remaining = end
                                .filter(|e| *e > start && src.info.rate > 0)
                                .map(|e| ((e - start) * src.info.rate as f64).round() as u64);
                            let rate = src.info.rate as f64;
                            let mut p = Playing {
                                generation,
                                src,
                                resampler: None,
                                done: false,
                                end_posted: false,
                                remaining,
                                loop_start: if remaining.is_some() { start } else { 0.0 },
                                range_frames: remaining,
                                pass_start: (start * rate).round() as u64,
                                pass_frames: 0,
                                hold: Vec::new(),
                                xf_tail: Vec::new(),
                                xf_done: 0,
                                ch: 1,
                            };
                            if past_end {
                                p.at_end();
                            }
                            playing = Some(p);
                            gathering = true;
                        }
                        Err(e) => {
                            *shared.error.lock() = Some((generation, e));
                            let _ = o.markers.push(Marker::End { generation, at: pushed });
                        }
                    }
                    repaint();
                }
                Cmd::Seek { generation, secs, keep_range } => {
                    pending.clear();
                    pending_off = 0;
                    let Some(o) = &mut out else { continue };
                    let _ = o.markers.push(Marker::Start { generation, at: pushed, base: secs, fade_in: true });
                    start_at = pushed;
                    gathering = playing.is_some();
                    if playing.is_none() {
                        // Nothing to seek in (the file failed to open, sent
                        // before the UI knew): end at once and keep the error.
                        let _ = o.markers.push(Marker::End { generation, at: pushed });
                        let mut e = shared.error.lock();
                        if let Some((g, msg)) = e.take() {
                            *e = Some((if g == last_gen { generation } else { g }, msg));
                        }
                    }
                    last_gen = generation;
                    if let Some(p) = &mut playing {
                        p.generation = generation;
                        p.done = false;
                        p.end_posted = false;
                        let rate = p.src.info.rate as f64;
                        match p.range_frames.filter(|_| keep_range) {
                            // Inside the range being auditioned: the same end
                            // and loop start, from `secs`.
                            Some(frames) => {
                                let end = (p.loop_start * rate).round() as u64 + frames;
                                p.remaining = Some(end.saturating_sub((secs * rate).round() as u64));
                            }
                            None => {
                                p.remaining = None; // seeking leaves range playback
                                p.range_frames = None;
                                p.loop_start = 0.0;
                            }
                        }
                        p.new_pass((secs * rate).round() as u64);
                        if let Some(r) = &mut p.resampler {
                            r.reset();
                        }
                        if p.src.seek(secs).is_err() {
                            p.at_end();
                        }
                        let mut g = shared.info.lock();
                        if let Some((_, info)) = g.clone() {
                            *g = Some((generation, info));
                        }
                    }
                }
            }
        }

        let Some(o) = &mut out else { continue };

        // A new sound's audio goes out once ~50 ms of it is ready, or all of
        // it: several periods of a typical device (WASAPI shared: ~10 ms).
        if gathering {
            let enough = pending.len() >= (o.rate as usize / 20).max(1) * o.ch;
            gathering = !(enough || playing.as_ref().is_none_or(|p| p.done));
        }

        // Push pending output.
        if !gathering && pending_off < pending.len() {
            let (done, _) = o.data.push_partial_slice(&pending[pending_off..]);
            pending_off += done.len();
            pushed += done.len() as u64;
            if pending_off < pending.len() {
                continue;
            }
            pending.clear();
            pending_off = 0;
        }

        let Some(p) = &mut playing else { continue };
        if p.done {
            if !p.end_posted {
                // Posted only once every sample of the sound is queued.
                let _ = o.markers.push(Marker::End { generation: p.generation, at: pushed });
                p.end_posted = true;
            }
            continue;
        }
        let ahead = pushed.saturating_sub(shared.popped.load(Acquire).max(start_at));
        if ahead as usize >= (o.rate as usize * o.ch) / 4 {
            continue;
        }
        let next = if p.remaining == Some(0) { None } else { p.src.next(&mut decoded) };
        let looping = shared.looping.load(Relaxed);
        let before = pending.len();
        match next {
            Some(src_ch) => {
                if let Some(rem) = &mut p.remaining {
                    // Range playback: cut at the end, with a 5 ms fade so it
                    // never clicks (looping: the join decides).
                    let frames = decoded.len() / src_ch;
                    let keep = frames.min(*rem as usize);
                    decoded.truncate(keep * src_ch);
                    let fade = (p.src.info.rate as u64 / 200).max(1);
                    for (k, f) in decoded.chunks_exact_mut(src_ch).enumerate() {
                        let left = *rem - k as u64; // frames left including this one
                        if left <= fade && !looping {
                            let g = (left - 1) as f32 / fade as f32;
                            f.iter_mut().for_each(|s| *s *= g);
                        }
                    }
                    *rem -= keep as u64;
                }
                p.ch = src_ch;
                p.pass_frames += (decoded.len() / src_ch) as u64;
                if !p.xf_tail.is_empty() {
                    p.xf_done = crossfade(&mut decoded, &p.xf_tail, src_ch, p.xf_done);
                    if p.xf_done * src_ch >= p.xf_tail.len() {
                        p.xf_tail.clear();
                        p.xf_done = 0;
                    }
                }
                if looping && shared.loop_xfade.load(Relaxed) {
                    // Hold back the newest LOOP_XFADE: if the pass ends
                    // there, it's the tail that fades out.
                    let keep = (p.src.info.rate as f64 * LOOP_XFADE).round() as usize * src_ch;
                    p.hold.extend_from_slice(&decoded);
                    let out = p.hold.len().saturating_sub(keep);
                    decoded.clear();
                    decoded.extend(p.hold.drain(..out));
                } else if !p.hold.is_empty() {
                    p.hold.extend_from_slice(&decoded);
                    std::mem::swap(&mut p.hold, &mut decoded);
                    p.hold.clear();
                }
                convert(p, o, &decoded, src_ch, &mut mapped, &mut pending);
            }
            None => {
                let rate = p.src.info.rate as u64;
                let ch = p.ch.max(1);
                // From the loop's start to where the audio ran out: less
                // than the range asked for if the file ends inside it.
                let loop_from = (p.loop_start * rate as f64).round() as u64;
                let region = (p.pass_start + p.pass_frames).saturating_sub(loop_from);
                // A loop shorter than 1 ms plays once: it would seek
                // thousands of times a second. What counts is the loop, not
                // the part played: a seek may have begun this pass at its
                // very end. (If that was past the end, the next pass starts
                // at `loop_from` and tells the truth.)
                let loops = looping && rate > 0 && region >= (rate / 1000).max(1) && p.src.seek(p.loop_start).is_ok();
                let held = std::mem::take(&mut p.hold);
                if loops {
                    // The held tail's last `n` frames fade out under the new
                    // pass's first `n`; at most half the pass.
                    let held_frames = held.len() / ch;
                    let n = if shared.loop_xfade.load(Relaxed) { held_frames.min((p.pass_frames / 2) as usize) } else { 0 };
                    convert(p, o, &held[..(held_frames - n) * ch], ch, &mut mapped, &mut pending);
                    let at = pushed + pending.len() as u64;
                    let period = region.saturating_sub(n as u64) as f64 / rate as f64;
                    let _ = o.markers.push(Marker::Wrap { generation: p.generation, at, base: p.loop_start, period });
                    p.remaining = p.range_frames;
                    p.new_pass(loop_from);
                    p.xf_tail.extend_from_slice(&held[(held_frames - n) * ch..]);
                } else {
                    convert(p, o, &held, ch, &mut mapped, &mut pending);
                    if let Some(r) = &mut p.resampler {
                        r.flush(&mut pending);
                    }
                    p.done = true;
                }
            }
        }
        fed += pending.len() - before;
        if fed >= (o.rate as f64 * SHOWN_AFTER) as usize * o.ch {
            shared.fed_gen.store(p.generation, Release);
        }
        if gathering {
            continue; // the start of a sound: queued above once enough is ready
        }
        let (done, _) = o.data.push_partial_slice(&pending);
        pending_off = done.len();
        pushed += done.len() as u64;
        if pending_off >= pending.len() {
            pending.clear();
            pending_off = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Timed decoder sleeps while busy (all harnesses in this process).
    pub static DECODER_SLEEPS: AtomicU64 = AtomicU64::new(0);

    /// Decoder wake-ups while playing, with the callback consuming in real
    /// time: `cargo test --release bench_decoder_wakeups -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_decoder_wakeups() {
        let p = tmp("wake.wav");
        write_wav(&p, 44100, &tone(44100, 10.0, 440.0));
        let mut h = harness(48000);
        h.tx.send(Cmd::Load { path: p, generation: 2, start: 0.0, end: None }).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let t = std::time::Instant::now();
        let before = DECODER_SLEEPS.load(Relaxed);
        let mut underruns = 0;
        for i in 0..300 {
            // 10 ms buffers, paced like a device.
            let out = render(&mut h, 480);
            if i > 5 && out.iter().all(|s| *s == 0.0) {
                underruns += 1;
            }
            let due = Duration::from_millis(10 * (i + 1));
            if let Some(d) = due.checked_sub(t.elapsed()) {
                std::thread::sleep(d);
            }
        }
        let secs = t.elapsed().as_secs_f64();
        println!(
            "decoder: {:.0} timed sleeps per second of playback, {underruns} silent buffers",
            (DECODER_SLEEPS.load(Relaxed) - before) as f64 / secs
        );
    }

    fn write_wav(path: &std::path::Path, rate: u32, samples: &[i16]) {
        let mut b = Vec::new();
        let data_len = (samples.len() * 2) as u32;
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data_len).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes()); // PCM
        b.extend_from_slice(&1u16.to_le_bytes()); // mono
        b.extend_from_slice(&rate.to_le_bytes());
        b.extend_from_slice(&(rate * 2).to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data_len.to_le_bytes());
        for s in samples {
            b.extend_from_slice(&s.to_le_bytes());
        }
        std::fs::write(path, b).unwrap();
    }

    fn tone(rate: u32, secs: f64, freq: f64) -> Vec<i16> {
        (0..(rate as f64 * secs) as usize)
            .map(|i| ((2.0 * std::f64::consts::PI * freq * i as f64 / rate as f64).sin() * 16000.0) as i16)
            .collect()
    }

    struct Harness {
        tx: Sender<Cmd>,
        r: Renderer,
        shared: Arc<Shared>,
    }

    fn harness(rate: u32) -> Harness {
        let shared = Arc::new(Shared::default());
        let (tx, rx) = crossbeam_channel::unbounded();
        let s2 = shared.clone();
        std::thread::spawn(move || decoder_thread(rx, s2, Arc::new(|| {})));
        let ch = 2;
        let (dp, dc) = rtrb::RingBuffer::new(rate as usize * ch * 2);
        let (mp, mc) = rtrb::RingBuffer::new(256);
        tx.send(Cmd::Output(Box::new(Output { data: dp, markers: mp, rate, ch }))).unwrap();
        let r = Renderer {
            data: dc,
            markers: mc,
            ch,
            gain: 0.0,
            step: 1.0 / (rate as f32 * 0.005),
            popped: 0,
            active: false,
            sounding: false,
            end_at: None,
            wrap_at: None,
            shared: shared.clone(),
            scratch: Vec::new(),
            vol: 1.0,
            vol_coef: vol_coef(rate),
        };
        Harness { tx, r, shared }
    }

    fn render(h: &mut Harness, frames: usize) -> Vec<f32> {
        let mut out = vec![0f32; frames * 2];
        h.r.render(&mut out);
        out.chunks(2).map(|f| f[0]).collect()
    }

    /// Wait until the next thing queued is sound `generation`'s start with
    /// at least `frames` of its audio behind it. The decoder answers within
    /// a few ms, but a fixed sleep was too short on a busy machine: the
    /// render then came up short (`resampled_seek_position` failed now and
    /// then).
    fn wait_queued(h: &Harness, generation: u64, frames: usize) {
        let t = std::time::Instant::now();
        loop {
            let end = h.r.popped + h.r.data.slots() as u64;
            if let Ok(Marker::Start { generation: g, at, .. }) = h.r.markers.peek()
                && *g == generation
                && end.saturating_sub(*at) >= (frames * h.r.ch) as u64
            {
                return;
            }
            assert!(t.elapsed() < Duration::from_secs(10), "sound {generation} was never queued");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn tmp(name: &str) -> PathBuf {
        crate::indexer::sweep_test_temp();
        let d = std::env::temp_dir().join(format!("totems-player-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d.join(name)
    }

    #[test]
    fn bit_exact_playback_and_end() {
        let src = tone(48000, 0.5, 440.0);
        let p = tmp("a.wav");
        write_wav(&p, 48000, &src);
        let mut h = harness(48000);
        h.tx.send(Cmd::Load { path: p, generation: 2, start: 0.0, end: None }).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        let mut got = Vec::new();
        for _ in 0..200 {
            got.extend(render(&mut h, 480));
            if h.shared.finished_gen.load(SeqCst) == 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10)); // real time, like a device
        }
        assert_eq!(h.shared.finished_gen.load(SeqCst), 2, "end detected");
        // Audio starts on the very first frame of the first callback.
        assert!(got[1].abs() > 0.0, "no start latency");
        let n = src.len();
        for i in 0..n {
            let want = src[i] as f32 / 32768.0;
            assert!((got[i] - want).abs() < 1e-6, "sample {i}: {} vs {want}", got[i]);
        }
        assert!(got[n..].iter().all(|s| *s == 0.0));
    }

    /// The spectrum analyser only listens: with its tap on, what's played is
    /// the same to the bit, through a switch, a pause and the volume, and the
    /// tap holds just what the device got.
    #[test]
    fn the_spectrum_tap_changes_nothing() {
        let (a, b) = (tmp("tap_a.wav"), tmp("tap_b.wav"));
        write_wav(&a, 48000, &tone(48000, 0.3, 440.0));
        write_wav(&b, 44100, &tone(44100, 0.3, 700.0));
        let play = |tap_on: bool| {
            let mut h = harness(48000);
            h.shared.tap.set_on(tap_on);
            let mut got: Vec<f32> = Vec::new();
            let mut listen = |h: &mut Harness, blocks: usize| {
                for _ in 0..blocks {
                    let mut out = vec![0f32; 480 * 2];
                    h.r.render(&mut out);
                    got.extend(out);
                }
            };
            h.tx.send(Cmd::Load { path: a.clone(), generation: 2, start: 0.0, end: None }).unwrap();
            wait_queued(&h, 2, 480 * 12);
            listen(&mut h, 5);
            h.shared.volume.set(0.5);
            listen(&mut h, 5);
            h.shared.paused.store(true, SeqCst);
            listen(&mut h, 2);
            h.shared.paused.store(false, SeqCst);
            h.tx.send(Cmd::Load { path: b.clone(), generation: 3, start: 0.0, end: None }).unwrap();
            wait_queued(&h, 3, 480 * 20);
            listen(&mut h, 20);
            let mut heard = vec![Default::default(); 8192];
            (got, h.shared.tap.latest(&mut heard), heard)
        };
        let (off, none, _) = play(false);
        let (on, some, heard) = play(true);
        assert!(!none && some);
        assert!(on.iter().any(|s| s.abs() > 0.1));
        assert_eq!(on.len(), off.len());
        assert!(on.iter().zip(&off).all(|(a, b)| a.to_bits() == b.to_bits()));
        let last = on[on.len() - 2 * heard.len()..].chunks(2);
        assert!(heard.iter().zip(last).all(|(z, f)| (z.re.to_bits(), z.im.to_bits()) == (f[0].to_bits(), f[1].to_bits())));
    }

    /// B5: clicking a file that ends at once (0 samples) or fails to open
    /// showed ▶ for a frame, because `state()` says Playing from the moment
    /// `play()` is called. Displays must only show playing once the audio
    /// has really started; a seek within a playing file must not blank it.
    #[test]
    fn instant_end_never_shows_playing() {
        let empty = tmp("empty.wav");
        write_wav(&empty, 48000, &[]);
        let junk = tmp("junk.wav");
        std::fs::write(&junk, b"RIFF....WAVEnot really a wav file").unwrap();
        // B7: a sound shorter than a few UI frames flashed ▶ too.
        let blip = tmp("blip.wav");
        write_wav(&blip, 48000, &tone(48000, 0.05, 440.0));
        let one = tmp("one.wav");
        write_wav(&one, 48000, &[1000]);
        let tone_p = tmp("shown.wav");
        write_wav(&tone_p, 48000, &tone(48000, 0.3, 440.0));
        let mut h = harness(48000);
        let mut generation = 1;
        for (path, plays) in [(empty, false), (junk, false), (blip, false), (one, false), (tone_p, true)] {
            generation += 1;
            let cur = Current { generation, path: path.clone(), requested_pos: 0.0, load_gen: generation, end: None, range_start: None };
            h.tx.send(Cmd::Load { path, generation, start: 0.0, end: None }).unwrap();
            let shown = |h: &Harness| {
                state_of(&h.shared, Some(&cur), true) == State::Playing && !loading_of(&h.shared, Some(&cur), true)
            };
            let mut ever_shown = false;
            let mut seek_checked = false;
            for _ in 0..2000 {
                ever_shown |= shown(&h);
                if state_of(&h.shared, Some(&cur), true) == State::Ended {
                    break;
                }
                if plays && shown(&h) && !seek_checked {
                    // A seek is a new generation of the same load: no gap.
                    let seek = Current { generation: generation + 100, ..cur.clone() };
                    assert!(!loading_of(&h.shared, Some(&seek), true), "seek blanks the playing display");
                    seek_checked = true;
                }
                render(&mut h, 480);
                std::thread::sleep(Duration::from_micros(200));
            }
            assert_eq!(state_of(&h.shared, Some(&cur), true), State::Ended, "gen {generation} ends");
            assert_eq!(ever_shown, plays, "gen {generation}: shown as playing");
            assert_eq!(seek_checked, plays);
        }
    }

    /// A signal where every sample differs from its neighbours, so a
    /// dropped, repeated or shifted sample shows.
    fn ramp(n: usize) -> Vec<i16> {
        (0..n).map(|i| ((i * 7919 % 30000) as i32 - 15000) as i16).collect()
    }

    /// Render in real time (10 ms callbacks) until `frames` are out.
    fn render_for(h: &mut Harness, frames: usize) -> Vec<f32> {
        let mut got = Vec::new();
        while got.len() < frames {
            got.extend(render(h, 480));
            std::thread::sleep(Duration::from_millis(10));
        }
        got
    }

    fn s16(v: i16) -> f32 {
        v as f32 / 32768.0
    }

    /// Plain loop: the file over and over, every sample exact, no gap at
    /// the join; the position display wraps.
    #[test]
    fn plain_loop_is_sample_exact_across_the_join() {
        let src = ramp(4800); // 0.1 s
        let p = tmp("loop.wav");
        write_wav(&p, 48000, &src);
        let mut h = harness(48000);
        h.shared.looping.store(true, SeqCst);
        h.tx.send(Cmd::Load { path: p, generation: 2, start: 0.0, end: None }).unwrap();
        wait_queued(&h, 2, 9600);
        let got = render_for(&mut h, 4800 * 3 + 100);
        for (i, g) in got.iter().enumerate().take(4800 * 3) {
            assert_eq!(*g, s16(src[i % 4800]), "sample {i}");
        }
        assert_ne!(h.shared.finished_gen.load(SeqCst), 2, "a loop never ends");
        let period = f64::from_bits(h.shared.period_bits.load(SeqCst));
        assert!((period - 0.1).abs() < 1e-9, "period {period}");
        let t = h.shared.frames_out.load(SeqCst) as f64 / 48000.0;
        assert!(wrap_time(t, period) < 0.1);
    }

    /// Crossfaded loop: the last 10 ms of each pass fade out (cos) under
    /// the first 10 ms of the next (sin); everything else is untouched.
    #[test]
    fn crossfaded_loop_overlaps_the_join() {
        let n = 4800;
        let x = (48000.0 * LOOP_XFADE) as usize; // 480
        let src = ramp(n);
        let p = tmp("loop-xf.wav");
        write_wav(&p, 48000, &src);
        let mut h = harness(48000);
        h.shared.looping.store(true, SeqCst);
        h.shared.loop_xfade.store(true, SeqCst);
        h.tx.send(Cmd::Load { path: p, generation: 2, start: 0.0, end: None }).unwrap();
        // Not a fixed wait: on a busy machine the decoder had queued nothing
        // after 30 ms, and sample 0 came out as silence (seen 2026-12-26).
        // 0.2 s of it: the decoder keeps a quarter of a second ahead.
        wait_queued(&h, 2, 9600);
        let got = render_for(&mut h, 3 * n);
        // First pass up to the fade: exact.
        for i in 0..n - x {
            assert_eq!(got[i], s16(src[i]), "sample {i}");
        }
        // The join: both passes, equal power.
        for k in 0..x {
            let g = (k as f64 + 0.5) / x as f64 * std::f64::consts::FRAC_PI_2;
            let want = s16(src[k]) * g.sin() as f32 + s16(src[n - x + k]) * g.cos() as f32;
            assert!((got[n - x + k] - want).abs() < 1e-6, "join {k}: {} vs {want}", got[n - x + k]);
        }
        // The second pass goes on from where the fade ended.
        for j in 0..n - 2 * x {
            assert_eq!(got[n + j], s16(src[x + j]), "second pass {j}");
        }
        let period = f64::from_bits(h.shared.period_bits.load(SeqCst));
        assert!((period - (n - x) as f64 / 48000.0).abs() < 1e-9, "period {period}");
    }

    /// With Loop on, a click in the last millisecond of the sound or the
    /// range (one pixel, in a short file) stopped it: what was left to play
    /// was judged, not the loop. The next pass follows, sample exact.
    #[test]
    fn a_seek_to_the_very_end_goes_on_looping() {
        let src = ramp(48000);
        let p = tmp("loop-end.wav");
        write_wav(&p, 48000, &src);
        let long = src.len() as f64 / 48000.0;
        for (name, start, end, at) in [
            ("the last sample", 0.0, None, 47_999.0 / 48000.0),
            ("the end", 0.0, None, long),
            ("past the end", 0.0, None, long + 3.0),
            ("just before a range's end", 0.25, Some(0.5), 0.4995),
            ("a range's end", 0.25, Some(0.5), 0.5),
        ] {
            let mut h = harness(48000);
            h.shared.looping.store(true, SeqCst);
            h.tx.send(Cmd::Load { path: p.clone(), generation: 2, start, end }).unwrap();
            wait_queued(&h, 2, 4800);
            render(&mut h, 480);
            h.tx.send(Cmd::Seek { generation: 3, secs: at, keep_range: end.is_some() }).unwrap();
            wait_queued(&h, 3, 9600);
            let got = render_for(&mut h, 9600);
            assert_ne!(h.shared.finished_gen.load(SeqCst), 3, "{name}: stopped");
            // The next pass from its first sample on, wherever the seek's
            // fade-in left off.
            let first = (start * 48000.0) as usize;
            let next: Vec<f32> = src[first + 600..first + 700].iter().map(|v| s16(*v)).collect();
            assert!(got.windows(next.len()).any(|w| w == next), "{name}: the loop didn't follow");
            // Whatever the first wrap said, the loop's own length counts
            // from the first whole pass on.
            render_for(&mut h, 60_000);
            let period = f64::from_bits(h.shared.period_bits.load(SeqCst));
            assert!((period - (end.unwrap_or(long) - start)).abs() < 1e-9, "{name}: period {period}");
        }
    }

    /// Looping still ends on a file with nothing to repeat: no audio at all,
    /// or less than 1 ms, also when sought in.
    #[test]
    fn a_loop_of_nothing_ends() {
        let (none, blip) = (tmp("loop-none.wav"), tmp("loop-blip.wav"));
        write_wav(&none, 48000, &[]);
        write_wav(&blip, 48000, &ramp(40));
        for p in [none, blip] {
            for start in [0.0, 0.0005, 5.0] {
                let mut h = harness(48000);
                h.shared.looping.store(true, SeqCst);
                h.tx.send(Cmd::Load { path: p.clone(), generation: 2, start, end: None }).unwrap();
                let t = std::time::Instant::now();
                while h.shared.finished_gen.load(SeqCst) != 2 {
                    assert!(t.elapsed() < Duration::from_secs(5), "{p:?} from {start} never ends");
                    render(&mut h, 480);
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
    }

    /// A looped range reaching past the audio (selected before the waveform
    /// had shown where a file cut short really ends): the playhead wrapped
    /// by the range asked for, not by what there was to play.
    #[test]
    fn a_range_loop_past_the_audio_wraps_where_it_ends() {
        let p = tmp("loop-cut.wav");
        write_wav(&p, 48000, &ramp(24000)); // 0.5 s
        let mut h = harness(48000);
        h.shared.looping.store(true, SeqCst);
        h.tx.send(Cmd::Load { path: p, generation: 2, start: 0.2, end: Some(0.9) }).unwrap();
        wait_queued(&h, 2, 4800);
        render_for(&mut h, 48000);
        let period = f64::from_bits(h.shared.period_bits.load(SeqCst));
        assert!((period - 0.3).abs() < 1e-9, "0.3 s of audio, the playhead wraps every {period} s");
    }

    /// Looping a selection repeats just the range, with no fade at its end.
    #[test]
    fn range_loop_repeats_the_range() {
        let src = ramp(9600);
        let p = tmp("loop-range.wav");
        write_wav(&p, 48000, &src);
        let mut h = harness(48000);
        h.shared.looping.store(true, SeqCst);
        h.tx.send(Cmd::Load { path: p, generation: 2, start: 0.02, end: Some(0.05) }).unwrap();
        wait_queued(&h, 2, 1440 * 4);
        let got = render_for(&mut h, 1440 * 4);
        // The first 5 ms fade in (a range starts mid-file, like a seek);
        // the joins don't.
        for (i, g) in got.iter().enumerate().take(1440 * 4).skip(250) {
            assert_eq!(*g, s16(src[960 + i % 1440]), "sample {i}");
        }
        assert_eq!(f64::from_bits(h.shared.base_bits.load(SeqCst)), 0.02, "display restarts at the range start");
    }

    /// A pass under 1 ms plays once instead of seeking thousands of times
    /// a second; an empty file still just ends.
    #[test]
    fn tiny_or_empty_files_do_not_loop() {
        for (name, samples) in [("tiny.wav", ramp(10)), ("empty-loop.wav", Vec::new())] {
            let p = tmp(name);
            write_wav(&p, 48000, &samples);
            let mut h = harness(48000);
            h.shared.looping.store(true, SeqCst);
            h.tx.send(Cmd::Load { path: p, generation: 2, start: 0.0, end: None }).unwrap();
            std::thread::sleep(Duration::from_millis(30));
            for _ in 0..20 {
                render(&mut h, 480);
            }
            assert_eq!(h.shared.finished_gen.load(SeqCst), 2, "{name} ends");
        }
    }

    /// Switching loop off mid-sound: the pass being played is the last.
    #[test]
    fn loop_off_ends_after_the_current_pass() {
        let p = tmp("loop-off.wav");
        write_wav(&p, 48000, &ramp(4800));
        let mut h = harness(48000);
        h.shared.looping.store(true, SeqCst);
        h.tx.send(Cmd::Load { path: p, generation: 2, start: 0.0, end: None }).unwrap();
        wait_queued(&h, 2, 9600);
        render_for(&mut h, 4800 * 2);
        h.shared.looping.store(false, SeqCst);
        // Up to 0.25 s is already queued (2.5 passes here), then the last.
        render_for(&mut h, 4800 * 5);
        assert_eq!(h.shared.finished_gen.load(SeqCst), 2, "ends once loop is off");
    }

    #[test]
    fn wrap_time_wraps_only_with_a_period() {
        assert_eq!(wrap_time(2.5, 0.0), 2.5);
        assert!((wrap_time(2.5, 1.0) - 0.5).abs() < 1e-12);
    }

    /// B8: a seek sent before the decoder found the file unreadable (the
    /// UI still said Playing) queued a Start with no End: the player stayed
    /// Playing forever, repainting at 60 Hz, and the error was lost.
    #[test]
    fn seek_after_failed_load_ends() {
        let junk = tmp("junk-seek.wav");
        std::fs::write(&junk, b"RIFF....WAVEnot really a wav file").unwrap();
        let mut h = harness(48000);
        h.tx.send(Cmd::Load { path: junk.clone(), generation: 2, start: 0.0, end: None }).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        h.tx.send(Cmd::Seek { generation: 3, secs: 1.0, keep_range: false }).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        let cur = Current { generation: 3, path: junk, requested_pos: 1.0, load_gen: 2, end: None, range_start: None };
        for _ in 0..20 {
            render(&mut h, 480);
        }
        assert_eq!(state_of(&h.shared, Some(&cur), true), State::Ended);
        assert!(h.shared.error.lock().as_ref().is_some_and(|(g, _)| *g == 3), "error kept for the seek");
    }

    /// A header claiming 200 MHz once built a 436 MB resampler table and
    /// stalled the decoder for 4 s; it must be refused at once.
    #[test]
    fn absurd_sample_rate_does_not_stall_decoder() {
        let bad = tmp("rate200M.wav");
        write_wav(&bad, 200_000_000, &tone(48000, 1.0, 440.0));
        let good = tmp("after-bad.wav");
        write_wav(&good, 48000, &vec![8000i16; 48000]);
        let mut h = harness(48000);
        h.tx.send(Cmd::Load { path: bad, generation: 2, start: 0.0, end: None }).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        render(&mut h, 480);
        h.tx.send(Cmd::Load { path: good, generation: 3, start: 0.0, end: None }).unwrap();
        let t = std::time::Instant::now();
        let mut heard = false;
        while !heard && t.elapsed() < Duration::from_millis(500) {
            heard = render(&mut h, 480).iter().any(|s| (*s - 8000.0 / 32768.0).abs() < 1e-6);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(heard, "next file still silent after {:?}: decoder stuck", t.elapsed());
    }

    /// B19: a Load starting past the end (→ after a sound ended, or a click
    /// at the right edge of the waveform) replayed the whole file from 0.
    #[test]
    fn load_past_end_plays_nothing() {
        let p = tmp("one-second.wav");
        write_wav(&p, 48000, &vec![8000i16; 48000]);
        let mut h = harness(48000);
        h.tx.send(Cmd::Load { path: p, generation: 2, start: 2.0, end: None }).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        let mut got = Vec::new();
        for _ in 0..300 {
            got.extend(render(&mut h, 480));
            if h.shared.finished_gen.load(SeqCst) == 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(h.shared.finished_gen.load(SeqCst), 2, "ends");
        let audible = got.iter().filter(|s| **s != 0.0).count();
        assert_eq!(audible, 0, "start past the end replayed {audible} frames from 0");
    }

    /// A click past the length the header states, in a file that goes on
    /// longer (here a chained Ogg), plays from there. Needs ffmpeg.
    #[test]
    fn load_past_the_stated_length_plays_what_is_there() {
        let (one, two) = (tmp("link.ogg"), tmp("links.ogg"));
        let ok = std::process::Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", "sine=f=440:r=48000:d=2", "-c:a", "libvorbis"])
            .arg(&one)
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            eprintln!("ffmpeg not found; skipping");
            return;
        }
        let b = std::fs::read(&one).unwrap();
        std::fs::write(&two, [&b[..], &b[..]].concat()).unwrap();
        assert_eq!(Source::open(&two).unwrap().info.duration, Some(2.0), "stated: the first link's");
        let mut h = harness(48000);
        h.tx.send(Cmd::Load { path: two, generation: 2, start: 3.0, end: None }).unwrap();
        wait_queued(&h, 2, 4800);
        let audible = render_for(&mut h, 4800).iter().filter(|s| **s != 0.0).count();
        assert!(audible > 4000, "{audible} of 4800 frames");
    }

    /// When the device dies mid-sound (unplugged), playback moves to the
    /// new default device from the same spot instead of freezing on ▶.
    /// Uses the real output device, silently; skipped without one.
    #[test]
    fn dead_device_resumes_on_the_new_one() {
        let p = tmp("device.wav");
        write_wav(&p, 48000, &tone(48000, 5.0, 440.0));
        let mut player = Player::new(Arc::new(|| {}), None);
        if player.device_error.is_some() {
            return;
        }
        player.set_volume_db(MIN_DB);
        player.shared.tap.set_on(true); // the spectrum analyser is shown
        player.play(p.clone(), 1.0);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(player.state(), State::Playing);
        let before = player.position();
        let generation = player.current.as_ref().unwrap().generation;
        player.shared.dead.store(true, SeqCst);
        player.poll();
        let tapped = player.shared.tap.frames_written();
        let c = player.current.clone().unwrap();
        assert!(c.generation > generation, "restarted");
        assert_eq!(c.path, p);
        assert!((c.requested_pos - before).abs() < 0.05, "from {before}, got {}", c.requested_pos);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(player.state(), State::Playing);
        assert!(player.position() > before, "plays on");
        assert!(player.shared.tap.frames_written() > tapped, "the analyser hears the new device");
        player.stop();
    }

    /// A chosen device that isn't there (unplugged, another PC's config, a
    /// mangled id) plays through the system default and says so; choosing
    /// the default again clears that. Skipped without a sound card.
    #[test]
    fn missing_chosen_device_falls_back_to_the_default() {
        for id in ["wasapi:{0.0.0.00000000}.{no-such-device}", "nonsense", ""] {
            let mut player = Player::new(Arc::new(|| {}), Some(id.into()));
            if player.device_error.is_some() {
                return;
            }
            assert!(player.on_fallback, "{id:?}");
            assert!(player.stream.is_some(), "{id:?}");
            player.set_device(None);
            assert!(!player.on_fallback);
            assert!(player.stream.is_some());
        }
    }

    /// Choosing a device mid-sound carries on from the same spot on it, and
    /// paused stays paused. Uses every real output device, silently.
    #[test]
    fn choosing_a_device_resumes_from_the_same_spot() {
        // Long enough to still be playing after every device has had its turn.
        let p = tmp("choose-device.wav");
        write_wav(&p, 48000, &tone(48000, 60.0, 440.0));
        let mut player = Player::new(Arc::new(|| {}), None);
        if player.device_error.is_some() {
            return;
        }
        player.set_volume_db(MIN_DB);
        player.play(p.clone(), 1.0);
        std::thread::sleep(Duration::from_millis(300));
        for d in output_devices() {
            let before = player.position();
            player.set_device(Some(d.id.clone()));
            let c = player.current.clone().unwrap();
            assert_eq!(c.path, p);
            assert!((c.requested_pos - before).abs() < 0.05, "{}: from {before}, got {}", d.name, c.requested_pos);
            std::thread::sleep(Duration::from_millis(300));
            if player.on_fallback {
                continue; // listed, but it wouldn't open (in exclusive use)
            }
            assert_eq!(player.state(), State::Playing, "{}", d.name);
            assert!(player.position() > before, "{}: plays on", d.name);
        }
        player.toggle_pause();
        player.set_device(None);
        assert_eq!(player.state(), State::Paused);
        player.stop();
    }

    /// `cargo test --release bench_output_devices -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_output_devices() {
        let _ = output_devices(); // COM start-up
        let t = std::time::Instant::now();
        let list = output_devices();
        println!("listing {} output devices: {:.2} ms", list.len(), t.elapsed().as_secs_f64() * 1e3);
        for d in &list {
            println!("  {}  [{}]", d.name, d.id);
        }
        let mut player = Player::new(Arc::new(|| {}), None);
        for d in &list {
            let t = std::time::Instant::now();
            player.set_device(Some(d.id.clone()));
            println!("open {}: {:.1} ms (fallback: {})", d.name, t.elapsed().as_secs_f64() * 1e3, player.on_fallback);
        }
    }

    /// The system can stop the output and say nothing (an iPhone, for
    /// another app's interruption): the state says Playing and the playhead
    /// stands still. `wake_output` starts it again from the same spot, and
    /// leaves a running output alone. Skipped without a sound card.
    #[test]
    fn a_stopped_output_is_woken_and_plays_on() {
        let p = tmp("wake-output.wav");
        write_wav(&p, 48000, &tone(48000, 6.0, 440.0));
        let mut player = Player::new(Arc::new(|| {}), None);
        if player.device_error.is_some() {
            return;
        }
        player.set_volume_db(MIN_DB);
        player.play(p.clone(), 1.0);
        std::thread::sleep(Duration::from_millis(300));
        // What the system does: the stream stops, no error is reported.
        player.stream.as_ref().unwrap().pause().unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let at = player.position();
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(player.position(), at, "a stopped output moved the playhead");
        assert_eq!(player.state(), State::Playing, "nothing told the player");
        assert!(!player.shared.dead.load(SeqCst));

        player.wake_output().unwrap();
        std::thread::sleep(Duration::from_millis(500));
        let woken = player.position();
        assert!(woken > at + 0.25 && woken < at + 0.75, "plays on from the same spot: {at} then {woken}");

        // Waking an output that runs changes nothing: time passes as before.
        player.wake_output().unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let later = player.position();
        assert!(later > woken + 0.15 && later < woken + 0.55, "{woken} then {later}");
        assert_eq!(player.current.as_ref().unwrap().path, p);
        let _ = std::fs::remove_file(&p);
    }

    /// A rested output plays nothing and is not opened again behind the
    /// caller's back; `wake_output` starts it from the same spot. A sound
    /// that plays can't be rested. Skipped without a sound card.
    #[test]
    fn a_rested_output_plays_nothing_until_it_is_woken() {
        let p = tmp("rest-output.wav");
        write_wav(&p, 48000, &tone(48000, 8.0, 440.0));
        let mut player = Player::new(Arc::new(|| {}), None);
        if player.device_error.is_some() {
            return;
        }
        player.set_volume_db(MIN_DB);
        player.play(p.clone(), 1.0);
        // Asked for and not yet heard, then heard: refused, and it plays on.
        assert!(player.rest_output().is_err(), "rested a sound about to play");
        std::thread::sleep(Duration::from_millis(300));
        assert!(player.rest_output().is_err(), "rested a playing sound");
        assert!(!player.resting);
        let before = player.position();
        std::thread::sleep(Duration::from_millis(200));
        assert!(player.position() > before + 0.1, "a refused rest stopped the sound");

        // Paused: it rests. (WASAPI stops on the stream's own thread.)
        player.toggle_pause();
        std::thread::sleep(Duration::from_millis(100));
        player.rest_output().unwrap();
        assert!(player.resting);
        std::thread::sleep(Duration::from_millis(300));
        let at = player.position();
        // Asked to go on without a wake: nothing plays.
        player.toggle_pause();
        assert_eq!(player.state(), State::Playing);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(player.position(), at, "a rested output played");
        // It dies meanwhile (headphones gone): not opened again while it rests.
        let id = player.shared.stream_id.load(SeqCst);
        player.shared.dead.store(true, SeqCst);
        player.poll();
        assert_eq!(player.shared.stream_id.load(SeqCst), id, "opened again while resting");
        assert!(player.resting);
        player.shared.dead.store(false, SeqCst);

        // Woken: on from the same spot.
        player.wake_output().unwrap();
        assert!(!player.resting);
        std::thread::sleep(Duration::from_millis(500));
        let woken = player.position();
        assert!(woken > at + 0.25 && woken < at + 0.75, "plays on from the same spot: {at} then {woken}");
        // Awake, a dead output is opened again as it always was.
        player.shared.dead.store(true, SeqCst);
        player.poll();
        assert_eq!(player.shared.stream_id.load(SeqCst), id + 1);

        // Nothing loaded: it rests too. Dead by the time a sound is asked
        // for, that play opens nothing (the session is not ours yet, on a
        // phone): the wake opens a new one, and the sound plays from its spot.
        let mut player = Player::new(Arc::new(|| {}), None);
        player.set_volume_db(MIN_DB);
        player.rest_output().unwrap();
        assert!(player.resting);
        // WASAPI stops on the stream's own thread: a sound asked for in the
        // same instant can still get one buffer in (4 of 40 runs under load).
        std::thread::sleep(Duration::from_millis(100));
        let id = player.shared.stream_id.load(SeqCst);
        player.shared.dead.store(true, SeqCst);
        player.play(p.clone(), 1.0);
        std::thread::sleep(Duration::from_millis(300));
        assert!(player.resting && player.shared.stream_id.load(SeqCst) == id, "a play opened an output at rest");
        assert_eq!((player.state(), player.position()), (State::Playing, 1.0));
        player.wake_output().unwrap();
        assert!(!player.resting && !player.shared.dead.load(SeqCst));
        assert_eq!(player.shared.stream_id.load(SeqCst), id + 1);
        std::thread::sleep(Duration::from_millis(500));
        let at = player.position();
        assert!(at > 1.25 && at < 1.75, "the new output plays from the spot: {at}");

        // The route changed while it rested (another rate or channel count):
        // the wake opens an output for it, and a paused sound stays paused
        // where it was.
        player.toggle_pause();
        std::thread::sleep(Duration::from_millis(100));
        let at = player.position();
        player.rest_output().unwrap();
        player.out_ch += 5; // as if it had been opened for another route
        player.wake_output().unwrap();
        assert_eq!(player.shared.stream_id.load(SeqCst), id + 2, "kept an output of another shape");
        assert!(player.out_ch <= 8 && !player.resting);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(player.state(), State::Paused);
        assert!((player.position() - at).abs() < 0.02, "{at} then {}", player.position());
        // The same route: the held output is started, none is opened.
        player.rest_output().unwrap();
        player.wake_output().unwrap();
        assert_eq!(player.shared.stream_id.load(SeqCst), id + 2, "opened an output it had");
        player.toggle_pause();
        std::thread::sleep(Duration::from_millis(400));
        assert!(player.position() > at + 0.2, "{at} then {}", player.position());
        let _ = std::fs::remove_file(&p);
    }

    /// At rest from the start (`start_resting`) no output is opened: not at
    /// the start, not by `poll`, not by a sound that is asked for, sought in
    /// or paused. The first wake opens one, and the sound plays from where
    /// it then stands. Skipped without a sound card.
    #[test]
    fn at_rest_from_the_start_nothing_is_opened_until_the_wake() {
        if Player::new(Arc::new(|| {}), None).device_error.is_some() {
            return;
        }
        let p = tmp("start-resting.wav");
        write_wav(&p, 48000, &tone(48000, 8.0, 440.0));
        let mut player = Player::start_resting(Arc::new(|| {}), None);
        let nothing_opened = |player: &Player| player.resting && player.stream.is_none() && player.opening.is_none() && player.shared.stream_id.load(SeqCst) == 0;
        assert!(nothing_opened(&player));
        assert_eq!(player.state(), State::Idle, "nothing was asked for");
        player.set_volume_db(MIN_DB);
        // Asked to play: Playing with a still playhead, and no error (the
        // decoder, which has no output, is not asked).
        player.play(p.clone(), 1.0);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!((player.state(), player.position(), player.error()), (State::Playing, 1.0, None));
        assert!(player.loading() && nothing_opened(&player), "a play opened an output at rest");
        // Sought in, paused, polled: the same.
        player.seek(2.0);
        player.toggle_pause();
        player.poll();
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!((player.state(), player.position(), player.error()), (State::Paused, 2.0, None));
        assert!(nothing_opened(&player));
        player.toggle_pause();
        assert!(player.rest_output().is_err(), "rested a sound about to play");
        // The wake opens one and starts it: from the spot it was moved to.
        player.wake_output().unwrap();
        assert!(player.stream.is_some() && !player.resting && player.device_error.is_none());
        assert_eq!(player.shared.stream_id.load(SeqCst), 1);
        std::thread::sleep(Duration::from_millis(500));
        let woken = player.position();
        assert!(woken > 2.25 && woken < 2.75, "plays from where it stood: {woken}");
        // Awake, a wake opens nothing more.
        player.wake_output().unwrap();
        assert_eq!(player.shared.stream_id.load(SeqCst), 1);
        drop(player);

        // Woken with nothing asked for: open and silent, and a play is heard.
        let mut player = Player::start_resting(Arc::new(|| {}), None);
        player.wake_output().unwrap();
        assert!(player.stream.is_some() && !player.resting);
        assert_eq!(player.state(), State::Idle);
        player.set_volume_db(MIN_DB);
        player.play(p.clone(), 1.0);
        std::thread::sleep(Duration::from_millis(500));
        assert!(player.position() > 1.2, "{}", player.position());
        drop(player);

        // Rested with no output (never woken): still nothing is opened.
        let mut player = Player::start_resting(Arc::new(|| {}), None);
        player.rest_output().unwrap();
        player.play(p.clone(), 1.0);
        assert!(nothing_opened(&player));
        drop(player);

        // `start` is as it was: its output runs without a wake.
        let mut player = Player::start(Arc::new(|| {}), None);
        assert!(!player.resting);
        player.set_volume_db(MIN_DB);
        player.play(p.clone(), 1.0);
        std::thread::sleep(Duration::from_millis(500));
        assert!(player.position() > 1.2, "{}", player.position());
        let _ = std::fs::remove_file(&p);
    }

    /// A wake that finds no device fails and says why, and the player stays
    /// at rest: a play or a seek opens nothing meanwhile and is no error, and
    /// the next wake tries again and plays from the spot asked for last.
    #[test]
    fn a_wake_that_fails_leaves_the_player_at_rest_for_the_next() {
        let sound_card = Player::new(Arc::new(|| {}), None).device_error.is_none();
        let (p, junk) = (tmp("wake-fails.wav"), tmp("wake-fails-junk.wav"));
        write_wav(&p, 48000, &tone(48000, 8.0, 440.0));
        std::fs::write(&junk, b"no sound at all").unwrap();
        let fails = |player: &mut Player| {
            NO_DEVICE.set(true);
            for _ in 0..3 {
                assert_eq!(player.wake_output(), Err("No audio output device".into()));
                assert!(player.resting && player.stream.is_none());
                assert_eq!(player.device_error.as_deref(), Some("No audio output device"));
            }
            NO_DEVICE.set(false);
        };
        // Never open: asked to play, and no wake succeeds.
        let mut player = Player::start_resting(Arc::new(|| {}), None);
        player.set_volume_db(MIN_DB);
        player.play(p.clone(), 1.0);
        fails(&mut player);
        assert_eq!((player.state(), player.position(), player.error()), (State::Playing, 1.0, None));
        if !sound_card {
            return;
        }
        player.wake_output().unwrap();
        assert!(!player.resting && player.device_error.is_none());
        std::thread::sleep(Duration::from_millis(500));
        let at = player.position();
        assert!(at > 1.25 && at < 1.75, "plays from the spot: {at}");

        // The output dies at rest, after a file that failed to open: the
        // next file, sought in before a wake succeeds, isn't given its error.
        player.play(junk.clone(), 0.0);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(player.state(), State::Ended);
        assert!(player.error().is_some());
        player.rest_output().unwrap();
        player.shared.dead.store(true, SeqCst);
        fails(&mut player);
        let id = player.shared.stream_id.load(SeqCst);
        player.play(p.clone(), 1.0);
        player.seek(3.0);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!((player.state(), player.position(), player.error()), (State::Playing, 3.0, None));
        assert!(player.resting && player.shared.stream_id.load(SeqCst) == id, "opened at rest");
        player.wake_output().unwrap();
        std::thread::sleep(Duration::from_millis(500));
        let at = player.position();
        assert!(at > 3.25 && at < 3.75, "plays from the spot: {at}");
        let _ = (std::fs::remove_file(&p), std::fs::remove_file(&junk));
    }

    /// B32: a device lost while paused dropped the sound but kept the
    /// pause: Space then showed ▶ with a frozen playhead and no sound.
    #[test]
    fn device_lost_while_paused_resumes() {
        let p = tmp("paused-device.wav");
        write_wav(&p, 48000, &tone(48000, 5.0, 440.0));
        let mut player = Player::new(Arc::new(|| {}), None);
        if player.device_error.is_some() {
            return;
        }
        player.set_volume_db(MIN_DB);
        player.play(p.clone(), 1.0);
        std::thread::sleep(Duration::from_millis(300));
        player.toggle_pause();
        assert_eq!(player.state(), State::Paused);
        let at = player.position();
        player.shared.dead.store(true, SeqCst);
        player.poll();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(player.state(), State::Paused, "still paused after the device came back");
        assert!((player.position() - at).abs() < 0.05, "same spot: {} vs {at}", player.position());
        player.toggle_pause(); // Space
        std::thread::sleep(Duration::from_millis(500));
        let (state, pos) = (player.state(), player.position());
        player.stop();
        assert!(state == State::Playing && pos > at + 0.2, "{state:?} but stuck at {pos:.3} s (paused at {at:.3} s)");
    }

    /// B42: a NaN volume (from a corrupt config) stuck in the callback's
    /// glide and muted everything for the session, even after 0 dB.
    #[test]
    fn nan_volume_recovers() {
        assert_eq!(db_to_gain(f32::NAN), 1.0);
        assert!((db_to_gain(1000.0) - db_to_gain(MAX_DB)).abs() < 1e-6);
        let p = tmp("nan.wav");
        write_wav(&p, 48000, &vec![16384i16; 48000]);
        let mut h = harness(48000);
        h.tx.send(Cmd::Load { path: p, generation: 2, start: 0.0, end: None }).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        h.shared.volume.set(db_to_gain(f32::NAN));
        render(&mut h, 480);
        h.shared.volume.set(db_to_gain(0.0));
        render(&mut h, 9600);
        assert_eq!(render(&mut h, 480)[100], 0.5);
    }

    /// B50: after a switch the decoder counted the old sound's queued audio
    /// (about to be skipped) as the new one's, so it pushed too little and
    /// slept up to 100 ms: the new sound started late or had 20-100 ms holes.
    /// Rendered in real time, like a device.
    #[test]
    fn a_switch_never_starves_the_new_sound() {
        let a = tmp("gap-a.wav");
        let b = tmp("gap-b.wav");
        write_wav(&a, 48000, &tone(48000, 10.0, 300.0));
        write_wav(&b, 48000, &vec![8000i16; 96000]);
        let level = 8000.0 / 32768.0;
        let mut bad = Vec::new();
        for trial in 0..6u64 {
            let mut h = harness(48000);
            h.tx.send(Cmd::Load { path: a.clone(), generation: 2, start: 0.0, end: None }).unwrap();
            std::thread::sleep(Duration::from_millis(20));
            let t0 = std::time::Instant::now();
            let n_pre = 25 + trial * 7;
            let mut out = Vec::new();
            for k in 0..n_pre + 40 {
                if k == n_pre {
                    h.tx.send(Cmd::Load { path: b.clone(), generation: 3, start: 0.0, end: None }).unwrap();
                    std::thread::sleep(Duration::from_millis(1));
                }
                if let Some(d) = Duration::from_millis(10 * k).checked_sub(t0.elapsed()) {
                    std::thread::sleep(d);
                }
                let o = render(&mut h, 480);
                if k >= n_pre {
                    out.extend(o);
                }
            }
            let first = out.iter().position(|s| (*s - level).abs() < 1e-4).unwrap_or(usize::MAX);
            let after = &out[first.min(out.len())..first.saturating_add(14400).min(out.len())];
            let holes = after.iter().filter(|s| (**s - level).abs() > 1e-4).count();
            if holes > 0 || first > 480 {
                bad.push(format!("trial {trial}: starts at frame {first}, {holes} frames missing in 300 ms"));
            }
        }
        // The bug starved most trials; one slow wake-up of the decoder
        // under a loaded test run is not it.
        assert!(bad.len() <= 1, "{bad:#?}");
    }

    /// Switching 30 times a second among low sines, rendered in real time:
    /// the output never jumps by more than a fade or the sines' own slope
    /// would (a dropout or a cut is a step of up to the full level; before
    /// B50 this reached 0.121 at level 0.125).
    #[test]
    fn rapid_switching_never_clicks() {
        let files: Vec<PathBuf> = [100.0, 150.0, 200.0]
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let p = tmp(&format!("click{i}.wav"));
                let s: Vec<i16> = tone(48000, 2.0, *f).iter().map(|x| x / 4).collect(); // ~0.12 peak
                write_wav(&p, 48000, &s);
                p
            })
            .collect();
        // The bug clicked every time; a load spike in a busy test run gets
        // one more try.
        let mut last = (0.0, 0.0);
        for _attempt in 0..2 {
            let mut h = harness(48000);
            let t0 = std::time::Instant::now();
            let mut out = Vec::new();
            let mut generation = 1;
            for k in 0..60u64 {
                if k % 3 == 0 {
                    generation += 1;
                    let start = (k % 7) as f64 * 0.1;
                    h.tx.send(Cmd::Load { path: files[(k / 3 % 3) as usize].clone(), generation, start, end: None }).unwrap();
                }
                if let Some(d) = Duration::from_millis(10 * k).checked_sub(t0.elapsed()) {
                    std::thread::sleep(d);
                }
                out.extend(render(&mut h, 480));
            }
            let peak = out.iter().fold(0f32, |m, s| m.max(s.abs()));
            let step = out.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0f32, f32::max);
            last = (step, peak);
            if peak > 0.1 && step < 0.01 {
                return;
            }
        }
        panic!("largest step {} (peak {})", last.0, last.1);
    }

    /// B51: with no callback running (device gone), Loads filled the ring and
    /// the decoder spun at 100% CPU: "queued" ignored a full ring.
    #[test]
    fn full_ring_with_stalled_callback_does_not_spin() {
        let a = tmp("spin.wav");
        write_wav(&a, 48000, &tone(48000, 10.0, 300.0));
        let h = harness(48000);
        for g in 0..12u64 {
            h.tx.send(Cmd::Load { path: a.clone(), generation: 2 + g, start: 0.0, end: None }).unwrap();
            std::thread::sleep(Duration::from_millis(40));
        }
        let before = DECODER_SLEEPS.load(Relaxed);
        std::thread::sleep(Duration::from_millis(500));
        let sleeps = DECODER_SLEEPS.load(Relaxed) - before;
        // The pre-B50 fill-level check slept 100 ms at a time here (~5).
        assert!(sleeps >= 2, "decoder spun: {sleeps} sleeps in 500 ms with a full ring");
    }


    /// B61: the callback only looked at the first queued marker, so a queued
    /// End (the old sound fully queued: a short file, a range, a sound's last
    /// 250 ms) hid the Start behind it: the old sound played to its end first.
    #[test]
    fn switch_away_from_a_fully_queued_sound_is_immediate() {
        let mut bad = Vec::new();
        for (name, a_len, a_end) in [("short 0.2 s file", 9600usize, None), ("range 0.1-0.3 s", 48000, Some(0.3))] {
            let a = tmp(&format!("endq-a-{a_len}.wav"));
            let b = tmp("endq-b.wav");
            write_wav(&a, 48000, &vec![4000i16; a_len]);
            write_wav(&b, 48000, &vec![8000i16; 48000]);
            let level = 8000.0 / 32768.0;
            let mut h = harness(48000);
            let start = if a_end.is_some() { 0.1 } else { 0.0 };
            h.tx.send(Cmd::Load { path: a, generation: 2, start, end: a_end }).unwrap();
            std::thread::sleep(Duration::from_millis(30)); // A fully decoded, End queued
            render(&mut h, 480);
            h.tx.send(Cmd::Load { path: b, generation: 3, start: 0.0, end: None }).unwrap();
            std::thread::sleep(Duration::from_millis(30));
            let out = render(&mut h, 14400);
            let first = out.iter().position(|s| (*s - level).abs() < 1e-6);
            println!("{name}: B starts at frame {first:?}, cur_gen {}", h.shared.cur_gen.load(SeqCst));
            if !first.is_some_and(|f| f <= 260) {
                bad.push(format!("{name}: switch took {first:?} frames (want <= 260)"));
            }
        }
        assert!(bad.is_empty(), "{bad:#?}");
    }

    /// B61, paused: a seek behind a queued End waited until unpausing.
    #[test]
    fn paused_seek_in_fully_queued_sound_takes_effect() {
        let a = tmp("endq-pause.wav");
        write_wav(&a, 48000, &(0..9600).map(|i| (i / 48) as i16 * 10).collect::<Vec<i16>>()); // 0.2 s ramp: fully queued, End posted
        let mut h = harness(48000);
        h.tx.send(Cmd::Load { path: a, generation: 2, start: 0.0, end: None }).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        render(&mut h, 480);
        h.shared.paused.store(true, SeqCst);
        render(&mut h, 480);
        h.tx.send(Cmd::Seek { generation: 3, secs: 0.15, keep_range: false }).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        for _ in 0..10 {
            render(&mut h, 480);
        }
        println!("paused seek: cur_gen {} (want 3)", h.shared.cur_gen.load(SeqCst));
        assert_eq!(h.shared.cur_gen.load(SeqCst), 3, "seek held behind the queued End while paused");
    }

    /// B62: a seek's fade-in ramped up over silence while its audio was still
    /// being read, and the sound then came in at full level (a click).
    #[test]
    fn fade_in_is_not_spent_on_silence() {
        let a = tmp("fadein.wav");
        write_wav(&a, 48000, &vec![8000i16; 96000]); // constant 0.244
        let mut worst = 0f32;
        for trial in 0..5u64 {
            let mut h = harness(48000);
            std::thread::sleep(Duration::from_millis(20)); // output installed, idle
            h.tx.send(Cmd::Load { path: a.clone(), generation: 2 + trial, start: 0.5, end: None }).unwrap();
            // The Start marker is queued before the file is even opened: a
            // device buffer rendered right then has no audio for it yet.
            let t = std::time::Instant::now();
            while h.r.markers.slots() == 0 && t.elapsed() < Duration::from_millis(500) {
                std::hint::spin_loop();
            }
            let mut out = render(&mut h, 480);
            std::thread::sleep(Duration::from_millis(30));
            out.extend(render(&mut h, 960));
            assert!(out.iter().any(|s| *s != 0.0), "never played");
            let step = out.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0f32, f32::max);
            worst = worst.max(step);
        }
        assert!(worst < 0.01, "sound entered at full level: step {worst}");
    }

    /// B63: right after a switch or seek the decoder had queued only the
    /// new sound's first packet; a callback landing before the next one
    /// cut it to silence (a click). 100 loads and seeks a second, in real
    /// time, among low sines: no step larger than a fade or the sine's own.
    #[test]
    fn loads_and_seeks_at_key_repeat_never_click() {
        let files: Vec<PathBuf> = [110.0, 165.0]
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let p = tmp(&format!("seekclick{i}.wav"));
                let s: Vec<i16> = tone(44100, 3.0, *f).iter().map(|x| x / 4).collect(); // resampled, ~0.12 peak
                write_wav(&p, 44100, &s);
                p
            })
            .collect();
        let mut last = 0f32;
        for _attempt in 0..2 {
            let mut h = harness(48000);
            let t0 = std::time::Instant::now();
            let mut out = Vec::new();
            for k in 0..100u64 {
                let generation = 2 + k;
                let at = (k * 37 % 25) as f64 * 0.1;
                let cmd = if k % 2 == 0 {
                    Cmd::Load { path: files[(k / 2 % 2) as usize].clone(), generation, start: at, end: None }
                } else {
                    Cmd::Seek { generation, secs: at, keep_range: false }
                };
                h.tx.send(cmd).unwrap();
                if let Some(d) = Duration::from_millis(10 * k).checked_sub(t0.elapsed()) {
                    std::thread::sleep(d);
                }
                out.extend(render(&mut h, 480));
            }
            last = out.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0f32, f32::max);
            if last < 0.01 {
                return;
            }
        }
        panic!("largest step {last}");
    }

    /// B63: a callback right after a Load from an offset found only the
    /// first (trimmed, often short) packet queued and cut to silence.
    #[test]
    fn first_callback_after_a_seek_never_runs_dry() {
        let p = tmp("firstcb.wav");
        write_wav(&p, 48000, &vec![8000i16; 48000 * 3]);
        let level = 8000.0 / 32768.0;
        let mut cuts = Vec::new();
        let mut h = harness(48000);
        let mut generation = 1;
        for k in 0..60u64 {
            // From silence (stopped): the new sound's Start fires at once.
            generation += 1;
            h.tx.send(Cmd::Stop { generation }).unwrap();
            std::thread::sleep(Duration::from_millis(3));
            render(&mut h, 480);
            let start = 0.013 + k as f64 * 0.0371;
            generation += 1;
            h.tx.send(Cmd::Load { path: p.clone(), generation, start, end: None }).unwrap();
            let t = std::time::Instant::now();
            // Render the moment the new sound's first audio is queued, as an
            // unlucky device callback would.
            while h.r.data.slots() == 0 && t.elapsed() < Duration::from_millis(200) {
                std::hint::spin_loop();
            }
            let out = render(&mut h, 960);
            // Once it sounds, it must not drop back to silence.
            if let Some(on) = out.iter().position(|s| *s != 0.0) {
                let silent = out[on..].iter().filter(|s| **s == 0.0).count();
                if silent > 0 && out.iter().any(|s| (*s - level).abs() < 1e-6) {
                    cuts.push(format!("start {start:.3}: {silent} silent frames after it began"));
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(cuts.len() <= 1, "{cuts:#?}");
    }

    /// A dead device is reopened at most once a second, however fast keys
    /// are pressed (each reopen blocks the UI thread for tens of ms).
    #[test]
    fn dead_device_is_not_reopened_per_key_press() {
        let p = tmp("reopen.wav");
        write_wav(&p, 48000, &tone(48000, 1.0, 440.0));
        let mut player = Player::new(Arc::new(|| {}), None);
        if player.device_error.is_some() {
            return;
        }
        player.set_volume_db(MIN_DB);
        player.reopened_at = None;
        let before = player.shared.stream_id.load(SeqCst);
        for _ in 0..10 {
            player.shared.dead.store(true, SeqCst);
            player.play(p.clone(), 0.0);
        }
        let opened = player.shared.stream_id.load(SeqCst) - before;
        player.stop();
        assert_eq!(opened, 1, "reopened {opened} times for 10 presses");
    }

    /// B64 (from B63): holding a sound's Start until its audio was ready
    /// meant a slow open (cold disk, network share, a virus scan) let the
    /// old sound play out its queue and then cut hard to silence.
    #[test]
    fn slow_open_never_cuts_the_old_sound() {
        let a = tmp("slowopen-a.wav");
        let b = tmp("slowopen-b.wav");
        write_wav(&a, 48000, &vec![8000i16; 48000 * 3]);
        write_wav(&b, 48000, &vec![8000i16; 48000]);
        let mut h = harness(48000);
        h.tx.send(Cmd::Load { path: a, generation: 2, start: 0.0, end: None }).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        let mut out = Vec::new();
        for _ in 0..3 {
            out.extend(render(&mut h, 480));
            std::thread::sleep(Duration::from_millis(10));
        }
        let shared = h.shared.clone();
        let stall = shared.info.lock(); // the decoder stalls right after opening B
        h.tx.send(Cmd::Load { path: b, generation: 3, start: 0.0, end: None }).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        let from = out.len();
        for _ in 0..50 {
            out.extend(render(&mut h, 480));
        }
        drop(stall);
        let w = &out[from - 1..];
        let (at, step) = w
            .windows(2)
            .enumerate()
            .map(|(i, w)| (i, (w[1] - w[0]).abs()))
            .fold((0, 0f32), |m, x| if x.1 > m.1 { x } else { m });
        assert!(step < 0.01, "old sound cut hard to silence {at} frames after the switch: step {step}");
    }

    #[test]
    fn switching_is_click_free_and_immediate() {
        let a = tmp("long.wav");
        let b = tmp("b.wav");
        write_wav(&a, 48000, &tone(48000, 3.0, 300.0));
        write_wav(&b, 48000, &vec![8000i16; 48000]);
        let mut h = harness(48000);
        h.tx.send(Cmd::Load { path: a, generation: 2, start: 0.0, end: None }).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        for _ in 0..10 {
            render(&mut h, 480);
        }
        h.tx.send(Cmd::Load { path: b, generation: 3, start: 0.0, end: None }).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        let out = render(&mut h, 960);
        // Old sound fades over ~5 ms (240 frames), then the new one starts.
        let start = out.iter().position(|s| (*s - 8000.0 / 32768.0).abs() < 1e-6).expect("new sound plays");
        assert!(start <= 260, "switch took {start} frames");
        let max_step = out[..start].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0f32, f32::max);
        assert!(max_step < 0.05, "click during fade: {max_step}");
        assert_eq!(h.shared.cur_gen.load(SeqCst), 3);
    }

    #[test]
    fn resampled_seek_position() {
        let a = tmp("c.wav");
        write_wav(&a, 44100, &tone(44100, 4.0, 1000.0));
        let mut h = harness(48000);
        h.tx.send(Cmd::Load { path: a, generation: 2, start: 0.0, end: None }).unwrap();
        wait_queued(&h, 2, 4800);
        render(&mut h, 4800);
        h.tx.send(Cmd::Seek { generation: 3, secs: 2.0, keep_range: false }).unwrap();
        wait_queued(&h, 3, 4800);
        let out = render(&mut h, 4800);
        assert_eq!(h.shared.cur_gen.load(SeqCst), 3);
        let base = f64::from_bits(h.shared.base_bits.load(SeqCst));
        let frames = h.shared.frames_out.load(SeqCst);
        assert_eq!(base, 2.0);
        assert!(frames > 4000 && frames <= 4800, "{frames}");
        // Resampled 1 kHz tone keeps its level.
        let peak = out[2400..].iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!((peak - 16000.0 / 32768.0).abs() < 0.01, "peak {peak}");
    }

    #[test]
    fn soft_clip_curve() {
        assert_eq!(soft_clip(0.5), 0.5);
        assert_eq!(soft_clip(-0.891), -0.891);
        let mut prev = 0.0;
        for i in 0..4000 {
            let x = i as f32 / 1000.0;
            let y = soft_clip(x);
            assert!(y <= 1.0 && y >= prev, "monotonic and bounded at {x}");
            prev = y;
        }
        // Smooth knee: slope just above the threshold is ~1.
        let d = (soft_clip(0.8915) - soft_clip(0.8914)) / 0.0001;
        assert!((d - 1.0).abs() < 0.05, "slope {d}");
        assert_eq!(db_to_gain(MIN_DB), 0.0);
        assert_eq!(db_to_gain(0.0), 1.0);
        assert!((db_to_gain(12.0) - 3.981).abs() < 1e-3);
    }

    #[test]
    fn volume_glides_and_clips() {
        let p = tmp("v.wav");
        write_wav(&p, 48000, &vec![16384i16; 48000]); // constant 0.5 (-6 dBFS)
        let mut h = harness(48000);
        h.tx.send(Cmd::Load { path: p, generation: 2, start: 0.0, end: None }).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        let a = render(&mut h, 480);
        assert_eq!(a[100], 0.5, "0 dB is bit-exact");
        // +12 dB: 0.5 * 3.98 = 2.0 -> clipped.
        h.shared.volume.set(db_to_gain(12.0));
        h.shared.soft_clip.store(false, SeqCst);
        let b = render(&mut h, 4800);
        assert!(b[1] < 0.6, "volume glides rather than jumps: {}", b[1]);
        assert_eq!(*b.last().unwrap(), 1.0, "hard clip at full scale");
        // Soft knee: 0.5 * 1.9 = 0.95 lands in the knee and is gently reduced.
        h.shared.soft_clip.store(true, SeqCst);
        h.shared.volume.set(1.9);
        // 10 glide time constants, in callback-sized pieces so the
        // decoder (refilling in real time) keeps up.
        let mut c = Vec::new();
        for _ in 0..30 {
            c = render(&mut h, 480);
            std::thread::sleep(Duration::from_millis(10)); // real time
        }
        let y = *c.last().unwrap();
        assert!(y > 0.93 && y < 0.95, "soft knee: {y}");
        h.shared.volume.set(db_to_gain(MIN_DB));
        let mut d = Vec::new();
        for _ in 0..50 {
            d = render(&mut h, 480);
            std::thread::sleep(Duration::from_millis(10)); // real time
        }
        assert_eq!(*d.last().unwrap(), 0.0, "-inf is silence");
    }

    #[test]
    fn seek_inside_range_keeps_its_end_and_loop_start() {
        // A ramp: sample i is i/4, so a value tells the position.
        let p = tmp("rk.wav");
        write_wav(&p, 48000, &(0..96000).map(|i| (i / 4) as i16).collect::<Vec<_>>());
        let at = |s: f32| s * 32768.0 * 4.0 / 48000.0; // seconds of a sample value
        for looping in [false, true] {
            let mut h = harness(48000);
            h.shared.looping.store(looping, SeqCst);
            // Clicking at 0.8 s inside a 0.5–1.0 s selection.
            h.tx.send(Cmd::Load { path: p.clone(), generation: 2, start: 0.5, end: Some(1.0) }).unwrap();
            h.tx.send(Cmd::Seek { generation: 3, secs: 0.8, keep_range: true }).unwrap();
            std::thread::sleep(Duration::from_millis(30));
            let mut got = Vec::new();
            for _ in 0..60 {
                got.extend(render(&mut h, 480));
                if h.shared.finished_gen.load(SeqCst) == 3 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let first = got.iter().position(|s| *s != 0.0).unwrap();
            assert!((at(got[first + 480]) - 0.81).abs() < 0.002, "starts at 0.8 s: {}", at(got[first + 480]));
            if looping {
                // After 0.2 s it goes back to the selection's start, not to 0.8.
                let wrap = got[first + 9600 + 48];
                assert!((at(wrap) - 0.501).abs() < 0.002, "loops back to 0.5 s: {}", at(wrap));
            } else {
                assert_eq!(h.shared.finished_gen.load(SeqCst), 3, "stops at the selection's end");
                let audible = got.iter().rposition(|s| *s != 0.0).unwrap() + 1 - first;
                assert!((audible as i64 - 9600).abs() <= 2, "plays 0.8–1.0 s: {audible}");
            }
        }
    }

    /// After the output was opened again (device unplugged or changed), a
    /// looping selection went back to where playback was at that moment,
    /// not to the selection's start, and a click inside it started it over.
    #[test]
    fn resuming_a_looping_selection_keeps_its_loop_start() {
        let path = tmp("resume.wav");
        write_wav(&path, 48000, &(0..96000).map(|i| (i / 4) as i16).collect::<Vec<_>>());
        let at = |s: f32| s * 32768.0 * 4.0 / 48000.0; // seconds of a sample value
        let mut h = harness(48000);
        h.shared.looping.store(true, SeqCst);
        // A player whose commands go to the harness's decoder, with no
        // device (and none opened: `reopened_at` is a moment ago).
        let mut p = Player {
            opening: None,
            stream: None,
            tx: h.tx.clone(),
            shared: h.shared.clone(),
            out_rate: 48000,
            out_ch: 2,
            next_gen: 1,
            current: None,
            device_error: None,
            reopened_at: Some(std::time::Instant::now()),
            device: None,
            on_fallback: false,
            resting: false,
        };
        // A 0.5–1.0 s selection was looping and had reached 0.8 s.
        let was = Current { generation: 1, path: path.clone(), requested_pos: 0.5, load_gen: 1, end: Some(1.0), range_start: Some(0.5) };
        p.resume(was, 0.8, false);
        let c = p.current.clone().unwrap();
        assert_eq!((c.range_start, c.end), (Some(0.5), Some(1.0)), "still the same selection");
        let mut got = Vec::new();
        for _ in 0..40 {
            got.extend(render(&mut h, 480));
            std::thread::sleep(Duration::from_millis(5));
        }
        let first = got.iter().position(|s| *s != 0.0).expect("it plays");
        assert!((at(got[first + 480]) - 0.81).abs() < 0.002, "goes on from 0.8 s: {}", at(got[first + 480]));
        let wrap = got[first + 9600 + 48];
        assert!((at(wrap) - 0.501).abs() < 0.002, "loops back to 0.5 s: {}", at(wrap));
        // Paused stays paused.
        p.resume(c, 0.7, true);
        assert!(h.shared.paused.load(SeqCst));
        assert_eq!(p.current.as_ref().unwrap().range_start, Some(0.5));
    }

    #[test]
    fn range_playback_stops_at_end_with_fade() {
        let p = tmp("r.wav");
        write_wav(&p, 48000, &vec![16384i16; 96000]); // 2 s of constant 0.5
        let mut h = harness(48000);
        h.tx.send(Cmd::Load { path: p, generation: 2, start: 0.5, end: Some(1.0) }).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        let mut got = Vec::new();
        for _ in 0..100 {
            got.extend(render(&mut h, 480));
            if h.shared.finished_gen.load(SeqCst) == 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10)); // real time, like a device
        }
        assert_eq!(h.shared.finished_gen.load(SeqCst), 2, "range ends");
        let audible = got.iter().rposition(|s| *s != 0.0).unwrap() + 1;
        assert!((audible as i64 - 24000).abs() <= 2, "plays exactly 0.5 s: {audible}");
        assert!(got[audible - 1] < 0.01, "fades out at the end: {}", got[audible - 1]);
        assert_eq!(got[12000], 0.5);
    }

    /// Audio callback cost per device buffer (480 stereo frames at 48 kHz)
    /// with the ring kept full: `cargo test --release bench_render -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_render() {
        let rate = 48000;
        let ch = 2;
        for (name, vol, tap) in [("0 dB", 1.0f32, false), ("-6 dB", 0.5, false), ("+6 dB soft", 2.0, false), ("0 dB + tap", 1.0, true)] {
            let shared = Arc::new(Shared::default());
            shared.volume.set(vol);
            shared.tap.set_on(tap); // the spectrum analyser
            shared.soft_clip.store(true, SeqCst);
            let (mut dp, dc) = rtrb::RingBuffer::new(rate * ch * 2);
            let (mut mp, mc) = rtrb::RingBuffer::new(256);
            let mut r = Renderer {
                data: dc,
                markers: mc,
                ch,
                gain: 0.0,
                step: 1.0 / (rate as f32 * 0.005),
                popped: 0,
                active: false,
                sounding: false,
                end_at: None,
                wrap_at: None,
                shared: shared.clone(),
                scratch: Vec::new(),
                vol,
                vol_coef: vol_coef(rate as u32),
            };
            mp.push(Marker::Start { generation: 2, at: 0, base: 0.0, fade_in: false }).unwrap();
            let chunk: Vec<f32> = (0..480 * ch).map(|i| ((i as f32) * 0.01).sin() * 0.4).collect();
            let mut out = vec![0f32; 480 * ch];
            let iters = 20_000;
            let mut total = Duration::ZERO;
            let mut worst = Duration::ZERO;
            for _ in 0..iters {
                let _ = dp.push_partial_slice(&chunk);
                let t = std::time::Instant::now();
                r.render(&mut out);
                let e = t.elapsed();
                total += e;
                worst = worst.max(e);
            }
            std::hint::black_box(&out);
            println!(
                "render {name:>11}: {:>6.0} ns per 480-frame buffer ({:.2} ns/frame), worst {:?}",
                total.as_nanos() as f64 / iters as f64,
                total.as_nanos() as f64 / (iters * 480) as f64,
                worst
            );
        }
    }

    /// Open to first decoded audio (the keypress-to-sound path), warm cache,
    /// per format: `TOTEMS_AUDIO_LIST=files.txt cargo test --release
    /// bench_open_first -- --ignored --nocapture` (one path per line).
    #[test]
    #[ignore]
    fn bench_open_first() {
        let list = std::fs::read_to_string(std::env::var("TOTEMS_AUDIO_LIST").expect("set TOTEMS_AUDIO_LIST")).unwrap();
        let mut by_ext: std::collections::BTreeMap<String, Vec<(Duration, Duration)>> = Default::default();
        let mut buf = Vec::new();
        for line in list.lines().filter(|l| !l.trim().is_empty()) {
            let p = PathBuf::from(line.trim());
            let _ = std::fs::read(&p); // warm the OS cache
            let t = std::time::Instant::now();
            let mut s = match Source::open(&p) {
                Ok(s) => s,
                Err(e) => {
                    println!("FAIL {e}: {}", p.display());
                    continue;
                }
            };
            let open = t.elapsed();
            let _ = s.next(&mut buf);
            let first = t.elapsed();
            let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            by_ext.entry(ext).or_default().push((open, first));
        }
        for (ext, mut v) in by_ext {
            v.sort_by_key(|x| x.1);
            let pct = |q: f64| v[((v.len() - 1) as f64 * q) as usize].1;
            let open_med = {
                let mut o: Vec<_> = v.iter().map(|x| x.0).collect();
                o.sort();
                o[o.len() / 2]
            };
            println!(
                "{ext:>5} n={:>4}  open median {:>8.2?}  first audio median {:>8.2?}  p90 {:>8.2?}  max {:>8.2?}",
                v.len(),
                open_med,
                pct(0.5),
                pct(0.9),
                pct(1.0)
            );
        }
    }

    /// TOTEMS_AUDIO_DIR=... cargo test decode_dir -- --ignored --nocapture
    #[test]
    #[ignore]
    fn decode_dir() {
        let dir = std::env::var("TOTEMS_AUDIO_DIR").expect("set TOTEMS_AUDIO_DIR");
        for p in crate::index::files_under(std::path::Path::new(&dir)) {
            let t = std::time::Instant::now();
            match Source::open(&p) {
                Ok(mut s) => {
                    let open = t.elapsed();
                    let mut buf = Vec::new();
                    let first = s.next(&mut buf).map(|_| t.elapsed());
                    let mut frames = buf.len() / s.info.channels.max(1);
                    while s.next(&mut buf).is_some() {
                        frames += buf.len() / s.info.channels.max(1);
                    }
                    println!(
                        "{:<32} open {:>6.2?} first {:>6.2?} all {:>7.2?}  {} frames  {:?}  [{}]",
                        p.file_name().unwrap().to_string_lossy(),
                        open,
                        first.unwrap_or_default(),
                        t.elapsed(),
                        frames,
                        s.info.duration,
                        s.info.describe()
                    );
                }
                Err(e) => println!("{:<32} ERROR {e}", p.file_name().unwrap().to_string_lossy()),
            }
        }
    }
}

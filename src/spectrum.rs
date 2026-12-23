//! View › Spectrum: the analyser that pops up over the bottom of the result
//! list, just above the waveform. All of it is here: the tap the audio
//! callback leaves its samples in, the analysis (one FFT a frame, on the UI
//! thread), the motion and the drawing. Its proportions, timings and note
//! names were measured from Liam's reference: see "Spectrum analyser" in
//! `docs/STYLE_GUIDE.md`.
//!
//! Switched off there is no `Spectrum` at all, and the callback does one
//! relaxed atomic load.

use crate::player::State;
use eframe::egui::{self, Color32, FontFamily, FontId, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2, pos2, vec2};
use std::ops::Range;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*, fence};
// rustfft underneath: the codecs' own, so it adds nothing to the build.
use symphonia::core::dsp::{complex::Complex, fft::Fft};

// ------------------------------------------------------------------ the tap

/// Frames the tap holds: twice the longest analysis (`fft_len`), so the
/// callback can't overwrite what the analyser is copying out.
const TAP_FRAMES: usize = 1 << 16;

/// The newest audio sent to the device, kept by the audio callback for the
/// analyser. The one writer overwrites the oldest and never waits; the reader
/// copies out what it wants and never holds the writer up.
#[derive(Default)]
pub struct Tap {
    on: AtomicBool,
    /// One frame a cell: the left sample's bits in the low half, the right's
    /// in the high. Allocated the first time the analyser is switched on.
    ring: OnceLock<Box<[AtomicU64; TAP_FRAMES]>>,
    /// Frames written so far.
    written: AtomicU64,
}

impl Tap {
    /// UI thread: the analyser was switched on or off.
    pub fn set_on(&self, on: bool) {
        if on {
            let cells = || (0..TAP_FRAMES).map(|_| AtomicU64::new(0)).collect::<Vec<_>>();
            let ring = self.ring.get_or_init(|| cells().try_into().expect("TAP_FRAMES cells"));
            ring.iter().for_each(|cell| cell.store(0, Relaxed)); // nothing from last time
        }
        // Release: a callback that sees it on finds the ring wiped already,
        // so the wiping can't land on top of its first samples.
        self.on.store(on, Release);
    }

    /// Audio callback: keep a copy of what's about to go to the device (`out`
    /// is only read). Off, one relaxed load. On, one store a frame: nothing
    /// to allocate, lock or wait for.
    #[inline]
    pub fn write(&self, out: &[f32], ch: usize) {
        if self.on.load(Relaxed) {
            self.copy(out, ch);
        }
    }

    fn copy(&self, out: &[f32], ch: usize) {
        fence(Acquire); // pairs with `set_on`; here, so that off costs nothing
        let Some(ring) = self.ring.get().filter(|_| ch > 0) else { return };
        let mut n = self.written.load(Relaxed);
        for frame in out.chunks_exact(ch) {
            let (l, r) = match frame {
                [l, r] => (*l, *r),
                // Every channel is in one side or the other; mono is in both.
                _ => frame.chunks(2).fold((0.0, 0.0), |(l, r), pair| (l + pair[0], r + pair[pair.len() - 1])),
            };
            let bits = l.to_bits() as u64 | (r.to_bits() as u64) << 32;
            ring[n as usize % TAP_FRAMES].store(bits, Relaxed);
            n = n.wrapping_add(1);
        }
        self.written.store(n, Release);
    }

    #[cfg(test)]
    pub fn frames_written(&self) -> u64 {
        self.written.load(Acquire)
    }

    /// The newest `z.len()` frames, oldest first: left as the real part,
    /// right as the imaginary. False if there's nothing but silence. A sample
    /// that is no number (a broken float file) counts as silence: one of them
    /// in an FFT makes all of it none, a curve dropping to nothing for as
    /// long as the sample stays in view.
    pub fn latest(&self, z: &mut [Complex<f32>]) -> bool {
        let Some(ring) = self.ring.get() else { return false };
        let first = self.written.load(Acquire).wrapping_sub(z.len() as u64);
        let mut any = 0;
        let sample = |bits: u32| Some(f32::from_bits(bits)).filter(|s| s.is_finite()).unwrap_or(0.0);
        for (i, z) in z.iter_mut().enumerate() {
            let bits = ring[first.wrapping_add(i as u64) as usize % TAP_FRAMES].load(Relaxed);
            any |= bits;
            *z = Complex::new(sample(bits as u32), sample((bits >> 32) as u32));
        }
        any & 0x7FFF_FFFF_7FFF_FFFF != 0 // -0.0 is silence too
    }
}

// ------------------------------------------------------------- the analysis

/// Points on the curve, evenly spaced in pitch between these two.
const BANDS: usize = 120;
const LOW_HZ: f32 = 30.0;
const HIGH_HZ: f32 = 16_000.0;
/// The level at the foot of the plot; a full-scale sine reaches the top.
const FLOOR_DB: f32 = -90.0;

/// A height for each band, 0 to 1 of the plot's.
type Curve = [f32; BANDS];

/// The frequency `t` of the way across the plot (0 to 1), and the way back.
fn hz_at(t: f32) -> f32 {
    LOW_HZ * (HIGH_HZ / LOW_HZ).powf(t)
}

fn across(hz: f32) -> f32 {
    (hz / LOW_HZ).ln() / (HIGH_HZ / LOW_HZ).ln()
}

/// How far across the plot the middle of a band is.
fn mid(band: usize) -> f32 {
    (band as f32 + 0.5) / BANDS as f32
}

/// The reference draws the bass a little lower than it is (72% of its height
/// at 30 Hz, all of it from 2.5 kHz up), so it doesn't tower over the rest.
fn weight(t: f32) -> f32 {
    1.0 - 0.28 * (1.0 - t / 0.7).max(0.0).powf(1.5)
}

/// Frames per analysis: 8192 at 44.1 and 48 kHz, about 170 ms, and as long at
/// any other rate, so the picture is the same on every device.
fn fft_len(rate: u32) -> usize {
    (rate as usize * 128 / 1000).next_power_of_two().clamp(1024, TAP_FRAMES / 2)
}

struct Analyser {
    rate: u32,
    fft: Fft,
    /// Blackman, scaled so that a full-scale sine comes out at 1.
    window: Vec<f32>,
    /// The audio, then its spectrum.
    z: Vec<Complex<f32>>,
    /// Each band's bins, and which of them was the strongest.
    bands: Vec<Range<usize>>,
    tops: [usize; BANDS],
}

impl Analyser {
    fn new(rate: u32) -> Self {
        let n = fft_len(rate);
        let window = (0..n).map(|i| {
            let a = std::f64::consts::TAU * i as f64 / n as f64;
            ((0.42 - 0.5 * a.cos() + 0.08 * (2.0 * a).cos()) / (0.21 * n as f64)) as f32
        });
        // Every bin whose width touches the band: at the bottom a bin is
        // wider than a band, and several share one.
        let edge = |band: usize| hz_at(band as f32 / BANDS as f32) * n as f32 / rate as f32 + 0.5;
        let bands = (0..BANDS).map(|b| (edge(b) as usize).clamp(1, n / 2)..(edge(b + 1).ceil() as usize).min(n / 2));
        Self { rate, fft: Fft::new(n), window: window.collect(), z: vec![Complex::default(); n], bands: bands.collect(), tops: [1; BANDS] }
    }

    /// Each band's height in the newest audio: its strongest bin's. False,
    /// and all zero, in silence.
    fn run(&mut self, tap: &Tap, levels: &mut Curve) -> bool {
        *levels = [0.0; BANDS];
        if !tap.latest(&mut self.z) {
            return false;
        }
        for (z, w) in self.z.iter_mut().zip(&self.window) {
            *z *= w;
        }
        self.fft.fft_inplace(&mut self.z);
        for (b, level) in levels.iter_mut().enumerate() {
            let (mut top, mut most) = (self.bands[b].start, 0.0);
            for k in self.bands[b].clone() {
                let power = self.power(k);
                if power > most {
                    (top, most) = (k, power);
                }
            }
            self.tops[b] = top;
            *level = (1.0 - 10.0 * most.log10() / FLOOR_DB).clamp(0.0, 1.0) * weight(mid(b));
        }
        true
    }

    /// The power in bin `k`, the mean of left and right. With one side as the
    /// real part and the other as the imaginary, bins `k` and `n - k` hold
    /// |L|² + |R|² between them: one FFT does for both sides, and a sound
    /// whose sides are out of phase isn't cancelled out as in a mono mix.
    fn power(&self, k: usize) -> f32 {
        let n = self.z.len(); // a power of two: bin 0 is its own mirror
        (self.z[k].norm_sqr() + self.z[(n - k) & (n - 1)].norm_sqr()) * 0.25
    }

    /// The frequency of a band's strongest bin, placed between bins by a
    /// parabola through it and its neighbours.
    fn peak_hz(&self, band: usize) -> f32 {
        if self.bands[band].is_empty() {
            return hz_at(mid(band)); // past the top of what the device plays
        }
        let k = self.tops[band];
        let [a, b, c] = [k - 1, k, k + 1].map(|k| self.power(k).max(1e-20).log10());
        let bend = a - 2.0 * b + c;
        let shift = if bend < 0.0 { (0.5 * (a - c) / bend).clamp(-0.5, 0.5) } else { 0.0 };
        (k as f32 + shift) * self.rate as f32 / self.z.len() as f32
    }
}

// --------------------------------------------------------------- the motion

/// The curve rises at once, and falls to 1/e of its height in this long (s).
const RELEASE: f32 = 0.160;
/// Below this the curve is on the floor (a tenth of a point or so).
const AT_REST: f32 = 0.0005;
/// The peak line falls like a dropped stone, in plot heights per s².
const PEAK_FALL: f32 = 0.5;
/// A trace of the curve is left this often (s). The last two show.
const GHOST_EVERY: f32 = 0.070;

/// Peaks to call out are picked this often (s), the first ones this soon
/// after a sound starts: any sooner and they'd be a blur.
const PICK_EVERY: f32 = 0.400;
const PICK_FIRST: f32 = 0.080;
const CALLOUTS: usize = 3;
/// A peak is called out from this height up, if the curve falls away by this
/// much on both sides of it.
const PICK_MIN: f32 = 0.12;
const PROMINENCE: f32 = 0.01;
/// The head start a peak already called out has over its rivals.
const STICKY: f32 = 0.12;
/// Callouts are at least this many bands apart (more if the boxes need it).
const APART: usize = 16;
/// A box slides to a new peak within this many bands; further, it's a new box.
const SLIDE: usize = 20;
/// While a band's level is within this of the curve (4.5 dB), the sound there
/// now is what the curve shows; lower, the curve is only falling, and the
/// callout keeps the frequency it had.
const HELD_UP: f32 = 0.05;
/// A box closes in on its place with this time constant (s).
const BOX_EASE: f32 = 0.080;

/// A peak called out: its band, and where its box is on the way
/// to its place (`x` across the plot, `row` of the staggered rows).
#[derive(Clone, Copy, Debug)]
struct Callout {
    band: usize,
    x: f32,
    row: f32,
}

struct Motion {
    live: Curve,
    /// The peak line: the height it was last pushed to, and the seconds since.
    held: [(f32, f32); BANDS],
    /// The traces, newest first, and the newest one's age.
    ghosts: [Curve; 2],
    ghost_age: f32,
    /// Left to right.
    callouts: Vec<Callout>,
    pick_age: f32,
}

/// The peak line `held.1` seconds after it was pushed to `held.0`.
fn fallen(held: (f32, f32)) -> f32 {
    (held.0 - 0.5 * PEAK_FALL * held.1 * held.1).max(0.0)
}

impl Motion {
    fn new() -> Self {
        Self { live: [0.0; BANDS], held: [(0.0, 0.0); BANDS], ghosts: [[0.0; BANDS]; 2], ghost_age: 0.0, callouts: Vec::new(), pick_age: PICK_EVERY - PICK_FIRST }
    }

    /// `dt` seconds on, with the bands now at `levels`. Callouts keep `apart`
    /// bands from each other.
    fn step(&mut self, levels: &Curve, dt: f32, apart: usize) {
        let keep = (-dt / RELEASE).exp();
        for ((live, held), level) in self.live.iter_mut().zip(&mut self.held).zip(levels) {
            *live = level.max(*live * keep);
            if *live < AT_REST {
                *live = 0.0;
            }
            held.1 += dt;
            if *live >= fallen(*held) {
                *held = (*live, 0.0);
            }
        }
        self.ghost_age += dt;
        if self.ghost_age >= GHOST_EVERY {
            self.ghost_age %= GHOST_EVERY;
            self.ghosts = [self.live, self.ghosts[0]];
        }
        self.pick_age += dt;
        if self.callouts.is_empty() && self.live.iter().all(|v| *v < PICK_MIN) {
            self.pick_age = PICK_EVERY - PICK_FIRST;
        }
        if self.pick_age >= PICK_EVERY {
            self.pick_age %= PICK_EVERY;
            self.call_out(apart);
        }
        let ease = 1.0 - (-dt / BOX_EASE).exp();
        for (row, c) in self.callouts.iter_mut().enumerate() {
            c.x += (mid(c.band) - c.x) * ease;
            c.row += (row as f32 - c.row) * ease;
        }
    }

    /// Pick the peaks to call out. Each takes over the box nearest to it, the
    /// closest pairs first, so a box slides along with a moving peak.
    fn call_out(&mut self, apart: usize) {
        let old = &self.callouts;
        let now: Vec<usize> = old.iter().map(|c| c.band).collect();
        let bands = pick(&self.live, &now, apart);
        let mut pairs: Vec<(usize, usize, usize)> =
            bands.iter().enumerate().flat_map(|(i, b)| now.iter().enumerate().map(move |(j, o)| (b.abs_diff(*o), i, j))).collect();
        pairs.sort_unstable();
        let mut takes = [None; CALLOUTS];
        for (far, i, j) in pairs {
            if far <= SLIDE && takes[i].is_none() && !takes.contains(&Some(j)) {
                takes[i] = Some(j);
            }
        }
        let callout = |(row, &band): (usize, &usize)| match takes[row] {
            Some(j) => Callout { band, ..old[j] },
            None => Callout { band, x: mid(band), row: row as f32 },
        };
        self.callouts = bands.iter().enumerate().map(callout).collect();
    }

    /// Everything is on the floor: the next frame would look the same.
    fn at_rest(&self) -> bool {
        let flat = |c: &Curve| c.iter().all(|v| *v == 0.0);
        flat(&self.live) && self.ghosts.iter().all(flat) && self.held.iter().all(|h| fallen(*h) == 0.0) && self.callouts.is_empty()
    }
}

/// The bands to call out, left to right: the tallest peaks, `apart` bands or
/// more from each other. Those already called out (`now`) are favoured, or
/// the labels would hop between peaks of much the same height.
fn pick(live: &Curve, now: &[usize], apart: usize) -> Vec<usize> {
    let kept = |i: usize| now.iter().any(|b| b.abs_diff(i) <= 2);
    let score = |i: usize| live[i] + if kept(i) { STICKY } else { 0.0 };
    let mut peaks: Vec<usize> = (0..BANDS).filter(|i| live[*i] >= PICK_MIN).filter_map(|i| peak(live, i)).collect();
    peaks.sort_by(|a, b| score(*b).total_cmp(&score(*a)));
    let mut out: Vec<usize> = Vec::new();
    for i in peaks {
        // One that drifted a band or two closer isn't dropped for it.
        let apart = if kept(i) { apart - 2 } else { apart };
        if out.len() < CALLOUTS && out.iter().all(|b| b.abs_diff(i) >= apart) {
            out.push(i);
        }
    }
    out.sort_unstable();
    out
}

/// The middle of the peak whose highest band is `i`. The curve has to fall
/// away by `PROMINENCE` on both sides before it climbs above it, or it's only
/// a shoulder or a ripple. Low notes have flat tops, several bands to a bin:
/// those bands are all "the top", and it's the last one that counts.
fn peak(live: &Curve, i: usize) -> Option<usize> {
    let top = live[i];
    let left = live[..i].iter().rev().take_while(|v| **v <= top).position(|v| top - v >= PROMINENCE)?;
    let right = live[i + 1..].iter().take_while(|v| **v < top).position(|v| top - v >= PROMINENCE)?;
    Some((2 * i + right - left) / 2)
}

// ---------------------------------------------------------------- the words

/// The nearest note, written as in the reference: its name (C D E F G A B are
/// ハ ニ ホ ヘ ト イ ロ), `#` or `-`, and its octave (A4 is 440 Hz): "ハ#5".
/// In Western letters if no font has the others.
fn note_name(hz: f32, kana: bool) -> String {
    let midi = 69 + (12.0 * (hz / 440.0).log2()).round() as i32;
    let step = midi.rem_euclid(12) as usize;
    let names = if kana { "ハハニニホヘヘトトイイロ" } else { "CCDDEFFGGAAB" };
    let name = names.chars().nth(step).unwrap_or('?');
    let sharp = if matches!(step, 1 | 3 | 6 | 8 | 10) { '#' } else { '-' };
    format!("{name}{sharp}{}", midi.div_euclid(12) - 1)
}

/// "546 Hz", and from 1 kHz "4.2k Hz".
fn fmt_hz(hz: f32) -> String {
    if hz < 999.5 { format!("{hz:.0} Hz") } else { format!("{:.1}k Hz", hz / 1000.0) }
}

// -------------------------------------------------------------- the drawing

/// Every length from here to `AXIS` is in pixels of the reference still, whose
/// analyser is this high. `scale` says how many points one is here: within
/// limits, so the words stay readable in a small window and don't shout in a
/// big one.
const STILL_H: f32 = 285.0;
const SCALE_MIN: f32 = 0.8;
const SCALE_MAX: f32 = 1.25;

/// Round the plot: its sides, the room above (the callouts' boxes stand over
/// the plot's top line) and below, and how far down the frequencies stand.
const SIDES: f32 = 22.0;
const ABOVE: f32 = 18.0;
const BELOW: f32 = 34.0;
const AXIS_FOOT: f32 = 21.0;
/// How thick the lines are: the curve, the peak line, a trace, idle.
const LIVE_LINE: f32 = 3.6;
const PEAK_LINE: f32 = 2.6;
const GHOST_LINE: f32 = 1.6;
const IDLE_LINE: f32 = 2.0;
/// A callout: its box and outline, the least space between two boxes, how far
/// the first one stands over the plot's top line and how much lower each next
/// one hangs, the feet of its two lines of text.
const BOX: Vec2 = vec2(104.5, 51.5);
const BOX_LINE: f32 = 2.6;
const BOX_GAP: f32 = 6.0;
const BOX_RISE: f32 = 10.6;
const STAGGER: f32 = 5.0;
const NOTE_FOOT: f32 = 29.8;
const HZ_FOOT: f32 = 43.8;
/// The line from a box down to its peak, how near the box's corners it comes,
/// and the square on the peak.
const LEADER: f32 = 2.0;
const LEADER_INSET: f32 = 9.0;
const MARKER: f32 = 8.8;
/// Font sizes. The words that only stand by, the frequencies along the foot
/// and the idle hint, never get bigger than this many points.
const NOTE_FONT: f32 = 21.5;
const HZ_FONT: f32 = 10.4;
const AXIS_FONT: f32 = 14.4;
const HINT_FONT: f32 = 14.5;
const QUIET_MAX: f32 = 14.0;

const AXIS: [(f32, &str); 8] =
    [(50.0, "50"), (100.0, "100"), (200.0, "200"), (500.0, "500"), (1e3, "1.0k"), (2e3, "2.0k"), (5e3, "5.0k"), (1e4, "10k")];

/// Points to a pixel of the still, by the analyser's height. In steps, so that
/// dragging the window's edge doesn't fill the glyph atlas with every size in
/// between.
fn scale(height: f32) -> f32 {
    ((height / STILL_H).clamp(SCALE_MIN, SCALE_MAX) * 20.0).round() / 20.0
}

/// The colours it's drawn in, from the app's palette.
pub struct Colors {
    pub bg: Color32,
    /// The black line along the top.
    pub edge: Color32,
    pub fill: Color32,
    /// The curve and the note names.
    pub curve: Color32,
    /// The peak line and the callouts.
    pub accent: Color32,
    pub text: Color32,
    pub dim: Color32,
}

/// The lowest it is drawn, in points.
const LEAST_H: f32 = 90.0;

/// How many whole rows of a list this size stay in view above the analyser.
/// It takes the rest: 4:1 like the reference, but at most two fifths of the
/// list, and no higher than its drawing grows. None if that's too low to draw.
/// `wanted`: the height it was dragged to instead, which leaves three rows
/// of the list at least.
pub fn rows_above(list: Vec2, row_h: f32, wanted: Option<f32>) -> Option<usize> {
    let most = match wanted {
        Some(h) => h.max(LEAST_H + row_h).min(list.y - 3.0 * row_h),
        None => (list.x / 4.0).min(list.y * 0.4).min(STILL_H * SCALE_MAX),
    };
    let rows = ((list.y - most) / row_h).ceil();
    (list.y - rows * row_h >= LEAST_H).then_some(rows as usize)
}

/// What there is to listen to, from the player.
pub struct Source<'a> {
    pub tap: &'a Tap,
    /// The device's sample rate.
    pub rate: u32,
    pub state: State,
    /// Which sound it is (`Current::generation`).
    pub sound: u64,
}

/// The analyser while it's switched on.
pub struct Spectrum {
    analyser: Analyser,
    motion: Motion,
    /// When the last frame was, in egui's seconds.
    time: f64,
    /// `Tap::written` as of the last frame, and how long it's been that (s).
    written: u64,
    stalled: f32,
    /// The `Tap::written` last analysed and what came of it: the same audio
    /// isn't analysed twice.
    analysed: Option<u64>,
    levels: Curve,
    sounding: bool,
    /// Each band's frequency when a sound last held the curve up there.
    hz: Curve,
    /// The sound that has ended, and `Tap::written` when that was first seen.
    ended: Option<(u64, u64)>,
    /// It has died away too: only silence follows, not worth listening to.
    over: bool,
    /// There's a font for the note names; else they're in Western letters.
    kana: bool,
}

impl Spectrum {
    /// `rate` is the device's sample rate. Asking for a kana glyph here loads
    /// the font (`fonts::KANA`), once.
    pub fn new(ctx: &egui::Context, rate: u32) -> Self {
        let kana = ctx.fonts_mut(|f| f.has_glyph(&FontId::new(12.0, FontFamily::Name(crate::fonts::KANA.into())), 'ハ'));
        Self {
            analyser: Analyser::new(rate),
            motion: Motion::new(),
            time: 0.0,
            written: 0,
            stalled: 0.0,
            analysed: None,
            levels: [0.0; BANDS],
            sounding: false,
            hz: std::array::from_fn(|b| hz_at(mid(b))),
            ended: None,
            over: false,
            kana,
        }
    }

    /// There's no room to draw it: forget the curve, or it would be back,
    /// long out of date, when there is.
    pub fn rest(&mut self) {
        self.motion = Motion::new();
    }

    /// One frame in `rect`: listen, move on, draw. True while the next frame
    /// will look different.
    pub fn show(&mut self, ui: &egui::Ui, rect: Rect, colors: &Colors, from: Source) -> bool {
        let Source { tap, rate, state, sound } = from;
        let now = ui.input(|i| i.time);
        // After a rest the last frame may be hours ago: time starts here.
        let dt = if self.motion.at_rest() { 0.0 } else { (now - self.time).clamp(0.0, 0.5) as f32 };
        self.time = now;
        if self.analyser.rate != rate {
            self.analyser = Analyser::new(rate);
            self.analysed = None;
        }
        // A device that has gone away leaves its last moments in the tap.
        let written = tap.written.load(Relaxed);
        self.stalled = if written == self.written { self.stalled + dt } else { 0.0 };
        self.written = written;
        // Paused or stopped, the curve just falls. When a sound ends by
        // itself its last moments are still passing through the window: a
        // short one is at its height only then.
        if state != State::Ended {
            (self.ended, self.over) = (None, false);
        } else if self.ended.is_none_or(|(s, _)| s != sound) {
            (self.ended, self.over) = (Some((sound, written)), false);
        }
        let heard = matches!(state, State::Playing | State::Ended) && self.stalled < 0.25 && !self.over;
        let fresh = heard && self.analysed != Some(written);
        if fresh {
            self.sounding = self.analyser.run(tap, &mut self.levels);
            self.analysed = Some(written);
        }
        let sounding = heard && self.sounding;
        // The callback says a sound has ended just before it hands over the
        // last of it, so silence counts only once there's been more since.
        self.over |= heard && !sounding && self.ended.is_some_and(|(_, at)| at != written);
        let levels = if sounding { self.levels } else { [0.0; BANDS] };
        let s = scale(rect.height());
        let plot = Rect::from_min_max(rect.min + vec2(SIDES, ABOVE) * s, rect.max - vec2(SIDES, BELOW) * s);
        let apart = ((BOX.x + BOX_GAP) * s * BANDS as f32 / plot.width()).ceil() as usize;
        self.motion.step(&levels, dt, apart.max(APART));
        if fresh {
            // Every band that could be called out, not only those that are: a
            // peak may be picked when it's already falling.
            for (b, hz) in self.hz.iter_mut().enumerate() {
                if levels[b] >= PICK_MIN && levels[b] >= self.motion.live[b] - HELD_UP {
                    *hz = self.analyser.peak_hz(b);
                }
            }
        }
        let moving = sounding || state == State::Playing || !self.motion.at_rest();
        self.paint(ui, rect, plot, s, colors, !moving);
        moving
    }

    fn paint(&self, ui: &egui::Ui, rect: Rect, plot: Rect, s: f32, colors: &Colors, idle: bool) {
        let m = &self.motion;
        let painter = ui.painter_at(rect);
        let ppp = ui.ctx().pixels_per_point();
        let snap = |v: f32| (v * ppp).round() / ppp;
        // A length of the still, in whole physical pixels: crisp.
        let whole = |v: f32| (v * s * ppp).round().max(1.0) / ppp;
        let hairline = |y: f32, c: Color32| painter.hline(rect.x_range(), snap(y) + 0.5 / ppp, Stroke::new(1.0 / ppp, c));
        // Centred across, standing on `foot`: the fonts' own line heights put
        // the same digits at different heights.
        let text = |foot: Pos2, words: String, font: FontId, c: Color32| {
            let g = painter.layout_no_wrap(words, font, c);
            let baseline = g.rows.first().and_then(|r| r.glyphs.first().map(|l| r.pos.y + l.pos.y)).unwrap_or(0.0);
            painter.galley(foot - vec2(g.size().x * 0.5, baseline), g, c);
        };
        let bold = |size: f32| FontId::new(size, if self.kana { FontFamily::Name(crate::fonts::KANA.into()) } else { FontFamily::Proportional });
        let quiet = |size: f32| (size * s).round().min(QUIET_MAX);
        let point = |t: f32, v: f32| pos2(plot.left() + t * plot.width(), plot.bottom() - v * plot.height());
        let line = |height: &dyn Fn(usize) -> f32, width: f32, c: Color32| {
            painter.add(Shape::line((0..BANDS).map(|i| point(mid(i), height(i))).collect(), Stroke::new(width * s, c)));
        };

        painter.rect_filled(rect, 0.0, colors.bg);
        hairline(rect.top(), colors.edge);
        for (hz, label) in AXIS {
            text(point(across(hz), 0.0) + vec2(0.0, AXIS_FOOT * s), label.into(), FontId::monospace(quiet(AXIS_FONT)), colors.dim);
        }
        if idle {
            let width = whole(IDLE_LINE);
            painter.hline(plot.x_range(), snap(plot.bottom()) - width * 0.5, Stroke::new(width, colors.dim.gamma_multiply(0.5)));
            let hint = if self.kana { "解析・再生で動きます" } else { "Runs while a sound plays" };
            text(plot.center() + vec2(0.0, 15.5 * s), hint.into(), bold(quiet(HINT_FONT)), colors.dim);
            return;
        }

        // The fill goes down to the plot's bottom corners, so its ends slant.
        let mut fill = egui::Mesh::default();
        fill.reserve_vertices(2 * (BANDS + 2));
        fill.reserve_triangles(2 * (BANDS + 1));
        let tops = (0..BANDS).map(|i| point(mid(i), m.live[i]));
        for top in std::iter::once(plot.left_bottom()).chain(tops).chain(std::iter::once(plot.right_bottom())) {
            let n = fill.vertices.len() as u32;
            fill.colored_vertex(top, colors.fill);
            fill.colored_vertex(pos2(top.x, plot.bottom()), colors.fill);
            if n > 0 {
                fill.add_triangle(n - 2, n - 1, n);
                fill.add_triangle(n - 1, n, n + 1);
            }
        }
        painter.add(Shape::mesh(fill));
        for (corner, i) in [(plot.left_bottom(), 0), (plot.right_bottom(), BANDS - 1)] {
            painter.line_segment([corner, point(mid(i), m.live[i])], Stroke::new(1.0 / ppp, colors.fill)); // smooth
        }
        line(&|i| m.ghosts[1][i], GHOST_LINE, colors.curve.gamma_multiply(0.15));
        line(&|i| m.ghosts[0][i], GHOST_LINE, colors.curve.gamma_multiply(0.26));
        line(&|i| fallen(m.held[i]), PEAK_LINE, colors.accent);
        line(&|i| m.live[i], LIVE_LINE, colors.curve);

        // Each box is over its peak, unless that's too near the panel's edge
        // or the next box, or it's still on its way there. No boxes in a very
        // low window: they'd hide the peaks they point at.
        let (size, gap, inset) = (BOX * s, BOX_GAP * s, LEADER_INSET * s);
        if plot.height() < 2.0 * size.y {
            return;
        }
        let leader = whole(LEADER);
        let marker = leader + 2.0 * whole((MARKER - LEADER) * 0.5);
        let mut left = rect.left() + gap;
        for (i, c) in m.callouts.iter().enumerate() {
            let hz = self.hz[c.band];
            let peak = point(mid(c.band), m.live[c.band]);
            let peak = pos2(snap(peak.x - leader * 0.5) + leader * 0.5, peak.y);
            let after = (m.callouts.len() - i) as f32 * (size.x + gap);
            let x = (point(c.x, 0.0).x - size.x * 0.5).min(rect.right() - after).max(left);
            left = x + size.x + gap;
            let r = Rect::from_min_size(pos2(snap(x), snap(plot.top() + (STAGGER * c.row - BOX_RISE) * s)), vec2(snap(size.x), snap(size.y)));
            // Straight down wherever the peak is under the box.
            let from = pos2(peak.x.clamp(r.left() + inset, r.right() - inset), r.bottom());
            painter.line_segment([from, peak], Stroke::new(leader, colors.accent));
            painter.rect_filled(Rect::from_center_size(peak, Vec2::splat(marker)), 0.0, colors.accent);
            painter.rect(r, 0.0, colors.bg, Stroke::new(whole(BOX_LINE), colors.accent), StrokeKind::Inside);
            text(r.center_top() + vec2(0.0, NOTE_FOOT * s), note_name(hz, self.kana), bold((NOTE_FONT * s).round()), colors.curve);
            text(r.center_top() + vec2(0.0, HZ_FOOT * s), fmt_hz(hz), FontId::monospace((HZ_FONT * s).round().max(10.0)), colors.text.gamma_multiply(0.8));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    const RATES: [u32; 5] = [44_100, 48_000, 88_200, 96_000, 192_000];

    /// A tap that has just heard `f(t)`, left and right at `t` seconds.
    fn tap_of(rate: u32, f: impl Fn(f32) -> (f32, f32)) -> Tap {
        let tap = Tap::default();
        tap.set_on(true);
        let out: Vec<f32> = (0..fft_len(rate)).map(|i| f(i as f32 / rate as f32)).flat_map(|(l, r)| [l, r]).collect();
        tap.write(&out, 2);
        tap
    }

    /// A tap that has just heard white noise.
    fn noise(rate: u32) -> Tap {
        let seed = std::cell::Cell::new(1u32);
        let next = || {
            seed.set(seed.get().wrapping_mul(1_664_525).wrapping_add(1_013_904_223));
            seed.get() as f32 / u32::MAX as f32 - 0.5
        };
        tap_of(rate, |_| (next(), next()))
    }

    /// The curve of straight-sided hills: (band, height, fall per band).
    fn hills(hills: &[(usize, f32, f32)]) -> Curve {
        std::array::from_fn(|i| hills.iter().map(|(b, h, fall)| h - fall * b.abs_diff(i) as f32).fold(0.0, f32::max))
    }

    #[test]
    fn a_tap_that_is_off_does_nothing() {
        let tap = Tap::default();
        tap.write(&[0.5; 960], 2);
        assert_eq!(tap.written.load(SeqCst), 0);
        assert!(tap.ring.get().is_none(), "nothing allocated");
        assert!(!tap.latest(&mut [Complex::default(); 64]));
    }

    #[test]
    fn the_tap_keeps_the_newest_frames_in_order() {
        let tap = Tap::default();
        tap.set_on(true);
        // Past the end of the ring, in blocks that don't divide it.
        let frames = TAP_FRAMES + 12_345;
        let out: Vec<f32> = (0..frames).flat_map(|i| [i as f32, -(i as f32)]).collect();
        out.chunks(2 * 441).for_each(|block| tap.write(block, 2));
        let mut z = vec![Complex::default(); 8192];
        assert!(tap.latest(&mut z));
        for (i, z) in z.iter().enumerate() {
            let want = (frames - 8192 + i) as f32;
            assert_eq!((z.re, z.im), (want, -want));
        }
        // Switched off and on again: nothing is left of it.
        tap.set_on(false);
        tap.write(&[1.0; 64], 2);
        tap.set_on(true);
        assert!(!tap.latest(&mut z));
    }

    #[test]
    fn every_channel_reaches_the_tap() {
        let mut z = [Complex::default(); 1];
        let tap = Tap::default();
        tap.set_on(true);
        tap.write(&[0.5; 4], 0); // no such device, but it must not panic
        assert_eq!(tap.written.load(SeqCst), 0);
        for (frame, want) in [(&[0.25][..], (0.25, 0.25)), (&[0.1, 0.2], (0.1, 0.2)), (&[1.0, 2.0, 4.0, 8.0, 16.0, 32.0], (21.0, 42.0))] {
            let tap = Tap::default();
            tap.set_on(true);
            tap.write(frame, frame.len());
            assert!(tap.latest(&mut z));
            assert_eq!((z[0].re, z[0].im), want, "{} channels", frame.len());
        }
    }

    /// One NaN or infinite sample took the whole curve to the floor.
    #[test]
    fn a_broken_sample_does_not_blank_the_curve() {
        let curve = |bad: Option<f32>| {
            let tap = Tap::default();
            tap.set_on(true);
            let mut x: Vec<f32> = (0..32_768).map(|i| (i as f32 * 0.13).sin() * 0.5).collect();
            if let Some(b) = bad {
                x[30_001] = b;
            }
            tap.write(&x, 2);
            let (mut a, mut levels) = (Analyser::new(48_000), [0.0; BANDS]);
            assert!(a.run(&tap, &mut levels));
            levels
        };
        let clean = curve(None);
        let top = |c: &Curve| c.iter().copied().fold(0f32, f32::max);
        assert!(top(&clean) > 0.8);
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let got = curve(Some(bad));
            assert!((top(&got) - top(&clean)).abs() < 0.01, "{bad}: {} for {}", top(&got), top(&clean));
        }
    }

    #[test]
    fn a_tone_shows_where_and_as_high_as_it_should() {
        for rate in RATES {
            let mut a = Analyser::new(rate);
            let mut levels = [0.0; BANDS];
            for hz in [41.2, 146.8, 440.0, 1000.0, 5000.0, 12_000.0] {
                let tap = tap_of(rate, |t| [0.1 * (TAU * hz * t).sin(); 2].into());
                assert!(a.run(&tap, &mut levels));
                let top = levels.iter().fold(0.0, |a: f32, b| a.max(*b));
                let b = peak(&levels, levels.iter().rposition(|v| *v == top).unwrap()).unwrap();
                assert!((across(hz) - mid(b)).abs() * BANDS as f32 <= 1.5, "{hz} Hz at {rate}: band {b}");
                // -20 dB, or up to 1.1 less when it's between two bins.
                let db = (levels[b] / weight(mid(b)) - 1.0) * -FLOOR_DB;
                assert!((-21.2..=-19.9).contains(&db), "{hz} Hz at {rate}: {db} dB");
                assert!((a.peak_hz(b) / hz - 1.0).abs() < 0.004, "{hz} Hz at {rate}: {}", a.peak_hz(b));
            }
        }
    }

    /// Mixed to mono first, a wide sound would show as silence.
    #[test]
    fn sides_out_of_phase_do_not_cancel() {
        let tone = |t: f32| 0.1 * (TAU * 440.0 * t).sin();
        let mut a = Analyser::new(48_000);
        let mut run = |f: &dyn Fn(f32) -> (f32, f32)| {
            let mut levels = [0.0; BANDS];
            a.run(&tap_of(48_000, f), &mut levels);
            levels[(across(440.0) * BANDS as f32) as usize]
        };
        let same = run(&|t| (tone(t), tone(t)));
        assert!((run(&|t| (tone(t), -tone(t))) - same).abs() < 1e-4);
        // One side alone is half the power: 3 dB down.
        let one = run(&|t| (tone(t), 0.0));
        assert!(((same - one) / weight(across(440.0)) * -FLOOR_DB - 3.0).abs() < 0.1, "{one} for {same}");
    }

    #[test]
    fn the_bands_cover_the_scale_without_a_gap() {
        for rate in RATES {
            let a = Analyser::new(rate);
            let bin = |hz: f32| (hz * a.z.len() as f32 / rate as f32).round() as usize;
            assert!(a.bands[0].contains(&bin(LOW_HZ)) && a.bands[BANDS - 1].contains(&bin(HIGH_HZ)));
            for (i, b) in a.bands.iter().enumerate() {
                assert!(b.contains(&bin(hz_at(mid(i)))) && b.end <= a.z.len() / 2, "band {i} at {rate}: {b:?}");
            }
            assert!(a.bands.windows(2).all(|w| w[0].start <= w[1].start && w[1].start <= w[0].end));
        }
    }

    /// A headset in call mode has no top end to show; nothing is made up.
    #[test]
    fn a_device_at_16_khz_leaves_the_top_empty() {
        let mut a = Analyser::new(16_000);
        let mut levels = [0.0; BANDS];
        assert!(a.run(&noise(16_000), &mut levels));
        let nyquist = (across(8000.0) * BANDS as f32) as usize;
        assert!(levels[..nyquist].iter().all(|v| *v > 0.0) && levels[nyquist + 1..].iter().all(|v| *v == 0.0));
    }

    /// From a telephone's to the fastest converters': at 768 kHz the lowest
    /// band starts at bin 1, which has only the DC bin below it.
    #[test]
    fn every_device_rate_works() {
        for rate in [8000, 11_025, 16_000, 22_050, 32_000, 44_100, 48_000, 88_200, 96_000, 176_400, 192_000, 352_800, 384_000, 705_600, 768_000] {
            let mut a = Analyser::new(rate);
            let mut levels = [0.0; BANDS];
            assert!(a.run(&noise(rate), &mut levels), "{rate}");
            for (b, level) in levels.iter().enumerate() {
                let hz = a.peak_hz(b);
                assert!((0.0..=1.0).contains(level) && hz > 0.0 && hz < 20_000.0, "band {b} at {rate}: {level}, {hz} Hz");
            }
        }
    }

    /// Labels read off the frames of the reference, and the octaves' ends.
    #[test]
    fn notes_are_named_as_in_the_reference() {
        for (hz, name) in [
            (38.0, "ニ#1"), (41.0, "ホ-1"), (44.0, "ヘ-1"), (47.0, "ヘ#1"), (50.0, "ト-1"), (79.0, "ニ#2"), (88.0, "ヘ-2"),
            (91.0, "ヘ#2"), (108.0, "イ-2"), (146.0, "ニ-3"), (193.0, "ト-3"), (204.0, "ト#3"), (215.0, "イ-3"), (546.0, "ハ#5"),
            (1300.0, "ホ-6"), (4200.0, "ハ-8"), (5000.0, "ニ#8"), (6700.0, "ト#8"), (6900.0, "イ-8"), (7800.0, "ロ-8"),
            (440.0, "イ-4"), (246.94, "ロ-3"), (261.63, "ハ-4"), (466.16, "イ#4"),
        ] {
            assert_eq!(note_name(hz, true), name, "{hz} Hz");
        }
        assert_eq!([546.0, 440.0, 246.94].map(|hz| note_name(hz, false)), ["C#5", "A-4", "B-3"]);
        assert_eq!([37.6, 546.2, 999.4, 999.6, 4186.0, 15_900.0].map(fmt_hz), ["38 Hz", "546 Hz", "999 Hz", "1.0k Hz", "4.2k Hz", "15.9k Hz"]);
    }

    #[test]
    fn the_three_tallest_peaks_are_called_out() {
        // 75 is third, but too near 70 for its box.
        let live = hills(&[(10, 0.5, 0.03), (30, 0.7, 0.03), (50, 0.6, 0.03), (70, 0.68, 0.04), (75, 0.65, 0.04), (100, 0.1, 0.03)]);
        assert_eq!(pick(&live, &[], APART), [30, 50, 70]);
        // On a narrow panel the boxes need more room.
        assert_eq!(pick(&live, &[], 25), [30, 70]);
        // One that's called out keeps its place against a slightly taller one.
        assert_eq!(pick(&live, &[11], APART), [10, 30, 70]);
        assert_eq!(pick(&[0.0; BANDS], &[], APART), []);
    }

    #[test]
    fn a_peak_falls_away_on_both_sides() {
        // A step on the way up, and a ripple, aren't peaks.
        let mut live = hills(&[(60, 0.8, 0.02)]);
        live[40] = live[39] + 0.001;
        live[41] = live[40] - 0.002;
        assert_eq!((0..BANDS).filter_map(|i| peak(&live, i)).collect::<Vec<_>>(), [60]);
        // The ends of the scale have only one side.
        assert_eq!(peak(&hills(&[(0, 0.8, 0.02)]), 0), None);
        // Four bands sharing a bin, a hair apart: the middle of them.
        let mut live = hills(&[(20, 0.8, 0.2)]);
        live[17..=20].copy_from_slice(&[0.791, 0.794, 0.797, 0.8]);
        assert_eq!((0..BANDS).filter_map(|i| peak(&live, i)).collect::<Vec<_>>(), [18]);
    }

    #[test]
    fn the_curve_falls_alike_at_any_frame_rate() {
        for fps in [30, 60, 144] {
            let mut m = Motion::new();
            m.step(&[0.8; BANDS], 0.01, APART);
            assert_eq!((m.live[7], fallen(m.held[7])), (0.8, 0.8), "up at once");
            (0..fps / 2).for_each(|_| m.step(&[0.0; BANDS], 1.0 / fps as f32, APART));
            let half = (0.8 * (-0.5 / RELEASE).exp(), 0.8 - 0.5 * PEAK_FALL * 0.25);
            assert!((m.live[7] - half.0).abs() < 1e-4 && (fallen(m.held[7]) - half.1).abs() < 1e-4, "{fps} fps");
        }
    }

    #[test]
    fn a_box_slides_along_with_its_peak() {
        let mut m = Motion::new();
        let hill = |b| hills(&[(b, 0.6, 0.05)]);
        let mut run = |b: usize, secs: f32| {
            (0..(secs * 60.0).round() as usize).for_each(|_| m.step(&hill(b), 1.0 / 60.0, APART));
            m.callouts.clone()
        };
        assert!(run(40, 0.05).is_empty(), "too soon to tell");
        let first = run(40, 0.1);
        assert_eq!((first.len(), first[0].band, first[0].x), (1, 40, mid(40)), "appears in its place");
        // Steps to a peak nearby at the next pick, and gets there in time.
        let next = (0..60).map(|_| run(50, 1.0 / 60.0)[0]).collect::<Vec<_>>();
        let moved = next.iter().position(|c| c.band == 50).unwrap();
        assert!(next[moved].x < mid(43) && next[moved + 1].x > next[moved].x && (next[59].x - mid(50)).abs() < 1e-3);
        // Too far to be the same peak: a new box, in place at once.
        let far = (0..60).map(|_| run(100, 1.0 / 60.0)).find(|c| c.iter().any(|c| c.band == 100)).unwrap();
        assert_eq!(far.last().unwrap().x, mid(100));
    }

    /// It stands on the waveform's edge and ends between two rows.
    #[test]
    fn whole_rows_stay_in_view_above_it() {
        assert_eq!(rows_above(vec2(2536.0, 1118.0), 19.0, None), Some(41), "maximised, 4K at 150 %");
        assert_eq!(rows_above(vec2(1076.0, 427.0), 19.0, None), Some(14), "the window it starts with");
        assert_eq!(rows_above(vec2(560.0, 230.0), 19.0, None), None, "no room");
        // Dragged: as asked to the row, no lower than it can be drawn, and
        // three rows of the list are left.
        let h = |wanted: f32| rows_above(vec2(2536.0, 1118.0), 19.0, Some(wanted)).map(|r| 1118.0 - r as f32 * 19.0);
        assert_eq!(h(600.0), Some(586.0));
        assert_eq!(h(0.0), Some(92.0));
        assert_eq!(h(5000.0), Some(1118.0 - 3.0 * 19.0));
        assert_eq!(rows_above(vec2(560.0, 130.0), 19.0, Some(300.0)), None, "no room");
        for (x, y) in (300..4000).step_by(37).flat_map(|x| (60..2000).step_by(7).map(move |y| (x as f32, y as f32 + 0.4))) {
            let Some(rows) = rows_above(vec2(x, y), 19.0, None) else { continue };
            let h = y - rows as f32 * 19.0;
            let most = (x / 4.0).min(y * 0.4).min(STILL_H * SCALE_MAX);
            assert!(h >= 90.0 && h <= most && h > most - 19.0, "{h} high over {x} x {y}");
        }
    }

    #[test]
    fn the_drawing_grows_with_it_within_limits() {
        assert_eq!([90.0, 200.0, STILL_H, 320.0, 356.0, 900.0].map(scale), [0.8, 0.8, 1.0, 1.1, 1.25, 1.25]);
    }

    /// A frame of the analyser, as the app draws it: whether it wants another.
    fn frame(ctx: &egui::Context, s: &mut Spectrum, tap: &Tap, state: State, time: f64) -> (bool, egui::FullOutput) {
        frame_in(ctx, vec2(1076.0, 212.0), s, tap, state, time)
    }

    fn frame_in(ctx: &egui::Context, size: Vec2, s: &mut Spectrum, tap: &Tap, state: State, time: f64) -> (bool, egui::FullOutput) {
        frame_of(ctx, size, s, Source { tap, rate: 48_000, state, sound: 1 }, time)
    }

    fn frame_of(ctx: &egui::Context, size: Vec2, s: &mut Spectrum, from: Source, time: f64) -> (bool, egui::FullOutput) {
        let rect = Rect::from_min_size(pos2(12.0, 300.0), size);
        let c = |v| Color32::from_gray(v);
        let colors = Colors { bg: c(31), edge: c(0), fill: c(62), curve: c(255), accent: Color32::LIGHT_BLUE, text: c(230), dim: c(154) };
        let (mut more, mut from) = (false, Some(from));
        let raw = egui::RawInput { time: Some(time), screen_rect: Some(Rect::from_min_size(Pos2::ZERO, rect.max.to_vec2())), ..Default::default() };
        let out = ctx.run_ui(raw, |ui| if let Some(from) = from.take() { more = s.show(ui, rect, &colors, from) });
        (more, out)
    }

    /// However long nothing moved before: the first ones to show up at once
    /// would be the start of the sound, not the sound.
    #[test]
    fn the_first_callouts_wait_after_a_rest_too() {
        let ctx = egui::Context::default();
        let _ = ctx.run_ui(Default::default(), |_| {});
        let tap = tap_of(48_000, |t| [0.5 * (TAU * 440.0 * t).sin(); 2].into());
        let mut s = Spectrum::new(&ctx, 48_000);
        for start in [10.0, 1000.0] {
            let mut boxes = |ms: f64, tap: &Tap, state| {
                tap.written.fetch_add(TAP_FRAMES as u64, Relaxed); // the device is running
                frame(&ctx, &mut s, tap, state, start + ms / 1000.0);
                s.motion.callouts.len()
            };
            let playing: Vec<usize> = (0..8).map(|i| boxes(i as f64 * 1000.0 / 60.0, &tap, State::Playing)).collect();
            assert_eq!(playing, [0, 0, 0, 0, 0, 1, 1, 1], "from 80 ms on");
            (0..300).for_each(|i| _ = boxes(200.0 + i as f64 * 1000.0 / 60.0, &tap, State::Idle));
            assert!(s.motion.at_rest());
        }
    }

    /// Whatever the window's size and wherever the peaks are.
    #[test]
    fn the_boxes_stay_in_the_panel_and_clear_of_each_other() {
        let ctx = egui::Context::default();
        let _ = ctx.run_ui(Default::default(), |_| {});
        for size in [vec2(360.0, 90.0), vec2(500.0, 125.0), vec2(620.0, 155.0), vec2(1076.0, 212.0), vec2(2536.0, 351.0)] {
            for hz in [[33.0, 80.0, 200.0], [60.0, 75.0, 15_000.0], [3000.0, 9000.0, 15_000.0], [500.0, 900.0, 1500.0]] {
                let tap = tap_of(48_000, |t| [hz.map(|hz| 0.2 * (TAU * hz * t).sin()).iter().sum(); 2].into());
                let mut s = Spectrum::new(&ctx, 48_000);
                let mut shapes = Vec::new();
                for i in 0..90 {
                    tap.written.fetch_add(TAP_FRAMES as u64, Relaxed); // the device is running
                    shapes = frame_in(&ctx, size, &mut s, &tap, State::Playing, i as f64 / 60.0).1.shapes;
                }
                let panel = Rect::from_min_size(pos2(12.0, 300.0), size);
                let boxes: Vec<Rect> = shapes
                    .iter()
                    .filter_map(|c| match &c.shape {
                        Shape::Rect(r) if r.stroke.color == Color32::LIGHT_BLUE && r.stroke.width > 0.0 => Some(r.rect),
                        _ => None,
                    })
                    .collect();
                // None in the lowest panel, where they'd hide the curve.
                let shown = if size.y < 120.0 { 0 } else { s.motion.callouts.len() };
                assert!(!s.motion.callouts.is_empty() && boxes.len() == shown, "{size}, {hz:?}: {boxes:?}");
                assert!(boxes.iter().all(|b| panel.contains_rect(*b)), "{size}, {hz:?}: {boxes:?} in {panel}");
                assert!(boxes.windows(2).all(|w| w[0].right() < w[1].left()), "{size}, {hz:?}: {boxes:?}");
            }
        }
    }

    /// An idle app must not repaint: only a sound, or curves still falling
    /// after one, ask for the next frame.
    #[test]
    fn it_only_asks_for_frames_while_something_moves() {
        let ctx = egui::Context::default();
        let _ = ctx.run_ui(Default::default(), |_| {});
        let silence = [0.0; 2 * 800];
        for (state, still_heard) in [(State::Paused, false), (State::Ended, true), (State::Idle, false)] {
            let tap = tap_of(48_000, |t| [0.5 * (TAU * 440.0 * t).sin(); 2].into());
            let mut s = Spectrum::new(&ctx, 48_000);
            assert!(!frame(&ctx, &mut s, &Tap::default(), State::Idle, 0.0).0, "nothing yet");
            assert!(frame(&ctx, &mut s, &tap, State::Playing, 0.1).0);
            let top = s.motion.live.iter().fold(0.0f32, |a, b| a.max(*b));
            assert!(top > 0.8);
            assert!(frame(&ctx, &mut s, &tap, state, 0.1 + 1.0 / 60.0).0, "falling");
            assert_eq!(s.motion.live.contains(&top), still_heard, "{state:?}");
            // The device may keep going (in silence) or not: it stops anyway.
            for device in [true, false] {
                let mut frames = (0..600).map(|i| {
                    if device {
                        tap.write(&silence, 2);
                    }
                    frame(&ctx, &mut s, &tap, state, 1.0 + i as f64 / 60.0).0
                });
                let falling = frames.by_ref().take_while(|more| *more).count();
                assert!(falling < 150, "{state:?}: {falling} frames");
                assert!(frames.all(|more| !more), "{state:?}: and it stays at rest");
            }
        }
    }

    fn ui() -> egui::Context {
        let ctx = egui::Context::default();
        let _ = ctx.run_ui(Default::default(), |_| {});
        ctx
    }

    fn top(s: &Spectrum) -> f32 {
        s.motion.live.iter().fold(0.0, |a, b| a.max(*b))
    }

    /// Hours without a frame are no sign that the device has gone away: a
    /// short sound that's over by the first one still shows.
    #[test]
    fn a_rest_is_not_a_stall() {
        let ctx = ui();
        let tap = tap_of(48_000, |t| [0.5 * (TAU * 440.0 * t).sin(); 2].into());
        let mut s = Spectrum::new(&ctx, 48_000);
        s.written = tap.written.load(Relaxed);
        assert!(frame(&ctx, &mut s, &tap, State::Ended, 5000.0).0 && top(&s) > 0.8);
        // A device that does go away is still noticed.
        for i in 1..=120 {
            frame(&ctx, &mut s, &tap, State::Playing, 5000.0 + i as f64 / 60.0);
        }
        assert_eq!(top(&s), 0.0);
    }

    /// The same audio isn't analysed twice, and the callouts stay right.
    #[test]
    fn a_frame_without_new_audio_reuses_the_last_analysis() {
        let ctx = ui();
        let tap = tap_of(48_000, |t| [0.5 * (TAU * 440.0 * t).sin(); 2].into());
        let mut s = Spectrum::new(&ctx, 48_000);
        frame(&ctx, &mut s, &tap, State::Playing, 1.0);
        let (live, height) = (s.motion.live, top(&s));
        // Gone from the ring, but the count says there's nothing new in it.
        tap.ring.get().unwrap().iter().for_each(|cell| cell.store(0, Relaxed));
        for i in 1..=10 {
            assert!(frame(&ctx, &mut s, &tap, State::Playing, 1.0 + i as f64 * 0.01).0);
            assert_eq!(s.motion.live, live);
        }
        let band = s.motion.callouts[0].band;
        assert!((s.hz[band] - 440.0).abs() < 1.0 && (s.analyser.peak_hz(band) - 440.0).abs() < 1.0);
        tap.write(&[0.0; 2], 2);
        frame(&ctx, &mut s, &tap, State::Playing, 1.12);
        assert!(top(&s) < height, "new audio is looked at");
        // Another device's rate needs an analysis of its own.
        let tap = tap_of(96_000, |t| [0.5 * (TAU * 440.0 * t).sin(); 2].into());
        let mut s = Spectrum::new(&ctx, 48_000);
        for rate in [48_000, 96_000] {
            frame_of(&ctx, vec2(1076.0, 212.0), &mut s, Source { tap: &tap, rate, state: State::Playing, sound: 1 }, 1.0);
        }
        assert!((s.hz[(across(440.0) * BANDS as f32) as usize] - 440.0).abs() < 2.0);
    }

    /// Ended and died away, the ring isn't read again until something else
    /// plays. The callback reports the end before it hands over the last
    /// block, so silence just after the end isn't the end of it.
    #[test]
    fn after_the_end_it_stops_listening() {
        let ctx = ui();
        let tap = Tap::default();
        tap.set_on(true);
        let blip: Vec<f32> = (0..480).map(|i| 0.5 * (TAU * 1000.0 * i as f32 / 48_000.0).sin()).flat_map(|v| [v, v]).collect();
        let mut s = Spectrum::new(&ctx, 48_000);
        let mut time = 1.0;
        let mut run = |s: &mut Spectrum, block: &[f32], state, sound| {
            tap.write(block, 2);
            time += 0.01;
            frame_of(&ctx, vec2(1076.0, 212.0), s, Source { tap: &tap, rate: 48_000, state, sound }, time).0
        };
        let silence = [0.0; 960];
        run(&mut s, &silence, State::Playing, 1);
        run(&mut s, &silence, State::Ended, 1);
        run(&mut s, &blip, State::Ended, 1);
        // At its height in the middle of the analysis, some 85 ms on.
        (0..8).for_each(|_| _ = run(&mut s, &silence, State::Ended, 1));
        assert!(top(&s) > 0.3 && !s.over, "the last block arrives after the end");
        while run(&mut s, &silence, State::Ended, 1) {}
        assert!(s.over);
        let analysed = s.analysed;
        assert!(!run(&mut s, &silence, State::Ended, 1));
        assert_eq!(s.analysed, analysed, "not looked at");
        // The next sound, even if it's over before a frame saw it play.
        run(&mut s, &blip, State::Ended, 2);
        (0..8).for_each(|_| _ = run(&mut s, &silence, State::Ended, 2));
        assert!(top(&s) > 0.3);
    }

    /// The read-out follows a held note, and while its peak is only falling
    /// keeps the last of it, whatever else is in the band by then.
    #[test]
    fn a_callout_keeps_its_frequency_while_it_falls() {
        let ctx = ui();
        let mut s = Spectrum::new(&ctx, 48_000);
        let mut time = 1.0;
        let mut hear = |s: &mut Spectrum, hz: f32, amp: f32| {
            let tap = tap_of(48_000, |t| [amp * (TAU * hz * t).sin(); 2].into());
            time += 1.0 / 60.0;
            (s.analysed, s.written) = (None, 0); // a tap of its own each time
            frame(&ctx, s, &tap, State::Playing, time);
            s.motion.callouts.first().map(|c| fmt_hz(s.hz[c.band]))
        };
        (0..12).for_each(|_| _ = hear(&mut s, 545.0, 0.5));
        assert_eq!([545.0, 546.0, 547.0].map(|hz| hear(&mut s, hz, 0.5).unwrap()), ["545 Hz", "546 Hz", "547 Hz"]);
        // Something 50 dB lower goes on in the same band.
        for _ in 0..6 {
            assert_eq!(hear(&mut s, 556.0, 0.0015).unwrap(), "547 Hz");
        }
        // Picked while it falls, it still has the frequency it had.
        s.motion.callouts.clear();
        s.motion.pick_age = PICK_EVERY;
        assert_eq!(hear(&mut s, 556.0, 0.0015).unwrap(), "547 Hz");
        assert_eq!(hear(&mut s, 556.0, 0.5).unwrap(), "556 Hz", "a new note is taken up at once");
    }

    #[test]
    fn without_room_the_curve_is_forgotten() {
        let ctx = ui();
        let tap = tap_of(48_000, |t| [0.5 * (TAU * 440.0 * t).sin(); 2].into());
        let mut s = Spectrum::new(&ctx, 48_000);
        (0..10).for_each(|i| _ = frame(&ctx, &mut s, &tap, State::Playing, i as f64 / 60.0));
        assert!(!s.motion.at_rest());
        s.rest();
        assert!(!frame(&ctx, &mut s, &tap, State::Paused, 60.0).0 && s.motion.at_rest());
    }

    /// Analysis at the common rates, and a whole frame (analysis, motion,
    /// drawing, tessellation) on top of an empty one:
    /// `cargo test --release bench_spectrum -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_spectrum() {
        let time = |n: u32, f: &mut dyn FnMut(u32)| {
            let mut each: Vec<f64> = (0..n)
                .map(|i| {
                    let t = std::time::Instant::now();
                    f(i);
                    t.elapsed().as_secs_f64() * 1e6
                })
                .collect();
            each.sort_by(f64::total_cmp);
            (each[each.len() / 2], each[each.len() * 99 / 100])
        };
        let music = |t: f32| {
            let v: f32 = (1..40).map(|k| (TAU * 55.0 * k as f32 * t).sin() / k as f32).sum();
            (0.2 * v, 0.1 * v)
        };
        for rate in [48_000, 96_000, 192_000] {
            let tap = tap_of(rate, music);
            let mut levels = [0.0; BANDS];
            let (new, _) = time(50, &mut |_| drop(std::hint::black_box(Analyser::new(rate))));
            let mut a = Analyser::new(rate);
            let (mid, worst) = time(2000, &mut |_| _ = a.run(&tap, &mut levels));
            println!("analysis at {rate:>6}: {mid:>6.1} us, p99 {worst:>6.1}  ({} points; made in {new:.0} us)", a.z.len());
        }
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx);
        let _ = ctx.run_ui(Default::default(), |_| {});
        let t = std::time::Instant::now();
        let mut s = Spectrum::new(&ctx, 48_000);
        println!("switched on in {:.1} ms (kana: {})", t.elapsed().as_secs_f64() * 1e3, s.kana);
        let tap = tap_of(48_000, music);
        let mut run = |i: u32| {
            tap.write(&[0.1; 2], 2); // the device is running
            let (_, out) = frame(&ctx, &mut s, &tap, State::Playing, i as f64 / 60.0);
            std::hint::black_box(ctx.tessellate(out.shapes, 1.5));
        };
        (0..60).for_each(&mut run);
        let (mid, worst) = time(2000, &mut |i| run(60 + i));
        assert_eq!(s.motion.callouts.len(), CALLOUTS);
        let (empty, _) = time(2000, &mut |_| {
            let out = ctx.run_ui(Default::default(), |_| {});
            std::hint::black_box(ctx.tessellate(out.shapes, 1.5));
        });
        println!("whole frame: {:.0} us, p99 {:.0}  (an empty egui frame, {empty:.0} us, taken off)", mid - empty, worst - empty);
        let (mid, _) = time(2000, &mut |i| {
            let (_, out) = frame(&ctx, &mut s, &tap, State::Playing, 2100.0 / 60.0 + i as f64 * 1e-5);
            std::hint::black_box(ctx.tessellate(out.shapes, 1.5));
        });
        println!("without new audio: {:.0} us", mid - empty);
    }
}

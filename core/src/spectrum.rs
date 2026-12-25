//! The spectrum analyser without its drawing: the analysis (one FFT a frame,
//! on the thread that draws), the motion of the curve, its peak line, its
//! traces and its callouts, and when it listens at all. The desktop draws it
//! in `src/spectrum.rs` (View › Spectrum); a phone draws it its own way from
//! the same numbers. The tap the audio callback leaves its samples in is
//! `tap.rs`. The timings and the note names were measured from Liam's
//! reference: see "Spectrum analyser" in `docs/STYLE_GUIDE.md`.
//!
//! Switched off there is no `Spectrum` at all, and the callback does one
//! relaxed atomic load.

use crate::player::State;
use crate::tap::{TAP_FRAMES, Tap};
use std::ops::Range;
// rustfft underneath: the codecs' own, so it adds nothing to the build.
use symphonia::core::dsp::{complex::Complex, fft::Fft};

// ------------------------------------------------------------- the analysis

/// Points on the curve, evenly spaced in pitch from the first of these two
/// to the second: the curve starts and ends on the plot's sides.
pub const BANDS: usize = 150;
pub const LOW_HZ: f32 = 30.0;
pub const HIGH_HZ: f32 = 16_000.0;
/// The level at the foot of the plot; a full-scale sine reaches the top.
const FLOOR_DB: f32 = -90.0;

/// A height for each band, 0 to 1 of the plot's.
pub type Curve = [f32; BANDS];

/// The frequency `t` of the way across the plot (0 to 1), and the way back.
pub fn hz_at(t: f32) -> f32 {
    LOW_HZ * (HIGH_HZ / LOW_HZ).powf(t)
}

pub fn across(hz: f32) -> f32 {
    (hz / LOW_HZ).ln() / (HIGH_HZ / LOW_HZ).ln()
}

/// How far across the plot the middle of a band is.
pub fn mid(band: usize) -> f32 {
    band as f32 / (BANDS - 1) as f32
}

/// The reference draws the bass a little lower than it is (72% of its height
/// at 30 Hz, all of it from 2.5 kHz up), so it doesn't tower over the rest.
fn weight(t: f32) -> f32 {
    1.0 - 0.28 * (1.0 - t / 0.7).max(0.0).powf(1.5)
}

/// Frames per analysis: 8192 at 44.1 and 48 kHz, about 170 ms, and as long at
/// any other rate, so the picture is the same on every device.
pub fn fft_len(rate: u32) -> usize {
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
        let edge = |band: usize| hz_at((band as f32 - 0.5) / (BANDS - 1) as f32) * n as f32 / rate as f32 + 0.5;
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
pub const CALLOUTS: usize = 3;
/// A peak is called out from this height up, if the curve falls away by this
/// much on both sides of it.
const PICK_MIN: f32 = 0.12;
const PROMINENCE: f32 = 0.01;
/// The head start a peak already called out has over its rivals.
const STICKY: f32 = 0.12;
/// Callouts are at least this many bands apart (more if the boxes need it).
pub const APART: usize = 20;
/// A box slides to a new peak within this many bands; further, it's a new box.
const SLIDE: usize = 25;
/// While a band's level is within this of the curve (4.5 dB), the sound there
/// now is what the curve shows; lower, the curve is only falling, and the
/// callout keeps the frequency it had.
const HELD_UP: f32 = 0.05;
/// A box closes in on its place with this time constant (s).
const BOX_EASE: f32 = 0.080;

/// A peak called out: its band, and where its box is on the way
/// to its place (`x` across the plot, `row` of the staggered rows).
#[derive(Clone, Copy, Debug)]
pub struct Callout {
    pub band: usize,
    pub x: f32,
    pub row: f32,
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
pub fn note_name(hz: f32, kana: bool) -> String {
    let midi = 69 + (12.0 * (hz / 440.0).log2()).round() as i32;
    let step = midi.rem_euclid(12) as usize;
    let names = if kana { "ハハニニホヘヘトトイイロ" } else { "CCDDEFFGGAAB" };
    let name = names.chars().nth(step).unwrap_or('?');
    let sharp = if matches!(step, 1 | 3 | 6 | 8 | 10) { '#' } else { '-' };
    format!("{name}{sharp}{}", midi.div_euclid(12) - 1)
}

/// "546 Hz", and from 1 kHz "4.2k Hz".
pub fn fmt_hz(hz: f32) -> String {
    if hz < 999.5 { format!("{hz:.0} Hz") } else { format!("{:.1}k Hz", hz / 1000.0) }
}

// ------------------------------------------------------------ the listening

/// What there is to listen to, from the player.
pub struct Source<'a> {
    pub tap: &'a Tap,
    /// The device's sample rate.
    pub rate: u32,
    pub state: State,
    /// Which sound it is (`Current::generation`).
    pub sound: u64,
}

/// The analyser while it's switched on: what it has heard, and where the
/// curve, the peak line, the traces and the callouts are now.
pub struct Spectrum {
    analyser: Analyser,
    motion: Motion,
    /// When the last frame was (`now` in `step`).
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
}

impl Spectrum {
    /// `rate` is the device's sample rate.
    pub fn new(rate: u32) -> Self {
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
        }
    }

    /// There's no room to draw it: forget the curve, or it would be back,
    /// long out of date, when there is.
    pub fn rest(&mut self) {
        self.motion = Motion::new();
    }

    /// One frame, at `now` seconds on a clock that only goes forward: listen
    /// and move on. Callouts keep `apart` bands from each other, which is
    /// what the boxes drawn over them need (`APART` at the least). True while
    /// the next frame will look different.
    pub fn step(&mut self, now: f64, from: Source, apart: usize) -> bool {
        let Source { tap, rate, state, sound } = from;
        // After a rest the last frame may be hours ago: time starts here.
        let dt = if self.motion.at_rest() { 0.0 } else { (now - self.time).clamp(0.0, 0.5) as f32 };
        self.time = now;
        if self.analyser.rate != rate {
            self.analyser = Analyser::new(rate);
            self.analysed = None;
        }
        // A device that has gone away leaves its last moments in the tap.
        let written = tap.written();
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
        sounding || state == State::Playing || !self.motion.at_rest()
    }

    /// The curve.
    #[inline]
    pub fn live(&self) -> &Curve {
        &self.motion.live
    }

    /// The peak line over `band`.
    #[inline]
    pub fn peak(&self, band: usize) -> f32 {
        fallen(self.motion.held[band])
    }

    /// The traces the curve left behind, the newest first.
    #[inline]
    pub fn traces(&self) -> &[Curve; 2] {
        &self.motion.ghosts
    }

    /// The peaks called out, left to right: `CALLOUTS` at most.
    #[inline]
    pub fn callouts(&self) -> &[Callout] {
        &self.motion.callouts
    }

    /// The frequency to write over `band`: what a sound last held the curve
    /// up with there.
    #[inline]
    pub fn hz(&self, band: usize) -> f32 {
        self.hz[band]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    const RATES: [u32; 5] = [44_100, 48_000, 88_200, 96_000, 192_000];

    /// The band a frequency is in.
    fn band_of(hz: f32) -> usize {
        (across(hz) * (BANDS - 1) as f32).round() as usize
    }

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
            levels[band_of(440.0)]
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
        let nyquist = band_of(8000.0);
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
        assert!(pick(&[0.0; BANDS], &[], APART).is_empty());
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

    /// A frame as the desktop asks for one in a panel wide enough for its
    /// boxes: whether it wants another.
    fn frame(s: &mut Spectrum, tap: &Tap, state: State, time: f64) -> bool {
        s.step(time, Source { tap, rate: 48_000, state, sound: 1 }, APART)
    }

    fn top(s: &Spectrum) -> f32 {
        s.motion.live.iter().fold(0.0, |a, b| a.max(*b))
    }

    /// However long nothing moved before: the first ones to show up at once
    /// would be the start of the sound, not the sound.
    #[test]
    fn the_first_callouts_wait_after_a_rest_too() {
        let tap = tap_of(48_000, |t| [0.5 * (TAU * 440.0 * t).sin(); 2].into());
        let mut s = Spectrum::new(48_000);
        for start in [10.0, 1000.0] {
            let mut boxes = |ms: f64, tap: &Tap, state| {
                tap.skip(TAP_FRAMES as u64); // the device is running
                frame(&mut s, tap, state, start + ms / 1000.0);
                s.motion.callouts.len()
            };
            let playing: Vec<usize> = (0..8).map(|i| boxes(i as f64 * 1000.0 / 60.0, &tap, State::Playing)).collect();
            assert_eq!(playing, [0, 0, 0, 0, 0, 1, 1, 1], "from 80 ms on");
            (0..300).for_each(|i| _ = boxes(200.0 + i as f64 * 1000.0 / 60.0, &tap, State::Idle));
            assert!(s.motion.at_rest());
        }
    }

    /// Hours without a frame are no sign that the device has gone away: a
    /// short sound that's over by the first one still shows.
    #[test]
    fn a_rest_is_not_a_stall() {
        let tap = tap_of(48_000, |t| [0.5 * (TAU * 440.0 * t).sin(); 2].into());
        let mut s = Spectrum::new(48_000);
        s.written = tap.written();
        assert!(frame(&mut s, &tap, State::Ended, 5000.0) && top(&s) > 0.8);
        // A device that does go away is still noticed.
        for i in 1..=120 {
            frame(&mut s, &tap, State::Playing, 5000.0 + i as f64 / 60.0);
        }
        assert_eq!(top(&s), 0.0);
    }

    /// The same audio isn't analysed twice, and the callouts stay right.
    #[test]
    fn a_frame_without_new_audio_reuses_the_last_analysis() {
        let tap = tap_of(48_000, |t| [0.5 * (TAU * 440.0 * t).sin(); 2].into());
        let mut s = Spectrum::new(48_000);
        frame(&mut s, &tap, State::Playing, 1.0);
        let (live, height) = (s.motion.live, top(&s));
        // Gone from the ring, but the count says there's nothing new in it.
        tap.wipe();
        for i in 1..=10 {
            assert!(frame(&mut s, &tap, State::Playing, 1.0 + i as f64 * 0.01));
            assert_eq!(s.motion.live, live);
        }
        let band = s.motion.callouts[0].band;
        assert!((s.hz[band] - 440.0).abs() < 1.0 && (s.analyser.peak_hz(band) - 440.0).abs() < 1.0);
        tap.write(&[0.0; 2], 2);
        frame(&mut s, &tap, State::Playing, 1.12);
        assert!(top(&s) < height, "new audio is looked at");
        // Another device's rate needs an analysis of its own.
        let tap = tap_of(96_000, |t| [0.5 * (TAU * 440.0 * t).sin(); 2].into());
        let mut s = Spectrum::new(48_000);
        for rate in [48_000, 96_000] {
            s.step(1.0, Source { tap: &tap, rate, state: State::Playing, sound: 1 }, APART);
        }
        assert!((s.hz[band_of(440.0)] - 440.0).abs() < 2.0);
    }

    /// Ended and died away, the ring isn't read again until something else
    /// plays. The callback reports the end before it hands over the last
    /// block, so silence just after the end isn't the end of it.
    #[test]
    fn after_the_end_it_stops_listening() {
        let tap = Tap::default();
        tap.set_on(true);
        let blip: Vec<f32> = (0..480).map(|i| 0.5 * (TAU * 1000.0 * i as f32 / 48_000.0).sin()).flat_map(|v| [v, v]).collect();
        let mut s = Spectrum::new(48_000);
        let mut time = 1.0;
        let mut run = |s: &mut Spectrum, block: &[f32], state, sound| {
            tap.write(block, 2);
            time += 0.01;
            s.step(time, Source { tap: &tap, rate: 48_000, state, sound }, APART)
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
        let mut s = Spectrum::new(48_000);
        let mut time = 1.0;
        let mut hear = |s: &mut Spectrum, hz: f32, amp: f32| {
            let tap = tap_of(48_000, |t| [amp * (TAU * hz * t).sin(); 2].into());
            time += 1.0 / 60.0;
            (s.analysed, s.written) = (None, 0); // a tap of its own each time
            frame(s, &tap, State::Playing, time);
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
        let tap = tap_of(48_000, |t| [0.5 * (TAU * 440.0 * t).sin(); 2].into());
        let mut s = Spectrum::new(48_000);
        (0..10).for_each(|i| _ = frame(&mut s, &tap, State::Playing, i as f64 / 60.0));
        assert!(!s.motion.at_rest());
        s.rest();
        assert!(!frame(&mut s, &tap, State::Paused, 60.0) && s.motion.at_rest());
    }

    /// The analysis at the common rates, and a whole step (analysis and
    /// motion) as it is asked for once a frame. The desktop times its drawing
    /// on top of that (`bench_spectrum` in `src/spectrum.rs`):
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
        let tap = tap_of(48_000, music);
        let mut s = Spectrum::new(48_000);
        let mut run = |i: u32| {
            tap.write(&[0.1; 2], 2); // the device is running
            s.step(i as f64 / 60.0, Source { tap: &tap, rate: 48_000, state: State::Playing, sound: 1 }, APART)
        };
        (0..60).for_each(|i| _ = run(i));
        let (mid, worst) = time(2000, &mut |i| _ = run(60 + i));
        println!("a step with new audio at 48000: {mid:.1} us, p99 {worst:.1}");
    }
}

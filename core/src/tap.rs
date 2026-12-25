//! The spectrum analyser's tap: the newest audio sent to the device, kept by
//! the audio callback for whoever draws it. Off (the default) the callback
//! does one relaxed atomic load.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*, fence};
use symphonia::core::dsp::complex::Complex;

/// Frames the tap holds: twice the longest analysis (`fft_len`), so the
/// callback can't overwrite what the analyser is copying out.
pub const TAP_FRAMES: usize = 1 << 16;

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

    /// Frames written so far, as a count to tell new audio by: whoever draws
    /// it asks once a frame.
    #[inline]
    pub fn written(&self) -> u64 {
        self.written.load(Relaxed)
    }

    /// Tests: the count moves on by `frames` with nothing written, as if the
    /// device were running.
    #[cfg(any(test, feature = "test-support"))]
    pub fn skip(&self, frames: u64) {
        self.written.fetch_add(frames, Relaxed);
    }

    /// Tests: silence in the whole ring, the count as it was.
    #[cfg(any(test, feature = "test-support"))]
    pub fn wipe(&self) {
        self.ring.get().unwrap().iter().for_each(|cell| cell.store(0, Relaxed));
    }

    #[cfg(any(test, feature = "test-support"))]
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

#[cfg(test)]
mod tests {
    use super::*;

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
}

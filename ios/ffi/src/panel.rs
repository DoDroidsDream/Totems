//! The section above the waveform, in C: the analyser's frames (the
//! desktop's View › Spectrum, worked out by totems-core).

use super::*;
use totems_core::spectrum::{self, BANDS, CALLOUTS, Source, Spectrum};

/// A box over one of the curve's peaks.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct TotemsCallout {
    /// The band its peak is in, how far across the plot the box is (0 to 1,
    /// on its way to the band), and how many steps lower than the first it
    /// hangs (0 to 2, on its way there).
    pub band: u32,
    pub x: f32,
    pub row: f32,
    pub hz: f32,
    /// "A-4", "C#5": NUL-terminated.
    pub note: [c_char; 8],
}

impl Totems {
    /// The Spectrum tick. Off costs the audio callback nothing; on makes
    /// the tap's ring the first time.
    pub fn spectrum_on(&self, on: bool) {
        let mut g = self.lock();
        g.player.shared.tap.set_on(on);
        g.spectrum = on.then(|| Spectrum::new(g.player.out_rate));
    }

    /// One frame of the analyser at `now` (seconds on a clock that only
    /// goes forward) into `curves` (the curve, the peak line, the two
    /// traces newest first) and `callouts`; how many callouts there are.
    /// None while the tick is off. The flag: the next frame will look
    /// different.
    pub fn spectrum(&self, now: f64, apart: usize, curves: &mut [f32], callouts: &mut [TotemsCallout]) -> Option<(bool, usize)> {
        let mut g = self.lock();
        let Inner { player, spectrum, .. } = &mut *g;
        let s = spectrum.as_mut()?;
        let from = Source { tap: &player.shared.tap, rate: player.out_rate, state: player.state(), sound: player.current.as_ref().map_or(0, |c| c.generation) };
        let moving = s.step(now, from, apart);
        let (live, rest) = curves.split_at_mut(BANDS);
        let (peak, traces) = rest.split_at_mut(BANDS);
        live.copy_from_slice(s.live());
        for (band, p) in peak.iter_mut().enumerate() {
            *p = s.peak(band);
        }
        let (newer, older) = traces.split_at_mut(BANDS);
        let [a, b] = s.traces();
        newer.copy_from_slice(a);
        older.copy_from_slice(b);
        let found = s.callouts();
        for (to, c) in callouts.iter_mut().zip(found) {
            let hz = s.hz(c.band);
            let mut note = [0 as c_char; 8];
            for (n, b) in note.iter_mut().take(7).zip(spectrum::note_name(hz, false).bytes()) {
                *n = b as c_char;
            }
            *to = TotemsCallout { band: c.band as u32, x: c.x, row: c.row, hz, note };
        }
        Some((moving, found.len().min(callouts.len())))
    }
}

/// # Safety
/// `t` from totems_start.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_spectrum_on(t: *mut Totems, on: i32) {
    if let Some(t) = unsafe { t.as_ref() } {
        t.spectrum_on(on != 0);
    }
}

/// 1 while the next frame will look different, 0 when it won't (stop asking
/// until the state or the sound changes), -1 while the tick is off.
///
/// # Safety
/// `t` from totems_start; `curves` has room for 4 * 150 floats, `callouts`
/// for 3, `count` for one number.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn totems_spectrum(t: *mut Totems, now: f64, apart: u32, curves: *mut f32, callouts: *mut TotemsCallout, count: *mut u32) -> i32 {
    let (Some(t), false, false, false) = (unsafe { t.as_ref() }, curves.is_null(), callouts.is_null(), count.is_null()) else { return -1 };
    let (curves, callouts) = unsafe { (std::slice::from_raw_parts_mut(curves, 4 * BANDS), std::slice::from_raw_parts_mut(callouts, CALLOUTS)) };
    match t.spectrum(now, apart as usize, curves, callouts) {
        Some((moving, n)) => {
            unsafe { *count = n as u32 };
            moving as i32
        }
        None => -1,
    }
}

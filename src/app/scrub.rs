//! Ctrl+drag over the waveform: what is heard while it is dragged. [Liam
//! 2026-12-26, of the phone's] A seek for every point crossed cut the sound
//! into pieces a few milliseconds long, "a garbled mess".

use std::time::{Duration, Instant};

/// It seeks at most once in this long, so each piece is heard as the music
/// it is.
const EVERY: Duration = Duration::from_millis(120);

/// How much quieter it plays meanwhile, in dB.
const DIM: f32 = 12.0;

/// Let go, the level comes back over this long, evenly in dB. [Liam] "A
/// smoother and more gradual fade" than the player's own glide of 30 ms.
const BACK: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(super) struct Scrub {
    /// Where the pointer is while it is held, in seconds of the file.
    at: Option<f64>,
    /// Where the button went down, with a seek at once and at full level.
    /// It gets quieter when it is dragged from there.
    pressed: Option<f64>,
    /// `at` hasn't been sought to yet.
    due: bool,
    /// The last seek.
    last: Option<Instant>,
    /// When it was let go, until the level is back.
    released: Option<Instant>,
}

impl Scrub {
    /// Where it is held, in seconds of the file.
    pub(super) fn at(&self) -> Option<f64> {
        self.at
    }

    pub(super) fn held(&self) -> bool {
        self.at.is_some()
    }

    /// The button went down at `t`, which is sought to now; or, None, it is
    /// a press that has nothing to do with scrubbing.
    pub(super) fn press(&mut self, t: Option<f64>, now: Instant) {
        self.pressed = t;
        if t.is_some() {
            self.last = Some(now);
        }
    }

    /// Whether the click that ends now was sought to when it began.
    pub(super) fn clicked(&mut self) -> bool {
        self.pressed.take().is_some()
    }

    /// The pointer is at `t`; the first time, a scrub begins.
    pub(super) fn to(&mut self, t: f64) {
        if self.at.is_none() {
            let last = self.last.filter(|_| self.pressed.is_some());
            *self = Scrub { at: self.pressed, last, ..Scrub::default() };
        }
        self.due |= self.at != Some(t);
        self.at = Some(t);
    }

    /// Where to seek now, if it is time to.
    pub(super) fn seek(&mut self, now: Instant) -> Option<f64> {
        if !self.due || self.last.is_some_and(|l| now - l < EVERY) {
            return None;
        }
        (self.due, self.last) = (false, Some(now));
        self.at
    }

    /// Let go: the last seek, if one is still due.
    pub(super) fn end(&mut self, now: Instant) -> Option<f64> {
        let at = self.at.take()?;
        self.released = Some(now);
        std::mem::take(&mut self.due).then_some(at)
    }

    /// How many dB below the level that is set to play.
    pub(super) fn dim(&mut self, now: Instant) -> f32 {
        if self.held() {
            return DIM;
        }
        let back = self.released.map_or(1.0, |r| (now - r).as_secs_f32() / BACK.as_secs_f32());
        if back >= 1.0 {
            self.released = None;
            return 0.0; // exactly: at full level the samples are left as they are
        }
        DIM * (1.0 - back)
    }

    /// When to look at it again, if nothing else draws a frame.
    pub(super) fn next(&self, now: Instant) -> Option<Duration> {
        if self.released.is_some() {
            return Some(Duration::from_millis(16));
        }
        self.last.filter(|_| self.held() && self.due).map(|l| EVERY.saturating_sub(now - l))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pointer that moves 100 times a second makes no more seeks than one
    /// in 0.12 s, each to where it is by then, and the last to where it was
    /// let go; the level goes down at once and comes back evenly.
    #[test]
    fn a_drag_seeks_now_and_then_and_dims() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut s = Scrub::default();
        assert_eq!((s.dim(t0), s.seek(t0), s.next(t0)), (0.0, None, None));
        let mut seeks = Vec::new();
        for ms in (0..=500).step_by(10) {
            s.to(ms as f64);
            assert_eq!(s.dim(at(ms)), 12.0);
            seeks.extend(s.seek(at(ms)).map(|t| (ms, t)));
            // The next frame comes in time for what is due.
            assert_eq!(s.next(at(ms)), s.due.then(|| EVERY - (at(ms) - s.last.unwrap())), "{ms}");
        }
        assert_eq!(seeks, [(0, 0.0), (120, 120.0), (240, 240.0), (360, 360.0), (480, 480.0)]);
        // Still held, not moving: one more seek, to where it stands.
        assert_eq!((s.seek(at(590)), s.seek(at(600)), s.seek(at(900))), (None, Some(500.0), None));
        assert_eq!(s.next(at(900)), None);
        s.to(501.0);
        assert_eq!((s.end(at(910)), s.held()), (Some(501.0), false));
        assert_eq!(s.end(at(911)), None);
        let back: Vec<f32> = [910, 1035, 1160].map(|ms| s.dim(at(ms))).into();
        assert!((back[0] - 12.0).abs() < 1e-3 && (back[1] - 6.0).abs() < 1e-3 && back[2] == 0.0, "{back:?}");
        assert_eq!(s.next(at(1161)), None, "and that was all");
    }

    /// Pressed, it seeks at once at full level; dragged on, it gets quieter
    /// and the next seek waits its turn.
    #[test]
    fn a_press_is_the_first_seek_at_full_level() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut s = Scrub::default();
        s.press(Some(3.0), t0);
        assert_eq!((s.dim(at(10)), s.seek(at(10)), s.held()), (0.0, None, false));
        s.to(4.0);
        assert_eq!((s.dim(at(50)), s.seek(at(50)), s.seek(at(120))), (12.0, None, Some(4.0)));
        assert!(!s.clicked(), "it was a drag");
        s.end(at(200));
        s.press(Some(3.0), at(900));
        assert!(s.clicked() && !s.clicked());
        s.press(None, at(950));
        s.to(5.0);
        assert_eq!(s.seek(at(951)), Some(5.0));
    }

    /// Let go where the last seek went, nothing is sought again: the sound
    /// goes on from where it has got to. Another drag before the level is
    /// back begins at once, and quiet.
    #[test]
    fn letting_go_is_no_seek_of_its_own() {
        let t0 = Instant::now();
        let mut s = Scrub::default();
        s.to(3.0);
        assert_eq!(s.seek(t0), Some(3.0));
        let t1 = t0 + Duration::from_millis(50);
        assert_eq!(s.end(t1), None);
        assert!(s.dim(t1 + Duration::from_millis(100)) > 5.0);
        s.to(8.0);
        let t2 = t1 + Duration::from_millis(20);
        assert_eq!((s.seek(t2), s.dim(t2)), (Some(8.0), 12.0));
    }
}

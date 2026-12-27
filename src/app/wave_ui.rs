//! The waveform's picture: the peaks in a dark tone and, inside them, how
//! loud it is in a light one, a column for each of the screen's pixels.
//! [Liam 2026-12-26, for the phone] A loud file was "a block of bright
//! blue": every peak is near the top. What the strip does (clicks, the
//! selection, zoom) is `App::waveform`'s.

use super::{Palette, WaveView};
use eframe::egui::{self, Color32};

/// The loudness is drawn this much taller than it measures: at its true
/// height it sits low in the strip even in a loud file. A pure tone's then
/// reaches its peaks (their ratio is √2).
const LOUD_GAIN: f32 = 1.4;

/// The least stretch of sound a column's loudness is taken over, in seconds.
/// A short file, or a long one zoomed in, has columns shorter than one wave
/// of a low note: over those alone it would follow the wave up and down.
pub(super) const LOUD_WINDOW: f64 = 0.02;

/// The two tones of a stretch of the waveform.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Tones {
    pub peak: Color32,
    pub loud: Color32,
}

impl Tones {
    pub(super) const fn new(peak: [u8; 3], loud: [u8; 3]) -> Tones {
        Tones { peak: Color32::from_rgb(peak[0], peak[1], peak[2]), loud: Color32::from_rgb(loud[0], loud[1], loud[2]) }
    }
}

/// `power` added up from its block `next` on, as far as it is asked.
struct Sum<'a> {
    power: &'a [f32],
    next: usize,
    sum: f64,
}

impl Sum<'_> {
    /// Up to `to` (in blocks, a part of one counts in part), which never
    /// goes back.
    fn up_to(&mut self, to: f64) -> f64 {
        while self.next < self.power.len() && (self.next + 1) as f64 <= to {
            self.sum += self.power[self.next] as f64;
            self.next += 1;
        }
        let part = (to - self.next as f64).clamp(0.0, 1.0);
        self.sum + self.power.get(self.next).map_or(0.0, |&p| p as f64 * part)
    }
}

/// How loud the file is at each of the strip's `cols` columns: the RMS over
/// the column, or over `window` blocks round its middle if that is longer,
/// or one block. `power` is the mean square of each block read so far
/// (`workers::Wave::power`), `blocks` how many the whole file has.
pub(super) fn loudness(view: &WaveView, cols: usize, power: &[f32], blocks: f64, window: f64) -> Vec<f32> {
    let read = power.len() as f64;
    let half = (blocks / view.zoom / cols.max(1) as f64).max(window).max(1.0) * 0.5;
    let round = |x: usize| {
        let mid = view.at((x as f64 + 0.5) / cols as f64) * blocks;
        ((mid - half).clamp(0.0, read), (mid + half).clamp(0.0, read))
    };
    let next = round(0).0 as usize;
    let (mut before, mut after) = (Sum { power, next, sum: 0.0 }, Sum { power, next, sum: 0.0 });
    (0..cols)
        .map(|x| {
            let (a, b) = round(x);
            let sum = after.up_to(b) - before.up_to(a);
            if b > a { (sum / (b - a)).max(0.0).sqrt() as f32 } else { 0.0 }
        })
        .collect()
}

/// The columns being drawn: from the strip's middle line `mid`, `half` high
/// at full scale, on whole pixels.
pub(super) struct Columns {
    mesh: egui::Mesh,
    ppp: f32,
    mid: f32,
    half: f32,
}

impl Columns {
    pub(super) fn new(cols: usize, ppp: f32, mid: f32, half: f32) -> Columns {
        let mut mesh = egui::Mesh::default();
        mesh.reserve_vertices(cols * 8);
        mesh.reserve_triangles(cols * 4);
        Columns { mesh, ppp, mid, half }
    }

    /// The one in the screen's pixel column `px`: its peaks from `lo` to
    /// `hi`, which 0 is always in, and `loud` as far as they reach.
    pub(super) fn add(&mut self, px: f32, (lo, hi): (f32, f32), loud: f32, tones: Tones) {
        let y = |v: f32| ((self.mid - v.clamp(-1.0, 1.0) * self.half) * self.ppp).round() / self.ppp;
        let x = px / self.ppp..=(px + 1.0) / self.ppp;
        let top = y(hi);
        self.mesh.add_colored_rect(egui::Rect::from_x_y_ranges(x.clone(), top..=y(lo).max(top + 1.0 / self.ppp)), tones.peak);
        let loud = loud * LOUD_GAIN;
        let (top, bottom) = (y(hi.min(loud)), y(lo.max(-loud)));
        if bottom > top {
            self.mesh.add_colored_rect(egui::Rect::from_x_y_ranges(x, top..=bottom), tones.loud);
        }
    }

    pub(super) fn shape(self) -> egui::Shape {
        egui::Shape::mesh(self.mesh)
    }
}

/// The playhead at `x`: a line one pixel wide, and on top of it, flush under
/// the strip's top line, a small play mark with its back on the line. In the
/// strip's last pixels its tip is cut off: the mark never leaves the line.
/// [Liam 2026-12-26, for the phone] White like the line, with "a very thin
/// black outline"; a square crown stood beside the line at either end.
pub(super) fn playhead(painter: &egui::Painter, strip: egui::Rect, x: f32, p: &Palette) {
    const SIDE: f32 = 5.4;
    let ppp = painter.ctx().pixels_per_point();
    let px = 1.0 / ppp;
    let painter = painter.with_clip_rect(strip.intersect(painter.clip_rect()));
    // (Not `clamp`: a window can be too narrow to have a strip.)
    let x = (x * ppp).round().min((strip.right() * ppp).round() - 1.0).max((strip.left() * ppp).round()) / ppp;
    let top = (strip.top() * ppp).round() / ppp + px;
    let mark = vec![egui::pos2(x, top), egui::pos2(x + SIDE, top + SIDE * 0.5), egui::pos2(x, top + SIDE)];
    // The outlines first: the mark's would cut the line below it. [Liam
    // 2026-12-27] The line has the mark's thin black outline too, a pixel on
    // either side, and the mark is red.
    painter.add(egui::Shape::closed_line(mark.clone(), egui::Stroke::new(2.0 * px, p.header_border)));
    painter.rect_filled(egui::Rect::from_min_max(egui::pos2(x - px, top), egui::pos2(x + 2.0 * px, strip.bottom())), 0.0, p.header_border);
    painter.rect_filled(egui::Rect::from_min_max(egui::pos2(x, top), egui::pos2(x + px, strip.bottom())), 0.0, p.playhead);
    painter.add(egui::Shape::convex_polygon(mark, p.playhead_mark, egui::Stroke::NONE));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every column's loudness is the RMS of what it stands for: the blocks
    /// under it where there are several, a window round it where there is
    /// less than one, and nothing where the file hasn't been read yet.
    #[test]
    fn loudness_is_the_rms_round_each_column() {
        let power: Vec<f32> = (0..1000).map(|i| ((i * 37) % 101) as f32 / 100.0).collect();
        let naive = |a: f64, b: f64| {
            let sum: f64 = (0..1000).map(|i| power[i] as f64 * (b.min(i as f64 + 1.0) - a.max(i as f64)).max(0.0)).sum();
            (sum / (b - a)).sqrt() as f32
        };
        let near = |got: &[f32], want: &dyn Fn(usize) -> f32| {
            for (x, g) in got.iter().enumerate() {
                assert!((g - want(x)).abs() < 1e-4, "column {x}: {g} for {}", want(x));
            }
        };
        // Four blocks a column.
        near(&loudness(&WaveView::FULL, 250, &power, 1000.0, 0.0), &|x| naive(x as f64 * 4.0, x as f64 * 4.0 + 4.0));
        // Five columns a block: one block's length round each, no steps.
        let zoomed = WaveView { zoom: 20.0, start: 0.4, gain: 1.0 };
        let mid = |x: usize| 400.0 + (x as f64 + 0.5) / 5.0;
        near(&loudness(&zoomed, 250, &power, 1000.0, 0.0), &|x| naive(mid(x) - 0.5, mid(x) + 0.5));
        // A window of 12 blocks; at the file's ends as much of it as there is.
        near(&loudness(&zoomed, 250, &power, 1000.0, 12.0), &|x| naive(mid(x) - 6.0, mid(x) + 6.0));
        let start = loudness(&WaveView { zoom: 20.0, start: 0.0, gain: 1.0 }, 250, &power, 1000.0, 12.0);
        near(&start, &|x| naive(0f64.max((x as f64 + 0.5) / 5.0 - 6.0), (x as f64 + 0.5) / 5.0 + 6.0));
        // Half of it read.
        let half = loudness(&WaveView::FULL, 250, &power[..500], 1000.0, 0.0);
        near(&half[..125], &|x| naive(x as f64 * 4.0, x as f64 * 4.0 + 4.0));
        assert!(half[125..].iter().all(|&v| v == 0.0));
        assert_eq!(loudness(&WaveView::FULL, 3, &[], 1000.0, 5.0), [0.0; 3]);
    }

    /// The loudness never stands out of the peaks, also where the wave is
    /// all on one side of the middle.
    #[test]
    fn the_loudness_stays_inside_the_peaks() {
        let tones = Tones::new([1, 1, 1], [2, 2, 2]);
        let draw = |peaks, loud| {
            let mut c = Columns::new(1, 2.0, 50.0, 40.0);
            c.add(7.0, peaks, loud, tones);
            let y = |c: Color32, m: &egui::Mesh| {
                let ys: Vec<f32> = m.vertices.iter().filter(|v| v.color == c).map(|v| v.pos.y).collect();
                (ys.iter().copied().fold(f32::MAX, f32::min), ys.iter().copied().fold(f32::MIN, f32::max))
            };
            assert!(c.mesh.vertices.iter().all(|v| v.pos.x == 3.5 || v.pos.x == 4.0), "one pixel wide");
            (y(tones.peak, &c.mesh), y(tones.loud, &c.mesh))
        };
        // Full scale is 40 up and down from 50.
        assert_eq!(draw((-0.5, 0.75), 0.25), ((20.0, 70.0), (36.0, 64.0)));
        assert_eq!(draw((-0.1, 0.75), 0.25), ((20.0, 54.0), (36.0, 54.0)));
        assert_eq!(draw((-0.5, 0.0), 1.0), ((50.0, 70.0), (50.0, 70.0)));
        // Silence is a line.
        let (peak, loud) = draw((0.0, 0.0), 0.0);
        assert_eq!((peak, loud), ((50.0, 50.5), (f32::MAX, f32::MIN)));
    }
}

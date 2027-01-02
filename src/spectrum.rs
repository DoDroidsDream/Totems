//! View › Spectrum: the analyser that pops up over the bottom of the result
//! list, just above the waveform: its drawing. What it draws is the core's
//! (`core/src/spectrum.rs`: the analysis, one FFT a frame on the UI thread,
//! the motion, and when it listens), and so is the tap the audio callback
//! leaves its samples in (`core/src/tap.rs`). Its proportions were measured
//! from Liam's reference: see "Spectrum analyser" in `docs/STYLE_GUIDE.md`.
//!
//! Switched off there is no `Spectrum` at all, and the callback does one
//! relaxed atomic load.

use eframe::egui::{self, Color32, FontFamily, FontId, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2, pos2, vec2};
pub use totems_core::spectrum::Source;
use totems_core::spectrum::{self as analysis, BANDS, across, fmt_hz, mid, note_name};

// -------------------------------------------------------------- the drawing

/// Every length from here to `AXIS` is in pixels of the reference still, whose
/// analyser is this high. `scale` says how many points one is here: within
/// limits, so the words stay readable in a small window and don't shout in a
/// big one.
const STILL_H: f32 = 285.0;
const SCALE_MIN: f32 = 0.8;
const SCALE_MAX: f32 = 1.25;

/// Round the plot: the room above (the callouts' boxes stand over the plot's
/// top line) and below, and how far down the frequencies stand. None at the
/// sides: [Liam] the curve runs from border to border.
const ABOVE: f32 = 18.0;
const BELOW: f32 = 34.0;
const AXIS_FOOT: f32 = 21.0;
/// How thick the lines are: the curve, the peak line, a trace, idle.
const LIVE_LINE: f32 = 2.0;
const PEAK_LINE: f32 = 2.6;
const GHOST_LINE: f32 = 1.6;
const IDLE_LINE: f32 = 2.0;
/// A callout: its box and outline, the least space between two boxes, how far
/// the first one stands over the plot's top line and how much lower each next
/// one hangs, the feet of its two lines of text.
const BOX: Vec2 = vec2(88.8, 43.8);
const BOX_LINE: f32 = 2.6;
const BOX_GAP: f32 = 6.0;
const BOX_RISE: f32 = 9.0;
const STAGGER: f32 = 4.25;
const NOTE_FOOT: f32 = 25.3;
const HZ_FOOT: f32 = 37.2;
/// The line from a box down to its peak, how near the box's corners it comes,
/// and the square on the peak.
const LEADER: f32 = 2.0;
const LEADER_INSET: f32 = 7.65;
const MARKER: f32 = 7.5;
/// Font sizes. The words that only stand by, the frequencies along the foot
/// and the idle hint, never get bigger than this many points.
const NOTE_FONT: f32 = 18.3;
const HZ_FONT: f32 = 8.8;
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
    /// Under the curve: [Liam 2027-01-02] grey, purple was too much.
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

/// The analyser while it's switched on.
pub struct Spectrum {
    /// What it has heard, and where the curve is now.
    heard: analysis::Spectrum,
    /// There's a font for the note names; else they're in Western letters.
    kana: bool,
}

impl Spectrum {
    /// `rate` is the device's sample rate. Asking for a kana glyph here loads
    /// the font (`fonts::KANA`), once.
    pub fn new(ctx: &egui::Context, rate: u32) -> Self {
        let kana = ctx.fonts_mut(|f| f.has_glyph(&FontId::new(12.0, FontFamily::Name(crate::fonts::KANA.into())), 'ハ'));
        Self { heard: analysis::Spectrum::new(rate), kana }
    }

    /// There's no room to draw it: forget the curve, or it would be back,
    /// long out of date, when there is.
    pub fn rest(&mut self) {
        self.heard.rest();
    }

    /// One frame in `rect`: listen, move on, draw. True while the next frame
    /// will look different.
    pub fn show(&mut self, ui: &egui::Ui, rect: Rect, colors: &Colors, from: Source) -> bool {
        let now = ui.input(|i| i.time);
        let s = scale(rect.height());
        let plot = Rect::from_min_max(rect.min + vec2(0.0, ABOVE) * s, rect.max - vec2(0.0, BELOW) * s);
        let apart = ((BOX.x + BOX_GAP) * s * BANDS as f32 / plot.width()).ceil() as usize;
        let moving = self.heard.step(now, from, apart);
        self.paint(ui, rect, plot, s, colors, !moving);
        moving
    }

    fn paint(&self, ui: &egui::Ui, rect: Rect, plot: Rect, s: f32, colors: &Colors, idle: bool) {
        let (live, traces, callouts) = (self.heard.live(), self.heard.traces(), self.heard.callouts());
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

        let mut fill = egui::Mesh::default();
        fill.reserve_vertices(2 * BANDS);
        fill.reserve_triangles(2 * (BANDS - 1));
        for top in (0..BANDS).map(|i| point(mid(i), live[i])) {
            let n = fill.vertices.len() as u32;
            fill.colored_vertex(top, colors.fill);
            fill.colored_vertex(pos2(top.x, plot.bottom()), colors.fill);
            if n > 0 {
                fill.add_triangle(n - 2, n - 1, n);
                fill.add_triangle(n - 1, n, n + 1);
            }
        }
        painter.add(Shape::mesh(fill));
        line(&|i| traces[1][i], GHOST_LINE, colors.curve.gamma_multiply(0.15));
        line(&|i| traces[0][i], GHOST_LINE, colors.curve.gamma_multiply(0.26));
        line(&|i| self.heard.peak(i), PEAK_LINE, colors.accent);
        line(&|i| live[i], LIVE_LINE, colors.curve);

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
        for (i, c) in callouts.iter().enumerate() {
            let hz = self.heard.hz(c.band);
            let peak = point(mid(c.band), live[c.band]);
            let peak = pos2(snap(peak.x - leader * 0.5) + leader * 0.5, peak.y);
            let after = (callouts.len() - i) as f32 * (size.x + gap);
            let x = (point(c.x, 0.0).x - size.x * 0.5).min(rect.right() - after).max(left);
            left = x + size.x + gap;
            let r = Rect::from_min_size(pos2(snap(x), snap(plot.top() + (STAGGER * c.row - BOX_RISE) * s)), vec2(snap(size.x), snap(size.y)));
            // Straight down wherever the peak is under the box.
            let from = pos2(peak.x.clamp(r.left() + inset, r.right() - inset), r.bottom());
            painter.line_segment([from, peak], Stroke::new(leader, colors.accent));
            painter.rect_filled(Rect::from_center_size(peak, Vec2::splat(marker)), 0.0, colors.accent);
            painter.rect(r, 0.0, colors.bg, Stroke::new(whole(BOX_LINE), colors.accent), StrokeKind::Inside);
            text(r.center_top() + vec2(0.0, NOTE_FOOT * s), note_name(hz, self.kana), bold((NOTE_FONT * s).round()), colors.curve);
            text(r.center_top() + vec2(0.0, HZ_FOOT * s), fmt_hz(hz), FontId::monospace((HZ_FONT * s).round().max(8.5)), colors.text.gamma_multiply(0.8));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::State;
    use std::f32::consts::TAU;
    use totems_core::spectrum::{CALLOUTS, fft_len};
    use totems_core::tap::{TAP_FRAMES, Tap};

    /// A tap that has just heard `f(t)`, left and right at `t` seconds.
    fn tap_of(rate: u32, f: impl Fn(f32) -> (f32, f32)) -> Tap {
        let tap = Tap::default();
        tap.set_on(true);
        let out: Vec<f32> = (0..fft_len(rate)).map(|i| f(i as f32 / rate as f32)).flat_map(|(l, r)| [l, r]).collect();
        tap.write(&out, 2);
        tap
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

    /// [Liam 2027-01-02] One grey fill, the curve thin on top of it, and the
    /// peak line in the callouts' colour.
    #[test]
    fn it_is_filled_in_grey_under_a_thin_curve() {
        let ctx = egui::Context::default();
        let _ = ctx.run_ui(Default::default(), |_| {});
        let tap = tap_of(48_000, |t| [0.3 * (TAU * 440.0 * t).sin(); 2].into());
        let mut s = Spectrum::new(&ctx, 48_000);
        let mut shapes = Vec::new();
        for i in 0..30 {
            tap.skip(TAP_FRAMES as u64);
            shapes = frame_in(&ctx, vec2(1076.0, STILL_H), &mut s, &tap, State::Playing, i as f64 / 60.0).1.shapes;
        }
        let fills: Vec<Color32> = shapes.iter().filter_map(|c| if let Shape::Mesh(m) = &c.shape { Some(m.vertices[0].color) } else { None }).collect();
        assert_eq!(fills, [Color32::from_gray(62)]);
        let lines: Vec<Stroke> = shapes.iter().filter_map(|c| if let Shape::Path(p) = &c.shape { Some(Stroke::new(p.stroke.width, match p.stroke.color { egui::epaint::ColorMode::Solid(c) => c, _ => panic!("one colour") })) } else { None }).collect();
        assert_eq!(lines[2..], [Stroke::new(PEAK_LINE, Color32::LIGHT_BLUE), Stroke::new(LIVE_LINE, Color32::WHITE)]);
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
                    tap.skip(TAP_FRAMES as u64); // the device is running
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
                let shown = if size.y < 120.0 { 0 } else { s.heard.callouts().len() };
                assert!(!s.heard.callouts().is_empty() && boxes.len() == shown, "{size}, {hz:?}: {boxes:?}");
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
            let top = s.heard.live().iter().fold(0.0f32, |a, b| a.max(*b));
            assert!(top > 0.8);
            assert!(frame(&ctx, &mut s, &tap, state, 0.1 + 1.0 / 60.0).0, "falling");
            assert_eq!(s.heard.live().contains(&top), still_heard, "{state:?}");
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

    /// A whole frame (analysis, motion, drawing, tessellation) on top of an
    /// empty one. The analysis alone is timed by the core's `bench_spectrum`;
    /// both run with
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
        assert_eq!(s.heard.callouts().len(), CALLOUTS);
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

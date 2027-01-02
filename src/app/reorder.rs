//! Rows dragged with the mouse: out to another program, and in a playlist's
//! view into another order.
//!
//! [Liam 2026-12-27, from the phone] In a playlist's own order the selected
//! rows follow the pointer, and the list is drawn as it would be if they were
//! let go now. Over another program's window the same drag hands the files
//! over, as a drag from any other list does at once. Beside each row stands
//! its place in the playlist.

use super::*;
use egui::emath::GuiRounding as _;

/// How often the list moves on under a pointer held above or below it.
const STEP: Duration = Duration::from_millis(120);
/// [Liam] As on the phone: the rows between make room over this long.
const SLIDE: Duration = Duration::from_millis(100);
/// How long rows flash after they were put down, and how strongly.
const FLASH: Duration = Duration::from_millis(800);
pub(super) const FLASH_MOST: f32 = 0.16;

/// Rows on their way to another place in their playlist.
pub(super) struct Lift {
    /// Them, top to bottom: the selection, in the results `results`.
    rows: Vec<usize>,
    results: u64,
    /// The selected file. Another one selected ends the drag.
    current: Option<PathBuf>,
    /// Which of the rows the pointer holds.
    held: usize,
    /// Where the first of them is drawn, the others right below it. None
    /// until the pointer has been on another row: a click that slips moves
    /// nothing.
    to: Option<usize>,
    /// When the list next moves on.
    next: Instant,
    /// Rows that make room: how far below its place each was `since`.
    sliding: Vec<(usize, f32)>,
    since: Instant,
}

/// A row on its way: how far below its place it is, and from where to where
/// it may be seen, from the top of that place: it goes under the lifted rows.
#[derive(Clone, Copy)]
pub(super) struct Slide {
    pub dy: f32,
    pub above: f32,
    pub below: f32,
}

impl Lift {
    /// The row whose file is drawn on row `at`.
    pub fn row_at(&self, at: usize) -> usize {
        let Some(to) = self.to else { return at };
        let k = self.rows.len();
        if (to..to + k).contains(&at) {
            return self.rows[at - to];
        }
        // The i-th of the rows that stay: as many further down as lifted ones
        // were above it.
        let i = if at < to { at } else { at - k };
        let (mut lo, mut hi) = (0, k);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.rows[mid] - mid <= i { lo = mid + 1 } else { hi = mid }
        }
        i + lo
    }

    /// Put the held row under the pointer, `y` below the top of a list
    /// `view_h` high that shows `n` rows from `top` on.
    fn follow(&mut self, y: f32, view_h: f32, top: usize, n: usize) {
        let at = (top + (y.clamp(0.0, (view_h - 1.0).max(0.0)) / ROW_H) as usize).min(n - 1);
        if self.to.is_some() || at != self.rows[self.held] {
            let to = Some(at.saturating_sub(self.held).min(n - self.rows.len()));
            if to != self.to {
                self.make_room(to, top..(top + (view_h / ROW_H) as usize + 2).min(n));
            }
        }
    }

    /// The rows in `view` that stand elsewhere with the lifted ones at `to`
    /// start from where they are drawn now.
    fn make_room(&mut self, to: Option<usize>, view: std::ops::Range<usize>) {
        let left = self.left();
        let (was, sliding) = (self.to, std::mem::take(&mut self.sliding));
        self.to = to;
        for at in view {
            let r = self.row_at(at);
            let Err(above) = self.rows.binary_search(&r) else { continue };
            let i = r - above;
            let old = was.map_or(r, |to| if i < to { i } else { i + self.rows.len() });
            let on_its_way = sliding.iter().find(|(s, _)| *s == r).map_or(0.0, |(_, dy)| dy * left);
            let dy = (old as f32 - at as f32) * ROW_H + on_its_way;
            if dy != 0.0 {
                self.sliding.push((r, dy));
            }
        }
        self.since = Instant::now();
    }

    /// How much of the way is left: fast at first, then slower.
    fn left(&self) -> f32 {
        (1.0 - self.since.elapsed().as_secs_f32() / SLIDE.as_secs_f32()).max(0.0).powi(2)
    }

    /// How the row drawn at `at` is still on its way there.
    pub(super) fn slide(&self, at: usize) -> Option<Slide> {
        let (to, left) = (self.to?, self.left());
        if left == 0.0 {
            return None;
        }
        let r = self.row_at(at);
        let dy = self.sliding.iter().find(|(s, _)| *s == r)?.1 * left;
        let rows = |to: usize| (to as f32 - at as f32) * ROW_H;
        let (above, below) = if at < to { (f32::NEG_INFINITY, rows(to)) } else { (rows(to + self.rows.len()), f32::INFINITY) };
        Some(Slide { dy, above, below })
    }
}

/// Whether the pointer is over another program's window (the desktop and the
/// taskbar are Explorer's), or the Windows key goes down: Win+D is next.
#[cfg(windows)]
fn over_another_program() -> bool {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LWIN, VK_RWIN};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetWindowThreadProcessId, WindowFromPoint};
    // SAFETY: takes a number, returns a number.
    if [VK_LWIN, VK_RWIN].iter().any(|k| unsafe { GetAsyncKeyState(i32::from(*k)) } < 0) {
        return true;
    }
    let (mut at, mut pid) = (POINT { x: 0, y: 0 }, 0);
    // SAFETY: queries; both pointers are to live locals.
    unsafe { GetCursorPos(&mut at) != 0 && GetWindowThreadProcessId(WindowFromPoint(at), &mut pid) != 0 && pid != std::process::id() }
}

#[cfg(not(windows))]
fn over_another_program() -> bool {
    false
}

/// A press that has left its row, but not by more than a click may slip.
/// egui calls that a drag already; here it is one from further away on, or
/// clicks near a row's edge would swap two rows.
pub(super) struct Slip {
    row: usize,
    results: u64,
    from: egui::Pos2,
}

fn within_a_click(ctx: &egui::Context, from: egui::Pos2, at: egui::Pos2) -> bool {
    from.distance(at) <= ctx.options(|o| o.input_options.max_click_dist)
}

impl App {
    /// egui says the mouse began to drag row `r`.
    pub(super) fn drag_row(&mut self, ctx: &egui::Context, r: usize) {
        if self.cfg.sort != SortKey::Playlist || self.res_lists.is_empty() || self.pl_read != PlRead::Done {
            self.hold_row(r);
            return self.drag_files_out();
        }
        let (from, at) = ctx.input(|i| (i.pointer.press_origin(), i.pointer.interact_pos()));
        match from.zip(at).filter(|(from, at)| within_a_click(ctx, *from, *at)) {
            Some((from, _)) => self.slip = Some(Slip { row: r, results: self.got_gen, from }),
            None => self.lift_rows(r),
        }
    }

    /// [Liam] From one of several selected rows a drag takes them all.
    fn hold_row(&mut self, r: usize) {
        self.list_focus = true;
        if !self.multi.contains(r) {
            self.select(r, false, false);
        }
    }

    fn lift_rows(&mut self, r: usize) {
        self.hold_row(r);
        let rows = self.selected_rows();
        let held = rows.binary_search(&r).unwrap_or(0);
        self.lift = Some(Lift { rows, results: self.got_gen, current: self.sel_path.clone(), held, to: None, next: Instant::now(), sliding: Vec::new(), since: Instant::now() });
    }

    fn selected_rows(&self) -> Vec<usize> {
        if self.multi.is_empty() { self.sel_row.into_iter().collect() } else { self.multi.rows().collect() }
    }

    fn drag_files_out(&mut self) {
        if !DRAG_OUT_SUPPORTED {
        } else if self.multi.len() > MAX_DRAG {
            self.notice = Some(Notice::error(format!("Too many files to drag (most is {})", fmt_int(MAX_DRAG as u64))));
        } else if self.multi.is_empty() {
            self.drag_out = self.sel_path.clone().map(|p| DragOut::Files(vec![p]));
        } else {
            self.drag_out = Some(DragOut::Files(self.multi.rows().filter_map(|r| self.entry_path(r)).collect()));
        }
    }

    /// Before the list is drawn: scroll for lifted rows, put them down, or
    /// hand their files to another program.
    pub(super) fn carry_rows(&mut self, ui: &egui::Ui) {
        if let Some(s) = self.slip.take().filter(|s| s.results == self.got_gen) {
            let (pos, down, click) = ui.input(|i| (i.pointer.interact_pos(), i.pointer.primary_down(), i.pointer.could_any_button_be_click()));
            if pos.is_some_and(|p| !within_a_click(ui.ctx(), s.from, p)) {
                self.lift_rows(s.row);
            } else if down {
                self.slip = Some(s);
            } else if !click {
                self.hold_row(s.row); // held for long; a click egui reports itself
            }
        }
        let (Some(mut l), Some(list)) = (self.lift.take(), self.list_rect) else { return };
        if l.results != self.got_gen {
            // The same files, on other rows now (one was added, say).
            let rows = self.selected_rows();
            if rows.len() != l.rows.len() {
                return;
            }
            (l.rows, l.results) = (rows, self.got_gen);
        }
        let (pos, down, alt) = ui.input(|i| (i.pointer.interact_pos(), i.pointer.primary_down(), i.modifiers.alt));
        if self.cfg.sort != SortKey::Playlist || self.sel_path != l.current || self.multi.len().max(1) != l.rows.len() {
            return;
        }
        // Alt: Alt+Tab is next, and only the window in front can start a drag
        // that goes on through it. (Under test the real pointer is anywhere.)
        let away = alt || if cfg!(test) { pos.is_some_and(|p| !ui.ctx().content_rect().contains(p)) } else { over_another_program() };
        if away {
            if down {
                self.drag_files_out();
            }
            return;
        }
        if let Some(p) = pos {
            l.follow(p.y - list.top(), list.height(), offset_rows(self.list_offset) as usize, self.results.len());
        }
        if !down {
            return self.put_down(&l);
        }
        let past = pos.map_or(0.0, |p| if p.y < list.top() { p.y - list.top() } else { (p.y - list.bottom()).max(0.0) });
        if past != 0.0 {
            // The further away, the faster.
            let now = Instant::now();
            if now >= l.next {
                self.list_wheel_rows += past.signum() as i32 * (1 + (past.abs() / (3.0 * ROW_H)) as i32);
                l.next = now + STEP;
            }
            ui.ctx().request_repaint_after(l.next - now);
        }
        self.lift = Some(l);
    }

    /// The list will show rows from `top` on: the held row stays under the
    /// pointer as it scrolls.
    pub(super) fn hold_rows(&mut self, ui: &egui::Ui, top: usize) {
        if let (Some(l), Some(list)) = (&mut self.lift, self.list_rect)
            && let Some(p) = ui.input(|i| i.pointer.interact_pos())
        {
            l.follow(p.y - list.top(), list.height(), top, self.results.len());
        }
        if self.lift.as_ref().is_some_and(|l| !l.sliding.is_empty() && l.left() > 0.0) {
            ui.ctx().request_repaint();
        }
    }

    fn put_down(&mut self, l: &Lift) {
        let (n, k) = (self.results.len(), l.rows.len());
        let Some(to) = l.to.filter(|&to| l.rows[0] != to || l.rows[k - 1] != to + k - 1) else { return };
        let at = |at: usize| self.entry_path(l.row_at(at));
        let (above, below) = (to.checked_sub(1).and_then(at), Some(to + k).filter(|&b| b < n).and_then(at));
        let paths: Vec<PathBuf> = l.rows.iter().filter_map(|&r| self.entry_path(r)).collect();
        // The playlist each file's row is from: the first that holds it.
        let key = crate::playlist::key;
        let lists: Vec<(&String, std::collections::HashSet<String>)> =
            self.res_lists.iter().filter_map(|n| Some((n, self.pls.get(n)?.paths.iter().map(|p| key(p)).collect()))).collect();
        let from = |p: &PathBuf| lists.iter().position(|(_, l)| l.contains(&key(p)));
        let list = paths.first().and_then(from).filter(|&l| paths.iter().all(|p| from(p) == Some(l)));
        // Beside the row they passed last: where a search shows only some of
        // a playlist's files, others can be between the two neighbours.
        let mut sides = [(above, true), (below, false)];
        if to + l.held < l.rows[l.held] {
            sides.reverse();
        }
        let beside = sides.into_iter().find_map(|(p, after)| Some((p.filter(|p| list.is_some() && from(p) == list)?, after)));
        let (Some(list), Some((beside, after))) = (list, beside) else {
            if lists.len() > 1 {
                self.notice = Some(Notice::info("Those are in different playlists"));
            }
            return;
        };
        let name = lists[list].0.clone();
        let was = self.edit_playlist(&name, |l| l.move_beside(&paths, &beside, after));
        self.undo_later(PlUndo { moved: true, rows: was.into_iter().map(|(at, path)| Removed { list: name.clone(), at, path }).collect() });
        // In the new order at once, and no answer to a search from before the
        // move shows the old one again.
        self.results = Arc::new((0..n).map(|at| self.results[l.row_at(at)]).collect());
        self.got_gen = self.sent_gen;
        self.scroll_intent.stay = true;
        let current = self.sel_row.and_then(|r| l.rows.binary_search(&r).ok()).unwrap_or(l.held);
        self.multi.clear();
        if k > 1 {
            self.multi.extend(Some(to), to + k - 1);
        }
        self.sel_row = Some(to + current);
        self.landed = Some((to..to + k, Instant::now()));
    }

    /// [Liam 2026-12-26, for the phone] Rows that were put down "very, very,
    /// very subtly flash blue". `first`: the first row drawn, and its top.
    pub(super) fn flash_landed(&mut self, ui: &egui::Ui, x: egui::Rangef, first: (usize, f32)) {
        let (Some((rows, at)), Some(list)) = (&self.landed, self.list_rect) else { return };
        let left = 1.0 - at.elapsed().as_secs_f32() / FLASH.as_secs_f32();
        if left <= 0.0 {
            self.landed = None;
            return;
        }
        let y = |row: usize| first.1 + (row as f32 - first.0 as f32) * ROW_H;
        // To the ends of the list, a little past the table's; rounded as
        // egui_extras rounds the ground of a selected row.
        let rect = egui::Rect::from_x_y_ranges(x, egui::Rangef::new(y(rows.start), y(rows.end)).intersection(list.y_range())).round_ui();
        if rect.is_positive() {
            ui.painter().rect_filled(rect, 0.0, self.pal().accent.gamma_multiply(FLASH_MOST * left));
        }
        ui.ctx().request_repaint();
    }

    /// In a playlist's view, in the grey gutter: each row's place in its
    /// playlist but the playing one's (its top is `playing`: the ▶ is there),
    /// and above them a # that goes back to the playlist's own order.
    /// `first`: the first row drawn, and its top.
    pub(super) fn places(&mut self, ui: &egui::Ui, gutter: egui::Rangef, first: (usize, f32), playing: Option<f32>) {
        let (Some(list), Some(head)) = (self.list_rect, self.header_rects.first().copied()) else { return };
        if self.res_lists.is_empty() {
            return;
        }
        let p = self.pal();
        let own = self.cfg.sort == SortKey::Playlist;
        let sharp = egui::Rect::from_x_y_ranges(gutter, head.y_range());
        let middle = egui::Align2::CENTER_CENTER;
        // Placed as egui places the other headings' labels, so that it stands
        // on their line at every scale (at 125 % it was a pixel higher).
        let text = ui.painter().layout_no_wrap("#".into(), FontId::proportional(SUB_FONT), if own { p.header_text } else { p.dim });
        let at = egui::emath::GuiRounding::round_ui(middle.anchor_size(sharp.center(), text.size()).min);
        ui.painter().galley(at, text, p.dim);
        if ui.interact(sharp, ui.scope_id().with("playlist order"), Sense::click()).clicked() {
            (self.cfg.sort, self.cfg.ascending) = (SortKey::Playlist, true);
        }
        let painter = ui.painter().with_clip_rect(list);
        let rows = (list.height() / ROW_H).ceil() as usize;
        for (i, place) in self.res_places.iter().skip(first.0).take(rows).enumerate() {
            let y = first.1 + i as f32 * ROW_H;
            if playing.is_some_and(|at| (at - y).abs() < ROW_H * 0.5) {
                continue;
            }
            let text = place_text(*place);
            // Smaller where three are too wide, to fit. Four could not be read.
            if text.len() <= 3 {
                let lay = |size: f32| painter.layout_no_wrap(text.clone(), FontId::proportional(size), p.dim);
                let mut text = lay(NUMBER_FONT);
                if text.size().x > GUTTER_ROOM {
                    text = lay(NUMBER_FONT * GUTTER_ROOM / text.size().x);
                }
                painter.galley(egui::pos2(gutter.center() - text.size().x * 0.5, beside_line(ui, y, &text)), text, p.dim);
            }
        }
    }
}

/// How wide a place in the gutter may be.
const GUTTER_ROOM: f32 = 11.0;

/// [Liam 2026-12-27: "I want hexadecimal"] A row's place as the gutter shows
/// it: 1 to 9, A to F, 10. Only there: counts of files stay decimal.
pub(super) fn place_text(place: u32) -> String {
    format!("{place:X}")
}

#[cfg(test)]
mod tests {
    use super::app_tests::Rig;
    use super::*;

    fn lift(rows: &[usize], held: usize, to: Option<usize>) -> Lift {
        Lift { rows: rows.to_vec(), results: 0, current: None, held, to, next: Instant::now(), sliding: Vec::new(), since: Instant::now() }
    }

    #[test]
    fn lifted_rows_are_drawn_where_they_would_land() {
        let drawn = |rows: &[usize], to, n| (0..n).map(|at| lift(rows, 0, to).row_at(at)).collect::<Vec<_>>();
        assert_eq!(drawn(&[1], None, 4), [0, 1, 2, 3]);
        assert_eq!(drawn(&[1], Some(3), 5), [0, 2, 3, 1, 4]);
        assert_eq!(drawn(&[3], Some(0), 5), [3, 0, 1, 2, 4]);
        assert_eq!(drawn(&[1, 2, 5], Some(1), 7), [0, 1, 2, 5, 3, 4, 6]);
        assert_eq!(drawn(&[0, 3, 6], Some(4), 7), [1, 2, 4, 5, 0, 3, 6]);
        assert_eq!(drawn(&[0, 1], Some(0), 2), [0, 1]);
        // Against the plain way of doing it.
        for bits in 1u32..64 {
            let rows: Vec<usize> = (0..6).filter(|r| bits >> r & 1 == 1).collect();
            for to in 0..=6 - rows.len() {
                let mut want: Vec<usize> = (0..6).filter(|r| !rows.contains(r)).collect();
                want.splice(to..to, rows.iter().copied());
                assert_eq!(drawn(&rows, Some(to), 6), want, "{rows:?} to {to}");
            }
        }
    }

    const LEFT: egui::PointerButton = egui::PointerButton::Primary;

    fn press(pos: egui::Pos2, pressed: bool) -> Event {
        Event::PointerButton { pos, button: LEFT, pressed, modifiers: Modifiers::NONE }
    }

    fn at_row(r: &Rig, row: f32) -> egui::Pos2 {
        r.app.list_rect.unwrap().left_top() + Vec2::new(60.0, ROW_H * (row + 0.5))
    }

    fn lift_row(r: &mut Rig, row: f32) {
        let at = at_row(r, row);
        r.frame(vec![Event::PointerMoved(at)]);
        r.frame(vec![press(at, true)]);
        r.frame(vec![Event::PointerMoved(at + Vec2::new(12.0, 0.0))]);
        assert!(r.app.lift.is_some());
    }

    fn drag(r: &mut Rig, from: f32, to: f32) {
        lift_row(r, from);
        let at = at_row(r, to);
        r.frame(vec![Event::PointerMoved(at)]);
        r.frame(vec![press(at, false)]);
        assert!(r.app.lift.is_none());
    }

    /// The files in the list's order, and in the playlist's: "0123".
    fn order(a: &App) -> (String, String) {
        let stem = |p: &std::path::Path| p.file_stem().unwrap().to_string_lossy().into_owned();
        ((0..a.results.len()).map(|r| stem(&a.entry_path(r).unwrap())).collect(), a.pls.get("t").unwrap().paths.iter().map(|p| stem(p)).collect())
    }

    fn both(s: &str) -> (String, String) {
        (s.into(), s.into())
    }

    #[test]
    fn a_row_is_dragged_to_another_place() {
        let Some(mut r) = Rig::new("reorder", &[0.1; 6], |c| c.autoplay = false) else { return };
        drag(&mut r, 1.0, 3.0);
        // In the same frame, without waiting for the search.
        assert_eq!(order(&r.app), both("023145"));
        assert_eq!((r.app.sel_row, r.app.drag_out.is_some()), (Some(3), false));
        assert!(r.app.landed.is_some());
        drag(&mut r, 5.0, 0.0);
        assert_eq!(order(&r.app), both("502314"));
        // The same after the search has answered, and saved.
        let sent = r.app.sent_gen;
        r.frames_until(|a| a.got_gen > sent);
        assert_eq!(order(&r.app), both("502314"));
        assert_eq!(*r.app.res_places, [1, 2, 3, 4, 5, 6]);
        // Ctrl+Z, one move at a time.
        r.app.undo_remove();
        r.frames_until(|a| order(a) == both("023145"));
        r.app.undo_remove();
        r.frames_until(|a| order(a) == both("012345"));
        assert!(r.app.pl_undo.is_empty());
        // Back where it was, or a click that slipped: nothing is edited.
        let edits = r.app.pl_edits;
        lift_row(&mut r, 2.0);
        let (away, home) = (at_row(&r, 4.0), at_row(&r, 2.0));
        r.frame(vec![Event::PointerMoved(away)]);
        r.frame(vec![Event::PointerMoved(home)]);
        r.frame(vec![press(home, false)]);
        drag(&mut r, 2.0, 2.0);
        assert_eq!((order(&r.app), r.app.pl_edits), (both("012345"), edits));
    }

    /// The rows between make room in 0.1 s; the lifted one is there at once.
    #[test]
    fn rows_make_room_little_by_little() {
        let Some(mut r) = Rig::new("reorder-slide", &[0.1; 6], |c| c.autoplay = false) else { return };
        let y = |r: &mut Rig, name: &str| (r.drawn(name).unwrap().center().y - r.app.list_rect.unwrap().top()) / ROW_H - 0.5;
        let still: Vec<f32> = (0..6).map(|i| y(&mut r, &format!("{i}.wav"))).collect();
        lift_row(&mut r, 1.0);
        let to = at_row(&r, 3.0);
        r.frame(vec![Event::PointerMoved(to)]);
        for (ms, left) in [(0u64, 1.0), (50, 0.25), (100, 0.0)] {
            r.app.lift.as_mut().unwrap().since = Instant::now() - Duration::from_millis(ms);
            let now: Vec<f32> = (0..6).map(|i| y(&mut r, &format!("{i}.wav")) - still[i]).collect();
            for (now, want) in now.iter().zip([0.0, 2.0, left - 1.0, left - 1.0, 0.0, 0.0]) {
                assert!((now - want).abs() < 0.3, "{ms} ms: {now} for {want}");
            }
        }
        let l = r.app.lift.as_ref().unwrap();
        assert!((0..6).all(|at| l.slide(at).is_none()));
    }

    /// egui takes the row a drag began on for the one under the pointer: it
    /// stayed lit while its file was drawn elsewhere.
    #[test]
    fn no_other_row_is_lit_while_one_is_carried() {
        let Some(mut r) = Rig::new("reorder-lit", &[0.1; 6], |c| c.autoplay = false) else { return };
        let hover = r.app.pal().hover;
        let lit = |r: &mut Rig, events| {
            let shapes = r.draw(events).shapes;
            shapes.iter().filter(|s| matches!(&s.shape, egui::Shape::Rect(b) if b.fill == hover)).count()
        };
        let (from, to) = (at_row(&r, 1.0), at_row(&r, 4.0));
        r.frame(vec![Event::PointerMoved(from)]);
        r.frame(Vec::new());
        assert!(lit(&mut r, Vec::new()) > 0, "the row under the pointer");
        lift_row(&mut r, 1.0);
        for events in [vec![Event::PointerMoved(to)], Vec::new(), vec![press(to, false)], Vec::new()] {
            assert_eq!(lit(&mut r, events), 0);
        }
        assert_eq!(order(&r.app), both("023415"));
    }

    /// Pressed at the very edge of a row and let go a point further on, on
    /// the next: the two swapped places, and the file didn't play.
    #[test]
    fn a_click_that_slips_off_its_row_is_a_click() {
        let Some(mut r) = Rig::new("reorder-slip", &[0.1; 6], |c| c.autoplay = true) else { return };
        for row in [2, 3] {
            r.app.select(0, false, false);
            r.app.toggle_row(row);
            r.app.toggle_row(5);
            let edits = r.app.pl_edits;
            let at = r.app.list_rect.unwrap().left_top() + Vec2::new(60.0, ROW_H * (row + 1) as f32 - 0.5);
            r.frame(vec![Event::PointerMoved(at)]);
            r.frame(vec![press(at, true)]);
            for dy in [1.0, 2.0] {
                r.frame(vec![Event::PointerMoved(at + Vec2::new(0.0, dy))]);
                assert!(r.app.slip.is_some() && r.app.lift.is_none());
            }
            r.frame(vec![press(at + Vec2::new(0.0, 2.0), false)]);
            assert_eq!((order(&r.app), r.app.pl_edits), (both("012345"), edits));
            assert_eq!((r.app.sel_row, r.app.multi.len(), r.app.slip.is_some()), (Some(row), 0, false));
            assert!(r.app.player.current.as_ref().is_some_and(|c| c.path.ends_with(format!("{row}.wav"))), "it plays");
        }
        // Further, it is a drag.
        drag(&mut r, 2.4, 3.0);
        assert_eq!(order(&r.app), both("013245"));
    }

    /// Another program changed the playlist: the move is not saved, and
    /// Ctrl+Z doesn't undo it in what that program wrote.
    #[test]
    fn a_move_that_was_not_saved_is_not_undone() {
        let Some(mut r) = Rig::new("reorder-refused", &[0.1; 4], |c| c.autoplay = false) else { return };
        let file = r.dir.join("lists").join("t.m3u8");
        let theirs = std::fs::read_to_string(&file).unwrap() + "C:/elsewhere/x.wav\n";
        std::fs::write(&file, &theirs).unwrap();
        drag(&mut r, 3.0, 0.0);
        assert_eq!(r.app.pl_undo.len(), 1);
        r.frames_until(|a| a.notice.as_ref().is_some_and(|n| n.text.starts_with("Not saved")) && a.pls.get("t").is_some_and(|l| l.paths.len() == 5));
        assert!(r.app.pl_undo.is_empty());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), theirs);
    }

    #[test]
    fn several_rows_move_as_one() {
        let Some(mut r) = Rig::new("reorder-many", &[0.1; 6], |c| c.autoplay = false) else { return };
        r.app.select(0, false, false);
        r.app.toggle_row(2);
        r.app.toggle_row(3);
        // A slip of the mouse doesn't gather them.
        drag(&mut r, 2.0, 2.0);
        assert_eq!(order(&r.app), both("012345"));
        drag(&mut r, 2.0, 4.0);
        assert_eq!(order(&r.app), both("145023"));
        assert_eq!(r.app.multi.len(), 3);
        let moved = r.app.multi.rows().map(|x| order(&r.app).0.as_bytes()[x] as char).collect::<String>();
        assert_eq!(moved, "023");
        assert_eq!(r.app.sel_path, r.app.entry_path(r.app.sel_row.unwrap()));
        r.app.undo_remove();
        r.frames_until(|a| order(a) == both("012345"));
    }

    #[test]
    fn a_drag_ends_without_a_move() {
        let Some(mut r) = Rig::new("reorder-not", &[0.1; 6], |c| c.autoplay = false) else { return };
        let to = at_row(&r, 4.0);
        // Esc.
        lift_row(&mut r, 1.0);
        r.frame(vec![Event::PointerMoved(to)]);
        r.frame(vec![Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }]);
        assert!(r.app.lift.is_none() && r.app.query == "pl:t");
        r.frame(vec![press(to, false)]);
        // Another program in front, while the button is held.
        lift_row(&mut r, 1.0);
        r.frame(vec![Event::PointerMoved(to)]);
        r.focused = false;
        r.frame(Vec::new());
        assert!(r.app.lift.is_none());
        r.focused = true;
        r.frame(Vec::new());
        r.frame(vec![press(to, false)]);
        assert_eq!(order(&r.app), both("012345"));
        // Another file selected under it.
        lift_row(&mut r, 1.0);
        r.frame(vec![Event::PointerMoved(to)]);
        r.app.select(5, false, false);
        r.frame(vec![press(to, false)]);
        assert_eq!(order(&r.app), both("012345"));
        // By name a drag takes the file out at once. (Only the list is drawn,
        // so no OS drag can start.)
        r.app.cfg.sort = SortKey::Name;
        r.app.drag_row(&egui::Context::default(), 1);
        assert_eq!((r.app.lift.is_none(), r.app.drag_out.take().is_some()), (true, DRAG_OUT_SUPPORTED));
    }

    /// Out of the window it is a drag of the files, and the rows stay; also
    /// on the way to another window with Alt+Tab.
    #[test]
    fn leaving_the_window_takes_the_files_out() {
        let Some(mut r) = Rig::new("reorder-out", &[0.1; 6], |c| c.autoplay = false) else { return };
        for leave in [Event::PointerMoved(egui::pos2(950.0, 100.0)), Event::ModifiersChanged(Modifiers::ALT)] {
            leave_with(&mut r, leave);
        }
    }

    fn leave_with(r: &mut Rig, leave: Event) {
        let ctx = egui::Context::default();
        fonts::install(&ctx);
        let screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(900.0, 600.0)));
        // The list alone stands higher up.
        for _ in 0..2 {
            let _ = ctx.run_ui(egui::RawInput { screen_rect, ..Default::default() }, |ui| r.app.table(ui));
        }
        let (from, over) = (at_row(r, 1.0), at_row(r, 3.0));
        for e in [Event::PointerMoved(from), Event::PointerMoved(from), press(from, true), Event::PointerMoved(over), Event::PointerMoved(over)] {
            let _ = ctx.run_ui(egui::RawInput { screen_rect, events: vec![e], ..Default::default() }, |ui| r.app.table(ui));
        }
        assert!(r.app.lift.as_ref().is_some_and(|l| l.to == Some(3)) && r.app.drag_out.is_none());
        let _ = ctx.run_ui(egui::RawInput { screen_rect, events: vec![leave], ..Default::default() }, |ui| r.app.table(ui));
        assert!(r.app.lift.is_none());
        let files = match r.app.drag_out.take() {
            Some(DragOut::Files(f)) => f,
            _ => Vec::new(),
        };
        assert_eq!(files.iter().map(|f| f.ends_with("1.wav")).collect::<Vec<_>>(), [true; DRAG_OUT_SUPPORTED as usize]);
        assert_eq!(order(&r.app), both("012345"));
    }

    /// Held below the list, it scrolls, and the row stays under the pointer.
    #[test]
    fn a_long_list_scrolls_under_a_lifted_row() {
        let Some(mut r) = Rig::new("reorder-long", &[0.01; 60], |c| c.autoplay = false) else { return };
        lift_row(&mut r, 0.0);
        let list = r.app.list_rect.unwrap();
        let (below, t) = (egui::pos2(60.0, list.bottom() + 30.0), Instant::now());
        r.frame(vec![Event::PointerMoved(below)]);
        r.frames_until(|a| offset_rows(a.list_offset) >= 4.0);
        assert!(t.elapsed() >= STEP * 3, "{:?} for four rows", t.elapsed());
        let l = r.app.lift.as_ref().unwrap();
        let last = offset_rows(r.app.list_offset) as usize + ((list.height() - 1.0) / ROW_H) as usize;
        assert_eq!((l.to, l.row_at(last)), (Some(last), 0));
        r.frame(vec![press(below, false)]);
        let at = r.app.sel_row.unwrap();
        assert!(at >= last && order(&r.app).0 == order(&r.app).1, "row {at}, was over {last}");
    }

    #[test]
    fn rows_of_two_playlists_stay_apart() {
        let Some(mut r) = Rig::new("reorder-two", &[0.1; 6], |c| c.autoplay = false) else { return };
        let three: Vec<PathBuf> = (3..6).map(|i| r.dir.join(format!("{i}.wav"))).collect();
        r.app.edit_playlist("t", |l| l.remove_all(&three));
        r.app.edit_playlist("u", |l| l.add(three));
        r.app.query = "pl:t;u".into();
        r.frames_until(|a| a.res_lists.len() == 2 && a.results.len() == 6);
        assert_eq!(*r.app.res_places, [1, 2, 3, 1, 2, 3]);
        drag(&mut r, 0.0, 4.0);
        assert_eq!(r.app.notice.take().unwrap().text, "Those are in different playlists");
        assert_eq!(order(&r.app), ("012345".into(), "012".into()));
        // To the end of its own it goes.
        drag(&mut r, 0.0, 2.0);
        assert_eq!(order(&r.app), ("120345".into(), "120".into()));
    }

    /// Its playlist deleted or renamed meanwhile, a move has nothing to go
    /// back to: Ctrl+Z made an empty playlist of that name.
    #[test]
    fn ctrl_z_makes_no_playlist_that_is_gone() {
        let Some(mut r) = Rig::new("reorder-gone", &[0.1; 4], |c| c.autoplay = false) else { return };
        drag(&mut r, 0.0, 2.0);
        let file = r.dir.join("lists").join("t.m3u8");
        let saved = || std::fs::read_to_string(&file).is_ok_and(|s| s.find("0.wav") > s.find("2.wav"));
        let t = Instant::now();
        while !saved() {
            assert!(t.elapsed() < Duration::from_secs(5), "the move was never saved");
            std::thread::sleep(Duration::from_millis(10));
        }
        std::fs::remove_file(&file).unwrap();
        r.app.reload_playlists();
        r.frames_until(|a| a.pls.get("t").is_none());
        r.app.undo_remove();
        assert!(r.app.pls.get("t").is_none() && r.app.pl_undo.is_empty());
    }

    #[test]
    fn the_sharp_goes_back_to_the_playlists_order() {
        let Some(mut r) = Rig::new("reorder-sharp", &[0.1; 3], |c| c.autoplay = false) else { return };
        drag(&mut r, 0.0, 2.0);
        r.app.cfg.sort = SortKey::Name;
        r.frames_until(|a| order(a).0 == "012" && *a.res_places == [3, 1, 2]);
        let sharp = r.drawn("#").unwrap().center();
        r.click(sharp);
        r.frames_until(|a| order(a) == both("120"));
        r.app.query = String::new();
        r.frames_until(|a| a.res_lists.is_empty());
        assert!(r.drawn("#").is_none());
    }
}

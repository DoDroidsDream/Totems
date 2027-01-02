//! The playback keys in the status bar, as on the phone (`transport` in
//! `ios/TotemsProof/ContentView.swift`, `step` in `ios/ffi/src/playback.rs`):
//! previous, play or pause, stop, next.

use super::*;

/// A key's width, in points.
const KEY_W: f32 = 22.0;
/// All four.
pub(super) const KEYS_W: f32 = 4.0 * KEY_W;
/// [Liam 2026-12-27, for the phone] How long a key's flash takes to go once
/// it's let go: "a lot quicker" than a row's.
const KEY_FLASH: Duration = Duration::from_millis(200);
/// How many files Previous can go back through under Shuffle Playlist.
const MAX_BEFORE: usize = 1000;

/// The key `i` from the left.
fn key_id(i: usize) -> egui::Id {
    egui::Id::unique(("playback-key", i))
}

impl App {
    /// The four keys. They keep their place whatever is beside them, so that
    /// Next can be clicked again and again.
    pub(super) fn playback_keys(&mut self, ui: &mut egui::Ui) {
        let p = self.pal();
        // While a file loads, the key stays as it was: a sound that ends or
        // fails at once doesn't flash ‖.
        if !self.player.loading() {
            self.key_pauses = self.player.state() == State::Playing;
        }
        let (row, _) = ui.allocate_exact_size(Vec2::new(KEYS_W, ui.spacing().interact_size.y), Sense::hover());
        // As high as the bar: the window's last pixels count too.
        let row = row.expand2(Vec2::new(0.0, 3.0));
        let play = if self.key_pauses { Transport::Pause } else { Transport::Play };
        for (i, icon) in [Transport::Previous, play, Transport::Stop, Transport::Next].into_iter().enumerate() {
            let at = egui::Rect::from_min_size(row.min + Vec2::new(i as f32 * KEY_W, 0.0), Vec2::new(KEY_W, row.height()));
            let resp = ui.interact(at, key_id(i), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{icon:?}")));
            if resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_down()) {
                self.key_lit = Some((i, Instant::now()));
            }
            if let Some((_, since)) = self.key_lit.filter(|lit| lit.0 == i) {
                let left = 1.0 - since.elapsed().as_secs_f32() / KEY_FLASH.as_secs_f32();
                if left > 0.0 {
                    ui.painter().rect_filled(at, 0.0, p.accent.gamma_multiply(reorder::FLASH_MOST * left));
                    ui.ctx().request_repaint();
                } else {
                    self.key_lit = None;
                }
            }
            paint_transport(ui.painter(), at.center(), icon, if resp.hovered() { p.text } else { p.dim });
            if resp.clicked() {
                // As a click on a row or the waveform: Space is play / pause.
                self.list_focus = true;
                match icon {
                    Transport::Previous => self.step(false),
                    Transport::Next => self.step(true),
                    Transport::Stop => self.player.stop(),
                    Transport::Play | Transport::Pause => self.play_or_pause(),
                }
                // The play key was drawn as it was before.
                ui.ctx().request_repaint();
            }
        }
    }

    /// What can be heard (or is paused) pauses or goes on, whichever row is
    /// selected; at rest the selected file plays, or the first.
    fn play_or_pause(&mut self) {
        if matches!(self.player.state(), State::Playing | State::Paused) {
            return self.player.toggle_pause();
        }
        if self.sel_path.is_none() {
            if let Some(path) = self.player.current.as_ref().map(|c| c.path.clone()) {
                return self.player.play(path, 0.0);
            }
            self.select(0, true, false);
        }
        self.play_selected_or_range();
    }

    /// Next and Previous: play the row below or above the file that plays
    /// (or is paused), at rest the selected one; with neither in the list,
    /// the first. In a playlist view they follow Loop Playlist round the
    /// ends, and Shuffle Playlist: Next is a file that could follow if this
    /// one ended, Previous the one before.
    fn step(&mut self, forward: bool) {
        let n = self.results.len();
        if n == 0 {
            return;
        }
        let heard = self.player.current.clone().filter(|_| matches!(self.player.state(), State::Playing | State::Paused));
        let heard_row = heard.as_ref().and_then(|c| row_of(self.res_index.as_ref()?, &self.results, &c.path));
        // Taken out of this playlist while it plays: between its neighbours.
        let after = match &heard {
            Some(c) if heard_row.is_none() => self.after_removed(self.removed_playing.as_ref(), c.load_gen),
            _ => None,
        };
        let row = if after.is_some() { None } else { heard_row.or(self.sel_row).filter(|r| *r < n) };
        let in_pl = !self.res_lists.is_empty();
        let (shuffle, loop_pl) = (in_pl && self.cfg.shuffle_playlist, in_pl && self.cfg.loop_playlist);
        let to = if shuffle && forward {
            let cur = row.and_then(|r| self.entry_path(r)).or_else(|| heard.map(|c| c.path));
            self.shuffled(row, cur, loop_pl)
        } else if shuffle {
            let mut back = None;
            while back.is_none() && self.shuffle_for == self.res_lists {
                let Some(p) = self.shuffle_before.pop() else { break };
                back = self.res_index.as_ref().and_then(|ix| row_of(ix, &self.results, &p));
            }
            back
        } else {
            match (row.map(|r| r + 1).or(after), row.or(after)) {
                (Some(below), _) if forward => next_row(below, loop_pl, n),
                (_, Some(here)) => here.checked_sub(1).or(loop_pl.then(|| n - 1)),
                _ => Some(0),
            }
        };
        if let Some(to) = to {
            self.select(to, true, false);
            self.play_selected(0.0);
        }
    }

    /// The row that follows the playing file (load `load_gen`) after it was
    /// taken out of this playlist: the first still there of those that did.
    pub(super) fn after_removed(&self, removed: Option<&(u64, Vec<String>, Vec<PathBuf>)>, load_gen: u64) -> Option<usize> {
        let (_, _, next) = removed.filter(|(load, lists, _)| *load == load_gen && *lists == self.res_lists)?;
        let ix = self.res_index.as_ref()?;
        Some(next.iter().find_map(|p| row_of(ix, &self.results, p)).unwrap_or(self.results.len()))
    }

    /// Shuffle Playlist: the row to play after `row` (the file `cur`), which
    /// has had its turn.
    pub(super) fn shuffled(&mut self, row: Option<usize>, cur: Option<PathBuf>, loop_pl: bool) -> Option<usize> {
        if self.shuffle_for != self.res_lists {
            self.shuffle_for = self.res_lists.clone();
            self.shuffle_played.clear();
            self.shuffle_before.clear();
        }
        self.shuffle_played.extend(cur.clone());
        // xorshift: no need for more.
        let mut x = self.shuffle_rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.shuffle_rng = x;
        let (next, again) =
            shuffled_row(row, self.results.len(), loop_pl, |i| self.entry_path(i).is_some_and(|p| self.shuffle_played.contains(&p)), x);
        // The round is over, whether another follows by itself or the next
        // file to be started begins one.
        if again || next.is_none() {
            self.shuffle_played.clear();
        }
        if let (Some(_), Some(cur)) = (next, cur) {
            self.shuffle_before.push(cur);
            if self.shuffle_before.len() > MAX_BEFORE {
                self.shuffle_before.remove(0);
            }
        }
        next
    }
}

#[cfg(test)]
mod tests {
    use super::app_tests::Rig;
    use super::*;

    const PREVIOUS: usize = 0;
    const PLAY: usize = 1;
    const STOP: usize = 2;
    const NEXT: usize = 3;

    fn place(r: &Rig, key: usize) -> egui::Rect {
        r.ctx.read_response(key_id(key)).expect("the key").rect
    }

    fn click(r: &mut Rig, key: usize) {
        r.click(place(r, key).center());
    }

    /// The file that plays or is paused, and the selected row.
    fn at(r: &Rig) -> (Option<String>, Option<usize>) {
        let name = r.app.player.current.as_ref().map(|c| c.path.file_stem().unwrap().to_string_lossy().into_owned());
        (name, r.app.sel_row)
    }

    fn on(row: usize) -> (Option<String>, Option<usize>) {
        (Some(row.to_string()), Some(row))
    }

    #[test]
    fn the_keys_do_what_they_say() {
        // Autoplay on Select and Autoplay Next off: a key plays all the same.
        let Some(mut r) = Rig::new("keys", &[20.0; 4], |c| c.autoplay = false) else { return };
        click(&mut r, STOP);
        assert_eq!(at(&r), (None, None), "nothing to stop");
        click(&mut r, PLAY);
        assert_eq!(at(&r), on(0), "nothing selected: the first");
        click(&mut r, NEXT);
        click(&mut r, NEXT);
        assert_eq!(at(&r), on(2));
        click(&mut r, PREVIOUS);
        assert_eq!(at(&r), on(1));
        // Paused and on again, the same sound, whichever row is selected.
        r.frames_until(|a| !a.player.loading());
        r.app.select(3, false, false);
        let load = r.app.player.current.as_ref().unwrap().load_gen;
        for (state, pauses) in [(State::Paused, false), (State::Playing, true)] {
            click(&mut r, PLAY);
            r.frame(Vec::new());
            assert_eq!((r.app.player.state(), r.app.key_pauses), (state, pauses));
            assert_eq!(r.app.player.current.as_ref().unwrap().load_gen, load);
        }
        // Next goes on from what plays, not from the selected row.
        click(&mut r, NEXT);
        assert_eq!(at(&r), on(2));
        click(&mut r, STOP);
        assert_eq!(at(&r), (None, Some(2)));
        r.frame(Vec::new());
        assert!(!r.app.key_pauses);
        click(&mut r, NEXT);
        assert_eq!(at(&r), on(3), "after Stop, from the selected row");
        // The ends: nothing, or with Loop Playlist round.
        let load = r.app.player.current.as_ref().unwrap().load_gen;
        click(&mut r, NEXT);
        assert_eq!(r.app.player.current.as_ref().unwrap().load_gen, load, "goes on playing");
        r.app.cfg.loop_playlist = true;
        click(&mut r, NEXT);
        assert_eq!(at(&r), on(0));
        click(&mut r, PREVIOUS);
        assert_eq!(at(&r), on(3));
        // The keyboard is the list's now: Space is play / pause.
        assert!(r.app.list_focus);
        // No results: nothing to step to.
        r.app.query = "pl:t nosuchfile".into();
        r.frames_until(|a| a.results.is_empty());
        click(&mut r, NEXT);
        assert_eq!(at(&r).0, Some("3".into()));
    }

    #[test]
    fn previous_goes_back_the_way_shuffle_came() {
        let Some(mut r) = Rig::new("keys-shuffle", &[20.0; 5], |c| c.shuffle_playlist = true) else { return };
        r.app.select(2, false, false);
        r.app.play_selected(0.0);
        let mut seen = vec![at(&r)];
        for _ in 0..4 {
            click(&mut r, NEXT);
            seen.push(at(&r));
        }
        let each: std::collections::HashSet<_> = seen.iter().collect();
        assert_eq!(each.len(), 5, "each file once: {seen:?}");
        while let Some(was) = seen.pop() {
            assert_eq!(at(&r), was);
            click(&mut r, PREVIOUS);
        }
        assert_eq!(at(&r), on(2), "nothing before the first");
    }

    /// As on the phone: between the neighbours it had.
    #[test]
    fn the_keys_go_on_from_a_file_that_was_taken_out() {
        for (key, next) in [(NEXT, "2"), (PREVIOUS, "0")] {
            let Some(mut r) = Rig::new(&format!("keys-removed-{key}"), &[20.0; 4], |c| c.autoplay = false) else { return };
            r.app.select(1, false, false);
            r.app.play_selected(0.0);
            r.app.remove_from_playlist();
            r.frames_until(|a| a.results.len() == 3);
            r.app.select(2, false, false);
            click(&mut r, key);
            assert_eq!(at(&r).0.as_deref(), Some(next));
        }
    }

    /// The keys stay where they are while the time, the format and the
    /// notice beside them come, go and change, and nothing runs over them.
    #[test]
    fn the_keys_keep_their_place() {
        let Some(mut r) = Rig::new("keys-place", &[20.0; 2], |c| c.autoplay = false) else { return };
        for (width, ppp) in [(420.0, 1.0), (420.0, 1.5), (900.0, 1.0), (900.0, 1.25), (900.0, 2.0)] {
            r.size.x = width;
            r.ctx.set_pixels_per_point(ppp);
            r.app.player.stop();
            r.app.notice = None;
            (0..4).for_each(|_| r.frame(Vec::new()));
            let keys = |r: &Rig| [PREVIOUS, PLAY, STOP, NEXT].map(|k| place(r, k));
            let rest = keys(&r);
            assert!(rest.iter().all(|k| k.width() == KEY_W && k.left() > GUTTER && k.right() < width));
            r.app.play_selected_or_range();
            click(&mut r, NEXT);
            r.frames_until(|a| !a.player.loading() && a.player.info().is_some());
            r.app.notice = Some(Notice::error("A long notice. ".repeat(20)));
            let bar = r.app.wave_rect.unwrap().bottom();
            let shapes = r.draw(Vec::new()).shapes;
            assert_eq!(keys(&r), rest, "{width} wide at {ppp}");
            let (from, to) = (rest[0].left(), rest[3].right());
            let (mut texts, mut icons) = (0, 0);
            for s in &shapes {
                match &s.shape {
                    egui::Shape::Text(t) if t.pos.y > bar => {
                        let t = t.visual_bounding_rect();
                        assert!(t.right() <= from || t.left() >= to, "{t:?} over the keys, {from} to {to}, {width} wide at {ppp}");
                        texts += 1;
                    }
                    // ⏮ two shapes, ‖ two, ■ one, ⏭ two.
                    egui::Shape::Path(q) if q.points[0].y > bar => icons += 1,
                    _ => (),
                }
            }
            assert!(texts >= 2, "the notice and the volume");
            assert_eq!(icons, 7);
        }
    }

    /// [Liam 2026-12-27, for the phone] "The subtle, very subtle blue flash"
    /// on the key that is pressed, gone 0.2 s after it. Then no more frames.
    #[test]
    fn a_pressed_key_flashes() {
        let Some(mut r) = Rig::new("keys-flash", &[20.0], |c| c.autoplay = false) else { return };
        let stop = place(&r, STOP);
        let blue = |r: &mut Rig| {
            let shapes = r.draw(Vec::new()).shapes;
            shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Rect(b) if b.rect.contains(stop.center()) && b.rect.width() <= KEY_W + 0.1 && b.fill.b() > b.fill.r() && (1..60).contains(&b.fill.a())))
        };
        assert!(!blue(&mut r));
        r.frame(vec![Event::PointerMoved(stop.center())]);
        r.frame(vec![app_tests::button(stop.center(), egui::PointerButton::Primary, true)]);
        std::thread::sleep(KEY_FLASH * 2);
        assert!(blue(&mut r), "as long as it's held");
        r.frame(vec![app_tests::button(stop.center(), egui::PointerButton::Primary, false)]);
        assert!(blue(&mut r));
        std::thread::sleep(KEY_FLASH);
        assert!(!blue(&mut r));
        assert!(r.app.key_lit.is_none());
    }
}

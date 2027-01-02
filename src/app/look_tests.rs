//! The look of the main window (`docs/STYLE_GUIDE.md`): each text's size and
//! face, one line of text across a row, what is blue, and a waveform that
//! runs from edge to edge.

use super::app_tests::{Rig, button, press};
use super::*;
use egui::epaint::TextShape;
use egui::{PointerButton::*, pos2};

/// The scales Windows offers.
const SCALES: [f32; 5] = [1.0, 1.25, 1.5, 1.75, 2.0];

/// The texts a frame draws.
fn texts(r: &mut Rig) -> Vec<TextShape> {
    let mut out = Vec::new();
    for s in r.draw(Vec::new()).shapes {
        if let egui::Shape::Text(t) = s.shape {
            out.push(t);
        }
    }
    out
}

fn text_of(t: &TextShape) -> &str {
    &t.galley.job.text
}

/// Draw at this scale from now on, in a window with room for every column.
fn scale(r: &mut Rig, ppp: f32) {
    r.size = Vec2::new(1500.0, 760.0);
    r.ctx.set_pixels_per_point(ppp);
    (0..4).for_each(|_| r.frame(Vec::new())); // a fallback font comes a frame later
}

/// The pixel each of these letters stands on. Letters with flat feet, on the
/// baseline in every font: Grenze Gotisch has only `z`, `1` and `2`.
fn feet(t: &TextShape, ppp: f32, flat: &str) -> Vec<(char, i32)> {
    let top = (t.pos.y * ppp).round() / ppp; // as egui draws it
    let foot = |row: &egui::epaint::text::PlacedRow, g: &egui::epaint::text::Glyph| {
        let quad = &row.visuals.mesh.vertices[g.first_vertex as usize..][..4];
        let low = quad.iter().map(|v| v.pos.y).fold(f32::MIN, f32::max);
        ((top + row.pos.y + low) * ppp).round() as i32
    };
    let rows = t.galley.rows.iter();
    rows.flat_map(|row| row.glyphs.iter().filter(|g| flat.contains(g.chr)).map(|g| (g.chr, foot(row, g))).collect::<Vec<_>>()).collect()
}

/// The pixel a text stands on by what its font says of its first letter.
fn baseline(t: &TextShape, ppp: f32) -> f32 {
    let row = &t.galley.rows[0];
    (((t.pos.y * ppp).round() / ppp + row.pos.y + row.glyphs[0].pos.y) * ppp).round()
}

/// Rows of these names, all in one folder.
fn list(r: &mut Rig, names: &[&str]) {
    let entries = names.iter().map(|n| crate::index::RawEntry { dir: 0, name: n.to_string(), size: 47 << 10, mtime: 1_700_000_000 });
    r.app.res_index = Some(Arc::new(Index::build(vec!["F:\\Hill 12".into()], entries.collect())));
    r.app.results = Arc::new((0..names.len() as u32).collect());
}

/// Names are in another face and a bigger size than the other columns, and
/// what it lacks comes from up to five more. All of a row stands on one line.
#[test]
#[cfg(windows)]
fn a_row_stands_on_one_line() {
    let Some(mut r) = Rig::new("look-line", &[0.1], |c| c.autoplay = false) else { return };
    list(&mut r, &["12z НПТ ΗΠΙ ♯ Ｈ z21.wav"]);
    r.app.highlights = vec!["12z".into()];
    for ppp in SCALES {
        scale(&mut r, ppp);
        let row = r.app.list_rect.unwrap().top() + ROW_H * 0.5;
        let mut seen = Vec::new();
        for t in texts(&mut r).iter().filter(|t| t.visual_bounding_rect().y_range().contains(row) && t.pos.x > GUTTER) {
            let name = text_of(t).ends_with(".wav");
            seen.extend(feet(t, ppp, if name { "z12НПТΗΠΙ♯Ｈ" } else { "HFilK127" }));
        }
        assert!(seen.len() >= 24, "{seen:?}");
        assert!(seen.iter().all(|s| s.1 == seen[0].1), "at {ppp}: {seen:?}");
    }
}

/// The "#" in the gutter is a heading like the others. (It has no foot: its
/// baseline is asked for.)
#[test]
fn the_headings_stand_on_one_line() {
    let Some(mut r) = Rig::new("look-headings", &[0.1; 3], |c| c.autoplay = false) else { return };
    r.frames_until(|a| *a.res_places == [1, 2, 3]);
    for ppp in SCALES {
        scale(&mut r, ppp);
        let heads: Vec<_> = texts(&mut r).into_iter().filter(|t| ["#", "Name", "Path", "Length", "Size", "Date Modified"].contains(&text_of(t))).collect();
        let seen: Vec<_> = heads.iter().map(|t| (text_of(t), baseline(t, ppp))).collect();
        assert_eq!(seen.len(), 6);
        assert!(seen.iter().all(|s| s.1 == seen[0].1), "at {ppp}: {seen:?}");
    }
}

/// The volume beside the file's length was a pixel higher at 100 %.
#[test]
#[cfg(windows)]
fn the_status_bar_stands_on_one_line() {
    let Some(mut r) = Rig::new("look-status", &[1.0], |c| (c.autoplay, c.volume_db) = (false, MIN_DB)) else { return };
    r.app.select(0, false, false);
    r.app.play_selected(0.0);
    r.frames_until(|a| a.player.state() == State::Ended);
    for ppp in SCALES {
        scale(&mut r, ppp);
        let bar = r.app.wave_rect.unwrap().bottom();
        let bottom: Vec<_> = texts(&mut r).into_iter().filter(|t| t.pos.y > bar).collect();
        for part in ["object", "kHz", "dB"] {
            assert_eq!(bottom.iter().filter(|t| text_of(t).contains(part)).count(), 1, "{part}: {:?}", bottom.iter().map(text_of).collect::<Vec<_>>());
        }
        let seen: Vec<_> = bottom.iter().flat_map(|t| feet(t, ppp, "1kHzMB")).collect();
        assert!(seen.iter().all(|s| s.1 == seen[0].1), "at {ppp}: {seen:?}");
        assert!(bottom.iter().all(|t| t.galley.job.sections.iter().all(|s| s.format.font_id == status_font())));
    }
}

/// [Liam 2027-01-02] The ▶ and the time flickered during playback: the status
/// is right-aligned, so each time of another width moved all of it. In the
/// status bar's own font (Segoe UI kerns digits) and in one whose digits have
/// widths of their own.
#[test]
fn the_play_mark_and_the_time_stand_still() {
    let Some(mut r) = Rig::new("look-still", &[30.0], |c| (c.autoplay, c.volume_db) = (false, MIN_DB)) else { return };
    r.app.select(0, false, false);
    r.app.play_selected(0.0);
    r.app.player.toggle_pause();
    r.frames_until(|a| a.player.state() == State::Paused && a.player.info().is_some());
    for own_font in [true, false] {
        if !own_font {
            let mut defs = egui::FontDefinitions::default();
            for family in [fonts::NAMES, fonts::FOUND, fonts::HEADING, fonts::LIGHT, fonts::KANA] {
                defs.families.insert(egui::FontFamily::Name(family.into()), vec!["grenze".into()]);
            }
            defs.font_data.insert("grenze".into(), Arc::new(egui::FontData::from_static(crate::faces::GRENZE_GOTISCH)));
            r.ctx.set_fonts(defs);
        }
        for ppp in SCALES {
            scale(&mut r, ppp);
            let mut first = None;
            let mut times = std::collections::HashSet::new();
            for i in 0..20 {
                // Every digit in every place.
                let at = 1.111 * (i % 10) as f64 + 3.37 * (i / 10) as f64;
                r.app.player.seek(at);
                let bar = r.app.wave_rect.unwrap().bottom();
                let (mut places, mut digits) = (Vec::new(), String::new());
                for s in r.draw(Vec::new()).shapes {
                    match &s.shape {
                        egui::Shape::Path(p) if p.points[0].y > bar => places.extend(p.points.iter().map(|q| q.x)),
                        egui::Shape::Text(t) if t.pos.y > bar => {
                            digits += text_of(t);
                            if text_of(t).parse::<u32>().is_err() {
                                places.push(t.pos.x);
                            }
                        }
                        _ => {}
                    }
                }
                assert!(digits.contains(&fmt_time(at)), "blinked out at a seek: {digits}");
                times.insert(digits);
                let first = first.get_or_insert_with(|| places.clone());
                assert_eq!(*first, places, "at {ppp}, own font {own_font}, {}", fmt_time(at));
            }
            assert!(times.len() == 20);
        }
    }
}

/// [Liam 2026-12-27] 6 pixels above "Totems", and 6 below (5 at first).
#[test]
fn the_heading_stands_between_the_menu_and_the_box() {
    let Some(mut r) = Rig::new("look-heading", &[0.1], |_| ()) else { return };
    for ppp in SCALES {
        scale(&mut r, ppp);
        let texts = texts(&mut r);
        let find = |s: &str| texts.iter().find(|t| text_of(t) == s).unwrap().visual_bounding_rect();
        let (ink, menu, box_) = (find(APP_NAME), find("File"), find(">"));
        // The panel's top is 21 points down, the box's 48.
        let above = ink.top() - 21.0;
        let below = 48.0 - ink.bottom();
        assert!((5.0..=8.0).contains(&above) && (4.0..=7.0).contains(&below), "at {ppp}: {above} above, {below} below ({menu:?}, {box_:?})");
        assert!((ink.left() - GUTTER).abs() <= 1.0, "{ink:?}");
    }
}

/// [Liam 2026-12-27] The ">" stands over the N of "Name", and is as far from
/// the box's left line as the text is from it.
#[test]
fn the_prompt_stands_over_the_name_heading() {
    let Some(mut r) = Rig::new("look-prompt", &[0.1], |_| ()) else { return };
    r.app.query = "N".into();
    for ppp in SCALES {
        scale(&mut r, ppp);
        let texts = texts(&mut r);
        let find = |s: &str| texts.iter().find(|t| text_of(t) == s).unwrap_or_else(|| panic!("no {s}")).visual_bounding_rect();
        let (prompt, name, typed) = (find(">"), find("Name"), find("N"));
        let line = r.ctx.read_response(egui::Id::unique("search")).expect("the box").rect.left() + 1.0;
        let (px, before, after) = (1.0 / ppp, prompt.left() - line, typed.left() - prompt.right());
        assert!((prompt.left() - name.left()).abs() <= px, "at {ppp}: {prompt:?} over {name:?}");
        assert!((before - after).abs() <= 0.5 + px, "at {ppp}: {before} before, {after} after");
    }
}

/// [Liam 2026-12-27] A playlist's places are in hexadecimal.
#[test]
fn places_are_hexadecimal() {
    let seen: Vec<_> = [1, 9, 10, 15, 16, 31, 255, 256, 4095].map(super::reorder::place_text).into();
    assert_eq!(seen, ["1", "9", "A", "F", "10", "1F", "FF", "100", "FFF"]);
}

/// What was found is heavier, not another colour. Greek isn't in Grenze
/// Gotisch but for four letters: a word of it is all in one face. An accent
/// stays with its letter.
#[test]
fn a_name_is_split_by_face() {
    let Some(mut r) = Rig::new("look-name", &[0.1], |_| ()) else { return };
    let mut split = |name: &str, found: &str| {
        r.app.highlights = vec![found.into()];
        let job = r.app.name_job(name, Color32::RED, &NameFonts::new());
        assert!(job.sections.iter().all(|s| s.format.color == Color32::RED));
        let part = |s: &egui::text::LayoutSection| (job.text[s.byte_range.start.0..s.byte_range.end.0].to_string(), s.format.font_id.clone());
        job.sections.iter().map(part).collect::<Vec<_>>()
    };
    let (own, hit) = (fonts::font(fonts::NAMES, 15.0), fonts::font(fonts::FOUND, 15.0));
    let greek = 15.0 * fonts::SEGOE_IN_NAMES;
    let (light, regular) = (fonts::font(fonts::LIGHT, greek), FontId::proportional(greek));
    let part = |t: &str, f: &FontId| (t.to_string(), f.clone());
    assert_eq!(split("Kick 01.wav", ""), [part("Kick 01.wav", &own)]);
    assert_eq!(split("Kick 01 kick.wav", "kick"), [part("Kick", &hit), part(" 01 ", &own), part("kick", &hit), part(".wav", &own)]);
    assert_eq!(split("Ωδή 1.mp3", "mp3"), [part("Ωδή", &light), part(" 1.", &own), part("mp3", &hit)]);
    assert_eq!(split("a\u{301}e\u{301}\u{323}b", "e"), [part("a\u{301}", &own), part("e\u{301}\u{323}", &hit), part("b", &own)]);
    assert_eq!(split("  ω", ""), [part("ω", &light)]);
    assert_ne!(light, regular);
}

/// Every text's size and face, and that only what is sorted by is blue.
#[test]
fn only_the_sorted_heading_is_blue() {
    let Some(mut r) = Rig::new("look-blue", &[0.1; 3], |c| c.autoplay = false) else { return };
    scale(&mut r, 1.0);
    let headings = ["Name", "Path", "Length", "Size", "Date Modified", "#"];
    let blue = |r: &mut Rig| {
        let p = r.app.pal();
        let mut blue = Vec::new();
        for t in texts(r).iter().filter(|t| headings.contains(&text_of(t))) {
            let f = &t.galley.job.sections[0].format;
            assert_eq!(f.font_id, FontId::proportional(11.0));
            let color = if f.color == Color32::PLACEHOLDER { t.fallback_color } else { f.color };
            assert!(color == p.dim || color == p.header_text);
            blue.extend((color == p.header_text).then(|| text_of(t).to_string()));
        }
        blue
    };
    for dark in [true, false] {
        r.app.cfg.dark = dark;
        for (sort, title) in [(SortKey::Playlist, "#"), (SortKey::Name, "Name"), (SortKey::Path, "Path"), (SortKey::Size, "Size"), (SortKey::Modified, "Date Modified")] {
            r.app.cfg.sort = sort;
            r.frame(Vec::new());
            assert_eq!(blue(&mut r), [title]);
        }
    }
    r.app.cfg.sort = SortKey::Playlist;
    r.frames_until(|a| *a.res_places == [1, 2, 3]);
    let texts = texts(&mut r);
    let font = |s: &str| texts.iter().find(|t| text_of(t) == s).unwrap_or_else(|| panic!("no {s}")).galley.job.sections[0].format.font_id.clone();
    assert_eq!(font("1.wav"), fonts::font(fonts::NAMES, 15.0));
    assert_eq!(font("2"), FontId::proportional(7.0));
    assert_eq!(font("pl:t"), FontId::proportional(12.0));
    assert_eq!(font(APP_NAME), fonts::font(fonts::HEADING, 27.0));
    assert_eq!(font("Playback"), light_font());
}

/// On the dark theme's blue row the grey of the others was hard to read.
#[test]
fn a_selected_rows_grey_is_lighter() {
    let Some(mut r) = Rig::new("look-selected", &[0.1; 3], |c| c.autoplay = false) else { return };
    for dark in [true, false] {
        r.app.cfg.dark = dark;
        r.app.select(1, false, false);
        r.frame(Vec::new());
        let p = r.app.pal();
        let dir = r.app.res_index.as_ref().unwrap().dir_str(0).to_string();
        let mut rows: Vec<_> = texts(&mut r).into_iter().filter(|t| text_of(t) == dir).collect();
        rows.sort_by(|a, b| a.pos.y.total_cmp(&b.pos.y));
        assert_eq!(rows.iter().map(|t| t.galley.job.sections[0].format.color).collect::<Vec<_>>(), [p.dim, p.sel_dim, p.dim]);
    }
    assert_eq!(DARK.sel_dim, Color32::from_rgb(0xBE, 0xBE, 0xBE));
    assert_eq!(LIGHT.sel_dim, Color32::from_rgb(0x5F, 0x5F, 0x5F));
}

/// The places and the ▶ stand in the gutter, off the rows' line, but by the
/// same number of pixels in every row: at 150 % a row is 28 or 29 high.
#[test]
fn the_gutter_keeps_its_distance() {
    let Some(mut r) = Rig::new("look-gutter", &[9.0; 5], |c| c.autoplay = false) else { return };
    r.frames_until(|a| *a.res_places == [1, 2, 3, 4, 5]);
    for ppp in SCALES {
        scale(&mut r, ppp);
        let (mut places, mut marks) = (Vec::new(), Vec::new());
        for playing in 0..5 {
            r.app.select(playing, false, false);
            r.app.play_selected(0.0);
            r.frames_until(|a| !a.player.loading() && a.player.state() == State::Playing);
            let (texts, top) = (texts(&mut r), r.app.list_rect.unwrap().top());
            for i in 0..5 {
                let middle = top + ROW_H * (i as f32 + 0.5);
                let in_row: Vec<_> = texts.iter().filter(|t| t.visual_bounding_rect().y_range().contains(middle)).collect();
                let line = |s: &str| in_row.iter().find(|t| text_of(t) == s).map(|t| baseline(t, ppp));
                let of_row = in_row.iter().find(|t| text_of(t).ends_with(" KB")).map(|t| baseline(t, ppp)).unwrap();
                assert_eq!(line("▶").is_some(), i == playing);
                assert_eq!(line(&(i + 1).to_string()).is_none(), i == playing, "the ▶ takes its place");
                marks.extend(line("▶").map(|l| of_row - l));
                places.extend(line(&(i + 1).to_string()).map(|l| of_row - l));
            }
        }
        assert_eq!((marks.len(), places.len()), (5, 20));
        assert!(marks.iter().all(|m| *m == marks[0]), "at {ppp}: {marks:?}");
        assert!(places.iter().all(|m| *m == places[0]), "at {ppp}: {places:?}");
    }
    // An empty playlist has its # too.
    (r.app.results, r.app.res_places) = Default::default();
    assert!(r.drawn("1").is_none() && r.drawn("#").is_some());
}

/// The ground of a selected row, and the flash of one that was put down, end
/// where the headings' lines end: in the pixel columns of the search box's
/// sides. And no list shows above the headings' top line.
#[test]
fn a_rows_ground_reaches_both_ends_of_the_list() {
    // (In the dark: in the light theme the menu bar is as white as the list.)
    let Some(mut r) = Rig::new("look-ground", &[0.1; 3], |c| (c.autoplay, c.dark) = (false, true)) else { return };
    r.frames_until(|a| *a.res_places == [1, 2, 3]);
    for ppp in SCALES {
        scale(&mut r, ppp);
        r.app.select(1, false, false);
        (r.app.list_focus, r.app.landed) = (true, Some((1..2, Instant::now())));
        let p = r.app.pal();
        let px = |v: f32| (v * ppp).round() as i32;
        let (mut heads, mut ground, mut flash) = (Vec::new(), egui::Rect::NOTHING, egui::Rect::NOTHING);
        let (mut line, mut list) = (i32::MAX, i32::MAX);
        for s in r.draw(Vec::new()).shapes {
            match &s.shape {
                egui::Shape::LineSegment { points: [a, b], stroke } if stroke.color == p.header_border && a.y == b.y && a.x > 1.0 => {
                    heads.push((px(a.x), px(b.x)));
                    line = line.min((a.y * ppp).floor() as i32);
                }
                // (The search box, as grey, is 24 narrower.)
                egui::Shape::Rect(b) if b.fill == p.list_bg && b.rect.width() > 1490.0 => list = list.min(px(b.rect.top())),
                egui::Shape::Rect(b) if b.fill == p.sel => ground |= b.rect.intersect(s.clip_rect),
                // The accent, nearly clear.
                egui::Shape::Rect(b) if b.fill.b() > b.fill.r() && (1..60).contains(&b.fill.a()) => flash |= b.rect.intersect(s.clip_rect),
                _ => (),
            }
        }
        let ends = (px(GUTTER) - 1, px(1500.0 - GUTTER) + 1);
        assert_eq!(heads, [ends; 2], "the headings' lines at {ppp}");
        assert_eq!(list, line, "the list's first pixel row at {ppp}");
        // On the left the gutter is drawn over it.
        assert!(px(ground.left()) <= ends.0 && px(ground.right()) == ends.1, "{ground:?} at {ppp}, wanted {ends:?}");
        assert_eq!((px(flash.left()), px(flash.right())), ends, "at {ppp}");
        assert_eq!((px(flash.top()), px(flash.bottom())), (px(ground.top()), px(ground.bottom())), "at {ppp}");
    }
}

/// What drops down from the menu bar, the volume's own menu and Ctrl+P's.
#[test]
fn every_menu_is_small_and_light() {
    let Some(mut r) = Rig::new("look-menus", &[0.1], |c| c.volume_db = MIN_DB) else { return };
    let mut fonts_of = |at: egui::Pos2, with, wanted: &[&str]| {
        r.frame(vec![Event::PointerMoved(at)]);
        for down in [true, false] {
            r.frame(vec![button(at, with, down)]);
        }
        (0..3).for_each(|_| r.frame(Vec::new()));
        let texts = texts(&mut r);
        for w in wanted {
            let t = texts.iter().find(|t| text_of(t) == *w).unwrap_or_else(|| panic!("no {w}"));
            assert_eq!(t.galley.job.sections[0].format.font_id, light_font(), "{w}");
        }
        r.frame(vec![press(Key::Escape, Modifiers::NONE)]);
        r.frame(Vec::new());
        texts
    };
    let at = |texts: &[TextShape], s: &str| texts.iter().find(|t| text_of(t) == s).unwrap().visual_bounding_rect().center();
    let all = fonts_of(pos2(450.0, 300.0), Primary, &["File", "Help"]);
    fonts_of(at(&all, "File"), Primary, &["Folders…", "Exit"]);
    fonts_of(at(&all, "Playback"), Primary, &["Loop", "Output"]);
    let fader = at(&all, "-∞ dB") - Vec2::new(60.0, 0.0);
    fonts_of(fader, Secondary, &["When boosting above 0 dB", "Soft Clip"]);
    // Ctrl+P's, and the box that a new playlist's name is typed in.
    r.app.select(0, false, false);
    r.app.list_focus = true;
    r.frame(Vec::new());
    r.frame(vec![press(Key::P, Modifiers::COMMAND)]);
    r.frame(Vec::new());
    for (key, wanted) in [(Key::ArrowDown, ["Add to", "t", "New…"]), (Key::Enter, ["Add to", "t", "Name, then Enter"])] {
        r.frame(vec![press(key, Modifiers::NONE)]);
        r.frame(Vec::new());
        let texts = texts(&mut r);
        for w in wanted {
            assert!(texts.iter().any(|t| text_of(t) == w && t.galley.job.sections[0].format.font_id == light_font()), "{w}");
        }
    }
    r.frame(vec![Event::Text("Hill".into())]);
    r.frame(Vec::new());
    let typed = texts(&mut r).into_iter().find(|t| text_of(t) == "Hill").unwrap();
    assert_eq!(typed.galley.job.sections[0].format.font_id, light_font());
}

/// [Liam 2026-12-27] The first 12 px of the waveform are 0:00 and the last 12
/// its end, for a click, a right click, a Ctrl+press and a selection.
#[test]
fn the_waveforms_ends_are_the_files() {
    let Some(mut r) = Rig::new("look-ends", &[20.0], |c| c.autoplay = false) else { return };
    r.app.select(0, false, false);
    r.app.play_selected(1.0);
    r.frames_until(|a| !a.player.loading() && a.player.info().is_some());
    let wave = r.app.wave_rect.unwrap();
    assert_eq!((wave.left(), wave.right()), (0.0, 900.0), "from edge to edge");
    let at = |x: f32| pos2(x, wave.center().y);
    let went = |r: &Rig| r.app.player.current.as_ref().unwrap().requested_pos;
    let exact = |x: f32| x as f64 / 900.0 * 20.0;
    let ctrl = |pos, pressed| Event::PointerButton { pos, button: Primary, pressed, modifiers: Modifiers::COMMAND };
    for (x, want) in [(0.0, 0.0), (11.5, 0.0), (12.5, exact(12.5)), (450.0, 10.0), (887.5, exact(887.5)), (888.5, 20.0), (899.5, 20.0)] {
        r.click(at(400.0));
        r.click(at(x));
        assert!((went(&r) - want).abs() < 1e-3, "a click at {x}: {} s", went(&r));
        r.click(at(400.0));
        for down in [true, false] {
            r.frame(vec![button(at(x), Secondary, down)]);
        }
        assert!((went(&r) - want).abs() < 1e-3, "a right click at {x}: {} s", went(&r));
        r.click(at(400.0));
        r.frame(vec![Event::ModifiersChanged(Modifiers::COMMAND), Event::PointerMoved(at(x)), ctrl(at(x), true)]);
        assert!((went(&r) - want).abs() < 1e-3, "Ctrl and a press at {x}: {} s", went(&r));
        r.frame(vec![ctrl(at(x), false), Event::ModifiersChanged(Modifiers::NONE)]);
    }
    let mut drag = |from: f32, to: f32| {
        r.app.wsel = None;
        r.frame(vec![Event::PointerMoved(at(from))]);
        r.frame(vec![button(at(from), Primary, true)]);
        r.frame(vec![Event::PointerMoved(at((from + to) * 0.5))]);
        r.frame(vec![Event::PointerMoved(at(to))]);
        r.frame(vec![button(at(to), Primary, false)]);
        r.app.wsel.as_ref().map(|w| (w.1, w.2))
    };
    assert_eq!(drag(5.0, 895.0), Some((0.0, 20.0)), "all of it");
    assert_eq!(drag(895.0, 5.0), Some((0.0, 20.0)), "from its end");
    let (a, b) = drag(300.0, 600.0).unwrap();
    assert!((a - exact(300.0)).abs() < 1e-3 && (b - exact(600.0)).abs() < 1e-3, "{a} to {b}");
    // Pressed 1 px outside and let go 1 px inside, 0:00 and 0.29 s are not a
    // selection: that was a click.
    assert_eq!((drag(11.0, 13.0), drag(889.0, 887.0)), (None, None));
    assert_eq!(drag(3.0, 10.0), None, "both ends in the file's beginning");
    // Zoomed in, only where the file itself begins or ends in view.
    r.app.wave_view = WaveView { zoom: 4.0, start: 0.5, gain: 1.0 };
    r.app.player.toggle_pause();
    r.click(at(5.0));
    assert!((went(&r) - (0.5 + 5.0 / 900.0 / 4.0) * 20.0).abs() < 1e-3, "{} s", went(&r));
    r.app.wave_view = WaveView { zoom: 4.0, start: 0.0, gain: 1.0 };
    r.click(at(5.0));
    assert_eq!(went(&r), 0.0);
}

/// [Liam 2026-12-27] The strip is 72 high for everyone, once: the height that
/// was saved before is under another name. Dragged from now on, it's kept.
#[test]
fn the_strip_is_72_high_until_it_is_dragged() {
    let Some(mut r) = Rig::new("look-strip", &[0.1], |_| ()) else { return };
    let height = |r: &Rig| r.app.wave_rect.unwrap().height();
    let mut window = egui::Id::NULL;
    let _ = r.ctx.run_ui(egui::RawInput::default(), |ui| window = ui.scope_id());
    let saved = |r: &Rig| egui::PanelState::load(&r.ctx, window.with("waveform")).map(|s| s.size().y);
    assert_eq!((height(&r), saved(&r)), (72.0, Some(72.0)));
    let before = egui::PanelState { outer_rect: egui::Rect::from_min_size(pos2(0.0, 400.0), Vec2::new(900.0, 150.0)) };
    r.ctx.data_mut(|d| {
        d.insert_persisted(window.with("wave"), before);
        d.insert_persisted(window.with("waveform"), before);
    });
    r.frame(Vec::new());
    assert_eq!(height(&r), 150.0, "what is saved counts");
    r.ctx.data_mut(|d| d.remove::<egui::PanelState>(window.with("waveform")));
    r.frame(Vec::new());
    assert_eq!(height(&r), 72.0, "but not from before");
    let (x, top) = (450.0, r.app.wave_rect.unwrap().top());
    r.frame(vec![Event::PointerMoved(pos2(x, top))]);
    r.frame(vec![button(pos2(x, top), Primary, true)]);
    r.frame(vec![Event::PointerMoved(pos2(x, top - 40.0))]);
    r.frame(vec![button(pos2(x, top - 40.0), Primary, false)]);
    r.frame(Vec::new());
    assert!((height(&r) - 112.0).abs() < 1.0 && saved(&r) == Some(height(&r)), "{}", height(&r));
}

/// The waveform's two lines run from edge to edge of the window, and nothing
/// black stands at the sides of it or of the list. The scroll bar ends where
/// the section over the list begins.
#[test]
fn no_line_stands_at_the_windows_sides() {
    let Some(mut r) = Rig::new("look-lines", &[0.1; 60], |c| c.autoplay = false) else { return };
    for (ppp, section) in SCALES.into_iter().flat_map(|s| [(s, false), (s, true)]) {
        r.app.cfg.spectrum = section;
        scale(&mut r, ppp);
        let (p, wave) = (r.app.pal(), r.app.wave_rect.unwrap());
        let (mut across, mut down, mut top) = (0, Vec::new(), wave.top());
        for s in r.draw(Vec::new()).shapes {
            match &s.shape {
                egui::Shape::LineSegment { points: [a, b], stroke } if stroke.color == p.header_border => {
                    if a.x == b.x {
                        down.push(a.x);
                    } else if a.x <= 0.0 && b.x >= 1500.0 {
                        across += 1;
                        top = top.min(a.y);
                    }
                }
                _ => (),
            }
        }
        assert!(across >= 2, "{across} lines across at {ppp}, section {section}");
        assert_eq!(down.len(), 4, "between the five columns: {down:?}");
        assert!(down.iter().all(|x| (100.0..1400.0).contains(x)), "{down:?}");
        // All the way down, the handle stands on the section's top line.
        r.app.list_wheel_rows = 100;
        (0..3).for_each(|_| r.frame(Vec::new()));
        let shapes = r.draw(Vec::new()).shapes;
        let low = shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Rect(b) if b.fill == p.scroll_handle && b.rect.left() > 1480.0 => Some(b.rect.bottom()),
            _ => None,
        });
        let low = low.expect("a scroll bar");
        assert!((0.0..=1.5).contains(&(top - low)), "to {low}, the line at {top}, section {section}, at {ppp}");
        r.app.list_wheel_rows = -100;
    }
}

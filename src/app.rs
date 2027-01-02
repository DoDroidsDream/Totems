//! The window: one search box, one result list, a waveform strip and a
//! status bar.

use crate::config_backup::{self, Backup};
use crate::decode::Info;
use crate::fonts;
use crate::index::{Index, default_roots};
use crate::indexer::Indexer;
use crate::player::{MAX_DB, MIN_DB, Player, State};
use crate::playlist::{Playlist, Playlists, next_row, playlist_query, shuffled_row};
use crate::query::{Options, Query, SortKey, mentions_playlist, named_paths, search_in};
use crate::selection::{MAX_COPY, Multi, clipboard_text};
use crate::spectrum::{self, Spectrum};
use crate::workers::{DetailKey, Details, FINE, InfoCache, Waves};
use eframe::egui::{
    self, Align, Color32, CornerRadius, Event, FontId, Key, Layout, Modifiers, RichText, Sense, Stroke, TextFormat,
    Vec2, text::LayoutJob,
};
use egui_extras::{Column, TableBuilder};
use art_ui::Artwork;
use reorder::{Lift, Slide, Slip};
use scrub::Scrub;
use wave_ui::Tones;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

mod art_ui;
mod export_ui;
mod keys_ui;
#[cfg(test)]
mod look_tests;
mod reorder;
mod scrub;
mod sync_ui;
mod wave_ui;

pub const APP_NAME: &str = "Totems";
const ROW_H: f32 = 19.0;
/// The headings above the rows.
const HEAD_H: f32 = 22.0;

/// [Liam 2026-12-27] The main window's text sizes, in points. The table in
/// section 5 of `docs/STYLE_GUIDE.md` has the phone's beside them.
/// "Totems", over the search box:
const HEADING_FONT: f32 = 27.0;
/// File names, in a face of their own (`fonts::NAMES`).
const NAME_FONT: f32 = 15.0;
/// The search box.
const SEARCH_FONT: f32 = 12.0;
/// All that is read less in the list: Path, Length, Size and Date, and every
/// column's heading.
const SUB_FONT: f32 = 11.0;
/// The menu bar, every menu and Search Syntax.
const MENU_FONT: f32 = 11.0;
/// The status bar.
const STATUS_FONT: f32 = 10.0;
/// The ">" in the search box: a mark, a little bigger than the text.
const PROMPT_FONT: f32 = 13.5;
/// A playlist's row numbers, in the gutter left of the list.
const NUMBER_FONT: f32 = 7.0;

/// How far below a row's top its text stands, in every column.
const BASELINE: f32 = 13.5;

/// The menus'.
fn light_font() -> FontId {
    fonts::font(fonts::LIGHT, MENU_FONT)
}

/// The status bar's.
fn status_font() -> FontId {
    fonts::font(fonts::LIGHT, STATUS_FONT)
}

/// Every menu: the bar, what drops down from it and what a right-click opens.
fn menu_style(style: &mut egui::Style) {
    egui::containers::menu::menu_style(style);
    for text in [egui::TextStyle::Button, egui::TextStyle::Body] {
        style.text_styles.insert(text, light_font());
    }
    // [Liam 2026-12-27] Tick boxes and radio buttons beside 11 px text: 12 px
    // (egui: 14, "slightly too big").
    style.spacing.icon_width = 12.0;
    style.spacing.icon_width_inner = 7.0;
}

/// "Totems", over the search box: by its ink, as far under the menu bar as
/// over the box: 6 px [Liam 2026-12-27, after 5]. The font's own line is far higher.
fn heading(ui: &mut egui::Ui, color: Color32) {
    let ppp = ui.ctx().pixels_per_point();
    let text = ui.painter().layout_no_wrap(APP_NAME.into(), fonts::font(fonts::HEADING, HEADING_FONT), color);
    let ink = text.mesh_bounds;
    let (slot, _) = ui.allocate_exact_size(Vec2::new(ink.width(), 3.0 + ink.height() + 6.0), Sense::hover());
    let at = slot.left_top() + Vec2::new(0.0, 3.0) - ink.min.to_vec2();
    ui.painter().galley(egui::pos2((at.x * ppp).round() / ppp, (at.y * ppp).round() / ppp), text, color);
}

/// A file name's fonts.
struct NameFonts {
    /// Grenze Gotisch: the name, and what the search found in it.
    own: [FontId; 2],
    /// Segoe UI for Greek, light and regular. Grenze Gotisch has Δ, Ω, μ and
    /// π but no other of its letters: these stood out in a word.
    greek: [FontId; 2],
}

impl NameFonts {
    fn new() -> NameFonts {
        let greek = NAME_FONT * fonts::SEGOE_IN_NAMES;
        NameFonts {
            own: [fonts::NAMES, fonts::FOUND].map(|family| fonts::font(family, NAME_FONT)),
            greek: [fonts::font(fonts::LIGHT, greek), FontId::proportional(greek)],
        }
    }

    fn of(&self, c: char, found: bool) -> &FontId {
        let greek = matches!(c, '\u{370}'..='\u{3FF}' | '\u{1F00}'..='\u{1FFF}');
        &(if greek { &self.greek } else { &self.own })[found as usize]
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Config {
    pub roots: Vec<PathBuf>,
    /// Folders of `roots` switched off in File › Folders: kept in the list,
    /// not indexed, so not searched. One inside a folder that's on is left
    /// out of it.
    pub roots_off: Vec<PathBuf>,
    pub opts: Options,
    pub sort: SortKey,
    pub ascending: bool,
    pub dark: bool,
    pub volume_db: f32,
    pub soft_clip: bool,
    /// Play a file as soon as it's selected (arrow keys, click, Tab).
    pub autoplay: bool,
    /// When a sound plays to its end, play the next row.
    pub autoplay_next: bool,
    /// In a playlist view (`pl:` search): when a file ends, play another
    /// one at random, each file once before any plays again.
    pub shuffle_playlist: bool,
    /// In a playlist view: after its last file, go on from the first.
    pub loop_playlist: bool,
    /// Loop the sound (or the selection being auditioned).
    pub looping: bool,
    /// Crossfade loop joins (off: sample-exact).
    pub loop_xfade: bool,
    /// Bookmarked folders: Ctrl+number fills the search box with one.
    pub bookmarks: Vec<Bookmark>,
    /// Where the playlists live; None: `%APPDATA%\Totems\Playlists`.
    pub playlist_dir: Option<PathBuf>,
    /// The output device to play through; None: the system default, followed
    /// when it changes.
    pub output_device: Option<crate::player::OutDevice>,
    /// Dark theme: the colours from before 2026-11-26 (View › Classic Dark).
    pub classic_dark: bool,
    /// The spectrum analyser above the waveform (View › Spectrum).
    pub spectrum: bool,
    /// The selected file's picture there instead (View › Album Artwork):
    /// never both.
    pub artwork: bool,
    /// [Liam] How high either was dragged to, in points (its top edge is a
    /// handle). None: 4:1 like the reference (`spectrum::rows_above`).
    pub spectrum_h: Option<f32>,
    /// File › Export for Phone: the folder the copies go to.
    pub export_dir: Option<PathBuf>,
    /// Playlists (by name) whose tick is cleared there: not copied, and not
    /// offered to a phone by Phone Sync.
    pub export_off: Vec<String>,
    /// Phone Sync: paired phones may fetch the ticked playlists and their
    /// files over the home network while Totems runs.
    pub sync_on: bool,
    /// This copy of Totems, as phones know it. Made the first time Phone Sync
    /// is switched on.
    pub sync_id: String,
    /// The paired phones.
    pub sync_phones: Vec<crate::sync::server::Phone>,
}

/// A bookmarked folder and its key: 1–9, or 10 for Ctrl+0.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Bookmark {
    pub path: PathBuf,
    pub key: Option<u8>,
}

impl Config {
    /// The folders to index: the list without the ones switched off.
    pub fn active_roots(&self) -> Vec<PathBuf> {
        self.roots.iter().filter(|r| !self.roots_off.contains(r)).cloned().collect()
    }

    fn without_roots() -> Self {
        Self {
            roots: Vec::new(),
            roots_off: Vec::new(),
            opts: Options::default(),
            sort: SortKey::Name,
            ascending: true,
            dark: false,
            volume_db: 0.0,
            soft_clip: true,
            autoplay: true,
            autoplay_next: false,
            shuffle_playlist: false,
            loop_playlist: false,
            looping: false,
            loop_xfade: false,
            bookmarks: Vec::new(),
            playlist_dir: None,
            output_device: None,
            classic_dark: false,
            spectrum: false,
            artwork: false,
            spectrum_h: None,
            export_dir: None,
            export_off: Vec::new(),
            sync_on: false,
            sync_id: String::new(),
            sync_phones: Vec::new(),
        }
    }
}

/// Settings as saved (RON). Read one field at a time when the whole fails:
/// a value this version can't read (another version's sort key, a wrong
/// type) falls back to its default alone, instead of losing the whole
/// config, folders included, which the next save made permanent (B41).
pub(crate) fn load_config(text: &str) -> Config {
    let mut c = ron::from_str::<Config>(text).unwrap_or_else(|_| {
        let fields = ron_fields(text);
        fn field<T: serde::de::DeserializeOwned>(fields: &[(&str, &str)], key: &str) -> Option<T> {
            fields.iter().find(|(k, _)| *k == key).and_then(|(_, v)| ron::from_str(v).ok())
        }
        let base = Config::without_roots();
        Config {
            roots: field(&fields, "roots").unwrap_or_else(default_roots),
            roots_off: field(&fields, "roots_off").unwrap_or_default(),
            opts: field(&fields, "opts").unwrap_or(base.opts),
            sort: field(&fields, "sort").unwrap_or(base.sort),
            ascending: field(&fields, "ascending").unwrap_or(base.ascending),
            dark: field(&fields, "dark").unwrap_or(base.dark),
            volume_db: field(&fields, "volume_db").unwrap_or(base.volume_db),
            soft_clip: field(&fields, "soft_clip").unwrap_or(base.soft_clip),
            autoplay: field(&fields, "autoplay").unwrap_or(base.autoplay),
            autoplay_next: field(&fields, "autoplay_next").unwrap_or(base.autoplay_next),
            shuffle_playlist: field(&fields, "shuffle_playlist").unwrap_or(base.shuffle_playlist),
            loop_playlist: field(&fields, "loop_playlist").unwrap_or(base.loop_playlist),
            looping: field(&fields, "looping").unwrap_or(base.looping),
            loop_xfade: field(&fields, "loop_xfade").unwrap_or(base.loop_xfade),
            bookmarks: field(&fields, "bookmarks").unwrap_or_default(),
            playlist_dir: field(&fields, "playlist_dir").unwrap_or_default(),
            output_device: field(&fields, "output_device").unwrap_or_default(),
            classic_dark: field(&fields, "classic_dark").unwrap_or_default(),
            spectrum: field(&fields, "spectrum").unwrap_or_default(),
            artwork: field(&fields, "artwork").unwrap_or_default(),
            spectrum_h: field(&fields, "spectrum_h").unwrap_or_default(),
            export_dir: field(&fields, "export_dir").unwrap_or_default(),
            export_off: field(&fields, "export_off").unwrap_or_default(),
            sync_on: field(&fields, "sync_on").unwrap_or_default(),
            sync_id: field(&fields, "sync_id").unwrap_or_default(),
            sync_phones: field(&fields, "sync_phones").unwrap_or_default(),
        }
    });
    c.artwork &= !c.spectrum;
    // B42: a NaN volume stuck in the playback glide; a huge one clipped.
    c.volume_db = if c.volume_db.is_finite() { c.volume_db.clamp(MIN_DB, MAX_DB) } else { 0.0 };
    c
}

/// Whether settings as saved are worth reading: whole, or complete with a
/// field or two that `load_config` replaces. Not when they're cut short or
/// the folder list is gone.
pub(crate) fn readable_config(text: &str) -> bool {
    let t = text.trim();
    ron::from_str::<Config>(t).is_ok()
        // Well-formed to its end, whatever the values are.
        || ron::from_str::<serde::de::IgnoredAny>(t).is_ok()
            && ron_fields(t).iter().any(|(k, v)| *k == "roots" && ron::from_str::<Vec<PathBuf>>(v).is_ok())
}

/// Whether a folder can go in the settings: not one whose name isn't valid
/// Unicode (Windows allows it), or no setting at all was saved from then on.
fn can_be_saved(dir: &std::path::Path) -> bool {
    dir.to_str().is_some()
}

/// Add a folder to the list, cleaned (no trailing separator), unless it's
/// already there under any spelling: then, if it's switched off (in `off`),
/// adding it again switches it on. Returns whether anything changed.
fn add_root(roots: &mut Vec<PathBuf>, off: &mut Vec<PathBuf>, dir: &std::path::Path) -> bool {
    if !can_be_saved(dir) {
        return false;
    }
    let dir = crate::indexer::clean_root(dir);
    let key = |p: &std::path::Path| p.to_str().map(crate::index::norm_lower).unwrap_or_default();
    if let Some(listed) = roots.iter().find(|r| key(&crate::indexer::clean_root(r)) == key(&dir)) {
        let n = off.len();
        off.retain(|o| o != listed);
        return off.len() != n;
    }
    roots.push(dir);
    true
}

/// Bookmark a folder (cleaned, once under any spelling), on the lowest free
/// key 1–10; none left: no key. Returns whether it was added.
fn add_bookmark(marks: &mut Vec<Bookmark>, dir: &std::path::Path) -> bool {
    if !can_be_saved(dir) {
        return false;
    }
    let dir = crate::indexer::clean_root(dir);
    let key = |p: &std::path::Path| p.to_str().map(crate::index::norm_lower).unwrap_or_default();
    if marks.iter().any(|m| key(&crate::indexer::clean_root(&m.path)) == key(&dir)) {
        return false;
    }
    let free = (1..=10).find(|k| !marks.iter().any(|m| m.key == Some(*k)));
    marks.push(Bookmark { path: dir, key: free });
    true
}

/// Give bookmark `i` key `k` (or none); whichever bookmark had it loses it.
fn assign_key(marks: &mut [Bookmark], i: usize, k: Option<u8>) {
    if k.is_some() {
        for m in marks.iter_mut() {
            if m.key == k {
                m.key = None;
            }
        }
    }
    if let Some(m) = marks.get_mut(i) {
        m.key = k;
    }
}

/// The key's label: 1–9, and 0 for 10.
fn key_label(k: u8) -> String {
    (k % 10).to_string()
}

/// Bookmark keys: Ctrl+1 … Ctrl+9 are 1–9, Ctrl+0 is 10.
const BOOKMARK_KEYS: [(u8, Key); 10] = [
    (1, Key::Num1),
    (2, Key::Num2),
    (3, Key::Num3),
    (4, Key::Num4),
    (5, Key::Num5),
    (6, Key::Num6),
    (7, Key::Num7),
    (8, Key::Num8),
    (9, Key::Num9),
    (10, Key::Num0),
];

/// What a bookmark puts in the search box: the folder, quoted, with a
/// trailing separator (so `Foley` doesn't also match `Foley 2`) and a
/// space to type more words after. Alone it's a pasted path, one literal
/// term; with words after it, a quoted path term ANDed with them.
fn bookmark_query(dir: &std::path::Path) -> String {
    let d = dir.to_string_lossy();
    let sep = if d.ends_with(['\\', '/']) { "" } else { std::path::MAIN_SEPARATOR_STR };
    format!("\"{d}{sep}\" ")
}

/// Extra width of the gap between two pasted paths in the search box, for
/// the divider bar.
const PATH_GAP: f32 = 8.0;

/// The search box's text laid out: as egui would, except that each pasted
/// path after the first (`query::path_gaps`) starts `PATH_GAP` further
/// right. egui puts a character's extra spacing in front of it, so the
/// room goes on the opening quote: the caret still sits tight against
/// either quote. Returns the job and each gap as (end of one path, start
/// of the next), in characters, as egui's cursors count.
fn search_job(text: &str, font: FontId) -> (egui::text::LayoutJob, Vec<(usize, usize)>) {
    let fmt = egui::TextFormat { font_id: font, color: Color32::PLACEHOLDER, ..Default::default() };
    let wide = egui::TextFormat { extra_letter_spacing: PATH_GAP, ..fmt.clone() };
    let mut job = egui::text::LayoutJob { break_on_newline: false, ..Default::default() };
    job.wrap.max_width = f32::INFINITY;
    let (mut at, mut chars, mut idx) = (0, 0, Vec::new());
    for g in crate::query::path_gaps(text) {
        // The white space, then the next path's opening quote.
        let quote = g + text[g..].find('"').unwrap_or(0);
        let from = chars + text[at..g].chars().count();
        chars = from + text[g..quote].chars().count();
        idx.push((from, chars));
        chars += 1;
        job.append(&text[at..quote], 0.0, fmt.clone());
        job.append(&text[quote..quote + 1], 0.0, wide.clone());
        at = quote + 1;
    }
    job.append(&text[at..], 0.0, fmt);
    (job, idx)
}

/// Put the search box's caret at the end of `text`, with focus.
fn caret_to_end(ctx: &egui::Context, id: egui::Id, text: &str) {
    if let Some(mut st) = egui::TextEdit::load_state(ctx, id) {
        let n = text.chars().count();
        st.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(n))));
        st.store(ctx, id);
    }
    ctx.memory_mut(|m| m.request_focus(id));
}

/// The top-level `key:value` pairs of a RON struct `( … )`, split at commas
/// outside brackets and strings.
fn ron_fields(text: &str) -> Vec<(&str, &str)> {
    let t = text.trim();
    let t = t.strip_prefix('(').and_then(|t| t.strip_suffix(')')).unwrap_or(t);
    let (mut out, mut depth, mut in_str, mut esc, mut start) = (Vec::new(), 0i32, false, false, 0);
    fn push<'a>(part: &'a str, out: &mut Vec<(&'a str, &'a str)>) {
        if let Some((k, v)) = part.split_once(':') {
            out.push((k.trim(), v.trim()));
        }
    }
    for (i, ch) in t.char_indices() {
        if in_str {
            match ch {
                _ if esc => esc = false,
                '\\' => esc = true,
                '"' => in_str = false,
                _ => {}
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                push(&t[start..i], &mut out);
                start = i + 1;
            }
            _ => {}
        }
    }
    push(&t[start..], &mut out);
    out
}

impl Default for Config {
    fn default() -> Self {
        Self { roots: default_roots(), ..Self::without_roots() }
    }
}

/// A transient status-bar message: errors stay 5 s in red, info 2 s in grey.
struct Notice {
    text: String,
    /// When it was first drawn: one that comes while the window is minimised
    /// waits for it.
    shown: Option<std::time::Instant>,
    error: bool,
}

impl Notice {
    fn error(text: String) -> Self {
        Self { text, shown: None, error: true }
    }
    fn info(text: &str) -> Self {
        Self { text: text.into(), shown: None, error: false }
    }
    /// Seconds left on screen, if any.
    fn remaining(&mut self) -> Option<f32> {
        let life = if self.error { 5.0 } else { 2.0 };
        let left = life - self.shown.get_or_insert_with(std::time::Instant::now).elapsed().as_secs_f32();
        (left > 0.0).then_some(left)
    }
}

/// Scroll to the selection only for results the user asked for (query,
/// options or sort changed), never for a background index refresh, so a file
/// changing on disk doesn't yank the list away from where the user is reading.
#[derive(Default)]
struct ScrollIntent {
    want: Option<u64>,
    /// The next change is rows put down by hand: the list stays there.
    stay: bool,
}

impl ScrollIntent {
    fn sent(&mut self, generation: u64, user_change: bool) {
        if user_change && !std::mem::take(&mut self.stay) {
            self.want = Some(generation);
        }
    }
    /// Whether the result with this generation should scroll to the selection.
    /// Latest-wins coalescing can merge a user request into a later refresh,
    /// so any result at or after the wanted generation counts.
    fn arrived(&mut self, generation: u64) -> bool {
        if self.want.is_some_and(|g| generation >= g) {
            self.want = None;
            true
        } else {
            false
        }
    }
}

/// Remembers whether a row's single click started playback, so the second
/// half of a double-click doesn't restart the sound it just started.
#[derive(Default)]
struct ClickPlay {
    started: Option<usize>,
}

impl ClickPlay {
    fn single(&mut self, row: usize, started: bool) {
        self.started = started.then_some(row);
    }
    /// Whether a double-click on `row` should (re)start playback.
    fn double(&mut self, row: usize) -> bool {
        self.started.take() != Some(row)
    }
}

/// ←/→ seek step in seconds (Shift: 5 s). Shift is consumed first because
/// egui's plain-key match also accepts Shift held down.
fn consume_seek(ctx: &egui::Context) -> Option<f64> {
    let mut step = None;
    for (m, k, d) in [
        (Modifiers::SHIFT, Key::ArrowLeft, -5.0),
        (Modifiers::SHIFT, Key::ArrowRight, 5.0),
        (Modifiers::NONE, Key::ArrowLeft, -1.0),
        (Modifiers::NONE, Key::ArrowRight, 1.0),
    ] {
        if ctx.input_mut(|i| i.consume_key(m, k)) {
            step = Some(step.unwrap_or(0.0) + d);
        }
    }
    step
}

/// Ctrl+↓: the first row after `row` whose key (the lowercase name) differs,
/// so a run of 50 files called "Bb" is skipped in one press. The last row if
/// every later row has the same key.
fn next_different<K: PartialEq>(len: usize, row: usize, key: impl Fn(usize) -> K) -> usize {
    let cur = key(row);
    (row + 1..len).find(|&r| key(r) != cur).unwrap_or(len.saturating_sub(1))
}

/// The list's top row this frame. `offset` is last frame's scroll offset
/// (floored, so a part-row at the top is dropped), `wheel` the rows the wheel
/// asked for, and `show` a row that must end up fully visible (keyboard
/// navigation, or the selection after a new search). `total_rows` includes
/// the blank spacer row.
fn list_top_row(offset: f32, view_h: f32, total_rows: usize, wheel: i32, show: Option<usize>) -> usize {
    let (view_rows, max_top) = list_geom(view_h, total_rows);
    let mut top = offset_rows(offset).floor() as usize;
    top = (top as i64 + wheel as i64).clamp(0, max_top as i64) as usize;
    if let Some(r) = show {
        if r < top {
            top = r;
        } else if r >= top + view_rows {
            top = r + 1 - view_rows;
        }
    }
    top.min(max_top)
}

/// A scroll offset in rows. In f64, and rounded to the nearest row when
/// within a quarter row: the scroll area stores offsets as f32, which past
/// 16.7M points (~880k rows) can't hold `top * ROW_H` exactly.
fn offset_rows(offset: f32) -> f64 {
    let x = offset.max(0.0) as f64 / ROW_H as f64;
    if (x - x.round()).abs() <= 0.25 { x.round() } else { x }
}

/// Whether a scroll offset sits on a row boundary.
fn on_row_grid(offset: f32) -> bool {
    offset_rows(offset).fract() == 0.0
}

/// Whole rows that fit in `view_h`, and the largest top row that still
/// shows the last row in full (`total_rows` includes the spacer row).
fn list_geom(view_h: f32, total_rows: usize) -> (usize, usize) {
    let view_rows = ((view_h / ROW_H).floor() as usize).max(1);
    // Floored, never rounded up: a top past the scroll area's real maximum
    // gets clamped off the row grid and the list would jitter at the end.
    let max_top = ((total_rows as f64 * ROW_H as f64 - view_h as f64).max(0.0) / ROW_H as f64 + 1e-6).floor() as usize;
    (view_rows, max_top)
}

/// Text too long for its cell fades out over this many points before the
/// cell's end. [Liam 2026-12-26, for the phone] In place of "…".
const FADE: f32 = 24.0;

/// How far above its row a letter may reach: Grenze Gotisch's tallest, an Ǻ in
/// a match, stands 13.9 points high.
const OVER_ROW: f32 = 1.0;

/// The height at which to paint `text`, one line, in a row that starts at
/// `top`. Names are in another face and size than the other columns, and all
/// stand on one line: `BASELINE`, on a whole pixel.
fn on_line(ui: &egui::Ui, top: f32, text: &egui::Galley) -> f32 {
    let ppp = ui.ctx().pixels_per_point();
    let base = text.rows.first().and_then(|row| {
        // As the font's own letters stand: one from a fallback can be drawn
        // lower than it says (`fonts::Face`).
        let own = row.glyphs.iter().find(|g| g.font_face_ascent == g.font_ascent);
        own.or(row.glyphs.first()).map(|g| row.pos.y + g.pos.y)
    });
    ((top + BASELINE) * ppp).round() / ppp - base.unwrap_or(0.0)
}

/// The same for a text in the gutter, in the middle of its row: as many pixels
/// off the row's line in every row (at 150 % they are 28 and 29 high in turn).
fn beside_line(ui: &egui::Ui, top: f32, text: &egui::Galley) -> f32 {
    let ppp = ui.ctx().pixels_per_point();
    let up = text.size().y * 0.5 + BASELINE - ROW_H * 0.5;
    (((top + BASELINE) * ppp).round() - (up * ppp).round()) / ppp
}

/// The text of a row's cell, `pad` in from its left or right side, fading out
/// where the cell ends if it's too long. `ground` is what the row is drawn
/// on: its own colour if it's `selected`. Painted straight into place: as a
/// `Label` in its own layout each cell cost twice as much, on every frame.
/// `slide`: its row is on its way there, making room for a dragged one.
fn cell_text(ui: &mut egui::Ui, mut job: LayoutJob, pad: f32, right: bool, ground: Color32, selected: bool, slide: Option<Slide>) {
    let mut cell = ui.max_rect();
    let mut clip = egui::Rect::from_min_max(cell.min - Vec2::new(0.0, OVER_ROW), cell.max);
    if let Some(s) = slide {
        (clip.min.y, clip.max.y) = (cell.top() + s.above, cell.top() + s.below);
        cell = cell.translate(Vec2::new(0.0, s.dy));
    }
    let painter = ui.painter().with_clip_rect(clip);
    if selected {
        painter.rect_filled(cell.expand2(Vec2::new(4.0, 0.0)), 0.0, ground);
    }
    if job.text.is_empty() {
        return;
    }
    if ui.is_sizing_pass() {
        return natural_width(ui, job, pad);
    }
    let (room, align) = if right {
        (egui::Rect::from_min_max(cell.min, egui::pos2(cell.right() - pad, cell.bottom())), egui::Align2::RIGHT_CENTER)
    } else {
        (egui::Rect::from_min_max(egui::pos2(cell.left() + pad, cell.top()), cell.max), egui::Align2::LEFT_CENTER)
    };
    // A letter more than there is room for: the fade runs to the very end.
    job.wrap = egui::text::TextWrapping { max_width: room.width() + job.sections[0].format.font_id.size, max_rows: 1, break_anywhere: true, overflow_character: None };
    job.halign = align.x();
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    if !galley.elided && galley.size().x <= room.width() {
        let x = if right { room.right() } else { room.left() };
        painter.galley(egui::pos2(x, on_line(ui, cell.top(), &galley)), galley, Color32::PLACEHOLDER);
        return;
    }
    // Too long: from its start, also in a column that ends on the right (the
    // last digits of a number would read as another number).
    let rect = egui::Align2::LEFT_CENTER.align_size_within_rect(galley.size(), room);
    // All of it on hover, as a label would.
    let full = LayoutJob { sections: galley.job.sections.clone(), text: galley.job.text.clone(), ..Default::default() };
    ui.interact(rect.intersect(room), ui.unique_id().with("text"), Sense::hover()).on_hover_text(full);
    let painter = painter.with_clip_rect(egui::Rect::from_x_y_ranges(room.x_range(), egui::Rangef::EVERYTHING));
    painter.galley(egui::pos2(if right { rect.right() } else { rect.left() }, on_line(ui, cell.top(), &galley)), galley, Color32::PLACEHOLDER);
    let mut fade = egui::Mesh::default();
    for (x, color) in [(room.right() - FADE, Color32::TRANSPARENT), (room.right(), ground)] {
        fade.colored_vertex(egui::pos2(x, cell.top()), color);
        fade.colored_vertex(egui::pos2(x, cell.bottom()), color);
    }
    fade.add_triangle(0, 1, 2);
    fade.add_triangle(1, 2, 3);
    painter.add(egui::Shape::mesh(fade));
}

/// egui_extras is fitting the column to this frame's cells: take the room all
/// of the text needs. In every other frame a cell takes none. (A double-click
/// on a divider is meant to do that, but in 0.37 it looks the divider up
/// under the wrong id and never sees one.)
fn natural_width(ui: &mut egui::Ui, mut job: LayoutJob, pad: f32) {
    job.wrap = egui::text::TextWrapping::no_max_width();
    let w = ui.fonts_mut(|f| f.layout_job(job)).size().x;
    ui.allocate_space(Vec2::new(pad + w.ceil() + CELL_PAD, 0.0));
}

/// The spacer row after the last result. egui gives a row without a cell no
/// height, and then the list stopped that much too early: at its end the last
/// result was cut off.
fn blank_row(mut row: egui_extras::TableRow<'_, '_>) {
    row.set_hovered(false);
    row.col(|_| {});
}

/// The list's own scroll bar: always visible, thin, and moving in whole rows.
/// Handle top y and length for a track starting at `track_top`.
fn bar_handle(track_top: f32, track_h: f32, top: usize, max_top: usize, view_rows: usize, total_rows: usize) -> (f32, f32) {
    let len = (track_h * view_rows as f32 / total_rows.max(1) as f32).clamp(SCROLL_HANDLE_MIN.min(track_h), track_h);
    let y = if max_top == 0 { 0.0 } else { (track_h - len) * top.min(max_top) as f32 / max_top as f32 };
    (track_top + y, len)
}

/// The top row for a handle whose top edge is dragged to `handle_y`.
fn bar_top_at(handle_y: f32, track_top: f32, track_h: f32, len: f32, max_top: usize) -> usize {
    let room = (track_h - len).max(1.0);
    let frac = ((handle_y - track_top) / room).clamp(0.0, 1.0);
    (frac * max_top as f32).round() as usize
}

/// The frame's grey left of the list, with a playlist's row numbers and the ▶
/// on it. Right of the list is as much, with the scroll bar.
const GUTTER: f32 = 12.0;

/// The waveform runs from edge to edge of the window. [Liam 2026-12-27] So
/// near where the file begins or ends, a click means that very spot.
const WAVE_ENDS: f32 = 12.0;
/// Waveform strip height: default, and the range its top edge can be dragged.
const WAVE_H: f32 = 72.0;
const WAVE_H_MIN: f32 = 32.0;
const WAVE_H_MAX: f32 = 400.0;

/// The part of a file the waveform strip shows. [Liam] The wheel over the
/// strip zooms along the time axis, about the pointer; Ctrl+wheel makes the
/// wave taller; Shift+wheel slides a zoomed view.
#[derive(Clone, Copy, PartialEq, Debug)]
struct WaveView {
    /// Times magnified along the time axis: 1 shows the whole file.
    zoom: f64,
    /// The left edge, as a fraction of the file.
    start: f64,
    /// Times magnified in height: 1 puts full scale at the strip's edges.
    gain: f32,
}

impl WaveView {
    const FULL: WaveView = WaveView { zoom: 1.0, start: 0.0, gain: 1.0 };
    /// One wheel notch.
    const STEP: f64 = 1.25;
    const MAX_GAIN: f32 = 64.0;

    /// The fraction of the file at `x` (0 to 1 across the strip).
    fn at(&self, x: f64) -> f64 {
        self.start + x / self.zoom
    }

    /// Where fraction `f` of the file is across the strip (outside 0 to 1:
    /// out of view).
    fn x_of(&self, f: f64) -> f64 {
        (f - self.start) * self.zoom
    }

    fn with_start(self, start: f64) -> Self {
        Self { start: start.clamp(0.0, 1.0 - 1.0 / self.zoom), ..self }
    }

    /// `notches` in (out if negative), up to `max`, keeping what is at `x`
    /// (0 to 1 across the strip) where it is.
    fn zoomed(self, notches: f64, x: f64, max: f64) -> Self {
        let anchor = self.at(x);
        let mut zoom = (self.zoom * Self::STEP.powf(notches)).clamp(1.0, max.max(1.0));
        if zoom < 1.001 {
            zoom = 1.0; // all the way out is exactly the whole file
        }
        Self { zoom, ..self }.with_start(anchor - x / zoom)
    }

    /// Slide by `notches` tenths of the view.
    fn slid(self, notches: f64) -> Self {
        self.with_start(self.start + notches * 0.1 / self.zoom)
    }

    fn taller(self, notches: f32) -> Self {
        let gain = (self.gain * (Self::STEP as f32).powf(notches)).clamp(1.0, Self::MAX_GAIN);
        Self { gain: if gain < 1.001 { 1.0 } else { gain }, ..self }
    }

    /// Playback went from `before` to `now` (fractions of the file): if
    /// that took it out of view, off the right edge or, as a loop or a seek
    /// goes back, the left, the view turns the page. A view moved elsewhere
    /// by hand stays put.
    fn following(self, before: f64, now: f64) -> Self {
        let in_view = |f: f64| (self.start..self.start + 1.0 / self.zoom).contains(&f);
        if self.zoom > 1.0 && in_view(before) && !in_view(now) { self.with_start(now) } else { self }
    }

    /// The blocks column `x` of `cols` stands for, when the file is
    /// `blocks` of them long.
    fn blocks_at(&self, x: usize, cols: usize, blocks: f64) -> std::ops::Range<usize> {
        let b = |x: usize| (self.at(x as f64 / cols as f64) * blocks) as usize;
        let from = b(x);
        from..b(x + 1).max(from + 1)
    }
}

/// The selection `a`..`b` (seconds of a file `len` long), made at least one
/// sample long: between two samples there is nothing to play or export.
fn at_least_a_sample(a: f64, b: f64, rate: u32, len: f64) -> (f64, f64) {
    let one = 1.0 / rate.max(1) as f64;
    if b - a >= one {
        return (a, b);
    }
    let a = a.min(len - one).max(0.0);
    (a, a + one)
}

/// Whether the app's shortcuts may use the keyboard this frame: not while
/// another text field (the Folders path box) has focus, or Enter, Space,
/// arrows and Home/End would be taken from it.
fn keyboard_is_ours(ctx: &egui::Context, search_id: egui::Id) -> bool {
    ctx.memory(|m| m.focused()).is_none_or(|f| f == search_id)
}

/// Whether a wheel event at `pos` belongs to the result list: inside it and
/// not over a window or menu floating above it (Folders, Help).
fn wheel_over_list(ctx: &egui::Context, list: egui::Rect, pos: egui::Pos2) -> bool {
    list.contains(pos) && ctx.layer_id_at(pos).is_none_or(|l| l.order == egui::Order::Background)
}

/// Points of trackpad scrolling per volume step (egui's native line height).
const WHEEL_POINTS_PER_STEP: f32 = 40.0;

/// The volume label's slot; fits "+24.0 dB" and its box.
const VOL_LABEL_W: f32 = 60.0;
/// The volume label while boosting above 0 dB.
const BOOST: Color32 = Color32::from_rgb(0xD8, 0x7A, 0x00);
/// [Liam] The volume fader's cap, in points (a little bigger than egui's
/// round handle), and the handle shape egui travels it with (half a cap
/// wide), so egui's end positions match the cap we paint.
const FADER_CAP: Vec2 = Vec2::new(11.0, 16.0);
const FADER_ASPECT: f32 = 0.75;

/// Fader law, (position 0–1, dB): more travel round 0 dB, where small
/// changes matter; the bottom fifth covers -60 to -30.
const FADER: [(f32, f32); 5] = [(0.0, MIN_DB), (0.2, -30.0), (0.45, -12.0), (0.7, 0.0), (1.0, MAX_DB)];

/// Volume in dB at fader position `t`.
fn fader_db(t: f32) -> f32 {
    let t = if t.is_nan() { 0.0 } else { t.clamp(0.0, 1.0) };
    FADER
        .windows(2)
        .find(|w| t <= w[1].0)
        .map_or(MAX_DB, |w| w[0].1 + (w[1].1 - w[0].1) * (t - w[0].0) / (w[1].0 - w[0].0))
}

/// Fader position (0–1) of `db`; the inverse of `fader_db`.
fn fader_pos(db: f32) -> f32 {
    let db = if db.is_nan() { 0.0 } else { db.clamp(MIN_DB, MAX_DB) };
    FADER
        .windows(2)
        .find(|w| db <= w[1].1)
        .map_or(1.0, |w| w[0].0 + (w[1].0 - w[0].0) * (db - w[0].1) / (w[1].1 - w[0].1))
}

/// Whole steps from raw mouse-wheel events: a notch (one line) is
/// `per_line` steps, and `points_per_step` trackpad points make one step.
/// egui's smoothed delta spreads a notch over several frames, which turned
/// one notch into several steps. Trackpad fractions carry over in `acc`.
/// Positive = wheel up.
fn wheel_steps<'a>(events: impl IntoIterator<Item = &'a Event>, acc: &mut f32, per_line: f32, points_per_step: f32) -> i32 {
    for e in events {
        if let Event::MouseWheel { unit, delta, .. } = e {
            *acc += match unit {
                egui::MouseWheelUnit::Line => delta.y * per_line,
                egui::MouseWheelUnit::Point => delta.y / points_per_step,
                egui::MouseWheelUnit::Page => delta.y * per_line * 10.0,
            };
        }
    }
    let steps = acc.trunc();
    *acc -= steps;
    steps as i32
}

struct SearchReq {
    generation: u64,
    query: String,
    opts: Options,
    sort: SortKey,
    ascending: bool,
    index: Arc<Index>,
    playlists: Arc<Playlists>,
}

struct SearchRes {
    generation: u64,
    ids: Arc<Vec<u32>>,
    index: Arc<Index>,
    error: Option<String>,
    highlights: Vec<String>,
    /// Playlist files not in the index; the playlists every row is from.
    missing: usize,
    lists: Vec<String>,
    /// Each row's place in its playlist.
    places: Vec<u32>,
}

fn spawn_searcher(
    repaint: Arc<dyn Fn() + Send + Sync>,
) -> (crossbeam_channel::Sender<SearchReq>, crossbeam_channel::Receiver<SearchRes>) {
    let (qtx, qrx) = crossbeam_channel::unbounded::<SearchReq>();
    let (rtx, rrx) = crossbeam_channel::unbounded();
    std::thread::Builder::new()
        .name("search".into())
        .spawn(move || {
            while let Ok(mut req) = qrx.recv() {
                while let Ok(r) = qrx.try_recv() {
                    req = r; // only the newest query matters
                }
                let res = match Query::parse(&req.query, &req.opts) {
                    Ok(q) => {
                        let found = search_in(&req.index, &q, req.sort, req.ascending, &req.playlists);
                        SearchRes {
                            generation: req.generation,
                            ids: Arc::new(found.ids),
                            index: req.index,
                            error: None,
                            highlights: q.highlights,
                            missing: found.missing,
                            lists: found.lists,
                            places: found.places,
                        }
                    }
                    Err(e) => SearchRes {
                        generation: req.generation,
                        ids: Arc::new(Vec::new()),
                        index: req.index,
                        error: Some(e),
                        highlights: vec![],
                        missing: 0,
                        lists: vec![],
                        places: vec![],
                    },
                };
                if rtx.send(res).is_err() {
                    return;
                }
                repaint();
            }
        })
        .expect("spawn search");
    (qtx, rrx)
}

#[derive(Clone, Copy)]
struct Palette {
    bg: Color32,
    /// The result list's background. [Liam] Dark: #2B2B2B, lighter than
    /// the rest of the window.
    list_bg: Color32,
    /// The search box's fill. [Liam] Dark: #2B2B2B, like the list.
    search_bg: Color32,
    text: Color32,
    /// All that is read less, a column's heading and the status bar too.
    dim: Color32,
    /// `dim` on a selected row: on the dark theme's blue it was 3.1:1.
    sel_dim: Color32,
    /// The blue of small text and thin lines: the sorted column's heading,
    /// the "#" and the ">", the scroll handle's outline.
    header_text: Color32,
    grid: Color32,
    hover: Color32,
    sel: Color32,
    sel_inactive: Color32,
    sel_border: Color32,
    status_bg: Color32,
    /// [Liam] The frame round the content: the search panel behind the box,
    /// the gutter left of the list and the status bar (with `scroll_track`).
    /// Dark: #1B1B1B, darker than everything it frames. `status_bg` is left
    /// for the entry boxes in dialogs.
    frame_bg: Color32,
    /// The one blue. [Liam 2026-12-27] Blue is what can be pressed or is on:
    /// the ▶ of the file that plays, the ground of a waveform selection.
    /// Purple is sound: the waveform.
    accent: Color32,
    /// The waveform, its peaks and the loudness inside them (`wave_ui`):
    /// not yet played (purple), and already played (grey).
    wave_next: Tones,
    wave_played: Tones,
    /// With a waveform selection: everything outside it (greyed out).
    wave_outside: Tones,
    /// [Liam] The waveform inside a selection: lighter than `wave_next`, and
    /// it stays that colour as it plays.
    wave_sel: Tones,
    /// Under the spectrum analyser's curve.
    wave_out: Color32,
    /// Selection edge crowns: fill and outline (the outline keeps the white
    /// crown visible on the light theme's white background).
    crown: Color32,
    crown_edge: Color32,
    playhead: Color32,
    /// [Liam 2026-12-27] The play mark on top of the playhead: red.
    playhead_mark: Color32,
    /// The pencil-thin lines: above and below the headings, between the
    /// columns, round the search box, above and below the waveform.
    header_border: Color32,
    /// The list's scroll bar: track, handle, handle under the pointer. The
    /// handle's outline is `header_text` blue.
    scroll_track: Color32,
    scroll_handle: Color32,
    scroll_handle_hover: Color32,
    /// [Liam] The handle's outline while it sits at either end of its
    /// travel (top or bottom of the list): a subtle red, in place of blue.
    scroll_end: Color32,
    /// Volume slider groove (light theme only; dark keeps egui's).
    groove: Color32,
}

impl Palette {
    /// The tones of the waveform column centred at `x`. `play_x` is the
    /// playhead (None when not playing); `sel` the selection's x range.
    /// Not yet played is purple, played is grey. With a selection, the inside
    /// is a lighter purple that never greys as it plays, and everything
    /// outside is greyed out.
    fn wave_tones(&self, x: f32, play_x: Option<f32>, sel: Option<(f32, f32)>) -> Tones {
        let played = play_x.is_some_and(|p| x <= p);
        match sel {
            Some((a, b)) if x < a || x > b => self.wave_outside,
            Some(_) => self.wave_sel,
            _ if played => self.wave_played,
            _ => self.wave_next,
        }
    }
}

const LIGHT: Palette = Palette {
    bg: Color32::WHITE,
    list_bg: Color32::WHITE,
    search_bg: Color32::WHITE,
    text: Color32::from_rgb(0x1E, 0x1E, 0x1E),
    dim: Color32::from_rgb(0x6D, 0x6D, 0x6D),
    sel_dim: Color32::from_rgb(0x5F, 0x5F, 0x5F), // 5.0:1 on `sel`, 4.5:1 without focus
    header_text: Color32::from_rgb(0x00, 0x5F, 0xB8), // 6.3:1 on white
    grid: Color32::from_rgb(0xE5, 0xE5, 0xE5),
    hover: Color32::from_rgb(0xE5, 0xF3, 0xFF),
    sel: Color32::from_rgb(0xCC, 0xE8, 0xFF),
    sel_inactive: Color32::from_rgb(0xD9, 0xD9, 0xD9),
    sel_border: Color32::from_rgb(0x99, 0xD1, 0xFF),
    status_bg: Color32::from_rgb(0xF0, 0xF0, 0xF0),
    frame_bg: Color32::from_rgb(0xF0, 0xF0, 0xF0),
    accent: Color32::from_rgb(0x00, 0x78, 0xD7),
    wave_next: Tones::new([0xC3, 0xB3, 0xF2], [0x6A, 0x45, 0xD0]),
    wave_played: Tones::new([0xCF, 0xD6, 0xDE], [0x93, 0xA0, 0xAF]),
    wave_outside: Tones::new([0xE4, 0xE7, 0xEA], [0xCB, 0xD0, 0xD6]),
    wave_sel: Tones::new([0xA9, 0x92, 0xEA], [0x93, 0x74, 0xE6]),
    wave_out: Color32::from_rgb(0xD6, 0xDA, 0xDF),
    crown: Color32::WHITE,
    crown_edge: Color32::from_rgb(0x6D, 0x6D, 0x6D),
    // White would vanish on the light theme's white strip.
    playhead: Color32::from_rgb(0x1E, 0x1E, 0x1E),
    playhead_mark: Color32::from_rgb(0xC4, 0x2B, 0x1C),
    header_border: Color32::from_rgb(0xA0, 0xA0, 0xA0),
    scroll_track: Color32::from_rgb(0xF0, 0xF0, 0xF0),
    scroll_handle: Color32::from_rgb(0xC2, 0xC2, 0xC2),
    scroll_handle_hover: Color32::from_rgb(0xA8, 0xA8, 0xA8),
    scroll_end: Color32::from_rgb(0xC4, 0x2B, 0x1C),
    groove: Color32::from_rgb(0xC2, 0xC2, 0xC2),
};

const DARK: Palette = Palette {
    bg: Color32::from_rgb(0x1F, 0x1F, 0x1F),
    list_bg: Color32::from_rgb(0x2B, 0x2B, 0x2B),
    search_bg: Color32::from_rgb(0x2B, 0x2B, 0x2B),
    text: Color32::from_rgb(0xE6, 0xE6, 0xE6),
    dim: Color32::from_rgb(0x9A, 0x9A, 0x9A),
    sel_dim: Color32::from_rgb(0xBE, 0xBE, 0xBE), // 4.7:1 on `sel`
    header_text: Color32::from_rgb(0x4C, 0xA6, 0xF2), // 6.3:1 on #1F1F1F
    grid: Color32::from_rgb(0x33, 0x33, 0x33),
    hover: Color32::from_rgb(0x2A, 0x33, 0x3D),
    sel: Color32::from_rgb(0x1F, 0x4E, 0x79),
    sel_inactive: Color32::from_rgb(0x3A, 0x3A, 0x3A),
    sel_border: Color32::from_rgb(0x2F, 0x6E, 0xA8),
    status_bg: Color32::from_rgb(0x2B, 0x2B, 0x2B),
    frame_bg: Color32::from_rgb(0x1B, 0x1B, 0x1B),
    accent: Color32::from_rgb(0x3A, 0x9B, 0xEF),
    wave_next: Tones::new([0x5A, 0x3F, 0xB0], [0xB4, 0x97, 0xFF]),
    wave_played: Tones::new([0x3F, 0x47, 0x50], [0x7A, 0x87, 0x95]),
    wave_outside: Tones::new([0x2D, 0x30, 0x34], [0x46, 0x4B, 0x51]),
    wave_sel: Tones::new([0x7D, 0x63, 0xD6], [0xD3, 0xC4, 0xFF]),
    wave_out: Color32::from_rgb(0x3A, 0x3E, 0x43),
    crown: Color32::WHITE,
    crown_edge: Color32::TRANSPARENT,
    playhead: Color32::WHITE,
    playhead_mark: Color32::from_rgb(0xE0, 0x48, 0x3C),
    header_border: Color32::BLACK,
    scroll_track: Color32::from_rgb(0x1B, 0x1B, 0x1B),
    scroll_handle: Color32::from_rgb(0x9E, 0x9E, 0x9E),
    scroll_handle_hover: Color32::from_rgb(0xBE, 0xBE, 0xBE),
    scroll_end: Color32::from_rgb(0xC2, 0x4A, 0x3E),
    groove: Color32::TRANSPARENT,
};

/// View › Classic Dark: the dark theme as it was before 2026-11-26. One
/// grey (#1F1F1F) for the list, search box and waveform, in a lighter
/// (#2B2B2B) frame.
const DARK_CLASSIC: Palette = Palette {
    list_bg: DARK.bg,
    search_bg: DARK.bg,
    frame_bg: Color32::from_rgb(0x2B, 0x2B, 0x2B),
    scroll_track: Color32::from_rgb(0x2B, 0x2B, 0x2B),
    ..DARK
};

pub struct App {
    cfg: Config,
    indexer: Arc<Indexer>,
    seen_version: u64,
    query: String,
    search_tx: crossbeam_channel::Sender<SearchReq>,
    search_rx: crossbeam_channel::Receiver<SearchRes>,
    sent: Option<(String, Options, SortKey, bool, u64, u64)>,
    sent_gen: u64,
    got_gen: u64,
    results: Arc<Vec<u32>>,
    res_index: Option<Arc<Index>>,
    res_error: Option<String>,
    highlights: Vec<String>,
    /// Selected entry: its row, and its path (stable across index rebuilds).
    sel_row: Option<usize>,
    sel_path: Option<PathBuf>,
    /// Several rows selected; empty while the one above is all there is.
    multi: Multi,
    scroll_to: Option<usize>,
    list_focus: bool,
    page_rows: usize,
    player: Player,
    infos: Arc<InfoCache>,
    waves: Arc<Waves>,
    /// Close-up peaks for the zoomed waveform.
    details: Arc<Details>,
    show_folders: bool,
    folder_input: String,
    show_bookmarks: bool,
    bookmark_input: String,
    show_help: bool,
    /// Where the Search Syntax pop-out hangs from (under the Help menu),
    /// and the frame it opened on (that frame's click must not close it).
    help_anchor: egui::Pos2,
    help_opened: u64,
    last_title: String,
    styled: Option<bool>,
    /// File to hand to the OS drag-and-drop at the end of this frame.
    drag_out: Option<DragOut>,
    /// Waveform selection (file, start s, end s), and where a drag that
    /// makes one began: in the file, and across the screen.
    wsel: Option<(PathBuf, f64, f64)>,
    wave_drag: Option<(f64, f32)>,
    /// A Ctrl+left drag on the waveform, and how many dB it takes off the
    /// volume at the moment (`fn level`).
    scrub: Scrub,
    dimmed: f32,
    /// The part of the file the waveform shows, the file it is for (another
    /// file starts unzoomed), and where the strip was last frame.
    wave_view: WaveView,
    wave_view_for: Option<PathBuf>,
    wave_rect: Option<egui::Rect>,
    /// Wheel notches over the waveform not yet applied: zoom along (plain),
    /// zoom up (Ctrl), slide (Shift).
    wave_wheel: [f32; 3],
    /// Where playback was when the waveform was last drawn, as a fraction
    /// of the file: the view follows when it runs out of view.
    wave_last_frac: f64,
    /// Transient message for the status bar.
    notice: Option<Notice>,
    /// The OS drag loop swallows the mouse-up; replay it to egui.
    release_pointer: bool,
    scroll_intent: ScrollIntent,
    click_play: ClickPlay,
    /// Fractional mouse-wheel steps over the volume slider.
    wheel_acc: f32,
    /// The result list's body as of last frame: screen rect, scroll offset
    /// and the wheel rows taken from it (see `raw_input_hook`).
    list_rect: Option<egui::Rect>,
    list_offset: f32,
    list_wheel_acc: f32,
    list_wheel_rows: i32,
    /// Heading cells of this frame, for their outlines.
    header_rects: Vec<egui::Rect>,
    /// Where the text of the "Name" heading starts: the ">" stands over it.
    name_head_x: Option<f32>,
    /// The row the pointer is on, as the table lights it in the next frame.
    lit_row: Option<usize>,
    /// Where the list's scroll handle was grabbed (y within the handle).
    bar_grab: Option<f32>,
    /// Search caret: what it was last frame (cursor ends, text length) and
    /// when that last changed, to restart the blink.
    caret_key: Option<(usize, usize, usize)>,
    caret_at: f64,
    /// Player text last shown in the status bar; held while a file loads.
    status_shown: Option<(bool, String, Color32)>,
    /// The play key shows ‖.
    key_pauses: bool,
    /// The playback key (0 to 3) pressed last, and when it was last down.
    key_lit: Option<(usize, Instant)>,
    /// Autoplay Next: the Load already moved on from, and how many files in
    /// a row failed to play.
    advanced_gen: u64,
    next_fails: u32,
    /// Shuffle Playlist: the files that have had their turn, and the
    /// playlists (`res_lists`) they were played from.
    shuffle_played: std::collections::HashSet<PathBuf>,
    /// The files before this one, for Previous.
    shuffle_before: Vec<PathBuf>,
    shuffle_for: Vec<String>,
    shuffle_rng: u64,
    /// The playing file was taken out of the playlist in view: its Load, the
    /// playlists, and the files that followed it (`FOLLOWERS` at most), to go
    /// on from when it ends. Files, not a row: rows move.
    removed_playing: Option<(u64, Vec<String>, Vec<PathBuf>)>,
    /// Playlists, as edited (saved in the background by `pl_io`).
    pls: Arc<Playlists>,
    pl_read: PlRead,
    pl_io: crate::playlist::Io,
    /// Bumped by every change to `pls` (searches re-run).
    pl_gen: u64,
    /// Bumped by every edit: a reload asked for before an edit is stale.
    pl_edits: u64,
    /// `pl_edits` when the last reload was asked for.
    pl_asked: u64,
    /// Playlist files that are there and in no list here: they couldn't be
    /// read. And when the folder was last looked in with such a file in it;
    /// None while it is looked in again for that alone (`pump_sync`).
    pl_lost: Vec<PathBuf>,
    pl_look: Option<std::time::Instant>,
    /// From the last search: playlist files not found, and the playlists
    /// its rows come from (what Delete and Alt+↑↓ edit).
    res_missing: usize,
    res_lists: Vec<String>,
    /// Each row's place in its playlist, from 1.
    res_places: Vec<u32>,
    /// Rows being dragged to another place in their playlist, and those last
    /// put down (`reorder.rs`).
    lift: Option<Lift>,
    slip: Option<Slip>,
    landed: Option<(std::ops::Range<usize>, Instant)>,
    /// The query named a playlist last frame (switching to playlist order).
    was_pl: bool,
    /// The query last asked for paths, and the paths it named
    /// (`Indexer::look_at`).
    looked_for: String,
    looked_at: Vec<std::path::PathBuf>,
    /// Removed playlist rows, newest last, for Ctrl+Z.
    pl_undo: Vec<PlUndo>,
    pl_menu: Option<PlMenu>,
    show_playlists: bool,
    /// File › Export for Phone… (`app/export_ui.rs`).
    export: export_ui::ExportUi,
    /// File › Phone Sync… and its server (`app/sync_ui.rs`).
    sync: sync_ui::SyncUi,
    /// Playback › Output: the devices listed when the submenu last opened,
    /// and the frame it was last drawn in.
    out_devices: Vec<crate::player::OutDevice>,
    out_devices_frame: u64,
    playlist_input: String,
    /// The selected row's Name cell on screen (where Ctrl+P's menu opens).
    sel_rect: Option<egui::Rect>,
    window_focused: bool,
    /// Something other than the search box (a dialog's text box) had the
    /// keyboard at the end of the last frame.
    other_text: bool,
    /// What is over the bottom of the list, while it's switched on: the
    /// spectrum analyser or the selected file's picture.
    spectrum: Option<Box<Spectrum>>,
    artwork: Option<Artwork>,
    /// The safety copy of `cfg`.
    backup: Backup,
}

/// Whether the playlist folder has been read. Until it has, nothing is
/// edited: a new playlist could have the name of one we don't know of yet.
#[derive(Clone, Copy, PartialEq, Debug)]
enum PlRead {
    Waiting,
    Failed,
    Done,
}

/// What one Ctrl+Z undoes: rows taken out of playlists, or moved in one.
struct PlUndo {
    moved: bool,
    rows: Vec<Removed>,
}

/// A row taken out of a playlist: where it was, to put it back.
struct Removed {
    list: String,
    at: usize,
    path: PathBuf,
}

/// Ctrl+P's menu: the playlists, then "New…". `hot` is the highlighted
/// item (↑ ↓, Enter); `new_name` is the name being typed after "New…".
struct PlMenu {
    all: bool,
    hot: usize,
    new_name: Option<String>,
    at: egui::Pos2,
    opened: u64,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        Self::with_backup(cc, config_backup::default_path())
    }

    /// `backup`: where the safety copy of the settings is, if one is kept.
    fn with_backup(cc: &eframe::CreationContext<'_>, backup: Option<PathBuf>) -> Self {
        let ctx = cc.egui_ctx.clone();
        let repaint: Arc<dyn Fn() + Send + Sync> = Arc::new(move || ctx.request_repaint());
        let stored = cc.storage.and_then(|s| s.get_string("config"));
        // A copy that can't be read just now is left alone for this run:
        // the first save would put the defaults over it.
        let busy = config_backup::copy_unreadable(stored.as_deref(), backup.as_deref());
        let backup = backup.filter(|_| !busy);
        let (mut cfg, restored) = config_backup::load(stored.as_deref(), backup.as_deref());
        fonts::install(&cc.egui_ctx);
        // Clear selection exports left by the last run (or a crash).
        std::thread::spawn(|| crate::region::cleanup(crate::region::GRACE));
        let indexer = Indexer::start(cfg.active_roots(), cfg.roots_off.clone(), repaint.clone());
        let (search_tx, search_rx) = spawn_searcher(repaint.clone());
        let player = Player::start(repaint.clone(), cfg.output_device.as_ref().map(|d| d.id.clone()));
        player.set_volume_db(cfg.volume_db);
        player.set_soft_clip(cfg.soft_clip);
        player.set_loop(cfg.looping);
        player.set_loop_crossfade(cfg.loop_xfade);
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(2, 4);
        if crate::preview_dir().is_some() {
            cfg.playlist_dir = None; // his: a preview has playlists of its own
        }
        let pl_dir = cfg.playlist_dir.clone().unwrap_or_else(crate::playlist::default_dir);
        let pl_io = crate::playlist::Io::start(repaint.clone());
        pl_io.load(pl_dir.clone(), 0);
        Self {
            indexer,
            seen_version: 0,
            query: String::new(),
            search_tx,
            search_rx,
            sent: None,
            sent_gen: 0,
            got_gen: 0,
            results: Arc::new(Vec::new()),
            res_index: None,
            res_error: None,
            highlights: Vec::new(),
            sel_row: None,
            sel_path: None,
            multi: Multi::default(),
            scroll_to: None,
            list_focus: false,
            page_rows: 20,
            player,
            infos: InfoCache::new(threads, repaint.clone()),
            waves: Waves::new(repaint.clone()),
            details: Details::new(repaint.clone()),
            show_folders: false,
            folder_input: String::new(),
            show_bookmarks: false,
            bookmark_input: String::new(),
            show_help: false,
            help_anchor: egui::Pos2::ZERO,
            help_opened: 0,
            last_title: String::new(),
            styled: None,
            drag_out: None,
            wsel: None,
            wave_drag: None,
            scrub: Scrub::default(),
            dimmed: 0.0,
            wave_view: WaveView::FULL,
            wave_view_for: None,
            wave_rect: None,
            wave_wheel: [0.0; 3],
            wave_last_frac: 0.0,
            // As an error: it's shown for longer, and something did go wrong.
            notice: if busy {
                Some(Notice::error("Couldn't read the settings or their safety copy".into()))
            } else {
                restored.then(|| Notice::error("Settings restored from the safety copy".into()))
            },
            release_pointer: false,
            scroll_intent: ScrollIntent::default(),
            click_play: ClickPlay::default(),
            wheel_acc: 0.0,
            list_rect: None,
            list_offset: 0.0,
            list_wheel_acc: 0.0,
            list_wheel_rows: 0,
            header_rects: Vec::new(),
            name_head_x: None,
            lit_row: None,
            bar_grab: None,
            caret_key: None,
            caret_at: 0.0,
            status_shown: None,
            key_pauses: false,
            key_lit: None,
            advanced_gen: 0,
            next_fails: 0,
            shuffle_played: Default::default(),
            shuffle_before: Vec::new(),
            shuffle_for: Vec::new(),
            // Any odd number will do: a different order each run.
            shuffle_rng: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64) | 1,
            removed_playing: None,
            pls: Arc::new(Playlists { dir: pl_dir, lists: Vec::new() }),
            pl_read: PlRead::Waiting,
            pl_io,
            pl_gen: 0,
            pl_edits: 0,
            pl_asked: 0,
            pl_lost: Vec::new(),
            pl_look: None,
            res_missing: 0,
            res_lists: Vec::new(),
            res_places: Vec::new(),
            lift: None,
            slip: None,
            landed: None,
            was_pl: false,
            looked_for: String::new(),
            looked_at: Vec::new(),
            pl_undo: Vec::new(),
            pl_menu: None,
            show_playlists: false,
            export: export_ui::ExportUi::new(repaint.clone()),
            sync: sync_ui::SyncUi::new(repaint),
            out_devices: Vec::new(),
            out_devices_frame: 0,
            playlist_input: String::new(),
            sel_rect: None,
            window_focused: true,
            other_text: false,
            spectrum: None,
            artwork: None,
            backup: Backup::start(backup),
            cfg,
        }
    }

    fn pal(&self) -> Palette {
        match (self.cfg.dark, self.cfg.classic_dark) {
            (false, _) => LIGHT,
            (true, false) => DARK,
            (true, true) => DARK_CLASSIC,
        }
    }

    // -------------------------------------------------------------- search

    fn pump_search(&mut self) {
        let v = self.indexer.version.load(SeqCst);
        if v != self.seen_version {
            self.seen_version = v;
        }
        // [Liam] A `pl:` search shows the playlist's own order; clicking a
        // heading sorts as usual.
        let is_pl = mentions_playlist(&self.query);
        if is_pl && !self.was_pl {
            (self.cfg.sort, self.cfg.ascending) = (SortKey::Playlist, true);
        } else if !is_pl && self.cfg.sort == SortKey::Playlist {
            (self.cfg.sort, self.cfg.ascending) = (SortKey::Name, true);
        }
        self.was_pl = is_pl;
        // [Liam] A folder's path in the search box: look at that folder again,
        // now, and at nothing else. Not again for the words typed after it.
        if self.looked_for != self.query {
            self.looked_for.clone_from(&self.query);
            let paths = named_paths(&self.query, &self.cfg.opts);
            if paths != self.looked_at {
                self.looked_at.clone_from(&paths);
                self.indexer.look_at(paths);
            }
        }
        let Some(index) = self.indexer.index() else { return };
        let key = (self.query.clone(), self.cfg.opts, self.cfg.sort, self.cfg.ascending, self.pl_gen, v);
        if self.sent.as_ref() != Some(&key) {
            // Only the index version changed: a background refresh.
            let user_change = self
                .sent
                .as_ref()
                .is_none_or(|s| (&s.0, s.1, s.2, s.3, s.4) != (&key.0, key.1, key.2, key.3, key.4));
            self.sent = Some(key);
            self.sent_gen += 1;
            self.scroll_intent.sent(self.sent_gen, user_change);
            let _ = self.search_tx.send(SearchReq {
                generation: self.sent_gen,
                query: self.query.clone(),
                opts: self.cfg.opts,
                sort: self.cfg.sort,
                ascending: self.cfg.ascending,
                index,
                playlists: self.pls.clone(),
            });
        }
        let mut latest = None;
        while let Ok(r) = self.search_rx.try_recv() {
            latest = Some(r);
        }
        if let Some(r) = latest
            && r.generation > self.got_gen
        {
            self.got_gen = r.generation;
            if !self.multi.is_empty()
                && let Some(old) = &self.res_index
            {
                self.multi = self.multi.remap(old, &self.results, &r.index, &r.ids);
            }
            self.results = r.ids;
            // Freeing a replaced index (100+ MB of columns) took ~8 ms; if
            // this was its last holder, let another thread do it.
            if let Some(old) = self.res_index.replace(r.index)
                && Arc::strong_count(&old) == 1
            {
                std::thread::spawn(move || drop(old));
            }
            self.res_error = r.error;
            self.highlights = r.highlights;
            self.res_missing = r.missing;
            self.res_lists = r.lists;
            self.res_places = r.places;
            let scroll = self.scroll_intent.arrived(r.generation);
            self.reselect(scroll);
        }
    }

    /// Keep the selected file selected across new results, scrolling to it
    /// only when `scroll` (the user changed the query, options or sort).
    /// `multi` has been remapped to these results.
    fn reselect(&mut self, scroll: bool) {
        let old = self.sel_row.take();
        let (Some(path), Some(ix)) = (&self.sel_path, &self.res_index) else { return };
        let found = reselect_row(ix, &self.results, path, old);
        // Of several selected files the current one is hidden or gone: the
        // nearest that's still here takes over, so it's always a row you
        // can see selected. What plays doesn't change.
        if !matches!(found, Reselect::Same(Some(_)))
            && let Some(row) = self.multi.nearest(old.unwrap_or(0))
        {
            self.set_current(row, scroll, false);
            self.multi.normalize();
            return;
        }
        self.multi.normalize();
        match found {
            Reselect::Same(row) => {
                self.sel_row = row;
                if scroll {
                    self.scroll_to = self.sel_row;
                }
            }
            // The file is gone (deleted or moved): its neighbour takes its
            // place, so the arrow keys carry on from there, not row 0 (B36).
            Reselect::Gone(Some(row)) => {
                self.select(row, false, false);
            }
            Reselect::Gone(None) => {
                self.sel_path = None;
                self.wsel = None;
            }
        }
    }

    fn entry_path(&self, row: usize) -> Option<PathBuf> {
        let ix = self.res_index.as_ref()?;
        let id = *self.results.get(row)? as usize;
        Some(ix.full_path(id))
    }

    /// Select `row` alone. With `play` (and Autoplay on), play it if it
    /// isn't already the current sound. Returns whether playback started.
    fn select(&mut self, row: usize, scroll: bool, play: bool) -> bool {
        self.multi.clear();
        self.set_current(row, scroll, play)
    }

    /// Ctrl+click: `row` in or out of the selection.
    fn toggle_row(&mut self, row: usize) -> bool {
        let (cur, added) = self.multi.toggle(self.sel_row, row);
        (added || self.sel_row != Some(cur)) && self.set_current(cur, false, added)
    }

    /// Shift+click, Shift+↑ ↓: select from the anchor to `row`.
    fn extend_to(&mut self, row: usize, scroll: bool) -> bool {
        self.multi.extend(self.sel_row, row);
        self.set_current(row, scroll, true)
    }

    /// Copy the selected files' paths (Ctrl+C, right-click on a name).
    fn copy_selection(&mut self, ctx: &egui::Context) {
        let n = self.multi.len();
        if n > MAX_COPY {
            self.notice = Some(Notice::error(format!("Too many files to copy (most is {})", fmt_int(MAX_COPY as u64))));
        } else if n > 1 {
            let paths: Vec<PathBuf> = self.multi.rows().filter_map(|r| self.entry_path(r)).collect();
            ctx.copy_text(clipboard_text(paths.into_iter()));
            self.notice = Some(Notice::info(&format!("{} paths copied", fmt_int(n as u64))));
        } else if let Some(p) = self.sel_path.clone() {
            self.copy_path(ctx, p);
        }
    }

    fn copy_path(&mut self, ctx: &egui::Context, path: PathBuf) {
        ctx.copy_text(clipboard_text([path].into_iter()));
        self.notice = Some(Notice::info("Path copied"));
    }

    /// Make `row` the current one (it plays, the waveform shows it) and
    /// leave the rest of the selection alone; see `select`.
    fn set_current(&mut self, row: usize, scroll: bool, play: bool) -> bool {
        if self.results.is_empty() {
            return false;
        }
        let row = row.min(self.results.len() - 1);
        let changed = self.sel_row != Some(row);
        self.sel_row = Some(row);
        self.sel_path = self.entry_path(row);
        if self.wsel.as_ref().map(|w| &w.0) != self.sel_path.as_ref() {
            self.wsel = None;
        }
        if scroll {
            self.scroll_to = Some(row);
        }
        let play = play
            && self.cfg.autoplay
            && (changed || self.player.current.as_ref().map(|c| &c.path) != self.sel_path.as_ref());
        if play {
            self.play_selected(0.0);
        }
        play
    }

    /// The file the waveform and the artwork show: the selected one, or
    /// without one the one that plays. With its size and mtime from the
    /// index: rewritten in place, it is read again (B34).
    fn shown_file(&self) -> Option<(PathBuf, crate::workers::Stamp)> {
        let path = self.sel_path.clone().or_else(|| self.player.current.as_ref().map(|c| c.path.clone()))?;
        let stamp = self.res_index.as_ref().and_then(|ix| ix.find(&path).map(|i| (ix.size[i], ix.mtime[i]))).unwrap_or((0, 0));
        Some((path, stamp))
    }

    /// The waveform selection, if it belongs to `path`.
    fn selection_for(&self, path: &std::path::Path) -> Option<(f64, f64)> {
        self.wsel.as_ref().filter(|(p, _, _)| p == path).map(|(_, a, b)| (*a, *b))
    }

    /// Play the selected file from the start, or just its waveform selection.
    fn play_selected_or_range(&mut self) {
        let Some(path) = self.sel_path.clone() else { return };
        match self.selection_for(&path) {
            Some((a, b)) => self.player.play_range(path, a, Some(b)),
            None => self.player.play(path, 0.0),
        }
    }

    fn play_selected(&mut self, at: f64) {
        if let Some(p) = self.sel_path.clone() {
            self.player.play(p, at);
        }
    }

    /// Autoplay Next: a file that played to its end (not stopped with Esc,
    /// not a selection being auditioned) moves the list on one row and
    /// plays it. Files that won't play are skipped, up to `MAX_NEXT_FAILS`
    /// in a row. [Liam] In a playlist view, Shuffle Playlist and Loop
    /// Playlist carry on too (Autoplay Next on or not): a random file that
    /// hasn't had its turn, and from the last file back to the first.
    fn autoplay_next(&mut self) {
        // A waveform being dragged on stays put until it's let go.
        if self.player.state() != State::Ended || self.wave_drag.is_some() || self.scrub.held() || self.lift.is_some() {
            return;
        }
        let Some(cur) = self.player.current.clone() else { return };
        if cur.load_gen == self.advanced_gen {
            return;
        }
        // Each ending is seen once, setting on or off: switching it on
        // later doesn't jump on from a file that ended long ago.
        self.advanced_gen = cur.load_gen;
        let removed = self.removed_playing.take();
        // Moving on would drop a selection of several rows.
        let in_pl = !self.res_lists.is_empty();
        let (shuffle, loop_pl) = (in_pl && self.cfg.shuffle_playlist, in_pl && self.cfg.loop_playlist);
        if !(self.cfg.autoplay_next || shuffle || loop_pl) || self.cfg.looping || !self.multi.is_empty() {
            return;
        }
        // A file with no audio in it ends without an error. Round and round
        // a playlist of nothing else, it never stopped.
        let failed = self.player.error().is_some() || self.player.played_nothing();
        self.next_fails = if failed { self.next_fails + 1 } else { 0 };
        if self.next_fails >= MAX_NEXT_FAILS {
            self.next_fails = 0;
            self.notice = Some(Notice::error(format!("Autoplay Next stopped: {MAX_NEXT_FAILS} files in a row wouldn't play")));
            return;
        }
        let row = self.res_index.as_ref().and_then(|ix| row_of(ix, &self.results, &cur.path));
        let n = self.results.len();
        // The row that follows. The file is not in these results: the first
        // of those that followed it, if it was taken out of this playlist.
        let after = row.map(|r| r + 1).or_else(|| self.after_removed(removed.as_ref(), cur.load_gen));
        let next = match after.filter(|_| cur.end.is_none()) {
            Some(_) if shuffle => self.shuffled(row, Some(cur.path.clone()), loop_pl),
            Some(after) => next_row(after, loop_pl, n),
            None => None, // elsewhere, or a selection was auditioned
        };
        if let Some(next) = next {
            self.select(next, true, false);
            self.play_selected(0.0);
        }
    }

    // ----------------------------------------------------------- playlists

    fn playlist_dir(&self) -> PathBuf {
        self.cfg.playlist_dir.clone().unwrap_or_else(crate::playlist::default_dir)
    }

    /// Take in playlists read in the background (startup, the window
    /// regaining focus, a new folder), unless edited since they were asked
    /// for: the edit is newer, and its save is queued behind the read.
    fn pump_playlists(&mut self) {
        use crate::playlist::{Done, Loaded};
        // What Ctrl+P's menu has its highlight on.
        let hot = self.pl_menu.as_ref().map(|m| self.pls.lists.get(m.hot).map(|l| l.name.clone()));
        while let Ok(done) = self.pl_io.rx.try_recv() {
            let looked = matches!(done, Done::Loaded(..) | Done::NotLoaded(..) | Done::NoFolder(_));
            match done {
                Done::Loaded(tag, Loaded { mut pls, unread, mut seen }) if tag == self.pl_edits => {
                    let mut lost = pls.keep(&self.pls, unread);
                    seen.forget(&lost);
                    self.pl_io.accept(seen);
                    lost.retain(|f| !pls.hides(f));
                    // Said already, if it was only looked for again.
                    let again = self.pl_look.is_none() && lost == self.pl_lost;
                    if let Some(f) = lost.first().filter(|_| !again) {
                        self.notice = Some(Notice::error(format!("Couldn't read {}", f.display())));
                    }
                    self.pl_lost = lost;
                    self.pl_read = PlRead::Done;
                    let changed = pls != *self.pls;
                    if changed {
                        self.pls = Arc::new(pls);
                        self.pl_gen += 1;
                    }
                    // Also if nothing has changed: the indexer drops outside
                    // files no playlist names any more (a cached index may
                    // hold some). But not at every look for a lost file.
                    if changed || !again {
                        self.indexer.set_extras(self.pls.all_paths());
                    }
                }
                // No folder and nothing in memory: no playlists yet.
                Done::NoFolder(tag) if tag == self.pl_edits && self.pls.lists.is_empty() => {
                    self.pl_read = PlRead::Done;
                    self.pl_lost.clear();
                    // Nor any file there that may be written over, should
                    // the folder come back with some.
                    self.pl_io.accept(crate::playlist::Seen::nothing(self.playlist_dir()));
                    self.indexer.set_extras(Vec::new());
                }
                // Otherwise what's in memory stays, and goes back on the
                // disk: one edit alone would make a folder of one playlist,
                // and the next read would drop the others.
                Done::NoFolder(tag) if tag == self.pl_edits => {
                    self.notice = Some(Notice::error("The playlist folder is gone".into()));
                    self.pls.lists.iter().for_each(|l| self.pl_io.save(l));
                }
                Done::NotLoaded(tag, e) if tag == self.pl_edits => {
                    if self.pl_read != PlRead::Done {
                        self.pl_read = PlRead::Failed;
                    }
                    // Not at every look for a lost file.
                    if self.pl_look.is_some() || self.pl_lost.is_empty() {
                        self.notice = Some(Notice::error(format!("Couldn't read the playlist folder: {e}")));
                    }
                }
                // Edited since: look again, or what else changed on the disk
                // would stay unseen until the window next gets the focus.
                Done::Loaded(..) | Done::NotLoaded(..) | Done::NoFolder(_) => {
                    if self.pl_asked != self.pl_edits {
                        self.reload_playlists();
                    }
                }
                Done::Failed(e) => self.notice = Some(Notice::error(e)),
                Done::Exists(file, why) => {
                    let name = file.file_name().unwrap_or_default().to_string_lossy();
                    self.notice = Some(Notice::error(format!("Not saved: {name} {why}")));
                    // Show that one instead of ours, where nothing was moved.
                    let ours: Vec<String> = self.pls.lists.iter().filter(|l| l.file == file).map(|l| l.name.clone()).collect();
                    self.pl_undo.retain(|s| !s.moved || s.rows.first().is_some_and(|u| !ours.contains(&u.list)));
                    Arc::make_mut(&mut self.pls).lists.retain(|l| l.file != file);
                    self.pl_lost.push(file);
                    self.pl_gen += 1;
                    self.pl_edits += 1;
                    self.reload_playlists();
                }
            }
            if looked {
                self.pl_look = (!self.pl_lost.is_empty()).then(std::time::Instant::now);
            }
        }
        // The rows may have moved under it: Enter would add to another
        // playlist. If its own has gone, on "New…", which adds to none.
        if let (Some(m), Some(name)) = (&mut self.pl_menu, hot) {
            m.hot = name.and_then(|n| self.pls.position(&n)).unwrap_or(self.pls.lists.len());
        }
    }

    fn reload_playlists(&mut self) {
        self.pl_asked = self.pl_edits;
        self.pl_io.load(self.playlist_dir(), self.pl_edits);
    }

    /// Keep the playlists in `dir` from now on.
    fn set_playlist_dir(&mut self, dir: PathBuf) {
        self.cfg.playlist_dir = (dir != crate::playlist::default_dir()).then(|| dir.clone());
        // A read of the old folder still under way is stale, and rows taken
        // out of its playlists don't go back into this one's.
        self.pl_edits += 1;
        self.pl_undo.clear();
        self.pls = Arc::new(Playlists { dir, lists: Vec::new() });
        self.pl_read = PlRead::Waiting;
        self.pl_lost.clear();
        self.pl_gen += 1;
        self.reload_playlists();
    }

    /// Whether the playlists can be edited; says so if not (`PlRead`).
    fn playlists_ready(&mut self) -> bool {
        let why = match self.pl_read {
            PlRead::Done => return true,
            PlRead::Waiting => "Playlists still loading",
            PlRead::Failed => "Couldn't read the playlist folder",
        };
        self.notice = Some(Notice::error(why.into()));
        false
    }

    /// Whether `path` is in a playlist its row came from (rows of the last
    /// results can be out of one already).
    fn still_listed(&self, path: &std::path::Path) -> bool {
        self.res_lists.iter().any(|n| self.pls.get(n).is_some_and(|l| l.index_of(path).is_some()))
    }

    /// Change playlist `name` (made if new), save it in the background and
    /// re-run the search.
    fn edit_playlist<R>(&mut self, name: &str, f: impl FnOnce(&mut Playlist) -> R) -> R {
        let pls = Arc::make_mut(&mut self.pls);
        let list = pls.get_or_create(name);
        let r = f(list);
        self.pl_io.save(list);
        self.pl_edits += 1;
        self.pl_gen += 1;
        self.indexer.set_extras(self.pls.all_paths());
        r
    }

    /// Ctrl+P: add the selected files, in list order (or, `all`, every
    /// result) to `name`.
    fn add_to_playlist(&mut self, name: &str, all: bool) {
        if !self.playlists_ready() {
            return;
        }
        let paths: Vec<PathBuf> = if all {
            if self.results.len() > MAX_PLAYLIST_ADD {
                self.notice = Some(Notice::error(format!("Too many results to add (most is {})", fmt_int(MAX_PLAYLIST_ADD as u64))));
                return;
            }
            (0..self.results.len()).filter_map(|r| self.entry_path(r)).collect()
        } else if self.multi.len() > MAX_PLAYLIST_ADD {
            self.notice = Some(Notice::error(format!("Too many files to add (most is {})", fmt_int(MAX_PLAYLIST_ADD as u64))));
            return;
        } else if self.multi.len() > 1 {
            // [Liam] Several rows selected: all of them, not only the
            // current one.
            self.multi.rows().filter_map(|r| self.entry_path(r)).collect()
        } else {
            self.sel_path.iter().cloned().collect()
        };
        if paths.is_empty() {
            return;
        }
        let tried = paths.len();
        let added = self.edit_playlist(name, |l| l.add(paths));
        let name = self.pls.get(name).map_or(name.to_string(), |l| l.name.clone());
        let text = match (added, tried) {
            (0, 1) => format!("Already in {name}"),
            (0, _) => format!("All already in {name}"),
            (1, _) => format!("Added to {name}"),
            (a, _) => format!("Added {} to {name}", fmt_int(a as u64)),
        };
        self.notice = Some(Notice::info(&text));
    }

    /// Delete in a `pl:` search: take the selected rows out of their
    /// playlists (never the files off the disk). Ctrl+Z puts them back.
    fn remove_from_playlist(&mut self) {
        let (Some(row), Some(path)) = (self.sel_row, self.sel_path.clone()) else { return };
        if !self.playlists_ready() {
            return;
        }
        if self.multi.len() > MAX_PLAYLIST_ADD {
            self.notice = Some(Notice::error(format!("Too many rows to remove (most is {})", fmt_int(MAX_PLAYLIST_ADD as u64))));
            return;
        }
        // [Liam] Several rows selected: all of them, as Ctrl+P adds them.
        let several = self.multi.len() > 1;
        let (first, last, paths) = if several {
            let rows = || self.multi.rows();
            (rows().next().unwrap_or(row), rows().last().unwrap_or(row), rows().filter_map(|r| self.entry_path(r)).collect())
        } else {
            (row, row, vec![path])
        };
        let mut undo = Vec::new();
        for name in self.res_lists.clone() {
            if self.pls.get(&name).is_some_and(|l| l.holds_any(&paths)) {
                let gone = self.edit_playlist(&name, |l| l.remove_all(&paths));
                undo.extend(gone.into_iter().map(|(at, path)| Removed { list: name.clone(), at, path }));
            }
        }
        if undo.is_empty() {
            return;
        }
        let mut names: Vec<&str> = undo.iter().map(|u| u.list.as_str()).collect();
        names.dedup();
        let names = names.join(", ");
        let gone: std::collections::HashSet<&PathBuf> = undo.iter().map(|u| &u.path).collect();
        let text = match gone.len() {
            1 => format!("Removed from {names} · Ctrl+Z puts it back"),
            n => format!("Removed {} from {names} · Ctrl+Z puts them back", fmt_int(n as u64)),
        };
        self.notice = Some(Notice::info(&text));
        self.undo_later(PlUndo { moved: false, rows: undo });
        if let Some((load_gen, playing)) = self.player.current.as_ref().map(|c| (c.load_gen, c.path.clone()))
            && paths.contains(&playing)
        {
            let at = if several { self.multi.rows().find(|&r| self.entry_path(r).as_ref() == Some(&playing)).unwrap_or(row) } else { row };
            let next = (at + 1..self.results.len()).take(FOLLOWERS + paths.len()).filter_map(|r| self.entry_path(r)).filter(|p| !several || self.still_listed(p)).take(FOLLOWERS).collect();
            self.removed_playing = Some((load_gen, self.res_lists.clone(), next));
        }
        // A neighbour takes the selection, as it moves into the first row
        // that went. A second Delete can be here before the new results:
        // these still have the rows taken out since.
        self.multi.clear();
        let there = |r: usize| self.entry_path(r).filter(|p| self.still_listed(p)).map(|p| (r, p));
        let next = (last + 1..self.results.len()).find_map(there).map(|(r, p)| (r.saturating_sub(paths.len()), p));
        let (at, path) = next.or_else(|| (0..first).rev().find_map(there)).unzip();
        self.sel_row = if several { at } else { at.map(|_| row.min(self.results.len().saturating_sub(2))) };
        self.sel_path = path;
        self.wsel = None;
    }

    fn undo_later(&mut self, step: PlUndo) {
        self.pl_undo.push(step);
        if self.pl_undo.len() > 100 {
            self.pl_undo.remove(0);
        }
    }

    /// Ctrl+Z: put the last removed or moved rows back where they were.
    fn undo_remove(&mut self) {
        if !self.playlists_ready() {
            return;
        }
        // A playlist that is gone since has no order to go back to.
        let pls = &self.pls;
        self.pl_undo.retain(|s| !s.moved || s.rows.first().is_some_and(|u| pls.get(&u.list).is_some()));
        let Some(PlUndo { moved, rows: group }) = self.pl_undo.pop() else { return };
        let path = group.first().map(|u| u.path.clone());
        // Each playlist's rows are together, in the order they went.
        let mut group = group.into_iter().peekable();
        while let Some(u) = group.next() {
            let mut gone = vec![(u.at, u.path)];
            while let Some(v) = group.next_if(|v| v.list == u.list) {
                gone.push((v.at, v.path));
            }
            self.edit_playlist(&u.list, |l| if moved { l.move_back(gone) } else { l.put_back(gone) });
        }
        self.multi.clear();
        self.sel_path = path;
        self.landed = None;
        self.notice = Some(Notice::info("Put back"));
    }

    /// Alt+↑ / Alt+↓: swap the selected row with the one above / below it
    /// in their playlist.
    fn move_in_playlist(&mut self, up: bool) {
        if self.res_lists.is_empty() || !self.playlists_ready() {
            return;
        }
        if self.cfg.sort != SortKey::Playlist {
            (self.cfg.sort, self.cfg.ascending) = (SortKey::Playlist, true);
            self.notice = Some(Notice::info("Back in playlist order: Alt+↑ ↓ moves the file"));
            return;
        }
        let Some(row) = self.sel_row else { return };
        let other = if up { row.checked_sub(1) } else { Some(row + 1).filter(|&r| r < self.results.len()) };
        let (Some(other), Some(a)) = (other, self.sel_path.clone()) else { return };
        let Some(b) = self.entry_path(other) else { return };
        let lists = self.res_lists.clone();
        let target = lists.into_iter().find(|n| self.pls.get(n).is_some_and(|l| l.index_of(&a).is_some() && l.index_of(&b).is_some()));
        match target {
            Some(name) => {
                self.edit_playlist(&name, |l| {
                    if let (Some(i), Some(j)) = (l.index_of(&a), l.index_of(&b)) {
                        l.paths.swap(i, j);
                    }
                });
                self.multi.clear();
                self.sel_row = Some(other);
                self.scroll_to = Some(other);
            }
            None => self.notice = Some(Notice::info("Those two are in different playlists")),
        }
    }

    /// Open Ctrl+P's menu under the selected row (or the list's top).
    fn open_playlist_menu(&mut self, ctx: &egui::Context, all: bool) {
        if !self.playlists_ready() {
            return;
        }
        if all && self.results.is_empty() || !all && self.sel_path.is_none() {
            self.notice = Some(Notice::info(if all { "No results to add" } else { "Select a file first" }));
            return;
        }
        let list = self.list_rect.unwrap_or(egui::Rect::from_min_size(egui::pos2(40.0, 80.0), Vec2::ZERO));
        let at = match self.sel_rect.filter(|r| !all && list.contains(r.left_bottom() - Vec2::new(-1.0, 1.0))) {
            Some(r) => r.left_bottom() + Vec2::new(NAME_PAD, 0.0),
            None => list.left_top() + Vec2::new(NAME_PAD + GUTTER, 0.0),
        };
        let hot = self.res_lists.first().and_then(|n| self.pls.position(n)).unwrap_or(0);
        self.pl_menu = Some(PlMenu { all, hot, new_name: None, at, opened: ctx.cumulative_frame_nr() });
    }

    /// Keys while Ctrl+P's menu is open: ↑ ↓ move, Enter picks, Esc closes.
    fn playlist_menu_keys(&mut self, ctx: &egui::Context) {
        let Some(m) = self.pl_menu.as_mut() else { return };
        let n = self.pls.lists.len() + 1; // + "New…"
        let consume = |k: Key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, k));
        if consume(Key::Escape) {
            self.pl_menu = None;
            return;
        }
        if m.new_name.is_none() {
            if consume(Key::ArrowDown) {
                m.hot = (m.hot + 1) % n;
            }
            if consume(Key::ArrowUp) {
                m.hot = (m.hot + n - 1) % n;
            }
        }
        if consume(Key::Enter) {
            self.pick_playlist_item();
        }
        cancel_tab(ctx);
        // The search box still has the caret: nothing typed goes to it, not
        // even before the name box has taken over.
        if ctx.memory(|m| m.focused()) != Some(new_name_id()) {
            ctx.input_mut(|i| {
                i.events.retain(|e| {
                    !matches!(e, Event::Text(_) | Event::Paste(_) | Event::Cut | Event::Copy | Event::Ime(_) | Event::Key { pressed: true, .. })
                })
            });
        }
    }

    /// The menu's highlighted item: a playlist (add to it), "New…" (type a
    /// name), or the typed name (make it and add).
    fn pick_playlist_item(&mut self) {
        let Some(m) = self.pl_menu.as_mut() else { return };
        let all = m.all;
        let name = match &m.new_name {
            Some(typed) => {
                let name = crate::playlist::clean_name(typed);
                if name.is_empty() {
                    return;
                }
                name
            }
            None => match self.pls.lists.get(m.hot) {
                Some(l) => l.name.clone(),
                None => {
                    m.new_name = Some(String::new());
                    return;
                }
            },
        };
        self.pl_menu = None;
        self.add_to_playlist(&name, all);
    }

    fn playlist_menu(&mut self, ctx: &egui::Context) {
        let Some(m) = &self.pl_menu else { return };
        let p = self.pal();
        let (at, hot, opened) = (m.at, m.hot, m.opened);
        let title = if m.all { format!("Add {} to", fmt_int(self.results.len() as u64)) } else { "Add to".to_string() };
        let mut new_name = m.new_name.clone();
        let mut picked: Option<usize> = None;
        let font = light_font();
        let area = egui::Area::new(egui::Id::unique("playlist-menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(at)
            .show(ctx, |ui| {
                egui::Frame::menu(ui.style()).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    if new_name.is_some() {
                        // Room for the name box: the menu was sized to the
                        // names last frame, which cut its hint to "Na…".
                        ui.set_min_width(NEW_NAME_W);
                    }
                    ui.label(RichText::new(title).font(font.clone()).color(p.dim));
                    // Items like egui's menu buttons (padding 4 px across,
                    // 18 high), as wide as the longest name, so ↑ ↓ can
                    // highlight one without the pointer.
                    let pad = ui.spacing().button_padding.x;
                    let names = self.pls.lists.iter().map(|l| l.name.as_str()).chain(["New…"]);
                    let widest = names.map(|t| ui.painter().layout_no_wrap(t.to_owned(), font.clone(), p.text).size().x).fold(0.0, f32::max);
                    let w = (widest + 2.0 * pad).max(ui.min_rect().width());
                    let item = |ui: &mut egui::Ui, text: &str, is_hot: bool| {
                        let (r, resp) = ui.allocate_exact_size(Vec2::new(w, ui.spacing().interact_size.y), Sense::click());
                        if is_hot || resp.hovered() {
                            ui.painter().rect_filled(r, 1.0, p.hover);
                        }
                        ui.painter().text(r.left_center() + Vec2::new(pad, 0.0), egui::Align2::LEFT_CENTER, text, font.clone(), p.text);
                        resp.clicked()
                    };
                    for (i, l) in self.pls.lists.iter().enumerate() {
                        if item(ui, &l.name, new_name.is_none() && i == hot) {
                            picked = Some(i);
                        }
                    }
                    let n = self.pls.lists.len();
                    match &mut new_name {
                        None => {
                            if item(ui, "New…", hot == n) {
                                picked = Some(n);
                            }
                        }
                        Some(text) => {
                            let id = new_name_id();
                            // As small as the names round it. (egui draws a
                            // hint without a font of its own in the body's.)
                            ui.add(
                                egui::TextEdit::singleline(text)
                                    .id(id)
                                    .hint_text(RichText::new("Name, then Enter").font(font.clone()))
                                    .font(font.clone())
                                    .frame(
                                        egui::Frame::new()
                                            .fill(p.status_bg)
                                            .stroke(Stroke::new(1.0, p.sel_border))
                                            .corner_radius(1)
                                            .inner_margin(egui::Margin::symmetric(4, 1)),
                                    )
                                    .desired_width(NEW_NAME_W),
                            );
                            ui.memory_mut(|mem| mem.request_focus(id));
                        }
                    }
                });
            });
        if let Some(m) = self.pl_menu.as_mut() {
            m.new_name = new_name;
            if let Some(i) = picked {
                m.hot = i;
            }
        }
        if picked.is_some() {
            self.pick_playlist_item();
        }
        let rect = area.response.rect;
        let outside = ctx.input(|i| i.pointer.any_pressed() && i.pointer.press_origin().is_some_and(|o| !rect.contains(o)));
        if outside && ctx.cumulative_frame_nr() != opened {
            self.pl_menu = None;
        }
    }

    /// Ctrl+P / Ctrl+Shift+P, and in a `pl:` search Delete, Ctrl+Z and
    /// Alt+↑ ↓. Tab after `pl:` fills in playlist names.
    fn playlist_keys(&mut self, ctx: &egui::Context, search_id: egui::Id) {
        let consume_m = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_key(m, k));
        if consume_m(Modifiers::COMMAND | Modifiers::SHIFT, Key::P) {
            self.open_playlist_menu(ctx, true);
        } else if consume_m(Modifiers::COMMAND, Key::P) {
            self.open_playlist_menu(ctx, false);
        }
        if self.lift.is_some() && consume_m(Modifiers::NONE, Key::Escape) {
            self.lift = None;
        }
        if !self.res_lists.is_empty() && self.sel_row.is_some() {
            if consume_m(Modifiers::ALT, Key::ArrowUp) {
                self.move_in_playlist(true);
            }
            if consume_m(Modifiers::ALT, Key::ArrowDown) {
                self.move_in_playlist(false);
            }
        }
        if self.list_focus {
            if !self.res_lists.is_empty() && consume_m(Modifiers::NONE, Key::Delete) {
                self.remove_from_playlist();
            }
            if !self.pl_undo.is_empty() && consume_m(Modifiers::COMMAND, Key::Z) {
                self.undo_remove();
            }
        } else if let Some(done) = complete_playlists(&self.query, &self.pls)
            && cancel_tab(ctx)
        {
            match done {
                Ok(q) => {
                    self.query = q;
                    caret_to_end(ctx, search_id, &self.query);
                }
                Err(e) => self.notice = Some(Notice::info(&e)),
            }
        }
    }

    // ------------------------------------------------------------ keyboard

    fn handle_keys(&mut self, ctx: &egui::Context, search_id: egui::Id) {
        self.playlist_keys(ctx, search_id);
        let n = self.results.len();
        let cur = self.sel_row;
        let mut nav: Option<usize> = None;
        let page = self.page_rows.max(1);
        let list_focus = self.list_focus;
        let consume = |k: Key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, k));
        let consume_m = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_key(m, k));

        if n > 0 {
            // Ctrl+↑: top of the list. Ctrl+↓: next file with a different name.
            if consume_m(Modifiers::COMMAND, Key::ArrowUp) {
                nav = Some(0);
            }
            if consume_m(Modifiers::COMMAND, Key::ArrowDown) {
                nav = Some(match (cur, &self.res_index) {
                    (Some(r), Some(ix)) if r < n => {
                        let results = &self.results;
                        next_different(n, r, |i| ix.name_lower(results[i] as usize))
                    }
                    _ => 0,
                });
            }
            // Shift+↑ ↓ extends the selection. First: egui's plain-key match
            // also accepts Shift held down.
            let extend = if consume_m(Modifiers::SHIFT, Key::ArrowDown) {
                Some(cur.map_or(0, |r| (r + 1).min(n - 1)))
            } else if consume_m(Modifiers::SHIFT, Key::ArrowUp) {
                Some(cur.map_or(0, |r| r.saturating_sub(1)))
            } else {
                None
            };
            if let Some(r) = extend {
                self.list_focus = true;
                self.extend_to(r, true);
            }
            // Ctrl+A: every result; in the search box it selects the text.
            if list_focus && consume_m(Modifiers::COMMAND, Key::A) {
                if self.sel_row.is_none() {
                    self.select(0, false, false);
                }
                self.multi.all(n);
            }
            if consume(Key::ArrowDown) {
                nav = Some(cur.map_or(0, |r| (r + 1).min(n - 1)));
            }
            if consume(Key::ArrowUp) {
                nav = Some(cur.map_or(0, |r| r.saturating_sub(1)));
            }
            if consume(Key::PageDown) {
                nav = Some(cur.map_or(0, |r| (r + page).min(n - 1)));
            }
            if consume(Key::PageUp) {
                nav = Some(cur.map_or(0, |r| r.saturating_sub(page)));
            }
            if consume_m(Modifiers::COMMAND, Key::Home) || (list_focus && consume(Key::Home)) {
                nav = Some(0);
            }
            if consume_m(Modifiers::COMMAND, Key::End) || (list_focus && consume(Key::End)) {
                nav = Some(n - 1);
            }
        }
        if let Some(r) = nav {
            self.list_focus = true;
            self.select(r, true, true);
        }

        // Ctrl+←: back to the start of the selected file, from the list or
        // the search box (where it would otherwise jump a word). If paused,
        // it stays paused there.
        if consume_m(Modifiers::COMMAND, Key::ArrowLeft) && self.sel_path.is_some() {
            let on_selected = self.player.current.as_ref().map(|c| &c.path) == self.sel_path.as_ref();
            if on_selected && matches!(self.player.state(), State::Playing | State::Paused) {
                self.player.seek(0.0);
            } else {
                self.play_selected(0.0);
            }
        }

        if consume(Key::Enter) {
            if self.sel_row.is_none() && n > 0 {
                self.select(0, true, false);
            }
            self.list_focus = true;
            self.play_selected_or_range();
        }

        if self.list_focus {
            // Space toggles playback; it must not reach the search box.
            let space = ctx.input_mut(|i| {
                let had = i.events.iter().any(|e| matches!(e, Event::Text(t) if t == " "));
                i.events.retain(|e| !matches!(e, Event::Text(t) if t == " "));
                i.consume_key(Modifiers::NONE, Key::Space) || had
            });
            if space {
                let other = self.player.current.as_ref().map(|c| &c.path) != self.sel_path.as_ref();
                if other || matches!(self.player.state(), State::Idle | State::Ended) {
                    self.play_selected_or_range();
                } else {
                    self.player.toggle_pause();
                }
            }
            if let Some(d) = consume_seek(ctx) {
                let on_selected = self.player.current.as_ref().map(|c| &c.path) == self.sel_path.as_ref();
                if on_selected {
                    let pos = self.player.position();
                    self.player.seek(pos + d);
                } else {
                    // Stopped (Esc) or another file is playing: start the
                    // selected file, the one the waveform shows, at the step.
                    self.play_selected(d.max(0.0));
                }
            }
            // Ctrl+C copies the selected files' full paths.
            let copy = ctx.input_mut(|i| {
                let had = i.events.iter().any(|e| matches!(e, Event::Copy));
                i.events.retain(|e| !matches!(e, Event::Copy));
                had
            });
            if copy {
                self.copy_selection(ctx);
            }
            // Typing goes back to the search box.
            let typing = ctx.input(|i| {
                i.events.iter().any(|e| {
                    matches!(e, Event::Text(_) | Event::Paste(_))
                        || matches!(e, Event::Key { key: Key::Backspace | Key::Delete, pressed: true, .. })
                })
            });
            if typing {
                self.list_focus = false;
            }
        }

        // An open menu closes itself, when it sees the key; leaving a dialog's
        // text box is all it does there.
        if !egui::Popup::is_any_open(ctx) && consume(Key::Escape) && !self.other_text {
            if self.show_help {
                self.show_help = false;
            } else if self.player.state() == State::Playing || self.player.state() == State::Paused {
                self.player.stop();
            } else if self.wsel.is_some() {
                self.wsel = None;
            } else {
                self.list_focus = false;
            }
        }
        // Ctrl+1 … Ctrl+0: a bookmarked folder in the search box, caret at
        // the end to narrow it down.
        for (k, key) in BOOKMARK_KEYS {
            if consume_m(Modifiers::COMMAND, key) {
                match self.cfg.bookmarks.iter().find(|m| m.key == Some(k)) {
                    Some(m) => {
                        self.query = bookmark_query(&m.path);
                        self.list_focus = false;
                        caret_to_end(ctx, search_id, &self.query);
                    }
                    None => self.notice = Some(Notice::info(&format!("No bookmark on Ctrl+{} (File › Bookmarks)", key_label(k)))),
                }
            }
        }
        if consume_m(Modifiers::COMMAND | Modifiers::SHIFT, Key::E) {
            self.toggle_artwork();
        } else if consume_m(Modifiers::COMMAND, Key::E) {
            self.toggle_spectrum();
        }
        if consume_m(Modifiers::COMMAND, Key::F) || consume(Key::F3) || consume_m(Modifiers::COMMAND, Key::L) {
            self.list_focus = false;
            select_all(ctx, search_id, &self.query);
        }
        if cancel_tab(ctx) {
            self.list_focus = !self.list_focus;
            if self.list_focus && self.sel_row.is_none() && n > 0 {
                self.select(0, true, true);
            }
        }
    }

    // ------------------------------------------------------------------ ui

    fn menu(&mut self, ui: &mut egui::Ui) {
        egui::MenuBar::new().style(menu_style).config(egui::containers::menu::MenuConfig::new().style(menu_style)).ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                if ui.button("Folders…").clicked() {
                    self.show_folders = true;
                    ui.close();
                }
                if ui.button("Bookmarks…").clicked() {
                    self.show_bookmarks = true;
                    ui.close();
                }
                if ui.button("Playlists…").clicked() {
                    self.show_playlists = true;
                    self.reload_playlists();
                    ui.close();
                }
                if ui.button("Export for Phone…").clicked() {
                    self.export.show();
                    self.reload_playlists();
                    ui.close();
                }
                if ui.button("Phone Sync…").clicked() {
                    self.sync.show();
                    self.reload_playlists();
                    ui.close();
                }
                if ui.button("Rebuild Index").clicked() {
                    self.indexer.rescan();
                    ui.close();
                }
                ui.separator();
                if ui.button("Exit").clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button("Search", |ui| {
                ui.checkbox(&mut self.cfg.opts.match_case, "Match Case");
                ui.checkbox(&mut self.cfg.opts.match_path, "Match Path");
                ui.checkbox(&mut self.cfg.opts.regex, "Enable Regex");
            });
            ui.menu_button("Playback", |ui| {
                ui.checkbox(&mut self.cfg.autoplay, "Autoplay on Select")
                    .on_hover_text("Play a file as soon as it's selected. Off: Enter, Space or double-click plays.");
                ui.checkbox(&mut self.cfg.autoplay_next, "Autoplay Next")
                    .on_hover_text("When a file plays to its end, play the next one in the list. Loop wins.");
                ui.checkbox(&mut self.cfg.shuffle_playlist, "Shuffle Playlist")
                    .on_hover_text("In a playlist (a pl: search): when a file ends, play another at random, each file once. The list keeps its order.");
                ui.checkbox(&mut self.cfg.loop_playlist, "Loop Playlist")
                    .on_hover_text("In a playlist (a pl: search): after the last file, go on from the first.");
                ui.separator();
                if ui.checkbox(&mut self.cfg.looping, "Loop").on_hover_text("Repeat the file, or the waveform selection.").changed() {
                    self.player.set_loop(self.cfg.looping);
                }
                if ui
                    .checkbox(&mut self.cfg.loop_xfade, "Crossfade Loop")
                    .on_hover_text("Blend each loop's end into its start over 10 ms. Off: the loop repeats sample-exact.")
                    .changed()
                {
                    self.player.set_loop_crossfade(self.cfg.loop_xfade);
                }
                ui.separator();
                ui.menu_button("Output", |ui| self.output_menu(ui));
            });
            ui.menu_button("View", |ui| {
                if ui.checkbox(&mut self.cfg.dark, "Dark").clicked() {
                    ui.close();
                }
                let dark = self.cfg.dark;
                if ui
                    .add_enabled(dark, egui::Checkbox::new(&mut self.cfg.classic_dark, "Classic Dark"))
                    .on_hover_text("The earlier dark colours: one grey for the list, search box and waveform.")
                    .clicked()
                {
                    ui.close();
                }
                let (mut spectrum, mut artwork) = (self.cfg.spectrum, self.cfg.artwork);
                if ui
                    .checkbox(&mut spectrum, "Spectrum")
                    .on_hover_text("A spectrum analyser above the waveform, of what's playing. Ctrl+E.")
                    .clicked()
                {
                    self.toggle_spectrum();
                    ui.close();
                }
                if ui.checkbox(&mut artwork, "Album Artwork").on_hover_text("Ctrl+Shift+E").clicked() {
                    self.toggle_artwork();
                    ui.close();
                }
            });
            let help = ui.menu_button("Help", |ui| {
                if ui.button("Search Syntax").clicked() {
                    self.show_help = true;
                    self.help_opened = ui.ctx().cumulative_frame_nr();
                    ui.close();
                }
                if ui.button("Reset Folders to Defaults").clicked() {
                    self.cfg.roots = default_roots();
                    self.cfg.roots_off.clear();
                    self.indexer.set_roots(self.cfg.active_roots(), self.cfg.roots_off.clone());
                    ui.close();
                }
            });
            self.help_anchor = help.response.rect.left_bottom();
        });
    }

    /// Playback › Output: the system default (followed when it changes), or
    /// one device to stay on.
    fn output_menu(&mut self, ui: &mut egui::Ui) {
        // Listing devices asks the OS (about a millisecond): once each time
        // the submenu opens, never per frame.
        let frame = ui.ctx().cumulative_frame_nr();
        if self.out_devices_frame + 1 < frame {
            self.out_devices = crate::player::output_devices();
            // The chosen device was missing and is back: return to it.
            if self.player.on_fallback
                && let Some(d) = &self.cfg.output_device
                && self.out_devices.iter().any(|o| o.id == d.id)
            {
                self.player.set_device(Some(d.id.clone()));
            }
        }
        self.out_devices_frame = frame;
        let chosen = self.cfg.output_device.clone();
        let mut pick = None;
        let default = if cfg!(windows) { "Windows Default" } else { "System Default" };
        if ui.radio(chosen.is_none(), default).on_hover_text("Follows the default playback device, also when it changes.").clicked() {
            pick = Some(None);
        }
        ui.separator();
        for d in &self.out_devices {
            if ui.radio(chosen.as_ref().is_some_and(|c| c.id == d.id), &d.name).clicked() {
                pick = Some(Some(d.clone()));
            }
        }
        if let Some(c) = &chosen
            && !self.out_devices.iter().any(|o| o.id == c.id)
        {
            ui.radio(true, format!("{} (not connected)", c.name))
                .on_hover_text("Playing through the default device until this one is back.");
        }
        if let Some(d) = pick {
            self.player.set_device(d.as_ref().map(|d| d.id.clone()));
            self.notice = match (&self.player.device_error, &d) {
                (Some(e), _) => Some(Notice::error(e.clone())),
                (None, Some(d)) if self.player.on_fallback => Some(Notice::error(format!("{} won't open: playing through the default device", d.name))),
                (None, Some(d)) => Some(Notice::info(&format!("Output: {}", d.name))),
                (None, None) => Some(Notice::info(&format!("Output: {default}"))),
            };
            self.cfg.output_device = d;
            ui.close();
        }
    }

    fn header_cell(&mut self, ui: &mut egui::Ui, title: &str, key: Option<SortKey>, right: bool, pad: f32) {
        let p = self.pal();
        let font = FontId::proportional(SUB_FONT);
        let active = key.is_some() && key == Some(self.cfg.sort);
        let layout = if right { Layout::right_to_left(Align::Center) } else { Layout::left_to_right(Align::Center) };
        ui.shrink_clip_rect(ui.max_rect());
        // A child that takes no room in the cell: see the columns in `table`.
        let mut cell = ui.new_child(egui::UiBuilder::new().max_rect(ui.max_rect()).layout(layout));
        let resp = {
            let ui = &mut cell;
            {
                ui.add_space(pad); // same as the column's rows, so text lines up
                // [Liam 2026-12-27] Grey, but blue where the list is sorted.
                ui.add(
                    egui::Label::new(RichText::new(title).font(font.clone()).color(if active { p.header_text } else { p.dim }))
                        .selectable(false)
                        .truncate(),
                )
            }
        };
        if key == Some(SortKey::Name) {
            self.name_head_x = Some(resp.rect.left());
        }
        let full = ui.interact(ui.max_rect(), ui.scope_id().with(title), Sense::click());
        let gap = ui.spacing().item_spacing.x * 0.5;
        self.header_rects.push(ui.max_rect().expand2(Vec2::new(gap, 0.0)));
        if active {
            // Sort chevron centred along the top edge, like native list views.
            let r = ui.max_rect();
            let (cx, y) = (r.center().x, r.top() + 3.0);
            let (dy, w) = (3.0, 4.0);
            let pts = if self.cfg.ascending {
                [egui::pos2(cx - w, y + dy), egui::pos2(cx, y), egui::pos2(cx + w, y + dy)]
            } else {
                [egui::pos2(cx - w, y), egui::pos2(cx, y + dy), egui::pos2(cx + w, y)]
            };
            ui.painter().add(egui::Shape::line(pts.to_vec(), Stroke::new(1.0, p.dim)));
        }
        if let Some(k) = key
            && (full.clicked() || resp.clicked())
        {
            if self.cfg.sort == k {
                self.cfg.ascending = !self.cfg.ascending;
            } else {
                self.cfg.sort = k;
                self.cfg.ascending = matches!(k, SortKey::Name | SortKey::Path);
            }
        }
        if ui.is_sizing_pass() {
            natural_width(ui, LayoutJob::simple_singleline(title.into(), font, p.dim), pad);
        }
    }

    fn name_job(&self, name: &str, color: Color32, fonts: &NameFonts) -> LayoutJob {
        let mut marks = vec![false; name.len()];
        let lower = name.to_ascii_lowercase();
        for h in &self.highlights {
            if h.is_empty() || !h.is_ascii() {
                continue;
            }
            let mut from = 0;
            while let Some(i) = lower[from..].find(h.as_str()) {
                let s = from + i;
                marks[s..s + h.len()].iter_mut().for_each(|m| *m = true);
                from = s + h.len().max(1);
            }
        }
        let mut job = LayoutJob::default();
        let mut add = |from: usize, to: usize, font: &FontId| {
            // Centred: fonts whose lines differ in height share a baseline
            // (`fonts::Face`).
            job.append(&name[from..to], 0.0, TextFormat { font_id: font.clone(), color, valign: Align::Center, ..Default::default() });
        };
        // Some names start with spaces (" (Freeze) ….wav"); showing them
        // would indent those rows. Search still sees the real name.
        let start = name.len() - name.trim_start().len();
        let mut part: Option<(usize, &FontId)> = None;
        for (i, c) in name[start..].char_indices().map(|(i, c)| (start + i, c)) {
            if part.is_some() && matches!(c, '\u{300}'..='\u{36F}') {
                continue; // an accent: it's drawn on the letter before it
            }
            let font = fonts.of(c, marks[i]);
            if let Some((from, last)) = part.filter(|(_, last)| *last != font) {
                add(from, i, last);
                part = None;
            }
            part = part.or(Some((i, font)));
        }
        if let Some((from, last)) = part {
            add(from, name.len(), last);
        }
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        job
    }

    fn table(&mut self, ui: &mut egui::Ui) {
        let p = self.pal();
        let Some(ix) = self.res_index.clone() else {
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new("Indexing…").color(p.dim));
            });
            return;
        };
        let carried = self.lift.is_some();
        self.carry_rows(ui);
        let carried = carried || self.lift.is_some();
        let results = self.results.clone();
        let fonts = NameFonts::new();
        let mut clicked: Option<(usize, bool)> = None;
        let mut dragged: Option<usize> = None;
        let mut reveal: Option<PathBuf> = None;
        let mut copy_dir: Option<String> = None;
        let mut copy_row: Option<usize> = None;
        let (ctrl, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
        // Whole-row scrolling: the top row is always a full row lined up
        // under the headings. Wheel, keyboard and our own scroll bar move by
        // rows; anything else (resizing the window) is floored to a row next
        // frame. One blank spacer row after the last lets the last real row
        // sit fully in view with the top still on a row boundary.
        let total_rows = results.len() + 1;
        // The spectrum analyser or the artwork covers the bottom of the list
        // (`section_ui`): the rows end where it starts, so each can be
        // scrolled into view.
        let area = ui.available_rect_before_wrap();
        let room = Vec2::new(area.width(), area.height() - HEAD_H);
        let above = self.has_section().then(|| spectrum::rows_above(room, ROW_H, self.cfg.spectrum_h)).flatten().map(|rows| rows as f32 * ROW_H);
        let view_h = above.or(self.list_rect.map(|r| r.height())).unwrap_or(0.0);
        let mut top =
            list_top_row(self.list_offset, view_h, total_rows, std::mem::take(&mut self.list_wheel_rows), self.scroll_to.take());
        let (view_rows, max_top) = list_geom(view_h, total_rows);
        self.page_rows = view_rows;

        // Our scroll bar fills the last LIST_BAR_WIDTH points of the
        // window. egui's own is hidden: it can't be outlined, and ours moves
        // in whole rows by construction.
        let ppp = ui.ctx().pixels_per_point();
        // [Liam 2026-12-27] No line at either side of the list: its own grey
        // begins in the pixel column of the search box's left line and ends
        // in that of its right one.
        let list_left = (((area.left() + GUTTER) * ppp).round() - 1.0) / ppp;
        let border_x = list_border_x(area.right());
        let bar_left = ((border_x * ppp).round() + 1.0) / ppp;
        // A selected row's ground ends half a column gap past its last cell,
        // so the table stops that much short of the bar.
        let table_rect = egui::Rect::from_min_max(area.min, egui::pos2(bar_left - ui.spacing().item_spacing.x * 0.5, area.bottom()));
        // Down to the section over the list, or to the waveform.
        let track = self.list_rect.map(|b| {
            egui::Rect::from_min_max(egui::pos2(bar_left, b.top()), egui::pos2(area.right(), above.map_or(area.bottom(), |h| b.top() + h)))
        });
        let mut bar_hovered = false;
        if let Some(track) = track {
            let resp = ui.interact(track, ui.scope_id().with("list-scrollbar"), Sense::click_and_drag());
            let (hy, len) = bar_handle(track.top(), track.height(), top, max_top, view_rows, total_rows);
            bar_hovered = resp.hovered() || resp.is_pointer_button_down_on();
            if resp.is_pointer_button_down_on() && max_top > 0 {
                // Grab the handle where it was pressed; a press on the track
                // grabs its middle, so the handle jumps under the pointer.
                let grab = *self.bar_grab.get_or_insert_with(|| {
                    let y = ui.input(|i| i.pointer.press_origin()).map_or(hy + len * 0.5, |o| o.y);
                    if (hy..=hy + len).contains(&y) { y - hy } else { len * 0.5 }
                });
                if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
                    top = bar_top_at(pos.y - grab, track.top(), track.height(), len, max_top);
                }
            } else {
                self.bar_grab = None;
            }
        }
        let mut tui = ui.new_child(egui::UiBuilder::new().max_rect(table_rect).layout(*ui.layout()));
        // egui_extras fills a selected row with this, between the cells too.
        let sel_fill = if self.list_focus { p.sel } else { p.sel_inactive };
        tui.visuals_mut().selection.bg_fill = sel_fill;
        // egui_extras draws its column resize lines unsnapped (a soft 2 px
        // blur at 150 %) and a pixel off the heading outlines. Hide them and
        // draw our own below, on the heading dividers.
        let w = &mut tui.visuals_mut().widgets;
        (w.noninteractive.bg_stroke, w.hovered.bg_stroke, w.active.bg_stroke) = (Stroke::NONE, Stroke::NONE, Stroke::NONE);
        // The table keeps room for its (hidden) scroll bar on the right;
        // ours is outside the table, so it needs none.
        let sc = &mut tui.spacing_mut().scroll;
        (sc.bar_width, sc.bar_inner_margin, sc.bar_outer_margin) = (0.0, 0.0, 0.0);

        let mut tb = TableBuilder::new(&mut tui)
            .id_salt("results")
            .striped(false)
            .resizable(true)
            .sense(Sense::click_and_drag())
            .drag_to_scroll(egui::containers::scroll_area::DragScroll::Never)
            .cell_layout(Layout::left_to_right(Align::Center))
            .column(Column::initial(320.0).at_least(60.0))
            .column(Column::initial(420.0).at_least(60.0))
            .column(Column::initial(84.0).at_least(40.0))
            .column(Column::initial(90.0).at_least(40.0))
            .column(Column::remainder().at_least(60.0))
            .animate_scrolling(false)
            .min_scrolled_height(0.0)
            .max_scroll_height(above.unwrap_or(f32::INFINITY))
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
        // The columns aren't `clip(true)`: egui_extras then copies the whole
        // egui style for every cell. `cell_text` and `header_cell` clip
        // instead, and take up no room, so that no column is held open by
        // its text.
        if self.list_rect.is_some() {
            tb = tb.vertical_scroll_offset(top as f32 * ROW_H);
        }
        self.hold_rows(ui, top);
        let sel_row = self.sel_row;
        // Out of `self` while the rows are drawn (the headings borrow it).
        let multi = std::mem::take(&mut self.multi);
        let playing_path = self
            .player
            .current
            .as_ref()
            .filter(|_| matches!(self.player.state(), State::Playing | State::Paused) && !self.player.loading())
            .map(|c| c.path.clone());
        let playing_name = playing_path.as_deref().and_then(|p| p.file_name()).and_then(|n| n.to_str());
        let infos = self.infos.clone();
        // The top of the playing row, and the first row drawn with its top:
        // the scroll area puts them on whole pixels.
        let mut marker: Option<f32> = None;
        let mut first: Option<(usize, f32)> = None;
        let mut sel_rect: Option<egui::Rect> = None;
        let mut sel_ys: Vec<egui::Rangef> = Vec::new();
        // The row under the pointer in the last frame: egui_extras lights it.
        let lit = self.lit_row.take().filter(|_| !carried);
        let mut lit_row: Option<usize> = None;
        self.header_rects.clear();
        let out = tb.header(HEAD_H, |mut h| {
            h.col(|ui| self.header_cell(ui, "Name", Some(SortKey::Name), false, NAME_PAD));
            h.col(|ui| self.header_cell(ui, "Path", Some(SortKey::Path), false, CELL_PAD));
            h.col(|ui| self.header_cell(ui, "Length", None, true, CELL_PAD));
            h.col(|ui| self.header_cell(ui, "Size", Some(SortKey::Size), true, CELL_PAD));
            h.col(|ui| self.header_cell(ui, "Date Modified", Some(SortKey::Modified), false, CELL_PAD));
        })
        .body(|body| {
            body.rows(ROW_H, total_rows, |mut row| {
                let at = row.index();
                if at >= results.len() {
                    return blank_row(row);
                }
                let r = self.lift.as_ref().map_or(at, |l| l.row_at(at));
                let slide = self.lift.as_ref().and_then(|l| l.slide(at));
                let id = results[r] as usize;
                let selected = sel_row == Some(r) || multi.contains(r);
                row.set_selected(selected);
                if carried {
                    row.set_hovered(false); // egui lights the row the drag began on
                }
                let name = ix.name(id);
                let path = ix.full_path(id);
                let is_playing = playing_name.is_some_and(|n| n == name) && playing_path.as_ref() == Some(&path);
                let ground = if selected { sel_fill } else if lit == Some(at) { p.hover } else { p.list_bg };
                let sub = |text: String| {
                    LayoutJob::simple_singleline(text, FontId::proportional(SUB_FONT), if selected { p.sel_dim } else { p.dim })
                };
                let (_, name_cell) = row.col(|ui| {
                    first.get_or_insert((at, ui.max_rect().top()));
                    if sel_row == Some(r) {
                        sel_rect = Some(ui.max_rect());
                    }
                    if selected {
                        sel_ys.push(ui.max_rect().y_range());
                    }
                    if is_playing {
                        // Painted after the table, on the gutter: it never
                        // pushes the name sideways.
                        marker = Some(ui.max_rect().top() + slide.map_or(0.0, |s| s.dy));
                    }
                    cell_text(ui, self.name_job(name, p.text, &fonts), NAME_PAD, false, ground, selected, slide);
                });
                // The cell, not the room its contents took: that's none.
                let (_, path_cell) = row.col(|ui| cell_text(ui, sub(ix.dir_str(id).into()), CELL_PAD, false, ground, selected, slide));
                let path_cell = path_cell.rect;
                row.col(|ui| {
                    let len = match infos.get(&path, (ix.size[id], ix.mtime[id])) {
                        Some(Some(Info { duration: Some(d), .. })) => fmt_len(d),
                        _ => String::new(),
                    };
                    cell_text(ui, sub(len), CELL_PAD, true, ground, selected, slide);
                });
                row.col(|ui| cell_text(ui, sub(fmt_size(ix.size[id])), CELL_PAD, true, ground, selected, slide));
                row.col(|ui| cell_text(ui, sub(fmt_date(ix.mtime[id])), CELL_PAD, false, ground, selected, slide));
                let resp = row.response();
                if resp.hovered() {
                    lit_row = Some(at);
                }
                // Ctrl+click on the Path cell opens the folder; anywhere
                // else in the row it adds the row to the selection or takes
                // it out.
                let on_path = |pos: Option<egui::Pos2>| ctrl && pos.is_some_and(|p| path_cell.contains(p));
                if on_path(resp.hover_pos()) {
                    resp.ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                // Right-click on the Path cell copies the folder path shown,
                // on the Name cell the file's path.
                if resp.secondary_clicked()
                    && let Some(pos) = resp.interact_pointer_pos()
                {
                    if path_cell.contains(pos) {
                        copy_dir = Some(ix.dir_str(id).to_string());
                    } else if name_cell.rect.contains(pos) {
                        copy_row = Some(r);
                    }
                }
                if resp.clicked() && on_path(resp.interact_pointer_pos()) {
                    reveal = Some(path.clone());
                } else if resp.clicked() {
                    clicked = Some((r, false));
                }
                // With Ctrl or Shift held each click counts by itself.
                if resp.double_clicked() && (!(ctrl || shift) || on_path(resp.interact_pointer_pos())) {
                    clicked = Some((r, true));
                }
                if resp.drag_started_by(egui::PointerButton::Primary) {
                    dragged = Some(r);
                }
            });
        });
        self.multi = multi;
        self.lit_row = lit_row;
        self.list_offset = out.state.clamped_offset().y;
        // The scroll bar goes by the last frame's height unless the section
        // over the list sets it: once more if that has changed.
        if self.list_rect.is_none_or(|r| (r.height() - out.inner_rect.height()).abs() > 0.5) {
            ui.ctx().request_repaint();
        }
        self.list_rect = Some(out.inner_rect);
        self.sel_rect = sel_rect;
        if !on_row_grid(self.list_offset) {
            ui.ctx().request_repaint(); // snap to a whole row next frame
        }
        if let Some(track) = track {
            // Light grey handle with a pencil-thin blue outline.
            let painter = ui.painter();
            painter.rect_filled(track, 0.0, p.scroll_track);
            // [Liam] Beside the headings the scroll column is the frame's
            // grey too, with no line under it: the handle stops there.
            if let Some(head) = self.header_rects.first() {
                let beside = egui::Rect::from_x_y_ranges(track.x_range(), head.top()..=track.top());
                painter.rect_filled(beside, 0.0, p.scroll_track);
            }
            if max_top > 0 {
                let (hy, len) = bar_handle(track.top(), track.height(), top, max_top, view_rows, total_rows);
                let handle = egui::Rect::from_x_y_ranges(track.x_range(), hy..=hy + len).shrink(0.5);
                let fill = if bar_hovered { p.scroll_handle_hover } else { p.scroll_handle };
                // [Liam] Red while it rests against either end.
                let edge = if top == 0 || top >= max_top { p.scroll_end } else { p.header_text };
                painter.rect(handle, 1.0, fill, Stroke::new(1.0, edge), egui::StrokeKind::Inside);
            }
        }
        let painter = ui.painter();
        let px = |v: f32| ((v * ppp).round() + 0.5) / ppp; // centre of a physical pixel
        // The gutter: the frame's grey from the headings down, the ▶ and a
        // playlist's row numbers on it.
        if let (Some(head), Some(list)) = (self.header_rects.first(), self.list_rect) {
            painter.rect_filled(egui::Rect::from_min_max(egui::pos2(area.left(), head.top()), egui::pos2(list_left, area.bottom())), 0.0, p.frame_bg);
            let marker = marker.filter(|top| list.y_range().contains(top + ROW_H * 0.5));
            if let Some(top) = marker {
                let mark = painter.layout_no_wrap("▶".into(), FontId::proportional(9.0), p.accent);
                painter.galley(egui::pos2(area.left() + 2.0, beside_line(ui, top, &mark)), mark, p.accent);
            }
            let first = first.unwrap_or((top, list.top()));
            self.places(ui, egui::Rangef::new(area.left(), area.left() + GUTTER), first, marker);
            self.flash_landed(ui, egui::Rangef::new(list_left, bar_left), first);
        }
        let painter = ui.painter();
        // The headings' two lines, over the list alone: none runs across the
        // gutter or beside the scroll bar. Drawn here, outside the header
        // cells, because each cell clips to its own rect.
        let line = Stroke::new(1.0 / ppp, p.header_border);
        if let Some(head) = self.header_rects.first() {
            for y in [head.top(), head.bottom() - 1.0] {
                painter.hline(list_left..=bar_left, px(y), line);
            }
        }
        // [Liam] While the list hasn't the keyboard, a selected row is grey
        // with a blue tab on each divider: three pixels either side of it.
        if let (false, Some(list)) = (self.list_focus, self.list_rect) {
            let n = self.header_rects.len().saturating_sub(1);
            for y in &sel_ys {
                let y = y.intersection(list.y_range());
                for r in self.header_rects.iter().take(n).filter(|_| y.span() > 0.0) {
                    let x = px(r.right());
                    painter.rect_filled(egui::Rect::from_x_y_ranges(x - 3.5 / ppp..=x + 3.5 / ppp, y), 0.0, p.sel);
                }
            }
        }
        // The dividers between the columns, from the headings' top line down,
        // always black: hovering or dragging one only changes the cursor.
        // None after the last column.
        if let Some((_, others)) = self.header_rects.split_last() {
            for r in others {
                painter.vline(px(r.right()), (r.top() * ppp).round() / ppp..=area.bottom(), line);
            }
        }

        if let Some(r) = dragged {
            self.drag_row(ui.ctx(), r);
        }

        if let Some(dir) = copy_dir {
            ui.ctx().copy_text(dir);
            self.notice = Some(Notice::info("Folder path copied"));
        }
        if let Some(r) = copy_row {
            if self.multi.contains(r) {
                self.copy_selection(ui.ctx());
            } else if let Some(path) = self.entry_path(r) {
                self.copy_path(ui.ctx(), path);
            }
        }
        if let Some(path) = reveal
            && let Err(e) = reveal_in_explorer(&path)
        {
            self.notice = Some(Notice::error(format!("Couldn't open the folder: {e}")));
        }

        if let Some((r, dbl)) = clicked {
            self.list_focus = true;
            if dbl {
                self.select(r, false, false);
                if self.click_play.double(r) {
                    self.play_selected_or_range();
                }
            } else {
                let started = if shift {
                    self.extend_to(r, false)
                } else if ctrl {
                    self.toggle_row(r)
                } else {
                    self.select(r, false, true)
                };
                self.click_play.single(r, started);
            }
        }
    }

    fn toggle_spectrum(&mut self) {
        self.cfg.spectrum = !self.cfg.spectrum;
        self.cfg.artwork = false;
    }

    fn toggle_artwork(&mut self) {
        self.cfg.artwork = !self.cfg.artwork;
        self.cfg.spectrum = false;
    }

    /// Something is over the bottom of the list (`section_ui`).
    fn has_section(&self) -> bool {
        self.spectrum.is_some() || self.artwork.is_some()
    }

    /// The spectrum analyser or the selected file's picture: over the bottom
    /// of the list, from the end of its rows to the waveform's top line, and
    /// like the waveform from edge to edge of the window.
    fn section_ui(&mut self, ui: &egui::Ui, wave: egui::Rect) {
        let p = self.pal();
        let Some(list) = self.list_rect.filter(|_| self.has_section()) else { return };
        let ppp = ui.ctx().pixels_per_point();
        let snap = |x: f32, y: f32| egui::pos2((x * ppp).round() / ppp, (y * ppp).round() / ppp);
        let rect = egui::Rect::from_min_max(snap(wave.left(), list.bottom()), snap(wave.right(), wave.top()));
        if rect.height() < ROW_H {
            // The window is too low for it (`spectrum::rows_above`).
            if let Some(s) = &mut self.spectrum {
                s.rest();
            }
            return;
        }
        // [Liam] Its top edge is a handle: drag for another height (kept),
        // double-click for the one it has by itself.
        let grip = egui::Rect::from_x_y_ranges(rect.x_range(), rect.top() - 3.0..=rect.top() + 3.0);
        let handle = ui.interact(grip, egui::Id::unique("spectrum height"), egui::Sense::click_and_drag());
        if handle.hovered() || handle.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        }
        if handle.double_clicked() {
            self.cfg.spectrum_h = None;
        } else if handle.dragged()
            && let Some(at) = handle.interact_pointer_pos()
        {
            // Half a row on, so the edge turns up at the row nearest the pointer.
            self.cfg.spectrum_h = Some((wave.top() - at.y + ROW_H / 2.0).max(0.0));
        }
        let file = self.artwork.as_ref().and_then(|_| self.shown_file());
        if let Some(a) = &mut self.artwork {
            a.show(ui, rect, &p, file, self.player.loading());
        }
        let Some(s) = &mut self.spectrum else { return };
        let colors = spectrum::Colors { bg: p.bg, edge: p.header_border, fill: p.wave_out, curve: p.playhead, accent: p.wave_next.loud, text: p.text, dim: p.dim };
        let player = &self.player;
        let from = spectrum::Source {
            tap: &player.shared.tap,
            rate: player.out_rate,
            state: player.state(),
            sound: player.current.as_ref().map_or(0, |c| c.generation),
        };
        if s.show(ui, rect, &colors, from) {
            // Every refresh at 60 Hz, every other one at 120 or 144, every
            // third at 240: 60 to 80 frames a second.
            ui.ctx().request_repaint_after(Duration::from_millis(12));
        }
    }

    /// The waveform's black one-pixel lines, above it (also the handle that
    /// resizes it) and below. [Liam 2026-12-27] Both from edge to edge of the
    /// window, and none at its sides. Drawn after the list, which ends under
    /// the upper one.
    fn wave_frame(&self, ui: &egui::Ui, wave: egui::Rect) {
        let ppp = ui.ctx().pixels_per_point();
        let line = Stroke::new(1.0 / ppp, self.pal().header_border);
        // The pixel that begins at the strip's top, and the one that ends at
        // its bottom.
        for y in [(wave.top() * ppp).round() + 0.5, (wave.bottom() * ppp).round() - 0.5] {
            ui.painter().hline(wave.x_range(), y / ppp, line);
        }
    }

    fn waveform(&mut self, ui: &mut egui::Ui) {
        let p = self.pal();
        // As tall as the (resizable) panel; the top border is drawn by the
        // caller, over the panel's resize handle.
        let (rect, resp) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        // [Liam] A press on the waveform takes the keyboard from the search
        // box, like a click on a row: Space then plays and pauses instead of
        // typing a space.
        if resp.is_pointer_button_down_on() {
            self.list_focus = true;
        }
        let now = Instant::now();
        if !resp.dragged() && !resp.drag_stopped() {
            self.wave_drag = None;
            self.scrub.end(now);
        }
        self.wave_rect = Some(rect);
        let wheel = std::mem::take(&mut self.wave_wheel);
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, p.bg);
        let Some((path, stamp)) = self.shown_file() else { return };
        if self.wave_view_for.as_ref() != Some(&path) {
            self.wave_view_for = Some(path.clone());
            self.wave_view = WaveView::FULL;
            // A drag on the last file means nothing on this one.
            self.wave_drag = None;
            self.scrub.end(now);
        }
        let wave = self.waves.get(&path, stamp);
        let is_current = self.player.current.as_ref().is_some_and(|c| c.path == path);
        let from_player = if is_current { self.player.info() } else { None };
        if let Some(i) = &from_player {
            self.infos.put(&path, stamp, i);
        }
        let info = from_player.or_else(|| self.infos.get(&path, stamp).flatten());
        let peaks = wave.peaks.read();
        let block = *wave.block.read();
        let expected = wave.expected_blocks.read().unwrap_or(peaks.len()).max(1);
        // One length for the wave, the playhead, clicks and close-ups: the
        // header's, until the file has been read to its end. A header can
        // claim twice the audio there is (a file cut short), or a part of
        // it (a chained Ogg, a VBR MP3 without a Xing header).
        let rate = info.as_ref().map_or(0, |i| i.rate);
        let read = wave.read_frames().filter(|_| rate > 0);
        if is_current && let Some(n) = read {
            self.player.correct_length(n);
        }
        let duration = read
            .map(|n| n as f64 / rate as f64)
            .or_else(|| info.as_ref().and_then(|i| i.duration))
            .or_else(|| (rate > 0).then(|| (expected * block) as f64 / rate as f64));
        let pos = if is_current { self.player.position() } else { 0.0 };
        let state = self.player.state();
        let frac = match (duration, is_current && state != State::Idle) {
            (Some(d), true) if d > 0.0 => (pos / d).clamp(0.0, 1.0),
            _ => 0.0,
        };
        let ppp = ui.ctx().pixels_per_point();
        let w = rect.width().max(1.0);
        // A column for each of the screen's pixels, from this one on.
        let first = (rect.left() * ppp).round();
        let cols = ((rect.right() * ppp).round() - first).max(1.0) as usize;
        let mid = rect.center().y;
        let half = rect.height() * 0.5 - 4.0;
        // The file's length in frames, for the zoom's limit and close-ups.
        let frames = read
            .or_else(|| info.as_ref().and_then(|i| i.frames))
            .or_else(|| duration.map(|d| (d * rate as f64) as u64))
            .filter(|_| duration.is_some_and(|d| d > 0.0))
            .unwrap_or(0);
        if is_current && state == State::Playing && !self.scrub.held() {
            self.wave_view = self.wave_view.following(self.wave_last_frac, frac);
        }
        self.wave_last_frac = frac;
        // The wheel: zoom about the pointer (the middle, if it has left).
        if frames > 0 && wheel != [0.0; 3] {
            let at = resp.hover_pos().or_else(|| ui.ctx().pointer_latest_pos()).map_or(0.5, |h| ((h.x - rect.left()) / w).clamp(0.0, 1.0));
            // As far in as 8 points a sample.
            let max = frames as f64 * 8.0 / w as f64;
            self.wave_view = self.wave_view.zoomed(wheel[0] as f64, at as f64, max).slid(-wheel[2] as f64).taller(wheel[1]);
        }
        let view = self.wave_view;
        let x_of = |f: f64| rect.left() + (view.x_of(f) as f32) * w;
        let in_view = |x: f32| x >= rect.left() - 0.5 && x <= rect.right() + 0.5;
        // While it is scrubbed the playhead stands under the pointer: the
        // seeks come one in a while (`Scrub`).
        let held = resp.interact_pointer_pos().filter(|_| self.scrub.held()).map(|at| at.x.clamp(rect.left(), rect.left() + w));
        let play_x = held.unwrap_or(x_of(frac));
        let sel = self.selection_for(&path);
        // Selection as an x range on screen (zoomed in, it may reach past
        // either edge).
        let sel_x = match (sel, duration.filter(|d| *d > 0.0)) {
            (Some((a, b)), Some(d)) => Some((x_of(a / d), x_of(b / d))),
            _ => None,
        };
        if let Some((xa, xb)) = sel_x {
            let (fa, fb) = (xa.max(rect.left()), xb.max(xa + 1.0).min(rect.right()));
            let r = egui::Rect::from_x_y_ranges(fa..=fb, rect.top() + 1.0..=rect.bottom());
            if fb > fa {
                painter.rect_filled(r, 0.0, p.accent.gamma_multiply(0.16));
            }
            for x in [xa, xb].into_iter().filter(|x| in_view(*x)) {
                painter.line_segment([egui::pos2(x, r.top()), egui::pos2(x, r.bottom())], Stroke::new(1.0, p.accent.gamma_multiply(0.7)));
            }
        }
        let play_at = (held.is_some() || frac > 0.0).then_some(play_x);
        // Zoomed in past the overview's blocks (fewer than one a column) a
        // long file has finer ones. Past those too, or while they haven't
        // been read as far as this: a close-up of the part in view, decoded
        // in the background. Until it arrives, or if the file can't be read
        // any more, the finest blocks there are stand in, in steps.
        let too_few = |blocks: f64| view.zoom > 1.0 && blocks / view.zoom < cols as f64;
        let (power, fine, fine_power) = (wave.power.read(), wave.fine.read(), wave.fine_power.read());
        let mut level: &[(f32, f32)] = &peaks;
        let (mut loud, mut blocks, mut frames_each) = (&*power, expected as f64, block);
        let mut close_up = None;
        if frames > 0 && too_few(blocks) {
            if !fine.is_empty() {
                (level, loud, frames_each) = (&fine, &fine_power, block / FINE);
                blocks = frames as f64 / frames_each as f64;
            }
            let read_this_far = read.is_some() || view.blocks_at(cols - 1, cols, blocks).end <= level.len();
            if too_few(blocks) || !read_this_far {
                let from = (view.start * frames as f64) as u64;
                let to = ((view.at(1.0) * frames as f64).ceil() as u64).clamp(from + 1, frames.max(from + 1));
                let key = DetailKey { path: path.clone(), stamp, from, to, bins: cols };
                close_up = self.details.get(&key);
                if let Some(wait) = self.details.retry_in(&key) {
                    ui.ctx().request_repaint_after(wait.max(Duration::from_millis(16)));
                }
            }
        }
        // The loudness needs no close-up: it changes more slowly than that.
        let window = wave_ui::LOUD_WINDOW * rate as f64 / frames_each.max(1) as f64;
        let loud = wave_ui::loudness(&view, cols, loud, blocks, window);
        let mut columns = wave_ui::Columns::new(cols, ppp, mid, half);
        for x in 0..cols {
            let (mut lo, mut hi) = (0f32, 0f32);
            if let Some(bins) = &close_up {
                if bins.is_empty() {
                    break;
                }
                (lo, hi) = bins[(x * bins.len() / cols).min(bins.len() - 1)];
            } else {
                // Unzoomed this is whole-number arithmetic, as it always was.
                let b = if view.zoom == 1.0 {
                    let from = x * expected / cols;
                    from..((x + 1) * expected / cols).max(from + 1)
                } else {
                    view.blocks_at(x, cols, blocks)
                };
                if b.start >= level.len() {
                    break;
                }
                for &(a, b) in &level[b.start..b.end.min(level.len())] {
                    lo = lo.min(a);
                    hi = hi.max(b);
                }
            }
            let px = first + x as f32;
            let tones = p.wave_tones((px + 0.5) / ppp, play_at, sel_x);
            columns.add(px, (lo * view.gain, hi * view.gain), loud[x] * view.gain, tones);
        }
        painter.add(columns.shape());
        drop((peaks, power, fine, fine_power));
        if wave.failed.load(Relaxed) {
            painter.text(rect.center(), egui::Align2::CENTER_CENTER, "No preview", FontId::proportional(12.0), p.dim);
        }
        if let (Some((a, b)), Some(_)) = (sel, duration) {
            let txt = format!("{} – {}   ({:.3} s)", fmt_time(a), fmt_time(b), b - a);
            let font = FontId::proportional(11.0);
            let galley = painter.layout_no_wrap(txt, font, p.text);
            let at = rect.left_top() + Vec2::new(GUTTER, 3.0);
            painter.rect_filled(egui::Rect::from_min_size(at, galley.size()).expand(2.0), 2.0, p.bg.gamma_multiply(0.85));
            painter.galley(at, galley, p.text);
        }
        // Crowns go on top of the wave and the label: a small white
        // downward triangle on each selection edge...
        let top = rect.top() + 1.0;
        if let Some((xa, xb)) = sel_x {
            for x in [xa, xb].into_iter().filter(|x| in_view(*x)) {
                let pts = vec![
                    egui::pos2(x - CROWN_HALF, top),
                    egui::pos2(x + CROWN_HALF, top),
                    egui::pos2(x, top + CROWN_HALF + 1.0),
                ];
                painter.add(egui::Shape::convex_polygon(pts, p.crown, Stroke::new(1.0, p.crown_edge)));
            }
        }
        // ...and the playhead. Hidden once playback has ended, so it doesn't
        // sit at the end of the timeline after a sound finishes.
        let shown = held.is_some() || (state != State::Ended && !(is_current && self.player.loading()));
        if let Some(x) = play_at.filter(|x| in_view(*x) && shown) {
            wave_ui::playhead(&painter, rect, x, &p);
        }

        // ---- interaction ------------------------------------------------
        // Left click: seek. Left drag: select (auditions on release). Left drag
        // from inside the selection: drag it out as a WAV. [Liam] Right drag:
        // a new selection, from anywhere, inside the old one too. Ctrl+left
        // drag: scrub. Right click: seek, keeping the selection.
        let Some(d) = duration.filter(|d| *d > 0.0) else { return };
        let t_at = |x: f32| view.at(((x - rect.left()) / w).clamp(0.0, 1.0) as f64) * d;
        // The same for a click, a press and an edge of the selection: near
        // where the file begins or ends (`WAVE_ENDS`), that very spot. Zoomed
        // in, only where it does so in view. A scrub goes on to the edge.
        let near = |x: f32| match x {
            _ if x < x_of(0.0) + WAVE_ENDS => 0.0,
            _ if x >= x_of(1.0) - WAVE_ENDS => d,
            _ => t_at(x),
        };
        let in_sel = |t: f64| sel.is_some_and(|(a, b)| t >= a && t <= b);
        let ctx = ui.ctx().clone();
        // Inside the selection, playing stays inside it (it still stops or
        // loops at its end); anywhere else, the selection goes.
        let seek_or_play = |me: &mut Self, t: f64, clear: bool| {
            if let Some((a, b)) = sel.filter(|_| in_sel(t)) {
                me.player.play_range_from(path.clone(), a, b, t);
                return;
            }
            if clear {
                me.wsel = None;
            }
            if is_current && matches!(state, State::Playing | State::Paused) {
                me.player.seek(t);
            } else {
                me.player.play(path.clone(), t);
            }
        };

        if let Some(h) = resp.hover_pos() {
            let hx = h.x.clamp(rect.left(), rect.right());
            painter.line_segment(
                [egui::pos2(hx, rect.top() + 1.0), egui::pos2(hx, rect.bottom())],
                Stroke::new(1.0, p.dim.gamma_multiply(0.6)),
            );
            let ctrl = ctx.input(|i| i.modifiers.command);
            let icon = if self.scrub.held() || (ctrl && self.wave_drag.is_none()) {
                egui::CursorIcon::ResizeHorizontal
            } else if DRAG_OUT_SUPPORTED && self.wave_drag.is_none() && in_sel(near(h.x)) {
                egui::CursorIcon::Grab
            } else {
                egui::CursorIcon::Text
            };
            ctx.set_cursor_icon(icon);
        }

        use egui::PointerButton::{Primary, Secondary};
        // [Liam 2026-12-27] As on the phone: Ctrl+press plays from there at
        // once, at full level, and dragging on from it is quieter.
        if resp.is_pointer_button_down_on() || resp.clicked() {
            let (down, ctrl, pos) = ctx.input(|i| (i.pointer.primary_pressed(), i.modifiers.command, i.pointer.interact_pos()));
            if down {
                let t = pos.filter(|_| ctrl).map(|p| near(p.x));
                self.scrub.press(t, now);
                if let Some(t) = t {
                    seek_or_play(self, t, false);
                }
            }
        }
        let (left, right) = (resp.drag_started_by(Primary), resp.drag_started_by(Secondary));
        let scrubbing = self.scrub.held() || (left && ctx.input(|i| i.modifiers.command));
        if scrubbing {
            if let Some(pos) = resp.interact_pointer_pos().filter(|_| resp.dragged_by(Primary) || resp.drag_stopped_by(Primary)) {
                self.scrub.to(t_at(pos.x));
            }
        } else if left || right {
            let x = ctx.input(|i| i.pointer.press_origin()).map_or(rect.left(), |o| o.x);
            let origin = near(x);
            if left && DRAG_OUT_SUPPORTED && let Some((a, b)) = sel.filter(|_| in_sel(origin)) {
                self.drag_out = Some(DragOut::Region(path.clone(), a, b));
            } else {
                self.wave_drag = Some((origin, x));
                self.wsel = Some((path.clone(), origin, origin));
            }
        }
        let selecting = (resp.dragged_by(Primary) && !scrubbing) || resp.dragged_by(Secondary);
        if let (Some((anchor, _)), true) = (self.wave_drag, selecting)
            && let Some(pos) = resp.interact_pointer_pos()
        {
            let t = near(pos.x);
            self.wsel = Some((path.clone(), anchor.min(t), anchor.max(t)));
        }
        // Scrubbing keeps the selection.
        let to = if resp.drag_stopped_by(Primary) {
            self.scrub.end(now)
        } else if resp.dragged_by(Primary) {
            self.scrub.seek(now)
        } else {
            None // Esc: it ended the drag, and stopped the sound
        };
        if let Some(t) = to {
            seek_or_play(self, t, false);
        }
        if (resp.drag_stopped_by(Primary) || resp.drag_stopped_by(Secondary))
            && let Some((_, from)) = self.wave_drag.take()
        {
            // Back within 3 px of where it began it's a sloppy click, not a
            // selection.
            let far = resp.interact_pointer_pos().is_some_and(|p| (p.x - from).abs() >= 3.0);
            match self.selection_for(&path) {
                Some((a, b)) if far && b > a => {
                    let (a, b) = at_least_a_sample(a, b, rate, d);
                    self.wsel = Some((path.clone(), a, b));
                    self.player.play_range(path.clone(), a, Some(b));
                }
                _ => self.wsel = None,
            }
        }
        if resp.clicked()
            && let Some(pos) = resp.interact_pointer_pos()
        {
            let t = near(pos.x);
            if !self.scrub.clicked() {
                seek_or_play(self, t, true);
            } else if !in_sel(t) {
                self.wsel = None;
            }
        }
        if resp.secondary_clicked()
            && let Some(pos) = resp.interact_pointer_pos()
        {
            seek_or_play(self, near(pos.x), false);
        }
    }

    /// The level that is set, less what a scrub takes off it.
    fn level(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let dim = self.scrub.dim(now);
        if dim != self.dimmed {
            self.dimmed = dim;
            self.player.set_volume_db(self.cfg.volume_db - dim);
        }
        if let Some(wait) = self.scrub.next(now) {
            ctx.request_repaint_after(wait);
        }
    }

    fn status(&mut self, ui: &mut egui::Ui) {
        let p = self.pal();
        let font = status_font();
        ui.horizontal(|ui| {
            // [Liam] The text starts under the list's left edge: the frame's
            // left side stays clear all the way down.
            ui.add_space(GUTTER);
            let left = self.notice.as_mut().and_then(Notice::remaining);
            let notice = self.notice.as_ref().zip(left);
            let left = if let Some((n, left)) = notice {
                ui.ctx().request_repaint_after(Duration::from_secs_f32(left));
                let color = if n.error { Color32::from_rgb(0xC4, 0x2B, 0x1C) } else { p.dim };
                RichText::new(&n.text).color(color)
            } else if let Some(e) = &self.res_error {
                RichText::new(e).color(Color32::from_rgb(0xC4, 0x2B, 0x1C))
            } else if self.res_index.is_none() {
                RichText::new(indexing_text(&self.indexer)).color(p.dim)
            } else {
                let n = self.results.len() as u64;
                let mut s = format!("{} {}", fmt_int(n), if n == 1 { "object" } else { "objects" });
                if self.res_missing > 0 {
                    s += &format!("   ·   {} missing", fmt_int(self.res_missing as u64));
                }
                if self.indexer.scanning.load(Relaxed) {
                    s += &format!("   ·   {}", indexing_text(&self.indexer));
                }
                RichText::new(s).color(p.dim)
            };
            // A long notice is cut short ("…") before it reaches the volume.
            let right_min = 8.0 + VOL_LABEL_W + 160.0 + 14.0 + keys_ui::KEYS_W + 4.0 * ui.spacing().item_spacing.x;
            let max_left = (ui.available_width() - right_min).max(40.0);
            ui.scope(|ui| {
                ui.set_max_width(max_left);
                ui.add(egui::Label::new(left.font(font.clone())).truncate());
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(8.0);
                self.volume_ui(ui);
                ui.add_space(14.0);
                self.playback_keys(ui);
                // While a new file is loading, keep what was shown, so a file
                // that ends or fails at once doesn't blink out (B5).
                if !self.player.loading() {
                    self.status_shown = self.player_status(p);
                }
                if let Some((timed, s, color)) = &self.status_shown {
                    let resp = if *timed {
                        // Times in cells of one width (`Times`): as one text,
                        // right-aligned, its width changed with the digits and
                        // shook the time on every frame.
                        let (times, desc) = s.split_at(s.find("    ").unwrap_or(s.len()));
                        let times = Times::new(ui.painter(), times, &font, *color);
                        let desc = ui.painter().layout_no_wrap(desc.to_owned(), font.clone(), *color);
                        // A narrow window drops the format, then the times, so
                        // nothing runs over the text on the left.
                        let room = ui.available_width() - ui.spacing().item_spacing.x;
                        let all = times.width + desc.size().x;
                        let width = [all, times.width].into_iter().find(|w| *w <= room).unwrap_or(0.0);
                        let (r, resp) = ui.allocate_exact_size(Vec2::new(width, desc.size().y), Sense::click());
                        if width > 0.0 {
                            times.paint(ui.painter(), r.min);
                            if width == all {
                                ui.painter().galley(r.min + Vec2::new(times.width, 0.0), desc, *color);
                            }
                        }
                        resp
                    } else {
                        // An error: truncated with "…".
                        ui.add(egui::Label::new(RichText::new(s).font(font.clone()).color(*color)).truncate().sense(Sense::click()))
                    };
                    if self.player.current.is_some() && resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        self.go_to_playing();
                    }
                }
            });
        });
    }

    /// Select and scroll to the file that's playing (clicking the time
    /// in the status bar), wherever the list has been scrolled to.
    fn go_to_playing(&mut self) {
        let Some(path) = self.player.current.as_ref().map(|c| c.path.clone()) else { return };
        match self.res_index.as_ref().and_then(|ix| row_of(ix, &self.results, &path)) {
            Some(r) => {
                self.list_focus = true;
                self.select(r, true, false);
            }
            None => self.notice = Some(Notice::info("The playing file isn't in these results")),
        }
    }

    /// Right-hand status text for the player, or None when idle. True: times,
    /// false: an error.
    fn player_status(&self, p: Palette) -> Option<(bool, String, Color32)> {
        if let Some(e) = &self.player.device_error {
            return Some((false, e.clone(), p.dim));
        }
        if let Some(e) = self.player.error() {
            return Some((false, e, Color32::from_rgb(0xC4, 0x2B, 0x1C)));
        }
        if self.player.state() == State::Idle {
            return None;
        }
        let mut s = String::new();
        if let Some(i) = self.player.info() {
            let d = i.duration.unwrap_or(0.0);
            let pos = self.scrub.at().unwrap_or_else(|| self.player.position()).min(d.max(0.0));
            s += &format!("{} / {}", fmt_time(pos), fmt_time(d));
            let desc = i.describe();
            if !desc.is_empty() {
                s += &format!("    {desc}");
            }
        }
        Some((true, s, p.dim))
    }

    /// Volume: a label, then a fader from -inf to +24 dB (`fader_db` spreads
    /// the travel: finest round 0 dB). Double-click resets to 0 dB, the wheel
    /// moves 0.5 dB, right-click picks the clipping mode used when boosting.
    fn volume_ui(&mut self, ui: &mut egui::Ui) {
        let p = self.pal();
        let ppp = ui.ctx().pixels_per_point();
        let snap = |v: f32| (v * ppp).round() / ppp; // a pixel edge
        let thin = Stroke::new(1.0 / ppp, p.header_border);

        // ---- label (right to left: it sits right of the fader)
        let db = self.cfg.volume_db;
        let label = if db <= MIN_DB {
            "-∞ dB".to_string()
        } else if db == 0.0 {
            "0.0 dB".to_string()
        } else {
            format!("{db:+.1} dB")
        };
        let boost = db > 0.0;
        let color = if boost { BOOST } else { p.dim };
        let galley = ui.painter().layout_no_wrap(label, status_font(), color);
        // As high as the text beside it, so both stand on one line at any
        // scale: centred by hand it was a pixel higher at some.
        let (slot, _) = ui.allocate_exact_size(Vec2::new(VOL_LABEL_W, galley.size().y), Sense::hover());
        let at = egui::pos2(snap(slot.left() + 4.0), slot.top());
        if boost {
            // [Liam] Boosting: the orange label in a pencil-thin black box,
            // hugging the text.
            let r = egui::Rect::from_min_size(at, galley.size()).expand2(Vec2::new(4.0, 0.0));
            let r = egui::Rect::from_min_max(egui::pos2(snap(r.left()), snap(r.top())), egui::pos2(snap(r.right()), snap(r.bottom())));
            ui.painter().rect_stroke(r.shrink(0.5 / ppp), 0.0, thin, egui::StrokeKind::Middle);
        }
        ui.painter().galley(at, galley, color);

        // ---- fader. egui places and drives the handle; we paint the groove
        // and the handle ourselves (egui's are made invisible here).
        let mut t = fader_pos(self.cfg.volume_db);
        let resp = ui
            .scope(|ui| {
                ui.spacing_mut().slider_width = 160.0;
                let v = ui.visuals_mut();
                v.handle_shape = egui::style::HandleShape::Rect { aspect_ratio: FADER_ASPECT };
                for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active] {
                    w.bg_fill = Color32::TRANSPARENT;
                    w.fg_stroke = Stroke::NONE;
                }
                ui.add(egui::Slider::new(&mut t, 0.0..=1.0).show_value(false))
            })
            .inner
            .on_hover_text("Volume · double-click for 0 dB · right-click for clipping");
        // egui's slider follows any mouse button. Only the left one sets the
        // volume: the right one opens the menu, and from -30 dB it went to
        // +20 dB with that click.
        let other_button = ui.input(|i| {
            let p = &i.pointer;
            !(p.primary_down() || p.primary_released()) && (p.any_down() || p.any_released())
        });
        let mut changed = resp.changed() && !other_button;
        if changed {
            self.cfg.volume_db = (fader_db(t) * 10.0).round() / 10.0;
        }
        // Sliders only sense drags; add clicks for double-click and right-click.
        let resp = resp.union(ui.interact(resp.rect, egui::Id::unique("volume-clicks"), Sense::click()));
        if resp.double_clicked() {
            self.cfg.volume_db = 0.0;
            changed = true;
        }
        if resp.hovered() {
            let steps = ui.input(|i| wheel_steps(&i.events, &mut self.wheel_acc, 1.0, WHEEL_POINTS_PER_STEP));
            if steps != 0 {
                self.cfg.volume_db = (self.cfg.volume_db + steps as f32 * 0.5).clamp(MIN_DB, MAX_DB);
                changed = true;
            }
        } else {
            self.wheel_acc = 0.0;
        }

        {
            let visuals = *ui.style().interact(&resp);
            let widgets = &ui.visuals().widgets;
            let edge = widgets.inactive.fg_stroke.color;
            let r = resp.rect;
            // egui's geometry (`SliderGeometry`): handle radius from the
            // height; the centre travels between the rect's ends inset by
            // half a handle.
            let half_w = r.height() / 2.5 * FADER_ASPECT;
            let (x0, x1) = (r.left() + half_w, r.right() - half_w);
            let half = ui.spacing().slider_rail_height / 2.0;
            let painter = ui.painter();
            // Groove: between the handle's end positions, so its square
            // ends hide under the handle. [Liam] Light theme: `groove` grey
            // with a pencil-thin outline in the handle's colour.
            let groove = egui::Rect::from_min_max(
                egui::pos2(snap(x0), snap(r.center().y - half)),
                egui::pos2(snap(x1), snap(r.center().y + half)),
            );
            if self.cfg.dark {
                painter.rect_filled(groove, widgets.inactive.corner_radius, widgets.inactive.bg_fill);
            } else {
                painter.rect(groove.shrink(0.5 / ppp), 0.0, p.groove, Stroke::new(1.0 / ppp, edge), egui::StrokeKind::Middle);
            }
            // [Liam] Handle: a fader cap a little bigger than egui's round
            // one, with three pencil-thin gripper lines across its travel.
            // Laid out in physical pixels: an odd width, so the middle
            // gripper has a centre column and the cap is symmetric round it.
            let t = fader_pos(self.cfg.volume_db);
            let mid = (egui::lerp(x0..=x1, t) * ppp).floor();
            let half_px = (((FADER_CAP.x * ppp).round() as i32) | 1) / 2;
            let cap = egui::Rect::from_min_max(
                egui::pos2((mid - half_px as f32) / ppp, snap(r.center().y - FADER_CAP.y / 2.0)),
                egui::pos2((mid + half_px as f32 + 1.0) / ppp, snap(r.center().y + FADER_CAP.y / 2.0)),
            );
            let ink = visuals.fg_stroke.color;
            painter.rect(cap.shrink(0.5 / ppp), 1.0, visuals.bg_fill, Stroke::new(1.0 / ppp, ink), egui::StrokeKind::Middle);
            let gap = (2.0 * ppp).round();
            for k in [-1.0, 0.0, 1.0] {
                let x = (mid + k * gap + 0.5) / ppp;
                painter.vline(x, (cap.top() + 4.0)..=(cap.bottom() - 4.0), Stroke::new(1.0 / ppp, ink));
            }
        }

        egui::Popup::context_menu(&resp).style(menu_style).show(|ui| {
            ui.label(RichText::new("When boosting above 0 dB").color(p.dim));
            if ui.radio_value(&mut self.cfg.soft_clip, true, "Soft Clip").clicked()
                || ui.radio_value(&mut self.cfg.soft_clip, false, "Hard Clip").clicked()
            {
                self.player.set_soft_clip(self.cfg.soft_clip);
                ui.close();
            }
        });
        if changed {
            self.player.set_volume_db(self.cfg.volume_db - self.dimmed);
        }
    }

    /// The search box's caret: one physical pixel wide, as tall as the text,
    /// blinking 0.5 s on / 0.5 s off and shown solid right after it moves.
    fn paint_caret(&mut self, ui: &egui::Ui, out: &egui::text_edit::TextEditOutput, color: Color32) {
        let window_focused = ui.input(|i| i.focused);
        let Some(range) = out.cursor_range.filter(|_| out.response.has_focus() && window_focused) else { return };
        let now = ui.input(|i| i.time);
        let key = (range.primary.index.0, range.secondary.index.0, self.query.len());
        if self.caret_key != Some(key) {
            self.caret_key = Some(key);
            self.caret_at = now;
        }
        let phase = (now - self.caret_at) % 1.0;
        ui.ctx().request_repaint_after(Duration::from_secs_f64(if phase < 0.5 { 0.5 - phase } else { 1.0 - phase }));
        if phase >= 0.5 {
            return;
        }
        let r = out.galley.pos_from_cursor(range.primary).translate(out.galley_pos.to_vec2());
        let ppp = ui.ctx().pixels_per_point();
        let x = ((r.center().x * ppp).floor() + 0.5) / ppp; // centre of one physical pixel
        let half = CARET_H * 0.5;
        let (y0, y1) = (r.center().y - half, r.center().y + half);
        ui.painter()
            .with_clip_rect(out.text_clip_rect.expand(1.0))
            .line_segment([egui::pos2(x, y0), egui::pos2(x, y1)], Stroke::new(1.0 / ppp, color));
    }

    /// A folder picked for the settings, unless they couldn't be saved with it.
    fn settable(&mut self, dir: Option<PathBuf>) -> Option<PathBuf> {
        if dir.as_ref().is_some_and(|d| !can_be_saved(d)) {
            self.notice = Some(Notice::error("That folder's name isn't valid text: rename it first".into()));
            return None;
        }
        dir
    }

    fn folders_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_folders;
        let mut changed = false;
        let p = self.pal();
        let small = FontId::proportional(12.0);
        // egui centres the title between the left edge and the × button, so
        // it sits left of centre. An invisible spacer as wide as the × (one
        // heading row square) balances it over the whole window.
        // Resolve the font first: reading the style inside `fonts_mut`
        // deadlocks the context (it froze the app).
        let heading = egui::TextStyle::Heading.resolve(&ctx.global_style());
        let close_w = ctx.fonts_mut(|f| f.row_height(&heading));
        let title = (egui::Atom::custom(egui::IdSalt::new("folders-title-pad"), Vec2::splat(close_w)), "Folders");
        egui::Window::new(title)
            // A new id drops the 460 px width an earlier, resizable version
            // saved; the window now sizes to its content.
            .id(egui::Id::unique("folders-v2"))
            .open(&mut open)
            .collapsible(false)
            // Sized to the content: `resizable(false)` alone keeps egui's
            // 320 px default width.
            .auto_sized()
            // The right edge sits 9 px past the + square (8 margin + 1 border).
            .frame(egui::Frame::window(&ctx.global_style()).inner_margin(egui::Margin { left: 6, right: 8, top: 6, bottom: 6 }))
            .show(ctx, |ui| {
                ui.label(RichText::new("Indexed").font(small.clone()).color(p.dim));
                ui.add_space(4.0);
                let (mut remove, mut toggle) = (None, None);
                // The ticks stand in one column: past the longest folder,
                // and no further left than the + square of the last row
                // (its width as laid out last frame).
                let entry_w_id = ui.scope_id().with("entry-row-w");
                let entry_w: f32 = ui.data(|d| d.get_temp(entry_w_id)).unwrap_or(0.0);
                let gap = ui.spacing().item_spacing.x;
                let names: Vec<(Arc<egui::Galley>, bool)> = self
                    .cfg
                    .roots
                    .iter()
                    .map(|r| {
                        let on = !self.cfg.roots_off.contains(r);
                        let color = if on { p.text } else { p.dim };
                        (ui.painter().layout_no_wrap(r.to_string_lossy().into_owned(), small.clone(), color), on)
                    })
                    .collect();
                let name_w = names.iter().map(|(g, _)| g.size().x).fold(entry_w - 2.0 * (13.0 + gap), f32::max);
                egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for (i, (name, on)) in names.into_iter().enumerate() {
                        ui.horizontal(|ui| {
                            if icon_square(ui, p, false).on_hover_text("Remove").clicked() {
                                remove = Some(i);
                            }
                            let pad = name_w - name.size().x;
                            ui.label(name);
                            ui.add_space(pad.max(0.0));
                            let hint = if on { "On. Click: keep it listed, don't index it" } else { "Off: not indexed, not searched. Click to turn on" };
                            if tick_square(ui, p, on).on_hover_text(hint).clicked() {
                                toggle = Some(i);
                            }
                        });
                    }
                    if self.cfg.roots.is_empty() {
                        ui.label(RichText::new("No folders").font(small.clone()).color(p.dim));
                    }
                });
                if let Some(i) = toggle {
                    let r = self.cfg.roots[i].clone();
                    match self.cfg.roots_off.iter().position(|o| *o == r) {
                        Some(at) => drop(self.cfg.roots_off.remove(at)),
                        None => self.cfg.roots_off.push(r),
                    }
                    changed = true;
                }
                if let Some(i) = remove {
                    let r = self.cfg.roots.remove(i);
                    self.cfg.roots_off.retain(|o| *o != r);
                    changed = true;
                }
                ui.add_space(6.0);
                let row = ui.scope(|ui| folder_entry_row(ui, p, &mut self.folder_input, "folder-input"));
                ui.data_mut(|d| d.insert_temp(entry_w_id, row.response.rect.width()));
                if let Some(dir) = self.settable(row.inner)
                    && add_root(&mut self.cfg.roots, &mut self.cfg.roots_off, &dir)
                {
                    self.folder_input.clear();
                    changed = true;
                }
            });
        self.show_folders = open;
        if changed {
            self.indexer.set_roots(self.cfg.active_roots(), self.cfg.roots_off.clone());
        }
    }

    /// File › Bookmarks: the Folders window's twin, for bookmarked folders.
    /// Each row: × to remove, its key (click to change), the folder.
    fn bookmarks_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_bookmarks;
        let p = self.pal();
        let small = FontId::proportional(12.0);
        let heading = egui::TextStyle::Heading.resolve(&ctx.global_style());
        let close_w = ctx.fonts_mut(|f| f.row_height(&heading));
        let title = (egui::Atom::custom(egui::IdSalt::new("bookmarks-title-pad"), Vec2::splat(close_w)), "Bookmarks");
        egui::Window::new(title)
            .id(egui::Id::unique("bookmarks"))
            .open(&mut open)
            .collapsible(false)
            .auto_sized()
            .frame(egui::Frame::window(&ctx.global_style()).inner_margin(egui::Margin { left: 6, right: 8, top: 6, bottom: 6 }))
            .show(ctx, |ui| {
                ui.label(RichText::new("Ctrl + key").font(small.clone()).color(p.dim));
                ui.add_space(4.0);
                let mut remove = None;
                let mut rekey = None;
                egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for (i, m) in self.cfg.bookmarks.iter().enumerate() {
                        ui.horizontal(|ui| {
                            if icon_square(ui, p, false).on_hover_text("Remove").clicked() {
                                remove = Some(i);
                            }
                            let resp = key_square(ui, p, m.key);
                            egui::Popup::menu(&resp).show(|ui| {
                                for k in 1..=10u8 {
                                    if ui.button(format!("Ctrl+{}", key_label(k))).clicked() {
                                        rekey = Some((i, Some(k)));
                                    }
                                }
                                if ui.button("None").clicked() {
                                    rekey = Some((i, None));
                                }
                            });
                            ui.label(RichText::new(m.path.to_string_lossy()).font(small.clone()));
                        });
                    }
                    if self.cfg.bookmarks.is_empty() {
                        ui.label(RichText::new("No bookmarks").font(small.clone()).color(p.dim));
                    }
                });
                if let Some(i) = remove {
                    self.cfg.bookmarks.remove(i);
                }
                if let Some((i, k)) = rekey {
                    assign_key(&mut self.cfg.bookmarks, i, k);
                }
                ui.add_space(6.0);
                let picked = folder_entry_row(ui, p, &mut self.bookmark_input, "bookmark-input");
                if let Some(dir) = self.settable(picked)
                    && add_bookmark(&mut self.cfg.bookmarks, &dir)
                {
                    self.bookmark_input.clear();
                }
            });
        self.show_bookmarks = open;
    }

    /// File › Playlists: the Folders window's twin. Where the playlists
    /// live (Browse… to move them, e.g. to a synced drive), and each
    /// playlist: click to search it.
    fn playlists_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_playlists;
        let p = self.pal();
        let small = FontId::proportional(12.0);
        let heading = egui::TextStyle::Heading.resolve(&ctx.global_style());
        let close_w = ctx.fonts_mut(|f| f.row_height(&heading));
        let title = (egui::Atom::custom(egui::IdSalt::new("playlists-title-pad"), Vec2::splat(close_w)), "Playlists");
        let mut search: Option<String> = None;
        let mut new_dir: Option<PathBuf> = None;
        egui::Window::new(title)
            .id(egui::Id::unique("playlists"))
            .open(&mut open)
            .collapsible(false)
            .auto_sized()
            .frame(egui::Frame::window(&ctx.global_style()).inner_margin(egui::Margin { left: 6, right: 8, top: 6, bottom: 6 }))
            .show(ctx, |ui| {
                ui.label(RichText::new("Click to search  ·  Ctrl+P adds").font(small.clone()).color(p.dim));
                ui.add_space(4.0);
                egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for l in &self.pls.lists {
                        ui.horizontal(|ui| {
                            let resp = ui
                                .add(egui::Label::new(RichText::new(&l.name).font(small.clone())).sense(Sense::click()))
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text(l.file.to_string_lossy());
                            if resp.clicked() {
                                search = Some(l.name.clone());
                            }
                            ui.label(RichText::new(fmt_int(l.paths.len() as u64)).font(small.clone()).color(p.dim));
                        });
                    }
                    if self.pls.lists.is_empty() {
                        ui.label(RichText::new("No playlists").font(small.clone()).color(p.dim));
                    }
                });
                ui.add_space(6.0);
                ui.label(RichText::new("Folder").font(small.clone()).color(p.dim));
                ui.label(RichText::new(self.pls.dir.to_string_lossy()).font(small.clone()));
                ui.add_space(2.0);
                if let Some(dir) = folder_entry_row(ui, p, &mut self.playlist_input, "playlist-input") {
                    new_dir = Some(dir);
                }
            });
        self.show_playlists = open;
        if let Some(name) = search {
            self.query = playlist_query(&[&name]);
            self.list_focus = false;
            caret_to_end(ctx, egui::Id::unique("search"), &self.query);
        }
        if let Some(dir) = self.settable(new_dir) {
            self.playlist_input.clear();
            self.set_playlist_dir(dir);
        }
    }

    /// Search Syntax: a small pop-out under the Help menu, styled like the
    /// menus. Closes on Esc or a click anywhere outside it.
    fn help_window(&mut self, ctx: &egui::Context) {
        let p = self.pal();
        const SEARCH: &[(&str, &str)] = &[
            ("door slam", "both words"),
            ("kick | snare", "either"),
            ("!loop", "not"),
            ("<a | b> c", "group"),
            ("\"door slam\"", "exact phrase"),
            ("*.wav  kick_??", "wildcards"),
            (r"foley\door", "match the path"),
            (r"F:\…\x.wav", "a pasted path"),
            (r#""F:\…" "F:\…""#, "several pasted paths"),
            ("ext:wav;flac", "file types"),
            ("size:>2mb  1mb..5mb", "size"),
            ("size:small", "tiny small large huge"),
            ("case:  path:  regex:", "per word"),
            ("pl:Impacts", "a playlist (pl: Tab: all)"),
        ];
        let mut keys: Vec<(&str, &str)> = vec![
            ("↑ ↓  PgUp PgDn", "select (Autoplay plays)"),
            ("Ctrl+Home / End", "first / last"),
            ("Ctrl+↑ / ↓", "top / next new name"),
            ("Enter, double-click", "play"),
            ("Space", "play / pause"),
            ("← →  (Shift)", "seek 1 s (5 s)"),
            ("Ctrl+←", "back to start"),
            ("Esc", "stop, clear selection"),
            ("Tab", "search ↔ list"),
            ("Ctrl+F  /  Ctrl+C", "search  /  copy paths"),
            ("Ctrl / Shift+click", "select several"),
            ("Shift+↑ ↓  /  Ctrl+A", "extend  /  select all"),
            ("Ctrl+1 … 0", "bookmarked folder"),
            ("Ctrl+P  (Shift)", "add selected files (all) to playlist"),
            ("Del  /  Ctrl+Z", "out of playlist / undo"),
            ("Alt+↑ / ↓  /  Drag", "move in playlist"),
            ("Ctrl+click path", "open in Explorer"),
            ("Right-click name", "copy path"),
            ("Right-click path", "copy folder"),
            ("Click ▶ status", "go to playing file"),
            ("Wheel on waveform", "zoom in / out"),
            ("Ctrl+wheel  /  Shift+wheel", "taller  /  slide"),
            ("Click / drag wave", "seek / select"),
            ("Right-drag wave", "new selection"),
            ("Ctrl+drag wave", "scrub"),
            ("Ctrl+E  (Shift)", "spectrum (album artwork)"),
        ];
        if DRAG_OUT_SUPPORTED {
            keys.push(("Drag row / selection", "copy file / WAV"));
        }
        let font = light_font(); // the menus' size and weight
        let column = |ui: &mut egui::Ui, id: &str, title: &str, rows: &[(&str, &str)]| {
            ui.vertical(|ui| {
                // Grey, as "Indexed" over the folders: blue can be pressed.
                ui.label(RichText::new(title).font(font.clone()).color(p.dim));
                egui::Grid::new(id).num_columns(2).spacing([10.0, 1.0]).show(ui, |ui| {
                    for (a, b) in rows {
                        ui.label(RichText::new(*a).font(font.clone()).color(p.text));
                        ui.label(RichText::new(*b).font(font.clone()).color(p.dim));
                        ui.end_row();
                    }
                });
            });
        };
        let area = egui::Area::new(egui::Id::unique("help-popout"))
            .order(egui::Order::Foreground)
            .fixed_pos(self.help_anchor)
            .show(ctx, |ui| {
                egui::Frame::menu(ui.style()).show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        column(ui, "help-search", "Search", SEARCH);
                        ui.add_space(14.0);
                        column(ui, "help-keys", "Keys and mouse", &keys);
                    });
                });
            });
        let rect = area.response.rect;
        let outside = ctx.input(|i| i.pointer.any_pressed() && i.pointer.press_origin().is_some_and(|o| !rect.contains(o)));
        if outside && ctx.cumulative_frame_nr() != self.help_opened {
            self.show_help = false;
        }
    }

    fn apply_style(&self, ctx: &egui::Context) {
        let p = self.pal();
        let mut v = if self.cfg.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
        v.panel_fill = p.bg;
        v.window_fill = p.bg;
        v.extreme_bg_color = p.bg;
        v.override_text_color = Some(p.text);
        v.selection.bg_fill = p.sel;
        v.selection.stroke = Stroke::new(1.0, p.text);
        v.widgets.hovered.weak_bg_fill = p.hover;
        v.widgets.hovered.bg_fill = p.hover;
        v.window_corner_radius = CornerRadius::same(2);
        v.menu_corner_radius = CornerRadius::same(2);
        for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
            w.corner_radius = CornerRadius::same(1);
        }
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.grid);
        v.text_edit_bg_color = Some(p.bg);
        // A 1 px caret, like native Windows text boxes (egui's is 2 px).
        v.text_cursor.stroke = Stroke::new(1.0, p.text);
        let theme = if self.cfg.dark { egui::Theme::Dark } else { egui::Theme::Light };
        ctx.set_theme(theme);
        ctx.set_visuals_of(theme, v);
        ctx.all_styles_mut(|s| {
            s.spacing.item_spacing = Vec2::new(6.0, 0.0);
            s.spacing.interact_size.y = 18.0;
            // Menus and pop-outs sit snug round their text (egui: 6 px).
            s.spacing.menu_margin = egui::Margin::symmetric(3, 2);
            s.interaction.selectable_labels = false;
            s.text_styles.insert(egui::TextStyle::Body, FontId::proportional(13.0));
            // Buttons and window titles: smaller and in Segoe UI Semilight,
            // with padding hugging the text (egui: 8×2). Menus: `menu_style`.
            s.text_styles.insert(egui::TextStyle::Button, fonts::font(fonts::LIGHT, 12.0));
            s.text_styles.insert(egui::TextStyle::Heading, fonts::font(fonts::LIGHT, 13.0));
            s.spacing.button_padding = Vec2::new(4.0, 1.0);
            s.text_styles.insert(egui::TextStyle::Monospace, FontId::monospace(12.0));
            // A thin scroll bar that's always there (not one that appears on
            // hover), with a handle 30% taller than egui's minimum so it's
            // easy to grab when a million rows shrink it to that minimum.
            let mut scroll = egui::style::ScrollStyle::solid();
            scroll.bar_width = SCROLL_BAR_WIDTH;
            scroll.handle_min_length = (scroll.handle_min_length * SCROLL_HANDLE_SCALE).round();
            // egui dims the first and last rows of a scrolled list with a
            // fade; every row should read the same.
            scroll.fade.strength = 0.0;
            s.spacing.scroll = scroll;
        });
    }
}

/// While a sound with `left` seconds to go plays (None: its length isn't
/// known), when to look at the player again if no frame is drawn sooner: as
/// it ends (+5 ms for the callback to say so), and four times a second until
/// then, for a lost output device. eframe puts off a minimised window's
/// wake-ups to 100 ms after the last, so none comes shortly before the end.
fn next_look(left: Option<f64>) -> Duration {
    const EVERY: f64 = 0.25;
    let secs = left.filter(|l| *l < EVERY + 0.15).map_or(EVERY, |l| (l + 0.005).max(0.016));
    Duration::from_secs_f64(secs)
}

/// How many of the files after a playing one that's taken out of its playlist
/// are remembered: the first still in the results when it ends is next.
const FOLLOWERS: usize = 100;

/// Autoplay Next gives up after this many files in a row fail to play.
const MAX_NEXT_FAILS: u32 = 20;

/// A playback key's icon (`keys_ui.rs`).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Transport {
    Play,
    Pause,
    Stop,
    Previous,
    Next,
}

/// Height of the playback keys' icons, in points:
/// about the digits' height at 13 px.
const TRANSPORT_H: f32 = 9.0;

/// The icon's shapes in physical pixels, centred on (0, 0): one triangle,
/// two bars, one square, or a triangle and a bar, all `TRANSPORT_H` tall (the square a little
/// smaller, so it doesn't look bigger than the others). Bars and square sit
/// on whole pixels so their edges are sharp.
fn transport_shapes(icon: Transport, ppp: f32) -> Vec<Vec<egui::Pos2>> {
    let h = (TRANSPORT_H * ppp).round();
    let rect = |x0: f32, y0: f32, w: f32, h: f32| vec![egui::pos2(x0, y0), egui::pos2(x0 + w, y0), egui::pos2(x0 + w, y0 + h), egui::pos2(x0, y0 + h)];
    match icon {
        Transport::Play => {
            let w = (h * 0.87).round();
            vec![vec![egui::pos2(-w / 2.0, -h / 2.0), egui::pos2(w / 2.0, 0.0), egui::pos2(-w / 2.0, h / 2.0)]]
        }
        Transport::Pause => {
            let bar = (h * 0.32).round().max(1.0);
            let gap = (h * 0.26).round().max(1.0);
            let x0 = -((2.0 * bar + gap) / 2.0).round();
            vec![rect(x0, -h / 2.0, bar, h), rect(x0 + bar + gap, -h / 2.0, bar, h)]
        }
        Transport::Stop => {
            let side = (h * 0.84).round();
            // x from the (whole-pixel) centre, y from the (whole-pixel) top.
            vec![rect(-(side / 2.0).round(), -h / 2.0 + ((h - side) / 2.0).floor(), side, side)]
        }
        // The phone's, at this size: the triangle points at the bar.
        Transport::Previous | Transport::Next => {
            let (bar, gap, w) = ((h * 0.2).round(), (h * 0.07).round().max(1.0), (h * 0.75).round());
            let x0 = -((bar + gap + w) / 2.0).round();
            if icon == Transport::Previous {
                let (tip, back) = (x0 + bar + gap, x0 + bar + gap + w);
                vec![rect(x0, -h / 2.0, bar, h), vec![egui::pos2(back, -h / 2.0), egui::pos2(back, h / 2.0), egui::pos2(tip, 0.0)]]
            } else {
                vec![vec![egui::pos2(x0, -h / 2.0), egui::pos2(x0 + w, 0.0), egui::pos2(x0, h / 2.0)], rect(x0 + w + gap, -h / 2.0, bar, h)]
            }
        }
    }
}

/// "0:12.345 / 0:30.000" that stands still while it counts: every digit in a
/// cell as wide as the widest one, in whole pixels. Fonts kern digits
/// (Segoe UI) or give them widths of their own.
struct Times {
    /// Each digit, and each run of what's between them, and its x.
    parts: Vec<(f32, Arc<egui::Galley>)>,
    width: f32,
}

impl Times {
    fn new(painter: &egui::Painter, text: &str, font: &FontId, color: Color32) -> Times {
        let ppp = painter.ctx().pixels_per_point();
        let lay = |s: &str| painter.layout_no_wrap(s.to_owned(), font.clone(), color);
        let px = |w: f32| (w * ppp).round() / ppp;
        let cell = px((b'0'..=b'9').map(|d| lay(&char::from(d).to_string()).size().x).fold(0.0, f32::max));
        let (mut parts, mut width) = (Vec::new(), 0.0);
        let mut rest = text;
        while let Some(first) = rest.chars().next() {
            let digit = first.is_ascii_digit();
            let end = if digit { 1 } else { rest.find(|c: char| c.is_ascii_digit()).unwrap_or(rest.len()) };
            let (part, after) = rest.split_at(end);
            let galley = lay(part);
            let w = if digit { cell } else { px(galley.size().x) };
            let inset = if digit { px((cell - galley.size().x) / 2.0) } else { 0.0 };
            parts.push((width + inset, galley));
            width += w;
            rest = after;
        }
        Times { parts, width }
    }

    fn paint(&self, painter: &egui::Painter, at: egui::Pos2) {
        for (x, galley) in &self.parts {
            painter.galley(at + Vec2::new(*x, 0.0), galley.clone(), Color32::PLACEHOLDER);
        }
    }
}

fn paint_transport(painter: &egui::Painter, center: egui::Pos2, icon: Transport, color: Color32) {
    let ppp = painter.ctx().pixels_per_point();
    // The centre on a pixel corner (or centre, for an odd height), so every
    // edge lands on the pixel grid.
    let h = (TRANSPORT_H * ppp).round();
    let snap = |v: f32| ((v * ppp - h / 2.0).round() + h / 2.0) / ppp;
    let (cx, cy) = ((center.x * ppp).round() / ppp, snap(center.y));
    for pts in transport_shapes(icon, ppp) {
        let pts = pts.into_iter().map(|q| egui::pos2(cx + q.x / ppp, cy + q.y / ppp)).collect();
        painter.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
    }
}

const DRAG_OUT_SUPPORTED: bool = cfg!(windows);
const SCROLL_HANDLE_SCALE: f32 = 1.3;
const SCROLL_BAR_WIDTH: f32 = 8.0;
/// The list's own scroll bar: as wide as the gutter on its other side.
const LIST_BAR_WIDTH: f32 = GUTTER;
/// x of the pixel column in which the list ends, given the window content's
/// right edge: the search box's right line is in it too, and the scroll bar
/// begins after it.
fn list_border_x(right: f32) -> f32 {
    right - LIST_BAR_WIDTH
}
/// Search caret height in points: the text's, and a little over.
const CARET_H: f32 = 13.0;
/// Shortest the list's scroll handle gets (egui's 12 px, 30% taller).
const SCROLL_HANDLE_MIN: f32 = 16.0;
/// Left padding of the Name column: room for the ▶ playing marker, so every
/// name starts at the same x whether or not it's playing.
const NAME_PAD: f32 = 16.0;
/// Padding between a column's border and its text.
const CELL_PAD: f32 = 6.0;
/// Rows the list moves per mouse-wheel notch (Windows' default).
const WHEEL_ROWS_PER_NOTCH: f32 = 3.0;
/// Half the width of the waveform's selection and playhead crowns.
const CROWN_HALF: f32 = 3.0;

/// The most files one drag carries: Explorer and DAWs choke on more.
const MAX_DRAG: usize = 1000;

enum DragOut {
    Files(Vec<PathBuf>),
    /// A waveform selection, exported to its own WAV when the drag starts.
    Region(PathBuf, f64, f64),
}

/// Hand a file to the OS drag-and-drop as a copy: the drop target (Explorer,
/// a DAW, a mail client...) receives its own copy of the file.
#[cfg(windows)]
fn start_os_drag(frame: &eframe::Frame, paths: Vec<PathBuf>) {
    let icon = include_bytes!("../assets/drag.png").to_vec();
    let opts = drag::Options { skip_animatation_on_cancel_or_failure: false, mode: drag::DragMode::Copy };
    let _ = drag::start_drag(frame, drag::DragItem::Files(paths), drag::Image::Raw(icon), |_, _| {}, opts);
}

#[cfg(not(windows))]
fn start_os_drag(_frame: &eframe::Frame, _paths: Vec<PathBuf>) {}

/// A small square with an × (remove) or + (add) in it, for list entries.
/// The Folders and Bookmarks windows' last row: Browse…, an entry box and
/// a + square. Returns a folder picked, or typed and confirmed with + or
/// Enter (only if it exists).
fn folder_entry_row(ui: &mut egui::Ui, p: Palette, input: &mut String, id: &str) -> Option<PathBuf> {
    let small = FontId::proportional(12.0);
    ui.horizontal(|ui| {
        // Never under test: a stray click there opened a real window.
        if ui.button("Browse…").clicked()
            && !cfg!(test)
            && let Some(dir) = rfd::FileDialog::new().pick_folder()
        {
            return Some(dir);
        }
        // An obvious entry box: its own fill and outline (blue while
        // typing), "…" until something is typed.
        let id = egui::Id::unique(id);
        let focused = ui.memory(|m| m.focused()) == Some(id);
        let te = ui.add(
            egui::TextEdit::singleline(input)
                .id(id)
                .hint_text("…")
                .font(small)
                .frame(
                    egui::Frame::new()
                        .fill(p.status_bg)
                        .stroke(Stroke::new(1.0, if focused { p.sel_border } else { p.dim.gamma_multiply(0.6) }))
                        .corner_radius(1)
                        .inner_margin(egui::Margin::symmetric(4, 1)),
                )
                .desired_width(74.0),
        );
        let enter = te.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        if icon_square(ui, p, true).on_hover_text("Add this folder").clicked() || enter {
            let pb = PathBuf::from(input.trim());
            if pb.is_dir() {
                return Some(pb);
            }
        }
        None
    })
    .inner
}

/// A bookmark's key in a 13 px square like the × and + squares: its digit,
/// or "·" for none. Click for a menu of keys.
fn key_square(ui: &mut egui::Ui, p: Palette, key: Option<u8>) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(13.0), Sense::click());
    let ppp = ui.ctx().pixels_per_point();
    let snap = |v: f32| ((v * ppp).round() + 0.5) / ppp;
    let r = egui::Rect::from_min_max(egui::pos2(snap(rect.left()), snap(rect.top())), egui::pos2(snap(rect.right()), snap(rect.bottom())));
    let hot = resp.hovered();
    let (fill, edge, mark) = if hot { (p.hover, p.dim, p.text) } else { (Color32::TRANSPARENT, p.dim.gamma_multiply(0.6), p.text) };
    let painter = ui.painter();
    painter.rect(r, 1.0, fill, Stroke::new(1.0 / ppp, edge), egui::StrokeKind::Middle);
    let label = key.map_or("·".to_string(), key_label);
    painter.text(r.center(), egui::Align2::CENTER_CENTER, label, FontId::proportional(11.0), if key.is_some() { mark } else { p.dim });
    let hover = key.map_or("No key: click to set one".to_string(), |k| format!("Ctrl+{}: click to change", key_label(k)));
    resp.on_hover_text(hover).on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A 13 px square like the × and + squares, with a tick in it while `on`:
/// the Folders window's on/off switch for a folder.
fn tick_square(ui: &mut egui::Ui, p: Palette, on: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(13.0), Sense::click());
    let ppp = ui.ctx().pixels_per_point();
    let snap = |v: f32| ((v * ppp).round() + 0.5) / ppp;
    let r = egui::Rect::from_min_max(egui::pos2(snap(rect.left()), snap(rect.top())), egui::pos2(snap(rect.right()), snap(rect.bottom())));
    let hot = resp.hovered();
    let (fill, edge) = if hot { (p.hover, p.dim) } else { (Color32::TRANSPARENT, p.dim.gamma_multiply(0.6)) };
    let painter = ui.painter();
    painter.rect(r, 1.0, fill, Stroke::new(1.0 / ppp, edge), egui::StrokeKind::Middle);
    if on {
        let c = r.center();
        let pts = vec![c + Vec2::new(-3.0, 0.0), c + Vec2::new(-1.0, 2.5), c + Vec2::new(3.0, -2.5)];
        painter.add(egui::Shape::line(pts, Stroke::new(1.0, p.text)));
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn icon_square(ui: &mut egui::Ui, p: Palette, plus: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(13.0), Sense::click());
    let ppp = ui.ctx().pixels_per_point();
    let snap = |v: f32| ((v * ppp).round() + 0.5) / ppp; // centre of a physical pixel
    let r = egui::Rect::from_min_max(egui::pos2(snap(rect.left()), snap(rect.top())), egui::pos2(snap(rect.right()), snap(rect.bottom())));
    let hot = resp.hovered();
    let (fill, edge, mark) = if hot { (p.hover, p.dim, p.text) } else { (Color32::TRANSPARENT, p.dim.gamma_multiply(0.6), p.dim) };
    let painter = ui.painter();
    painter.rect(r, 1.0, fill, Stroke::new(1.0 / ppp, edge), egui::StrokeKind::Middle);
    let s = Stroke::new(1.0, mark);
    if plus {
        // On pixel centres, so both bars are one crisp pixel.
        let c = egui::pos2(snap(r.center().x - 0.5), snap(r.center().y - 0.5));
        let d = 3.0;
        painter.line_segment([c - Vec2::new(d, 0.0), c + Vec2::new(d + 1.0 / ppp, 0.0)], s);
        painter.line_segment([c - Vec2::new(0.0, d), c + Vec2::new(0.0, d + 1.0 / ppp)], s);
    } else {
        let (c, d) = (r.center(), 2.5);
        painter.line_segment([c + Vec2::new(-d, -d), c + Vec2::new(d, d)], s);
        painter.line_segment([c + Vec2::new(-d, d), c + Vec2::new(d, -d)], s);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Open the file's folder in Explorer with the file selected.
#[cfg(windows)]
fn reveal_in_explorer(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    // Explorer parses its own command line: the path must be quoted after
    // the comma (a quoted "/select,..." breaks on commas in names).
    // Windows paths can't contain '"', so this quoting is safe.
    // The new explorer.exe hands the request to the running shell process,
    // which Windows won't let take the foreground from us unless we allow
    // it; without this the window opens behind Totems.
    if cfg!(test) {
        return Ok(()); // no Explorer windows from a test
    }
    // SAFETY: plain Win32 call with no pointers.
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(
            windows_sys::Win32::UI::WindowsAndMessaging::ASFW_ANY,
        );
    }
    std::process::Command::new("explorer").raw_arg(format!("/select,\"{}\"", path.display())).spawn().map(drop)
}

#[cfg(not(windows))]
fn reveal_in_explorer(path: &std::path::Path) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(path);
    std::process::Command::new("xdg-open").arg(dir).spawn().map(drop)
}

/// The result row showing `path`, if the current results include it.
enum Reselect {
    /// The selected file is still indexed: its row in these results, if any.
    Same(Option<usize>),
    /// It's gone from the index: the row that now sits where it was.
    Gone(Option<usize>),
}

fn reselect_row(ix: &crate::index::Index, results: &[u32], path: &std::path::Path, old: Option<usize>) -> Reselect {
    match ix.find(path) {
        Some(id) => Reselect::Same(results.iter().position(|&r| r == id as u32)),
        None => Reselect::Gone(old.filter(|_| !results.is_empty()).map(|r| r.min(results.len() - 1))),
    }
}

fn row_of(ix: &crate::index::Index, results: &[u32], path: &std::path::Path) -> Option<usize> {
    let id = ix.find(path)?;
    results.iter().position(|&x| x as usize == id)
}

/// The status bar while a scan runs. The folder count moves even on drives
/// with no audio, so a long scan never looks stuck.
fn indexing_text(ix: &Indexer) -> String {
    format!(
        "Indexing… {} files in {} folders",
        fmt_int(ix.scanned.load(Relaxed) as u64),
        fmt_int(ix.scanned_dirs.load(Relaxed) as u64)
    )
}

/// Take Tab (or Shift+Tab) from egui, which would move the keyboard to the
/// next widget. It has seen the key by the time we do, so its move is called
/// off too: consuming the key alone left the volume fader with the arrow
/// keys. Returns whether it was pressed.
fn cancel_tab(ctx: &egui::Context) -> bool {
    let tab = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Tab));
    if tab {
        ctx.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
    }
    tab
}

/// Take the keyboard back from the main window's own widgets (the volume
/// fader, the waveform, a row): they have no use for it, and while one has it
/// the list's keys do nothing. Text boxes, menus and dialogs keep it.
fn free_keyboard(ctx: &egui::Context, search_id: egui::Id) {
    if let Some(id) = ctx.memory(|m| m.focused())
        && id != search_id
        && egui::TextEdit::load_state(ctx, id).is_none()
        && ctx.read_response(id).is_some_and(|r| r.layer_id.order == egui::Order::Background)
    {
        ctx.memory_mut(|m| m.surrender_focus(id));
    }
}

fn new_name_id() -> egui::Id {
    egui::Id::unique("playlist-new-name")
}

/// Width of Ctrl+P's "New…" name box.
const NEW_NAME_W: f32 = 140.0;

/// Most files Ctrl+Shift+P adds at once (an empty search is everything).
const MAX_PLAYLIST_ADD: usize = 100_000;

/// Tab after a `pl:` word at the end of the query: fill in the playlists
/// whose names start with what's typed after the last `;` (all of them
/// after a bare `pl:`), skipping ones already named. None: not in a `pl:`
/// word. Err: nothing to fill in.
fn complete_playlists(q: &str, pls: &Playlists) -> Option<Result<String, String>> {
    let lower = q.to_ascii_lowercase();
    let start = lower.rmatch_indices("pl:").map(|(i, _)| i).find(|&i| {
        i == 0 || q[..i].ends_with(|c: char| c.is_whitespace() || matches!(c, '<' | '!' | '|'))
    })?;
    let tail = &q[start + 3..];
    let quoted = tail.starts_with('"');
    let body = tail.trim_start_matches('"');
    let finished = if quoted { body.contains('"') } else { body.contains(char::is_whitespace) };
    if finished {
        return None; // a finished word, not the one being typed
    }
    let mut names: Vec<String> = body.split(';').map(|s| s.trim().to_string()).collect();
    let partial = names.pop().unwrap_or_default();
    names.retain(|n| !n.is_empty());
    let have = |n: &str| names.iter().any(|h| crate::index::lower(h) == crate::index::lower(n));
    let fill: Vec<String> = pls.names_starting(&partial).into_iter().filter(|n| !have(n)).map(String::from).collect();
    if fill.is_empty() {
        return Some(Err(if pls.lists.is_empty() {
            "No playlists yet: Ctrl+P adds the selected files".to_string()
        } else if partial.is_empty() {
            "Every playlist is in already".to_string()
        } else {
            format!("No playlist starts with \"{partial}\"")
        }));
    }
    names.extend(fill);
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    Some(Ok(format!("{}{}", &q[..start], playlist_query(&refs))))
}

fn select_all(ctx: &egui::Context, id: egui::Id, text: &str) {
    if let Some(mut st) = egui::TextEdit::load_state(ctx, id) {
        let n = text.chars().count();
        st.cursor.set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(0),
            egui::text::CCursor::new(n),
        )));
        st.store(ctx, id);
    }
    ctx.memory_mut(|m| m.request_focus(id));
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        // The list scrolls in whole rows: take wheel events over it before
        // egui's smooth scrolling sees them, and turn them into row steps.
        if let Some(list) = self.list_rect {
            let pos = raw
                .events
                .iter()
                .rev()
                .find_map(|e| if let Event::PointerMoved(p) = e { Some(*p) } else { None })
                .or_else(|| ctx.input(|i| i.pointer.latest_pos()));
            if pos.is_some_and(|p| wheel_over_list(ctx, list, p)) {
                let is_list_wheel =
                    |e: &Event| matches!(e, Event::MouseWheel { modifiers, .. } if !modifiers.command && !modifiers.ctrl);
                let wheel: Vec<Event> = raw.events.iter().filter(|e| is_list_wheel(e)).cloned().collect();
                if !wheel.is_empty() {
                    raw.events.retain(|e| !is_list_wheel(e));
                    self.list_wheel_rows -= wheel_steps(&wheel, &mut self.list_wheel_acc, WHEEL_ROWS_PER_NOTCH, ROW_H);
                }
            }
        }
        // [Liam] The wheel over the waveform zooms it: along the time axis,
        // with Ctrl in height, with Shift it slides a zoomed view.
        if let Some(wave) = self.wave_rect {
            let pos = raw
                .events
                .iter()
                .rev()
                .find_map(|e| if let Event::PointerMoved(p) = e { Some(*p) } else { None })
                .or_else(|| ctx.input(|i| i.pointer.latest_pos()));
            if pos.is_some_and(|p| wheel_over_list(ctx, wave, p)) {
                raw.events.retain(|e| {
                    let Event::MouseWheel { unit, delta, modifiers, .. } = e else { return true };
                    let notches = |d: f32| match unit {
                        egui::MouseWheelUnit::Line => d,
                        egui::MouseWheelUnit::Point => d / WHEEL_POINTS_PER_STEP,
                        egui::MouseWheelUnit::Page => d * 10.0,
                    };
                    let slot = if modifiers.command || modifiers.ctrl { 1 } else if modifiers.shift { 2 } else { 0 };
                    self.wave_wheel[slot] += notches(delta.y);
                    // A sideways wheel or trackpad slides too.
                    self.wave_wheel[2] += notches(delta.x);
                    false
                });
            }
        }
        if std::mem::take(&mut self.release_pointer) {
            let pos = raw
                .events
                .iter()
                .rev()
                .find_map(|e| if let Event::PointerMoved(p) = e { Some(*p) } else { None })
                .unwrap_or_default();
            raw.events.push(Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            });
            raw.events.push(Event::PointerGone);
        }
    }

    /// What has to go on without a window to see it in. eframe calls this
    /// before every `ui`, and alone while the window is minimised.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.player.poll();
        if ctx.input(|i| !i.raw.focused || i.viewport().minimized == Some(true)) {
            // Another program came to the front with the button held; it has
            // the release too. Minimised, no frame is drawn to notice it.
            (self.lift, self.slip) = (None, None);
            self.scrub.end(Instant::now());
        }
        self.autoplay_next();
        self.level(ctx);
        if self.player.state() == State::Playing {
            ctx.request_repaint_after(next_look(self.player.time_left()));
        }
        // No phone is told anything until this file can be read.
        if self.cfg.sync_on && self.ticked_unread().is_some() {
            self.pump_playlists();
            self.pump_sync(ctx);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.styled != Some(self.cfg.dark) {
            self.styled = Some(self.cfg.dark);
            self.apply_style(&ctx);
        }
        let p = self.pal();
        let search_id = egui::Id::unique("search");

        let focused = ctx.input(|i| i.focused);
        if focused && !self.window_focused {
            // Back from another app: it may have changed the playlists
            // (a DAW, a synced folder).
            self.reload_playlists();
        }
        self.window_focused = focused;
        self.pump_playlists();
        self.pump_export();
        self.pump_sync(&ctx);
        if self.pl_menu.is_some() {
            self.playlist_menu_keys(&ctx);
        } else {
            free_keyboard(&ctx, search_id);
            if keyboard_is_ours(&ctx, search_id) {
                self.handle_keys(&ctx, search_id);
            }
        }
        self.pump_search();
        if let Some(e) = self.indexer.take_save_error() {
            self.notice = Some(Notice::error(format!("Couldn't save the index ({e}). Trying again later.")));
        }

        egui::Panel::top("menu")
            .frame(egui::Frame::new().fill(p.bg).inner_margin(egui::Margin::symmetric(2, 1)))
            .show(ui, |ui| self.menu(ui));
        // View › Spectrum or Album Artwork. Switched off there is nothing of
        // either. After the keys and the menu, before the list: it's there in
        // the same frame.
        let had = self.has_section();
        if self.cfg.spectrum != self.spectrum.is_some() {
            self.player.shared.tap.set_on(self.cfg.spectrum);
            self.spectrum = self.cfg.spectrum.then(|| Box::new(Spectrum::new(&ctx, self.player.out_rate)));
        }
        if self.cfg.artwork != self.artwork.is_some() {
            self.artwork = self.cfg.artwork.then(|| Artwork::new(&ctx));
        }
        if had != self.has_section() && self.sel_rect.is_some() && self.sel_row.is_some() {
            self.scroll_to = self.sel_row; // it mustn't pop up over the selected row
        }
        // [Liam] No egui separator under the search panel: over the headings
        // it doubled their black top line. Grey panel meets grey gutter and
        // scroll column with no line, like the rest of the frame.
        let search_top = egui::Panel::top("search")
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(p.frame_bg).inner_margin(egui::Margin { left: GUTTER as i8, right: LIST_BAR_WIDTH as i8, top: 3, bottom: 4 }))
            .show(ui, |ui| {
                // Pencil-thin black, like every other line, focused or not.
                let border = p.header_border;
                heading(ui, p.text);
                // egui's caret is a full line tall and 1 point wide (a soft
                // ~2 px line on scaled displays). Hide it here and draw a
                // native-looking one below: one physical pixel, text height.
                ui.visuals_mut().text_cursor.stroke = Stroke::NONE;
                // egui would still blink its hidden caret, scheduling its own
                // wake-ups out of phase with ours (up to 4 frames/s idle).
                ui.visuals_mut().text_cursor.blink = false;
                // The box's fill goes in here once its outline is known,
                // under the text: whole pixels, exactly inside the outline.
                // egui's own fill has fractional edges, which at 100 % left
                // a dark row above the top line (it read as a smudge).
                let fill_slot = ui.painter().add(egui::Shape::Noop);
                // Several pasted paths: a wider gap after each, for the blue
                // bar painted below. The text itself is untouched, so a copy
                // from the box never carries a divider.
                let mut gaps = Vec::new();
                let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, _wrap: f32| {
                    let (job, at) = search_job(text.as_str(), FontId::proportional(SEARCH_FONT));
                    gaps = at;
                    ui.fonts_mut(|f| f.layout_job(job))
                };
                // [Liam 2026-12-27] The ">" stands over the N of "Name", and
                // the text starts as far right of it as the box's left line
                // is left of it. (By their ink: both letters have a bearing.)
                let ink = |text: &str, font: FontId| ui.painter().layout_no_wrap(text.into(), font, p.header_text).mesh_bounds;
                let (prompt_ink, box_left) = (ink(">", FontId::proportional(PROMPT_FONT)), ui.available_rect_before_wrap().left());
                let prompt_left = self.name_head_x.map_or(box_left + 5.0, |x| x + ink("N", FontId::proportional(SUB_FONT)).left());
                let prompt_gap = (prompt_left - box_left - 1.0).max(0.0);
                let text_left = (prompt_gap + prompt_ink.width() + prompt_gap).round().clamp(0.0, 100.0) as i8;
                let out = egui::TextEdit::singleline(&mut self.query)
                        .id(search_id)
                        .layouter(&mut layouter)
                        .desired_width(f32::INFINITY)
                        .font(FontId::proportional(SEARCH_FONT))
                        // Padding goes on the frame: with a custom frame egui
                        // ignores `.margin()`, which left the text and caret
                        // touching the border.
                        .frame(
                            egui::Frame::new()
                                // Room for the outline, which is drawn below.
                                .stroke(Stroke::new(1.0, Color32::TRANSPARENT))
                                .fill(Color32::TRANSPARENT)
                                // Left room for the ">" prompt.
                                .inner_margin(egui::Margin { left: text_left, right: 6, top: 3, bottom: 3 }),
                        )
                    .show(ui);
                let resp = out.response.response.clone();
                // Outline: one physical pixel, snapped (egui's own 1 pt stroke
                // is a 2 px blur). [Liam] Its sides are the two pixel columns
                // in which the list below begins and ends.
                {
                    let ppp = ui.ctx().pixels_per_point();
                    let (start, end) = (|v: f32| ((v * ppp).round() + 0.5) / ppp, |v: f32| ((v * ppp).round() - 0.5) / ppp);
                    let r = resp.rect;
                    let outline = egui::Rect::from_min_max(egui::pos2(end(r.left()), start(r.top())), egui::pos2(start(r.right()), end(r.bottom())));
                    ui.painter().set(fill_slot, egui::Shape::rect_filled(outline.expand(0.5 / ppp), 0.0, p.search_bg));
                    ui.painter().rect_stroke(outline, 0.0, Stroke::new(1.0 / ppp, border), egui::StrokeKind::Middle);
                }
                // [Liam] A blue bar between pasted paths, pencil thin, as tall
                // as the caret, in the middle of the widened gap.
                {
                    let ppp = ui.ctx().pixels_per_point();
                    let painter = ui.painter().with_clip_rect(out.text_clip_rect);
                    for &(from, to) in &gaps {
                        // From the closing quote to the next opening one.
                        let edge = |n: usize| out.galley.pos_from_cursor(egui::text::CCursor::new(n)).center();
                        let (a, b) = (edge(from), edge(to));
                        let x = (((a.x + b.x) * 0.5 + out.galley_pos.x) * ppp).floor() / ppp + 0.5 / ppp;
                        let y = a.y + out.galley_pos.y;
                        painter.line_segment(
                            [egui::pos2(x, y - CARET_H * 0.5), egui::pos2(x, y + CARET_H * 0.5)],
                            Stroke::new(1.0 / ppp, p.accent),
                        );
                    }
                }
                self.paint_caret(ui, &out, p.text);
                // A static blue ">" prompt at the start of the box: a mark, a
                // little bigger than the text.
                ui.painter().text(
                    egui::pos2(prompt_left - prompt_ink.left(), resp.rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    ">",
                    FontId::proportional(PROMPT_FONT),
                    p.header_text,
                );
                if resp.clicked() || resp.gained_focus() {
                    self.list_focus = false;
                }
                // The search box owns the keyboard, like a launcher: take focus
                // back whenever nothing else (a dialog, a menu) wants it.
                let window_focused = ctx.input(|i| i.focused);
                let free = ctx.memory(|m| m.focused().is_none());
                if window_focused
                    && free
                    && !self.show_folders
                    && !self.show_bookmarks
                    && !self.show_playlists
                    && !self.export.open
                    && !self.sync.open
                    && self.pl_menu.is_none()
                    && !egui::Popup::is_any_open(&ctx)
                {
                    resp.request_focus();
                }
            })
            .response
            .rect
            .top();
        // [Liam] A crisp edge between the menu bar and the grey search panel:
        // the panel's fill starts a fraction of a pixel into a row, which
        // blended it. Repaint the rows either side of the nearest boundary.
        {
            let ppp = ctx.pixels_per_point();
            let edge = (search_top * ppp).round();
            let x = ctx.content_rect().x_range();
            let rows = |a: f32, b: f32| egui::Rect::from_x_y_ranges(x, (a / ppp)..=(b / ppp));
            ui.painter().rect_filled(rows(edge - 2.0, edge), 0.0, p.bg);
            ui.painter().rect_filled(rows(edge, edge + 2.0), 0.0, p.frame_bg);
        }
        // No egui separator above the status bar: the waveform's own bottom
        // line (`wave_frame`) is the only one there.
        egui::Panel::bottom("status")
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(p.frame_bg).inner_margin(egui::Margin::symmetric(0, 3)))
            .show(ui, |ui| self.status(ui));
        // The waveform's height is dragged at its top edge. egui would draw
        // that edge itself, unsnapped and thicker when hovered: switch its
        // lines off for the panel; `wave_frame` draws a black one instead
        // (hovering only changes the cursor).
        let saved = ui.style().clone();
        let w = &mut ui.style_mut().visuals.widgets;
        (w.noninteractive.bg_stroke, w.hovered.fg_stroke, w.active.fg_stroke) = (Stroke::NONE, Stroke::NONE, Stroke::NONE);
        // (egui keeps the height by this name. It was "wave" until 2026-12-27:
        // with the new look everyone's strip is `WAVE_H` high, once.)
        let wave = egui::Panel::bottom("waveform")
            .resizable(true)
            .show_separator_line(false)
            .default_size(WAVE_H)
            .size_range(WAVE_H_MIN..=WAVE_H_MAX)
            .frame(egui::Frame::new().fill(p.bg))
            .show(ui, |ui| self.waveform(ui));
        ui.set_style(saved);
        self.level(&ctx);
        egui::CentralPanel::default().frame(egui::Frame::new().fill(p.list_bg)).show(ui, |ui| self.table(ui));
        self.section_ui(ui, wave.response.rect);
        self.wave_frame(ui, wave.response.rect);

        if self.show_folders {
            self.folders_window(&ctx);
        }
        if self.show_bookmarks {
            self.bookmarks_window(&ctx);
        }
        if self.show_playlists {
            self.playlists_window(&ctx);
        }
        if self.export.open {
            self.export_window(&ctx);
        }
        if self.sync.open {
            self.sync_window(&ctx);
        }
        if self.pl_menu.is_some() {
            self.playlist_menu(&ctx);
        }
        if self.show_help {
            self.help_window(&ctx);
        }

        self.other_text = !keyboard_is_ours(&ctx, search_id);

        if let Some(d) = self.drag_out.take() {
            let file = match d {
                DragOut::Files(f) => Ok(f),
                DragOut::Region(p, a, b) => crate::region::export(&p, a, b).map(|f| vec![f]),
            };
            match file {
                Ok(f) => start_os_drag(frame, f),
                Err(e) => self.notice = Some(Notice::error(format!("Couldn't export selection: {e}"))),
            }
            self.release_pointer = true;
            ctx.request_repaint();
        }

        let title = if self.query.is_empty() { APP_NAME.to_string() } else { format!("{} - {APP_NAME}", self.query) };
        if title != self.last_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }
        if self.player.state() == State::Playing {
            // Redraw as often as the playhead moves a whole pixel, 10–60 Hz.
            let width = ctx.content_rect().width().max(100.0) as f64;
            let dur = self.player.info().and_then(|i| i.duration).unwrap_or(1.0);
            let mut ms = (dur / width * 1000.0).clamp(16.0, 100.0);
            // The audio callback never wakes the UI, so wake when the sound
            // ends (+5 ms for the callback to post its End).
            // Never faster than 60 Hz: a sound that outlasts its header's
            // length (chained Ogg, MP3 without a Xing header) has 0 s left
            // until its real end, which made this 5 ms (200 Hz).
            if let Some(left) = self.player.time_left() {
                ms = ms.min(left * 1000.0 + 5.0).max(16.0);
            }
            ctx.request_repaint_after(Duration::from_millis(ms as u64));
        } else if self.indexer.scanning.load(Relaxed) {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, "config", &self.cfg);
        self.backup.save(&self.cfg);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.export.stop();
        self.sync.stop();
        self.pl_io.finish(Duration::from_secs(3));
        // eframe has just called `save`.
        self.backup.finish(Duration::from_secs(3));
        crate::region::cleanup(crate::region::GRACE);
    }
}

// ------------------------------------------------------------- formatting

pub fn fmt_int(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn fmt_size(b: u64) -> String {
    format!("{} KB", fmt_int(b.div_ceil(1024)))
}

/// Local date and time to the minute. Converting to local time asks the OS
/// for the time zone (~0.8 µs, for every visible row every frame), so
/// minutes already shown are remembered.
fn fmt_date(t: i64) -> String {
    thread_local! {
        static SEEN: std::cell::RefCell<std::collections::HashMap<i64, String>> = Default::default();
    }
    let minute = t.div_euclid(60);
    SEEN.with_borrow_mut(|seen| {
        if seen.len() > 4096 {
            seen.clear();
        }
        seen.entry(minute).or_insert_with(|| fmt_date_uncached(minute * 60)).clone()
    })
}

fn fmt_date_uncached(t: i64) -> String {
    use chrono::TimeZone;
    match chrono::Local.timestamp_opt(t, 0) {
        chrono::LocalResult::Single(d) | chrono::LocalResult::Ambiguous(d, _) => d.format("%Y-%m-%d %H:%M").to_string(),
        _ => String::new(),
    }
}

fn fmt_len(secs: f64) -> String {
    let ms = (secs * 1000.0).round() as u64;
    let (h, m, s, ms) = (ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}.{:03}", ms) }
}

fn fmt_time(secs: f64) -> String {
    fmt_len(secs.max(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn formatting() {
        assert_eq!(fmt_int(1234567), "1,234,567");
        assert_eq!(fmt_int(12), "12");
        assert_eq!(fmt_size(1), "1 KB");
        assert_eq!(fmt_size(2_000_000), "1,954 KB");
        assert_eq!(fmt_len(4.5123), "0:04.512");
        assert_eq!(fmt_len(3725.0), "1:02:05");
    }

    fn key(key: Key, modifiers: Modifiers) -> Event {
        Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
    }

    /// Run one egui frame with `events` and return `consume_seek`'s result.
    fn seek_for(events: Vec<Event>) -> Option<f64> {
        let ctx = egui::Context::default();
        let mut got = None;
        let raw = egui::RawInput { events, ..Default::default() };
        let _ = ctx.run_ui(raw, |ui| got = consume_seek(ui.ctx()));
        got
    }

    #[test]
    fn shift_arrow_seeks_five_seconds() {
        assert_eq!(seek_for(vec![key(Key::ArrowRight, Modifiers::SHIFT)]), Some(5.0));
        assert_eq!(seek_for(vec![key(Key::ArrowLeft, Modifiers::SHIFT)]), Some(-5.0));
        assert_eq!(seek_for(vec![key(Key::ArrowRight, Modifiers::NONE)]), Some(1.0));
        assert_eq!(seek_for(vec![key(Key::ArrowLeft, Modifiers::NONE)]), Some(-1.0));
        assert_eq!(seek_for(vec![]), None);
    }

    pub fn wheel(unit: egui::MouseWheelUnit, y: f32) -> Event {
        Event::MouseWheel {
            unit,
            delta: Vec2::new(0.0, y),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: Modifiers::NONE,
        }
    }

    #[test]
    fn fader_law_round_trips_and_rises() {
        assert_eq!((fader_db(0.0), fader_db(1.0)), (MIN_DB, MAX_DB));
        assert_eq!(fader_db(0.7), 0.0);
        assert_eq!((fader_db(f32::NAN), fader_pos(f32::NAN)), (MIN_DB, 0.7));
        let mut last = f32::NEG_INFINITY;
        for i in 0..=1000 {
            let t = i as f32 / 1000.0;
            let db = fader_db(t);
            assert!(db >= last, "rises at {t}");
            assert!((fader_pos(db) - t).abs() < 1e-5, "inverse at {t}");
            last = db;
        }
    }

    #[test]
    fn one_wheel_notch_is_one_volume_step() {
        use egui::MouseWheelUnit::*;
        let mut acc = 0.0;
        assert_eq!(wheel_steps(&[wheel(Line, 1.0)], &mut acc, 1.0, WHEEL_POINTS_PER_STEP), 1);
        assert_eq!(wheel_steps(&[], &mut acc, 1.0, WHEEL_POINTS_PER_STEP), 0, "a notch must not keep stepping on later frames");
        assert_eq!(wheel_steps(&[wheel(Line, -1.0)], &mut acc, 1.0, WHEEL_POINTS_PER_STEP), -1);
        // Trackpad: small point deltas add up to one step.
        let quarter = WHEEL_POINTS_PER_STEP / 4.0;
        assert_eq!(wheel_steps(&[wheel(Point, quarter), wheel(Point, quarter)], &mut acc, 1.0, WHEEL_POINTS_PER_STEP), 0);
        assert_eq!(wheel_steps(&[wheel(Point, quarter), wheel(Point, quarter)], &mut acc, 1.0, WHEEL_POINTS_PER_STEP), 1);
        assert!(acc.abs() < 1e-6);
    }

    #[test]
    fn row_of_finds_the_playing_file_in_results() {
        use crate::index::{Index, RawEntry};
        let e = |name: &str| RawEntry { dir: 0, name: name.into(), size: 1, mtime: 1 };
        let ix = Index::build(vec!["/s".into()], vec![e("a.wav"), e("b.wav"), e("c.wav")]);
        let p = |n: &str| std::path::Path::new("/s").join(n);
        // Results in a different order, without a.wav.
        let results = [2u32, 1];
        assert_eq!(row_of(&ix, &results, &p("b.wav")), Some(1));
        assert_eq!(row_of(&ix, &results, &p("c.wav")), Some(0));
        assert_eq!(row_of(&ix, &results, &p("a.wav")), None, "filtered out");
        assert_eq!(row_of(&ix, &results, &p("zzz.wav")), None, "not indexed");
    }

    #[test]
    fn index_refresh_does_not_scroll() {
        let mut s = ScrollIntent::default();
        s.sent(1, true); // first query
        assert!(s.arrived(1));
        s.sent(2, false); // file changed on disk
        assert!(!s.arrived(2));
        // A user change coalesced into a later refresh still scrolls once.
        s.sent(3, true);
        s.sent(4, false);
        assert!(s.arrived(4));
        assert!(!s.arrived(5));
    }

    /// B2: with the Folders path box focused, Enter must add the folder and
    /// Space must type, not play.
    #[test]
    fn shortcuts_leave_other_text_fields_alone() {
        let ctx = egui::Context::default();
        let (search, other) = (egui::Id::unique("search"), egui::Id::unique("folder-path"));
        let mut text = String::new();
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.add(egui::TextEdit::singleline(&mut text).id(other)).request_focus();
        });
        let raw = egui::RawInput { events: vec![Event::Text(" ".into()), key(Key::Enter, Modifiers::NONE)], ..Default::default() };
        let mut lost = false;
        let _ = ctx.run_ui(raw, |ui| {
            if keyboard_is_ours(ui.ctx(), search) {
                // What handle_keys does with these keys.
                ui.ctx().input_mut(|i| {
                    i.consume_key(Modifiers::NONE, Key::Enter);
                    i.events.retain(|e| !matches!(e, Event::Text(t) if t == " "));
                });
            }
            lost = ui.add(egui::TextEdit::singleline(&mut text).id(other)).lost_focus();
        });
        assert_eq!(text, " ", "Space must type into the path box");
        assert!(lost, "Enter must reach the path box");
        ctx.memory_mut(|m| m.request_focus(search));
        assert!(keyboard_is_ours(&ctx, search), "the search box doesn't block shortcuts");
    }

    /// B3: the wheel over a window floating above the list (Folders, Help)
    /// scrolls that window, not the list underneath.
    #[test]
    fn wheel_over_a_window_is_not_the_lists() {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(800.0, 600.0));
        for _ in 0..2 {
            let raw = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            let _ = ctx.run_ui(raw, |ui| {
                egui::Window::new("Folders").fixed_pos(egui::pos2(100.0, 100.0)).fixed_size(Vec2::splat(200.0)).show(ui.ctx(), |ui| {
                    ui.label("x");
                });
            });
        }
        assert!(!wheel_over_list(&ctx, screen, egui::pos2(150.0, 150.0)), "inside the window");
        assert!(wheel_over_list(&ctx, screen, egui::pos2(600.0, 500.0)), "plain list");
        assert!(!wheel_over_list(&ctx, screen, egui::pos2(900.0, 500.0)), "outside the list");
    }

    /// B4: past 16.7M points an f32 can't hold every whole number, so with
    /// more than ~880k results `top * ROW_H` can come back 1 point short and
    /// the list snapped up a row (hiding the selected row at the bottom).
    #[test]
    fn huge_lists_keep_their_top_row() {
        let view = 30.0 * ROW_H;
        let total = 1_000_001;
        let mut bad = Vec::new();
        for top in 880_000..999_000 {
            let offset = top as f32 * ROW_H; // what the scroll area stores
            if list_top_row(offset, view, total, 0, None) != top || !on_row_grid(offset) {
                bad.push(top);
            }
        }
        assert!(bad.is_empty(), "{} rows drift, e.g. {:?}", bad.len(), &bad[..bad.len().min(5)]);
    }

    #[test]
    fn list_scrolls_in_whole_rows() {
        let h = ROW_H;
        let view = 10.0 * h + 10.0; // 10 full rows and part of an 11th
        let total = 101; // 100 results + the spacer row
        assert_eq!(list_top_row(0.0, view, total, 0, None), 0);
        assert_eq!(list_top_row(3.5 * h, view, total, 0, None), 3, "a part-row at the top is dropped");
        assert_eq!(list_top_row(0.0, view, total, 3, None), 3, "one wheel notch down");
        assert_eq!(list_top_row(1.0 * h, view, total, -3, None), 0, "can't scroll above the top");
        // Keyboard: the row ends up fully visible, moving as little as possible.
        assert_eq!(list_top_row(0.0, view, total, 0, Some(15)), 6);
        assert_eq!(list_top_row(5.0 * h, view, total, 0, Some(2)), 2);
        assert_eq!(list_top_row(5.0 * h, view, total, 0, Some(9)), 5, "already visible: no move");
        // The end: the last result (99) is fully visible and the top is still a whole row.
        let end = list_top_row(0.0, view, total, 1_000, None);
        assert_eq!(end, 90);
        assert!(end + 10 > 99);
        assert_eq!(list_top_row(0.0, view, total, 0, Some(99)), 90);
        // 10.2 rows of view: max offset is 90.8 rows, so the limit is 90,
        // never rounded up to 91 (egui would clamp that off the row grid).
        assert_eq!(list_geom(10.2 * h, total).1, 90);
        // Fewer results than fit: never scrolls.
        assert_eq!(list_top_row(0.0, view, 4, 3, None), 0);
        // A wheel notch over the list is 3 rows; trackpad points add up per row.
        let mut acc = 0.0;
        assert_eq!(wheel_steps(&[wheel(egui::MouseWheelUnit::Line, -1.0)], &mut acc, WHEEL_ROWS_PER_NOTCH, ROW_H), -3);
        assert_eq!(wheel_steps(&[wheel(egui::MouseWheelUnit::Point, -ROW_H)], &mut acc, WHEEL_ROWS_PER_NOTCH, ROW_H), -1);
    }

    /// Scrolled to its end the list stays there, the last result in full view.
    #[test]
    fn the_list_scrolls_to_its_very_end() {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(300.0, 10.2 * ROW_H));
        let (results, mut view) = (100, screen.height());
        for _ in 0..3 {
            let end = list_geom(view, results + 1).1 as f32 * ROW_H;
            let raw = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            let _ = ctx.run_ui(raw, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let table = TableBuilder::new(ui).column(Column::remainder()).vertical_scroll_offset(end);
                let out = table.body(|body| {
                    body.rows(ROW_H, results + 1, |mut row| {
                        if row.index() >= results {
                            return blank_row(row);
                        }
                        row.col(|_| {});
                    });
                });
                view = out.inner_rect.height();
                assert_eq!(out.state.clamped_offset().y, end);
                assert!(results as f32 * ROW_H <= end + view, "the last result is cut off");
            });
        }
    }

    #[test]
    fn scroll_bar_maps_to_whole_rows() {
        let (track_top, track_h) = (100.0, 400.0);
        let (total, view_rows) = (1_000_001, 30); // a million results + spacer
        let max_top = total - view_rows;
        let (y0, len) = bar_handle(track_top, track_h, 0, max_top, view_rows, total);
        assert_eq!(y0, track_top);
        assert_eq!(len, SCROLL_HANDLE_MIN, "huge lists get the minimum, not a sliver");
        let (y_end, _) = bar_handle(track_top, track_h, max_top, max_top, view_rows, total);
        assert_eq!(y_end + len, track_top + track_h, "bottom of the track = last page");
        // Dragging the handle to where a row puts it gives that row back.
        for top in [0, 1, 12_345, max_top / 2, max_top] {
            let (y, len) = bar_handle(track_top, track_h, top, max_top, view_rows, total);
            let back = bar_top_at(y, track_top, track_h, len, max_top);
            assert!(back.abs_diff(top) <= max_top / 384 + 1, "{top} -> {back}");
        }
        assert_eq!(bar_top_at(-50.0, track_top, track_h, len, max_top), 0);
        assert_eq!(bar_top_at(10_000.0, track_top, track_h, len, max_top), max_top);
        // Short list: the handle fills the track, and nothing moves.
        let (y, len) = bar_handle(track_top, track_h, 0, 0, 30, 10);
        assert_eq!((y, len), (track_top, track_h));
    }

    /// ▶ ‖ ■ are one family: the same height at every scale, the square a
    /// little smaller, bars and square on whole pixels.
    #[test]
    fn transport_icons_match() {
        for ppp in [1.0, 1.25, 1.5, 2.0] {
            let h = (TRANSPORT_H * ppp).round();
            let span = |icon| {
                let pts: Vec<_> = transport_shapes(icon, ppp).into_iter().flatten().collect();
                let ys = pts.iter().map(|q| q.y);
                (ys.clone().fold(f32::MAX, f32::min), ys.fold(f32::MIN, f32::max), pts)
            };
            for icon in [Transport::Play, Transport::Pause, Transport::Previous, Transport::Next] {
                let (top, bottom, _) = span(icon);
                assert_eq!((top, bottom), (-h / 2.0, h / 2.0), "{icon:?} at {ppp}");
            }
            let (top, bottom, pts) = span(Transport::Stop);
            assert!(bottom - top < h && bottom - top >= h * 0.8, "stop at {ppp}");
            for icon in [Transport::Pause, Transport::Stop] {
                for q in transport_shapes(icon, ppp).into_iter().flatten() {
                    assert_eq!(q.x, q.x.round(), "{icon:?} x on a pixel at {ppp}");
                    assert_eq!(q.y + h / 2.0, (q.y + h / 2.0).round(), "{icon:?} y on a pixel at {ppp}");
                }
            }
            let _ = pts;
        }
    }

    /// Bookmarks take the lowest free key 1–10 (Ctrl+0 is 10); an 11th
    /// gets none; removing one frees its key for the next.
    #[test]
    fn bookmarks_auto_assign_keys() {
        let mut m = Vec::new();
        for i in 0..11 {
            assert!(add_bookmark(&mut m, std::path::Path::new(&format!("C:\\b{i}"))));
        }
        let keys: Vec<_> = m.iter().map(|b| b.key).collect();
        assert_eq!(&keys[..10], &(1..=10).map(Some).collect::<Vec<_>>()[..]);
        assert_eq!(keys[10], None, "only ten keys");
        assert!(!add_bookmark(&mut m, std::path::Path::new("c:\\B3\\")), "the same folder twice");
        m.remove(2); // key 3
        assert!(add_bookmark(&mut m, std::path::Path::new("C:\\new")));
        assert_eq!(m.last().unwrap().key, Some(3));
        assert_eq!(key_label(10), "0");
    }

    /// Giving a bookmark a key takes it from whichever bookmark had it.
    #[test]
    fn a_key_belongs_to_one_bookmark() {
        let mut m = Vec::new();
        add_bookmark(&mut m, std::path::Path::new("C:\\a"));
        add_bookmark(&mut m, std::path::Path::new("C:\\b"));
        assign_key(&mut m, 1, Some(1));
        assert_eq!((m[0].key, m[1].key), (None, Some(1)));
        assign_key(&mut m, 1, None);
        assert_eq!(m[1].key, None);
    }

    /// A bookmark's search finds the folder's files, its subfolders' too,
    /// not a sibling with the same start, and narrows with words typed after.
    #[cfg(windows)]
    #[test]
    fn bookmark_search_finds_the_folder() {
        use crate::index::{Index, RawEntry};
        use crate::query::{Query, search};
        let dirs = vec![r"F:\SFX\Foley".to_string(), r"F:\SFX\Foley\Doors".to_string(), r"F:\SFX\Foley 2".to_string()];
        let e = |dir, name: &str| RawEntry { dir, name: name.into(), size: 1, mtime: 0 };
        let ix = Index::build(dirs, vec![e(0, "step.wav"), e(1, "door slam.wav"), e(2, "door.wav")]);
        let hits = |q: &str| {
            let q = Query::parse(q, &Options::default()).unwrap();
            let mut v: Vec<_> = search(&ix, &q, SortKey::Name, true).iter().map(|&i| ix.full_path(i as usize)).collect();
            v.sort();
            v
        };
        let q = bookmark_query(std::path::Path::new(r"F:\SFX\Foley"));
        assert_eq!(q, "\"F:\\SFX\\Foley\\\" ");
        assert_eq!(hits(&q), vec![PathBuf::from(r"F:\SFX\Foley\Doors\door slam.wav"), PathBuf::from(r"F:\SFX\Foley\step.wav")]);
        assert_eq!(hits(&format!("{q}door")), vec![PathBuf::from(r"F:\SFX\Foley\Doors\door slam.wav")]);
        assert_eq!(bookmark_query(std::path::Path::new("F:\\")), "\"F:\\\" ", "a drive keeps one separator");
    }

    /// Tab after `pl:` fills in playlist names: all of them, or the ones
    /// starting with what's typed after the last `;`.
    #[test]
    fn tab_completes_playlist_names() {
        let pl = |n: &str| Playlist { name: n.into(), ..Default::default() };
        let pls = Playlists { dir: PathBuf::new(), lists: vec![pl("Impacts"), pl("Ivory Keys"), pl("Whooshes")] };
        let done = |q: &str| complete_playlists(q, &pls).map(|r| r.unwrap_or_else(|e| format!("ERR {e}")));
        assert_eq!(done("pl:").as_deref(), Some(r#"pl:"Impacts;Ivory Keys;Whooshes" "#));
        assert_eq!(done("door pl:wh").as_deref(), Some("door pl:Whooshes "));
        assert_eq!(done("pl:Whooshes;im").as_deref(), Some("pl:Whooshes;Impacts "));
        assert_eq!(done("PL:i").as_deref(), Some(r#"pl:"Impacts;Ivory Keys" "#));
        assert!(done("pl:zz").unwrap().starts_with("ERR"));
        assert_eq!(done("door"), None);
        assert_eq!(done("pl:Impacts door"), None, "not the word being typed");
        assert_eq!(done(r#"pl:"Ivory Keys" "#), None);
        // What it fills in searches those playlists.
        let q = Query::parse(r#"pl:"Impacts;Ivory Keys" "#, &Options::default()).unwrap();
        assert!(q.has_playlist());
    }

    #[test]
    fn playlist_options_survive_a_save() {
        let c = Config { shuffle_playlist: true, loop_playlist: true, ..Config::without_roots() };
        let back = load_config(&ron::to_string(&c).unwrap());
        assert!(back.shuffle_playlist && back.loop_playlist);
        let old = load_config("(roots:[])");
        assert!(!old.shuffle_playlist && !old.loop_playlist);
    }

    #[test]
    fn the_spectrum_is_off_until_it_is_ticked() {
        assert!(!Config::without_roots().spectrum && !load_config("(roots:[])").spectrum);
        let c = Config { spectrum: true, ..Config::without_roots() };
        assert!(load_config(&ron::to_string(&c).unwrap()).spectrum);
        assert!(load_config("(sort:Unheard,spectrum:true)").spectrum, "read field by field");
    }

    #[test]
    fn waveform_zoom_keeps_what_is_under_the_pointer() {
        let v = WaveView::FULL.zoomed(3.0, 0.25, 1000.0);
        assert!((v.zoom - 1.25f64.powi(3)).abs() < 1e-9);
        assert!((v.at(0.25) - 0.25).abs() < 1e-9, "the point under the pointer stays");
        assert!((v.x_of(v.at(0.7)) - 0.7).abs() < 1e-9);
        // At the edges the view stops at the file's ends.
        let left = WaveView::FULL.zoomed(4.0, 0.0, 1000.0);
        assert_eq!(left.start, 0.0);
        let right = WaveView::FULL.zoomed(4.0, 1.0, 1000.0);
        assert!((right.at(1.0) - 1.0).abs() < 1e-9);
        // Out again: exactly the whole file, wherever the pointer is.
        assert_eq!(v.zoomed(-3.0, 0.9, 1000.0), WaveView::FULL);
        assert_eq!(v.zoomed(-50.0, 0.1, 1000.0), WaveView::FULL);
        // No further in than the limit; a short file may not zoom at all.
        assert_eq!(WaveView::FULL.zoomed(99.0, 0.5, 16.0).zoom, 16.0);
        assert_eq!(WaveView::FULL.zoomed(5.0, 0.5, 0.3), WaveView::FULL);
        // Sliding stays inside the file and does nothing unzoomed.
        assert_eq!(v.slid(-100.0).start, 0.0);
        assert!((v.slid(100.0).at(1.0) - 1.0).abs() < 1e-9);
        assert_eq!(WaveView::FULL.slid(3.0), WaveView::FULL);
        // Height: 1 to 64 times, and it leaves the time axis alone.
        let t = v.taller(2.0);
        assert!((t.gain - 1.5625).abs() < 1e-5);
        assert_eq!((t.zoom, t.start), (v.zoom, v.start));
        assert_eq!(v.taller(-9.0).gain, 1.0);
        assert_eq!(v.taller(99.0).gain, WaveView::MAX_GAIN);
    }

    #[test]
    fn zoomed_waveform_follows_playback_out_of_view() {
        let v = WaveView::FULL.zoomed(4.0, 0.0, 1000.0); // shows 0 to about 0.41
        let end = v.at(1.0);
        assert_eq!(v.following(end - 0.02, end - 0.01), v, "still in view");
        let next = v.following(end - 0.01, end + 0.001);
        assert!((next.start - (end + 0.001)).abs() < 1e-9, "the page turns to the playhead");
        assert_eq!(v.following(0.8, 0.81), v, "playing somewhere else: the view stays where it was put");
        assert_eq!(WaveView::FULL.following(0.99, 1.0), WaveView::FULL);
        // Looping, from the last page back to the first; and a seek back.
        let last = v.with_start(1.0);
        assert_eq!(last.following(0.999, 0.0).start, 0.0);
        assert_eq!(last.following(0.999, 0.3).start, 0.3);
        assert_eq!(v.with_start(0.5).following(0.999, 0.0).start, 0.5, "moved elsewhere by hand: it stays");
        assert_eq!(last.following(0.98, 0.99), last, "still in view");
    }

    /// Two samples a few points apart at full zoom: a drag between them
    /// played nothing, and exported "past the end".
    #[test]
    fn a_selection_is_at_least_one_sample() {
        let r = 48_000.0;
        let frames = |(a, b): (f64, f64)| ((a * r).round() as u64, ((b - a) * r).round() as u64);
        assert_eq!(frames(at_least_a_sample(100.4 / r, 100.8 / r, 48_000, 1.0)), (100, 1));
        assert_eq!(frames(at_least_a_sample(100.4 / r, 103.4 / r, 48_000, 1.0)), (100, 3), "longer ones are left alone");
        assert_eq!(frames(at_least_a_sample(1.0 - 0.3 / r, 1.0, 48_000, 1.0)), (47_999, 1), "the last sample, not one past it");
        let p = std::env::temp_dir().join(format!("totems-onesample-{}.wav", std::process::id()));
        app_tests::wav(&p, 48_000);
        let dir = p.with_extension("out");
        for (a, b) in [(100.4, 100.8), (47_999.7, 48_000.0)] {
            let (a, b) = at_least_a_sample(a / r, b / r, 48_000, 1.0);
            let out = crate::region::export_to(&dir, &p, a, b).unwrap();
            assert_eq!(crate::decode::Source::open(&out).unwrap().info.frames, Some(1));
        }
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn only_the_selection_is_coloured() {
        for p in [LIGHT, DARK, DARK_CLASSIC] {
            let sel = Some((100.0, 200.0));
            let play = Some(150.0);
            assert_eq!(p.wave_tones(50.0, play, sel), p.wave_outside, "played but outside: grey");
            assert_eq!(p.wave_tones(250.0, play, sel), p.wave_outside, "unplayed, outside: grey");
            // [Liam] Inside the selection: a lighter purple, played or not.
            assert_eq!(p.wave_tones(120.0, play, sel), p.wave_sel, "inside, played: never grey");
            assert_eq!(p.wave_tones(180.0, play, sel), p.wave_sel, "inside, not yet played");
            assert_eq!(p.wave_tones(180.0, None, sel), p.wave_sel, "inside, stopped");
            assert_ne!(p.wave_sel, p.wave_next);
            // No selection: played grey, not yet played purple.
            assert_eq!(p.wave_tones(50.0, play, None), p.wave_played);
            assert_eq!(p.wave_tones(250.0, play, None), p.wave_next);
            assert_eq!(p.wave_tones(50.0, None, None), p.wave_next, "stopped: all of it to come");
        }
    }

    #[test]
    fn ctrl_down_skips_to_next_different_name() {
        let names = ["bb", "bb", "bb", "cc", "dd", "dd"];
        let key = |i: usize| names[i];
        assert_eq!(next_different(names.len(), 0, key), 3, "skips the run of bb");
        assert_eq!(next_different(names.len(), 1, key), 3, "from inside the run");
        assert_eq!(next_different(names.len(), 3, key), 4);
        assert_eq!(next_different(names.len(), 4, key), 5, "last run: go to the last row");
        assert_eq!(next_different(names.len(), 5, key), 5, "already last");
        assert_eq!(next_different(1, 0, key), 0);
    }

    #[test]
    fn double_click_does_not_restart_what_its_first_click_started() {
        let mut c = ClickPlay::default();
        c.single(3, true); // first click started row 3
        assert!(!c.double(3));
        c.single(3, false); // row 3 was already playing; click changed nothing
        assert!(c.double(3), "double-click on the playing row restarts it");
        c.single(3, true);
        assert!(c.double(4), "different row");
    }

    /// B36: after the selected file was deleted, the next arrow press jumped
    /// to row 0 (and Space still played the deleted file).
    #[test]
    fn a_vanished_selection_passes_to_its_neighbour() {
        use crate::index::RawEntry;
        let e = |n: String| RawEntry { dir: 0, name: n, size: 1, mtime: 1 };
        let all: Vec<RawEntry> = (0..100).map(|i| e(format!("f{i:03}.wav"))).collect();
        let before = Index::build(vec!["/s".into()], all.clone());
        let gone = before.full_path(60);
        let after = Index::build(vec!["/s".into()], all.into_iter().filter(|x| x.name != "f060.wav").collect());
        let results: Vec<u32> = (0..99).collect();
        assert!(matches!(reselect_row(&after, &results, &gone, Some(60)), Reselect::Gone(Some(60))));
        assert!(matches!(reselect_row(&after, &results[..10], &gone, Some(60)), Reselect::Gone(Some(9))));
        assert!(matches!(reselect_row(&after, &[], &gone, Some(60)), Reselect::Gone(None)));
        // Still indexed but filtered out by the query: no row, kept for later.
        let kept = after.full_path(5);
        assert!(matches!(reselect_row(&after, &[1, 2], &kept, Some(5)), Reselect::Same(None)));
        assert!(matches!(reselect_row(&after, &results, &kept, Some(5)), Reselect::Same(Some(5))));
    }

    struct Mem(std::collections::HashMap<String, String>);
    impl eframe::Storage for Mem {
        fn get_string(&self, k: &str) -> Option<String> {
            self.0.get(k).cloned()
        }
        fn set_string(&mut self, k: &str, v: String) {
            self.0.insert(k.into(), v);
        }
        fn remove_string(&mut self, k: &str) {
            self.0.remove(k);
        }
        fn flush(&mut self) {}
    }

    /// B41: one unreadable field (another version's sort key, a missing
    /// option, a wrong type) lost the whole config, folders included; B42:
    /// a NaN or huge volume was loaded as is.
    #[test]
    fn bad_settings_fields_fall_back_alone() {
        let c = Config { roots: vec![PathBuf::from("F:/Samples")], volume_db: -6.0, dark: true, ..Config::without_roots() };
        let mut m = Mem(Default::default());
        eframe::set_value(&mut m, "config", &c);
        let saved = m.0["config"].clone();
        let load = |text: String| load_config(&text);
        let same = load(saved.clone());
        assert_eq!((same.roots, same.volume_db, same.dark), (c.roots.clone(), -6.0, true), "round trip");
        for (from, to) in [("sort:Name", "sort:Length"), ("match_case:false,", ""), ("dark:true", "dark:1")] {
            assert!(saved.contains(from), "{from} in {saved}");
            let got = load(saved.replace(from, to));
            assert_eq!(got.roots, c.roots, "{to}: folders kept");
            assert_eq!(got.volume_db, -6.0, "{to}: other fields kept");
        }
        for (v, want) in [("NaN", 0.0), ("1000.0", MAX_DB), ("-1000.0", MIN_DB)] {
            let got = load(saved.replace("volume_db:-6.0", &format!("volume_db:{v}")));
            assert_eq!(got.volume_db, want, "{v}");
        }
    }

    #[test]
    fn path_dividers_are_never_text() {
        let q = "\"F:\\ä b\\x.wav\" \"F:\\c.wav\"  \"F:\\d.wav\"";
        let (job, idx) = search_job(q, FontId::proportional(SEARCH_FONT));
        assert_eq!(job.text, q, "the box holds the query and nothing else");
        assert_eq!(idx.len(), 2);
        for (from, to) in idx {
            assert_eq!(q.chars().nth(from - 1), Some('"'));
            assert_eq!(q.chars().nth(to), Some('"'));
            assert!(q.chars().skip(from).take(to - from).all(char::is_whitespace) && to > from);
        }
        let (job, idx) = search_job("kick snare", FontId::proportional(SEARCH_FONT));
        assert_eq!((job.text.as_str(), job.sections.len(), idx.len()), ("kick snare", 1, 0));
    }

    #[test]
    fn switched_off_folders_are_kept_but_not_indexed() {
        let (a, b) = (PathBuf::from("F:/Samples"), PathBuf::from("G:/Foley"));
        let c = Config { roots: vec![a.clone(), b.clone()], roots_off: vec![b.clone()], ..Config::without_roots() };
        assert_eq!(c.active_roots(), vec![a.clone()]);
        let back = load_config(&ron::to_string(&c).unwrap());
        assert_eq!((back.roots, back.roots_off), (vec![a.clone(), b.clone()], vec![b]));
        // A config from before the switch: every folder on.
        let old = load_config("(roots:[\"F:/Samples\"])");
        assert_eq!(old.active_roots(), vec![a]);
    }

    /// Adding a folder that's listed but switched off switches it on
    /// (it used to do nothing, and the box kept the text).
    #[test]
    fn adding_a_switched_off_folder_switches_it_on() {
        let (a, b) = (PathBuf::from("F:/Samples"), PathBuf::from("G:/Foley"));
        let (mut roots, mut off) = (vec![a.clone(), b.clone()], vec![b.clone()]);
        assert!(!add_root(&mut roots, &mut off, &a), "listed and on: nothing changes");
        assert!(add_root(&mut roots, &mut off, std::path::Path::new("g:/foley/")), "any spelling");
        assert_eq!((roots.len(), off.len()), (2, 0));
        assert!(add_root(&mut roots, &mut off, std::path::Path::new("H:/New")));
        assert_eq!(roots.len(), 3);
    }

    #[test]
    fn cached_dates_match() {
        for t in [0i64, 59, 60, 1_700_000_000, 1_700_000_059, -1, -61, 1_711_846_800, 1_711_850_399, i64::MAX / 2] {
            assert_eq!(fmt_date(t), fmt_date_uncached(t), "{t}");
            assert_eq!(fmt_date(t), fmt_date(t));
        }
    }
}

/// The whole app without a window: `logic` alone is a minimised one. It
/// plays through the real output device, silently; the tests skip without.
#[cfg(test)]
mod app_tests {
    use super::*;
    use std::time::Instant;

    /// The core is another crate: its `cfg(test)` is off in these tests, and
    /// only its `test-support` feature (a dev-dependency in `Cargo.toml`)
    /// keeps them out of the user's index cache and region exports.
    #[test]
    fn these_tests_never_touch_the_users_files() {
        let temp = std::env::temp_dir();
        assert!(crate::indexer::cache_path().starts_with(&temp));
        assert!(crate::region::regions_dir().starts_with(&temp));
    }

    struct Settings(String);

    impl eframe::Storage for Settings {
        fn get_string(&self, key: &str) -> Option<String> {
            (key == "config").then(|| self.0.clone())
        }
        fn set_string(&mut self, _: &str, _: String) {}
        fn remove_string(&mut self, _: &str) {}
        fn flush(&mut self) {}
    }

    pub(super) struct Rig {
        pub app: App,
        pub ctx: egui::Context,
        frame: eframe::Frame,
        pub dir: PathBuf,
        /// When eframe would next wake a minimised window.
        due: Arc<parking_lot::Mutex<Option<Instant>>>,
        pub focused: bool,
        /// The window's, in points.
        pub size: Vec2,
    }

    impl Rig {
        /// Files `0.wav`, `1.wav`... of these lengths (seconds) in a playlist
        /// that's the search. None without an output device.
        pub fn new(name: &str, secs: &[f64], set: impl FnOnce(&mut Config)) -> Option<Rig> {
            crate::indexer::sweep_test_temp();
            let dir = std::env::temp_dir().join(format!("totems-app-{name}-{}", std::process::id()));
            std::fs::create_dir_all(dir.join("lists")).unwrap();
            let mut list = String::new();
            for (i, s) in secs.iter().enumerate() {
                let p = dir.join(format!("{i}.wav"));
                wav(&p, (s * 48000.0) as u32);
                list += &format!("{}\n", p.display());
            }
            std::fs::write(dir.join("lists").join("t.m3u8"), list).unwrap();
            let mut cfg = Config { roots: vec![dir.clone()], playlist_dir: Some(dir.join("lists")), volume_db: MIN_DB, ..Config::without_roots() };
            set(&mut cfg);
            let ctx = egui::Context::default();
            let due = Arc::new(parking_lot::Mutex::new(None));
            let d = due.clone();
            ctx.set_request_repaint_callback(move |r| {
                let at = Instant::now() + r.delay.clamp(Duration::from_millis(100), Duration::from_secs(3600));
                let mut due = d.lock();
                *due = Some(due.map_or(at, |t: Instant| t.min(at)));
            });
            let settings = Settings(ron::to_string(&cfg).unwrap());
            let mut cc = eframe::CreationContext::_new_kittest(ctx.clone());
            cc.storage = Some(&settings);
            let size = Vec2::new(900.0, 600.0);
            let mut rig = Rig { app: App::new(&cc), ctx, frame: eframe::Frame::_new_kittest(), dir, due, focused: true, size };
            rig.app.player.finish_opening();
            if rig.app.player.device_error.is_some() {
                eprintln!("no output device; skipping");
                return None;
            }
            rig.app.query = "pl:t".into();
            rig.frames_until(|a| a.results.len() == secs.len());
            Some(rig)
        }

        /// Draw one frame of a visible window.
        pub fn frame(&mut self, events: Vec<Event>) {
            self.draw(events);
        }

        pub fn draw(&mut self, events: Vec<Event>) -> egui::FullOutput {
            let mut raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.size)),
                events,
                focused: self.focused,
                ..Default::default()
            };
            let (app, frame) = (&mut self.app, &mut self.frame);
            eframe::App::raw_input_hook(app, &self.ctx, &mut raw);
            self.ctx.run_ui(raw, |ui| {
                eframe::App::logic(app, ui.ctx(), frame);
                eframe::App::ui(app, ui, frame);
            })
        }

        /// Where a frame draws `text`, if it does.
        pub fn drawn(&mut self, text: &str) -> Option<egui::Rect> {
            let shapes = self.draw(Vec::new()).shapes;
            shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text == text => Some(t.visual_bounding_rect()),
                _ => None,
            })
        }

        pub fn click(&mut self, pos: egui::Pos2) {
            self.frame(vec![Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                self.frame(vec![Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE }]);
            }
        }

        /// Draw frames until `done`.
        pub fn frames_until(&mut self, done: impl Fn(&App) -> bool) {
            let t = Instant::now();
            while !done(&self.app) {
                assert!(t.elapsed() < Duration::from_secs(10), "never happened: {} results", self.app.results.len());
                self.frame(Vec::new());
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        /// Where fraction `x` of the waveform strip is on screen.
        fn on_wave(&self, x: f32) -> egui::Pos2 {
            let r = self.app.wave_rect.unwrap();
            egui::pos2(egui::lerp(r.x_range(), x), r.center().y)
        }

        fn click_wave(&mut self, x: f32) {
            self.click(self.on_wave(x));
        }

        /// Minimised: `logic` runs when a repaint asked for is due, and not
        /// otherwise, until `done` or nothing more is due. Returns the rows
        /// played, starting with the current one, and how often it woke.
        pub fn minimised_until(&mut self, done: impl Fn(&App) -> bool) -> (Vec<String>, usize) {
            let playing = |a: &App| a.player.current.as_ref().map(|c| (c.load_gen, c.path.file_stem().unwrap().to_string_lossy().into_owned()));
            let (mut seen, mut names, mut wakes) = (0, Vec::new(), 0);
            let t = Instant::now();
            loop {
                if let Some((load, name)) = playing(&self.app)
                    && load != seen
                {
                    seen = load;
                    names.push(name);
                }
                let due = *self.due.lock();
                let Some(due) = due.filter(|_| !done(&self.app)) else { return (names, wakes) };
                assert!(t.elapsed() < Duration::from_secs(20), "still going after 20 s: {names:?}");
                std::thread::sleep(due.saturating_duration_since(Instant::now()));
                *self.due.lock() = None;
                let (app, frame) = (&mut self.app, &mut self.frame);
                let _ = self.ctx.run_logic(&egui::RawInput::default(), |ctx| eframe::App::logic(app, ctx, frame));
                wakes += 1;
            }
        }

        fn play(&mut self, row: usize) {
            self.app.select(row, false, false);
            self.app.play_selected(0.0);
            self.ctx.request_repaint_after(Duration::from_millis(16)); // the last frame drawn
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.app.player.stop();
            self.app.pl_io.finish(Duration::from_secs(5)); // a late save would make the folder again
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    pub fn wav(path: &std::path::Path, frames: u32) {
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + frames * 2).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        b.extend_from_slice(&48000u32.to_le_bytes());
        b.extend_from_slice(&96000u32.to_le_bytes());
        b.extend_from_slice(b"\x02\0\x10\0data");
        b.extend_from_slice(&(frames * 2).to_le_bytes());
        b.resize(b.len() + frames as usize * 2, 1);
        std::fs::write(path, b).unwrap();
    }

    fn ended(a: &App) -> bool {
        a.player.state() == State::Ended && a.player.current.as_ref().is_some_and(|c| c.load_gen == a.advanced_gen)
    }

    /// Minimised, eframe calls `logic` and never `ui`: hands-free playback
    /// stopped after the file that was playing.
    #[test]
    fn playback_goes_on_while_minimised() {
        let Some(mut r) = Rig::new("min", &[0.6, 0.6, 0.6], |c| c.autoplay_next = true) else { return };
        r.play(0);
        let t = Instant::now();
        let (names, wakes) = r.minimised_until(ended);
        assert_eq!(names, ["0", "1", "2"]);
        assert!(t.elapsed() < Duration::from_secs_f64(1.8 + 1.0), "took {:?} for 1.8 s of audio", t.elapsed());
        assert!(wakes < 30, "woke {wakes} times");
    }

    /// A header claiming three times the audio there is: the wave filled the
    /// strip, while clicks and the playhead went by the header.
    #[test]
    fn a_lying_header_does_not_stretch_the_waveform() {
        let Some(mut r) = Rig::new("lie", &[4.0], |_| ()) else { return };
        let p = r.dir.join("0.wav");
        let mut b = std::fs::read(&p).unwrap();
        let data = 3 * (b.len() as u32 - 44);
        b[4..8].copy_from_slice(&(data + 36).to_le_bytes());
        b[40..44].copy_from_slice(&data.to_le_bytes());
        std::fs::write(&p, b).unwrap();
        assert_eq!(crate::decode::Source::open(&p).unwrap().info.duration, Some(4.0), "what the file holds");
        r.play(0);
        let length = |a: &App| a.player.info().and_then(|i| i.duration);
        r.frames_until(|a| length(a).is_some_and(|d| d != 12.0));
        assert_eq!(length(&r.app), Some(4.0));
        r.click_wave(0.5);
        let at = r.app.player.current.as_ref().unwrap().requested_pos;
        assert!((at - 2.0).abs() < 0.02, "a click on the middle went to {at} s of 4");
        // Zoomed in about the middle, the same spot is the same time.
        let pos = r.on_wave(0.5);
        let wheel = |notches| tests::wheel(egui::MouseWheelUnit::Line, notches);
        r.frame(vec![Event::PointerMoved(pos)]);
        r.frame(vec![wheel(12.0)]);
        assert!(r.app.wave_view.zoom > 10.0);
        r.click_wave(0.5);
        let at = r.app.player.current.as_ref().unwrap().requested_pos;
        assert!((at - 2.0).abs() < 0.02, "zoomed in, to {at} s");
        // Played from there, it runs off the right edge and is followed;
        // sought back to the start out of view, it is followed again, on
        // the very frame a notch of the wheel turns too.
        r.app.player.seek(2.0);
        r.frames_until(|a| a.wave_view.start > 0.52);
        r.app.player.seek(0.0);
        r.frame(vec![wheel(1.0)]);
        assert!(r.app.wave_view.start < 0.05, "left at {}", r.app.wave_view.start);
    }

    /// The UI's share of a frame, zoomed in ever further on a 13-minute
    /// file (the drawing without its tessellation): `cargo test --release
    /// bench_zoomed_frame -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_zoomed_frame() {
        let Some(mut r) = Rig::new("zoomed", &[780.0], |_| ()) else { return };
        r.app.select(0, false, false);
        r.frames_until(|a| a.wave_rect.is_some());
        let stamp = |a: &App| a.res_index.as_ref().map(|ix| (ix.size[0], ix.mtime[0])).unwrap();
        let path = r.dir.join("0.wav");
        r.frames_until(|a| a.waves.get(&path, stamp(a)).done.load(Relaxed));
        for zoom in [1.0, 2.0, 2.5, 5.0, 20.0, 60.0] {
            r.app.wave_view = WaveView { zoom, start: 0.3, gain: 1.0 }.with_start(0.3);
            (0..20).for_each(|_| r.frame(Vec::new()));
            std::thread::sleep(Duration::from_millis(500)); // a close-up, if it needs one
            let mut us: Vec<f64> = (0..2000)
                .map(|_| {
                    let t = Instant::now();
                    r.frame(Vec::new());
                    t.elapsed().as_secs_f64() * 1e6
                })
                .collect();
            us.sort_by(f64::total_cmp);
            println!("zoom {zoom:>4}: median {:.0} us, 5 % below {:.0}, 95 % below {:.0}", us[1000], us[100], us[1900]);
        }
    }

    /// A cell cut short shows all of its text while the pointer rests on it.
    #[test]
    fn a_cut_short_cell_shows_all_of_it_on_hover() {
        let Some(mut r) = Rig::new("a-folder-with-a-name-far-too-long-for-the-path-column-of-such-a-narrow-window", &[0.1], |_| ()) else { return };
        let dir = r.app.res_index.as_ref().unwrap().dir_str(0).to_string();
        let list = r.app.list_rect.unwrap();
        let at = egui::pos2(r.app.header_rects[1].left() + 40.0, list.top() + ROW_H * 0.5);
        let mut whole = 0;
        for n in 0..120 {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(900.0, 600.0))),
                events: if n == 0 { vec![Event::PointerMoved(at)] } else { Vec::new() },
                time: Some(1000.0 + n as f64 / 60.0),
                ..Default::default()
            };
            let (app, frame) = (&mut r.app, &mut r.frame);
            let out = r.ctx.run_ui(raw, |ui| eframe::App::ui(app, ui, frame));
            whole = out.shapes.iter().filter(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.job.text == dir && !t.galley.elided)).count();
        }
        assert_eq!(whole, 1, "no tooltip for {dir}");
    }

    /// Text too long for its column fades out at the column's end into what
    /// its row is drawn on; text that fits is drawn as it is.
    #[test]
    fn long_text_fades_into_its_row() {
        let Some(mut r) = Rig::new("a-folder-whose-name-is-far-too-long-for-the-path-column-of-a-window-as-narrow-as-this", &[0.1; 3], |c| c.autoplay = false) else { return };
        r.app.select(0, false, false);
        r.app.list_focus = true;
        let list = r.app.list_rect.unwrap();
        r.frame(vec![Event::PointerMoved(egui::pos2(r.app.header_rects[3].center().x, list.top() + ROW_H * 1.5))]);
        r.frame(Vec::new());
        let shapes = r.draw(Vec::new()).shapes;
        let mut fades: Vec<(f32, f32, Color32)> = shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Mesh(m) if m.vertices.len() == 4 && m.vertices[0].color == Color32::TRANSPARENT && m.vertices[2].color.is_opaque() => {
                    let (from, to) = (m.vertices[0].pos, m.vertices[3].pos);
                    assert_eq!(to.x - from.x, FADE);
                    Some((to.x, ((from.y + to.y) * 0.5 - list.top()) / ROW_H, m.vertices[2].color))
                }
                _ => None,
            })
            .collect();
        fades.sort_by(|a, b| a.1.total_cmp(&b.1));
        // The three folders; the names, "0.wav", have room. (The dates, past
        // the edge of so narrow a window, fade too.)
        let (p, end) = (r.app.pal(), r.app.header_rects[1].right());
        fades.retain(|f| f.0 <= end);
        assert_eq!(fades.iter().map(|f| f.2).collect::<Vec<_>>(), [p.sel, p.hover, p.list_bg], "{fades:?}");
        assert!(fades.iter().zip([0.5, 1.5, 2.5]).all(|(f, y)| (f.1 - y).abs() < 0.1 && (0.0..8.0).contains(&(end - f.0))), "{fades:?}, column to {end}");
        let ends = |s: &egui::Shape| match s {
            egui::Shape::Text(t) => t.galley.rows.iter().any(|r| r.glyphs.last().is_some_and(|g| g.chr == '…')),
            _ => false,
        };
        assert!(!shapes.iter().any(|s| s.clip_rect.top() >= list.top() && ends(&s.shape)));
    }

    /// What was cut off always shows, also before a character wider than the
    /// font is high, as № is.
    #[test]
    fn nothing_is_cut_without_a_fade() {
        let ctx = egui::Context::default();
        fonts::install(&ctx);
        let text = "Симфония №5.mp3";
        let fonts = [fonts::font(fonts::NAMES, NAME_FONT), FontId::proportional(SUB_FONT)];
        for (w, font) in (60..260).flat_map(|w| fonts.clone().map(|font| (w, font))) {
            let cell = egui::Rect::from_min_size(egui::pos2(8.0, 8.0), Vec2::new(w as f32 * 0.5, ROW_H));
            let mut fits = false;
            let out = ctx.run_ui(egui::RawInput::default(), |ui| {
                fits = ui.painter().layout_no_wrap(text.into(), font.clone(), Color32::WHITE).size().x <= cell.width();
                let job = LayoutJob::single_section(text.into(), TextFormat { font_id: font.clone(), ..Default::default() });
                ui.scope_builder(egui::UiBuilder::new().max_rect(cell), |ui| cell_text(ui, job, 0.0, false, Color32::BLACK, false, None));
            });
            let faded = out.shapes.iter().any(|s| matches!(s.shape, egui::Shape::Mesh(_)));
            assert_eq!(faded, !fits, "{font:?} in {} points", cell.width());
        }
    }

    /// Ctrl+drag over the waveform: a seek now and then and not for every
    /// move, quieter, the playhead under the pointer. Let go, it is where the
    /// pointer was, the level comes back, and the selection is still there.
    #[test]
    fn ctrl_drag_scrubs() {
        let Some(mut r) = Rig::new("scrub", &[30.0], |c| c.volume_db = -40.0) else { return };
        r.play(0);
        r.frames_until(|a| !a.player.loading() && a.player.info().is_some());
        r.app.wsel = Some((r.dir.join("0.wav"), 1.0, 2.0));
        let gain = |r: &Rig| r.app.player.shared.volume.get();
        let full = gain(&r);
        let button = |pos, pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::COMMAND };
        let mut x = 0.2;
        let at = r.on_wave(x);
        let before = r.app.player.current.as_ref().unwrap().generation;
        r.frame(vec![Event::ModifiersChanged(Modifiers::COMMAND), Event::PointerMoved(at), button(at, true)]);
        assert!(r.app.player.current.as_ref().unwrap().generation != before && gain(&r) == full, "the press seeks, at full level");
        let mut seeks = std::collections::BTreeSet::from([r.app.player.current.as_ref().unwrap().generation]);
        let (t, mut frames) = (Instant::now(), 0);
        while t.elapsed() < Duration::from_millis(400) {
            x += 0.004;
            r.frame(vec![Event::PointerMoved(r.on_wave(x))]);
            seeks.insert(r.app.player.current.as_ref().unwrap().generation);
            frames += 1;
            std::thread::sleep(Duration::from_millis(3));
        }
        assert!(frames > 20 && (3..=6).contains(&seeks.len()), "{} seeks in {frames} moves", seeks.len());
        assert!((gain(&r) / full - 10f32.powf(-12.0 / 20.0)).abs() < 1e-3, "12 dB down: {} of {full}", gain(&r));
        let (color, want) = (r.app.pal().playhead, r.on_wave(x).x);
        let heads: Vec<f32> = r.draw(Vec::new()).shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Rect(b) if b.fill == color && b.rect.width() < 2.0 => Some(b.rect.left()),
            _ => None,
        }).collect();
        assert!(heads.len() == 1 && (heads[0] - want).abs() <= 1.0, "{heads:?} under {want}");
        // It moves on and is let go in the same frame.
        x += 0.1;
        let at = r.on_wave(x);
        r.frame(vec![Event::PointerMoved(at), button(at, false)]);
        let sought = r.app.player.current.as_ref().unwrap().requested_pos;
        assert!((sought - x as f64 * 30.0).abs() < 0.05, "{sought} s for {x} of 30");
        let t = Instant::now();
        r.frame(Vec::new());
        assert!(gain(&r) < full * 0.5);
        r.frames_until(|a| a.player.shared.volume.get() == full);
        assert!(t.elapsed() > Duration::from_millis(200), "back in {:?}", t.elapsed());
        assert!(r.app.wsel.is_some() && !r.app.scrub.held());
        // Another program comes to the front with the button held: the level
        // is back, though nothing says that the button was let go.
        let at = r.on_wave(0.5);
        r.frame(vec![Event::ModifiersChanged(Modifiers::COMMAND), Event::PointerMoved(at), button(at, true)]);
        r.frame(vec![Event::PointerMoved(r.on_wave(0.52))]);
        assert!(r.app.scrub.held() && gain(&r) < full * 0.5);
        r.focused = false;
        r.frames_until(|a| a.player.shared.volume.get() == full);
        assert!(!r.app.scrub.held());
    }

    /// [Liam] A folder's path in the search box: its list is what's on the
    /// disk, at once. Without a watcher, so that nothing else can have seen it.
    /// On Windows only: a path in the box starts with a drive.
    #[test]
    #[cfg(windows)]
    fn a_folder_path_in_the_search_box_looks_at_it_again() {
        let Some(mut r) = Rig::new("look", &[0.1; 3], |_| ()) else { return };
        r.app.indexer = Indexer::start_unwatched(vec![r.dir.clone()], Vec::new(), Arc::new(|| ()));
        r.app.query = "ext:wav".into();
        r.frames_until(|a| a.results.len() == 3 && !a.indexer.scanning.load(Relaxed));
        std::fs::remove_file(r.dir.join("1.wav")).unwrap();
        r.app.query = r.dir.display().to_string();
        let t = Instant::now();
        r.frames_until(|a| a.results.len() == 2);
        println!("current after {:.0?}", t.elapsed());
        // Words typed after a bookmark don't look again.
        r.app.query = bookmark_query(&r.dir);
        r.frame(Vec::new());
        let at = r.app.looked_at.clone();
        r.app.query += "0";
        r.frame(Vec::new());
        assert_eq!((at.len(), &at), (1, &r.app.looked_at));
    }

    /// What start-up does on the UI thread before and at the first frame.
    #[test]
    #[ignore]
    fn bench_startup() {
        for _ in 0..4 {
            let ctx = egui::Context::default();
            let t = Instant::now();
            fonts::install(&ctx);
            let fonts = t.elapsed();
            let t = Instant::now();
            let player = Player::new(Arc::new(|| ()), None);
            let open = t.elapsed();
            drop(player);
            let cfg = Config { playlist_dir: Some(std::env::temp_dir().join("totems-no-lists")), volume_db: MIN_DB, ..Config::without_roots() };
            let settings = Settings(ron::to_string(&cfg).unwrap());
            let mut cc = eframe::CreationContext::_new_kittest(egui::Context::default());
            cc.storage = Some(&settings);
            let t = Instant::now();
            let mut app = App::new(&cc);
            let new = t.elapsed();
            let mut frame = eframe::Frame::_new_kittest();
            let mut frames = Vec::new();
            for _ in 0..3 {
                let t = Instant::now();
                let raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(1100.0, 680.0))), ..Default::default() };
                let out = cc.egui_ctx.run_ui(raw, |ui| { eframe::App::logic(&mut app, ui.ctx(), &mut frame); eframe::App::ui(&mut app, ui, &mut frame) });
                std::hint::black_box(cc.egui_ctx.tessellate(out.shapes, 1.0));
                frames.push(t.elapsed());
            }
            println!("fonts::install {fonts:.1?}, Player::new {open:.1?}, App::new {new:.1?}, first frames {frames:.1?}");
        }
    }

    /// The UI and tessellation of a whole frame, 79k results: `cargo test
    /// --release bench_frame -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_frame() {
        use crate::index::{Index, RawEntry};
        for (w, h) in [(1920.0, 1080.0), (2160.0, 1900.0)] {
            let Some(mut r) = Rig::new("frame", &[60.0], |c| c.looping = true) else { return };
            r.app.select(0, false, false);
            r.frames_until(|a| a.wave_rect.is_some());
            std::thread::sleep(Duration::from_secs(1));
            r.frames_until(|a| !a.indexer.scanning.load(Relaxed));
            // TOTEMS_CUT=1: paths too long for their column.
            let tail = if std::env::var_os("TOTEMS_CUT").is_some() { " and a good deal more than the column has room for" } else { "" };
            let dirs: Vec<String> = (0..3300).map(|i| format!("F:\\Samples\\Vendor {}\\Library number {i}\\Impacts & Whooshes{tail}", i % 50)).collect();
            let entries = (0..79_000usize).map(|i| RawEntry {
                dir: (i * 7919 % 3300) as u32,
                name: format!("Impact_Metal_Door Slam_{i:06}_Stereo.wav"),
                size: (i * 7919 % 50_000_000) as u64,
                mtime: 1_600_000_000 + i as i64 * 977,
            }).collect();
            let ix = Arc::new(Index::build(dirs, entries));
            let info = Info { duration: Some(3.2), rate: 48000, ..Default::default() };
            for i in 0..12_000 {
                r.app.infos.put(&ix.full_path(i), (ix.size[i], ix.mtime[i]), &info);
            }
            r.app.res_index = Some(ix.clone());
            r.app.results = Arc::new((0..79_000).collect());
            r.app.highlights = vec!["door".into(), "metal".into()];
            r.app.sel_row = Some(3);
            for case in ["idle", "scrolling", "playing", "playing + spectrum"] {
                let playing = case.starts_with("playing");
                r.app.cfg.spectrum = case.ends_with("spectrum");
                if playing {
                    r.app.player.play(r.dir.join("0.wav"), 0.0);
                }
                let (mut ui, mut tess) = (Vec::new(), Vec::new());
                let mut verts = 0;
                for n in 0..700 {
                    let list = r.app.list_rect.unwrap().center();
                    let events = if case == "scrolling" { vec![Event::PointerMoved(list), tests::wheel(egui::MouseWheelUnit::Line, -1.0)] } else { Vec::new() };
                    let mut raw = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(w, h))),
                        events,
                        time: Some(1000.0 + n as f64 / 80.0),
                        ..Default::default()
                    };
                    let (app, frame) = (&mut r.app, &mut r.frame);
                    if app.cfg.spectrum {
                        let noise: Vec<f32> = (0..1200).map(|k| ((k * 7919 + n * 31) % 1000) as f32 / 1000.0 - 0.5).collect();
                        app.player.shared.tap.write(&noise, 2);
                    }
                    let t = Instant::now();
                    eframe::App::raw_input_hook(app, &r.ctx, &mut raw);
                    let out = r.ctx.run_ui(raw, |ui| {
                        eframe::App::logic(app, ui.ctx(), frame);
                        eframe::App::ui(app, ui, frame);
                    });
                    let a = t.elapsed();
                    let t = Instant::now();
                    let prims = r.ctx.tessellate(out.shapes, out.pixels_per_point);
                    let b = t.elapsed();
                    if n >= 200 {
                        ui.push(a.as_secs_f64() * 1e6);
                        tess.push(b.as_secs_f64() * 1e6);
                        verts = prims.iter().map(|p| if let egui::epaint::Primitive::Mesh(m) = &p.primitive { m.vertices.len() } else { 0 }).sum();
                    }
                    if playing {
                        std::thread::sleep(Duration::from_millis(3));
                    }
                }
                let n = ui.len();
                ui.sort_by(f64::total_cmp);
                tess.sort_by(f64::total_cmp);
                println!("{w}x{h} {:>2} rows {case:<18} ui {:>5.0} us (10 % below {:>5.0})  tessellation {:>4.0}  {verts} vertices", r.app.page_rows, ui[n / 2], ui[n / 10], tess[n / 2]);
                assert_eq!(r.app.results.len(), 79_000);
            }
        }
    }

    #[test]
    fn the_next_look_at_the_player_meets_the_end() {
        let ms = |left: Option<f64>| next_look(left).as_millis();
        assert_eq!((ms(None), ms(Some(60.0)), ms(Some(0.41))), (250, 250, 250));
        assert_eq!((ms(Some(0.39)), ms(Some(0.1)), ms(Some(0.0))), (395, 105, 16));
    }

    /// With Shuffle on and Loop Playlist off, a finished round was never
    /// forgotten: every file started after it played alone.
    #[test]
    fn a_finished_shuffle_round_does_not_stop_the_next() {
        let Some(mut r) = Rig::new("shuffle", &[0.15; 4], |c| c.shuffle_playlist = true) else { return };
        for start in [0, 1, 3] {
            r.play(start);
            let (mut names, _) = r.minimised_until(ended);
            assert_eq!(names[0], start.to_string());
            names.sort();
            assert_eq!(names, ["0", "1", "2", "3"], "started from {start}");
        }
    }

    /// Delete on the playing row took the file out of the results, and with
    /// it the place to go on from when it ended.
    #[test]
    fn a_removed_file_that_plays_is_followed_by_the_next() {
        let Some(mut r) = Rig::new("delete", &[0.6; 5], |c| c.autoplay_next = true) else { return };
        r.play(1);
        r.app.remove_from_playlist();
        r.frames_until(|a| a.results.len() == 4);
        // A row above goes too, so its place moves up one.
        r.app.select(0, false, false);
        r.app.remove_from_playlist();
        r.frames_until(|a| a.results.len() == 3);
        assert_eq!(r.minimised_until(ended).0, ["1", "2", "3", "4"]);
        // The last row: the end, or with Loop Playlist the first.
        r.play(2);
        r.app.remove_from_playlist();
        r.frames_until(|a| a.results.len() == 2);
        assert_eq!(r.minimised_until(ended).0, ["4"]);
        r.app.cfg.loop_playlist = true;
        r.play(1);
        r.app.remove_from_playlist();
        r.frames_until(|a| a.results.len() == 1);
        let second = |a: &App| a.player.current.as_ref().is_some_and(|c| c.path.ends_with("2.wav"));
        assert_eq!(r.minimised_until(second).0, ["3", "2"]);
    }

    /// Loop Playlist over files with no audio in them, which end without an
    /// error, went round for ever.
    #[test]
    fn a_playlist_of_empty_files_gives_up() {
        for shuffle in [false, true] {
            let name = if shuffle { "empty-shuffle" } else { "empty" };
            let set = |c: &mut Config| (c.loop_playlist, c.shuffle_playlist) = (true, shuffle);
            let Some(mut r) = Rig::new(name, &[0.0; 3], set) else { return };
            r.play(0);
            let (names, _) = r.minimised_until(|a| a.notice.is_some());
            assert_eq!(names.len(), MAX_NEXT_FAILS as usize);
        }
    }

    pub fn press(key: Key, modifiers: Modifiers) -> Event {
        Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
    }

    const CTRL: Modifiers = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };

    pub fn button(pos: egui::Pos2, button: egui::PointerButton, pressed: bool) -> Event {
        Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE }
    }

    fn rows(a: &App) -> Vec<usize> {
        a.multi.rows().collect()
    }

    /// Any file changing on disk made the next Shift+arrow start over from
    /// the current row.
    #[test]
    fn a_shift_range_goes_on_after_an_index_update() {
        let Some(mut r) = Rig::new("anchor", &[0.1; 6], |c| c.autoplay = false) else { return };
        r.app.query = String::new();
        r.frames_until(|a| a.res_lists.is_empty() && a.results.len() == 6);
        r.app.select(1, false, false);
        r.app.extend_to(3, false);
        wav(&r.dir.join("00.wav"), 4800); // every row but the first moves down
        r.frames_until(|a| a.results.len() == 7);
        assert_eq!(rows(&r.app), [2, 3, 4]);
        r.frame(vec![press(Key::ArrowDown, Modifiers::SHIFT)]);
        assert_eq!(rows(&r.app), [2, 3, 4, 5]);
    }

    /// Adding before the folder had been read made a new, empty playlist of
    /// that name and saved it over the real one.
    #[test]
    fn nothing_is_edited_before_the_playlists_are_read() {
        let Some(mut r) = Rig::new("early", &[0.1; 3], |c| c.autoplay = false) else { return };
        // Another folder, with a playlist of the same name.
        let dir = r.dir.join("other");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("t.m3u8");
        std::fs::write(&file, "F:\\a.wav\nF:\\b.wav\n").unwrap();
        r.app.select(0, false, false);
        r.app.remove_from_playlist();
        assert_eq!(r.app.pl_undo.len(), 1);
        r.app.select(1, false, false);
        r.app.set_playlist_dir(dir);
        assert!(r.app.pl_undo.is_empty(), "Ctrl+Z would put the old folder's file into this one");
        r.app.add_to_playlist("t", false);
        assert_eq!(r.app.notice.as_ref().unwrap().text, "Playlists still loading");
        r.app.open_playlist_menu(&r.ctx, false);
        assert!(r.app.pl_menu.is_none());
        r.frames_until(|a| a.pl_read == PlRead::Done);
        r.app.add_to_playlist("t", false);
        r.app.pl_io.finish(Duration::from_secs(10));
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(text.lines().filter(|l| l.ends_with(".wav")).count(), 3, "{text}");
    }

    /// A playlist file that turned up since the last look isn't written over
    /// by a new one of its name, and shows up instead.
    #[test]
    fn a_new_playlist_never_replaces_a_file() {
        let Some(mut r) = Rig::new("exists", &[0.1; 3], |c| c.autoplay = false) else { return };
        let file = r.dir.join("lists").join("Vox.m3u8");
        std::fs::write(&file, "F:\\a.wav\nF:\\b.wav\n").unwrap();
        r.app.select(0, false, false);
        r.app.add_to_playlist("Vox", false);
        r.frames_until(|a| a.pls.get("Vox").is_some_and(|l| l.paths.len() == 2));
        assert_eq!(r.app.notice.as_ref().unwrap().text, "Not saved: Vox.m3u8 is already there");
        r.app.add_to_playlist("Vox", false);
        r.app.pl_io.finish(Duration::from_secs(10));
        assert_eq!(std::fs::read_to_string(&file).unwrap().matches(".wav").count(), 3);
    }

    /// The folder going away (a drive unplugged) emptied every playlist.
    #[test]
    fn playlists_outlive_their_folder() {
        let Some(mut r) = Rig::new("gone", &[0.1; 3], |c| c.autoplay = false) else { return };
        std::fs::remove_dir_all(r.dir.join("lists")).unwrap();
        r.app.reload_playlists();
        r.frames_until(|a| a.notice.is_some());
        assert_eq!(r.app.pls.get("t").unwrap().paths.len(), 3);
        // Never read at all: no edits until it has been.
        let file = r.dir.join("file");
        std::fs::write(&file, "").unwrap();
        r.app.set_playlist_dir(file); // a file can't be listed
        r.frames_until(|a| a.pl_read == PlRead::Failed);
        assert!(!r.app.playlists_ready());
        // A folder that isn't there yet has no playlists, unless what it
        // would be in isn't there either (a drive that's unplugged).
        r.app.set_playlist_dir(r.dir.join("new"));
        r.frames_until(|a| a.pl_read == PlRead::Done);
        r.app.set_playlist_dir(r.dir.join("unplugged").join("lists"));
        r.frames_until(|a| a.pl_read == PlRead::Failed);
    }

    fn moved_on(from: &'static str) -> impl Fn(&App) -> bool {
        move |a| a.player.current.as_ref().is_some_and(|c| !c.path.ends_with(from))
    }

    /// The place to go on from was a row number, wrong as soon as rows moved.
    #[test]
    fn a_removed_playing_file_is_followed_by_the_next_however_rows_move() {
        type Change = fn(&mut Rig);
        let changes: [(&str, &str, Change); 5] = [
            ("undo above", "4", |r| {
                r.app.select(1, false, false);
                r.app.remove_from_playlist();
                r.frames_until(|a| a.results.len() == 4);
                r.app.undo_remove();
                r.frames_until(|a| a.results.len() == 5);
            }),
            ("new words", "4", |r| {
                r.app.query = "pl:t <2 | 4 | 5>".into();
                r.frames_until(|a| a.results.len() == 3);
            }),
            ("moved", "4", |r| {
                r.app.select(3, false, false); // file 4
                r.app.move_in_playlist(true);
                r.frames_until(|a| a.entry_path(2).is_some_and(|p| p.ends_with("4.wav")));
            }),
            ("sorted", "4", |r| {
                (r.app.cfg.sort, r.app.cfg.ascending) = (SortKey::Name, false);
                r.frames_until(|a| a.entry_path(0).is_some_and(|p| p.ends_with("5.wav")));
            }),
            ("the next one gone too", "5", |r| {
                r.app.select(3, false, false);
                r.app.remove_from_playlist();
                r.frames_until(|a| a.results.len() == 4);
            }),
        ];
        for (what, want, change) in changes {
            let Some(mut r) = Rig::new("follow", &[0.6; 6], |c| (c.autoplay, c.autoplay_next) = (false, true)) else { return };
            r.play(3);
            r.app.remove_from_playlist();
            r.frames_until(|a| a.results.len() == 5);
            change(&mut r);
            assert_eq!(r.minimised_until(moved_on("3.wav")).0, ["3", want], "{what}");
        }
    }

    /// Delete with several rows selected took out only the current one.
    #[test]
    fn delete_takes_out_every_selected_row_and_undo_puts_them_back() {
        let Some(mut r) = Rig::new("delmany", &[0.6; 7], |c| (c.autoplay, c.autoplay_next) = (false, true)) else { return };
        let names = |a: &App| (0..a.results.len()).filter_map(|i| a.entry_path(i)).map(|p| p.file_stem().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>().join("");
        r.play(2);
        r.app.select(1, false, false);
        r.app.extend_to(2, false);
        r.app.toggle_row(4);
        assert_eq!(r.app.multi.len(), 3);
        r.app.remove_from_playlist();
        r.frames_until(|a| a.results.len() == 4);
        assert_eq!(names(&r.app), "0356");
        assert_eq!((r.app.multi.len(), r.app.sel_row, r.app.sel_path.clone()), (0, Some(2), Some(r.dir.join("5.wav"))));
        assert_eq!(r.app.pl_undo.len(), 1, "one Ctrl+Z for them all");
        // The playing row went: on to the first after it that stayed.
        assert_eq!(r.minimised_until(moved_on("2.wav")).0, ["2", "3"]);
        r.app.undo_remove();
        r.frames_until(|a| a.results.len() == 7);
        assert_eq!(names(&r.app), "0123456");
        // The last rows: the selection backs up.
        r.app.select(5, false, false);
        r.app.extend_to(6, false);
        r.app.remove_from_playlist();
        r.frames_until(|a| a.results.len() == 5);
        assert_eq!((r.app.sel_row, r.app.sel_path.clone()), (Some(4), Some(r.dir.join("4.wav"))));
    }

    /// Delete held down can outrun the search: the second one selected the
    /// file it had just taken out.
    #[test]
    fn deletes_faster_than_the_search_keep_a_selection() {
        let Some(mut r) = Rig::new("deletes", &[0.1; 6], |c| c.autoplay = false) else { return };
        r.app.select(1, false, false);
        (0..3).for_each(|_| r.app.remove_from_playlist());
        r.frames_until(|a| a.results.len() == 3);
        assert_eq!((r.app.sel_row, r.app.sel_path.clone()), (Some(1), Some(r.dir.join("4.wav"))));
        // The end of the list: back up.
        r.app.select(2, false, false);
        (0..2).for_each(|_| r.app.remove_from_playlist());
        r.frames_until(|a| a.results.len() == 1);
        assert_eq!((r.app.sel_row, r.app.sel_path.clone()), (Some(0), Some(r.dir.join("0.wav"))));
    }

    /// Ctrl+P's menu is open: what's typed went into the search box.
    #[test]
    fn typing_does_not_reach_the_search_box_from_the_playlist_menu() {
        let Some(mut r) = Rig::new("menu", &[0.1; 3], |c| c.autoplay = false) else { return };
        r.app.select(0, false, false);
        r.app.list_focus = true;
        r.frame(vec![]);
        r.frame(vec![press(Key::P, CTRL)]);
        r.frame(vec![press(Key::Space, Modifiers::NONE), Event::Text(" ".into())]);
        r.frame(vec![press(Key::Backspace, Modifiers::NONE), Event::Text("x".into()), Event::Paste("y".into())]);
        r.frame(vec![press(Key::Tab, Modifiers::NONE)]);
        assert_eq!((r.app.query.as_str(), r.app.pl_menu.as_ref().map(|m| m.hot)), ("pl:t", Some(0)));
        // New…: the name box gets it all.
        r.frame(vec![press(Key::ArrowDown, Modifiers::NONE)]);
        r.frame(vec![press(Key::Enter, Modifiers::NONE)]);
        r.frame(vec![]);
        r.frame(vec![Event::Text("a b".into())]);
        r.frame(vec![press(Key::Backspace, Modifiers::NONE)]);
        assert_eq!(r.app.pl_menu.as_ref().and_then(|m| m.new_name.as_deref()), Some("a "));
        r.frame(vec![press(Key::Escape, Modifiers::NONE)]);
        r.frame(vec![]);
        r.app.list_focus = false;
        r.frame(vec![Event::Text("1".into())]);
        assert_eq!(r.app.query, "pl:t1", "and the search box after it closes");
    }

    /// A playlist that a sync client brought while the menu was open moved
    /// the rows, and Enter added to the one that had come to the highlight.
    #[test]
    fn the_playlist_menus_highlight_stays_on_its_playlist() {
        let Some(mut r) = Rig::new("menu-row", &[0.1; 3], |c| c.autoplay = false) else { return };
        r.app.select(0, false, false);
        r.app.list_focus = true;
        r.frame(vec![]);
        r.frame(vec![press(Key::P, CTRL)]);
        let hot = |a: &App| a.pls.lists.get(a.pl_menu.as_ref().unwrap().hot).map(|l| l.name.clone());
        assert_eq!(hot(&r.app).as_deref(), Some("t"));
        let lists = r.dir.join("lists");
        std::fs::write(lists.join("a.m3u8"), "").unwrap();
        r.app.reload_playlists();
        r.frames_until(|a| a.pls.lists.len() == 2);
        assert_eq!(hot(&r.app).as_deref(), Some("t"));
        // Gone: on "New…".
        std::fs::remove_file(lists.join("t.m3u8")).unwrap();
        r.app.reload_playlists();
        r.frames_until(|a| a.pls.lists.len() == 1);
        assert_eq!(hot(&r.app), None);
    }

    /// egui moved the keyboard on to the volume fader too: ↓ did nothing and
    /// → turned the volume up.
    #[test]
    fn tab_goes_between_the_search_box_and_the_list_only() {
        let Some(mut r) = Rig::new("tab", &[0.1; 5], |c| (c.autoplay, c.volume_db) = (false, -30.0)) else { return };
        r.app.query = String::new();
        r.frames_until(|a| a.res_lists.is_empty() && a.results.len() == 5);
        let search = egui::Id::unique("search");
        for (i, mods) in [Modifiers::NONE, Modifiers::SHIFT, Modifiers::NONE].into_iter().enumerate() {
            r.app.list_focus = false;
            r.app.select(0, false, false);
            r.frame(vec![press(Key::Tab, mods)]);
            assert!(r.app.list_focus);
            for want in 1..3 {
                r.frame(vec![press(Key::ArrowDown, Modifiers::NONE)]);
                assert_eq!(r.app.sel_row, Some(want), "round {i}");
            }
            r.frame(vec![press(Key::ArrowRight, Modifiers::NONE)]);
            assert_eq!(r.app.cfg.volume_db, -30.0);
            r.frame(vec![press(Key::Tab, mods)]);
            assert!(!r.app.list_focus);
            assert_eq!(r.ctx.memory(|m| m.focused()), Some(search));
        }
    }

    #[test]
    fn typing_goes_on_after_tab_filled_in_a_playlist() {
        let Some(mut r) = Rig::new("tab-pl", &[0.1; 5], |c| c.autoplay = false) else { return };
        r.app.query = "pl:".into();
        r.frame(vec![]);
        r.frame(vec![press(Key::Tab, Modifiers::NONE)]);
        assert_eq!(r.app.query, "pl:t ");
        r.frame(vec![Event::Text("4".into())]);
        assert_eq!(r.app.query, "pl:t 4");
    }

    /// A right-click on the fader opens its menu, and also moved the volume
    /// to the pointer: from -30 dB to nearly full with one click.
    #[test]
    fn a_right_click_on_the_fader_leaves_the_volume() {
        let Some(mut r) = Rig::new("fader-right", &[0.1; 2], |c| (c.autoplay, c.volume_db) = (false, -30.0)) else { return };
        (0..2).for_each(|_| r.frame(vec![]));
        let rect = r.ctx.read_response(egui::Id::unique("volume-clicks")).expect("the fader").rect;
        let at = egui::pos2(rect.right() - 12.0, rect.center().y);
        let click = |r: &mut Rig, button| {
            r.frame(vec![Event::PointerMoved(at)]);
            for pressed in [true, false] {
                r.frame(vec![Event::PointerButton { pos: at, button, pressed, modifiers: Modifiers::NONE }]);
                r.frame(vec![]);
            }
        };
        click(&mut r, egui::PointerButton::Middle);
        assert_eq!(r.app.cfg.volume_db, -30.0, "middle button");
        click(&mut r, egui::PointerButton::Secondary);
        assert_eq!(r.app.cfg.volume_db, -30.0, "right button");
        // The left button still sets it.
        let Some(mut r) = Rig::new("fader-left", &[0.1; 2], |c| (c.autoplay, c.volume_db) = (false, -30.0)) else { return };
        (0..2).for_each(|_| r.frame(vec![]));
        click(&mut r, egui::PointerButton::Primary);
        assert!(r.app.cfg.volume_db > -30.0, "{}", r.app.cfg.volume_db);
    }

    /// Nothing in the main window keeps the keyboard, however it got it.
    #[test]
    fn the_fader_and_the_waveform_never_hold_the_keyboard() {
        let Some(mut r) = Rig::new("hold", &[0.1; 5], |c| c.autoplay = false) else { return };
        r.app.select(0, false, false);
        r.frame(vec![]);
        // From a dialog's text box Tab is egui's, and goes on into the window.
        r.app.show_folders = true;
        r.frame(vec![]);
        r.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("folder-input")));
        r.frame(vec![]);
        let mut lists = 0;
        for i in 0..12 {
            r.frame(vec![press(Key::Tab, Modifiers::NONE)]);
            // egui hands it over in the next frame; it's ours in the one after.
            (0..2).for_each(|_| r.frame(vec![]));
            let held = r.ctx.memory(|m| m.focused()).and_then(|f| r.ctx.read_response(f));
            assert!(held.as_ref().is_none_or(|h| h.layer_id.order != egui::Order::Background), "Tab {i}: {:?}", held.map(|h| h.rect));
            if held.is_none() {
                lists += 1;
                r.app.select(0, false, false);
                r.frame(vec![press(Key::ArrowDown, Modifiers::NONE)]);
                assert_eq!(r.app.sel_row, Some(1), "Tab {i}");
            }
        }
        assert!(lists > 0, "never left the dialog");
        r.app.show_folders = false;
        r.frame(vec![]);
        for x in [r.on_wave(0.5), egui::pos2(746.0, 588.0)] {
            r.frame(vec![Event::PointerMoved(x)]);
            r.frame(vec![button(x, egui::PointerButton::Primary, true)]);
            r.frame(vec![button(x, egui::PointerButton::Primary, false)]);
            r.app.select(0, false, false);
            r.frame(vec![press(Key::ArrowDown, Modifiers::NONE)]);
            assert_eq!(r.app.sel_row, Some(1), "after a click at {x}");
        }
    }

    /// Esc stopped the sound and left the menu open.
    #[test]
    fn esc_closes_an_open_menu_and_plays_on() {
        let Some(mut r) = Rig::new("esc", &[5.0; 2], |_| ()) else { return };
        r.play(0);
        r.frames_until(|a| a.player.state() == State::Playing);
        let pos = egui::pos2(14.0, 9.0); // File
        r.frame(vec![Event::PointerMoved(pos)]);
        r.frame(vec![button(pos, egui::PointerButton::Primary, true)]);
        r.frame(vec![button(pos, egui::PointerButton::Primary, false)]);
        r.frame(vec![]);
        assert!(egui::Popup::is_any_open(&r.ctx));
        r.frame(vec![press(Key::Escape, Modifiers::NONE)]);
        r.frame(vec![]);
        assert!(!egui::Popup::is_any_open(&r.ctx));
        assert!(r.app.player.state() == State::Playing);
        r.frame(vec![press(Key::Escape, Modifiers::NONE)]);
        assert!(r.app.player.state() == State::Idle, "with no menu open it stops");
    }

    /// In a dialog's text box Esc leaves the box; it stopped the sound too.
    #[test]
    fn esc_in_the_folders_box_plays_on() {
        let Some(mut r) = Rig::new("esc-box", &[5.0; 2], |_| ()) else { return };
        r.play(0);
        r.frames_until(|a| a.player.state() == State::Playing);
        r.app.show_folders = true;
        (0..3).for_each(|_| r.frame(vec![]));
        // Not by a click: beside the box is Browse…, which opens a window.
        let folder_box = egui::Id::unique("folder-input");
        r.ctx.memory_mut(|m| m.request_focus(folder_box));
        r.frame(vec![]);
        r.frame(vec![Event::Text("F:".into())]);
        assert_eq!(r.app.folder_input, "F:");
        r.frame(vec![press(Key::Escape, Modifiers::NONE)]);
        assert!(r.app.player.state() == State::Playing);
        assert_ne!(r.ctx.memory(|m| m.focused()), Some(folder_box));
        r.frame(vec![press(Key::Escape, Modifiers::NONE)]);
        assert!(r.app.player.state() == State::Idle, "out of the box it stops");
    }

    /// A sound ending while a selection was dragged on it: the drag went on
    /// on the next file.
    #[test]
    fn a_waveform_drag_stays_on_its_file() {
        let Some(mut r) = Rig::new("wdrag", &[0.6, 0.6], |c| c.autoplay_next = true) else { return };
        r.play(0);
        r.frames_until(|a| a.player.state() == State::Playing && a.player.info().is_some());
        let start = |r: &mut Rig| {
            let from = r.on_wave(0.2);
            r.frame(vec![Event::PointerMoved(from)]);
            r.frame(vec![button(from, egui::PointerButton::Primary, true)]);
            for x in [0.4, 0.6] {
                r.frame(vec![Event::PointerMoved(r.on_wave(x))]);
            }
            assert!(r.app.wave_drag.is_some());
        };
        let on = |r: &Rig| r.app.wsel.as_ref().map(|w| w.0.file_name().unwrap().to_owned());
        start(&mut r);
        r.frames_until(|a| a.player.state() == State::Ended);
        (0..5).for_each(|_| r.frame(vec![]));
        assert_eq!(on(&r), Some("0.wav".into()));
        let to = r.on_wave(0.6);
        r.frame(vec![button(to, egui::PointerButton::Primary, false)]);
        assert_eq!(on(&r), Some("0.wav".into()));
        assert!(r.app.player.current.as_ref().is_some_and(|c| c.path.ends_with("0.wav") && c.end.is_some()));
        // Another file under the drag ends it.
        r.app.wsel = None; // a drag from inside it is a file drag
        start(&mut r);
        r.app.select(1, false, false);
        r.frame(vec![Event::PointerMoved(r.on_wave(0.7))]);
        r.frame(vec![button(r.on_wave(0.7), egui::PointerButton::Primary, false)]);
        assert_eq!((on(&r), r.app.wave_drag), (None, None));
        // And with nothing dragged, the list moves on.
        r.play(0);
        r.frames_until(moved_on("0.wav"));
    }

    /// Only the list is drawn, so no OS drag can start.
    #[test]
    fn only_the_left_button_drags_a_file_out() {
        let Some(mut r) = Rig::new("rdrag", &[0.1; 5], |c| c.autoplay = false) else { return };
        r.app.cfg.sort = SortKey::Name; // in the playlist's order it moves the row
        let ctx = egui::Context::default();
        fonts::install(&ctx);
        let screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(900.0, 600.0)));
        // The list alone stands higher up.
        for _ in 0..2 {
            let _ = ctx.run_ui(egui::RawInput { screen_rect, ..Default::default() }, |ui| r.app.table(ui));
        }
        let a = r.app.list_rect.unwrap().left_top() + Vec2::new(60.0, ROW_H * 2.5);
        for (with, drags) in [(egui::PointerButton::Secondary, false), (egui::PointerButton::Middle, false), (egui::PointerButton::Primary, true)] {
            let far = a + Vec2::new(24.0, 0.0);
            for e in [Event::PointerMoved(a), Event::PointerMoved(a), button(a, with, true), Event::PointerMoved(far), button(far, with, false)] {
                let _ = ctx.run_ui(egui::RawInput { screen_rect, events: vec![e], ..Default::default() }, |ui| r.app.table(ui));
            }
            assert_eq!(r.app.drag_out.take().is_some(), drags && DRAG_OUT_SUPPORTED, "{with:?}");
        }
        // [Liam] From one of several selected rows: all of them, still
        // selected. From a row outside them: that row alone.
        let drag = |r: &mut Rig, row: f32| {
            let a = r.app.list_rect.unwrap().left_top() + Vec2::new(60.0, ROW_H * (row + 0.5));
            let far = a + Vec2::new(24.0, 0.0);
            let left = egui::PointerButton::Primary;
            for e in [Event::PointerMoved(a), Event::PointerMoved(a), button(a, left, true), Event::PointerMoved(far), button(far, left, false)] {
                let _ = ctx.run_ui(egui::RawInput { screen_rect, events: vec![e], ..Default::default() }, |ui| r.app.table(ui));
            }
            match r.app.drag_out.take() {
                Some(DragOut::Files(f)) => f.len(),
                _ => 0,
            }
        };
        if DRAG_OUT_SUPPORTED {
            r.app.select(1, false, false);
            r.app.extend_to(3, false);
            assert_eq!((drag(&mut r, 2.0), r.app.multi.len()), (3, 3));
            assert_eq!((drag(&mut r, 0.0), r.app.multi.len()), (1, 0));
        }
    }

    /// One such folder, and no setting was saved any more.
    #[test]
    #[cfg(windows)]
    fn a_folder_that_cannot_be_saved_is_refused() {
        use std::os::windows::ffi::OsStringExt;
        let odd = PathBuf::from(std::ffi::OsString::from_wide(&[0x46, 0x3A, 0x5C, 0xD800, 0x61]));
        assert!(ron::to_string(&Config { roots: vec![odd.clone()], ..Config::without_roots() }).is_err());
        let (mut roots, mut off, mut marks) = (Vec::new(), Vec::new(), Vec::new());
        assert!(!add_root(&mut roots, &mut off, &odd) && !add_bookmark(&mut marks, &odd));
        assert!(roots.is_empty() && marks.is_empty());
        let Some(mut r) = Rig::new("odd", &[0.1], |_| ()) else { return };
        assert_eq!(r.app.settable(Some(odd)), None);
        assert!(r.app.notice.take().is_some_and(|n| n.error));
        assert!(r.app.settable(Some(r.dir.clone())).is_some() && r.app.settable(None).is_none());
        assert!(r.app.notice.is_none());
    }

    /// A power cut while eframe saved: the folders come back from the
    /// safety copy, with a word about it, and later changes go in the copy.
    #[test]
    fn damaged_settings_are_restored_at_start() {
        crate::indexer::sweep_test_temp();
        let dir = std::env::temp_dir().join(format!("totems-app-backup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let copy = dir.join("config-backup.ron");
        let cfg = Config { roots: vec![dir.clone()], playlist_dir: Some(dir.join("lists")), volume_db: MIN_DB, ..Config::without_roots() };
        let good = ron::to_string(&cfg).unwrap();
        std::fs::write(&copy, &good).unwrap();
        let start = |stored: &str| {
            let settings = Settings(stored.into());
            let mut cc = eframe::CreationContext::_new_kittest(egui::Context::default());
            cc.storage = Some(&settings);
            App::with_backup(&cc, Some(copy.clone()))
        };
        let mut app = start(&good[..good.len() / 2]);
        assert_eq!(ron::to_string(&app.cfg).unwrap(), good);
        assert_eq!(app.notice.as_ref().unwrap().text, "Settings restored from the safety copy");
        app.cfg.dark = true;
        eframe::App::save(&mut app, &mut Settings(String::new()));
        eframe::App::on_exit(&mut app, None);
        assert!(load_config(&std::fs::read_to_string(&copy).unwrap()).dark);
        let app = start(&good);
        assert!(!app.cfg.dark && app.notice.is_none(), "good settings win over the copy");
    }

    /// View › Album Artwork shows the selected file's picture: the same one
    /// in the next file isn't loaded again, and a file without one has none.
    /// It and the analyser are never both there.
    #[test]
    fn the_artwork_follows_the_selection() {
        use art_ui::tests::{halves, with_cover};
        let Some(mut r) = Rig::new("art", &[0.1; 4], |c| (c.autoplay, c.artwork) = (false, true)) else { return };
        let cover = |left| with_cover(&halves(300, 200, left, [9, 9, 9], image::ImageFormat::Png));
        for (i, left) in [(0, [200, 0, 0]), (1, [200, 0, 0]), (2, [0, 0, 200])] {
            std::fs::write(r.dir.join(format!("{i}.wav")), cover(left)).unwrap();
        }
        let up = |r: &mut Rig, row: usize| {
            r.app.select(row, false, false);
            let file = r.dir.join(format!("{row}.wav"));
            r.frames_until(|a| a.artwork.as_ref().unwrap().up().is_some_and(|(p, _)| p == file));
            r.app.artwork.as_ref().unwrap().up().unwrap().1
        };
        let (a, b, c) = (up(&mut r, 0), up(&mut r, 1), up(&mut r, 2));
        assert!(a.is_some() && a == b && c.is_some() && c != a, "{a:?} {b:?} {c:?}");
        assert_eq!(up(&mut r, 3), None);
        let a = up(&mut r, 0);
        // Drawn above the waveform, in its own proportions.
        let shapes = r.draw(Vec::new()).shapes;
        let picture = shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Mesh(m) if Some(m.texture_id) == a => Some(m.calc_bounds()),
            _ => None,
        });
        let (picture, list, wave) = (picture.expect("drawn"), r.app.list_rect.unwrap(), r.app.wave_rect.unwrap());
        assert!(picture.top() > list.bottom() && picture.bottom() <= wave.top() + 0.01, "{picture:?} between {list:?} and {wave:?}");
        assert!((picture.width() / picture.height() - 1.5).abs() < 0.02 && (picture.center().x - wave.center().x).abs() < 1.0);
        let on = |r: &mut Rig, modifiers| {
            r.frame(vec![Event::ModifiersChanged(modifiers), press(Key::E, modifiers)]);
            (r.app.spectrum.is_some(), r.app.artwork.is_some())
        };
        let shift = Modifiers::COMMAND | Modifiers::SHIFT;
        let seen: Vec<_> = [Modifiers::COMMAND, shift, shift, Modifiers::COMMAND, Modifiers::COMMAND].map(|m| on(&mut r, m)).into();
        assert_eq!(seen, [(true, false), (false, true), (false, false), (true, false), (false, false)]);
        let both = Config { spectrum: true, artwork: true, ..Config::without_roots() };
        let both = load_config(&ron::to_string(&both).unwrap());
        assert!(both.spectrum && !both.artwork);
    }

    /// The playhead's crown panicked in a window with no room for it.
    #[test]
    fn any_window_size_can_be_drawn() {
        for (art, h) in [(false, None), (false, Some(0.0)), (false, Some(1e30)), (true, Some(f32::NAN)), (true, Some(-50.0)), (true, None)] {
            let Some(mut r) = Rig::new("size", &[0.5; 40], |c| (c.spectrum, c.artwork, c.spectrum_h) = (!art, art, h)) else { return };
            r.play(3);
            r.app.wsel = Some((r.dir.join("3.wav"), 0.1, 0.2));
            for (w, h) in [(420.0, 240.0), (84.0, 48.0), (30.0, 20.0), (24.0, 24.0), (1.0, 1.0), (0.0, 0.0), (4000.0, 90.0), (900.0, 600.0)] {
                for notches in [0.0, 5.0, 200.0, -200.0] {
                    r.app.wave_wheel = [notches; 3];
                    let screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(w, h)));
                    let (app, frame) = (&mut r.app, &mut r.frame);
                    let out = r.ctx.run_ui(egui::RawInput { screen_rect, ..Default::default() }, |ui| {
                        eframe::App::logic(app, ui.ctx(), frame);
                        eframe::App::ui(app, ui, frame);
                    });
                    let _ = r.ctx.tessellate(out.shapes, out.pixels_per_point);
                }
            }
        }
    }

    /// A reload dropped for an edit made meanwhile was never asked for again,
    /// and still let its files be written over, though they were never shown.
    #[test]
    fn a_dropped_reload_is_asked_for_again() {
        let Some(mut r) = Rig::new("dropped", &[0.1; 3], |c| c.autoplay = false) else { return };
        let file = r.dir.join("lists").join("Kicks.m3u8");
        std::fs::write(&file, "F:\\a.wav\nF:\\b.wav\n").unwrap();
        r.app.select(0, false, false);
        r.app.reload_playlists(); // the window gets the focus
        r.app.remove_from_playlist(); // an edit before it lands
        // Made before anything is taken in: refused, and the file is shown.
        r.app.select(1, false, false);
        r.app.add_to_playlist("Kicks", false);
        r.frames_until(|a| a.pls.get("Kicks").is_some_and(|l| l.paths.len() == 2));
        assert_eq!(std::fs::read_to_string(&file).unwrap().matches(".wav").count(), 2);
        assert_eq!(r.app.pls.get("t").unwrap().paths.len(), 2, "the edit stays");
        // Dropped with nothing else to ask for it: it's asked for again.
        std::fs::write(r.dir.join("lists").join("Vox.m3u8"), "F:\\a.wav\n").unwrap();
        r.app.reload_playlists();
        r.app.undo_remove();
        r.frames_until(|a| a.pls.get("Vox").is_some());
        assert_eq!(r.app.pls.get("t").unwrap().paths.len(), 3);
    }

    /// Draw a frame and return what it asks of the OS (nothing is done).
    fn asks(r: &mut Rig, events: Vec<Event>, modifiers: Modifiers) -> egui::PlatformOutput {
        let screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(900.0, 600.0)));
        let mut all = vec![Event::ModifiersChanged(modifiers)];
        all.extend(events);
        let raw = egui::RawInput { screen_rect, events: all, ..Default::default() };
        let (app, frame) = (&mut r.app, &mut r.frame);
        let out = r.ctx.run_ui(raw, |ui| {
            eframe::App::logic(app, ui.ctx(), frame);
            eframe::App::ui(app, ui, frame);
        });
        out.platform_output
    }

    /// The cells take no room, and the Path cell was taken to have none: a
    /// click on it was one on the row, and a right-click did nothing.
    #[test]
    fn clicks_on_the_path_cell_are_its_own() {
        let Some(mut r) = Rig::new("path-cell", &[0.1; 5], |c| c.autoplay = false) else { return };
        r.app.select(0, false, false);
        r.frame(vec![]);
        let y = r.app.list_rect.unwrap().top() + ROW_H * 2.5; // row 2
        let (name, path) = (egui::pos2(r.app.header_rects[0].center().x, y), egui::pos2(r.app.header_rects[1].center().x, y));
        let click = |r: &mut Rig, pos, which, modifiers| {
            let event = |pressed| Event::PointerButton { pos, button: which, pressed, modifiers };
            asks(r, vec![Event::PointerMoved(pos)], modifiers);
            asks(r, vec![event(true)], modifiers);
            asks(r, vec![event(false)], modifiers)
        };
        let copied = |out: &egui::PlatformOutput| {
            out.commands.iter().find_map(|c| if let egui::OutputCommand::CopyText(t) = c { Some(t.clone()) } else { None })
        };
        let (left, right) = (egui::PointerButton::Primary, egui::PointerButton::Secondary);
        let folder = r.app.entry_path(2).unwrap().parent().unwrap().to_string_lossy().into_owned();
        assert_eq!(copied(&click(&mut r, path, right, Modifiers::NONE)), Some(folder));
        let file = r.app.entry_path(2).unwrap().to_string_lossy().into_owned();
        assert_eq!(copied(&click(&mut r, name, right, Modifiers::NONE)), Some(file));
        // Ctrl+click: opens the folder (not from a test) and selects nothing.
        let out = click(&mut r, path, left, CTRL);
        assert_eq!(out.cursor_icon, egui::CursorIcon::PointingHand);
        assert_eq!((r.app.sel_row, rows(&r.app)), (Some(0), vec![]));
        // On the name it's the row's.
        std::thread::sleep(Duration::from_millis(400)); // not a double-click
        click(&mut r, name, left, CTRL);
        assert_eq!(rows(&r.app), [0, 2]);
    }

    /// A cell takes no room, so a column fitted to its cells shut to its
    /// narrowest.
    #[test]
    fn a_column_can_be_fitted_to_its_text() {
        let Some(mut r) = Rig::new("divider", &[0.1; 3], |c| c.autoplay = false) else { return };
        (0..3).for_each(|_| r.frame(vec![]));
        // A double-click on a divider: whatever egui_extras makes of it, the
        // column stays wide enough.
        let folder = r.app.entry_path(0).unwrap().parent().unwrap().to_string_lossy().into_owned();
        let text = |ctx: &egui::Context, t: &str, font: &FontId| ctx.fonts_mut(|f| f.layout_no_wrap(t.into(), font.clone(), Color32::WHITE).size().x);
        let (name, sub) = (fonts::font(fonts::NAMES, NAME_FONT), FontId::proportional(SUB_FONT));
        let pos = egui::pos2(r.app.header_rects[1].right(), r.app.list_rect.unwrap().top() + 30.0);
        r.frame(vec![Event::PointerMoved(pos)]);
        for pressed in [true, false, true, false] {
            r.frame(vec![button(pos, egui::PointerButton::Primary, pressed)]);
        }
        (0..3).for_each(|_| r.frame(vec![]));
        assert!(r.app.header_rects[1].width() > text(&r.ctx, &folder, &sub) + CELL_PAD);
        // Fitted: as wide as the longest cell, or the heading, each in its
        // own font.
        let long = "a much longer name than that.wav";
        for (cells, longest, font) in [(["short", long], long, &name), (["", "1"], "Date Modified", &sub)] {
            let mut widths = Vec::new();
            for fit in [false, true, false, false] {
                let app = &mut r.app;
                let screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(900.0, 600.0)));
                let _ = r.ctx.run_ui(egui::RawInput { screen_rect, ..Default::default() }, |ui| {
                    let table = TableBuilder::new(ui).id_salt(longest).column(Column::initial(200.0).at_least(20.0).auto_size_this_frame(fit)).column(Column::remainder());
                    let table = table.resizable(true).header(HEAD_H, |mut h| {
                        h.col(|ui| {
                            widths.push(ui.max_rect().width());
                            app.header_cell(ui, "Date Modified", None, false, NAME_PAD);
                        });
                    });
                    table.body(|mut b| {
                        for t in cells {
                            let job = LayoutJob::simple_singleline(t.into(), name.clone(), Color32::WHITE);
                            b.row(ROW_H, |mut row| _ = row.col(|ui| cell_text(ui, job, NAME_PAD, false, Color32::BLACK, false, None)));
                        }
                    });
                });
            }
            let need = text(&r.ctx, longest, font) + NAME_PAD;
            assert_eq!(widths[0], 200.0);
            assert!(widths[3] >= need && widths[3] < need + 10.0, "{longest}: {widths:?}, needs {need}");
        }
    }
}

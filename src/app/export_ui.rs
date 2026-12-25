//! File › Export for Phone…: the window. It is the Playlists window's twin
//! with a tick for each playlist. The counting and copying are on threads of
//! their own (`core/src/export.rs`); this only starts them and shows how far
//! they are.

use super::*;
use crate::export::{Done, Outcome, Progress};
use crossbeam_channel::{Receiver, Sender};
use std::hash::{Hash, Hasher};

pub(super) struct ExportUi {
    pub open: bool,
    input: String,
    repaint: Arc<dyn Fn() + Send + Sync>,
    tx: Sender<Done>,
    rx: Receiver<Done>,
    /// The newest thread's tag: what an older one reports is dropped.
    tag: u64,
    /// What `count` is of (`ticked`'s mark). None: count again.
    counted: Option<u64>,
    /// Files, bytes and missing files of the ticked playlists.
    count: Option<(usize, u64, usize)>,
    running: Option<Arc<Progress>>,
    /// How the last export went, until something else is ticked.
    result: Option<String>,
}

impl ExportUi {
    pub fn new(repaint: Arc<dyn Fn() + Send + Sync>) -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        Self { open: false, input: String::new(), repaint, tx, rx, tag: 0, counted: None, count: None, running: None, result: None }
    }

    /// File › Export for Phone… was chosen: files may have come and gone.
    pub fn show(&mut self) {
        (self.open, self.counted) = (true, None);
    }

    /// The app is closing: a copy under way stops at its next megabyte.
    pub fn stop(&self) {
        if let Some(progress) = &self.running {
            progress.stop.store(true, Relaxed);
        }
    }
}

fn fmt_files(n: usize) -> String {
    format!("{} file{}", fmt_int(n as u64), if n == 1 { "" } else { "s" })
}

const MB: u64 = 1 << 20;
const GB: u64 = 1 << 30;

/// "212 MB", "3.2 GB".
fn fmt_bytes(b: u64) -> String {
    if b >= GB { format!("{:.1} GB", b as f64 / GB as f64) } else { format!("{} MB", fmt_int(b.div_ceil(MB))) }
}

/// "96 of 212 MB", "1.4 of 3.2 GB".
fn fmt_bytes_of(done: u64, all: u64) -> String {
    if all >= GB {
        format!("{:.1} of {:.1} GB", done as f64 / GB as f64, all as f64 / GB as f64)
    } else {
        format!("{} of {} MB", fmt_int(done / MB), fmt_int(all.div_ceil(MB)))
    }
}

/// The status bar's line, and the window's, for an export that has ended.
fn outcome_text(o: &Outcome) -> (String, bool) {
    let missing = if o.missing > 0 { format!("  ·  {} missing", fmt_int(o.missing as u64)) } else { String::new() };
    if o.stopped {
        ("Export stopped".into(), false)
    } else if o.failed > 0 {
        (format!("Export: {} not copied ({})", fmt_files(o.failed), o.error.as_deref().unwrap_or("?")), true)
    } else {
        (format!("Exported {}, {}{missing}", fmt_files(o.files), fmt_bytes(o.bytes)), false)
    }
}

impl App {
    fn export_ticked(&self) -> Vec<Playlist> {
        self.pls.lists.iter().filter(|l| !self.cfg.export_off.contains(&l.name)).cloned().collect()
    }

    /// Changes when another count is due: other playlists ticked, or files
    /// added to or taken out of one.
    fn export_mark(&self) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for l in self.pls.lists.iter().filter(|l| !self.cfg.export_off.contains(&l.name)) {
            (&l.name, l.paths.len()).hash(&mut h);
        }
        h.finish()
    }

    /// Take in what the export threads have reported.
    pub(super) fn pump_export(&mut self) {
        while let Ok(done) = self.export.rx.try_recv() {
            match done {
                Done::Planned { tag, files, bytes, missing } if tag == self.export.tag => self.export.count = Some((files, bytes, missing)),
                Done::Ran { tag, outcome } if tag == self.export.tag => {
                    self.export.running = None;
                    let (text, error) = outcome_text(&outcome);
                    self.notice = Some(if error { Notice::error(text.clone()) } else { Notice::info(&text) });
                    self.export.result = Some(text);
                }
                _ => {}
            }
        }
    }

    /// The folder to export to was picked.
    fn set_export_dir(&mut self, dir: PathBuf) {
        if crate::export::clashes(&dir, &self.pls.dir) {
            self.notice = Some(Notice::error("That folder holds Totems' own playlists: pick another".into()));
            return;
        }
        self.export.input.clear();
        self.export.result = None;
        self.cfg.export_dir = Some(dir);
    }

    fn start_export(&mut self) {
        let Some(dir) = self.cfg.export_dir.clone() else { return };
        let progress = Arc::new(Progress::default());
        self.export.tag += 1;
        self.export.result = None;
        self.export.running = Some(progress.clone());
        crate::export::spawn_run(self.export_ticked(), dir, self.export.tag, progress, self.export.tx.clone(), self.export.repaint.clone());
    }

    pub(super) fn export_window(&mut self, ctx: &egui::Context) {
        let mut open = self.export.open;
        let p = self.pal();
        let small = FontId::proportional(12.0);
        let heading = egui::TextStyle::Heading.resolve(&ctx.global_style());
        let close_w = ctx.fonts_mut(|f| f.row_height(&heading));
        let title = (egui::Atom::custom(egui::IdSalt::new("export-title-pad"), Vec2::splat(close_w)), "Export for Phone");

        let mark = self.export_mark();
        if self.export.counted != Some(mark) && self.export.running.is_none() {
            self.export.tag += 1;
            (self.export.counted, self.export.count, self.export.result) = (Some(mark), None, None);
            crate::export::spawn_plan(self.export_ticked(), self.export.tag, self.export.tx.clone(), self.export.repaint.clone());
        }
        let line = match (&self.export.running, &self.export.result, self.export.count) {
            (Some(pr), ..) => match (pr.of_files.load(Relaxed), pr.of_bytes.load(Relaxed)) {
                (0, _) => "…".to_string(),
                (files, bytes) => {
                    // The file being copied, not the ones done.
                    let at = (pr.files.load(Relaxed) + 1).min(files);
                    format!("Copying {} of {}  ·  {}", fmt_int(at), fmt_int(files), fmt_bytes_of(pr.bytes.load(Relaxed), bytes))
                }
            },
            (None, Some(result), _) => result.clone(),
            (None, None, Some((files, bytes, missing))) => {
                let missing = if missing > 0 { format!("  ·  {} missing", fmt_int(missing as u64)) } else { String::new() };
                format!("{}  ·  {}{missing}", fmt_files(files), fmt_bytes(bytes))
            }
            (None, None, None) => "…".to_string(),
        };
        let running = self.export.running.is_some();
        let ready = self.cfg.export_dir.is_some() && self.export.count.is_some_and(|(files, ..)| files > 0);

        let mut toggled: Option<String> = None;
        let mut new_dir: Option<PathBuf> = None;
        let mut pressed = false;
        egui::Window::new(title)
            .id(egui::Id::unique("export"))
            .open(&mut open)
            .collapsible(false)
            .auto_sized()
            .frame(egui::Frame::window(&ctx.global_style()).inner_margin(egui::Margin { left: 6, right: 8, top: 6, bottom: 6 }))
            .show(ctx, |ui| {
                ui.label(RichText::new("Ticked playlists are copied").font(small.clone()).color(p.dim));
                ui.add_space(4.0);
                egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for l in &self.pls.lists {
                        let on = !self.cfg.export_off.contains(&l.name);
                        ui.horizontal(|ui| {
                            // Not while it copies: the count below is of what is being copied.
                            if tick_square(ui, p, on).clicked() && !running {
                                toggled = Some(l.name.clone());
                            }
                            ui.label(RichText::new(&l.name).font(small.clone()).color(if on { p.text } else { p.dim }));
                            ui.label(RichText::new(fmt_int(l.paths.len() as u64)).font(small.clone()).color(p.dim));
                        });
                    }
                    if self.pls.lists.is_empty() {
                        ui.label(RichText::new("No playlists").font(small.clone()).color(p.dim));
                    }
                });
                ui.add_space(6.0);
                ui.label(RichText::new("Folder").font(small.clone()).color(p.dim));
                match &self.cfg.export_dir {
                    Some(dir) => ui.label(RichText::new(dir.to_string_lossy()).font(small.clone())),
                    None => ui.label(RichText::new("None yet").font(small.clone()).color(p.dim)),
                };
                ui.add_space(2.0);
                if let Some(dir) = folder_entry_row(ui, p, &mut self.export.input, "export-input") {
                    new_dir = Some(dir);
                }
                ui.add_space(6.0);
                ui.label(RichText::new(line).font(small.clone()).color(p.dim));
                ui.add_space(2.0);
                pressed = if running { ui.button("Stop").clicked() } else { ui.add_enabled(ready, egui::Button::new("Export")).clicked() };
            });
        self.export.open = open;
        if let Some(name) = toggled {
            match self.cfg.export_off.iter().position(|n| *n == name) {
                Some(i) => drop(self.cfg.export_off.remove(i)),
                None => self.cfg.export_off.push(name),
            }
        }
        if !running && let Some(dir) = self.settable(new_dir) {
            self.set_export_dir(dir);
        }
        if pressed && running {
            self.export.stop();
        } else if pressed {
            self.start_export();
        }
        if self.export.running.is_some() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::super::app_tests::Rig;
    use super::*;

    /// The whole way through the app: tick, count, export, notice.
    #[test]
    fn export_for_phone_copies_the_ticked_playlists() {
        let Some(mut r) = Rig::new("export", &[0.1, 0.2], |_| ()) else { return };
        let x = r.dir.join("phone");
        std::fs::create_dir_all(&x).unwrap();
        r.app.export.show();
        r.frames_until(|a| a.export.count.is_some());
        assert_eq!(r.app.export.count.map(|(files, _, missing)| (files, missing)), Some((2, 0)));
        assert!(r.app.cfg.export_dir.is_none(), "nowhere to export to yet");
        r.app.start_export();
        assert!(r.app.export.running.is_none());

        r.app.set_export_dir(x.clone());
        r.app.start_export();
        r.frames_until(|a| a.export.result.is_some());
        let result = r.app.export.result.clone().unwrap();
        assert!(result.starts_with("Exported 2 files, 1 MB"), "{result}");
        assert_eq!(r.app.notice.as_ref().map(|n| (n.text.clone(), n.error)), Some((result, false)));
        let lists = x.join(crate::export::PLAYLISTS);
        let files = crate::playlist::parse_m3u(&std::fs::read_to_string(lists.join("t.m3u8")).unwrap(), &lists);
        assert_eq!(files.len(), 2);
        assert!(files.iter().all(|f| f.starts_with(&x) && f.is_file()), "{files:?}");

        // Unticked, a playlist is not counted.
        r.app.cfg.export_off.push("t".into());
        r.frames_until(|a| a.export.result.is_none() && a.export.count.is_some());
        assert_eq!(r.app.export.count, Some((0, 0, 0)));
    }

    #[test]
    fn sizes_read_as_megabytes_then_gigabytes() {
        assert_eq!(fmt_bytes(0), "0 MB");
        assert_eq!(fmt_bytes(1), "1 MB");
        assert_eq!(fmt_bytes(212 * MB), "212 MB");
        assert_eq!(fmt_bytes(GB * 16 / 5), "3.2 GB");
        assert_eq!(fmt_bytes_of(96 * MB, 212 * MB), "96 of 212 MB");
        assert_eq!(fmt_files(1), "1 file");
    }
}

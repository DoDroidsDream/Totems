#![cfg_attr(all(windows, not(debug_assertions), not(test)), windows_subsystem = "windows")]

mod advert;
mod app;
mod config_backup;
mod fonts;
mod spectrum;

// Everything but the window is the core (`core/`): the rest of the app says
// `crate::player`, `crate::index`… as if it were here.
use totems_core::{decode, export, index, indexer, player, playlist, query, region, selection, sync, workers};

use eframe::egui;

/// Set in a copy the preview driver started (`.claude/tools/drive-preview.ps1`):
/// the folder holding that copy's own settings. It never writes the real
/// ones, and Phone Sync in it listens to this PC only.
pub fn preview_dir() -> Option<std::path::PathBuf> {
    std::env::var_os("TOTEMS_PREVIEW").map(Into::into)
}

fn main() -> eframe::Result {
    let preview = preview_dir();
    let mut viewport = egui::ViewportBuilder::default().with_title(app::APP_NAME).with_inner_size([1100.0, 680.0]).with_min_inner_size([420.0, 240.0]);
    // eframe shows every window after its first frame, wherever its saved
    // settings put it: so the driver's copy has none saved, and is born on
    // the screen the driver names (`x,y` in points), not on the main one.
    let at = std::env::var("TOTEMS_PREVIEW_AT").ok().and_then(|at| {
        let (x, y) = at.split_once(',')?;
        Some([x.trim().parse::<f32>().ok()?, y.trim().parse::<f32>().ok()?])
    });
    if let (Some(_), Some(at)) = (&preview, at) {
        viewport = viewport.with_position(at);
    }
    let options = eframe::NativeOptions {
        viewport,
        // Where that copy was is not kept.
        persist_window: preview.is_none(),
        persistence_path: preview.map(|dir| dir.join("app.ron")),
        ..Default::default()
    };
    eframe::run_native(app::APP_NAME, options, Box::new(|cc| Ok(Box::new(app::App::new(cc)))))
}

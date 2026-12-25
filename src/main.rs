#![cfg_attr(all(windows, not(debug_assertions), not(test)), windows_subsystem = "windows")]

mod advert;
mod app;
mod config_backup;
mod fonts;
mod spectrum;

// Everything but the window is the core (`core/`): the rest of the app says
// `crate::player`, `crate::index`… as if it were here.
use totems_core::{decode, export, index, indexer, player, playlist, query, region, selection, sync, tap, workers};

use eframe::egui;

fn main() -> eframe::Result {
    // The preview driver (.claude/tools/drive-preview.ps1) starts a copy out
    // of sight, puts it on another screen and shows it there; where that copy
    // was is not kept.
    let driven = std::env::var_os("TOTEMS_START_HIDDEN").is_some();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(app::APP_NAME)
            .with_inner_size([1100.0, 680.0])
            .with_min_inner_size([420.0, 240.0])
            .with_visible(!driven),
        persist_window: !driven,
        ..Default::default()
    };
    eframe::run_native(app::APP_NAME, options, Box::new(|cc| Ok(Box::new(app::App::new(cc)))))
}

//! Totems without a window: the index, search, decoding, the playback engine
//! and playlists. No UI code and no UI dependency, so it also builds for a
//! phone. The desktop app is the `totems` package at the repository root.

use std::path::PathBuf;

/// Set in a preview copy (`.claude/tools/drive-preview.ps1`): the folder
/// that holds everything that copy has of its own: settings, index,
/// playlists, exports and `library`, the only folder it indexes. A program
/// built under `target/preview` is one however it was started.
/// **[Liam] No preview reads his drives**: each start used to walk them all,
/// the backup drive too, dozens of times a day.
pub fn preview_dir() -> Option<PathBuf> {
    static DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        std::env::var_os("TOTEMS_PREVIEW").map(Into::into).or_else(|| preview_of(&std::env::current_exe().ok()?))
    })
    .clone()
}

/// `…/target/preview/release/totems.exe` → `…/target/preview/data`.
fn preview_of(exe: &std::path::Path) -> Option<PathBuf> {
    let preview = exe.parent()?.parent()?;
    (preview.ends_with("target/preview")).then(|| preview.join("data"))
}

#[cfg(test)]
#[test]
fn a_preview_build_is_a_preview_without_being_told() {
    use std::path::Path;
    assert_eq!(preview_of(Path::new("F:/T/target/preview/release/totems.exe")), Some("F:/T/target/preview/data".into()));
    assert_eq!(preview_of(Path::new("F:/T/target/latest/totems.exe")), None);
    assert_eq!(preview_of(Path::new("F:/T/target/release/totems.exe")), None);
}

pub mod artwork;
pub mod decode;
pub mod dsp;
pub mod export;
pub mod index;
pub mod indexer;
pub mod player;
pub mod playlist;
pub mod query;
pub mod region;
pub mod selection;
pub mod spectrum;
pub mod sync;
pub mod tap;
pub mod workers;

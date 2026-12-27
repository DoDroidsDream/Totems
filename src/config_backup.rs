//! A safety copy of the settings. eframe writes its `app.ron` in place, so a
//! power cut in the middle of a save leaves it unreadable, and Totems would
//! start with no folders, bookmarks or anything else. The copy sits beside it
//! and is only ever replaced whole.

use crate::app::{APP_NAME, Config, load_config, readable_config};
use crossbeam_channel::{Receiver, Sender, unbounded};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Beside eframe's `app.ron`; None: no copy is kept. Never the real folder
/// in a test.
pub fn default_path() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    // The preview driver's copy keeps its own, beside its own settings.
    if let Some(dir) = crate::preview_dir() {
        return Some(dir.join("config-backup.ron"));
    }
    eframe::storage_dir(APP_NAME).map(|d| d.join("config-backup.ron"))
}

/// The settings to start with, and whether they come from the safety copy:
/// only when eframe has none, or none that can be read.
pub fn load(stored: Option<&str>, copy: Option<&Path>) -> (Config, bool) {
    if !stored.is_some_and(readable_config)
        && let Some(text) = copy.and_then(|p| std::fs::read_to_string(p).ok())
        && readable_config(&text)
    {
        return (load_config(&text), true);
    }
    (stored.map(load_config).unwrap_or_default(), false)
}

/// The stored settings are no good and the copy is there but can't be read
/// (another program has it open), after a few tries.
pub fn copy_unreadable(stored: Option<&str>, copy: Option<&Path>) -> bool {
    let Some(copy) = copy.filter(|_| !stored.is_some_and(readable_config)) else { return false };
    for _ in 0..5 {
        match std::fs::read(copy) {
            Ok(_) => return false,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return false,
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
    true
}

/// Writes the copy on a thread of its own: making sure it's on the disk can
/// take a while, and the UI doesn't wait for disks.
pub struct Backup {
    tx: Option<Sender<String>>,
    /// Hangs up when the thread is done.
    done: Receiver<()>,
}

impl Backup {
    pub fn start(path: Option<PathBuf>) -> Self {
        let (tx, rx) = unbounded::<String>();
        let (done_tx, done) = unbounded();
        let tx = path.and_then(|path| {
            let run = move || {
                let _done = done_tx;
                let mut last = None;
                while let Ok(mut text) = rx.recv() {
                    while let Ok(newer) = rx.try_recv() {
                        text = newer;
                    }
                    // A failed write is tried again at the next save.
                    let _ = write_if_new(&path, &mut last, text);
                }
            };
            std::thread::Builder::new().name("config-backup".into()).spawn(run).ok().map(|_| tx)
        });
        Self { tx, done }
    }

    /// Called at every save, changed or not: the thread compares.
    pub fn save(&self, cfg: &Config) {
        if let Some(tx) = &self.tx
            && let Ok(text) = ron::to_string(cfg)
        {
            let _ = tx.send(text);
        }
    }

    /// Totems is closing: wait for the last write, `most` at most.
    pub fn finish(&mut self, most: Duration) {
        if self.tx.take().is_some() {
            let _ = self.done.recv_timeout(most);
        }
    }
}

/// Write `text` unless it's what was written `last` (the first time: what
/// the file holds). Returns whether it wrote.
fn write_if_new(path: &Path, last: &mut Option<String>, text: String) -> std::io::Result<bool> {
    if last.is_none() {
        *last = std::fs::read_to_string(path).ok();
    }
    if last.as_ref() == Some(&text) {
        return Ok(false);
    }
    write_atomic(path, &text)?;
    *last = Some(text);
    Ok(true)
}

/// Through a temp file that's on the disk before it takes the old one's
/// place: a power cut leaves the old copy or the new one, never half.
fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Two copies of Totems never share a temp file.
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let write = || {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()
    };
    write().and_then(|()| std::fs::rename(&tmp, path)).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Bookmark;
    use crate::player::OutDevice;
    use crate::query::{Options, SortKey};
    use std::time::SystemTime;

    /// A new empty folder, and the copy's path in it.
    fn temp(name: &str) -> (PathBuf, PathBuf) {
        crate::indexer::sweep_test_temp();
        let dir = std::env::temp_dir().join(format!("totems-backup-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let copy = dir.join("config-backup.ron");
        (dir, copy)
    }

    /// No field at its default, and every one named: a new field has to be
    /// added here too.
    fn full() -> Config {
        Config {
            roots: vec!["F:/Samples".into(), "G:/Foley, (old)".into()],
            roots_off: vec!["G:/Foley, (old)".into()],
            opts: Options { match_case: true, match_path: true, regex: true },
            sort: SortKey::Modified,
            ascending: false,
            dark: true,
            volume_db: -6.5,
            soft_clip: false,
            autoplay: false,
            autoplay_next: true,
            shuffle_playlist: true,
            loop_playlist: true,
            looping: true,
            loop_xfade: true,
            bookmarks: vec![Bookmark { path: "F:/Samples/Drums".into(), key: Some(3) }],
            playlist_dir: Some("F:/Lists".into()),
            output_device: Some(OutDevice { id: "wasapi:x".into(), name: "Desk".into() }),
            classic_dark: true,
            spectrum: true,
            artwork: false, // never with the spectrum: `good_settings_ignore_the_copy`
            spectrum_h: Some(123.0),
            export_dir: Some("D:/Phone".into()),
            export_off: vec!["test, (old)".into()],
            sync_on: true,
            sync_id: "0123456789abcdef0123456789abcdef".into(),
            sync_phones: vec![totems_core::sync::server::Phone { name: "iPhone (2)".into(), token: "ab".repeat(32), device: "d-1".into(), paired: 1_766_700_000, synced: 1_766_700_100, files: 9, bytes: 222_298_112 }],
        }
    }

    fn text(c: &Config) -> String {
        ron::to_string(c).unwrap()
    }

    fn save(copy: &Path, c: &Config) {
        let mut b = Backup::start(Some(copy.into()));
        b.save(c);
        b.finish(Duration::from_secs(10));
    }

    #[test]
    fn damaged_settings_come_back_from_the_copy() {
        let (_, copy) = temp("damaged");
        let want = text(&full());
        save(&copy, &full());
        let nuls = "\0".repeat(want.len());
        for bad in [None, Some(""), Some("garbage"), Some(nuls.as_str()), Some("(roots:7)")] {
            let (c, restored) = load(bad, Some(&copy));
            assert!(restored, "{bad:?}");
            assert_eq!(text(&c), want, "{bad:?}");
        }
        // Cut short anywhere.
        for (n, _) in want.char_indices() {
            let (c, restored) = load(Some(&want[..n]), Some(&copy));
            assert!(restored && text(&c) == want, "cut at {n}");
        }
    }

    #[test]
    fn no_settings_and_no_copy_is_a_first_run() {
        let (dir, copy) = temp("first");
        for p in [None, Some(copy.as_path())] {
            let (c, restored) = load(None, p);
            assert!(!restored);
            assert_eq!(text(&c), text(&Config::default()));
        }
        // A damaged copy is no copy.
        std::fs::write(&copy, &text(&full())[..40]).unwrap();
        let (c, restored) = load(None, Some(&copy));
        assert!(!restored && text(&c) == text(&Config::default()));
        assert_eq!(std::fs::read_dir(dir).unwrap().count(), 1, "loading writes nothing");
    }

    #[test]
    fn good_settings_ignore_the_copy() {
        let (_, copy) = temp("stale");
        save(&copy, &full());
        let now = text(&Config { roots: vec!["H:/New".into()], ..full() });
        let (c, restored) = load(Some(&now), Some(&copy));
        assert!(!restored && text(&c) == now);
        let art = text(&Config { spectrum: false, artwork: true, ..full() });
        assert!(text(&load(Some(&art), None).0) == art);
        assert!(load(Some(&art.replace("sort:Modified", "sort:Unheard")), None).0.artwork);
        // One field from another version: that field alone falls back (B41).
        let (c, restored) = load(Some(&now.replace("sort:Modified", "sort:Unheard")), Some(&copy));
        assert!(!restored && c.sort == SortKey::Name);
        assert_eq!((c.roots, c.volume_db), (vec![PathBuf::from("H:/New")], -6.5));
        let (c, restored) = load(Some(&now.replace("classic_dark:true", "classic_dark:7,newer:Some(Kind(a:1))")), Some(&copy));
        assert!(!restored && !c.classic_dark && c.roots == [PathBuf::from("H:/New")]);
        // An old config with fewer fields.
        assert!(!load(Some("(roots:[])"), Some(&copy)).1);
    }

    #[test]
    fn the_copy_is_rewritten_only_when_something_changed() {
        let (_, copy) = temp("same");
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        let age = || std::fs::File::options().write(true).open(&copy).unwrap().set_modified(old).unwrap();
        let modified = || std::fs::metadata(&copy).unwrap().modified().unwrap();
        save(&copy, &full());
        age();
        save(&copy, &full());
        assert_eq!(modified(), old, "the next run, nothing changed");
        let mut last = None;
        assert!(!write_if_new(&copy, &mut last, text(&full())).unwrap());
        let changed = Config { volume_db: -7.0, ..full() };
        assert!(write_if_new(&copy, &mut last, text(&changed)).unwrap());
        assert!(modified() != old);
        age();
        assert!(!write_if_new(&copy, &mut last, text(&changed)).unwrap());
        assert_eq!(modified(), old, "the same run, nothing changed");
    }

    #[test]
    fn writing_leaves_no_temp_file() {
        let (dir, copy) = temp("tidy");
        for v in [-1.0, -2.0, -3.0] {
            save(&copy, &Config { volume_db: v, ..full() });
        }
        assert_eq!(load(None, Some(&copy)).0.volume_db, -3.0, "the newest replaces the old");
        let names = || std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect::<Vec<_>>();
        assert_eq!(names(), ["config-backup.ron"]);
        // Nor does a write that fails: a folder is in the way.
        std::fs::remove_file(&copy).unwrap();
        std::fs::create_dir(&copy).unwrap();
        assert!(write_atomic(&copy, "x").is_err());
        assert_eq!(names(), ["config-backup.ron"]);
    }

    #[test]
    fn tests_have_no_real_copy() {
        assert_eq!(default_path(), None);
    }
}

//! File › Export for Phone: copy the files of some playlists into one folder
//! that the phone app's Documents folder can be filled from.
//!
//! The format (agreed with the phone side, see "Export for Phone" in
//! `docs/ARCHITECTURE.md`), for an export folder `X`:
//!
//! - `X\Playlists\Mix.m3u8`
//! - `X\F\Samples\Kicks\a.wav` for `F:\Samples\Kicks\a.wav`: the tree mirrors
//!   the PC's paths, the drive letter as a folder. A network file
//!   `\\server\share\a.wav` goes to `X\UNC\server\share\a.wav`: no drive is
//!   called UNC, so the mapping can be turned round exactly.
//! - the playlist's line for that file: `../F/Samples/Kicks/a.wav`
//!   (`playlist::to_m3u_relative`), which the phone reads as it is.
//!
//! Nothing here is on the UI thread: `spawn_plan` and `spawn_run` each start
//! a thread and report through a channel.

use crate::index::norm_lower;
use crate::playlist::{Playlist, key, to_m3u_relative};
use crossbeam_channel::Sender;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, SystemTime};

/// The folder network files go under.
pub const UNC: &str = "UNC";
/// The folder the playlists go in.
pub const PLAYLISTS: &str = "Playlists";
/// What a file is called while it is being copied.
const PART: &str = ".totems-part";

/// Where a file goes below the export folder, as folder names and then the
/// file's: `F:\Samples\a.wav` → `F`, `Samples`, `a.wav`. None for a path that
/// isn't a full Windows path to a file, or has `..` in it.
pub fn mirror(path: &str) -> Option<Vec<String>> {
    let sep = |b: u8| b == b'\\' || b == b'/';
    let (first, rest, unc) = if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        (UNC.to_string(), rest, true)
    } else {
        let p = path.strip_prefix(r"\\?\").unwrap_or(path);
        let b = p.as_bytes();
        if b.len() > 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && sep(b[2]) {
            ((b[0] as char).to_ascii_uppercase().to_string(), &p[3..], false)
        } else if b.len() > 2 && sep(b[0]) && sep(b[1]) {
            (UNC.to_string(), &p[2..], true)
        } else {
            return None;
        }
    };
    let mut parts = vec![first];
    for part in rest.split(['\\', '/']) {
        match part {
            "" | "." => {}
            ".." => return None,
            part => parts.push(part.to_string()),
        }
    }
    // A drive and a name at least; for a network file a server and a share too.
    (parts.len() >= if unc { 4 } else { 2 }).then_some(parts)
}

/// Where files go below an export folder: `mirror`, with every folder in the
/// spelling it was first seen with. Windows takes `Kicks` and `kicks` for one
/// folder; the phone doesn't.
#[derive(Default)]
pub struct Tree {
    folders: HashMap<String, String>,
}

impl Tree {
    /// The folder names and then the file's. None as for `mirror`.
    pub fn place(&mut self, path: &str) -> Option<Vec<String>> {
        let mut parts = mirror(path)?;
        let (mut folder, last) = (String::new(), parts.len() - 1);
        for part in &mut parts[..last] {
            folder.push('/');
            folder += &norm_lower(part);
            *part = self.folders.entry(folder.clone()).or_insert_with(|| part.clone()).clone();
        }
        Some(parts)
    }
}

/// One file to copy.
#[derive(Debug)]
pub struct Item {
    pub src: PathBuf,
    /// Where it goes, from the export folder.
    pub rel: PathBuf,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

/// What an export of some playlists comes to.
#[derive(Debug, Default)]
pub struct Plan {
    /// Each file once, however many playlists name it.
    pub items: Vec<Item>,
    /// Each playlist's name and its files (indexes into `items`), in order.
    pub lists: Vec<(String, Vec<usize>)>,
    pub bytes: u64,
    /// Files that aren't there, or have no place in the tree.
    pub missing: usize,
}

/// Look at every file the playlists name (one stat each).
pub fn plan(lists: &[Playlist]) -> Plan {
    let mut plan = Plan::default();
    // A file under any spelling → its item; None: missing, counted already.
    let mut seen: HashMap<String, Option<usize>> = HashMap::new();
    let mut tree = Tree::default();
    for list in lists {
        let mut ids = Vec::with_capacity(list.paths.len());
        for path in &list.paths {
            let item = *seen.entry(key(path)).or_insert_with(|| {
                // Placed whether or not it is there: `sync` gives a file the same place.
                let rel: PathBuf = tree.place(&path.to_string_lossy())?.iter().collect();
                let meta = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
                plan.bytes += meta.len();
                plan.items.push(Item { src: path.clone(), rel, size: meta.len(), modified: meta.modified().ok() });
                Some(plan.items.len() - 1)
            });
            ids.extend(item);
        }
        plan.lists.push((list.name.clone(), ids));
    }
    plan.missing = seen.values().filter(|i| i.is_none()).count();
    plan
}

/// How far a running export is, and the way to stop it.
#[derive(Default)]
pub struct Progress {
    pub files: AtomicU64,
    pub bytes: AtomicU64,
    /// Set once the files have been counted.
    pub of_files: AtomicU64,
    pub of_bytes: AtomicU64,
    pub stop: AtomicBool,
}

#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    /// Files now in the export folder: copied, or there already.
    pub files: usize,
    pub bytes: u64,
    /// Of `files`, the ones that were there already and weren't copied again.
    pub kept: usize,
    pub missing: usize,
    pub failed: usize,
    /// The first thing that went wrong.
    pub error: Option<String>,
    /// Stopped before the end: no playlist was written.
    pub stopped: bool,
}

/// Whether exporting to `dest` would write over the playlists Totems itself
/// uses (in `own`): those hold full paths and must stay as they are.
pub fn clashes(dest: &Path, own: &Path) -> bool {
    key(&dest.join(PLAYLISTS)) == key(own)
}

/// The same file as last time: its size, and its date to within what FAT and
/// exFAT keep (2 s).
fn there_already(to: &Path, item: &Item) -> bool {
    let Ok(meta) = std::fs::metadata(to) else { return false };
    let near = |a: SystemTime, b: SystemTime| a.duration_since(b).unwrap_or_else(|e| e.duration()) <= Duration::from_secs(2);
    meta.is_file() && meta.len() == item.size && matches!((meta.modified().ok(), item.modified), (Some(a), Some(b)) if near(a, b))
}

/// Copy one file under another name, then rename it: a copy that was stopped
/// or failed never looks like the file. False if it was stopped.
fn copy(item: &Item, to: &Path, progress: &Progress, buf: &mut [u8]) -> std::io::Result<bool> {
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut name = to.file_name().unwrap_or_default().to_os_string();
    name.push(PART);
    let part = to.with_file_name(name);
    let done = (|| {
        let mut src = std::fs::File::open(&item.src)?;
        let mut out = std::fs::File::create(&part)?;
        loop {
            if progress.stop.load(Relaxed) {
                return Ok(false);
            }
            let n = src.read(buf)?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])?;
            progress.bytes.fetch_add(n as u64, Relaxed);
        }
        if let Some(modified) = item.modified {
            out.set_modified(modified)?;
        }
        drop(out);
        std::fs::rename(&part, to)?;
        Ok(true)
    })();
    if !matches!(done, Ok(true)) {
        let _ = std::fs::remove_file(&part);
    }
    done
}

/// Copy what isn't in `dest` yet, then write the playlists. A file that
/// can't be copied is counted and left out of the playlists; the rest goes on.
pub fn run(plan: &Plan, dest: &Path, progress: &Progress) -> Outcome {
    let mut out = Outcome { missing: plan.missing, ..Default::default() };
    let mut there = vec![false; plan.items.len()];
    let mut buf = vec![0u8; 1 << 20];
    let mut before = 0; // bytes of the files gone through
    let fail = |out: &mut Outcome, what: String| {
        out.failed += 1;
        out.error.get_or_insert(what);
    };
    for (i, item) in plan.items.iter().enumerate() {
        if progress.stop.load(Relaxed) {
            out.stopped = true;
            return out;
        }
        let to = dest.join(&item.rel);
        if there_already(&to, item) {
            (there[i], out.kept) = (true, out.kept + 1);
        } else {
            match copy(item, &to, progress, &mut buf) {
                Ok(true) => there[i] = true,
                Ok(false) => {
                    out.stopped = true;
                    return out;
                }
                Err(e) => fail(&mut out, format!("{}: {e}", item.src.display())),
            }
        }
        if there[i] {
            (out.files, out.bytes) = (out.files + 1, out.bytes + item.size);
        }
        before += item.size;
        progress.bytes.store(before, Relaxed);
        progress.files.store(i as u64 + 1, Relaxed);
    }
    let dir = dest.join(PLAYLISTS);
    for (name, ids) in &plan.lists {
        let paths: Vec<PathBuf> = ids.iter().filter(|&&i| there[i]).map(|&i| dest.join(&plan.items[i].rel)).collect();
        let file = dir.join(format!("{name}.m3u8"));
        let part = dir.join(format!("{name}.m3u8{PART}"));
        let written = std::fs::create_dir_all(&dir)
            .and_then(|()| std::fs::write(&part, to_m3u_relative(&paths, &dir)))
            .and_then(|()| std::fs::rename(&part, &file));
        if let Err(e) = written {
            let _ = std::fs::remove_file(&part);
            fail(&mut out, format!("{}: {e}", file.display()));
        }
    }
    out
}

/// What the threads report, with the tag they were started with.
pub enum Done {
    Planned { tag: u64, files: usize, bytes: u64, missing: usize },
    Ran { tag: u64, outcome: Outcome },
}

/// Count the playlists' files and their size, on a thread of its own.
pub fn spawn_plan(lists: Vec<Playlist>, tag: u64, tx: Sender<Done>, repaint: Arc<dyn Fn() + Send + Sync>) {
    let work = move || {
        let p = plan(&lists);
        let _ = tx.send(Done::Planned { tag, files: p.items.len(), bytes: p.bytes, missing: p.missing });
        repaint();
    };
    let _ = std::thread::Builder::new().name("export".into()).spawn(work);
}

/// Export the playlists to `dest`, on a thread of its own.
pub fn spawn_run(lists: Vec<Playlist>, dest: PathBuf, tag: u64, progress: Arc<Progress>, tx: Sender<Done>, repaint: Arc<dyn Fn() + Send + Sync>) {
    let work = move || {
        let p = plan(&lists);
        progress.of_files.store(p.items.len() as u64, Relaxed);
        progress.of_bytes.store(p.bytes, Relaxed);
        let outcome = run(&p, &dest, &progress);
        let _ = tx.send(Done::Ran { tag, outcome });
        repaint();
    };
    let _ = std::thread::Builder::new().name("export".into()).spawn(work);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(path: &str) -> Option<String> {
        mirror(path).map(|p| p.join("/"))
    }

    #[test]
    fn a_path_is_mirrored_below_its_drive() {
        assert_eq!(parts(r"F:\Samples\Kicks\a.wav").as_deref(), Some("F/Samples/Kicks/a.wav"));
        assert_eq!(parts("f:/Samples//Kicks/./a.wav").as_deref(), Some("F/Samples/Kicks/a.wav"), "one spelling of a drive");
        assert_eq!(parts(r"\\?\F:\a.wav").as_deref(), Some("F/a.wav"));
        assert_eq!(parts(r"C:\ a #1 %20.wav").as_deref(), Some("C/ a #1 %20.wav"), "names stay as they are");
    }

    #[test]
    fn a_network_file_never_lands_in_a_drives_folder() {
        assert_eq!(parts(r"\\F\share\a.wav").as_deref(), Some("UNC/F/share/a.wav"));
        assert_eq!(parts(r"F:\share\a.wav").as_deref(), Some("F/share/a.wav"));
        assert_eq!(parts(r"\\?\UNC\nas\sfx\x\a.wav").as_deref(), Some("UNC/nas/sfx/x/a.wav"));
        assert_eq!(parts("//nas/sfx/a.wav").as_deref(), Some("UNC/nas/sfx/a.wav"));
    }

    #[test]
    fn what_is_no_full_path_to_a_file_has_no_place() {
        for path in ["", "a.wav", r"Kicks\a.wav", r"F:", r"F:\", "F:a.wav", r"F:\Kicks\..\a.wav", r"\\nas\share", r"\\nas\share\", r"\a.wav", "/Users/x/a.wav"] {
            assert_eq!(mirror(path), None, "{path}");
        }
    }

    #[test]
    #[cfg_attr(not(windows), ignore = "Windows paths")]
    fn it_never_writes_over_totems_own_playlists() {
        assert!(clashes(Path::new(r"C:\Users\x\AppData\Roaming\Totems"), Path::new(r"c:\users\x\appdata\roaming\totems\playlists")));
        assert!(!clashes(Path::new(r"D:\Phone"), Path::new(r"C:\Users\x\AppData\Roaming\Totems\Playlists")));
    }

    /// A folder of its own for a test, with `names` as files of a few bytes.
    #[cfg(windows)]
    fn folder(test: &str, names: &[&str]) -> PathBuf {
        crate::indexer::sweep_test_temp();
        let dir = std::env::temp_dir().join(format!("totems-export-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (i, name) in names.iter().enumerate() {
            let p = dir.join("src").join(name);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, vec![i as u8 + 1; 10 + i]).unwrap();
        }
        dir
    }

    #[cfg(windows)]
    fn list(dir: &Path, name: &str, files: &[&str]) -> Playlist {
        Playlist { name: name.into(), file: dir.join(format!("{name}.m3u8")), paths: files.iter().map(|f| dir.join("src").join(f)).collect() }
    }

    /// What the phone does: read the playlist where it now is.
    #[cfg(windows)]
    fn read_back(x: &Path, name: &str) -> Vec<PathBuf> {
        let dir = x.join(PLAYLISTS);
        crate::playlist::parse_m3u(&std::fs::read_to_string(dir.join(format!("{name}.m3u8"))).unwrap(), &dir)
    }

    #[cfg(windows)]
    #[test]
    fn an_export_is_a_tree_the_phone_can_read() {
        let dir = folder("tree", &[r"Kicks\a.wav", r"Kicks\b #1.wav", r"Snares\c.wav"]);
        let lists = [
            list(&dir, "Mix", &[r"Kicks\a.wav", r"Snares\c.wav", r"gone.wav", r"KICKS\A.WAV"]),
            list(&dir, "Kicks", &[r"kicks\b #1.wav", r"Kicks\a.wav"]),
        ];
        let p = plan(&lists);
        assert_eq!((p.items.len(), p.bytes, p.missing), (3, 10 + 11 + 12, 1), "each file once");
        let x = dir.join("x");
        let out = run(&p, &x, &Progress::default());
        assert_eq!(out, Outcome { files: 3, bytes: 33, missing: 1, ..Default::default() });

        // The tree mirrors the paths, and every folder has one spelling.
        let below = x.join(mirror(&dir.join("src").to_string_lossy()).unwrap().iter().collect::<PathBuf>());
        assert_eq!(std::fs::read(below.join("Kicks").join("a.wav")).unwrap(), vec![1; 10]);
        let kicks: Vec<_> = std::fs::read_dir(&below).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(kicks.len(), 2, "{kicks:?}");

        // The lines are what the phone was told to expect.
        let text = std::fs::read_to_string(x.join(PLAYLISTS).join("Mix.m3u8")).unwrap();
        assert!(text.starts_with("#EXTM3U\r\n../"), "{text}");
        assert!(!text.contains('\\') && text.lines().count() == 4, "{text}");
        // A file named twice (in two spellings) is in the playlist twice, as on the PC.
        for (name, want) in [("Mix", 3), ("Kicks", 2)] {
            let files = read_back(&x, name);
            assert_eq!(files.len(), want, "{name}");
            assert!(files.iter().all(|f| f.is_file()), "{files:?}");
        }
        // Moved as a whole, it still reads: nothing in it names the PC.
        let moved = dir.join("moved");
        std::fs::rename(&x, &moved).unwrap();
        assert!(read_back(&moved, "Mix").iter().all(|f| f.is_file()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn a_second_export_copies_only_what_changed() {
        let dir = folder("again", &["a.wav", "b.wav"]);
        let lists = [list(&dir, "Mix", &["a.wav", "b.wav"])];
        let x = dir.join("x");
        assert_eq!(run(&plan(&lists), &x, &Progress::default()).kept, 0);
        assert_eq!(run(&plan(&lists), &x, &Progress::default()).kept, 2);
        std::fs::write(dir.join("src").join("b.wav"), [9; 40]).unwrap();
        let out = run(&plan(&lists), &x, &Progress::default());
        assert_eq!((out.files, out.kept, out.bytes), (2, 1, 50));
        assert_eq!(std::fs::read(read_back(&x, "Mix")[1].clone()).unwrap(), [9; 40]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn a_stopped_export_leaves_no_half_file_and_no_playlist() {
        let dir = folder("stop", &["a.wav", "b.wav"]);
        let lists = [list(&dir, "Mix", &["a.wav", "b.wav"])];
        let x = dir.join("x");
        let progress = Progress::default();
        progress.stop.store(true, Relaxed);
        let out = run(&plan(&lists), &x, &progress);
        assert!(out.stopped && out.files == 0);
        assert!(!x.join(PLAYLISTS).exists());
        // Stopped inside a file: the part is taken away again.
        let p = plan(&lists);
        let to = x.join(&p.items[0].rel);
        assert!(!copy(&p.items[0], &to, &progress, &mut [0; 4]).unwrap());
        assert!(std::fs::read_dir(to.parent().unwrap()).unwrap().next().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn a_file_that_cant_be_copied_is_counted_and_left_out() {
        let dir = folder("fail", &["a.wav", "b.wav"]);
        let lists = [list(&dir, "Mix", &["a.wav", "b.wav"])];
        let p = plan(&lists);
        std::fs::remove_file(dir.join("src").join("a.wav")).unwrap(); // gone since it was counted
        let x = dir.join("x");
        let out = run(&p, &x, &Progress::default());
        assert_eq!((out.files, out.failed, out.stopped), (1, 1, false));
        assert!(out.error.unwrap().contains("a.wav"));
        assert_eq!(read_back(&x, "Mix").len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

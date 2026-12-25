//! The phone's side of Phone Sync, all but the transport: the app fetches
//! the bytes, and everything about what goes where is decided here, so that
//! it is tested without a phone.
//!
//! One sync, in this order:
//! 1. `Sync::plan` reads the PC's manifest against what is on the phone. It
//!    changes nothing; `todo` is what the screen shows before the sync runs.
//! 2. `clear` removes what the PC no longer lists. First, so that the space
//!    is free, and so that a folder the PC now spells another way can't take
//!    its new file with it on a disk that ignores case.
//! 3. `place`, once per fetched file: check its size, set its date, move it
//!    into the tree.
//! 4. `finish` writes the playlists, naming only files that are there. Also
//!    after a sync that was stopped: what is on the phone then fits together.
//!
//! The PC is the master, with one limit: only what sync itself wrote is ever
//! removed. `Kept` is that list. A file that was on the phone already (copied
//! in by cable, or with the Files app) is never in it, so it is never removed.

use super::manifest::{File, List, Manifest};
use super::{fnv64, same_date, secs, time};
use crate::export::PLAYLISTS;
use crate::playlist::{clean_name, parse_m3u, to_m3u_relative};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const KEPT_HEAD: &str = "totems-sync-kept 1";
/// What a playlist is called while it is being written.
const PART: &str = ".totems-part";
/// The longest name a phone's disk takes, in bytes of UTF-8. Windows counts
/// in UTF-16, so a name with accents can be fine there and too long here.
const NAME_MAX: usize = 255;

/// What sync itself wrote on this phone: a small text file of the app's own
/// (not in the tree). A line per file is added as the file is placed, so a
/// sync that is killed half-way still knows what it wrote.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Kept {
    pub files: BTreeSet<String>,
    /// A playlist's name → the fingerprint of the text sync wrote.
    pub playlists: BTreeMap<String, String>,
}

fn fingerprint(text: &[u8]) -> String {
    format!("{:016x}", fnv64(text))
}

impl Kept {
    /// Nothing, if the file isn't there or isn't one of ours: then nothing is
    /// removed, which is the safe way to be wrong.
    pub fn load(path: &Path) -> Kept {
        let mut kept = Kept::default();
        let Ok(bytes) = std::fs::read(path) else { return kept };
        let text = String::from_utf8_lossy(&bytes);
        // A last line with no end was cut off by a crash.
        let whole = text.rfind('\n').map_or("", |end| &text[..end]);
        let mut lines = whole.lines();
        if lines.next() != Some(KEPT_HEAD) {
            return kept;
        }
        for line in lines {
            if let Some(rel) = line.strip_prefix("f ") {
                kept.files.insert(rel.to_string());
            } else if let Some((print, name)) = line.strip_prefix("p ").and_then(|l| l.split_once(' ')) {
                kept.playlists.insert(name.to_string(), print.to_string());
            }
        }
        kept
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let mut text = format!("{KEPT_HEAD}\n");
        for rel in &self.files {
            text += &format!("f {rel}\n");
        }
        for (name, print) in &self.playlists {
            text += &format!("p {print} {name}\n");
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        write_whole(path, text.as_bytes())
    }
}

/// Write a file under another name, then rename it: it is never half there.
fn write_whole(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(PART);
    let part = path.with_file_name(name);
    let done = std::fs::write(&part, bytes).and_then(|()| std::fs::rename(&part, path));
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done
}

/// One file to fetch: `GET /v1/file/<id>`, then `Sync::place`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fetch {
    pub id: String,
    pub rel: String,
    pub size: u64,
    pub mtime: i64,
}

/// What a sync would do. Nothing has been done yet.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Todo {
    pub fetch: Vec<Fetch>,
    pub fetch_bytes: u64,
    /// Files sync wrote that the PC no longer lists.
    pub remove: Vec<String>,
    pub remove_bytes: u64,
    /// Of `remove`, the ones a playlist made on this phone names.
    pub remove_named: usize,
    /// Files whose folder the PC now spells another way: from, to.
    pub moves: Vec<(String, String)>,
    /// The PC's playlists that will be written: new here, or not saying what
    /// the PC's says (once the files are here).
    pub written: Vec<String>,
    /// Of `written`, the ones that aren't as sync left them (changed on this
    /// phone, or never sync's): the PC's replaces them.
    pub replaced: Vec<String>,
    /// Playlists that say already what the PC's says, but that sync never
    /// wrote (copied in by cable): from this sync on they follow the PC.
    pub adopted: Vec<String>,
    /// Playlists sync wrote that the PC no longer offers: they go. And of
    /// those, the ones changed on this phone since.
    pub dropped: Vec<String>,
    pub dropped_changed: Vec<String>,
    /// Files the PC can't read now. The phone keeps the ones it has.
    pub missing: usize,
    /// Files that are here already, as the PC has them.
    pub there: usize,
    /// Places that can't be made on this phone (a name too long, or one that
    /// is no place in the tree).
    pub unplaceable: Vec<String>,
}

impl Todo {
    /// The phone is as the PC wants it: a sync would change no file, no
    /// playlist, and nothing in the list of what sync wrote.
    pub fn nothing(&self) -> bool {
        self.fetch.is_empty() && self.remove.is_empty() && self.moves.is_empty() && self.dropped.is_empty() && self.written.is_empty() && self.adopted.is_empty()
    }
}

/// What a sync did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Done {
    /// Files fetched and placed.
    pub new: usize,
    pub removed: usize,
    /// Files that were to be fetched and weren't placed: failed, or not
    /// reached before the sync was stopped.
    pub left: usize,
    /// Playlists the phone now has from the PC.
    pub playlists: usize,
    /// The first thing that went wrong.
    pub error: Option<String>,
}

/// A place in the tree, as its folder names and then the file's. None for
/// what is no place: empty, with `..` in it, in `Playlists`, or with a name
/// the disk won't take.
fn parts(rel: &str) -> Option<Vec<&str>> {
    let parts: Vec<&str> = rel.split('/').collect();
    let ok = |p: &&str| !p.is_empty() && *p != "." && *p != ".." && p.len() <= NAME_MAX && !p.contains(['\\', ':', '\0']);
    (parts.iter().all(ok) && !parts[0].eq_ignore_ascii_case(PLAYLISTS)).then_some(parts)
}

fn at(root: &Path, rel: &str) -> PathBuf {
    rel.split('/').fold(root.to_path_buf(), |p, part| p.join(part))
}

/// The file the PC has: its size, and its date to within 2 s.
fn there(path: &Path, size: u64, mtime: i64) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == size && m.modified().is_ok_and(|t| same_date(secs(t), mtime)))
}

/// A playlist's file name without `.m3u8`. None if it can't be one.
fn list_name(name: &str) -> Option<String> {
    let name = clean_name(name);
    (!name.is_empty() && name.len() + ".m3u8".len() + PART.len() <= NAME_MAX).then_some(name)
}

/// One sync, from the manifest to the playlists. See the top of this file.
pub struct Sync {
    root: PathBuf,
    kept_file: PathBuf,
    kept: Kept,
    manifest: Manifest,
    pub todo: Todo,
    /// `todo.fetch` by id.
    by_id: HashMap<String, usize>,
    /// The list of what sync wrote, open to add to.
    journal: Option<std::fs::File>,
    placed: usize,
    removed: usize,
    error: Option<String>,
}

impl Sync {
    /// Read the PC's manifest against the tree in `root` (the app's Documents
    /// folder) and the list in `kept_file`. Changes nothing.
    pub fn plan(manifest_json: &[u8], root: &Path, kept_file: &Path) -> Result<Sync, String> {
        let manifest = Manifest::parse(manifest_json)?;
        let kept = Kept::load(kept_file);
        let mut todo = Todo::default();

        // Every place the PC lists, once.
        let mut want: HashMap<&str, &File> = HashMap::new();
        let mut files: Vec<&File> = Vec::new();
        for f in &manifest.files {
            if parts(&f.rel).is_none() {
                todo.unplaceable.push(f.rel.clone());
            } else if want.insert(f.rel.as_str(), f).is_none() {
                files.push(f);
            }
        }

        // A file sync wrote whose place differs from a listed one by case
        // alone is that file, if it is the file the PC has: its folder was
        // respelled on the PC. It moves; it isn't removed and fetched again.
        let lower = crate::index::lower;
        let respelled: HashMap<String, &String> = kept.files.iter().filter(|k| !want.contains_key(k.as_str())).map(|k| (lower(k), k)).collect();
        let (mut from, mut to): (HashSet<&str>, HashSet<&str>) = Default::default();
        for f in &files {
            let Some(&old) = respelled.get(&lower(&f.rel)).filter(|_| !kept.files.contains(&f.rel)) else { continue };
            let is_it = if f.missing { at(root, old).is_file() } else { there(&at(root, old), f.size, f.mtime) };
            if is_it && from.insert(old.as_str()) {
                to.insert(f.rel.as_str());
                todo.moves.push((old.clone(), f.rel.clone()));
            }
        }

        for old in &kept.files {
            if want.contains_key(old.as_str()) || from.contains(old.as_str()) {
                continue;
            }
            // One that is gone already is only struck off the list (`clear`).
            if let Some(meta) = std::fs::metadata(at(root, old)).ok().filter(|m| m.is_file()) {
                todo.remove.push(old.clone());
                todo.remove_bytes += meta.len();
            }
        }

        for f in &files {
            if f.missing {
                todo.missing += 1;
            } else if to.contains(f.rel.as_str()) || there(&at(root, &f.rel), f.size, f.mtime) {
                todo.there += 1;
            } else {
                todo.fetch.push(Fetch { id: f.id.clone(), rel: f.rel.clone(), size: f.size, mtime: f.mtime });
                todo.fetch_bytes += f.size;
            }
        }

        // The playlists that will be written. Of those, one that isn't as
        // sync left it is named: the screen says so before the sync runs.
        let dir = root.join(PLAYLISTS);
        let ids: HashMap<&str, &File> = manifest.files.iter().map(|f| (f.id.as_str(), f)).collect();
        let mut offered: HashSet<String> = HashSet::new();
        for list in &manifest.playlists {
            let Some(name) = list_name(&list.name) else {
                todo.unplaceable.push(format!("{PLAYLISTS}/{}", list.name));
                continue;
            };
            let now = std::fs::read(dir.join(format!("{name}.m3u8"))).ok();
            let after = text(list, &ids, root, |f| if f.missing { to.contains(f.rel.as_str()) || at(root, &f.rel).is_file() } else { true });
            let as_left = now.as_ref().is_none_or(|now| kept.playlists.get(&name) == Some(&fingerprint(now)));
            if now.as_deref() != Some(after.as_bytes()) {
                todo.written.push(name.clone());
                if !as_left {
                    todo.replaced.push(name.clone());
                }
            } else if !as_left {
                todo.adopted.push(name.clone());
            }
            offered.insert(name);
        }
        for (name, print) in &kept.playlists {
            if offered.contains(name) {
                continue;
            }
            if let Ok(now) = std::fs::read(dir.join(format!("{name}.m3u8"))) {
                todo.dropped.push(name.clone());
                if fingerprint(&now) != *print {
                    todo.dropped_changed.push(name.clone());
                }
            }
        }

        // Playlists made on this phone that name a file about to go.
        if !todo.remove.is_empty() {
            let going: HashSet<PathBuf> = todo.remove.iter().map(|rel| at(root, rel)).collect();
            let mut named: HashSet<PathBuf> = HashSet::new();
            for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                let path = entry.path();
                let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                let m3u8 = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("m3u8"));
                if !m3u8 || offered.contains(&stem) || kept.playlists.contains_key(&stem) {
                    continue;
                }
                let Ok(bytes) = std::fs::read(&path) else { continue };
                named.extend(parse_m3u(&String::from_utf8_lossy(&bytes), &dir).into_iter().filter(|p| going.contains(p)));
            }
            todo.remove_named = named.len();
        }

        let by_id = todo.fetch.iter().enumerate().map(|(i, f)| (f.id.clone(), i)).collect();
        Ok(Sync { root: root.into(), kept_file: kept_file.into(), kept, manifest, todo, by_id, journal: None, placed: 0, removed: 0, error: None })
    }

    /// The PC's name, as the manifest gives it.
    pub fn pc(&self) -> &str {
        &self.manifest.name
    }

    fn fail(&mut self, what: String) {
        self.error.get_or_insert(what);
    }

    /// Step 2, before any file is fetched: move what the PC respelled, remove
    /// what it no longer lists, and write the list of what sync wrote afresh.
    /// Returns how many files were removed.
    pub fn clear(&mut self) -> usize {
        let root = self.root.clone();
        for (from, to) in self.todo.moves.clone() {
            let (a, b) = (at(&root, &from), at(&root, &to));
            let moved = b.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::rename(&a, &b));
            match moved {
                Ok(()) => {
                    self.kept.files.remove(&from);
                    self.kept.files.insert(to);
                    tidy(&root, &a);
                }
                Err(e) => self.fail(format!("{from}: {e}")),
            }
        }
        for rel in self.todo.remove.clone() {
            let path = at(&root, &rel);
            match std::fs::remove_file(&path) {
                Ok(()) => {
                    self.kept.files.remove(&rel);
                    self.removed += 1;
                    tidy(&root, &path);
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => _ = self.kept.files.remove(&rel),
                Err(e) => self.fail(format!("{rel}: {e}")),
            }
        }
        // Struck off: what sync wrote, the PC no longer lists, and is gone.
        let listed: HashSet<&str> = self.manifest.files.iter().map(|f| f.rel.as_str()).collect();
        self.kept.files.retain(|rel| listed.contains(rel.as_str()) || at(&root, rel).exists());
        // Afresh, so that a line a crash cut off can't run into the next one.
        let opened = self.kept.save(&self.kept_file).and_then(|()| std::fs::OpenOptions::new().append(true).open(&self.kept_file));
        match opened {
            Ok(journal) => self.journal = Some(journal),
            Err(e) => self.fail(format!("{}: {e}", self.kept_file.display())),
        }
        self.removed
    }

    /// Step 3, once per fetched file: `tmp` holds what `GET /v1/file/<id>`
    /// gave, on the same disk as the tree. Refused, and left where it is, if
    /// it isn't as long as the manifest says (the file changed on the PC
    /// meanwhile, or the download was cut short): the next sync fetches it.
    /// Quick: a date, the folders, one line in the list, one rename.
    pub fn place(&mut self, id: &str, tmp: &Path) -> io::Result<()> {
        let no = |what: &str| io::Error::new(io::ErrorKind::InvalidData, what.to_string());
        let f = self.by_id.get(id).map(|&i| self.todo.fetch[i].clone()).ok_or_else(|| no("not a file of this sync"))?;
        let journal = self.journal.as_mut().ok_or_else(|| no("clear comes first"))?;
        if std::fs::metadata(tmp)?.len() != f.size {
            return Err(no("not the size the PC said"));
        }
        let to = at(&self.root, &f.rel);
        if let Some(dir) = to.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::OpenOptions::new().write(true).open(tmp)?.set_modified(time(f.mtime))?;
        // Listed before it is there: the other way round, a crash between the
        // two would leave a file that no sync ever removes.
        journal.write_all(format!("f {}\n", f.rel).as_bytes())?;
        std::fs::rename(tmp, &to)?;
        self.kept.files.insert(f.rel);
        self.placed += 1;
        Ok(())
    }

    /// Step 4, also after a sync that was stopped: the PC's playlists, naming
    /// only files that are here, and the list of what sync wrote, tidied.
    pub fn finish(&mut self) -> Done {
        self.journal = None;
        let root = self.root.clone();
        let dir = root.join(PLAYLISTS);
        // First what goes: on a disk that ignores case, a playlist the PC
        // renamed from `mix` to `Mix` is the same file as its old self.
        for name in self.todo.dropped.clone() {
            match std::fs::remove_file(dir.join(format!("{name}.m3u8"))) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => self.fail(format!("{name}: {e}")),
                _ => _ = self.kept.playlists.remove(&name),
            }
        }
        let manifest = std::mem::take(&mut self.manifest);
        let ids: HashMap<&str, &File> = manifest.files.iter().map(|f| (f.id.as_str(), f)).collect();
        let mut here: HashMap<&str, bool> = HashMap::new();
        let mut playlists = 0;
        for list in &manifest.playlists {
            let Some(name) = list_name(&list.name) else { continue };
            let text = text(list, &ids, &root, |f| *here.entry(f.rel.as_str()).or_insert_with(|| at(&root, &f.rel).is_file()));
            let file = dir.join(format!("{name}.m3u8"));
            let same = std::fs::read(&file).is_ok_and(|now| now == text.as_bytes());
            let written = if same { Ok(()) } else { std::fs::create_dir_all(&dir).and_then(|()| write_whole(&file, text.as_bytes())) };
            match written {
                Ok(()) => {
                    self.kept.playlists.insert(name, fingerprint(text.as_bytes()));
                    playlists += 1;
                }
                Err(e) => self.fail(format!("{}: {e}", file.display())),
            }
        }
        self.manifest = manifest;
        // Playlists sync wrote that are gone by another hand.
        let offered: HashSet<String> = self.manifest.playlists.iter().filter_map(|l| list_name(&l.name)).collect();
        self.kept.playlists.retain(|name, _| offered.contains(name) || dir.join(format!("{name}.m3u8")).exists());
        if let Err(e) = self.kept.save(&self.kept_file) {
            self.fail(format!("{}: {e}", self.kept_file.display()));
        }
        Done { new: self.placed, removed: self.removed, left: self.todo.fetch.len() - self.placed.min(self.todo.fetch.len()), playlists, error: self.error.clone() }
    }
}

/// A playlist's text: a line for each of its files that `here` says is on
/// the phone, as `export` writes it.
fn text<'a>(list: &List, ids: &HashMap<&str, &'a File>, root: &Path, mut here: impl FnMut(&'a File) -> bool) -> String {
    let paths: Vec<PathBuf> = list.files.iter().filter_map(|id| ids.get(id.as_str()).copied()).filter(|&f| parts(&f.rel).is_some() && here(f)).map(|f| at(root, &f.rel)).collect();
    to_m3u_relative(&paths, &root.join(PLAYLISTS))
}

/// Remove the folders a removed file leaves empty, up to the tree's top.
fn tidy(root: &Path, file: &Path) {
    let mut dir = file.parent();
    while let Some(d) = dir.filter(|d| *d != root && d.starts_with(root)) {
        // Refused for a folder with anything in it.
        if std::fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::sync::manifest::VERSION;

    /// A phone for a test: its tree, the list of what sync wrote, and a
    /// folder for downloads.
    pub(crate) struct Phone {
        pub dir: PathBuf,
        pub root: PathBuf,
        pub kept: PathBuf,
    }

    impl Phone {
        pub fn new(test: &str) -> Phone {
            crate::indexer::sweep_test_temp();
            let dir = std::env::temp_dir().join(format!("totems-sync-{test}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("Documents")).unwrap();
            std::fs::create_dir_all(dir.join("tmp")).unwrap();
            Phone { root: dir.join("Documents"), kept: dir.join("Library").join("sync-kept.txt"), dir }
        }

        /// Put a file in the tree by another hand than sync's.
        pub fn copy_in(&self, rel: &str, bytes: &[u8], mtime: i64) {
            let path = at(&self.root, rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, bytes).unwrap();
            std::fs::File::options().write(true).open(&path).unwrap().set_modified(time(mtime)).unwrap();
        }

        pub fn has(&self, rel: &str) -> bool {
            at(&self.root, rel).is_file()
        }

        /// The files a playlist on the phone names, from the tree's top, and
        /// whether each is there.
        pub fn playlist(&self, name: &str) -> Vec<(String, bool)> {
            let dir = self.root.join(PLAYLISTS);
            let text = std::fs::read_to_string(dir.join(format!("{name}.m3u8"))).unwrap();
            let rel = |p: &PathBuf| p.strip_prefix(&self.root).unwrap().components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
            parse_m3u(&text, &dir).iter().map(|p| (rel(p), p.is_file())).collect()
        }

        /// A whole sync with the PC's files handed over as `(id, bytes)`.
        pub fn sync(&self, m: &Manifest, pc: &[(&str, &[u8])]) -> (Todo, Done) {
            let mut sync = Sync::plan(&serde_json::to_vec(m).unwrap(), &self.root, &self.kept).unwrap();
            sync.clear();
            for f in sync.todo.fetch.clone() {
                let Some((_, bytes)) = pc.iter().find(|(id, _)| *id == f.id) else { continue };
                let tmp = self.dir.join("tmp").join(&f.id);
                std::fs::write(&tmp, bytes).unwrap();
                let _ = sync.place(&f.id, &tmp);
            }
            let done = sync.finish();
            (sync.todo.clone(), done)
        }
    }

    impl Drop for Phone {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn file(id: &str, rel: &str, size: u64) -> File {
        File { id: id.into(), rel: rel.into(), size, mtime: 1_700_000_000, missing: false }
    }

    /// `playlists`: a name, and its files' ids with spaces between.
    fn manifest(files: Vec<File>, playlists: &[(&str, &str)]) -> Manifest {
        let playlists = playlists.iter().map(|(name, ids)| List { name: name.to_string(), files: ids.split_whitespace().map(str::to_string).collect() }).collect();
        Manifest { v: VERSION, name: "STUDIO-PC".into(), id: "pc".into(), files, playlists }
    }

    const A: &[u8] = &[1; 10];
    const B: &[u8] = &[2; 20];
    const C: &[u8] = &[3; 30];

    #[test]
    fn a_first_sync_fills_the_phone_and_a_second_has_nothing_to_do() {
        let phone = Phone::new("first");
        let m = manifest(vec![file("a", "F/Kicks/a.wav", 10), file("b", "F/Kicks/b #1.wav", 20), file("c", "UNC/nas/sfx/c.wav", 30)], &[("Mix", "a c a"), ("Kicks", "b")]);
        let plan = Sync::plan(&serde_json::to_vec(&m).unwrap(), &phone.root, &phone.kept).unwrap();
        assert_eq!((plan.todo.fetch.len(), plan.todo.fetch_bytes, plan.todo.remove.len(), plan.pc()), (3, 60, 0, "STUDIO-PC"));
        assert_eq!((plan.todo.written.as_slice(), plan.todo.replaced.len(), plan.todo.nothing()), (&["Mix".to_string(), "Kicks".to_string()][..], 0, false));
        assert!(!phone.root.join("F").exists() && !phone.kept.exists(), "a plan changes nothing");

        let (_, done) = phone.sync(&m, &[("a", A), ("b", B), ("c", C)]);
        assert_eq!(done, Done { new: 3, removed: 0, left: 0, playlists: 2, error: None });
        assert_eq!(std::fs::read(at(&phone.root, "F/Kicks/b #1.wav")).unwrap(), B);
        assert_eq!(secs(std::fs::metadata(at(&phone.root, "UNC/nas/sfx/c.wav")).unwrap().modified().unwrap()), 1_700_000_000, "the PC's date");
        assert_eq!(phone.playlist("Mix"), [("F/Kicks/a.wav".to_string(), true), ("UNC/nas/sfx/c.wav".to_string(), true), ("F/Kicks/a.wav".to_string(), true)]);
        let text = std::fs::read_to_string(phone.root.join(PLAYLISTS).join("Mix.m3u8")).unwrap();
        assert_eq!(text, "#EXTM3U\r\n../F/Kicks/a.wav\r\n../UNC/nas/sfx/c.wav\r\n../F/Kicks/a.wav\r\n", "as an export writes it");
        assert!(std::fs::read_dir(phone.dir.join("tmp")).unwrap().next().is_none(), "the downloads were moved, not copied");
        let kept = Kept::load(&phone.kept);
        assert_eq!(kept.files.iter().collect::<Vec<_>>(), ["F/Kicks/a.wav", "F/Kicks/b #1.wav", "UNC/nas/sfx/c.wav"]);
        assert_eq!(kept.playlists.len(), 2);

        let (todo, done) = phone.sync(&m, &[]);
        assert_eq!((todo.fetch.len(), todo.there, todo.replaced.len()), (0, 3, 0));
        assert!(todo.nothing(), "{todo:?}");
        assert_eq!(done, Done { playlists: 2, ..Default::default() });

        // Only a playlist's order changed on the PC: no file moves, and there is something to do.
        let mut m = m;
        m.playlists[0].files.reverse();
        m.playlists[0].files.pop();
        let (todo, done) = phone.sync(&m, &[]);
        assert_eq!((todo.fetch.len(), todo.written.as_slice(), todo.replaced.len(), todo.nothing()), (0, &["Mix".to_string()][..], 0, false));
        assert_eq!((done.new, phone.playlist("Mix").len()), (0, 2));
        assert!(phone.sync(&m, &[]).0.nothing());
    }

    #[test]
    fn only_what_sync_wrote_is_removed() {
        let phone = Phone::new("remove");
        // By cable, before any sync: one file the PC also offers, one it never did.
        phone.copy_in("F/Kicks/a.wav", A, 1_700_000_000);
        phone.copy_in("F/Own/mine.wav", C, 5);
        let m = manifest(vec![file("a", "F/Kicks/a.wav", 10), file("b", "F/Kicks/b.wav", 20), file("c", "F/Deep/Down/c.wav", 30)], &[("Mix", "a b c"), ("Old", "b")]);
        let (todo, done) = phone.sync(&m, &[("a", A), ("b", B), ("c", C)]);
        assert_eq!((todo.there, done.new), (1, 2), "what was there already is not fetched");
        assert!(!Kept::load(&phone.kept).files.contains("F/Kicks/a.wav"), "and is not sync's");

        // The PC now offers nothing but an empty Mix.
        let (todo, done) = phone.sync(&manifest(vec![], &[("Mix", "")]), &[]);
        assert_eq!((todo.remove.len(), todo.remove_bytes, &todo.dropped, todo.dropped_changed.len()), (2, 50, &vec!["Old".to_string()], 0));
        assert_eq!((done.removed, done.playlists), (2, 1));
        assert!(phone.has("F/Kicks/a.wav") && phone.has("F/Own/mine.wav"), "copied in by another hand: they stay");
        assert!(!phone.has("F/Kicks/b.wav") && !phone.root.join("F").join("Deep").exists(), "folders left empty go too");
        assert!(phone.playlist("Mix").is_empty() && !phone.root.join(PLAYLISTS).join("Old.m3u8").exists());
        assert_eq!(Kept::load(&phone.kept), Kept { files: BTreeSet::new(), playlists: BTreeMap::from([("Mix".to_string(), fingerprint(b"#EXTM3U\r\n"))]) });
    }

    #[test]
    fn a_file_the_pc_cant_read_now_stays_on_the_phone() {
        let phone = Phone::new("missing");
        let m = manifest(vec![file("a", "I/x/a.wav", 10), file("b", "F/b.wav", 20)], &[("Mix", "a b")]);
        phone.sync(&m, &[("a", A), ("b", B)]);
        // The I: drive is unplugged; and a file the phone never had is missing too.
        let gone = |id: &str, rel: &str| File { id: id.into(), rel: rel.into(), missing: true, ..Default::default() };
        let m = manifest(vec![gone("a", "I/x/a.wav"), file("b", "F/b.wav", 20), gone("n", "I/x/never.wav")], &[("Mix", "a b n")]);
        let (todo, done) = phone.sync(&m, &[]);
        assert_eq!((todo.missing, todo.fetch.len(), todo.remove.len(), done.removed), (2, 0, 0, 0));
        assert!(phone.has("I/x/a.wav"));
        assert_eq!(phone.playlist("Mix"), [("I/x/a.wav".to_string(), true), ("F/b.wav".to_string(), true)], "its line stays, the other's has nothing to name");
        assert!(todo.replaced.is_empty());
    }

    #[test]
    fn the_pcs_playlists_win_and_the_phones_own_are_left_alone() {
        let phone = Phone::new("playlists");
        let m = manifest(vec![file("a", "F/a.wav", 10), file("b", "F/b.wav", 20)], &[("Mix", "a b"), ("Two", "b")]);
        phone.sync(&m, &[("a", A), ("b", B)]);
        let dir = phone.root.join(PLAYLISTS);
        // On the phone: Mix is edited, Two is edited, and a playlist is made.
        std::fs::write(dir.join("Mix.m3u8"), "#EXTM3U\r\n../F/b.wav\r\n").unwrap();
        std::fs::write(dir.join("Two.m3u8"), "#EXTM3U\r\n").unwrap();
        std::fs::write(dir.join("Mine.m3u8"), "#EXTM3U\r\n../F/b.wav\r\n../F/a.wav\r\n").unwrap();

        // The PC still offers Mix, has un-ticked Two, and no longer lists b.
        let m = manifest(vec![file("a", "F/a.wav", 10)], &[("Mix", "a")]);
        let plan = Sync::plan(&serde_json::to_vec(&m).unwrap(), &phone.root, &phone.kept).unwrap();
        assert_eq!(plan.todo.replaced, ["Mix"]);
        assert_eq!((plan.todo.dropped.as_slice(), plan.todo.dropped_changed.as_slice()), (&["Two".to_string()][..], &["Two".to_string()][..]));
        assert_eq!((plan.todo.remove.as_slice(), plan.todo.remove_named), (&["F/b.wav".to_string()][..], 1), "Mine names the file that goes");
        assert_eq!(std::fs::read_to_string(dir.join("Mix.m3u8")).unwrap(), "#EXTM3U\r\n../F/b.wav\r\n", "a plan changes nothing");

        let (_, done) = phone.sync(&m, &[]);
        assert_eq!((done.removed, done.playlists), (1, 1));
        assert_eq!(phone.playlist("Mix"), [("F/a.wav".to_string(), true)]);
        assert!(!dir.join("Two.m3u8").exists());
        assert_eq!(phone.playlist("Mine"), [("F/b.wav".to_string(), false), ("F/a.wav".to_string(), true)], "the phone's own: untouched, and one file short");
        assert_eq!(phone.sync(&m, &[]).0.replaced.len(), 0);

        // A playlist that says already what the PC's says is not "replaced" (a cable export).
        let phone = Phone::new("playlists-same");
        phone.copy_in("F/a.wav", A, 1_700_000_000);
        std::fs::create_dir_all(phone.root.join(PLAYLISTS)).unwrap();
        std::fs::write(phone.root.join(PLAYLISTS).join("Mix.m3u8"), "#EXTM3U\r\n../F/a.wav\r\n").unwrap();
        let (todo, _) = phone.sync(&m, &[]);
        assert!(todo.replaced.is_empty() && todo.fetch.is_empty() && todo.written.is_empty());
        // It is sync's from now on, which is something to do: once.
        assert_eq!((todo.adopted.as_slice(), todo.nothing()), (&["Mix".to_string()][..], false));
        assert!(phone.sync(&m, &[]).0.nothing());
        // So the PC taking its tick away takes the playlist away, and not the file that was copied in.
        let (todo, _) = phone.sync(&manifest(vec![], &[]), &[]);
        assert_eq!((todo.dropped.as_slice(), todo.remove.len()), (&["Mix".to_string()][..], 0));
        assert!(!phone.root.join(PLAYLISTS).join("Mix.m3u8").exists() && phone.root.join("F/a.wav").is_file());
    }

    #[test]
    fn a_download_of_the_wrong_size_is_refused() {
        let phone = Phone::new("size");
        phone.copy_in("F/a.wav", &[9; 4], 7);
        let m = manifest(vec![file("a", "F/a.wav", 10), file("b", "F/b.wav", 20)], &[("Mix", "a b")]);
        // a comes short; b never comes.
        let (todo, done) = phone.sync(&m, &[("a", &A[..6])]);
        assert_eq!((todo.fetch.len(), done.new, done.left, done.playlists), (2, 0, 2, 1));
        assert_eq!(std::fs::read(at(&phone.root, "F/a.wav")).unwrap(), [9; 4], "the old file is still the old file");
        assert_eq!(phone.playlist("Mix"), [("F/a.wav".to_string(), true)], "b is not there: no line for it");
        assert!(Kept::load(&phone.kept).files.is_empty());
        // Next time it comes whole.
        let (_, done) = phone.sync(&m, &[("a", A), ("b", B)]);
        assert_eq!((done.new, done.left), (2, 0));
        assert_eq!(phone.playlist("Mix").len(), 2);

        let mut sync = Sync::plan(&serde_json::to_vec(&m).unwrap(), &phone.root, &phone.kept).unwrap();
        let tmp = phone.dir.join("tmp").join("x");
        std::fs::write(&tmp, A).unwrap();
        assert!(sync.place("a", &tmp).is_err(), "nothing to fetch: it is here");
    }

    #[test]
    fn what_is_no_place_in_the_tree_is_never_written() {
        let phone = Phone::new("places");
        let long = format!("F/{}.wav", "é".repeat(126));
        assert!(parts(&long).is_none() && parts(&format!("F/{}.wav", "é".repeat(125))).is_some(), "255 bytes, not letters");
        let bad = ["../up.wav", "F/../../up.wav", "/abs.wav", "F//a.wav", "", "F/./a.wav", r"F\a.wav", "C:/a.wav", "Playlists/Mix.m3u8", "playlists/x.wav", long.as_str()];
        let mut files: Vec<File> = bad.iter().enumerate().map(|(i, rel)| file(&format!("bad{i}"), rel, 10)).collect();
        files.push(file("a", "F/a.wav", 10));
        let ids: Vec<String> = files.iter().map(|f| f.id.clone()).collect();
        let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
        let all = ids.join(" ");
        let m = manifest(files, &[("Mix", all.as_str()), ("", "a"), ("a/b", "a")]);
        let pc: Vec<(&str, &[u8])> = ids.iter().map(|id| (*id, A)).collect();
        let (todo, done) = phone.sync(&m, &pc);
        assert_eq!((todo.fetch.len(), done.new), (1, 1));
        assert_eq!(todo.unplaceable.len(), bad.len() + 1, "{:?}", todo.unplaceable);
        assert_eq!(phone.playlist("Mix"), [("F/a.wav".to_string(), true)]);
        assert!(!phone.dir.join("up.wav").exists() && !phone.root.join("up.wav").exists());
        // "a/b" is a name once its slash is a space, as on the PC.
        assert!(phone.root.join(PLAYLISTS).join("a b.m3u8").exists());
    }

    #[test]
    fn a_folder_the_pc_respelled_moves_and_nothing_is_fetched() {
        let phone = Phone::new("respelled");
        let m = manifest(vec![file("a", "F/Kicks/a.wav", 10), file("b", "F/Kicks/b.wav", 20)], &[("Mix", "a b")]);
        phone.sync(&m, &[("a", A), ("b", B)]);
        // Other ids too: an id comes from the place.
        let m = manifest(vec![file("a2", "F/kicks/a.wav", 10), file("b2", "F/kicks/b.wav", 21)], &[("Mix", "a2 b2")]);
        let (todo, done) = phone.sync(&m, &[("b2", &[4u8; 21][..])]);
        assert_eq!(todo.moves, [("F/Kicks/a.wav".to_string(), "F/kicks/a.wav".to_string())]);
        // b changed on the PC as well: the old one goes and the new one comes.
        assert_eq!((todo.fetch.len(), todo.remove.len(), done.new, done.removed, done.left), (1, 1, 1, 1, 0));
        assert_eq!(phone.playlist("Mix"), [("F/kicks/a.wav".to_string(), true), ("F/kicks/b.wav".to_string(), true)]);
        assert_eq!(std::fs::read(at(&phone.root, "F/kicks/b.wav")).unwrap(), [4; 21]);
        assert_eq!(Kept::load(&phone.kept).files.iter().collect::<Vec<_>>(), ["F/kicks/a.wav", "F/kicks/b.wav"]);
        assert_eq!(phone.sync(&m, &[]).0, Todo { there: 2, ..Default::default() });
    }

    #[test]
    fn a_sync_that_is_killed_still_knows_what_it_wrote() {
        let phone = Phone::new("killed");
        let m = manifest(vec![file("a", "F/a.wav", 10), file("b", "F/b.wav", 20)], &[("Mix", "a b")]);
        let mut sync = Sync::plan(&serde_json::to_vec(&m).unwrap(), &phone.root, &phone.kept).unwrap();
        let tmp = phone.dir.join("tmp").join("a");
        std::fs::write(&tmp, A).unwrap();
        assert!(sync.place("a", &tmp).is_err(), "clear comes first");
        sync.clear();
        sync.place("a", &tmp).unwrap();
        drop(sync); // killed: no finish
        assert_eq!(Kept::load(&phone.kept).files.iter().collect::<Vec<_>>(), ["F/a.wav"]);
        // And killed inside a line: that line is not read, the ones before are.
        std::fs::OpenOptions::new().append(true).open(&phone.kept).unwrap().write_all(b"f F/half").unwrap();
        assert_eq!(Kept::load(&phone.kept).files.iter().collect::<Vec<_>>(), ["F/a.wav"]);
        // The next sync carries on, and its list is whole again.
        let (todo, done) = phone.sync(&m, &[("b", B)]);
        assert_eq!((todo.fetch.len(), todo.there, done.new, done.playlists), (1, 1, 1, 1));
        assert_eq!(std::fs::read_to_string(&phone.kept).unwrap().lines().filter(|l| l.starts_with("f ")).collect::<Vec<_>>(), ["f F/a.wav", "f F/b.wav"]);
        // A list that isn't one of ours removes nothing.
        std::fs::write(&phone.kept, "something else\nf F/a.wav\n").unwrap();
        assert_eq!(Kept::load(&phone.kept), Kept::default());
    }
}

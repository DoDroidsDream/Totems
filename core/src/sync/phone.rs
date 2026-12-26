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
//! The PC is the master, with two limits. Only what sync itself wrote is ever
//! removed: `Kept` is that list, and a file that was on the phone already
//! (copied in by cable, or with the Files app) is never in it. And the order
//! of a playlist is the phone's to change (`fate`): which files are in it
//! stays the PC's to say.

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
    /// A playlist's name → the fingerprint of the text the PC's list gave at
    /// the last sync (what its file says, unless the phone has put it in
    /// another order).
    pub playlists: BTreeMap<String, String>,
    /// A playlist's name → the files of the PC's list at the last sync, in
    /// the PC's order, as places in the tree. By it a change made on the
    /// phone is told from one made on the PC. None for a playlist written
    /// down before there was such a list: the fingerprint has to do.
    pub lists: BTreeMap<String, Vec<String>>,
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
        // The playlist the `m` lines belong to, and how many each said.
        let mut last: Option<&str> = None;
        let mut said: HashMap<&str, usize> = HashMap::new();
        for line in lines {
            // A line that names no place in the tree is not one of ours (a
            // damaged file, or one made to look like ours): what it names is
            // never removed, and a list with such a line is no list.
            if let Some(rel) = line.strip_prefix("f ") {
                if parts(rel).is_some() {
                    kept.files.insert(rel.to_string());
                }
            } else if let Some((print, name)) = line.strip_prefix("p ").and_then(|l| l.split_once(' ')) {
                last = name_ok(name).then_some(name);
                if last.is_some() {
                    kept.playlists.insert(name.to_string(), print.to_string());
                }
            } else if let (Some(n), Some(name)) = (line.strip_prefix("b ").and_then(|n| n.parse().ok()), last) {
                kept.lists.insert(name.to_string(), Vec::new());
                said.insert(name, n);
            } else if let Some(rel) = line.strip_prefix("m ")
                && let Some(list) = last.and_then(|name| kept.lists.get_mut(name))
                && parts(rel).is_some()
            {
                list.push(rel.to_string());
            }
        }
        // A list that isn't whole is no list.
        kept.lists.retain(|name, list| said.get(name.as_str()) == Some(&list.len()));
        kept
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let mut text = format!("{KEPT_HEAD}\n");
        for rel in &self.files {
            text += &format!("f {rel}\n");
        }
        for (name, print) in &self.playlists {
            text += &format!("p {print} {name}\n");
            // A place with a line end in it can't be written down: no list then.
            if let Some(list) = self.lists.get(name).filter(|l| l.iter().all(|rel| !rel.contains(['\n', '\r']))) {
                text += &format!("b {}\n", list.len());
                list.iter().for_each(|rel| text += &format!("m {rel}\n"));
            }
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
    /// The PC's playlists whose file will change: new here, or not holding
    /// what the PC's holds (once the files are here). One that the phone has
    /// put in its own order keeps it (`fate`), so it is written only when
    /// the files in it have to change.
    pub written: Vec<String>,
    /// Of `written`, the ones where that undoes a change made on this phone
    /// to which files are in it: one put in comes out, one taken out comes
    /// back. (The order is the phone's to change; the files are the PC's.)
    pub replaced: Vec<String>,
    /// Playlists that say already what the PC's says without sync having
    /// left them so (copied in by cable, or put back in the PC's order by
    /// hand): from this sync on they follow the PC.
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

/// A name a file or a folder in the tree can have: not empty, not `.` or
/// `..`, not too long, and without `/`, `\`, `:` or a control character. A
/// line end in a name would write a second line into the list of what sync
/// wrote, and the next sync removes what that list names: a PC that meant
/// harm could have named any file in the app's folders that way.
fn name_ok(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && name.len() <= NAME_MAX && !name.chars().any(|c| matches!(c, '/' | '\\' | ':') || c.is_control())
}

/// A place in the tree, as its folder names and then the file's. None for
/// what is no place: empty, with `..` in it, in `Playlists`, or with a name
/// the disk won't take (`name_ok`).
fn parts(rel: &str) -> Option<Vec<&str>> {
    let parts: Vec<&str> = rel.split('/').collect();
    (parts.iter().all(|p| name_ok(p)) && !parts[0].eq_ignore_ascii_case(PLAYLISTS)).then_some(parts)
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
                todo.remove_bytes = todo.remove_bytes.saturating_add(meta.len());
            }
        }

        for f in &files {
            if f.missing {
                todo.missing += 1;
            } else if to.contains(f.rel.as_str()) || there(&at(root, &f.rel), f.size, f.mtime) {
                todo.there += 1;
            } else {
                todo.fetch.push(Fetch { id: f.id.clone(), rel: f.rel.clone(), size: f.size, mtime: f.mtime });
                // The sizes are the PC's word: they must not add up past the end.
                todo.fetch_bytes = todo.fetch_bytes.saturating_add(f.size);
            }
        }

        // The playlists whose file will change. Of those, one where a change
        // made on this phone is undone is named: the screen says so before
        // the sync runs.
        let dir = root.join(PLAYLISTS);
        let ids: HashMap<&str, &File> = manifest.files.iter().map(|f| (f.id.as_str(), f)).collect();
        let moved = moved(root, &todo.moves);
        let mut offered: HashSet<String> = HashSet::new();
        for list in &manifest.playlists {
            let Some(name) = list_name(&list.name) else {
                todo.unplaceable.push(format!("{PLAYLISTS}/{}", list.name));
                continue;
            };
            let now = std::fs::read(dir.join(format!("{name}.m3u8"))).ok();
            let pc = listed(list, &ids, |f| if f.missing { to.contains(f.rel.as_str()) || at(root, &f.rel).is_file() } else { true });
            let pc: Vec<PathBuf> = pc.iter().map(|f| at(root, &f.rel)).collect();
            let fate = fate(now.as_deref(), &kept, &name, &pc, root, &moved);
            if fate.text.is_some() {
                todo.written.push(name.clone());
                if fate.undone {
                    todo.replaced.push(name.clone());
                }
            } else if fate.adopted {
                todo.adopted.push(name.clone());
            }
            offered.insert(name);
        }
        for name in kept.playlists.keys() {
            if offered.contains(name) {
                continue;
            }
            if let Ok(now) = std::fs::read(dir.join(format!("{name}.m3u8"))) {
                todo.dropped.push(name.clone());
                if !as_left(&now, &named(&now, root, &moved), base(&kept, name, root, &moved).as_deref(), kept.playlists.get(name)) {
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
    /// only files that are here (in the phone's order where it has given one:
    /// `fate`), and the list of what sync wrote, tidied.
    pub fn finish(&mut self) -> Done {
        self.journal = None;
        let root = self.root.clone();
        let dir = root.join(PLAYLISTS);
        // First what goes: on a disk that ignores case, a playlist the PC
        // renamed from `mix` to `Mix` is the same file as its old self.
        for name in self.todo.dropped.clone() {
            match std::fs::remove_file(dir.join(format!("{name}.m3u8"))) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => self.fail(format!("{name}: {e}")),
                _ => {
                    self.kept.playlists.remove(&name);
                    self.kept.lists.remove(&name);
                }
            }
        }
        let manifest = std::mem::take(&mut self.manifest);
        let ids: HashMap<&str, &File> = manifest.files.iter().map(|f| (f.id.as_str(), f)).collect();
        let mut here: HashMap<&str, bool> = HashMap::new();
        let moved = moved(&root, &self.todo.moves);
        let mut playlists = 0;
        for list in &manifest.playlists {
            let Some(name) = list_name(&list.name) else { continue };
            let files = listed(list, &ids, |f| *here.entry(f.rel.as_str()).or_insert_with(|| at(&root, &f.rel).is_file()));
            let pc: Vec<PathBuf> = files.iter().map(|f| at(&root, &f.rel)).collect();
            let file = dir.join(format!("{name}.m3u8"));
            let fate = fate(std::fs::read(&file).ok().as_deref(), &self.kept, &name, &pc, &root, &moved);
            let written = fate.text.map_or(Ok(()), |text| std::fs::create_dir_all(&dir).and_then(|()| write_whole(&file, text.as_bytes())));
            match written {
                Ok(()) => {
                    // What the PC's list says now, whatever order the phone keeps it in.
                    self.kept.playlists.insert(name.clone(), fingerprint(to_m3u_relative(&pc, &dir).as_bytes()));
                    self.kept.lists.insert(name, files.iter().map(|f| f.rel.clone()).collect());
                    playlists += 1;
                }
                Err(e) => self.fail(format!("{}: {e}", file.display())),
            }
        }
        self.manifest = manifest;
        // Playlists sync wrote that are gone by another hand.
        let offered: HashSet<String> = self.manifest.playlists.iter().filter_map(|l| list_name(&l.name)).collect();
        let Kept { playlists: prints, lists, .. } = &mut self.kept;
        prints.retain(|name, _| offered.contains(name) || dir.join(format!("{name}.m3u8")).exists());
        lists.retain(|name, _| prints.contains_key(name));
        if let Err(e) = self.kept.save(&self.kept_file) {
            self.fail(format!("{}: {e}", self.kept_file.display()));
        }
        Done { new: self.placed, removed: self.removed, left: self.todo.fetch.len() - self.placed.min(self.todo.fetch.len()), playlists, error: self.error.clone() }
    }
}

/// The files of one of the PC's playlists that `here` says are on the phone,
/// in the PC's order: a line each in its text, as `export` writes it.
fn listed<'a>(list: &List, ids: &HashMap<&str, &'a File>, mut here: impl FnMut(&'a File) -> bool) -> Vec<&'a File> {
    list.files.iter().filter_map(|id| ids.get(id.as_str()).copied()).filter(|&f| parts(&f.rel).is_some() && here(f)).collect()
}

/// Where this sync's moves take a file: the place it had → the one it gets.
fn moved(root: &Path, moves: &[(String, String)]) -> HashMap<PathBuf, PathBuf> {
    moves.iter().map(|(from, to)| (at(root, from), at(root, to))).collect()
}

/// The files a playlist's text names, at the places they have after this
/// sync's moves.
fn named(now: &[u8], root: &Path, moved: &HashMap<PathBuf, PathBuf>) -> Vec<PathBuf> {
    parse_m3u(&String::from_utf8_lossy(now), &root.join(PLAYLISTS)).into_iter().map(|p| moved.get(&p).cloned().unwrap_or(p)).collect()
}

/// The PC's list of `name` at the last sync, if sync wrote it down.
fn base(kept: &Kept, name: &str, root: &Path, moved: &HashMap<PathBuf, PathBuf>) -> Option<Vec<PathBuf>> {
    Some(kept.lists.get(name)?.iter().map(|rel| at(root, rel)).map(|p| moved.get(&p).cloned().unwrap_or(p)).collect())
}

/// Whether a playlist's file holds what sync left in it, the PC's files in
/// the PC's order: by the list of them, or by the text's fingerprint for a
/// playlist written down before there was a list.
fn as_left(now: &[u8], ours: &[PathBuf], base: Option<&[PathBuf]>, print: Option<&String>) -> bool {
    match base {
        Some(base) => ours == base,
        None => print == Some(&fingerprint(now)),
    }
}

fn count(paths: &[PathBuf]) -> HashMap<&Path, usize> {
    let mut n: HashMap<&Path, usize> = HashMap::new();
    paths.iter().for_each(|p| *n.entry(p).or_default() += 1);
    n
}

/// What a sync does with one of the PC's playlists on this phone.
struct Fate {
    /// What its file will say. None: it stays as it is.
    text: Option<String>,
    /// Writing it undoes a change made on this phone to which files are in it.
    undone: bool,
    /// It says what the PC's says without sync having left it so.
    adopted: bool,
}

/// **[Liam 2026-12-26]** "This is the only thing the phone can change about
/// the sync between the devices": a playlist's order.
/// - A playlist that is as sync left it follows the PC, order and all.
/// - One the phone has put in another order keeps that order. The files the
///   PC took out go, the ones it added come at the end in the PC's order.
/// - Which files are in it stays the PC's to say: one put in on the phone
///   comes out, one taken out comes back (`undone`: the screen says so first).
/// - Put back in the PC's order, it follows the PC again.
///
/// `pc`: the PC's files that are (or will be) here, in the PC's order.
fn fate(now: Option<&[u8]>, kept: &Kept, name: &str, pc: &[PathBuf], root: &Path, moved: &HashMap<PathBuf, PathBuf>) -> Fate {
    let dir = root.join(PLAYLISTS);
    let Some(now) = now else { return Fate { text: Some(to_m3u_relative(pc, &dir)), undone: false, adopted: false } };
    // As its lines stand (a file this sync moves is named where it was),
    // and with every file where it will be.
    let lines = parse_m3u(&String::from_utf8_lossy(now), &dir);
    let ours = named(now, root, moved);
    let base = base(kept, name, root, moved);
    let left = as_left(now, &ours, base.as_deref(), kept.playlists.get(name));
    if lines == pc {
        return Fate { text: None, undone: false, adopted: !left };
    }
    if left || ours == pc {
        return Fate { text: Some(to_m3u_relative(pc, &dir)), undone: false, adopted: false };
    }
    // The phone's order, the PC's files: as many of each as the PC names.
    let (n_ours, n_pc) = (count(&ours), count(pc));
    let mut room = n_pc.clone();
    let mut take = |p: &PathBuf| room.get_mut(p.as_path()).filter(|n| **n > 0).map(|n| *n -= 1).is_some();
    let mut merged: Vec<PathBuf> = ours.iter().filter(|p| take(p)).cloned().collect();
    merged.extend(pc.iter().filter(|p| take(p)).cloned());
    let n = |of: &HashMap<&Path, usize>, p: &Path| of.get(p).copied().unwrap_or(0);
    let undone = match &base {
        Some(base) => {
            let n_base = count(base);
            let put_in = n_ours.iter().any(|(p, &ours)| ours > n(&n_pc, p) && ours > n(&n_base, p));
            let taken_out = n_pc.iter().any(|(p, &pc)| pc > n(&n_ours, p) && n(&n_base, p) > n(&n_ours, p));
            put_in || taken_out
        }
        // No telling the phone's changes from the PC's: any file that comes
        // or goes is named.
        None => n_ours != n_pc,
    };
    Fate { text: (merged != lines).then(|| to_m3u_relative(&merged, &dir)), undone, adopted: false }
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
        let mix = || "Mix".to_string();
        assert_eq!(Kept::load(&phone.kept), Kept { files: BTreeSet::new(), playlists: BTreeMap::from([(mix(), fingerprint(b"#EXTM3U\r\n"))]), lists: BTreeMap::from([(mix(), vec![])]) });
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

    const D: &[u8] = &[4; 40];

    /// The files a playlist on the phone names, in its order.
    fn order(phone: &Phone, name: &str) -> Vec<String> {
        phone.playlist(name).into_iter().map(|(rel, _)| rel).collect()
    }

    /// Put a playlist in an order by hand, as a drag on the phone does.
    fn put(phone: &Phone, name: &str, rels: &[&str]) {
        let lines: String = rels.iter().map(|rel| format!("../{rel}\r\n")).collect();
        std::fs::write(phone.root.join(PLAYLISTS).join(format!("{name}.m3u8")), format!("#EXTM3U\r\n{lines}")).unwrap();
    }

    fn plan(phone: &Phone, m: &Manifest) -> Todo {
        Sync::plan(&serde_json::to_vec(m).unwrap(), &phone.root, &phone.kept).unwrap().todo
    }

    #[test]
    fn the_order_given_on_the_phone_is_kept_and_the_files_stay_the_pcs() {
        let phone = Phone::new("order");
        let mix = || vec!["Mix".to_string()];
        let (a, b, c, d) = (file("a", "F/a.wav", 10), file("b", "F/b.wav", 20), file("c", "F/c.wav", 30), file("d", "F/d.wav", 40));
        let m = manifest(vec![a.clone(), b.clone(), c.clone()], &[("Mix", "a b c")]);
        phone.sync(&m, &[("a", A), ("b", B), ("c", C)]);

        // Dragged on the phone: c first. Nothing for a sync to do, however often it runs.
        put(&phone, "Mix", &["F/c.wav", "F/a.wav", "F/b.wav"]);
        for _ in 0..2 {
            let (todo, _) = phone.sync(&m, &[]);
            assert!(todo.nothing(), "{todo:?}");
            assert_eq!(order(&phone, "Mix"), ["F/c.wav", "F/a.wav", "F/b.wav"]);
        }
        // The PC puts its own list in another order: the phone's stays.
        let m = manifest(vec![a.clone(), b.clone(), c.clone()], &[("Mix", "b a c")]);
        let (todo, _) = phone.sync(&m, &[]);
        assert!(todo.nothing(), "{todo:?}");
        assert_eq!(order(&phone, "Mix"), ["F/c.wav", "F/a.wav", "F/b.wav"]);

        // The PC adds d at its top and takes a out: a goes, d comes at the
        // end, and nothing of the phone's is undone.
        let m = manifest(vec![b.clone(), c.clone(), d.clone()], &[("Mix", "d b c")]);
        let todo = plan(&phone, &m);
        assert_eq!((todo.written, todo.replaced.len()), (mix(), 0));
        let (_, done) = phone.sync(&m, &[("d", D)]);
        assert_eq!((done.new, done.removed, done.playlists), (1, 1, 1));
        assert_eq!(order(&phone, "Mix"), ["F/c.wav", "F/b.wav", "F/d.wav"]);
        assert!(phone.sync(&m, &[]).0.nothing());

        // Which files are in it is the PC's to say. On the phone b is taken
        // out and a file of the phone's own put in: said first, then undone.
        phone.copy_in("Own/x.wav", A, 5);
        put(&phone, "Mix", &["F/d.wav", "Own/x.wav", "F/c.wav"]);
        let (todo, _) = phone.sync(&m, &[]);
        assert_eq!((todo.written, todo.replaced), (mix(), mix()));
        assert_eq!(order(&phone, "Mix"), ["F/d.wav", "F/c.wav", "F/b.wav"], "the phone's order for what stays, b back at the end");
        assert!(phone.has("Own/x.wav"), "out of the playlist, not off the phone");
        assert!(phone.sync(&m, &[]).0.nothing());
        // Either of the two alone is named as well.
        put(&phone, "Mix", &["F/c.wav", "F/d.wav"]);
        assert_eq!(plan(&phone, &m).replaced, mix(), "one taken out");
        put(&phone, "Mix", &["F/c.wav", "F/d.wav", "F/b.wav", "F/d.wav"]);
        assert_eq!(plan(&phone, &m).replaced, mix(), "one put in a second time");

        // Put back in the PC's order by hand, it follows the PC again.
        put(&phone, "Mix", &["F/d.wav", "F/b.wav", "F/c.wav"]);
        assert!(phone.sync(&m, &[]).0.nothing());
        let m = manifest(vec![b.clone(), c.clone(), d.clone()], &[("Mix", "c d b")]);
        let (todo, _) = phone.sync(&m, &[]);
        assert_eq!((todo.written, todo.replaced.len()), (mix(), 0));
        assert_eq!(order(&phone, "Mix"), ["F/c.wav", "F/d.wav", "F/b.wav"]);

        // And when the PC's order changed while the phone had its own: put in
        // the PC's new order, it is taken for the PC's (once), and follows.
        put(&phone, "Mix", &["F/b.wav", "F/c.wav", "F/d.wav"]);
        assert!(phone.sync(&m, &[]).0.nothing());
        let m = manifest(vec![b.clone(), c.clone(), d.clone()], &[("Mix", "d c b")]);
        assert!(plan(&phone, &m).nothing(), "the phone's order stays, and no sync runs");
        put(&phone, "Mix", &["F/d.wav", "F/c.wav", "F/b.wav"]);
        let (todo, _) = phone.sync(&m, &[]);
        assert_eq!((todo.adopted, todo.written.len()), (mix(), 0));
        assert!(phone.sync(&m, &[]).0.nothing());
        let m = manifest(vec![b.clone(), c.clone(), d.clone()], &[("Mix", "b d c")]);
        phone.sync(&m, &[]);
        assert_eq!(order(&phone, "Mix"), ["F/b.wav", "F/d.wav", "F/c.wav"]);

        // In its own order when the PC takes its tick away: it goes, and the
        // screen says first that it was changed here.
        put(&phone, "Mix", &["F/c.wav", "F/b.wav", "F/d.wav"]);
        let (todo, _) = phone.sync(&manifest(vec![], &[]), &[]);
        assert_eq!((todo.dropped, todo.dropped_changed), (mix(), mix()));
        assert!(!phone.root.join(PLAYLISTS).join("Mix.m3u8").exists() && Kept::load(&phone.kept) == Kept::default());
    }

    #[test]
    fn the_phones_order_holds_for_a_file_named_twice_a_respelled_folder_and_an_old_list() {
        let phone = Phone::new("order-more");
        let files = || vec![file("a", "F/Kicks/a.wav", 10), file("c", "F/Kicks/c.wav", 30)];
        // Twice in the PC's playlist, twice in the phone's order.
        let m = manifest(files(), &[("Mix", "a c a")]);
        phone.sync(&m, &[("a", A), ("c", C)]);
        put(&phone, "Mix", &["F/Kicks/c.wav", "F/Kicks/a.wav", "F/Kicks/a.wav"]);
        assert!(phone.sync(&m, &[]).0.nothing());
        // The PC names it once now: one of the two goes, the order stays.
        let m = manifest(files(), &[("Mix", "a c")]);
        let (todo, _) = phone.sync(&m, &[]);
        assert_eq!((todo.written.len(), todo.replaced.len()), (1, 0));
        assert_eq!(order(&phone, "Mix"), ["F/Kicks/c.wav", "F/Kicks/a.wav"]);

        // The PC spells the folder another way: the files move, the order
        // stays, and the lines name the files where they are now.
        let respelled = || vec![file("a2", "F/kicks/a.wav", 10), file("c2", "F/kicks/c.wav", 30)];
        let m = manifest(respelled(), &[("Mix", "a2 c2")]);
        let (todo, done) = phone.sync(&m, &[]);
        assert_eq!((todo.moves.len(), todo.fetch.len(), todo.written.len(), todo.replaced.len(), done.removed), (2, 0, 1, 0, 0));
        assert_eq!(order(&phone, "Mix"), ["F/kicks/c.wav", "F/kicks/a.wav"]);
        assert!(phone.sync(&m, &[]).0.nothing());

        // A list of what sync wrote from before it wrote the PC's lists down
        // (a fingerprint alone): the phone's order holds all the same...
        let old: String = std::fs::read_to_string(&phone.kept).unwrap().lines().filter(|l| !l.starts_with("b ") && !l.starts_with("m ")).map(|l| format!("{l}\n")).collect();
        std::fs::write(&phone.kept, old).unwrap();
        assert!(Kept::load(&phone.kept).lists.is_empty() && Kept::load(&phone.kept).playlists.len() == 1);
        assert!(plan(&phone, &m).nothing());
        // ...and a file that comes or goes is named, there being no telling
        // whose change it was. After that sync there is a list.
        let mut with_d = respelled();
        with_d.push(file("d", "F/d.wav", 40));
        let m = manifest(with_d, &[("Mix", "a2 c2 d")]);
        assert_eq!(plan(&phone, &m).replaced, ["Mix"]);
        phone.sync(&m, &[("d", D)]);
        assert_eq!(order(&phone, "Mix"), ["F/kicks/c.wav", "F/kicks/a.wav", "F/d.wav"]);
        assert_eq!(Kept::load(&phone.kept).lists["Mix"], ["F/kicks/a.wav", "F/kicks/c.wav", "F/d.wav"]);
        // One that follows the PC goes on following it from an old list too.
        let phone = Phone::new("order-old");
        let m = manifest(files(), &[("Mix", "a c")]);
        phone.sync(&m, &[("a", A), ("c", C)]);
        let old: String = std::fs::read_to_string(&phone.kept).unwrap().lines().filter(|l| !l.starts_with("b ") && !l.starts_with("m ")).map(|l| format!("{l}\n")).collect();
        std::fs::write(&phone.kept, old).unwrap();
        assert!(plan(&phone, &m).nothing());
        let (todo, _) = phone.sync(&manifest(files(), &[("Mix", "c a")]), &[]);
        assert_eq!((todo.written.len(), todo.replaced.len()), (1, 0));
        assert_eq!(order(&phone, "Mix"), ["F/Kicks/c.wav", "F/Kicks/a.wav"]);
    }

    #[test]
    fn the_list_of_what_sync_wrote_reads_back_as_it_was_written() {
        let phone = Phone::new("kept");
        let s = |s: &str| s.to_string();
        let kept = Kept {
            files: BTreeSet::from([s("F/a b.wav"), s("F/#1.wav")]),
            playlists: BTreeMap::from([(s("Mix"), s("00")), (s("My List"), s("01")), (s("Old"), s("02"))]),
            // "Old" has none: written down before there were lists.
            lists: BTreeMap::from([(s("Mix"), vec![s("F/a b.wav"), s("F/#1.wav"), s("F/a b.wav")]), (s("My List"), vec![])]),
        };
        kept.save(&phone.kept).unwrap();
        assert_eq!(Kept::load(&phone.kept), kept);
        // A list that isn't whole is no list; the rest is read.
        let text = std::fs::read_to_string(&phone.kept).unwrap();
        std::fs::write(&phone.kept, text.replace("m F/#1.wav\n", "")).unwrap();
        let cut = Kept::load(&phone.kept);
        assert_eq!((cut.lists.get("Mix"), cut.lists.get("My List"), &cut.playlists, &cut.files), (None, Some(&vec![]), &kept.playlists, &kept.files));
        // A place that can't be written on one line: no list for its playlist.
        let mut odd = kept.clone();
        odd.lists.insert(s("Old"), vec![s("F/a\nb.wav")]);
        odd.save(&phone.kept).unwrap();
        assert_eq!(Kept::load(&phone.kept), kept);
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

    /// A line end in a place the PC names would put a line of its own into
    /// the list of what sync wrote, and the next sync removes what that list
    /// names. No such place is taken, and a list that has such lines anyway
    /// (damaged, or made by another hand) removes nothing outside the tree.
    #[test]
    fn a_place_with_a_line_end_is_no_place_and_a_forged_list_removes_nothing() {
        for bad in ["F/a\nf ../x.plist", "F/a\rb/c.wav", "F/tab\there.wav", "F/nel\u{85}.wav", "F/del\u{7f}.wav", "F/nul\0.wav", "F\nG/a.wav"] {
            assert!(parts(bad).is_none(), "{bad:?}");
        }
        assert!(parts("F/Kicks & Snares/Größe é 日本語 (1).wav").is_some());
        assert!(name_ok("Playlists") && !name_ok("a/b") && !name_ok("..") && !name_ok("a\nb") && !name_ok(""));

        let phone = Phone::new("forged");
        // What the forged lines would have removed: a file beside the tree
        // (the app's settings are there on a phone), and the user's own playlist.
        let outside = phone.dir.join("Library").join("settings.plist");
        std::fs::create_dir_all(outside.parent().unwrap()).unwrap();
        std::fs::write(&outside, b"the app's own").unwrap();
        let own = phone.root.join(PLAYLISTS).join("mine.m3u8");
        std::fs::create_dir_all(own.parent().unwrap()).unwrap();
        std::fs::write(&own, "#EXTM3U\n").unwrap();
        // The PC names a place with a line end in it: not fetched, and said so.
        let evil = "F/a\nf ../Library/settings.plist";
        let m = manifest(vec![file("1", "F/a.wav", 10), file("2", evil, 20)], &[("Mix", "1 2")]);
        let (todo, _) = phone.sync(&m, &[("1", A), ("2", B)]);
        assert_eq!(todo.unplaceable, vec![evil.to_string()]);
        assert!(phone.has("F/a.wav") && outside.is_file());
        let kept = std::fs::read_to_string(&phone.kept).unwrap();
        assert!(!kept.contains("Library"), "{kept}");

        // The list itself, forged: lines that point out of the tree, at the
        // Playlists folder, and at a playlist outside it.
        let forged = format!("{KEPT_HEAD}\nf ../Library/settings.plist\nf {PLAYLISTS}/mine.m3u8\nf F/a.wav\nf F/\u{7}bell.wav\np 0123456789abcdef ../../Library/settings\nb 1\nm F/a.wav\np 0123456789abcdef Mix\nb 2\nm F/a.wav\nm ../x.wav\n");
        std::fs::write(&phone.kept, forged).unwrap();
        let kept = Kept::load(&phone.kept);
        assert_eq!(kept.files.iter().map(String::as_str).collect::<Vec<_>>(), ["F/a.wav"]);
        assert_eq!(kept.playlists.keys().map(String::as_str).collect::<Vec<_>>(), ["Mix"]);
        assert!(kept.lists.is_empty(), "a list with a line that is no place is not whole: {:?}", kept.lists);
        // The PC lists nothing any more: only what is in the tree goes.
        let (todo, done) = phone.sync(&manifest(vec![], &[]), &[]);
        assert_eq!((todo.remove, done.removed), (vec!["F/a.wav".to_string()], 1));
        assert!(!phone.has("F/a.wav") && outside.is_file() && own.is_file());
    }

    /// The sizes in a manifest are the PC's word: the sum the screen shows
    /// stops at the most a number holds.
    #[test]
    fn sizes_that_add_up_past_the_end_do_not_wrap() {
        let phone = Phone::new("sizes");
        let m = manifest(vec![file("1", "F/a.wav", u64::MAX), file("2", "F/b.wav", u64::MAX), file("3", "F/c.wav", 7)], &[("Mix", "1 2 3")]);
        let sync = Sync::plan(&serde_json::to_vec(&m).unwrap(), &phone.root, &phone.kept).unwrap();
        assert_eq!((sync.todo.fetch.len(), sync.todo.fetch_bytes), (3, u64::MAX));
    }
}

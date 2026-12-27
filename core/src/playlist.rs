//! Playlists: one `.m3u8` per playlist (a full path per line), in a folder
//! the user picks (`%APPDATA%\Totems\Playlists` by default). REAPER, VLC and
//! foobar2000 open the same files.
//!
//! The UI keeps the playlists in memory and edits them there at once; one
//! background thread does every read and write, in order, so a reload
//! always sees the writes queued before it and the UI never waits on a
//! slow (synced) folder.
//!
//! No playlist is lost to a file or folder that can't be used for a moment:
//! one that can't be read keeps the copy in memory (`Playlists::keep`), one
//! that can't be written is tried again, and a file that was never read is
//! never written over (`Io`).

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use crate::sync::fnv64;
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Playlist {
    /// The file's name without its extension.
    pub name: String,
    /// The file it was read from (and is written back to).
    pub file: PathBuf,
    pub paths: Vec<PathBuf>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Playlists {
    pub dir: PathBuf,
    /// Sorted by name, ignoring case.
    pub lists: Vec<Playlist>,
}

/// `%APPDATA%\Totems\Playlists`.
pub fn default_dir() -> PathBuf {
    if let Some(dir) = crate::preview_dir() {
        return dir.join("Playlists");
    }
    dirs::config_dir().unwrap_or_else(std::env::temp_dir).join("Totems").join("Playlists")
}

/// Path key: case and separators folded, as Windows compares paths.
pub fn key(p: &Path) -> String {
    crate::index::norm_lower(&p.to_string_lossy())
}

/// A playlist name made safe as a file name: characters Windows forbids,
/// and `;` (it separates names in `pl:A;B`), become spaces; ends trimmed.
pub fn clean_name(s: &str) -> String {
    let s: String = s.chars().map(|c| if "<>:\"/\\|?*;".contains(c) || c.is_control() { ' ' } else { c }).collect();
    s.trim().trim_end_matches('.').trim().to_string()
}

/// Playlists are called the same if this is the same: case and spaces at
/// the ends don't count (`Kicks .m3u8` is `pl:kicks`).
pub fn name_key(name: &str) -> String {
    crate::index::lower(name.trim())
}

/// Whether a file in the playlists' folder is a playlist, by its name.
pub(crate) fn is_list(file: &Path) -> bool {
    file.extension().is_some_and(|e| e.eq_ignore_ascii_case("m3u8") || e.eq_ignore_ascii_case("m3u"))
}

/// The paths in an M3U / M3U8 file: comments (`#…`) and blank lines
/// skipped, relative paths taken from the playlist's folder.
pub fn parse_m3u(text: &str, base: &Path) -> Vec<PathBuf> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let p = PathBuf::from(l);
            if p.is_absolute() || l.starts_with(['\\', '/']) {
                if p.components().any(|c| c == Component::ParentDir) { without_dots(&p) } else { p }
            } else {
                without_dots(&base.join(p))
            }
        })
        .collect()
}

/// `.` and `..` worked out by name alone, as Windows does: the index has no
/// path with either in it.
fn without_dots(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => _ = out.pop(),
            c => out.push(c),
        }
    }
    out
}

pub fn to_m3u(paths: &[PathBuf]) -> String {
    let mut s = String::from("#EXTM3U\r\n");
    for p in paths {
        s += &p.to_string_lossy();
        s += "\r\n";
    }
    s
}

/// `to_m3u` for a playlist in `dir` whose files move with it (a phone: the
/// app's folder is somewhere else after every install): a file in `dir`, or
/// in the folder `dir` is in, is written from `dir` (`../Kicks/a.wav`),
/// which is how `parse_m3u` reads it back. Any other file keeps its full path.
pub fn to_m3u_relative(paths: &[PathBuf], dir: &Path) -> String {
    let mut s = String::from("#EXTM3U\r\n");
    for p in paths {
        let from = |base: &Path, up: &str| {
            let rest: Vec<_> = p.strip_prefix(base).ok()?.components().map(|c| c.as_os_str().to_string_lossy()).collect();
            // A name `parse_m3u` would take for a comment or a full path stays as it is.
            (!rest.is_empty() && (!up.is_empty() || !rest[0].starts_with('#'))).then(|| format!("{up}{}", rest.join("/")))
        };
        let line = from(dir, "").or_else(|| from(dir.parent()?, "../")).unwrap_or_else(|| p.to_string_lossy().into_owned());
        s += &line;
        s += "\r\n";
    }
    s
}

const UTF8_BOM: &[u8] = b"\xef\xbb\xbf";

/// A playlist file's text without its mark, and whether all of it could be
/// read: UTF-8, UTF-16 with its mark (Notepad's "Unicode"), or (an old
/// `.m3u`) the Windows ANSI code page.
fn decode(bytes: &[u8]) -> (String, bool) {
    let units = |two: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes[2..].chunks_exact(2).map(|b| two([b[0], b[1]])).collect();
        match String::from_utf16(&units) {
            Ok(text) => (text, bytes.len().is_multiple_of(2)),
            Err(_) => (String::from_utf16_lossy(&units), false),
        }
    };
    if bytes.starts_with(&[0xff, 0xfe]) {
        return units(u16::from_le_bytes);
    }
    if bytes.starts_with(&[0xfe, 0xff]) {
        return units(u16::from_be_bytes);
    }
    match std::str::from_utf8(bytes.strip_prefix(UTF8_BOM).unwrap_or(bytes)) {
        Ok(text) => (text.to_string(), true),
        Err(_) => ansi::decode(bytes),
    }
}

/// `text` as it's written over a file holding `old`: UTF-8, with a mark if
/// that one has any. One in the ANSI code page stays so if all of `text`
/// reads back from it unchanged.
fn encode(text: &str, old: &[u8]) -> Vec<u8> {
    if [UTF8_BOM, &[0xff, 0xfe], &[0xfe, 0xff]].iter().any(|bom| old.starts_with(bom)) {
        return [UTF8_BOM, text.as_bytes()].concat();
    }
    if std::str::from_utf8(old).is_err()
        && let Some(bytes) = ansi::encode(text)
        && decode(&bytes).0 == text
    {
        return bytes;
    }
    text.as_bytes().to_vec()
}

#[cfg(windows)]
mod ansi {
    use windows_sys::Win32::Globalization::{CP_ACP, MB_ERR_INVALID_CHARS, MultiByteToWideChar, WideCharToMultiByte};

    pub fn decode(bytes: &[u8]) -> (String, bool) {
        decode_from(CP_ACP, bytes)
    }

    /// The text, and whether every byte of it meant something. Windows is
    /// asked, not the text: what it puts for the others depends on the code
    /// page (`・` in the Japanese one).
    pub fn decode_from(page: u32, bytes: &[u8]) -> (String, bool) {
        let Ok(n) = i32::try_from(bytes.len()) else { return (String::from_utf8_lossy(bytes).into_owned(), false) };
        // One UTF-16 unit a byte is the most there can be.
        let mut wide = vec![0u16; bytes.len()];
        for flags in [MB_ERR_INVALID_CHARS, 0] {
            // SAFETY: both buffers are as long as we say.
            let got = unsafe { MultiByteToWideChar(page, flags, bytes.as_ptr(), n, wide.as_mut_ptr(), n) };
            if got > 0 {
                return (String::from_utf16_lossy(&wide[..got as usize]), flags != 0);
            }
        }
        (String::new(), bytes.is_empty())
    }

    /// None: too long. Characters the code page hasn't got become others.
    pub fn encode(text: &str) -> Option<Vec<u8>> {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let n = i32::try_from(wide.len()).ok()?;
        let mut bytes = vec![0u8; wide.len().checked_mul(4)?];
        let room = i32::try_from(bytes.len()).ok()?;
        // SAFETY: both buffers are as long as we say; the last two may be null.
        let got = unsafe { WideCharToMultiByte(CP_ACP, 0, wide.as_ptr(), n, bytes.as_mut_ptr(), room, std::ptr::null(), std::ptr::null_mut()) };
        bytes.truncate(got.max(0) as usize);
        Some(bytes)
    }
}

/// No such code page elsewhere: Latin-1, which any bytes survive.
#[cfg(not(windows))]
mod ansi {
    pub fn decode(bytes: &[u8]) -> (String, bool) {
        (bytes.iter().map(|&b| b as char).collect(), true)
    }

    pub fn encode(text: &str) -> Option<Vec<u8>> {
        text.chars().map(|c| u8::try_from(c).ok()).collect()
    }
}

/// What a read of the folder found.
#[derive(Debug)]
pub struct Loaded {
    pub pls: Playlists,
    /// Playlist files that are there but couldn't be read (a sync client
    /// has them open, or they're online only and there's no network).
    pub unread: Vec<PathBuf>,
    /// To give back with `Io::accept` if these playlists are taken in.
    pub seen: Seen,
}

/// The files a read of the folder saw. A save may replace them only once the
/// UI has taken that read in: it drops some, and what it never showed isn't
/// its to write over.
#[derive(Debug, Default)]
pub struct Seen {
    dir: PathBuf,
    /// Which of the thread's reads this was (`Files::loads`).
    load: u64,
    /// Each with the print of what it said (`fnv64`).
    read: Vec<(PathBuf, u64)>,
    /// There, but not read: as before.
    unread: Vec<PathBuf>,
    /// Files with something in them that couldn't be made out: shown, but
    /// never saved, or that would be gone for good.
    unclear: Vec<PathBuf>,
}

impl Seen {
    /// `dir` with no playlist in it that the UI shows.
    pub fn nothing(dir: PathBuf) -> Seen {
        Seen { dir, load: u64::MAX, ..Default::default() }
    }

    /// Files that couldn't be read and that the UI has no copy of either
    /// (`Playlists::keep`): not shown, so not its to write over.
    pub fn forget(&mut self, lost: &[PathBuf]) {
        self.unread.retain(|f| !lost.contains(f));
    }
}

impl Playlists {
    /// Every `.m3u8` / `.m3u` in `dir`. An error: the folder can't be read.
    pub fn load(dir: &Path) -> std::io::Result<Loaded> {
        let (mut lists, mut unread, mut unclear) = (Vec::new(), Vec::new(), Vec::new());
        let mut prints = HashMap::new();
        for e in std::fs::read_dir(dir)? {
            let file = e?.path();
            if !is_list(&file) {
                continue;
            }
            match std::fs::read(&file) {
                Ok(bytes) => {
                    let (text, whole) = decode(&bytes);
                    if !whole {
                        unclear.push(file.clone());
                    }
                    prints.insert(file.clone(), fnv64(&bytes));
                    lists.push(Playlist::new(file, parse_m3u(&text, dir)));
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {} // just deleted
                Err(_) if file.is_dir() => {}                            // a folder called so
                Err(_) => unread.push(file),
            }
        }
        let mut pls = Playlists { dir: dir.to_path_buf(), lists };
        pls.tidy();
        let read = pls.lists.iter().map(|l| (l.file.clone(), prints[&l.file])).collect();
        let seen = Seen { dir: dir.to_path_buf(), load: 0, read, unread: unread.clone(), unclear };
        Ok(Loaded { pls, unread, seen })
    }

    /// Sorted, each name once: of `a.m3u` and `a.m3u8` side by side the
    /// first only, so a name means one playlist.
    fn tidy(&mut self) {
        self.sort();
        self.lists.dedup_by(|a, b| name_key(&a.name) == name_key(&b.name));
    }

    /// Put `list` in, in place of the one from the same file.
    fn put(&mut self, list: Playlist) {
        self.lists.retain(|l| l.file != list.file);
        self.lists.push(list);
        self.tidy();
    }

    /// Take the lists of files that couldn't be read from `old`, the copy in
    /// memory. Returns the files it hasn't got either.
    pub fn keep(&mut self, old: &Playlists, unread: Vec<PathBuf>) -> Vec<PathBuf> {
        unread
            .into_iter()
            .filter(|f| match old.lists.iter().find(|l| l.file == *f) {
                Some(l) => {
                    self.put(l.clone());
                    false
                }
                None => true,
            })
            .collect()
    }

    /// Whether the playlist `file` would be is shown from another file, one
    /// that goes before it (`tidy`): nobody sees this one, read or not.
    pub fn hides(&self, file: &Path) -> bool {
        let name = name_key(&file.file_stem().unwrap_or_default().to_string_lossy());
        self.lists.iter().any(|l| name_key(&l.name) == name && l.file.as_path() < file)
    }

    fn sort(&mut self) {
        self.lists.sort_by_cached_key(Playlist::sort_key);
    }

    /// The playlist called `name`, ignoring case.
    pub fn position(&self, name: &str) -> Option<usize> {
        let n = name_key(name);
        self.lists.iter().position(|l| name_key(&l.name) == n)
    }

    pub fn get(&self, name: &str) -> Option<&Playlist> {
        self.position(name).map(|i| &self.lists[i])
    }

    /// The playlist called `name`, made (empty) if there's none yet.
    pub fn get_or_create(&mut self, name: &str) -> &mut Playlist {
        let i = match self.position(name) {
            Some(i) => i,
            None => {
                let file = self.dir.join(format!("{name}.m3u8"));
                let new = Playlist { name: name.to_string(), file, paths: Vec::new() };
                let at = self.lists.partition_point(|l| l.sort_key() < new.sort_key());
                self.lists.insert(at, new);
                at
            }
        };
        &mut self.lists[i]
    }

    /// Every path in every playlist (for the indexer: files outside the
    /// indexed folders).
    pub fn all_paths(&self) -> Vec<PathBuf> {
        self.lists.iter().flat_map(|l| l.paths.iter().cloned()).collect()
    }

    /// Names starting with `prefix` (ignoring case), in order.
    pub fn names_starting(&self, prefix: &str) -> Vec<&str> {
        let p = crate::index::lower(prefix);
        self.lists.iter().map(|l| l.name.as_str()).filter(|n| crate::index::lower(n).starts_with(&p)).collect()
    }
}

impl Playlist {
    fn new(file: PathBuf, paths: Vec<PathBuf>) -> Playlist {
        let name = file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        Playlist { name, file, paths }
    }

    fn sort_key(&self) -> (String, PathBuf) {
        (name_key(&self.name), self.file.clone())
    }

    /// Append paths not already in the list. Returns how many were added.
    pub fn add(&mut self, paths: impl IntoIterator<Item = PathBuf>) -> usize {
        let mut have: std::collections::HashSet<String> = self.paths.iter().map(|p| key(p)).collect();
        let before = self.paths.len();
        for p in paths {
            if have.insert(key(&p)) {
                self.paths.push(p);
            }
        }
        self.paths.len() - before
    }

    /// Remove `path` (any spelling). Returns where it was.
    #[cfg(any(test, feature = "test-support"))]
    pub fn remove(&mut self, path: &Path) -> Option<usize> {
        let k = key(path);
        let i = self.paths.iter().position(|p| key(p) == k)?;
        self.paths.remove(i);
        Some(i)
    }

    pub fn index_of(&self, path: &Path) -> Option<usize> {
        let k = key(path);
        self.paths.iter().position(|p| key(p) == k)
    }

    /// Whether any of `paths` (any spelling) is in the list.
    pub fn holds_any(&self, paths: &[PathBuf]) -> bool {
        let want: std::collections::HashSet<String> = paths.iter().map(|p| key(p)).collect();
        self.paths.iter().any(|p| want.contains(&key(p)))
    }

    /// Remove every one of `paths` (any spelling) in one pass. Returns
    /// each with where it was once those before it had gone, in list
    /// order: what [`Playlist::put_back`] takes.
    pub fn remove_all(&mut self, paths: &[PathBuf]) -> Vec<(usize, PathBuf)> {
        let want: std::collections::HashSet<String> = paths.iter().map(|p| key(p)).collect();
        let mut gone = Vec::new();
        let mut kept = Vec::with_capacity(self.paths.len());
        for p in std::mem::take(&mut self.paths) {
            if want.contains(&key(&p)) {
                gone.push((kept.len(), p));
            } else {
                kept.push(p);
            }
        }
        self.paths = kept;
        gone
    }

    /// Undo [`Playlist::remove_all`]: each path back where it was, in one
    /// pass. One that is in the list again by now stays where it is.
    pub fn put_back(&mut self, gone: Vec<(usize, PathBuf)>) {
        // As it is now, without what this puts back: a file that was in the
        // list twice comes back twice.
        let have: std::collections::HashSet<String> = self.paths.iter().map(|p| key(p)).collect();
        self.put_in(gone, |p| !have.contains(&key(p)));
    }

    fn put_in(&mut self, gone: Vec<(usize, PathBuf)>, wanted: impl Fn(&Path) -> bool) {
        let mut old = std::mem::take(&mut self.paths).into_iter();
        let mut out = Vec::with_capacity(old.len() + gone.len());
        for (k, (at, p)) in gone.into_iter().enumerate() {
            while out.len() < at + k {
                let Some(o) = old.next() else { break };
                out.push(o);
            }
            if wanted(&p) {
                out.push(p);
            }
        }
        out.extend(old);
        self.paths = out;
    }

    /// Move `paths` (any spelling) as one block to just before `beside`, or
    /// just `after` it, in the order they have in the list. Returns where
    /// they were, for [`Playlist::move_back`]; nothing if `beside` isn't in
    /// the list or is one of them, and then nothing moves.
    pub fn move_beside(&mut self, paths: &[PathBuf], beside: &Path, after: bool) -> Vec<(usize, PathBuf)> {
        let was = self.remove_all(paths);
        let Some(at) = self.index_of(beside) else {
            self.put_back(was);
            return Vec::new();
        };
        let at = at + after as usize;
        self.paths.splice(at..at, was.iter().map(|(_, p)| p.clone()));
        was
    }

    /// Undo [`Playlist::move_beside`]. One that has left the list since then
    /// stays out of it.
    pub fn move_back(&mut self, mut was: Vec<(usize, PathBuf)>) {
        // As many of each as were moved: a copy added since stays too.
        let mut left = std::collections::HashMap::<String, usize>::new();
        for (_, p) in &was {
            *left.entry(key(p)).or_default() += 1;
        }
        let mut one_less = |p: &Path| left.get_mut(&key(p)).filter(|n| **n > 0).map(|n| *n -= 1).is_some();
        self.paths.retain(|p| !one_less(p));
        was.retain(|(_, p)| !one_less(p));
        self.put_in(was, |_| true);
    }
}

// ------------------------------------------------------ what plays next

/// The row Autoplay Next plays: `after`, the one following the file that
/// just ended. Past the last row: none, or with `looping` the first.
pub fn next_row(after: usize, looping: bool, len: usize) -> Option<usize> {
    if after < len { Some(after) } else { (looping && len > 0).then_some(0) }
}

/// Shuffle Playlist: the row to play after `row` (None: that file has been
/// taken out of the list), picked by `rnd` from the rows that haven't
/// `played`. When every row has: none, or with `looping` any row but this
/// one (the only row, if there is one), and true: a new round starts.
pub fn shuffled_row(row: Option<usize>, len: usize, looping: bool, played: impl Fn(usize) -> bool, rnd: u64) -> (Option<usize>, bool) {
    let pick = |rows: Vec<usize>| (!rows.is_empty()).then(|| rows[(rnd % rows.len() as u64) as usize]);
    if let Some(r) = pick((0..len).filter(|&r| Some(r) != row && !played(r)).collect()) {
        return (Some(r), false);
    }
    if !looping || len == 0 {
        return (None, false);
    }
    (pick((0..len).filter(|&r| Some(r) != row).collect()).or(Some(0)), true)
}

/// The search for playlists `names`: `pl:A;B `, quoted if a name has a
/// space or search syntax in it (which curly quotes are).
pub fn playlist_query(names: &[&str]) -> String {
    let body = names.join(";");
    if body.contains(|c: char| c.is_whitespace() || "|<>!\"\u{201c}\u{201d}\u{201e}".contains(c)) {
        format!("pl:\"{body}\" ")
    } else {
        format!("pl:{body} ")
    }
}

// ------------------------------------------------------------------ I/O

enum Job {
    /// Read the folder; the tag comes back with the result.
    Load(PathBuf, u64),
    Save(PathBuf, String),
    Accept(Seen),
}

pub enum Done {
    Loaded(u64, Loaded),
    /// The folder isn't there, but the one it would be in is.
    NoFolder(u64),
    /// The folder couldn't be read (its drive may be unplugged).
    NotLoaded(u64, std::io::Error),
    /// Not saved, for now: it's tried again.
    Failed(String),
    /// Not saved: the file there is one we never read, or not all of it, or
    /// was changed since, or the playlist is there in another spelling (the
    /// words for that).
    Exists(PathBuf, &'static str),
}

/// Held from the look at a playlist file to the end of its write. On a phone
/// two hands write them, the `playlists` thread and the end of a sync
/// (`sync::phone`): neither writes over what the other has just written.
pub(crate) fn writing() -> MutexGuard<'static, ()> {
    static WRITING: Mutex<()> = Mutex::new(());
    WRITING.lock().unwrap_or_else(|e| e.into_inner())
}

/// How long until a failed save is tried again.
const RETRY: Duration = Duration::from_secs(2);

/// The playlist reader/writer thread.
pub struct Io {
    tx: Sender<Job>,
    pub rx: Receiver<Done>,
}

/// The thread's own state.
#[derive(Default)]
struct Files {
    /// The files a save may replace: written here, or read and shown. Each
    /// with the print of what it said then (`fnv64`): one that says
    /// something else by now was changed by another hand, and isn't replaced.
    known: HashMap<PathBuf, u64>,
    /// How often a folder has been read.
    loads: u64,
    /// The files written here, each with `loads` as it was then: the reads up
    /// to that one saw it as it was before. More than one can be under way.
    written: HashMap<PathBuf, u64>,
    /// The ones it mayn't after all (`Seen::unclear`).
    unclear: HashSet<PathBuf>,
    /// Saves that failed: the newest text of each file.
    unsaved: Vec<(PathBuf, String)>,
}

impl Files {
    fn load(&mut self, dir: PathBuf, tag: u64) -> Done {
        self.loads += 1;
        let Loaded { mut pls, unread, mut seen } = match Playlists::load(&dir) {
            Ok(l) => l,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && could_be_made(&dir) => return Done::NoFolder(tag),
            Err(e) => return Done::NotLoaded(tag, e),
        };
        seen.load = self.loads;
        // What isn't on the disk yet is newer than what is.
        for (file, text) in self.unsaved.iter().filter(|(f, _)| f.parent() == Some(&dir)) {
            pls.put(Playlist::new(file.clone(), parse_m3u(text, &dir)));
        }
        Done::Loaded(tag, Loaded { pls, unread, seen })
    }

    /// The UI shows these files now, and none in `dir` it didn't see there.
    fn accept(&mut self, seen: Seen) {
        // Not as that read saw them: what was written since, and what is
        // still to be written. Those stay known as they were, or not known.
        self.written.retain(|_, loads| *loads >= seen.load);
        let ours = self.written.keys().chain(self.unsaved.iter().map(|(f, _)| f));
        let ours: Vec<(PathBuf, Option<u64>)> = ours.map(|f| (f.clone(), self.known.get(f).copied())).collect();
        self.known.retain(|f, _| f.parent() != Some(&seen.dir) || seen.unread.contains(f));
        self.known.extend(seen.read);
        for (file, print) in ours {
            match print {
                Some(print) => self.known.insert(file, print),
                None => self.known.remove(&file),
            };
        }
        // One that couldn't be read this time is no clearer than it was.
        self.unclear.retain(|f| seen.unread.contains(f));
        self.unclear.extend(seen.unclear);
    }

    fn save(&mut self, file: PathBuf, text: String) -> Option<Done> {
        let _writing = writing();
        // The text of a save before this one that failed.
        let before = self.unsaved.iter().position(|(f, _)| *f == file).map(|i| self.unsaved.remove(i).1);
        let saved = match file.try_exists() {
            Ok(true) if self.unclear.contains(&file) => return Some(Done::Exists(file, "has characters that can't be read")),
            Ok(true) => match (self.known.get(&file), std::fs::read(&file)) {
                (None, _) => return Some(Done::Exists(file, "is already there")),
                (Some(&was), Ok(now)) => {
                    let print = fnv64(&now);
                    // A share that drops out can call a save failed that was
                    // done: then what is there is ours.
                    let ours = || Some(decode(&now).0).is_some_and(|now| now == text || before.is_some_and(|b| now == b));
                    if print != was && !ours() {
                        // By another program, or by a sync that ended before
                        // the folder was read again.
                        return Some(Done::Exists(file, "was changed meanwhile"));
                    }
                    self.known.insert(file.clone(), print);
                    write_atomic(&file, &text)
                }
                // Nobody can tell what is there: not now.
                (_, Err(e)) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => write_atomic(&file, &text),
            },
            Ok(false) if spelled_otherwise(&file) => return Some(Done::Exists(file, "is already there")),
            Ok(false) => write_atomic(&file, &text),
            Err(e) => Err(e),
        };
        match saved {
            Ok(print) => {
                self.written.insert(file.clone(), self.loads);
                self.known.insert(file, print);
                None
            }
            Err(e) => {
                let failed = format!("Couldn't save {} ({e}). Trying again.", file.display());
                self.unsaved.push((file, text));
                Some(Done::Failed(failed))
            }
        }
    }

    /// Try the failed saves again, of files in `dir` only if it's given.
    /// Another failure isn't news.
    fn retry(&mut self, dir: Option<&Path>) -> Vec<Done> {
        let (again, rest) = std::mem::take(&mut self.unsaved).into_iter().partition(|(f, _)| dir.is_none_or(|d| f.parent() == Some(d)));
        self.unsaved = rest;
        let again: Vec<(PathBuf, String)> = again;
        again.into_iter().filter_map(|(f, t)| self.save(f, t)).filter(|d| matches!(d, Done::Exists(..))).collect()
    }
}

impl Io {
    pub fn start(repaint: Arc<dyn Fn() + Send + Sync>) -> Io {
        let (tx, jobs) = crossbeam_channel::unbounded::<Job>();
        let (done, rx) = crossbeam_channel::unbounded();
        std::thread::Builder::new()
            .name("playlists".into())
            .spawn(move || {
                let mut files = Files::default();
                loop {
                    let job = if files.unsaved.is_empty() { jobs.recv().map_err(|_| RecvTimeoutError::Disconnected) } else { jobs.recv_timeout(RETRY) };
                    let out = match job {
                        Ok(Job::Load(dir, tag)) => {
                            // Not the others': a share that's gone would
                            // hold this folder up.
                            let mut out = files.retry(Some(&dir));
                            out.push(files.load(dir, tag));
                            out
                        }
                        Ok(Job::Save(file, text)) => files.save(file, text).into_iter().collect(),
                        Ok(Job::Accept(seen)) => {
                            files.accept(seen);
                            Vec::new()
                        }
                        Err(RecvTimeoutError::Timeout) => files.retry(None),
                        Err(RecvTimeoutError::Disconnected) => {
                            files.retry(None);
                            return;
                        }
                    };
                    for d in out {
                        let _ = done.send(d);
                        repaint();
                    }
                }
            })
            .expect("spawn playlists");
        Io { tx, rx }
    }

    pub fn load(&self, dir: PathBuf, tag: u64) {
        let _ = self.tx.send(Job::Load(dir, tag));
    }

    /// The UI has taken a load in: its files may be written over from now on.
    pub fn accept(&self, seen: Seen) {
        let _ = self.tx.send(Job::Accept(seen));
    }

    pub fn save(&self, list: &Playlist) {
        let _ = self.tx.send(Job::Save(list.file.clone(), to_m3u(&list.paths)));
    }

    /// `save`, with the files beside the playlists' folder written from it
    /// (`to_m3u_relative`).
    pub fn save_relative(&self, list: &Playlist) {
        let dir = list.file.parent().unwrap_or(Path::new(""));
        let _ = self.tx.send(Job::Save(list.file.clone(), to_m3u_relative(&list.paths, dir)));
    }

    /// Totems is closing: wait for the queued saves, `most` at most (a
    /// folder that has gone away can take a minute to say so).
    pub fn finish(&mut self, most: Duration) {
        self.tx = crossbeam_channel::unbounded().0; // no more jobs
        let until = Instant::now() + most;
        // The thread hangs up when it's done.
        while self.rx.recv_deadline(until).is_ok() {}
    }
}

/// Whether there is a file that is the same playlist as `file`, which isn't
/// there, but for its case or its ending: `kicks.m3u8` beside `Kicks.m3u8`
/// (two files on an iPhone's disk), or `Kicks.m3u`. A sync or another program
/// has brought it since the folder was read. With both there, `tidy` would
/// hide one.
fn spelled_otherwise(file: &Path) -> bool {
    let key = |f: &Path| name_key(&f.file_stem().unwrap_or_default().to_string_lossy());
    let beside = file.parent().and_then(|dir| std::fs::read_dir(dir).ok()).into_iter().flatten().flatten();
    beside.filter(|f| f.file_type().is_ok_and(|t| !t.is_dir())).map(|f| f.path()).any(|f| is_list(&f) && key(&f) == key(file))
}

/// Whether a folder that isn't there just hasn't been made yet: the one it
/// would be in is there. If that is missing too, a drive may be unplugged.
fn could_be_made(dir: &Path) -> bool {
    let up = dir.parent();
    // `%APPDATA%\Totems` itself is ours to make.
    let up = if dir == default_dir() { up.and_then(Path::parent) } else { up };
    up.is_some_and(Path::is_dir)
}

/// Write via a temp file and a rename, so a crash or a full disk never
/// leaves half a playlist.
fn write_atomic(file: &Path, text: &str) -> std::io::Result<u64> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = file.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let bytes = encode(text, &std::fs::read(file).unwrap_or_default());
    let done = std::fs::write(&tmp, &bytes).and_then(|()| std::fs::rename(&tmp, file)).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    });
    done.map(|()| fnv64(&bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("totems-pl-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn m3u_round_trips_and_skips_comments() {
        let base = Path::new(if cfg!(windows) { r"C:\pl" } else { "/pl" });
        let abs = if cfg!(windows) { r"F:\sfx\Door Slam.wav" } else { "/sfx/Door Slam.wav" };
        let text = format!("\u{feff}#EXTM3U\r\n#EXTINF:1,Door\r\n{abs}\r\n\r\nsub/kick.wav\n");
        let got = parse_m3u(&text, base);
        assert_eq!(got, [PathBuf::from(abs), base.join("sub/kick.wav")]);
        assert_eq!(parse_m3u(&to_m3u(&got), base), got);
    }

    /// Written from the playlists' folder, a playlist finds its files again
    /// when both have moved (an iPhone app's folder after an install).
    #[test]
    fn relative_playlists_move_with_their_files() {
        let home = Path::new(if cfg!(windows) { r"C:\app 1\Documents" } else { "/app 1/Documents" });
        let dir = home.join("Playlists");
        let outside = PathBuf::from(if cfg!(windows) { r"F:\sfx\Door.wav" } else { "/sfx/Door.wav" });
        let paths = vec![home.join("Kicks").join("a b.wav"), dir.join("in.wav"), home.join("#1.wav"), dir.join("#2.wav"), outside.clone()];
        let text = to_m3u_relative(&paths, &dir);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[..4], ["#EXTM3U", "../Kicks/a b.wav", "in.wav", "../#1.wav"]);
        assert_eq!(lines[5], outside.to_string_lossy());
        assert_eq!(parse_m3u(&text, &dir), paths);
        // The same text, read in another place.
        let moved = Path::new(if cfg!(windows) { r"C:\app 2\Documents" } else { "/app 2/Documents" });
        let there = parse_m3u(&text, &moved.join("Playlists"));
        assert_eq!(there[0], moved.join("Kicks").join("a b.wav"));
        assert_eq!(there[1], moved.join("Playlists").join("in.wav"));
        assert_eq!(there[4], outside);
    }

    #[test]
    fn shuffle_plays_every_file_once_then_stops_or_starts_over() {
        for looping in [false, true] {
            let (n, mut row, mut x) = (7usize, 2usize, 0x9E37_79B9_7F4A_7C15u64);
            let mut played = std::collections::HashSet::from([row]);
            let mut order = vec![row];
            for _ in 0..n - 1 {
                x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
                let (next, again) = shuffled_row(Some(row), n, looping, |r| played.contains(&r), x >> 33);
                assert!(!again);
                row = next.expect("files left");
                assert!(played.insert(row), "row {row} played twice: {order:?}");
                order.push(row);
            }
            assert_eq!(played.len(), n);
            assert_ne!(order, [2, 3, 4, 5, 6, 0, 1], "not just the list's order");
            // Every file has had its turn.
            let (next, again) = shuffled_row(Some(row), n, looping, |r| played.contains(&r), 5);
            assert_eq!(again, looping);
            assert_eq!(next.is_some(), looping);
            assert_ne!(next, Some(row), "a new round doesn't start with the file that just ended");
        }
        assert_eq!(shuffled_row(Some(0), 1, true, |_| true, 9), (Some(0), true), "one file: it again");
        assert_eq!(shuffled_row(None, 2, true, |_| true, 9), (Some(1), true), "it was taken out of the list");
        assert_eq!(shuffled_row(Some(0), 1, false, |_| true, 9), (None, false));
        assert_eq!(shuffled_row(Some(0), 0, true, |_| true, 9), (None, false));
    }

    #[test]
    fn autoplay_next_moves_on_one_row() {
        assert_eq!(next_row(4, false, 10), Some(4));
        assert_eq!(next_row(10, false, 10), None, "the last row is the end");
        assert_eq!(next_row(10, true, 10), Some(0), "or goes on from the first");
        assert_eq!(next_row(0, true, 0), None, "nothing left");
    }

    #[test]
    fn names_are_safe_file_names() {
        assert_eq!(clean_name("  Impacts / Big;Ones?  "), "Impacts   Big Ones");
        assert_eq!(clean_name("x."), "x");
        assert_eq!(clean_name("::"), "");
    }

    /// Several rows out and back: the list as it was, whichever rows.
    #[test]
    fn many_rows_go_out_and_come_back_where_they_were() {
        let p = |i: usize| PathBuf::from(format!("/a/{i}.wav"));
        let whole: Vec<PathBuf> = (0..9).map(p).collect();
        for pick in [vec![0], vec![8], vec![0, 1, 2], vec![7, 3, 8], vec![1, 3, 5, 7], (0..9).collect(), vec![4, 99]] {
            let mut l = Playlist { paths: whole.clone(), ..Default::default() };
            let paths: Vec<PathBuf> = pick.iter().map(|&i| p(i)).collect();
            assert!(l.holds_any(&paths));
            let gone = l.remove_all(&paths);
            assert_eq!(l.paths.len(), 9 - pick.iter().filter(|&&i| i < 9).count(), "{pick:?}");
            assert!(!l.holds_any(&paths));
            // The same places a row at a time gives.
            let mut one = Playlist { paths: whole.clone(), ..Default::default() };
            let each: Vec<(usize, PathBuf)> = gone.iter().map(|(_, g)| (one.remove(g).unwrap(), g.clone())).collect();
            assert_eq!(gone, each, "{pick:?}");
            l.put_back(gone);
            assert_eq!(l.paths, whole, "{pick:?}");
        }
        // A file that is in the list twice comes back twice, each in its place.
        let twice = vec![p(0), p(1), p(0), p(2), p(3)];
        let mut l = Playlist { paths: twice.clone(), ..Default::default() };
        let gone = l.remove_all(&[p(0), p(2)]);
        l.put_back(gone);
        assert_eq!(l.paths, twice);
        // Added again since, or the list shorter: no doubles, nothing lost.
        let mut l = Playlist { paths: whole.clone(), ..Default::default() };
        let gone = l.remove_all(&[p(2), p(6)]);
        l.paths.truncate(3);
        l.add([p(6)]);
        l.put_back(gone);
        assert_eq!(l.paths, [p(0), p(1), p(2), p(3), p(6)]);
    }

    #[test]
    fn add_skips_duplicates_any_spelling() {
        let mut l = Playlist::default();
        let p = |s: &str| PathBuf::from(s);
        assert_eq!(l.add([p("/a/x.wav"), p("/a/y.wav"), p("/a/x.wav")]), 2);
        if cfg!(windows) {
            assert_eq!(l.add([p("/A/X.WAV")]), 0);
        }
        assert_eq!(l.remove(&p("/a/x.wav")), Some(0));
        assert_eq!(l.paths, [p("/a/y.wav")]);
    }

    #[test]
    fn load_reads_the_folder_and_saves_write_back() {
        let d = tmp_dir("load");
        let mut pls = Playlists::load(&d).unwrap().pls;
        assert!(pls.lists.is_empty());
        let a = d.join("a.wav");
        pls.get_or_create("Whooshes").add([a.clone()]);
        pls.get_or_create("impacts").add([a.clone()]);
        assert_eq!(pls.lists.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["impacts", "Whooshes"]);
        assert_eq!(pls.get("WHOOSHES").map(|l| l.paths.len()), Some(1));
        for l in &pls.lists {
            write_atomic(&l.file, &to_m3u(&l.paths)).unwrap();
        }
        std::fs::write(d.join("notes.txt"), "x").unwrap();
        let back = Playlists::load(&d).unwrap().pls;
        assert_eq!(back.lists.len(), 2);
        assert_eq!(back.get("whooshes").unwrap().paths, [a]);
        assert_eq!(back.names_starting("WH"), ["Whooshes"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    const WAIT: Duration = Duration::from_secs(10);

    /// Hold `file` open as another program would, sharing it for `share`
    /// (0: nothing, 1: reading).
    #[cfg(windows)]
    fn hold(file: &Path, share: u32) -> std::fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().read(true).share_mode(share).open(file).unwrap()
    }

    fn loaded(io: &Io) -> Loaded {
        match io.rx.recv_timeout(WAIT).unwrap() {
            Done::Loaded(_, l) => l,
            _ => panic!("not loaded"),
        }
    }

    /// A load, taken in as the UI does.
    fn taken(io: &Io) -> Playlists {
        let l = loaded(io);
        io.accept(l.seen);
        l.pls
    }

    /// A playlist a sync client had locked vanished, and adding to one of
    /// that name wrote over it.
    #[test]
    #[cfg(windows)]
    fn a_locked_playlist_is_kept_and_never_written_over() {
        let d = tmp_dir("locked");
        let f = d.join("Impacts.m3u8");
        std::fs::write(&f, "F:\\a.wav\r\nF:\\b.wav\r\n").unwrap();
        let io = Io::start(Arc::new(|| ()));
        // Locked from the start: there's nothing to keep, and a new list of
        // that name is refused, also once the lock is gone.
        let lock = hold(&f, 0);
        io.load(d.clone(), 1);
        let Loaded { mut pls, unread, seen } = loaded(&io);
        io.accept(seen);
        assert!(pls.lists.is_empty());
        assert_eq!(pls.keep(&Playlists::default(), unread), std::slice::from_ref(&f));
        pls.get_or_create("Impacts").add([PathBuf::from("F:\\new.wav")]);
        for lock in [Some(lock), None] {
            drop(lock);
            io.save(&pls.lists[0]);
            assert!(matches!(io.rx.recv_timeout(WAIT), Ok(Done::Exists(file, _)) if file == f));
        }
        // Read once, a later lock changes nothing.
        io.load(d.clone(), 2);
        let had = taken(&io);
        assert_eq!(had.lists[0].paths.len(), 2);
        let lock = hold(&f, 0);
        io.load(d.clone(), 3);
        let Loaded { mut pls, unread, seen } = loaded(&io);
        io.accept(seen);
        assert!(pls.keep(&had, unread).is_empty());
        assert_eq!(pls, had);
        drop(lock);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Two reads can be under way at once (the window comes back to the front
    /// and the Playlists window opens), and a save that had failed goes
    /// through between them. The first one's answer said what was there
    /// before it, and the next edit was refused as another program's.
    #[test]
    #[cfg(windows)]
    fn a_read_from_before_a_save_says_nothing_of_the_file_it_wrote() {
        let d = tmp_dir("two-reads");
        let f = d.join("Mix.m3u8");
        std::fs::write(&f, "/a.wav\n").unwrap();
        let mut files = Files::default();
        // As the thread does it.
        let read = |files: &mut Files| {
            assert!(files.retry(Some(&d)).is_empty());
            let Done::Loaded(_, l) = files.load(d.clone(), 1) else { panic!("not loaded") };
            l.seen
        };
        let seen = read(&mut files);
        files.accept(seen);
        let lock = hold(&f, 1); // it may be read, not replaced
        assert!(matches!(files.save(f.clone(), "/a.wav\n/b.wav\n".into()), Some(Done::Failed(_))));
        let first = read(&mut files);
        drop(lock);
        let second = read(&mut files);
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "/a.wav\n/b.wav\n", "saved before the second read");
        files.accept(first);
        assert!(files.save(f.clone(), "/a.wav\n/b.wav\n/c.wav\n".into()).is_none());
        files.accept(second);
        assert!(files.save(f.clone(), "/c.wav\n".into()).is_none());
        // What a read saw that came after is another's, if it isn't ours.
        std::fs::write(&f, "/theirs.wav\n").unwrap();
        assert!(matches!(files.save(f.clone(), "/d.wav\n".into()), Some(Done::Exists(..))));
        let third = read(&mut files);
        files.accept(third);
        assert!(files.save(f.clone(), "/d.wav\n".into()).is_none());
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "/d.wav\n");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A share that drops out can say of a save that it failed when it was
    /// done. What it wrote was then taken for another program's change: its
    /// next try was refused, and so was an edit made meanwhile.
    #[test]
    #[cfg(windows)]
    fn a_save_that_was_done_after_all_is_no_change_by_another() {
        let d = tmp_dir("done-after-all");
        let f = d.join("Mix.m3u8");
        let failed = |files: &mut Files, text: &str| {
            let lock = hold(&f, 1);
            assert!(matches!(files.save(f.clone(), text.into()), Some(Done::Failed(_))));
            drop(lock);
        };
        // Also one with a mark at its start, which a save leaves there.
        for (edit, next_fails, mark) in [(false, false, ""), (true, false, ""), (true, true, ""), (false, false, "\u{feff}"), (true, true, "\u{feff}")] {
            std::fs::write(&f, format!("{mark}/a.wav\n")).unwrap();
            let mut files = Files::default();
            let Done::Loaded(_, l) = files.load(d.clone(), 1) else { panic!("not loaded") };
            files.accept(l.seen);
            failed(&mut files, "/b.wav\n");
            std::fs::write(&f, format!("{mark}/b.wav\n")).unwrap(); // it was done
            if next_fails {
                failed(&mut files, "/c.wav\n");
            } else if edit {
                assert!(files.save(f.clone(), "/c.wav\n".into()).is_none());
            }
            assert!(files.retry(None).is_empty() && files.unsaved.is_empty());
            assert_eq!(std::fs::read_to_string(&f).unwrap(), format!("{mark}{}", if edit { "/c.wav\n" } else { "/b.wav\n" }));
            // Another's change is still another's.
            std::fs::write(&f, "/theirs.wav\n").unwrap();
            assert!(matches!(files.save(f.clone(), "/d.wav\n".into()), Some(Done::Exists(..))));
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A save that failed was forgotten, and the next look at the folder
    /// undid the edit.
    #[test]
    #[cfg(windows)]
    fn a_failed_save_is_kept_and_tried_again() {
        let d = tmp_dir("unsaved");
        let f = d.join("Impacts.m3u8");
        std::fs::write(&f, "F:\\a.wav\r\n").unwrap();
        let on_disk = || parse_m3u(&std::fs::read_to_string(&f).unwrap(), &d).len();
        let mut io = Io::start(Arc::new(|| ()));
        io.load(d.clone(), 1);
        let mut pls = taken(&io);
        let mut edit = |io: &Io, name: &str| {
            pls.lists[0].add([PathBuf::from(name)]);
            io.save(&pls.lists[0]);
            assert!(matches!(io.rx.recv_timeout(WAIT), Ok(Done::Failed(_))));
        };
        let lock = hold(&f, 1);
        edit(&io, "F:\\b.wav");
        io.load(d.clone(), 2); // the window gets the focus back
        assert_eq!(loaded(&io).pls.lists[0].paths.len(), 2, "the edit, not the file");
        assert_eq!(on_disk(), 1);
        drop(lock);
        let t = Instant::now();
        while on_disk() < 2 {
            assert!(t.elapsed() < WAIT, "never tried again");
            std::thread::sleep(Duration::from_millis(20));
        }
        // Closing gives it one more try.
        let lock = hold(&f, 1);
        edit(&io, "F:\\c.wav");
        drop(lock);
        io.finish(WAIT);
        assert_eq!(on_disk(), 3);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn closing_waits_for_queued_saves() {
        let d = tmp_dir("finish");
        let mut io = Io::start(Arc::new(|| ()));
        let lists: Vec<Playlist> = (0..50).map(|i| Playlist::new(d.join(format!("{i}.m3u8")), vec![d.join("a.wav"); 2000])).collect();
        lists.iter().for_each(|l| io.save(l));
        io.finish(WAIT);
        assert_eq!(Playlists::load(&d).unwrap().pls.lists.len(), 50);
        // A thread that's stuck doesn't hold the window open for ever.
        let (_stuck, rx) = crossbeam_channel::unbounded();
        let t = Instant::now();
        Io { tx: crossbeam_channel::unbounded().0, rx }.finish(Duration::from_millis(50));
        assert!(t.elapsed() < Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// An `.m3u` in the ANSI code page lost its accents to the first edit.
    #[test]
    #[cfg_attr(not(windows), ignore = "Windows paths")]
    fn an_ansi_playlist_stays_one_while_it_can() {
        let old = b"F:\\T\xfcr.wav\r\n";
        let (text, whole) = decode(old);
        assert!(whole);
        let more = format!("{text}F:\\new.wav\r\n");
        let bytes = encode(&more, old);
        assert!(std::str::from_utf8(&bytes).is_err(), "still ANSI");
        assert_eq!(bytes, [&old[..], b"F:\\new.wav\r\n"].concat());
        // A character it hasn't got, or bytes that would read as UTF-8.
        for name in ["キック.wav", "a\u{301}.wav"] {
            let more = format!("{text}{name}");
            assert_eq!(encode(&more, old), more.as_bytes(), "{name}");
        }
        for text in ["Ã¼.wav", "ü.wav"] {
            assert_eq!(decode(&encode(text, old)).0, text);
            assert_eq!(encode(text, "ä".as_bytes()), text.as_bytes(), "a UTF-8 file stays UTF-8");
        }
        let d = tmp_dir("ansi");
        let f = d.join("Old.m3u");
        std::fs::write(&f, old).unwrap();
        let mut l = Playlists::load(&d).unwrap().pls.lists.remove(0);
        l.add([PathBuf::from("F:\\new.wav")]);
        write_atomic(&f, &to_m3u(&l.paths)).unwrap();
        assert_eq!(Playlists::load(&d).unwrap().pls.lists, [l]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// PowerShell's `>` and Notepad's "Unicode" write these.
    #[test]
    #[cfg_attr(not(windows), ignore = "Windows paths")]
    fn utf16_playlists_are_read_and_saved() {
        let text = "#EXTM3U\r\nF:\\Tür キック.wav\r\n";
        let units = |two: fn(u16) -> [u8; 2]| "\u{feff}".chars().chain(text.chars()).collect::<String>().encode_utf16().flat_map(two).collect::<Vec<u8>>();
        for old in [units(u16::to_le_bytes), units(u16::to_be_bytes)] {
            assert_eq!(decode(&old), (text.to_string(), true));
            let saved = encode(text, &old);
            assert_eq!(parse_m3u(&decode(&saved).0, Path::new("/pl")), [PathBuf::from("F:\\Tür キック.wav")]);
            assert_eq!(encode(text, &saved), saved, "the mark stays");
        }
        // Cut short, or half a character: shown, never written over.
        let d = tmp_dir("utf16");
        let f = d.join("Odd.m3u8");
        let odd = [&units(u16::to_le_bytes)[..], b"\x00\xd8a\0"].concat();
        std::fs::write(&f, &odd).unwrap();
        let mut io = Io::start(Arc::new(|| ()));
        io.load(d.clone(), 1);
        let l = taken(&io).lists.remove(0);
        assert_eq!(l.paths[0], PathBuf::from("F:\\Tür キック.wav"));
        io.save(&l);
        assert!(matches!(io.rx.recv_timeout(WAIT), Ok(Done::Exists(..))));
        io.finish(WAIT);
        assert_eq!(std::fs::read(&f).unwrap(), odd);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// `Kicks .m3u8`: adding to it was a crash.
    #[test]
    fn a_name_with_a_space_at_the_end_is_found() {
        let d = tmp_dir("space");
        std::fs::write(d.join("Kicks .m3u8"), "/a.wav\n").unwrap();
        std::fs::write(d.join(" Vox.m3u8"), "/a.wav\n").unwrap();
        let mut pls = Playlists::load(&d).unwrap().pls;
        let names: Vec<String> = pls.lists.iter().map(|l| l.name.clone()).collect();
        assert_eq!(names, ["Kicks ", " Vox"]);
        for n in names.iter().map(String::as_str).chain(["kicks", "VOX"]) {
            assert_eq!(pls.get_or_create(n).paths.len(), 1, "{n:?}");
        }
        for n in ["Loops ", "Beds", "Zaps"] {
            assert_eq!(pls.get_or_create(n).name, n);
        }
        let sorted: Vec<&str> = pls.lists.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(sorted, ["Beds", "Kicks ", "Loops ", " Vox", "Zaps"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// `..` was left in the path, which then matched no indexed file.
    #[test]
    fn dots_in_relative_lines_are_resolved() {
        let base = Path::new(if cfg!(windows) { r"C:\music\lists" } else { "/music/lists" });
        let up = base.parent().unwrap();
        let text = "../sfx/kick.wav\n./a.wav\nsub/../b.wav\n../../../../c.wav\n";
        let want = [up.join("sfx").join("kick.wav"), base.join("a.wav"), base.join("b.wav"), up.ancestors().last().unwrap().join("c.wav")];
        // As text: comparing `Path`s skips a `.`, the index doesn't.
        let keys = |p: &[PathBuf]| p.iter().map(|p| key(p)).collect::<Vec<_>>();
        assert_eq!(keys(&parse_m3u(text, base)), keys(&want));
        if cfg!(windows) {
            let text = "..\\sfx\\kick.wav\nD:\\x\\..\\y.wav\n";
            assert_eq!(keys(&parse_m3u(text, base)), keys(&[up.join("sfx").join("kick.wav"), PathBuf::from("D:\\y.wav")]));
        }
    }

    /// A playlist changed by another hand since it was read (another
    /// program, or a sync on the phone) was written over by the next edit.
    #[test]
    fn a_file_changed_since_it_was_read_is_not_replaced() {
        let d = tmp_dir("changed");
        let f = d.join("Mix.m3u8");
        std::fs::write(&f, "/a.wav\n").unwrap();
        let mut files = Files::default();
        let look = |files: &mut Files| match files.load(d.clone(), 1) {
            Done::Loaded(_, l) => files.accept(l.seen),
            _ => panic!("not loaded"),
        };
        look(&mut files);
        // Our own saves, one after the other, and the same text written again
        // (a sync client's copy: another date, nothing new in it).
        for text in ["/a.wav\n/b.wav\n", "/a.wav\n/b.wav\n/c.wav\n"] {
            assert!(files.save(f.clone(), text.into()).is_none());
        }
        let same = std::fs::read(&f).unwrap();
        std::fs::write(&f, same).unwrap();
        assert!(files.save(f.clone(), "/b.wav\n".into()).is_none());
        // Changed: refused, and it stays as it is until it has been read.
        std::fs::write(&f, "/theirs.wav\n").unwrap();
        for _ in 0..2 {
            assert!(matches!(files.save(f.clone(), "/ours.wav\n".into()), Some(Done::Exists(_, "was changed meanwhile"))));
        }
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "/theirs.wav\n");
        look(&mut files);
        assert!(files.save(f.clone(), "/theirs.wav\n/ours.wav\n".into()).is_none());
        // Gone: written anew, as before.
        std::fs::remove_file(&f).unwrap();
        assert!(files.save(f.clone(), "/a.wav\n".into()).is_none());
        // A save that failed, and the file changed before it is tried again,
        // also when the folder was read in between.
        files.unsaved.push((f.clone(), "/late.wav\n".into()));
        std::fs::write(&f, "/theirs.wav\n").unwrap();
        look(&mut files);
        assert!(matches!(files.retry(None).as_slice(), [Done::Exists(..)]));
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "/theirs.wav\n");
        // A new one whose save failed, and another hand's file of its name
        // there since: a look at the folder doesn't make that one ours.
        let new = d.join("New.m3u8");
        files.unsaved.push((new.clone(), "/ours.wav\n".into()));
        std::fs::write(&new, "/theirs.wav\n").unwrap();
        look(&mut files);
        assert!(matches!(files.retry(None).as_slice(), [Done::Exists(..)]));
        assert_eq!(std::fs::read_to_string(&new).unwrap(), "/theirs.wav\n");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A sync that is writing playlists (on a phone) is waited for, and what
    /// it wrote is seen.
    #[test]
    fn a_save_waits_for_a_sync_and_sees_what_it_wrote() {
        let d = tmp_dir("waits");
        let f = d.join("Mix.m3u8");
        let mut files = Files::default();
        assert!(files.save(f.clone(), "/a.wav\n".into()).is_none());
        let sync = writing();
        let save = std::thread::spawn({
            let f = f.clone();
            move || files.save(f, "/ours.wav\n".into())
        });
        std::thread::sleep(Duration::from_millis(50));
        assert!(!save.is_finished());
        std::fs::write(&f, "/the PC's.wav\n").unwrap();
        drop(sync);
        assert!(matches!(save.join().unwrap(), Some(Done::Exists(..))));
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "/the PC's.wav\n");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The app adds to `Kicks`, which a sync has just called `kicks`, or makes
    /// one that has just come: the two files were one playlist to it, and one
    /// of them was never seen again.
    #[test]
    fn a_playlist_is_not_saved_beside_one_of_its_name() {
        let d = tmp_dir("beside");
        let apart = crate::sync::phone::tests::tells_case_apart(&d);
        let mut files = Files::default();
        let mut save = |name: &str| files.save(d.join(name), "/a.wav\n".into());
        std::fs::write(d.join("Kicks.m3u"), "/theirs.wav\n").unwrap();
        assert!(matches!(save("Kicks.m3u8"), Some(Done::Exists(..))) && matches!(save("kicks.m3u8"), Some(Done::Exists(..))));
        assert!(!d.join("Kicks.m3u8").exists());
        // Another name, and one of the program's own that was saved before.
        assert!(save("Kicks 2.m3u8").is_none() && save("Mix.m3u8").is_none() && save("Mix.m3u8").is_none());
        // Renamed since, by case alone. (One file, on a disk that ignores case.)
        std::fs::rename(d.join("Mix.m3u8"), d.join("mix.m3u8")).unwrap();
        assert_eq!(matches!(save("Mix.m3u8"), Some(Done::Exists(..))), apart);
        // Deleted since: back it comes, as ever.
        std::fs::remove_file(d.join("Kicks 2.m3u8")).unwrap();
        assert!(save("Kicks 2.m3u8").is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// It can't be read, and isn't a playlist that couldn't be: the app said
    /// so at every look.
    #[test]
    fn a_folder_called_like_a_playlist_is_none() {
        let d = tmp_dir("folder");
        std::fs::create_dir(d.join("Old.m3u8")).unwrap();
        std::fs::write(d.join("Mix.m3u8"), "/a.wav\n").unwrap();
        let l = Playlists::load(&d).unwrap();
        assert_eq!((l.pls.lists.len(), l.unread), (1, vec![]));
        // Nor does one keep a playlist of that name from being made.
        std::fs::create_dir(d.join("Kicks.m3u")).unwrap();
        assert!(Files::default().save(d.join("Kicks.m3u8"), "/a.wav\n".into()).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A read the UI dropped let its files be written over all the same.
    #[test]
    fn only_a_read_that_was_taken_in_lets_a_file_be_replaced() {
        let d = tmp_dir("accept");
        let f = d.join("Kicks.m3u8");
        std::fs::write(&f, "/a.wav\n/b.wav\n").unwrap();
        let mut files = Files::default();
        let seen = |files: &mut Files| match files.load(d.clone(), 1) {
            Done::Loaded(_, l) => l.seen,
            _ => panic!("not loaded"),
        };
        seen(&mut files); // dropped
        assert!(matches!(files.save(f.clone(), "/new.wav\n".into()), Some(Done::Exists(..))));
        assert!(std::fs::read_to_string(&f).unwrap().contains("b.wav"));
        let s = seen(&mut files);
        files.accept(s);
        assert!(files.save(f.clone(), "/a.wav\n".into()).is_none());
        // Written after the read, before it was taken in: still ours.
        let (s, late) = (seen(&mut files), d.join("late.m3u8"));
        assert!(files.save(late.clone(), "/a.wav\n".into()).is_none());
        files.accept(s);
        assert!(files.save(late, "/b.wav\n".into()).is_none());
        // Gone, and seen to be gone; then another program makes it anew.
        std::fs::remove_file(&f).unwrap();
        let s = seen(&mut files);
        files.accept(s);
        std::fs::write(&f, "/theirs.wav\n").unwrap();
        assert!(matches!(files.save(f.clone(), "/new.wav\n".into()), Some(Done::Exists(..))));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A known file that couldn't be read, with no copy of it in memory
    /// either (the folder was left and come back to), could be written over;
    /// and one that couldn't be made out lost that mark to a lock.
    #[test]
    #[cfg(windows)]
    fn a_file_nobody_holds_is_not_written_over_after_a_lock() {
        let d = tmp_dir("lost");
        let (f, odd) = (d.join("Kicks.m3u8"), d.join("Odd.m3u8"));
        std::fs::write(&f, "/a.wav\n/b.wav\n").unwrap();
        std::fs::write(&odd, b"\xff\xfeF\0\x00\xd8a\0").unwrap(); // UTF-16 with half a character
        let mut files = Files::default();
        let load = |files: &mut Files| match files.load(d.clone(), 1) {
            Done::Loaded(_, l) => l,
            _ => panic!("not loaded"),
        };
        let l = load(&mut files);
        files.accept(l.seen);
        assert!(matches!(files.save(odd.clone(), "/x.wav\n".into()), Some(Done::Exists(..))));
        // Both locked at the next read. The UI still shows Odd, not Kicks.
        let locks = (hold(&f, 0), hold(&odd, 0));
        let Loaded { mut pls, unread, mut seen } = load(&mut files);
        let shown = Playlists { dir: d.clone(), lists: vec![Playlist::new(odd.clone(), vec![])] };
        let lost = pls.keep(&shown, unread);
        assert_eq!(lost, std::slice::from_ref(&f));
        seen.forget(&lost);
        files.accept(seen);
        drop(locks);
        assert!(matches!(files.save(f.clone(), "/new.wav\n".into()), Some(Done::Exists(..))), "Kicks");
        assert!(matches!(files.save(odd.clone(), "/new.wav\n".into()), Some(Done::Exists(..))), "Odd");
        assert!(std::fs::read_to_string(&f).unwrap().contains("b.wav"));
        // A folder that went away: nothing in it is ours when it's back.
        files.accept(Seen::nothing(d.clone()));
        assert!(matches!(files.save(f.clone(), "/new.wav\n".into()), Some(Done::Exists(..))));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Where it can't be told whether a file is there, a new playlist was
    /// dropped as "already there".
    #[test]
    #[cfg(windows)]
    fn a_new_playlist_is_kept_if_its_drive_gives_errors() {
        let d = tmp_dir("errors");
        let bad = d.join("a<b.m3u8"); // no such name can be: an error, not a no
        assert!(bad.try_exists().is_err());
        let mut files = Files::default();
        assert!(matches!(files.save(bad.clone(), "x".into()), Some(Done::Failed(_))));
        assert!(files.retry(None).is_empty());
        assert_eq!(files.unsaved, [(bad, "x".to_string())]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_load_waits_for_its_own_folders_saves_only() {
        let (a, b) = (tmp_dir("own"), tmp_dir("others"));
        let mut files = Files { unsaved: vec![(b.join("b.m3u8"), "b".into()), (a.join("a.m3u8"), "a".into())], ..Default::default() };
        assert!(files.retry(Some(&a)).is_empty());
        assert!(a.join("a.m3u8").exists() && !b.join("b.m3u8").exists());
        assert_eq!(files.unsaved.len(), 1);
        assert!(files.retry(None).is_empty());
        assert!(b.join("b.m3u8").exists() && files.unsaved.is_empty());
        for d in [a, b] {
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    /// The Japanese code page puts `・` for a byte that means nothing.
    #[test]
    #[cfg(windows)]
    fn bytes_no_code_page_has_are_noticed() {
        assert_eq!(ansi::decode_from(932, b"\x83L.wav"), ("キ.wav".into(), true));
        let (text, whole) = ansi::decode_from(932, b"a\x81\xff.wav");
        assert!(!whole, "{text}");
        assert!(text.starts_with('a') && text.ends_with(".wav"));
        assert_eq!(ansi::decode_from(1252, b"T\xfcr"), ("Tür".into(), true));
    }

    #[test]
    fn a_block_moves_and_comes_back() {
        let p = |s: &str| s.chars().map(|c| PathBuf::from(format!("/m/{c}.wav"))).collect::<Vec<_>>();
        let list = |s: &str| Playlist { name: "t".into(), file: PathBuf::new(), paths: p(s) };
        for (from, what, beside, after, want) in [
            ("abcdef", "b", "d", true, "acdbef"),
            ("abcdef", "e", "a", false, "eabcdf"),
            ("abcdef", "eb", "f", true, "acdfbe"),
            ("abcdef", "acf", "d", false, "bacfde"),
            ("abcdef", "ab", "b", true, "abcdef"),
            ("abcdef", "a", "z", true, "abcdef"),
            ("abcabd", "a", "d", true, "bcbdaa"),
        ] {
            let mut l = list(from);
            let was = l.move_beside(&p(what), &p(beside)[0], after);
            assert_eq!(l.paths, p(want), "{what} beside {beside} of {from}");
            assert_eq!(was.is_empty(), from == want);
            l.move_back(was);
            assert_eq!(l.paths, p(from), "{what} back into {from}");
        }
        // One taken out since stays out.
        let mut l = list("abcdef");
        let was = l.move_beside(&p("bc"), &p("f")[0], true);
        l.remove_all(&p("c"));
        l.move_back(was);
        assert_eq!(l.paths, p("abdef"));
        // A copy another program added since is still there.
        let mut l = list("abc");
        let was = l.move_beside(&p("a"), &p("c")[0], true);
        l.paths.extend(p("a"));
        l.move_back(was);
        assert_eq!(l.paths, p("abca"));
    }
}

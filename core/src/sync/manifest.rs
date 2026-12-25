//! What the PC offers a phone: every file of the ticked playlists once, and
//! the playlists as lists of those files. JSON, read by `phone::Sync::plan`.

use super::{fnv64, secs};
use crate::export::Tree;
use crate::playlist::{Playlist, key};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

/// The format's version. A phone refuses one it doesn't know.
pub const VERSION: u32 = 1;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub v: u32,
    /// The PC's name, for the phone's screen.
    pub name: String,
    /// This copy of Totems, so that a phone knows its PC again under another
    /// name or address.
    pub id: String,
    pub files: Vec<File>,
    pub playlists: Vec<List>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct File {
    /// From `rel` alone, so the same in every manifest that has the file.
    pub id: String,
    /// Where it goes in the phone's tree: `F/Samples/Kicks/a.wav`.
    pub rel: String,
    #[serde(default)]
    pub size: u64,
    /// Whole seconds since 1970, UTC.
    #[serde(default)]
    pub mtime: i64,
    /// A ticked playlist names it, but the PC can't read it now (a drive that
    /// is unplugged, a NAS that is off). The phone keeps the copy it has:
    /// without this an unplugged drive would empty the phone.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub missing: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct List {
    pub name: String,
    /// File ids, in the playlist's order; a file named twice is here twice.
    pub files: Vec<String>,
}

impl Manifest {
    pub fn parse(json: &[u8]) -> Result<Manifest, String> {
        let m: Manifest = serde_json::from_slice(json).map_err(|e| format!("The PC's list can't be read: {e}"))?;
        if m.v != VERSION {
            return Err(format!("The PC's Totems is version {} of sync, this is {VERSION}", m.v));
        }
        Ok(m)
    }
}

/// One playlist on offer: its name, and for each file where it goes in the
/// tree and where it is on this machine.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Served {
    pub name: String,
    pub files: Vec<(String, PathBuf)>,
}

/// The playlists as the tree `export` writes, and how many of their files
/// have no place in it (not a full Windows path). No file is looked at.
pub fn serve<'a>(lists: impl IntoIterator<Item = &'a Playlist>) -> (Vec<Served>, usize) {
    let mut tree = Tree::default();
    // A file under any spelling → its place.
    let mut seen: HashMap<String, Option<String>> = HashMap::new();
    let served = lists
        .into_iter()
        .map(|list| {
            let place = |path: &PathBuf| {
                let rel = seen.entry(key(path)).or_insert_with(|| tree.place(&path.to_string_lossy()).map(|p| p.join("/")));
                Some((rel.clone()?, path.clone()))
            };
            Served { name: list.name.clone(), files: list.paths.iter().filter_map(place).collect() }
        })
        .collect();
    (served, seen.values().filter(|rel| rel.is_none()).count())
}

/// A manifest, ready to send.
#[derive(Debug, Default)]
pub struct Built {
    pub manifest: Manifest,
    pub json: Vec<u8>,
    /// Changes when anything in the manifest does.
    pub etag: String,
    /// A file's id → the file on this machine. Only files that are there.
    pub src: HashMap<String, PathBuf>,
    /// The files that are there, and their size.
    pub files: u64,
    pub bytes: u64,
    /// Files that aren't there. The server adds the ones with no place.
    pub missing: u64,
}

/// Look at every file on offer (one stat each).
pub fn build(served: &[Served], name: &str, id: &str) -> Built {
    let mut out = Built { manifest: Manifest { v: VERSION, name: name.into(), id: id.into(), ..Default::default() }, ..Default::default() };
    let mut by_rel: HashMap<&str, usize> = HashMap::new();
    let mut ids: HashSet<String> = HashSet::new();
    for list in served {
        let mut files = Vec::with_capacity(list.files.len());
        for (rel, src) in &list.files {
            let i = *by_rel.entry(rel.as_str()).or_insert_with(|| {
                // Two names with one hash: next to never, and then the later one moves on.
                let (mut id, mut salt) = (format!("{:016x}", fnv64(rel.as_bytes())), 0u32);
                while !ids.insert(id.clone()) {
                    salt += 1;
                    id = format!("{:016x}", fnv64(format!("{rel}\0{salt}").as_bytes()));
                }
                let mut file = File { id, rel: rel.clone(), ..Default::default() };
                match std::fs::metadata(src).ok().filter(|m| m.is_file()) {
                    Some(meta) => {
                        (file.size, file.mtime) = (meta.len(), meta.modified().map(secs).unwrap_or(0));
                        (out.files, out.bytes) = (out.files + 1, out.bytes + meta.len());
                        out.src.insert(file.id.clone(), src.clone());
                    }
                    None => (file.missing, out.missing) = (true, out.missing + 1),
                }
                out.manifest.files.push(file);
                out.manifest.files.len() - 1
            });
            files.push(out.manifest.files[i].id.clone());
        }
        out.manifest.playlists.push(List { name: list.name.clone(), files });
    }
    out.json = serde_json::to_vec(&out.manifest).unwrap_or_default();
    out.etag = format!("\"m{:016x}\"", fnv64(&out.json));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(name: &str, paths: &[&str]) -> Playlist {
        Playlist { name: name.into(), file: PathBuf::new(), paths: paths.iter().map(PathBuf::from).collect() }
    }

    #[test]
    fn playlists_are_placed_as_the_export_places_them() {
        let lists = [list("Mix", &[r"F:\Samples\Kicks\a.wav", r"f:\samples\KICKS\A.WAV", "not a path.wav", r"\\nas\sfx\b.wav"]), list("Two", &[r"F:\samples\kicks\c.wav"])];
        let (served, no_place) = serve(&lists);
        assert_eq!(no_place, 1);
        let rels = |i: usize| served[i].files.iter().map(|(rel, _)| rel.as_str()).collect::<Vec<_>>();
        assert_eq!(rels(0), ["F/Samples/Kicks/a.wav", "F/Samples/Kicks/a.wav", "UNC/nas/sfx/b.wav"], "one file under two spellings is one place");
        assert_eq!(rels(1), ["F/Samples/Kicks/c.wav"], "a folder keeps its first spelling");
        // The same places as an export's: one walker for both.
        let mut tree = Tree::default();
        assert_eq!(tree.place(r"F:\Samples\Kicks\a.wav").unwrap().join("/"), rels(0)[0]);
    }

    #[test]
    fn a_manifest_lists_each_file_once_and_marks_what_is_not_there() {
        crate::indexer::sweep_test_temp();
        let dir = std::env::temp_dir().join(format!("totems-sync-manifest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.wav"), [1; 10]).unwrap();
        std::fs::write(dir.join("b.wav"), [2; 20]).unwrap();
        let file = |rel: &str, name: &str| (rel.to_string(), dir.join(name));
        let served = [
            Served { name: "Mix".into(), files: vec![file("F/x/a.wav", "a.wav"), file("F/x/gone.wav", "gone.wav"), file("F/x/a.wav", "a.wav")] },
            Served { name: "Two".into(), files: vec![file("F/x/b.wav", "b.wav"), file("F/x/a.wav", "a.wav")] },
        ];
        let b = build(&served, "STUDIO-PC", "abc");
        assert_eq!((b.files, b.bytes, b.missing, b.src.len()), (2, 30, 1, 2));
        let m = Manifest::parse(&b.json).unwrap();
        assert_eq!(m, b.manifest);
        assert_eq!(m.files.iter().map(|f| (f.rel.as_str(), f.size, f.missing)).collect::<Vec<_>>(), [("F/x/a.wav", 10, false), ("F/x/gone.wav", 0, true), ("F/x/b.wav", 20, false)]);
        assert_eq!(m.playlists[0].files, [m.files[0].id.clone(), m.files[1].id.clone(), m.files[0].id.clone()]);
        assert_eq!(m.files[0].id, format!("{:016x}", fnv64(b"F/x/a.wav")), "an id comes from the place alone");
        assert!(m.files[0].mtime > 1_700_000_000);

        // The same offer is the same manifest; a changed file is another.
        assert_eq!(build(&served, "STUDIO-PC", "abc").etag, b.etag);
        std::fs::write(dir.join("a.wav"), [1; 11]).unwrap();
        assert_ne!(build(&served, "STUDIO-PC", "abc").etag, b.etag);

        // What the phone must be able to read whatever the PC's version writes.
        assert!(Manifest::parse(br#"{"v":2,"name":"","id":"","files":[],"playlists":[]}"#).unwrap_err().contains("version 2"));
        let bare = Manifest::parse(br#"{"v":1,"name":"n","id":"i","files":[{"id":"1","rel":"F/a.wav","missing":true}],"playlists":[],"later":7}"#).unwrap();
        assert!(bare.files[0].missing && bare.files[0].size == 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

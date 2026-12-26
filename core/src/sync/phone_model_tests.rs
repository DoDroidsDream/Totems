//! A PC and a phone that change at random, synced over and over, with the
//! phone edited at any moment of a sync. What a sync did to the phone's
//! playlists is held against what was done on the phone and what the screen
//! said before the sync ran. `SYNC_MODEL_SEEDS=20000` tries more of them.

use super::manifest::{File, List, Manifest, VERSION};
use super::phone::Sync;
use super::phone::tests::{Phone, tells_case_apart};
use crate::export::PLAYLISTS;
use crate::index::lower;
use crate::playlist::{name_key, parse_m3u, to_m3u_relative};
use rayon::prelude::*;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

const FILES: usize = 6;
/// Playlists' names. The last two are one playlist to the app.
const NAMES: [&str; 5] = ["Mix", "Two", "Own", "kicks", "Kicks"];

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % n
    }

    fn pick<T: Clone>(&mut self, of: &[T]) -> Option<T> {
        (!of.is_empty()).then(|| of[self.below(of.len())].clone())
    }
}

/// Its files are `0` to `5`; the first three are in a folder that it spells
/// another way now and then.
struct Pc {
    /// The phone's disk tells case apart. (On one that doesn't, a folder
    /// keeps its first spelling, and what the app writes and what sync wrote
    /// down name one file in two ways.)
    apart: bool,
    folder: &'static str,
    /// Bumped when a file is saved anew: its size changes.
    version: [usize; FILES],
    /// On a drive that is unplugged.
    missing: Option<usize>,
    lists: BTreeMap<&'static str, Vec<usize>>,
}

impl Pc {
    fn rel(&self, n: usize) -> String {
        if n < 3 { format!("F/{}/{n}.wav", self.folder) } else { format!("F/{n}.wav") }
    }

    fn bytes(&self, n: usize) -> Vec<u8> {
        vec![n as u8; 10 + 100 * n + self.version[n]]
    }

    fn change(&mut self, rng: &mut Rng) {
        let name = NAMES[rng.below(NAMES.len())];
        let some = |rng: &mut Rng| (0..rng.below(5)).map(|_| rng.below(FILES)).collect::<Vec<_>>();
        match rng.below(11) {
            0 => self.folder = if self.folder == "Kicks" { "kicks" } else { "Kicks" },
            1 => self.version[rng.below(FILES)] += 1,
            2 => self.missing = (rng.below(2) == 0).then(|| rng.below(FILES)),
            // Ticked or un-ticked. (Of `kicks` and `Kicks` the PC has one: the app sees to it.)
            3 | 4 if self.lists.remove(name).is_none() => {
                self.lists.retain(|l, _| name_key(l) != name_key(name));
                self.lists.insert(name, some(rng));
            }
            3 | 4 => {}
            // A playlist renamed, but for its case.
            10 => {
                let (old, new) = if self.lists.contains_key("kicks") { ("kicks", "Kicks") } else { ("Kicks", "kicks") };
                if let Some(list) = self.lists.remove(old) {
                    self.lists.insert(new, list);
                }
            }
            n => {
                let Some(list) = self.lists.get_mut(name) else { return };
                match n {
                    5 | 6 => list.push(rng.below(FILES)),
                    7 => _ = list.pop(),
                    8 => list.reverse(),
                    _ => *list = some(rng),
                }
            }
        }
    }

    fn manifest(&self) -> Manifest {
        let mut listed: Vec<usize> = self.lists.values().flatten().copied().collect();
        listed.sort_unstable();
        listed.dedup();
        let id = |n: usize| self.rel(n).replace('/', "-");
        let file = |n: usize| File { id: id(n), rel: self.rel(n), size: self.bytes(n).len() as u64, mtime: 1_700_000_000, missing: self.missing == Some(n) };
        let playlists = self.lists.iter().map(|(name, l)| List { name: name.to_string(), files: l.iter().map(|&n| id(n)).collect() }).collect();
        Manifest { v: VERSION, name: "PC".into(), id: "pc".into(), files: listed.into_iter().map(file).collect(), playlists }
    }
}

/// The names of the playlists on the phone, hidden ones too.
fn names(phone: &Phone) -> Vec<String> {
    let files = std::fs::read_dir(phone.root.join(PLAYLISTS)).into_iter().flatten().flatten();
    let mut names: Vec<String> = files.map(|f| f.file_name().into_string().unwrap().strip_suffix(".m3u8").expect("only playlists there").to_string()).collect();
    names.sort();
    names
}

/// Those the app shows: of `Kicks` and `kicks` the first.
fn shown(phone: &Phone) -> Vec<String> {
    let mut keys = BTreeSet::new();
    names(phone).into_iter().filter(|name| keys.insert(name_key(name))).collect()
}

fn paths(phone: &Phone, name: &str) -> Option<Vec<PathBuf>> {
    let dir = phone.root.join(PLAYLISTS);
    Some(parse_m3u(&std::fs::read_to_string(dir.join(format!("{name}.m3u8"))).ok()?, &dir))
}

/// The files a playlist on the phone names, each by its own name: the same
/// however its folder is spelled.
fn says(phone: &Phone, name: &str) -> Option<Vec<String>> {
    Some(paths(phone, name)?.iter().map(|p| p.file_stem().unwrap().to_string_lossy().into_owned()).collect())
}

/// Every sound on the phone: the synced ones, and the phone's own.
fn sounds(phone: &Phone) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let walk = |top: &str| walkdir(&phone.root.join(top));
    (walk("F"), walk("Mine"))
}

fn walkdir(dir: &PathBuf) -> Vec<PathBuf> {
    let mut all = Vec::new();
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = f.path();
        if path.is_dir() { all.extend(walkdir(&path)) } else { all.push(path) }
    }
    all.sort();
    all
}

/// A line taken out of a playlist (by its `name_key`): where it was, and the
/// place it named.
type Undo = Option<(String, usize, PathBuf)>;

/// One thing done to a playlist on the phone, by the app, or in the Files
/// app: a file put in beside what is there, or one deleted.
fn edit(phone: &Phone, rng: &mut Rng, undo: &mut Undo) {
    let dir = phone.root.join(PLAYLISTS);
    let (synced, mine) = sounds(phone);
    let any = |rng: &mut Rng| if rng.below(3) == 0 { rng.pick(&mine) } else { rng.pick(&synced) };
    let lists = shown(phone);
    let new = NAMES[rng.below(NAMES.len())];
    if lists.is_empty() || rng.below(5) == 0 {
        // The app adds to the one there is, however that one is spelled.
        let by_hand = rng.below(3) == 0 && !names(phone).iter().any(|l| l == new);
        if by_hand || !lists.iter().any(|l| name_key(l) == name_key(new)) {
            let files: Vec<PathBuf> = (0..rng.below(4)).filter_map(|_| any(rng)).collect();
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("{new}.m3u8")), to_m3u_relative(&files, &dir)).unwrap();
        }
        return;
    }
    let undone = undo.take_if(|_| rng.below(2) == 0).and_then(|(key, at, path)| Some((lists.iter().find(|l| name_key(l) == key)?, at, path)));
    let name = undone.as_ref().map_or_else(|| rng.pick(&lists).unwrap(), |(name, ..)| name.to_string());
    let file = dir.join(format!("{name}.m3u8"));
    let mut files = paths(phone, &name).unwrap();
    match rng.below(12) {
        // The place may be spelled another way by now.
        _ if let Some((_, at, path)) = undone => files.insert(at.min(files.len()), path),
        0..=3 => files.extend(any(rng)),
        4..=7 if !files.is_empty() => {
            let at = rng.below(files.len());
            *undo = Some((name_key(&name), at, files.remove(at)));
        }
        8..=10 => files.reverse(),
        _ => return std::fs::remove_file(file).unwrap(),
    }
    std::fs::write(file, to_m3u_relative(&files, &dir)).unwrap();
}

fn n(of: &[String], file: &str) -> usize {
    of.iter().filter(|f| *f == file).count()
}

fn sorted(of: &[String]) -> Vec<String> {
    let mut of = of.to_vec();
    of.sort();
    of
}

/// Whether making a playlist hold `want` undoes what was done to it on the
/// phone. `base`: the PC's list at the last sync (None: sync didn't write it).
fn undoes(ours: &[String], want: &[String], base: Option<&Vec<String>>) -> bool {
    let Some(base) = base else { return sorted(ours) != sorted(want) };
    let put_in = ours.iter().any(|f| n(ours, f) > n(want, f) && n(ours, f) > n(base, f));
    let taken_out = want.iter().any(|f| n(want, f) > n(ours, f) && n(base, f) > n(ours, f));
    put_in || taken_out
}

/// The PC's lists at the last sync of the playlists sync wrote, by
/// `name_key`, each with the name it had then.
type Base = BTreeMap<String, (String, Vec<String>)>;

/// One sync, and every rule it has to keep. `quiet`: nothing is touched on
/// the phone meanwhile, and it isn't stopped.
fn sync(phone: &Phone, pc: &Pc, base: &mut Base, rng: &mut Rng, undo: &mut Undo, quiet: bool) {
    let json = serde_json::to_vec(&pc.manifest()).unwrap();
    let mut sync = Sync::plan(&json, &phone.root, &phone.kept).unwrap();
    let todo = sync.todo.clone();
    // One that was deleted here, and that the PC doesn't offer, is forgotten.
    let offers: BTreeSet<String> = pc.lists.keys().map(|name| name_key(name)).collect();
    base.retain(|key, (name, _)| offers.contains(key) || says(phone, name).is_some());
    // Nobody is told of a change they didn't make. (Of two that are one to
    // the app, one goes.)
    for name in &todo.replaced {
        let files: Vec<String> = names(phone).into_iter().filter(|l| name_key(l) == name_key(name)).collect();
        if let ([one], Some((_, base))) = (&files[..], base.get(&name_key(name))) {
            assert_ne!(sorted(&says(phone, one).unwrap()), sorted(base), "{name} is as the PC left it but for its order");
        }
    }
    for name in &todo.dropped_changed {
        assert_ne!(says(phone, name).as_ref(), base.get(&name_key(name)).map(|(_, l)| l), "{name} is as sync left it");
    }

    let mut late = |rng: &mut Rng| {
        if !quiet && rng.below(2) == 0 {
            edit(phone, rng, undo);
        }
    };
    late(rng);
    sync.clear();
    late(rng);
    let stop = if quiet { usize::MAX } else { rng.below(8) };
    for f in todo.fetch.iter().take(stop) {
        let file = (0..FILES).find(|&n| pc.rel(n) == f.rel).unwrap();
        let tmp = phone.dir.join("tmp").join("f");
        std::fs::write(&tmp, pc.bytes(file)).unwrap();
        sync.place(&f.id, &tmp).unwrap();
        late(rng);
    }
    let was: BTreeMap<String, Vec<String>> = names(phone).into_iter().map(|name| (name.clone(), says(phone, &name).unwrap())).collect();
    let done = sync.finish();
    assert_eq!(done.error, None);

    let (synced, mine) = sounds(phone);
    assert_eq!(mine.len(), 2, "the phone's own sounds are left alone");
    let here = |n: usize| synced.iter().any(|p| p.file_stem().unwrap().to_string_lossy() == n.to_string());
    let lists = names(phone);
    for (&name, l) in &pc.lists {
        let key = name_key(name);
        let want: Vec<String> = l.iter().filter(|&&n| here(n)).map(usize::to_string).collect();
        // What the phone had of it, the one the app shows first.
        let same: Vec<&String> = was.keys().filter(|l| name_key(l) == key).collect();
        let ours = same.first().map(|l| &was[*l]);
        let known = base.get(&key).map(|(_, l)| l);
        // Changed there, or deleted.
        let undone = same.len() > 1 || ours.map_or(known.is_some(), |ours| undoes(ours, &want, known));
        let left: Vec<&String> = lists.iter().filter(|l| name_key(l) == key).collect();
        if undone && !todo.replaced.iter().any(|r| r == name) {
            assert_eq!(left, same, "{name} waits");
            for l in same {
                assert_eq!(says(phone, l).as_ref(), Some(&was[l]), "{l}: undone, and the screen never said so");
            }
            continue;
        }
        assert_eq!(left, [name], "one file, spelled as the PC does");
        let now = says(phone, name).unwrap();
        match ours {
            // In the phone's order, unless it was as the PC left it.
            Some(ours) if known != Some(ours) => assert_eq!(sorted(&now), sorted(&want), "{name}"),
            _ => assert_eq!(now, want, "{name}"),
        }
        base.insert(key, (name.to_string(), want));
    }
    for (name, ours) in was.iter().filter(|(name, _)| !offers.contains(&name_key(name))) {
        let now = says(phone, name);
        match base.get(&name_key(name)) {
            // The PC doesn't offer it any more.
            Some((left_as, left)) if left_as == name || !pc.apart => {
                if ours == left || todo.dropped_changed.contains(left_as) {
                    assert_eq!(now, None, "{name} goes");
                } else {
                    assert_eq!(now.as_ref(), Some(ours), "{name}: undone, and the screen never said so");
                }
            }
            _ => assert_eq!(now.as_ref(), Some(ours), "{name} is the phone's own"),
        }
    }
    base.retain(|key, (name, _)| offers.contains(key) || says(phone, name).is_some());
    if quiet {
        // Every file the PC lists is here, as the PC has it, and no other.
        let want: Vec<PathBuf> = pc.manifest().files.iter().filter(|f| !f.missing || phone.has(&f.rel)).map(|f| f.rel.split('/').fold(phone.root.clone(), |p, part| p.join(part))).collect();
        let places = |of: &[PathBuf]| -> BTreeSet<String> { of.iter().map(|p| p.to_string_lossy()).map(|p| if pc.apart { p.into_owned() } else { lower(&p) }).collect() };
        assert_eq!((synced.len(), places(&synced)), (want.len(), places(&want)));
        let again = Sync::plan(&json, &phone.root, &phone.kept).unwrap().todo;
        assert!(again.nothing(), "a second sync finds something to do: {again:?}");
    }
}

fn run(seed: usize, apart: bool) {
    let mut rng = Rng((seed as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15));
    let phone = Phone::new(&format!("model-{apart}-{seed}"));
    if apart {
        // The folders made in it are as it is.
        assert!(tells_case_apart(&phone.root));
        std::fs::create_dir(phone.root.join("F")).unwrap();
        assert!(tells_case_apart(&phone.root.join("F")));
    }
    for x in ["x", "y"] {
        phone.copy_in(&format!("Mine/{x}.wav"), x.as_bytes(), 1_700_000_000);
    }
    let mut pc = Pc { apart, folder: "Kicks", version: [0; FILES], missing: None, lists: BTreeMap::from([("Mix", vec![0, 1, 3])]) };
    let (mut base, mut undo) = (Base::new(), None);
    for _ in 0..10 {
        for _ in 0..rng.below(4) {
            pc.change(&mut rng);
        }
        for _ in 0..rng.below(3) {
            edit(&phone, &mut rng, &mut undo);
        }
        // A synced sound deleted by hand.
        if let Some(gone) = rng.pick(&sounds(&phone).0).filter(|_| rng.below(6) == 0) {
            std::fs::remove_file(gone).unwrap();
        }
        let quiet = rng.below(2) == 0;
        sync(&phone, &pc, &mut base, &mut rng, &mut undo, quiet);
    }
    // Un-ticked, all of it: nothing of the PC's stays.
    pc.lists.clear();
    sync(&phone, &pc, &mut base, &mut rng, &mut undo, true);
    assert!(sounds(&phone).0.is_empty() && base.is_empty());
}

#[test]
fn a_sync_undoes_nothing_the_screen_has_not_named() {
    let seeds = std::env::var("SYNC_MODEL_SEEDS").ok().and_then(|n| n.parse().ok()).unwrap_or(24);
    // Whether this machine can make a folder that tells `a` from `A`, as an iPhone's disk does.
    let probe = Phone::new("model-probe");
    let apart = tells_case_apart(&probe.root);
    (0..seeds).into_par_iter().for_each(|seed| {
        run(seed, false);
        if apart {
            run(seed, true);
        }
    });
}

//! The indexer and search against odd folders, playlists and queries (from the
//! 2026-12-24 bug hunt).
use super::*;
use crate::query::{Options, Query, SortKey, search, search_in};
use crate::index::RawEntry;
use crate::playlist::Playlists;

fn tmpdir(tag: &str) -> PathBuf {
    let d = crate::indexer::real_temp().join(format!("totems-hunt-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}
fn put(p: &Path) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, b"x").unwrap();
}
fn junction(link: &Path, target: &Path) {
    let ok = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(link).arg(target).output().is_ok_and(|o| o.status.success());
    assert!(ok, "mklink /J failed");
}
fn names(ix: &Index) -> Vec<String> {
    let mut v: Vec<String> = (0..ix.len()).map(|i| ix.name(i).to_string()).collect();
    v.sort();
    v
}
/// Wait up to 5 s for `pred`; the names in the index at the end.
fn settle(me: &Indexer, pred: impl Fn(&Index) -> bool) -> Vec<String> {
    for _ in 0..200 {
        if !me.scanning.load(SeqCst) && me.index().is_some_and(|ix| pred(&ix)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    me.index().map(|ix| names(&ix)).unwrap_or_default()
}
fn full(sc: &Scope) -> Index {
    let mut s = ScanSink::default();
    for r in &sc.on {
        s.skip = nested_in(r, &sc.listed());
        s.scan(r, &mut |_| true);
    }
    Index::build(s.dirs, s.entries)
}

/// A junction, or a folder under a skipped name, added inside a root was
/// taken for indexed already: nothing was scanned until the next start.
#[test]
#[cfg_attr(not(windows), ignore = "makes a junction")]
fn an_added_folder_the_outer_walk_misses_is_scanned() {
    let b = tmpdir("addjunction");
    let (lib, real) = (b.join("lib"), b.join("real"));
    put(&lib.join("keep.wav"));
    put(&lib.join("Installer").join("skipnamed.wav"));
    put(&real.join("linked.wav"));
    let link = lib.join("link");
    junction(&link, &real);
    let me = Indexer::start(vec![lib.clone()], Vec::new(), Arc::new(|| {}));
    assert_eq!(settle(&me, |ix| ix.len() == 1), ["keep.wav"]);
    // File > Folders > Add: both folders.
    me.set_roots(vec![lib.clone(), link.clone(), lib.join("Installer")], Vec::new());
    let got = settle(&me, |ix| ix.len() == 3);
    // What Rescan makes of the same folders:
    me.rescan();
    let rescanned = settle(&me, |ix| ix.len() == 3);
    let _ = std::fs::remove_dir(&link);
    let _ = std::fs::remove_dir_all(&b);
    assert_eq!(rescanned, ["keep.wav", "linked.wav", "skipnamed.wav"]);
    assert_eq!(got, rescanned, "added folders weren't scanned");
}

/// Taken off the list again, such a folder kept its files in the index.
#[test]
#[cfg_attr(not(windows), ignore = "makes a junction")]
fn a_removed_folder_the_outer_walk_misses_leaves_the_index() {
    let b = tmpdir("remjunction");
    let (lib, real) = (b.join("lib"), b.join("real"));
    put(&lib.join("keep.wav"));
    put(&lib.join("Installer").join("skipnamed.wav"));
    put(&real.join("linked.wav"));
    let link = lib.join("link");
    junction(&link, &real);
    let me = Indexer::start(vec![lib.clone(), link.clone(), lib.join("Installer")], Vec::new(), Arc::new(|| {}));
    assert_eq!(settle(&me, |ix| ix.len() == 3).len(), 3);
    me.set_roots(vec![lib.clone()], Vec::new());
    let got = settle(&me, |ix| ix.len() == 1);
    let _ = std::fs::remove_dir(&link);
    let _ = std::fs::remove_dir_all(&b);
    assert_eq!(got, ["keep.wav"], "files of the removed folders are still found");
}

/// Random changes of the folder lists: what stays and what is walked make
/// up the new scope, each folder once.
#[test]
fn folder_steps_match_a_model() {
    let mut dirs = vec!["/r".to_string()];
    for lvl in 0..3 {
        for d in dirs.clone().iter().filter(|d| d.matches('/').count() == lvl + 1) {
            for n in ["a", "b"] {
                dirs.push(format!("{d}/{n}"));
            }
        }
    }
    let mut x = 0x2545F4914F6CDD1Du64;
    let mut rnd = |n: usize| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; (x >> 20) as usize % n };
    for round in 0..3_000 {
        let mut pick = || {
            let (mut on, mut off) = (Vec::new(), Vec::new());
            for _ in 0..rnd(6) {
                let d = PathBuf::from(&dirs[rnd(dirs.len())]);
                if on.contains(&d) || off.contains(&d) { continue; }
                if rnd(2) == 0 { on.push(d) } else { off.push(d) }
            }
            Scope::new(&on, &off)
        };
        let (old, want) = (pick(), pick());
        let (mid, trees) = old.toward(&want);
        for d in &dirs {
            let walked = trees.iter().filter(|t| {
                let t = lower_key(t);
                under(d, &t) && !want.listed().iter().any(|l| { let l = lower_key(l); l != t && under(&l, &t) && under(d, &l) })
            }).count();
            let ok = (!mid.covers(d) || old.covers(d)) && (mid.covers(d) as usize + walked == want.covers(d) as usize);
            assert!(ok, "round {round} {d}: old {:?} want {:?} mid {:?} trees {trees:?}", old.keys, want.keys, mid.keys);
        }
    }
}

/// Quick on/off toggling and rescans while files change: what's left at the
/// end is what a scan finds.
#[test]
#[cfg_attr(target_os = "macos", ignore = "the watcher has gaps there: see `rewatch`")]
fn a_storm_of_folder_changes_ends_right() {
    let b = tmpdir("storm");
    let lib = b.join("lib");
    for d in 0..40 { for f in 0..25 { put(&lib.join(format!("d{d}")).join(format!("{f}.wav"))); } }
    let subs: Vec<PathBuf> = (0..6).map(|i| lib.join(format!("d{i}"))).collect();
    let mut x = 0xA3C59AC2B7F0D1E3u64;
    let mut rnd = |n: usize| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; (x >> 20) as usize % n };
    let me = Indexer::start(vec![lib.clone()], Vec::new(), Arc::new(|| {}));
    for round in 0..12 {
        let mut last = (vec![], vec![]);
        for k in 0..12 {
            let (mut on, mut off) = (vec![], vec![]);
            if rnd(4) > 0 { on.push(lib.clone()) } else { off.push(lib.clone()) }
            for s in &subs { match rnd(3) { 0 => on.push(s.clone()), 1 => off.push(s.clone()), _ => {} } }
            me.set_roots(on.clone(), off.clone());
            last = (on, off);
            if rnd(5) == 0 { me.rescan(); }
            if rnd(3) == 0 { put(&lib.join(format!("d{}", rnd(8))).join(format!("n{round}_{k}.wav"))); }
            if rnd(3) == 0 { let _ = std::fs::remove_file(lib.join(format!("d{}", rnd(8))).join(format!("{}.wav", rnd(25)))); }
            std::thread::sleep(Duration::from_millis(rnd(12) as u64));
        }
        let l = |ix: &Index| { let mut v: Vec<PathBuf> = (0..ix.len()).map(|i| ix.full_path(i)).collect(); v.sort(); v };
        let want = l(&full(&Scope::new(&last.0, &last.1)));
        settle(&me, |ix| l(ix) == want);
        let got = l(&me.index().unwrap());
        assert!(got == want, "round {round}: got {} want {}; extra {:?} lost {:?}", got.len(), want.len(),
            got.iter().filter(|p| !want.contains(p)).take(5).collect::<Vec<_>>(), want.iter().filter(|p| !got.contains(p)).take(5).collect::<Vec<_>>());
    }
    let _ = std::fs::remove_dir_all(&b);
}

/// The drive a listed junction leads to is plugged in later.
#[test]
#[cfg_attr(not(windows), ignore = "makes a junction")]
fn a_junction_root_that_comes_back_is_indexed() {
    let b = tmpdir("juncback");
    let (real, link) = (b.join("real"), b.join("link"));
    put(&real.join("a.wav"));
    junction(&link, &real);
    std::fs::rename(&real, b.join("away")).unwrap(); // the drive it points to is unplugged
    let me = Indexer::start(vec![link.clone()], Vec::new(), Arc::new(|| {}));
    settle(&me, |_| true);
    std::thread::sleep(Duration::from_millis(300));
    std::fs::rename(b.join("away"), &real).unwrap(); // plugged in again
    let got = settle(&me, |ix| ix.len() == 1);
    let _ = std::fs::remove_dir(&link);
    let _ = std::fs::remove_dir_all(&b);
    assert_eq!(got, ["a.wav"]);
}

/// A root rescanned live (it was unplugged and came back) dropped the
/// playlists' files in a folder that is off inside it.
#[test]
fn a_rescanned_root_keeps_playlist_files_its_walk_misses() {
    let b = tmpdir("extrasoff");
    let (lib, off) = (b.join("lib"), b.join("lib").join("off"));
    put(&lib.join("keep.wav"));
    put(&off.join("listed.wav"));
    let me = Indexer::start(vec![lib.clone()], vec![off.clone()], Arc::new(|| {}));
    settle(&me, |ix| ix.len() == 1);
    me.set_extras(vec![off.join("listed.wav")]);
    assert_eq!(settle(&me, |ix| ix.len() == 2), ["keep.wav", "listed.wav"]);
    // What the indexer tells itself when a root is back; the new file shows
    // when that has been taken in.
    put(&lib.join("new.wav"));
    me.tx.send(Cmd::Changed(vec![(lib.clone(), true)])).unwrap();
    settle(&me, |ix| ix.find(&lib.join("new.wav")).is_some());
    std::thread::sleep(Duration::from_millis(500));
    let ix = me.index().unwrap();
    let _ = std::fs::remove_dir_all(&b);
    assert_eq!(names(&ix), ["keep.wav", "listed.wav", "new.wav"]);
    assert!(ix.is_outside(ix.find(&off.join("listed.wav")).unwrap()));
}

/// A playlist's file inside a root, but behind a junction or under a
/// skipped name, showed as missing. It is an outside file: only `pl:` finds
/// it, and it goes when no playlist names it.
#[test]
#[cfg_attr(not(windows), ignore = "makes a junction")]
fn a_playlist_file_the_walk_misses_is_an_outside_file() {
    let b = tmpdir("extrasjunc");
    let (lib, real) = (b.join("lib"), b.join("real"));
    put(&lib.join("keep.wav"));
    put(&real.join("sub").join("linked.wav"));
    put(&real.join("sub").join("other.wav"));
    put(&lib.join("Installer").join("skipnamed.wav"));
    let link = lib.join("link");
    junction(&link, &real);
    let extras = vec![link.join("sub").join("linked.wav"), lib.join("Installer").join("skipnamed.wav"), lib.join("gone.wav")];
    let me = Indexer::start(vec![lib.clone()], Vec::new(), Arc::new(|| {}));
    settle(&me, |ix| ix.len() == 1);
    me.set_extras(extras.clone());
    let found = settle(&me, |ix| ix.len() == 3);
    let ix = me.index().unwrap();
    let outside: Vec<bool> = extras[..2].iter().map(|p| ix.find(p).is_some_and(|i| ix.is_outside(i))).collect();
    let shown = search(&ix, &Query::parse("", &Options::default()).unwrap(), SortKey::Name, true).len();
    // A live change, and a rescan, keep them so.
    put(&lib.join("new.wav"));
    let live = settle(&me, |ix| ix.len() == 4).len();
    me.rescan();
    std::thread::sleep(Duration::from_millis(300));
    let again = settle(&me, |ix| ix.len() == 4).len();
    // Listed as a folder of its own, the junction is indexed whole.
    me.set_roots(vec![lib.clone(), link.clone()], Vec::new());
    let listed = settle(&me, |ix| ix.len() == 5 && !ix.is_outside(ix.find(&extras[0]).unwrap())).len();
    me.set_roots(vec![lib.clone()], Vec::new());
    let off = settle(&me, |ix| ix.len() == 4).len();
    me.set_extras(Vec::new());
    let none = settle(&me, |ix| ix.len() == 2);
    let _ = std::fs::remove_dir(&link);
    let _ = std::fs::remove_dir_all(&b);
    assert_eq!(found, ["keep.wav", "linked.wav", "skipnamed.wav"]);
    assert_eq!((outside, shown), (vec![true, true], 1));
    assert_eq!((live, again, listed, off), (4, 4, 5, 4));
    assert_eq!(none, ["keep.wav", "new.wav"]);
}

/// A folder no walk of a root would enter isn't walked when it leaves the
/// list; a link replaced by a real folder counts again.
#[test]
#[cfg_attr(not(windows), ignore = "makes a junction")]
fn a_cut_off_folder_is_only_walked_when_listed() {
    let b = tmpdir("cuts");
    let (lib, real) = (b.join("lib"), b.join("real"));
    put(&real.join("sub").join("a.wav"));
    std::fs::create_dir_all(&lib).unwrap();
    let link = lib.join("link");
    junction(&link, &real);
    let on = std::slice::from_ref(&lib);
    let (_, trees) = Scope::new(on, std::slice::from_ref(&link)).toward(&Scope::new(on, &[]));
    let (_, listed) = Scope::new(on, &[]).toward(&Scope::new(&[lib.clone(), link.join("sub")], &[]));
    let mut sc = Scope::new(on, &[]);
    sc.cut_off(&[link.join("sub")]);
    let cut = sc.covers(&lower_key(&link.join("sub")));
    std::fs::remove_dir(&link).unwrap();
    std::fs::create_dir_all(link.join("sub")).unwrap();
    sc.cut_off(&[]);
    let real_now = sc.covers(&lower_key(&link.join("sub")));
    let _ = std::fs::remove_dir_all(&b);
    assert!(trees.is_empty(), "{trees:?}");
    assert_eq!(listed, [link.join("sub")]);
    assert_eq!((cut, real_now), (false, true));
}

/// A junction with a playlist's file behind it that isn't there, replaced by
/// a real folder: it still counted as a link, and an ordinary search didn't
/// show its files.
#[test]
#[cfg_attr(not(windows), ignore = "makes a junction")]
fn a_link_replaced_by_a_folder_shows_its_files() {
    let b = tmpdir("unlinked");
    let (lib, real) = (b.join("lib"), b.join("real"));
    put(&lib.join("keep.wav"));
    std::fs::create_dir_all(real.join("sub")).unwrap();
    let link = lib.join("link");
    junction(&link, &real);
    let me = Indexer::start(vec![lib.clone()], Vec::new(), Arc::new(|| {}));
    settle(&me, |ix| ix.len() == 1);
    me.set_extras(vec![link.join("sub").join("gone.wav")]);
    std::thread::sleep(Duration::from_millis(500));
    std::fs::remove_dir(&link).unwrap();
    put(&link.join("sub").join("new.wav"));
    settle(&me, |ix| ix.len() == 2);
    let ix = me.index().unwrap();
    let shown = search(&ix, &Query::parse("", &Options::default()).unwrap(), SortKey::Name, true).len();
    let _ = std::fs::remove_dir_all(&b);
    assert_eq!((names(&ix), shown), (vec!["keep.wav".to_string(), "new.wav".to_string()], 2));
}

/// A live batch looks on disk only for the playlists' files it took out: on
/// a drive that can't be reached each of the others would wait for a
/// time-out. (Seen here by a file that has appeared since: it isn't noticed.)
#[test]
fn a_live_batch_leaves_missing_playlist_files_alone() {
    let b = tmpdir("extraslive");
    let (lib, off, away) = (b.join("lib"), b.join("lib").join("off"), b.join("away"));
    put(&lib.join("keep.wav"));
    put(&off.join("listed.wav"));
    put(&away.join("far.wav"));
    let mut sc = Scope::new(std::slice::from_ref(&lib), std::slice::from_ref(&off));
    let extras = [off.join("listed.wav"), away.join("far.wav"), away.join("late.wav")];
    let mut cur = keep_extras(&full(&sc), &mut sc, &extras).unwrap();
    cur.outside = outside_dirs(&cur, &sc);
    put(&away.join("late.wav"));
    put(&lib.join("new.wav"));
    // Nothing lost; then a rescan of the root, which takes `off` along.
    let quiet = apply_changes_in(&cur, &[(lib.join("new.wav"), true)], &sc).unwrap();
    let quiet = names(&restore_extras(&cur, quiet, &mut sc, &extras));
    let rescan = apply_changes_in(&cur, &[(lib.clone(), true)], &sc).unwrap();
    let taken = names(&rescan);
    let rescan = names(&restore_extras(&cur, rescan, &mut sc, &extras));
    let _ = std::fs::remove_dir_all(&b);
    assert_eq!(quiet, ["far.wav", "keep.wav", "listed.wav", "new.wav"]);
    assert_eq!(taken, ["far.wav", "keep.wav", "new.wav"]);
    assert_eq!(rescan, quiet);
}

/// The folder above a root is watched for the root's own sake: what else
/// happens in there never reaches the indexer (it held up real changes).
#[test]
fn changes_beside_a_root_are_not_reported() {
    let b = tmpdir("beside");
    let lib = b.join("lib");
    put(&lib.join("keep.wav"));
    let (tx, rx) = crossbeam_channel::unbounded();
    let w = start_watcher(&watches(std::slice::from_ref(&lib)), &RootKeys::default(), tx);
    std::thread::sleep(Duration::from_millis(200));
    for i in 0..20 {
        put(&b.join(format!("{i}.wav")));
        put(&b.join("lib2").join(format!("{i}.wav")));
    }
    put(&lib.join("new.wav"));
    std::thread::sleep(Duration::from_millis(200));
    std::fs::rename(&lib, b.join("lib old")).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    drop(w);
    let mut seen: Vec<PathBuf> = Vec::new();
    for cmd in rx.try_iter() {
        if let Cmd::Changed(paths) = cmd {
            seen.extend(paths.into_iter().map(|(p, _)| p));
        }
    }
    let _ = std::fs::remove_dir_all(&b);
    assert!(seen.iter().all(|p| p.starts_with(&lib)), "{seen:?}");
    assert!(seen.contains(&lib.join("new.wav")) && seen.contains(&lib), "{seen:?}");
}

/// A library folder renamed away and a new one put in its place.
#[test]
fn a_root_swapped_for_another_folder_is_followed() {
    let b = tmpdir("swaproot");
    let lib = b.join("lib");
    put(&lib.join("old.wav"));
    let me = Indexer::start(vec![lib.clone()], Vec::new(), Arc::new(|| {}));
    settle(&me, |ix| ix.len() == 1);
    std::thread::sleep(Duration::from_millis(500));
    let r1 = std::fs::rename(&lib, b.join("lib old"));
    put(&lib.join("new.wav"));
    std::thread::sleep(Duration::from_millis(300));
    put(&lib.join("new2.wav"));
    r1.unwrap();
    let got = settle(&me, |ix| ix.len() == 2);
    let _ = std::fs::remove_dir_all(&b);
    assert_eq!(got, ["new.wav", "new2.wav"]);
}

#[test]
#[cfg_attr(not(windows), ignore = "Windows paths")]
fn a_quoted_playlist_name_works_in_regex_mode() {
    let ix = Index::build(vec![r"C:\sfx".into()], vec![RawEntry { dir: 0, name: "Door.wav".into(), size: 1, mtime: 0 }]);
    let pls = Playlists { dir: r"C:\pl".into(), lists: vec![crate::playlist::Playlist {
        name: "Ivory Keys".into(), file: r"C:\pl\Ivory Keys.m3u8".into(), paths: vec![r"C:\sfx\Door.wav".into()] }] };
    let hits = |q: &str, regex| {
        let q = Query::parse(q, &Options { regex, ..Default::default() }).unwrap();
        search_in(&ix, &q, SortKey::Playlist, true, &pls).ids.len()
    };
    // What Tab completion and the Playlists menu type.
    let q = "pl:\"Ivory Keys\" ";
    assert_eq!((hits(q, false), hits(q, true)), (1, 1), "(plain, Enable Regex)");
    assert_eq!([hits("pl:\"Ivory Keys\" ^d", true), hits("pl:\"Ivory Keys\" ^x", true), hits("pl:\"Ivory Keys", true)], [1, 0, 1]);
}

/// `door|*` ignored the `*`, and `!<*>` matched everything.
#[test]
fn or_with_a_match_all_term_matches_all() {
    let e = |n: &str| RawEntry { dir: 0, name: n.into(), size: 1, mtime: 0 };
    let ix = Index::build(vec!["/s".into()], vec![e("door.wav"), e("rain.wav")]);
    let n = |q: &str| search(&ix, &Query::parse(q, &Options::default()).unwrap(), SortKey::Name, true).len();
    assert_eq!([n("door|*"), n("*|door"), n("<door|*> rain"), n("!<*>")], [2, 2, 1, 0]);
    // Still typing: only what is there counts.
    assert_eq!([n("door|"), n("door| "), n("door|\""), n("|door"), n("!"), n("*"), n("* door"), n("door|!*")], [1, 1, 1, 1, 2, 2, 1, 1]);
}

/// 7 KB of regexes too big to compile held the search thread for 22 s: each
/// was compiled after the first had failed.
#[test]
fn a_bad_regex_stops_the_parse() {
    let t = Instant::now();
    assert!(Query::parse(&"regex:\\w{200} ".repeat(500), &Options::default()).is_err());
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
}

/// Windows drops the ending: `foo.` listed the files of `foo` again.
#[cfg(windows)]
#[test]
fn a_folder_name_ending_in_a_dot_is_left_out() {
    let b = tmpdir("traildot");
    put(&b.join("foo").join("plain.wav"));
    let v = PathBuf::from(format!(r"\\?\{}\foo.", b.display()));
    std::fs::create_dir(&v).unwrap();
    std::fs::write(v.join("dotted.wav"), b"x").unwrap();
    let ix = full(&Scope::new(std::slice::from_ref(&b), &[]));
    let got: Vec<String> = (0..ix.len()).map(|i| ix.full_path(i).strip_prefix(&b).unwrap().display().to_string()).collect();
    let _ = std::fs::remove_dir_all(&v);
    let _ = std::fs::remove_dir_all(&b);
    assert_eq!(got, [r"foo\plain.wav"]);
}

/// Its files were indexed under a path that doesn't exist.
#[cfg(windows)]
#[test]
fn a_folder_name_that_is_not_unicode_is_left_out() {
    use std::os::windows::ffi::OsStringExt;
    let b = tmpdir("surrogate");
    let d = b.join(OsString::from_wide(&[0x61, 0xD800, 0x62]));
    put(&d.join("a.wav"));
    put(&b.join("b.wav"));
    let ix = full(&Scope::new(std::slice::from_ref(&b), &[]));
    let _ = std::fs::remove_dir_all(&b);
    assert_eq!(names(&ix), ["b.wav"]);
}

/// A burst of new files is all indexed, and live updates go on after it.
#[test]
fn a_big_copy_into_a_watched_folder_is_fully_indexed() {
    let b = tmpdir("overflow");
    let lib = b.join("lib");
    put(&lib.join("keep.wav"));
    let me = Indexer::start(vec![lib.clone()], Vec::new(), Arc::new(|| {}));
    settle(&me, |ix| ix.len() == 1);
    std::thread::sleep(Duration::from_millis(300)); // watcher armed
    const T: usize = 8;
    const N: usize = 250;
    std::thread::scope(|s| {
        for t in 0..T {
            let lib = &lib;
            s.spawn(move || {
                let d = lib.join(format!("Some Vendor - A Sample Library With A Long Name Vol {t}"));
                std::fs::create_dir_all(&d).unwrap();
                for i in 0..N {
                    std::fs::write(d.join(format!("A Fairly Long Descriptive Sample Name {t:02} {i:04}.wav")), b"x").unwrap();
                }
            });
        }
    });
    let got = settle(&me, |ix| ix.len() == T * N + 1).len();
    std::thread::sleep(Duration::from_millis(500));
    put(&lib.join("after.wav"));
    let after = settle(&me, |ix| ix.find(&lib.join("after.wav")).is_some()).contains(&"after.wav".to_string());
    let _ = std::fs::remove_dir_all(&b);
    assert_eq!((got, after), (T * N + 1, true), "(files indexed after the copy, live updates still work)");
}

/// Searching many files at once must give the union of searching each alone.
#[test]
fn random_queries_match_one_file_at_a_time() {
    let mut x = 0x9E3779B97F4A7C15u64;
    let mut rnd = |n: usize| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; (x >> 20) as usize % n };
    let parts = ["door", "Door", "é", "É", "e\u{301}", "ΟΔΟΣ", "ος", "İ", "ß", " ", "_", "🎹", "01", "!", "(", "a", "aa", "ab"];
    let dirs = [r"C:\sfx\Door", r"C:\", r"\\nas\share\é", r"C:\sfx\a b"];
    let files: Vec<(usize, String, u64)> = (0..400).map(|_| {
        let n: String = (0..1 + rnd(5)).map(|_| parts[rnd(parts.len())]).collect();
        (rnd(4), format!("{n}.{}", ["wav", "MP3", "flac"][rnd(3)]), rnd(3000) as u64)
    }).collect();
    let mut seen = HashSet::new();
    let files: Vec<_> = files.into_iter().filter(|(d, n, _)| seen.insert((*d, n.clone()))).collect();
    let build = |fs: &[(usize, String, u64)]| Index::build(dirs.iter().map(|d| d.to_string()).collect(),
        fs.iter().map(|(d, n, s)| RawEntry { dir: *d as u32, name: n.clone(), size: *s, mtime: *s as i64 / 7 }).collect());
    let all = build(&files);
    let single: Vec<Index> = files.iter().map(|f| build(std::slice::from_ref(f))).collect();
    let toks = ["door", "É", "σ", "*", "?", "*.wav", "a*b", "!", "|", "<", ">", "\"", " ", " ", "case:", "path:", "nopath:", "regex:", "ext:wav", "ext:", "size:>1kb", "size:1..500", "sfx\\", "/", "C:\\", "\\\\nas", "a", "ß", "i", ":", ";", "aa", "\0", "\"C:\\sfx\\Door\" "];
    let mut parsed = 0;
    for _ in 0..8_000 {
        let q: String = (0..1 + rnd(9)).map(|_| toks[rnd(toks.len())]).collect();
        let o = Options { match_case: rnd(4) == 0, match_path: rnd(4) == 0, regex: rnd(5) == 0 };
        let Ok(query) = Query::parse(&q, &o) else { continue };
        parsed += 1;
        let mut want: Vec<PathBuf> = single.iter().filter(|s| !search(s, &query, SortKey::Name, true).is_empty()).map(|s| s.full_path(0)).collect();
        want.sort();
        want.dedup();
        let ids = search(&all, &query, SortKey::Name, true);
        assert!(ids.is_sorted(), "{q:?}");
        let mut got: Vec<PathBuf> = ids.iter().map(|&i| all.full_path(i as usize)).collect();
        got.sort();
        assert_eq!(got, want, "{q:?} {o:?}");
        let by = search(&all, &query, SortKey::Size, false);
        assert!(by.len() == ids.len() && by.is_sorted_by_key(|&i| std::cmp::Reverse(all.size[i as usize])), "{q:?}");
        crate::query::path_gaps(&q);
        crate::query::mentions_playlist(&q);
    }
    assert!(parsed > 5_000);
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "a longer path than macOS allows")]
fn very_long_paths_are_indexed_and_found() {
    let b = tmpdir("long");
    let mut d = b.join("lib");
    for i in 0..12 { d.push(format!("{i:02}{}", "ü".repeat(60))); }
    put(&d.join("deep.wav"));
    let me = Indexer::start(vec![b.join("lib")], Vec::new(), Arc::new(|| {}));
    settle(&me, |ix| ix.len() == 1);
    std::thread::sleep(Duration::from_millis(500));
    put(&d.join("live.wav"));
    let got = settle(&me, |ix| ix.len() == 2);
    let q = Query::parse(&d.join("live.wav").display().to_string(), &Options::default()).unwrap();
    let hits = search(&me.index().unwrap(), &q, SortKey::Name, true).len();
    let _ = std::fs::remove_dir_all(&b);
    assert_eq!((got.len(), hits), (2, 1));
}

/// Random changes seen by the real watcher, against a full scan.
#[test]
fn random_changes_through_the_watcher_match_a_scan() {
    let b = tmpdir("watchfuzz");
    let mut x = 0xC2B2AE3D27D4EB4Fu64;
    let mut rnd = |n: usize| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; (x >> 20) as usize % n };
    let dn = ["a", "A", "b", "c", "off", "Installer", "é"];
    let lib = b.join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    let sc = Scope::new(std::slice::from_ref(&lib), &[lib.join("off"), lib.join("a").join("off")]);
    let me = Indexer::start(sc.on.clone(), sc.off.clone(), Arc::new(|| {}));
    settle(&me, |_| true);
    std::thread::sleep(Duration::from_millis(500));
    for round in 0..15 {
        let mut log = Vec::new();
        for _ in 0..1 + rnd(30) {
            let mut any = || { let mut p = lib.clone(); for _ in 0..1 + rnd(3) { p.push(dn[rnd(dn.len())]); } p };
            let (d, to) = (any(), any());
            let done = match rnd(9) {
                0..=3 => {
                    let f = d.join(["k.wav", "K.wav", "s.mp3", "x.txt"][rnd(4)]);
                    std::fs::create_dir_all(&d).is_ok() && std::fs::write(&f, vec![0; rnd(50)]).is_ok()
                }
                4 => std::fs::remove_file(d.join("k.wav")).is_ok(),
                5 => std::fs::remove_dir_all(&d).is_ok(),
                6 => std::fs::rename(d.join("k.wav"), to.join("K.WAV")).is_ok(),
                _ => std::fs::rename(&d, &to).is_ok(),
            };
            log.push((done, d.strip_prefix(&lib).unwrap().to_path_buf(), to.strip_prefix(&lib).unwrap().to_path_buf()));
            if rnd(6) == 0 { std::thread::sleep(Duration::from_millis(rnd(300) as u64)); }
        }
        let l = |ix: &Index| { let mut v: Vec<(String, u64)> = (0..ix.len()).map(|i| (ix.full_path(i).strip_prefix(&lib).unwrap().display().to_string(), ix.size[i])).collect(); v.sort(); v };
        let want = l(&full(&sc));
        settle(&me, |ix| l(ix) == want);
        let got = l(&me.index().unwrap());
        assert!(got == want, "round {round}:\ngot  {got:?}\nwant {want:?}\n{log:?}");
    }
    let _ = std::fs::remove_dir_all(&b);
}

/// A recorder writes for a while and closes: the size in the end is right.
#[test]
fn a_file_that_grows_ends_with_its_size() {
    use std::io::Write;
    let b = tmpdir("grow");
    let f = b.join("rec.wav");
    let me = Indexer::start(vec![b.clone()], Vec::new(), Arc::new(|| {}));
    settle(&me, |_| true);
    std::thread::sleep(Duration::from_millis(500));
    let mut h = std::fs::File::create(&f).unwrap();
    for _ in 0..20 { h.write_all(&[1; 50_000]).unwrap(); std::thread::sleep(Duration::from_millis(50)); }
    std::thread::sleep(Duration::from_millis(1000));
    let size = || me.index().and_then(|ix| ix.find(&f).map(|i| ix.size[i]));
    drop(h);
    settle(&me, |ix| ix.find(&f).is_some_and(|i| ix.size[i] == 1_000_000));
    let got = size();
    let _ = std::fs::remove_dir_all(&b);
    assert_eq!(got, Some(1_000_000));
}

#[test]
fn a_unc_root_is_indexed_and_followed() {
    let b = tmpdir("unc");
    put(&b.join("sub dir").join("a.wav"));
    let s = b.display().to_string();
    let unc = PathBuf::from(format!(r"\\localhost\{}${}", &s[..1], &s[2..]));
    if !unc.exists() { println!("no admin share: skipped"); return; }
    let me = Indexer::start(vec![unc.clone()], Vec::new(), Arc::new(|| {}));
    settle(&me, |ix| ix.len() == 1);
    std::thread::sleep(Duration::from_millis(500));
    put(&unc.join("sub dir").join("b.wav"));
    let got = settle(&me, |ix| ix.len() == 2);
    let ix = me.index().unwrap();
    let hits = |q: String| search(&ix, &Query::parse(&q, &Options::default()).unwrap(), SortKey::Name, true).len();
    let p = unc.join("sub dir");
    let r = (got.len(), hits(p.display().to_string()), hits(p.join("a.wav").display().to_string()), ix.find(&p.join("a.wav")).is_some());
    let _ = std::fs::remove_dir_all(&b);
    assert_eq!(r, (2, 2, 1, true));
}

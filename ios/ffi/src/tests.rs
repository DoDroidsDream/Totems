use super::*;
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn wait(what: &str, most: Duration, mut done: impl FnMut() -> bool) {
    let t = Instant::now();
    while !done() {
        assert!(t.elapsed() < most, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn c(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn lines(p: *mut c_char) -> Vec<String> {
    assert!(!p.is_null());
    // SAFETY: `p` is a string this library just gave.
    let s = unsafe { CStr::from_ptr(p) }.to_str().unwrap().to_owned();
    unsafe { totems_string_free(p) };
    s.lines().map(str::to_owned).collect()
}

fn poll(t: *mut Totems) -> TotemsStatus {
    let mut st = TotemsStatus::default();
    unsafe { totems_poll(t, &mut st) };
    st
}

/// A search: its number, the playlists of its header, and the names found.
fn search(t: *mut Totems, q: &str) -> (u32, Vec<String>, Vec<String>) {
    let all = lines(unsafe { totems_search(t, c(q).as_ptr(), 100) });
    let head: Vec<&str> = all[0].split('\t').collect();
    assert_eq!(head[0], "ok", "{q}: {all:?}");
    assert_eq!(head[1].parse::<usize>().unwrap(), all.len() - 1, "{q}: {all:?}");
    let names = all[1..].iter().map(|l| l.split('\t').next().unwrap().to_owned()).collect();
    (head[3].parse().unwrap(), head[5..].iter().map(|s| s.to_string()).collect(), names)
}

fn notice(t: *mut Totems) -> String {
    let p = unsafe { totems_notice(t) };
    if p.is_null() { String::new() } else { lines(p).remove(0) }
}

fn shown(t: *mut Totems) -> String {
    let p = unsafe { totems_shown(t) };
    if p.is_null() { String::new() } else { lines(p)[0].split('\t').next().unwrap().to_owned() }
}

/// A folder of the four demo sounds, indexed. Quiet (-40 dB). The bool:
/// there is a sound card to play through.
fn rig(tag: &str) -> (PathBuf, *mut Totems, bool) {
    let dir: PathBuf = std::env::temp_dir().join(format!("totems-ffi-{tag}-{}", std::process::id())).join("Documents");
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    assert_eq!(unsafe { totems_seed_demo(c(dir.to_str().unwrap()).as_ptr()) }, 4);
    let mut files = 4;
    if tag == "play" {
        std::fs::create_dir_all(dir.join("Drums")).unwrap();
        std::fs::copy(dir.join("Snare Noise.wav"), dir.join("Drums").join("Hat.wav")).unwrap();
        files = 5;
    }
    if tag == "flac" || tag == "cover" {
        // macOS's own encoder; where there is none the test has nothing to play.
        let (wav, flac) = (dir.join("Tone 440.wav"), dir.join("Tone 440.flac"));
        if std::process::Command::new("afconvert").args(["-f", "flac", "-d", "flac"]).arg(wav).arg(&flac).status().is_ok_and(|s| s.success()) {
            files = 5;
            if tag == "cover" {
                // A front cover, in a block of its own after the first.
                let f = std::fs::read(&flac).unwrap();
                assert!(f.starts_with(b"fLaC") && f[4] & 0x7f == 0, "not a FLAC that starts with its stream info");
                let first = 8 + u32::from_be_bytes([0, f[5], f[6], f[7]]) as usize;
                let (pic, mime) = (cover(), b"image/png");
                let mut body = Vec::new();
                for part in [&3u32.to_be_bytes()[..], &(mime.len() as u32).to_be_bytes(), mime, &[0; 4], &[0; 16], &(pic.len() as u32).to_be_bytes(), &pic] {
                    body.extend_from_slice(part);
                }
                let mut out = b"fLaC".to_vec();
                out.push(0);
                out.extend_from_slice(&f[5..first]);
                out.push(6 | (f[4] & 0x80));
                out.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
                out.extend_from_slice(&body);
                out.extend_from_slice(&f[first..]);
                std::fs::write(&flac, out).unwrap();
            }
        }
    }
    let t = unsafe { totems_start(c(dir.to_str().unwrap()).as_ptr()) };
    wait("the index", Duration::from_secs(10), || {
        let st = poll(t);
        st.scanning == 0 && st.files == files && st.playlists_ready == 1
    });
    let me = unsafe { &*t };
    let mut g = me.lock();
    g.player.finish_opening();
    g.player.set_volume_db(-40.0);
    let sound = g.player.device_error.is_none();
    if !sound {
        eprintln!("no audio output: playing not checked ({:?})", g.player.device_error);
    }
    drop(g);
    (dir, t, sound)
}

fn done(dir: &Path, t: *mut Totems) {
    unsafe { totems_stop(t) };
    unsafe { totems_free(t) };
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

/// Files and playlists copied in while the app runs (a cable, the Files
/// app) are found without a watcher, a burst of them too, and a tree
/// exported by the PC (docs: Export for Phone) reads as it was written.
#[test]
fn what_is_copied_in_is_found() {
    let (dir, t, _) = rig("copy");
    let files = |n: u32, what: &str| wait(what, Duration::from_secs(30), || poll(t).files == n && poll(t).scanning == 0);
    let put = |rel: &str| {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, [0u8; 64]).unwrap();
    };
    // The PC's export: files where they were on the PC, drive letter
    // first, and a playlist that names them from its own folder.
    put("F/Samples/Kicks/a.wav");
    put("F/Samples/100% #1 Ünï kick.wav");
    put("UNC/server/share/b.flac");
    // A file the export is still copying has this name: not a sound yet.
    put("F/Samples/Kicks/c.wav.totems-part");
    files(7, "three files in new folders");
    // One file named twice has two lines; here a third names a file
    // that isn't there (the export leaves such a line out).
    let list = "#EXTM3U\r\n../F/Samples/Kicks/a.wav\r\n../F/Samples/100% #1 Ünï kick.wav\r\n../UNC/server/share/b.flac\r\n../F/Samples/Kicks/a.wav\r\n../F/Gone/x.wav\r\n";
    std::fs::create_dir_all(dir.join("Playlists")).unwrap();
    std::fs::write(dir.join("Playlists/Mix.m3u8"), list).unwrap();
    wait("the playlist, not asked for", Duration::from_secs(10), || {
        poll(t);
        // Five lines; the search below lists each file once.
        lines(unsafe { totems_playlists(t) }).get(1).is_some_and(|l| l == "Mix\t5\tpl:Mix ")
    });
    assert_eq!(search(t, "pl:Mix").2, ["a.wav", "100% #1 Ünï kick.wav", "b.flac"]);
    let head = lines(unsafe { totems_search(t, c("pl:Mix").as_ptr(), 100) }).remove(0);
    assert!(head.starts_with("ok\t3\t") && head.ends_with("\t1\tMix"), "three found, the one left out missing: {head}");
    // The same playlist changed where it is: one line fewer.
    std::fs::write(dir.join("Playlists/Mix.m3u8"), "#EXTM3U\r\n../UNC/server/share/b.flac\r\n").unwrap();
    wait("the playlist written over", Duration::from_secs(10), || {
        poll(t);
        lines(unsafe { totems_playlists(t) }).get(1).is_some_and(|l| l == "Mix\t1\tpl:Mix ")
    });

    // A file copied in place is found a second after it is begun, with the
    // size it has then; no folder's date moves when it is whole. It is
    // looked at again, and the index has its whole size.
    let whole = |name: &str| {
        let ix = unsafe { &*t }.indexer.index().unwrap();
        ix.find(&dir.join("F/Samples").join(name)).map(|i| ix.size[i])
    };
    std::fs::write(dir.join("F/Samples/slow.wav"), [0u8; 64]).unwrap();
    wait("the file that is begun", Duration::from_secs(10), || whole("slow.wav") == Some(64));
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).open(dir.join("F/Samples/slow.wav")).unwrap();
        f.write_all(&[0u8; 936]).unwrap();
    }
    wait("the whole file's size", Duration::from_secs(10), || whole("slow.wav") == Some(1000));
    std::fs::remove_file(dir.join("F/Samples/slow.wav")).unwrap();
    files(7, "the slow file gone again");

    // A burst: 2,000 files by 8 writers into 40 new folders.
    let began = Instant::now();
    std::thread::scope(|s| {
        for w in 0..8 {
            let dir = &dir;
            s.spawn(move || {
                for i in 0..250 {
                    let p = dir.join(format!("Burst/{:02}/w{w} {i}.wav", (w * 250 + i) % 40));
                    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                    std::fs::write(p, [0u8; 64]).unwrap();
                }
            });
        }
    });
    files(2007, "every file of the burst");
    eprintln!("2,000 files in 40 folders: all indexed {:.2} s after the first was written", began.elapsed().as_secs_f64());
    // Renamed, and a folder gone.
    std::fs::rename(dir.join("F/Samples/Kicks/a.wav"), dir.join("F/Samples/Kicks/z.wav")).unwrap();
    std::fs::remove_dir_all(dir.join("Burst/07")).unwrap();
    files(1957, "a folder of 50 gone");
    assert_eq!(search(t, "z.wav").2, ["z.wav"]);
    assert_eq!(search(t, "a.wav").2, [""; 0]);

    // Not in front: nothing is looked at. In front again: at once.
    unsafe { totems_front(t, 0) };
    std::thread::sleep(Duration::from_millis(700));
    put("Later/c.wav");
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(poll(t).files, 1957);
    unsafe { totems_front(t, 1) };
    files(1958, "the file that came meanwhile");
    done(&dir, t);
}

/// What the PC's exporter itself writes (core's export::run, the code
/// behind File › Export for Phone) into Documents while the app runs:
/// found, listed, searched and played with nothing asked of the app.
/// Only the PC's own look at its drives (export::plan) isn't run here.
#[test]
fn the_pcs_export_is_read_as_it_is_written() {
    use totems_core::export::{Item, Outcome, Plan, Progress, mirror, run};
    let (dir, t, sound) = rig("export");
    // The PC's files: real sounds, outside what the phone indexes.
    let pc = dir.parent().unwrap().join("pc");
    assert_eq!(unsafe { totems_seed_demo(c(pc.to_str().unwrap()).as_ptr()) }, 4);
    let item = |name: &str, on_pc: &str| {
        let src = pc.join(name);
        let meta = std::fs::metadata(&src).unwrap();
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_500_000_000);
        std::fs::File::options().write(true).open(&src).unwrap().set_modified(old).unwrap();
        Item { src, rel: mirror(on_pc).unwrap().iter().collect(), size: meta.len(), modified: Some(old) }
    };
    let items = vec![
        item("Tone 440.wav", r"F:\Samples\Tones\Tone 440.wav"),
        item("Kick 808.wav", r"f:\Samples\100% #1 Ünï kick.wav"),
        item("Sweep Up.wav", r"\\nas\sfx\Sweep Up.wav"),
    ];
    let bytes = items.iter().map(|i| i.size).sum();
    // Mix names one file twice; Sweeps shares a file with it.
    let plan = Plan { items, lists: vec![("Mix".into(), vec![0, 1, 2, 0]), ("Sweeps".into(), vec![2])], bytes, missing: 1 };
    let out = run(&plan, &dir, &Progress::default());
    assert_eq!(out, Outcome { files: 3, bytes, missing: 1, ..Default::default() });

    wait("the export's files and playlists", Duration::from_secs(30), || {
        let st = poll(t);
        st.files == 7 && st.scanning == 0 && lines(unsafe { totems_playlists(t) })[1..] == ["Mix\t4\tpl:Mix ", "Sweeps\t1\tpl:Sweeps "]
    });
    assert_eq!(search(t, "pl:Mix").2, ["Tone 440.wav", "100% #1 Ünï kick.wav", "Sweep Up.wav"]);
    let head = lines(unsafe { totems_search(t, c("pl:Mix").as_ptr(), 100) }).remove(0);
    assert!(head.ends_with("\t0\tMix"), "every line names a file that is there: {head}");
    assert_eq!(search(t, "pl:Sweeps").2, ["Sweep Up.wav"]);
    assert_eq!(search(t, r"\unc\nas\sfx\").2, ["Sweep Up.wav"], "where it was on the PC");
    // The tree: the drive in capitals, the playlist as the PC writes it.
    assert!(dir.join("F/Samples/100% #1 Ünï kick.wav").is_file() && dir.join("UNC/nas/sfx/Sweep Up.wav").is_file());
    let text = std::fs::read_to_string(dir.join("Playlists/Mix.m3u8")).unwrap();
    assert_eq!(text, "#EXTM3U\r\n../F/Samples/Tones/Tone 440.wav\r\n../F/Samples/100% #1 Ünï kick.wav\r\n../UNC/nas/sfx/Sweep Up.wav\r\n../F/Samples/Tones/Tone 440.wav\r\n");
    // An export again copies nothing: the dates came across.
    assert_eq!(run(&plan, &dir, &Progress::default()).kept, 3);
    if sound {
        let (seq, _, _) = search(t, "pl:Mix");
        assert_eq!(unsafe { totems_play(t, seq, 0) }, 1);
        let mut st = poll(t);
        wait("the exported sound to start", Duration::from_secs(5), || {
            st = poll(t);
            st.state == 1 && st.loading == 0 && st.position > 0.2
        });
        assert!((st.duration - 1.5).abs() < 0.01, "{st:?}");
        assert_eq!(shown(t), "Tone 440.wav");
    }
    done(&dir, t);
}

/// A sync through the C interface, as the app does one: the PC's list
/// (the core's own `manifest::build`), the plan, the files handed over
/// one by one, the playlists. The running phone finds it all without
/// being asked; what sync didn't write is never removed.
#[test]
fn a_sync_through_the_c_interface() {
    use totems_core::sync::manifest::{Built, Served, build};
    let (dir, t, _) = rig("sync");
    let top = dir.parent().unwrap().to_path_buf();
    let pc = top.join("pc");
    assert_eq!(unsafe { totems_seed_demo(c(pc.to_str().unwrap()).as_ptr()) }, 4);
    let kept = top.join("sync-kept.txt");
    let (tone, kick, sweep) = (("F/Samples/Tone 440.wav", "Tone 440.wav"), ("F/Samples/100% #1 Ünï kick.wav", "Kick 808.wav"), ("UNC/nas/sfx/Sweep Up.wav", "Sweep Up.wav"));
    let offer = |lists: &[(&str, &[(&str, &str)])]| {
        let served: Vec<Served> = lists.iter().map(|(name, files)| Served { name: name.to_string(), files: files.iter().map(|(rel, src)| (rel.to_string(), pc.join(src))).collect() }).collect();
        build(&served, "STUDIO-PC", "0123")
    };
    let plan = |built: &Built| {
        let mut why = std::ptr::null_mut();
        let s = unsafe { totems_sync_plan(built.json.as_ptr(), built.json.len(), c(dir.to_str().unwrap()).as_ptr(), c(kept.to_str().unwrap()).as_ptr(), &mut why) };
        assert!(!s.is_null(), "{:?}", (!why.is_null()).then(|| lines(why)));
        s
    };
    let todo = |s: *mut TotemsSync| {
        let mut t = TotemsSyncTodo::default();
        unsafe { totems_sync_todo(s, &mut t) };
        t
    };
    let names = |s: *mut TotemsSync, which: u32| lines(unsafe { totems_sync_names(s, which) });
    // What the app's downloads do: a file in a temp place, handed over.
    let place = |s: *mut TotemsSync, built: &Built, id: &str| {
        let tmp = top.join(format!("tmp-{id}"));
        std::fs::copy(built.src.get(id).unwrap_or(&pc.join("Tone 440.wav")), &tmp).unwrap();
        let said = unsafe { totems_sync_place(s, c(id).as_ptr(), c(tmp.to_str().unwrap()).as_ptr()) };
        if said.is_null() { String::new() } else { lines(said).remove(0) }
    };
    let fetch = |s: *mut TotemsSync| -> Vec<String> { lines(unsafe { totems_sync_fetch(s, 0, 100) }).iter().map(|l| l.split('\t').next().unwrap().to_owned()).collect() };
    let finish = |s: *mut TotemsSync| {
        let mut done = TotemsSyncDone::default();
        let said = unsafe { totems_sync_finish(s, &mut done) };
        assert!(said.is_null(), "{:?}", lines(said));
        unsafe { totems_sync_free(s) };
        done
    };
    let phone = |files: u32, lists: &[&str], what: &str| {
        wait(what, Duration::from_secs(30), || {
            let st = poll(t);
            st.files == files && st.scanning == 0 && lines(unsafe { totems_playlists(t) })[1..].iter().map(|l| l.rsplit_once('\t').unwrap().0).eq(lists.iter().copied())
        })
    };

    // The first sync: three files, one of them named twice, and one the
    // PC can't read now.
    let built = offer(&[("Mix", &[tone, kick, sweep, tone, ("I/x/gone.wav", "gone.wav")]), ("Kicks", &[kick])]);
    let s = plan(&built);
    let size = |name: &str| std::fs::metadata(pc.join(name)).unwrap().len();
    let all = size("Tone 440.wav") + size("Kick 808.wav") + size("Sweep Up.wav");
    assert_eq!(todo(s), TotemsSyncTodo { fetch: 3, fetch_bytes: all, missing: 1, ..Default::default() });
    assert_eq!(names(s, 0), ["Mix\t5", "Kicks\t1"]);
    assert_eq!(names(s, 4), ["STUDIO-PC"]);
    let ids = fetch(s);
    assert_eq!(ids.len(), 3);
    assert_eq!(place(s, &built, &ids[0]), "clear comes first");
    assert_eq!(unsafe { totems_sync_clear(s) }, 0);
    // Cut short on the way, and a file that is none of this sync's.
    let short = top.join("short");
    std::fs::write(&short, [0u8; 9]).unwrap();
    let said = unsafe { totems_sync_place(s, c(&ids[0]).as_ptr(), c(short.to_str().unwrap()).as_ptr()) };
    assert_eq!(lines(said), ["not the size the PC said"]);
    assert_eq!(place(s, &built, "0000000000000000"), "not a file of this sync");
    for id in &ids {
        assert_eq!(place(s, &built, id), "");
    }
    assert_eq!(finish(s), TotemsSyncDone { placed: 3, removed: 0, left: 0, playlists: 2 });
    phone(7, &["Kicks\t1", "Mix\t4"], "the first sync, not asked for");
    assert_eq!(search(t, "pl:Mix").2, ["Tone 440.wav", "100% #1 Ünï kick.wav", "Sweep Up.wav"]);
    // The same again: nothing to do.
    let s = plan(&built);
    assert_eq!(todo(s), TotemsSyncTodo { there: 3, missing: 1, nothing: 1, ..Default::default() });
    unsafe { totems_sync_free(s) };

    // Mix put in another order on the phone, by a drag: the order is the
    // phone's to give. There is still nothing to do, and nothing of it is
    // to be put back.
    let (seq, _, _) = search(t, "pl:Mix");
    assert_eq!(unsafe { totems_playlist_move_to(t, seq, 2, 0) }, 1);
    assert_eq!(search(t, "pl:Mix").2, ["Sweep Up.wav", "Tone 440.wav", "100% #1 Ünï kick.wav"]);
    let mix = || std::fs::read_to_string(dir.join("Playlists/Mix.m3u8")).unwrap_or_default();
    wait("the order saved", Duration::from_secs(5), || mix().find("Sweep").zip(mix().find("Tone")).is_some_and(|(s, t)| s < t));
    let s = plan(&built);
    assert_eq!(todo(s), TotemsSyncTodo { there: 3, missing: 1, nothing: 1, ..Default::default() }, "{:?}", names(s, 1));
    unsafe { totems_sync_free(s) };
    // The PC takes the kick out and puts the snare in: on the phone the
    // kick goes, the snare comes at the end, and the order stays.
    let snare = ("F/Samples/Snare Noise.wav", "Snare Noise.wav");
    let other = offer(&[("Mix", &[tone, snare, sweep]), ("Kicks", &[kick])]);
    let s = plan(&other);
    assert_eq!((todo(s).fetch, todo(s).replaced, todo(s).nothing), (1, 0, 0));
    unsafe { totems_sync_clear(s) };
    for id in fetch(s) {
        assert_eq!(place(s, &other, &id), "");
    }
    assert_eq!(finish(s).playlists, 2);
    phone(8, &["Kicks\t1", "Mix\t3"], "the PC's change to which files");
    assert_eq!(search(t, "pl:Mix").2, ["Sweep Up.wav", "Tone 440.wav", "Snare Noise.wav"]);
    // Back to what the rest of this test was written for.
    let s = plan(&built);
    unsafe { totems_sync_clear(s) };
    assert_eq!(finish(s).playlists, 2);
    phone(7, &["Kicks\t1", "Mix\t4"], "the PC's first list again");

    // On the phone meanwhile: a file copied in by cable, and Mix changed.
    std::fs::write(dir.join("F/Samples/mine.wav"), [0u8; 64]).unwrap();
    std::fs::write(dir.join("Playlists/Mix.m3u8"), "#EXTM3U\r\n../F/Samples/mine.wav\r\n").unwrap();
    // On the PC: Kicks is unticked, Mix is the tone alone.
    let built = offer(&[("Mix", &[tone])]);
    let s = plan(&built);
    let gone = size("Kick 808.wav") + size("Sweep Up.wav");
    assert_eq!(todo(s), TotemsSyncTodo { remove: 2, remove_bytes: gone, replaced: 1, dropped: 1, there: 1, ..Default::default() });
    assert_eq!(names(s, 1), ["Mix"]);
    assert_eq!(unsafe { totems_sync_clear(s) }, 2);
    assert_eq!(finish(s), TotemsSyncDone { placed: 0, removed: 2, left: 0, playlists: 1 });
    phone(6, &["Mix\t1"], "what the PC no longer lists is gone");
    assert!(dir.join("F/Samples/mine.wav").is_file(), "a file sync never wrote");
    assert!(!dir.join("UNC").exists(), "the folders it leaves empty go too");
    assert_eq!(search(t, "pl:Mix").2, ["Tone 440.wav"]);

    // A sync stopped after one file of two: the playlist names what is there.
    let built = offer(&[("Mix", &[tone, kick, sweep])]);
    let s = plan(&built);
    let ids = fetch(s);
    assert_eq!((todo(s).fetch, ids.len()), (2, 2));
    unsafe { totems_sync_clear(s) };
    assert_eq!(place(s, &built, &ids[0]), "");
    assert_eq!(finish(s), TotemsSyncDone { placed: 1, removed: 0, left: 1, playlists: 1 });
    phone(7, &["Mix\t2"], "a stopped sync fits together");
    // The next one fetches the rest.
    let s = plan(&built);
    assert_eq!((todo(s).fetch, todo(s).there, fetch(s)), (1, 2, vec![ids[1].clone()]));
    unsafe { totems_sync_free(s) };

    // No list at all: said, not crashed.
    let mut why = std::ptr::null_mut();
    let none = unsafe { totems_sync_plan(b"{}".as_ptr(), 2, c(dir.to_str().unwrap()).as_ptr(), c(kept.to_str().unwrap()).as_ptr(), &mut why) };
    assert!(none.is_null() && lines(why)[0].starts_with("The PC's list can't be read"));
    done(&dir, t);
}

/// The whole of the proof app, through the C interface: index a folder,
/// search it, play a result. With no sound card the playing part is skipped.
/// The Spectrum tick: off, there are no frames. On, a 440 Hz tone that plays
/// is the curve's highest point, with a callout that names it; the peak
/// line is never under the curve.
#[test]
fn the_analyser_through_the_c_interface() {
    let (dir, t, sound) = rig("spectrum");
    let (mut curves, mut callouts, mut count) = ([0f32; 600], [TotemsCallout::default(); 3], 0u32);
    let since = Instant::now();
    let frame = |curves: &mut [f32; 600], callouts: &mut [TotemsCallout; 3], count: &mut u32| unsafe {
        totems_spectrum(t, since.elapsed().as_secs_f64(), 0, curves.as_mut_ptr(), callouts.as_mut_ptr(), count)
    };
    assert_eq!(frame(&mut curves, &mut callouts, &mut count), -1, "frames with the tick off");
    unsafe { totems_spectrum_on(t, 1) };
    assert_eq!(frame(&mut curves, &mut callouts, &mut count), 0, "nothing plays: nothing moves");
    assert!(curves.iter().all(|v| *v == 0.0) && count == 0);
    if !sound {
        return done(&dir, t);
    }
    let (seq, _, _) = search(t, "tone");
    unsafe { totems_set_option(t, 3, 1) };
    assert_eq!(unsafe { totems_play(t, seq, 0) }, 1);
    let band = (totems_core::spectrum::across(440.0) * 149.0).round() as usize;
    wait("the tone in the curve, with its callout", Duration::from_secs(8), || {
        poll(t);
        let moving = frame(&mut curves, &mut callouts, &mut count);
        let top = curves[..150].iter().copied().fold(0f32, f32::max);
        moving == 1 && count == 1 && top > 0.2 && curves[..150].iter().position(|v| *v == top).is_some_and(|b| b.abs_diff(band) <= 2)
    });
    let note: String = callouts[0].note.iter().take_while(|c| **c != 0).map(|c| *c as u8 as char).collect();
    assert_eq!(note, "A-4");
    assert!((callouts[0].hz / 440.0 - 1.0).abs() < 0.01 && callouts[0].band.abs_diff(band as u32) <= 2, "{:?}", callouts[0]);
    assert!((0..150).all(|b| curves[150 + b] >= curves[b] - 1e-4), "the peak line under the curve");
    unsafe { totems_spectrum_on(t, 0) };
    assert_eq!(frame(&mut curves, &mut callouts, &mut count), -1);
    unsafe { totems_stop(t) };
    done(&dir, t);
}

/// What one frame of the analyser costs through the C interface while a
/// sound plays: `cargo test --release -p totems-ffi bench_spectrum_frame --
/// --ignored --nocapture`.
#[test]
#[ignore]
fn bench_spectrum_frame() {
    let (dir, t, sound) = rig("spectrum-bench");
    if !sound {
        return done(&dir, t);
    }
    let (seq, _, _) = search(t, "sweep");
    unsafe {
        totems_set_option(t, 3, 1);
        totems_spectrum_on(t, 1);
        assert_eq!(totems_play(t, seq, 0), 1);
    }
    let (mut curves, mut callouts, mut count) = ([0f32; 600], [TotemsCallout::default(); 3], 0u32);
    let since = Instant::now();
    let mut took = Vec::new();
    while took.len() < 600 {
        std::thread::sleep(Duration::from_micros(16_667));
        poll(t);
        let a = Instant::now();
        let moving = unsafe { totems_spectrum(t, since.elapsed().as_secs_f64(), 30, curves.as_mut_ptr(), callouts.as_mut_ptr(), &mut count) };
        if moving == 1 {
            took.push(a.elapsed().as_secs_f64() * 1e6);
        }
        assert!(since.elapsed() < Duration::from_secs(60), "the analyser never ran");
    }
    took.sort_by(f64::total_cmp);
    println!("one frame at 60 a second, 600 frames: median {:.1} µs, p99 {:.1} µs, most {:.1} µs", took[300], took[594], took[599]);
    unsafe { totems_stop(t) };
    done(&dir, t);
}

/// The picture the "cover" rig puts into its FLAC: a PNG by its first bytes.
fn cover() -> Vec<u8> {
    let mut p = b"\x89PNG\r\n\x1a\n".to_vec();
    p.extend((0..5000u32).map(|i| (i * 7 % 251) as u8));
    p
}

fn artwork(t: *mut Totems) -> (Option<Vec<u8>>, u32) {
    let (mut len, mut shown) = (0usize, 0u32);
    let p = unsafe { totems_artwork(t, &mut len, &mut shown) };
    if p.is_null() {
        return (None, shown);
    }
    // SAFETY: `p` and `len` are what the library just gave.
    let bytes = unsafe { std::slice::from_raw_parts(p as *const u8, len) }.to_vec();
    unsafe { totems_bytes_free(p, len) };
    (Some(bytes), shown)
}

/// Album Artwork: the selected file's picture comes back byte for byte,
/// with the selection it is of; a file without one, and no selection, give
/// none. The FLAC with a picture in it still plays at its length.
#[test]
fn the_selected_files_picture() {
    let (dir, t, sound) = rig("cover");
    assert_eq!(artwork(t).0, None, "a picture with nothing selected");
    if !sound || !dir.join("Tone 440.flac").is_file() {
        eprintln!("no afconvert or no audio output: the picture not checked");
        return done(&dir, t);
    }
    let (seq, _, names) = search(t, "tone .flac");
    assert_eq!(names, ["Tone 440.flac"]);
    assert_eq!(unsafe { totems_play(t, seq, 0) }, 1);
    let (picture, of) = artwork(t);
    assert_eq!(picture, Some(cover()));
    assert_eq!(of, poll(t).shown);
    let mut st = poll(t);
    wait("the FLAC with a picture to play", Duration::from_secs(5), || {
        st = poll(t);
        st.state == 1 && st.loading == 0 && st.position > 0.2
    });
    assert!((st.duration - 1.5).abs() < 0.01 && unsafe { totems_error(t) }.is_null(), "{st:?}");
    let (seq, _, _) = search(t, "kick");
    assert_eq!(unsafe { totems_play(t, seq, 0) }, 1);
    let (picture, next) = artwork(t);
    assert_eq!(picture, None, "a WAV's picture");
    assert_ne!(next, of, "the same selection after another file");
    unsafe { totems_stop(t) };
    done(&dir, t);
}

/// `totems_watch`: a poll that can't get the lock is named with the line
/// that holds it, and a thread that stops polling is named too; each is
/// followed by "it went on".
#[test]
fn a_stall_is_named() {
    let (dir, t, _) = rig("watch");
    let report = dir.parent().unwrap().join("stall.txt");
    unsafe { totems_watch(t, c(report.to_str().unwrap()).as_ptr()) };
    let said = || std::fs::read_to_string(&report).unwrap_or_default();
    let polling = |most: Duration, done: &dyn Fn() -> bool| {
        let since = Instant::now();
        while !done() {
            assert!(since.elapsed() < most, "timed out: {:?}", said());
            poll(t);
            std::thread::sleep(Duration::from_millis(33));
        }
    };
    // Polled as the app does: nothing to say.
    let since = Instant::now();
    polling(Duration::from_secs(10), &|| since.elapsed() > Duration::from_millis(2600));
    assert_eq!(said(), "");
    // Another call holds the lock: poll waits for it.
    let me = unsafe { &*t };
    let held = me.lock();
    let line = line!() - 1;
    let at = t as usize;
    let waiting = std::thread::spawn(move || poll(at as *mut Totems));
    wait("the held lock named", Duration::from_secs(10), || said().contains("has not returned"));
    let first = said();
    assert!(first.contains("waiting for the lock") && first.contains(&format!("tests.rs:{line}")), "{first}");
    drop(held);
    waiting.join().unwrap();
    polling(Duration::from_secs(10), &|| said().lines().count() == 2);
    assert!(said().ends_with("it went on\n"), "{:?}", said());
    // No poll at all: the caller is busy somewhere else.
    wait("the missing polls named", Duration::from_secs(10), || said().lines().count() == 3);
    assert!(said().lines().nth(2).unwrap().contains("no totems_poll for"), "{:?}", said());
    polling(Duration::from_secs(10), &|| said().lines().count() == 4);
    done(&dir, t);
}

/// FLAC goes through the same engine: macOS's encoder writes one from a
/// demo sound, and it plays with the WAV's length and the WAV's peaks (it
/// is lossless). Not checked where there is no `afconvert`.
#[test]
fn a_flac_plays() {
    let (dir, t, sound) = rig("flac");
    if !dir.join("Tone 440.flac").is_file() {
        eprintln!("no afconvert: FLAC not checked");
        return done(&dir, t);
    }
    let (seq, _, names) = search(t, "tone .flac");
    assert_eq!(names, ["Tone 440.flac"]);
    if !sound {
        return done(&dir, t);
    }
    assert_eq!(unsafe { totems_play(t, seq, 0) }, 1);
    let mut st = poll(t);
    wait("the FLAC to start", Duration::from_secs(5), || {
        st = poll(t);
        st.state == 1 && st.loading == 0 && st.position > 0.2
    });
    assert!((st.duration - 1.5).abs() < 0.01, "{st:?}");
    assert!(unsafe { totems_error(t) }.is_null());
    let mut cols = [0f32; 200];
    let mut loud = [0f32; 100];
    let mut w = TotemsWave::default();
    wait("the FLAC's waveform", Duration::from_secs(5), || {
        unsafe { totems_wave(t, cols.as_mut_ptr(), loud.as_mut_ptr(), 100, &mut w) };
        w.done == 1
    });
    assert_eq!((w.filled, w.failed), (100, 0), "{w:?}");
    assert!(cols[..196].chunks(2).all(|c| (c[0] + 0.4).abs() < 0.01 && (c[1] - 0.4).abs() < 0.01), "{cols:?}");
    // How loud: a sine's RMS is its peak over the root of 2.
    assert!(loud[..98].iter().all(|l| (l - 0.4 / 2f32.sqrt()).abs() < 0.01), "{loud:?}");
    unsafe { totems_stop(t) };
    done(&dir, t);
}

#[test]
fn search_then_play_through_the_c_interface() {
    let (dir, t, sound) = rig("play");

    assert_eq!(search(t, "").2.len(), 5);
    assert_eq!(search(t, "kick").2, ["Kick 808.wav"]);
    // Folders are searched with either slash, as on Windows.
    for q in ["drums/", r"\drums\", r"drums\hat"] {
        assert_eq!(search(t, q).2, ["Hat.wav"], "{q}");
    }
    assert!(lines(unsafe { totems_search(t, c("regex:(").as_ptr(), 100) })[0].starts_with("error\t"));
    // Rows are asked for a few at a time.
    let (seq, _, names) = search(t, "");
    assert_eq!(lines(unsafe { totems_rows(t, seq, 3, 100) }).iter().map(|l| l.split('\t').next().unwrap()).collect::<Vec<_>>(), names[3..]);
    assert!(unsafe { totems_rows(t, seq + 1, 0, 100) }.is_null(), "another search's rows");
    assert_eq!(unsafe { totems_play(t, seq, 99) }, 0, "a row the search never gave");
    assert_eq!(unsafe { totems_play(t, seq + 1, 0) }, 0, "a row of another search");

    let (seq, _, _) = search(t, "tone");
    if !sound {
        return done(&dir, t);
    }
    assert_eq!(unsafe { totems_play(t, seq, 0) }, 1);
    let mut st = poll(t);
    wait("the sound to start", Duration::from_secs(5), || {
        st = poll(t);
        st.state == 1 && st.loading == 0 && st.position > 0.2
    });
    assert!((st.duration - 1.5).abs() < 0.01, "{st:?}");
    assert_eq!((st.row, st.seq, shown(t).as_str()), (0, seq, "Tone 440.wav"));
    assert!(unsafe { totems_error(t) }.is_null());
    // The waveform: 100 columns of a 0.4 tone (0.5, times the 0.8 of the demo files).
    let mut cols = [0f32; 200];
    let mut loud = [0f32; 100];
    let mut w = TotemsWave::default();
    wait("the waveform", Duration::from_secs(5), || {
        unsafe { totems_wave(t, cols.as_mut_ptr(), loud.as_mut_ptr(), 100, &mut w) };
        w.done == 1
    });
    assert_eq!((w.filled, w.failed), (100, 0), "{w:?}");
    assert!((w.duration - 1.5).abs() < 0.01, "{w:?}");
    assert!(cols[..196].chunks(2).all(|c| (c[0] + 0.4).abs() < 0.01 && (c[1] - 0.4).abs() < 0.01), "{cols:?}");
    // How loud: a sine's RMS is its peak over the root of 2.
    assert!(loud[..98].iter().all(|l| (l - 0.4 / 2f32.sqrt()).abs() < 0.01), "{loud:?}");
    // Pause holds the position; going on moves it again.
    unsafe { totems_toggle_pause(t) };
    let held = poll(t).position;
    std::thread::sleep(Duration::from_millis(150));
    st = poll(t);
    assert_eq!(st.state, 2);
    assert!((st.position - held).abs() < 0.03, "moved while paused: {held} -> {}", st.position);
    unsafe { totems_seek(t, 1.2) };
    unsafe { totems_toggle_pause(t) };
    wait("the seek", Duration::from_secs(5), || {
        st = poll(t);
        st.state == 1 && st.position > 1.25
    });
    wait("the sound to end", Duration::from_secs(5), || poll(t).state == 3);
    // Stopped, the file is still the one shown: play starts it again, a seek plays from there.
    unsafe { totems_stop(t) };
    assert_eq!(poll(t).state, 0);
    unsafe { totems_toggle_pause(t) };
    wait("play after stop", Duration::from_secs(5), || {
        st = poll(t);
        st.state == 1 && st.loading == 0
    });
    unsafe { totems_stop(t) };
    unsafe { totems_seek(t, 1.0) };
    wait("a seek after stop", Duration::from_secs(5), || {
        st = poll(t);
        st.state == 1 && st.position > 1.05
    });
    done(&dir, t);
}

/// The order the user gives a playlist: each row of a playlist view says
/// its place, a row is put where another is and the file on the disk
/// follows; by name the rows are sorted and the places stay the playlist's.
#[test]
fn a_playlist_in_the_order_given() {
    let (dir, t, _) = rig("order");
    let file = |name: &str| std::fs::read_to_string(dir.join("Playlists").join(name)).unwrap_or_default();
    let saved = |name: &str, text: &str| wait(&format!("{name} saved as {text:?}, was {:?}", file(name)), Duration::from_secs(5), || file(name) == text);
    let add = |name: &str, all: bool| unsafe { totems_playlist_add(t, c(name).as_ptr(), all as i32) };
    let places = |q: &str| -> Vec<String> { lines(unsafe { totems_search(t, c(q).as_ptr(), 100) })[1..].iter().map(|l| l.split('\t').nth(2).unwrap_or("none").to_owned()).collect() };
    // Mix: Tone, Kick. Four: all four, by name.
    let (seq, _, _) = search(t, "");
    assert_eq!(unsafe { totems_play(t, seq, 3) }, 1);
    assert_eq!(add("Mix", false), 1);
    assert_eq!(unsafe { totems_play(t, seq, 0) }, 1);
    assert_eq!(add("Mix", false), 1);
    unsafe { totems_stop(t) };
    assert_eq!(add("Four", true), 1);
    assert_eq!(places("kick"), ["none"], "a place outside a playlist view");
    assert_eq!(places("pl:mix"), ["1", "2"]);

    let (seq, _, names) = search(t, "pl:four");
    assert_eq!(names, ["Kick 808.wav", "Snare Noise.wav", "Sweep Up.wav", "Tone 440.wav"]);
    // The kick is selected: it stays selected wherever it goes.
    assert_eq!(poll(t).row, 0);
    assert_eq!(unsafe { totems_playlist_move_to(t, seq, 3, 0) }, 1);
    let (seq, _, names) = search(t, "pl:four");
    assert_eq!(names, ["Tone 440.wav", "Kick 808.wav", "Snare Noise.wav", "Sweep Up.wav"]);
    assert_eq!(poll(t).row, 1);
    assert_eq!(unsafe { totems_playlist_move_to(t, seq, 0, 2) }, 1);
    let (seq, _, names) = search(t, "pl:four");
    assert_eq!(names, ["Kick 808.wav", "Snare Noise.wav", "Tone 440.wav", "Sweep Up.wav"]);
    // Another search's rows, a row to itself, a row that isn't there.
    assert_eq!(unsafe { totems_playlist_move_to(t, seq + 9, 0, 3) }, 0);
    assert_eq!(unsafe { totems_playlist_move_to(t, seq, 1, 1) }, 0);
    assert_eq!(unsafe { totems_playlist_move_to(t, seq, 1, 99) }, 0);
    assert_eq!(search(t, "pl:four").2, names);
    saved("Four.m3u8", "#EXTM3U\r\n../Kick 808.wav\r\n../Snare Noise.wav\r\n../Tone 440.wav\r\n../Sweep Up.wav\r\n");

    unsafe { totems_playlist_order(t, 1) };
    let (seq, _, names) = search(t, "pl:four");
    assert_eq!(names, ["Kick 808.wav", "Snare Noise.wav", "Sweep Up.wav", "Tone 440.wav"]);
    assert_eq!(places("pl:four"), ["1", "2", "4", "3"]);
    assert_eq!(unsafe { totems_playlist_move_to(t, seq, 0, 3) }, 0, "by name nothing moves");
    assert_eq!(places("pl:four"), ["1", "2", "4", "3"]);
    // Nor by Move Down: the kick (selected) and the snare kept their places.
    assert_eq!(poll(t).row, 0);
    unsafe { totems_playlist_move(t, 0) };
    assert_eq!(places("pl:four"), ["1", "2", "4", "3"], "Move Down by name changed the playlist");
    // Two playlists in one view (a file is one row, however many hold it):
    // its place in the first that does. Kick and Tone are Mix's.
    assert_eq!(places("pl:mix;four"), ["2", "2", "4", "1"]);
    unsafe { totems_playlist_order(t, 0) };
    assert_eq!(places("pl:four"), ["1", "2", "3", "4"]);
    // More rows, asked for later, say their places too.
    let (seq, _, _) = search(t, "pl:four");
    let more: Vec<String> = lines(unsafe { totems_rows(t, seq, 2, 5) }).iter().map(|l| l.split('\t').step_by(2).collect::<Vec<_>>().join(" ")).collect();
    assert_eq!(more, ["Tone 440.wav 3", "Sweep Up.wav 4"]);
    done(&dir, t);
}

/// Playlists as the desktop keeps them: add, a `pl:` search in the
/// playlist's order, move, remove and put back; one made elsewhere is
/// read; and all of them still find their files after the folder has
/// moved, as an iPhone app's does.
#[test]
fn playlists_through_the_c_interface() {
    let (dir, t, _) = rig("lists");
    let file = |name: &str| std::fs::read_to_string(dir.join("Playlists").join(name)).unwrap_or_default();
    let saved = |name: &str, text: &str| wait(&format!("{name} saved as {text:?}, was {:?}", file(name)), Duration::from_secs(5), || file(name) == text);
    let add = |name: &str, all: bool| unsafe { totems_playlist_add(t, c(name).as_ptr(), all as i32) };

    // The names, in name order: Kick 808, Snare Noise, Sweep Up, Tone 440.
    let (seq, lists, names) = search(t, "");
    assert_eq!((names.len(), lists.len()), (4, 0));
    assert_eq!(add("Mix", false), 0, "no file selected yet");
    assert_eq!(notice(t), "info\tPlay a file first");
    assert_eq!(unsafe { totems_play(t, seq, 3) }, 1);
    assert_eq!((add(" Mix? ", false), notice(t).as_str()), (1, "info\tAdded to Mix"));
    assert_eq!(unsafe { totems_play(t, seq, 0) }, 1);
    assert_eq!((add("mix", false), notice(t).as_str()), (1, "info\tAdded to Mix"));
    assert_eq!((add("MIX", false), notice(t).as_str()), (1, "info\tAlready in Mix"));
    assert_eq!(add(" ? ", false), 0, "no name");
    unsafe { totems_stop(t) };
    // Written from the playlists' folder.
    saved("Mix.m3u8", "#EXTM3U\r\n../Tone 440.wav\r\n../Kick 808.wav\r\n");
    assert_eq!(lines(unsafe { totems_playlists(t) })[1..], ["Mix\t2\tpl:Mix "]);

    // Its own order; the selected file (the kick) is its second row.
    let (seq, lists, names) = search(t, "pl:mix");
    assert_eq!((lists, names), (vec!["Mix".to_string()], vec!["Tone 440.wav".to_string(), "Kick 808.wav".to_string()]));
    let st = poll(t);
    assert_eq!((st.seq, st.row, st.undo), (seq, 1, 0));
    // Move it up: the rows are the new ones at once.
    unsafe { totems_playlist_move(t, 1) };
    let st = poll(t);
    assert_eq!((st.seq, st.row), (seq + 1, 0));
    assert_eq!(search(t, "pl:mix").2, ["Kick 808.wav", "Tone 440.wav"]);
    unsafe { totems_playlist_move(t, 1) }; // the first row stays
    unsafe { totems_playlist_move(t, 0) };
    unsafe { totems_playlist_move(t, 0) }; // the last row stays
    assert_eq!(search(t, "pl:mix").2, ["Tone 440.wav", "Kick 808.wav"]);
    unsafe { totems_playlist_move(t, 1) };
    saved("Mix.m3u8", "#EXTM3U\r\n../Kick 808.wav\r\n../Tone 440.wav\r\n");

    // Take it out, and put it back where it was.
    unsafe { totems_playlist_remove(t) };
    assert_eq!(notice(t), "info\tRemoved from Mix");
    let st = poll(t);
    assert_eq!((st.row, st.undo), (-1, 1));
    assert_eq!(search(t, "pl:mix").2, ["Tone 440.wav"]);
    unsafe { totems_playlist_remove(t) }; // not in the list: nothing to take out
    assert_eq!(search(t, "pl:mix").2, ["Tone 440.wav"]);
    unsafe { totems_playlist_undo(t) };
    assert_eq!(notice(t), "info\tPut back");
    assert_eq!(search(t, "pl:mix").2, ["Kick 808.wav", "Tone 440.wav"]);
    let st = poll(t);
    assert_eq!((st.row, st.undo), (0, 0));

    // Several at once: ticked in two searches, added in the order ticked.
    let tick = |seq: u32, row: u32| unsafe { totems_select(t, seq, row) };
    let ticked = |seq: u32| lines(unsafe { totems_selected(t, seq) }).join(",");
    let (seq, _, _) = search(t, "");
    assert_eq!((tick(seq, 3), shown(t).as_str()), (1, "Tone 440.wav"), "a tick plays the file");
    assert_eq!((tick(seq, 1), tick(seq, 2), tick(seq, 2)), (1, 1, 0), "and a second touch takes it off");
    assert_eq!((tick(seq, 99), tick(seq + 1, 0)), (-1, -1));
    assert_eq!((poll(t).selected, ticked(seq).as_str()), (2, "1,3"));
    let (seq, _, _) = search(t, "kick");
    assert_eq!(ticked(seq), "", "none of the ticked files is in this search");
    assert_eq!(tick(seq, 0), 1);
    assert_eq!(poll(t).selected, 3);
    assert_eq!((add("Three", false), notice(t).as_str()), (1, "info\tAdded 3 to Three"));
    assert_eq!(poll(t).selected, 0, "the ticks are cleared");
    assert_eq!(search(t, "pl:three").2, ["Tone 440.wav", "Snare Noise.wav", "Kick 808.wav"]);
    // Two of them out in one go, and back with one undo.
    let (seq, _, _) = search(t, "pl:three");
    assert_eq!((tick(seq, 0), tick(seq, 2)), (1, 1));
    unsafe { totems_playlist_remove(t) };
    assert_eq!(notice(t), "info\tRemoved 2 from Three");
    assert_eq!((poll(t).selected, search(t, "pl:three").2), (0, vec!["Snare Noise.wav".to_string()]));
    unsafe { totems_playlist_undo(t) };
    assert_eq!(search(t, "pl:three").2, ["Tone 440.wav", "Snare Noise.wav", "Kick 808.wav"]);
    assert_eq!(poll(t).undo, 0, "one step");
    unsafe { totems_select(t, search(t, "").0, 0) };
    unsafe { totems_select_clear(t) };
    assert_eq!(poll(t).selected, 0);
    unsafe { totems_stop(t) };

    // Every result at once.
    search(t, "sweep | snare");
    assert_eq!((add("Two", true), notice(t).as_str()), (1, "info\tAdded 2 to Two"));
    assert_eq!(search(t, "pl:two").2, ["Snare Noise.wav", "Sweep Up.wav"]);
    assert_eq!(search(t, "pl:").2.len(), 4, "every playlist, each file once");
    saved("Two.m3u8", "#EXTM3U\r\n../Snare Noise.wav\r\n../Sweep Up.wav\r\n");

    // One made elsewhere (copied in with the Files app), a file of it gone.
    std::fs::write(dir.join("Playlists").join("Other.m3u8"), "../Sweep Up.wav\n../Gone.wav\n").unwrap();
    let before = poll(t).playlists;
    unsafe { totems_playlists_reload(t) };
    wait("the new playlist", Duration::from_secs(5), || poll(t).playlists != before);
    assert_eq!(lines(unsafe { totems_playlists(t) })[1..], ["Mix\t2\tpl:Mix ", "Other\t2\tpl:Other ", "Three\t3\tpl:Three ", "Two\t2\tpl:Two "]);
    let other = lines(unsafe { totems_search(t, c("pl:other").as_ptr(), 100) });
    assert!(other[0].starts_with("ok\t1\t") && other[0].ends_with("\t1\tOther"), "one found, one missing: {other:?}");

    // The folder moves (another install): the playlists still find their files.
    unsafe { totems_free(t) };
    let moved = dir.parent().unwrap().join("Moved");
    std::fs::rename(&dir, &moved).unwrap();
    let t = unsafe { totems_start(c(moved.to_str().unwrap()).as_ptr()) };
    wait("the index there", Duration::from_secs(10), || {
        let st = poll(t);
        st.scanning == 0 && st.files == 4 && st.playlists_ready == 1
    });
    assert_eq!(search(t, "pl:mix").2, ["Kick 808.wav", "Tone 440.wav"]);
    assert_eq!(search(t, "pl:two").2, ["Snare Noise.wav", "Sweep Up.wav"]);
    done(&moved, t);
}

/// What plays when a file ends, as on the desktop: nothing; with Autoplay
/// Next the next row; in a playlist view Loop Playlist goes round and
/// Shuffle Playlist plays each file once; Loop wins. And the Next and
/// Previous buttons.
#[test]
fn what_plays_next() {
    let (dir, t, sound) = rig("next");
    if !sound {
        return done(&dir, t);
    }
    let option = |which: u32, on: bool| unsafe { totems_set_option(t, which, on as i32) };
    let (autoplay_next, shuffle, loop_playlist, looping) = (0, 1, 2, 3);
    let playing = |what: &str, name: &str| {
        wait(&format!("{what}: {name} playing, was {} {:?}", shown(t), poll(t)), Duration::from_secs(6), || {
            let st = poll(t);
            st.state == 1 && st.loading == 0 && shown(t) == name
        })
    };
    let ended = |what: &str| wait(what, Duration::from_secs(6), || poll(t).state == 3);
    // Nothing follows: not at once, and not a third of a second later.
    let stays = |what: &str, name: &str| {
        ended(what);
        std::thread::sleep(Duration::from_millis(300));
        let st = poll(t);
        assert_eq!((st.state, shown(t).as_str()), (3, name), "{what}");
    };

    // Kick 808 (0.6 s), Snare Noise (0.4 s), Sweep Up (2 s), Tone 440 (1.5 s).
    let (seq, _, _) = search(t, "");
    unsafe { totems_play(t, seq, 1) };
    stays("no Autoplay Next", "Snare Noise.wav");
    // Switched on now, it doesn't go on from a file that has ended.
    option(autoplay_next, true);
    stays("Autoplay Next ticked later", "Snare Noise.wav");

    unsafe { totems_play(t, seq, 0) };
    playing("the first", "Kick 808.wav");
    playing("Autoplay Next", "Snare Noise.wav");
    assert_eq!(poll(t).row, 1);
    playing("Autoplay Next again", "Sweep Up.wav");
    // A finger on the waveform holds it at the end.
    unsafe { totems_hold(t, 1) };
    unsafe { totems_seek(t, 1.9) };
    stays("held", "Sweep Up.wav");
    unsafe { totems_hold(t, 0) };
    playing("let go", "Tone 440.wav");
    // The last row is the end; Loop Playlist is for playlist views.
    option(loop_playlist, true);
    option(shuffle, true);
    unsafe { totems_seek(t, 1.4) };
    stays("the last row", "Tone 440.wav");
    // A file that was stopped doesn't go on.
    unsafe { totems_play(t, seq, 0) };
    playing("the kick", "Kick 808.wav");
    unsafe { totems_stop(t) };
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!((poll(t).state, shown(t).as_str()), (0, "Kick 808.wav"));
    option(shuffle, false);
    option(loop_playlist, false);

    // While files are ticked nothing moves on.
    assert_eq!(unsafe { totems_select(t, seq, 1) }, 1);
    stays("a file ticked", "Snare Noise.wav");
    unsafe { totems_select_clear(t) };

    // Loop wins over Autoplay Next: the snare goes round.
    option(looping, true);
    unsafe { totems_play(t, seq, 1) };
    playing("the snare", "Snare Noise.wav");
    std::thread::sleep(Duration::from_millis(900));
    let st = poll(t);
    assert_eq!((st.state, st.row), (1, 1), "{st:?}");
    option(looping, false);
    unsafe { totems_stop(t) };

    // The buttons go by the list, and stop at its ends.
    option(autoplay_next, false);
    unsafe { totems_play(t, seq, 2) };
    unsafe { totems_step(t, 1) };
    assert_eq!(shown(t), "Tone 440.wav");
    unsafe { totems_step(t, 1) };
    assert_eq!(shown(t), "Tone 440.wav");
    for name in ["Sweep Up.wav", "Snare Noise.wav", "Kick 808.wav", "Kick 808.wav"] {
        unsafe { totems_step(t, 0) };
        assert_eq!(shown(t), name);
    }
    unsafe { totems_stop(t) };

    // A playlist of the two short ones: snare, kick.
    unsafe { totems_play(t, seq, 1) };
    assert_eq!(unsafe { totems_playlist_add(t, c("Short").as_ptr(), 0) }, 1);
    unsafe { totems_play(t, seq, 0) };
    assert_eq!(unsafe { totems_playlist_add(t, c("Short").as_ptr(), 0) }, 1);
    unsafe { totems_stop(t) };
    let (seq, _, names) = search(t, "pl:Short");
    assert_eq!(names, ["Snare Noise.wav", "Kick 808.wav"]);
    // Neither ticked: its last file is the end.
    unsafe { totems_play(t, seq, 1) };
    stays("a playlist, nothing ticked", "Kick 808.wav");
    // Loop Playlist alone: on to the next, and from the last to the first.
    option(loop_playlist, true);
    unsafe { totems_play(t, seq, 0) };
    playing("the snare", "Snare Noise.wav");
    playing("Loop Playlist: the next", "Kick 808.wav");
    playing("Loop Playlist: round to the first", "Snare Noise.wav");
    // The buttons go round too.
    unsafe { totems_step(t, 0) };
    assert_eq!(shown(t), "Kick 808.wav");
    unsafe { totems_step(t, 1) };
    assert_eq!(shown(t), "Snare Noise.wav");
    option(loop_playlist, false);
    unsafe { totems_stop(t) };

    // Shuffle Playlist: each file once, then it stops.
    option(shuffle, true);
    unsafe { totems_play(t, seq, 0) };
    playing("the snare", "Snare Noise.wav");
    playing("Shuffle Playlist: the other one", "Kick 808.wav");
    stays("Shuffle Playlist: every file has played", "Kick 808.wav");
    // Next picks as an ending does; Previous goes back the way it came.
    unsafe { totems_step(t, 1) };
    assert_eq!(shown(t), "Snare Noise.wav");
    unsafe { totems_step(t, 0) };
    assert_eq!(shown(t), "Kick 808.wav");
    unsafe { totems_stop(t) };
    option(shuffle, false);

    // The playing file is taken out of the playlist: when it ends, the
    // file that followed it plays.
    option(autoplay_next, true);
    let (seq, _, _) = search(t, "pl:Short");
    unsafe { totems_play(t, seq, 0) };
    playing("the snare", "Snare Noise.wav");
    unsafe { totems_playlist_remove(t) };
    assert_eq!(poll(t).row, -1);
    playing("after the file taken out", "Kick 808.wav");
    done(&dir, t);
}

/// Next and Previous go on from where a file that was taken out of the
/// playlist stood, not from the playlist's first file.
#[test]
fn next_and_previous_go_on_from_a_file_that_was_taken_out() {
    let (dir, t, _) = rig("removed");
    let all = ["Kick 808.wav", "Snare Noise.wav", "Sweep Up.wav", "Tone 440.wav"];
    let (seq, _, names) = search(t, "");
    assert_eq!(names, all);
    // A new playlist of all four each time; its file `at` is played, `then`
    // done with it, it is taken out, and the key pressed.
    let after = |list: &str, at: u32, forward: i32, then: &dyn Fn()| {
        search(t, "");
        assert_eq!(unsafe { totems_playlist_add(t, c(list).as_ptr(), 1) }, 1);
        let (seq, _, names) = search(t, &format!("pl:{list}"));
        assert_eq!(names, all);
        assert_eq!(unsafe { totems_play(t, seq, at) }, 1);
        then();
        unsafe { totems_playlist_remove(t) };
        assert_eq!(poll(t).row, -1, "taken out");
        unsafe { totems_step(t, forward) };
        poll(t);
        shown(t)
    };
    let nothing = || ();
    let stop = || unsafe { totems_stop(t) };
    let ended = || wait("the end", Duration::from_secs(20), || poll(t).state == 3);
    assert_eq!(after("A", 1, 1, &nothing), "Sweep Up.wav", "Next while it plays");
    assert_eq!(after("B", 1, 1, &stop), "Sweep Up.wav", "Next after Stop");
    assert_eq!(after("C", 1, 1, &ended), "Sweep Up.wav", "Next after its end, nothing going on by itself");
    assert_eq!(after("D", 2, 0, &nothing), "Snare Noise.wav", "Previous");
    assert_eq!(after("E", 3, 0, &stop), "Sweep Up.wav", "Previous from the last");
    // At the ends the keys do nothing, as with the file still there.
    assert_eq!(after("F", 0, 0, &nothing), "Kick 808.wav", "Previous from the first");
    assert_eq!(after("G", 3, 1, &nothing), "Tone 440.wav", "Next from the last");
    let _ = seq;

    // Taken out of a narrower search of the playlist, then the whole of it
    // looked at: beside its place in that one.
    search(t, "");
    assert_eq!(unsafe { totems_playlist_add(t, c("H").as_ptr(), 1) }, 1);
    for (forward, next) in [(1, "Sweep Up.wav"), (0, "Kick 808.wav")] {
        let (seq, _, names) = search(t, "pl:H snare");
        assert_eq!(names, ["Snare Noise.wav"]);
        assert_eq!(unsafe { totems_play(t, seq, 0) }, 1);
        unsafe { totems_playlist_remove(t) };
        assert!(search(t, "pl:H snare").2.is_empty());
        assert_eq!(search(t, "pl:H").2, ["Kick 808.wav", "Sweep Up.wav", "Tone 440.wav"]);
        unsafe { totems_step(t, forward) };
        assert_eq!(shown(t), next);
        unsafe { totems_playlist_undo(t) };
    }
    // Another playlist looked at meanwhile, without it (it was taken out of
    // that one above): from its first file, as ever.
    let (seq, _, _) = search(t, "pl:H");
    unsafe { totems_play(t, seq, 1) };
    unsafe { totems_playlist_remove(t) };
    search(t, "pl:B");
    unsafe { totems_step(t, 1) };
    assert_eq!(shown(t), "Kick 808.wav");
    done(&dir, t);
}

/// A file that was already on its way in when the app was opened is looked
/// at again too, and one that has gone keeps the waveform it had.
#[test]
fn a_file_half_copied_at_the_start_is_whole_later() {
    let dir: PathBuf = std::env::temp_dir().join(format!("totems-ffi-half-{}", std::process::id())).join("Documents");
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    assert_eq!(unsafe { totems_seed_demo(c(dir.to_str().unwrap()).as_ptr()) }, 4);
    let slow = dir.join("slow.wav");
    std::fs::write(&slow, [0u8; 64]).unwrap();
    // (Its folder's date is well before the start.)
    std::thread::sleep(Duration::from_millis(50));
    let t = unsafe { totems_start(c(dir.to_str().unwrap()).as_ptr()) };
    let size = || unsafe { &*t }.indexer.index().and_then(|ix| ix.find(&slow).map(|i| ix.size[i]));
    wait("the half file", Duration::from_secs(10), || size() == Some(64) && poll(t).scanning == 0);
    {
        use std::io::Write;
        std::fs::OpenOptions::new().append(true).open(&slow).unwrap().write_all(&[0u8; 936]).unwrap();
    }
    wait("the whole file", Duration::from_secs(10), || size() == Some(1000));

    let (seq, _, names) = search(t, "tone");
    assert_eq!(names, ["Tone 440.wav"]);
    assert_eq!(unsafe { totems_play(t, seq, 0) }, 1);
    let read = || {
        let (mut out, mut loud, mut w) = ([0f32; 200], [0f32; 100], TotemsWave::default());
        unsafe { totems_wave(t, out.as_mut_ptr(), loud.as_mut_ptr(), 100, &mut w) };
        w
    };
    wait("its waveform", Duration::from_secs(10), || read().done == 1);
    std::fs::remove_file(dir.join("Tone 440.wav")).unwrap();
    wait("it is gone", Duration::from_secs(10), || {
        poll(t);
        search(t, "tone").2.is_empty()
    });
    let w = read();
    assert_eq!((w.done, w.failed, w.filled), (1, 0, 100), "still the picture it had");
    done(&dir, t);
}

/// The output the system stopped on a phone is started through the C
/// interface. Here nothing stopped it: a running output, or none (no sound
/// card), is left as it is and the call says so.
#[test]
fn the_output_is_woken_through_the_c_interface() {
    let (dir, t, _) = rig("wake");
    assert_eq!(unsafe { totems_output_wake(t) }, 1, "at rest");
    let (seq, _, names) = search(t, "kick");
    assert_eq!(names, ["Kick 808.wav"]);
    assert_eq!(unsafe { totems_play(t, seq, 0) }, 1);
    assert_eq!(unsafe { totems_output_wake(t) }, 1, "while a file plays");
    assert_eq!(unsafe { totems_output_wake(std::ptr::null_mut()) }, 0, "no engine");
    done(&dir, t);
}

/// An engine started at rest plays nothing until it is woken: a file asked
/// for says it plays and stands still; woken, it plays from its start.
#[test]
fn at_rest_from_the_start_through_the_c_interface() {
    let dir: PathBuf = std::env::temp_dir().join(format!("totems-ffi-resting-{}", std::process::id())).join("Documents");
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    assert_eq!(unsafe { totems_seed_demo(c(dir.to_str().unwrap()).as_ptr()) }, 4);
    let t = unsafe { totems_start_resting(c(dir.to_str().unwrap()).as_ptr()) };
    wait("the index", Duration::from_secs(10), || {
        let st = poll(t);
        st.scanning == 0 && st.files == 4 && st.playlists_ready == 1
    });
    let sound = {
        let mut g = unsafe { &*t }.lock();
        g.player.finish_opening();
        g.player.set_volume_db(-40.0);
        g.player.device_error.is_none()
    };
    let (seq, _, names) = search(t, "sweep");
    assert_eq!(names, ["Sweep Up.wav"]);
    assert_eq!(unsafe { totems_play(t, seq, 0) }, 1);
    if sound {
        // 0.4 s of a sound 2 s long: nothing of it has gone by.
        let until = Instant::now() + Duration::from_millis(400);
        while Instant::now() < until {
            let st = poll(t);
            assert!(st.position < 0.01 && st.state != 3, "it played at rest: {} s, state {}", st.position, st.state);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(unsafe { totems_output_wake(t) }, 1);
        wait("the sweep to play once woken", Duration::from_secs(5), || {
            let st = poll(t);
            st.state == 1 && st.loading == 0 && st.position > 0.1
        });
        assert!(poll(t).position < 1.5, "it did not start from its start");
    } else {
        eprintln!("no audio output: a start at rest not checked");
    }
    assert!(unsafe { totems_start_resting(std::ptr::null()) }.is_null(), "no folder");
    done(&dir, t);
}

/// The output is put to rest and woken again through the C interface, and
/// a file plays after it as before.
#[test]
fn the_output_rests_and_wakes_through_the_c_interface() {
    let (dir, t, _) = rig("rest");
    assert_eq!(unsafe { totems_output_rest(t) }, 1, "nothing has played");
    assert_eq!(unsafe { totems_output_rest(t) }, 1, "already at rest");
    assert_eq!(unsafe { totems_output_wake(t) }, 1);
    let (seq, _, names) = search(t, "kick");
    assert_eq!(names, ["Kick 808.wav"]);
    assert_eq!(unsafe { totems_play(t, seq, 0) }, 1);
    let mut st = poll(t);
    wait("the kick to play after a rest", Duration::from_secs(5), || {
        st = poll(t);
        st.state == 1 && st.loading == 0 || st.state == 3
    });
    assert!(unsafe { totems_error(t) }.is_null());
    assert_eq!(unsafe { totems_output_rest(std::ptr::null_mut()) }, 0, "no engine");
    done(&dir, t);
}

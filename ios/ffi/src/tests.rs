use super::*;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Every start in the tests is silent (`start_in`). The analyser hears what
/// the output gets, so its tests need a little: a thousandth of full scale.
const NEARLY_SILENT: f32 = -59.0;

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
    unsafe { totems_set_volume_db(t, NEARLY_SILENT) };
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
        totems_set_volume_db(t, NEARLY_SILENT);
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

// ------------------------------------------- the waveform at once (waves.rs)

/// The first 44 bytes of a WAV: 16 bits, one channel, 44.1 kHz.
fn wav_header(data: u32) -> Vec<u8> {
    let mut h = b"RIFF".to_vec();
    h.extend((data + 36).to_le_bytes());
    h.extend(b"WAVEfmt ");
    for x in [16u32, 1 | 1 << 16, 44_100, 88_200, 2 | 16 << 16] {
        h.extend(x.to_le_bytes());
    }
    h.extend(b"data");
    h.extend(data.to_le_bytes());
    h
}

fn date(p: &Path, secs: u64) {
    let at = SystemTime::UNIX_EPOCH + Duration::from_secs(secs);
    std::fs::File::options().write(true).open(p).unwrap().set_modified(at).unwrap();
}

/// A sound of 2 s. No two `kind`s look alike, nor does any at its two ends
/// or above and below its middle line.
fn sound_file(p: &Path, kind: usize) {
    let n = 88_200;
    let mut b = wav_header(n * 2);
    for i in 0..n {
        let along = i as f32 / n as f32;
        let level = 0.1 + 0.8 * (along * (1.0 + kind as f32 * 0.37)).fract();
        let x = level * (i as f32 * 0.05).sin();
        let x = if x < 0.0 { x * 0.6 } else { x };
        b.extend(((x * 32_767.0) as i16).to_le_bytes());
    }
    std::fs::write(p, b).unwrap();
    date(p, 1_500_000_000 + kind as u64);
}

/// A WAV of `mb` million bytes of silence, which takes no room on the disk
/// and a while to read.
fn long_file(p: &Path, mb: u32) {
    use std::io::Write;
    let mut f = std::fs::File::create(p).unwrap();
    f.write_all(&wav_header(mb * 1_000_000)).unwrap();
    f.set_len(44 + mb as u64 * 1_000_000).unwrap();
    drop(f);
    date(p, 1_500_000_000);
}

/// The same file with the size and date it had, and nothing to be heard in
/// it: from now on only a waveform that was kept shows its sound.
fn silence(p: &Path) {
    let was = std::fs::metadata(p).unwrap().modified().unwrap();
    let mut b = std::fs::read(p).unwrap();
    b[44..].fill(0);
    std::fs::write(p, b).unwrap();
    std::fs::File::options().write(true).open(p).unwrap().set_modified(was).unwrap();
}

/// A folder for sounds, and one beside it for kept waveforms.
fn two_folders(tag: &str) -> (PathBuf, PathBuf) {
    let top = std::env::temp_dir().join(format!("totems-ffi-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    let dir = top.join("Documents");
    std::fs::create_dir_all(&dir).unwrap();
    (dir, top.join("waves"))
}

/// The engine on `dir`, once it has the `files` files in it. Its output is
/// at rest: nothing sounds. (Files are read ahead in the default class.)
fn open(dir: &Path, kept: &Path, files: u32, front: bool) -> *mut Totems {
    open_in(dir, kept, files, front, 0x15)
}

fn open_in(dir: &Path, kept: &Path, files: u32, front: bool, class: u32) -> *mut Totems {
    let t = Box::into_raw(Box::new(start_in(dir, true, kept.to_path_buf(), class)));
    unsafe { totems_front(t, front as i32) };
    wait("the index", Duration::from_secs(30), || {
        let st = poll(t);
        st.scanning == 0 && st.files == files
    });
    t
}

fn touch(t: *mut Totems, name: &str) {
    let (seq, _, names) = search(t, name);
    let row = names.iter().position(|n| n == name).unwrap();
    assert_eq!(unsafe { totems_play(t, seq, row as u32) }, 1);
}

/// One call of `totems_wave`, for as many columns as an iPhone 12 Pro's strip.
fn ask(t: *mut Totems) -> (TotemsWave, Vec<f32>) {
    let (mut out, mut loud, mut w) = (vec![0f32; 2340], vec![0f32; 1170], TotemsWave::default());
    unsafe { totems_wave(t, out.as_mut_ptr(), loud.as_mut_ptr(), 1170, &mut w) };
    out.extend(loud);
    (w, out)
}

/// Asked for as the app does, until it is done.
fn ask_until_done(t: *mut Totems) -> (TotemsWave, Vec<f32>) {
    let mut got = ask(t);
    wait("the waveform", Duration::from_secs(60), || {
        poll(t);
        got = ask(t);
        got.0.done == 1
    });
    got
}

/// No column is half a pixel away on a strip of 1,200.
fn same_picture(a: &[f32], b: &[f32]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a - b).abs() <= 0.5 / 600.0)
}

/// Whether `path`'s waveform is on the disk, whole.
fn is_kept(kept: &Path, dir: &Path, path: &Path) -> bool {
    waves::stamp_of(path).is_some_and(|stamp| Kept::new(kept.to_path_buf(), dir).load(path, stamp).is_some())
}

fn in_folder(kept: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(kept).into_iter().flatten().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
    names.sort();
    names
}

/// The files that were taken in hand to be read ahead, in that order.
fn begun(t: *mut Totems) -> Vec<String> {
    let did = unsafe { &*t }.lock().ahead.did.clone();
    let begun = did.begun.lock().unwrap();
    begun.iter().map(|p| p.file_name().unwrap().to_str().unwrap().to_owned()).collect()
}

/// The thread that reads ahead stands still, for a second and with the app
/// polling all along: nothing wakes it, and it doesn't go round by itself.
fn stands_still(t: *mut Totems) {
    let turns = || unsafe { &*t }.lock().ahead.did.turns.load(SeqCst);
    wait("a second without a turn", Duration::from_secs(60), || {
        let (was, since) = (turns(), Instant::now());
        while since.elapsed() < Duration::from_secs(1) {
            poll(t);
            std::thread::sleep(Duration::from_millis(33));
        }
        turns() == was
    });
}

/// It reads nothing ahead, because the disk took no more.
fn full(t: *mut Totems) -> bool {
    unsafe { &*t }.lock().ahead.did.full.load(SeqCst)
}

fn to_the_front_again(t: *mut Totems) {
    unsafe { totems_front(t, 0) };
    wait("the front left", Duration::from_secs(60), || !full(t));
    unsafe { totems_front(t, 1) };
}

/// A waveform that was read once is whole with the first call after a
/// touch, in another run of the app and after the app's folder has moved
/// (each update of the app moves it on an iPhone), and it is the picture and
/// the length the file had when it was read.
#[test]
fn a_kept_waveform_is_there_with_the_first_call() {
    let (dir, kept) = two_folders("kept");
    std::fs::create_dir(dir.join("Sub")).unwrap();
    for (i, name) in ["one.wav", "Sub/two.wav"].iter().enumerate() {
        sound_file(&dir.join(name), i);
    }
    // Not in front: nothing is read but what is touched.
    let t = open(&dir, &kept, 2, false);
    let mut read = Vec::new();
    for name in ["one.wav", "two.wav"] {
        touch(t, name);
        read.push(ask_until_done(t).1);
    }
    assert!(!same_picture(&read[0], &read[1]), "two sounds that look alike prove nothing");
    wait("both kept", Duration::from_secs(60), || is_kept(&kept, &dir, &dir.join("one.wav")) && is_kept(&kept, &dir, &dir.join("Sub").join("two.wav")));
    assert_eq!((begun(t), in_folder(&kept).len()), (vec![], 2));
    unsafe { totems_free(t) };

    silence(&dir.join("one.wav"));
    silence(&dir.join("Sub/two.wav"));
    let moved = dir.with_file_name("Moved");
    std::fs::rename(&dir, &moved).unwrap();
    let t = open(&moved, &kept, 2, false);
    for (name, read) in ["one.wav", "two.wav"].iter().zip(&read) {
        touch(t, name);
        let (w, picture) = ask(t);
        assert_eq!((w.done, w.failed, w.filled), (1, 0, 1170), "{name}: the first call");
        assert!(same_picture(&picture, read), "{name}: another picture");
        assert_eq!(w.duration, 2.0, "{name}");
    }
    done(&moved, t);
}

/// What is not to the byte what was written counts as not there: cut short
/// anywhere, any byte changed, longer, of another format, another size or
/// date, another file; also where the checksum is right.
#[test]
fn only_a_whole_kept_waveform_counts() {
    let (dir, folder) = two_folders("damaged");
    let kept = Kept::new(folder.clone(), &dir);
    let (path, stamp) = (dir.join("Sub/a sound.wav"), (1234u64, 1_500_000_000i64));
    let peaks: Vec<(f32, f32)> = (0..40).map(|i| (-0.01 * i as f32, 0.02 * i as f32)).collect();
    let power: Vec<f32> = (0..40).map(|i| (0.01 * i as f32).powi(2)).collect();
    let good = kept.bytes(&path, stamp, 640, 44_100, &peaks, &power);
    let file = kept.file(kept.name(&path, stamp));
    std::fs::create_dir_all(&folder).unwrap();
    let load = |bytes: &[u8]| {
        std::fs::write(&file, bytes).unwrap();
        kept.load(&path, stamp)
    };
    assert!(kept.load(&path, stamp).is_none(), "nothing there yet");
    assert!(load(&good).is_some_and(|p| (p.frames, p.rate) == (640, 44_100)));
    for n in 0..good.len() {
        assert!(load(&good[..n]).is_none(), "the first {n} of {} bytes", good.len());
    }
    for i in 0..good.len() {
        for bit in [0, 4, 7] {
            let mut bad = good.clone();
            bad[i] ^= 1 << bit;
            assert!(load(&bad).is_none(), "bit {bit} of byte {i}");
        }
    }
    assert!(load(&[&good[..], &[0]].concat()).is_none(), "a byte more");
    // With the checksum put right: another format, no blocks, more blocks
    // than there are (and than any memory holds), another size, date, path.
    let sealed = |change: &dyn Fn(&mut Vec<u8>)| {
        let mut b = good[..good.len() - 8].to_vec();
        change(&mut b);
        let sum = waves::sum(&b);
        b.extend(sum.to_le_bytes());
        b
    };
    assert!(load(&sealed(&|_| ())).is_some());
    assert!(load(&sealed(&|b| b[7] += 1)).is_none(), "another format");
    assert!(load(&sealed(&|b| b[36..40].fill(255))).is_none(), "4,294,967,295 blocks");
    assert!(load(&sealed(&|b| {
        b.truncate(b.len() - 160);
        b[36..40].fill(0);
    }))
    .is_none(), "no blocks");
    assert!(load(&sealed(&|b| b[8] += 1)).is_none(), "another size");
    assert!(load(&sealed(&|b| b[16] += 1)).is_none(), "another date");
    assert!(load(&sealed(&|b| b[40] += 1)).is_none(), "another path");
    // Its own name says as much.
    std::fs::write(&file, &good).unwrap();
    assert!(kept.load(&path, (1235, stamp.1)).is_none() && kept.load(&path, (stamp.0, stamp.1 + 1)).is_none());
    assert!(kept.load(&dir.join("a sound.wav"), stamp).is_none());
    // 4 GB of nothing: looked at no further than a kept waveform can go.
    std::fs::File::create(&file).unwrap().set_len(4_000_000_000).unwrap();
    let since = Instant::now();
    assert!(kept.load(&path, stamp).is_none() && since.elapsed() < Duration::from_millis(500), "{:?}", since.elapsed());
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

/// However many columns are asked for, none is half a pixel away from what
/// the core's own blocks give on a strip of 1,200 pixels, its loudness as
/// the app draws it (times 1.4) neither. Blocks of every kind: silence,
/// whispers, full scale, and what a file of floats can hold beyond that.
#[test]
fn a_kept_waveform_draws_the_same_picture() {
    let (dir, folder) = two_folders("picture");
    let (kept, path, stamp) = (Kept::new(folder, &dir), dir.join("a.wav"), (1, 1));
    let mut x = 88_172_645_463_325_252u64;
    let mut random = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x >> 40) as f32 / (1u64 << 24) as f32
    };
    let mut most = [0f32; 3];
    for blocks in [1, 2, 3, 100, 4097, 4099, 8192] {
        for loudest in [1e-3f32, 0.3, 1.0, 1.7, 5.0, 100.0, 1e30] {
            let (mut peaks, mut power) = (Vec::new(), Vec::new());
            for _ in 0..blocks {
                // Most blocks as loud as music is, some of them as loud as it gets.
                let top = if random() < 0.9 { loudest.min(1.0) * random() } else { loudest * random() };
                let (lo, hi) = (-top * random(), top * random());
                peaks.push(if random() < 0.01 { (f32::NEG_INFINITY, f32::INFINITY) } else { (lo, hi) });
                power.push((hi.max(-lo) * random()).powi(2).min(f32::MAX));
            }
            let file = kept.file(kept.name(&path, stamp));
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            let bytes = kept.bytes(&path, stamp, 1, 1, &peaks, &power);
            // 4 bytes a block, 48 and the path: 16.4 KB for most files, 33 KB at most.
            assert_eq!(bytes.len(), blocks * 4 + 48 + "a.wav".len());
            std::fs::write(&file, bytes).unwrap();
            let picture = kept.load(&path, stamp).unwrap();
            for cols in [1, 2, 3, 7, 100, 361, 1169, 1170, 1320, 4096, 4097, 9000] {
                let (mut a, mut la, mut b, mut lb) = (vec![0f32; cols * 2], vec![0f32; cols], vec![0f32; cols * 2], vec![0f32; cols]);
                assert_eq!(waves::columns(&peaks, &power, blocks, &mut a, &mut la), cols);
                assert_eq!(picture.columns(&mut b, &mut lb), cols);
                let apart = |a: &[f32], b: &[f32], times: f32| a.iter().zip(b).map(|(a, b)| ((a * times).min(1.0) - (b * times).min(1.0)).abs() * 600.0).fold(0f32, f32::max);
                for (most, now) in most.iter_mut().zip([apart(&a, &b, 1.0), apart(&la, &lb, 1.0), apart(&la, &lb, 1.4)]) {
                    *most = most.max(now);
                }
                assert!(most.iter().all(|m| *m <= 0.5), "{blocks} blocks up to {loudest}, {cols} columns: {most:?} pixels");
            }
        }
    }
    eprintln!("at most {:.3} pixels for the peaks, {:.3} for the loudness, {:.3} for it as drawn", most[0], most[1], most[2]);
    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}

/// An MP3 of silence, a frame of 1,152 samples for each of `kbps`, and no
/// word in it on how long it is: a player guesses from its first frames.
fn mp3(p: &Path, kbps: &[usize]) {
    let table = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
    let mut b = Vec::new();
    for k in kbps {
        let index = table.iter().position(|x| x == k).unwrap() as u8;
        let end = b.len() + 144 * k * 1000 / 44_100;
        b.extend([0xff, 0xfb, index << 4, 0xc0]);
        b.resize(end, 0);
    }
    std::fs::write(p, b).unwrap();
    date(p, 1_500_000_000);
}

/// A file whose header (here: its first frames) says another length than it
/// has: with a kept waveform the first call has the true one, also while
/// the player has no word on the file, and the player has it from the first
/// moment it says any, and when the file is played again. (The header says
/// less than there is: such a waveform has more blocks than any other, near
/// the most the core makes, and must be kept all the same.)
#[test]
fn a_kept_waveform_has_the_true_length() {
    let (dir, kept) = two_folders("length");
    let file = dir.join("guess.mp3");
    let kbps: Vec<usize> = (0..30_000).map(|i| if i < 1000 { 320 } else { 32 }).collect();
    mp3(&file, &kbps);
    let truth = 30_000.0 * 1152.0 / 44_100.0;
    let says = totems_core::decode::Source::open(&file).unwrap().info.duration.unwrap();
    assert!((says - truth).abs() > 5.0, "the header is right, nothing to see here: {says} s of {truth}");

    let t = open(&dir, &kept, 1, false);
    touch(t, "guess.mp3");
    ask_until_done(t);
    wait("it is kept", Duration::from_secs(60), || is_kept(&kept, &dir, &file));
    let blocks = (std::fs::metadata(kept.join(&in_folder(&kept)[0])).unwrap().len() as usize - 48 - "guess.mp3".len()) / 4;
    assert!((7000..=8192).contains(&blocks), "{blocks} blocks");
    unsafe { totems_free(t) };

    // (With its output at rest from the start the player opens no file.)
    let t = open(&dir, &kept, 1, false);
    touch(t, "guess.mp3");
    let (w, _) = ask(t);
    assert_eq!((w.done, w.duration, poll(t).duration), (1, truth, 0.0), "the player has no word on it");
    if unsafe { totems_output_wake(t) } == 0 {
        eprintln!("no audio output: the player's own word on the length not checked");
        return done(&dir, t);
    }
    // It plays now, and then again and again, with the waveform not asked
    // for: whatever length the player says, it is the true one.
    for _ in 0..4 {
        let mut says = 0.0;
        wait("the player's word", Duration::from_secs(10), || {
            says = poll(t).duration;
            says > 0.0
        });
        assert_eq!(says, truth);
        touch(t, "guess.mp3");
    }
    assert_eq!(ask(t).0.duration, truth);
    done(&dir, t);
}

/// A file that couldn't be read is not kept as if it had been. The core
/// goes on trying it, and once it has been read it is kept.
#[cfg(unix)]
#[test]
fn a_file_that_failed_is_not_kept() {
    use std::os::unix::fs::PermissionsExt;
    let (dir, kept) = two_folders("failed");
    let (junk, locked) = (dir.join("junk.wav"), dir.join("locked.wav"));
    std::fs::write(&junk, [7u8; 5000]).unwrap();
    sound_file(&locked, 1);
    let lock = |mode: u32| std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(mode)).unwrap();
    lock(0o000);
    let t = open(&dir, &kept, 2, true);
    for name in ["junk.wav", "locked.wav"] {
        touch(t, name);
        assert_eq!(ask_until_done(t).0.failed, 1, "{name}");
    }
    // Both are tried by the reading ahead too, and nothing comes of it.
    wait("both seen to, and nothing kept", Duration::from_secs(60), || {
        let begun = begun(t);
        ["junk.wav", "locked.wav"].iter().all(|n| begun.iter().any(|b| b == n)) && in_folder(&kept).is_empty()
    });
    lock(0o644);
    wait("the core's next try", Duration::from_secs(60), || {
        let (w, _) = ask(t);
        (w.done, w.failed, w.filled) == (1, 0, 1170)
    });
    wait("it is kept", Duration::from_secs(60), || is_kept(&kept, &dir, &locked));
    done(&dir, t);
}

/// While the app is in front the files no one has touched are read ahead:
/// the rows after the selected one, those before it, then the rest; and
/// what is copied in later. Each is then there with the first call. When
/// there is nothing left to read, nothing wakes the thread that read.
#[test]
fn files_are_read_ahead_and_the_next_rows_first() {
    let (dir, kept) = two_folders("ahead");
    let names: Vec<String> = (0..6).map(|i| format!("list {i}.wav")).chain((0..3).map(|i| format!("a other {i}.wav"))).collect();
    for (i, name) in names.iter().enumerate() {
        sound_file(&dir.join(name), i);
    }
    let t = open(&dir, &kept, 9, false);
    let (seq, _, rows) = search(t, "list");
    assert_eq!(rows, names[..6]);
    assert_eq!(unsafe { totems_play(t, seq, 2) }, 1);
    ask_until_done(t);
    wait("the selected file kept", Duration::from_secs(60), || is_kept(&kept, &dir, &dir.join("list 2.wav")));
    poll(t);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!((begun(t), in_folder(&kept).len()), (vec![], 1), "read ahead while the app isn't in front");

    unsafe { totems_front(t, 1) };
    wait("all of them kept", Duration::from_secs(60), || in_folder(&kept).iter().filter(|n| n.ends_with(".wave")).count() == 9);
    assert_eq!(begun(t), ["list 3.wav", "list 4.wav", "list 5.wav", "list 0.wav", "list 1.wav", "a other 0.wav", "a other 1.wav", "a other 2.wav"]);
    // (Joined part by part: a kept wave goes by the path's bytes, and the
    // index has it with Windows' \ there.)
    let new = dir.join("Copied").join("list 7.wav");
    std::fs::create_dir(dir.join("Copied")).unwrap();
    sound_file(&new, 9);
    wait("the file copied in kept", Duration::from_secs(60), || {
        poll(t);
        is_kept(&kept, &dir, &new)
    });

    stands_still(t);
    // It holds no index then: the indexer has the newest one, and no one
    // else (the search has the one before).
    let ix = unsafe { &*t }.indexer.index().unwrap();
    wait("the index let go of", Duration::from_secs(10), || Arc::strong_count(&ix) == 2);

    for name in &names {
        silence(&dir.join(name));
    }
    let mut pictures: Vec<Vec<f32>> = Vec::new();
    for name in names.iter().filter(|n| *n != "list 2.wav") {
        touch(t, name);
        let (w, picture) = ask(t);
        assert_eq!((w.done, w.failed, w.filled), (1, 0, 1170), "{name}: the first call");
        assert!(picture.iter().any(|x| *x > 0.5) && pictures.iter().all(|p| !same_picture(p, &picture)), "{name}: not its own picture");
        pictures.push(picture);
    }
    let its = unsafe { &*t }.lock().ahead.did.clone();
    done(&dir, t);
    assert_eq!(Arc::strong_count(&its), 1, "the thread is still there");
}

/// The user's file goes before the one in hand: that is put back, nothing
/// is begun while the user's is read, and it is taken up again after. A
/// file in hand when the app leaves the front is finished, and no other
/// begun. Its place goes at once: a phone may end the app in its sleep, and
/// the next start would leave that file alone.
#[test]
fn the_users_file_goes_before_the_one_in_hand() {
    let (dir, kept) = two_folders("first");
    long_file(&dir.join("ahead.wav"), 4000);
    long_file(&dir.join("touched.wav"), 4000);
    sound_file(&dir.join("zlast.wav"), 0);
    let place = |name: &str| {
        let (kept, path) = (Kept::new(kept.clone(), &dir), dir.join(name));
        kept.file(kept.name(&path, waves::stamp_of(&path).unwrap())).with_extension("new")
    };
    let is_kept = |name: &str| is_kept(&kept, &dir, &dir.join(name));
    // The core's thread says how far it is every 40 ms.
    let said = || waves::CLASSES.lock().unwrap().iter().filter(|(of, _)| *of == dir.join("ahead.wav")).count();
    let t = open(&dir, &kept, 3, false);
    // (The index has "ahead" first, and no search has been made.)
    unsafe { totems_front(t, 1) };
    wait("a file in hand", Duration::from_secs(60), || place("ahead.wav").exists());
    touch(t, "touched.wav");
    assert_eq!(ask(t).0.done, 0, "4 GB in no time");
    wait("the file in hand put back", Duration::from_secs(60), || !place("ahead.wav").exists());
    assert!(!is_kept("ahead.wav"), "it was finished, not put back");
    let words = said();
    loop {
        // (Looked at first: then it was so before the user's file was done.)
        let (begun, said) = (begun(t), said());
        if ask(t).0.done == 1 {
            break;
        }
        assert_eq!(begun, ["ahead.wav"], "begun while the user's file was read");
        assert!(said <= words + 3, "read on beside the user's");
        poll(t);
        std::thread::sleep(Duration::from_millis(5));
    }
    // Then the row after the touched one's, which there is none of (the
    // list is that one file), and the rest from the top.
    wait("the file in hand again", Duration::from_secs(60), || place("ahead.wav").exists());
    unsafe { totems_front(t, 0) };
    wait("its place gone before it is read", Duration::from_secs(60), || !place("ahead.wav").exists() && !is_kept("ahead.wav"));
    wait("it is finished", Duration::from_secs(120), || is_kept("ahead.wav"));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(begun(t), ["ahead.wav", "ahead.wav"]);
    assert!(is_kept("touched.wav") && in_folder(&kept).len() == 2);
    unsafe { totems_front(t, 1) };
    wait("the last one", Duration::from_secs(60), || is_kept("zlast.wav"));
    done(&dir, t);
}

/// Files stepped over as soon as each was drawn are kept, every one.
#[test]
fn files_stepped_over_are_kept() {
    let (dir, kept) = two_folders("steps");
    for i in 0..30 {
        sound_file(&dir.join(format!("{i:02}.wav")), i);
    }
    let t = open(&dir, &kept, 30, false);
    let (seq, _, _) = search(t, "");
    for row in 0..30 {
        assert_eq!(unsafe { totems_play(t, seq, row) }, 1);
        while ask(t).0.done == 0 {}
    }
    wait("all kept", Duration::from_secs(60), || in_folder(&kept).iter().filter(|n| n.ends_with(".wave")).count() == 30);
    done(&dir, t);
}

/// `done` is said with the whole picture, never with less of it: the app
/// asks no more after that. Here the file is read to its end in the middle
/// of the first call.
#[test]
fn done_is_said_with_the_whole_picture() {
    let (dir, kept) = two_folders("whole");
    let file = dir.join("a.wav");
    long_file(&file, 2000);
    let t = open(&dir, &kept, 1, false);
    touch(t, "a.wav");
    let wave = unsafe { &*t }.waves.get(&file, waves::stamp_of(&file).unwrap());
    waves::BETWEEN.set(Some(Box::new(move || wait("read to its end", Duration::from_secs(60), || wave.done.load(SeqCst)))));
    let first = ask(t).0;
    assert!(first.done == 0 || first.filled == 1170, "done, with {} columns of 1170", first.filled);
    let (w, _) = ask(t);
    assert_eq!((w.done, w.failed, w.filled), (1, 0, 1170));
    done(&dir, t);
}

/// A folder that can't be written to: nothing is kept, nothing is read for
/// nothing, the reading thread doesn't go round and round, and waveforms
/// come as they did. It is tried again when the app next comes to the front.
#[test]
fn a_disk_that_takes_nothing() {
    let (dir, kept) = two_folders("full");
    for i in 0..3 {
        sound_file(&dir.join(format!("{i}.wav")), i);
    }
    std::fs::write(&kept, "a file where the folder should be").unwrap();
    let t = open(&dir, &kept, 3, true);
    wait("that seen", Duration::from_secs(60), || full(t));
    stands_still(t);
    assert_eq!(begun(t), [""; 0], "read for nothing");
    touch(t, "1.wav");
    let (w, picture) = ask_until_done(t);
    assert!((w.failed, w.filled) == (0, 1170) && picture.iter().any(|x| *x > 0.5));
    // Room again.
    std::fs::remove_file(&kept).unwrap();
    to_the_front_again(t);
    wait("the others kept", Duration::from_secs(60), || is_kept(&kept, &dir, &dir.join("0.wav")) && is_kept(&kept, &dir, &dir.join("2.wav")));
    done(&dir, t);
}

/// A disk that has room for a waveform's name and none for the rest of it:
/// that shows only once the file has been read, and then no other is read
/// for nothing.
#[test]
fn a_disk_that_is_full_when_the_file_is_read() {
    let (dir, kept) = two_folders("room");
    long_file(&dir.join("0.wav"), 2000);
    sound_file(&dir.join("1.wav"), 1);
    let own = {
        let (kept, path) = (Kept::new(kept.clone(), &dir), dir.join("0.wav"));
        kept.file(kept.name(&path, waves::stamp_of(&path).unwrap()))
    };
    let t = open(&dir, &kept, 2, true);
    wait("a file in hand", Duration::from_secs(60), || begun(t).len() == 1);
    // (A folder of that name with something in it: no file can take it.)
    std::fs::create_dir(&own).unwrap();
    std::fs::write(own.join("x"), "").unwrap();
    wait("that seen", Duration::from_secs(60), || full(t));
    assert_eq!((begun(t), in_folder(&kept).len()), (vec!["0.wav".to_owned()], 1));
    std::fs::remove_dir_all(&own).unwrap();
    to_the_front_again(t);
    wait("both kept", Duration::from_secs(60), || is_kept(&kept, &dir, &dir.join("0.wav")) && is_kept(&kept, &dir, &dir.join("1.wav")));
    done(&dir, t);
}

/// The disk is asked for a kept waveform when its file is touched, not when
/// the picture is wanted. One that doesn't answer: the first call waits a
/// moment, without the engine's lock, the next ones not at all; then the
/// file is read. Another file selected meanwhile has its own at once.
#[cfg(unix)]
#[test]
fn a_disk_that_hangs_holds_nothing_up() {
    use std::os::unix::fs::OpenOptionsExt;
    let (dir, kept) = two_folders("hangs");
    let file = dir.join("a.wav");
    for (i, name) in ["a.wav", "b.wav"].iter().enumerate() {
        sound_file(&dir.join(name), i);
    }
    let t = open(&dir, &kept, 2, false);
    touch(t, "b.wav");
    let b = ask_until_done(t).1;
    wait("b kept", Duration::from_secs(60), || is_kept(&kept, &dir, &dir.join("b.wav")));
    unsafe { totems_free(t) };
    silence(&dir.join("b.wav"));
    // Whoever reads from a pipe waits until there is something in it, or
    // it is closed at its other end.
    let pipe = {
        let kept = Kept::new(kept.clone(), &dir);
        kept.file(kept.name(&file, waves::stamp_of(&file).unwrap()))
    };
    assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    let t = open(&dir, &kept, 2, false);
    touch(t, "a.wav");
    // (O_NONBLOCK: this end opens only once the other is open.)
    let mut other_end = None;
    wait("the disk asked at the touch", Duration::from_secs(10), || {
        let flag = if cfg!(target_vendor = "apple") { 4 } else { 2048 };
        other_end = std::fs::File::options().write(true).custom_flags(flag).open(&pipe).ok();
        other_end.is_some()
    });
    let (since, at) = (Instant::now(), t as usize);
    let polls = std::thread::spawn(move || {
        std::thread::sleep(WAIT / 5);
        poll(at as *mut Totems);
        since.elapsed()
    });
    let first = std::thread::spawn(move || (ask(at as *mut Totems).0, since.elapsed()));
    wait("the first call back", Duration::from_secs(10), || first.is_finished());
    let (w, took) = first.join().unwrap();
    assert!((w.done, w.filled) == (0, 0) && took >= WAIT && took < LATE, "{took:?} {w:?}");
    assert!(polls.join().unwrap() < WAIT, "the engine's lock was held meanwhile");
    let since = Instant::now();
    assert_eq!(ask(t).0.done, 0);
    assert!(since.elapsed() < WAIT, "it waited again: {:?}", since.elapsed());
    let (w, picture) = ask_until_done(t);
    assert!((w.failed, w.filled) == (0, 1170) && picture.iter().any(|x| *x > 0.5));
    drop(other_end);
    wait("a kept, in the pipe's place", Duration::from_secs(60), || std::fs::metadata(&pipe).unwrap().is_file());
    unsafe { totems_free(t) };

    // Again, and `b` is touched during the wait. Then the disk answers.
    let answer = std::fs::read(&pipe).unwrap();
    std::fs::remove_file(&pipe).unwrap();
    assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    let t = open(&dir, &kept, 2, false);
    touch(t, "a.wav");
    let at = t as usize;
    let first = std::thread::spawn(move || ask(at as *mut Totems).0);
    wait("the call waiting", Duration::from_secs(60), || first.is_finished() || unsafe { &*t }.lock().fetch.taken());
    touch(t, "b.wav");
    std::fs::write(&pipe, answer).unwrap();
    let w = first.join().unwrap();
    assert_eq!((w.done, w.filled), (0, 0), "a picture of a file no longer shown");
    let (w, picture) = ask(t);
    assert!(w.done == 1 && same_picture(&picture, &b), "{w:?}");
    done(&dir, t);
}

/// A file that is written to while it is read ahead is not kept as it was,
/// and one that is no longer what the index says isn't begun at all: each
/// is read as it is now, once the index has that.
#[test]
fn a_file_that_changes_is_read_as_it_is_now() {
    use std::io::Write;
    let (dir, kept) = two_folders("changes");
    let file = dir.join("a.wav");
    long_file(&file, 2000);
    let now = || waves::stamp_of(&file).unwrap();
    let grow = || std::fs::File::options().append(true).open(&file).unwrap().write_all(&[0; 4]).unwrap();
    let old = Kept::new(kept.clone(), &dir);
    let kept_now = |t: *mut Totems| {
        wait("the file kept as it is now", Duration::from_secs(120), || {
            poll(t);
            is_kept(&kept, &dir, &file)
        })
    };
    let t = open(&dir, &kept, 1, true);
    wait("the file in hand", Duration::from_secs(60), || begun(t).len() == 1);
    let was = now();
    grow();
    kept_now(t);
    assert!(old.load(&file, was).is_none(), "kept with the size and date it no longer had");
    assert_eq!(begun(t).len(), 2);
    // Not in front it changes unseen. In front again, the reading would be
    // quicker than the look at the folders.
    std::fs::remove_file(old.file(old.name(&file, now()))).unwrap();
    unsafe { totems_free(t) };
    let t = open(&dir, &kept, 1, false);
    grow();
    unsafe { totems_front(t, 1) };
    kept_now(t);
    assert_eq!(begun(t).len(), 1, "read as the index had it");
    done(&dir, t);
}

/// The kept waveforms of files that are long gone go, and so does anything
/// else in the folder that is no file's: once it is 30 days old. A file's
/// own stays, however old.
#[test]
fn waveforms_of_files_long_gone_go() {
    let (dir, folder) = two_folders("gone");
    let names = ["stays.wav", "gone.wav", "gone now.wav", "rewritten.wav"];
    for (i, name) in names.iter().enumerate() {
        sound_file(&dir.join(name), i);
    }
    let kept = Kept::new(folder.clone(), &dir);
    let files: Vec<PathBuf> = names.iter().map(|n| dir.join(n)).map(|p| kept.file(kept.name(&p, waves::stamp_of(&p).unwrap()))).collect();
    let t = open(&dir, &folder, 4, true);
    wait("all kept", Duration::from_secs(60), || files.iter().all(|f| f.exists()));
    unsafe { totems_free(t) };
    std::fs::remove_file(dir.join("gone.wav")).unwrap();
    std::fs::remove_file(dir.join("gone now.wav")).unwrap();
    sound_file(&dir.join("rewritten.wav"), 7);
    let other = folder.join("something else");
    std::fs::write(&other, "x").unwrap();
    let days = |p: &Path, days: u64| {
        let at = SystemTime::now() - Duration::from_secs(days * 24 * 3600);
        std::fs::File::options().write(true).open(p).unwrap().set_modified(at).unwrap();
    };
    for f in [&files[0], &files[1], &files[3], &other] {
        days(f, 31);
    }
    days(&files[2], 29);
    let t = open(&dir, &folder, 2, true);
    wait("the old ones gone", Duration::from_secs(60), || [&files[1], &files[3], &other].iter().all(|f| !f.exists()));
    assert!(files[0].exists(), "a file's own waveform");
    assert!(files[2].exists(), "one that is 29 days old");
    // That file comes back as it was: its waveform is there, and a new
    // file beside it is the only one read. (Both come whole: a file that is
    // seen half written is begun twice.)
    wait("the rewritten one kept", Duration::from_secs(60), || is_kept(&folder, &dir, &dir.join("rewritten.wav")));
    for (name, kind) in [("gone now.wav", 2), ("new.wav", 8)] {
        let made = dir.with_file_name(name);
        sound_file(&made, kind);
        std::fs::rename(&made, dir.join(name)).unwrap();
    }
    wait("the new one kept", Duration::from_secs(60), || {
        poll(t);
        is_kept(&folder, &dir, &dir.join("new.wav"))
    });
    assert_eq!(begun(t), ["rewritten.wav", "new.wav"]);
    done(&dir, t);
}

/// While the folders are scanned the index may be half of one, and a folder
/// that can't be read makes an empty one. By neither is a file read ahead,
/// nor a kept waveform taken for one of a file long gone.
#[test]
fn half_an_index_counts_for_nothing() {
    let (dir, folder) = two_folders("scanning");
    let old = folder.join("0123456789abcdef.wave");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(&old, "x").unwrap();
    std::fs::File::options().write(true).open(&old).unwrap().set_modified(SystemTime::now() - LONG - Duration::from_secs(60)).unwrap();
    let t = open(&dir, &folder, 0, true);
    stands_still(t);
    assert!(old.exists(), "gone by an empty index");
    unsafe { totems_free(t) };

    for i in 0..3 {
        sound_file(&dir.join(format!("{i}.wav")), i);
    }
    let t = Box::into_raw(Box::new(start_in(&dir, true, folder.clone(), 0x15)));
    let ix = unsafe { &*t }.indexer.clone();
    wait("the index", Duration::from_secs(30), || !ix.scanning.load(SeqCst) && ix.index().is_some_and(|ix| ix.len() == 3));
    // Said to be scanned still, before the first poll.
    ix.scanning.store(true, SeqCst);
    stands_still(t);
    assert!(old.exists() && begun(t).is_empty(), "{:?} begun during a scan", begun(t));
    ix.scanning.store(false, SeqCst);
    wait("all kept and the old one gone", Duration::from_secs(60), || {
        poll(t);
        !old.exists() && in_folder(&folder).iter().filter(|n| n.ends_with(".wave")).count() == 3
    });
    done(&dir, t);
}

/// The app went down with a file in hand, as it does if the decoder can't
/// survive it. That file isn't read ahead at the next start, or the app
/// would go down each time it is opened; the others are. Touched, it is
/// read and kept; and after 30 days it is tried again.
#[test]
fn a_file_the_app_went_down_with_is_left_alone() {
    let (dir, folder) = two_folders("down");
    for i in 0..3 {
        sound_file(&dir.join(format!("{i}.wav")), i);
    }
    let (kept, bad) = (Kept::new(folder.clone(), &dir), dir.join("0.wav"));
    let place = kept.file(kept.name(&bad, waves::stamp_of(&bad).unwrap())).with_extension("new");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(&place, "").unwrap();
    let t = open(&dir, &folder, 3, true);
    wait("the others kept", Duration::from_secs(60), || is_kept(&folder, &dir, &dir.join("1.wav")) && is_kept(&folder, &dir, &dir.join("2.wav")));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(begun(t), ["1.wav", "2.wav"]);
    touch(t, "0.wav");
    assert_eq!(ask_until_done(t).0.failed, 0);
    wait("it is kept", Duration::from_secs(60), || is_kept(&folder, &dir, &bad) && !place.exists());
    unsafe { totems_free(t) };

    std::fs::remove_file(kept.file(kept.name(&bad, waves::stamp_of(&bad).unwrap()))).unwrap();
    std::fs::write(&place, "").unwrap();
    std::fs::File::options().write(true).open(&place).unwrap().set_modified(SystemTime::now() - LONG - Duration::from_secs(60)).unwrap();
    let t = open(&dir, &folder, 3, true);
    wait("tried again", Duration::from_secs(60), || is_kept(&folder, &dir, &bad));
    done(&dir, t);
}

/// A decoder that panics takes its thread with it, and the reading ahead
/// goes on with the next file.
#[test]
fn a_decoder_that_panics_ends_one_file() {
    let (dir, kept) = two_folders("panics");
    for (i, name) in [waves::PANICS, "z.wav"].iter().enumerate() {
        sound_file(&dir.join(name), i);
    }
    let t = open(&dir, &kept, 2, true);
    wait("the one after it kept", Duration::from_secs(60), || is_kept(&kept, &dir, &dir.join("z.wav")));
    assert_eq!((begun(t), in_folder(&kept).len()), (vec![waves::PANICS.to_owned(), "z.wav".to_owned()], 1));
    done(&dir, t);
}

/// What a waveform takes, of the main thread and until it is whole: with
/// nothing kept, kept (after a fresh start), and read ahead; and what
/// reading ahead takes of the processor. `TOTEMS_AUDIO_DIR=<a folder of a
/// few files> cargo test --release -p totems-ffi bench_waves -- --ignored
/// --nocapture` (it works on copies of them).
#[cfg(target_vendor = "apple")]
#[test]
#[ignore]
fn bench_waves() {
    /// What this process has used so far: seconds of processor time, those
    /// on the performance cores, and joules.
    fn used() -> [f64; 3] {
        unsafe extern "C" {
            fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut u64) -> i32;
        }
        let mut u = [0u64; 128];
        // SAFETY: flavor 6 (`rusage_info_v6`) is under 512 bytes.
        assert_eq!(unsafe { proc_pid_rusage(std::process::id() as i32, 6, u.as_mut_ptr()) }, 0);
        // (Two words of a UUID come first. Times are in ticks of 125/3 ns.)
        let u = &u[2..];
        [(u[0] + u[1]) as f64 * 125e-9 / 3.0, (u[36] + u[37]) as f64 * 125e-9 / 3.0, u[40] as f64 * 1e-9]
    }
    let from = std::env::var("TOTEMS_AUDIO_DIR").expect("set TOTEMS_AUDIO_DIR");
    let (dir, folder) = two_folders("waves-bench");
    let mut names: Vec<String> = std::fs::read_dir(&from).unwrap().flatten().filter(|e| e.path().is_file()).map(|e| e.file_name().into_string().unwrap()).filter(|n| !n.starts_with('.')).collect();
    names.sort();
    for name in &names {
        std::fs::copy(Path::new(&from).join(name), dir.join(name)).unwrap();
    }
    let files = names.len() as u32;
    // The time of the call that comes `later` than the touch.
    let call = |t: *mut Totems, name: &str, later: Duration| {
        touch(t, name);
        std::thread::sleep(later);
        let since = Instant::now();
        let w = ask(t).0;
        (since.elapsed(), w)
    };
    let say = |what: &str, mut took: Vec<Duration>| {
        took.sort();
        let us = |d: Duration| d.as_secs_f64() * 1e6;
        eprintln!("{what}: {:.0} µs, 99 of 100 under {:.0}, at most {:.0} ({} calls)", us(took[took.len() / 2]), us(took[(took.len() - 1) * 99 / 100]), us(took[took.len() - 1]), took.len());
    };

    let t = open(&dir, &folder, files, false);
    let mut first = Vec::new();
    let mut whole = Vec::new();
    for name in &names {
        let (took, mut w) = call(t, name, Duration::ZERO);
        let since = Instant::now();
        while w.done == 0 {
            std::thread::sleep(Duration::from_micros(200));
            w = ask(t).0;
        }
        first.push(took);
        whole.push(took + since.elapsed());
    }
    let kept = Kept::new(folder.clone(), &dir);
    let stamp = |name: &String| waves::stamp_of(&dir.join(name)).unwrap();
    wait("all kept", Duration::from_secs(60), || names.iter().all(|n| is_kept(&folder, &dir, &dir.join(n))));
    let mut sound = 0.0;
    for (name, whole) in names.iter().zip(&whole) {
        let p = kept.load(&dir.join(name), stamp(name)).unwrap();
        let secs = p.frames as f64 / p.rate as f64;
        sound += secs;
        if files <= 12 {
            let bytes = std::fs::metadata(kept.file(kept.name(&dir.join(name), stamp(name)))).unwrap().len();
            eprintln!("{name}: {secs:.1} s of sound, whole after {:.1} ms with nothing kept ({:.0} times real time); {bytes} bytes kept", whole.as_secs_f64() * 1e3, secs / whole.as_secs_f64());
        }
    }
    say("the first call, nothing kept", first);
    unsafe { totems_free(t) };

    for (what, later) in [("with the touch", Duration::ZERO), ("5 ms after it", Duration::from_millis(5))] {
        let t = open(&dir, &folder, files, false);
        let mut took = Vec::new();
        for i in 0..1000.max(names.len()) {
            let (d, w) = call(t, &names[i % names.len()], later);
            assert_eq!((w.done, w.failed, w.filled), (1, 0, 1170));
            took.push(d);
        }
        say(&format!("the first call, kept, whole each time, {what}"), took);
        unsafe { totems_free(t) };
    }

    std::fs::remove_dir_all(&folder).unwrap();
    let t = open_in(&dir, &folder, files, false, waves::LAST);
    let (since, was) = (Instant::now(), used());
    unsafe { totems_front(t, 1) };
    while in_folder(&folder).iter().filter(|n| n.ends_with(".wave")).count() < names.len() {
        std::thread::sleep(Duration::from_millis(100));
    }
    let (took, now) = (since.elapsed().as_secs_f64(), used());
    let [all, fast, joules] = [0, 1, 2].map(|i| now[i] - was[i]);
    eprintln!(
        "{files} files, {:.1} minutes of sound, read ahead in {took:.2} s: {:.0} ms of processor time and {:.0} mJ a minute of sound, {:.2} % of it on the performance cores; {:.2} ms a file",
        sound / 60.0,
        all * 1e3 / (sound / 60.0),
        joules * 1e3 / (sound / 60.0),
        fast / all * 100.0,
        all * 1e3 / files as f64
    );
    assert_eq!(begun(t).len(), names.len());
    let mut took = Vec::new();
    for name in &names {
        let (d, w) = call(t, name, Duration::ZERO);
        assert_eq!((w.done, w.failed, w.filled), (1, 0, 1170));
        took.push(d);
    }
    say("the first call for a file never touched, read ahead", took);
    let turns = || unsafe { &*t }.lock().ahead.did.turns.load(SeqCst);
    stands_still(t);
    let before = turns();
    for _ in 0..300 {
        poll(t);
        std::thread::sleep(Duration::from_millis(33));
    }
    eprintln!("nothing left to read: woken {} times in 10 s", turns() - before);
    done(&dir, t);
}

/// The app has its files read ahead in the class of threads that Apple's
/// systems run last, and only on their small cores: QOS_CLASS_BACKGROUND.
/// The core's thread is in the default class until it is told.
#[cfg(target_vendor = "apple")]
#[test]
fn files_are_read_ahead_in_the_last_class() {
    let (dir, kept) = two_folders("class");
    let file = dir.join("a.wav");
    sound_file(&file, 0);
    let t = unsafe { totems_start_resting(c(dir.to_str().unwrap()).as_ptr()) };
    let classes = || -> Vec<u32> { waves::CLASSES.lock().unwrap().iter().filter(|(of, _)| *of == file).map(|(_, class)| *class).collect() };
    // Before the file, and when it has been read. (A long wait: a busy Mac
    // gives this class no turn for a while.)
    wait("it is read", Duration::from_secs(300), || {
        poll(t);
        classes().len() >= 2
    });
    assert!(classes().iter().all(|class| *class == 0x09), "{:x?}", classes());
    // The thread that has them read, and writes down what the user's had: UTILITY.
    assert_eq!(unsafe { &*t }.lock().ahead.did.class.load(SeqCst), 0x11);
    assert_eq!(in_folder(&kept), [""; 0], "kept in the app's own folder");
    done(&dir, t);
}

//! Phone Sync end to end on this machine: the real server, a client that
//! speaks to it over a socket as a phone would, and the phone's side of sync
//! writing a tree in the temp folder.

use super::manifest::{Manifest, Served};
use super::phone::tests::Phone as Handset;
use super::phone::{Done, Kept, Sync, Todo};
use super::server::{Last, Options, Sending, Server};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

struct Reply {
    status: u16,
    /// Names in lower case.
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

impl Reply {
    fn header(&self, name: &str) -> &str {
        self.headers.get(name).map_or("", String::as_str)
    }
}

fn request(method: &str, path: &str, headers: &[(&str, &str)], body: &[u8], close: bool) -> Vec<u8> {
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: pc\r\nContent-Length: {}\r\n", body.len());
    for (name, value) in headers {
        head += &format!("{name}: {value}\r\n");
    }
    head += if close { "Connection: close\r\n\r\n" } else { "\r\n" };
    [head.as_bytes(), body].concat()
}

fn head_of(all: &[u8]) -> (u16, HashMap<String, String>, usize) {
    let end = all.windows(4).position(|w| w == b"\r\n\r\n").expect("an answer");
    let mut lines = std::str::from_utf8(&all[..end]).unwrap().split("\r\n");
    let status = lines.next().unwrap().split(' ').nth(1).unwrap().parse().unwrap();
    let headers = lines.map(|l| l.split_once(": ").unwrap()).map(|(n, v)| (n.to_ascii_lowercase(), v.to_string())).collect();
    (status, headers, end + 4)
}

/// One request on a connection of its own, read until the server closes it.
fn ask(addr: SocketAddr, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Reply {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream.write_all(&request(method, path, headers, body, true)).unwrap();
    let mut all = Vec::new();
    let _ = stream.read_to_end(&mut all);
    let (status, headers, start) = head_of(&all);
    Reply { status, headers, body: all[start..].to_vec() }
}

/// A PC for a test: its files in the temp folder and a server on this machine.
struct Pc {
    dir: PathBuf,
    server: Server,
    paints: Arc<AtomicUsize>,
}

impl Pc {
    fn new(test: &str) -> Pc {
        crate::indexer::sweep_test_temp();
        let dir = std::env::temp_dir().join(format!("totems-sync-pc-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paints = Arc::new(AtomicUsize::new(0));
        let counter = paints.clone();
        let options = Options { name: "STUDIO-PC".into(), id: "install-1".into(), addr: "127.0.0.1:0".parse().unwrap(), phones: Vec::new(), repaint: Arc::new(move || _ = counter.fetch_add(1, Relaxed)) };
        Pc { dir, server: Server::start(options).unwrap(), paints }
    }

    /// The file on this "PC" that goes to `rel` on the phone.
    fn src(&self, rel: &str) -> PathBuf {
        self.dir.join(rel.replace('/', "_"))
    }

    fn put(&self, rel: &str, bytes: &[u8]) {
        std::fs::write(self.src(rel), bytes).unwrap();
    }

    fn list(&self, name: &str, rels: &[&str]) -> Served {
        Served { name: name.into(), files: rels.iter().map(|rel| (rel.to_string(), self.src(rel))).collect() }
    }

    fn addr(&self) -> SocketAddr {
        self.server.addr()
    }

    /// Pair a phone, as the window and the phone's screen do between them.
    fn pair(&self, name: &str, device: &str) -> String {
        let code = self.server.show_code().unwrap();
        let reply = ask(self.addr(), "POST", "/v1/pair", &[], format!(r#"{{"code":"{code}","name":"{name}","device":"{device}"}}"#).as_bytes());
        assert_eq!(reply.status, 200);
        let paired: HashMap<String, String> = serde_json::from_slice(&reply.body).unwrap();
        assert_eq!((paired["name"].as_str(), paired["id"].as_str()), ("STUDIO-PC", "install-1"));
        paired["token"].clone()
    }
}

impl Drop for Pc {
    fn drop(&mut self) {
        self.server.stop();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Bytes that differ all the way through, so a piece in the wrong place shows.
fn noise(len: usize, seed: u8) -> Vec<u8> {
    (0..len).map(|i| (i as u32).wrapping_mul(2_654_435_761).to_le_bytes()[2] ^ seed).collect()
}

/// A whole sync over the socket, every file in two pieces: a download that
/// broke off and carried on.
fn sync(pc: &Pc, token: &str, phone: &Handset) -> (Todo, Done) {
    let bearer = format!("Bearer {token}");
    let auth = [("Authorization", bearer.as_str())];
    let post = |json: String| assert_eq!(ask(pc.addr(), "POST", "/v1/report", &auth, json.as_bytes()).status, 204);
    let m = ask(pc.addr(), "GET", "/v1/manifest", &auth, b"");
    assert_eq!((m.status, m.header("content-type")), (200, "application/json"));
    let mut sync = Sync::plan(&m.body, &phone.root, &phone.kept).unwrap();
    post(format!(r#"{{"state":"start","files":{},"bytes":{}}}"#, sync.todo.fetch.len(), sync.todo.fetch_bytes));
    sync.clear();
    for f in sync.todo.fetch.clone() {
        let path = format!("/v1/file/{}", f.id);
        let half = f.size / 2;
        let first = ask(pc.addr(), "GET", &path, &[auth[0], ("Range", &format!("bytes=0-{}", half.saturating_sub(1)))], b"");
        let rest = ask(pc.addr(), "GET", &path, &[auth[0], ("Range", &format!("bytes={half}-")), ("If-Range", first.header("etag"))], b"");
        let bytes = if f.size < 2 { rest.body } else { [first.body, rest.body].concat() };
        let tmp = phone.dir.join("tmp").join(&f.id);
        std::fs::write(&tmp, bytes).unwrap();
        let _ = sync.place(&f.id, &tmp);
    }
    let done = sync.finish();
    post(format!(r#"{{"state":"done","new":{},"removed":{},"failed":{}}}"#, done.new, done.removed, done.left));
    (sync.todo.clone(), done)
}

/// A PC that does not know its playlists (not read yet, or their folder
/// can't be read) gives no manifest: an empty one would have the phone
/// remove all it has from this PC. It says so until it knows, and again
/// when it no longer does.
#[test]
fn a_pc_that_does_not_know_its_playlists_gives_no_manifest() {
    let pc = Pc::new("unknown");
    pc.put("F/a.wav", &noise(1000, 1));
    let token = pc.pair("iPhone", "d1");
    let bearer = format!("Bearer {token}");
    let auth = [("Authorization", bearer.as_str())];
    let get = |path: &str| ask(pc.addr(), "GET", path, &auth, b"");
    // From the start: paired, and still told to ask again.
    let m = get("/v1/manifest");
    assert_eq!((m.status, m.header("retry-after"), m.body.len()), (503, "2", 0));
    assert_eq!(get("/v1/hello").status, 200);
    // Known: served. The phone has the file.
    pc.server.set_lists(vec![pc.list("Mix", &["F/a.wav"])]);
    let phone = Handset::new("unknown");
    let (_, done) = sync(&pc, &token, &phone);
    assert_eq!((done.new, phone.has("F/a.wav")), (1, true));
    let id = crate::sync::manifest::Manifest::parse(&get("/v1/manifest").body).unwrap().files[0].id.clone();
    assert_eq!(get(&format!("/v1/file/{id}")).status, 200);
    // Not known any more (the playlist folder was changed): neither the
    // manifest nor a file, and the phone's file stays, since there is no
    // manifest to plan a sync from.
    pc.server.set_unknown();
    assert_eq!(get("/v1/manifest").status, 503);
    assert_eq!(get(&format!("/v1/file/{id}")).status, 503);
    assert!(phone.has("F/a.wav"));
    // A phone that reports a finished sync meanwhile is still answered.
    assert_eq!(ask(pc.addr(), "POST", "/v1/report", &auth, br#"{"state":"done","new":0,"removed":0,"failed":0}"#).status, 204);
    // An empty list that is known is an empty manifest: nothing is ticked.
    pc.server.set_lists(vec![]);
    let m = get("/v1/manifest");
    assert_eq!(m.status, 200);
    let plan = Sync::plan(&m.body, &phone.root, &phone.kept).unwrap();
    assert_eq!(plan.todo.remove, vec!["F/a.wav".to_string()]);
}

#[test]
fn a_phone_pairs_syncs_and_then_follows_the_pc() {
    let pc = Pc::new("follow");
    let big = noise(700_000, 0);
    pc.put("F/Kicks/a.wav", &big);
    pc.put("F/Kicks/b.wav", &[2; 20]);
    pc.put("UNC/nas/sfx/c.wav", &[]);
    pc.server.set_lists(vec![pc.list("Mix", &["F/Kicks/a.wav", "UNC/nas/sfx/c.wav", "I/gone.wav"]), pc.list("Kicks", &["F/Kicks/b.wav", "F/Kicks/a.wav"])]);

    // Anyone may ask who is there; nothing else comes without pairing.
    let hello = ask(pc.addr(), "GET", "/v1/hello", &[], b"");
    assert_eq!((hello.status, String::from_utf8_lossy(&hello.body).as_ref()), (200, r#"{"v":1,"name":"STUDIO-PC","id":"install-1"}"#));
    for (path, headers) in [("/v1/manifest", vec![]), ("/v1/manifest", vec![("Authorization", "Bearer nobody")]), ("/v1/file/0", vec![]), ("/nothing", vec![]), ("/v1/manifest", vec![("X-Totems-Token", "")])] {
        let refused = ask(pc.addr(), "GET", path, &headers, b"");
        assert_eq!((refused.status, refused.headers.contains_key("www-authenticate")), (401, false), "{path}");
    }
    assert_eq!(ask(pc.addr(), "POST", "/v1/pair", &[], br#"{"code":"000000"}"#).status, 403, "no code is showing");

    let (changed, token) = (pc.server.changed(), pc.pair("iPhone", "device-1"));
    assert!(token.len() == 64 && pc.server.changed() > changed);
    let phones = pc.server.phones();
    assert_eq!((phones.len(), phones[0].name.as_str(), phones[0].synced, phones[0].paired > 1_700_000_000), (1, "iPhone", 0, true));
    assert_eq!(pc.server.status().code, None, "a code is good once");

    let phone = Handset::new("follow");
    let (todo, done) = sync(&pc, &token, &phone);
    assert_eq!((todo.fetch.len(), todo.fetch_bytes, todo.missing), (3, 700_020, 1));
    assert_eq!(done, Done { new: 3, playlists: 2, ..Default::default() });
    assert_eq!(std::fs::read(phone.root.join("F").join("Kicks").join("a.wav")).unwrap(), big, "every byte, pieces in their places");
    assert_eq!(phone.playlist("Mix"), [("F/Kicks/a.wav".to_string(), true), ("UNC/nas/sfx/c.wav".to_string(), true)], "the file the PC can't read has no line");
    assert_eq!(phone.playlist("Kicks").len(), 2);
    // The PC knows where its phone is.
    let status = pc.server.status();
    assert_eq!((status.phones[0].sending, status.phones[0].last), (None, Some(Last { new: 3, removed: 0, failed: 0 })));
    let p = &status.phones[0].phone;
    assert!(p.synced > 1_700_000_000 && (p.files, p.bytes) == (3, 700_020), "{p:?}");
    assert!(pc.paints.load(Relaxed) > 0);

    // Nothing changed: the phone asks with the manifest's tag and gets no body.
    let bearer = format!("Bearer {token}");
    let auth = [("Authorization", bearer.as_str())];
    let m = ask(pc.addr(), "GET", "/v1/manifest", &auth, b"");
    let again = ask(pc.addr(), "GET", "/v1/manifest", &[auth[0], ("If-None-Match", m.header("etag"))], b"");
    assert_eq!((again.status, again.body.len(), again.header("etag")), (304, 0, m.header("etag")));
    assert_eq!(sync(&pc, &token, &phone).0.fetch.len(), 0);

    // On the PC: Kicks is un-ticked, and a.wav is replaced by a shorter file.
    pc.put("F/Kicks/a.wav", &big[..1000]);
    pc.server.set_lists(vec![pc.list("Mix", &["F/Kicks/a.wav", "UNC/nas/sfx/c.wav"])]);
    let changed = ask(pc.addr(), "GET", "/v1/manifest", &[auth[0], ("If-None-Match", m.header("etag"))], b"");
    assert_eq!(changed.status, 200, "at once: what is on offer changed");
    let (todo, done) = sync(&pc, &token, &phone);
    assert_eq!((todo.fetch.len(), todo.remove.as_slice(), todo.dropped.as_slice()), (1, &["F/Kicks/b.wav".to_string()][..], &["Kicks".to_string()][..]));
    assert_eq!((done.new, done.removed, done.playlists), (1, 1, 1));
    assert_eq!(std::fs::read(phone.root.join("F").join("Kicks").join("a.wav")).unwrap(), &big[..1000]);
    assert!(!phone.has("F/Kicks/b.wav") && !phone.root.join("Playlists").join("Kicks.m3u8").exists());
    assert_eq!(Kept::load(&phone.kept).files.len(), 2);

    // The same token in the other header (iOS may keep Authorization to itself).
    assert_eq!(ask(pc.addr(), "GET", "/v1/manifest", &[("X-Totems-Token", &token)], b"").status, 200);
    // Pairing the same phone again replaces its line; unpairing shuts it out.
    let second = pc.pair("iPhone", "device-1");
    assert_eq!(pc.server.phones().len(), 1);
    assert_eq!(ask(pc.addr(), "GET", "/v1/manifest", &auth, b"").status, 401, "the old token is void");
    pc.server.forget(&second);
    assert_eq!(ask(pc.addr(), "GET", "/v1/manifest", &[("X-Totems-Token", &second)], b"").status, 401);
    assert!(pc.server.phones().is_empty());
}

#[test]
fn a_file_is_sent_whole_or_in_the_piece_asked_for() {
    let pc = Pc::new("pieces");
    let bytes = noise(1000, 7);
    pc.put("F/a.wav", &bytes);
    pc.put("F/b.wav", &[5; 9]);
    pc.server.set_lists(vec![pc.list("Mix", &["F/a.wav", "F/b.wav"])]);
    let token = pc.pair("iPhone", "");
    let bearer = format!("Bearer {token}");
    let auth = ("Authorization", bearer.as_str());
    let m = Manifest::parse(&ask(pc.addr(), "GET", "/v1/manifest", &[auth], b"").body).unwrap();
    let (a, b) = (format!("/v1/file/{}", m.files[0].id), format!("/v1/file/{}", m.files[1].id));
    let get = |path: &str, more: &[(&str, &str)]| ask(pc.addr(), "GET", path, &[&[auth][..], more].concat(), b"");

    let whole = get(&a, &[]);
    let tag = whole.header("etag").to_string();
    assert_eq!((whole.status, whole.header("content-length"), whole.header("accept-ranges"), whole.body == bytes), (200, "1000", "bytes", true));
    assert_eq!(tag, format!("\"1000-{}\"", m.files[0].mtime), "the tag is the file's size and date");
    let head = ask(pc.addr(), "HEAD", &a, &[auth], b"");
    assert_eq!((head.status, head.header("content-length"), head.body.len()), (200, "1000", 0));

    let piece = get(&a, &[("Range", "bytes=100-199")]);
    assert_eq!((piece.status, piece.header("content-range"), piece.header("content-length"), &piece.body[..]), (206, "bytes 100-199/1000", "100", &bytes[100..200]));
    let tail = get(&a, &[("Range", "bytes=990-"), ("If-Range", &tag)]);
    assert_eq!((tail.status, tail.header("content-range"), &tail.body[..]), (206, "bytes 990-999/1000", &bytes[990..]));
    let past = get(&a, &[("Range", "bytes=1000-")]);
    assert_eq!((past.status, past.header("content-range")), (416, "bytes */1000"));
    // Another file than the one the download began with: all of it, from the start.
    let other = get(&a, &[("Range", "bytes=990-"), ("If-Range", "\"999-1\"")]);
    assert_eq!((other.status, other.body.len()), (200, 1000));

    assert_eq!(get("/v1/file/0000000000000000", &[]).status, 404);
    assert_eq!(get("/v1/file/../../secret", &[]).status, 404, "an id is looked up, never opened");
    // Un-ticked on the PC: not sent any more, from that moment.
    assert_eq!(get(&b, &[]).status, 200);
    pc.server.set_lists(vec![pc.list("Mix", &["F/a.wav"])]);
    assert_eq!(get(&b, &[]).status, 404);
    // Gone from the disk since the manifest was built.
    std::fs::remove_file(pc.src("F/a.wav")).unwrap();
    assert_eq!(get(&a, &[]).status, 404);

    // What is no request is turned away, and the server is still there.
    for junk in [&b"hello\r\n\r\n"[..], b"GET /v1/hello HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n", b"POST /v1/pair HTTP/1.1\r\nContent-Length: 99999\r\n\r\n"] {
        let mut stream = TcpStream::connect(pc.addr()).unwrap();
        stream.write_all(junk).unwrap();
        let mut all = Vec::new();
        let _ = stream.read_to_end(&mut all);
        assert!(matches!(head_of(&all).0, 400 | 411 | 413), "{}", String::from_utf8_lossy(junk));
    }
    assert_eq!(ask(pc.addr(), "POST", "/v1/report", &[auth], b"not json").status, 400);
    assert_eq!(ask(pc.addr(), "GET", "/v1/hello", &[], b"").status, 200);
}

#[test]
fn one_connection_carries_request_after_request() {
    let pc = Pc::new("keep");
    pc.put("F/a.wav", &noise(300_000, 1));
    pc.server.set_lists(vec![pc.list("Mix", &["F/a.wav"])]);
    let token = pc.pair("iPhone", "");
    let auth = ("X-Totems-Token", token.as_str());
    let mut stream = TcpStream::connect(pc.addr()).unwrap();
    // The answer's head, then exactly as many bytes as it says.
    let mut exchange = |method: &str, path: &str| {
        stream.write_all(&request(method, path, &[auth], b"", false)).unwrap();
        let mut all = Vec::new();
        while !all.windows(4).any(|w| w == b"\r\n\r\n") {
            let mut one = [0u8; 1];
            stream.read_exact(&mut one).unwrap();
            all.push(one[0]);
        }
        let (status, headers, _) = head_of(&all);
        assert_eq!(headers["connection"], "keep-alive");
        let mut body = vec![0u8; headers.get("content-length").map_or(0, |n| n.parse().unwrap())];
        stream.read_exact(&mut body).unwrap();
        (status, body)
    };
    let (status, json) = exchange("GET", "/v1/manifest");
    let m = Manifest::parse(&json).unwrap();
    assert_eq!(status, 200);
    for _ in 0..3 {
        let (status, body) = exchange("GET", &format!("/v1/file/{}", m.files[0].id));
        assert_eq!((status, body), (200, noise(300_000, 1)));
    }
    assert_eq!(exchange("GET", "/v1/nothing").0, 404);
    assert_eq!(exchange("GET", "/v1/hello").0, 200);
}

#[test]
fn five_wrong_codes_close_pairing() {
    let pc = Pc::new("codes");
    let code = pc.server.show_code().unwrap();
    let wrong = format!("{:06}", (code.parse::<u32>().unwrap() + 1) % 1_000_000);
    let try_code = |code: &str| ask(pc.addr(), "POST", "/v1/pair", &[], format!(r#"{{"code":"{code}"}}"#).as_bytes()).status;
    for _ in 0..4 {
        assert_eq!(try_code(&wrong), 403);
    }
    assert_eq!((pc.server.status().code, pc.server.status().closed), (Some(code.clone()), false), "four wrong: still open");
    assert_eq!(try_code(&wrong), 403);
    assert_eq!((pc.server.status().code, pc.server.status().closed), (None, true));
    assert_eq!(try_code(&code), 403, "closed: the right code is too late");
    assert!(pc.server.phones().is_empty());
    // Pair… on the PC opens it again, with another code; written with a space it is the same code.
    let code = pc.server.show_code().unwrap();
    assert!(!pc.server.status().closed);
    assert_eq!(try_code(&format!("{} {}", &code[..3], &code[3..])), 200);
    assert_eq!(pc.server.phones()[0].name, "Phone", "a phone that gives no name");
    // And the window takes the code away when it closes.
    pc.server.show_code().unwrap();
    pc.server.hide_code();
    assert_eq!(pc.server.status().code, None);
    assert_eq!(ask(pc.addr(), "POST", "/v1/pair", &[], b"{}").status, 400);
}

#[test]
fn the_window_sees_a_sync_run() {
    let pc = Pc::new("window");
    pc.put("F/a.wav", &noise(1000, 3));
    pc.put("F/b.wav", &[1; 10]);
    pc.server.set_lists(vec![pc.list("Mix", &["F/a.wav", "F/b.wav"])]);
    let token = pc.pair("iPhone", "");
    let bearer = format!("Bearer {token}");
    let auth = ("Authorization", bearer.as_str());
    let m = Manifest::parse(&ask(pc.addr(), "GET", "/v1/manifest", &[auth], b"").body).unwrap();
    let sending = || pc.server.status().phones[0].sending;
    let file = |i: usize, range: &str| assert!(matches!(ask(pc.addr(), "GET", &format!("/v1/file/{}", m.files[i].id), &[auth, ("Range", range)], b"").status, 200 | 206));

    // Before the phone says it has begun, a fetched file is no sync.
    file(1, "bytes=0-");
    assert_eq!(sending(), None);
    let paints = pc.paints.load(Relaxed);
    assert_eq!(ask(pc.addr(), "POST", "/v1/report", &[auth], br#"{"state":"start","files":2,"bytes":1010}"#).status, 204);
    assert_eq!(sending(), Some(Sending { files: 0, of_files: 2, bytes: 0, of_bytes: 1010 }));
    file(0, "bytes=0-499");
    assert_eq!(sending(), Some(Sending { files: 0, of_files: 2, bytes: 500, of_bytes: 1010 }), "a piece is bytes, not yet a file");
    file(0, "bytes=500-");
    file(1, "bytes=0-");
    assert_eq!(sending(), Some(Sending { files: 2, of_files: 2, bytes: 1010, of_bytes: 1010 }));
    assert!(pc.paints.load(Relaxed) > paints, "and the window was told");
    // A look at a file's head is not a file sent.
    assert_eq!(ask(pc.addr(), "HEAD", &format!("/v1/file/{}", m.files[0].id), &[auth], b"").status, 200);
    assert_eq!(sending().unwrap().files, 2);
    assert_eq!(ask(pc.addr(), "POST", "/v1/report", &[auth], br#"{"state":"stopped"}"#).status, 204);
    assert_eq!(sending(), None);
    assert_eq!(pc.server.status().phones[0].phone.synced, 0, "stopped is not synced");
    assert_eq!(ask(pc.addr(), "POST", "/v1/report", &[auth], br#"{"state":"dancing"}"#).status, 400);
}

#[test]
fn stopping_closes_every_connection_and_frees_the_port() {
    let mut pc = Pc::new("stop");
    let addr = pc.addr();
    // A phone with a connection open and nothing to say.
    let mut idle = TcpStream::connect(addr).unwrap();
    assert_eq!(ask(addr, "GET", "/v1/hello", &[], b"").status, 200);
    let began = Instant::now();
    pc.server.stop();
    assert!(began.elapsed() < Duration::from_secs(5), "{:?}", began.elapsed());
    idle.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    assert!(matches!(idle.read(&mut [0u8; 1]), Ok(0) | Err(_)), "the open connection was closed");
    // The port is free: another server takes the same one.
    let options = Options { name: "B".into(), id: "2".into(), addr, phones: Vec::new(), repaint: Arc::new(|| {}) };
    let mut second = Server::start(options).unwrap();
    assert_eq!(second.addr(), addr);
    // And a port that is taken is swapped for a free one.
    let options = Options { name: "C".into(), id: "3".into(), addr, phones: Vec::new(), repaint: Arc::new(|| {}) };
    let mut third = Server::start(options).unwrap();
    assert_ne!(third.addr().port(), addr.port());
    assert_eq!(ask(third.addr(), "GET", "/v1/hello", &[], b"").status, 200);
    third.stop();
    second.stop();
    second.stop(); // twice is once
}

/// The whole way from the PC's own playlists (full Windows paths) to a
/// playlist on the phone.
#[cfg(windows)]
#[test]
fn the_pcs_playlists_arrive_as_the_export_would_write_them() {
    use crate::playlist::{Playlist, Playlists};
    let pc = Pc::new("mirror");
    std::fs::create_dir_all(pc.dir.join("Kicks")).unwrap();
    std::fs::write(pc.dir.join("Kicks").join("a.wav"), [1; 10]).unwrap();
    std::fs::write(pc.dir.join("b é.wav"), [2; 20]).unwrap();
    let upper = PathBuf::from(pc.dir.join("KICKS").join("A.WAV").to_string_lossy().to_uppercase());
    let lists = [Playlist { name: "Mix".into(), file: PathBuf::new(), paths: vec![pc.dir.join("Kicks").join("a.wav"), pc.dir.join("b é.wav"), upper, pc.dir.join("gone.wav"), "no path.wav".into()] }];
    assert_eq!(super::manifest::serve(&lists).1, 1);
    // As the app hands them over: all its playlists, and the ones not ticked.
    let unticked = Playlist { name: "Not for the phone".into(), file: PathBuf::new(), paths: vec![pc.dir.join("b é.wav"), pc.dir.join("private.wav")] };
    std::fs::write(pc.dir.join("private.wav"), [3; 30]).unwrap();
    let all = Arc::new(Playlists { dir: pc.dir.clone(), lists: vec![lists[0].clone(), unticked] });
    pc.server.set_playlists(&all, &["Not for the phone".to_string()]);
    let token = pc.pair("iPhone", "");
    let phone = Handset::new("mirror");
    let (todo, done) = sync(&pc, &token, &phone);
    assert_eq!((todo.fetch.len(), todo.missing, done.new, done.left, done.playlists), (2, 1, 2, 0, 1), "nothing of the playlist that isn't ticked");
    // The PC's count of what it offers takes the file with no place for missing too.
    let p = &pc.server.status().phones[0].phone;
    assert_eq!((p.files, p.bytes), (2, 30));
    // Where an export of the same playlist would put them.
    let plan = crate::export::plan(&lists);
    let rels: Vec<String> = plan.items.iter().map(|i| i.rel.to_string_lossy().replace('\\', "/")).collect();
    let mix = phone.playlist("Mix");
    assert_eq!(mix.iter().map(|(rel, _)| rel.as_str()).collect::<Vec<_>>(), [&rels[0], &rels[1], &rels[0]], "a file named twice, in two spellings, is one file and two lines");
    assert!(mix.iter().all(|(_, there)| *there) && phone.has(&rels[1]));
    // Ticked on the PC: the next sync brings it.
    pc.server.set_playlists(&all, &[]);
    let (todo, done) = sync(&pc, &token, &phone);
    assert_eq!((todo.fetch.len(), done.new, done.playlists), (1, 1, 2));
    assert_eq!(phone.playlist("Not for the phone").len(), 2);
}

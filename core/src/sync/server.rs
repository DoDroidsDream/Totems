//! The PC's side of Phone Sync: a small web server on the home network.
//!
//! Read-only. A paired phone can read the manifest and fetch the files it
//! lists, by id; no request names a path. Pairing takes the six digits the
//! PC shows at that moment, and gives the phone a token. From then on neither
//! sends it: the phone seals every request with it and the PC every answer
//! (`key`). Plain HTTP: whoever listens in can read what is sent (see "Phone
//! Sync" in `docs/ARCHITECTURE.md`).
//!
//! Threads: one (`sync`) takes connections, and each connection has its own
//! (`sync-conn`), so nothing here is on the UI thread but the short locks of
//! `status` and the setters.

use super::http::{self, Bad, Body, Request, Response};
use super::manifest::{self, Built, Served};
use super::{key, random_code, random_hex, secs};
use crate::playlist::Playlists;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Seek, SeekFrom};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant, SystemTime};

/// Connections at once (a phone opens up to four).
const CONNECTIONS: usize = 32;
/// A connection with nothing going either way for this long is closed.
const IDLE: Duration = Duration::from_secs(30);
/// How old the manifest may be when a phone asks for it: a file changed on
/// disk shows up at the next sync, without a stat of every file per request.
const FRESH: Duration = Duration::from_secs(10);
/// Wrong codes before pairing closes, so the six digits can't be tried out.
pub const WRONG_CODES: u32 = 5;
/// A phone that began a sync and then says nothing for this long has stopped
/// (iOS suspended the app, or it left the network): no report comes then.
const QUIET: Duration = Duration::from_secs(15);
/// The window hears of bytes sent this often at most.
const REPAINT_MS: u64 = 200;

/// A paired phone, as the settings keep it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Phone {
    pub name: String,
    /// The key the two of them share. Kept as it is: whoever can read the
    /// settings can read the sounds too.
    pub token: String,
    /// The phone's own id for its copy of the app: pairing it again replaces
    /// its old line.
    pub device: String,
    /// When it was paired, and when it last finished a sync (seconds since
    /// 1970; 0: never).
    pub paired: i64,
    pub synced: i64,
    /// What the PC offered at that sync.
    pub files: u64,
    pub bytes: u64,
}

/// How far a phone's running sync is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sending {
    pub files: u64,
    pub of_files: u64,
    pub bytes: u64,
    pub of_bytes: u64,
}

/// What a phone's last sync did, as it reported it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Last {
    pub new: u64,
    pub removed: u64,
    pub failed: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PhoneStatus {
    pub phone: Phone,
    pub sending: Option<Sending>,
    /// Since Totems started.
    pub last: Option<Last>,
}

/// What the window shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    /// The code a phone can pair with now.
    pub code: Option<String>,
    /// Pairing closed itself after too many wrong codes.
    pub closed: bool,
    pub phones: Vec<PhoneStatus>,
}

pub struct Options {
    /// This PC's name, and the id of this copy of Totems.
    pub name: String,
    pub id: String,
    /// Where to listen: `0.0.0.0` and `sync::PORT`. A port that is taken is
    /// swapped for a free one (`Server::addr` says which).
    pub addr: SocketAddr,
    pub phones: Vec<Phone>,
    /// Called when `status` has changed.
    pub repaint: Arc<dyn Fn() + Send + Sync>,
}

struct Entry {
    phone: Phone,
    sending: Option<Sending>,
    last: Option<Last>,
    /// Its last request.
    heard: Instant,
}

struct Code {
    digits: String,
    wrong: u32,
}

/// What is on offer.
#[derive(Clone, Default)]
enum Offer {
    /// Not known: the PC has not read its playlists yet, or could not (their
    /// folder is on a drive that is unplugged). No manifest is given then
    /// (503). An empty one would say that nothing is ticked, and a phone
    /// that syncs on that word removes every file it has from this PC.
    #[default]
    Unknown,
    /// Each file with its place already.
    Placed(Arc<Vec<Served>>),
    /// The PC's playlists, but for the ones named: placed when a manifest is
    /// built, on the thread that builds it.
    Playlists(Arc<Playlists>, Arc<Vec<String>>),
}

#[derive(Default)]
struct State {
    /// Counts the changes of `offer`.
    generation: u64,
    offer: Offer,
    phones: Vec<Entry>,
    code: Option<Code>,
    closed: bool,
}

struct Shared {
    name: String,
    id: String,
    repaint: Arc<dyn Fn() + Send + Sync>,
    stop: AtomicBool,
    state: Mutex<State>,
    /// The manifest as last built: when, and from which `served`. Held while
    /// one is built, so that two phones asking at once cost one build.
    built: Mutex<Option<(Instant, u64, Arc<Built>)>>,
    /// The open connections, to close them when the server stops.
    conns: Mutex<HashMap<u64, TcpStream>>,
    next_conn: AtomicU64,
    /// Counts the changes of `phones` that the settings should keep.
    changed: AtomicU64,
    born: Instant,
    painted: AtomicU64,
}

pub struct Server {
    shared: Arc<Shared>,
    addr: SocketAddr,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// Home networks only: a private, link-local or loopback IPv4 address.
fn allowed(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_link_local() || ip.is_loopback(),
        IpAddr::V6(_) => false,
    }
}

/// Compared in the same time whatever is in them.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

/// A phone's name as the window can show it.
fn clean_name(name: &str) -> String {
    let name: String = name.chars().filter(|c| !c.is_control()).take(40).collect();
    let name = name.trim();
    if name.is_empty() { "Phone".into() } else { name.into() }
}

#[derive(Serialize)]
struct Hello<'a> {
    v: u32,
    name: &'a str,
    id: &'a str,
}

#[derive(Serialize)]
struct Paired<'a> {
    token: &'a str,
    name: &'a str,
    id: &'a str,
}

#[derive(Deserialize)]
struct PairIn {
    code: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    device: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ReportIn {
    state: String,
    files: u64,
    bytes: u64,
    new: u64,
    removed: u64,
    failed: u64,
}

/// An answer, and what to count once it has gone out.
struct Answer {
    res: Response,
    /// The phone that asked, if it is paired.
    token: Option<String>,
    /// A file's bytes up to its end: the file has arrived when this has.
    file_end: bool,
}

impl Answer {
    fn plain(res: Response) -> Answer {
        Answer { res, token: None, file_end: false }
    }
}

impl Server {
    pub fn start(options: Options) -> std::io::Result<Server> {
        let listener = match TcpListener::bind(options.addr) {
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && options.addr.port() != 0 => TcpListener::bind(SocketAddr::new(options.addr.ip(), 0))?,
            other => other?,
        };
        let addr = listener.local_addr()?;
        let now = Instant::now();
        let phones = options.phones.into_iter().map(|phone| Entry { phone, sending: None, last: None, heard: now }).collect();
        let shared = Arc::new(Shared {
            name: options.name,
            id: options.id,
            repaint: options.repaint,
            stop: AtomicBool::new(false),
            state: Mutex::new(State { phones, ..Default::default() }),
            built: Mutex::new(None),
            conns: Mutex::new(HashMap::new()),
            next_conn: AtomicU64::new(0),
            changed: AtomicU64::new(0),
            born: now,
            painted: AtomicU64::new(0),
        });
        let theirs = shared.clone();
        let thread = std::thread::Builder::new().name("sync".into()).spawn(move || {
            for stream in listener.incoming() {
                if theirs.stop.load(Relaxed) {
                    break;
                }
                match stream {
                    Ok(stream) => Shared::accept(&theirs, stream),
                    // Out of handles, say: not in a spin.
                    Err(_) => std::thread::sleep(Duration::from_millis(50)),
                }
            }
        })?;
        Ok(Server { shared, addr, thread: Some(thread) })
    }

    /// Where it listens (the port, when the wanted one was taken).
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// What is on offer is not known (`Offer::Unknown`), as it is when the
    /// server starts: phones are told to ask again, and nothing is sent.
    pub fn set_unknown(&self) {
        let mut s = self.shared.state.lock();
        if !matches!(s.offer, Offer::Unknown) {
            (s.offer, s.generation) = (Offer::Unknown, s.generation + 1);
        }
    }

    /// What is on offer from now on. A file no longer in it is no longer sent.
    pub fn set_lists(&self, served: Vec<Served>) {
        let mut s = self.shared.state.lock();
        if !matches!(&s.offer, Offer::Placed(now) if **now == served) {
            (s.offer, s.generation) = (Offer::Placed(Arc::new(served)), s.generation + 1);
        }
    }

    /// The same for the PC's own playlists, all but the ones named in `off`.
    /// Costs the caller nothing: the files are placed on a server thread.
    /// `playlists` must be the new `Arc` whenever a playlist has changed.
    pub fn set_playlists(&self, playlists: &Arc<Playlists>, off: &[String]) {
        let mut s = self.shared.state.lock();
        if !matches!(&s.offer, Offer::Playlists(now, now_off) if Arc::ptr_eq(now, playlists) && now_off.as_slice() == off) {
            (s.offer, s.generation) = (Offer::Playlists(playlists.clone(), Arc::new(off.to_vec())), s.generation + 1);
        }
    }

    /// Open pairing with a new code, and return it. None: the system gave no
    /// random numbers.
    pub fn show_code(&self) -> Option<String> {
        let digits = random_code()?;
        let mut s = self.shared.state.lock();
        (s.code, s.closed) = (Some(Code { digits: digits.clone(), wrong: 0 }), false);
        Some(digits)
    }

    /// Close pairing: no code is good any more.
    pub fn hide_code(&self) {
        let mut s = self.shared.state.lock();
        (s.code, s.closed) = (None, false);
    }

    /// Unpair a phone: its next request is refused.
    pub fn forget(&self, token: &str) {
        self.shared.state.lock().phones.retain(|e| e.phone.token != token);
        self.shared.changed.fetch_add(1, Relaxed);
    }

    pub fn status(&self) -> Status {
        let mut s = self.shared.state.lock();
        for e in &mut s.phones {
            if e.sending.is_some() && e.heard.elapsed() >= QUIET {
                e.sending = None;
            }
        }
        Status {
            code: s.code.as_ref().map(|c| c.digits.clone()),
            closed: s.closed,
            phones: s.phones.iter().map(|e| PhoneStatus { phone: e.phone.clone(), sending: e.sending, last: e.last }).collect(),
        }
    }

    /// The paired phones, for the settings.
    pub fn phones(&self) -> Vec<Phone> {
        self.shared.state.lock().phones.iter().map(|e| e.phone.clone()).collect()
    }

    /// Goes up whenever `phones` has something new to keep.
    pub fn changed(&self) -> u64 {
        self.shared.changed.load(Relaxed)
    }

    /// Stop listening and close every connection. A file on its way is cut
    /// off; the phone carries on from there next time.
    pub fn stop(&mut self) {
        let Some(thread) = self.thread.take() else { return };
        self.shared.stop.store(true, Relaxed);
        // The thread waits in `accept`: a connection of our own wakes it.
        let mut to = self.addr;
        if to.ip().is_unspecified() {
            to.set_ip(std::net::Ipv4Addr::LOCALHOST.into());
        }
        let woken = TcpStream::connect_timeout(&to, Duration::from_secs(1)).is_ok();
        for stream in self.shared.conns.lock().values() {
            let _ = stream.shutdown(Shutdown::Both);
        }
        // Not woken (it can't happen, but closing Totems must never hang on
        // it): the thread is left to end with the program.
        if woken {
            let _ = thread.join();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Shared {
    fn accept(shared: &Arc<Shared>, stream: TcpStream) {
        let Ok(peer) = stream.peer_addr() else { return };
        if !allowed(peer.ip()) {
            return;
        }
        let _ = (stream.set_read_timeout(Some(IDLE)), stream.set_write_timeout(Some(IDLE)), stream.set_nodelay(true));
        let Ok(twin) = stream.try_clone() else { return };
        let id = shared.next_conn.fetch_add(1, Relaxed);
        {
            let mut conns = shared.conns.lock();
            if conns.len() >= CONNECTIONS {
                return;
            }
            conns.insert(id, twin);
        }
        let theirs = shared.clone();
        let work = move || {
            theirs.serve(stream);
            theirs.conns.lock().remove(&id);
        };
        if std::thread::Builder::new().name("sync-conn".into()).spawn(work).is_err() {
            shared.conns.lock().remove(&id);
        }
    }

    /// One connection: request after request until it closes.
    fn serve(&self, mut stream: TcpStream) {
        // The address the phone dialled.
        let Ok(here) = stream.local_addr() else { return };
        let mut buf = Vec::new();
        while !self.stop.load(Relaxed) {
            let req = match http::read(&mut stream, &mut buf) {
                Ok(req) => req,
                Err(Bad::Gone) => return,
                Err(Bad::Status(status)) => {
                    let _ = http::write(&mut stream, Response::status(status), false, true, |_| true);
                    return;
                }
            };
            let head_only = req.method == "HEAD";
            let Answer { res, token, file_end } = self.route(&req, here.ip());
            let sent = |n: u64| {
                if let Some(token) = &token {
                    self.sent(token, n, 0);
                }
                !self.stop.load(Relaxed)
            };
            if http::write(&mut stream, res, head_only, req.close, sent).is_err() {
                return;
            }
            if let (Some(token), true, false) = (&token, file_end, head_only) {
                self.sent(token, 0, 1);
            }
            if req.close {
                return;
            }
        }
    }

    fn route(&self, req: &Request, here: IpAddr) -> Answer {
        let get = matches!(req.method.as_str(), "GET" | "HEAD");
        match req.path.as_str() {
            "/v1/hello" if get => {
                let hello = Hello { v: manifest::VERSION, name: &self.name, id: &self.id };
                return Answer::plain(Response::json(200, serde_json::to_vec(&hello).unwrap_or_default()));
            }
            "/v1/pair" if req.method == "POST" => return Answer::plain(self.pair(req)),
            _ => {}
        }
        let Some((token, nonce)) = self.auth(req, here) else {
            // 403 to a seal: a Totems from before there were any looks for a
            // token, says 401, and by that a phone knows it for one.
            return Answer::plain(Response::status(if req.header("x-totems-auth").is_some() { 403 } else { 401 }));
        };
        let mut answer = match req.path.as_str() {
            "/v1/manifest" if get => Answer::plain(self.manifest(req)),
            "/v1/report" if req.method == "POST" => Answer::plain(self.report(req, &token)),
            path if get && path.starts_with("/v1/file/") => self.file(req, &path["/v1/file/".len()..]),
            _ => Answer::plain(Response::status(404)),
        };
        if let Some(nonce) = nonce {
            let body = match &answer.res.body {
                Body::None => Some(&b""[..]),
                Body::Bytes(b) => Some(&b[..]),
                // Read from the disk as they go out: nothing vouches for them.
                Body::File { .. } => None,
            };
            if let Some(proof) = body.map(|b| key::answer(&token, &nonce, answer.res.status, b)) {
                answer.res = answer.res.with("X-Totems-Proof", proof);
            }
        }
        answer.token = Some(token);
        answer
    }

    /// The paired phone a request is from: its token, and the number its
    /// answer is sealed with (none for the token itself).
    fn auth(&self, req: &Request, here: IpAddr) -> Option<(String, Option<String>)> {
        let mut s = self.state.lock();
        // A phone without a token (damaged settings) is nobody's: an empty
        // key is one that everybody has.
        let mut phones = s.phones.iter_mut().filter(|e| e.phone.token.len() >= 32);
        let (entry, nonce) = if let Some(given) = req.header("x-totems-auth") {
            let (nonce, mac) = given.split_once(' ')?;
            if nonce.len() != 32 || !nonce.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
                return None;
            }
            let fits = |e: &&mut Entry| same(key::request(&e.phone.token, &req.method, here, &req.path, nonce, &req.body).as_bytes(), mac.as_bytes());
            (phones.find(fits)?, Some(nonce.to_string()))
        } else {
            // The phone app of before the seals, which sends the token. To be
            // deleted when the new one has synced (Liam has the only phone):
            // from then on what isn't sealed gets 403, since the old app
            // forgets its PC on a 401.
            let (scheme, given) = req.header("authorization")?.split_once(' ')?;
            let is = |e: &&mut Entry| scheme.eq_ignore_ascii_case("bearer") && same(e.phone.token.as_bytes(), given.trim().as_bytes());
            (phones.find(is)?, None)
        };
        entry.heard = Instant::now();
        Some((entry.phone.token.clone(), nonce))
    }

    fn pair(&self, req: &Request) -> Response {
        let Ok(given) = serde_json::from_slice::<PairIn>(&req.body) else { return Response::status(400) };
        let digits: String = given.code.chars().filter(char::is_ascii_digit).collect();
        let mut s = self.state.lock();
        let Some(code) = &mut s.code else { return Response::status(403) };
        if !same(digits.as_bytes(), code.digits.as_bytes()) {
            code.wrong += 1;
            if code.wrong >= WRONG_CODES {
                (s.code, s.closed) = (None, true);
            }
            drop(s);
            (self.repaint)();
            // No quick second try either.
            std::thread::sleep(Duration::from_millis(300));
            return Response::status(403);
        }
        let Some(token) = random_hex(32) else { return Response::status(503) };
        // The code is used up.
        s.code = None;
        if !given.device.is_empty() {
            s.phones.retain(|e| e.phone.device != given.device);
        }
        let phone = Phone { name: clean_name(&given.name), token: token.clone(), device: given.device.chars().take(64).collect(), paired: secs(SystemTime::now()), ..Default::default() };
        s.phones.push(Entry { phone, sending: None, last: None, heard: Instant::now() });
        drop(s);
        self.changed.fetch_add(1, Relaxed);
        (self.repaint)();
        let paired = Paired { token: &token, name: &self.name, id: &self.id };
        Response::json(200, serde_json::to_vec(&paired).unwrap_or_default())
    }

    /// The manifest: built again if what is on offer has changed, or if it is
    /// older than `max_age`. None while what is on offer is not known.
    fn current(&self, max_age: Option<Duration>) -> Option<Arc<Built>> {
        let mut built = self.built.lock();
        let (generation, offer) = {
            let s = self.state.lock();
            (s.generation, s.offer.clone())
        };
        if let Some((at, of, b)) = &*built
            && *of == generation
            && max_age.is_none_or(|max| at.elapsed() < max)
        {
            return Some(b.clone());
        }
        let (served, no_place) = match offer {
            Offer::Unknown => return None,
            Offer::Placed(served) => (served, 0),
            Offer::Playlists(playlists, off) => {
                let (served, no_place) = manifest::serve(playlists.lists.iter().filter(|l| !off.contains(&l.name)));
                (Arc::new(served), no_place)
            }
        };
        let mut b = manifest::build(&served, &self.name, &self.id);
        b.missing += no_place as u64;
        let b = Arc::new(b);
        *built = Some((Instant::now(), generation, b.clone()));
        Some(b)
    }

    /// The answer while what is on offer is not known: ask again shortly.
    fn not_known() -> Response {
        Response::status(503).with("Retry-After", "2".into())
    }

    fn manifest(&self, req: &Request) -> Response {
        let Some(b) = self.current(Some(FRESH)) else { return Self::not_known() };
        if req.header("if-none-match").is_some_and(|tags| tags.contains(&b.etag)) {
            return Response::status(304).with("ETag", b.etag.clone());
        }
        Response::json(200, b.json.clone()).with("ETag", b.etag.clone())
    }

    fn file(&self, req: &Request, id: &str) -> Answer {
        let not_found = || Answer::plain(Response::status(404));
        // Only what the manifest lists, by its id: no path comes from outside.
        let Some(b) = self.current(None) else { return Answer::plain(Self::not_known()) };
        let Some(src) = b.src.get(id) else { return not_found() };
        let Ok(mut file) = std::fs::File::open(src) else { return not_found() };
        let Some(meta) = file.metadata().ok().filter(|m| m.is_file()) else { return not_found() };
        let size = meta.len();
        // The file as it is now, which may be newer than the manifest: the
        // phone checks the size it gets against the manifest's.
        let etag = format!("\"{size}-{}\"", meta.modified().map(secs).unwrap_or(0));
        let mut range = req.header("range").and_then(|r| http::range(r, size));
        // A download carried on only if the file is still the one it began with.
        if req.header("if-range").is_some_and(|tag| tag.trim() != etag) {
            range = None;
        }
        let common = |res: Response| res.with("ETag", etag.clone()).with("Accept-Ranges", "bytes".into()).with("Content-Type", "application/octet-stream".into());
        let (start, len, status) = match range {
            Some(Err(())) => return Answer::plain(common(Response::status(416)).with("Content-Range", format!("bytes */{size}"))),
            Some(Ok((start, len))) => (start, len, 206),
            None => (0, size, 200),
        };
        if start > 0 && file.seek(SeekFrom::Start(start)).is_err() {
            return not_found();
        }
        let mut res = common(Response { status, headers: Vec::new(), body: Body::File { file, len } });
        if status == 206 {
            res = res.with("Content-Range", format!("bytes {start}-{}/{size}", start + len - 1));
        }
        Answer { res, token: None, file_end: start + len == size }
    }

    /// The phone says where its sync is, for the window.
    fn report(&self, req: &Request, token: &str) -> Response {
        let Ok(r) = serde_json::from_slice::<ReportIn>(&req.body) else { return Response::status(400) };
        // What it was offered, for "9 files · 212 MB".
        let offered = (r.state == "done").then(|| self.current(None)).flatten();
        let mut s = self.state.lock();
        let Some(e) = s.phones.iter_mut().find(|e| e.phone.token == token) else { return Response::status(403) };
        match r.state.as_str() {
            "start" => e.sending = Some(Sending { of_files: r.files, of_bytes: r.bytes, ..Default::default() }),
            "done" => {
                (e.sending, e.last) = (None, Some(Last { new: r.new, removed: r.removed, failed: r.failed }));
                e.phone.synced = secs(SystemTime::now());
                if let Some(b) = offered {
                    (e.phone.files, e.phone.bytes) = (b.files, b.bytes);
                }
                self.changed.fetch_add(1, Relaxed);
            }
            "stopped" => e.sending = None,
            _ => return Response::status(400),
        }
        drop(s);
        (self.repaint)();
        Response::status(204)
    }

    /// Bytes and whole files that went out to a phone.
    fn sent(&self, token: &str, bytes: u64, files: u64) {
        let mut s = self.state.lock();
        let Some(e) = s.phones.iter_mut().find(|e| e.phone.token == token) else { return };
        e.heard = Instant::now();
        let Some(sending) = &mut e.sending else { return };
        (sending.bytes, sending.files) = (sending.bytes + bytes, sending.files + files);
        drop(s);
        let now = self.born.elapsed().as_millis() as u64;
        let last = self.painted.load(Relaxed);
        if (files > 0 || now >= last + REPAINT_MS) && self.painted.compare_exchange(last, now, Relaxed, Relaxed).is_ok() {
            (self.repaint)();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_home_addresses_are_let_in() {
        for ip in ["192.168.1.20", "10.0.0.7", "172.16.4.1", "169.254.3.3", "127.0.0.1"] {
            assert!(allowed(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["8.8.8.8", "172.32.0.1", "100.64.0.1", "::1", "fe80::1", "::ffff:192.168.1.20"] {
            assert!(!allowed(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn tokens_and_names() {
        assert!(same(b"abc", b"abc") && !same(b"abc", b"abd") && !same(b"abc", b"abcd") && same(b"", b""));
        assert_eq!(clean_name("  iPhone\n "), "iPhone");
        assert_eq!(clean_name("\u{7}"), "Phone");
        assert_eq!(clean_name(&"x".repeat(99)).len(), 40);
    }
}

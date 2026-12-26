//! Phone Sync in the app: File › Phone Sync… (the window), and the life of
//! the server (`core/src/sync/server.rs`), kept in step with the settings and
//! the playlists. Phones are answered on the server's own threads; a frame
//! only looks whether anything changed.

use super::export_ui::{count_text, fmt_bytes_of, playlist_ticks, subtext, with_subtext};
use super::*;
use crate::advert::Advert;
use crate::export::Done;
use crate::sync::server::{Options, PhoneStatus, Server, WRONG_CODES};
use crossbeam_channel::{Receiver, Sender};

pub(super) struct SyncUi {
    pub open: bool,
    repaint: Arc<dyn Fn() + Send + Sync>,
    /// Listening, for as long as the settings say phones can sync.
    pub server: Option<Server>,
    /// Why it isn't listening though it should be. Switching Phone Sync off
    /// and on tries again.
    pub error: Option<String>,
    /// The PC announced on the network, while the server listens. None also
    /// when Windows wouldn't: a phone can still be given the address.
    advert: Option<Advert>,
    /// The playlists and ticks the server was last given.
    offered: Option<(usize, u64, Vec<String>)>,
    /// `Server::changed` as last taken into the settings.
    kept: u64,
    /// The window asked for a code. It is taken back when the window closes.
    pairing: bool,
    /// This PC on the home network, looked up when the window opens.
    ip: Option<std::net::Ipv4Addr>,
    /// The count of the ticked playlists, from an `export` thread.
    tx: Sender<Done>,
    rx: Receiver<Done>,
    tag: u64,
    /// What `count` is of (`App::export_mark`). None: count again.
    counted: Option<u64>,
    count: Option<(usize, u64, usize)>,
}

impl SyncUi {
    pub fn new(repaint: Arc<dyn Fn() + Send + Sync>) -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        Self { open: false, repaint, server: None, error: None, advert: None, offered: None, kept: 0, pairing: false, ip: None, tx, rx, tag: 0, counted: None, count: None }
    }

    /// File › Phone Sync… was chosen: files may have come and gone, and the
    /// PC may be on another network than last time.
    pub fn show(&mut self) {
        (self.open, self.counted) = (true, None);
        self.ip = if cfg!(test) { None } else { crate::sync::lan_ip() };
    }

    /// Stop listening: Phone Sync was switched off, or Totems is closing. A
    /// file on its way to a phone is cut off there, and carries on next time.
    pub fn stop(&mut self) {
        (self.advert, self.server, self.offered, self.pairing) = (None, None, None, false);
    }

    /// A code a phone can pair with, for as long as the window stays open.
    fn pair(&mut self) -> Option<String> {
        self.pairing = true;
        self.server.as_ref()?.show_code()
    }
}

/// What a title bar needs beside its title and the two squares' widths (the
/// × and the pad that centres the title), less the body's own margins.
const TITLE_ROOM: f32 = 24.0;

/// "Code 418 207": the six digits as they are read out.
fn code_text(digits: &str) -> String {
    match digits.split_at_checked(3) {
        Some((a, b)) if !b.is_empty() => format!("Code {a} {b}"),
        _ => format!("Code {digits}"),
    }
}

/// "synced 23:41" for today, "synced 2026-12-24" for another day.
fn synced_text(synced: i64, now: chrono::DateTime<chrono::Local>) -> String {
    use chrono::TimeZone;
    match chrono::Local.timestamp_opt(synced, 0) {
        chrono::LocalResult::Single(d) | chrono::LocalResult::Ambiguous(d, _) => {
            format!("synced {}", d.format(if d.date_naive() == now.date_naive() { "%H:%M" } else { "%Y-%m-%d" }))
        }
        _ => String::new(),
    }
}

/// The grey text after a phone's name: how far its sync is, or when its last
/// one ended.
fn phone_text(s: &PhoneStatus, now: chrono::DateTime<chrono::Local>) -> String {
    match s.sending {
        Some(g) if g.of_files == 0 => "…".into(),
        // The file on its way, not the ones done.
        Some(g) => format!("{} of {}  ·  {}", fmt_int((g.files + 1).min(g.of_files)), fmt_int(g.of_files), fmt_bytes_of(g.bytes, g.of_bytes)),
        None if s.phone.synced == 0 => String::new(),
        None => {
            let failed = s.last.filter(|l| l.failed > 0).map(|l| format!("  ·  {} failed", fmt_int(l.failed))).unwrap_or_default();
            format!("{}{failed}", synced_text(s.phone.synced, now))
        }
    }
}

impl App {
    /// Once a frame. With Phone Sync off, a look at one setting and no more.
    pub(super) fn pump_sync(&mut self) {
        if !self.cfg.sync_on {
            if self.sync.server.is_some() {
                self.sync.stop();
            }
            self.sync.error = None;
            return;
        }
        if self.sync.server.is_none() {
            if self.sync.error.is_some() {
                return;
            }
            if self.cfg.sync_id.is_empty() {
                // Kept from now on: by it a phone knows this PC again.
                self.cfg.sync_id = crate::sync::random_hex(16).unwrap_or_else(|| "0".repeat(32));
            }
            let name = crate::sync::host_name();
            // In a test: this machine only, any port, nothing announced. The
            // preview driver's copy keeps to this machine too: Windows asks
            // about a program that listens to the network, once for each copy.
            let local = cfg!(test) || crate::preview_dir().is_some();
            let addr: std::net::SocketAddr = if cfg!(test) {
                ([127, 0, 0, 1], 0).into()
            } else if local {
                ([127, 0, 0, 1], crate::sync::PORT).into()
            } else {
                ([0, 0, 0, 0], crate::sync::PORT).into()
            };
            let options = Options { name: name.clone(), id: self.cfg.sync_id.clone(), addr, phones: self.cfg.sync_phones.clone(), repaint: self.sync.repaint.clone() };
            match Server::start(options) {
                Ok(server) => {
                    self.sync.kept = server.changed();
                    if !local {
                        self.sync.advert = Advert::start(&name, &self.cfg.sync_id, server.addr().port()).ok();
                    }
                    self.sync.server = Some(server);
                }
                Err(e) => {
                    self.notice = Some(Notice::error(format!("Phone Sync: {e}")));
                    self.sync.error = Some(e.to_string());
                    return;
                }
            }
        }
        let Some(server) = &self.sync.server else { return };
        // The playlists as they now are, and which of them are ticked: the
        // server places their files on a thread of its own. Not before they
        // have been read: until then, and when their folder can't be read
        // (a drive that is unplugged), there are none in memory, and to a
        // phone an empty list means that nothing is ticked: it would remove
        // every file it has from this PC. The server says it doesn't know.
        let same = matches!(&self.sync.offered, Some((pls, generation, off)) if *pls == Arc::as_ptr(&self.pls) as usize && *generation == self.pl_gen && *off == self.cfg.export_off);
        if self.pl_read != super::PlRead::Done {
            if self.sync.offered.take().is_some() {
                server.set_unknown();
            }
        } else if !same {
            server.set_playlists(&self.pls, &self.cfg.export_off);
            self.sync.offered = Some((Arc::as_ptr(&self.pls) as usize, self.pl_gen, self.cfg.export_off.clone()));
        }
        // A phone was paired, unpaired, or finished a sync: the settings keep it.
        let changed = server.changed();
        if changed != self.sync.kept {
            (self.cfg.sync_phones, self.sync.kept) = (server.phones(), changed);
        }
        // The window is gone, and its code with it.
        if self.sync.pairing && !self.sync.open {
            server.hide_code();
            self.sync.pairing = false;
        }
    }

    pub(super) fn sync_window(&mut self, ctx: &egui::Context) {
        let mut open = self.sync.open;
        let p = self.pal();
        let (small, grey) = (FontId::proportional(12.0), subtext());
        let heading = egui::TextStyle::Heading.resolve(&ctx.global_style());
        let close_w = ctx.fonts_mut(|f| f.row_height(&heading));
        let title = (egui::Atom::custom(egui::IdSalt::new("sync-title-pad"), Vec2::splat(close_w)), "Phone Sync");
        // egui draws a title bar as wide as its title needs, also over a
        // body that is narrower: the body is made as wide as that.
        let title_w = ctx.fonts_mut(|f| f.layout_no_wrap("Phone Sync".to_owned(), heading.clone(), p.text).size().x);
        let body_w = title_w + 2.0 * close_w + TITLE_ROOM;

        while let Ok(done) = self.sync.rx.try_recv() {
            if let Done::Planned { tag, files, bytes, missing } = done
                && tag == self.sync.tag
            {
                self.sync.count = Some((files, bytes, missing));
            }
        }
        let on = self.cfg.sync_on;
        let mark = self.export_mark();
        if on && self.sync.counted != Some(mark) {
            self.sync.tag += 1;
            (self.sync.counted, self.sync.count) = (Some(mark), None);
            crate::export::spawn_plan(self.export_ticked(), self.sync.tag, self.sync.tx.clone(), self.sync.repaint.clone());
        }
        let mut status = self.sync.server.as_ref().map(Server::status).unwrap_or_default();
        // Nobody is paired yet: the window is open to pair the first phone.
        if self.sync.server.is_some() && status.phones.is_empty() && !status.closed && !self.sync.pairing {
            status.code = self.sync.pair();
        }
        let listening = self.sync.server.is_some();
        let address = self.sync.ip.zip(self.sync.server.as_ref()).map(|(ip, server)| format!("{ip}:{}", server.addr().port()));
        let count = count_text(self.sync.count);
        let busy = self.export.busy();
        let now = chrono::Local::now();

        let mut toggled: Option<String> = None;
        let mut forget: Option<String> = None;
        let (mut flip, mut pair) = (false, false);
        egui::Window::new(title)
            .id(egui::Id::unique("sync"))
            .open(&mut open)
            .collapsible(false)
            .auto_sized()
            .frame(egui::Frame::window(&ctx.global_style()).inner_margin(egui::Margin { left: 6, right: 8, top: 6, bottom: 6 }))
            .show(ctx, |ui| {
                ui.set_min_width(body_w);
                // Not while an export copies: its count is of these ticks.
                let clicked = playlist_ticks(ui, p, &self.pls.lists, &self.cfg.export_off);
                if !busy {
                    toggled = clicked;
                }
                ui.add_space(6.0);
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.horizontal(|ui| {
                    flip = tick_square(ui, p, on).clicked();
                    ui.label(RichText::new("Phone Sync").font(small.clone()).color(p.text));
                });
                if !on {
                    return;
                }
                if let Some(error) = &self.sync.error {
                    ui.label(RichText::new(error).font(grey.clone()).color(p.dim));
                    return;
                }
                ui.label(RichText::new(count).font(grey.clone()).color(p.dim));
                ui.add_space(4.0);
                for s in &status.phones {
                    ui.horizontal(|ui| {
                        ui.label(with_subtext(ui, p, &s.phone.name, p.text, &phone_text(s, now)));
                        if icon_square(ui, p, false).clicked() {
                            forget = Some(s.phone.token.clone());
                        }
                    });
                }
                if let Some(code) = &status.code {
                    ui.label(RichText::new(code_text(code)).font(small.clone()).color(p.text));
                    if let Some(address) = &address {
                        ui.label(RichText::new(address).font(grey.clone()).color(p.dim));
                    }
                } else if listening {
                    if status.closed {
                        ui.label(RichText::new(format!("{WRONG_CODES} wrong codes")).font(grey.clone()).color(p.dim));
                    }
                    pair = ui.button("Pair…").clicked();
                }
            });
        self.sync.open = open;
        if let Some(name) = toggled {
            self.toggle_export_tick(name);
        }
        if flip {
            self.cfg.sync_on = !on;
        }
        if let Some(token) = forget
            && let Some(server) = &self.sync.server
        {
            server.forget(&token);
        }
        if pair {
            self.sync.pair();
        }
        // A phone that goes quiet is no longer "syncing" after a while: look again.
        if status.phones.iter().any(|s| s.sending.is_some()) {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::super::app_tests::Rig;
    use super::*;
    use crate::sync::server::{Last, Phone, Sending};
    use std::io::{Read, Write};

    /// One request to the app's server, as a phone sends it: the status and
    /// the body.
    fn ask(addr: std::net::SocketAddr, method: &str, path: &str, token: &str, body: &str) -> (u16, String) {
        let mut stream = std::net::TcpStream::connect(addr).unwrap();
        write!(stream, "{method} {path} HTTP/1.1\r\nHost: pc\r\nConnection: close\r\nX-Totems-Token: {token}\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        let mut all = String::new();
        let _ = stream.read_to_string(&mut all);
        let (head, body) = all.split_once("\r\n\r\n").expect("an answer");
        (head.split(' ').nth(1).unwrap().parse().unwrap(), body.to_string())
    }

    /// A phone pairs with `code`: the status, and its token if it was let in.
    fn pair(addr: std::net::SocketAddr, code: &str) -> (u16, String) {
        let (status, paired) = ask(addr, "POST", "/v1/pair", "", &format!(r#"{{"code":"{code}","name":"iPhone","device":"d1"}}"#));
        (status, paired.split(r#""token":""#).nth(1).map(|t| t[..64].to_string()).unwrap_or_default())
    }

    /// The whole way through the app: the setting starts the server, a phone
    /// pairs and is kept in the settings, the ticks decide what it is
    /// offered, and the setting stops the server.
    #[test]
    fn phone_sync_follows_the_settings_and_the_ticks() {
        let Some(mut r) = Rig::new("sync", &[0.1, 0.2], |_| ()) else { return };
        r.frames_until(|a| a.results.len() == 2);
        assert!(r.app.sync.server.is_none() && r.app.cfg.sync_id.is_empty(), "off until it is switched on");

        r.app.cfg.sync_on = true;
        r.frames_until(|a| a.sync.server.is_some());
        let addr = r.app.sync.server.as_ref().unwrap().addr();
        assert!(addr.ip().is_loopback() && r.app.cfg.sync_id.len() == 32);
        let (id, error) = (r.app.cfg.sync_id.clone(), r.app.sync.error.clone());
        assert_eq!(error, None);

        let code = r.app.sync.server.as_ref().unwrap().show_code().unwrap();
        let (status, token) = pair(addr, &code);
        assert_eq!(status, 200);
        r.frames_until(|a| a.cfg.sync_phones.len() == 1);
        assert_eq!((r.app.cfg.sync_phones[0].name.as_str(), r.app.cfg.sync_phones[0].token.as_str()), ("iPhone", token.as_str()), "kept in the settings");

        // The playlist of the rig, ticked: both its files are on offer.
        let (status, manifest) = ask(addr, "GET", "/v1/manifest", &token, "");
        assert_eq!((status, manifest.matches(r#""rel":"#).count(), manifest.contains(r#""name":"t""#)), (200, 2, true), "{manifest}");
        assert!(manifest.contains(&format!(r#""id":"{id}""#)));
        // Its tick cleared (File › Export for Phone and Phone Sync share the ticks): nothing is.
        r.app.toggle_export_tick("t".into());
        r.frames_until(|a| a.sync.offered.as_ref().is_some_and(|(.., off)| off.len() == 1));
        let (status, manifest) = ask(addr, "GET", "/v1/manifest", &token, "");
        assert_eq!((status, manifest.matches(r#""rel":"#).count(), manifest.contains(r#""name":"t""#)), (200, 0, false), "{manifest}");

        // The playlist folder can't be read (a file can't be listed; so with
        // a drive that is unplugged): no manifest, where an empty one would
        // have the phone remove what it has. Readable again: served again.
        let lists = r.app.pls.dir.clone();
        let not_a_folder = r.dir.join("not-a-folder");
        std::fs::write(&not_a_folder, "").unwrap();
        r.app.set_playlist_dir(not_a_folder);
        r.frames_until(|a| a.pl_read == crate::app::PlRead::Failed && a.sync.offered.is_none());
        assert_eq!(ask(addr, "GET", "/v1/manifest", &token, "").0, 503);
        r.app.set_playlist_dir(lists);
        r.frames_until(|a| a.pl_read == crate::app::PlRead::Done && a.sync.offered.is_some());
        let (status, manifest) = ask(addr, "GET", "/v1/manifest", &token, "");
        assert_eq!((status, manifest.contains(r#""playlists":["#)), (200, true), "{manifest}");

        // A phone finishes a sync: when, and what it was offered, is kept too.
        assert_eq!(ask(addr, "POST", "/v1/report", &token, r#"{"state":"done","new":0,"removed":2,"failed":0}"#).0, 204);
        r.frames_until(|a| a.cfg.sync_phones[0].synced > 0);

        // Switched off: nobody is listening. Switched on again: the phone is still paired.
        r.app.cfg.sync_on = false;
        r.frames_until(|a| a.sync.server.is_none());
        assert!(std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_err());
        r.app.cfg.sync_on = true;
        r.frames_until(|a| a.sync.server.is_some());
        let addr = r.app.sync.server.as_ref().unwrap().addr();
        assert_eq!(ask(addr, "GET", "/v1/manifest", &token, "").0, 200);
        assert_eq!(ask(addr, "GET", "/v1/manifest", "someone else", "").0, 401);
        assert_eq!(r.app.cfg.sync_id, id, "the same PC to its phones");
    }

    /// The window: with nobody paired it shows a code by itself, counts what
    /// the ticks come to, and takes the code back when it closes.
    #[test]
    fn the_window_gives_a_code_and_takes_it_back() {
        let Some(mut r) = Rig::new("sync-window", &[0.1, 0.2], |c| c.sync_on = true) else { return };
        r.frames_until(|a| a.sync.server.is_some());
        let code = |a: &App| a.sync.server.as_ref().unwrap().status().code;
        assert_eq!(code(&r.app), None, "no code while the window is shut");

        r.app.sync.show();
        r.frames_until(|a| code(a).is_some() && a.sync.count.is_some());
        assert_eq!(r.app.sync.count.map(|(files, _, missing)| (files, missing)), Some((2, 0)));
        let addr = r.app.sync.server.as_ref().unwrap().addr();
        let (status, token) = pair(addr, &code(&r.app).unwrap());
        assert_eq!(status, 200);
        // Paired: the code is used up, and no new one comes by itself.
        r.frames_until(|a| a.cfg.sync_phones.len() == 1);
        r.frames_until(|a| code(a).is_none());

        // Pair… gives another; shutting the window takes it back.
        let again = r.app.sync.pair().unwrap();
        r.frames_until(|a| code(a).is_some());
        r.app.sync.open = false;
        r.frames_until(|a| code(a).is_none());
        assert_eq!(pair(addr, &again).0, 403, "a code from a window that is shut");

        // The × beside the phone: its next request is refused, and the settings forget it.
        r.app.sync.server.as_ref().unwrap().forget(&token);
        r.frames_until(|a| a.cfg.sync_phones.is_empty());
        assert_eq!(ask(addr, "GET", "/v1/manifest", &token, "").0, 401);
    }

    #[test]
    fn what_the_window_says_of_a_phone() {
        use chrono::TimeZone;
        let now = chrono::Local.with_ymd_and_hms(2026, 12, 26, 23, 50, 0).unwrap();
        let at = |h, mi| chrono::Local.with_ymd_and_hms(2026, 12, 26, h, mi, 0).unwrap().timestamp();
        let mut s = PhoneStatus { phone: Phone { name: "iPhone".into(), ..Default::default() }, sending: None, last: None };
        assert_eq!(phone_text(&s, now), "", "paired, never synced");
        s.phone.synced = at(23, 41);
        assert_eq!(phone_text(&s, now), "synced 23:41");
        s.last = Some(Last { new: 3, removed: 0, failed: 2 });
        assert_eq!(phone_text(&s, now), "synced 23:41  ·  2 failed");
        s.phone.synced = chrono::Local.with_ymd_and_hms(2026, 12, 24, 9, 5, 0).unwrap().timestamp();
        s.last = None;
        assert_eq!(phone_text(&s, now), "synced 2026-12-24");

        s.sending = Some(Sending { files: 3, of_files: 9, bytes: 96 << 20, of_bytes: 212 << 20 });
        assert_eq!(phone_text(&s, now), "4 of 9  ·  96 of 212 MB", "the file on its way");
        s.sending = Some(Sending { files: 9, of_files: 9, bytes: 212 << 20, of_bytes: 212 << 20 });
        assert_eq!(phone_text(&s, now), "9 of 9  ·  212 of 212 MB");
        s.sending = Some(Sending::default());
        assert_eq!(phone_text(&s, now), "…");

        assert_eq!(code_text("418207"), "Code 418 207");
        assert_eq!(code_text("41"), "Code 41");
    }
}

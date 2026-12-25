//! Phone Sync in the app: the life of the server (`core/src/sync/server.rs`),
//! kept in step with the settings and the playlists. Phones are answered on
//! the server's own threads; a frame only looks whether anything changed.

use super::*;
use crate::advert::Advert;
use crate::sync::server::{Options, Server};

pub(super) struct SyncUi {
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
}

impl SyncUi {
    pub fn new(repaint: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self { repaint, server: None, error: None, advert: None, offered: None, kept: 0 }
    }

    /// Stop listening: Phone Sync was switched off, or Totems is closing. A
    /// file on its way to a phone is cut off there, and carries on next time.
    pub fn stop(&mut self) {
        (self.advert, self.server, self.offered) = (None, None, None);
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
            // In a test: this machine only, any port, nothing announced.
            let addr: std::net::SocketAddr = if cfg!(test) { ([127, 0, 0, 1], 0).into() } else { ([0, 0, 0, 0], crate::sync::PORT).into() };
            let options = Options { name: name.clone(), id: self.cfg.sync_id.clone(), addr, phones: self.cfg.sync_phones.clone(), repaint: self.sync.repaint.clone() };
            match Server::start(options) {
                Ok(server) => {
                    self.sync.kept = server.changed();
                    if !cfg!(test) {
                        self.sync.advert = Advert::start(&name, &self.cfg.sync_id, server.addr().port()).ok();
                    }
                    self.sync.server = Some(server);
                }
                Err(e) => {
                    self.sync.error = Some(e.to_string());
                    return;
                }
            }
        }
        let Some(server) = &self.sync.server else { return };
        // The playlists as they now are, and which of them are ticked: the
        // server places their files on a thread of its own.
        let same = matches!(&self.sync.offered, Some((pls, generation, off)) if *pls == Arc::as_ptr(&self.pls) as usize && *generation == self.pl_gen && *off == self.cfg.export_off);
        if !same {
            server.set_playlists(&self.pls, &self.cfg.export_off);
            self.sync.offered = Some((Arc::as_ptr(&self.pls) as usize, self.pl_gen, self.cfg.export_off.clone()));
        }
        // A phone was paired, or finished a sync: the settings keep it.
        let changed = server.changed();
        if changed != self.sync.kept {
            (self.cfg.sync_phones, self.sync.kept) = (server.phones(), changed);
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::super::app_tests::Rig;
    use super::*;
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
        let (status, paired) = ask(addr, "POST", "/v1/pair", "", &format!(r#"{{"code":"{code}","name":"iPhone","device":"d1"}}"#));
        assert_eq!(status, 200);
        let token = paired.split(r#""token":""#).nth(1).unwrap()[..64].to_string();
        r.frames_until(|a| a.cfg.sync_phones.len() == 1);
        assert_eq!((r.app.cfg.sync_phones[0].name.as_str(), r.app.cfg.sync_phones[0].token.as_str()), ("iPhone", token.as_str()), "kept in the settings");

        // The playlist of the rig, ticked: both its files are on offer.
        let (status, manifest) = ask(addr, "GET", "/v1/manifest", &token, "");
        assert_eq!((status, manifest.matches(r#""rel":"#).count(), manifest.contains(r#""name":"t""#)), (200, 2, true), "{manifest}");
        assert!(manifest.contains(&format!(r#""id":"{id}""#)));
        // Its tick cleared (File › Export for Phone and Phone Sync share the ticks): nothing is.
        r.app.cfg.export_off.push("t".into());
        r.frames_until(|a| a.sync.offered.as_ref().is_some_and(|(.., off)| off.len() == 1));
        let (status, manifest) = ask(addr, "GET", "/v1/manifest", &token, "");
        assert_eq!((status, manifest.matches(r#""rel":"#).count(), manifest.contains(r#""name":"t""#)), (200, 0, false), "{manifest}");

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
}

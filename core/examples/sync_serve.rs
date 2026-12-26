//! Phone Sync's server without the desktop app, for testing a phone's side on
//! any machine: it serves a folder that File › Export for Phone wrote (or one
//! laid out the same way) as it lies.
//!
//! ```sh
//! cargo run --release -p totems-core --example sync_serve -- <folder> [--port N] [--bind ADDR] [--name NAME] [--id ID] [--token TOKEN]
//! ```
//!
//! `--token`: a phone that is paired from the start (64 hex digits), so that
//! an automated test needs no code. Without it, pair with the code printed
//! here. The folder is read again every two seconds: edit it to see a phone
//! follow. Nothing is kept between runs.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use totems_core::export::PLAYLISTS;
use totems_core::playlist::parse_m3u;
use totems_core::sync::manifest::Served;
use totems_core::sync::server::{Options, Phone, Server};

/// The folder's playlists, each file at the place it has below the folder.
fn served(root: &Path) -> Vec<Served> {
    let dir = root.join(PLAYLISTS);
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    files.retain(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("m3u8")));
    files.sort();
    let below = |p: PathBuf| {
        let rel: Vec<_> = p.strip_prefix(root).ok()?.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        Some((rel.join("/"), p))
    };
    let list = |file: &PathBuf| {
        let text = String::from_utf8_lossy(&std::fs::read(file).ok()?).into_owned();
        Some(Served { name: file.file_stem()?.to_string_lossy().into_owned(), files: parse_m3u(&text, &dir).into_iter().filter_map(below).collect() })
    };
    files.iter().filter_map(list).collect()
}

fn main() {
    let mut args = std::env::args().skip(1);
    let (mut root, mut port, mut bind, mut name, mut id, mut token) = (None, totems_core::sync::PORT, "0.0.0.0".to_string(), totems_core::sync::host_name(), None, None);
    let mut not_ready = false;
    while let Some(arg) = args.next() {
        let mut value = || args.next().unwrap_or_else(|| panic!("{arg} needs a value"));
        match arg.as_str() {
            "--port" => port = value().parse().expect("a port number"),
            "--bind" => bind = value(),
            "--name" => name = value(),
            "--id" => id = Some(value()),
            "--token" => token = Some(value()),
            "--not-ready" => not_ready = true,
            _ => root = Some(PathBuf::from(arg)),
        }
    }
    let Some(root) = root else {
        eprintln!("usage: sync_serve <exported folder> [--port N] [--bind ADDR] [--name NAME] [--id ID] [--token TOKEN] [--not-ready]");
        std::process::exit(2);
    };
    // The same id every run, so that a phone knows this "PC" again.
    let id = id.unwrap_or_else(|| name.bytes().cycle().take(16).map(|b| format!("{b:02x}")).collect());
    let phones = token.map(|token| Phone { name: "Test phone".into(), token, ..Default::default() }).into_iter().collect();
    let options = Options { name: name.clone(), id: id.clone(), addr: format!("{bind}:{port}").parse().expect("an address"), phones, repaint: Arc::new(|| {}) };
    let server = Server::start(options).expect("a port to listen on");
    let port = server.addr().port();
    println!("{name} (id {id}) serves {} on port {port}", root.display());
    println!("To advertise it on a Mac:  dns-sd -R \"{name}\" {} local {port} v=1 \"name={name}\" id={id}", totems_core::sync::SERVICE);

    let (mut offer, mut seen) = (None, None);
    loop {
        let now = served(&root);
        // `--not-ready`: as a PC that has not read its playlists, which gives
        // no manifest (503). An empty folder is an empty offer.
        if !not_ready && offer.as_ref() != Some(&now) {
            println!("On offer: {}", now.iter().map(|l| format!("{} {}", l.name, l.files.len())).collect::<Vec<_>>().join(", "));
            server.set_lists(now.clone());
            offer = Some(now);
        }
        let mut status = server.status();
        // A code is good once, and five wrong ones close pairing: here, open again.
        if status.code.is_none() {
            let code = server.show_code().expect("random numbers");
            println!("CODE {code}");
            status = server.status();
        }
        if seen.as_ref() != Some(&status) {
            for p in &status.phones {
                println!("{}: paired {}, synced {}, sending {:?}, last {:?}", p.phone.name, p.phone.paired, p.phone.synced, p.sending, p.last);
            }
            seen = Some(status);
        }
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
}

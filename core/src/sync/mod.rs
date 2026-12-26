//! Phone Sync: the PC offers its ticked playlists and their files on the home
//! network, and a paired phone makes itself match. The PC is the master: what
//! goes to a phone is chosen here, and the phone only follows.
//!
//! - `manifest`: what is on offer, as both sides read it.
//! - `server`: the PC's side. Read-only: a phone can fetch what the manifest
//!   lists and nothing else.
//! - `key`: how the two show each other that they are paired.
//! - `phone`: the phone's side, all but the transport: what to remove and
//!   fetch, where a fetched file goes, the playlists, and the list of what
//!   sync itself wrote (only that is ever removed).
//!
//! The tree on the phone is the one `export` writes (`F/Samples/a.wav`,
//! `Playlists/Mix.m3u8`). The protocol is in "Phone Sync" in
//! `docs/ARCHITECTURE.md`.

mod http;
pub mod key;
pub mod manifest;
pub mod phone;
pub mod server;

#[cfg(test)]
mod phone_model_tests;
#[cfg(test)]
mod round_trip_tests;

/// The port the PC listens on, when it is free.
pub const PORT: u16 = 47816;
/// What the PC is advertised as on the network (DNS-SD).
pub const SERVICE: &str = "_totems._tcp";

/// FNV-1a, 64 bits: the same on every machine and in every version, which a
/// file's id and a playlist's fingerprint have to be.
pub(crate) fn fnv64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3))
}

/// `bytes` random bytes from the system, as hex. None if it gives none.
pub fn random_hex(bytes: usize) -> Option<String> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).ok()?;
    Some(buf.iter().map(|b| format!("{b:02x}")).collect())
}

/// A pairing code: six digits, each as likely as any other.
pub(crate) fn random_code() -> Option<String> {
    loop {
        let n = getrandom::u32().ok()?;
        // The top of the range would make the low codes a little likelier.
        if n < 4_294_000_000 {
            return Some(format!("{:06}", n % 1_000_000));
        }
    }
}

/// This machine's name, for the phone's screen.
pub fn host_name() -> String {
    let name = ["COMPUTERNAME", "HOSTNAME"].iter().find_map(|v| std::env::var(v).ok()).unwrap_or_default();
    let name = name.trim().trim_end_matches(".local");
    if name.is_empty() { "PC".into() } else { name.into() }
}

/// This machine's address on the home network: the one its traffic leaves
/// by. Nothing is sent to find it out.
pub fn lan_ip() -> Option<std::net::Ipv4Addr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    // A UDP socket only notes where it would send; the system picks the way
    // there, and with it this side's address. The address is one set aside
    // for examples, which no machine has.
    socket.connect("192.0.2.1:9").ok()?;
    match socket.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(ip) if !ip.is_unspecified() && !ip.is_loopback() => Some(ip),
        _ => None,
    }
}

/// Whole seconds since 1970 (UTC), as the manifest gives a file's date.
pub fn secs(t: std::time::SystemTime) -> i64 {
    match t.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    }
}

/// `secs` turned round.
pub fn time(secs: i64) -> std::time::SystemTime {
    let d = std::time::Duration::from_secs(secs.unsigned_abs());
    if secs >= 0 { std::time::UNIX_EPOCH + d } else { std::time::UNIX_EPOCH - d }
}

/// The same date, to within what FAT and exFAT keep (2 s).
pub(crate) fn same_date(a: i64, b: i64) -> bool {
    a.abs_diff(b) <= 2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_never_change() {
        // FNV-1a's published test vectors.
        assert_eq!(fnv64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv64(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv64(b"foobar"), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn codes_and_tokens_are_the_right_shape() {
        let code = random_code().unwrap();
        assert!(code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()), "{code}");
        let token = random_hex(32).unwrap();
        assert!(token.len() == 64 && token != random_hex(32).unwrap());
    }

    #[test]
    fn dates_go_there_and_back() {
        for s in [0, 1, 1_766_700_000, -5] {
            assert_eq!(secs(time(s)), s);
        }
        assert!(same_date(10, 12) && !same_date(10, 13));
    }
}

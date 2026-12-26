//! What a paired phone and the PC prove to each other with the token they
//! share, without sending it: HMAC-SHA256, as lower-case hex. The two texts
//! are the protocol's ("Phone Sync" in `docs/ARCHITECTURE.md`): change
//! neither side alone.

use std::net::IpAddr;

fn seal(key: &str, head: String, body: &[u8]) -> String {
    let mut mac = hmac_sha256::HMAC::new(key);
    mac.update(head);
    mac.update(body);
    mac.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// The seal of a request. `to` is the PC's address as the phone dialled it,
/// so that a request made for another machine is no use at the PC. (Without
/// the port: only a program on the PC itself could pass one on, and that can
/// read the key in the settings.)
pub fn request(key: &str, method: &str, to: IpAddr, path: &str, nonce: &str, body: &[u8]) -> String {
    seal(key, format!("totems request 1\n{method}\n{to}\n{path}\n{nonce}\n"), body)
}

/// The seal of the answer to the request that had `nonce`.
pub fn answer(key: &str, nonce: &str, status: u16, body: &[u8]) -> String {
    seal(key, format!("totems answer 1\n{nonce}\n{status}\n"), body)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 4231, test cases 2 and 6 (a key longer than a block).
    #[test]
    fn a_seal_is_hmac_sha256() {
        assert_eq!(seal("Jefe", "what do ya want ".into(), b"for nothing?"), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
        let long = hmac_sha256::HMAC::mac(b"Test Using Larger Than Block-Size Key - Hash Key First", [0xaa; 131]);
        assert_eq!(long.iter().map(|b| format!("{b:02x}")).collect::<String>(), "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54");
    }

    /// The protocol's worked example, which the phone's half is checked
    /// against too.
    #[test]
    fn the_worked_example() {
        let key = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
        let nonce = "0123456789abcdef0123456789abcdef";
        let to = "192.168.1.20".parse().unwrap();
        assert_eq!(request(key, "GET", to, "/v1/manifest", nonce, b""), "c0239935bef44d33bb0c0e203362f64a5e178d1da041793071ddf9ac4613cb02");
        assert_eq!(answer(key, nonce, 200, br#"{"v":1,"name":"STUDIO-PC","id":"install-1","files":[],"playlists":[]}"#), "a84b1c111382d8d2578a270d27b76523edd3b95c55f18e161638090e5d9fe312");
        assert_eq!(answer(key, nonce, 503, b""), "a8c6b9d777d750b60009d51932fbf8152cf3cf2b7eeec49e9b5e6fba7b102c2a");
        assert_eq!(request(key, "POST", to, "/v1/report", nonce, br#"{"state":"stopped"}"#), "62cf1698af410eaeae64581ad89423a9f1307549f04e50912f9a98b4ed0e8607");
        assert_eq!(answer(key, nonce, 204, b""), "c9b9835a3033ddcb2c32494a2fa594288c31ff69de967909b1f464a854ea8acd");
        assert_eq!(request(key, "GET", to, "/v1/file/af63dc4c8601ec8c", nonce, b""), "6e9345992f9f7e0da685a3295b19d8d6e593d4527f4c892dfd7058cf415c1ed4");
        assert_eq!(answer(key, nonce, 404, b""), "c3be1fa43e64d1534a7bc685aceae4ee8d66505e84db5cf4d85de8a483c353e4");
    }
}

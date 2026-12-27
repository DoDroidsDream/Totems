import CryptoKit
import Foundation

/// What the phone and a PC it is paired with prove to each other with the
/// key they share, without sending it: HMAC-SHA256, as lower-case hex. The
/// two texts are the protocol's ("Phone Sync" in docs/ARCHITECTURE.md) and
/// the PC's half is core/src/sync/key.rs: change neither side alone.
/// Nothing of the app is in here: the UI tests compile this file too, and
/// hold it to the protocol's worked example (`SealTests`).
enum Seal {
    /// A number for one request and no other: 32 characters 0-9a-f.
    static func nonce() -> String {
        UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased()
    }

    /// The seal of a request. `to`: the PC's IPv4 address as it is dialled,
    /// so that a request made for another machine is no use at the PC.
    /// `path`: without a query.
    static func request(_ key: String, _ method: String, to address: String, _ path: String, _ nonce: String, _ body: Data = Data()) -> String {
        seal(key, "totems request 1\n\(method)\n\(address)\n\(path)\n\(nonce)\n", body)
    }

    /// The seal of the answer to the request that had `nonce`.
    static func answer(_ key: String, _ nonce: String, _ status: Int, _ body: Data = Data()) -> String {
        seal(key, "totems answer 1\n\(nonce)\n\(status)\n", body)
    }

    /// Whether `proof` is that answer's seal: compared in the same time
    /// whatever is in it. A key that is gone or cut proves nothing, as on
    /// the PC: everybody has the empty one.
    static func proves(_ proof: String, _ key: String, _ nonce: String, _ status: Int, _ body: Data = Data()) -> Bool {
        let (given, right) = (Array(proof.utf8), Array(answer(key, nonce, status, body).utf8))
        return key.utf8.count >= 32 && given.count == right.count && zip(given, right).reduce(0) { $0 | ($1.0 ^ $1.1) } == 0
    }

    /// (The key is the token's 64 characters as they are, not the 32 bytes
    /// they stand for.)
    private static func seal(_ key: String, _ head: String, _ body: Data) -> String {
        var mac = HMAC<SHA256>(key: SymmetricKey(data: Data(key.utf8)))
        mac.update(data: Data(head.utf8))
        mac.update(data: body)
        return mac.finalize().map { String(format: "%02x", $0) }.joined()
    }
}

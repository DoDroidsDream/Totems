import Foundation

/// The paired PC at one address, and the key this phone has of it. Every
/// sealed request is made here (`request`) and every answer to one is
/// judged here (`proves`): the list's, a report's, a file's. Any machine on
/// the network can stand in the PC's place, at its last address while it is
/// off or under its id, which is announced. So the key is sent to nobody, and
/// nothing is taken from an answer that isn't proven ("Phone Sync" in
/// docs/ARCHITECTURE.md; the seals themselves are `Seal`'s).
struct Link {
    /// An IPv4 address, never a name: what is sealed is what is dialled.
    let host: String
    let port: Int
    let key: String

    enum Answer {
        /// The PC's own word.
        case proven(Int, Data)
        /// Anybody's. The number is good for what the panel says of it
        /// (`Look`), and for nothing else.
        case unproven(Int)
        case none
    }

    /// A request that only this phone can have made, for this address and
    /// this once: made anew also when the same is asked again.
    func request(_ method: String, _ path: String, body: Data? = nil) -> URLRequest? {
        guard var request = Self.unsealed(host, port, method, path, body: body) else { return nil }
        let nonce = Seal.nonce()
        request.setValue(nonce + " " + Seal.request(key, method, to: host, path, nonce, body ?? Data()), forHTTPHeaderField: "X-Totems-Auth")
        return request
    }

    /// Whether the PC gave this answer, to this request. (A file's bytes
    /// have no proof: the size the list gave is held against them.)
    func proves(_ response: URLResponse?, _ body: Data, to request: URLRequest?) -> Bool {
        guard let response = response as? HTTPURLResponse, let proof = response.value(forHTTPHeaderField: "X-Totems-Proof"),
              let nonce = request?.value(forHTTPHeaderField: "X-Totems-Auth")?.prefix(32) else { return false }
        return Seal.proves(proof, key, String(nonce), response.statusCode, body)
    }

    func ask(_ method: String, _ path: String, body: Data? = nil) async -> Answer {
        guard let request = request(method, path, body: body), let (data, response) = try? await Self.fetch(request) else { return .none }
        return proves(response, data, to: request) ? .proven(response.statusCode, data) : .unproven(response.statusCode)
    }

    // ------------------------------------------------- what both kinds share

    /// Hello and pairing are not sealed: there is no key yet.
    static func unsealed(_ host: String, _ port: Int, _ method: String, _ path: String, body: Data? = nil) -> URLRequest? {
        guard let url = URL(string: "http://\(host):\(port)\(path)") else { return nil }
        var request = URLRequest(url: url)
        request.httpMethod = method
        if let body {
            request.httpBody = body
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        }
        return request
    }

    /// The whole answer of the machine that was asked. `patient`: the first
    /// request of all can come before the local-network question is answered,
    /// and waits for that. (So does one to a PC that is there and has no
    /// Totems running, for 15 s: a look for the paired PC must not.)
    static func fetch(_ request: URLRequest, patient: Bool = false) async throws -> (Data, HTTPURLResponse) {
        let (data, response) = try await (patient ? waiting : session).data(for: request, delegate: Short())
        guard let response = response as? HTTPURLResponse else { throw URLError(.badServerResponse) }
        return (data, response)
    }

    private static let session = URLSession(configuration: config())
    private static let waiting: URLSession = {
        let c = config()
        c.waitsForConnectivity = true
        return URLSession(configuration: c)
    }()

    private static func config() -> URLSessionConfiguration {
        let c = URLSessionConfiguration.ephemeral
        c.requestCachePolicy = .reloadIgnoringLocalCacheData
        c.urlCache = nil
        c.timeoutIntervalForRequest = 10
        c.timeoutIntervalForResource = 15
        return c
    }
}

/// An answer is what the machine that was asked says itself, at once. Left
/// alone, URLSession goes on to wherever a redirect points and gives back
/// what that machine says: here the redirect is the answer. And it asks once
/// more with a password it knows if a machine wants one, or with none, the
/// same seal again: no Totems does, and that is no answer.
class Straight: NSObject, URLSessionTaskDelegate {
    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse, newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) {
        completionHandler(nil)
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didReceive challenge: URLAuthenticationChallenge, completionHandler: @escaping (URLSession.AuthChallengeDisposition, URLCredential?) -> Void) {
        completionHandler(.cancelAuthenticationChallenge, nil)
    }
}

/// And one that never ends is none: it is read into memory, of which the
/// phone gives an app only so much. (32 MB is a list of 150,000 files.)
private final class Short: Straight {
    private static let most: Int64 = 32 << 20
    private var count: NSKeyValueObservation?

    func urlSession(_ session: URLSession, didCreateTask task: URLSessionTask) {
        count = task.observe(\.countOfBytesReceived) { task, _ in
            if task.countOfBytesReceived > Self.most {
                task.cancel()
            }
        }
    }
}

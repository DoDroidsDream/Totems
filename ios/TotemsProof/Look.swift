import Foundation
import Network

/// The look for the paired PC. Everywhere it may be is asked for its list,
/// and again until it has proven itself: where it was last, and wherever
/// Bonjour finds its id. A machine in its place is nearer than Bonjour's
/// answer, so for `patience` nothing is said of what is heard.
/// (docs/ARCHITECTURE.md, "Phone Sync".) On the main thread.
final class Look {
    /// What the panel says while the PC hasn't proven itself.
    enum Word: Equatable {
        /// No machine with its id has anything to say.
        case nowhere
        /// One has no such phone (403): paired again there, it has.
        case refused(Sync.PC)
        /// One asks for the key itself (401): a Totems of before the seals.
        case older
    }

    /// The PC's own answer, its list or a 503, and where it gave it.
    struct Proof {
        let link: Link
        let status: Int
        let body: Data
        /// Not where it was last, but where Bonjour found it.
        let moved: Bool
    }

    private final class Place {
        let endpoint: NWEndpoint
        /// Where the PC was last.
        let kept: Bool
        var address = ""
        var word = Word.nowhere
        /// Asked in vain so often, one time after the other.
        var silent = 0
        var asking: Task<Void, Never>?

        init(_ endpoint: NWEndpoint, kept: Bool) {
            (self.endpoint, self.kept) = (endpoint, kept)
        }
    }

    /// How long the PC's last address has the first say, and nothing is said.
    private static let patience = 2.0
    /// How long it is asked alone, if it doesn't fail before. None of the
    /// others can count by then, and a PC that is where it was answers sooner
    /// if it isn't looked up and called a second time meanwhile (15 ms, not
    /// 32, at the first look after a start; simulator, 2026-12-27).
    private static let headStart = 0.5

    private let pc: Sync.PC
    private let key: String
    private let proven: (Proof) -> Void
    private let says: (Word) -> Void
    /// Another Totems (another id) is where the PC was last.
    private let another: (Sync.PC) -> Void
    /// The kept one first.
    private var places: [Place] = []
    /// Where Bonjour finds the PC's id now, all of them: anybody can announce
    /// it.
    private var announced: [NWEndpoint]
    private var keptIsAlone = true
    /// Two PCs can both prove themselves, one with the settings of the
    /// other copied to it. The phone stays with its own: an announced one
    /// counts only once the kept address has failed, has answered without a
    /// proof, or has been silent for `patience`. Until then it waits here.
    private var second: Proof?
    private var keptIsFirst = true
    private var quiet = true
    private var said: Word?
    private var over = false

    /// `quietFor`: seconds more in which nothing is said.
    init(_ pc: Sync.PC, _ key: String, announced: [NWEndpoint], quietFor: Double, proven: @escaping (Proof) -> Void, says: @escaping (Word) -> Void, another: @escaping (Sync.PC) -> Void) {
        (self.pc, self.key, self.announced, self.proven, self.says, self.another) = (pc, key, announced, proven, says, another)
        look(at: Place(pc.endpoint, kept: true))
        after(Self.headStart) { $0.lookAtTheOthers() }
        after(Self.patience) { $0.keptHasSpoken() }
        after(Self.patience + quietFor) {
            $0.quiet = false
            $0.speak()
        }
    }

    private func after(_ seconds: Double, _ then: @escaping (Look) -> Void) {
        DispatchQueue.main.asyncAfter(deadline: .now() + seconds) { [weak self] in
            if let self, !self.over {
                then(self)
            }
        }
    }

    /// Bonjour finds the PC here now.
    func announced(_ endpoints: [NWEndpoint]) {
        announced = endpoints
        if !keptIsAlone {
            lookAtTheOthers()
        }
    }

    private func lookAtTheOthers() {
        guard !over else { return }
        keptIsAlone = false
        places.filter { !$0.kept && !announced.contains($0.endpoint) }.forEach { $0.asking?.cancel() }
        places.removeAll { !$0.kept && !announced.contains($0.endpoint) }
        for endpoint in announced where !places.contains(where: { !$0.kept && $0.endpoint == endpoint }) {
            look(at: Place(endpoint, kept: false))
        }
        speak()
    }

    func end() {
        over = true
        places.forEach { $0.asking?.cancel() }
        places = []
    }

    private func look(at place: Place) {
        places.append(place)
        place.asking = Task { @MainActor [weak self] in
            while !Task.isCancelled, let self, !self.over {
                let heard = await self.ask(place)
                self.speak()
                // A PC that was asleep, or whose Totems was not running,
                // comes back at the address it had, and nothing else would
                // notice.
                try? await Task.sleep(nanoseconds: heard ? 3_000_000_000 : 1_000_000_000)
            }
        }
    }

    /// Ask once: whether anybody answered.
    @MainActor
    private func ask(_ place: Place) async -> Bool {
        let at = await Sync.resolve(place.endpoint, patient: false)
        guard !over, !Task.isCancelled else { return true }
        var answer = Link.Answer.none
        if let (host, port) = at {
            place.address = "\(host):\(port)"
            // Bonjour finds the PC where it was last too: it is asked there
            // already.
            if !place.kept, places.contains(where: { $0 !== place && $0.address == place.address }) {
                (place.address, place.word) = ("", .nowhere)
                return true
            }
            let link = Link(host: host, port: port, key: key)
            answer = await link.ask("GET", "/v1/manifest")
            guard !over, !Task.isCancelled else { return true }
            if case .proven(let status, let body) = answer {
                let proof = Proof(link: link, status: status, body: body, moved: !place.kept)
                if place.kept || !keptIsFirst {
                    count(proof)
                } else {
                    second = second ?? proof
                }
                return true
            }
        }
        if place.kept {
            keptHasSpoken()
        }
        guard !over else { return true }
        guard case .unproven(let status) = answer else {
            // One request can fail for the phone's own sake (it was away for
            // a moment): only the second takes the word back.
            place.silent += 1
            if place.silent > 1 {
                place.word = .nowhere
            }
            return false
        }
        place.silent = 0
        // Which machine says so? Only one with the PC's id is heard, and
        // only for what the panel says: that is anybody's to announce.
        var word = Word.nowhere
        if status == 401 || status == 403, let (host, port) = at, let who = try? await Sync.hello(host, port) {
            guard !over, !Task.isCancelled else { return true }
            if who.id == pc.id {
                word = status == 403 ? .refused(who) : .older
            } else if place.kept {
                another(who)
            }
        }
        place.word = word
        return true
    }

    /// The kept address has had the first say.
    private func keptHasSpoken() {
        keptIsFirst = false
        if let second {
            count(second)
        } else {
            lookAtTheOthers()
        }
    }

    private func count(_ proof: Proof) {
        guard !over else { return }
        end()
        proven(proof)
    }

    private func speak() {
        guard !over, !quiet else { return }
        let words = places.map(\.word)
        let word = words.first { if case .refused = $0 { true } else { false } } ?? (words.contains(.older) ? .older : .nowhere)
        if word != said {
            said = word
            says(word)
        }
    }
}

import Foundation
import Network
import Security
#if canImport(UIKit)
import UIKit
#endif

/// Phone Sync, the phone's half: find the PC on the network, pair with it
/// by the code its window shows, ask what it would send, and fetch it
/// (docs/ARCHITECTURE.md, "Phone Sync"). The PC is the hub: nothing is
/// chosen here. What goes where is the core's (totems_sync_*); this moves
/// the bytes. Everything is on the main thread but the requests.
final class Sync: ObservableObject {
    /// A PC that answered: its id is the PC's own, kept per install there.
    struct PC: Equatable, Codable {
        var id: String
        var name: String
        var host: String
        var port: Int
    }

    /// A PC that says it is there (Bonjour, _totems._tcp), not yet asked.
    struct Found: Identifiable, Equatable {
        let id: String
        let name: String
        let endpoint: NWEndpoint
    }

    /// What the PC would send: its ticked playlists.
    struct Offer: Equatable {
        struct List: Identifiable, Equatable {
            let name: String
            let files: Int
            var id: String { name }
        }
        var lists: [List]
        var files: Int
        var bytes: Int64
        var missing: Int
    }

    /// What a sync would do, before it runs.
    struct Todo: Equatable {
        var fetch = 0
        var fetchBytes: Int64 = 0
        var remove = 0
        var removeNamed = 0
        var missing = 0
        var unplaceable = 0
        /// Playlists changed on this phone that the PC's will replace, and
        /// ones the PC no longer offers.
        var replaced: [String] = []
        var droppedChanged: [String] = []
        /// More than the phone has room for, by this much.
        var short: Int64 = 0
        var free: Int64 = 0
        /// The phone is as the PC wants it: a sync would change nothing.
        var nothing = false
    }

    /// A sync that runs: the file it is at, and the bytes so far.
    struct Progress: Equatable {
        var file: Int
        var files: Int
        var bytes: Int64
        var ofBytes: Int64
    }

    /// The PCs found; none while it isn't being looked for.
    @Published private(set) var found: [Found] = []
    /// The local network is switched off for Totems in Settings.
    @Published private(set) var denied = false
    /// The PC a code is being typed for.
    @Published private(set) var chosen: PC?
    /// The PC this phone is paired with.
    @Published private(set) var paired: PC?
    /// Another PC, touched while one is paired. It is asked, and its code
    /// typed, with the paired one still paired (`change(to:)`).
    @Published private(set) var next: Found?
    @Published private(set) var offer: Offer?
    @Published private(set) var todo: Todo?
    /// Set while a sync runs.
    @Published private(set) var progress: Progress?
    /// How the last sync ended, for a while; and whether that was badly.
    @Published private(set) var result = ""
    @Published private(set) var resultIsError = false
    /// A request is under way.
    @Published private(set) var busy = false
    /// Why the last thing asked for didn't happen.
    @Published private(set) var problem = ""
    @Published private(set) var lastSynced: Date?

    static let service = "_totems._tcp"
    /// The port of an address typed without one.
    /// (totems_core::sync::PORT.)
    static let port = 47816

    private let root: URL
    /// The list of what sync itself wrote (the core's): not in Documents.
    private let kept: URL
    private let settings: UserDefaults
    private var plan: Plan?
    /// The PC's key, as read for the plan.
    private var key: String?
    private var fetcher: Fetcher?
    /// Where the token is kept: a test's settings have a place of their own.
    private let vault: String
    private var browser: NWBrowser?
    private var asking = 0
    private let session: URLSession = {
        let c = URLSessionConfiguration.ephemeral
        c.requestCachePolicy = .reloadIgnoringLocalCacheData
        c.urlCache = nil
        // The first request can come before the local-network question is answered.
        c.waitsForConnectivity = true
        c.timeoutIntervalForRequest = 10
        c.timeoutIntervalForResource = 15
        return URLSession(configuration: c)
    }()

    init(root: URL, settings: UserDefaults, suite: String?) {
        self.root = root
        self.settings = settings
        // A test's folder has its list beside it.
        kept = suite == nil
            ? FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0].appendingPathComponent("sync-kept.txt")
            : root.deletingLastPathComponent().appendingPathComponent("sync-kept.txt")
        vault = "app.totems.sync" + (suite.map { "." + $0 } ?? "")
        if let data = settings.data(forKey: "syncPC"), let pc = try? JSONDecoder().decode(PC.self, from: data), Keychain.get(vault, pc.id) != nil {
            paired = pc
        }
        lastSynced = settings.object(forKey: "syncLast") as? Date
    }

    // ------------------------------------------------------------ the panel

    /// The panel is open: look for PCs; paired, ask the PC what it has.
    func open() {
        problem = ""
        browse()
        if paired != nil, progress == nil {
            ask()
        }
    }

    func close() {
        browser?.cancel()
        if next != nil {
            // Midway to another PC: the paired one stays.
            drop()
        }
        (browser, found, chosen, next, problem, denied) = (nil, [], nil, nil, "", false)
        if progress == nil {
            (plan, todo) = (nil, nil)
        }
    }

    /// One of the PCs found: where is it, and is it Totems.
    func choose(_ pc: Found) {
        look(pc.name) { await Self.resolve(pc.endpoint) }
    }

    /// An address typed in: "192.168.1.20" or "192.168.1.20:47800".
    func choose(address: String) {
        let parts = address.trimmingCharacters(in: .whitespaces).split(separator: ":", omittingEmptySubsequences: false).map(String.init)
        guard (1...2).contains(parts.count), !parts[0].isEmpty, let port = parts.count == 2 ? Int(parts[1]) : Self.port, (1...65535).contains(port) else {
            problem = "Not an address"
            return
        }
        look(parts[0]) { (parts[0], port) }
    }

    /// Ask the PC at `place` who it is: then its code can be typed. If it
    /// can't be asked, the paired PC, if there is one, stands there again.
    private func look(_ name: String, at place: @escaping () async -> (String, Int)?) {
        run("Can't reach \(name)") { mine in
            guard let (host, port) = await place() else { throw Failure.unreachable }
            let pc = try await self.hello(host, port)
            // The last one touched, whichever answers last.
            guard mine == self.asking else { return }
            self.chosen = pc
        } failed: {
            self.next = nil
            if self.todo == nil {
                self.ask(quietly: true, under: self.problem)
            }
        }
    }

    /// The other copies of Totems on this network, while one is paired.
    var others: [Found] {
        guard let pc = paired else { return [] }
        return found.filter { $0.id != pc.id }
    }

    /// Another PC than the paired one. A phone has one hub, and it is let
    /// go only when the other PC has taken its code (`pair`): it went at
    /// this touch, so a wrong tap unpaired the phone. [Liam, 2026-12-27]
    /// "Switching to another PC unpairs the old one. Swap that order."
    func change(to pc: Found) {
        guard progress == nil else { return }
        (next, chosen) = (pc, nil)
        choose(pc)
    }

    /// Back to the paired PC, which needs no code for it, or with none to
    /// the list of PCs. A yes that is still on its way from the other PC is
    /// dropped too: that PC then lists a phone that has no key of it, until
    /// the phone is paired there after all.
    func unchoose() {
        drop()
        (chosen, next, problem) = (nil, nil, "")
        if todo == nil, progress == nil {
            ask()
        }
    }

    /// The six digits the PC's window shows. With the PC's yes it is the
    /// phone's PC, and only now is the one before it let go (what that one
    /// sent stays until the new one's first sync).
    func pair(code: String) {
        // (Pressed twice in one go it is asked once: the second would be
        // the latest, and the yes to the first an older request's answer.)
        guard let pc = chosen, !busy else { return }
        run("Can't reach \(pc.name)") { mine in
            let body = try JSONEncoder().encode(["code": code, "name": Self.deviceName, "device": self.device])
            let (data, status) = try await self.send(pc, "POST", "/v1/pair", body: body)
            guard status == 200 else { throw status == 403 ? Failure.said("The PC didn't take that code") : Failure.status(status) }
            struct Paired: Decodable { let token: String }
            let token = try JSONDecoder().decode(Paired.self, from: data).token
            // Not once the way back was taken, or the panel closed on it.
            guard mine == self.asking, self.progress == nil else { return }
            // In one go, and in this order: an app that is ended anywhere in
            // here is paired with one of the two PCs, never with none. So the
            // old one's key goes last, once the new one's name is kept
            // (`synchronize`: a `set` may end after it has returned).
            let (old, who) = (self.paired, try JSONEncoder().encode(pc))
            guard Keychain.set(token, self.vault, pc.id) else { throw Failure.said("The phone couldn't keep the PC's key") }
            self.settings.set(who, forKey: "syncPC")
            self.settings.synchronize()
            (self.offer, self.plan, self.key, self.todo) = (nil, nil, nil, nil)
            (self.paired, self.chosen, self.next) = (pc, nil, nil)
            if let old, old.id != pc.id {
                Keychain.remove(self.vault, old.id)
            }
            self.ask()
        }
    }

    // --------------------------------------------------------------- the PC

    private enum Failure: Error {
        case unreachable, forgotten
        case status(Int)
        case said(String)
    }

    /// What the paired PC would send. Where it was last, and if it has
    /// moved, where Bonjour now finds it. Not while another PC's code is
    /// asked for (`next`), and an answer that comes then, or an error, or
    /// the PC's new address, changes nothing.
    /// `quietly`: by itself, with what the panel says left as it is.
    /// `said`: what it says is of another PC ("Can't reach …"). It stays when
    /// this one answers, and when it can't be found either, until it is
    /// asked again: it was gone before it could be read.
    private func ask(quietly: Bool = false, under said: String = "") {
        guard let pc = paired, next == nil else { return }
        let vault = self.vault
        run(said.isEmpty ? "Looking for \(pc.name)…" : said, quietly: quietly, went: said) { mine in
            // The keychain is another process: its answer isn't waited for
            // on the main thread.
            let known = await Task.detached(operation: { Keychain.get(vault, pc.id) }).value
            guard let token = known, mine == self.asking else { return }
            var (data, status): (Data, Int)
            do {
                (data, status) = try await self.send(pc, "GET", "/v1/manifest", token: token)
                // 503: the PC doesn't know yet what it offers (it has just
                // started, or its playlists' drive isn't there). That is not
                // "nothing": nothing is planned from it, or every synced file
                // would be offered for removal. Asked again while the panel is
                // open, for half a minute.
                var tries = 0
                while status == 503, tries < 15, mine == self.asking, self.browser != nil {
                    tries += 1
                    try await Task.sleep(nanoseconds: 2_000_000_000)
                    guard mine == self.asking else { return }
                    (data, status) = try await self.send(pc, "GET", "/v1/manifest", token: token)
                }
            } catch {
                guard mine == self.asking else { return }
                // Not where it was last (another address from the router,
                // another port): Bonjour may have found it meanwhile, and
                // `took` let it be while this was under way.
                if await self.relocate(pc) {
                    return self.ask(quietly: quietly, under: said)
                }
                // Asked again while the panel is open: a PC that was asleep,
                // or whose Totems was not running, comes back at the address
                // it had, and nothing else would notice.
                DispatchQueue.main.asyncAfter(deadline: .now() + 3) { [weak self] in
                    guard let self, mine == self.asking, self.browser != nil, self.paired == pc, self.progress == nil else { return }
                    self.ask(quietly: true)
                }
                throw error
            }
            if status == 503 {
                throw Failure.said("\(pc.name) isn't ready yet")
            }
            if status == 401 {
                throw Failure.forgotten
            }
            guard status == 200 else { throw Failure.status(status) }
            // The core reads the list against what is on the phone: a look
            // at every file, so not on this thread.
            let (root, kept) = (self.root.path, self.kept.path)
            let planned: Result<Plan, Failure> = await Task.detached {
                var why: UnsafeMutablePointer<CChar>?
                let p = data.withUnsafeBytes { totems_sync_plan($0.bindMemory(to: UInt8.self).baseAddress, data.count, root, kept, &why) }
                defer { totems_string_free(why) }
                if let p {
                    return .success(Plan(p))
                }
                return .failure(.said(why.map { String(cString: $0) } ?? "The PC's list can't be read"))
            }.value
            let plan = try planned.get()
            let place = self.root
            let room = await Task.detached {
                (try? place.resourceValues(forKeys: [.volumeAvailableCapacityForImportantUsageKey]))?.volumeAvailableCapacityForImportantUsage
            }.value
            // Not an older request's answer (another PC was touched
            // meanwhile): its plan under the new PC's name could be run.
            guard mine == self.asking, self.progress == nil else { return }
            var t = TotemsSyncTodo()
            totems_sync_todo(plan.p, &t)
            let lists = plan.names(0).compactMap { line -> Offer.List? in
                let parts = line.split(separator: "\t", omittingEmptySubsequences: false)
                return parts.count == 2 ? Offer.List(name: String(parts[0]), files: Int(parts[1]) ?? 0) : nil
            }
            // The sizes are the PC's word: none so big that a sum of them
            // is no number any more (which stops the app).
            let most: Int64 = 1 << 60
            var todo = Todo(fetch: Int(t.fetch), fetchBytes: min(Int64(clamping: t.fetch_bytes), most), remove: Int(t.remove), removeNamed: Int(t.remove_named), missing: Int(t.missing), unplaceable: Int(t.unplaceable), replaced: plan.names(1), droppedChanged: plan.names(2))
            todo.nothing = t.nothing != 0
            // Room: what comes, less what goes first.
            if let free = room.map({ min(max($0, 0), most) }) {
                todo.free = free
                todo.short = max(0, todo.fetchBytes - min(Int64(clamping: t.remove_bytes), most) - free)
            }
            (self.plan, self.key, self.todo) = (plan, token, todo)
            self.offer = Offer(lists: lists, files: Int(t.fetch) + Int(t.there), bytes: todo.fetchBytes, missing: todo.missing)
        }
    }

    // ---------------------------------------------------------------- a sync

    /// Make the phone as the PC says: what it no longer lists goes, what is
    /// new is fetched, and its playlists are written last. One at a time.
    func start() {
        guard let plan, let todo, todo.short == 0, !todo.nothing, progress == nil, let pc = paired, let token = key else { return }
        (self.plan, result, problem) = (nil, "", "")
        progress = Progress(file: min(1, todo.fetch), files: todo.fetch, bytes: 0, ofBytes: todo.fetchBytes)
        // The screen stays on: with the app gone from the front the sync stops.
        #if canImport(UIKit)
        UIApplication.shared.isIdleTimerDisabled = true
        #endif
        report(pc, token, ["state": "start", "files": todo.fetch, "bytes": todo.fetchBytes])
        let f = Fetcher(plan: plan, base: "http://\(pc.host):\(pc.port)/v1/file/", token: token, tell: { [weak self] now in
            if self?.progress != nil {
                self?.progress = now
            }
        }, end: { [weak self] end in
            self?.ended(end, pc, token)
        })
        fetcher = f
        f.begin()
    }

    /// Stop the sync that runs: what has come stays, and the playlists name it.
    func stop() {
        fetcher?.stop()
    }

    private func ended(_ end: Fetcher.End, _ pc: PC, _ token: String) {
        (fetcher, progress) = (nil, nil)
        #if canImport(UIKit)
        UIApplication.shared.isIdleTimerDisabled = false
        #endif
        keepOutOfBackup()
        var parts: [String]
        if end.forgotten {
            forget()
            parts = ["Pair again: the PC no longer knows this phone"]
        } else if end.stopped || end.lost {
            report(pc, token, ["state": "stopped"])
            parts = ["Sync stopped", "\(end.done.placed) new"]
            if end.lost {
                parts.append("the PC stopped answering")
            } else if end.full {
                parts.append("the phone is full")
            }
        } else {
            report(pc, token, ["state": "done", "new": Int(end.done.placed), "removed": Int(end.done.removed), "failed": Int(end.done.left)])
            parts = ["Synced", "\(end.done.placed) new", "\(end.done.removed) removed"]
            if end.done.left > 0 {
                parts.append("\(end.done.left) failed")
            }
            lastSynced = Date()
            settings.set(lastSynced, forKey: "syncLast")
        }
        if let error = end.error {
            parts.append(error)
        }
        let said = parts.joined(separator: "  ·  ")
        (result, resultIsError) = (said, end.forgotten || end.lost || end.full || end.error != nil)
        // What the panel last showed is no longer what a sync would do.
        todo = nil
        if browser != nil, paired != nil {
            ask()
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 8) { [weak self] in
            if self?.result == said {
                self?.result = ""
            }
        }
    }

    /// The hub's view of this phone. Nothing waits for it.
    private func report(_ pc: PC, _ token: String, _ what: [String: Any]) {
        guard let body = try? JSONSerialization.data(withJSONObject: what) else { return }
        Task { _ = try? await self.send(pc, "POST", "/v1/report", body: body, token: token) }
    }

    /// [Liam, 2026-12-26, to the PC's session] The sounds that mirror the
    /// PC's drives stay out of the phone's backup (they come again from the
    /// PC); the playlists stay in it. The folders are the tree's tops: a
    /// drive's letter, or UNC.
    private func keepOutOfBackup() {
        let tops = (try? FileManager.default.contentsOfDirectory(at: root, includingPropertiesForKeys: [.isDirectoryKey])) ?? []
        for var top in tops {
            let name = top.lastPathComponent
            let drive = name.count == 1 && name.first!.isASCII && name.first!.isLetter
            guard drive || name == "UNC", (try? top.resourceValues(forKeys: [.isDirectoryKey]))?.isDirectory == true else { continue }
            var values = URLResourceValues()
            values.isExcludedFromBackup = true
            try? top.setResourceValues(values)
        }
    }

    /// "212 MB", "1.4 GB": the PC counts the same way (1 MB = 1,048,576).
    static func amount(_ bytes: Int64) -> String {
        let mb = Double(bytes) / 1_048_576
        return mb >= 1024 ? String(format: "%.1f GB", mb / 1024) : mb >= 1 ? String(format: "%.0f MB", mb) : "\(max(1, bytes / 1024)) KB"
    }

    /// "96 of 212 MB": both in the unit of the whole.
    static func amount(_ bytes: Int64, of all: Int64) -> String {
        let mb = Double(all) / 1_048_576
        if mb >= 1024 {
            return String(format: "%.1f of %.1f GB", Double(bytes) / 1_073_741_824, mb / 1024)
        }
        return mb >= 1 ? String(format: "%.0f of %.0f MB", Double(bytes) / 1_048_576, mb) : "\(bytes / 1024) of \(max(1, all / 1024)) KB"
    }

    /// The PC no longer knows this phone (taken off its list there): it
    /// has to be paired again.
    private func forget() {
        if let pc = paired {
            Keychain.remove(vault, pc.id)
        }
        settings.removeObject(forKey: "syncPC")
        (paired, offer, plan, key, todo) = (nil, nil, nil, nil, nil)
    }

    /// One thing at a time, the last asked for wins.
    /// The work is the main thread's (`@MainActor`: without it, what it
    /// sets after its first wait was set on another thread, under the
    /// views that read it). An answer for an older request than the
    /// newest changes nothing, a "forgotten" included: the work is given
    /// its number, and looks whether it is still `asking` after each wait.
    /// `went`: what the panel says if nothing went wrong. `failed`: what is
    /// done if something did, once the panel says it.
    private func run(_ unreachable: String, quietly: Bool = false, went: String = "", _ work: @escaping @MainActor (Int) async throws -> Void, failed: @escaping @MainActor () -> Void = {}) {
        asking += 1
        let mine = asking
        busy = true
        if !quietly {
            problem = ""
        }
        Task { @MainActor in
            var (wrong, forgotten): (String?, Bool) = (nil, false)
            do {
                try await work(mine)
            } catch Failure.said(let text) {
                wrong = text
            } catch Failure.forgotten {
                forgotten = true
                wrong = "Pair again: the PC no longer knows this phone"
            } catch Failure.status(let code) {
                wrong = "The PC answered \(code)"
            } catch {
                wrong = unreachable
            }
            guard mine == self.asking else { return }
            if forgotten {
                self.forget()
            }
            (self.busy, self.problem) = (false, wrong ?? went)
            if wrong != nil {
                failed()
            }
        }
    }

    /// What is under way is not wanted any more: no answer to it changes
    /// anything.
    private func drop() {
        asking += 1
        busy = false
    }

    /// The paired PC is where Bonjour finds it now, if that is another
    /// address than the one kept: true if it was moved there. (Finding out
    /// takes a while, and another PC may have been touched meanwhile.)
    @MainActor
    private func relocate(_ pc: PC) async -> Bool {
        guard let now = found.first(where: { $0.id == pc.id }), let (host, port) = await Self.resolve(now.endpoint),
              paired == pc, next == nil, (host, port) != (pc.host, pc.port) else { return false }
        let moved = PC(id: pc.id, name: now.name, host: host, port: port)
        settings.set(try? JSONEncoder().encode(moved), forKey: "syncPC")
        paired = moved
        return true
    }

    private func hello(_ host: String, _ port: Int) async throws -> PC {
        struct Hello: Decodable {
            let v: Int
            let name: String
            let id: String
        }
        var pc = PC(id: "", name: host, host: host, port: port)
        let (data, status) = try await send(pc, "GET", "/v1/hello")
        guard status == 200, let h = try? JSONDecoder().decode(Hello.self, from: data) else { throw Failure.said("No Totems at \(host)") }
        guard h.v == 1 else { throw Failure.said("\(h.name) has another version of Totems") }
        (pc.id, pc.name) = (h.id, h.name)
        return pc
    }

    private func send(_ pc: PC, _ method: String, _ path: String, body: Data? = nil, token: String? = nil) async throws -> (Data, Int) {
        guard let url = URL(string: "http://\(pc.host):\(pc.port)\(path)") else { throw Failure.unreachable }
        var request = URLRequest(url: url)
        request.httpMethod = method
        if let body {
            request.httpBody = body
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        }
        if let token {
            request.setValue("Bearer " + token, forHTTPHeaderField: "Authorization")
        }
        let (data, response) = try await session.data(for: request)
        return (data, (response as? HTTPURLResponse)?.statusCode ?? 0)
    }

    /// This install, so that pairing again replaces its old line on the PC.
    private var device: String {
        if let id = settings.string(forKey: "syncDevice") {
            return id
        }
        let id = UUID().uuidString
        settings.set(id, forKey: "syncDevice")
        return id
    }

    private static var deviceName: String {
        #if canImport(UIKit)
        UIDevice.current.name
        #else
        "Phone"
        #endif
    }

    // -------------------------------------------------------------- Bonjour

    private func browse() {
        guard browser == nil else { return }
        let params = NWParameters()
        params.includePeerToPeer = false
        let b = NWBrowser(for: .bonjourWithTXTRecord(type: Self.service, domain: nil), using: params)
        b.stateUpdateHandler = { [weak self] state in
            // Refused by the system: the Local Network switch is off.
            if case .waiting(let error) = state, case .dns(let code) = error, code == DNSServiceErrorType(kDNSServiceErr_PolicyDenied) {
                self?.denied = true
            } else if case .ready = state {
                self?.denied = false
            } else if case .failed = state {
                // (After a while in the background, for one.) Looked for
                // again, if the panel is still open.
                DispatchQueue.main.asyncAfter(deadline: .now() + 2) {
                    guard let self, let old = self.browser, old === b else { return }
                    old.cancel()
                    self.browser = nil
                    self.browse()
                }
            }
        }
        b.browseResultsChangedHandler = { [weak self] results, _ in
            self?.took(results)
        }
        b.start(queue: .main)
        browser = b
    }

    private func took(_ results: Set<NWBrowser.Result>) {
        var all: [Found] = []
        for r in results {
            guard case .service(let service, _, _, _) = r.endpoint else { continue }
            var (id, name) = (service, service)
            if case .bonjour(let txt) = r.metadata {
                id = txt["id"] ?? id
                name = txt["name"] ?? name
            }
            if !all.contains(where: { $0.id == id }) {
                all.append(Found(id: id, name: name, endpoint: r.endpoint))
            }
        }
        found = all.sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
        if let pc = paired {
            // The paired PC has another address than last time.
            if next == nil, !busy, offer == nil {
                Task { @MainActor in
                    if await self.relocate(pc) {
                        self.ask()
                    }
                }
            }
        } else if chosen == nil, !busy, problem.isEmpty, found.count == 1 {
            // The only one there is: no need to pick it.
            choose(found[0])
        }
    }

    /// A service's address and port. URLSession wants a URL, so a
    /// connection is opened only to see where it goes: IPv4, as an IPv6
    /// link-local address needs a zone that URLs carry badly.
    private static func resolve(_ endpoint: NWEndpoint) async -> (String, Int)? {
        await withCheckedContinuation { (found: CheckedContinuation<(String, Int)?, Never>) in
            let params = NWParameters.tcp
            (params.defaultProtocolStack.internetProtocol as? NWProtocolIP.Options)?.version = .v4
            let c = NWConnection(to: endpoint, using: params)
            var done = false
            let finish = { (place: (String, Int)?) in
                guard !done else { return }
                done = true
                c.stateUpdateHandler = nil
                c.cancel()
                found.resume(returning: place)
            }
            c.stateUpdateHandler = { state in
                switch state {
                case .ready:
                    if case .hostPort(let host, let port)? = c.currentPath?.remoteEndpoint, case .ipv4(let a) = host {
                        finish((a.rawValue.map { String($0) }.joined(separator: "."), Int(port.rawValue)))
                    } else {
                        finish(nil)
                    }
                case .failed, .cancelled:
                    finish(nil)
                default:
                    break
                }
            }
            c.start(queue: .main)
            // Waiting: the local-network question may be on the screen.
            DispatchQueue.main.asyncAfter(deadline: .now() + 10) { finish(nil) }
        }
    }
}

/// One sync as the core planned it (totems_sync_plan).
final class Plan: @unchecked Sendable {
    let p: OpaquePointer

    init(_ p: OpaquePointer) {
        self.p = p
    }

    deinit {
        totems_sync_free(p)
    }

    /// 0: the PC's playlists as "name<tab>lines"; 1: playlists changed here
    /// that the PC's replace; 2: changed here and no longer offered.
    func names(_ which: UInt32) -> [String] {
        guard let s = totems_sync_names(p, which) else { return [] }
        defer { totems_string_free(s) }
        return String(cString: s).split(separator: "\n").map(String.init)
    }
}

/// The files of one sync, four at a time: each lands in a temp file of the
/// system's and is handed to the core there and then, which checks it and
/// moves it into the tree. Everything here runs on one queue of its own.
final class Fetcher: NSObject, URLSessionDownloadDelegate {
    struct End {
        var done = TotemsSyncDone()
        var error: String?
        var stopped = false
        /// The PC answered 401: this phone is off its list.
        var forgotten = false
        /// File after file failed: the PC is gone (asleep, off the network).
        var lost = false
        /// No room left on the phone.
        var full = false
    }

    private let plan: Plan
    private let base: String
    private let token: String
    private let tell: (Sync.Progress) -> Void
    private let end: (End) -> Void
    private let queue: OperationQueue = {
        let q = OperationQueue()
        q.maxConcurrentOperationCount = 1
        return q
    }()
    private var session: URLSession!
    /// Still to fetch, the next one last: id, size.
    private var waiting: [(String, Int64)] = []
    /// Under way: the task's number, and the bytes it has.
    private var flying: [Int: Int64] = [:]
    /// Tasks whose file has been dealt with.
    private var settled: Set<Int> = []
    private var files = 0
    private var settledFiles = 0
    private var bytes: Int64 = 0
    private var ofBytes: Int64 = 0
    private var out = End()
    private var over = false
    private var told = Date.distantPast
    /// Files that failed one after the other.
    private var failures = 0
    /// Each file's size as the PC listed it, by its task.
    private var sizes: [Int: Int64] = [:]
    /// Files asked for a second time, and how many of them wait for it.
    private var again: Set<String> = []
    private var pending = 0
    private var halted = false
    /// Tasks the PC answered 503: it doesn't know just now what it offers.
    private var unready: Set<Int> = []
    /// A failed file is asked for once more, this much later: a moment
    /// without Wi-Fi fails the four under way together, and that was "the
    /// PC stopped answering".
    private static let retryAfter = 3.0

    init(plan: Plan, base: String, token: String, tell: @escaping (Sync.Progress) -> Void, end: @escaping (End) -> Void) {
        self.plan = plan
        self.base = base
        self.token = token
        self.tell = tell
        self.end = end
        super.init()
        let c = URLSessionConfiguration.ephemeral
        c.requestCachePolicy = .reloadIgnoringLocalCacheData
        c.urlCache = nil
        c.httpMaximumConnectionsPerHost = 4
        c.timeoutIntervalForRequest = 30
        session = URLSession(configuration: c, delegate: self, delegateQueue: queue)
    }

    func begin() {
        queue.addOperation { [self] in
            // First what goes: the room is free, and the core's list is open.
            _ = totems_sync_clear(plan.p)
            var from: UInt32 = 0
            while let s = totems_sync_fetch(plan.p, from, 1000) {
                let lines = String(cString: s).split(separator: "\n")
                totems_string_free(s)
                for line in lines {
                    let parts = line.split(separator: "\t")
                    if parts.count == 2 {
                        waiting.append((String(parts[0]), min(max(Int64(parts[1]) ?? 0, 0), 1 << 40)))
                    }
                }
                from += UInt32(lines.count)
                if lines.count < 1000 {
                    break
                }
            }
            (files, ofBytes) = (waiting.count, waiting.reduce(0) { $0.addingReportingOverflow($1.1).overflow ? .max : $0 + $1.1 })
            waiting.reverse()
            fill()
        }
    }

    func stop() {
        queue.addOperation { [self] in
            guard !over else { return }
            out.stopped = true
            halt()
        }
    }

    /// No more files: the ones under way are cut off.
    private func halt() {
        (waiting, halted, pending) = ([], true, 0)
        session.getAllTasks { tasks in tasks.forEach { $0.cancel() } }
        fill()
    }

    private func fill() {
        while flying.count < 4, let (id, size) = waiting.popLast() {
            guard let url = URL(string: base + id) else { continue }
            var request = URLRequest(url: url)
            request.setValue("Bearer " + token, forHTTPHeaderField: "Authorization")
            let task = session.downloadTask(with: request)
            task.taskDescription = id
            flying[task.taskIdentifier] = 0
            sizes[task.taskIdentifier] = size
            task.resume()
        }
        // (Not for every file: each word of it is the whole screen worked out again.)
        say(now: flying.isEmpty && waiting.isEmpty && pending == 0)
        if flying.isEmpty, waiting.isEmpty, pending == 0, !over {
            over = true
            // Also after a stop: the playlists then name what is here.
            var done = TotemsSyncDone()
            if let error = totems_sync_finish(plan.p, &done) {
                out.error = String(cString: error)
                totems_string_free(error)
            }
            out.done = done
            out.lost = out.lost || (failures > 0 && failures >= min(4, files) && !out.stopped && !out.forgotten)
            if out.full {
                // (The playlists don't go on a full disk either: one word is enough.)
                out.error = nil
            }
            session.finishTasksAndInvalidate()
            let (end, out) = (self.end, self.out)
            DispatchQueue.main.async { end(out) }
        }
    }

    private func say(now: Bool = false) {
        guard now || Date().timeIntervalSince(told) > 0.1 else { return }
        told = Date()
        let p = Sync.Progress(file: min(settledFiles + 1, files), files: files, bytes: min(bytes + flying.values.reduce(0, +), ofBytes), ofBytes: ofBytes)
        let tell = self.tell
        DispatchQueue.main.async { tell(p) }
    }

    func urlSession(_ session: URLSession, downloadTask: URLSessionDownloadTask, didWriteData bytesWritten: Int64, totalBytesWritten: Int64, totalBytesExpectedToWrite: Int64) {
        if flying[downloadTask.taskIdentifier] != nil {
            flying[downloadTask.taskIdentifier] = totalBytesWritten
            say()
        }
        // More than the PC listed is not that file (the core would refuse
        // it at its end): not taken to that end, which may never come.
        if let size = sizes[downloadTask.taskIdentifier], size > 0, totalBytesWritten > size {
            downloadTask.cancel()
        }
    }

    /// The file is in a temp place that is gone when this returns: the core
    /// takes it now.
    func urlSession(_ session: URLSession, downloadTask: URLSessionDownloadTask, didFinishDownloadingTo location: URL) {
        let status = (downloadTask.response as? HTTPURLResponse)?.statusCode ?? 0
        if status == 503 {
            // This file's failure (asked for once more), not "no longer
            // offered", which is 404.
            unready.insert(downloadTask.taskIdentifier)
            return
        }
        settled.insert(downloadTask.taskIdentifier)
        settledFiles += 1
        guard status == 200, let id = downloadTask.taskDescription else {
            out.forgotten = out.forgotten || status == 401
            return
        }
        if let refused = totems_sync_place(plan.p, id, location.path) {
            // Not the file the PC listed (it changed there meanwhile): the next sync fetches it.
            totems_string_free(refused)
        } else {
            bytes += flying[downloadTask.taskIdentifier] ?? 0
            failures = 0
        }
        flying[downloadTask.taskIdentifier] = 0
    }

    /// The download could not be written.
    private static func isFull(_ error: Error?) -> Bool {
        var next = error as NSError?
        while let e = next {
            switch (e.domain, e.code) {
            case (NSPOSIXErrorDomain, Int(ENOSPC)), (NSURLErrorDomain, NSURLErrorCannotCreateFile), (NSURLErrorDomain, NSURLErrorCannotWriteToFile),
                 (NSCocoaErrorDomain, NSFileWriteOutOfSpaceError):
                return true
            default: next = e.userInfo[NSUnderlyingErrorKey] as? NSError
            }
        }
        return false
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        let size = sizes.removeValue(forKey: task.taskIdentifier) ?? 0
        flying.removeValue(forKey: task.taskIdentifier)
        let failed = (error.map { ($0 as NSError).code != NSURLErrorCancelled } ?? false) || unready.remove(task.taskIdentifier) != nil
        // The phone's own fault, and the next file's too.
        if failed, !halted, Self.isFull(error) {
            (out.stopped, out.full) = (true, true)
            settledFiles += 1
            return halt()
        }
        // (Not one that ran to its timeout: a PC that says nothing for
        // 30 s is gone, and is not waited for twice.)
        let silent = (error as NSError?)?.code == NSURLErrorTimedOut
        if failed, !silent, !halted, !settled.contains(task.taskIdentifier), let id = task.taskDescription, again.insert(id).inserted {
            pending += 1
            DispatchQueue.global().asyncAfter(deadline: .now() + Self.retryAfter) { [self] in
                queue.addOperation { [self] in
                    guard !halted else { return }
                    pending -= 1
                    waiting.append((id, size))
                    fill()
                }
            }
            return fill()
        }
        if !settled.contains(task.taskIdentifier) {
            settledFiles += 1
        }
        if failed {
            failures += 1
        }
        // Not one request after the other into a PC that is gone, each to its timeout.
        if out.forgotten || failures >= 4, !waiting.isEmpty {
            out.lost = !out.forgotten
            halt()
        } else {
            fill()
        }
    }
}

/// The PC's key for this phone, in the keychain: there after a restart
/// before the phone is unlocked again only once it has been unlocked once.
enum Keychain {
    private static func item(_ service: String, _ account: String) -> [CFString: Any] {
        [kSecClass: kSecClassGenericPassword, kSecAttrService: service, kSecAttrAccount: account]
    }

    static func set(_ value: String, _ service: String, _ account: String) -> Bool {
        remove(service, account)
        var add = item(service, account)
        add[kSecValueData] = Data(value.utf8)
        add[kSecAttrAccessible] = kSecAttrAccessibleAfterFirstUnlock
        return SecItemAdd(add as CFDictionary, nil) == errSecSuccess
    }

    static func get(_ service: String, _ account: String) -> String? {
        var ask = item(service, account)
        ask[kSecReturnData] = true
        ask[kSecMatchLimit] = kSecMatchLimitOne
        var out: CFTypeRef?
        guard SecItemCopyMatching(ask as CFDictionary, &out) == errSecSuccess, let data = out as? Data else { return nil }
        return String(data: data, encoding: .utf8)
    }

    static func remove(_ service: String, _ account: String) {
        SecItemDelete(item(service, account) as CFDictionary)
    }
}

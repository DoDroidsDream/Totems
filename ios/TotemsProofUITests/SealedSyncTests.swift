import XCTest

/// The seals (TotemsProof/Seal.swift, compiled into the tests too) against
/// the protocol's worked example: the seven macs of core's
/// key::tests::the_worked_example, so that neither half can change alone.
/// The app isn't started.
final class SealTests: XCTestCase {
    private let key = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f"
    private let nonce = "0123456789abcdef0123456789abcdef"
    private let list = Data(#"{"v":1,"name":"STUDIO-PC","id":"install-1","files":[],"playlists":[]}"#.utf8)

    func testTheWorkedExample() {
        let to = "192.168.1.20"
        XCTAssertEqual(Seal.request(key, "GET", to: to, "/v1/manifest", nonce), "c0239935bef44d33bb0c0e203362f64a5e178d1da041793071ddf9ac4613cb02")
        XCTAssertEqual(Seal.answer(key, nonce, 200, list), "a84b1c111382d8d2578a270d27b76523edd3b95c55f18e161638090e5d9fe312")
        XCTAssertEqual(Seal.answer(key, nonce, 503), "a8c6b9d777d750b60009d51932fbf8152cf3cf2b7eeec49e9b5e6fba7b102c2a")
        XCTAssertEqual(Seal.request(key, "POST", to: to, "/v1/report", nonce, Data(#"{"state":"stopped"}"#.utf8)), "62cf1698af410eaeae64581ad89423a9f1307549f04e50912f9a98b4ed0e8607")
        XCTAssertEqual(Seal.answer(key, nonce, 204), "c9b9835a3033ddcb2c32494a2fa594288c31ff69de967909b1f464a854ea8acd")
        XCTAssertEqual(Seal.request(key, "GET", to: to, "/v1/file/af63dc4c8601ec8c", nonce), "6e9345992f9f7e0da685a3295b19d8d6e593d4527f4c892dfd7058cf415c1ed4")
        XCTAssertEqual(Seal.answer(key, nonce, 404), "c3be1fa43e64d1534a7bc685aceae4ee8d66505e84db5cf4d85de8a483c353e4")
    }

    /// Only the whole seal of that answer, to that request, proves it.
    func testWhatProvesNothing() {
        let right = Seal.answer(key, nonce, 200, list)
        XCTAssert(Seal.proves(right, key, nonce, 200, list))
        for wrong in ["", String(right.dropLast()), right + "0", right.uppercased(), "0" + right.dropFirst(), String(repeating: "0", count: 64)] {
            XCTAssertFalse(Seal.proves(wrong, key, nonce, 200, list), wrong)
        }
        XCTAssertFalse(Seal.proves(right, key, nonce, 503, list), "another status")
        XCTAssertFalse(Seal.proves(right, key, nonce, 200), "another body")
        XCTAssertFalse(Seal.proves(right, key, Seal.nonce(), 200, list), "an answer to another request")
        XCTAssertFalse(Seal.proves(right, String(key.reversed()), nonce, 200, list), "another key")
        XCTAssertFalse(Seal.proves(Seal.answer("", nonce, 200, list), "", nonce, 200, list), "everybody has the empty key")
    }

    func testANumberForEachRequest() {
        let numbers = (0..<1000).map { _ in Seal.nonce() }
        XCTAssertEqual(Set(numbers).count, 1000)
        XCTAssert(numbers.allSatisfy { $0.count == 32 && $0.allSatisfy { "0123456789abcdef".contains($0) } }, numbers[0])
    }
}

/// Phone Sync among machines that are not the PC. The PCs and the machines
/// are ios/stand_ins.py's, which says how to run these: skipped without it
/// (TEST_RUNNER_SYNC_STAGE, its port). They are on this machine's loopback,
/// where alone the app looks for PCs in a test, and announced with a subtype
/// that it is told here: no real PC is found, asked or typed a code into.
///
/// The PC (core's sync_serve) stands behind a door, a machine that passes
/// on what it is asked. There the phone finds it and pairs with it, and so
/// a test sees all that the phone sends, and can put another machine at the
/// PC's address.
final class SealedSyncTests: XCTestCase {
    private let app = XCUIApplication()
    private let pc = "Seal PC", id = "5ea1000000000001"
    private var stage: Int?
    private var service = ""

    /// The ways a machine answers in the PC's place: stand_ins.py tells what
    /// each does.
    private let ways = ["plain", "wrong", "replay", "503", "403", "relay", "401", "challenge", "redirect", "silence", "endless", "drip"]

    /// What a text says, or nil without one. (In one look: between two it
    /// can go, and that fails the test.)
    private func text(_ id: String) -> String? { (try? app.staticTexts[id].snapshot())?.label }
    private var named: String? { text("sync-pc") }
    private var problem: String? { text("sync-problem") }
    private var counts: String? { text("sync-counts") }
    /// What the name's line says.
    private var said: String? { text("status") }
    private var go: XCUIElement { app.buttons["sync-go"] }
    private var pairButton: XCUIElement { app.buttons["pair"] }

    override func setUpWithError() throws {
        continueAfterFailure = false
        stage = ProcessInfo.processInfo.environment["SYNC_STAGE"].flatMap(Int.init)
        try XCTSkipIf(stage == nil, "no SYNC_STAGE: no stand-ins to sync with")
        try tell("reset")
        service = try tell("about")["type"] as? String ?? ""
    }

    /// Whatever a test did: the key was sent to no machine, in no way, no two
    /// requests had the same number, and one for a machine in the PC's place
    /// was sealed for that machine's address, where the PC takes none.
    override func tearDownWithError() throws {
        guard stage != nil else { return }
        app.terminate()
        let sent = try tell("sent")
        XCTAssertEqual(sent["bearer"] as? [String], [], "sent the key, or an Authorization of any kind")
        XCTAssertEqual(sent["unsealed"] as? [String], [], "asked without a seal")
        XCTAssertEqual(sent["twice"] as? [String], [], "a number that was used before")
        XCTAssertEqual(sent["elsewhere"] as? [String], [], "sealed for another address than the one dialled")
        try tell("reset")
    }

    // ------------------------------------------------------------- the stage

    /// A command to ios/stand_ins.py, and its answer.
    @discardableResult
    private func tell(_ command: String, _ what: [String: Any] = [:]) throws -> [String: Any] {
        var request = URLRequest(url: URL(string: "http://127.0.0.1:\(stage!)/\(command)")!, timeoutInterval: 60)
        request.httpMethod = "POST"
        request.httpBody = try JSONSerialization.data(withJSONObject: what)
        let done = DispatchSemaphore(value: 0)
        var (answer, status): (Data?, Int) = (nil, 0)
        URLSession.shared.dataTask(with: request) { data, response, _ in
            (answer, status) = (data, (response as? HTTPURLResponse)?.statusCode ?? 0)
            done.signal()
        }.resume()
        done.wait()
        let told = try answer.flatMap { try JSONSerialization.jsonObject(with: $0) as? [String: Any] } ?? [:]
        guard status == 200 else { throw Wrong("\(command) \(what): \(status) \(told["error"] ?? "no stand-ins there")") }
        return told
    }

    private func about(_ one: String) throws -> [String: Any] { try tell("about", ["as": one]) }

    private func port(_ one: String) throws -> Int { try about(one)["port"] as? Int ?? 0 }

    private func code(_ one: String = "pc") throws -> String { try about(one)["code"] as? String ?? "" }

    /// What a machine was asked, in order: method, path, and the PC's answer
    /// if it passed that on.
    private func heard(_ one: String = "door") throws -> [[String: Any]] { try about(one)["heard"] as? [[String: Any]] ?? [] }

    /// The key the PC gave this phone, as the door saw it.
    private func key() throws -> String {
        guard let key = (try about("door")["tokens"] as? [String])?.last else { throw Wrong("no key was given") }
        return key
    }

    /// The PC, started (again), with a code and no phone unless `token` says
    /// so. What stands before it passes on to where it was.
    private func servePC(_ more: [String: Any] = [:]) throws {
        try tell("serve", ["as": "pc", "name": pc, "id": id, "folder": "pc"].merging(more) { $1 })
    }

    /// A machine with the PC's name and id: the PC's door ("pass"), or one
    /// that isn't it. It stays where it is if it is there already.
    private func door(_ way: String, as one: String = "door", _ more: [String: Any] = [:]) throws {
        try tell("machine", ["as": one, "name": pc, "id": id, "way": way, "to": try port("pc")].merging(more) { $1 })
    }

    /// Bonjour finds it, under the PC's id.
    private func announce(_ one: String = "door") throws {
        try tell("announce", ["as": one, "name": pc, "id": id, "port": try port(one)])
    }

    /// No longer announced, or gone altogether.
    private func withdraw(_ one: String = "door") throws { try tell("withdraw", ["as": one]) }
    private func quit(_ one: String = "door") throws { try tell("quit", ["as": one]) }

    // -------------------------------------------------------------- the panel

    private struct Wrong: LocalizedError {
        let what: String
        init(_ what: String) { self.what = what }
        var errorDescription: String? { what }
    }

    /// The test ends here if it doesn't come true.
    private func need(_ what: String, within: TimeInterval = 20, _ test: () throws -> Bool) throws {
        let end = Date().addingTimeInterval(within)
        while try !test() {
            guard Date() < end else { throw Wrong("\(what): the screen says \(app.staticTexts.allElementsBoundByIndex.map(\.label))") }
            Thread.sleep(forTimeInterval: 0.05)
        }
    }

    /// What the panel says while the PC is not found and a machine in its
    /// place answers this way. It goes on saying it, and plans nothing.
    private func need(wordOf way: String) throws {
        let word = switch way {
        case "403", "relay": "\(pc) doesn't know this phone"
        case "401": "\(pc) runs an older Totems"
        default: "Looking for \(pc)…"
        }
        try need("'\(word)', of a machine that answers '\(way)'") { problem == word }
        shot("36-seal-\(way)")
        let end = Date().addingTimeInterval(2)
        while Date() < end {
            guard counts == nil, !go.exists else { throw Wrong("a plan from a machine that answers '\(way)': \(counts ?? "")") }
            guard problem == word else { throw Wrong("'\(word)' and then '\(problem ?? "")'") }
            XCTAssertEqual(pairButton.exists, word.hasSuffix("know this phone"), "the code boxes, at '\(way)'")
            Thread.sleep(forTimeInterval: 0.1)
        }
    }

    /// The PC's list is there, with this playlist in it: found and proven,
    /// and no code asked for.
    private func need(list: String, of pc: String? = nil, within: TimeInterval = 20, _ what: String) throws {
        let row = app.descendants(matching: .any).matching(NSPredicate(format: "label BEGINSWITH %@", list)).firstMatch
        try need(what, within: within) { counts != nil && named == pc ?? self.pc && !pairButton.exists && row.exists }
        XCTAssertNil(problem, what)
    }

    private func shot(_ name: String) {
        let png = XCUIScreen.main.screenshot().pngRepresentation
        let keep = XCTAttachment(data: png, uniformTypeIdentifier: "public.png")
        (keep.name, keep.lifetime) = (name, .keepAlways)
        add(keep)
        if let dir = ProcessInfo.processInfo.environment["SHOT_DIR"] {
            try? png.write(to: URL(fileURLWithPath: dir).appendingPathComponent(name + ".png"))
        }
    }

    /// `kept`: the paired PC as the settings hold it, for this start alone.
    private func launch(fresh: Bool = false, kept: String? = nil) throws {
        app.launchEnvironment = ["TOTEMS_VOLUME_DB": "-60", "TOTEMS_TEST_ROOT": "TotemsSealTest", "TOTEMS_TEST_SERVICE": service]
        app.launchEnvironment["TOTEMS_TEST_RESET"] = fresh ? "1" : nil
        app.launchArguments = kept.map { ["-syncPC", "<" + $0.utf8.map { String(format: "%02x", $0) }.joined() + ">"] } ?? []
        app.launch()
        try need("the app") { app.buttons["playlists"].exists }
    }

    private func openPanel() {
        app.buttons["playlists"].tap()
        app.buttons["sync"].tap()
    }

    private func closePanel() throws {
        app.otherElements["close"].coordinate(withNormalizedOffset: CGVector(dx: 0.1, dy: 0.3)).tap()
        try need("the panel, closed") { !app.staticTexts["Sync with PC"].exists }
    }

    /// Type a code, for this PC and no other. (It throws: after a failed
    /// assert a test can go on.)
    private func pair(_ pc: String, _ code: String) throws {
        func sure() throws {
            guard named == pc, pairButton.exists else { throw Wrong("not \(pc) in the panel but '\(named ?? "")': no code is typed") }
        }
        try need("the code boxes of \(pc)") { pairButton.exists }
        try sure()
        app.typeText(code)
        try need("the six digits, taken") { pairButton.isEnabled }
        try sure()
        pairButton.tap()
    }

    /// Paired with the PC at its door, by its code. `synced`: its files are
    /// on the phone too. The panel is open.
    private func pairWithThePC(_ files: [String] = ["a", "b", "c"], synced: Bool = true) throws {
        try tell("folder", ["folder": "pc", "lists": ["Phone Mix": files]])
        try servePC()
        try door("pass")
        try announce()
        try launch(fresh: true)
        openPanel()
        try pair(pc, try code())
        try need(list: "Phone Mix", "paired")
        XCTAssert(counts?.hasPrefix("\(files.count) new") == true, counts ?? "")
        if synced {
            go.tap()
            try need("the first sync") { said == "Synced  ·  \(files.count) new  ·  0 removed" }
            openPanel()
            try need(list: "Phone Mix", "asked again")
            XCTAssertEqual(counts, "No new files")
        }
    }

    // -------------------------------------------------------------- the tests

    /// Every request but hello and the code is sealed, and the PC takes the
    /// seals: only a rightly sealed report makes it say how the sync went.
    func testTheKeyIsProvenAndNotSent() throws {
        try pairWithThePC()
        try need("the PC, told of the sync") {
            (try about("pc")["lines"] as? [String])?.last?.hasSuffix("last Some(Last { new: 3, removed: 0, failed: 0 })") == true
        }
        let asked = try heard()
        let paths = asked.compactMap { $0["path"] as? String }
        XCTAssertEqual(paths.filter { $0.hasPrefix("/v1/file/") }.count, 3)
        XCTAssert(paths.contains("/v1/manifest") && paths.contains("/v1/report"))
        XCTAssertEqual(asked.compactMap { $0["status"] as? Int }.filter { $0 >= 300 }, [], "\(paths)")
    }

    /// The PC has another address, and a machine stands at the one the phone
    /// has kept. Whatever that answers, nothing is planned from it and
    /// nothing goes: not a file, not the key. The PC is found all the same.
    func testAMachineAtThePCsAddress() throws {
        try pairWithThePC()
        var (last, now) = ("door", "other")
        for way in ways {
            try closePanel()
            try withdraw(last)
            try door(way, as: last)
            openPanel()
            try need(wordOf: way)
            try door("pass", as: now)
            try announce(now)
            try need(list: "Phone Mix", "the PC, with '\(way)' at its old address")
            XCTAssertEqual(counts, "No new files", way)
            // (It is asked where it is now from here on.)
            (last, now) = (now, last)
        }
    }

    /// Nobody is at the PC's last address, and a machine is announced under
    /// its id: found before the PC, and beside it.
    func testAMachineAnnouncedAsThePC() throws {
        try pairWithThePC()
        for way in ways {
            try closePanel()
            try quit()
            try door(way, as: "machine")
            try announce("machine")
            openPanel()
            try need(wordOf: way)
            try door("pass")
            try announce()
            try need(list: "Phone Mix", "the PC, found after '\(way)'")
            XCTAssertEqual(counts, "No new files", way)

            // The PC moves once more, and both are there from the start.
            try closePanel()
            try quit()
            try door("pass")
            try announce()
            openPanel()
            try need(list: "Phone Mix", "the PC, beside '\(way)'")
            XCTAssertEqual(counts, "No new files", way)

            // The machine's address was not kept: nobody asks there now.
            try closePanel()
            try withdraw("machine")
            try withdraw()
            let asked = try heard("machine").count
            openPanel()
            try need(list: "Phone Mix", "the PC, at the address it was found at")
            XCTAssertEqual(try heard("machine").count, asked, "'\(way)' was asked again")
            try quit("machine")
        }
    }

    /// A name typed for the PC's address stays its address, and is looked up
    /// before it is dialled: sealed is where it leads, not the name.
    func testATypedName() throws {
        try tell("folder", ["folder": "pc", "lists": ["Phone Mix": ["a", "b", "c"]]])
        try servePC()
        try door("pass")
        try launch(fresh: true)
        openPanel()
        app.buttons["sync-address-row"].tap()
        let box = app.textFields["sync-address"]
        try need("the address box") { box.exists }
        box.typeText("localhost:\(try port("door"))\n")
        try pair(pc, try code())
        try need(list: "Phone Mix", "paired by a name")
        app.terminate()
        try launch()
        openPanel()
        try need(list: "Phone Mix", "by that name after a restart")
        go.tap()
        try need("a sync by that name") { said == "Synced  ·  3 new  ·  0 removed" }
    }

    /// The PC's last address has the first say.
    func testTheFirstSayIsThePCsAddress() throws {
        try pairWithThePC()

        // A machine is there, and the PC, elsewhere, takes its time: within
        // two seconds nothing is said of the machine.
        try closePanel()
        try withdraw()
        try door("403")
        try door("pass", as: "other", ["late": 0.7])
        try announce("other")
        openPanel()
        var boxes = false
        try need("the PC that takes its time") {
            boxes = boxes || pairButton.exists || problem != nil
            return counts != nil
        }
        XCTAssertFalse(boxes, "the machine's word was shown first")
        try quit("other")

        // A second PC with the first one's settings copied to it, and so its
        // id and key: both prove themselves. The phone stays with its own,
        // also when that is the slower one.
        try closePanel()
        try door("pass", ["late": 1.2])
        try announce()
        openPanel()
        try need(list: "Phone Mix", "the PC, back at the first door")
        try closePanel()
        try withdraw()
        try tell("folder", ["folder": "copy", "lists": ["Copied Mix": ["x", "y"]]])
        try tell("serve", ["as": "copy", "name": pc, "id": id, "folder": "copy", "token": try key()])
        try door("pass", as: "twin", ["to": try port("copy")])
        try announce("twin")
        openPanel()
        try need(list: "Phone Mix", "the phone's own PC, slower than its copy")
        XCTAssertEqual(counts, "No new files")
        XCTAssertEqual(try heard("twin").compactMap { $0["status"] as? Int }, [200], "the copy hadn't answered, and proves nothing here")

        // Its own says nothing for two seconds: now the other is as good.
        try closePanel()
        try door("silence")
        openPanel()
        try need(list: "Copied Mix", "the copy, once the PC is silent")
    }

    /// The PC is gone and comes back with the panel open: at the address it
    /// had, which nothing announces, and at another port, which is kept.
    func testThePCGoesAndComesBack() throws {
        try pairWithThePC()
        try closePanel()
        let had = try port("door")
        try quit()
        openPanel()
        try need(wordOf: "nobody")
        try door("pass", ["port": had])
        try need(list: "Phone Mix", "the PC, back at its address")

        try closePanel()
        try quit()
        openPanel()
        try need(wordOf: "nobody")
        try door("pass")
        XCTAssertNotEqual(try port("door"), had)
        try announce()
        try need(list: "Phone Mix", "the PC, at another port")
        try closePanel()
        try withdraw()
        openPanel()
        try need(list: "Phone Mix", "the PC at that port, not announced any more")
        XCTAssertEqual(counts, "No new files")
    }

    /// The PC takes the phone off its list in the middle of a sync: that ends
    /// as with a PC that is gone, and the next look says why. The key is
    /// kept: a PC that knows the phone again needs no code, and the boxes go
    /// by themselves. Else its code pairs them again.
    func testUnpairedWhileASyncRuns() throws {
        let files = (1...8).map { "big \($0)" }
        try pairWithThePC(files, synced: false)
        let old = try key()
        // (13 s a file: none is whole before the PC has forgotten the phone.)
        try door("pass", ["rate": 300_000])
        go.tap()
        try need("the sync, under way") { said?.hasPrefix("Getting ") == true }
        try servePC()
        try door("pass")
        try need("the sync, ended") { said == "Sync stopped  ·  0 new  ·  the PC stopped answering" }
        openPanel()
        try need(wordOf: "403")

        app.typeText("12")
        try servePC(["token": old])
        try door("pass")
        try need(list: "Phone Mix", "the PC that knows the phone again")
        XCTAssert(counts?.hasPrefix("8 new") == true, counts ?? "")

        try closePanel()
        try servePC()
        try door("pass")
        openPanel()
        try pair(pc, try code())
        try need(list: "Phone Mix", "paired again")
        XCTAssertNotEqual(try key(), old)
        go.tap()
        try need("the sync, with the new key") { said == "Synced  ·  8 new  ·  0 removed" }
    }

    /// A Totems of before the seals asks for the key itself. It isn't told,
    /// and the pairing stays: once the PC is updated its list is there
    /// without a code.
    func testAnOlderTotems() throws {
        try pairWithThePC()
        try closePanel()
        do {
            try servePC(["old": true, "token": try key()])
        } catch {
            throw XCTSkip("the stand-ins have no server of before the seals (--old)")
        }
        try door("pass")
        openPanel()
        try need(wordOf: "401")
        try servePC(["token": try key()])
        try door("pass")
        try need(list: "Phone Mix", "the PC, updated")
        XCTAssertEqual(counts, "No new files")
    }

    /// The pairing as the app of before the seals wrote it, also with a name
    /// that was typed for the PC's address: read as it is, its key good, and
    /// the name looked up before it is dialled and sealed.
    func testThePairingFromBefore() throws {
        try pairWithThePC()
        for host in ["127.0.0.1", "localhost"] {
            app.terminate()
            // At a door that nothing but this pairing names.
            try quit()
            try door("pass")
            try launch(kept: #"{"id":"\#(id)","name":"\#(pc)","host":"\#(host)","port":\#(try port("door"))}"#)
            openPanel()
            try need(list: "Phone Mix", "paired before, at \(host)")
            XCTAssertEqual(counts, "No new files")
        }
    }

    /// Another Totems, with an id of its own, is where the PC was (Windows
    /// set up afresh, say), and Bonjour finds nothing on this network. It
    /// doesn't speak for the PC, but it can be touched and paired with.
    func testAnotherTotemsAtThePCsAddress() throws {
        try pairWithThePC()
        try closePanel()
        try withdraw()
        try tell("folder", ["folder": "new", "lists": ["New Mix": ["n"]]])
        try tell("serve", ["as": "pc", "name": "New PC", "id": "5ea1000000000002", "folder": "new"])
        try door("pass")
        openPanel()
        let other = app.buttons.matching(NSPredicate(format: "label == %@", "New PC")).firstMatch
        try need("the other Totems, listed") { other.exists }
        try need(wordOf: "another")
        XCTAssertEqual(named, pc)
        other.tap()
        try pair("New PC", try code())
        try need(list: "New Mix", of: "New PC", "paired with the other")
        XCTAssert(counts?.hasPrefix("1 new") == true, counts ?? "")
    }

    /// A machine takes the PC's place once a sync runs, and answers for the
    /// files. None is taken from it, none is without an end, each is asked
    /// for once more at the most, and the PC is still the phone's.
    func testFilesThatAreNotThePCs() throws {
        try pairWithThePC(["a", "b", "c", "empty"], synced: false)
        // (Two with the same end never follow one another.)
        for way in ["403", "plain", "401", "endless", "404", "wrong", "503", "replay", "redirect", "challenge"] {
            let taken = ["plain", "endless", "wrong", "replay"].contains(way)
            try door("pass", ["file_way": way])
            let before = try heard().count
            try need(list: "Phone Mix", "the PC, for files from '\(way)'")
            XCTAssert(counts?.hasPrefix("4 new") == true, counts ?? "")
            go.tap()
            // Not the size the PC listed: not that file. Any other answer is
            // no answer.
            let end = taken ? "Synced  ·  0 new  ·  0 removed  ·  4 failed" : "Sync stopped  ·  0 new  ·  the PC stopped answering"
            try need("'\(end)', of files from '\(way)'") { said == end }
            let files = try heard()[before...].filter { ($0["path"] as? String ?? "").hasPrefix("/v1/file/") }
            XCTAssert((taken ? 4...4 : 5...8).contains(files.count), "\(files.count) requests for four files, from '\(way)'")
            XCTAssertLessThan(files.compactMap { $0["sent"] as? Int }.max() ?? 0, 16 << 20, "'\(way)' went on")
            openPanel()
        }
        // The PC's own 404 is its word that a file is no longer offered: that
        // one isn't asked for again.
        try door("pass")
        try need(list: "Phone Mix", "the PC's own files")
        try tell("folder", ["folder": "pc", "lists": ["Phone Mix": ["a", "b", "empty"]]])
        try need("the PC, with a file fewer") { (try about("pc")["lines"] as? [String])?.last == "On offer: Phone Mix 3" }
        let before = try heard().count
        go.tap()
        try need("three of the four") { said == "Synced  ·  3 new  ·  0 removed  ·  1 failed" }
        XCTAssertEqual(try heard()[before...].compactMap { $0["status"] as? Int }.filter { $0 == 404 }.count, 1)
    }
}

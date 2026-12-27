import XCTest

/// [Liam, 2026-12-27] No test is to be heard: they play through the Mac's
/// speakers. The core takes -60 dB for no sound at all.
private let silent = "-60"

/// The proof, on a simulator or a phone: type a search, tap a result, and
/// the engine's playhead moves; then the transport and the waveform.
/// Screenshots go to SHOT_DIR if it is set (pass it to xcodebuild as
/// TEST_RUNNER_SHOT_DIR).
final class TotemsProofUITests: XCTestCase {
    private let app = XCUIApplication()

    private func row(_ name: String) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "label CONTAINS %@", name)).firstMatch
    }

    private func shot(_ name: String) {
        let png = XCUIScreen.main.screenshot().pngRepresentation
        let keep = XCTAttachment(data: png, uniformTypeIdentifier: "public.png")
        keep.name = name
        keep.lifetime = .keepAlways
        add(keep)
        if let dir = ProcessInfo.processInfo.environment["SHOT_DIR"] {
            try? png.write(to: URL(fileURLWithPath: dir).appendingPathComponent(name + ".png"))
        }
    }

    /// The player as the app reports it: state (0 idle, 1 playing, 2 paused,
    /// 3 ended), position, length, file.
    private var player: (state: Int, position: Double, length: Double, file: String) {
        let parts = ((app.staticTexts["time"].value as? String) ?? "").split(separator: " ", maxSplits: 3).map(String.init)
        guard parts.count >= 3 else { return (0, 0, 0, "") }
        return (Int(parts[0]) ?? 0, Double(parts[1]) ?? 0, Double(parts[2]) ?? 0, parts.count > 3 ? parts[3] : "")
    }

    /// Start on a folder of the test's own with the four demo sounds (Kick
    /// 808 0.6 s, Snare Noise 0.4 s, Sweep Up 2 s, Tone 440 1.5 s), silent,
    /// with nothing ticked under Playback and no playlists.
    private func start(level: String = silent) {
        app.launchEnvironment["TOTEMS_VOLUME_DB"] = level
        app.launchEnvironment["TOTEMS_TEST_ROOT"] = "TotemsUITest"
        app.launchEnvironment["TOTEMS_TEST_RESET"] = "1"
        // (Announced as "_totems._tcp,_mine" the stand-ins of a sync test are
        // found alone, whatever else is announced on this machine.)
        app.launchEnvironment["TOTEMS_TEST_SERVICE"] = ProcessInfo.processInfo.environment["SYNC_SERVICE"]
        app.launch()
        XCTAssert(row("Kick 808.wav").waitForExistence(timeout: 15), "the demo sounds were not indexed")
    }

    /// What the app says at the right end of its name's line; with nothing
    /// to say, how many files are in the list (the name's own value: the
    /// screen shows no counts).
    private var status: String {
        // (In one look: said to be there and then read, it had gone between.)
        (try? app.staticTexts["status"].snapshot())?.label ?? counts
    }

    private var counts: String {
        app.staticTexts["heading"].value as? String ?? ""
    }

    /// One of Playback's ticks, looked up in its pop-out: "on" or "off".
    private func ticked(_ option: String) -> String {
        app.buttons["playback"].tap()
        let entry = app.buttons[option]
        XCTAssert(entry.waitForExistence(timeout: 3), "no '\(option)' under Playback")
        let on = entry.value as? String ?? ""
        closePopOut()
        return on
    }

    private func type(_ text: String) {
        let field = app.textFields["Search"]
        field.tap()
        if let old = field.value as? String, !old.isEmpty {
            field.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: old.count))
        }
        field.typeText(text + "\n")
    }

    /// Open a pop-out by its button and touch one of its rows.
    private func pick(_ button: String, _ item: String) {
        app.buttons[button].tap()
        let entry = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", item)).firstMatch
        XCTAssert(entry.waitForExistence(timeout: 3), "no '\(item)' under \(button)")
        entry.tap()
    }

    /// Close the open pop-out: a touch outside it.
    private func closePopOut() {
        app.otherElements["close"].coordinate(withNormalizedOffset: CGVector(dx: 0.1, dy: 0.3)).tap()
    }

    /// The names in the list, top to bottom.
    private var names: [String] {
        app.scrollViews.firstMatch.buttons.allElementsBoundByIndex.map { $0.label.components(separatedBy: ".wav").first ?? "" }
    }

    /// Looks as often as it can: a sound of 0.4 s is over between two
    /// looks a second apart.
    private func wait(_ what: String, within: TimeInterval = 6, _ test: () -> Bool) {
        let end = Date().addingTimeInterval(within)
        while !test() {
            if Date() > end {
                XCTFail("\(what): player was \(player), status '\(status)', list \(names)")
                return
            }
            Thread.sleep(forTimeInterval: 0.03)
        }
    }

    func testSearchPlayAndTransport() {
        start()
        shot("1-start")

        // Type a search: three of the demo sounds, in name order.
        let field = app.textFields["Search"]
        field.tap()
        field.typeText("kick | sweep | tone")
        wait("three files found") { self.counts.hasPrefix("3 of ") }
        XCTAssertFalse(app.staticTexts["status"].exists, "something is said: \(status)")
        XCTAssertFalse(row("Snare Noise.wav").exists)
        field.typeText("\n")

        // Tap a result: it plays, and the playhead moves.
        row("Sweep Up.wav").tap()
        wait("the sweep playing") { self.player.state == 1 && self.player.position > 0.3 && self.player.file == "Sweep Up.wav" }
        XCTAssertEqual(player.length, 2.0, accuracy: 0.01)
        shot("2-playing")

        // Pause holds the position.
        app.buttons["playpause"].tap()
        wait("paused") { self.player.state == 2 }
        let held = player.position
        Thread.sleep(forTimeInterval: 0.4)
        XCTAssertEqual(player.position, held, accuracy: 0.03)
        shot("3-paused")

        // A touch on the waveform seeks: three quarters along is 1.5 s of 2.
        let strip = app.otherElements["waveform"]
        strip.coordinate(withNormalizedOffset: CGVector(dx: 0.75, dy: 0.5)).tap()
        wait("the seek") { abs(self.player.position - 1.5) < 0.12 }
        XCTAssertEqual(player.state, 2, "a seek while paused stays paused")
        shot("4-seeked")

        // Next and previous go by the list.
        app.buttons["next"].tap()
        wait("next: the tone") { self.player.file == "Tone 440.wav" && self.player.state == 1 && self.player.position > 0.2 }
        shot("5-next")
        app.buttons["previous"].tap()
        wait("previous: the sweep") { self.player.file == "Sweep Up.wav" && self.player.state == 1 }
        app.buttons["previous"].tap()
        wait("previous: the kick") { self.player.file == "Kick 808.wav" }
        app.buttons["previous"].tap() // the first row: nothing before it
        XCTAssertEqual(player.file, "Kick 808.wav")

        // At the end, play starts it again; stop stops; play after stop too.
        app.buttons["next"].tap()
        wait("the sweep ending") { self.player.file == "Sweep Up.wav" && self.player.state == 3 }
        app.buttons["playpause"].tap()
        wait("played again") { self.player.state == 1 }
        app.buttons["stop"].tap()
        wait("stopped") { self.player.state == 0 }
        shot("6-stopped")
        app.buttons["playpause"].tap()
        wait("play after stop") { self.player.state == 1 && self.player.position > 0.2 }

        // A drag along the waveform scrubs.
        strip.coordinate(withNormalizedOffset: CGVector(dx: 0.2, dy: 0.5))
            .press(forDuration: 0.1, thenDragTo: strip.coordinate(withNormalizedOffset: CGVector(dx: 0.6, dy: 0.5)))
        XCTAssertGreaterThan(player.position, 1.0, "\(player)")
        wait("the sound ending") { self.player.state == 3 }
        shot("7-ended")
    }

    /// The keys are the last row: with the keyboard up they stand on it, and
    /// the screen is upright however the phone is held.
    func testTheKeysStandOnTheKeyboard() {
        start()
        let (screen, stop) = (app.windows.firstMatch.frame, app.buttons["stop"])
        let below = stop.frame.maxY
        XCTAssertGreaterThan(below, screen.maxY - 40, "something is under the keys: \(stop.frame) in \(screen)")
        app.textFields["Search"].tap()
        let keyboard = app.keyboards.firstMatch
        XCTAssert(keyboard.waitForExistence(timeout: 5), "no keyboard (the simulator's hardware keyboard is on)")
        Thread.sleep(forTimeInterval: 1)
        shot("50-keyboard")
        XCTAssertLessThan(stop.frame.maxY, below - 100, "the keys stayed under the keyboard")
        // (The bar of suggestions is the keyboard's top.)
        let bar = app.otherElements["SystemInputAssistantView"]
        let top = bar.exists ? bar.frame.minY : keyboard.frame.minY
        XCTAssertEqual(stop.frame.maxY, top, accuracy: 1, "a gap between the keys and the keyboard")
        XCTAssertFalse(app.staticTexts["status"].exists, "something is said: \(status)")
        app.textFields["Search"].typeText("\n")
        wait("the keyboard gone") { abs(stop.frame.maxY - below) < 1 }

        XCUIDevice.shared.orientation = .landscapeLeft
        defer { XCUIDevice.shared.orientation = .portrait }
        Thread.sleep(forTimeInterval: 2)
        shot("51-held-sideways")
        XCTAssertEqual(app.windows.firstMatch.frame.size, screen.size, "the screen turned")
        XCTAssertEqual(stop.frame.maxY, below, accuracy: 1)
    }

    /// Autoplay Next: when a file ends the next row plays, down to the last,
    /// also with the app out of sight; the tick is kept between runs.
    func testAutoplayNext() {
        start()
        XCTAssertEqual(ticked("autoplayNext"), "off")
        pick("playback", "Autoplay Next")
        XCTAssertEqual(app.buttons["autoplayNext"].value as? String, "on")
        shot("9-playback-menu")
        closePopOut()

        row("Kick 808.wav").tap()
        wait("the kick") { self.player.file == "Kick 808.wav" && self.player.state == 1 }
        wait("on to the snare") { self.player.file == "Snare Noise.wav" }
        wait("on to the sweep") { self.player.file == "Sweep Up.wav" && self.player.state == 1 }
        shot("10-autoplay-next")
        // Out of sight (the home screen): it still moves on.
        // (The simulator slows the app's timer to about once a second there.)
        XCUIDevice.shared.press(.home)
        Thread.sleep(forTimeInterval: 3.5)
        app.activate()
        XCTAssertEqual(player.file, "Tone 440.wav", "the next file didn't start while the app was out of sight")
        wait("the end of the list") { self.player.state == 3 }
        Thread.sleep(forTimeInterval: 0.5)
        XCTAssertEqual(player.file, "Tone 440.wav")

        // Stop is the end of it; the tick is still there after a restart.
        // (The longest one: a busy Mac took 0.66 s to get to Stop, and the
        // kick is over in 0.6.)
        row("Sweep Up.wav").tap()
        app.buttons["stop"].tap()
        Thread.sleep(forTimeInterval: 2.5)
        XCTAssertEqual(player.file, "Sweep Up.wav")
        app.terminate()
        app.launchEnvironment["TOTEMS_TEST_RESET"] = nil
        app.launch()
        XCTAssert(row("Kick 808.wav").waitForExistence(timeout: 15))
        XCTAssertEqual(ticked("autoplayNext"), "on")
        pick("playback", "Autoplay Next")
        closePopOut()
        XCTAssertEqual(ticked("autoplayNext"), "off")
    }

    /// + is for the file that was selected when it was opened: the next one
    /// waits until it is closed, also with the app left and come back to.
    func testTheNextFileWaitsForTheAddMenu() {
        start()
        pick("playback", "Autoplay Next")
        closePopOut()
        row("Sweep Up.wav").tap()
        wait("the sweep") { self.player.file == "Sweep Up.wav" && self.player.state == 1 }
        app.buttons["add"].tap()
        app.buttons["New…"].tap()
        let name = app.textFields["playlist-name"]
        XCTAssert(name.waitForExistence(timeout: 3))
        wait("the end of the sweep") { self.player.state == 3 }
        Thread.sleep(forTimeInterval: 1)
        XCTAssertEqual(player.file, "Sweep Up.wav", "the next file did not wait")
        name.typeText("Swept\n")
        wait("added") { self.status == "Added to Swept" || self.player.file == "Tone 440.wav" }
        wait("on to the tone, the menu closed") { self.player.file == "Tone 440.wav" && self.player.state == 1 }
        type("pl:Swept")
        wait("the one it was opened for") { self.names == ["Sweep Up"] }

        // Left with + open: the music goes on, and + for a file that is no
        // longer the selected one is gone.
        type("")
        wait("the whole list") { self.names.count == 4 }
        row("Sweep Up.wav").tap()
        app.buttons["add"].tap()
        XCUIDevice.shared.press(.home)
        Thread.sleep(forTimeInterval: 3)
        app.activate()
        wait("moved on while the app was away") { self.player.file == "Tone 440.wav" }
        wait("+, open for the file before, gone") { !self.app.buttons["New…"].exists }

        // Not with a name half typed: a dictation keyboard changes apps to
        // listen. Nothing moves on, and the name is still there.
        row("Snare Noise.wav").tap()
        app.buttons["add"].tap()
        app.buttons["New…"].tap()
        XCTAssert(name.waitForExistence(timeout: 3))
        name.typeText("Half a ")
        XCUIDevice.shared.press(.home)
        Thread.sleep(forTimeInterval: 2)
        app.activate()
        XCTAssert(name.waitForExistence(timeout: 5), "the name box is gone")
        XCTAssertEqual(name.value as? String, "Half a ")
        XCTAssertEqual(player.file, "Snare Noise.wav")
        name.tap()
        name.typeText("name\n")
        type("pl:")
        wait("the snare in it") { self.names.contains("Snare Noise") }
    }

    /// Playlists: add files, search one, move and remove a row and put it
    /// back, add every result, and Loop Playlist and Shuffle Playlist.
    func testPlaylists() {
        start()
        // No playlists yet.
        app.buttons["playlists"].tap()
        XCTAssert(app.buttons["sync"].waitForExistence(timeout: 3))
        XCTAssertFalse(app.staticTexts.matching(NSPredicate(format: "label CONTAINS 'adds a file'")).firstMatch.exists)
        closePopOut()

        // The + adds the selected file: to a new playlist, then to that one.
        row("Tone 440.wav").tap()
        app.buttons["stop"].tap()
        app.buttons["add"].tap()
        app.buttons["New…"].tap()
        let name = app.textFields["playlist-name"]
        XCTAssert(name.waitForExistence(timeout: 3))
        name.typeText("Mix\n")
        wait("added") { self.status == "Added to Mix" }
        row("Kick 808.wav").tap()
        app.buttons["stop"].tap()
        pick("add", "Mix")
        wait("added") { self.status == "Added to Mix" }
        pick("add", "Mix")
        wait("there already") { self.status == "Already in Mix" }

        // The playlists' pop-out searches one: its own order, not by name.
        app.buttons["playlists"].tap()
        shot("11-playlists")
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Mix'")).firstMatch.tap()
        wait("the playlist") { self.status.hasPrefix("2 of 4 files") }
        XCTAssertEqual(app.textFields["Search"].value as? String, "pl:Mix ")
        XCTAssertEqual(names, ["Tone 440", "Kick 808"])

        // Move the kick (selected) up, take it out, put it back.
        app.buttons["add"].tap()
        shot("12-playlist-keys")
        app.buttons["Move Up"].tap()
        wait("moved up") { self.names == ["Kick 808", "Tone 440"] }
        app.buttons["Move Down"].tap()
        wait("moved down") { self.names == ["Tone 440", "Kick 808"] }
        app.buttons["Move Up"].tap()
        wait("moved up again") { self.names == ["Kick 808", "Tone 440"] }
        app.buttons["Remove from Mix"].tap()
        wait("taken out") { self.names == ["Tone 440"] && self.status == "Removed from Mix" }
        shot("13-removed")
        app.buttons["undo"].tap()
        wait("put back") { self.names == ["Kick 808", "Tone 440"] }

        // Every result at once, into another playlist.
        type("snare | kick")
        wait("two found") { self.status.hasPrefix("2 of 4 files") }
        pick("add", "All 2 Results")
        app.buttons["New…"].tap()
        XCTAssert(name.waitForExistence(timeout: 3))
        name.typeText("Short\n")
        wait("both added") { self.status == "Added 2 to Short" }
        type("pl:Short")
        wait("the short ones") { self.names == ["Kick 808", "Snare Noise"] }

        // Loop Playlist, by its key right of Next: from the last file round to the first.
        let loopKey = app.buttons["loop-key"]
        XCTAssertEqual(loopKey.value as? String, "off")
        shot("35-loop-key-off")
        loopKey.tap()
        XCTAssertEqual(loopKey.value as? String, "on")
        XCTAssertEqual(ticked("loopPlaylist"), "on")
        XCTAssert(app.buttons["next"].frame.maxX <= loopKey.frame.minX + 0.5, "the key is right of Next")
        shot("35-loop-key-on")
        row("Snare Noise.wav").tap()
        wait("the snare") { self.player.file == "Snare Noise.wav" }
        wait("round to the kick") { self.player.file == "Kick 808.wav" }
        wait("and the snare again") { self.player.file == "Snare Noise.wav" }
        app.buttons["stop"].tap()

        // Shuffle Playlist: each file once, then it stops; the list keeps its order.
        // The menu's tick and the key are one setting.
        pick("playback", "Loop Playlist")
        app.buttons["shufflePlaylist"].tap()
        closePopOut()
        XCTAssertEqual(loopKey.value as? String, "off")
        XCTAssertEqual(ticked("shufflePlaylist"), "on")
        row("Kick 808.wav").tap()
        wait("the kick") { self.player.file == "Kick 808.wav" }
        wait("the other one, and no more") { self.player.file == "Snare Noise.wav" && self.player.state == 3 }
        Thread.sleep(forTimeInterval: 1)
        XCTAssertEqual(player.file, "Snare Noise.wav")
        XCTAssertEqual(names, ["Kick 808", "Snare Noise"])
        shot("14-shuffle")
    }

    /// A pop-out with a row wider than the screen ("Remove from" and a very
    /// long name) stays on it: its rows still begin inside the left side.
    func testAPopOutStaysOnTheScreen() {
        start()
        let long = "A playlist with a name that is a good deal longer than the phone is wide"
        pick("add", "All 4 Results")
        app.buttons["New…"].tap()
        let name = app.textFields["playlist-name"]
        XCTAssert(name.waitForExistence(timeout: 3))
        name.typeText(long + "\n")
        wait("all four added") { self.status.hasPrefix("Added 4 to ") }
        type("pl:")
        wait("the playlist view") { self.app.buttons["order-place"].exists }
        app.buttons["add"].tap()
        let remove = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Remove from'")).firstMatch
        XCTAssert(remove.waitForExistence(timeout: 3))
        let screen = app.windows.firstMatch.frame
        for row in [remove, app.buttons["Move Up"], app.buttons["Move Down"]] {
            XCTAssertGreaterThanOrEqual(row.frame.minX, screen.minX, "\(row.label) begins off the screen")
            XCTAssertLessThanOrEqual(row.frame.maxX, screen.maxX, "\(row.label) ends off the screen")
        }
        shot("49-popout-long-name")
        closePopOut()
    }

    /// Several files at once: a long press ticks the first, a touch the
    /// rest (through another search too), and + adds them all, or in a
    /// playlist view takes them all out.
    func testSelectSeveral() {
        start()
        // A slow touch is a touch: it plays, and ticks nothing. (A row was
        // ticked after 0.15 s, the time a row in a playlist is lifted after.)
        row("Snare Noise.wav").press(forDuration: 0.2)
        wait("a slow touch plays") { self.player.file == "Snare Noise.wav" }
        Thread.sleep(forTimeInterval: 0.5)
        XCTAssertFalse(status.hasSuffix("selected"), "a slow touch ticked: \(status)")
        row("Kick 808.wav").press(forDuration: 0.7)
        wait("one ticked, and playing") { self.status == "1 selected" && self.player.file == "Kick 808.wav" }
        row("Tone 440.wav").tap()
        row("Sweep Up.wav").tap()
        wait("three ticked") { self.status == "3 selected" }
        row("Sweep Up.wav").tap()
        wait("a second touch unticks") { self.status == "2 selected" }
        XCTAssertEqual(row("Tone 440.wav").value as? String, "ticked")
        XCTAssertEqual(row("Sweep Up.wav").value as? String, "")
        // The ticks stay through another search.
        type("snare")
        wait("the snare alone") { self.names == ["Snare Noise"] }
        XCTAssertEqual(status, "2 selected")
        row("Snare Noise.wav").tap()
        wait("three ticked") { self.status == "3 selected" }
        shot("15-ticked")
        app.buttons["add"].tap()
        XCTAssert(app.staticTexts["Add 3 to"].waitForExistence(timeout: 3))
        shot("16-add-several")
        app.buttons["New…"].tap()
        let name = app.textFields["playlist-name"]
        XCTAssert(name.waitForExistence(timeout: 3))
        name.typeText("Three\n")
        wait("all three added") { self.status == "Added 3 to Three" }
        // In the order ticked, and no ticks left: a touch plays again.
        type("pl:Three")
        wait("the playlist") { self.names == ["Kick 808", "Tone 440", "Snare Noise"] }
        row("Tone 440.wav").tap()
        wait("a touch plays") { self.player.file == "Tone 440.wav" && self.player.state == 1 }
        XCTAssertFalse(app.buttons["clear"].exists)

        // Two of them out in one go, and back with one Undo.
        row("Kick 808.wav").press(forDuration: 0.7)
        row("Snare Noise.wav").tap()
        wait("two ticked") { self.status == "2 selected" }
        pick("add", "Remove 2 from Three")
        wait("both out") { self.names == ["Tone 440"] && self.status == "Removed 2 from Three" }
        app.buttons["undo"].tap()
        wait("both back") { self.names == ["Kick 808", "Tone 440", "Snare Noise"] }

        // Clear unticks everything.
        row("Kick 808.wav").press(forDuration: 0.7)
        wait("one ticked") { self.status == "1 selected" }
        app.buttons["clear"].tap()
        wait("none ticked") { self.status.hasPrefix("3 of 4 files") }
        app.buttons["stop"].tap()
    }

    /// With more files in Documents than fit on the screen: the list scrolls
    /// under a finger, though its rows take touches and long presses.
    func testTheListScrolls() throws {
        app.launchEnvironment["TOTEMS_VOLUME_DB"] = silent
        app.launch()
        XCTAssert(row("Kick 808.wav").waitForExistence(timeout: 15), "the demo sounds were not indexed")
        let list = app.scrollViews.firstMatch
        let top = list.buttons.firstMatch.label
        try XCTSkipUnless(counts.hasPrefix("17 of "), "not the 17 files this was written for")
        XCTAssertFalse(row("Tone 440.wav").isHittable)
        list.swipeUp()
        wait("the last row in view") { self.row("Tone 440.wav").isHittable }
        XCTAssertEqual(player.file, "", "a swipe is not a touch on a row")
        list.swipeDown()
        wait("the first row back") { list.buttons.firstMatch.label == top && list.buttons.firstMatch.isHittable }
    }

    /// A long MP3, if one has been copied into Documents: it plays, its
    /// waveform is drawn, and a touch half way along goes half way in.
    func testALongTrack() throws {
        app.launchEnvironment["TOTEMS_VOLUME_DB"] = silent
        app.launch()
        XCTAssert(row("Kick 808.wav").waitForExistence(timeout: 15), "the demo sounds were not indexed")
        let (field, all) = (app.textFields["Search"], counts)
        field.tap()
        field.typeText(".mp3\n")
        wait("the search") { self.counts != all && !self.row("Kick 808.wav").exists }
        let track = app.buttons.matching(NSPredicate(format: "label CONTAINS '.mp3'")).firstMatch
        try XCTSkipUnless(track.exists, "no MP3 in Documents")
        track.tap()
        wait("the track playing") { self.player.state == 1 && self.player.position > 1.0 && self.player.length > 30 }
        let length = player.length
        app.otherElements["waveform"].coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
        wait("the seek to the middle") { abs(self.player.position - length / 2) < length * 0.03 + 2 }
        XCTAssertEqual(player.state, 1)
        shot("8-long-track")
        app.buttons["stop"].tap()
        wait("stopped") { self.player.state == 0 }
    }

    /// Thousands of files, if such a library has been copied into
    /// tmp/Big/Documents (5,000 short sounds): they are indexed, the list
    /// scrolls, a search finds one of them and it plays.
    func testABigLibrary() throws {
        app.launchEnvironment["TOTEMS_VOLUME_DB"] = silent
        app.launchEnvironment["TOTEMS_TEST_ROOT"] = "Big"
        app.launch()
        XCTAssert(app.buttons["playback"].waitForExistence(timeout: 15))
        let until = Date().addingTimeInterval(45)
        // (An empty folder gets the four demo sounds: then there is no library.)
        while !status.contains(" of 5000 files"), !status.contains(" of 4 files"), Date() < until {
            usleep(200_000)
        }
        try XCTSkipIf(status.contains(" of 4 files"), "no big library in tmp/Big/Documents: \(status)")
        XCTAssert(status.contains(" of 5000 files"), "the library was not read within 45 s: \(status)")
        let list = app.scrollViews.firstMatch
        let top = list.buttons.firstMatch.label
        for _ in 0..<6 {
            list.swipeUp(velocity: .fast)
        }
        XCTAssertNotEqual(list.buttons.firstMatch.label, top, "six swipes moved nothing")
        type("0042")
        wait("the one file") { self.status.hasPrefix("1 of ") }
        row("0042").tap()
        wait("playing") { self.player.file.contains("0042") }
        type("kick")
        wait("the wider search") { self.status.hasPrefix("250 of ") }
        for _ in 0..<6 {
            list.swipeUp(velocity: .fast)
        }
        list.swipeDown(velocity: .fast)
        XCTAssert(app.buttons["playback"].isHittable)
    }

    /// A long track plays on while the app is left and come back to.
    func testInAndOut() throws {
        app.launchEnvironment["TOTEMS_VOLUME_DB"] = silent
        app.launch()
        XCTAssert(row("Kick 808.wav").waitForExistence(timeout: 15), "the demo sounds were not indexed")
        let (field, all) = (app.textFields["Search"], counts)
        field.tap()
        field.typeText(".mp3\n")
        wait("the search") { self.counts != all && !self.row("Kick 808.wav").exists }
        let track = app.buttons.matching(NSPredicate(format: "label CONTAINS '.mp3'")).firstMatch
        try XCTSkipUnless(track.exists, "no MP3 in Documents")
        track.tap()
        wait("the track playing") { self.player.state == 1 && self.player.position > 1.0 }
        let times = Int(ProcessInfo.processInfo.environment["IN_AND_OUT"] ?? "") ?? 2
        for _ in 0..<times {
            let before = player.position
            XCUIDevice.shared.press(.home)
            sleep(2)
            app.activate()
            wait("in front and playing on") { self.player.state == 1 && self.player.position > before + 1.5 }
            sleep(1)
        }
        app.buttons["stop"].tap()
        wait("stopped") { self.player.state == 0 }
    }

    /// Two PCs on the network, each core's sync_serve (SYNC_PC with
    /// SYNC_CODE, SYNC_OTHER with SYNC_OTHER_CODE): paired with the one, a
    /// touch on the other under it asks for that one's code, and lets
    /// nothing go. [Liam, 2026-12-27] "Switching to another PC unpairs the
    /// old one. Swap that order." The one is still paired, and needs no code,
    /// after a touch on its name, after the panel was closed midway, after a
    /// wrong code, and if the other can't be reached (SYNC_ABSENT: a name
    /// that is advertised with nothing serving there). The right code changes
    /// over, for the next start too.
    /// (Give the stand-ins names that come before the real PC's in the
    /// alphabet: found late, it then moves none of their rows. SYNC_LIST and
    /// SYNC_OTHER_LIST: a playlist that only this one of the two has ticked.)
    func testAnotherPC() throws {
        let env = ProcessInfo.processInfo.environment
        let (pc, code, other, otherCode) = (env["SYNC_PC"] ?? "", env["SYNC_CODE"] ?? "", env["SYNC_OTHER"] ?? "", env["SYNC_OTHER_CODE"] ?? "")
        try XCTSkipUnless(code.count == 6 && otherCode.count == 6 && !pc.isEmpty && !other.isEmpty, "no two PCs to pair with")
        let (name, ticked, counts) = (app.staticTexts["sync-pc"], app.staticTexts["Pc Playlists"], app.staticTexts["sync-counts"])
        let (boxes, problem) = (app.textFields["sync-code"], app.staticTexts["sync-problem"])
        /// The panel is open and shows this PC as the paired one, what it
        /// would send too, with no code asked for.
        func paired(with one: String, list: String?) -> Bool {
            name.exists && name.label == one && ticked.exists && counts.exists && !app.buttons["pair"].exists
                && (list.map { app.descendants(matching: .any).matching(NSPredicate(format: "label BEGINSWITH %@", $0)).firstMatch.exists } ?? true)
        }
        func openPanel() {
            app.buttons["playlists"].tap()
            app.buttons["sync"].tap()
        }
        /// A touch on the other PC, and its boxes, empty.
        func touchTheOther() throws {
            try touch(other)
            try need("the other PC asks for its code", within: 20) { name.exists && name.label == other && self.app.buttons["pair"].exists }
            XCTAssertEqual(boxes.value as? String ?? "", "", "digits in the boxes already")
            XCTAssertFalse(app.buttons["sync-address-row"].exists, "an address can be typed while a PC is paired")
        }

        start()
        openPanel()
        try pickTheStandIn()
        try pairWith(pc, code)
        try need("paired with the first PC") { paired(with: pc, list: env["SYNC_LIST"]) }
        shot("34-another-pc")

        // The way back: the first PC's name, under the other's boxes. Its
        // offer is there at once.
        try touchTheOther()
        shot("34-another-pc-code")
        app.typeText("123")
        shot("34-another-pc-half-typed")
        try touch(pc)
        XCTAssert(paired(with: pc, list: env["SYNC_LIST"]), "the way back asks for something: \(name.label)")

        // The panel is closed midway (the boxes were empty again).
        try touchTheOther()
        closePopOut()
        openPanel()
        try need("still paired with the first PC after the panel was closed") { paired(with: pc, list: env["SYNC_LIST"]) }

        // A wrong code: said, the boxes ready for another try, nothing lost.
        try touchTheOther()
        try pairWith(other, otherCode == "000000" ? "000001" : "000000")
        try need("a wrong code is refused") { problem.exists && problem.label == "The PC didn't take that code" }
        XCTAssert(name.label == other && app.buttons["pair"].exists && (boxes.value as? String ?? "") == "", "not ready for another try")
        XCTAssertLessThan(problem.frame.maxY, app.buttons[pc].frame.minY, "said under the first PC's name, as if it had refused")
        shot("34-another-pc-refused")
        try touch(pc)
        XCTAssert(paired(with: pc, list: env["SYNC_LIST"]), "a wrong code for the other PC cost the first: \(name.label)")
        XCTAssertFalse(problem.exists)

        // One that is advertised and gone.
        if let absent = env["SYNC_ABSENT"], !absent.isEmpty {
            try touch(absent)
            try need("the PC that is gone, asked") { name.exists && name.label == absent && self.app.staticTexts["Asking…"].exists }
            shot("34-another-pc-asking")
            try need("a PC that is gone is said to be", within: 25) { problem.exists && problem.label == "Can't reach \(absent)" }
            XCTAssert(paired(with: pc, list: env["SYNC_LIST"]), "a PC that is gone cost the first: \(name.label)")
            shot("34-another-pc-gone")
        }

        // The right code: the other PC is this phone's now, and the first
        // is the one offered under it.
        try touchTheOther()
        try pairWith(other, otherCode)
        try need("paired with the other PC") { paired(with: other, list: env["SYNC_OTHER_LIST"]) }
        XCTAssertFalse(problem.exists, problem.label)
        XCTAssert(app.buttons.matching(NSPredicate(format: "label == %@", pc)).firstMatch.waitForExistence(timeout: 10), "\(pc) is not offered under it")
        shot("34-another-pc-changed")
        app.terminate()
        app.launchEnvironment["TOTEMS_TEST_RESET"] = nil
        app.launch()
        XCTAssert(app.buttons["playlists"].waitForExistence(timeout: 15))
        openPanel()
        try need("paired with the other PC after a restart") { paired(with: other, list: env["SYNC_OTHER_LIST"]) }
        shot("34-another-pc-after-a-restart")
    }

    /// As `wait`, but the test ends here if it doesn't come true. In the
    /// sync panel what is touched next may be the real PC's.
    private func need(_ what: String, within: TimeInterval = 10, _ test: () -> Bool) throws {
        let end = Date().addingTimeInterval(within)
        while !test() {
            guard Date() < end else {
                let texts = app.staticTexts.allElementsBoundByIndex.map(\.label)
                throw NSError(domain: "TotemsProofUITests", code: 2, userInfo: [NSLocalizedDescriptionKey: "\(what): the screen says \(texts)"])
            }
            Thread.sleep(forTimeInterval: 0.05)
        }
    }

    /// Touch a stand-in's row in the sync panel, by its whole name, once it
    /// has stood still for a second: a PC that is found meanwhile moves the
    /// rows, and the touch would be on that one's.
    private func touch(_ pc: String) throws {
        let row = app.buttons.matching(NSPredicate(format: "label == %@", pc)).firstMatch
        var (at, since) = (CGRect.null, Date())
        try need("\(pc) in the panel, standing still", within: 20) {
            let now = row.exists ? row.frame : .null
            if now != at {
                (at, since) = (now, Date())
            }
            return !now.isNull && Date().timeIntervalSince(since) > 1
        }
        row.tap()
    }

    /// Type a code and press Pair, for this PC and no other: the real one is
    /// on this network too. This throws, as a failed XCTAssert lets the
    /// test go on.
    private func pairWith(_ pc: String, _ code: String) throws {
        let name = app.staticTexts["sync-pc"]
        func sure() throws {
            guard name.exists, name.label == pc, app.buttons["pair"].exists else {
                throw NSError(domain: "TotemsProofUITests", code: 3, userInfo: [NSLocalizedDescriptionKey: "not \(pc) in the panel but '\(name.exists ? name.label : "")': no code is typed"])
            }
        }
        try sure()
        app.typeText(code)
        try sure()
        app.buttons["pair"].tap()
    }

    /// The waveform's top edge is dragged, as on the desktop: taller, no
    /// smaller than the desktop's least, and kept for the next launch.
    func testTheWaveformResizes() {
        start()
        let wave = app.otherElements["waveform"]
        let edge = app.otherElements["wave-edge"]
        XCTAssert(edge.waitForExistence(timeout: 5))
        let was = wave.frame.height
        var grip = edge.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
        grip.press(forDuration: 0.1, thenDragTo: grip.withOffset(CGVector(dx: 0, dy: -120)))
        wait("the waveform taller by the drag") { abs(wave.frame.height - (was + 120)) < 16 }
        shot("31-wave-taller")
        // The strip still seeks and the list still plays.
        row("Sweep Up.wav").tap()
        wait("playing under the taller waveform") { self.player.state == 1 }
        app.buttons["stop"].tap()
        grip = edge.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
        grip.press(forDuration: 0.1, thenDragTo: grip.withOffset(CGVector(dx: 0, dy: -900)))
        wait("the list keeps three rows") { wave.frame.height > was + 120 && wave.frame.height <= 400 && self.app.scrollViews.firstMatch.frame.height >= 190 }
        shot("32-wave-tallest")
        grip = edge.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
        grip.press(forDuration: 0.1, thenDragTo: grip.withOffset(CGVector(dx: 0, dy: 700)))
        wait("no smaller than the desktop's least") { abs(wave.frame.height - 32) < 1 }
        shot("33-wave-least")
        app.terminate()
        app.launchEnvironment["TOTEMS_TEST_RESET"] = nil
        app.launch()
        XCTAssert(wave.waitForExistence(timeout: 15))
        XCTAssertEqual(wave.frame.height, 32, accuracy: 1, "the height was not kept")
    }

    /// Spectrum and Album Artwork: two ticks in the menu, one or the other.
    /// The ticked one is a section over the bottom of the list, above the
    /// waveform, which it leaves alone; its top edge is dragged, and both
    /// the tick and the height are kept for the next launch.
    /// Another app takes the audio at the moment a sound starts, and just
    /// before and after (Staged.swift): Totems is silent until it is given
    /// back, then goes on.
    func testAnotherAppTakesTheAudio() {
        for after in ["0", "10", "50", "150"] {
            app.launchEnvironment["TOTEMS_TEST_TAKE"] = after
            start()
            app.buttons["playback"].tap()
            app.buttons["loop"].tap()
            closePopOut()
            row("Tone 440.wav").tap()
            wait("\(after) ms: paused for the other app") { self.player.state == 2 }
            let held = player.position
            usleep(600_000)
            XCTAssertEqual(player.position, held, "\(after) ms: it plays over the other app")
            wait("\(after) ms: it goes on") { self.player.state == 1 && self.player.position != held }
            app.terminate()
        }
    }

    func testTheSectionAboveTheWaveform() {
        // (The analyser hears what the speaker gets: a thousandth of full scale.)
        start(level: "-59")
        let wave = app.otherElements["waveform"]
        let (art, spectrum) = (app.otherElements["panel-artwork"], app.otherElements["panel-spectrum"])
        let waveWas = wave.frame
        let listWas = app.scrollViews.firstMatch.frame
        XCTAssertFalse(art.exists || spectrum.exists, "a section with nothing ticked")
        pick("playback", "Album Artwork")
        XCTAssertEqual(app.buttons["artwork"].value as? String, "on")
        closePopOut()
        XCTAssert(art.waitForExistence(timeout: 3))
        XCTAssertEqual(art.frame.height, 200, accuracy: 1)
        XCTAssertEqual(art.frame.width, waveWas.width, accuracy: 1, "from edge to edge")
        XCTAssertEqual(art.frame.maxY, waveWas.minY, accuracy: 2, "it stands on the waveform's top line")
        XCTAssertEqual(wave.frame, waveWas, "the waveform moved")
        XCTAssertEqual(app.scrollViews.firstMatch.frame, listWas, "the list moved")
        // The demo sounds have no picture: the section is there, empty.
        XCTAssertFalse(app.descendants(matching: .any)["picture"].exists)
        shot("36-artwork-none")
        // One or the other.
        pick("playback", "Spectrum")
        XCTAssertEqual(app.buttons["spectrum"].value as? String, "on")
        XCTAssertEqual(app.buttons["artwork"].value as? String, "off")
        closePopOut()
        XCTAssert(spectrum.waitForExistence(timeout: 3))
        XCTAssertFalse(art.exists, "both at once")
        let curve = app.otherElements["spectrum-curve"]
        XCTAssertEqual(curve.value as? String, "idle")
        shot("37-spectrum-idle")
        // A 440 Hz tone that loops: its note is called out; stopped, the
        // curve falls back to nothing.
        app.buttons["playback"].tap()
        app.buttons["loop"].tap()
        closePopOut()
        row("Tone 440.wav").tap()
        wait("the tone's note over the curve", within: 10) { (curve.value as? String) == "live A-4" }
        shot("38-spectrum-tone")
        app.buttons["stop"].tap()
        wait("idle again once stopped", within: 10) { (curve.value as? String) == "idle" }
        app.buttons["playback"].tap()
        app.buttons["loop"].tap()
        closePopOut()
        // Its top edge is dragged; the list under it still plays.
        var grip = app.otherElements["panel-edge"].coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
        grip.press(forDuration: 0.1, thenDragTo: grip.withOffset(CGVector(dx: 0, dy: -100)))
        wait("the section taller by the drag") { abs(spectrum.frame.height - 300) < 16 }
        XCTAssertEqual(wave.frame, waveWas, "the waveform moved")
        row("Sweep Up.wav").tap()
        wait("playing above the section") { self.player.state == 1 }
        app.buttons["stop"].tap()
        grip = app.otherElements["panel-edge"].coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
        grip.press(forDuration: 0.1, thenDragTo: grip.withOffset(CGVector(dx: 0, dy: 700)))
        wait("no lower than the desktop's least") { abs(spectrum.frame.height - 90) < 1 }
        app.terminate()
        app.launchEnvironment["TOTEMS_TEST_RESET"] = nil
        app.launch()
        XCTAssert(spectrum.waitForExistence(timeout: 15), "the tick was not kept")
        XCTAssertEqual(spectrum.frame.height, 90, accuracy: 1, "the height was not kept")
        // Unticked: gone.
        pick("playback", "Spectrum")
        closePopOut()
        wait("the section gone") { !spectrum.exists }
    }

    /// A tree written by the PC's exporter (File › Export for Phone), if one
    /// is in the app's tmp/PhoneExport/Documents: its playlists are listed
    /// and its files play, one after the other.
    /// [Liam, 2026-12-26] A playlist in the order the user gives it. A
    /// playlist view has a header, "#" and "Name": "#" is the playlist's own
    /// order and each row says its place in it. A row pressed and dragged
    /// goes to where it is let go; let go where it was, it is ticked as
    /// before. By name the places stay the playlist's. Both are kept.
    func testPlaylistOrder() {
        start()
        let (byPlace, byName) = (app.buttons["order-place"], app.buttons["order-name"])
        XCTAssertFalse(byPlace.exists || byName.exists, "the header outside a playlist view")
        pick("add", "All 4 Results")
        app.buttons["New…"].tap()
        let name = app.textFields["playlist-name"]
        XCTAssert(name.waitForExistence(timeout: 3))
        name.typeText("Set\n")
        wait("all four added") { self.status == "Added 4 to Set" }
        type("pl:Set")
        wait("the playlist") { self.names == ["Kick 808", "Snare Noise", "Sweep Up", "Tone 440"] }
        var places: [String] { app.scrollViews.firstMatch.buttons.allElementsBoundByIndex.map { $0.value as? String ?? "" } }
        XCTAssertEqual([byPlace.value as? String, byName.value as? String], ["on", "off"])
        XCTAssertEqual(places, ["#1", "#2", "#3", "#4"])
        XCTAssertLessThanOrEqual(byPlace.frame.maxY, row("Kick 808.wav").frame.minY + 1, "the header is over the list")
        shot("41-playlist-order")

        // Up: the last row to the top. Down: the first to the third place.
        // (A picture of it held over the second row, taken from beside the drag.)
        if let dir = ProcessInfo.processInfo.environment["SHOT_DIR"] {
            DispatchQueue.global().asyncAfter(deadline: .now() + 2.6) {
                try? XCUIScreen.main.screenshot().pngRepresentation.write(to: URL(fileURLWithPath: dir).appendingPathComponent("42-playlist-dragging.png"))
            }
        }
        row("Tone 440.wav").press(forDuration: 0.8, thenDragTo: row("Snare Noise.wav"), withVelocity: .default, thenHoldForDuration: 3)
        wait("the tone second") { self.names == ["Kick 808", "Tone 440", "Snare Noise", "Sweep Up"] }
        row("Tone 440.wav").press(forDuration: 0.8, thenDragTo: row("Kick 808.wav"))
        wait("the tone first") { self.names == ["Tone 440", "Kick 808", "Snare Noise", "Sweep Up"] }
        XCTAssertEqual(places, ["#1", "#2", "#3", "#4"])
        row("Tone 440.wav").press(forDuration: 0.8, thenDragTo: row("Snare Noise.wav"))
        wait("the tone third") { self.names == ["Kick 808", "Snare Noise", "Tone 440", "Sweep Up"] }
        XCTAssertEqual(player.state, 0, "a drag played something")
        shot("42-playlist-moved")

        // Let go at once where it was (a slow touch): played, not ticked.
        row("Kick 808.wav").press(forDuration: 0.2)
        wait("a slow touch in a playlist plays") { self.player.file == "Kick 808.wav" }
        Thread.sleep(forTimeInterval: 0.5)
        XCTAssertEqual(row("Kick 808.wav").value as? String, "#1", "a slow touch ticked: \(status)")
        app.buttons["stop"].tap()
        // Pressed and let go where it was: ticked, and played, as before.
        row("Sweep Up.wav").press(forDuration: 0.8)
        wait("a press alone ticks") { (self.row("Sweep Up.wav").value as? String) == "ticked" }
        row("Sweep Up.wav").tap()
        wait("unticked") { (self.row("Sweep Up.wav").value as? String) == "#4" }
        app.buttons["stop"].tap()

        // By name: sorted, each with the place it has in the playlist.
        byName.tap()
        wait("by name") { self.names == ["Kick 808", "Snare Noise", "Sweep Up", "Tone 440"] && (byName.value as? String) == "on" }
        XCTAssertEqual(byPlace.value as? String, "off")
        XCTAssertEqual(places, ["#1", "#2", "#4", "#3"])
        shot("43-playlist-by-name")
        // By name nothing moves: not by the + pop-out's rows either.
        row("Kick 808.wav").tap()
        app.buttons["add"].tap()
        let down = app.buttons["Move Down"]
        XCTAssert(down.waitForExistence(timeout: 3))
        XCTAssertFalse(down.isEnabled, "Move Down can be pressed by name")
        closePopOut()
        app.buttons["stop"].tap()
        XCTAssertEqual(places, ["#1", "#2", "#4", "#3"])

        // Both are kept: the setting, and the order on the disk.
        app.terminate()
        app.launchEnvironment["TOTEMS_TEST_RESET"] = nil
        app.launch()
        XCTAssert(row("Kick 808.wav").waitForExistence(timeout: 15))
        type("pl:Set")
        wait("by name still") { byName.exists && (byName.value as? String) == "on" && places == ["#1", "#2", "#4", "#3"] }
        byPlace.tap()
        wait("the order given, after a restart") { self.names == ["Kick 808", "Snare Noise", "Tone 440", "Sweep Up"] }

        // With File Path unticked the rows are lower, and a drag lands as before.
        XCTAssertEqual(row("Kick 808.wav").frame.height, 44, accuracy: 0.5)
        app.buttons["playback"].tap()
        app.buttons["path"].tap()
        closePopOut()
        XCTAssertEqual(row("Kick 808.wav").frame.height, 36, accuracy: 0.5)
        row("Sweep Up.wav").press(forDuration: 0.8, thenDragTo: row("Kick 808.wav"))
        wait("the sweep first, in lower rows") { self.names == ["Sweep Up", "Kick 808", "Snare Noise", "Tone 440"] }
        row("Sweep Up.wav").press(forDuration: 0.8, thenDragTo: row("Snare Noise.wav"))
        wait("the sweep third") { self.names == ["Kick 808", "Snare Noise", "Sweep Up", "Tone 440"] }
    }

    /// A long playlist, if 30 files and a playlist "Long" of them have been
    /// copied into tmp/Long/Documents: the list still scrolls under a
    /// finger, and a row held at the bottom of the list goes on down as the
    /// list comes up under it, so a playlist is crossed in one drag.
    func testALongPlaylistIsCrossedInOneDrag() throws {
        app.launchEnvironment["TOTEMS_VOLUME_DB"] = silent
        app.launchEnvironment["TOTEMS_TEST_ROOT"] = "Long"
        app.launch()
        XCTAssert(app.buttons["playback"].waitForExistence(timeout: 15))
        try XCTSkipUnless(row("Track 01.wav").waitForExistence(timeout: 5), "no Track 01.wav in tmp/Long/Documents")
        type("pl:Long")
        wait("the playlist") { self.app.buttons["order-place"].exists && self.status.hasPrefix("30 of ") }
        app.buttons["order-place"].tap()
        let list = app.scrollViews.firstMatch
        XCTAssertEqual(list.buttons.firstMatch.value as? String, "#1")
        let name = String(list.buttons.firstMatch.label.prefix(12))
        var place: Int { (row(name).value as? String).flatMap { Int($0.dropFirst(), radix: 16) } ?? 0 }
        list.swipeUp()
        wait("a swipe scrolls the list") { !self.row(name).exists || !self.row(name).isHittable }
        list.swipeDown()
        // (All the way: a swipe can end half a row short, and the press
        // below was then on the header.)
        list.swipeDown()
        wait("and back") { self.row(name).exists && self.row(name).isHittable && self.row(name).frame.minY >= list.frame.minY - 1 }
        XCTAssertEqual(place, 1, "a swipe moved a row")
        let end = list.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.97))
        row(name).coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).press(forDuration: 0.8, thenDragTo: end, withVelocity: .default, thenHoldForDuration: 4)
        wait("far down the playlist") { self.row(name).exists && place > 20 }
        XCTAssertEqual(player.file, "", "a drag played something")
        shot("45-long-playlist")

        // Move Up keeps the file it moves in view: the third row on the
        // screen, eight rows up, is still on it. (The list is read again
        // at every move with the same file selected, which it does not
        // otherwise follow.)
        let seen = list.buttons.allElementsBoundByIndex.filter { $0.isHittable }
        XCTAssertGreaterThan(seen.count, 4)
        let moving = String(seen[2].label.prefix(12))
        func at() -> Int { (row(moving).value as? String).flatMap { Int($0.dropFirst(), radix: 16) } ?? 0 }
        let from = at()
        XCTAssertGreaterThan(from, 9, "the list is not far down: \(names)")
        row(moving).tap()
        app.buttons["add"].tap()
        let up = app.buttons["Move Up"]
        XCTAssert(up.waitForExistence(timeout: 3))
        for step in 1...8 {
            wait("Move Up to be there") { up.isEnabled }
            up.tap()
            wait("moved up \(step)") { !self.row(moving).exists || at() == from - step }
        }
        closePopOut()
        app.buttons["stop"].tap()
        XCTAssert(row(moving).exists && row(moving).isHittable, "the moved file went out of sight: \(names)")
        XCTAssertEqual(at(), from - 8)

        // The file that plays ends while a row is held: the list stays under
        // the finger, and the row goes where it was let go. (`name` is 10 s
        // long, the others 0.6 s: it plays, far below.)
        // (These settings are kept between runs.)
        app.buttons["playback"].tap()
        if app.buttons["autoplayNext"].value as? String != "on" {
            app.buttons["autoplayNext"].tap()
        }
        closePopOut()
        list.swipeUp(velocity: .fast)
        row(name).tap()
        wait("the long file") { self.player.file.hasPrefix(name) }
        // It waits for what follows: on a busy Mac that took longer than the file.
        app.buttons["playpause"].tap()
        // (Not the last: one has to follow it.)
        app.buttons["add"].tap()
        for _ in 1...2 where up.waitForExistence(timeout: 3) {
            up.tap()
        }
        closePopOut()
        list.swipeDown(velocity: .fast)
        list.swipeDown(velocity: .fast)
        XCTAssertFalse(row(name).exists && row(name).isHittable, "the file that plays is in sight")
        let there = list.buttons.allElementsBoundByIndex.filter { $0.isHittable }
        let held = String(there[there.count / 2].label.prefix(12))
        func spot(_ name: String) -> Int { (row(name).value as? String).flatMap { Int($0.dropFirst(), radix: 16) } ?? 0 }
        let was = spot(held)
        // 6.5 s from its end, however long all this took: it ends while the
        // row is held.
        app.otherElements["waveform"].coordinate(withNormalizedOffset: CGVector(dx: 0.35, dy: 0.5)).tap()
        if player.state != 1 {
            app.buttons["playpause"].tap()
        }
        let playing = player.file
        XCTAssert(playing.hasPrefix(name), "the long file is not the one that plays: \(player)")
        row(held).coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
            .press(forDuration: 0.5, thenDragTo: row(held).coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 2.5)), withVelocity: .default, thenHoldForDuration: 10)
        XCTAssertNotEqual(player.file, playing, "no file ended while the row was held")
        app.buttons["stop"].tap()
        XCTAssert(row(held).exists && row(held).isHittable, "the list went elsewhere under the row: \(names)")
        XCTAssertEqual(spot(held), was + 2, "let go two rows down from \(was)")
        pick("playback", "Autoplay Next")
        closePopOut()
    }

    /// Names and folders too long for a row, if a playlist "Set" of files
    /// with such names has been copied into tmp/Names/Documents: the row
    /// still says the whole name (it is drawn faded out at its end, with no
    /// three dots: a picture, 46), and the rows are no wider than the list.
    /// ≡ › File Path: unticked, a row is its name alone (48); kept.
    func testLongNames() throws {
        app.launchEnvironment["TOTEMS_VOLUME_DB"] = silent
        app.launchEnvironment["TOTEMS_TEST_ROOT"] = "Names"
        app.launch()
        XCTAssert(app.buttons["playback"].waitForExistence(timeout: 15))
        try XCTSkipUnless(row("Turquoise Hexagon Sun.wav").waitForExistence(timeout: 5), "no long names in tmp/Names/Documents")
        func path(_ on: Bool) {
            app.buttons["playback"].tap()
            if (app.buttons["path"].value as? String == "on") != on {
                app.buttons["path"].tap()
            }
            XCTAssertEqual(app.buttons["path"].value as? String, on ? "on" : "off")
            closePopOut()
        }
        path(true)
        shot("47-long-names-all")
        type("pl:Set")
        wait("the playlist") { self.app.buttons["order-place"].exists && self.status.hasPrefix("7 of ") }
        app.buttons["order-place"].tap()
        let (list, long) = (app.scrollViews.firstMatch, row("Turquoise Hexagon Sun.wav"))
        XCTAssert(long.label.hasPrefix("Boards of Canada - Music Has the Right to Children - 07 - Turquoise Hexagon Sun.wav"), long.label)
        XCTAssertEqual(long.value as? String, "#6")
        XCTAssertEqual(long.frame.width, list.frame.width, accuracy: 0.5)
        row("Avril 14th.wav").tap()
        wait("playing") { self.player.file == "Aphex Twin - Avril 14th.wav" }
        shot("46-long-names")
        app.buttons["stop"].tap()
        XCTAssert(long.label.contains("Warehouse Sessions"), long.label)
        path(false)
        XCTAssertEqual(long.label, "Boards of Canada - Music Has the Right to Children - 07 - Turquoise Hexagon Sun.wav")
        XCTAssertEqual(long.value as? String, "#6")
        shot("48-names-alone")
        app.terminate()
        app.launch()
        XCTAssert(app.buttons["playback"].waitForExistence(timeout: 15))
        app.buttons["playback"].tap()
        XCTAssertEqual(app.buttons["path"].value as? String, "off", "the tick was not kept")
        closePopOut()
        path(true)
    }

    /// Album Artwork, if a FLAC with a 300 x 200 picture in it and one without
    /// have been copied into tmp/Covers/Documents: the picture is shown
    /// whole in the section, goes on a file without one, and comes back.
    func testAlbumArtwork() throws {
        app.launchEnvironment["TOTEMS_VOLUME_DB"] = silent
        app.launchEnvironment["TOTEMS_TEST_ROOT"] = "Covers"
        app.launch()
        XCTAssert(app.buttons["playback"].waitForExistence(timeout: 15))
        try XCTSkipUnless(row("With Cover.flac").waitForExistence(timeout: 5), "no With Cover.flac in tmp/Covers/Documents")
        let (section, picture) = (app.otherElements["panel-artwork"], app.descendants(matching: .any)["picture"])
        func tick(_ id: String) {
            app.buttons["playback"].tap()
            if app.buttons[id].value as? String == "off" {
                app.buttons[id].tap()
            }
            closePopOut()
        }
        tick("artwork")
        XCTAssert(section.waitForExistence(timeout: 3))
        row("With Cover.flac").tap()
        wait("the file's picture") { picture.exists }
        shot("39-artwork")
        // Whole, as high as the section, in its middle: 300 x 200 pixels.
        let high = Int(section.frame.height.rounded())
        XCTAssertEqual(picture.value as? String, "300 x 200 drawn \(high * 3 / 2) x \(high)")
        XCTAssertEqual(picture.frame.midX, section.frame.midX, accuracy: 1)
        wait("the FLAC with a picture playing at its length") { self.player.state == 1 && abs(self.player.length - 3) < 0.05 }
        // A file without one: the section stays, empty.
        row("No Cover.flac").tap()
        wait("no picture on a file without one") { !picture.exists }
        XCTAssert(section.exists)
        shot("40-artwork-file-without")
        row("With Cover.flac").tap()
        wait("the picture again") { picture.exists }
        // Spectrum takes its place; ticked again, the picture is read again.
        tick("spectrum")
        XCTAssertFalse(picture.exists || section.exists)
        tick("artwork")
        wait("the picture after Spectrum") { picture.exists }
        app.buttons["stop"].tap()
    }

    func testAnExportFromThePC() throws {
        app.launchEnvironment["TOTEMS_VOLUME_DB"] = silent
        app.launchEnvironment["TOTEMS_TEST_ROOT"] = "PhoneExport"
        app.launch()
        XCTAssert(app.buttons["playlists"].waitForExistence(timeout: 15))
        app.buttons["playlists"].tap()
        let list = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Phone Mix'")).firstMatch
        try XCTSkipUnless(list.waitForExistence(timeout: 3), "no export in tmp/PhoneExport")
        shot("22-export-playlists")
        list.tap()
        wait("the playlist's five files, in its order") { self.status.hasPrefix("5 of ") && self.names.first == "crmp148" }
        row("crmp148.wav").tap()
        wait("a file of the export playing") { self.player.state == 1 && self.player.position > 1.0 && self.player.length > 5 }
        XCTAssert(player.file.contains("crmp148"), "\(player)")
        shot("23-export-playing")
        app.buttons["next"].tap()
        wait("the next of the playlist, an MP3") { self.player.state == 1 && self.player.position > 0.5 && self.player.file.contains("PULS_01") }
        app.buttons["stop"].tap()
        wait("stopped") { self.player.state == 0 }
    }

    /// The panel is open: the stand-in PC in it (SYNC_PC, or MacTest) and no
    /// other. The network may have a real PC with Totems on it, which the
    /// panel picks if it answers first, and no test types a code into that
    /// one: this throws, as a failed XCTAssert lets the test go on.
    private func pickTheStandIn() throws {
        let name = ProcessInfo.processInfo.environment["SYNC_PC"] ?? "MacTest"
        let picked = app.staticTexts["sync-pc"]
        let listed = app.buttons.matching(NSPredicate(format: "label == %@", name)).firstMatch
        for _ in 0..<8 {
            let end = Date().addingTimeInterval(6)
            while Date() < end {
                if picked.exists, picked.label != name {
                    break
                }
                if picked.exists, app.buttons["pair"].exists {
                    return
                }
                if listed.exists, listed.isHittable {
                    listed.tap()
                }
                Thread.sleep(forTimeInterval: 0.3)
            }
            // Another one was picked: look again.
            closePopOut()
            app.buttons["playlists"].tap()
            app.buttons["sync"].tap()
        }
        throw NSError(domain: "TotemsProofUITests", code: 1, userInfo: [NSLocalizedDescriptionKey: "\(name) was not found on the network"])
    }

    /// A PC that doesn't know yet what it offers (it has just started, or
    /// the drive with its playlists isn't there: core's sync_serve with
    /// --not-ready, TEST_RUNNER_SYNC_NOT_READY=1 and its code). It answers
    /// 503, and that is not "nothing is ticked": no counts, nothing to
    /// remove, no Sync to press. It is asked again, and then said.
    func testAPCThatIsNotReady() throws {
        let env = ProcessInfo.processInfo.environment
        let code = env["SYNC_CODE"] ?? ""
        try XCTSkipUnless(code.count == 6 && env["SYNC_NOT_READY"] == "1", "no SYNC_CODE with SYNC_NOT_READY: no such PC")
        start()
        app.buttons["playlists"].tap()
        app.buttons["sync"].tap()
        try pickTheStandIn()
        app.typeText(code)
        app.buttons["pair"].tap()
        let problem = app.staticTexts["sync-problem"]
        let (counts, go) = (app.staticTexts["sync-counts"], app.buttons["sync-go"])
        let end = Date().addingTimeInterval(50)
        while !problem.exists, Date() < end {
            XCTAssertFalse(counts.exists || go.exists, "a plan from a PC that isn't ready: \(counts.exists ? counts.label : "")")
            Thread.sleep(forTimeInterval: 0.5)
        }
        XCTAssert(problem.exists, "nothing said of a PC that isn't ready")
        XCTAssert(problem.label.hasSuffix("isn't ready yet"), problem.label)
        XCTAssertFalse(counts.exists || go.exists)
        XCTAssertFalse(app.staticTexts["Nothing is ticked on the PC"].exists)
        shot("30-sync-pc-not-ready")
    }

    /// A PC that is off when the panel is opened and comes back at the
    /// address it had (TEST_RUNNER_SYNC_BACK=1: whoever runs the test stops
    /// the server at "the PC goes" and starts it at "the PC comes"): the
    /// panel finds it by itself, and is not opened again for it.
    func testAPCThatComesBack() throws {
        let env = ProcessInfo.processInfo.environment
        let code = env["SYNC_CODE"] ?? ""
        try XCTSkipUnless(code.count == 6 && env["SYNC_BACK"] == "1", "no SYNC_CODE with SYNC_BACK: no such PC")
        start()
        app.buttons["playlists"].tap()
        app.buttons["sync"].tap()
        try pickTheStandIn()
        app.typeText(code)
        app.buttons["pair"].tap()
        let (counts, problem) = (app.staticTexts["sync-counts"], app.staticTexts["sync-problem"])
        XCTAssert(counts.waitForExistence(timeout: 10), "not paired")
        closePopOut()
        XCTContext.runActivity(named: "the PC goes") { _ in Thread.sleep(forTimeInterval: 8) }
        app.buttons["playlists"].tap()
        app.buttons["sync"].tap()
        XCTAssert(problem.waitForExistence(timeout: 30), "a PC that is off was not noticed")
        XCTAssert(problem.label.hasPrefix("Looking for "), problem.label)
        XCTAssertFalse(counts.exists)
        XCTContext.runActivity(named: "the PC comes") { _ in }
        XCTAssert(counts.waitForExistence(timeout: 30), "the PC is back and the panel still says '\(problem.exists ? problem.label : "")'")
        XCTAssertFalse(problem.exists, "found, and still: \(problem.label)")
    }

    /// Phone Sync's first time, if a PC is serving on this network and its
    /// code is known (TEST_RUNNER_SYNC_CODE; core's example sync_serve
    /// prints one, and the dns-sd line that advertises it): found without an
    /// address, a wrong code is refused, the right one pairs, and the PC's
    /// ticked playlists are listed, again after the panel was closed.
    func testPairAndSyncWithThePC() throws {
        let code = ProcessInfo.processInfo.environment["SYNC_CODE"] ?? ""
        try XCTSkipUnless(code.count == 6, "no SYNC_CODE: no PC to pair with")
        start()
        app.buttons["playlists"].tap()
        shot("24-sync-row")
        app.buttons["sync"].tap()
        try pickTheStandIn()
        let problem = app.staticTexts["sync-problem"]
        app.typeText("000000")
        app.buttons["pair"].tap()
        XCTAssert(problem.waitForExistence(timeout: 10), "a wrong code was taken")
        XCTAssertEqual(problem.label, "The PC didn't take that code")
        app.typeText(String(code.prefix(4)))
        shot("25-sync-code")
        app.typeText(String(code.suffix(2)))
        app.buttons["pair"].tap()
        let ticked = app.staticTexts["Pc Playlists"]
        XCTAssert(ticked.waitForExistence(timeout: 10), "not paired: '\(problem.exists ? problem.label : "")'")
        shot("26-sync-ticked")
        // Paired: no code the next time.
        closePopOut()
        app.buttons["playlists"].tap()
        app.buttons["sync"].tap()
        XCTAssert(ticked.waitForExistence(timeout: 10))
        XCTAssertFalse(app.buttons["pair"].exists)
        // What a sync would do, then the sync: the name's line tells it.
        let counts = app.staticTexts["sync-counts"]
        XCTAssert(counts.waitForExistence(timeout: 10))
        XCTAssert(counts.label.hasPrefix("5 new"), counts.label)
        shot("28-sync-counts")
        app.buttons["sync-go"].tap()
        if ProcessInfo.processInfo.environment["SYNC_SLOW"] == "1" {
            // A PC that sends slowly (TEST_RUNNER_SYNC_SLOW): the progress,
            // and Stop. What came stays, and the next sync fetches the rest.
            wait("the progress, in the name's line", within: 20) { self.status.hasPrefix("Getting ") && self.status.contains(" MB") }
            XCTAssertFalse(ticked.exists, "the panel stayed open")
            if ProcessInfo.processInfo.environment["SYNC_GONE"] == "1" {
                // The PC goes away in the middle (whoever runs the test stops
                // it now): said, and not waited out file by file.
                wait("a PC that is gone is noticed", within: 120) { self.status.hasPrefix("Sync stopped") && self.status.hasSuffix("the PC stopped answering") }
                shot("29-sync-pc-gone")
                return
            }
            shot("29-sync-getting")
            app.buttons["sync-stop"].tap()
            wait("the sync stopped", within: 10) { self.status.hasPrefix("Sync stopped") }
            XCTAssertFalse(app.buttons["sync-stop"].exists)
            app.buttons["playlists"].tap()
            app.buttons["sync"].tap()
            wait("the rest is still to fetch", within: 10) { counts.exists && counts.label.contains(" new  ·  ") }
            shot("29-sync-the-rest")
            app.buttons["sync-go"].tap()
            wait("the rest, fetched", within: 120) { self.status.hasPrefix("Synced  ·  ") && self.status.hasSuffix("  ·  0 removed") }
        } else {
            wait("the sync, told in the name's line", within: 60) { self.status.hasPrefix("Synced  ·  5 new  ·  0 removed") }
        }
        XCTAssertFalse(ticked.exists, "the panel stayed open")
        shot("29-sync-done")
        // The PC's playlist plays, with nothing asked of the app in between.
        pick("playlists", "Phone Mix")
        wait("the PC's playlist, in its order", within: 15) { self.status.hasPrefix("5 of ") && self.names.first == "crmp148" }
        row("crmp148.wav").tap()
        wait("a synced file playing") { self.player.state == 1 && self.player.position > 1.0 && self.player.length > 5 }
        app.buttons["stop"].tap()
        wait("stopped") { self.player.state == 0 }
        // The same again: nothing to fetch.
        app.buttons["playlists"].tap()
        app.buttons["sync"].tap()
        wait("nothing new the second time", within: 10) { counts.exists && counts.label == "No new files" }
        XCTAssertFalse(app.buttons["sync-go"].isEnabled, "Sync can be pressed with nothing to do")
        shot("30-sync-nothing-new")
    }
}

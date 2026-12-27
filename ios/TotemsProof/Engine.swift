import Foundation
import QuartzCore
import os
#if os(iOS)
import AVFAudio
import UIKit
#endif

/// One row of a search.
struct Hit: Equatable {
    let name: String
    let folder: String
    /// In a playlist view: its place in its playlist, from 1.
    var place: Int?

    /// "<name>\t<folder>", as ios/ffi gives a file; in a playlist view
    /// "\t<place>" after it.
    init?(line: Substring) {
        // (By bytes: by `Character` this was nearly all the time a search
        // took, and 10 of the 12 ms a jump to row 1,372 held the screen.)
        let f = line.utf8.split(separator: UInt8(ascii: "\t"), maxSplits: 2, omittingEmptySubsequences: false)
        guard f.count >= 2 else { return nil }
        (name, folder) = (String(Substring(f[0])), String(Substring(f[1])))
        place = f.count > 2 ? Int(Substring(f[2])) : nil
    }

    /// The same file, wherever it is in its playlist.
    static func == (a: Hit, b: Hit) -> Bool {
        a.name == b.name && a.folder == b.folder
    }
}

struct Playlist: Identifiable, Equatable {
    let name: String
    let files: Int
    /// The search that shows it: `pl:Name `.
    let query: String
    var id: String { name }
}

/// The desktop's Playback menu, numbered as totems_set_option takes them.
enum PlayOption: UInt32, CaseIterable {
    case autoplayNext, shufflePlaylist, loopPlaylist, loop, crossfadeLoop

    var title: String {
        ["Autoplay Next", "Shuffle Playlist", "Loop Playlist", "Loop", "Crossfade Loop"][Int(rawValue)]
    }

    /// Kept under this name between runs.
    var key: String {
        ["autoplayNext", "shufflePlaylist", "loopPlaylist", "loop", "crossfadeLoop"][Int(rawValue)]
    }
}

/// What the last command did, as the desktop's status bar says it: gone
/// after 2 s, an error after 5.
struct Notice: Equatable {
    let text: String
    let isError: Bool
    let until: Date
    /// A row was taken out of a playlist: Undo puts it back.
    var undoes: Bool { text.hasPrefix("Removed ") }
}

/// totems-core behind its C interface (ios/ffi): no UI code here.
/// Where the file is at, 30 times a second while it plays. [Liam,
/// 2026-12-26: the app "when entering and exiting, is also pretty laggy"]
/// An object of its own: as part of the engine's status every step of it
/// had the whole screen worked out again, list and all (a third of the
/// main thread, measured in the simulator). Only the playhead and the
/// time watch it.
final class Playhead: ObservableObject {
    @Published fileprivate(set) var position = 0.0
}

/// The waveform's columns as they are read: for the strip alone.
final class WaveFeed: ObservableObject {
    struct Columns: Equatable {
        /// (min, max) for each of the strip's columns; the first `filled` are read.
        var wave: [Float] = []
        /// The loudness (RMS, 0...1) of each of the strip's columns.
        var loud: [Float] = []
        var filled = 0
        var failed = false
    }

    @Published fileprivate(set) var columns = Columns()
}

final class Engine: ObservableObject {
    /// The rows read so far of the `found` there are (`loadMore`).
    @Published var hits: [Hit] = []
    @Published var found = 0
    /// Files of the playlists shown that aren't there.
    @Published var missing = 0
    /// The playlists every result comes from: not empty in a playlist view (a `pl:` search).
    @Published var lists: [String] = []
    /// Why the search or the file failed.
    @Published var message = ""
    @Published var notice: Notice?
    @Published var status = TotemsStatus()
    /// The selected file, the one last played: the waveform shows it, also once stopped.
    @Published var current: Hit?
    /// Its length in seconds; 0 until known.
    @Published var length = 0.0
    /// The engine's status but for where the file is at, which is `playhead`'s
    /// (`status.position` is as old as the last change of anything else).
    let playhead = Playhead()
    let strip = WaveFeed()
    @Published var options: Set<PlayOption> = []
    /// The selected file's picture, while Album Artwork is ticked and the
    /// file has one.
    @Published var artwork: CGImage?
    /// The section over the bottom of the list, if one is ticked.
    @Published private(set) var panel: PanelKind?
    /// A playlist view by name; otherwise (the start) in the playlist's own
    /// order, the one the user gives it.
    @Published private(set) var byName = false
    /// The folder under each name in the list (≡ › File Path); on at first.
    @Published private(set) var showPath = true
    /// The lock screen's keys, and what it shows.
    let remote = Remote()
    /// The analyser's frames, while Spectrum is ticked: its own object, so
    /// that only the analyser is drawn again 60 times a second.
    let feed = SpectrumFeed()
    /// The rows of `hits` that are ticked, to go into a playlist (or out of
    /// one) together. `status.selected` counts every ticked file, also ones
    /// of other searches.
    @Published var ticked: Set<Int> = []
    @Published var playlists: [Playlist] = []
    @Published var playlistFolder = ""

    /// The strip's width in pixels: one column each.
    var waveColumns = 0 {
        didSet {
            if waveColumns != oldValue {
                waveDone = false
            }
        }
    }

    let root: URL
    /// The same as text, for each row's folder (`URL.path` is no stored value).
    let rootPath: String
    let rootName: String
    private let settings: UserDefaults
    private let core: OpaquePointer
    private var timer: Timer?
    private var query = ""
    private var asked = 0
    /// The number of the search `hits` are of.
    private var seq: UInt32 = 0
    private var waveDone = true
    /// The level set: full, unless a test asks for less. A scrub dims from it.
    private var level: Float = 0
    private var scrubbing = false
    private var scrubLast = 0.0
    private var scrubWanted: Double?
    private var scrubPending: DispatchWorkItem?
    private var scrubRise: Timer?
    private let searchQueue = DispatchQueue(label: "search")
    private var unanswered = false
    /// The rows are the last search's once more (`search(_:again:)`), not
    /// another list: nothing for the list to follow.
    private(set) var sameList = false
    /// Until then a list read again is followed all the same: the selected
    /// file was just moved in it (Move Up, Move Down, Undo).
    private var followUntil = 0.0
    private let artQueue = DispatchQueue(label: "artwork", qos: .userInitiated)
    private var artAsked = 0
    private let frames = FrameLink()
    private var curves = [Float](repeating: 0, count: 4 * SpectrumFrame.bands)
    private var inFront = true
    /// The app is on the screen (in front, or on its way in or out), not
    /// in the background: nothing is drawn there, so the playhead and the
    /// waveform's columns as they come are not sent to the views.
    private var seen = true
    private let late = LateFrames()
    /// When the waveform was first asked for; -1: asked for again, not timed.
    private var waveFrom = 0.0
    private var waveAsked = 0.0
    private var reasks = 0
    /// The waveform was read to its end while the player had no word on the
    /// file (stopped, or in the middle of a seek), so not its length.
    private var untold = false
    /// Two lengths no further apart than this are one (seconds).
    private static let sameLength = 0.0005
    /// The selected file's folder, by its name: the lock screen's second line.
    private var by = ""
    /// What the engine last said was wrong, if `message` is that.
    private var coreSaid = ""
    /// The last search that was answered, and whether the one typed was refused.
    private var good: String?
    private var refused = false
    private let artLatest = OSAllocatedUnfairLock(initialState: 0)
    /// tmp/totems-audio.txt: what the audio session reported, and the
    /// engine's state beside it.
    private let audioLog = AudioLog(file: FileManager.default.temporaryDirectory.appendingPathComponent("totems-audio.txt"))
    /// Another app has the phone's audio (a dictation, a call): the output
    /// is stopped and the session is not ours until it is given back or
    /// the user plays something.
    private var taken = false
    /// The file was playing when the audio was taken, and was paused for it.
    private var heldForOther = false
    private var interruptions: NSObjectProtocol?
    private var routes: NSObjectProtocol?
    private var resets: NSObjectProtocol?
    /// The look, a moment after the other app let the microphone go, at
    /// whether the audio was given back.
    private var heldLater: DispatchWorkItem?
    /// Keeps the app running in the background while a file is held.
    private var heldTask = UIBackgroundTaskIdentifier.invalid
    /// [Liam, 2026-12-26: "It should let go of audio when it isn't playing
    /// anything."] While Totems holds the phone's audio, playing or
    /// silent, a dictation keyboard is a second slower to listen (the
    /// docs have the figures). So once nothing has played for this long
    /// the output is stopped and the session made inactive, and both are
    /// started again before anything the user starts (`wake`). Longer in
    /// front, where one sound is played after another and each start
    /// from rest costs the time to take the audio back.
    static let restAfter = 5.0
    static let restAfterBehind = 0.5
    /// The session and the output are changed on a thread of their own, one
    /// change after the other. On the main thread the screen stood still
    /// meanwhile (the log of his phone, 2026-12-26 and 27): 55 to 108 ms at
    /// the first sound after a rest, 870 to 940 when another app's audio had
    /// to end first, and 6 to 33 as the audio was let go, which came
    /// due just as the app was come back to.
    private let audioQueue = DispatchQueue(label: "audio session", qos: .userInteractive)
    /// Counts the changes asked for, and each time another app takes the
    /// audio: a change that is no longer the latest leaves things alone.
    private let audioTurn = OSAllocatedUnfairLock(initialState: 0)
    /// The change under way has the engine's lock: not to be waited for.
    private let engineBusy = OSAllocatedUnfairLock(initialState: 0)
    /// When nothing was playing any more; nil while something plays.
    private var quietSince: Double?
    /// Where the waveform was touched before the file's length was known.
    private var early: Double?
    /// A finger is on the waveform.
    private var holding = false
    /// + is open for the selected file.
    private var adding = false
    /// While a file is held: the other app's microphone has been in the route.
    private var micSeen = false
    private var tendedAt = 0.0
    /// When another app last took the audio.
    private var takenAt = 0.0
    /// The file that is held was playing through headphones, a car, a
    /// speaker elsewhere: anything but the phone's own.
    private var heldAway = false
    /// How long the system is given to say "go on" before the engine goes
    /// on by itself: on his phone its word came 0.41 to 0.67 s after the
    /// microphone left, when it came.
    static let heldWait = 1.0

    /// `root`: the folder to index. On a phone: the app's Documents folder.
    /// `settings`: where the Playback ticks are kept between runs.
    init(root: URL, settings: UserDefaults) {
        (self.root, self.settings) = (root, settings)
        (rootPath, rootName) = (root.path, root.lastPathComponent)
        #if os(iOS)
        // cpal opens the output but never sets the session up: without this
        // the mute switch silences playback. The category only: the session
        // is made active when something is played (`startOutput`), and the
        // engine's output starts at rest. [Liam, 2026-12-26: "It should let
        // go of audio when it isn't playing anything."] Opening the app took
        // the audio from whatever was playing, for the 5 s until the rest.
        try? AVAudioSession.sharedInstance().setCategory(.playback)
        taken = true
        #endif
        try? FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        let listed = (try? FileManager.default.contentsOfDirectory(atPath: root.path)) ?? []
        if listed.isEmpty {
            _ = totems_seed_demo(root.path)
        }
        #if os(iOS)
        core = totems_start_resting(root.path)!
        #else
        core = totems_start(root.path)!
        #endif
        // If the app ever stops answering, tmp/totems-stall.txt says what
        // the engine was doing.
        totems_watch(core, FileManager.default.temporaryDirectory.appendingPathComponent("totems-stall.txt").path)
        #if os(iOS)
        interruptions = NotificationCenter.default.addObserver(forName: AVAudioSession.interruptionNotification, object: nil, queue: .main) { [weak self] n in
            let began = (n.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt) == AVAudioSession.InterruptionType.began.rawValue
            let resume = AVAudioSession.InterruptionOptions(rawValue: n.userInfo?[AVAudioSessionInterruptionOptionKey] as? UInt ?? 0).contains(.shouldResume)
            let unplugged = (n.userInfo?[AVAudioSessionInterruptionReasonKey] as? UInt) == AVAudioSession.InterruptionReason.routeDisconnected.rawValue
            self?.audioTaken(began: began, resume: resume, unplugged: unplugged)
        }
        late.report = { [weak self] line in self?.audioLog.note(line) }
        routes = NotificationCenter.default.addObserver(forName: AVAudioSession.routeChangeNotification, object: nil, queue: .main) { [weak self] _ in
            self?.routeChanged()
        }
        resets = NotificationCenter.default.addObserver(forName: AVAudioSession.mediaServicesWereResetNotification, object: nil, queue: .main) { [weak self] _ in
            self?.audioReset()
        }
        #endif
        // For the UI test, which plays through the Mac's speakers.
        if let db = ProcessInfo.processInfo.environment["TOTEMS_VOLUME_DB"].flatMap(Float.init) {
            setVolume(db: db)
        }
        for option in PlayOption.allCases where settings.bool(forKey: option.key) {
            options.insert(option)
            totems_set_option(core, option.rawValue, 1)
        }
        showPath = settings.object(forKey: "showPath") == nil || settings.bool(forKey: "showPath")
        byName = settings.bool(forKey: "playlistByName")
        if byName {
            totems_playlist_order(core, 1)
        }
        remote.start(self)
        panel = settings.string(forKey: "panel").flatMap(PanelKind.init)
        frames.each = { [weak self] in self?.frame() }
        if panel == .spectrum {
            analyse()
        }
        #if DEBUG
        Staged.takeTheAudio(from: self)
        #endif
    }

    deinit {
        [interruptions, routes, resets].compactMap { $0 }.forEach(NotificationCenter.default.removeObserver)
        heldLater?.cancel()
        frames.run(false)
        timer?.invalidate()
        totems_free(core)
    }

    /// Start looking at the index and the player, 30 times a second: the
    /// playhead moves that often, and the next file starts from here when
    /// one ends. Also while the list is being scrolled (`.common`).
    func run() {
        let timer = Timer(timeInterval: 1.0 / 30, repeats: true) { [weak self] _ in self?.tick() }
        RunLoop.main.add(timer, forMode: .common)
        self.timer = timer
    }

    /// The selected file's row in `hits`, if it is in the list.
    var currentRow: Int? {
        status.seq == seq && status.row >= 0 ? Int(status.row) : nil
    }

    /// Whether row `row` is the selected file. Between a new search and the
    /// player's word on it, by name.
    func isCurrent(_ row: Int) -> Bool {
        status.seq == seq ? Int(status.row) == row : row < hits.count && hits[row] == current
    }

    func tick() {
        // (The next look is 33 ms away.)
        guard engineBusy.withLock({ $0 }) == 0 else { return }
        var s = TotemsStatus()
        totems_poll(core, &s)
        let old = status
        if s.state != old.state || s.loading != old.loading {
            audioLog.note("engine state=\(s.state) loading=\(s.loading) at=\(String(format: "%.2f", s.position))", session: true)
        }
        // (Whether the folders are being looked through is worth a new screen
        // only while there is no file to show: a scan ends in a new index_version.)
        if s.index_version != old.index_version || s.files != old.files || (s.scanning != old.scanning && s.files == 0)
            || s.state != old.state || s.loading != old.loading
            || s.duration != old.duration || s.undo != old.undo || s.seq != old.seq || s.row != old.row
            || s.shown != old.shown || s.playlists != old.playlists || s.playlists_ready != old.playlists_ready
            || s.selected != old.selected || s.selection != old.selection {
            status = s
        }
        if seen, s.position != playhead.position {
            playhead.position = s.position
        }
        if s.shown != old.shown {
            readShown()
        }
        // The analyser stops asking when nothing moves: this starts it again.
        if panel == .spectrum, s.state != old.state || s.loading != old.loading || s.shown != old.shown {
            // (Seen, as `front` has it: under Notification Centre too.)
            frames.run(seen)
        }
        if s.selection != old.selection {
            readTicked()
        }
        if s.state != old.state || s.loading != old.loading {
            reasks = 0
        }
        // (The same length is not the same number: the player's is the
        // header's, the waveform's is frames by rate, and for one MP3 the
        // two were 0.1 ns apart for good.)
        if s.duration > 0, abs(s.duration - length) > Self.sameLength {
            length = s.duration
            // The player has another length than the one read: it has
            // loaded the file again (played again) and says what the
            // header says, which for an MP3 without a table is a guess.
            // Asked for once more, the waveform has it put right. Not
            // without end, should the two never agree.
            if waveDone, reasks < 3 {
                reasks += 1
                (waveDone, waveFrom) = (false, -1)
            }
        }
        remote.show(title: current?.name, by: current == nil ? "" : by,
                    playing: s.state == 1, position: s.position, length: length)
        let newLists = s.playlists != old.playlists || s.playlists_ready != old.playlists_ready
        if newLists {
            readPlaylists()
        }
        if newLists || s.index_version != old.index_version {
            // With a search typed that was refused ("size:>"), the last
            // good one: the engine's rows are that one's, read again, and
            // the list still showed the old ones, deaf to every touch.
            search(refused ? good ?? query : query, again: true)
        }
        // Autoplay Next has gone past the rows read so far.
        if let row = currentRow, row >= hits.count {
            loadMore(row - hits.count + 100)
        }
        // The files have changed: the selected one may have (whole at last, or
        // a new version of it). The same picture is not drawn again. And a
        // length that could not be told is, once the player has the file.
        if waveDone, s.index_version != old.index_version || (untold && s.loading == 0 && (s.state == 1 || s.state == 2)) {
            (waveDone, waveFrom) = (false, -1)
        }
        readWave()
        tend(s)
        rest(s)
        if let e = totems_error(core) {
            let text = String(cString: e)
            totems_string_free(e)
            if text != message {
                message = text
            }
            coreSaid = text
        } else if !coreSaid.isEmpty {
            // No longer so (stopped, or it played the second time): the
            // line is free again, for a sync's progress.
            if message == coreSaid {
                message = ""
            }
            coreSaid = ""
        }
        if let n = totems_notice(core) {
            let f = String(cString: n).split(separator: "\t", maxSplits: 1, omittingEmptySubsequences: false)
            totems_string_free(n)
            if f.count == 2 {
                let (isError, text) = (f[0] == "error", String(f[1]))
                // Long enough to reach Undo.
                let said = Notice(text: text, isError: isError, until: Date())
                notice = Notice(text: text, isError: isError, until: Date().addingTimeInterval(isError || said.undoes ? 5 : 2))
            }
        }
        if let n = notice, n.until < Date() {
            notice = nil
        }
        if s.loading == 0, let to = early {
            early = nil
            seek(fraction: to)
        }
    }

    /// Another file is selected: by a tap, or because the one before it ended.
    private func readShown() {
        guard let raw = totems_shown(core) else { return }
        let hit = Hit(line: Substring(String(cString: raw)))
        totems_string_free(raw)
        guard let hit, hit != current else { return }
        strip.columns = WaveFeed.Columns()
        (length, early) = (0, nil)
        (current, waveDone, waveFrom, reasks, untold) = (hit, false, 0, 0, false)
        by = (hit.folder as NSString).lastPathComponent
        message = ""
        readArtwork()
    }

    /// The selected file's picture, while Album Artwork is ticked. The old
    /// one goes at once: the next file never wears the last one's cover.
    /// The file is read and the picture made small off the main thread, and
    /// an answer for a selection that has moved on is dropped.
    private func readArtwork() {
        artAsked += 1
        let (mine, core, latest) = (artAsked, self.core, artLatest)
        latest.withLock { $0 = mine }
        if artwork != nil {
            artwork = nil
        }
        // (Not behind: nothing shows it there. `front` asks when the app is back.)
        guard panel == .artwork, current != nil, seen else { return }
        artQueue.async {
            // Next pressed five times: one picture is read, not five.
            guard latest.withLock({ $0 }) == mine else { return }
            var (len, shown) = (0, UInt32(0))
            guard let raw = totems_artwork(core, &len, &shown) else { return }
            let data = Data(bytesNoCopy: raw, count: len, deallocator: .custom { bytes, count in totems_bytes_free(bytes, count) })
            let picture = ArtworkView.decode(data, side: ArtworkView.side)
            DispatchQueue.main.async {
                guard mine == self.artAsked, shown == self.status.shown else { return }
                self.artwork = picture
            }
        }
    }

    /// Which of the rows shown are ticked. After a search that is not shown
    /// yet, its answer asks again.
    private func readTicked() {
        guard let raw = totems_selected(core, seq) else { return }
        let rows = Set(String(cString: raw).split(separator: "\n").compactMap { Int($0) })
        totems_string_free(raw)
        if rows != ticked {
            ticked = rows
        }
    }

    private func readPlaylists() {
        guard let raw = totems_playlists(core) else { return }
        let lines = String(cString: raw).split(separator: "\n", omittingEmptySubsequences: false)
        totems_string_free(raw)
        let head = lines[0].split(separator: "\t", maxSplits: 1, omittingEmptySubsequences: false)
        playlistFolder = head.count > 1 ? String(head[1]) : ""
        playlists = lines.dropFirst().compactMap { line in
            let f = line.split(separator: "\t", maxSplits: 2, omittingEmptySubsequences: false)
            guard f.count == 3 else { return nil }
            return Playlist(name: String(f[0]), files: Int(f[1]) ?? 0, query: String(f[2]))
        }
    }

    /// Take in what the waveform thread has read so far, until it is done.
    private func readWave() {
        let now = CACurrentMediaTime()
        // A file that could not be read is asked for again once a second:
        // the engine tries it again when its time has come (a file still
        // being copied in), and "No preview" stayed for good.
        guard current != nil, waveColumns > 0, !waveDone || (strip.columns.failed && now - waveAsked >= 1) else { return }
        waveAsked = now
        var columns = [Float](repeating: 0, count: waveColumns * 2)
        var levels = [Float](repeating: 0, count: waveColumns)
        var w = TotemsWave()
        if waveFrom == 0 {
            waveFrom = now
        }
        // (Asking is also what has the file read, and its true length
        // told to the player: so in the background too.)
        totems_wave(core, &columns, &levels, UInt32(waveColumns), &w)
        let had = strip.columns
        // In the background the strip gets the columns once, when all are read.
        // (Read to its end, only if it is another picture than the strip has:
        // the same file is asked for again when it is played again.)
        if seen || w.done != 0, Int(w.filled) != had.filled || columns.count != had.wave.count || (w.failed != 0) != had.failed
            || (w.done != 0 && (columns != had.wave || levels != had.loud)) {
            strip.columns = WaveFeed.Columns(wave: columns, loud: levels, filled: Int(w.filled), failed: w.failed != 0)
        }
        waveDone = w.done != 0
        untold = waveDone && w.failed == 0 && w.duration == 0
        if waveDone {
            if waveFrom > 0, w.failed == 0 {
                // (Read before, it is there before the player knows the file.)
                let sound = w.duration > 0 ? "\(Int(w.duration.rounded())) s of sound" : "a file seen before"
                audioLog.note("wave: \(sound), read in \(Int(((CACurrentMediaTime() - waveFrom) * 1000).rounded())) ms")
            }
            waveFrom = 0
        }
        if w.duration > 0, abs(w.duration - length) > Self.sameLength {
            length = w.duration
        }
    }

    /// Latest wins: an answer to an older query is dropped. `again`: the
    /// same search once more, as the files or the playlists have changed
    /// (while files come in, several times a second): as many rows as the
    /// list has, or a list scrolled past its first 500 rows was cut back
    /// to them under the finger.
    func search(_ text: String, again: Bool = false) {
        if !again {
            (query, refused) = (text, false)
        }
        asked += 1
        // Asked again before the first answer: still the first time.
        let again = again && !unanswered
        unanswered = !again
        let (mine, core, most) = (asked, self.core, UInt32(again ? max(500, hits.count) : 500))
        searchQueue.async {
            let raw = totems_search(core, text, most)!
            let lines = String(cString: raw).utf8.split(separator: UInt8(ascii: "\n"), omittingEmptySubsequences: false).map(Substring.init)
            totems_string_free(raw)
            let head = lines[0].split(separator: "\t", omittingEmptySubsequences: false).map(String.init)
            let rows = lines.dropFirst().compactMap(Hit.init(line:))
            DispatchQueue.main.async {
                guard mine == self.asked else { return }
                (self.unanswered, self.sameList) = (false, again && CACurrentMediaTime() > self.followUntil)
                if head[0] == "ok", head.count >= 5 {
                    (self.hits, self.found) = (rows, Int(head[1]) ?? 0)
                    (self.seq, self.missing, self.lists) = (UInt32(head[3]) ?? 0, Int(head[4]) ?? 0, Array(head[5...]))
                    self.good = text
                    if text == self.query {
                        self.refused = false
                        // (What the engine says is wrong stays: it would only be said again.)
                        if self.message != self.coreSaid {
                            self.message = ""
                        }
                    }
                    self.readTicked()
                    // The selected file's row among them, now and not up to
                    // 33 ms later: one screen, not two.
                    self.tick()
                } else if text == self.query {
                    self.refused = true
                    // (With no file yet, "indexing…" is what there is to say.)
                    self.message = self.status.files == 0 ? "" : head.count > 1 ? head[1] : "Search failed"
                }
            }
        }
    }

    /// Read `count` more of the rows found (the list has been scrolled to its end).
    func loadMore(_ count: Int = 500) {
        guard hits.count < found, let raw = totems_rows(core, seq, UInt32(hits.count), UInt32(count)) else { return }
        hits += String(cString: raw).utf8.split(separator: UInt8(ascii: "\n")).map(Substring.init).compactMap(Hit.init(line:))
        totems_string_free(raw)
    }

    /// [Liam, 2026-12-26: with Totems open, a dictation keyboard could not
    /// keep the microphone.] Another app takes the phone's audio, or gives
    /// it back. Taken: a file that plays is paused where it is, as any
    /// player's is, and nothing here asks for the audio again. Given back
    /// with the system's word that playing should go on: it goes on.
    ///
    /// [Liam, 2026-12-26, a recording and the log of his phone: "Totems
    /// playback will completely stop if I'm turning dictation on and off
    /// ... When I click on the waveform after returning to Totems, it'll
    /// play a tiny click and then still won't restart"] The system's word
    /// does not always come: after 4 of his 9 dictations there was none,
    /// and the file stayed paused. So a held file also goes on when the
    /// other app has had a microphone and let it go, nothing else plays,
    /// and `heldWait` has passed without that word (`routeChanged`); when
    /// the app comes to the front with nothing else playing (`front`);
    /// and at a touch on the waveform, which had only moved the paused
    /// file (`seek`).
    ///
    /// `unplugged`: the interruption is the output going away (the
    /// headphones, a car; the system says so from iOS 17). The file is
    /// paused and stays so: it is not to go on from the loudspeaker.
    private func audioTaken(began: Bool, resume: Bool, unplugged: Bool) {
        if began {
            (taken, takenAt) = (true, CACurrentMediaTime())
            // A start that is under way is not to take the audio back.
            _ = nextTurn()
            micSeen = false
            // A look at whether the last one was over is this one's no more.
            heldLater?.cancel()
            heldLater = nil
            // A drag's seek still to come would take the audio back.
            scrubPending?.cancel()
            (scrubPending, scrubWanted) = (nil, nil)
            // (Not `tick`, which tends the output: on his phone that
            // started it again 18 ms into a dictation, before the pause.)
            var s = TotemsStatus()
            totems_poll(core, &s)
            if s.state == 1 {
                totems_toggle_pause(core)
                if unplugged {
                    audioLog.note("paused: the output went away")
                } else {
                    heldForOther = true
                    heldAway = !Self.onThePhone
                    audioLog.note("held: paused for the other app")
                    // A phone stops a silent app in the background within
                    // seconds: asked for the time to see the audio come back.
                    if heldTask == .invalid {
                        heldTask = UIApplication.shared.beginBackgroundTask(withName: "held") { [weak self] in self?.endHeldTask() }
                    }
                }
            }
            // At rest in the core too, which then opens no output again
            // while the audio is another app's (it would, if the route
            // went away meanwhile, and take the audio back).
            if totems_output_rest(core) == 0 {
                audioLog.note("rest: the output would NOT stop")
            }
        } else if resume, heldForOther {
            goOn("given back")
        } else if resume {
            // Nothing to go on with, but cpal makes the session active
            // again at this word, after this has run: let go again then.
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) { [weak self] in self?.letGoAgain() }
        }
        tick()
    }

    /// The phone started its audio afresh (rare: its media services had
    /// stopped). The session is then a new app's, without the category
    /// (the mute switch silences playback, and it stops in the
    /// background): the category is set again. The output of the old
    /// session is the core's to open again, as after any output that
    /// died (`Player::poll`, or the next play); it is not put to rest
    /// here, which would keep `poll` from it. (Not seen happen.)
    private func audioReset() {
        let session = AVAudioSession.sharedInstance()
        try? session.setCategory(.playback)
        // Ours before the reset: ours again, for the output the core opens.
        if !taken {
            try? session.setActive(true)
        }
        audioLog.note("reset: the category is set again", session: true)
    }

    private func letGoAgain() {
        guard taken, !heldForOther, status.state != 1 else { return }
        let mine = audioTurn.withLock { $0 }
        audioQueue.async { [self] in
            guard isTurn(mine) else { return }
            try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
            audioLog.note("let go again: given back with nothing to go on with", session: true)
        }
    }

    private func endHeldTask() {
        if heldTask != .invalid {
            UIApplication.shared.endBackgroundTask(heldTask)
            heldTask = .invalid
        }
    }

    /// The engine plays and the output is at rest: start it. That is the
    /// case if the output would not start when asked, or if the engine
    /// started a file by itself (the next one, when a finger lifts from the
    /// waveform after an interruption). Once a second, and not while
    /// another app records or plays.
    private func tend(_ s: TotemsStatus) {
        guard s.state == 1, taken, !heldForOther else { return }
        let now = CACurrentMediaTime()
        // An app that has just taken the audio has no microphone in the
        // route yet (0.3 s on his phone): it is not done.
        if now - tendedAt >= 1, now - takenAt >= 2, Self.otherIsDone {
            tendedAt = now
            startOutput()
        }
    }

    /// Let the audio go once nothing has played for a while. Not a file
    /// that is held for another app: that one is to go on.
    private func rest(_ s: TotemsStatus) {
        // Nor under a finger on the waveform: the file that ended there
        // is followed by the next when the finger lifts, from the engine.
        guard s.state != 1, s.loading == 0, !heldForOther, !holding, !scrubbing, scrubRise == nil else {
            quietSince = nil
            return
        }
        let now = CACurrentMediaTime()
        guard let since = quietSince else {
            quietSince = now
            return
        }
        guard !taken, now - since >= (inFront ? Self.restAfter : Self.restAfterBehind) else { return }
        // As after an interruption: taken again before the next thing played.
        taken = true
        let mine = nextTurn()
        audioQueue.async { [self] in
            // A sound has been asked for since: its start comes next, and
            // finds everything as it was.
            guard isTurn(mine) else { return }
            let from = CACurrentMediaTime()
            guard withEngine({ totems_output_rest(core) }) != 0 else {
                audioLog.note("rest: the output would NOT stop")
                DispatchQueue.main.async { [self] in
                    if isTurn(mine) {
                        (taken, quietSince) = (false, nil)
                    }
                }
                return
            }
            var said = ""
            do {
                // The others are told: one that this app interrupted may go on.
                try AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
            } catch {
                said = " (\(error.localizedDescription))"
            }
            audioLog.note("rest: nothing plays, the audio is let go,\(said) in \(Self.ms(from, CACurrentMediaTime())) ms", session: true)
        }
    }

    /// The sound comes out of the phone itself.
    private static var onThePhone: Bool {
        AVAudioSession.sharedInstance().currentRoute.outputs.allSatisfy { [.builtInSpeaker, .builtInReceiver].contains($0.portType) }
    }

    /// The other app has no microphone in use and nothing of another app's plays.
    private static var otherIsDone: Bool {
        let session = AVAudioSession.sharedInstance()
        return session.currentRoute.inputs.isEmpty && !session.isOtherAudioPlaying
    }

    /// The audio's route changed. While a file is held: a microphone in
    /// it is the other app's; once that has been and gone, the system has
    /// `heldWait` to say "go on" itself. (A route without a microphone
    /// before one was seen is not the end: his phone's log has one 0.14 s
    /// before the microphone came.)
    private func routeChanged() {
        guard heldForOther else { return }
        if !AVAudioSession.sharedInstance().currentRoute.inputs.isEmpty {
            micSeen = true
            heldLater?.cancel()
            heldLater = nil
            return
        }
        guard micSeen, heldLater == nil, Self.otherIsDone else { return }
        let later = DispatchWorkItem { [weak self] in
            guard let self else { return }
            self.heldLater = nil
            if self.heldForOther, Self.otherIsDone {
                self.goOn("not given back, the microphone is free")
            }
        }
        heldLater = later
        DispatchQueue.main.asyncAfter(deadline: .now() + Self.heldWait, execute: later)
    }

    /// The file that was paused for another app plays on. If the output
    /// will not start (the phone may refuse an app in the background), it
    /// stays held for the next occasion.
    ///
    /// Not aloud what was played through headphones that have gone away
    /// meanwhile: then it stays paused, as when they are pulled while it
    /// plays. (Looked at again 1 s later first: a headset that comes back
    /// from a call may be away for a moment.)
    private func goOn(_ why: String, looked: Bool = false) {
        // (Not taken by another while a file is held: a start of this one's
        // is under way already, and tells how it went.)
        guard heldForOther, taken else { return }
        heldLater?.cancel()
        heldLater = nil
        if heldAway, Self.onThePhone {
            if looked {
                dropHold()
                audioLog.note("\(why): stays paused, the headphones are gone")
                letGoAgain()
            } else {
                // (After a long call the time asked for at its start is up.)
                if heldTask == .invalid {
                    heldTask = UIApplication.shared.beginBackgroundTask(withName: "held") { [weak self] in self?.endHeldTask() }
                }
                let later = DispatchWorkItem { [weak self] in self?.goOn(why, looked: true) }
                heldLater = later
                DispatchQueue.main.asyncAfter(deadline: .now() + 1, execute: later)
            }
            return
        }
        // A second later another app may play again: still held then.
        if looked, !Self.otherIsDone {
            return
        }
        audioLog.note("\(why): going on")
        startOutput { [weak self] started in
            guard let self, started, self.heldForOther else { return }
            self.dropHold()
            self.playOn()
        }
    }

    /// A paused file plays.
    private func playOn() {
        tick()
        if status.state == 2 {
            totems_toggle_pause(core)
        }
        tick()
    }

    /// The file paused for another app is the user's again: it is not to
    /// go on by itself any more.
    private func dropHold() {
        heldForOther = false
        heldLater?.cancel()
        heldLater = nil
        endHeldTask()
    }

    /// After anything the user did that may have started a sound. If the
    /// engine now plays, the audio is taken (again, if another app has it
    /// or it was let go) and the output started, and a hold is over. If it
    /// does not (a row unticked, Next on the last row, a touch on a paused
    /// file), nothing is taken from anyone and a held file stays held.
    private func sounding() {
        var s = TotemsStatus()
        totems_poll(core, &s)
        let plays = s.state == 1
        if plays {
            dropHold()
            // The user's own: `tend` need not wait on the other app.
            takenAt = 0
        }
        // First what was touched shows, then the audio is asked for.
        tick()
        if plays {
            startOutput()
        }
    }

    /// Make the session active and start the output, if it is at rest or
    /// another app's: on `audioQueue`, and `then` is told on the main thread
    /// whether it runs. If it would not start `tend` asks again.
    private func startOutput(then: ((Bool) -> Void)? = nil) {
        // (Ours, or about to be.)
        guard taken else {
            then?(true)
            return
        }
        (taken, quietSince) = (false, nil)
        let mine = nextTurn()
        audioQueue.async { [self] in
            let session = AVAudioSession.sharedInstance()
            let from = CACurrentMediaTime()
            try? session.setActive(true)
            let active = CACurrentMediaTime()
            let started = isTurn(mine) && withEngine { totems_output_wake(core) } != 0
            let now = CACurrentMediaTime()
            // Another app took the audio meanwhile: it is that one's.
            let late = !isTurn(mine)
            if late {
                _ = withEngine { totems_output_rest(core) }
            }
            // Nor is it kept from others by an output that didn't start:
            // `rest` looks only at what `taken` says is ours.
            if late || !started {
                try? session.setActive(false, options: .notifyOthersOnDeactivation)
            }
            audioLog.note("wake: output \(late ? "put to rest, the audio was taken meanwhile," : started ? "started" : "NOT started") in \(Self.ms(from, now)) ms (the session \(Self.ms(from, active)), the output \(Self.ms(active, now)))", session: true)
            DispatchQueue.main.async { [self] in
                // (Not if it is another's turn by now: that one tells.)
                let mineStill = isTurn(mine)
                if mineStill {
                    taken = !started
                    if started {
                        // Its clock has run since the touch, the sound only now.
                        remote.again()
                    }
                }
                then?(mineStill && started)
            }
        }
    }

    /// A change of the session or the output is asked for, or another app
    /// has the audio: whatever is under way is no longer the latest.
    private func nextTurn() -> Int {
        audioTurn.withLock { turn in
            turn += 1
            return turn
        }
    }

    private func isTurn(_ turn: Int) -> Bool {
        audioTurn.withLock { $0 == turn }
    }

    /// The engine is asked for something that may take it tens of
    /// milliseconds, under its lock: the main thread does not look meanwhile.
    private func withEngine(_ ask: () -> Int32) -> Int32 {
        engineBusy.withLock { $0 += 1 }
        defer { engineBusy.withLock { $0 -= 1 } }
        return ask()
    }

    private static func ms(_ from: Double, _ to: Double) -> Int {
        Int(((to - from) * 1000).rounded())
    }

    func play(row: Int) {
        message = ""
        _ = totems_play(core, seq, UInt32(row))
        sounding()
    }

    /// Files are being ticked: a touch on a row ticks it, or unticks it.
    var ticking: Bool {
        status.selected > 0
    }

    /// A touch on row `row`: play it; while files are ticked, tick it instead.
    func touch(row: Int) {
        if ticking {
            tick(row: row)
        } else {
            play(row: row)
        }
    }

    /// Tick row `row` and play it, as the desktop's Ctrl+click does, or
    /// untick it. The first tick is a long press.
    func tick(row: Int) {
        message = ""
        _ = totems_select(core, seq, UInt32(row))
        sounding()
    }

    func clearTicks() {
        totems_select_clear(core)
        tick()
    }

    /// The row below the selected one (`forward` false: above); in a
    /// playlist view as Shuffle Playlist and Loop Playlist have it.
    func step(forward: Bool) {
        totems_step(core, forward ? 1 : 0)
        sounding()
    }

    /// Pause or go on; stopped or at the end, play the current file again.
    func togglePause() {
        totems_toggle_pause(core)
        sounding()
    }

    /// Go to `fraction` (0 to 1) of the current file. Stopped, it plays from there.
    func seek(fraction: Double) {
        guard current != nil else { return }
        guard length > 0 else {
            // The first start of a run opens the output, and the file's
            // length is known only then; its waveform is there before.
            if status.loading != 0 {
                early = fraction
            }
            return
        }
        totems_seek(core, min(max(fraction, 0), 1) * length)
        // Paused for another app, not by the user: the touch plays it.
        if heldForOther {
            totems_toggle_pause(core)
        }
        sounding()
    }

    /// A finger is on the waveform: the next file waits until it is lifted.
    func hold(_ on: Bool) {
        holding = on
        totems_hold(core, holding || adding ? 1 : 0)
        if !on {
            scrubEnded()
        }
    }

    /// + is open for the selected file: the next one waits, as under a
    /// finger, until it is closed. (A flag of its own: a finger lifted from
    /// the waveform doesn't end it, and unlike a finger it does not keep the
    /// audio from being let go, or a dictated name would start late.)
    func waitForAdd(_ on: Bool) {
        guard on != adding else { return }
        adding = on
        totems_hold(core, holding || adding ? 1 : 0)
        // The next file, if one has waited, may find the audio let go. Not
        // while another app listens: `tend` starts it after that.
        if !on, !holding, AVAudioSession.sharedInstance().currentRoute.inputs.isEmpty {
            sounding()
        }
    }

    /// [Liam, 2026-12-26: a finger drawn through the waveform "sounds like
    /// a garbled mess ... It should fade much more smoothly or we should
    /// dim the volume or something"] A seek for every point the finger
    /// crossed cut the sound into pieces a few milliseconds long. A drag
    /// now seeks at most once in `scrubEvery`, so each piece is long
    /// enough to be heard as the music it is, and plays `scrubDim` quieter
    /// until the finger lifts. The touch itself seeks at once, at full
    /// level, and so does the lift, to where the finger was.
    static let scrubEvery = 0.12
    static let scrubDim: Float = 12
    /// [Liam, 2026-12-26, having heard it: "Fade the track back in ...
    /// slightly slower ... a smoother and more gradual fade. Not much more
    /// but just a little bit more"] The level comes back over this long,
    /// evenly in dB. The core's own glide, which it was left to, has most
    /// of a step behind it in 0.09 s; each step here still goes through it.
    static let scrubBack = 0.25

    /// The finger is at `fraction` of the file; `first` as it comes down.
    func scrub(fraction: Double, first: Bool) {
        if first {
            scrubLast = CACurrentMediaTime()
            seek(fraction: fraction)
            return
        }
        if !scrubbing {
            scrubbing = true
            scrubRise?.invalidate()
            scrubRise = nil
            totems_set_volume_db(core, level - Self.scrubDim)
        }
        scrubWanted = fraction
        let wait = Self.scrubEvery - (CACurrentMediaTime() - scrubLast)
        if wait <= 0 {
            scrubSend()
        } else if scrubPending == nil {
            let later = DispatchWorkItem { [weak self] in self?.scrubSend() }
            scrubPending = later
            DispatchQueue.main.asyncAfter(deadline: .now() + wait, execute: later)
        }
    }

    private func scrubSend() {
        scrubPending?.cancel()
        scrubPending = nil
        guard let fraction = scrubWanted else { return }
        scrubWanted = nil
        scrubLast = CACurrentMediaTime()
        seek(fraction: fraction)
    }

    private func scrubEnded() {
        scrubSend()
        if scrubbing {
            scrubbing = false
            let began = CACurrentMediaTime()
            let rise = Timer(timeInterval: 1.0 / 60, repeats: true) { [weak self] timer in
                guard let self else { return timer.invalidate() }
                // The last step is the level itself: at full level the
                // engine leaves the samples as they are.
                let part = Float(min((CACurrentMediaTime() - began) / Self.scrubBack, 1))
                totems_set_volume_db(self.core, self.level - Self.scrubDim * (1 - part))
                if part >= 1 {
                    timer.invalidate()
                    self.scrubRise = nil
                }
            }
            RunLoop.main.add(rise, forMode: .common)
            scrubRise = rise
        }
    }

    /// Go to `seconds` in the current file (the lock screen's bar).
    func seek(seconds: Double) -> Bool {
        guard current != nil else { return false }
        totems_seek(core, max(seconds, 0))
        if heldForOther {
            totems_toggle_pause(core)
        }
        sounding()
        return true
    }

    /// A key of the lock screen's player. False if there is nothing to play.
    func press(_ key: RemoteKey) -> Bool {
        switch key {
        case .next: step(forward: true)
        case .previous: step(forward: false)
        case _ where current == nil: return false
        // Each does nothing where it has nothing to do. (iOS shows Play
        // or Pause by the rate it is told: seen on an iPhone 12 Pro, iOS
        // 27.3.1, when the engine's output still ran on at rest.)
        // A file held for another app is paused already, also if `status`,
        // which is as old as the last tick, doesn't say so yet.
        case .play: if status.state != 1 || heldForOther { togglePause() }
        case .pause: if status.state == 1, !heldForOther { togglePause() } else { dropHold() }
        case .toggle: togglePause()
        case .stop: stop()
        }
        tick()
        return true
    }

    func setVolume(db: Float) {
        level = db
        totems_set_volume_db(core, db)
    }

    func stop() {
        early = nil
        totems_stop(core)
        dropHold()
    }

    func toggle(_ option: PlayOption) {
        let on = !options.contains(option)
        if on {
            options.insert(option)
        } else {
            options.remove(option)
        }
        settings.set(on, forKey: option.key)
        totems_set_option(core, option.rawValue, on ? 1 : 0)
    }

    // Playlists. They act on the selected file, as the desktop's keys do.

    /// Add the ticked files (none ticked: the selected file; `all`: every
    /// result) to playlist `name`, made if new.
    @discardableResult
    func add(to name: String, all: Bool) -> Bool {
        defer { tick() }
        return totems_playlist_add(core, name, all ? 1 : 0) != 0
    }

    /// A sync has written playlists: read now, not at the look-out's next
    /// look. An edit before that was made to the old list, and saved over
    /// the new one.
    func playlistsWritten() {
        totems_playlists_reload(core)
    }

    /// In a playlist view: take the ticked files, or the selected one, out of it.
    func removeFromPlaylist() {
        totems_playlist_remove(core)
        tick()
    }

    func undoRemove() {
        followUntil = CACurrentMediaTime() + 1
        totems_playlist_undo(core)
        tick()
    }

    /// A playlist view: one that can be put in an order.
    var inPlaylist: Bool {
        !lists.isEmpty
    }

    /// A row can be dragged to another place: in a playlist view in the
    /// playlist's own order, while no file is ticked.
    var movable: Bool {
        inPlaylist && !byName && !ticking
    }

    func togglePath() {
        showPath.toggle()
        settings.set(showPath, forKey: "showPath")
    }

    /// A playlist view by name, or in the playlist's own order.
    func order(byName: Bool) {
        guard byName != self.byName else { return }
        self.byName = byName
        settings.set(byName, forKey: "playlistByName")
        totems_playlist_order(core, byName ? 1 : 0)
        // (With a refused search typed, the last good one: `tick`.)
        if refused, let good {
            followUntil = CACurrentMediaTime() + 1
            search(good, again: true)
        } else {
            search(query)
        }
    }

    /// In a playlist view: take row `row` out and put it where row `to` is.
    /// The list shows it at once: the search that follows is answered some
    /// frames later, and until then the rows stood in the old order again
    /// (seen on a phone as a flicker at every drop).
    @discardableResult
    func move(row: Int, to: Int) -> Bool {
        message = ""
        let done = totems_playlist_move_to(core, seq, UInt32(row), UInt32(to)) != 0
        if done, row < hits.count, to < hits.count {
            // Each place in the playlist has the row that now stands there.
            var rows = hits
            rows.insert(rows.remove(at: row), at: to)
            for i in min(row, to)...max(row, to) {
                rows[i].place = hits[i].place
            }
            hits = rows
        }
        tick()
        return done
    }

    /// In a playlist view: move the selected file one row up or down.
    func moveInPlaylist(up: Bool) {
        followUntil = CACurrentMediaTime() + 1
        totems_playlist_move(core, up ? 1 : 0)
        tick()
    }

    /// The app is in front, or no longer: only in front does the engine look
    /// for files and playlists that were copied in.
    func front(_ on: Bool, seen: Bool) {
        totems_front(core, on ? 1 : 0)
        inFront = on
        late.run(seen)
        if seen, !self.seen {
            self.seen = true
            tick()
            if panel == .artwork, artwork == nil {
                readArtwork()
            }
        }
        self.seen = seen
        // Back in front with a file still held: the other app is done.
        if on, heldForOther, Self.otherIsDone {
            goOn("in front again, the microphone is free")
        }
        // (Also while iOS moves the app in or out: it froze at that.)
        frames.run(seen && panel == .spectrum)
    }

    // The section above the waveform.

    /// Tick one and the other is unticked; tick it again and it is gone.
    func show(_ kind: PanelKind) {
        panel = panel == kind ? nil : kind
        settings.set(panel?.rawValue, forKey: "panel")
        feed.frame = nil
        analyse()
        readArtwork()
    }

    /// The analyser runs as its tick says. (Not from the main thread: at the
    /// first one its tables are worked out, 30 ms on his phone.)
    private func analyse() {
        let on = panel == .spectrum
        searchQueue.async { [self] in
            _ = withEngine {
                totems_spectrum_on(core, on ? 1 : 0)
                return 1
            }
            DispatchQueue.main.async { [self] in
                frames.run(seen && panel == .spectrum)
            }
        }
    }

    /// One frame of the analyser, from totems-core. When it says the next
    /// one would look the same, no more are asked for (`tick` starts them
    /// again): idle costs nothing, as on the desktop.
    private func frame() {
        guard engineBusy.withLock({ $0 }) == 0 else { return }
        var callouts = [TotemsCallout](repeating: TotemsCallout(), count: 3)
        var count: UInt32 = 0
        let apart = UInt32(SpectrumPlot.apart(width: feed.size.width, height: feed.size.height))
        let moving = totems_spectrum(core, CACurrentMediaTime(), apart, &curves, &callouts, &count)
        guard moving >= 0 else { return frames.run(false) }
        let n = SpectrumFrame.bands
        func curve(_ i: Int) -> [CGFloat] { curves[i * n..<(i + 1) * n].map { CGFloat($0) } }
        let (live, held) = (curve(0), curve(1))
        // Nothing to show: the line along the foot. Not while the peaks'
        // line still falls (after a stop it was gone with the curve, up to
        // 45 % of the way up; on the desktop it falls all the way).
        let next: SpectrumFrame? = (live.max() ?? 0) <= 0 && (held.max() ?? 0) <= 0 ? nil : SpectrumFrame(
            live: live, held: held, traces: [curve(2), curve(3)],
            callouts: callouts.prefix(Int(count)).map { c in
                let note = withUnsafeBytes(of: c.note) { String(decoding: $0.prefix { $0 != 0 }, as: UTF8.self) }
                let hz = c.hz < 999.5 ? String(format: "%.0f Hz", c.hz) : String(format: "%.1fk Hz", c.hz / 1000)
                return SpectrumFrame.Callout(band: Int(c.band), x: CGFloat(c.x), row: CGFloat(c.row), hz: hz, note: note)
            })
        if next != nil || feed.frame != nil {
            feed.frame = next
        }
        if moving == 0 {
            frames.run(false)
        }
    }
}

import AVFoundation
import UIKit

/// What the phone's audio session told the app, and when: a line each in
/// tmp/totems-audio.txt. For a fault that shows only beside another app (a
/// dictation keyboard that records while a file plays, a call), which the
/// simulator cannot show. Ports are written by kind, never by name.
final class AudioLog {
    private let queue = DispatchQueue(label: "audio-log")
    private var handle: FileHandle?
    private var tokens: [NSObjectProtocol] = []
    private let clock: DateFormatter = {
        let f = DateFormatter()
        f.dateFormat = "HH:mm:ss.SSS"
        return f
    }()

    init(file: URL) {
        let manager = FileManager.default
        // Never a big file: past 256 KB it starts again.
        if let size = (try? manager.attributesOfItem(atPath: file.path))?[.size] as? Int, size > 256 * 1024 {
            try? manager.removeItem(at: file)
        }
        if !manager.fileExists(atPath: file.path) {
            manager.createFile(atPath: file.path, contents: nil)
        }
        handle = try? FileHandle(forWritingTo: file)
        _ = try? handle?.seekToEnd()
        let centre = NotificationCenter.default
        func on(_ name: Notification.Name, _ say: @escaping (Notification) -> String) {
            tokens.append(centre.addObserver(forName: name, object: nil, queue: nil) { [weak self] n in
                self?.note(say(n), session: true)
            })
        }
        on(AVAudioSession.interruptionNotification) { n in
            let kind = (n.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt).flatMap(AVAudioSession.InterruptionType.init)
            let options = n.userInfo?[AVAudioSessionInterruptionOptionKey] as? UInt ?? 0
            let reason = n.userInfo?[AVAudioSessionInterruptionReasonKey] as? UInt
            return "interruption \(kind == .began ? "began" : "ended") options=\(options) reason=\(reason.map(String.init) ?? "-")"
        }
        on(AVAudioSession.routeChangeNotification) { n in
            let reason = n.userInfo?[AVAudioSessionRouteChangeReasonKey] as? UInt ?? 0
            let names: [UInt: String] = [0: "unknown", 1: "newDeviceAvailable", 2: "oldDeviceUnavailable", 3: "categoryChange",
                                         4: "override", 6: "wakeFromSleep", 7: "noSuitableRoute", 8: "routeConfigurationChange"]
            let before = (n.userInfo?[AVAudioSessionRouteChangePreviousRouteKey] as? AVAudioSessionRouteDescription).map(Self.route) ?? "-"
            return "route \(names[reason] ?? String(reason)) before=\(before)"
        }
        on(AVAudioSession.silenceSecondaryAudioHintNotification) { n in
            "silenceHint \(n.userInfo?[AVAudioSessionSilenceSecondaryAudioHintTypeKey] as? UInt ?? 0)"
        }
        on(AVAudioSession.mediaServicesWereLostNotification) { _ in "mediaServicesLost" }
        on(AVAudioSession.mediaServicesWereResetNotification) { _ in "mediaServicesReset" }
        on(UIApplication.didEnterBackgroundNotification) { _ in "app background" }
        on(UIApplication.willEnterForegroundNotification) { _ in "app foreground" }
        note("launch", session: true)
    }

    deinit {
        tokens.forEach(NotificationCenter.default.removeObserver)
    }

    /// `session`: the session as it stands, after the text. Read on the
    /// log's own thread (each word of it is asked of another process), so
    /// a moment after the line's time.
    func note(_ text: String, session: Bool = false) {
        let now = Date()
        queue.async { [self] in
            let line = clock.string(from: now) + "  " + text + (session ? "  |  " + Self.session() : "") + "\n"
            // (Not `write(_:)`: it stops the app when it can't write, and
            // on a phone that is full that was at every start.)
            try? handle?.write(contentsOf: Data(line.utf8))
        }
    }

    private static func route(_ r: AVAudioSessionRouteDescription) -> String {
        "in[" + r.inputs.map(\.portType.rawValue).joined(separator: ",") + "] out[" + r.outputs.map(\.portType.rawValue).joined(separator: ",") + "]"
    }

    /// The session as it stands.
    static func session() -> String {
        let s = AVAudioSession.sharedInstance()
        return "\(s.category.rawValue) options=\(s.categoryOptions.rawValue) rate=\(Int(s.sampleRate)) buffer=\(String(format: "%.4f", s.ioBufferDuration)) \(route(s.currentRoute)) otherAudio=\(s.isOtherAudioPlaying) silenceHint=\(s.secondaryAudioShouldBeSilencedHint)"
    }
}

/// [Liam, 2026-12-26: the app "when entering and exiting, is also pretty
/// laggy"] A line in the log for each time the main thread kept the screen
/// waiting more than three frames in the first seconds after the app came
/// onto it: what only a phone can show. (Not longer than that: a display
/// link wakes the app 60 times a second for as long as it runs.)
final class LateFrames {
    var report: ((String) -> Void)?
    private var link: CADisplayLink?
    private var last = 0.0
    private var since = 0.0

    func run(_ on: Bool) {
        if on, link == nil {
            let link = CADisplayLink(target: self, selector: #selector(step))
            link.add(to: .main, forMode: .common)
            // From now: the wait for the first frame is the coming on itself.
            since = CACurrentMediaTime()
            (self.link, last) = (link, since)
        } else if !on {
            link?.invalidate()
            link = nil
        }
    }

    @objc private func step() {
        let now = CACurrentMediaTime()
        if now - last > 0.05 {
            report?(String(format: "late: the screen waited %.0f ms, %.1f s after the app came on", (now - last) * 1000, last - since))
        }
        last = now
        // (After the report: a wait longer than that is told too.)
        if now - since >= 4 {
            run(false)
        }
    }
}

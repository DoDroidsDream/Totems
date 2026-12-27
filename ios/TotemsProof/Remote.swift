import Foundation
import MediaPlayer

/// The keys the system shows for the app that plays: the lock screen's
/// player, Control Centre, headphones, a car. They are the transport's.
enum RemoteKey {
    case play, pause, toggle, next, previous, stop
}

/// [Liam, 2026-12-26] Play, pause, next and previous without unlocking the
/// phone. iOS draws the keys and decides which: its lock screen has no Stop
/// (headphones and cars may send one, and it is answered).
final class Remote {
    private struct Shown: Equatable {
        var title: String
        var by: String
        var playing: Bool
        var length: Double
    }

    private var shown: Shown?
    private var position = 0.0
    private var at = Date()

    func start(_ engine: Engine) {
        let centre = MPRemoteCommandCenter.shared()
        func on(_ command: MPRemoteCommand, _ key: RemoteKey) {
            command.isEnabled = true
            command.addTarget { [weak engine] _ in
                Self.onMain { engine?.press(key) ?? false } ? .success : .noActionableNowPlayingItem
            }
        }
        on(centre.playCommand, .play)
        on(centre.pauseCommand, .pause)
        on(centre.togglePlayPauseCommand, .toggle)
        on(centre.nextTrackCommand, .next)
        on(centre.previousTrackCommand, .previous)
        on(centre.stopCommand, .stop)
        // The bar under the name: a drag along it seeks.
        centre.changePlaybackPositionCommand.isEnabled = true
        centre.changePlaybackPositionCommand.addTarget { [weak engine] event in
            guard let to = (event as? MPChangePlaybackPositionCommandEvent)?.positionTime else { return .commandFailed }
            return Self.onMain { engine?.seek(seconds: to) ?? false } ? .success : .noActionableNowPlayingItem
        }
        // Next and Previous are files, not 15 seconds.
        for command in [centre.skipForwardCommand, centre.skipBackwardCommand, centre.seekForwardCommand, centre.seekBackwardCommand] {
            command.isEnabled = false
        }
    }

    private static func onMain(_ work: () -> Bool) -> Bool {
        Thread.isMainThread ? work() : DispatchQueue.main.sync(execute: work)
    }

    /// The position is told once more at the next `show`.
    func again() {
        at = .distantPast
    }

    /// What plays, for the system to show. Called on every poll: the system
    /// is told only when something it can't work out itself has changed (it
    /// moves the bar on by the clock).
    func show(title: String?, by: String, playing: Bool, position: Double, length: Double) {
        guard let title else {
            if shown != nil {
                shown = nil
                MPNowPlayingInfoCenter.default().nowPlayingInfo = nil
            }
            return
        }
        let now = Shown(title: title, by: by, playing: playing, length: length)
        if now == shown, abs(position - (self.position + (playing ? Date().timeIntervalSince(at) : 0))) < 1 {
            return
        }
        (shown, self.position, at) = (now, position, Date())
        var info: [String: Any] = [
            MPMediaItemPropertyTitle: title,
            MPNowPlayingInfoPropertyElapsedPlaybackTime: position,
            MPNowPlayingInfoPropertyPlaybackRate: playing ? 1.0 : 0.0,
            MPNowPlayingInfoPropertyDefaultPlaybackRate: 1.0,
        ]
        if !by.isEmpty {
            info[MPMediaItemPropertyArtist] = by
        }
        if length > 0 {
            info[MPMediaItemPropertyPlaybackDuration] = length
        }
        MPNowPlayingInfoCenter.default().nowPlayingInfo = info
    }
}

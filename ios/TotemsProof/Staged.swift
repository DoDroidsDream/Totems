#if DEBUG
import AVFoundation
import Combine

/// For the UI tests: another app takes the phone's audio, as a dictation or
/// a call does, which no simulator shows. With TOTEMS_TEST_TAKE=N the
/// system's own word for it goes round the app N ms after the first sound
/// is asked for, and 2 s later the word that playing may go on.
enum Staged {
    private static var waiting: AnyCancellable?

    static func takeTheAudio(from engine: Engine) {
        guard let after = ProcessInfo.processInfo.environment["TOTEMS_TEST_TAKE"].flatMap(Double.init) else { return }
        waiting = engine.$status.first { $0.state == 1 }.sink { _ in
            post(.began, in: after / 1000)
            post(.ended, in: after / 1000 + 2)
        }
    }

    private static func post(_ type: AVAudioSession.InterruptionType, in seconds: Double) {
        DispatchQueue.main.asyncAfter(deadline: .now() + seconds) {
            var info: [AnyHashable: Any] = [AVAudioSessionInterruptionTypeKey: type.rawValue]
            if type == .ended {
                info[AVAudioSessionInterruptionOptionKey] = AVAudioSession.InterruptionOptions.shouldResume.rawValue
            }
            NotificationCenter.default.post(name: AVAudioSession.interruptionNotification, object: AVAudioSession.sharedInstance(), userInfo: info)
        }
    }
}
#endif

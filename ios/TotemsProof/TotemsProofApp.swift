import SwiftUI

@main
struct TotemsProofApp: App {
    var body: some Scene {
        WindowGroup {
            ContentView(root: Self.place.root, settings: Self.place.settings, suite: Self.place.suite)
        }
    }

    /// The folder to index and where the Playback ticks are kept: Documents
    /// (the Files app shows it) and the app's own settings. The UI test asks
    /// for a place of its own (TOTEMS_TEST_ROOT; with TOTEMS_TEST_RESET,
    /// emptied first), so it finds the four demo sounds and nothing ticked,
    /// and leaves the user's files, playlists and settings alone.
    private static let place: (root: URL, settings: UserDefaults, suite: String?) = {
        let env = ProcessInfo.processInfo.environment
        guard let name = env["TOTEMS_TEST_ROOT"], !name.isEmpty, let settings = UserDefaults(suiteName: name) else {
            return (FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0], .standard, nil)
        }
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(name).appendingPathComponent("Documents")
        if env["TOTEMS_TEST_RESET"] != nil {
            try? FileManager.default.removeItem(at: dir)
            try? FileManager.default.removeItem(at: dir.deletingLastPathComponent().appendingPathComponent("sync-kept.txt"))
            settings.removePersistentDomain(forName: name)
        }
        return (dir, settings, name)
    }()
}

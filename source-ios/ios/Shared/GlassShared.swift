import ActivityKit
import AppIntents
import SwiftUI

// What the app and its widgets share. Widgets and Live Activities run outside the app,
// in a process of their own that can't read what's playing: the app writes it down for
// them (`CarSnapshot`, in the folder of the app group), sends each lyric line to the
// Live Activity (`LyricsActivity`), and does what their buttons ask (`CarCommand`).

// MARK: colors

/// The colors of the moment: the album's when album colors are on, else the theme's.
/// In theme.toml's syntax (#RRGGBB or #RRGGBBAA).
struct CarTint: Codable, Hashable {
    var base = "#0F1115"
    var wash = ["#232A3A", "#1B2130", "#10131A"]
    var text = "#E9E4DC"
    var current = "#FFFFFF"
    var accent = "#4F83A3"
}

// MARK: the Live Activity

struct LyricsActivity: ActivityAttributes {
    struct ContentState: Codable, Hashable {
        var title = ""
        var artist = ""
        /// The line being sung and the one after it (empty: none to show).
        var line = ""
        var next = ""
        var playing = false
        /// When the song would have started to be where it is now.
        var start = Date.now
        var seconds: Double = 0
        /// Where it's paused.
        var at: Double = 0
        var tint = CarTint()
        /// The cover, very small: all of this has to fit in 4 KB.
        var art: Data?
    }
}

// MARK: what widgets show

struct CarSnapshot: Codable, Equatable {
    struct Song: Codable, Hashable {
        var uri = ""
        var title = ""
        var by = ""
        /// The cover's file in the widgets' folder.
        var art: String?
    }
    struct List: Codable, Hashable {
        var uri = ""
        var title = ""
        var art: String?
        var liked = false
    }
    struct Line: Codable, Hashable {
        /// When it's sung, in seconds into the song.
        var at: Double
        var text: String
    }

    var song: Song?
    var playing = false
    var start = Date.now
    var seconds: Double = 0
    var at: Double = 0
    var saved = false
    var context = ""
    var lines: [Line] = []
    /// Why there are no lines to follow ("instrumental"…).
    var note = ""
    var next: [Song] = []
    var lists: [List] = []
    var tint = CarTint()
}

/// The folder both can open. An app group's name belongs to whoever signs the app, and
/// the tools that install Glass rename it (AltStore and others add the team to it), so
/// the name is looked up where they leave it rather than assumed.
enum CarStore {
    static let folder: URL? = {
        let fm = FileManager.default
        for id in candidates {
            guard let url = fm.containerURL(forSecurityApplicationGroupIdentifier: id)?.appendingPathComponent("Widgets", isDirectory: true) else { continue }
            if (try? fm.createDirectory(at: url, withIntermediateDirectories: true)) != nil { return url }
        }
        return nil
    }()

    private static var candidates: [String] {
        var ids = Bundle.main.object(forInfoDictionaryKey: "ALTAppGroups") as? [String] ?? []
        ids += signed
        var bundle = Bundle.main.bundleIdentifier ?? "app.glass.ios"
        if Bundle.main.bundlePath.hasSuffix(".appex"), let dot = bundle.lastIndex(of: ".") { bundle = String(bundle[..<dot]) }
        return ids + ["group.\(bundle)", "group.app.glass.ios"]
    }

    /// The groups in the provisioning profile the app was installed with.
    private static var signed: [String] {
        guard let url = Bundle.main.url(forResource: "embedded", withExtension: "mobileprovision"),
              let data = try? Data(contentsOf: url),
              let from = data.range(of: Data("<plist".utf8)), let to = data.range(of: Data("</plist>".utf8), in: from.lowerBound..<data.endIndex),
              let plist = try? PropertyListSerialization.propertyList(from: data[from.lowerBound..<to.upperBound], format: nil) as? [String: Any],
              let rights = plist["Entitlements"] as? [String: Any]
        else { return [] }
        return rights["com.apple.security.application-groups"] as? [String] ?? []
    }

    private static var file: URL? { folder?.appendingPathComponent("now.json") }

    static func read() -> CarSnapshot? {
        guard let file, let data = try? Data(contentsOf: file) else { return nil }
        return try? JSONDecoder().decode(CarSnapshot.self, from: data)
    }

    static func write(_ s: CarSnapshot) {
        guard let file, let data = try? JSONEncoder().encode(s) else { return }
        // Read with the phone locked in a pocket.
        try? data.write(to: file, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
    }

    static func art(_ name: String?) -> UIImage? {
        guard let name, let folder else { return nil }
        return UIImage(contentsOfFile: folder.appendingPathComponent(name).path)
    }
}

// MARK: what their buttons do

enum CarCommand {
    case playPause, next, previous, like
    case list(String)
    case song(String)
}

/// Where the app takes the buttons' commands. An `AudioPlaybackIntent` is run by the app
/// (in the background if need be), never by the widget.
@MainActor
enum CarCommands {
    static var run: ((CarCommand) async -> Void)?
}

struct PlayPauseIntent: AudioPlaybackIntent, LiveActivityIntent {
    static let title: LocalizedStringResource = "Play or pause"
    func perform() async throws -> some IntentResult {
        await CarCommands.run?(.playPause)
        return .result()
    }
}

struct NextSongIntent: AudioPlaybackIntent {
    static let title: LocalizedStringResource = "Next song"
    func perform() async throws -> some IntentResult {
        await CarCommands.run?(.next)
        return .result()
    }
}

struct PreviousSongIntent: AudioPlaybackIntent {
    static let title: LocalizedStringResource = "Previous song"
    func perform() async throws -> some IntentResult {
        await CarCommands.run?(.previous)
        return .result()
    }
}

struct LikeSongIntent: AudioPlaybackIntent {
    static let title: LocalizedStringResource = "Like this song"
    func perform() async throws -> some IntentResult {
        await CarCommands.run?(.like)
        return .result()
    }
}

struct PlayListIntent: AudioPlaybackIntent, LiveActivityIntent {
    static let title: LocalizedStringResource = "Play a playlist"
    static let isDiscoverable = false
    @Parameter(title: "Playlist") var uri: String
    init() {}
    init(uri: String) { self.uri = uri }
    func perform() async throws -> some IntentResult {
        await CarCommands.run?(.list(uri))
        return .result()
    }
}

struct PlayQueuedIntent: AudioPlaybackIntent {
    static let title: LocalizedStringResource = "Play a song from the queue"
    static let isDiscoverable = false
    @Parameter(title: "Song") var uri: String
    init() {}
    init(uri: String) { self.uri = uri }
    func perform() async throws -> some IntentResult {
        await CarCommands.run?(.song(uri))
        return .result()
    }
}

// MARK: colors from text

extension CarTint {
    /// `#RRGGBB` or `#RRGGBBAA` as red, green, blue and opacity (0 to 1).
    static func rgba(_ css: String) -> (r: Double, g: Double, b: Double, a: Double)? {
        var s = css.trimmingCharacters(in: .whitespaces)
        if s.hasPrefix("#") { s.removeFirst() }
        if s.count == 3 { s = s.map { "\($0)\($0)" }.joined() }
        guard s.count == 6 || s.count == 8, let v = UInt64(s, radix: 16) else { return nil }
        let full = s.count == 8 ? v : v << 8 | 0xFF
        return (Double(full >> 24 & 0xFF) / 255, Double(full >> 16 & 0xFF) / 255, Double(full >> 8 & 0xFF) / 255, Double(full & 0xFF) / 255)
    }
}

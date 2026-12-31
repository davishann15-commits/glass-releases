import ActivityKit
import AVFoundation
import SwiftUI
import WidgetKit

/// Glass in a car on an ordinary iPhone (no jailbreak, iOS 17 and later).
///
/// An app gets an icon and screens of its own in CarPlay only with an entitlement Apple
/// hands out, which a free account can't have (`CarPlayScene` is for installs that do).
/// Three things in the car need none, and this keeps them up to date from what's playing:
///   - the Now Playing screen: its picture becomes the lyrics, line by line (`CarCard`);
///   - the Live Activity with the line being sung, on the car's Dashboard (iOS 26), the
///     Lock Screen and the Dynamic Island;
///   - the widgets beside the Dashboard (iOS 26): player, lyrics, up next, playlists.
/// It follows the core's events rather than views: views stand still while the phone is
/// locked, which is how it is in a car.
@MainActor
final class CarDisplays {
    private let store: Store
    private let audio: SystemAudio
    private let card = CarCard()
    /// The phone is connected to CarPlay.
    private(set) var inCar = false

    private var cover: UIImage?
    private var coverURL = ""
    private var nextLine: Task<Void, Never>?
    private var countsLyrics = false
    private var lastCard: (LyricMoment, String, CarTint)?

    private var activity: Activity<LyricsActivity>?
    private var sent: LyricsActivity.ContentState?
    private var ending: Task<Void, Never>?
    /// Swiped away: it stays away until Glass is opened again or the car reconnects.
    private var dismissed = false
    /// One of its buttons brought the app up, which may start a Live Activity.
    private var asked = false

    /// The widgets that are on a Home Screen or in the car.
    private var widgets: Set<String> = []
    private var written: CarSnapshot?
    private var writing: Task<Void, Never>?
    private var writeAgain = false
    private var queueFor = ""

    init(store: Store, audio: SystemAudio) {
        self.store = store
        self.audio = audio
        store.onEvent = { [weak self] in self?.update() }
        NotificationCenter.default.addObserver(forName: AVAudioSession.routeChangeNotification, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.checkCar() }
        }
        CarCommands.run = { [weak self] c in await self?.run(c) }
        // Left over from a run that iOS ended.
        Task { for a in Activity<LyricsActivity>.activities { await a.end(nil, dismissalPolicy: .immediate) } }
        checkCar()
        findWidgets()
    }

    /// Glass came to the front, or left it.
    func phase(active: Bool) {
        if active { dismissed = false }
        findWidgets()
        update()
    }

    /// A setting of these changed.
    func settingsChanged() {
        dismissed = false
        lastCard = nil
        update()
    }

    private func checkCar() {
        var car = AVAudioSession.sharedInstance().currentRoute.outputs.contains { $0.portType == .carAudio }
        #if DEBUG
        if ProcessInfo.processInfo.arguments.contains("-car") { car = true }
        #endif
        guard car != inCar else { return }
        inCar = car
        dismissed = false
        audio.inCar = car
        update()
    }

    private func findWidgets() {
        WidgetCenter.shared.getCurrentConfigurations { [weak self] r in
            let kinds = Set(((try? r.get()) ?? []).map(\.kind))
            Task { @MainActor in
                guard let self, self.widgets != kinds else { return }
                self.widgets = kinds
                self.update()
            }
        }
    }

    // MARK: following the song

    /// The song, when it plays on this phone: the car plays what the phone does.
    private var song: (PlaybackModel, NowItem)? {
        guard let p = store.playback, p.here || store.demo, let item = p.item else { return nil }
        return (p, item)
    }

    private var wantsCard: Bool { inCar && CarOptions.card }
    private var wantsActivity: Bool {
        switch CarOptions.activity {
        case .off: false
        case .car: inCar
        case .always: true
        }
    }

    func update() {
        let song = self.song
        let needs = song != nil && (wantsCard || wantsActivity || inCar || widgets.contains(CarWidget.lyrics))
        if needs != countsLyrics {
            countsLyrics = needs
            store.showsLyrics(needs)
        }
        nextLine?.cancel()
        nextLine = nil
        guard let (p, item) = song else {
            audio.card = nil
            lastCard = nil
            endActivity()
            write()
            return
        }
        if inCar, item.uri.hasPrefix("spotify:") { store.wantSaved(item.uri) }
        loadCover(item)
        lookAtQueue(item)
        let (lines, note) = lyrics(item, p)
        let pos = Double(store.position()) / 1000
        // A hair early: the picture takes a moment to reach the car.
        let i = lines.lastIndex { $0.at <= pos + 0.15 }
        var m = LyricMoment(note: note)
        if !lines.isEmpty {
            m.line = i.map { lines[$0].text } ?? ""
            m.before = i.map { $0 > 0 ? [lines[$0 - 1].text] : [] } ?? []
            m.after = lines[((i ?? -1) + 1)...].prefix(4).map(\.text).filter { !$0.isEmpty }
        }
        show(m, item)
        follow(m, item, p)
        write()
        if p.isPlaying, (wantsCard || activity != nil), let next = lines.dropFirst((i ?? -1) + 1).first {
            let wait = max(next.at - pos - 0.12, 0.05)
            nextLine = Task { [weak self] in
                try? await Task.sleep(for: .seconds(wait))
                if !Task.isCancelled { self?.update() }
            }
        }
    }

    /// The lyrics' lines with the times they're sung at (your timing fixes included), or why not.
    private func lyrics(_ item: NowItem, _ p: PlaybackModel) -> ([CarSnapshot.Line], String) {
        guard let m = store.lyrics, m.key == item.uri || p.localFile else { return ([], "") }
        switch m.state {
        case .found where m.timing != .plain:
            let translated = m.translationMode == .only ? m.translation?.lines : nil
            let offset = m.globalOffsetMs + m.songOffsetMs
            return (m.lines.enumerated().map { i, l in
                var t = l.text
                if let translated, i < translated.count, !translated[i].isEmpty { t = translated[i] }
                return CarSnapshot.Line(at: Double(max(Int64(l.startMs) - offset, 0)) / 1000, text: t)
            }, "")
        case .instrumental: return ([], "instrumental")
        default: return ([], "")
        }
    }

    private func loadCover(_ item: NowItem) {
        let url = item.image ?? ""
        guard url != coverURL else { return }
        coverURL = url
        cover = nil
        guard !url.isEmpty else { return }
        Task {
            guard let image = await ImageCache.shared.load(url, px: 600), coverURL == url else { return }
            cover = image
            update()
        }
    }

    private var tint: CarTint {
        var t = CarTint()
        if let th = store.theme {
            t.base = th.background
            t.text = th.foreground
            t.accent = th.accent
            t.current = th.foreground
        }
        if let a = Look.shared.album {
            t.base = a.washBase
            t.wash = Array(a.wash.prefix(3))
            t.accent = a.accent
            t.current = a.lyricsCurrent
        }
        return t
    }

    // MARK: the Now Playing screen

    private func show(_ m: LyricMoment, _ item: NowItem) {
        // Without lyrics the cover is the better picture.
        guard wantsCard, !(m.line.isEmpty && m.after.isEmpty) else {
            audio.card = nil
            lastCard = nil
            return
        }
        let key = "\(item.uri)|\(cover != nil)"
        let tint = self.tint
        if let l = lastCard, l.0 == m, l.1 == key, l.2 == tint { return }
        lastCard = (m, key, tint)
        let style = Look.shared.lyrics
        audio.card = card.draw(m, title: item.title, artist: by(item), cover: cover, coverKey: coverURL, tint: tint, bold: style.bold, align: style.align)
    }

    private func by(_ item: NowItem) -> String {
        item.kind == .episode ? (item.show?.name ?? "") : item.artists.map(\.name).joined(separator: ", ")
    }

    // MARK: the Live Activity

    private func follow(_ m: LyricMoment, _ item: NowItem, _ p: PlaybackModel) {
        guard wantsActivity, !dismissed else { return endActivity() }
        let pos = Double(store.position()) / 1000
        var s = LyricsActivity.ContentState()
        // Short: all of it, with the cover, has to stay under 4 KB.
        s.title = String(item.title.prefix(80))
        s.artist = String(by(item).prefix(80))
        s.line = String((m.line.isEmpty ? m.note : m.line).prefix(140))
        s.next = String((m.after.first ?? "").prefix(140))
        s.playing = p.isPlaying
        s.seconds = Double(item.durationMs) / 1000
        s.at = p.isPlaying ? 0 : pos
        s.start = steady(Date.now.addingTimeInterval(-pos), sent?.start)
        s.tint = tint
        s.art = tiny()
        if p.isPlaying { ending?.cancel(); ending = nil }
        if let activity {
            guard s != sent else { return }
            sent = s
            let content = ActivityContent(state: s, staleDate: p.isPlaying ? s.start.addingTimeInterval(s.seconds + 30) : nil)
            Task { await activity.update(content) }
            // Paused and forgotten: it leaves after a while.
            if !p.isPlaying, ending == nil {
                ending = Task { [weak self] in
                    try? await Task.sleep(for: .seconds(600))
                    if !Task.isCancelled { self?.endActivity() }
                }
            }
        } else if p.isPlaying, asked || UIApplication.shared.applicationState == .active, ActivityAuthorizationInfo().areActivitiesEnabled {
            // iOS lets an app start one only while it's in front, or acting on a button.
            do {
                let a = try Activity.request(attributes: LyricsActivity(), content: ActivityContent(state: s, staleDate: nil))
                activity = a
                sent = s
                watch(a)
                update()
            } catch {
                NSLog("Glass: no Live Activity: \(error)")
            }
        }
    }

    private func watch(_ a: Activity<LyricsActivity>) {
        Task { [weak self] in
            for await state in a.activityStateUpdates where state == .dismissed || state == .ended {
                guard let self, self.activity?.id == a.id else { return }
                self.activity = nil
                self.sent = nil
                if state == .dismissed { self.dismissed = true }
                return
            }
        }
    }

    private func endActivity() {
        ending?.cancel()
        ending = nil
        guard let a = activity else { return }
        activity = nil
        sent = nil
        Task { await a.end(nil, dismissalPolicy: .immediate) }
    }

    /// The same start as before when it's only the clocks' jitter that differs.
    private func steady(_ start: Date, _ before: Date?) -> Date {
        guard let before, abs(before.timeIntervalSince(start)) < 0.4 else { return start }
        return before
    }

    private var tinyArt: (String, Data?) = ("", nil)
    private func tiny() -> Data? {
        guard let cover else { return nil }
        if tinyArt.0 == coverURL { return tinyArt.1 }
        var data: Data?
        for (side, q) in [(84.0, 0.5), (64.0, 0.4), (48.0, 0.3)] {
            let f = UIGraphicsImageRendererFormat()
            f.scale = 1
            f.opaque = true
            let small = UIGraphicsImageRenderer(size: CGSize(width: side, height: side), format: f).image { _ in cover.draw(in: CGRect(x: 0, y: 0, width: side, height: side)) }
            data = small.jpegData(compressionQuality: q)
            if let d = data, d.count <= 1900 { break }
            data = nil
        }
        tinyArt = (coverURL, data)
        return data
    }

    // MARK: the widgets

    /// What's up next is asked for once per song (only a widget needs it here).
    private func lookAtQueue(_ item: NowItem) {
        guard inCar || widgets.contains(CarWidget.queue), queueFor != item.uri else { return }
        queueFor = item.uri
        store.glimpseQueue()
    }

    private func write() {
        guard CarStore.folder != nil, inCar || !widgets.isEmpty else { return }
        writeAgain = true
        guard writing == nil else { return }
        writing = Task { [weak self] in
            // Changes come in bunches (a new song: playback, queue, colors, lyrics).
            while let self, self.writeAgain {
                try? await Task.sleep(for: .milliseconds(350))
                self.writeAgain = false
                await self.writeNow()
            }
            self?.writing = nil
        }
    }

    private func writeNow() async {
        var s = CarSnapshot()
        s.tint = tint
        if let (p, item) = song {
            let pos = Double(store.position()) / 1000
            s.song = .init(uri: item.uri, title: item.title, by: by(item), art: await file(item.image, px: 384))
            s.playing = p.isPlaying
            s.seconds = Double(item.durationMs) / 1000
            s.at = p.isPlaying ? 0 : pos
            s.start = p.isPlaying ? steady(Date.now.addingTimeInterval(-pos), written?.start) : .distantPast
            s.saved = store.isSaved(item.uri)
            s.context = p.contextUri
            (s.lines, s.note) = lyrics(item, p)
        }
        for r in (store.queue?.next ?? []).prefix(6) where !r.uri.isEmpty {
            s.next.append(.init(uri: r.uri, title: r.title, by: r.artists.map(\.name).joined(separator: ", "), art: await file(r.image, px: 96)))
        }
        for l in store.carLists.prefix(8) {
            s.lists.append(.init(uri: l.uri, title: l.title, art: l.kind == .likedSongs ? nil : await file(l.image, px: 192), liked: l.kind == .likedSongs))
        }
        // The library and queue take a moment to load after Glass starts: what the
        // widgets showed stays until then.
        if let written = written ?? CarStore.read() {
            if store.library == nil { s.lists = written.lists }
            if store.queue == nil { s.next = written.next }
        }
        guard s != written else { return }
        written = s
        CarStore.write(s)
        sweep(s)
        WidgetCenter.shared.reloadAllTimelines()
    }

    /// The image at `url` as a file in the widgets' folder (its name).
    private func file(_ url: String?, px: CGFloat) async -> String? {
        guard let url, !url.isEmpty, let folder = CarStore.folder else { return nil }
        // The same name every time for the same picture (Swift's own hash changes each run).
        let name = String(format: "%016llx-%d.jpg", url.utf8.reduce(0xcbf2_9ce4_8422_2325 as UInt64) { ($0 ^ UInt64($1)) &* 0x100_0000_01b3 }, Int(px))
        let to = folder.appendingPathComponent(name)
        if FileManager.default.fileExists(atPath: to.path) { return name }
        guard let image = await ImageCache.shared.load(url, px: px), let data = image.jpegData(compressionQuality: 0.82) else { return nil }
        try? data.write(to: to, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
        return name
    }

    private func sweep(_ s: CarSnapshot) {
        guard let folder = CarStore.folder else { return }
        let used = Set(([s.song?.art] + s.next.map(\.art) + s.lists.map(\.art)).compactMap { $0 })
        for f in (try? FileManager.default.contentsOfDirectory(atPath: folder.path)) ?? [] where f.hasSuffix(".jpg") && !used.contains(f) {
            try? FileManager.default.removeItem(at: folder.appendingPathComponent(f))
        }
    }

    // MARK: their buttons

    private func run(_ c: CarCommand) async {
        asked = true
        dismissed = false
        defer { asked = false }
        let core = store.core
        let was = (store.playback?.item?.uri, store.isPlaying)
        var starts = true
        switch c {
        case .playPause:
            starts = !store.isPlaying
            if store.playback?.item == nil { core.play() } else { core.togglePlay() }
        case .next: core.next()
        case .previous: core.previous()
        case .like:
            starts = false
            if let uri = store.playback?.item?.uri, uri.hasPrefix("spotify:") { store.toggleSaved(uri) }
        case let .list(uri): store.start(list: uri)
        case let .song(uri): store.playQueued(uri)
        }
        // iOS lets Glass run until this returns, so it waits for the music (which, when
        // Glass wasn't running, comes after signing in and connecting).
        for _ in 0..<(starts ? 60 : 6) {
            try? await Task.sleep(for: .milliseconds(200))
            if (store.playback?.item?.uri, store.isPlaying) != was, !starts || store.isPlaying { break }
        }
        update()
        await writeNow()
    }
}

/// The widgets' names (also in GlassWidgets).
enum CarWidget {
    static let lyrics = "lyrics", queue = "queue"
}

extension Store {
    /// The lists to offer in the car: Liked Songs, pinned and recent playlists and albums.
    var carLists: [LibItem] {
        (library?.items ?? []).filter { [.likedSongs, .playlist, .album].contains($0.kind) }
            .sorted { rank($0) < rank($1) }
    }

    private func rank(_ l: LibItem) -> (Int, UInt32, UInt32) { (l.kind == .likedSongs ? 0 : 1, l.pin ?? .max, l.recentRank) }

    /// Plays a list; what's already on carries on instead of starting over.
    func start(list uri: String) {
        if !isPlayingContext(uri) {
            core.playContext(context: uri, track: nil)
        } else if !isPlaying {
            core.togglePlay()
        }
    }

    /// Plays a song that's up next, and what follows it after.
    func playQueued(_ uri: String) {
        guard let q = queue, let i = q.next.firstIndex(where: { $0.uri == uri }) else { return core.playUris(uris: [uri], index: 0) }
        if q.local {
            core.playLocal(paths: q.next[i...].compactMap(\.path), start: 0)
        } else {
            core.playUris(uris: q.next[i...].map(\.uri), index: 0)
        }
    }
}

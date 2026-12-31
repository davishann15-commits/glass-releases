import SwiftUI
import Observation

/// The app's one store. Every screen reads from it; it changes only by applying
/// the core's events (on the main actor). Commands go to `core`; the core owns
/// the real state (playback, library, caches) and sends back what changed.
@Observable
@MainActor
final class Store {
    /// The app's store, for what the system makes itself and SwiftUI can't hand it to
    /// (the CarPlay scene).
    private(set) static weak var shared: Store?

    let core: GlassCore
    let demo: Bool

    var account = AccountModel(phase: .signedOut, error: nil, userId: "", displayName: "", email: "", country: "", product: "", image: nil, demo: false)
    var playback: PlaybackModel?
    var queue: QueueModel?
    var devices: DevicesModel?
    var library: LibraryModel?
    /// Pages on screen, by route key.
    var pages: [String: PageModel] = [:]
    /// Saved / liked / followed, by URI (missing: not known yet).
    var saved: [String: Bool] = [:]
    var toast: Toast?
    var lyrics: LyricsModel?
    /// The seek bar while it's dragged, and for a moment after it's let go (until the
    /// player has reported the new position): the lyrics follow it.
    var scrub: Scrub?
    var theme: ThemeModel?
    var settings: SettingsModel?
    var local: LocalModel?
    var saves: SavesModel?
    var share: ShareModel?
    /// The system's side of each playback change (audio session, lock screen, volume).
    @ObservationIgnored var onPlayback: ((PlaybackModel) -> Void)?
    /// After every event from the core, for what follows along outside the app's views
    /// (the car, the widgets and the Live Activity).
    @ObservationIgnored var onEvent: (() -> Void)?
    /// Another device's Local Files, while its page is open.
    var deviceLibrary: DeviceLibraryModel?
    /// Add to Apple Music: the pairing file, a run's progress, its result.
    var appleMusic: AppleMusicModel?
    /// Local Files songs picked for Add to Apple Music (nil: not picking).
    var appleMusicPicks: Set<String>?
    var assistant: AssistantModel?
    /// The assistant's sheet (iPhone) or column (iPad).
    var assistantOpen = false
    /// The command bar (desktop ⌘K), as a sheet.
    var commandOpen = false
    /// The ChatGPT sign-in page to show in the web sign-in sheet.
    var assistantSignIn: SignInRequest?
    /// The tag editor's last save (the editor closes, or shows the error).
    var tagsResult: TagsResult?
    var config: ConfigModel?
    var status: StatusModel?

    // Navigation: one stack per tab, so each keeps its place.
    var tab: Tab = .library
    var paths: [Tab: [Route]] = [:]
    var nowPlayingOpen = false
    /// The theme panel (desktop ⌘T): theme.toml's [theme], [lyrics] and [visualizer].
    var themePanel = false
    var nowPlayingView: NowPlayingPane = .lyrics
    /// How this iPhone Duo is held. Nil on everything else, and while the assistant's column
    /// takes half of the screen.
    var posture: Posture?
    /// `coverOnly` where there's no posture to remember it for.
    var coverOnlyHere = false
    /// Now Playing's pieces are being dragged and resized (iPhone Duo).
    var arranging = false
    /// The pieces on Now Playing, where it's an arrangement of them (`Board`).
    var pieces: Set<NowPiece>?
    /// A modal sheet the app shows (dialogs ported from the desktop's modals).
    var sheet: SheetKind?
    /// "Add local files…" is choosing files for this.
    var addFilesTarget: FileTarget?
    var confirm: Confirm?
    /// Spotify doesn't let this account play inside Glass itself: say so (see
    /// `CoreEvent.playsElsewhere`).
    var elsewhere: PlaysElsewhere?
    /// When Glass last opened the Spotify app for a song.
    @ObservationIgnored var spotifyOpened: Date?
    /// Sign-in requested by the core: SignInSession presents it.
    var signInRequest: SignInRequest?

    // Library screen state (kept across navigation, as the desktop keeps it).
    var libTab: Int = 0
    var libChip: LibChip = .playlists
    var libQuery = ""
    var expandedFolders: Set<String> = []

    /// The discography chips' choice (artist page and Discography, as the desktop keeps it).
    var discoFilter = 0

    // Search screen state.
    var searchText = ""
    var searchFilter: SearchFilter = .all

    // Settings screen state.
    var settingsQuery = ""

    /// The window Glass is in and its pixels per point, kept by `RootView`.
    @ObservationIgnored var window: CGRect = .zero
    @ObservationIgnored var windowScale: CGFloat = 3
    private var subscriptions: [String: Int] = [:]
    private var pendingSaved: Set<String> = []
    private var savedFlush: Task<Void, Never>?

    init(demo: Bool) {
        self.demo = demo
        let fm = FileManager.default
        let support = fm.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0].appendingPathComponent("Glass")
        let caches = fm.urls(for: .cachesDirectory, in: .userDomainMask)[0].appendingPathComponent("Glass")
        let docs = fm.urls(for: .documentDirectory, in: .userDomainMask)[0]
        let config = CoreConfig(dataDir: support.path, cacheDir: caches.path, documentsDir: docs.path, demo: demo, deviceName: UIDevice.current.model == "iPad" ? "Glass iPad" : "Glass iPhone", language: Locale.preferredLanguages.first ?? "en", reduceMotion: UIAccessibility.isReduceMotionEnabled, pickedFolders: demo ? PickedFolders.openForDemo() : PickedFolders.open())
        let listener = Listener()
        core = GlassCore(config: config, listener: listener, keychain: demo ? nil : KeychainStore(), translator: AppleTranslator.onThisSystem)
        listener.store = self
        Store.shared = self
    }

    // MARK: lyrics on screen

    /// Whether Glass is in front on the phone, and on the car's screen.
    @ObservationIgnored private var phoneInFront = true
    @ObservationIgnored private var carInFront = false

    /// Glass came to the front, or left it, on the phone or in the car. The core
    /// counts as in front while it's showing on either: locked in a pocket with the
    /// lyrics on the car's screen is in front.
    func inFront(phone: Bool? = nil, car: Bool? = nil) {
        if let phone { phoneInFront = phone }
        if let car { carInFront = car }
        core.setForeground(foreground: phoneInFront || carInFront)
    }

    /// How many places show lyrics now (the lyrics pane, the car's screen).
    @ObservationIgnored private var lyricsShown = 0

    /// A place that shows lyrics came on screen, or left. The core looks lyrics up
    /// only while there is one.
    func showsLyrics(_ on: Bool) {
        lyricsShown = max(lyricsShown + (on ? 1 : -1), 0)
        core.lyricsVisible(visible: lyricsShown > 0)
    }

    // MARK: what's up next

    /// The panels on screen, as the core needs to know them (it asks Spotify for the
    /// queue and the devices only while they show).
    @ObservationIgnored private var panels = (queue: false, devices: false, nowPlaying: false)
    @ObservationIgnored private var glimpse: Task<Void, Never>?

    func shows(queue: Bool, devices: Bool, nowPlaying: Bool) {
        panels = (queue, devices, nowPlaying)
        tellPanels()
    }

    /// Asks for the queue once, without its panel (a widget or the car shows it).
    func glimpseQueue() {
        glimpse?.cancel()
        glimpse = Task { @MainActor in
            // After a song change Spotify's answer is behind for a moment.
            try? await Task.sleep(for: .seconds(1.5))
            guard !Task.isCancelled else { return }
            core.setPanels(queue: true, devices: panels.devices, nowPlaying: panels.nowPlaying)
            try? await Task.sleep(for: .seconds(4))
            guard !Task.isCancelled else { return }
            glimpse = nil
            tellPanels()
        }
    }

    private func tellPanels() {
        core.setPanels(queue: panels.queue, devices: panels.devices, nowPlaying: panels.nowPlaying)
    }

    // MARK: events

    func apply(_ e: CoreEvent) {
        defer { onEvent?() }
        switch e {
        case let .account(account):
            self.account = account
        case let .playback(playback):
            if playback.item?.uri != self.playback?.item?.uri { prefetchCovers(playback.item) }
            // The song that waited for a device to play on found one: the notice that
            // offered to open Spotify has nothing left to ask.
            if elsewhere?.device == nil, playback.isPlaying, self.playback?.isPlaying == false { elsewhere = nil }
            self.playback = playback
            // Here, not in a view: views don't update while Glass is in the background,
            // and the lock screen, audio session and volume must follow every change.
            onPlayback?(playback)
        case let .queue(queue):
            self.queue = queue
            // The next songs' covers, at Now Playing's and the player bar's sizes.
            for (i, url) in queue.prefetch.enumerated() {
                ImageCache.shared.prefetch(url, px: i % 2 == 0 ? nowPlayingArtPx : barArtPx)
            }
        case let .devices(devices):
            self.devices = devices
        case let .library(library):
            self.library = library
        case let .page(key, page):
            pages[key] = page
        case let .saved(changes):
            for c in changes { saved[c.uri] = c.saved }
        case let .toast(text):
            show(toast: text)
        case let .navigate(route):
            nowPlayingOpen = false
            push(route)
        case let .left(route):
            for t in Tab.allCases {
                paths[t]?.removeAll { $0 == route }
            }
        case .showNowPlaying:
            nowPlayingOpen = true
        case let .playsElsewhere(device, first):
            // Once someone knows why, Play goes straight to Spotify. (Not right after it was
            // opened: whoever came back before the song started would be sent there again.)
            if device == nil, !first, UIApplication.shared.applicationState == .active, spotifyOpened.map({ Date.now.timeIntervalSince($0) > 60 }) ?? true {
                openSpotify()
            } else {
                elsewhere = PlaysElsewhere(device: device)
            }
        case let .lyrics(lyrics):
            self.lyrics = lyrics
        case let .share(share):
            self.share = share
        case let .deviceLibrary(library):
            deviceLibrary = library
        case let .appleMusic(appleMusic):
            self.appleMusic = appleMusic
        case let .assistant(assistant):
            self.assistant = assistant
        case let .openAssistantSignIn(request):
            assistantSignIn = request
        case let .saves(saves):
            self.saves = saves
        case let .local(local):
            self.local = local
        case let .tagsSaved(path, error):
            tagsResult = TagsResult(path: path, error: error)
        case let .settings(settings, config, status):
            self.settings = settings
            self.config = config
            self.status = status
        case let .albumColors(colors):
            if Look.shared.album != colors {
                withAnimation(Look.shared.colorAnimation) { Look.shared.album = colors }
            }
        case let .theme(theme):
            self.theme = theme
            Look.shared.apply(theme)
        case let .openSignIn(request):
            signInRequest = request
        case .signedOut:
            pages = [:]
            saved = [:]
            playback = nil
            queue = nil
            devices = nil
            library = nil
            paths = [:]
        }
    }

    func show(toast text: String) {
        let t = Toast(text: text)
        toast = t
        // Long enough to read: 3 s, more for a longer one (up to 7 s).
        let secs = min(7, max(3, Double(text.count) / 14))
        Task { @MainActor in
            try? await Task.sleep(for: .seconds(secs))
            if toast?.id == t.id { toast = nil }
        }
    }

    // MARK: navigation

    func push(_ r: Route) {
        switch r {
        case .library: tab = .library; paths[.library] = []
        case .home: tab = .home; paths[.home] = []
        case .localFiles: tab = .local; paths[.local] = []
        case .settings: tab = .settings; paths[.settings] = []
        case let .search(query, filter) where (paths[tab] ?? []).isEmpty && tab == .search:
            searchText = query
            searchFilter = filter
        default:
            paths[tab, default: []].append(r)
        }
    }

    func path(_ t: Tab) -> Binding<[Route]> {
        Binding(get: { self.paths[t] ?? [] }, set: { self.paths[t] = $0 })
    }

    // MARK: pages

    /// A page view appeared: the core builds it now and rebuilds it as its data changes.
    /// Counted, so two views of one page (a split view) share a subscription.
    func subscribe(_ r: Route) {
        let k = routeKey(route: r)
        subscriptions[k, default: 0] += 1
        if subscriptions[k] == 1 { core.subscribe(route: r) }
    }

    func unsubscribe(_ r: Route) {
        let k = routeKey(route: r)
        subscriptions[k, default: 1] -= 1
        if subscriptions[k] == 0 {
            subscriptions[k] = nil
            core.unsubscribe(route: r)
        }
    }

    func page(_ r: Route) -> PageModel? { pages[routeKey(route: r)] }

    /// A row with a heart (or a Save/Follow button) came on screen: ask once, in batches.
    func wantSaved(_ uri: String) {
        guard !uri.isEmpty, saved[uri] == nil, !pendingSaved.contains(uri) else { return }
        pendingSaved.insert(uri)
        savedFlush?.cancel()
        savedFlush = Task { @MainActor in
            try? await Task.sleep(for: .milliseconds(120))
            guard !Task.isCancelled else { return }
            let uris = Array(pendingSaved)
            pendingSaved.removeAll()
            core.checkSaved(uris: uris)
        }
    }

    func isSaved(_ uri: String) -> Bool { saved[uri] ?? false }

    func toggleSaved(_ uri: String) {
        core.save(uris: [uri], save: !isSaved(uri))
    }

    // MARK: settings

    /// Edits settings.json through the core (the whole model goes back, changed).
    func editSettings(_ change: (inout SettingsModel) -> Void) {
        guard var s = settings else { return }
        change(&s)
        settings = s
        core.setSettings(settings: s)
    }

    // MARK: playback helpers

    var isPlaying: Bool { playback?.isPlaying ?? false }

    struct Scrub: Equatable {
        var ms: UInt64
        var since: Date
        /// Still held: the position stays where the finger is.
        var held: Bool
    }

    /// Where the seek bar says the song is, while it's being dragged (or was just let go).
    func scrubPosition(at date: Date = .now) -> UInt64? {
        guard let s = scrub else { return nil }
        if s.held || !isPlaying { return s.ms }
        return s.ms + UInt64(max(date.timeIntervalSince(s.since), 0) * 1000)
    }

    /// The position now (the core sends a position and when it was taken).
    func position(at date: Date = .now) -> UInt64 {
        guard let p = playback else { return 0 }
        var pos = p.positionMs
        if p.isPlaying, p.positionAt > 0 {
            let now = UInt64(date.timeIntervalSince1970 * 1000)
            pos += now > p.positionAt ? now - p.positionAt : 0
        }
        if let d = p.item?.durationMs, d > 0 { pos = min(pos, d) }
        return pos
    }

    func isCurrent(_ uri: String) -> Bool { !uri.isEmpty && playback?.item?.uri == uri }

    func isPlayingContext(_ uri: String) -> Bool { !uri.isEmpty && playback?.contextUri == uri }

    /// Play/pause a context: toggles when it's the one playing (desktop action row).
    func playContext(_ uri: String) {
        if isPlayingContext(uri) { core.togglePlay() } else { core.playContext(context: uri, track: nil) }
    }

    /// Play a row from a list: in its context when there is one, else the list's songs from it.
    func play(rows: [Row], index: Int, context: String) {
        guard index < rows.count else { return }
        let r = rows[index]
        if isCurrent(r.uri) { core.togglePlay(); return }
        if r.kind == .localLink || r.kind == .localFile {
            guard let path = r.path, r.playable else { return }
            if r.kind == .localFile {
                let paths = rows.compactMap { $0.kind == .localFile ? $0.path : nil }
                core.playLocal(paths: paths, start: UInt32(paths.firstIndex(of: path) ?? 0))
            } else {
                // A local file detected inside a Spotify playlist plays with the local player.
                core.playLocal(paths: [path], start: 0)
            }
            return
        }
        if !context.isEmpty {
            core.playContext(context: context, track: r.uri)
        } else {
            let playable = rows.filter { $0.playable && !$0.uri.isEmpty }
            core.playUris(uris: playable.map(\.uri), index: UInt32(playable.firstIndex { $0.uri == r.uri } ?? 0))
        }
    }

    // MARK: listener

    final class Listener: CoreListener, @unchecked Sendable {
        weak var store: Store?
        func onEvent(event: CoreEvent) {
            Task { @MainActor [weak self] in self?.store?.apply(event) }
        }
    }
}

enum Tab: String, CaseIterable, Hashable {
    case home, library, search, local, settings
    var title: String {
        switch self {
        case .home: "home"
        case .library: "library"
        case .search: "search"
        case .local: "local"
        case .settings: "settings"
        }
    }
    var icon: String {
        switch self {
        case .home: "house"
        case .library: "square.stack"
        case .search: "magnifyingglass"
        case .local: "externaldrive"
        case .settings: "gearshape"
        }
    }
}

enum LibChip: String, CaseIterable, Hashable {
    case playlists, albums, artists, shows, audiobooks, downloaded
}

enum NowPlayingPane: String, CaseIterable, Hashable {
    case lyrics, queue, playlist, devices
}

struct TagsResult: Equatable {
    let path: String
    let error: String?
}

struct Toast: Equatable {
    let id = UUID()
    let text: String
}

/// A question before something that can't be undone (desktop `Modal::Confirm`).
/// Spotify gives this account no keys for Glass's own player, so its songs play on
/// another of its devices with Glass as the remote. `device`: the one it's playing
/// on; nil when none is around and the Spotify app has to be opened first.
struct PlaysElsewhere: Identifiable {
    let id = UUID()
    let device: String?

    var message: String {
        let why = "Spotify has stopped letting some accounts play in players like the one built into Glass, and this account is one of them."
        if let device {
            return "\(why)\n\nYour music now plays on \(device), with Glass as its remote. Lyrics, the queue and everything else work as before."
        }
        return "\(why)\n\nGlass can still run the show: open Spotify on this iPhone, come back, and your song starts there with Glass as its remote. Or pick another device in Devices."
    }
}

extension Store {
    /// Brings up the Spotify app, so there's a device for the waiting song to play on.
    func openSpotify() {
        guard let url = URL(string: "spotify:") else { return }
        spotifyOpened = .now
        core.openingSpotify()
        UIApplication.shared.open(url) { [weak self] opened in
            guard !opened else { return }
            // (The song goes on waiting, for the device that gets picked.)
            Task { @MainActor in
                self?.show(toast: "Spotify isn't on this iPhone. Pick another device in Devices.")
            }
        }
    }
}

struct Confirm: Identifiable {
    let id = UUID()
    let title: String
    let body: String
    let button: String
    let run: () -> Void
}

enum SheetKind: Identifiable {
    case editPlaylist(id: String, name: String, description: String, isPublic: Bool, collaborative: Bool, image: String?)
    case newFolder(add: String?)
    case renameFolder(id: String, name: String)
    case newPlaylist(uris: [String])
    case addToPlaylist(uris: [String])
    case moveToFolder(playlist: String)
    case about
    case shortcuts
    /// Add to Apple Music for these songs (none: the setup), into `playlist` if named.
    case appleMusic(paths: [String], playlist: String?)

    var id: String {
        switch self {
        case let .editPlaylist(id, _, _, _, _, _): "edit:\(id)"
        case let .newFolder(add): "folder:\(add ?? "")"
        case let .renameFolder(id, _): "rename:\(id)"
        case let .newPlaylist(uris): "new:\(uris.count)"
        case let .addToPlaylist(uris): "add:\(uris.joined())"
        case let .moveToFolder(p): "move:\(p)"
        case .about: "about"
        case .shortcuts: "shortcuts"
        case let .appleMusic(paths, playlist): "applemusic:\(paths.count):\(playlist ?? "")"
        }
    }
}

extension Store {
    /// Where files dropped now would go (desktop `file_target`): the playlist on
    /// screen when you can add to it, otherwise Local Files.
    var dropTarget: FileTarget {
        switch (paths[tab] ?? []).last {
        case let .playlist(id)?:
            if let h = page(.playlist(id: id))?.header, h.canAdd { return .spotify(id: id, name: h.title) }
            return .localFiles
        case let .localPlaylist(id)?:
            if let p = local?.playlists.first(where: { $0.id == id }) { return .local(id: id, name: p.name) }
            return .localFiles
        default:
            return .localFiles
        }
    }
}

extension Store {
    /// The page on top of the current tab (the assistant's context note names it).
    var topRoute: Route? {
        (paths[tab] ?? []).last ?? {
            switch tab {
            case .library: .library
            case .home: .home
            case .search: nil
            case .local: .localFiles
            case .settings: .settings
            }
        }()
    }
}

extension Store {
    /// Now Playing's large cover and the player bar's, in pixels in the window as it is now
    /// (it changes size: a Duo unfolds, an iPad's window is dragged).
    var nowPlayingArtPx: CGFloat { min(max(window.width - 40, 320), 460) * windowScale }
    var barArtPx: CGFloat { 56 * windowScale }

    /// The playing song's covers, fetched as soon as it's known (before Now Playing opens).
    func prefetchCovers(_ item: NowItem?) {
        ImageCache.shared.prefetch(item?.imageSmall, px: barArtPx)
        ImageCache.shared.prefetch(item?.image, px: nowPlayingArtPx)
    }
}

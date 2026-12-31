import SwiftUI
import AVFoundation

@main
struct GlassApp: App {
    @State private var store: Store
    @State private var audio: SystemAudio
    @State private var car: CarDisplays
    @Environment(\.scenePhase) private var phase

    init() {
        // `-demo` (or GLASS_DEMO=1): the desktop's sample data, no account, no network.
        let args = ProcessInfo.processInfo
        let demo = args.arguments.contains("-demo") || args.environment["GLASS_DEMO"] != nil
        let store = Store(demo: demo)
        _store = State(initialValue: store)
        let audio = SystemAudio(store: store)
        _audio = State(initialValue: audio)
        let car = CarDisplays(store: store, audio: audio)
        _car = State(initialValue: car)
        SystemVolume.shared.start(store: store)
        if !demo { NetworkWatch.shared.start(store: store) }
        store.onPlayback = { [weak store] p in
            TrackNotifier.shared.update(p, enabled: store?.settings?.trackNotifications ?? false)
            audio.update(playingHere: p.here && p.isPlaying)
            audio.keepAwake(waiting: p.waitingToSound)
            audio.publish(p)
            SystemVolume.shared.follow(p)
        }
        Fixture.apply(to: store)
        #if DEBUG
        // `-probeSpotify <credentials.json>`: the read-only feasibility check (core probe.rs).
        let a = ProcessInfo.processInfo.arguments
        if let i = a.firstIndex(of: "-probeSpotify"), a.indices.contains(i + 1) {
            let path = a[i + 1]
            let engine = a.contains("-probeEngine")
            let core = store.core
            let play = a.contains("-probePlay")
            if play { try? AVAudioSession.sharedInstance().setCategory(.playback); try? AVAudioSession.sharedInstance().setActive(true) }
            Task.detached {
                let r = await core.debugProbeSpotify(credentialsPath: path, withEngine: engine, play: play)
                let out = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0].appendingPathComponent("probe.txt")
                try? r.write(to: out, atomically: true, encoding: .utf8)
                NSLog("PROBE done:\n%@", r)
            }
        }
        if let i = a.firstIndex(of: "-assistantMock"), i + 1 < a.count {
            store.core.debugAssistantMock(base: a[i + 1])
        }
        if a.contains("-probeTranslate") {
            if #available(iOS 26.0, *) { Task.detached { await TranslateProbe.run() } }
        }
        if a.contains("-probeHashes") {
            let core = store.core
            Task.detached { _ = await core.debugProbeHashes() }
        }
        if a.contains("-probeBonjour") {
            let core = store.core
            Task.detached { _ = await core.debugProbeBonjour(secs: 25) }
        }
        if a.contains("-probeSave") {
            let core = store.core
            let mp3 = a.contains("-mp3")
            Task.detached { _ = await core.debugProbeSave(mp3: mp3) }
        }
        #endif
    }

    var body: some Scene {
        WindowGroup {
            root
                .followsStrip()
                .environment(store)
                .preferredColorScheme(.dark)
                .onChange(of: phase) { _, p in
                    store.inFront(phone: p == .active)
                    if p != .inactive { car.phase(active: p == .active) }
                }
                .onReceive(NotificationCenter.default.publisher(for: CarOptions.changed)) { _ in
                    car.settingsChanged()
                }
                .onAppear {
                    store.core.setAccessibility(reduceMotion: UIAccessibility.isReduceMotionEnabled)
                    // Songs in picked folders that are only in iCloud (opened before the core started).
                    if !store.demo { CloudSongs.shared.fetch(PickedFolders.sources, store: store) }
                }
                .onReceive(NotificationCenter.default.publisher(for: UIAccessibility.reduceMotionStatusDidChangeNotification)) { _ in
                    store.core.setAccessibility(reduceMotion: UIAccessibility.isReduceMotionEnabled)
                }
        }
    }
}

extension GlassApp {
    /// The app, or (debug builds) what the car shows, on the phone's own screen:
    /// `-carScreen` the drawn screen, `-carCard` the Now Playing picture.
    @ViewBuilder fileprivate var root: some View {
        #if DEBUG
        if CarPreview.requested {
            CarPreview()
        } else if ProcessInfo.processInfo.arguments.contains("-carCard") {
            // The picture on the car's Now Playing screen, as it changes (with `-car`).
            TimelineView(.periodic(from: .now, by: 0.2)) { _ in
                if let card = audio.card {
                    Image(uiImage: card).resizable().scaledToFit()
                        .accessibilityLabel("car card")
                        .accessibilityValue("\(ObjectIdentifier(card).hashValue)")
                } else {
                    Color.black
                }
            }
        } else {
            RootView()
        }
        #else
        RootView()
        #endif
    }
}

/// Launch fixtures for checking layouts (like the desktop's GLASS_ROUTE, GLASS_RIGHT
/// and GLASS_NP_VIEW): `-route playlist|artist|album|home|search|liked|local|settings|nowplaying`,
/// `-pane lyrics|queue|playlist|devices`, `-coverOnly`, `-playsElsewhere [device]` and,
/// on an iPhone Duo, `-arrange`.
enum Fixture {
    @MainActor static func apply(to store: Store) {
        let a = ProcessInfo.processInfo.arguments
        func value(_ flag: String) -> String? { a.firstIndex(of: flag).flatMap { a.indices.contains($0 + 1) ? a[$0 + 1] : nil } }
        if let pane = value("-pane"), let p = NowPlayingPane(rawValue: pane) { store.nowPlayingView = p }
        if a.contains("-coverOnly") || a.contains("-arrange") {
            Task { @MainActor in
                try? await Task.sleep(for: .seconds(1))
                if a.contains("-coverOnly") { store.coverOnly = true }
                store.arranging = a.contains("-arrange") && store.posture != nil
            }
        }
        // `-playsElsewhere [device]`: the notice for an account Spotify gives no keys.
        if a.contains("-playsElsewhere") {
            Task { @MainActor in
                try? await Task.sleep(for: .seconds(1))
                store.elsewhere = PlaysElsewhere(device: value("-playsElsewhere").flatMap { $0.hasPrefix("-") ? nil : $0 })
            }
        }
        // `-autoSignIn`: start Spotify's sign-in at launch (to check the sheet without tapping).
        if a.contains("-autoSignIn"), !store.demo {
            Task { @MainActor in
                try? await Task.sleep(for: .seconds(1))
                store.core.signIn()
            }
        }
        switch value("-route") {
        case "home": store.tab = .home
        case "search": store.tab = .search
        case "local": store.tab = .local
        case "settings": store.tab = .settings
        case "playlist": store.paths[.library] = [.playlist(id: "p0")]
        case "artist": store.paths[.library] = [.artist(id: "a0")]
        case "album": store.paths[.library] = [.album(id: "al0")]
        case "liked": store.paths[.library] = [.likedSongs]
        case "nowplaying": store.nowPlayingOpen = true
        default: break
        }
    }
}

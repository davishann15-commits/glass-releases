import CarPlay
import SwiftUI
import UIKit

/// Glass on the car's screen.
///
/// CarPlay gives a music app only Apple's own screens (lists and a fixed Now Playing):
/// no drawing, so no theme, no album colors and no lyrics. A navigation app gets a
/// window to draw its map in, so Glass asks for that (`com.apple.developer.carplay-maps`)
/// and draws `CarScreen` there instead of a map. The window takes no touches: what's
/// tapped are CarPlay's own buttons around it (previous, play and next at the side;
/// Library, like and Look in the bar), a swipe across the
/// screen skips in cars that pass swipes on, and the lists (your library; the
/// screen's layout, lyric size and colors) are CarPlay's.
///
/// Apple grants that entitlement only to real navigation apps, so this shows up only
/// where the entitlement is taken as it's written: an install by TrollStore or on a
/// jailbroken iPhone (`ios/scripts/package-ipa.sh` adds it), and the simulator. Signed
/// with the audio entitlement instead, CarPlay connects without a window and Glass is
/// an audio app (`CarApp`). With neither the scene is never asked for, and the car gets
/// what needs no entitlement (`CarDisplays`).
final class CarPlaySceneDelegate: UIResponder, CPTemplateApplicationSceneDelegate, CPMapTemplateDelegate {
    private var interface: CPInterfaceController?
    private var window: CPWindow?
    private let map = CPMapTemplate()
    private let insets = CarInsets()
    private var playButton: CPMapButton?
    private var likeButton: CPBarButton?
    /// The Colors list while it's open: its ticks follow the theme.
    private weak var colorsList: CPListTemplate?
    /// How far the finger has gone in a swipe across the screen.
    private var swipe = CGPoint.zero
    /// Counts connections, so that what watched the player for an earlier one stops.
    private var connection = 0

    /// Glass as an audio app, when that's what it's signed as.
    private var app: CarApp?

    private var store: Store? { Store.shared }

    // MARK: connecting

    func templateApplicationScene(_ templateApplicationScene: CPTemplateApplicationScene, didConnect interfaceController: CPInterfaceController) {
        interface = interfaceController
        store?.inFront(car: true)
        app = CarApp(interfaceController)
    }

    func templateApplicationScene(_ templateApplicationScene: CPTemplateApplicationScene, didDisconnectInterfaceController interfaceController: CPInterfaceController) {
        app?.close()
        app = nil
        interface = nil
        store?.inFront(car: false)
    }

    func templateApplicationScene(_ templateApplicationScene: CPTemplateApplicationScene, didConnect interfaceController: CPInterfaceController, to window: CPWindow) {
        interface = interfaceController
        self.window = window
        connection += 1
        guard let store else { return }
        store.inFront(car: true)

        let host = CarHost(rootView: CarScreen(insets: insets).environment(store))
        host.view.backgroundColor = .black
        host.onLayout = { [weak self] in self?.measure() }
        window.rootViewController = host

        map.mapDelegate = self
        map.automaticallyHidesNavigationBar = false
        map.hidesButtonsWithNavigationBar = false
        let like = CPBarButton(image: Self.symbol("heart") ?? UIImage()) { [weak self] _ in self?.toggleLike() }
        likeButton = like
        map.leadingNavigationBarButtons = [CPBarButton(title: "Library") { [weak self] _ in self?.showLibrary() }]
        map.trailingNavigationBarButtons = [like, CPBarButton(title: "Look") { [weak self] _ in self?.showLook() }]
        // Three at the side: the SDK's header allows a fourth, Apple's documentation
        // says only the first three are shown.
        let play = button("play.fill") { [weak self] in self?.store?.core.togglePlay() }
        playButton = play
        map.mapButtons = [
            button("backward.fill") { [weak self] in self?.store?.core.previous() },
            play,
            button("forward.fill") { [weak self] in self?.store?.core.next() },
        ]
        interfaceController.setRootTemplate(map, animated: false, completion: nil)
        watch(connection)
    }

    func templateApplicationScene(_ templateApplicationScene: CPTemplateApplicationScene, didDisconnect interfaceController: CPInterfaceController, from window: CPWindow) {
        connection += 1
        interface = nil
        window.rootViewController = nil
        self.window = nil
        store?.inFront(car: false)
    }

    // Another app on the car's screen, and back.
    func sceneDidBecomeActive(_ scene: UIScene) {
        if interface != nil { store?.inFront(car: true) }
    }

    func sceneDidEnterBackground(_ scene: UIScene) {
        store?.inFront(car: false)
    }

    private func button(_ symbol: String, _ action: @escaping () -> Void) -> CPMapButton {
        let b = CPMapButton { _ in action() }
        b.image = Self.symbol(symbol)
        return b
    }

    private static func symbol(_ name: String) -> UIImage? {
        UIImage(systemName: name, withConfiguration: UIImage.SymbolConfiguration(pointSize: 18, weight: .semibold))
    }

    /// How much of the screen CarPlay's bar and buttons cover, for `CarScreen` to stay
    /// clear of: what the window says is free, less the safe area the screen keeps to
    /// anyway. (The buttons are at the driver's side, so on either.)
    private func measure() {
        guard let window else { return }
        let safe = window.safeAreaInsets
        let all = window.bounds.inset(by: safe)
        let free = window.mapButtonSafeAreaLayoutGuide.layoutFrame
        var left: CGFloat = 0, right: CGFloat = 0
        var edges = EdgeInsets()
        if free.width > 1, free.height > 1 {
            edges.top = max(free.minY - all.minY, 0)
            edges.bottom = max(all.maxY - free.maxY, 0)
            left = max(free.minX - all.minX, 0)
            right = max(all.maxX - free.maxX, 0)
        } else {
            // Not said (yet): where the bar and the buttons usually are.
            edges.top = max(44 - safe.top, 0)
            right = max(64 - safe.right, 0)
        }
        let flipped = window.effectiveUserInterfaceLayoutDirection == .rightToLeft
        edges.leading = flipped ? right : left
        edges.trailing = flipped ? left : right
        if edges != insets.edges { insets.edges = edges }
    }

    // MARK: following the player

    /// The play and like buttons show what they'd do now; they're set again each time
    /// what they read changes.
    private func watch(_ connection: Int) {
        guard connection == self.connection, let store else { return }
        withObservationTracking {
            let uri = store.playback?.item?.uri ?? ""
            playButton?.image = Self.symbol(store.isPlaying ? "pause.fill" : "play.fill")
            likeButton?.image = Self.symbol(store.isSaved(uri) ? "heart.fill" : "heart")
            likeButton?.isEnabled = uri.hasPrefix("spotify:")
            if !uri.isEmpty { store.wantSaved(uri) }
            // The theme comes back from the core a moment after it's set.
            let colors = colorSections()
            if let colorsList, interface?.topTemplate === colorsList { colorsList.updateSections(colors) }
        } onChange: { [weak self] in
            Task { @MainActor in self?.watch(connection) }
        }
    }

    private func toggleLike() {
        guard let store, let uri = store.playback?.item?.uri, uri.hasPrefix("spotify:") else { return }
        store.toggleSaved(uri)
    }

    // MARK: a swipe across the screen skips

    func mapTemplateDidBeginPanGesture(_ mapTemplate: CPMapTemplate) {
        swipe = .zero
    }

    func mapTemplate(_ mapTemplate: CPMapTemplate, didUpdatePanGestureWithTranslation translation: CGPoint, velocity: CGPoint) {
        swipe = translation
    }

    func mapTemplate(_ mapTemplate: CPMapTemplate, didEndPanGestureWithVelocity velocity: CGPoint) {
        defer { swipe = .zero }
        guard abs(swipe.x) > 70, abs(swipe.x) > abs(swipe.y) * 1.5 else { return }
        if swipe.x < 0 { store?.core.next() } else { store?.core.previous() }
    }

    // MARK: Library

    /// Your Library as CarPlay's list: Liked Songs, then playlists and albums, most
    /// recently played first. Choosing one plays it and goes back to the lyrics.
    private func showLibrary() {
        guard let store, let interface else { return }
        let all = store.library?.items ?? []
        func items(_ kinds: [LibKind]) -> [CPListItem] {
            all.filter { kinds.contains($0.kind) }
                .sorted { ($0.pin ?? .max, $0.recentRank) < ($1.pin ?? .max, $1.recentRank) }
                .prefix(max(CPListTemplate.maximumItemCount / 2, 6))
                .map { item($0) }
        }
        var sections: [CPListSection] = []
        let lists = items([.likedSongs, .playlist])
        if !lists.isEmpty { sections.append(CPListSection(items: lists, header: "Playlists", sectionIndexTitle: nil)) }
        let albums = items([.album])
        if !albums.isEmpty { sections.append(CPListSection(items: albums, header: "Albums", sectionIndexTitle: nil)) }
        let list = CPListTemplate(title: "Library", sections: sections)
        if sections.isEmpty {
            list.emptyViewTitleVariants = [store.account.phase == .signedIn || store.demo ? "Your library is loading" : "Sign in on your iPhone"]
        }
        interface.pushTemplate(list, animated: true, completion: nil)
    }

    private func item(_ e: LibItem) -> CPListItem {
        let row = CPListItem(text: e.title, detailText: e.subtitle, image: e.kind == .likedSongs ? Self.symbol("heart.fill") : nil)
        row.isPlaying = store?.isPlayingContext(e.uri) ?? false
        row.handler = { [weak self] _, done in
            if let store = self?.store {
                // What's already on carries on (or resumes) instead of starting over.
                if !store.isPlayingContext(e.uri) {
                    store.core.playContext(context: e.uri, track: nil)
                } else if !store.isPlaying {
                    store.core.togglePlay()
                }
            }
            self?.interface?.popToRootTemplate(animated: true, completion: nil)
            done()
        }
        if e.kind != .likedSongs, let url = e.image, !url.isEmpty {
            Task { @MainActor in
                if let image = await ImageCache.shared.load(url, px: 120) { row.setImage(image) }
            }
        }
        return row
    }

    // MARK: Look

    /// What the car's screen looks like: its own layout and lyric size, and the
    /// theme's colors (the same ones as on the phone; everything else about the theme,
    /// its fonts and how lyrics move, is set on the phone and followed here).
    private func showLook() {
        guard let interface else { return }
        let list = CPListTemplate(title: "Look", sections: lookSections())
        interface.pushTemplate(list, animated: true, completion: nil)
    }

    /// A row that's one of several choices, ticked when it's the one in use. Picking
    /// it shows at once on the screen behind the list; the tick follows.
    private func choice(_ title: String, detail: String? = nil, on: Bool, again sections: @escaping () -> [CPListSection], pick: @escaping () -> Void) -> CPListItem {
        let row = CPListItem(text: title, detailText: detail, image: nil, accessoryImage: on ? Self.symbol("checkmark") : nil, accessoryType: .none)
        row.handler = { [weak self] _, done in
            pick()
            (self?.interface?.topTemplate as? CPListTemplate)?.updateSections(sections())
            done()
        }
        return row
    }

    private func lookSections() -> [CPListSection] {
        let defaults = UserDefaults.standard
        let layout = CarLayout(rawValue: defaults.string(forKey: CarOptions.layoutKey) ?? "") ?? .split
        let size = CarLyricsSize(rawValue: defaults.object(forKey: CarOptions.sizeKey) as? Double ?? 1) ?? .medium
        let again: () -> [CPListSection] = { [weak self] in self?.lookSections() ?? [] }
        let layouts = CarLayout.allCases.map { l in choice(l.title, on: l == layout, again: again) { defaults.set(l.rawValue, forKey: CarOptions.layoutKey) } }
        let sizes = CarLyricsSize.allCases.map { s in choice(s.title, on: s == size, again: again) { defaults.set(s.rawValue, forKey: CarOptions.sizeKey) } }
        let colors = CPListItem(text: "Colors", detailText: "Album colors and the theme's presets", image: nil, accessoryImage: nil, accessoryType: .disclosureIndicator)
        colors.handler = { [weak self] _, done in
            self?.showColors()
            done()
        }
        return [
            CPListSection(items: layouts, header: "Screen", sectionIndexTitle: nil),
            CPListSection(items: sizes, header: "Lyrics size", sectionIndexTitle: nil),
            CPListSection(items: [colors], header: "Theme", sectionIndexTitle: nil),
        ]
    }

    private func showColors() {
        guard let interface else { return }
        let list = CPListTemplate(title: "Colors", sections: colorSections())
        colorsList = list
        interface.pushTemplate(list, animated: true, completion: nil)
    }

    /// Album colors on or off, and the theme panel's presets. These are the theme
    /// itself: the phone changes with them.
    private func colorSections() -> [CPListSection] {
        guard let store else { return [] }
        let again: () -> [CPListSection] = { [weak self] in self?.colorSections() ?? [] }
        let album = store.settings?.albumColors ?? false
        let fromAlbum = choice("Album colors", detail: "The screen takes the colors of what's playing", on: album, again: again) {
            store.editSettings { $0.albumColors = !album }
        }
        let presets = ThemePresets.all.map { name, colors in
            choice(name.capitalized, on: store.theme.map { ThemePresets.isOn(colors, in: $0) } ?? false, again: again) {
                ThemePresets.apply(colors, to: store)
            }
        }
        return [
            CPListSection(items: [fromAlbum], header: nil, sectionIndexTitle: nil),
            CPListSection(items: presets, header: "Presets", sectionIndexTitle: nil),
        ]
    }
}

/// Hosts `CarScreen` in CarPlay's window, and says when its layout (and so the room
/// the buttons take) changes.
private final class CarHost<Content: View>: UIHostingController<Content> {
    var onLayout: (() -> Void)?
    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        onLayout?()
    }
}

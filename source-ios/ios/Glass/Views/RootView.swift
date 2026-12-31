import SwiftUI

/// The shell: sign-in, or Glass's destinations (Home, Library, Search, Local Files,
/// Settings) with the persistent player bar. Compact widths get a bottom bar;
/// regular widths (iPad, large landscape, an unfolded iPhone Duo) the desktop's side
/// rail, or on a Duo its strip (`StripBar`). It's one shell that changes shape: pages
/// keep their place when a Duo is folded or unfolded, or an iPad's window is resized.
struct RootView: View {
    @GlassAccent private var accent
    @Environment(Store.self) private var store
    @Environment(\.horizontalSizeClass) private var hSize
    @Environment(\.displayScale) private var scale
    @Environment(\.strip) private var strip
    /// The player bar's and the whole app's width, and the crease across them, if there is one.
    @State private var bar = Space()
    @State private var all = Space()

    /// The assistant's column, where there's room for one beside the app: an unfolded
    /// Duo's second page.
    private var column: CGFloat? {
        guard store.assistantOpen, hSize == .regular, all.width >= 700 else { return nil }
        if let f = all.fold, f.upright { return all.width - f.rect.midX }
        return min(400, all.width * 0.42)
    }

    /// How a Duo is held, while Glass has all of its screen.
    private var posture: Posture? {
        guard strip != nil || all.fold != nil, column == nil, all.width > 0 else { return nil }
        return Posture.of(CGSize(width: all.width, height: all.height), fold: all.fold)
    }

    var body: some View {
        @Bindable var store = store
        HStack(spacing: 0) {
            app
            if let column {
                AssistantPanel()
                    .padding(.leading, all.fold?.bent == true ? (all.fold?.rect.width ?? 0) / 2 : 0)
                    .frame(width: column)
                    .background(Look.shared.background.ignoresSafeArea())
                    .overlay(alignment: .leading) { Rectangle().fill(Look.shared.divider).frame(width: 1).ignoresSafeArea() }
                    .transition(.move(edge: .trailing).combined(with: .opacity))
            }
        }
        .animation(.spring(response: 0.4, dampingFraction: 0.92), value: column != nil)
        .onGeometryChange(for: Space.self) { Space(width: $0.size.width, height: $0.size.height, fold: $0.fold) } action: { all = $0 }
        .onChange(of: posture, initial: true) { _, p in
            store.posture = p
            if p == nil { store.arranging = false }
        }
        .background {
            GeometryReader { g in
                Color.clear.onChange(of: g.frame(in: .global), initial: true) { _, f in
                    store.window = f
                    store.windowScale = scale
                }
            }
            .ignoresSafeArea()
        }
        .tint(accent)
        .sheet(isPresented: $store.themePanel) {
            ThemePanel().environment(store)
        }
        .sheet(item: $store.sheet) { kind in
            SheetHost(kind: kind).environment(store)
        }
        .alert(store.confirm?.title ?? "", isPresented: Binding(get: { store.confirm != nil }, set: { if !$0 { store.confirm = nil } }), presenting: store.confirm) { c in
            Button(c.button, role: .destructive) { c.run() }
            Button("Cancel", role: .cancel) {}
        } message: { c in
            Text(c.body)
        }
        .background(SignInSession())
        .background(AssistantSignInSession())
        .background(ElsewhereNotice())
        // The assistant: the desktop's right panel, a column where there's room and a sheet
        // where there isn't. (Not the system's inspector: that opens by itself in every app
        // on an unfolded iPhone Duo.)
        .sheet(isPresented: Binding(get: { store.assistantOpen && column == nil }, set: { if !$0, column == nil { store.assistantOpen = false } })) {
            AssistantPanel().environment(store).halfSheet()
        }
        .overlay { if store.account.phase == .signedIn || store.demo { StripBar() } }
        .sheet(isPresented: $store.commandOpen) { CommandSheet().environment(store) }
        .background { KeyCommands() }
        // ⌘J opens and closes it (desktop ⌘J), with a keyboard attached.
        .background {
            Button("Assistant") { if store.assistant?.enabled == true || store.assistantOpen { store.assistantOpen.toggle() } }
                .keyboardShortcut("j", modifiers: .command)
                .hidden()
                .accessibilityHidden(true)
        }
        .onChange(of: screenKey, initial: true) { store.core.setScreen(route: store.topRoute, assistant: store.assistantOpen) }
        // The one-time notice after the first sign-in that enables plan use (desktop modals.rs AiWelcome).
        .alert("You're using your ChatGPT plan", isPresented: Binding(get: { store.assistant?.welcome == true }, set: { if !$0 { store.core.aiDismissWelcome() } })) {
            Button("Got it") { store.core.aiDismissWelcome() }
            Button("Manage usage") { openManageUsage(); store.core.aiDismissWelcome() }
        } message: {
            Text("Eligible usage in this app uses your ChatGPT plan. Manage usage in your ChatGPT settings.")
        }
        .fileImporter(isPresented: Binding(get: { store.addFilesTarget != nil }, set: { if !$0 { store.addFilesTarget = nil } }), allowedContentTypes: LocalFilesScreen.audioTypes, allowsMultipleSelection: true) { r in
            let target = store.addFilesTarget ?? .localFiles
            store.addFilesTarget = nil
            if case let .success(urls) = r { LocalImport.importFiles(urls, store: store, target: target) }
        }
        // Audio files dragged in from Files or another app (iPad): to the playlist on screen, else Local Files.
        .onDrop(of: [.audio], isTargeted: nil) { providers in
            LocalImport.drop(providers, store: store)
        }
    }

    /// The pages with the player, and Now Playing over them.
    private var app: some View {
        ZStack {
            // Album colors everywhere: the wash is behind every page, blooming from the
            // player bar's cover when the song changes.
            GlassBackground(wash: Look.shared.albumScope == .everywhere, bloomFrom: UnitPoint(x: 0.1, y: 0.92))
            if store.account.phase == .signedIn || store.demo {
                shell
                    .accessibilityHidden(store.nowPlayingOpen)
            } else {
                SignInView()
            }
            // Now Playing slides up over the app (and can be pulled back down, with the
            // app showing behind it as it goes).
            if store.nowPlayingOpen {
                NowPlayingView()
                    .transition(.move(edge: .bottom))
                    .zIndex(10)
                    .accessibilityAddTraits(.isModal)
            }
            ToastView().zIndex(11)
        }
        .animation(.spring(response: 0.44, dampingFraction: 0.9), value: store.nowPlayingOpen)
        .frame(minWidth: 0, maxWidth: .infinity)
    }

    private var shell: some View {
        let roomy = hSize == .regular, rail = roomy && strip == nil
        return HStack(spacing: 0) {
            if rail {
                Rail()
                Rectangle().fill(Look.shared.divider).frame(width: 1).ignoresSafeArea()
            }
            VStack(spacing: 0) {
                Tabs()
                PlayerBar(wide: roomy && bar.width >= 620, volume: bar.width >= 780, fold: bar.fold)
                    // Never wider than the room there is, whatever it holds: what it holds
                    // is chosen by that room.
                    .frame(minWidth: 0, maxWidth: .infinity)
                    .onGeometryChange(for: Space.self) { Space(width: $0.size.width, fold: $0.fold) } action: { bar = $0 }
                    .padding(.horizontal, roomy ? 12 : 8)
                    .padding(.bottom, roomy || strip != nil ? 8 : 4)
                if !rail, strip == nil { NavBar() }
            }
        }
    }

    /// What the core is told about the screen: the page on top and the assistant.
    private var screenKey: String {
        "\(store.tab)|\(String(describing: store.topRoute))|\(store.assistantOpen)"
    }

    private struct Space: Equatable, Sendable {
        var width: CGFloat = 0
        var height: CGFloat = 0
        var fold: Fold?
    }
}

/// The five destinations, each keeping its own stack and place. The system's tab view
/// does the keeping (and takes the ones not shown out of VoiceOver's way); its own tab
/// bar is hidden, Glass's bar or rail switches.
struct Tabs: View {
    @Environment(Store.self) private var store
    var body: some View {
        TabView(selection: Binding(get: { store.tab }, set: { store.tab = $0 })) {
            ForEach(Tab.allCases, id: \.self) { t in
                TabStack(tab: t)
                    .systemTabBarHidden()
                    .tag(t)
            }
        }
        .tabBarOnly()
    }
}

/// The same on iOS 17 as on 18 and later, where these were renamed or added.
private extension View {
    /// No system tab bar (Glass draws its own).
    @ViewBuilder func systemTabBarHidden() -> some View {
        if #available(iOS 18.0, *) { toolbarVisibility(.hidden, for: .tabBar) } else { toolbar(.hidden, for: .tabBar) }
    }

    /// Tabs only, never the iPad's sidebar (iOS 18 added that; before, tabs are all there is).
    @ViewBuilder func tabBarOnly() -> some View {
        if #available(iOS 18.0, *) { tabViewStyle(.tabBarOnly) } else { self }
    }

    /// Glass's own glass behind a page: the navigation container's background where
    /// there is one (iOS 18; it stays put while a page slides in), the page's own before.
    @ViewBuilder func pageBackground() -> some View {
        if #available(iOS 18.0, *) {
            containerBackground(for: .navigation) { PageBackground() }
        } else {
            background { PageBackground().ignoresSafeArea() }
        }
    }
}

/// One destination's navigation stack.
struct TabStack: View {
    @Environment(Store.self) private var store
    let tab: Tab

    var body: some View {
        NavigationStack(path: store.path(tab)) {
            root
                // Each page sits on Glass's own glass (the system would paint plain black),
                // with the album's colors when they apply everywhere.
                .pageBackground()
                .navigationDestination(for: Route.self) { r in
                    destination(r).pageBackground()
                }
        }
    }

    @ViewBuilder private func destination(_ r: Route) -> some View {
        switch r {
        case let .localAlbum(artist, album): LocalAlbumScreen(artist: artist, album: album)
        case .localFiles: LocalFilesScreen()
        case .settings: SettingsScreen()
        case .activity: ActivityScreen()
        case let .device(id, name): DeviceLibraryScreen(peer: id, name: name)
        case .library: LibraryScreen()
        case .search: SearchScreen()
        default: PageScreen(route: r)
        }
    }

    @ViewBuilder private var root: some View {
        switch tab {
        case .home: PageScreen(route: .home)
        case .library: LibraryScreen()
        case .search: SearchScreen()
        case .local: LocalFilesScreen()
        case .settings: SettingsScreen()
        }
    }
}

/// The bottom bar: five destinations, lowercase and quiet.
struct NavBar: View {
    @GlassAccent private var accent
    @Environment(Store.self) private var store
    var body: some View {
        let look = Look.shared
        HStack(spacing: 0) {
            ForEach(Tab.allCases, id: \.self) { t in
                Button {
                    if store.tab == t { store.paths[t] = [] } else { store.tab = t }
                } label: {
                    VStack(spacing: 3) {
                        Image(systemName: t.icon).font(.system(size: 17, weight: store.tab == t ? .semibold : .regular))
                        Text(t.title).gFont(10)
                    }
                    .foregroundStyle(store.tab == t ? accent : look.muted)
                    .frame(maxWidth: .infinity, minHeight: 48)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel(t.title)
                .accessibilityAddTraits(store.tab == t ? .isSelected : [])
            }
        }
        .padding(.top, 2)
        // The same glass as the pages (the theme, and album colors where they apply),
        // which the app's background already is under the bar.
        .overlay(alignment: .top) { Hairline() }
    }
}

/// The desktop's left rail, for wide layouts.
struct Rail: View {
    @GlassAccent private var accent
    @Environment(Store.self) private var store
    var body: some View {
        let look = Look.shared
        VStack(spacing: 6) {
            Text("glass").gFont(12).foregroundStyle(look.muted).padding(.vertical, 12)
            ForEach(Tab.allCases, id: \.self) { t in
                Button {
                    if store.tab == t { store.paths[t] = [] } else { store.tab = t }
                } label: {
                    VStack(spacing: 4) {
                        Image(systemName: t.icon).font(.system(size: 19))
                        Text(t.title).gFont(10)
                    }
                    .foregroundStyle(store.tab == t ? accent : look.muted)
                    .frame(width: 76, height: 60)
                    .background(RoundedRectangle(cornerRadius: look.smallRadius).fill(store.tab == t ? look.selection : .clear))
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel(t.title)
            }
            Spacer()
            if store.assistant?.enabled == true {
                Button { store.assistantOpen.toggle() } label: {
                    VStack(spacing: 4) {
                        Image(systemName: "sparkle").font(.system(size: 17))
                        Text("assistant").gFont(10)
                    }
                    .foregroundStyle(store.assistantOpen ? accent : look.muted)
                    .frame(width: 76, height: 56)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Assistant")
                .padding(.bottom, 12)
            }
        }
        .frame(width: 88)
    }
}

/// "> Added to queue": the newest toast, for 3 s, above the player.
struct ToastView: View {
    @Environment(Store.self) private var store
    var body: some View {
        VStack {
            Spacer()
            if let t = store.toast {
                Text("> " + t.text)
                    .gFont(13)
                    .foregroundStyle(Look.shared.foreground)
                    .padding(.horizontal, 14).padding(.vertical, 10)
                    .panel()
                    .padding(.bottom, 150)
                    .padding(.horizontal, 20)
                    .transition(.move(edge: .bottom).combined(with: .opacity))
                    .id(t.id)
                    .accessibilityAddTraits(.updatesFrequently)
            }
        }
        .animation(.easeOut(duration: 0.2), value: store.toast)
        .allowsHitTesting(false)
    }
}

/// A screen's title as the desktop's breadcrumb: "~ / music / playlist".
struct Breadcrumb: View {
    let path: String
    var body: some View {
        Text("~ / " + path).gFont(12).foregroundStyle(Look.shared.muted).lineLimit(1)
    }
}

extension EnvironmentValues {
    /// This page is shown beside another (the library's detail), which has the navigation bar.
    @Entry var beside = false
}

extension View {
    /// Glass's navigation bar: transparent, breadcrumb title, quiet back arrow.
    func glassNav(_ path: String) -> some View { modifier(GlassNav(path: path)) }
}

private struct GlassNav: ViewModifier {
    @Environment(\.beside) private var beside
    let path: String

    @ViewBuilder func body(content: Content) -> some View {
        if beside { content } else { bar(content) }
    }

    private func bar(_ content: Content) -> some View {
        content.toolbar {
            ToolbarItem(placement: .principal) { Breadcrumb(path: path) }
            ToolbarItem(placement: .topBarTrailing) {
                HStack(spacing: 2) {
                    CommandButton()
                    AssistantButton()
                }
            }
        }
        .navigationBarTitleDisplayMode(.inline)
        .toolbarBackground(.hidden, for: .navigationBar)
    }
}

/// A page's background: the glass, washed with the album's colors when they apply
/// everywhere (blooming from the player bar's cover when the song changes).
struct PageBackground: View {
    var body: some View {
        GlassBackground(wash: Look.shared.albumScope == .everywhere, bloomFrom: UnitPoint(x: 0.1, y: 0.95))
    }
}

/// The notice for an account Spotify gives no keys (see `PlaysElsewhere`): why its
/// music plays on another device, and the Spotify app to open when none is around.
private struct ElsewhereNotice: View {
    @Environment(Store.self) private var store

    var body: some View {
        Color.clear
            .alert("Spotify won't play this account inside Glass", isPresented: Binding(get: { store.elsewhere != nil }, set: { if !$0 { store.elsewhere = nil } }), presenting: store.elsewhere) { e in
                if e.device == nil {
                    Button("Open Spotify") { store.openSpotify() }
                    // (The song that waits for a device is let go.)
                    Button("Not now", role: .cancel) { store.core.pause() }
                } else {
                    Button("OK", role: .cancel) {}
                }
            } message: { e in
                Text(e.message)
            }
    }
}

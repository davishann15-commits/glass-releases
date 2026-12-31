import SwiftUI

/// What an iPhone Duo's side strip holds under the clock: Glass's destinations, in Now
/// Playing its panes and the visualizer, or the tools for arranging it. It takes the place
/// of the bottom bar, the side rail and Now Playing's row of chips. With the phone on its
/// side the camera is at the strip's end, so the buttons stop above it.
struct StripBar: View {
    @Environment(Store.self) private var store
    @Environment(\.strip) private var strip
    @Environment(\.accessibilityReduceMotion) private var reduce
    /// How far up from the screen's bottom edge the camera reaches.
    @State private var camera: CGFloat = 0

    var body: some View {
        GeometryReader { g in
            if let strip {
                let width = strip == .trailing ? g.safeAreaInsets.trailing : g.safeAreaInsets.leading
                VStack(spacing: 2) {
                    Spacer(minLength: 0)
                    if store.nowPlayingOpen {
                        Group { if store.arranging { ArrangeTools() } else { panes } }.albumTinted()
                    } else {
                        tabs
                    }
                }
                // A little room under them, or the camera's.
                .padding(.bottom, max(camera - g.safeAreaInsets.bottom, 0) + 8)
                // In line with the clock, which sits a little in from the rounded edge.
                .padding(strip == .trailing ? .trailing : .leading, 12)
                .frame(width: max(width, 44))
                .offset(x: strip == .trailing ? g.size.width : -width)
            } else if store.arranging {
                // Unfolded upright there's no strip: the tools are beside the clock, along the top.
                HStack(spacing: 2) { ArrangeTools() }
                    .frame(width: 300)
                    .offset(x: 12, y: -max(g.safeAreaInsets.top - 14, 0))
                    .albumTinted()
            }
        }
        .background {
            Color.clear
                .onGeometryChange(for: CGFloat.self) { $0.cameraBelow } action: { camera = $0 }
                .ignoresSafeArea()
                .allowsHitTesting(false)
        }
        .animation(reduce || Look.shared.reduceMotion ? nil : .easeInOut(duration: 0.25), value: "\(store.nowPlayingOpen)\(store.arranging)")
    }

    private var tabs: some View {
        ForEach(Tab.allCases, id: \.self) { t in
            StripItem(icon: t.icon, title: t.title, on: store.tab == t) {
                if store.tab == t { store.paths[t] = [] } else { store.tab = t }
            }
        }
        .transition(.opacity)
    }

    private var panes: some View {
        Group {
            ForEach(NowPlayingPane.allCases, id: \.self) { p in
                let on = store.isShown(p)
                StripItem(icon: p.icon, title: p.rawValue, label: on ? "Hide the \(p.rawValue)" : p.rawValue, on: on) { store.toggle(p) }
            }
            let on = store.visualizerShown
            StripItem(icon: "waveform", title: "visuals", label: on ? "Hide the visualizer" : "Show the visualizer", on: on) { store.toggleVisualizer() }
        }
        .transition(.opacity)
    }
}

/// Beside Now Playing while it's being arranged (`BoardEditor`): add a piece, switch
/// between its two screens, undo, Glass's own arrangement, done.
private struct ArrangeTools: View {
    @Environment(Store.self) private var store
    @Environment(\.strip) private var strip
    var body: some View {
        let layouts = NowLayouts.shared
        let e = layouts.editing
        let missing = e.map { e in NowPiece.allCases.filter { !e.layout.has($0) && ($0 != .tabs || strip == nil) } } ?? []
        Menu {
            ForEach(missing) { p in
                Button(p.name) {
                    if p == .visualizer, store.settings?.visualizer != true { store.editSettings { $0.visualizer = true } }
                    withAnimation(.easeOut(duration: 0.2)) { layouts.add(p) }
                }
            }
        } label: {
            StripLabel(icon: "plus", title: "add", on: false)
        }
        .disabled(missing.isEmpty)
        .opacity(missing.isEmpty ? 0.4 : 1)
        .accessibilityLabel("Add a piece")
        StripItem(icon: store.coverOnly ? "quote.bubble" : "photo", title: store.coverOnly ? "lyrics" : "cover", label: store.coverOnly ? "Arrange the screen with the lyrics" : "Arrange the screen with only the cover and controls", on: false) {
            withAnimation(.easeInOut(duration: 0.3)) { store.coverOnly.toggle() }
        }
        StripItem(icon: "arrow.uturn.backward", title: "undo", on: false) { withAnimation(.easeOut(duration: 0.2)) { layouts.undo() } }
            .disabled(!layouts.canUndo)
            .opacity(layouts.canUndo ? 1 : 0.4)
        let own = e.map { layouts.isOwn($0.posture, coverOnly: $0.coverOnly) } ?? false
        StripItem(icon: "arrow.counterclockwise", title: "reset", label: "Back to Glass's own arrangement", on: false) {
            if let e { withAnimation(.easeOut(duration: 0.2)) { layouts.set(e.posture, coverOnly: e.coverOnly, nil) } }
        }
        .disabled(!own)
        .opacity(own ? 1 : 0.4)
        StripItem(icon: "checkmark", title: "done", on: true) { store.arranging = false }
    }
}

private struct StripItem: View {
    let icon: String
    let title: String
    var label: String? = nil
    let on: Bool
    let action: () -> Void
    var body: some View {
        Button(action: action) { StripLabel(icon: icon, title: title, on: on) }
            .buttonStyle(.plain)
            .accessibilityLabel(label ?? title)
            .accessibilityAddTraits(on ? .isSelected : [])
    }
}

private struct StripLabel: View {
    @GlassAccent private var accent
    let icon: String
    let title: String
    let on: Bool
    var body: some View {
        let look = Look.shared
        VStack(spacing: 4) {
            Image(systemName: icon).font(.system(size: 18, weight: on ? .semibold : .regular)).frame(height: 22)
            Text(title).gFont(10).lineLimit(1).minimumScaleFactor(0.8)
        }
        .foregroundStyle(on ? accent : look.muted)
        .frame(maxWidth: .infinity, minHeight: 54)
        .background(RoundedRectangle(cornerRadius: max(look.smallRadius, 10), style: .continuous).fill(accent.opacity(on ? 0.14 : 0)))
        .contentShape(Rectangle())
    }
}

extension NowPlayingPane {
    var icon: String {
        switch self {
        case .lyrics: "quote.bubble"
        case .queue: "list.bullet"
        case .playlist: "music.note.list"
        case .devices: "hifispeaker.2"
        }
    }
}

extension Store {
    /// It's on, and on the screen: under the lyrics, or a piece of its own.
    var visualizerShown: Bool {
        settings?.visualizer == true && (pieces?.contains(.visualizer) == true || isShown(.lyrics))
    }

    /// V: the visualizer under the lyrics (Settings: visualizer); showing it shows them,
    /// unless it has a place of its own.
    func toggleVisualizer() {
        let on = !visualizerShown
        if settings?.visualizer != on { editSettings { $0.visualizer = on } }
        if on, pieces?.contains(.visualizer) != true { show(.lyrics) }
    }
}

import SwiftUI

/// What Glass draws on the car's screen (see `CarPlaySceneDelegate`): the same smoked
/// glass, theme and album colors as on the phone, with the cover, the song and its
/// lyrics following along. Nothing here takes touches (CarPlay gives a drawn screen
/// none): the buttons around it are CarPlay's own.
struct CarScreen: View {
    @Environment(Store.self) private var store
    @AppStorage(CarOptions.layoutKey) private var layoutRaw = CarLayout.split.rawValue
    @AppStorage(CarOptions.sizeKey) private var lyricsSize = CarLyricsSize.medium.rawValue
    /// Room CarPlay's own bar and buttons take.
    let insets: CarInsets
    /// One layout whatever is chosen (the debug preview shows all three).
    var fixed: CarLayout? = nil

    var body: some View {
        let look = Look.shared
        ZStack {
            GlassBackground(wash: true, bloomFrom: UnitPoint(x: 0.2, y: 0.5))
            GeometryReader { g in
                Group {
                    if let p = store.playback, let item = p.item {
                        playing(item, in: g.size)
                    } else {
                        idle
                    }
                }
                .frame(width: g.size.width, height: g.size.height)
            }
            .padding(insets.edges)
            .padding(.horizontal, 14)
            .padding(.vertical, 8)
        }
        .foregroundStyle(look.foreground)
        .albumTinted()
        .environment(\.colorScheme, .dark)
        .onAppear { store.showsLyrics(true) }
        .onDisappear { store.showsLyrics(false) }
    }

    private var layout: CarLayout { fixed ?? CarLayout(rawValue: layoutRaw) ?? .split }
    private var scale: CGFloat { (CarLyricsSize(rawValue: lyricsSize) ?? .medium).scale }

    @ViewBuilder private func playing(_ item: NowItem, in size: CGSize) -> some View {
        // A narrow screen has no room for two columns: the lyrics, with the song above.
        let layout = size.width < 480 && self.layout == .split ? CarLayout.lyrics : self.layout
        switch layout {
        case .split:
            HStack(alignment: .center, spacing: 18) {
                VStack(alignment: .leading, spacing: 8) {
                    Art(url: item.image, radius: Look.shared.radius, fallback: item.imageSmall)
                    CarTitle(item: item, size: 17)
                    CarProgress(item: item)
                }
                .frame(width: min(size.height * 0.6, size.width * 0.34))
                lyrics
            }
        case .lyrics:
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 10) {
                    Art(url: item.imageSmall ?? item.image, size: 38)
                    CarTitle(item: item, size: 15, oneLine: true)
                }
                lyrics
                CarProgress(item: item, times: false)
                    .padding(.top, 4)
            }
        case .cover:
            HStack(alignment: .center, spacing: 22) {
                Art(url: item.image, radius: Look.shared.radius, fallback: item.imageSmall)
                    .frame(height: size.height * 0.92)
                VStack(alignment: .leading, spacing: 10) {
                    CarTitle(item: item, size: 24)
                    if let from = store.playback?.contextName, !from.isEmpty {
                        Text("from \(from)").gFont(14).foregroundStyle(Look.shared.muted).lineLimit(1)
                    }
                    CarProgress(item: item)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }

    @ViewBuilder private var lyrics: some View {
        let look = Look.shared
        Group {
            if let m = store.lyrics {
                switch m.state {
                case .found:
                    if m.timing == .plain { CarPlainLyrics(m: m, scale: scale) } else { SyncedLyrics(m: m, embedded: false, scale: scale) }
                case .loading:
                    CarNote(title: "finding lyrics", detail: nil)
                case .instrumental:
                    CarNote(title: "♪  instrumental", detail: nil)
                case .nothingPlaying:
                    CarNote(title: "", detail: nil)
                default:
                    CarNote(title: "no lyrics for this song", detail: "Pick them on your iPhone if there's a version that fits.")
                }
            } else {
                CarNote(title: "", detail: nil)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .foregroundStyle(look.foreground)
        // Lines leave at the top and bottom by fading, not at a hard edge.
        .mask(LinearGradient(stops: [.init(color: .clear, location: 0), .init(color: .black, location: 0.1), .init(color: .black, location: 0.88), .init(color: .clear, location: 1)], startPoint: .top, endPoint: .bottom))
    }

    private var idle: some View {
        let look = Look.shared
        return VStack(spacing: 10) {
            Text("glass").gFont(30, .semibold).foregroundStyle(look.accent)
            Text(store.account.phase == .signedIn || store.demo ? "nothing playing" : "sign in on your iPhone").gFont(15).foregroundStyle(look.sub)
            if store.account.phase == .signedIn || store.demo {
                Text("Library has your playlists and albums.").gFont(12.5).foregroundStyle(look.muted)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

/// The song and who it's by.
private struct CarTitle: View {
    let item: NowItem
    let size: CGFloat
    var oneLine = false
    var body: some View {
        let look = Look.shared
        let by = item.kind == .episode ? (item.show?.name ?? "") : item.artists.map(\.name).joined(separator: ", ")
        VStack(alignment: .leading, spacing: 2) {
            Text(item.title).gFont(size, .semibold).foregroundStyle(look.foreground).lineLimit(oneLine ? 1 : 2)
            Text(by).gFont(size * 0.84).foregroundStyle(look.sub).lineLimit(1)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// How far the song is: a thin bar in the album's progress color (the theme's
/// without album colors).
private struct CarProgress: View {
    @Environment(Store.self) private var store
    let item: NowItem
    var times = true
    var body: some View {
        TimelineView(.periodic(from: .now, by: 0.5)) { ctx in
            let look = Look.shared
            let pos = store.position(at: ctx.date)
            let part = item.durationMs > 0 ? min(Double(pos) / Double(item.durationMs), 1) : 0
            let done = look.album.flatMap { Color(css: $0.playerProgress) } ?? look.progress
            let track = look.album.flatMap { Color(css: $0.playerTrack) } ?? look.track
            VStack(spacing: 4) {
                GeometryReader { g in
                    ZStack(alignment: .leading) {
                        Capsule().fill(track)
                        Capsule().fill(done).frame(width: max(g.size.width * part, 4))
                    }
                }
                .frame(height: 4)
                if times {
                    HStack {
                        Text(CarProgress.clock(pos))
                        Spacer()
                        Text(CarProgress.clock(item.durationMs))
                    }
                    .gFont(12).foregroundStyle(look.muted)
                }
            }
        }
    }

    static func clock(_ ms: UInt64) -> String {
        let s = ms / 1000
        return s >= 3600 ? String(format: "%d:%02d:%02d", s / 3600, s / 60 % 60, s % 60) : String(format: "%d:%02d", s / 60, s % 60)
    }
}

/// A word or two where the lyrics would be.
private struct CarNote: View {
    let title: String
    let detail: String?
    var body: some View {
        let look = Look.shared
        VStack(spacing: 6) {
            Text(title).gFont(18).foregroundStyle(look.sub)
            if let detail { Text(detail).gFont(12).foregroundStyle(look.muted).multilineTextAlignment(.center) }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

/// Lyrics that have no timing: they can't be scrolled by hand here, so they move
/// with the song, as far through the text as the song is through its length.
private struct CarPlainLyrics: View {
    @Environment(Store.self) private var store
    let m: LyricsModel
    let scale: CGFloat
    @State private var at = 0

    var body: some View {
        let look = Look.shared
        GeometryReader { g in
            let size = (min(max(g.size.width * 0.045, 14), 30) * scale).rounded()
            ScrollViewReader { proxy in
                ScrollView {
                    VStack(alignment: .leading, spacing: size * 0.4) {
                        Color.clear.frame(height: g.size.height * 0.3)
                        ForEach(Array(m.lines.enumerated()), id: \.offset) { i, l in
                            Group {
                                if l.text.isEmpty { Color.clear.frame(height: size * 0.6) } else { Text(l.text).font(.system(size: size, design: .monospaced)) }
                            }
                            .id(i)
                        }
                        Color.clear.frame(height: g.size.height * 0.6)
                    }
                    .foregroundStyle(look.lyricsCurrent)
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .scrollIndicators(.hidden)
                .background(
                    TimelineView(.periodic(from: .now, by: 1)) { ctx in
                        let part = m.durationMs > 0 ? min(Double(store.position(at: ctx.date)) / Double(m.durationMs), 1) : 0
                        let line = min(Int(part * Double(m.lines.count)), max(m.lines.count - 1, 0))
                        Color.clear.onChange(of: line, initial: true) { _, new in
                            at = new
                            withAnimation(.easeInOut(duration: 0.8)) { proxy.scrollTo(new, anchor: UnitPoint(x: 0.5, y: 0.35)) }
                        }
                    }
                )
            }
        }
    }
}

// MARK: the car screen's own choices

/// What the car's screen shows. (Its colors, fonts and lyric style are the theme's,
/// set on the phone.)
enum CarLayout: String, CaseIterable {
    case split, lyrics, cover
    var title: String {
        switch self {
        case .split: "Cover and lyrics"
        case .lyrics: "Lyrics"
        case .cover: "Cover"
        }
    }
}

enum CarLyricsSize: Double, CaseIterable {
    case small = 0.8, medium = 1, large = 1.25, larger = 1.5
    var title: String {
        switch self {
        case .small: "Small"
        case .medium: "Medium"
        case .large: "Large"
        case .larger: "Larger"
        }
    }
    var scale: CGFloat { CGFloat(rawValue) }
}

enum CarOptions {
    static let layoutKey = "carplay.layout"
    static let sizeKey = "carplay.lyricsSize"

    /// The lyrics as the picture on the car's Now Playing screen.
    static let cardKey = "carplay.lyricsCard"
    static var card: Bool { UserDefaults.standard.object(forKey: cardKey) as? Bool ?? true }

    /// When the lyrics show as a Live Activity.
    enum Activity: String, CaseIterable {
        case off, car, always
        var title: String {
            switch self {
            case .off: "off"
            case .car: "in the car"
            case .always: "always"
            }
        }
    }
    static let activityKey = "carplay.liveActivity"
    static var activity: Activity { Activity(rawValue: UserDefaults.standard.string(forKey: activityKey) ?? "") ?? .car }

    static let changed = Notification.Name("glass.carOptions")
    static func set(_ value: Any, _ key: String) {
        UserDefaults.standard.set(value, forKey: key)
        NotificationCenter.default.post(name: changed, object: nil)
    }
}

/// How much of the screen CarPlay's own bar and buttons cover (set by the scene).
@Observable
final class CarInsets {
    var edges = EdgeInsets()
}

#if DEBUG
/// `-carScreen` (debug builds): the car's screen on the phone's own, each layout at a
/// car screen's size and scaled to fit, to look at it without a car. (The buttons and
/// lists around it are CarPlay's and only exist there.)
struct CarPreview: View {
    static var requested: Bool { ProcessInfo.processInfo.arguments.contains("-carScreen") }
    private let insets: CarInsets = {
        let i = CarInsets()
        i.edges = EdgeInsets(top: 44, leading: 0, bottom: 0, trailing: 64)
        return i
    }()

    var body: some View {
        GeometryReader { g in
            let car = CGSize(width: 800, height: 480)
            let k = min(g.size.width / car.width, (g.size.height - 16) / (car.height * 3))
            VStack(spacing: 8) {
                ForEach(CarLayout.allCases, id: \.self) { layout in
                    CarScreen(insets: insets, fixed: layout)
                        .frame(width: car.width, height: car.height)
                        .clipped()
                        .scaleEffect(k)
                        .frame(width: car.width * k, height: car.height * k)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .background(Color.black)
    }
}
#endif

import AppIntents
import SwiftUI
import WidgetKit

@main
struct GlassWidgets: WidgetBundle {
    var body: some Widget {
        LyricsWidget()
        PlayerWidget()
        QueueWidget()
        PlaylistsWidget()
        LyricsLiveActivity()
    }
}

// MARK: what they show, and when

struct Moment: TimelineEntry {
    let date: Date
    var now = CarSnapshot()
    /// The line being sung at this moment (lyrics widget).
    var line: Int?
}

/// The app reloads the widgets when something changes, so one entry is enough for most.
/// The lyrics widget gets an entry per line to come, and so follows the song by itself.
struct Provider: TimelineProvider {
    var lyrics = false

    func placeholder(in context: Context) -> Moment { Moment(date: .now, now: .sample, line: 1) }

    func getSnapshot(in context: Context, completion: @escaping (Moment) -> Void) {
        var now = CarStore.read() ?? CarSnapshot()
        // The widget gallery: something to look at before Glass has played anything.
        if context.isPreview, now.song == nil { now = .sample }
        completion(Moment(date: .now, now: now, line: Self.line(now, at: .now) ?? (context.isPreview && !now.lines.isEmpty ? 0 : nil)))
    }

    func getTimeline(in context: Context, completion: @escaping (Timeline<Moment>) -> Void) {
        let now = CarStore.read() ?? CarSnapshot()
        var entries = [Moment(date: .now, now: now, line: Self.line(now, at: .now))]
        if now.playing, now.song != nil {
            if lyrics {
                for (i, l) in now.lines.enumerated() {
                    let at = now.start.addingTimeInterval(l.at)
                    if at > .now { entries.append(Moment(date: at, now: now, line: i)) }
                }
            }
            // The song is over, and Glass hasn't said what came next: it isn't playing.
            var over = now
            over.playing = false
            over.at = now.seconds
            let end = now.start.addingTimeInterval(now.seconds + 20)
            if end > .now { entries.append(Moment(date: end, now: over, line: nil)) }
        }
        completion(Timeline(entries: entries, policy: .never))
    }

    static func line(_ s: CarSnapshot, at date: Date) -> Int? {
        let pos = s.playing ? date.timeIntervalSince(s.start) : s.at
        return s.lines.lastIndex { $0.at <= pos + 0.1 }
    }
}

extension CarSnapshot {
    static let sample: CarSnapshot = {
        var s = CarSnapshot()
        s.song = .init(uri: "", title: "Golden Hour", by: "Aurora Lane")
        s.seconds = 150
        s.at = 60
        s.tint = CarTint(base: "#17101F", wash: ["#5B2A6E", "#7A1F48", "#2B2F6B"], text: "#EDE6F2", current: "#FFFFFF", accent: "#D977E8")
        s.lines = ["Every corner hums a tune", "We let the evening carry us", "drifting softly past the moon"].enumerated().map { .init(at: Double($0.offset) * 5, text: $0.element) }
        s.next = ["Bloom", "Kyoto", "Pale Blue", "Afterglow"].map { .init(title: $0, by: "Aurora Lane") }
        s.lists = [.init(title: "Liked Songs", liked: true), .init(title: "Late drive"), .init(title: "Morning"), .init(title: "Focus")]
        return s
    }()
}

extension WidgetConfiguration {
    /// Glass's background stays on in the car and on the Lock Screen, where iOS would
    /// otherwise take it away: the colors are the point.
    func glass() -> some WidgetConfiguration {
        containerBackgroundRemovable(false).contentMarginsDisabled()
    }
}

/// Where there's nothing to show.
struct Quiet: View {
    let title: String
    let detail: String
    let tint: CarTint
    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("glass").mono(15, .semibold).foregroundStyle(tint.tintColor)
            Spacer(minLength: 0)
            Text(title).mono(13, .semibold).foregroundStyle(tint.ink)
            Text(detail).mono(11).foregroundStyle(tint.ink.opacity(0.65))
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
    }
}

// MARK: lyrics

struct LyricsWidget: Widget {
    var body: some WidgetConfiguration {
        StaticConfiguration(kind: "lyrics", provider: Provider(lyrics: true)) { m in
            LyricsFace(m: m).padding(14).containerBackground(for: .widget) { Wash(tint: m.now.tint) }
        }
        .configurationDisplayName("Lyrics")
        .description("The line being sung, and the next.")
        .supportedFamilies([.systemSmall, .systemMedium, .systemLarge])
        .glass()
    }
}

struct LyricsFace: View {
    @Environment(\.widgetFamily) private var family
    let m: Moment
    var body: some View {
        let s = m.now, t = s.tint
        if let song = s.song {
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 8) {
                    Cover(image: CarStore.art(song.art), radius: 6, tint: t).frame(width: 28, height: 28)
                    VStack(alignment: .leading, spacing: 0) {
                        Text(song.title).mono(11, .semibold).foregroundStyle(t.ink)
                        Text(song.by).mono(10).foregroundStyle(t.ink.opacity(0.6))
                    }
                    .lineLimit(1)
                    Spacer(minLength: 0)
                    if family != .systemSmall {
                        RoundButton(intent: PlayPauseIntent(), symbol: s.playing ? "pause.fill" : "play.fill", label: s.playing ? "Pause" : "Play", size: 30, primary: true, tint: t)
                        RoundButton(intent: NextSongIntent(), symbol: "forward.fill", label: "Next song", size: 30, tint: t)
                    }
                }
                if s.lines.isEmpty {
                    Spacer(minLength: 0)
                    Text(s.note.isEmpty ? "no lyrics to follow" : s.note).mono(13).foregroundStyle(t.ink.opacity(0.65))
                    Spacer(minLength: 0)
                } else {
                    lines(s, t)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        } else {
            Quiet(title: "nothing playing", detail: "Lyrics show here while Glass plays.", tint: t)
        }
    }

    @ViewBuilder private func lines(_ s: CarSnapshot, _ t: CarTint) -> some View {
        let i = m.line ?? -1
        let now = i >= 0 ? s.lines[i].text : ""
        let size: CGFloat = family == .systemSmall ? 17 : family == .systemMedium ? 20 : 25
        let more = family == .systemLarge ? 5 : 2
        VStack(alignment: .leading, spacing: family == .systemLarge ? 12 : 6) {
            if family == .systemLarge, i > 0 { Text(s.lines[i - 1].text).mono(15).foregroundStyle(t.ink.opacity(0.35)).lineLimit(2) }
            Text(now.isEmpty ? "♪" : now).mono(size, .bold).foregroundStyle(t.bright)
                .lineLimit(3).minimumScaleFactor(0.7).fixedSize(horizontal: false, vertical: true)
                .id(i).transition(.push(from: .bottom))
            ForEach(Array(s.lines.dropFirst(i + 1).prefix(more).enumerated()), id: \.element) { k, l in
                Text(l.text).mono(size * 0.72).foregroundStyle(t.ink.opacity(max(0.62 - Double(k) * 0.16, 0.15))).lineLimit(2)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        // What doesn't fit fades out, as in the app.
        .mask(LinearGradient(stops: [.init(color: .black, location: 0), .init(color: .black, location: 0.72), .init(color: .clear, location: 1)], startPoint: .top, endPoint: .bottom))
    }
}

// MARK: player

struct PlayerWidget: Widget {
    var body: some WidgetConfiguration {
        StaticConfiguration(kind: "player", provider: Provider()) { m in
            PlayerFace(m: m).padding(14).containerBackground(for: .widget) { Wash(tint: m.now.tint) }
        }
        .configurationDisplayName("Player")
        .description("What's playing, with play, next and like.")
        .supportedFamilies([.systemSmall, .systemMedium])
        .glass()
    }
}

struct PlayerFace: View {
    @Environment(\.widgetFamily) private var family
    let m: Moment
    var body: some View {
        let s = m.now, t = s.tint
        if let song = s.song {
            if family == .systemSmall {
                VStack(alignment: .leading, spacing: 8) {
                    HStack(alignment: .top) {
                        Cover(image: CarStore.art(song.art), radius: 9, tint: t).frame(width: 52, height: 52)
                        Spacer(minLength: 0)
                        like(s, song, 30)
                    }
                    names(song, t)
                    Spacer(minLength: 0)
                    HStack(spacing: 8) {
                        RoundButton(intent: PlayPauseIntent(), symbol: s.playing ? "pause.fill" : "play.fill", label: s.playing ? "Pause" : "Play", size: 38, primary: true, tint: t)
                        RoundButton(intent: NextSongIntent(), symbol: "forward.fill", label: "Next song", size: 38, tint: t)
                    }
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            } else {
                HStack(spacing: 14) {
                    Cover(image: CarStore.art(song.art), radius: 12, tint: t)
                    VStack(alignment: .leading, spacing: 8) {
                        names(song, t)
                        Spacer(minLength: 0)
                        Progress(start: s.start, seconds: s.seconds, playing: s.playing, at: s.at, tint: t)
                        HStack(spacing: 8) {
                            RoundButton(intent: PreviousSongIntent(), symbol: "backward.fill", label: "Previous song", tint: t)
                            RoundButton(intent: PlayPauseIntent(), symbol: s.playing ? "pause.fill" : "play.fill", label: s.playing ? "Pause" : "Play", primary: true, tint: t)
                            RoundButton(intent: NextSongIntent(), symbol: "forward.fill", label: "Next song", tint: t)
                            Spacer(minLength: 0)
                            like(s, song, 34)
                        }
                    }
                }
            }
        } else {
            Quiet(title: "nothing playing", detail: "Play something in Glass, or from its Playlists widget.", tint: t)
        }
    }

    private func names(_ song: CarSnapshot.Song, _ t: CarTint) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(song.title).mono(14, .semibold).foregroundStyle(t.ink)
            Text(song.by).mono(11.5).foregroundStyle(t.ink.opacity(0.65))
        }
        .lineLimit(1)
    }

    @ViewBuilder private func like(_ s: CarSnapshot, _ song: CarSnapshot.Song, _ size: CGFloat) -> some View {
        if song.uri.hasPrefix("spotify:track:") || song.uri.isEmpty {
            RoundButton(intent: LikeSongIntent(), symbol: s.saved ? "heart.fill" : "heart", label: s.saved ? "Remove from Liked Songs" : "Like", size: size, primary: s.saved, tint: s.tint)
        }
    }
}

// MARK: up next

struct QueueWidget: Widget {
    var body: some WidgetConfiguration {
        StaticConfiguration(kind: "queue", provider: Provider()) { m in
            QueueFace(m: m).padding(14).containerBackground(for: .widget) { Wash(tint: m.now.tint) }
        }
        .configurationDisplayName("Up next")
        .description("The songs coming up. Tap one to play it.")
        .supportedFamilies([.systemSmall, .systemMedium, .systemLarge])
        .glass()
    }
}

struct QueueFace: View {
    @Environment(\.widgetFamily) private var family
    let m: Moment
    var body: some View {
        let s = m.now, t = s.tint
        if s.next.isEmpty {
            Quiet(title: "nothing up next", detail: "The queue shows here while Glass plays.", tint: t)
        } else {
            VStack(alignment: .leading, spacing: 0) {
                Text("up next").mono(12, .semibold).foregroundStyle(t.tintColor).padding(.bottom, 6)
                ForEach(Array(s.next.prefix(family == .systemLarge ? 6 : 3).enumerated()), id: \.offset) { _, song in
                    Button(intent: PlayQueuedIntent(uri: song.uri)) {
                        HStack(spacing: 8) {
                            Cover(image: CarStore.art(song.art), radius: 6, tint: t).frame(width: 30, height: 30)
                            VStack(alignment: .leading, spacing: 0) {
                                Text(song.title).mono(12, .semibold).foregroundStyle(t.ink)
                                Text(song.by).mono(10).foregroundStyle(t.ink.opacity(0.6))
                            }
                            .lineLimit(1)
                            Spacer(minLength: 0)
                        }
                        .frame(maxHeight: .infinity)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Play \(song.title) by \(song.by)")
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        }
    }
}

// MARK: playlists

struct PlaylistsWidget: Widget {
    var body: some WidgetConfiguration {
        StaticConfiguration(kind: "playlists", provider: Provider()) { m in
            PlaylistsFace(m: m).padding(12).containerBackground(for: .widget) { Wash(tint: m.now.tint) }
        }
        .configurationDisplayName("Playlists")
        .description("Your pinned and recent playlists and albums. Tap one to play it.")
        .supportedFamilies([.systemSmall, .systemMedium])
        .glass()
    }
}

struct PlaylistsFace: View {
    @Environment(\.widgetFamily) private var family
    let m: Moment
    var body: some View {
        let s = m.now, t = s.tint
        let columns = family == .systemSmall ? 2 : 4
        let lists = Array(s.lists.prefix(columns * 2))
        if lists.isEmpty {
            Quiet(title: "no playlists yet", detail: "Open Glass once to load your library.", tint: t)
        } else {
            Grid(horizontalSpacing: 8, verticalSpacing: 8) {
                ForEach(0..<2, id: \.self) { row in
                    GridRow {
                        ForEach(0..<columns, id: \.self) { column in
                            let i = row * columns + column
                            if i < lists.count { tile(lists[i], on: !s.context.isEmpty && lists[i].uri == s.context, t) } else { Color.clear }
                        }
                    }
                }
            }
        }
    }

    private func tile(_ l: CarSnapshot.List, on: Bool, _ t: CarTint) -> some View {
        Button(intent: PlayListIntent(uri: l.uri)) {
            Color.clear
                .overlay { Cover(image: CarStore.art(l.art), radius: 0, symbol: l.liked ? "heart.fill" : "music.note.list", tint: t).scaledToFill() }
                .overlay(alignment: .bottomLeading) {
                    Text(l.title).mono(10, .semibold).foregroundStyle(.white).lineLimit(1)
                        .padding(.horizontal, 6).padding(.vertical, 5)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(LinearGradient(colors: [.black.opacity(0.75), .clear], startPoint: .bottom, endPoint: .top))
                }
                .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(on ? t.tintColor : .white.opacity(0.08), lineWidth: on ? 2 : 1))
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Play \(l.title)")
    }
}

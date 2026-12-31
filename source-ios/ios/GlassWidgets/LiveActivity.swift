import ActivityKit
import AppIntents
import SwiftUI
import WidgetKit

/// The lyrics as a Live Activity: the line being sung and the next, on the Lock Screen,
/// in the Dynamic Island and, from iOS 26, on the car's Dashboard (the small size, which
/// Apple Watch uses too).
struct LyricsLiveActivity: Widget {
    var body: some WidgetConfiguration {
        let base = ActivityConfiguration(for: LyricsActivity.self) { c in
            ActivityFace(s: c.state)
                .activityBackgroundTint(Color(tint: c.state.tint.base))
                .activitySystemActionForegroundColor(c.state.tint.bright)
        } dynamicIsland: { c in
            let s = c.state, t = s.tint
            return DynamicIsland {
                DynamicIslandExpandedRegion(.leading) {
                    Cover(image: s.art.flatMap { UIImage(data: $0) }, radius: 9, tint: t).frame(width: 46, height: 46)
                }
                DynamicIslandExpandedRegion(.center) {
                    VStack(spacing: 1) {
                        Text(s.title).mono(13, .semibold).foregroundStyle(t.ink)
                        Text(s.artist).mono(11).foregroundStyle(t.ink.opacity(0.65))
                    }
                    .lineLimit(1)
                }
                DynamicIslandExpandedRegion(.trailing) {
                    RoundButton(intent: PlayPauseIntent(), symbol: s.playing ? "pause.fill" : "play.fill", label: s.playing ? "Pause" : "Play", size: 40, primary: true, tint: t)
                }
                DynamicIslandExpandedRegion(.bottom) {
                    Lines(s: s, size: 17)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.top, 4)
                }
            } compactLeading: {
                Cover(image: s.art.flatMap { UIImage(data: $0) }, radius: 5, tint: t).frame(width: 22, height: 22)
            } compactTrailing: {
                Image(systemName: s.playing ? "waveform" : "pause.fill").font(.system(size: 14, weight: .semibold)).foregroundStyle(t.tintColor)
            } minimal: {
                Cover(image: s.art.flatMap { UIImage(data: $0) }, radius: 5, tint: t).frame(width: 22, height: 22)
            }
            .keylineTint(t.tintColor)
        }
        if #available(iOS 18.0, *) {
            return base.supplementalActivityFamilies([.small])
        } else {
            return base
        }
    }
}

/// The line being sung, and under it the next.
private struct Lines: View {
    let s: LyricsActivity.ContentState
    let size: CGFloat
    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(s.line.isEmpty ? (s.next.isEmpty ? s.title : "♪") : s.line)
                .mono(size, .bold).foregroundStyle(s.tint.bright).lineLimit(2).minimumScaleFactor(0.75)
                .contentTransition(.opacity)
            if !s.next.isEmpty {
                Text(s.next).mono(size * 0.76).foregroundStyle(s.tint.ink.opacity(0.55)).lineLimit(1)
                    .contentTransition(.opacity)
            }
        }
    }
}

struct ActivityFace: View {
    let s: LyricsActivity.ContentState
    var body: some View {
        if #available(iOS 18.0, *) {
            Sized { small in face(small) }
        } else {
            face(false)
        }
    }

    @ViewBuilder private func face(_ small: Bool) -> some View {
        let t = s.tint
        let art = s.art.flatMap { UIImage(data: $0) }
        if small {
            // The car's Dashboard: read in a glance, nothing to press.
            HStack(alignment: .top, spacing: 10) {
                Cover(image: art, radius: 8, tint: t).frame(width: 34, height: 34)
                Lines(s: s, size: 15)
                Spacer(minLength: 0)
            }
            .padding(12)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
            .background(Wash(tint: t))
        } else {
            VStack(alignment: .leading, spacing: 10) {
                HStack(spacing: 10) {
                    Cover(image: art, radius: 8, tint: t).frame(width: 38, height: 38)
                    VStack(alignment: .leading, spacing: 1) {
                        Text(s.title).mono(13, .semibold).foregroundStyle(t.ink)
                        Text(s.artist).mono(11).foregroundStyle(t.ink.opacity(0.65))
                    }
                    .lineLimit(1)
                    Spacer(minLength: 0)
                    RoundButton(intent: PlayPauseIntent(), symbol: s.playing ? "pause.fill" : "play.fill", label: s.playing ? "Pause" : "Play", primary: true, tint: t)
                    RoundButton(intent: NextSongIntent(), symbol: "forward.fill", label: "Next song", tint: t)
                }
                Lines(s: s, size: 20)
                Progress(start: s.start, seconds: s.seconds, playing: s.playing, at: s.at, tint: t)
            }
            .padding(16)
            .background(Wash(tint: t))
        }
    }
}

@available(iOS 18.0, *)
private struct Sized<V: View>: View {
    @Environment(\.activityFamily) private var family
    @ViewBuilder let view: (Bool) -> V
    var body: some View { view(family == .small) }
}

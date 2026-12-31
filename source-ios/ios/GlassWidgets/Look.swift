import SwiftUI
import WidgetKit

// Glass's look for widgets and the Live Activity: the same smoked glass, monospaced type
// and album colors as the app, from the colors the app wrote down.

extension Color {
    init(tint css: String) {
        let c = CarTint.rgba(css) ?? (1, 1, 1, 1)
        self.init(.sRGB, red: c.r, green: c.g, blue: c.b, opacity: c.a)
    }
}

extension CarTint {
    var ink: Color { Color(tint: text) }
    var bright: Color { Color(tint: current) }
    var tintColor: Color { Color(tint: accent) }
}

extension View {
    func mono(_ size: CGFloat, _ weight: Font.Weight = .regular) -> some View {
        font(.system(size: size, weight: weight, design: .monospaced))
    }
}

/// The album's colors washed over the theme's background, dark enough to read on.
struct Wash: View {
    let tint: CarTint
    var body: some View {
        GeometryReader { g in
            let r = max(g.size.width, g.size.height)
            ZStack {
                Color(tint: tint.base)
                ForEach(Array(tint.wash.prefix(3).enumerated()), id: \.offset) { i, c in
                    let at = [UnitPoint(x: 0.1, y: 0.05), UnitPoint(x: 1, y: 0.45), UnitPoint(x: 0.25, y: 1.05)][i]
                    RadialGradient(colors: [Color(tint: c).opacity(0.75), Color(tint: c).opacity(0)], center: at, startRadius: 0, endRadius: r * 0.85)
                }
                Color.black.opacity(0.28)
            }
        }
    }
}

/// A cover, or Glass's placeholder for one.
struct Cover: View {
    let image: UIImage?
    var radius: CGFloat = 8
    var symbol = "music.note"
    let tint: CarTint
    var body: some View {
        Group {
            if let image {
                picture(image)
            } else {
                ZStack {
                    LinearGradient(colors: [tint.tintColor.opacity(0.55), tint.tintColor.opacity(0.2)], startPoint: .topLeading, endPoint: .bottomTrailing)
                    Image(systemName: symbol).font(.system(size: 17, weight: .semibold)).foregroundStyle(tint.bright)
                }
            }
        }
        .aspectRatio(1, contentMode: .fit)
        .clipShape(RoundedRectangle(cornerRadius: radius, style: .continuous))
    }

    @ViewBuilder private func picture(_ image: UIImage) -> some View {
        if #available(iOS 18.0, *) {
            Image(uiImage: image).resizable().widgetAccentedRenderingMode(.fullColor)
        } else {
            Image(uiImage: image).resizable()
        }
    }
}

/// How far the song is: it moves by itself while playing.
struct Progress: View {
    let start: Date
    let seconds: Double
    let playing: Bool
    let at: Double
    let tint: CarTint
    var body: some View {
        Group {
            if playing, seconds > 1 {
                ProgressView(timerInterval: start...start.addingTimeInterval(seconds), countsDown: false) {} currentValueLabel: {}
            } else {
                ProgressView(value: min(max(at / max(seconds, 1), 0), 1))
            }
        }
        .progressViewStyle(.linear)
        .labelsHidden()
        .tint(tint.tintColor)
    }
}

/// A round glass button.
struct RoundButton<I: AppIntent>: View {
    let intent: I
    let symbol: String
    let label: String
    var size: CGFloat = 34
    var primary = false
    let tint: CarTint
    var body: some View {
        Button(intent: intent) {
            Image(systemName: symbol)
                .font(.system(size: size * 0.4, weight: .semibold))
                .foregroundStyle(primary ? tint.bright : tint.ink.opacity(0.85))
                .frame(width: size, height: size)
                .background(primary ? tint.tintColor.opacity(0.34) : tint.ink.opacity(0.09), in: Circle())
                .overlay(Circle().strokeBorder(primary ? tint.tintColor.opacity(0.8) : .clear, lineWidth: 1.2))
                .contentTransition(.symbolEffect(.replace))
        }
        .buttonStyle(.plain)
        .accessibilityLabel(label)
    }
}

import AppIntents

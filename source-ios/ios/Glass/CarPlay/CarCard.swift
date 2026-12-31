import CoreImage
import UIKit

/// Where the song is in its lyrics.
struct LyricMoment: Equatable {
    var line = ""
    var before: [String] = []
    var after: [String] = []
    /// Shown instead of lines ("instrumental"…).
    var note = ""
}

/// The picture Glass gives the car's Now Playing screen in place of the bare cover: the
/// lyrics as Glass sets them, over the album's colors, drawn again for every line.
///
/// CarPlay's own Now Playing screen belongs to iOS and any playing app gets it, but all
/// an app can put there is text, its buttons and this one picture. So the picture is
/// where the theme and the lyrics go.
///
/// It's drawn with Core Graphics and a software Core Image context, because the phone is
/// locked in a pocket when it matters and iOS stops background apps that use the GPU.
@MainActor
final class CarCard {
    static let side: CGFloat = 900
    private var backdrop: UIImage?
    private var backdropFor = ""
    private static let soft = CIContext(options: [.useSoftwareRenderer: true, .cacheIntermediates: false])

    func draw(_ m: LyricMoment, title: String, artist: String, cover: UIImage?, coverKey: String, tint: CarTint, bold: Bool, align: String) -> UIImage {
        let key = "\(coverKey)|\(cover == nil)|\(tint.hashValue)"
        if backdropFor != key {
            backdrop = Self.backdrop(cover: cover, tint: tint)
            backdropFor = key
        }
        let s = Self.side
        let box = CGRect(x: 0, y: 0, width: s, height: s)
        return Self.renderer(s).image { ctx in
            backdrop?.draw(in: box)
            let margin: CGFloat = 64
            // The song, small, at the top: the screen names it beside the picture too.
            let art = CGRect(x: margin, y: margin, width: 128, height: 128)
            if let cover {
                ctx.cgContext.saveGState()
                UIBezierPath(roundedRect: art, cornerRadius: 22).addClip()
                cover.draw(in: art)
                ctx.cgContext.restoreGState()
            }
            let ink = Self.color(tint.text)
            let left = cover == nil ? margin : art.maxX + 28
            let names = CGRect(x: left, y: art.minY + 20, width: s - margin - left, height: 44)
            Self.oneLine(title, font: Self.mono(34, .semibold), color: ink, in: names)
            Self.oneLine(artist, font: Self.mono(28, .regular), color: ink.withAlphaComponent(0.7), in: names.offsetBy(dx: 0, dy: 48))
            lyrics(m, tint: tint, bold: bold, align: align, in: CGRect(x: margin, y: art.maxY + 40, width: s - margin * 2, height: s - art.maxY - 40 - margin * 0.7))
        }
    }

    private func lyrics(_ m: LyricMoment, tint: CarTint, bold: Bool, align: String, in box: CGRect) {
        let ink = Self.color(tint.text), bright = Self.color(tint.current)
        let style = NSMutableParagraphStyle()
        style.alignment = align == "center" ? .center : align == "right" ? .right : .left
        style.lineBreakMode = .byWordWrapping
        func text(_ t: String, _ size: CGFloat, _ weight: UIFont.Weight, _ c: UIColor) -> NSAttributedString {
            NSAttributedString(string: t, attributes: [.font: Self.mono(size, weight), .foregroundColor: c, .paragraphStyle: style])
        }
        func height(_ t: NSAttributedString) -> CGFloat {
            ceil(t.boundingRect(with: CGSize(width: box.width, height: .greatestFiniteMagnitude), options: [.usesLineFragmentOrigin, .usesFontLeading], context: nil).height)
        }
        if m.line.isEmpty, m.after.isEmpty {
            let t = text(m.note.isEmpty ? "♪" : m.note, 46, .regular, ink.withAlphaComponent(0.75))
            let h = height(t)
            t.draw(with: CGRect(x: box.minX, y: box.midY - h / 2, width: box.width, height: h), options: [.usesLineFragmentOrigin, .usesFontLeading], context: nil)
            return
        }
        // As large as lets the line take at most half the room, words kept whole.
        let now = m.line.isEmpty ? "♪" : m.line
        var current = text(now, 76, bold ? .bold : .semibold, bright)
        for size in stride(from: CGFloat(76), through: 40, by: -6) {
            current = text(now, size, bold ? .bold : .semibold, bright)
            let longest = now.split(separator: " ").map { text(String($0), size, .bold, bright).size().width }.max() ?? 0
            if longest <= box.width, height(current) <= box.height * 0.5 { break }
        }
        let h = min(height(current), box.height * 0.62)
        let gap: CGFloat = 30
        // The line sits a little above the middle; the one before it fades out above.
        let before = m.before.last.map { text($0, 38, .regular, ink.withAlphaComponent(0.34)) }
        let beforeH = before.map { min(height($0), 96) } ?? 0
        var y = box.minY + min(max((box.height - h) * 0.3, beforeH + gap), 190)
        if let before { before.draw(with: CGRect(x: box.minX, y: y - gap - beforeH, width: box.width, height: beforeH), options: [.usesLineFragmentOrigin, .usesFontLeading, .truncatesLastVisibleLine], context: nil) }
        current.draw(with: CGRect(x: box.minX, y: y, width: box.width, height: h), options: [.usesLineFragmentOrigin, .usesFontLeading, .truncatesLastVisibleLine], context: nil)
        y += h + gap
        for (i, line) in m.after.prefix(4).enumerated() {
            let t = text(line, 44, .regular, ink.withAlphaComponent([0.66, 0.42, 0.24, 0.12][i]))
            let lh = height(t)
            if y + lh > box.maxY { break }
            t.draw(with: CGRect(x: box.minX, y: y, width: box.width, height: lh), options: [.usesLineFragmentOrigin, .usesFontLeading], context: nil)
            y += lh + gap * 0.75
        }
    }

    // MARK: the glass

    /// The cover far out of focus under the album's wash, dark enough to read on.
    private static func backdrop(cover: UIImage?, tint: CarTint) -> UIImage {
        let s = side, box = CGRect(x: 0, y: 0, width: s, height: s)
        return renderer(s).image { ctx in
            let cg = ctx.cgContext
            color(tint.base).withAlphaComponent(1).setFill()
            cg.fill(box)
            // Blurred small, drawn large: the same look for a fraction of the work.
            if let blurred = cover.flatMap({ blur($0) }) { blurred.draw(in: box.insetBy(dx: -s * 0.06, dy: -s * 0.06), blendMode: .normal, alpha: 0.5) }
            let space = CGColorSpaceCreateDeviceRGB()
            for (i, at) in [(0.16, 0.14), (0.92, 0.45), (0.3, 0.98)].enumerated() where i < tint.wash.count {
                let c = color(tint.wash[i])
                let stops = [c.withAlphaComponent(0.62).cgColor, c.withAlphaComponent(0.3).cgColor, c.withAlphaComponent(0).cgColor] as CFArray
                guard let g = CGGradient(colorsSpace: space, colors: stops, locations: [0, 0.5, 1]) else { continue }
                let p = CGPoint(x: at.0 * s, y: at.1 * s)
                cg.drawRadialGradient(g, startCenter: p, startRadius: 0, endCenter: p, endRadius: s * 0.75, options: [])
            }
            UIColor.black.withAlphaComponent(0.34).setFill()
            cg.fill(box)
        }
    }

    private static func blur(_ image: UIImage) -> UIImage? {
        let small = renderer(96).image { _ in image.draw(in: CGRect(x: 0, y: 0, width: 96, height: 96)) }
        guard let input = CIImage(image: small) else { return nil }
        let out = input.clampedToExtent().applyingGaussianBlur(sigma: 11).cropped(to: input.extent)
        return soft.createCGImage(out, from: input.extent).map { UIImage(cgImage: $0) }
    }

    private static func renderer(_ side: CGFloat) -> UIGraphicsImageRenderer {
        let f = UIGraphicsImageRendererFormat()
        f.scale = 1
        f.opaque = true
        f.preferredRange = .standard
        return UIGraphicsImageRenderer(size: CGSize(width: side, height: side), format: f)
    }

    private static func mono(_ size: CGFloat, _ weight: UIFont.Weight) -> UIFont { .monospacedSystemFont(ofSize: size, weight: weight) }

    private static func color(_ css: String) -> UIColor {
        guard let c = CarTint.rgba(css) else { return .white }
        return UIColor(red: c.r, green: c.g, blue: c.b, alpha: c.a)
    }

    private static func oneLine(_ t: String, font: UIFont, color: UIColor, in box: CGRect) {
        let style = NSMutableParagraphStyle()
        style.lineBreakMode = .byTruncatingTail
        (t as NSString).draw(in: box, withAttributes: [.font: font, .foregroundColor: color, .paragraphStyle: style])
    }
}

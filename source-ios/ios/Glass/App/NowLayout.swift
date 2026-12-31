import Observation
import SwiftUI

/// A way of holding an iPhone Duo. Now Playing can be arranged differently for each.
enum Posture: String, CaseIterable, Codable, Sendable {
    /// The outer screen: upright, and on its side (a tent on a table too).
    case folded, side
    /// The inner screen, flat.
    case open, openUpright
    /// The inner screen half folded: held like a book, stood on a table like a laptop.
    case book, table

    /// Now Playing's posture on a Duo with this much room. `fold`: the crease across it.
    static func of(_ size: CGSize, fold: Fold?) -> Posture {
        guard let fold else { return size.width > size.height ? .side : .folded }
        return fold.upright ? (fold.bent ? .book : .open) : (fold.bent ? .table : .openUpright)
    }

    var name: String {
        switch self {
        case .folded: "folded"
        case .side: "folded, on its side or as a tent"
        case .open: "open"
        case .openUpright: "open, upright"
        case .book: "half folded, like a book"
        case .table: "half folded, on a table"
        }
    }

    /// The same screen laid flat: what a half-folded one takes after.
    var flat: Posture {
        switch self {
        case .book: .open
        case .table: .openUpright
        default: self
        }
    }
}

/// One movable part of Now Playing.
enum NowPiece: String, CaseIterable, Codable, Identifiable, Sendable {
    case cover, title, seek, buttons, volume, panel, tabs, queue, visualizer, close, menu

    var id: Self { self }

    var name: String {
        switch self {
        case .cover: "cover"
        case .title: "title"
        case .seek: "seek bar"
        case .buttons: "buttons"
        case .volume: "volume"
        case .panel: "lyrics, queue, playlist"
        case .tabs: "lyrics and queue buttons"
        case .queue: "up next"
        case .visualizer: "visualizer"
        case .close: "close"
        case .menu: "menu"
        }
    }

    /// Always there and always this size: the ways out of the screen and back to arranging it.
    var fixed: Bool { self == .close || self == .menu }

    /// The smallest it's still usable at.
    var least: CGSize {
        switch self {
        case .cover: CGSize(width: 56, height: 56)
        case .title: CGSize(width: 120, height: 44)
        case .seek: CGSize(width: 150, height: 32)
        case .buttons: CGSize(width: 210, height: 44)
        case .volume: CGSize(width: 130, height: 44)
        case .panel, .queue: CGSize(width: 190, height: 120)
        case .tabs: CGSize(width: 200, height: 44)
        case .visualizer: CGSize(width: 100, height: 40)
        case .close, .menu: CGSize(width: 44, height: 44)
        }
    }

    /// The size it's added at.
    var usual: CGSize {
        switch self {
        case .cover: CGSize(width: 180, height: 180)
        case .title: CGSize(width: 240, height: 72)
        case .seek: CGSize(width: 260, height: 32)
        case .buttons: CGSize(width: 260, height: 72)
        case .volume: CGSize(width: 240, height: 44)
        case .panel, .queue: CGSize(width: 280, height: 240)
        case .tabs: CGSize(width: 360, height: 44)
        case .visualizer: CGSize(width: 280, height: 90)
        case .close, .menu: least
        }
    }
}

/// Where Now Playing's pieces are, as fractions of the screen; later ones lie on top.
struct NowLayout: Equatable, Codable, Sendable {
    struct Placed: Equatable, Codable, Identifiable, Sendable {
        var piece: NowPiece
        var x: Double, y: Double, w: Double, h: Double

        var id: NowPiece { piece }

        init(_ piece: NowPiece, _ r: CGRect, in size: CGSize) {
            self.piece = piece
            x = r.minX / size.width; y = r.minY / size.height
            w = r.width / size.width; h = r.height / size.height
        }

        /// In points, on a screen this big; whole on it and no smaller than it can be,
        /// whatever screen it was placed on.
        func frame(in size: CGSize) -> CGRect {
            let least = piece.least
            let w = piece.fixed ? least.width : min(max(self.w * size.width, least.width), size.width)
            let h = piece.fixed ? least.height : min(max(self.h * size.height, least.height), size.height)
            return CGRect(x: min(max(x * size.width, 0), max(size.width - w, 0)), y: min(max(y * size.height, 0), max(size.height - h, 0)), width: w, height: h)
        }
    }

    var pieces: [Placed]

    func has(_ p: NowPiece) -> Bool { pieces.contains { $0.piece == p } }

    /// With a piece moved or added (on top where `raise`).
    func placing(_ piece: NowPiece, _ r: CGRect, in size: CGSize, raise: Bool = false) -> NowLayout {
        var n = self
        let p = Placed(piece, r, in: size)
        if let i = n.pieces.firstIndex(where: { $0.piece == piece }) {
            if raise { n.pieces.remove(at: i); n.pieces.append(p) } else { n.pieces[i] = p }
        } else {
            n.pieces.append(p)
        }
        return n
    }

    func removing(_ piece: NowPiece) -> NowLayout { NowLayout(pieces: pieces.filter { $0.piece != piece }) }

    /// Something lies across the crease.
    func crosses(_ fold: Fold, in size: CGSize) -> Bool {
        pieces.contains { p in
            let f = p.frame(in: size)
            return fold.upright ? f.minX < fold.rect.midX && f.maxX > fold.rect.midX : f.minY < fold.rect.midY && f.maxY > fold.rect.midY
        }
    }
}

// MARK: Glass's own arrangements

extension NowLayout {
    /// How Glass arranges the pieces on a screen this big: with the panel (lyrics, queue…),
    /// or the cover and controls only. The start for your own arrangement. `foot`: how much
    /// of the bottom it leaves to the system's home indicator. `tabs`: the buttons for the
    /// panel are on this screen, not on the strip beside it.
    static func standard(_ size: CGSize, foot: CGFloat, fold: Fold?, tabs: Bool, coverOnly: Bool) -> NowLayout {
        var b = Builder(size: size)
        let w = size.width, h = size.height - foot, m: CGFloat = 20
        b.put(.close, CGRect(x: 8, y: 0, width: 44, height: 44))
        b.put(.menu, CGRect(x: w - 52, y: 0, width: 44, height: 44))
        if tabs, coverOnly { b.put(.tabs, CGRect(x: max((w - 400) / 2, 60), y: 0, width: min(400, w - 120), height: 44)) }
        if fold?.upright == true || fold == nil && w > h {
            // Two pages, the crease (or a gap) between them.
            let gap = fold.map { max($0.rect.width, 24) } ?? 24
            let left = fold.map { $0.rect.midX - gap / 2 - m } ?? (w - 2 * m - gap) * (coverOnly ? 0.5 : w < 640 ? 0.47 : 0.42)
            let page = CGRect(x: m, y: 44, width: left, height: h - 44 - 12)
            let other = CGRect(x: m + left + gap, y: 44, width: w - 2 * m - left - gap, height: h - 44 - 12)
            if coverOnly {
                // Both in the middle, the cover clear of the close button.
                b.put(.cover, square(in: CGRect(x: page.minX, y: 48, width: page.width, height: h - 96)))
                b.stack(in: CGRect(x: other.minX, y: 0, width: other.width, height: h), spacious: h > 520)
            } else {
                if tabs { b.put(.tabs, CGRect(x: other.minX, y: other.minY, width: other.width, height: 44)) }
                b.put(.panel, tabs ? CGRect(x: other.minX, y: other.minY + 52, width: other.width, height: other.height - 52) : other)
                if h > 480 {
                    let side = min(page.width, page.height - b.stackHeight(spacious: false) - 16)
                    b.put(.cover, CGRect(x: page.midX - side / 2, y: page.minY, width: side, height: side))
                    b.stack(in: CGRect(x: page.minX, y: page.minY + side + 16, width: page.width, height: page.height - side - 16), spacious: false)
                } else {
                    let side: CGFloat = 104, all = side + 14 + 32 + 10 + 60 + 10 + 44, y = page.minY + max((page.height - all) / 2, 0)
                    b.put(.cover, CGRect(x: page.minX, y: y, width: side, height: side))
                    b.put(.title, CGRect(x: page.minX + side + 14, y: y, width: page.width - side - 14, height: side))
                    b.put(.seek, CGRect(x: page.minX, y: y + side + 14, width: page.width, height: 32))
                    b.put(.buttons, CGRect(x: page.minX, y: y + side + 56, width: page.width, height: 60))
                    b.put(.volume, CGRect(x: page.minX, y: y + side + 126, width: page.width, height: 44))
                }
            }
        } else if w >= 560 {
            // Above and below.
            let bent = fold?.bent == true ? fold : nil
            if coverOnly {
                let stack = b.stackHeight(spacious: true)
                let top = bent?.rect.minY ?? min(h - stack - 48, h * 0.62), low = bent?.rect.maxY ?? top
                let from: CGFloat = tabs ? 56 : 16
                b.put(.cover, square(in: CGRect(x: 60, y: from, width: w - 120, height: top - from - 16)))
                b.stack(in: CGRect(x: m + 24, y: low + 8, width: w - 2 * m - 48, height: h - low - 24), spacious: true)
            } else {
                let top = bent?.rect.minY ?? h - 300, under = bent?.rect.maxY ?? top + 12
                let room = h - under - 12, art = min(w * 0.36, room - 60, 230), x = m + art + 22
                // In the middle of its half.
                let low = under + max((room - max(art, 180) - 54) / 2 - 8, 0)
                b.put(.panel, CGRect(x: m, y: 44, width: w - 2 * m, height: top - 44))
                b.put(.cover, CGRect(x: m, y: low + 8, width: art, height: art))
                b.put(.title, CGRect(x: x, y: low + 8, width: w - m - x, height: max(art - 120, 60)))
                b.put(.seek, CGRect(x: x, y: low + 8 + max(art - 120, 60) + 4, width: w - m - x, height: 32))
                b.put(.buttons, CGRect(x: x, y: low + 8 + max(art - 120, 60) + 44, width: w - m - x, height: 72))
                let y = min(low + 8 + max(art, 180) + 10, h - 52), half = tabs ? (w - 2 * m) * 0.62 : 0
                if tabs { b.put(.tabs, CGRect(x: m, y: y, width: half - 12, height: 44)) }
                b.put(.volume, CGRect(x: m + half, y: y, width: w - 2 * m - half, height: 44))
            }
        } else if coverOnly {
            let stack = b.stackHeight(spacious: false)
            let side = min(w - 2 * m, h - 52 - stack - 40)
            b.put(.cover, CGRect(x: (w - side) / 2, y: 52, width: side, height: side))
            b.stack(in: CGRect(x: m, y: 52 + side + 8, width: w - 2 * m, height: h - 52 - side - 16), spacious: false)
        } else {
            b.put(.close, CGRect(x: 8, y: 18, width: 44, height: 44))
            b.put(.menu, CGRect(x: w - 52, y: 18, width: 44, height: 44))
            b.put(.cover, CGRect(x: 56, y: 12, width: 56, height: 56))
            b.put(.title, CGRect(x: 122, y: 12, width: w - 122 - 56, height: 56))
            b.put(.seek, CGRect(x: 16, y: 74, width: w - 32, height: 32))
            b.put(.buttons, CGRect(x: 16, y: 108, width: w - 32, height: 54))
            b.put(.panel, CGRect(x: 16, y: 172, width: w - 32, height: h - 180))
        }
        return b.layout
    }

    private static func square(in r: CGRect) -> CGRect {
        let s = min(r.width, r.height)
        return CGRect(x: r.midX - s / 2, y: r.midY - s / 2, width: s, height: s)
    }

    private struct Builder {
        let size: CGSize
        var layout = NowLayout(pieces: [])

        mutating func put(_ p: NowPiece, _ r: CGRect) { layout = layout.placing(p, r, in: size) }

        private static func parts(_ spacious: Bool) -> [(NowPiece, CGFloat)] {
            [(.title, spacious ? 92 : 76), (.seek, 32), (.buttons, spacious ? 88 : 72), (.volume, 44)]
        }
        private static func gap(_ spacious: Bool) -> CGFloat { spacious ? 18 : 10 }

        func stackHeight(spacious: Bool) -> CGFloat {
            let p = Self.parts(spacious)
            return p.reduce(0) { $0 + $1.1 } + CGFloat(p.count - 1) * Self.gap(spacious)
        }

        /// Title, seek bar, buttons and volume, one under the other in the middle of `r`.
        mutating func stack(in r: CGRect, spacious: Bool) {
            var y = r.minY + max((r.height - stackHeight(spacious: spacious)) / 2, 0)
            for (p, h) in Self.parts(spacious) {
                put(p, CGRect(x: r.minX, y: y, width: r.width, height: h))
                y += h + Self.gap(spacious)
            }
        }
    }
}

// MARK: yours

/// Your arrangements of Now Playing on an iPhone Duo, one for each way of holding it
/// (with the panel, and with the cover and controls only), and which of the two each
/// way of holding it shows. Kept on this iPhone.
@Observable
@MainActor
final class NowLayouts {
    static let shared = NowLayouts()

    private struct Saved: Codable {
        var layouts: [String: NowLayout] = [:]
        var coverOnly: Set<String> = []
    }

    private static let key = "nowLayouts"
    private var saved: Saved
    /// What `undo` goes back to, newest last: an arrangement as it was (nil: Glass's own).
    private var past: [(key: String, layout: NowLayout?)] = []
    /// What's being arranged now, for the tools beside it.
    var editing: Editing?

    struct Editing: Equatable {
        var posture: Posture
        var coverOnly: Bool
        var layout: NowLayout
        var size: CGSize
    }

    private init() {
        saved = UserDefaults.standard.data(forKey: Self.key).flatMap { try? JSONDecoder().decode(Saved.self, from: $0) } ?? Saved()
    }

    private func save() { UserDefaults.standard.set(try? JSONEncoder().encode(saved), forKey: Self.key) }

    private static func key(_ p: Posture, _ coverOnly: Bool) -> String { p.rawValue + (coverOnly ? ".cover" : "") }

    /// Your own arrangement, if you made one. Half folded, a screen with none of its own
    /// keeps its flat one where nothing of that would lie across the crease.
    func layout(_ p: Posture, coverOnly: Bool, size: CGSize, fold: Fold?) -> NowLayout? {
        if let l = saved.layouts[Self.key(p, coverOnly)] { return l }
        guard p != p.flat, let fold, let l = saved.layouts[Self.key(p.flat, coverOnly)], !l.crosses(fold, in: size) else { return nil }
        return l
    }

    func set(_ p: Posture, coverOnly: Bool, _ layout: NowLayout?) {
        let k = Self.key(p, coverOnly)
        past.append((k, saved.layouts[k]))
        if past.count > 50 { past.removeFirst() }
        saved.layouts[k] = layout
        save()
    }

    /// Yours, for either of what this way of holding it shows.
    func isOwn(_ p: Posture, coverOnly: Bool? = nil) -> Bool {
        if let coverOnly { return saved.layouts[Self.key(p, coverOnly)] != nil }
        return isOwn(p, coverOnly: false) || isOwn(p, coverOnly: true)
    }

    /// Back to Glass's own, for one way of holding it.
    func forget(_ p: Posture) {
        for c in [false, true] where isOwn(p, coverOnly: c) { set(p, coverOnly: c, nil) }
    }

    var canUndo: Bool { past.contains { $0.key == editing.map { Self.key($0.posture, $0.coverOnly) } } }

    /// The last change to the arrangement on screen.
    func undo() {
        guard let e = editing, let i = past.lastIndex(where: { $0.key == Self.key(e.posture, e.coverOnly) }) else { return }
        let back = past.remove(at: i)
        saved.layouts[back.key] = back.layout
        save()
    }

    /// The cover and controls only. A half-folded screen goes with the same one laid flat.
    func coverOnly(_ p: Posture) -> Bool { saved.coverOnly.contains(p.flat.rawValue) }

    func setCoverOnly(_ p: Posture, _ on: Bool) {
        guard coverOnly(p) != on else { return }
        if on { saved.coverOnly.insert(p.flat.rawValue) } else { saved.coverOnly.remove(p.flat.rawValue) }
        save()
    }

    /// Puts a piece on the screen that's being arranged: in free room, or the middle.
    func add(_ piece: NowPiece) {
        guard let e = editing else { return }
        let want = CGSize(width: min(piece.usual.width, e.size.width - 32), height: min(piece.usual.height, e.size.height - 32))
        let taken = e.layout.pieces.map { $0.frame(in: e.size) }
        var spot = CGRect(x: (e.size.width - want.width) / 2, y: (e.size.height - want.height) / 2, width: want.width, height: want.height)
        search: for y in stride(from: 16, through: e.size.height - want.height - 8, by: 12) {
            for x in stride(from: 16, through: e.size.width - want.width - 8, by: 12) {
                let r = CGRect(x: x, y: y, width: want.width, height: want.height)
                if !taken.contains(where: { $0.intersects(r) }) { spot = r; break search }
            }
        }
        set(e.posture, coverOnly: e.coverOnly, e.layout.placing(piece, spot, in: e.size, raise: true))
    }
}

// MARK: the store's side

extension Store {
    /// Now Playing shows the cover and controls only, without the lyrics, queue and so on.
    /// An iPhone Duo remembers it for each way of holding it; elsewhere it lasts while Now
    /// Playing is open.
    var coverOnly: Bool {
        get { posture.map { NowLayouts.shared.coverOnly($0) } ?? coverOnlyHere }
        set { if let posture { NowLayouts.shared.setCoverOnly(posture, newValue) } else { coverOnlyHere = newValue } }
    }

    /// Now Playing's lyrics, queue, playlist or devices.
    func show(_ pane: NowPlayingPane) {
        nowPlayingView = pane
        // Your own screen with the cover may have a panel too.
        if coverOnly, pieces?.contains(.panel) != true { withAnimation(.easeInOut(duration: 0.3)) { coverOnly = false } }
    }

    /// Opens Now Playing at one of them.
    func open(_ pane: NowPlayingPane) {
        show(pane)
        nowPlayingOpen = true
    }

    /// The same from the pane's own button: pressed again while it shows, it's put away.
    func toggle(_ pane: NowPlayingPane) {
        if isShown(pane) {
            withAnimation(.easeInOut(duration: 0.3)) { coverOnly.toggle() }
        } else {
            show(pane)
        }
    }

    func isShown(_ pane: NowPlayingPane) -> Bool { nowPlayingView == pane && (pieces?.contains(.panel) ?? !coverOnly) }
}

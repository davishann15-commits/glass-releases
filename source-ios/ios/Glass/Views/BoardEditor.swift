import SwiftUI

/// Arranging Now Playing on an iPhone Duo: every piece can be dragged, and the one you
/// touched last resized by its handles or taken away. Pieces catch on the screen's edges
/// and middle, the crease and each other. Each change is kept as it's made; the tools
/// beside it (`ArrangeTools`) add pieces, undo and go back to Glass's own.
struct BoardEditor: View {
    @GlassAccent private var accent
    let layout: NowLayout
    let size: CGSize
    let fold: Fold?
    let change: (NowLayout) -> Void

    /// The arrangement under the finger, until it's let go.
    @State private var draft: NowLayout?
    @State private var picked: NowPiece?
    @State private var held: (piece: NowPiece, frame: CGRect)?
    @State private var guides: [Guide] = []
    @State private var hint = true
    /// A finger is down; however the drag ends, letting go is noticed.
    @GestureState private var touching = false

    var body: some View {
        let shown = draft ?? layout
        ZStack(alignment: .topLeading) {
            Color.clear.contentShape(Rectangle()).onTapGesture { picked = nil }
            if let fold { crease(fold) }
            ForEach(shown.pieces) { p in
                let f = p.frame(in: size)
                PieceView(piece: p.piece, size: f.size, pull: .constant(0), close: {})
                    .frame(width: f.width, height: f.height)
                    .allowsHitTesting(false)
                    .accessibilityHidden(true)
                    .overlay { grip(p.piece, f) }
                    .offset(x: f.minX, y: f.minY)
            }
            ForEach(guides, id: \.self) { g in
                Rectangle().fill(accent.opacity(0.8))
                    .frame(width: g.upright ? 1 : size.width, height: g.upright ? size.height : 1)
                    .offset(x: g.upright ? g.at : 0, y: g.upright ? 0 : g.at)
                    .allowsHitTesting(false)
            }
            // Over every piece, whichever they belong to.
            if let picked, let f = shown.pieces.first(where: { $0.piece == picked })?.frame(in: size) {
                handles(picked, f)
                tag(picked, f)
            }
            if hint {
                Text("drag a piece to move it, its handles to resize it")
                    .gFont(12).foregroundStyle(Look.shared.foreground)
                    .padding(.horizontal, 14).padding(.vertical, 8)
                    .background(Capsule().fill(Look.shared.background).overlay(Capsule().strokeBorder(accent.opacity(0.6))))
                    .padding(.bottom, 14)
                    .frame(width: size.width, height: size.height, alignment: .bottom)
                    .allowsHitTesting(false)
                    .transition(.opacity)
            }
        }
        .frame(width: size.width, height: size.height, alignment: .topLeading)
        .coordinateSpace(name: "board")
        .background { Color.black.opacity(0.25).ignoresSafeArea().allowsHitTesting(false) }
        .environment(\.visualizerApart, shown.has(.visualizer))
        .onChange(of: touching) { _, on in if !on, let held { drop(held.piece) } }
        .task {
            try? await Task.sleep(for: .seconds(4))
            withAnimation { hint = false }
        }
        // A piece that was just added is the one to place.
        .onChange(of: layout.pieces.map(\.piece)) { old, new in
            if let added = new.first(where: { !old.contains($0) }) { picked = added }
        }
    }

    private func crease(_ fold: Fold) -> some View {
        let r = fold.rect, thick = max(fold.upright ? r.width : r.height, 2)
        return Rectangle().fill(accent.opacity(0.1))
            .frame(width: fold.upright ? thick : size.width, height: fold.upright ? size.height : thick)
            .offset(x: fold.upright ? r.midX - thick / 2 : 0, y: fold.upright ? 0 : r.midY - thick / 2)
            .allowsHitTesting(false)
    }

    /// A piece's outline, and dragging it.
    private func grip(_ piece: NowPiece, _ f: CGRect) -> some View {
        let on = picked == piece
        return RoundedRectangle(cornerRadius: 8, style: .continuous)
            .fill(accent.opacity(on ? 0.1 : 0.001))
            .overlay {
                RoundedRectangle(cornerRadius: 8, style: .continuous)
                    .strokeBorder(on ? accent : Look.shared.foreground.opacity(0.35), style: StrokeStyle(lineWidth: on ? 1.5 : 1, dash: on ? [] : [4, 4]))
            }
            .contentShape(Rectangle())
            .gesture(DragGesture(minimumDistance: 0, coordinateSpace: .named("board"))
                .onChanged { v in
                    guard hold(piece, f), let from = held?.frame, moving(v) else { return }
                    let s = Snap(size: size, fold: fold, others: others(piece)).moved(from.offsetBy(dx: v.translation.width, dy: v.translation.height))
                    follow(piece, s)
                }
                .updating($touching) { _, on, _ in on = true })
            .accessibilityElement()
            .accessibilityIdentifier("piece-\(piece.rawValue)")
            .accessibilityLabel(piece.name)
            .accessibilityValue("\(Int(f.width)) by \(Int(f.height)), \(Int(f.minX)) from the left, \(Int(f.minY)) from the top")
            .accessibilityAddTraits(on ? .isSelected : [])
            .accessibilityAction { picked = piece }
            .accessibilityAction(named: "Move left") { nudge(piece, f.offsetBy(dx: -24, dy: 0)) }
            .accessibilityAction(named: "Move right") { nudge(piece, f.offsetBy(dx: 24, dy: 0)) }
            .accessibilityAction(named: "Move up") { nudge(piece, f.offsetBy(dx: 0, dy: -24)) }
            .accessibilityAction(named: "Move down") { nudge(piece, f.offsetBy(dx: 0, dy: 24)) }
            .accessibilityAction(named: "Larger") { if !piece.fixed { nudge(piece, f.insetBy(dx: -12, dy: -12)) } }
            .accessibilityAction(named: "Smaller") { if !piece.fixed { nudge(piece, f.insetBy(dx: 12, dy: 12)) } }
            .accessibilityAction(named: "Remove") { remove(piece) }
    }

    /// What the picked piece is, and taking it away.
    private func tag(_ piece: NowPiece, _ f: CGRect) -> some View {
        HStack(spacing: 0) {
            Text(piece.name).gFont(11).foregroundStyle(Look.shared.foreground).lineLimit(1).fixedSize().padding(.leading, 12)
            if piece.fixed {
                Color.clear.frame(width: 12, height: 28)
            } else {
                Button { remove(piece) } label: {
                    Image(systemName: "xmark.circle.fill").font(.system(size: 15)).foregroundStyle(accent).frame(width: 38, height: 34).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Remove \(piece.name)")
            }
        }
        .frame(height: 28)
        .background(Capsule().fill(Look.shared.background))
        .overlay(Capsule().strokeBorder(accent, lineWidth: 1))
        // Above the piece, else under it, else inside its top; whole on the screen.
        .modifier(Keep(x: f.midX, y: f.minY >= 40 ? f.minY - 22 : f.maxY + 40 <= size.height ? f.maxY + 22 : f.minY + 24, width: size.width))
        .opacity(held == nil ? 1 : 0)
    }

    private func handles(_ piece: NowPiece, _ f: CGRect) -> some View {
        // While one is held, the ones it was taken with.
        ForEach(piece.fixed ? [] : Handle.on(held?.frame ?? f), id: \.self) { h in
            Circle().fill(Look.shared.foreground)
                .overlay(Circle().strokeBorder(accent, lineWidth: 2))
                .frame(width: 14, height: 14)
                .frame(width: 36, height: 36)
                .contentShape(Rectangle())
                .gesture(DragGesture(minimumDistance: 0, coordinateSpace: .named("board"))
                    .onChanged { v in
                        guard hold(piece, f), let from = held?.frame, moving(v) else { return }
                        follow(piece, Snap(size: size, fold: fold, others: others(piece)).resized(from, by: v.translation, h, piece))
                    }
                    .updating($touching) { _, on, _ in on = true })
                .offset(x: f.minX + f.width * h.x - 18, y: f.minY + f.height * h.y - 18)
                .accessibilityHidden(true)
        }
    }

    // MARK: moving

    private func others(_ piece: NowPiece) -> [CGRect] { layout.pieces.filter { $0.piece != piece }.map { $0.frame(in: size) } }

    /// Takes hold of a piece; false while another one is held.
    private func hold(_ piece: NowPiece, _ f: CGRect) -> Bool {
        if let held { return held.piece == piece }
        held = (piece, f)
        picked = piece
        hint = false
        Haptic.tick()
        return true
    }

    /// More than a tap (which only picks a piece).
    private func moving(_ v: DragGesture.Value) -> Bool { draft != nil || hypot(v.translation.width, v.translation.height) > 4 }

    private func follow(_ piece: NowPiece, _ s: Snap.Result) {
        draft = layout.placing(piece, s.rect, in: size)
        if s.guides != guides {
            if s.guides.contains(where: { !guides.contains($0) }) { Haptic.tick() }
            guides = s.guides
        }
    }

    private func drop(_ piece: NowPiece) {
        guard held?.piece == piece else { return }
        held = nil
        guides = []
        if let d = draft, d != layout, let f = d.pieces.first(where: { $0.piece == piece })?.frame(in: size) {
            change(layout.placing(piece, f, in: size, raise: true))
        }
        draft = nil
    }

    private func nudge(_ piece: NowPiece, _ to: CGRect) {
        picked = piece
        change(layout.placing(piece, to, in: size))
    }

    private func remove(_ piece: NowPiece) {
        guard !piece.fixed else { return }
        picked = nil
        withAnimation(.easeOut(duration: 0.2)) { change(layout.removing(piece)) }
    }
}

/// Centered at a point, but never past the screen's sides.
private struct Keep: ViewModifier {
    let x: CGFloat, y: CGFloat, width: CGFloat
    @State private var own: CGSize = .zero
    func body(content: Content) -> some View {
        content
            .onGeometryChange(for: CGSize.self) { $0.size } action: { own = $0 }
            .offset(x: min(max(x - own.width / 2, 4), max(width - own.width - 4, 4)), y: y - own.height / 2)
    }
}

/// A line a piece has caught on.
struct Guide: Hashable { var upright: Bool; var at: CGFloat }

/// Where a piece is pulled from to resize it: a corner, or on a low one its sides.
struct Handle: Hashable {
    var x: CGFloat, y: CGFloat

    static func on(_ f: CGRect) -> [Handle] {
        f.height >= 64
            ? [Handle(x: 0, y: 0), Handle(x: 1, y: 0), Handle(x: 0, y: 1), Handle(x: 1, y: 1)]
            : [Handle(x: 0, y: 0.5), Handle(x: 1, y: 0.5), Handle(x: 0.5, y: 1)]
    }
}

/// Catches a moving piece's edges and middle on the screen's margins and middle, the
/// crease, and the other pieces (in line with them, or a gap away).
struct Snap {
    struct Result { var rect: CGRect; var guides: [Guide] }

    let size: CGSize
    let fold: Fold?
    let others: [CGRect]
    private static let reach: CGFloat = 6, margin: CGFloat = 20, gap: CGFloat = 12

    /// What an edge or a middle can catch on. `low`: the left or top edge; `high`: the other.
    private struct Lines { var low: [CGFloat], mid: [CGFloat], high: [CGFloat] }

    private func lines(_ upright: Bool) -> Lines {
        let all = upright ? size.width : size.height
        let spans = others.map { upright ? ($0.minX, $0.midX, $0.maxX) : ($0.minY, $0.midY, $0.maxY) }
        var l = Lines(low: [Self.margin], mid: [all / 2], high: [all - Self.margin])
        for (a, m, b) in spans {
            l.low += [a, b + Self.gap]
            l.mid.append(m)
            l.high += [b, a - Self.gap]
        }
        if let fold, fold.upright == upright {
            let (a, b) = upright ? (fold.rect.minX, fold.rect.maxX) : (fold.rect.minY, fold.rect.maxY)
            l.low.append(b)
            l.high.append(a)
            // The middle of each page.
            l.mid += [a / 2, (b + all) / 2]
        }
        return l
    }

    private static func nearest(_ v: CGFloat, _ to: [CGFloat]) -> CGFloat? {
        to.min { abs($0 - v) < abs($1 - v) }.flatMap { abs($0 - v) <= reach ? $0 : nil }
    }

    func moved(_ r: CGRect) -> Result {
        var r = r
        var guides: [Guide] = []
        func shift(_ low: CGFloat, _ length: CGFloat, _ upright: Bool) -> CGFloat {
            let l = lines(upright)
            let tries: [(CGFloat, CGFloat)] = [(low, 0), (low + length / 2, 1), (low + length, 2)].compactMap { v, k in
                Self.nearest(v, k == 0 ? l.low : k == 1 ? l.mid : l.high).map { ($0 - v, $0) }
            }
            guard let best = tries.min(by: { abs($0.0) < abs($1.0) }) else { return 0 }
            guides.append(Guide(upright: upright, at: best.1))
            return best.0
        }
        r.origin.x += shift(r.minX, r.width, true)
        r.origin.y += shift(r.minY, r.height, false)
        r.origin.x = min(max(r.minX, 0), max(size.width - r.width, 0))
        r.origin.y = min(max(r.minY, 0), max(size.height - r.height, 0))
        return Result(rect: r, guides: guides)
    }

    func resized(_ r: CGRect, by t: CGSize, _ h: Handle, _ piece: NowPiece) -> Result {
        var guides: [Guide] = []
        let least = piece.least
        /// One side pulled: the edge that moves, caught or not, within the screen.
        func pull(_ low: CGFloat, _ high: CGFloat, _ by: CGFloat, _ side: CGFloat, _ least: CGFloat, _ upright: Bool) -> (CGFloat, CGFloat) {
            guard side != 0.5 else { return (low, high) }
            let l = lines(upright), all = upright ? size.width : size.height
            let v = (side == 0 ? low : high) + by
            let c = Self.nearest(v, side == 0 ? l.low : l.high)
            if let c { guides.append(Guide(upright: upright, at: c)) }
            let to = min(max(c ?? v, 0), all)
            return side == 0 ? (min(to, high - least), high) : (low, max(to, low + least))
        }
        let (x0, x1) = pull(r.minX, r.maxX, t.width, h.x, least.width, true)
        let (y0, y1) = pull(r.minY, r.maxY, t.height, h.y, least.height, false)
        guard piece == .cover else { return Result(rect: CGRect(x: x0, y: y0, width: x1 - x0, height: y1 - y0), guides: guides) }
        // A cover stays square, from the corner across from the one that's pulled.
        let wide = h.x == 0 ? r.maxX : size.width - r.minX, tall = h.y == 0 ? r.maxY : size.height - r.minY
        let side = min(max(x1 - x0, y1 - y0), wide, tall)
        let s = CGRect(x: h.x == 0 ? r.maxX - side : r.minX, y: h.y == 0 ? r.maxY - side : r.minY, width: side, height: side)
        return Result(rect: s, guides: guides.filter { g in [s.minX, s.maxX, s.minY, s.maxY].contains { abs($0 - g.at) < 0.5 } })
    }
}

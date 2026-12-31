import SwiftUI

/// How Now Playing's two parts (the controls and the pane: lyrics, queue, playlist,
/// devices) share the screen it's on.
enum Spread: Equatable {
    /// Portrait phone: the controls at the top, compact, the pane below.
    case stack
    /// A folded iPhone Duo's outer screen, short with a strip at its side: one line
    /// carries the cover, title and the buttons that otherwise have a bar of their own.
    case brief
    /// Portrait phone with the large artwork: controls only. (Wide screens have pieces for
    /// that: `NowLayout.standard`.)
    case art
    /// Side by side: the controls' width, and the space to the pane. An upright crease
    /// runs down that space.
    case side(page: CGFloat, gap: CGFloat)
    /// A tall, wide screen (a Duo unfolded upright): the pane above, the controls below
    /// in reach of the thumbs. Stood half folded on a table, the pane has the half that
    /// faces you (`stage`) and the controls the half that lies flat.
    case deck(stage: CGFloat?, gap: CGFloat)

    /// Now Playing's side margin.
    var margin: CGFloat {
        switch self {
        case .side, .deck, .art: 20
        case .stack, .brief: 16
        }
    }

    var isSide: Bool { if case .side = self { true } else { false } }
    var isDeck: Bool { if case .deck = self { true } else { false } }
    /// The pane has only the half of the screen that faces you.
    var isStage: Bool { if case .deck(.some, _) = self { true } else { false } }

    /// The top bar's height; `brief` has none.
    static let bar: CGFloat = 44

    /// The spread for a window this big (inside its safe area).
    static func of(_ size: CGSize, roomy: Bool, strip: Bool, fold: Fold?, coverOnly: Bool) -> Spread {
        if let fold, fold.upright {
            // The same pages bent or flat, so nothing jumps as the phone is folded.
            let gap = max(fold.rect.width, 24)
            return .side(page: max(fold.rect.midX - gap / 2 - 20, 160), gap: gap)
        }
        if let fold {
            return fold.bent ? .deck(stage: max(fold.rect.minY - bar, 120), gap: fold.rect.height) : .deck(stage: nil, gap: 20)
        }
        if size.width > size.height || roomy && size.width > 700 {
            return .side(page: min(size.width * 0.42, 460), gap: 24)
        }
        if size.width >= 560 { return .deck(stage: nil, gap: 20) }
        if coverOnly { return .art }
        return strip ? .brief : .stack
    }
}

/// Puts the controls and the pane where the spread has them. They stay the same views
/// from one spread to the next, so they glide there and the pane keeps its place.
struct SpreadLayout: Layout {
    var spread: Spread

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        proposal.replacingUnspecifiedDimensions()
    }

    func placeSubviews(in b: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        guard subviews.count == 2 else { return }
        let controls = subviews[0], pane = subviews[1]
        func put(_ v: LayoutSubview, x: CGFloat = 0, y: CGFloat = 0, width: CGFloat, height: CGFloat) {
            v.place(at: CGPoint(x: b.minX + x, y: b.minY + y), anchor: .topLeading, proposal: ProposedViewSize(width: max(width, 0), height: max(height, 0)))
        }
        func controlsHeight() -> CGFloat { controls.sizeThatFits(ProposedViewSize(width: b.width, height: nil)).height }
        switch spread {
        case .art:
            put(controls, width: b.width, height: b.height)
            put(pane, y: b.height, width: b.width, height: 0)
        case .stack, .brief:
            let h = controlsHeight()
            put(controls, width: b.width, height: h)
            put(pane, y: h + 10, width: b.width, height: b.height - h - 10)
        case let .side(page, gap):
            put(controls, width: page, height: b.height)
            put(pane, x: page + gap, width: b.width - page - gap, height: b.height)
        case let .deck(stage, gap):
            let top = stage ?? (b.height - controlsHeight() - gap)
            put(pane, width: b.width, height: top)
            put(controls, y: top + gap, width: b.width, height: b.height - top - gap)
        }
    }
}

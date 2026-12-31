import SwiftUI

/// Where a folding iPhone's crease crosses a view, in the view's own coordinates. It's
/// there whenever the screen can bend, flat or not, so a layout can sit the same way on
/// both sides of it before and after the phone is bent.
struct Fold: Equatable, Sendable {
    /// The crease, with the room controls should leave around it.
    var rect: CGRect
    /// It runs top to bottom (held like a book), not side to side (stood on a table).
    var upright: Bool
    /// The phone is partly folded now.
    var bent: Bool
}

extension GeometryProxy {
    /// The crease across this view: an unfolded iPhone Duo's. Nil on everything else,
    /// and on the Duo's own outer screen.
    var fold: Fold? {
        guard #available(iOS 27.1, *) else { return nil }
        guard let r = reservedRegions(kind: .division, options: .includeInactive).first, size.width > 0, size.height > 0 else { return nil }
        let upright = r.frame.height > r.frame.width
        // Beside this view, not across it.
        let across = upright ? r.frame.midX > 1 && r.frame.midX < size.width - 1 : r.frame.midY > 1 && r.frame.midY < size.height - 1
        return across ? Fold(rect: r.frame, upright: upright, bent: r.isActive) : nil
    }

    /// The corner kept for the front camera, whose hole is in the screen itself, in this
    /// view's coordinates; only where the view reaches it (it's outside the safe area). On
    /// iPhone Duo's outer screen it's the top of the strip, or with the phone on its side
    /// the strip's top or bottom.
    var camera: CGRect? {
        guard #available(iOS 27.1, *) else { return nil }
        let all = reservedRegions(kind: .occlusion, options: .includeInactive).map(\.frame)
        return all.dropFirst().reduce(all.first) { $0?.union($1) }
    }

    /// How far up from this view's bottom edge the camera reaches, when it's down there.
    var cameraBelow: CGFloat {
        guard let camera, camera.midY > size.height / 2 else { return 0 }
        return size.height - camera.minY
    }
}

extension EnvironmentValues {
    /// The side of the screen the system keeps its clock and signal on, in a strip from
    /// top to bottom (an iPhone Duo). Glass puts its tabs there too (`StripBar`), so the
    /// rest of the screen is the page. Nil where there's no such strip.
    @Entry var strip: HorizontalEdge? = nil
    /// Now Playing's pane is on the upper half of a Duo standing half folded: what's worth
    /// seeing from across the table, not the small print.
    @Entry var stage = false
    /// The visualizer is a piece of its own on the screen, so the lyrics don't draw theirs.
    @Entry var visualizerApart = false
}

extension View {
    /// Keeps `\.strip` up to date below here.
    @ViewBuilder func followsStrip() -> some View {
        if #available(iOS 27.1, *) { modifier(StripReader()) } else { self }
    }
}

@available(iOS 27.1, *)
private struct StripReader: ViewModifier {
    @Environment(\.toolbarVerticalEdge) private var edge
    func body(content: Content) -> some View { content.environment(\.strip, edge) }
}

extension View {
    /// A sheet that opens half high and can be pulled up all the way.
    func halfSheet() -> some View { modifier(HalfSheet()) }
}

/// While its top is below a Duo's clock and camera, it has its whole width; higher (pulled
/// all the way up, or lifted by the keyboard) it keeps clear of the strip, as any page does.
private struct HalfSheet: ViewModifier {
    @State private var below = true

    func body(content: Content) -> some View {
        content
            .ignoresSafeArea(.container, edges: below ? .horizontal : [])
            .background {
                // The whole sheet, whatever its content keeps clear of.
                Color.clear
                    .onGeometryChange(for: Bool.self) { $0.frame(in: .global).minY > 170 && $0.camera == nil } action: { below = $0 }
                    .ignoresSafeArea()
            }
            .presentationDetents([.medium, .large])
    }
}

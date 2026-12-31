import SwiftUI

/// Now Playing as an arrangement of pieces (`NowLayout`): yours, on an iPhone Duo, and on
/// any wide screen the cover and controls on their own.
struct Board: View {
    @Environment(Store.self) private var store
    let layout: NowLayout
    let size: CGSize
    @Binding var pull: CGFloat
    let close: () -> Void

    var body: some View {
        ZStack(alignment: .topLeading) {
            // Between the pieces, too, a pull down closes Now Playing.
            Color.clear.contentShape(Rectangle()).modifier(PullDown(y: $pull, done: close))
            ForEach(layout.pieces) { p in
                if p.piece != .visualizer || store.settings?.visualizer == true {
                    let f = p.frame(in: size)
                    PieceView(piece: p.piece, size: f.size, pull: $pull, close: close)
                        .frame(width: f.width, height: f.height)
                        .offset(x: f.minX, y: f.minY)
                }
            }
        }
        .frame(width: size.width, height: size.height, alignment: .topLeading)
        .environment(\.visualizerApart, layout.has(.visualizer))
    }
}

/// One piece, filling the room it has been given.
struct PieceView: View {
    @Environment(Store.self) private var store
    let piece: NowPiece
    let size: CGSize
    @Binding var pull: CGFloat
    let close: () -> Void

    var body: some View {
        switch piece {
        case .cover:
            let side = min(size.width, size.height)
            Cover(side: side, pull: $pull)
                .frame(width: side, height: side)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        case .title:
            SongTitle(size: min(max((size.height - 36) / 1.3, 14), max(size.width / 10, 14), 44), heart: size.width >= 150, brief: size.height < 70)
                .minimumScaleFactor(0.6)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
                .contentShape(Rectangle())
                .modifier(HorizontalSwipe(left: { store.core.next() }, right: { store.core.previous() }, threshold: 60))
                .modifier(PullDown(y: $pull, simultaneous: true, done: close))
        case .seek:
            SeekRail().frame(maxHeight: .infinity)
        case .buttons:
            Transport(size: min(size.height, size.width / 3.4, 150)).frame(maxHeight: .infinity)
        case .volume:
            HStack(spacing: 4) {
                VolumeRail()
                IconButton(icon: "hifispeaker.2", size: 17, on: !(store.playback?.here ?? true), label: "Devices") { store.show(.devices) }
            }
            .frame(maxHeight: .infinity)
        case .panel:
            PaneContent().environment(\.stage, size.height < 300)
        case .tabs:
            PanePicker().frame(maxHeight: .infinity)
        case .queue:
            QueuePane(embedded: false)
        case .visualizer:
            VisualizerView().allowsHitTesting(false)
        case .close:
            CloseButton(close: close)
        case .menu:
            SongMenu()
        }
    }
}

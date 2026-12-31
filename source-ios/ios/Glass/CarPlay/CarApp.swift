import CarPlay
import SwiftUI
import UIKit

/// Glass as a CarPlay audio app (`com.apple.developer.carplay-audio`): Apple's own
/// screens, filled with Glass's things. Now Playing carries the lyrics as its picture
/// (`CarCard`) and buttons for like, shuffle, repeat, lyrics and playlists, with the
/// queue behind its Up Next button; the tabs are Listen, Lyrics and Up Next.
///
/// Apple grants that entitlement to a paid developer account that asks for it, and no
/// install without it shows any of this: `CarDisplays` is what every phone gets. Apple's
/// rules for apps it approves also say no lyrics on the car's screen; Glass isn't in the
/// App Store, and `lyrics` below takes them out in one place for anyone who needs that.
@MainActor
final class CarApp: NSObject, @preconcurrency CPNowPlayingTemplateObserver {
    static let lyrics = true

    private let interface: CPInterfaceController
    private let listen = CPListTemplate(title: "Listen", sections: [])
    private let words = CPListTemplate(title: "Lyrics", sections: [])
    private let next = CPListTemplate(title: "Up Next", sections: [])
    private let tabs: CPTabBarTemplate
    private var open = true
    private var shown = (line: "", song: "", lists: [String](), queue: [String](), buttons: "")
    private var ticking: Task<Void, Never>?

    private var store: Store? { Store.shared }

    init(_ interface: CPInterfaceController) {
        self.interface = interface
        listen.tabTitle = "Listen"
        listen.tabImage = UIImage(systemName: "music.note.list")
        words.tabTitle = "Lyrics"
        words.tabImage = UIImage(systemName: "quote.bubble")
        next.tabTitle = "Up Next"
        next.tabImage = UIImage(systemName: "list.bullet")
        listen.emptyViewTitleVariants = ["Your library is loading"]
        words.emptyViewTitleVariants = ["No lyrics for this song"]
        next.emptyViewTitleVariants = ["Nothing up next"]
        tabs = CPTabBarTemplate(templates: Self.lyrics ? [listen, words, next] : [listen, next])
        super.init()
        let now = CPNowPlayingTemplate.shared
        now.add(self)
        now.isUpNextButtonEnabled = true
        now.upNextTitle = "Queue"
        now.isAlbumArtistButtonEnabled = false
        interface.setRootTemplate(tabs, animated: false, completion: nil)
        if Self.lyrics { store?.showsLyrics(true) }
        store?.glimpseQueue()
        watch()
        if store?.playback?.item != nil { showNowPlaying(animated: false) }
    }

    func close() {
        guard open else { return }
        open = false
        ticking?.cancel()
        CPNowPlayingTemplate.shared.remove(self)
        if Self.lyrics { store?.showsLyrics(false) }
    }

    // MARK: following the player

    private func watch() {
        guard open, let store else { return }
        withObservationTracking {
            refresh(store)
        } onChange: { [weak self] in
            Task { @MainActor in self?.watch() }
        }
    }

    private func refresh(_ store: Store) {
        let song = store.playback?.item?.uri ?? ""
        if song != shown.song { store.glimpseQueue() }
        if song.hasPrefix("spotify:") { store.wantSaved(song) }
        let lists = store.carLists
        let keys = lists.prefix(40).map(\.uri) + [store.playback?.contextUri ?? ""]
        if keys != shown.lists {
            shown.lists = keys
            listen.updateSections(listenSections(lists))
        }
        let queue = (store.queue?.next ?? []).prefix(20).map(\.uri)
        if queue != shown.queue {
            shown.queue = queue
            next.updateSections([CPListSection(items: queueRows(store))])
        }
        let buttons = "\(song)|\(store.isSaved(song))|\(store.theme?.accent ?? "")"
        if buttons != shown.buttons {
            shown.buttons = buttons
            CPNowPlayingTemplate.shared.updateNowPlayingButtons(nowPlayingButtons(store, song))
        }
        shown.song = song
        followLyrics(store)
    }

    // MARK: Now Playing

    /// Five at most, in this order.
    private func nowPlayingButtons(_ store: Store, _ song: String) -> [CPNowPlayingButton] {
        var all: [CPNowPlayingButton] = []
        if song.hasPrefix("spotify:track:") {
            all.append(CPNowPlayingImageButton(image: Self.symbol(store.isSaved(song) ? "heart.fill" : "heart")) { _ in store.toggleSaved(song) })
        }
        all.append(CPNowPlayingShuffleButton { _ in store.core.setShuffle(on: !(store.playback?.shuffle ?? false)) })
        all.append(CPNowPlayingRepeatButton { _ in store.core.cycleRepeat() })
        if Self.lyrics {
            all.append(CPNowPlayingImageButton(image: Self.symbol("quote.bubble")) { [weak self] _ in self?.go(to: self?.words) })
        }
        all.append(CPNowPlayingImageButton(image: Self.symbol("music.note.list")) { [weak self] _ in self?.go(to: self?.listen) })
        return all
    }

    func nowPlayingTemplateUpNextButtonTapped(_ nowPlayingTemplate: CPNowPlayingTemplate) { go(to: next) }

    /// Back to the tabs, on this one.
    private func go(to tab: CPListTemplate?) {
        guard let tab else { return }
        tabs.select(tab)
        interface.popToRootTemplate(animated: true, completion: nil)
    }

    private func showNowPlaying(animated: Bool = true) {
        guard interface.topTemplate !== CPNowPlayingTemplate.shared else { return }
        interface.pushTemplate(CPNowPlayingTemplate.shared, animated: animated, completion: nil)
    }

    // MARK: Listen

    private func listenSections(_ lists: [LibItem]) -> [CPListSection] {
        func rows(_ kinds: [LibKind]) -> [CPListItem] {
            lists.filter { kinds.contains($0.kind) }.prefix(max(CPListTemplate.maximumItemCount / 2, 6)).map { row($0) }
        }
        let playlists = rows([.likedSongs, .playlist]), albums = rows([.album])
        return [("Playlists", playlists), ("Albums", albums)].filter { !$0.1.isEmpty }.map { CPListSection(items: $0.1, header: $0.0, sectionIndexTitle: nil) }
    }

    private func row(_ l: LibItem) -> CPListItem {
        let row = CPListItem(text: l.title, detailText: l.subtitle, image: l.kind == .likedSongs ? tile("heart.fill") : tile("music.note"))
        row.isPlaying = store?.isPlayingContext(l.uri) ?? false
        row.handler = { [weak self] _, done in
            self?.store?.start(list: l.uri)
            self?.showNowPlaying()
            done()
        }
        if l.kind != .likedSongs { picture(l.image, on: row) }
        return row
    }

    private func picture(_ url: String?, on row: CPListItem) {
        guard let url, !url.isEmpty else { return }
        Task { @MainActor in
            if let image = await ImageCache.shared.load(url, px: 192) { row.setImage(image) }
        }
    }

    // MARK: Up Next

    private func queueRows(_ store: Store) -> [CPListItem] {
        (store.queue?.next ?? []).prefix(20).map { r in
            let row = CPListItem(text: r.title, detailText: r.artists.map(\.name).joined(separator: ", "), image: tile("music.note"))
            row.handler = { [weak self] _, done in
                store.playQueued(r.uri)
                self?.showNowPlaying()
                done()
            }
            picture(r.image, on: row)
            return row
        }
    }

    // MARK: Lyrics

    /// The line being sung at the top and what follows under it. Tapping a line plays from it.
    private func followLyrics(_ store: Store) {
        ticking?.cancel()
        guard Self.lyrics else { return }
        guard let m = store.lyrics, m.state == .found, !m.lines.isEmpty else {
            if shown.line != "none" {
                shown.line = "none"
                words.updateSections([])
            }
            return
        }
        let offset = m.globalOffsetMs + m.songOffsetMs
        let timed = m.timing != .plain
        let pos = Int64(store.position()) + offset
        let at = timed ? (m.lines.lastIndex { Int64($0.startMs) <= pos + 150 } ?? -1) : 0
        if shown.line != "\(m.key)|\(at)" {
            shown.line = "\(m.key)|\(at)"
            let from = max(at, 0)
            let items = m.lines[from...].prefix(min(CPListTemplate.maximumItemCount, 12)).enumerated().map { i, l in
                let row = CPListItem(text: l.text.isEmpty ? "♪" : l.text, detailText: nil, image: timed && i == 0 && at >= 0 ? tile("waveform") : nil)
                if timed {
                    row.handler = { _, done in
                        store.core.seek(positionMs: UInt64(max(Int64(l.startMs) - offset, 0)))
                        done()
                    }
                }
                return row
            }
            words.updateSections([CPListSection(items: items)])
        }
        guard timed, store.isPlaying, at + 1 < m.lines.count else { return }
        let wait = max(Double(Int64(m.lines[at + 1].startMs) - pos) / 1000 - 0.1, 0.05)
        ticking = Task { [weak self] in
            try? await Task.sleep(for: .seconds(wait))
            if !Task.isCancelled, let self, self.open, let store = self.store { self.followLyrics(store) }
        }
    }

    // MARK: pictures

    private static func symbol(_ name: String) -> UIImage {
        UIImage(systemName: name, withConfiguration: UIImage.SymbolConfiguration(pointSize: 18, weight: .semibold)) ?? UIImage()
    }

    /// A symbol on a tile in the colors of the moment, where a cover would be.
    private func tile(_ name: String) -> UIImage {
        let look = Look.shared
        let accent = UIColor(look.album.flatMap { Color(css: $0.accent) } ?? look.accent)
        let side = min(max(CPListItem.maximumImageSize.width, 44), 120)
        return UIGraphicsImageRenderer(size: CGSize(width: side, height: side)).image { _ in
            accent.withAlphaComponent(0.32).setFill()
            UIBezierPath(roundedRect: CGRect(x: 0, y: 0, width: side, height: side), cornerRadius: side * 0.18).fill()
            let s = Self.symbol(name).withTintColor(.white, renderingMode: .alwaysOriginal)
            let k = side * 0.44 / max(s.size.width, s.size.height)
            let size = CGSize(width: s.size.width * k, height: s.size.height * k)
            s.draw(in: CGRect(x: (side - size.width) / 2, y: (side - size.height) / 2, width: size.width, height: size.height))
        }
    }
}

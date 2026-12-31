import XCTest

/// Now Playing's playlist pane (scrolled to the song that's playing; songs swipe
/// right to join the queue) and Local Files' other devices (browse one, pick songs,
/// get them), on the demo's sample data. Screenshots go to $GLASS_SHOTS like GlassUITests'.
final class PolishUITests: XCTestCase {
    var app: XCUIApplication!

    override func setUp() {
        continueAfterFailure = false
    }

    private func launch(_ args: [String]) {
        app = XCUIApplication()
        app.launchArguments = ["-demo"] + args
        app.launch()
    }

    private func shot(_ name: String) {
        let s = XCUIScreen.main.screenshot()
        let a = XCTAttachment(screenshot: s)
        a.name = name
        a.lifetime = .keepAlways
        add(a)
        if let dir = ProcessInfo.processInfo.environment["GLASS_SHOTS"] {
            try? s.pngRepresentation.write(to: URL(fileURLWithPath: dir).appendingPathComponent("\(name).png"))
        }
    }

    private func text(_ s: String) -> XCUIElement {
        app.staticTexts.containing(NSPredicate(format: "label CONTAINS %@", s)).firstMatch
    }

    func testPlaylistPaneFollowsTheSongAndSwipesRightToQueue() {
        // The 14th of the playlist's 15 songs is playing.
        launch(["-route", "nowplaying", "-pane", "playlist", "-demoTrack", "13"])
        let playing = app.staticTexts["Morning Light"].firstMatch
        XCTAssertTrue(playing.waitForExistence(timeout: 20))
        sleep(2)
        shot("polish-1-playlist-pane")
        XCTAssertTrue(playing.isHittable, "the pane opens on the song that's playing")
        XCTAssertFalse(app.staticTexts["Bloom"].firstMatch.isHittable, "not at the top")

        // Swipe a song right, as in Spotify: it joins the queue.
        let row = app.staticTexts["Coastline"].firstMatch
        XCTAssertTrue(row.isHittable)
        let from = row.coordinate(withNormalizedOffset: CGVector(dx: 0.2, dy: 0.5))
        from.press(forDuration: 0.05, thenDragTo: from.withOffset(CGVector(dx: 220, dy: 0)), withVelocity: .slow, thenHoldForDuration: 0.1)
        XCTAssertTrue(text("Added to queue").waitForExistence(timeout: 5), "swiping right queues it")
        shot("polish-2-swiped-right")
    }

    func testBrowseAnotherDeviceAndGetSongs() {
        launch(["-route", "local"])
        let device = app.buttons.containing(NSPredicate(format: "label CONTAINS 'Arch Desktop'")).firstMatch
        XCTAssertTrue(device.waitForExistence(timeout: 20), "the other device shows in Local Files")
        XCTAssertTrue(text("Davis's MacBook Air has an older Glass").exists, "one that can't share says which needs updating")
        shot("polish-3-local-devices")
        device.tap()
        let song = app.buttons.containing(NSPredicate(format: "label CONTAINS 'Stay With Me'")).firstMatch
        XCTAssertTrue(song.waitForExistence(timeout: 10), "its songs are listed")
        XCTAssertTrue(text("on this iPhone").exists, "songs already here are marked")
        song.tap()
        app.buttons.containing(NSPredicate(format: "label CONTAINS 'Sparkle'")).firstMatch.tap()
        XCTAssertTrue(text("2 songs").waitForExistence(timeout: 3))
        shot("polish-4-device-picked")
        app.buttons["Get 2 songs"].firstMatch.tap()
        XCTAssertTrue(text("Getting 2 songs from Arch Desktop").waitForExistence(timeout: 5))
    }

    /// The bottom bar takes the theme: a colored preset, then the bar photographed.
    func testBottomBarFollowsTheTheme() {
        launch(["-route", "settings"])
        let search = app.textFields["Search in Settings"].firstMatch
        XCTAssertTrue(search.waitForExistence(timeout: 20))
        search.tap()
        search.typeText("theme")
        search.typeText("\n")
        let customize = app.buttons.matching(NSPredicate(format: "label == 'Customize'")).allElementsBoundByIndex.first { $0.frame.width > 0 }
        XCTAssertNotNil(customize)
        customize?.tap()
        let rose = app.buttons["Preset rose"].firstMatch
        XCTAssertTrue(rose.waitForExistence(timeout: 5))
        rose.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
        sleep(1)
        app.buttons["Done"].firstMatch.tap()
        app.buttons["library"].firstMatch.tap()
        sleep(2)
        shot("polish-5-bar-rose")
        // Back to the default theme for the other tests.
        app.buttons["settings"].firstMatch.tap()
        let again = app.buttons.matching(NSPredicate(format: "label == 'Customize'")).allElementsBoundByIndex.first { $0.frame.width > 0 }
        again?.tap()
        let glass = app.buttons["Preset glass"].firstMatch
        if glass.waitForExistence(timeout: 5) { glass.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap() }
        sleep(1)
    }

    /// A Spotify Free account: Glass opens and browses as for anyone; a song from Spotify
    /// says it needs Premium instead of playing. (The demo has no account to log out of.)
    /// An account Spotify gives no keys for Glass's own player (`-playsElsewhere`, with
    /// the device its music moved to, or none): the notice says why, and what to do.
    func testAccountThatPlaysElsewhereIsTold() {
        launch(["-playsElsewhere"])
        let alert = app.alerts["Spotify won't play this account inside Glass"]
        XCTAssertTrue(alert.waitForExistence(timeout: 20))
        XCTAssertTrue(alert.staticTexts.containing(NSPredicate(format: "label CONTAINS %@", "open Spotify on this iPhone, come back")).firstMatch.exists)
        XCTAssertTrue(alert.buttons["Open Spotify"].exists)
        shot("polish-5-plays-elsewhere")
        alert.buttons["Not now"].tap()
        XCTAssertTrue(alert.waitForNonExistence(timeout: 5))
        XCTAssertTrue(app.buttons["Play"].waitForExistence(timeout: 5), "the song that waited is let go")
        app.terminate()

        launch(["-playsElsewhere", "Kitchen iPad"])
        let told = app.alerts["Spotify won't play this account inside Glass"]
        XCTAssertTrue(told.waitForExistence(timeout: 20))
        XCTAssertTrue(told.staticTexts.containing(NSPredicate(format: "label CONTAINS %@", "now plays on Kitchen iPad, with Glass as its remote")).firstMatch.exists)
        XCTAssertFalse(told.buttons["Open Spotify"].exists)
        told.buttons["OK"].tap()
        XCTAssertTrue(told.waitForNonExistence(timeout: 5))
    }

    func testFreeAccountBrowses() {
        launch(["-demoFree", "-route", "playlist"])
        let song = app.staticTexts["Golden Hour"].firstMatch
        XCTAssertTrue(song.waitForExistence(timeout: 20), "the playlist opens")
        XCTAssertTrue(text("playing needs Spotify Premium").waitForExistence(timeout: 10), "the player bar says why nothing from Spotify plays")
        let row = app.staticTexts.matching(NSPredicate(format: "label == 'Golden Hour'")).allElementsBoundByIndex.first { $0.frame.minY > 150 && $0.frame.minY < 650 }
        XCTAssertNotNil(row, "a row of the playlist")
        row?.tap()
        XCTAssertTrue(text("needs Spotify Premium").waitForExistence(timeout: 5), "tapping a song says it needs Premium")
        shot("polish-6-free-account")
    }
}

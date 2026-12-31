import XCTest

/// Now Playing with the cover and controls only (every device), and arranging it by hand
/// (iPhone Duo: skipped elsewhere; works however the simulator is folded or turned).
/// `-nowLayouts x` hides any arrangement kept from before.
final class NowLayoutUITests: XCTestCase {
    private var app: XCUIApplication!

    override func setUp() {
        continueAfterFailure = false
        // Tests start upright: TEST_RUNNER_GLASS_TURN=left or right for xcodebuild turns it
        // (but not an open Duo).
        switch ProcessInfo.processInfo.environment["GLASS_TURN"] {
        case "left": XCUIDevice.shared.orientation = .landscapeLeft
        case "right": XCUIDevice.shared.orientation = .landscapeRight
        default: break
        }
    }

    private func launch(_ args: [String], clean: Bool = true) {
        app = XCUIApplication()
        app.launchArguments = ["-demo", "-route", "nowplaying", "-pane", "lyrics"] + (clean ? ["-nowLayouts", "x"] : []) + args
        app.launch()
    }

    private func shot(_ name: String) {
        let a = XCTAttachment(screenshot: app.screenshot())
        a.name = name
        add(a)
    }

    private func eventually(_ what: String, _ secs: TimeInterval = 6, file: StaticString = #filePath, line: UInt = #line, _ ok: () -> Bool) {
        let end = Date().addingTimeInterval(secs)
        while Date() < end { if ok() { return }; usleep(200_000) }
        XCTFail("never happened: \(what)", file: file, line: line)
    }

    private func button(_ label: String) -> XCUIElement { app.buttons.matching(NSPredicate(format: "label ==[c] %@", label)).firstMatch }

    private func tap(_ e: XCUIElement, file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertTrue(e.waitForExistence(timeout: 10), "didn't appear: \(e)", file: file, line: line)
        usleep(400_000)
        e.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
    }

    private func piece(_ name: String) -> XCUIElement { app.descendants(matching: .any).matching(identifier: "piece-\(name)").firstMatch }

    /// From a point of a piece (0…1 across and down), measured from the piece: an open
    /// Duo's app doesn't start where its first screen does.
    private func drag(_ e: XCUIElement, _ at: CGPoint = CGPoint(x: 0.5, y: 0.5), by d: CGSize) {
        let from = e.coordinate(withNormalizedOffset: CGVector(dx: at.x, dy: at.y))
        from.press(forDuration: 0.1, thenDragTo: from.withOffset(CGVector(dx: d.width, dy: d.height)), withVelocity: .slow, thenHoldForDuration: 0.3)
        usleep(500_000)
    }

    private func needsADuo() throws {
        let model = ProcessInfo.processInfo.environment["SIMULATOR_MODEL_IDENTIFIER"] ?? ""
        try XCTSkipUnless(model == "iPhone19,4", "arranging is for iPhone Duo; this is \(model)")
    }

    /// Any of the demo song's lines.
    private var lyrics: XCUIElement {
        app.buttons.matching(NSPredicate(format: "label IN %@", ["drifting softly past the moon", "Leave the radio on low", "Golden on the garden wall", "hear the quiet after all"])).firstMatch
    }
    /// The lyrics button: on a Duo's strip, or with the others above the panel.
    private var tab: XCUIElement { app.buttons.matching(NSPredicate(format: "label == 'lyrics' OR label == 'Hide the lyrics'")).firstMatch }
    /// The cover, big or as the small one beside the title.
    private var cover: XCUIElement { app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Artwork. Show' OR label == 'Show the artwork'")).firstMatch }

    /// The cover and the lit button both leave only the cover and controls, and bring the
    /// lyrics back.
    func testCoverAndControlsOnly() {
        launch([])
        XCTAssertTrue(lyrics.waitForExistence(timeout: 15))
        tap(cover)
        eventually("the cover alone") { !self.lyrics.exists }
        XCTAssertTrue(button("Pause").exists || button("Play").exists)
        shot("cover-only")
        tap(tab)
        eventually("the lyrics back") { self.lyrics.exists }
        tap(tab)
        eventually("the cover alone, from the lit button") { !self.lyrics.exists }
        tap(cover)
        eventually("the lyrics back, from the cover") { self.lyrics.exists }
    }

    func testArranging() throws {
        try needsADuo()
        launch(["-coverOnly", "-arrange"])
        let art = piece("cover"), title = piece("title")
        XCTAssertTrue(art.waitForExistence(timeout: 15))
        XCTAssertFalse(button("undo").isEnabled)

        // A tap only picks it.
        let first = title.frame
        title.coordinate(withNormalizedOffset: CGVector(dx: 0.4, dy: 0.5)).tap()
        XCTAssertTrue(button("Remove title").waitForExistence(timeout: 3))
        XCTAssertEqual(title.frame.minY, first.minY, accuracy: 1)

        // Moved, as far as the finger went (or to what it caught on nearby).
        drag(title, by: CGSize(width: 0, height: -44))
        XCTAssertEqual(title.frame.minY, first.minY - 44, accuracy: 10)
        XCTAssertEqual(title.frame.width, first.width, accuracy: 1)

        // Resized from a corner; a cover stays square.
        let big = art.frame
        art.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
        usleep(400_000)
        drag(art, CGPoint(x: 1, y: 1), by: CGSize(width: -70, height: -70))
        XCTAssertEqual(art.frame.width, big.width - 70, accuracy: 10)
        XCTAssertEqual(art.frame.width, art.frame.height, accuracy: 1)
        XCTAssertEqual(art.frame.minX, big.minX, accuracy: 1)
        shot("arranging")

        // Nothing goes off the screen.
        drag(piece("volume"), by: CGSize(width: 0, height: 900))
        XCTAssertLessThanOrEqual(piece("volume").frame.maxY, app.frame.maxY + 1)

        // Taken away, and back.
        piece("volume").coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
        tap(button("Remove volume"))
        eventually("no volume") { !self.piece("volume").exists }
        tap(button("undo"))
        eventually("the volume again") { self.piece("volume").exists }

        // Something added.
        tap(button("Add a piece"))
        tap(button("visualizer"))
        eventually("a visualizer") { self.piece("visualizer").exists }

        // With a panel of its own, the buttons at the side change what's in it and stay here.
        tap(button("Add a piece"))
        tap(button("lyrics, queue, playlist"))
        eventually("a panel") { self.piece("panel").exists }
        tap(button("done"))
        eventually("the lyrics, in the panel") { self.lyrics.exists }
        tap(button("queue"))
        eventually("the queue, in the panel") { self.app.staticTexts["Next in queue"].exists }
        XCTAssertTrue(app.buttons["Artwork. Show the queue"].exists, "still the screen with the cover")
        shot("own-arrangement")
        tap(button("More options"))
        tap(button("Arrange this screen"))
        eventually("arranging again") { self.piece("panel").exists }

        tap(button("Back to Glass's own arrangement"))
        eventually("as it was") { abs(art.frame.width - big.width) < 1 && abs(title.frame.minY - first.minY) < 1 && !self.piece("visualizer").exists }
        tap(button("done"))
        eventually("done") { !self.piece("cover").exists && self.tab.exists }
    }

    /// An arrangement is there the next time, and only where it was made.
    func testArrangementIsKept() throws {
        try needsADuo()
        launch(["-coverOnly", "-arrange"])
        let title = piece("title")
        XCTAssertTrue(title.waitForExistence(timeout: 15))
        let first = title.frame
        drag(title, by: CGSize(width: 0, height: -44))
        let moved = title.frame
        XCTAssertLessThan(moved.minY, first.minY - 30)
        tap(button("done"))
        app.terminate()

        launch(["-coverOnly", "-arrange"], clean: false)
        XCTAssertTrue(title.waitForExistence(timeout: 15))
        eventually("kept") { abs(title.frame.minY - moved.minY) < 1 }
        tap(button("Arrange the screen with the lyrics"))
        eventually("the lyrics' own") { self.piece("panel").exists }
        XCTAssertFalse(button("Back to Glass's own arrangement").isEnabled)
        tap(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Arrange the' AND label != 'Arrange the screen with the lyrics'")).firstMatch)
        tap(button("Back to Glass's own arrangement"))
        eventually("Glass's own again") { abs(title.frame.minY - first.minY) < 1 }
        tap(button("done"))
        tap(tab)
        eventually("the lyrics' screen, as it starts") { self.lyrics.exists }
    }
}

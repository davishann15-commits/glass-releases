import XCTest

/// Glass in a car without CarPlay's entitlement: the lyrics card for the car's Now
/// Playing screen (`-car` stands in for a car, `-carCard` shows the card on the phone)
/// and the settings for it. The widgets and the car itself are checked by hand
/// (docs/VALIDATION.md).
final class CarUITests: XCTestCase {
    private var app: XCUIApplication!

    override func setUp() { continueAfterFailure = false }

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

    /// The card follows the song: a new picture for a new line.
    func testTheLyricsCardFollowsTheSong() {
        launch(["-car", "-carCard", "-lyrics", "word", "-demoAt", "63000", "-viz"])
        let card = app.images["car card"]
        XCTAssertTrue(card.waitForExistence(timeout: 15), "there are lyrics, so the car gets the card")
        let first = card.value as? String
        XCTAssertFalse((first ?? "").isEmpty)
        shot("car-card")
        let moved = expectation(for: NSPredicate { _, _ in (card.value as? String) != first }, evaluatedWith: nil)
        wait(for: [moved], timeout: 12)
    }

    /// Turned off, or with no lyrics, the cover stays.
    func testNoCardWithoutLyrics() {
        launch(["-car", "-carCard", "-lyrics", "none", "-viz"])
        XCTAssertFalse(app.images["car card"].waitForExistence(timeout: 6))
    }

    func testCarSettings() {
        launch(["-route", "settings"])
        let search = app.textFields["Search in Settings"].firstMatch
        XCTAssertTrue(search.waitForExistence(timeout: 15))
        search.tap()
        search.typeText("now playing screen")
        let card = app.switches["Lyrics on the Now Playing screen"].firstMatch
        XCTAssertTrue(card.waitForExistence(timeout: 5))
        XCTAssertEqual(card.value as? String, "1", "on to begin with")
        shot("settings-car")
    }
}

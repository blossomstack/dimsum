import XCTest

/// Walks every screen against a test server and saves a screenshot of each.
/// Run with a server at DIMSUM_TEST_SERVER (default http://localhost:18096) started by
/// apple/test-server.sh, whose owner is "Owner" with code 123456;
/// screenshots go to DIMSUM_SHOTS (default /tmp/dimsum-ui).
final class Tour: XCTestCase {
    private let app = XCUIApplication()
    private var dir: URL!

    override func setUp() {
        continueAfterFailure = false
        let env = ProcessInfo.processInfo.environment
        dir = URL(fileURLWithPath: env["DIMSUM_SHOTS"] ?? "/tmp/dimsum-ui")
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        app.launchArguments = ["-server", env["DIMSUM_TEST_SERVER"] ?? "http://localhost:18096", "-subtitleLanguage", ""]
        app.launch()
    }

    private func shot(_ name: String) {
        sleep(1)
        try? XCUIScreen.main.screenshot().pngRepresentation.write(to: dir.appendingPathComponent("\(name).png"))
    }

    private func button(containing text: String) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "label CONTAINS %@", text)).firstMatch
    }

    private func button(beginningWith text: String) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", text)).firstMatch
    }

    private func tap(_ element: XCUIElement, _ what: String = "") {
        XCTAssertTrue(element.waitForExistence(timeout: 10), "missing \(what.isEmpty ? element.debugDescription : what)")
        element.tap()
    }

    func testTour() {
        app.signInAsOwner()
        XCTAssertTrue(app.staticTexts["Continue Watching"].waitForExistence(timeout: 15))
        sleep(1)
        shot("01-watch")

        tap(app.buttons.matching(NSPredicate(format: "label CONTAINS 'Paper Boats'")).firstMatch, "Paper Boats card")
        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label == 'Resume'")).firstMatch.waitForExistence(timeout: 10))
        shot("02-detail")

        tap(app.buttons["Subtitles"].firstMatch, "Subtitles picker")
        tap(app.buttons["English"].firstMatch, "English subtitles")
        tap(app.buttons["From Start"], "From Start")
        sleep(5)
        shot("03-player-subtitles")
        app.terminate()

        app.launch()
        // The Continue Watching row loads after launch and moves everything below it.
        XCTAssertTrue(app.staticTexts["Continue Watching"].waitForExistence(timeout: 15))
        sleep(1)
        tap(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Shows'")).firstMatch, "Shows library")
        let inShows = app.navigationBars["Shows"].waitForExistence(timeout: 10)
        XCTAssertTrue(inShows, "Shows library page")
        tap(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Night Garden'")).firstMatch, "Night Garden")
        let season2 = app.staticTexts["Season 2"].waitForExistence(timeout: 10)
        shot("04-show")
        XCTAssertTrue(season2, "show page")

        tap(app.tabBars.buttons["Listen"], "Listen tab")
        XCTAssertTrue(app.staticTexts["Quiet Hours"].waitForExistence(timeout: 10))
        shot("05-albums")
        tap(app.buttons["Artists"], "Artists")
        shot("06-artists")
        tap(button(containing: "Lumen"), "Lumen")
        let first = button(containing: "First Light"), later = button(containing: "Quiet Hours")
        XCTAssertTrue(first.waitForExistence(timeout: 10), "Lumen's older album")
        XCTAssertLessThan(first.frame.minX + first.frame.minY * 10, later.frame.minX + later.frame.minY * 10, "albums by release date")
        shot("07-artist")
        tap(later, "album")
        XCTAssertTrue(app.staticTexts["Tidewater Records"].waitForExistence(timeout: 10), "label")
        XCTAssertTrue(app.staticTexts.matching(NSPredicate(format: "label CONTAINS 'March' AND label CONTAINS '2021'")).firstMatch.exists, "release date")
        tap(app.buttons["Shuffle"].firstMatch, "Shuffle")
        sleep(2)
        shot("08-album-playing")
        tap(button(beginningWith: "Now Playing"), "now playing bar")
        XCTAssertTrue(app.staticTexts["Up Next"].waitForExistence(timeout: 10))
        XCTAssertTrue(app.staticTexts["Quiet Hours · 2021"].exists, "album and year")
        shot("09-now-playing")
        app.swipeDown(velocity: .fast)

        // A compilation shows each track's artist; a two-disc album has disc headers.
        tap(app.tabBars.buttons["Listen"], "Listen tab")
        tap(app.tabBars.buttons["Listen"], "Listen tab, back to the top")
        tap(app.buttons["Albums"], "Albums")
        tap(button(containing: "Harbour Sessions"), "compilation")
        XCTAssertTrue(app.staticTexts["Okra Ensemble"].waitForExistence(timeout: 10), "track artist")
        shot("10-compilation")
        app.navigationBars.buttons.firstMatch.tap()
        tap(button(containing: "Long Weekend"), "two-disc album")
        XCTAssertTrue(app.staticTexts["Disc 2"].waitForExistence(timeout: 10), "disc header")
        shot("11-two-discs")
        app.navigationBars.buttons.firstMatch.tap()
        tap(button(containing: "Glass Rooms"), "hi-res album")
        XCTAssertTrue(app.staticTexts["Hi-Res"].waitForExistence(timeout: 10), "hi-res badge")
        XCTAssertTrue(app.staticTexts["24-bit/96 kHz"].exists, "bit depth and rate")
        shot("12-hi-res")
        tap(app.buttons["Mira"], "album artist")
        XCTAssertTrue(app.navigationBars["Mira"].waitForExistence(timeout: 10), "artist page")

        tap(app.tabBars.buttons["Search"], "Search tab")
        let field = app.searchFields.firstMatch
        tap(field, "search field")
        field.typeText("night")
        XCTAssertTrue(app.staticTexts["Shows"].waitForExistence(timeout: 10))
        shot("13-search")

        // Changing server with screens and music still loaded used to crash.
        app.terminate()
        app.launch()
        XCTAssertTrue(app.staticTexts["Continue Watching"].waitForExistence(timeout: 15))
        tap(app.tabBars.buttons["Listen"], "Listen tab")
        tap(app.buttons.matching(NSPredicate(format: "label CONTAINS 'Quiet Hours'")).firstMatch, "album")
        tap(app.buttons["Play"].firstMatch, "Play album")
        tap(app.tabBars.buttons["Settings"], "Settings tab")
        tap(app.buttons["Change server"], "Change server")
        XCTAssertTrue(app.staticTexts["Connect to your Dimsum server"].waitForExistence(timeout: 10), "connect screen")
        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Dimsum'")).firstMatch.waitForExistence(timeout: 15), "found server")
        shot("14-change-server")
    }

    /// Plays the last episode of season 1 through; the first of season 2 should follow.
    /// Check the server afterwards: the first is watched and the second has a position.
    func testNextEpisodeFollows() {
        app.signInAsOwner()
        XCTAssertTrue(app.staticTexts["Continue Watching"].waitForExistence(timeout: 15))
        sleep(1)
        tap(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Night Garden'")).firstMatch, "Roots in Continue Watching")
        tap(app.buttons["Play"].firstMatch, "Play")
        sleep(120)
        shot("15-next-episode")
    }
}

extension XCUIApplication {
    /// Signed in as the owner, switching viewer if someone else is.
    func signInAsOwner() {
        let picker = staticTexts["Who's watching?"]
        let tabs = tabBars.firstMatch
        for _ in 0..<15 where !picker.exists && !tabs.exists { sleep(1) }
        if !picker.exists {
            tabs.buttons["Settings"].tap()
            if staticTexts["Owner"].waitForExistence(timeout: 3) {
                tabs.buttons.firstMatch.tap()
                return
            }
            buttons["Switch Viewer"].tap()
            XCTAssertTrue(picker.waitForExistence(timeout: 10))
        }
        buttons.matching(NSPredicate(format: "label CONTAINS 'Owner'")).firstMatch.tap()
        let field = secureTextFields["Owner code"]
        XCTAssertTrue(field.waitForExistence(timeout: 5))
        field.typeText("123456\n")
        XCTAssertTrue(tabBars.firstMatch.waitForExistence(timeout: 10), "signed in")
    }
}

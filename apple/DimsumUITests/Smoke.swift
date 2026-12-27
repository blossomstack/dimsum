import XCTest

/// The short loop for iterating (apple/ui-test.sh ios): sign in, home, a film's page and back.
/// Only uses what every home screen has, a card for the part-watched Paper Boats.
final class Smoke: XCTestCase {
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

    func testSmoke() {
        app.signInAsOwner()
        XCTAssertTrue(app.buttons["Resume"].waitForExistence(timeout: 15), "home")
        shot("s1-home")
        // The Movies shelf opens a film's page; Up Next cards play.
        let card = app.buttons.matching(NSPredicate(format: "label CONTAINS 'Paper Boats' AND label CONTAINS '2021'")).firstMatch
        for _ in 0..<6 where !card.isHittable { app.swipeUp() }
        card.tap()
        let subtitles = app.buttons["Subtitles"].firstMatch
        XCTAssertTrue(subtitles.waitForExistence(timeout: 10), "detail page")
        shot("s2-detail")
        app.navigationBars.buttons.firstMatch.tap()
        XCTAssertTrue(card.waitForExistence(timeout: 10), "back home")
        XCTAssertFalse(subtitles.exists, "detail page closed")
        shot("s3-back")
    }
}

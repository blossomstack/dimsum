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
        let movies = app.staticTexts["Movies"].firstMatch
        for _ in 0..<6 where !(movies.exists && movies.isHittable && movies.frame.maxY < app.frame.height - 240) {
            app.swipeUp()
        }
        let y = min((movies.frame.maxY + 80) / app.frame.height, 0.78)
        let right = app.coordinate(withNormalizedOffset: CGVector(dx: 0.9, dy: y))
        let left = app.coordinate(withNormalizedOffset: CGVector(dx: 0.1, dy: y))
        let card = app.buttons.matching(identifier: "film:Paper Boats").firstMatch
        let visible = app.frame.insetBy(dx: 20, dy: 120)
        for _ in 0..<10 where !(card.exists && visible.contains(CGPoint(x: card.frame.midX, y: card.frame.midY))) {
            right.press(forDuration: 0.02, thenDragTo: left, withVelocity: .fast, thenHoldForDuration: 0)
        }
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

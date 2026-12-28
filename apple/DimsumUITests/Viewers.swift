import XCTest

/// The owner lets a viewer see one registered folder; that viewer sees only it.
final class Viewers: XCTestCase {
    private let app = XCUIApplication()

    private func shot(_ name: String) {
        sleep(1)
        let dir = URL(fileURLWithPath: ProcessInfo.processInfo.environment["DIMSUM_SHOTS"] ?? "/tmp/dimsum-ui")
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        try? XCUIScreen.main.screenshot().pngRepresentation.write(to: dir.appendingPathComponent("\(name).png"))
    }

    private func tap(_ e: XCUIElement, _ what: String) {
        if !e.waitForExistence(timeout: 10) { shot("fail-\(what)") }
        XCTAssertTrue(e.exists, "missing \(what)")
        e.tap()
    }

    /// Taps the back button until `landmark` is on screen.
    private func back(to landmark: String) {
        for _ in 0..<3 {
            sleep(1)
            if app.staticTexts[landmark].exists || app.buttons[landmark].exists { return }
            app.navigationBars.buttons.firstMatch.tap()
        }
        XCTAssertTrue(app.staticTexts[landmark].waitForExistence(timeout: 3) || app.buttons[landmark].exists, "back to \(landmark)")
    }

    func testOwnerLimitsAViewerToOneFolder() {
        continueAfterFailure = false
        app.launchArguments = ["-server", ProcessInfo.processInfo.environment["DIMSUM_TEST_SERVER"] ?? "http://localhost:18096"]
        app.launch()
        app.signInAsOwner()

        tap(app.buttons["profile-button"].firstMatch, "profile button")
        tap(app.buttons["Viewers"], "Viewers")
        tap(app.buttons["Add Viewer"], "Add Viewer")
        let name = app.textFields["Name"]
        tap(name, "name field")
        name.typeText("Kid")
        tap(app.buttons["Shows"], "Shows folder")
        shot("v2-new-viewer")
        tap(app.buttons["Save"], "Save")
        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label CONTAINS 'Kid'")).firstMatch.waitForExistence(timeout: 10))
        shot("v3-viewers")

        back(to: "Switch Viewer")
        tap(app.buttons["Switch Viewer"], "Switch Viewer")
        XCTAssertTrue(app.staticTexts["Who's watching?"].waitForExistence(timeout: 10))
        shot("v4-picker")
        tap(app.buttons.matching(NSPredicate(format: "label CONTAINS 'Kid'")).firstMatch, "Kid")

        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Night Garden'")).firstMatch.waitForExistence(timeout: 15), "Kid sees the show")
        XCTAssertFalse(app.buttons.matching(NSPredicate(format: "label CONTAINS 'Paper Boats'")).firstMatch.exists, "but not the film")
        XCTAssertFalse(app.tabBars.buttons["Music"].exists, "nor the music")
        shot("v5-kid-home")
    }
}

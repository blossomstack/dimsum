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

    func testOwnerCanSelectFolders() {
        continueAfterFailure = false
        app.launchArguments = ["-server", ProcessInfo.processInfo.environment["DIMSUM_TEST_SERVER"] ?? "http://localhost:18096"]
        app.launch()
        app.signInAsOwner()

        XCTAssertTrue(app.tabBars.buttons["Music"].waitForExistence(timeout: 10), "Music tab visible initially")
        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label CONTAINS 'Paper Boats'")).firstMatch.waitForExistence(timeout: 15), "Paper Boats visible initially")

        // Open Profile -> Viewers -> Owner and uncheck Movies & Music.
        tap(app.buttons["profile-button"].firstMatch, "profile button")
        tap(app.buttons["Viewers"], "Viewers")
        let ownerAll = app.buttons.matching(NSPredicate(format: "label CONTAINS 'Owner' AND label CONTAINS 'All folders'")).firstMatch
        XCTAssertTrue(ownerAll.waitForExistence(timeout: 10), "Owner shows All folders")
        ownerAll.tap()

        tap(app.buttons["folder:Movies"], "Movies folder")
        tap(app.buttons["folder:Music"], "Music folder")
        shot("v6-owner-folders-edit")
        tap(app.buttons["Save"], "Save")

        let ownerShows = app.buttons.matching(NSPredicate(format: "label CONTAINS 'Owner' AND label CONTAINS 'Shows'")).firstMatch
        XCTAssertTrue(ownerShows.waitForExistence(timeout: 10), "Owner row updated to Shows")
        shot("v7-owner-viewers-scoped")

        back(to: "Switch Viewer")
        tap(app.buttons["Done"], "Done")

        // Live refresh: Music tab and Movies content vanish immediately without signing out.
        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Night Garden'")).firstMatch.waitForExistence(timeout: 15), "Owner still sees Shows")
        XCTAssertFalse(app.tabBars.buttons["Music"].exists, "Music tab hidden immediately")
        XCTAssertFalse(app.buttons.matching(NSPredicate(format: "label CONTAINS 'Paper Boats'")).firstMatch.exists, "Movies hidden immediately")
        shot("v8-owner-home-scoped")

        // Re-open Owner editor: all server folders are still listed so owner can re-enable them.
        tap(app.buttons["profile-button"].firstMatch, "profile button")
        tap(app.buttons["Viewers"], "Viewers")
        tap(ownerShows, "Owner row")
        tap(app.buttons["folder:Movies"], "re-enable Movies")
        tap(app.buttons["folder:Music"], "re-enable Music")
        tap(app.buttons["Save"], "Save")
        XCTAssertTrue(ownerAll.waitForExistence(timeout: 10), "Owner row restored to All folders")

        back(to: "Switch Viewer")
        tap(app.buttons["Done"], "Done")
        XCTAssertTrue(app.tabBars.buttons["Music"].waitForExistence(timeout: 10), "Music tab restored immediately")
        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label CONTAINS 'Paper Boats'")).firstMatch.waitForExistence(timeout: 15), "Movies restored immediately")
    }
}

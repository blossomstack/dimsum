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
        XCTAssertTrue(app.staticTexts["Up Next"].waitForExistence(timeout: 15))
        sleep(2)
        shot("01-home")
        app.swipeUp()
        shot("02-home-shelves")

        tap(app.tabBars.buttons["Movies & Shows"], "Movies & Shows tab")
        XCTAssertTrue(app.buttons["All"].waitForExistence(timeout: 10), "browse")
        sleep(1)
        shot("03-browse")
        tap(button(beginningWith: "Paper Boats"), "Paper Boats card")
        XCTAssertTrue(app.buttons["Resume"].waitForExistence(timeout: 10))
        sleep(1)
        shot("04-detail")

        tap(app.buttons["Subtitles"].firstMatch, "Subtitles menu")
        tap(app.buttons["English"].firstMatch, "English subtitles")
        tap(app.buttons["From Start"], "From Start")
        sleep(5)
        shot("05-player-subtitles")
        app.terminate()

        app.launch()
        XCTAssertTrue(app.staticTexts["Up Next"].waitForExistence(timeout: 15))
        tap(app.tabBars.buttons["Movies & Shows"], "Movies & Shows tab")
        tap(button(beginningWith: "Night Garden"), "Night Garden")
        XCTAssertTrue(app.buttons["Season 2"].waitForExistence(timeout: 10), "show page")
        sleep(1)
        shot("06-show")

        tap(app.tabBars.buttons["Music"], "Music tab")
        XCTAssertTrue(button(beginningWith: "Quiet Hours").waitForExistence(timeout: 10))
        sleep(1)
        shot("07-music")
        tap(button(beginningWith: "Lumen"), "Lumen")
        let first = button(beginningWith: "First Light"), later = button(beginningWith: "Quiet Hours")
        XCTAssertTrue(first.waitForExistence(timeout: 10), "Lumen's older album")
        XCTAssertLessThan(first.frame.minX + first.frame.minY * 10, later.frame.minX + later.frame.minY * 10, "albums by release date")
        shot("08-artist")
        tap(later, "album")
        XCTAssertTrue(app.staticTexts["Tidewater Records"].waitForExistence(timeout: 10), "label")
        XCTAssertTrue(app.staticTexts.matching(NSPredicate(format: "label CONTAINS 'March' AND label CONTAINS '2021'")).firstMatch.exists, "release date")
        tap(app.buttons["Shuffle"].firstMatch, "Shuffle")
        sleep(2)
        shot("09-album-playing")
        let playingRow = app.buttons.matching(NSPredicate(format: "value == 'Playing'")).firstMatch
        XCTAssertTrue(playingRow.waitForExistence(timeout: 5), "active track shows Playing")
        playingRow.tap()
        let pausedRow = app.buttons.matching(NSPredicate(format: "value == 'Paused'")).firstMatch
        XCTAssertTrue(pausedRow.waitForExistence(timeout: 5), "tapping active track pauses")
        pausedRow.tap()
        XCTAssertTrue(playingRow.waitForExistence(timeout: 5), "tapping paused track resumes")
        tap(button(beginningWith: "Now Playing"), "now playing bar")
        XCTAssertTrue(app.staticTexts["Up Next"].waitForExistence(timeout: 10))
        XCTAssertTrue(app.staticTexts["Quiet Hours · 2021"].exists, "album and year")
        tap(app.buttons["Repeat Off"], "Repeat Off -> All")
        XCTAssertTrue(app.buttons["Repeat All"].waitForExistence(timeout: 5), "Repeat All")
        tap(app.buttons["Repeat All"], "Repeat All -> One")
        XCTAssertTrue(app.buttons["Repeat One"].waitForExistence(timeout: 5), "Repeat One")
        shot("10-now-playing")
        tap(app.buttons["Repeat One"], "Repeat One -> Off")
        XCTAssertTrue(app.buttons["Repeat Off"].waitForExistence(timeout: 5), "Repeat Off")
        app.swipeDown(velocity: .fast)

        // A compilation shows each track's artist; a two-disc album has disc headers.
        tap(app.tabBars.buttons["Music"], "Music tab")
        tap(app.tabBars.buttons["Music"], "Music tab, back to the top")
        tap(button(beginningWith: "Harbour Sessions"), "compilation")
        XCTAssertTrue(app.staticTexts["Okra Ensemble"].waitForExistence(timeout: 10), "track artist")
        shot("11-compilation")
        app.navigationBars.buttons.firstMatch.tap()
        tap(button(beginningWith: "Long Weekend"), "two-disc album")
        XCTAssertTrue(app.staticTexts["Disc 2"].waitForExistence(timeout: 10), "disc header")
        shot("12-two-discs")
        app.navigationBars.buttons.firstMatch.tap()
        tap(button(beginningWith: "Glass Rooms"), "hi-res album")
        XCTAssertTrue(app.staticTexts["Hi-Res"].waitForExistence(timeout: 10), "hi-res badge")
        XCTAssertTrue(app.staticTexts["24-bit/96 kHz"].exists, "bit depth and rate")
        shot("13-hi-res")
        tap(app.buttons["Mira"], "album artist")
        XCTAssertTrue(app.navigationBars["Mira"].waitForExistence(timeout: 10), "artist page")

        // Verify multi-row album scrolling in MusicView clears the floating mini-player (#Dimsum/31).
        tap(app.tabBars.buttons["Music"], "Music tab")
        tap(app.tabBars.buttons["Music"], "Music tab, back to root")
        let lastAlbum = button(beginningWith: "Vesper 14")
        for _ in 0..<6 where !(lastAlbum.exists && lastAlbum.isHittable && lastAlbum.frame.maxY < app.frame.height - 140) {
            app.swipeUp()
        }
        XCTAssertTrue(lastAlbum.exists && lastAlbum.isHittable, "can scroll to bottom album row on iOS")

        tap(app.tabBars.buttons["Search"], "Search tab")
        let field = app.searchFields.firstMatch
        tap(field, "search field")
        field.typeText("night")
        XCTAssertTrue(app.staticTexts["Shows"].waitForExistence(timeout: 10))
        sleep(1)
        shot("14-search")

        // Changing server with screens and music still loaded used to crash.
        app.terminate()
        app.launch()
        XCTAssertTrue(app.staticTexts["Up Next"].waitForExistence(timeout: 15))
        tap(app.tabBars.buttons["Music"], "Music tab")
        tap(button(beginningWith: "Quiet Hours"), "album")
        tap(app.buttons["Play"].firstMatch, "Play album")
        tap(app.tabBars.buttons["Home"], "Home tab")
        tap(app.buttons["profile-button"].firstMatch, "profile button")
        XCTAssertTrue(app.buttons["Switch Viewer"].waitForExistence(timeout: 10), "profile")
        shot("15-profile")
        tap(app.buttons["Change server"], "Change server")
        XCTAssertTrue(app.staticTexts["Connect to your Dimsum server"].waitForExistence(timeout: 10), "connect screen")
        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Dimsum'")).firstMatch.waitForExistence(timeout: 15), "found server")
        shot("16-change-server")
    }

    /// Walks Live TV guide (compact Guide List, Grid toggle, Source + clean Categories, inline search,
    /// Favorites, live playback), smart Music mini-player visibility, Search, and IPTV Sources on iPhone.
    func testLiveTV() {
        app.signInAsOwner()
        XCTAssertTrue(app.staticTexts["Up Next"].waitForExistence(timeout: 15))

        // Smart Music mini-player visibility: play music, pause it, verify hidden on Live TV when paused.
        tap(app.tabBars.buttons["Music"], "Music tab")
        tap(button(beginningWith: "Quiet Hours"), "Quiet Hours album")
        tap(app.buttons["Play"].firstMatch, "Play album")
        let miniPlayer = button(beginningWith: "Now Playing")
        XCTAssertTrue(miniPlayer.waitForExistence(timeout: 10), "mini-player visible on Music while playing")

        tap(app.tabBars.buttons["Live TV"], "Live TV tab")
        let worldNews = app.buttons.matching(identifier: "channel:World News 24").firstMatch
        XCTAssertTrue(worldNews.waitForExistence(timeout: 15), "Live TV channels loaded")
        XCTAssertTrue(miniPlayer.waitForExistence(timeout: 5), "mini-player visible on Live TV while playing")

        // Pause music on Music tab -> mini-player stays on Music with Dismiss button, hides on Live TV.
        tap(app.tabBars.buttons["Music"], "Music tab")
        tap(app.buttons["Pause"].firstMatch, "Pause mini-player")
        XCTAssertTrue(app.buttons["mini-player-dismiss"].waitForExistence(timeout: 5), "Dismiss button shown when paused on Music")

        tap(app.tabBars.buttons["Live TV"], "Live TV tab")
        XCTAssertTrue(worldNews.waitForExistence(timeout: 10), "Live TV visible")
        XCTAssertTrue(miniPlayer.waitForNonExistence(timeout: 5), "paused mini-player hidden on Live TV")
        sleep(1)
        shot("l1-live-tv")

        // Source selector dynamically updates clean categories (e.g. World Channels -> Documentary).
        let sourceMenu = app.buttons["live-source-menu"].firstMatch
        XCTAssertTrue(sourceMenu.waitForExistence(timeout: 5), "Source selector menu")
        sourceMenu.tap()
        tap(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'World Channels'")).firstMatch, "World Channels source")
        let docFilter = app.buttons["live-filter:Documentary"].firstMatch
        XCTAssertTrue(docFilter.waitForExistence(timeout: 10), "Clean Documentary category after selecting World Channels")
        let cctv = app.buttons.matching(identifier: "channel:CCTV-9 Documentary").firstMatch
        XCTAssertTrue(cctv.waitForExistence(timeout: 10), "CCTV-9 Documentary listed")
        sleep(1)
        shot("l2-live-tv-source")

        // Switch back to All Sources and test News category + Grid toggle.
        sourceMenu.tap()
        tap(app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'All Sources'")).firstMatch, "All Sources")
        tap(app.buttons["live-filter:News"].firstMatch, "News group filter")
        XCTAssertTrue(worldNews.waitForExistence(timeout: 10), "World News 24 in News group")

        tap(app.buttons["live-layout-toggle"].firstMatch, "Toggle to Grid view")
        sleep(1)
        shot("l2b-live-tv-grid")
        tap(app.buttons["live-layout-toggle"].firstMatch, "Toggle back to List view")

        tap(app.buttons["live-filter:All"].firstMatch, "All filter")
        XCTAssertTrue(worldNews.waitForExistence(timeout: 10))
        tap(app.buttons["channel-fav:World News 24"].firstMatch, "One-tap favorite heart")
        XCTAssertTrue(app.staticTexts["Favorites"].waitForExistence(timeout: 10), "Favorites shelf appears")
        sleep(1)
        shot("l3-live-tv-favorites")

        // Dismiss paused mini-player from Music tab.
        tap(app.tabBars.buttons["Music"], "Music tab")
        tap(app.buttons["mini-player-dismiss"].firstMatch, "Dismiss paused mini-player")
        XCTAssertTrue(miniPlayer.waitForNonExistence(timeout: 5), "mini-player dismissed")

        tap(app.tabBars.buttons["Live TV"], "Live TV tab")
        XCTAssertTrue(worldNews.waitForExistence(timeout: 10))
        worldNews.tap()
        sleep(4)
        shot("l4-live-player")
        app.terminate()

        // Search finds Live TV channels in their own shelf.
        app.launch()
        XCTAssertTrue(app.staticTexts["Up Next"].waitForExistence(timeout: 15))
        tap(app.tabBars.buttons["Search"], "Search tab")
        let field = app.searchFields.firstMatch
        tap(field, "search field")
        field.typeText("world")
        XCTAssertTrue(app.staticTexts["Live TV"].waitForExistence(timeout: 10), "Live TV shelf in Search")
        sleep(1)
        shot("l5-live-search")

        // Profile -> IPTV Sources -> Add Source sheet.
        app.terminate()
        app.launch()
        XCTAssertTrue(app.staticTexts["Up Next"].waitForExistence(timeout: 15))
        tap(app.buttons["profile-button"].firstMatch, "profile button")
        tap(app.buttons["IPTV Sources"].firstMatch, "IPTV Sources")
        XCTAssertTrue(app.staticTexts["Home TV"].waitForExistence(timeout: 10), "Home TV source listed")
        sleep(1)
        shot("l6-iptv-sources")

        tap(app.buttons["iptv-add-source"].firstMatch, "Add Source button")
        XCTAssertTrue(app.staticTexts["Add IPTV Source"].waitForExistence(timeout: 10), "Add IPTV Source sheet")
        sleep(1)
        shot("l7-iptv-add-source")
        tap(app.buttons["Cancel"].firstMatch, "Cancel Add Source")
    }

    /// Plays the last episode of season 1 through from Up Next; the first of season 2 should follow.
    /// Check the server afterwards: the first is watched and the second has a position.
    func testNextEpisodeFollows() {
        app.signInAsOwner()
        XCTAssertTrue(app.staticTexts["Up Next"].waitForExistence(timeout: 15))
        sleep(1)
        tap(button(containing: "Roots"), "Roots in Up Next")
        sleep(120)
        shot("17-next-episode")
    }
}

extension XCUIApplication {
    /// Signed in as the owner, switching viewer if someone else is.
    func signInAsOwner() {
        let picker = staticTexts["Who's watching?"]
        let tabs = tabBars.firstMatch
        for _ in 0..<15 where !picker.exists && !tabs.exists { sleep(1) }
        if !picker.exists {
            let profile = buttons["profile-button"].firstMatch
            if profile.waitForExistence(timeout: 5) {
                if profile.label == "Owner" { return }
                profile.tap()
                buttons["Switch Viewer"].tap()
                XCTAssertTrue(picker.waitForExistence(timeout: 10))
            }
        }
        buttons.matching(NSPredicate(format: "label CONTAINS 'Owner'")).firstMatch.tap()
        let field = secureTextFields["Owner code"]
        XCTAssertTrue(field.waitForExistence(timeout: 5))
        field.typeText("123456\n")
        XCTAssertTrue(tabBars.firstMatch.waitForExistence(timeout: 10), "signed in")
    }
}

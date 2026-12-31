import XCTest

/// Walks the main flow on Apple TV with Siri Remote presses only, saving a screenshot of each screen.
/// Run with a server at DIMSUM_TEST_SERVER (default http://localhost:18096) started by
/// apple/test-server.sh, whose owner is "Owner" with code 123456;
/// screenshots go to DIMSUM_SHOTS (default /tmp/dimsum-tv-ui).
final class TVTour: XCTestCase {
    private let app = XCUIApplication()
    private let remote = XCUIRemote.shared
    private var dir: URL!
    private var server = ""

    override func setUp() {
        continueAfterFailure = false
        let env = ProcessInfo.processInfo.environment
        server = env["DIMSUM_TEST_SERVER"] ?? "http://localhost:18096"
        dir = URL(fileURLWithPath: env["DIMSUM_SHOTS"] ?? "/tmp/dimsum-tv-ui")
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        TestServer(base: server).removeViewers(named: "Kid")
    }

    func testTour() {
        // Start from the connect screen, as on a new Apple TV.
        app.launchArguments = ["-server", "", "-subtitleLanguage", ""]
        app.launch()
        XCTAssertTrue(app.staticTexts["Connect to your Dimsum server"].waitForExistence(timeout: 10))
        shot("01-connect")
        type(server, into: app.textFields.firstMatch, "address field")
        select(app.buttons["Connect"], "Connect")

        // A sign-in kept from an earlier run skips the picker; switch back to it.
        let picker = app.staticTexts["Who's watching?"]
        let tabs = navBar
        for _ in 0..<15 where !picker.exists && !tabs.exists { sleep(1) }
        if !picker.exists {
            select(tabs.buttons.element(boundBy: tabs.buttons.count - 1), "profile tab")
            select(app.buttons["Switch Viewer"], "Switch Viewer")
        }
        XCTAssertTrue(picker.waitForExistence(timeout: 10), "viewer picker")
        shot("02-picker")
        select(button(containing: "Owner"), "Owner")
        let code = app.secureTextFields["Owner code"]
        XCTAssertTrue(code.waitForExistence(timeout: 5), "owner code field")
        shot("03-owner-code")
        type("123456", into: code, "owner code")
        select(app.buttons["Sign In"], "Sign In")

        // Home: a hero for what's in progress, then shelves.
        let resume = app.buttons["Resume"]
        XCTAssertTrue(resume.waitForExistence(timeout: 15), "home hero")
        XCTAssertTrue(app.staticTexts["Up Next"].waitForExistence(timeout: 10), "Up Next shelf")
        remote.press(.down)
        shot("04-home")
        remote.press(.down)
        remote.press(.down)
        shot("05-home-shelves")
        remote.press(.down)
        remote.press(.down)
        shot("06-home-movies")
        XCTAssertTrue(tabs.exists && tabs.frame.minY >= 0, "top nav bar stays pinned on Home")

        select(tabs.buttons["Movies & Shows"], "Movies & Shows tab")
        XCTAssertTrue(app.buttons["All"].waitForExistence(timeout: 10), "browse filters")
        remote.press(.down)
        shot("07-browse")
        select(app.buttons["Movies"], "Movies filter")
        select(button(beginningWith: "Paper Boats"), "Paper Boats")
        let play = app.buttons.matching(NSPredicate(format: "label == 'Play' OR label == 'Resume'")).firstMatch
        XCTAssertTrue(play.waitForExistence(timeout: 10), "detail page")
        shot("08-detail")
        select(app.buttons["Add to Favorites"], "film heart")
        XCTAssertTrue(app.buttons["Remove from Favorites"].waitForExistence(timeout: 5), "film marked")
        select(play, "Play")
        sleep(5)
        shot("09-player")
        // The first press only hides the player's controls when they are showing.
        remote.press(.menu)
        if !focusReturns(to: play) { remote.press(.menu) }
        if !focusReturns(to: play) { fail("Menu leaves the player") }
        remote.press(.menu)
        if !play.waitForNonExistence(timeout: 10) { fail("Menu leaves the detail page") }
        XCTAssertTrue(app.buttons["All"].waitForExistence(timeout: 10), "back on Movies & Shows")

        select(button(beginningWith: "The Long Tide"), "a film with a poster")
        XCTAssertTrue(play.waitForExistence(timeout: 10), "poster film's page")
        // DTS and TrueHD tracks, named by their source format; Apple TV gets them as FLAC.
        let meta = app.staticTexts.matching(NSPredicate(format: "label CONTAINS '720p' AND label CONTAINS 'DTS 5.1'")).firstMatch
        XCTAssertTrue(meta.waitForExistence(timeout: 10), "resolution and audio format in the metadata row")
        shot("10-detail-poster")
        select(play, "Play the DTS film")
        sleep(18) // past the 15 s periodic save, so the position is kept
        shot("10b-surround-player")
        remote.press(.menu)
        if !focusReturns(to: play) { remote.press(.menu) }
        if !focusReturns(to: play) { fail("Menu leaves the DTS film's player") }
        XCTAssertTrue(app.buttons["Resume"].waitForExistence(timeout: 10), "DTS film played (its position was saved)")
        remote.press(.menu)

        select(app.buttons["Shows"], "Shows filter")
        select(button(beginningWith: "Night Garden"), "Night Garden")
        XCTAssertTrue(app.buttons["Season 2"].waitForExistence(timeout: 10), "season tabs")
        shot("11-show")
        select(app.buttons["Season 1"], "Season 1")
        XCTAssertTrue(button(containing: "Roots").waitForExistence(timeout: 5), "season 1 episodes")
        remote.press(.down)
        shot("12-show-episodes")
        remote.press(.menu)
        remote.press(.menu)
        XCTAssertTrue(app.buttons["All"].waitForExistence(timeout: 10), "back to Movies & Shows")

        select(tabs.buttons["Music"], "Music tab")
        XCTAssertTrue(button(containing: "Quiet Hours").waitForExistence(timeout: 10), "albums")
        remote.press(.down)
        shot("13-music")
        select(button(containing: "Quiet Hours"), "album")
        XCTAssertTrue(app.staticTexts["Tidewater Records"].waitForExistence(timeout: 10), "album page")
        select(app.buttons["Add to Favorites"], "album heart")
        XCTAssertTrue(app.buttons["Remove from Favorites"].waitForExistence(timeout: 5), "album marked")
        select(app.buttons["Play"].firstMatch, "Play album")
        sleep(2)
        shot("14-album-playing")
        // Quick Now Playing button is right on the pinned left column of AlbumView.
        XCTAssertTrue(button(beginningWith: "Now Playing").waitForExistence(timeout: 5), "quick Now Playing on album")
        // Selecting the active track toggles pause and resume instead of restarting.
        let firstTrack = app.buttons.matching(NSPredicate(format: "value == 'Playing'")).firstMatch
        XCTAssertTrue(firstTrack.waitForExistence(timeout: 5), "active track shows Playing indicator")
        select(firstTrack, "active track to pause")
        let pausedTrack = app.buttons.matching(NSPredicate(format: "value == 'Paused'")).firstMatch
        XCTAssertTrue(pausedTrack.waitForExistence(timeout: 5), "tapping active track pauses it")
        select(pausedTrack, "active track to resume")
        XCTAssertTrue(firstTrack.waitForExistence(timeout: 5), "tapping paused track resumes it")
        select(app.buttons["Lumen"], "album artist")
        let first = button(containing: "First Light"), later = button(containing: "Quiet Hours")
        XCTAssertTrue(first.waitForExistence(timeout: 10), "artist page")
        XCTAssertLessThan(first.frame.minX, later.frame.minX, "albums by release date")
        XCTAssertTrue(button(beginningWith: "Now Playing").exists, "quick Now Playing on artist")
        shot("15-artist")
        remote.press(.menu)
        remote.press(.menu)
        XCTAssertTrue(app.staticTexts["Music"].waitForExistence(timeout: 10), "back on Music")

        // Now Playing sits atop Music and opens full screen; Play/Pause and Repeat work on it.
        select(button(beginningWith: "Now Playing"), "Now Playing")
        XCTAssertTrue(app.buttons["Pause"].waitForExistence(timeout: 10), "full-screen Now Playing")
        XCTAssertTrue(app.staticTexts["Quiet Hours · 2021"].exists, "album and year")
        select(app.buttons["Repeat Off"], "Repeat Off -> All")
        XCTAssertTrue(app.buttons["Repeat All"].waitForExistence(timeout: 5), "Repeat All")
        select(app.buttons["Repeat All"], "Repeat All -> One")
        XCTAssertTrue(app.buttons["Repeat One"].waitForExistence(timeout: 5), "Repeat One")
        shot("16-now-playing")
        select(app.buttons["Repeat One"], "Repeat One -> Off")
        XCTAssertTrue(app.buttons["Repeat Off"].waitForExistence(timeout: 5), "Repeat Off")
        remote.press(.playPause)
        XCTAssertTrue(app.buttons["Play"].waitForExistence(timeout: 5), "remote pauses")
        remote.press(.playPause)
        XCTAssertTrue(app.buttons["Pause"].waitForExistence(timeout: 5), "remote resumes")
        select(app.buttons["Add to Favorites"], "Now Playing heart")
        XCTAssertTrue(app.buttons["Remove from Favorites"].waitForExistence(timeout: 5), "playing song marked")
        remote.press(.menu)
        XCTAssertTrue(button(containing: "Glass Rooms").waitForExistence(timeout: 10), "Menu leaves Now Playing")
        XCTAssertTrue(button(beginningWith: "Now Playing").exists, "and the music keeps playing")

        select(button(containing: "Long Weekend"), "two-disc album")
        XCTAssertTrue(app.staticTexts["Disc 2"].waitForExistence(timeout: 10), "disc headers")
        shot("17-two-discs")
        remote.press(.menu)
        select(button(containing: "Glass Rooms"), "hi-res album")
        XCTAssertTrue(app.staticTexts["Hi-Res"].waitForExistence(timeout: 10), "hi-res badge")
        shot("18-hi-res")
        remote.press(.menu)

        // Play/Pause on the remote works on other tabs too, not only on Now Playing.
        XCTAssertTrue(app.staticTexts["Favorites"].exists, "Music favorites")
        select(tabs.buttons["Home"], "Home tab")
        XCTAssertTrue(resume.waitForExistence(timeout: 10), "Home tab")
        XCTAssertTrue(app.staticTexts["Favorites"].waitForExistence(timeout: 10), "Home favorites")
        remote.press(.down)
        remote.press(.down)
        shot("18b-home-favorites")
        remote.press(.up)
        remote.press(.up)
        remote.press(.down)
        remote.press(.playPause)
        select(tabs.buttons["Music"], "Music tab")
        XCTAssertTrue(app.staticTexts["Artists"].waitForExistence(timeout: 10), "Music tab")
        let profile = tabs.buttons["Owner"]
        select(profile, "profile tab")
        XCTAssertTrue(app.buttons["Switch Viewer"].waitForExistence(timeout: 10), "profile")
        remote.press(.playPause)

        select(tabs.buttons["Search"], "Search tab")
        // tvOS search has its keyboard on the page, below the tab bar.
        XCTAssertTrue(app.searchFields.firstMatch.waitForExistence(timeout: 10), "search field")
        remote.press(.down)
        sleep(1)
        app.typeText("night")
        XCTAssertTrue(app.staticTexts["Shows"].waitForExistence(timeout: 10), "search results")
        shot("19-search")

        select(profile, "profile tab")
        XCTAssertTrue(app.buttons["Switch Viewer"].waitForExistence(timeout: 10))
        shot("20-profile")
        select(app.buttons["Viewers"], "Viewers")
        select(app.buttons["Add Viewer"], "Add Viewer")
        type("Kid", into: app.textFields["Name"], "name field")
        select(app.switches["Require a PIN"], "Require a PIN")
        type("1234", into: app.secureTextFields.firstMatch, "PIN field")
        select(app.buttons["Shows"], "Shows folder")
        shot("21-new-viewer")
        select(app.buttons["Save"], "Save")
        XCTAssertTrue(button(containing: "Kid").waitForExistence(timeout: 10), "Kid in the list")
        XCTAssertTrue(app.navigationBars["Viewers"].exists, "Save goes back to Viewers")
        remote.press(.menu)

        select(app.buttons["Switch Viewer"], "Switch Viewer")
        XCTAssertTrue(picker.waitForExistence(timeout: 10))
        select(button(containing: "Kid"), "Kid")
        XCTAssertTrue(app.buttons["1"].waitForExistence(timeout: 5), "PIN pad")
        remote.press(.menu)
        XCTAssertTrue(app.buttons["1"].waitForNonExistence(timeout: 5), "Menu closes the PIN pad")
        shot("22-picker-two")
        select(button(containing: "Kid"), "Kid")
        XCTAssertTrue(app.buttons["1"].waitForExistence(timeout: 5), "PIN pad again")
        for digit in ["1", "2", "3", "4"] { select(app.buttons[digit], digit) }
        shot("23-pin")
        select(app.buttons["Sign In"], "Sign In")
        XCTAssertTrue(button(beginningWith: "Night Garden").waitForExistence(timeout: 15), "Kid sees the show")
        XCTAssertFalse(button(containing: "Paper Boats").exists, "but not the film")
        XCTAssertFalse(tabs.buttons["Music"].exists, "nor the music")
        shot("24-kid-home")

        select(tabs.buttons["Kid"], "Kid's profile tab")
        select(app.buttons["Change server"], "Change server")
        XCTAssertTrue(app.staticTexts["Connect to your Dimsum server"].waitForExistence(timeout: 10), "connect screen")
    }

    /// The short loop for iterating (apple/ui-test.sh tv): connect, sign in, home, a film's page and back.
    /// Only uses what every home screen has, a card for the part-watched Paper Boats.
    func testSmoke() {
        app.launchArguments = ["-server", "", "-subtitleLanguage", ""]
        app.launch()
        XCTAssertTrue(app.staticTexts["Connect to your Dimsum server"].waitForExistence(timeout: 10), "connect screen")
        type(server, into: app.textFields.firstMatch, "address field")
        select(app.buttons["Connect"], "Connect")

        let picker = app.staticTexts["Who's watching?"]
        let tabs = navBar
        for _ in 0..<15 where !picker.exists && !tabs.exists { sleep(1) }
        if !picker.exists {
            select(tabs.buttons.element(boundBy: tabs.buttons.count - 1), "profile tab")
            select(app.buttons["Switch Viewer"], "Switch Viewer")
        }
        XCTAssertTrue(picker.waitForExistence(timeout: 10), "viewer picker")
        select(button(containing: "Owner"), "Owner")
        type("123456", into: app.secureTextFields["Owner code"], "owner code")
        select(app.buttons["Sign In"], "Sign In")

        // Down from the tab bar lands on the hero's Resume.
        XCTAssertTrue(app.buttons["Resume"].waitForExistence(timeout: 15), "home")
        if !focusReturns(to: app.buttons["Resume"]) {
            remote.press(.down)
        }
        if !focusReturns(to: app.buttons["Resume"]) { fail("Resume has the default focus") }
        shot("s1-home")
        // The Movies shelf opens a film's page; Up Next cards play.
        let card = app.buttons.matching(identifier: "film:Paper Boats").firstMatch
        focus(app.buttons.matching(identifier: "film:City of Glass").firstMatch, "Movies shelf")
        for _ in 0..<8 where !card.exists { remote.press(.right); sleep(1) }
        select(card, "Paper Boats")
        let play = app.buttons.matching(NSPredicate(format: "label == 'Play' OR label == 'Resume'")).firstMatch
        XCTAssertTrue(play.waitForExistence(timeout: 10), "detail page")
        shot("s2-detail")
        remote.press(.menu)
        if !focusReturns(to: card) { fail("Menu goes back home") }
        shot("s3-back")
    }

    /// Verifies the owner can toggle their own folders in ViewerEditor and see tabs refresh live.
    func testOwnerFolders() {
        app.launchArguments = ["-server", "", "-subtitleLanguage", ""]
        app.launch()
        XCTAssertTrue(app.staticTexts["Connect to your Dimsum server"].waitForExistence(timeout: 10), "connect screen")
        type(server, into: app.textFields.firstMatch, "address field")
        select(app.buttons["Connect"], "Connect")

        let picker = app.staticTexts["Who's watching?"]
        let tabs = navBar
        for _ in 0..<15 where !picker.exists && !tabs.exists { sleep(1) }
        if !picker.exists {
            select(tabs.buttons.element(boundBy: tabs.buttons.count - 1), "profile tab")
            select(app.buttons["Switch Viewer"], "Switch Viewer")
        }
        XCTAssertTrue(picker.waitForExistence(timeout: 10), "viewer picker")
        select(button(containing: "Owner"), "Owner")
        type("123456", into: app.secureTextFields["Owner code"], "owner code")
        select(app.buttons["Sign In"], "Sign In")

        XCTAssertTrue(tabs.buttons["Music"].waitForExistence(timeout: 15), "Music tab visible initially")
        select(tabs.buttons["Owner"], "Owner profile tab")
        select(app.buttons["Viewers"], "Viewers")

        let ownerAll = app.buttons.matching(NSPredicate(format: "label CONTAINS 'Owner' AND label CONTAINS 'All folders'")).firstMatch
        XCTAssertTrue(ownerAll.waitForExistence(timeout: 10), "Owner shows All folders")
        select(ownerAll, "Owner row")
        select(app.buttons["folder:Music"], "uncheck Music")
        shot("o1-owner-editor")
        select(app.buttons["Save"], "Save")

        XCTAssertTrue(app.navigationBars["Viewers"].waitForExistence(timeout: 10), "back to Viewers")
        let ownerScoped = app.buttons.matching(NSPredicate(format: "label CONTAINS 'Owner' AND label CONTAINS 'Movies' AND label CONTAINS 'Shows'")).firstMatch
        XCTAssertTrue(ownerScoped.waitForExistence(timeout: 10), "Owner row updated without Music")
        remote.press(.menu)

        XCTAssertTrue(app.buttons["Switch Viewer"].waitForExistence(timeout: 10), "back on Profile")
        XCTAssertFalse(tabs.buttons["Music"].exists, "Music tab hidden immediately")

        // Re-open editor: Music is still listed via ?all=true so owner can re-enable it.
        select(app.buttons["Viewers"], "Viewers")
        select(ownerScoped, "Owner row again")
        select(app.buttons["folder:Music"], "re-enable Music")
        select(app.buttons["Save"], "Save")
        XCTAssertTrue(ownerAll.waitForExistence(timeout: 10), "Owner row restored to All folders")
        remote.press(.menu)

        XCTAssertTrue(tabs.buttons["Music"].waitForExistence(timeout: 10), "Music tab restored immediately")
    }

    /// Verifies tvOS player UX: swipe-down Info panel metadata, transport bar Subtitles/Audio menus,
    /// and episode playback metadata.
    func testPlayerUX() {
        app.launchArguments = ["-server", "", "-subtitleLanguage", ""]
        app.launch()
        XCTAssertTrue(app.staticTexts["Connect to your Dimsum server"].waitForExistence(timeout: 10), "connect screen")
        type(server, into: app.textFields.firstMatch, "address field")
        select(app.buttons["Connect"], "Connect")

        let picker = app.staticTexts["Who's watching?"]
        let tabs = navBar
        for _ in 0..<15 where !picker.exists && !tabs.exists { sleep(1) }
        if !picker.exists {
            select(tabs.buttons.element(boundBy: tabs.buttons.count - 1), "profile tab")
            select(app.buttons["Switch Viewer"], "Switch Viewer")
        }
        XCTAssertTrue(picker.waitForExistence(timeout: 10), "viewer picker")
        select(button(containing: "Owner"), "Owner")
        type("123456", into: app.secureTextFields["Owner code"], "owner code")
        select(app.buttons["Sign In"], "Sign In")

        // Resume the top Continue Watching item (Night Garden S01E02) from the Home hero.
        let resume = app.buttons["Resume"]
        XCTAssertTrue(resume.waitForExistence(timeout: 15), "home hero")
        select(resume, "Resume")
        sleep(4)

        // Swipe down opens the native Info panel with episode metadata and artwork.
        remote.press(.down)
        sleep(1)
        shot("p1-episode-info")
        XCTAssertTrue(app.staticTexts["Night Garden · S01E02"].waitForExistence(timeout: 5), "Episode info subtitle")

        // Leave the player back to Home.
        for _ in 0..<3 where !resume.exists {
            remote.press(.menu)
            sleep(1)
        }
        XCTAssertTrue(resume.waitForExistence(timeout: 10), "back on Home")

        // Open Paper Boats (film with .en.srt subtitles) and verify transport bar menus & Info panel.
        select(tabs.buttons["Movies & Shows"], "Movies & Shows tab")
        XCTAssertTrue(app.buttons["Movies"].waitForExistence(timeout: 10), "Movies filter")
        select(app.buttons["Movies"], "Movies filter")
        select(button(beginningWith: "Paper Boats"), "Paper Boats")
        let play = app.buttons.matching(NSPredicate(format: "label == 'Play' OR label == 'Resume'")).firstMatch
        XCTAssertTrue(play.waitForExistence(timeout: 10), "Paper Boats detail")
        select(play, "Play Paper Boats")
        sleep(4)

        // Show transport bar controls (Subtitles & Audio custom menu items).
        remote.press(.up)
        sleep(1)
        shot("p2-film-controls")
        XCTAssertTrue(app.buttons["Subtitles"].waitForExistence(timeout: 5), "Subtitles transport menu")

        // Open the native Subtitles menu and verify the server subtitle option appears.
        remote.press(.select)
        sleep(1)
        shot("p3-subtitles-menu")
        XCTAssertTrue(app.staticTexts["Off"].waitForExistence(timeout: 5), "Subtitles Off option")
        XCTAssertTrue(app.staticTexts["English"].waitForExistence(timeout: 5), "English subtitle option")
        remote.press(.menu)
        sleep(1)

        // Swipe down into the native Info panel.
        remote.press(.down)
        sleep(1)
        shot("p4-film-info")
        XCTAssertTrue(app.staticTexts["2021 · 4 min · AAC Mono · CC"].waitForExistence(timeout: 5), "Film info subtitle")

        // Leave the player back to the detail page.
        for _ in 0..<3 where !play.exists {
            remote.press(.menu)
            sleep(1)
        }
        XCTAssertTrue(play.waitForExistence(timeout: 10), "back on detail page")
    }

    /// Verifies multi-row album scrolling in Music and Artist views on tvOS (#Dimsum/31).
    func testMusicScroll() {
        app.launchArguments = ["-server", "", "-subtitleLanguage", ""]
        app.launch()
        XCTAssertTrue(app.staticTexts["Connect to your Dimsum server"].waitForExistence(timeout: 10), "connect screen")
        type(server, into: app.textFields.firstMatch, "address field")
        select(app.buttons["Connect"], "Connect")

        let picker = app.staticTexts["Who's watching?"]
        let tabs = navBar
        for _ in 0..<15 where !picker.exists && !tabs.exists { sleep(1) }
        if !picker.exists {
            select(tabs.buttons.element(boundBy: tabs.buttons.count - 1), "profile tab")
            select(app.buttons["Switch Viewer"], "Switch Viewer")
        }
        XCTAssertTrue(picker.waitForExistence(timeout: 10), "viewer picker")
        select(button(containing: "Owner"), "Owner")
        type("123456", into: app.secureTextFields["Owner code"], "owner code")
        select(app.buttons["Sign In"], "Sign In")

        XCTAssertTrue(app.buttons["Resume"].waitForExistence(timeout: 15), "home")
        select(tabs.buttons["Music"], "Music tab")
        XCTAssertTrue(button(containing: "Quiet Hours").waitForExistence(timeout: 10), "Music albums loaded")

        // Step down from the top nav bar -> Artists -> Albums row 1 -> row 2 -> row 3 -> row 4.
        let lastAlbum = button(containing: "Vesper 14")
        for _ in 0..<8 where !(lastAlbum.exists && hasFocus(lastAlbum)) {
            remote.press(.down)
            sleep(1)
            if lastAlbum.exists && hasFocus(lastAlbum) { break }
        }
        shot("m1-music-bottom")
        if !lastAlbum.exists || !hasFocus(lastAlbum) {
            focus(lastAlbum, "Vesper 14 (row 4 in MusicView)")
        }
        XCTAssertTrue(hasFocus(lastAlbum), "can scroll and focus last album row in MusicView")

        // Scroll back up to Artists using Up presses and verify multi-row scrolling in ArtistView too.
        let vesper = button(containing: "Vesper, 14 albums")
        select(vesper, "Vesper artist")
        XCTAssertTrue(button(containing: "Vesper 01").waitForExistence(timeout: 10), "Vesper artist page")
        let artistLast = button(containing: "Vesper 14")
        for _ in 0..<6 where !(artistLast.exists && hasFocus(artistLast)) {
            remote.press(.down)
            sleep(1)
            if artistLast.exists && hasFocus(artistLast) { break }
        }
        shot("m2-artist-bottom")
        if !artistLast.exists || !hasFocus(artistLast) {
            focus(artistLast, "Vesper 14 (row 3 in ArtistView)")
        }
        XCTAssertTrue(hasFocus(artistLast), "can scroll and focus last album row in ArtistView")
    }

    /// Walks Live TV guide, group filters, Favorites, live playback + Info panel, and IPTV Sources on tvOS.
    func testLiveTV() {
        app.launchArguments = ["-server", "", "-subtitleLanguage", ""]
        app.launch()
        XCTAssertTrue(app.staticTexts["Connect to your Dimsum server"].waitForExistence(timeout: 10), "connect screen")
        type(server, into: app.textFields.firstMatch, "address field")
        select(app.buttons["Connect"], "Connect")

        let picker = app.staticTexts["Who's watching?"]
        let tabs = navBar
        for _ in 0..<15 where !picker.exists && !tabs.exists { sleep(1) }
        if !picker.exists {
            select(tabs.buttons.element(boundBy: tabs.buttons.count - 1), "profile tab")
            select(app.buttons["Switch Viewer"], "Switch Viewer")
        }
        XCTAssertTrue(picker.waitForExistence(timeout: 10), "viewer picker")
        select(button(containing: "Owner"), "Owner")
        type("123456", into: app.secureTextFields["Owner code"], "owner code")
        select(app.buttons["Sign In"], "Sign In")

        XCTAssertTrue(app.buttons["Resume"].waitForExistence(timeout: 15), "home")
        select(tabs.buttons["Live TV"], "Live TV tab")
        let worldNews = app.buttons.matching(identifier: "channel:World News 24").firstMatch
        XCTAssertTrue(worldNews.waitForExistence(timeout: 15), "Live TV channels loaded")
        remote.press(.down)
        sleep(1)
        shot("tv-l1-live-tv")

        // Select World Channels source -> clean Documentary category appears.
        select(app.buttons["live-source:World Channels"].firstMatch, "World Channels source")
        let docFilter = app.buttons["live-filter:Documentary"].firstMatch
        XCTAssertTrue(docFilter.waitForExistence(timeout: 10), "Clean Documentary category for World Channels")
        select(docFilter, "Documentary category")
        let cctv = app.buttons.matching(identifier: "channel:CCTV-9 Documentary").firstMatch
        XCTAssertTrue(cctv.waitForExistence(timeout: 10), "CCTV-9 Documentary visible")
        remote.press(.down)
        sleep(1)
        shot("tv-l2-live-tv-source")

        select(app.buttons["live-source:All"].firstMatch, "All Sources")
        select(app.buttons["live-filter:All"].firstMatch, "All filter")
        XCTAssertTrue(worldNews.waitForExistence(timeout: 10), "World News 24 back")
        focus(worldNews, "World News 24")
        remote.press(.select, forDuration: 1.5)
        let addFav = app.descendants(matching: .any).matching(NSPredicate(format: "label == 'Add to Favorites'")).firstMatch
        XCTAssertTrue(addFav.waitForExistence(timeout: 5), "context menu Add to Favorites")
        remote.press(.down)
        sleep(1)
        remote.press(.select)
        XCTAssertTrue(app.staticTexts["Favorites"].waitForExistence(timeout: 10), "Favorites shelf appears")
        remote.press(.up)
        remote.press(.up)
        sleep(1)
        shot("tv-l3-live-tv-favorites")

        select(worldNews, "World News 24")
        sleep(4)
        remote.press(.down)
        sleep(1)
        shot("tv-l4-live-player")
        remote.press(.menu)
        sleep(1)
        remote.press(.menu)
        XCTAssertTrue(worldNews.waitForExistence(timeout: 10), "back on Live TV")

        select(tabs.buttons["Owner"], "profile tab")
        XCTAssertTrue(app.buttons["IPTV Sources"].waitForExistence(timeout: 10), "IPTV Sources row")
        select(app.buttons["IPTV Sources"], "IPTV Sources")
        XCTAssertTrue(app.staticTexts["Home TV"].waitForExistence(timeout: 10), "Home TV source")
        sleep(1)
        shot("tv-l5-iptv-sources")
    }

    /// Sets up a new server. Runs only with DIMSUM_FRESH_SERVER, a server that has no owner yet.
    func testOwnerSetup() throws {
        guard let fresh = ProcessInfo.processInfo.environment["DIMSUM_FRESH_SERVER"] else {
            throw XCTSkip("set DIMSUM_FRESH_SERVER to a server with no owner")
        }
        app.launchArguments = ["-server", fresh]
        app.launch()
        XCTAssertTrue(app.staticTexts["Set up this server"].waitForExistence(timeout: 10))
        type("Owner", into: app.textFields["Name"], "name")
        type("123456", into: app.secureTextFields["Code"], "code")
        type("123456", into: app.secureTextFields["Code again"], "code again")
        shot("00-owner-setup")
        select(app.buttons["Create Owner"], "Create Owner")
        XCTAssertTrue(navBar.waitForExistence(timeout: 15), "signed in as the new owner")
    }

    // MARK: Remote

    private var navBar: XCUIElement {
        app.otherElements["tv-nav-bar"]
    }

    private func button(containing text: String) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "label CONTAINS %@", text)).firstMatch
    }

    private func button(beginningWith text: String) -> XCUIElement {
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", text)).firstMatch
    }

    private var focused: XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "hasFocus == true")).firstMatch
    }

    /// Moves focus with the arrows, toward wherever `element` is on screen, until it has it.
    private func focus(_ element: XCUIElement, _ what: String) {
        if !element.waitForExistence(timeout: 10) { fail("missing \(what)") }
        var last: CGRect?
        var stuck = 0
        for _ in 0..<30 {
            if hasFocus(element) { return }
            let from = focused.frame, to = element.frame
            if from == last { stuck += 1 } else { stuck = 0 }
            if stuck > 4 { break }
            last = from
            // Midpoints, since a focused element grows over its neighbors. When a vertical
            // press went nowhere (columns side by side), go sideways first.
            let sideways = stuck > 0 && abs(to.midX - from.midX) > from.width / 2
            if !sideways && to.midY > from.maxY { remote.press(.down) }
            else if !sideways && to.midY < from.minY { remote.press(.up) }
            else if to.midX > from.midX { remote.press(.right) }
            else { remote.press(.left) }
        }
        if !hasFocus(element) { fail("can't focus \(what)") }
    }

    private func focusReturns(to element: XCUIElement) -> Bool {
        for _ in 0..<10 {
            if element.exists && element.hasFocus { return true }
            sleep(1)
        }
        return false
    }

    /// In lists the focused element is the cell around the button.
    private func hasFocus(_ element: XCUIElement) -> Bool {
        if element.hasFocus { return true }
        let cell = focused
        return cell.elementType == .cell && cell.buttons.count + cell.switches.count == 1 && cell.frame.contains(element.frame)
    }

    private func select(_ element: XCUIElement, _ what: String) {
        // Menu takes focus up to the pinned nav bar from anywhere on a tab's root page.
        if element.exists, element.elementType == .button, navBar.exists,
           element.frame.minY >= 0, element.frame.maxY < 140, !hasFocus(element) {
            for _ in 0..<3 where !navBar.descendants(matching: .any).matching(NSPredicate(format: "hasFocus == true")).firstMatch.exists {
                remote.press(.menu)
                sleep(1)
            }
        }
        focus(element, what)
        remote.press(.select)
    }

    /// Opens the keyboard on a field, types, and goes back to the form.
    private func type(_ text: String, into field: XCUIElement, _ what: String) {
        select(field, what)
        app.typeText(text)
        remote.press(.menu)
        sleep(1)
    }

    private func shot(_ name: String) {
        sleep(1)
        try? XCUIScreen.main.screenshot().pngRepresentation.write(to: dir.appendingPathComponent("\(name).png"))
    }

    private func fail(_ message: String) {
        shot("fail")
        try? app.debugDescription.write(to: dir.appendingPathComponent("fail.txt"), atomically: true, encoding: .utf8)
        XCTFail(message)
    }
}

/// Talks to the test server directly, to undo what earlier runs left behind.
struct TestServer {
    let base: String

    func removeViewers(named name: String) {
        guard let signIn = call("POST", "/api/login", ["viewer": 1, "secret": "123456"]) as? [String: Any],
              let token = signIn["token"] as? String,
              let viewers = call("GET", "/api/viewers", token: token) as? [[String: Any]] else { return }
        for v in viewers where v["name"] as? String == name {
            _ = call("DELETE", "/api/viewers/\(v["id"] ?? 0)", token: token)
        }
    }

    private func call(_ method: String, _ path: String, _ body: [String: Any]? = nil, token: String? = nil) -> Any? {
        var request = URLRequest(url: URL(string: base + path)!)
        request.httpMethod = method
        if let token { request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization") }
        if let body {
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
            request.httpBody = try? JSONSerialization.data(withJSONObject: body)
        }
        var result: Any?
        let done = DispatchSemaphore(value: 0)
        URLSession.shared.dataTask(with: request) { data, _, _ in
            result = data.flatMap { try? JSONSerialization.jsonObject(with: $0) }
            done.signal()
        }.resume()
        done.wait()
        return result
    }
}

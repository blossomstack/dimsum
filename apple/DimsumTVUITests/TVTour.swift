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
        let tabs = app.tabBars.firstMatch
        for _ in 0..<15 where !picker.exists && !tabs.exists { sleep(1) }
        if !picker.exists {
            select(tabs.buttons["Settings"], "Settings tab")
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

        let folders = app.staticTexts["Folders"]
        XCTAssertTrue(folders.waitForExistence(timeout: 15), "watch tab")
        shot("04-watch")

        select(button(beginningWith: "Movies"), "Movies folder")
        select(button(containing: "Paper Boats"), "Paper Boats")
        let play = app.buttons.matching(NSPredicate(format: "label == 'Play' OR label == 'Resume'")).firstMatch
        XCTAssertTrue(play.waitForExistence(timeout: 10), "detail page")
        shot("05-detail")
        select(app.buttons["Add to Favorites"], "film heart")
        XCTAssertTrue(app.buttons["Remove from Favorites"].waitForExistence(timeout: 5), "film marked")
        select(play, "Play")
        sleep(5)
        shot("06-player")
        // The first press only hides the player's controls when they are showing.
        remote.press(.menu)
        if !focusReturns(to: play) { remote.press(.menu) }
        if !focusReturns(to: play) { fail("Menu leaves the player") }
        remote.press(.menu)
        if !app.navigationBars["Movies"].waitForExistence(timeout: 10) { fail("Menu leaves the detail page") }
        remote.press(.menu)
        XCTAssertTrue(folders.waitForExistence(timeout: 10), "and the folder")
        XCTAssertTrue(app.staticTexts["Favorites"].exists, "Favorites row")
        shot("04b-watch-favorites")

        select(button(beginningWith: "Shows"), "Shows folder")
        select(button(beginningWith: "Night Garden"), "Night Garden")
        XCTAssertTrue(app.staticTexts["Season 2"].waitForExistence(timeout: 10), "show page")
        shot("07-show")
        remote.press(.menu)
        remote.press(.menu)
        XCTAssertTrue(folders.waitForExistence(timeout: 10), "back to Watch")

        select(tabs.buttons["Listen"], "Listen tab")
        XCTAssertTrue(app.staticTexts["Quiet Hours"].waitForExistence(timeout: 10), "albums")
        shot("08-listen")
        select(button(containing: "Quiet Hours"), "album")
        XCTAssertTrue(app.staticTexts["Tidewater Records"].waitForExistence(timeout: 10), "album page")
        select(app.buttons["Add to Favorites"], "album heart")
        if !app.buttons["Remove from Favorites"].waitForExistence(timeout: 5) { fail("album marked") }
        longPress(button(containing: "Low Tide"), "track")
        choose("Add to Favorites")
        XCTAssertTrue(button(containing: "Low Tide, Favorite").waitForExistence(timeout: 5), "track marked")
        select(app.buttons["Play"].firstMatch, "Play album")
        sleep(2)
        shot("09-album-playing")
        select(app.buttons["Lumen"], "album artist")
        let first = button(containing: "First Light"), later = button(containing: "Quiet Hours")
        XCTAssertTrue(first.waitForExistence(timeout: 10), "artist page")
        XCTAssertLessThan(first.frame.minX, later.frame.minX, "albums by release date")
        shot("10-artist")
        remote.press(.menu)
        remote.press(.menu)

        // Now Playing sits atop Listen and opens full screen; Play/Pause works on it.
        select(button(beginningWith: "Now Playing"), "Now Playing")
        XCTAssertTrue(app.buttons["Pause"].waitForExistence(timeout: 10), "full-screen Now Playing")
        XCTAssertTrue(app.staticTexts["Quiet Hours · 2021"].exists, "album and year")
        shot("11-now-playing")
        remote.press(.playPause)
        XCTAssertTrue(app.buttons["Play"].waitForExistence(timeout: 5), "remote pauses")
        remote.press(.playPause)
        XCTAssertTrue(app.buttons["Pause"].waitForExistence(timeout: 5), "remote resumes")
        select(app.buttons["Add to Favorites"], "Now Playing heart")
        XCTAssertTrue(app.buttons["Remove from Favorites"].waitForExistence(timeout: 5), "playing song marked")
        remote.press(.menu)
        XCTAssertTrue(button(containing: "Glass Rooms").waitForExistence(timeout: 10), "Menu leaves Now Playing")
        XCTAssertTrue(app.buttons["Pause"].exists, "and the music keeps playing")

        select(button(containing: "Long Weekend"), "two-disc album")
        XCTAssertTrue(app.staticTexts["Disc 2"].waitForExistence(timeout: 10), "disc headers")
        shot("12-two-discs")
        remote.press(.menu)
        select(button(containing: "Glass Rooms"), "hi-res album")
        XCTAssertTrue(app.staticTexts["Hi-Res"].waitForExistence(timeout: 10), "hi-res badge")
        shot("13-hi-res")
        remote.press(.menu)

        // Play/Pause on the remote works on other tabs too, not only on Now Playing.
        select(tabs.buttons["Watch"], "Watch tab")
        XCTAssertTrue(folders.waitForExistence(timeout: 10), "Watch tab")
        remote.press(.down)
        remote.press(.playPause)
        select(tabs.buttons["Listen"], "Listen tab")
        XCTAssertTrue(app.buttons["Play"].waitForExistence(timeout: 5), "remote pauses from Watch")
        select(tabs.buttons["Settings"], "Settings tab")
        XCTAssertTrue(app.buttons["Switch Viewer"].waitForExistence(timeout: 10), "Settings tab")
        remote.press(.playPause)
        select(tabs.buttons["Listen"], "Listen tab")
        XCTAssertTrue(app.buttons["Pause"].waitForExistence(timeout: 5), "remote resumes from Settings")

        // Favorites: the album and both songs, then unmarked again.
        select(app.buttons["Favorites"], "Favorites")
        if !app.staticTexts["Songs"].waitForExistence(timeout: 10) { fail("favorite songs") }
        // Song rows start with the title; Now Playing above also names the current one.
        XCTAssertTrue(button(beginningWith: "First Hour").exists && button(beginningWith: "Low Tide").exists, "both songs")
        XCTAssertTrue(button(containing: "Quiet Hours").exists, "the album")
        shot("13b-listen-favorites")
        for song in ["Low Tide", "First Hour"] {
            longPress(button(beginningWith: song), song)
            choose("Remove from Favorites")
            XCTAssertTrue(button(beginningWith: song).waitForNonExistence(timeout: 5), "\(song) unmarked")
        }
        XCTAssertTrue(app.staticTexts["Songs"].waitForNonExistence(timeout: 5), "no favorite songs left")
        select(button(containing: "Quiet Hours"), "favorite album")
        select(app.buttons["Remove from Favorites"], "album heart")
        remote.press(.menu)
        let empty = app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH 'No favorites yet'")).firstMatch
        XCTAssertTrue(empty.waitForExistence(timeout: 10), "no music favorites left")
        select(app.buttons["Albums"], "Albums")

        select(tabs.buttons["Watch"], "Watch tab")
        select(button(containing: "Paper Boats"), "Paper Boats")
        select(app.buttons["Remove from Favorites"], "film heart")
        remote.press(.menu)
        XCTAssertTrue(app.staticTexts["Favorites"].waitForNonExistence(timeout: 10), "Favorites row gone")

        select(tabs.buttons["Search"], "Search tab")
        // tvOS search has its keyboard on the page, below the tab bar.
        XCTAssertTrue(app.searchFields.firstMatch.waitForExistence(timeout: 10), "search field")
        remote.press(.down)
        app.typeText("night")
        XCTAssertTrue(app.staticTexts["Shows"].waitForExistence(timeout: 10), "search results")
        shot("14-search")

        select(tabs.buttons["Settings"], "Settings tab")
        XCTAssertTrue(app.buttons["Switch Viewer"].waitForExistence(timeout: 10))
        shot("15-settings")
        select(app.buttons["Viewers"], "Viewers")
        select(app.buttons["Add Viewer"], "Add Viewer")
        type("Kid", into: app.textFields["Name"], "name field")
        select(app.switches["Require a PIN"], "Require a PIN")
        type("1234", into: app.secureTextFields.firstMatch, "PIN field")
        select(app.buttons["Shows"], "Shows folder")
        shot("16-new-viewer")
        select(app.buttons["Save"], "Save")
        XCTAssertTrue(button(containing: "Kid").waitForExistence(timeout: 10), "Kid in the list")
        XCTAssertTrue(app.navigationBars["Viewers"].exists, "Save goes back to Viewers")
        shot("17-viewers")
        remote.press(.menu)

        select(app.buttons["Switch Viewer"], "Switch Viewer")
        XCTAssertTrue(picker.waitForExistence(timeout: 10))
        select(button(containing: "Kid"), "Kid")
        XCTAssertTrue(app.buttons["1"].waitForExistence(timeout: 5), "PIN pad")
        remote.press(.menu)
        XCTAssertTrue(app.buttons["1"].waitForNonExistence(timeout: 5), "Menu closes the PIN pad")
        select(button(containing: "Kid"), "Kid")
        XCTAssertTrue(app.buttons["1"].waitForExistence(timeout: 5), "PIN pad again")
        for digit in ["1", "2", "3", "4"] { select(app.buttons[digit], digit) }
        shot("18-pin")
        select(app.buttons["Sign In"], "Sign In")
        XCTAssertTrue(button(beginningWith: "Night Garden").waitForExistence(timeout: 15), "Kid sees the show")
        XCTAssertFalse(button(containing: "Paper Boats").exists, "but not the film")
        XCTAssertFalse(tabs.buttons["Listen"].exists, "nor the music")
        shot("19-kid-watch")

        select(tabs.buttons["Settings"], "Settings tab")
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
        let tabs = app.tabBars.firstMatch
        for _ in 0..<15 where !picker.exists && !tabs.exists { sleep(1) }
        if !picker.exists {
            select(tabs.buttons.element(boundBy: tabs.buttons.count - 1), "profile tab")
            select(app.buttons["Switch Viewer"], "Switch Viewer")
        }
        XCTAssertTrue(picker.waitForExistence(timeout: 10), "viewer picker")
        select(button(containing: "Owner"), "Owner")
        type("123456", into: app.secureTextFields["Owner code"], "owner code")
        select(app.buttons["Sign In"], "Sign In")

        let card = button(containing: "Paper Boats")
        XCTAssertTrue(card.waitForExistence(timeout: 15), "home")
        shot("s1-home")
        select(card, "Paper Boats")
        let play = app.buttons.matching(NSPredicate(format: "label == 'Play' OR label == 'Resume'")).firstMatch
        XCTAssertTrue(play.waitForExistence(timeout: 10), "detail page")
        shot("s2-detail")
        remote.press(.menu)
        if !focusReturns(to: card) { fail("Menu goes back home") }
        shot("s3-back")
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
        XCTAssertTrue(app.tabBars.firstMatch.waitForExistence(timeout: 15), "signed in as the new owner")
    }

    // MARK: Remote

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
            if stuck > 3 { break }
            last = from
            // Midpoints, since a focused element grows over its neighbors.
            if to.midY > from.maxY { remote.press(.down) }
            else if to.midY < from.minY { remote.press(.up) }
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

    /// Holds Select, which opens a context menu.
    private func longPress(_ element: XCUIElement, _ what: String) {
        focus(element, what)
        remote.press(.select, forDuration: 1.5)
    }

    /// Picks the only item of an open context menu, which has focus but doesn't say so.
    private func choose(_ label: String) {
        if !app.otherElements[label].waitForExistence(timeout: 5) { fail("missing menu item \(label)") }
        remote.press(.select)
    }

    private func select(_ element: XCUIElement, _ what: String) {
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

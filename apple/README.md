# Dimsum for iPhone and Apple TV

One SwiftUI target, `Dimsum`, builds for both iOS and tvOS (`supportedDestinations` in `project.yml`). Platform differences are `#if os(tvOS)` in the views. The Xcode project is generated and not checked in.

Needs Xcode 26 and [XcodeGen](https://github.com/yonaskolb/XcodeGen).

```sh
cd apple
cp Config/Local.example.xcconfig Config/Local.xcconfig   # your team, for running on devices
xcodegen generate
open Dimsum.xcodeproj
```

## Build

```sh
xcodebuild -project Dimsum.xcodeproj -scheme Dimsum -destination 'platform=iOS Simulator,name=Dimsum iPhone' build
xcodebuild -project Dimsum.xcodeproj -scheme Dimsum -destination 'platform=tvOS Simulator,name=Dimsum TV' build
```

## UI tests

There is no CI for the app, so test locally with `ui-test.sh` (from `apple/`):

```sh
./ui-test.sh tv              # smoke test, ~30 s warm: connect, sign in, home, a film's page, back
./ui-test.sh ios             # the same on iPhone
./ui-test.sh tv --full       # every test (~5 min TV, ~7 min iOS)
./ui-test.sh ios -only-testing:DimsumUITests/Tour/testFavorites   # one test
```

The workflow:

- Iterate with the smoke tests and `-only-testing` for the screens you changed.
- Run `--full` on both platforms once, before merging app changes.
- Never boot extra simulators. `ui-test.sh` uses two shared ones, "Dimsum TV" and "Dimsum iPhone" (made if missing), and keeps only one of them running. If you do make one, delete it when done (`xcrun simctl delete <name>`).

`ui-test.sh` runs one test run at a time on the Mac: it waits (and says so) while another checkout's run holds `~/Library/Caches/dimsum/ui-test.lock`, and clears the lock if that run died. Each run reinstalls the app, starts a fresh test server on a free port, builds into `build/DerivedData` (kept per checkout) and saves screenshots, the log and the result bundle in `build/ui-tests/<platform>-<time>/`. Look through the screenshots, since the tests only check that screens are reachable.

The server it starts is `test-server.sh`, which you can also run on its own for Xcode or a device:

```sh
./test-server.sh   # http://localhost:18096, owner "Owner" with code 123456
```

It builds the server from `../server` into `~/Library/Caches/dimsum/target` and makes the test media with ffmpeg into `~/Library/Caches/dimsum/media-v<N>`, both shared by every checkout, so only the first run pays for them. Bump `N` in the script when you change the media. It creates the owner, sets the progress the tours expect and clears the owner's favorites. Its data stays in `/tmp/dimsum-test`; pass a directory and port to run another (`./test-server.sh /tmp/other 18097`). Restart it before the iOS tour: the tours change progress and viewers.

| Scheme | Target | Tests |
|---|---|---|
| `Dimsum` | `DimsumUITests` (iOS) | `Smoke`; `Tour` walks Home, Movies & Shows, detail and show pages, Music, album, artist, Now Playing, Search and Profile by touch; `Viewers` limits a viewer to one folder |
| `DimsumTV` | `DimsumTVUITests` (tvOS) | `TVTour.testSmoke`; `TVTour.testTour` walks connect, sign-in, Home, Movies & Shows, detail and show pages, Music, Favorites, Search, Profile, Viewers and the PIN pad with Siri Remote presses |

Without `ui-test.sh`, point the tests at a server yourself:

```sh
TEST_RUNNER_DIMSUM_TEST_SERVER=http://localhost:18096 \
  xcodebuild test -project Dimsum.xcodeproj -scheme Dimsum -destination 'platform=iOS Simulator,name=Dimsum iPhone'
TEST_RUNNER_DIMSUM_TEST_SERVER=http://localhost:18096 \
  xcodebuild test -project Dimsum.xcodeproj -scheme DimsumTV -destination 'platform=tvOS Simulator,name=Dimsum TV'
```

Screenshots of each screen go to `DIMSUM_SHOTS` (`/tmp/dimsum-ui` for iOS, `/tmp/dimsum-tv-ui` for tvOS); look through them, since the tests only check that screens are reachable. `TVTour.testOwnerSetup` also runs the first-run setup when `TEST_RUNNER_DIMSUM_FRESH_SERVER` points at a server with no owner yet.

## Design

The Apple TV–style design is in `Design/DESIGN.md` (research in `Design/RESEARCH.md`); its tokens and components are in `Dimsum/Design/`. Build screens from them: `Shelf`, `LandscapeCard`, `HeroHeader`, `.dsButton(...)`.

## Apple TV notes

- Every control must be reachable with the arrows. Use the design system's styles (`.lockupButton()` for cards, `.dsButton(...)`, `RowButtonStyle`, `PillButtonStyle`); `.plain` buttons barely show focus on TV. Rows of pills or buttons above a grid need `.wideFocusRow()`.
- Keep toolbar buttons off tvOS screens; put the action in the content (Add Viewer, Save).
- A List row holding a `NavigationLink` takes focus as one cell, hiding any other buttons in it.
- Menu backs out of everything: pushed pages, the player, the PIN pad and code screen (full-screen covers).
- The tvOS icon and Top Shelf images are drawn by `swift Design/tv-icons.swift`.

# Research: an Apple TV–style Dimsum

Issue #Dimsum/23. The user said: "It's so ugly on TV. We really need some research and design." Their direction: model the app on the **Apple TV app**, treat family videos as an ordinary folder, and make it look great even though there is no TMDB key. Most films and videos only have frame grabs.

Sources are linked inline. Apple's HIG pages were read through their DocC JSON. Anything marked *(unverified)* comes from screenshots or common knowledge, not a primary source.

## 1. Apple HIG for tvOS: the numbers we design to

### Canvas and safe area
- **Canvas:** 1920×1080 pt @1x.
- **Safe area:** "Inset primary content **60 points from the top and bottom** of the screen, and **80 points from the sides**" ([HIG Layout › tvOS](https://developer.apple.com/design/human-interface-guidelines/layout#tvOS)).
- **Viewing distance:** "often 8 feet or more" ([Designing for tvOS](https://developer.apple.com/design/human-interface-guidelines/designing-for-tvos)).

### Grid
From [HIG Layout › Grids](https://developer.apple.com/design/human-interface-guidelines/layout#Grids). The usable width is 1760 pt (1920 − 2×80), with 40 pt gutters.

| Columns | Item width | Use in Dimsum |
|---|---|---|
| 3 | 560 pt | Up Next (wide landscape) |
| 4 | 410 pt | Landscape lockups: films, shows, episodes |
| 5 | 320 pt | — |
| 6 | 260 pt | Album covers, posters |
| 7 | 217 pt | Artist circles |

Minimum vertical spacing between rows is 100 pt. Rows that have titles need more.

### Focus
- On tvOS, focus *is* the interface. Focused items lift, sway, and get a specular highlight (parallax).
- The HIG gives **no number for focus scale**. Top Shelf focused and unfocused sizes imply about 1.09–1.14× ([Top Shelf](https://developer.apple.com/design/human-interface-guidelines/top-shelf)).
- tvOS 26 adds Liquid Glass to focused images and buttons ([Materials](https://developer.apple.com/design/human-interface-guidelines/materials#tvOS)).

### Lockups
- tvOS has four kinds: cards, caption buttons, monograms, and posters.
- Keep lockup sizes consistent within a row ([Lockups](https://developer.apple.com/design/human-interface-guidelines/lockups)).
- SwiftUI's native lockup is `Button { … }.buttonStyle(.borderless)` with `.hoverEffect(.highlight)` on the image. The image lifts and shines, and the caption moves out of the way ([WWDC23 What's new in SwiftUI](https://developer.apple.com/videos/play/wwdc2023/10148/), [WWDC24 Migrate your TVML app to SwiftUI](https://developer.apple.com/videos/play/wwdc2024/10207/)).

### Type
tvOS text styles ([Typography](https://developer.apple.com/design/human-interface-guidelines/typography)). Minimum size is 23 pt and the default is 29 pt. tvOS 27 adds a system text-size setting, so use text styles, not fixed sizes.

| Style | Size / leading (pt) |
|---|---|
| Title 1 | 76/96 |
| Title 2 | 57/66 |
| Title 3 | 48/56 |
| Headline | 38/46 |
| Callout | 31/38 |
| Body | 29/36 |
| Caption 1 | 25/32 |
| Caption 2 | 23/30 |

### Tab bar
- The tab bar is 68 pt tall, with its top edge 46 pt from the top of the screen. It is translucent and scrolls away with the content. Menu returns focus to it ([Tab bars](https://developer.apple.com/design/human-interface-guidelines/tab-bars#tvOS)).
- The Apple TV app itself switched to a left **sidebar** in tvOS 17.2. Any app can have one from tvOS 18 with `.tabViewStyle(.sidebarAdaptable)`.

### Video overlays
Keep them small and translucent ([Playing video](https://developer.apple.com/design/human-interface-guidelines/playing-video)).

### SwiftUI recipes (WWDC24 10207, the best single reference)
- **Shelf:** `ScrollView(.horizontal) { LazyHStack(spacing: 40) }` with `.scrollClipDisabled()`, aligned to the safe area so neighboring items peek in.
- **Landing page:** a full-bleed backdrop masked with a gradient (opaque to 0.45, clear by 0.8), and the header pushed down so the buttons sit low on screen.
- **Navigation:** `focusSection()` for rows that must be reachable from anywhere below them.
- **Search:** a 4-column 16:9 grid.

## 2. Anatomy of Apple's apps

### Apple TV app
- **Home:**
  - A full-bleed **featured carousel** at the top; press right to advance it.
  - **Continue Watching** (formerly Up Next) as 16:9 tiles with progress bars.
  - Then shelves. Selecting a shelf's title opens "see all" ([Find things to watch](https://support.apple.com/guide/tv/atvb7d7bec9f/tvos)).
  - From tvOS 18.4, Continue Watching sits at the top.
- **Continue Watching art:** Settings offers "**Still Frame** … or Poster Art" ([tvOS 18 TV settings](https://support.apple.com/guide/tv/adjust-tv-app-settings-atvbae11a68b/18.0/tvos/18.0)). This is Apple's own precedent for frame-grab lockups.
- **Product page:**
  - A full-bleed 16:9 key art backdrop and a title treatment (a 4320×1300 logo).
  - A metadata line with badges, then Play/Resume plus secondary actions.
  - Below: the season picker and an **episode row of 16:9 keyframes**, then related items and an Information block ([artwork spec](https://tvpartners.apple.com/support/3708-artwork-requirements)).
  - Episode tiles and Continue Watching both use 16:9 keyframe art.
- **Player:**
  - Swipe down for Info, Chapters, and Continue Watching tabs. Swipe up for subtitles and audio.
  - Scrubbing shows thumbnails ([Control video playback](https://support.apple.com/guide/tv/atvb7944597f/tvos)).
- **tvOS 26:**
  - Posters move back to 2:3 Liquid Glass poster art.
  - Playback controls become glass ([Newsroom](https://www.apple.com/newsroom/2025/06/apple-tv-brings-a-beautiful-redesign-and-enhanced-home-entertainment-experience/)).

### Apple Music on tvOS
- Square album grid. An album page has the cover on the left and the tracklist on the right *(unverified, from screenshots)*.
- **Now Playing:** large cover over a blurred-art background, a timeline with elapsed and remaining time, and controls. Swipe down for queue and lyrics ([Control music playback](https://support.apple.com/en-ca/guide/tv/atvbef12564e/tvos)).
- tvOS 27 adds a sidebar and Hi-Res Lossless.

## 3. Self-hosted apps with weak metadata

- **Infuse**
  - **What it does:** With local metadata, items keep "only filenames and auto-generated thumbnails (in portrait mode)" ([Firecore forum](https://community.firecore.com/t/how-to-handle-meta-on-home-made-files/42149)). Stray pictures in a folder override the generated ones.
  - **What we take from it:** Great playback, but cropping a frame to a portrait poster looks bad.
- **Plex**
  - **What it does:** "Other Videos" libraries use frames taken from the video. Orientation is inconsistent across clients, and users call it "a big mess" ([forum](https://forums.plex.tv/t/posters-thumbnails-used-for-home-movies-other-videos/829939)). The 2025 redesign drew a backlash for leaving tvOS conventions; Plex restored its left navigation ([Neowin](https://neowin.net/news/plex-reverts-tv-app-layout-after-intense-user-backlash/)).
  - **What we take from it:** Pick one orientation for frame art and stay native.
- **Channels DVR**
  - **What it does:** Imported videos get a frame pulled from the video. Titles appeared only on focus, which "has not scaled well", so they shipped titled placeholders ([community](https://community.getchannels.com/t/other-videos-thumbnails/35811/11)).
  - **What we take from it:** **Always show titles under frame art.**
- **Jellyfin / Swiftfin**
  - **What it does:** The server grabs a frame at 10% of runtime and runs ffmpeg `thumbnail` to pick the best of a batch ([VideoImageProvider.cs](https://github.com/jellyfin/jellyfin/blob/master/MediaBrowser.Providers/MediaInfo/VideoImageProvider.cs)).
  - **What we take from it:** We now do the same.

## 4. Making a library without posters look good

1. **Landscape-first lockups.**
   - Frame grabs are 16:9, so are Apple's episode and Continue Watching tiles, and its "Still Frame" option exists for exactly this.
   - Every video lockup in Dimsum is 16:9 and the title is always visible.
2. **Choose the frame carefully.**
   - Before this change the server grabbed one frame at 10% (capped at 5 min), 600 px wide. It could land on a fade or a black frame, and it was too small for a TV backdrop.
   - **Done in this PR:** `thumbnail=48`, which picks the most typical of about 2 s of frames, skipping fades and black. Output is up to 1280 px wide.
   - Also new: `?kind=still` forces a frame even when a poster sits beside the file. Episode rows need this, because a show's `poster.jpg` would otherwise stand in for every episode.
   - **Later:** sample 5–10 timestamps between 10% and 30%. Reject frames with `blackframe` pblack over 90% or low `signalstats` variance, score the rest for sharpness and colorfulness, and let the owner override the choice.
3. **Backdrops from the frame.**
   - Detail pages and Home use the frame full-bleed, with a scrim from the left and from the bottom into the canvas.
   - Album pages and Now Playing blur the cover into a color field.
   - tvOS 26's `backgroundExtensionEffect()` is an option later.
4. **Generated title cards** (`TitleCard`). When there is no picture at all (audio without a cover, a failed grab), draw:
   - a muted two-tone gradient chosen from the title's hash (8 film-like pairs),
   - the title set in serif type,
   - and a faint glyph.

   The same title always gets the same card, like TVUIKit monograms and Channels' titled placeholders.
5. **Typography as the title treatment.**
   - With no logos, the title goes where Apple puts the logo: SF Pro Bold at Title 1 scale, then an eyebrow (orange small caps for the folder or show) and a metadata line.
6. **Posters still count.**
   - If a folder has `poster.jpg` or `<file>-poster.jpg`, cards show the poster inside the 16:9 frame over a blurred copy of itself.
   - The detail page also shows the real 2:3 poster beside the title.
   - `PosterCard` (2:3) is ready for when metadata arrives (#Dimsum/24).

## 5. Critique of the current TV app (before this PR)

Screenshots: PR #14 and #16.

- **Connect**
  - A narrow phone-style form floating in a gray void.
  - Orange tinted labels on gray platters.
  - The progress spinner sits beside a section header.
- **Who's watching?**
  - One small avatar, top-center, over a dead gray gradient.
  - "Change Server" floats in the top-right corner, where the remote barely reaches.
  - The name is orange, which is the focus color, so it is unclear what has focus.
- **Watch**
  - A greyed, centered "Watch" navigation title that tvOS draws, with a huge gap below it.
  - Continue Watching is two cards **inside gray platters** (the `.card` style), with captions jammed against the art.
  - Then **"Folders" as full-width settings-style rows**. Browsing by folder is a filesystem, not a library.
  - Rainbow test patterns make every tile look broken.
- **Detail**
  - A small 16:9 thumbnail on the left with buttons crammed on the right, so it reads like a settings page, not a product page.
  - The Subtitles picker is a list row inside a box.
  - Orange labels on gray buttons. No backdrop, no hierarchy, about 60% of the screen empty.
- **Show**
  - A greyed title, then a single full-width white "Resume S2 E1" bar that dominates the page.
  - Episodes are a **vertical list** of small thumbnails with chevrons, a UIKit table on a TV.
  - "Season 1/2" appear as faint gray section headers.
- **Listen**
  - The segmented control spans the screen at the same weight as the content.
  - Album cards are captions in gray platters.
  - Flat gradient covers.
- **Album**
  - The cover and a stack of five gray metadata lines, a gray pill for the artist, and a stack of full-width platters for the tracks.
  - The playing track is orange, which competes with focus.
  - It works, but it isn't designed.
- **Now Playing**
  - The best screen: big art, blurred background.
  - Buttons are gray squircles with **orange glyphs**, and the focused one is a pale blue-gray. The palette is off.
- **Search**
  - The system keyboard (fine) over a **List** of tiny 80 pt thumbnails, a tiny TV icon, and chevrons.
- **Settings**
  - A greyed title and a plain grouped list.
  - The badge's key glyph clips. "Change server" is red text floating in the list.

**Common threads:**
1. **iOS patterns ported to TV:** lists, chevrons, segmented controls, navigation titles.
2. **No backdrops or imagery hierarchy.** Thumbnails are small and boxed.
3. **Orange tint everywhere,** which fights the white focus and reads as "selected".
4. **Folders instead of kinds of content.**
5. **Test-pattern media,** so even good layouts look broken.

# Design: Dimsum on Apple TV (and iPhone)

Issue #Dimsum/23. This spec builds on [RESEARCH.md](RESEARCH.md). The design system lives in `apple/Dimsum/Design/`. The screens are in `apple/Dimsum/Views/`.

## Principles
1. **Apple TV first.** Use full-bleed imagery, focus-driven lockups, and shelves on the HIG grid. No iOS lists, chevrons, or navigation titles on TV.
2. **Frames are first-class art.** Every video lockup is 16:9 and has a visible title. Posters are a bonus, never a requirement.
3. **Browse by kind, not by folder.** Home, Movies & Shows, and Music. Folders (Family included) are only metadata: the eyebrow, and Information on the detail page.
4. **Quiet chrome, loud content.** Use a near-black canvas and white type. Orange appears only for progress, "now playing", and eyebrows, so it never looks like focus.

## Information architecture

| Tab | Contents |
|---|---|
| **Home** | Hero (what to watch now) · Up Next · Recently Added · Shows · Movies |
| **Movies & Shows** | Filter pills (All / Shows / Movies) · Shows grid · Movies grid, A–Z, across all video folders |
| **Live TV** | Favorites shelf · Source selector (when multiple sources exist) · Clean category pills (All / Favorites / deduplicated categories) · Inline channel filter (iPhone) · Compact Channel Guide List with Grid toggle (iPhone) or 16:9 focus-sectioned channel grid (tvOS) · Paged loading (hidden when no IPTV channels or enabled sources exist) |
| **Music** | Now Playing banner (TV) · Artists shelf (circles) · Albums grid |
| **Search** | Keyboard · results as shelves: Shows, Movies, Episodes, Live TV, Artists, Albums, Songs |
| **Profile** (*viewer's name*) | Avatar · Switch Viewer · Library (Viewers, Look for New Files) · Live TV (IPTV Sources, owner only) · Server (Address, Change server) |

- Tabs are hidden when they would be empty. A viewer limited to Shows sees no Music.
- Pushed pages: film or episode detail, show, album, artist. Now Playing is a full-screen cover.
- On tvOS, detail and show pages hide the tab bar, as Apple TV's product pages do. Menu goes back.

## Screens

### Home
- **Hero**
  - Full-bleed backdrop that runs under the tab bar: the frame of the latest item in progress, otherwise the newest film or show. Height 860 pt.
  - Bottom-left, on the safe-area margin:
    - orange eyebrow ("CONTINUE WATCHING", "NEW IN FAMILY", "NEW EPISODES");
    - the title in Display type;
    - a metadata line: `S1 E2 · Roots · 2 min`;
    - a progress bar with time left;
    - **Resume/Play** (primary) and **Details** (secondary).
- **Up Next:** 560 pt (3-column) landscape cards with the episode code as eyebrow and a progress bar. **Select plays.** Long press offers Details, Play from Beginning, Go to Show, and Mark as Watched.
- **Recently Added:** films and shows, newest first.
- **Shows** and **Movies:** 410 pt (4-column) shelves.

### Movies & Shows
- Page title on the grid. Filter pills (focused: white; selected: a soft platter).
- Then section header, count, and a 4-column grid, for Shows and then Movies.
- Home videos are films, so they appear in Movies (see Open questions).

### Film or episode detail
- Full-screen still as backdrop, with a scrim from the left and the bottom.
- Bottom-left:
  - eyebrow (folder, or `Show · S1 E2`);
  - title;
  - `2021 · 2h 4m · 4K · DTS-HD MA 7.1` (year, length, resolution, the chosen audio track's source format) and a `CC` badge;
  - progress and time left;
  - buttons: **Resume**, **From Start**, then round icon buttons for **Audio** (menu, when there is more than one track; rows read `English · TrueHD 7.1 Atmos`), **Subtitles** (menu), and **Mark as Watched**.
- When the folder has a poster, the 2:3 poster sits at bottom-right.
- Below the fold: **More Episodes** (for episodes), then the **Information** card (length, year, folder, audio tracks, subtitles).

### Show
- Hero of 720 pt from the up-next episode's frame (not the poster), with the folder as eyebrow, `2 Seasons · 1 of 3 watched`, and **Play S1 E2**.
- **Season pills**, then that season's **episode row**: 16:9 frames with "EPISODE 2" eyebrow, title, time left or Watched, a progress bar, and a watched check.
- Selecting an episode plays it, continuing through the rest. Long press: Details, Mark as Watched.

### Music
- **Now Playing banner** (TV): a wide card over the blurred cover, with cover, NOW PLAYING, title, artist · album, progress, and an animated waveform. Opens Now Playing.
- **Artists:** 7-column circles.
- **Albums:** a 6-column grid of square covers with title and artist.

### Album
- The background is the cover blurred into a color field.
- **TV:** left column (500 pt) holds the cover, title, artist pill, `AMBIENT · 2021` and quality badge, then Play and Shuffle. The right column holds the tracks (focused row: a white platter), with disc headers, then release date, length, and label.
- **iPhone:** centered stack, then the tracks.

### Now Playing (TV)
- Blurred cover field, a 720 pt cover, and the title in Display type.
- Artist, `album · year` and quality badge, an 8 pt progress bar with times.
- Round glass controls: previous, play/pause (focused by default), next, shuffle (orange when on). Then `UP NEXT …`.
- The remote's Play/Pause works everywhere.

### Search
- The system keyboard, with results as the same shelves and lockups used everywhere else. Songs are rows.

### Who's watching? (profile picker)
- Warm radial glow over the canvas, the app mark, "Who's watching?" in Display type.
- 220 pt avatars that lift 1.12× with a shadow on focus; unfocused avatars dim to 75%.
- **Change Server** is a real button at the bottom, not in a corner.

### Profile
- Large avatar, name, role, and Switch Viewer.
- Grouped rows on a raised card (max width 1000), with focus as a white platter.
- Owners see a `LIVE TV` section with **IPTV Sources** to manage playlists and EPG feeds.

### Live TV & IPTV
Live TV is designed to feel native to the Apple TV app and Channels DVR—quiet dark glass, generous channel logo framing, and glanceable live EPG—never a dense spreadsheet or list of URLs.

- **Tab visibility:** **Live TV** auto-appears in `TVRootTabs` (tvOS) and `TabView` (iOS) whenever the server has IPTV channels or an enabled IPTV source, and is hidden otherwise so non-IPTV users see zero clutter.
- **16:9 Live Channel Card (`ChannelCard`, tvOS & iPhone Grid):**
  - Subtle dark-glass gradient canvas (`#141722` → `#1C2030` with a faint radial top-right highlight and hairline inner border) so both white and dark transparent channel logos read cleanly without harsh boxes.
  - Centered, generously padded channel logo (`scaledToFit`, never stretched or cropped) with inner rounded corners (`cornerRadius: 8`) and extra top clearance below the `• LIVE` badge so opaque white-background logos look sharp and never collide with the `• LIVE` pill. When a channel has no logo or it fails to load, falls back to a crisp typographic monogram (2–3 initials derived from the channel name) paired with a faint TV glyph over a deterministic muted gradient.
  - Top-left: translucent dark pill with a 6 pt live red dot and tracked `"LIVE"` label.
  - Top-right: subtle pink filled heart badge when favorited.
  - Bottom edge of the 16:9 frame: slim `DS.Color.accent` `ProgressBar` showing live progress through the current EPG programme (`now`) when start/stop timestamps are present.
  - Below the frame (`Caption`): channel name (`cardTitle`), current EPG programme title (`now.title`, `cardSubtitle`, primary-secondary contrast), and a quiet `Up next: <next.title>` hint (`tertiary`) when available.
  - Uses `.lockupButton()` and `.lockupArt()` so only the 16:9 tile lifts and shines on tvOS focus while captions remain sharp. Long press (context menu) toggles Favorite or plays immediately.
- **Compact Channel Guide List (`ChannelRow`, iPhone default):**
  - On iPhone, Live TV defaults to a crisp, scannable **Channel Guide List** showing ~8 channels per screen so large playlists (1,000–2,500+ channels) are effortless to browse.
  - Left: 64×40 dark-glass rounded tile (`cornerRadius: 8`) with generously padded logo (with inner rounded corners on opaque/white logos) or monogram fallback.
  - Middle: channel name (1 line, bold), live EPG show title (`now.title`) or category subtitle, and a slim `DS.Color.accent` progress bar when EPG is active.
  - Right: subtle live red dot + one-tap favorite heart button (long press also opens the context menu).
  - A **List / Grid toggle** button in the iPhone navigation bar switches between the compact Guide List and the 2-column 16:9 `ChannelCard` grid anytime (persisted per device).
- **Live TV Guide (`LiveTVView`):**
  - **Favorites shelf** at the top (`Shelf(title: "Favorites")`) when any channels are favorited (hidden while an inline search query is active), for 1-click zapping.
  - **Source + Clean Category filtering** powered by `GET /api/iptv/filters?source_id=` (falling back to `/api/iptv/groups` on older servers):
    - When multiple enabled sources exist, a **Source** selector (`All Sources` + each source name with channel count — a compact menu pill on iPhone, a focusable pill row on tvOS) scopes the Category pills and channel list dynamically.
    - Clean, deduplicated horizontal **Category** pills (`All`, `Favorites`, plus split categories sorted by popularity DESC — no `"Culture;Documentary"` clutter) using `PillButtonStyle` inside a horizontal `ScrollView` with `.wideFocusRow()` / `.tvFocusSection()`.
  - **Inline quick filter / search (iPhone):** `.searchable(placement: .navigationBarDrawer(displayMode: .automatic), prompt: "Filter channels")` queries `/api/iptv/channels?q=...` (debounced ~250 ms) so viewers can jump straight to a channel without leaving Live TV.
  - **Paged loading:** fetches pages of 80 channels via `limit` & `offset` reading `X-Total-Count`, displays accurate total counts in the section header, and auto-loads / shows a `"Load More"` footer when `channels.count < totalChannels`.
  - **Calm states:** inline syncing banner (`"Updating channels…"` with a subtle spinner) when a source was recently added and is still indexing; clean `EmptyState` with an owner shortcut to **Manage Sources** when no channels are loaded; clear `ErrorState` with retry on failure.
- **IPTV Sources Management (`IPTVSourcesView`):**
  - iPhone-first, polished on both iOS and tvOS, reached from Profile → `LIVE TV` → **IPTV Sources** (owner only).
  - Each source sits in a `DS.Color.raised` hairline-bordered card showing the source name, a status dot (green = synced with channel count and relative `"Updated 5m ago"`, amber = syncing, red = error message), and clear actions for Refresh, Enable/Disable toggle, Edit, and Delete.
  - **Add / Edit Source sheet:** dark `onboardingBackdrop()` + `DS.Color.raised` card form with Name, M3U/M3U8 URL (with a one-tap **Paste** button on iOS), collapsible/optional **EPG & Refresh** section (XMLTV EPG URL + refresh interval), and inline `OnboardingErrorBanner` validation errors.
- **Live Playback (`VideoPlayerView`):**
  - Opens directly into live playback via `/api/iptv/channels/{id}/play` with no resume seek, no progress persistence, and no Up Next proposal.
  - tvOS swipe-down Info panel (`externalMetadata`) displays the channel name, group, current EPG show title, description, time window (`19:00 – 20:00`), and channel logo artwork.
  - Transport bar menu on tvOS (and quick favorite button on iOS) lets viewers toggle Favorite without leaving the stream; iOS enables AirPlay (`allowsExternalPlayback = true`).
- **Search integration (`SearchView`):** matching IPTV channels appear in a dedicated **Live TV** shelf alongside Shows, Movies, Episodes, Artists, Albums, and Songs.

## Design system

### Tokens (`Design/Tokens.swift`)

| Token | tvOS | iPhone |
|---|---|---|
| `margin` (safe area) | 80 | 20 |
| `gutter` | 40 | 12 |
| `shelfGap` | 64 | 28 |
| `landscape` | 410 (4 col) | 250 |
| `wideLandscape` | 560 (3 col) | 300 |
| `square` / `poster` | 260 (6 col) | 160 / 130 |
| `circle` | 217 (7 col) | 110 |
| `radius` | 12 | 10 |
| `heroHeight` | 860 | 520 |
| `focusScale` (buttons, pills) | 1.08 | 1 |

- **Color:**
  - `canvas` #090A0E;
  - text white at 100% (primary), 62% (secondary), 38% (tertiary);
  - `raised` white 8%, `hairline` white 12%;
  - `accent` Dimsum orange #FF9E33, only for progress, now playing, and eyebrows.
  - The app is always dark.
- **Type:** text styles only, so tvOS 27's text size setting scales them.

  | Token | Style |
  |---|---|
  | `display` | largeTitle bold |
  | `pageTitle` | title bold |
  | `shelfTitle` | title3 semibold |
  | `cardTitle` | callout medium |
  | `cardSubtitle` | caption |
  | `meta` | callout medium |
  | `eyebrow` | caption bold, tracked caps |

- **Motion:**
  - focus spring (response 0.3, damping 0.75);
  - image fade-in 0.35 s ease-out;
  - lockups use the system highlight (lift, specular, parallax).

### Components

| Component | File | Notes |
|---|---|---|
| `ArtView` | Art.swift | Picture at a fixed aspect. Fills it, shows a poster in a landscape frame (over its own blur), or falls back to a generated `TitleCard`. |
| `TitleCard` | Art.swift | Gradient picked by title hash, serif title, faint glyph. |
| `Backdrop` | Art.swift | Full-bleed frame with left and bottom scrims. `blurred` for covers. |
| `ImageCache` / `RemoteImage` | Art.swift | Shared decode cache. Remembers misses. |
| `LandscapeCard` | Components.swift | 16:9, eyebrow, title, subtitle, progress, watched check. |
| `ChannelCard` / `ChannelRow` | LiveTVView.swift | 16:9 dark-glass live channel tile (tvOS & iOS Grid) and 64×40 compact guide row (iPhone default): padded rounded-corner logo or monogram, LIVE indicator, favorite heart, EPG progress bar, now/next caption. |
| `PosterCard` | Components.swift | 2:3, for real posters and future metadata. |
| `SquareCard` / `CircleCard` | Components.swift | Albums and artists. |
| `PosterInset` | Components.swift | A real poster beside a detail title, only when one exists. |
| `Shelf` | Components.swift | Titled horizontal row. Edge to edge, safe-area aligned, a focus section. |
| `CardGrid` | Components.swift | HIG fixed columns on TV; 2 or 3 flexible columns on iPhone. |
| `HeroHeader` | Hero.swift | Backdrop, eyebrow, display title, `MetaLine`, progress, actions. |
| `MetaLine`, `Badge`, `ProgressBar`, `WatchedMark`, `Caption`, `SectionHeader` | Components.swift | Small parts. |
| `DSButtonStyle` (`.dsButton(.primary/.secondary/.icon)`) | Components.swift | TV: a platter that turns white with black text on focus and lifts. iPhone: white primary, translucent secondary. |
| `PillButtonStyle`, `RowButtonStyle`, `ProfileButtonStyle` | HomeView, Components, ViewersView | Filters and seasons, list rows, avatars. |
| `EmptyState`, `ErrorState`, `LoadingShelves` | Components.swift | Empty, error, and ghost-shelf loading states. |

- Lockups use `.lockupButton()`, which is `.borderless` on TV.
- The art inside uses `.lockupArt()` (`hoverEffect(.highlight)`), so only the picture lifts and the caption stays readable.

### iPhone adaptations
- Bottom tab bar with up to five tabs (**Home**, **Movies & Shows**, **Live TV**, **Music**, **Search**), so iPhone never collapses tabs into a "More" list. **Profile** opens from the viewer's circular avatar button in the top-right corner of every root tab (matching the Apple TV app on iPhone).
- Large titles on root pages; the Home hero runs under the status bar (navigation bar hidden).
- Detail and show pages use a 520 or 420 pt hero with a transparent navigation bar.
- **Smart Music mini-player (`NowPlayingCard`):** floats above the tab bar (thick material) and opens the Now Playing sheet over the blurred cover. On **Home**, **Movies & Shows**, and **Live TV**, it appears only while music is actively playing (`audio.isPlaying`) and hides automatically when paused so it never crowds video or Live TV content. On **Music** and **Search**, it stays visible whenever a track is loaded (`audio.current != nil`) and displays a compact dismiss (`×`) button when paused to clear playback. `.miniPlayerClearance()` reserves bottom scroll padding only when the mini-player is actually visible on the active tab.

## Server and test data changes in this PR
- `GET /api/items/{id}/image`:
  - frame grabs now use ffmpeg `thumbnail=48`, which skips fades and black frames, at up to 1280 px;
  - `?kind=still` returns a frame even when a poster exists;
  - the cache file name is versioned (`-v2`).
- `apple/test-server.sh` builds a library that looks real:
  - `Design/test-art.swift` paints landscape stills (sea, dusk, snow, night garden, city, bokeh), two film posters, a show poster, and album sleeves;
  - videos are those stills with a slow push-in, faded up from black;
  - new: three more films, a second show (Coastline), and a **Family** folder.

## Open questions for the user
1. **Top tab bar or sidebar?** The Apple TV app moved to a left sidebar in tvOS 17.2. This prototype uses the top tab bar you asked for. `.sidebarAdaptable` needs tvOS 18, and our minimum is 17.
2. **Home videos inside Movies, or their own row?** Today Family clips sit among films, by kind. A "From your folders" shelf per folder on Home is an alternative.
3. **Should selecting Up Next and episode cards play right away** (Apple's behavior, as built here), or open the detail page?
4. **Should the hero carousel auto-advance** through several items? It is a single item now.
5. **Server art choice:** a per-item "choose frame" in the owner's tools, and a `poster: true` flag in item JSON so shelves can pick 2:3 lockups when a folder is fully postered?
6. **Always dark, even on iPhone in light mode?** Dark is forced on both platforms now.

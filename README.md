# Dimsum

A self-hosted media server for your own movies, shows and music, with an Apple TV and iPhone app.

- **Server** (`server/`): one Rust binary. It catalogs your folders, serves files Apple devices can play as they are, repackages the rest into HLS without re-encoding, and re-encodes only when it has to (on the GPU when there is one).
- **App** (`apple/`): one SwiftUI app for Apple TV and iPhone, with Watch and Listen, on Apple's own player. See [apple/README.md](apple/README.md) to build and test it.

## How playback works

For each file the server picks the cheapest path the device can play:

1. **Direct**: MP4/MOV with H.264 or HEVC (`hvc1`) and AAC, AC-3, E-AC-3, MP3, ALAC or FLAC audio is served as-is, with byte ranges.
2. **Repackage**: anything else with H.264 or HEVC video (MKV, `hev1` MP4, ...) is cut into fMP4 HLS segments with the video copied untouched, so HDR10, HLG and Dolby Vision survive. Audio Apple TV can't use (TrueHD, DTS, ...) is converted to E-AC-3 5.1 or AAC stereo.
3. **Re-encode**: other video codecs, or a client asking for a lower height or bitrate, get H.264 at 6-second keyframes.

Music in a format Apple players can't open (Ogg, Opus, WMA, ...) is converted to AAC once and cached.

### Hardware encoding

`hwaccel = "auto"` (the default) runs a one-second test encode at startup and uses the first encoder that works:

| Encoder | Config | Status |
|---|---|---|
| VAAPI (AMD, Intel on Linux) | `vaapi` | supported |
| CPU (libx264) | `software` | supported |
| NVENC, Quick Sync, VideoToolbox | | planned |

HDR video is never re-encoded (the encoders above produce 8-bit SDR), so HDR files need H.264 or HEVC to play.

## Run it

```sh
cp dimsum.example.json config/dimsum.json   # list your media folders
cp docker-compose.example.yml docker-compose.yml
docker compose up -d
```

Or build and run the binary (needs `ffmpeg` and `ffprobe` on `PATH`):

```sh
cd server && cargo run --release -- --config ../dimsum.example.json
```

Apps find the server on the local network by itself (Bonjour, `_dimsum._tcp`). That needs the container on the host's network, as in the example compose file; with port mapping instead, type the address in the app.

### Library layout

Register any folders under `libraries` in the config; any folder can hold anything, and each file is sorted by itself:

- **Music**: audio files. Tags first (artist, album artist, album, track, release date, genre, label, composer), else `Artist/Album/track.flac`. Albums group on album artist and album; a compilation without an album artist is by "Various Artists".
- **Episodes**: videos named like `Show.Name.S01E02.Title.mkv` or `1x02`. The show comes from the file name, or for a bare `S01E02.mkv` from the nearest folder that isn't `Season 1`, `S01` or `Specials`.
- **Films**: every other video; titles and years from names like `Blade Runner 2049 (2017).mkv`.

Subtitles: text ones inside the file, or `.srt`, `.vtt` and `.ass` files named like the video (`Film.srt`, `Film.en.srt`, `Film.en.forced.srt`). Picture subtitles (PGS, VobSub) aren't supported.

Pictures: `poster.jpg`, `cover.jpg`, `folder.jpg` or `<file name>.jpg` next to the file; otherwise embedded cover art or a frame from the video. When `fetch_covers` is enabled, music albums with neither local nor embedded art are looked up strictly in the background (after scans, rate-limited at ≤1 req/s via iTunes Search, then MusicBrainz / Cover Art Archive) and cached under `data_dir/cache/albums/`. `/api/items/{id}/image` serves cached covers immediately without blocking on external requests.

### Configuration

`dimsum.json` options:

| Key | Default | Description |
|---|---|---|
| `listen` | `"0.0.0.0:8096"` | Address and port to bind |
| `name` | `"Dimsum"` | Server name advertised on the local network |
| `announce` | `true` | Advertise via Bonjour (`_dimsum._tcp`) |
| `data_dir` | *(required)* | Directory for `dimsum.db`, transcodes, and caches |
| `fetch_covers` | `false` | Look up missing album covers in the background (≤1 req/s; local and embedded art always win; audio files are never modified) |
| `scan_interval_secs` | `900` | Seconds between background library rescans (`0` disables periodic rescans; startup and manual scans still run) |
| `iptv_proxy` | `null` | Optional outbound proxy URL (`socks5h://`, `socks5://`, `http://`, `https://`) for all IPTV outbound traffic (M3U/EPG, streams, logos); overridable via `DIMSUM_IPTV_PROXY`. When set, live playback and channel logos proxy through the server with sanitized headers so clients never contact upstream hosts directly |
| `ffmpeg` | `{}` | Paths (`ffmpeg`, `ffprobe`) and hardware encoding (`hwaccel`, `vaapi_device`) |
| `libraries` | `[]` | List of `{name, path}` media folders |
| `public_url` | `null` | Address apps should use (`https://host[:port]`), announced as Bonjour TXT `url`; overridable via `--public-url` / `DIMSUM_PUBLIC_URL` |
| `moved_to` | `null` | The server has moved: apps switch to this address at launch once their sign-in works there; overridable via `--moved-to` / `DIMSUM_MOVED_TO` |

## Viewers

The first app to connect creates the **owner**, who has a code (6+ characters), sees all registered folders by default (and can optionally pick a subset for their own view), and manages viewers. Each **viewer** sees only the registered folders the owner ticked for them, has their own watch progress, and can have a 4–8 digit PIN (none by default). Five wrong tries lock a viewer for a minute.

Devices sign in and keep a token. Send it as `Authorization: Bearer <token>`, or as `?t=<token>` where a player can't send headers; the URLs from `/play` and the HLS playlists already carry it.

## API

| | |
|---|---|
| `GET /api/server` | name, version; `setup: true` until there's an owner |
| `POST /api/setup` | `{name, password}` creates the owner (only once); returns `{token, viewer}` |
| `GET /api/viewers` | who can sign in: `[{id, name, owner, locked}]` |
| `POST /api/login` | `{viewer, secret?}` returns `{token, viewer}` |
| `POST /api/logout`, `GET /api/me` | |
| `POST /api/viewers`, `GET/PUT/DELETE /api/viewers/{id}` | owner only: `{name, pin?, libraries?: [name]}`; `pin: ""` removes a viewer's PIN. Omitting `libraries` on `PUT` keeps the existing folder selection; passing `libraries` updates it (including for the owner) |

Everything below needs a signed-in viewer and only shows what they may see.

| | |
|---|---|
| `GET /api/libraries?all=true` | registered folders this viewer sees: `[{name, videos, tracks}]`. With `all=true` (owner only, `403` for non-owners), returns all registered folders even if the owner hid some from their own view |
| `GET /api/libraries/{name}/items?limit=&offset=&sort=added\|title` | items in a folder (`kind`: movie, episode or track), each with `added` (unix seconds). Optional paging and sorting (`X-Total-Count` carries the folder's total). Tracks also have `artist`, `album_artist`, `release_date` (`YYYY[-MM[-DD]]`), `genre`, `label`, `composer` and `quality: {codec, lossless, sample_rate, bit_depth, bitrate, channels}` |
| `GET /api/albums?library=` | albums in the viewer's folders (or one of them): `[{library, album, album_artist, cover, year, release_date, genre, label, tracks, duration, quality, track_ids}]`; `cover` is an item id for `/image` |
| `DELETE /api/albums/cover` | owner only: `{"album_artist"?, "album"}` clears a cached online cover (or miss) so it can be re-fetched in the background |
| `GET /api/items/{id}` | one item with its media details |
| `GET /api/items/{id}/play?max_height=&max_bitrate=&audio=` | `{mode, url}` to hand to the player |
| `GET /api/items/{id}/image` | poster, cover or a video frame |
| `PUT /api/items/{id}/progress` | `{"position": s}` saves where playback stopped (near the end marks it watched); `{"watched": bool}` sets it |
| `GET /api/items/{id}/subtitles` | text subtitles inside the file and beside it (`Film.en.srt`) |
| `GET /api/items/{id}/subtitles/{id}.vtt` | one of them as WebVTT |
| `GET /api/continue` | videos stopped part-way, and the next episode of shows in progress |
| `GET /api/recent?limit=` | films and shows in the viewer's folders, newest first (`{type: "movie", ...item}` or `{type: "show", library, name, added, latest, cover, seasons, episodes}`) |
| `GET /api/search?q=` | items whose title, show, artist, album artist or album contains `q` |
| `GET /api/favorites` | the viewer's favorites in their folders, newest first: `{movies, episodes, tracks: [item], shows: [{library, name, episodes, cover}], albums: [album], artists: [{name, albums, tracks, cover}]}` |
| `PUT /api/favorites`, `DELETE /api/favorites` | mark or unmark one: `{"type": "item", "id"}`, `{"type": "show", library, name}`, `{"type": "album", library?, album_artist, album}` (no `library`: in any folder) or `{"type": "artist", name}`. Items and albums carry `favorite: bool` |
| `POST /api/scan` | owner only: rescan all libraries |
| `GET /api/iptv/sources`, `POST /api/iptv/sources` | owner only: list or add M3U/M3U8 IPTV sources (`{name, url, epg_url?, refresh_secs?}`) |
| `PUT /api/iptv/sources/{id}`, `DELETE /api/iptv/sources/{id}` | owner only: update or remove an IPTV source (cascades channels, EPG and favorites) |
| `POST /api/iptv/sources/{id}/refresh` | owner only: trigger an immediate background refresh (`202 Accepted`) |
| `GET /api/iptv/filters?source_id=` | viewer-accessible IPTV filter summary: `{sources: [{id, name, channel_count}], groups: [{name, count}], total_channels}` |
| `GET /api/iptv/groups?source_id=` | clean individual IPTV channel categories across enabled sources (or one source), sorted by `count` descending: `[{name, count}]` |
| `GET /api/iptv/channels?group=&q=&source_id=&favorites_only=&limit=&offset=` | IPTV channels from enabled sources with clean `group`, `groups`, `favorite`, `now`, and `next` EPG entries. Optional paging (`X-Total-Count` carries the total matching channels) |
| `PUT /api/iptv/channels/{id}/favorite`, `DELETE /api/iptv/channels/{id}/favorite` | per-viewer IPTV channel favorites |
| `GET /api/iptv/channels/{id}/play` | `{mode, url}`: direct HLS URL (when `iptv_proxy` is unset), proxied HLS manifest (`/manifest.m3u8`), or on-demand live `ffmpeg` HLS repackaging |
| `GET /api/iptv/channels/{id}/manifest.m3u8` | Server-proxied HLS manifest with variant playlists, segments, and `#EXT-X-KEY`/`#EXT-X-MAP` URIs rewritten to HMAC-signed `/proxy` URLs |
| `GET /api/iptv/channels/{id}/proxy?u=&s=&kind=` | HMAC-verified IPTV HLS sub-playlist/segment proxy (prevents open-proxy/SSRF abuse) |
| `GET /api/iptv/channels/{id}/logo` | Server-proxied, disk-cached channel logo (`data_dir/cache/iptv-logos/`) |

Remote access is up to you (Tailscale, a reverse proxy, ...). Sign-in is meant for a household, not the open internet: keep the server off it.

## License

[AGPL-3.0](LICENSE)

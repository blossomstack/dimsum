# Dimsum

A self-hosted media server for your own movies, shows and music, with an Apple TV and iPhone app.

- **Server** (`server/`): one Rust binary. It catalogs your folders, serves files Apple devices can play as they are, repackages the rest into HLS without re-encoding, and re-encodes only when it has to (on the GPU when there is one).
- **App** (`apple/`, coming next): one SwiftUI app for Apple TV and iPhone, with Watch and Listen, on Apple's own player.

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
cp dimsum.example.toml config/dimsum.toml   # set your library folders
cp docker-compose.example.yml docker-compose.yml
docker compose up -d
```

Or build and run the binary (needs `ffmpeg` and `ffprobe` on `PATH`):

```sh
cd server && cargo run --release -- --config ../dimsum.example.toml
```

### Library layout

- **Movies**: any folder layout; titles and years come from file names like `Blade Runner 2049 (2017).mkv`.
- **Shows**: `Show Name/…/Show.Name.S01E02.Title.mkv`; the first folder under the library is the show.
- **Music**: tags first (artist, album, track), else `Artist/Album/track.flac`.

Pictures: `poster.jpg`, `cover.jpg`, `folder.jpg` or `<file name>.jpg` next to the file; otherwise embedded cover art or a frame from the video.

## API

| | |
|---|---|
| `GET /api/libraries` | libraries and item counts |
| `GET /api/libraries/{name}/items` | items in a library |
| `GET /api/items/{id}` | one item with its media details |
| `GET /api/items/{id}/play?max_height=&max_bitrate=&audio=` | `{mode, url}` to hand to the player |
| `GET /api/items/{id}/image` | poster, cover or a video frame |
| `POST /api/scan` | rescan all libraries |

Remote access is up to you (Tailscale, a reverse proxy, ...). There is no sign-in yet, so don't expose the server to the internet.

## License

[AGPL-3.0](LICENSE)

# Dimsum on wisp

`dimsum.json` is the wisp app manifest (contract v1, `blossomstack/wisp`
`a56dc2848cbb815ecbca348473907a42abe9f51d`). `app.schema.json` is vendored from that commit;
CI validates the manifest against it. Update both with the pinned wisp version.

Homelab rollout: [CUTOVER.md](CUTOVER.md). CI publishes the worker image
(`ghcr.io/blossomstack/dimsum-media-worker:sha-<sha>`, `Dockerfile.worker`) and the component
as an OCI artifact (`ghcr.io/blossomstack/dimsum-wisp`, pinned by digest in `component`).

## Pieces

- `dimsum_wisp.wasm`: `server/dimsum-wisp`, built with
  `cargo build --release --target wasm32-wasip2 --manifest-path server/dimsum-wisp/Cargo.toml`
  (CI uploads it as the `dimsum-wisp` artifact). Scale to zero: HTTP API, auth, catalog.
- `dimsum-media-worker` (native, always on, next to wispd): ffmpeg/VAAPI, HLS and live
  sessions, IPTV egress (`--iptv-proxy socks5h://127.0.0.1:1080`), and with
  `--postgres-url` the schema, rescans, backfills, EPG refresh and cover lookups.
  Listens on `127.0.0.1:8098` (`allowed_private_hosts`).

## Layout on the node

Paths are shared: the worker writes thumbnails, subtitles and HLS segments to paths the
component then serves, so media and `data_dir` are mounted at the same path they have on
the host.

| Host | Guest | |
|---|---|---|
| `/srv/dimsum/etc/wisp.json` | `/etc/dimsum/wisp.json` | settings, read-only (see `wisp.example.json`) |
| `/srv/dimsum/media` | same | libraries, read-only |
| `/srv/dimsum/data` | same | `data_dir`: caches and transcodes, read-write |

The worker runs with the same `data_dir`, libraries and Postgres database, e.g.
`dimsum-media-worker --config dimsum.json --postgres-url postgres://…/dimsum --auth-token …`.

## Needs from the node (`host.json`)

- `mount_roots` includes `/srv/dimsum`.
- `postgres` with a `dimsum` database; `max_rows` and `max_result_kb` raised well above the
  defaults (1000 rows / 1 MiB), since a library listing returns every item with its probe JSON
  (e.g. `max_rows: 100000`, `max_result_kb: 65536`).

# Homelab cutover: Dimsum on wisp

Runs Dimsum on wisp next to the current server (`dimsum` container, `:8097`, SQLite), which
keeps serving the apps until they switch over. Background: #Dimsum/42, wisp v1 contract
(`blossomstack/wisp` `a56dc28`, `docs/v1-contract.md`).

Artifacts (from main CI, `<sha>` = the short commit):
- worker image `ghcr.io/blossomstack/dimsum-media-worker:sha-<sha>` (amd64 + arm64)
- component `ghcr.io/blossomstack/dimsum-wisp@sha256:<digest>` (the digest is in the `component`
  job summary; a `sha-<sha>` tag points at it, but wispd accepts only the digest)

## Who does what

| Step | Owner |
|---|---|
| 1. Postgres DB and role, `pg_hba` | Infra |
| 2. `/srv/dimsum` layout and bind mounts | Infra |
| 3. `host.json` (`mount_roots`, `postgres` caps), Caddy route | Infra |
| 4. Config files in `/srv/dimsum/etc` | Dimsum |
| 5. Migration | Dimsum |
| 6. Worker container (ops stack `dimsum-worker`) | Infra (staged in ops `scripts/dimsum-wisp/worker-stack/`) |
| 7. Manifest into `apps_dir` (ops `wisp-apps/dimsum.json`) | Dimsum writes it, Infra places it |
| 8. Smoke checks | Dimsum |
| 9.–10. Parallel run, rollback | Dimsum |
| 11. Switch the apps (`moved_to`, mDNS) | Dimsum; Infra places the manifest |

## Steps

1. **Postgres** (Infra). A database `dimsum` owned by a role `dimsum`. Both wispd and the
   worker connect as this role: the worker creates the tables, and the component queries
   them. Both dial `127.0.0.1:5432` from the host network. `postgres-01` publishes the port
   through docker-proxy, so the server sees the source `172.18.0.1` (the `infra_default`
   gateway), not `127.0.0.1`. The rule is therefore
   `host dimsum dimsum 172.18.0.1/32 scram-sha-256`: plain `host`, because the worker's
   client has no TLS (wispd still uses `sslmode: require`). The password is in Infisical
   `ops-homelab` `/postgres/dimsum/PASSWORD` and in wispd's `pgpass`. The worker's URL and
   token are in `ops-stacks` `/dimsum-worker` (`DIMSUM_POSTGRES_URL`, `DIMSUM_WORKER_TOKEN`).

2. **Layout** (Infra). Every path below is the same on the host, in the worker and in the
   component, because the worker writes files the component serves:
   ```
   /srv/dimsum/etc                 config (read-only to both)
   /srv/dimsum/media/videos        bind mount of /disk1/webdav/backup, read-only
   /srv/dimsum/media/music         bind mount of /disk1/webdav/xiaoguang/music, read-only
   /srv/dimsum/media/family        bind mount of /disk1/webdav/family, read-only
   /srv/dimsum/data                data_dir: caches, thumbnails, HLS segments
   ```
   Use bind mounts in fstab, not symlinks: wispd resolves symlinks and then refuses paths
   outside `mount_roots`. `/srv/dimsum/data` must be writable by the `wispd` user, and the
   worker runs as that user (step 6).

   `wispd.service` is sandboxed, so it needs a drop-in (ops), and a wispd restart after
   adding it:
   - `ReadWritePaths` for every writable mount (`read_only: false` in the manifest; here
     `/srv/dimsum/data`), because the unit runs with `ProtectSystem=strict`. Without it
     the component's writes to `data_dir` (the image cache, subtitle temp files) fail
     with `I/O error (os error 29)`, which is WASI `EIO` from `EROFS`. To check, run
     `nsenter -t $(systemctl show -p MainPID --value wispd) -m findmnt -T /srv/dimsum/data`;
     it must not show `ro`.
   - `AF_NETLINK` in `RestrictAddressFamilies`, which mDNS needs to list the network
     interfaces (step 11). Until #Random/59 ships it in wispd's own unit, it comes from
     the ops drop-in (ops#664).

3. **`host.json`** (Infra):
   - `"mount_roots": ["/srv/dimsum"]`
   - `postgres.max_rows: 100000` and `postgres.max_result_kb: 65536`. The defaults
     (1000 rows, 1 MiB) are too small, because a library listing returns every item with
     its probe JSON.
   - Both ghcr packages, `dimsum-wisp` and `dimsum-media-worker`, are public (inherited
     from the repo), so wispd can pull anonymously.
   - Caddy: route `dimsum.wisp.tthh.ca` to wispd's `listen`, with Caddy in
     `trusted_proxies`. Use `flush_interval -1` and long read/write timeouts, because
     playback streams for hours. Don't log query strings, because tokens travel as `?t=`.

4. **Config** (Dimsum). Create both files with mode 0640, owned by root, group `wispd`:
   - `/srv/dimsum/etc/wisp.json`, for the component: copy `wisp.example.json`. Use the
     library names used today (`Videos`, `Music`, `Family Videos`, with paths under
     `/srv/dimsum/media`), and set `worker.token` to `DIMSUM_WORKER_TOKEN` from Infisical
     `ops-stacks` `/dimsum-worker`; the worker stack gets the same value from there. Write
     it from a 0600 temp file and don't echo it.
   - `/srv/dimsum/etc/worker.json`, for the worker, in the native config format:
     ```json
     {
       "name": "Dimsum",
       "data_dir": "/srv/dimsum/data",
       "fetch_covers": true,
       "iptv_proxy": "socks5h://127.0.0.1:1080",
       "ffmpeg": { "hwaccel": "auto" },
       "libraries": [
         { "name": "Videos", "path": "/srv/dimsum/media/videos" },
         { "name": "Music", "path": "/srv/dimsum/media/music" },
         { "name": "Family Videos", "path": "/srv/dimsum/media/family" }
       ]
     }
     ```
   The library names must match today's. The worker forgets every folder not in the list,
   together with its progress and favorites.

5. **Migration** (Dimsum). Run it before the worker's first start, because the target
   must be empty.
   1. Take a consistent snapshot without stopping the server. On `.60` Docker's data root
      is `/disk1/var/lib/docker/data`. The db is in WAL mode, so use SQLite's online backup
      over a read-only connection, as root:
      `sqlite3 'file:/disk1/var/lib/docker/data/volumes/dimsum_dimsum-data/_data/dimsum.db?mode=ro' ".backup /tmp/dimsum-migrate/dimsum.db"`.
      The backup includes the WAL contents, and the live file is never written. Check it
      with `sqlite3 /tmp/dimsum-migrate/dimsum.db "PRAGMA integrity_check"`.
   2. Copy. Mount the directory read-write so SQLite can create its `-shm` file; the file
      itself is only read. Pass the URL as `DIMSUM_POSTGRES_URL` from a 0600 env file, not
      on the command line:
      ```
      docker run --rm --network host --env-file /tmp/dimsum-migrate/pg.env \
        -v /tmp/dimsum-migrate:/in \
        ghcr.io/blossomstack/dimsum-media-worker:sha-<sha> migrate \
        --from-sqlite /in/dimsum.db --map-path /media=/srv/dimsum/media
      ```
      Use the host network, because the connection has to arrive as `172.18.0.1` (step 1).
      Delete `/tmp/dimsum-migrate` afterwards. Catalogs from servers older than the
      `meta` table (homelab runs `sha-7676501`) need a worker that includes the
      missing-table fix from #Dimsum/42 5c. With `sha-8955864`, first add an empty
      `meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)` to the snapshot copy.
      `--map-path` moves item paths from the old container's mounts to the new ones. That
      way ids, progress and favorites survive the first rescan. The command copies users,
      tokens, progress, favorites, the library index, IPTV and meta (including the IPTV
      signing key) in one transaction, prints a row count per table, and fails on any
      mismatch.
   3. If it fails, or you need to run it again, drop and recreate the database first. The
      migration refuses a target that isn't empty.

6. **Worker** (Infra: ops stack `dimsum-worker`, staged in
   `scripts/dimsum-wisp/worker-stack/` and moved to `stacks/dimsum-worker/` after the
   migration; secrets from `ops-stacks` `/dimsum-worker`). Equivalent to:
   ```
   docker run -d --name dimsum-worker --restart unless-stopped --network host \
     --user "$(id -u wispd):$(id -g wispd)" --group-add "$(getent group render | cut -d: -f3)" \
     --device /dev/dri -e TZ=America/Vancouver \
     -e DIMSUM_WORKER_LISTEN=127.0.0.1:8098 -e DIMSUM_WORKER_TOKEN=<token from wisp.json> \
     -e DIMSUM_CONFIG=/srv/dimsum/etc/worker.json \
     -e DIMSUM_POSTGRES_URL='postgres://dimsum:<pw>@127.0.0.1:5432/dimsum' \
     -v /srv/dimsum/etc:/srv/dimsum/etc:ro -v /srv/dimsum/media:/srv/dimsum/media:ro \
     -v /srv/dimsum/data:/srv/dimsum/data \
     ghcr.io/blossomstack/dimsum-media-worker:sha-<sha>
   ```
   Use host networking so the worker can reach WARP's SOCKS proxy on `127.0.0.1:1080` and
   wispd can reach the worker on `localhost:8098` (`allowed_private_hosts`). On start, the
   worker applies the schema, rescans (paths must already match, see 5.2), and runs the
   EPG refresh and cover jobs.

7. **Manifest** (Dimsum writes it, Infra places it). Start from `deploy/wisp/dimsum.json`
   with `"component": "ghcr.io/blossomstack/dimsum-wisp@sha256:<digest>"`, matching the
   worker's `sha-<sha>`. A commit can't pin its own digest, because the OCI manifest
   records the commit as its revision annotation. Pin the digest of the commit the worker
   image comes from instead. Today that is `7ff65e0`: the component
   `sha256:f865585bd4fb26027ac2121e6e191c9ed6a0df779baf0d7f7d733f33b096d6aa` (tag
   `sha-7ff65e0`) with the worker `sha-7ff65e0`; move both together. `scheduling.nodes` must name the node's `node_name`
   (`homelab`). On homelab, `apps_dir` is `/etc/wispd/apps`, synced from ops `wisp-apps/`
   by `scripts/wisp/sync.sh`, so Infra adds the file there. wispd picks it up within `reload_interval_secs`, or send
   `SIGHUP`. A rejected reload is logged, and the running config stays.

8. **Smoke checks** (Dimsum):
   - `curl -s http://127.0.0.1:8098/healthz`, and the worker logs show the rescan finished
     with no mass removals.
   - `curl -s https://dimsum.wisp.tthh.ca/health` returns `ok`.
     `curl -s https://dimsum.wisp.tthh.ca/api/viewers` lists today's viewers.
   - Use a test device pointed at `https://dimsum.wisp.tthh.ca`. Sign in with a PIN, then
     check that Continue Watching and favorites match `:8097`. Play one film directly
     (seek), one HLS transcode, one IPTV channel (through WARP) and one music track.
     Then check that the progress you made shows up after a reload.
   - Files the component writes to `data_dir` (these fail with `os error 29` without
     `ReadWritePaths`, step 2), all with a token:
     `GET /api/items/<video id>/image?kind=still` (a generated still),
     `GET /api/items/<track id>/image` (an album cover), and
     `GET /api/items/<mkv id>/subtitles`, then `GET /api/items/<mkv id>/subtitles/e<n>.vtt`
     for a text track (an extracted subtitle). Each returns 200.
   - Logs from wispd and Caddy show no `?t=` tokens.

9. **Parallel run.** Keep `:8097` as is while the apps move (step 5b of #Dimsum/42). The
   two databases diverge after the snapshot. Progress recorded on `:8097` after the
   migration isn't carried over. Re-migrate just before the apps switch:
   1. Stop the worker (`docker stop dimsum-worker`), so no rescan or job writes during
      the copy.
   2. Snapshot the db as in 5.1.
   3. Empty the target, as `dimsum`, which owns the tables. This keeps the schema and the
      grants:
      `TRUNCATE items, viewers, viewer_libraries, sessions, watch, favorites, iptv_sources, iptv_channels, iptv_epg, iptv_favorites, meta, login_throttle RESTART IDENTITY`.
   4. Migrate as in 5.2 with a worker image from `fb897d7` or later, which copies catalogs
      without a `meta` table (the one-off run only). Check the row counts.
   5. Start the worker. Its startup rescan must report `removed: 0`.
   The `sessions` table is copied with its token hashes, so a device token issued by
   `:8097` before the snapshot also works on wisp.

   **mDNS is off on wisp during the parallel run**, so the manifest has no `discovery`
   block. wispd advertises its own `listen` (`192.168.68.60:8440`, plain HTTP), which
   doesn't route without the `dimsum.wisp.tthh.ca` Host header. Apps older than the switch
   build turn every Bonjour result into `http://<ip>:<port>`, so they would list a second
   "Dimsum" that doesn't work. Newer apps prefer the TXT `url` entry when there is one
   (`Discovery.swift`). mDNS moves to wisp at the switch (step 11).

10. **Rollback.** Remove `<apps_dir>/dimsum.json` (wispd unroutes it at the next reload),
    then stop `dimsum-worker`. `:8097` never stopped serving and still has its own
    database, so the apps keep working. To retry, drop the Postgres database and start
    again at step 5. After step 11, see the rollback there.

11. **Switch the apps.** Two server settings drive it; both are off by default:
    - `moved_to`: `/api/server` returns `"moved_to": "<url>"`. At launch, a signed-in app
      calls `/api/me` at that address with its current token. On 200 it saves the new
      address and carries on there. On anything else it stays where it is, so a device is
      never stranded. Sessions are copied with their token hashes (step 9), so tokens
      issued by `:8097` before the last snapshot work on wisp.
    - `public_url`: the native server adds TXT `url=<public_url>` to its `_dimsum._tcp`
      announcement. On wisp the announcement comes from the manifest instead
      (`dimsum.switch.json`).

    Native: `moved_to` / `public_url` in the config file, or `--moved-to` / `--public-url`,
    or `DIMSUM_MOVED_TO` / `DIMSUM_PUBLIC_URL` (the flags and env win). On wisp: the same
    keys under `dimsum` in `wisp.json`. Values are `scheme://host[:port]`, http or https.

    Prerequisites:
    - Every device runs an app build that has the move and TXT support (released through
      `ops dimsum-ship.sh`, and installed from TestFlight on each device). Older builds
      ignore `moved_to` and would list the wisp announcement as a broken second server.
    - `:8097` runs a server image from the same commit or later; `sha-7676501` doesn't
      know `moved_to`. Upgrading it applies the SQLite schema additions (`meta`,
      `login_throttle`) in place. Take a `.backup` first (5.1).
    - Steps 1–8 pass on wisp.
    - wisp runs the component from `7ff65e0` or later (pinned in `dimsum.json`), with the
      worker on the matching `sha-<sha>`, so the reverse `moved_to` for rollback works.

    Switch day, in order:
    1. Re-migrate (step 9), so the wisp copy is fresh. From here on, progress recorded on
       `:8097` isn't carried over, so keep the gap to the next step short.
    2. On `:8097`, in one redeploy: the new image, `"announce": false` in its config
       (stops its mDNS, so the Connect screen lists only wisp), and
       `DIMSUM_MOVED_TO=https://dimsum.wisp.tthh.ca`. Check:
       `curl -s http://192.168.68.60:8097/api/server` shows `moved_to`, and
       `dns-sd -B _dimsum._tcp` lists no "Dimsum".
    3. Only then enable mDNS on wisp. If `:8097` still announces "Dimsum" when wispd
       (re)starts with the mDNS block, wispd loses the name conflict and comes up as
       "Dimsum (2)"; if that happened, restart wispd once `:8097` is quiet. wispd needs
       `AF_NETLINK` (the drop-in in step 2 of the setup). The manifest becomes `dimsum.json` merged with
       `dimsum.switch.json` (JSON has no comments, so the block lives in its own file):
       `jq -s '.[0] * .[1]' deploy/wisp/dimsum.json deploy/wisp/dimsum.switch.json`.
       Infra places the result as ops `wisp-apps/dimsum.json` (CI validates the merge).
       Check with `dns-sd -B _dimsum._tcp` (exactly one "Dimsum") and
       `dns-sd -L Dimsum _dimsum._tcp`: the TXT has `url=https://dimsum.wisp.tthh.ca`.
    4. A test device: quit and relaunch the app. It comes back signed in on
       `https://dimsum.wisp.tthh.ca` (Profile shows the same viewer, Continue Watching
       matches). Play one item.
    5. Each family device: open the app once (a relaunch, not a resume from background).
       A device whose token was issued after the snapshot stays on `:8097`, and the app
       doesn't say so. Move it by hand: Profile → Switch Viewer, then Change Server on the
       picker, and pick "Dimsum" (`dimsum.wisp.tthh.ca`) on the Connect screen.
    6. Keep `:8097` running until every device has moved. Its requests show which are left.
       Then stop it, and keep its volume until wisp has run for a while.

    Rollback after the switch: put `"moved_to": "http://192.168.68.60:8097"` in
    `wisp.json` (under `dimsum`). This needs a component from `7ff65e0` or later (older
    ones ignore the key); `dimsum.json` pins the `7ff65e0` component. Moved devices go back at their next launch with the same
    token, since it came from `:8097` in the first place. Then on `:8097` remove
    `DIMSUM_MOVED_TO` and set `"announce": true`, drop the `discovery` block from the
    manifest, and continue with step 10 once the devices are back. Progress made on wisp
    isn't copied back.

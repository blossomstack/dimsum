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
| 6. Worker container (ops stack) | Dimsum (ops PR) |
| 7. Manifest into `apps_dir` | Dimsum writes it, Infra places it |
| 8. Smoke checks | Dimsum |
| 9.–10. Parallel run, rollback | Dimsum |

## Steps

1. **Postgres** (Infra). A database `dimsum` owned by a role `dimsum`. Both wispd and the
   worker connect as this role: the worker creates the tables, and the component queries
   them. wispd connects with TLS (`sslmode: require`). The worker's client has no TLS, so
   `pg_hba.conf` also needs a plain `host dimsum dimsum 127.0.0.1/32 scram-sha-256` line.
   Put the password in wispd's `pgpass`.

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

3. **`host.json`** (Infra):
   - `"mount_roots": ["/srv/dimsum"]`
   - `postgres.max_rows: 100000` and `postgres.max_result_kb: 65536`. The defaults
     (1000 rows, 1 MiB) are too small, because a library listing returns every item with
     its probe JSON.
   - Make both ghcr packages `dimsum-wisp` and `dimsum-media-worker` public. wispd pulls
     anonymously.
   - Caddy: route `dimsum.wisp.tthh.ca` to wispd's `listen`, with Caddy in
     `trusted_proxies`. Use `flush_interval -1` and long read/write timeouts, because
     playback streams for hours. Don't log query strings, because tokens travel as `?t=`.

4. **Config** (Dimsum). Create both files with mode 0640, owned by root, group `wispd`:
   - `/srv/dimsum/etc/wisp.json`, for the component: copy `wisp.example.json`. Use the
     library names used today (`Videos`, `Music`, `Family Videos`, with paths under
     `/srv/dimsum/media`) and a fresh worker token.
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
   1. Take a consistent snapshot without stopping the server:
      `sqlite3 /var/lib/docker/volumes/dimsum_dimsum-data/_data/dimsum.db ".backup /tmp/dimsum-migrate/dimsum.db"`.
      Without `sqlite3`: `docker stop dimsum`, then
      `docker cp dimsum:/data/dimsum.db /tmp/dimsum-migrate/`, then `docker start dimsum`.
      That stops the server for a few seconds.
   2. Copy. Mount the directory read-write so SQLite can create its `-shm` file. The file
      itself is only read.
      ```
      docker run --rm --network host -v /tmp/dimsum-migrate:/in \
        ghcr.io/blossomstack/dimsum-media-worker:sha-<sha> migrate \
        --from-sqlite /in/dimsum.db \
        --postgres-url 'postgres://dimsum:<pw>@127.0.0.1:5432/dimsum' \
        --map-path /media=/srv/dimsum/media
      ```
      `--map-path` moves item paths from the old container's mounts to the new ones. That
      way ids, progress and favorites survive the first rescan. The command copies users,
      tokens, progress, favorites, the library index, IPTV and meta (including the IPTV
      signing key) in one transaction, prints a row count per table, and fails on any
      mismatch.
   3. If it fails, or you need to run it again, drop and recreate the database first. The
      migration refuses a target that isn't empty.

6. **Worker** (Dimsum, as a new ops stack `stacks/dimsum-wisp`). Equivalent to:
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
   and set `"component": "ghcr.io/blossomstack/dimsum-wisp@sha256:<digest>"`. Place it as
   `<apps_dir>/dimsum.json`. wispd picks it up within `reload_interval_secs`, or send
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
   - Logs from wispd and Caddy show no `?t=` tokens.

9. **Parallel run.** Keep `:8097` as is while the apps move (step 5b of #Dimsum/42). The
   two databases diverge after the snapshot. Progress recorded on `:8097` after the
   migration isn't carried over. If that matters, rerun step 5 (fresh database) just
   before the apps switch. Both servers announce `_dimsum._tcp` as "Dimsum". During the
   parallel run, rename one of them, e.g. the manifest's `discovery.mdns.name` to
   "Dimsum (wisp)".

10. **Rollback.** Remove `<apps_dir>/dimsum.json` (wispd unroutes it at the next reload),
    then stop `dimsum-worker`. `:8097` never stopped serving and still has its own
    database, so the apps keep working. To retry, drop the Postgres database and start
    again at step 5.

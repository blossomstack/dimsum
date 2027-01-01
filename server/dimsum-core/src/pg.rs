//! Shared Postgres SQL dialect, schema, and `Store` implementation.
//!
//! Both `dimsum-wisp` (via `wisp:sql@1.0.0`) and `dimsum-media-worker` (via native
//! `tokio-postgres`) implement the tiny [`PgBackend`] trait and wrap it in [`PgStore`],
//! guaranteeing identical schema, SQL, and row mapping on both targets.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Result, anyhow};

use crate::db::*;
use crate::iptv::parse_groups;
use crate::probe::{Keyframes, MediaInfo};

/// Parameter / column value matching the `wisp:sql@1.0.0` type system.
#[derive(Debug, Clone, PartialEq)]
pub enum SqlValue {
    Null,
    Bool(bool),
    Int32(i32),
    Int64(i64),
    Float64(f64),
    Text(String),
    Bytes(Vec<u8>),
    /// Microseconds since Unix epoch, UTC.
    Timestamp(i64),
}

impl From<bool> for SqlValue {
    fn from(v: bool) -> Self {
        Self::Bool(v)
    }
}
impl From<i32> for SqlValue {
    fn from(v: i32) -> Self {
        Self::Int32(v)
    }
}
impl From<i64> for SqlValue {
    fn from(v: i64) -> Self {
        Self::Int64(v)
    }
}
impl From<f64> for SqlValue {
    fn from(v: f64) -> Self {
        Self::Float64(v)
    }
}
impl From<&str> for SqlValue {
    fn from(v: &str) -> Self {
        Self::Text(v.to_string())
    }
}
impl From<String> for SqlValue {
    fn from(v: String) -> Self {
        Self::Text(v)
    }
}
impl<T: Into<SqlValue>> From<Option<T>> for SqlValue {
    fn from(v: Option<T>) -> Self {
        match v {
            Some(x) => x.into(),
            None => Self::Null,
        }
    }
}

pub type SqlRow = Vec<SqlValue>;

/// Single-statement execution interface (implemented by both connections and transactions).
pub trait PgExec {
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<SqlRow>>;
    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<u64>;
}

/// Top-level Postgres backend providing autocommit statements and transactions.
pub trait PgBackend: PgExec + Send + Sync {
    fn in_tx<T>(&self, f: impl FnOnce(&dyn PgExec) -> Result<T>) -> Result<T>;
}

/// Individual DDL statements for the Dimsum Postgres schema.
///
/// Kept as single statements so they can be executed directly over `wisp:sql`
/// (which prepares each statement individually) as well as native Postgres.
pub const SCHEMA_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS items (
        id BIGSERIAL PRIMARY KEY,
        library TEXT NOT NULL,
        kind TEXT NOT NULL,
        path TEXT NOT NULL UNIQUE,
        mtime BIGINT NOT NULL,
        size BIGINT NOT NULL,
        title TEXT NOT NULL,
        year BIGINT,
        show TEXT,
        season BIGINT,
        episode BIGINT,
        artist TEXT,
        album TEXT,
        disc BIGINT,
        track BIGINT,
        duration DOUBLE PRECISION NOT NULL,
        info TEXT NOT NULL,
        keyframes TEXT,
        album_artist TEXT,
        release_date TEXT,
        genre TEXT,
        label TEXT,
        composer TEXT,
        added BIGINT
    )",
    "CREATE INDEX IF NOT EXISTS items_library ON items(library)",
    "CREATE INDEX IF NOT EXISTS items_added ON items(library, added)",
    "CREATE TABLE IF NOT EXISTS viewers (
        id BIGSERIAL PRIMARY KEY,
        name TEXT NOT NULL,
        secret TEXT,
        owner BOOLEAN NOT NULL DEFAULT FALSE,
        libraries_scoped BOOLEAN NOT NULL DEFAULT FALSE
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS viewers_name_lower ON viewers (LOWER(name))",
    "CREATE TABLE IF NOT EXISTS viewer_libraries (
        viewer_id BIGINT NOT NULL,
        library TEXT NOT NULL,
        PRIMARY KEY (viewer_id, library)
    )",
    "CREATE TABLE IF NOT EXISTS sessions (
        token TEXT PRIMARY KEY,
        viewer_id BIGINT NOT NULL,
        created BIGINT NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS watch (
        viewer_id BIGINT NOT NULL,
        item_id BIGINT NOT NULL,
        position DOUBLE PRECISION NOT NULL,
        watched BOOLEAN NOT NULL,
        updated BIGINT NOT NULL,
        PRIMARY KEY (viewer_id, item_id)
    )",
    "CREATE TABLE IF NOT EXISTS favorites (
        id BIGSERIAL PRIMARY KEY,
        viewer_id BIGINT NOT NULL,
        kind TEXT NOT NULL,
        item_id BIGINT NOT NULL DEFAULT 0,
        library TEXT NOT NULL DEFAULT '',
        artist TEXT NOT NULL DEFAULT '',
        name TEXT NOT NULL DEFAULT '',
        added BIGINT NOT NULL
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS favorites_unique ON favorites (viewer_id, kind, item_id, library, LOWER(artist), LOWER(name))",
    "CREATE TABLE IF NOT EXISTS iptv_sources (
        id BIGSERIAL PRIMARY KEY,
        name TEXT NOT NULL,
        url TEXT NOT NULL,
        epg_url TEXT,
        refresh_secs BIGINT NOT NULL DEFAULT 21600,
        enabled BOOLEAN NOT NULL DEFAULT TRUE,
        last_refreshed BIGINT,
        last_error TEXT,
        created_at BIGINT NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS iptv_channels (
        id BIGSERIAL PRIMARY KEY,
        source_id BIGINT NOT NULL REFERENCES iptv_sources(id) ON DELETE CASCADE,
        tvg_id TEXT NOT NULL DEFAULT '',
        name TEXT NOT NULL,
        group_name TEXT NOT NULL DEFAULT '',
        logo TEXT NOT NULL DEFAULT '',
        url TEXT NOT NULL,
        user_agent TEXT,
        referrer TEXT,
        position BIGINT NOT NULL DEFAULT 0,
        updated_at BIGINT NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS iptv_channels_source ON iptv_channels(source_id, position)",
    "CREATE TABLE IF NOT EXISTS iptv_epg (
        source_id BIGINT NOT NULL REFERENCES iptv_sources(id) ON DELETE CASCADE,
        channel_tvg_id TEXT NOT NULL,
        start BIGINT NOT NULL,
        stop BIGINT NOT NULL,
        title TEXT NOT NULL,
        description TEXT NOT NULL DEFAULT ''
    )",
    "CREATE INDEX IF NOT EXISTS iptv_epg_lookup ON iptv_epg(source_id, channel_tvg_id, start, stop)",
    "CREATE TABLE IF NOT EXISTS iptv_favorites (
        viewer_id BIGINT NOT NULL REFERENCES viewers(id) ON DELETE CASCADE,
        channel_id BIGINT NOT NULL REFERENCES iptv_channels(id) ON DELETE CASCADE,
        added BIGINT NOT NULL,
        PRIMARY KEY (viewer_id, channel_id)
    )",
    "CREATE TABLE IF NOT EXISTS meta (
        key TEXT PRIMARY KEY,
        value TEXT NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS login_throttle (
        viewer_id BIGINT PRIMARY KEY,
        tries BIGINT NOT NULL,
        last BIGINT NOT NULL
    )",
];

const COLUMNS: &str = "items.id, library, kind, path, mtime, size, title, year, show, season, episode, artist, album, disc, track, duration, info, COALESCE(p.position, 0.0), COALESCE(p.watched, FALSE), album_artist, release_date, genre, label, composer, (f.item_id IS NOT NULL), COALESCE(items.added, 0)";

fn from_clause(viewer: i64) -> String {
    format!(
        "items LEFT JOIN watch p ON p.item_id = items.id AND p.viewer_id = {viewer}
         LEFT JOIN (SELECT item_id FROM favorites WHERE viewer_id = {viewer} AND kind = 'item') f ON f.item_id = items.id"
    )
}

const TITLE_ORDER: &str =
    "COALESCE(show, album_artist, artist, ''), COALESCE(album, ''), season NULLS FIRST, episode NULLS FIRST, disc NULLS FIRST, track NULLS FIRST, LOWER(title)";

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn col_i64(row: &[SqlValue], idx: usize) -> Result<i64> {
    match row.get(idx) {
        Some(SqlValue::Int64(v)) => Ok(*v),
        Some(SqlValue::Int32(v)) => Ok(i64::from(*v)),
        other => Err(anyhow!("expected int at col {idx}, got {other:?}")),
    }
}

fn col_opt_i64(row: &[SqlValue], idx: usize) -> Result<Option<i64>> {
    match row.get(idx) {
        Some(SqlValue::Null) => Ok(None),
        Some(SqlValue::Int64(v)) => Ok(Some(*v)),
        Some(SqlValue::Int32(v)) => Ok(Some(i64::from(*v))),
        other => Err(anyhow!("expected opt int at col {idx}, got {other:?}")),
    }
}

fn col_f64(row: &[SqlValue], idx: usize) -> Result<f64> {
    match row.get(idx) {
        Some(SqlValue::Float64(v)) => Ok(*v),
        Some(SqlValue::Int64(v)) => Ok(*v as f64),
        Some(SqlValue::Int32(v)) => Ok(f64::from(*v)),
        other => Err(anyhow!("expected float at col {idx}, got {other:?}")),
    }
}

fn col_bool(row: &[SqlValue], idx: usize) -> Result<bool> {
    match row.get(idx) {
        Some(SqlValue::Bool(v)) => Ok(*v),
        Some(SqlValue::Int64(v)) => Ok(*v != 0),
        Some(SqlValue::Int32(v)) => Ok(*v != 0),
        other => Err(anyhow!("expected bool at col {idx}, got {other:?}")),
    }
}

fn col_str(row: &[SqlValue], idx: usize) -> Result<String> {
    match row.get(idx) {
        Some(SqlValue::Text(s)) => Ok(s.clone()),
        other => Err(anyhow!("expected text at col {idx}, got {other:?}")),
    }
}

fn col_opt_str(row: &[SqlValue], idx: usize) -> Result<Option<String>> {
    match row.get(idx) {
        Some(SqlValue::Null) => Ok(None),
        Some(SqlValue::Text(s)) => Ok(Some(s.clone())),
        other => Err(anyhow!("expected opt text at col {idx}, got {other:?}")),
    }
}

fn parse_item_row(r: &[SqlValue]) -> Result<Item> {
    let info_json = col_str(r, 16)?;
    let info: MediaInfo = serde_json::from_str(&info_json).unwrap_or_default();
    let kind = col_str(r, 2)?;
    Ok(Item {
        quality: if kind == "track" { info.quality() } else { None },
        id: col_i64(r, 0)?,
        library: col_str(r, 1)?,
        kind,
        path: col_str(r, 3)?,
        mtime: col_i64(r, 4)?,
        size: col_i64(r, 5)?,
        title: col_str(r, 6)?,
        year: col_opt_i64(r, 7)?,
        show: col_opt_str(r, 8)?,
        season: col_opt_i64(r, 9)?,
        episode: col_opt_i64(r, 10)?,
        artist: col_opt_str(r, 11)?,
        album: col_opt_str(r, 12)?,
        disc: col_opt_i64(r, 13)?,
        track: col_opt_i64(r, 14)?,
        duration: col_f64(r, 15)?,
        info,
        position: col_f64(r, 17)?,
        watched: col_bool(r, 18)?,
        album_artist: col_opt_str(r, 19)?,
        release_date: col_opt_str(r, 20)?,
        genre: col_opt_str(r, 21)?,
        label: col_opt_str(r, 22)?,
        composer: col_opt_str(r, 23)?,
        favorite: col_bool(r, 24)?,
        added: col_i64(r, 25)?,
    })
}

fn parse_iptv_source_row(r: &[SqlValue]) -> Result<IptvSource> {
    Ok(IptvSource {
        id: col_i64(r, 0)?,
        name: col_str(r, 1)?,
        url: col_str(r, 2)?,
        epg_url: col_opt_str(r, 3)?,
        refresh_secs: col_i64(r, 4)?,
        enabled: col_bool(r, 5)?,
        last_refreshed: col_opt_i64(r, 6)?,
        last_error: col_opt_str(r, 7)?,
        created_at: col_i64(r, 8)?,
        channel_count: col_i64(r, 9)?,
    })
}

fn parse_iptv_channel_row(r: &[SqlValue]) -> Result<IptvChannel> {
    Ok(IptvChannel {
        id: col_i64(r, 0)?,
        source_id: col_i64(r, 1)?,
        tvg_id: col_str(r, 2)?,
        name: col_str(r, 3)?,
        group_name: col_str(r, 4)?,
        logo: col_str(r, 5)?,
        url: col_str(r, 6)?,
        user_agent: col_opt_str(r, 7)?,
        referrer: col_opt_str(r, 8)?,
        position: col_i64(r, 9)?,
        updated_at: col_i64(r, 10)?,
        favorite: col_bool(r, 11)?,
    })
}

fn set_libraries(tx: &dyn PgExec, viewer: i64, libraries: &[String]) -> Result<()> {
    tx.execute("DELETE FROM viewer_libraries WHERE viewer_id = $1", &[viewer.into()])?;
    for l in libraries {
        tx.execute(
            "INSERT INTO viewer_libraries (viewer_id, library) VALUES ($1, $2) ON CONFLICT DO NOTHING",
            &[viewer.into(), l.as_str().into()],
        )?;
    }
    Ok(())
}

// Bounds on what one statement returns. wisp caps every result (`postgres.max_rows`,
// `max_result_kb` in host.json) and fails the whole query past them, so request paths
// read in chunks rather than whole tables.
/// Channels per EPG now/next query (two parameters each, at most two rows each).
const EPG_KEYS_PER_QUERY: usize = 500;
/// Channel rows per page query.
const CHANNELS_PER_QUERY: usize = 500;
/// Item rows (with their probe JSON) per batch where a Rust-side filter decides what's kept.
const ITEMS_PER_QUERY: usize = 200;

fn placeholders(start: usize, count: usize) -> String {
    (start..start + count)
        .map(|i| format!("${i}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Postgres-backed [`Store`] generic over [`PgBackend`].
pub struct PgStore<B> {
    backend: B,
}

impl<B: PgBackend> PgStore<B> {
    pub fn new(backend: B) -> Self {
        Self { backend }
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    /// Runs `sql`, which must end in an ORDER BY that fixes the order of every row, in
    /// batches of `ITEMS_PER_QUERY`, handing each row to `each` until it returns false.
    fn each_row(&self, sql: &str, args: &[SqlValue], mut each: impl FnMut(&SqlRow) -> Result<bool>) -> Result<()> {
        let sql = format!("{sql} LIMIT ${} OFFSET ${}", args.len() + 1, args.len() + 2);
        let mut offset = 0;
        loop {
            let mut batch_args = args.to_vec();
            batch_args.push((ITEMS_PER_QUERY as i64).into());
            batch_args.push((offset as i64).into());
            let rows = self.backend.query(&sql, &batch_args)?;
            for r in &rows {
                if !each(r)? {
                    return Ok(());
                }
            }
            if rows.len() < ITEMS_PER_QUERY {
                return Ok(());
            }
            offset += ITEMS_PER_QUERY;
        }
    }

    /// The first unwatched episode of `show` after `after` that the viewer may see.
    fn next_episode(&self, viewer: i64, after: &Item, show: &str, sees: &dyn Fn(&Item) -> bool) -> Result<Option<Item>> {
        let mut found = None;
        self.each_row(
            &format!(
                "SELECT {COLUMNS} FROM {}
                 WHERE library = $1 AND show = $2 AND COALESCE(p.watched, FALSE) = FALSE
                   AND (COALESCE(season, 0), COALESCE(episode, 0)) > ($3, $4)
                 ORDER BY COALESCE(season, 0), COALESCE(episode, 0), items.id",
                from_clause(viewer)
            ),
            &[
                after.library.as_str().into(),
                show.into(),
                after.season.unwrap_or(0).into(),
                after.episode.unwrap_or(0).into(),
            ],
            |r| {
                if let Ok(ep) = parse_item_row(r)
                    && sees(&ep)
                {
                    found = Some(ep);
                    return Ok(false);
                }
                Ok(true)
            },
        )?;
        Ok(found)
    }

    /// Idempotently create all tables and indexes.
    pub fn migrate(&self) -> Result<()> {
        self.backend.in_tx(|tx| {
            for stmt in SCHEMA_STATEMENTS {
                tx.execute(stmt, &[])?;
            }
            Ok(())
        })
    }
}

impl<B: PgBackend> Store for PgStore<B> {
    fn stamps(&self, library: &str) -> Result<HashMap<String, (i64, i64)>> {
        let rows = self
            .backend
            .query("SELECT path, mtime, size FROM items WHERE library = $1", &[library.into()])?;
        let mut out = HashMap::with_capacity(rows.len());
        for r in rows {
            out.insert(col_str(&r, 0)?, (col_i64(&r, 1)?, col_i64(&r, 2)?));
        }
        Ok(out)
    }

    fn upsert(&self, it: &Item) -> Result<()> {
        let now = now_unix();
        let info = serde_json::to_string(&it.info)?;
        self.backend.execute(
            "INSERT INTO items (library, kind, path, mtime, size, title, year, show, season, episode, artist, album, disc, track, duration, info,
                                album_artist, release_date, genre, label, composer, added)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21,
                     COALESCE(NULLIF($22, 0), $23))
             ON CONFLICT (path) DO UPDATE SET
               library = EXCLUDED.library,
               kind = EXCLUDED.kind,
               mtime = EXCLUDED.mtime,
               size = EXCLUDED.size,
               title = EXCLUDED.title,
               year = EXCLUDED.year,
               show = EXCLUDED.show,
               season = EXCLUDED.season,
               episode = EXCLUDED.episode,
               artist = EXCLUDED.artist,
               album = EXCLUDED.album,
               disc = EXCLUDED.disc,
               track = EXCLUDED.track,
               duration = EXCLUDED.duration,
               info = EXCLUDED.info,
               keyframes = NULL,
               album_artist = EXCLUDED.album_artist,
               release_date = EXCLUDED.release_date,
               genre = EXCLUDED.genre,
               label = EXCLUDED.label,
               composer = EXCLUDED.composer,
               added = COALESCE(items.added, LEAST(EXCLUDED.mtime, $23))",
            &[
                it.library.as_str().into(),
                it.kind.as_str().into(),
                it.path.as_str().into(),
                it.mtime.into(),
                it.size.into(),
                it.title.as_str().into(),
                it.year.into(),
                it.show.as_deref().into(),
                it.season.into(),
                it.episode.into(),
                it.artist.as_deref().into(),
                it.album.as_deref().into(),
                it.disc.into(),
                it.track.into(),
                it.duration.into(),
                info.into(),
                it.album_artist.as_deref().into(),
                it.release_date.as_deref().into(),
                it.genre.as_deref().into(),
                it.label.as_deref().into(),
                it.composer.as_deref().into(),
                it.added.into(),
                now.into(),
            ],
        )?;
        Ok(())
    }

    fn reprobe_tracks(&self) -> Result<usize> {
        let n = self
            .backend
            .execute("UPDATE items SET mtime = -1 WHERE kind = 'track'", &[])?;
        Ok(n as usize)
    }

    fn remove_paths(&self, paths: &[String]) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        self.backend.in_tx(|tx| {
            for p in paths {
                tx.execute("DELETE FROM items WHERE path = $1", &[p.as_str().into()])?;
            }
            tx.execute("DELETE FROM watch WHERE item_id NOT IN (SELECT id FROM items)", &[])?;
            tx.execute(
                "DELETE FROM favorites WHERE kind = 'item' AND item_id NOT IN (SELECT id FROM items)",
                &[],
            )?;
            Ok(())
        })
    }

    fn forget_unregistered(&self, registered: &[String]) -> Result<()> {
        self.backend.in_tx(|tx| {
            if registered.is_empty() {
                tx.execute("DELETE FROM items", &[])?;
                tx.execute("DELETE FROM watch", &[])?;
                tx.execute("DELETE FROM favorites WHERE kind = 'item' OR library != ''", &[])?;
                tx.execute("DELETE FROM viewer_libraries", &[])?;
            } else {
                let ph = placeholders(1, registered.len());
                let params: Vec<SqlValue> = registered.iter().map(|s| s.as_str().into()).collect();
                tx.execute(&format!("DELETE FROM items WHERE library NOT IN ({ph})"), &params)?;
                tx.execute("DELETE FROM watch WHERE item_id NOT IN (SELECT id FROM items)", &[])?;
                tx.execute(
                    "DELETE FROM favorites WHERE kind = 'item' AND item_id NOT IN (SELECT id FROM items)",
                    &[],
                )?;
                tx.execute(
                    &format!("DELETE FROM favorites WHERE library != '' AND library NOT IN ({ph})"),
                    &params,
                )?;
                tx.execute(
                    &format!("DELETE FROM viewer_libraries WHERE library NOT IN ({ph})"),
                    &params,
                )?;
            }
            Ok(())
        })
    }

    fn item(&self, viewer: i64, id: i64) -> Result<Option<Item>> {
        let rows = self.backend.query(
            &format!("SELECT {COLUMNS} FROM {} WHERE items.id = $1", from_clause(viewer)),
            &[id.into()],
        )?;
        rows.first().map(|r| parse_item_row(r)).transpose()
    }

    fn items(&self, viewer: i64, library: &str) -> Result<Vec<Item>> {
        let rows = self.backend.query(
            &format!(
                "SELECT {COLUMNS} FROM {} WHERE library = $1 ORDER BY {TITLE_ORDER}",
                from_clause(viewer)
            ),
            &[library.into()],
        )?;
        rows.iter().map(|r| parse_item_row(r)).collect()
    }

    fn items_page(
        &self,
        viewer: i64,
        library: &str,
        sort: Sort,
        limit: Option<usize>,
        offset: usize,
    ) -> Result<(Vec<Item>, usize)> {
        let order = match sort {
            Sort::Title => TITLE_ORDER,
            Sort::Added => "COALESCE(items.added, 0) DESC, items.id DESC",
        };
        let total_rows = self
            .backend
            .query("SELECT COUNT(*) FROM items WHERE library = $1", &[library.into()])?;
        let total = total_rows.first().map(|r| col_i64(r, 0)).transpose()?.unwrap_or(0) as usize;
        let rows = match limit {
            Some(lim) => self.backend.query(
                &format!(
                    "SELECT {COLUMNS} FROM {} WHERE library = $1 ORDER BY {order} LIMIT $2 OFFSET $3",
                    from_clause(viewer)
                ),
                &[library.into(), (lim as i64).into(), (offset as i64).into()],
            )?,
            None => self.backend.query(
                &format!(
                    "SELECT {COLUMNS} FROM {} WHERE library = $1 ORDER BY {order} OFFSET $2",
                    from_clause(viewer)
                ),
                &[library.into(), (offset as i64).into()],
            )?,
        };
        let items: Result<Vec<Item>> = rows.iter().map(|r| parse_item_row(r)).collect();
        Ok((items?, total))
    }

    fn recent(&self, viewer: i64, libraries: &[String], limit: usize) -> Result<Vec<Recent>> {
        if libraries.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        struct Row {
            id: i64,
            library: String,
            kind: String,
            show: Option<String>,
            season: i64,
            episode: i64,
            added: i64,
        }
        let ph = placeholders(1, libraries.len());
        let params: Vec<SqlValue> = libraries.iter().map(|s| s.as_str().into()).collect();
        let raw_rows = self.backend.query(
            &format!(
                "SELECT id, library, kind, show, COALESCE(season, 0), COALESCE(episode, 0), COALESCE(added, 0)
                 FROM items
                 WHERE kind IN ('movie', 'episode') AND library IN ({ph})
                 ORDER BY COALESCE(added, 0) DESC, id DESC"
            ),
            &params,
        )?;
        let mut rows = Vec::with_capacity(raw_rows.len());
        for r in raw_rows {
            rows.push(Row {
                id: col_i64(&r, 0)?,
                library: col_str(&r, 1)?,
                kind: col_str(&r, 2)?,
                show: col_opt_str(&r, 3)?,
                season: col_i64(&r, 4)?,
                episode: col_i64(&r, 5)?,
                added: col_i64(&r, 6)?,
            });
        }

        struct Show {
            library: String,
            name: String,
            added: i64,
            latest: i64,
            first: (i64, i64, i64),
            seasons: Vec<i64>,
            episodes: usize,
        }
        let mut order: Vec<std::result::Result<i64, usize>> = Vec::new();
        let mut shows: Vec<Show> = Vec::new();
        for r in rows {
            let Some(name) = r.show.filter(|_| r.kind == "episode") else {
                order.push(Ok(r.id));
                continue;
            };
            let key = name.to_lowercase();
            match shows.iter_mut().find(|s| s.library == r.library && s.name.to_lowercase() == key) {
                Some(s) => {
                    s.episodes += 1;
                    s.first = s.first.min((r.season, r.episode, r.id));
                    if !s.seasons.contains(&r.season) {
                        s.seasons.push(r.season);
                    }
                }
                None => {
                    order.push(Err(shows.len()));
                    shows.push(Show {
                        library: r.library,
                        name,
                        added: r.added,
                        latest: r.id,
                        first: (r.season, r.episode, r.id),
                        seasons: vec![r.season],
                        episodes: 1,
                    });
                }
            }
        }
        let mut out = Vec::new();
        for entry in order.into_iter().take(limit) {
            match entry {
                Ok(id) => out.extend(self.item(viewer, id)?.map(|it| Recent::Movie(Box::new(it)))),
                Err(i) => {
                    let s = &shows[i];
                    out.push(Recent::Show(RecentShow {
                        library: s.library.clone(),
                        name: s.name.clone(),
                        added: s.added,
                        latest: s.latest,
                        cover: s.first.2,
                        seasons: s.seasons.len(),
                        episodes: s.episodes,
                    }));
                }
            }
        }
        Ok(out)
    }

    fn set_progress(&self, viewer: i64, id: i64, position: f64, duration: f64) -> Result<()> {
        let now = now_unix();
        let finished = duration > 0.0 && position >= duration * 0.92;
        if finished {
            self.backend.execute(
                "INSERT INTO watch (viewer_id, item_id, position, watched, updated) VALUES ($1, $2, 0.0, TRUE, $3)
                 ON CONFLICT (viewer_id, item_id) DO UPDATE SET position = 0.0, watched = TRUE, updated = $3",
                &[viewer.into(), id.into(), now.into()],
            )?;
        } else if position >= 10.0 {
            self.backend.execute(
                "INSERT INTO watch (viewer_id, item_id, position, watched, updated) VALUES ($1, $2, $3, FALSE, $4)
                 ON CONFLICT (viewer_id, item_id) DO UPDATE SET position = $3, updated = $4",
                &[viewer.into(), id.into(), position.into(), now.into()],
            )?;
        }
        Ok(())
    }

    fn set_watched(&self, viewer: i64, id: i64, watched: bool) -> Result<()> {
        let now = now_unix();
        self.backend.execute(
            "INSERT INTO watch (viewer_id, item_id, position, watched, updated) VALUES ($1, $2, 0.0, $3, $4)
             ON CONFLICT (viewer_id, item_id) DO UPDATE SET position = 0.0, watched = $3, updated = $4",
            &[viewer.into(), id.into(), watched.into(), now.into()],
        )?;
        Ok(())
    }

    fn continue_watching(&self, viewer: i64, limit: usize, sees: &dyn Fn(&Item) -> bool) -> Result<Vec<Item>> {
        let mut out = Vec::new();
        if limit == 0 {
            return Ok(out);
        }
        let mut shows = HashSet::new();
        // Most recent first, in batches: stops reading once `limit` entries are found.
        self.each_row(
            &format!(
                "SELECT {COLUMNS} FROM {} WHERE p.item_id IS NOT NULL AND kind != 'track'
                 ORDER BY p.updated DESC, items.id DESC",
                from_clause(viewer)
            ),
            &[],
            |r| {
                let it = parse_item_row(r)?;
                if !sees(&it) {
                    return Ok(true);
                }
                let show = it.show.clone().filter(|_| it.kind == "episode");
                if let Some(show) = &show
                    && !shows.insert((it.library.clone(), show.clone()))
                {
                    return Ok(true);
                }
                if it.position > 0.0 {
                    out.push(it);
                } else if it.watched
                    && let Some(show) = show
                {
                    out.extend(self.next_episode(viewer, &it, &show, sees)?);
                }
                Ok(out.len() < limit)
            },
        )?;
        Ok(out)
    }

    fn search(&self, viewer: i64, query: &str, limit: usize, sees: &dyn Fn(&Item) -> bool) -> Result<Vec<Item>> {
        let mut out = Vec::new();
        if limit == 0 {
            return Ok(out);
        }
        let pattern = format!(
            "%{}%",
            query.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
        );
        // In batches, so a one-letter query doesn't pull the whole library (with its probe
        // JSON) to keep the first `limit`.
        self.each_row(
            &format!(
                "SELECT {COLUMNS} FROM {}
                 WHERE title ILIKE $1 ESCAPE '\\' OR show ILIKE $1 ESCAPE '\\' OR artist ILIKE $1 ESCAPE '\\' OR album_artist ILIKE $1 ESCAPE '\\' OR album ILIKE $1 ESCAPE '\\'
                 ORDER BY (CASE WHEN title ILIKE $1 ESCAPE '\\' THEN 0 ELSE 1 END) ASC, LOWER(title) ASC, items.id ASC",
                from_clause(viewer)
            ),
            &[pattern.into()],
            |r| {
                if let Ok(it) = parse_item_row(r)
                    && sees(&it)
                {
                    out.push(it);
                }
                Ok(out.len() < limit)
            },
        )?;
        Ok(out)
    }

    fn catalog_version(&self) -> Result<i64> {
        Ok(self
            .get_meta("catalog_version")?
            .and_then(|s| s.parse().ok())
            .unwrap_or(0))
    }

    fn set_catalog_version(&self, v: i64) -> Result<()> {
        self.set_meta("catalog_version", &v.to_string())
    }

    fn get_meta(&self, key: &str) -> Result<Option<String>> {
        let rows = self
            .backend
            .query("SELECT value FROM meta WHERE key = $1", &[key.into()])?;
        rows.first().map(|r| col_str(r, 0)).transpose()
    }

    fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.backend.execute(
            "INSERT INTO meta (key, value) VALUES ($1, $2)
             ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
            &[key.into(), value.into()],
        )?;
        Ok(())
    }

    fn has_owner(&self) -> Result<bool> {
        let rows = self
            .backend
            .query("SELECT EXISTS (SELECT 1 FROM viewers WHERE owner = TRUE)", &[])?;
        Ok(rows.first().map(|r| col_bool(r, 0)).transpose()?.unwrap_or(false))
    }

    fn viewers(&self) -> Result<Vec<Viewer>> {
        let rows = self
            .backend
            .query("SELECT id FROM viewers ORDER BY owner DESC, LOWER(name) ASC", &[])?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let id = col_i64(&r, 0)?;
            if let Some(v) = self.viewer(id)? {
                out.push(v);
            }
        }
        Ok(out)
    }

    fn viewer(&self, id: i64) -> Result<Option<Viewer>> {
        let rows = self.backend.query(
            "SELECT name, secret, owner, libraries_scoped FROM viewers WHERE id = $1",
            &[id.into()],
        )?;
        let Some(r) = rows.first() else {
            return Ok(None);
        };
        let name = col_str(r, 0)?;
        let secret = col_opt_str(r, 1)?;
        let owner = col_bool(r, 2)?;
        let libraries_scoped = col_bool(r, 3)?;
        let lib_rows = self.backend.query(
            "SELECT library FROM viewer_libraries WHERE viewer_id = $1 ORDER BY library",
            &[id.into()],
        )?;
        let libraries: Result<Vec<String>> = lib_rows.iter().map(|lr| col_str(lr, 0)).collect();
        Ok(Some(Viewer {
            id,
            name,
            secret,
            owner,
            libraries_scoped,
            libraries: libraries?,
        }))
    }

    fn create_viewer(&self, name: &str, secret: Option<&str>, owner: bool, libraries: &[String]) -> Result<i64> {
        self.backend.in_tx(|tx| {
            let rows = tx.query(
                "INSERT INTO viewers (name, secret, owner) VALUES ($1, $2, $3) RETURNING id",
                &[name.into(), secret.into(), owner.into()],
            )?;
            let id = col_i64(rows.first().ok_or_else(|| anyhow!("missing returning id"))?, 0)?;
            set_libraries(tx, id, libraries)?;
            Ok(id)
        })
    }

    fn update_viewer(
        &self,
        id: i64,
        name: &str,
        secret: Option<Option<&str>>,
        libraries: Option<&[String]>,
    ) -> Result<()> {
        self.backend.in_tx(|tx| {
            tx.execute("UPDATE viewers SET name = $2 WHERE id = $1", &[id.into(), name.into()])?;
            if let Some(secret) = secret {
                tx.execute(
                    "UPDATE viewers SET secret = $2 WHERE id = $1",
                    &[id.into(), secret.into()],
                )?;
                tx.execute("DELETE FROM sessions WHERE viewer_id = $1", &[id.into()])?;
            }
            if let Some(libraries) = libraries {
                tx.execute("UPDATE viewers SET libraries_scoped = TRUE WHERE id = $1", &[id.into()])?;
                set_libraries(tx, id, libraries)?;
            }
            Ok(())
        })
    }

    fn delete_viewer(&self, id: i64) -> Result<()> {
        self.backend.in_tx(|tx| {
            tx.execute("DELETE FROM viewers WHERE id = $1", &[id.into()])?;
            tx.execute("DELETE FROM viewer_libraries WHERE viewer_id = $1", &[id.into()])?;
            tx.execute("DELETE FROM sessions WHERE viewer_id = $1", &[id.into()])?;
            tx.execute("DELETE FROM watch WHERE viewer_id = $1", &[id.into()])?;
            tx.execute("DELETE FROM favorites WHERE viewer_id = $1", &[id.into()])?;
            Ok(())
        })
    }

    fn add_favorite(&self, viewer: i64, fav: &Favorite) -> Result<()> {
        let (kind, item, library, artist, name) = fav.key();
        let now = now_unix();
        self.backend.execute(
            "INSERT INTO favorites (viewer_id, kind, item_id, library, artist, name, added)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (viewer_id, kind, item_id, library, LOWER(artist), LOWER(name)) DO NOTHING",
            &[
                viewer.into(),
                kind.into(),
                item.into(),
                library.into(),
                artist.into(),
                name.into(),
                now.into(),
            ],
        )?;
        Ok(())
    }

    fn remove_favorite(&self, viewer: i64, fav: &Favorite) -> Result<()> {
        let (kind, item, library, artist, name) = fav.key();
        self.backend.execute(
            "DELETE FROM favorites
             WHERE viewer_id = $1 AND kind = $2 AND item_id = $3 AND library = $4
               AND LOWER(artist) = LOWER($5) AND LOWER(name) = LOWER($6)",
            &[
                viewer.into(),
                kind.into(),
                item.into(),
                library.into(),
                artist.into(),
                name.into(),
            ],
        )?;
        Ok(())
    }

    fn favorites(&self, viewer: i64) -> Result<Vec<Favorite>> {
        let rows = self.backend.query(
            "SELECT kind, item_id, library, artist, name
             FROM favorites
             WHERE viewer_id = $1
             ORDER BY added DESC, id DESC",
            &[viewer.into()],
        )?;
        let some = |s: String| Some(s).filter(|s| !s.is_empty());
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let kind = col_str(&r, 0)?;
            let id = col_i64(&r, 1)?;
            let library = col_str(&r, 2)?;
            let artist = col_str(&r, 3)?;
            let name = col_str(&r, 4)?;
            match kind.as_str() {
                "item" => out.push(Favorite::Item { id }),
                "show" => out.push(Favorite::Show { library, name }),
                "album" => out.push(Favorite::Album {
                    library: some(library),
                    album_artist: some(artist),
                    album: name,
                }),
                "artist" => out.push(Favorite::Artist { name }),
                _ => {}
            }
        }
        Ok(out)
    }

    fn login_attempt(&self, viewer: i64, now: i64) -> Result<bool> {
        let rows = self.backend.query(
            "INSERT INTO login_throttle (viewer_id, tries, last) VALUES ($1, 1, $2)
             ON CONFLICT (viewer_id) DO UPDATE SET
                 tries = CASE WHEN login_throttle.last <= $2::BIGINT - $4::BIGINT THEN 1 ELSE login_throttle.tries + 1 END,
                 last = $2
             WHERE login_throttle.last <= $2::BIGINT - $4::BIGINT OR login_throttle.tries < $3::BIGINT
             RETURNING tries",
            &[viewer.into(), now.into(), LOGIN_TRIES.into(), LOGIN_LOCK_SECS.into()],
        )?;
        Ok(!rows.is_empty())
    }

    fn login_succeeded(&self, viewer: i64) -> Result<()> {
        self.backend
            .execute("DELETE FROM login_throttle WHERE viewer_id = $1", &[viewer.into()])?;
        Ok(())
    }

    fn add_session(&self, token_hash: &str, viewer: i64) -> Result<()> {
        let now = now_unix();
        self.backend.execute(
            "INSERT INTO sessions (token, viewer_id, created) VALUES ($1, $2, $3)",
            &[token_hash.into(), viewer.into(), now.into()],
        )?;
        Ok(())
    }

    fn session(&self, token_hash: &str) -> Result<Option<i64>> {
        let rows = self
            .backend
            .query("SELECT viewer_id FROM sessions WHERE token = $1", &[token_hash.into()])?;
        rows.first().map(|r| col_i64(r, 0)).transpose()
    }

    fn delete_session(&self, token_hash: &str) -> Result<()> {
        self.backend
            .execute("DELETE FROM sessions WHERE token = $1", &[token_hash.into()])?;
        Ok(())
    }

    fn keyframes(&self, id: i64) -> Result<Option<Keyframes>> {
        let rows = self
            .backend
            .query("SELECT keyframes FROM items WHERE id = $1", &[id.into()])?;
        let json = rows.first().map(|r| col_opt_str(r, 0)).transpose()?.flatten();
        Ok(json.and_then(|j| serde_json::from_str(&j).ok()))
    }

    fn ids_without_keyframes(&self) -> Result<HashSet<i64>> {
        let rows = self
            .backend
            .query("SELECT id FROM items WHERE keyframes IS NULL OR keyframes NOT LIKE '{%'", &[])?;
        let mut out = HashSet::with_capacity(rows.len());
        for r in rows {
            out.insert(col_i64(&r, 0)?);
        }
        Ok(out)
    }

    fn set_info(&self, id: i64, info: &MediaInfo) -> Result<()> {
        let json = serde_json::to_string(info)?;
        self.backend
            .execute("UPDATE items SET info = $2 WHERE id = $1", &[id.into(), json.into()])?;
        Ok(())
    }

    fn set_keyframes(&self, id: i64, keyframes: &Keyframes) -> Result<()> {
        let json = serde_json::to_string(keyframes)?;
        self.backend.execute(
            "UPDATE items SET keyframes = $2 WHERE id = $1",
            &[id.into(), json.into()],
        )?;
        Ok(())
    }

    // ---- IPTV ----

    fn iptv_sources(&self) -> Result<Vec<IptvSource>> {
        let rows = self.backend.query(
            "SELECT s.id, s.name, s.url, s.epg_url, s.refresh_secs, s.enabled,
                    s.last_refreshed, s.last_error, s.created_at,
                    (SELECT COUNT(*) FROM iptv_channels c WHERE c.source_id = s.id)
             FROM iptv_sources s
             ORDER BY s.id ASC",
            &[],
        )?;
        rows.iter().map(|r| parse_iptv_source_row(r)).collect()
    }

    fn iptv_source(&self, id: i64) -> Result<Option<IptvSource>> {
        let rows = self.backend.query(
            "SELECT s.id, s.name, s.url, s.epg_url, s.refresh_secs, s.enabled,
                    s.last_refreshed, s.last_error, s.created_at,
                    (SELECT COUNT(*) FROM iptv_channels c WHERE c.source_id = s.id)
             FROM iptv_sources s
             WHERE s.id = $1",
            &[id.into()],
        )?;
        rows.first().map(|r| parse_iptv_source_row(r)).transpose()
    }

    fn create_iptv_source(&self, name: &str, url: &str, epg_url: Option<&str>, refresh_secs: i64) -> Result<IptvSource> {
        let now = now_unix();
        let rows = self.backend.query(
            "INSERT INTO iptv_sources (name, url, epg_url, refresh_secs, enabled, created_at)
             VALUES ($1, $2, $3, $4, TRUE, $5)
             RETURNING id",
            &[name.into(), url.into(), epg_url.into(), refresh_secs.into(), now.into()],
        )?;
        let id = col_i64(rows.first().ok_or_else(|| anyhow!("missing returning id"))?, 0)?;
        self.iptv_source(id)?
            .ok_or_else(|| anyhow!("inserted iptv source missing"))
    }

    fn update_iptv_source(
        &self,
        id: i64,
        name: &str,
        url: &str,
        epg_url: Option<&str>,
        enabled: bool,
        refresh_secs: i64,
    ) -> Result<Option<IptvSource>> {
        let changed = self.backend.execute(
            "UPDATE iptv_sources SET name = $2, url = $3, epg_url = $4, enabled = $5, refresh_secs = $6 WHERE id = $1",
            &[
                id.into(),
                name.into(),
                url.into(),
                epg_url.into(),
                enabled.into(),
                refresh_secs.into(),
            ],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        self.iptv_source(id)
    }

    fn delete_iptv_source(&self, id: i64) -> Result<bool> {
        let n = self
            .backend
            .execute("DELETE FROM iptv_sources WHERE id = $1", &[id.into()])?;
        Ok(n > 0)
    }

    fn iptv_due_sources(&self, now: i64) -> Result<Vec<IptvSource>> {
        let rows = self.backend.query(
            "SELECT s.id, s.name, s.url, s.epg_url, s.refresh_secs, s.enabled,
                    s.last_refreshed, s.last_error, s.created_at,
                    (SELECT COUNT(*) FROM iptv_channels c WHERE c.source_id = s.id)
             FROM iptv_sources s
             WHERE s.enabled = TRUE AND (s.last_refreshed IS NULL OR ($1 - s.last_refreshed) >= s.refresh_secs)
             ORDER BY s.id ASC",
            &[now.into()],
        )?;
        rows.iter().map(|r| parse_iptv_source_row(r)).collect()
    }

    fn iptv_record_error(&self, source_id: i64, error: &str) -> Result<()> {
        self.backend.execute(
            "UPDATE iptv_sources SET last_error = $2 WHERE id = $1",
            &[source_id.into(), error.into()],
        )?;
        Ok(())
    }

    fn iptv_mark_refreshed(&self, source_id: i64, now: i64, error: Option<&str>) -> Result<()> {
        self.backend.execute(
            "UPDATE iptv_sources SET last_refreshed = $2, last_error = $3 WHERE id = $1",
            &[source_id.into(), now.into(), error.into()],
        )?;
        Ok(())
    }

    fn iptv_replace_channels(&self, source_id: i64, channels: &[IptvChannelInput], now: i64) -> Result<usize> {
        self.backend.in_tx(|tx| {
            let existing_rows = tx.query(
                "SELECT id, tvg_id, url FROM iptv_channels WHERE source_id = $1 ORDER BY position ASC, id ASC",
                &[source_id.into()],
            )?;
            let mut existing = Vec::with_capacity(existing_rows.len());
            for r in existing_rows {
                existing.push((col_i64(&r, 0)?, col_str(&r, 1)?, col_str(&r, 2)?));
            }

            let mut by_both: HashMap<(String, String), VecDeque<i64>> = HashMap::new();
            let mut by_tvg: HashMap<String, VecDeque<i64>> = HashMap::new();
            let mut by_url: HashMap<String, VecDeque<i64>> = HashMap::new();
            for (id, tvg_id, url) in &existing {
                if !tvg_id.is_empty() {
                    by_both.entry((tvg_id.clone(), url.clone())).or_default().push_back(*id);
                    by_tvg.entry(tvg_id.clone()).or_default().push_back(*id);
                }
                by_url.entry(url.clone()).or_default().push_back(*id);
            }

            let mut used: HashSet<i64> = HashSet::new();
            let pop_unused = |queue: &mut VecDeque<i64>, used: &HashSet<i64>| -> Option<i64> {
                while let Some(id) = queue.pop_front() {
                    if !used.contains(&id) {
                        return Some(id);
                    }
                }
                None
            };

            for (pos, ch) in channels.iter().enumerate() {
                let matched = (!ch.tvg_id.is_empty())
                    .then(|| {
                        by_both
                            .get_mut(&(ch.tvg_id.clone(), ch.url.clone()))
                            .and_then(|q| pop_unused(q, &used))
                    })
                    .flatten()
                    .or_else(|| {
                        (!ch.tvg_id.is_empty())
                            .then(|| by_tvg.get_mut(&ch.tvg_id).and_then(|q| pop_unused(q, &used)))
                            .flatten()
                    })
                    .or_else(|| by_url.get_mut(&ch.url).and_then(|q| pop_unused(q, &used)));

                if let Some(id) = matched {
                    used.insert(id);
                    tx.execute(
                        "UPDATE iptv_channels
                         SET tvg_id = $2, name = $3, group_name = $4, logo = $5, url = $6,
                             user_agent = $7, referrer = $8, position = $9, updated_at = $10
                         WHERE id = $1",
                        &[
                            id.into(),
                            ch.tvg_id.as_str().into(),
                            ch.name.as_str().into(),
                            ch.group_name.as_str().into(),
                            ch.logo.as_str().into(),
                            ch.url.as_str().into(),
                            ch.user_agent.as_deref().into(),
                            ch.referrer.as_deref().into(),
                            (pos as i64).into(),
                            now.into(),
                        ],
                    )?;
                } else {
                    tx.execute(
                        "INSERT INTO iptv_channels
                         (source_id, tvg_id, name, group_name, logo, url, user_agent, referrer, position, updated_at)
                         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
                        &[
                            source_id.into(),
                            ch.tvg_id.as_str().into(),
                            ch.name.as_str().into(),
                            ch.group_name.as_str().into(),
                            ch.logo.as_str().into(),
                            ch.url.as_str().into(),
                            ch.user_agent.as_deref().into(),
                            ch.referrer.as_deref().into(),
                            (pos as i64).into(),
                            now.into(),
                        ],
                    )?;
                }
            }

            for (id, _, _) in existing {
                if !used.contains(&id) {
                    tx.execute("DELETE FROM iptv_channels WHERE id = $1", &[id.into()])?;
                }
            }

            Ok(channels.len())
        })
    }

    fn iptv_replace_epg(&self, source_id: i64, programs: &[IptvEpgProgram]) -> Result<usize> {
        self.backend.in_tx(|tx| {
            tx.execute("DELETE FROM iptv_epg WHERE source_id = $1", &[source_id.into()])?;
            for p in programs {
                tx.execute(
                    "INSERT INTO iptv_epg (source_id, channel_tvg_id, start, stop, title, description)
                     VALUES ($1, $2, $3, $4, $5, $6)",
                    &[
                        source_id.into(),
                        p.channel_tvg_id.as_str().into(),
                        p.start.into(),
                        p.stop.into(),
                        p.title.as_str().into(),
                        p.description.as_str().into(),
                    ],
                )?;
            }
            Ok(programs.len())
        })
    }

    fn iptv_source_summaries(&self) -> Result<Vec<IptvSourceSummary>> {
        let rows = self.backend.query(
            "SELECT s.id, s.name, COUNT(c.id) AS channel_count
             FROM iptv_sources s
             JOIN iptv_channels c ON c.source_id = s.id
             WHERE s.enabled = TRUE
             GROUP BY s.id, s.name
             HAVING COUNT(c.id) > 0
             ORDER BY s.id ASC",
            &[],
        )?;
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            out.push(IptvSourceSummary {
                id: col_i64(&r, 0)?,
                name: col_str(&r, 1)?,
                channel_count: col_i64(&r, 2)?,
            });
        }
        Ok(out)
    }

    fn iptv_groups(&self, source_id: Option<i64>) -> Result<Vec<IptvGroup>> {
        let mut sql = String::from(
            "SELECT c.group_name
             FROM iptv_channels c
             JOIN iptv_sources s ON s.id = c.source_id
             WHERE s.enabled = TRUE AND c.group_name != ''",
        );
        let mut args: Vec<SqlValue> = Vec::new();
        if let Some(sid) = source_id {
            args.push(sid.into());
            sql.push_str(&format!(" AND c.source_id = ${}", args.len()));
        }
        let rows = self.backend.query(&sql, &args)?;

        let mut counts: HashMap<String, (String, i64)> = HashMap::new();
        for r in rows {
            let raw = col_str(&r, 0)?;
            for tag in parse_groups(&raw) {
                let key = tag.to_lowercase();
                counts
                    .entry(key)
                    .and_modify(|(canonical, count)| {
                        *count += 1;
                        if !canonical.chars().any(char::is_uppercase) && tag.chars().any(char::is_uppercase) {
                            *canonical = tag.clone();
                        }
                    })
                    .or_insert((tag, 1));
            }
        }
        let mut groups: Vec<IptvGroup> = counts
            .into_values()
            .map(|(name, count)| IptvGroup { name, count })
            .collect();
        groups.sort_by(|a, b| {
            b.count
                .cmp(&a.count)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.name.cmp(&b.name))
        });
        Ok(groups)
    }

    fn iptv_channels(
        &self,
        viewer: i64,
        filter: &IptvChannelFilter<'_>,
    ) -> Result<(Vec<IptvChannel>, usize)> {
        // Pass 1: ids (and groups) of every match, a few dozen bytes a row, so a big playlist
        // stays far below wisp's result caps. The group match stays in Rust (`parse_groups`).
        let mut sql = String::from(
            "SELECT c.id, c.group_name
             FROM iptv_channels c
             JOIN iptv_sources s ON s.id = c.source_id
             LEFT JOIN iptv_favorites f ON f.channel_id = c.id AND f.viewer_id = $1
             WHERE s.enabled = TRUE",
        );
        let mut args: Vec<SqlValue> = vec![viewer.into()];
        if let Some(sid) = filter.source_id {
            args.push(sid.into());
            sql.push_str(&format!(" AND c.source_id = ${}", args.len()));
        }
        if filter.favorites_only {
            sql.push_str(" AND f.channel_id IS NOT NULL");
        }
        if let Some(query) = filter.q.map(str::trim).filter(|q| !q.is_empty()) {
            let pattern = format!(
                "%{}%",
                query.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
            );
            args.push(pattern.into());
            let idx = args.len();
            sql.push_str(&format!(
                " AND (c.name ILIKE ${idx} ESCAPE '\\' OR c.group_name ILIKE ${idx} ESCAPE '\\')"
            ));
        }
        sql.push_str(" ORDER BY c.source_id ASC, c.position ASC, c.id ASC");

        let group = filter.group.map(str::trim).filter(|g| !g.is_empty()).map(str::to_lowercase);
        let mut ids = Vec::new();
        for r in self.backend.query(&sql, &args)? {
            if let Some(target) = &group
                && !parse_groups(&col_str(&r, 1)?).iter().any(|tag| tag.to_lowercase() == *target)
            {
                continue;
            }
            ids.push(col_i64(&r, 0)?);
        }

        let total = ids.len();
        let start = filter.offset.unwrap_or(0).min(total);
        let end = match filter.limit {
            Some(lim) => start.saturating_add(lim).min(total),
            None => total,
        };

        // Pass 2: full rows for the page only, in bounded chunks.
        let mut page = Vec::with_capacity(end - start);
        for chunk in ids[start..end].chunks(CHANNELS_PER_QUERY) {
            let mut args: Vec<SqlValue> = vec![viewer.into()];
            args.extend(chunk.iter().map(|id| SqlValue::from(*id)));
            let rows = self.backend.query(
                &format!(
                    "SELECT c.id, c.source_id, c.tvg_id, c.name, c.group_name, c.logo, c.url,
                            c.user_agent, c.referrer, c.position, c.updated_at,
                            (f.channel_id IS NOT NULL) AS favorite
                     FROM iptv_channels c
                     LEFT JOIN iptv_favorites f ON f.channel_id = c.id AND f.viewer_id = $1
                     WHERE c.id IN ({})",
                    placeholders(2, chunk.len())
                ),
                &args,
            )?;
            let mut found: HashMap<i64, IptvChannel> = HashMap::with_capacity(rows.len());
            for r in &rows {
                let ch = parse_iptv_channel_row(r)?;
                found.insert(ch.id, ch);
            }
            // A channel removed between the passes just drops out of the page.
            page.extend(chunk.iter().filter_map(|id| found.remove(id)));
        }
        Ok((page, total))
    }

    fn iptv_channel(&self, viewer: i64, id: i64) -> Result<Option<IptvChannel>> {
        let rows = self.backend.query(
            "SELECT c.id, c.source_id, c.tvg_id, c.name, c.group_name, c.logo, c.url,
                    c.user_agent, c.referrer, c.position, c.updated_at,
                    (f.channel_id IS NOT NULL) AS favorite
             FROM iptv_channels c
             JOIN iptv_sources s ON s.id = c.source_id
             LEFT JOIN iptv_favorites f ON f.channel_id = c.id AND f.viewer_id = $1
             WHERE s.enabled = TRUE AND c.id = $2",
            &[viewer.into(), id.into()],
        )?;
        rows.first().map(|r| parse_iptv_channel_row(r)).transpose()
    }

    fn add_iptv_favorite(&self, viewer: i64, channel_id: i64) -> Result<()> {
        let now = now_unix();
        self.backend.execute(
            "INSERT INTO iptv_favorites (viewer_id, channel_id, added) VALUES ($1, $2, $3)
             ON CONFLICT (viewer_id, channel_id) DO NOTHING",
            &[viewer.into(), channel_id.into(), now.into()],
        )?;
        Ok(())
    }

    fn remove_iptv_favorite(&self, viewer: i64, channel_id: i64) -> Result<()> {
        self.backend.execute(
            "DELETE FROM iptv_favorites WHERE viewer_id = $1 AND channel_id = $2",
            &[viewer.into(), channel_id.into()],
        )?;
        Ok(())
    }

    fn iptv_epg_now_next(&self, now: i64, channels: &[(i64, String)]) -> Result<IptvEpgNowNextMap> {
        let mut keys: Vec<&(i64, String)> = channels.iter().filter(|(_, tvg)| !tvg.is_empty()).collect();
        keys.sort();
        keys.dedup();
        let mut map: IptvEpgNowNextMap = HashMap::new();
        // At most two rows per channel: the earliest-starting programme on air, and the
        // earliest one after `now`. Both walk `iptv_epg_lookup` per channel.
        for chunk in keys.chunks(EPG_KEYS_PER_QUERY) {
            let mut args: Vec<SqlValue> = vec![now.into()];
            let mut values = Vec::with_capacity(chunk.len());
            for (source_id, tvg_id) in chunk {
                args.push((*source_id).into());
                args.push(tvg_id.as_str().into());
                values.push(format!("(${}::BIGINT, ${}::TEXT)", args.len() - 1, args.len()));
            }
            let values = values.join(", ");
            let pick = |slot: i64, when: &str| {
                format!(
                    "SELECT * FROM (
                       SELECT DISTINCT ON (e.source_id, e.channel_tvg_id)
                              {slot}::BIGINT, e.source_id, e.channel_tvg_id, e.start, e.stop, e.title,
                              {description}
                       FROM iptv_epg e
                       JOIN k ON k.source_id = e.source_id AND k.tvg_id = e.channel_tvg_id
                       JOIN iptv_sources s ON s.id = e.source_id
                       WHERE s.enabled = TRUE AND {when}
                       ORDER BY e.source_id, e.channel_tvg_id, e.start, e.stop, e.title
                     ) AS slot{slot}",
                    description = if slot == 0 { "e.description" } else { "''::TEXT" },
                )
            };
            let sql = format!(
                "WITH k (source_id, tvg_id) AS (VALUES {values})
                 {} UNION ALL {}",
                pick(0, "e.start <= $1 AND e.stop > $1"),
                pick(1, "e.start > $1"),
            );
            for r in self.backend.query(&sql, &args)? {
                let slot = col_i64(&r, 0)?;
                let key = (col_i64(&r, 1)?, col_str(&r, 2)?);
                let (start, stop, title) = (col_i64(&r, 3)?, col_i64(&r, 4)?, col_str(&r, 5)?);
                let entry = map.entry(key).or_insert((None, None));
                if slot == 0 {
                    let description = col_str(&r, 6)?;
                    entry.0 = Some(IptvNow { title, description, start, stop });
                } else {
                    entry.1 = Some(IptvNext { title, start, stop });
                }
            }
        }
        Ok(map)
    }
}

use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use crate::probe::{Keyframes, MediaInfo};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS items (
    id INTEGER PRIMARY KEY,
    library TEXT NOT NULL,
    kind TEXT NOT NULL,          -- movie | episode | track
    path TEXT NOT NULL UNIQUE,
    mtime INTEGER NOT NULL,
    size INTEGER NOT NULL,
    title TEXT NOT NULL,
    year INTEGER,
    show TEXT,
    season INTEGER,
    episode INTEGER,
    artist TEXT,                 -- a track's own artist
    album TEXT,
    disc INTEGER,
    track INTEGER,
    duration REAL NOT NULL,
    info TEXT NOT NULL,          -- MediaInfo as JSON
    keyframes TEXT               -- JSON {times, sizes}, filled on first remux
);
CREATE INDEX IF NOT EXISTS items_library ON items(library);
DROP TABLE IF EXISTS progress; -- replaced by per-viewer `watch`
CREATE TABLE IF NOT EXISTS viewers (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE COLLATE NOCASE,
    secret TEXT,                 -- argon2 hash of the owner's password or a viewer's PIN
    owner INTEGER NOT NULL DEFAULT 0,
    libraries_scoped INTEGER NOT NULL DEFAULT 0
);
DROP TABLE IF EXISTS viewer_folders; -- replaced by whole registered folders
CREATE TABLE IF NOT EXISTS viewer_libraries (
    viewer_id INTEGER NOT NULL,
    library TEXT NOT NULL,       -- a registered folder's name
    PRIMARY KEY (viewer_id, library)
);
CREATE TABLE IF NOT EXISTS sessions (
    token TEXT PRIMARY KEY,      -- sha256 of the token the device holds
    viewer_id INTEGER NOT NULL,
    created INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS watch (
    viewer_id INTEGER NOT NULL,
    item_id INTEGER NOT NULL,
    position REAL NOT NULL,      -- seconds; 0 when not started or finished
    watched INTEGER NOT NULL,
    updated INTEGER NOT NULL,    -- unix seconds
    PRIMARY KEY (viewer_id, item_id)
);
CREATE TABLE IF NOT EXISTS favorites (
    viewer_id INTEGER NOT NULL,
    kind TEXT NOT NULL,                            -- item | show | album | artist
    item_id INTEGER NOT NULL DEFAULT 0,            -- an item's id; it stays across rescans of the same path
    library TEXT NOT NULL DEFAULT '',              -- a show's or album's folder; '' for an album in any folder
    artist TEXT NOT NULL DEFAULT '' COLLATE NOCASE, -- an album's album artist
    name TEXT NOT NULL DEFAULT '' COLLATE NOCASE,  -- the show, album or artist
    added INTEGER NOT NULL,                        -- unix seconds
    PRIMARY KEY (viewer_id, kind, item_id, library, artist, name)
);
CREATE TABLE IF NOT EXISTS iptv_sources (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    url TEXT NOT NULL,
    epg_url TEXT,
    refresh_secs INTEGER NOT NULL DEFAULT 21600,
    enabled INTEGER NOT NULL DEFAULT 1,
    last_refreshed INTEGER,
    last_error TEXT,
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS iptv_channels (
    id INTEGER PRIMARY KEY,
    source_id INTEGER NOT NULL REFERENCES iptv_sources(id) ON DELETE CASCADE,
    tvg_id TEXT NOT NULL DEFAULT '',
    name TEXT NOT NULL,
    group_name TEXT NOT NULL DEFAULT '',
    logo TEXT NOT NULL DEFAULT '',
    url TEXT NOT NULL,
    user_agent TEXT,
    referrer TEXT,
    position INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS iptv_channels_source ON iptv_channels(source_id, position);
CREATE TABLE IF NOT EXISTS iptv_epg (
    source_id INTEGER NOT NULL REFERENCES iptv_sources(id) ON DELETE CASCADE,
    channel_tvg_id TEXT NOT NULL,
    start INTEGER NOT NULL,
    stop INTEGER NOT NULL,
    title TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS iptv_epg_lookup ON iptv_epg(source_id, channel_tvg_id, start, stop);
CREATE TABLE IF NOT EXISTS iptv_favorites (
    viewer_id INTEGER NOT NULL REFERENCES viewers(id) ON DELETE CASCADE,
    channel_id INTEGER NOT NULL REFERENCES iptv_channels(id) ON DELETE CASCADE,
    added INTEGER NOT NULL,
    PRIMARY KEY (viewer_id, channel_id)
);
";

/// Columns added after the first release, created on catalogs that predate them.
const ADDED: &[(&str, &str)] = &[
    ("album_artist", "TEXT"),
    ("release_date", "TEXT"), // YYYY, YYYY-MM or YYYY-MM-DD
    ("genre", "TEXT"),
    ("label", "TEXT"),
    ("composer", "TEXT"),
    ("added", "INTEGER"), // unix seconds the scanner first saw the path
];

fn migrate(conn: &Connection) -> Result<()> {
    conn.execute_batch(SCHEMA)?;
    let mut st = conn.prepare("SELECT name FROM pragma_table_info('items')")?;
    let have: Vec<String> = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    for (name, ty) in ADDED {
        if !have.iter().any(|h| h == name) {
            conn.execute_batch(&format!("ALTER TABLE items ADD COLUMN {name} {ty}"))?;
        }
    }
    let mut vst = conn.prepare("SELECT name FROM pragma_table_info('viewers')")?;
    let vhave: Vec<String> = vst.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    if !vhave.iter().any(|h| h == "libraries_scoped") {
        conn.execute_batch("ALTER TABLE viewers ADD COLUMN libraries_scoped INTEGER NOT NULL DEFAULT 0")?;
    }
    // Rows from before `added` was kept: the file's mtime is the best guess. Tracks
    // waiting to be probed again (mtime -1) get theirs on the next scan, in `upsert`.
    conn.execute_batch(
        "UPDATE items SET added = min(mtime, unixepoch()) WHERE added IS NULL AND mtime >= 0;
         CREATE INDEX IF NOT EXISTS items_added ON items(library, added);",
    )?;
    Ok(())
}

#[derive(Clone)]
pub struct Db(Arc<Mutex<Connection>>);

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Item {
    pub id: i64,
    pub library: String,
    pub kind: String,
    #[serde(skip)]
    pub path: String,
    #[serde(skip)]
    pub mtime: i64,
    #[serde(skip)]
    pub size: i64,
    pub title: String,
    pub year: Option<i64>,
    pub show: Option<String>,
    pub season: Option<i64>,
    pub episode: Option<i64>,
    /// The track's own artist, featured artists included.
    pub artist: Option<String>,
    pub album: Option<String>,
    /// Who the album is by; albums group on this. "Various Artists" for compilations.
    pub album_artist: Option<String>,
    /// As precise as the tags say: YYYY, YYYY-MM or YYYY-MM-DD.
    pub release_date: Option<String>,
    pub genre: Option<String>,
    pub label: Option<String>,
    pub composer: Option<String>,
    /// Audio quality of a track.
    pub quality: Option<crate::probe::Quality>,
    pub disc: Option<i64>,
    pub track: Option<i64>,
    pub duration: f64,
    #[serde(skip)]
    pub info: MediaInfo,
    /// Where playback stopped, in seconds.
    pub position: f64,
    pub watched: bool,
    /// The viewer marked it a favorite.
    pub favorite: bool,
    /// Unix seconds it joined the catalog; see `scan::scan`.
    pub added: i64,
}

/// Something a viewer marks as a favorite. Shows, albums and artists aren't
/// rows in the catalog, so they're kept by name and survive any rescan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Favorite {
    /// A film, episode or track.
    Item { id: i64 },
    Show { library: String, name: String },
    /// Without a library, the album in any folder.
    Album {
        #[serde(default)]
        library: Option<String>,
        #[serde(default)]
        album_artist: Option<String>,
        album: String,
    },
    Artist { name: String },
}

impl Favorite {
    /// (kind, item_id, library, artist, name) as stored.
    fn key(&self) -> (&str, i64, &str, &str, &str) {
        match self {
            Favorite::Item { id } => ("item", *id, "", "", ""),
            Favorite::Show { library, name } => ("show", 0, library, "", name),
            Favorite::Album { library, album_artist, album } => {
                ("album", 0, library.as_deref().unwrap_or(""), album_artist.as_deref().unwrap_or(""), album)
            }
            Favorite::Artist { name } => ("artist", 0, "", "", name),
        }
    }
}

const COLUMNS: &str = "items.id, library, kind, path, mtime, size, title, year, show, season, episode, artist, album, disc, track, duration, info, coalesce(p.position, 0), coalesce(p.watched, 0), album_artist, release_date, genre, label, composer, f.item_id IS NOT NULL, coalesce(items.added, 0)";
/// Items with one viewer's progress and favorites; ids are integers, so formatting them in is safe.
fn from(viewer: i64) -> String {
    format!(
        "items LEFT JOIN watch p ON p.item_id = items.id AND p.viewer_id = {viewer}
         LEFT JOIN (SELECT item_id FROM favorites WHERE viewer_id = {viewer} AND kind = 'item') f ON f.item_id = items.id"
    )
}

const TITLE_ORDER: &str =
    "coalesce(show, album_artist, artist, ''), coalesce(album, ''), season, episode, disc, track, title COLLATE NOCASE";

/// How a page of a folder's items is ordered.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Sort {
    /// Shows, artists and albums together, as `GET /items` without paging.
    Title,
    /// Newest first.
    Added,
}

/// An entry in Recently Added.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Recent {
    Movie(Box<Item>),
    Show(RecentShow),
}

#[derive(Debug, Clone, Serialize)]
pub struct RecentShow {
    pub library: String,
    pub name: String,
    /// When its newest episode was added.
    pub added: i64,
    /// The newest episode.
    pub latest: i64,
    /// The first episode, for `/image`.
    pub cover: i64,
    pub seasons: usize,
    pub episodes: usize,
}

fn row(r: &Row) -> rusqlite::Result<Item> {
    let info: MediaInfo = serde_json::from_str(&r.get::<_, String>(16)?).unwrap_or_default();
    let kind: String = r.get(2)?;
    Ok(Item {
        quality: if kind == "track" { info.quality() } else { None },
        id: r.get(0)?,
        library: r.get(1)?,
        kind,
        path: r.get(3)?,
        mtime: r.get(4)?,
        size: r.get(5)?,
        title: r.get(6)?,
        year: r.get(7)?,
        show: r.get(8)?,
        season: r.get(9)?,
        episode: r.get(10)?,
        artist: r.get(11)?,
        album: r.get(12)?,
        disc: r.get(13)?,
        track: r.get(14)?,
        duration: r.get(15)?,
        info,
        position: r.get(17)?,
        watched: r.get(18)?,
        album_artist: r.get(19)?,
        release_date: r.get(20)?,
        genre: r.get(21)?,
        label: r.get(22)?,
        composer: r.get(23)?,
        favorite: r.get(24)?,
        added: r.get(25)?,
    })
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        migrate(&conn)?;
        Ok(Self(Arc::new(Mutex::new(conn))))
    }

    #[cfg(test)]
    pub fn memory() -> Self {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        migrate(&conn).unwrap();
        Self(Arc::new(Mutex::new(conn)))
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// (mtime, size) of every file already catalogued in a library.
    pub fn stamps(&self, library: &str) -> Result<std::collections::HashMap<String, (i64, i64)>> {
        let conn = self.conn();
        let mut st = conn.prepare("SELECT path, mtime, size FROM items WHERE library = ?1")?;
        let rows = st.query_map([library], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Insert or refresh by path; the id of an existing path is kept.
    pub fn upsert(&self, it: &Item) -> Result<()> {
        self.conn().execute(
            "INSERT INTO items (library, kind, path, mtime, size, title, year, show, season, episode, artist, album, disc, track, duration, info,
                                album_artist, release_date, genre, label, composer, added)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21,
                     coalesce(nullif(?22, 0), unixepoch()))
             ON CONFLICT(path) DO UPDATE SET library=excluded.library, kind=excluded.kind, mtime=excluded.mtime,
               size=excluded.size, title=excluded.title, year=excluded.year, show=excluded.show, season=excluded.season,
               episode=excluded.episode, artist=excluded.artist, album=excluded.album, disc=excluded.disc,
               track=excluded.track, duration=excluded.duration, info=excluded.info, keyframes=NULL,
               album_artist=excluded.album_artist, release_date=excluded.release_date, genre=excluded.genre,
               label=excluded.label, composer=excluded.composer,
               added=coalesce(items.added, min(excluded.mtime, unixepoch()))",
            params![
                it.library, it.kind, it.path, it.mtime, it.size, it.title, it.year, it.show, it.season, it.episode,
                it.artist, it.album, it.disc, it.track, it.duration, serde_json::to_string(&it.info)?,
                it.album_artist, it.release_date, it.genre, it.label, it.composer, it.added
            ],
        )?;
        Ok(())
    }

    /// Makes the next scan probe every track again, e.g. after probing learns new fields.
    /// Ids, and so watch data, stay.
    pub fn reprobe_tracks(&self) -> Result<usize> {
        Ok(self.conn().execute("UPDATE items SET mtime = -1 WHERE kind = 'track'", [])?)
    }

    pub fn remove_paths(&self, paths: &[String]) -> Result<()> {
        let conn = self.conn();
        let mut st = conn.prepare("DELETE FROM items WHERE path = ?1")?;
        for p in paths {
            st.execute([p])?;
        }
        conn.execute("DELETE FROM watch WHERE item_id NOT IN (SELECT id FROM items)", [])?;
        conn.execute("DELETE FROM favorites WHERE kind = 'item' AND item_id NOT IN (SELECT id FROM items)", [])?;
        Ok(())
    }

    /// Forgets folders no longer in the config: their items (and progress and
    /// favorites on them), and viewers' grants, so a folder added later under an old name
    /// isn't shown to viewers who were given the old one.
    pub fn forget_unregistered(&self, registered: &[String]) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute_batch("CREATE TEMP TABLE IF NOT EXISTS registered (name TEXT PRIMARY KEY); DELETE FROM temp.registered;")?;
        for name in registered {
            tx.execute("INSERT OR IGNORE INTO temp.registered (name) VALUES (?1)", [name])?;
        }
        tx.execute_batch(
            "DELETE FROM items WHERE library NOT IN (SELECT name FROM temp.registered);
             DELETE FROM watch WHERE item_id NOT IN (SELECT id FROM items);
             DELETE FROM favorites WHERE kind = 'item' AND item_id NOT IN (SELECT id FROM items);
             DELETE FROM favorites WHERE library != '' AND library NOT IN (SELECT name FROM temp.registered);
             DELETE FROM viewer_libraries WHERE library NOT IN (SELECT name FROM temp.registered);
             DROP TABLE temp.registered;",
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The item with `viewer`'s progress (0 for none).
    pub fn item(&self, viewer: i64, id: i64) -> Result<Option<Item>> {
        let conn = self.conn();
        Ok(conn
            .query_row(&format!("SELECT {COLUMNS} FROM {} WHERE items.id = ?1", from(viewer)), [id], row)
            .optional()?)
    }

    pub fn items(&self, viewer: i64, library: &str) -> Result<Vec<Item>> {
        let conn = self.conn();
        let mut st = conn.prepare(&format!("SELECT {COLUMNS} FROM {} WHERE library = ?1 ORDER BY {TITLE_ORDER}", from(viewer)))?;
        let rows = st.query_map([library], row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// One page of a folder's items, `sort`ed by title (as `items`) or newest first.
    /// Also returns how many there are in all.
    pub fn items_page(&self, viewer: i64, library: &str, sort: Sort, limit: Option<usize>, offset: usize) -> Result<(Vec<Item>, usize)> {
        let order = match sort {
            Sort::Title => TITLE_ORDER,
            Sort::Added => "coalesce(items.added, 0) DESC, items.id DESC",
        };
        let conn = self.conn();
        let total: i64 = conn.query_row("SELECT count(*) FROM items WHERE library = ?1", [library], |r| r.get(0))?;
        let mut st = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM {} WHERE library = ?1 ORDER BY {order} LIMIT ?2 OFFSET ?3",
            from(viewer)
        ))?;
        let limit = limit.map_or(-1_i64, |n| n as i64);
        let rows = st.query_map(params![library, limit, offset as i64], row)?;
        Ok((rows.collect::<rusqlite::Result<_>>()?, total as usize))
    }

    /// Films and shows in `libraries`, newest first. A show is as new as its newest
    /// episode; it comes with its first episode for a cover.
    pub fn recent(&self, viewer: i64, libraries: &[String], limit: usize) -> Result<Vec<Recent>> {
        struct Row { id: i64, library: String, kind: String, show: Option<String>, season: i64, episode: i64, added: i64 }
        let rows: Vec<Row> = {
            let conn = self.conn();
            let mut st = conn.prepare(
                "SELECT id, library, kind, show, coalesce(season, 0), coalesce(episode, 0), coalesce(added, 0) FROM items
                 WHERE kind IN ('movie', 'episode') AND library IN (SELECT value FROM json_each(?1))
                 ORDER BY coalesce(added, 0) DESC, id DESC",
            )?;
            let rows = st.query_map([serde_json::to_string(libraries)?], |r| {
                Ok(Row { id: r.get(0)?, library: r.get(1)?, kind: r.get(2)?, show: r.get(3)?, season: r.get(4)?, episode: r.get(5)?, added: r.get(6)? })
            })?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        struct Show { library: String, name: String, added: i64, latest: i64, first: (i64, i64, i64), seasons: Vec<i64>, episodes: usize }
        let mut order: Vec<Result<i64, usize>> = Vec::new(); // a film's id, or an index into `shows`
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
                        library: r.library, name, added: r.added, latest: r.id,
                        first: (r.season, r.episode, r.id), seasons: vec![r.season], episodes: 1,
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
                        library: s.library.clone(), name: s.name.clone(), added: s.added, latest: s.latest,
                        cover: s.first.2, seasons: s.seasons.len(), episodes: s.episodes,
                    }));
                }
            }
        }
        Ok(out)
    }

    /// Records where playback stopped. The last 8% (the credits) counts as
    /// watched and starts over next time.
    pub fn set_progress(&self, viewer: i64, id: i64, position: f64, duration: f64) -> Result<()> {
        let finished = duration > 0.0 && position >= duration * 0.92;
        let conn = self.conn();
        if finished {
            conn.execute(
                "INSERT INTO watch (viewer_id, item_id, position, watched, updated) VALUES (?1, ?2, 0, 1, unixepoch())
                 ON CONFLICT(viewer_id, item_id) DO UPDATE SET position = 0, watched = 1, updated = unixepoch()",
                [viewer, id],
            )?;
        } else if position >= 10.0 {
            conn.execute(
                "INSERT INTO watch (viewer_id, item_id, position, watched, updated) VALUES (?1, ?2, ?3, 0, unixepoch())
                 ON CONFLICT(viewer_id, item_id) DO UPDATE SET position = ?3, updated = unixepoch()",
                params![viewer, id, position],
            )?;
        }
        Ok(())
    }

    pub fn set_watched(&self, viewer: i64, id: i64, watched: bool) -> Result<()> {
        self.conn().execute(
            "INSERT INTO watch (viewer_id, item_id, position, watched, updated) VALUES (?1, ?2, 0, ?3, unixepoch())
             ON CONFLICT(viewer_id, item_id) DO UPDATE SET position = 0, watched = ?3, updated = unixepoch()",
            params![viewer, id, watched],
        )?;
        Ok(())
    }

    /// Videos to pick up again, most recent first: ones stopped part-way, and
    /// the next unwatched episode of each show whose last-played episode was finished.
    /// `sees` filters out what the viewer may not see before the limit applies.
    pub fn continue_watching(&self, viewer: i64, limit: usize, sees: impl Fn(&Item) -> bool) -> Result<Vec<Item>> {
        let conn = self.conn();
        let mut st = conn.prepare(&format!(
            "SELECT {COLUMNS}, p.updated FROM {} WHERE p.item_id IS NOT NULL AND kind != 'track' ORDER BY p.updated DESC",
            from(viewer)
        ))?;
        let recent: Vec<(Item, i64)> = st
            .query_map([], |r| Ok((row(r)?, r.get(26)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let recent = recent.into_iter().filter(|(it, _)| sees(it));
        let mut out = Vec::new();
        let mut shows = std::collections::HashSet::new();
        for (it, _) in recent {
            if out.len() >= limit {
                break;
            }
            let show = it.show.clone().filter(|_| it.kind == "episode");
            if let Some(show) = &show {
                // Only the latest episode of a show decides what is next.
                if !shows.insert((it.library.clone(), show.clone())) {
                    continue;
                }
            }
            if it.position > 0.0 {
                out.push(it);
            } else if it.watched && let Some(show) = show {
                let mut next = conn.prepare(&format!(
                    "SELECT {COLUMNS} FROM {} WHERE library = ?1 AND show = ?2 AND coalesce(p.watched, 0) = 0
                       AND (coalesce(season, 0), coalesce(episode, 0)) > (?3, ?4)
                     ORDER BY coalesce(season, 0), coalesce(episode, 0)",
                    from(viewer)
                ))?;
                let found = next
                    .query_map(params![it.library, show, it.season.unwrap_or(0), it.episode.unwrap_or(0)], row)?
                    .filter_map(|r| r.ok())
                    .find(|ep| sees(ep));
                out.extend(found);
            }
        }
        Ok(out)
    }

    /// Items whose title, show, artist, album artist or album contains `query`.
    pub fn search(&self, viewer: i64, query: &str, limit: usize, sees: impl Fn(&Item) -> bool) -> Result<Vec<Item>> {
        let pattern = format!("%{}%", query.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
        let conn = self.conn();
        let mut st = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM {}
             WHERE title LIKE ?1 ESCAPE '\\' OR show LIKE ?1 ESCAPE '\\' OR artist LIKE ?1 ESCAPE '\\' OR album_artist LIKE ?1 ESCAPE '\\' OR album LIKE ?1 ESCAPE '\\'
             ORDER BY (title LIKE ?1 ESCAPE '\\') DESC, title COLLATE NOCASE",
            from(viewer)
        ))?;
        let rows = st.query_map(params![pattern], row)?;
        Ok(rows.filter_map(|r| r.ok()).filter(|it| sees(it)).take(limit).collect())
    }

    /// Bumped when the rules that describe files change, so the catalog is redone once.
    pub fn catalog_version(&self) -> Result<i64> {
        Ok(self.conn().query_row("PRAGMA user_version", [], |r| r.get(0))?)
    }

    pub fn set_catalog_version(&self, v: i64) -> Result<()> {
        self.conn().execute_batch(&format!("PRAGMA user_version = {v}"))?;
        Ok(())
    }

    pub fn has_owner(&self) -> Result<bool> {
        Ok(self.conn().query_row("SELECT EXISTS (SELECT 1 FROM viewers WHERE owner = 1)", [], |r| r.get(0))?)
    }

    pub fn viewers(&self) -> Result<Vec<Viewer>> {
        let conn = self.conn();
        let mut st = conn.prepare("SELECT id FROM viewers ORDER BY owner DESC, name COLLATE NOCASE")?;
        let ids: Vec<i64> = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        drop(st);
        drop(conn);
        ids.into_iter().filter_map(|id| self.viewer(id).transpose()).collect()
    }

    pub fn viewer(&self, id: i64) -> Result<Option<Viewer>> {
        let conn = self.conn();
        let Some((name, secret, owner, libraries_scoped)) = conn
            .query_row("SELECT name, secret, owner, libraries_scoped FROM viewers WHERE id = ?1", [id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, bool>(2)?, r.get::<_, bool>(3)?))
            })
            .optional()?
        else {
            return Ok(None);
        };
        let mut st = conn.prepare("SELECT library FROM viewer_libraries WHERE viewer_id = ?1 ORDER BY library")?;
        let libraries = st.query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(Some(Viewer { id, name, secret, owner, libraries_scoped, libraries }))
    }

    pub fn create_viewer(&self, name: &str, secret: Option<&str>, owner: bool, libraries: &[String]) -> Result<i64> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute("INSERT INTO viewers (name, secret, owner) VALUES (?1, ?2, ?3)", params![name, secret, owner])?;
        let id = tx.last_insert_rowid();
        set_libraries(&tx, id, libraries)?;
        tx.commit()?;
        Ok(id)
    }

    /// `secret`: None keeps it, Some(None) removes it.
    /// `libraries`: None keeps existing folder selection (and `libraries_scoped`); Some updates it and marks `libraries_scoped = 1`.
    pub fn update_viewer(&self, id: i64, name: &str, secret: Option<Option<&str>>, libraries: Option<&[String]>) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute("UPDATE viewers SET name = ?2 WHERE id = ?1", params![id, name])?;
        if let Some(secret) = secret {
            tx.execute("UPDATE viewers SET secret = ?2 WHERE id = ?1", params![id, secret])?;
            // A new PIN or password signs out the devices that used the old one.
            tx.execute("DELETE FROM sessions WHERE viewer_id = ?1", [id])?;
        }
        if let Some(libraries) = libraries {
            tx.execute("UPDATE viewers SET libraries_scoped = 1 WHERE id = ?1", [id])?;
            set_libraries(&tx, id, libraries)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn delete_viewer(&self, id: i64) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        for table in ["viewers WHERE id", "viewer_libraries WHERE viewer_id", "sessions WHERE viewer_id", "watch WHERE viewer_id", "favorites WHERE viewer_id"] {
            tx.execute(&format!("DELETE FROM {table} = ?1"), [id])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Marks a favorite; marking it again keeps when it was first added.
    pub fn add_favorite(&self, viewer: i64, fav: &Favorite) -> Result<()> {
        let (kind, item, library, artist, name) = fav.key();
        self.conn().execute(
            "INSERT OR IGNORE INTO favorites (viewer_id, kind, item_id, library, artist, name, added)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, unixepoch())",
            params![viewer, kind, item, library, artist, name],
        )?;
        Ok(())
    }

    pub fn remove_favorite(&self, viewer: i64, fav: &Favorite) -> Result<()> {
        let (kind, item, library, artist, name) = fav.key();
        self.conn().execute(
            "DELETE FROM favorites WHERE viewer_id = ?1 AND kind = ?2 AND item_id = ?3 AND library = ?4 AND artist = ?5 AND name = ?6",
            params![viewer, kind, item, library, artist, name],
        )?;
        Ok(())
    }

    /// A viewer's favorites, newest first.
    pub fn favorites(&self, viewer: i64) -> Result<Vec<Favorite>> {
        let conn = self.conn();
        let mut st = conn.prepare(
            "SELECT kind, item_id, library, artist, name FROM favorites WHERE viewer_id = ?1 ORDER BY added DESC, rowid DESC",
        )?;
        let rows = st.query_map([viewer], |r| {
            let (kind, id, library, artist, name): (String, i64, String, String, String) =
                (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?);
            let some = |s: String| Some(s).filter(|s| !s.is_empty());
            Ok(match kind.as_str() {
                "item" => Some(Favorite::Item { id }),
                "show" => Some(Favorite::Show { library, name }),
                "album" => Some(Favorite::Album { library: some(library), album_artist: some(artist), album: name }),
                "artist" => Some(Favorite::Artist { name }),
                _ => None,
            })
        })?;
        Ok(rows.filter_map(|r| r.transpose()).collect::<rusqlite::Result<_>>()?)
    }

    pub fn add_session(&self, token_hash: &str, viewer: i64) -> Result<()> {
        self.conn().execute(
            "INSERT INTO sessions (token, viewer_id, created) VALUES (?1, ?2, unixepoch())",
            params![token_hash, viewer],
        )?;
        Ok(())
    }

    pub fn session(&self, token_hash: &str) -> Result<Option<i64>> {
        Ok(self
            .conn()
            .query_row("SELECT viewer_id FROM sessions WHERE token = ?1", [token_hash], |r| r.get(0))
            .optional()?)
    }

    pub fn delete_session(&self, token_hash: &str) -> Result<()> {
        self.conn().execute("DELETE FROM sessions WHERE token = ?1", [token_hash])?;
        Ok(())
    }

    /// None also for the bare arrays stored before sizes were kept, so they're read again.
    pub fn keyframes(&self, id: i64) -> Result<Option<Keyframes>> {
        let json: Option<String> = self
            .conn()
            .query_row("SELECT keyframes FROM items WHERE id = ?1", [id], |r| r.get(0))
            .optional()?
            .flatten();
        Ok(json.and_then(|j| serde_json::from_str(&j).ok()))
    }

    /// Items whose keyframes haven't been read (or were stored before sizes were kept).
    pub fn ids_without_keyframes(&self) -> Result<std::collections::HashSet<i64>> {
        let conn = self.conn();
        let mut st = conn.prepare("SELECT id FROM items WHERE keyframes IS NULL OR keyframes NOT LIKE '{%'")?;
        let rows = st.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Replaces what probing said about an item, keeping everything else (keyframes included).
    pub fn set_info(&self, id: i64, info: &MediaInfo) -> Result<()> {
        self.conn().execute("UPDATE items SET info = ?2 WHERE id = ?1", params![id, serde_json::to_string(info)?])?;
        Ok(())
    }

    pub fn set_keyframes(&self, id: i64, keyframes: &Keyframes) -> Result<()> {
        self.conn().execute(
            "UPDATE items SET keyframes = ?2 WHERE id = ?1",
            params![id, serde_json::to_string(keyframes)?],
        )?;
        Ok(())
    }

    // ---- IPTV ----

    pub fn iptv_sources(&self) -> Result<Vec<IptvSource>> {
        let conn = self.conn();
        let mut st = conn.prepare(
            "SELECT s.id, s.name, s.url, s.epg_url, s.refresh_secs, s.enabled,
                    s.last_refreshed, s.last_error, s.created_at,
                    (SELECT count(*) FROM iptv_channels c WHERE c.source_id = s.id)
             FROM iptv_sources s
             ORDER BY s.id ASC",
        )?;
        let rows = st.query_map([], iptv_source_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn iptv_source(&self, id: i64) -> Result<Option<IptvSource>> {
        let conn = self.conn();
        Ok(conn
            .query_row(
                "SELECT s.id, s.name, s.url, s.epg_url, s.refresh_secs, s.enabled,
                        s.last_refreshed, s.last_error, s.created_at,
                        (SELECT count(*) FROM iptv_channels c WHERE c.source_id = s.id)
                 FROM iptv_sources s
                 WHERE s.id = ?1",
                [id],
                iptv_source_row,
            )
            .optional()?)
    }

    pub fn create_iptv_source(&self, name: &str, url: &str, epg_url: Option<&str>, refresh_secs: i64) -> Result<IptvSource> {
        let id = {
            let conn = self.conn();
            conn.execute(
                "INSERT INTO iptv_sources (name, url, epg_url, refresh_secs, enabled, created_at)
                 VALUES (?1, ?2, ?3, ?4, 1, unixepoch())",
                params![name, url, epg_url, refresh_secs],
            )?;
            conn.last_insert_rowid()
        };
        Ok(self.iptv_source(id)?.expect("inserted iptv source"))
    }

    pub fn update_iptv_source(
        &self,
        id: i64,
        name: &str,
        url: &str,
        epg_url: Option<&str>,
        enabled: bool,
        refresh_secs: i64,
    ) -> Result<Option<IptvSource>> {
        let changed = self.conn().execute(
            "UPDATE iptv_sources SET name = ?2, url = ?3, epg_url = ?4, enabled = ?5, refresh_secs = ?6 WHERE id = ?1",
            params![id, name, url, epg_url, enabled, refresh_secs],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        self.iptv_source(id)
    }

    pub fn delete_iptv_source(&self, id: i64) -> Result<bool> {
        let n = self.conn().execute("DELETE FROM iptv_sources WHERE id = ?1", [id])?;
        Ok(n > 0)
    }

    pub fn iptv_due_sources(&self, now: i64) -> Result<Vec<IptvSource>> {
        let conn = self.conn();
        let mut st = conn.prepare(
            "SELECT s.id, s.name, s.url, s.epg_url, s.refresh_secs, s.enabled,
                    s.last_refreshed, s.last_error, s.created_at,
                    (SELECT count(*) FROM iptv_channels c WHERE c.source_id = s.id)
             FROM iptv_sources s
             WHERE s.enabled = 1 AND (s.last_refreshed IS NULL OR (?1 - s.last_refreshed) >= s.refresh_secs)
             ORDER BY s.id ASC",
        )?;
        let rows = st.query_map([now], iptv_source_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn iptv_record_error(&self, source_id: i64, error: &str) -> Result<()> {
        self.conn().execute(
            "UPDATE iptv_sources SET last_error = ?2 WHERE id = ?1",
            params![source_id, error],
        )?;
        Ok(())
    }

    pub fn iptv_mark_refreshed(&self, source_id: i64, now: i64, error: Option<&str>) -> Result<()> {
        self.conn().execute(
            "UPDATE iptv_sources SET last_refreshed = ?2, last_error = ?3 WHERE id = ?1",
            params![source_id, now, error],
        )?;
        Ok(())
    }

    /// Replace a source's channels in one transaction, preserving channel IDs
    /// by matching `(source_id, tvg_id)` (when `tvg_id` is non-empty) or `(source_id, url)`
    /// so viewer favorites stay intact across playlist updates.
    pub fn iptv_replace_channels(&self, source_id: i64, channels: &[IptvChannelInput], now: i64) -> Result<usize> {
        use std::collections::{HashMap, HashSet, VecDeque};

        let mut conn = self.conn();
        let tx = conn.transaction()?;

        let existing: Vec<(i64, String, String)> = {
            let mut st = tx.prepare("SELECT id, tvg_id, url FROM iptv_channels WHERE source_id = ?1 ORDER BY position ASC, id ASC")?;
            let rows = st.query_map([source_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };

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

        {
            let mut update_st = tx.prepare(
                "UPDATE iptv_channels
                 SET tvg_id = ?2, name = ?3, group_name = ?4, logo = ?5, url = ?6,
                     user_agent = ?7, referrer = ?8, position = ?9, updated_at = ?10
                 WHERE id = ?1",
            )?;
            let mut insert_st = tx.prepare(
                "INSERT INTO iptv_channels
                 (source_id, tvg_id, name, group_name, logo, url, user_agent, referrer, position, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )?;

            for (pos, ch) in channels.iter().enumerate() {
                let matched = (!ch.tvg_id.is_empty())
                    .then(|| by_both.get_mut(&(ch.tvg_id.clone(), ch.url.clone())).and_then(|q| pop_unused(q, &used)))
                    .flatten()
                    .or_else(|| {
                        (!ch.tvg_id.is_empty())
                            .then(|| by_tvg.get_mut(&ch.tvg_id).and_then(|q| pop_unused(q, &used)))
                            .flatten()
                    })
                    .or_else(|| by_url.get_mut(&ch.url).and_then(|q| pop_unused(q, &used)));

                if let Some(id) = matched {
                    used.insert(id);
                    update_st.execute(params![
                        id, ch.tvg_id, ch.name, ch.group_name, ch.logo, ch.url,
                        ch.user_agent, ch.referrer, pos as i64, now
                    ])?;
                } else {
                    insert_st.execute(params![
                        source_id, ch.tvg_id, ch.name, ch.group_name, ch.logo, ch.url,
                        ch.user_agent, ch.referrer, pos as i64, now
                    ])?;
                }
            }
        }

        {
            let mut del_st = tx.prepare("DELETE FROM iptv_channels WHERE id = ?1")?;
            for (id, _, _) in existing {
                if !used.contains(&id) {
                    del_st.execute([id])?;
                }
            }
        }

        tx.commit()?;
        Ok(channels.len())
    }

    pub fn iptv_replace_epg(&self, source_id: i64, programs: &[IptvEpgProgram]) -> Result<usize> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM iptv_epg WHERE source_id = ?1", [source_id])?;
        {
            let mut st = tx.prepare(
                "INSERT INTO iptv_epg (source_id, channel_tvg_id, start, stop, title, description)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for p in programs {
                st.execute(params![source_id, p.channel_tvg_id, p.start, p.stop, p.title, p.description])?;
            }
        }
        tx.commit()?;
        Ok(programs.len())
    }

    /// Viewer-safe summaries of enabled IPTV sources that have channels.
    pub fn iptv_source_summaries(&self) -> Result<Vec<IptvSourceSummary>> {
        let conn = self.conn();
        let mut st = conn.prepare(
            "SELECT s.id, s.name, count(c.id) AS channel_count
             FROM iptv_sources s
             JOIN iptv_channels c ON c.source_id = s.id
             WHERE s.enabled = 1
             GROUP BY s.id
             HAVING channel_count > 0
             ORDER BY s.id ASC",
        )?;
        let rows = st.query_map([], |r| {
            Ok(IptvSourceSummary {
                id: r.get(0)?,
                name: r.get(1)?,
                channel_count: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn iptv_groups(&self, source_id: Option<i64>) -> Result<Vec<IptvGroup>> {
        let conn = self.conn();
        let mut sql = String::from(
            "SELECT c.group_name
             FROM iptv_channels c
             JOIN iptv_sources s ON s.id = c.source_id
             WHERE s.enabled = 1 AND c.group_name != ''",
        );
        let mut args: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(sid) = source_id {
            args.push(sid.into());
            sql.push_str(&format!(" AND c.source_id = ?{}", args.len()));
        }
        let mut st = conn.prepare(&sql)?;
        let rows = st.query_map(rusqlite::params_from_iter(args.iter()), |r| r.get::<_, String>(0))?;

        let mut counts: std::collections::HashMap<String, (String, i64)> = std::collections::HashMap::new();
        for row in rows {
            let raw = row?;
            for tag in crate::iptv::parse_groups(&raw) {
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

    pub fn iptv_channels(
        &self,
        viewer: i64,
        filter: &IptvChannelFilter<'_>,
    ) -> Result<(Vec<IptvChannel>, usize)> {
        let conn = self.conn();
        let mut sql = String::from(
            "SELECT c.id, c.source_id, c.tvg_id, c.name, c.group_name, c.logo, c.url,
                    c.user_agent, c.referrer, c.position, c.updated_at,
                    (f.channel_id IS NOT NULL) AS favorite
             FROM iptv_channels c
             JOIN iptv_sources s ON s.id = c.source_id
             LEFT JOIN iptv_favorites f ON f.channel_id = c.id AND f.viewer_id = ?1
             WHERE s.enabled = 1",
        );
        let mut args: Vec<rusqlite::types::Value> = vec![viewer.into()];
        if let Some(sid) = filter.source_id {
            args.push(sid.into());
            sql.push_str(&format!(" AND c.source_id = ?{}", args.len()));
        }
        if filter.favorites_only {
            sql.push_str(" AND f.channel_id IS NOT NULL");
        }
        if let Some(query) = filter.q.map(str::trim).filter(|q| !q.is_empty()) {
            let pattern = format!("%{}%", query.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
            args.push(pattern.into());
            let idx = args.len();
            sql.push_str(&format!(" AND (c.name LIKE ?{idx} ESCAPE '\\' OR c.group_name LIKE ?{idx} ESCAPE '\\')"));
        }
        sql.push_str(" ORDER BY c.source_id ASC, c.position ASC, c.id ASC");

        let mut st = conn.prepare(&sql)?;
        let rows = st.query_map(rusqlite::params_from_iter(args.iter()), iptv_channel_row)?;
        let mut channels: Vec<IptvChannel> = rows.collect::<rusqlite::Result<_>>()?;

        if let Some(g) = filter.group.map(str::trim).filter(|g| !g.is_empty()) {
            let target = g.to_lowercase();
            channels.retain(|ch| {
                crate::iptv::parse_groups(&ch.group_name)
                    .iter()
                    .any(|tag| tag.to_lowercase() == target)
            });
        }

        let total = channels.len();
        let start = filter.offset.unwrap_or(0).min(total);
        let end = match filter.limit {
            Some(lim) => start.saturating_add(lim).min(total),
            None => total,
        };
        let page = channels.into_iter().skip(start).take(end - start).collect();
        Ok((page, total))
    }

    /// Load a single channel from an enabled source.
    pub fn iptv_channel(&self, viewer: i64, id: i64) -> Result<Option<IptvChannel>> {
        let conn = self.conn();
        Ok(conn
            .query_row(
                "SELECT c.id, c.source_id, c.tvg_id, c.name, c.group_name, c.logo, c.url,
                        c.user_agent, c.referrer, c.position, c.updated_at,
                        (f.channel_id IS NOT NULL) AS favorite
                 FROM iptv_channels c
                 JOIN iptv_sources s ON s.id = c.source_id
                 LEFT JOIN iptv_favorites f ON f.channel_id = c.id AND f.viewer_id = ?1
                 WHERE s.enabled = 1 AND c.id = ?2",
                params![viewer, id],
                iptv_channel_row,
            )
            .optional()?)
    }

    pub fn add_iptv_favorite(&self, viewer: i64, channel_id: i64) -> Result<()> {
        self.conn().execute(
            "INSERT OR IGNORE INTO iptv_favorites (viewer_id, channel_id, added) VALUES (?1, ?2, unixepoch())",
            params![viewer, channel_id],
        )?;
        Ok(())
    }

    pub fn remove_iptv_favorite(&self, viewer: i64, channel_id: i64) -> Result<()> {
        self.conn().execute(
            "DELETE FROM iptv_favorites WHERE viewer_id = ?1 AND channel_id = ?2",
            params![viewer, channel_id],
        )?;
        Ok(())
    }

    /// Return `(now, next)` EPG entries keyed by `(source_id, channel_tvg_id)` at `now` (unix secs).
    pub fn iptv_epg_now_next(&self, now: i64) -> Result<IptvEpgNowNextMap> {
        let conn = self.conn();
        let mut st = conn.prepare(
            "SELECT e.source_id, e.channel_tvg_id, e.start, e.stop, e.title, e.description
             FROM iptv_epg e
             JOIN iptv_sources s ON s.id = e.source_id
             WHERE s.enabled = 1 AND e.stop > ?1
             ORDER BY e.source_id ASC, e.channel_tvg_id ASC, e.start ASC",
        )?;
        let mut map: std::collections::HashMap<(i64, String), (Option<IptvNow>, Option<IptvNext>)> =
            std::collections::HashMap::new();
        let rows = st.query_map([now], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?;
        for row in rows {
            let (source_id, tvg_id, start, stop, title, description) = row?;
            let entry = map.entry((source_id, tvg_id)).or_insert((None, None));
            if start <= now && stop > now {
                if entry.0.is_none() {
                    entry.0 = Some(IptvNow { title, description, start, stop });
                }
            } else if start > now && entry.1.is_none() {
                entry.1 = Some(IptvNext { title, start, stop });
            }
        }
        Ok(map)
    }
}

fn iptv_source_row(r: &Row) -> rusqlite::Result<IptvSource> {
    Ok(IptvSource {
        id: r.get(0)?,
        name: r.get(1)?,
        url: r.get(2)?,
        epg_url: r.get(3)?,
        refresh_secs: r.get(4)?,
        enabled: r.get(5)?,
        last_refreshed: r.get(6)?,
        last_error: r.get(7)?,
        created_at: r.get(8)?,
        channel_count: r.get(9)?,
    })
}

fn iptv_channel_row(r: &Row) -> rusqlite::Result<IptvChannel> {
    Ok(IptvChannel {
        id: r.get(0)?,
        source_id: r.get(1)?,
        tvg_id: r.get(2)?,
        name: r.get(3)?,
        group_name: r.get(4)?,
        logo: r.get(5)?,
        url: r.get(6)?,
        user_agent: r.get(7)?,
        referrer: r.get(8)?,
        position: r.get(9)?,
        updated_at: r.get(10)?,
        favorite: r.get(11)?,
    })
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct IptvSource {
    pub id: i64,
    pub name: String,
    pub url: String,
    pub epg_url: Option<String>,
    pub refresh_secs: i64,
    pub enabled: bool,
    pub last_refreshed: Option<i64>,
    pub last_error: Option<String>,
    pub created_at: i64,
    pub channel_count: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IptvChannelInput {
    pub tvg_id: String,
    pub name: String,
    pub group_name: String,
    pub logo: String,
    pub url: String,
    pub user_agent: Option<String>,
    pub referrer: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IptvChannel {
    pub id: i64,
    pub source_id: i64,
    pub tvg_id: String,
    pub name: String,
    pub group_name: String,
    pub logo: String,
    pub url: String,
    pub user_agent: Option<String>,
    pub referrer: Option<String>,
    pub position: i64,
    pub updated_at: i64,
    pub favorite: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IptvEpgProgram {
    pub channel_tvg_id: String,
    pub start: i64,
    pub stop: i64,
    pub title: String,
    pub description: String,
}

#[derive(Debug, Clone, Default)]
pub struct IptvChannelFilter<'a> {
    pub group: Option<&'a str>,
    pub q: Option<&'a str>,
    pub source_id: Option<i64>,
    pub favorites_only: bool,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct IptvSourceSummary {
    pub id: i64,
    pub name: String,
    pub channel_count: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct IptvGroup {
    pub name: String,
    pub count: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct IptvNow {
    pub title: String,
    pub description: String,
    pub start: i64,
    pub stop: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct IptvNext {
    pub title: String,
    pub start: i64,
    pub stop: i64,
}

pub type IptvEpgNowNextMap = std::collections::HashMap<(i64, String), (Option<IptvNow>, Option<IptvNext>)>;

fn set_libraries(tx: &rusqlite::Transaction, viewer: i64, libraries: &[String]) -> Result<()> {
    tx.execute("DELETE FROM viewer_libraries WHERE viewer_id = ?1", [viewer])?;
    for l in libraries {
        tx.execute("INSERT OR IGNORE INTO viewer_libraries (viewer_id, library) VALUES (?1, ?2)", params![viewer, l])?;
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct Viewer {
    pub id: i64,
    pub name: String,
    pub secret: Option<String>,
    pub owner: bool,
    /// True once an owner has explicitly picked folders; false means all registered folders.
    pub libraries_scoped: bool,
    /// Registered folders this viewer sees (or selected folders for a scoped owner).
    pub libraries: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrating_an_old_catalog_keeps_items_and_watch_data() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE items (id INTEGER PRIMARY KEY, library TEXT NOT NULL, kind TEXT NOT NULL, path TEXT NOT NULL UNIQUE,
                mtime INTEGER NOT NULL, size INTEGER NOT NULL, title TEXT NOT NULL, year INTEGER, show TEXT, season INTEGER,
                episode INTEGER, artist TEXT, album TEXT, disc INTEGER, track INTEGER, duration REAL NOT NULL, info TEXT NOT NULL, keyframes TEXT);
             INSERT INTO items VALUES (7, 'M', 'track', '/a.flac', 100, 5, 'Song', 2001, NULL, NULL, NULL, 'Band', 'LP', 1, 2, 60.0,
                '{\"container\":\"flac\",\"duration\":60.0,\"start_time\":0.0,\"bit_rate\":null,\"video\":null,
                  \"audio\":[{\"index\":0,\"codec\":\"flac\",\"channels\":2,\"language\":null}],\"tags\":{},\"has_cover\":false}', NULL);
             INSERT INTO items VALUES (8, 'M', 'movie', '/b.mkv', 100, 5, 'Film', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, 60.0, '{}', NULL);
             CREATE TABLE watch (viewer_id INTEGER NOT NULL, item_id INTEGER NOT NULL, position REAL NOT NULL,
                watched INTEGER NOT NULL, updated INTEGER NOT NULL, PRIMARY KEY (viewer_id, item_id));
             INSERT INTO watch VALUES (1, 7, 30.0, 0, 0);",
        )
        .unwrap();
        migrate(&conn).unwrap();
        migrate(&conn).unwrap();
        let db = Db(Arc::new(Mutex::new(conn)));
        let it = db.item(1, 7).unwrap().unwrap();
        assert_eq!((it.title.as_str(), it.artist.as_deref(), it.album_artist, it.position), ("Song", Some("Band"), None, 30.0));
        assert_eq!(it.quality.map(|q| (q.codec, q.lossless, q.sample_rate)), Some(("flac".into(), true, None)), "old probe info still loads");

        assert_eq!(db.reprobe_tracks().unwrap(), 1);
        let stamps = db.stamps("M").unwrap();
        assert_eq!((stamps["/a.flac"], stamps["/b.mkv"]), ((-1, 5), (100, 5)), "only tracks are probed again");
        assert_eq!(db.item(1, 7).unwrap().unwrap().position, 30.0);
    }

    #[test]
    fn upsert_keeps_id_and_clears_keyframes() {
        let db = Db::memory();
        let mut it = Item { library: "M".into(), kind: "movie".into(), path: "/a.mkv".into(), title: "A".into(), ..Default::default() };
        db.upsert(&it).unwrap();
        let id = db.items(0, "M").unwrap()[0].id;
        let kf = Keyframes { times: vec![0.0, 2.0], sizes: vec![10, 20], delay: Some(0.0) };
        db.set_keyframes(id, &kf).unwrap();
        assert_eq!(db.keyframes(id).unwrap(), Some(kf));
        // Bare arrays from before sizes were kept read as missing, so they're probed again.
        assert!(!db.ids_without_keyframes().unwrap().contains(&id));
        db.conn().execute("UPDATE items SET keyframes = '[0.0,2.0]' WHERE id = ?1", [id]).unwrap();
        assert_eq!(db.keyframes(id).unwrap(), None);
        assert!(db.ids_without_keyframes().unwrap().contains(&id));
        it.title = "A2".into();
        db.upsert(&it).unwrap();
        let got = db.item(0, id).unwrap().unwrap();
        assert_eq!(got.title, "A2");
        assert_eq!(db.keyframes(id).unwrap(), None);
        db.remove_paths(&["/a.mkv".into()]).unwrap();
        assert!(db.items(0, "M").unwrap().is_empty());
    }

    fn episode(db: &Db, season: i64, episode: i64) -> i64 {
        db.upsert(&Item {
            library: "TV".into(), kind: "episode".into(), path: format!("/s{season}e{episode}.mkv"),
            title: format!("E{episode}"), show: Some("Show".into()), season: Some(season), episode: Some(episode),
            duration: 1000.0, ..Default::default()
        }).unwrap();
        db.items(0, "TV").unwrap().into_iter().find(|i| i.season == Some(season) && i.episode == Some(episode)).unwrap().id
    }

    #[test]
    fn progress_and_continue_watching() {
        let db = Db::memory();
        let e1 = episode(&db, 1, 1);
        let e2 = episode(&db, 1, 2);
        let e3 = episode(&db, 2, 1);
        assert!(db.continue_watching(1, 10, |_| true).unwrap().is_empty());

        db.set_progress(1, e1, 5.0, 1000.0).unwrap();
        assert!(db.continue_watching(1, 10, |_| true).unwrap().is_empty(), "a few seconds is not progress");

        db.set_progress(1, e1, 300.0, 1000.0).unwrap();
        let got = db.continue_watching(1, 10, |_| true).unwrap();
        assert_eq!((got[0].id, got[0].position, got[0].watched), (e1, 300.0, false));

        db.set_progress(1, e1, 950.0, 1000.0).unwrap();
        let it = db.item(1, e1).unwrap().unwrap();
        assert_eq!((it.position, it.watched), (0.0, true));
        assert_eq!(db.continue_watching(1, 10, |_| true).unwrap().iter().map(|i| i.id).collect::<Vec<_>>(), [e2]);

        db.set_watched(1, e2, true).unwrap();
        assert_eq!(db.continue_watching(1, 10, |_| true).unwrap().iter().map(|i| i.id).collect::<Vec<_>>(), [e3], "crosses into the next season");

        db.set_watched(1, e3, true).unwrap();
        assert!(db.continue_watching(1, 10, |_| true).unwrap().is_empty(), "show finished");

        let short = episode(&db, 3, 1);
        db.conn().execute("UPDATE items SET duration = 90 WHERE id = ?1", [short]).unwrap();
        db.set_progress(1, short, 40.0, 90.0).unwrap();
        let it = db.item(1, short).unwrap().unwrap();
        assert_eq!((it.position, it.watched), (40.0, false), "a short video isn't done halfway");
        db.set_watched(1, short, false).unwrap();

        db.set_watched(1, e2, false).unwrap();
        db.remove_paths(&["/s1e2.mkv".into()]).unwrap();
        let left: i64 = db.conn().query_row("SELECT count(*) FROM watch", [], |r| r.get(0)).unwrap();
        assert_eq!(left, 3, "progress of removed items goes too");
    }

    #[test]
    fn favorites_survive_a_rescan_and_go_with_the_file_or_viewer() {
        let db = Db::memory();
        let e1 = episode(&db, 1, 1);
        let e2 = episode(&db, 1, 2);
        db.add_favorite(1, &Favorite::Item { id: e1 }).unwrap();
        db.add_favorite(1, &Favorite::Item { id: e2 }).unwrap();
        db.add_favorite(1, &Favorite::Show { library: "TV".into(), name: "Show".into() }).unwrap();
        db.add_favorite(1, &Favorite::Album { library: None, album_artist: Some("Band".into()), album: "LP".into() }).unwrap();
        db.add_favorite(1, &Favorite::Album { library: None, album_artist: Some("band".into()), album: "lp".into() }).unwrap();
        db.add_favorite(2, &Favorite::Artist { name: "Band".into() }).unwrap();
        assert!(db.item(1, e1).unwrap().unwrap().favorite);
        assert!(!db.item(2, e1).unwrap().unwrap().favorite, "per viewer");
        assert_eq!(db.favorites(1).unwrap(), [
            Favorite::Album { library: None, album_artist: Some("Band".into()), album: "LP".into() },
            Favorite::Show { library: "TV".into(), name: "Show".into() },
            Favorite::Item { id: e2 },
            Favorite::Item { id: e1 },
        ], "newest first; names ignore case");

        // A rescan that finds the file changed keeps its id, and so the favorite.
        episode(&db, 1, 1);
        assert_eq!(episode(&db, 1, 1), e1);
        assert!(db.item(1, e1).unwrap().unwrap().favorite);

        // A file that's gone takes its favorite along; names stay.
        db.remove_paths(&["/s1e2.mkv".into()]).unwrap();
        assert_eq!(db.favorites(1).unwrap().len(), 3);
        db.remove_favorite(1, &Favorite::Album { library: None, album_artist: Some("BAND".into()), album: "Lp".into() }).unwrap();
        assert_eq!(db.favorites(1).unwrap().len(), 2);

        db.create_viewer("A", None, false, &[]).unwrap();
        let a = db.viewers().unwrap()[0].id;
        db.add_favorite(a, &Favorite::Item { id: e1 }).unwrap();
        db.delete_viewer(a).unwrap();
        assert!(db.favorites(a).unwrap().is_empty());
        assert_eq!(db.favorites(2).unwrap().len(), 1, "others keep theirs");
    }

    #[test]
    fn search_matches_fields_and_escapes_wildcards() {
        let db = Db::memory();
        for (path, title, artist) in [("/a", "Blue Train", Some("John Coltrane")), ("/b", "100% Pure", None), ("/c", "Giant Steps", Some("John Coltrane")), ("/d", "Above", Some("Blue Mitchell"))] {
            db.upsert(&Item { library: "L".into(), kind: "track".into(), path: path.into(), title: title.into(), artist: artist.map(Into::into), ..Default::default() }).unwrap();
        }
        let titles = |q: &str| db.search(0, q, 10, |_| true).unwrap().into_iter().map(|i| i.title).collect::<Vec<_>>();
        assert_eq!(titles("coltrane"), ["Blue Train", "Giant Steps"]);
        assert_eq!(titles("blue"), ["Blue Train", "Above"], "title matches before artist matches");
        assert_eq!(titles("mitchell blue"), Vec::<String>::new());
        assert_eq!(titles("blue t"), ["Blue Train"]);
        assert_eq!(titles("0%"), ["100% Pure"]);
        assert!(titles("%").len() == 1);
    }

    #[test]
    fn migrating_backfills_added_from_mtime_and_upsert_preserves_it() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE items (id INTEGER PRIMARY KEY, library TEXT NOT NULL, kind TEXT NOT NULL, path TEXT NOT NULL UNIQUE,
                mtime INTEGER NOT NULL, size INTEGER NOT NULL, title TEXT NOT NULL, year INTEGER, show TEXT, season INTEGER,
                episode INTEGER, artist TEXT, album TEXT, disc INTEGER, track INTEGER, duration REAL NOT NULL, info TEXT NOT NULL, keyframes TEXT);
             INSERT INTO items VALUES (1, 'M', 'movie', '/old.mkv', 1700000000, 5, 'Old', 2020, NULL, NULL, NULL, NULL, NULL, NULL, NULL, 60.0, '{}', NULL);
             INSERT INTO items VALUES (2, 'M', 'movie', '/future.mkv', 9999999999, 5, 'Future', 2020, NULL, NULL, NULL, NULL, NULL, NULL, NULL, 60.0, '{}', NULL);
             INSERT INTO items VALUES (3, 'M', 'track', '/reprobe.flac', -1, 5, 'Reprobe', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, 60.0, '{}', NULL);",
        )
        .unwrap();
        migrate(&conn).unwrap();
        let db = Db(Arc::new(Mutex::new(conn)));

        assert_eq!(db.item(0, 1).unwrap().unwrap().added, 1_700_000_000, "old row backfilled from mtime");
        let future_added = db.item(0, 2).unwrap().unwrap().added;
        assert!(future_added > 1_700_000_000 && future_added < 9_999_999_999, "future mtime clamped to now: {future_added}");
        assert_eq!(db.item(0, 3).unwrap().unwrap().added, 0, "mtime -1 waits for next scan");

        // Next scan of the mtime -1 track fills in its added from the real mtime.
        db.upsert(&Item {
            library: "M".into(), kind: "track".into(), path: "/reprobe.flac".into(),
            mtime: 1_650_000_000, size: 5, title: "Reprobe".into(), duration: 60.0, ..Default::default()
        }).unwrap();
        assert_eq!(db.item(0, 3).unwrap().unwrap().added, 1_650_000_000);

        // Rescanning an already catalogued path preserves its original added time.
        db.upsert(&Item {
            library: "M".into(), kind: "movie".into(), path: "/old.mkv".into(),
            mtime: 1_750_000_000, size: 6, title: "Old Updated".into(), added: 1_750_000_000, ..Default::default()
        }).unwrap();
        let updated = db.item(0, 1).unwrap().unwrap();
        assert_eq!((updated.title.as_str(), updated.added), ("Old Updated", 1_700_000_000));
    }

    #[test]
    fn recent_groups_shows_and_items_page_sorts_and_slices() {
        let db = Db::memory();
        let add = |lib: &str, kind: &str, path: &str, title: &str, show: Option<&str>, s: Option<i64>, e: Option<i64>, added: i64| {
            db.upsert(&Item {
                library: lib.into(), kind: kind.into(), path: path.into(), title: title.into(),
                show: show.map(Into::into), season: s, episode: e, added, ..Default::default()
            }).unwrap();
        };
        add("A", "movie", "/a/zeta.mkv", "Zeta", None, None, None, 100);
        add("A", "movie", "/a/alpha.mkv", "Alpha", None, None, None, 300);
        add("A", "episode", "/a/s1e1.mkv", "Pilot", Some("Show"), Some(1), Some(1), 50);
        add("A", "episode", "/a/s1e2.mkv", "Two", Some("show"), Some(1), Some(2), 200);
        add("A", "episode", "/a/s2e1.mkv", "Return", Some("Show"), Some(2), Some(1), 400);
        add("A", "track", "/a/song.flac", "Song", None, None, None, 500);
        add("B", "movie", "/b/other.mkv", "Other", None, None, None, 350);

        // Recent: tracks excluded, shows grouped at newest episode time, cover is S01E01 even with limit=1.
        let got = db.recent(0, &["A".into()], 1).unwrap();
        assert_eq!(got.len(), 1);
        match &got[0] {
            Recent::Show(s) => {
                let pilot = db.items(0, "A").unwrap().into_iter().find(|i| i.title == "Pilot").unwrap().id;
                let ret = db.items(0, "A").unwrap().into_iter().find(|i| i.title == "Return").unwrap().id;
                assert_eq!((s.library.as_str(), s.name.as_str(), s.added, s.latest, s.cover, s.seasons, s.episodes),
                    ("A", "Show", 400, ret, pilot, 2, 3));
            }
            other => panic!("expected show, got {other:?}"),
        }

        // Across libraries: Show(400), Other(350), Alpha(300), Zeta(100).
        let all = db.recent(0, &["A".into(), "B".into()], 10).unwrap();
        let names: Vec<String> = all.iter().map(|r| match r {
            Recent::Movie(m) => m.title.clone(),
            Recent::Show(s) => s.name.clone(),
        }).collect();
        assert_eq!(names, ["Show", "Other", "Alpha", "Zeta"]);

        // Paging & sorting on library A (6 items total).
        let (page, total) = db.items_page(0, "A", Sort::Added, Some(2), 1).unwrap();
        assert_eq!(total, 6);
        assert_eq!(page.iter().map(|i| i.title.as_str()).collect::<Vec<_>>(), ["Return", "Alpha"]);

        let (all_title, total) = db.items_page(0, "A", Sort::Title, None, 0).unwrap();
        assert_eq!(total, 6);
        assert_eq!(all_title, db.items(0, "A").unwrap());
    }

    #[test]
    fn iptv_refresh_preserves_channel_ids_and_favorites_and_cascades() {
        let db = Db::memory();
        let v1 = db.create_viewer("Alice", None, false, &[]).unwrap();
        let v2 = db.create_viewer("Bob", None, false, &[]).unwrap();

        let src = db.create_iptv_source("Main", "https://example.com/list.m3u", None, 21_600).unwrap();
        let initial = vec![
            IptvChannelInput {
                tvg_id: "bbc1.uk".into(),
                name: "BBC One".into(),
                group_name: "UK".into(),
                logo: "https://img/bbc1.png".into(),
                url: "https://stream/old-bbc1.m3u8".into(),
                user_agent: None,
                referrer: None,
            },
            IptvChannelInput {
                tvg_id: "".into(),
                name: "Local Cam".into(),
                group_name: "Cams".into(),
                logo: "".into(),
                url: "http://stream/cam1.ts".into(),
                user_agent: None,
                referrer: None,
            },
            IptvChannelInput {
                tvg_id: "gone.tv".into(),
                name: "Removed Soon".into(),
                group_name: "Misc".into(),
                logo: "".into(),
                url: "http://stream/gone.m3u8".into(),
                user_agent: None,
                referrer: None,
            },
        ];
        db.iptv_replace_channels(src.id, &initial, 1000).unwrap();
        let (chs, total) = db.iptv_channels(v1, &IptvChannelFilter::default()).unwrap();
        assert_eq!(total, 3);
        assert_eq!(chs.len(), 3);
        let bbc_id = chs[0].id;
        let cam_id = chs[1].id;
        let gone_id = chs[2].id;

        db.add_iptv_favorite(v1, bbc_id).unwrap();
        db.add_iptv_favorite(v1, cam_id).unwrap();
        db.add_iptv_favorite(v1, gone_id).unwrap();
        db.add_iptv_favorite(v2, bbc_id).unwrap();

        // Playlist update: BBC One URL changed (same tvg_id), Local Cam renamed (same URL),
        // Removed Soon dropped, and a new channel added.
        let updated = vec![
            IptvChannelInput {
                tvg_id: "bbc1.uk".into(),
                name: "BBC One HD".into(),
                group_name: "UK".into(),
                logo: "https://img/bbc1-hd.png".into(),
                url: "https://stream/new-bbc1.m3u8".into(),
                user_agent: Some("Player/2".into()),
                referrer: None,
            },
            IptvChannelInput {
                tvg_id: "".into(),
                name: "Local Cam HD".into(),
                group_name: "Cams".into(),
                logo: "".into(),
                url: "http://stream/cam1.ts".into(),
                user_agent: None,
                referrer: None,
            },
            IptvChannelInput {
                tvg_id: "news.us".into(),
                name: "News".into(),
                group_name: "News".into(),
                logo: "".into(),
                url: "https://stream/news.m3u8".into(),
                user_agent: None,
                referrer: None,
            },
        ];
        db.iptv_replace_channels(src.id, &updated, 2000).unwrap();

        let (after, total) = db.iptv_channels(v1, &IptvChannelFilter::default()).unwrap();
        assert_eq!(total, 3);
        assert_eq!(after.len(), 3);
        assert_eq!(after[0].id, bbc_id, "matched by tvg_id kept ID");
        assert_eq!(after[0].name, "BBC One HD");
        assert_eq!(after[0].url, "https://stream/new-bbc1.m3u8");
        assert!(after[0].favorite, "v1 favorite survived URL change");

        assert_eq!(after[1].id, cam_id, "matched by url kept ID");
        assert_eq!(after[1].name, "Local Cam HD");
        assert!(after[1].favorite, "v1 favorite survived rename");

        assert!(!after[2].favorite);
        assert_eq!(db.iptv_channel(v1, gone_id).unwrap(), None, "removed channel deleted");

        // EPG now/next lookup
        db.iptv_replace_epg(src.id, &[
            IptvEpgProgram { channel_tvg_id: "bbc1.uk".into(), start: 900, stop: 1100, title: "Now Show".into(), description: "Live".into() },
            IptvEpgProgram { channel_tvg_id: "bbc1.uk".into(), start: 1100, stop: 1200, title: "Next Show".into(), description: "Later".into() },
        ]).unwrap();
        let epg = db.iptv_epg_now_next(1000).unwrap();
        let (now, next) = epg.get(&(src.id, "bbc1.uk".into())).unwrap();
        assert_eq!(now.as_ref().unwrap().title, "Now Show");
        assert_eq!(next.as_ref().unwrap().title, "Next Show");

        // Deleting viewer cascades their favorites without affecting other viewers.
        db.delete_viewer(v2).unwrap();
        assert!(db.iptv_channel(v1, bbc_id).unwrap().unwrap().favorite);

        // Deleting source cascades channels, EPG, and favorites.
        assert!(db.delete_iptv_source(src.id).unwrap());
        assert!(db.iptv_channels(v1, &IptvChannelFilter::default()).unwrap().0.is_empty());
        assert!(db.iptv_epg_now_next(1000).unwrap().is_empty());
    }

    #[test]
    fn migrating_old_viewers_adds_libraries_scoped_and_update_preserves_or_scopes() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE viewers (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE COLLATE NOCASE, secret TEXT, owner INTEGER NOT NULL DEFAULT 0);
             INSERT INTO viewers VALUES (1, 'Owner', 'hash', 1);
             INSERT INTO viewers VALUES (2, 'Kid', NULL, 0);",
        )
        .unwrap();
        migrate(&conn).unwrap();
        migrate(&conn).unwrap();
        let db = Db(Arc::new(Mutex::new(conn)));

        let owner = db.viewer(1).unwrap().unwrap();
        assert!(owner.owner && !owner.libraries_scoped && owner.libraries.is_empty());

        // Updating name without libraries keeps libraries_scoped = false.
        db.update_viewer(1, "Boss", None, None).unwrap();
        let owner = db.viewer(1).unwrap().unwrap();
        assert_eq!((owner.name.as_str(), owner.libraries_scoped), ("Boss", false));

        // Updating with explicit libraries sets libraries_scoped = true.
        db.update_viewer(1, "Boss", None, Some(&["Music".into()])).unwrap();
        let owner = db.viewer(1).unwrap().unwrap();
        assert!(owner.libraries_scoped);
        assert_eq!(owner.libraries, ["Music"]);

        // Updating name without libraries preserves existing selection.
        db.update_viewer(1, "Chief", None, None).unwrap();
        let owner = db.viewer(1).unwrap().unwrap();
        assert_eq!((owner.name.as_str(), owner.libraries_scoped), ("Chief", true));
        assert_eq!(owner.libraries, ["Music"]);

        // Passing an empty slice explicitly clears folders while keeping libraries_scoped = true.
        db.update_viewer(1, "Chief", None, Some(&[])).unwrap();
        let owner = db.viewer(1).unwrap().unwrap();
        assert!(owner.libraries_scoped && owner.libraries.is_empty());
    }
}

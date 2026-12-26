use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;

use crate::probe::MediaInfo;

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
    artist TEXT,
    album TEXT,
    disc INTEGER,
    track INTEGER,
    duration REAL NOT NULL,
    info TEXT NOT NULL,          -- MediaInfo as JSON
    keyframes TEXT               -- JSON array, filled on first remux
);
CREATE INDEX IF NOT EXISTS items_library ON items(library);
CREATE TABLE IF NOT EXISTS progress (
    item_id INTEGER PRIMARY KEY,
    position REAL NOT NULL,      -- seconds; 0 when not started or finished
    watched INTEGER NOT NULL,
    updated INTEGER NOT NULL     -- unix seconds
);
";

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
    pub artist: Option<String>,
    pub album: Option<String>,
    pub disc: Option<i64>,
    pub track: Option<i64>,
    pub duration: f64,
    #[serde(skip)]
    pub info: MediaInfo,
    /// Where playback stopped, in seconds.
    pub position: f64,
    pub watched: bool,
}

const COLUMNS: &str = "items.id, library, kind, path, mtime, size, title, year, show, season, episode, artist, album, disc, track, duration, info, coalesce(p.position, 0), coalesce(p.watched, 0)";
const FROM: &str = "items LEFT JOIN progress p ON p.item_id = items.id";

fn row(r: &Row) -> rusqlite::Result<Item> {
    let info: String = r.get(16)?;
    Ok(Item {
        id: r.get(0)?,
        library: r.get(1)?,
        kind: r.get(2)?,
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
        info: serde_json::from_str(&info).unwrap_or_default(),
        position: r.get(17)?,
        watched: r.get(18)?,
    })
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self(Arc::new(Mutex::new(conn))))
    }

    #[cfg(test)]
    pub fn memory() -> Self {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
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
            "INSERT INTO items (library, kind, path, mtime, size, title, year, show, season, episode, artist, album, disc, track, duration, info)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
             ON CONFLICT(path) DO UPDATE SET library=excluded.library, kind=excluded.kind, mtime=excluded.mtime,
               size=excluded.size, title=excluded.title, year=excluded.year, show=excluded.show, season=excluded.season,
               episode=excluded.episode, artist=excluded.artist, album=excluded.album, disc=excluded.disc,
               track=excluded.track, duration=excluded.duration, info=excluded.info, keyframes=NULL",
            params![
                it.library, it.kind, it.path, it.mtime, it.size, it.title, it.year, it.show, it.season, it.episode,
                it.artist, it.album, it.disc, it.track, it.duration, serde_json::to_string(&it.info)?
            ],
        )?;
        Ok(())
    }

    pub fn remove_paths(&self, paths: &[String]) -> Result<()> {
        let conn = self.conn();
        let mut st = conn.prepare("DELETE FROM items WHERE path = ?1")?;
        for p in paths {
            st.execute([p])?;
        }
        conn.execute("DELETE FROM progress WHERE item_id NOT IN (SELECT id FROM items)", [])?;
        Ok(())
    }

    pub fn item(&self, id: i64) -> Result<Option<Item>> {
        let conn = self.conn();
        Ok(conn
            .query_row(&format!("SELECT {COLUMNS} FROM {FROM} WHERE items.id = ?1"), [id], row)
            .optional()?)
    }

    pub fn items(&self, library: &str) -> Result<Vec<Item>> {
        let conn = self.conn();
        let mut st = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM {FROM} WHERE library = ?1
             ORDER BY coalesce(show, artist, ''), coalesce(album, ''), season, episode, disc, track, title COLLATE NOCASE"
        ))?;
        let rows = st.query_map([library], row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Records where playback stopped. The last 8% (the credits) counts as
    /// watched and starts over next time.
    pub fn set_progress(&self, id: i64, position: f64, duration: f64) -> Result<()> {
        let finished = duration > 0.0 && position >= duration * 0.92;
        let conn = self.conn();
        if finished {
            conn.execute(
                "INSERT INTO progress (item_id, position, watched, updated) VALUES (?1, 0, 1, unixepoch())
                 ON CONFLICT(item_id) DO UPDATE SET position = 0, watched = 1, updated = unixepoch()",
                [id],
            )?;
        } else if position >= 10.0 {
            conn.execute(
                "INSERT INTO progress (item_id, position, watched, updated) VALUES (?1, ?2, 0, unixepoch())
                 ON CONFLICT(item_id) DO UPDATE SET position = ?2, updated = unixepoch()",
                params![id, position],
            )?;
        }
        Ok(())
    }

    pub fn set_watched(&self, id: i64, watched: bool) -> Result<()> {
        self.conn().execute(
            "INSERT INTO progress (item_id, position, watched, updated) VALUES (?1, 0, ?2, unixepoch())
             ON CONFLICT(item_id) DO UPDATE SET position = 0, watched = ?2, updated = unixepoch()",
            params![id, watched],
        )?;
        Ok(())
    }

    /// Videos to pick up again, most recent first: ones stopped part-way, and
    /// the next unwatched episode of each show whose last-played episode was finished.
    pub fn continue_watching(&self, limit: usize) -> Result<Vec<Item>> {
        let conn = self.conn();
        let mut st = conn.prepare(&format!(
            "SELECT {COLUMNS}, p.updated FROM {FROM} WHERE p.item_id IS NOT NULL AND kind != 'track' ORDER BY p.updated DESC"
        ))?;
        let recent: Vec<(Item, i64)> = st
            .query_map([], |r| Ok((row(r)?, r.get(19)?)))?
            .collect::<rusqlite::Result<_>>()?;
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
                    "SELECT {COLUMNS} FROM {FROM} WHERE library = ?1 AND show = ?2 AND coalesce(p.watched, 0) = 0
                       AND (coalesce(season, 0), coalesce(episode, 0)) > (?3, ?4)
                     ORDER BY coalesce(season, 0), coalesce(episode, 0) LIMIT 1"
                ))?;
                let found = next
                    .query_row(params![it.library, show, it.season.unwrap_or(0), it.episode.unwrap_or(0)], row)
                    .optional()?;
                out.extend(found);
            }
        }
        Ok(out)
    }

    /// Items whose title, show, artist or album contains `query`.
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<Item>> {
        let pattern = format!("%{}%", query.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
        let conn = self.conn();
        let mut st = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM {FROM}
             WHERE title LIKE ?1 ESCAPE '\\' OR show LIKE ?1 ESCAPE '\\' OR artist LIKE ?1 ESCAPE '\\' OR album LIKE ?1 ESCAPE '\\'
             ORDER BY (title LIKE ?1 ESCAPE '\\') DESC, title COLLATE NOCASE LIMIT ?2"
        ))?;
        let rows = st.query_map(params![pattern, limit as i64], row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn keyframes(&self, id: i64) -> Result<Option<Vec<f64>>> {
        let json: Option<String> = self
            .conn()
            .query_row("SELECT keyframes FROM items WHERE id = ?1", [id], |r| r.get(0))
            .optional()?
            .flatten();
        Ok(json.and_then(|j| serde_json::from_str(&j).ok()))
    }

    pub fn set_keyframes(&self, id: i64, times: &[f64]) -> Result<()> {
        self.conn().execute(
            "UPDATE items SET keyframes = ?2 WHERE id = ?1",
            params![id, serde_json::to_string(times)?],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upsert_keeps_id_and_clears_keyframes() {
        let db = Db::memory();
        let mut it = Item { library: "M".into(), kind: "movie".into(), path: "/a.mkv".into(), title: "A".into(), ..Default::default() };
        db.upsert(&it).unwrap();
        let id = db.items("M").unwrap()[0].id;
        db.set_keyframes(id, &[0.0, 2.0]).unwrap();
        it.title = "A2".into();
        db.upsert(&it).unwrap();
        let got = db.item(id).unwrap().unwrap();
        assert_eq!(got.title, "A2");
        assert_eq!(db.keyframes(id).unwrap(), None);
        db.remove_paths(&["/a.mkv".into()]).unwrap();
        assert!(db.items("M").unwrap().is_empty());
    }

    fn episode(db: &Db, season: i64, episode: i64) -> i64 {
        db.upsert(&Item {
            library: "TV".into(), kind: "episode".into(), path: format!("/s{season}e{episode}.mkv"),
            title: format!("E{episode}"), show: Some("Show".into()), season: Some(season), episode: Some(episode),
            duration: 1000.0, ..Default::default()
        }).unwrap();
        db.items("TV").unwrap().into_iter().find(|i| i.season == Some(season) && i.episode == Some(episode)).unwrap().id
    }

    #[test]
    fn progress_and_continue_watching() {
        let db = Db::memory();
        let e1 = episode(&db, 1, 1);
        let e2 = episode(&db, 1, 2);
        let e3 = episode(&db, 2, 1);
        assert!(db.continue_watching(10).unwrap().is_empty());

        db.set_progress(e1, 5.0, 1000.0).unwrap();
        assert!(db.continue_watching(10).unwrap().is_empty(), "a few seconds is not progress");

        db.set_progress(e1, 300.0, 1000.0).unwrap();
        let got = db.continue_watching(10).unwrap();
        assert_eq!((got[0].id, got[0].position, got[0].watched), (e1, 300.0, false));

        db.set_progress(e1, 950.0, 1000.0).unwrap();
        let it = db.item(e1).unwrap().unwrap();
        assert_eq!((it.position, it.watched), (0.0, true));
        assert_eq!(db.continue_watching(10).unwrap().iter().map(|i| i.id).collect::<Vec<_>>(), [e2]);

        db.set_watched(e2, true).unwrap();
        assert_eq!(db.continue_watching(10).unwrap().iter().map(|i| i.id).collect::<Vec<_>>(), [e3], "crosses into the next season");

        db.set_watched(e3, true).unwrap();
        assert!(db.continue_watching(10).unwrap().is_empty(), "show finished");

        let short = episode(&db, 3, 1);
        db.conn().execute("UPDATE items SET duration = 90 WHERE id = ?1", [short]).unwrap();
        db.set_progress(short, 40.0, 90.0).unwrap();
        let it = db.item(short).unwrap().unwrap();
        assert_eq!((it.position, it.watched), (40.0, false), "a short video isn't done halfway");
        db.set_watched(short, false).unwrap();

        db.set_watched(e2, false).unwrap();
        db.remove_paths(&["/s1e2.mkv".into()]).unwrap();
        let left: i64 = db.conn().query_row("SELECT count(*) FROM progress", [], |r| r.get(0)).unwrap();
        assert_eq!(left, 3, "progress of removed items goes too");
    }

    #[test]
    fn search_matches_fields_and_escapes_wildcards() {
        let db = Db::memory();
        for (path, title, artist) in [("/a", "Blue Train", Some("John Coltrane")), ("/b", "100% Pure", None), ("/c", "Giant Steps", Some("John Coltrane")), ("/d", "Above", Some("Blue Mitchell"))] {
            db.upsert(&Item { library: "L".into(), kind: "track".into(), path: path.into(), title: title.into(), artist: artist.map(Into::into), ..Default::default() }).unwrap();
        }
        let titles = |q: &str| db.search(q, 10).unwrap().into_iter().map(|i| i.title).collect::<Vec<_>>();
        assert_eq!(titles("coltrane"), ["Blue Train", "Giant Steps"]);
        assert_eq!(titles("blue"), ["Blue Train", "Above"], "title matches before artist matches");
        assert_eq!(titles("mitchell blue"), Vec::<String>::new());
        assert_eq!(titles("blue t"), ["Blue Train"]);
        assert_eq!(titles("0%"), ["100% Pure"]);
        assert!(titles("%").len() == 1);
    }
}

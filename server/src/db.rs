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
}

const COLUMNS: &str = "id, library, kind, path, mtime, size, title, year, show, season, episode, artist, album, disc, track, duration, info";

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
        Ok(())
    }

    pub fn item(&self, id: i64) -> Result<Option<Item>> {
        let conn = self.conn();
        Ok(conn
            .query_row(&format!("SELECT {COLUMNS} FROM items WHERE id = ?1"), [id], row)
            .optional()?)
    }

    pub fn items(&self, library: &str) -> Result<Vec<Item>> {
        let conn = self.conn();
        let mut st = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM items WHERE library = ?1
             ORDER BY coalesce(show, artist, ''), coalesce(album, ''), season, episode, disc, track, title COLLATE NOCASE"
        ))?;
        let rows = st.query_map([library], row)?;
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
}

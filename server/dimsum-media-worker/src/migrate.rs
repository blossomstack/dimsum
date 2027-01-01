//! One-shot copy of a native server's SQLite database into the Postgres schema
//! (`dimsum-media-worker migrate --from-sqlite dimsum.db --postgres-url …`).
//!
//! The SQLite file is opened read-only. The target must be empty: the copy runs in one
//! transaction, so a failed run leaves nothing behind and can simply be run again. Row ids
//! are kept (sessions, progress and favorites point at them) and the id sequences are moved
//! past them. Ends with a row-count check per table.

use std::path::Path;

use anyhow::{Context, Result, bail};
use dimsum_core::pg::{PgBackend, PgExec, PgStore, SqlValue};
use rusqlite::types::Value;
use rusqlite::{Connection, OpenFlags};

/// How a SQLite column maps onto its Postgres column.
#[derive(Clone, Copy)]
enum Ty {
    Int,
    Float,
    /// 0/1 in SQLite, BOOLEAN in Postgres.
    Bool,
    Text,
}

use Ty::*;

struct Table {
    name: &'static str,
    cols: &'static [(&'static str, Ty)],
    /// Has a BIGSERIAL `id` that is copied, so its sequence must move past it.
    serial_id: bool,
}

/// In dependency order (parents before children).
const TABLES: &[Table] = &[
    Table {
        name: "items",
        cols: &[
            ("id", Int),
            ("library", Text),
            ("kind", Text),
            ("path", Text),
            ("mtime", Int),
            ("size", Int),
            ("title", Text),
            ("year", Int),
            ("show", Text),
            ("season", Int),
            ("episode", Int),
            ("artist", Text),
            ("album", Text),
            ("disc", Int),
            ("track", Int),
            ("duration", Float),
            ("info", Text),
            ("keyframes", Text),
            ("album_artist", Text),
            ("release_date", Text),
            ("genre", Text),
            ("label", Text),
            ("composer", Text),
            ("added", Int),
        ],
        serial_id: true,
    },
    Table {
        name: "viewers",
        cols: &[("id", Int), ("name", Text), ("secret", Text), ("owner", Bool), ("libraries_scoped", Bool)],
        serial_id: true,
    },
    Table { name: "viewer_libraries", cols: &[("viewer_id", Int), ("library", Text)], serial_id: false },
    Table { name: "sessions", cols: &[("token", Text), ("viewer_id", Int), ("created", Int)], serial_id: false },
    Table {
        name: "watch",
        cols: &[("viewer_id", Int), ("item_id", Int), ("position", Float), ("watched", Bool), ("updated", Int)],
        serial_id: false,
    },
    Table {
        name: "favorites",
        cols: &[
            ("viewer_id", Int),
            ("kind", Text),
            ("item_id", Int),
            ("library", Text),
            ("artist", Text),
            ("name", Text),
            ("added", Int),
        ],
        serial_id: false,
    },
    Table {
        name: "iptv_sources",
        cols: &[
            ("id", Int),
            ("name", Text),
            ("url", Text),
            ("epg_url", Text),
            ("refresh_secs", Int),
            ("enabled", Bool),
            ("last_refreshed", Int),
            ("last_error", Text),
            ("created_at", Int),
        ],
        serial_id: true,
    },
    Table {
        name: "iptv_channels",
        cols: &[
            ("id", Int),
            ("source_id", Int),
            ("tvg_id", Text),
            ("name", Text),
            ("group_name", Text),
            ("logo", Text),
            ("url", Text),
            ("user_agent", Text),
            ("referrer", Text),
            ("position", Int),
            ("updated_at", Int),
        ],
        serial_id: true,
    },
    Table {
        name: "iptv_epg",
        cols: &[
            ("source_id", Int),
            ("channel_tvg_id", Text),
            ("start", Int),
            ("stop", Int),
            ("title", Text),
            ("description", Text),
        ],
        serial_id: false,
    },
    Table {
        name: "iptv_favorites",
        cols: &[("viewer_id", Int), ("channel_id", Int), ("added", Int)],
        serial_id: false,
    },
    Table { name: "meta", cols: &[("key", Text), ("value", Text)], serial_id: false },
];

/// Rows per INSERT; keeps the widest table (items) well under Postgres' 65535 parameters.
const BATCH: usize = 500;

/// Per table: rows in SQLite and rows in Postgres after the copy.
#[derive(Debug, Clone, PartialEq)]
pub struct Count {
    pub table: &'static str,
    pub sqlite: i64,
    pub postgres: i64,
}

/// Rewrites the leading `from` of an item path to `to`, on whole path segments, so a catalog
/// keeps its ids (and the progress and favorites on them) when media is mounted elsewhere.
/// The first matching mapping wins.
pub fn map_path(path: &str, maps: &[(String, String)]) -> String {
    for (from, to) in maps {
        let from = from.trim_end_matches('/');
        if let Some(rest) = path.strip_prefix(from)
            && (rest.is_empty() || rest.starts_with('/'))
        {
            return format!("{}{rest}", to.trim_end_matches('/'));
        }
    }
    path.to_string()
}

/// Copies `sqlite` into `pg` (schema created if missing), rewriting item paths with
/// [`map_path`], and checks row counts.
pub fn run<B: PgBackend>(sqlite: &Path, pg: &PgStore<B>, maps: &[(String, String)]) -> Result<Vec<Count>> {
    let src = Connection::open_with_flags(sqlite, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .with_context(|| format!("opening {} read-only", sqlite.display()))?;
    pg.migrate()?;
    let db = pg.backend();

    for t in TABLES {
        if count_pg(db, t.name)? > 0 {
            bail!("target table {} is not empty; migrate only into a fresh database", t.name);
        }
    }

    // The native server keeps the catalog version in `PRAGMA user_version`; Postgres keeps it in meta.
    let catalog_version: i64 = src.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let has_catalog_meta = has_table(&src, "meta")?
        && src.query_row("SELECT EXISTS (SELECT 1 FROM meta WHERE key = 'catalog_version')", [], |r| r.get(0))?;
    let add_catalog_meta = catalog_version > 0 && !has_catalog_meta;

    let mut expected = Vec::new();
    db.in_tx(|tx| {
        for t in TABLES {
            let n = copy(&src, tx, t, maps).with_context(|| format!("copying {}", t.name))?;
            expected.push((t.name, n));
            if t.serial_id {
                tx.query(
                    &format!(
                        "SELECT setval(pg_get_serial_sequence('{0}', 'id'), COALESCE((SELECT MAX(id) FROM {0}), 0) + 1, false)",
                        t.name
                    ),
                    &[],
                )?;
            }
        }
        if add_catalog_meta {
            tx.execute(
                "INSERT INTO meta (key, value) VALUES ('catalog_version', $1)",
                &[catalog_version.to_string().into()],
            )?;
        }
        Ok(())
    })?;

    let mut counts = Vec::new();
    for (table, sqlite) in expected {
        let postgres = count_pg(db, table)?;
        let want = sqlite + i64::from(table == "meta" && add_catalog_meta);
        if postgres != want {
            bail!("row count mismatch in {table}: sqlite {sqlite}, postgres {postgres}");
        }
        counts.push(Count { table, sqlite, postgres });
    }
    Ok(counts)
}

fn count_pg(db: &dyn PgExec, table: &str) -> Result<i64> {
    let rows = db.query(&format!("SELECT COUNT(*) FROM {table}"), &[])?;
    match rows.first().and_then(|r| r.first()) {
        Some(SqlValue::Int64(n)) => Ok(*n),
        other => bail!("unexpected COUNT(*) result for {table}: {other:?}"),
    }
}

/// Servers from before a table existed (e.g. `meta`) have nothing to copy for it.
fn has_table(src: &Connection, name: &str) -> Result<bool> {
    Ok(src.query_row("SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)", [name], |r| r.get(0))?)
}

fn copy(src: &Connection, tx: &dyn PgExec, t: &Table, maps: &[(String, String)]) -> Result<i64> {
    if !has_table(src, t.name)? {
        return Ok(0);
    }
    let names: Vec<&str> = t.cols.iter().map(|(n, _)| *n).collect();
    let list = names.join(", ");
    let order = if t.serial_id { " ORDER BY id" } else { "" };
    let mut st = src.prepare(&format!("SELECT {list} FROM {}{order}", t.name))?;
    let mut rows = st.query([])?;
    let mut batch: Vec<SqlValue> = Vec::new();
    let mut total = 0i64;
    let mut pending = 0usize;
    while let Some(row) = rows.next()? {
        for (i, (col, ty)) in t.cols.iter().enumerate() {
            let mut v: Value = row.get(i)?;
            if let (("items", "path"), Value::Text(p)) = ((t.name, *col), &v) {
                v = Value::Text(map_path(p, maps));
            }
            batch.push(convert(v, *ty).with_context(|| format!("{}.{col}", t.name))?);
        }
        pending += 1;
        total += 1;
        if pending == BATCH {
            insert(tx, t, &list, pending, &batch)?;
            batch.clear();
            pending = 0;
        }
    }
    if pending > 0 {
        insert(tx, t, &list, pending, &batch)?;
    }
    Ok(total)
}

fn insert(tx: &dyn PgExec, t: &Table, list: &str, rows: usize, params: &[SqlValue]) -> Result<()> {
    let width = t.cols.len();
    let values: Vec<String> = (0..rows)
        .map(|r| {
            let ps: Vec<String> = (1..=width).map(|c| format!("${}", r * width + c)).collect();
            format!("({})", ps.join(", "))
        })
        .collect();
    tx.execute(&format!("INSERT INTO {} ({list}) VALUES {}", t.name, values.join(", ")), params)?;
    Ok(())
}

fn convert(v: Value, ty: Ty) -> Result<SqlValue> {
    Ok(match (v, ty) {
        (Value::Null, _) => SqlValue::Null,
        (Value::Integer(n), Int) => SqlValue::Int64(n),
        (Value::Integer(n), Float) => SqlValue::Float64(n as f64),
        (Value::Real(f), Float) => SqlValue::Float64(f),
        (Value::Integer(n), Bool) => SqlValue::Bool(n != 0),
        (Value::Text(s), Text) => SqlValue::Text(s),
        (Value::Integer(n), Text) => SqlValue::Text(n.to_string()),
        (v, _) => bail!("unexpected SQLite value {v:?}"),
    })
}

#[cfg(test)]
mod tests {
    use super::map_path;

    #[test]
    fn maps_path_prefixes_on_whole_segments() {
        let maps = [
            ("/media/videos".to_string(), "/srv/dimsum/media/videos".to_string()),
            ("/media/".to_string(), "/srv/dimsum/media/".to_string()),
        ];
        assert_eq!(map_path("/media/videos/A/a.mkv", &maps), "/srv/dimsum/media/videos/A/a.mkv");
        assert_eq!(map_path("/media/music/x.flac", &maps), "/srv/dimsum/media/music/x.flac");
        assert_eq!(map_path("/mediax/y.mkv", &maps), "/mediax/y.mkv", "not a segment match");
        assert_eq!(map_path("/other/z.mkv", &maps), "/other/z.mkv");
        assert_eq!(map_path("/a/b", &[]), "/a/b");
    }
}

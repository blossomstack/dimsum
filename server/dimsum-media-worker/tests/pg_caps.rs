//! Request-path queries of `PgStore` stay within wisp's per-query result caps
//! (`postgres.max_rows`, `max_result_kb`) with realistic data volumes.
//!
//! Runs when `DIMSUM_TEST_POSTGRES_URL` is set (CI's Postgres service container), in a
//! database of its own so it can't race `pg_store.rs`; skips cleanly otherwise.

use std::collections::HashMap;
use std::sync::Mutex;

use anyhow::{Result, bail};
use dimsum_core::db::{IptvChannelFilter, IptvChannelInput, IptvEpgNowNextMap, IptvEpgProgram, IptvNext, IptvNow, Item, Store};
use dimsum_core::pg::{PgBackend, PgExec, PgStore, SqlRow, SqlValue};
use dimsum_media_worker::pg::NativePg;

const DB: &str = "dimsum_caps_test";
/// Much smaller than homelab's (100000 rows, 64 MiB), so the test data is small enough to
/// seed quickly yet far larger than any single query may return.
const MAX_ROWS: usize = 5_000;
const MAX_BYTES: usize = 192 * 1024;

/// A backend that fails any result over the caps, like wisp's `ResultTooLarge`, and
/// remembers the largest result it returned.
struct Capped {
    inner: NativePg,
    largest: Mutex<(usize, usize)>,
}

fn row_bytes(row: &SqlRow) -> usize {
    row.iter()
        .map(|v| match v {
            SqlValue::Null => 0,
            SqlValue::Bool(_) => 1,
            SqlValue::Int32(_) => 4,
            SqlValue::Int64(_) | SqlValue::Float64(_) | SqlValue::Timestamp(_) => 8,
            SqlValue::Text(s) => s.len(),
            SqlValue::Bytes(b) => b.len(),
        })
        .sum()
}

impl Capped {
    fn check(&self, rows: Vec<SqlRow>) -> Result<Vec<SqlRow>> {
        let bytes: usize = rows.iter().map(row_bytes).sum();
        if rows.len() > MAX_ROWS || bytes > MAX_BYTES {
            bail!("ResultTooLarge: {} rows, {bytes} bytes", rows.len());
        }
        let mut largest = self.largest.lock().unwrap();
        largest.0 = largest.0.max(rows.len());
        largest.1 = largest.1.max(bytes);
        Ok(rows)
    }

    /// The largest result (rows, bytes) since the last call.
    fn take_largest(&self) -> (usize, usize) {
        std::mem::take(&mut *self.largest.lock().unwrap())
    }
}

struct CappedTx<'a> {
    tx: &'a dyn PgExec,
    caps: &'a Capped,
}

impl PgExec for CappedTx<'_> {
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<SqlRow>> {
        self.caps.check(self.tx.query(sql, params)?)
    }

    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<u64> {
        self.tx.execute(sql, params)
    }
}

impl PgExec for Capped {
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<SqlRow>> {
        self.check(self.inner.query(sql, params)?)
    }

    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<u64> {
        self.inner.execute(sql, params)
    }
}

impl PgBackend for Capped {
    fn in_tx<T>(&self, f: impl FnOnce(&dyn PgExec) -> Result<T>) -> Result<T> {
        self.inner.in_tx(|tx| f(&CappedTx { tx, caps: self }))
    }
}

fn store() -> Option<PgStore<Capped>> {
    let url = std::env::var("DIMSUM_TEST_POSTGRES_URL").ok()?;
    let url = url.trim();
    if url.is_empty() {
        return None;
    }
    let admin = NativePg::connect(url).expect("connect postgres");
    admin.execute(&format!("DROP DATABASE IF EXISTS {DB}"), &[]).unwrap();
    admin.execute(&format!("CREATE DATABASE {DB}"), &[]).unwrap();
    let (base, _) = url.rsplit_once('/').expect("postgres url with a database");
    let inner = NativePg::connect(&format!("{base}/{DB}")).expect("connect test db");
    let store = PgStore::new(Capped { inner, largest: Mutex::new((0, 0)) });
    store.migrate().expect("migrate");
    Some(store)
}

const T0: i64 = 1_700_000_000;
const SLOT: i64 = 1_800;
const CHANNELS: usize = 1_200;
const EPG_CHANNELS: usize = 40;
const PROGRAMMES: i64 = 150;

fn channel(i: usize) -> IptvChannelInput {
    IptvChannelInput {
        tvg_id: if i == 7 { String::new() } else { format!("ch{i:04}") },
        name: format!("Channel {i:04} HD (1080p) [Not 24/7]"),
        group_name: if i % 3 == 0 { "News;Sports".into() } else { "Entertainment|Movies".into() },
        logo: format!("https://logos.example.com/channels/{i:04}/logo-dark-512x512.png"),
        url: format!("https://streams.example.com/live/channel-{i:04}/index.m3u8?region=eu&quality=best"),
        user_agent: Some("Mozilla/5.0 (Dimsum test)".into()),
        referrer: None,
    }
}

/// Six thousand programmes over 40 channels, each with a ~200-byte description, plus
/// some edge cases: overlapping programmes (ch0001), a gap at `now` (ch0002), and
/// a guide that has run out (ch0003).
fn programmes(now: i64) -> Vec<IptvEpgProgram> {
    let mut out = Vec::new();
    for c in 0..EPG_CHANNELS {
        let tvg = format!("ch{c:04}");
        for k in 0..PROGRAMMES {
            let start = T0 + c as i64 * 60 + k * SLOT;
            let stop = start + SLOT;
            if c == 2 && start <= now && stop > now {
                continue;
            }
            if c == 3 && stop > now {
                continue;
            }
            out.push(IptvEpgProgram {
                channel_tvg_id: tvg.clone(),
                start,
                stop,
                title: format!("Programme {k} on {tvg}"),
                description: format!("{k}: {}", "A long description of tonight's programme. ".repeat(5)),
            });
        }
    }
    // Started before the regular slot on air, so it is the one "on now".
    out.push(IptvEpgProgram {
        channel_tvg_id: "ch0001".into(),
        start: now - 3 * SLOT,
        stop: now + 3 * SLOT,
        title: "Marathon".into(),
        description: "All day".into(),
    });
    out
}

/// The original in-memory now/next rule, over every programme.
fn expected(now: i64, source: i64, progs: &[IptvEpgProgram], keys: &[(i64, String)]) -> IptvEpgNowNextMap {
    let mut sorted: Vec<&IptvEpgProgram> = progs.iter().filter(|p| p.stop > now).collect();
    sorted.sort_by(|a, b| (&a.channel_tvg_id, a.start, a.stop, &a.title).cmp(&(&b.channel_tvg_id, b.start, b.stop, &b.title)));
    let mut map = IptvEpgNowNextMap::new();
    for p in sorted {
        let key = (source, p.channel_tvg_id.clone());
        if !keys.contains(&key) {
            continue;
        }
        let entry = map.entry(key).or_insert((None, None));
        if p.start <= now {
            if entry.0.is_none() {
                entry.0 = Some(IptvNow { title: p.title.clone(), description: p.description.clone(), start: p.start, stop: p.stop });
            }
        } else if entry.1.is_none() {
            entry.1 = Some(IptvNext { title: p.title.clone(), start: p.start, stop: p.stop });
        }
    }
    map
}

#[test]
fn request_queries_stay_under_wisp_caps() {
    let Some(db) = store() else {
        eprintln!("skipping request_queries_stay_under_wisp_caps (DIMSUM_TEST_POSTGRES_URL not set)");
        return;
    };
    let caps = db.backend();
    let now = T0 + 100 * SLOT + 900;

    let src = db.create_iptv_source("Big", "https://example.com/big.m3u", None, 21_600).unwrap();
    let inputs: Vec<IptvChannelInput> = (0..CHANNELS).map(channel).collect();
    db.iptv_replace_channels(src.id, &inputs, T0).unwrap();
    let progs = programmes(now);
    assert!(progs.len() > 5_000, "realistic EPG volume");
    db.iptv_replace_epg(src.id, &progs).unwrap();
    // A second source with the same tvg id: guides are per source.
    let other = db.create_iptv_source("Other", "https://example.com/other.m3u", None, 21_600).unwrap();
    db.iptv_replace_channels(other.id, &[channel(0)], T0).unwrap();
    db.iptv_replace_epg(
        other.id,
        &[IptvEpgProgram { channel_tvg_id: "ch0000".into(), start: now - 10, stop: now + 10, title: "Elsewhere".into(), description: String::new() }],
    )
    .unwrap();

    // The data really is over the caps: the old whole-table read fails.
    assert!(
        caps.query("SELECT source_id, channel_tvg_id, start, stop, title, description FROM iptv_epg WHERE stop > $1", &[now.into()])
            .is_err(),
        "the EPG alone exceeds the caps"
    );
    assert!(
        caps.query("SELECT id, source_id, tvg_id, name, group_name, logo, url, user_agent, referrer FROM iptv_channels", &[]).is_err(),
        "full channel rows exceed the caps"
    );
    caps.take_largest();

    // The Live TV request: a page of channels, then now/next for that page.
    let filter = IptvChannelFilter { source_id: Some(src.id), limit: Some(50), ..Default::default() };
    let (page, total) = db.iptv_channels(1, &filter).unwrap();
    assert_eq!(total, CHANNELS);
    assert_eq!(page.len(), 50);
    assert_eq!(page[0].tvg_id, "ch0000");
    let keys: Vec<(i64, String)> = page.iter().map(|c| (c.source_id, c.tvg_id.clone())).collect();
    let epg = db.iptv_epg_now_next(now, &keys).unwrap();
    let (rows, bytes) = caps.take_largest();
    assert!(rows <= CHANNELS + 1, "one id/group row per channel at most, got {rows}");
    assert!(bytes <= 64 * 1024, "largest result {bytes} bytes");

    assert_eq!(epg, expected(now, src.id, &progs, &keys), "now/next match the full-scan rule");
    assert_eq!(epg.len(), EPG_CHANNELS - 2, "ch0003 has nothing left; ch0007 has no tvg id");
    let get = |tvg: &str| epg.get(&(src.id, tvg.to_string())).unwrap();
    assert_eq!(get("ch0001").0.as_ref().unwrap().title, "Marathon");
    assert!(get("ch0002").0.is_none() && get("ch0002").1.is_some(), "a gap: nothing on, something next");
    assert!(!epg.contains_key(&(src.id, "ch0003".into())));
    assert_eq!(get("ch0000").0.as_ref().unwrap().title, "Programme 100 on ch0000");
    assert_eq!(get("ch0000").1.as_ref().unwrap().title, "Programme 101 on ch0000");

    // Only the requested channels are read: at most two programmes each.
    let few: Vec<(i64, String)> = vec![(src.id, "ch0005".into()), (src.id, "ch0006".into()), (other.id, "ch0000".into()), (src.id, String::new())];
    let epg = db.iptv_epg_now_next(now, &few).unwrap();
    let (rows, _) = caps.take_largest();
    assert!(rows <= 2 * 3, "two rows per channel, got {rows}");
    assert_eq!(epg.len(), 3);
    assert_eq!(epg[&(other.id, "ch0000".to_string())].0.as_ref().unwrap().title, "Elsewhere");
    assert!(db.iptv_epg_now_next(now, &[]).unwrap().is_empty());

    // Every channel at once (no limit) still reads in bounded statements.
    let (all, _) = db.iptv_channels(1, &IptvChannelFilter::default()).unwrap();
    assert_eq!(all.len(), CHANNELS + 1);
    let keys: Vec<(i64, String)> = all.iter().map(|c| (c.source_id, c.tvg_id.clone())).collect();
    assert_eq!(db.iptv_epg_now_next(now, &keys).unwrap().len(), EPG_CHANNELS - 1, "38 here plus the other source");
    // Paging and the group filter keep the playlist order.
    let news = IptvChannelFilter { source_id: Some(src.id), group: Some("sports"), limit: Some(10), offset: Some(5), ..Default::default() };
    let (page, total) = db.iptv_channels(1, &news).unwrap();
    assert_eq!(total, CHANNELS / 3);
    let names: Vec<String> = page.iter().map(|c| c.name.clone()).collect();
    let want: Vec<String> = (0..CHANNELS).filter(|i| i % 3 == 0).skip(5).take(10).map(|i| channel(i).name).collect();
    assert_eq!(names, want);
    let (_, total) = db
        .iptv_channels(1, &IptvChannelFilter { limit: Some(10), offset: Some(CHANNELS * 2), ..Default::default() })
        .unwrap();
    assert_eq!(total, CHANNELS + 1, "an offset past the end still counts");

    // Search and Continue Watching read items in batches, not the whole library.
    let viewer = db.create_viewer("Owner", None, true, &[]).unwrap();
    for i in 0..450 {
        db.upsert(&Item {
            library: "Movies".into(),
            kind: "movie".into(),
            path: format!("/srv/dimsum/media/videos/Movie {i:03}.mkv"),
            mtime: T0,
            size: 1,
            title: format!("A Movie {i:03}"),
            duration: 1000.0,
            added: T0,
            ..Default::default()
        })
        .unwrap();
    }
    let ids: HashMap<String, i64> = db.items(viewer, "Movies").unwrap().into_iter().map(|it| (it.title, it.id)).collect();
    for i in 0..300 {
        db.set_progress(viewer, ids[&format!("A Movie {i:03}")], 100.0, 1000.0).unwrap();
    }
    caps.take_largest();

    let found = db.search(viewer, "movie", 100, &|it| !it.title.ends_with('5')).unwrap();
    let want: Vec<String> = (0..450).map(|i| format!("A Movie {i:03}")).filter(|t| !t.ends_with('5')).take(100).collect();
    assert_eq!(found.iter().map(|it| it.title.clone()).collect::<Vec<_>>(), want);
    let cont = db.continue_watching(viewer, 20, &|it| !it.title.ends_with('5')).unwrap();
    assert_eq!(cont.len(), 20);
    let (rows, _) = caps.take_largest();
    assert!(rows <= 200, "batches of at most 200 items, got {rows}");
}

//! SQLite → Postgres migration: seed through the native store, migrate, and read everything
//! back through the Postgres store. Needs `DIMSUM_TEST_POSTGRES_URL` (CI's service container);
//! it creates and drops its own database there.

use dimsum_core::db::{Favorite, IptvChannelFilter, IptvChannelInput, IptvEpgProgram, Item, Store};
use dimsum_core::iptv::Signer;
use dimsum_core::pg::{PgExec, PgStore};
use dimsum_core::probe::{Keyframes, MediaInfo};
use dimsum_media_worker::migrate;
use dimsum_media_worker::pg::NativePg;

use crate::sqlite::Sqlite;

const DB: &str = "dimsum_migrate_test";
const DB_OLD: &str = "dimsum_migrate_old_test";

/// A fresh, empty database next to the one in `DIMSUM_TEST_POSTGRES_URL`.
fn fresh_target(db: &str) -> Option<PgStore<NativePg>> {
    let url = std::env::var("DIMSUM_TEST_POSTGRES_URL").ok()?;
    let url = url.trim();
    if url.is_empty() {
        return None;
    }
    let admin = NativePg::connect(url).expect("connect postgres");
    admin.execute(&format!("DROP DATABASE IF EXISTS {db}"), &[]).unwrap();
    admin.execute(&format!("CREATE DATABASE {db}"), &[]).unwrap();
    let (base, _) = url.rsplit_once('/').expect("postgres url with a database");
    Some(PgStore::new(NativePg::connect(&format!("{base}/{db}")).expect("connect fresh db")))
}

fn item(library: &str, kind: &str, path: &str, title: &str) -> Item {
    Item {
        library: library.into(),
        kind: kind.into(),
        path: path.into(),
        mtime: 1_700_000_000,
        size: 1234,
        title: title.into(),
        duration: 1000.0,
        added: 1_700_000_000,
        ..Default::default()
    }
}

fn channel(tvg: &str, name: &str) -> IptvChannelInput {
    IptvChannelInput {
        tvg_id: tvg.into(),
        name: name.into(),
        group_name: "News".into(),
        logo: format!("https://img/{tvg}.png"),
        url: format!("https://stream/{tvg}.m3u8"),
        user_agent: Some("UA".into()),
        referrer: None,
    }
}

fn sorted<T: std::fmt::Debug>(v: Vec<T>) -> Vec<String> {
    let mut v: Vec<String> = v.iter().map(|x| format!("{x:?}")).collect();
    v.sort();
    v
}

/// Everything a viewer sees of the catalog, for comparing the two stores.
fn snapshot(db: &dyn Store, viewers: &[i64], libraries: &[&str]) -> String {
    let mut out = String::new();
    for v in db.viewers().unwrap() {
        out += &format!("{v:?}\n");
    }
    for &v in viewers {
        for l in libraries {
            out += &format!("{v} {l} {:?}\n", db.items(v, l).unwrap());
        }
        // Seeded within the same second, so compare these as sets.
        out += &format!("favorites {v} {:?}\n", sorted(db.favorites(v).unwrap()));
        out += &format!("continue {v} {:?}\n", sorted(db.continue_watching(v, 20, &|_| true).unwrap()));
        out += &format!("iptv {v} {:?}\n", db.iptv_channels(v, &IptvChannelFilter::default()).unwrap());
    }
    out += &format!("{:?}\n", db.iptv_sources().unwrap());
    let (channels, _) = db.iptv_channels(0, &IptvChannelFilter::default()).unwrap();
    let keys: Vec<_> = channels.iter().map(|c| (c.source_id, c.tvg_id.clone())).collect();
    let mut epg: Vec<_> = db.iptv_epg_now_next(1_700_000_500, &keys).unwrap().into_iter().collect();
    epg.sort_by(|a, b| a.0.cmp(&b.0));
    out += &format!("{epg:?}\n");
    out
}

#[test]
fn sqlite_to_postgres_keeps_everything() {
    let Some(pg) = fresh_target(DB) else {
        eprintln!("skipping sqlite_to_postgres_keeps_everything (DIMSUM_TEST_POSTGRES_URL not set)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("dimsum.db");

    // Seed the native store the way the server fills it.
    let (owner, kid, film, ep1, ep2, track, src, signer) = {
        let sq = Sqlite::open(&path).unwrap();
        sq.set_catalog_version(3).unwrap();
        let signer = Signer::load_or_create(&sq).unwrap();
        let owner = sq.create_viewer("Owner", Some("$argon2id$hash"), true, &[]).unwrap();
        let kid = sq.create_viewer("Kid", Some("$argon2id$pin"), false, &["TV".into(), "Music".into()]).unwrap();
        sq.update_viewer(owner, "Owner", None, Some(&["Films".into(), "TV".into(), "Music".into()])).unwrap();
        sq.add_session("hash-owner", owner).unwrap();
        sq.add_session("hash-kid", kid).unwrap();

        sq.upsert(&Item { year: Some(2016), ..item("Films", "movie", "/m/films/Arrival.mkv", "Arrival") }).unwrap();
        for (s, e) in [(1, 1), (1, 2)] {
            sq.upsert(&Item {
                show: Some("Andor".into()),
                season: Some(s),
                episode: Some(e),
                ..item("TV", "episode", &format!("/m/tv/s{s}e{e}.mkv"), &format!("Episode {e}"))
            })
            .unwrap();
        }
        sq.upsert(&Item {
            artist: Some("Muse".into()),
            album_artist: Some("Muse".into()),
            album: Some("Black Holes".into()),
            release_date: Some("2006-07".into()),
            genre: Some("Rock".into()),
            disc: Some(1),
            track: Some(3),
            ..item("Music", "track", "/m/music/starlight.flac", "Starlight")
        })
        .unwrap();
        let id = |lib: &str, title: &str| sq.items(owner, lib).unwrap().into_iter().find(|i| i.title == title).unwrap().id;
        let (film, ep1, ep2, track) = (id("Films", "Arrival"), id("TV", "Episode 1"), id("TV", "Episode 2"), id("Music", "Starlight"));
        let info = MediaInfo { duration: 7000.5, container: "matroska".into(), ..Default::default() };
        sq.set_info(film, &info).unwrap();
        sq.set_keyframes(film, &Keyframes { times: vec![0.0, 4.5], sizes: vec![10, 20], delay: Some(0.04) }).unwrap();

        sq.set_progress(owner, film, 1234.5, 7000.5).unwrap();
        sq.set_watched(kid, ep1, true).unwrap();
        sq.set_progress(kid, ep2, 300.0, 1000.0).unwrap();
        sq.add_favorite(owner, &Favorite::Item { id: film }).unwrap();
        sq.add_favorite(kid, &Favorite::Show { library: "TV".into(), name: "Andor".into() }).unwrap();
        sq.add_favorite(kid, &Favorite::Album { library: None, album_artist: Some("Muse".into()), album: "Black Holes".into() }).unwrap();
        sq.add_favorite(owner, &Favorite::Artist { name: "Muse".into() }).unwrap();

        let src = sq.create_iptv_source("Main", "https://example.com/list.m3u", Some("https://example.com/epg.xml"), 3600).unwrap();
        sq.iptv_replace_channels(src.id, &[channel("bbc1", "BBC One"), channel("cnn", "CNN")], 1_700_000_000).unwrap();
        sq.iptv_replace_epg(
            src.id,
            &[
                IptvEpgProgram { channel_tvg_id: "bbc1".into(), start: 1_700_000_000, stop: 1_700_001_000, title: "News".into(), description: "Today".into() },
                IptvEpgProgram { channel_tvg_id: "bbc1".into(), start: 1_700_001_000, stop: 1_700_002_000, title: "Weather".into(), description: String::new() },
            ],
        )
        .unwrap();
        sq.iptv_mark_refreshed(src.id, 1_700_000_100, None).unwrap();
        let bbc = sq.iptv_channels(kid, &IptvChannelFilter::default()).unwrap().0[0].id;
        sq.add_iptv_favorite(kid, bbc).unwrap();
        (owner, kid, film, ep1, ep2, track, src, signer)
    };
    let sq = Sqlite::open(&path).unwrap();

    // Music moves to a new mount; everything else keeps its path.
    let maps = [("/m/music".to_string(), "/srv/dimsum/media/music".to_string())];
    let counts = migrate::run(&path, &pg, &maps).unwrap();
    let count = |t: &str| counts.iter().find(|c| c.table == t).unwrap().postgres;
    assert_eq!(
        [count("viewers"), count("sessions"), count("items"), count("watch"), count("favorites"), count("iptv_channels"), count("iptv_epg")],
        [2, 2, 4, 3, 4, 2, 2]
    );
    assert_eq!(count("meta"), 2, "signer key plus the catalog version from PRAGMA user_version");

    // Identical through both stores.
    let libs = ["Films", "TV", "Music"];
    assert_eq!(
        snapshot(&pg, &[owner, kid], &libs).replace("/srv/dimsum/media/music", "/m/music"),
        snapshot(&sq, &[owner, kid], &libs)
    );
    assert!(pg.stamps("Music").unwrap().contains_key("/srv/dimsum/media/music/starlight.flac"));
    assert_eq!(pg.stamps("TV").unwrap(), sq.stamps("TV").unwrap());
    assert_eq!(pg.session("hash-kid").unwrap(), Some(kid));
    assert_eq!(pg.catalog_version().unwrap(), 3);
    assert_eq!(pg.keyframes(film).unwrap(), sq.keyframes(film).unwrap());
    assert_eq!(pg.ids_without_keyframes().unwrap(), sq.ids_without_keyframes().unwrap());
    let (mut want, got) = (sq.item(owner, track).unwrap().unwrap(), pg.item(owner, track).unwrap().unwrap());
    want.path = "/srv/dimsum/media/music/starlight.flac".into();
    assert_eq!(got, want);
    assert_eq!(pg.item(kid, ep2).unwrap().unwrap().position, 300.0);
    assert!(pg.item(kid, ep1).unwrap().unwrap().watched);
    let url = "https://example.com/live.m3u8";
    assert!(Signer::load_or_create(&pg).unwrap().verify_proxy_url(src.id, url, &signer.sign_proxy_url(src.id, url)), "signed IPTV URLs survive");

    // Sequences moved past the copied ids.
    let v = pg.create_viewer("Guest", None, false, &[]).unwrap();
    assert!(v > kid);
    let s2 = pg.create_iptv_source("Second", "https://example.com/2.m3u", None, 3600).unwrap();
    assert!(s2.id > src.id);
    pg.upsert(&item("Films", "movie", "/m/films/New.mkv", "New")).unwrap();
    assert!(pg.items(owner, "Films").unwrap().iter().all(|i| i.title == "Arrival" || i.id > track));

    // Refuses a non-empty target.
    let err = migrate::run(&path, &pg, &[]).unwrap_err().to_string();
    assert!(err.contains("not empty"), "{err}");

    drop(pg);
    let admin = NativePg::connect(std::env::var("DIMSUM_TEST_POSTGRES_URL").unwrap().trim()).unwrap();
    let _ = admin.execute(&format!("DROP DATABASE IF EXISTS {DB} WITH (FORCE)"), &[]);
}

/// Catalogs from servers before `meta` existed (homelab's, sha-7676501) still migrate.
#[test]
fn sqlite_without_meta_migrates() {
    let Some(pg) = fresh_target(DB_OLD) else {
        eprintln!("skipping sqlite_without_meta_migrates (DIMSUM_TEST_POSTGRES_URL not set)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("dimsum.db");
    {
        let sq = Sqlite::open(&path).unwrap();
        sq.set_catalog_version(3).unwrap();
        sq.create_viewer("Owner", Some("$argon2id$hash"), true, &[]).unwrap();
    }
    rusqlite::Connection::open(&path).unwrap().execute_batch("DROP TABLE meta").unwrap();

    let counts = migrate::run(&path, &pg, &[]).unwrap();
    let count = |t: &str| counts.iter().find(|c| c.table == t).unwrap().postgres;
    assert_eq!(count("viewers"), 1);
    assert_eq!(count("meta"), 1, "just the catalog version");
    assert_eq!(pg.catalog_version().unwrap(), 3);

    drop(pg);
    let admin = NativePg::connect(std::env::var("DIMSUM_TEST_POSTGRES_URL").unwrap().trim()).unwrap();
    let _ = admin.execute(&format!("DROP DATABASE IF EXISTS {DB_OLD} WITH (FORCE)"), &[]);
}

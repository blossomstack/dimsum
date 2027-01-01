//! Integration tests for `dimsum_core::pg::PgStore` backed by `dimsum_media_worker::pg::NativePg`.
//!
//! Runs automatically when `DIMSUM_TEST_POSTGRES_URL` is set (e.g. in CI with a Postgres
//! service container); skips cleanly when unset for local runs without Postgres.

use dimsum_core::db::{
    Favorite, IptvChannelFilter, IptvChannelInput, IptvEpgProgram, Item, Recent, Sort, Store,
};
use dimsum_core::iptv::Signer;
use dimsum_core::pg::{PgBackend, PgStore};
use dimsum_core::probe::{Keyframes, MediaInfo};
use dimsum_media_worker::pg::{self, NativePg};

fn test_store() -> Option<PgStore<NativePg>> {
    let url = std::env::var("DIMSUM_TEST_POSTGRES_URL").ok()?;
    let url = url.trim();
    if url.is_empty() {
        return None;
    }
    let store = pg::open(url).expect("connect & migrate postgres");
    // Reset all tables cleanly for deterministic test runs.
    store
        .backend()
        .in_tx(|tx| {
            for tbl in [
                "iptv_favorites",
                "iptv_epg",
                "iptv_channels",
                "iptv_sources",
                "favorites",
                "watch",
                "sessions",
                "viewer_libraries",
                "viewers",
                "items",
                "meta",
                "login_throttle",
            ] {
                tx.execute(&format!("TRUNCATE TABLE {tbl} RESTART IDENTITY CASCADE"), &[])?;
            }
            Ok(())
        })
        .expect("truncate tables");
    // Idempotent second migrate.
    store.migrate().expect("second migrate");
    Some(store)
}

#[test]
fn postgres_store_full_parity() {
    let Some(db) = test_store() else {
        eprintln!("skipping postgres_store_full_parity (DIMSUM_TEST_POSTGRES_URL not set)");
        return;
    };

    // 1. Meta, catalog_version, and persistent IPTV Signer
    assert_eq!(db.catalog_version().unwrap(), 0);
    db.set_catalog_version(3).unwrap();
    assert_eq!(db.catalog_version().unwrap(), 3);
    assert_eq!(db.get_meta("missing").unwrap(), None);
    db.set_meta("k1", "v1").unwrap();
    db.set_meta("k1", "v2").unwrap();
    assert_eq!(db.get_meta("k1").unwrap().as_deref(), Some("v2"));

    let s1 = Signer::load_or_create(&db).unwrap();
    let s2 = Signer::load_or_create(&db).unwrap();
    let sig = s1.sign_proxy_url(1, "https://example.com/live.m3u8");
    assert!(s2.verify_proxy_url(1, "https://example.com/live.m3u8", &sig));

    // 2. Viewers & sessions
    assert!(!db.has_owner().unwrap());
    let owner_id = db
        .create_viewer("Alice", Some("hash1"), true, &["Movies".into(), "TV".into()])
        .unwrap();
    assert!(db.has_owner().unwrap());
    let kid_id = db
        .create_viewer("Bob", None, false, &["TV".into()])
        .unwrap();
    // Case-insensitive unique name constraint
    assert!(db.create_viewer("alice", None, false, &[]).is_err());

    let viewers = db.viewers().unwrap();
    assert_eq!(viewers.len(), 2);
    assert_eq!(viewers[0].name, "Alice");
    assert!(viewers[0].owner);
    assert_eq!(viewers[0].libraries, vec!["Movies", "TV"]);

    db.add_session("tok-hash-1", owner_id).unwrap();
    assert_eq!(db.session("tok-hash-1").unwrap(), Some(owner_id));
    // Updating secret revokes existing sessions.
    db.update_viewer(owner_id, "Alice", Some(Some("hash2")), Some(&["Movies".into()]))
        .unwrap();
    assert_eq!(db.session("tok-hash-1").unwrap(), None);
    let updated_owner = db.viewer(owner_id).unwrap().unwrap();
    assert_eq!(updated_owner.secret.as_deref(), Some("hash2"));
    assert!(updated_owner.libraries_scoped);
    assert_eq!(updated_owner.libraries, vec!["Movies"]);

    db.add_session("tok-hash-2", kid_id).unwrap();
    db.delete_session("tok-hash-2").unwrap();
    assert_eq!(db.session("tok-hash-2").unwrap(), None);

    // 3. Items, upsert, stamps, keyframes, reprobe_tracks, items_page, recent, search
    let mut movie = Item {
        library: "Movies".into(),
        kind: "movie".into(),
        path: "/media/movies/Arrival.mkv".into(),
        mtime: 1000,
        size: 5_000_000,
        title: "Arrival".into(),
        year: Some(2016),
        duration: 7000.0,
        added: 1000,
        ..Default::default()
    };
    db.upsert(&movie).unwrap();
    let movie_id = db.items(owner_id, "Movies").unwrap()[0].id;

    let kf = Keyframes {
        times: vec![0.0, 4.0, 8.0],
        sizes: vec![100, 200, 300],
        delay: Some(0.04),
    };
    assert!(db.ids_without_keyframes().unwrap().contains(&movie_id));
    db.set_keyframes(movie_id, &kf).unwrap();
    assert_eq!(db.keyframes(movie_id).unwrap(), Some(kf));
    assert!(!db.ids_without_keyframes().unwrap().contains(&movie_id));

    // Upsert preserves ID and clears keyframes.
    movie.title = "Arrival (Director's Cut)".into();
    db.upsert(&movie).unwrap();
    let got_movie = db.item(owner_id, movie_id).unwrap().unwrap();
    assert_eq!(got_movie.title, "Arrival (Director's Cut)");
    assert_eq!(db.keyframes(movie_id).unwrap(), None);

    let info = MediaInfo {
        duration: 7100.0,
        ..Default::default()
    };
    db.set_info(movie_id, &info).unwrap();
    assert_eq!(db.item(owner_id, movie_id).unwrap().unwrap().info.duration, 7100.0);

    // Episodes for continue_watching & recent
    let add_ep = |season: i64, ep: i64, added: i64| -> i64 {
        db.upsert(&Item {
            library: "TV".into(),
            kind: "episode".into(),
            path: format!("/media/tv/s{season}e{ep}.mkv"),
            mtime: added,
            size: 1000,
            title: format!("Episode {ep}"),
            show: Some("Andor".into()),
            season: Some(season),
            episode: Some(ep),
            duration: 1000.0,
            added,
            ..Default::default()
        })
        .unwrap();
        db.items(owner_id, "TV")
            .unwrap()
            .into_iter()
            .find(|i| i.season == Some(season) && i.episode == Some(ep))
            .unwrap()
            .id
    };
    let e1 = add_ep(1, 1, 2000);
    let e2 = add_ep(1, 2, 2100);
    let e3 = add_ep(2, 1, 2200);

    // Track for reprobe_tracks & search
    db.upsert(&Item {
        library: "Music".into(),
        kind: "track".into(),
        path: "/media/music/song.flac".into(),
        mtime: 500,
        size: 3000,
        title: "Starlight_100%".into(),
        artist: Some("Muse".into()),
        album_artist: Some("Muse".into()),
        album: Some("Black Holes".into()),
        duration: 240.0,
        added: 500,
        ..Default::default()
    })
    .unwrap();
    assert_eq!(db.reprobe_tracks().unwrap(), 1);
    assert_eq!(db.stamps("Music").unwrap()["/media/music/song.flac"], (-1, 3000));

    // items_page
    let (page, total) = db.items_page(owner_id, "TV", Sort::Added, Some(2), 0).unwrap();
    assert_eq!(total, 3);
    assert_eq!(page.len(), 2);
    assert_eq!(page[0].id, e3);
    let (all_title, _) = db.items_page(owner_id, "TV", Sort::Title, None, 0).unwrap();
    assert_eq!(all_title.iter().map(|i| i.id).collect::<Vec<_>>(), vec![e1, e2, e3]);

    // recent
    let rec = db
        .recent(owner_id, &["Movies".into(), "TV".into()], 10)
        .unwrap();
    assert_eq!(rec.len(), 2);
    match &rec[0] {
        Recent::Show(s) => {
            assert_eq!(s.name, "Andor");
            assert_eq!(s.cover, e1);
            assert_eq!(s.latest, e3);
            assert_eq!(s.seasons, 2);
            assert_eq!(s.episodes, 3);
        }
        _ => panic!("expected show first"),
    }

    // search (case-insensitive + literal %/_ escaping)
    let hits = db.search(owner_id, "arrival", 10, &|_| true).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, movie_id);
    let esc_hits = db.search(owner_id, "100%", 10, &|_| true).unwrap();
    assert_eq!(esc_hits.len(), 1);
    assert_eq!(esc_hits[0].title, "Starlight_100%");

    // 4. Progress & continue_watching
    db.set_progress(owner_id, e1, 5.0, 1000.0).unwrap();
    assert!(db.continue_watching(owner_id, 10, &|_| true).unwrap().is_empty());

    db.set_progress(owner_id, e1, 300.0, 1000.0).unwrap();
    let cw = db.continue_watching(owner_id, 10, &|_| true).unwrap();
    assert_eq!(cw.len(), 1);
    assert_eq!((cw[0].id, cw[0].position, cw[0].watched), (e1, 300.0, false));

    db.set_progress(owner_id, e1, 950.0, 1000.0).unwrap();
    let cw2 = db.continue_watching(owner_id, 10, &|_| true).unwrap();
    assert_eq!(cw2.iter().map(|i| i.id).collect::<Vec<_>>(), vec![e2]);

    db.set_watched(owner_id, e2, true).unwrap();
    let cw3 = db.continue_watching(owner_id, 10, &|_| true).unwrap();
    assert_eq!(cw3.iter().map(|i| i.id).collect::<Vec<_>>(), vec![e3]);

    // 5. Favorites (case-insensitive dedup + newest first)
    let fav_item = Favorite::Item { id: e1 };
    let fav_show = Favorite::Show {
        library: "TV".into(),
        name: "Andor".into(),
    };
    let fav_show_dup = Favorite::Show {
        library: "TV".into(),
        name: "andor".into(),
    };
    db.add_favorite(owner_id, &fav_item).unwrap();
    db.add_favorite(owner_id, &fav_show).unwrap();
    db.add_favorite(owner_id, &fav_show_dup).unwrap();
    let favs = db.favorites(owner_id).unwrap();
    assert_eq!(favs, vec![fav_show.clone(), fav_item.clone()]);
    assert!(db.item(owner_id, e1).unwrap().unwrap().favorite);
    db.remove_favorite(owner_id, &fav_show_dup).unwrap();
    assert_eq!(db.favorites(owner_id).unwrap(), vec![fav_item]);

    // 6. IPTV sources, channels (ID preservation), EPG, favorites
    let src = db
        .create_iptv_source("Main IPTV", "https://iptv.example/list.m3u", None, 3600)
        .unwrap();
    assert_eq!(db.iptv_due_sources(1_800_000_000).unwrap().len(), 1);

    let ch_inputs = vec![
        IptvChannelInput {
            tvg_id: "ch1".into(),
            name: "News HD".into(),
            group_name: "News;US".into(),
            logo: "https://iptv.example/news.png".into(),
            url: "https://iptv.example/ch1.m3u8".into(),
            user_agent: None,
            referrer: None,
        },
        IptvChannelInput {
            tvg_id: "ch2".into(),
            name: "Sports 4K".into(),
            group_name: "Sports".into(),
            logo: String::new(),
            url: "https://iptv.example/ch2.m3u8".into(),
            user_agent: Some("CustomUA".into()),
            referrer: None,
        },
    ];
    assert_eq!(db.iptv_replace_channels(src.id, &ch_inputs, 100).unwrap(), 2);
    let (chs, total_chs) = db.iptv_channels(owner_id, &IptvChannelFilter::default()).unwrap();
    assert_eq!(total_chs, 2);
    let ch1_id = chs[0].id;
    db.add_iptv_favorite(owner_id, ch1_id).unwrap();

    // Refreshing channels keeps ch1's ID so favorite survives!
    let mut updated_inputs = ch_inputs.clone();
    updated_inputs[0].name = "News HD+".into();
    db.iptv_replace_channels(src.id, &updated_inputs, 200).unwrap();
    let ch1 = db.iptv_channel(owner_id, ch1_id).unwrap().unwrap();
    assert_eq!(ch1.name, "News HD+");
    assert!(ch1.favorite);

    let summaries = db.iptv_source_summaries().unwrap();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].channel_count, 2);

    let groups = db.iptv_groups(Some(src.id)).unwrap();
    assert_eq!(groups.len(), 3); // News, US, Sports

    let (filtered, ftotal) = db
        .iptv_channels(
            owner_id,
            &IptvChannelFilter {
                group: Some("news"),
                favorites_only: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(ftotal, 1);
    assert_eq!(filtered[0].id, ch1_id);

    // EPG now/next
    db.iptv_replace_epg(
        src.id,
        &[
            IptvEpgProgram {
                channel_tvg_id: "ch1".into(),
                start: 1000,
                stop: 2000,
                title: "Evening News".into(),
                description: "Live".into(),
            },
            IptvEpgProgram {
                channel_tvg_id: "ch1".into(),
                start: 2000,
                stop: 3000,
                title: "Late Show".into(),
                description: String::new(),
            },
        ],
    )
    .unwrap();
    let epg = db.iptv_epg_now_next(1500, &[(src.id, "ch1".into())]).unwrap();
    let (now_p, next_p) = epg.get(&(src.id, "ch1".into())).unwrap();
    assert_eq!(now_p.as_ref().unwrap().title, "Evening News");
    assert_eq!(next_p.as_ref().unwrap().title, "Late Show");

    db.iptv_record_error(src.id, "temp err").unwrap();
    assert_eq!(db.iptv_source(src.id).unwrap().unwrap().last_error.as_deref(), Some("temp err"));
    db.iptv_mark_refreshed(src.id, 1500, None).unwrap();
    assert_eq!(db.iptv_due_sources(1600).unwrap().len(), 0);
    assert_eq!(db.iptv_due_sources(1500 + 3600).unwrap().len(), 1);

    db.remove_iptv_favorite(owner_id, ch1_id).unwrap();
    assert!(!db.iptv_channel(owner_id, ch1_id).unwrap().unwrap().favorite);
    assert!(db.delete_iptv_source(src.id).unwrap());
    assert!(db.iptv_sources().unwrap().is_empty());

    // 7. Transaction rollback
    let res: anyhow::Result<()> = db.backend().in_tx(|tx| {
        tx.execute("INSERT INTO meta (key, value) VALUES ($1, $2)", &["tx_key".into(), "tx_val".into()])?;
        anyhow::bail!("force rollback")
    });
    assert!(res.is_err());
    assert_eq!(db.get_meta("tx_key").unwrap(), None);

    // 8. remove_paths, forget_unregistered, delete_viewer
    db.remove_paths(&["/media/tv/s1e2.mkv".into()]).unwrap();
    assert!(db.item(owner_id, e2).unwrap().is_none());

    db.forget_unregistered(&["Movies".into()]).unwrap();
    assert!(db.items(owner_id, "TV").unwrap().is_empty());
    assert!(db.items(owner_id, "Music").unwrap().is_empty());
    assert_eq!(db.items(owner_id, "Movies").unwrap().len(), 1);

    db.delete_viewer(kid_id).unwrap();
    assert!(db.viewer(kid_id).unwrap().is_none());

    // 9. Login throttle, shared by every instance
    for _ in 0..5 {
        assert!(db.login_attempt(1, 1000).unwrap(), "tries 1-5 go through");
    }
    assert!(!db.login_attempt(1, 1000).unwrap() && db.login_attempt(2, 1000).unwrap(), "the sixth is refused, before any check");
    db.login_succeeded(1).unwrap();
    for _ in 0..5 {
        assert!(db.login_attempt(1, 1000).unwrap());
    }
    assert!(!db.login_attempt(1, 1059).unwrap(), "refusals don't extend the lock");
    assert!(db.login_attempt(1, 1060).unwrap(), "the lock lifts after a minute");
    assert!(db.login_attempt(1, 1060).unwrap(), "and counting starts over");
}

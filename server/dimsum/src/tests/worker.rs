//! End-to-end integration tests: `dimsum-core` (with SQLite `Store` and `LocalFiles`)
//! talking to `dimsum-media-worker`'s HTTP server via `RemoteMediaWorker`, plus
//! persistent IPTV `Signer` key tests.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request as HttpRequest, StatusCode, header};
use axum::routing::get;
use dimsum_core::api::{App, router};
use dimsum_core::config::{Config, Ffmpeg, Library};
use dimsum_core::covers::Covers;
use dimsum_core::db::{Db, IptvChannelInput, Item, Store};
use dimsum_core::iptv::Signer;
use dimsum_core::media::MediaWorker;
use dimsum_core::scan;
use dimsum_media_worker::client::RemoteMediaWorker;
use dimsum_media_worker::encoder::Encoder;
use dimsum_media_worker::hls::Hls;
use dimsum_media_worker::iptv::IptvClient;
use dimsum_media_worker::local::Local;
use dimsum_media_worker::server::{self, JobHooks, WorkerState};
use serde_json::json;
use tower::ServiceExt;

use crate::files::LocalFiles;
use crate::iptv::Iptv;
use crate::jobs::Tokio;
use crate::outbound::Http;
use crate::sqlite::Sqlite;

#[test]
fn signer_key_persists_in_store_across_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("dimsum.db");

    let sig1 = {
        let db = Sqlite::open(&db_path).unwrap();
        assert_eq!(db.get_meta("iptv_hmac_key").unwrap(), None);
        let s1 = Signer::load_or_create(&db).unwrap();
        assert!(db.get_meta("iptv_hmac_key").unwrap().is_some());
        s1.sign_proxy_url(42, "https://cdn.example.com/live/seg001.ts")
    };

    // Reopen the database to simulate a process restart or a new scale-to-zero instance.
    let db2 = Sqlite::open(&db_path).unwrap();
    let s2 = Signer::load_or_create(&db2).unwrap();
    assert!(s2.verify_proxy_url(42, "https://cdn.example.com/live/seg001.ts", &sig1));
    assert_eq!(s2.sign_proxy_url(42, "https://cdn.example.com/live/seg001.ts"), sig1);
}

struct RecordingHooks {
    rescanned: AtomicBool,
    iptv_source: AtomicI64,
    cover_item: AtomicI64,
}

impl RecordingHooks {
    fn new() -> Self {
        Self {
            rescanned: AtomicBool::new(false),
            iptv_source: AtomicI64::new(-1),
            cover_item: AtomicI64::new(-1),
        }
    }
}

impl JobHooks for RecordingHooks {
    fn rescan(&self, _full: bool) {
        self.rescanned.store(true, Ordering::SeqCst);
    }

    fn iptv_refresh(&self, source_id: Option<i64>) {
        self.iptv_source.store(source_id.unwrap_or(0), Ordering::SeqCst);
    }

    fn fetch_cover(&self, item: &Item) {
        self.cover_item.store(item.id, Ordering::SeqCst);
    }
}

async fn make_sample_mp4(path: &std::path::Path) {
    let status = tokio::process::Command::new("ffmpeg")
        .args([
            "-v", "error", "-y",
            "-f", "lavfi", "-i", "testsrc=duration=3:size=320x180:rate=25",
            "-f", "lavfi", "-i", "sine=frequency=440:duration=3",
            "-c:v", "libx264", "-pix_fmt", "yuv420p", "-g", "25",
            "-c:a", "aac", "-b:a", "64k",
        ])
        .arg(path)
        .status()
        .await
        .expect("ffmpeg must be installed");
    assert!(status.success(), "ffmpeg failed generating sample mp4");
}

async fn call_bytes(
    app: &Arc<App>,
    method: &str,
    uri: &str,
    token: Option<&str>,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let mut req = HttpRequest::builder().method(method).uri(uri);
    if let Some(t) = token {
        req = req.header("authorization", format!("Bearer {t}"));
    }
    let res = router(app.clone()).oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = to_bytes(res.into_body(), 8 << 20).await.unwrap().to_vec();
    (status, headers, bytes)
}

async fn call_json(
    app: &Arc<App>,
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let mut req = HttpRequest::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(t) = token {
        req = req.header("authorization", format!("Bearer {t}"));
    }
    let payload = if body.is_null() { Body::empty() } else { Body::from(body.to_string()) };
    let res = router(app.clone()).oneshot(req.body(payload).unwrap()).await.unwrap();
    let status = res.status();
    let bytes = to_bytes(res.into_body(), 4 << 20).await.unwrap();
    let json = if bytes.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes)))
    };
    (status, json)
}

#[tokio::test]
async fn end_to_end_dimsum_core_via_remote_media_worker() {
    let dir = tempfile::tempdir().unwrap();
    let media_dir = dir.path().join("movies");
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&media_dir).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    // Generate a real 3-second test video.
    let video_path = media_dir.join("Sample.2026.mp4");
    make_sample_mp4(&video_path).await;

    // 1. Spin up `dimsum-media-worker` HTTP server on an ephemeral localhost port with bearer auth.
    let auth_token = "test-worker-secret-token";
    let ffmpeg_cfg = Ffmpeg {
        ffmpeg: "ffmpeg".into(),
        ffprobe: "ffprobe".into(),
        hwaccel: "none".into(),
        vaapi_device: "/dev/dri/renderD128".into(),
    };
    let hls = Arc::new(Hls::new(data_dir.join("transcode"), ffmpeg_cfg.ffmpeg.clone(), Encoder::Software).unwrap());
    let iptv_client = Arc::new(IptvClient::new(None, data_dir.join("cache").join("iptv-logos")).unwrap());
    let local_worker = Arc::new(Local::new(&ffmpeg_cfg, hls, iptv_client));
    let hooks = Arc::new(RecordingHooks::new());
    let worker_state = Arc::new(WorkerState::new(local_worker, Some(auth_token.into())).with_jobs(hooks.clone()));

    let worker_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let worker_addr = worker_listener.local_addr().unwrap();
    let worker_base = format!("http://{worker_addr}");
    tokio::spawn(async move {
        axum::serve(worker_listener, server::router(worker_state)).await.unwrap();
    });

    // Verify /healthz works without auth, and /info enforces bearer auth.
    let raw_http = reqwest::Client::new();
    let health = raw_http.get(format!("{worker_base}/healthz")).send().await.unwrap();
    assert_eq!(health.status(), StatusCode::OK);
    let unauth = raw_http.get(format!("{worker_base}/info")).send().await.unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);
    let wrong = raw_http
        .get(format!("{worker_base}/info"))
        .bearer_auth("wrong-token")
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);

    // 2. Connect `RemoteMediaWorker` and construct `dimsum-core` `App`.
    let remote = Arc::new(RemoteMediaWorker::connect(&worker_base, Some(auth_token.into())).await.unwrap());
    assert_eq!(remote.encoder(), "software");
    assert!(!remote.iptv_has_proxy());

    let mut config: Config = serde_json::from_value(json!({ "data_dir": data_dir })).unwrap();
    config.libraries.push(Library { name: "Movies".into(), path: media_dir });
    let db: Db = Arc::new(Sqlite::memory());
    let covers = Arc::new(Covers::new(config.data_dir.join("cache").join("albums"), Arc::new(Http::new().unwrap())).unwrap());
    let iptv_coord = Arc::new(Iptv::new(db.clone(), None, config.data_dir.join("cache").join("iptv-logos")).unwrap());
    let jobs = Arc::new(Tokio::new(iptv_coord, covers.clone()));
    let signer = Signer::load_or_create(&*db).unwrap();
    let app = Arc::new(App {
        config,
        db: db.clone(),
        media: remote.clone(),
        files: Arc::new(LocalFiles),
        jobs: jobs.clone(),
        covers,
        signer,
        scanning: Default::default(),
        keyframe_index: Default::default(),
        throttle: Default::default(),
    });
    jobs.attach(&app);

    // Create owner and get auth token.
    let (st, setup) = call_json(&app, "POST", "/api/setup", None, json!({ "name": "Owner", "password": "secret" })).await;
    assert_eq!(st, StatusCode::OK);
    let token = setup["token"].as_str().unwrap().to_string();

    // Verify /api/server reports the remote worker's encoder.
    let (st, srv) = call_json(&app, "GET", "/api/server", Some(&token), json!(null)).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(srv["encoder"], "software");

    // 3. Probe via RemoteMediaWorker through `scan::scan`.
    let report = scan::scan(&app.db, app.media.as_ref(), &app.config.libraries[0]).await.unwrap();
    assert_eq!(report.added_or_changed, 1);
    let (st, items) = call_json(&app, "GET", "/api/libraries/Movies/items", Some(&token), json!(null)).await;
    assert_eq!(st, StatusCode::OK);
    let item_id = items[0]["id"].as_i64().unwrap();
    assert_eq!(items[0]["title"], "Sample");
    assert!(items[0]["duration"].as_f64().unwrap() >= 2.5);

    // 4. Thumbnail via RemoteMediaWorker.
    let (st, _hdrs, jpeg) = call_bytes(&app, "GET", &format!("/api/items/{item_id}/image"), Some(&token)).await;
    assert_eq!(st, StatusCode::OK);
    assert!(jpeg.starts_with(&[0xFF, 0xD8, 0xFF]), "expected JPEG magic bytes, got {} bytes", jpeg.len());

    // 5. HLS VOD playback via RemoteMediaWorker (play -> master.m3u8 -> main.m3u8 -> init.mp4 -> 0.m4s).
    let (st, play) = call_json(&app, "GET", &format!("/api/items/{item_id}/play?mode=hls"), Some(&token), json!(null)).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(play["mode"], "hls");
    let master_url = play["url"].as_str().unwrap();

    let (st, _, master_bytes) = call_bytes(&app, "GET", master_url, None).await;
    assert_eq!(st, StatusCode::OK);
    let master_text = String::from_utf8(master_bytes).unwrap();
    assert!(master_text.contains("#EXTM3U"));
    assert!(master_text.contains("main.m3u8"));

    let session_prefix = master_url.split("/master.m3u8").next().unwrap();
    let query_suffix = master_url.split("/master.m3u8").nth(1).unwrap_or("");
    let main_url = format!("{session_prefix}/main.m3u8{query_suffix}");
    let (st, _, main_bytes) = call_bytes(&app, "GET", &main_url, None).await;
    assert_eq!(st, StatusCode::OK);
    let main_text = String::from_utf8(main_bytes).unwrap();
    assert!(main_text.contains("init.mp4"));
    assert!(main_text.contains("0.m4s"));

    let init_url = format!("{session_prefix}/init.mp4{query_suffix}");
    let (st, _, init_bytes) = call_bytes(&app, "GET", &init_url, None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(!init_bytes.is_empty());

    let seg0_url = format!("{session_prefix}/0.m4s{query_suffix}");
    let (st, _, seg0_bytes) = call_bytes(&app, "GET", &seg0_url, None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(!seg0_bytes.is_empty());

    // 6. IPTV manifest, streaming proxy, and logo via RemoteMediaWorker.
    const PNG_BYTES: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x02\x00\x00\x00\x90wS\xde";
    const TS_BYTES: &[u8] = b"mock-mpegts-segment-payload-0123456789";
    let upstream_router = Router::new()
        .route(
            "/live/ch1.m3u8",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")],
                    "#EXTM3U\n#EXT-X-VERSION:3\n#EXTINF:4.0,\nseg0.ts\n",
                )
            }),
        )
        .route(
            "/live/seg0.ts",
            get(|| async { ([(header::CONTENT_TYPE, "video/mp2t")], TS_BYTES) }),
        )
        .route(
            "/logo.png",
            get(|| async { ([(header::CONTENT_TYPE, "image/png")], PNG_BYTES) }),
        );
    let up_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_addr = up_listener.local_addr().unwrap();
    let up_base = format!("http://{up_addr}");
    tokio::spawn(async move {
        axum::serve(up_listener, upstream_router).await.unwrap();
    });

    let src = db.create_iptv_source("TestTV", &format!("{up_base}/list.m3u"), None, 3600).unwrap();
    db.iptv_replace_channels(
        src.id,
        &[IptvChannelInput {
            tvg_id: "ch1".into(),
            name: "Channel One".into(),
            group_name: "News".into(),
            logo: format!("{up_base}/logo.png"),
            url: format!("{up_base}/live/ch1.m3u8"),
            user_agent: None,
            referrer: None,
        }],
        1_700_000_000,
    )
    .unwrap();
    let (channels, _) = db.iptv_channels(1, &Default::default()).unwrap();
    let ch_id = channels[0].id;

    // Manifest fetch + HMAC rewrite.
    let (st, _, manifest_bytes) = call_bytes(&app, "GET", &format!("/api/iptv/channels/{ch_id}/manifest.m3u8"), Some(&token)).await;
    assert_eq!(st, StatusCode::OK);
    let manifest_text = String::from_utf8(manifest_bytes).unwrap();
    let proxy_line = manifest_text
        .lines()
        .find(|l| l.starts_with(&format!("/api/iptv/channels/{ch_id}/proxy?")))
        .expect("rewritten manifest must contain signed proxy URL");

    // Streaming proxy fetch through RemoteMediaWorker::iptv_get.
    let (st, hdrs, seg_bytes) = call_bytes(&app, "GET", proxy_line, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hdrs.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()), Some("video/mp2t"));
    assert_eq!(seg_bytes.as_slice(), TS_BYTES);

    // Logo fetch through RemoteMediaWorker::iptv_logo.
    let (st, hdrs, logo_bytes) = call_bytes(&app, "GET", &format!("/api/iptv/channels/{ch_id}/logo"), Some(&token)).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hdrs.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()), Some("image/png"));
    assert_eq!(logo_bytes.as_slice(), PNG_BYTES);

    // 7. Job trigger endpoints.
    remote.trigger_rescan(true).await.unwrap();
    remote.trigger_iptv_refresh(Some(src.id)).await.unwrap();
    let item = db.item(1, item_id).unwrap().unwrap();
    remote.trigger_fetch_cover(&item).await.unwrap();
    assert!(hooks.rescanned.load(Ordering::SeqCst));
    assert_eq!(hooks.iptv_source.load(Ordering::SeqCst), src.id);
    assert_eq!(hooks.cover_item.load(Ordering::SeqCst), item_id);
}

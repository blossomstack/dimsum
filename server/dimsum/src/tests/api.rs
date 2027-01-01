//! The HTTP API end to end, on the native store, media worker and jobs.

use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request as HttpRequest, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use dimsum_core::api::{App, DIAG_MAX_BODY, DIAG_MAX_EVENTS, enqueue_missing_covers, router};
use dimsum_core::iptv;
use dimsum_core::config::{Config, Library};
use dimsum_core::covers::Covers;
use dimsum_core::db::{Db, Favorite, IptvChannelFilter, Item};
use serde_json::json;
use tower::ServiceExt;

use dimsum_media_worker::encoder::Encoder;
use dimsum_media_worker::hls::Hls;
use crate::iptv::Iptv;
use crate::outbound::Http;
use crate::sqlite::Sqlite;

struct Server {
    app: Arc<App>,
    hls: Arc<Hls>,
    _dir: tempfile::TempDir,
}

impl Server {
    fn new() -> Self {
        Self::with_proxy(None)
    }

    fn with_proxy(proxy_url: Option<&str>) -> Self {
        Self::with_config(|c| c.iptv_proxy = proxy_url.map(str::to_string))
    }

    fn with_config(change: impl FnOnce(&mut Config)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut config: Config = serde_json::from_value(json!({ "data_dir": dir.path().join("data") })).unwrap();
        change(&mut config);
        let db: Db = Arc::new(Sqlite::memory());
        for name in ["Kids", "Adults"] {
            config.libraries.push(Library { name: name.into(), path: dir.path().join(name) });
        }
        for (lib, file, title, kind) in [("Kids", "Cartoon.mp4", "Cartoon", "movie"), ("Kids", "Song.m4a", "Song", "track"), ("Adults", "Thriller.mp4", "Thriller", "movie")] {
            let path = dir.path().join(lib).join(file).to_string_lossy().into_owned();
            db.upsert(&Item { library: lib.into(), kind: kind.into(), path, title: title.into(), duration: 1000.0, ..Default::default() })
                .unwrap();
        }
        let hls = Arc::new(Hls::new(dir.path().join("hls"), "ffmpeg".into(), Encoder::Software).unwrap());
        let covers = Arc::new(Covers::new(config.data_dir.join("cache").join("albums"), Arc::new(Http::new().unwrap())).unwrap());
        let iptv = Arc::new(
            Iptv::new(
                db.clone(),
                config.iptv_proxy.as_deref(),
                config.data_dir.join("cache").join("iptv-logos"),
            )
            .unwrap(),
        );
        let app = crate::app(config, db, hls.clone(), covers, iptv).unwrap();
        Server { app, hls, _dir: dir }
    }

    async fn call_bytes(&self, method: &str, uri: &str, token: Option<&str>, extra_headers: &[(&str, &str)]) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        let mut req = HttpRequest::builder().method(method).uri(uri);
        if let Some(t) = token {
            req = req.header("authorization", format!("Bearer {t}"));
        }
        for (k, v) in extra_headers {
            req = req.header(*k, *v);
        }
        let res = router(self.app.clone()).oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = to_bytes(res.into_body(), 4 << 20).await.unwrap().to_vec();
        (status, headers, bytes)
    }

    async fn call_full(&self, method: &str, uri: &str, token: Option<&str>, body: serde_json::Value) -> (StatusCode, axum::http::HeaderMap, serde_json::Value) {
        let mut req = HttpRequest::builder().method(method).uri(uri).header("content-type", "application/json");
        if let Some(t) = token {
            req = req.header("authorization", format!("Bearer {t}"));
        }
        let body = if body.is_null() { Body::empty() } else { Body::from(body.to_string()) };
        let res = router(self.app.clone()).oneshot(req.body(body).unwrap()).await.unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = to_bytes(res.into_body(), 1 << 20).await.unwrap();
        (status, headers, serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null))
    }

    async fn call(&self, method: &str, uri: &str, token: Option<&str>, body: serde_json::Value) -> (StatusCode, serde_json::Value) {
        let (status, _, body) = self.call_full(method, uri, token, body).await;
        (status, body)
    }

    fn id(&self, title: &str) -> i64 {
        ["Kids", "Adults"].iter().flat_map(|l| self.app.db.items(0, l).unwrap()).find(|i| i.title == title).unwrap().id
    }
}

fn titles(v: &serde_json::Value) -> Vec<&str> {
    v.as_array().unwrap().iter().map(|i| i["title"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn server_reports_moved_to_only_when_set() {
    let null = serde_json::Value::Null;
    let (status, info) = Server::new().call("GET", "/api/server", None, null.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(info.get("moved_to").is_none(), "off by default: {info}");

    let s = Server::with_config(|c| c.apply_url_overrides(Some("https://dimsum.example"), Some("https://dimsum.example/")).unwrap());
    let (status, info) = s.call("GET", "/api/server", None, null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(info["moved_to"], "https://dimsum.example");
    assert_eq!(info["setup"], true, "the rest is unchanged");
}

#[tokio::test]
async fn owner_sets_up_viewers_who_see_only_their_folders() {
    let s = Server::new();
    let null = serde_json::Value::Null;

    assert_eq!(s.call("GET", "/api/server", None, null.clone()).await.1["setup"], true);
    assert_eq!(s.call("GET", "/api/libraries", None, null.clone()).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(s.call("POST", "/api/setup", None, json!({"name": "Mum", "password": "12345"})).await.0, StatusCode::BAD_REQUEST, "owner code too short");
    let (status, owner) = s.call("POST", "/api/setup", None, json!({"name": "Mum", "password": "123456"})).await;
    assert_eq!(status, StatusCode::OK);
    let owner_token = owner["token"].as_str().unwrap().to_string();
    let owner_id = owner["viewer"]["id"].as_i64().unwrap();
    assert_eq!(s.call("POST", "/api/setup", None, json!({"name": "Eve", "password": "999999"})).await.0, StatusCode::CONFLICT);
    assert_eq!(s.call("GET", "/api/server", None, null.clone()).await.1["setup"], false);

    // The owner sees every registered folder, with what's in it.
    let (_, all) = s.call("GET", "/api/libraries", Some(&owner_token), null.clone()).await;
    assert_eq!(all, json!([{"name": "Kids", "videos": 1, "tracks": 1}, {"name": "Adults", "videos": 1, "tracks": 0}]));

    // A viewer who sees only Kids, without a PIN.
    assert_eq!(s.call("POST", "/api/viewers", Some(&owner_token), json!({"name": "Kid", "libraries": ["Nope"]})).await.0, StatusCode::BAD_REQUEST);
    let (status, kid) = s.call("POST", "/api/viewers", Some(&owner_token), json!({"name": "Kid", "libraries": ["Kids"]})).await;
    assert_eq!(status, StatusCode::OK, "{kid}");
    assert_eq!(kid["libraries"], json!(["Kids"]));
    let kid_id = kid["id"].as_i64().unwrap();
    let (_, list) = s.call("GET", "/api/viewers", None, null.clone()).await;
    assert_eq!(list, json!([{"id": owner_id, "name": "Mum", "owner": true, "locked": true}, {"id": kid_id, "name": "Kid", "owner": false, "locked": false}]));

    let (status, signed) = s.call("POST", "/api/login", None, json!({"viewer": kid_id})).await;
    assert_eq!(status, StatusCode::OK);
    let kid_token = signed["token"].as_str().unwrap().to_string();
    let k = Some(kid_token.as_str());

    let (_, items) = s.call("GET", "/api/libraries/Kids/items", k, null.clone()).await;
    assert_eq!(titles(&items), ["Cartoon", "Song"]);
    assert_eq!(s.call("GET", "/api/libraries/Adults/items", k, null.clone()).await.0, StatusCode::NOT_FOUND);
    let (_, libs) = s.call("GET", "/api/libraries", k, null.clone()).await;
    assert_eq!(libs, json!([{"name": "Kids", "videos": 1, "tracks": 1}]));
    let thriller = s.id("Thriller");
    for uri in [format!("/api/items/{thriller}"), format!("/api/items/{thriller}/image"), format!("/api/items/{thriller}/file"), format!("/api/items/{thriller}/play")] {
        assert_eq!(s.call("GET", &uri, k, null.clone()).await.0, StatusCode::NOT_FOUND, "{uri}");
    }
    assert_eq!(s.call("GET", &format!("/api/hls/{thriller}-copy-x.none/master.m3u8"), k, null.clone()).await.0, StatusCode::NOT_FOUND);
    let (_, found) = s.call("GET", "/api/search?q=r", k, null.clone()).await;
    assert_eq!(titles(&found), ["Cartoon"], "search hides the thriller");
    assert_eq!(s.call("POST", "/api/scan", k, null.clone()).await.0, StatusCode::FORBIDDEN);

    assert_eq!(s.call("POST", "/api/viewers", k, json!({"name": "Sneaky"})).await.0, StatusCode::FORBIDDEN);

    // Progress is per viewer.
    let cartoon = s.id("Cartoon");
    s.call("PUT", &format!("/api/items/{cartoon}/progress"), k, json!({"position": 300.0})).await;
    let (_, kid_continue) = s.call("GET", "/api/continue", k, null.clone()).await;
    assert_eq!(titles(&kid_continue), ["Cartoon"]);
    let (_, owner_continue) = s.call("GET", "/api/continue", Some(&owner_token), null.clone()).await;
    assert!(titles(&owner_continue).is_empty());

    // The token also works as `?t=`, for players.
    assert_eq!(s.call("GET", &format!("/api/items/{cartoon}?t={kid_token}"), None, null.clone()).await.0, StatusCode::OK);

    // Changing the folders applies at once; signing out ends the token.
    s.call("PUT", &format!("/api/viewers/{kid_id}"), Some(&owner_token), json!({"name": "Kid", "libraries": ["Adults"]})).await;
    let (_, libs) = s.call("GET", "/api/libraries", k, null.clone()).await;
    assert_eq!(libs, json!([{"name": "Adults", "videos": 1, "tracks": 0}]));
    assert_eq!(s.call("POST", "/api/logout", k, null.clone()).await.0, StatusCode::NO_CONTENT);
    assert_eq!(s.call("GET", "/api/libraries", k, null.clone()).await.0, StatusCode::UNAUTHORIZED);
}

/// The owner's token and a viewer who sees `libraries`, signed in.
async fn owner_and_viewer(s: &Server, libraries: &[&str]) -> (String, i64, String) {
    let (_, owner) = s.call("POST", "/api/setup", None, json!({"name": "Mum", "password": "123456"})).await;
    let owner_token = owner["token"].as_str().unwrap().to_string();
    let (_, v) = s.call("POST", "/api/viewers", Some(&owner_token), json!({"name": "Kid", "libraries": libraries})).await;
    let id = v["id"].as_i64().unwrap();
    let (_, signed) = s.call("POST", "/api/login", None, json!({"viewer": id})).await;
    (owner_token, id, signed["token"].as_str().unwrap().to_string())
}

/// Each device gets its own HLS session, and one closed while the player was paused (or
/// lost to a restart) is made again when the player comes back; only by that device.
#[tokio::test]
async fn hls_sessions_are_per_device_and_reopen() {
    use dimsum_core::probe::{AudioStream, MediaInfo, VideoStream};
    let s = Server::new();
    let null = serde_json::Value::Null;
    let (_, kid_id, tv) = owner_and_viewer(&s, &["Kids"]).await;
    let (_, phone) = s.call("POST", "/api/login", None, json!({"viewer": kid_id})).await;
    let phone = phone["token"].as_str().unwrap().to_string();
    let cartoon = s.id("Cartoon");
    let mut it = s.app.db.item(0, cartoon).unwrap().unwrap();
    it.info = MediaInfo {
        container: "avi".into(),
        duration: 60.0,
        video: Some(VideoStream {
            index: 0, codec: "mpeg4".into(), tag: "XVID".into(), width: 640, height: 480,
            pix_fmt: "yuv420p".into(), color_transfer: String::new(), dv_profile: None,
        }),
        audio: vec![
            AudioStream { index: 1, codec: "mp3".into(), channels: 2, ..Default::default() },
            AudioStream { index: 2, codec: "dts".into(), channels: 6, ..Default::default() },
        ],
        ..Default::default()
    };
    s.app.db.upsert(&it).unwrap();

    let play = |token: String, audio: &'static str| {
        let s = &s;
        let null = null.clone();
        async move {
            let (status, out) = s.call("GET", &format!("/api/items/{cartoon}/play?mode=hls{audio}"), Some(&token), null).await;
            assert_eq!(status, StatusCode::OK);
            out["url"].as_str().unwrap().to_string()
        }
    };
    // Each app says what audio it takes: the TV gets the DTS track as FLAC, the phone as E-AC-3.
    let on_tv = play(tv.clone(), "&audio=2&audio_caps=flac,eac3").await;
    let on_phone = play(phone.clone(), "&audio=2&audio_caps=eac3").await;
    assert!(on_tv.contains(".2-flac-") && on_phone.contains(".2-eac3-"), "{on_tv} {on_phone}");
    assert_ne!(on_tv, on_phone);
    let (_, detail) = s.call("GET", &format!("/api/items/{cartoon}"), Some(&tv), null.clone()).await;
    assert_eq!(detail["media"]["audio"][1]["format"], "DTS 5.1");
    assert!(!on_tv.split('?').next().unwrap().contains(&tv), "no token in the session id");
    let main = |url: &str| url.replace("master.m3u8", "main.m3u8");
    assert_eq!(s.call_bytes("GET", &main(&on_tv), None, &[]).await.0, StatusCode::OK);

    // Paused past the idle timeout: the session is closed, then made again on the next request.
    s.hls.reap_idle(std::time::Duration::ZERO).await;
    let (status, _, body) = s.call_bytes("GET", &main(&on_tv), None, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(String::from_utf8(body).unwrap().contains("#EXT-X-ENDLIST"));
    assert_eq!(s.call_bytes("GET", &on_phone, None, &[]).await.0, StatusCode::OK, "and the phone's");

    // Another device can't make a session under this device's id.
    s.hls.reap_idle(std::time::Duration::ZERO).await;
    let path = on_tv.split('?').next().unwrap();
    assert_eq!(s.call_bytes("GET", &format!("{path}?t={phone}"), None, &[]).await.0, StatusCode::NOT_FOUND);
    assert_eq!(s.call_bytes("GET", &format!("/api/hls/{cartoon}-enc480-1.none-x/master.m3u8"), Some(&tv), &[]).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn every_item_route_hides_other_folders() {
    let s = Server::new();
    let null = serde_json::Value::Null;
    let (owner_token, kid_id, kid_token) = owner_and_viewer(&s, &["Kids"]).await;
    let k = Some(kid_token.as_str());
    let thriller = s.id("Thriller");
    let routes = [
        ("GET", format!("/api/items/{thriller}")),
        ("GET", format!("/api/items/{thriller}/play")),
        ("GET", format!("/api/items/{thriller}/file")),
        ("GET", format!("/api/items/{thriller}/audio.m4a")),
        ("GET", format!("/api/items/{thriller}/image")),
        ("GET", format!("/api/items/{thriller}/subtitles")),
        ("GET", format!("/api/items/{thriller}/subtitles/e0.vtt")),
        ("GET", format!("/api/items/{thriller}/subtitles/x0.vtt")),
        ("GET", format!("/api/hls/{thriller}-copy-x.none/master.m3u8")),
        ("GET", format!("/api/hls/{thriller}-copy-x.none/main.m3u8")),
        ("GET", format!("/api/hls/{thriller}-copy-x.none/init.mp4")),
        ("GET", format!("/api/hls/{thriller}-copy-x.none/0.m4s")),
        ("GET", "/api/libraries/Adults/items".to_string()),
    ];
    for (method, uri) in &routes {
        assert_eq!(s.call(method, uri, k, null.clone()).await.0, StatusCode::NOT_FOUND, "{uri}");
        // Players send the token in the URL instead.
        let sep = if uri.contains('?') { '&' } else { '?' };
        assert_eq!(s.call(method, &format!("{uri}{sep}t={kid_token}"), None, null.clone()).await.0, StatusCode::NOT_FOUND, "{uri} with ?t=");
    }
    let put = format!("/api/items/{thriller}/progress");
    assert_eq!(s.call("PUT", &put, k, json!({"position": 300.0})).await.0, StatusCode::NOT_FOUND);
    assert_eq!(s.call("PUT", &put, k, json!({"watched": true})).await.0, StatusCode::NOT_FOUND);
    assert_eq!(s.app.db.item(kid_id, thriller).unwrap().unwrap().position, 0.0, "nothing was recorded");

    // What the viewer may see does answer.
    let cartoon = s.id("Cartoon");
    assert_eq!(s.call("GET", &format!("/api/items/{cartoon}?t={kid_token}"), None, null.clone()).await.0, StatusCode::OK);
    assert_eq!(s.call("GET", &format!("/api/items/{cartoon}/subtitles"), k, null.clone()).await.0, StatusCode::OK);
    assert_eq!(s.call("PUT", &format!("/api/items/{cartoon}/progress"), k, json!({"position": 300.0})).await.0, StatusCode::OK);

    // Not signed in, or a made-up token: nothing.
    for (method, uri) in &routes {
        assert_eq!(s.call(method, uri, None, null.clone()).await.0, StatusCode::UNAUTHORIZED, "{uri}");
        assert_eq!(s.call(method, uri, Some("nope"), null.clone()).await.0, StatusCode::UNAUTHORIZED, "{uri}");
    }
    // The owner sees it.
    assert_eq!(s.call("GET", &format!("/api/items/{thriller}"), Some(&owner_token), null.clone()).await.0, StatusCode::OK);
}


#[tokio::test]
async fn playback_diagnostics_take_events_from_any_viewer() {
    let s = Server::new();
    let (_, _, kid_token) = owner_and_viewer(&s, &["Kids"]).await;
    let k = Some(kid_token.as_str());
    let one = json!([{"ts": 1.5, "item": 3, "pos": 12.25, "event": "audio_flow_stopped", "detail": "uri=http://h/f?t=SECRET"}]);
    assert_eq!(s.call("POST", "/api/diagnostics/playback", None, one.clone()).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(s.call("POST", "/api/diagnostics/playback", k, one).await.0, StatusCode::NO_CONTENT);
    assert_eq!(s.call("POST", "/api/diagnostics/playback", k, json!([])).await.0, StatusCode::NO_CONTENT);
    assert!(s.call("POST", "/api/diagnostics/playback", k, json!({"event": "x"})).await.0.is_client_error(), "not an array");

    let many: Vec<_> = (0..=DIAG_MAX_EVENTS).map(|i| json!({"event": format!("e{i}")})).collect();
    assert_eq!(s.call("POST", "/api/diagnostics/playback", k, json!(many)).await.0, StatusCode::PAYLOAD_TOO_LARGE);
    let fat = json!([{"event": "big", "detail": "x".repeat(DIAG_MAX_BODY)}]);
    assert_eq!(s.call("POST", "/api/diagnostics/playback", k, fat).await.0, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn owner_routes_turn_viewers_away() {
    let s = Server::new();
    let null = serde_json::Value::Null;
    let (_, kid_id, kid_token) = owner_and_viewer(&s, &["Kids"]).await;
    let k = Some(kid_token.as_str());
    let me = format!("/api/viewers/{kid_id}");
    for (method, uri, body) in [
        ("POST", "/api/viewers", json!({"name": "Sneaky", "libraries": ["Adults"]})),
        ("GET", me.as_str(), null.clone()),
        ("PUT", me.as_str(), json!({"name": "Kid", "libraries": ["Kids", "Adults"]})),
        ("DELETE", me.as_str(), null.clone()),
        ("POST", "/api/scan", null.clone()),
    ] {
        assert_eq!(s.call(method, uri, k, body.clone()).await.0, StatusCode::FORBIDDEN, "{method} {uri}");
        assert_eq!(s.call(method, uri, None, body).await.0, StatusCode::UNAUTHORIZED, "{method} {uri}");
    }
    assert_eq!(s.app.db.viewer(kid_id).unwrap().unwrap().libraries, ["Kids"], "nothing changed");
}

#[tokio::test]
async fn losing_a_folder_hides_its_progress_and_search_at_once() {
    let s = Server::new();
    let null = serde_json::Value::Null;
    let (owner_token, kid_id, kid_token) = owner_and_viewer(&s, &["Kids", "Adults"]).await;
    let k = Some(kid_token.as_str());
    let thriller = s.id("Thriller");
    s.call("PUT", &format!("/api/items/{thriller}/progress"), k, json!({"position": 300.0})).await;
    assert_eq!(titles(&s.call("GET", "/api/continue", k, null.clone()).await.1), ["Thriller"]);

    // The same token, after the owner unticks Adults.
    s.call("PUT", &format!("/api/viewers/{kid_id}"), Some(&owner_token), json!({"name": "Kid", "libraries": ["Kids"]})).await;
    assert!(titles(&s.call("GET", "/api/continue", k, null.clone()).await.1).is_empty());
    assert!(titles(&s.call("GET", "/api/search?q=thriller", k, null.clone()).await.1).is_empty());
    assert_eq!(s.call("GET", &format!("/api/items/{thriller}"), k, null.clone()).await.0, StatusCode::NOT_FOUND);
    assert_eq!(s.call("GET", "/api/libraries", k, null.clone()).await.1, json!([{"name": "Kids", "videos": 1, "tracks": 1}]));

    // Deleting the viewer ends their token.
    s.call("DELETE", &format!("/api/viewers/{kid_id}"), Some(&owner_token), null.clone()).await;
    assert_eq!(s.call("GET", "/api/libraries", k, null.clone()).await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn folders_gone_from_the_config_are_shown_to_no_one() {
    let s = Server::new();
    let null = serde_json::Value::Null;
    let (owner_token, _, _) = owner_and_viewer(&s, &["Kids"]).await;
    // Left in the catalog from a folder since removed from (or renamed in) the
    // config, and a viewer still holding a grant for it.
    let path = s._dir.path().join("Old/Ghost.mp4").to_string_lossy().into_owned();
    s.app.db.upsert(&Item { library: "Old".into(), kind: "movie".into(), path, title: "Ghost".into(), duration: 1000.0, ..Default::default() }).unwrap();
    let ghost = s.app.db.items(0, "Old").unwrap()[0].id;
    let old_id = s.app.db.create_viewer("Old", None, false, &["Old".into(), "Kids".into()]).unwrap();
    s.app.db.set_progress(old_id, ghost, 300.0, 1000.0).unwrap();
    s.app.db.add_favorite(old_id, &Favorite::Item { id: ghost }).unwrap();
    s.app.db.add_favorite(old_id, &Favorite::Show { library: "Old".into(), name: "Ghosts".into() }).unwrap();
    s.app.db.add_favorite(old_id, &Favorite::Artist { name: "Band".into() }).unwrap();
    let (_, signed) = s.call("POST", "/api/login", None, json!({"viewer": old_id})).await;
    let old_token = signed["token"].as_str().unwrap().to_string();

    for token in [old_token.as_str(), owner_token.as_str()] {
        let t = Some(token);
        for uri in [format!("/api/items/{ghost}"), format!("/api/items/{ghost}/file"), format!("/api/items/{ghost}/image"), "/api/libraries/Old/items".into()] {
            assert_eq!(s.call("GET", &uri, t, null.clone()).await.0, StatusCode::NOT_FOUND, "{uri}");
        }
        assert!(titles(&s.call("GET", "/api/search?q=ghost", t, null.clone()).await.1).is_empty());
        assert!(!titles(&s.call("GET", "/api/continue", t, null.clone()).await.1).contains(&"Ghost"));
        assert!(titles(&s.call("GET", "/api/favorites", t, null.clone()).await.1["movies"]).is_empty());
        assert_eq!(s.call("PUT", "/api/favorites", t, json!({"type": "item", "id": ghost})).await.0, StatusCode::NOT_FOUND);
        assert_eq!(s.call("PUT", "/api/favorites", t, json!({"type": "show", "library": "Old", "name": "Ghosts"})).await.0, StatusCode::NOT_FOUND);
        let (_, libs) = s.call("GET", "/api/libraries", t, null.clone()).await;
        assert!(libs.as_array().unwrap().iter().all(|l| l["name"] != "Old"), "{libs}");
    }

    // On the next start the leftovers and the stale grant are forgotten.
    s.app.db.forget_unregistered(&["Kids".into(), "Adults".into()]).unwrap();
    assert!(s.app.db.item(old_id, ghost).unwrap().is_none());
    assert_eq!(s.app.db.viewer(old_id).unwrap().unwrap().libraries, ["Kids"]);
    assert_eq!(s.app.db.favorites(old_id).unwrap(), [Favorite::Artist { name: "Band".into() }], "names not tied to a folder stay");
    assert_eq!(titles(&json!(s.app.db.items(0, "Kids").unwrap())), ["Cartoon", "Song"], "registered folders are kept");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn guesses_sent_at_once_still_stop_at_five() {
    let s = Server::new();
    let (owner_token, _, _) = owner_and_viewer(&s, &["Kids"]).await;
    let (_, teen) = s.call("POST", "/api/viewers", Some(&owner_token), json!({"name": "Teen", "pin": "4321"})).await;
    let teen_id = teen["id"].as_i64().unwrap();
    let tries: Vec<_> = (0..16)
        .map(|n| {
            let app = s.app.clone();
            tokio::spawn(async move {
                let body = json!({"viewer": teen_id, "secret": format!("{:04}", 1000 + n)}).to_string();
                let req = HttpRequest::post("/api/login").header("content-type", "application/json").body(Body::from(body)).unwrap();
                router(app).oneshot(req).await.unwrap().status()
            })
        })
        .collect();
    let mut checked = 0;
    for t in tries {
        match t.await.unwrap() {
            StatusCode::UNAUTHORIZED => checked += 1,
            StatusCode::TOO_MANY_REQUESTS => {}
            other => panic!("{other}"),
        }
    }
    assert_eq!(checked, 5, "only five guesses were checked");
}

#[tokio::test]
async fn albums_come_only_from_the_viewers_folders() {
    let s = Server::new();
    let null = serde_json::Value::Null;
    // Two albums by the same artist, one in each folder.
    for (lib, file, title, album) in [("Kids", "Lullaby.flac", "Lullaby", "Sleepy"), ("Kids", "Hush.flac", "Hush", "Sleepy"), ("Adults", "Blues.flac", "Blues", "Late")] {
        let path = s._dir.path().join(lib).join(file).to_string_lossy().into_owned();
        s.app.db.upsert(&Item {
            library: lib.into(), kind: "track".into(), path, title: title.into(), duration: 200.0,
            album: Some(album.into()), album_artist: Some("Band".into()), artist: Some("Band feat. Guest".into()),
            release_date: Some("2020-02-29".into()), year: Some(2020), genre: Some("Folk".into()), label: Some("Indie".into()),
            ..Default::default()
        })
        .unwrap();
    }
    let (_, owner) = s.call("POST", "/api/setup", None, json!({"name": "Mum", "password": "123456"})).await;
    let owner_token = owner["token"].as_str().unwrap().to_string();
    let (_, kid) = s.call("POST", "/api/viewers", Some(&owner_token), json!({"name": "Kid", "libraries": ["Kids"]})).await;
    let (_, signed) = s.call("POST", "/api/login", None, json!({"viewer": kid["id"]})).await;
    let kid_token = signed["token"].as_str().unwrap().to_string();
    let k = Some(kid_token.as_str());

    // Albums come only from the viewer's folders.
    let (status, albums) = s.call("GET", "/api/albums", k, null.clone()).await;
    assert_eq!(status, StatusCode::OK);
    let lullaby = s.id("Lullaby");
    assert_eq!(albums, json!([{
        "library": "Kids", "album": "Sleepy", "album_artist": "Band", "cover": s.id("Hush"), "year": 2020,
        "release_date": "2020-02-29", "genre": "Folk", "label": "Indie", "tracks": 2, "duration": 400.0,
        "quality": null, "track_ids": [s.id("Hush"), lullaby], "favorite": false,
    }]));
    assert_eq!(s.call("GET", "/api/albums?library=Adults", k, null.clone()).await.0, StatusCode::NOT_FOUND);
    assert_eq!(s.call("GET", "/api/albums?library=Kids", k, null.clone()).await.1, albums);
    let (_, all) = s.call("GET", "/api/albums", Some(&owner_token), null.clone()).await;
    assert_eq!(all.as_array().unwrap().iter().map(|a| a["album"].as_str().unwrap()).collect::<Vec<_>>(), ["Late", "Sleepy"]);
    let (_, it) = s.call("GET", &format!("/api/items/{lullaby}"), k, null.clone()).await;
    assert_eq!((it["artist"].as_str(), it["album_artist"].as_str(), it["release_date"].as_str()), (Some("Band feat. Guest"), Some("Band"), Some("2020-02-29")));
    assert_eq!(s.call("GET", "/api/albums", None, null.clone()).await.0, StatusCode::UNAUTHORIZED);
}


#[tokio::test]
async fn favorites_are_per_viewer_and_scoped_to_their_folders() {
    let s = Server::new();
    let null = serde_json::Value::Null;
    for (lib, file, title, kind, show, album) in [
        ("Kids", "Bluey.S01E01.mkv", "Magic Xylophone", "episode", Some("Bluey"), None),
        ("Kids", "Bluey.S01E02.mkv", "Hospital", "episode", Some("Bluey"), None),
        ("Kids", "Lullaby.flac", "Lullaby", "track", None, Some("Sleepy")),
        ("Adults", "Blues.flac", "Blues", "track", None, Some("Late")),
    ] {
        let path = s._dir.path().join(lib).join(file).to_string_lossy().into_owned();
        s.app.db.upsert(&Item {
            library: lib.into(), kind: kind.into(), path, title: title.into(), duration: 100.0, show: show.map(Into::into),
            season: show.map(|_| 1), episode: show.map(|_| if title == "Hospital" { 2 } else { 1 }),
            album: album.map(Into::into), album_artist: album.map(|_| "Band".into()), artist: album.map(|_| "Band".into()),
            ..Default::default()
        })
        .unwrap();
    }
    let (_, owner) = s.call("POST", "/api/setup", None, json!({"name": "Mum", "password": "123456"})).await;
    let owner_token = owner["token"].as_str().unwrap().to_string();
    let o = Some(owner_token.as_str());
    let (_, kid) = s.call("POST", "/api/viewers", o, json!({"name": "Kid", "libraries": ["Kids", "Adults"]})).await;
    let kid_id = kid["id"].as_i64().unwrap();
    let (_, signed) = s.call("POST", "/api/login", None, json!({"viewer": kid_id})).await;
    let kid_token = signed["token"].as_str().unwrap().to_string();
    let k = Some(kid_token.as_str());

    let (cartoon, song, blues) = (s.id("Cartoon"), s.id("Song"), s.id("Blues"));
    for body in [
        json!({"type": "item", "id": cartoon}),
        json!({"type": "item", "id": song}),
        json!({"type": "item", "id": blues}),
        json!({"type": "show", "library": "Kids", "name": "Bluey"}),
        json!({"type": "album", "album_artist": "Band", "album": "Late"}),
        json!({"type": "album", "library": "Kids", "album_artist": "band", "album": "sleepy"}),
        json!({"type": "artist", "name": "Band"}),
    ] {
        assert_eq!(s.call("PUT", "/api/favorites", k, body.clone()).await.0, StatusCode::NO_CONTENT, "{body}");
    }
    assert_eq!(s.call("PUT", "/api/favorites", k, json!({"type": "item", "id": song})).await.0, StatusCode::NO_CONTENT, "again is fine");
    assert_eq!(s.call("PUT", "/api/favorites", k, json!({"type": "item", "id": 9999})).await.0, StatusCode::NOT_FOUND);
    assert_eq!(s.call("PUT", "/api/favorites", k, json!({"type": "show", "library": "Nope", "name": "X"})).await.0, StatusCode::NOT_FOUND);
    assert_eq!(s.call("PUT", "/api/favorites", k, json!({"type": "artist", "name": " "})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(s.call("PUT", "/api/favorites", k, json!({"type": "planet", "name": "Mars"})).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(s.call("GET", "/api/favorites", None, null.clone()).await.0, StatusCode::UNAUTHORIZED);

    let (status, favs) = s.call("GET", "/api/favorites", k, null.clone()).await;
    assert_eq!(status, StatusCode::OK, "{favs}");
    assert_eq!(titles(&favs["movies"]), ["Cartoon"]);
    assert_eq!(titles(&favs["tracks"]), ["Blues", "Song"], "newest first");
    assert_eq!(favs["tracks"][0]["favorite"], true);
    assert_eq!(favs["shows"], json!([{"library": "Kids", "name": "Bluey", "episodes": 2, "cover": s.id("Magic Xylophone")}]));
    let albums: Vec<_> = favs["albums"].as_array().unwrap().iter().map(|a| (a["album"].as_str().unwrap(), a["favorite"].as_bool().unwrap())).collect();
    assert_eq!(albums, [("Sleepy", true), ("Late", true)]);
    assert_eq!(favs["artists"], json!([{"name": "Band", "albums": 2, "tracks": 2, "cover": s.id("Blues")}]));

    // The flag shows on items and albums, for this viewer only.
    assert_eq!(s.call("GET", &format!("/api/items/{song}"), k, null.clone()).await.1["favorite"], true);
    assert_eq!(s.call("GET", &format!("/api/items/{song}"), o, null.clone()).await.1["favorite"], false);
    let (_, kid_albums) = s.call("GET", "/api/albums", k, null.clone()).await;
    assert!(kid_albums.as_array().unwrap().iter().all(|a| a["favorite"] == true));
    let (_, owner_albums) = s.call("GET", "/api/albums", o, null.clone()).await;
    assert!(owner_albums.as_array().unwrap().iter().all(|a| a["favorite"] == false));
    let (_, owner_favs) = s.call("GET", "/api/favorites", o, null.clone()).await;
    assert_eq!(owner_favs, json!({"movies": [], "episodes": [], "tracks": [], "shows": [], "albums": [], "artists": []}));

    // Unticking a folder hides its favorites; ticking it again brings them back.
    s.call("PUT", &format!("/api/viewers/{kid_id}"), o, json!({"name": "Kid", "libraries": ["Kids"]})).await;
    let (_, favs) = s.call("GET", "/api/favorites", k, null.clone()).await;
    assert_eq!(titles(&favs["tracks"]), ["Song"]);
    assert_eq!(favs["albums"].as_array().unwrap().len(), 1);
    assert_eq!(favs["artists"][0]["tracks"], 1);
    s.call("PUT", &format!("/api/viewers/{kid_id}"), o, json!({"name": "Kid", "libraries": ["Adults"]})).await;
    let (_, favs) = s.call("GET", "/api/favorites", k, null.clone()).await;
    assert_eq!((titles(&favs["movies"]), titles(&favs["tracks"])), (vec![], vec!["Blues"]));
    assert_eq!(favs["shows"], json!([]));
    s.call("PUT", &format!("/api/viewers/{kid_id}"), o, json!({"name": "Kid", "libraries": ["Kids", "Adults"]})).await;
    assert_eq!(titles(&s.call("GET", "/api/favorites", k, null.clone()).await.1["tracks"]), ["Blues", "Song"]);

    // Removing takes the same body.
    for body in [json!({"type": "item", "id": blues}), json!({"type": "album", "album_artist": "BAND", "album": "late"}), json!({"type": "show", "library": "Kids", "name": "Bluey"})] {
        assert_eq!(s.call("DELETE", "/api/favorites", k, body).await.0, StatusCode::NO_CONTENT);
    }
    let (_, favs) = s.call("GET", "/api/favorites", k, null.clone()).await;
    assert_eq!(titles(&favs["tracks"]), ["Song"]);
    assert_eq!(favs["albums"].as_array().unwrap().iter().map(|a| a["album"].as_str().unwrap()).collect::<Vec<_>>(), ["Sleepy"]);
    assert_eq!(favs["shows"], json!([]));

    // Removing the viewer removes their favorites.
    s.call("DELETE", &format!("/api/viewers/{kid_id}"), o, null.clone()).await;
    assert!(s.app.db.favorites(kid_id).unwrap().is_empty());
}

#[tokio::test]
async fn codes_are_checked_and_guessing_is_slowed() {
    let s = Server::new();
    let null = serde_json::Value::Null;
    let (_, owner) = s.call("POST", "/api/setup", None, json!({"name": "Mum", "password": "letmein"})).await;
    let owner_token = owner["token"].as_str().unwrap().to_string();
    let owner_id = owner["viewer"]["id"].as_i64().unwrap();
    let o = Some(owner_token.as_str());

    assert_eq!(s.call("POST", "/api/login", None, json!({"viewer": owner_id})).await.0, StatusCode::UNAUTHORIZED, "the owner always needs the code");
    assert_eq!(s.call("POST", "/api/login", None, json!({"viewer": owner_id, "secret": "letmein"})).await.0, StatusCode::OK);
    assert_eq!(s.call("PUT", &format!("/api/viewers/{owner_id}"), o, json!({"name": "Mum", "pin": ""})).await.0, StatusCode::BAD_REQUEST, "can't drop the owner's code");
    assert_eq!(s.call("DELETE", &format!("/api/viewers/{owner_id}"), o, null.clone()).await.0, StatusCode::BAD_REQUEST);

    let (_, teen) = s.call("POST", "/api/viewers", o, json!({"name": "Teen", "pin": "4321", "libraries": ["Kids"]})).await;
    let teen_id = teen["id"].as_i64().unwrap();
    assert_eq!(teen["locked"], true);
    assert_eq!(s.call("POST", "/api/viewers", o, json!({"name": "teen"})).await.0, StatusCode::CONFLICT, "names are unique, any case");
    assert_eq!(s.call("POST", "/api/viewers", o, json!({"name": "Tot", "pin": "12a4"})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(s.call("POST", "/api/login", None, json!({"viewer": teen_id})).await.0, StatusCode::UNAUTHORIZED);
    let (_, signed) = s.call("POST", "/api/login", None, json!({"viewer": teen_id, "secret": "4321"})).await;
    let teen_token = signed["token"].as_str().unwrap().to_string();

    // A new PIN signs out devices that knew the old one.
    s.call("PUT", &format!("/api/viewers/{teen_id}"), o, json!({"name": "Teen", "pin": "8765", "libraries": ["Kids"]})).await;
    assert_eq!(s.call("GET", "/api/libraries", Some(&teen_token), null.clone()).await.0, StatusCode::UNAUTHORIZED);

    for _ in 0..5 {
        assert_eq!(s.call("POST", "/api/login", None, json!({"viewer": teen_id, "secret": "0000"})).await.0, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(s.call("POST", "/api/login", None, json!({"viewer": teen_id, "secret": "8765"})).await.0, StatusCode::TOO_MANY_REQUESTS, "locked even with the right PIN");

    assert_eq!(s.call("DELETE", &format!("/api/viewers/{teen_id}"), o, null.clone()).await.0, StatusCode::NO_CONTENT);
    let (_, list) = s.call("GET", "/api/viewers", None, null.clone()).await;
    assert_eq!(list.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn recent_and_paged_library_items_are_scoped_and_sorted() {
    let s = Server::new();
    let null = serde_json::Value::Null;
    // Set explicit added times on the default items and add a show + extra film.
    let cartoon = s.id("Cartoon");
    let thriller = s.id("Thriller");
    let song = s.id("Song");
    s.app.db.upsert(&Item {
        library: "Kids".into(), kind: "movie".into(), path: s.app.db.item(0, cartoon).unwrap().unwrap().path,
        title: "Cartoon".into(), year: Some(2021), duration: 1000.0, ..Default::default()
    }).unwrap();
    for (lib, file, title, kind, show, season, episode, added) in [
        ("Kids", "Bluey.S01E01.mkv", "Magic Xylophone", "episode", Some("Bluey"), Some(1), Some(1), 200),
        ("Kids", "Bluey.S02E01.mkv", "Dance Mode", "episode", Some("Bluey"), Some(2), Some(1), 500),
        ("Kids", "Older.mp4", "Older", "movie", None, None, None, 100),
        ("Adults", "Drama.S01E01.mkv", "Pilot", "episode", Some("Drama"), Some(1), Some(1), 600),
    ] {
        let path = s._dir.path().join(lib).join(file).to_string_lossy().into_owned();
        s.app.db.upsert(&Item {
            library: lib.into(), kind: kind.into(), path, title: title.into(), duration: 500.0,
            show: show.map(Into::into), season, episode, added, ..Default::default()
        }).unwrap();
    }
    let (owner_token, _, kid_token) = owner_and_viewer(&s, &["Kids"]).await;
    let o = Some(owner_token.as_str());
    let k = Some(kid_token.as_str());

    // Auth required.
    assert_eq!(s.call("GET", "/api/recent", None, null.clone()).await.0, StatusCode::UNAUTHORIZED);

    // Kid sees only Kids: Cartoon (added=now), Bluey (added=500), Older (added=100); Song excluded.
    let (status, kid_recent) = s.call("GET", "/api/recent", k, null.clone()).await;
    assert_eq!(status, StatusCode::OK, "{kid_recent}");
    let entries = kid_recent.as_array().unwrap();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0]["type"], "movie");
    assert_eq!(entries[0]["title"], "Cartoon");
    assert!(entries[0]["added"].as_i64().unwrap() > 500);
    assert_eq!(entries[1], json!({
        "type": "show", "library": "Kids", "name": "Bluey", "added": 500,
        "latest": s.id("Dance Mode"), "cover": s.id("Magic Xylophone"), "seasons": 2, "episodes": 2,
    }));
    assert_eq!(entries[2]["type"], "movie");
    assert_eq!(entries[2]["title"], "Older");
    assert_eq!(entries[2]["added"], 100);

    // `?limit=` caps the entries returned.
    let (_, limited) = s.call("GET", "/api/recent?limit=2", k, null.clone()).await;
    assert_eq!(limited.as_array().unwrap().len(), 2);

    // Owner sees Adults too: Thriller & Cartoon (added=now), Drama (600), Bluey (500), Older (100).
    let (_, owner_recent) = s.call("GET", "/api/recent?limit=10", o, null.clone()).await;
    let owner_names: Vec<&str> = owner_recent.as_array().unwrap().iter()
        .map(|e| e["title"].as_str().or_else(|| e["name"].as_str()).unwrap())
        .collect();
    assert_eq!(owner_names.len(), 5);
    assert!(owner_names.contains(&"Thriller") && owner_names.contains(&"Drama"));
    assert_eq!(owner_names[2..], ["Drama", "Bluey", "Older"]);
    let _ = (thriller, song);

    // Paged and sorted library items: Kids has 5 items (Cartoon, Song, Magic Xylophone, Dance Mode, Older).
    let (status, headers, page) = s.call_full("GET", "/api/libraries/Kids/items?sort=added&limit=2&offset=2", k, null.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get("x-total-count").unwrap().to_str().unwrap(), "5");
    assert_eq!(titles(&page), ["Dance Mode", "Magic Xylophone"]);
    assert_eq!(page[0]["added"], 500);

    // Default (no params) keeps title order and returns all items.
    let (status, headers, all) = s.call_full("GET", "/api/libraries/Kids/items", k, null.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get("x-total-count").unwrap().to_str().unwrap(), "5");
    assert_eq!(all.as_array().unwrap().len(), 5);

    // Invalid sort value is rejected; hidden library stays 404.
    assert_eq!(s.call("GET", "/api/libraries/Kids/items?sort=bogus", k, null.clone()).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(s.call("GET", "/api/libraries/Adults/items?sort=added&limit=10", k, null.clone()).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn album_cover_priority_and_owner_clear_endpoint() {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    const LOCAL_JPEG: &[u8] = &[
        0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0x01, 0x01, 0x00, 0x00, 0x01,
    ];
    const REMOTE_JPEG: &[u8] = &[
        0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0x01, 0x02, 0x00, 0x00, 0x02,
    ];

    let dir = tempfile::tempdir().unwrap();
    let hits = Arc::new(AtomicU64::new(0));
    let hits_route = hits.clone();
    let base_holder: Arc<std::sync::OnceLock<String>> = Arc::new(std::sync::OnceLock::new());
    let base_route = base_holder.clone();

    let mock = Router::new()
        .route(
            "/search",
            get(move || {
                let hits = hits_route.clone();
                let base = base_route.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    let b = base.get().unwrap();
                    axum::Json(json!({
                        "results": [{
                            "artistName": "Daft Punk",
                            "collectionName": "Discovery",
                            "artworkUrl100": format!("{b}/img/100x100bb.jpg")
                        }]
                    }))
                }
            }),
        )
        .route("/img/600x600bb.jpg", get(|| async { REMOTE_JPEG }));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    base_holder.set(base.clone()).unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock).await;
    });

    let mut config: Config = serde_json::from_value(json!({
        "data_dir": dir.path().join("data"),
        "fetch_covers": true
    }))
    .unwrap();
    config.libraries.push(Library { name: "Music".into(), path: dir.path().join("Music") });
    let db: Db = Arc::new(Sqlite::memory());

    // Album 1: has local cover.jpg beside the audio file.
    let local_dir = dir.path().join("Music").join("LocalAlbum");
    std::fs::create_dir_all(&local_dir).unwrap();
    std::fs::write(local_dir.join("cover.jpg"), LOCAL_JPEG).unwrap();
    let local_track_path = local_dir.join("01.flac");
    std::fs::write(&local_track_path, b"").unwrap();
    db.upsert(&Item {
        library: "Music".into(),
        kind: "track".into(),
        path: local_track_path.to_string_lossy().into_owned(),
        title: "Local Track".into(),
        album: Some("Discovery".into()),
        album_artist: Some("Daft Punk".into()),
        artist: Some("Daft Punk".into()),
        duration: 200.0,
        ..Default::default()
    })
    .unwrap();

    // Album 2: no local art and no embedded art -> fetched online.
    let remote_dir = dir.path().join("Music").join("RemoteAlbum");
    std::fs::create_dir_all(&remote_dir).unwrap();
    let remote_track_path = remote_dir.join("01.flac");
    std::fs::write(&remote_track_path, b"").unwrap();
    db.upsert(&Item {
        library: "Music".into(),
        kind: "track".into(),
        path: remote_track_path.to_string_lossy().into_owned(),
        title: "Remote Track".into(),
        album: Some("Discovery".into()),
        album_artist: Some("Daft Punk".into()),
        artist: Some("Daft Punk".into()),
        duration: 200.0,
        ..Default::default()
    })
    .unwrap();

    let hls = Arc::new(Hls::new(dir.path().join("hls"), "ffmpeg".into(), Encoder::Software).unwrap());
    let covers = Arc::new(
        Covers::with_options(
            config.data_dir.join("cache").join("albums"),
            Arc::new(Http::new().unwrap()),
            base.clone(),
            base.clone(),
            base,
            Duration::from_secs(3600),
            Duration::ZERO,
        )
        .unwrap(),
    );
    let iptv = Arc::new(Iptv::new(db.clone(), None, config.data_dir.join("cache").join("iptv-logos")).unwrap());
    let app = crate::app(config, db, hls.clone(), covers, iptv).unwrap();
    let s = Server { app, hls, _dir: dir };

    let (owner_token, _, kid_token) = owner_and_viewer(&s, &["Music"]).await;
    let items = s.app.db.items(0, "Music").unwrap();
    let local_id = items.iter().find(|i| i.title == "Local Track").unwrap().id;
    let remote_id = items.iter().find(|i| i.title == "Remote Track").unwrap().id;

    // Helper to fetch raw image bytes.
    let get_img = |id: i64, token: &str| {
        let app = s.app.clone();
        let token = token.to_string();
        async move {
            let req = HttpRequest::builder()
                .method("GET")
                .uri(format!("/api/items/{id}/image"))
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap();
            let res = router(app).oneshot(req).await.unwrap();
            let status = res.status();
            let bytes = to_bytes(res.into_body(), 1 << 20).await.unwrap();
            (status, bytes.to_vec())
        }
    };

    // 1. Local cover.jpg wins; online API is NOT called.
    let (status, bytes) = get_img(local_id, &owner_token).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, LOCAL_JPEG);
    assert_eq!(hits.load(Ordering::SeqCst), 0, "local cover must win without online lookup");

    // 2. Missing local/embedded art does NOT block /image: returns 404 right
    //    away and queues a background lookup.
    let (status, _) = get_img(remote_id, &owner_token).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "/image must not block on remote fetch");
    assert_eq!(hits.load(Ordering::SeqCst), 0, "no synchronous HTTP call during /image");

    // Background worker fetches and caches the cover.
    assert_eq!(s.app.covers.drain_once().await, 1);
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // Now /image serves the cached cover immediately without hitting upstream.
    let (status, bytes) = get_img(remote_id, &owner_token).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, REMOTE_JPEG);
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // 3. DELETE /api/albums/cover is owner-only and clears the cache.
    let clear_body = json!({ "album_artist": "Daft Punk", "album": "Discovery" });
    assert_eq!(s.call("DELETE", "/api/albums/cover", None, clear_body.clone()).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(s.call("DELETE", "/api/albums/cover", Some(&kid_token), clear_body.clone()).await.0, StatusCode::FORBIDDEN);
    assert_eq!(
        s.call("DELETE", "/api/albums/cover", Some(&owner_token), json!({ "album": "   " })).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        s.call("DELETE", "/api/albums/cover", Some(&owner_token), clear_body).await.0,
        StatusCode::NO_CONTENT
    );

    // After clearing, /image returns 404 right away and re-queues in background.
    let (status, _) = get_img(remote_id, &owner_token).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(s.app.covers.drain_once().await, 1);
    let (status, bytes) = get_img(remote_id, &owner_token).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, REMOTE_JPEG);
    assert_eq!(hits.load(Ordering::SeqCst), 2);

    // 4. enqueue_missing_covers skips albums with local/embedded art and only
    //    queues albums missing both.
    let missing_dir = s._dir.path().join("Music").join("MissingOnly");
    std::fs::create_dir_all(&missing_dir).unwrap();
    let missing_path = missing_dir.join("01.flac");
    std::fs::write(&missing_path, b"").unwrap();
    s.app.db.upsert(&Item {
        library: "Music".into(),
        kind: "track".into(),
        path: missing_path.to_string_lossy().into_owned(),
        title: "Missing Track".into(),
        album: Some("Homework".into()),
        album_artist: Some("Daft Punk".into()),
        artist: Some("Daft Punk".into()),
        duration: 200.0,
        ..Default::default()
    })
    .unwrap();
    enqueue_missing_covers(&s.app);
    // Only "Homework" is queued (Discovery is already cached and has a local-art track).
    assert_eq!(s.app.covers.drain_once().await, 1);
}

#[tokio::test]
async fn iptv_source_crud_owner_auth_filtering_favorites_and_play_modes() {
    let s = Server::new();
    let null = serde_json::Value::Null;
    let (owner_token, _kid_id, kid_token) = owner_and_viewer(&s, &["Kids"]).await;
    let o = Some(owner_token.as_str());
    let k = Some(kid_token.as_str());

    // Owner-only enforcement on source management.
    for (method, uri, body) in [
        ("GET", "/api/iptv/sources", null.clone()),
        ("POST", "/api/iptv/sources", json!({"name": "Bad", "url": "https://example.com/a.m3u"})),
        ("PUT", "/api/iptv/sources/1", json!({"name": "Bad"})),
        ("DELETE", "/api/iptv/sources/1", null.clone()),
        ("POST", "/api/iptv/sources/1/refresh", null.clone()),
    ] {
        assert_eq!(s.call(method, uri, k, body.clone()).await.0, StatusCode::FORBIDDEN, "{method} {uri}");
        assert_eq!(s.call(method, uri, None, body).await.0, StatusCode::UNAUTHORIZED, "{method} {uri}");
    }

    // Validation errors.
    assert_eq!(
        s.call("POST", "/api/iptv/sources", o, json!({"name": "Bad", "url": "ftp://example.com/a.m3u"})).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        s.call("POST", "/api/iptv/sources", o, json!({"name": "Bad", "url": "https://example.com/a.m3u", "refresh_secs": 10})).await.0,
        StatusCode::BAD_REQUEST
    );

    // Create source -> 201 Created.
    let (status, created) = s
        .call(
            "POST",
            "/api/iptv/sources",
            o,
            json!({"name": "Home TV", "url": "https://example.com/tv.m3u", "epg_url": "https://example.com/epg.xml"}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let sid = created["id"].as_i64().unwrap();
    assert_eq!(created["name"], "Home TV");
    assert_eq!(created["refresh_secs"], 21_600);
    assert_eq!(created["enabled"], true);
    assert_eq!(created["channel_count"], 0);

    // Refresh endpoint -> 202 Accepted (and 404 for unknown).
    assert_eq!(s.call("POST", &format!("/api/iptv/sources/{sid}/refresh"), o, null.clone()).await.0, StatusCode::ACCEPTED);
    assert_eq!(s.call("POST", "/api/iptv/sources/999/refresh", o, null.clone()).await.0, StatusCode::NOT_FOUND);

    // Seed channels & EPG for this source directly so we test viewer APIs deterministically.
    let now = dimsum_core::iptv::now_unix();
    s.app
        .db
        .iptv_replace_channels(
            sid,
            &[
                dimsum_core::db::IptvChannelInput {
                    tvg_id: "bbc1.uk".into(),
                    name: "BBC One".into(),
                    group_name: "UK".into(),
                    logo: "https://img/bbc1.png".into(),
                    url: "https://cdn.example.com/bbc1.m3u8".into(),
                    user_agent: None,
                    referrer: None,
                },
                dimsum_core::db::IptvChannelInput {
                    tvg_id: "sport1".into(),
                    name: "Sport Raw TS".into(),
                    group_name: "Sports".into(),
                    logo: "".into(),
                    url: "http://iptv.example.com/live/123.ts".into(),
                    user_agent: None,
                    referrer: None,
                },
                dimsum_core::db::IptvChannelInput {
                    tvg_id: "ua.hls".into(),
                    name: "Protected HLS".into(),
                    group_name: "Sports".into(),
                    logo: "".into(),
                    url: "https://cdn.example.com/protected.m3u8".into(),
                    user_agent: Some("CustomUA/1.0".into()),
                    referrer: None,
                },
            ],
            now,
        )
        .unwrap();
    s.app
        .db
        .iptv_replace_epg(
            sid,
            &[
                dimsum_core::db::IptvEpgProgram {
                    channel_tvg_id: "bbc1.uk".into(),
                    start: now - 300,
                    stop: now + 300,
                    title: "Six O'Clock News".into(),
                    description: "Daily news".into(),
                },
                dimsum_core::db::IptvEpgProgram {
                    channel_tvg_id: "bbc1.uk".into(),
                    start: now + 300,
                    stop: now + 900,
                    title: "Weather".into(),
                    description: "Forecast".into(),
                },
            ],
        )
        .unwrap();

    // Owner sees updated channel_count in GET /api/iptv/sources.
    let (status, sources) = s.call("GET", "/api/iptv/sources", o, null.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(sources[0]["channel_count"], 3);

    // Any signed-in viewer can list groups & channels.
    assert_eq!(s.call("GET", "/api/iptv/groups", None, null.clone()).await.0, StatusCode::UNAUTHORIZED);
    let (status, groups) = s.call("GET", "/api/iptv/groups", k, null.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(groups, json!([{"name": "Sports", "count": 2}, {"name": "UK", "count": 1}]));

    // Full channel list includes EPG now/next.
    let (status, channels) = s.call("GET", "/api/iptv/channels", k, null.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(channels.as_array().unwrap().len(), 3);
    let bbc = &channels[0];
    let bbc_id = bbc["id"].as_i64().unwrap();
    let raw_ts_id = channels[1]["id"].as_i64().unwrap();
    let ua_hls_id = channels[2]["id"].as_i64().unwrap();
    assert_eq!(bbc["group"], "UK");
    assert_eq!(bbc["now"]["title"], "Six O'Clock News");
    assert_eq!(bbc["now"]["description"], "Daily news");
    assert_eq!(bbc["next"]["title"], "Weather");

    // Group & search filtering.
    let (_, sports) = s.call("GET", "/api/iptv/channels?group=Sports", k, null.clone()).await;
    assert_eq!(sports.as_array().unwrap().len(), 2);
    let (_, searched) = s.call("GET", "/api/iptv/channels?q=bbc", k, null.clone()).await;
    assert_eq!(searched.as_array().unwrap().len(), 1);
    assert_eq!(searched[0]["id"], bbc_id);

    // Per-viewer favorites.
    assert_eq!(s.call("PUT", &format!("/api/iptv/channels/{bbc_id}/favorite"), k, null.clone()).await.0, StatusCode::NO_CONTENT);
    let (_, kid_favs) = s.call("GET", "/api/iptv/channels?favorites_only=true", k, null.clone()).await;
    assert_eq!(kid_favs.as_array().unwrap().len(), 1);
    assert_eq!(kid_favs[0]["id"], bbc_id);
    assert_eq!(kid_favs[0]["favorite"], true);

    // Owner doesn't see Kid's favorite.
    let (_, owner_favs) = s.call("GET", "/api/iptv/channels?favorites_only=true", o, null.clone()).await;
    assert!(owner_favs.as_array().unwrap().is_empty());

    // Remove favorite.
    assert_eq!(s.call("DELETE", &format!("/api/iptv/channels/{bbc_id}/favorite"), k, null.clone()).await.0, StatusCode::NO_CONTENT);
    let (_, kid_favs_after) = s.call("GET", "/api/iptv/channels?favorites_only=true", k, null.clone()).await;
    assert!(kid_favs_after.as_array().unwrap().is_empty());

    // /play mode selection: direct HLS vs live ffmpeg repackage (raw TS & custom headers).
    let (status, direct_play) = s.call("GET", &format!("/api/iptv/channels/{bbc_id}/play"), k, null.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(direct_play["mode"], "direct");
    assert_eq!(direct_play["url"], "https://cdn.example.com/bbc1.m3u8");

    let (status, ts_play) = s.call("GET", &format!("/api/iptv/channels/{raw_ts_id}/play"), k, null.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ts_play["mode"], "hls");
    assert!(ts_play["url"].as_str().unwrap().starts_with(&format!("/api/hls/live-{raw_ts_id}-")));
    assert!(ts_play["url"].as_str().unwrap().contains("/index.m3u8?t="));

    let (status, ua_play) = s.call("GET", &format!("/api/iptv/channels/{ua_hls_id}/play"), k, null.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ua_play["mode"], "hls", "custom user-agent forces server-side HLS repackage");

    // Disabling a source hides its channels and groups from viewers.
    let (status, updated) = s.call("PUT", &format!("/api/iptv/sources/{sid}"), o, json!({"enabled": false, "epg_url": null})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["enabled"], false);
    assert!(updated["epg_url"].is_null());
    assert!(s.call("GET", "/api/iptv/channels", k, null.clone()).await.1.as_array().unwrap().is_empty());
    assert!(s.call("GET", "/api/iptv/groups", k, null.clone()).await.1.as_array().unwrap().is_empty());
    assert_eq!(s.call("GET", &format!("/api/iptv/channels/{bbc_id}/play"), k, null.clone()).await.0, StatusCode::NOT_FOUND);

    // Deleting a source returns 204 and cascades.
    assert_eq!(s.call("DELETE", &format!("/api/iptv/sources/{sid}"), o, null.clone()).await.0, StatusCode::NO_CONTENT);
    assert_eq!(s.call("DELETE", &format!("/api/iptv/sources/{sid}"), o, null.clone()).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn iptv_clean_categories_filters_and_paging() {
    let s = Server::new();
    let null = serde_json::Value::Null;
    let (owner_token, _kid_id, kid_token) = owner_and_viewer(&s, &["Kids"]).await;
    let o = Some(owner_token.as_str());
    let k = Some(kid_token.as_str());
    let now = dimsum_core::iptv::now_unix();

    // Create three sources: two active with channels, one active empty, one disabled.
    let (_, src_a) = s
        .call("POST", "/api/iptv/sources", o, json!({"name": "China (Free-TV)", "url": "https://secret.example.com/china.m3u"}))
        .await;
    let sid_a = src_a["id"].as_i64().unwrap();
    let (_, src_b) = s
        .call("POST", "/api/iptv/sources", o, json!({"name": "World News", "url": "https://secret.example.com/news.m3u"}))
        .await;
    let sid_b = src_b["id"].as_i64().unwrap();
    let (_, src_empty) = s
        .call("POST", "/api/iptv/sources", o, json!({"name": "Empty", "url": "https://secret.example.com/empty.m3u"}))
        .await;
    let _sid_empty = src_empty["id"].as_i64().unwrap();
    let (_, src_dis) = s
        .call("POST", "/api/iptv/sources", o, json!({"name": "Disabled", "url": "https://secret.example.com/dis.m3u"}))
        .await;
    let sid_dis = src_dis["id"].as_i64().unwrap();
    s.app.db.iptv_record_error(sid_a, "transient secret error").unwrap();

    s.app
        .db
        .iptv_replace_channels(
            sid_a,
            &[
                dimsum_core::db::IptvChannelInput {
                    tvg_id: "c1".into(),
                    name: "CCTV-9".into(),
                    group_name: "Culture;Documentary".into(),
                    logo: "".into(),
                    url: "https://cdn.example.com/c1.m3u8".into(),
                    user_agent: None,
                    referrer: None,
                },
                dimsum_core::db::IptvChannelInput {
                    tvg_id: "c2".into(),
                    name: "CCTV-13".into(),
                    group_name: "Documentary;News".into(),
                    logo: "".into(),
                    url: "https://cdn.example.com/c2.m3u8".into(),
                    user_agent: None,
                    referrer: None,
                },
                dimsum_core::db::IptvChannelInput {
                    tvg_id: "c3".into(),
                    name: "Travel China".into(),
                    group_name: "Culture | Lifestyle; Travel | culture".into(),
                    logo: "".into(),
                    url: "https://cdn.example.com/c3.m3u8".into(),
                    user_agent: None,
                    referrer: None,
                },
            ],
            now,
        )
        .unwrap();
    s.app
        .db
        .iptv_replace_channels(
            sid_b,
            &[
                dimsum_core::db::IptvChannelInput {
                    tvg_id: "n1".into(),
                    name: "BBC News".into(),
                    group_name: "News;Documentary".into(),
                    logo: "".into(),
                    url: "https://cdn.example.com/n1.m3u8".into(),
                    user_agent: None,
                    referrer: None,
                },
                dimsum_core::db::IptvChannelInput {
                    tvg_id: "n2".into(),
                    name: "Al Jazeera".into(),
                    group_name: "news".into(),
                    logo: "".into(),
                    url: "https://cdn.example.com/n2.m3u8".into(),
                    user_agent: None,
                    referrer: None,
                },
            ],
            now,
        )
        .unwrap();
    s.app
        .db
        .iptv_replace_channels(
            sid_dis,
            &[dimsum_core::db::IptvChannelInput {
                tvg_id: "d1".into(),
                name: "Hidden".into(),
                group_name: "Hidden".into(),
                logo: "".into(),
                url: "https://cdn.example.com/d1.m3u8".into(),
                user_agent: None,
                referrer: None,
            }],
            now,
        )
        .unwrap();
    assert_eq!(
        s.call("PUT", &format!("/api/iptv/sources/{sid_dis}"), o, json!({"enabled": false})).await.0,
        StatusCode::OK
    );

    // GET /api/iptv/groups returns clean individual categories sorted by count DESC, name ASC.
    // Counts: Documentary=3, News=3, Culture=2, Lifestyle=1, Travel=1.
    let (status, groups) = s.call("GET", "/api/iptv/groups", k, null.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        groups,
        json!([
            {"name": "Documentary", "count": 3},
            {"name": "News", "count": 3},
            {"name": "Culture", "count": 2},
            {"name": "Lifestyle", "count": 1},
            {"name": "Travel", "count": 1},
        ])
    );

    // GET /api/iptv/groups?source_id= scopes categories to that source.
    let (status, groups_b) = s.call("GET", &format!("/api/iptv/groups?source_id={sid_b}"), k, null.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        groups_b,
        json!([
            {"name": "News", "count": 2},
            {"name": "Documentary", "count": 1},
        ])
    );

    // GET /api/iptv/filters requires auth, is viewer-accessible, and does not leak URLs or errors.
    assert_eq!(s.call("GET", "/api/iptv/filters", None, null.clone()).await.0, StatusCode::UNAUTHORIZED);
    let (status, filters) = s.call("GET", "/api/iptv/filters", k, null.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(filters["total_channels"], 5);
    assert_eq!(
        filters["sources"],
        json!([
            {"id": sid_a, "name": "China (Free-TV)", "channel_count": 3},
            {"id": sid_b, "name": "World News", "channel_count": 2},
        ])
    );
    assert_eq!(filters["groups"], groups);
    let filters_str = filters.to_string();
    assert!(!filters_str.contains("secret.example.com"), "must not leak source URLs");
    assert!(!filters_str.contains("last_error"), "must not leak source errors");
    assert!(!filters_str.contains("transient secret error"), "must not leak error messages");

    // GET /api/iptv/filters?source_id= scopes groups and total_channels while keeping sources list.
    let (status, filters_b) = s.call("GET", &format!("/api/iptv/filters?source_id={sid_b}"), k, null.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(filters_b["total_channels"], 2);
    assert_eq!(filters_b["sources"].as_array().unwrap().len(), 2);
    assert_eq!(filters_b["groups"], groups_b);

    // Multi-tag group matching (case-insensitive) + clean primary `group` and `groups` array.
    let (status, headers, docs) = s.call_full("GET", "/api/iptv/channels?group=documentary", k, null.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get("x-total-count").unwrap(), "3");
    let doc_arr = docs.as_array().unwrap();
    assert_eq!(doc_arr.len(), 3);
    assert_eq!(doc_arr[0]["name"], "CCTV-9");
    assert_eq!(doc_arr[0]["group"], "Culture");
    assert_eq!(doc_arr[0]["groups"], json!(["Culture", "Documentary"]));
    assert_eq!(doc_arr[1]["name"], "CCTV-13");
    assert_eq!(doc_arr[1]["group"], "Documentary");
    assert_eq!(doc_arr[1]["groups"], json!(["Documentary", "News"]));
    assert_eq!(doc_arr[2]["name"], "BBC News");
    assert_eq!(doc_arr[2]["group"], "News");
    assert_eq!(doc_arr[2]["groups"], json!(["News", "Documentary"]));

    // Paging with limit/offset + X-Total-Count header.
    let (status, headers, all) = s.call_full("GET", "/api/iptv/channels", k, null.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get("x-total-count").unwrap(), "5");
    assert_eq!(all.as_array().unwrap().len(), 5);

    let (status, headers, page1) = s.call_full("GET", "/api/iptv/channels?limit=2&offset=0", k, null.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get("x-total-count").unwrap(), "5");
    let p1: Vec<&str> = page1.as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap()).collect();
    assert_eq!(p1, vec!["CCTV-9", "CCTV-13"]);

    let (status, headers, page2) = s.call_full("GET", "/api/iptv/channels?limit=2&offset=2", k, null.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get("x-total-count").unwrap(), "5");
    let p2: Vec<&str> = page2.as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap()).collect();
    assert_eq!(p2, vec!["Travel China", "BBC News"]);

    let (status, headers, page_oob) = s.call_full("GET", "/api/iptv/channels?limit=2&offset=99", k, null.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get("x-total-count").unwrap(), "5");
    assert!(page_oob.as_array().unwrap().is_empty());

    // Paging composes with group filter.
    let (status, headers, doc_page) =
        s.call_full("GET", "/api/iptv/channels?group=Documentary&limit=1&offset=1", k, null.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get("x-total-count").unwrap(), "3");
    assert_eq!(doc_page.as_array().unwrap().len(), 1);
    assert_eq!(doc_page[0]["name"], "CCTV-13");
}

#[tokio::test]
async fn owner_folder_selection_and_libraries_all_query() {
    let s = Server::new();
    let null = serde_json::Value::Null;

    let (status, owner) = s.call("POST", "/api/setup", None, json!({"name": "Mum", "password": "123456"})).await;
    assert_eq!(status, StatusCode::OK);
    let owner_token = owner["token"].as_str().unwrap().to_string();
    let owner_id = owner["viewer"]["id"].as_i64().unwrap();
    let o = Some(owner_token.as_str());

    let (_, kid) = s.call("POST", "/api/viewers", o, json!({"name": "Kid", "libraries": ["Kids"]})).await;
    let (_, signed_kid) = s.call("POST", "/api/login", None, json!({"viewer": kid["id"]})).await;
    let kid_token = signed_kid["token"].as_str().unwrap().to_string();
    let k = Some(kid_token.as_str());

    let cartoon = s.id("Cartoon");
    let thriller = s.id("Thriller");

    // New owner defaults to unscoped (sees all registered folders), and GET /api/viewers/{id} returns all of them.
    assert!(!s.app.db.viewer(owner_id).unwrap().unwrap().libraries_scoped);
    let (status, owner_detail) = s.call("GET", &format!("/api/viewers/{owner_id}"), o, null.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(owner_detail["libraries"], json!(["Kids", "Adults"]));
    let (_, libs) = s.call("GET", "/api/libraries", o, null.clone()).await;
    assert_eq!(libs, json!([{"name": "Kids", "videos": 1, "tracks": 1}, {"name": "Adults", "videos": 1, "tracks": 0}]));

    // Updating owner's name without passing `libraries` keeps them unscoped.
    let (status, updated) = s.call("PUT", &format!("/api/viewers/{owner_id}"), o, json!({"name": "Mom"})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["name"], "Mom");
    assert_eq!(updated["libraries"], json!(["Kids", "Adults"]));
    assert!(!s.app.db.viewer(owner_id).unwrap().unwrap().libraries_scoped);

    // Invalid folder name is rejected for owner too.
    assert_eq!(
        s.call("PUT", &format!("/api/viewers/{owner_id}"), o, json!({"name": "Mom", "libraries": ["Nope"]})).await.0,
        StatusCode::BAD_REQUEST
    );

    // Scoping owner to ["Kids"] hides Adults across all viewer-scoped endpoints.
    let (status, scoped) = s.call("PUT", &format!("/api/viewers/{owner_id}"), o, json!({"name": "Mom", "libraries": ["Kids"]})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(scoped["libraries"], json!(["Kids"]));
    assert!(s.app.db.viewer(owner_id).unwrap().unwrap().libraries_scoped);

    assert_eq!(s.call("GET", "/api/libraries", o, null.clone()).await.1, json!([{"name": "Kids", "videos": 1, "tracks": 1}]));
    assert_eq!(s.call("GET", "/api/libraries/Kids/items", o, null.clone()).await.0, StatusCode::OK);
    assert_eq!(s.call("GET", "/api/libraries/Adults/items", o, null.clone()).await.0, StatusCode::NOT_FOUND);
    assert_eq!(s.call("GET", &format!("/api/items/{cartoon}"), o, null.clone()).await.0, StatusCode::OK);
    assert_eq!(s.call("GET", &format!("/api/items/{thriller}"), o, null.clone()).await.0, StatusCode::NOT_FOUND);
    let (_, found_thriller) = s.call("GET", "/api/search?q=thriller", o, null.clone()).await;
    assert!(titles(&found_thriller).is_empty());
    let (_, found_cartoon) = s.call("GET", "/api/search?q=cartoon", o, null.clone()).await;
    assert_eq!(titles(&found_cartoon), ["Cartoon"]);
    let (_, recent) = s.call("GET", "/api/recent", o, null.clone()).await;
    let recent_titles: Vec<&str> = recent.as_array().unwrap().iter().map(|e| e["title"].as_str().unwrap()).collect();
    assert_eq!(recent_titles, ["Cartoon"]);

    // Owner still sees all registered folders via `?all=true` and retains admin access.
    let (status, all_libs) = s.call("GET", "/api/libraries?all=true", o, null.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(all_libs, json!([{"name": "Kids", "videos": 1, "tracks": 1}, {"name": "Adults", "videos": 1, "tracks": 0}]));
    assert_eq!(s.call("POST", "/api/scan", o, null.clone()).await.0, StatusCode::ACCEPTED);

    // Non-owners get 403 on `?all=true`, unauthenticated gets 401.
    assert_eq!(s.call("GET", "/api/libraries?all=true", k, null.clone()).await.0, StatusCode::FORBIDDEN);
    assert_eq!(s.call("GET", "/api/libraries?all=true", None, null.clone()).await.0, StatusCode::UNAUTHORIZED);

    // Updating owner's name or password without `libraries` preserves their scoped selection.
    let (status, renamed) = s.call("PUT", &format!("/api/viewers/{owner_id}"), o, json!({"name": "Mum", "pin": "newpass1"})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(renamed["libraries"], json!(["Kids"]));
    // Password change signs out old token; sign back in with new password.
    assert_eq!(s.call("GET", "/api/libraries", o, null.clone()).await.0, StatusCode::UNAUTHORIZED);
    let (status, signed_owner) = s.call("POST", "/api/login", None, json!({"viewer": owner_id, "secret": "newpass1"})).await;
    assert_eq!(status, StatusCode::OK);
    let owner_token2 = signed_owner["token"].as_str().unwrap().to_string();
    let o2 = Some(owner_token2.as_str());
    assert_eq!(s.call("GET", "/api/libraries", o2, null.clone()).await.1, json!([{"name": "Kids", "videos": 1, "tracks": 1}]));

    // Owner can deselect all folders explicitly, yet still list all via `?all=true` and re-enable them.
    let (status, empty_owner) = s.call("PUT", &format!("/api/viewers/{owner_id}"), o2, json!({"name": "Mum", "libraries": []})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(empty_owner["libraries"], json!([]));
    assert_eq!(s.call("GET", "/api/libraries", o2, null.clone()).await.1, json!([]));
    assert_eq!(s.call("GET", "/api/libraries?all=true", o2, null.clone()).await.1, all_libs);

    let (status, restored) = s.call("PUT", &format!("/api/viewers/{owner_id}"), o2, json!({"name": "Mum", "libraries": ["Kids", "Adults"]})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(restored["libraries"], json!(["Adults", "Kids"]));
    assert_eq!(s.call("GET", "/api/libraries", o2, null.clone()).await.1, all_libs);
    assert_eq!(s.call("GET", &format!("/api/items/{thriller}"), o2, null.clone()).await.0, StatusCode::OK);
}

#[tokio::test]
async fn iptv_proxy_mode_play_and_logo_rewriting() {
    let s = Server::with_proxy(Some("socks5h://127.0.0.1:1080"));
    let null = serde_json::Value::Null;
    let (owner_token, _kid_id, kid_token) = owner_and_viewer(&s, &["Kids"]).await;
    let o = Some(owner_token.as_str());
    let k = Some(kid_token.as_str());
    let now = dimsum_core::iptv::now_unix();

    let (_, src) = s
        .call("POST", "/api/iptv/sources", o, json!({"name": "Test", "url": "https://src.example.com/list.m3u"}))
        .await;
    let sid = src["id"].as_i64().unwrap();
    s.app
        .db
        .iptv_replace_channels(
            sid,
            &[
                dimsum_core::db::IptvChannelInput {
                    tvg_id: "ch1".into(),
                    name: "HLS Channel".into(),
                    group_name: "News".into(),
                    logo: "https://logos.example.com/ch1.png".into(),
                    url: "https://cdn.example.com/live/ch1.m3u8".into(),
                    user_agent: None,
                    referrer: None,
                },
                dimsum_core::db::IptvChannelInput {
                    tvg_id: "ch2".into(),
                    name: "TS Channel".into(),
                    group_name: "News".into(),
                    logo: "".into(),
                    url: "http://cdn.example.com/live/ch2.ts".into(),
                    user_agent: None,
                    referrer: None,
                },
            ],
            now,
        )
        .unwrap();

    // Without Host header: logo is rewritten to relative proxy path.
    let (status, channels) = s.call("GET", "/api/iptv/channels", k, null.clone()).await;
    assert_eq!(status, StatusCode::OK);
    let hls_id = channels[0]["id"].as_i64().unwrap();
    let ts_id = channels[1]["id"].as_i64().unwrap();
    assert_eq!(channels[0]["logo"], format!("/api/iptv/channels/{hls_id}/logo?t={kid_token}"));
    assert_eq!(channels[1]["logo"], "");

    // With Host header (as Apple TV / iPhone send): logo is an absolute URL pointing to Dimsum.
    let (status, _, raw_with_host) = s
        .call_bytes("GET", "/api/iptv/channels", k, &[("host", "dimsum.local:8096")])
        .await;
    assert_eq!(status, StatusCode::OK);
    let with_host: serde_json::Value = serde_json::from_slice(&raw_with_host).unwrap();
    assert_eq!(
        with_host[0]["logo"],
        format!("http://dimsum.local:8096/api/iptv/channels/{hls_id}/logo?t={kid_token}")
    );

    // /play NEVER returns mode=direct when iptv_proxy is configured.
    let (status, hls_play) = s.call("GET", &format!("/api/iptv/channels/{hls_id}/play"), k, null.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(hls_play["mode"], "hls");
    assert_eq!(hls_play["url"], format!("/api/iptv/channels/{hls_id}/manifest.m3u8?t={kid_token}"));

    let (status, ts_play) = s.call("GET", &format!("/api/iptv/channels/{ts_id}/play"), k, null.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ts_play["mode"], "hls");
    assert!(ts_play["url"].as_str().unwrap().starts_with(&format!("/api/hls/live-{ts_id}-")));
}

#[tokio::test]
async fn iptv_manifest_proxy_signature_and_logo_routes() {
    use axum::http::HeaderMap;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct SeenHeader {
        path: String,
        ua: Option<String>,
        referer: Option<String>,
        accept_language: Option<String>,
        x_forwarded_for: Option<String>,
        cookie: Option<String>,
    }

    let seen_headers: Arc<std::sync::Mutex<Vec<SeenHeader>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let logo_hits = Arc::new(AtomicUsize::new(0));
    let logo_down = Arc::new(AtomicBool::new(false));

    let record = |store: &Arc<std::sync::Mutex<Vec<SeenHeader>>>, path: &str, headers: &HeaderMap| {
        let h = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).map(str::to_string);
        store.lock().unwrap().push(SeenHeader {
            path: path.into(),
            ua: h("user-agent"),
            referer: h("referer"),
            accept_language: h("accept-language"),
            x_forwarded_for: h("x-forwarded-for"),
            cookie: h("cookie"),
        });
    };

    let png_bytes: Vec<u8> = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDRfake-png-data".to_vec();
    let upstream = Router::new()
        .route(
            "/start.m3u8",
            get(|| async { axum::response::Redirect::temporary("/cdn/live/master.m3u8") }),
        )
        .route(
            "/cdn/live/master.m3u8",
            get({
                let seen = seen_headers.clone();
                move |headers: HeaderMap| {
                    let seen = seen.clone();
                    async move {
                        record(&seen, "/cdn/live/master.m3u8", &headers);
                        (
                            [(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")],
                            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000000\n720p/index.m3u8\n",
                        )
                    }
                }
            }),
        )
        .route(
            "/cdn/live/720p/index.m3u8",
            get({
                let seen = seen_headers.clone();
                move |headers: HeaderMap| {
                    let seen = seen.clone();
                    async move {
                        record(&seen, "/cdn/live/720p/index.m3u8", &headers);
                        (
                            [(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")],
                            "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\"\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:2.0,\nseg0.ts\n",
                        )
                    }
                }
            }),
        )
        .route(
            "/cdn/live/720p/seg0.ts",
            get({
                let seen = seen_headers.clone();
                move |headers: HeaderMap| {
                    let seen = seen.clone();
                    async move {
                        record(&seen, "/cdn/live/720p/seg0.ts", &headers);
                        ([(header::CONTENT_TYPE, "video/mp2t")], b"TS-SEGMENT-BYTES".as_slice())
                    }
                }
            }),
        )
        .route(
            "/logo.png",
            get({
                let hits = logo_hits.clone();
                let down = logo_down.clone();
                let png = png_bytes.clone();
                move || {
                    let hits = hits.clone();
                    let down = down.clone();
                    let png = png.clone();
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        if down.load(Ordering::SeqCst) {
                            (StatusCode::SERVICE_UNAVAILABLE, Vec::new()).into_response()
                        } else {
                            ([(header::CONTENT_TYPE, "image/png")], png).into_response()
                        }
                    }
                }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, upstream).await;
    });

    let s = Server::new();
    let (owner_token, _kid_id, kid_token) = owner_and_viewer(&s, &["Kids"]).await;
    let o = Some(owner_token.as_str());
    let k = Some(kid_token.as_str());
    let now = dimsum_core::iptv::now_unix();

    let (_, src) = s
        .call("POST", "/api/iptv/sources", o, json!({"name": "Mock", "url": format!("http://{addr}/list.m3u")}))
        .await;
    let sid = src["id"].as_i64().unwrap();
    s.app
        .db
        .iptv_replace_channels(
            sid,
            &[dimsum_core::db::IptvChannelInput {
                tvg_id: "ch1".into(),
                name: "Mock Channel".into(),
                group_name: "News".into(),
                logo: format!("http://{addr}/logo.png"),
                url: format!("http://{addr}/start.m3u8"),
                user_agent: None,
                referrer: None,
            }],
            now,
        )
        .unwrap();
    let ch_id = s.app.db.iptv_channels(0, &IptvChannelFilter::default()).unwrap().0[0].id;

    // 1. Fetch /manifest.m3u8 with leaky client headers -> upstream must NOT see them.
    let (status, headers, body) = s
        .call_bytes(
            "GET",
            &format!("/api/iptv/channels/{ch_id}/manifest.m3u8?t={kid_token}"),
            None,
            &[
                ("user-agent", "AppleCoreMedia/1.0"),
                ("accept-language", "en-US,en;q=0.9"),
                ("x-forwarded-for", "203.0.113.99"),
                ("cookie", "session=secret"),
            ],
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get(header::CONTENT_TYPE).unwrap(), "application/vnd.apple.mpegurl");
    let master_text = String::from_utf8(body).unwrap();
    let variant_proxy = master_text
        .lines()
        .find(|l| l.starts_with(&format!("/api/iptv/channels/{ch_id}/proxy?")))
        .expect("rewritten variant line");
    assert!(variant_proxy.contains("kind=m3u8"));

    // 2. Fetch rewritten variant playlist via /proxy -> recursively rewritten!
    let (status, headers, body) = s.call_bytes("GET", variant_proxy, None, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get(header::CONTENT_TYPE).unwrap(), "application/vnd.apple.mpegurl");
    let media_text = String::from_utf8(body).unwrap();
    let seg_proxy = media_text
        .lines()
        .find(|l| l.starts_with(&format!("/api/iptv/channels/{ch_id}/proxy?")))
        .expect("rewritten segment line");
    assert!(media_text.contains("#EXT-X-KEY:METHOD=AES-128,URI=\"/api/iptv/channels/"));
    assert!(media_text.contains("#EXT-X-MAP:URI=\"/api/iptv/channels/"));

    // 3. Fetch rewritten segment via /proxy -> streams raw TS bytes cleanly.
    let (status, headers, seg_bytes) = s.call_bytes("GET", seg_proxy, None, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get(header::CONTENT_TYPE).unwrap(), "video/mp2t");
    assert_eq!(seg_bytes, b"TS-SEGMENT-BYTES");

    // 4. Tampered URL or forged signature MUST return 403 Forbidden.
    let (status, _, _) = s
        .call_bytes(
            "GET",
            &format!("/api/iptv/channels/{ch_id}/proxy?u=http%3A%2F%2F169.254.169.254%2Flatest&s=deadbeef&t={kid_token}"),
            None,
            &[],
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Verify all upstream requests had sanitized headers.
    {
        let rows = seen_headers.lock().unwrap();
        assert_eq!(rows.len(), 3);
        for row in rows.iter() {
            assert_eq!(row.ua.as_deref(), Some(iptv::DEFAULT_IPTV_USER_AGENT), "path={}", row.path);
            assert_eq!(row.referer, None, "path={}", row.path);
            assert_eq!(row.accept_language, None, "path={}", row.path);
            assert_eq!(row.x_forwarded_for, None, "path={}", row.path);
            assert_eq!(row.cookie, None, "path={}", row.path);
        }
    }

    // 5. Logo proxy fetches & caches on disk.
    let (status, headers, logo_body) = s
        .call_bytes("GET", &format!("/api/iptv/channels/{ch_id}/logo?t={kid_token}"), None, &[])
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get(header::CONTENT_TYPE).unwrap(), "image/png");
    assert_eq!(logo_body, png_bytes);
    assert_eq!(logo_hits.load(Ordering::SeqCst), 1);

    // Even if upstream goes down, cached logo still serves 200 without hitting upstream again.
    logo_down.store(true, Ordering::SeqCst);
    let (status, _, cached_body) = s
        .call_bytes("GET", &format!("/api/iptv/channels/{ch_id}/logo"), k, &[])
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cached_body, png_bytes);
    assert_eq!(logo_hits.load(Ordering::SeqCst), 1);
}

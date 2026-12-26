use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tower::ServiceExt;
use tower_http::services::ServeFile;

use crate::art;
use crate::auth::{self, Access, Owner, Throttle};
use crate::config::{Config, LibraryKind};
use crate::db::{Db, Folder, Item};
use crate::hls::{self, Hls};
use crate::playback::{self, Plan, VideoMode};
use crate::probe;
use crate::subs;

pub struct App {
    pub config: Config,
    pub db: Db,
    pub hls: Hls,
    pub scanning: tokio::sync::Mutex<()>,
    pub throttle: Throttle,
}

type Shared = State<Arc<App>>;

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/api/server", get(server))
        .route("/api/setup", post(setup))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/me", get(me))
        .route("/api/viewers", get(viewers).post(create_viewer))
        .route("/api/viewers/{id}", get(viewer).put(update_viewer).delete(delete_viewer))
        .route("/api/libraries/{name}/folders", get(folders))
        .route("/api/scan", post(scan))
        .route("/api/libraries", get(libraries))
        .route("/api/libraries/{name}/items", get(library_items))
        .route("/api/items/{id}", get(item))
        .route("/api/items/{id}/play", get(play))
        .route("/api/items/{id}/file", get(file))
        .route("/api/items/{id}/audio.m4a", get(audio))
        .route("/api/items/{id}/image", get(image))
        .route("/api/items/{id}/progress", put(progress))
        .route("/api/items/{id}/subtitles", get(subtitles))
        .route("/api/items/{id}/subtitles/{sub}", get(subtitle))
        .route("/api/continue", get(continue_watching))
        .route("/api/search", get(search))
        .route("/api/hls/{session}/{file}", get(hls_file))
        .with_state(app)
}

pub struct Error(pub StatusCode, pub String);

impl<E: Into<anyhow::Error>> From<E> for Error {
    fn from(e: E) -> Self {
        Error(StatusCode::INTERNAL_SERVER_ERROR, format!("{:#}", e.into()))
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        if self.0.is_server_error() {
            tracing::error!("{}", self.1);
        }
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

fn not_found(what: &str) -> Error {
    Error(StatusCode::NOT_FOUND, format!("{what} not found"))
}

type Result<T> = std::result::Result<T, Error>;

async fn server(State(app): Shared) -> Result<Json<serde_json::Value>> {
    Ok(Json(json!({
        "name": "dimsum",
        "version": env!("CARGO_PKG_VERSION"),
        "encoder": app.hls.encoder().name(),
        // No owner yet: the first app to connect creates one.
        "setup": !app.db.has_owner()?,
    })))
}

#[derive(Serialize)]
struct ViewerOut {
    id: i64,
    name: String,
    owner: bool,
    /// Signing in asks for a PIN (or the owner's password).
    locked: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    folders: Option<Vec<Folder>>,
}

fn viewer_out(v: crate::db::Viewer, with_folders: bool) -> ViewerOut {
    ViewerOut { id: v.id, name: v.name, owner: v.owner, locked: v.secret.is_some(), folders: with_folders.then_some(v.folders) }
}

#[derive(Serialize)]
struct SignedIn {
    token: String,
    viewer: ViewerOut,
}

fn sign_in(app: &App, id: i64) -> Result<Json<SignedIn>> {
    let (token, hash) = auth::new_token()?;
    app.db.add_session(&hash, id)?;
    let v = app.db.viewer(id)?.ok_or_else(|| not_found("viewer"))?;
    Ok(Json(SignedIn { token, viewer: viewer_out(v, false) }))
}

fn bad_request(msg: &str) -> Error {
    Error(StatusCode::BAD_REQUEST, msg.into())
}

fn valid_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 40 {
        return Err(bad_request("a name needs 1 to 40 characters"));
    }
    Ok(name.to_string())
}

fn valid_pin(pin: &str) -> Result<()> {
    if !(4..=8).contains(&pin.len()) || !pin.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad_request("a PIN is 4 to 8 digits"));
    }
    Ok(())
}

/// The owner's code: required, and longer than a viewer's PIN since it unlocks everything.
fn valid_password(password: &str) -> Result<()> {
    if password.chars().count() < 6 {
        return Err(bad_request("the owner's code needs at least 6 characters"));
    }
    Ok(())
}

#[derive(Deserialize)]
struct SetupIn {
    name: String,
    password: String,
}

/// Creates the owner; only while there is none.
async fn setup(State(app): Shared, Json(body): Json<SetupIn>) -> Result<Json<SignedIn>> {
    if app.db.has_owner()? {
        return Err(Error(StatusCode::CONFLICT, "this server already has an owner".into()));
    }
    valid_password(&body.password)?;
    let id = app.db.create_viewer(&valid_name(&body.name)?, Some(&auth::hash_secret(&body.password)?), true, &[])?;
    sign_in(&app, id)
}

/// Who can sign in on this server, for the profile picker.
async fn viewers(State(app): Shared) -> Result<Json<Vec<ViewerOut>>> {
    Ok(Json(app.db.viewers()?.into_iter().map(|v| viewer_out(v, false)).collect()))
}

#[derive(Deserialize)]
struct LoginIn {
    viewer: i64,
    /// The PIN, or the owner's password; absent for a viewer without a PIN.
    secret: Option<String>,
}

async fn login(State(app): Shared, Json(body): Json<LoginIn>) -> Result<Json<SignedIn>> {
    let v = app.db.viewer(body.viewer)?.ok_or_else(|| not_found("viewer"))?;
    if app.throttle.locked(v.id) {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "too many wrong tries; wait a minute".into()));
    }
    let ok = match &v.secret {
        None => true,
        Some(hash) => body.secret.as_deref().is_some_and(|s| auth::check_secret(s, hash)),
    };
    app.throttle.record(v.id, ok);
    if !ok {
        return Err(Error(StatusCode::UNAUTHORIZED, if v.owner { "wrong code" } else { "wrong PIN" }.into()));
    }
    sign_in(&app, v.id)
}

async fn logout(access: Access, State(app): Shared) -> Result<StatusCode> {
    app.db.delete_session(&auth::token_hash(&access.token))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn me(access: Access, State(app): Shared) -> Result<Json<ViewerOut>> {
    let v = app.db.viewer(access.viewer)?.ok_or_else(|| not_found("viewer"))?;
    Ok(Json(viewer_out(v, false)))
}

async fn viewer(_: Owner, State(app): Shared, Path(id): Path<i64>) -> Result<Json<ViewerOut>> {
    let v = app.db.viewer(id)?.ok_or_else(|| not_found("viewer"))?;
    Ok(Json(viewer_out(v, true)))
}

#[derive(Deserialize)]
struct ViewerIn {
    name: String,
    /// A viewer's PIN: absent keeps it, empty removes it. For the owner, a new password.
    pin: Option<String>,
    #[serde(default)]
    folders: Vec<Folder>,
}

fn valid_folders(app: &App, folders: Vec<Folder>) -> Result<Vec<Folder>> {
    folders
        .into_iter()
        .map(|f| {
            if !app.config.libraries.iter().any(|l| l.name == f.library) {
                return Err(bad_request("no such library"));
            }
            Ok(Folder { library: f.library, path: clean_path(&f.path)? })
        })
        .collect()
}

/// "a/b" with no empty, `.` or `..` parts.
fn clean_path(path: &str) -> Result<String> {
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if parts.iter().any(|p| *p == "." || *p == "..") {
        return Err(bad_request("bad folder"));
    }
    Ok(parts.join("/"))
}

async fn create_viewer(_: Owner, State(app): Shared, Json(body): Json<ViewerIn>) -> Result<Json<ViewerOut>> {
    let secret = match body.pin.as_deref().filter(|p| !p.is_empty()) {
        Some(pin) => {
            valid_pin(pin)?;
            Some(auth::hash_secret(pin)?)
        }
        None => None,
    };
    let folders = valid_folders(&app, body.folders)?;
    let id = app
        .db
        .create_viewer(&valid_name(&body.name)?, secret.as_deref(), false, &folders)
        .map_err(|_| Error(StatusCode::CONFLICT, "a viewer with that name exists".into()))?;
    Ok(Json(viewer_out(app.db.viewer(id)?.ok_or_else(|| not_found("viewer"))?, true)))
}

async fn update_viewer(_: Owner, State(app): Shared, Path(id): Path<i64>, Json(body): Json<ViewerIn>) -> Result<Json<ViewerOut>> {
    let v = app.db.viewer(id)?.ok_or_else(|| not_found("viewer"))?;
    let secret = match body.pin.as_deref() {
        None => None,
        Some("") if v.owner => return Err(bad_request("the owner always has a password")),
        Some("") => Some(None),
        Some(new) => {
            if v.owner { valid_password(new)? } else { valid_pin(new)? }
            Some(Some(auth::hash_secret(new)?))
        }
    };
    let folders = if v.owner { Vec::new() } else { valid_folders(&app, body.folders)? };
    app.db
        .update_viewer(id, &valid_name(&body.name)?, secret.as_ref().map(|s| s.as_deref()), &folders)
        .map_err(|_| Error(StatusCode::CONFLICT, "a viewer with that name exists".into()))?;
    Ok(Json(viewer_out(app.db.viewer(id)?.ok_or_else(|| not_found("viewer"))?, true)))
}

async fn delete_viewer(_: Owner, State(app): Shared, Path(id): Path<i64>) -> Result<StatusCode> {
    let v = app.db.viewer(id)?.ok_or_else(|| not_found("viewer"))?;
    if v.owner {
        return Err(bad_request("the owner can't be removed"));
    }
    app.db.delete_viewer(id)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct FoldersIn {
    #[serde(default)]
    path: String,
}

/// Folders directly inside `path` of a library, for choosing what a viewer sees.
async fn folders(_: Owner, State(app): Shared, Path(name): Path<String>, Query(q): Query<FoldersIn>) -> Result<Json<Vec<String>>> {
    let lib = app.config.libraries.iter().find(|l| l.name == name).ok_or_else(|| not_found("library"))?;
    let dir = lib.path.join(clean_path(&q.path)?);
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .map_err(|_| not_found("folder"))?
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| !n.starts_with('.') && !n.starts_with('@'))
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    Ok(Json(names))
}

pub async fn rescan(app: &App) {
    let _guard = app.scanning.lock().await;
    for lib in &app.config.libraries {
        match crate::scan::scan(&app.db, &app.config.ffmpeg.ffprobe, lib).await {
            Ok(s) => tracing::info!(library = %lib.name, ?s, "scanned"),
            Err(e) => tracing::error!(library = %lib.name, "scan failed: {e:#}"),
        }
    }
}

async fn scan(_: Owner, State(app): Shared) -> StatusCode {
    tokio::spawn(async move { rescan(&app).await });
    StatusCode::ACCEPTED
}

#[derive(Serialize)]
struct LibraryOut {
    name: String,
    kind: LibraryKind,
    count: usize,
}

/// Libraries the viewer has anything in, counting only what they may see.
async fn libraries(access: Access, State(app): Shared) -> Result<Json<Vec<LibraryOut>>> {
    let mut out = Vec::new();
    for lib in app.config.libraries.iter().filter(|l| access.sees_library(&l.name)) {
        let count = visible(&app, &access, &lib.name)?.len();
        out.push(LibraryOut { name: lib.name.clone(), kind: lib.kind, count });
    }
    Ok(Json(out))
}

fn visible(app: &App, access: &Access, library: &str) -> Result<Vec<Item>> {
    Ok(app.db.items(access.viewer, library)?.into_iter().filter(|it| access.sees(it, &app.config)).collect())
}

async fn library_items(access: Access, State(app): Shared, Path(name): Path<String>) -> Result<Json<Vec<Item>>> {
    if !app.config.libraries.iter().any(|l| l.name == name) || !access.sees_library(&name) {
        return Err(not_found("library"));
    }
    Ok(Json(visible(&app, &access, &name)?))
}

/// The item, if this viewer may see it; otherwise it doesn't exist for them.
fn load(app: &App, access: &Access, id: i64) -> Result<Item> {
    app.db.item(access.viewer, id)?.filter(|it| access.sees(it, &app.config)).ok_or_else(|| not_found("item"))
}

async fn item(access: Access, State(app): Shared, Path(id): Path<i64>) -> Result<Json<serde_json::Value>> {
    let it = load(&app, &access, id)?;
    let mut v = serde_json::to_value(&it)?;
    v["media"] = serde_json::to_value(&it.info)?;
    Ok(Json(v))
}

/// Where the player should load this item from.
async fn play(access: Access, State(app): Shared, Path(id): Path<i64>, Query(req): Query<playback::Request>) -> Result<Json<serde_json::Value>> {
    let it = load(&app, &access, id)?;
    let q = access.query();
    let out = match playback::plan(&it.info, &req) {
        Plan::Direct => json!({ "mode": "direct", "url": format!("/api/items/{id}/file{q}") }),
        Plan::AudioAac => json!({ "mode": "direct", "url": format!("/api/items/{id}/audio.m4a{q}") }),
        Plan::Hls(plan) => {
            let keyframes = match plan.video {
                Some(VideoMode::Copy { .. }) => Some(keyframes(&app, &it).await?),
                _ => None,
            };
            let session = app.hls.session(&it, plan, keyframes.as_deref())?;
            json!({ "mode": "hls", "url": format!("/api/hls/{}/master.m3u8{q}", session.id) })
        }
    };
    Ok(Json(out))
}

async fn keyframes(app: &App, it: &Item) -> Result<Vec<f64>> {
    if let Some(k) = app.db.keyframes(it.id)? {
        return Ok(k);
    }
    let started = std::time::Instant::now();
    let k: Vec<f64> = probe::keyframes(&app.config.ffmpeg.ffprobe, std::path::Path::new(&it.path))
        .await?
        .into_iter()
        .map(|t| t - it.info.start_time)
        .collect();
    tracing::info!(id = it.id, count = k.len(), secs = started.elapsed().as_secs_f32(), "read keyframes");
    app.db.set_keyframes(it.id, &k)?;
    Ok(k)
}

#[derive(Deserialize)]
struct ProgressIn {
    /// Seconds into the item; near the end marks it watched.
    position: Option<f64>,
    /// Set explicitly, which also clears the position.
    watched: Option<bool>,
}

async fn progress(access: Access, State(app): Shared, Path(id): Path<i64>, Json(body): Json<ProgressIn>) -> Result<Json<Item>> {
    let it = load(&app, &access, id)?;
    match (body.watched, body.position) {
        (Some(w), _) => app.db.set_watched(access.viewer, id, w)?,
        (None, Some(p)) => app.db.set_progress(access.viewer, id, p, it.duration)?,
        (None, None) => return Err(Error(StatusCode::BAD_REQUEST, "send position or watched".into())),
    }
    Ok(Json(load(&app, &access, id)?))
}

async fn continue_watching(access: Access, State(app): Shared) -> Result<Json<Vec<Item>>> {
    Ok(Json(app.db.continue_watching(access.viewer, 20, |it| access.sees(it, &app.config))?))
}

#[derive(Deserialize)]
struct SearchIn {
    q: String,
}

async fn search(access: Access, State(app): Shared, Query(q): Query<SearchIn>) -> Result<Json<Vec<Item>>> {
    let q = q.q.trim();
    if q.is_empty() {
        return Ok(Json(Vec::new()));
    }
    Ok(Json(app.db.search(access.viewer, q, 100, |it| access.sees(it, &app.config))?))
}

async fn subtitles(access: Access, State(app): Shared, Path(id): Path<i64>) -> Result<Json<Vec<subs::Subtitle>>> {
    let it = load(&app, &access, id)?;
    if it.info.video.is_none() {
        return Ok(Json(Vec::new()));
    }
    Ok(Json(subs::list(&app.config.ffmpeg.ffprobe, std::path::Path::new(&it.path)).await?))
}

async fn subtitle(access: Access, State(app): Shared, Path((id, sub)): Path<(i64, String)>) -> Result<Response> {
    let it = load(&app, &access, id)?;
    let sub = sub.strip_suffix(".vtt").unwrap_or(&sub);
    if !(sub.len() > 1 && sub[1..].bytes().all(|b| b.is_ascii_digit()) && matches!(&sub[..1], "e" | "x")) {
        return Err(not_found("subtitle"));
    }
    let video = std::path::Path::new(&it.path);
    let body = if sub.starts_with('e') {
        let dest = cache_dir(&app, "subtitles")?.join(format!("{id}-{}-{sub}.vtt", it.mtime));
        subs::vtt(&app.config.ffmpeg.ffmpeg, video, sub, &dest).await?;
        std::fs::read(dest)?
    } else {
        // Files beside the video can change or shift position, so never cached.
        let tmp = tempfile_in(&cache_dir(&app, "subtitles")?)?;
        subs::vtt(&app.config.ffmpeg.ffmpeg, video, sub, &tmp).await?;
        let body = std::fs::read(&tmp)?;
        let _ = std::fs::remove_file(&tmp);
        body
    };
    Ok(([(header::CONTENT_TYPE, "text/vtt; charset=utf-8")], body).into_response())
}

async fn serve(path: PathBuf, req: Request) -> Result<Response> {
    Ok(ServeFile::new(path).oneshot(req).await?.map(Body::new))
}

async fn file(access: Access, State(app): Shared, Path(id): Path<i64>, req: Request) -> Result<Response> {
    serve(PathBuf::from(load(&app, &access, id)?.path), req).await
}

async fn audio(access: Access, State(app): Shared, Path(id): Path<i64>, req: Request) -> Result<Response> {
    let it = load(&app, &access, id)?;
    let dest = cache_dir(&app, "audio")?.join(format!("{id}-{}.m4a", it.mtime));
    hls::audio_aac(&app.config.ffmpeg.ffmpeg, std::path::Path::new(&it.path), &dest).await?;
    serve(dest, req).await
}

async fn image(access: Access, State(app): Shared, Path(id): Path<i64>, req: Request) -> Result<Response> {
    let it = load(&app, &access, id)?;
    let path = match art::local(&it) {
        Some(p) => p,
        None => {
            let dest = cache_dir(&app, "images")?.join(format!("{id}-{}.jpg", it.mtime));
            art::extract(&app.config.ffmpeg.ffmpeg, &it, &dest).await.map_err(|_| not_found("image"))?;
            dest
        }
    };
    serve(path, req).await
}

fn tempfile_in(dir: &std::path::Path) -> Result<PathBuf> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    Ok(dir.join(format!("tmp-{}-{n}.vtt", std::process::id())))
}

fn cache_dir(app: &App, name: &str) -> Result<PathBuf> {
    let dir = app.config.data_dir.join("cache").join(name);
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

async fn hls_file(access: Access, State(app): Shared, Path((session, name)): Path<(String, String)>, req: Request) -> Result<Response> {
    // Session ids start with the item id; sessions are shared, so check this viewer's access.
    let item_id: i64 = session.split('-').next().and_then(|n| n.parse().ok()).ok_or_else(|| not_found("session"))?;
    load(&app, &access, item_id)?;
    let s = app.hls.get(&session).ok_or_else(|| not_found("session"))?;
    let playlist = |body: String| ([(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")], body).into_response();
    let q = access.query();
    match name.as_str() {
        "master.m3u8" => Ok(playlist(s.master_playlist(&q))),
        "main.m3u8" => Ok(playlist(s.media_playlist(&q))),
        "init.mp4" => serve(app.hls.file(&s, None).await?, req).await,
        other => {
            let n: usize = other.strip_suffix(".m4s").and_then(|n| n.parse().ok()).ok_or_else(|| not_found("file"))?;
            if n >= s.segments() {
                return Err(not_found("segment"));
            }
            serve(app.hls.file(&s, Some(n)).await?, req).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Library;
    use axum::body::to_bytes;
    use axum::http::Request as HttpRequest;

    struct Server {
        app: Arc<App>,
        _dir: tempfile::TempDir,
    }

    impl Server {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let videos = dir.path().join("videos");
            for d in ["Kids/Show", "Adults"] {
                std::fs::create_dir_all(videos.join(d)).unwrap();
            }
            let mut config: Config = toml::from_str(&format!("data_dir = {:?}", dir.path().join("data"))).unwrap();
            config.libraries.push(Library { name: "Videos".into(), kind: LibraryKind::Movies, path: videos.clone() });
            let db = Db::memory();
            for (file, title) in [("Kids/Cartoon.mp4", "Cartoon"), ("Kids/Show/Ep.mp4", "Episode"), ("Adults/Thriller.mp4", "Thriller")] {
                let path = videos.join(file).to_string_lossy().into_owned();
                db.upsert(&Item { library: "Videos".into(), kind: "movie".into(), path, title: title.into(), duration: 1000.0, ..Default::default() })
                    .unwrap();
            }
            let hls = Hls::new(dir.path().join("hls"), "ffmpeg".into(), crate::encoder::Encoder::Software).unwrap();
            let app = Arc::new(App { config, db, hls, scanning: Default::default(), throttle: Default::default() });
            Server { app, _dir: dir }
        }

        async fn call(&self, method: &str, uri: &str, token: Option<&str>, body: serde_json::Value) -> (StatusCode, serde_json::Value) {
            let mut req = HttpRequest::builder().method(method).uri(uri).header("content-type", "application/json");
            if let Some(t) = token {
                req = req.header("authorization", format!("Bearer {t}"));
            }
            let body = if body.is_null() { Body::empty() } else { Body::from(body.to_string()) };
            let res = router(self.app.clone()).oneshot(req.body(body).unwrap()).await.unwrap();
            let status = res.status();
            let bytes = to_bytes(res.into_body(), 1 << 20).await.unwrap();
            (status, serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null))
        }

        fn id(&self, title: &str) -> i64 {
            self.app.db.items(0, "Videos").unwrap().into_iter().find(|i| i.title == title).unwrap().id
        }
    }

    fn titles(v: &serde_json::Value) -> Vec<&str> {
        v.as_array().unwrap().iter().map(|i| i["title"].as_str().unwrap()).collect()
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

        // The owner sees everything.
        let (_, all) = s.call("GET", "/api/libraries/Videos/items", Some(&owner_token), null.clone()).await;
        assert_eq!(titles(&all).len(), 3);

        // A viewer limited to Kids, without a PIN.
        let (status, kid) = s.call("POST", "/api/viewers", Some(&owner_token), json!({"name": "Kid", "folders": [{"library": "Videos", "path": "/Kids/"}]})).await;
        assert_eq!(status, StatusCode::OK, "{kid}");
        assert_eq!(kid["folders"], json!([{"library": "Videos", "path": "Kids"}]));
        let kid_id = kid["id"].as_i64().unwrap();
        let (_, list) = s.call("GET", "/api/viewers", None, null.clone()).await;
        assert_eq!(list, json!([{"id": owner_id, "name": "Mum", "owner": true, "locked": true}, {"id": kid_id, "name": "Kid", "owner": false, "locked": false}]));

        let (status, signed) = s.call("POST", "/api/login", None, json!({"viewer": kid_id})).await;
        assert_eq!(status, StatusCode::OK);
        let kid_token = signed["token"].as_str().unwrap().to_string();
        let k = Some(kid_token.as_str());

        let (_, items) = s.call("GET", "/api/libraries/Videos/items", k, null.clone()).await;
        assert_eq!(titles(&items), ["Cartoon", "Episode"]);
        let (_, libs) = s.call("GET", "/api/libraries", k, null.clone()).await;
        assert_eq!(libs, json!([{"name": "Videos", "kind": "movies", "count": 2}]));
        let thriller = s.id("Thriller");
        for uri in [format!("/api/items/{thriller}"), format!("/api/items/{thriller}/image"), format!("/api/items/{thriller}/file"), format!("/api/items/{thriller}/play")] {
            assert_eq!(s.call("GET", &uri, k, null.clone()).await.0, StatusCode::NOT_FOUND, "{uri}");
        }
        assert_eq!(s.call("GET", &format!("/api/hls/{thriller}-copy-x.none/master.m3u8"), k, null.clone()).await.0, StatusCode::NOT_FOUND);
        let (_, found) = s.call("GET", "/api/search?q=r", k, null.clone()).await;
        assert_eq!(titles(&found), ["Cartoon"], "search hides the thriller");
        assert_eq!(s.call("POST", "/api/scan", k, null.clone()).await.0, StatusCode::FORBIDDEN);
        assert_eq!(s.call("POST", "/api/viewers", k, json!({"name": "Sneaky"})).await.0, StatusCode::FORBIDDEN);
        assert_eq!(s.call("GET", "/api/libraries/Videos/folders", k, null.clone()).await.0, StatusCode::FORBIDDEN);

        // Progress is per viewer.
        let cartoon = s.id("Cartoon");
        s.call("PUT", &format!("/api/items/{cartoon}/progress"), k, json!({"position": 300.0})).await;
        let (_, kid_continue) = s.call("GET", "/api/continue", k, null.clone()).await;
        assert_eq!(titles(&kid_continue), ["Cartoon"]);
        let (_, owner_continue) = s.call("GET", "/api/continue", Some(&owner_token), null.clone()).await;
        assert!(titles(&owner_continue).is_empty());

        // The token also works as `?t=`, for players.
        assert_eq!(s.call("GET", &format!("/api/items/{cartoon}?t={kid_token}"), None, null.clone()).await.0, StatusCode::OK);

        // Folder browsing for the owner; no climbing out of the library.
        let (_, folders) = s.call("GET", "/api/libraries/Videos/folders", Some(&owner_token), null.clone()).await;
        assert_eq!(folders, json!(["Adults", "Kids"]));
        let (_, inner) = s.call("GET", "/api/libraries/Videos/folders?path=Kids", Some(&owner_token), null.clone()).await;
        assert_eq!(inner, json!(["Show"]));
        assert_eq!(s.call("GET", "/api/libraries/Videos/folders?path=..", Some(&owner_token), null.clone()).await.0, StatusCode::BAD_REQUEST);

        // Narrowing the folders applies at once; signing out ends the token.
        s.call("PUT", &format!("/api/viewers/{kid_id}"), Some(&owner_token), json!({"name": "Kid", "folders": [{"library": "Videos", "path": "Kids/Show"}]})).await;
        let (_, items) = s.call("GET", "/api/libraries/Videos/items", k, null.clone()).await;
        assert_eq!(titles(&items), ["Episode"]);
        assert_eq!(s.call("POST", "/api/logout", k, null.clone()).await.0, StatusCode::NO_CONTENT);
        assert_eq!(s.call("GET", "/api/libraries", k, null.clone()).await.0, StatusCode::UNAUTHORIZED);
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

        let (_, teen) = s.call("POST", "/api/viewers", o, json!({"name": "Teen", "pin": "4321", "folders": [{"library": "Videos", "path": ""}]})).await;
        let teen_id = teen["id"].as_i64().unwrap();
        assert_eq!(teen["locked"], true);
        assert_eq!(s.call("POST", "/api/viewers", o, json!({"name": "teen"})).await.0, StatusCode::CONFLICT, "names are unique, any case");
        assert_eq!(s.call("POST", "/api/viewers", o, json!({"name": "Tot", "pin": "12a4"})).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(s.call("POST", "/api/login", None, json!({"viewer": teen_id})).await.0, StatusCode::UNAUTHORIZED);
        let (_, signed) = s.call("POST", "/api/login", None, json!({"viewer": teen_id, "secret": "4321"})).await;
        let teen_token = signed["token"].as_str().unwrap().to_string();

        // A new PIN signs out devices that knew the old one.
        s.call("PUT", &format!("/api/viewers/{teen_id}"), o, json!({"name": "Teen", "pin": "8765", "folders": [{"library": "Videos", "path": ""}]})).await;
        assert_eq!(s.call("GET", "/api/libraries", Some(&teen_token), null.clone()).await.0, StatusCode::UNAUTHORIZED);

        for _ in 0..5 {
            assert_eq!(s.call("POST", "/api/login", None, json!({"viewer": teen_id, "secret": "0000"})).await.0, StatusCode::UNAUTHORIZED);
        }
        assert_eq!(s.call("POST", "/api/login", None, json!({"viewer": teen_id, "secret": "8765"})).await.0, StatusCode::TOO_MANY_REQUESTS, "locked even with the right PIN");

        assert_eq!(s.call("DELETE", &format!("/api/viewers/{teen_id}"), o, null.clone()).await.0, StatusCode::NO_CONTENT);
        let (_, list) = s.call("GET", "/api/viewers", None, null.clone()).await;
        assert_eq!(list.as_array().unwrap().len(), 1);
    }
}

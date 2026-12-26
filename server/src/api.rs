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
use crate::config::{Config, LibraryKind};
use crate::db::{Db, Item};
use crate::hls::{self, Hls};
use crate::playback::{self, Plan, VideoMode};
use crate::probe;
use crate::subs;

pub struct App {
    pub config: Config,
    pub db: Db,
    pub hls: Hls,
    pub scanning: tokio::sync::Mutex<()>,
}

type Shared = State<Arc<App>>;

pub fn router(app: Arc<App>) -> Router {
    Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/api/server", get(server))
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

pub struct Error(StatusCode, String);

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

async fn server(State(app): Shared) -> Json<serde_json::Value> {
    Json(json!({ "name": "dimsum", "version": env!("CARGO_PKG_VERSION"), "encoder": app.hls.encoder().name() }))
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

async fn scan(State(app): Shared) -> StatusCode {
    tokio::spawn(async move { rescan(&app).await });
    StatusCode::ACCEPTED
}

#[derive(Serialize)]
struct LibraryOut {
    name: String,
    kind: LibraryKind,
    count: usize,
}

async fn libraries(State(app): Shared) -> Result<Json<Vec<LibraryOut>>> {
    let mut out = Vec::new();
    for lib in &app.config.libraries {
        out.push(LibraryOut { name: lib.name.clone(), kind: lib.kind, count: app.db.items(&lib.name)?.len() });
    }
    Ok(Json(out))
}

async fn library_items(State(app): Shared, Path(name): Path<String>) -> Result<Json<Vec<Item>>> {
    if !app.config.libraries.iter().any(|l| l.name == name) {
        return Err(not_found("library"));
    }
    Ok(Json(app.db.items(&name)?))
}

fn load(app: &App, id: i64) -> Result<Item> {
    app.db.item(id)?.ok_or_else(|| not_found("item"))
}

async fn item(State(app): Shared, Path(id): Path<i64>) -> Result<Json<serde_json::Value>> {
    let it = load(&app, id)?;
    let mut v = serde_json::to_value(&it)?;
    v["media"] = serde_json::to_value(&it.info)?;
    Ok(Json(v))
}

/// Where the player should load this item from.
async fn play(State(app): Shared, Path(id): Path<i64>, Query(req): Query<playback::Request>) -> Result<Json<serde_json::Value>> {
    let it = load(&app, id)?;
    let out = match playback::plan(&it.info, &req) {
        Plan::Direct => json!({ "mode": "direct", "url": format!("/api/items/{id}/file") }),
        Plan::AudioAac => json!({ "mode": "direct", "url": format!("/api/items/{id}/audio.m4a") }),
        Plan::Hls(plan) => {
            let keyframes = match plan.video {
                Some(VideoMode::Copy { .. }) => Some(keyframes(&app, &it).await?),
                _ => None,
            };
            let session = app.hls.session(&it, plan, keyframes.as_deref())?;
            json!({ "mode": "hls", "url": format!("/api/hls/{}/master.m3u8", session.id) })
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

async fn progress(State(app): Shared, Path(id): Path<i64>, Json(body): Json<ProgressIn>) -> Result<Json<Item>> {
    let it = load(&app, id)?;
    match (body.watched, body.position) {
        (Some(w), _) => app.db.set_watched(id, w)?,
        (None, Some(p)) => app.db.set_progress(id, p, it.duration)?,
        (None, None) => return Err(Error(StatusCode::BAD_REQUEST, "send position or watched".into())),
    }
    Ok(Json(load(&app, id)?))
}

async fn continue_watching(State(app): Shared) -> Result<Json<Vec<Item>>> {
    Ok(Json(app.db.continue_watching(20)?))
}

#[derive(Deserialize)]
struct SearchIn {
    q: String,
}

async fn search(State(app): Shared, Query(q): Query<SearchIn>) -> Result<Json<Vec<Item>>> {
    let q = q.q.trim();
    if q.is_empty() {
        return Ok(Json(Vec::new()));
    }
    Ok(Json(app.db.search(q, 100)?))
}

async fn subtitles(State(app): Shared, Path(id): Path<i64>) -> Result<Json<Vec<subs::Subtitle>>> {
    let it = load(&app, id)?;
    if it.info.video.is_none() {
        return Ok(Json(Vec::new()));
    }
    Ok(Json(subs::list(&app.config.ffmpeg.ffprobe, std::path::Path::new(&it.path)).await?))
}

async fn subtitle(State(app): Shared, Path((id, sub)): Path<(i64, String)>) -> Result<Response> {
    let it = load(&app, id)?;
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

async fn file(State(app): Shared, Path(id): Path<i64>, req: Request) -> Result<Response> {
    serve(PathBuf::from(load(&app, id)?.path), req).await
}

async fn audio(State(app): Shared, Path(id): Path<i64>, req: Request) -> Result<Response> {
    let it = load(&app, id)?;
    let dest = cache_dir(&app, "audio")?.join(format!("{id}-{}.m4a", it.mtime));
    hls::audio_aac(&app.config.ffmpeg.ffmpeg, std::path::Path::new(&it.path), &dest).await?;
    serve(dest, req).await
}

async fn image(State(app): Shared, Path(id): Path<i64>, req: Request) -> Result<Response> {
    let it = load(&app, id)?;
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

async fn hls_file(State(app): Shared, Path((session, name)): Path<(String, String)>, req: Request) -> Result<Response> {
    let s = app.hls.get(&session).ok_or_else(|| not_found("session"))?;
    let playlist = |body: String| ([(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")], body).into_response();
    match name.as_str() {
        "master.m3u8" => Ok(playlist(s.master_playlist())),
        "main.m3u8" => Ok(playlist(s.media_playlist())),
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

use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tower::ServiceExt;
use tower_http::services::ServeFile;

use crate::albums;
use crate::art;
use crate::auth::{self, Access, Owner, Throttle};
use crate::config::Config;
use crate::covers::Covers;
use crate::db::{Db, Favorite, Item, Recent, Sort};
use crate::hls::{self, Hls};
use crate::playback::{self, Plan, VideoMode};
use crate::probe;
use crate::subs;

pub struct App {
    pub config: Config,
    pub db: Db,
    pub hls: Hls,
    pub covers: Covers,
    pub thumbs: art::Thumbs,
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
        .route("/api/scan", post(scan))
        .route("/api/libraries", get(libraries))
        .route("/api/libraries/{name}/items", get(library_items))
        .route("/api/albums", get(albums))
        .route("/api/albums/cover", delete(clear_album_cover))
        .route("/api/items/{id}", get(item))
        .route("/api/items/{id}/play", get(play))
        .route("/api/items/{id}/file", get(file))
        .route("/api/items/{id}/audio.m4a", get(audio))
        .route("/api/items/{id}/image", get(image))
        .route("/api/items/{id}/progress", put(progress))
        .route("/api/items/{id}/subtitles", get(subtitles))
        .route("/api/items/{id}/subtitles/{sub}", get(subtitle))
        .route("/api/continue", get(continue_watching))
        .route("/api/recent", get(recent))
        .route("/api/search", get(search))
        .route("/api/favorites", get(favorites).put(add_favorite).delete(remove_favorite))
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
    /// Registered folders the viewer sees (for the owner's editor only).
    #[serde(skip_serializing_if = "Option::is_none")]
    libraries: Option<Vec<String>>,
}

fn viewer_out(v: crate::db::Viewer, with_libraries: bool) -> ViewerOut {
    ViewerOut { id: v.id, name: v.name, owner: v.owner, locked: v.secret.is_some(), libraries: with_libraries.then_some(v.libraries) }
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
    if !app.throttle.attempt(v.id) {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "too many wrong tries; wait a minute".into()));
    }
    let ok = match &v.secret {
        None => true,
        Some(hash) => body.secret.as_deref().is_some_and(|s| auth::check_secret(s, hash)),
    };
    if ok {
        app.throttle.succeeded(v.id);
    } else {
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
    /// Names of registered folders the viewer may see.
    #[serde(default)]
    libraries: Vec<String>,
}

fn valid_libraries(app: &App, libraries: Vec<String>) -> Result<Vec<String>> {
    for l in &libraries {
        if !app.config.libraries.iter().any(|c| &c.name == l) {
            return Err(bad_request("no such folder on this server"));
        }
    }
    Ok(libraries)
}

async fn create_viewer(_: Owner, State(app): Shared, Json(body): Json<ViewerIn>) -> Result<Json<ViewerOut>> {
    let secret = match body.pin.as_deref().filter(|p| !p.is_empty()) {
        Some(pin) => {
            valid_pin(pin)?;
            Some(auth::hash_secret(pin)?)
        }
        None => None,
    };
    let libraries = valid_libraries(&app, body.libraries)?;
    let id = app
        .db
        .create_viewer(&valid_name(&body.name)?, secret.as_deref(), false, &libraries)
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
    let libraries = if v.owner { Vec::new() } else { valid_libraries(&app, body.libraries)? };
    app.db
        .update_viewer(id, &valid_name(&body.name)?, secret.as_ref().map(|s| s.as_deref()), &libraries)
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

pub async fn rescan(app: &App) {
    let _guard = app.scanning.lock().await;
    for lib in &app.config.libraries {
        match crate::scan::scan(&app.db, &app.config.ffmpeg.ffprobe, lib).await {
            Ok(s) => tracing::info!(library = %lib.name, ?s, "scanned"),
            Err(e) => tracing::error!(library = %lib.name, "scan failed: {e:#}"),
        }
    }
    enqueue_missing_covers(app);
}

/// Queue albums that have neither local nor embedded art for background cover
/// lookup. Non-blocking; the background worker paces requests at <= 1 req/s.
pub fn enqueue_missing_covers(app: &App) {
    if !app.config.fetch_covers {
        return;
    }
    let mut by_album: std::collections::HashMap<String, Vec<Item>> = std::collections::HashMap::new();
    for lib in &app.config.libraries {
        match app.db.items(0, &lib.name) {
            Ok(items) => {
                for it in items {
                    if it.kind != "track" {
                        continue;
                    }
                    let Some(album) = it.album.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                        continue;
                    };
                    let key = crate::covers::album_key(it.album_artist.as_deref(), album);
                    by_album.entry(key).or_default().push(it);
                }
            }
            Err(e) => tracing::warn!(library = %lib.name, "reading tracks for cover lookup failed: {e:#}"),
        }
    }
    let mut queued = 0usize;
    for group in by_album.into_values() {
        if group.iter().any(|t| t.info.has_cover || art::local(t).is_some()) {
            continue;
        }
        if let Some(first) = group.first()
            && app.covers.enqueue(first)
        {
            queued += 1;
        }
    }
    if queued > 0 {
        tracing::info!(albums = queued, "queued missing album covers for background lookup");
    }
}

async fn scan(_: Owner, State(app): Shared) -> StatusCode {
    tokio::spawn(async move { rescan(&app).await });
    StatusCode::ACCEPTED
}

#[derive(Serialize)]
struct LibraryOut {
    name: String,
    /// Films and episodes.
    videos: usize,
    tracks: usize,
}

/// The registered folders this viewer sees, with what's in them.
async fn libraries(access: Access, State(app): Shared) -> Result<Json<Vec<LibraryOut>>> {
    let mut out = Vec::new();
    for lib in app.config.libraries.iter().filter(|l| access.sees_library(&l.name)) {
        let items = app.db.items(access.viewer, &lib.name)?;
        let tracks = items.iter().filter(|i| i.kind == "track").count();
        out.push(LibraryOut { name: lib.name.clone(), videos: items.len() - tracks, tracks });
    }
    Ok(Json(out))
}

/// A registered folder this viewer sees; otherwise it doesn't exist for them.
fn seen_library(access: &Access, name: &str) -> Result<()> {
    if !access.sees_library(name) {
        return Err(not_found("library"));
    }
    Ok(())
}

#[derive(Deserialize)]
struct ItemsIn {
    limit: Option<usize>,
    offset: Option<usize>,
    sort: Option<Sort>,
}

async fn library_items(access: Access, State(app): Shared, Path(name): Path<String>, Query(q): Query<ItemsIn>) -> Result<Response> {
    seen_library(&access, &name)?;
    let (items, total) = if q.limit.is_none() && q.offset.is_none() && q.sort.is_none() {
        let items = app.db.items(access.viewer, &name)?;
        let total = items.len();
        (items, total)
    } else {
        app.db.items_page(access.viewer, &name, q.sort.unwrap_or(Sort::Title), q.limit, q.offset.unwrap_or(0))?
    };
    Ok(([("x-total-count", total.to_string())], Json(items)).into_response())
}

#[derive(Deserialize)]
struct AlbumsIn {
    /// Only this registered folder's albums.
    library: Option<String>,
}

/// Albums in the folders this viewer sees.
async fn albums(access: Access, State(app): Shared, Query(q): Query<AlbumsIn>) -> Result<Json<Vec<albums::Album>>> {
    if let Some(name) = &q.library {
        seen_library(&access, name)?;
    }
    let mut tracks = Vec::new();
    for lib in app.config.libraries.iter().filter(|l| access.sees_library(&l.name) && q.library.as_ref().is_none_or(|n| n == &l.name)) {
        tracks.extend(app.db.items(access.viewer, &lib.name)?.into_iter().filter(|it| it.kind == "track" && access.sees(it)));
    }
    let favs = app.db.favorites(access.viewer)?;
    let mut out = albums::group(tracks);
    for a in &mut out {
        a.favorite = favs.iter().any(|f| album_matches(f, a));
    }
    Ok(Json(out))
}

fn album_matches(fav: &Favorite, a: &albums::Album) -> bool {
    matches!(fav, Favorite::Album { library, album_artist, album } if a.is(library.as_deref(), album_artist.as_deref(), album))
}

#[derive(Serialize, Default)]
struct FavoritesOut {
    movies: Vec<Item>,
    episodes: Vec<Item>,
    tracks: Vec<Item>,
    shows: Vec<ShowOut>,
    albums: Vec<albums::Album>,
    artists: Vec<ArtistOut>,
}

#[derive(Serialize)]
struct ShowOut {
    library: String,
    name: String,
    episodes: usize,
    /// The first episode, for `/image`.
    cover: i64,
}

#[derive(Serialize)]
struct ArtistOut {
    name: String,
    /// Albums by them (as album artist).
    albums: usize,
    /// Tracks by them, featured or as album artist.
    tracks: usize,
    /// An item id for `/image`.
    cover: i64,
}

/// The viewer's favorites, newest first in each group. Only what's in the
/// folders they see shows; the rest is kept for when a folder comes back.
async fn favorites(access: Access, State(app): Shared) -> Result<Json<FavoritesOut>> {
    let mut items = Vec::new();
    for lib in app.config.libraries.iter().filter(|l| access.sees_library(&l.name)) {
        items.extend(app.db.items(access.viewer, &lib.name)?);
    }
    let all_albums = albums::group(items.iter().filter(|it| it.kind == "track").cloned());
    let mut out = FavoritesOut::default();
    for fav in app.db.favorites(access.viewer)? {
        match &fav {
            Favorite::Item { id } => {
                let Some(it) = items.iter().find(|it| it.id == *id) else { continue };
                match it.kind.as_str() {
                    "movie" => out.movies.push(it.clone()),
                    "episode" => out.episodes.push(it.clone()),
                    _ => out.tracks.push(it.clone()),
                }
            }
            Favorite::Show { library, name } => {
                let eps: Vec<&Item> = items
                    .iter()
                    .filter(|it| it.kind == "episode" && &it.library == library && it.show.as_deref().is_some_and(|s| albums::same(s, name)))
                    .collect();
                if let Some(first) = eps.first() {
                    let name = first.show.clone().unwrap_or_default();
                    out.shows.push(ShowOut { library: library.clone(), name, episodes: eps.len(), cover: first.id });
                }
            }
            Favorite::Album { .. } => {
                for a in all_albums.iter().filter(|a| album_matches(&fav, a)) {
                    if !out.albums.iter().any(|o| o.library == a.library && album_matches(&fav, o)) {
                        out.albums.push(albums::Album { favorite: true, ..a.clone() });
                    }
                }
            }
            Favorite::Artist { name } => {
                let by = |o: &Option<String>| o.as_deref().is_some_and(|a| albums::same(a, name));
                let theirs: Vec<&albums::Album> = all_albums.iter().filter(|a| by(&a.album_artist)).collect();
                let tracks: Vec<&Item> = items.iter().filter(|it| it.kind == "track" && (by(&it.album_artist) || by(&it.artist))).collect();
                if let Some(first) = tracks.first() {
                    let cover = theirs.first().map_or(first.id, |a| a.cover);
                    out.artists.push(ArtistOut { name: name.clone(), albums: theirs.len(), tracks: tracks.len(), cover });
                }
            }
        }
    }
    Ok(Json(out))
}

fn named(name: &str) -> Result<()> {
    if name.trim().is_empty() {
        return Err(bad_request("a favorite needs a name"));
    }
    Ok(())
}

/// `{type: item, id}`, `{type: show, library, name}`, `{type: album, library?, album_artist?, album}`
/// or `{type: artist, name}`.
async fn add_favorite(access: Access, State(app): Shared, Json(fav): Json<Favorite>) -> Result<StatusCode> {
    match &fav {
        Favorite::Item { id } => {
            load(&app, &access, *id)?;
        }
        Favorite::Show { library, name } => {
            seen_library(&access, library)?;
            named(name)?;
        }
        Favorite::Album { library, album, .. } => {
            if let Some(l) = library {
                seen_library(&access, l)?;
            }
            named(album)?;
        }
        Favorite::Artist { name } => named(name)?,
    }
    app.db.add_favorite(access.viewer, &fav)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn remove_favorite(access: Access, State(app): Shared, Json(fav): Json<Favorite>) -> Result<StatusCode> {
    app.db.remove_favorite(access.viewer, &fav)?;
    Ok(StatusCode::NO_CONTENT)
}

/// The item, if this viewer may see it; otherwise it doesn't exist for them.
fn load(app: &App, access: &Access, id: i64) -> Result<Item> {
    app.db.item(access.viewer, id)?.filter(|it| access.sees(it)).ok_or_else(|| not_found("item"))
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
    Ok(Json(app.db.continue_watching(access.viewer, 20, |it| access.sees(it))?))
}

#[derive(Deserialize)]
struct RecentIn {
    limit: Option<usize>,
}

async fn recent(access: Access, State(app): Shared, Query(q): Query<RecentIn>) -> Result<Json<Vec<Recent>>> {
    let limit = q.limit.unwrap_or(20).min(100);
    Ok(Json(app.db.recent(access.viewer, access.libraries(), limit)?))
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
    Ok(Json(app.db.search(access.viewer, q, 100, |it| access.sees(it))?))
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
    let fixed = content_type(&path);
    let mut res = ServeFile::new(path).oneshot(req).await?.map(Body::new);
    if let Some(ty) = fixed {
        res.headers_mut().insert(header::CONTENT_TYPE, header::HeaderValue::from_static(ty));
    }
    Ok(res)
}

/// Types the guess gets wrong for players: "audio/m4a" is no type AVPlayer knows.
fn content_type(path: &std::path::Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "m4a" => Some("audio/mp4"),
        _ => None,
    }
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

#[derive(Deserialize)]
struct ImageIn {
    /// `still`: a frame from the video even when a poster sits beside it (episode rows).
    kind: Option<String>,
}

async fn image(access: Access, State(app): Shared, Path(id): Path<i64>, Query(q): Query<ImageIn>, req: Request) -> Result<Response> {
    let it = load(&app, &access, id)?;
    let still = q.kind.as_deref() == Some("still") && it.info.video.is_some();
    let path = match art::local(&it).filter(|_| !still) {
        Some(p) => p,
        None => {
            let dest = cache_dir(&app, "images")?.join(format!("{id}-{}-v2.jpg", it.mtime));
            if it.info.video.is_some() || it.info.has_cover {
                app.thumbs.extract(&app.config.ffmpeg.ffmpeg, &it, &dest).await.map_err(|_| not_found("image"))?;
                dest
            } else if app.config.fetch_covers && it.kind == "track" {
                if let Some(cached) = app.covers.cached(&it) {
                    cached
                } else {
                    // Non-blocking: queue for background fetch and return 404 right away.
                    app.covers.enqueue(&it);
                    return Err(not_found("image"));
                }
            } else {
                return Err(not_found("image"));
            }
        }
    };
    serve(path, req).await
}

#[derive(Deserialize)]
struct AlbumCoverIn {
    album_artist: Option<String>,
    album: String,
}

/// Owner only: clear a cached online album cover (or negative-cache marker) so
/// the next image request retries the lookup.
async fn clear_album_cover(_: Owner, State(app): Shared, Json(body): Json<AlbumCoverIn>) -> Result<StatusCode> {
    if body.album.trim().is_empty() {
        return Err(bad_request("an album needs a name"));
    }
    app.covers.clear(body.album_artist.as_deref(), &body.album)?;
    Ok(StatusCode::NO_CONTENT)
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
            let mut config: Config = serde_json::from_value(json!({ "data_dir": dir.path().join("data") })).unwrap();
            let db = Db::memory();
            for name in ["Kids", "Adults"] {
                config.libraries.push(Library { name: name.into(), path: dir.path().join(name) });
            }
            for (lib, file, title, kind) in [("Kids", "Cartoon.mp4", "Cartoon", "movie"), ("Kids", "Song.m4a", "Song", "track"), ("Adults", "Thriller.mp4", "Thriller", "movie")] {
                let path = dir.path().join(lib).join(file).to_string_lossy().into_owned();
                db.upsert(&Item { library: lib.into(), kind: kind.into(), path, title: title.into(), duration: 1000.0, ..Default::default() })
                    .unwrap();
            }
            let hls = Hls::new(dir.path().join("hls"), "ffmpeg".into(), crate::encoder::Encoder::Software).unwrap();
            let covers = Covers::new(config.data_dir.join("cache").join("albums")).unwrap();
            let app = Arc::new(App { config, db, hls, covers, thumbs: Default::default(), scanning: Default::default(), throttle: Default::default() });
            Server { app, _dir: dir }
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

    #[test]
    fn m4a_is_served_as_audio_mp4() {
        assert_eq!(content_type(std::path::Path::new("/m/Song.M4A")), Some("audio/mp4"));
        assert_eq!(content_type(std::path::Path::new("/m/Song.flac")), None);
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
        let db = Db::memory();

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

        let hls = Hls::new(dir.path().join("hls"), "ffmpeg".into(), crate::encoder::Encoder::Software).unwrap();
        let covers = Covers::with_options(
            config.data_dir.join("cache").join("albums"),
            base.clone(),
            base.clone(),
            base,
            Duration::from_secs(3600),
            Duration::ZERO,
        )
        .unwrap();
        let app = Arc::new(App { config, db, hls, covers, thumbs: Default::default(), scanning: Default::default(), throttle: Default::default() });
        let s = Server { app, _dir: dir };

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
}

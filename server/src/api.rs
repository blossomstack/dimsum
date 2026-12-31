use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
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
use crate::db::{Db, Favorite, IptvChannelFilter, IptvGroup, IptvNext, IptvNow, IptvSource, IptvSourceSummary, Item, Recent, Sort};
use crate::hls::{self, Hls};
use crate::iptv::{self, Iptv};
use crate::playback::{self, Plan, VideoMode};
use crate::probe;
use crate::subs;

pub struct App {
    pub config: Config,
    pub db: Db,
    pub hls: Hls,
    pub covers: Covers,
    pub iptv: Arc<Iptv>,
    pub thumbs: art::Thumbs,
    pub scanning: tokio::sync::Mutex<()>,
    /// Held while keyframes are read in the background; the items that failed, so a broken
    /// file isn't read whole again after every scan.
    pub keyframe_index: tokio::sync::Mutex<std::collections::HashSet<i64>>,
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
        .route("/api/iptv/sources", get(iptv_sources).post(create_iptv_source))
        .route("/api/iptv/sources/{id}", put(update_iptv_source).delete(delete_iptv_source))
        .route("/api/iptv/sources/{id}/refresh", post(refresh_iptv_source))
        .route("/api/iptv/filters", get(iptv_filters))
        .route("/api/iptv/groups", get(iptv_groups))
        .route("/api/iptv/channels", get(iptv_channels))
        .route("/api/iptv/channels/{id}/favorite", put(add_iptv_favorite).delete(remove_iptv_favorite))
        .route("/api/iptv/channels/{id}/play", get(iptv_play))
        .route("/api/iptv/channels/{id}/manifest.m3u8", get(iptv_manifest))
        .route("/api/iptv/channels/{id}/proxy", get(iptv_proxy))
        .route("/api/iptv/channels/{id}/logo", get(iptv_logo))
        .route("/api/hls/{session}/{file}", get(hls_file))
        .route("/api/diagnostics/playback", post(playback_diagnostics).layer(DefaultBodyLimit::max(DIAG_MAX_BODY)))
        .with_state(app)
}

/// Largest diagnostics upload, in bytes, and most events in one.
const DIAG_MAX_BODY: usize = 64 * 1024;
const DIAG_MAX_EVENTS: usize = 200;

#[derive(Deserialize)]
struct ClientEvent {
    /// Client clock, seconds since the Unix epoch.
    ts: Option<f64>,
    item: Option<i64>,
    /// Playback position in seconds.
    pos: Option<f64>,
    event: String,
    detail: Option<String>,
}

/// Cuts a client string to `max` chars, drops control characters (no forged log lines)
/// and blanks anything that looks like a token: `t=`/`token=` values and `Bearer …`.
fn scrub(s: &str, max: usize) -> String {
    let s: String = s.chars().filter(|c| !c.is_control()).take(max).collect();
    let is_end = |c: char| matches!(c, '&' | ' ' | '"' | '\'' | ',' | ';' | ')' | '#');
    let mut out = String::with_capacity(s.len());
    let mut rest = s.as_str();
    let mut at_key_start = true; // start of text, or just after `?`, `&` or a space
    while let Some(c) = rest.chars().next() {
        let starts = |k: &str| rest.get(..k.len()).is_some_and(|h| h.eq_ignore_ascii_case(k));
        let key = if at_key_start { ["token=", "t="].into_iter().find(|k| starts(k)) } else { None };
        if let Some(k) = key {
            out.push_str(&rest[..k.len()]);
            out.push_str("<redacted>");
            rest = &rest[k.len()..];
            rest = rest.find(is_end).map_or("", |i| &rest[i..]);
            at_key_start = false;
        } else if starts("bearer ") {
            out.push_str(&rest[..7]);
            out.push_str("<redacted>");
            rest = &rest[7..];
            rest = rest.find(is_end).map_or("", |i| &rest[i..]);
            at_key_start = false;
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
            at_key_start = matches!(c, '?' | '&' | ' ');
        }
    }
    out
}

/// Playback traces from the players, one `dimsum::client` log line per event.
async fn playback_diagnostics(access: Access, Json(events): Json<Vec<ClientEvent>>) -> Result<StatusCode> {
    if events.len() > DIAG_MAX_EVENTS {
        return Err(Error(StatusCode::PAYLOAD_TOO_LARGE, format!("at most {DIAG_MAX_EVENTS} events per request")));
    }
    for e in events {
        tracing::info!(
            target: "dimsum::client",
            viewer = access.viewer,
            item = e.item,
            ts = e.ts,
            pos = e.pos,
            event = %scrub(&e.event, 64),
            detail = %scrub(e.detail.as_deref().unwrap_or(""), 1024),
        );
    }
    Ok(StatusCode::NO_CONTENT)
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

fn viewer_out(app: &App, v: crate::db::Viewer, with_libraries: bool) -> ViewerOut {
    let libraries = with_libraries.then(|| {
        if v.owner && !v.libraries_scoped {
            app.config.libraries.iter().map(|l| l.name.clone()).collect()
        } else {
            v.libraries
        }
    });
    ViewerOut { id: v.id, name: v.name, owner: v.owner, locked: v.secret.is_some(), libraries }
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
    Ok(Json(SignedIn { token, viewer: viewer_out(app, v, false) }))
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
    Ok(Json(app.db.viewers()?.into_iter().map(|v| viewer_out(&app, v, false)).collect()))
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
    Ok(Json(viewer_out(&app, v, false)))
}

async fn viewer(_: Owner, State(app): Shared, Path(id): Path<i64>) -> Result<Json<ViewerOut>> {
    let v = app.db.viewer(id)?.ok_or_else(|| not_found("viewer"))?;
    Ok(Json(viewer_out(&app, v, true)))
}

#[derive(Deserialize)]
struct ViewerIn {
    name: String,
    /// A viewer's PIN: absent keeps it, empty removes it. For the owner, a new password.
    pin: Option<String>,
    /// Names of registered folders the viewer (or owner) may see; absent on PUT keeps existing selection.
    libraries: Option<Vec<String>>,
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
    let libraries = valid_libraries(&app, body.libraries.unwrap_or_default())?;
    let id = app
        .db
        .create_viewer(&valid_name(&body.name)?, secret.as_deref(), false, &libraries)
        .map_err(|_| Error(StatusCode::CONFLICT, "a viewer with that name exists".into()))?;
    Ok(Json(viewer_out(&app, app.db.viewer(id)?.ok_or_else(|| not_found("viewer"))?, true)))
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
    let libraries = match body.libraries {
        Some(libs) => Some(valid_libraries(&app, libs)?),
        None => None,
    };
    app.db
        .update_viewer(id, &valid_name(&body.name)?, secret.as_ref().map(|s| s.as_deref()), libraries.as_deref())
        .map_err(|_| Error(StatusCode::CONFLICT, "a viewer with that name exists".into()))?;
    Ok(Json(viewer_out(&app, app.db.viewer(id)?.ok_or_else(|| not_found("viewer"))?, true)))
}

async fn delete_viewer(_: Owner, State(app): Shared, Path(id): Path<i64>) -> Result<StatusCode> {
    let v = app.db.viewer(id)?.ok_or_else(|| not_found("viewer"))?;
    if v.owner {
        return Err(bad_request("the owner can't be removed"));
    }
    app.db.delete_viewer(id)?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn rescan(app: &Arc<App>, log_unchanged: bool) {
    let guard = app.scanning.lock().await;
    for lib in &app.config.libraries {
        match crate::scan::scan(&app.db, &app.config.ffmpeg.ffprobe, lib).await {
            Ok(s) => {
                let changed = s.added_or_changed > 0 || s.removed > 0 || s.failed > 0;
                if changed || log_unchanged {
                    tracing::info!(library = %lib.name, ?s, "scanned");
                } else {
                    tracing::debug!(library = %lib.name, ?s, "scanned");
                }
            }
            Err(e) => tracing::error!(library = %lib.name, "scan failed: {e:#}"),
        }
    }
    enqueue_missing_covers(app);
    drop(guard);
    // Hours for a new library: not under the scan lock, nor in the way of the next scan.
    let app = app.clone();
    tokio::spawn(async move {
        reprobe_videos(&app).await;
        index_keyframes(&app).await;
    });
}

/// Probes videos catalogued before probing read what it reads now (audio profiles, for
/// "DTS-HD MA 7.1"). Unlike a rescan of a changed file, it keeps their cached keyframes.
async fn reprobe_videos(app: &App) {
    let Ok(_one) = app.keyframe_index.try_lock() else { return };
    let mut n = 0;
    for lib in &app.config.libraries {
        let Ok(items) = app.db.items(0, &lib.name) else { continue };
        for it in items.iter().filter(|it| it.info.video.is_some() && it.info.probe_version < probe::PROBE_VERSION) {
            match probe::probe(&app.config.ffmpeg.ffprobe, std::path::Path::new(&it.path)).await {
                Ok(info) => match app.db.set_info(it.id, &info) {
                    Ok(()) => n += 1,
                    Err(e) => tracing::warn!(id = it.id, "saving probe failed: {e:#}"),
                },
                Err(e) => tracing::debug!(id = it.id, "probing again failed: {e:#}"),
            }
        }
    }
    if n > 0 {
        tracing::info!(items = n, "probed videos again");
    }
}

/// Reads keyframes ahead of time for videos HLS will stream-copy: it means reading the whole
/// file, which a first play shouldn't wait for. Runs after each scan; only new files take time.
async fn index_keyframes(app: &App) {
    // One at a time; the one running picks up what a later scan adds, or the next scan does.
    let Ok(mut failed) = app.keyframe_index.try_lock() else { return };
    let missing = match app.db.ids_without_keyframes() {
        Ok(ids) => ids,
        Err(e) => return tracing::warn!("listing items without keyframes failed: {e:#}"),
    };
    if missing.is_empty() {
        return;
    }
    let hls = playback::Request { mode: Some("hls".into()), ..Default::default() };
    let (mut read, started) = (0, std::time::Instant::now());
    for lib in &app.config.libraries {
        let Ok(items) = app.db.items(0, &lib.name) else { continue };
        for it in &items {
            if !missing.contains(&it.id) || failed.contains(&it.id) {
                continue;
            }
            let Plan::Hls(plan) = playback::plan(&it.info, &hls) else { continue };
            if !matches!(plan.video, Some(VideoMode::Copy { .. })) {
                continue;
            }
            match keyframes(app, it).await {
                Ok(_) => read += 1,
                Err(Error(_, e)) => {
                    tracing::warn!(id = it.id, "reading keyframes failed: {e}");
                    failed.insert(it.id);
                }
            }
        }
    }
    if read > 0 {
        tracing::info!(read, secs = started.elapsed().as_secs(), "indexed keyframes");
    }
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
    tokio::spawn(async move { rescan(&app, true).await });
    StatusCode::ACCEPTED
}

#[derive(Serialize)]
struct LibraryOut {
    name: String,
    /// Films and episodes.
    videos: usize,
    tracks: usize,
}

#[derive(Deserialize)]
struct LibrariesIn {
    /// Owner only: include every registered folder, even those hidden from the owner's own view.
    all: Option<bool>,
}

/// The registered folders this viewer sees, with what's in them.
async fn libraries(access: Access, State(app): Shared, Query(q): Query<LibrariesIn>) -> Result<Json<Vec<LibraryOut>>> {
    let show_all = q.all == Some(true);
    if show_all && !access.owner {
        return Err(Error(StatusCode::FORBIDDEN, "only the owner can do that".into()));
    }
    let mut out = Vec::new();
    for lib in app.config.libraries.iter().filter(|l| show_all || access.sees_library(&l.name)) {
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
    if let Some(tracks) = v["media"]["audio"].as_array_mut() {
        for (t, a) in tracks.iter_mut().zip(&it.info.audio) {
            t["format"] = json!(a.format());
        }
    }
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
            let session = app.hls.session(&it, plan, keyframes.as_ref(), &device(&access))?;
            json!({ "mode": "hls", "url": format!("/api/hls/{}/master.m3u8{q}", session.id) })
        }
    };
    Ok(Json(out))
}

/// Tells one signed-in device's HLS sessions from another's, without putting its token in the id.
fn device(access: &Access) -> String {
    auth::token_hash(&access.token)[..12].to_string()
}

/// The HLS session `id` names, made again if it was closed while the player paused for a
/// while, or lost when the server restarted. Only what `play` hands this device can be made.
async fn reopen_session(app: &App, access: &Access, it: &Item, id: &str) -> Result<Arc<hls::Session>> {
    let device = device(access);
    let tracks: Vec<Option<u32>> = std::iter::once(None).chain(it.info.audio.iter().map(|a| Some(a.index))).collect();
    let asks: Vec<(Option<u32>, Option<&str>)> =
        tracks.iter().flat_map(|&audio| playback::AUDIO_CAPS.iter().map(move |&caps| (audio, caps))).collect();
    for (audio, caps) in asks {
        let req = playback::Request { mode: Some("hls".into()), audio, audio_caps: caps.map(String::from), ..Default::default() };
        let Plan::Hls(plan) = playback::plan(&it.info, &req) else { continue };
        if hls::session_id(it.id, &plan, &device) != id {
            continue;
        }
        let keyframes = match plan.video {
            Some(VideoMode::Copy { .. }) => Some(keyframes(app, it).await?),
            _ => None,
        };
        tracing::info!(session = %id, "reopening session");
        return Ok(app.hls.session(it, plan, keyframes.as_ref(), &device)?);
    }
    Err(not_found("session"))
}

async fn keyframes(app: &App, it: &Item) -> Result<probe::Keyframes> {
    if let Some(mut k) = app.db.keyframes(it.id)? {
        if k.delay.is_none() {
            // Cached before the delay was kept: the first packets tell it.
            k.delay = Some(probe::video_delay(&app.config.ffmpeg.ffprobe, std::path::Path::new(&it.path)).await.unwrap_or(0.0));
            app.db.set_keyframes(it.id, &k)?;
        }
        return Ok(k);
    }
    // Reading a big file can outlast the client's request: finish and keep it anyway,
    // so asking again plays.
    let (ffprobe, id, path, start) = (app.config.ffmpeg.ffprobe.clone(), it.id, it.path.clone(), it.info.start_time);
    let db = app.db.clone();
    let task = tokio::spawn(async move {
        let started = std::time::Instant::now();
        let mut k = probe::keyframes(&ffprobe, std::path::Path::new(&path)).await?;
        k.times.iter_mut().for_each(|t| *t -= start);
        tracing::info!(id, count = k.times.len(), secs = started.elapsed().as_secs_f32(), "read keyframes");
        db.set_keyframes(id, &k)?;
        anyhow::Ok(k)
    });
    Ok(task.await.map_err(anyhow::Error::from)??)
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
    if session.starts_with("live-") {
        let s = app.hls.get_live(&session).ok_or_else(|| not_found("session"))?;
        let q = access.query();
        if name == "index.m3u8" {
            let body = app.hls.live_playlist(&s, &q).await?;
            return Ok((
                [
                    (header::CONTENT_TYPE, "application/vnd.apple.mpegurl"),
                    (header::CACHE_CONTROL, "no-cache"),
                ],
                body,
            )
                .into_response());
        }
        let seg = app.hls.live_segment(&s, &name).ok_or_else(|| not_found("segment"))?;
        let mut res = ServeFile::new(seg).oneshot(req).await?.map(Body::new);
        res.headers_mut().insert(header::CONTENT_TYPE, header::HeaderValue::from_static("video/mp2t"));
        return Ok(res);
    }

    // Session ids start with the item id; sessions are shared, so check this viewer's access.
    let item_id: i64 = session.split('-').next().and_then(|n| n.parse().ok()).ok_or_else(|| not_found("session"))?;
    let it = load(&app, &access, item_id)?;
    let s = match app.hls.get(&session) {
        Some(s) => s,
        None => reopen_session(&app, &access, &it, &session).await?,
    };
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

// ---- IPTV ----

fn valid_iptv_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 80 {
        return Err(bad_request("a source name needs 1 to 80 characters"));
    }
    Ok(name.to_string())
}

fn valid_iptv_url(url: &str) -> Result<String> {
    iptv::validate_http_url(url).map_err(|e| bad_request(&e.to_string()))
}

fn valid_iptv_refresh(secs: i64) -> Result<i64> {
    if secs < iptv::MIN_REFRESH_SECS {
        return Err(bad_request("refresh_secs must be at least 60"));
    }
    Ok(secs)
}

#[derive(Deserialize)]
struct IptvSourceCreateIn {
    name: String,
    url: String,
    epg_url: Option<String>,
    refresh_secs: Option<i64>,
}

/// Deserialize a tri-state JSON field: absent -> `None`, `null` -> `Some(None)`, value -> `Some(Some(v))`.
fn deserialize_opt_opt<'de, D>(deserializer: D) -> std::result::Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
struct IptvSourceUpdateIn {
    name: Option<String>,
    url: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_opt")]
    epg_url: Option<Option<String>>,
    enabled: Option<bool>,
    refresh_secs: Option<i64>,
}

async fn iptv_sources(_: Owner, State(app): Shared) -> Result<Json<Vec<IptvSource>>> {
    Ok(Json(app.db.iptv_sources()?))
}

async fn create_iptv_source(
    _: Owner,
    State(app): Shared,
    Json(body): Json<IptvSourceCreateIn>,
) -> Result<(StatusCode, Json<IptvSource>)> {
    let name = valid_iptv_name(&body.name)?;
    let url = valid_iptv_url(&body.url)?;
    let epg_url = match body.epg_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(u) => Some(valid_iptv_url(u)?),
        None => None,
    };
    let refresh_secs = valid_iptv_refresh(body.refresh_secs.unwrap_or(iptv::DEFAULT_REFRESH_SECS))?;
    let source = app.db.create_iptv_source(&name, &url, epg_url.as_deref(), refresh_secs)?;
    app.iptv.trigger_refresh(source.id);
    Ok((StatusCode::CREATED, Json(source)))
}

async fn update_iptv_source(
    _: Owner,
    State(app): Shared,
    Path(id): Path<i64>,
    Json(body): Json<IptvSourceUpdateIn>,
) -> Result<Json<IptvSource>> {
    let existing = app.db.iptv_source(id)?.ok_or_else(|| not_found("iptv source"))?;
    let name = match body.name {
        Some(n) => valid_iptv_name(&n)?,
        None => existing.name.clone(),
    };
    let url = match body.url {
        Some(u) => valid_iptv_url(&u)?,
        None => existing.url.clone(),
    };
    let epg_url = match body.epg_url {
        None => existing.epg_url.clone(),
        Some(None) => None,
        Some(Some(u)) => {
            let trimmed = u.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(valid_iptv_url(trimmed)?)
            }
        }
    };
    let enabled = body.enabled.unwrap_or(existing.enabled);
    let refresh_secs = match body.refresh_secs {
        Some(s) => valid_iptv_refresh(s)?,
        None => existing.refresh_secs,
    };
    let should_refresh = enabled && (url != existing.url || epg_url != existing.epg_url || !existing.enabled);
    let updated = app
        .db
        .update_iptv_source(id, &name, &url, epg_url.as_deref(), enabled, refresh_secs)?
        .ok_or_else(|| not_found("iptv source"))?;
    if should_refresh {
        app.iptv.trigger_refresh(id);
    }
    Ok(Json(updated))
}

async fn delete_iptv_source(_: Owner, State(app): Shared, Path(id): Path<i64>) -> Result<StatusCode> {
    if !app.db.delete_iptv_source(id)? {
        return Err(not_found("iptv source"));
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn refresh_iptv_source(_: Owner, State(app): Shared, Path(id): Path<i64>) -> Result<StatusCode> {
    let _ = app.db.iptv_source(id)?.ok_or_else(|| not_found("iptv source"))?;
    app.iptv.trigger_refresh(id);
    Ok(StatusCode::ACCEPTED)
}

#[derive(Deserialize)]
struct IptvGroupsQuery {
    source_id: Option<i64>,
}

#[derive(Serialize)]
struct IptvFiltersOut {
    sources: Vec<IptvSourceSummary>,
    groups: Vec<IptvGroup>,
    total_channels: usize,
}

async fn iptv_filters(
    _: Access,
    State(app): Shared,
    Query(query): Query<IptvGroupsQuery>,
) -> Result<Json<IptvFiltersOut>> {
    let sources = app.db.iptv_source_summaries()?;
    let groups = app.db.iptv_groups(query.source_id)?;
    let total_channels = match query.source_id {
        Some(sid) => sources.iter().find(|s| s.id == sid).map_or(0, |s| s.channel_count as usize),
        None => sources.iter().map(|s| s.channel_count as usize).sum(),
    };
    Ok(Json(IptvFiltersOut { sources, groups, total_channels }))
}

async fn iptv_groups(
    _: Access,
    State(app): Shared,
    Query(query): Query<IptvGroupsQuery>,
) -> Result<Json<Vec<IptvGroup>>> {
    Ok(Json(app.db.iptv_groups(query.source_id)?))
}

#[derive(Deserialize)]
struct IptvChannelsQuery {
    group: Option<String>,
    q: Option<String>,
    source_id: Option<i64>,
    #[serde(default)]
    favorites_only: bool,
    limit: Option<usize>,
    offset: Option<usize>,
}

#[derive(Serialize)]
struct IptvChannelOut {
    id: i64,
    source_id: i64,
    name: String,
    group: String,
    groups: Vec<String>,
    logo: String,
    tvg_id: String,
    favorite: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    now: Option<IptvNow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next: Option<IptvNext>,
}

async fn iptv_channels(
    access: Access,
    State(app): Shared,
    headers: axum::http::HeaderMap,
    Query(query): Query<IptvChannelsQuery>,
) -> Result<Response> {
    let (channels, total) = app.db.iptv_channels(
        access.viewer,
        &IptvChannelFilter {
            group: query.group.as_deref(),
            q: query.q.as_deref(),
            source_id: query.source_id,
            favorites_only: query.favorites_only,
            limit: query.limit,
            offset: query.offset,
        },
    )?;
    let epg = app.db.iptv_epg_now_next(iptv::now_unix())?;
    let proxy_enabled = app.iptv.has_proxy();
    let token_q = access.query();
    let out: Vec<IptvChannelOut> = channels
        .into_iter()
        .map(|ch| {
            let (now, next) = if ch.tvg_id.is_empty() {
                (None, None)
            } else {
                epg.get(&(ch.source_id, ch.tvg_id.clone())).cloned().unwrap_or((None, None))
            };
            let groups = iptv::parse_groups(&ch.group_name);
            let group = groups.first().cloned().unwrap_or_default();
            let logo = if proxy_enabled {
                if iptv::validate_http_url(&ch.logo).is_ok() {
                    proxied_logo_url(&headers, ch.id, &token_q)
                } else {
                    String::new()
                }
            } else {
                ch.logo
            };
            IptvChannelOut {
                id: ch.id,
                source_id: ch.source_id,
                name: ch.name,
                group,
                groups,
                logo,
                tvg_id: ch.tvg_id,
                favorite: ch.favorite,
                now,
                next,
            }
        })
        .collect();
    Ok(([("x-total-count", total.to_string())], Json(out)).into_response())
}

/// Build the proxied logo URL for a channel. Uses an absolute URL when `Host`
/// (or `X-Forwarded-Host`) is present so existing clients calling `URL(string: logo)`
/// directly without a base URL continue to load logos without leaking upstream hosts.
fn proxied_logo_url(headers: &axum::http::HeaderMap, channel_id: i64, token_query: &str) -> String {
    let path = format!("/api/iptv/channels/{channel_id}/logo{token_query}");
    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(str::trim)
        .filter(|h| !h.is_empty() && !h.chars().any(|c| c.is_whitespace() || c.is_control()));
    match host {
        Some(h) => {
            let scheme = headers
                .get("x-forwarded-proto")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.split(',').next())
                .map(str::trim)
                .filter(|s| s.eq_ignore_ascii_case("https"))
                .map_or("http", |_| "https");
            format!("{scheme}://{h}{path}")
        }
        None => path,
    }
}

async fn add_iptv_favorite(access: Access, State(app): Shared, Path(id): Path<i64>) -> Result<StatusCode> {
    let _ = app.db.iptv_channel(access.viewer, id)?.ok_or_else(|| not_found("iptv channel"))?;
    app.db.add_iptv_favorite(access.viewer, id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn remove_iptv_favorite(access: Access, State(app): Shared, Path(id): Path<i64>) -> Result<StatusCode> {
    app.db.remove_iptv_favorite(access.viewer, id)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn iptv_play(access: Access, State(app): Shared, Path(id): Path<i64>) -> Result<Json<serde_json::Value>> {
    let ch = app.db.iptv_channel(access.viewer, id)?.ok_or_else(|| not_found("iptv channel"))?;
    let q = access.query();
    if app.iptv.has_proxy() {
        if iptv::is_hls_url(&ch.url) {
            return Ok(Json(json!({
                "mode": "hls",
                "url": format!("/api/iptv/channels/{}/manifest.m3u8{q}", ch.id),
            })));
        }
        let session = app.hls.live_session(
            ch.id,
            &ch.url,
            ch.user_agent.as_deref(),
            ch.referrer.as_deref(),
            Some(app.iptv.clone()),
        )?;
        return Ok(Json(json!({
            "mode": "hls",
            "url": format!("/api/hls/{}/index.m3u8{q}", session.id),
        })));
    }
    if iptv::is_direct_hls(&ch.url, ch.user_agent.as_deref(), ch.referrer.as_deref()) {
        return Ok(Json(json!({ "mode": "direct", "url": ch.url })));
    }
    let session = app.hls.live_session(ch.id, &ch.url, ch.user_agent.as_deref(), ch.referrer.as_deref(), None)?;
    Ok(Json(json!({
        "mode": "hls",
        "url": format!("/api/hls/{}/index.m3u8{q}", session.id),
    })))
}

async fn iptv_manifest(access: Access, State(app): Shared, Path(id): Path<i64>) -> Result<Response> {
    let ch = app.db.iptv_channel(access.viewer, id)?.ok_or_else(|| not_found("iptv channel"))?;
    let (final_url, body) = app
        .iptv
        .fetch_manifest(&ch.url, ch.user_agent.as_deref(), ch.referrer.as_deref())
        .await
        .map_err(|e| Error(StatusCode::BAD_GATEWAY, format!("{e:#}")))?;
    let rewritten = app.iptv.rewrite_hls_manifest(&body, &final_url, ch.id, &access.token);
    Ok((
        [
            (header::CONTENT_TYPE, "application/vnd.apple.mpegurl"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        rewritten,
    )
        .into_response())
}

#[derive(Deserialize)]
struct IptvProxyQuery {
    u: String,
    s: String,
    kind: Option<String>,
}

async fn iptv_proxy(
    access: Access,
    State(app): Shared,
    Path(id): Path<i64>,
    Query(query): Query<IptvProxyQuery>,
) -> Result<Response> {
    let ch = app.db.iptv_channel(access.viewer, id)?.ok_or_else(|| not_found("iptv channel"))?;
    iptv::validate_http_url(&query.u).map_err(|e| bad_request(&e.to_string()))?;
    if !app.iptv.verify_proxy_url(ch.id, &query.u, &query.s) {
        return Err(Error(StatusCode::FORBIDDEN, "invalid proxy signature".into()));
    }

    let res = app
        .iptv
        .build_request(&query.u, ch.user_agent.as_deref(), ch.referrer.as_deref())
        .send()
        .await
        .map_err(|e| Error(StatusCode::BAD_GATEWAY, format!("upstream request failed: {e}")))?;
    let status = res.status();
    if !status.is_success() {
        return Err(Error(StatusCode::BAD_GATEWAY, format!("upstream returned HTTP {status}")));
    }

    let upstream_ct = res
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let is_m3u8 = query.kind.as_deref() == Some("m3u8") || upstream_ct.to_ascii_lowercase().contains("mpegurl");

    if is_m3u8 {
        let final_url = res.url().clone();
        let bytes = iptv::read_capped_body(res, iptv::MAX_MANIFEST_BYTES)
            .await
            .map_err(|e| Error(StatusCode::BAD_GATEWAY, format!("{e:#}")))?;
        let text = String::from_utf8_lossy(&bytes);
        let rewritten = app.iptv.rewrite_hls_manifest(&text, &final_url, ch.id, &access.token);
        return Ok((
            [
                (header::CONTENT_TYPE, "application/vnd.apple.mpegurl"),
                (header::CACHE_CONTROL, "no-cache"),
            ],
            rewritten,
        )
            .into_response());
    }

    let content_type = clean_segment_content_type(&upstream_ct, &query.u);
    let content_length = res.content_length();
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type);
    if let Some(len) = content_length {
        builder = builder.header(header::CONTENT_LENGTH, len.to_string());
    }
    let body = Body::from_stream(res.bytes_stream());
    Ok(builder.body(body).map_err(anyhow::Error::from)?)
}

fn clean_segment_content_type(upstream: &str, url: &str) -> &'static str {
    let media_type = upstream.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    match media_type.as_str() {
        "video/mp2t" => "video/mp2t",
        "video/mp4" => "video/mp4",
        "audio/mp4" => "audio/mp4",
        "audio/aac" => "audio/aac",
        "audio/mpeg" => "audio/mpeg",
        "text/vtt" => "text/vtt; charset=utf-8",
        "application/octet-stream" => "application/octet-stream",
        _ => {
            let path = url.split(['?', '#']).next().unwrap_or(url).to_ascii_lowercase();
            if path.ends_with(".ts") {
                "video/mp2t"
            } else if path.ends_with(".m4s") || path.ends_with(".mp4") {
                "video/mp4"
            } else if path.ends_with(".aac") {
                "audio/aac"
            } else if path.ends_with(".vtt") {
                "text/vtt; charset=utf-8"
            } else {
                "application/octet-stream"
            }
        }
    }
}

async fn iptv_logo(access: Access, State(app): Shared, Path(id): Path<i64>) -> Result<Response> {
    let ch = app.db.iptv_channel(access.viewer, id)?.ok_or_else(|| not_found("iptv channel"))?;
    let logo_url = iptv::validate_http_url(&ch.logo).map_err(|_| not_found("logo"))?;
    let (bytes, content_type) = app
        .iptv
        .fetch_logo(&logo_url, ch.user_agent.as_deref(), ch.referrer.as_deref())
        .await
        .map_err(|e| Error(StatusCode::BAD_GATEWAY, format!("{e:#}")))?;
    Ok((
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        bytes,
    )
        .into_response())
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
            Self::with_proxy(None)
        }

        fn with_proxy(proxy_url: Option<&str>) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let mut config: Config = serde_json::from_value(json!({ "data_dir": dir.path().join("data") })).unwrap();
            config.iptv_proxy = proxy_url.map(str::to_string);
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
            let iptv = Arc::new(
                Iptv::new(
                    db.clone(),
                    config.iptv_proxy.as_deref(),
                    config.data_dir.join("cache").join("iptv-logos"),
                )
                .unwrap(),
            );
            let app = Arc::new(App { config, db, hls, covers, iptv, thumbs: Default::default(), scanning: Default::default(), keyframe_index: Default::default(), throttle: Default::default() });
            Server { app, _dir: dir }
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
        use crate::probe::{AudioStream, MediaInfo, VideoStream};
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
        s.app.hls.reap_idle(std::time::Duration::ZERO).await;
        let (status, _, body) = s.call_bytes("GET", &main(&on_tv), None, &[]).await;
        assert_eq!(status, StatusCode::OK);
        assert!(String::from_utf8(body).unwrap().contains("#EXT-X-ENDLIST"));
        assert_eq!(s.call_bytes("GET", &on_phone, None, &[]).await.0, StatusCode::OK, "and the phone's");

        // Another device can't make a session under this device's id.
        s.app.hls.reap_idle(std::time::Duration::ZERO).await;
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

    #[test]
    fn scrub_blanks_tokens_and_control_characters() {
        assert_eq!(scrub("GET /api/items/3/file?t=abc123&x=1 done", 1024), "GET /api/items/3/file?t=<redacted>&x=1 done");
        assert_eq!(scrub("https://h/f?x=1&token=Secret", 1024), "https://h/f?x=1&token=<redacted>");
        assert_eq!(scrub("Authorization: Bearer abc.def end", 1024), "Authorization: Bearer <redacted> end");
        assert_eq!(scrub("t=zzz", 1024), "t=<redacted>");
        assert_eq!(scrub("next=1 set=2 rate=0", 1024), "next=1 set=2 rate=0", "other keys survive");
        assert_eq!(scrub("a\nb\r\x1b[0mc", 1024), "ab[0mc");
        assert_eq!(scrub("héllo wörld", 4), "héll");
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
        let iptv = Arc::new(Iptv::new(db.clone(), None, config.data_dir.join("cache").join("iptv-logos")).unwrap());
        let app = Arc::new(App { config, db, hls, covers, iptv, thumbs: Default::default(), scanning: Default::default(), keyframe_index: Default::default(), throttle: Default::default() });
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
        let now = crate::iptv::now_unix();
        s.app
            .db
            .iptv_replace_channels(
                sid,
                &[
                    crate::db::IptvChannelInput {
                        tvg_id: "bbc1.uk".into(),
                        name: "BBC One".into(),
                        group_name: "UK".into(),
                        logo: "https://img/bbc1.png".into(),
                        url: "https://cdn.example.com/bbc1.m3u8".into(),
                        user_agent: None,
                        referrer: None,
                    },
                    crate::db::IptvChannelInput {
                        tvg_id: "sport1".into(),
                        name: "Sport Raw TS".into(),
                        group_name: "Sports".into(),
                        logo: "".into(),
                        url: "http://iptv.example.com/live/123.ts".into(),
                        user_agent: None,
                        referrer: None,
                    },
                    crate::db::IptvChannelInput {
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
                    crate::db::IptvEpgProgram {
                        channel_tvg_id: "bbc1.uk".into(),
                        start: now - 300,
                        stop: now + 300,
                        title: "Six O'Clock News".into(),
                        description: "Daily news".into(),
                    },
                    crate::db::IptvEpgProgram {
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
        let now = crate::iptv::now_unix();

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
                    crate::db::IptvChannelInput {
                        tvg_id: "c1".into(),
                        name: "CCTV-9".into(),
                        group_name: "Culture;Documentary".into(),
                        logo: "".into(),
                        url: "https://cdn.example.com/c1.m3u8".into(),
                        user_agent: None,
                        referrer: None,
                    },
                    crate::db::IptvChannelInput {
                        tvg_id: "c2".into(),
                        name: "CCTV-13".into(),
                        group_name: "Documentary;News".into(),
                        logo: "".into(),
                        url: "https://cdn.example.com/c2.m3u8".into(),
                        user_agent: None,
                        referrer: None,
                    },
                    crate::db::IptvChannelInput {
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
                    crate::db::IptvChannelInput {
                        tvg_id: "n1".into(),
                        name: "BBC News".into(),
                        group_name: "News;Documentary".into(),
                        logo: "".into(),
                        url: "https://cdn.example.com/n1.m3u8".into(),
                        user_agent: None,
                        referrer: None,
                    },
                    crate::db::IptvChannelInput {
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
                &[crate::db::IptvChannelInput {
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
        let now = crate::iptv::now_unix();

        let (_, src) = s
            .call("POST", "/api/iptv/sources", o, json!({"name": "Test", "url": "https://src.example.com/list.m3u"}))
            .await;
        let sid = src["id"].as_i64().unwrap();
        s.app
            .db
            .iptv_replace_channels(
                sid,
                &[
                    crate::db::IptvChannelInput {
                        tvg_id: "ch1".into(),
                        name: "HLS Channel".into(),
                        group_name: "News".into(),
                        logo: "https://logos.example.com/ch1.png".into(),
                        url: "https://cdn.example.com/live/ch1.m3u8".into(),
                        user_agent: None,
                        referrer: None,
                    },
                    crate::db::IptvChannelInput {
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
        let now = crate::iptv::now_unix();

        let (_, src) = s
            .call("POST", "/api/iptv/sources", o, json!({"name": "Mock", "url": format!("http://{addr}/list.m3u")}))
            .await;
        let sid = src["id"].as_i64().unwrap();
        s.app
            .db
            .iptv_replace_channels(
                sid,
                &[crate::db::IptvChannelInput {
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
}

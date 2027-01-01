use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::albums;
use crate::art;
use crate::auth::{self, Access, Owner};
use crate::config::Config;
use crate::covers::Covers;
use crate::db::{Db, Favorite, IptvChannelFilter, IptvGroup, IptvNext, IptvNow, IptvSource, IptvSourceSummary, Item, Recent, Sort};
use crate::files::FileServer;
use crate::iptv;
use crate::jobs::Jobs;
use crate::media::{HlsSession, MediaWorker};
use crate::playback::{self, Plan, VideoMode};
use crate::probe;
use crate::subs;

pub struct App {
    pub config: Config,
    pub db: Db,
    pub media: Arc<dyn MediaWorker>,
    pub files: Arc<dyn FileServer>,
    pub jobs: Arc<dyn Jobs>,
    pub covers: Arc<Covers>,
    /// Signs the upstream URLs rewritten IPTV manifests point at.
    pub signer: iptv::Signer,
    pub scanning: tokio::sync::Mutex<()>,
    /// Held while keyframes are read in the background; the items that failed, so a broken
    /// file isn't read whole again after every scan.
    pub keyframe_index: tokio::sync::Mutex<std::collections::HashSet<i64>>,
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
pub const DIAG_MAX_BODY: usize = 64 * 1024;
pub const DIAG_MAX_EVENTS: usize = 200;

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
    let mut out = json!({
        "name": "dimsum",
        "version": env!("CARGO_PKG_VERSION"),
        "encoder": app.media.encoder(),
        // No owner yet: the first app to connect creates one.
        "setup": !app.db.has_owner()?,
    });
    // Apps switch once their token works there; until then they stay here.
    if let Some(url) = &app.config.moved_to {
        out["moved_to"] = json!(url);
    }
    Ok(Json(out))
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
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    if !app.db.login_attempt(v.id, now)? {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "too many wrong tries; wait a minute".into()));
    }
    let ok = match &v.secret {
        None => true,
        Some(hash) => body.secret.as_deref().is_some_and(|s| auth::check_secret(s, hash)),
    };
    if ok {
        app.db.login_succeeded(v.id)?;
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
        match crate::scan::scan(&app.db, &*app.media, lib).await {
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
    app.jobs.clone().spawn(Box::pin(async move {
        reprobe_videos(&app).await;
        index_keyframes(&app).await;
    }));
}

/// Probes videos catalogued before probing read what it reads now (audio profiles, for
/// "DTS-HD MA 7.1"). Unlike a rescan of a changed file, it keeps their cached keyframes.
async fn reprobe_videos(app: &App) {
    let Ok(_one) = app.keyframe_index.try_lock() else { return };
    let mut n = 0;
    for lib in &app.config.libraries {
        let Ok(items) = app.db.items(0, &lib.name) else { continue };
        for it in items.iter().filter(|it| it.info.video.is_some() && it.info.probe_version < probe::PROBE_VERSION) {
            match app.media.probe(std::path::Path::new(&it.path)).await {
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
            && app.jobs.fetch_cover(first)
        {
            queued += 1;
        }
    }
    if queued > 0 {
        tracing::info!(albums = queued, "queued missing album covers for background lookup");
    }
}

async fn scan(_: Owner, State(app): Shared) -> StatusCode {
    app.jobs.rescan();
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
            let session = app.media.hls_session(&it, plan, keyframes.as_ref(), &device(&access)).await?;
            json!({ "mode": "hls", "url": format!("/api/hls/{}/master.m3u8{q}", session.id()) })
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
async fn reopen_session(app: &App, access: &Access, it: &Item, id: &str) -> Result<Arc<dyn HlsSession>> {
    let device = device(access);
    let tracks: Vec<Option<u32>> = std::iter::once(None).chain(it.info.audio.iter().map(|a| Some(a.index))).collect();
    let asks: Vec<(Option<u32>, Option<&str>)> =
        tracks.iter().flat_map(|&audio| playback::AUDIO_CAPS.iter().map(move |&caps| (audio, caps))).collect();
    for (audio, caps) in asks {
        let req = playback::Request { mode: Some("hls".into()), audio, audio_caps: caps.map(String::from), ..Default::default() };
        let Plan::Hls(plan) = playback::plan(&it.info, &req) else { continue };
        if playback::session_id(it.id, &plan, &device) != id {
            continue;
        }
        let keyframes = match plan.video {
            Some(VideoMode::Copy { .. }) => Some(keyframes(app, it).await?),
            _ => None,
        };
        tracing::info!(session = %id, "reopening session");
        return Ok(app.media.hls_session(it, plan, keyframes.as_ref(), &device).await?);
    }
    Err(not_found("session"))
}

async fn keyframes(app: &App, it: &Item) -> Result<probe::Keyframes> {
    if let Some(mut k) = app.db.keyframes(it.id)? {
        if k.delay.is_none() {
            // Cached before the delay was kept: the first packets tell it.
            k.delay = Some(app.media.video_delay(std::path::Path::new(&it.path)).await.unwrap_or(0.0));
            app.db.set_keyframes(it.id, &k)?;
        }
        return Ok(k);
    }
    // Reading a big file can outlast the client's request: finish and keep it anyway,
    // so asking again plays.
    let (media, id, path, start) = (app.media.clone(), it.id, it.path.clone(), it.info.start_time);
    let db = app.db.clone();
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.jobs.spawn(Box::pin(async move {
        let read = async {
            let started = std::time::Instant::now();
            let mut k = media.keyframes(std::path::Path::new(&path)).await?;
            k.times.iter_mut().for_each(|t| *t -= start);
            tracing::info!(id, count = k.times.len(), secs = started.elapsed().as_secs_f32(), "read keyframes");
            db.set_keyframes(id, &k)?;
            anyhow::Ok(k)
        };
        let _ = tx.send(read.await);
    }));
    Ok(rx.await.map_err(anyhow::Error::from)??)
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
    Ok(Json(app.db.continue_watching(access.viewer, 20, &|it| access.sees(it))?))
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
    Ok(Json(app.db.search(access.viewer, q, 100, &|it| access.sees(it))?))
}

async fn subtitles(access: Access, State(app): Shared, Path(id): Path<i64>) -> Result<Json<Vec<subs::Subtitle>>> {
    let it = load(&app, &access, id)?;
    if it.info.video.is_none() {
        return Ok(Json(Vec::new()));
    }
    Ok(Json(app.media.subtitles(std::path::Path::new(&it.path)).await?))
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
        app.media.subtitle_vtt(video, sub, &dest).await?;
        std::fs::read(dest)?
    } else {
        // Files beside the video can change or shift position, so never cached.
        let tmp = tempfile_in(&cache_dir(&app, "subtitles")?)?;
        app.media.subtitle_vtt(video, sub, &tmp).await?;
        let body = std::fs::read(&tmp)?;
        let _ = std::fs::remove_file(&tmp);
        body
    };
    Ok(([(header::CONTENT_TYPE, "text/vtt; charset=utf-8")], body).into_response())
}

async fn serve(app: &App, path: PathBuf, req: Request) -> Result<Response> {
    let fixed = content_type(&path);
    let mut res = app.files.serve_file(&path, req).await?;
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
    serve(&app, PathBuf::from(load(&app, &access, id)?.path), req).await
}

async fn audio(access: Access, State(app): Shared, Path(id): Path<i64>, req: Request) -> Result<Response> {
    let it = load(&app, &access, id)?;
    let dest = cache_dir(&app, "audio")?.join(format!("{id}-{}.m4a", it.mtime));
    app.media.audio_aac(std::path::Path::new(&it.path), &dest).await?;
    serve(&app, dest, req).await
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
                app.media.thumbnail(&it, &dest).await.map_err(|_| not_found("image"))?;
                dest
            } else if app.config.fetch_covers && it.kind == "track" {
                if let Some(cached) = app.covers.cached(&it) {
                    cached
                } else {
                    // Non-blocking: queue for background fetch and return 404 right away.
                    app.jobs.fetch_cover(&it);
                    return Err(not_found("image"));
                }
            } else {
                return Err(not_found("image"));
            }
        }
    };
    serve(&app, path, req).await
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

fn instance_nonce() -> u64 {
    static NONCE: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *NONCE.get_or_init(|| {
        let mut buf = [0u8; 8];
        let _ = getrandom::fill(&mut buf);
        u64::from_le_bytes(buf)
    })
}

fn tempfile_in(dir: &std::path::Path) -> Result<PathBuf> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    Ok(dir.join(format!("tmp-{:x}-{n}.vtt", instance_nonce())))
}

fn cache_dir(app: &App, name: &str) -> Result<PathBuf> {
    let dir = app.config.data_dir.join("cache").join(name);
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

async fn hls_file(access: Access, State(app): Shared, Path((session, name)): Path<(String, String)>, req: Request) -> Result<Response> {
    if session.starts_with("live-") {
        let s = app.media.live_get(&session).await.ok_or_else(|| not_found("session"))?;
        let q = access.query();
        if name == "index.m3u8" {
            let body = s.playlist(&q).await?;
            return Ok((
                [
                    (header::CONTENT_TYPE, "application/vnd.apple.mpegurl"),
                    (header::CACHE_CONTROL, "no-cache"),
                ],
                body,
            )
                .into_response());
        }
        let seg = s.segment(&name).await.ok_or_else(|| not_found("segment"))?;
        let mut res = app.files.serve_file(&seg, req).await?;
        res.headers_mut().insert(header::CONTENT_TYPE, header::HeaderValue::from_static("video/mp2t"));
        return Ok(res);
    }

    // Session ids start with the item id; sessions are shared, so check this viewer's access.
    let item_id: i64 = session.split('-').next().and_then(|n| n.parse().ok()).ok_or_else(|| not_found("session"))?;
    let it = load(&app, &access, item_id)?;
    let s = match app.media.hls_get(&session).await {
        Some(s) => s,
        None => reopen_session(&app, &access, &it, &session).await?,
    };
    let playlist = |body: String| ([(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")], body).into_response();
    let q = access.query();
    match name.as_str() {
        "master.m3u8" => Ok(playlist(s.master_playlist(&q).await?)),
        "main.m3u8" => Ok(playlist(s.media_playlist(&q).await?)),
        "init.mp4" => serve(&app, s.file(None).await?, req).await,
        other => {
            let n: usize = other.strip_suffix(".m4s").and_then(|n| n.parse().ok()).ok_or_else(|| not_found("file"))?;
            if n >= s.segments() {
                return Err(not_found("segment"));
            }
            serve(&app, s.file(Some(n)).await?, req).await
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
    app.jobs.refresh_iptv_source(source.id);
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
        app.jobs.refresh_iptv_source(id);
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
    app.jobs.refresh_iptv_source(id);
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
    let keys: Vec<(i64, String)> = channels.iter().map(|ch| (ch.source_id, ch.tvg_id.clone())).collect();
    let epg = app.db.iptv_epg_now_next(iptv::now_unix(), &keys)?;
    let proxy_enabled = app.media.iptv_has_proxy();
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
    if app.media.iptv_has_proxy() {
        if iptv::is_hls_url(&ch.url) {
            return Ok(Json(json!({
                "mode": "hls",
                "url": format!("/api/iptv/channels/{}/manifest.m3u8{q}", ch.id),
            })));
        }
        let session = app.media.live_session(
            ch.id,
            &ch.url,
            ch.user_agent.as_deref(),
            ch.referrer.as_deref(),
            true,
        ).await?;
        return Ok(Json(json!({
            "mode": "hls",
            "url": format!("/api/hls/{}/index.m3u8{q}", session.id()),
        })));
    }
    if iptv::is_direct_hls(&ch.url, ch.user_agent.as_deref(), ch.referrer.as_deref()) {
        return Ok(Json(json!({ "mode": "direct", "url": ch.url })));
    }
    let session = app.media.live_session(ch.id, &ch.url, ch.user_agent.as_deref(), ch.referrer.as_deref(), false).await?;
    Ok(Json(json!({
        "mode": "hls",
        "url": format!("/api/hls/{}/index.m3u8{q}", session.id()),
    })))
}

async fn iptv_manifest(access: Access, State(app): Shared, Path(id): Path<i64>) -> Result<Response> {
    let ch = app.db.iptv_channel(access.viewer, id)?.ok_or_else(|| not_found("iptv channel"))?;
    let (final_url, body) = app
        .media
        .iptv_manifest(&ch.url, ch.user_agent.as_deref(), ch.referrer.as_deref())
        .await
        .map_err(|e| Error(StatusCode::BAD_GATEWAY, format!("{e:#}")))?;
    let rewritten = app.signer.rewrite_hls_manifest(&body, &final_url, ch.id, &access.token);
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
    if !app.signer.verify_proxy_url(ch.id, &query.u, &query.s) {
        return Err(Error(StatusCode::FORBIDDEN, "invalid proxy signature".into()));
    }

    let res = app
        .media
        .iptv_get(&query.u, ch.user_agent.as_deref(), ch.referrer.as_deref())
        .await
        .map_err(|e| Error(StatusCode::BAD_GATEWAY, format!("upstream request failed: {e}")))?;
    let status = res.status;
    if !status.is_success() {
        return Err(Error(StatusCode::BAD_GATEWAY, format!("upstream returned HTTP {status}")));
    }

    let upstream_ct = res.content_type.clone();
    let is_m3u8 = query.kind.as_deref() == Some("m3u8") || upstream_ct.to_ascii_lowercase().contains("mpegurl");

    if is_m3u8 {
        let final_url = res.url.clone();
        let bytes = iptv::read_capped_body(res, iptv::MAX_MANIFEST_BYTES)
            .await
            .map_err(|e| Error(StatusCode::BAD_GATEWAY, format!("{e:#}")))?;
        let text = String::from_utf8_lossy(&bytes);
        let rewritten = app.signer.rewrite_hls_manifest(&text, &final_url, ch.id, &access.token);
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
    let content_length = res.content_length;
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type);
    if let Some(len) = content_length {
        builder = builder.header(header::CONTENT_LENGTH, len.to_string());
    }
    let body = res.body;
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
        .media
        .iptv_logo(&logo_url, ch.user_agent.as_deref(), ch.referrer.as_deref())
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

    #[test]
    fn m4a_is_served_as_audio_mp4() {
        assert_eq!(content_type(std::path::Path::new("/m/Song.M4A")), Some("audio/mp4"));
        assert_eq!(content_type(std::path::Path::new("/m/Song.flac")), None);
    }
}

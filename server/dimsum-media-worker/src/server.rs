//! HTTP server exposing `Local` (`MediaWorker`) and job triggers over a simple JSON +
//! raw streaming protocol.

use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use dimsum_core::db::Item;
use dimsum_core::media::MediaWorker;
use dimsum_core::playback::HlsPlan;
use serde::Deserialize;
use tower::ServiceExt;
use tower_http::services::ServeFile;

use crate::wire::*;

pub const HEADER_UPSTREAM_STATUS: &str = "x-upstream-status";
pub const HEADER_UPSTREAM_URL: &str = "x-upstream-url";

/// Pluggable callbacks for `/jobs/*` endpoints (wired to Postgres in Step 4, or local
/// callbacks in tests).
pub trait JobHooks: Send + Sync {
    fn rescan(&self, full: bool) {
        tracing::info!(full, "job hook: rescan (no-op)");
    }
    fn iptv_refresh(&self, source_id: Option<i64>) {
        tracing::info!(?source_id, "job hook: iptv-refresh (no-op)");
    }
    fn fetch_cover(&self, item: &Item) {
        tracing::info!(item_id = item.id, title = %item.title, "job hook: fetch-cover (no-op)");
    }
}

pub struct NoopJobHooks;
impl JobHooks for NoopJobHooks {}

pub struct WorkerState {
    pub worker: Arc<dyn MediaWorker>,
    pub auth_token: Option<String>,
    pub jobs: Arc<dyn JobHooks>,
}

impl WorkerState {
    pub fn new(worker: Arc<dyn MediaWorker>, auth_token: Option<String>) -> Self {
        Self {
            worker,
            auth_token: auth_token.filter(|s| !s.is_empty()),
            jobs: Arc::new(NoopJobHooks),
        }
    }

    pub fn with_jobs(mut self, jobs: Arc<dyn JobHooks>) -> Self {
        self.jobs = jobs;
        self
    }
}

pub fn router(state: Arc<WorkerState>) -> Router {
    let protected = Router::new()
        .route("/info", get(info))
        .route("/v1/probe", post(probe))
        .route("/v1/keyframes", post(keyframes))
        .route("/v1/video-delay", post(video_delay))
        .route("/v1/subtitles", post(subtitles))
        .route("/v1/subtitle-vtt", post(subtitle_vtt))
        .route("/v1/thumbnail", post(thumbnail))
        .route("/v1/audio-aac", post(audio_aac))
        .route("/v1/hls/sessions", post(hls_session))
        .route("/v1/hls/sessions/{id}", get(hls_get))
        .route("/v1/hls/sessions/{id}/master.m3u8", get(hls_master_playlist))
        .route("/v1/hls/sessions/{id}/main.m3u8", get(hls_media_playlist))
        .route("/v1/hls/sessions/{id}/file", post(hls_file))
        .route("/v1/hls/sessions/{id}/bytes/{name}", get(hls_bytes))
        .route("/v1/live/sessions", post(live_session))
        .route("/v1/live/sessions/{id}", get(live_get))
        .route("/v1/live/sessions/{id}/index.m3u8", get(live_playlist))
        .route("/v1/live/sessions/{id}/segment/{name}", get(live_segment))
        .route("/v1/live/sessions/{id}/bytes/{name}", get(live_bytes))
        .route("/v1/iptv/get", post(iptv_get))
        .route("/v1/iptv/manifest", post(iptv_manifest))
        .route("/v1/iptv/logo", post(iptv_logo))
        .route("/jobs/rescan", post(job_rescan))
        .route("/jobs/iptv-refresh", post(job_iptv_refresh))
        .route("/jobs/fetch-cover", post(job_fetch_cover))
        .route_layer(middleware::from_fn_with_state(state.clone(), require_auth));

    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .merge(protected)
        .with_state(state)
}

async fn require_auth(State(state): State<Arc<WorkerState>>, req: Request, next: Next) -> Response {
    let Some(expected) = state.auth_token.as_deref() else {
        return next.run(req).await;
    };
    let provided = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "));
    match provided {
        Some(tok) if constant_time_eq(tok.as_bytes(), expected.as_bytes()) => next.run(req).await,
        _ => (StatusCode::UNAUTHORIZED, Json(ErrorResponse { error: "unauthorized".into() })).into_response(),
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

struct ApiError(StatusCode, String);

impl ApiError {
    fn not_found(msg: impl Into<String>) -> Self {
        Self(StatusCode::NOT_FOUND, msg.into())
    }

    fn bad_request(msg: impl Into<String>) -> Self {
        Self(StatusCode::BAD_REQUEST, msg.into())
    }

    fn bad_gateway(err: anyhow::Error) -> Self {
        Self(StatusCode::BAD_GATEWAY, format!("{err:#}"))
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(err: anyhow::Error) -> Self {
        Self(StatusCode::INTERNAL_SERVER_ERROR, format!("{err:#}"))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(ErrorResponse { error: self.1 })).into_response()
    }
}

type ApiResult<T> = std::result::Result<T, ApiError>;

async fn info(State(state): State<Arc<WorkerState>>) -> Json<InfoResponse> {
    Json(InfoResponse {
        encoder: state.worker.encoder().to_string(),
        iptv_has_proxy: state.worker.iptv_has_proxy(),
    })
}

async fn probe(State(state): State<Arc<WorkerState>>, Json(req): Json<PathRequest>) -> ApiResult<Json<dimsum_core::probe::MediaInfo>> {
    Ok(Json(state.worker.probe(&req.path).await?))
}

async fn keyframes(State(state): State<Arc<WorkerState>>, Json(req): Json<PathRequest>) -> ApiResult<Json<dimsum_core::probe::Keyframes>> {
    Ok(Json(state.worker.keyframes(&req.path).await?))
}

async fn video_delay(State(state): State<Arc<WorkerState>>, Json(req): Json<PathRequest>) -> ApiResult<Json<VideoDelayResponse>> {
    let delay = state.worker.video_delay(&req.path).await?;
    Ok(Json(VideoDelayResponse { delay }))
}

async fn subtitles(State(state): State<Arc<WorkerState>>, Json(req): Json<SubtitlesRequest>) -> ApiResult<Json<Vec<dimsum_core::subs::Subtitle>>> {
    Ok(Json(state.worker.subtitles(&req.video).await?))
}

async fn subtitle_vtt(State(state): State<Arc<WorkerState>>, Json(req): Json<SubtitleVttRequest>) -> ApiResult<StatusCode> {
    state.worker.subtitle_vtt(&req.video, &req.id, &req.dest).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn thumbnail(State(state): State<Arc<WorkerState>>, Json(req): Json<ThumbnailRequest>) -> ApiResult<StatusCode> {
    let item: Item = req.item.into();
    state.worker.thumbnail(&item, &req.dest).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn audio_aac(State(state): State<Arc<WorkerState>>, Json(req): Json<AudioAacRequest>) -> ApiResult<StatusCode> {
    state.worker.audio_aac(&req.src, &req.dest).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn hls_session(State(state): State<Arc<WorkerState>>, Json(req): Json<HlsSessionRequest>) -> ApiResult<Json<HlsSessionResponse>> {
    let item: Item = req.item.into();
    let plan: HlsPlan = req.plan.try_into().map_err(|e: anyhow::Error| ApiError::bad_request(format!("{e:#}")))?;
    let s = state
        .worker
        .hls_session(&item, plan, req.keyframes.as_ref(), &req.device)
        .await?;
    Ok(Json(HlsSessionResponse {
        id: s.id().to_string(),
        segments: s.segments(),
    }))
}

async fn hls_get(State(state): State<Arc<WorkerState>>, Path(id): Path<String>) -> ApiResult<Json<HlsSessionResponse>> {
    let s = state.worker.hls_get(&id).await.ok_or_else(|| ApiError::not_found("hls session not found"))?;
    Ok(Json(HlsSessionResponse {
        id: s.id().to_string(),
        segments: s.segments(),
    }))
}

#[derive(Deserialize)]
struct PlaylistQuery {
    #[serde(default)]
    q: String,
}

async fn hls_master_playlist(
    State(state): State<Arc<WorkerState>>,
    Path(id): Path<String>,
    Query(pq): Query<PlaylistQuery>,
) -> ApiResult<Response> {
    let s = state.worker.hls_get(&id).await.ok_or_else(|| ApiError::not_found("hls session not found"))?;
    let body = s.master_playlist(&pq.q).await?;
    Ok(([(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")], body).into_response())
}

async fn hls_media_playlist(
    State(state): State<Arc<WorkerState>>,
    Path(id): Path<String>,
    Query(pq): Query<PlaylistQuery>,
) -> ApiResult<Response> {
    let s = state.worker.hls_get(&id).await.ok_or_else(|| ApiError::not_found("hls session not found"))?;
    let body = s.media_playlist(&pq.q).await?;
    Ok(([(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")], body).into_response())
}

async fn hls_file(
    State(state): State<Arc<WorkerState>>,
    Path(id): Path<String>,
    Json(req): Json<HlsFileRequest>,
) -> ApiResult<Json<PathResponse>> {
    let s = state.worker.hls_get(&id).await.ok_or_else(|| ApiError::not_found("hls session not found"))?;
    let path = s.file(req.segment).await?;
    Ok(Json(PathResponse { path }))
}

async fn hls_bytes(
    State(state): State<Arc<WorkerState>>,
    Path((id, name)): Path<(String, String)>,
    req: Request,
) -> ApiResult<Response> {
    let s = state.worker.hls_get(&id).await.ok_or_else(|| ApiError::not_found("hls session not found"))?;
    let seg = if name == "init.mp4" {
        None
    } else {
        let n: usize = name
            .strip_suffix(".m4s")
            .and_then(|n| n.parse().ok())
            .ok_or_else(|| ApiError::bad_request("invalid segment name"))?;
        if n >= s.segments() {
            return Err(ApiError::not_found("segment out of range"));
        }
        Some(n)
    };
    let path = s.file(seg).await?;
    let res = ServeFile::new(path)
        .oneshot(req)
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map(Body::new);
    Ok(res)
}

async fn live_session(State(state): State<Arc<WorkerState>>, Json(req): Json<LiveSessionRequest>) -> ApiResult<Json<LiveSessionResponse>> {
    let s = state
        .worker
        .live_session(
            req.channel_id,
            &req.url,
            req.user_agent.as_deref(),
            req.referrer.as_deref(),
            req.piped,
        )
        .await?;
    Ok(Json(LiveSessionResponse { id: s.id().to_string() }))
}

async fn live_get(State(state): State<Arc<WorkerState>>, Path(id): Path<String>) -> ApiResult<Json<LiveSessionResponse>> {
    let s = state.worker.live_get(&id).await.ok_or_else(|| ApiError::not_found("live session not found"))?;
    Ok(Json(LiveSessionResponse { id: s.id().to_string() }))
}

async fn live_playlist(
    State(state): State<Arc<WorkerState>>,
    Path(id): Path<String>,
    Query(pq): Query<PlaylistQuery>,
) -> ApiResult<Response> {
    let s = state.worker.live_get(&id).await.ok_or_else(|| ApiError::not_found("live session not found"))?;
    let body = s.playlist(&pq.q).await?;
    Ok(([(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")], body).into_response())
}

async fn live_segment(
    State(state): State<Arc<WorkerState>>,
    Path((id, name)): Path<(String, String)>,
) -> ApiResult<Json<PathResponse>> {
    let s = state.worker.live_get(&id).await.ok_or_else(|| ApiError::not_found("live session not found"))?;
    let path = s.segment(&name).await.ok_or_else(|| ApiError::not_found("segment not found"))?;
    Ok(Json(PathResponse { path }))
}

async fn live_bytes(
    State(state): State<Arc<WorkerState>>,
    Path((id, name)): Path<(String, String)>,
    req: Request,
) -> ApiResult<Response> {
    let s = state.worker.live_get(&id).await.ok_or_else(|| ApiError::not_found("live session not found"))?;
    let path = s.segment(&name).await.ok_or_else(|| ApiError::not_found("segment not found"))?;
    let mut res = ServeFile::new(path)
        .oneshot(req)
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map(Body::new);
    res.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("video/mp2t"));
    Ok(res)
}

async fn iptv_get(State(state): State<Arc<WorkerState>>, Json(req): Json<IptvRequest>) -> ApiResult<Response> {
    let up = state
        .worker
        .iptv_get(&req.url, req.user_agent.as_deref(), req.referrer.as_deref())
        .await
        .map_err(ApiError::bad_gateway)?;

    let mut headers = HeaderMap::new();
    headers.insert(
        HeaderName::from_static(HEADER_UPSTREAM_STATUS),
        HeaderValue::from_str(&up.status.as_u16().to_string()).unwrap(),
    );
    if let Ok(val) = HeaderValue::from_str(up.url.as_str()) {
        headers.insert(HeaderName::from_static(HEADER_UPSTREAM_URL), val);
    }
    if !up.content_type.is_empty()
        && let Ok(val) = HeaderValue::from_str(&up.content_type)
    {
        headers.insert(header::CONTENT_TYPE, val);
    }
    if let Some(len) = up.content_length
        && let Ok(val) = HeaderValue::from_str(&len.to_string())
    {
        headers.insert(header::CONTENT_LENGTH, val);
    }
    Ok((StatusCode::OK, headers, up.body).into_response())
}

async fn iptv_manifest(State(state): State<Arc<WorkerState>>, Json(req): Json<IptvRequest>) -> ApiResult<Json<IptvManifestResponse>> {
    let (url, body) = state
        .worker
        .iptv_manifest(&req.url, req.user_agent.as_deref(), req.referrer.as_deref())
        .await
        .map_err(ApiError::bad_gateway)?;
    Ok(Json(IptvManifestResponse {
        url: url.to_string(),
        body,
    }))
}

async fn iptv_logo(State(state): State<Arc<WorkerState>>, Json(req): Json<IptvRequest>) -> ApiResult<Response> {
    let (bytes, ct) = state
        .worker
        .iptv_logo(&req.url, req.user_agent.as_deref(), req.referrer.as_deref())
        .await
        .map_err(ApiError::bad_gateway)?;
    Ok(([(header::CONTENT_TYPE, ct)], bytes).into_response())
}

async fn job_rescan(
    State(state): State<Arc<WorkerState>>,
    body: Option<Json<RescanJobRequest>>,
) -> (StatusCode, Json<JobAcceptedResponse>) {
    let full = body.map(|b| b.0.full).unwrap_or(true);
    state.jobs.rescan(full);
    (StatusCode::ACCEPTED, Json(JobAcceptedResponse { accepted: true }))
}

async fn job_iptv_refresh(
    State(state): State<Arc<WorkerState>>,
    body: Option<Json<IptvRefreshJobRequest>>,
) -> (StatusCode, Json<JobAcceptedResponse>) {
    let source_id = body.and_then(|b| b.0.source_id);
    state.jobs.iptv_refresh(source_id);
    (StatusCode::ACCEPTED, Json(JobAcceptedResponse { accepted: true }))
}

async fn job_fetch_cover(
    State(state): State<Arc<WorkerState>>,
    Json(req): Json<FetchCoverJobRequest>,
) -> (StatusCode, Json<JobAcceptedResponse>) {
    let item: Item = req.item.into();
    state.jobs.fetch_cover(&item);
    (StatusCode::ACCEPTED, Json(JobAcceptedResponse { accepted: true }))
}

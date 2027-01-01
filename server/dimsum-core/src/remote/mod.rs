//! [`MediaWorker`] over HTTP to `dimsum-media-worker`, independent of the HTTP client:
//! reqwest natively, `wasi:http` under wisp. Both implement [`Transport`].

pub mod wire;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{HeaderMap, Method, StatusCode, header};
use http_body_util::BodyExt;
use serde::Serialize;
use serde::de::DeserializeOwned;
use url::Url;

use crate::db::Item;
use crate::iptv::detect_image_content_type;
use crate::media::{HlsSession, LiveSession, MediaWorker, Upstream};
use crate::playback::HlsPlan;
use crate::probe::{Keyframes, MediaInfo};
use crate::subs::Subtitle;
use wire::*;

/// A worker response, its body not read yet.
pub struct Reply {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Body,
}

impl Reply {
    pub async fn bytes(self) -> Result<Vec<u8>> {
        Ok(self.body.collect().await.context("reading worker response")?.to_bytes().to_vec())
    }

    async fn json<T: DeserializeOwned>(self, path: &str) -> Result<T> {
        let bytes = self.bytes().await?;
        serde_json::from_slice(&bytes).with_context(|| format!("decoding JSON from {path}"))
    }

    async fn text(self) -> Result<String> {
        Ok(String::from_utf8_lossy(&self.bytes().await?).into_owned())
    }

    /// Fails on a non-2xx status, with the worker's error message.
    async fn ok(self, path: &str) -> Result<Self> {
        if self.status.is_success() {
            return Ok(self);
        }
        let status = self.status;
        let body = self.text().await.unwrap_or_default();
        if let Ok(err) = serde_json::from_str::<ErrorResponse>(&body) {
            bail!("worker {path} returned {status}: {}", err.error);
        }
        bail!("worker {path} returned {status}: {}", body.trim());
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
}

/// Sends one request to the worker. Knows the base URL and the bearer token.
#[async_trait]
pub trait Transport: Send + Sync {
    /// `path_and_query` starts with `/`. A `json` body is sent as `application/json`.
    /// The response body streams.
    async fn send(&self, method: Method, path_and_query: &str, json: Option<Vec<u8>>) -> Result<Reply>;
}

#[derive(Clone)]
struct Client(Arc<dyn Transport>);

impl Client {
    async fn get(&self, path: &str) -> Result<Reply> {
        self.0.send(Method::GET, path, None).await.with_context(|| format!("GET {path}"))
    }

    async fn post_raw<B: Serialize>(&self, path: &str, body: &B) -> Result<Reply> {
        let json = serde_json::to_vec(body)?;
        self.0.send(Method::POST, path, Some(json)).await.with_context(|| format!("POST {path}"))
    }

    async fn post_json<B: Serialize, R: DeserializeOwned>(&self, path: &str, body: &B) -> Result<R> {
        self.post_raw(path, body).await?.ok(path).await?.json(path).await
    }

    async fn post_unit<B: Serialize>(&self, path: &str, body: &B) -> Result<()> {
        self.post_raw(path, body).await?.ok(path).await?;
        Ok(())
    }

    /// GET `path?q=<query>` as text.
    async fn text_with_query(&self, path: &str, query: &str) -> Result<String> {
        let q: String = url::form_urlencoded::Serializer::new(String::new()).append_pair("q", query).finish();
        self.get(&format!("{path}?{q}")).await?.ok(path).await?.text().await
    }
}

/// HTTP `MediaWorker` client talking to `dimsum-media-worker`.
pub struct RemoteMediaWorker {
    client: Client,
    encoder: String,
    iptv_has_proxy: bool,
}

impl RemoteMediaWorker {
    /// Fetches `/info` from a running worker.
    pub async fn connect(transport: Arc<dyn Transport>) -> Result<Self> {
        let client = Client(transport);
        let info: InfoResponse = client.get("/info").await?.ok("/info").await?.json("/info").await?;
        Ok(Self { client, encoder: info.encoder, iptv_has_proxy: info.iptv_has_proxy })
    }

    /// Without the `/info` round trip.
    pub fn new(transport: Arc<dyn Transport>, encoder: impl Into<String>, iptv_has_proxy: bool) -> Self {
        Self { client: Client(transport), encoder: encoder.into(), iptv_has_proxy }
    }

    pub async fn trigger_rescan(&self, full: bool) -> Result<()> {
        let _: JobAcceptedResponse = self.client.post_json("/jobs/rescan", &RescanJobRequest { full }).await?;
        Ok(())
    }

    pub async fn trigger_iptv_refresh(&self, source_id: Option<i64>) -> Result<()> {
        let _: JobAcceptedResponse = self.client.post_json("/jobs/iptv-refresh", &IptvRefreshJobRequest { source_id }).await?;
        Ok(())
    }

    pub async fn trigger_fetch_cover(&self, item: &Item) -> Result<()> {
        let _: JobAcceptedResponse = self.client.post_json("/jobs/fetch-cover", &FetchCoverJobRequest { item: item.into() }).await?;
        Ok(())
    }
}

fn iptv_request(url: &str, user_agent: Option<&str>, referrer: Option<&str>) -> IptvRequest {
    IptvRequest { url: url.to_string(), user_agent: user_agent.map(str::to_string), referrer: referrer.map(str::to_string) }
}

#[async_trait]
impl MediaWorker for RemoteMediaWorker {
    fn encoder(&self) -> &str {
        &self.encoder
    }

    async fn probe(&self, path: &Path) -> Result<MediaInfo> {
        self.client.post_json("/v1/probe", &PathRequest { path: path.to_path_buf() }).await
    }

    async fn keyframes(&self, path: &Path) -> Result<Keyframes> {
        self.client.post_json("/v1/keyframes", &PathRequest { path: path.to_path_buf() }).await
    }

    async fn video_delay(&self, path: &Path) -> Result<f64> {
        let res: VideoDelayResponse = self.client.post_json("/v1/video-delay", &PathRequest { path: path.to_path_buf() }).await?;
        Ok(res.delay)
    }

    async fn subtitles(&self, video: &Path) -> Result<Vec<Subtitle>> {
        self.client.post_json("/v1/subtitles", &SubtitlesRequest { video: video.to_path_buf() }).await
    }

    async fn subtitle_vtt(&self, video: &Path, id: &str, dest: &Path) -> Result<()> {
        let req = SubtitleVttRequest { video: video.to_path_buf(), id: id.to_string(), dest: dest.to_path_buf() };
        self.client.post_unit("/v1/subtitle-vtt", &req).await
    }

    async fn thumbnail(&self, item: &Item, dest: &Path) -> Result<()> {
        self.client.post_unit("/v1/thumbnail", &ThumbnailRequest { item: item.into(), dest: dest.to_path_buf() }).await
    }

    async fn audio_aac(&self, src: &Path, dest: &Path) -> Result<()> {
        self.client.post_unit("/v1/audio-aac", &AudioAacRequest { src: src.to_path_buf(), dest: dest.to_path_buf() }).await
    }

    async fn hls_session(&self, item: &Item, plan: HlsPlan, keyframes: Option<&Keyframes>, device: &str) -> Result<Arc<dyn HlsSession>> {
        let req = HlsSessionRequest { item: item.into(), plan: (&plan).into(), keyframes: keyframes.cloned(), device: device.to_string() };
        let res: HlsSessionResponse = self.client.post_json("/v1/hls/sessions", &req).await?;
        Ok(Arc::new(RemoteHlsSession { client: self.client.clone(), id: res.id, segments: res.segments }))
    }

    async fn hls_get(&self, id: &str) -> Option<Arc<dyn HlsSession>> {
        let path = format!("/v1/hls/sessions/{id}");
        let res = self.client.get(&path).await.ok()?;
        if !res.status.is_success() {
            return None;
        }
        let info: HlsSessionResponse = res.json(&path).await.ok()?;
        Some(Arc::new(RemoteHlsSession { client: self.client.clone(), id: info.id, segments: info.segments }))
    }

    async fn live_session(&self, channel_id: i64, url: &str, user_agent: Option<&str>, referrer: Option<&str>, piped: bool) -> Result<Arc<dyn LiveSession>> {
        let req = LiveSessionRequest {
            channel_id,
            url: url.to_string(),
            user_agent: user_agent.map(str::to_string),
            referrer: referrer.map(str::to_string),
            piped,
        };
        let res: LiveSessionResponse = self.client.post_json("/v1/live/sessions", &req).await?;
        Ok(Arc::new(RemoteLiveSession { client: self.client.clone(), id: res.id }))
    }

    async fn live_get(&self, id: &str) -> Option<Arc<dyn LiveSession>> {
        let path = format!("/v1/live/sessions/{id}");
        let res = self.client.get(&path).await.ok()?;
        if !res.status.is_success() {
            return None;
        }
        let info: LiveSessionResponse = res.json(&path).await.ok()?;
        Some(Arc::new(RemoteLiveSession { client: self.client.clone(), id: info.id }))
    }

    fn iptv_has_proxy(&self) -> bool {
        self.iptv_has_proxy
    }

    async fn iptv_get(&self, url: &str, user_agent: Option<&str>, referrer: Option<&str>) -> Result<Upstream> {
        const PATH: &str = "/v1/iptv/get";
        let res = self.client.post_raw(PATH, &iptv_request(url, user_agent, referrer)).await?.ok(PATH).await?;
        let status = res
            .header(HEADER_UPSTREAM_STATUS)
            .and_then(|s| s.parse::<u16>().ok())
            .and_then(|code| StatusCode::from_u16(code).ok())
            .unwrap_or(res.status);
        let final_url = match res.header(HEADER_UPSTREAM_URL).and_then(|s| Url::parse(s).ok()) {
            Some(u) => u,
            None => Url::parse(url).context("parsing IPTV URL")?,
        };
        let content_type = res.header(header::CONTENT_TYPE.as_str()).unwrap_or("").to_string();
        let content_length = res.header(header::CONTENT_LENGTH.as_str()).and_then(|s| s.parse().ok());
        Ok(Upstream { status, url: final_url, content_type, content_length, body: res.body })
    }

    async fn iptv_manifest(&self, url: &str, user_agent: Option<&str>, referrer: Option<&str>) -> Result<(Url, String)> {
        let res: IptvManifestResponse = self.client.post_json("/v1/iptv/manifest", &iptv_request(url, user_agent, referrer)).await?;
        let parsed = Url::parse(&res.url).context("parsing upstream manifest URL")?;
        Ok((parsed, res.body))
    }

    async fn iptv_logo(&self, url: &str, user_agent: Option<&str>, referrer: Option<&str>) -> Result<(Vec<u8>, &'static str)> {
        const PATH: &str = "/v1/iptv/logo";
        let res = self.client.post_raw(PATH, &iptv_request(url, user_agent, referrer)).await?.ok(PATH).await?;
        let header_ct = res.header(header::CONTENT_TYPE.as_str()).map(str::to_string);
        let bytes = res.bytes().await.context("reading logo bytes")?;
        let ct = match header_ct.as_deref() {
            Some("image/png") => "image/png",
            Some("image/jpeg") => "image/jpeg",
            Some("image/gif") => "image/gif",
            Some("image/webp") => "image/webp",
            Some("image/x-icon") => "image/x-icon",
            Some("image/svg+xml") => "image/svg+xml",
            _ => detect_image_content_type(&bytes),
        };
        Ok((bytes, ct))
    }
}

struct RemoteHlsSession {
    client: Client,
    id: String,
    segments: usize,
}

#[async_trait]
impl HlsSession for RemoteHlsSession {
    fn id(&self) -> &str {
        &self.id
    }

    fn segments(&self) -> usize {
        self.segments
    }

    async fn master_playlist(&self, query: &str) -> Result<String> {
        self.client.text_with_query(&format!("/v1/hls/sessions/{}/master.m3u8", self.id), query).await
    }

    async fn media_playlist(&self, query: &str) -> Result<String> {
        self.client.text_with_query(&format!("/v1/hls/sessions/{}/main.m3u8", self.id), query).await
    }

    async fn file(&self, segment: Option<usize>) -> Result<PathBuf> {
        let path = format!("/v1/hls/sessions/{}/file", self.id);
        let res: PathResponse = self.client.post_json(&path, &HlsFileRequest { segment }).await?;
        Ok(res.path)
    }
}

struct RemoteLiveSession {
    client: Client,
    id: String,
}

#[async_trait]
impl LiveSession for RemoteLiveSession {
    fn id(&self) -> &str {
        &self.id
    }

    async fn playlist(&self, query: &str) -> Result<String> {
        self.client.text_with_query(&format!("/v1/live/sessions/{}/index.m3u8", self.id), query).await
    }

    async fn segment(&self, name: &str) -> Option<PathBuf> {
        let path = format!("/v1/live/sessions/{}/segment/{name}", self.id);
        let res = self.client.get(&path).await.ok()?;
        if !res.status.is_success() {
            return None;
        }
        let res: PathResponse = res.json(&path).await.ok()?;
        Some(res.path)
    }
}

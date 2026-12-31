//! HTTP client implementing `dimsum_core::media::MediaWorker` against a running
//! `dimsum-media-worker` HTTP server.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use axum::body::Body;
use axum::http::StatusCode;
use dimsum_core::db::Item;
use dimsum_core::iptv::detect_image_content_type;
use dimsum_core::media::{HlsSession, LiveSession, MediaWorker, Upstream};
use dimsum_core::playback::HlsPlan;
use dimsum_core::probe::{Keyframes, MediaInfo};
use dimsum_core::subs::Subtitle;
use serde::Serialize;
use serde::de::DeserializeOwned;
use url::Url;

use crate::server::{HEADER_UPSTREAM_STATUS, HEADER_UPSTREAM_URL};
use crate::wire::*;

#[derive(Clone)]
struct HttpClient {
    base_url: String,
    auth_token: Option<String>,
    http: reqwest::Client,
}

impl HttpClient {
    fn new(base_url: String, auth_token: Option<String>) -> Result<Self> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .build()
            .context("building media worker HTTP client")?;
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            auth_token: auth_token.filter(|s| !s.is_empty()),
            http,
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    fn apply_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.auth_token {
            Some(tok) => req.bearer_auth(tok),
            None => req,
        }
    }

    async fn get(&self, path: &str) -> Result<reqwest::Response> {
        self.apply_auth(self.http.get(self.url(path)))
            .send()
            .await
            .with_context(|| format!("GET {path}"))
    }

    async fn get_query(&self, path: &str, query: &[(&str, &str)]) -> Result<reqwest::Response> {
        self.apply_auth(self.http.get(self.url(path)).query(query))
            .send()
            .await
            .with_context(|| format!("GET {path}"))
    }

    async fn post_json_raw<B: Serialize>(&self, path: &str, body: &B) -> Result<reqwest::Response> {
        self.apply_auth(self.http.post(self.url(path)).json(body))
            .send()
            .await
            .with_context(|| format!("POST {path}"))
    }

    async fn post_json<B: Serialize, R: DeserializeOwned>(&self, path: &str, body: &B) -> Result<R> {
        let res = self.post_json_raw(path, body).await?;
        let res = check_status(res, path).await?;
        res.json::<R>().await.with_context(|| format!("decoding JSON from {path}"))
    }

    async fn post_unit<B: Serialize>(&self, path: &str, body: &B) -> Result<()> {
        let res = self.post_json_raw(path, body).await?;
        check_status(res, path).await?;
        Ok(())
    }
}

async fn check_status(res: reqwest::Response, path: &str) -> Result<reqwest::Response> {
    let status = res.status();
    if status.is_success() {
        return Ok(res);
    }
    let body = res.text().await.unwrap_or_default();
    if let Ok(err) = serde_json::from_str::<ErrorResponse>(&body) {
        bail!("worker {path} returned {status}: {}", err.error);
    }
    bail!("worker {path} returned {status}: {}", body.trim());
}

/// HTTP `MediaWorker` client talking to `dimsum-media-worker`.
pub struct RemoteMediaWorker {
    client: HttpClient,
    encoder: String,
    iptv_has_proxy: bool,
}

impl RemoteMediaWorker {
    /// Connect to a running `dimsum-media-worker` and fetch `/info`.
    pub async fn connect(base_url: impl Into<String>, auth_token: Option<String>) -> Result<Self> {
        let client = HttpClient::new(base_url.into(), auth_token)?;
        let res = check_status(client.get("/info").await?, "/info").await?;
        let info: InfoResponse = res.json().await.context("decoding /info")?;
        Ok(Self {
            client,
            encoder: info.encoder,
            iptv_has_proxy: info.iptv_has_proxy,
        })
    }

    /// Create a client without an initial `/info` round-trip.
    pub fn new(
        base_url: impl Into<String>,
        auth_token: Option<String>,
        encoder: impl Into<String>,
        iptv_has_proxy: bool,
    ) -> Result<Self> {
        let client = HttpClient::new(base_url.into(), auth_token)?;
        Ok(Self {
            client,
            encoder: encoder.into(),
            iptv_has_proxy,
        })
    }

    /// Trigger `/jobs/rescan` on the worker.
    pub async fn trigger_rescan(&self, full: bool) -> Result<()> {
        let _: JobAcceptedResponse = self.client.post_json("/jobs/rescan", &RescanJobRequest { full }).await?;
        Ok(())
    }

    /// Trigger `/jobs/iptv-refresh` on the worker.
    pub async fn trigger_iptv_refresh(&self, source_id: Option<i64>) -> Result<()> {
        let _: JobAcceptedResponse = self
            .client
            .post_json("/jobs/iptv-refresh", &IptvRefreshJobRequest { source_id })
            .await?;
        Ok(())
    }

    /// Trigger `/jobs/fetch-cover` on the worker.
    pub async fn trigger_fetch_cover(&self, item: &Item) -> Result<()> {
        let _: JobAcceptedResponse = self
            .client
            .post_json("/jobs/fetch-cover", &FetchCoverJobRequest { item: item.into() })
            .await?;
        Ok(())
    }
}

#[async_trait]
impl MediaWorker for RemoteMediaWorker {
    fn encoder(&self) -> &str {
        &self.encoder
    }

    async fn probe(&self, path: &Path) -> Result<MediaInfo> {
        self.client
            .post_json("/v1/probe", &PathRequest { path: path.to_path_buf() })
            .await
    }

    async fn keyframes(&self, path: &Path) -> Result<Keyframes> {
        self.client
            .post_json("/v1/keyframes", &PathRequest { path: path.to_path_buf() })
            .await
    }

    async fn video_delay(&self, path: &Path) -> Result<f64> {
        let res: VideoDelayResponse = self
            .client
            .post_json("/v1/video-delay", &PathRequest { path: path.to_path_buf() })
            .await?;
        Ok(res.delay)
    }

    async fn subtitles(&self, video: &Path) -> Result<Vec<Subtitle>> {
        self.client
            .post_json("/v1/subtitles", &SubtitlesRequest { video: video.to_path_buf() })
            .await
    }

    async fn subtitle_vtt(&self, video: &Path, id: &str, dest: &Path) -> Result<()> {
        self.client
            .post_unit(
                "/v1/subtitle-vtt",
                &SubtitleVttRequest {
                    video: video.to_path_buf(),
                    id: id.to_string(),
                    dest: dest.to_path_buf(),
                },
            )
            .await
    }

    async fn thumbnail(&self, item: &Item, dest: &Path) -> Result<()> {
        self.client
            .post_unit(
                "/v1/thumbnail",
                &ThumbnailRequest {
                    item: item.into(),
                    dest: dest.to_path_buf(),
                },
            )
            .await
    }

    async fn audio_aac(&self, src: &Path, dest: &Path) -> Result<()> {
        self.client
            .post_unit(
                "/v1/audio-aac",
                &AudioAacRequest {
                    src: src.to_path_buf(),
                    dest: dest.to_path_buf(),
                },
            )
            .await
    }

    async fn hls_session(&self, item: &Item, plan: HlsPlan, keyframes: Option<&Keyframes>, device: &str) -> Result<Arc<dyn HlsSession>> {
        let res: HlsSessionResponse = self
            .client
            .post_json(
                "/v1/hls/sessions",
                &HlsSessionRequest {
                    item: item.into(),
                    plan: (&plan).into(),
                    keyframes: keyframes.cloned(),
                    device: device.to_string(),
                },
            )
            .await?;
        Ok(Arc::new(RemoteHlsSession {
            client: self.client.clone(),
            id: res.id,
            segments: res.segments,
        }))
    }

    async fn hls_get(&self, id: &str) -> Option<Arc<dyn HlsSession>> {
        let path = format!("/v1/hls/sessions/{id}");
        let res = self.client.get(&path).await.ok()?;
        if !res.status().is_success() {
            return None;
        }
        let info: HlsSessionResponse = res.json().await.ok()?;
        Some(Arc::new(RemoteHlsSession {
            client: self.client.clone(),
            id: info.id,
            segments: info.segments,
        }))
    }

    async fn live_session(&self, channel_id: i64, url: &str, user_agent: Option<&str>, referrer: Option<&str>, piped: bool) -> Result<Arc<dyn LiveSession>> {
        let res: LiveSessionResponse = self
            .client
            .post_json(
                "/v1/live/sessions",
                &LiveSessionRequest {
                    channel_id,
                    url: url.to_string(),
                    user_agent: user_agent.map(str::to_string),
                    referrer: referrer.map(str::to_string),
                    piped,
                },
            )
            .await?;
        Ok(Arc::new(RemoteLiveSession {
            client: self.client.clone(),
            id: res.id,
        }))
    }

    async fn live_get(&self, id: &str) -> Option<Arc<dyn LiveSession>> {
        let path = format!("/v1/live/sessions/{id}");
        let res = self.client.get(&path).await.ok()?;
        if !res.status().is_success() {
            return None;
        }
        let info: LiveSessionResponse = res.json().await.ok()?;
        Some(Arc::new(RemoteLiveSession {
            client: self.client.clone(),
            id: info.id,
        }))
    }

    fn iptv_has_proxy(&self) -> bool {
        self.iptv_has_proxy
    }

    async fn iptv_get(&self, url: &str, user_agent: Option<&str>, referrer: Option<&str>) -> Result<Upstream> {
        let req = IptvRequest {
            url: url.to_string(),
            user_agent: user_agent.map(str::to_string),
            referrer: referrer.map(str::to_string),
        };
        let res = self.client.post_json_raw("/v1/iptv/get", &req).await?;
        let res = check_status(res, "/v1/iptv/get").await?;

        let status = res
            .headers()
            .get(HEADER_UPSTREAM_STATUS)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u16>().ok())
            .and_then(|code| StatusCode::from_u16(code).ok())
            .unwrap_or(res.status());
        let final_url = res
            .headers()
            .get(HEADER_UPSTREAM_URL)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| Url::parse(s).ok())
            .unwrap_or_else(|| Url::parse(url).expect("valid IPTV url"));
        let content_type = res
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let content_length = res.content_length();
        Ok(Upstream {
            status,
            url: final_url,
            content_type,
            content_length,
            body: Body::from_stream(res.bytes_stream()),
        })
    }

    async fn iptv_manifest(&self, url: &str, user_agent: Option<&str>, referrer: Option<&str>) -> Result<(Url, String)> {
        let res: IptvManifestResponse = self
            .client
            .post_json(
                "/v1/iptv/manifest",
                &IptvRequest {
                    url: url.to_string(),
                    user_agent: user_agent.map(str::to_string),
                    referrer: referrer.map(str::to_string),
                },
            )
            .await?;
        let parsed = Url::parse(&res.url).context("parsing upstream manifest URL")?;
        Ok((parsed, res.body))
    }

    async fn iptv_logo(&self, url: &str, user_agent: Option<&str>, referrer: Option<&str>) -> Result<(Vec<u8>, &'static str)> {
        let res = self
            .client
            .post_json_raw(
                "/v1/iptv/logo",
                &IptvRequest {
                    url: url.to_string(),
                    user_agent: user_agent.map(str::to_string),
                    referrer: referrer.map(str::to_string),
                },
            )
            .await?;
        let res = check_status(res, "/v1/iptv/logo").await?;
        let header_ct = res
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let bytes = res.bytes().await.context("reading logo bytes")?.to_vec();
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
    client: HttpClient,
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
        let path = format!("/v1/hls/sessions/{}/master.m3u8", self.id);
        let res = self.client.get_query(&path, &[("q", query)]).await?;
        let res = check_status(res, &path).await?;
        res.text().await.with_context(|| format!("reading {path}"))
    }

    async fn media_playlist(&self, query: &str) -> Result<String> {
        let path = format!("/v1/hls/sessions/{}/main.m3u8", self.id);
        let res = self.client.get_query(&path, &[("q", query)]).await?;
        let res = check_status(res, &path).await?;
        res.text().await.with_context(|| format!("reading {path}"))
    }

    async fn file(&self, segment: Option<usize>) -> Result<PathBuf> {
        let path = format!("/v1/hls/sessions/{}/file", self.id);
        let res: PathResponse = self.client.post_json(&path, &HlsFileRequest { segment }).await?;
        Ok(res.path)
    }
}

struct RemoteLiveSession {
    client: HttpClient,
    id: String,
}

#[async_trait]
impl LiveSession for RemoteLiveSession {
    fn id(&self) -> &str {
        &self.id
    }

    async fn playlist(&self, query: &str) -> Result<String> {
        let path = format!("/v1/live/sessions/{}/index.m3u8", self.id);
        let res = self.client.get_query(&path, &[("q", query)]).await?;
        let res = check_status(res, &path).await?;
        res.text().await.with_context(|| format!("reading {path}"))
    }

    async fn segment(&self, name: &str) -> Option<PathBuf> {
        let path = format!("/v1/live/sessions/{}/segment/{name}", self.id);
        let res = self.client.get(&path).await.ok()?;
        if !res.status().is_success() {
            return None;
        }
        let res: PathResponse = res.json().await.ok()?;
        Some(res.path)
    }
}

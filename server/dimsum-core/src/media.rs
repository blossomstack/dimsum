//! Media work: probing, pictures, subtitles, transcodes, HLS sessions and IPTV upstream
//! traffic. Native: ffmpeg and ffprobe in process. Under wisp: an HTTP client to the
//! native media worker, which keeps everything stateful or long-running (HLS and live
//! sessions, IPTV egress through the outbound proxy), so handlers stay stateless.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use axum::body::Body;
use axum::http::StatusCode;
use url::Url;

use crate::db::Item;
use crate::playback::HlsPlan;
use crate::probe::{Keyframes, MediaInfo};
use crate::subs::Subtitle;

#[async_trait]
pub trait MediaWorker: Send + Sync {
    /// The video encoder transcodes use, for `/api/server`.
    fn encoder(&self) -> &str;

    /// What ffprobe says about a file.
    async fn probe(&self, path: &Path) -> Result<MediaInfo>;
    /// Where a video's keyframes are. Reads the whole file.
    async fn keyframes(&self, path: &Path) -> Result<Keyframes>;
    /// Only `Keyframes::delay`, from the first packets.
    async fn video_delay(&self, path: &Path) -> Result<f64>;
    /// Text subtitles inside `video` and in files beside it.
    async fn subtitles(&self, video: &Path) -> Result<Vec<Subtitle>>;
    /// Subtitle `id` of `video` as WebVTT at `dest`, unless already there.
    async fn subtitle_vtt(&self, video: &Path, id: &str, dest: &Path) -> Result<()>;
    /// A JPEG from `item` itself (embedded cover or a video frame) at `dest`, unless already there.
    async fn thumbnail(&self, item: &Item, dest: &Path) -> Result<()>;
    /// `src`'s audio as AAC in an M4A at `dest`, unless already there.
    async fn audio_aac(&self, src: &Path, dest: &Path) -> Result<()>;

    /// The HLS session for this item, output and device, made on first use.
    /// `keyframes` is only consulted for a stream-copied video.
    async fn hls_session(&self, item: &Item, plan: HlsPlan, keyframes: Option<&Keyframes>, device: &str) -> Result<Arc<dyn HlsSession>>;
    /// A session made earlier, while it is open.
    async fn hls_get(&self, id: &str) -> Option<Arc<dyn HlsSession>>;
    /// An on-demand live repackaging session for an IPTV channel. When `piped`, upstream
    /// bytes come through the IPTV client (outbound proxy, sanitized headers).
    async fn live_session(&self, channel_id: i64, url: &str, user_agent: Option<&str>, referrer: Option<&str>, piped: bool) -> Result<Arc<dyn LiveSession>>;
    /// A live session made earlier, while it is open.
    async fn live_get(&self, id: &str) -> Option<Arc<dyn LiveSession>>;

    /// IPTV traffic leaves through an outbound proxy.
    fn iptv_has_proxy(&self) -> bool;
    /// GET an IPTV upstream URL with the channel's headers, streaming the body.
    async fn iptv_get(&self, url: &str, user_agent: Option<&str>, referrer: Option<&str>) -> Result<Upstream>;
    /// An upstream HLS manifest: the URL it came from after redirects, and its text.
    async fn iptv_manifest(&self, url: &str, user_agent: Option<&str>, referrer: Option<&str>) -> Result<(Url, String)>;
    /// A channel logo, cached: its bytes and content type.
    async fn iptv_logo(&self, url: &str, user_agent: Option<&str>, referrer: Option<&str>) -> Result<(Vec<u8>, &'static str)>;
}

/// An HLS session of a file: fMP4 segments cut ahead of time, made on demand.
#[async_trait]
pub trait HlsSession: Send + Sync {
    fn id(&self) -> &str;
    fn segments(&self) -> usize;
    /// `query` is appended to every URL in it (the viewer's token).
    async fn master_playlist(&self, query: &str) -> Result<String>;
    async fn media_playlist(&self, query: &str) -> Result<String>;
    /// Path of a finished segment (`Some(n)`) or the init segment (`None`), waiting for it.
    async fn file(&self, segment: Option<usize>) -> Result<PathBuf>;
}

/// A live IPTV channel repackaged as HLS.
#[async_trait]
pub trait LiveSession: Send + Sync {
    fn id(&self) -> &str;
    /// The current playlist, with `query` (the viewer's token) on every segment URL.
    async fn playlist(&self, query: &str) -> Result<String>;
    /// Path to a `.ts` segment, if it exists and has a safe name.
    async fn segment(&self, name: &str) -> Option<PathBuf>;
}

/// An upstream IPTV response, its body not read yet.
pub struct Upstream {
    pub status: StatusCode,
    /// After redirects.
    pub url: Url,
    /// `Content-Type`, empty when missing or not text.
    pub content_type: String,
    pub content_length: Option<u64>,
    pub body: Body,
}

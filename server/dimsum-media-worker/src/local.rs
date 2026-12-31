//! `MediaWorker` in process: ffmpeg and ffprobe on this machine, HLS sessions in memory,
//! IPTV upstream traffic through the IPTV client.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use axum::body::Body;
use dimsum_core::config::Ffmpeg;
use dimsum_core::db::Item;
use dimsum_core::media::{HlsSession, LiveSession, MediaWorker, Upstream};
use dimsum_core::playback::HlsPlan;
use dimsum_core::probe::{Keyframes, MediaInfo};
use dimsum_core::subs::Subtitle;
use url::Url;

use crate::art::Thumbs;
use crate::hls::{self, Hls};
use crate::iptv::IptvClient;
use crate::{probe, subs};

pub struct Local {
    ffmpeg: String,
    ffprobe: String,
    hls: Arc<Hls>,
    thumbs: Thumbs,
    iptv: Arc<IptvClient>,
}

impl Local {
    pub fn new(ffmpeg: &Ffmpeg, hls: Arc<Hls>, iptv: Arc<IptvClient>) -> Self {
        Self { ffmpeg: ffmpeg.ffmpeg.clone(), ffprobe: ffmpeg.ffprobe.clone(), hls, thumbs: Thumbs::default(), iptv }
    }
}

#[async_trait]
impl MediaWorker for Local {
    fn encoder(&self) -> &str {
        self.hls.encoder().name()
    }

    async fn probe(&self, path: &Path) -> Result<MediaInfo> {
        probe::probe(&self.ffprobe, path).await
    }

    async fn keyframes(&self, path: &Path) -> Result<Keyframes> {
        probe::keyframes(&self.ffprobe, path).await
    }

    async fn video_delay(&self, path: &Path) -> Result<f64> {
        probe::video_delay(&self.ffprobe, path).await
    }

    async fn subtitles(&self, video: &Path) -> Result<Vec<Subtitle>> {
        subs::list(&self.ffprobe, video).await
    }

    async fn subtitle_vtt(&self, video: &Path, id: &str, dest: &Path) -> Result<()> {
        subs::vtt(&self.ffmpeg, video, id, dest).await
    }

    async fn thumbnail(&self, item: &Item, dest: &Path) -> Result<()> {
        self.thumbs.extract(&self.ffmpeg, item, dest).await
    }

    async fn audio_aac(&self, src: &Path, dest: &Path) -> Result<()> {
        hls::audio_aac(&self.ffmpeg, src, dest).await
    }

    async fn hls_session(&self, item: &Item, plan: HlsPlan, keyframes: Option<&Keyframes>, device: &str) -> Result<Arc<dyn HlsSession>> {
        let session = self.hls.session(item, plan, keyframes, device)?;
        Ok(Arc::new(Vod { hls: self.hls.clone(), session }))
    }

    async fn hls_get(&self, id: &str) -> Option<Arc<dyn HlsSession>> {
        let session = self.hls.get(id)?;
        Some(Arc::new(Vod { hls: self.hls.clone(), session }))
    }

    async fn live_session(&self, channel_id: i64, url: &str, user_agent: Option<&str>, referrer: Option<&str>, piped: bool) -> Result<Arc<dyn LiveSession>> {
        let iptv = piped.then(|| self.iptv.clone());
        let session = self.hls.live_session(channel_id, url, user_agent, referrer, iptv)?;
        Ok(Arc::new(Live { hls: self.hls.clone(), session }))
    }

    async fn live_get(&self, id: &str) -> Option<Arc<dyn LiveSession>> {
        let session = self.hls.get_live(id)?;
        Some(Arc::new(Live { hls: self.hls.clone(), session }))
    }

    fn iptv_has_proxy(&self) -> bool {
        self.iptv.has_proxy()
    }

    async fn iptv_get(&self, url: &str, user_agent: Option<&str>, referrer: Option<&str>) -> Result<Upstream> {
        let res = self.iptv.build_request(url, user_agent, referrer).send().await?;
        let content_type = res
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        Ok(Upstream {
            status: res.status(),
            url: res.url().clone(),
            content_type,
            content_length: res.content_length(),
            body: Body::from_stream(res.bytes_stream()),
        })
    }

    async fn iptv_manifest(&self, url: &str, user_agent: Option<&str>, referrer: Option<&str>) -> Result<(Url, String)> {
        self.iptv.fetch_manifest(url, user_agent, referrer).await
    }

    async fn iptv_logo(&self, url: &str, user_agent: Option<&str>, referrer: Option<&str>) -> Result<(Vec<u8>, &'static str)> {
        self.iptv.fetch_logo(url, user_agent, referrer).await
    }
}

struct Vod {
    hls: Arc<Hls>,
    session: Arc<hls::Session>,
}

#[async_trait]
impl HlsSession for Vod {
    fn id(&self) -> &str {
        &self.session.id
    }

    fn segments(&self) -> usize {
        self.session.segments()
    }

    async fn master_playlist(&self, query: &str) -> Result<String> {
        Ok(self.session.master_playlist(query))
    }

    async fn media_playlist(&self, query: &str) -> Result<String> {
        Ok(self.session.media_playlist(query))
    }

    async fn file(&self, segment: Option<usize>) -> Result<PathBuf> {
        self.hls.file(&self.session, segment).await
    }
}

struct Live {
    hls: Arc<Hls>,
    session: Arc<hls::LiveSession>,
}

#[async_trait]
impl LiveSession for Live {
    fn id(&self) -> &str {
        &self.session.id
    }

    async fn playlist(&self, query: &str) -> Result<String> {
        self.hls.live_playlist(&self.session, query).await
    }

    async fn segment(&self, name: &str) -> Option<PathBuf> {
        self.hls.live_segment(&self.session, name)
    }
}

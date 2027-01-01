//! JSON wire protocol between `dimsum-media-worker`'s HTTP server and [`super::RemoteMediaWorker`].

use std::path::PathBuf;

use crate::db::Item;
use crate::playback::{AudioMode, HlsPlan, VideoMode};
use crate::probe::{Keyframes, MediaInfo};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InfoResponse {
    pub encoder: String,
    pub iptv_has_proxy: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PathRequest {
    pub path: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoDelayResponse {
    pub delay: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubtitlesRequest {
    pub video: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubtitleVttRequest {
    pub video: PathBuf,
    pub id: String,
    pub dest: PathBuf,
}

/// Subset of `crate::db::Item` needed by media operations (includes `path` and
/// `info`, which are `#[serde(skip)]` on the public API `Item`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerItem {
    pub id: i64,
    pub library: String,
    pub kind: String,
    pub path: String,
    pub mtime: i64,
    pub size: i64,
    pub title: String,
    pub duration: f64,
    pub info: MediaInfo,
}

impl From<&Item> for WorkerItem {
    fn from(it: &Item) -> Self {
        Self {
            id: it.id,
            library: it.library.clone(),
            kind: it.kind.clone(),
            path: it.path.clone(),
            mtime: it.mtime,
            size: it.size,
            title: it.title.clone(),
            duration: it.duration,
            info: it.info.clone(),
        }
    }
}

impl From<WorkerItem> for Item {
    fn from(w: WorkerItem) -> Self {
        Item {
            id: w.id,
            library: w.library,
            kind: w.kind,
            path: w.path,
            mtime: w.mtime,
            size: w.size,
            title: w.title,
            duration: w.duration,
            info: w.info,
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThumbnailRequest {
    pub item: WorkerItem,
    pub dest: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioAacRequest {
    pub src: PathBuf,
    pub dest: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum WireVideoMode {
    Copy { tag: Option<String> },
    Encode { height: u32, bitrate: u64 },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireAudioMode {
    Copy,
    Aac,
    Aac51,
    Flac,
    Eac3,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireHlsPlan {
    pub video: Option<WireVideoMode>,
    pub audio: Option<(u32, WireAudioMode)>,
}

impl From<&HlsPlan> for WireHlsPlan {
    fn from(p: &HlsPlan) -> Self {
        Self {
            video: p.video.as_ref().map(|v| match v {
                VideoMode::Copy { tag } => WireVideoMode::Copy { tag: tag.map(str::to_string) },
                VideoMode::Encode { height, bitrate } => WireVideoMode::Encode {
                    height: *height,
                    bitrate: *bitrate,
                },
            }),
            audio: p.audio.map(|(idx, m)| {
                let wm = match m {
                    AudioMode::Copy => WireAudioMode::Copy,
                    AudioMode::Aac => WireAudioMode::Aac,
                    AudioMode::Aac51 => WireAudioMode::Aac51,
                    AudioMode::Flac => WireAudioMode::Flac,
                    AudioMode::Eac3 => WireAudioMode::Eac3,
                };
                (idx, wm)
            }),
        }
    }
}

impl TryFrom<WireHlsPlan> for HlsPlan {
    type Error = anyhow::Error;

    fn try_from(w: WireHlsPlan) -> anyhow::Result<Self> {
        let video = match w.video {
            None => None,
            Some(WireVideoMode::Copy { tag }) => {
                let static_tag = match tag.as_deref() {
                    None => None,
                    Some("hvc1") => Some("hvc1"),
                    Some("dvh1") => Some("dvh1"),
                    Some(other) => anyhow::bail!("unsupported video copy tag: {other}"),
                };
                Some(VideoMode::Copy { tag: static_tag })
            }
            Some(WireVideoMode::Encode { height, bitrate }) => Some(VideoMode::Encode { height, bitrate }),
        };
        let audio = w.audio.map(|(idx, m)| {
            let am = match m {
                WireAudioMode::Copy => AudioMode::Copy,
                WireAudioMode::Aac => AudioMode::Aac,
                WireAudioMode::Aac51 => AudioMode::Aac51,
                WireAudioMode::Flac => AudioMode::Flac,
                WireAudioMode::Eac3 => AudioMode::Eac3,
            };
            (idx, am)
        });
        Ok(HlsPlan { video, audio })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HlsSessionRequest {
    pub item: WorkerItem,
    pub plan: WireHlsPlan,
    pub keyframes: Option<Keyframes>,
    pub device: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HlsSessionResponse {
    pub id: String,
    pub segments: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HlsFileRequest {
    pub segment: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PathResponse {
    pub path: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveSessionRequest {
    pub channel_id: i64,
    pub url: String,
    pub user_agent: Option<String>,
    pub referrer: Option<String>,
    pub piped: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveSessionResponse {
    pub id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IptvRequest {
    pub url: String,
    pub user_agent: Option<String>,
    pub referrer: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IptvManifestResponse {
    pub url: String,
    pub body: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RescanJobRequest {
    #[serde(default)]
    pub full: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IptvRefreshJobRequest {
    pub source_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FetchCoverJobRequest {
    pub item: WorkerItem,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobAcceptedResponse {
    pub accepted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorResponse {
    pub error: String,
}

/// Status of the upstream IPTV response proxied by `/v1/iptv/get`.
pub const HEADER_UPSTREAM_STATUS: &str = "x-upstream-status";
/// Final upstream URL (after redirects) of `/v1/iptv/get`.
pub const HEADER_UPSTREAM_URL: &str = "x-upstream-url";

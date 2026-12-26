//! What ffprobe tells us about a file, reduced to what playback decisions need.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tokio::process::Command;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct MediaInfo {
    /// ffprobe's `format_name`, e.g. "mov,mp4,m4a,3gp,3g2,mj2" or "matroska,webm".
    pub container: String,
    pub duration: f64,
    /// Timestamp of the first packet; segment times are kept relative to it.
    pub start_time: f64,
    pub bit_rate: Option<u64>,
    pub video: Option<VideoStream>,
    pub audio: Vec<AudioStream>,
    pub tags: HashMap<String, String>,
    /// Cover art embedded in a music file.
    pub has_cover: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VideoStream {
    pub index: u32,
    pub codec: String,
    /// e.g. "hvc1" or "hev1"; Apple players only accept hvc1 for HEVC.
    pub tag: String,
    pub width: u32,
    pub height: u32,
    pub pix_fmt: String,
    /// "smpte2084" (HDR10/PQ), "arib-std-b67" (HLG) or something SDR.
    pub color_transfer: String,
    /// Dolby Vision profile (5 has no HDR10 base layer; 8 does).
    pub dv_profile: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AudioStream {
    pub index: u32,
    pub codec: String,
    pub channels: u32,
    pub language: Option<String>,
}

#[derive(Deserialize)]
struct Raw {
    #[serde(default)]
    streams: Vec<RawStream>,
    format: Option<RawFormat>,
}

#[derive(Deserialize)]
struct RawStream {
    index: u32,
    codec_type: Option<String>,
    codec_name: Option<String>,
    codec_tag_string: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    pix_fmt: Option<String>,
    color_transfer: Option<String>,
    channels: Option<u32>,
    #[serde(default)]
    tags: HashMap<String, String>,
    #[serde(default)]
    disposition: HashMap<String, i64>,
    #[serde(default)]
    side_data_list: Vec<HashMap<String, serde_json::Value>>,
}

#[derive(Deserialize)]
struct RawFormat {
    format_name: Option<String>,
    duration: Option<String>,
    start_time: Option<String>,
    bit_rate: Option<String>,
    #[serde(default)]
    tags: HashMap<String, String>,
}

pub async fn probe(ffprobe: &str, path: &Path) -> Result<MediaInfo> {
    let out = Command::new(ffprobe)
        .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams"])
        .arg(path)
        .kill_on_drop(true)
        .output()
        .await
        .with_context(|| format!("running {ffprobe}"))?;
    if !out.status.success() {
        bail!("ffprobe failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    parse(&out.stdout)
}

pub fn parse(json: &[u8]) -> Result<MediaInfo> {
    let raw: Raw = serde_json::from_slice(json)?;
    let format = raw.format.context("ffprobe returned no format")?;
    let mut info = MediaInfo {
        container: format.format_name.unwrap_or_default(),
        duration: format.duration.and_then(|d| d.parse().ok()).unwrap_or(0.0),
        start_time: format.start_time.and_then(|d| d.parse().ok()).unwrap_or(0.0),
        bit_rate: format.bit_rate.and_then(|b| b.parse().ok()),
        // Tag case varies by container ("ARTIST" in FLAC, "artist" in MP4).
        tags: format.tags.into_iter().map(|(k, v)| (k.to_lowercase(), v)).collect(),
        ..Default::default()
    };
    for s in raw.streams {
        let codec = s.codec_name.unwrap_or_default();
        match s.codec_type.as_deref() {
            Some("video") if s.disposition.get("attached_pic") == Some(&1) => info.has_cover = true,
            Some("video") if info.video.is_none() => {
                info.video = Some(VideoStream {
                    index: s.index,
                    codec,
                    tag: s.codec_tag_string.unwrap_or_default(),
                    width: s.width.unwrap_or(0),
                    height: s.height.unwrap_or(0),
                    pix_fmt: s.pix_fmt.unwrap_or_default(),
                    color_transfer: s.color_transfer.unwrap_or_default(),
                    dv_profile: s.side_data_list.iter().find_map(|d| {
                        (d.get("side_data_type")?.as_str()? == "DOVI configuration record")
                            .then(|| d.get("dv_profile")?.as_u64().map(|p| p as u32))
                            .flatten()
                    }),
                })
            }
            Some("audio") => info.audio.push(AudioStream {
                index: s.index,
                codec,
                channels: s.channels.unwrap_or(2),
                language: s.tags.get("language").cloned(),
            }),
            _ => {}
        }
    }
    Ok(info)
}

/// Presentation times of the video keyframes, read from packets (no decoding).
pub async fn keyframes(ffprobe: &str, path: &Path) -> Result<Vec<f64>> {
    let out = Command::new(ffprobe)
        .args([
            "-v", "error", "-select_streams", "v:0",
            "-show_entries", "packet=pts_time,flags", "-of", "csv=p=0",
        ])
        .arg(path)
        .kill_on_drop(true)
        .output()
        .await?;
    if !out.status.success() {
        bail!("ffprobe keyframes failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let mut times: Vec<f64> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let (t, flags) = l.split_once(',')?;
            flags.starts_with('K').then(|| t.parse().ok()).flatten()
        })
        .collect();
    times.sort_by(f64::total_cmp);
    Ok(times)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hdr_mkv_with_cover_and_tags() {
        let json = br#"{
          "streams": [
            {"index":0,"codec_type":"video","codec_name":"hevc","codec_tag_string":"[0][0][0][0]",
             "width":3840,"height":2160,"pix_fmt":"yuv420p10le","color_transfer":"smpte2084",
             "side_data_list":[{"side_data_type":"DOVI configuration record","dv_profile":8}]},
            {"index":1,"codec_type":"audio","codec_name":"truehd","channels":8,"tags":{"language":"eng"}},
            {"index":2,"codec_type":"video","codec_name":"mjpeg","disposition":{"attached_pic":1}}
          ],
          "format": {"format_name":"matroska,webm","duration":"7200.5","start_time":"0.007","bit_rate":"40000000",
                     "tags":{"TITLE":"Film"}}
        }"#;
        let info = parse(json).unwrap();
        let v = info.video.unwrap();
        assert_eq!((v.codec.as_str(), v.width, v.dv_profile), ("hevc", 3840, Some(8)));
        assert_eq!(info.audio[0].codec, "truehd");
        assert_eq!(info.audio[0].language.as_deref(), Some("eng"));
        assert!(info.has_cover);
        assert_eq!(info.tags["title"], "Film");
        assert_eq!(info.duration, 7200.5);
    }
}

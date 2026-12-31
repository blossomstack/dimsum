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
    /// `PROBE_VERSION` when probed; older catalog entries lack fields probing now reads.
    #[serde(default)]
    pub probe_version: u32,
}

/// 1: audio profiles ("DTS-HD MA", Atmos). 2: audio channel layouts.
pub const PROBE_VERSION: u32 = 2;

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

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AudioStream {
    pub index: u32,
    pub codec: String,
    pub channels: u32,
    pub language: Option<String>,
    // Defaults let catalogs probed before these existed still load.
    #[serde(default)]
    pub sample_rate: Option<u32>,
    /// Bits per sample of the decoded audio; only meaningful for lossless codecs.
    #[serde(default)]
    pub bit_depth: Option<u32>,
    #[serde(default)]
    pub bit_rate: Option<u64>,
    /// ffprobe's profile, e.g. "DTS-HD MA", "DTS-HD MA + DTS:X", "Dolby TrueHD + Dolby Atmos".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// ffprobe's channel layout, e.g. "5.1(side)", "7.1", "2.1"; None when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<String>,
}

impl AudioStream {
    /// How the track is named to people: "DTS-HD MA 7.1", "TrueHD 7.1 Atmos", "AAC Stereo".
    pub fn format(&self) -> String {
        let profile = self.profile.as_deref().filter(|p| !p.is_empty() && *p != "unknown").unwrap_or("");
        let atmos = profile.contains("Atmos");
        let name = match self.codec.as_str() {
            "dts" if profile.contains("DTS:X") => "DTS:X".to_string(),
            "dts" if profile.starts_with("DTS") => profile.to_string(),
            "dts" => "DTS".into(),
            "truehd" => "TrueHD".into(),
            "mlp" => "MLP".into(),
            "eac3" => "Dolby Digital+".into(),
            "ac3" => "Dolby Digital".into(),
            "aac" => "AAC".into(),
            "flac" => "FLAC".into(),
            "alac" => "ALAC".into(),
            "mp3" => "MP3".into(),
            "opus" => "Opus".into(),
            "vorbis" => "Vorbis".into(),
            c if c.starts_with("pcm_") => "PCM".into(),
            c => c.to_uppercase(),
        };
        let layout = match self.channels {
            1 => "Mono".to_string(),
            2 => "Stereo".into(),
            3 => "2.1".into(),
            6 => "5.1".into(),
            7 => "6.1".into(),
            8 => "7.1".into(),
            n => format!("{n} ch"),
        };
        let mut out = format!("{name} {layout}");
        if atmos {
            out.push_str(" Atmos");
        }
        out
    }
}

/// How a music file sounds on paper, for display.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Quality {
    pub codec: String,
    pub lossless: bool,
    pub sample_rate: Option<u32>,
    /// Only for lossless codecs; lossy ones have no fixed bit depth.
    pub bit_depth: Option<u32>,
    /// Bits per second.
    pub bitrate: Option<u64>,
    pub channels: u32,
}

pub fn is_lossless(codec: &str) -> bool {
    matches!(codec, "flac" | "alac" | "wavpack" | "ape" | "tta" | "truehd" | "mlp" | "shorten" | "tak") || codec.starts_with("pcm_")
}

impl MediaInfo {
    /// Quality of the first audio stream.
    pub fn quality(&self) -> Option<Quality> {
        let a = self.audio.first()?;
        let lossless = is_lossless(&a.codec);
        Some(Quality {
            codec: a.codec.clone(),
            lossless,
            sample_rate: a.sample_rate,
            bit_depth: a.bit_depth.filter(|_| lossless),
            bitrate: a.bit_rate.or(self.bit_rate),
            channels: a.channels,
        })
    }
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
    sample_rate: Option<String>,
    bits_per_raw_sample: Option<String>,
    bits_per_sample: Option<u32>,
    bit_rate: Option<String>,
    profile: Option<String>,
    channel_layout: Option<String>,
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
        probe_version: PROBE_VERSION,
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
            Some("audio") => {
                // Ogg and Opus keep their tags on the stream rather than the container.
                if info.audio.is_empty() {
                    for (k, v) in &s.tags {
                        info.tags.entry(k.to_lowercase()).or_insert_with(|| v.clone());
                    }
                }
                info.audio.push(AudioStream {
                    index: s.index,
                    codec,
                    channels: s.channels.unwrap_or(2),
                    language: s.tags.get("language").cloned(),
                    sample_rate: s.sample_rate.and_then(|r| r.parse().ok()).filter(|&r| r > 0),
                    bit_depth: s.bits_per_raw_sample.and_then(|b| b.parse().ok()).or(s.bits_per_sample).filter(|&b| b > 0),
                    bit_rate: s.bit_rate.and_then(|b| b.parse().ok()),
                    profile: s.profile.filter(|p| !p.is_empty() && p != "unknown"),
                    layout: s.channel_layout.filter(|l| !l.is_empty() && l != "unknown"),
                })
            }
            _ => {}
        }
    }
    Ok(info)
}

/// Presentation times of the video keyframes, read from packets (no decoding).
/// Where a video's keyframes are, and how many bytes of video follow each one (until the next),
/// so a stream copy can be cut at keyframes and its peak bitrate known up front.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Keyframes {
    pub times: Vec<f64>,
    pub sizes: Vec<u64>,
    /// How far a keyframe's decode time runs ahead of its presentation time (B-frames).
    /// ffmpeg's HLS writer cuts every stream at the keyframe's decode time, so a segment's
    /// audio starts this much before its video. None in caches from before it was kept.
    #[serde(default)]
    pub delay: Option<f64>,
}

pub async fn keyframes(ffprobe: &str, path: &Path) -> Result<Keyframes> {
    packets(ffprobe, path, None).await
}

/// Only `delay`, from the first packets: for keyframes cached before it was kept.
pub async fn video_delay(ffprobe: &str, path: &Path) -> Result<f64> {
    Ok(packets(ffprobe, path, Some("%+#16")).await?.delay.unwrap_or(0.0))
}

async fn packets(ffprobe: &str, path: &Path, interval: Option<&str>) -> Result<Keyframes> {
    let out = Command::new(ffprobe)
        .args([
            "-v", "error", "-select_streams", "v:0",
            "-show_entries", "packet=pts_time,dts_time,size,flags", "-of", "compact=p=0",
        ])
        .args(interval.map(|i| ["-read_intervals", i]).into_iter().flatten())
        .arg(path)
        .kill_on_drop(true)
        .output()
        .await?;
    if !out.status.success() {
        bail!("ffprobe keyframes failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(parse_packets(&String::from_utf8_lossy(&out.stdout)))
}

/// Lines like `pts_time=1.001|size=5120|flags=K__`, in decode order.
fn parse_packets(text: &str) -> Keyframes {
    let mut groups: Vec<(f64, u64)> = Vec::new();
    let mut before_first = 0;
    let mut delay = None;
    for line in text.lines() {
        let (mut time, mut dts, mut size, mut key) = (None, None, 0, false);
        for field in line.split('|') {
            match field.split_once('=') {
                Some(("pts_time", t)) => time = t.parse::<f64>().ok(),
                Some(("dts_time", t)) => dts = t.parse::<f64>().ok(),
                Some(("size", s)) => size = s.parse().unwrap_or(0),
                Some(("flags", f)) => key = f.starts_with('K'),
                _ => {}
            }
        }
        if let (true, None, Some(p), Some(d)) = (key, delay, time, dts) {
            delay = Some((p - d).max(0.0));
        }
        match (key, time) {
            (true, Some(t)) => groups.push((t, size)),
            _ => match groups.last_mut() {
                Some(g) => g.1 += size,
                None => before_first += size,
            },
        }
    }
    if let Some(g) = groups.first_mut() {
        g.1 += before_first;
    }
    groups.sort_by(|a, b| a.0.total_cmp(&b.0));
    Keyframes { times: groups.iter().map(|g| g.0).collect(), sizes: groups.iter().map(|g| g.1).collect(), delay }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_group_by_keyframe() {
        let text = "pts_time=0.083|size=10|flags=__\npts_time=0.000|dts_time=-0.083|size=100|flags=K__\npts_time=0.042|size=20|flags=___\npts_time=N/A|size=5|flags=__\npts_time=2.000|size=80|flags=K_\npts_time=2.042|size=1|flags=__\n";
        assert_eq!(parse_packets(text), Keyframes { times: vec![0.0, 2.0], sizes: vec![135, 81], delay: Some(0.083) });
    }

    #[test]
    fn parses_hdr_mkv_with_cover_and_tags() {
        let json = br#"{
          "streams": [
            {"index":0,"codec_type":"video","codec_name":"hevc","codec_tag_string":"[0][0][0][0]",
             "width":3840,"height":2160,"pix_fmt":"yuv420p10le","color_transfer":"smpte2084",
             "side_data_list":[{"side_data_type":"DOVI configuration record","dv_profile":8}]},
            {"index":1,"codec_type":"audio","codec_name":"truehd","profile":"Dolby TrueHD + Dolby Atmos","channels":8,"tags":{"language":"eng"}},
            {"index":2,"codec_type":"video","codec_name":"mjpeg","disposition":{"attached_pic":1}}
          ],
          "format": {"format_name":"matroska,webm","duration":"7200.5","start_time":"0.007","bit_rate":"40000000",
                     "tags":{"TITLE":"Film"}}
        }"#;
        let info = parse(json).unwrap();
        let v = info.video.unwrap();
        assert_eq!((v.codec.as_str(), v.width, v.dv_profile), ("hevc", 3840, Some(8)));
        assert_eq!(info.audio[0].codec, "truehd");
        assert_eq!(info.audio[0].format(), "TrueHD 7.1 Atmos");
        assert_eq!(info.audio[0].language.as_deref(), Some("eng"));
        assert!(info.has_cover);
        assert_eq!(info.tags["title"], "Film");
        assert_eq!(info.duration, 7200.5);
    }

    #[test]
    fn audio_format_names() {
        let a = |codec: &str, channels: u32, profile: Option<&str>| {
            AudioStream { codec: codec.into(), channels, profile: profile.map(String::from), ..Default::default() }.format()
        };
        assert_eq!(a("dts", 8, Some("DTS-HD MA")), "DTS-HD MA 7.1");
        assert_eq!(a("dts", 8, Some("DTS-HD MA + DTS:X")), "DTS:X 7.1");
        assert_eq!(a("dts", 6, Some("DTS")), "DTS 5.1");
        assert_eq!(a("dts", 6, None), "DTS 5.1");
        assert_eq!(a("truehd", 8, Some("Dolby TrueHD + Dolby Atmos")), "TrueHD 7.1 Atmos");
        assert_eq!(a("eac3", 6, Some("Dolby Digital Plus + Dolby Atmos")), "Dolby Digital+ 5.1 Atmos");
        assert_eq!(a("aac", 2, Some("LC")), "AAC Stereo");
        assert_eq!(a("pcm_s24le", 6, None), "PCM 5.1");
    }

    #[test]
    fn parses_audio_quality_and_stream_tags() {
        let json = br#"{
          "streams": [{"index":0,"codec_type":"audio","codec_name":"opus","channels":2,"sample_rate":"48000",
                       "bits_per_sample":0,"bit_rate":"128000","tags":{"ARTIST":"Ogg Artist","language":"und"}}],
          "format": {"format_name":"ogg","duration":"200","tags":{"title":"Container wins"}}
        }"#;
        let info = parse(json).unwrap();
        let a = &info.audio[0];
        assert_eq!((a.sample_rate, a.bit_depth, a.bit_rate), (Some(48000), None, Some(128000)));
        assert_eq!((info.tags["artist"].as_str(), info.tags["title"].as_str()), ("Ogg Artist", "Container wins"));

        let flac = br#"{"streams":[{"index":0,"codec_type":"audio","codec_name":"flac","sample_rate":"96000","bits_per_raw_sample":"24"}],
                        "format":{"format_name":"flac","duration":"1"}}"#;
        let a = &parse(flac).unwrap().audio[0];
        assert_eq!((a.sample_rate, a.bit_depth), (Some(96000), Some(24)));

        // Catalogs stored before quality fields existed still load.
        let old: AudioStream = serde_json::from_str(r#"{"index":0,"codec":"mp3","channels":2,"language":null}"#).unwrap();
        assert_eq!(old.sample_rate, None);
    }
}

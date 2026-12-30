//! How a file reaches an Apple player: as-is, repackaged, or re-encoded.

use serde::Deserialize;

use crate::probe::{AudioStream, MediaInfo, VideoStream};

/// What the client asked for. Empty means "best quality the device plays".
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Request {
    pub max_height: Option<u32>,
    /// Bits per second the connection can carry.
    pub max_bitrate: Option<u64>,
    /// ffprobe stream index of the wanted audio track.
    pub audio: Option<u32>,
    /// `hls`: never play a video file as-is; repackage it. The Apple app always asks for this:
    /// Apple TV audio over AirPlay runs dry with a progressive file (#Dimsum/40).
    pub mode: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Plan {
    /// Serve the file itself with byte ranges.
    Direct,
    /// Repackage (and maybe re-encode) into HLS with fMP4 segments.
    Hls(HlsPlan),
    /// Audio-only file in a format Apple players can't open: convert to AAC.
    AudioAac,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HlsPlan {
    pub video: Option<VideoMode>,
    pub audio: Option<(u32, AudioMode)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum VideoMode {
    /// Stream copy with the sample entry tag Apple wants ("hvc1", "dvh1", or none for H.264).
    Copy { tag: Option<&'static str> },
    Encode { height: u32, bitrate: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AudioMode {
    Copy,
    /// Stereo AAC.
    Aac,
    /// 5.1 AAC, for surround that can't be copied (DTS, TrueHD, multichannel FLAC/PCM).
    /// Not E-AC-3: ffmpeg can't write an fMP4 init segment for audio it is encoding to (E-)AC-3.
    Aac51,
}

impl HlsPlan {
    /// Stable key so repeated requests for the same output share one session.
    pub fn key(&self) -> String {
        let v = match &self.video {
            None => "none".to_string(),
            Some(VideoMode::Copy { tag }) => format!("copy-{}", tag.unwrap_or("x")),
            Some(VideoMode::Encode { height, bitrate }) => format!("enc{height}-{bitrate}"),
        };
        let a = match self.audio {
            None => "none".to_string(),
            Some((i, m)) => format!("{i}-{m:?}").to_lowercase(),
        };
        format!("{v}.{a}")
    }
}

const DIRECT_AUDIO: &[&str] = &["aac", "ac3", "eac3", "mp3", "alac", "flac"];
const HLS_AUDIO: &[&str] = &["aac", "ac3", "eac3"];
/// Default encode bitrate per output height when the client sets no cap.
fn encode_bitrate(height: u32) -> u64 {
    match height {
        h if h >= 2160 => 25_000_000,
        h if h >= 1080 => 10_000_000,
        h if h >= 720 => 5_000_000,
        _ => 2_500_000,
    }
}

pub fn plan(info: &MediaInfo, req: &Request) -> Plan {
    let Some(video) = &info.video else {
        let ok = info.audio.first().is_some_and(|a| DIRECT_AUDIO.contains(&a.codec.as_str()) || a.codec.starts_with("pcm_"));
        return if ok { Plan::Direct } else { Plan::AudioAac };
    };

    let audio = pick_audio(&info.audio, req.audio);
    let too_tall = req.max_height.is_some_and(|h| video.height > h);
    let too_big = match (req.max_bitrate, info.bit_rate) {
        (Some(max), Some(have)) => have > max,
        _ => false,
    };
    let copy_tag = copy_tag(video);

    let force_hls = req.mode.as_deref() == Some("hls");

    if !too_tall && !too_big && !force_hls {
        let mp4 = info.container.contains("mp4");
        let video_ok = match video.codec.as_str() {
            "h264" => copy_tag.is_some(),
            "hevc" => matches!(video.tag.as_str(), "hvc1" | "dvh1"),
            _ => false,
        };
        let audio_ok = audio.is_none_or(|a| DIRECT_AUDIO.contains(&a.codec.as_str()));
        if mp4 && video_ok && audio_ok {
            return Plan::Direct;
        }
    }

    let video_mode = match copy_tag {
        Some(tag) if !too_tall && !too_big => VideoMode::Copy { tag },
        _ => {
            let height = req.max_height.map_or(video.height, |h| video.height.min(h)).min(2160);
            let bitrate = req.max_bitrate.map_or(encode_bitrate(height), |b| (b * 8 / 10).min(encode_bitrate(height)));
            VideoMode::Encode { height, bitrate }
        }
    };
    let audio_mode = audio.map(|a| {
        let mode = if HLS_AUDIO.contains(&a.codec.as_str()) {
            AudioMode::Copy
        } else if a.channels > 2 {
            AudioMode::Aac51
        } else {
            AudioMode::Aac
        };
        (a.index, mode)
    });
    Plan::Hls(HlsPlan { video: Some(video_mode), audio: audio_mode })
}

fn pick_audio(streams: &[AudioStream], wanted: Option<u32>) -> Option<&AudioStream> {
    wanted
        .and_then(|i| streams.iter().find(|a| a.index == i))
        .or_else(|| streams.first())
}

/// Some(tag) when the video can be stream-copied into fMP4 for Apple players.
fn copy_tag(v: &VideoStream) -> Option<Option<&'static str>> {
    match v.codec.as_str() {
        // Apple decodes 8-bit 4:2:0 H.264 only (not High 10 or 4:2:2, common in anime rips).
        "h264" if !matches!(v.pix_fmt.as_str(), "" | "yuv420p" | "yuvj420p") => None,
        "h264" => Some(None),
        // Profile 5 has no HDR10 base layer, so it must be signalled as Dolby Vision.
        "hevc" if v.dv_profile == Some(5) => Some(Some("dvh1")),
        "hevc" => Some(Some("hvc1")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn video(container: &str, codec: &str, tag: &str, audio: &str) -> MediaInfo {
        MediaInfo {
            container: container.into(),
            duration: 100.0,
            bit_rate: Some(20_000_000),
            video: Some(VideoStream {
                index: 0, codec: codec.into(), tag: tag.into(), width: 3840, height: 2160,
                pix_fmt: if codec == "h264" { "yuv420p" } else { "yuv420p10le" }.into(), color_transfer: "smpte2084".into(), dv_profile: None,
            }),
            audio: vec![AudioStream { index: 1, codec: audio.into(), channels: 6, language: None, ..Default::default() }],
            ..Default::default()
        }
    }

    #[test]
    fn mp4_with_apple_codecs_plays_directly() {
        assert_eq!(plan(&video("mov,mp4,m4a", "hevc", "hvc1", "eac3"), &Request::default()), Plan::Direct);
    }

    #[test]
    fn hev1_mp4_is_repackaged_not_reencoded() {
        let p = plan(&video("mov,mp4,m4a", "hevc", "hev1", "aac"), &Request::default());
        assert_eq!(p, Plan::Hls(HlsPlan { video: Some(VideoMode::Copy { tag: Some("hvc1") }), audio: Some((1, AudioMode::Copy)) }));
    }

    #[test]
    fn mkv_truehd_copies_video_and_converts_audio_to_aac51() {
        let p = plan(&video("matroska,webm", "hevc", "", "truehd"), &Request::default());
        assert_eq!(p, Plan::Hls(HlsPlan { video: Some(VideoMode::Copy { tag: Some("hvc1") }), audio: Some((1, AudioMode::Aac51)) }));
    }

    #[test]
    fn mode_hls_repackages_a_direct_playable_file() {
        let req = Request { mode: Some("hls".into()), ..Default::default() };
        let p = plan(&video("mov,mp4,m4a", "hevc", "hvc1", "eac3"), &req);
        assert_eq!(p, Plan::Hls(HlsPlan { video: Some(VideoMode::Copy { tag: Some("hvc1") }), audio: Some((1, AudioMode::Copy)) }));
        // Audio-only files and unknown modes are unaffected.
        let mut flac = MediaInfo { container: "flac".into(), ..Default::default() };
        flac.audio.push(AudioStream { index: 0, codec: "flac".into(), channels: 2, language: None, ..Default::default() });
        assert_eq!(plan(&flac, &req), Plan::Direct);
        let other = Request { mode: Some("x".into()), ..Default::default() };
        assert_eq!(plan(&video("mov,mp4,m4a", "hevc", "hvc1", "eac3"), &other), Plan::Direct);
    }

    /// What every video gets now that the app always asks for HLS: copy what fMP4 HLS carries,
    /// encode only the rest.
    #[test]
    fn mode_hls_copies_what_it_can() {
        let req = Request { mode: Some("hls".into()), ..Default::default() };
        let hls = |container: &str, codec: &str, tag: &str, audio: &str, channels: u32| {
            let mut info = video(container, codec, tag, audio);
            info.audio[0].channels = channels;
            let Plan::Hls(p) = plan(&info, &req) else { panic!("expected HLS") };
            (p.video.unwrap(), p.audio.unwrap().1)
        };
        let hvc1 = VideoMode::Copy { tag: Some("hvc1") };
        assert_eq!(hls("mov,mp4,m4a", "h264", "avc1", "aac", 2), (VideoMode::Copy { tag: None }, AudioMode::Copy));
        assert_eq!(hls("matroska,webm", "hevc", "", "ac3", 6), (hvc1.clone(), AudioMode::Copy));
        assert_eq!(hls("matroska,webm", "hevc", "", "eac3", 6), (hvc1.clone(), AudioMode::Copy));
        assert_eq!(hls("matroska,webm", "hevc", "", "dts", 6), (hvc1.clone(), AudioMode::Aac51));
        assert_eq!(hls("matroska,webm", "hevc", "", "truehd", 8), (hvc1.clone(), AudioMode::Aac51));
        assert_eq!(hls("matroska,webm", "hevc", "", "flac", 2), (hvc1.clone(), AudioMode::Aac));
        assert_eq!(hls("mov,mp4,m4a", "h264", "avc1", "mp3", 2), (VideoMode::Copy { tag: None }, AudioMode::Aac));
        assert!(matches!(hls("avi", "mpeg4", "XVID", "mp3", 2).0, VideoMode::Encode { .. }));
    }

    #[test]
    fn ten_bit_h264_is_encoded() {
        let mut info = video("matroska,webm", "h264", "", "aac");
        info.video.as_mut().unwrap().pix_fmt = "yuv420p10le".into();
        let Plan::Hls(p) = plan(&info, &Request::default()) else { panic!("expected HLS") };
        assert!(matches!(p.video, Some(VideoMode::Encode { .. })));
        info.video.as_mut().unwrap().pix_fmt = "yuv420p".into();
        let Plan::Hls(p) = plan(&info, &Request::default()) else { panic!("expected HLS") };
        assert_eq!(p.video, Some(VideoMode::Copy { tag: None }));
    }

    #[test]
    fn unsupported_codec_or_caps_reencode() {
        let Plan::Hls(p) = plan(&video("matroska,webm", "vc1", "", "aac"), &Request::default()) else { panic!() };
        assert_eq!(p.video, Some(VideoMode::Encode { height: 2160, bitrate: 25_000_000 }));
        let req = Request { max_height: Some(720), max_bitrate: Some(4_000_000), ..Default::default() };
        let Plan::Hls(p) = plan(&video("mov,mp4", "h264", "avc1", "aac"), &req) else { panic!() };
        assert_eq!(p.video, Some(VideoMode::Encode { height: 720, bitrate: 3_200_000 }));
    }

    #[test]
    fn music() {
        let mut flac = MediaInfo { container: "flac".into(), ..Default::default() };
        flac.audio.push(AudioStream { index: 0, codec: "flac".into(), channels: 2, language: None, ..Default::default() });
        assert_eq!(plan(&flac, &Request::default()), Plan::Direct);
        flac.audio[0].codec = "vorbis".into();
        assert_eq!(plan(&flac, &Request::default()), Plan::AudioAac);
    }
}

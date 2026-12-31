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
    /// Audio the device can take beyond AAC, comma-separated: `flac` (lossless surround, Apple TV),
    /// `eac3` (Dolby Digital Plus 5.1, iPhone). Decides what DTS and TrueHD become (#Dimsum/41).
    pub audio_caps: Option<String>,
}

impl Request {
    fn can(&self, codec: &str) -> bool {
        self.audio_caps.as_deref().is_some_and(|c| c.split(',').any(|c| c.trim() == codec))
    }
}

/// The `audio_caps` values the apps send, for rebuilding a session from its id.
pub const AUDIO_CAPS: &[Option<&str>] = &[None, Some("flac,eac3"), Some("eac3")];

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
    /// 5.1 AAC, for surround that can't be copied (DTS, TrueHD, multichannel FLAC/PCM) on a
    /// device that said nothing about what else it takes.
    Aac51,
    /// Lossless FLAC with every channel (up to 7.1): Apple TV decodes it to multichannel PCM.
    /// DTS and TrueHD can't leave an Apple TV as a bitstream, so this is the best they can sound.
    Flac,
    /// Dolby Digital Plus 5.1 at 640 kbps (ffmpeg's encoder stops at 5.1).
    Eac3,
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

/// `device` tells apart players of the same output (see `MediaWorker::hls_session`). The id
/// starts with the item id, which the API checks access against.
pub fn session_id(item: i64, plan: &HlsPlan, device: &str) -> String {
    format!("{item}-{}-{device}", plan.key())
}

const DIRECT_AUDIO: &[&str] = &["aac", "ac3", "eac3", "mp3", "alac", "flac"];
const HLS_AUDIO: &[&str] = &["aac", "ac3", "eac3"];
/// Below this cap, lossless surround (~3–6 Mbps) gives way to Dolby Digital Plus.
const FLAC_MIN_BITRATE: u64 = 20_000_000;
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
    let audio_mode = audio.map(|a| (a.index, audio_mode(a, req)));
    Plan::Hls(HlsPlan { video: Some(video_mode), audio: audio_mode })
}

/// What a video's audio track becomes in HLS: copied when fMP4 HLS carries it and the device
/// plays it; lossless FLAC for lossless or DTS audio on a device that takes it; otherwise Dolby
/// Digital Plus or AAC.
fn audio_mode(a: &AudioStream, req: &Request) -> AudioMode {
    let codec = a.codec.as_str();
    let flac = req.can("flac") && req.max_bitrate.is_none_or(|b| b >= FLAC_MIN_BITRATE);
    if HLS_AUDIO.contains(&codec) {
        return AudioMode::Copy;
    }
    // A FLAC source is copied unless Apple TV can't take it as it is: 32-bit (-11821), or a
    // channel mask MP4's FLAC box can't carry (it would play as the count's default layout).
    let fits = a.bit_depth.is_none_or(|b| b <= 24) && flac_layout(a).is_none();
    if flac && codec == "flac" && a.channels <= 8 && fits {
        return AudioMode::Copy;
    }
    // Lossy DTS too: decoding it is exact, and FLAC keeps it so instead of encoding it again.
    if flac && a.channels <= 8 && (crate::probe::is_lossless(codec) || codec == "dts") {
        return AudioMode::Flac;
    }
    match a.channels {
        c if c > 2 && req.can("eac3") => AudioMode::Eac3,
        c if c > 2 => AudioMode::Aac51,
        _ => AudioMode::Aac,
    }
}

/// FLAC (in MP4 too) only knows one layout per channel count: mono, stereo, 3.0, quad, 5.0,
/// 5.1, 6.1, 7.1. ffmpeg's FLAC encoder relabels any other layout by position without remixing,
/// so 2.1's LFE would play from the center speaker and 7.0's back left from the subwoofer. Those
/// are remixed to the layout this returns first; None when the source's layout is fine (or unknown).
pub fn flac_layout(a: &AudioStream) -> Option<&'static str> {
    const FLAC: &[&str] = &["mono", "stereo", "3.0", "quad", "5.0", "5.0(side)", "5.1", "5.1(side)", "6.1", "7.1"];
    let layout = a.layout.as_deref()?;
    // "8 channels" and the like: no order to go by.
    if a.channels <= 2 || FLAC.contains(&layout) || layout.ends_with("channels") {
        return None;
    }
    Some(if a.channels <= 6 { "5.1" } else { "7.1" })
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

    /// What surround and lossless audio becomes for each kind of device (#Dimsum/41).
    #[test]
    fn audio_follows_the_device() {
        let mode = |caps: Option<&str>, codec: &str, channels: u32| {
            let mut info = video("matroska,webm", "hevc", "", codec);
            info.audio[0].channels = channels;
            let req = Request { mode: Some("hls".into()), audio_caps: caps.map(String::from), ..Default::default() };
            let Plan::Hls(p) = plan(&info, &req) else { panic!("expected HLS") };
            p.audio.unwrap().1
        };
        let tv = Some("flac,eac3");
        let phone = Some("eac3");
        // Apple TV: lossless and DTS become FLAC with every channel; FLAC is copied.
        assert_eq!(mode(tv, "dts", 8), AudioMode::Flac);
        assert_eq!(mode(tv, "truehd", 8), AudioMode::Flac);
        assert_eq!(mode(tv, "pcm_s24le", 6), AudioMode::Flac);
        assert_eq!(mode(tv, "flac", 8), AudioMode::Copy);
        // FLAC Apple TV can't take as it is gets written again.
        let flac = |bits: u32, layout: &str| {
            let mut info = video("matroska,webm", "hevc", "", "flac");
            info.audio[0].channels = 7;
            info.audio[0].bit_depth = Some(bits);
            info.audio[0].layout = Some(layout.into());
            let Plan::Hls(p) = plan(&info, &Request { mode: Some("hls".into()), audio_caps: tv.map(String::from), ..Default::default() }) else { panic!() };
            p.audio.unwrap().1
        };
        assert_eq!(flac(24, "6.1"), AudioMode::Copy);
        assert_eq!(flac(32, "6.1"), AudioMode::Flac, "32-bit FLAC doesn't decode on Apple TV");
        assert_eq!(flac(24, "7.0"), AudioMode::Flac, "a 7.0 mask would play as 6.1");
        assert_eq!(mode(tv, "eac3", 6), AudioMode::Copy);
        assert_eq!(mode(tv, "opus", 6), AudioMode::Eac3, "lossy surround stays lossy");
        assert_eq!(mode(tv, "mp3", 2), AudioMode::Aac);
        // iPhone: Dolby Digital Plus 5.1 for surround, AAC for stereo.
        assert_eq!(mode(phone, "dts", 8), AudioMode::Eac3);
        assert_eq!(mode(phone, "truehd", 6), AudioMode::Eac3);
        assert_eq!(mode(phone, "flac", 8), AudioMode::Eac3);
        assert_eq!(mode(phone, "flac", 2), AudioMode::Aac);
        // Older apps say nothing: as before.
        assert_eq!(mode(None, "dts", 6), AudioMode::Aac51);
        assert_eq!(mode(None, "flac", 2), AudioMode::Aac);
        // A capped connection gives up lossless.
        let mut info = video("matroska,webm", "hevc", "", "truehd");
        info.audio[0].channels = 8;
        let req = Request { mode: Some("hls".into()), audio_caps: tv.map(String::from), max_bitrate: Some(8_000_000), ..Default::default() };
        let Plan::Hls(p) = plan(&info, &req) else { panic!() };
        assert_eq!(p.audio.unwrap().1, AudioMode::Eac3);
        // Each output is its own session.
        let key = |caps| {
            let Plan::Hls(p) = plan(&info, &Request { mode: Some("hls".into()), audio_caps: caps, ..Default::default() }) else { panic!() };
            p.key()
        };
        assert_ne!(key(Some("flac,eac3".into())), key(Some("eac3".into())));
    }

    #[test]
    fn layouts_flac_cannot_hold_are_remixed() {
        let a = |channels: u32, layout: Option<&str>| {
            flac_layout(&AudioStream { codec: "dts".into(), channels, layout: layout.map(String::from), ..Default::default() })
        };
        assert_eq!(a(6, Some("5.1(side)")), None);
        assert_eq!(a(6, Some("5.1")), None);
        assert_eq!(a(7, Some("6.1")), None);
        assert_eq!(a(8, Some("7.1")), None);
        assert_eq!(a(2, Some("downmix")), None);
        assert_eq!(a(8, Some("8 channels")), None);
        assert_eq!(a(8, None), None);
        assert_eq!(a(3, Some("2.1")), Some("5.1"), "keeps the LFE out of the center speaker");
        assert_eq!(a(4, Some("4.0")), Some("5.1"));
        assert_eq!(a(7, Some("7.0")), Some("7.1"), "keeps back left out of the LFE");
        assert_eq!(a(7, Some("6.1(back)")), Some("7.1"));
        assert_eq!(a(8, Some("7.1(wide)")), Some("7.1"));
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

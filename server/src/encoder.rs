//! Which video encoder ffmpeg uses. Each hardware backend is a variant with its
//! own pre-input and video arguments; decoding stays on the CPU so every source
//! codec works while the GPU encodes.

use std::future::Future;
use std::path::Path;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use tokio::process::Command;

use crate::config::Ffmpeg;

const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Encoder {
    Nvenc,
    Qsv { device: String },
    Vaapi { device: String },
    VideoToolbox,
    Software,
}

impl Encoder {
    pub fn name(&self) -> &'static str {
        match self {
            Encoder::Nvenc => "nvenc",
            Encoder::Qsv { .. } => "qsv",
            Encoder::Vaapi { .. } => "vaapi",
            Encoder::VideoToolbox => "videotoolbox",
            Encoder::Software => "software",
        }
    }

    /// Arguments that go before `-i`.
    pub fn input_args(&self) -> Vec<String> {
        match self {
            Encoder::Qsv { device } if !device.is_empty() => {
                vec!["-qsv_device".into(), device.clone()]
            }
            Encoder::Vaapi { device } => vec!["-vaapi_device".into(), device.clone()],
            Encoder::Nvenc | Encoder::Qsv { .. } | Encoder::VideoToolbox | Encoder::Software => {
                vec![]
            }
        }
    }

    /// H.264 at `height` (never upscaled) and `bitrate`, with a keyframe every
    /// `gop_secs`. ffmpeg's `t` here counts from the seek point, even under -copyts.
    pub fn video_args(&self, height: u32, bitrate: u64, gop_secs: u32) -> Vec<String> {
        let scale = format!("scale=-2:'min(ih,{height})'");
        let mut args = match self {
            // Decoding stays on the CPU so every source codec works; the GPU encodes.
            Encoder::Nvenc => vec![
                "-vf".into(), format!("{scale},format=yuv420p"),
                "-c:v".into(), "h264_nvenc".into(),
                "-preset".into(), "p4".into(),
                "-forced-idr".into(), "1".into(),
            ],
            Encoder::Qsv { .. } => vec![
                "-vf".into(), format!("{scale},format=nv12"),
                "-c:v".into(), "h264_qsv".into(),
                "-preset".into(), "veryfast".into(),
                "-forced_idr".into(), "1".into(),
            ],
            Encoder::Vaapi { .. } => vec![
                "-vf".into(), format!("{scale},format=nv12,hwupload"),
                "-c:v".into(), "h264_vaapi".into(),
            ],
            Encoder::VideoToolbox => vec![
                "-vf".into(), format!("{scale},format=yuv420p"),
                "-c:v".into(), "h264_videotoolbox".into(),
                "-allow_sw".into(), "0".into(),
            ],
            Encoder::Software => vec![
                "-vf".into(), format!("{scale},format=yuv420p"),
                "-c:v".into(), "libx264".into(), "-preset".into(), "veryfast".into(),
                "-sc_threshold".into(), "0".into(),
            ],
        };
        args.extend([
            "-b:v".into(), bitrate.to_string(),
            "-maxrate".into(), bitrate.to_string(),
            "-bufsize".into(), (bitrate * 2).to_string(),
            "-force_key_frames".into(), format!("expr:gte(t,n_forced*{gop_secs})"),
        ]);
        args
    }
}

/// Hardware encoders tried in order when `hwaccel = "auto"`.
fn auto_candidates(cfg: &Ffmpeg, is_macos: bool, has_device: impl Fn(&Path) -> bool) -> Vec<Encoder> {
    if is_macos {
        return vec![Encoder::VideoToolbox];
    }

    let mut candidates = vec![Encoder::Nvenc];
    let qsv_device = cfg.qsv_device();
    if !qsv_device.is_empty() && has_device(Path::new(qsv_device)) {
        candidates.push(Encoder::Qsv { device: qsv_device.to_string() });
    }
    if !cfg.vaapi_device.is_empty() && has_device(Path::new(&cfg.vaapi_device)) {
        candidates.push(Encoder::Vaapi { device: cfg.vaapi_device.clone() });
    }
    candidates
}

/// Resolve the configured choice; "auto" keeps the first hardware encoder that
/// survives a one-second test encode.
pub async fn pick(cfg: &Ffmpeg) -> Result<Encoder> {
    pick_with(cfg, cfg!(target_os = "macos"), |p| p.exists(), |enc| async move {
        test(&cfg.ffmpeg, &enc, PROBE_TIMEOUT).await
    })
    .await
}

async fn pick_with<F, Fut>(
    cfg: &Ffmpeg,
    is_macos: bool,
    has_device: impl Fn(&Path) -> bool,
    mut probe: F,
) -> Result<Encoder>
where
    F: FnMut(Encoder) -> Fut,
    Fut: Future<Output = Result<()>>,
{
    let explicit = match cfg.hwaccel.as_str() {
        "software" => return Ok(Encoder::Software),
        "nvenc" => Some(Encoder::Nvenc),
        "qsv" => Some(Encoder::Qsv { device: cfg.qsv_device().to_string() }),
        "vaapi" => Some(Encoder::Vaapi { device: cfg.vaapi_device.clone() }),
        "videotoolbox" => Some(Encoder::VideoToolbox),
        "auto" => None,
        other => bail!(
            "unknown hwaccel {other:?} (auto | nvenc | qsv | vaapi | videotoolbox | software)"
        ),
    };

    if let Some(enc) = explicit {
        probe(enc.clone()).await?;
        return Ok(enc);
    }

    for enc in auto_candidates(cfg, is_macos, has_device) {
        match probe(enc.clone()).await {
            Ok(()) => return Ok(enc),
            Err(e) => tracing::info!("{} unusable, trying next encoder: {e:#}", enc.name()),
        }
    }
    Ok(Encoder::Software)
}

async fn test(ffmpeg: &str, enc: &Encoder, timeout: Duration) -> Result<()> {
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-v", "error", "-nostdin"])
        .args(enc.input_args())
        .args(["-f", "lavfi", "-i", "testsrc2=s=1280x720:d=1"])
        .args(enc.video_args(720, 2_000_000, 1))
        .args(["-f", "null", "-"])
        .kill_on_drop(true);

    let out = tokio::time::timeout(timeout, cmd.output())
        .await
        .map_err(|_| anyhow!("{} test encode timed out after {}s", enc.name(), timeout.as_secs()))??;
    if !out.status.success() {
        bail!(
            "{} test encode failed: {}",
            enc.name(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_input_args() {
        assert_eq!(Encoder::Nvenc.name(), "nvenc");
        assert!(Encoder::Nvenc.input_args().is_empty());

        let qsv = Encoder::Qsv { device: "/dev/dri/renderD128".into() };
        assert_eq!(qsv.name(), "qsv");
        assert_eq!(qsv.input_args(), vec!["-qsv_device", "/dev/dri/renderD128"]);

        let qsv_default = Encoder::Qsv { device: String::new() };
        assert!(qsv_default.input_args().is_empty());

        let vaapi = Encoder::Vaapi { device: "/dev/dri/renderD128".into() };
        assert_eq!(vaapi.name(), "vaapi");
        assert_eq!(vaapi.input_args(), vec!["-vaapi_device", "/dev/dri/renderD128"]);

        assert_eq!(Encoder::VideoToolbox.name(), "videotoolbox");
        assert!(Encoder::VideoToolbox.input_args().is_empty());

        assert_eq!(Encoder::Software.name(), "software");
        assert!(Encoder::Software.input_args().is_empty());
    }

    #[test]
    fn video_args_for_each_encoder() {
        let common = [
            "-b:v", "5000000",
            "-maxrate", "5000000",
            "-bufsize", "10000000",
            "-force_key_frames", "expr:gte(t,n_forced*6)",
        ];

        let nvenc = Encoder::Nvenc.video_args(1080, 5_000_000, 6);
        assert_eq!(
            nvenc,
            [
                &[
                    "-vf", "scale=-2:'min(ih,1080)',format=yuv420p",
                    "-c:v", "h264_nvenc",
                    "-preset", "p4",
                    "-forced-idr", "1",
                ][..],
                &common,
            ]
            .concat()
        );

        let qsv = Encoder::Qsv { device: "/dev/dri/renderD128".into() }
            .video_args(1080, 5_000_000, 6);
        assert_eq!(
            qsv,
            [
                &[
                    "-vf", "scale=-2:'min(ih,1080)',format=nv12",
                    "-c:v", "h264_qsv",
                    "-preset", "veryfast",
                    "-forced_idr", "1",
                ][..],
                &common,
            ]
            .concat()
        );

        let vaapi = Encoder::Vaapi { device: "/dev/dri/renderD128".into() }
            .video_args(1080, 5_000_000, 6);
        assert_eq!(
            vaapi,
            [
                &[
                    "-vf", "scale=-2:'min(ih,1080)',format=nv12,hwupload",
                    "-c:v", "h264_vaapi",
                ][..],
                &common,
            ]
            .concat()
        );

        let vt = Encoder::VideoToolbox.video_args(1080, 5_000_000, 6);
        assert_eq!(
            vt,
            [
                &[
                    "-vf", "scale=-2:'min(ih,1080)',format=yuv420p",
                    "-c:v", "h264_videotoolbox",
                    "-allow_sw", "0",
                ][..],
                &common,
            ]
            .concat()
        );

        let sw = Encoder::Software.video_args(1080, 5_000_000, 6);
        assert_eq!(
            sw,
            [
                &[
                    "-vf", "scale=-2:'min(ih,1080)',format=yuv420p",
                    "-c:v", "libx264",
                    "-preset", "veryfast",
                    "-sc_threshold", "0",
                ][..],
                &common,
            ]
            .concat()
        );
    }

    #[tokio::test]
    async fn auto_ordering_linux_probes_nvenc_qsv_vaapi_then_software() {
        let cfg = Ffmpeg::default();
        let mut tried = Vec::new();
        let chosen = pick_with(&cfg, false, |_| true, |enc| {
            tried.push(enc.name());
            async { bail!("unavailable") }
        })
        .await
        .unwrap();
        assert_eq!(tried, vec!["nvenc", "qsv", "vaapi"]);
        assert_eq!(chosen, Encoder::Software);

        let mut tried = Vec::new();
        let chosen = pick_with(&cfg, false, |_| true, |enc| {
            let name = enc.name();
            tried.push(name);
            async move {
                if name == "qsv" { Ok(()) } else { bail!("unavailable") }
            }
        })
        .await
        .unwrap();
        assert_eq!(tried, vec!["nvenc", "qsv"]);
        assert_eq!(chosen, Encoder::Qsv { device: "/dev/dri/renderD128".into() });
    }

    #[tokio::test]
    async fn auto_skips_missing_dri_device_on_linux() {
        let cfg = Ffmpeg::default();
        let mut tried = Vec::new();
        let chosen = pick_with(&cfg, false, |_| false, |enc| {
            tried.push(enc.name());
            async { bail!("no nvidia") }
        })
        .await
        .unwrap();
        assert_eq!(tried, vec!["nvenc"]);
        assert_eq!(chosen, Encoder::Software);
    }

    #[tokio::test]
    async fn auto_respects_separate_qsv_and_vaapi_devices() {
        let cfg = Ffmpeg {
            vaapi_device: "/dev/dri/renderD128".into(),
            qsv_device: Some("/dev/dri/renderD129".into()),
            ..Default::default()
        };
        let candidates = auto_candidates(&cfg, false, |p| p == Path::new("/dev/dri/renderD129"));
        assert_eq!(
            candidates,
            vec![
                Encoder::Nvenc,
                Encoder::Qsv { device: "/dev/dri/renderD129".into() },
            ]
        );
    }

    #[tokio::test]
    async fn auto_ordering_macos_probes_videotoolbox_then_software() {
        let cfg = Ffmpeg::default();
        let mut tried = Vec::new();
        let chosen = pick_with(&cfg, true, |_| false, |enc| {
            tried.push(enc.name());
            async { Ok(()) }
        })
        .await
        .unwrap();
        assert_eq!(tried, vec!["videotoolbox"]);
        assert_eq!(chosen, Encoder::VideoToolbox);

        let mut tried = Vec::new();
        let chosen = pick_with(&cfg, true, |_| false, |enc| {
            tried.push(enc.name());
            async { bail!("session failed") }
        })
        .await
        .unwrap();
        assert_eq!(tried, vec!["videotoolbox"]);
        assert_eq!(chosen, Encoder::Software);
    }

    #[tokio::test]
    async fn explicit_hwaccel_selection_and_errors() {
        let mut cfg = Ffmpeg { hwaccel: "software".into(), ..Default::default() };
        let mut probed = false;
        let chosen = pick_with(&cfg, false, |_| false, |_| {
            probed = true;
            async { Ok(()) }
        })
        .await
        .unwrap();
        assert_eq!(chosen, Encoder::Software);
        assert!(!probed);

        for (mode, expected) in [
            ("nvenc", Encoder::Nvenc),
            ("qsv", Encoder::Qsv { device: "/dev/dri/renderD128".into() }),
            ("vaapi", Encoder::Vaapi { device: "/dev/dri/renderD128".into() }),
            ("videotoolbox", Encoder::VideoToolbox),
        ] {
            cfg.hwaccel = mode.into();
            let chosen = pick_with(&cfg, false, |_| false, |_| async { Ok(()) }).await.unwrap();
            assert_eq!(chosen, expected);

            let err = pick_with(&cfg, false, |_| false, |_| async { bail!("no hw") })
                .await
                .unwrap_err();
            assert!(err.to_string().contains("no hw"));
        }

        cfg.hwaccel = "bogus".into();
        let err = pick_with(&cfg, false, |_| false, |_| async { Ok(()) }).await.unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("unknown hwaccel"));
        assert!(msg.contains("nvenc"));
        assert!(msg.contains("qsv"));
        assert!(msg.contains("videotoolbox"));
    }

    #[tokio::test]
    async fn probe_times_out_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("slow-ffmpeg");
        std::fs::write(&script, "#!/bin/sh\nsleep 5\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let err = test(
            script.to_str().unwrap(),
            &Encoder::Nvenc,
            Duration::from_millis(50),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("timed out"), "unexpected error: {err:#}");
    }
}

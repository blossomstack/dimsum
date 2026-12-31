//! Which video encoder ffmpeg uses. Adding one (NVENC, QSV, VideoToolbox) is a
//! new variant with its own arguments; nothing else changes.

use std::path::Path;

use anyhow::{Result, bail};
use tokio::process::Command;

use dimsum_core::config::Ffmpeg;

#[derive(Debug, Clone, PartialEq)]
pub enum Encoder {
    Vaapi { device: String },
    Software,
}

impl Encoder {
    pub fn name(&self) -> &'static str {
        match self {
            Encoder::Vaapi { .. } => "vaapi",
            Encoder::Software => "software",
        }
    }

    /// Arguments that go before `-i`.
    pub fn input_args(&self) -> Vec<String> {
        match self {
            Encoder::Vaapi { device } => vec!["-vaapi_device".into(), device.clone()],
            Encoder::Software => vec![],
        }
    }

    /// H.264 at `height` (never upscaled) and `bitrate`, with a keyframe every
    /// `gop_secs`. ffmpeg's `t` here counts from the seek point, even under -copyts.
    pub fn video_args(&self, height: u32, bitrate: u64, gop_secs: u32) -> Vec<String> {
        let scale = format!("scale=-2:'min(ih,{height})'");
        let mut args = match self {
            // Decoding stays on the CPU so every source codec works; the GPU encodes.
            Encoder::Vaapi { .. } => vec![
                "-vf".into(), format!("{scale},format=nv12,hwupload"),
                "-c:v".into(), "h264_vaapi".into(),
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

/// Resolve the configured choice; "auto" keeps the first hardware encoder that
/// survives a one-second test encode.
pub async fn pick(cfg: &Ffmpeg) -> Result<Encoder> {
    let vaapi = Encoder::Vaapi { device: cfg.vaapi_device.clone() };
    match cfg.hwaccel.as_str() {
        "software" => Ok(Encoder::Software),
        "vaapi" => {
            test(&cfg.ffmpeg, &vaapi).await?;
            Ok(vaapi)
        }
        "auto" => {
            if Path::new(&cfg.vaapi_device).exists() {
                match test(&cfg.ffmpeg, &vaapi).await {
                    Ok(()) => return Ok(vaapi),
                    Err(e) => tracing::info!("vaapi unusable, using software: {e:#}"),
                }
            }
            Ok(Encoder::Software)
        }
        other => bail!("unknown hwaccel {other:?} (auto | vaapi | software)"),
    }
}

async fn test(ffmpeg: &str, enc: &Encoder) -> Result<()> {
    let out = Command::new(ffmpeg)
        .args(["-hide_banner", "-v", "error"])
        .args(enc.input_args())
        .args(["-f", "lavfi", "-i", "testsrc2=s=1280x720:d=1"])
        .args(enc.video_args(720, 2_000_000, 1))
        .args(["-f", "null", "-"])
        .kill_on_drop(true)
        .output()
        .await?;
    if !out.status.success() {
        bail!("{} test encode failed: {}", enc.name(), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

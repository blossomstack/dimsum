//! Runs ffprobe; `dimsum_core::probe` reads what it prints.

use std::path::Path;

use anyhow::{Context, Result, bail};
use dimsum_core::probe::{Keyframes, MediaInfo, parse, parse_packets};
use tokio::process::Command;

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

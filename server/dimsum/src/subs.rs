//! Runs ffprobe and ffmpeg for subtitles; `dimsum_core::subs` reads what they print.

use std::path::Path;

use anyhow::{Context, Result, bail};
use dimsum_core::subs::{Subtitle, embedded, sidecars};
use tokio::process::Command;

pub async fn list(ffprobe: &str, video: &Path) -> Result<Vec<Subtitle>> {
    let out = Command::new(ffprobe)
        .args(["-v", "error", "-select_streams", "s", "-show_streams", "-print_format", "json"])
        .arg(video)
        .kill_on_drop(true)
        .output()
        .await
        .with_context(|| format!("running {ffprobe}"))?;
    if !out.status.success() {
        bail!("ffprobe failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let mut subs = embedded(&out.stdout)?;
    subs.extend(sidecars(video).into_iter().enumerate().map(|(n, (_, language, forced))| Subtitle {
        id: format!("x{n}"),
        language,
        title: None,
        forced,
    }));
    Ok(subs)
}

/// Converts subtitle `id` of `video` to WebVTT at `dest`, unless already there.
pub async fn vtt(ffmpeg: &str, video: &Path, id: &str, dest: &Path) -> Result<()> {
    if dest.exists() {
        return Ok(());
    }
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-v", "error", "-nostdin", "-y"]);
    if let Some(index) = id.strip_prefix('e').and_then(|n| n.parse::<u32>().ok()) {
        cmd.arg("-i").arg(video).args(["-map", &format!("0:{index}")]);
    } else if let Some(n) = id.strip_prefix('x').and_then(|n| n.parse::<usize>().ok()) {
        let (path, _, _) = sidecars(video).into_iter().nth(n).context("no such subtitle file")?;
        cmd.arg("-i").arg(path);
    } else {
        bail!("bad subtitle id {id}");
    }
    let tmp = dest.with_extension("part");
    let out = cmd.args(["-f", "webvtt"]).arg(&tmp).kill_on_drop(true).output().await?;
    if !out.status.success() {
        let _ = std::fs::remove_file(&tmp);
        bail!("ffmpeg subtitles failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    std::fs::rename(&tmp, dest)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn converts_srt_to_vtt() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.mkv"), "").unwrap();
        std::fs::write(dir.path().join("a.en.srt"), "1\n00:00:01,000 --> 00:00:02,500\nHello\n").unwrap();
        let dest = dir.path().join("out.vtt");
        vtt("ffmpeg", &dir.path().join("a.mkv"), "x0", &dest).await.unwrap();
        let text = std::fs::read_to_string(&dest).unwrap();
        assert!(text.starts_with("WEBVTT"), "{text}");
        assert!(text.contains("00:01.000 --> 00:02.500"), "{text}");
        assert!(text.contains("Hello"));
    }
}

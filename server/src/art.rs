//! One picture per item: a poster or cover next to the file, embedded cover
//! art, or a frame grabbed from the video.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use tokio::process::Command;

use crate::db::Item;

const NAMES: &[&str] = &["poster", "cover", "folder", "front"];
const EXTS: &[&str] = &["jpg", "jpeg", "png"];

/// A picture already on disk for this item: `<file>.jpg` or `<file>-poster.jpg`
/// beside it, then a poster/cover/folder image in its folder or the one above.
pub fn local(item: &Item) -> Option<PathBuf> {
    let path = Path::new(&item.path);
    let stem = path.file_stem()?.to_string_lossy();
    let dir = path.parent()?;
    let mut candidates = Vec::new();
    for ext in EXTS {
        candidates.push(dir.join(format!("{stem}.{ext}")));
        candidates.push(dir.join(format!("{stem}-poster.{ext}")));
    }
    for d in [Some(dir), dir.parent()].into_iter().flatten() {
        for name in NAMES {
            for ext in EXTS {
                candidates.push(d.join(format!("{name}.{ext}")));
            }
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// Make a JPEG from the file itself (embedded cover or a video frame), cached at `dest`.
pub async fn extract(ffmpeg: &str, item: &Item, dest: &Path) -> Result<()> {
    if dest.exists() {
        return Ok(());
    }
    let tmp = dest.with_extension("tmp.jpg");
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-v", "error", "-nostdin", "-y"]);
    if let Some(video) = &item.info.video {
        let at = (item.duration * 0.1).min(300.0);
        cmd.args(["-ss", &format!("{at:.1}"), "-i"]).arg(&item.path)
            .args(["-map", &format!("0:{}", video.index)]);
    } else if item.info.has_cover {
        cmd.arg("-i").arg(&item.path).args(["-map", "0:v:0"]);
    } else {
        bail!("no picture in {}", item.path);
    }
    // From video, the most typical of ~2 s of frames (skips fades and black), wide
    // enough for a TV backdrop. Covers stay small.
    let vf = if item.info.video.is_some() { "thumbnail=48,scale='min(1280,iw)':-2" } else { "scale=600:-2" };
    cmd.args(["-frames:v", "1", "-vf", vf, "-q:v", "3"]).arg(&tmp);
    let out = cmd.kill_on_drop(true).output().await?;
    if !out.status.success() || !tmp.exists() {
        bail!("ffmpeg picture failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    tokio::fs::rename(&tmp, dest).await?;
    Ok(())
}

//! Text subtitles, from inside the video or from files beside it, served as WebVTT.
//! Picture-based ones (PGS, VobSub) would need OCR, so they are left out.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tokio::process::Command;

const TEXT_CODECS: &[&str] = &["subrip", "ass", "ssa", "mov_text", "webvtt", "text"];
const SIDECAR_EXTS: &[&str] = &["srt", "vtt", "ass", "ssa"];

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Subtitle {
    /// "e<stream index>" inside the file, "x<n>" for the n-th file beside it.
    pub id: String,
    pub language: Option<String>,
    pub title: Option<String>,
    pub forced: bool,
}

#[derive(Deserialize)]
struct Raw {
    #[serde(default)]
    streams: Vec<RawStream>,
}

#[derive(Deserialize)]
struct RawStream {
    index: u32,
    codec_name: Option<String>,
    #[serde(default)]
    tags: HashMap<String, String>,
    #[serde(default)]
    disposition: HashMap<String, i64>,
}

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

fn embedded(json: &[u8]) -> Result<Vec<Subtitle>> {
    let raw: Raw = serde_json::from_slice(json)?;
    Ok(raw
        .streams
        .into_iter()
        .filter(|s| s.codec_name.as_deref().is_some_and(|c| TEXT_CODECS.contains(&c)))
        .map(|s| Subtitle {
            id: format!("e{}", s.index),
            language: s.tags.get("language").filter(|l| *l != "und").cloned(),
            title: s.tags.get("title").cloned(),
            forced: s.disposition.get("forced") == Some(&1),
        })
        .collect())
}

/// Files named like the video, e.g. `Film.srt`, `Film.en.srt`, `Film.en.forced.srt`,
/// sorted by name: (path, language, forced).
pub fn sidecars(video: &Path) -> Vec<(PathBuf, Option<String>, bool)> {
    let (Some(dir), Some(stem)) = (video.parent(), video.file_stem().and_then(|s| s.to_str())) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut found: Vec<_> = entries
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let ext = path.extension()?.to_str()?.to_lowercase();
            if !SIDECAR_EXTS.contains(&ext.as_str()) {
                return None;
            }
            let name = path.file_stem()?.to_str()?;
            let rest = name.strip_prefix(stem)?;
            if !(rest.is_empty() || rest.starts_with('.')) {
                return None;
            }
            let parts: Vec<String> = rest.split('.').filter(|p| !p.is_empty()).map(str::to_lowercase).collect();
            let forced = parts.iter().any(|p| p == "forced");
            let language = parts.into_iter().find(|p| p != "forced" && p != "sdh" && p != "cc");
            Some((path, language, forced))
        })
        .collect();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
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

    #[test]
    fn keeps_text_streams_only() {
        let json = br#"{"streams":[
          {"index":2,"codec_name":"subrip","tags":{"language":"eng","title":"SDH"}},
          {"index":3,"codec_name":"hdmv_pgs_subtitle","tags":{"language":"eng"}},
          {"index":4,"codec_name":"ass","tags":{"language":"und"},"disposition":{"forced":1}}
        ]}"#;
        let subs = embedded(json).unwrap();
        assert_eq!(subs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["e2", "e4"]);
        assert_eq!(subs[0].language.as_deref(), Some("eng"));
        assert_eq!(subs[1].language, None);
        assert!(subs[1].forced);
    }

    #[test]
    fn finds_files_beside_the_video() {
        let dir = tempfile::tempdir().unwrap();
        for f in ["Film.mkv", "Film.srt", "Film.en.forced.srt", "Film.zh.ass", "Film 2.srt", "Other.srt", "Film.nfo"] {
            std::fs::write(dir.path().join(f), "").unwrap();
        }
        let found: Vec<_> = sidecars(&dir.path().join("Film.mkv"))
            .into_iter()
            .map(|(p, l, f)| (p.file_name().unwrap().to_string_lossy().into_owned(), l, f))
            .collect();
        assert_eq!(found, [
            ("Film.en.forced.srt".into(), Some("en".into()), true),
            ("Film.srt".into(), None, false),
            ("Film.zh.ass".into(), Some("zh".into()), false),
        ]);
    }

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

//! Text subtitles, from inside the video or from files beside it, served as WebVTT.
//! Picture-based ones (PGS, VobSub) would need OCR, so they are left out.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};

const TEXT_CODECS: &[&str] = &["subrip", "ass", "ssa", "mov_text", "webvtt", "text"];
const SIDECAR_EXTS: &[&str] = &["srt", "vtt", "ass", "ssa"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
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

pub fn embedded(json: &[u8]) -> Result<Vec<Subtitle>> {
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
}

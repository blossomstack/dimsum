use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "default_listen")]
    pub listen: String,
    /// Shown in apps that find the server on the local network.
    #[serde(default = "default_name")]
    pub name: String,
    /// Announce the server on the local network (Bonjour).
    #[serde(default = "default_true")]
    pub announce: bool,
    /// Catalog database and the transcode cache live here.
    pub data_dir: PathBuf,
    #[serde(default)]
    pub ffmpeg: Ffmpeg,
    #[serde(default, rename = "library")]
    pub libraries: Vec<Library>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ffmpeg {
    #[serde(default = "default_ffmpeg")]
    pub ffmpeg: String,
    #[serde(default = "default_ffprobe")]
    pub ffprobe: String,
    /// "auto" tries each hardware encoder and falls back to software.
    #[serde(default = "default_hwaccel")]
    pub hwaccel: String,
    #[serde(default = "default_vaapi_device")]
    pub vaapi_device: String,
}

impl Default for Ffmpeg {
    fn default() -> Self {
        Self {
            ffmpeg: default_ffmpeg(),
            ffprobe: default_ffprobe(),
            hwaccel: default_hwaccel(),
            vaapi_device: default_vaapi_device(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LibraryKind {
    Movies,
    Shows,
    Music,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Library {
    pub name: String,
    pub kind: LibraryKind,
    pub path: PathBuf,
}

fn default_name() -> String {
    "Dimsum".into()
}

fn default_true() -> bool {
    true
}

fn default_listen() -> String {
    "0.0.0.0:8096".into()
}
fn default_ffmpeg() -> String {
    "ffmpeg".into()
}
fn default_ffprobe() -> String {
    "ffprobe".into()
}
fn default_hwaccel() -> String {
    "auto".into()
}
fn default_vaapi_device() -> String {
    "/dev/dri/renderD128".into()
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading {}", path.display()))?;
        let config: Config =
            toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        let mut names = std::collections::HashSet::new();
        for lib in &config.libraries {
            anyhow::ensure!(names.insert(&lib.name), "duplicate library name {:?}", lib.name);
        }
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_example() {
        let c: Config = toml::from_str(include_str!("../../dimsum.example.toml")).unwrap();
        assert_eq!(c.libraries.len(), 3);
        assert_eq!(c.libraries[2].kind, LibraryKind::Music);
        assert_eq!(c.ffmpeg.hwaccel, "auto");
    }
}

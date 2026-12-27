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
    /// The registered folders. What's in them (films, episodes, music) is worked out per file.
    #[serde(default)]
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
    /// Accepted values: "auto", "nvenc", "qsv", "vaapi", "videotoolbox", "software".
    #[serde(default = "default_hwaccel")]
    pub hwaccel: String,
    #[serde(default = "default_vaapi_device")]
    pub vaapi_device: String,
    /// Optional render device for Quick Sync; defaults to `vaapi_device`.
    #[serde(default)]
    pub qsv_device: Option<String>,
}

impl Ffmpeg {
    pub fn qsv_device(&self) -> &str {
        self.qsv_device.as_deref().unwrap_or(&self.vaapi_device)
    }
}

impl Default for Ffmpeg {
    fn default() -> Self {
        Self {
            ffmpeg: default_ffmpeg(),
            ffprobe: default_ffprobe(),
            hwaccel: default_hwaccel(),
            vaapi_device: default_vaapi_device(),
            qsv_device: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Library {
    pub name: String,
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
            serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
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
        let c: Config = serde_json::from_str(include_str!("../../dimsum.example.json")).unwrap();
        assert_eq!(c.libraries.len(), 2);
        assert_eq!(c.libraries[1].name, "Music");
        assert_eq!(c.ffmpeg.hwaccel, "auto");
        assert_eq!(c.ffmpeg.qsv_device(), "/dev/dri/renderD128");
    }

    #[test]
    fn parses_hwaccel_and_devices() {
        for mode in ["auto", "nvenc", "qsv", "vaapi", "videotoolbox", "software"] {
            let json = format!(r#"{{"data_dir": "/tmp", "ffmpeg": {{"hwaccel": "{mode}"}}}}"#);
            let c: Config = serde_json::from_str(&json).unwrap();
            assert_eq!(c.ffmpeg.hwaccel, mode);
            assert_eq!(c.ffmpeg.vaapi_device, "/dev/dri/renderD128");
            assert_eq!(c.ffmpeg.qsv_device(), "/dev/dri/renderD128");
        }

        let json = r#"{
            "data_dir": "/tmp",
            "ffmpeg": {
                "hwaccel": "qsv",
                "vaapi_device": "/dev/dri/renderD129"
            }
        }"#;
        let c: Config = serde_json::from_str(json).unwrap();
        assert_eq!(c.ffmpeg.qsv_device(), "/dev/dri/renderD129");

        let json = r#"{
            "data_dir": "/tmp",
            "ffmpeg": {
                "hwaccel": "auto",
                "vaapi_device": "/dev/dri/renderD128",
                "qsv_device": "/dev/dri/renderD129"
            }
        }"#;
        let c: Config = serde_json::from_str(json).unwrap();
        assert_eq!(c.ffmpeg.vaapi_device, "/dev/dri/renderD128");
        assert_eq!(c.ffmpeg.qsv_device(), "/dev/dri/renderD129");
    }
}

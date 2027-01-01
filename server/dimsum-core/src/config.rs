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
    /// Fetch missing album covers online (iTunes Search, MusicBrainz / Cover Art Archive).
    #[serde(default)]
    pub fetch_covers: bool,
    /// Seconds between background library rescans (`0` disables periodic rescans; startup and manual scans still run).
    #[serde(default = "default_scan_interval_secs")]
    pub scan_interval_secs: u64,
    /// Optional outbound proxy URL (`socks5h://`, `socks5://`, `http://`, `https://`) for IPTV traffic only.
    #[serde(default)]
    pub iptv_proxy: Option<String>,
    #[serde(default)]
    pub ffmpeg: Ffmpeg,
    /// The registered folders. What's in them (films, episodes, music) is worked out per file.
    #[serde(default)]
    pub libraries: Vec<Library>,
    /// The address apps should use (e.g. `https://dimsum.example`), announced on the local
    /// network as TXT `url` so apps don't build `http://<ip>:<port>` themselves.
    #[serde(default)]
    pub public_url: Option<String>,
    /// This server has moved: `/api/server` reports it, and signed-in apps switch there once
    /// their token works at the new address.
    #[serde(default)]
    pub moved_to: Option<String>,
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
fn default_scan_interval_secs() -> u64 {
    900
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
        let mut config: Config =
            serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        let mut names = std::collections::HashSet::new();
        for lib in &config.libraries {
            anyhow::ensure!(names.insert(&lib.name), "duplicate library name {:?}", lib.name);
        }
        let env_proxy = std::env::var("DIMSUM_IPTV_PROXY").ok();
        config.apply_iptv_proxy_override(env_proxy.as_deref())?;
        config.apply_url_overrides(None, None)?;
        Ok(config)
    }

    /// Normalize `public_url` and `moved_to` (empty means unset, no trailing `/`), let
    /// non-empty overrides (CLI/env) win, and check both are http(s) URLs.
    pub fn apply_url_overrides(&mut self, public_url: Option<&str>, moved_to: Option<&str>) -> Result<()> {
        for (field, over, name) in [(&mut self.public_url, public_url, "public_url"), (&mut self.moved_to, moved_to, "moved_to")] {
            let value = over.or(field.as_deref()).map(str::trim).filter(|s| !s.is_empty());
            *field = value.map(|v| normalize_url(v, name)).transpose()?;
        }
        Ok(())
    }

    /// Normalize `iptv_proxy` (dropping empty/whitespace-only values), apply an
    /// optional `DIMSUM_IPTV_PROXY` env override, and validate the resulting proxy URL.
    pub fn apply_iptv_proxy_override(&mut self, env_val: Option<&str>) -> Result<()> {
        self.iptv_proxy = self
            .iptv_proxy
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if let Some(v) = env_val.map(str::trim).filter(|s| !s.is_empty()) {
            self.iptv_proxy = Some(v.to_string());
        }
        if let Some(ref url) = self.iptv_proxy {
            validate_iptv_proxy(url)?;
        }
        Ok(())
    }
}

/// Validate that `raw` is a supported outbound proxy URL (`http://`, `https://`,
/// `socks5://`, `socks5h://`) with a host. The native IPTV client builds its proxy from it.
pub fn validate_iptv_proxy(raw: &str) -> Result<()> {
    let parsed = url::Url::parse(raw).context("invalid iptv_proxy URL")?;
    match parsed.scheme() {
        "http" | "https" | "socks5" | "socks5h" => {}
        scheme => anyhow::bail!(
            "unsupported iptv_proxy scheme {:?} (expected http, https, socks5, or socks5h)",
            scheme
        ),
    }
    anyhow::ensure!(parsed.host_str().is_some_and(|h| !h.is_empty()), "iptv_proxy URL must include a host");
    Ok(())
}

/// `scheme://host[:port]`, http(s) only, with no path, query or credentials; short enough
/// for an mDNS TXT entry.
fn normalize_url(raw: &str, name: &str) -> Result<String> {
    let u = url::Url::parse(raw).with_context(|| format!("invalid {name} URL"))?;
    anyhow::ensure!(matches!(u.scheme(), "http" | "https"), "{name} must be an http or https URL");
    anyhow::ensure!(u.host_str().is_some_and(|h| !h.is_empty()), "{name} must include a host");
    anyhow::ensure!(
        u.username().is_empty() && u.password().is_none() && u.path() == "/" && u.query().is_none() && u.fragment().is_none(),
        "{name} must be just scheme://host[:port]"
    );
    let out = u.as_str().trim_end_matches('/').to_string();
    anyhow::ensure!(out.len() <= 200, "{name} is too long");
    Ok(out)
}

/// Format a proxy URL for logs without credentials, path, or query (`scheme://host[:port]`).
pub fn redact_proxy_url(raw: &str) -> String {
    match url::Url::parse(raw) {
        Ok(u) => {
            let host = u.host_str().unwrap_or("<unknown>");
            match u.port() {
                Some(port) => format!("{}://{host}:{port}", u.scheme()),
                None => format!("{}://{host}", u.scheme()),
            }
        }
        Err(_) => "<invalid-proxy-url>".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_example() {
        let c: Config = serde_json::from_str(include_str!("../../../dimsum.example.json")).unwrap();
        assert_eq!(c.libraries.len(), 2);
        assert_eq!(c.libraries[1].name, "Music");
        assert_eq!(c.ffmpeg.hwaccel, "auto");
        assert!(!c.fetch_covers);
        assert_eq!(c.scan_interval_secs, 900);
        assert_eq!(c.iptv_proxy, None);
        assert_eq!((c.public_url, c.moved_to), (None, None));
    }

    #[test]
    fn iptv_proxy_parses_overrides_validates_and_redacts() {
        let mut cfg: Config = serde_json::from_str(r#"{"data_dir": "/data", "iptv_proxy": "  socks5h://127.0.0.1:1080  "}"#).unwrap();
        cfg.apply_iptv_proxy_override(None).unwrap();
        assert_eq!(cfg.iptv_proxy.as_deref(), Some("socks5h://127.0.0.1:1080"));

        // Empty/whitespace env override is ignored.
        cfg.apply_iptv_proxy_override(Some("   ")).unwrap();
        assert_eq!(cfg.iptv_proxy.as_deref(), Some("socks5h://127.0.0.1:1080"));

        // Non-empty env override takes precedence.
        cfg.apply_iptv_proxy_override(Some("http://user:secret@proxy.example.com:8080")).unwrap();
        assert_eq!(cfg.iptv_proxy.as_deref(), Some("http://user:secret@proxy.example.com:8080"));
        assert_eq!(
            redact_proxy_url(cfg.iptv_proxy.as_deref().unwrap()),
            "http://proxy.example.com:8080"
        );
        assert_eq!(redact_proxy_url("socks5h://u:p@10.0.0.2:1080/path?q=1"), "socks5h://10.0.0.2:1080");

        // Whitespace-only JSON value normalizes to None.
        let mut empty_cfg: Config = serde_json::from_str(r#"{"data_dir": "/data", "iptv_proxy": "   "}"#).unwrap();
        empty_cfg.apply_iptv_proxy_override(None).unwrap();
        assert_eq!(empty_cfg.iptv_proxy, None);

        // Unsupported scheme or malformed URL is rejected.
        let mut bad_cfg: Config = serde_json::from_str(r#"{"data_dir": "/data", "iptv_proxy": "ftp://proxy.local:21"}"#).unwrap();
        assert!(bad_cfg.apply_iptv_proxy_override(None).is_err());

        let mut bad_env: Config = serde_json::from_str(r#"{"data_dir": "/data"}"#).unwrap();
        assert!(bad_env.apply_iptv_proxy_override(Some("not a url")).is_err());
    }

    #[test]
    fn public_url_and_moved_to_default_off_parse_override_and_validate() {
        let mut cfg: Config = serde_json::from_str(r#"{"data_dir": "/data"}"#).unwrap();
        cfg.apply_url_overrides(None, None).unwrap();
        assert_eq!((cfg.public_url.as_deref(), cfg.moved_to.as_deref()), (None, None));

        let mut cfg: Config = serde_json::from_str(
            r#"{"data_dir": "/data", "public_url": " https://Dimsum.Example/ ", "moved_to": ""}"#,
        )
        .unwrap();
        cfg.apply_url_overrides(None, Some("  ")).unwrap();
        assert_eq!(cfg.public_url.as_deref(), Some("https://dimsum.example"));
        assert_eq!(cfg.moved_to, None, "empty means off");

        // CLI/env values win over the file.
        cfg.apply_url_overrides(Some("http://192.168.1.2:8097"), Some("https://new.example:8443/")).unwrap();
        assert_eq!(cfg.public_url.as_deref(), Some("http://192.168.1.2:8097"));
        assert_eq!(cfg.moved_to.as_deref(), Some("https://new.example:8443"));

        for bad in ["ftp://x", "not a url", "https://x/path", "https://x/?q=1", "https://u:p@x", &format!("https://{}.example", "a".repeat(200))] {
            let mut c: Config = serde_json::from_str(r#"{"data_dir": "/data"}"#).unwrap();
            assert!(c.apply_url_overrides(None, Some(bad)).is_err(), "{bad}");
            assert!(c.apply_url_overrides(Some(bad), None).is_err(), "{bad}");
        }
    }

    #[test]
    fn scan_interval_secs_defaults_and_parses() {
        let default_cfg: Config = serde_json::from_str(r#"{"data_dir": "/data"}"#).unwrap();
        assert_eq!(default_cfg.scan_interval_secs, 900);

        let custom_cfg: Config =
            serde_json::from_str(r#"{"data_dir": "/data", "scan_interval_secs": 300}"#).unwrap();
        assert_eq!(custom_cfg.scan_interval_secs, 300);

        let disabled_cfg: Config =
            serde_json::from_str(r#"{"data_dir": "/data", "scan_interval_secs": 0}"#).unwrap();
        assert_eq!(disabled_cfg.scan_interval_secs, 0);
    }
}

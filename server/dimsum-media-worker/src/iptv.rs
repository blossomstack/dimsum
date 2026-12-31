//! IPTV outbound HTTP client: optional SOCKS5/HTTP proxy, sanitized headers, manifest
//! and logo fetches.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
pub use dimsum_core::iptv::DEFAULT_IPTV_USER_AGENT;
use dimsum_core::iptv::{MAX_LOGO_BYTES, MAX_MANIFEST_BYTES, detect_image_content_type, hex_lower};
use sha2::{Digest, Sha256};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const MANIFEST_TIMEOUT: Duration = Duration::from_secs(20);
const LOGO_TIMEOUT: Duration = Duration::from_secs(10);

/// Outbound HTTP client for IPTV traffic (streams, manifests, segments, logos).
pub struct IptvClient {
    client: reqwest::Client,
    proxy_enabled: bool,
    logo_cache_dir: PathBuf,
}

impl IptvClient {
    pub fn new(proxy_url: Option<&str>, logo_cache_dir: PathBuf) -> Result<Self> {
        let mut builder = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .referer(false)
            .user_agent(DEFAULT_IPTV_USER_AGENT);
        let proxy_url = proxy_url.map(str::trim).filter(|s| !s.is_empty());
        let proxy_enabled = if let Some(url) = proxy_url {
            dimsum_core::config::validate_iptv_proxy(url)?;
            builder = builder.proxy(reqwest::Proxy::all(url).context("configuring IPTV proxy")?);
            true
        } else {
            false
        };
        let client = builder.build().context("building IPTV HTTP client")?;
        Ok(Self {
            client,
            proxy_enabled,
            logo_cache_dir,
        })
    }

    pub fn has_proxy(&self) -> bool {
        self.proxy_enabled
    }

    pub fn raw_client(&self) -> &reqwest::Client {
        &self.client
    }

    /// Build a sanitized outbound GET request for IPTV traffic (streams, manifests,
    /// segments, logos). Applies explicit `#EXTVLCOPT` `User-Agent` (defaulting to
    /// `DEFAULT_IPTV_USER_AGENT`) and explicit `#EXTVLCOPT` `Referer` only when set.
    pub fn build_request(
        &self,
        url: &str,
        user_agent: Option<&str>,
        referrer: Option<&str>,
    ) -> reqwest::RequestBuilder {
        let ua = user_agent
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_IPTV_USER_AGENT);
        let mut req = self.client.get(url).header(reqwest::header::USER_AGENT, ua);
        if let Some(ref_url) = referrer.map(str::trim).filter(|s| !s.is_empty()) {
            req = req.header(reqwest::header::REFERER, ref_url);
        }
        req
    }

    /// Fetch an upstream HLS manifest via the IPTV client (with proxy & sanitized headers),
    /// returning the final URL after redirects and the UTF-8 playlist text.
    pub async fn fetch_manifest(
        &self,
        url: &str,
        user_agent: Option<&str>,
        referrer: Option<&str>,
    ) -> Result<(reqwest::Url, String)> {
        let res = self
            .build_request(url, user_agent, referrer)
            .timeout(MANIFEST_TIMEOUT)
            .send()
            .await
            .with_context(|| format!("fetching manifest {url}"))?;
        let status = res.status();
        if !status.is_success() {
            bail!("HTTP {status} fetching manifest");
        }
        let final_url = res.url().clone();
        let bytes = read_capped_body(res, MAX_MANIFEST_BYTES).await?;
        Ok((final_url, String::from_utf8_lossy(&bytes).into_owned()))
    }

    /// Fetch a channel logo (from on-disk cache if present, else via the IPTV client
    /// with proxy & sanitized headers), returning `(bytes, content_type)`.
    pub async fn fetch_logo(
        &self,
        url: &str,
        user_agent: Option<&str>,
        referrer: Option<&str>,
    ) -> Result<(Vec<u8>, &'static str)> {
        let key = hex_lower(&Sha256::digest(url.as_bytes()));
        let cache_path = self.logo_cache_dir.join(format!("{key}.bin"));
        if let Ok(bytes) = tokio::fs::read(&cache_path).await
            && !bytes.is_empty()
        {
            let ct = detect_image_content_type(&bytes);
            return Ok((bytes, ct));
        }

        let res = self
            .build_request(url, user_agent, referrer)
            .timeout(LOGO_TIMEOUT)
            .send()
            .await
            .with_context(|| format!("fetching logo {url}"))?;
        let status = res.status();
        if !status.is_success() {
            bail!("HTTP {status} fetching logo");
        }
        let bytes = read_capped_body(res, MAX_LOGO_BYTES).await?;
        if bytes.is_empty() {
            bail!("empty logo response");
        }

        if tokio::fs::create_dir_all(&self.logo_cache_dir).await.is_ok() {
            static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
            let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let tmp_path = self
                .logo_cache_dir
                .join(format!("{key}.tmp.{}.{seq}", std::process::id()));
            if tokio::fs::write(&tmp_path, &bytes).await.is_ok() {
                let _ = tokio::fs::rename(&tmp_path, &cache_path).await;
            }
        }

        let ct = detect_image_content_type(&bytes);
        Ok((bytes, ct))
    }
}

/// Read an HTTP response body up to `max_bytes`.
pub async fn read_capped_body(mut res: reqwest::Response, max_bytes: usize) -> Result<Vec<u8>> {
    if let Some(len) = res.content_length()
        && len as usize > max_bytes
    {
        bail!("response exceeds {} MB limit", max_bytes / (1024 * 1024));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = res.chunk().await.context("reading response body")? {
        if buf.len() + chunk.len() > max_bytes {
            bail!("response exceeds {} MB limit", max_bytes / (1024 * 1024));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

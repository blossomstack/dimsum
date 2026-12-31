//! IPTV upstream traffic: the HTTP client (outbound proxy, sanitized headers), manifest
//! and logo fetches, and the periodic background refresh of sources.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use dimsum_core::db::Db;
pub use dimsum_core::iptv::DEFAULT_IPTV_USER_AGENT;
use dimsum_core::iptv::{MAX_EPG_BYTES, MAX_LOGO_BYTES, MAX_M3U_BYTES, MAX_MANIFEST_BYTES, detect_image_content_type, hex_lower, now_unix, parse_m3u, parse_xmltv};
use sha2::{Digest, Sha256};
use tokio::sync::{Semaphore, mpsc};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const M3U_TIMEOUT: Duration = Duration::from_secs(20);
const EPG_TIMEOUT: Duration = Duration::from_secs(30);
const MANIFEST_TIMEOUT: Duration = Duration::from_secs(20);
const LOGO_TIMEOUT: Duration = Duration::from_secs(10);
const WORKER_TICK: Duration = Duration::from_secs(60);
const ERROR_RETRY_COOLDOWN: Duration = Duration::from_secs(300);
const MAX_CONCURRENT_REFRESHES: usize = 4;

/// Background IPTV refresh coordinator and outbound HTTP client.
pub struct Iptv {
    db: Db,
    client: reqwest::Client,
    proxy_enabled: bool,
    logo_cache_dir: PathBuf,
    tx: mpsc::UnboundedSender<i64>,
    rx: tokio::sync::Mutex<Option<mpsc::UnboundedReceiver<i64>>>,
    in_flight: Arc<Mutex<HashSet<i64>>>,
    last_failure: Arc<Mutex<HashMap<i64, Instant>>>,
    sem: Arc<Semaphore>,
}

impl Iptv {
    pub fn new(db: Db, proxy_url: Option<&str>, logo_cache_dir: PathBuf) -> Result<Self> {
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
        let (tx, rx) = mpsc::unbounded_channel();
        Ok(Self {
            db,
            client,
            proxy_enabled,
            logo_cache_dir,
            tx,
            rx: tokio::sync::Mutex::new(Some(rx)),
            in_flight: Arc::new(Mutex::new(HashSet::new())),
            last_failure: Arc::new(Mutex::new(HashMap::new())),
            sem: Arc::new(Semaphore::new(MAX_CONCURRENT_REFRESHES)),
        })
    }

    pub fn has_proxy(&self) -> bool {
        self.proxy_enabled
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

    /// Queue an immediate background refresh for `source_id`. Non-blocking.
    pub fn trigger_refresh(&self, source_id: i64) {
        self.last_failure.lock().unwrap().remove(&source_id);
        let _ = self.tx.send(source_id);
    }

    /// Run the periodic background refresh worker.
    pub async fn run_worker(self: Arc<Self>) {
        let Some(mut rx) = self.rx.lock().await.take() else {
            return;
        };
        let mut tick = tokio::time::interval(WORKER_TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            tokio::select! {
                _ = tick.tick() => {
                    let now = now_unix();
                    match self.db.iptv_due_sources(now) {
                        Ok(sources) => {
                            for src in sources {
                                let cooled_down = self.last_failure.lock().unwrap()
                                    .get(&src.id)
                                    .is_none_or(|t| t.elapsed() >= ERROR_RETRY_COOLDOWN);
                                if cooled_down {
                                    self.spawn_refresh(src.id);
                                }
                            }
                        }
                        Err(e) => tracing::error!("failed to query due IPTV sources: {e:#}"),
                    }
                }
                maybe_id = rx.recv() => {
                    let Some(source_id) = maybe_id else { break };
                    self.spawn_refresh(source_id);
                }
            }
        }
    }

    fn spawn_refresh(self: &Arc<Self>, source_id: i64) {
        {
            let mut in_flight = self.in_flight.lock().unwrap();
            if !in_flight.insert(source_id) {
                return;
            }
        }
        let me = Arc::clone(self);
        tokio::spawn(async move {
            let _permit = me.sem.acquire().await;
            me.refresh_source_inner(source_id).await;
            me.in_flight.lock().unwrap().remove(&source_id);
        });
    }

    /// Refresh a single source immediately (used in tests).
    #[cfg(test)]
    pub async fn refresh_source(&self, source_id: i64) {
        {
            let mut in_flight = self.in_flight.lock().unwrap();
            if !in_flight.insert(source_id) {
                return;
            }
        }
        self.refresh_source_inner(source_id).await;
        self.in_flight.lock().unwrap().remove(&source_id);
    }

    async fn refresh_source_inner(&self, source_id: i64) {
        let source = match self.db.iptv_source(source_id) {
            Ok(Some(s)) if s.enabled => s,
            Ok(_) => return,
            Err(e) => {
                tracing::error!(source_id, "failed to load IPTV source: {e:#}");
                return;
            }
        };

        let now = now_unix();
        let m3u_bytes = match fetch_capped(&self.client, &source.url, M3U_TIMEOUT, MAX_M3U_BYTES).await {
            Ok(b) => b,
            Err(e) => {
                let msg = format!("{e:#}");
                tracing::warn!(source_id, name = %source.name, "IPTV playlist refresh failed: {msg}");
                let _ = self.db.iptv_record_error(source_id, &msg);
                self.last_failure.lock().unwrap().insert(source_id, Instant::now());
                return;
            }
        };

        let m3u_text = String::from_utf8_lossy(&m3u_bytes);
        let parsed = parse_m3u(&m3u_text);
        if let Err(e) = self.db.iptv_replace_channels(source_id, &parsed.channels, now) {
            let msg = format!("saving channels failed: {e:#}");
            tracing::error!(source_id, "{msg}");
            let _ = self.db.iptv_record_error(source_id, &msg);
            self.last_failure.lock().unwrap().insert(source_id, Instant::now());
            return;
        }

        let effective_epg = source
            .epg_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(parsed.epg_url.as_deref());

        let mut epg_error: Option<String> = None;
        if let Some(epg_url) = effective_epg {
            match fetch_capped(&self.client, epg_url, EPG_TIMEOUT, MAX_EPG_BYTES).await {
                Ok(epg_bytes) => match parse_xmltv(&epg_bytes, now) {
                    Ok(programs) => {
                        if let Err(e) = self.db.iptv_replace_epg(source_id, &programs) {
                            epg_error = Some(format!("EPG save failed: {e:#}"));
                        } else {
                            tracing::info!(source_id, programmes = programs.len(), "refreshed IPTV EPG");
                        }
                    }
                    Err(e) => epg_error = Some(format!("EPG parse failed: {e:#}")),
                },
                Err(e) => epg_error = Some(format!("EPG fetch failed: {e:#}")),
            }
        }

        if let Some(ref err) = epg_error {
            tracing::warn!(source_id, name = %source.name, "{err}");
        }
        let _ = self.db.iptv_mark_refreshed(source_id, now, epg_error.as_deref());
        self.last_failure.lock().unwrap().remove(&source_id);
        tracing::info!(source_id, name = %source.name, channels = parsed.channels.len(), "refreshed IPTV source");
    }
}

async fn fetch_capped(client: &reqwest::Client, url: &str, timeout: Duration, max_bytes: usize) -> Result<Vec<u8>> {
    let res = client
        .get(url)
        .timeout(timeout)
        .send()
        .await
        .with_context(|| format!("fetching {url}"))?;
    let status = res.status();
    if !status.is_success() {
        bail!("HTTP {status} fetching {url}");
    }
    read_capped_body(res, max_bytes).await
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use dimsum_core::db::Store;

    use crate::sqlite::Sqlite;

    #[tokio::test]
    async fn transient_fetch_failure_preserves_existing_channels() {
        use axum::Router;
        use axum::http::StatusCode;
        use axum::routing::get;
        use std::sync::atomic::{AtomicBool, Ordering};

        let fail = Arc::new(AtomicBool::new(false));
        let fail_flag = fail.clone();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let epg_url = format!("{base}/epg.xml");
        let m3u_body = format!(
            "#EXTM3U url-tvg=\"{epg_url}\"\n\
             #EXTINF:-1 tvg-id=\"ch1\" group-title=\"News\",Channel One\n\
             https://cdn.example.com/ch1.m3u8\n"
        );
        let now = now_unix();
        let epg_body = format!(
            "<tv><programme start=\"{}\" stop=\"{}\" channel=\"ch1\"><title>Live News</title><desc>Top stories</desc></programme></tv>",
            format_xmltv_utc(now - 600),
            format_xmltv_utc(now + 600),
        );

        let router = Router::new()
            .route(
                "/list.m3u",
                get({
                    let m3u_body = m3u_body.clone();
                    move || {
                        let fail_flag = fail_flag.clone();
                        let m3u_body = m3u_body.clone();
                        async move {
                            if fail_flag.load(Ordering::SeqCst) {
                                (StatusCode::SERVICE_UNAVAILABLE, String::from("down"))
                            } else {
                                (StatusCode::OK, m3u_body)
                            }
                        }
                    }
                }),
            )
            .route("/epg.xml", get(move || async move { (StatusCode::OK, epg_body.clone()) }));

        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let db = Arc::new(Sqlite::memory());
        let dir = tempfile::tempdir().unwrap();
        let iptv = Iptv::new(db.clone(), None, dir.path().join("logos")).unwrap();
        let src = db.create_iptv_source("Mock", &format!("{base}/list.m3u"), None, 21_600).unwrap();

        // First refresh succeeds: indexes channel + auto-discovered EPG.
        iptv.refresh_source(src.id).await;
        let s1 = db.iptv_source(src.id).unwrap().unwrap();
        assert_eq!(s1.channel_count, 1);
        assert!(s1.last_refreshed.is_some());
        assert_eq!(s1.last_error, None);
        let (chs, total) = db.iptv_channels(0, &dimsum_core::db::IptvChannelFilter::default()).unwrap();
        assert_eq!(total, 1);
        assert_eq!(chs[0].name, "Channel One");
        let epg = db.iptv_epg_now_next(now).unwrap();
        assert_eq!(epg.get(&(src.id, "ch1".into())).unwrap().0.as_ref().unwrap().title, "Live News");

        // Second refresh fails with HTTP 503: records last_error WITHOUT wiping existing channels.
        fail.store(true, Ordering::SeqCst);
        iptv.refresh_source(src.id).await;
        let s2 = db.iptv_source(src.id).unwrap().unwrap();
        assert_eq!(s2.channel_count, 1, "existing channels preserved on transient error");
        assert!(s2.last_error.as_deref().unwrap_or("").contains("503"));
    }

    fn format_xmltv_utc(unix: i64) -> String {
        let days = unix.div_euclid(86_400);
        let rem = unix.rem_euclid(86_400);
        let hour = rem / 3_600;
        let min = (rem % 3_600) / 60;
        let sec = rem % 60;
        // Inverse of days_from_civil (Howard Hinnant's civil_from_days).
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097) as u64;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
        let y = yoe as i64 + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = y + i64::from(m <= 2);
        format!("{y:04}{m:02}{d:02}{hour:02}{min:02}{sec:02} +0000")
    }

    #[tokio::test]
    async fn outbound_headers_are_sanitized() {
        use axum::Router;
        use axum::http::HeaderMap;
        use axum::routing::get;

        #[derive(Debug)]
        struct CapturedHeaders {
            ua: Option<String>,
            referer: Option<String>,
            accept_language: Option<String>,
            x_forwarded_for: Option<String>,
            x_real_ip: Option<String>,
            cookie: Option<String>,
        }

        let captured: Arc<Mutex<Vec<CapturedHeaders>>> = Arc::new(Mutex::new(Vec::new()));
        let cap = captured.clone();

        let router = Router::new().route(
            "/check",
            get(move |headers: HeaderMap| {
                let cap = cap.clone();
                async move {
                    let h = |name: &str| {
                        headers
                            .get(name)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_string)
                    };
                    cap.lock().unwrap().push(CapturedHeaders {
                        ua: h("user-agent"),
                        referer: h("referer"),
                        accept_language: h("accept-language"),
                        x_forwarded_for: h("x-forwarded-for"),
                        x_real_ip: h("x-real-ip"),
                        cookie: h("cookie"),
                    });
                    "ok"
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let dir = tempfile::tempdir().unwrap();
        let iptv = Iptv::new(Arc::new(Sqlite::memory()), None, dir.path().join("logos")).unwrap();
        let url = format!("http://{addr}/check");

        // Default request: generic VLC UA, no Referer, no tracking headers.
        let r1 = iptv.build_request(&url, None, None).send().await.unwrap();
        assert!(r1.status().is_success());

        // Custom #EXTVLCOPT UA & Referer are honored.
        let r2 = iptv
            .build_request(&url, Some("MyPlayer/2.0"), Some("https://ref.example.com/live"))
            .send()
            .await
            .unwrap();
        assert!(r2.status().is_success());

        let rows = captured.lock().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].ua.as_deref(), Some(DEFAULT_IPTV_USER_AGENT));
        assert_eq!(rows[0].referer, None);
        assert_eq!(rows[0].accept_language, None, "no Accept-Language");
        assert_eq!(rows[0].x_forwarded_for, None, "no X-Forwarded-For");
        assert_eq!(rows[0].x_real_ip, None, "no X-Real-IP");
        assert_eq!(rows[0].cookie, None, "no Cookie");

        assert_eq!(rows[1].ua.as_deref(), Some("MyPlayer/2.0"));
        assert_eq!(rows[1].referer.as_deref(), Some("https://ref.example.com/live"));
        assert_eq!(rows[1].accept_language, None);
        assert_eq!(rows[1].x_forwarded_for, None);
        assert_eq!(rows[1].x_real_ip, None);
        assert_eq!(rows[1].cookie, None);
    }
}

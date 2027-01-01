//! Background IPTV playlist & EPG refresh coordinator for `dimsum-media-worker` when
//! backed by Postgres.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use dimsum_core::db::Db;
use dimsum_core::iptv::{MAX_EPG_BYTES, MAX_M3U_BYTES, now_unix, parse_m3u, parse_xmltv};
use tokio::sync::{Semaphore, mpsc};

use crate::iptv::{IptvClient, read_capped_body};

const M3U_TIMEOUT: Duration = Duration::from_secs(20);
const EPG_TIMEOUT: Duration = Duration::from_secs(30);
const WORKER_TICK: Duration = Duration::from_secs(60);
const ERROR_RETRY_COOLDOWN: Duration = Duration::from_secs(300);
const MAX_CONCURRENT_REFRESHES: usize = 4;

pub struct IptvWorker {
    db: Db,
    client: Arc<IptvClient>,
    tx: mpsc::UnboundedSender<i64>,
    rx: tokio::sync::Mutex<Option<mpsc::UnboundedReceiver<i64>>>,
    in_flight: Arc<Mutex<HashSet<i64>>>,
    last_failure: Arc<Mutex<HashMap<i64, Instant>>>,
    sem: Arc<Semaphore>,
}

impl IptvWorker {
    pub fn new(db: Db, client: Arc<IptvClient>) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self {
            db,
            client,
            tx,
            rx: tokio::sync::Mutex::new(Some(rx)),
            in_flight: Arc::new(Mutex::new(HashSet::new())),
            last_failure: Arc::new(Mutex::new(HashMap::new())),
            sem: Arc::new(Semaphore::new(MAX_CONCURRENT_REFRESHES)),
        }
    }

    pub fn trigger_refresh(&self, source_id: i64) {
        self.last_failure.lock().unwrap().remove(&source_id);
        let _ = self.tx.send(source_id);
    }

    pub fn trigger_all(&self) {
        match self.db.iptv_sources() {
            Ok(sources) => {
                for src in sources.into_iter().filter(|s| s.enabled) {
                    self.trigger_refresh(src.id);
                }
            }
            Err(e) => tracing::error!("failed to list IPTV sources for refresh: {e:#}"),
        }
    }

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
        let m3u_bytes = match fetch_capped(self.client.raw_client(), &source.url, M3U_TIMEOUT, MAX_M3U_BYTES).await {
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
            match fetch_capped(self.client.raw_client(), epg_url, EPG_TIMEOUT, MAX_EPG_BYTES).await {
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

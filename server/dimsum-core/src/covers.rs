//! Background album cover lookup for tracks missing local or embedded art.
//!
//! Lookups run strictly on a single gently rate-limited background worker
//! (<= 1 req/s) so `/api/items/{id}/image` never blocks on external HTTP calls
//! and scanning a large music library never stalls or hammers upstream APIs.
//!
//! Queries iTunes Search first (strong CJK/Mandopop coverage), then falls back
//! to MusicBrainz + Cover Art Archive. Fetched images and negative lookups
//! (misses) are cached on disk under `data_dir/cache/albums/` keyed by
//! `(album_artist, album)`.

use std::collections::{HashSet, VecDeque};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use axum::http::StatusCode;
use regex::Regex;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::db::Item;
use crate::outbound::Outbound;

/// What lookups say they are (MusicBrainz asks for a contact).
pub const USER_AGENT: &str = concat!("dimsum/", env!("CARGO_PKG_VERSION"), " (https://github.com/blossomstack/dimsum)");
const DEFAULT_ITUNES_BASE: &str = "https://itunes.apple.com";
const DEFAULT_MB_BASE: &str = "https://musicbrainz.org";
const DEFAULT_CAA_BASE: &str = "https://coverartarchive.org";
const DEFAULT_MISS_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
const DEFAULT_JOB_INTERVAL: Duration = Duration::from_secs(1);
const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;
const IMAGE_EXTS: &[&str] = &["jpg", "png", "webp"];

#[derive(Debug, Clone)]
struct CoverJob {
    key: String,
    artist: Option<String>,
    album: String,
    year: Option<i64>,
}

#[derive(Default)]
struct QueueState {
    pending: VecDeque<CoverJob>,
    /// Album keys currently queued or being fetched by the background worker.
    active: HashSet<String>,
}

pub struct Covers {
    dir: PathBuf,
    client: Arc<dyn Outbound>,
    itunes_base: String,
    mb_base: String,
    caa_base: String,
    miss_ttl: Duration,
    job_interval: Duration,
    mb_last: tokio::sync::Mutex<Option<tokio::time::Instant>>,
    queue: std::sync::Mutex<QueueState>,
    notify: tokio::sync::Notify,
}

impl Covers {
    pub fn new(dir: PathBuf, client: Arc<dyn Outbound>) -> Result<Self> {
        Self::with_options(
            dir,
            client,
            DEFAULT_ITUNES_BASE.into(),
            DEFAULT_MB_BASE.into(),
            DEFAULT_CAA_BASE.into(),
            DEFAULT_MISS_TTL,
            DEFAULT_JOB_INTERVAL,
        )
    }

    pub fn with_options(
        dir: PathBuf,
        client: Arc<dyn Outbound>,
        itunes_base: String,
        mb_base: String,
        caa_base: String,
        miss_ttl: Duration,
        job_interval: Duration,
    ) -> Result<Self> {
        Ok(Self {
            dir,
            client,
            itunes_base,
            mb_base,
            caa_base,
            miss_ttl,
            job_interval,
            mb_last: tokio::sync::Mutex::new(None),
            queue: std::sync::Mutex::new(QueueState::default()),
            notify: tokio::sync::Notify::new(),
        })
    }

    /// Return the already-cached cover image path on disk without doing any
    /// network I/O. Safe to call on the `/api/items/{id}/image` hot path.
    pub fn cached(&self, item: &Item) -> Option<PathBuf> {
        let album = item.album.as_deref().map(str::trim).filter(|s| !s.is_empty())?;
        let key = album_key(item.album_artist.as_deref(), album);
        self.cached_image(&key)
    }

    /// Non-blocking: queue a track's album for background cover lookup if it is
    /// not already cached, not a fresh miss, and not already queued/in-flight.
    /// Returns `true` if a new job was enqueued.
    pub fn enqueue(&self, item: &Item) -> bool {
        let Some(album) = item.album.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        let search_artist = item
            .album_artist
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| item.artist.as_deref().map(str::trim).filter(|s| !s.is_empty()));
        self.enqueue_album(item.album_artist.as_deref(), search_artist, album, item.year)
    }

    /// Non-blocking: queue an album by `(album_artist, album)` for background
    /// cover lookup. Deduplicated across queued and in-flight jobs.
    pub fn enqueue_album(
        &self,
        album_artist: Option<&str>,
        search_artist: Option<&str>,
        album: &str,
        year: Option<i64>,
    ) -> bool {
        let album = album.trim();
        if album.is_empty() {
            return false;
        }
        let key = album_key(album_artist, album);
        if self.cached_image(&key).is_some() || self.is_fresh_miss(&key, now_unix()) {
            return false;
        }
        let mut q = self.queue.lock().unwrap();
        if !q.active.insert(key.clone()) {
            return false;
        }
        q.pending.push_back(CoverJob {
            key,
            artist: search_artist.map(str::trim).filter(|s| !s.is_empty()).map(Into::into),
            album: album.into(),
            year,
        });
        drop(q);
        self.notify.notify_one();
        true
    }

    /// Run the single gently rate-limited background worker loop. Processes
    /// queued album lookups one at a time at `<= 1 / job_interval`.
    pub async fn run_worker(&self) {
        let mut last_run: Option<tokio::time::Instant> = None;
        loop {
            let job = loop {
                let notified = self.notify.notified();
                if let Some(job) = self.pop_next() {
                    break job;
                }
                notified.await;
            };
            if !self.job_interval.is_zero()
                && let Some(prev) = last_run
            {
                let elapsed = prev.elapsed();
                if elapsed < self.job_interval {
                    tokio::time::sleep(self.job_interval - elapsed).await;
                }
            }
            last_run = Some(tokio::time::Instant::now());
            self.process_job(&job).await;
            self.finish_job(&job.key);
        }
    }

    /// Remove any cached cover image and negative-cache marker for this album.
    /// Returns `true` if at least one cached file was removed.
    pub fn clear(&self, album_artist: Option<&str>, album: &str) -> Result<bool> {
        let key = album_key(album_artist, album);
        let mut removed = false;
        for ext in IMAGE_EXTS {
            let p = self.dir.join(format!("{key}.{ext}"));
            if remove_if_exists(&p)? {
                removed = true;
            }
        }
        if remove_if_exists(&self.miss_path(&key))? {
            removed = true;
        }
        Ok(removed)
    }

    fn pop_next(&self) -> Option<CoverJob> {
        self.queue.lock().unwrap().pending.pop_front()
    }

    fn finish_job(&self, key: &str) {
        self.queue.lock().unwrap().active.remove(key);
    }

    async fn process_job(&self, job: &CoverJob) {
        // Re-check disk cache right before hitting the network.
        if self.cached_image(&job.key).is_some() || self.is_fresh_miss(&job.key, now_unix()) {
            return;
        }

        let query = AlbumQuery {
            artist: job.artist.as_deref(),
            album: &job.album,
            year: job.year,
        };

        let mut any_error = false;
        let fetched = match self.fetch_itunes(&query).await {
            Ok(Some(img)) => Some(img),
            Ok(None) => None,
            Err(e) => {
                tracing::debug!(album = %job.album, artist = ?job.artist, "iTunes cover lookup failed: {e:#}");
                any_error = true;
                None
            }
        };

        let fetched = match fetched {
            Some(img) => Some(img),
            None => match self.fetch_musicbrainz(&query).await {
                Ok(Some(img)) => Some(img),
                Ok(None) => None,
                Err(e) => {
                    tracing::debug!(album = %job.album, artist = ?job.artist, "MusicBrainz cover lookup failed: {e:#}");
                    any_error = true;
                    None
                }
            },
        };

        match fetched {
            Some((bytes, ext)) => match self.write_image(&job.key, &bytes, ext) {
                Ok(_) => tracing::info!(album = %job.album, artist = ?job.artist, "cached album cover"),
                Err(e) => tracing::warn!(album = %job.album, artist = ?job.artist, "failed to write album cover cache: {e:#}"),
            },
            None => {
                // Only cache a negative result when lookups completed without
                // transient transport/server errors.
                if !any_error
                    && let Err(e) = self.write_miss(&job.key, now_unix())
                {
                    tracing::warn!(album = %job.album, artist = ?job.artist, "failed to write album cover miss cache: {e:#}");
                }
            }
        }
    }

    fn cached_image(&self, key: &str) -> Option<PathBuf> {
        for ext in IMAGE_EXTS {
            let p = self.dir.join(format!("{key}.{ext}"));
            if p.is_file() {
                return Some(p);
            }
        }
        None
    }

    fn miss_path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.miss"))
    }

    fn is_fresh_miss(&self, key: &str, now: u64) -> bool {
        let path = self.miss_path(key);
        let Ok(text) = std::fs::read_to_string(&path) else {
            return false;
        };
        let Ok(ts) = text.trim().parse::<u64>() else {
            let _ = std::fs::remove_file(&path);
            return false;
        };
        if now.saturating_sub(ts) < self.miss_ttl.as_secs() {
            true
        } else {
            let _ = std::fs::remove_file(&path);
            false
        }
    }

    fn write_miss(&self, key: &str, now: u64) -> Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let path = self.miss_path(key);
        let tmp = temp_path(&self.dir, key, "miss");
        std::fs::write(&tmp, now.to_string())?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    fn write_image(&self, key: &str, bytes: &[u8], ext: &str) -> Result<PathBuf> {
        std::fs::create_dir_all(&self.dir)?;
        let dest = self.dir.join(format!("{key}.{ext}"));
        let tmp = temp_path(&self.dir, key, ext);
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, &dest)?;
        let _ = std::fs::remove_file(self.miss_path(key));
        Ok(dest)
    }

    async fn fetch_itunes(&self, query: &AlbumQuery<'_>) -> Result<Option<(Vec<u8>, &'static str)>> {
        let artist = query.artist.filter(|a| !is_various_artists(a));
        let variants = album_search_variants(query.album);
        let countries = itunes_countries(query);
        let url = format!("{}/search", self.itunes_base.trim_end_matches('/'));

        let mut last_err: Option<anyhow::Error> = None;
        let mut any_ok = false;

        for (ci, country) in countries.iter().enumerate() {
            // Try all variants on the primary storefront; on a fallback storefront
            // only try the primary cleaned title to keep latency bounded.
            let variant_slice = if ci == 0 { variants.as_slice() } else { &variants[..1] };
            for album_term in variant_slice {
                let term = match artist {
                    Some(a) => format!("{a} {album_term}"),
                    None => album_term.clone(),
                };
                let mut params: Vec<(&str, &str)> = vec![
                    ("entity", "album"),
                    ("limit", "10"),
                    ("term", term.as_str()),
                ];
                if let Some(c) = country {
                    params.push(("country", c));
                }
                let body: ItunesResponse = match self.get_json(&url, &params, &[]).await {
                    Ok(b) => b,
                    Err(e) => {
                        last_err = Some(e);
                        continue;
                    }
                };
                any_ok = true;

                let mut scored: Vec<(f32, String)> = body
                    .results
                    .into_iter()
                    .filter_map(|r| {
                        let art_url = r.artwork_url_100?;
                        let cand = Candidate {
                            artist: r.artist_name.as_deref().unwrap_or(""),
                            album: r.collection_name.as_deref().unwrap_or(""),
                            year: parse_year(r.release_date.as_deref()),
                        };
                        let score = score_match(query, &cand)?;
                        Some((score, upgrade_itunes_artwork(&art_url)))
                    })
                    .collect();
                scored.sort_by(|a, b| b.0.total_cmp(&a.0));

                for (_, art_url) in scored.into_iter().take(2) {
                    if let Ok(Some(img)) = self.download_image(&art_url).await {
                        return Ok(Some(img));
                    }
                }
            }
        }

        if any_ok {
            Ok(None)
        } else if let Some(err) = last_err {
            Err(err)
        } else {
            Ok(None)
        }
    }

    async fn fetch_musicbrainz(&self, query: &AlbumQuery<'_>) -> Result<Option<(Vec<u8>, &'static str)>> {
        self.wait_mb_rate_limit().await;

        let cleaned_album = clean_album_title(query.album);
        let lucene = match query.artist.filter(|a| !is_various_artists(a)) {
            Some(artist) => format!(
                "releasegroup:\"{}\" AND artist:\"{}\"",
                escape_lucene(&cleaned_album),
                escape_lucene(artist)
            ),
            None => format!("releasegroup:\"{}\"", escape_lucene(&cleaned_album)),
        };
        let url = format!("{}/ws/2/release-group/", self.mb_base.trim_end_matches('/'));
        let body: MbResponse = self
            .get_json(&url, &[("query", lucene.as_str()), ("fmt", "json"), ("limit", "5")], &[("accept", "application/json")])
            .await?;

        let mut scored: Vec<(f32, String)> = body
            .release_groups
            .into_iter()
            .filter_map(|rg| {
                let artist = rg
                    .artist_credit
                    .iter()
                    .filter_map(|c| c.name.as_deref().or_else(|| c.artist.as_ref().map(|a| a.name.as_str())))
                    .collect::<Vec<_>>()
                    .join(" ");
                let cand = Candidate {
                    artist: &artist,
                    album: &rg.title,
                    year: parse_year(rg.first_release_date.as_deref()),
                };
                let score = score_match(query, &cand)?;
                Some((score, rg.id))
            })
            .collect();
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));

        for (_, mbid) in scored.into_iter().take(2) {
            let art_url = format!("{}/release-group/{mbid}/front-500", self.caa_base.trim_end_matches('/'));
            match self.download_image(&art_url).await {
                Ok(Some(img)) => return Ok(Some(img)),
                Ok(None) => continue,
                Err(e) => {
                    tracing::debug!(mbid, "CAA cover download failed: {e:#}");
                    continue;
                }
            }
        }
        Ok(None)
    }

    async fn wait_mb_rate_limit(&self) {
        if self.job_interval.is_zero() {
            return;
        }
        let mut last = self.mb_last.lock().await;
        if let Some(prev) = *last {
            let elapsed = prev.elapsed();
            if elapsed < self.job_interval {
                tokio::time::sleep(self.job_interval - elapsed).await;
            }
        }
        *last = Some(tokio::time::Instant::now());
    }

    /// GET `url` with `query` and decode the JSON it answers.
    async fn get_json<T: serde::de::DeserializeOwned>(&self, url: &str, query: &[(&str, &str)], headers: &[(&str, &str)]) -> Result<T> {
        let url = url::Url::parse_with_params(url, query)?;
        let resp = self.client.get(url.as_str(), headers).await?.error_for_status()?;
        Ok(serde_json::from_slice(&resp.body)?)
    }

    async fn download_image(&self, url: &str) -> Result<Option<(Vec<u8>, &'static str)>> {
        let resp = self.client.get(url, &[]).await?;
        if resp.status == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let bytes = resp.error_for_status()?.body;
        if bytes.len() > MAX_IMAGE_BYTES {
            return Ok(None);
        }
        let Some(ext) = detect_image_ext(&bytes) else {
            return Ok(None);
        };
        Ok(Some((bytes, ext)))
    }

    /// Runs every queued lookup now, for tests.
    #[doc(hidden)]
    pub async fn drain_once(&self) -> usize {
        let mut count = 0;
        while let Some(job) = self.pop_next() {
            self.process_job(&job).await;
            self.finish_job(&job.key);
            count += 1;
        }
        count
    }
}

/// Deterministic cache key for an album, matching `albums::group` normalization.
pub fn album_key(album_artist: Option<&str>, album: &str) -> String {
    let artist = album_artist.unwrap_or("").trim().to_lowercase();
    let album = album.trim().to_lowercase();
    let mut hasher = Sha256::new();
    hasher.update(artist.as_bytes());
    hasher.update(b"\0");
    hasher.update(album.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// Upgrade an iTunes `artworkUrl100` URL to 600x600.
pub fn upgrade_itunes_artwork(url: &str) -> String {
    if let Some(pos) = url.rfind("100x100bb") {
        let mut out = String::with_capacity(url.len());
        out.push_str(&url[..pos]);
        out.push_str("600x600bb");
        out.push_str(&url[pos + "100x100bb".len()..]);
        out
    } else {
        url.to_string()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct AlbumQuery<'a> {
    pub artist: Option<&'a str>,
    pub album: &'a str,
    pub year: Option<i64>,
}

#[derive(Debug, Clone, Copy)]
pub struct Candidate<'a> {
    pub artist: &'a str,
    pub album: &'a str,
    pub year: Option<i64>,
}

/// Score a candidate album against the query. Returns `None` if the candidate
/// is not a reasonable match.
pub fn score_match(query: &AlbumQuery<'_>, cand: &Candidate<'_>) -> Option<f32> {
    let album_sim = text_similarity(query.album, cand.album);
    let various = query.artist.is_none_or(is_various_artists);
    let q_artist = query.artist.unwrap_or("");
    let artist_sim = if various {
        1.0
    } else {
        text_similarity(q_artist, cand.artist)
    };

    let year_diff = match (query.year, cand.year) {
        (Some(qy), Some(cy)) => Some((qy - cy).abs()),
        _ => None,
    };
    let year_bonus = match year_diff {
        Some(0 | 1) => 0.15,
        Some(d) if d > 3 => -0.15,
        _ => 0.0,
    };

    let standard_ok = album_sim >= 0.55 && (various || artist_sim >= 0.45);
    // Simplified vs Traditional Chinese short titles (e.g. 风筝 vs 風箏) may
    // share zero code points even when the artist and release year match.
    let cjk_year_ok = !various
        && has_cjk(query.album)
        && has_cjk(cand.album)
        && artist_sim >= 0.55
        && matches!(year_diff, Some(0 | 1));
    // CJK artists are often returned in Romanized/English form (e.g. "孙燕姿" vs
    // "Stefanie Sun" / "Yanzi Sun") or Traditional Chinese with low char overlap
    // (e.g. "张学友" vs "張學友"). Accept high-confidence album + year matches.
    let cjk_artist_alias_ok = !various
        && (has_cjk(q_artist) || has_cjk(cand.artist))
        && matches!(year_diff, Some(0 | 1))
        && (album_sim >= 0.80
            || (has_cjk(query.album) && has_cjk(cand.album) && album_sim >= 0.30));

    if !standard_ok && !cjk_year_ok && !cjk_artist_alias_ok {
        return None;
    }

    Some(album_sim * 0.6 + artist_sim * 0.4 + year_bonus)
}

fn text_similarity(a: &str, b: &str) -> f32 {
    let na = normalize(a);
    let nb = normalize(b);
    if na.is_empty() || nb.is_empty() {
        return 0.0;
    }
    if na == nb {
        return 1.0;
    }
    if let Some(sim) = containment_sim(&na, &nb) {
        return sim;
    }
    // Try stripping a leading English article ("the ") so e.g. "The Stefanie"
    // matches "孫燕姿Stefanie同名專輯".
    let sa = strip_leading_the(&na);
    let sb = strip_leading_the(&nb);
    if (sa != na || sb != nb)
        && let Some(sim) = containment_sim(sa, sb)
    {
        return sim;
    }

    let word_sim = dice_words(&na, &nb);
    if has_cjk(&na) || has_cjk(&nb) {
        word_sim.max(dice_chars(&na, &nb))
    } else {
        word_sim
    }
}

fn containment_sim(a: &str, b: &str) -> Option<f32> {
    if a.is_empty() || b.is_empty() {
        return None;
    }
    if a == b {
        return Some(1.0);
    }
    if a.contains(b) || b.contains(a) {
        let ca = a.chars().count() as f32;
        let cb = b.chars().count() as f32;
        return Some(0.75 + 0.2 * (ca.min(cb) / ca.max(cb)));
    }
    None
}

fn strip_leading_the(s: &str) -> &str {
    s.strip_prefix("the ").filter(|rest| rest.chars().count() >= 3).unwrap_or(s)
}

/// Clean an album title for search and matching by stripping bracketed
/// editions (`(...)`, `[...]`, `（...）`, `【...】`) and trailing disc/CD
/// markers (`_CD1`, `CD 2`, `Disc 1`, `Disk 2`, etc.).
pub fn clean_album_title(s: &str) -> String {
    let no_brackets = strip_brackets(s);
    let base = if no_brackets.trim().is_empty() { s } else { &no_brackets };
    let no_disc = strip_disc_suffix(base);
    let cleaned = no_disc.trim_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '_' | '–' | '—' | ':'));
    if cleaned.is_empty() {
        s.trim().to_string()
    } else {
        cleaned.to_string()
    }
}

fn strip_disc_suffix(s: &str) -> &str {
    static RE_SEP: OnceLock<Regex> = OnceLock::new();
    static RE_NON_ASCII: OnceLock<Regex> = OnceLock::new();
    let re_sep = RE_SEP.get_or_init(|| {
        Regex::new(r"(?i)(?:[\s_\-\.]+)(?:cd|disc|disk)[\s_\-\.]*\d+\s*$").expect("valid regex")
    });
    let re_non_ascii = RE_NON_ASCII.get_or_init(|| {
        Regex::new(r"(?i)([^\x00-\x7F])(?:cd|disc|disk)[\s_\-\.]*\d+\s*$").expect("valid regex")
    });
    let trimmed = s.trim_end();
    if let Some(m) = re_sep.find(trimmed)
        && !trimmed[..m.start()].trim().is_empty()
    {
        return &trimmed[..m.start()];
    }
    if let Some(caps) = re_non_ascii.captures(trimmed)
        && let Some(keep) = caps.get(1)
        && !trimmed[..keep.end()].trim().is_empty()
    {
        return &trimmed[..keep.end()];
    }
    trimmed
}

/// Build ordered album search terms: primary cleaned title first, plus at most
/// one simplified fallback for bilingual titles (Latin + CJK) or leading "The ".
fn album_search_variants(album: &str) -> Vec<String> {
    let cleaned = clean_album_title(album);
    let mut variants = vec![cleaned.clone()];

    // Bilingual title (e.g. "My story,your song经典全纪录"): iTunes often indexes
    // only the English portion or uses Traditional Chinese for the CJK portion.
    if has_cjk(&cleaned) && cleaned.chars().any(|c| c.is_ascii_alphabetic()) {
        let latin: String = cleaned
            .chars()
            .map(|c| if c.is_ascii() { c } else { ' ' })
            .collect();
        let latin = latin.split_whitespace().collect::<Vec<_>>().join(" ");
        let latin = latin.trim_matches(|c: char| !c.is_ascii_alphanumeric()).to_string();
        if latin.chars().filter(|c| c.is_ascii_alphanumeric()).count() >= 4
            && !variants.iter().any(|v| v.eq_ignore_ascii_case(&latin))
        {
            variants.push(latin);
            return variants;
        }
    }

    // Leading "The " (e.g. "The Stefanie" -> "Stefanie" for "孫燕姿Stefanie同名專輯").
    if let Some(rest) = cleaned
        .strip_prefix("The ")
        .or_else(|| cleaned.strip_prefix("the "))
        .or_else(|| cleaned.strip_prefix("THE "))
        .map(str::trim)
        .filter(|r| r.chars().count() >= 3)
        && !variants.iter().any(|v| v.eq_ignore_ascii_case(rest))
    {
        variants.push(rest.to_string());
    }

    variants
}

fn itunes_countries(query: &AlbumQuery<'_>) -> &'static [Option<&'static str>] {
    let kana = has_kana(query.album) || query.artist.is_some_and(has_kana);
    let hangul = has_hangul(query.album) || query.artist.is_some_and(has_hangul);
    let cjk = has_cjk(query.album) || query.artist.is_some_and(has_cjk);

    if kana {
        &[Some("JP"), None]
    } else if hangul {
        &[Some("KR"), None]
    } else if cjk {
        &[Some("TW"), None]
    } else {
        &[None]
    }
}

fn normalize(s: &str) -> String {
    let cleaned = clean_album_title(s);
    let mut out = String::with_capacity(cleaned.len());
    let mut prev_space = true;
    for ch in cleaned.chars().flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() {
            out.push(ch);
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim().to_string()
}

/// Remove parenthetical / bracketed suffixes like "(Remastered)" or "[Deluxe]".
fn strip_brackets(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth: u32 = 0;
    for ch in s.chars() {
        match ch {
            '(' | '[' | '（' | '【' => depth += 1,
            ')' | ']' | '）' | '】' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out
}

fn dice_words(a: &str, b: &str) -> f32 {
    let wa: HashSet<&str> = a.split_whitespace().collect();
    let wb: HashSet<&str> = b.split_whitespace().collect();
    if wa.is_empty() || wb.is_empty() {
        return 0.0;
    }
    let common = wa.intersection(&wb).count() as f32;
    (2.0 * common) / (wa.len() + wb.len()) as f32
}

fn dice_chars(a: &str, b: &str) -> f32 {
    let ca: HashSet<char> = a.chars().filter(|c| !c.is_whitespace()).collect();
    let cb: HashSet<char> = b.chars().filter(|c| !c.is_whitespace()).collect();
    if ca.is_empty() || cb.is_empty() {
        return 0.0;
    }
    let common = ca.intersection(&cb).count() as f32;
    (2.0 * common) / (ca.len() + cb.len()) as f32
}

fn has_kana(s: &str) -> bool {
    s.chars().any(|c| matches!(c as u32, 0x3040..=0x30FF))
}

fn has_hangul(s: &str) -> bool {
    s.chars().any(|c| matches!(c as u32, 0xAC00..=0xD7AF))
}

fn has_cjk(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c as u32,
            0x3040..=0x30FF // Hiragana & Katakana
            | 0x3400..=0x4DBF // CJK Unified Ideographs Extension A
            | 0x4E00..=0x9FFF // CJK Unified Ideographs
            | 0xAC00..=0xD7AF // Hangul Syllables
            | 0xF900..=0xFAFF // CJK Compatibility Ideographs
        )
    })
}

fn is_various_artists(s: &str) -> bool {
    let lower = s.trim().to_lowercase();
    lower.is_empty() || lower == "various artists" || lower == "various" || lower == "va"
}

fn parse_year(s: Option<&str>) -> Option<i64> {
    s?.get(..4)?.parse().ok()
}

fn escape_lucene(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(ch, '\\' | '"') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn detect_image_ext(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() < 12 {
        return None;
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("png")
    } else if &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn temp_path(dir: &Path, key: &str, ext: &str) -> PathBuf {
    static NONCE: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nonce = *NONCE.get_or_init(|| {
        let mut buf = [0u8; 8];
        let _ = getrandom::fill(&mut buf);
        u64::from_le_bytes(buf)
    });
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    dir.join(format!("{key}.tmp-{nonce:x}-{n}.{ext}"))
}

fn remove_if_exists(path: &Path) -> Result<bool> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

#[derive(Deserialize)]
struct ItunesResponse {
    #[serde(default)]
    results: Vec<ItunesAlbum>,
}

#[derive(Deserialize)]
struct ItunesAlbum {
    #[serde(rename = "artistName")]
    artist_name: Option<String>,
    #[serde(rename = "collectionName")]
    collection_name: Option<String>,
    #[serde(rename = "artworkUrl100")]
    artwork_url_100: Option<String>,
    #[serde(rename = "releaseDate")]
    release_date: Option<String>,
}

#[derive(Deserialize)]
struct MbResponse {
    #[serde(default, rename = "release-groups")]
    release_groups: Vec<MbReleaseGroup>,
}

#[derive(Deserialize)]
struct MbReleaseGroup {
    id: String,
    title: String,
    #[serde(rename = "first-release-date")]
    first_release_date: Option<String>,
    #[serde(default, rename = "artist-credit")]
    artist_credit: Vec<MbArtistCredit>,
}

#[derive(Deserialize)]
struct MbArtistCredit {
    name: Option<String>,
    artist: Option<MbArtist>,
}

#[derive(Deserialize)]
struct MbArtist {
    name: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::extract::State;
    use axum::http::HeaderMap;
    use axum::routing::get;
    use serde_json::json;

    const FAKE_JPEG: &[u8] = &[
        0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0x01, 0x01, 0x00, 0x00, 0x01,
    ];
    const FAKE_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    ];

    fn track(artist: Option<&str>, album: Option<&str>, year: Option<i64>) -> Item {
        Item {
            id: 1,
            library: "Music".into(),
            kind: "track".into(),
            title: "Track 1".into(),
            artist: artist.map(Into::into),
            album_artist: artist.map(Into::into),
            album: album.map(Into::into),
            year,
            ..Default::default()
        }
    }

    async fn spawn_mock(app: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{addr}")
    }

    #[test]
    fn upgrades_itunes_artwork_url() {
        assert_eq!(
            upgrade_itunes_artwork("https://is1-ssl.mzstatic.com/image/thumb/Music/v4/aa/bb/100x100bb.jpg"),
            "https://is1-ssl.mzstatic.com/image/thumb/Music/v4/aa/bb/600x600bb.jpg"
        );
        assert_eq!(
            upgrade_itunes_artwork("https://example.com/cover.jpg"),
            "https://example.com/cover.jpg"
        );
    }

    #[test]
    fn album_key_is_case_and_whitespace_insensitive() {
        assert_eq!(album_key(Some("Daft Punk"), "RAM"), album_key(Some(" daft punk "), " ram "));
        assert_ne!(album_key(Some("Daft Punk"), "RAM"), album_key(Some("Other"), "RAM"));
    }

    #[test]
    fn scoring_handles_editions_cjk_and_mismatches() {
        let q = AlbumQuery { artist: Some("Daft Punk"), album: "Random Access Memories", year: Some(2013) };
        let exact = Candidate { artist: "Daft Punk", album: "Random Access Memories", year: Some(2013) };
        let deluxe = Candidate { artist: "Daft Punk", album: "Random Access Memories (10th Anniversary Edition)", year: Some(2023) };
        let wrong_album = Candidate { artist: "Daft Punk", album: "Homework", year: Some(1997) };
        let wrong_artist = Candidate { artist: "Someone Else", album: "Random Access Memories", year: Some(2013) };
        assert!(score_match(&q, &exact).unwrap() > score_match(&q, &deluxe).unwrap());
        assert!(score_match(&q, &wrong_album).is_none());
        assert!(score_match(&q, &wrong_artist).is_none());

        // Mandopop Simplified vs Traditional
        let q_cjk = AlbumQuery { artist: Some("孙燕姿"), album: "我要的幸福", year: Some(2000) };
        let cand_trad = Candidate { artist: "孫燕姿", album: "我要的幸福", year: Some(2000) };
        assert!(score_match(&q_cjk, &cand_trad).is_some());

        // Short S/T CJK title with matching artist & year
        let q_kite = AlbumQuery { artist: Some("孙燕姿"), album: "风筝", year: Some(2001) };
        let cand_kite = Candidate { artist: "孫燕姿", album: "風箏", year: Some(2001) };
        let cand_other = Candidate { artist: "周杰伦", album: "范特西", year: Some(2001) };
        assert!(score_match(&q_kite, &cand_kite).is_some());
        assert!(score_match(&q_kite, &cand_other).is_none());

        // Various Artists ignores artist mismatch
        let q_va = AlbumQuery { artist: Some("Various Artists"), album: "Jazz Hits", year: None };
        let cand_va = Candidate { artist: "Compilation", album: "Jazz Hits", year: None };
        assert!(score_match(&q_va, &cand_va).is_some());
    }

    #[tokio::test]
    async fn itunes_fetch_caches_image_and_clear_removes_it() {
        let dir = tempfile::tempdir().unwrap();
        let hits = Arc::new(AtomicU64::new(0));
        let hits_search = hits.clone();
        let base_holder: Arc<std::sync::OnceLock<String>> = Arc::new(std::sync::OnceLock::new());
        let base_for_route = base_holder.clone();

        let mock = Router::new()
            .route(
                "/search",
                get(move |headers: HeaderMap| {
                    let hits = hits_search.clone();
                    let base = base_for_route.clone();
                    async move {
                        let ua = headers.get(axum::http::header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or("");
                        assert!(ua.starts_with("dimsum/"), "unexpected User-Agent: {ua}");
                        hits.fetch_add(1, Ordering::SeqCst);
                        let b = base.get().unwrap();
                        axum::Json(json!({
                            "results": [{
                                "artistName": "孫燕姿",
                                "collectionName": "我要的幸福",
                                "artworkUrl100": format!("{b}/img/100x100bb.jpg"),
                                "releaseDate": "2000-12-09T08:00:00Z"
                            }]
                        }))
                    }
                }),
            )
            .route("/img/600x600bb.jpg", get(|| async { FAKE_JPEG }));

        let base = spawn_mock(mock).await;
        base_holder.set(base.clone()).unwrap();

        let covers = Covers::with_options(
            dir.path().join("albums"),
            crate::outbound::testing::client(),
            base.clone(),
            base.clone(),
            base,
            Duration::from_secs(3600),
            Duration::ZERO,
        )
        .unwrap();

        let it = track(Some("孙燕姿"), Some("我要的幸福"), Some(2000));
        assert!(covers.cached(&it).is_none());
        assert!(covers.enqueue(&it));
        assert!(!covers.enqueue(&it), "duplicate enqueue should be deduplicated");
        assert_eq!(covers.drain_once().await, 1);

        let path = covers.cached(&it).expect("should be cached on disk");
        assert_eq!(std::fs::read(&path).unwrap(), FAKE_JPEG);
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // Already cached: enqueue is a no-op.
        assert!(!covers.enqueue(&it));

        // Clear removes cached file; next enqueue + drain fetches again.
        assert!(covers.clear(Some("孙燕姿"), "我要的幸福").unwrap());
        assert!(!covers.clear(Some("孙燕姿"), "我要的幸福").unwrap());
        assert!(covers.cached(&it).is_none());
        assert!(covers.enqueue(&it));
        assert_eq!(covers.drain_once().await, 1);
        assert!(covers.cached(&it).is_some());
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn falls_back_to_musicbrainz_and_caa() {
        let dir = tempfile::tempdir().unwrap();
        let mock = Router::new()
            .route("/search", get(|| async { axum::Json(json!({ "results": [] })) }))
            .route(
                "/ws/2/release-group/",
                get(|| async {
                    axum::Json(json!({
                        "release-groups": [{
                            "id": "mbid-1234",
                            "title": "Discovery",
                            "first-release-date": "2001-03-12",
                            "artist-credit": [{ "name": "Daft Punk" }]
                        }]
                    }))
                }),
            )
            .route("/release-group/mbid-1234/front-500", get(|| async { FAKE_PNG }));

        let base = spawn_mock(mock).await;
        let covers = Covers::with_options(
            dir.path().join("albums"),
            crate::outbound::testing::client(),
            base.clone(),
            base.clone(),
            base,
            Duration::from_secs(3600),
            Duration::ZERO,
        )
        .unwrap();

        let it = track(Some("Daft Punk"), Some("Discovery"), Some(2001));
        assert!(covers.enqueue(&it));
        assert_eq!(covers.drain_once().await, 1);
        let path = covers.cached(&it).expect("should fall back to MB/CAA");
        assert_eq!(path.extension().and_then(|e| e.to_str()), Some("png"));
        assert_eq!(std::fs::read(&path).unwrap(), FAKE_PNG);
    }

    #[tokio::test]
    async fn negative_cache_respects_ttl_and_clear() {
        let dir = tempfile::tempdir().unwrap();
        let hits = Arc::new(AtomicU64::new(0));
        let mock = Router::new()
            .route(
                "/search",
                get(|State(h): State<Arc<AtomicU64>>| async move {
                    h.fetch_add(1, Ordering::SeqCst);
                    axum::Json(json!({ "results": [] }))
                }),
            )
            .route("/ws/2/release-group/", get(|| async { axum::Json(json!({ "release-groups": [] })) }))
            .with_state(hits.clone());

        let base = spawn_mock(mock).await;
        let covers = Covers::with_options(
            dir.path().join("albums"),
            crate::outbound::testing::client(),
            base.clone(),
            base.clone(),
            base,
            Duration::from_secs(3600),
            Duration::ZERO,
        )
        .unwrap();

        let it = track(Some("Unknown"), Some("Missing Album"), None);
        assert!(covers.enqueue(&it));
        assert_eq!(covers.drain_once().await, 1);
        assert!(covers.cached(&it).is_none());
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // Fresh miss prevents re-enqueueing.
        assert!(!covers.enqueue(&it));
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // Simulate expired miss by writing an old timestamp.
        let key = album_key(Some("Unknown"), "Missing Album");
        std::fs::write(dir.path().join("albums").join(format!("{key}.miss")), "1").unwrap();
        assert!(covers.enqueue(&it));
        assert_eq!(covers.drain_once().await, 1);
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        // Clear removes the miss marker too.
        assert!(covers.clear(Some("Unknown"), "Missing Album").unwrap());
        assert!(covers.enqueue(&it));
        assert_eq!(covers.drain_once().await, 1);
        assert_eq!(hits.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn background_worker_paces_and_deduplicates_jobs() {
        let dir = tempfile::tempdir().unwrap();
        let hits = Arc::new(AtomicU64::new(0));
        let hits_search = hits.clone();
        let base_holder: Arc<std::sync::OnceLock<String>> = Arc::new(std::sync::OnceLock::new());
        let base_for_route = base_holder.clone();

        let mock = Router::new()
            .route(
                "/search",
                get(move || {
                    let hits = hits_search.clone();
                    let base = base_for_route.clone();
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        let b = base.get().unwrap();
                        axum::Json(json!({
                            "results": [
                                {
                                    "artistName": "Daft Punk",
                                    "collectionName": "RAM",
                                    "artworkUrl100": format!("{b}/img/100x100bb.jpg")
                                },
                                {
                                    "artistName": "Daft Punk",
                                    "collectionName": "Discovery",
                                    "artworkUrl100": format!("{b}/img/100x100bb.jpg")
                                }
                            ]
                        }))
                    }
                }),
            )
            .route("/img/600x600bb.jpg", get(|| async { FAKE_JPEG }));

        let base = spawn_mock(mock).await;
        base_holder.set(base.clone()).unwrap();

        let covers = Arc::new(
            Covers::with_options(
                dir.path().join("albums"),
                crate::outbound::testing::client(),
                base.clone(),
                base.clone(),
                base,
                Duration::from_secs(3600),
                Duration::from_millis(80),
            )
            .unwrap(),
        );
        let worker = {
            let c = covers.clone();
            tokio::spawn(async move { c.run_worker().await })
        };

        let a1 = track(Some("Daft Punk"), Some("RAM"), Some(2013));
        let a2 = track(Some("Daft Punk"), Some("RAM"), Some(2013));
        let b1 = track(Some("Daft Punk"), Some("Discovery"), Some(2001));

        let started = tokio::time::Instant::now();
        assert!(covers.enqueue(&a1));
        assert!(!covers.enqueue(&a2), "same album should not enqueue twice");
        assert!(covers.enqueue(&b1));

        // Wait until both albums are cached on disk.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while covers.cached(&a1).is_none() || covers.cached(&b1).is_none() {
            assert!(tokio::time::Instant::now() < deadline, "worker did not finish in time");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        worker.abort();

        assert_eq!(hits.load(Ordering::SeqCst), 2, "two distinct albums = two lookups");
        assert!(
            started.elapsed() >= Duration::from_millis(75),
            "worker should pace lookups by job_interval"
        );
    }

    #[test]
    fn cleans_disc_suffixes_and_brackets() {
        assert_eq!(clean_album_title("The moment_CD1"), "The moment");
        assert_eq!(clean_album_title("The moment_CD2"), "The moment");
        assert_eq!(clean_album_title("The moment CD 1"), "The moment");
        assert_eq!(clean_album_title("The moment - Disc 2"), "The moment");
        assert_eq!(clean_album_title("The moment_Disk_01"), "The moment");
        assert_eq!(
            clean_album_title("My story,your song经典全纪录（心懂事）"),
            "My story,your song经典全纪录"
        );
        assert_eq!(
            clean_album_title("My story,your song经典全纪录（2010香港特别版）_CD1"),
            "My story,your song经典全纪录"
        );
        assert_eq!(
            clean_album_title("My story,your song经典全纪录（2010香港特别版）CD2"),
            "My story,your song经典全纪录"
        );
        assert_eq!(clean_album_title("逆光【预购版】"), "逆光");
        assert_eq!(clean_album_title("Random Access Memories (Deluxe) [Disc 1]"), "Random Access Memories");
        // Edge cases must not empty the title or corrupt normal words.
        assert_eq!(clean_album_title("CD1"), "CD1");
        assert_eq!(clean_album_title("Discotheque"), "Discotheque");
        assert_eq!(clean_album_title("(Deluxe)"), "(Deluxe)");
    }

    #[test]
    fn builds_search_variants_for_bilingual_and_leading_the() {
        assert_eq!(
            album_search_variants("My story,your song经典全纪录（心懂事）"),
            vec!["My story,your song经典全纪录", "My story,your song"]
        );
        assert_eq!(album_search_variants("The Stefanie"), vec!["The Stefanie", "Stefanie"]);
        assert_eq!(album_search_variants("The moment_CD1"), vec!["The moment", "moment"]);
        assert_eq!(album_search_variants("逆光"), vec!["逆光"]);
    }

    #[test]
    fn scoring_handles_cjk_editions_multidisc_and_artist_aliases() {
        // Real-world Stefanie Sun (孙燕姿) cases
        let cases = [
            (
                AlbumQuery { artist: Some("孙燕姿"), album: "逆光", year: Some(2007) },
                Candidate { artist: "孫燕姿", album: "逆光", year: Some(2007) },
            ),
            (
                AlbumQuery { artist: Some("孙燕姿"), album: "The Stefanie", year: Some(2004) },
                Candidate { artist: "孫燕姿", album: "孫燕姿Stefanie同名專輯", year: Some(2004) },
            ),
            (
                AlbumQuery { artist: Some("孙燕姿"), album: "The moment_CD1", year: Some(2003) },
                Candidate { artist: "孫燕姿", album: "The Moment", year: Some(2003) },
            ),
            (
                AlbumQuery { artist: Some("孙燕姿"), album: "Start 自选集", year: Some(2002) },
                Candidate { artist: "孫燕姿", album: "自選集", year: Some(2002) },
            ),
            (
                AlbumQuery { artist: Some("孙燕姿"), album: "是时候", year: Some(2010) },
                Candidate { artist: "孫燕姿", album: "是時候", year: Some(2011) },
            ),
            // US store English/Romanized artist name
            (
                AlbumQuery { artist: Some("孙燕姿"), album: "是时候", year: Some(2010) },
                Candidate { artist: "Yanzi Sun", album: "是時候", year: Some(2011) },
            ),
            (
                AlbumQuery { artist: Some("孙燕姿"), album: "The moment_CD2", year: Some(2003) },
                Candidate { artist: "Stefanie Sun", album: "The Moment", year: Some(2003) },
            ),
            // Bilingual edition + multi-disc
            (
                AlbumQuery { artist: Some("孙燕姿"), album: "My story,your song经典全纪录（心懂事）", year: Some(2006) },
                Candidate { artist: "孫燕姿", album: "My Story (2006 新歌+精選)", year: Some(2006) },
            ),
            (
                AlbumQuery { artist: Some("孙燕姿"), album: "My story,your song经典全纪录（2010香港特别版）_CD3", year: Some(2010) },
                Candidate { artist: "孫燕姿", album: "My Story (2006 新歌+精選)", year: Some(2006) },
            ),
            // Low-overlap Simplified vs Traditional artist name
            (
                AlbumQuery { artist: Some("张学友"), album: "吻别", year: Some(1993) },
                Candidate { artist: "張學友", album: "吻別", year: Some(1993) },
            ),
        ];
        for (q, c) in cases {
            assert!(
                score_match(&q, &c).is_some(),
                "expected match for query={q:?} cand={c:?}"
            );
        }

        // Cross-script artist must NOT match unrelated album or mismatched year.
        assert!(
            score_match(
                &AlbumQuery { artist: Some("孙燕姿"), album: "逆光", year: Some(2007) },
                &Candidate { artist: "Yanzi Sun", album: "克卜勒", year: Some(2014) },
            )
            .is_none()
        );
        assert!(
            score_match(
                &AlbumQuery { artist: Some("孙燕姿"), album: "逆光", year: Some(2007) },
                &Candidate { artist: "Other Artist", album: "Unrelated", year: Some(2007) },
            )
            .is_none()
        );
    }

    #[tokio::test]
    async fn itunes_uses_tw_storefront_and_fallback_variant_for_cjk() {
        use axum::extract::Query;
        use std::collections::HashMap;

        type QueryLog = Arc<std::sync::Mutex<Vec<(Option<String>, String)>>>;
        let dir = tempfile::tempdir().unwrap();
        let seen_queries: QueryLog = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen_clone = seen_queries.clone();
        let base_holder: Arc<std::sync::OnceLock<String>> = Arc::new(std::sync::OnceLock::new());
        let base_for_route = base_holder.clone();

        let mock = Router::new()
            .route(
                "/search",
                get(move |Query(params): Query<HashMap<String, String>>| {
                    let seen = seen_clone.clone();
                    let base = base_for_route.clone();
                    async move {
                        let country = params.get("country").cloned();
                        let term = params.get("term").cloned().unwrap_or_default();
                        seen.lock().unwrap().push((country.clone(), term.clone()));
                        let b = base.get().unwrap();
                        if country.as_deref() == Some("TW") && term == "孙燕姿 My story,your song" {
                            axum::Json(json!({
                                "results": [{
                                    "artistName": "孫燕姿",
                                    "collectionName": "My Story (2006 新歌+精選)",
                                    "artworkUrl100": format!("{b}/img/100x100bb.jpg"),
                                    "releaseDate": "2006-09-22T07:00:00Z"
                                }]
                            }))
                        } else {
                            axum::Json(json!({ "results": [] }))
                        }
                    }
                }),
            )
            .route("/img/600x600bb.jpg", get(|| async { FAKE_JPEG }));

        let base = spawn_mock(mock).await;
        base_holder.set(base.clone()).unwrap();

        let covers = Covers::with_options(
            dir.path().join("albums"),
            crate::outbound::testing::client(),
            base.clone(),
            base.clone(),
            base,
            Duration::from_secs(3600),
            Duration::ZERO,
        )
        .unwrap();

        let it = track(
            Some("孙燕姿"),
            Some("My story,your song经典全纪录（2010香港特别版）_CD1"),
            Some(2010),
        );
        assert!(covers.enqueue(&it));
        assert_eq!(covers.drain_once().await, 1);
        assert!(covers.cached(&it).is_some(), "should match via TW storefront + Latin fallback");

        let log = seen_queries.lock().unwrap().clone();
        assert_eq!(
            log,
            vec![
                (Some("TW".into()), "孙燕姿 My story,your song经典全纪录".into()),
                (Some("TW".into()), "孙燕姿 My story,your song".into()),
            ]
        );
    }
}

//! Server-side IPTV: M3U/M3U8 playlist parsing, optional XMLTV EPG parsing,
//! periodic background refresh, and direct-vs-HLS playback mode selection.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use tokio::sync::{Semaphore, mpsc};

use crate::db::{Db, IptvChannelInput, IptvEpgProgram};

pub const DEFAULT_IPTV_USER_AGENT: &str = "VLC/3.0.20";
pub const DEFAULT_REFRESH_SECS: i64 = 21_600; // 6 hours
pub const MIN_REFRESH_SECS: i64 = 60;
pub const MAX_M3U_BYTES: usize = 25 * 1024 * 1024;
pub const MAX_EPG_BYTES: usize = 50 * 1024 * 1024;
pub const MAX_EPG_DECOMPRESSED_BYTES: usize = 100 * 1024 * 1024;
pub const MAX_MANIFEST_BYTES: usize = 10 * 1024 * 1024;
pub const MAX_LOGO_BYTES: usize = 2 * 1024 * 1024;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const M3U_TIMEOUT: Duration = Duration::from_secs(20);
const EPG_TIMEOUT: Duration = Duration::from_secs(30);
const MANIFEST_TIMEOUT: Duration = Duration::from_secs(20);
const LOGO_TIMEOUT: Duration = Duration::from_secs(10);
const WORKER_TICK: Duration = Duration::from_secs(60);
const ERROR_RETRY_COOLDOWN: Duration = Duration::from_secs(300);
const MAX_CONCURRENT_REFRESHES: usize = 4;

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Validate that a URL is an `http://` or `https://` URL with a non-empty host.
pub fn validate_http_url(raw: &str) -> Result<String> {
    let url = raw.trim();
    if url.is_empty() || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("URL must not be empty or contain whitespace");
    }
    let rest = if url.len() >= 7 && url[..7].eq_ignore_ascii_case("http://") {
        &url[7..]
    } else if url.len() >= 8 && url[..8].eq_ignore_ascii_case("https://") {
        &url[8..]
    } else {
        bail!("URL must start with http:// or https://");
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() {
        bail!("URL must include a host");
    }
    Ok(url.to_string())
}

/// True when the URL looks like an HLS playlist (`.m3u8`).
pub fn is_hls_url(url: &str) -> bool {
    let no_frag = url.split('#').next().unwrap_or(url);
    let (path, query) = match no_frag.split_once('?') {
        Some((p, q)) => (p, q),
        None => (no_frag, ""),
    };
    if path.to_ascii_lowercase().ends_with(".m3u8") {
        return true;
    }
    let q = query.to_ascii_lowercase();
    q.contains(".m3u8") || q.contains("format=m3u8") || q.contains("output=m3u8") || q.contains("type=m3u8")
}

/// True when the channel can be played directly by HLS-capable clients (AVPlayer)
/// without server-side repackaging.
pub fn is_direct_hls(url: &str, user_agent: Option<&str>, referrer: Option<&str>) -> bool {
    if user_agent.is_some_and(|s| !s.trim().is_empty()) || referrer.is_some_and(|s| !s.trim().is_empty()) {
        return false;
    }
    is_hls_url(url)
}

/// Split a raw M3U `group-title` value on `;` and `|`, trimming whitespace,
/// skipping empty segments, and deduplicating case-insensitively while
/// preserving the first seen capitalization.
pub fn parse_groups(raw: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for seg in raw.split([';', '|']) {
        let trimmed = seg.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = trimmed.to_lowercase();
        if seen.insert(key) {
            out.push(trimmed.to_string());
        }
    }
    out
}

/// Clean noisy trailing stream quality/status tags such as `(720p)`, `(1080p)`,
/// `(576p)`, `[Not 24/7]`, or `[Geo-blocked]` from a channel display name.
/// Falls back to the trimmed original if stripping would leave an empty string.
pub fn clean_channel_name(raw: &str) -> String {
    let original = raw.trim();
    if original.is_empty() {
        return String::new();
    }
    let mut s = original;
    loop {
        let trimmed = s.trim_end();
        if let Some(rest) = strip_trailing_quality_paren(trimmed) {
            s = rest;
            continue;
        }
        if let Some(rest) = strip_trailing_status_bracket(trimmed) {
            s = rest;
            continue;
        }
        break;
    }
    let cleaned = s.trim();
    if cleaned.is_empty() {
        original.to_string()
    } else {
        cleaned.to_string()
    }
}

fn strip_trailing_quality_paren(s: &str) -> Option<&str> {
    let inner_end = s.strip_suffix(')')?;
    let open = inner_end.rfind('(')?;
    let inner = inner_end[open + 1..].trim();
    if is_quality_tag(inner) {
        Some(&s[..open])
    } else {
        None
    }
}

fn strip_trailing_status_bracket(s: &str) -> Option<&str> {
    let inner_end = s.strip_suffix(']')?;
    let open = inner_end.rfind('[')?;
    let inner = inner_end[open + 1..].trim();
    if is_status_tag(inner) || is_quality_tag(inner) {
        Some(&s[..open])
    } else {
        None
    }
}

fn is_quality_tag(tag: &str) -> bool {
    let t = tag.trim();
    if t.is_empty() {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    if matches!(lower.as_str(), "4k" | "8k" | "uhd" | "fhd" | "hd" | "sd") {
        return true;
    }
    // Match resolutions like 1080p, 720p, 576p, 480i, 1080p50, 720p60, or "720p 60fps".
    let first = lower.split_whitespace().next().unwrap_or("");
    let digits = first.bytes().take_while(|b| b.is_ascii_digit()).count();
    if !(3..=4).contains(&digits) {
        return false;
    }
    let rest = &first[digits..];
    match rest.as_bytes().first() {
        Some(b'p' | b'i') => rest[1..].bytes().all(|b| b.is_ascii_digit()),
        _ => false,
    }
}

fn is_status_tag(tag: &str) -> bool {
    let lower = tag.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "not 24/7" | "geo-blocked" | "geo blocked" | "geoblocked" | "offline" | "ipv6" | "ipv4"
    )
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParsedPlaylist {
    pub epg_url: Option<String>,
    pub channels: Vec<IptvChannelInput>,
}

/// Parse an M3U / M3U8 playlist, extracting `#EXTM3U` EPG URLs, `#EXTINF`
/// channel metadata, `#EXTVLCOPT` HTTP headers, and `http(s)://` stream URLs.
pub fn parse_m3u(input: &str) -> ParsedPlaylist {
    let text = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut out = ParsedPlaylist::default();

    struct Pending {
        tvg_id: String,
        tvg_name: String,
        name: String,
        group_name: String,
        logo: String,
        user_agent: Option<String>,
        referrer: Option<String>,
    }

    let mut pending: Option<Pending> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('#') {
            let upper_prefix = line.get(..7).unwrap_or("");
            if upper_prefix.eq_ignore_ascii_case("#EXTM3U") {
                if out.epg_url.is_none() {
                    let attrs = parse_m3u_attrs(&line[7..]);
                    let raw_epg = attrs.get("url-tvg").or_else(|| attrs.get("x-tvg-url"));
                    if let Some(epg_list) = raw_epg {
                        out.epg_url = epg_list
                            .split(',')
                            .map(str::trim)
                            .find_map(|u| validate_http_url(u).ok());
                    }
                }
                continue;
            }
            if line.len() >= 8 && line[..8].eq_ignore_ascii_case("#EXTINF:") {
                let rest = &line[8..];
                let (head, display) = split_extinf_comma(rest);
                let attrs = parse_m3u_attrs(head);
                let tvg_id = attrs.get("tvg-id").cloned().unwrap_or_default();
                let tvg_name = attrs.get("tvg-name").cloned().unwrap_or_default();
                let logo = attrs.get("tvg-logo").cloned().unwrap_or_default();
                let group_name = attrs.get("group-title").cloned().unwrap_or_default();
                let name = display.trim().to_string();
                pending = Some(Pending {
                    tvg_id,
                    tvg_name,
                    name,
                    group_name,
                    logo,
                    user_agent: None,
                    referrer: None,
                });
                continue;
            }
            if line.len() >= 11 && line[..11].eq_ignore_ascii_case("#EXTVLCOPT:") {
                let opt = line[11..].trim();
                if let Some((k, v)) = opt.split_once('=') {
                    let key = k.trim().to_ascii_lowercase();
                    let val = v.trim();
                    if !val.is_empty() {
                        let p = pending.get_or_insert_with(|| Pending {
                            tvg_id: String::new(),
                            tvg_name: String::new(),
                            name: String::new(),
                            group_name: String::new(),
                            logo: String::new(),
                            user_agent: None,
                            referrer: None,
                        });
                        match key.as_str() {
                            "http-user-agent" => p.user_agent = Some(val.to_string()),
                            "http-referrer" | "http-referer" => p.referrer = Some(val.to_string()),
                            _ => {}
                        }
                    }
                }
                continue;
            }
            if line.len() >= 8 && line[..8].eq_ignore_ascii_case("#EXTGRP:") {
                let grp = line[8..].trim();
                if !grp.is_empty()
                    && let Some(p) = pending.as_mut()
                    && p.group_name.is_empty()
                {
                    p.group_name = grp.to_string();
                }
                continue;
            }
            // Other comment or directive.
            continue;
        }

        // Non-comment line: stream URL (or malformed junk line).
        let p = pending.take();
        let Ok(url) = validate_http_url(line) else {
            continue;
        };
        let Some(p) = p else {
            continue;
        };
        let raw_name = if !p.name.is_empty() {
            p.name
        } else if !p.tvg_name.is_empty() {
            p.tvg_name
        } else {
            url.clone()
        };
        let name = clean_channel_name(&raw_name);
        let group_name = parse_groups(&p.group_name).join(";");
        out.channels.push(IptvChannelInput {
            tvg_id: p.tvg_id,
            name,
            group_name,
            logo: p.logo,
            url,
            user_agent: p.user_agent,
            referrer: p.referrer,
        });
    }

    out
}

/// Split `#EXTINF:` payload into `(duration_and_attrs, display_title)` at the
/// first comma outside quoted attribute values.
fn split_extinf_comma(s: &str) -> (&str, &str) {
    let mut in_quote: Option<u8> = None;
    let bytes = s.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        match in_quote {
            Some(q) if b == q => in_quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => in_quote = Some(b),
            None if b == b',' => return (&s[..i], &s[i + 1..]),
            None => {}
        }
    }
    (s, "")
}

/// Parse `key="value"` or `key=value` attributes into lowercase-keyed map.
fn parse_m3u_attrs(s: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // Skip whitespace and leading duration tokens.
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        let key_start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        let key = s[key_start..i].trim().to_ascii_lowercase();
        i += 1; // skip '='
        if i >= bytes.len() {
            break;
        }
        let val = if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            i += 1;
            let val_start = i;
            while i < bytes.len() && bytes[i] != quote {
                i += 1;
            }
            let v = &s[val_start..i];
            if i < bytes.len() {
                i += 1; // skip closing quote
            }
            v
        } else {
            let val_start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            &s[val_start..i]
        };
        if !key.is_empty() {
            map.insert(key, val.trim().to_string());
        }
    }
    map
}

/// Parse XMLTV EPG data (plain XML or gzipped `.xml.gz`), keeping programmes
/// overlapping `[now - 2h, now + 24h]`.
pub fn parse_xmltv(raw: &[u8], now: i64) -> Result<Vec<IptvEpgProgram>> {
    let owned: Vec<u8>;
    let xml_bytes: &[u8] = if raw.starts_with(&[0x1f, 0x8b]) {
        let mut decoder = GzDecoder::new(raw).take((MAX_EPG_DECOMPRESSED_BYTES + 1) as u64);
        let mut buf = Vec::new();
        decoder.read_to_end(&mut buf).context("decompressing gzipped XMLTV")?;
        if buf.len() > MAX_EPG_DECOMPRESSED_BYTES {
            bail!("decompressed XMLTV exceeds {} MB limit", MAX_EPG_DECOMPRESSED_BYTES / (1024 * 1024));
        }
        owned = buf;
        &owned
    } else {
        raw
    };

    let xml = String::from_utf8_lossy(xml_bytes);
    let win_start = now - 7_200;
    let win_end = now + 86_400;

    let mut programs = Vec::new();
    let mut pos = 0;

    while let Some(rel) = xml[pos..].find("<programme") {
        let tag_start = pos + rel;
        let after_name = tag_start + "<programme".len();
        let Some(&next_b) = xml.as_bytes().get(after_name) else {
            break;
        };
        if !next_b.is_ascii_whitespace() && next_b != b'>' && next_b != b'/' {
            pos = after_name;
            continue;
        }
        let Some(open_end_rel) = find_tag_end(&xml[after_name..]) else {
            break;
        };
        let open_end = after_name + open_end_rel;
        let attr_str = &xml[after_name..open_end];
        let self_closing = attr_str.trim_end().ends_with('/');
        pos = open_end + 1;
        if self_closing {
            continue;
        }
        let Some(close_rel) = xml[pos..].find("</programme>") else {
            break;
        };
        let body = &xml[pos..pos + close_rel];
        pos += close_rel + "</programme>".len();

        let attrs = parse_xml_attrs(attr_str);
        let Some(channel) = attrs.get("channel").filter(|c| !c.is_empty()) else {
            continue;
        };
        let Some(start) = attrs.get("start").and_then(|s| parse_xmltv_time(s)) else {
            continue;
        };
        let Some(stop) = attrs.get("stop").and_then(|s| parse_xmltv_time(s)) else {
            continue;
        };
        if stop <= start || stop < win_start || start > win_end {
            continue;
        }
        let Some(title) = extract_xml_element(body, "title").filter(|t| !t.is_empty()) else {
            continue;
        };
        let description = extract_xml_element(body, "desc").unwrap_or_default();
        programs.push(IptvEpgProgram {
            channel_tvg_id: channel.clone(),
            start,
            stop,
            title,
            description,
        });
    }

    Ok(programs)
}

/// Find the closing `>` of an XML tag, ignoring `>` inside quoted attribute values.
fn find_tag_end(s: &str) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (i, &b) in s.as_bytes().iter().enumerate() {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(i),
            None => {}
        }
    }
    None
}

fn parse_xml_attrs(s: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        let key_start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' && bytes[i] != b'/' {
            i += 1;
        }
        let key = s[key_start..i].trim().to_ascii_lowercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let quote = bytes[i];
        if quote != b'"' && quote != b'\'' {
            continue;
        }
        i += 1;
        let val_start = i;
        while i < bytes.len() && bytes[i] != quote {
            i += 1;
        }
        let val = unescape_xml(&s[val_start..i]);
        if i < bytes.len() {
            i += 1;
        }
        if !key.is_empty() {
            map.insert(key, val);
        }
    }
    map
}

/// Extract text of the first `<tag ...>...</tag>` inside `body`.
fn extract_xml_element(body: &str, tag: &str) -> Option<String> {
    let open_pat = format!("<{tag}");
    let close_pat = format!("</{tag}>");
    let mut pos = 0;
    while let Some(rel) = body[pos..].find(&open_pat) {
        let start = pos + rel + open_pat.len();
        let &next_b = body.as_bytes().get(start)?;
        if next_b != b'>' && !next_b.is_ascii_whitespace() && next_b != b'/' {
            pos = start;
            continue;
        }
        let end_rel = find_tag_end(&body[start..])?;
        let attr_str = &body[start..start + end_rel];
        let content_start = start + end_rel + 1;
        if attr_str.trim_end().ends_with('/') {
            pos = content_start;
            continue;
        }
        let close_rel = body[content_start..].find(&close_pat)?;
        let raw_inner = &body[content_start..content_start + close_rel];
        let trimmed = raw_inner.trim();
        let text = if let Some(cdata) = trimmed.strip_prefix("<![CDATA[").and_then(|s| s.strip_suffix("]]>")) {
            cdata.trim().to_string()
        } else {
            unescape_xml(trimmed)
        };
        return Some(text);
    }
    None
}

fn unescape_xml(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp + 1..];
        let Some(semi) = rest.find(';') else {
            out.push('&');
            break;
        };
        let entity = &rest[..semi];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                u32::from_str_radix(&entity[2..], 16).ok().and_then(char::from_u32)
            }
            _ if entity.starts_with('#') => entity[1..].parse::<u32>().ok().and_then(char::from_u32),
            _ => None,
        };
        if let Some(ch) = decoded {
            out.push(ch);
        } else {
            out.push('&');
            out.push_str(entity);
            out.push(';');
        }
        rest = &rest[semi + 1..];
    }
    out.push_str(rest);
    out
}

/// Parse an XMLTV timestamp like `20261228123000 +0000`, `20261228123000 -0500`,
/// `20261228123000Z`, or `202612281230` into Unix seconds.
pub fn parse_xmltv_time(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.len() < 12 {
        return None;
    }
    let digits_end = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits_end < 12 {
        return None;
    }
    let d = &s[..digits_end];
    let year: i64 = d[0..4].parse().ok()?;
    let month: u32 = d[4..6].parse().ok()?;
    let day: u32 = d[6..8].parse().ok()?;
    let hour: i64 = d[8..10].parse().ok()?;
    let min: i64 = d[10..12].parse().ok()?;
    let sec: i64 = if digits_end >= 14 { d[12..14].parse().ok()? } else { 0 };
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 60 {
        return None;
    }
    let days = days_from_civil(year, month, day);
    let local_secs = days * 86_400 + hour * 3_600 + min * 60 + sec;

    let tz = s[digits_end..].trim();
    let offset_secs = if tz.is_empty() || tz.eq_ignore_ascii_case("Z") || tz.eq_ignore_ascii_case("UTC") {
        0
    } else if tz.starts_with('+') || tz.starts_with('-') {
        let sign: i64 = if tz.starts_with('-') { -1 } else { 1 };
        let tz_digits: String = tz[1..].chars().filter(|c| c.is_ascii_digit()).collect();
        if tz_digits.len() < 4 {
            return None;
        }
        let oh: i64 = tz_digits[0..2].parse().ok()?;
        let om: i64 = tz_digits[2..4].parse().ok()?;
        sign * (oh * 3_600 + om * 60)
    } else {
        0
    };

    Some(local_secs - offset_secs)
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400) as u64;
    let m = u64::from(m);
    let d = u64::from(d);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Background IPTV refresh coordinator and outbound HTTP client.
pub struct Iptv {
    db: Db,
    client: reqwest::Client,
    proxy_enabled: bool,
    hmac_key: [u8; 32],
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
            crate::config::validate_iptv_proxy(url)?;
            builder = builder.proxy(reqwest::Proxy::all(url).context("configuring IPTV proxy")?);
            true
        } else {
            false
        };
        let client = builder.build().context("building IPTV HTTP client")?;
        let mut hmac_key = [0u8; 32];
        getrandom::fill(&mut hmac_key).map_err(|e| anyhow::anyhow!("generating IPTV HMAC key: {e}"))?;
        let (tx, rx) = mpsc::unbounded_channel();
        Ok(Self {
            db,
            client,
            proxy_enabled,
            hmac_key,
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

    /// Compute an HMAC-SHA256 hex signature binding `(channel_id, url)` to this server process.
    pub fn sign_proxy_url(&self, channel_id: i64, url: &str) -> String {
        let msg = format!("{channel_id}\0{url}");
        let mac = hmac_sha256(&self.hmac_key, msg.as_bytes());
        hex_lower(&mac)
    }

    /// Constant-time verification of a proxy URL signature.
    pub fn verify_proxy_url(&self, channel_id: i64, url: &str, sig: &str) -> bool {
        let expected = self.sign_proxy_url(channel_id, url);
        if sig.len() != expected.len() {
            return false;
        }
        let mut diff = 0u8;
        for (a, b) in sig.bytes().zip(expected.bytes()) {
            diff |= a ^ b;
        }
        diff == 0
    }

    /// Rewrite an HLS manifest so every variant playlist, media segment, and
    /// `#EXT-X-KEY` / `#EXT-X-MAP` / `#EXT-X-MEDIA` URI routes through this server's
    /// HMAC-signed `/api/iptv/channels/{id}/proxy` endpoint.
    pub fn rewrite_hls_manifest(
        &self,
        manifest: &str,
        base_url: &reqwest::Url,
        channel_id: i64,
        token: &str,
    ) -> String {
        let encoded_token = percent_encode_query(token);
        let make_proxy = |resolved: &reqwest::Url, is_playlist: bool| -> String {
            let sig = self.sign_proxy_url(channel_id, resolved.as_str());
            let encoded_u = percent_encode_query(resolved.as_str());
            if is_playlist {
                format!("/api/iptv/channels/{channel_id}/proxy?u={encoded_u}&s={sig}&kind=m3u8&t={encoded_token}")
            } else {
                format!("/api/iptv/channels/{channel_id}/proxy?u={encoded_u}&s={sig}&t={encoded_token}")
            }
        };

        let mut out = String::with_capacity(manifest.len() + 256);
        let mut next_is_variant = false;

        for raw_line in manifest.lines() {
            let trimmed = raw_line.trim();
            if trimmed.is_empty() {
                out.push('\n');
                continue;
            }
            if trimmed.starts_with('#') {
                if starts_with_ignore_ascii_case(trimmed, "#EXT-X-STREAM-INF:") {
                    next_is_variant = true;
                    out.push_str(trimmed);
                } else if starts_with_ignore_ascii_case(trimmed, "#EXT-X-") && trimmed.contains("URI=\"") {
                    let is_playlist_tag = starts_with_ignore_ascii_case(trimmed, "#EXT-X-MEDIA:")
                        || starts_with_ignore_ascii_case(trimmed, "#EXT-X-I-FRAME-STREAM-INF:")
                        || starts_with_ignore_ascii_case(trimmed, "#EXT-X-RENDITION-REPORT:");
                    out.push_str(&rewrite_tag_uris(trimmed, base_url, is_playlist_tag, &make_proxy));
                } else {
                    out.push_str(trimmed);
                }
                out.push('\n');
                continue;
            }

            if let Ok(resolved) = base_url.join(trimmed)
                && matches!(resolved.scheme(), "http" | "https")
            {
                let is_playlist = next_is_variant || is_hls_url(resolved.as_str());
                out.push_str(&make_proxy(&resolved, is_playlist));
            } else {
                out.push_str(trimmed);
            }
            next_is_variant = false;
            out.push('\n');
        }

        out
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

fn hmac_sha256(key: &[u8; 32], msg: &[u8]) -> [u8; 32] {
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..32 {
        ipad[i] ^= key[i];
        opad[i] ^= key[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(msg);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    outer.finalize().into()
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

/// RFC 3986 percent-encoding for URL query parameter values.
pub fn percent_encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

fn starts_with_ignore_ascii_case(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix)
}

fn rewrite_tag_uris(
    line: &str,
    base_url: &reqwest::Url,
    is_playlist_tag: bool,
    make_proxy: &impl Fn(&reqwest::Url, bool) -> String,
) -> String {
    let mut out = String::with_capacity(line.len() + 128);
    let mut rest = line;
    while let Some(pos) = rest.find("URI=\"") {
        let prefix = &rest[..pos];
        let valid_boundary = prefix
            .bytes()
            .next_back()
            .is_none_or(|b| matches!(b, b':' | b',' | b' ' | b'\t'));
        out.push_str(prefix);
        out.push_str("URI=\"");
        rest = &rest[pos + 5..];
        if !valid_boundary {
            continue;
        }
        let Some(end_quote) = rest.find('"') else {
            out.push_str(rest);
            return out;
        };
        let uri_val = &rest[..end_quote];
        if let Ok(resolved) = base_url.join(uri_val)
            && matches!(resolved.scheme(), "http" | "https")
        {
            let is_playlist = is_playlist_tag || is_hls_url(resolved.as_str());
            out.push_str(&make_proxy(&resolved, is_playlist));
        } else {
            out.push_str(uri_val);
        }
        out.push('"');
        rest = &rest[end_quote + 1..];
    }
    out.push_str(rest);
    out
}

/// Sniff an image `Content-Type` from leading magic bytes.
pub fn detect_image_content_type(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "image/jpeg"
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "image/gif"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else if bytes.starts_with(&[0x00, 0x00, 0x01, 0x00]) {
        "image/x-icon"
    } else {
        let head = std::str::from_utf8(&bytes[..bytes.len().min(256)]).unwrap_or("").trim_start();
        if head.starts_with("<svg") || (head.starts_with("<?xml") && head.contains("<svg")) {
            "image/svg+xml"
        } else {
            "application/octet-stream"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;

    #[test]
    fn parse_m3u_extracts_epg_attrs_vlcopt_and_handles_malformed() {
        let playlist = "\u{feff}#EXTM3U url-tvg=\"https://epg.example.com/guide.xml.gz, https://backup.example.com/epg.xml\"\r\n\
            #EXTINF:-1 tvg-id=\"bbc1.uk\" tvg-name=\"BBC One HD\" tvg-logo=\"https://img.example.com/bbc1.png\" group-title=\"UK, General\",BBC One\r\n\
            #EXTVLCOPT:http-user-agent=CustomPlayer/1.0\r\n\
            #EXTVLCOPT:http-referrer=https://ref.example.com/\r\n\
            https://stream.example.com/bbc1/index.m3u8\r\n\
            #EXTINF:-1 tvg-id=\"\" tvg-name=\"Fallback Name\" group-title=\"News\",\r\n\
            http://stream.example.com/live/123.ts\r\n\
            #EXTINF:-1 tvg-id=\"bad\",Bad Scheme\r\n\
            rtmp://ignored.example.com/live\r\n\
            #EXTINF:-1 tvg-id=\"after-bad\",Recovered Channel\r\n\
            #EXTGRP:Sports\r\n\
            https://stream.example.com/sports.m3u8\r\n\
            not-a-url-at-all\r\n";

        let parsed = parse_m3u(playlist);
        assert_eq!(parsed.epg_url.as_deref(), Some("https://epg.example.com/guide.xml.gz"));
        assert_eq!(parsed.channels.len(), 3);

        assert_eq!(parsed.channels[0].tvg_id, "bbc1.uk");
        assert_eq!(parsed.channels[0].name, "BBC One");
        assert_eq!(parsed.channels[0].group_name, "UK, General");
        assert_eq!(parsed.channels[0].logo, "https://img.example.com/bbc1.png");
        assert_eq!(parsed.channels[0].url, "https://stream.example.com/bbc1/index.m3u8");
        assert_eq!(parsed.channels[0].user_agent.as_deref(), Some("CustomPlayer/1.0"));
        assert_eq!(parsed.channels[0].referrer.as_deref(), Some("https://ref.example.com/"));

        assert_eq!(parsed.channels[1].name, "Fallback Name");
        assert_eq!(parsed.channels[1].group_name, "News");
        assert_eq!(parsed.channels[1].user_agent, None);
        assert_eq!(parsed.channels[1].referrer, None);

        assert_eq!(parsed.channels[2].tvg_id, "after-bad");
        assert_eq!(parsed.channels[2].name, "Recovered Channel");
        assert_eq!(parsed.channels[2].group_name, "Sports");
    }

    #[test]
    fn parse_m3u_supports_x_tvg_url() {
        let playlist = "#EXTM3U x-tvg-url=\"http://epg.local/tv.xml\"\n#EXTINF:-1,Ch 1\nhttp://tv.local/1.m3u8\n";
        let parsed = parse_m3u(playlist);
        assert_eq!(parsed.epg_url.as_deref(), Some("http://epg.local/tv.xml"));
        assert_eq!(parsed.channels.len(), 1);
    }

    #[test]
    fn parse_groups_splits_trims_and_deduplicates() {
        assert_eq!(parse_groups("Culture;Documentary"), vec!["Culture", "Documentary"]);
        assert_eq!(
            parse_groups("Culture | Lifestyle; Travel | culture ; ; | "),
            vec!["Culture", "Lifestyle", "Travel"]
        );
        assert!(parse_groups(";;; |  ").is_empty());
        assert_eq!(parse_groups("UK, General"), vec!["UK, General"]);
    }

    #[test]
    fn clean_channel_name_strips_quality_and_status_tags() {
        assert_eq!(clean_channel_name("CCTV-8 (720p)"), "CCTV-8");
        assert_eq!(clean_channel_name("CCTV-1 (1080p) [Not 24/7]"), "CCTV-1");
        assert_eq!(clean_channel_name("Hakka TV [Not 24/7]"), "Hakka TV");
        assert_eq!(clean_channel_name("BBC News (576p) [Geo-blocked]"), "BBC News");
        assert_eq!(clean_channel_name("Channel X [Geo-blocked] (720p)"), "Channel X");
        assert_eq!(clean_channel_name("Channel Y (HD)"), "Channel Y");
        // Legitimate parenthetical suffixes are preserved.
        assert_eq!(clean_channel_name("BBC One (London)"), "BBC One (London)");
        assert_eq!(clean_channel_name("HBO (East)"), "HBO (East)");
        // Fallback to original if stripping would leave an empty string.
        assert_eq!(clean_channel_name("(720p)"), "(720p)");
        assert_eq!(clean_channel_name("[Not 24/7]"), "[Not 24/7]");
    }

    #[test]
    fn parse_m3u_cleans_names_and_normalizes_groups() {
        let playlist = "\
            #EXTM3U\n\
            #EXTINF:-1 tvg-id=\"cctv8\" group-title=\"Culture;Documentary;culture\",CCTV-8 (720p) [Not 24/7]\n\
            https://stream.example.com/cctv8.m3u8\n\
            #EXTINF:-1 tvg-id=\"hakka\" group-title=\"Culture | Lifestyle; Travel\",Hakka TV [Geo-blocked]\n\
            https://stream.example.com/hakka.m3u8\n";
        let parsed = parse_m3u(playlist);
        assert_eq!(parsed.channels.len(), 2);
        assert_eq!(parsed.channels[0].name, "CCTV-8");
        assert_eq!(parsed.channels[0].group_name, "Culture;Documentary");
        assert_eq!(parsed.channels[1].name, "Hakka TV");
        assert_eq!(parsed.channels[1].group_name, "Culture;Lifestyle;Travel");
    }

    #[test]
    fn parse_xmltv_timestamps_and_window_and_gzip() {
        // 2026-12-28 12:00:00 UTC
        let now = parse_xmltv_time("20261228120000 +0000").unwrap();
        assert_eq!(parse_xmltv_time("20261228140000 +0200").unwrap(), now);
        assert_eq!(parse_xmltv_time("20261228070000 -0500").unwrap(), now);
        assert_eq!(parse_xmltv_time("20261228120000Z").unwrap(), now);
        assert_eq!(parse_xmltv_time("202612281200").unwrap(), now);

        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <tv>
          <programme start="20261228080000 +0000" stop="20261228090000 +0000" channel="bbc1.uk">
            <title>Too Old</title>
          </programme>
          <programme start="20261228113000 +0000" stop="20261228123000 +0000" channel="bbc1.uk">
            <title lang="en">News &amp; Weather</title>
            <desc lang="en"><![CDATA[Live <broadcast> & updates]]></desc>
          </programme>
          <programme start="20261228123000 +0000" stop="20261228133000 +0000" channel="bbc1.uk">
            <title>Afternoon Show</title>
          </programme>
          <programme start="20261230120000 +0000" stop="20261230130000 +0000" channel="bbc1.uk">
            <title>Too Far Ahead</title>
          </programme>
        </tv>"#;

        let plain = parse_xmltv(xml.as_bytes(), now).unwrap();
        assert_eq!(plain.len(), 2);
        assert_eq!(plain[0].title, "News & Weather");
        assert_eq!(plain[0].description, "Live <broadcast> & updates");
        assert_eq!(plain[1].title, "Afternoon Show");

        // Gzipped version produces the exact same result.
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(xml.as_bytes()).unwrap();
        let gz = enc.finish().unwrap();
        let from_gz = parse_xmltv(&gz, now).unwrap();
        assert_eq!(from_gz, plain);
    }

    #[test]
    fn direct_hls_detection() {
        assert!(is_direct_hls("https://cdn.example.com/live/ch1.m3u8", None, None));
        assert!(is_direct_hls("https://cdn.example.com/live/CH1.M3U8?token=abc", None, None));
        assert!(is_direct_hls("https://cdn.example.com/play?id=1&output=m3u8", None, None));
        assert!(!is_direct_hls("https://cdn.example.com/live/ch1.m3u8", Some("CustomUA"), None));
        assert!(!is_direct_hls("https://cdn.example.com/live/ch1.m3u8", None, Some("https://ref.example")));
        assert!(!is_direct_hls("http://iptv.example.com:8080/live/user/pass/123.ts", None, None));
        assert!(!is_direct_hls("http://iptv.example.com:8080/stream/42", None, None));
    }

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

        let db = Db::memory();
        let dir = tempfile::tempdir().unwrap();
        let iptv = Iptv::new(db.clone(), None, dir.path().join("logos")).unwrap();
        let src = db.create_iptv_source("Mock", &format!("{base}/list.m3u"), None, 21_600).unwrap();

        // First refresh succeeds: indexes channel + auto-discovered EPG.
        iptv.refresh_source(src.id).await;
        let s1 = db.iptv_source(src.id).unwrap().unwrap();
        assert_eq!(s1.channel_count, 1);
        assert!(s1.last_refreshed.is_some());
        assert_eq!(s1.last_error, None);
        let (chs, total) = db.iptv_channels(0, &crate::db::IptvChannelFilter::default()).unwrap();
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
        let iptv = Iptv::new(Db::memory(), None, dir.path().join("logos")).unwrap();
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

    #[test]
    fn hls_manifest_rewriting_and_hmac_verification() {
        let dir = tempfile::tempdir().unwrap();
        let iptv = Iptv::new(Db::memory(), None, dir.path().join("logos")).unwrap();
        let base = reqwest::Url::parse("https://cdn.example.com/live/ch1/master.m3u8?auth=1").unwrap();

        let manifest = "\
#EXTM3U
#EXT-X-VERSION:7
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aac\",NAME=\"English\",URI=\"audio/en.m3u8\"
#EXT-X-KEY:METHOD=AES-128,URI=\"keys/k1.key\",IV=0x0001
#EXT-X-MAP:URI=\"../init/init.mp4\"
#EXT-X-STREAM-INF:BANDWIDTH=2000000
variants/720p.m3u8?tok=xyz
#EXTINF:4.0,
seg001.ts
#EXTINF:4.0,
https://other.example.com/seg002.ts
";
        let rewritten = iptv.rewrite_hls_manifest(manifest, &base, 42, "tok123");
        assert!(!rewritten.contains("https://cdn.example.com/"), "must not leak raw upstream URLs");
        assert!(!rewritten.contains("https://other.example.com/"), "must not leak raw absolute segment URLs");

        // Extract every /api/iptv/channels/42/proxy?... URL and verify signatures.
        let mut urls = Vec::new();
        for line in rewritten.lines() {
            if line.starts_with("/api/iptv/channels/42/proxy?") {
                urls.push(line.to_string());
            } else if let Some(start) = line.find("URI=\"") {
                let rest = &line[start + 5..];
                let end = rest.find('"').unwrap();
                urls.push(rest[..end].to_string());
            }
        }
        assert_eq!(urls.len(), 6, "rewritten:\n{rewritten}");

        // Check expected resolved targets and kind flags.
        let expected = [
            ("https://cdn.example.com/live/ch1/audio/en.m3u8", true),
            ("https://cdn.example.com/live/ch1/keys/k1.key", false),
            ("https://cdn.example.com/live/init/init.mp4", false),
            ("https://cdn.example.com/live/ch1/variants/720p.m3u8?tok=xyz", true),
            ("https://cdn.example.com/live/ch1/seg001.ts", false),
            ("https://other.example.com/seg002.ts", false),
        ];
        for (proxy_url, (exp_target, exp_m3u8)) in urls.iter().zip(expected.iter()) {
            let parsed = reqwest::Url::parse(&format!("http://localhost{proxy_url}")).unwrap();
            let params: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
            assert_eq!(params.get("u").map(String::as_str), Some(*exp_target));
            assert_eq!(params.get("t").map(String::as_str), Some("tok123"));
            assert_eq!(params.get("kind").map(String::as_str) == Some("m3u8"), *exp_m3u8);
            let sig = params.get("s").unwrap();
            assert!(iptv.verify_proxy_url(42, exp_target, sig));
            assert!(!iptv.verify_proxy_url(43, exp_target, sig), "channel id mismatch must fail");
            assert!(!iptv.verify_proxy_url(42, "https://evil.example.com/ssrf", sig), "tampered URL must fail");
        }
    }
}

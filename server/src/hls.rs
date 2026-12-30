//! HLS sessions: one ffmpeg process per (item, output) writing fMP4 segments.
//!
//! The playlist is written up front for the whole file, so the player can seek
//! anywhere. Segment boundaries are known in advance: a copied video is cut at
//! every keyframe, a re-encoded one every `GOP` seconds with forced keyframes.
//! A request far from what ffmpeg is producing restarts it at that segment;
//! `-copyts` + `frag_discont` keep every run on the same timeline, so segments
//! from different runs fit together and share one init segment. Each run
//! writes to its own folder so a restart never overwrites a segment in flight.
//!
//! ffmpeg would otherwise run to the end of the file (a copy at disk speed, an
//! encode at full tilt), so `throttle` stops a run once it is `AHEAD` past what
//! the player last asked for, and deletes segments `BEHIND` it; asking for one
//! that isn't there starts a run at that segment, as a seek does.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use tokio::process::{Child, Command};

use crate::db::Item;
use crate::encoder::Encoder;
use crate::playback::{AudioMode, HlsPlan, VideoMode};
use crate::probe::Keyframes;

pub const GOP: u32 = 6;
const IDLE: Duration = Duration::from_secs(120);
const WAIT: Duration = Duration::from_secs(60);
const LIVE_WAIT: Duration = Duration::from_secs(15);
/// Seconds of media a run may get ahead of the last segment asked for (players buffer ~1 min).
const AHEAD: f64 = 180.0;
/// Seconds of media kept behind the last segment asked for, for short seeks back.
const BEHIND: f64 = 600.0;

pub struct Hls {
    root: PathBuf,
    ffmpeg: String,
    encoder: Encoder,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    /// Sessions made so far, to name their folders.
    made: AtomicUsize,
    live: Mutex<HashMap<String, Arc<LiveSession>>>,
}

pub struct LiveSession {
    pub id: String,
    url: String,
    user_agent: Option<String>,
    referrer: Option<String>,
    iptv: Option<Arc<crate::iptv::Iptv>>,
    dir: PathBuf,
    proc: tokio::sync::Mutex<Option<LiveProc>>,
    last_used: Mutex<Instant>,
}

struct LiveProc {
    child: Child,
    pump: Option<tokio::task::JoinHandle<()>>,
}

pub struct Session {
    pub id: String,
    path: PathBuf,
    plan: HlsPlan,
    video_index: Option<u32>,
    audio_codec: Option<String>,
    /// Start of each segment, then the end of the last one.
    bounds: Vec<f64>,
    video_range: &'static str,
    /// Peak and average bits per second, for the master playlist.
    bandwidth: u64,
    average_bandwidth: u64,
    dir: PathBuf,
    /// Finished segments and the run folder each one is in.
    done: Mutex<BTreeMap<usize, PathBuf>>,
    init: Mutex<Option<PathBuf>>,
    runs: AtomicUsize,
    run: tokio::sync::Mutex<Option<Run>>,
    last_used: Mutex<Instant>,
    /// The segment the player asked for last: where it is reading.
    wanted: Mutex<usize>,
}

struct Run {
    child: Child,
    first: usize,
    dir: PathBuf,
}

impl Hls {
    pub fn new(root: PathBuf, ffmpeg: String, encoder: Encoder) -> Result<Self> {
        if root.exists() {
            std::fs::remove_dir_all(&root).with_context(|| format!("clearing {}", root.display()))?;
        }
        std::fs::create_dir_all(&root)?;
        Ok(Self { root, ffmpeg, encoder, sessions: Mutex::default(), made: AtomicUsize::new(0), live: Mutex::default() })
    }

    pub fn encoder(&self) -> &Encoder {
        &self.encoder
    }

    /// The session for this item, output and `device`, creating it on first use.
    /// `keyframes` is only consulted for a stream-copied video.
    ///
    /// A session follows one player, so each device gets its own: two people watching
    /// the same film at different points would otherwise keep restarting each other's ffmpeg.
    pub fn session(&self, item: &Item, plan: HlsPlan, keyframes: Option<&Keyframes>, device: &str) -> Result<Arc<Session>> {
        let id = session_id(item.id, &plan, device);
        let mut sessions = self.sessions.lock().unwrap();
        if let Some(s) = sessions.get(&id) {
            return Ok(s.clone());
        }
        let info = &item.info;
        let bounds = match (&plan.video, keyframes) {
            (Some(VideoMode::Copy { .. }), Some(kf)) => keyframe_bounds(&kf.times, info.duration),
            (Some(VideoMode::Copy { .. }), None) => bail!("stream copy needs keyframes"),
            _ => fixed_bounds(info.duration, GOP as f64),
        };
        let video = info.video.as_ref();
        let video_range = match (&plan.video, video.map(|v| (v.color_transfer.as_str(), v.dv_profile))) {
            (Some(VideoMode::Copy { .. }), Some(("smpte2084", _))) => "PQ",
            (Some(VideoMode::Copy { .. }), Some(("arib-std-b67", _))) => "HLG",
            // Profile 5 is PQ but its VUI says nothing (IPTPQc2), so ffprobe reports no transfer.
            (Some(VideoMode::Copy { tag: Some("dvh1") }), Some((_, Some(5)))) => "PQ",
            _ => "SDR",
        };
        let audio_bps = match plan.audio {
            Some((i, AudioMode::Copy)) => info.audio.iter().find(|a| a.index == i).and_then(|a| a.bit_rate).unwrap_or(640_000),
            Some((_, AudioMode::Aac)) => 192_000,
            Some((_, AudioMode::Aac51)) => 384_000,
            None => 0,
        };
        // BANDWIDTH is the peak segment bitrate; players flag segments above it.
        let (bandwidth, average_bandwidth) = match (&plan.video, keyframes) {
            (Some(VideoMode::Encode { bitrate, .. }), _) => (bitrate * 3 / 2 + audio_bps, bitrate + audio_bps),
            (_, Some(kf)) => {
                let average = info.bit_rate.unwrap_or(20_000_000);
                let peak = peak_bps(&bounds, kf).map_or(average * 2, |v| (v + audio_bps) * 21 / 20);
                (peak.max(average), average)
            }
            _ => {
                let average = info.bit_rate.unwrap_or(20_000_000);
                (average * 2, average)
            }
        };
        // Its own folder even if a reaped session of the same id is still being deleted.
        let dir = self.root.join(format!("{id}.{}", self.made.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&dir)?;
        let audio_codec = plan.audio.and_then(|(i, _)| info.audio.iter().find(|a| a.index == i)).map(|a| a.codec.clone());
        let session = Arc::new(Session {
            id: id.clone(),
            path: PathBuf::from(&item.path),
            plan,
            video_index: video.map(|v| v.index),
            audio_codec,
            bounds,
            video_range,
            bandwidth,
            average_bandwidth,
            dir,
            done: Mutex::default(),
            init: Mutex::default(),
            runs: AtomicUsize::new(0),
            run: tokio::sync::Mutex::new(None),
            last_used: Mutex::new(Instant::now()),
            wanted: Mutex::new(0),
        });
        sessions.insert(id, session.clone());
        Ok(session)
    }

    pub fn get(&self, id: &str) -> Option<Arc<Session>> {
        let s = self.sessions.lock().unwrap().get(id).cloned()?;
        *s.last_used.lock().unwrap() = Instant::now();
        Some(s)
    }

    /// Keep each session's ffmpeg and segments near where its player is reading.
    pub async fn throttle(&self) {
        self.throttle_to(AHEAD, BEHIND).await;
    }

    async fn throttle_to(&self, ahead: f64, behind: f64) {
        let sessions: Vec<Arc<Session>> = self.sessions.lock().unwrap().values().cloned().collect();
        for s in sessions {
            let wanted = *s.wanted.lock().unwrap();
            {
                let mut run = s.run.lock().await;
                if let Some(r) = run.as_mut() {
                    s.refresh(&r.dir);
                    if s.produced_ahead(r.first, wanted) > ahead {
                        let _ = r.child.kill().await; // nothing to do if it already finished
                        tracing::debug!(session = %s.id, wanted, "paused ffmpeg ahead of the player");
                        run.take();
                    }
                }
            }
            s.prune(wanted, behind);
        }
    }

    /// Stop and delete sessions nobody has asked for in a while. A player that comes back
    /// later gets its session made again (`api::reopen_session`).
    pub async fn reap(&self) {
        self.reap_idle(IDLE).await;
    }

    pub(crate) async fn reap_idle(&self, after: Duration) {
        let idle: Vec<Arc<Session>> = {
            let mut sessions = self.sessions.lock().unwrap();
            let ids: Vec<String> = sessions.iter()
                .filter(|(_, s)| s.last_used.lock().unwrap().elapsed() >= after)
                .map(|(id, _)| id.clone())
                .collect();
            ids.iter().filter_map(|id| sessions.remove(id)).collect()
        };
        for s in idle {
            if let Some(mut run) = s.run.lock().await.take() {
                let _ = run.child.kill().await;
            }
            let _ = tokio::fs::remove_dir_all(&s.dir).await;
            tracing::info!(session = %s.id, "session closed");
        }

        let idle_live: Vec<Arc<LiveSession>> = {
            let mut live = self.live.lock().unwrap();
            let ids: Vec<String> = live.iter()
                .filter(|(_, s)| s.last_used.lock().unwrap().elapsed() > IDLE)
                .map(|(id, _)| id.clone())
                .collect();
            ids.iter().filter_map(|id| live.remove(id)).collect()
        };
        for s in idle_live {
            if let Some(mut p) = s.proc.lock().await.take() {
                if let Some(pump) = p.pump.take() {
                    pump.abort();
                }
                let _ = p.child.kill().await;
            }
            let _ = tokio::fs::remove_dir_all(&s.dir).await;
            tracing::info!(session = %s.id, "live session closed");
        }
    }

    /// Create or reuse an on-demand live HLS repackaging session for an IPTV channel.
    /// When `iptv` is `Some`, upstream bytes are fetched via the IPTV HTTP client
    /// (with proxy and sanitized headers) and piped to `ffmpeg -i pipe:0`.
    pub fn live_session(
        &self,
        channel_id: i64,
        url: &str,
        user_agent: Option<&str>,
        referrer: Option<&str>,
        iptv: Option<Arc<crate::iptv::Iptv>>,
    ) -> Result<Arc<LiveSession>> {
        let mut hasher = Sha256::new();
        hasher.update(url.as_bytes());
        hasher.update(b"\0");
        hasher.update(user_agent.unwrap_or("").as_bytes());
        hasher.update(b"\0");
        hasher.update(referrer.unwrap_or("").as_bytes());
        hasher.update(b"\0");
        hasher.update(if iptv.is_some() { b"piped" as &[u8] } else { b"direct" });
        let digest = hasher.finalize();
        let short_hash = format!("{:02x}{:02x}{:02x}{:02x}", digest[0], digest[1], digest[2], digest[3]);
        let id = format!("live-{channel_id}-{short_hash}");

        let mut live = self.live.lock().unwrap();
        if let Some(s) = live.get(&id) {
            *s.last_used.lock().unwrap() = Instant::now();
            return Ok(s.clone());
        }
        let dir = self.root.join(&id);
        std::fs::create_dir_all(&dir)?;
        let session = Arc::new(LiveSession {
            id: id.clone(),
            url: url.to_string(),
            user_agent: user_agent.map(str::to_string),
            referrer: referrer.map(str::to_string),
            iptv,
            dir,
            proc: tokio::sync::Mutex::new(None),
            last_used: Mutex::new(Instant::now()),
        });
        live.insert(id, session.clone());
        Ok(session)
    }

    pub fn get_live(&self, id: &str) -> Option<Arc<LiveSession>> {
        let s = self.live.lock().unwrap().get(id).cloned()?;
        *s.last_used.lock().unwrap() = Instant::now();
        Some(s)
    }

    /// Ensure the live repackager is running and return the current `index.m3u8`
    /// with `query` (viewer token) appended to every segment URI.
    pub async fn live_playlist(&self, s: &LiveSession, query: &str) -> Result<String> {
        let playlist_path = s.dir.join("index.m3u8");
        let deadline = Instant::now() + LIVE_WAIT;
        loop {
            {
                let mut proc_guard = s.proc.lock().await;
                let need_spawn = match proc_guard.as_mut() {
                    None => true,
                    Some(p) => match p.child.try_wait()? {
                        Some(status) => {
                            if let Some(pump) = p.pump.take() {
                                pump.abort();
                            }
                            proc_guard.take();
                            if !playlist_path.exists() {
                                bail!("live ffmpeg exited ({status}) before writing playlist");
                            }
                            true
                        }
                        None => false,
                    },
                };
                if need_spawn {
                    let piped = s.iptv.is_some();
                    let args = live_ffmpeg_args(s, piped);
                    if let Some(iptv) = s.iptv.as_ref() {
                        let res = iptv
                            .build_request(&s.url, s.user_agent.as_deref(), s.referrer.as_deref())
                            .send()
                            .await
                            .with_context(|| format!("opening live stream {}", s.url))?;
                        let status = res.status();
                        if !status.is_success() {
                            bail!("upstream live stream returned HTTP {status}");
                        }
                        tracing::info!(session = %s.id, "starting piped live ffmpeg");
                        tracing::debug!("ffmpeg {}", args.join(" "));
                        let mut child = Command::new(&self.ffmpeg)
                            .args(&args)
                            .stdin(Stdio::piped())
                            .stdout(Stdio::null())
                            .stderr(Stdio::inherit())
                            .kill_on_drop(true)
                            .spawn()?;
                        let stdin = child.stdin.take().context("taking live ffmpeg stdin")?;
                        let pump = tokio::spawn(async move {
                            use tokio::io::AsyncWriteExt;
                            let mut res = res;
                            let mut stdin = stdin;
                            while let Ok(Some(chunk)) = res.chunk().await {
                                if stdin.write_all(&chunk).await.is_err() {
                                    break;
                                }
                            }
                            let _ = stdin.shutdown().await;
                        });
                        *proc_guard = Some(LiveProc { child, pump: Some(pump) });
                    } else {
                        tracing::info!(session = %s.id, "starting live ffmpeg");
                        tracing::debug!("ffmpeg {}", args.join(" "));
                        let child = Command::new(&self.ffmpeg)
                            .args(&args)
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::inherit())
                            .kill_on_drop(true)
                            .spawn()?;
                        *proc_guard = Some(LiveProc { child, pump: None });
                    }
                }
            }
            if let Ok(text) = tokio::fs::read_to_string(&playlist_path).await
                && text.lines().any(|l| !l.is_empty() && !l.starts_with('#'))
            {
                return Ok(rewrite_live_playlist(&text, query));
            }
            if Instant::now() > deadline {
                bail!("timed out waiting for live HLS playlist");
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    }

    /// Path to a live HLS `.ts` segment, if it exists and has a safe filename.
    pub fn live_segment(&self, s: &LiveSession, name: &str) -> Option<PathBuf> {
        if !name.ends_with(".ts") || name.contains('/') || name.contains('\\') || name.contains("..") {
            return None;
        }
        let path = s.dir.join(name);
        path.is_file().then_some(path)
    }

    /// Path of a finished segment (`Some(n)`) or the init segment (`None`),
    /// starting or restarting ffmpeg as needed and waiting for it.
    pub async fn file(&self, s: &Session, segment: Option<usize>) -> Result<PathBuf> {
        let n = segment.unwrap_or(0);
        if n >= s.segments() {
            bail!("no segment {n}");
        }
        if segment.is_some() {
            *s.wanted.lock().unwrap() = n;
        }
        let deadline = Instant::now() + WAIT;
        loop {
            {
                let mut run = s.run.lock().await;
                if let Some(r) = run.as_ref() {
                    s.refresh(&r.dir);
                }
                let ready = match segment {
                    Some(n) => s.done.lock().unwrap().get(&n).cloned(),
                    None => s.init.lock().unwrap().clone(),
                };
                if let Some(path) = ready {
                    return Ok(path);
                }
                let restart = match run.as_mut() {
                    None => true,
                    Some(r) => match r.child.try_wait()? {
                        // It finished without what we want: fail, or go again from here.
                        Some(status) if !status.success() => {
                            run.take();
                            bail!("ffmpeg failed ({status}) before segment {n}");
                        }
                        // Started right here and still didn't write it: our cut points are wrong.
                        Some(_) if r.first == n => bail!("ffmpeg finished without segment {n}"),
                        Some(_) => true,
                        // The init segment comes from whichever run is going.
                        None => segment.is_some() && s.far_from(r.first, n),
                    },
                };
                if restart {
                    if let Some(mut old) = run.take() {
                        let _ = old.child.kill().await;
                    }
                    *run = Some(self.spawn(s, n)?);
                }
            }
            if Instant::now() > deadline {
                bail!("timed out waiting for segment {n}");
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    fn spawn(&self, s: &Session, first: usize) -> Result<Run> {
        let dir = s.dir.join(format!("run{}", s.runs.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&dir)?;
        let args = ffmpeg_args(s, &self.encoder, first, &dir);
        tracing::info!(session = %s.id, first, "starting ffmpeg");
        tracing::debug!("ffmpeg {}", args.join(" "));
        let child = Command::new(&self.ffmpeg)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()?;
        Ok(Run { child, first, dir })
    }
}

impl Session {
    pub fn segments(&self) -> usize {
        self.bounds.len().saturating_sub(1)
    }

    /// Record what a run has finished, from the playlist ffmpeg keeps in its folder.
    fn refresh(&self, run_dir: &Path) {
        let Ok(text) = std::fs::read_to_string(run_dir.join("ffmpeg.m3u8")) else { return };
        let mut done = self.done.lock().unwrap();
        for name in text.lines().filter(|l| l.ends_with(".m4s")) {
            let Ok(n) = name.trim_end_matches(".m4s").parse::<usize>() else { continue };
            let path = run_dir.join(name);
            match done.get(&n) {
                // Not if `prune` already deleted it.
                None if path.exists() => {
                    done.insert(n, path);
                }
                // A run that went over segments another run had made: nothing will ask
                // for its copy, and `prune` only deletes what is recorded.
                Some(have) if *have != path && path.exists() => {
                    let _ = std::fs::remove_file(&path);
                }
                _ => {}
            }
        }
        if !done.is_empty() {
            self.init.lock().unwrap().get_or_insert_with(|| run_dir.join("init.mp4"));
        }
    }

    /// Seconds of media a run that started at `first` has finished past segment `wanted`.
    fn produced_ahead(&self, first: usize, wanted: usize) -> f64 {
        let done = self.done.lock().unwrap();
        let mut next = first;
        while done.contains_key(&next) {
            next += 1;
        }
        self.bounds[next.min(self.segments())] - self.bounds[wanted]
    }

    /// Forgets and deletes finished segments that end more than `behind` seconds before segment
    /// `wanted`. Deleted while `done` is locked, so `refresh` can't record one again in between.
    fn prune(&self, wanted: usize, behind: f64) {
        let floor = self.bounds[wanted] - behind;
        let mut done = self.done.lock().unwrap();
        let old: Vec<usize> = done.keys().copied().take_while(|&k| self.bounds[k + 1] < floor).collect();
        for path in old.iter().filter_map(|k| done.remove(k)) {
            let _ = std::fs::remove_file(path);
        }
    }

    /// True when segment `n` is behind this run's start or too far ahead of its progress.
    fn far_from(&self, first: usize, n: usize) -> bool {
        if n < first {
            return true;
        }
        let done = self.done.lock().unwrap();
        let mut next = first;
        while done.contains_key(&next) {
            next += 1;
        }
        let ahead = match self.plan.video {
            Some(VideoMode::Copy { .. }) => 120.0,
            _ => 30.0,
        };
        self.bounds[n] - self.bounds[next.min(self.segments())] > ahead
    }

    /// `query` is appended to every URL in it (the viewer's token).
    pub fn master_playlist(&self, query: &str) -> String {
        format!(
            "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-INDEPENDENT-SEGMENTS\n#EXT-X-STREAM-INF:BANDWIDTH={},AVERAGE-BANDWIDTH={},VIDEO-RANGE={}\nmain.m3u8{query}\n",
            self.bandwidth, self.average_bandwidth, self.video_range
        )
    }

    pub fn media_playlist(&self, query: &str) -> String {
        let durations: Vec<f64> = self.bounds.windows(2).map(|w| w[1] - w[0]).collect();
        let target = durations.iter().cloned().fold(1.0, f64::max).ceil() as u64;
        let mut out = format!(
            "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:{target}\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-INDEPENDENT-SEGMENTS\n#EXT-X-MAP:URI=\"init.mp4{query}\"\n"
        );
        for (i, d) in durations.iter().enumerate() {
            out.push_str(&format!("#EXTINF:{d:.6},\n{i}.m4s{query}\n"));
        }
        out.push_str("#EXT-X-ENDLIST\n");
        out
    }
}

/// `device` tells apart players of the same output (see `Hls::session`). The id starts with
/// the item id, which the API checks access against.
pub fn session_id(item: i64, plan: &HlsPlan, device: &str) -> String {
    format!("{item}-{}-{device}", plan.key())
}

/// Copy mode: ffmpeg is told to cut at every keyframe (`-hls_time` ~0), so the
/// segments are exactly the keyframe intervals whichever keyframe a run starts at.
pub fn keyframe_bounds(keyframes: &[f64], duration: f64) -> Vec<f64> {
    // The first keyframe opens segment 0; ffmpeg cuts at each one after it.
    let mut bounds = vec![0.0];
    for &k in keyframes.iter().skip(1) {
        if k > *bounds.last().unwrap() + 1e-3 && k < duration {
            bounds.push(k);
        }
    }
    bounds.push(duration.max(*bounds.last().unwrap() + 1e-3));
    bounds
}

/// Highest bitrate of any one segment's video, from the bytes after each keyframe.
fn peak_bps(bounds: &[f64], kf: &Keyframes) -> Option<u64> {
    if kf.sizes.len() != kf.times.len() || kf.sizes.is_empty() || bounds.len() < 2 {
        return None;
    }
    let inner = &bounds[1..bounds.len() - 1];
    let mut bytes = vec![0u64; bounds.len() - 1];
    for (&t, &size) in kf.times.iter().zip(&kf.sizes) {
        bytes[inner.partition_point(|&b| b <= t + 1e-3)] += size;
    }
    bytes.iter().enumerate()
        .map(|(i, &b)| (b as f64 * 8.0 / (bounds[i + 1] - bounds[i]).max(1e-3)) as u64)
        .max()
}

pub fn fixed_bounds(duration: f64, step: f64) -> Vec<f64> {
    let mut bounds: Vec<f64> = (0..).map(|i| i as f64 * step).take_while(|t| *t < duration).collect();
    if bounds.is_empty() {
        bounds.push(0.0);
    }
    bounds.push(duration.max(1e-3));
    bounds
}

fn ffmpeg_args(s: &Session, encoder: &Encoder, first: usize, dir: &Path) -> Vec<String> {
    let mut a: Vec<String> = ["-hide_banner", "-v", "error", "-nostdin", "-y"].map(String::from).to_vec();
    let encoding = matches!(s.plan.video, Some(VideoMode::Encode { .. }));
    if encoding {
        a.extend(encoder.input_args());
    }
    a.extend(["-copyts", "-start_at_zero"].map(String::from));
    // Seek even at 0: a run with no -ss lands on a slightly different timeline.
    // A copied run must start on its keyframe; nudging past it keeps float
    // rounding from landing on the previous one.
    let start = s.bounds[first] + if encoding || first == 0 { 0.0 } else { 0.001 };
    a.extend(["-ss".into(), format!("{start:.3}")]);
    a.extend(["-i".into(), s.path.to_string_lossy().into_owned()]);
    if let Some(v) = s.video_index {
        a.extend(["-map".into(), format!("0:{v}")]);
    }
    if let Some((i, _)) = s.plan.audio {
        a.extend(["-map".into(), format!("0:{i}")]);
    }
    match &s.plan.video {
        Some(VideoMode::Copy { tag }) => {
            a.extend(["-c:v", "copy"].map(String::from));
            if let Some(tag) = tag {
                a.extend(["-tag:v".into(), tag.to_string()]);
            }
        }
        Some(VideoMode::Encode { height, bitrate }) => a.extend(encoder.video_args(*height, *bitrate, GOP)),
        None => {}
    }
    match s.plan.audio.map(|(_, m)| m) {
        Some(AudioMode::Copy) => {
            a.extend(["-c:a", "copy"].map(String::from));
            // AAC from MPEG-TS carries ADTS headers, which MP4 can't hold.
            if s.audio_codec.as_deref() == Some("aac") {
                a.extend(["-bsf:a", "aac_adtstoasc"].map(String::from));
            }
        }
        Some(AudioMode::Aac) => a.extend(["-c:a", "aac", "-b:a", "192k", "-ac", "2"].map(String::from)),
        Some(AudioMode::Aac51) => a.extend(["-c:a", "aac", "-b:a", "384k", "-ac", "6"].map(String::from)),
        None => {}
    }
    let hls_time = if encoding { GOP.to_string() } else { "0.001".into() };
    a.extend([
        "-sn", "-dn", "-map_metadata", "-1",
        "-f", "hls",
        "-hls_time", &hls_time,
        "-hls_playlist_type", "event",
        "-hls_segment_type", "fmp4",
        "-hls_segment_options", "movflags=+frag_discont",
        "-hls_fmp4_init_filename", "init.mp4",
        "-start_number", &first.to_string(),
    ].map(String::from));
    a.extend([
        "-hls_segment_filename".into(),
        dir.join("%d.m4s").to_string_lossy().into_owned(),
        dir.join("ffmpeg.m3u8").to_string_lossy().into_owned(),
    ]);
    a
}

fn live_ffmpeg_args(s: &LiveSession, piped: bool) -> Vec<String> {
    let mut a: Vec<String> = ["-hide_banner", "-v", "error", "-y"].map(String::from).to_vec();
    if !piped {
        a.push("-nostdin".into());
        let ua = s
            .user_agent
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(crate::iptv::DEFAULT_IPTV_USER_AGENT);
        a.extend(["-user_agent".into(), ua.to_string()]);
        if let Some(ref_url) = s.referrer.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            a.extend(["-headers".into(), format!("Referer: {ref_url}\r\n")]);
        }
        if s.url.starts_with("http://") || s.url.starts_with("https://") {
            a.extend(["-reconnect", "1", "-reconnect_streamed", "1", "-reconnect_delay_max", "5"].map(String::from));
        }
    }
    a.extend([
        "-i".into(),
        if piped { "pipe:0".into() } else { s.url.clone() },
        "-c".into(),
        "copy".into(),
        "-f".into(),
        "hls".into(),
        "-hls_time".into(),
        "2".into(),
        "-hls_list_size".into(),
        "6".into(),
        "-hls_flags".into(),
        "delete_segments+append_list".into(),
        "-hls_segment_filename".into(),
        s.dir.join("seg%d.ts").to_string_lossy().into_owned(),
        s.dir.join("index.m3u8").to_string_lossy().into_owned(),
    ]);
    a
}

fn rewrite_live_playlist(text: &str, query: &str) -> String {
    if query.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + 64);
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            out.push_str(line);
        } else {
            out.push_str(trimmed);
            out.push_str(query);
        }
        out.push('\n');
    }
    out
}

/// Convert an audio file Apple players can't open into AAC, once.
pub async fn audio_aac(ffmpeg: &str, src: &Path, dest: &Path) -> Result<()> {
    if dest.exists() {
        return Ok(());
    }
    let tmp = dest.with_extension("tmp.m4a");
    let out = Command::new(ffmpeg)
        .args(["-hide_banner", "-v", "error", "-nostdin", "-y", "-i"])
        .arg(src)
        .args(["-vn", "-c:a", "aac", "-b:a", "256k", "-movflags", "+faststart"])
        .arg(&tmp)
        .kill_on_drop(true)
        .output()
        .await?;
    if !out.status.success() {
        bail!("ffmpeg aac failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    tokio::fs::rename(&tmp, dest).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds() {
        assert_eq!(keyframe_bounds(&[0.0, 1.5, 4.0, 4.0, 9.0], 10.0), vec![0.0, 1.5, 4.0, 9.0, 10.0]);
        assert_eq!(keyframe_bounds(&[0.04, 2.0], 3.0), vec![0.0, 2.0, 3.0]);
        assert_eq!(fixed_bounds(13.0, 6.0), vec![0.0, 6.0, 12.0, 13.0]);
        assert_eq!(fixed_bounds(12.0, 6.0), vec![0.0, 6.0, 12.0]);
    }

    #[test]
    fn peak_is_the_densest_segment() {
        // Keyframes at 4.0 twice collapse into one segment; 2.5 s holding 3 MB is the peak.
        let kf = Keyframes { times: vec![0.0, 1.5, 4.0, 4.0, 9.0], sizes: vec![1_000_000, 3_000_000, 500_000, 500_000, 125_000] };
        let bounds = keyframe_bounds(&kf.times, 10.0);
        assert_eq!(peak_bps(&bounds, &kf), Some(9_600_000));
        assert_eq!(peak_bps(&bounds, &Keyframes { times: kf.times.clone(), sizes: vec![] }), None);
    }

    /// AAC copied from MPEG-TS, starting mid-file: the case that failed on a real library.
    #[tokio::test]
    async fn copies_ts_aac_from_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("in.ts");
        let made = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i", "testsrc2=s=320x240:r=24:d=20", "-f", "lavfi", "-i", "sine=d=20",
                   "-c:v", "libx264", "-preset", "ultrafast", "-g", "48", "-c:a", "aac"])
            .arg(&src)
            .status()
            .unwrap();
        assert!(made.success());
        let info = crate::probe::probe("ffprobe", &src).await.unwrap();
        let keyframes = crate::probe::keyframes("ffprobe", &src).await.unwrap();
        let item = Item { id: 1, path: src.to_string_lossy().into(), duration: info.duration, info: info.clone(), ..Default::default() };
        let crate::playback::Plan::Hls(plan) = crate::playback::plan(&info, &Default::default()) else { panic!("expected HLS") };
        assert_eq!(plan.audio.map(|(_, m)| m), Some(AudioMode::Copy));

        let hls = Hls::new(dir.path().join("t"), "ffmpeg".into(), Encoder::Software).unwrap();
        let s = hls.session(&item, plan, Some(&keyframes), "d").unwrap();
        assert!(s.master_playlist("").contains("AVERAGE-BANDWIDTH="));
        let last = s.segments() - 2;
        hls.file(&s, Some(last)).await.unwrap();
        hls.file(&s, None).await.unwrap();

        // Throttling stops the run and drops segments behind the player; asking again restarts.
        let first = hls.file(&s, Some(0)).await.unwrap();
        hls.file(&s, Some(last)).await.unwrap();
        // Any run counts as too far ahead, however far it has got.
        hls.throttle_to(f64::NEG_INFINITY, 0.0).await;
        assert!(s.run.lock().await.is_none());
        assert!(!first.exists(), "segment 0 is pruned");
        assert!(hls.file(&s, Some(0)).await.unwrap().exists());
        hls.file(&s, Some(1)).await.unwrap();
    }

    /// A run that goes over segments another run made: its copies are deleted, not leaked,
    /// and a pruned segment isn't recorded again.
    #[test]
    fn overlapping_runs_and_pruning_leave_one_copy() {
        let dir = tempfile::tempdir().unwrap();
        let hls = Hls::new(dir.path().join("t"), "ffmpeg".into(), Encoder::Software).unwrap();
        let info = crate::probe::MediaInfo { duration: 60.0, ..Default::default() };
        let item = Item { id: 3, path: "/x.avi".into(), info, ..Default::default() };
        let plan = HlsPlan { video: Some(VideoMode::Encode { height: 480, bitrate: 1_000_000 }), audio: None };
        let s = hls.session(&item, plan.clone(), None, "d").unwrap();
        assert_ne!(s.id, hls.session(&item, plan, None, "e").unwrap().id, "a session per device");
        let run = |name: &str, segments: std::ops::Range<usize>| {
            let run = s.dir.join(name);
            std::fs::create_dir_all(&run).unwrap();
            let mut list = String::new();
            for n in segments {
                std::fs::write(run.join(format!("{n}.m4s")), b"x").unwrap();
                list.push_str(&format!("#EXTINF:6,\n{n}.m4s\n"));
            }
            std::fs::write(run.join("ffmpeg.m3u8"), list).unwrap();
            run
        };
        let a = run("run0", 0..4);
        s.refresh(&a);
        let b = run("run1", 2..6);
        s.refresh(&b);
        assert!(s.done.lock().unwrap().get(&2) == Some(&a.join("2.m4s")));
        assert!(!b.join("2.m4s").exists() && !b.join("3.m4s").exists(), "run1's copies of 2 and 3 are deleted");
        assert!(s.done.lock().unwrap().get(&4) == Some(&b.join("4.m4s")));

        // The player is at segment 5 (30 s): with 10 s kept behind, 0..=2 go.
        s.prune(5, 10.0);
        assert!(!a.join("0.m4s").exists() && !a.join("2.m4s").exists() && a.join("3.m4s").exists());
        s.refresh(&a);
        assert_eq!(s.done.lock().unwrap().keys().copied().collect::<Vec<_>>(), vec![3, 4, 5]);
    }

    /// HEVC in Matroska with DTS 5.1: the video is copied (tagged hvc1), the audio becomes 5.1 AAC.
    #[tokio::test]
    async fn copies_mkv_hevc_and_encodes_dts() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("in.mkv");
        let made = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i", "testsrc2=s=320x240:r=24:d=12", "-f", "lavfi", "-i", "sine=d=12",
                   "-filter_complex", "[1:a]pan=5.1|c0=c0|c1=c0|c2=c0|c3=c0|c4=c0|c5=c0[a]", "-map", "0:v", "-map", "[a]",
                   "-c:v", "libx265", "-preset", "ultrafast", "-x265-params", "keyint=48:log-level=error",
                   "-c:a", "dca", "-strict", "-2"])
            .arg(&src)
            .status()
            .unwrap();
        assert!(made.success());
        let info = crate::probe::probe("ffprobe", &src).await.unwrap();
        let keyframes = crate::probe::keyframes("ffprobe", &src).await.unwrap();
        let item = Item { id: 2, path: src.to_string_lossy().into(), duration: info.duration, info: info.clone(), ..Default::default() };
        let req = crate::playback::Request { mode: Some("hls".into()), ..Default::default() };
        let crate::playback::Plan::Hls(plan) = crate::playback::plan(&info, &req) else { panic!("expected HLS") };
        assert_eq!(plan.video, Some(VideoMode::Copy { tag: Some("hvc1") }));
        assert_eq!(plan.audio.map(|(_, m)| m), Some(AudioMode::Aac51));

        let hls = Hls::new(dir.path().join("t"), "ffmpeg".into(), Encoder::Software).unwrap();
        let s = hls.session(&item, plan, Some(&keyframes), "d").unwrap();
        let seg = hls.file(&s, Some(1)).await.unwrap();
        let init = hls.file(&s, None).await.unwrap();
        let joined = dir.path().join("joined.mp4");
        std::fs::write(&joined, [std::fs::read(init).unwrap(), std::fs::read(seg).unwrap()].concat()).unwrap();
        let out = std::process::Command::new("ffprobe")
            .args(["-v", "error", "-show_entries", "stream=codec_name,codec_tag_string", "-of", "csv=p=0"])
            .arg(&joined)
            .output()
            .unwrap();
        let streams = String::from_utf8_lossy(&out.stdout);
        assert!(streams.contains("hevc,hvc1") && streams.contains("aac"), "{streams}");
    }

    #[test]
    fn live_ffmpeg_args_sanitizes_ua_and_supports_piped_mode() {
        let dir = tempfile::tempdir().unwrap();
        let hls = Hls::new(dir.path().join("hls"), "ffmpeg".into(), Encoder::Software).unwrap();
        let s = hls
            .live_session(1, "http://stream.example.com/live.ts", None, None, None)
            .unwrap();
        let direct = live_ffmpeg_args(&s, false);
        let ua_idx = direct.iter().position(|a| a == "-user_agent").unwrap();
        assert_eq!(direct[ua_idx + 1], crate::iptv::DEFAULT_IPTV_USER_AGENT);
        assert!(!direct.iter().any(|a| a == "-headers"));
        assert!(direct.windows(2).any(|w| w[0] == "-i" && w[1] == "http://stream.example.com/live.ts"));

        let piped = live_ffmpeg_args(&s, true);
        assert!(piped.windows(2).any(|w| w[0] == "-i" && w[1] == "pipe:0"));
        assert!(!piped.iter().any(|a| a == "-nostdin"));
        assert!(!piped.iter().any(|a| a == "-user_agent"));
        assert!(!piped.iter().any(|a| a == "-headers"));
    }

    #[tokio::test]
    async fn piped_live_session_repackages_http_ts_stream() {
        use axum::Router;
        use axum::routing::get;

        let dir = tempfile::tempdir().unwrap();
        let ts_path = dir.path().join("sample.ts");
        let made = std::process::Command::new("ffmpeg")
            .args([
                "-v", "error", "-f", "lavfi", "-i", "testsrc2=s=160x120:r=15:d=6",
                "-f", "lavfi", "-i", "sine=d=6",
                "-c:v", "libx264", "-preset", "ultrafast", "-g", "30",
                "-c:a", "aac", "-f", "mpegts",
            ])
            .arg(&ts_path)
            .status()
            .unwrap();
        assert!(made.success());
        let ts_bytes = std::fs::read(&ts_path).unwrap();

        let router = Router::new().route(
            "/live.ts",
            get({
                let ts_bytes = ts_bytes.clone();
                move || {
                    let ts_bytes = ts_bytes.clone();
                    async move { ([("content-type", "video/mp2t")], ts_bytes) }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let iptv = Arc::new(crate::iptv::Iptv::new(crate::db::Db::memory(), None, dir.path().join("logos")).unwrap());
        let hls = Hls::new(dir.path().join("hls"), "ffmpeg".into(), Encoder::Software).unwrap();
        let session = hls
            .live_session(7, &format!("http://{addr}/live.ts"), None, None, Some(iptv))
            .unwrap();
        let playlist = hls.live_playlist(&session, "?t=tok").await.unwrap();
        assert!(playlist.contains("#EXTM3U"));
        let seg_line = playlist.lines().find(|l| l.contains(".ts?t=tok")).unwrap();
        let seg_name = seg_line.split('?').next().unwrap();
        assert!(hls.live_segment(&session, seg_name).is_some());
    }
}

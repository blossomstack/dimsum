//! One picture per item: a poster or cover next to the file, embedded cover
//! art, or a frame grabbed from the video.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Result, bail};
use tokio::process::Command;
use tokio::sync::{Semaphore, watch};

use crate::db::Item;

const NAMES: &[&str] = &["poster", "cover", "folder", "front"];
const EXTS: &[&str] = &["jpg", "jpeg", "png"];

type InflightResult = std::result::Result<(), String>;

/// Coordinates thumbnail/frame extractions with bounded concurrency and
/// single-flight deduplication per destination path.
pub struct Thumbs {
    semaphore: Arc<Semaphore>,
    inflight: std::sync::Mutex<HashMap<PathBuf, watch::Receiver<Option<InflightResult>>>>,
}

impl Default for Thumbs {
    fn default() -> Self {
        Self::new(default_concurrency())
    }
}

fn default_concurrency() -> usize {
    let cpus = std::thread::available_parallelism().map(usize::from).unwrap_or(2);
    (cpus / 2).clamp(2, 4)
}

enum Role {
    Leader(watch::Sender<Option<InflightResult>>),
    Waiter(watch::Receiver<Option<InflightResult>>),
}

struct InflightGuard<'a> {
    inflight: &'a std::sync::Mutex<HashMap<PathBuf, watch::Receiver<Option<InflightResult>>>>,
    key: PathBuf,
}

impl Drop for InflightGuard<'_> {
    fn drop(&mut self) {
        let mut map = self.inflight.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(&self.key);
    }
}

impl Thumbs {
    pub fn new(max_concurrent: usize) -> Self {
        Self {
            semaphore: Arc::new(Semaphore::new(max_concurrent.max(1))),
            inflight: std::sync::Mutex::new(HashMap::new()),
        }
    }

    /// Extract a JPEG thumbnail/cover for `item` to `dest`, bounded by the
    /// concurrency cap and deduplicated across concurrent callers for `dest`.
    pub async fn extract(&self, ffmpeg: &str, item: &Item, dest: &Path) -> Result<()> {
        self.run(dest, || extract(ffmpeg, item, dest)).await
    }

    /// Coordinate an extraction for `dest` so at most `max_concurrent` run
    /// simultaneously and concurrent callers for the same `dest` share one run.
    pub async fn run<F, Fut>(&self, dest: &Path, work: F) -> Result<()>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<()>>,
    {
        let tx = loop {
            if dest.exists() {
                return Ok(());
            }
            let role = {
                let mut map = self.inflight.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(rx) = map.get(dest) {
                    Role::Waiter(rx.clone())
                } else {
                    let (tx, rx) = watch::channel(None);
                    map.insert(dest.to_path_buf(), rx);
                    Role::Leader(tx)
                }
            };
            match role {
                Role::Leader(tx) => break tx,
                Role::Waiter(mut rx) => loop {
                    if let Some(res) = rx.borrow().clone() {
                        return res.map_err(anyhow::Error::msg);
                    }
                    if rx.changed().await.is_err() {
                        if let Some(res) = rx.borrow().clone() {
                            return res.map_err(anyhow::Error::msg);
                        }
                        // Leader was cancelled before finishing; retry as leader or waiter.
                        break;
                    }
                },
            }
        };

        // Declared after `tx` so on cancellation `_guard` drops first, removing
        // `dest` from `inflight` before `tx` drops and wakes waiters.
        let guard = InflightGuard { inflight: &self.inflight, key: dest.to_path_buf() };
        let res = async {
            let _permit = self.semaphore.acquire().await.map_err(|_| anyhow::anyhow!("thumbnail semaphore closed"))?;
            if dest.exists() {
                return Ok(());
            }
            work().await
        }
        .await;
        drop(guard);
        let outcome = res.as_ref().map(|_| ()).map_err(|e| format!("{e:#}"));
        let _ = tx.send(Some(outcome));
        res
    }
}

/// A picture already on disk for this item: `<file>.jpg` or `<file>-poster.jpg`
/// beside it, then a poster/cover/folder image in its folder or the one above.
pub fn local(item: &Item) -> Option<PathBuf> {
    let path = Path::new(&item.path);
    let stem = path.file_stem()?.to_string_lossy();
    let dir = path.parent()?;
    let mut candidates = Vec::new();
    for ext in EXTS {
        candidates.push(dir.join(format!("{stem}.{ext}")));
        candidates.push(dir.join(format!("{stem}-poster.{ext}")));
    }
    for d in [Some(dir), dir.parent()].into_iter().flatten() {
        for name in NAMES {
            for ext in EXTS {
                candidates.push(d.join(format!("{name}.{ext}")));
            }
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

fn unique_tmp_path(dest: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    dest.with_extension(format!("tmp-{}-{n}.jpg", std::process::id()))
}

struct TempFileGuard {
    path: Option<PathBuf>,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn path(&self) -> &Path {
        self.path.as_deref().expect("temp path active")
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(path) = &self.path {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Make a JPEG from the file itself (embedded cover or a video frame), cached at `dest`.
pub async fn extract(ffmpeg: &str, item: &Item, dest: &Path) -> Result<()> {
    if dest.exists() {
        return Ok(());
    }
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-v", "error", "-nostdin", "-y"]);
    if let Some(video) = &item.info.video {
        let at = (item.duration * 0.1).min(300.0);
        cmd.args(["-ss", &format!("{at:.1}"), "-i"]).arg(&item.path)
            .args(["-map", &format!("0:{}", video.index)]);
    } else if item.info.has_cover {
        cmd.arg("-i").arg(&item.path).args(["-map", "0:v:0"]);
    } else {
        bail!("no picture in {}", item.path);
    }
    let mut tmp = TempFileGuard::new(unique_tmp_path(dest));
    // From video, the most typical of ~2 s of frames (skips fades and black), wide
    // enough for a TV backdrop. Covers stay small.
    let vf = if item.info.video.is_some() { "thumbnail=48,scale='min(1280,iw)':-2" } else { "scale=600:-2" };
    cmd.args(["-frames:v", "1", "-vf", vf, "-q:v", "3"]).arg(tmp.path());
    let out = cmd.kill_on_drop(true).output().await?;
    if !out.status.success() || !tmp.path().exists() {
        bail!("ffmpeg picture failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    tokio::fs::rename(tmp.path(), dest).await?;
    tmp.disarm();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;
    use tokio::sync::Notify;

    #[tokio::test]
    async fn concurrency_cap_is_respected() {
        let dir = tempfile::tempdir().unwrap();
        let thumbs = Arc::new(Thumbs::new(2));
        let active = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let runs = Arc::new(AtomicUsize::new(0));

        let mut handles = Vec::new();
        for i in 0..8 {
            let thumbs = thumbs.clone();
            let active = active.clone();
            let max_active = max_active.clone();
            let runs = runs.clone();
            let dest = dir.path().join(format!("item-{i}.jpg"));
            handles.push(tokio::spawn(async move {
                thumbs
                    .run(&dest, || async {
                        let cur = active.fetch_add(1, Ordering::SeqCst) + 1;
                        max_active.fetch_max(cur, Ordering::SeqCst);
                        runs.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(25)).await;
                        tokio::fs::write(&dest, b"jpg").await?;
                        active.fetch_sub(1, Ordering::SeqCst);
                        Ok(())
                    })
                    .await
            }));
        }

        for h in handles {
            h.await.unwrap().unwrap();
        }
        assert_eq!(runs.load(Ordering::SeqCst), 8);
        assert!(max_active.load(Ordering::SeqCst) <= 2);
        assert_eq!(max_active.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn deduplicates_inflight_success() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("same.jpg");
        let thumbs = Arc::new(Thumbs::new(4));
        let runs = Arc::new(AtomicUsize::new(0));
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());

        let mut handles = Vec::new();
        for _ in 0..6 {
            let thumbs = thumbs.clone();
            let dest = dest.clone();
            let runs = runs.clone();
            let started = started.clone();
            let release = release.clone();
            handles.push(tokio::spawn(async move {
                thumbs
                    .run(&dest, || async {
                        runs.fetch_add(1, Ordering::SeqCst);
                        started.notify_one();
                        release.notified().await;
                        tokio::fs::write(&dest, b"thumb").await?;
                        Ok(())
                    })
                    .await
            }));
        }

        // Wait until the leader is running, then let all waiters attach before releasing.
        started.notified().await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        release.notify_one();

        for h in handles {
            h.await.unwrap().unwrap();
        }
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        assert!(dest.exists());

        // Subsequent call sees cached file and does not re-run work.
        thumbs
            .run(&dest, || async {
                runs.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
            .await
            .unwrap();
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn deduplicates_inflight_failure() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("broken.jpg");
        let thumbs = Arc::new(Thumbs::new(4));
        let runs = Arc::new(AtomicUsize::new(0));
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());

        let mut handles = Vec::new();
        for _ in 0..5 {
            let thumbs = thumbs.clone();
            let dest = dest.clone();
            let runs = runs.clone();
            let started = started.clone();
            let release = release.clone();
            handles.push(tokio::spawn(async move {
                thumbs
                    .run(&dest, || async {
                        runs.fetch_add(1, Ordering::SeqCst);
                        started.notify_one();
                        release.notified().await;
                        bail!("ffmpeg failed");
                    })
                    .await
            }));
        }

        started.notified().await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        release.notify_one();

        for h in handles {
            let err = h.await.unwrap().unwrap_err();
            assert!(err.to_string().contains("ffmpeg failed"), "unexpected error: {err}");
        }
        assert_eq!(runs.load(Ordering::SeqCst), 1);

        // After failure, a subsequent call can retry cleanly.
        thumbs
            .run(&dest, || async {
                runs.fetch_add(1, Ordering::SeqCst);
                tokio::fs::write(&dest, b"ok").await?;
                Ok(())
            })
            .await
            .unwrap();
        assert_eq!(runs.load(Ordering::SeqCst), 2);
        assert!(dest.exists());
    }

    #[tokio::test]
    async fn leader_cancellation_hands_off_to_waiter() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("cancelled.jpg");
        let thumbs = Arc::new(Thumbs::new(2));
        let started = Arc::new(Notify::new());

        let leader = {
            let thumbs = thumbs.clone();
            let dest = dest.clone();
            let started = started.clone();
            tokio::spawn(async move {
                thumbs
                    .run(&dest, || async {
                        started.notify_one();
                        std::future::pending::<Result<()>>().await
                    })
                    .await
            })
        };

        started.notified().await;

        let waiter = {
            let thumbs = thumbs.clone();
            let dest = dest.clone();
            tokio::spawn(async move {
                thumbs
                    .run(&dest, || async {
                        tokio::fs::write(&dest, b"recovered").await?;
                        Ok(())
                    })
                    .await
            })
        };

        tokio::time::sleep(Duration::from_millis(20)).await;
        leader.abort();
        let _ = leader.await;

        waiter.await.unwrap().unwrap();
        assert!(dest.exists());
    }

    #[test]
    fn unique_tmp_paths_never_collide() {
        let dest = Path::new("/tmp/cache/123-456-v2.jpg");
        let paths: HashSet<PathBuf> = (0..32).map(|_| unique_tmp_path(dest)).collect();
        assert_eq!(paths.len(), 32);
        for p in &paths {
            assert_eq!(p.parent(), dest.parent());
            assert_eq!(p.extension().and_then(|e| e.to_str()), Some("jpg"));
            assert_ne!(p, dest);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn extract_cleans_up_stale_tmp_on_failure() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fake-ffmpeg.sh");
        // Write a partial output file to the last argument (the temp path) and fail.
        std::fs::write(&script, "#!/bin/sh\nfor last; do :; done\nprintf 'partial' > \"$last\"\nexit 1\n").unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();

        let cache = dir.path().join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        let dest = cache.join("42-100-v2.jpg");

        let mut item = Item {
            path: dir.path().join("song.m4a").to_string_lossy().into_owned(),
            ..Default::default()
        };
        item.info.has_cover = true;

        let err = extract(script.to_str().unwrap(), &item, &dest).await.unwrap_err();
        assert!(err.to_string().contains("ffmpeg picture failed"));
        assert!(!dest.exists());

        let remaining: Vec<_> = std::fs::read_dir(&cache).unwrap().collect();
        assert!(remaining.is_empty(), "stale temp files left behind: {remaining:?}");
    }
}

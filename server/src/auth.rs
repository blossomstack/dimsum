//! Viewers and what they may see. The owner sees everything and manages viewers;
//! a viewer sees only items under their allowed folders.
//!
//! A device signs in once and keeps a token. Players and image loaders can't add
//! headers, so the token is also accepted as `?t=`, and HLS playlists carry it on.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use argon2::Argon2;
use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use axum::extract::FromRequestParts;
use axum::http::StatusCode;
use axum::http::request::Parts;
use sha2::{Digest, Sha256};

use crate::api::{App, Error};
use crate::config::Config;
use crate::db::{Folder, Item};

pub fn hash_secret(secret: &str) -> Result<String> {
    Ok(Argon2::default().hash_password(secret.as_bytes()).map_err(|e| anyhow::anyhow!("{e}"))?.to_string())
}

pub fn check_secret(secret: &str, hash: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|h| Argon2::default().verify_password(secret.as_bytes(), &h).is_ok())
}

/// A new random token, and the hash the server keeps of it.
pub fn new_token() -> Result<(String, String)> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("{e}"))?;
    let token = hex(&bytes);
    let hash = token_hash(&token);
    Ok((token, hash))
}

pub fn token_hash(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Five wrong tries lock a viewer for a minute, so a 4-digit PIN can't be run through.
#[derive(Default)]
pub struct Throttle(Mutex<HashMap<i64, (u32, Instant)>>);

impl Throttle {
    const TRIES: u32 = 5;
    const LOCK: Duration = Duration::from_secs(60);

    pub fn locked(&self, viewer: i64) -> bool {
        let map = self.0.lock().unwrap();
        map.get(&viewer).is_some_and(|(n, at)| *n >= Self::TRIES && at.elapsed() < Self::LOCK)
    }

    pub fn record(&self, viewer: i64, ok: bool) {
        let mut map = self.0.lock().unwrap();
        if ok {
            map.remove(&viewer);
            return;
        }
        let e = map.entry(viewer).or_insert((0, Instant::now()));
        if e.1.elapsed() >= Self::LOCK {
            *e = (0, Instant::now());
        }
        e.0 += 1;
        e.1 = Instant::now();
    }
}

/// The signed-in viewer of a request.
pub struct Access {
    pub viewer: i64,
    pub owner: bool,
    folders: Vec<Folder>,
    pub token: String,
}

impl Access {
    pub fn sees(&self, item: &Item, config: &Config) -> bool {
        self.owner || self.folders.iter().any(|f| f.library == item.library && within(item, f, config))
    }

    pub fn sees_library(&self, library: &str) -> bool {
        self.owner || self.folders.iter().any(|f| f.library == library)
    }

    /// Appended to URLs the server hands out, for players that can't send headers.
    pub fn query(&self) -> String {
        format!("?t={}", self.token)
    }
}

fn within(item: &Item, folder: &Folder, config: &Config) -> bool {
    let Some(lib) = config.libraries.iter().find(|l| l.name == folder.library) else { return false };
    let Ok(rel) = Path::new(&item.path).strip_prefix(&lib.path) else { return false };
    let want: Vec<&str> = folder.path.split('/').filter(|p| !p.is_empty()).collect();
    let have: Vec<&OsStr> = rel.iter().collect();
    // The last part is the file itself, so the folder must sit strictly above it.
    have.len() > want.len() && want.iter().zip(&have).all(|(w, h)| OsStr::new(w) == *h)
}

fn token_of(parts: &Parts) -> Option<String> {
    if let Some(h) = parts.headers.get(axum::http::header::AUTHORIZATION).and_then(|v| v.to_str().ok())
        && let Some(t) = h.strip_prefix("Bearer ")
    {
        return Some(t.trim().to_string());
    }
    parts.uri.query()?.split('&').find_map(|kv| kv.strip_prefix("t=")).map(str::to_string)
}

impl FromRequestParts<Arc<App>> for Access {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, app: &Arc<App>) -> Result<Self, Self::Rejection> {
        let unauthorized = || Error(StatusCode::UNAUTHORIZED, "sign in first".into());
        let token = token_of(parts).ok_or_else(unauthorized)?;
        let viewer_id = app.db.session(&token_hash(&token))?.ok_or_else(unauthorized)?;
        let viewer = app.db.viewer(viewer_id)?.ok_or_else(unauthorized)?;
        Ok(Access { viewer: viewer.id, owner: viewer.owner, folders: viewer.folders, token })
    }
}

/// Only the owner gets past this.
pub struct Owner;

impl FromRequestParts<Arc<App>> for Owner {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, app: &Arc<App>) -> Result<Self, Self::Rejection> {
        let access = Access::from_request_parts(parts, app).await?;
        if !access.owner {
            return Err(Error(StatusCode::FORBIDDEN, "only the owner can do that".into()));
        }
        Ok(Owner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Library, LibraryKind};

    fn config() -> Config {
        let mut c: Config = toml::from_str("data_dir = \"/tmp\"").unwrap();
        c.libraries.push(Library { name: "Videos".into(), kind: LibraryKind::Movies, path: "/media/videos".into() });
        c
    }

    fn item(path: &str) -> Item {
        Item { library: "Videos".into(), path: path.into(), ..Default::default() }
    }

    fn viewer(folders: &[&str]) -> Access {
        Access {
            viewer: 2,
            owner: false,
            folders: folders.iter().map(|p| Folder { library: "Videos".into(), path: p.to_string() }).collect(),
            token: "t".into(),
        }
    }

    #[test]
    fn folders_cover_their_contents_only() {
        let c = config();
        let kids = viewer(&["Kids"]);
        assert!(kids.sees(&item("/media/videos/Kids/Cartoon.mkv"), &c));
        assert!(kids.sees(&item("/media/videos/Kids/Show/S01E01.mkv"), &c));
        assert!(!kids.sees(&item("/media/videos/Kids Extra/x.mkv"), &c), "a sibling with the same prefix");
        assert!(!kids.sees(&item("/media/videos/Adults/x.mkv"), &c));
        assert!(!kids.sees(&item("/media/videos/Kids.mkv"), &c));
        assert!(!kids.sees(&Item { library: "Music".into(), path: "/media/videos/Kids/a.mkv".into(), ..Default::default() }, &c));

        let nested = viewer(&["Kids/Show"]);
        assert!(nested.sees(&item("/media/videos/Kids/Show/S01E01.mkv"), &c));
        assert!(!nested.sees(&item("/media/videos/Kids/Cartoon.mkv"), &c));

        let whole = viewer(&[""]);
        assert!(whole.sees(&item("/media/videos/anything/at/all.mkv"), &c));
        assert!(whole.sees_library("Videos") && !whole.sees_library("Music"));

        assert!(!viewer(&[]).sees(&item("/media/videos/Kids/a.mkv"), &c));
        assert!(Access { owner: true, ..viewer(&[]) }.sees(&item("/media/videos/Adults/x.mkv"), &c));
    }

    #[test]
    fn secrets_and_tokens() {
        let h = hash_secret("1234").unwrap();
        assert!(check_secret("1234", &h));
        assert!(!check_secret("1235", &h));
        assert!(!check_secret("1234", "not a hash"));
        let (t, hash) = new_token().unwrap();
        assert_eq!((t.len(), hash), (64, token_hash(&t)));
    }

    #[test]
    fn throttle_locks_after_five_misses() {
        let t = Throttle::default();
        for _ in 0..4 {
            t.record(1, false);
        }
        assert!(!t.locked(1));
        t.record(1, false);
        assert!(t.locked(1) && !t.locked(2));
        t.record(1, true);
        assert!(!t.locked(1));
    }
}

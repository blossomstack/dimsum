//! Viewers and what they may see. The owner sees everything and manages viewers;
//! a viewer sees only the registered folders the owner picked for them.
//!
//! A device signs in once and keeps a token. Players and image loaders can't add
//! headers, so the token is also accepted as `?t=`, and HLS playlists carry it on.

use std::collections::HashMap;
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
use crate::db::Item;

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

    /// Counts a try before the code is checked, so tries sent at once can't all
    /// slip past the lock while the slow check runs. False while locked.
    pub fn attempt(&self, viewer: i64) -> bool {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let e = map.entry(viewer).or_insert((0, Instant::now()));
        if e.1.elapsed() >= Self::LOCK {
            *e = (0, Instant::now());
        }
        if e.0 >= Self::TRIES {
            return false;
        }
        e.0 += 1;
        e.1 = Instant::now();
        true
    }

    /// The right code: forget the misses.
    pub fn succeeded(&self, viewer: i64) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(&viewer);
    }
}

/// The signed-in viewer of a request.
pub struct Access {
    pub viewer: i64,
    pub owner: bool,
    /// Registered folders this request may see: all of them for an unscoped owner,
    /// or the ticked ones still in the config.
    libraries: Vec<String>,
    pub token: String,
}

impl Access {
    pub fn sees(&self, item: &Item) -> bool {
        self.sees_library(&item.library)
    }

    pub fn sees_library(&self, library: &str) -> bool {
        self.libraries.iter().any(|l| l == library)
    }

    pub fn libraries(&self) -> &[String] {
        &self.libraries
    }

    /// Appended to URLs the server hands out, for players that can't send headers.
    pub fn query(&self) -> String {
        format!("?t={}", self.token)
    }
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
        // Items of a folder no longer in the config aren't served to anyone, and a
        // grant for such a folder means nothing.
        let libraries = app
            .config
            .libraries
            .iter()
            .map(|l| l.name.clone())
            .filter(|l| (viewer.owner && !viewer.libraries_scoped) || viewer.libraries.contains(l))
            .collect();
        Ok(Access { viewer: viewer.id, owner: viewer.owner, libraries, token })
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

    #[test]
    fn viewers_see_their_registered_folders_only() {
        let access = |owner: bool, libs: &[&str]| Access { viewer: 2, owner, libraries: libs.iter().map(|l| l.to_string()).collect(), token: "t".into() };
        let item = |lib: &str| Item { library: lib.into(), ..Default::default() };
        let kids = access(false, &["Kids", "Music"]);
        assert!(kids.sees(&item("Kids")) && kids.sees(&item("Music")));
        assert!(!kids.sees(&item("Films")) && !kids.sees_library("Films"));
        assert!(!access(false, &[]).sees(&item("Kids")));
        assert!(access(true, &["Films"]).sees(&item("Films")));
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
        for _ in 0..5 {
            assert!(t.attempt(1), "tries 1-5 go through");
        }
        assert!(!t.attempt(1) && t.attempt(2), "the sixth is refused, before any check");
        t.succeeded(1);
        assert!(t.attempt(1));
        t.0.lock().unwrap().insert(3, (5, Instant::now() - Throttle::LOCK));
        assert!(t.attempt(3), "the lock lifts after a minute");
    }
}

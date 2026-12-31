//! Dimsum's domain logic and HTTP handlers, independent of where they run.
//!
//! The platform is reached only through four seams, so the same handlers can back the
//! native server and, later, a `wasm32-wasip2` wisp component:
//! - [`db::Store`]: the database (SQLite natively).
//! - [`media::MediaWorker`]: ffmpeg and ffprobe, HLS sessions, IPTV upstream traffic.
//! - [`outbound::Outbound`]: HTTP for metadata lookups.
//! - [`jobs::Jobs`]: background work (rescans, backfills, IPTV refresh, cover lookups).

pub mod albums;
pub mod api;
pub mod art;
pub mod auth;
pub mod config;
pub mod covers;
pub mod db;
pub mod iptv;
pub mod jobs;
pub mod media;
pub mod names;
pub mod outbound;
pub mod playback;
pub mod probe;
pub mod scan;
pub mod subs;

//! Dimsum's domain logic and HTTP handlers, independent of where they run.
//!
//! The platform is reached only through five seams, so the same handlers can back the
//! native server and a `wasm32-wasip2` wisp component:
//! - [`db::Store`]: the database (SQLite natively, Postgres on wisp).
//! - [`media::MediaWorker`]: ffmpeg and ffprobe, HLS sessions, IPTV upstream traffic.
//! - [`files::FileServer`]: serving media/cache/segment files with HTTP Range support.
//! - [`outbound::Outbound`]: HTTP for metadata lookups.
//! - [`jobs::Jobs`]: background work (rescans, backfills, IPTV refresh, cover lookups).

pub mod albums;
pub mod api;
pub mod art;
pub mod auth;
pub mod config;
pub mod covers;
pub mod db;
pub mod files;
pub mod iptv;
pub mod jobs;
pub mod media;
pub mod names;
pub mod outbound;
pub mod pg;
pub mod playback;
pub mod probe;
pub mod remote;
pub mod scan;
pub mod subs;

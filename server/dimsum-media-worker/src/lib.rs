//! Native media worker library for Dimsum:
//! - ffmpeg/ffprobe/VAAPI execution (`art`, `encoder`, `hls`, `probe`, `subs`)
//! - IPTV outbound HTTP client (`iptv`)
//! - In-process `MediaWorker` implementation (`local::Local`)
//! - HTTP server exposing the worker (`server`) and HTTP client (`client`, reqwest transport for `dimsum_core::remote::RemoteMediaWorker`)

pub mod art;
pub mod client;
pub mod encoder;
pub mod hls;
pub mod iptv;
pub mod iptv_worker;
pub mod local;
pub mod migrate;
pub mod outbound;
pub mod pg;
pub mod probe;
pub mod server;
pub mod subs;

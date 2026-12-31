//! Serving local files (media files, cached audio/images, HLS segments) with HTTP Range
//! support. Native: `tower_http::services::ServeFile`. Under wisp: a streaming `206 Range`
//! reader over WASI mounts.

use std::path::Path;

use anyhow::Result;
use async_trait::async_trait;
use axum::body::Body;
use axum::http::Request;
use axum::response::Response;

#[async_trait]
pub trait FileServer: Send + Sync {
    /// Serve the file at `path` for `req` (supporting Range, HEAD, conditional requests,
    /// and Content-Type detection).
    async fn serve_file(&self, path: &Path, req: Request<Body>) -> Result<Response>;
}

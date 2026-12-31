//! Native `FileServer` backed by `tower_http::services::ServeFile`.

use std::path::Path;

use anyhow::Result;
use async_trait::async_trait;
use axum::body::Body;
use axum::http::Request;
use axum::response::Response;
use dimsum_core::files::FileServer;
use tower::ServiceExt;
use tower_http::services::ServeFile;

pub struct LocalFiles;

#[async_trait]
impl FileServer for LocalFiles {
    async fn serve_file(&self, path: &Path, req: Request<Body>) -> Result<Response> {
        Ok(ServeFile::new(path).oneshot(req).await?.map(Body::new))
    }
}

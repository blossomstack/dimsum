//! reqwest [`Transport`] for [`RemoteMediaWorker`], for native callers of a worker.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{HeaderMap, Method, StatusCode};
pub use dimsum_core::remote::RemoteMediaWorker;
use dimsum_core::remote::{Reply, Transport};

pub struct Reqwest {
    base_url: String,
    auth_token: Option<String>,
    http: reqwest::Client,
}

impl Reqwest {
    pub fn new(base_url: &str, auth_token: Option<String>) -> Result<Self> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .build()
            .context("building media worker HTTP client")?;
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            auth_token: auth_token.filter(|s| !s.is_empty()),
            http,
        })
    }
}

#[async_trait]
impl Transport for Reqwest {
    async fn send(&self, method: Method, path_and_query: &str, json: Option<Vec<u8>>) -> Result<Reply> {
        let method = reqwest::Method::from_bytes(method.as_str().as_bytes())?;
        let mut req = self.http.request(method, format!("{}{path_and_query}", self.base_url));
        if let Some(tok) = &self.auth_token {
            req = req.bearer_auth(tok);
        }
        if let Some(body) = json {
            req = req.header(reqwest::header::CONTENT_TYPE, "application/json").body(body);
        }
        let res = req.send().await?;
        let status = StatusCode::from_u16(res.status().as_u16())?;
        let mut headers = HeaderMap::new();
        for (k, v) in res.headers() {
            if let (Ok(k), Ok(v)) = (
                axum::http::HeaderName::from_bytes(k.as_str().as_bytes()),
                axum::http::HeaderValue::from_bytes(v.as_bytes()),
            ) {
                headers.append(k, v);
            }
        }
        Ok(Reply { status, headers, body: Body::from_stream(res.bytes_stream()) })
    }
}

/// Connects to a running worker at `base_url`.
pub async fn connect(base_url: &str, auth_token: Option<String>) -> Result<RemoteMediaWorker> {
    RemoteMediaWorker::connect(Arc::new(Reqwest::new(base_url, auth_token)?)).await
}

//! Outbound HTTP for metadata lookups (album covers). Native: reqwest. Under wisp:
//! `wasi:http` outgoing requests, limited to the app's `allowed_hosts`.

use anyhow::{Result, bail};
use async_trait::async_trait;
use axum::http::StatusCode;

#[async_trait]
pub trait Outbound: Send + Sync {
    /// GET `url` with extra `headers`, following redirects, and read the whole body.
    /// The client sets its own User-Agent and timeouts.
    async fn get(&self, url: &str, headers: &[(&str, &str)]) -> Result<Response>;
}

pub struct Response {
    pub status: StatusCode,
    pub body: Vec<u8>,
}

impl Response {
    /// Fails on a 4xx or 5xx status.
    pub fn error_for_status(self) -> Result<Self> {
        if self.status.is_client_error() || self.status.is_server_error() {
            bail!("HTTP status {}", self.status);
        }
        Ok(self)
    }
}

/// A reqwest client for tests that talk to a local mock server.
#[cfg(test)]
pub(crate) mod testing {
    use std::sync::Arc;

    use super::*;

    struct Client(reqwest::Client);

    #[async_trait]
    impl Outbound for Client {
        async fn get(&self, url: &str, headers: &[(&str, &str)]) -> Result<Response> {
            let mut req = self.0.get(url);
            for (k, v) in headers {
                req = req.header(*k, *v);
            }
            let res = req.send().await?;
            let status = StatusCode::from_u16(res.status().as_u16())?;
            Ok(Response { status, body: res.bytes().await?.to_vec() })
        }
    }

    pub fn client() -> Arc<dyn Outbound> {
        Arc::new(Client(reqwest::Client::builder().user_agent(crate::covers::USER_AGENT).build().unwrap()))
    }
}

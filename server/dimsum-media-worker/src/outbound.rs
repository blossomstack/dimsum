//! `Outbound` on reqwest for album cover lookups in `dimsum-media-worker`.

use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use axum::http::StatusCode;
use dimsum_core::covers::USER_AGENT;
use dimsum_core::outbound::{Outbound, Response};

pub struct Http(reqwest::Client);

impl Http {
    pub fn new() -> Result<Self> {
        Ok(Self(
            reqwest::Client::builder()
                .user_agent(USER_AGENT)
                .timeout(Duration::from_secs(15))
                .connect_timeout(Duration::from_secs(5))
                .build()?,
        ))
    }
}

#[async_trait]
impl Outbound for Http {
    async fn get(&self, url: &str, headers: &[(&str, &str)]) -> Result<Response> {
        let mut req = self.0.get(url);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let res = req.send().await?;
        let status = StatusCode::from_u16(res.status().as_u16())?;
        Ok(Response {
            status,
            body: res.bytes().await?.to_vec(),
        })
    }
}

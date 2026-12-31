//! `Outbound` over reqwest.

use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use dimsum_core::outbound::{Outbound, Response};

const HTTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);

pub struct Http(reqwest::Client);

impl Http {
    pub fn new() -> Result<Self> {
        let client = reqwest::Client::builder()
            .user_agent(dimsum_core::covers::USER_AGENT)
            .connect_timeout(HTTP_CONNECT_TIMEOUT)
            .timeout(HTTP_TIMEOUT)
            .build()?;
        Ok(Self(client))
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
        let status = res.status();
        Ok(Response { status, body: res.bytes().await?.to_vec() })
    }
}

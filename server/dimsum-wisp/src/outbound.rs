//! Outgoing `wasi:http`: the worker [`Transport`] and the metadata [`Outbound`]. wispd only
//! lets requests through to the manifest's `allowed_hosts` / `allowed_private_hosts`.

use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use bytes::Bytes;
use dimsum_core::covers::USER_AGENT;
use dimsum_core::outbound::{self, Outbound};
use dimsum_core::remote::{Reply, Transport};
use url::Url;
use wasi::http::outgoing_handler;
use wasi::http::types::{
    Fields, IncomingBody, IncomingResponse, Method as WMethod, OutgoingBody, OutgoingRequest, RequestOptions, Scheme,
};
use wasi::io::streams::{InputStream, StreamError};

use crate::io::write_all;

pub struct Response {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: BodyReader,
}

/// An incoming response body, read as it arrives.
pub struct BodyReader {
    // Children go before their parents.
    stream: InputStream,
    _body: IncomingBody,
    _response: IncomingResponse,
}

impl BodyReader {
    /// The next chunk; `None` at the end.
    pub fn next(&self) -> Option<Result<Bytes>> {
        match self.stream.blocking_read(256 * 1024) {
            Ok(chunk) => Some(Ok(Bytes::from(chunk))),
            Err(StreamError::Closed) => None,
            Err(StreamError::LastOperationFailed(e)) => Some(Err(anyhow!("reading response: {}", e.to_debug_string()))),
        }
    }

    pub fn into_body(self) -> Body {
        Body::from_stream(futures_util::stream::unfold(self, |r| async move { r.next().map(|c| (c, r)) }))
    }

    pub fn read_all(self, limit: usize) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        while let Some(chunk) = self.next() {
            out.extend_from_slice(&chunk?);
            if out.len() > limit {
                bail!("response larger than {limit} bytes");
            }
        }
        Ok(out)
    }
}

fn method(m: &Method) -> WMethod {
    match *m {
        Method::GET => WMethod::Get,
        Method::HEAD => WMethod::Head,
        Method::POST => WMethod::Post,
        Method::PUT => WMethod::Put,
        Method::DELETE => WMethod::Delete,
        Method::PATCH => WMethod::Patch,
        Method::OPTIONS => WMethod::Options,
        ref other => WMethod::Other(other.as_str().to_string()),
    }
}

fn nanos(d: Duration) -> u64 {
    d.as_nanos() as u64
}

/// One request. `first_byte` of `None` waits as long as wispd lets the guest.
pub fn send(
    m: &Method,
    url: &Url,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
    first_byte: Option<Duration>,
) -> Result<Response> {
    let scheme = match url.scheme() {
        "http" => Scheme::Http,
        "https" => Scheme::Https,
        s => bail!("unsupported scheme {s}"),
    };
    let host = url.host_str().context("URL without host")?;
    let authority = match url.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.to_string(),
    };
    let mut path = url.path().to_string();
    if let Some(q) = url.query() {
        path.push('?');
        path.push_str(q);
    }
    let entries: Vec<(String, Vec<u8>)> = headers.iter().map(|(k, v)| (k.to_string(), v.as_bytes().to_vec())).collect();
    let fields = Fields::from_list(&entries).map_err(|e| anyhow!("request headers: {e:?}"))?;
    let req = OutgoingRequest::new(fields);
    req.set_method(&method(m)).map_err(|()| anyhow!("method {m}"))?;
    req.set_scheme(Some(&scheme)).map_err(|()| anyhow!("scheme"))?;
    req.set_authority(Some(&authority)).map_err(|()| anyhow!("authority {authority}"))?;
    req.set_path_with_query(Some(&path)).map_err(|()| anyhow!("path"))?;
    let out_body = req.body().map_err(|()| anyhow!("request body"))?;

    let opts = RequestOptions::new();
    // Hosts may not support every timeout; the defaults apply then.
    let _ = opts.set_connect_timeout(Some(nanos(Duration::from_secs(10))));
    if let Some(d) = first_byte {
        let _ = opts.set_first_byte_timeout(Some(nanos(d)));
    }
    let pending = outgoing_handler::handle(req, Some(opts)).map_err(|e| anyhow!("sending {authority}: {e:?}"))?;
    if let Some(b) = body {
        let stream = out_body.write().map_err(|()| anyhow!("request body stream"))?;
        write_all(&stream, b)?;
        drop(stream);
    }
    OutgoingBody::finish(out_body, None).map_err(|e| anyhow!("finishing request: {e:?}"))?;

    pending.subscribe().block();
    let res = match pending.get() {
        Some(Ok(Ok(res))) => res,
        Some(Ok(Err(e))) => bail!("{authority}: {e:?}"),
        Some(Err(())) | None => bail!("{authority}: no response"),
    };
    let status = res.status();
    let mut map = HeaderMap::new();
    for (k, v) in res.headers().entries() {
        if let (Ok(k), Ok(v)) = (HeaderName::from_bytes(k.as_bytes()), HeaderValue::from_bytes(&v)) {
            map.append(k, v);
        }
    }
    let body = res.consume().map_err(|()| anyhow!("response body"))?;
    let stream = body.stream().map_err(|()| anyhow!("response body stream"))?;
    Ok(Response { status, headers: map, body: BodyReader { stream, _body: body, _response: res } })
}

/// Calls to `dimsum-media-worker`, with its bearer token.
pub struct Worker {
    base: Url,
    auth: Option<String>,
}

impl Worker {
    pub fn new(base: &str, token: Option<&str>) -> Result<Self> {
        let base = Url::parse(base.trim_end_matches('/')).with_context(|| format!("worker URL {base:?}"))?;
        Ok(Self { base, auth: token.filter(|t| !t.is_empty()).map(|t| format!("Bearer {t}")) })
    }
}

#[async_trait]
impl Transport for Worker {
    async fn send(&self, m: Method, path_and_query: &str, json: Option<Vec<u8>>) -> Result<Reply> {
        let url = self.base.join(path_and_query)?;
        let mut headers = Vec::new();
        if let Some(a) = &self.auth {
            headers.push(("authorization", a.as_str()));
        }
        if json.is_some() {
            headers.push(("content-type", "application/json"));
        }
        // Probes and keyframe reads can take long; wispd's `timeout_ms` is the limit.
        let res = send(&m, &url, &headers, json.as_deref(), None)?;
        Ok(Reply { status: StatusCode::from_u16(res.status)?, headers: res.headers, body: res.body.into_body() })
    }
}

/// Metadata lookups (album covers), following redirects.
pub struct Http;

const MAX_REDIRECTS: usize = 5;
const MAX_BODY: usize = 16 * 1024 * 1024;

#[async_trait]
impl Outbound for Http {
    async fn get(&self, url: &str, extra: &[(&str, &str)]) -> Result<outbound::Response> {
        let mut url = Url::parse(url)?;
        let mut headers = vec![("user-agent", USER_AGENT)];
        headers.extend_from_slice(extra);
        for _ in 0..=MAX_REDIRECTS {
            let res = send(&Method::GET, &url, &headers, None, Some(Duration::from_secs(15)))?;
            if (300..400).contains(&res.status)
                && let Some(loc) = res.headers.get("location").and_then(|v| v.to_str().ok())
            {
                url = url.join(loc)?;
                continue;
            }
            let status = StatusCode::from_u16(res.status)?;
            return Ok(outbound::Response { status, body: res.body.read_all(MAX_BODY)? });
        }
        bail!("too many redirects")
    }
}

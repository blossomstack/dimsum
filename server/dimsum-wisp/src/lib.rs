//! Dimsum as a wisp app (contract v1, blossomstack/wisp `a56dc28`): `dimsum-core`'s
//! router behind a `wasi:http` handler. Scale to zero, so everything stateful or
//! long-running stays in the native `dimsum-media-worker`:
//!
//! - catalog, viewers, IPTV state: Postgres over `wisp:sql` ([`sql::WispPg`]);
//! - probing, pictures, HLS and live sessions, IPTV egress: [`RemoteMediaWorker`] over
//!   outgoing `wasi:http` ([`outbound::Worker`]);
//! - rescans, EPG refresh, cover lookups: the worker's `/jobs/*` ([`WorkerJobs`]);
//! - media files, caches, HLS segments: read from WASI mounts ([`files::MountFiles`]),
//!   at the same paths the worker sees them.
//!
//! Settings come from [`CONFIG_PATH`] in a read-only mount (wisp v1 has no environment).

mod files;
mod io;
mod outbound;
mod rt;
mod sql;

use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow};
use axum::body::Body;
use axum::http::{self, HeaderName, HeaderValue, Request, Response, StatusCode};
use dimsum_core::api::{self, App};
use dimsum_core::config::Config;
use dimsum_core::covers::Covers;
use dimsum_core::db::{Db, Item, Store};
use dimsum_core::iptv::Signer;
use dimsum_core::jobs::{Jobs, Task};
use dimsum_core::pg::{PgExec, PgStore};
use dimsum_core::remote::RemoteMediaWorker;
use http_body_util::BodyExt;
use serde::Deserialize;
use tower::ServiceExt;
use wasi::exports::http::incoming_handler::Guest;
use wasi::http::types::{
    Fields, IncomingRequest, Method as WMethod, OutgoingBody, OutgoingResponse, ResponseOutparam,
};

/// Guest path of the settings file (mount its directory read-only).
pub const CONFIG_PATH: &str = "/etc/dimsum/wisp.json";
/// wispd caps request bodies too (`max_request_body_kb`).
const MAX_REQUEST_BODY: usize = 16 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WispConfig {
    /// The same settings as the native server's `dimsum.json`. `data_dir` and library
    /// paths must be mounted at the paths the worker uses.
    dimsum: Config,
    worker: WorkerConfig,
    /// `capabilities.databases` connection name.
    #[serde(default = "default_database")]
    database: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkerConfig {
    /// Origin of `dimsum-media-worker`, e.g. `http://localhost:8097`; must be in the
    /// manifest's `allowed_private_hosts`.
    url: String,
    #[serde(default)]
    token: Option<String>,
}

fn default_database() -> String {
    "main".into()
}

/// Background work goes to the worker; `spawn` runs the task to the end right here
/// (the only caller that uses it in a request waits for the result anyway).
struct WorkerJobs(Arc<RemoteMediaWorker>);

impl Jobs for WorkerJobs {
    fn rescan(&self) {
        if let Err(e) = rt::block_on(self.0.trigger_rescan(true)) {
            tracing::warn!("asking the worker to rescan: {e:#}");
        }
    }

    fn refresh_iptv_source(&self, id: i64) {
        if let Err(e) = rt::block_on(self.0.trigger_iptv_refresh(Some(id))) {
            tracing::warn!(id, "asking the worker to refresh IPTV: {e:#}");
        }
    }

    fn fetch_cover(&self, item: &Item) -> bool {
        rt::block_on(self.0.trigger_fetch_cover(item)).is_ok()
    }

    fn spawn(&self, task: Task) {
        rt::block_on(task);
    }
}

fn load_app() -> Result<Arc<App>> {
    let text = std::fs::read_to_string(CONFIG_PATH).with_context(|| format!("reading {CONFIG_PATH}"))?;
    let mut cfg: WispConfig = serde_json::from_str(&text).with_context(|| format!("parsing {CONFIG_PATH}"))?;
    cfg.dimsum.apply_url_overrides(None, None)?;

    let store = PgStore::new(sql::WispPg::new(cfg.database));
    // The worker owns the schema; only a brand-new database is set up from here.
    let rows = store.backend().query("SELECT to_regclass('public.meta') IS NOT NULL", &[])?;
    if !matches!(rows.first().and_then(|r| r.first()), Some(dimsum_core::pg::SqlValue::Bool(true))) {
        store.migrate()?;
    }
    let db: Db = Arc::new(store);

    let transport = Arc::new(outbound::Worker::new(&cfg.worker.url, cfg.worker.token.as_deref())?);
    let worker = match rt::block_on(RemoteMediaWorker::connect(transport.clone())) {
        Ok(w) => w,
        Err(e) => {
            // The catalog still works; media calls fail until the worker is back.
            tracing::warn!("media worker unavailable: {e:#}");
            RemoteMediaWorker::new(transport, "unknown", true)
        }
    };
    let worker = Arc::new(worker);
    let covers = Arc::new(Covers::new(cfg.dimsum.data_dir.join("cache").join("albums"), Arc::new(outbound::Http))?);
    let signer = Signer::load_or_create(&*db as &dyn Store)?;
    Ok(Arc::new(App {
        config: cfg.dimsum,
        db,
        media: worker.clone(),
        files: Arc::new(files::MountFiles),
        jobs: Arc::new(WorkerJobs(worker)),
        covers,
        signer,
        scanning: Default::default(),
        keyframe_index: Default::default(),
    }))
}

/// One per instance; a failed start is tried again on the next request.
fn app() -> Result<Arc<App>> {
    static APP: Mutex<Option<Arc<App>>> = Mutex::new(None);
    let mut slot = APP.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(app) = &*slot {
        return Ok(app.clone());
    }
    let app = load_app()?;
    *slot = Some(app.clone());
    Ok(app)
}

fn method(m: WMethod) -> http::Method {
    match m {
        WMethod::Get => http::Method::GET,
        WMethod::Head => http::Method::HEAD,
        WMethod::Post => http::Method::POST,
        WMethod::Put => http::Method::PUT,
        WMethod::Delete => http::Method::DELETE,
        WMethod::Connect => http::Method::CONNECT,
        WMethod::Options => http::Method::OPTIONS,
        WMethod::Trace => http::Method::TRACE,
        WMethod::Patch => http::Method::PATCH,
        WMethod::Other(s) => http::Method::from_bytes(s.as_bytes()).unwrap_or(http::Method::GET),
    }
}

fn request(req: IncomingRequest) -> Result<Request<Body>> {
    let mut b = Request::builder()
        .method(method(req.method()))
        .uri(req.path_with_query().unwrap_or_else(|| "/".into()));
    for (k, v) in req.headers().entries() {
        b = b.header(k, v);
    }
    let body = req.consume().map_err(|()| anyhow!("request body"))?;
    let stream = body.stream().map_err(|()| anyhow!("request body stream"))?;
    let bytes = io::read_all(&stream, MAX_REQUEST_BODY)?;
    drop(stream);
    drop(wasi::http::types::IncomingBody::finish(body));
    Ok(b.body(Body::from(bytes))?)
}

fn respond(out: ResponseOutparam, res: Response<Body>) {
    let (parts, mut body) = res.into_parts();
    let entries: Vec<(String, Vec<u8>)> =
        parts.headers.iter().map(|(k, v)| (k.as_str().to_string(), v.as_bytes().to_vec())).collect();
    let headers = Fields::from_list(&entries).unwrap_or_else(|_| Fields::new());
    let response = OutgoingResponse::new(headers);
    let _ = response.set_status_code(parts.status.as_u16());
    let Ok(out_body) = response.body() else { return };
    ResponseOutparam::set(out, Ok(response));
    let Ok(stream) = out_body.write() else { return };
    loop {
        match rt::block_on(body.frame()) {
            Some(Ok(frame)) => {
                if let Ok(data) = frame.into_data()
                    && io::write_all(&stream, &data).is_err()
                {
                    // The client went away.
                    return;
                }
            }
            Some(Err(e)) => {
                tracing::warn!("response body: {e}");
                return;
            }
            None => break,
        }
    }
    let _ = stream.blocking_flush();
    drop(stream);
    let _ = OutgoingBody::finish(out_body, None);
}

fn error(status: StatusCode, msg: &str) -> Response<Body> {
    let mut r = Response::new(Body::from(format!("{{\"error\":{}}}", serde_json::Value::from(msg))));
    *r.status_mut() = status;
    r.headers_mut().insert(HeaderName::from_static("content-type"), HeaderValue::from_static("application/json"));
    r
}

struct Dimsum;

impl Guest for Dimsum {
    fn handle(req: IncomingRequest, out: ResponseOutparam) {
        let res = match (app(), request(req)) {
            (Ok(app), Ok(req)) => match rt::block_on(api::router(app).oneshot(req)) {
                Ok(res) => res,
                Err(e) => match e {},
            },
            (Err(e), _) => {
                eprintln!("dimsum: starting failed: {e:#}");
                error(StatusCode::SERVICE_UNAVAILABLE, "starting failed")
            }
            (_, Err(e)) => error(StatusCode::BAD_REQUEST, &format!("{e:#}")),
        };
        respond(out, res);
    }
}

wasi::http::proxy::export!(Dimsum);


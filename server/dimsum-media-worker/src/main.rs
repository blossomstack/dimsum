use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use clap::{Parser, Subcommand};
use dimsum_core::api::{self, App};
use dimsum_core::config::{self, Config, Ffmpeg};
use dimsum_core::covers::Covers;
use dimsum_core::db::{Db, Item};
use dimsum_core::files::FileServer;
use dimsum_core::iptv::Signer;
use dimsum_core::jobs::{Jobs, Task};
use dimsum_core::scan;
use dimsum_media_worker::encoder;
use dimsum_media_worker::hls::Hls;
use dimsum_media_worker::iptv::IptvClient;
use dimsum_media_worker::iptv_worker::IptvWorker;
use dimsum_media_worker::local::Local;
use dimsum_media_worker::outbound::Http as OutboundHttp;
use dimsum_media_worker::pg;
use dimsum_media_worker::server::{self, JobHooks, WorkerState};
use tower_http::trace::TraceLayer;

/// Dimsum native media worker (ffmpeg/ffprobe/VAAPI, HLS & live sessions, IPTV egress,
/// and Postgres-backed background jobs).
#[derive(Parser)]
#[command(version)]
struct Args {
    #[command(subcommand)]
    command: Option<Command>,

    /// Optional Dimsum JSON config file (supplies libraries, data_dir, ffmpeg, iptv_proxy, scan_interval_secs).
    #[arg(long, short, env = "DIMSUM_CONFIG")]
    config: Option<PathBuf>,

    /// Bind address for the worker HTTP server.
    #[arg(long, env = "DIMSUM_WORKER_LISTEN", default_value = "127.0.0.1:8098")]
    listen: String,

    /// Optional bearer token required on all endpoints except /healthz.
    #[arg(long, env = "DIMSUM_WORKER_TOKEN")]
    auth_token: Option<String>,

    /// Optional Postgres connection URL; when set, enables background rescans, keyframe/metadata
    /// backfills, IPTV/EPG refresh, album cover lookups, and `/jobs/*` hooks.
    #[arg(long, env = "DIMSUM_POSTGRES_URL")]
    postgres_url: Option<String>,

    /// Data directory for transcodes and caches (overrides config.data_dir).
    #[arg(long, env = "DIMSUM_DATA_DIR")]
    data_dir: Option<PathBuf>,

    /// Path to ffmpeg binary (overrides config.ffmpeg.ffmpeg).
    #[arg(long, env = "DIMSUM_FFMPEG")]
    ffmpeg: Option<String>,

    /// Path to ffprobe binary (overrides config.ffmpeg.ffprobe).
    #[arg(long, env = "DIMSUM_FFPROBE")]
    ffprobe: Option<String>,

    /// Hardware acceleration mode: auto | vaapi | none (overrides config.ffmpeg.hwaccel).
    #[arg(long, env = "DIMSUM_HWACCEL")]
    hwaccel: Option<String>,

    /// VAAPI render device path (overrides config.ffmpeg.vaapi_device).
    #[arg(long, env = "DIMSUM_VAAPI_DEVICE")]
    vaapi_device: Option<String>,

    /// Outbound proxy URL for IPTV traffic (overrides config.iptv_proxy).
    #[arg(long, env = "DIMSUM_IPTV_PROXY")]
    iptv_proxy: Option<String>,
}

#[derive(Subcommand)]
enum Command {
    /// One-shot copy of a native server's SQLite database into an empty Postgres database,
    /// then a row-count check per table. Opens the SQLite file read-only.
    Migrate {
        /// The native server's dimsum.db (stop the server first, or use a copy).
        #[arg(long)]
        from_sqlite: PathBuf,
        /// Target Postgres database; must be empty.
        #[arg(long, env = "DIMSUM_POSTGRES_URL")]
        postgres_url: String,
        /// `FROM=TO`: rewrite item paths starting with FROM, for media mounted at a new path
        /// (e.g. `/media/videos=/srv/dimsum/media/videos`). Repeatable; ids and watch data stay.
        #[arg(long, value_parser = parse_map)]
        map_path: Vec<(String, String)>,
    },
}

fn parse_map(s: &str) -> Result<(String, String), String> {
    match s.split_once('=') {
        Some((from, to)) if from.starts_with('/') && to.starts_with('/') => Ok((from.into(), to.into())),
        _ => Err("expected FROM=TO with absolute paths".into()),
    }
}

struct NoopFiles;

#[async_trait]
impl FileServer for NoopFiles {
    async fn serve_file(&self, _path: &Path, _req: Request<Body>) -> Result<Response> {
        Ok(StatusCode::NOT_IMPLEMENTED.into_response())
    }
}

struct WorkerJobs {
    app: OnceLock<Weak<App>>,
    iptv: Arc<IptvWorker>,
    covers: Arc<Covers>,
}

impl WorkerJobs {
    fn new(iptv: Arc<IptvWorker>, covers: Arc<Covers>) -> Self {
        Self {
            app: OnceLock::new(),
            iptv,
            covers,
        }
    }

    fn attach(&self, app: &Arc<App>) {
        let _ = self.app.set(Arc::downgrade(app));
    }
}

impl Jobs for WorkerJobs {
    fn rescan(&self) {
        if let Some(app) = self.app.get().and_then(Weak::upgrade) {
            tokio::spawn(async move { api::rescan(&app, true).await });
        }
    }

    fn refresh_iptv_source(&self, id: i64) {
        self.iptv.trigger_refresh(id);
    }

    fn fetch_cover(&self, item: &Item) -> bool {
        self.covers.enqueue(item)
    }

    fn spawn(&self, task: Task) {
        tokio::spawn(task);
    }
}

impl JobHooks for WorkerJobs {
    fn rescan(&self, full: bool) {
        if let Some(app) = self.app.get().and_then(Weak::upgrade) {
            tokio::spawn(async move { api::rescan(&app, full).await });
        }
    }

    fn iptv_refresh(&self, source_id: Option<i64>) {
        match source_id {
            Some(id) => self.iptv.trigger_refresh(id),
            None => self.iptv.trigger_all(),
        }
    }

    fn fetch_cover(&self, item: &Item) {
        self.covers.enqueue(item);
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,tower_http=warn".into()))
        .init();

    let args = Args::parse();
    if let Some(Command::Migrate { from_sqlite, postgres_url, map_path }) = &args.command {
        let store = pg::open(postgres_url)?;
        let counts = dimsum_media_worker::migrate::run(from_sqlite, &store, map_path)?;
        for c in &counts {
            println!("{:<18} sqlite {:>8}  postgres {:>8}", c.table, c.sqlite, c.postgres);
        }
        println!("migrated {} into Postgres; row counts match", from_sqlite.display());
        return Ok(());
    }
    let cfg = match &args.config {
        Some(path) => Some(Config::load(path)?),
        None => None,
    };

    let data_dir = args
        .data_dir
        .or_else(|| cfg.as_ref().map(|c| c.data_dir.clone()))
        .unwrap_or_else(|| PathBuf::from("./data"));
    std::fs::create_dir_all(&data_dir)?;

    let mut ffmpeg_cfg = cfg.as_ref().map(|c| c.ffmpeg.clone()).unwrap_or_else(|| Ffmpeg {
        ffmpeg: "ffmpeg".into(),
        ffprobe: "ffprobe".into(),
        hwaccel: "auto".into(),
        vaapi_device: "/dev/dri/renderD128".into(),
    });
    if let Some(v) = args.ffmpeg {
        ffmpeg_cfg.ffmpeg = v;
    }
    if let Some(v) = args.ffprobe {
        ffmpeg_cfg.ffprobe = v;
    }
    if let Some(v) = args.hwaccel {
        ffmpeg_cfg.hwaccel = v;
    }
    if let Some(v) = args.vaapi_device {
        ffmpeg_cfg.vaapi_device = v;
    }

    let iptv_proxy = args
        .iptv_proxy
        .or_else(|| cfg.as_ref().and_then(|c| c.iptv_proxy.clone()));
    match &iptv_proxy {
        Some(url) => tracing::info!(proxy = %config::redact_proxy_url(url), "IPTV outbound proxy enabled"),
        None => tracing::info!("IPTV outbound proxy disabled"),
    }

    let enc = encoder::pick(&ffmpeg_cfg).await?;
    tracing::info!(encoder = enc.name(), "video encoder");

    let hls = Arc::new(Hls::new(data_dir.join("transcode"), ffmpeg_cfg.ffmpeg.clone(), enc)?);
    let iptv_client = Arc::new(IptvClient::new(iptv_proxy.as_deref(), data_dir.join("cache").join("iptv-logos"))?);
    let local = Arc::new(Local::new(&ffmpeg_cfg, hls.clone(), iptv_client.clone()));

    tokio::spawn(async move {
        let mut tick = 0u32;
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            hls.throttle().await;
            tick = (tick + 1) % 30;
            if tick == 0 {
                hls.reap().await;
            }
        }
    });

    let mut state = WorkerState::new(local.clone(), args.auth_token);

    if let Some(pg_url) = args.postgres_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let db: Db = Arc::new(pg::open(pg_url)?);
        let worker_cfg = cfg.unwrap_or_else(|| Config {
            listen: args.listen.clone(),
            name: "Dimsum".into(),
            announce: false,
            data_dir: data_dir.clone(),
            fetch_covers: false,
            scan_interval_secs: 900,
            iptv_proxy: iptv_proxy.clone(),
            ffmpeg: ffmpeg_cfg.clone(),
            libraries: Vec::new(),
            public_url: None,
            moved_to: None,
        });
        db.forget_unregistered(
            &worker_cfg
                .libraries
                .iter()
                .map(|l| l.name.clone())
                .collect::<Vec<_>>(),
        )?;

        const CATALOG: i64 = 3;
        let version = db.catalog_version()?;
        if version < CATALOG {
            let n = scan::redescribe(&db, &worker_cfg.libraries)?;
            let reprobe = if version < 3 { db.reprobe_tracks()? } else { 0 };
            db.set_catalog_version(CATALOG)?;
            tracing::info!(items = n, reprobe, "re-described the catalog");
        }

        let covers = Arc::new(Covers::new(
            data_dir.join("cache").join("albums"),
            Arc::new(OutboundHttp::new()?),
        )?);
        let iptv_worker = Arc::new(IptvWorker::new(db.clone(), iptv_client));
        let jobs = Arc::new(WorkerJobs::new(iptv_worker.clone(), covers.clone()));
        let signer = Signer::load_or_create(&*db)?;
        let app = Arc::new(App {
            config: worker_cfg,
            db,
            media: local,
            files: Arc::new(NoopFiles),
            jobs: jobs.clone(),
            covers: covers.clone(),
            signer,
            scanning: Default::default(),
            keyframe_index: Default::default(),
        });
        jobs.attach(&app);
        state = state.with_jobs(jobs);

        if app.config.fetch_covers {
            let c = covers.clone();
            tokio::spawn(async move { c.run_worker().await });
        }
        tokio::spawn(async move { iptv_worker.run_worker().await });

        let scanner = app.clone();
        tokio::spawn(async move {
            api::rescan(&scanner, true).await;
            let interval = scanner.config.scan_interval_secs;
            if interval == 0 {
                return;
            }
            tracing::info!(interval_secs = interval, "periodic library rescan enabled");
            loop {
                tokio::time::sleep(Duration::from_secs(interval)).await;
                api::rescan(&scanner, false).await;
            }
        });
        tracing::info!("Postgres-backed background jobs enabled");
    }

    let listener = tokio::net::TcpListener::bind(&args.listen).await?;
    tracing::info!("dimsum-media-worker listening on {}", args.listen);
    axum::serve(listener, server::router(Arc::new(state)).layer(TraceLayer::new_for_http()))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}

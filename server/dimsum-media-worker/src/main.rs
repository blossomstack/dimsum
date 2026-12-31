use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use clap::Parser;
use dimsum_core::config::{self, Config, Ffmpeg};
use dimsum_media_worker::encoder;
use dimsum_media_worker::hls::Hls;
use dimsum_media_worker::iptv::IptvClient;
use dimsum_media_worker::local::Local;
use dimsum_media_worker::server::{self, WorkerState};
use tower_http::trace::TraceLayer;

/// Dimsum native media worker (ffmpeg/ffprobe/VAAPI, HLS & live sessions, IPTV egress).
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Optional Dimsum JSON config file (supplies defaults for data_dir, ffmpeg, iptv_proxy).
    #[arg(long, short, env = "DIMSUM_CONFIG")]
    config: Option<PathBuf>,

    /// Bind address for the worker HTTP server.
    #[arg(long, env = "DIMSUM_WORKER_LISTEN", default_value = "127.0.0.1:8098")]
    listen: String,

    /// Optional bearer token required on all endpoints except /healthz.
    #[arg(long, env = "DIMSUM_WORKER_TOKEN")]
    auth_token: Option<String>,

    /// Data directory for transcodes and IPTV logo cache (overrides config.data_dir).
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

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,tower_http=warn".into()))
        .init();

    let args = Args::parse();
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
    let iptv = Arc::new(IptvClient::new(iptv_proxy.as_deref(), data_dir.join("cache").join("iptv-logos"))?);
    let local = Arc::new(Local::new(&ffmpeg_cfg, hls.clone(), iptv));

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

    let state = Arc::new(WorkerState::new(local, args.auth_token));
    let listener = tokio::net::TcpListener::bind(&args.listen).await?;
    tracing::info!("dimsum-media-worker listening on {}", args.listen);
    axum::serve(listener, server::router(state).layer(TraceLayer::new_for_http()))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}

mod albums;
mod api;
mod art;
mod auth;
mod config;
mod covers;
mod discover;
mod db;
mod encoder;
mod hls;
mod iptv;
mod names;
mod playback;
mod probe;
mod scan;
mod subs;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use clap::Parser;
use tower_http::trace::TraceLayer;

/// Dimsum media server.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Path to the TOML config file.
    #[arg(long, short, env = "DIMSUM_CONFIG", default_value = "dimsum.json")]
    config: PathBuf,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,tower_http=warn".into()))
        .init();
    let args = Args::parse();
    let config = config::Config::load(&args.config)?;
    std::fs::create_dir_all(&config.data_dir)?;

    match &config.iptv_proxy {
        Some(url) => tracing::info!(proxy = %config::redact_proxy_url(url), "IPTV outbound proxy enabled"),
        None => tracing::info!("IPTV outbound proxy disabled"),
    }
    let encoder = encoder::pick(&config.ffmpeg).await?;
    tracing::info!(encoder = encoder.name(), "video encoder");
    let db = db::Db::open(&config.data_dir.join("dimsum.db"))?;
    db.forget_unregistered(&config.libraries.iter().map(|l| l.name.clone()).collect::<Vec<_>>())?;
    let hls = hls::Hls::new(config.data_dir.join("transcode"), config.ffmpeg.ffmpeg.clone(), encoder)?;
    let covers = covers::Covers::new(config.data_dir.join("cache").join("albums"))?;
    let iptv = Arc::new(iptv::Iptv::new(
        db.clone(),
        config.iptv_proxy.as_deref(),
        config.data_dir.join("cache").join("iptv-logos"),
    )?);
    let app = Arc::new(api::App { config, db, hls, covers, iptv, thumbs: Default::default(), scanning: Default::default(), keyframe_index: Default::default(), throttle: Default::default() });

    // Files are described by newer rules than the catalog was built with: redo it from what's stored.
    const CATALOG: i64 = 3;
    let version = app.db.catalog_version()?;
    if version < CATALOG {
        let n = scan::redescribe(&app.db, &app.config.libraries)?;
        // Version 3 reads audio quality, which only a fresh probe has.
        let reprobe = if version < 3 { app.db.reprobe_tracks()? } else { 0 };
        app.db.set_catalog_version(CATALOG)?;
        tracing::info!(items = n, reprobe, "re-described the catalog");
    }
    if app.config.fetch_covers {
        let fetcher = app.clone();
        tokio::spawn(async move { fetcher.covers.run_worker().await });
    }
    let iptv_worker = app.iptv.clone();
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
    let reaper = app.clone();
    tokio::spawn(async move {
        let mut tick = 0u32;
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            reaper.hls.throttle().await;
            tick = (tick + 1) % 30;
            if tick == 0 {
                reaper.hls.reap().await;
            }
        }
    });

    let listener = tokio::net::TcpListener::bind(&app.config.listen).await?;
    tracing::info!("listening on {}", app.config.listen);
    let _announced = match discover::port(&app.config.listen).filter(|_| app.config.announce) {
        Some(port) => match discover::announce(&app.config.name, port) {
            Ok(d) => Some(d),
            Err(e) => {
                tracing::warn!("not announcing on the local network: {e:#}");
                None
            }
        },
        None => None,
    };
    axum::serve(listener, api::router(app).layer(TraceLayer::new_for_http()))
        .with_graceful_shutdown(async { let _ = tokio::signal::ctrl_c().await; })
        .await?;
    Ok(())
}

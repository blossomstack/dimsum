mod discover;
mod files;
mod iptv;
mod jobs;
mod outbound;
mod sqlite;
#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use clap::Parser;
use dimsum_core::api::{self, App};
use dimsum_core::config::{self, Config};
use dimsum_core::covers::Covers;
use dimsum_core::db::Db;
use dimsum_core::scan;
use dimsum_media_worker::{encoder, hls, local};
use tower_http::trace::TraceLayer;

/// Dimsum media server.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Path to the TOML config file.
    #[arg(long, short, env = "DIMSUM_CONFIG", default_value = "dimsum.json")]
    config: PathBuf,
    /// The address apps should use, announced on the local network (overrides `public_url`).
    #[arg(long, env = "DIMSUM_PUBLIC_URL")]
    public_url: Option<String>,
    /// Tell apps this server has moved to this address (overrides `moved_to`).
    #[arg(long, env = "DIMSUM_MOVED_TO")]
    moved_to: Option<String>,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,tower_http=warn".into()))
        .init();
    let args = Args::parse();
    let mut config = config::Config::load(&args.config)?;
    config.apply_url_overrides(args.public_url.as_deref(), args.moved_to.as_deref())?;
    std::fs::create_dir_all(&config.data_dir)?;
    if let Some(url) = &config.moved_to {
        tracing::info!(moved_to = %url, "telling apps this server has moved");
    }

    match &config.iptv_proxy {
        Some(url) => tracing::info!(proxy = %config::redact_proxy_url(url), "IPTV outbound proxy enabled"),
        None => tracing::info!("IPTV outbound proxy disabled"),
    }
    let encoder = encoder::pick(&config.ffmpeg).await?;
    tracing::info!(encoder = encoder.name(), "video encoder");
    let db: Db = Arc::new(sqlite::Sqlite::open(&config.data_dir.join("dimsum.db"))?);
    db.forget_unregistered(&config.libraries.iter().map(|l| l.name.clone()).collect::<Vec<_>>())?;
    let hls = Arc::new(hls::Hls::new(config.data_dir.join("transcode"), config.ffmpeg.ffmpeg.clone(), encoder)?);
    let covers = Arc::new(Covers::new(config.data_dir.join("cache").join("albums"), Arc::new(outbound::Http::new()?))?);
    let iptv = Arc::new(iptv::Iptv::new(
        db.clone(),
        config.iptv_proxy.as_deref(),
        config.data_dir.join("cache").join("iptv-logos"),
    )?);
    let app = app(config, db, hls.clone(), covers, iptv.clone())?;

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
    tokio::spawn(async move { iptv.run_worker().await });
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

    let listener = tokio::net::TcpListener::bind(&app.config.listen).await?;
    tracing::info!("listening on {}", app.config.listen);
    let _announced = match discover::port(&app.config.listen).filter(|_| app.config.announce) {
        Some(port) => match discover::announce(&app.config.name, port, app.config.public_url.as_deref()) {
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

/// The app on this machine: ffmpeg, tokio jobs and the IPTV client behind the core's seams.
fn app(config: Config, db: Db, hls: Arc<hls::Hls>, covers: Arc<Covers>, iptv: Arc<iptv::Iptv>) -> Result<Arc<App>> {
    let media = Arc::new(local::Local::new(&config.ffmpeg, hls, iptv.client()));
    let files = Arc::new(files::LocalFiles);
    let jobs = Arc::new(jobs::Tokio::new(iptv, covers.clone()));
    let signer = dimsum_core::iptv::Signer::load_or_create(&*db)?;
    let app = Arc::new(App {
        config,
        db,
        media,
        files,
        jobs: jobs.clone(),
        covers,
        signer,
        scanning: Default::default(),
        keyframe_index: Default::default(),
    });
    jobs.attach(&app);
    Ok(app)
}

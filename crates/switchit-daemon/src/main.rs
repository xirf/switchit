use std::{path::PathBuf, sync::Arc, time::Instant};
use tokio::sync::{Mutex, RwLock};

mod config_watcher;
mod ctl_socket;
mod middleware;
mod providers;
mod proxy;
mod server;
mod storage;

use switchit_common::{config::Config, ctl::Stats};

pub type SharedConfig = Arc<RwLock<Config>>;

pub struct AppState {
    pub config: SharedConfig,
    /// Path to the config file — needed for on-demand reload via control socket.
    pub config_path: PathBuf,
    pub stats: Arc<Mutex<Stats>>,
    pub start_time: Instant,
    pub http_client: reqwest::Client,
    pub storage: Arc<storage::StorageManager>,
}

/// Single-threaded Tokio runtime.
/// On a quad-core STB this avoids spawning 4 idle threads (~4 MB RAM saved).
#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();

    let config_path = args
        .windows(2)
        .find(|w| w[0] == "--config")
        .map(|w| PathBuf::from(&w[1]))
        .unwrap_or_else(|| PathBuf::from("config.toml"));

    let log_level = args
        .windows(2)
        .find(|w| w[0] == "--log-level")
        .map(|w| w[1].clone())
        .unwrap_or_else(|| "info".to_string());

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(&log_level)),
        )
        .init();

    tracing::info!("SwitchIt AI Gateway starting…");

    let config = Config::load(&config_path).map_err(|e| {
        tracing::error!("Failed to load config from {}: {}", config_path.display(), e);
        e
    })?;

    if config.providers.is_empty() {
        tracing::warn!(
            "No providers configured — add at least one [[providers]] entry to {}",
            config_path.display()
        );
    }

    let listen_addr = config.server.listen.clone();
    let ctl_port = config.server.ctl_port;
    let ctl_listen = config.server.ctl_listen.clone();
    let timeout_secs = config.limits.timeout_secs;
    let pool_max_idle = config.limits.pool_max_idle;

    tracing::info!("Listen:  http://{}", listen_addr);
    tracing::info!("Control: {}:{}", ctl_listen, ctl_port);
    tracing::info!("Config:  {}", config_path.display());

    let http_client = reqwest::Client::builder()
        .pool_max_idle_per_host(pool_max_idle)
        .timeout(std::time::Duration::from_secs(timeout_secs))
        .build()?;

    let shared_config: SharedConfig = Arc::new(RwLock::new(config.clone()));
    let storage = Arc::new(storage::StorageManager::new(shared_config.clone(), &config));

    let state = Arc::new(AppState {
        config: shared_config.clone(),
        config_path: config_path.clone(),
        stats: Arc::new(Mutex::new(Stats::default())),
        start_time: Instant::now(),
        http_client,
        storage,
    });

    // Watch config file for changes (polls mtime every 5 s — no extra crate).
    config_watcher::watch(config_path, shared_config);

    let ctl_listen = config.server.ctl_listen.clone();
    // Spawn TCP control socket listener.
    let ctl_state = state.clone();
    tokio::spawn(async move {
        if let Err(e) = ctl_socket::run(&ctl_listen, ctl_port, ctl_state).await {
            tracing::warn!("Control socket stopped: {}", e);
        }
    });

    // Run HTTP server — blocks until Ctrl+C.
    server::run(listen_addr, state).await
}

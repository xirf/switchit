use std::{path::PathBuf, time::Duration};

use switchit_common::config::Config;

use crate::SharedConfig;

/// Spawns a background task that polls the config file's modification time
/// every 5 seconds and hot-swaps the shared config on change.
///
/// No external crate needed — `std::fs::metadata` works identically on
/// Windows (NTFS), Linux, and macOS.
pub fn watch(path: PathBuf, config: SharedConfig) {
    tokio::spawn(async move {
        let mut last_modified = mtime(&path);

        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;

            let current = mtime(&path);
            if current.is_some() && current != last_modified {
                last_modified = current;
                match Config::load(&path) {
                    Ok(new_cfg) => {
                        *config.write().await = new_cfg;
                        tracing::info!("Config hot-reloaded from {}", path.display());
                    }
                    Err(e) => {
                        tracing::error!(
                            "Config reload failed (keeping current): {}",
                            e
                        );
                    }
                }
            }
        }
    });
}

fn mtime(path: &PathBuf) -> Option<std::time::SystemTime> {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
}

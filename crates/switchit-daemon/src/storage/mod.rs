use std::collections::VecDeque;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use switchit_common::config::{Config, StorageBackend};
use switchit_common::types::{RequestLogEntry, UsageStats};
use chrono::Local;
use rusqlite::Connection;

/// Thread-safe manager for gateway request statistics, budget tracking, and logs.
pub struct StorageManager {
    config: Arc<tokio::sync::RwLock<Config>>,
    memory_logs: Arc<Mutex<VecDeque<RequestLogEntry>>>,
    file_lock: Arc<Mutex<()>>,
    usage_stats: Arc<Mutex<UsageStats>>,
    db_conn: Arc<Mutex<Option<Connection>>>,
}

impl StorageManager {
    pub fn new(config: Arc<tokio::sync::RwLock<Config>>, initial_config: &Config) -> Self {
        let usage_file = initial_config.limits.usage_file.clone().unwrap_or_else(|| "usage.json".to_string());
        let path = PathBuf::from(usage_file);
        let mut stats = load_usage(&path);

        let now = Local::now();
        let current_date = now.format("%Y-%m-%d").to_string();
        let current_month = now.format("%Y-%m").to_string();
        if stats.date.is_empty() {
            stats.date = current_date;
        }
        if stats.month.is_empty() {
            stats.month = current_month;
        }

        let mut db_conn = None;
        let mut initial_logs = VecDeque::with_capacity(100);

        if initial_config.storage.backend == StorageBackend::Sqlite {
            let db_path_str = initial_config.storage.path.clone().unwrap_or_else(|| "switchit.db".to_string());
            let db_path = PathBuf::from(&db_path_str);
            if let Some(parent) = db_path.parent() {
                if !parent.as_os_str().is_empty() {
                    let _ = std::fs::create_dir_all(parent);
                }
            }
            match Connection::open(&db_path) {
                Ok(conn) => {
                    let _ = conn.execute("PRAGMA journal_mode = WAL", []);
                    let _ = conn.execute("PRAGMA synchronous = NORMAL", []);
                    let create_tbl = conn.execute(
                        "CREATE TABLE IF NOT EXISTS request_logs (
                            id INTEGER PRIMARY KEY AUTOINCREMENT,
                            timestamp TEXT NOT NULL,
                            model TEXT NOT NULL,
                            provider TEXT NOT NULL,
                            prompt_tokens INTEGER,
                            completion_tokens INTEGER,
                            latency_ms INTEGER NOT NULL,
                            status_code INTEGER NOT NULL,
                            error TEXT
                        )",
                        [],
                    );
                    if let Err(e) = create_tbl {
                        tracing::error!("Failed to create SQLite table: {}", e);
                    }
                    let create_idx = conn.execute(
                        "CREATE INDEX IF NOT EXISTS idx_request_logs_timestamp ON request_logs(timestamp)",
                        [],
                    );
                    if let Err(e) = create_idx {
                        tracing::error!("Failed to create SQLite timestamp index: {}", e);
                    }

                    // Pre-populate memory_logs with the last 100 entries
                    match conn.prepare("SELECT timestamp, model, provider, prompt_tokens, completion_tokens, latency_ms, status_code, error FROM request_logs ORDER BY id DESC LIMIT 100") {
                        Ok(mut stmt) => {
                            let rows_res = stmt.query_map([], |row| {
                                Ok(RequestLogEntry {
                                    timestamp: row.get(0)?,
                                    model: row.get(1)?,
                                    provider: row.get(2)?,
                                    prompt_tokens: row.get(3)?,
                                    completion_tokens: row.get(4)?,
                                    latency_ms: row.get(5)?,
                                    status_code: row.get(6)?,
                                    error: row.get(7)?,
                                })
                            });
                            match rows_res {
                                Ok(rows) => {
                                    let mut temp_logs = Vec::new();
                                    for row in rows {
                                        if let Ok(entry) = row {
                                            temp_logs.push(entry);
                                        }
                                    }
                                    temp_logs.reverse();
                                    for entry in temp_logs {
                                        initial_logs.push_back(entry);
                                    }
                                    tracing::info!("Pre-populated {} request logs from SQLite", initial_logs.len());
                                }
                                Err(e) => tracing::error!("Failed to query request logs on startup: {}", e),
                            }
                        }
                        Err(e) => tracing::error!("Failed to prepare select query on startup: {}", e),
                    }

                    db_conn = Some(conn);
                }
                Err(e) => {
                    tracing::error!("Failed to open SQLite database at {}: {}", db_path.display(), e);
                }
            }
        }

        Self {
            config,
            memory_logs: Arc::new(Mutex::new(initial_logs)),
            file_lock: Arc::new(Mutex::new(())),
            usage_stats: Arc::new(Mutex::new(stats)),
            db_conn: Arc::new(Mutex::new(db_conn)),
        }
    }

    /// Retrieve a copy of the in-memory log buffer (last 100 items).
    pub fn get_logs(&self) -> Vec<RequestLogEntry> {
        let logs = self.memory_logs.lock().unwrap();
        logs.iter().cloned().collect()
    }

    /// Retrieve the current usage stats (accumulated spend).
    pub fn get_usage(&self) -> UsageStats {
        let stats = self.usage_stats.lock().unwrap();
        stats.clone()
    }

    /// Verify if the daily or monthly budget limits have been reached.
    pub async fn check_budget(&self) -> Result<(), String> {
        let cfg = self.config.read().await;
        let daily_limit = cfg.limits.daily_budget;
        let monthly_limit = cfg.limits.monthly_budget;

        if daily_limit.is_none() && monthly_limit.is_none() {
            return Ok(());
        }

        let now = Local::now();
        let current_date = now.format("%Y-%m-%d").to_string();
        let current_month = now.format("%Y-%m").to_string();

        let mut stats = self.usage_stats.lock().unwrap();

        // Handle date and month transitions
        if stats.date != current_date {
            stats.date = current_date;
            stats.daily_spend = 0.0;
            stats.daily_prompt_tokens = 0;
            stats.daily_completion_tokens = 0;
        }
        if stats.month != current_month {
            stats.month = current_month;
            stats.monthly_spend = 0.0;
            stats.monthly_prompt_tokens = 0;
            stats.monthly_completion_tokens = 0;
        }

        // Validate limits
        if let Some(limit) = daily_limit {
            if stats.daily_spend >= limit {
                return Err(format!(
                    "Daily budget limit exceeded. Limit: ${:.6}, Current: ${:.6}",
                    limit, stats.daily_spend
                ));
            }
        }
        if let Some(limit) = monthly_limit {
            if stats.monthly_spend >= limit {
                return Err(format!(
                    "Monthly budget limit exceeded. Limit: ${:.6}, Current: ${:.6}",
                    limit, stats.monthly_spend
                ));
            }
        }

        Ok(())
    }

    /// Record a request, update budget counters atomically, and log the details.
    pub async fn record_request(
        &self,
        model: &str,
        provider: &str,
        prompt_tokens: Option<u32>,
        completion_tokens: Option<u32>,
        latency_ms: u64,
        status_code: u16,
        error: Option<String>,
    ) {
        let cfg = self.config.read().await;

        // 1. Calculate pricing
        let (prompt_cost_per_m, completion_cost_per_m) = get_model_pricing(&cfg, model);
        let prompt_t = prompt_tokens.unwrap_or(0);
        let completion_t = completion_tokens.unwrap_or(0);

        let cost = (prompt_t as f64 * prompt_cost_per_m + completion_t as f64 * completion_cost_per_m) / 1_000_000.0;

        // 2. Update stats
        let now = Local::now();
        let current_date = now.format("%Y-%m-%d").to_string();
        let current_month = now.format("%Y-%m").to_string();

        let mut stats = self.usage_stats.lock().unwrap();

        if stats.date != current_date {
            stats.date = current_date;
            stats.daily_spend = 0.0;
            stats.daily_prompt_tokens = 0;
            stats.daily_completion_tokens = 0;
        }
        if stats.month != current_month {
            stats.month = current_month;
            stats.monthly_spend = 0.0;
            stats.monthly_prompt_tokens = 0;
            stats.monthly_completion_tokens = 0;
        }

        stats.daily_spend += cost;
        stats.monthly_spend += cost;
        stats.total_spend += cost;

        stats.daily_prompt_tokens += prompt_t as u64;
        stats.daily_completion_tokens += completion_t as u64;
        stats.monthly_prompt_tokens += prompt_t as u64;
        stats.monthly_completion_tokens += completion_t as u64;
        stats.total_prompt_tokens += prompt_t as u64;
        stats.total_completion_tokens += completion_t as u64;

        // 3. Persist stats atomically
        let usage_file = cfg.limits.usage_file.clone().unwrap_or_else(|| "usage.json".to_string());
        let path = PathBuf::from(usage_file);
        let stats_clone = stats.clone();
        let file_lock = self.file_lock.clone();

        tokio::task::spawn_blocking(move || {
            let _guard = file_lock.lock().unwrap();
            if let Err(e) = save_usage_atomic(&path, &stats_clone) {
                tracing::error!("Failed to save usage stats atomically: {}", e);
            }
        });

        // 4. Log request details
        let entry = RequestLogEntry {
            timestamp: now.to_rfc3339(),
            model: model.to_string(),
            provider: provider.to_string(),
            prompt_tokens,
            completion_tokens,
            latency_ms,
            status_code,
            error: error.clone(),
        };

        // 5. Append to memory log buffer (always active if backend is Memory, Sqlite, or Jsonl)
        let backend = cfg.storage.backend.clone();
        if backend == StorageBackend::Memory || backend == StorageBackend::Sqlite || backend == StorageBackend::Jsonl {
            let mut logs = self.memory_logs.lock().unwrap();
            if logs.len() >= 100 {
                logs.pop_front();
            }
            logs.push_back(entry.clone());
        }

        // 6. Write to SQLite if enabled
        if backend == StorageBackend::Sqlite {
            let db_conn_clone = self.db_conn.clone();
            let entry_clone = entry.clone();

            let db_path_str = cfg.storage.path.clone().unwrap_or_else(|| "switchit.db".to_string());
            let db_path = PathBuf::from(&db_path_str);

            // Calculate retention threshold
            let retention_days = cfg.storage.retention_days.unwrap_or(7);
            // Delete logs older than retention days.
            let threshold = chrono::Utc::now() - chrono::Duration::days(retention_days as i64);
            let threshold_str = threshold.to_rfc3339();

            tokio::task::spawn_blocking(move || {
                let mut db_guard = db_conn_clone.lock().unwrap();
                if db_guard.is_none() {
                    if let Some(parent) = db_path.parent() {
                        if !parent.as_os_str().is_empty() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                    }
                    match Connection::open(&db_path) {
                        Ok(conn) => {
                            let _ = conn.execute("PRAGMA journal_mode = WAL", []);
                            let _ = conn.execute("PRAGMA synchronous = NORMAL", []);
                            let _ = conn.execute(
                                "CREATE TABLE IF NOT EXISTS request_logs (
                                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                                    timestamp TEXT NOT NULL,
                                    model TEXT NOT NULL,
                                    provider TEXT NOT NULL,
                                    prompt_tokens INTEGER,
                                    completion_tokens INTEGER,
                                    latency_ms INTEGER NOT NULL,
                                    status_code INTEGER NOT NULL,
                                    error TEXT
                                )",
                                [],
                            );
                            let _ = conn.execute(
                                "CREATE INDEX IF NOT EXISTS idx_request_logs_timestamp ON request_logs(timestamp)",
                                [],
                            );
                            *db_guard = Some(conn);
                        }
                        Err(e) => {
                            tracing::error!("Failed to open SQLite database: {}", e);
                        }
                    }
                }

                if let Some(conn) = db_guard.as_mut() {
                    let insert_res = conn.execute(
                        "INSERT INTO request_logs (timestamp, model, provider, prompt_tokens, completion_tokens, latency_ms, status_code, error) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                        rusqlite::params![
                            entry_clone.timestamp,
                            entry_clone.model,
                            entry_clone.provider,
                            entry_clone.prompt_tokens,
                            entry_clone.completion_tokens,
                            entry_clone.latency_ms,
                            entry_clone.status_code,
                            entry_clone.error,
                        ],
                    );
                    if let Err(e) = insert_res {
                        tracing::error!("Failed to insert request log into SQLite: {}", e);
                    }

                    let prune_res = conn.execute(
                        "DELETE FROM request_logs WHERE timestamp < ?1",
                        rusqlite::params![threshold_str],
                    );
                    if let Err(e) = prune_res {
                        tracing::error!("Failed to prune old request logs from SQLite: {}", e);
                    }
                }
            });
        }

        // 7. Write JSONL file if enabled
        if backend == StorageBackend::Jsonl {
            let path_str = cfg.storage.path.clone().unwrap_or_else(|| "requests.jsonl".to_string());
            let path_log = PathBuf::from(path_str);
            let max_size = cfg.storage.max_size_mb.unwrap_or(5) * 1024 * 1024;
            let max_backups = cfg.storage.max_backups.unwrap_or(3);
            let file_lock_log = self.file_lock.clone();

            tokio::task::spawn_blocking(move || {
                let _guard = file_lock_log.lock().unwrap();
                if let Err(e) = append_and_rotate_log(&path_log, &entry, max_size, max_backups) {
                    tracing::error!("Failed to write request log to {}: {}", path_log.display(), e);
                }
            });
        }
    }
}

/// Helper to load usage stats on startup.
fn load_usage(path: &Path) -> UsageStats {
    if let Ok(content) = std::fs::read_to_string(path) {
        if let Ok(stats) = serde_json::from_str::<UsageStats>(&content) {
            return stats;
        }
    }
    UsageStats::default()
}

/// Atomic write to usage tracking file via standard tempfile/rename pattern.
fn save_usage_atomic(path: &Path, stats: &UsageStats) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    let temp_path = path.with_extension("tmp");
    {
        let mut file = File::create(&temp_path)?;
        let content = serde_json::to_string_pretty(stats)?;
        file.write_all(content.as_bytes())?;
        file.flush()?;
    }

    std::fs::rename(&temp_path, path)?;
    Ok(())
}

/// Resolve prompt/completion token pricing for well-known models or custom overrides.
fn get_model_pricing(config: &Config, model_name: &str) -> (f64, f64) {
    // 1. Look up in config aliases first
    if let Some(alias) = config.models.iter().find(|m| m.alias == model_name) {
        if let (Some(p_cost), Some(c_cost)) = (alias.prompt_cost, alias.completion_cost) {
            return (p_cost, c_cost);
        }
    }
    // 2. Look up target model name in config aliases
    if let Some(alias) = config.models.iter().find(|m| m.target_model == model_name) {
        if let (Some(p_cost), Some(c_cost)) = (alias.prompt_cost, alias.completion_cost) {
            return (p_cost, c_cost);
        }
    }
    // 3. Fallbacks for well-known models (pricing in USD per 1M tokens)
    match model_name {
        "gemini-2.5-pro" | "gemini-1.5-pro" => (1.25, 5.00),
        "gemini-2.5-flash" | "gemini-2.0-flash" | "gemini-1.5-flash" => (0.075, 0.30),
        "gemini-2.0-flash-lite" => (0.0375, 0.15),
        "claude-opus-4-6" | "claude-opus-4-7" | "claude-opus-4-8" => (15.00, 75.00),
        "claude-sonnet-4-5" | "claude-sonnet-4-6" => (3.00, 15.00),
        "deepseek-v4-flash" => (0.14, 0.28),
        "deepseek-v4-pro" => (0.55, 2.19),
        // Fallback default (low cost)
        _ => (0.14, 0.28),
    }
}

/// Helper to write/rotate JSONL files.
fn append_and_rotate_log(
    path: &Path,
    entry: &RequestLogEntry,
    max_size: u64,
    max_backups: usize,
) -> anyhow::Result<()> {
    let mut json_bytes = serde_json::to_vec(entry)?;
    json_bytes.push(b'\n');

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    let file_size = if path.exists() {
        std::fs::metadata(path)?.len()
    } else {
        0
    };

    if file_size + (json_bytes.len() as u64) > max_size {
        rotate_logs(path, max_backups)?;
    }

    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;

    file.write_all(&json_bytes)?;
    file.flush()?;

    Ok(())
}

/// Rotates old backups (.1, .2, ...)
fn rotate_logs(path: &Path, max_backups: usize) -> anyhow::Result<()> {
    if max_backups == 0 {
        let _ = std::fs::remove_file(path);
        return Ok(());
    }

    for i in (1..max_backups).rev() {
        let from = path_with_suffix(path, i);
        let to = path_with_suffix(path, i + 1);
        if from.exists() {
            let _ = std::fs::rename(&from, &to);
        }
    }

    let to = path_with_suffix(path, 1);
    if path.exists() {
        let _ = std::fs::rename(path, &to);
    }

    Ok(())
}

fn path_with_suffix(path: &Path, suffix: usize) -> PathBuf {
    let mut os_string = path.as_os_str().to_os_string();
    os_string.push(format!(".{}", suffix));
    PathBuf::from(os_string)
}

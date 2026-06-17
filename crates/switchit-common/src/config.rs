use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct Config {
    #[serde(default)]
    pub server: ServerConfig,
    #[serde(default)]
    pub auth: AuthConfig,
    #[serde(default)]
    pub storage: StorageConfig,
    #[serde(default)]
    pub providers: Vec<ProviderConfig>,
    #[serde(default)]
    pub models: Vec<ModelAlias>,
    #[serde(default)]
    pub limits: LimitsConfig,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ServerConfig {
    #[serde(default = "default_listen")]
    pub listen: String,
    #[serde(default = "default_log_level")]
    pub log_level: String,
    /// TCP port for control interface (Windows-compatible, no Unix socket needed)
    #[serde(default = "default_ctl_port")]
    pub ctl_port: u16,
    #[serde(default = "default_ctl_listen")]
    pub ctl_listen: String,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            listen: default_listen(),
            log_level: default_log_level(),
            ctl_port: default_ctl_port(),
            ctl_listen: default_ctl_listen(),
        }
    }
}

fn default_listen() -> String {
    "127.0.0.1:3000".to_string()
}
fn default_log_level() -> String {
    "info".to_string()
}
fn default_ctl_port() -> u16 {
    3001
}
fn default_ctl_listen() -> String {
    "127.0.0.1".to_string()
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct AuthConfig {
    /// API keys allowed to use this gateway.
    /// Empty = no auth (local / trusted-network mode).
    #[serde(default)]
    pub keys: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct StorageConfig {
    #[serde(default)]
    pub backend: StorageBackend,
    pub path: Option<String>,
    pub max_size_mb: Option<u64>,
    pub max_backups: Option<usize>,
    pub retention_days: Option<u32>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum StorageBackend {
    #[default]
    None,
    Memory,
    Jsonl,
    Sqlite,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ProviderConfig {
    pub name: String,
    pub base_url: String,
    pub api_key: String,
    #[serde(default = "default_priority")]
    pub priority: u8,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub headers: Option<HashMap<String, String>>,
}

fn default_priority() -> u8 {
    1
}
fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ModelAlias {
    pub alias: String,
    pub target_provider: String,
    pub target_model: String,
    pub prompt_cost: Option<f64>,      // per 1M tokens, in USD
    pub completion_cost: Option<f64>,  // per 1M tokens, in USD
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LimitsConfig {
    #[serde(default = "default_max_retries")]
    pub max_retries: u8,
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
    #[serde(default = "default_pool_max_idle")]
    pub pool_max_idle: usize,
    pub daily_budget: Option<f64>,     // in USD
    pub monthly_budget: Option<f64>,   // in USD
    pub usage_file: Option<String>,    // path to file tracking usage (defaults to usage.json)
}

impl Default for LimitsConfig {
    fn default() -> Self {
        Self {
            max_retries: default_max_retries(),
            timeout_secs: default_timeout_secs(),
            pool_max_idle: default_pool_max_idle(),
            daily_budget: None,
            monthly_budget: None,
            usage_file: None,
        }
    }
}

fn default_max_retries() -> u8 {
    2
}
fn default_timeout_secs() -> u64 {
    30
}
fn default_pool_max_idle() -> usize {
    2
}

impl Config {
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let content = std::fs::read_to_string(path.as_ref())
            .with_context(|| format!("Failed to read config: {}", path.as_ref().display()))?;
        let expanded = expand_env_vars(&content);
        let config: Config =
            toml::from_str(&expanded).context("Failed to parse config TOML")?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<()> {
        Ok(())
    }

    /// Resolve a model name to `(provider_name, target_model)`.
    ///
    /// Lookup order:
    /// 1. Explicit `[[models]]` aliases
    /// 2. Auto-detect from model name prefix  (`gemini-*` → gemini provider)
    /// 3. First enabled provider as fallback
    pub fn resolve_model<'a>(&'a self, model: &'a str) -> (&'a str, &'a str) {
        if let Some(alias) = self.models.iter().find(|m| m.alias == model) {
            return (&alias.target_provider, &alias.target_model);
        }
        if model.starts_with("gemini") {
            return ("gemini", model);
        }
        if let Some(p) = self.providers.iter().find(|p| p.enabled) {
            return (&p.name, model);
        }
        ("gemini", model)
    }

    /// Find an enabled provider by name.
    pub fn provider(&self, name: &str) -> Option<&ProviderConfig> {
        self.providers.iter().find(|p| p.name == name && p.enabled)
    }

    /// Find all enabled providers by name, sorted by priority (descending).
    pub fn providers_by_name(&self, name: &str) -> Vec<ProviderConfig> {
        let mut list: Vec<ProviderConfig> = self.providers
            .iter()
            .filter(|p| p.name == name && p.enabled)
            .cloned()
            .collect();
        // Sort descending by priority (higher priority/value tried first)
        list.sort_by(|a, b| b.priority.cmp(&a.priority));
        list
    }
}

/// Expand `${VAR}` placeholders using environment variables.
fn expand_env_vars(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '$' && chars.peek() == Some(&'{') {
            chars.next(); // consume '{'
            let mut var_name = String::new();
            let mut closed = false;
            for c in chars.by_ref() {
                if c == '}' {
                    closed = true;
                    break;
                }
                var_name.push(c);
            }
            if closed {
                let value = std::env::var(&var_name).unwrap_or_default();
                result.push_str(&value);
            } else {
                // Malformed — push literally
                result.push_str("${");
                result.push_str(&var_name);
            }
        } else {
            result.push(ch);
        }
    }
    result
}

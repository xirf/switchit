use serde::{Deserialize, Serialize};
use crate::types::{RequestLogEntry, UsageStats};

/// Messages sent to the daemon over the control socket.
#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum CtlMessage {
    Ping,
    Reload,
    GetStats,
    GetUsage,
    GetLogs,
    Shutdown,
}

/// Responses returned by the daemon over the control socket.
#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CtlResponse {
    Pong,
    Ok,
    Stats(Stats),
    Usage(UsageStats),
    Logs { entries: Vec<RequestLogEntry> },
    Error { message: String },
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct Stats {
    pub uptime_secs: u64,
    pub total_requests: u64,
    pub error_count: u64,
    pub active_connections: u32,
}

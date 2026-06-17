use std::sync::Arc;

use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

use switchit_common::{
    config::Config,
    ctl::{CtlMessage, CtlResponse, Stats},
};

use crate::AppState;

/// Run a TCP control socket on `{bind_ip}:{port}`.
///
/// Protocol: newline-delimited JSON.
/// Send:    `{"cmd":"ping"}\n`
/// Receive: `{"type":"pong"}\n`
pub async fn run(bind_ip: &str, port: u16, state: Arc<AppState>) -> anyhow::Result<()> {
    let listener = TcpListener::bind(format!("{}:{}", bind_ip, port)).await?;
    tracing::info!("Control socket listening on {}:{}", bind_ip, port);

    loop {
        let (stream, addr) = listener.accept().await?;
        tracing::debug!("Control connection from {}", addr);
        let state = state.clone();
        tokio::spawn(handle_client(stream, state));
    }
}

async fn handle_client(stream: tokio::net::TcpStream, state: Arc<AppState>) {
    let (reader, mut writer) = stream.into_split();
    let mut reader = BufReader::new(reader);
    let mut line = String::new();

    loop {
        line.clear();
        match reader.read_line(&mut line).await {
            Ok(0) => break, // EOF — client disconnected
            Ok(_) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }

                let response = dispatch(trimmed, &state).await;
                let mut resp_str = serde_json::to_string(&response).unwrap_or_else(|_| {
                    r#"{"type":"error","message":"serialization failed"}"#.to_string()
                });
                resp_str.push('\n');

                if writer.write_all(resp_str.as_bytes()).await.is_err() {
                    break;
                }
            }
            Err(e) => {
                tracing::debug!("Control client I/O error: {}", e);
                break;
            }
        }
    }
}

async fn dispatch(json: &str, state: &Arc<AppState>) -> CtlResponse {
    let msg: CtlMessage = match serde_json::from_str(json) {
        Ok(m) => m,
        Err(e) => {
            return CtlResponse::Error {
                message: format!("Parse error: {}", e),
            }
        }
    };

    match msg {
        CtlMessage::Ping => CtlResponse::Pong,

        CtlMessage::GetStats => {
            let s = state.stats.lock().await.clone();
            CtlResponse::Stats(Stats {
                uptime_secs: state.start_time.elapsed().as_secs(),
                ..s
            })
        }

        CtlMessage::GetUsage => {
            CtlResponse::Usage(state.storage.get_usage())
        }

        CtlMessage::GetLogs => {
            CtlResponse::Logs { entries: state.storage.get_logs() }
        }

        CtlMessage::Reload => {
            match Config::load(&state.config_path) {
                Ok(new_cfg) => {
                    *state.config.write().await = new_cfg;
                    tracing::info!("Config reloaded via control socket");
                    CtlResponse::Ok
                }
                Err(e) => CtlResponse::Error {
                    message: format!("Reload failed: {}", e),
                },
            }
        }

        CtlMessage::Shutdown => {
            // Best-effort: log and acknowledge.
            // The TUI can follow up by sending SIGTERM on Linux.
            // On Windows, the user should use Ctrl+C in the daemon window.
            tracing::warn!("Shutdown requested via control socket");
            CtlResponse::Ok
        }
    }
}

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use std::io;
use tokio::net::TcpStream;
use ratatui::Terminal;
use ratatui::widgets::TableState;
use crossterm::event::{self, Event, KeyCode};
use switchit_common::config::Config;
use switchit_common::ctl::{CtlMessage, CtlResponse, Stats};
use switchit_common::types::{RequestLogEntry, UsageStats};
use crate::network::{query_daemon, send_msg};
use crate::ui::draw_ui;

pub async fn run_app<B: ratatui::backend::Backend>(
    terminal: &mut Terminal<B>,
    addr: SocketAddr,
    config_path: PathBuf,
) -> io::Result<()> {
    let mut config = Config::load(&config_path).unwrap_or_default();
    let mut stream_opt: Option<TcpStream> = None;
    let mut connected = false;

    let mut stats_data = Stats::default();
    let mut usage_data = UsageStats::default();
    let mut logs_data: Vec<RequestLogEntry> = Vec::new();
    let mut logs_len = 0;

    let mut table_state = TableState::default();
    table_state.select(None);

    let mut last_tick = Instant::now();
    let tick_rate = Duration::from_millis(500);

    let mut status_msg: Option<(String, Instant)> = None;

    loop {
        // Reload config locally to handle limits updates if the user modifies config.toml
        if let Ok(new_cfg) = Config::load(&config_path) {
            config = new_cfg;
        }

        // Auto-select first element if log table selection is lost but logs are present
        if logs_len > 0 && table_state.selected().is_none() {
            table_state.select(Some(0));
        }

        // Draw UI
        terminal.draw(|f| {
            draw_ui(
                f,
                &config,
                &stats_data,
                &usage_data,
                &logs_data,
                &mut table_state,
                &status_msg,
                connected,
                addr,
            );
        })?;

        // Calculate time to sleep until next tick
        let timeout = tick_rate
            .checked_sub(last_tick.elapsed())
            .unwrap_or_else(|| Duration::from_secs(0));

        if event::poll(timeout)? {
            if let Event::Key(key) = event::read()? {
                if key.kind == event::KeyEventKind::Press {
                    match key.code {
                        KeyCode::Char('q') | KeyCode::Esc => {
                            break;
                        }
                        KeyCode::Char('r') => {
                            if connected {
                                if let Some(stream) = &mut stream_opt {
                                    match send_msg(stream, &CtlMessage::Reload).await {
                                        Ok(CtlResponse::Ok) => {
                                            status_msg = Some(("Config reloaded successfully!".to_string(), Instant::now()));
                                        }
                                        Ok(CtlResponse::Error { message }) => {
                                            status_msg = Some((format!("Reload failed: {}", message), Instant::now()));
                                        }
                                        Err(e) => {
                                            status_msg = Some((format!("Reload connection error: {}", e), Instant::now()));
                                            stream_opt = None;
                                            connected = false;
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                        KeyCode::Char('s') => {
                            if connected {
                                if let Some(stream) = &mut stream_opt {
                                    match send_msg(stream, &CtlMessage::Shutdown).await {
                                        Ok(CtlResponse::Ok) => {
                                            status_msg = Some(("Daemon shutdown requested!".to_string(), Instant::now()));
                                        }
                                        Err(e) => {
                                            status_msg = Some((format!("Shutdown connection error: {}", e), Instant::now()));
                                            stream_opt = None;
                                            connected = false;
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                        KeyCode::Up => {
                            if logs_len > 0 {
                                let i = match table_state.selected() {
                                    Some(i) => {
                                        if i == 0 {
                                            logs_len - 1
                                        } else {
                                            i - 1
                                        }
                                    }
                                    None => 0,
                                };
                                table_state.select(Some(i));
                            }
                        }
                        KeyCode::Down => {
                            if logs_len > 0 {
                                let i = match table_state.selected() {
                                    Some(i) => {
                                        if i >= logs_len - 1 {
                                            0
                                        } else {
                                            i + 1
                                        }
                                    }
                                    None => 0,
                                };
                                table_state.select(Some(i));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        if last_tick.elapsed() >= tick_rate {
            // Query daemon stats
            match query_daemon(addr, &mut stream_opt).await {
                Ok((s, u, l)) => {
                    stats_data = s;
                    usage_data = u;
                    logs_len = l.len();
                    logs_data = l;
                    connected = true;
                }
                Err(_) => {
                    connected = false;
                    stream_opt = None;
                }
            }
            last_tick = Instant::now();
        }

        if let Some((_, timestamp)) = &status_msg {
            if timestamp.elapsed() > Duration::from_secs(3) {
                status_msg = None;
            }
        }
    }

    Ok(())
}

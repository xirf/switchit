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
use crate::chat::{ChatState, ChatMessage, SenderRole, ChatMode, ChatStatus, ChatEvent};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ActiveTab {
    Dashboard,
    Chat,
}

pub const HELP_TEXT: &str = "\
Available Chat Commands:
  /help             - Show this help message
  /tryall           - Toggle Try-All mode (auto-rotates models on failure)
  /model <alias>    - Select a model by its alias name
  /clear            - Clear chat history
  /tab              - Switch back to the Dashboard tab
  /<message>        - Send message to the selected model (default)";

async fn run_chat_task(
    client: reqwest::Client,
    base_url: String,
    auth_key: Option<String>,
    history: Vec<ChatMessage>,
    user_prompt: String,
    try_all: bool,
    models: Vec<String>,
    start_index: usize,
    tx: tokio::sync::mpsc::UnboundedSender<ChatEvent>,
) {
    let mut current_idx = start_index;
    let mut attempt = 0;
    let total_models = models.len();

    if total_models == 0 {
        let _ = tx.send(ChatEvent::Failure {
            error: "No models configured in Gateway".to_string(),
        });
        return;
    }

    loop {
        let model = &models[current_idx];
        let _ = tx.send(ChatEvent::TryingModel {
            model: model.clone(),
            attempt,
            index: current_idx,
        });

        match crate::network::chat_stream_once(
            &client,
            &base_url,
            auth_key.as_deref(),
            model,
            &history,
            &user_prompt,
            &tx,
        )
        .await
        {
            Ok(response) => {
                let _ = tx.send(ChatEvent::Success {
                    model: model.clone(),
                    response,
                });
                return;
            }
            Err(err) => {
                attempt += 1;
                if try_all && attempt < total_models {
                    // Try the next model in the list
                    current_idx = (current_idx + 1) % total_models;
                } else {
                    let err_msg = if try_all {
                        format!("All models failed. Last error: {}", err)
                    } else {
                        err
                    };
                    let _ = tx.send(ChatEvent::Failure { error: err_msg });
                    return;
                }
            }
        }
    }
}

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

    let mut active_tab = ActiveTab::Dashboard;

    let http_client = reqwest::Client::builder()
        .build()
        .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;

    // Determine gateway address mapping for HTTP.
    // Since we connect to the control socket at `addr`, the daemon is running on `addr.ip()`.
    // We parse the listen port from the config (defaulting to 3000) and use `addr.ip()`
    // as the host to support remote connections.
    let gateway_ip = addr.ip();
    let gateway_port = config
        .server
        .listen
        .split(':')
        .last()
        .and_then(|p| p.parse::<u16>().ok())
        .unwrap_or(3000);
    let base_url = format!("http://{}:{}", gateway_ip, gateway_port);
    let auth_key = config.auth.keys.first().cloned();

    let known_aliases: Vec<String> = config.models.iter().map(|m| m.alias.clone()).collect();
    let mut loaded_models = match crate::network::fetch_models(&http_client, &base_url, auth_key.as_deref(), &known_aliases).await {
        Ok(models) => models,
        Err(_) => known_aliases.clone(),
    };
    if loaded_models.is_empty() {
        loaded_models = known_aliases;
    }

    let mut chat_state = ChatState::new(loaded_models);
    let mut chat_rx: Option<tokio::sync::mpsc::UnboundedReceiver<ChatEvent>> = None;

    loop {
        // Reload config locally to handle limits updates if the user modifies config.toml
        if let Ok(new_cfg) = Config::load(&config_path) {
            config = new_cfg;
        }

        // Process background chat events
        let mut clear_chat_rx = false;
        if let Some(rx) = &mut chat_rx {
            while let Ok(event) = rx.try_recv() {
                match event {
                    ChatEvent::TryingModel { model, attempt, index } => {
                        chat_state.status = ChatStatus::Sending { model, attempt };
                        chat_state.trying = index;
                    }
                    ChatEvent::Chunk { content } => {
                        chat_state.status = ChatStatus::Sending {
                            model: chat_state.selected_model().to_string(),
                            attempt: 0,
                        };
                        let mut appended = false;
                        if let Some(last_msg) = chat_state.messages.last_mut() {
                            if let SenderRole::Assistant { .. } = last_msg.role {
                                last_msg.content.push_str(&content);
                                appended = true;
                            }
                        }
                        if !appended {
                            chat_state.messages.push(ChatMessage {
                                role: SenderRole::Assistant {
                                    model: chat_state.selected_model().to_string(),
                                },
                                content,
                            });
                        }
                        chat_state.scroll = 0; // keep scroll pinned to bottom on new text
                    }
                    ChatEvent::Success { model, response } => {
                        chat_state.status = ChatStatus::Idle;
                        let mut has_assistant = false;
                        if let Some(last_msg) = chat_state.messages.last_mut() {
                            if let SenderRole::Assistant { .. } = last_msg.role {
                                last_msg.content = response.clone();
                                has_assistant = true;
                            }
                        }
                        if !has_assistant {
                            chat_state.messages.push(ChatMessage {
                                role: SenderRole::Assistant { model },
                                content: response,
                            });
                        }
                        clear_chat_rx = true;
                        chat_state.scroll = 0;
                    }
                    ChatEvent::Failure { error } => {
                        chat_state.status = ChatStatus::Error(error.clone());
                        chat_state.push_system(format!("Error: {}", error));
                        clear_chat_rx = true;
                    }
                }
            }
        }
        if clear_chat_rx {
            chat_rx = None;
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
                active_tab,
                &chat_state,
            );
        })?;

        // Calculate time to sleep until next tick
        let timeout = tick_rate
            .checked_sub(last_tick.elapsed())
            .unwrap_or_else(|| Duration::from_secs(0));

        if event::poll(timeout)? {
            match event::read()? {
                Event::Key(key) => {
                    if key.kind == event::KeyEventKind::Press {
                        match active_tab {
                            ActiveTab::Dashboard => {
                                match key.code {
                                    KeyCode::Char('q') | KeyCode::Esc => {
                                        break;
                                    }
                                    KeyCode::Char('2') => {
                                        active_tab = ActiveTab::Chat;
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
                            ActiveTab::Chat => {
                                match key.code {
                                    KeyCode::Char('1') => {
                                        if chat_state.input == "/" || chat_state.input.is_empty() {
                                            active_tab = ActiveTab::Dashboard;
                                        } else {
                                            chat_state.input.push('1');
                                        }
                                    }
                                    KeyCode::Char('2') => {
                                        if chat_state.input == "/" || chat_state.input.is_empty() {
                                            // Stay on Chat
                                        } else {
                                            chat_state.input.push('2');
                                        }
                                    }
                                    KeyCode::Char(c) => {
                                        chat_state.input.push(c);
                                    }
                                    KeyCode::Backspace => {
                                        if chat_state.input.len() > 1 {
                                            chat_state.input.pop();
                                        }
                                    }
                                    KeyCode::Esc => {
                                        active_tab = ActiveTab::Dashboard;
                                    }
                                    KeyCode::PageUp | KeyCode::Up => {
                                        chat_state.scroll = chat_state.scroll.saturating_add(1);
                                    }
                                    KeyCode::PageDown | KeyCode::Down => {
                                        chat_state.scroll = chat_state.scroll.saturating_sub(1);
                                    }
                                    KeyCode::Enter => {
                                        let input = chat_state.input.trim().to_string();
                                        if !input.is_empty() {
                                            if input.starts_with('/') {
                                                let parts: Vec<&str> = input.split_whitespace().collect();
                                                let cmd = parts[0];
                                                match cmd {
                                                    "/help" => {
                                                        chat_state.push_system(HELP_TEXT);
                                                        chat_state.input = "/".to_string();
                                                    }
                                                    "/tryall" => {
                                                        chat_state.mode.toggle();
                                                        chat_state.push_system(format!("Try-All mode is now {}", chat_state.mode.label()));
                                                        chat_state.input = "/".to_string();
                                                    }
                                                    "/model" => {
                                                        if parts.len() < 2 {
                                                            chat_state.push_system("Usage: /model <alias>");
                                                        } else {
                                                            let alias = parts[1];
                                                            if let Some(idx) = chat_state.models.iter().position(|m| m == alias) {
                                                                chat_state.selected = idx;
                                                                chat_state.trying = idx;
                                                                chat_state.push_system(format!("Selected model: {}", alias));
                                                            } else {
                                                                chat_state.push_system(format!("Unknown model alias: '{}'", alias));
                                                            }
                                                        }
                                                        chat_state.input = "/".to_string();
                                                    }
                                                    "/clear" => {
                                                        chat_state.messages.clear();
                                                        chat_state.scroll = 0;
                                                        chat_state.push_system("Chat history cleared.");
                                                        chat_state.input = "/".to_string();
                                                    }
                                                    "/tab" => {
                                                        active_tab = ActiveTab::Dashboard;
                                                        chat_state.input = "/".to_string();
                                                    }
                                                    _ => {
                                                        let prompt = input.strip_prefix('/').unwrap_or(&input).trim().to_string();
                                                        if prompt.is_empty() {
                                                            chat_state.push_system("Cannot send an empty message.");
                                                        } else if chat_rx.is_some() {
                                                            chat_state.push_system("Please wait for the current request to complete.");
                                                        } else {
                                                            let history = chat_state.messages.clone();
                                                            chat_state.messages.push(ChatMessage {
                                                                role: SenderRole::User,
                                                                content: prompt.clone(),
                                                            });

                                                            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
                                                            chat_rx = Some(rx);

                                                            chat_state.trying = chat_state.selected;
                                                            chat_state.status = ChatStatus::Sending {
                                                                model: chat_state.selected_model().to_string(),
                                                                attempt: 0,
                                                            };

                                                            tokio::spawn(run_chat_task(
                                                                http_client.clone(),
                                                                base_url.clone(),
                                                                auth_key.clone(),
                                                                history,
                                                                prompt,
                                                                chat_state.mode == ChatMode::TryAll,
                                                                chat_state.models.clone(),
                                                                chat_state.selected,
                                                                tx,
                                                            ));
                                                        }
                                                        chat_state.input = "/".to_string();
                                                    }
                                                }
                                            } else {
                                                let prompt = input.trim().to_string();
                                                if !prompt.is_empty() {
                                                    if chat_rx.is_some() {
                                                        chat_state.push_system("Please wait for the current request to complete.");
                                                    } else {
                                                        let history = chat_state.messages.clone();
                                                        chat_state.messages.push(ChatMessage {
                                                            role: SenderRole::User,
                                                            content: prompt.clone(),
                                                        });

                                                        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
                                                        chat_rx = Some(rx);

                                                        chat_state.trying = chat_state.selected;
                                                        chat_state.status = ChatStatus::Sending {
                                                            model: chat_state.selected_model().to_string(),
                                                            attempt: 0,
                                                        };

                                                        tokio::spawn(run_chat_task(
                                                            http_client.clone(),
                                                            base_url.clone(),
                                                            auth_key.clone(),
                                                            history,
                                                            prompt,
                                                            chat_state.mode == ChatMode::TryAll,
                                                            chat_state.models.clone(),
                                                            chat_state.selected,
                                                            tx,
                                                        ));
                                                    }
                                                }
                                                chat_state.input = "/".to_string();
                                            }
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }
                Event::Mouse(mouse) => {
                    if active_tab == ActiveTab::Chat {
                        match mouse.kind {
                            event::MouseEventKind::ScrollUp => {
                                chat_state.scroll = chat_state.scroll.saturating_add(3);
                            }
                            event::MouseEventKind::ScrollDown => {
                                chat_state.scroll = chat_state.scroll.saturating_sub(3);
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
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

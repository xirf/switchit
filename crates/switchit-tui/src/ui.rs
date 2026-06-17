use std::net::SocketAddr;
use std::time::Instant;
use ratatui::{
    layout::{Constraint, Direction, Layout, Alignment},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Cell, Gauge, Paragraph, Row, Table, TableState, BorderType},
};
use switchit_common::config::Config;
use switchit_common::ctl::Stats;
use switchit_common::types::{RequestLogEntry, UsageStats};
use crate::utils::{format_timestamp, format_uptime, get_model_pricing};

pub fn draw_ui(
    f: &mut ratatui::Frame,
    config: &Config,
    stats: &Stats,
    usage: &UsageStats,
    logs: &[RequestLogEntry],
    table_state: &mut TableState,
    status_msg: &Option<(String, Instant)>,
    connected: bool,
    addr: SocketAddr,
    active_tab: crate::app::ActiveTab,
    chat_state: &crate::chat::ChatState,
) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),  // Header
            Constraint::Length(3),  // Tabs Bar
            Constraint::Min(10),    // Active Tab Content
            Constraint::Length(1),  // Footer
        ])
        .split(f.size());

    // 1. Render Header
    let status_style = if connected {
        Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)
    };

    let status_text = if connected { "ONLINE" } else { "OFFLINE" };
    let uptime_str = format_uptime(stats.uptime_secs);

    let header_content = vec![
        Line::from(vec![
            Span::styled("SwitchIt AI Gateway", Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
            Span::raw("  |  Status: "),
            Span::styled(status_text, status_style),
            Span::raw("  |  Uptime: "),
            Span::styled(uptime_str, Style::default().fg(Color::Yellow)),
            Span::raw("  |  Active Conns: "),
            Span::styled(stats.active_connections.to_string(), Style::default().fg(Color::Magenta)),
            Span::raw("  |  Control Socket: "),
            Span::styled(addr.to_string(), Style::default().fg(Color::DarkGray)),
        ])
    ];

    let header_block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Color::DarkGray));

    let header_paragraph = Paragraph::new(header_content)
        .block(header_block)
        .alignment(Alignment::Left);

    f.render_widget(header_paragraph, chunks[0]);

    if !connected {
        // Render Offline Alert overlay
        let offline_block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Double)
            .border_style(Style::default().fg(Color::Red));

        let offline_text = vec![
            Line::from(""),
            Line::from(Span::styled("DAEMON UNREACHABLE", Style::default().fg(Color::Red).add_modifier(Modifier::BOLD))),
            Line::from(""),
            Line::from(format!("Failed to connect to control port at {}", addr)),
            Line::from("Ensure the SwitchIt daemon is running on this machine."),
            Line::from(""),
            Line::from(Span::styled("Retrying connection automatically...", Style::default().fg(Color::DarkGray))),
        ];

        let offline_para = Paragraph::new(offline_text)
            .block(offline_block)
            .alignment(Alignment::Center);

        f.render_widget(offline_para, chunks[1].union(chunks[2]));

        // Render simple footer
        let footer = Paragraph::new("Press [q] or [Esc] to Quit")
            .style(Style::default().fg(Color::DarkGray));
        f.render_widget(footer, chunks[3]);
        return;
    }

    // 2. Render Tabs Bar
    let tab_block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Color::DarkGray));

    let tab_text = match active_tab {
        crate::app::ActiveTab::Dashboard => vec![
            Line::from(vec![
                Span::raw("  "),
                Span::styled("● [1] Dashboard ", Style::default().fg(Color::LightGreen).add_modifier(Modifier::BOLD)),
                Span::styled("   [2] Chat  ", Style::default().fg(Color::DarkGray)),
            ])
        ],
        crate::app::ActiveTab::Chat => vec![
            Line::from(vec![
                Span::raw("  "),
                Span::styled("  [1] Dashboard ", Style::default().fg(Color::DarkGray)),
                Span::styled("   ● [2] Chat  ", Style::default().fg(Color::LightMagenta).add_modifier(Modifier::BOLD)),
            ])
        ],
    };

    let tab_p = Paragraph::new(tab_text).block(tab_block);
    f.render_widget(tab_p, chunks[1]);

    // 3. Render Active Tab Content
    match active_tab {
        crate::app::ActiveTab::Dashboard => {
            let dash_chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(9),  // Stats & Budgets
                    Constraint::Min(10),    // Request logs table
                ])
                .split(chunks[2]);

            // Panel A & B (Budgets & Token Tracking)
            let stats_chunks = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([
                    Constraint::Percentage(50),
                    Constraint::Percentage(50),
                ])
                .split(dash_chunks[0]);

            // Panel A: Spend & Budgets
            let panel_a_block = Block::default()
                .title(" Budget & Spend ")
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(Color::Gray));

            let panel_a_layout = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(3),
                    Constraint::Length(3),
                    Constraint::Length(1),
                ])
                .split(panel_a_block.inner(stats_chunks[0]));

            f.render_widget(panel_a_block, stats_chunks[0]);

            // Daily Spend Gauge
            let daily_limit = config.limits.daily_budget;
            let daily_ratio = if let Some(limit) = daily_limit {
                if limit > 0.0 {
                    (usage.daily_spend / limit).min(1.0)
                } else {
                    0.0
                }
            } else {
                0.0
            };

            let daily_gauge_color = if daily_ratio >= 0.9 {
                Color::Red
            } else if daily_ratio >= 0.7 {
                Color::Yellow
            } else {
                Color::Green
            };

            let daily_label = if let Some(limit) = daily_limit {
                format!("Daily Spend: ${:.4} / ${:.2} ({:.1}%)", usage.daily_spend, limit, daily_ratio * 100.0)
            } else {
                format!("Daily Spend: ${:.4} (No Limit)", usage.daily_spend)
            };

            let daily_gauge = Gauge::default()
                .gauge_style(Style::default().fg(daily_gauge_color).bg(Color::DarkGray))
                .ratio(daily_ratio)
                .label(daily_label);
            f.render_widget(daily_gauge, panel_a_layout[0]);

            // Monthly Spend Gauge
            let monthly_limit = config.limits.monthly_budget;
            let monthly_ratio = if let Some(limit) = monthly_limit {
                if limit > 0.0 {
                    (usage.monthly_spend / limit).min(1.0)
                } else {
                    0.0
                }
            } else {
                0.0
            };

            let monthly_gauge_color = if monthly_ratio >= 0.9 {
                Color::Red
            } else if monthly_ratio >= 0.7 {
                Color::Yellow
            } else {
                Color::Green
            };

            let monthly_label = if let Some(limit) = monthly_limit {
                format!("Monthly Spend: ${:.4} / ${:.2} ({:.1}%)", usage.monthly_spend, limit, monthly_ratio * 100.0)
            } else {
                format!("Monthly Spend: ${:.4} (No Limit)", usage.monthly_spend)
            };

            let monthly_gauge = Gauge::default()
                .gauge_style(Style::default().fg(monthly_gauge_color).bg(Color::DarkGray))
                .ratio(monthly_ratio)
                .label(monthly_label);
            f.render_widget(monthly_gauge, panel_a_layout[1]);

            // Total Spend Text
            let total_spend_text = vec![
                Line::from(vec![
                    Span::raw("Lifetime Total Spend: "),
                    Span::styled(format!("${:.6}", usage.total_spend), Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
                ])
            ];
            let total_spend_p = Paragraph::new(total_spend_text);
            f.render_widget(total_spend_p, panel_a_layout[2]);

            // Panel B: Token Tracking Table
            let panel_b_block = Block::default()
                .title(" Token Usage ")
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(Color::Gray));

            let token_rows = vec![
                Row::new(vec![
                    Cell::from("Period").style(Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
                    Cell::from("Prompt").style(Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
                    Cell::from("Completion").style(Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
                    Cell::from("Total").style(Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
                ]).style(Style::default().bg(Color::DarkGray)).height(1),

                Row::new(vec![
                    Cell::from("Daily"),
                    Cell::from(usage.daily_prompt_tokens.to_string()),
                    Cell::from(usage.daily_completion_tokens.to_string()),
                    Cell::from((usage.daily_prompt_tokens + usage.daily_completion_tokens).to_string()),
                ]),

                Row::new(vec![
                    Cell::from("Monthly"),
                    Cell::from(usage.monthly_prompt_tokens.to_string()),
                    Cell::from(usage.monthly_completion_tokens.to_string()),
                    Cell::from((usage.monthly_prompt_tokens + usage.monthly_completion_tokens).to_string()),
                ]),

                Row::new(vec![
                    Cell::from("Lifetime"),
                    Cell::from(usage.total_prompt_tokens.to_string()),
                    Cell::from(usage.total_completion_tokens.to_string()),
                    Cell::from((usage.total_prompt_tokens + usage.total_completion_tokens).to_string()),
                ]),
            ];

            let token_table = Table::new(
                token_rows,
                [
                    Constraint::Percentage(25),
                    Constraint::Percentage(25),
                    Constraint::Percentage(25),
                    Constraint::Percentage(25),
                ]
            )
            .block(panel_b_block)
            .column_spacing(1);

            f.render_widget(token_table, stats_chunks[1]);

            // Request Logs Table
            let table_block = Block::default()
                .title(" Recent Requests ")
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(Color::Gray));

            let header_cells = ["Time", "Model", "Provider", "Tokens (P/C)", "Latency", "Cost", "Status"]
                .iter()
                .map(|h| Cell::from(*h).style(Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)));

            let header_row = Row::new(header_cells)
                .style(Style::default().bg(Color::DarkGray))
                .height(1);

            let rows = logs.iter().rev().map(|entry| {
                let p_tokens = entry.prompt_tokens.unwrap_or(0);
                let c_tokens = entry.completion_tokens.unwrap_or(0);

                let (prompt_cost_per_m, completion_cost_per_m) = get_model_pricing(config, &entry.model);
                let cost = (p_tokens as f64 * prompt_cost_per_m + c_tokens as f64 * completion_cost_per_m) / 1_000_000.0;

                let status_color = match entry.status_code {
                    200 => Color::Green,
                    429 => Color::LightYellow,
                    _ => Color::Red,
                };

                let status_cell = Cell::from(entry.status_code.to_string())
                    .style(Style::default().fg(status_color).add_modifier(Modifier::BOLD));

                let time_formatted = format_timestamp(&entry.timestamp);

                Row::new(vec![
                    Cell::from(time_formatted),
                    Cell::from(entry.model.clone()),
                    Cell::from(entry.provider.clone()),
                    Cell::from(format!("{}/{}", p_tokens, c_tokens)),
                    Cell::from(format!("{}ms", entry.latency_ms)),
                    Cell::from(format!("${:.6}", cost)),
                    status_cell,
                ])
            });

            let table = Table::new(
                rows,
                [
                    Constraint::Length(12),
                    Constraint::Percentage(30),
                    Constraint::Percentage(15),
                    Constraint::Length(14),
                    Constraint::Length(10),
                    Constraint::Length(12),
                    Constraint::Length(8),
                ]
            )
            .header(header_row)
            .block(table_block)
            .highlight_style(Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD))
            .highlight_symbol("> ")
            .column_spacing(1);

            f.render_stateful_widget(table, dash_chunks[1], table_state);
        }
        crate::app::ActiveTab::Chat => {
            let chat_chunks = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([
                    Constraint::Percentage(28),
                    Constraint::Percentage(72),
                ])
                .split(chunks[2]);

            let sidebar_chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Min(5),
                    Constraint::Length(7),
                ])
                .split(chat_chunks[0]);

            let main_chat_chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Min(10),
                    Constraint::Length(3),
                ])
                .split(chat_chunks[1]);

            // Model list
            let models_block = Block::default()
                .title(" Models ")
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(Color::Gray));

            let mut model_lines = Vec::new();
            if chat_state.models.is_empty() {
                model_lines.push(Line::from(vec![
                    Span::styled("No models configured", Style::default().fg(Color::DarkGray).add_modifier(Modifier::ITALIC))
                ]));
            } else {
                for (idx, m) in chat_state.models.iter().enumerate() {
                    let is_selected = idx == chat_state.selected;
                    let is_trying = idx == chat_state.trying;

                    let line = if is_trying && matches!(chat_state.status, crate::chat::ChatStatus::Sending { .. }) {
                        Line::from(vec![
                            Span::styled(" ⟳ ", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
                            Span::styled(m, Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
                        ])
                    } else if is_selected {
                        Line::from(vec![
                            Span::styled(" ▶ ", Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
                            Span::styled(m, Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
                        ])
                    } else {
                        Line::from(vec![
                            Span::raw("   "),
                            Span::styled(m, Style::default().fg(Color::Gray)),
                        ])
                    };
                    model_lines.push(line);
                }
            }

            let models_para = Paragraph::new(model_lines).block(models_block);
            f.render_widget(models_para, sidebar_chunks[0]);

            // Mode / Status details panel
            let status_block = Block::default()
                .title(" Status ")
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(Color::Gray));

            let tryall_style = if chat_state.mode == crate::chat::ChatMode::TryAll {
                Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::DarkGray)
            };

            let status_line = match &chat_state.status {
                crate::chat::ChatStatus::Idle => Span::styled("IDLE", Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)),
                crate::chat::ChatStatus::Sending { model, attempt } => {
                    Span::styled(
                        format!("SENDING [{}] (att {})", model, attempt + 1),
                        Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)
                    )
                }
                crate::chat::ChatStatus::Error(e) => Span::styled(format!("ERR: {}", e), Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)),
            };

            let details_lines = vec![
                Line::from(vec![
                    Span::raw("TryAll Mode: "),
                    Span::styled(chat_state.mode.label(), tryall_style),
                ]),
                Line::from(""),
                Line::from(vec![
                    Span::raw("Status: "),
                    status_line,
                ]),
            ];

            let details_para = Paragraph::new(details_lines).block(status_block);
            f.render_widget(details_para, sidebar_chunks[1]);

            // Chat History
            let chat_block = Block::default()
                .title(" Chat History ")
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(Color::Gray));

            let chat_width = main_chat_chunks[0].width.saturating_sub(4) as usize;

            let mut chat_lines = Vec::new();
            if chat_state.messages.is_empty() {
                chat_lines.push(Line::from(vec![
                    Span::styled("No messages. Type a message below and press Enter.", Style::default().fg(Color::DarkGray).add_modifier(Modifier::ITALIC))
                ]));
            } else {
                for msg in &chat_state.messages {
                    match &msg.role {
                        crate::chat::SenderRole::User => {
                            chat_lines.push(Line::from(vec![
                                Span::styled("● You", Style::default().fg(Color::LightGreen).add_modifier(Modifier::BOLD)),
                            ]));
                            for line in wrap_text(&msg.content, chat_width) {
                                chat_lines.push(Line::from(vec![
                                    Span::raw("  "),
                                    Span::styled(line, Style::default().fg(Color::White)),
                                ]));
                            }
                            chat_lines.push(Line::from(""));
                        }
                        crate::chat::SenderRole::Assistant { model } => {
                            chat_lines.push(Line::from(vec![
                                Span::styled(format!("● {}", model), Style::default().fg(Color::LightBlue).add_modifier(Modifier::BOLD)),
                            ]));
                            for line in wrap_text(&msg.content, chat_width) {
                                chat_lines.push(Line::from(vec![
                                    Span::raw("  "),
                                    Span::styled(line, Style::default().fg(Color::LightCyan)),
                                ]));
                            }
                            chat_lines.push(Line::from(""));
                        }
                        crate::chat::SenderRole::System => {
                            chat_lines.push(Line::from(vec![
                                Span::styled("ℹ System Info", Style::default().fg(Color::DarkGray).add_modifier(Modifier::BOLD | Modifier::ITALIC)),
                            ]));
                            for line in wrap_text(&msg.content, chat_width) {
                                chat_lines.push(Line::from(vec![
                                    Span::raw("  "),
                                    Span::styled(line, Style::default().fg(Color::DarkGray).add_modifier(Modifier::ITALIC)),
                                ]));
                            }
                            chat_lines.push(Line::from(""));
                        }
                    }
                }
            }

            let chat_area_height = main_chat_chunks[0].height.saturating_sub(2);
            let total_lines = chat_lines.len() as u16;
            let max_scroll = total_lines.saturating_sub(chat_area_height);
            let clamped_scroll = chat_state.scroll.min(max_scroll);
            let scroll_y = max_scroll.saturating_sub(clamped_scroll);

            let chat_para = Paragraph::new(chat_lines)
                .block(chat_block)
                .scroll((scroll_y, 0));
            f.render_widget(chat_para, main_chat_chunks[0]);

            // Command input bar
            let input_block = Block::default()
                .title(" Command ")
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(Color::Cyan));

            let input_para = Paragraph::new(Span::styled(&chat_state.input, Style::default().fg(Color::White)))
                .block(input_block);
            f.render_widget(input_para, main_chat_chunks[1]);

            // Draw cursor
            let input_rect = main_chat_chunks[1];
            let cursor_x = input_rect.x + 1 + (chat_state.input.len() as u16);
            if cursor_x < input_rect.x + input_rect.width - 1 {
                f.set_cursor(cursor_x, input_rect.y + 1);
            } else {
                f.set_cursor(input_rect.x + input_rect.width - 2, input_rect.y + 1);
            }
        }
    }

    // 4. Render Footer
    let footer_text = if active_tab == crate::app::ActiveTab::Chat {
        Line::from(vec![
            Span::raw("Press "),
            Span::styled("[Esc]", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
            Span::raw(" to return to Dashboard | Type "),
            Span::styled("/help", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
            Span::raw(" for available chat commands | Use "),
            Span::styled("[PageUp/PageDown]", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
            Span::raw(" to scroll chat"),
        ])
    } else if let Some((msg, _)) = status_msg {
        Line::from(vec![
            Span::styled("STATUS: ", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
            Span::styled(msg, Style::default().fg(Color::White)),
        ])
    } else {
        Line::from(vec![
            Span::raw("Press "),
            Span::styled("[q]", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
            Span::raw(" or "),
            Span::styled("[Esc]", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
            Span::raw(" to Quit | "),
            Span::styled("[r]", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
            Span::raw(" to Reload Daemon Config | "),
            Span::styled("[s]", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
            Span::raw(" to Shutdown Daemon | Use "),
            Span::styled("[Up/Down]", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
            Span::raw(" to scroll logs | Press "),
            Span::styled("[2]", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
            Span::raw(" for Chat"),
        ])
    };

    let footer_p = Paragraph::new(footer_text)
        .style(Style::default().fg(Color::DarkGray));
    f.render_widget(footer_p, chunks[3]);
}

fn wrap_text(text: &str, max_width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        if paragraph.is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut current_line = String::new();
        for word in paragraph.split_whitespace() {
            if current_line.is_empty() {
                current_line = word.to_string();
            } else if current_line.len() + 1 + word.len() <= max_width {
                current_line.push(' ');
                current_line.push_str(word);
            } else {
                lines.push(current_line);
                current_line = word.to_string();
            }
        }
        if !current_line.is_empty() {
            lines.push(current_line);
        }
    }
    lines
}

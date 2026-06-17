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
) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),  // Header
            Constraint::Length(9),  // Stats & Budgets
            Constraint::Min(10),    // Request logs table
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

    // 2. Render Stats & Budgets Panels (horizontal division)
    let stats_chunks = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage(50), // Panel A: Budgets & Spend info
            Constraint::Percentage(50), // Panel B: Token Tracking Details
        ])
        .split(chunks[1]);

    // Panel A: Spend & Budgets
    let panel_a_block = Block::default()
        .title(" Budget & Spend ")
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Color::Gray));

    let panel_a_layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // Daily
            Constraint::Length(3), // Monthly
            Constraint::Length(1), // Total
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

    // 3. Render Request Logs Table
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

    f.render_stateful_widget(table, chunks[2], table_state);

    // 4. Render Footer
    let footer_text = if let Some((msg, _)) = status_msg {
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
            Span::raw(" to scroll logs"),
        ])
    };

    let footer_p = Paragraph::new(footer_text)
        .style(Style::default().fg(Color::DarkGray));
    f.render_widget(footer_p, chunks[3]);
}

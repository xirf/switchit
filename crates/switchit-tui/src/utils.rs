use switchit_common::config::Config;
use chrono::Local;

pub fn format_timestamp(ts: &str) -> String {
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(ts) {
        dt.with_timezone(&Local).format("%H:%M:%S").to_string()
    } else {
        ts.to_string()
    }
}

pub fn format_uptime(secs: u64) -> String {
    let days = secs / 86400;
    let hours = (secs % 86400) / 3600;
    let minutes = (secs % 3600) / 60;
    let seconds = secs % 60;
    if days > 0 {
        format!("{}d {}h {}m", days, hours, minutes)
    } else if hours > 0 {
        format!("{}h {}m {}s", hours, minutes, seconds)
    } else if minutes > 0 {
        format!("{}m {}s", minutes, seconds)
    } else {
        format!("{}s", seconds)
    }
}

pub fn get_model_pricing(config: &Config, model_name: &str) -> (f64, f64) {
    if let Some(alias) = config.models.iter().find(|m| m.alias == model_name) {
        if let (Some(p_cost), Some(c_cost)) = (alias.prompt_cost, alias.completion_cost) {
            return (p_cost, c_cost);
        }
    }
    if let Some(alias) = config.models.iter().find(|m| m.target_model == model_name) {
        if let (Some(p_cost), Some(c_cost)) = (alias.prompt_cost, alias.completion_cost) {
            return (p_cost, c_cost);
        }
    }
    match model_name {
        "gemini-2.5-pro" | "gemini-1.5-pro" => (1.25, 5.00),
        "gemini-2.5-flash" | "gemini-2.0-flash" | "gemini-1.5-flash" => (0.075, 0.30),
        "gemini-2.0-flash-lite" => (0.0375, 0.15),
        "claude-opus-4-6" | "claude-opus-4-7" | "claude-opus-4-8" => (15.00, 75.00),
        "claude-sonnet-4-5" | "claude-sonnet-4-6" => (3.00, 15.00),
        "deepseek-v4-flash" => (0.14, 0.28),
        "deepseek-v4-pro" => (0.55, 2.19),
        _ => (0.14, 0.28),
    }
}

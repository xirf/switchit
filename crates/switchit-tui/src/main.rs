use crossterm::{
    event::{DisableMouseCapture, EnableMouseCapture},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{backend::CrosstermBackend, Terminal};
use std::{io, net::SocketAddr, path::PathBuf};
use switchit_common::config::Config;

mod app;
mod chat;
mod network;
mod ui;
mod utils;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();

    let connect_addr = args
        .windows(2)
        .find(|w| w[0] == "--connect")
        .map(|w| w[1].clone());

    let (addr, config_path) = if let Some(ref c_addr) = connect_addr {
        let parsed_addr: SocketAddr = c_addr.parse()?;
        (parsed_addr, PathBuf::from("config.toml"))
    } else {
        let config_path = args
            .windows(2)
            .find(|w| w[0] == "--config")
            .map(|w| PathBuf::from(&w[1]))
            .unwrap_or_else(|| PathBuf::from("config.toml"));

        // Try loading config to determine ctl port
        let config = Config::load(&config_path).unwrap_or_else(|e| {
            eprintln!("Warning: Failed to load config from {}: {}. Using default fallback.", config_path.display(), e);
            // Provide a bare minimal fallback config
            Config {
                server: switchit_common::config::ServerConfig {
                    listen: "127.0.0.1:3000".to_string(),
                    log_level: "info".to_string(),
                    ctl_port: 3001,
                    ctl_listen: "127.0.0.1".to_string(),
                },
                auth: Default::default(),
                storage: Default::default(),
                providers: vec![],
                models: vec![],
                limits: Default::default(),
            }
        });

        let ctl_port = config.server.ctl_port;
        let parsed_addr: SocketAddr = format!("127.0.0.1:{}", ctl_port).parse()?;
        (parsed_addr, config_path)
    };

    // Setup terminal
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    // Run TUI loop
    let res = app::run_app(&mut terminal, addr, config_path).await;

    // Restore terminal
    disable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableMouseCapture
    )?;
    terminal.show_cursor()?;

    if let Err(err) = res {
        println!("{:?}", err);
    }

    Ok(())
}

# SwitchIt AI Gateway

SwitchIt is a lightweight, OpenAI-compatible AI gateway. I built it because I needed a simple gateway for my projects running on resource-constrained hardware like Set-Top Boxes (STB).

---

## Features

- **OpenAI Compatible**: Exposes `/v1/chat/completions` and `/v1/models` endpoints, making it easy to point my coding tools or OpenAI clients to it.
- **Gemini Translation**: Translates request and response structures (including SSE streams) to Google Gemini API.
- **OpenAI Pass-Through**: Proxies requests to other OpenAI-compatible upstreams (e.g., AgentRouter, LiteLLM) when I want to use other models.
- **Custom Headers**: Can send custom headers (like `User-Agent`) to upstreams if needed (disabled by default).
- **Priority & Failover**: Orders providers by priority. If a high-priority provider fails (e.g. rate limit 429 or auth error), it automatically falls over to the next provider in the list.
- **Budget Control**: Tracks daily and monthly spend in USD. Blocks requests with a `429` error once budgets are hit to prevent runaway coding agent bills.
- **SQLite Request Logs**: Logs requests in a local SQLite database, automatically pruning entries older than 7 days (configurable) to save space.
- **TUI Dashboard**: A terminal-based monitor (`switchit-tui`) that displays real-time spend gauges, token usage, and recent request history.
- **Lightweight**: Built in Rust and runs on a single-threaded Tokio event loop to keep memory usage under 15MB at idle.
- **Hot-Reload**: Polls the config file for modification changes every 5 seconds and reloads config dynamically without restarting the server.

---

## Folder Structure

```
switchit/
├── Cargo.toml                    # Workspace configuration
├── config.example.toml           # Template config file
├── config.toml                   # Local config (gitignored)
├── switchit.service              # systemd unit file for Linux
└── crates/
    ├── switchit-common/          # Shared structs & types
    ├── switchit-daemon/          # Axum gateway & provider handlers
    └── switchit-tui/             # Ratatui terminal dashboard
```

---

## Routing & Failover

- **Priority Routing**: Providers are sorted by priority. The gateway always uses the highest-priority provider first to hit prompt context caching.
- **Non-retryable Errors**: If the gateway gets a rate limit (429) or authentication error (401/403), it immediately falls over to the next provider.
- **Retryable Errors**: For connection timeouts or 5xx server errors, it retries with exponential backoff before falling over.

---

## Getting Started

### 1. Build

To compile:
```bash
cargo build --workspace
```

To build a size-optimized production binary:
```bash
cargo build --release --workspace
```

### 2. Configure

Copy the template config file:
```bash
cp config.example.toml config.toml
```

Edit `config.toml` to add keys and adjust daily/monthly budgets or logs retention:
```toml
[server]
listen    = "127.0.0.1:3000"
log_level = "info"
ctl_port  = 3001

[storage]
backend = "sqlite"
path = "switchit.db"
retention_days = 7

[limits]
daily_budget = 1.00
monthly_budget = 20.00
usage_file = "usage.json"
```

### 3. Run the Daemon

```bash
export GEMINI_API_KEY="AIzaSy..."
./target/debug/switchit-daemon --config config.toml
```

### 4. Run the TUI Dashboard

To monitor stats, token usage, and logs in real-time:
```bash
./target/debug/switchit-tui --config config.toml
```

---

## API Examples

### Liveness Check
```bash
curl http://127.0.0.1:3000/health
# Response: "ok"
```

### List Models
```bash
curl http://127.0.0.1:3000/v1/models -H "Authorization: Bearer sk-local-key"
```

### Chat Completion
```bash
curl http://127.0.0.1:3000/v1/chat/completions \
  -H "Authorization: Bearer sk-local-key" \
  -H "Content-Type: application/json" \
  -d '{
    "model": "deepseek-v4-flash",
    "messages": [{"role": "user", "content": "1+1="}]
  }'
```

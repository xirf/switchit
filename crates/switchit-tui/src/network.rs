use std::net::SocketAddr;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use switchit_common::ctl::{CtlMessage, CtlResponse, Stats};
use switchit_common::types::{RequestLogEntry, UsageStats};

pub async fn query_daemon(
    addr: SocketAddr,
    stream_opt: &mut Option<TcpStream>,
) -> Result<(Stats, UsageStats, Vec<RequestLogEntry>), Box<dyn std::error::Error>> {
    if stream_opt.is_none() {
        let stream = tokio::time::timeout(Duration::from_secs(2), TcpStream::connect(addr)).await??;
        *stream_opt = Some(stream);
    }

    let stream = stream_opt.as_mut().unwrap();

    // 1. Get stats
    let stats = send_msg(stream, &CtlMessage::GetStats).await?;
    let stats = match stats {
        CtlResponse::Stats(s) => s,
        _ => return Err("Unexpected response to GetStats".into()),
    };

    // 2. Get usage
    let usage = send_msg(stream, &CtlMessage::GetUsage).await?;
    let usage = match usage {
        CtlResponse::Usage(u) => u,
        _ => return Err("Unexpected response to GetUsage".into()),
    };

    // 3. Get logs
    let logs = send_msg(stream, &CtlMessage::GetLogs).await?;
    let logs = match logs {
        CtlResponse::Logs { entries } => entries,
        _ => return Err("Unexpected response to GetLogs".into()),
    };

    Ok((stats, usage, logs))
}

pub async fn send_msg(stream: &mut TcpStream, msg: &CtlMessage) -> Result<CtlResponse, Box<dyn std::error::Error>> {
    let mut payload = serde_json::to_string(msg)?;
    payload.push('\n');

    stream.write_all(payload.as_bytes()).await?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).await?;

    let resp: CtlResponse = serde_json::from_str(&line)?;
    Ok(resp)
}

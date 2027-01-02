use std::path::PathBuf;

use anyhow::{Context, Result};
use tokio_util::sync::CancellationToken;

const USAGE: &str = "usage: mcpserve [--config <path/to/config.toml>] [--ui]";

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let mut path = mcpserve::config::default_path();
    let mut ui = std::env::var("MCPSERVE_UI").is_ok_and(|v| v == "1" || v == "true");
    while let Some(a) = args.next() {
        match a.as_str() {
            "--config" | "-c" => path = PathBuf::from(args.next().context(USAGE)?),
            "--ui" => ui = true,
            _ => {
                println!("{USAGE}");
                return Ok(());
            }
        }
    }
    // With --ui, keep the log in memory (and mcpserve.log, and stderr) for the Logs page.
    let logs = mcpserve::logs::Logs::default();
    if ui {
        logs.init(&path.with_file_name("mcpserve.log"), true);
    } else {
        tracing_subscriber::fmt()
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| "info".into()),
            )
            .with_writer(std::io::stderr)
            .init();
    }
    tracing::info!("config: {}", path.display());
    #[cfg(windows)]
    mcpserve::tailscale::launch_if_needed();
    let hub = mcpserve::Hub::start(path).await?;
    let config = hub.config().await;
    let addr = config.bind_addr()?;
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("binding {addr}"))?;
    let pages = ui.then(|| {
        // The [server] admin_token when set; otherwise a random one for this run.
        // Never the MCP token: holding it must not grant config editing.
        let token = config
            .server
            .admin_token
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
        tracing::info!("settings: http://{addr}/?t={token}");
        mcpserve::settings::router(hub.clone(), logs, token)
    });
    let ct = CancellationToken::new();
    tokio::spawn({
        let ct = ct.clone();
        async move {
            let _ = tokio::signal::ctrl_c().await;
            ct.cancel();
        }
    });
    mcpserve::serve_with(hub.clone(), listener, ct, pages).await?;
    hub.shutdown().await;
    Ok(())
}

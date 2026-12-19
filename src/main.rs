use std::path::PathBuf;

use anyhow::{Context, Result};
use tokio_util::sync::CancellationToken;

const USAGE: &str = "usage: mcpserve [--config <path/to/config.toml>]";

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    let mut args = std::env::args().skip(1);
    let mut path = mcpserve::config::default_path();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--config" | "-c" => path = PathBuf::from(args.next().context(USAGE)?),
            _ => {
                println!("{USAGE}");
                return Ok(());
            }
        }
    }
    tracing::info!("config: {}", path.display());
    #[cfg(windows)]
    mcpserve::tailscale::launch_if_needed();
    let hub = mcpserve::Hub::start(path).await?;
    let addr = hub.config().await.bind_addr()?;
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("binding {addr}"))?;
    let ct = CancellationToken::new();
    tokio::spawn({
        let ct = ct.clone();
        async move {
            let _ = tokio::signal::ctrl_c().await;
            ct.cancel();
        }
    });
    mcpserve::serve(hub.clone(), listener, ct).await?;
    hub.shutdown().await;
    Ok(())
}

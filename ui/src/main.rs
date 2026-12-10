// No console window on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bubble;
mod settings;
mod tray;

use tauri::Manager;
use tokio_util::sync::CancellationToken;

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let path = std::env::args()
        .skip_while(|a| a != "--config")
        .nth(1)
        .map(Into::into)
        .unwrap_or_else(mcpserve::config::default_path);
    // A broken config.toml is fatal here too: there's nothing to show without it.
    let hub = mcpserve::Hub::open(path).expect("loading config.toml");
    let ct = CancellationToken::new();

    tauri::Builder::default()
        .manage(hub.clone())
        .manage(ct.clone())
        .manage(bubble::Expanded::default())
        .invoke_handler(tauri::generate_handler![
            bubble::list_mcps,
            bubble::set_enabled,
            bubble::set_expanded
        ])
        .on_window_event(bubble::on_window_event)
        .setup(move |app| {
            bubble::restore(&app.get_webview_window("bubble").expect("bubble window"))?;
            let settings_url = tauri::async_runtime::block_on(settings::start(hub.clone()))?;
            tray::build(app, settings_url)?;
            tauri::async_runtime::spawn(async move {
                if let Err(e) = hub.reload().await {
                    tracing::error!("config: {e:#}");
                }
                let serve = async {
                    let addr = hub.config().await.bind_addr()?;
                    let listener = tokio::net::TcpListener::bind(addr).await?;
                    mcpserve::serve(hub.clone(), listener, ct).await
                };
                if let Err(e) = serve.await {
                    tracing::error!("MCP endpoint: {e:#}");
                }
            });
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("running mcpserve-ui");
}

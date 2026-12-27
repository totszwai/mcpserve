// No console window on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bubble;
use mcpserve::logs;
use mcpserve::settings;
mod tray;

use tauri::Manager;
use tokio_util::sync::CancellationToken;

fn main() {
    let path = std::env::args()
        .skip_while(|a| a != "--config")
        .nth(1)
        .map(Into::into)
        .unwrap_or_else(mcpserve::config::default_path);
    // Capture logs (memory + mcpserve.log next to config.toml) before anything else logs.
    let logs = logs::Logs::default();
    logs.init(&path.with_file_name("mcpserve.log"), false);
    // A broken config.toml is fatal here too: there's nothing to show without it.
    #[cfg(windows)]
    mcpserve::tailscale::launch_if_needed();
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
            let settings_url =
                tauri::async_runtime::block_on(settings::start(hub.clone(), logs.clone()))?;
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

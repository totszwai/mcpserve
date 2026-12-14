//! Tray icon: Settings, Logs, Toggle bubble, Quit.
use tauri::{
    App, Manager, WebviewUrl, WebviewWindowBuilder,
    menu::{Menu, MenuItem},
    tray::TrayIconBuilder,
};
use tokio_util::sync::CancellationToken;

pub fn build(app: &App, settings_url: String) -> tauri::Result<()> {
    let menu = Menu::with_items(
        app,
        &[
            &MenuItem::with_id(app, "settings", "Settings", true, None::<&str>)?,
            &MenuItem::with_id(app, "logs", "Logs", true, None::<&str>)?,
            &MenuItem::with_id(app, "bubble", "Toggle bubble", true, None::<&str>)?,
            &MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?,
        ],
    )?;
    TrayIconBuilder::new()
        .icon(app.default_window_icon().expect("icon").clone())
        .tooltip("mcpserve")
        .menu(&menu)
        .on_menu_event(move |app, event| match event.id.as_ref() {
            "settings" => {
                if let Err(e) = open::that(&settings_url) {
                    tracing::error!("opening browser: {e}");
                }
            }
            "logs" => {
                // The settings server also serves the live log page, behind the same token.
                let url = settings_url.replacen("/?", "/logs.html?", 1);
                if let Some(w) = app.get_webview_window("logs") {
                    let _ = w.show().and_then(|_| w.set_focus());
                } else if let Err(e) = url.parse().map_err(|e| format!("{e}")).and_then(|u| {
                    WebviewWindowBuilder::new(app, "logs", WebviewUrl::External(u))
                        .title("mcpserve logs")
                        .inner_size(900.0, 600.0)
                        .build()
                        .map_err(|e| e.to_string())
                }) {
                    tracing::error!("opening logs window: {e}");
                }
            }
            "bubble" => {
                if let Some(w) = app.get_webview_window("bubble") {
                    let _ = if w.is_visible().unwrap_or(false) {
                        w.hide()
                    } else {
                        w.show()
                    };
                }
            }
            "quit" => {
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    app.state::<CancellationToken>().cancel();
                    app.state::<mcpserve::Hub>().shutdown().await;
                    app.exit(0);
                });
            }
            _ => {}
        })
        .build(app)?;
    Ok(())
}

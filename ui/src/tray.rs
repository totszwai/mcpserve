//! Tray icon: Settings, Show/Hide bubble, Quit.
use tauri::{
    App, Manager,
    menu::{Menu, MenuItem},
    tray::TrayIconBuilder,
};
use tokio_util::sync::CancellationToken;

pub fn build(app: &App, settings_url: String) -> tauri::Result<()> {
    let menu = Menu::with_items(
        app,
        &[
            &MenuItem::with_id(app, "settings", "Settings", true, None::<&str>)?,
            &MenuItem::with_id(app, "bubble", "Show/Hide bubble", true, None::<&str>)?,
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

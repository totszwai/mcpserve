//! The desktop bubble: list/toggle MCPs, grow on hover, remember where it was dragged.
use std::{path::PathBuf, sync::Mutex};

use mcpserve::{Hub, McpInfo};
use tauri::{
    LogicalSize, Manager, PhysicalPosition, PhysicalSize, State, WebviewWindow, Window, WindowEvent,
};

/// How far expanding moved the window to keep the panel on screen (zero while collapsed).
/// The collapsed spot is always the current position minus this shift, so dragging while expanded is kept.
#[derive(Default)]
pub struct Expanded(Mutex<PhysicalPosition<i32>>);

#[tauri::command]
pub async fn list_mcps(hub: State<'_, Hub>) -> Result<Vec<McpInfo>, String> {
    Ok(hub.list().await)
}

#[tauri::command]
pub async fn set_enabled(hub: State<'_, Hub>, name: String, enabled: bool) -> Result<(), String> {
    hub.set_enabled(&name, enabled)
        .await
        .map_err(|e| format!("{e:#}"))
}

/// Resize to the panel's CSS size; when expanded, shift it to stay on screen and undo that shift on collapse.
#[tauri::command]
pub fn set_expanded(
    window: WebviewWindow,
    state: State<Expanded>,
    expanded: bool,
    width: f64,
    height: f64,
) -> Result<(), String> {
    let run = || -> tauri::Result<()> {
        let mut shift = state.0.lock().unwrap();
        window.set_size(LogicalSize::new(width, height))?;
        let current = window.outer_position()?;
        let home = PhysicalPosition::new(current.x - shift.x, current.y - shift.y);
        let scale = window.scale_factor()?;
        let size = PhysicalSize::new((width * scale) as u32, (height * scale) as u32);
        let target = if expanded {
            clamp(&window, home, size)?
        } else {
            home
        };
        *shift = PhysicalPosition::new(target.x - home.x, target.y - home.y);
        if target != current {
            window.set_position(target)?;
        }
        Ok(())
    };
    run().map_err(|e| e.to_string())
}

fn position_file(window: &impl Manager<tauri::Wry>) -> PathBuf {
    window
        .state::<Hub>()
        .config_path()
        .with_file_name("bubble.json")
}

pub fn on_window_event(window: &Window, event: &WindowEvent) {
    if let WindowEvent::Moved(pos) = event
        && window.label() == "bubble"
    {
        // set_expanded holds the lock while it moves the window; its own moves keep the collapsed spot.
        let state = window.state::<Expanded>();
        let Ok(shift) = state.0.try_lock() else {
            return;
        };
        let home = (pos.x - shift.x, pos.y - shift.y);
        let _ = std::fs::write(position_file(window), serde_json::to_string(&home).unwrap());
    }
}

/// Put the bubble back where it was (kept on a connected monitor) and show it.
pub fn restore(window: &WebviewWindow) -> tauri::Result<()> {
    let saved: Option<(i32, i32)> = std::fs::read_to_string(position_file(window))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());
    let pos = match saved {
        Some((x, y)) => PhysicalPosition::new(x, y),
        None => match window.primary_monitor()? {
            Some(m) => PhysicalPosition::new(
                m.work_area().position.x + m.work_area().size.width as i32 - 120,
                m.work_area().position.y + 120,
            ),
            None => PhysicalPosition::new(100, 100),
        },
    };
    window.set_position(clamp(window, pos, window.outer_size()?)?)?;
    window.show()
}

/// Move "pos" so a window of "size" sits fully inside the work area of the monitor it's on (or the primary one).
fn clamp(
    window: &WebviewWindow,
    pos: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
) -> tauri::Result<PhysicalPosition<i32>> {
    let monitors = window.available_monitors()?;
    let on = monitors.iter().find(|m| {
        let a = m.work_area();
        (a.position.x..a.position.x + a.size.width as i32).contains(&pos.x)
            && (a.position.y..a.position.y + a.size.height as i32).contains(&pos.y)
    });
    let Some(m) = on
        .cloned()
        .or(window.primary_monitor()?)
        .or(monitors.into_iter().next())
    else {
        return Ok(pos);
    };
    let a = m.work_area();
    let fit =
        |p: i32, start: i32, len: u32, win: u32| p.min(start + len as i32 - win as i32).max(start);
    Ok(PhysicalPosition::new(
        fit(pos.x, a.position.x, a.size.width, size.width),
        fit(pos.y, a.position.y, a.size.height, size.height),
    ))
}

//! Native display coordinates never come from dashboard HTML or the webview.
use tauri::{Monitor, PhysicalPosition, PhysicalSize, WebviewWindow};

pub(super) fn list(source: &WebviewWindow) -> Result<String, &'static str> {
    let monitors = source
        .available_monitors()
        .map_err(|_| "Could not list displays")?;
    let names: Vec<_> = monitors
        .iter()
        .enumerate()
        .map(|(index, m)| {
            let size = m.size();
            format!("Display {} · {} × {}", index + 1, size.width, size.height)
        })
        .collect();
    Ok(serde_json::json!(names).to_string())
}

pub(super) fn target(source: &WebviewWindow, index: usize) -> Result<Monitor, &'static str> {
    source
        .available_monitors()
        .ok()
        .and_then(|monitors| monitors.into_iter().nth(index))
        .ok_or("Display disconnected")
}

pub(super) fn place(window: &WebviewWindow, target: Monitor) -> Result<(), &'static str> {
    let area = target.work_area();
    let size = window
        .outer_size()
        .map_err(|_| "Could not read window size")?;
    let width = size.width.min(area.size.width);
    let height = size.height.min(area.size.height);
    if width != size.width || height != size.height {
        window
            .set_size(PhysicalSize::new(width, height))
            .map_err(|_| "Could not fit dashboard to display")?;
    }
    let x = area.position.x + ((area.size.width - width) / 2) as i32;
    let y = area.position.y + ((area.size.height - height) / 2) as i32;
    window
        .set_position(PhysicalPosition::new(x, y))
        .map_err(|_| "Could not move dashboard to display")
}

//! Sway can place its floating xdg_toplevels without changing their surface role.
//! Commands address only the mapped Gent panel in this process.
use serde_json::Value;
use std::{
    ffi::{CStr, c_char},
    io::{Read, Write},
    os::unix::net::UnixStream,
    time::Duration,
};

const MAGIC: &[u8; 6] = b"i3-ipc";
const APP_ID: &str = "gent-dashboard-panel";

fn request(kind: u32, body: &[u8]) -> Option<Value> {
    let mut socket = UnixStream::connect(std::env::var_os("SWAYSOCK")?).ok()?;
    let timeout = Some(Duration::from_millis(150));
    socket.set_read_timeout(timeout).ok()?;
    socket.set_write_timeout(timeout).ok()?;
    socket.write_all(MAGIC).ok()?;
    socket.write_all(&(body.len() as u32).to_ne_bytes()).ok()?;
    socket.write_all(&kind.to_ne_bytes()).ok()?;
    socket.write_all(body).ok()?;
    let mut header = [0; 14];
    socket.read_exact(&mut header).ok()?;
    let length = u32::from_ne_bytes(header[6..10].try_into().ok()?) as usize;
    if &header[..6] != MAGIC || header[10..] != kind.to_ne_bytes() || length > 4 * 1024 * 1024 {
        return None;
    }
    let mut payload = vec![0; length];
    socket.read_exact(&mut payload).ok()?;
    serde_json::from_slice(&payload).ok()
}

fn panel(node: &Value) -> Option<&Value> {
    if node["pid"].as_u64() == Some(std::process::id().into())
        && node["app_id"].as_str() == Some(APP_ID)
        && node["type"].as_str() == Some("floating_con")
        && node["fullscreen_mode"].as_i64() == Some(0)
    {
        return Some(node);
    }
    ["nodes", "floating_nodes"]
        .iter()
        .find_map(|key| node[*key].as_array()?.iter().find_map(panel))
}

#[repr(C)]
struct Rect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

fn rect(node: &Value) -> Option<Rect> {
    let field = |name: &str| i32::try_from(node["rect"][name].as_i64()?).ok();
    let result = Rect {
        x: field("x")?,
        y: field("y")?,
        width: field("width")?,
        height: field("height")?,
    };
    (result.width > 0 && result.height > 0).then_some(result)
}

#[unsafe(no_mangle)]
extern "C" fn gent_sway_panel(bounds: &mut Rect) -> u64 {
    let Some(tree) = request(4, &[]) else {
        return 0;
    };
    let Some(node) = panel(&tree) else { return 0 };
    let Some(frame) = rect(node) else { return 0 };
    *bounds = frame;
    node["id"].as_u64().unwrap_or_default()
}

#[unsafe(no_mangle)]
unsafe extern "C" fn gent_sway_workarea(display: *const c_char, area: &mut Rect) -> bool {
    // GTK passes its live, NUL-terminated monitor key.
    let key = unsafe { CStr::from_ptr(display) }
        .to_str()
        .ok()
        .and_then(|s| s.strip_prefix("wayland:"));
    let Some(output) = key else { return false };
    let Some(Value::Array(workspaces)) = request(1, &[]) else {
        return false;
    };
    let Some(workspace) = workspaces
        .iter()
        .find(|w| w["visible"] == true && w["output"] == output)
    else {
        return false;
    };
    let Some(bounds) = rect(workspace) else {
        return false;
    };
    *area = bounds;
    true
}

#[unsafe(no_mangle)]
extern "C" fn gent_sway_place(id: u64, x: i32, y: i32) -> bool {
    let command = format!(
        "[con_id={id} pid={} app_id=\"^{APP_ID}$\"] move absolute position {x} px {y} px",
        std::process::id()
    );
    let Some(Value::Array(reply)) = request(0, command.as_bytes()) else {
        return false;
    };
    matches!(reply.as_slice(), [result] if result["success"] == true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_the_presenters_floating_panel_can_be_repositioned() {
        let own = json!({"type":"floating_con","app_id":APP_ID,"pid":std::process::id(),
                         "fullscreen_mode":0,"id":37});
        for (field, value) in [
            ("pid", json!(u64::from(std::process::id()) + 1)),
            ("app_id", json!("other")),
            ("type", json!("con")),
            ("fullscreen_mode", json!(1)),
        ] {
            let mut other = own.clone();
            other[field] = value;
            assert!(panel(&other).is_none());
            let tree = json!({"nodes":[other, {"floating_nodes":[own]}]});
            assert_eq!(panel(&tree), Some(&own));
        }
    }
}

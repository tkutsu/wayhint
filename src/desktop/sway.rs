//! Sway over its IPC socket (`$SWAYSOCK`, i3's protocol): which windows a
//! monitor shows and how they stack, where the monitors are, and its
//! workspace events.
//!
//! A message, either way, is `i3-ipc`, the payload's length and its type
//! (each a native-endian `u32`), then the payload, JSON. A request gets one
//! reply; a subscribed socket gets events, whose type has the high bit set.
//!
//! Sway's tree says which windows show (`visible`: on a shown workspace,
//! the shown tab, not under a fullscreen window) and where (`rect`, borders
//! included, plus `window_rect`, the content inside it). It lists no layer
//! surfaces, so a bar gets no tags and covers none, and it doesn't report
//! the cursor (`cursor_probe` finds it).

use std::{
    collections::{BTreeSet, HashMap},
    io::{ErrorKind, Read, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    time::Duration,
};

use anyhow::{Context as _, Result, bail, ensure};
use serde::{Deserialize, de::DeserializeOwned};

use crate::{
    desktop::{
        compositor::{Kind, Monitor, Shown, Window},
        surfaces::Stack,
    },
    geometry::{Point, Rect},
};

/// External calls are bounded: a hung compositor must not hang wayhint.
const TIMEOUT: Duration = Duration::from_secs(1);

const MAGIC: &[u8; 6] = b"i3-ipc";
/// The magic, the length and the type.
const HEADER: usize = 14;

const RUN_COMMAND: u32 = 0;
const SUBSCRIBE: u32 = 2;
const GET_OUTPUTS: u32 = 3;
const GET_TREE: u32 = 4;
/// An event's type: the high bit, then the event's number (0, workspace).
const WORKSPACE_EVENT: u32 = 0x8000_0000;

/// Sway's own output, holding the scratchpad's hidden windows.
const SCRATCHPAD: &str = "__i3";

#[derive(Debug, Clone, Copy, Default, Deserialize)]
struct WireRect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

#[derive(Deserialize)]
struct WireOutput {
    /// Missing on a disabled output.
    #[serde(default)]
    id: i64,
    name: String,
    active: bool,
    #[serde(default)]
    focused: bool,
    /// Logical pixels, turned and scaled already.
    rect: WireRect,
    #[serde(default = "one")]
    scale: f64,
}

fn one() -> f64 {
    1.0
}

impl From<WireOutput> for Monitor {
    fn from(o: WireOutput) -> Self {
        Self {
            id: o.id,
            name: o.name,
            rect: Rect::new(o.rect.x, o.rect.y, o.rect.width, o.rect.height),
            scale: o.scale,
            focused: o.focused,
        }
    }
}

/// A node of `get_tree`: the root, an output, a workspace, a container or
/// a window (a view: it has a pid).
#[derive(Deserialize)]
struct Node {
    id: i64,
    #[serde(default)]
    name: Option<String>,
    rect: WireRect,
    /// A view's content, inside `rect`, relative to it.
    #[serde(default)]
    window_rect: WireRect,
    #[serde(default)]
    focused: bool,
    #[serde(default)]
    pid: Option<u32>,
    #[serde(default)]
    app_id: Option<String>,
    #[serde(default)]
    window_properties: Option<WindowProperties>,
    /// A view's: on a shown workspace, the shown tab of its group, and not
    /// under a fullscreen window.
    #[serde(default)]
    visible: bool,
    /// 0 none, 1 its workspace, 2 every output.
    #[serde(default)]
    fullscreen_mode: u8,
    /// `xdg_shell` or `xwayland`.
    #[serde(default)]
    shell: Option<String>,
    #[serde(default)]
    nodes: Vec<Node>,
    #[serde(default)]
    floating_nodes: Vec<Node>,
}

#[derive(Deserialize)]
struct WindowProperties {
    #[serde(default)]
    class: Option<String>,
}

impl Node {
    fn is_view(&self) -> bool {
        self.pid.is_some()
    }

    /// Every view under this node, itself included: tiled ones before
    /// floating ones, each in Sway's order, which for floating windows is
    /// bottom to top.
    fn views(&self) -> Vec<&Node> {
        let mut views = Vec::new();
        self.collect(&mut views);
        views
    }

    fn collect<'a>(&'a self, views: &mut Vec<&'a Node>) {
        if self.is_view() {
            views.push(self);
        }
        for node in self.nodes.iter().chain(&self.floating_nodes) {
            node.collect(views);
        }
    }

    fn window(&self, monitor: i64) -> Window {
        let (r, w) = (self.rect, self.window_rect);
        let class = self
            .app_id
            .clone()
            .or_else(|| self.window_properties.as_ref()?.class.clone());
        Window {
            address: self.id.to_string(),
            pid: self.pid.unwrap_or_default(),
            class: class.unwrap_or_default(),
            title: self.name.clone().unwrap_or_default(),
            rect: Rect::new(r.x + w.x, r.y + w.y, w.width, w.height),
            monitor,
            focused: self.focused,
            kind: Kind::Client,
            frames: Vec::new(),
        }
    }
}

/// Every view in `root`, with the id of the output it's on.
fn all_views(root: &Node) -> impl Iterator<Item = (i64, &Node)> {
    root.nodes
        .iter()
        .flat_map(|output| output.views().into_iter().map(|v| (output.id, v)))
}

fn socket_path() -> Result<PathBuf> {
    std::env::var_os("SWAYSOCK")
        .map(PathBuf::from)
        .context("SWAYSOCK is unset: run wayhint from inside a Sway session")
}

fn connect() -> Result<UnixStream> {
    let path = socket_path()?;
    UnixStream::connect(&path).map_err(|e| match e.kind() {
        ErrorKind::NotFound | ErrorKind::ConnectionRefused => anyhow::anyhow!(
            "no Sway at {} ({e}): SWAYSOCK names one that has quit; run wayhint from a \
             terminal or keybind started since Sway last started",
            path.display()
        ),
        _ => anyhow::Error::new(e).context(format!("Sway socket {}", path.display())),
    })
}

/// One message: header, then payload.
fn message(kind: u32, payload: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(HEADER + payload.len());
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(
        &u32::try_from(payload.len())
            .unwrap_or(u32::MAX)
            .to_ne_bytes(),
    );
    bytes.extend_from_slice(&kind.to_ne_bytes());
    bytes.extend_from_slice(payload.as_bytes());
    bytes
}

/// The header's payload length and type, if `bytes` starts with one.
fn header(bytes: &[u8]) -> Result<Option<(usize, u32)>> {
    if bytes.len() < HEADER {
        return Ok(None);
    }
    ensure!(&bytes[..6] == MAGIC, "Sway sent a message without i3-ipc");
    let word =
        |at: usize| u32::from_ne_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    Ok(Some((word(6) as usize, word(10))))
}

/// Sends one request and parses its reply.
fn request<T: DeserializeOwned>(kind: u32, payload: &str) -> Result<T> {
    let mut socket = connect()?;
    socket.set_read_timeout(Some(TIMEOUT))?;
    socket.set_write_timeout(Some(TIMEOUT))?;
    socket.write_all(&message(kind, payload))?;
    let mut head = [0; HEADER];
    socket
        .read_exact(&mut head)
        .with_context(|| format!("Sway request {kind}"))?;
    let (len, _) = header(&head)?.context("short header")?;
    let mut reply = vec![0; len];
    socket.read_exact(&mut reply)?;
    serde_json::from_slice(&reply).with_context(|| {
        format!(
            "Sway request {kind}: unexpected reply {:?}",
            String::from_utf8_lossy(&reply)
        )
    })
}

fn tree() -> Result<Node> {
    request(GET_TREE, "")
}

fn outputs() -> Result<Vec<WireOutput>> {
    let all: Vec<WireOutput> = request(GET_OUTPUTS, "")?;
    Ok(all.into_iter().filter(|o| o.active).collect())
}

pub fn monitors() -> Result<Vec<Monitor>> {
    Ok(outputs()?.into_iter().map(Monitor::from).collect())
}

/// Every client, on any workspace, the scratchpad's included.
pub fn clients() -> Result<Vec<Window>> {
    let root = tree()?;
    Ok(all_views(&root).map(|(on, v)| v.window(on)).collect())
}

pub fn focused_window() -> Result<Option<Window>> {
    let root = tree()?;
    let focused = all_views(&root).find(|(_, v)| v.focused);
    Ok(focused.map(|(on, v)| v.window(on)))
}

pub fn window_by_address(address: &str) -> Result<Option<Window>> {
    let root = tree()?;
    let found = all_views(&root).find(|(_, v)| v.id.to_string() == address);
    Ok(found.map(|(on, v)| v.window(on)))
}

/// Focus a window by its container id, without pointer input.
pub fn focus_window(address: &str) -> Result<()> {
    ensure!(
        !address.is_empty() && address.bytes().all(|b| b.is_ascii_digit()),
        "invalid window address"
    );
    let replies: Vec<serde_json::Value> =
        request(RUN_COMMAND, &format!("[con_id={address}] focus"))?;
    let ok = replies
        .iter()
        .all(|r| r.get("success").and_then(serde_json::Value::as_bool) == Some(true));
    if !ok {
        bail!("Sway couldn't focus window {address}: {replies:?}");
    }
    Ok(())
}

pub fn shown(monitor: i64) -> Result<Shown> {
    shown_of(&outputs()?, monitor, &tree()?)
}

/// [`shown`] without the socket: the monitor's shown windows, tiled ones
/// (which never overlap), then floating ones bottom to top, then a
/// fullscreen one over all of them.
fn shown_of(outputs: &[WireOutput], monitor: i64, root: &Node) -> Result<Shown> {
    let screen = outputs
        .iter()
        .find(|o| o.id == monitor)
        .with_context(|| format!("monitor {monitor} is gone"))?
        .rect;
    let corners = outputs
        .iter()
        .map(|o| (o.id, Point::new(o.rect.x, o.rect.y)))
        .collect::<HashMap<_, _>>();
    let views: Vec<(i64, &Node)> = all_views(root).collect();
    let client_pids: BTreeSet<u32> = views.iter().filter_map(|(_, v)| v.pid).collect();
    let xwayland = views
        .iter()
        .filter(|(_, v)| v.shell.as_deref() == Some("xwayland"))
        .map(|(_, v)| v.id.to_string())
        .collect();
    let mut shown: Vec<&Node> = root
        .nodes
        .iter()
        .filter(|o| o.id == monitor && o.name.as_deref() != Some(SCRATCHPAD))
        .flat_map(Node::views)
        .filter(|v| v.visible)
        .collect();
    // Stable: the order inside each group stays.
    shown.sort_by_key(|v| v.fullscreen_mode != 0);
    let windows: Vec<Window> = shown.into_iter().map(|v| v.window(monitor)).collect();
    Ok(Shown {
        stack: Stack {
            popup_floor: windows.len(),
            windows,
            unplaced: Vec::new(),
        },
        screen: Rect::new(screen.x, screen.y, screen.width, screen.height),
        layers: Vec::new(),
        corners,
        client_pids,
        xwayland,
    })
}

/// A socket subscribed to Sway's workspace events. Non-blocking, for an
/// event loop to wait on. Sway's answer to the subscription comes first,
/// and [`heard`] skips it like any reply.
pub fn events() -> Result<UnixStream> {
    let mut socket = connect()?;
    socket.set_write_timeout(Some(TIMEOUT))?;
    socket.write_all(&message(SUBSCRIBE, r#"["workspace"]"#))?;
    socket.set_nonblocking(true)?;
    Ok(socket)
}

#[derive(Deserialize)]
struct WireWorkspaceEvent {
    change: String,
    current: Option<WireWorkspace>,
}

#[derive(Deserialize)]
struct WireWorkspace {
    #[serde(default)]
    output: Option<String>,
}

/// Takes the whole messages in `pending`: whether any is a workspace
/// gaining focus on the output named `monitor`, which is how Sway says a
/// monitor now shows another one.
pub fn heard(pending: &mut Vec<u8>, monitor: &str) -> bool {
    let mut changed = false;
    loop {
        let (len, kind) = match header(pending) {
            Ok(Some(head)) => head,
            Ok(None) => break,
            // Out of step: nothing after this can be read.
            Err(_) => {
                pending.clear();
                break;
            }
        };
        if pending.len() < HEADER + len {
            break;
        }
        let message: Vec<u8> = pending.drain(..HEADER + len).collect();
        if kind != WORKSPACE_EVENT {
            continue;
        }
        let Ok(event) = serde_json::from_slice::<WireWorkspaceEvent>(&message[HEADER..]) else {
            continue;
        };
        let output = event.current.and_then(|w| w.output);
        changed |= event.change == "focus" && output.as_deref() == Some(monitor);
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One output, `WL-1` (id 3), showing workspace 1, with the scratchpad
    /// beside it, as `swaymsg -t get_tree` prints it, trimmed.
    const TREE: &str = r#"{"id": 1, "type": "root", "name": "root",
      "rect": {"x": 0, "y": 0, "width": 1280, "height": 720},
      "nodes": [
        {"id": 2147483647, "type": "output", "name": "__i3",
         "rect": {"x": 0, "y": 0, "width": 1280, "height": 720},
         "nodes": [{"id": 2147483646, "type": "workspace", "name": "__i3_scratch",
           "rect": {"x": 0, "y": 0, "width": 1280, "height": 720}, "nodes": [],
           "floating_nodes": [{"id": 9, "type": "floating_con", "name": "stash", "pid": 90,
             "app_id": "stash", "visible": false, "shell": "xdg_shell",
             "rect": {"x": 0, "y": 0, "width": 100, "height": 100},
             "window_rect": {"x": 0, "y": 0, "width": 100, "height": 100},
             "nodes": [], "floating_nodes": []}]}]},
        {"id": 3, "type": "output", "name": "WL-1",
         "rect": {"x": 0, "y": 0, "width": 1280, "height": 720},
         "nodes": [
          {"id": 4, "type": "workspace", "name": "1",
           "rect": {"x": 0, "y": 0, "width": 1280, "height": 720},
           "nodes": [
             {"id": 5, "type": "con", "name": "left", "pid": 50, "app_id": "foot",
              "visible": true, "focused": false, "shell": "xdg_shell", "fullscreen_mode": 0,
              "rect": {"x": 0, "y": 24, "width": 640, "height": 696},
              "window_rect": {"x": 2, "y": 0, "width": 636, "height": 694},
              "nodes": [], "floating_nodes": []},
             {"id": 6, "type": "con", "name": null, "layout": "tabbed",
              "rect": {"x": 640, "y": 0, "width": 640, "height": 720},
              "nodes": [
                {"id": 7, "type": "con", "name": "shown tab", "pid": 70, "app_id": "gedit",
                 "visible": true, "focused": true, "shell": "xdg_shell",
                 "rect": {"x": 640, "y": 48, "width": 640, "height": 672},
                 "window_rect": {"x": 0, "y": 0, "width": 640, "height": 672},
                 "nodes": [], "floating_nodes": []},
                {"id": 8, "type": "con", "name": "hidden tab", "pid": 80,
                 "window_properties": {"class": "XTerm"}, "visible": false,
                 "shell": "xwayland",
                 "rect": {"x": 640, "y": 48, "width": 640, "height": 672},
                 "window_rect": {"x": 0, "y": 0, "width": 640, "height": 672},
                 "nodes": [], "floating_nodes": []}],
              "floating_nodes": []}],
           "floating_nodes": [
             {"id": 10, "type": "floating_con", "name": "low", "pid": 100, "app_id": "a",
              "visible": true, "shell": "xdg_shell",
              "rect": {"x": 100, "y": 100, "width": 300, "height": 200},
              "window_rect": {"x": 0, "y": 0, "width": 300, "height": 200},
              "nodes": [], "floating_nodes": []},
             {"id": 11, "type": "floating_con", "name": "high", "pid": 110, "app_id": "b",
              "visible": true, "shell": "xdg_shell",
              "rect": {"x": 150, "y": 150, "width": 300, "height": 200},
              "window_rect": {"x": 0, "y": 0, "width": 300, "height": 200},
              "nodes": [], "floating_nodes": []}]},
          {"id": 12, "type": "workspace", "name": "2",
           "rect": {"x": 0, "y": 0, "width": 1280, "height": 720},
           "nodes": [{"id": 13, "type": "con", "name": "elsewhere", "pid": 130,
             "app_id": "c", "visible": false, "shell": "xdg_shell",
             "rect": {"x": 0, "y": 0, "width": 1280, "height": 720},
             "window_rect": {"x": 0, "y": 0, "width": 1280, "height": 720},
             "nodes": [], "floating_nodes": []}],
           "floating_nodes": []}]}]}"#;

    const OUTPUTS: &str = r#"[
      {"id": 3, "type": "output", "name": "WL-1", "active": true, "focused": true,
       "scale": 2.0, "rect": {"x": 0, "y": 0, "width": 1280, "height": 720}},
      {"name": "HDMI-A-1", "active": false,
       "rect": {"x": 0, "y": 0, "width": 0, "height": 0}}]"#;

    fn addresses(windows: &[Window]) -> Vec<&str> {
        windows.iter().map(|w| w.address.as_str()).collect()
    }

    fn active_outputs() -> Vec<WireOutput> {
        let all: Vec<WireOutput> = serde_json::from_str(OUTPUTS).unwrap();
        all.into_iter().filter(|o| o.active).collect()
    }

    #[test]
    fn an_active_output_is_a_monitor() {
        let monitors: Vec<Monitor> = active_outputs().into_iter().map(Monitor::from).collect();
        assert_eq!(monitors.len(), 1, "the disabled one is left out");
        assert_eq!(monitors[0].id, 3);
        assert_eq!(
            monitors[0].rect,
            Rect::new(0, 0, 1280, 720),
            "already logical"
        );
        assert!(monitors[0].focused);
    }

    #[test]
    fn shown_windows_tiled_then_floating_bottom_to_top() {
        let root: Node = serde_json::from_str(TREE).unwrap();
        let shown = shown_of(&active_outputs(), 3, &root).unwrap();
        assert_eq!(
            addresses(&shown.stack.windows),
            ["5", "7", "10", "11"],
            "no hidden tab, other workspace or scratchpad"
        );
        assert_eq!(shown.stack.popup_floor, 4);
        assert_eq!(shown.layers, []);
        assert!(
            shown.client_pids.contains(&90),
            "the scratchpad's app has a client"
        );
        assert!(shown.xwayland.contains("8"));
    }

    #[test]
    fn a_window_is_its_content_without_borders() {
        let root: Node = serde_json::from_str(TREE).unwrap();
        let windows: Vec<Window> = all_views(&root).map(|(on, v)| v.window(on)).collect();
        let left = windows.iter().find(|w| w.address == "5").unwrap();
        assert_eq!(left.rect, Rect::new(2, 24, 636, 694));
        assert_eq!(left.monitor, 3);
        let xterm = windows.iter().find(|w| w.address == "8").unwrap();
        assert_eq!(xterm.class, "XTerm", "an X11 window's class");
        assert!(windows.iter().find(|w| w.address == "7").unwrap().focused);
    }

    #[test]
    fn a_fullscreen_window_is_on_top() {
        let mut root: Node = serde_json::from_str(TREE).unwrap();
        let workspace = &mut root.nodes[1].nodes[0];
        workspace.nodes[0].fullscreen_mode = 1;
        let shown = shown_of(&active_outputs(), 3, &root).unwrap();
        assert_eq!(addresses(&shown.stack.windows), ["7", "10", "11", "5"]);
    }

    #[test]
    #[ignore = "requires a live Sway; moves its pointer (mds/spike-sway)"]
    fn the_probe_finds_where_sway_put_the_pointer() -> Result<()> {
        let monitor = monitors()?
            .into_iter()
            .find(|m| m.focused)
            .context("no monitor")?;
        for (dx, dy) in [(37, 41), (300, 200)] {
            let at = Point::new(monitor.rect.x + dx, monitor.rect.y + dy);
            let replies: Vec<serde_json::Value> = request(
                RUN_COMMAND,
                &format!("seat seat0 cursor set {} {}", at.x, at.y),
            )?;
            assert_eq!(replies[0]["success"], true, "{replies:?}");
            assert_eq!(crate::desktop::cursor_probe::locate()?, at);
        }
        Ok(())
    }

    #[test]
    fn workspace_focus_on_this_output_counts_across_split_reads() {
        let event = |change: &str, output: &str| {
            message(
                WORKSPACE_EVENT,
                &format!(r#"{{"change":"{change}","current":{{"output":"{output}"}}}}"#),
            )
        };
        let mut stream = message(SUBSCRIBE, r#"{"success":true}"#);
        stream.extend(event("init", "WL-1"));
        stream.extend(event("focus", "WL-1"));
        let (first, rest) = stream.split_at(stream.len() - 5);
        let mut pending = first.to_vec();
        assert!(
            !heard(&mut pending, "WL-1"),
            "the focus event isn't whole yet"
        );
        pending.extend_from_slice(rest);
        assert!(heard(&mut pending, "WL-1"));
        assert_eq!(pending, [] as [u8; 0]);
        let mut other = event("focus", "HDMI-A-1");
        assert!(!heard(&mut other, "WL-1"), "another monitor's");
    }
}

//! The compositor: which one wayhint runs on, and what every one of them
//! answers. Wayland has no protocol that tells a client where other windows
//! are or how they stack, so each compositor is asked over its own IPC
//! socket: Hyprland's (`hyprland`) or Sway's (`sway`). The rest of the
//! program calls the functions here and never learns which one answered.
//!
//! What only one of them has degrades on the other: Sway lists no layer
//! surfaces, reports no cursor (`cursor_probe` finds it), shows no
//! notifications of its own and has nothing to restore when keys hide the
//! cursor.

use std::{
    collections::{BTreeSet, HashMap},
    os::unix::net::UnixStream,
    sync::OnceLock,
};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use super::{cursor_probe, hyprland, surfaces::Stack, sway, tree::ObjectId};
use crate::geometry::{Point, Rect};

/// A surface that can get tags, in global logical pixels: a toplevel
/// window, a layer surface (a bar, a launcher), a layer's popup or an
/// app's open menu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    /// The compositor's handle, stable while the surface lives: Hyprland's
    /// address (`0x55...`), Sway's container id (`17`). A popup has none,
    /// so it gets one made from its frame (see `surfaces::popup`).
    pub address: String,
    pub pid: u32,
    /// The app's class; a layer's namespace (`quickshell:bar`).
    pub class: String,
    /// Empty for layers and popups: they have none.
    pub title: String,
    pub rect: Rect,
    /// Id of the monitor it's on, as in [`Monitor::id`].
    pub monitor: i64,
    /// Whether it has focus. The scan trusts the app's "active" frame only
    /// for the focused window (see `atspi::pick_frame`).
    pub focused: bool,
    /// `#[serde(default)]`: snapshots saved before layers came in are all
    /// of clients.
    #[serde(default)]
    pub kind: Kind,
    /// For a layer or popup: the frames in the accessibility tree that may
    /// be its own (see `surfaces::place`). Empty for a client, whose frame
    /// is found by title, and for a layer no frame could be matched to: it
    /// covers its box, but gets no tags.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub frames: Vec<ObjectId>,
}

/// What a [`Window`] is. The compositor knows the first two; popups and
/// menus are known only from the accessibility bus.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// A toplevel window.
    #[default]
    Client,
    /// A layer surface, at one of layer shell's levels: 0 background,
    /// 1 bottom, 2 top, 3 overlay.
    Layer { level: u8 },
    /// A popup of a layer surface: a bar's menu, a settings dropdown.
    Popup,
    /// An app's open menu, a popup of its window, right above that window
    /// (see `surfaces::add_menus`).
    Menu,
}

/// A monitor's place in the global layout, in logical pixels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Monitor {
    pub id: i64,
    /// The output name (`HDMI-A-1`), which is also the `wl_output` name.
    pub name: String,
    pub rect: Rect,
    pub scale: f64,
    /// Whether it has the keyboard focus: a run starts on this one.
    pub focused: bool,
}

/// What a monitor shows as far as the compositor knows: everything but
/// popups.
pub struct Shown {
    /// The monitor's clients and mapped layers, bottom to top, with no
    /// frames matched to the layers yet.
    pub stack: Stack,
    /// The monitor's box.
    pub screen: Rect,
    /// Every mapped layer on every monitor, bottom to top within each, for
    /// telling a layer's frame from a popup's.
    pub layers: Vec<Window>,
    /// Every monitor's top-left corner, by id: where Qt reports a layer.
    pub corners: HashMap<i64, Point>,
    /// Every process with a client, on any workspace.
    pub client_pids: BTreeSet<u32>,
    /// The clients run through Xwayland, by address. An X11 app's menu is
    /// a client of its own, and boxes it in global coordinates.
    pub xwayland: BTreeSet<String>,
}

/// The compositors wayhint knows how to ask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compositor {
    Hyprland,
    Sway,
}

impl Compositor {
    /// The one this session runs, from the variable each sets for its
    /// clients. Read once: it can't change under a running wayhint.
    pub fn get() -> Result<Self> {
        static FOUND: OnceLock<Option<Compositor>> = OnceLock::new();
        let found = FOUND.get_or_init(|| {
            let set = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
            if set("HYPRLAND_INSTANCE_SIGNATURE") {
                Some(Self::Hyprland)
            } else if set("SWAYSOCK") {
                Some(Self::Sway)
            } else {
                None
            }
        });
        match found {
            Some(compositor) => Ok(*compositor),
            None => bail!(
                "neither HYPRLAND_INSTANCE_SIGNATURE nor SWAYSOCK is set: wayhint runs on \
                 Hyprland or Sway, so run it from inside one of their sessions"
            ),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Hyprland => "Hyprland",
            Self::Sway => "Sway",
        }
    }
}

/// What `monitor` shows, bottom to top: the order the compositor's own hit
/// test reads it in, so the last surface holding a point is the one a
/// click there reaches. Wayhint's own layer (its tags) is left out.
pub fn shown(monitor: i64) -> Result<Shown> {
    match Compositor::get()? {
        Compositor::Hyprland => hyprland::shown(monitor),
        Compositor::Sway => sway::shown(monitor),
    }
}

pub fn monitors() -> Result<Vec<Monitor>> {
    match Compositor::get()? {
        Compositor::Hyprland => hyprland::monitors(),
        Compositor::Sway => sway::monitors(),
    }
}

/// Every client, on any workspace.
pub fn clients() -> Result<Vec<Window>> {
    match Compositor::get()? {
        Compositor::Hyprland => hyprland::clients(),
        Compositor::Sway => sway::clients(),
    }
}

/// The focused window, or `None` when nothing has focus (an empty
/// workspace).
pub fn focused_window() -> Result<Option<Window>> {
    match Compositor::get()? {
        Compositor::Hyprland => hyprland::focused_window(),
        Compositor::Sway => sway::focused_window(),
    }
}

/// Any mapped window by its address (`dump --address`, for scanning a
/// window without focusing it).
pub fn window_by_address(address: &str) -> Result<Option<Window>> {
    match Compositor::get()? {
        Compositor::Hyprland => hyprland::window_by_address(address),
        Compositor::Sway => sway::window_by_address(address),
    }
}

/// Focus a client by its compositor handle without sending pointer input.
pub fn focus_window(address: &str) -> Result<()> {
    match Compositor::get()? {
        Compositor::Hyprland => hyprland::focus_window(address),
        Compositor::Sway => sway::focus_window(address),
    }
}

/// Where the pointer is, in global logical pixels.
pub fn cursor() -> Result<Point> {
    match Compositor::get()? {
        Compositor::Hyprland => hyprland::cursor(),
        Compositor::Sway => cursor_probe::locate(),
    }
}

/// Shows `message` in the compositor's own notification for `ms`: the
/// fallback when no notification server answers. Sway has none.
pub fn notify(message: &str, ms: i32) -> Result<()> {
    match Compositor::get()? {
        Compositor::Hyprland => hyprland::notify(message, ms),
        Compositor::Sway => bail!("Sway shows no notifications of its own"),
    }
}

/// Keeps the cursor showing while wayhint owns the keyboard, where the
/// compositor hides it on a key press (Hyprland's
/// `cursor:hide_on_key_press`). Dropping it puts the setting back.
pub struct CursorVisibility {
    /// Held for its `Drop`.
    _guard: Option<hyprland::CursorVisibility>,
}

impl CursorVisibility {
    pub fn new() -> Result<Self> {
        let guard = match Compositor::get()? {
            Compositor::Hyprland => Some(hyprland::CursorVisibility::new()?),
            Compositor::Sway => None,
        };
        Ok(Self { _guard: guard })
    }
}

/// The compositor's events, as a socket for an event loop to wait on, and
/// what reads them: [`Workspaces::heard`] says when `monitor` may show
/// another workspace.
pub fn events(monitor: &str) -> Result<(UnixStream, Workspaces)> {
    let compositor = Compositor::get()?;
    let socket = match compositor {
        Compositor::Hyprland => hyprland::events()?,
        Compositor::Sway => sway::events()?,
    };
    let workspaces = Workspaces {
        compositor,
        monitor: monitor.to_owned(),
        pending: Vec::new(),
    };
    Ok((socket, workspaces))
}

/// Reads a compositor's event stream for one monitor's workspace changes.
pub struct Workspaces {
    compositor: Compositor,
    monitor: String,
    /// A read can end mid-message: the rest comes with the next one.
    pending: Vec<u8>,
}

impl Workspaces {
    /// Takes `bytes` read from the socket: whether any whole event in them
    /// means the monitor may now show another workspace.
    pub fn heard(&mut self, bytes: &[u8]) -> bool {
        self.pending.extend_from_slice(bytes);
        match self.compositor {
            Compositor::Hyprland => hyprland::heard(&mut self.pending, &self.monitor),
            Compositor::Sway => sway::heard(&mut self.pending, &self.monitor),
        }
    }
}

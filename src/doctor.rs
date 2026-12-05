//! `wayhint doctor`: checks the setup a run needs and says what's missing.
//!
//! Each check prints one line: `ok`, `warn` (a part of wayhint won't
//! work) or `fail` (no run will). Nothing here takes the keyboard or draws:
//! it asks Hyprland, the Wayland registry, the accessibility bus,
//! fontconfig and the mice, and stops there. It also judges each open
//! app's accessibility setup (see `setup`); `--fix` applies a setting.

use std::path::Path;

use anyhow::{Result, bail};
use serde::Serialize;
use smithay_client_toolkit::reexports::client::globals::registry_queue_init;

use crate::{
    config::{self, Config},
    desktop::{self, Desktop, Monitor},
    overlay,
    pointer::Quiet,
    setup::{self, State},
};

/// How a check went.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Mark {
    Ok,
    Warn,
    Fail,
}

/// The config's checks, under the name the settings window shows them by,
/// with a button that opens the file.
const SETTINGS_FILE: &str = "settings file";

/// One line of the report.
#[derive(Serialize)]
struct Check {
    mark: Mark,
    what: String,
    detail: String,
}

impl Check {
    fn new(mark: Mark, what: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            mark,
            what: what.into(),
            detail: detail.into(),
        }
    }
}

/// The protocol pixel tags take window pictures through.
const PICTURES: &str = "hyprland_toplevel_export_manager_v1";

/// What each Wayland protocol is for, and whether a run can do without it.
const PROTOCOLS: [(&str, Mark, &str); 7] = [
    (
        "zwlr_layer_shell_v1",
        Mark::Fail,
        "the overlay the tags are on",
    ),
    ("xdg_wm_base", Mark::Fail, "the popup the tags are drawn on"),
    (
        "zwlr_virtual_pointer_manager_v1",
        Mark::Fail,
        "clicking, scrolling and moving the pointer",
    ),
    (
        "zwp_input_method_manager_v2",
        Mark::Warn,
        "reading keys without taking focus; without it an open menu closes when the tags show",
    ),
    (
        "zwp_virtual_keyboard_manager_v1",
        Mark::Warn,
        "Ctrl and Alt clicks, and keys let go during a grab reaching the app",
    ),
    (
        PICTURES,
        Mark::Warn,
        "pixel tags in windows with no accessibility tree",
    ),
    (
        "wp_viewporter",
        Mark::Warn,
        "sharp tags on a monitor with a fractional scale",
    ),
];

/// Runs every check on `config` (the file loaded, or why it didn't),
/// prints the report, as JSON for the settings window if `json`, and
/// fails if a run can't work.
pub fn run(config: Result<Config>, explicit: Option<&Path>, json: bool) -> Result<()> {
    let mut checks = Vec::new();
    let config = match config {
        Ok(config) => {
            let path = explicit
                .map(Path::to_path_buf)
                .or_else(config::default_path);
            let detail = match path {
                Some(path) if path.exists() => format!("{} reads fine", path.display()),
                _ => "no file: the defaults".into(),
            };
            checks.push(Check::new(Mark::Ok, SETTINGS_FILE, detail));
            for skipped in &config.skipped {
                checks.push(Check::new(Mark::Warn, SETTINGS_FILE, skipped));
            }
            Some(config)
        }
        Err(e) => {
            // "config <path>: line 21: ..." loses its path: the window
            // shows the file's path already, and the line is what helps.
            let mut chain = e.chain().map(ToString::to_string).peekable();
            chain.next_if(|outer| outer.starts_with("config "));
            let detail = chain.collect::<Vec<_>>().join(": ");
            checks.push(Check::new(Mark::Fail, SETTINGS_FILE, detail));
            None
        }
    };
    let monitors = compositor(&mut checks);
    let pixels = wayland(&mut checks, &monitors);
    let bus = match Desktop::connect().and_then(|desktop| desktop.bus_apps()) {
        Ok(bus) => {
            let detail = format!("{} apps on it", bus.pids.len());
            checks.push(Check::new(Mark::Ok, "accessibility bus", detail));
            Some(bus)
        }
        Err(e) => {
            checks.push(Check::new(
                Mark::Fail,
                "accessibility bus",
                format!("{e:#}"),
            ));
            None
        }
    };
    if let Some(config) = &config {
        fonts(&mut checks, config);
    }
    checks.push(mice());
    let settings = setup::settings();
    let windows = desktop::clients().unwrap_or_default();
    let apps = setup::apps(&windows, bus.as_ref(), &settings, pixels);

    let failed = checks.iter().filter(|c| c.mark == Mark::Fail).count();
    if json {
        let report = Report {
            compositor: desktop::Compositor::get()
                .ok()
                .map(desktop::Compositor::name),
            pixels,
            checks: &checks,
            settings: &settings,
            apps: &apps,
        };
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    for s in &settings {
        let file = s.file.as_ref().map(|f| format!(" ({})", f.display()));
        let (mark, detail) = if s.done {
            (Mark::Ok, format!("{}{}", s.need, file.unwrap_or_default()))
        } else {
            (
                Mark::Warn,
                format!("needs {}; fix: wayhint doctor --fix {}", s.need, s.id),
            )
        };
        checks.push(Check::new(mark, s.title, detail));
    }
    for app in &apps {
        let mark = match app.state {
            State::Reads | State::Pixels => Mark::Ok,
            State::Reopen | State::Fix => Mark::Warn,
        };
        let fix = app
            .fix
            .map(|id| format!("; fix: wayhint doctor --fix {id}"));
        let what = format!("{} ({})", app.class, app.toolkit);
        checks.push(Check::new(
            mark,
            what,
            format!("{}{}", app.detail, fix.unwrap_or_default()),
        ));
    }

    for check in &checks {
        let mark = match check.mark {
            Mark::Ok => "ok  ",
            Mark::Warn => "warn",
            Mark::Fail => "fail",
        };
        println!("{mark}  {}: {}", check.what, check.detail);
    }
    if failed > 0 {
        bail!("{failed} of {} checks failed", checks.len());
    }
    Ok(())
}

/// The compositor's socket, and the monitors it reports.
fn compositor(checks: &mut Vec<Check>) -> Vec<Monitor> {
    let name = desktop::Compositor::get().map_or("compositor", desktop::Compositor::name);
    match desktop::monitors() {
        Ok(monitors) => {
            let list: Vec<String> = monitors
                .iter()
                .map(|m| {
                    let focused = if m.focused { ", focused" } else { "" };
                    format!("{} at scale {}{focused}", m.name, m.scale)
                })
                .collect();
            checks.push(Check::new(Mark::Ok, name, list.join("; ")));
            monitors
        }
        Err(e) => {
            checks.push(Check::new(Mark::Fail, name, format!("{e:#}")));
            Vec::new()
        }
    }
}

/// The Wayland protocols a run binds. A viewporter only matters on a
/// monitor with a fractional scale. True if windows can be pictured, which
/// pixel tags need.
fn wayland(checks: &mut Vec<Check>, monitors: &[Monitor]) -> bool {
    let globals = desktop::wayland().and_then(|conn| Ok(registry_queue_init::<Quiet>(&conn)?.0));
    let globals = match globals {
        Ok(globals) => globals.contents().clone_list(),
        Err(e) => {
            checks.push(Check::new(Mark::Fail, "Wayland", format!("{e:#}")));
            return false;
        }
    };
    let fractional = monitors.iter().any(|m| m.scale.fract() != 0.0);
    for (interface, missing, what) in PROTOCOLS {
        let found = globals.iter().any(|g| g.interface == interface);
        let mark = match (found, interface) {
            (true, _) => Mark::Ok,
            (false, "wp_viewporter") if !fractional => Mark::Ok,
            (false, _) => missing,
        };
        let detail = if found {
            what.to_owned()
        } else {
            format!("missing: no {what}")
        };
        checks.push(Check::new(mark, interface, detail));
    }
    globals.iter().any(|g| g.interface == PICTURES)
}

/// The font the tags and input box are drawn in.
fn fonts(checks: &mut Vec<Check>, config: &Config) {
    let (what, pattern) = ("[hints] font", &config.style.font);
    checks.push(match overlay::load_font(pattern, config.style.size) {
        Ok(_) => Check::new(Mark::Ok, what, format!("{pattern:?} found")),
        Err(e) => Check::new(Mark::Fail, what, format!("{e:#}")),
    });
}

/// Whether the mice's buttons can be read, for a click by hand to close
/// a run.
fn mice() -> Check {
    let what = "mouse buttons";
    match overlay::open_mice() {
        Ok(mice) if mice.is_empty() => Check::new(
            Mark::Warn,
            what,
            "no mouse found: a click by hand won't close wayhint",
        ),
        Ok(mice) => Check::new(Mark::Ok, what, format!("{} mice read", mice.len())),
        Err(e) => Check::new(
            Mark::Warn,
            what,
            format!("{e:#}, or a click by hand won't close wayhint"),
        ),
    }
}

/// The report `--json` prints.
#[derive(Serialize)]
struct Report<'a> {
    /// "Hyprland" or "Sway", for the window's wording.
    compositor: Option<&'static str>,
    /// Whether pixel tags can work here.
    pixels: bool,
    checks: &'a [Check],
    settings: &'a [setup::Setting],
    apps: &'a [setup::App],
}

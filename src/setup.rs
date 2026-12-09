//! Accessibility setup: what each toolkit needs before its apps share
//! their controls, whether this desktop has it, and the fix.
//!
//! Apps join the accessibility bus on their own terms. Qt waits for a
//! variable, Chromium and Electron for a variable and a flag (Chromium 158
//! ignores the flag alone), and kitty never joins: wayhint reads it through
//! its remote control instead. GTK apps join by default. A setting changes
//! nothing for an app already open, so each open app gets its own verdict.

use std::{
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context as _, Result, bail};
use serde::Serialize;

use crate::{
    config,
    desktop::{BusApps, Compositor, Window},
};

/// Where a setting lives.
#[derive(Debug, Clone, Copy)]
enum Place {
    /// A variable in the compositor's environment: Hyprland's config, or
    /// `~/.config/environment.d` for Sway, which has no command for one.
    Env(&'static str),
    /// `--force-renderer-accessibility` in a flags file under `~/.config`,
    /// which Arch's launchers read.
    Flag(&'static str),
    /// `listen_on` and `allow_remote_control` in kitty.conf.
    Kitty,
}

/// One setting a family of apps needs.
struct Need {
    id: &'static str,
    title: &'static str,
    place: Place,
    /// A program whose presence means the setting matters here.
    program: Option<&'static str>,
}

const NEEDS: [Need; 5] = [
    Need {
        id: "qt",
        title: "Qt apps",
        place: Place::Env("QT_LINUX_ACCESSIBILITY_ALWAYS_ON"),
        program: None,
    },
    Need {
        id: "chromium-env",
        title: "Chromium and Electron apps",
        place: Place::Env("ACCESSIBILITY_ENABLED"),
        program: None,
    },
    Need {
        id: "chromium-flag",
        title: "Chromium",
        place: Place::Flag("chromium-flags.conf"),
        program: Some("chromium"),
    },
    Need {
        id: "electron-flag",
        title: "Electron apps",
        place: Place::Flag("electron-flags.conf"),
        program: Some("electron"),
    },
    Need {
        id: "kitty",
        title: "kitty",
        place: Place::Kitty,
        program: Some("kitty"),
    },
];

const FLAG: &str = "--force-renderer-accessibility";
/// Where a variable for Sway goes: systemd reads it at login.
const ENV_D: &str = "environment.d/wayhint.conf";
const ENV_HEADING: &str = "For wayhint: apps share their controls";
const LISTEN_ON: &str = "listen_on unix:${XDG_RUNTIME_DIR}/kitty-{kitty_pid}.sock";

/// A setting as this desktop has it.
#[derive(Debug, Serialize)]
pub struct Setting {
    pub id: &'static str,
    pub title: &'static str,
    /// What it takes, in a line.
    pub need: String,
    /// The file that holds it, or would.
    pub file: Option<PathBuf>,
    pub done: bool,
}

/// The settings that matter on this desktop.
pub fn settings() -> Vec<Setting> {
    NEEDS
        .iter()
        .filter(|n| n.program.is_none_or(installed))
        .map(|n| {
            let (file, done) = match n.place {
                Place::Env(name) => match env_set(name) {
                    Some(EnvFrom::File(file)) => (Some(file), true),
                    Some(EnvFrom::Sway) => (None, true),
                    None => (env_file().ok(), false),
                },
                Place::Flag(name) => {
                    let file = config_file(name);
                    let done = file.as_deref().is_some_and(|f| has_flag(&read(f)));
                    (file, done)
                }
                Place::Kitty => {
                    let file = config_file("kitty/kitty.conf");
                    let done = file
                        .as_deref()
                        .is_some_and(|f| kitty_missing(&read(f)).is_empty());
                    (file, done)
                }
            };
            Setting {
                id: n.id,
                title: n.title,
                need: need(n.place),
                file,
                done,
            }
        })
        .collect()
}

fn need(place: Place) -> String {
    match place {
        Place::Env(name) => format!("{name}=1 in {}'s environment", compositor()),
        Place::Flag(file) => format!("{FLAG} in ~/.config/{file}"),
        Place::Kitty => "remote control in kitty.conf, which find mode reads kitty through".into(),
    }
}

/// Applies setting `id` and says what changed.
pub fn fix(id: &str) -> Result<String> {
    let Some(n) = NEEDS.iter().find(|n| n.id == id) else {
        let ids: Vec<_> = NEEDS.iter().map(|n| n.id).collect();
        bail!("no setting {id:?}: try one of {}", ids.join(", "));
    };
    let (file, added) = match n.place {
        Place::Env(name) => {
            match env_set(name) {
                Some(EnvFrom::File(f)) => {
                    return Ok(format!("{} already sets {name}", f.display()));
                }
                Some(EnvFrom::Sway) => return Ok(format!("Sway already has {name}")),
                None => {}
            }
            let file = env_file()?;
            let text = read(&file);
            let line = if is_lua(&file) {
                format!("hl.env(\"{name}\", \"1\")")
            } else if sway() {
                format!("{name}=1")
            } else {
                format!("env = {name},1")
            };
            let comment = if is_lua(&file) { "--" } else { "#" };
            let heading = format!("{comment} {ENV_HEADING}");
            let block = if text.contains(&heading) {
                line
            } else if text.is_empty() {
                format!("{heading}\n{line}")
            } else {
                format!("\n{heading}\n{line}")
            };
            (file, block)
        }
        Place::Flag(name) => {
            let file = config_file(name).context("no config directory")?;
            if has_flag(&read(&file)) {
                return Ok(format!("{} already has {FLAG}", file.display()));
            }
            (file, FLAG.to_owned())
        }
        Place::Kitty => {
            let file = config_file("kitty/kitty.conf").context("no config directory")?;
            let missing = kitty_missing(&read(&file));
            if missing.is_empty() {
                return Ok(format!("{} already has remote control", file.display()));
            }
            let lines = missing.join("\n");
            (
                file,
                format!("\n# For wayhint: find mode reads kitty through this\n{lines}"),
            )
        }
    };
    append(&file, &added)?;
    let mut said = format!("Added to {}:\n{}", file.display(), added.trim_start());
    said.push_str(match n.place {
        Place::Env(_) if sway() => {
            "\nLog out and back in to apply it: Sway gets it at login when a display manager \
             or uwsm starts it. If you start Sway from a shell, set it there before `sway` instead."
        }
        Place::Env(_) => {
            "\nApps opened after Hyprland reloads its config get it. \
                          Apps started from a launcher that was already running need a re-login."
        }
        Place::Flag(_) => "\nRestart the app to apply it.",
        Place::Kitty => "\nRestart kitty to apply it.",
    });
    if let Some(source) = chezmoi_source(&file) {
        let (file, source) = (file.display(), source.display());
        let _ = write!(
            said,
            "\n{file} comes from chezmoi ({source}): run `chezmoi add {file}` to keep it."
        );
    }
    Ok(said)
}

/// How well wayhint reads an open app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// Its controls and text come through.
    Reads,
    /// The setting is there; the app started before it.
    Reopen,
    /// A setting is missing: `fix` names it.
    Fix,
    /// It doesn't share its controls: wayhint reads its pixels, or tags
    /// nothing in it where the compositor can't picture windows.
    Pixels,
}

/// One open app, by process.
#[derive(Debug, Serialize)]
pub struct App {
    pub pid: u32,
    /// Its first window's class.
    pub class: String,
    pub toolkit: &'static str,
    pub state: State,
    pub detail: String,
    /// The setting that would make it readable.
    pub fix: Option<&'static str>,
    /// It looks like a game, which `[exclude] games` gives no hints;
    /// an emulator's menus keep theirs, so it isn't one.
    pub game: bool,
}

/// The verdict on each process with a window. The process that asked
/// (the settings window, when it runs doctor) is left out. `pixels`: the
/// compositor lets wayhint picture windows, so unreadable apps get pixel tags.
pub fn apps(
    windows: &[Window],
    bus: Option<&BusApps>,
    settings: &[Setting],
    pixels: bool,
) -> Vec<App> {
    let mut seen = vec![std::os::unix::process::parent_id()];
    windows
        .iter()
        .filter(|w| {
            let new = !seen.contains(&w.pid);
            seen.push(w.pid);
            new
        })
        .map(|w| judge(w, bus, settings, pixels))
        .collect()
}

fn judge(window: &Window, bus: Option<&BusApps>, settings: &[Setting], pixels: bool) -> App {
    let pid = window.pid;
    let toolkit = toolkit(pid);
    let app = |state, detail: &str, fix| App {
        pid,
        class: window.class.clone(),
        toolkit,
        state,
        detail: detail.to_owned(),
        fix,
        game: crate::exclude::game(window) == Some(crate::exclude::Skip::Window),
    };
    let fallback = if pixels {
        "wayhint reads its pixels"
    } else {
        "it gets no hints"
    };
    let unread = |why: &str| app(State::Pixels, &format!("{why}: {fallback}"), None);
    let done = |id| settings.iter().any(|s| s.id == id && s.done);
    // A setting this app lacks: fix it, or reopen if it's already there.
    let lacks = |id: &'static str, what: &str| {
        if done(id) {
            app(
                State::Reopen,
                &format!("opened before {what}: reopen it"),
                None,
            )
        } else {
            app(State::Fix, &format!("needs {what}"), Some(id))
        }
    };

    if toolkit == "kitty" {
        return if crate::desktop::listen_on(pid).is_ok() {
            app(State::Reads, "text through kitty's remote control", None)
        } else {
            lacks("kitty", "remote control")
        };
    }
    let Some(bus) = bus else {
        return unread("the accessibility bus is down");
    };
    if bus.pids.contains(&pid) {
        return app(State::Reads, "shares its controls", None);
    }
    if bus.predates_bus(pid) {
        return app(
            State::Reopen,
            "opened before the accessibility bus restarted: reopen it",
            None,
        );
    }
    let env = environ(pid);
    let has_env = |name: &str| env.iter().any(|v| v == &format!("{name}=1"));
    match toolkit {
        "Qt" if !has_env("QT_LINUX_ACCESSIBILITY_ALWAYS_ON") => {
            lacks("qt", "QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1")
        }
        "Chromium" | "Electron" if !has_env("ACCESSIBILITY_ENABLED") => {
            lacks("chromium-env", "ACCESSIBILITY_ENABLED=1")
        }
        "Chromium" | "Electron" if !cmdline(pid).iter().any(|a| a == FLAG) => {
            let id = if toolkit == "Chromium" {
                "chromium-flag"
            } else {
                "electron-flag"
            };
            lacks(id, FLAG)
        }
        "GTK" if has_env("NO_AT_BRIDGE") => {
            unread("NO_AT_BRIDGE=1 in its environment keeps it off the bus")
        }
        "Other" => unread("doesn't share its controls"),
        _ => unread("isn't on the accessibility bus"),
    }
}

/// The toolkit behind process `pid`, from its program and libraries.
fn toolkit(pid: u32) -> &'static str {
    let comm = fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
    if comm.trim() == "kitty" {
        return "kitty";
    }
    let exe = fs::read_link(format!("/proc/{pid}/exe")).unwrap_or_default();
    let exe = exe.to_string_lossy();
    if exe.contains("electron") {
        return "Electron";
    }
    if exe.contains("chromium") || exe.contains("chrome") {
        return "Chromium";
    }
    let maps = fs::read_to_string(format!("/proc/{pid}/maps")).unwrap_or_default();
    if maps.contains("libQt6Gui") || maps.contains("libQt5Gui") {
        "Qt"
    } else if maps.contains("libgtk-4") || maps.contains("libgtk-3") {
        "GTK"
    } else {
        "Other"
    }
}

fn environ(pid: u32) -> Vec<String> {
    nul_list(&format!("/proc/{pid}/environ"))
}

fn cmdline(pid: u32) -> Vec<String> {
    nul_list(&format!("/proc/{pid}/cmdline"))
}

fn nul_list(path: &str) -> Vec<String> {
    fs::read(path)
        .unwrap_or_default()
        .split(|&b| b == 0)
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect()
}

/// Whether config `text` sets environment variable `name`: a live
/// `hl.env("NAME", ...)` in Lua, `env = NAME,...` in hyprlang, or
/// `NAME=...` in environment.d.
fn sets_env(text: &str, name: &str) -> bool {
    text.lines().map(str::trim).any(|line| {
        if line
            .strip_prefix(name)
            .is_some_and(|rest| rest.starts_with('='))
        {
            return true;
        }
        if let Some(args) = line.strip_prefix("hl.env(") {
            let args = args.trim_start();
            return args.starts_with(&format!("\"{name}\""))
                || args.starts_with(&format!("'{name}'"));
        }
        line.strip_prefix("env")
            .and_then(|rest| rest.trim_start().strip_prefix('='))
            .and_then(|rest| rest.trim_start().strip_prefix(name))
            .is_some_and(|rest| rest.trim_start().starts_with(','))
    })
}

fn has_flag(text: &str) -> bool {
    text.lines()
        .flat_map(str::split_whitespace)
        .any(|word| word == FLAG)
}

/// kitty.conf lines that remote control still needs.
fn kitty_missing(text: &str) -> Vec<&'static str> {
    // kitty takes a setting's last line.
    let set = |key: &str| {
        text.lines().rev().map(str::trim).find_map(|line| {
            let (k, v) = line.split_once(char::is_whitespace)?;
            (k == key).then(|| v.trim().to_owned())
        })
    };
    let mut missing = Vec::new();
    if set("allow_remote_control").is_none_or(|v| v == "no") {
        missing.push("allow_remote_control socket-only");
    }
    if set("listen_on").is_none_or(|v| v == "none") {
        missing.push(LISTEN_ON);
    }
    missing
}

/// Hyprland's config files: the main one and those beside it.
fn hypr_files() -> Vec<PathBuf> {
    let Some(dir) = config_file("hypr") else {
        return Vec::new();
    };
    let mut files = Vec::new();
    let mut dirs = vec![dir];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for path in entries.flatten().map(|e| e.path()) {
            if path.is_dir() {
                dirs.push(path);
            } else if is_lua(&path) || path.extension().is_some_and(|e| e == "conf") {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

/// What sets a variable for the apps the compositor starts.
enum EnvFrom {
    File(PathBuf),
    /// Sway has it from elsewhere, a shell profile say. wayhint, which Sway
    /// starts, has what Sway's apps get: Sway's own environment can't be
    /// read, since its file capability makes it undumpable.
    Sway,
}

/// What sets variable `name`, if anything does.
fn env_set(name: &str) -> Option<EnvFrom> {
    let files = if sway() { env_d_files() } else { hypr_files() };
    if let Some(found) = files.into_iter().find(|f| sets_env(&read(f), name)) {
        return Some(EnvFrom::File(found));
    }
    (sway() && std::env::var_os(name).is_some()).then_some(EnvFrom::Sway)
}

fn sway() -> bool {
    Compositor::get().is_ok_and(|c| c == Compositor::Sway)
}

fn compositor() -> &'static str {
    Compositor::get().map_or("Hyprland", Compositor::name)
}

/// The user's environment.d files, which systemd reads at login.
fn env_d_files() -> Vec<PathBuf> {
    let Some(dir) = config_file("environment.d") else {
        return Vec::new();
    };
    let mut files: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "conf"))
        .collect();
    files.sort();
    files
}

/// Where a new variable goes: beside the others, else the main config.
/// Sway's go in their own environment.d file.
fn env_file() -> Result<PathBuf> {
    if sway() {
        return config_file(ENV_D).context("no config directory");
    }
    let files = hypr_files();
    let beside = files.iter().find(|f| {
        read(f).lines().map(str::trim).any(|l| {
            l.starts_with("hl.env(")
                || l.strip_prefix("env")
                    .is_some_and(|r| r.trim_start().starts_with('='))
        })
    });
    if let Some(file) = beside {
        return Ok(file.clone());
    }
    ["hypr/hyprland.lua", "hypr/hyprland.conf"]
        .into_iter()
        .filter_map(config_file)
        .find(|f| f.exists())
        .context("no Hyprland config in ~/.config/hypr")
}

fn is_lua(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "lua")
}

fn config_file(name: &str) -> Option<PathBuf> {
    Some(config::config_home()?.join(name))
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

/// Adds `text` as its own lines at the end of `file`, making it if needed.
fn append(file: &Path, text: &str) -> Result<()> {
    let mut all = read(file);
    if !all.is_empty() && !all.ends_with('\n') {
        all.push('\n');
    }
    all.push_str(text);
    all.push('\n');
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(file, all).with_context(|| format!("writing {}", file.display()))
}

/// Whether `program` is on the PATH, or an Electron runtime is installed.
fn installed(program: &str) -> bool {
    if program == "electron" {
        return fs::read_dir("/usr/lib").is_ok_and(|entries| {
            entries
                .flatten()
                .any(|e| e.file_name().to_string_lossy().starts_with("electron"))
        });
    }
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(program).is_file()))
}

/// The chezmoi source of `file`, when chezmoi manages it.
fn chezmoi_source(file: &Path) -> Option<PathBuf> {
    let out = Command::new("chezmoi")
        .arg("source-path")
        .arg(file)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_lines_count_only_when_live() {
        let lua = "-- hl.env(\"QT_LINUX_ACCESSIBILITY_ALWAYS_ON\", \"1\")\nhl.env('ACCESSIBILITY_ENABLED', '1')";
        assert!(
            !sets_env(lua, "QT_LINUX_ACCESSIBILITY_ALWAYS_ON"),
            "a comment"
        );
        assert!(sets_env(lua, "ACCESSIBILITY_ENABLED"));
        assert!(!sets_env(lua, "ACCESSIBILITY"), "a prefix of the name");
        let conf = "# env = A,1\nenv = QT_LINUX_ACCESSIBILITY_ALWAYS_ON, 1";
        assert!(sets_env(conf, "QT_LINUX_ACCESSIBILITY_ALWAYS_ON"));
        assert!(!sets_env(conf, "A"));
        let env_d = "# A=1\nACCESSIBILITY_ENABLED=1";
        assert!(sets_env(env_d, "ACCESSIBILITY_ENABLED"));
        assert!(!sets_env(env_d, "A"), "a comment");
        assert!(!sets_env(env_d, "ACCESSIBILITY"), "a prefix of the name");
    }

    #[test]
    fn the_flag_is_a_whole_word() {
        assert!(has_flag(
            "--enable-wayland-ime\n--force-renderer-accessibility\n"
        ));
        assert!(has_flag(
            "--ozone-platform=wayland --force-renderer-accessibility"
        ));
        assert!(!has_flag("# --force-renderer-accessibility-off"));
    }

    #[test]
    fn kitty_needs_both_lines() {
        assert_eq!(kitty_missing("").len(), 2);
        assert_eq!(kitty_missing("allow_remote_control no\n").len(), 2);
        assert_eq!(
            kitty_missing("allow_remote_control yes\nlisten_on unix:/tmp/k"),
            Vec::<&str>::new()
        );
        assert_eq!(
            kitty_missing(
                "allow_remote_control no\nlisten_on none\nallow_remote_control yes\nlisten_on unix:/tmp/k"
            ),
            Vec::<&str>::new(),
            "the last line wins"
        );
        assert_eq!(
            kitty_missing("allow_remote_control socket-only\n"),
            vec![LISTEN_ON]
        );
    }

    #[test]
    fn fixing_an_unknown_setting_names_the_known_ones() {
        let error = fix("gtk").unwrap_err().to_string();
        assert!(error.contains("qt, chromium-env"), "{error}");
    }
}

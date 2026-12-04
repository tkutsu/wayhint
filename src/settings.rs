//! `wayhint settings`: brings the settings window forward, or opens it.
//! One command to bind: pressing it again focuses the
//! window that's open rather than opening a second one.

use std::{
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
};

use anyhow::{Context, Result};

use crate::desktop;

/// The window's Hyprland class: the settings binary's name.
const APP: &str = "wayhint-settings";

pub fn open() -> Result<()> {
    // Without Hyprland's answer there's no window to find: open one.
    let open = desktop::clients().unwrap_or_default();
    if let Some(window) = open.iter().find(|w| w.class == APP) {
        return desktop::focus_window(&window.address);
    }
    let program = beside().unwrap_or_else(|| PathBuf::from(APP));
    Command::new(&program)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Its own group: it outlives this process and the terminal's signals.
        .process_group(0)
        .spawn()
        .with_context(|| format!("can't start {}", program.display()))?;
    Ok(())
}

/// The settings binary installed next to this one, as `cargo install` and
/// `cargo build` both put it.
fn beside() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.join(APP)).filter(|p| p.is_file())
}

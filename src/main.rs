//! wayhint: keyboard hints for everything clickable on a Wayland desktop.
//!
//! `main` only turns the command line into a call and an error into an exit
//! code. Each module owns one job:
//!
//! | Module      | Job                                                      |
//! |-------------|----------------------------------------------------------|
//! | `action`    | the verbs: what to do at a target                        |
//! | `config`    | the settings file, validated once at start               |
//! | `keys`      | physical keys, and decoding config characters            |
//! | `style`     | how a tag looks                                          |
//! | `desktop`   | Hyprland and the accessibility tree, behind a few calls  |
//! | `snapshot`  | the scan's output: the seam every other part reads       |
//! | `selection` | labels and what typed keys mean (pure)                   |
//! | `text`      | text mode's matching: query in, ordered matches out (pure) |
//! | `overlay`   | the Wayland surface: draws tags, reads keys              |
//! | `pick`      | overlay plus selection: choose one target                |
//! | `search`    | text mode: overlay plus text, until Enter, a tag or Esc  |
//! | `pointer`   | the virtual pointer: click, and never leave a button held |
//! | `keyboard`  | your keymap, and modifiers held around a click           |
//! | `run`       | the loop: scan, pick, re-check, click, again             |
//! | `dump`      | `wayhint dump`, printing each seam as JSON               |
//! | `doctor`    | `wayhint doctor`, checking the setup a run needs         |
//! | `setup`     | what each toolkit needs to share its controls, and fixes |
//! | `settings`  | `wayhint settings`: the settings window, focused or opened |

mod action;
mod cli;
mod config;
mod desktop;
mod doctor;
mod dump;
mod exclude;
mod feed;
mod geometry;
mod keyboard;
mod keys;
mod overlay;
mod pick;
mod pixels;
mod pointer;
mod run;
mod search;
mod selection;
mod settings;
mod setup;
mod snapshot;
mod space;
mod status;
mod style;
mod text;
mod toggle;

use std::{path::Path, process::ExitCode};

use anyhow::{Context as _, Result};
use clap::Parser as _;

use crate::{
    cli::{Cli, Command},
    config::{Config, StartMode},
    geometry::Point,
    keys::Layout,
    overlay::Overlay,
    pick::Pick,
    snapshot::Snapshot,
};

fn main() -> ExitCode {
    // `parse` prints help, version and usage errors itself, exiting 0 or 2.
    let cli = Cli::parse();
    match dispatch(&cli) {
        Ok(()) => ExitCode::SUCCESS,
        // The settings window shows why itself: no notification.
        Err(error)
            if matches!(
                cli.command,
                Some(Command::Config { check: true, .. } | Command::Doctor { fix: Some(_), .. })
            ) =>
        {
            println!("{error:#}");
            ExitCode::FAILURE
        }
        Err(error) => {
            // `{:#}` prints the whole context chain on one line:
            // "config ~/.config/wayhint/config.toml: [keys] alphabet: ..."
            desktop::warn(&format!("wayhint: {error:#}"));
            ExitCode::FAILURE
        }
    }
}

/// Whether the app in front is one `[exclude]` leaves alone: then a
/// launch ends before it takes the keyboard. A focus that can't be read
/// isn't excluded: better a run than none.
fn excluded(config: &Config) -> bool {
    match desktop::focused_window() {
        Ok(Some(window)) if config.exclude.covers(&window) => {
            desktop::log(&format!(
                "wayhint: {} is excluded, so the shortcut leaves it alone",
                window.class
            ));
            true
        }
        _ => false,
    }
}

/// One arm per command. The config is a closure, loaded only by the
/// commands that need it: `dump` and `click` work even with a broken file.
/// Its keys are decoded with the keymap your keyboard really has. Keys it
/// skipped are said once, in one notification; the doctor reports them as
/// a check instead, so the settings window's Check Again stays quiet.
fn dispatch(cli: &Cli) -> Result<()> {
    let load = || {
        let layout = Layout::from_keymap(&keyboard::seat_keymap()?)?;
        Config::load(cli.config.as_deref(), &layout)
    };
    let config = || load().inspect(|config| say_skipped(&config.skipped));
    match &cli.command {
        None => {
            let settings = cli.config.clone().or_else(config::default_path);
            // The config comes first: it says the mode a launch opens in,
            // and the toggle needs that to know whether it's the off switch.
            let mut config = load()?;
            let mut start = pick::Start {
                verb: cli.verb,
                text: !cli.hints && config.start == StartMode::Find,
                anchor: None,
            };
            // A run reopens when the settings change, reading them again,
            // its input box already up. Skipped keys are said again only
            // when they change: not on every save while one stays.
            let mut reopened = false;
            let mut said = Vec::new();
            while let Some(socket) = toggle::start_or_stop(start.text)? {
                // After the toggle, so the shortcut still closes a run.
                if !reopened && excluded(&config) {
                    break;
                }
                // `--hints` is a one-off screen: one scan, one action.
                let (once, fixed) = (cli.once, cli.hints);
                let settings = settings.as_deref();
                if config.skipped != said {
                    say_skipped(&config.skipped);
                    said.clone_from(&config.skipped);
                }
                match run::run(config, once, fixed, start, socket, settings, reopened)? {
                    run::Ended::Done => break,
                    run::Ended::Reopen { text } => {
                        reopened = true;
                        config = load()?;
                        start = pick::Start {
                            verb: None,
                            text,
                            anchor: None,
                        };
                    }
                }
            }
            Ok(())
        }
        Some(Command::Config { check: true, .. }) => config().map(drop),
        Some(Command::Config { default: true, .. }) => {
            print!("{}", config::DEFAULT);
            Ok(())
        }
        Some(Command::Config { .. }) => {
            print!("{}", config()?.render());
            Ok(())
        }
        Some(Command::Dump(args)) => dump::run(args, cli.config.as_deref()),
        Some(Command::Doctor { fix: Some(id), .. }) => {
            println!("{}", setup::fix(id)?);
            Ok(())
        }
        Some(Command::Doctor { json, fix: None }) => {
            doctor::run(load(), cli.config.as_deref(), *json)
        }
        Some(Command::Settings) => settings::open(),
        Some(Command::Overlay { from }) => overlay_from(&config()?, from),
        Some(Command::Click { at, verb }) => run::click_at(*at, *verb),
    }
}

/// Says the config keys that were skipped, in one notification.
fn say_skipped(skipped: &[String]) {
    if !skipped.is_empty() {
        desktop::warn(&format!("wayhint: {}", skipped.join("\n")));
    }
}

/// Targets from a file: they never change, and opened blocks show all
/// their lines, with no windows to check them against.
struct Saved;

impl pick::Source for Saved {
    fn rescan(&mut self, _: &mut pick::Waiting<'_>) -> Result<Option<Snapshot>> {
        Ok(None)
    }

    fn keep(&self, _: &mut Snapshot) {}

    fn read_text(&mut self, _: &Snapshot) -> Vec<text::Text> {
        Vec::new()
    }

    fn locate(
        &mut self,
        _: &Snapshot,
        _: &[text::Text],
        spans: &[text::Span],
    ) -> Vec<text::Located> {
        vec![Some(Vec::new()); spans.len()]
    }

    fn shows(&self, _: &Snapshot, _: usize, _: Point) -> bool {
        true
    }

    fn scroll_target(&mut self) -> Result<Option<Point>> {
        eprintln!("wayhint: nothing to scroll in a saved snapshot");
        Ok(None)
    }
}

/// No pointer to move: the overlay alone clicks nothing, so the arrows do
/// nothing either.
impl pick::Mouse for Saved {
    fn move_by(&mut self, _: Point, _: &mut dyn FnMut() -> Result<bool>) -> Result<()> {
        Ok(())
    }

    fn move_to(&mut self, _: Point) -> Result<()> {
        Ok(())
    }

    fn wheel(&mut self, _: i32, _: u16) -> Result<()> {
        Ok(())
    }
}

/// `wayhint overlay --from snap.json`: the overlay alone, on saved targets.
/// Prints the picked target as JSON; clicks nothing.
fn overlay_from(config: &Config, path: &Path) -> Result<()> {
    let mut snapshot = Snapshot::load(path)?;
    snapshot.merge_nearby(config.merge_distance);
    let monitor = desktop::monitors()?
        .into_iter()
        .find(|m| m.id == snapshot.monitor)
        .with_context(|| {
            format!(
                "monitor {} from the snapshot isn't connected",
                snapshot.monitor
            )
        })?;
    let conn = desktop::wayland()?;
    let mut overlay = Overlay::new(
        &conn,
        &config.style,
        &config.marks,
        &config.input,
        &config.info,
        &monitor,
    )?;
    overlay.set_keys(&config.verbs);
    eprintln!(
        "wayhint: {} hints, keys through the {}; Esc leaves",
        snapshot.targets.len(),
        overlay.keyboard_mode()
    );
    match pick::pick(
        &mut overlay,
        config,
        &mut snapshot,
        pick::Start::default(),
        &mut Saved,
        &mut Saved,
    )? {
        Pick::Scroll { act } => {
            eprintln!("wayhint: {} in the focused window", act.action.name());
        }
        Pick::Target { index, act } => {
            eprintln!("wayhint: {} on", act.action.name());
            println!(
                "{}",
                serde_json::to_string_pretty(&snapshot.targets[index])?
            );
        }
        Pick::Here { act, .. } => {
            eprintln!("wayhint: {} where the pointer is", act.action.name());
        }
        Pick::Repeat => eprintln!("wayhint: repeat (nothing to repeat here)"),
        Pick::Cancel => eprintln!("wayhint: cancel (nothing is dragged here)"),
        Pick::Text(chosen) => {
            eprintln!("wayhint: {} on a text match", chosen.act.action.name());
            println!("{}", serde_json::to_string_pretty(&chosen.target)?);
        }
        // Only a run follows workspaces: tags from a file stay put.
        Pick::Leave
        | Pick::Clicked
        | Pick::Reopen
        | Pick::Rescan
        | Pick::Switch { .. }
        | Pick::Settings => {}
    }
    Ok(())
}

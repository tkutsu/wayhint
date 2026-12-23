//! The first release: one straight loop, in one thread.
//!
//! ```text
//!                  +-- refresh --+
//!                  v             |
//! windows shown -> scan -> tags -> keys -> re-check -> act -> settle --+
//!      ^                         |                                     |
//!      +---- another workspace --+                                     |
//!      +---------------------------------------------------------------+
//! Close key, Ctrl+C, --once, a click into a text field or by hand -> clean up -> exit
//! The settings file changed, then 500 ms without another change -> clean up -> run again
//! ```
//!
//! Every window the focused monitor shows gets tags, not just the focused
//! one, except where another window covers them. A menu an app opens
//! during the run counts as a window right above its own. While the tags
//! are up, the windows are scanned again every `[scan] refresh_ms`, so a page that
//! loaded or a window that opened gets tags without a key, and a target
//! found again keeps its tag. While nothing changes, the scans come further
//! apart, up to 2 s, and they reuse the round's first scan's pictures of
//! the windows and what each object is. When the monitor switches to another
//! workspace (a Super bind still reaches Hyprland while wayhint holds the
//! keys), the tags follow it at once. A window with no accessibility tree
//! gets tags from its pixels; a block of text there gets one tag, which
//! opens into tags on its lines.
//!
//! The keys pick a target and a verb (`[verb] tag`, the verb anywhere
//! before the tag's last letter), or a verb and the spot under the
//! pointer (`[verb] Enter` with nothing typed), which skips the re-check.
//! Ctrl or Alt held on the last key are held through the click; Shift
//! never is, since it types the capitals that are verbs.
//! A drag presses the left button on its start and keeps it down through
//! the next round: the app's own selection or dragged item shows it, the
//! input box says Drop. The next pick is where it drops, and Esc
//! cancels, back on the start. The arrows move the pointer itself,
//! a drag's button still down, and Enter with nothing typed acts (or
//! drops) where they took it. In text mode the
//! pointer optionally follows the current match, and Enter acts on the
//! match unless the arrows aimed the pointer elsewhere.
//! The repeat key does the last command on a target again: the target is
//! found in the new scan by its accessibility object, not by its tag or
//! where it was. A pixel target has none, so it can't be repeated.
//!
//! A run is in one of two modes at a time, opening in the one `[input]
//! start` names, find mode by default. `--hints` is a one-off hint screen:
//! one scan, one action, and the run ends. Find mode shows no tags: typing
//! searches the windows' text (`search.rs`), and `Enter` acts on the
//! current match as on a tag, after its text is read again and found
//! unchanged. Hint mode
//! tags every target, or with `[hints] skip_findable` only those find mode
//! can't reach by their text. Tab with nothing typed goes over to the other mode
//! on the same scan, and the mode stays for the rounds after. The close
//! key ends the run; a launch hears the mode the run is in (`toggle.rs`).
//!
//! Each part was built to run alone first (`dump`, `overlay --from`,
//! `click --at`), so a failure here is in the wiring, not in a part.

use std::{
    collections::HashSet,
    path::Path,
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result};
use smithay_client_toolkit::reexports::client::Connection;

use crate::{
    action::{Act, Action, Mods},
    config::Config,
    desktop::{self, Desktop, Monitor, Stack, Unread, Verdict, tree::ObjectId},
    geometry::{Point, Rect},
    keyboard::Keyboard,
    lines::{self, End, Range},
    overlay::{DragStart, Frame, Overlay},
    pick::{self, Busy, Pick, Start, Waiting, moved},
    pointer::Pointer,
    search::Chosen,
    settings,
    snapshot::{Snapshot, Target},
    text::{Located, Span, Text},
};

/// How long a scan goes on before the input box shows its spinner: a quick
/// one would only blink it. Well past the capture deadline (500 ms), or a
/// scan that waits one out would show the spinner for a few milliseconds.
const SLOW: Duration = Duration::from_secs(1);

/// Everything one run holds on to. Owning it all in one struct makes the
/// cleanup one function, whichever way the run ends.
struct Session {
    conn: Connection,
    overlay: Overlay,
    desktop: Desktop,
    pointer: Pointer,
    /// Made at the first modifier click: most runs never need one.
    keyboard: Option<Keyboard>,
    /// Every monitor's box, for where the arrows stop (`pick::moved`).
    screens: Vec<Rect>,
    /// The last command on a target, for the repeat key.
    last: Option<Command>,
    /// Where the pointer was before wayhint moved it, until the next
    /// command: where `[pointer] restore_on_action = true` puts it back.
    home: Option<Point>,
    /// The launch position, independent of per-command pointer restoration.
    return_to: Option<Point>,
    /// The button a drag keeps down, until its drop or cancel.
    held: Option<Held>,
    /// What the scans have warned about so far: each rescan finds the same
    /// unreadable window again, and once a run is enough to say so.
    warned: HashSet<String>,
    /// The settings key ended the run: the window opens once the overlay
    /// has let go of the keyboard.
    settings: bool,
}

/// A command on a target, as the repeat key does it again.
/// The target is kept as its accessibility object, which stays the same
/// across scans for as long as the control exists; its tag and position
/// may not. `None` for a target found in pixels.
#[derive(Debug, Clone)]
struct Command {
    object: Option<ObjectId>,
    act: Act,
}

/// A drag's button, down at `at`, and where the cursor goes back to once
/// it drops, if `[pointer] restore_on_action` puts it back.
#[derive(Debug, Clone, Copy)]
struct Held {
    at: Point,
    back: Option<Point>,
    /// What it went down on: a hint's target, a find match's first line.
    /// `None` at the pointer, with nothing typed.
    target: Option<Rect>,
}

impl Held {
    fn start(self) -> DragStart {
        DragStart {
            at: self.at,
            target: self.target,
        }
    }
}

/// How a run ended.
pub enum Ended {
    Done,
    /// The settings changed: run again, with them, in find mode if `text`.
    Reopen {
        text: bool,
    },
}

/// How a pick ended for the loop.
enum Done {
    /// Acted. `ends` when the run is over: a text field took the click.
    Acted { ends: bool },
    /// Didn't act: the target changed, or was gone. Scan again.
    Refused,
}

/// The run: `start` says how its picks start (`--verb` the first, the
/// mode every one); a `fixed` run (`--hints`) never scans again. A run
/// `reopened` for new settings shows its input box without the entrance.
pub fn run(
    mut config: Config,
    once: bool,
    fixed: bool,
    start: Start,
    toggle: std::os::unix::net::UnixDatagram,
    settings: Option<&Path>,
    reopened: bool,
) -> Result<Ended> {
    let return_to = if config.restore_on_exit {
        Some(desktop::cursor().context("saving the cursor position for exit")?)
    } else {
        None
    };
    if fixed {
        config.refresh = None;
    }
    let monitors = desktop::monitors()?;
    let monitor = monitors
        .iter()
        .find(|m| m.focused)
        .context("no monitor has focus")?;
    let outputs = Rect::bounding(monitors.iter().map(|m| m.rect)).context("no monitors")?;

    let conn = desktop::wayland()?;
    // The overlay comes first: it blocks SIGINT and SIGTERM for this thread
    // (they become events), and the threads started after it inherit that.
    let mut overlay = Overlay::new(
        &conn,
        &config.style,
        &config.marks,
        &config.input,
        &config.info,
        monitor,
    )?;
    if reopened {
        overlay.skip_intro();
    }
    overlay.set_keys(&config.verbs);
    overlay.listen_for_toggle(toggle, &config.verbs, start.text)?;
    overlay.start_feed();
    if let Err(e) = overlay.follow_workspaces() {
        desktop::warn(&format!(
            "wayhint: the hints won't follow workspace changes: {e:#}"
        ));
    }
    if let Some(Err(e)) = settings.map(|path| overlay.watch_config(path)) {
        desktop::log(&format!(
            "wayhint: settings changes won't reopen the run: {e:#}"
        ));
    }
    if let Err(e) = overlay.watch_buttons() {
        desktop::log(&format!(
            "wayhint: a click by hand won't end the run: {e:#}"
        ));
    }
    let mut desktop = Desktop::connect()?;
    if let Err(e) = desktop.watch_menus() {
        desktop::log(&format!("wayhint: menus won't get hints: {e:#}"));
    }
    let mut session = Session {
        overlay,
        desktop,
        pointer: Pointer::new(&conn, outputs, config.scroll)?,
        keyboard: None,
        screens: monitors.iter().map(|m| m.rect).collect(),
        last: None,
        home: None,
        return_to,
        held: None,
        warned: HashSet::new(),
        settings: false,
        conn,
    };

    let result = session.start(&config, once || fixed, fixed, start);
    let cleaned = session.clean_up();
    let ended = result.and_then(|ended| cleaned.map(|()| ended))?;
    if session.settings {
        settings::open()?;
    }
    Ok(ended)
}

impl Session {
    /// A scroll supplied on launch acts before the first scan.
    fn start(
        &mut self,
        config: &Config,
        once: bool,
        fixed: bool,
        mut start: Start,
    ) -> Result<Ended> {
        if let Some(action) = start.verb.filter(|action| action.scrolls()) {
            start.verb = None;
            self.scroll(
                config,
                Act {
                    action,
                    mods: Mods::NONE,
                },
            )?;
            self.sync_hold()?;
            if once {
                return Ok(Ended::Done);
            }
            self.overlay.grab_keyboard()?;
            self.overlay.pause(config.settle);
        }
        self.rounds(config, once, fixed, start)
    }

    /// Scroll immediately, without retaining a target for repeat.
    fn scroll(&mut self, config: &Config, act: Act) -> Result<Done> {
        self.last = None;
        self.act(
            act.action,
            act.mods,
            desktop::cursor()?,
            config.restore_on_action,
        )?;
        Ok(Done::Acted { ends: false })
    }

    /// One round per action, until something ends the run.
    #[allow(clippy::too_many_lines)] // one loop over the picks: its arms read best together
    fn rounds(
        &mut self,
        config: &Config,
        once: bool,
        fixed: bool,
        mut start: Start,
    ) -> Result<Ended> {
        loop {
            // No tags while scanning: nothing stale can be typed. The box
            // stays, so a workspace switch doesn't make it blink.
            let holding = self.held.is_some();
            self.overlay.clear_tags(holding)?;
            // A copy: the overlay is lent to the pick while blocks open.
            let monitor = &self.overlay.monitor().clone();
            let idle = Frame {
                status: self.overlay.idle(holding),
                ..Frame::default()
            };
            let mut scans = Scans::new(
                &mut self.desktop,
                &mut self.warned,
                monitor,
                config,
                &mut pick::keep_drawn(&mut self.overlay, Some(idle)),
            )?;

            // `--verb` goes to the first pick only, so later
            // rounds start with the default action again; the mode is
            // every round's. `snapshot` is what the pick ends
            // in: the last scan, or a block opened in it.
            let mut snapshot = scans.latest.clone();
            // Tab flips the mode on the same scan, and the mode stays
            // for the rounds after, as does the all key's flip.
            let picked = loop {
                start.anchor = self.held.map(Held::start);
                let picked = pick::pick(
                    &mut self.overlay,
                    config,
                    &mut snapshot,
                    &mut start,
                    &mut Hand::new(&mut self.pointer, &self.screens, &mut self.home),
                    &mut scans,
                )?;
                start.verb = None;
                match picked {
                    Pick::Switch { verb } => {
                        start.text = !start.text;
                        start.verb = verb;
                        self.overlay.set_text_run(start.text);
                    }
                    // Line mode, until it picks or goes back to the mode
                    // the run is in.
                    Pick::LineMode => {
                        let lines = &mut self.overlay;
                        if let Some(picked) =
                            lines::pick(lines, config, &snapshot, start.text, &mut scans)?
                        {
                            break picked;
                        }
                    }
                    picked => break picked,
                }
            };
            // Moved out, so `scans` lets go of the desktop for the click.
            let scanned = scans.latest;
            let done = match picked {
                Pick::Scroll { act } => self.scroll(config, act)?,
                leave @ (Pick::Leave | Pick::Settings) => {
                    self.settings = leave == Pick::Settings;
                    return self.go_home(config).map(|()| Ended::Done);
                }
                // The hand that clicked put the pointer where it wants it.
                Pick::Clicked => {
                    self.return_to = None;
                    return Ok(Ended::Done);
                }
                // The next run takes over where the pointer is now.
                Pick::Reopen => {
                    desktop::log("wayhint: the settings changed; reopening");
                    self.return_to = None;
                    return Ok(Ended::Reopen { text: start.text });
                }
                // Frozen hints belong only to the workspace first scanned.
                Pick::Rescan if fixed => return Ok(Ended::Done),
                // Nothing was done, so `--once` goes on too, and the letters
                // typed so far go with the old tags.
                // A switch is taken by the loop above, which picks again.
                Pick::Rescan | Pick::Switch { .. } | Pick::LineMode => continue,
                // Enter with nothing typed: the cursor is already there,
                // with no target to re-check, or to repeat on, nor anything
                // saying what's under it: the run goes on, and the close
                // key hands typing back if that was a field.
                Pick::Here { act } => {
                    self.last = None;
                    self.act(act.action, act.mods, desktop::cursor()?, false)?;
                    Done::Acted { ends: false }
                }
                Pick::Cancel => {
                    self.cancel()?;
                    Done::Acted { ends: false }
                }
                Pick::Target { index, act } => {
                    let target = &snapshot.targets[index];
                    let object = target.object.clone();
                    self.command(config, &snapshot, target, Command { object, act }, None)?
                }
                Pick::Text(chosen) => self.text(config, &snapshot, *chosen)?,
                Pick::Lines(range) => self.select(config, &snapshot, &range)?,
                Pick::Repeat => {
                    // `clone`: `self.command` needs all of `self`, so
                    // `self.last` can't stay borrowed through the call.
                    // The search is in the whole scan, even from inside an
                    // opened block.
                    let last = self.last.clone();
                    let found = last.as_ref().and_then(|last| {
                        let object = last.object.as_ref()?;
                        let mut targets = scanned.targets.iter();
                        targets.position(|t| t.object.as_ref() == Some(object))
                    });
                    match (last, found) {
                        (Some(last), Some(index)) => {
                            self.command(config, &scanned, &scanned.targets[index], last, None)?
                        }
                        (Some(last), None) if last.object.is_none() => {
                            desktop::log(
                                "wayhint: not repeating: the target was found in pixels, which can't be found again",
                            );
                            Done::Refused
                        }
                        (Some(_), None) => {
                            desktop::log("wayhint: not repeating: the target is gone");
                            Done::Refused
                        }
                        (None, _) => {
                            desktop::log("wayhint: nothing to repeat yet");
                            Done::Refused
                        }
                    }
                }
            };
            self.sync_hold()?;
            match done {
                // A drag's button waits for its drop, so the run goes
                // on, even with `--once` or after a field.
                _ if self.held.is_some() => {}
                // Loop around: a fresh scan, fresh tags. A refusal never let
                // go of the keyboard.
                Done::Refused if !once => continue,
                Done::Acted { ends: false } if !once => {}
                _ => return Ok(Ended::Done),
            }
            // Takes the keyboard back if `act` let go of it; a no-op with
            // the grab still held.
            self.overlay.grab_keyboard()?;
            // A fixed pause for the app to react to the click: what it
            // changes after that, the next refresh picks up.
            self.overlay.pause(config.settle);
        }
    }

    /// Does a match chosen in text mode, if its text still reads the same
    /// (in kitty, in the same cells) and its object passes a target's
    /// re-check (in kitty, its window): on it, or where the pointer is if
    /// the arrows moved it off. Not kept for the repeat key: that finds
    /// targets by their object, and a text's object is rarely one.
    fn text(&mut self, config: &Config, snapshot: &Snapshot, chosen: Chosen) -> Result<Done> {
        let Chosen {
            target,
            act,
            aimed,
            check,
        } = chosen;
        if let Some(check) = &check
            && let Err(e) = self.desktop.still_reads(snapshot, &target, check)
        {
            desktop::log(&format!("wayhint: refreshing {:?}: {e:#}", check.text));
            return Ok(Done::Refused);
        }
        let at = aimed.then(desktop::cursor).transpose()?;
        let command = Command { object: None, act };
        let done = self.command(config, snapshot, &target, command, at);
        self.last = None;
        done
    }

    /// Selects a range of lines chosen in line mode, if both its ends'
    /// text still reads the same and passes a target's re-check, as in
    /// [`Self::text`]: a drag from the first line's start to the last's
    /// end. The run ends there, so the keys go to the app, a copy most
    /// likely; the pointer goes back, as after a drag, with `[pointer]
    /// restore_on_action`.
    fn select(&mut self, config: &Config, snapshot: &Snapshot, range: &Range) -> Result<Done> {
        for End { target, check } in [&range.from, &range.to] {
            if let Err(e) = self.desktop.still_reads(snapshot, target, check) {
                desktop::log(&format!("wayhint: refreshing {:?}: {e:#}", check.text));
                return Ok(Done::Refused);
            }
            let hide_hidden = config.scan.hide_hidden;
            if let Verdict::Refuse(why) = self.desktop.recheck(snapshot, target, hide_hidden)? {
                desktop::log(&format!("wayhint: refreshing {:?}: {why}", check.text));
                return Ok(Done::Refused);
            }
        }
        self.last = None;
        let restore = config.restore_on_action;
        self.act(Action::Drag, Mods::NONE, range.from.target.hit, restore)?;
        self.act(Action::Left, Mods::NONE, range.to.target.hit, false)?;
        Ok(Done::Acted { ends: true })
    }

    /// Re-checks `target` and, if it's still the same, does `command` at
    /// `at`, where the arrows aimed, or else at its hit point, and keeps it
    /// for the repeat key.
    ///
    /// The re-check is of the target, not of where the arrows aimed: that
    /// spot is anywhere you chose, and has nothing to check it against.
    fn command(
        &mut self,
        config: &Config,
        snapshot: &Snapshot,
        target: &Target,
        command: Command,
        at: Option<Point>,
    ) -> Result<Done> {
        if !target.allows(command.act.action) {
            return Ok(Done::Refused);
        }
        match self
            .desktop
            .recheck(snapshot, target, config.scan.hide_hidden)?
        {
            Verdict::Click { .. } if target.role == "window" => {
                self.overlay.clear_tags(self.held.is_some())?;
                if !self.overlay.grabs_without_focus() {
                    self.overlay.release_keyboard()?;
                }
                desktop::focus_window(&snapshot.windows[target.window].window.address)?;
                self.last = None;
                Ok(Done::Acted { ends: false })
            }
            Verdict::Click { editable } => {
                let restore = config.restore_on_action;
                let Act { action, mods } = command.act;
                // A drag that goes down on the target holds its box: its
                // ghost stays there while the button is down.
                let starts = action == Action::Drag && self.held.is_none() && at.is_none();
                let at = at.unwrap_or(target.hit);
                self.act(action, mods, at, restore)?;
                if starts && let Some(held) = &mut self.held {
                    held.target = Some(target.visible);
                }
                // A click on a text field ends the run, so typing goes to
                // it: one its app says is editable, or a text body or a
                // terminal's cursor found in pixels, which the recheck
                // has no object to ask. Any other click keeps the tags up,
                // and a hover only looks.
                let field = match target.object {
                    Some(_) => editable,
                    None => target.editable,
                };
                let ends = action.clicks() && field;
                self.last = Some(command);
                Ok(Done::Acted { ends })
            }
            Verdict::Refuse(why) => {
                // A changing screen is routine: the next round refreshes
                // the tags, without a desktop notification for the race.
                desktop::log(&format!("wayhint: refreshing {:?}: {why}", target.name));
                Ok(Done::Refused)
            }
        }
    }

    /// Does `action` at `at` with `mods` held, and puts the cursor back if
    /// `restore` (never after a hover: it's there to stay, and holds
    /// nothing).
    ///
    /// The input-method grab stays on through a plain click: spike test 7
    /// (2026-10-23) clicked a field and a menu item through it. Keys typed
    /// while the app reacts and wayhint rescans then come to wayhint, which
    /// drops them as stale, instead of reaching the app, where a fast next
    /// tag would be typed into the page. A modifier click lets go first, as
    /// spike test 9 did it, and so does the focus fallback, the path tests
    /// 2 and 3 proved; `rounds` takes the keyboard back.
    ///
    /// While a drag keeps a button down, any command drops it at `at`
    /// instead (a pick can't arm a verb then): the pointer glides there
    /// from where it is, on the start or where the arrows took it, and lets
    /// go. A drag itself keeps its button down and the cursor on it, and
    /// puts the cursor back only once it drops.
    fn act(&mut self, action: Action, mods: Mods, at: Point, restore: bool) -> Result<()> {
        let home = self.home.take();
        if let Some(held) = self.held.take() {
            self.overlay.clear_tags(false)?;
            let from = desktop::cursor().unwrap_or(held.at);
            self.pointer.drag(from, at)?;
            return match held.back {
                Some(back) => self.pointer.put_back(back),
                None => Ok(()),
            };
        }
        let mods = if action.takes_mods() {
            mods
        } else {
            Mods::NONE
        };
        self.overlay.clear_tags(action == Action::Drag)?;
        if !mods.is_empty() || !self.overlay.grabs_without_focus() {
            self.overlay.release_keyboard()?;
        }
        let at = if action.scrolls() {
            let Some(at) = self.desktop.scroll_target()? else {
                desktop::log("wayhint: no focused window is visible to scroll");
                return Ok(());
            };
            at
        } else {
            at
        };
        // Back where it was before wayhint moved it, if it did.
        let back = if restore && action.restores() {
            home.or_else(|| desktop::cursor().ok())
        } else {
            None
        };
        // Without a virtual keyboard, or a keymap to give it, the click
        // goes ahead without the modifiers: a plain click beats none.
        if !mods.is_empty()
            && let Err(e) = self.hold(mods)
        {
            desktop::warn(&format!("wayhint: clicking without the modifiers: {e:#}"));
        }
        let clicked = self.pointer.act(action, at);
        // Modifiers go before the cursor moves back: a Ctrl still held
        // there would be a Ctrl-hover.
        if let Some(keyboard) = &mut self.keyboard {
            keyboard.release_all();
        }
        clicked?;
        if action == Action::Drag {
            self.held = Some(Held {
                at,
                back,
                target: None,
            });
            return Ok(());
        }
        match back {
            Some(back) => self.pointer.put_back(back),
            None => Ok(()),
        }
    }

    /// Puts the pointer back where it was before wayhint moved it, as
    /// `[pointer] restore_on_action = true` does after a click: leaving undoes the
    /// arrows and the jumps to matches. Not while a drag keeps a button
    /// down: that would drop it.
    fn go_home(&mut self, config: &Config) -> Result<()> {
        match self.home.take() {
            Some(home) if config.restore_on_action && self.held.is_none() => self.pointer.go(home),
            _ => Ok(()),
        }
    }

    /// Shows where a held drag went down, lifted, or lets its ghost fade
    /// once it dropped.
    fn sync_hold(&mut self) -> Result<()> {
        self.overlay.hold(self.held.map(Held::start))
    }

    /// Cancels a drag, `Esc` while its button is down: the pointer glides
    /// back to the start and lets go there, as a dragged item snaps back,
    /// so nothing moves.
    fn cancel(&mut self) -> Result<()> {
        match self.held {
            // With a button held, `act` drops it: on the start.
            Some(held) => self.act(Action::Left, Mods::NONE, held.at, false),
            None => Ok(()),
        }
    }

    /// Holds `mods` on the virtual keyboard, making it the first time,
    /// with the keymap the real keyboard sent.
    fn hold(&mut self, mods: Mods) -> Result<()> {
        let keyboard = match &mut self.keyboard {
            Some(keyboard) => keyboard,
            // `insert` puts the new keyboard in the empty slot and hands
            // back a reference to it, so there's no unwrap after.
            empty => {
                let keymap = self
                    .overlay
                    .keymap()
                    .context("the keyboard sent no keymap yet")?;
                empty.insert(Keyboard::new(&self.conn, keymap)?)
            }
        };
        keyboard.hold(mods, self.overlay.locks())
    }

    /// Release buttons and modifiers before returning to the launch position,
    /// then hand the keyboard back even if restoring the cursor fails.
    fn clean_up(&mut self) -> Result<()> {
        self.pointer.release_all();
        if let Some(keyboard) = &mut self.keyboard {
            keyboard.release_all();
        }
        let _ = self.overlay.clear();
        let restored = match self.return_to.take() {
            Some(at) => self.pointer.put_back(at),
            None => Ok(()),
        };
        let _ = self.overlay.release_keyboard();
        restored.context("restoring the cursor position on exit")
    }
}

/// A round's scans of the monitor, the first and each refresh: what a pick
/// asks for fresh targets. It keeps the latest whole scan, for the repeat
/// key, and the windows it was made from, for an opened block's lines.
struct Scans<'a> {
    desktop: &'a mut Desktop,
    warned: &'a mut HashSet<String>,
    monitor: &'a Monitor,
    config: &'a Config,
    stack: Stack,
    latest: Snapshot,
}

impl<'a> Scans<'a> {
    /// Scans the windows `monitor` shows, with `busy` keeping the overlay
    /// drawn meanwhile. The windows' pictures and objects are read afresh,
    /// and the refreshes reuse them.
    fn new(
        desktop: &'a mut Desktop,
        warned: &'a mut HashSet<String>,
        monitor: &'a Monitor,
        config: &'a Config,
        busy: &mut Waiting<'_>,
    ) -> Result<Self> {
        desktop.new_round();
        let (stack, latest) = scan(desktop, warned, monitor, config, busy)?;
        Ok(Self {
            desktop,
            warned,
            monitor,
            config,
            stack,
            latest,
        })
    }
}

impl pick::Source for Scans<'_> {
    fn rescan(&mut self, busy: &mut Waiting<'_>) -> Result<Option<Snapshot>> {
        (self.stack, self.latest) =
            scan(self.desktop, self.warned, self.monitor, self.config, busy)?;
        Ok(Some(self.latest.clone()))
    }

    fn keep(&self, opened: &mut Snapshot) {
        desktop::keep_visible(opened, &self.stack, self.monitor);
    }

    fn read_text(&mut self, shown: &Snapshot) -> Vec<Text> {
        let reading = self.desktop.read_text(shown);
        if let Some(why) = reading.incomplete {
            desktop::log(&format!(
                "wayhint: reading the text stopped early ({why}); some may be missing"
            ));
        }
        let messages = reading
            .unread
            .into_iter()
            .map(|e| (e.app, format!("no text from {:#}", e.error)));
        for message in group_warnings(messages, self.warned) {
            desktop::log(&message);
        }
        reading.texts
    }

    fn locate(&mut self, shown: &Snapshot, texts: &[Text], spans: &[Span]) -> Vec<Located> {
        self.desktop.locate(shown, texts, spans)
    }

    fn shows(&self, shown: &Snapshot, window: usize, at: Point) -> bool {
        let address = &shown.windows[window].window.address;
        desktop::shows(&self.stack, self.monitor, address, at)
    }

    fn scroll_target(&mut self) -> Result<Option<Point>> {
        let at = self.desktop.scroll_target()?;
        if at.is_none() {
            desktop::log("wayhint: no focused window is visible to scroll");
        }
        Ok(at)
    }
}

/// The pointer for a pick, moved by the virtual pointer. Where it was
/// before the first move is `home`.
struct Hand<'a> {
    pointer: &'a mut Pointer,
    screens: &'a [Rect],
    home: &'a mut Option<Point>,
}

impl<'a> Hand<'a> {
    const fn new(
        pointer: &'a mut Pointer,
        screens: &'a [Rect],
        home: &'a mut Option<Point>,
    ) -> Self {
        Self {
            pointer,
            screens,
            home,
        }
    }
}

impl pick::Mouse for Hand<'_> {
    fn move_by(&mut self, by: Point, keep_going: &mut dyn FnMut() -> Result<bool>) -> Result<()> {
        if by == Point::default() {
            return Ok(());
        }
        let from = desktop::cursor()?;
        if self.home.is_none() {
            *self.home = Some(from);
        }
        let at = moved(from, by, self.screens);
        self.pointer.nudge(from, at, keep_going)
    }

    fn move_to(&mut self, at: Point) -> Result<()> {
        if self.home.is_none() {
            *self.home = desktop::cursor().ok();
        }
        self.pointer.go(at)?;
        Ok(())
    }

    fn wheel(&mut self, way: i32, notches: u16) -> Result<()> {
        self.pointer.wheel(way, notches)
    }
}

/// One scan of the windows `monitor` shows, and what they are, bottom to
/// top, with `slow` called once it has taken `SLOW`. A scan slower than
/// `[scan] refresh_ms` is logged once a run: the tags then lag behind the
/// screen by more than the setting says.
fn scan(
    desktop: &mut Desktop,
    warned: &mut HashSet<String>,
    monitor: &Monitor,
    config: &Config,
    busy: &mut Waiting<'_>,
) -> Result<(Stack, Snapshot)> {
    let started = Instant::now();
    let (stack, (scanned, unread)) = noticed(
        || {
            let stack = desktop.stack(monitor.id)?;
            let scan = desktop.scan(&stack, monitor, &config.scan);
            anyhow::Ok((stack, scan))
        },
        busy,
    )?;
    for message in report(&scanned, &unread, warned) {
        desktop::log(&message);
    }
    let took = started.elapsed();
    if let Some(every) = config.refresh
        && took > every
        && warned.insert("slow scan".into())
    {
        desktop::log(&format!(
            "wayhint: a scan took {} ms, more than [scan] refresh_ms ({} ms)",
            took.as_millis(),
            every.as_millis()
        ));
    }
    Ok((stack, scanned))
}

/// Does `work` on a thread of its own and hands back what it made. The
/// thread that draws stays `busy` meanwhile: it draws each frame as it
/// comes due, so motion and the caret go on, and says so if `work` is
/// still at it after `SLOW`. A panic in `work` goes on here.
fn noticed<T: Send>(work: impl FnOnce() -> T + Send, busy: &mut Waiting<'_>) -> T {
    thread::scope(|scope| {
        let (done, finished) = mpsc::channel();
        let worker = scope.spawn(move || {
            let made = work();
            let _ = done.send(());
            made
        });
        let mut slow = Some(Instant::now() + SLOW);
        loop {
            let wake = busy(Busy::Frame).into_iter().chain(slow).min();
            let finished = match wake {
                Some(at) => finished.recv_timeout(at.saturating_duration_since(Instant::now())),
                None => finished.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            if finished != Err(RecvTimeoutError::Timeout) {
                break;
            }
            if slow.is_some_and(|at| at <= Instant::now()) {
                slow = None;
                busy(Busy::Slow);
            }
        }
        worker
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

/// Says what a scan missed: windows it couldn't read (`unread`) and scans
/// cut short, each once a run (`warned` holds what was said), grouped by
/// app. An empty scan is valid: keep listening for fresh targets or the
/// toggle shortcut.
/// Pixel tags are logged once a run too, with why the window had no tree:
/// they're how such a window is meant to work, but an app that should have
/// one (Chromium missing its setup) needs saying why.
fn report(snapshot: &Snapshot, unread: &[Unread], warned: &mut HashSet<String>) -> Vec<String> {
    let incomplete = snapshot.windows.iter().filter_map(|scanned| {
        let why = scanned.stats.incomplete.as_ref()?;
        let class = &scanned.window.class;
        Some((
            Some(class.clone()),
            format!("scan of {class} incomplete ({why}); some targets may be missing"),
        ))
    });
    let unread = unread
        .iter()
        .map(|e| (e.app.clone(), format!("can't read {:#}", e.error)));
    let messages = group_warnings(unread.chain(incomplete), warned);
    for scanned in snapshot.windows.iter().filter(|s| s.pixels) {
        let class = &scanned.window.class;
        if warned.insert(format!("pixels {class}")) {
            let why = scanned
                .stats
                .no_tree
                .as_deref()
                .map(|why| format!(": {why}"))
                .unwrap_or_default();
            desktop::log(&format!(
                "wayhint: hints in {class} come from its pixels ({:.0} ms){why}",
                scanned.stats.ms
            ));
        }
    }
    messages
}

/// Keeps repeated diagnostics quiet for this run and groups new ones by app.
fn group_warnings(
    messages: impl IntoIterator<Item = (Option<String>, String)>,
    warned: &mut HashSet<String>,
) -> Vec<String> {
    let mut groups: Vec<(Option<String>, String)> = Vec::new();
    for (app, message) in messages {
        if !warned.insert(format!("wayhint: {message}")) {
            continue;
        }
        let group = groups
            .iter_mut()
            .find(|(key, _)| app.is_some() && *key == app);
        if let Some((_, body)) = group {
            body.push('\n');
            body.push_str(&message);
        } else {
            groups.push((app, format!("wayhint: {message}")));
        }
    }
    groups.into_iter().map(|(_, body)| body).collect()
}

/// `wayhint click --at X,Y`: the pointer alone, one action. A drag lets go
/// as the command ends, and a scroll turns the default notches.
pub fn click_at(at: Point, action: Action) -> Result<()> {
    let monitors = desktop::monitors()?;
    let outputs = Rect::bounding(monitors.iter().map(|m| m.rect)).context("no monitors")?;
    let conn = desktop::wayland()?;
    let mut pointer = Pointer::new(&conn, outputs, crate::config::SCROLL)?;
    let back = desktop::cursor().ok().filter(|_| action.restores());
    let result = pointer.act(action, at).and_then(|()| match back {
        Some(back) => pointer.put_back(back),
        None => Ok(()),
    });
    pointer.release_all();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_workspace_is_a_valid_refresh() {
        let snapshot = Snapshot {
            scan: 1,
            monitor: 0,
            windows: Vec::new(),
            targets: Vec::new(),
            obstacles: Vec::new(),
            texts: Vec::new(),
        };
        let mut warned = HashSet::new();
        assert_eq!(report(&snapshot, &[], &mut warned), Vec::<String>::new());
        assert!(warned.is_empty());
    }

    #[test]
    fn warnings_from_several_windows_of_one_app_share_a_log_entry() {
        let warnings = || {
            [
                (
                    Some("kitty".into()),
                    "no text from kitty: pid 1 has no socket".into(),
                ),
                (
                    Some("firefox".into()),
                    "can't read firefox: timed out".into(),
                ),
                (
                    Some("kitty".into()),
                    "no text from kitty: pid 2 has no socket".into(),
                ),
                (
                    Some("kitty".into()),
                    "no text from kitty: pid 1 has no socket".into(),
                ),
            ]
        };
        let mut warned = HashSet::new();
        let messages = group_warnings(warnings(), &mut warned);
        assert_eq!(
            messages,
            [
                "wayhint: no text from kitty: pid 1 has no socket\nno text from kitty: pid 2 has no socket",
                "wayhint: can't read firefox: timed out",
            ]
        );
        assert_eq!(
            group_warnings(warnings(), &mut warned),
            Vec::<String>::new()
        );
        assert_eq!(
            group_warnings(
                [
                    (
                        Some("kitty".into()),
                        "no text from kitty: pid 1 has no socket".into()
                    ),
                    (
                        Some("kitty".into()),
                        "no text from kitty: pid 3 has no socket".into()
                    ),
                ],
                &mut warned
            ),
            ["wayhint: no text from kitty: pid 3 has no socket"]
        );
    }

    #[test]
    fn scan_failures_and_incomplete_reads_share_an_app_log_entry() {
        let snapshot = Snapshot {
            scan: 1,
            monitor: 0,
            windows: vec![crate::snapshot::Scanned {
                window: desktop::Window {
                    address: "0x1".into(),
                    pid: 1,
                    class: "quickshell:bar".into(),
                    title: String::new(),
                    rect: Rect::new(0, 0, 100, 40),
                    monitor: 0,
                    focused: false,
                    kind: desktop::Kind::Layer { level: 2 },
                    frames: Vec::new(),
                },
                stats: desktop::Stats {
                    incomplete: Some("node budget".into()),
                    ..desktop::Stats::default()
                },
                pixels: false,
                offset: crate::geometry::Point::default(),
            }],
            targets: Vec::new(),
            obstacles: Vec::new(),
            texts: Vec::new(),
        };
        let unread = [Unread {
            app: Some("quickshell:bar".into()),
            error: anyhow::anyhow!("quickshell:bar: frames didn't answer"),
        }];
        let mut warned = HashSet::new();
        assert_eq!(
            report(&snapshot, &unread, &mut warned),
            [
                "wayhint: can't read quickshell:bar: frames didn't answer\nscan of quickshell:bar incomplete (node budget); some targets may be missing",
            ]
        );
        assert_eq!(
            report(&snapshot, &unread, &mut warned),
            Vec::<String>::new()
        );
    }

    #[test]
    fn unrelated_warnings_without_a_known_app_stay_separate() {
        assert_eq!(
            group_warnings(
                [
                    (None, "pid 1: unplaced popup".into()),
                    (Some("kitty".into()), "no text from kitty: no socket".into()),
                    (None, "pid 2: frames didn't answer".into()),
                ],
                &mut HashSet::new()
            ),
            [
                "wayhint: pid 1: unplaced popup",
                "wayhint: no text from kitty: no socket",
                "wayhint: pid 2: frames didn't answer",
            ]
        );
    }
}

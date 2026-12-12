//! Choosing one target: tags on screen, keys in, until a tag is typed or
//! the user leaves. The glue between `overlay` (pixels and keys) and
//! `selection` (what the keys mean), so neither has to know the other.

use std::{
    cell::Cell,
    time::{Duration, Instant},
};

use anyhow::{Result, bail};

use crate::{
    action::{Act, Action, Mods},
    config::Config,
    geometry::{Point, Rect},
    keys::{Key, KeyCode},
    overlay::{DragStart, Event, Frame, Kind, Overlay, Tag},
    search::{self, Chosen},
    selection::{Input, Selector, Step},
    snapshot::{Snapshot, Target},
    status::{Message, Status},
    style::{Notice, Position},
    text::{Located, Span, Text},
};

/// How far inside its monitor's edge the arrows stop the pointer, in px.
const EDGE: i32 = 5;
/// Held arrows gain one `[pointer] nudge_px` over this many ticks
/// (25 ms each, `overlay/hold.rs`), up to `TOP_SPEED` times the base step.
const SPEED_UP: u16 = 8;
const TOP_SPEED: u16 = 4;
/// The longest a screen that stays the same waits between refreshes: each
/// one that finds nothing changed doubles `[scan] refresh_ms`, up to this.
const IDLE_REFRESH: Duration = Duration::from_secs(2);
/// How often a scan that came due while a key was held looks again
/// whether it's been let go.
pub const HELD_RECHECK: Duration = Duration::from_millis(50);

/// How a pick ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    /// Scroll the focused window, and start over: with Ctrl or Alt held
    /// (a zoom), which the virtual keyboard holds outside the pick, or
    /// with text typed. Any other scroll goes on in the pick ([`scroll`]).
    Scroll { act: Act },
    /// Do `act` at the target at `index`.
    Target { index: usize, act: Act },
    /// Do `act` where the pointer is (Enter with nothing typed).
    Here { act: Act },
    /// Do the last command again, on its target.
    Repeat,
    /// `Esc` while a drag keeps a button down: let go where it went down.
    Cancel,
    /// A match chosen in text mode (boxed: it carries its target).
    Text(Box<Chosen>),
    /// `Esc`, Ctrl+C, or the overlay went away: nothing chosen.
    Leave,
    /// The user clicked with the real mouse: leave, with the pointer
    /// where their hand put it.
    Clicked,
    /// The settings file changed: nothing chosen, and the run reopens
    /// with the new settings.
    Reopen,
    /// The monitor shows another workspace: nothing chosen, and the tags
    /// are for windows that left.
    Rescan,
    /// Tab with nothing typed: the other mode, on the same scan, with the
    /// armed verb.
    Switch { verb: Option<Action> },
    /// The settings key: leave, and open the settings window.
    Settings,
    /// The lines key with nothing typed: line mode, on the same scan
    /// (`lines.rs`).
    LineMode,
    /// A range of lines chosen in line mode (boxed: it carries two
    /// targets).
    Lines(Box<crate::lines::Range>),
}

/// What the box beside the input box says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum Said {
    #[default]
    Nothing,
    /// A letter that no tag goes on with, named until the next meaningful input.
    Missed(String),
    /// Every key and what it does, until the next key that means something.
    Help,
}

/// A refresh can move tags without changing which targets their keys name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refresh {
    Unchanged,
    Redraw,
    Retag,
}

/// How a pick starts: with a verb armed (`--verb`), in text mode or hint
/// mode, where a drag's button went down while it's held, so the pick is
/// its drop, and whether the all key flipped `[hints] skip_findable`. The
/// pick keeps that flip here, so it lasts the run's later picks.
#[derive(Debug, Clone, Copy, Default)]
pub struct Start {
    pub verb: Option<Action>,
    pub text: bool,
    pub anchor: Option<DragStart>,
    pub all_flipped: bool,
}

impl Start {
    /// Whether hint mode leaves out the targets find mode reaches.
    const fn skips_findable(&self, config: &Config) -> bool {
        config.hint_skip_findable != self.all_flipped
    }
}

/// What the screen holds while a pick runs: the targets, and whether a
/// button is held.
struct Scene<'a> {
    targets: &'a [Target],
    holding: bool,
    /// Whether the targets find mode reaches are left out: the help
    /// legend says what the all key would do.
    skipping: bool,
}

/// What the drawing thread is asked to do while a scan runs on another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Busy {
    /// Draw the frame that's due, if one is: motion, or the caret's blink.
    Frame,
    /// The scan has taken long enough to say so.
    Slow,
}

/// The drawing thread's part while a scan runs: for [`Busy::Frame`], it
/// answers when the next frame is due.
pub type Waiting<'a> = dyn FnMut(Busy) -> Option<Instant> + 'a;

/// Keeps `overlay` drawn while a scan runs and, once the scan is slow,
/// puts up `slow` with its input box loading: the keys wait, and the box
/// shows a spinner. `None` keeps what's up: a refresh with the tags up
/// says nothing, or one just past [`Busy::Slow`] would flash it.
pub fn keep_drawn(
    overlay: &mut Overlay,
    slow: Option<Frame>,
) -> impl FnMut(Busy) -> Option<Instant> {
    let mut slow = slow.map(|mut frame| {
        frame.status.loading = true;
        frame
    });
    move |now| match now {
        Busy::Frame => overlay.animate(),
        Busy::Slow => {
            if let Some(frame) = slow.take() {
                let _ = overlay.update(&frame);
            }
            None
        }
    }
}

/// Where a pick's targets come from, asked again while the tags are up.
pub trait Source {
    /// The targets as they are now, or `None` when they can't change (a
    /// saved snapshot). A run scans its windows again, with `busy` keeping
    /// the overlay drawn meanwhile.
    fn rescan(&mut self, busy: &mut Waiting<'_>) -> Result<Option<Snapshot>>;
    /// Drops the lines of an opened block that another window covers or
    /// the monitor cuts off.
    fn keep(&self, opened: &mut Snapshot);
    /// The text the windows of `shown` show, for text mode. None from a
    /// saved snapshot: there's no app to ask.
    fn read_text(&mut self, shown: &Snapshot) -> Vec<Text>;
    /// Where each of `spans` of `texts` is on screen: a global box per
    /// line, none if the app can't say.
    fn locate(&mut self, shown: &Snapshot, texts: &[Text], spans: &[Span]) -> Vec<Located>;
    /// Whether the point `at` of window `window` of `shown` is in view: on
    /// the monitor, with nothing over it.
    fn shows(&self, shown: &Snapshot, window: usize, at: Point) -> bool;
    /// Where a scroll turns the wheel: the pointer, if it's on the focused
    /// window, else that window's middle. None with no focused window in
    /// view, or no windows (a saved snapshot).
    fn scroll_target(&mut self) -> Result<Option<Point>>;
}

/// The pointer, as the arrows move it and text mode's matches take it. A
/// button a drag keeps down stays down through both.
pub trait Mouse {
    /// Moves it `by` px, stopping inside its monitor's edge (see `moved`).
    fn move_by(&mut self, by: Point, keep_going: &mut dyn FnMut() -> Result<bool>) -> Result<()>;
    /// Moves it to `at`.
    fn move_to(&mut self, at: Point) -> Result<()>;
    /// Turns the wheel where it is: `notches` down, or up for a `way` of -1.
    fn wheel(&mut self, way: i32, notches: u16) -> Result<()>;
}

/// A scroll key went down, and the pick goes on: the focused window
/// scrolls `[pointer] scroll_steps` notches, the pointer first going onto
/// it if it's elsewhere (the close key brings it back). Whether it
/// scrolled: not with no focused window in view. Held, the key turns one
/// notch a tick ([`wheel`]). The caller hides the tags while the page
/// moves, and scans again `[pointer] settle_ms` after the last notch.
pub fn scroll(
    action: Action,
    config: &Config,
    mouse: &mut dyn Mouse,
    source: &mut dyn Source,
) -> Result<bool> {
    let Some(at) = source.scroll_target()? else {
        return Ok(false);
    };
    mouse.move_to(at)?;
    mouse.wheel(way(action), config.scroll)?;
    Ok(true)
}

/// A held scroll key's next notch, if `key` still scrolls: not with Ctrl
/// or Alt down now, as only a scroll outside the pick passes them on.
pub fn wheel(key: Key, mods: Mods, config: &Config, mouse: &mut dyn Mouse) -> Result<bool> {
    let action = config.verbs.action_of(key).filter(|a| a.scrolls());
    let Some(action) = action.filter(|_| mods.is_empty()) else {
        return Ok(false);
    };
    mouse.wheel(way(action), 1)?;
    Ok(true)
}

/// The wheel's way for a scroll verb: down is positive.
fn way(action: Action) -> i32 {
    if action == Action::ScrollUp { -1 } else { 1 }
}

/// When the windows are scanned after a scroll: once the app has had
/// `[pointer] settle_ms` to move the page.
pub fn after_scroll(config: &Config) -> Instant {
    Instant::now() + config.settle
}

/// Shows tags for `shown`'s targets and reads keys until one is picked.
/// `start.verb` (from `--verb`) is armed as if its key were the first one
/// typed, and `start.text` makes it a text-mode pick
/// ([`text`]). The arrows move the pointer through `mouse`, held for
/// faster, and Enter with nothing typed acts where it is.
///
/// Every `[scan] refresh_ms` with no pick, `source` scans again and the tags
/// follow: a target found again keeps its tag, and what was typed for it
/// stays typed (see `Selector::relabel`). While nothing changes, the scans
/// come further apart (see `IDLE_REFRESH`).
///
/// A block's tag (a pixel target with lines in `opens`) opens it instead
/// of picking: `shown` becomes the block opened, its lines filtered by
/// `source` (none under another window or off the monitor), and the
/// command goes on there, with what was typed before the block's tag (a
/// verb, arrows). The lines stay as they were opened: a rescan
/// has no blocks to open. `shown` ends as the snapshot the pick was made
/// in.
///
/// While a drag keeps a button down (`start.anchor`), whatever is picked
/// is where it drops, a verb shakes the box, and the close key cancels.
///
/// The all key shows the targets `[hints] skip_findable` leaves out, or
/// hides them again, at once: from the last whole scan, kept for that,
/// with letters kept as a refresh keeps them. `start` keeps the flip for
/// the run's later picks.
///
/// The input box says [`NO_HINTS`](crate::status::NO_HINTS) while nothing
/// has a hint, marks a letter no tag goes on with until the next meaningful
/// input, and every key shows beside it while the help key has it up (see
/// [`Said`]).
#[allow(clippy::too_many_lines)] // one loop over the keys: its arms read best together
pub fn pick(
    overlay: &mut Overlay,
    config: &Config,
    shown: &mut Snapshot,
    start: &mut Start,
    mouse: &mut dyn Mouse,
    source: &mut dyn Source,
) -> Result<Pick> {
    let held = start.anchor.map(|anchor| anchor.at);
    // Everything scanned, the hints `skip` leaves out too, for the all key.
    let mut whole = shown.clone();
    let skip = Cell::new(start.skips_findable(config));
    *shown = hinted(whole.clone(), skip.get() && !start.text, held, config);
    overlay.set_layout(shown);
    overlay.set_scroll_keys(config.verbs.scroll_keys());
    overlay.set_drag_hand(config.drag_hand);
    let mut selector = Selector::new(
        shown.targets.len(),
        config.alphabet.len(),
        config.verbs.default_action(),
    )
    .with_auto_accept(config.hint_auto_accept);
    if let Some(action) = start.verb {
        selector.press(Input::Verb(action, Mods::NONE));
    }
    let mut said = Said::Nothing;
    // A scene per drawing: `shown` changes when a block opens, so nothing
    // may keep borrowing it in between.
    // Whether the arrows moved the pointer while a drag is held: Enter
    // drops there, not on a match.
    let mut aimed = false;
    let tags = |selector: &Selector, shown: &Snapshot, said: &Said, aimed: bool| {
        let scene = Scene {
            targets: &shown.targets,
            holding: start.anchor.is_some(),
            skipping: skip.get(),
        };
        Frame {
            aimed,
            ..frame(selector, config, &scene, said)
        }
    };
    if start.text {
        return search::search(
            overlay,
            shown,
            &selector,
            start.anchor,
            mouse,
            source,
            config,
        );
    }
    overlay.show(&tags(&selector, shown, &said, aimed))?;
    // When the tags are next brought up to date. The wait starts once a
    // scan is done, so a slow scan never runs back to back with the next.
    let mut every = config.refresh;
    let next = |every: Option<Duration>| every.map(|every| Instant::now() + every);
    let mut due = next(every);
    // A scroll moved the page under the tags, so they're hidden until
    // the next scan.
    let mut scrolled = false;
    loop {
        let Some(event) = overlay.next_event(due)? else {
            let now = Instant::now();
            if due.is_none_or(|due| due > now) {
                continue;
            }
            // A scan holds up the keys for as long as it takes, so none
            // while an arrow or a scroll key is held: the pointer would
            // freeze mid-move. It goes ahead once the key is let go.
            if overlay.holding() {
                due = Some(now + HELD_RECHECK);
                continue;
            }
            // A source that can't change is asked once.
            due = None;
            // The spinner only while a scroll has the tags hidden.
            let slow = scrolled.then(|| tags(&selector, shown, &said, aimed).bare());
            // A source that can't change has nothing to scroll.
            let Some(fresh) = source.rescan(&mut keep_drawn(overlay, slow))? else {
                continue;
            };
            whole = fresh;
            let fresh = hinted(whole.clone(), skip.get(), held, config);
            let refresh = retag(config, shown, fresh, &mut selector);
            let hidden = std::mem::take(&mut scrolled);
            if refresh != Refresh::Unchanged || hidden {
                overlay.set_layout(shown);
                let frame = tags(&selector, shown, &said, aimed);
                if refresh == Refresh::Retag {
                    overlay.show(&frame)?;
                } else {
                    overlay.update(&frame)?;
                }
            }
            every = match refresh {
                Refresh::Unchanged => every.map(slower),
                Refresh::Redraw | Refresh::Retag => config.refresh,
            };
            due = next(every);
            continue;
        };
        let (key, mods) = match event {
            Event::Escape => (
                Key {
                    code: KeyCode::ESC,
                    shift: false,
                },
                Mods::NONE,
            ),
            Event::Key(key, mods) => (key, mods),
            Event::Held(direction, ticks) => {
                mouse.move_by(held_arrow(direction, ticks, config), &mut overlay.motion())?;
                if start.anchor.is_some() && !aimed {
                    aimed = true;
                    overlay.update(&tags(&selector, shown, &said, aimed))?;
                }
                continue;
            }
            Event::Wheel(key, mods) => {
                if scrolled && wheel(key, mods, config, mouse)? {
                    due = Some(after_scroll(config));
                }
                continue;
            }
            // Only text mode types, and it reads its own keys.
            Event::Typed(..) => continue,
            Event::Interrupted | Event::Closed | Event::KeyboardLost => return Ok(Pick::Leave),
            Event::Monitors => bail!("the monitors changed; run wayhint again"),
            Event::Workspace => return Ok(Pick::Rescan),
            Event::Clicked => return Ok(Pick::Clicked),
            Event::Settings => return Ok(Pick::Reopen),
        };
        if config.verbs.is_help(key) {
            said = if said == Said::Help {
                Said::Nothing
            } else {
                Said::Help
            };
            overlay.update(&tags(&selector, shown, &said, aimed))?;
            continue;
        }
        if config.verbs.is_settings(key) {
            return Ok(Pick::Settings);
        }
        if config.verbs.is_all(key) {
            skip.set(!skip.get());
            start.all_flipped = !start.all_flipped;
            let fresh = hinted(whole.clone(), skip.get(), held, config);
            let refresh = retag(config, shown, fresh, &mut selector);
            overlay.set_layout(shown);
            let frame = tags(&selector, shown, &said, aimed);
            if refresh == Refresh::Retag {
                overlay.show(&frame)?;
            } else {
                overlay.update(&frame)?;
            }
            continue;
        }
        // The lines key with nothing typed or held: line mode, on
        // everything scanned.
        if config.verbs.is_lines(key) {
            if start.anchor.is_none() && selector.typed().is_empty() && selector.armed().is_none() {
                *shown = whole;
                return Ok(Pick::LineMode);
            }
            overlay.shake()?;
            continue;
        }
        if !config.verbs.is_close(key)
            && let Some(by) = arrow(key.code, config)
        {
            mouse.move_by(by, &mut overlay.motion())?;
            if start.anchor.is_some() && !aimed {
                aimed = true;
                overlay.update(&tags(&selector, shown, &said, aimed))?;
            }
            continue;
        }
        // Tab with no letter typed: find mode, the verb going along, on
        // everything scanned, as a run that starts there has it.
        if key.code == KeyCode::TAB
            && selector.typed().is_empty()
            && config.verbs.action_of(key).is_none()
        {
            *shown = whole;
            return Ok(Pick::Switch {
                verb: selector.armed(),
            });
        }
        // Backspace with nothing to take back shakes the box: no.
        if key.code == KeyCode::BACKSPACE
            && !config.verbs.is_close(key)
            && selector.typed().is_empty()
            && selector.armed().is_none()
        {
            overlay.shake()?;
            continue;
        }
        // A key that means nothing (a modifier on its own) leaves the
        // message up; any other key takes it down.
        let Some(input) = input_of(key, mods, config) else {
            continue;
        };
        if let Input::Verb(action, mods) = input
            && action.scrolls()
        {
            if !mods.is_empty() {
                return Ok(Pick::Scroll {
                    act: Act { action, mods },
                });
            }
            if scroll(action, config, mouse, source)? {
                overlay.update(&tags(&selector, shown, &said, aimed).bare())?;
                scrolled = true;
                due = Some(after_scroll(config));
                every = config.refresh;
            }
            continue;
        }
        // A drag's next pick is its drop: there's no verb to arm.
        if let Input::Verb(..) = input
            && start.anchor.is_some()
        {
            overlay.shake()?;
            continue;
        }
        said = Said::Nothing;
        // The command as it stood before this key: what a block opens with.
        let before = selector.clone();
        let step = selector.press(input);
        let step = if let Step::Picked { index, .. } = step
            && !available(&shown.targets[index], &before, start.anchor.is_some())
        {
            selector = before.clone();
            Step::Ignored
        } else {
            step
        };
        match step {
            Step::Typing => {
                overlay.update(&tags(&selector, shown, &said, aimed))?;
            }
            Step::Picked { index, .. } if !shown.targets[index].opens.is_empty() => {
                selector = before;
                // A block with no line left to show stays shut, as if its
                // last letter missed.
                if !open(shown, index, &*source, config) {
                    continue;
                }
                // The lines are pixels: the all key has nothing to add.
                whole = shown.clone();
                selector.reopen(shown.targets.len(), config.alphabet.len());
                due = None;
                // The lines have new labels: discard taps queued for the
                // block before accepting keys for those lines.
                overlay.show(&tags(&selector, shown, &said, aimed))?;
            }
            Step::Picked { index, act } => return Ok(Pick::Target { index, act }),
            Step::Here(act) => return Ok(Pick::Here { act }),
            Step::Repeat => return Ok(Pick::Repeat),
            // The letter is dropped; the message stays until the next meaningful input.
            Step::Ignored => {
                if let Input::Letter(_, _) = input
                    && config.info.no_match
                {
                    said = Said::Missed("No matching hint".into());
                }
                overlay.update(&tags(&selector, shown, &said, aimed))?;
            }
            Step::Exit if start.anchor.is_some() => return Ok(Pick::Cancel),
            Step::Exit => return Ok(Pick::Leave),
        }
    }
}

/// Opens the block at `index` of `shown` into its lines, those `source`
/// keeps. `false`, with `shown` as it was, if no line is left to show.
fn open(shown: &mut Snapshot, index: usize, source: &dyn Source, config: &Config) -> bool {
    let mut opened = shown.open(index);
    source.keep(&mut opened);
    opened.merge_nearby(config.merge_distance);
    if opened.targets.is_empty() {
        return false;
    }
    *shown = opened;
    true
}

/// The wait after a refresh that found nothing changed: twice `every`, up
/// to `IDLE_REFRESH`, and never shorter than `every`.
pub fn slower(every: Duration) -> Duration {
    (every * 2).min(IDLE_REFRESH).max(every)
}

/// Takes the hint off what a held drag went down `at`: it keeps its ghost
/// instead, and a drop back on it is Enter, where the pointer already is.
fn drop_held(shown: &mut Snapshot, at: Option<Point>) {
    if let Some(at) = at {
        shown.targets.retain(|t| t.hit != at);
    }
}

/// What hint mode shows of `scan`: without the targets find mode reaches
/// if `skip` (`[hints] skip_findable`, or the all key), without what a
/// held drag went down `held` on, and near ones merged.
fn hinted(mut scan: Snapshot, skip: bool, held: Option<Point>, config: &Config) -> Snapshot {
    if skip {
        scan.drop_findable();
    }
    drop_held(&mut scan, held);
    scan.merge_nearby(config.merge_distance);
    scan
}

/// Brings `shown` up to date with `fresh` (a rescan, or the all key's
/// flip): a target found again keeps its tag, and what was typed for it
/// stays typed (see `selection::relabel`). Says whether tags need drawing
/// or new input.
fn retag(
    config: &Config,
    shown: &mut Snapshot,
    fresh: Snapshot,
    selector: &mut Selector,
) -> Refresh {
    let changed = fresh.obstacles != shown.obstacles || fresh.targets != shown.targets;
    let survivors = fresh.survivors(shown);
    let misleads = selector.relabel(&survivors, config.alphabet.len());
    // Movement, captured ink and tags that came or went need a redraw,
    // not a fresh input gate: that drops every key pressed during the
    // scan, and a page that changes all the time would lose keys at every
    // refresh. Keys that could now pick another target must go, and so
    // must keys for an object reused for a different action, or a
    // replacement window with identical pixel boxes.
    let replaced = fresh.replaced(shown, &survivors);
    *shown = fresh;
    if misleads || replaced {
        Refresh::Retag
    } else if changed {
        Refresh::Redraw
    } else {
        Refresh::Unchanged
    }
}

/// What a key means, an arrow aside: a built-in key, else a verb or
/// repeat, else a tag letter, else nothing. The config keeps command keys
/// out of the alphabet and apart from each other, so the order never
/// decides anything. A tag letter matches with or without Shift, unless
/// Shift on it is a verb's key (`A`); Shift is never a click's.
fn input_of(key: Key, mods: Mods, config: &Config) -> Option<Input> {
    if config.verbs.is_close(key) {
        return Some(Input::Escape);
    }
    match key.code {
        KeyCode::BACKSPACE => Some(Input::Backspace),
        KeyCode::ENTER => Some(Input::Confirm(mods)),
        _ if config.verbs.is_repeat(key) => Some(Input::Repeat),
        code => config
            .verbs
            .action_of(key)
            .map(|action| Input::Verb(action, mods))
            .or_else(|| {
                let letter = config.alphabet.index_of(code)?;
                Some(Input::Letter(letter, mods))
            }),
    }
}

/// The tags still possible after what's been typed, in upper case,
/// and the input box.
///
/// The input box names the armed verb, dimmed, or `Drop` while a drag
/// keeps a button down: a verb with no key (`--verb`) and bare Enter, which
/// uses no tag, show nowhere else. The letters typed follow it there, and
/// the tags keep only the letters still to type.
///
/// Beside the input box, a box says what `said` holds; with nothing to
/// hint, the input box's placeholder says so.
///
/// A tag sits at `[hints] position` on its target's visible box, moved by
/// `[hints] offset`.
///
fn frame(selector: &Selector, config: &Config, scene: &Scene, said: &Said) -> Frame {
    let letters = config.alphabet.letters();
    // What's typed leaves the tags for the input box.
    let typed = selector.typed().len();
    let open: Vec<(&Vec<usize>, &Target)> = selector
        .labels()
        .iter()
        .zip(scene.targets)
        .filter(|(label, target)| {
            selector.matches(label) && available(target, selector, scene.holding)
        })
        .collect();
    let letter = |&i: &usize| crate::style::upper(letters[i].label);
    let tags: Vec<Tag> = open
        .iter()
        .map(|(label, target)| {
            // Keep a completed tag visible while Enter is still needed.
            let (skip, dimmed) = if selector.typed() == label.as_slice() {
                (0, label.len())
            } else {
                (typed, 0)
            };
            let text = label[skip..].iter().map(letter).collect();
            tag(target, text, dimmed, config)
        })
        .collect();
    let info = match said {
        Said::Help if scene.holding => {
            Some(config.verbs.drag_legend(false, config.hint_auto_accept))
        }
        Said::Help => Some(config.verbs.legend(config.hint_auto_accept, scene.skipping)),
        Said::Missed(message) => Some(Message::new(Notice::NoMatch, message.clone())),
        Said::Nothing => None,
    };
    let mut status = status(selector, config, scene.holding);
    if scene.targets.is_empty() {
        status = status.nothing_to_hint();
    }
    Frame {
        tags,
        status: Status { info, ..status },
        ..Frame::default()
    }
}

/// `target`'s tag, reading `text` with its first `typed` characters dimmed.
/// The tag goes at `[hints] position` on the target's box, moved by
/// `[hints] offset`.
pub fn tag(target: &Target, text: String, typed: usize, config: &Config) -> Tag {
    let [x, y] = config.style.offset;
    let position = config.style.position;
    let shown = target.shown();
    let tag = Tag {
        at: position.on(shown).offset(Point::new(x, y)),
        position,
        control: (position == Position::Auto).then_some(shown),
        target: Some(target.hit),
        object: target.object.clone(),
        text,
        typed,
        kind: if target.in_pixels() {
            Kind::Pixels
        } else {
            Kind::Plain
        },
    };
    if target.role == "window" {
        return Tag {
            at: Point::new(shown.right() - 10, shown.y + 10),
            position: Position::TopRight,
            control: Some(shown),
            kind: Kind::Window,
            ..tag
        };
    }
    if target.role == "terminal" {
        // On the cursor, wherever the tags go elsewhere.
        return Tag {
            at: target.hit,
            position: Position::Center,
            control: None,
            ..tag
        };
    }
    if target.role == "terminal fallback" {
        return Tag {
            at: Point::new(shown.x, shown.bottom()),
            position: Position::BottomLeft,
            control: None,
            ..tag
        };
    }
    tag
}

/// Window focus hints disappear while a verb or a drag is active.
pub fn available(target: &Target, command: &Selector, holding: bool) -> bool {
    target.allows(command.act(Mods::NONE).action)
        && (target.role != "window" || command.armed().is_none() && !holding)
}

/// The input box with the tags up: the armed verb's name, dimmed, or
/// `Drop` while a drag keeps a button down (whatever comes next drops),
/// then the letters typed so far.
fn status(selector: &Selector, config: &Config, holding: bool) -> Status {
    let letters = config.alphabet.letters();
    let typed = selector
        .typed()
        .iter()
        .map(|&i| crate::style::upper(letters[i].label))
        .collect();
    Status::tags(typed, selector.armed().map(Action::name), holding)
        .offering_help(config.verbs.help_label())
}

/// One arrow press moves `[pointer] nudge_px` in its direction.
pub fn arrow(code: KeyCode, config: &Config) -> Option<Point> {
    let (x, y) = match code {
        KeyCode::UP => (0, -1),
        KeyCode::DOWN => (0, 1),
        KeyCode::LEFT => (-1, 0),
        KeyCode::RIGHT => (1, 0),
        _ => return None,
    };
    Some(Point::new(x * config.nudge, y * config.nudge))
}

/// Move both held axes together, ramping speed each tick rather than in jumps.
pub fn held_arrow(direction: Point, ticks: u16, config: &Config) -> Point {
    let ramp = ticks.min((TOP_SPEED - 1) * SPEED_UP);
    let step = config.nudge * i32::from(SPEED_UP + ramp) / i32::from(SPEED_UP);
    Point::new(direction.x * step, direction.y * step)
}

/// Where the pointer at `at` goes, moved `by`: kept `EDGE` px inside the
/// one of `screens` (the monitors) that `at` is on, so an arrow too many
/// stops by its edge instead of jumping to another monitor or a point no
/// monitor has. Not moved, that's `at` itself, wherever it is.
pub fn moved(at: Point, by: Point, screens: &[Rect]) -> Point {
    if by == Point::default() {
        return at;
    }
    let moved = at.offset(by);
    match screens.iter().find(|s| s.contains(at)) {
        Some(screen) => screen.inset(EDGE).clamp(moved),
        None => moved,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refresh_scene() -> (Config, Snapshot, Selector) {
        let config = Config::parse(
            "[keys]\nalphabet = \"ab\"\ndefault_action = \"left\"",
            &crate::keys::Layout::named("us", ""),
        )
        .unwrap();
        let window = crate::desktop::Window {
            address: "0x1".into(),
            pid: 1,
            class: "test".into(),
            title: String::new(),
            rect: Rect::new(0, 0, 800, 600),
            monitor: 0,
            focused: true,
            kind: crate::desktop::Kind::Client,
            frames: Vec::new(),
        };
        let found = crate::pixels::Found {
            direct: vec![[10, 10, 30, 30], [50, 10, 70, 30], [90, 10, 110, 30]],
            ..crate::pixels::Found::default()
        };
        let mut snapshot = Snapshot::build(
            1,
            0,
            [crate::snapshot::Read::Pixels {
                window: &window,
                found: &found,
                scale: 1.0,
                stats: &crate::desktop::Stats::default(),
            }],
        );
        for (i, target) in snapshot.targets.iter_mut().enumerate() {
            target.object = Some(crate::desktop::tree::ObjectId {
                bus: ":1.7".into(),
                path: format!("/{i}"),
            });
        }
        let selector = Selector::new(3, config.alphabet.len(), Action::Left);
        (config, snapshot, selector)
    }

    /// `shown` rescanned as `fresh`, with no drag held.
    fn refreshed(
        config: &Config,
        shown: &mut Snapshot,
        selector: &mut Selector,
        fresh: &Snapshot,
    ) -> Refresh {
        let fresh = hinted(fresh.clone(), false, None, config);
        retag(config, shown, fresh, selector)
    }

    #[test]
    fn the_all_key_shows_and_hides_findable_hints_keeping_the_others_letters() {
        let (_, whole, _) = refresh_scene();
        let config = Config::parse(
            "[keys]\nalphabet = \"asdf\"",
            &crate::keys::Layout::named("us", ""),
        )
        .unwrap();
        let mut whole = whole;
        // The middle control's label is text find mode reaches.
        let middle = whole.targets[1].object.clone().unwrap();
        whole.texts = vec![crate::snapshot::TextSource {
            object: middle.clone(),
            window: 0,
            role: "push button".into(),
            editable: false,
            named: true,
            area: Rect::new(0, 0, 800, 600),
            clips: Vec::new(),
            owner: Some(middle.clone()),
            button: None,
            menu: None,
        }];
        let mut shown = hinted(whole.clone(), true, None, &config);
        assert_eq!(shown.targets.len(), 2);
        let mut selector = Selector::new(2, config.alphabet.len(), Action::Left);
        let skipped = selector.labels().to_vec();
        let all = hinted(whole.clone(), false, None, &config);
        retag(&config, &mut shown, all, &mut selector);
        assert_eq!(shown.targets.len(), 3);
        assert_eq!(shown.targets[1].object.as_ref(), Some(&middle));
        let labels = selector.labels();
        assert_eq!([&labels[0], &labels[2]], [&skipped[0], &skipped[1]]);
        let fewer = hinted(whole, true, None, &config);
        retag(&config, &mut shown, fewer, &mut selector);
        assert_eq!(selector.labels(), skipped);
    }

    #[test]
    fn an_unchanged_screen_is_refreshed_less_often_up_to_two_seconds() {
        let ms = Duration::from_millis;
        assert_eq!(slower(ms(500)), ms(1000));
        assert_eq!(slower(ms(1500)), ms(2000));
        assert_eq!(slower(ms(2000)), ms(2000));
        // A setting slower than that stays as it is.
        assert_eq!(slower(ms(5000)), ms(5000));
    }

    #[test]
    fn a_refresh_of_the_same_controls_keeps_hint_input_live() {
        let (config, mut shown, mut selector) = refresh_scene();
        let mut fresh = shown.clone();
        // An animated control moves while the user presses the first a
        // of aa/ab. Resetting the gate here loses its release entirely.
        fresh.targets[1].rect.x += 1;
        fresh.targets[1].visible.x += 1;
        fresh.targets[1].hit.x += 1;
        assert_eq!(
            refreshed(&config, &mut shown, &mut selector, &fresh),
            Refresh::Redraw,
            "a redraw must keep queued keys and presses awaiting release"
        );
        assert_eq!(selector.press(Input::Letter(0, Mods::NONE)), Step::Typing);
        assert_eq!(selector.typed(), [0]);
    }

    #[test]
    fn a_refresh_during_a_drag_keeps_the_grabbed_hint_off() {
        let (config, mut shown, mut selector) = refresh_scene();
        let held = shown.targets[1].hit;
        let fresh = hinted(shown.clone(), false, Some(held), &config);
        retag(&config, &mut shown, fresh, &mut selector);
        assert_eq!(shown.targets.len(), 2);
        assert!(shown.targets.iter().all(|t| t.hit != held));
    }

    #[test]
    fn obstacle_changes_and_target_reordering_keep_partial_hints() {
        let (config, mut shown, mut selector) = refresh_scene();
        assert_eq!(selector.press(Input::Letter(0, Mods::NONE)), Step::Typing);
        let mut fresh = shown.clone();
        fresh.obstacles.push(Rect::new(200, 200, 20, 20));
        assert_eq!(
            refreshed(&config, &mut shown, &mut selector, &fresh),
            Refresh::Redraw
        );
        fresh.targets.reverse();
        assert_eq!(
            refreshed(&config, &mut shown, &mut selector, &fresh),
            Refresh::Redraw
        );
        assert_eq!(selector.typed(), [0]);
        assert!(matches!(
            selector.press(Input::Letter(0, Mods::NONE)),
            Step::Picked { index: 1, .. }
        ));
        assert_eq!(
            refreshed(&config, &mut shown, &mut selector, &fresh),
            Refresh::Unchanged
        );
    }

    #[test]
    fn a_tag_that_comes_in_a_refresh_keeps_hint_input_live() {
        // a s d over asdf, and a fourth control loads under the free `f`:
        // no key typed for a, s or d can reach it.
        let (_, mut shown, _) = refresh_scene();
        let config = Config::parse(
            "[keys]\nalphabet = \"asdf\"\ndefault_action = \"left\"",
            &crate::keys::Layout::named("us", ""),
        )
        .unwrap();
        let mut selector = Selector::new(3, config.alphabet.len(), Action::Left);
        let mut fresh = shown.clone();
        let mut late = fresh.targets[2].clone();
        late.rect.x += 200;
        late.visible.x += 200;
        late.hit.x += 200;
        late.object.as_mut().unwrap().path = "/late".into();
        fresh.targets.push(late);
        assert_eq!(
            refreshed(&config, &mut shown, &mut selector, &fresh),
            Refresh::Redraw,
            "a gate reset here drops every key pressed during the scan"
        );
    }

    #[test]
    fn changed_tag_meanings_still_reset_hint_input() {
        let check = |change: fn(&mut Snapshot)| {
            let (config, mut shown, mut selector) = refresh_scene();
            let mut fresh = shown.clone();
            change(&mut fresh);
            assert_eq!(
                refreshed(&config, &mut shown, &mut selector, &fresh),
                Refresh::Retag
            );
        };
        check(|s| s.targets[1].name = "Replacement action".into());
        check(|s| s.targets[1].role = "entry".into());
        check(|s| s.targets[1].editable = true);
        check(|s| s.targets[1].opens.push(Rect::new(50, 10, 20, 5)));
        check(|s| s.targets[1].object.as_mut().unwrap().path = "/new".into());
        check(|s| s.windows[0].window.address = "0x2".into());
        check(|s| s.targets.truncate(2));
    }

    #[test]
    fn pixel_hints_stay_live_when_their_window_moves_but_not_when_replaced() {
        let (config, mut shown, mut selector) = refresh_scene();
        for target in &mut shown.targets {
            target.object = None;
        }
        let mut fresh = shown.clone();
        let by = Point::new(10, 20);
        fresh.windows[0].window.rect = fresh.windows[0].window.rect.offset(by);
        for target in &mut fresh.targets {
            target.rect = target.rect.offset(by);
            target.visible = target.visible.offset(by);
            target.hit = target.hit.offset(by);
        }
        assert_eq!(
            refreshed(&config, &mut shown, &mut selector, &fresh),
            Refresh::Redraw
        );
        fresh.windows[0].window.address = "0x2".into();
        assert_eq!(
            refreshed(&config, &mut shown, &mut selector, &fresh),
            Refresh::Retag
        );
    }

    #[test]
    fn keys_decode_built_ins_then_verbs_then_letters() {
        let config = Config::parse(
            "[keys]\nhover = \"_\"",
            &crate::keys::Layout::named("us", ""),
        )
        .unwrap();
        // A key, with Shift or without; no click modifier held.
        let input = |code, shift| {
            let key = Key {
                code: KeyCode::from_evdev(code),
                shift,
            };
            input_of(key, Mods::NONE, &config)
        };
        assert_eq!(
            input(57, false),
            Some(Input::Repeat),
            "Space repeats by default"
        );
        assert_eq!(input(28, true), Some(Input::Confirm(Mods::NONE)));
        assert_eq!(
            input(19, true),
            Some(Input::Verb(Action::Right, Mods::NONE))
        );
        assert_eq!(
            input(12, true),
            Some(Input::Verb(Action::Hover, Mods::NONE))
        );
        assert_eq!(input(12, false), None, "- alone is nothing");
        assert_eq!(
            input(30, true),
            Some(Input::Letter(6, Mods::NONE)),
            "Shift on a is still a, and no Shift-click"
        );
        assert_eq!(input(105, false), None, "an arrow is no input");
        assert_eq!(arrow(KeyCode::LEFT, &config), Some(Point::new(-12, 0)));
        assert_eq!(arrow(KeyCode::UP, &config), Some(Point::new(0, -12)));
        assert_eq!(arrow(KeyCode::RIGHT, &config), Some(Point::new(12, 0)));
        assert_eq!(
            held_arrow(Point::new(1, 0), 8, &config),
            Point::new(24, 0),
            "held, faster"
        );
        assert_eq!(arrow(KeyCode::from_evdev(30), &config), None);
    }

    #[test]
    fn the_configured_close_key_replaces_escape_and_overrides_built_ins() {
        let layout = crate::keys::Layout::named("us", "");
        for name in ["q", "Space", "Up", "Enter"] {
            let config = Config::parse(&format!("[keys]\nclose = {name:?}"), &layout).unwrap();
            let code = crate::keys::named(name).unwrap_or(KeyCode::from_evdev(16));
            assert_eq!(
                input_of(Key { code, shift: false }, Mods::NONE, &config),
                Some(Input::Escape)
            );
            assert_eq!(
                input_of(
                    Key {
                        code: KeyCode::ESC,
                        shift: false
                    },
                    Mods::NONE,
                    &config
                ),
                None
            );
        }
    }

    #[test]
    fn space_routes_to_its_binding_and_enter_executes_the_armed_verb() {
        let layout = crate::keys::Layout::named("us", "");
        let space = Key {
            code: KeyCode::SPACE,
            shift: false,
        };
        let enter = Key {
            code: KeyCode::ENTER,
            shift: false,
        };
        let config = Config::parse("[keys]\nhover = \"Space\"", &layout).unwrap();
        let mut selector = Selector::new(2, config.alphabet.len(), Action::Left);
        let input = input_of(space, Mods::NONE, &config).unwrap();
        assert_eq!(input, Input::Verb(Action::Hover, Mods::NONE));
        assert_eq!(selector.press(input), Step::Typing);
        assert_eq!(selector.press(input), Step::Typing);
        let mods = Mods {
            ctrl: true,
            alt: false,
        };
        assert_eq!(
            selector.press(input_of(enter, mods, &config).unwrap()),
            Step::Here(Act {
                action: Action::Hover,
                mods
            })
        );
        let config = Config::parse("[keys]\nrepeat = \"Space\"", &layout).unwrap();
        assert_eq!(input_of(space, Mods::NONE, &config), Some(Input::Repeat));
    }

    #[test]
    fn a_held_arrow_speeds_up_to_a_top_speed() {
        let config = Config::parse("", &crate::keys::Layout::named("us", "")).unwrap();
        let steps =
            [0, 7, 8, 16, 24, 32, 1000].map(|tick| held_arrow(Point::new(-1, 1), tick, &config));
        assert_eq!(
            steps,
            [12, 22, 24, 36, 48, 48, 48].map(|step| Point::new(-step, step))
        );
    }

    #[test]
    fn the_arrows_stop_inside_the_edge_of_the_pointers_monitor() {
        let screens = [Rect::new(0, 0, 1920, 1080), Rect::new(1920, 0, 1920, 1080)];
        let at = Point::new(10, 500);
        assert_eq!(
            moved(at, Point::new(28, -14), &screens),
            Point::new(38, 486)
        );
        assert_eq!(
            moved(at, Point::new(-42, 0), &screens),
            Point::new(EDGE, 500)
        );
        let corner = Point::new(1, 1079);
        assert_eq!(
            moved(corner, Point::new(10, 0), &screens),
            Point::new(11, 1079 - EDGE),
            "from the edge: it comes inside it too"
        );
        assert_eq!(
            moved(corner, Point::default(), &screens),
            corner,
            "not moved: it stays where it is"
        );
        let right = Point::new(2100, 500);
        assert_eq!(
            moved(right, Point::default(), &screens[..1]),
            right,
            "not moved: it stays where it is, on any monitor"
        );
        assert_eq!(
            moved(right, Point::new(-196, 0), &screens),
            Point::new(1920 + EDGE, 500),
            "from the right monitor it stops inside its left edge"
        );
    }

    #[test]
    fn tags_are_upper_case_and_say_which_came_in_pixels() {
        let tree = Target {
            object: Some(crate::desktop::tree::ObjectId {
                bus: ":1.7".into(),
                path: "/ok".into(),
            }),
            window: 0,
            rect: Rect::new(80, 90, 40, 20),
            visible: Rect::new(80, 90, 40, 20),
            hit: Point::new(100, 100),
            role: "button".into(),
            name: String::new(),
            editable: false,
            clips: Vec::new(),
            opens: Vec::new(),
        };
        let guessed = Target {
            object: None,
            role: "pixels".into(),
            ..tree.clone()
        };
        let targets = [tree, guessed];
        let scene = Scene {
            targets: &targets,
            holding: false,
            skipping: true,
        };
        let selector = Selector::new(2, 2, Action::Left);
        let tags = |extra: &str| {
            let config = Config::parse(
                &format!("[keys]\nalphabet = \"ab\"\ndefault_action = \"left\"\n{extra}"),
                &crate::keys::Layout::named("us", ""),
            )
            .unwrap();
            frame(&selector, &config, &scene, &Said::Nothing)
                .tags
                .into_iter()
                .map(|t| (t.text, t.kind == Kind::Pixels))
                .collect::<Vec<_>>()
        };
        let pair = |a: &str, b: &str| [(a.to_owned(), false), (b.to_owned(), true)];
        assert_eq!(tags(""), pair("A", "B"));
    }

    #[test]
    fn window_hint_uses_its_corner_and_hides_for_every_armed_verb() {
        let config = Config::parse(
            "[hints]\nposition = \"bottom\"\noffset = [50, 50]",
            &crate::keys::Layout::named("us", ""),
        )
        .unwrap();
        let mut targets = three_buttons();
        targets[0].role = "window".into();
        targets[0].visible = Rect::new(100, 50, 800, 600);
        let scene = Scene {
            targets: &targets,
            holding: false,
            skipping: true,
        };
        let mut selector = Selector::new(targets.len(), config.alphabet.len(), Action::Left);
        let first = frame(&selector, &config, &scene, &Said::Nothing);
        let tag = &first.tags[0];
        assert_eq!(
            (tag.kind, tag.position, tag.at),
            (Kind::Window, Position::TopRight, Point::new(890, 60))
        );
        assert_eq!(tag.target, Some(targets[0].hit));
        for action in Action::ALL {
            selector.press(Input::Verb(action, Mods::NONE));
            let shown = frame(&selector, &config, &scene, &Said::Nothing);
            assert!(!shown.tags.iter().any(|t| t.kind == Kind::Window));
            assert!(!available(&targets[0], &selector, false));
        }
        selector.press(Input::Backspace);
        assert_eq!(
            frame(&selector, &config, &scene, &Said::Nothing).tags,
            first.tags
        );
        assert!(!available(&targets[0], &selector, true));
    }

    #[test]
    fn terminal_hint_is_centered_on_the_cursor_despite_general_style_offsets() {
        let config = Config::parse(
            "[hints]\nposition = \"top-left\"\noffset = [5, 2]",
            &crate::keys::Layout::named("us", ""),
        )
        .unwrap();
        let mut targets = three_buttons();
        let cell = Rect::new(153, 237, 8, 18);
        targets[0].rect = cell;
        targets[0].visible = cell;
        targets[0].hit = cell.center();
        targets[0].role = "terminal".into();
        let scene = Scene {
            targets: &targets,
            holding: false,
            skipping: true,
        };
        let selector = Selector::new(targets.len(), config.alphabet.len(), Action::Left);
        let frame = frame(&selector, &config, &scene, &Said::Nothing);
        assert_eq!(frame.tags[0].position, Position::Center);
        assert_eq!(frame.tags[0].at, Point::new(157, 246));
        assert_eq!(frame.tags[0].target, Some(Point::new(157, 246)));
        assert_eq!(
            frame.tags[0].kind,
            Kind::Plain,
            "a reported cursor uses the normal hint style"
        );
        assert_eq!(frame.tags[1].position, Position::TopLeft);
        assert_eq!(frame.tags[1].at, Point::new(185, 92));
    }

    #[test]
    fn terminal_fallback_uses_pixel_style_at_the_fixed_bottom_left_anchor() {
        let config = Config::parse(
            "[hints]\nposition = \"top-right\"\noffset = [5, 2]",
            &crate::keys::Layout::named("us", ""),
        )
        .unwrap();
        let mut target = three_buttons().remove(0);
        target.role = "terminal fallback".into();
        target.rect = crate::pixels::terminal_patch(800, 600).offset(Point::new(100, 50));
        target.visible = target.rect;
        target.hit = target.rect.center();
        let tag = tag(&target, "A".into(), 0, &config);
        assert_eq!(tag.kind, Kind::Pixels);
        assert_eq!(tag.position, Position::BottomLeft);
        assert_eq!(tag.at, Point::new(110, 640));
        assert_eq!(tag.target, Some(target.hit));
        assert!(tag.control.is_none());
    }

    /// Three buttons in a row.
    fn three_buttons() -> Vec<Target> {
        (1..=3)
            .map(|i| Target {
                object: None,
                window: 0,
                rect: Rect::new(i * 100 - 20, 90, 40, 20),
                visible: Rect::new(i * 100 - 20, 90, 40, 20),
                hit: Point::new(i * 100, 100),
                role: "button".into(),
                name: String::new(),
                editable: false,
                clips: Vec::new(),
                opens: Vec::new(),
            })
            .collect()
    }

    #[test]
    fn what_is_typed_leaves_the_tags_for_the_input_box() {
        let targets = three_buttons();
        let scene = |holding| Scene {
            targets: &targets,
            holding,
            skipping: true,
        };
        let shown = |extra: &str, holding| {
            let config = Config::parse(
                &format!(
                    "[keys]\nalphabet = \"ab\"\ndefault_action = \"left\"\nright = \",\"\n{extra}"
                ),
                &crate::keys::Layout::named("us", ""),
            )
            .unwrap();
            let mut selector = Selector::new(3, 2, Action::Left);
            selector.press(Input::Letter(0, Mods::NONE));
            selector.press(Input::Verb(Action::Right, Mods::NONE));
            let frame = frame(&selector, &config, &scene(holding), &Said::Nothing);
            let tags: Vec<(String, usize)> =
                frame.tags.into_iter().map(|t| (t.text, t.typed)).collect();
            assert_eq!(frame.status.input, "A", "what's typed, wherever it shows");
            (tags, frame.status.line())
        };
        let owned = |text: &str, typed| (text.to_owned(), typed);
        let (tags, input) = shown("", false);
        assert_eq!(tags, [owned("A", 0), owned("B", 0)], "only what's left");
        assert_eq!(input, Some(owned("Right A", 6)), "the verb dimmed");
        let (_, input) = shown("[input]\nvisible = false", false);
        assert_eq!(input, Some(owned("Right A", 6)), "drawn or not");
        let (_, input) = shown("", true);
        assert_eq!(
            input,
            Some(owned("Drop A", 5)),
            "a drag's drop beats a verb"
        );
    }

    #[test]
    fn a_completed_hint_stays_visible_while_waiting_for_enter() {
        let config = Config::parse(
            "[hints]\nauto_accept = false",
            &crate::keys::Layout::named("us", ""),
        )
        .unwrap();
        let targets = three_buttons();
        let mut selector = Selector::new(3, config.alphabet.len(), Action::Left)
            .with_auto_accept(config.hint_auto_accept);
        assert_eq!(selector.press(Input::Letter(0, Mods::NONE)), Step::Typing);
        let scene = Scene {
            targets: &targets,
            holding: false,
            skipping: true,
        };
        let frame = frame(&selector, &config, &scene, &Said::Nothing);
        assert_eq!(frame.tags.len(), 1);
        assert_eq!((frame.tags[0].text.as_str(), frame.tags[0].typed), ("F", 1));
        assert_eq!(frame.tags[0].target, Some(targets[0].hit));
    }

    #[test]
    fn the_box_says_no_hints_and_the_second_line_a_miss_or_every_key() {
        let config = Config::parse("", &crate::keys::Layout::named("us", "")).unwrap();
        let selector = Selector::new(0, config.alphabet.len(), Action::Left);
        let targets = three_buttons();
        let scene = |targets| Scene {
            targets,
            holding: false,
            skipping: true,
        };
        let status = |targets, said: &Said| frame(&selector, &config, &scene(targets), said).status;
        let info = |targets, said: &Said| status(targets, said).info;
        let empty = status(&[], &Said::Nothing);
        assert_eq!(empty.line().unwrap().0, crate::status::NO_HINTS);
        assert_eq!(empty.info, None, "said in the box, not beside it");
        assert_eq!(
            status(&targets, &Said::Nothing).line().unwrap().0,
            crate::status::HINTS
        );
        assert_eq!(info(&targets, &Said::Nothing), None);
        let missed = Said::Missed("No matching hint".into());
        assert_eq!(
            info(&[], &missed),
            Some(Message::new(Notice::NoMatch, "No matching hint")),
        );
        let help = info(&targets, &Said::Help).unwrap();
        assert_eq!(help.kind, Notice::Help);
        assert!(help.text.contains("Close\tEsc"), "{}", help.text);
    }
}

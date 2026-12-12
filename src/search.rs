//! Text mode, what `wayhint` opens in by default (`[input] start`): typing
//! finds text on screen, and Enter acts on the current match. The glue
//! between `overlay` (keys and pixels), `text` (what the keys find) and the
//! apps ([`Source`]), as `pick` is for tags.
//!
//! ```text
//! wayhint -> text read -> keys: query edits, Tab, arrows
//!                                |
//!                 a new current match: the pointer goes to it if
//!                   [pointer] move_on_select is true
//!                 an arrow: selects the nearest match in that direction,
//!                   or moves the pointer with no query or no match
//!                 nothing typed or armed: Enter acts at the pointer, the
//!                   help key lists the keys, and the windows are scanned
//!                   again every [scan] refresh_ms
//!                 Backspace: takes back the last character, or a verb
//!                   typed after it
//!                 close key: leave wayhint, or cancel a drag
//!                 a capital or named verb key any time, or a symbol one
//!                   before any text: armed; a leading symbol also
//!                   matches literally, with the default action
//!                 any other shifted letter: types nothing, shakes the box
//!                 the settings key with nothing typed: leave, and open
//!                   the settings window
//!                 Enter: the armed verb (or the default) on the current match
//!                 one match left (with [words] auto_accept): as Enter
//!                 Tab with nothing typed: over to hint mode (`pick.rs`)
//!                 text that matches nothing: kept to edit, and named
//! ```
//!
//! Find mode shows no tags: every key is text. A control with nothing to
//! type, an unnamed icon or a window read from pixels, is one Tab away, in
//! hint mode, where every key is a tag letter. Neither mode has to guess
//! which of the two a key meant.
//!
//! The text is read as text mode starts, and again with each refresh
//! while nothing is typed, kept if it and the windows are as they were:
//! the first key freezes what was read. Where a match is, the app is asked only for matches it
//! wasn't asked about before, and only once the keys typed so far are all
//! in. The match is checked again before acting on it (see `run.rs`).

use std::time::{Duration, Instant};

use anyhow::{Result, bail};

use crate::{
    action::{Act, Action, Mods},
    config::{Config, TextCursor},
    desktop,
    geometry::{Point, Rect},
    keys::KeyCode,
    overlay::{DragStart, Event, Frame, Highlight, Overlay},
    pick::{self, Mouse, Pick, Source},
    selection::{self, Selector},
    snapshot::{Snapshot, Target},
    status::{Message, Status},
    style::{Notice, StartMark},
    text::{Check, Place, Search, Span, Text},
};

/// How many characters `[words] auto_accept` waits for before acting on
/// the only match: fewer match too much by chance.
pub const UNIQUE: usize = 3;

/// What a query that finds nothing says where the input box can't mark
/// it (`[input] visible = false`), and to a listening bar.
const NO_MATCH: &str = "No match";

/// A match chosen with Enter: what to do, the target it makes, and what its
/// text must still read for the run to act on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chosen {
    /// The text's object, its box and where the match shows: clicked at the
    /// configured cursor position, and re-checked as a tag's target.
    /// A terminal's text has no object: its window is re-checked, as for a
    /// tag found in pixels.
    pub target: Target,
    pub act: Act,
    /// The arrows moved the pointer off the match: the click goes where
    /// the pointer is, the match still re-checked.
    pub aimed: bool,
    /// What the match must still read. `None` for a text that is a name:
    /// the re-check reads the name anyway.
    pub check: Option<Check>,
}

/// Text mode as it stands: what was read, typed and armed, and what the
/// info line says.
#[allow(clippy::struct_excessive_bools)] // independent states of one text mode
struct Typing {
    search: Search,
    /// The verb typed so far, on a copy of the pick's selector: Tab hands
    /// it on to hint mode.
    command: Selector,
    /// The command before a leading symbol: literal matches ignore that verb.
    literal: Option<Selector>,
    /// The command and its literal reading before a verb typed after
    /// text, while nothing was typed since: Backspace takes it back.
    unarm: Option<(Selector, Option<Selector>)>,
    /// The query changed since the matches were found.
    stale: bool,
    /// The help key has every key listed under the input box.
    help: bool,
    /// Where a drag's button went down, while it's held: the input box
    /// says `Drop`, and the match picked is where it drops.
    anchor: Option<DragStart>,
    /// The last followed match (its text and where it starts) and its
    /// action point, and whether the arrows moved the pointer since.
    jumped: Option<((usize, u32), Point)>,
    aimed: bool,
    /// A scroll moved the page under the tags and marks, so they're
    /// hidden until the next refresh.
    scrolled: bool,
}

impl Typing {
    /// Where a held drag's button went down.
    fn at(&self) -> Option<Point> {
        self.anchor.map(|anchor| anchor.at)
    }

    /// What find mode shows, retaining both readings of a leading symbol.
    fn arm(&mut self, action: Action, mods: Mods, symbol: Option<char>) {
        self.unarm = None;
        if let Some(symbol) = symbol {
            self.literal = Some(self.command.clone());
            self.search.push_verb(symbol);
            self.stale = true;
        } else {
            if !self.search.query().is_empty() {
                self.unarm = Some((self.command.clone(), self.literal.clone()));
            }
            if let Some(literal) = &mut self.literal {
                literal.press(selection::Input::Verb(action, mods));
            }
        }
        self.command.press(selection::Input::Verb(action, mods));
    }

    /// Adds a character to the query.
    fn push(&mut self, c: char) {
        self.unarm = None;
        self.search.push(c);
    }

    /// The selected match decides whether the leading symbol is a verb.
    fn selected_command(&self) -> &Selector {
        if !self.stale && self.search.current().is_some_and(|found| !found.verb) {
            self.literal.as_ref().unwrap_or(&self.command)
        } else {
            &self.command
        }
    }

    /// Removes the last character, restoring the command before a leading
    /// symbol, or the verb typed after it. Whether the query changed.
    fn backspace(&mut self) -> bool {
        if let Some((command, literal)) = self.unarm.take() {
            self.command = command;
            self.literal = literal;
            false
        } else if self.search.pop() {
            if self.search.query().is_empty()
                && let Some(literal) = self.literal.take()
            {
                self.command = literal;
            }
            true
        } else {
            self.command.press(selection::Input::Backspace);
            false
        }
    }

    /// Takes back the character just typed if it left no match, and
    /// `find`s the matches again: `[words] drop_no_match`. Whether it did.
    fn drop_miss(&mut self, find: &mut dyn FnMut(&mut Search)) -> bool {
        if !self.search.matches().is_empty() {
            return false;
        }
        self.backspace();
        find(&mut self.search);
        true
    }

    /// Whether nothing is typed or armed: Enter acts at the pointer, the
    /// help key lists the keys, and the windows are scanned again.
    fn idle(&self) -> bool {
        self.search.query().is_empty() && self.command.armed().is_none()
    }

    /// Resolves queued edits before routing an arrow to matches or the pointer.
    fn navigate(&mut self, direction: Point, shown: &Snapshot, source: &mut dyn Source) -> bool {
        if self.stale {
            find(&mut self.search, shown, source);
            self.stale = false;
        }
        if !self.search.navigate(direction) {
            return false;
        }
        if self.aimed {
            self.jumped = None;
            self.aimed = false;
        }
        true
    }

    /// Follow the current match, moving the pointer if configured. The
    /// same match keeps any manual pointer aim until selection changes.
    fn follow(&mut self, mouse: &mut dyn Mouse, shown: &Snapshot, config: &Config) -> Result<()> {
        if self.stale {
            return Ok(());
        }
        let Some(found) = self.search.current() else {
            return Ok(());
        };
        let action = self.selected_command().act(Mods::NONE).action;
        let cursor = edge(&self.search, config.text_cursor, action, self.at());
        let Some((_, at)) = spot(&self.search, shown, cursor) else {
            return Ok(());
        };
        let id = (found.span.text, found.span.start);
        let aimed = self.aimed;
        let keep = self
            .jumped
            .is_some_and(|(was, point)| was == id && (aimed || point == at));
        if !keep {
            if config.move_on_select {
                mouse.move_to(at)?;
            }
            (self.jumped, self.aimed) = (Some((id, at)), false);
        }
        Ok(())
    }

    /// What find mode shows: [`frame`], with the help or a query that
    /// found nothing under the box.
    fn draw(&self, config: &Config) -> Frame {
        let info = if self.help && self.anchor.is_some() {
            Some(config.verbs.drag_legend(true, config.hint_auto_accept))
        } else if self.help {
            Some(config.verbs.text_legend())
        } else if config.info.no_match
            && !self.stale
            && !self.search.query().is_empty()
            && self.search.matches().is_empty()
        {
            Some(Message::new(Notice::NoMatch, NO_MATCH))
        } else {
            None
        };
        let verb = self.selected_command().armed().map(Action::name);
        Frame {
            aimed: self.aimed && self.anchor.is_some(),
            ..frame(
                Some(&self.search),
                self.stale,
                verb,
                self.anchor.is_some(),
                config.verbs.help_label(),
                info,
            )
        }
    }

    /// What a refresh shows: [`Self::draw`], with the current match
    /// carried by its text rather than moved by a key.
    fn refreshed(&self, config: &Config) -> Frame {
        Frame {
            refresh: true,
            ..self.draw(config)
        }
    }

    /// Scans the windows and reads their text again, and if either
    /// changed, finds what's typed in it again and draws that. Whether
    /// they changed; `None` from a source that never does.
    fn refresh(
        &mut self,
        overlay: &mut Overlay,
        shown: &mut Snapshot,
        source: &mut dyn Source,
        config: &Config,
    ) -> Result<Option<bool>> {
        // The spinner only while a scroll has the matches hidden: as in
        // hint mode, a background refresh says nothing.
        let scrolled = std::mem::take(&mut self.scrolled);
        let slow = scrolled.then(|| self.draw(config).bare());
        let fresh = source.rescan(&mut pick::keep_drawn(overlay, slow))?;
        let Some(mut fresh) = fresh else {
            return Ok(None);
        };
        fresh.merge_nearby(config.merge_distance);
        // The text is read every round too: a terminal or a label can
        // change what it says with nothing on screen moving.
        let texts = source.read_text(&fresh);
        let changed = fresh.targets != shown.targets
            || fresh.obstacles != shown.obstacles
            || fresh.texts != shown.texts
            || texts != self.search.texts();
        if !changed {
            if scrolled {
                overlay.update(&self.refreshed(config))?;
            }
            return Ok(Some(false));
        }
        *shown = fresh;
        overlay.set_layout(shown);
        // The query goes on over the new text, and the match that was
        // current stays so where it still shows, even moved: the pointer
        // waits for the next key, not chasing a terminal's output.
        let was = self
            .search
            .current()
            .map(|found| (found.span.text, found.span.start));
        let anchor = self.search.anchor();
        let mut search = read(texts, shown, source, config);
        search.retype(&self.search);
        if !search.query().is_empty() {
            find(&mut search, shown, source);
            if let Some(anchor) = &anchor {
                search.keep(anchor);
            }
        }
        self.search = search;
        self.stale = false;
        if let Some(((id, at), found)) = self.jumped.zip(self.search.current())
            && Some(id) == was
        {
            self.jumped = Some(((found.span.text, found.span.start), at));
        }
        overlay.update(&self.refreshed(config))?;
        Ok(Some(true))
    }
}

/// Text mode, until a match or a tag is chosen or the close key leaves.
/// `selector` holds the verb from `--verb`, if any. A verb typed here
/// comes first, before the text: a capital or a symbol, or a named key at
/// any point. Lower-case letters and digits always go into the query.
/// A leading symbol also stays in the query: literal matches ignore its verb.
/// While a drag keeps a button down (`anchor`), the match picked is where
/// it drops, a verb shakes the box, and the close key cancels. A refresh may change `shown`, which ends as the snapshot
/// the pick was made in.
///
/// The pointer goes to the current match each time another one becomes
/// current, a typed character, a label, Tab or an arrow away. With no query,
/// just a verb or no match, arrows move the pointer, faster when held.
pub fn search(
    overlay: &mut Overlay,
    shown: &mut Snapshot,
    selector: &Selector,
    anchor: Option<DragStart>,
    mouse: &mut dyn Mouse,
    source: &mut dyn Source,
    config: &Config,
) -> Result<Pick> {
    if let Err(e) = overlay.start_typing() {
        desktop::warn(&format!("wayhint: no find mode: {e:#}"));
        return Ok(Pick::Leave);
    }
    let result = keys(overlay, shown, selector, anchor, mouse, source, config);
    overlay.stop_typing();
    result
}

/// Text mode's keys, with the overlay typing.
#[allow(clippy::too_many_lines)] // one loop over the keys: its arms read best together
fn keys(
    overlay: &mut Overlay,
    shown: &mut Snapshot,
    selector: &Selector,
    anchor: Option<DragStart>,
    mouse: &mut dyn Mouse,
    source: &mut dyn Source,
    config: &Config,
) -> Result<Pick> {
    let cursor = config.text_cursor;
    // Only the box shows while the text is read, and it opens the keys.
    // Never an empty frame first: the box would blink on each Tab or
    // workspace switch.
    let verb = selector.armed().map(Action::name);
    overlay.show(&frame(
        None,
        false,
        verb,
        anchor.is_some(),
        config.verbs.help_label(),
        None,
    ))?;
    let search = read(source.read_text(shown), shown, source, config);
    let mut now = Typing {
        search,
        command: selector.clone(),
        literal: None,
        unarm: None,
        stale: false,
        help: false,
        anchor,
        jumped: None,
        aimed: false,
        scrolled: false,
    };
    overlay.update(&now.draw(config))?;
    // When the windows are next scanned again, as the tags' are, and
    // further apart while nothing changes (see `pick::slower`).
    let mut every = config.refresh;
    let next = |every: Option<Duration>| every.map(|every| Instant::now() + every);
    let mut due = next(every);
    loop {
        let Some(event) = overlay.next_event(due)? else {
            let at = Instant::now();
            if due.is_some_and(|due| due <= at) {
                // A scan holds up the keys, so none while an arrow or a
                // scroll key is held: the pointer would freeze mid-move.
                // It goes ahead once the key is let go.
                if overlay.holding() {
                    due = Some(at + pick::HELD_RECHECK);
                    continue;
                }
                every = match now.refresh(overlay, shown, source, config)? {
                    None => None,
                    Some(false) => every.map(pick::slower),
                    Some(true) => config.refresh,
                };
                due = next(every);
            }
            continue;
        };
        let (key, mods, typed) = match event {
            Event::Escape => (
                crate::keys::Key {
                    code: KeyCode::ESC,
                    shift: false,
                },
                Mods::NONE,
                None,
            ),
            Event::Typed(key, mods, typed) => (key, mods, typed),
            // Enter, on its release.
            Event::Key(key, mods) => (key, mods, None),
            Event::Held(direction, ticks) => {
                let (stale, was_aimed) = (now.stale, now.aimed);
                let matched = now.navigate(direction, shown, source);
                if matched {
                    now.follow(mouse, shown, config)?;
                } else {
                    mouse.move_by(
                        pick::held_arrow(direction, ticks, config),
                        &mut overlay.motion(),
                    )?;
                    now.aimed = true;
                }
                // A drag's hand goes back to its start once the arrows aim.
                if matched || stale || (now.anchor.is_some() && !was_aimed) {
                    overlay.update(&now.draw(config))?;
                }
                continue;
            }
            Event::Wheel(key, mods) => {
                if now.scrolled && pick::wheel(key, mods, config, mouse)? {
                    due = Some(pick::after_scroll(config));
                }
                continue;
            }
            Event::Interrupted | Event::Closed | Event::KeyboardLost => {
                return Ok(Pick::Leave);
            }
            Event::Monitors => bail!("the monitors changed; run wayhint again"),
            Event::Workspace => return Ok(Pick::Rescan),
            Event::Clicked => return Ok(Pick::Clicked),
            Event::Settings => return Ok(Pick::Reopen),
        };
        if config.verbs.is_close(key) {
            return Ok(if anchor.is_some() {
                Pick::Cancel
            } else {
                Pick::Leave
            });
        }
        if let Some(by) = pick::arrow(key.code, config) {
            let (stale, was_aimed) = (now.stale, now.aimed);
            let matched = now.navigate(by, shown, source);
            if matched {
                now.follow(mouse, shown, config)?;
            } else {
                mouse.move_by(by, &mut overlay.motion())?;
                now.aimed = true;
            }
            // A drag's hand goes back to its start once the arrows aim.
            if matched || stale || (now.anchor.is_some() && !was_aimed) {
                overlay.update(&now.draw(config))?;
            }
            continue;
        }
        if config.verbs.is_repeat(key) && now.search.query().is_empty() {
            return Ok(Pick::Repeat);
        }
        let action = config.verbs.action_of(key);
        let help = config.verbs.is_help(key);
        // A key that types nothing and means nothing here (a modifier on
        // its own) leaves the info line as it is.
        let built_in = matches!(key.code, KeyCode::BACKSPACE | KeyCode::ENTER | KeyCode::TAB);
        let settings = config.verbs.is_settings(key);
        let lines = config.verbs.is_lines(key);
        if typed.is_none() && action.is_none() && !help && !settings && !lines && !built_in {
            continue;
        }
        // The help key, with nothing typed, lists every key until the next.
        if help && now.idle() {
            now.help = !now.help;
            overlay.update(&now.draw(config))?;
            continue;
        }
        if settings && now.idle() {
            return Ok(Pick::Settings);
        }
        // The lines key with nothing typed or held: line mode.
        if lines {
            if now.idle() && anchor.is_none() {
                return Ok(Pick::LineMode);
            }
            overlay.shake()?;
            continue;
        }
        // Backspace with nothing to take back shakes the box: no.
        if key.code == KeyCode::BACKSPACE && now.idle() {
            overlay.shake()?;
            continue;
        }
        // Shift is for actions: a shifted letter that names none types
        // nothing. Caps Lock alone isn't Shift, and still searches.
        if key.shift && action.is_none() && typed.is_some_and(char::is_alphabetic) {
            overlay.shake()?;
            continue;
        }
        now.help = false;
        // Named keys and capitals arm a verb anywhere in the query: case
        // doesn't search. A symbol arms only before any text, and stays
        // searchable: the chosen match decides which reading applies.
        let mut symbol = false;
        if let Some(action) = action
            && (crate::keys::name_of(key.code).is_some()
                || typed.is_some_and(char::is_uppercase)
                || now.search.query().is_empty() && typed.is_some_and(|c| !c.is_alphanumeric()))
        {
            let prefix = typed.filter(|c| {
                !c.is_alphanumeric()
                    && !c.is_whitespace()
                    && !c.is_control()
                    && !mods.ctrl
                    && !mods.alt
                    && crate::keys::name_of(key.code).is_none()
            });
            if action.scrolls() && prefix.is_none() {
                // What's typed would match text scrolled away, and a
                // zoom needs the virtual keyboard: both start over.
                if !mods.is_empty() || !now.idle() {
                    return Ok(Pick::Scroll {
                        act: Act { action, mods },
                    });
                }
                if pick::scroll(action, config, mouse, source)? {
                    overlay.update(&now.draw(config).bare())?;
                    now.scrolled = true;
                    due = Some(pick::after_scroll(config));
                    every = config.refresh;
                }
                continue;
            }
            // A drag's next pick is its drop: no verb to arm, so a
            // verb's key shakes the box, and a symbol is only text.
            if anchor.is_none() {
                now.arm(action, mods, prefix);
                symbol = prefix.is_some();
                if !symbol {
                    overlay.update(&now.draw(config))?;
                    continue;
                }
            } else if prefix.is_none() {
                overlay.shake()?;
                continue;
            }
        }
        // Tab with nothing typed: hint mode, the verb going along.
        if key.code == KeyCode::TAB && now.search.query().is_empty() {
            return Ok(Pick::Switch {
                verb: now.command.armed(),
            });
        }
        let edit = if symbol {
            true
        } else {
            match key.code {
                // Backspace takes back the last character; with nothing
                // typed, the verb.
                KeyCode::BACKSPACE => now.backspace(),
                KeyCode::ENTER | KeyCode::TAB => false,
                // Ctrl and Alt type nothing; AltGr isn't Alt.
                _ => match typed {
                    Some(c) if !mods.ctrl && !mods.alt => {
                        now.push(c);
                        true
                    }
                    _ => continue,
                },
            }
        };
        now.stale |= edit;
        // Every key typed so far first: fast typing asks the apps once.
        // A key that moves through the matches needs them found, and so
        // does each key `[words] drop_no_match` may take back.
        let typing = edit && key.code != KeyCode::BACKSPACE;
        let dropping = config.text_drop_no_match && typing;
        if now.stale && (!edit || dropping || !overlay.has_events()?) {
            find(&mut now.search, shown, source);
            now.stale = false;
            // The character that left no match goes again, with a shake:
            // the box keeps what still finds something.
            if dropping && now.drop_miss(&mut |search| find(search, shown, source)) {
                overlay.shake()?;
            }
            // Typed into one match, not backed into it. An Enter that
            // comes after the typing acts below, with its own Ctrl and
            // Alt.
            if config.text_auto_accept
                && typing
                && unique(&now.search)
                && let Some(chosen) = choose(
                    &now.search,
                    shown,
                    now.selected_command().act(Mods::NONE),
                    cursor,
                    now.at(),
                    false,
                )
            {
                return Ok(Pick::Text(Box::new(chosen)));
            }
        }
        match key.code {
            KeyCode::ENTER => {
                // Nothing typed: at the pointer, as Enter is with the tags.
                if now.search.verb_query().is_empty() && now.search.current().is_none() {
                    let act = now.command.act(mods);
                    return Ok(Pick::Here { act });
                }
                let act = now.selected_command().act(mods);
                if let Some(chosen) = choose(&now.search, shown, act, cursor, now.at(), now.aimed) {
                    return Ok(Pick::Text(Box::new(chosen)));
                }
            }
            KeyCode::TAB if !key.shift => now.search.next(),
            KeyCode::TAB => now.search.previous(),
            _ => {}
        }
        now.follow(mouse, shown, config)?;
        overlay.update(&now.draw(config))?;
    }
}

/// Whether the query is long enough, `UNIQUE` characters, and has just one
/// match.
fn unique(search: &Search) -> bool {
    let query = if search.current().is_some_and(|found| found.verb) {
        search.verb_query()
    } else {
        search.query()
    };
    query.chars().count() >= UNIQUE && search.matches().len() == 1
}

/// The windows' `texts`, read from `shown`, and with `[words.first_character]`,
/// where each eligible start's first letter shows, asked of the apps now: the first
/// letter typed then asks nothing. A text read from a name has no letters
/// to ask about.
fn read(texts: Vec<Text>, shown: &Snapshot, source: &mut dyn Source, config: &Config) -> Search {
    let mut search = Search::with_start(texts, config.text_match_start);
    if config.marks.starts.mark == StartMark::Off {
        return search;
    }
    let spans: Vec<Span> = search
        .word_starts()
        .into_iter()
        .filter(|span| match search.texts()[span.text].place {
            Place::Object(index) => !shown.texts[index].named,
            Place::Cells(_) => true,
        })
        .collect();
    let boxes = source.locate(shown, search.texts(), &spans);
    search.located(&spans, boxes);
    search.mark_starts(&spans, &|window, at| source.shows(shown, window, at));
    search
}

/// Finds the query's matches: asks the apps where the new ones are, then
/// keeps those that show.
fn find(search: &mut Search, shown: &Snapshot, source: &mut dyn Source) {
    let wanted = search.wanted();
    if !wanted.is_empty() {
        let boxes = source.locate(shown, search.texts(), &wanted);
        search.located(&wanted, boxes);
    }
    search.update(&|window, at| source.shows(shown, window, at));
}

/// Where on the current match the pointer goes: `[words] cursor`, but a
/// drag starts at the match's start, so a selection takes the whole word,
/// and drops at its end, or at its start for a match before the `anchor`,
/// where the drag went down.
fn edge(search: &Search, cursor: TextCursor, action: Action, anchor: Option<Point>) -> TextCursor {
    match (anchor, search.current()) {
        (Some(anchor), Some(found)) if before(found.parts[0], anchor) => TextCursor::Start,
        (Some(_), _) => TextCursor::End,
        (None, _) if action == Action::Drag => TextCursor::Start,
        (None, _) => cursor,
    }
}

/// Whether `part`, a match's first line, starts before `at` in reading
/// order: on an earlier line, or left of it on the same one.
fn before(part: Rect, at: Point) -> bool {
    if part.y <= at.y && at.y < part.bottom() {
        part.x < at.x
    } else {
        part.bottom() <= at.y
    }
}

/// The current match's box and click point: a named button's center, or
/// `cursor` on a text's first line (its last for `End`).
fn spot(search: &Search, shown: &Snapshot, cursor: TextCursor) -> Option<(Rect, Point)> {
    let found = search.current()?;
    let text = &search.texts()[found.span.text];
    let cursor = match text.place {
        Place::Object(index) if shown.texts[index].button.is_some() => TextCursor::Center,
        _ => cursor,
    };
    let part = match cursor {
        TextCursor::Start | TextCursor::Center => found.parts[0],
        TextCursor::End => *found.parts.last()?,
    };
    let x = match cursor {
        TextCursor::Start => part.x,
        TextCursor::Center => part.center().x,
        TextCursor::End => part.right() - 1,
    };
    Some((part, Point::new(x, part.center().y)))
}

/// The current match as a command: the text's object as the target, and
/// the text to read again, its point at the [`edge`] `cursor` and
/// `anchor` give. `aimed` when the arrows moved the pointer off it.
fn choose(
    search: &Search,
    shown: &Snapshot,
    act: Act,
    cursor: TextCursor,
    anchor: Option<Point>,
    aimed: bool,
) -> Option<Chosen> {
    let found = search.current()?;
    let text = &search.texts()[found.span.text];
    let cursor = edge(search, cursor, act.action, anchor);
    let (part, hit) = spot(search, shown, cursor)?;
    // The character before the match too, where it was read: one typed
    // there since would leave the match inside a word.
    let (start, end) = (found.span.start, found.span.end);
    let from = if start > text.start { start - 1 } else { start };
    let check = Check {
        place: text.place.clone(),
        start: from,
        end,
        text: text.chars(from, end),
        whole: found.whole,
    };
    let (object, role, editable, clips, check) = match text.place {
        Place::Object(index) => {
            let source = &shown.texts[index];
            let check = (!source.named).then_some(check);
            let object = Some(source.object.clone());
            (
                object,
                source.role.clone(),
                source.editable,
                source.clips.clone(),
                check,
            )
        }
        Place::Cells(_) => (None, "terminal".into(), false, Vec::new(), Some(check)),
    };
    Some(Chosen {
        target: Target {
            object,
            window: text.window,
            rect: text.rect,
            visible: part,
            hit,
            role,
            name: text.name.clone(),
            editable,
            clips,
            opens: Vec::new(),
        },
        act,
        aimed,
        check,
    })
}

/// What text mode shows: every match's lines, the current one's marked,
/// and the input box; with no query, each word's first letter marked if
/// `[words.first_character]` says. `search` is `None` while the text is being read, and
/// `stale` while the query's matches are being found: the info line says so,
/// and nothing is marked. The box names the armed
/// `verb`, or `Drop` while `holding`, dimmed, before the query; with no
/// query or verb yet, it names find mode and the `help` key, dimmed too.
/// `info` reports no match, marked in the box in place of the match
/// count, or lists the keys.
fn frame(
    search: Option<&Search>,
    stale: bool,
    verb: Option<&'static str>,
    holding: bool,
    help: Option<&str>,
    info: Option<Message>,
) -> Frame {
    let mut status = Status::text(
        verb,
        holding,
        search.map(Search::query),
        search.filter(|_| !stale).map(Search::position),
    )
    .offering_help(help);
    status.info = info.or(status.info);
    let search = search.filter(|_| !stale);
    let current = search.and_then(Search::current).map(|m| m.span);
    let highlights = search
        .map(|search| {
            search
                .matches()
                .iter()
                .flat_map(|m| {
                    let current = Some(m.span) == current;
                    m.parts.iter().map(move |&rect| Highlight { rect, current })
                })
                .collect()
        })
        .unwrap_or_default();
    // The words' first letters, until a query's matches take over.
    let starts = search
        .filter(|search| search.query().is_empty())
        .map(|search| search.starts().to_vec())
        .unwrap_or_default();
    Frame {
        highlights,
        starts,
        status,
        ..Frame::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::Text;

    fn search(contents: &[&str]) -> Search {
        let texts = contents
            .iter()
            .zip(0..)
            .map(|(content, row)| Text {
                place: crate::text::Place::Object(0),
                window: 0,
                name: String::new(),
                rect: Rect::new(0, row * 20, 300, 20),
                area: Rect::new(0, 0, 1000, 1000),
                start: 0,
                content: (*content).into(),
            })
            .collect();
        Search::new(texts)
    }

    /// Types `query` and places each match on its text's row, 10 px a
    /// character.
    fn typed(search: &mut Search, query: &str) {
        query.chars().for_each(|c| search.push(c));
        let wanted = search.wanted();
        #[allow(clippy::cast_possible_wrap)]
        let boxes = wanted
            .iter()
            .map(|s| {
                let y = search.texts()[s.text].rect.y;
                let x = s.start as i32 * 10;
                vec![Rect::new(x, y, (s.end - s.start) as i32 * 10, 20)]
            })
            .map(Some)
            .collect();
        search.located(&wanted, boxes);
        search.update(&|_, _: Point| true);
    }

    fn frame(search: Option<&Search>, stale: bool, verb: Option<&'static str>) -> Frame {
        super::frame(search, stale, verb, false, None, None)
    }

    #[test]
    fn a_drag_starts_at_a_matchs_start_and_drops_at_its_end() {
        let lines = ["the quick fox", "lazy dog"];
        let found = |query| {
            let mut found = search(&lines);
            typed(&mut found, query);
            found
        };
        let (center, left, drag) = (TextCursor::Center, Action::Left, Action::Drag);
        let quick = found("quick");
        assert_eq!(
            edge(&quick, center, left, None),
            center,
            "no drag: [words] cursor"
        );
        assert_eq!(
            edge(&quick, center, drag, None),
            TextCursor::Start,
            "a drag takes the whole first word"
        );
        // Down on the start of "quick", at 40 px on the first line.
        let anchor = Some(Point::new(40, 10));
        assert_eq!(
            edge(&quick, center, left, anchor),
            TextCursor::End,
            "its own match: the word alone"
        );
        assert_eq!(edge(&found("fox"), center, left, anchor), TextCursor::End);
        assert_eq!(
            edge(&found("dog"), center, left, anchor),
            TextCursor::End,
            "a later line"
        );
        assert_eq!(
            edge(&found("the"), center, left, anchor),
            TextCursor::Start,
            "earlier on the same line: backwards"
        );
        let below = Some(Point::new(0, 30));
        assert_eq!(
            edge(&quick, center, left, below),
            TextCursor::Start,
            "an earlier line"
        );
    }

    #[test]
    fn one_match_is_unique_once_the_query_is_long_enough() {
        let texts = ["contact", "falcon", "context"];
        let mut found = search(&texts);
        typed(&mut found, "fa");
        assert_eq!(found.matches().len(), 1);
        assert!(!unique(&found), "two characters match too much by chance");
        typed(&mut found, "l");
        assert!(unique(&found), "falcon, after three");
        let mut found = search(&texts);
        typed(&mut found, "con");
        assert!(!unique(&found), "three matches");
        typed(&mut found, "ta");
        assert!(unique(&found), "contact alone");
    }

    #[test]
    fn the_tags_go_and_the_pill_says_what_is_typed() {
        let loading = frame(None, false, None);
        assert!(loading.tags.is_empty(), "target tags are hidden");
        assert_eq!(
            loading.status.line().unwrap().0,
            crate::status::FIND,
            "the box names the mode before anything is typed"
        );
        let mut found = search(&["contact", "control"]);
        let pill = |found: &Search, stale| {
            frame(Some(found), stale, Some("double"))
                .status
                .line()
                .unwrap()
        };
        assert_eq!(pill(&found, false).0, "Double ");
        assert_eq!(pill(&found, false).1, "Double ".len(), "the verb is dimmed");
        typed(&mut found, "con");
        assert_eq!(pill(&found, false).0, "Double con");
        assert_eq!(pill(&found, false).1, "Double ".len(), "the verb is dimmed");
        assert_eq!(
            pill(&found, true).0,
            "Double con",
            "count stays off the input line"
        );
        let counted = frame(Some(&found), false, None).status;
        assert_eq!(counted.count().as_deref(), Some("1 of 2"));
        assert_eq!(counted.info, None, "the count goes in the box");
        for kind in [Notice::Help, Notice::NoMatch] {
            let message = Message::new(kind, "message");
            let shown = super::frame(
                Some(&found),
                false,
                None,
                false,
                None,
                Some(message.clone()),
            );
            assert_eq!(
                shown.status.info,
                Some(message),
                "messages take priority over counts"
            );
        }
    }

    #[test]
    fn every_match_is_highlighted_and_the_current_one_marked() {
        let mut found = search(&["contact", "control"]);
        typed(&mut found, "con");
        found.next();
        let shown = frame(Some(&found), false, None);
        let marks: Vec<(i32, bool)> = shown
            .highlights
            .iter()
            .map(|h| (h.rect.y, h.current))
            .collect();
        assert_eq!(marks, [(0, false), (20, true)]);
        assert!(
            frame(Some(&found), true, None).highlights.is_empty(),
            "stale: none"
        );
        while found.pop() {}
        found.update(&|_, _| true);
        let cleared = frame(Some(&found), false, None);
        assert!(
            cleared.highlights.is_empty(),
            "nothing typed, nothing marked"
        );
    }

    #[test]
    fn a_terminal_match_is_clicked_in_its_cells_and_read_again() {
        let cells = crate::text::Cells {
            pane: 3,
            window: Point::new(100, 0),
            first: Point::new(0, 0),
            cell: (10, 20),
            scale: (1, 1),
            at: (0..7).map(|col| (0, col, col + 1)).collect(),
        };
        let mut found = Search::new(vec![Text {
            rect: cells.whole(),
            place: Place::Cells(cells.clone()),
            window: 0,
            name: "fish".into(),
            area: Rect::new(0, 0, 1000, 1000),
            start: 0,
            content: "find me".into(),
        }]);
        "me".chars().for_each(|c| found.push(c));
        let wanted = found.wanted();
        let boxes = wanted
            .iter()
            .map(|s| cells.boxes(s.start, s.end))
            .map(Some)
            .collect();
        found.located(&wanted, boxes);
        found.update(&|_, _| true);
        let shown = Snapshot::build(1, 0, std::iter::empty());
        let act = Act {
            action: Action::Left,
            mods: crate::action::Mods::NONE,
        };
        for (cursor, x) in [
            (TextCursor::Start, 150),
            (TextCursor::Center, 160),
            (TextCursor::End, 169),
        ] {
            let chosen = choose(&found, &shown, act, cursor, None, false).expect("a match");
            assert_eq!(chosen.target.object, None, "nothing to ask: a pixel target");
            assert_eq!(chosen.target.role, "terminal");
            assert_eq!(chosen.target.hit, Point::new(x, 10));
            assert!(chosen.target.visible.contains(chosen.target.hit));
            let check = chosen.check.expect("read again before acting");
            // The space before it too: a letter there would put it inside a word.
            assert_eq!((check.start, check.end, check.text.as_str()), (4, 7, " me"));
            assert_eq!(check.place, Place::Cells(cells.clone()));
        }
    }

    #[test]
    fn an_icon_name_selects_and_acts_on_the_icon() {
        use crate::{
            desktop::tree::ObjectId,
            snapshot::{Button, TextSource},
        };

        let object = ObjectId {
            bus: ":1.42".into(),
            path: "/settings".into(),
        };
        let rect = Rect::new(10, 20, 24, 24);
        let mut shown = Snapshot::build(1, 0, std::iter::empty());
        shown.texts.push(TextSource {
            object: object.clone(),
            window: 0,
            role: "button".into(),
            editable: false,
            named: true,
            area: rect,
            clips: vec![],
            owner: Some(object.clone()),
            button: Some(Button { rect, letters: 8 }),
            menu: None,
        });
        let mut found = Search::new(vec![Text {
            place: Place::Object(0),
            window: 0,
            name: "Settings".into(),
            rect,
            area: rect,
            start: 0,
            content: "Settings".into(),
        }]);
        "set".chars().for_each(|c| found.push(c));
        let wanted = found.wanted();
        found.located(&wanted, vec![Some(vec![rect])]);
        found.update(&|_, _| true);
        let act = Act {
            action: Action::Right,
            mods: Mods::NONE,
        };
        for cursor in [TextCursor::Start, TextCursor::Center, TextCursor::End] {
            let chosen =
                choose(&found, &shown, act, cursor, None, false).expect("an icon name match");
            assert_eq!(chosen.target.object, Some(object.clone()));
            assert_eq!(chosen.target.visible, rect, "highlight the icon's box");
            assert_eq!(chosen.target.hit, rect.center(), "act on the icon's center");
            assert_eq!(chosen.target.name, "Settings", "recheck the icon's name");
            assert_eq!(chosen.act, act);
            assert!(
                chosen.check.is_none(),
                "no hidden character range to select or recheck"
            );
        }
    }

    #[test]
    fn text_cursor_uses_visible_line_edges_and_keeps_the_recheck() {
        use crate::{desktop::tree::ObjectId, snapshot::TextSource};

        let object = ObjectId {
            bus: ":1.42".into(),
            path: "/text".into(),
        };
        let area = Rect::new(-90, 0, 60, 40);
        let mut shown = Snapshot::build(1, 0, std::iter::empty());
        shown.texts.push(TextSource {
            object: object.clone(),
            window: 0,
            role: "text".into(),
            editable: true,
            named: false,
            area,
            clips: vec![object.clone()],
            owner: None,
            button: None,
            menu: None,
        });
        let mut found = Search::new(vec![Text {
            place: Place::Object(0),
            window: 0,
            name: "editor".into(),
            rect: Rect::new(-100, 0, 80, 40),
            area,
            start: 0,
            content: "save as".into(),
        }]);
        "save as".chars().for_each(|c| found.push(c));
        let wanted = found.wanted();
        found.located(
            &wanted,
            vec![Some(vec![
                Rect::new(-100, 0, 40, 20),
                Rect::new(-100, 20, 80, 20),
            ])],
        );
        found.update(&|_, _| true);
        let act = Act {
            action: Action::Right,
            mods: crate::action::Mods {
                ctrl: true,
                ..crate::action::Mods::NONE
            },
        };
        for (cursor, hit, visible) in [
            (
                TextCursor::Start,
                Point::new(-90, 10),
                Rect::new(-90, 0, 30, 20),
            ),
            (
                TextCursor::Center,
                Point::new(-75, 10),
                Rect::new(-90, 0, 30, 20),
            ),
            (
                TextCursor::End,
                Point::new(-31, 30),
                Rect::new(-90, 20, 60, 20),
            ),
        ] {
            let chosen = choose(&found, &shown, act, cursor, None, true).expect("a wrapped match");
            assert_eq!(chosen.target.hit, hit);
            assert_eq!(chosen.target.visible, visible);
            assert!(visible.contains(hit));
            assert_eq!(chosen.target.object, Some(object.clone()));
            assert_eq!(chosen.target.clips, std::slice::from_ref(&object));
            assert!(chosen.target.editable);
            assert_eq!(chosen.act, act, "keep the verb and modifiers");
            assert!(chosen.aimed, "the arrows moved the pointer off it");
            let check = chosen.check.expect("read the whole match again");
            assert_eq!(
                (check.start, check.end, check.text.as_str()),
                (0, 7, "save as")
            );
            assert_eq!(check.place, Place::Object(0));
        }
    }

    /// A Save button whose label was read, an icon button and a pixel tag,
    /// and the text read: `label`, the Save button's.
    fn buttons(label: &str) -> (Snapshot, Search) {
        use crate::{desktop::tree::ObjectId, snapshot::TextSource};

        let object = |path: &str| ObjectId {
            bus: ":1.1".into(),
            path: path.into(),
        };
        let target = |object, x| Target {
            object,
            window: 0,
            rect: Rect::new(x, 0, 20, 20),
            visible: Rect::new(x, 0, 20, 20),
            hit: Point::new(x + 10, 10),
            role: "push button".into(),
            name: String::new(),
            editable: false,
            clips: Vec::new(),
            opens: Vec::new(),
        };
        let mut shown = Snapshot::build(1, 0, std::iter::empty());
        shown.targets = vec![
            target(Some(object("/save")), 0),
            target(Some(object("/menu")), 30),
            target(None, 60),
        ];
        shown.texts.push(TextSource {
            object: object("/save/label"),
            window: 0,
            role: "label".into(),
            editable: false,
            named: true,
            area: Rect::new(0, 0, 1000, 1000),
            clips: Vec::new(),
            owner: Some(object("/save")),
            button: None,
            menu: None,
        });
        let found = Search::new(vec![Text {
            place: Place::Object(0),
            window: 0,
            name: label.into(),
            rect: Rect::new(0, 0, 20, 20),
            area: Rect::new(0, 0, 1000, 1000),
            start: 0,
            content: label.into(),
        }]);
        (shown, found)
    }

    fn config(text: &str) -> Config {
        let layout = crate::keys::Layout::named("us", "");
        Config::parse(&format!("[keys]\nalphabet = \"asdf\"\n{text}"), &layout).unwrap()
    }

    fn typing(label: &str, default: Action) -> (Snapshot, Typing) {
        let (shown, found) = buttons(label);
        let mut texts = found.texts().to_vec();
        texts[0].rect.w = 300;
        let search = Search::new(texts);
        let config = config("");
        let now = Typing {
            search,
            command: Selector::new(shown.targets.len(), config.alphabet.len(), default),
            literal: None,
            unarm: None,
            stale: false,
            help: false,
            anchor: None,
            jumped: None,
            aimed: false,
            scrolled: false,
        };
        (shown, now)
    }

    #[test]
    fn a_held_drag_is_aimed_once_the_arrows_move_the_pointer() {
        let config = config("");
        let (_, mut now) = typing("save", Action::Left);
        now.aimed = true;
        assert!(!now.draw(&config).aimed, "no drag held");
        now.anchor = Some(DragStart {
            at: Point::new(10, 10),
            target: None,
        });
        now.aimed = false;
        assert!(!now.draw(&config).aimed, "Enter drops on the match");
        now.aimed = true;
        assert!(now.draw(&config).aimed);
    }

    #[test]
    fn a_character_that_leaves_no_match_is_taken_back() {
        let (_, mut now) = typing("save", Action::Left);
        typed(&mut now.search, "sa");
        assert!(
            !now.drop_miss(&mut |search| typed(search, "")),
            "it matches"
        );
        assert_eq!(now.search.query(), "sa");
        typed(&mut now.search, "x");
        assert!(now.drop_miss(&mut |search| typed(search, "")));
        assert_eq!(now.search.query(), "sa", "the x goes");
        assert_eq!(now.search.matches().len(), 1, "and the match is back");
    }

    #[test]
    fn no_match_message_follows_the_query_until_it_is_corrected() {
        let (_, mut now) = typing("save", Action::Left);
        let mut config = config("");
        typed(&mut now.search, "sxyz");
        let message = Some(Message::new(Notice::NoMatch, NO_MATCH));
        assert_eq!(now.draw(&config).status.info, message);

        assert!(now.backspace());
        typed(&mut now.search, "");
        assert_eq!(now.draw(&config).status.info, message);
        assert!(now.backspace());
        assert!(now.backspace());
        typed(&mut now.search, "");
        let corrected = now.draw(&config).status;
        assert_eq!(corrected.info, None);
        assert_eq!(corrected.count().as_deref(), Some("1 of 1"));
        assert!(now.backspace());
        typed(&mut now.search, "");
        assert_eq!(now.draw(&config).status.info, None);

        typed(&mut now.search, "x");
        now.stale = true;
        assert_eq!(now.draw(&config).status.info, None, "still finding matches");
        now.stale = false;
        assert_eq!(now.draw(&config).status.info, message);
        config.info.no_match = false;
        assert_eq!(
            now.draw(&config).status.info,
            None,
            "no-match warnings can be disabled"
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // One input sequence exercises pending-match navigation.
    fn arrows_select_pending_matches_and_move_the_pointer_only_when_enabled() -> Result<()> {
        struct Spaced;
        impl Source for Spaced {
            fn rescan(&mut self, _: &mut pick::Waiting<'_>) -> Result<Option<Snapshot>> {
                unreachable!()
            }
            fn keep(&self, _: &mut Snapshot) {
                unreachable!()
            }
            fn read_text(&mut self, _: &Snapshot) -> Vec<Text> {
                unreachable!()
            }
            fn locate(
                &mut self,
                _: &Snapshot,
                texts: &[Text],
                spans: &[Span],
            ) -> Vec<crate::text::Located> {
                spans
                    .iter()
                    .map(|span| {
                        let x = i32::try_from(span.start).unwrap() * 10;
                        let w = i32::try_from(span.end - span.start).unwrap() * 10;
                        Some(vec![Rect::new(x, texts[span.text].rect.y, w, 20)])
                    })
                    .collect()
            }
            fn shows(&self, _: &Snapshot, _: usize, _: Point) -> bool {
                true
            }
            fn scroll_target(&mut self) -> Result<Option<Point>> {
                unreachable!()
            }
        }
        #[derive(Default)]
        struct Pointer(Vec<Point>);
        impl Mouse for Pointer {
            fn move_by(&mut self, _: Point, _: &mut dyn FnMut() -> Result<bool>) -> Result<()> {
                unreachable!("matched arrows select a match instead of nudging")
            }
            fn move_to(&mut self, at: Point) -> Result<()> {
                self.0.push(at);
                Ok(())
            }
            fn wheel(&mut self, _: i32, _: u16) -> Result<()> {
                unreachable!()
            }
        }
        for enabled in [false, true] {
            let mut config = config("");
            config.move_on_select = enabled;
            config.text_cursor = TextCursor::End;
            let (shown, mut now) = typing("contact control", Action::Left);
            let mut source = Spaced;
            let right = Point::new(10, 0);
            assert!(!now.navigate(right, &shown, &mut source), "empty input");
            now.arm(Action::Right, Mods::NONE, None);
            assert!(!now.navigate(right, &shown, &mut source), "a verb alone");

            now.search.push('c');
            now.stale = true;
            now.aimed = true;
            assert!(now.navigate(right, &shown, &mut source));
            assert!(!now.stale && !now.aimed);
            assert_eq!(now.search.position(), (2, 2), "resolve before navigating");
            let mut pointer = Pointer::default();
            now.follow(&mut pointer, &shown, &config)?;
            if enabled {
                assert_eq!(pointer.0, [Point::new(89, 10)], "honor cursor placement");
            } else {
                assert!(pointer.0.is_empty(), "selection leaves the cursor in place");
            }
            let chosen = choose(
                &now.search,
                &shown,
                now.selected_command().act(Mods::NONE),
                TextCursor::End,
                None,
                now.aimed,
            )
            .unwrap();
            assert_eq!(chosen.act.action, Action::Right, "keep the armed verb");
            assert_eq!(
                chosen.target.hit,
                Point::new(89, 10),
                "Enter acts on the selected match"
            );
            assert!(!chosen.aimed);

            now.search.previous();
            now.follow(&mut pointer, &shown, &config)?;
            now.aimed = true;
            now.follow(&mut pointer, &shown, &config)?;
            assert!(now.aimed, "the same selection keeps manual aim");
            now.search.next();
            now.follow(&mut pointer, &shown, &config)?;
            assert!(
                !now.aimed,
                "a new selection resets manual aim even without moving"
            );
            if enabled {
                assert_eq!(
                    pointer.0,
                    [Point::new(89, 10), Point::new(9, 10), Point::new(89, 10)]
                );
            } else {
                assert!(
                    pointer.0.is_empty(),
                    "Tab selection also leaves the cursor in place"
                );
            }

            now.search.push('x');
            now.stale = true;
            assert!(
                !now.navigate(right, &shown, &mut source),
                "a pending miss moves the pointer"
            );
            assert!(now.backspace());
            now.stale = true;
            assert!(
                now.navigate(right, &shown, &mut source),
                "Backspace restores match navigation"
            );
            assert_eq!(now.search.position(), (2, 2));
        }
        Ok(())
    }

    #[test]
    fn a_symbol_selects_literal_text_or_a_verb_target() {
        for default in [Action::Left, Action::Right] {
            let (shown, mut now) = typing("_hello.md hellooooo", default);
            now.arm(Action::Drag, Mods::NONE, Some('_'));
            typed(&mut now.search, "hello");
            now.stale = false;
            assert_eq!(now.search.matches().len(), 2);
            assert_eq!(now.search.current().unwrap().span.start, 0);
            let choose_current = |now: &Typing| {
                choose(
                    &now.search,
                    &shown,
                    now.selected_command().act(Mods {
                        ctrl: true,
                        alt: false,
                    }),
                    TextCursor::Center,
                    None,
                    true,
                )
                .unwrap()
            };
            let literal = choose_current(&now);
            assert_eq!(literal.act.action, default);
            assert!(literal.act.mods.ctrl && literal.aimed);
            assert_eq!(literal.target.name, "_hello.md hellooooo");
            assert!(
                now.draw(&config(""))
                    .status
                    .line()
                    .unwrap()
                    .0
                    .starts_with("_hello")
            );
            now.search.next();
            assert_eq!(now.search.current().unwrap().span.start, 10);
            assert_eq!(choose_current(&now).act.action, Action::Drag);
            assert!(
                now.draw(&config(""))
                    .status
                    .line()
                    .unwrap()
                    .0
                    .starts_with("Drag _hello")
            );
            now.search.previous();
            assert_eq!(choose_current(&now).act.action, default);
            assert!(
                !unique(&now.search),
                "both interpretations count for autoaccept"
            );
        }
    }

    #[test]
    fn backspace_removes_the_query_then_its_symbol_and_tentative_verb() {
        let (_, mut now) = typing("_hello.md hellooooo", Action::Left);
        now.arm(Action::Drag, Mods::NONE, Some('_'));
        typed(&mut now.search, "h");
        assert!(now.backspace());
        assert_eq!(now.search.query(), "_");
        assert_eq!(now.command.armed(), Some(Action::Drag));
        assert!(now.backspace());
        assert!(now.idle());
        assert_eq!(now.search.verb_query(), "");
        assert!(now.literal.is_none());
        typed(&mut now.search, "hello");
        now.stale = false;
        assert_eq!(now.search.matches().len(), 1);
        assert_eq!(now.selected_command().act(Mods::NONE).action, Action::Left);
    }

    #[test]
    fn a_verb_typed_after_text_arms_and_backspace_takes_it_back_first() {
        let (_, mut now) = typing("hello world", Action::Left);
        now.push('h');
        now.push('e');
        now.arm(Action::Right, Mods::NONE, None);
        assert_eq!(now.search.query(), "he");
        assert_eq!(now.command.armed(), Some(Action::Right));
        assert!(!now.backspace(), "the verb goes, the query stays");
        assert_eq!(now.command.armed(), None);
        assert_eq!(now.search.query(), "he");
        // Typed between letters, it stays: Backspace takes the letters.
        now.arm(Action::Double, Mods::NONE, None);
        now.push('l');
        assert!(now.backspace());
        assert_eq!(now.search.query(), "he");
        assert_eq!(now.command.armed(), Some(Action::Double));
    }

    #[test]
    fn a_named_verb_overrides_both_readings_of_a_symbol() {
        let (_, mut now) = typing("_hello.md hellooooo", Action::Left);
        now.arm(Action::Drag, Mods::NONE, Some('_'));
        typed(&mut now.search, "hello");
        now.stale = false;
        now.arm(Action::Double, Mods::NONE, None);
        assert_eq!(
            now.selected_command().act(Mods::NONE).action,
            Action::Double
        );
        now.search.next();
        assert_eq!(
            now.selected_command().act(Mods::NONE).action,
            Action::Double
        );
    }

    #[test]
    fn autoaccept_counts_the_verb_targets_query_without_its_symbol() {
        let mut found = search(&["hellooooo"]);
        found.push_verb('_');
        typed(&mut found, "he");
        assert!(!unique(&found));
        typed(&mut found, "l");
        assert!(unique(&found));
        assert!(found.current().unwrap().verb);
    }

    #[test]
    fn the_key_list_says_how_text_mode_works() {
        let legend = config("").verbs.text_legend().text;
        assert!(legend.starts_with("Left click\ttext Enter\n"), "{legend}");
        assert!(legend.contains("Right click\t⇧R text Enter"), "{legend}");
        assert!(legend.contains("Back\t⇧B text Enter"), "{legend}");
        assert!(
            legend.contains("Scroll up\tPageUp\n"),
            "a scroll acts at once"
        );
        assert!(legend.ends_with("Close\tEsc"), "{legend}");
        assert!(!legend.contains("Backspace"), "{legend}");
    }
}

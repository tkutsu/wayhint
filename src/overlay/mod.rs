//! The overlay: a transparent layer-shell surface over the whole monitor
//! that shows tags and reads keys, and never takes a click.
//!
//! - Drawing: software, into a pixmap the size of the monitor (`draw.rs`),
//!   shown on a popup of the layer, not on the layer itself. Hyprland draws
//!   every layer's popups after all the layers, so a bar's open menu would
//!   cover tags on the layer. The pixmap has the monitor's physical pixels
//!   on a scaled monitor, and `wp_viewporter` shows it at the logical size,
//!   so tags are sharp at any scale.
//! - Keys: an input-method keyboard grab, or keyboard focus as the
//!   fallback (`wayland.rs`), filtered by the stale-key rule (`gate.rs`).
//!   What the grab takes and wayhint doesn't use goes on to the app.
//! - Clicks: the surface's input region is empty, so every pointer event
//!   goes straight through to the app underneath. The mouse's buttons are
//!   heard from `/dev/input` instead (`buttons.rs`).
//!
//! The event loop is `calloop`. Wayland events are one source in it,
//! SIGINT/SIGTERM another, so Ctrl+C is an ordinary [`Event`] and every exit
//! goes through the same cleanup, and Hyprland's events a third, for a run
//! to follow workspace changes.

mod buttons;
mod draw;
mod font;
mod gate;
mod hold;
mod icon;
mod motion;
mod placement;
mod typing;
mod wayland;

#[cfg(test)]
mod tests;

use std::{
    collections::VecDeque,
    io::{ErrorKind, Read as _},
    os::unix::net::UnixDatagram,
    path::Path,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, bail};
use smithay_client_toolkit::{
    compositor::{CompositorState, Region},
    output::OutputState,
    reexports::{
        calloop::{
            EventLoop, Interest, Mode, PostAction,
            generic::Generic,
            signals::{Signal, Signals},
        },
        calloop_wayland_source::WaylandSource,
        client::protocol::wl_surface::WlSurface,
        client::{Connection, EventQueue, QueueHandle, globals::registry_queue_init},
        protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
        protocols::xdg::shell::client::xdg_positioner,
    },
    registry::RegistryState,
    seat::SeatState,
    shell::{
        WaylandSurface,
        wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerShell},
        xdg::{XdgPositioner, XdgShell, popup::Popup},
    },
    shm::Shm,
};
use tiny_skia::Pixmap;

pub use self::{
    buttons::open as open_mice,
    draw::{ArrowTarget, DragStart, Frame, Highlight, Kind, Tag},
    font::load as load_font,
};
use self::{
    draw::Painter,
    typing::Typist,
    wayland::{Answered, Grab, NoEvents, State, Synced},
};
use crate::{
    action::Mods,
    desktop::{self, Monitor},
    feed::Feed,
    geometry::Point,
    keyboard::{self, Keyboard, Locks},
    keys::{Key, KeyCode},
    status::Status,
    style::{Info, Input, Marks, Style},
};

/// Something the run loop has to react to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// A key was released, and its press counted (see `gate.rs`), with
    /// the modifiers held at its press. Keys come in the order they went
    /// down, not the order they came up. An arrow comes as it's pressed
    /// instead. Modifier keys come too, and mean nothing to `pick`.
    /// Shift is in the [`Key`], because `_` and `-` are different keys to
    /// the config; the [`Mods`] are what a click can hold, Ctrl and Alt.
    Key(Key, Mods),
    /// All held arrows as one direction and tick count (see `hold.rs`).
    /// Their presses came as keys; releases bring no extra movement.
    Held(Point, u16),
    /// A scroll key still held: one more notch (see `hold.rs`), with the
    /// modifiers held now. Its press came as a key, or typed nothing.
    Wheel(Key, Mods),
    /// While typing is on ([`Overlay::start_typing`]): a key as it's
    /// pressed, with the character it types, if any. Every key but Enter
    /// comes this way, and its release brings nothing: acting on presses
    /// keeps fast typing in order, where two keys overlap. Enter still
    /// comes as a `Key`, on its release, so the release can't reach the app
    /// after the click it makes.
    Typed(Key, Mods, Option<char>),
    /// Escape accepted from the compositor helper, across redraws too.
    Escape,
    /// SIGINT or SIGTERM: leave through the normal cleanup.
    Interrupted,
    /// The compositor closed the overlay (its monitor went away) or
    /// dismissed the popup the tags are on.
    Closed,
    /// The monitors changed: this one's size (a new mode or scale), or any
    /// output added, moved, rescaled or removed. The tags, the drawing
    /// buffer and the pointer's box over all monitors were made for the old
    /// layout, so the run can't go on.
    Monitors,
    /// Keyboard focus left the overlay in the Exclusive fallback.
    KeyboardLost,
    /// The monitor shows another workspace (once
    /// [`Overlay::follow_workspaces`] is on): the tags are for windows that
    /// left.
    Workspace,
    /// A real mouse button went down (once [`Overlay::watch_buttons`] is
    /// on): the user took over.
    Clicked,
    /// The settings file changed and then stayed put for [`SETTLED`] (once
    /// [`Overlay::watch_config`] is on): the run reopens with it.
    Settings,
}

/// How long the settings file stays unchanged before a run reopens with
/// it: a quick run of changes in the settings window reopens it once.
const SETTLED: Duration = Duration::from_millis(500);

pub struct Overlay {
    conn: Connection,
    qh: QueueHandle<State>,
    event_loop: EventLoop<'static, State>,
    state: State,
    painter: Painter,
    pixmap: Pixmap,
    monitor: Monitor,
    /// Where the input box goes besides the screen, once the run asks.
    feed: Option<Feed>,
    /// `[input] visible`: whether the overlay draws the input box.
    visible: bool,
    /// The current local frame, kept to redraw it alone (a peek, a shake).
    frame: Frame,
    /// Only while taking keys: keyboard-driven motion must stay visible.
    cursor_visibility: Option<desktop::CursorVisibility>,
    /// The tags' and the input box's opacity, each easing toward what a
    /// held peek key fades.
    fade: motion::Fade,
    /// The input box's shake, after a key that did nothing.
    shake: motion::Shake,
    /// The current match's mark growing when the match moves.
    pop: motion::Pop,
    /// The input box coming in, the first time it shows.
    intro: motion::Intro,
    /// The input box's blinking insertion point.
    caret: motion::Caret,
    /// The input box's spinner, while the windows are read.
    spinner: motion::Spinner,
    /// The arrows' glyph in the input box, while they move the pointer.
    steering: motion::Level,
    /// Where a held drag went down, in global coordinates: kept after it
    /// drops, while its ghost fades.
    start: Option<DragStart>,
    /// The drag's start lifting as its button goes down, and fading once
    /// it comes up.
    lift: motion::Lift,
    /// How far open the current match's cap is, out of 255: shut while
    /// the arrows aim a held drag.
    cap: motion::Level,
    /// When the frame on screen was drawn: motion draws one a [`motion::FRAME`].
    drawn: Instant,
    /// The help key, named in the box's placeholder between rounds too.
    help: Option<String>,
}

impl Overlay {
    /// Puts an empty overlay on `monitor` and starts taking keys. Call it
    /// before anything starts other threads: it blocks SIGINT and SIGTERM
    /// so they arrive as [`Event::Interrupted`], and threads started later
    /// inherit that.
    #[allow(clippy::too_many_lines)] // ordered Wayland setup, ending in the keyboard grab
    pub fn new(
        conn: &Connection,
        style: &Style,
        marks: &Marks,
        input: &Input,
        info: &Info,
        monitor: &Monitor,
    ) -> Result<Self> {
        let (globals, mut queue) =
            registry_queue_init::<State>(conn).context("connecting to Wayland")?;
        let qh = queue.handle();
        let viewporter: Option<WpViewporter> = globals.bind(&qh, 1..=1, NoEvents).ok();
        let scale = wayland::drawn_scale(monitor.scale, viewporter.is_some());
        // The fonts first: a bad `[hints] font` fails before any grab.
        #[allow(clippy::cast_possible_truncation)] // a monitor's scale fits an f32
        let mut painter = Painter::new(style, marks, &input.style, info, scale as f32)?;
        painter.count = input.count;
        painter.set_translucent(input.translucent);
        let compositor = CompositorState::bind(&globals, &qh).context("wl_compositor")?;
        let layer_shell =
            LayerShell::bind(&globals, &qh).context("the compositor has no layer-shell")?;
        let xdg_shell = XdgShell::bind(&globals, &qh).context("the compositor has no xdg-shell")?;
        let mut state = State {
            registry: RegistryState::new(&globals),
            seats: SeatState::new(&globals, &qh),
            outputs: OutputState::new(&globals, &qh),
            shm: Shm::bind(&globals, &qh).context("wl_shm")?,
            input_methods: globals.bind(&qh, 1..=1, NoEvents).ok(),
            layer: None,
            size: None,
            scale,
            viewport: None,
            popup: None,
            placed: false,
            pool: None,
            keyboard: None,
            grab: Grab::Released,
            gate: gate::KeyGate::default(),
            seen: gate::Seen::default(),
            holds: hold::Holds::default(),
            repeat: hold::Repeat::default(),
            close: KeyCode::ESC,
            scroll_keys: Vec::new(),
            wheel: hold::Repeat::wheel(),
            passthrough: None,
            held: Mods::NONE,
            pressed: 0,
            typist: None,
            text_run: false,
            settled: None,
            keymap: None,
            locks: Locks::default(),
            peek: wayland::Peek::default(),
            events: VecDeque::new(),
            answered: false,
        };
        // Two round trips: the first lists outputs and seats, the second
        // brings their names and capabilities.
        queue.roundtrip(&mut state)?;
        queue.roundtrip(&mut state)?;

        let output = state.outputs.outputs().find(|o| {
            state.outputs.info(o).and_then(|i| i.name).as_deref() == Some(monitor.name.as_str())
        });
        let layer = layer_shell.create_layer_surface(
            &qh,
            compositor.create_surface(&qh),
            Layer::Overlay,
            Some("wayhint"),
            output.as_ref(),
        );
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        // -1: ignore other surfaces' reserved space (the bar), cover all of it.
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        // An empty input region: the pointer never lands on the overlay.
        let empty = Region::new(&compositor)?;
        layer.wl_surface().set_input_region(Some(empty.wl_region()));
        layer.commit();
        state.layer = Some(layer);
        while state.size.is_none() {
            queue.blocking_dispatch(&mut state)?;
        }
        let (w, h) = state.size.unwrap_or_default();
        let (bw, bh) = state.buffer_size().unwrap_or_default();
        let pixmap = Pixmap::new(bw, bh).with_context(|| format!("overlay size {bw}x{bh}"))?;

        // The popup the tags are drawn on: the layer's size, at its corner.
        // It takes no grab, so the compositor never dismisses it, and an
        // open menu of another app keeps its own.
        state.map_layer()?;
        let positioner = XdgPositioner::new(&xdg_shell)?;
        positioner.set_size(i32::try_from(w)?, i32::try_from(h)?);
        positioner.set_anchor_rect(0, 0, 1, 1);
        positioner.set_anchor(xdg_positioner::Anchor::TopLeft);
        positioner.set_gravity(xdg_positioner::Gravity::BottomRight);
        let popup = Popup::from_surface(
            None,
            &positioner,
            &qh,
            compositor.create_surface(&qh),
            &xdg_shell,
        )?;
        if let Some(layer) = &state.layer {
            layer.get_popup(popup.xdg_popup());
        }
        state.viewport = at_scale(popup.wl_surface(), viewporter.as_ref(), &qh, (w, h), scale)?;
        popup.wl_surface().set_input_region(Some(empty.wl_region()));
        popup.wl_surface().commit();
        state.popup = Some(popup);
        while !state.placed {
            queue.blocking_dispatch(&mut state)?;
        }

        let mut overlay = Self {
            conn: conn.clone(),
            qh,
            event_loop: event_loop(conn, queue)?,
            state,
            painter,
            pixmap,
            monitor: monitor.clone(),
            feed: None,
            visible: input.visible,
            frame: Frame::default(),
            cursor_visibility: None,
            fade: motion::Fade::new(Instant::now()),
            shake: motion::Shake::default(),
            pop: motion::Pop::default(),
            intro: motion::Intro::default(),
            caret: motion::Caret::new(Instant::now()),
            spinner: motion::Spinner::default(),
            steering: motion::Level::new(0, Instant::now()),
            start: None,
            lift: motion::Lift::default(),
            cap: motion::Level::new(u8::MAX, Instant::now()),
            drawn: Instant::now(),
            help: None,
        };
        overlay.clear()?;
        overlay.grab_keyboard()?;
        Ok(overlay)
    }

    pub fn monitor(&self) -> &Monitor {
        &self.monitor
    }

    /// Sends the input box, every time it changes, to a program listening
    /// for it (`feed.rs`), drawn or not.
    pub fn start_feed(&mut self) {
        self.feed = Feed::new(&self.monitor.name);
    }

    /// A second launch wakes the loop and leaves through normal cleanup;
    /// it hears whether this run is in its mode (`text_run`, until
    /// [`Self::set_text_run`] changes it).
    pub fn listen_for_toggle(
        &mut self,
        socket: UnixDatagram,
        verbs: &crate::config::Verbs,
        text_run: bool,
    ) -> Result<()> {
        self.state.text_run = text_run;
        let (tags, text) = (verbs.uses_escape(false), verbs.uses_escape(true));
        let source = Generic::new(socket, Interest::READ, Mode::Level);
        self.event_loop
            .handle()
            .insert_source(source, move |_, socket, state: &mut State| {
                let uses_escape = if state.typist.is_some() { text } else { tags };
                match crate::toggle::receive(socket, uses_escape, state.text_run) {
                    Ok(Some(crate::toggle::Request::Stop)) => {
                        state.events.push_front(Event::Interrupted);
                    }
                    Ok(Some(crate::toggle::Request::Escape)) => {
                        state.events.push_back(Event::Escape);
                    }
                    Ok(None) => {}
                    Err(error) => desktop::log(&format!("wayhint: Escape helper: {error:#}")),
                }
                Ok(PostAction::Continue)
            })
            .map_err(|e| anyhow::anyhow!("listening for the toggle shortcut: {}", e.error))?;
        Ok(())
    }

    /// The mode a launch hears this run is in, after Tab switched it.
    pub fn set_text_run(&mut self, text: bool) {
        self.state.text_run = text;
    }

    /// Listens to the compositor for this monitor showing another workspace,
    /// which comes as [`Event::Workspace`]. Changes heard while one is
    /// still waiting to be taken make no second one.
    pub fn follow_workspaces(&mut self) -> Result<()> {
        let (socket, mut workspaces) = desktop::events(&self.monitor.name)?;
        let source = Generic::new(socket, Interest::READ, Mode::Level);
        self.event_loop
            .handle()
            .insert_source(source, move |_, socket, state: &mut State| {
                let mut buffer = [0; 4096];
                let mut changed = false;
                loop {
                    match (&**socket).read(&mut buffer) {
                        Ok(n) if n > 0 => changed |= workspaces.heard(&buffer[..n]),
                        Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                        // The compositor hung up: the tags stop following,
                        // and the run goes on.
                        _ => return Ok(PostAction::Remove),
                    }
                }
                if changed && !state.events.contains(&Event::Workspace) {
                    state.events.push_back(Event::Workspace);
                }
                Ok(PostAction::Continue)
            })
            .map_err(|e| {
                anyhow::anyhow!(
                    "adding the compositor's events to the event loop: {}",
                    e.error
                )
            })?;
        Ok(())
    }

    /// Listens to the real mice for a button going down, which comes as
    /// [`Event::Clicked`], once while it waits to be taken.
    pub fn watch_buttons(&mut self) -> Result<()> {
        for mouse in buttons::open()? {
            let source = Generic::new(mouse, Interest::READ, Mode::Level);
            self.event_loop
                .handle()
                .insert_source(source, |_, mouse, state: &mut State| {
                    let mut buffer = [0; 64 * buttons::SIZE];
                    loop {
                        match rustix::io::read(&**mouse, &mut buffer) {
                            Ok(n) if n > 0 => {
                                if buttons::pressed(&buffer[..n])
                                    && !state.events.contains(&Event::Clicked)
                                {
                                    state.events.push_back(Event::Clicked);
                                }
                            }
                            Err(rustix::io::Errno::AGAIN) => break,
                            // Unplugged: the other mice still count.
                            _ => return Ok(PostAction::Remove),
                        }
                    }
                    Ok(PostAction::Continue)
                })
                .map_err(|e| anyhow::anyhow!("adding a mouse to the event loop: {}", e.error))?;
        }
        Ok(())
    }

    /// Watches the settings file at `path`, which comes as
    /// [`Event::Settings`] once it has been still for [`SETTLED`]. Its
    /// folder is watched, not the file: the settings window saves by
    /// renaming a new file over it. A link is followed to the file it
    /// names, whose folder that new file goes in.
    pub fn watch_config(&mut self, path: &Path) -> Result<()> {
        use rustix::fs::inotify::{self, CreateFlags, Reader, WatchFlags};
        let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
            bail!("{} names no file in a folder", path.display());
        };
        let name = name.to_owned();
        let watch = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?;
        inotify::add_watch(
            &watch,
            folder,
            WatchFlags::CLOSE_WRITE | WatchFlags::MOVED_TO,
        )
        .with_context(|| format!("watching {}", folder.display()))?;
        let source = Generic::new(watch, Interest::READ, Mode::Level);
        self.event_loop
            .handle()
            .insert_source(source, move |_, watch, state: &mut State| {
                let mut buffer = [std::mem::MaybeUninit::uninit(); 4096];
                let mut reader = Reader::new(&**watch, &mut buffer);
                let mut changed = false;
                loop {
                    match reader.next() {
                        Ok(event) => {
                            changed |= event
                                .file_name()
                                .is_some_and(|n| n.to_bytes() == name.as_encoded_bytes());
                        }
                        Err(rustix::io::Errno::AGAIN) => break,
                        Err(error) => {
                            desktop::log(&format!("wayhint: settings watch: {error}"));
                            return Ok(PostAction::Remove);
                        }
                    }
                }
                // Each change starts the wait over.
                if changed {
                    state.settled = Some(Instant::now() + SETTLED);
                }
                Ok(PostAction::Continue)
            })
            .map_err(|e| {
                anyhow::anyhow!("adding the settings file to the event loop: {}", e.error)
            })?;
        Ok(())
    }

    /// The keys the overlay reads or names itself: while `[keys] peek` is
    /// held, it fades the overlay ([`draw::Faded`]), and the idle box names the help key, its
    /// width in either mode the least the box takes.
    pub fn set_keys(&mut self, verbs: &crate::config::Verbs) {
        self.state.peek.key = verbs.peek();
        self.state.close = verbs.close().code;
        self.help = verbs.help_label().map(str::to_owned);
        self.painter.resting = [true, false]
            .into_iter()
            .map(|text| {
                let idle = Status::idle(text, false).offering_help(self.help.as_deref());
                idle.visible(self.visible)
            })
            .filter(|idle| idle.line().is_some())
            .collect();
    }

    /// Whether an arrow, a scroll key or a repeating key is held down,
    /// ticking.
    pub fn holding(&self) -> bool {
        !self.state.holds.is_empty()
            || self.state.wheel.next().is_some()
            || self.state.repeat.next().is_some()
    }

    /// The keys bound to scrolling: they act as they go down, and go on
    /// while held, as [`Event::Wheel`]s.
    pub fn set_scroll_keys(&mut self, keys: Vec<KeyCode>) {
        self.state.scroll_keys = keys;
    }

    /// Whether a held drag shows its hand, where it started and on the
    /// current match: `[pointer] drag_hand`.
    pub fn set_drag_hand(&mut self, on: bool) {
        self.painter.drag_hand = on;
    }

    /// Poll input between motion frames; releasing or changing arrows stops
    /// this movement, and pending exit events are left for the normal loop.
    pub fn motion(&mut self) -> impl FnMut() -> Result<bool> + '_ {
        let direction = self.state.holds.direction();
        move || {
            self.event_loop
                .dispatch(Some(Duration::ZERO), &mut self.state)?;
            Ok(self.state.holds.direction() == direction
                && !self.state.events.iter().any(|event| {
                    matches!(
                        event,
                        Event::Interrupted
                            | Event::Closed
                            | Event::KeyboardLost
                            | Event::Monitors
                            | Event::Workspace
                            | Event::Escape
                            | Event::Clicked
                    )
                }))
        }
    }

    /// Starts reading keys as text, for text mode: they come as
    /// [`Event::Typed`], in the layout they're typed in.
    pub fn start_typing(&mut self) -> Result<()> {
        // Sway sends the grab no keymap until a real key is pressed when the
        // last keyboard used is gone; the one sent then replaces this.
        let keymap = match self.keymap() {
            Some(keymap) => keymap.to_owned(),
            None => keyboard::seat_keymap()?,
        };
        let mut typist = Typist::new(&keymap).context("the keyboard's keymap doesn't compile")?;
        // Keys let go before typing started came by position: read them
        // as text too.
        for event in &mut self.state.events {
            if let Event::Key(key, mods) = *event
                && key.code != KeyCode::ENTER
            {
                let typed = typist.press_late(key.code, key.shift, self.state.locks);
                *event = Event::Typed(key, mods, typed);
            }
        }
        self.state.holds.clear();
        self.state.repeat.clear();
        self.state.typist = Some(typist);
        Ok(())
    }

    /// Back to keys by position, as tags read them.
    pub fn stop_typing(&mut self) {
        self.state.repeat.clear();
        self.state.typist = None;
    }

    /// Whether events are waiting to be taken, read without waiting: text
    /// mode takes every key typed before it asks the apps where the
    /// query's matches are, so fast typing asks once.
    pub fn has_events(&mut self) -> Result<bool> {
        self.event_loop
            .dispatch(Some(Duration::ZERO), &mut self.state)?;
        Ok(!self.state.events.is_empty())
    }

    /// Which way keys come in, for messages.
    pub fn keyboard_mode(&self) -> &'static str {
        match self.state.grab {
            Grab::InputMethod { .. } => "input-method grab",
            Grab::Exclusive => "keyboard focus (fallback)",
            Grab::Released => "released",
        }
    }

    /// Whether keys come through the input-method grab, which takes no
    /// keyboard focus: an app can be clicked while wayhint holds it.
    pub fn grabs_without_focus(&self) -> bool {
        matches!(self.state.grab, Grab::InputMethod { .. })
    }

    /// The real keyboard's keymap, once the grab (or focus) has sent it.
    pub fn keymap(&self) -> Option<&str> {
        self.state.keymap.as_deref()
    }

    /// The real keyboard's locks and layout, as last reported.
    pub fn locks(&self) -> Locks {
        self.state.locks
    }

    /// Placement uses the same captured scene until the next scan.
    pub fn set_layout(&mut self, snapshot: &crate::snapshot::Snapshot) {
        let origin = self.monitor.rect.origin();
        let shift = Point::new(-origin.x, -origin.y);
        let obstacles: Vec<_> = snapshot.obstacles.iter().map(|r| r.offset(shift)).collect();
        let regions: Vec<_> = snapshot
            .windows
            .iter()
            .map(|w| {
                placement::label_region(
                    w.window.rect.offset(shift),
                    w.window.kind,
                    self.monitor.rect.offset(shift),
                )
            })
            .collect();
        let controls = snapshot
            .targets
            .iter()
            .filter(|t| t.role != "window")
            .map(|t| t.shown().offset(shift))
            .collect();
        self.painter.set_space(
            self.monitor.rect.offset(shift),
            &obstacles,
            regions,
            controls,
        );
    }

    /// Draws a new set of tags (`frame` in global coordinates) and starts
    /// accepting keys for them once the compositor confirms the frame:
    /// every key pressed before that was aimed at something else.
    pub fn show(&mut self, frame: &Frame) -> Result<()> {
        self.update(frame)?;
        let generation = self.new_tags();
        self.conn.display().sync(&self.qh, Synced(generation));
        self.conn.flush()?;
        Ok(())
    }

    /// Redraws the same tags (a letter or an arrow was typed). Keys stay
    /// live: a fast second letter must not count as stale.
    pub fn update(&mut self, frame: &Frame) -> Result<()> {
        if let Some(feed) = &mut self.feed {
            feed.send(&frame.status);
        }
        let origin = self.monitor.rect.origin();
        let shift = Point::new(-origin.x, -origin.y);
        let to_local = |p: Point| p.offset(shift);
        let local = Frame {
            tags: frame
                .tags
                .iter()
                .map(|t| Tag {
                    at: to_local(t.at),
                    control: t.control.map(|r| r.offset(shift)),
                    target: t.target.map(to_local),
                    ..t.clone()
                })
                .collect(),
            arrows: frame
                .arrows
                .iter()
                .map(|d| ArrowTarget {
                    from: to_local(d.from),
                    at: to_local(d.at),
                    tag: d.tag,
                })
                .collect(),
            highlights: frame
                .highlights
                .iter()
                .map(|h| Highlight {
                    rect: h.rect.offset(shift),
                    current: h.current,
                })
                .collect(),
            starts: frame.starts.iter().map(|r| r.offset(shift)).collect(),
            status: frame.status.visible(self.visible),
            refresh: frame.refresh,
            aimed: frame.aimed,
        };
        let current = local.highlights.iter().find(|h| h.current);
        self.pop.watch(
            current.map(|h| h.rect.origin()),
            local.refresh,
            Instant::now(),
        );
        self.set_frame(local);
        self.present_frame()
    }

    /// Puts up `frame`, to draw next. A new first line in the box is
    /// typing: the caret stays on.
    fn set_frame(&mut self, frame: Frame) {
        let now = Instant::now();
        if frame.status.segments != self.frame.status.segments {
            self.caret.typed(now);
        }
        self.spinner.watch(frame.status.loading, now);
        self.frame = frame;
    }

    /// A drag's button went down at `start`, or came up (`None`): its
    /// start lifts, and stays as a ghost while it's held, then fades.
    pub fn hold(&mut self, start: Option<DragStart>) -> Result<()> {
        let down = start.is_some();
        if down == self.lift.down() && (!down || start == self.start) {
            return Ok(());
        }
        self.lift.watch(down, Instant::now());
        if down {
            self.start = start;
        }
        self.present_frame()
    }

    /// Waits `length`, drawing what moves meanwhile: a pause for an app
    /// to react doesn't freeze a lift halfway.
    pub fn pause(&mut self, length: Duration) {
        let end = Instant::now() + length;
        loop {
            let now = Instant::now();
            if now >= end {
                return;
            }
            let next = self.animate().map_or(end, |due| due.min(end));
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
    }

    /// The drag's start on this monitor, while its ghost shows at `now`.
    fn ghost(&mut self, now: Instant) -> Option<(DragStart, motion::Lifted)> {
        let lifted = self.lift.at(now)?;
        let start = self.start?;
        let origin = self.monitor.rect.origin();
        let shift = Point::new(-origin.x, -origin.y);
        let local = DragStart {
            at: start.at.offset(shift),
            target: start.target.map(|rect| rect.offset(shift)),
        };
        Some((local, lifted))
    }

    /// The box shows as it is when the run starts, without coming in:
    /// a run reopened for new settings is the same run to the user.
    pub fn skip_intro(&mut self) {
        self.intro.skip();
    }

    /// Draws the current frame, shaken or faded as it stands now.
    fn present_frame(&mut self) -> Result<()> {
        let now = Instant::now();
        let held = !self.state.seen.is_empty();
        self.painter.shake = self.shake.offset(now, held).unwrap_or(0.0);
        self.painter.pop = self.pop.grow(now).unwrap_or(0.0);
        self.fade.toward(self.state.peek.faded(now), now);
        self.painter.opacity = self.fade.at(now);
        if !self.frame.status.segments.is_empty() {
            self.intro.start(now);
        }
        self.painter.entrance = self.intro.at(now);
        self.painter.caret = self.blinking() && self.caret.shows(now);
        self.painter.spin = self.spinner.at(now);
        self.steering.toward(self.steered(now), now);
        self.painter.steering = f32::from(self.steering.at(now)) / f32::from(u8::MAX);
        self.painter.start = self.ghost(now);
        self.cap
            .toward(if self.frame.aimed { 0 } else { u8::MAX }, now);
        self.painter.cap = f32::from(self.cap.at(now)) / f32::from(u8::MAX);
        self.painter.paint(&mut self.pixmap, &self.frame);
        self.drawn = now;
        self.state.present(&self.pixmap)?;
        self.conn.flush()?;
        Ok(())
    }

    /// Shakes the input box: the key did nothing. A shake already going
    /// isn't started over; one more joins it while a key is down (see
    /// [`motion::Shake`]).
    pub fn shake(&mut self) -> Result<()> {
        let moving = self.shake.moving();
        self.shake.kick(Instant::now());
        if moving { Ok(()) } else { self.present_frame() }
    }

    /// When the next frame is due: one a [`motion::FRAME`] while something
    /// moves, else when the caret next shows or hides, the spinner steps or
    /// the arrows' glyph goes.
    fn next_frame(&self, now: Instant) -> Option<Instant> {
        let moving = self.shake.moving()
            || self.pop.moving()
            || self.fade.moving(now)
            || self.steering.moving(now)
            || self.intro.moving()
            || self.lift.moving(now)
            || self.cap.moving(now);
        let motion = moving.then(|| self.drawn + motion::FRAME);
        let blink = self.blinking().then(|| self.caret.flips(self.drawn));
        let spin = self.spinner.next(self.drawn);
        let unsteer = self
            .state
            .holds
            .stops()
            .filter(|_| self.steering.target() > 0);
        motion
            .into_iter()
            .chain(blink)
            .chain(spin)
            .chain(unsteer)
            .min()
    }

    /// How much of the arrows' glyph shows at `now`, out of 255: all of
    /// it while they move the pointer.
    fn steered(&self, now: Instant) -> u8 {
        if self.state.holds.steering(now) {
            u8::MAX
        } else {
            0
        }
    }

    /// Draws the frame that's due, if one is, while a scan keeps the run
    /// from [`Self::next_event`]: motion goes on, and the caret blinks.
    /// Reads what the compositor sent first, without waiting, so the
    /// buffers it's done with come back. Says when the next frame is due;
    /// `None` once drawing fails, and the run hears why after the scan.
    pub fn animate(&mut self) -> Option<Instant> {
        self.event_loop
            .dispatch(Some(Duration::ZERO), &mut self.state)
            .ok()?;
        if self.redraw_due(Instant::now()) {
            self.present_frame().ok()?;
        }
        self.next_frame(Instant::now())
    }

    /// Whether the frame on screen is out of date at `now`: the peek key
    /// changed what it fades, an arrow went down, or a frame of motion or
    /// the blink is due.
    fn redraw_due(&self, now: Instant) -> bool {
        self.state.peek.faded(now) != self.fade.target()
            || self.steered(now) != self.steering.target()
            || self.next_frame(now).is_some_and(|due| due <= now)
    }

    /// Whether the caret blinks: the box has a line, and keys come to it
    /// now, not once the windows are read.
    fn blinking(&self) -> bool {
        self.frame.status.line().is_some()
            && !self.frame.status.loading
            && !matches!(self.state.grab, Grab::Released)
    }

    /// The input box with nothing typed, in the run's mode, saying a
    /// button is held if `holding`.
    pub fn idle(&self, holding: bool) -> Status {
        Status::idle(self.state.text_run, holding).offering_help(self.help.as_deref())
    }

    /// Takes the tags down between rounds, while the windows are read
    /// again or a command is done, and leaves the input box up with
    /// nothing typed: a workspace switch or a click doesn't make it blink,
    /// nor a drag's `Drop` (`holding`) drop out of it.
    /// Keys are refused until the next `show`, as with [`Self::clear`].
    pub fn clear_tags(&mut self, holding: bool) -> Result<()> {
        let idle = self.idle(holding);
        self.blank(&idle)
    }

    /// Shows nothing. Keys are refused until the next `show`, and a
    /// workspace change heard by now is old news: the next scan sees it.
    /// Without that, a click on a bar's workspace button would scan twice.
    pub fn clear(&mut self) -> Result<()> {
        self.blank(&Status::default())
    }

    /// No tags, and `status` in the input box: [`Self::clear`]'s work.
    fn blank(&mut self, status: &Status) -> Result<()> {
        // Reads what came in, without waiting, so the change is heard here
        // and not after the scan.
        self.event_loop
            .dispatch(Some(Duration::ZERO), &mut self.state)?;
        self.state.events.retain(|e| *e != Event::Workspace);
        if let Some(feed) = &mut self.feed {
            feed.send(status);
        }
        self.set_frame(Frame {
            status: status.visible(self.visible),
            ..Frame::default()
        });
        self.present_frame()?;
        self.new_tags();
        self.conn.flush()?;
        Ok(())
    }

    /// Starts a new tag generation: the gate refuses keys until the frame
    /// is confirmed, and keys read but not yet taken are dropped. Both were
    /// aimed at the old tags. Two taps can arrive in one read; after the
    /// first picks a target, the second would pick from the next scan.
    fn new_tags(&mut self) -> u32 {
        self.state
            .events
            .retain(|e| !matches!(e, Event::Key(..) | Event::Held(..) | Event::Typed(..)));
        self.state.holds.clear();
        self.state.repeat.clear();
        self.state.wheel.clear();
        self.state.gate.redrawn()
    }

    /// Waits for an event or a held key's tick, until `until` if given:
    /// `None` when that time comes first.
    pub fn next_event(&mut self, until: Option<Instant>) -> Result<Option<Event>> {
        // A pointer roundtrip may already have read releases into Wayland's
        // queue. Handle them before consuming another queued movement.
        self.event_loop
            .dispatch(Some(Duration::ZERO), &mut self.state)?;
        loop {
            let now = Instant::now();
            if self.redraw_due(now) {
                self.present_frame()?;
            }
            if let Some(event) = self.state.events.pop_front() {
                return Ok(Some(event));
            }
            if until.is_some_and(|until| until <= now) {
                return Ok(None);
            }
            if let Some(event) = self.state.repeat_due(now) {
                return Ok(Some(event));
            }
            if let Some(event) = self.state.wheel_due(now) {
                return Ok(Some(event));
            }
            if self.state.settled.is_some_and(|at| at <= now) {
                self.state.settled = None;
                return Ok(Some(Event::Settings));
            }
            let tick = self.state.holds.next();
            let wake = until
                .into_iter()
                .chain(tick)
                .chain(self.state.repeat.next())
                .chain(self.state.wheel.next())
                .chain(self.state.settled)
                .chain(self.next_frame(now))
                // Once all is fading, the peek has nothing left to wait for.
                .chain(
                    self.state
                        .peek
                        .due()
                        .filter(|_| self.fade.target() != draw::Faded::All),
                )
                .min();
            let wait = wake.map(|at| at.saturating_duration_since(now));
            self.event_loop.dispatch(wait, &mut self.state)?;
            if let Some((direction, ticks)) = self.state.holds.due(Instant::now()) {
                self.state.events.push_back(Event::Held(direction, ticks));
            }
        }
    }

    /// Stops taking keys and waits until the compositor has processed that,
    /// so a click right after lands with the app's keyboard back.
    pub fn release_keyboard(&mut self) -> Result<()> {
        self.state.release_keys();
        let result = self.roundtrip();
        self.cursor_visibility = None;
        result
    }

    pub fn grab_keyboard(&mut self) -> Result<()> {
        // The grab sends its keymap once it has started, which is too late:
        // the app must be reachable from the grab's first event.
        if self.state.input_methods.is_some() && self.state.passthrough.is_none() {
            match keyboard::seat_keymap().and_then(|keymap| Keyboard::new(&self.conn, &keymap)) {
                Ok(passthrough) => self.state.passthrough = Some(passthrough),
                Err(e) => desktop::warn(&format!(
                    "wayhint: a key let go now may stay held in the app: {e:#}"
                )),
            }
        }
        // A repeated grab must keep the original preference, rather than
        // remembering our own temporary `false` as the user's setting.
        let visibility = if self.cursor_visibility.is_none() {
            Some(desktop::CursorVisibility::new()?)
        } else {
            None
        };
        self.state.take_keys(&self.qh);
        // Let the grab's `unavailable`, if it comes, arrive before any key.
        self.roundtrip()?;
        if matches!(self.state.grab, Grab::Released) {
            bail!("couldn't take the keyboard");
        }
        if let Some(visibility) = visibility {
            self.cursor_visibility = Some(visibility);
        }
        Ok(())
    }

    /// Waits until the compositor has handled every request sent so far,
    /// and handles every event it sent on the way.
    ///
    /// `Connection::roundtrip` waits the same but only queues those events,
    /// so their handlers run later. After a release in the fallback mode,
    /// the keyboard's `leave` would then run after the next grab and read as
    /// focus being taken away: the run would end after its first click.
    fn roundtrip(&mut self) -> Result<()> {
        self.state.answered = false;
        self.conn.display().sync(&self.qh, Answered);
        self.conn.flush()?;
        while !self.state.answered {
            self.event_loop.dispatch(None, &mut self.state)?;
        }
        Ok(())
    }
}

/// Shows `surface`'s buffers, `scale` times its `size`, at its size, so
/// they're sharp: through a viewport if there's a `viewporter`, else
/// through a whole buffer scale (`wayland::drawn_scale` keeps it whole).
fn at_scale(
    surface: &WlSurface,
    viewporter: Option<&WpViewporter>,
    qh: &QueueHandle<State>,
    (w, h): (u32, u32),
    scale: f64,
) -> Result<Option<WpViewport>> {
    let Some(viewporter) = viewporter else {
        #[allow(clippy::cast_possible_truncation)] // a whole scale, from 1 up
        surface.set_buffer_scale(scale as i32);
        return Ok(None);
    };
    let viewport = viewporter.get_viewport(surface, qh, NoEvents);
    viewport.set_destination(i32::try_from(w)?, i32::try_from(h)?);
    Ok(Some(viewport))
}

/// The loop the overlay waits in: Wayland's events from `queue`, and
/// SIGINT and SIGTERM as [`Event::Interrupted`].
fn event_loop(conn: &Connection, queue: EventQueue<State>) -> Result<EventLoop<'static, State>> {
    let event_loop = EventLoop::try_new()?;
    WaylandSource::new(conn.clone(), queue)
        .insert(event_loop.handle())
        .map_err(|e| anyhow::anyhow!("adding Wayland to the event loop: {}", e.error))?;
    let signals = Signals::new(&[Signal::SIGINT, Signal::SIGTERM])?;
    event_loop
        .handle()
        .insert_source(signals, |_, (), state: &mut State| {
            state.events.push_back(Event::Interrupted);
        })
        .map_err(|e| anyhow::anyhow!("adding signals to the event loop: {}", e.error))?;
    Ok(event_loop)
}

impl Drop for Overlay {
    /// The backstop: the run loop releases everything itself, but an early
    /// return or a panic still hands the keyboard back and removes the
    /// overlay. Errors can't be returned from `drop`, so they're ignored.
    fn drop(&mut self) {
        self.state.release_keys();
        // The viewport before its surface, the popup before its parent;
        // dropping each surface destroys it.
        if let Some(viewport) = self.state.viewport.take() {
            viewport.destroy();
        }
        self.state.popup = None;
        self.state.layer = None;
        let _ = self.conn.flush();
        self.cursor_visibility = None;
    }
}

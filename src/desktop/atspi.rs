//! Reading the accessibility tree over AT-SPI (D-Bus), asynchronously.
//!
//! The scan, for one window:
//!
//! 1. Find the window's app: the registry child whose bus connection has
//!    the window's PID.
//! 2. Find the window's frame among the app's children: by title, else (for
//!    the focused window only) the one marked active. Two candidates is
//!    ambiguous: refuse, never guess. A layer's or popup's frame is known
//!    before the scan (see `surfaces::place`), and so is an open menu
//!    (see `menus`), so they skip 1 and 2.
//! 3. Walk the frame breadth first, one level at a time, at most
//!    [`IN_FLIGHT`] requests at once, reading role, states and interfaces.
//! 4. For candidates only (see `filter::is_candidate`), read name, box and
//!    action names. For scroll areas above them, read their box.
//! 5. Where kept targets overlap, ask the app what it draws on top
//!    (`Walk::read_covers`).
//!
//! Every request races one deadline and the walk has a node budget. Hitting
//! either marks the scan incomplete, with the reason, instead of returning a
//! silent partial result.
//!
//! Why async at all: a window has hundreds of objects and each answer is a
//! D-Bus round trip. Asking eight nodes at a time, on one thread, scans
//! Dolphin (137 nodes, 828 requests) in 8 ms instead of 23 ms with one at a
//! time (measured 2026-10-22), and `async` is how Rust waits on several
//! answers without a thread per request.

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeSet, HashMap},
    future::Future,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, bail};
use atspi::{
    CoordType, Granularity, Interface, InterfaceSet, ObjectRefOwned, State, StateSet,
    proxy::{
        accessible::AccessibleProxy, action::ActionProxy, application::ApplicationProxy,
        component::ComponentProxy, text::TextProxy,
    },
};
use atspi_connection::AccessibilityConnection;
use futures::{StreamExt as _, future, stream};
use serde::Serialize;
use zbus::proxy::CacheProperties;

use crate::{
    desktop::{
        Kind, Window,
        filter::{self, DOCUMENT_ROLES, Kept},
        recheck::Fresh,
        surfaces::{Frame, Menu},
        tree::{Details, Node, ObjectId, States, Tree},
    },
    geometry::{Point, Rect},
};

/// Requests in flight at once. More doesn't help: apps answer one at a time.
const IN_FLIGHT: usize = 8;

/// Hit tests per overlapping target. Each finds one box over it: a row
/// under a tab bar meets one tab at a time. One still covered after these
/// is dropped.
const PROBES: usize = 6;

/// Levels a hit test descends at most: toolkits answer with a direct child
/// (GTK, Qt) or the deepest object (Chromium), so it's asked again until
/// the answer stops changing.
const HIT_DEPTH: usize = 32;

/// AT-SPI's "no object" reference.
const NULL_PATH: &str = "/org/a11y/atspi/null";

/// The scan's bounds. `Esc` can't interrupt a scan, so these are the longest
/// you ever wait.
#[derive(Debug, Clone, Copy)]
pub struct Bounds {
    pub time: Duration,
    pub nodes: usize,
    /// Whether each control is asked if it's fully transparent: only
    /// `[hints] hide_hidden` drops those, and it's a request per control.
    pub alpha: bool,
}

impl Default for Bounds {
    fn default() -> Self {
        Self {
            time: Duration::from_secs(1),
            nodes: 5_000,
            alpha: true,
        }
    }
}

/// What a scan cost, written into every snapshot.
#[derive(Debug, Clone, Default, Serialize, serde::Deserialize)]
pub struct Stats {
    pub ms: f64,
    pub nodes: usize,
    pub requests: usize,
    /// Why the scan stopped early, if it did.
    pub incomplete: Option<String>,
    /// Why the window had no accessibility tree, when its tags came from
    /// its pixels instead.
    pub no_tree: Option<String>,
}

/// An open connection to the accessibility bus.
pub struct Scanner {
    a11y: AccessibilityConnection,
    /// What each object read so far is, until [`Scanner::forget`].
    known: RefCell<HashMap<ObjectId, Known>>,
    /// The process behind each bus name asked so far. Kept for the run: a
    /// bus never gives a unique name to another connection.
    pids: RefCell<HashMap<String, u32>>,
    /// Each bus name's toolkit, asked once per run: the text reads ask it
    /// for every span, to keep the toolkits' quirks apart.
    toolkits: RefCell<HashMap<String, String>>,
    /// Objects in a page that measures its boxes in a frame of its own,
    /// and how that maps onto the window (see [`Walk::page`]). Usually
    /// empty.
    pages: RefCell<HashMap<ObjectId, Page>>,
}

/// What an object is, which apps rarely change while it exists: its role,
/// its interfaces and its actions' names. A refresh asks for its states,
/// name, box and children again, but not these: they are most of a scan's
/// requests (a Chromium window's 8,064, measured 2026-10-26).
#[derive(Debug, Clone)]
struct Known {
    role: String,
    interfaces: InterfaceSet,
    /// Read for candidates only (`Walk::details`).
    actions: Option<Vec<String>>,
}

impl Scanner {
    /// Connects to the accessibility bus (found through the session bus's
    /// `org.a11y.Bus`).
    ///
    /// A running launcher can still refuse: a second one, started under a
    /// private session bus (`dbus-run-session`), takes over the socket's
    /// path and dies, and the first keeps a socket no one can reach. A
    /// restart fixes that and a stopped launcher alike.
    pub async fn connect() -> Result<Self> {
        let a11y = AccessibilityConnection::new().await.map_err(|e| {
            anyhow::anyhow!(
                "can't reach the accessibility bus ({e}): run \
                 `systemctl --user restart at-spi-dbus-bus.service` (from at-spi2-core), \
                 then reopen the apps you want hints in"
            )
        })?;
        Ok(Self {
            a11y,
            known: RefCell::default(),
            pids: RefCell::default(),
            toolkits: RefCell::default(),
            pages: RefCell::default(),
        })
    }

    /// Every process with an app on the bus, for `wayhint doctor`.
    pub async fn bus_apps(&self, timeout: Duration) -> Result<BusApps> {
        let walk = self.walk(Instant::now() + timeout);
        let registry = self.a11y.root_accessible_on_registry().await?;
        let apps = walk.call(registry.get_children()).await?;
        let dbus = zbus::fdo::DBusProxy::new(walk.conn).await?;
        let mut pids = BTreeSet::new();
        for app in &apps {
            let Some(bus) = app.name() else {
                continue;
            };
            // An app registered with a dead socket (Steam) has no process.
            if let Ok(pid) = walk
                .call(dbus.get_connection_unix_process_id(bus.clone().into()))
                .await
            {
                pids.insert(pid);
            }
        }
        Ok(BusApps {
            pids,
            started: walk.bus_started().await,
        })
    }

    /// Lets go of what the objects read so far are, so the next scan asks
    /// again: a round's first scan does, its refreshes don't. An object
    /// that changed its role meanwhile (a page's ARIA role) is read right
    /// by the next round.
    pub fn forget(&self) {
        self.known.borrow_mut().clear();
        self.pages.borrow_mut().clear();
    }

    /// A walk that ends at `deadline`.
    fn walk(&self, deadline: Instant) -> Walk<'_> {
        Walk::new(
            self.a11y.connection(),
            &self.known,
            &self.pids,
            &self.toolkits,
            &self.pages,
            deadline,
        )
    }

    /// Reads one client's trees within `bounds`, one a frame: the frame
    /// with its title, or the frames its box picks (see [`pick_frames`]).
    /// Its errors start with the window's class, since a run reads several
    /// at once.
    pub async fn scan(&self, window: &Window, bounds: Bounds) -> Result<Vec<(Tree, Stats)>> {
        let started = Instant::now();
        let walk = self.walk(started + bounds.time);
        let frames = walk
            .find_frames(&self.a11y, window)
            .await
            .with_context(|| window.class.clone())?;
        let walk = &walk;
        let scans = frames.into_iter().map(|(frame, offset)| async move {
            let (tree, stats) = walk.scan(window, frame, bounds, started).await;
            (Tree { offset, ..tree }, stats)
        });
        Ok(future::join_all(scans).await)
    }

    /// Reads the tree under `frame`, a frame already known to be `window`'s
    /// (a layer's, a popup's or a menu's, see `surfaces`).
    pub async fn scan_frame(
        &self,
        window: &Window,
        frame: &ObjectId,
        bounds: Bounds,
    ) -> (Tree, Stats) {
        let started = Instant::now();
        let mut walk = self.walk(started + bounds.time);
        if window.kind == Kind::Menu
            && let Err(e) = walk.enter_menu(frame).await
        {
            walk.mark_incomplete(format!("the menu didn't answer: {e:#}"));
            let tree = Tree {
                window: window.clone(),
                offset: Point::default(),
                nodes: Vec::new(),
            };
            return (tree, walk.stats(0, started));
        }
        walk.scan(window, frame.clone(), bounds, started).await
    }

    /// Each of `open` menus with its app's process and its box relative to
    /// the app's window, all within `timeout`; `None` for one that didn't
    /// answer. On Wayland an app's screen is its window: Qt and Firefox
    /// both put the window's corner at 0,0 there.
    pub async fn menus(&self, open: &[ObjectId], timeout: Duration) -> Vec<Option<Menu>> {
        let walk = self.walk(Instant::now() + timeout);
        let read = |object: &ObjectId| {
            let walk = &walk;
            let object = object.clone();
            async move {
                let dbus = zbus::fdo::DBusProxy::new(walk.conn).await.ok()?;
                let bus = object.bus.as_str().try_into().ok()?;
                let (pid, rect) = tokio::join!(
                    walk.call(dbus.get_connection_unix_process_id(bus)),
                    walk.extents_in(&object, CoordType::Screen)
                );
                Some(Menu {
                    pid: pid.ok()?,
                    frame: Frame {
                        object,
                        rect: rect.ok()?,
                    },
                })
            }
        };
        future::join_all(open.iter().map(read)).await
    }

    /// The top-level frames that are showing, of each app whose process is
    /// in `pids`, with their boxes in screen coordinates. An app that isn't
    /// on the accessibility bus has none; one that fails to answer, an
    /// error.
    pub async fn frames(
        &self,
        pids: &BTreeSet<u32>,
        timeout: Duration,
    ) -> Vec<(u32, Result<Vec<Frame>>)> {
        let walk = self.walk(Instant::now() + timeout);
        let mut all = Vec::new();
        for &pid in pids {
            let frames = async {
                let apps = walk.find_apps(&self.a11y, pid).await?;
                walk.frames(&apps).await
            };
            all.push((pid, frames.await));
        }
        all
    }

    /// Asks one object again: role, name, states and box, and the boxes of
    /// the scroll areas in `clips`, in one bounded go, and with `alpha`
    /// whether it's fully transparent. In an open `menu`, as the menu's
    /// scan read it.
    pub async fn read(
        &self,
        object: &ObjectId,
        clips: &[ObjectId],
        menu: Option<&ObjectId>,
        alpha: bool,
        timeout: Duration,
    ) -> Result<Fresh> {
        let mut walk = self.walk(Instant::now() + timeout);
        if let Some(menu) = menu {
            walk.enter_menu(menu).await?;
        }
        walk.read_fresh(object, clips, alpha).await
    }

    /// Reads the text of `objects`, each with the part of its window it
    /// can show in and whether its name is its text, eight at a time, all
    /// within `timeout`. `None` for one that didn't answer, has no text,
    /// or shows none of it. Also says why the reading stopped early, if it
    /// did.
    pub async fn read_texts(
        &self,
        objects: &[(&ObjectId, Rect, bool)],
        timeout: Duration,
    ) -> (Vec<Option<TextRead>>, Option<String>) {
        let walk = self.walk(Instant::now() + timeout);
        let reads = stream::iter(objects)
            .map(|&(object, area, named)| {
                let walk = &walk;
                async move { walk.read_text(object, area, named).await.ok().flatten() }
            })
            .buffered(IN_FLIGHT)
            .collect()
            .await;
        (reads, walk.incomplete.take())
    }

    /// Where each of `spans` (characters `start..end` of an object) is in
    /// its window: a box per line, none if the app can't say or there was
    /// nothing to ask. `None` for one the time ran out on: its answer may be
    /// cut short, so it's asked again rather than kept.
    pub async fn locate(
        &self,
        spans: &[Option<(&ObjectId, u32, u32)>],
        timeout: Duration,
    ) -> Vec<Option<Vec<Rect>>> {
        let walk = self.walk(Instant::now() + timeout);
        stream::iter(spans)
            .map(|&span| {
                let walk = &walk;
                async move {
                    let Some((object, start, end)) = span else {
                        return Some(Vec::new());
                    };
                    let boxes = walk.locate(object, start, end).await;
                    (Instant::now() < walk.deadline).then_some(boxes)
                }
            })
            .buffered(IN_FLIGHT)
            .collect()
            .await
    }

    /// Characters `start..end` of an object's text, read again.
    pub async fn read_range(
        &self,
        object: &ObjectId,
        start: u32,
        end: u32,
        timeout: Duration,
    ) -> Result<String> {
        let walk = self.walk(Instant::now() + timeout);
        let text: TextProxy = walk.proxy(object).await?;
        walk.call(text.get_text(offset(start), offset(end))).await
    }
}

/// A text this long is read only from where its visible part starts, and
/// at most this much of it: an editor's whole file isn't on screen.
const LONG_TEXT: i32 = 8_192;

/// The most lines one span is split into, wrapped: a match rarely wraps,
/// but line mode locates whole paragraphs.
const MAX_LINES: usize = 64;

/// One object's text as text mode reads it. Window-relative.
pub struct TextRead {
    pub name: String,
    pub bounds: Rect,
    /// The character offset `content` starts at.
    pub start: u32,
    pub content: String,
}

/// `part`, a line's box, with its `last` character's box in it, if that
/// shows on the same line: a line break can be placed on the next.
fn widened(part: Rect, last: Option<Rect>) -> Rect {
    let level = |last: &Rect| {
        let middle = last.center().y;
        !last.is_empty() && part.y <= middle && middle < part.bottom()
    };
    match last.filter(level) {
        Some(last) => Rect::bounding([part, last]).unwrap_or(part),
        None => part,
    }
}

/// A character offset as AT-SPI takes it.
fn offset(at: u32) -> i32 {
    i32::try_from(at).unwrap_or(i32::MAX)
}

/// The processes with an app on the bus, and when the bus started.
pub struct BusApps {
    pub pids: BTreeSet<u32>,
    /// Its registry's start, in clock ticks since boot.
    started: Option<u64>,
}

impl BusApps {
    /// Whether `pid` started before the bus did. Qt apps (6.12) never
    /// join a bus that restarted after them.
    pub fn predates_bus(&self, pid: u32) -> bool {
        started(pid)
            .zip(self.started)
            .is_some_and(|(app, bus)| app < bus)
    }
}

/// One scan's working state. `Cell` and `RefCell` let the many concurrent
/// requests (all borrowing `&Walk`) bump the counters without `&mut`: they
/// all run on this one thread, so no lock is needed.
struct Walk<'c> {
    conn: &'c zbus::Connection,
    known: &'c RefCell<HashMap<ObjectId, Known>>,
    pids: &'c RefCell<HashMap<String, u32>>,
    toolkits: &'c RefCell<HashMap<String, String>>,
    pages: &'c RefCell<HashMap<ObjectId, Page>>,
    deadline: Instant,
    requests: Cell<usize>,
    incomplete: RefCell<Option<String>>,
    /// In an open menu: its corner, in the coordinates its items report.
    /// Their boxes are measured from it, so they fit the menu's surface:
    /// Qt measures from the menu's own corner, Firefox from its window's.
    /// And what's visible counts as showing: Firefox never says a menu
    /// shows on Wayland, though it said it opened.
    menu: Option<Point>,
}

/// The coordinates to ask an object's text or a point in (see
/// `Walk::text_frame`), and how to turn what comes back into window ones.
#[derive(Debug, Clone, Copy)]
struct TextFrame {
    coords: CoordType,
    /// Added to the app's box to make it the page's window box.
    shift: Point,
    page: Page,
}

impl TextFrame {
    /// A box the app reported, in the window's coordinates.
    fn to_window(self, (x, y, w, h): (i32, i32, i32, i32)) -> Rect {
        self.page
            .to_window(Rect::new(x, y, w, h).offset(self.shift))
    }

    /// A window point, as the app wants it asked.
    fn to_app(self, point: Point) -> Point {
        self.page
            .to_app(point)
            .offset(Point::new(-self.shift.x, -self.shift.y))
    }
}

/// How a page's own window coordinates map onto the real ones (see
/// `Walk::page`): its reported corner `from` is really at `to`, and it
/// counts `scale` of its pixels per logical one.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Page {
    from: Point,
    to: Point,
    scale: f64,
}

impl Page {
    /// A page that reports where it is.
    const SAME: Self = Self {
        from: Point::new(0, 0),
        to: Point::new(0, 0),
        scale: 1.0,
    };

    /// A reported box where it really is, keeping every pixel it touches.
    #[allow(clippy::cast_possible_truncation)] // window pixels, scaled by 1 to 4
    fn to_window(self, rect: Rect) -> Rect {
        if self == Self::SAME {
            return rect;
        }
        let map = |v: i32, from: i32, to: i32, round: fn(f64) -> f64| {
            to + round(f64::from(v - from) / self.scale) as i32
        };
        let x = map(rect.x, self.from.x, self.to.x, f64::floor);
        let y = map(rect.y, self.from.y, self.to.y, f64::floor);
        let right = map(rect.right(), self.from.x, self.to.x, f64::ceil);
        let bottom = map(rect.bottom(), self.from.y, self.to.y, f64::ceil);
        Rect::new(x, y, right - x, bottom - y)
    }

    /// A real point, as the page would report it.
    #[allow(clippy::cast_possible_truncation)] // window pixels, scaled by 1 to 4
    fn to_app(self, point: Point) -> Point {
        let map =
            |v: i32, from: i32, to: i32| from + (f64::from(v - to) * self.scale).round() as i32;
        Point::new(
            map(point.x, self.from.x, self.to.x),
            map(point.y, self.from.y, self.to.y),
        )
    }
}

/// Whether `inner` is inside `outer`, give or take a pixel of rounding.
fn fits(inner: Rect, outer: Rect) -> bool {
    inner.x >= outer.x - 1
        && inner.y >= outer.y - 1
        && inner.right() <= outer.right() + 1
        && inner.bottom() <= outer.bottom() + 1
}

/// A node waiting to be read, with what the walk knows from its parent.
struct Pending {
    object: ObjectId,
    parent: Option<usize>,
    in_document: bool,
    /// The parent reported no states at all: a bridge between processes.
    bridged: bool,
    /// How its page's boxes map onto the window (see `Walk::page`).
    page: Page,
}

impl<'c> Walk<'c> {
    fn new(
        conn: &'c zbus::Connection,
        known: &'c RefCell<HashMap<ObjectId, Known>>,
        pids: &'c RefCell<HashMap<String, u32>>,
        toolkits: &'c RefCell<HashMap<String, String>>,
        pages: &'c RefCell<HashMap<ObjectId, Page>>,
        deadline: Instant,
    ) -> Self {
        Self {
            conn,
            known,
            pids,
            toolkits,
            pages,
            deadline,
            requests: Cell::new(0),
            incomplete: RefCell::new(None),
            menu: None,
        }
    }

    /// Reads boxes from here on as inside the open `menu` (see `Walk::menu`).
    async fn enter_menu(&mut self, menu: &ObjectId) -> Result<()> {
        self.menu = Some(self.extents(menu).await?.origin());
        Ok(())
    }

    fn stats(&self, nodes: usize, started: Instant) -> Stats {
        Stats {
            ms: millis(started.elapsed()),
            nodes,
            requests: self.requests.get(),
            incomplete: self.incomplete.take(),
            no_tree: None,
        }
    }

    /// Records the first reason the scan is incomplete; later ones add nothing.
    fn mark_incomplete(&self, why: impl Into<String>) {
        self.incomplete
            .borrow_mut()
            .get_or_insert_with(|| why.into());
    }

    /// Runs one D-Bus call against the scan's deadline and counts it.
    async fn call<T, E>(&self, request: impl Future<Output = Result<T, E>>) -> Result<T>
    where
        E: std::error::Error + Send + Sync + 'static,
    {
        self.requests.set(self.requests.get() + 1);
        let deadline = tokio::time::Instant::from_std(self.deadline);
        // `timeout_at` wraps the call's own `Result` in another one: the
        // outer `Err` means the deadline passed first.
        let Ok(result) = tokio::time::timeout_at(deadline, request).await else {
            self.mark_incomplete("time limit");
            bail!("time limit");
        };
        Ok(result?)
    }

    /// Builds a proxy of any AT-SPI interface for one object. Generic over
    /// `P`: the same code makes an `AccessibleProxy`, a `ComponentProxy` or
    /// an `ActionProxy`, whichever the caller's type asks for. Property
    /// caching is off, so no proxy fetches anything it wasn't asked for.
    async fn proxy<P>(&self, object: &ObjectId) -> Result<P>
    where
        P: From<zbus::Proxy<'static>> + zbus::proxy::Defaults,
    {
        Ok(zbus::proxy::Builder::<P>::new(self.conn)
            .destination(object.bus.clone())?
            .path(object.path.clone())?
            .cache_properties(CacheProperties::No)
            .build()
            .await?)
    }

    /// Step 1: the apps of process `pid`; none if it isn't on the bus. Most
    /// processes have one, but Quickshell registers a second, empty one
    /// before the one with its frames (2026-10-24).
    async fn find_apps(&self, a11y: &AccessibilityConnection, pid: u32) -> Result<Vec<ObjectId>> {
        let registry = a11y.root_accessible_on_registry().await?;
        let apps = self.call(registry.get_children()).await?;
        let dbus = zbus::fdo::DBusProxy::new(self.conn).await?;
        let mut found = Vec::new();
        for candidate in &apps {
            let Some(bus) = candidate.name() else {
                continue;
            };
            let known = self.pids.borrow().get(bus.as_str()).copied();
            let owner = match known {
                Some(owner) => Some(owner),
                // Apps registered with a dead socket (Steam) fail here; skip
                // them, and ask again next time.
                None => self
                    .call(dbus.get_connection_unix_process_id(bus.clone().into()))
                    .await
                    .ok()
                    .inspect(|&owner| {
                        self.pids.borrow_mut().insert(bus.to_string(), owner);
                    }),
            };
            if owner == Some(pid) {
                found.push(object_id(candidate));
            }
        }
        // A skipped app may have been this one, if the time ran out.
        if let Some(why) = self.incomplete.borrow().as_ref() {
            bail!("looking for pid {pid}: {why}");
        }
        Ok(found)
    }

    /// When the bus started: its registry starts with it.
    async fn bus_started(&self) -> Option<u64> {
        let dbus = zbus::fdo::DBusProxy::new(self.conn).await.ok()?;
        let registry = "org.a11y.atspi.Registry".try_into().ok()?;
        let pid = self
            .call(dbus.get_connection_unix_process_id(registry))
            .await
            .ok()?;
        started(pid)
    }

    /// The showing top-level frames of `apps`, boxed in screen coordinates.
    async fn frames(&self, apps: &[ObjectId]) -> Result<Vec<Frame>> {
        let mut frames = Vec::new();
        for app in apps {
            frames.extend(self.frames_of(app).await?);
        }
        Ok(frames)
    }

    async fn frames_of(&self, app: &ObjectId) -> Result<Vec<Frame>> {
        let app: AccessibleProxy = self.proxy(app).await?;
        let mut frames = Vec::new();
        for child in self.call(app.get_children()).await? {
            let object = object_id(&child);
            let accessible: AccessibleProxy = self.proxy(&object).await?;
            if !self
                .call(accessible.get_state())
                .await?
                .contains(State::Showing)
            {
                continue;
            }
            let component: ComponentProxy = self.proxy(&object).await?;
            let (x, y, w, h) = self.call(component.get_extents(CoordType::Screen)).await?;
            frames.push(Frame {
                object,
                rect: Rect::new(x, y, w, h),
            });
        }
        Ok(frames)
    }

    /// Steps 1 and 2: the frames of `window` in the tree, and where each
    /// one's coordinates start inside the window (see [`frame_offset`]).
    async fn find_frames(
        &self,
        a11y: &AccessibilityConnection,
        window: &Window,
    ) -> Result<Vec<(ObjectId, Point)>> {
        let apps = self.find_apps(a11y, window.pid).await?;
        if apps.is_empty() {
            // Qt apps don't rejoin a restarted bus (Qt 6.12), and Chromium and
            // Electron apps don't join without the flag and the variable:
            // Chromium 158 ignores the flag alone.
            let bus = self.bus_started().await;
            if started(window.pid)
                .zip(bus)
                .is_some_and(|(app, bus)| app < bus)
            {
                bail!(
                    "pid {} isn't on the accessibility bus, which restarted after it started: \
                     reopen it so wayhint can see its controls",
                    window.pid
                );
            }
            bail!(
                "pid {} isn't on the accessibility bus, so wayhint can't see its controls \
                 (Chromium and Electron apps join it with --force-renderer-accessibility \
                 and ACCESSIBILITY_ENABLED=1 in their environment)",
                window.pid
            );
        }

        let mut frames = Vec::new();
        for app in &apps {
            let app: AccessibleProxy = self.proxy(app).await?;
            for frame in self.call(app.get_children()).await? {
                let id = object_id(&frame);
                let proxy: AccessibleProxy = self.proxy(&id).await?;
                let component: ComponentProxy = self.proxy(&id).await?;
                let (name, states, screen) = tokio::join!(
                    self.call(proxy.name()),
                    self.call(proxy.get_state()),
                    self.call(component.get_extents(CoordType::Screen))
                );
                let screen = screen.ok().map(|(x, y, w, h)| Rect::new(x, y, w, h));
                let active = states.unwrap_or_default().contains(State::Active);
                frames.push((id, name.unwrap_or_default(), active, screen));
            }
        }
        let boxes: Vec<Option<Rect>> = frames.iter().map(|f| f.3).collect();
        let picked = pick_frames(&frames, &window.title, window.focused, window.rect);
        if picked.is_empty() {
            bail!(
                "{} windows and none is clearly {:?}",
                frames.len(),
                window.title
            );
        }
        Ok(picked
            .into_iter()
            .map(|(id, _, _, screen)| (id.clone(), frame_offset(&boxes, *screen, window.rect)))
            .collect())
    }

    /// Steps 3 and 4, from `frame`.
    async fn scan(
        &self,
        window: &Window,
        frame: ObjectId,
        bounds: Bounds,
        started: Instant,
    ) -> (Tree, Stats) {
        let nodes = self.read_tree(frame, window.rect, bounds.nodes).await;
        let mut tree = Tree {
            window: window.clone(),
            offset: Point::default(),
            nodes,
        };
        self.read_candidates(&mut tree, bounds.alpha).await;
        self.read_scroll_areas(&mut tree).await;
        self.read_covers(&mut tree, bounds.alpha).await;
        let stats = self.stats(tree.nodes.len(), started);
        (tree, stats)
    }

    /// Step 3: breadth-first walk from the frame.
    async fn read_tree(&self, frame: ObjectId, window: Rect, budget: usize) -> Vec<Node> {
        let mut nodes = Vec::new();
        let mut level = vec![Pending {
            object: frame,
            parent: None,
            in_document: false,
            bridged: false,
            page: Page::SAME,
        }];
        while !level.is_empty() {
            if nodes.len() + level.len() > budget {
                self.mark_incomplete(format!("node budget ({budget})"));
                level.truncate(budget.saturating_sub(nodes.len()));
            }
            // `buffered` keeps the results in order, so the same window
            // gives the same node order every time.
            let results: Vec<_> = stream::iter(level.drain(..))
                .map(|pending| self.read_node(pending, window))
                .buffered(IN_FLIGHT)
                .collect()
                .await;
            let mut next = Vec::new();
            for result in results {
                // An object that vanished mid-walk is normal (a tooltip
                // closing); it's left out, and its children with it.
                let Ok((node, children, in_document, stateless, page)) = result else {
                    continue;
                };
                let parent = Some(nodes.len());
                next.extend(children.into_iter().map(|object| Pending {
                    object,
                    parent,
                    in_document,
                    bridged: stateless,
                    page,
                }));
                nodes.push(node);
            }
            level = next;
            if Instant::now() >= self.deadline {
                self.mark_incomplete("time limit");
                break;
            }
        }
        nodes
    }

    /// One node: its states, and its role and interfaces unless known, all
    /// at once; its box when the walk rule needs it; and its children if
    /// worth entering.
    async fn read_node(
        &self,
        pending: Pending,
        window: Rect,
    ) -> Result<(Node, Vec<ObjectId>, bool, bool, Page)> {
        let proxy: AccessibleProxy = self.proxy(&pending.object).await?;
        let (states, known) = tokio::join!(
            self.call(proxy.get_state()),
            self.known(&proxy, &pending.object)
        );
        let (states, known) = (states?, known?);
        let stateless = states.is_empty();
        let mut states = states_from(states);
        let (role, interfaces) = (known.role, known.interfaces);
        states.showing |= self.menu.is_some() && states.visible;
        let component = interfaces.contains(Interface::Component);

        let document = DOCUMENT_ROLES.contains(&role.as_str());
        let page = if document && !pending.in_document {
            self.page(&pending.object).await
        } else {
            pending.page
        };
        // A refresh can find the page reporting its real place again.
        if page == Page::SAME {
            self.pages.borrow_mut().remove(&pending.object);
        } else {
            self.pages.borrow_mut().insert(pending.object.clone(), page);
        }
        let needs_box = pending.in_document && !states.showing && states.visible && component;
        let bounds = if needs_box {
            Some(self.extents(&pending.object).await?)
        } else {
            None
        };
        let bridge = stateless || pending.bridged;
        let children = if worth_entering(
            states,
            document,
            pending.in_document,
            bridge,
            bounds,
            window,
        ) {
            self.children(&pending.object).await?
        } else {
            Vec::new()
        };
        let node = Node {
            object: pending.object,
            parent: pending.parent,
            role,
            states,
            action: interfaces.contains(Interface::Action),
            component,
            text: interfaces.contains(Interface::Text),
            bounds,
            details: None,
            covers: Vec::new(),
        };
        Ok((
            node,
            children,
            pending.in_document || document,
            stateless,
            page,
        ))
    }

    /// How a page's boxes map onto its window. Chromium (158, Wayland) at
    /// scale 2 can measure a page in a frame of its own: twice its size
    /// from the window's corner, or its true size but twice as far down.
    /// Its toolbars and the pane holding the page are right, and a page
    /// never draws outside that pane, so a page that reports itself
    /// sticking out is mapped onto it. Every other page, and every other
    /// app's, is left as it says.
    async fn page(&self, page: &ObjectId) -> Page {
        if self.toolkit_name(page).await.as_deref() != Some("Chromium") {
            return Page::SAME;
        }
        let holder = async {
            let accessible: AccessibleProxy = self.proxy(page).await?;
            let holder = object_id(&self.call(accessible.parent()).await?);
            self.raw_extents(&holder, CoordType::Window).await
        };
        let (page, holder) = tokio::join!(self.raw_extents(page, CoordType::Window), holder);
        match (page, holder) {
            (Ok(page), Ok(holder)) if !holder.is_empty() && !fits(page, holder) => {
                // A page a few pixels wider than its pane is a stale size,
                // not a scale: there are none below 1.25.
                let scale = f64::from(page.w) / f64::from(holder.w);
                Page {
                    from: page.origin(),
                    to: holder.origin(),
                    scale: if scale >= 1.2 { scale } else { 1.0 },
                }
            }
            _ => Page::SAME,
        }
    }

    /// `object`'s children, asked as plain D-Bus: atspi's proxy wants each
    /// child's bus to be a unique name (`:1.42`), and the GTK web view's page root
    /// is in its web process under a well-known one
    /// (`org.webkit.app-….WebProcess-…`), which fails the whole reply.
    async fn children(&self, object: &ObjectId) -> Result<Vec<ObjectId>> {
        let reply = self
            .call(self.conn.call_method(
                Some(object.bus.as_str()),
                object.path.as_str(),
                Some("org.a11y.atspi.Accessible"),
                "GetChildren",
                &(),
            ))
            .await?;
        let children: Vec<(String, zbus::zvariant::OwnedObjectPath)> =
            reply.body().deserialize()?;
        Ok(children
            .into_iter()
            .map(|(bus, path)| ObjectId {
                bus,
                path: path.to_string(),
            })
            .collect())
    }

    /// `object`'s role and interfaces: as read before, else asked now.
    async fn known(&self, proxy: &AccessibleProxy<'_>, object: &ObjectId) -> Result<Known> {
        if let Some(known) = self.known.borrow().get(object) {
            return Ok(known.clone());
        }
        let (role, interfaces) = tokio::join!(
            self.call(proxy.get_role()),
            self.call(proxy.get_interfaces())
        );
        let role = match role {
            Ok(role) => role.name().to_string(),
            // atspi 0.30's Role stops at 129; GTK4's switch is 130. Ask for
            // the name instead.
            Err(_) => self.call(proxy.get_role_name()).await?,
        };
        let known = Known {
            role,
            interfaces: interfaces?,
            actions: None,
        };
        self.known
            .borrow_mut()
            .insert(object.clone(), known.clone());
        Ok(known)
    }

    async fn extents(&self, object: &ObjectId) -> Result<Rect> {
        self.extents_in(object, CoordType::Window).await
    }

    async fn extents_in(&self, object: &ObjectId, coords: CoordType) -> Result<Rect> {
        let rect = self.raw_extents(object, coords).await?;
        Ok(match self.menu {
            Some(corner) if coords == CoordType::Window => {
                rect.offset(Point::new(-corner.x, -corner.y))
            }
            _ if coords == CoordType::Window => self.page_of(object).to_window(rect),
            _ => rect,
        })
    }

    /// The box as the app reports it.
    async fn raw_extents(&self, object: &ObjectId, coords: CoordType) -> Result<Rect> {
        let component: ComponentProxy = self.proxy(object).await?;
        let (x, y, w, h) = self.call(component.get_extents(coords)).await?;
        Ok(Rect::new(x, y, w, h))
    }

    /// How the object's page maps onto the window (see [`Walk::page`]).
    fn page_of(&self, object: &ObjectId) -> Page {
        self.pages
            .borrow()
            .get(object)
            .copied()
            .unwrap_or(Page::SAME)
    }

    /// The coordinates to ask an object's text or a point in, and how far
    /// to move what comes back to make it window-relative.
    ///
    /// Window coordinates, except in Chromium (Electron too): its text in
    /// window coordinates is measured from the page's corner, not the
    /// window's (`kRootFrame`), so a match there lands a toolbar's height
    /// off. Its screen coordinates are one frame for text and boxes alike,
    /// so the object's own box says how far screen is from window. Not for
    /// every app: GTK4 has no screen coordinates for text.
    async fn text_frame(&self, object: &ObjectId) -> TextFrame {
        let page = self.page_of(object);
        let window = TextFrame {
            coords: CoordType::Window,
            shift: Point::default(),
            page,
        };
        if self.toolkit_name(object).await.as_deref() != Some("Chromium") {
            return window;
        }
        let (on_window, on_screen) = tokio::join!(
            self.raw_extents(object, CoordType::Window),
            self.raw_extents(object, CoordType::Screen)
        );
        match (on_window, on_screen) {
            (Ok(w), Ok(s)) => {
                let corner = self.menu.unwrap_or_default();
                TextFrame {
                    coords: CoordType::Screen,
                    shift: Point::new(w.x - s.x - corner.x, w.y - s.y - corner.y),
                    page,
                }
            }
            _ => window,
        }
    }

    /// The app's toolkit, to keep its coordinate and range quirks local.
    /// Asked once per bus name; a failed answer is asked again.
    async fn toolkit_name(&self, object: &ObjectId) -> Option<String> {
        if let Some(known) = self.toolkits.borrow().get(&object.bus) {
            return Some(known.clone());
        }
        let root = ObjectId {
            bus: object.bus.clone(),
            path: "/org/a11y/atspi/accessible/root".into(),
        };
        let app = self.proxy::<ApplicationProxy>(&root).await.ok()?;
        let name = self.call(app.toolkit_name()).await.ok()?;
        self.toolkits
            .borrow_mut()
            .insert(object.bus.clone(), name.clone());
        Some(name)
    }

    /// Name, box and action names of one candidate.
    async fn details(&self, node: &Node, alpha: bool) -> Result<(Details, Rect)> {
        let accessible: AccessibleProxy = self.proxy(&node.object).await?;
        let name = self.call(accessible.name());
        let bounds = self.extents(&node.object);
        let hidden = async { alpha && self.transparent(&node.object).await };
        let actions = async {
            if !node.action {
                return Ok(Vec::new());
            }
            let known = self.known.borrow().get(&node.object).cloned();
            if let Some(names) = known.and_then(|known| known.actions) {
                return Ok(names);
            }
            // `GetActions` comes back empty or garbled through atspi 0.30
            // (Chromium, Firefox); one `GetName(i)` per action is reliable.
            let action: ActionProxy = self.proxy(&node.object).await?;
            let count = self.call(action.n_actions()).await?;
            let mut names = Vec::new();
            for i in 0..count {
                names.push(self.call(action.get_name(i)).await?);
            }
            if let Some(known) = self.known.borrow_mut().get_mut(&node.object) {
                known.actions = Some(names.clone());
            }
            Ok::<_, anyhow::Error>(names)
        };
        let (details, hidden) =
            tokio::join!(async { tokio::try_join!(name, bounds, actions) }, hidden);
        let (name, bounds, actions) = details?;
        Ok((
            Details {
                name,
                actions,
                hidden,
            },
            bounds,
        ))
    }

    /// Whether the app says `object` is fully transparent; not if it
    /// doesn't answer.
    async fn transparent(&self, object: &ObjectId) -> bool {
        let Ok(component) = self.proxy::<ComponentProxy<'_>>(object).await else {
            return false;
        };
        self.call(component.get_alpha())
            .await
            .is_ok_and(|alpha| alpha == 0.0)
    }

    /// Step 4a: details for every candidate, eight at a time.
    async fn read_candidates(&self, tree: &mut Tree, alpha: bool) {
        let wanted: Vec<usize> = (0..tree.nodes.len())
            .filter(|&i| filter::is_candidate(&tree.nodes[i]))
            .collect();
        let nodes = &tree.nodes;
        let results: Vec<_> = stream::iter(&wanted)
            .map(|&i| self.details(&nodes[i], alpha))
            .buffered(IN_FLIGHT)
            .collect()
            .await;
        for (i, result) in wanted.into_iter().zip(results) {
            if let Ok((details, bounds)) = result {
                tree.nodes[i].details = Some(details);
                tree.nodes[i].bounds = Some(bounds);
            }
        }
    }

    /// Step 4b: boxes of the scroll areas above candidates, for clipping,
    /// and above text text mode may read.
    async fn read_scroll_areas(&self, tree: &mut Tree) {
        let scrollers = filter::scroll_areas(tree);
        let wanted: BTreeSet<usize> = (0..tree.nodes.len())
            .filter(|&i| tree.nodes[i].details.is_some() || filter::has_text(&tree.nodes[i]))
            .flat_map(|i| tree.ancestors(i))
            .filter(|a| scrollers.contains(a) && tree.nodes[*a].bounds.is_none())
            .collect();
        let nodes = &tree.nodes;
        let results: Vec<_> = stream::iter(&wanted)
            .map(|&i| self.extents(&nodes[i].object))
            .buffered(IN_FLIGHT)
            .collect()
            .await;
        // A failed read stays `None`, and the filter drops everything inside
        // that scroll area rather than guess what's in view.
        for (i, result) in wanted.into_iter().zip(results) {
            tree.nodes[i].bounds = result.ok();
        }
    }

    /// Step 5: the boxes drawn over each kept target that overlaps another
    /// (`filter::overlapping`), from the app's own hit test. AT-SPI's
    /// states and boxes ignore stacking and clipping: rows scrolled under a
    /// pinned header or tab bar still say "showing" (web views, Qt Quick), and
    /// only the app knows which of two overlapping things is on top.
    async fn read_covers(&self, tree: &mut Tree, alpha: bool) {
        let filtered = filter::filter(tree, alpha);
        let suspects = filter::overlapping(tree, &filtered.kept);
        if suspects.is_empty() {
            return;
        }
        let kept: BTreeSet<usize> = filtered.kept.iter().map(|k| k.node).collect();
        let at: HashMap<&ObjectId, usize> = tree
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (&n.object, i))
            .collect();
        let read = &*tree;
        let found: Vec<Vec<Rect>> = stream::iter(&suspects)
            .map(|&(target, start)| self.covers(read, &at, &kept, target, start))
            .buffered(IN_FLIGHT)
            .collect()
            .await;
        for ((target, _), covers) in suspects.iter().zip(found) {
            tree.nodes[target.node].covers = covers;
        }
    }

    /// The boxes over `target`, hit testing the middle of what's left of
    /// it until the target answers there. Asked from `start`, the nearest
    /// node above it and what it overlaps.
    async fn covers(
        &self,
        tree: &Tree,
        at: &HashMap<&ObjectId, usize>,
        kept: &BTreeSet<usize>,
        target: Kept,
        start: usize,
    ) -> Vec<Rect> {
        let Some(start) = std::iter::once(start)
            .chain(tree.ancestors(start))
            .find(|&n| tree.nodes[n].component)
        else {
            return Vec::new();
        };
        let frame = self.text_frame(&tree.nodes[start].object).await;
        let mut covers = Vec::new();
        for probe in 0..=PROBES {
            let Some(left) = filter::uncovered(target.visible, &covers) else {
                break;
            };
            if probe == PROBES {
                covers.push(left);
                break;
            }
            let point = frame.to_app(left.center());
            let point = match frame.coords {
                CoordType::Screen => point,
                _ => self.menu.map_or(point, |c| point.offset(c)),
            };
            match self
                .on_top(tree, at, kept, target.node, start, point, frame.coords)
                .await
            {
                Some(cover) => covers.push(cover),
                None => break,
            }
        }
        covers
    }

    /// The box of what the app draws at `point` over `target`, asking from
    /// `start` down: the first kept target on the way, else the deepest
    /// object the scan knows. `None` when the target or something inside it
    /// answers, or when the app can't say: a target is kept unless the app
    /// says something else is on top.
    #[allow(clippy::too_many_arguments)]
    async fn on_top(
        &self,
        tree: &Tree,
        at: &HashMap<&ObjectId, usize>,
        kept: &BTreeSet<usize>,
        target: usize,
        start: usize,
        point: Point,
        coords: CoordType,
    ) -> Option<Rect> {
        let mut asking = tree.nodes[start].object.clone();
        let mut over = None;
        for _ in 0..HIT_DEPTH {
            let component: ComponentProxy = self.proxy(&asking).await.ok()?;
            let hit = self
                .call(component.get_accessible_at_point(point.x, point.y, coords))
                .await
                .ok()?;
            let hit = object_id(&hit);
            if hit.bus.is_empty() || hit.path == NULL_PATH || hit == asking {
                break;
            }
            if let Some(&n) = at.get(&hit) {
                if n == target || tree.is_inside(n, target) {
                    return None;
                }
                if !tree.is_inside(target, n) {
                    if kept.contains(&n) {
                        return tree.nodes[n].bounds;
                    }
                    over = Some(n);
                }
            }
            asking = hit;
        }
        let n = over?;
        match tree.nodes[n].bounds {
            Some(b) => Some(b),
            None => self.extents(&tree.nodes[n].object).await.ok(),
        }
        .filter(|b| !b.is_empty())
    }

    /// One object's text, if any of it shows in `area`: its name when
    /// that's `named` its text. Name, box and length come at once; a long
    /// text is read from the offset at the area's top-left corner to the
    /// one at its bottom-right.
    async fn read_text(
        &self,
        object: &ObjectId,
        area: Rect,
        named: bool,
    ) -> Result<Option<TextRead>> {
        let accessible: AccessibleProxy = self.proxy(object).await?;
        if named {
            let (name, bounds) = tokio::join!(self.call(accessible.name()), self.extents(object));
            let (name, bounds) = (name?, bounds?);
            let shows = !name.trim().is_empty() && bounds.intersect(area).is_some();
            return Ok(shows.then(|| TextRead {
                content: name.clone(),
                name,
                bounds,
                start: 0,
            }));
        }
        let text: TextProxy = self.proxy(object).await?;
        let (name, bounds, count) = tokio::join!(
            self.call(accessible.name()),
            self.extents(object),
            self.call(text.character_count())
        );
        let (bounds, count) = (bounds?, count?);
        // An empty box says nothing, as in the walk rule.
        let shown = if bounds.is_empty() {
            Some(area)
        } else {
            bounds.intersect(area)
        };
        let Some(shown) = shown.filter(|_| count > 0) else {
            return Ok(None);
        };
        let (start, end) = if count <= LONG_TEXT {
            (0, count)
        } else {
            let frame = self.text_frame(object).await;
            let at = |x: i32, y: i32| {
                let point = frame.to_app(Point::new(x, y));
                text.get_offset_at_point(point.x, point.y, frame.coords)
            };
            let (first, last) = tokio::join!(
                self.call(at(shown.x, shown.y)),
                self.call(at(shown.right() - 1, shown.bottom() - 1))
            );
            // -1 is the app's "no character there".
            let start = first.ok().filter(|&f| f >= 0).unwrap_or(0);
            let end = last.ok().filter(|&l| l >= start).map_or(count, |l| l + 1);
            (start, end.min(count).min(start + LONG_TEXT))
        };
        let content = self.call(text.get_text(start, end)).await?;
        Ok(Some(TextRead {
            name: name.unwrap_or_default(),
            bounds,
            start: u32::try_from(start).unwrap_or(0),
            content,
        }))
    }

    /// Where characters `start..end` of an object are, a box per line.
    /// A box taller than a line and a half, by the height of the match's
    /// first character, is wrapped: it's split where the line it starts
    /// on ends, and so on. Each line's box takes in its last character's
    /// own box too: GTK 4.24's text view says a range on one line is its
    /// first character. Nothing if the app can't say.
    async fn locate(&self, object: &ObjectId, start: u32, end: u32) -> Vec<Rect> {
        let Ok(text) = self.proxy::<TextProxy>(object).await else {
            return Vec::new();
        };
        let text = &text;
        let frame = self.text_frame(object).await;
        let (mut from, end) = (offset(start), offset(end));
        // GTK 4.24 subtracts one from an exclusive endpoint and reports an
        // empty character box. Probe the single-character range so corrected
        // GTK versions and other toolkits keep their normal endpoints.
        let single = self
            .call(text.get_range_extents(from, from.saturating_add(1), frame.coords))
            .await
            .ok();
        let extra = i32::from(
            matches!(single, Some((_, _, 0, 0)))
                && self.toolkit_name(object).await.as_deref() == Some("GTK"),
        );
        let range = move |from: i32, to: i32| async move {
            let request = text.get_range_extents(from, to.saturating_add(extra), frame.coords);
            Some(frame.to_window(self.call(request).await.ok()?)).filter(|r| !r.is_empty())
        };
        // The character before `to`, the last of a range ending there.
        let before = move |to: i32| async move {
            let request = text.get_character_extents(to.saturating_sub(1), frame.coords);
            self.call(request).await.ok().map(|e| frame.to_window(e))
        };
        let mut parts = Vec::new();
        for _ in 0..MAX_LINES {
            let (whole, first, last) = tokio::join!(
                range(from, end),
                self.call(text.get_character_extents(from, frame.coords)),
                before(end)
            );
            let Some(whole) = whole else { break };
            let line = first.map_or(0, |e| frame.to_window(e).h);
            let line = if line <= 0 && extra != 0 {
                range(from, from.saturating_add(1)).await.map_or(0, |r| r.h)
            } else {
                line
            };
            let wrapped = line > 0 && whole.h * 2 > line * 3;
            let line_end = if wrapped {
                self.call(text.get_string_at_offset(from, Granularity::Line))
                    .await
                    .map_or(end, |(_, _, line_end)| line_end)
            } else {
                end
            };
            if line_end <= from || line_end >= end {
                parts.push(widened(whole, last));
                break;
            }
            if let Some(part) = range(from, line_end).await {
                parts.push(widened(part, before(line_end).await));
            }
            from = line_end;
        }
        parts
    }

    /// The re-check's read of one object and the scroll areas above it.
    async fn read_fresh(
        &self,
        object: &ObjectId,
        clips: &[ObjectId],
        alpha: bool,
    ) -> Result<Fresh> {
        let accessible: AccessibleProxy = self.proxy(object).await?;
        // A scroll area that fails to answer is `None`, not an error: the
        // object itself answered, and the verdict says which part didn't.
        let clips = future::join_all(clips.iter().map(|c| async { self.extents(c).await.ok() }));
        let hidden = async { alpha && self.transparent(object).await };
        let (role, name, states, bounds, clips, hidden) = tokio::join!(
            self.call(accessible.get_role()),
            self.call(accessible.name()),
            self.call(accessible.get_state()),
            self.extents(object),
            clips,
            hidden,
        );
        let role = match role {
            Ok(role) => role.name().to_string(),
            Err(_) => self.call(accessible.get_role_name()).await?,
        };
        let mut states = states_from(states?);
        states.showing |= self.menu.is_some() && states.visible;
        Ok(Fresh {
            role,
            name: name?,
            states,
            bounds: bounds?,
            clips,
            hidden,
        })
    }
}

/// The walk rule, settled on a live YouTube page (2026-10-20):
///
/// - Showing: always go in.
/// - Outside a document: go into what's visible, but not into a document
///   that isn't showing (Firefox's background tabs). Also go through a
///   bridge: a node with no states at all, and its children. The GTK web view
///   (Tauri apps) joins the page to the window through two of them, a
///   socket and the page process's root, and its scroll pane under them
///   isn't visible either (2026-11-01, webkit2gtk-4.1 2.54). A hidden
///   widget still says enabled or sensitive, so it stays out.
/// - Inside a document: Firefox never marks a real page's containers
///   "showing", so go into what's visible and not wholly outside the
///   window. An empty box says nothing (YouTube's custom elements report
///   0x0), so look inside.
///
/// That finds the same targets as entering everything visible, at half the
/// cost (38 ms and 925 nodes, against 79 ms and 1,793).
fn worth_entering(
    states: States,
    document: bool,
    in_document: bool,
    bridge: bool,
    bounds: Option<Rect>,
    window: Rect,
) -> bool {
    if states.showing {
        true
    } else if !in_document {
        (states.visible || bridge) && !document
    } else {
        states.visible
            && bounds.is_none_or(|b| {
                b.is_empty()
                    || (b.x < window.w && b.y < window.h && b.right() > 0 && b.bottom() > 0)
            })
    }
}

/// An app's top-level frame: its id, name, whether it's active, and its box
/// in screen coordinates, if it gave one.
type TopFrame = (ObjectId, String, bool, Option<Rect>);

/// Where `frame`'s coordinates start inside `window`, both screen boxes.
/// An app's frames are its windows, each measuring from its own corner, but
/// Steam (XWayland) draws its store as a frame of its own inside the main
/// one: 92 px down, its boxes would land that far up. Screen coordinates say
/// where it is only when one of the app's `frames` is exactly the window:
/// on Wayland an app's screen is its window, and a scaled XWayland app
/// counts in other pixels. Otherwise zero.
fn frame_offset(frames: &[Option<Rect>], frame: Option<Rect>, window: Rect) -> Point {
    let trusted = frames.contains(&Some(window));
    match frame {
        Some(frame) if trusted && window.intersect(frame) == Some(frame) => {
            let (at, corner) = (frame.origin(), window.origin());
            Point::new(at.x - corner.x, at.y - corner.y)
        }
        _ => Point::default(),
    }
}

/// The frames of the window with `title` and box `window`: the one whose
/// name is the title, or else the title with notes in it ([`annotates`]).
/// Several with that title (two Chromium windows on "New Tab"), or none:
/// the frames its box picks ([`frames_by_box`]), else the one active frame
/// among them, but only for the focused window. "Active" means focused, so
/// for any other window the active frame is a different
/// window of the same app, and its targets would be drawn over this window.
/// Still not exactly one: nothing, so the caller refuses instead of
/// guessing.
///
/// The returned references borrow from `frames`, and the lifetime `'f`
/// says so: the caller can't drop the list while holding the answer.
fn pick_frames<'f>(
    frames: &'f [TopFrame],
    title: &str,
    focused: bool,
    window: Rect,
) -> Vec<&'f TopFrame> {
    let mut by_title: Vec<_> = frames.iter().filter(|f| f.1 == title).collect();
    if by_title.is_empty() {
        by_title = frames.iter().filter(|f| annotates(&f.1, title)).collect();
    }
    if let [one] = by_title.as_slice() {
        return vec![one];
    }
    let boxed = frames_by_box(frames, window);
    if !boxed.is_empty() {
        return boxed;
    }
    if !focused {
        return Vec::new();
    }
    let pool = if by_title.is_empty() {
        frames.iter().collect()
    } else {
        by_title
    };
    match pool.as_slice() {
        [one] => vec![one],
        many => match many.iter().filter(|f| f.2).collect::<Vec<_>>().as_slice() {
            [one] => vec![one],
            _ => Vec::new(),
        },
    }
}

/// Whether `name` is `title` with notes before the app's name. Chromium
/// tells a screen reader more than its title bar shows, in the user's
/// language: "Inbox - Chromium" is named "Inbox - Part of group Work -
/// Chromium".
fn annotates(name: &str, title: &str) -> bool {
    title.rsplit_once(" - ").is_some_and(|(page, app)| {
        name.strip_prefix(page)
            .and_then(|rest| rest.strip_suffix(app))
            .is_some_and(|notes| notes.starts_with(" - ") && notes.ends_with(" - "))
    })
}

/// The frames of a window when none has its title (Steam's frames are all
/// blank, 2026-12-03): the one frame that is exactly the window, then any
/// frame drawn inside it that covers at least half of it, as Steam's store
/// page under its menu bar and tabs. Steam's menus claim showing while
/// hidden, but each is a sliver of the window. On Wayland every frame
/// starts at the screen's corner, so one at the window's own corner is
/// another window of the app, not one drawn inside. Not exactly one frame
/// the window's box: none.
fn frames_by_box(frames: &[TopFrame], window: Rect) -> Vec<&TopFrame> {
    let mut whole = frames.iter().filter(|f| f.3 == Some(window));
    let (Some(main), None) = (whole.next(), whole.next()) else {
        return Vec::new();
    };
    let inside = frames.iter().filter(|f| {
        f.3.is_some_and(|r| {
            r.origin() != window.origin()
                && window.intersect(r) == Some(r)
                && 2 * r.area() >= window.area()
        })
    });
    std::iter::once(main).chain(inside).collect()
}

fn object_id(object: &ObjectRefOwned) -> ObjectId {
    ObjectId {
        bus: object.name_as_str().unwrap_or_default().to_string(),
        path: object.path_as_str().to_string(),
    }
}

fn states_from(set: StateSet) -> States {
    States {
        showing: set.contains(State::Showing),
        visible: set.contains(State::Visible),
        enabled: set.contains(State::Enabled),
        sensitive: set.contains(State::Sensitive),
        focusable: set.contains(State::Focusable),
        editable: set.contains(State::Editable),
        selectable: set.contains(State::Selectable),
        active: set.contains(State::Active),
    }
}

/// Milliseconds with one decimal, for stats people read.
pub fn millis(d: Duration) -> f64 {
    (d.as_secs_f64() * 10_000.0).round() / 10.0
}

/// When process `pid` started, in clock ticks since boot.
fn started(pid: u32) -> Option<u64> {
    start_time(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
}

/// Field 22 of a `/proc/<pid>/stat` line. The name, field 2, is in
/// parentheses and may hold spaces, so count from after it.
fn start_time(stat: &str) -> Option<u64> {
    stat.rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(19)?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_takes_in_its_last_character_but_not_one_on_the_next_line() {
        // GTK 4.24's text view: "alpha one" said to be its "a".
        let first = Rect::new(60, 60, 8, 18);
        let last = Rect::new(119, 60, 9, 18);
        assert_eq!(widened(first, Some(last)), Rect::new(60, 60, 68, 18));
        let break_below = Rect::new(60, 78, 9, 18);
        assert_eq!(widened(first, Some(break_below)), first);
        assert_eq!(widened(first, Some(Rect::default())), first);
        assert_eq!(widened(first, None), first);
    }

    struct RangeApp(&'static str);

    #[zbus::interface(name = "org.a11y.atspi.Application")]
    impl RangeApp {
        #[zbus(property)]
        fn toolkit_name(&self) -> &str {
            self.0
        }
    }

    struct RangeText {
        missing_last: bool,
    }

    #[zbus::interface(name = "org.a11y.atspi.Text")]
    impl RangeText {
        fn get_range_extents(&self, start: i32, end: i32, coords: u32) -> (i32, i32, i32, i32) {
            assert_eq!(coords, CoordType::Window as u32);
            let end = (end - i32::from(self.missing_last)).max(start);
            if start == end {
                return (0, 0, 0, 0);
            }
            if start / 5 == (end - 1) / 5 {
                (start % 5 * 8, start / 5 * 20, (end - start) * 8, 20)
            } else {
                (0, start / 5 * 20, 40, ((end - 1) / 5 - start / 5 + 1) * 20)
            }
        }

        fn get_character_extents(&self, at: i32, coords: u32) -> (i32, i32, i32, i32) {
            assert_eq!(coords, CoordType::Window as u32);
            if self.missing_last {
                (0, 0, 0, 0)
            } else {
                (at % 5 * 8, at / 5 * 20, 8, 20)
            }
        }

        #[allow(clippy::unused_self)] // D-Bus interface methods require a receiver.
        fn get_string_at_offset(&self, at: i32, granularity: u32) -> (String, i32, i32) {
            assert_eq!(granularity, Granularity::Line as u32);
            ("abcde".into(), at / 5 * 5, (at / 5 + 1) * 5)
        }
    }

    /// Exercise the real AT-SPI calls against GTK's broken and corrected endpoints.
    #[test]
    #[ignore = "requires a session bus: dbus-run-session -- cargo test text_range_endpoints -- --ignored"]
    fn text_range_endpoints() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                for (toolkit, missing_last) in [
                    ("GTK", true),
                    ("GTK", false),
                    ("Other", true),
                    ("Other", false),
                ] {
                    let service = zbus::connection::Builder::session()
                        .unwrap()
                        .serve_at("/org/a11y/atspi/accessible/root", RangeApp(toolkit))
                        .unwrap()
                        .serve_at("/text", RangeText { missing_last })
                        .unwrap()
                        .build()
                        .await
                        .unwrap();
                    let client = zbus::Connection::session().await.unwrap();
                    let known = RefCell::default();
                    let pids = RefCell::default();
                    let toolkits = RefCell::default();
                    let pages = RefCell::default();
                    let walk = Walk::new(
                        &client,
                        &known,
                        &pids,
                        &toolkits,
                        &pages,
                        Instant::now() + Duration::from_secs(5),
                    );
                    let object = ObjectId {
                        bus: service.unique_name().unwrap().to_string(),
                        path: "/text".into(),
                    };
                    if toolkit == "Other" && missing_last {
                        assert_eq!(walk.locate(&object, 0, 1).await, Vec::<Rect>::new());
                        assert_eq!(walk.locate(&object, 0, 3).await, [Rect::new(0, 0, 16, 20)]);
                        continue;
                    }
                    for (start, end, expected) in [
                        (0, 1, vec![Rect::new(0, 0, 8, 20)]),
                        (0, 3, vec![Rect::new(0, 0, 24, 20)]),
                        (7, 10, vec![Rect::new(16, 20, 24, 20)]),
                        (
                            3,
                            8,
                            vec![Rect::new(24, 0, 16, 20), Rect::new(0, 20, 24, 20)],
                        ),
                    ] {
                        assert_eq!(
                            walk.locate(&object, start, end).await,
                            expected,
                            "{toolkit}, missing_last={missing_last}, {start}..{end}"
                        );
                    }
                }
            });
    }

    /// Chromium 158 at scale 2 in a 1238x628 window whose page pane starts
    /// 87 px down, both ways it misreports (measured 2026-12-09).
    #[test]
    fn pages_map_onto_their_pane() {
        let holder = Rect::new(0, 87, 1238, 541);
        let doubled = Rect::new(0, 174, 2476, 1082);
        let shifted = Rect::new(0, 174, 1280, 614);
        assert!(!fits(doubled, holder) && !fits(shifted, holder));
        assert!(fits(holder, holder) && fits(Rect::new(300, 87, 938, 541), holder));

        let page = Page {
            from: doubled.origin(),
            to: holder.origin(),
            scale: 2.0,
        };
        // A 200x40 button at (200, 100) in the page.
        assert_eq!(
            page.to_window(Rect::new(400, 374, 400, 80)),
            Rect::new(200, 187, 200, 40)
        );
        assert_eq!(page.to_app(Point::new(300, 207)), Point::new(600, 414));
        let page = Page {
            from: shifted.origin(),
            to: holder.origin(),
            scale: 1.0,
        };
        assert_eq!(
            page.to_window(Rect::new(200, 274, 200, 40)),
            Rect::new(200, 187, 200, 40)
        );
        assert_eq!(Page::SAME.to_window(doubled), doubled);
    }

    #[test]
    fn start_time_is_field_22_even_with_spaces_in_the_name() {
        let stat = "783639 (dolphin (x) 1) S 1 2 3 0 -1 4 5 6 7 8 9 10 11 12 20 0 4 0 \
                    81500123 4096 100";
        assert_eq!(start_time(stat), Some(81_500_123));
        assert!(started(std::process::id()).is_some());
    }

    const WINDOW: Rect = Rect::new(0, 0, 800, 600);

    fn states(showing: bool, visible: bool) -> States {
        States {
            showing,
            visible,
            ..States::default()
        }
    }

    #[test]
    fn walk_rule_outside_documents() {
        assert!(worth_entering(
            states(true, true),
            false,
            false,
            false,
            None,
            WINDOW
        ));
        assert!(
            worth_entering(states(false, true), false, false, false, None, WINDOW),
            "Firefox chrome containers"
        );
        assert!(
            !worth_entering(states(false, true), true, false, false, None, WINDOW),
            "a background tab's document"
        );
        assert!(!worth_entering(
            states(false, false),
            false,
            false,
            false,
            None,
            WINDOW
        ));
    }

    #[test]
    fn walk_rule_through_webkit_bridges() {
        let nothing = States::default();
        assert!(
            worth_entering(nothing, false, false, true, None, WINDOW),
            "WebKitGTK's socket and page root report no states"
        );
        let scroll_pane = States {
            enabled: true,
            sensitive: true,
            focusable: true,
            ..States::default()
        };
        assert!(
            worth_entering(scroll_pane, false, false, true, None, WINDOW),
            "the page's scroll pane, under the bridge"
        );
        assert!(
            !worth_entering(scroll_pane, false, false, false, None, WINDOW),
            "a hidden widget elsewhere"
        );
        assert!(
            !worth_entering(nothing, true, false, true, None, WINDOW),
            "a document still has to be showing"
        );
    }

    #[test]
    fn walk_rule_inside_documents() {
        let visible = states(false, true);
        assert!(worth_entering(
            visible,
            false,
            true,
            false,
            Some(Rect::new(10, 10, 100, 100)),
            WINDOW
        ));
        assert!(
            worth_entering(
                visible,
                false,
                true,
                false,
                Some(Rect::new(0, 0, 0, 0)),
                WINDOW
            ),
            "empty box: look inside"
        );
        assert!(
            !worth_entering(
                visible,
                false,
                true,
                false,
                Some(Rect::new(0, 2000, 100, 100)),
                WINDOW
            ),
            "below the fold"
        );
    }

    #[test]
    fn frames_by_title_then_active() {
        let id = |n: &str| ObjectId {
            bus: ":1.1".into(),
            path: n.into(),
        };
        // No frame has a box here, so only names and focus pick.
        let window = Rect::new(0, 0, 800, 600);
        let pick = |frames: &[TopFrame], title: &str, focused: bool| {
            let picked = pick_frames(frames, title, focused, window);
            match picked.as_slice() {
                [] => None,
                [one] => Some(one.0.path.clone()),
                many => panic!("{} frames", many.len()),
            }
        };
        let frames = vec![
            (id("/a"), "Inbox".to_string(), false, None),
            (id("/b"), "New Tab".to_string(), true, None),
        ];
        assert_eq!(pick(&frames, "Inbox", true).as_deref(), Some("/a"));
        assert_eq!(pick(&frames, "Inbox", false).as_deref(), Some("/a"));
        assert_eq!(pick(&frames, "Other", true).as_deref(), Some("/b"));
        assert_eq!(
            pick(&frames, "Other", false),
            None,
            "unfocused: the active frame is some other window"
        );
        let twins = vec![
            (id("/a"), "New Tab".to_string(), false, None),
            (id("/b"), "New Tab".to_string(), true, None),
        ];
        assert_eq!(
            pick(&twins, "New Tab", true).as_deref(),
            Some("/b"),
            "same title: the active one"
        );
        assert_eq!(pick(&twins, "New Tab", false), None);
        let both = vec![
            (id("/a"), "New Tab".to_string(), true, None),
            (id("/b"), "New Tab".to_string(), true, None),
        ];
        assert_eq!(pick(&both, "New Tab", true), None, "still two: refuse");
    }

    #[test]
    fn a_frame_named_with_notes_in_the_title_is_the_windows() {
        let frame = |path: &str, name: &str| {
            let id = ObjectId {
                bus: ":1.1".into(),
                path: path.into(),
            };
            (id, name.to_string(), false, None)
        };
        let pick = |frames: &[TopFrame], title: &str| {
            let picked = pick_frames(frames, title, false, Rect::default());
            picked.first().map(|f| f.0.path.clone())
        };
        let mut frames = vec![
            frame("/menu", ""),
            frame("/grouped", "Inbox - Part of group Work - Chromium"),
            frame("/other", "News - Audio playing - Chromium"),
        ];
        let inbox = "Inbox - Chromium";
        assert_eq!(pick(&frames, inbox).as_deref(), Some("/grouped"));
        assert_eq!(pick(&frames, "In - Chromium"), None, "part of a word");
        assert_eq!(pick(&frames, "Inbox"), None, "no app's name to go by");
        frames.push(frame("/audio", "Inbox - Audio playing - Chromium"));
        assert_eq!(pick(&frames, inbox), None, "two: which can't be told");
        frames.push(frame("/plain", inbox));
        assert_eq!(pick(&frames, inbox).as_deref(), Some("/plain"));
    }

    #[test]
    fn blank_frames_are_picked_by_their_box() {
        // Steam, 2026-12-03: every frame blank, none active; the client,
        // its store page and two of its hidden menus.
        let window = Rect::new(516, 63, 1529, 1344);
        let frame = |path: &str, rect| {
            let id = ObjectId {
                bus: ":1.1".into(),
                path: path.into(),
            };
            (id, String::new(), false, Some(rect))
        };
        let mut frames = vec![
            frame("/menu", Rect::new(526, 97, 238, 235)),
            frame("/store", Rect::new(517, 155, 1527, 1201)),
            frame("/client", window),
            frame("/wide-menu", Rect::new(1500, 93, 300, 178)),
        ];
        let paths = |frames: &[TopFrame]| -> Vec<String> {
            pick_frames(frames, "Steam", false, window)
                .iter()
                .map(|f| f.0.path.clone())
                .collect()
        };
        assert_eq!(paths(&frames), ["/client", "/store"]);
        // Wayland: another window of the app starts at the same corner.
        let at_corner = Rect::new(0, 0, 1000, 1000);
        let wayland = vec![
            frame("/this", at_corner),
            frame("/other", Rect::new(0, 0, 900, 900)),
        ];
        assert_eq!(
            pick_frames(&wayland, "x", false, at_corner).len(),
            1,
            "a frame at the window's corner is another window"
        );
        // Two frames the window's box (a group): which can't be told.
        frames.push(frame("/twin", window));
        assert_eq!(paths(&frames), Vec::<String>::new());
    }

    #[test]
    fn a_frame_inside_its_window_starts_at_its_corner() {
        // Steam, 2026-12-03: the client, its store frame, a hidden menu.
        let window = Rect::new(516, 63, 1529, 1344);
        let store = Rect::new(517, 155, 1527, 1201);
        let frames = [
            Some(window),
            Some(store),
            Some(Rect::new(584, 129, 145, 231)),
        ];
        assert_eq!(
            frame_offset(&frames, Some(store), window),
            Point::new(1, 92)
        );
        assert_eq!(
            frame_offset(&frames, Some(window), window),
            Point::default()
        );
        // Wayland: every frame at the screen's corner, none the window.
        let wayland = [Some(Rect::new(0, 0, 1529, 1344))];
        assert_eq!(frame_offset(&wayland, wayland[0], window), Point::default());
        assert_eq!(frame_offset(&frames, None, window), Point::default());
    }
}

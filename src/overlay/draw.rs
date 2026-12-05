//! Drawing tags into a pixel buffer, in software.
//!
//! `tiny-skia` paints the boxes (antialiased rounded rectangles) into a
//! `Pixmap`; `fontdue` rasterizes each letter into a coverage map (how much
//! of each pixel the glyph covers, 0-255), which becomes a small coloured
//! pixmap drawn on top. No GPU: a frame is a few dozen small shapes, and a
//! CPU draws that in well under a millisecond. Tiny arrows at the tags'
//! edges point toward their targets.
//!
//! Everything is laid out in logical px, as the rest of wayhint counts,
//! and drawn at the monitor's scale: shapes through a scaling transform,
//! letters rasterized at their size times the scale. So a tag is the same
//! size on every monitor, and sharp on a scaled one.
//!
//! The input box holds what's typed, and under it a message in its
//! colour.

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use tiny_skia::{
    BlendMode, FillRule, FilterQuality, IntRect, Mask, Paint, Path, PathBuilder, Pixmap,
    PixmapPaint, PremultipliedColorU8, Rect, Stroke, Transform,
};

use crate::{
    action::Action,
    geometry::{Point, Rect as BoxRect},
    overlay::{
        font, icon,
        motion::{SPOKES, Spin},
    },
    placement::{self, Label},
    space::Space,
    status::{Message, Mode, Status},
    style::{Color, Icon, Info, Mark, Marks, Notice, Position, StartMark, Style},
};

/// Gap kept between a tag and the monitor's edge, in px.
const EDGE: f32 = 2.0;
/// The most lines a message takes; the rest is cut, ending in `…`.
const MESSAGE_LINES: usize = 2;
/// The narrowest a message wraps at, in ems of the box's text: a terse
/// message keeps to one line, however little is typed above it.
const MESSAGE_WIDTH: f32 = 16.0;
/// The input box's distance from the screen's edges, in px: clear of a bar.
const MARGIN: i32 = 40;
/// The mode's dot in front of what's typed, and the gap after it, in px.
const DOT: f32 = 8.0;
const DOT_GAP: f32 = 8.0;
/// The caret's width, and its distance from the letters beside it, in px.
const CARET: f32 = 2.0;
const CARET_GAP: f32 = 1.0;
/// The least space between what's typed and the match count, in px.
const COUNT_GAP: f32 = 12.0;
/// The no-match mark's and the spinner's width, in ems of the box's text.
const MISSED: f32 = 0.9;
/// A spinner spoke's width, and where it starts out from the centre, both
/// of the spinner's width, and how much fainter each spoke behind the
/// brightest is.
const SPOKE_WIDTH: f32 = 0.13;
const SPOKE_INNER: f32 = 0.25;
const SPOKE_FADE: f32 = 0.1;
/// The space between the input box and the legend's own box, in px.
const LEGEND_GAP: f32 = 8.0;
/// The space between an icon and the words after it, in px.
const ICON_GAP: f32 = 6.0;
/// The armed verb's token: its side padding, corner radius and the gap
/// after it, in px, and how strongly the mode's colour tints it.
const TOKEN_PAD: f32 = 6.0;
const TOKEN_RADIUS: f32 = 6.0;
const TOKEN_GAP: f32 = 6.0;
const TOKEN_TINT: u8 = 0x47;
/// The placeholder's keycaps: side and top padding, corner radius and the
/// gap between two, in px.
const CAP_PAD: [f32; 2] = [1.0, 5.0];
const CAP_RADIUS: f32 = 4.0;
const CAP_GAP: f32 = 4.0;
/// The input box's least resting width, in ems of its text: a short
/// placeholder still leaves room to type.
const REST_WIDTH: f32 = 18.0;

/// Everything one picture shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Frame {
    pub tags: Vec<Tag>,
    /// Overrides for arrows when a click moves or a tag is displaced.
    pub arrows: Vec<ArrowTarget>,
    /// Text mode's matches, under everything else.
    pub highlights: Vec<Highlight>,
    /// The first letter of each word, in `[words.first_character]`, under the
    /// matches: what typing finds.
    pub starts: Vec<BoxRect>,
    /// The input box: its first line, an armed verb, `drop`, the tag
    /// letters typed, text mode's query; and its second, a message,
    /// wrapped to fit. One with tabs, the key list, is shown whole, its
    /// columns lined up.
    pub status: Status,
}

impl Frame {
    /// The input box alone, while the page under the tags and marks is
    /// moving (a scroll), until a scan finds where they went.
    pub fn bare(self) -> Self {
        Self {
            status: self.status,
            ..Self::default()
        }
    }
}

/// A translucent box over one line of a match in text mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Highlight {
    pub rect: BoxRect,
    /// Part of the current match, drawn in its stronger mark.
    pub current: bool,
}

/// An arrow pointing toward `at`, from the tag's edge or `from`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArrowTarget {
    pub from: Point,
    pub at: Point,
    /// The tag whose edge the arrow follows; `None` starts at `from`.
    pub tag: Option<usize>,
}

/// One tag to draw, in overlay coordinates (the monitor's top-left is 0, 0).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    /// Where the tag goes: that point on its target's box.
    pub at: Point,
    /// Which of the tag's own points sits on `at`: its bottom-right corner
    /// for `BottomRight`, so the tag lies up and left of it.
    pub position: Position,
    /// Its target's box, for `Position::Auto`: the tag goes by its centre.
    pub control: Option<BoxRect>,
    pub text: String,
    /// How many leading letters are already typed (drawn dimmed).
    pub typed: usize,
    /// The click point; absent for a box. Placement never changes it.
    pub target: Option<Point>,
    /// Distinct accessible objects can share the same box and click point.
    pub object: Option<crate::desktop::tree::ObjectId>,
    pub kind: Kind,
}

type PlacementKey = (Point, Point, Option<crate::desktop::tree::ObjectId>);

impl Tag {
    /// The control whose edge automatic placement follows.
    fn auto_control(&self) -> Option<BoxRect> {
        self.control.filter(|_| self.position == Position::Auto)
    }

    /// Keep placement tied to its object as labels shorten or gain a verb.
    fn placement_key(&self) -> Option<PlacementKey> {
        self.target.map(|hit| (self.at, hit, self.object.clone()))
    }
}

/// Which look a tag is drawn in.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// `[hints]`.
    #[default]
    Plain,
    /// Found in its window's pixels.
    Pixels,
    /// A window focus hint, placed last without an arrow.
    Window,
}

/// A rasterized letter: where it sits relative to the pen, and its pixels.
struct Glyph {
    metrics: fontdue::Metrics,
    /// `None` for glyphs with no ink (a space).
    pixmap: Option<Pixmap>,
}

/// One line of a box: `text` in `color`, its first `verb` characters in
/// the box's verb colour and the rest of its first `dimmed` in its dimmed
/// colour, fainter still from `faint` on. A legend line (`keys`) reads as
/// a menu item: its `icon`, its action, and its key, every cell after the
/// first, dimmed and right-aligned.
struct Row {
    text: String,
    verb: usize,
    dimmed: usize,
    faint: Option<usize>,
    color: Color,
    keys: bool,
    icon: Option<Icon>,
}

impl Row {
    /// The row from its `n`th character on, its colours kept in place.
    fn skip(&self, n: usize) -> Self {
        Self {
            text: self.text.chars().skip(n).collect(),
            verb: self.verb.saturating_sub(n),
            dimmed: self.dimmed.saturating_sub(n),
            faint: self.faint.map(|from| from.saturating_sub(n)),
            color: self.color,
            keys: self.keys,
            icon: self.icon,
        }
    }
}

/// Draws tags, matches and the input box, caching each font's rasterized
/// glyphs.
pub struct Painter {
    tags: TextPainter,
    input: TextPainter,
    messages: TextPainter,
    marks: Marks,
    /// Buffer px per logical px: the monitor's scale.
    scale: f32,
    space: Option<Space>,
    /// Each target surface and the area its labels may use.
    regions: Vec<(BoxRect, BoxRect)>,
    /// Every target's box: automatic hints limit coverage to `Style::max_cover`.
    controls: Vec<BoxRect>,
    /// How far each tag was moved off its own box, keyed by its object,
    /// anchor and click point: a verb typed in front changes the text
    /// and the box's size, never where the tag points.
    placed: HashMap<PlacementKey, Point>,
    /// Which side of its control each `Auto` tag took, with the same key
    /// and for the same reason: a shorter tag must not hop to the left.
    sides: HashMap<PlacementKey, Side>,
    /// Shared placements stay anchored, including after filtering.
    shared: HashSet<PlacementKey>,
    /// How far the input box is moved sideways, in px, while it shakes.
    pub shake: f32,
    /// How opaque the tags and the input box are drawn: a held peek
    /// key fades them.
    pub opacity: Opacity,
    /// How far the current match's mark grows each side, in px, as it pops.
    pub pop: f32,
    /// How far the input box has come in as the run starts.
    pub entrance: Entrance,
    /// Whether the caret shows in the input box: keys come there, and the
    /// blink has it on.
    pub caret: bool,
    /// The spinner where the count goes, while the windows are read.
    pub spin: Option<Spin>,
    /// The input box at rest in each mode, as it shows: the box keeps the
    /// widest one's width. Empty, it fits what it shows.
    pub resting: Vec<Status>,
    /// Whether find mode's match count shows in the box: `[input] count`.
    pub count: bool,
}

/// What a held peek key fades, out of the way of what's under it: the
/// input box as soon as it goes down, the tags as well once it's held.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Faded {
    #[default]
    Nothing,
    Input,
    All,
}

/// How much of what's faded shows, out of 255: enough to see wayhint is
/// still there, little enough to read what's under it.
const PEEK: u8 = 0x20;

impl Faded {
    /// How opaque the tags and the input box are once faded.
    pub const fn opacity(self) -> Opacity {
        match self {
            Self::Nothing => Opacity::FULL,
            Self::Input => Opacity {
                tags: u8::MAX,
                input: PEEK,
            },
            Self::All => Opacity {
                tags: PEEK,
                input: PEEK,
            },
        }
    }
}

/// The input box as it comes in: `scale` of its size about its centre,
/// at `opacity`, from 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Entrance {
    pub scale: f32,
    pub opacity: f32,
}

impl Entrance {
    pub const REST: Self = Self {
        scale: 1.0,
        opacity: 1.0,
    };
}

/// How opaque the tags and the input box are drawn, out of 255.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Opacity {
    pub tags: u8,
    pub input: u8,
}

impl Opacity {
    pub const FULL: Self = Self {
        tags: u8::MAX,
        input: u8::MAX,
    };
}

/// Where a `Position::Auto` tag goes by its control, tried in this order:
/// left, below, above, right, centred along each edge, then centred inside.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Left,
    Below,
    Above,
    Right,
    Center,
}

/// The gap between a tag's near edge and its target's edge, in px.
const BESIDE: i32 = 3;

/// Automatic placement limits coverage of neighbours, avoids earlier tags,
/// and stays inside `bounds`, its window on the screen.
struct Around<'a> {
    controls: &'a [BoxRect],
    tags: &'a [BoxRect],
    bounds: BoxRect,
    max_cover: u8,
}

impl Side {
    const ORDER: [Self; 5] = [
        Self::Left,
        Self::Below,
        Self::Above,
        Self::Right,
        Self::Center,
    ];

    /// The point by `control` this side's tag sits on, and which of the
    /// tag's own points goes there.
    const fn anchor(self, control: BoxRect) -> (Point, Position) {
        let middle = control.center();
        match self {
            Self::Left => (Point::new(control.x - BESIDE, middle.y), Position::Right),
            Self::Below => (
                Point::new(middle.x, control.bottom() + BESIDE),
                Position::Top,
            ),
            Self::Above => (Point::new(middle.x, control.y - BESIDE), Position::Bottom),
            Self::Right => (
                Point::new(control.right() + BESIDE, middle.y),
                Position::Left,
            ),
            Self::Center => (middle, Position::Center),
        }
    }
}

impl Around<'_> {
    /// Enclosing controls are containers, rather than neighbours to avoid.
    fn clear(&self, rect: BoxRect, control: BoxRect) -> bool {
        rect.intersect(self.bounds) == Some(rect)
            && rect.intersect(control).is_none()
            && self.controls.iter().all(|&other| {
                other.intersect(control) == Some(control)
                    || !placement::exceeds_cover(rect, other, self.max_cover)
            })
            && !self
                .tags
                .iter()
                .any(|&other| placement::overlaps(rect, other, self.max_cover))
    }
}

/// The space between `a` and the later `b` along a row, or a column if
/// `vertical`; negative where they overlap.
const fn gap(a: BoxRect, b: BoxRect, vertical: bool) -> i32 {
    if vertical {
        b.y - a.bottom()
    } else {
        b.x - a.right()
    }
}

/// Aligned targets in line order, cut into runs of two or more where
/// neighbours overlap by more than a few pixels or sit further apart than
/// twice the larger one's longer side. Enclosing targets are containers,
/// not members.
fn line_runs(candidates: &[(usize, BoxRect)], vertical: bool) -> Vec<Vec<(usize, BoxRect)>> {
    let size = |r: BoxRect| r.w.max(r.h);
    let mut line: Vec<_> = candidates
        .iter()
        .copied()
        .filter(|&(i, r)| {
            !candidates
                .iter()
                .any(|&(j, other)| i != j && r != other && r.intersect(other) == Some(other))
        })
        .collect();
    line.sort_unstable_by_key(|&(i, r)| {
        if vertical {
            (r.y, r.bottom(), i)
        } else {
            (r.x, r.right(), i)
        }
    });
    let mut runs = vec![Vec::new()];
    for member in line {
        if let Some(&(_, last)) = runs.last().unwrap().last() {
            let between = gap(last, member.1, vertical);
            if between < -4 || between > 2 * size(last).max(size(member.1)) {
                runs.push(Vec::new());
            }
        }
        runs.last_mut().unwrap().push(member);
    }
    runs.retain(|run| run.len() >= 2);
    runs
}

/// How close each member of `line` is to its nearest neighbour in it.
fn nearest_gaps(line: &[(usize, BoxRect)], vertical: bool) -> Vec<i32> {
    let between: Vec<_> = line
        .windows(2)
        .map(|pair| gap(pair[0].1, pair[1].1, vertical).max(0))
        .collect();
    (0..line.len())
        .map(|k| {
            let before = k.checked_sub(1).map(|k| between[k]);
            before
                .into_iter()
                .chain(between.get(k).copied())
                .min()
                .unwrap()
        })
        .collect()
}

/// Layer surfaces can be thinner than a label; their labels may use the monitor.
pub(super) fn label_region(
    surface: BoxRect,
    kind: crate::desktop::Kind,
    screen: BoxRect,
) -> (BoxRect, BoxRect) {
    let labels = if matches!(kind, crate::desktop::Kind::Layer { .. }) {
        screen
    } else {
        surface
    };
    (surface, labels)
}

impl Painter {
    /// The tags in `style`, text mode's marks in `marks`, the input box in
    /// `input` with its messages at `info`'s size, drawn at
    /// `scale` buffer px per logical px.
    pub fn new(
        style: &Style,
        marks: &Marks,
        input: &Style,
        info: &Info,
        scale: f32,
    ) -> Result<Self> {
        let messages = Style {
            size: info.size,
            padding: [5.0, 8.0],
            ..input.clone()
        };
        Ok(Self {
            tags: TextPainter::new(style, scale)?,
            input: TextPainter::new(input, scale)?,
            messages: TextPainter::new(&messages, scale)?,
            marks: *marks,
            scale,
            space: None,
            regions: Vec::new(),
            controls: Vec::new(),
            placed: HashMap::new(),
            sides: HashMap::new(),
            shared: HashSet::new(),
            shake: 0.0,
            opacity: Opacity::FULL,
            entrance: Entrance::REST,
            caret: false,
            spin: None,
            pop: 0.0,
            resting: Vec::new(),
            count: true,
        })
    }

    /// A fresh scan invalidates placement; typing keeps the same positions.
    pub fn set_space(
        &mut self,
        area: BoxRect,
        obstacles: &[BoxRect],
        regions: Vec<(BoxRect, BoxRect)>,
        controls: Vec<BoxRect>,
    ) {
        self.space = Some(Space::rectangles(area, obstacles));
        self.regions = regions;
        self.controls = controls;
        self.placed.clear();
        self.sides.clear();
        self.shared.clear();
    }

    /// Rows and columns share an outward side. One control obstruction is
    /// tolerated; hint collisions move the whole line to another side.
    #[allow(clippy::cast_precision_loss, clippy::too_many_lines)]
    fn line_sides(
        &self,
        frame: &Frame,
        bounds: &[BoxRect],
        controls: &[BoxRect],
        area: (f32, f32),
    ) -> Vec<Option<Side>> {
        let eligible: Vec<_> = frame
            .tags
            .iter()
            .enumerate()
            .filter_map(|(i, tag)| tag.auto_control().map(|r| (i, r)))
            .collect();
        if eligible.iter().all(|&(i, _)| {
            frame.tags[i]
                .placement_key()
                .is_some_and(|key| self.sides.contains_key(&key))
        }) {
            return vec![None; frame.tags.len()];
        }
        let mut runs = Vec::new();
        // Match starts, centres or ends, allowing four logical pixels of jitter.
        for vertical in [true, false] {
            for alignment in 0..3 {
                let cross = |r: BoxRect| {
                    if vertical {
                        r.x + r.w * alignment / 2
                    } else {
                        r.y + r.h * alignment / 2
                    }
                };
                let mut ordered = eligible.clone();
                ordered.sort_unstable_by_key(|&(i, r)| {
                    let b = bounds[i];
                    (b.x, b.y, b.w, b.h, cross(r), i)
                });
                let mut remaining = ordered.as_slice();
                while let Some(&(first, anchor)) = remaining.first() {
                    let end = remaining.partition_point(|&(i, r)| {
                        bounds[i] == bounds[first] && cross(r) - cross(anchor) <= 4
                    });
                    runs.extend(
                        line_runs(&remaining[..end], vertical)
                            .into_iter()
                            .map(|run| (vertical, run)),
                    );
                    remaining = &remaining[end..];
                }
            }
        }
        // A target aligned both ways leaves a line where it sits more than
        // twice as far from a neighbour as in another (with four pixels of
        // jitter): an icon touching its row stays out of a list it merely
        // lines up with. Similar gaps leave the choice to line length.
        let mut tightest = vec![i32::MAX; frame.tags.len()];
        let gaps: Vec<_> = runs
            .iter()
            .map(|(vertical, run)| nearest_gaps(run, *vertical))
            .collect();
        for ((_, run), gaps) in runs.iter().zip(&gaps) {
            for (&(i, _), &gap) in run.iter().zip(gaps) {
                tightest[i] = tightest[i].min(gap);
            }
        }
        let mut lines = Vec::new();
        for ((vertical, run), gaps) in runs.into_iter().zip(gaps) {
            let kept: Vec<_> = run
                .into_iter()
                .zip(gaps)
                .filter(|&((i, _), gap)| gap <= 2 * tightest[i] + 4)
                .map(|(member, _)| member)
                .collect();
            for line in line_runs(&kept, vertical) {
                let centre = line
                    .iter()
                    .map(|&(_, r)| {
                        if vertical {
                            r.center().x as f32 / area.0
                        } else {
                            r.center().y as f32 / area.1
                        }
                    })
                    .sum::<f32>()
                    / line.len() as f32;
                let mut preferred = match (vertical, centre <= 0.5) {
                    (true, true) => Side::Left,
                    (true, false) => Side::Right,
                    (false, true) => Side::Above,
                    (false, false) => Side::Below,
                };
                // A column's text (checkbox labels, say) wins over the screen
                // edge: its hints go to the side with less text beside them.
                if vertical {
                    let other = if preferred == Side::Left {
                        Side::Right
                    } else {
                        Side::Left
                    };
                    if self.inked(frame, &line, preferred, area)
                        > self.inked(frame, &line, other, area)
                    {
                        preferred = other;
                    }
                }
                lines.push((centre.min(1.0 - centre), line, preferred));
            }
        }
        // Longer lines claim their members first, so a chance pair of
        // aligned targets can't split a row; between equals, as in a grid,
        // the line nearer a screen edge wins.
        lines.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.0.total_cmp(&b.0)));
        let mut sides = vec![None; frame.tags.len()];
        let mut occupied = Vec::new();
        for (_, line, preferred) in lines {
            if line.iter().any(|&(i, _)| sides[i].is_some()) {
                continue;
            }
            let side = std::iter::once(preferred)
                // A header blocked above should stay a row below its controls.
                .chain((preferred == Side::Above).then_some(Side::Below))
                .chain(Side::ORDER)
                .find(|&side| {
                    side == Side::Center
                        || line.iter().all(|&(i, control)| {
                            let rect = self.side_rect(&frame.tags[i], control, side, area);
                            let drawn = self.side_footprint(&frame.tags[i], control, side, area);
                            rect.intersect(bounds[i]) == Some(rect)
                                && drawn.intersect(bounds[i]) == Some(drawn)
                                && occupied.iter().all(|&other| {
                                    !placement::overlaps(drawn, other, self.tags.style.max_cover)
                                })
                        }) && line
                            .iter()
                            .filter(|&&(i, control)| {
                                !Around {
                                    controls,
                                    tags: &[],
                                    bounds: bounds[i],
                                    max_cover: self.tags.style.max_cover,
                                }
                                .clear(self.side_rect(&frame.tags[i], control, side, area), control)
                            })
                            .take(2)
                            .count()
                            < 2
                })
                .unwrap();
            for (i, control) in line {
                sides[i] = Some(side);
                occupied.push(self.side_footprint(&frame.tags[i], control, side, area));
            }
        }
        sides
    }

    /// How many of `line`'s members show ink where `side` puts their tag,
    /// leaving out the cell nearest the control: its own edge is ink too.
    fn inked(
        &self,
        frame: &Frame,
        line: &[(usize, BoxRect)],
        side: Side,
        area: (f32, f32),
    ) -> usize {
        let Some(space) = &self.space else {
            return 0;
        };
        line.iter()
            .filter(|&&(i, control)| {
                let mut probe = self.side_rect(&frame.tags[i], control, side, area);
                probe.w -= 4;
                if side == Side::Right {
                    probe.x += 4;
                }
                space.ink(probe) > 0
            })
            .count()
    }

    /// Shared rows reserve the bubble's rendered position, including its shift.
    fn side_footprint(&self, tag: &Tag, control: BoxRect, side: Side, area: (f32, f32)) -> BoxRect {
        let rect = padded(self.side_rect(tag, control, side, area), [0.0, 0.0]).unwrap();
        let (rect, _) = shift_tag(rect, self.tags.style.radius, control_edge(rect, control));
        let rect = rect.round_out().unwrap();
        BoxRect::new(
            rect.x(),
            rect.y(),
            i32::try_from(rect.width()).unwrap(),
            i32::try_from(rect.height()).unwrap(),
        )
    }

    /// The final candidate includes the configured offset before clearance is checked.
    #[allow(clippy::cast_precision_loss)]
    fn side_rect(&self, tag: &Tag, control: BoxRect, side: Side, area: (f32, f32)) -> BoxRect {
        let (at, position) = side.anchor(control);
        let [x, y] = self.tags.style.offset;
        let at = at.offset(Point::new(x, y));
        let dimensions @ (w, h) = self.tags.size(&tag.text);
        if side == Side::Center {
            return whole_px(place(at, position, dimensions, area).unwrap());
        }
        let (across, down) = position.halves();
        // Check the requested side before monitor-edge clamping can hide it.
        whole_px(
            Rect::from_xywh(
                (at.x as f32 - w * across as f32 / 2.0).round(),
                (at.y as f32 - h * down as f32 / 2.0).round(),
                w,
                h,
            )
            .unwrap(),
        )
    }

    #[allow(clippy::cast_possible_truncation)]
    fn arrange(&mut self, frame: &Frame, area: (f32, f32)) -> Frame {
        let screen = BoxRect::new(0, 0, area.0 as i32, area.1 as i32).inset(2);
        // Where each tag may go: its target's window, on the screen.
        let bounds: Vec<_> = frame
            .tags
            .iter()
            .map(|tag| self.label_bounds(tag, screen))
            .collect();
        // Text mode's matches are controls too: tags keep off them.
        let controls: Vec<_> = self
            .controls
            .iter()
            .copied()
            .chain(frame.highlights.iter().map(|h| h.rect))
            .collect();
        let sides = self.line_sides(frame, &bounds, &controls, area);
        // Each tag's own spot, clear of the tags placed before it.
        let mut originals = Vec::with_capacity(frame.tags.len());
        let mut ordinary_originals = Vec::with_capacity(frame.tags.len());
        for ((tag, &bounds), side) in frame.tags.iter().zip(&bounds).zip(sides) {
            let rect = match tag.auto_control() {
                Some(control) => {
                    let around = Around {
                        controls: &controls,
                        tags: &ordinary_originals,
                        bounds,
                        max_cover: self.tags.style.max_cover,
                    };
                    self.beside(tag, control, side, &around, area)
                }
                None => {
                    whole_px(place(tag.at, tag.position, self.tags.size(&tag.text), area).unwrap())
                }
            };
            originals.push(rect);
            if tag.kind != Kind::Window {
                ordinary_originals.push(rect);
            }
        }
        let labels: Vec<_> = frame
            .tags
            .iter()
            .zip(&originals)
            .zip(bounds.iter().copied())
            .filter(|((tag, _), _)| tag.kind != Kind::Window)
            .map(|((tag, &rect), bounds)| {
                let moved = tag.placement_key().and_then(|key| self.placed.get(&key));
                Label {
                    rect: moved.map_or(rect, |&by| rect.offset(by)),
                    target: tag.target,
                    bounds,
                    fixed: tag
                        .placement_key()
                        .is_some_and(|key| self.shared.contains(&key)),
                }
            })
            .collect();
        let space = self
            .space
            .get_or_insert_with(|| Space::rectangles(screen, &[]));
        let mut ordinary =
            placement::resolve(&labels, space, self.tags.style.max_cover).into_iter();
        let mut boxes: Vec<_> = frame
            .tags
            .iter()
            .map(|tag| {
                if tag.kind == Kind::Window {
                    BoxRect::default()
                } else {
                    ordinary.next().unwrap()
                }
            })
            .collect();
        self.window_boxes(frame, &originals, &bounds, &controls, &mut boxes);
        let mut result = frame.clone();
        for (i, ((tag, &original), rect)) in
            frame.tags.iter().zip(&originals).zip(boxes).enumerate()
        {
            // Each object keeps its own displacement through filtering.
            if let Some(key) = tag.placement_key() {
                let by = Point::new(rect.x - original.x, rect.y - original.y);
                self.placed.entry(key).or_insert(by);
            }
            result.tags[i].at = rect.origin();
            result.tags[i].position = Position::TopLeft;
            if rect != original
                && tag.kind != Kind::Window
                && let Some(at) = tag.target
                && !result.arrows.iter().any(|d| d.tag == Some(i))
            {
                result.arrows.push(ArrowTarget {
                    from: rect.center(),
                    at: tag.control.map_or(at, BoxRect::center),
                    tag: Some(i),
                });
            }
        }
        result
    }

    /// Keep labels on their window's exposed region, clipped to the monitor.
    fn label_bounds(&self, tag: &Tag, screen: BoxRect) -> BoxRect {
        if tag.kind == Kind::Window {
            return tag
                .control
                .and_then(|r| r.intersect(screen))
                .unwrap_or(screen);
        }
        tag.target
            .and_then(|p| {
                self.regions
                    .iter()
                    .rev()
                    .find(|(surface, _)| surface.contains(p))
            })
            .and_then(|(_, labels)| labels.intersect(screen))
            .unwrap_or(screen)
    }

    /// The layer `tag`'s target is on, if it is on one: the surface whose
    /// labels may use the whole screen ([`label_region`]). A layer has no
    /// picture, so a tag inside it may cover its text unseen: a bar's track
    /// title, beside its one button.
    fn layer_of(&self, tag: &Tag) -> Option<BoxRect> {
        let target = tag.target?;
        let &(surface, labels) = self
            .regions
            .iter()
            .rev()
            .find(|(surface, _)| surface.contains(target))?;
        (labels != surface).then_some(surface)
    }

    /// Window tags yield to every ordinary label and small control.
    fn window_boxes(
        &self,
        frame: &Frame,
        originals: &[BoxRect],
        bounds: &[BoxRect],
        controls: &[BoxRect],
        boxes: &mut [BoxRect],
    ) {
        for (i, tag) in frame
            .tags
            .iter()
            .enumerate()
            .filter(|(_, t)| t.kind == Kind::Window)
        {
            let blocked: Vec<_> = controls
                .iter()
                .copied()
                .filter(|r| r.w <= 192 && r.h <= 96)
                .collect();
            let hints: Vec<_> = boxes.iter().copied().filter(|r| !r.is_empty()).collect();
            let original = originals[i];
            let kept = tag
                .placement_key()
                .and_then(|key| self.placed.get(&key))
                .map_or(original, |&by| original.offset(by));
            boxes[i] =
                placement::window(kept, bounds[i], &blocked, &hints, self.tags.style.max_cover);
        }
    }

    /// An `Auto` tag by its `control`: on the first side of
    /// `Side::ORDER` that stays in bounds and limits target and hint coverage,
    /// or on its line's shared side. A control on a layer takes such a side
    /// off the layer first, if one is. The look's offset is
    /// included in clearance checks. Each tag keeps its side until the next scan.
    fn beside(
        &mut self,
        tag: &Tag,
        control: BoxRect,
        shared: Option<Side>,
        around: &Around,
        area: (f32, f32),
    ) -> BoxRect {
        let rect = |side: Side| self.side_rect(tag, control, side, area);
        let clear = |side: Side| side == Side::Center || around.clear(rect(side), control);
        let layer = self.layer_of(tag);
        let off_layer = |side: Side| layer.is_none_or(|l| rect(side).intersect(l).is_none());
        let key = tag.placement_key();
        let kept = key.as_ref().and_then(|key| self.sides.get(key)).copied();
        let side = kept.or(shared).unwrap_or_else(|| {
            let mut order = Side::ORDER.into_iter();
            order
                .clone()
                .find(|&s| clear(s) && off_layer(s))
                .or_else(|| order.find(|&s| clear(s)))
                .unwrap()
        });
        let result = rect(side);
        if let Some(key) = key {
            if shared.is_some() {
                self.shared.insert(key.clone());
            }
            self.sides.insert(key, side);
        }
        result
    }

    /// Clears `pixmap` and draws `frame` on it, in overlay coordinates.
    ///
    /// Words' first letters and highlights go under arrows and tags.
    pub fn paint(&mut self, pixmap: &mut Pixmap, frame: &Frame) {
        pixmap.fill(tiny_skia::Color::TRANSPARENT);
        let scaled = Transform::from_scale(self.scale, self.scale);
        #[allow(clippy::cast_precision_loss)] // monitor sizes are far below 2^24
        let area = (
            pixmap.width() as f32 / self.scale,
            pixmap.height() as f32 / self.scale,
        );
        for &letter in &frame.starts {
            self.paint_start(pixmap, letter, scaled);
        }
        for highlight in &frame.highlights {
            self.paint_highlight(pixmap, *highlight, scaled);
        }
        let arranged = self.arrange(frame, area);
        let tags = &arranged;
        let mut toward = vec![None; tags.tags.len()];
        for (i, tag) in tags.tags.iter().enumerate() {
            if tag.kind == Kind::Window {
                continue;
            }
            let at = tags
                .arrows
                .iter()
                .find(|d| d.tag == Some(i))
                .map(|d| d.at)
                .or_else(|| tag.control.map(BoxRect::center));
            let Some(at) = at else { continue };
            let rect = place(tag.at, tag.position, self.tags.size(&tag.text), area).unwrap();
            let control = tag.control.filter(|r| at == r.center());
            let to = if let Some(control) = control {
                let Some(edge) = control_edge(rect, control) else {
                    continue;
                };
                edge
            } else {
                centre(at)
            };
            toward[i] = Some(to);
        }
        let mut arrows = Vec::new();
        for arrow in tags.arrows.iter().filter(|d| d.tag.is_none()) {
            arrows.extend(Self::arrow(
                centre(arrow.from),
                centre(arrow.at),
                &self.tags.style,
            ));
        }
        paint_layer(pixmap, &arrows, self.scale);
        for (tag, to) in tags.tags.iter().zip(toward) {
            self.tags.paint_tag(pixmap, tag, area, to);
        }
        let Opacity { tags, input } = self.opacity;
        if tags < u8::MAX {
            fade(pixmap, tags);
        }
        let entrance = self.entrance;
        if input == u8::MAX && entrance == Entrance::REST {
            self.paint_input(pixmap, frame, area);
            return;
        }
        // Faded and grown on its own, so the tags under it keep their
        // opacity.
        let Some(mut layer) = Pixmap::new(pixmap.width(), pixmap.height()) else {
            return;
        };
        let Some(drawn) = self.paint_input(&mut layer, frame, area) else {
            return;
        };
        // Only the boxes, their shadows and their shake: the rest of the
        // layer is empty, and resampling all of it would take a frame's
        // time.
        let reach = self.shadow_reach() + self.shake.abs();
        let Some(region) = Rect::from_ltrb(
            drawn.left() - reach,
            drawn.top() - reach,
            drawn.right() + reach,
            drawn.bottom() + reach,
        )
        .and_then(|r| r.transform(Transform::from_scale(self.scale, self.scale)))
        .and_then(|r| r.round_out())
        .zip(IntRect::from_xywh(0, 0, pixmap.width(), pixmap.height()))
        .and_then(|(r, screen)| r.intersect(&screen)) else {
            return;
        };
        let Some(mut part) = layer.clone_rect(region) else {
            return;
        };
        fade(&mut part, input);
        let (x, y) = (
            f32::midpoint(drawn.left(), drawn.right()) * self.scale,
            f32::midpoint(drawn.top(), drawn.bottom()) * self.scale,
        );
        let grown = Transform::from_translate(x, y)
            .pre_scale(entrance.scale, entrance.scale)
            .pre_translate(-x, -y);
        let look = PixmapPaint {
            opacity: entrance.opacity,
            quality: if entrance == Entrance::REST {
                FilterQuality::Nearest
            } else {
                FilterQuality::Bilinear
            },
            ..PixmapPaint::default()
        };
        pixmap.draw_pixmap(region.x(), region.y(), part.as_ref(), &look, grown, None);
    }

    /// How far the input box's and the messages' shadows reach past their
    /// boxes, in px, and one more for the edge's smoothing.
    #[allow(clippy::cast_precision_loss)] // offsets of a few px
    fn shadow_reach(&self) -> f32 {
        [&self.input.style, &self.messages.style]
            .iter()
            .map(|style| {
                let [dx, dy] = style.shadow_offset;
                dx.abs().max(dy.abs()) as f32 + style.shadow_size
            })
            .fold(0.0, f32::max)
            + 1.0
    }

    /// The input box where `[input]` puts it on the screen: the mode's
    /// dot and what's typed, the message in a box of its own over or under
    /// it. Nothing when neither is there. Says where the boxes went, both
    /// in one rect, before the shake.
    fn paint_input(
        &mut self,
        pixmap: &mut Pixmap,
        frame: &Frame,
        area: (f32, f32),
    ) -> Option<Rect> {
        let rows = self.rows(frame, area.0);
        if rows.is_empty() {
            return None;
        }
        if frame.status.line().is_none() {
            let size = self.messages.size_of(&rows);
            let spot = input_spot(frame, &self.messages.style, size, None, area)?;
            self.messages.draw(pixmap, self.shaken(spot), &rows, None);
            return Some(spot);
        }
        let (line, messages) = rows.split_at(1);
        // The message, a match count or the legend, gets a box of its own,
        // and the input box keeps its size and place.
        let message = (!messages.is_empty()).then(|| self.messages.size_of(messages));
        let input = self.paint_input_box(pixmap, frame, area, line, message)?;
        let Some(size) = message else {
            return Some(input);
        };
        let rect = beside(input, size, area);
        self.messages.draw(pixmap, rect, messages, None);
        Rect::from_ltrb(
            input.left().min(rect.left()),
            input.top().min(rect.top()),
            input.right().max(rect.right()),
            input.bottom().max(rect.bottom()),
        )
    }

    /// The input box: the dot, the armed verb as a token, what's typed in
    /// `line`, and right-aligned the spinner, the no-match mark, the match
    /// count or the placeholder's keys, with room for a `message` box
    /// beside it. While the spinner turns, the placeholder fades: the keys
    /// wait. It
    /// keeps its resting width: a longer line scrolls, its start giving
    /// way, as a text field's does. Says where it went, before the shake.
    fn paint_input_box(
        &mut self,
        pixmap: &mut Pixmap,
        frame: &Frame,
        area: (f32, f32),
        line: &[Row],
        message: Option<(f32, f32)>,
    ) -> Option<Rect> {
        let style = &self.input.style;
        let [pad_y, pad_x] = style.padding;
        let count = frame.status.count().filter(|_| self.count);
        let count_width = count.as_deref().map_or(0.0, |c| self.input.width(c));
        let mark = style.size * MISSED;
        let missed = frame.status.missed();
        let keys = &frame.status.keys;
        let reserved = if self.spin.is_some() || missed {
            mark + COUNT_GAP
        } else if count.is_some() {
            count_width + COUNT_GAP
        } else if !keys.is_empty() {
            self.caps_width(keys) + COUNT_GAP
        } else {
            0.0
        };
        let (content, height) = self.input.size_of(line);
        let token = line.first().map_or(0, |row| row.verb);
        // A hold's Release keeps the hold's icon.
        let armed = if frame.status.holding {
            Some(Action::Hold)
        } else {
            let name = frame.status.verb;
            Action::ALL.into_iter().find(|a| Some(a.name()) == name)
        };
        let token_icon = armed.map(Icon::Action);
        let width = if self.resting.is_empty() {
            content
                + reserved
                + if token > 0 {
                    2.0 * TOKEN_PAD + TOKEN_GAP + self.token_icon_room(token_icon)
                } else {
                    0.0
                }
        } else {
            self.rest_width()
        };
        let size = (width + DOT + DOT_GAP, height);
        let spot = input_spot(frame, style, size, message, area)?;
        let rect = self.shaken(spot);
        let (left, top) = (rect.left() + pad_x, rect.top() + pad_y);
        self.input.draw(pixmap, rect, &[], None);
        let accent = self.accent(frame.status.mode);
        let middle = top + self.input.line_height / 2.0;
        self.paint_dot(pixmap, (left, middle), accent);
        let mut x = left + DOT + DOT_GAP;
        let mut room = width - 2.0 * pad_x - reserved;
        if let Some(row) = line.first() {
            let label: String = row.text.chars().take(row.verb).collect();
            let label = label.trim_end();
            if !label.is_empty() {
                let used =
                    self.paint_token(pixmap, (x, top), token_icon, label, accent) + TOKEN_GAP;
                x += used;
                room -= used;
            }
            let mut typed = row.skip(row.verb);
            if self.spin.is_some() && frame.status.placeholder() {
                typed.faint = Some(0);
            }
            let shown = self.input.scrolled(&typed, room.max(0.0));
            // Just before the placeholder, as the field is empty; else
            // just after what's typed.
            let end = if frame.status.placeholder() {
                x - CARET - CARET_GAP
            } else {
                x + self.input.width(&shown.text) + CARET_GAP
            };
            self.input.draw_rows(pixmap, (x, top), &[shown]);
            if self.caret {
                self.paint_caret(pixmap, (end, top), accent);
            }
        }
        let right = rect.right() - pad_x;
        if let Some(spin) = self.spin {
            let ink = self.input.style.dimmed;
            self.paint_spinner(pixmap, (right - mark, middle), mark, spin, ink);
        } else if missed {
            self.paint_missed(pixmap, (right - mark, middle), mark);
        } else if let Some(count) = count {
            let row = self.input.row(&count, 0, count.chars().count());
            self.input
                .draw_rows(pixmap, (right - count_width, top), &[row]);
        } else if !keys.is_empty() {
            let faint = frame.status.showing_help();
            self.paint_keys(pixmap, (right - self.caps_width(keys), middle), keys, faint);
        }
        Some(spot)
    }

    /// The armed verb, or `Release` while a hold is down, as a token
    /// tinted in the mode's `color`, as a search field shows a scope: its
    /// `icon`, then its `label`, its left edge at `x`, its top at `top`.
    /// Says how wide it is.
    fn paint_token(
        &mut self,
        pixmap: &mut Pixmap,
        (x, top): (f32, f32),
        icon: Option<Icon>,
        label: &str,
        color: Color,
    ) -> f32 {
        let room = self.token_icon_room(icon);
        let width = self.input.width(label) + room + 2.0 * TOKEN_PAD;
        if let Some(rect) = Rect::from_xywh(x, top, width, self.input.line_height) {
            let look = Mark {
                background: color.alpha(TOKEN_TINT),
                border: color.alpha(0),
                border_width: 0.0,
                radius: TOKEN_RADIUS,
                padding: [0.0; 2],
            };
            paint_box(
                pixmap,
                rect,
                &look,
                Transform::from_scale(self.scale, self.scale),
            );
        }
        if let Some(icon) = icon {
            self.input.icon(pixmap, icon, (x + TOKEN_PAD, top), color);
        }
        let row = Row {
            color,
            ..self.input.row(label, 0, 0)
        };
        self.input
            .draw_rows(pixmap, (x + TOKEN_PAD + room, top), &[row]);
        width
    }

    /// The token's room for `icon`: a line-high square and the gap after.
    fn token_icon_room(&self, icon: Option<Icon>) -> f32 {
        icon.map_or(0.0, |_| self.input.line_height + ICON_GAP)
    }

    /// How wide the placeholder's `keys` are as keycaps, side by side.
    #[allow(clippy::cast_precision_loss)] // two keys
    fn caps_width(&self, keys: &[String]) -> f32 {
        let caps: f32 = keys
            .iter()
            .map(|key| self.messages.width(key) + 2.0 * CAP_PAD[1])
            .sum();
        caps + keys.len().saturating_sub(1) as f32 * CAP_GAP
    }

    /// The placeholder's `keys` as dimmed keycaps in the messages' smaller
    /// text, the first's left edge at `x`, centred on `y`: fainter while
    /// the legend they lead to is up.
    fn paint_keys(
        &mut self,
        pixmap: &mut Pixmap,
        (mut x, y): (f32, f32),
        keys: &[String],
        faint: bool,
    ) {
        let dimmed = self.input.style.dimmed;
        let ink = if faint {
            dimmed.alpha(dimmed.a / 2)
        } else {
            dimmed
        };
        let [pad_y, pad_x] = CAP_PAD;
        let height = self.messages.line_height + 2.0 * pad_y;
        let top = y - height / 2.0;
        let look = Mark {
            background: ink.alpha(ink.a / 6),
            border: ink.alpha(ink.a / 3),
            border_width: 1.0,
            radius: CAP_RADIUS,
            padding: [0.0; 2],
        };
        let scaled = Transform::from_scale(self.scale, self.scale);
        for key in keys {
            let width = self.messages.width(key) + 2.0 * pad_x;
            if let Some(rect) = Rect::from_xywh(x, top, width, height) {
                paint_box(pixmap, rect, &look, scaled);
            }
            let row = Row {
                color: ink,
                ..self.messages.row(key, 0, 0)
            };
            self.messages
                .draw_rows(pixmap, (x + pad_x, top + pad_y), &[row]);
            x += width + CAP_GAP;
        }
    }

    /// The no-match mark, `size` px across, its left edge at `x` and its
    /// centre at `y`: a red disc with an exclamation mark cut out of it,
    /// the box showing through.
    fn paint_missed(&self, pixmap: &mut Pixmap, (x, y): (f32, f32), size: f32) {
        let (radius, bar) = (size / 2.0, size * 0.13);
        let centre = x + radius;
        let clear = Color::rgba(0, 0, 0, 0);
        let stem = Rect::from_ltrb(
            centre - bar / 2.0,
            y - radius * 0.56,
            centre + bar / 2.0,
            y + radius * 0.16,
        );
        let parts = [
            (
                PathBuilder::from_circle(centre, y, radius),
                Info::color(Notice::NoMatch),
            ),
            (stem.and_then(|stem| rounded_rect(stem, bar / 2.0)), clear),
            (
                PathBuilder::from_circle(centre, y + radius * 0.46, bar * 0.6),
                clear,
            ),
        ];
        let parts: Vec<Part> = parts
            .into_iter()
            .filter_map(|(path, color)| {
                path.map(|path| Part {
                    path,
                    width: None,
                    color,
                })
            })
            .collect();
        paint_layer(pixmap, &parts, self.scale);
    }

    /// The spinner, `size` px across, its left edge at `x` and its centre
    /// at `y`: rounded spokes in `color`, the lit one brightest and each
    /// behind it fainter, all as far in as `spin` has faded.
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )] // eight spokes; an alpha within 0-255
    fn paint_spinner(
        &self,
        pixmap: &mut Pixmap,
        (x, y): (f32, f32),
        size: f32,
        spin: Spin,
        color: Color,
    ) {
        let (radius, width) = (size / 2.0, size * SPOKE_WIDTH);
        let centre = x + radius;
        let bar = Rect::from_ltrb(
            centre - width / 2.0,
            y - radius,
            centre + width / 2.0,
            y - size * SPOKE_INNER,
        );
        let Some(spoke) = bar.and_then(|bar| rounded_rect(bar, width / 2.0)) else {
            return;
        };
        let scaled = Transform::from_scale(self.scale, self.scale);
        for i in 0..SPOKES {
            let behind = (spin.lit + SPOKES - i) % SPOKES;
            let strength = (1.0 - behind as f32 * SPOKE_FADE) * spin.shown;
            let ink = color.alpha((f32::from(color.a) * strength).round() as u8);
            let turn = i as f32 * 360.0 / SPOKES as f32;
            let at = Transform::from_rotate_at(turn, centre, y).post_concat(scaled);
            pixmap.fill_path(&spoke, &paint(ink), FillRule::Winding, at, None);
        }
    }

    /// The widest of the input box's first lines at rest, its keys and
    /// padding included, and never under [`REST_WIDTH`]: typing or a mode
    /// switch never changes the box's width.
    fn rest_width(&self) -> f32 {
        let pad_x = self.input.style.padding[1];
        let least = (REST_WIDTH * self.input.style.size).ceil();
        self.resting
            .iter()
            .map(|status| {
                let line = status
                    .line()
                    .map_or(0.0, |(line, _)| self.input.width(&line));
                let keys = if status.keys.is_empty() {
                    0.0
                } else {
                    self.caps_width(&status.keys) + COUNT_GAP
                };
                (line + keys + 2.0 * pad_x).ceil()
            })
            .fold(least, f32::max)
    }

    /// `rect` moved by the shake, in whole buffer px: the box and its
    /// letters move together and stay sharp.
    fn shaken(&self, rect: Rect) -> Rect {
        let shake = (self.shake * self.scale).round() / self.scale;
        Rect::from_xywh(rect.x() + shake, rect.y(), rect.width(), rect.height()).unwrap_or(rect)
    }

    /// The mode's dot, its left edge at `x` and its centre at `y`.
    fn paint_dot(&self, pixmap: &mut Pixmap, (x, y): (f32, f32), color: Color) {
        if let Some(dot) = PathBuilder::from_circle(x + DOT / 2.0, y, DOT / 2.0) {
            let scaled = Transform::from_scale(self.scale, self.scale);
            pixmap.fill_path(&dot, &paint(color), FillRule::Winding, scaled, None);
        }
    }

    /// The insertion point, its left edge at `x`: a thin rounded bar as
    /// tall as the line, in the mode's colour.
    fn paint_caret(&self, pixmap: &mut Pixmap, (x, top): (f32, f32), color: Color) {
        let bar = Rect::from_xywh(x, top, CARET, self.input.line_height);
        if let Some(path) = bar.and_then(|bar| rounded_rect(bar, CARET / 2.0)) {
            let scaled = Transform::from_scale(self.scale, self.scale);
            pixmap.fill_path(&path, &paint(color), FillRule::Winding, scaled, None);
        }
    }

    /// The input box's dot in `mode`: the matches' colour in find mode, the
    /// tags' in hint mode, its own grey between rounds.
    fn accent(&self, mode: Option<Mode>) -> Color {
        match mode {
            Some(Mode::Text) => self.marks.current.border,
            Some(Mode::Tags) => self.tags.style.background,
            None => self.input.style.dimmed,
        }
    }

    /// The input box's lines: what's typed, then the message, wrapped
    /// within a screen `width` wide.
    fn rows(&self, frame: &Frame, width: f32) -> Vec<Row> {
        let text = &self.messages;
        let mut rows = Vec::new();
        let mut typed = 0.0;
        if let Some((line, dimmed)) = frame.status.line() {
            typed = self.input.width(&line);
            rows.push(self.input.row(&line, frame.status.verb_len(), dimmed));
        }
        // A miss is marked in the box itself, when there's a box.
        let marked = frame.status.line().is_some() && frame.status.missed();
        if let Some(Message {
            kind,
            text: message,
            icons,
        }) = frame.status.info.as_ref().filter(|_| !marked)
        {
            let color = Info::color(*kind);
            let screen = width - 2.0 * (EDGE + text.style.padding[1]);
            let room = screen.min(typed.max(MESSAGE_WIDTH * text.style.size));
            let keys = message.contains('\t');
            let lines = if keys {
                message.split('\n').map(str::to_owned).collect()
            } else {
                wrap(message, room, MESSAGE_LINES, |c| text.advance(c))
            };
            rows.extend(lines.into_iter().enumerate().map(|(i, line)| Row {
                text: line,
                verb: 0,
                dimmed: 0,
                faint: None,
                color,
                keys,
                icon: icons.get(i).copied().flatten(),
            }));
        }
        rows
    }

    /// A short filled triangle marks a standalone point override without a tail.
    fn arrow((x, y): (f32, f32), (to_x, to_y): (f32, f32), style: &Style) -> Vec<Part> {
        let arrow = &style.arrow;
        let (color, outline) = arrow.colors(style);
        let distance = (to_x - x).hypot(to_y - y);
        let length = arrow.length.min(distance - 1.0);
        if length <= 0.0 {
            return Vec::new();
        }
        let (dx, dy) = ((to_x - x) / distance, (to_y - y) / distance);
        let (tip_x, tip_y) = (x + dx * length, y + dy * length);
        let half = length * 0.65;
        let mut path = PathBuilder::new();
        path.move_to(x - dy * half, y + dx * half);
        path.line_to(tip_x, tip_y);
        path.line_to(x + dy * half, y - dx * half);
        path.close();
        let path = path.finish().unwrap();
        let mut parts = Vec::new();
        if arrow.outline_width > 0.0 {
            parts.push(Part {
                path: path.clone(),
                width: Some(arrow.outline_width),
                color: outline,
            });
        }
        parts.push(Part {
            path,
            width: None,
            color,
        });
        parts
    }

    /// One line of a match: its box grown by the mark's padding, filled
    /// and bordered as a tag is, with no letters.
    fn paint_highlight(&self, pixmap: &mut Pixmap, highlight: Highlight, scaled: Transform) {
        let (mark, grow) = if highlight.current {
            (self.marks.current, self.pop)
        } else {
            (self.marks.all, 0.0)
        };
        let [pad_y, pad_x] = mark.padding;
        if let Some(rect) = padded(highlight.rect, [pad_y + grow, pad_x + grow]) {
            paint_box(pixmap, rect, &mark, scaled);
        }
    }

    /// A word's first letter, at `letter`, as `[words.first_character]` marks it: a
    /// line along the bottom of its box, a translucent box over it, or a dot
    /// centred on its box's bottom edge.
    #[allow(clippy::cast_precision_loss)] // screen coordinates are far below 2^24
    fn paint_start(&self, pixmap: &mut Pixmap, letter: BoxRect, scaled: Transform) {
        let starts = self.marks.starts;
        let (rect, mark) = match starts.mark {
            StartMark::Off => return,
            StartMark::Underline => {
                let line = Mark {
                    border_width: 0.0,
                    radius: starts.thickness / 2.0,
                    ..starts.look
                };
                let (x, w) = (letter.x as f32, letter.w as f32);
                let y = letter.bottom() as f32 - starts.thickness;
                (Rect::from_xywh(x, y, w, starts.thickness), line)
            }
            StartMark::Box => {
                let tint = Mark {
                    background: self.marks.all.background,
                    ..starts.look
                };
                (padded(letter, starts.look.padding), tint)
            }
            StartMark::Dot => {
                let diameter = starts.diameter;
                let x = letter.x as f32 + (letter.w as f32 - diameter) / 2.0;
                let y = letter.bottom() as f32 - 1.0;
                let dot = Mark {
                    border_width: 0.0,
                    radius: diameter / 2.0,
                    ..starts.look
                };
                (Rect::from_xywh(x, y, diameter, diameter), dot)
            }
        };
        if let Some(rect) = rect {
            paint_box(pixmap, rect, &mark, scaled);
        }
    }
}

/// `r` grown by `[vertical, horizontal]` px each side, as a mark pads its
/// text.
#[allow(clippy::cast_precision_loss)] // screen coordinates are far below 2^24
fn padded(r: BoxRect, [pad_y, pad_x]: [f32; 2]) -> Option<Rect> {
    Rect::from_xywh(
        r.x as f32 - pad_x,
        r.y as f32 - pad_y,
        r.w as f32 + 2.0 * pad_x,
        r.h as f32 + 2.0 * pad_y,
    )
}

/// A font and glyph cache for one look; the tags and the input box have
/// their own.
struct TextPainter {
    style: Style,
    font: fontdue::Font,
    /// Buffer px per logical px: glyphs are rasterized this much bigger.
    scale: f32,
    /// Distance from a line's top to its baseline, and its full height,
    /// in logical px.
    ascent: f32,
    line_height: f32,
    /// Keyed by letter and colour.
    glyphs: HashMap<(char, Color), Glyph>,
}

impl TextPainter {
    fn new(style: &Style, scale: f32) -> Result<Self> {
        let font = font::load(&style.font, style.size * scale)?;
        let (ascent, line_height) = font
            .horizontal_line_metrics(style.size)
            .map_or((style.size, style.size * 1.2), |m| {
                (m.ascent, m.ascent - m.descent)
            });
        Ok(Self {
            style: style.clone(),
            font,
            scale,
            ascent,
            line_height,
            glyphs: HashMap::new(),
        })
    }

    /// How far a letter moves the pen, in logical px.
    fn advance(&self, letter: char) -> f32 {
        self.font.metrics(letter, self.style.size).advance_width
    }

    /// How wide `text` is, in logical px.
    fn width(&self, text: &str) -> f32 {
        text.chars().map(|c| self.advance(c)).sum()
    }

    /// The gap between two columns: the box's side padding, twice.
    fn gap(&self) -> f32 {
        2.0 * self.style.padding[1]
    }

    /// Each column's width: the widest of its cells in the rows with
    /// tabs. A row without one is a line of its own.
    fn columns(&self, rows: &[Row]) -> Vec<f32> {
        let mut widths: Vec<f32> = Vec::new();
        for row in rows.iter().filter(|r| r.text.contains('\t')) {
            for (i, cell) in row.text.split('\t').enumerate() {
                let width = self.width(cell);
                match widths.get_mut(i) {
                    Some(widest) => *widest = widest.max(width),
                    None => widths.push(width),
                }
            }
        }
        widths
    }

    /// The icon column, a line-high square and the gap after it, when a
    /// row has an icon.
    fn icon_room(&self, rows: &[Row]) -> f32 {
        if rows.iter().any(|r| r.icon.is_some()) {
            self.line_height + ICON_GAP
        } else {
            0.0
        }
    }

    /// The width of the rows with tabs: the icon column, then each column
    /// and the gaps between them.
    #[allow(clippy::cast_precision_loss)] // a legend has two columns
    fn table(&self, rows: &[Row]) -> f32 {
        let columns = self.columns(rows);
        self.icon_room(rows)
            + columns.iter().sum::<f32>()
            + columns.len().saturating_sub(1) as f32 * self.gap()
    }

    /// `icon` in `color`, in a line-high square at `(x, top)`, in logical
    /// px.
    fn icon(&self, pixmap: &mut Pixmap, icon: Icon, (x, top): (f32, f32), color: Color) {
        let Some(path) = icon::path(icon) else {
            return;
        };
        let s = self.scale;
        let unit = self.line_height / icon::GRID * s;
        let place = Transform::from_row(unit, 0.0, 0.0, unit, x * s, top * s);
        pixmap.fill_path(&path, &paint(color), FillRule::Winding, place, None);
    }

    /// A tag's box size: its text plus padding on every side.
    fn size(&self, text: &str) -> (f32, f32) {
        self.size_of(&[self.row(text, 0, 0)])
    }

    /// A box's size: its widest row and every row's height, plus padding
    /// on every side.
    #[allow(clippy::cast_precision_loss)] // a box has a few rows
    fn size_of(&self, rows: &[Row]) -> (f32, f32) {
        let [pad_y, pad_x] = self.style.padding;
        let table = self.table(rows);
        let width = rows
            .iter()
            .map(|row| {
                if row.text.contains('\t') {
                    table
                } else {
                    self.width(&row.text)
                }
            })
            .fold(0.0, f32::max);
        (
            (width + 2.0 * pad_x).ceil(),
            (self.line_height * rows.len() as f32 + 2.0 * pad_y).ceil(),
        )
    }

    /// A row of `text` in the text colour, its first `typed` letters
    /// dimmed, the first `verb` of those in the verb colour: a tag, or
    /// what's typed in the input box.
    fn row(&self, text: &str, verb: usize, typed: usize) -> Row {
        Row {
            text: text.to_owned(),
            verb,
            dimmed: typed,
            faint: None,
            color: self.style.text,
            keys: false,
            icon: None,
        }
    }

    /// `row` within `room` px: the characters that don't fit give way at
    /// its start, so the end, where typing goes, stays in view.
    fn scrolled(&self, row: &Row, room: f32) -> Row {
        let mut gone = 0;
        let mut text = row.text.as_str();
        while self.width(text) > room
            && let Some(first) = text.chars().next()
        {
            text = &text[first.len_utf8()..];
            gone += 1;
        }
        row.skip(gone)
    }

    fn paint_tag(
        &mut self,
        pixmap: &mut Pixmap,
        tag: &Tag,
        area: (f32, f32),
        toward: Option<(f32, f32)>,
    ) {
        let row = self.row(&tag.text, 0, tag.typed);
        let size = self.size_of(std::slice::from_ref(&row));
        if let Some(rect) = place(tag.at, tag.position, size, area) {
            let (rect, toward) = shift_tag(rect, self.style.radius, toward);
            self.draw(pixmap, rect, &[row], toward);
        }
    }

    /// The box at `rect` (logical px) and its rows, each on a baseline
    /// `ascent` below the row's top. Each column starts past the widest cell of the one
    /// before.
    fn draw(&mut self, pixmap: &mut Pixmap, rect: Rect, rows: &[Row], toward: Option<(f32, f32)>) {
        let s = self.scale;
        let scaled = Transform::from_scale(s, s);
        let style = &self.style;
        paint_shadow(pixmap, rect, style, scaled);
        let pointer =
            toward.and_then(|to| Pointer::new(rect, style.radius, to, style.arrow.length));
        if let Some(pointer) = pointer {
            paint_bubble(pixmap, rect, style, &pointer, scaled);
        } else {
            let look = Mark {
                background: style.background,
                border: style.border,
                border_width: style.border_width,
                radius: style.radius,
                padding: style.padding,
            };
            paint_box(pixmap, rect, &look, scaled);
        }
        let [pad_y, pad_x] = style.padding;
        self.draw_rows(pixmap, (rect.left() + pad_x, rect.top() + pad_y), rows);
    }

    /// Draw rows without a background so a box can contain multiple text sizes.
    fn draw_rows(&mut self, pixmap: &mut Pixmap, (left, mut top): (f32, f32), rows: &[Row]) {
        let dimmed = self.style.dimmed;
        let faint = dimmed.alpha(dimmed.a / 2);
        let (columns, gap) = (self.columns(rows), self.gap());
        let (table, icons) = (self.table(rows), self.icon_room(rows));
        for row in rows {
            let baseline = top + self.ascent;
            let mut start = left;
            let mut index = 0;
            // A legend line without a key is a note: dimmed, centred.
            let note = row.keys && !row.text.contains('\t');
            if row.keys && !note {
                if let Some(icon) = row.icon {
                    self.icon(pixmap, icon, (left, top), row.color);
                }
                start += icons;
            }
            for (i, cell) in row.text.split('\t').enumerate() {
                let mut pen = start;
                if note {
                    pen += ((table - self.width(cell)) / 2.0).max(0.0);
                } else if row.keys && i > 0 {
                    pen += columns[i] - self.width(cell);
                }
                for letter in cell.chars() {
                    let color = if row.faint.is_some_and(|from| index >= from) {
                        faint
                    } else if index < row.dimmed || row.keys && (i > 0 || note) {
                        dimmed
                    } else {
                        row.color
                    };
                    pen += self.letter(pixmap, (pen, baseline), letter, color);
                    index += 1;
                }
                // The tab counts as a character.
                index += 1;
                start += columns.get(i).copied().unwrap_or_default() + gap;
            }
            top += self.line_height;
        }
    }

    /// Draws `letter` in `color` with the pen at `(pen, baseline)`, in
    /// logical px, and says how far the pen moves.
    fn letter(
        &mut self,
        pixmap: &mut Pixmap,
        (pen, baseline): (f32, f32),
        letter: char,
        color: Color,
    ) -> f32 {
        let s = self.scale;
        let advance = self.advance(letter);
        let glyph = self.glyph(letter, color);
        let m = glyph.metrics;
        if let Some(ink) = &glyph.pixmap {
            // fontdue measures `ymin` up from the baseline to the glyph's
            // bottom edge; pixmaps count down from the top.
            #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
            let (x, y) = (
                (pen * s + m.xmin as f32).round() as i32,
                (baseline * s - m.ymin as f32 - m.height as f32).round() as i32,
            );
            pixmap.draw_pixmap(
                x,
                y,
                ink.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
        }
        advance
    }

    /// A letter in `color`, rasterized on first use at the buffer's size.
    fn glyph(&mut self, letter: char, color: Color) -> &Glyph {
        let (font, size) = (&self.font, self.style.size * self.scale);
        // `entry().or_insert_with` looks the key up once and runs the closure
        // only when it's missing: the cache in one line.
        self.glyphs.entry((letter, color)).or_insert_with(|| {
            let (metrics, coverage) = font.rasterize(letter, size);
            Glyph {
                metrics,
                pixmap: tint(&coverage, metrics.width, metrics.height, color),
            }
        })
    }
}

/// `text` in at most `most` lines no wider than `room`, broken at spaces,
/// or inside a word too wide for a line. What doesn't fit is cut, and the
/// last line ends in `…`.
fn wrap(text: &str, room: f32, most: usize, advance: impl Fn(char) -> f32) -> Vec<String> {
    let width = |s: &str| s.chars().map(&advance).sum::<f32>();
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let joined = if line.is_empty() {
            word.to_owned()
        } else {
            format!("{line} {word}")
        };
        if width(&joined) <= room {
            line = joined;
            continue;
        }
        if !line.is_empty() {
            lines.push(std::mem::take(&mut line));
        }
        for letter in word.chars() {
            if !line.is_empty() && width(&line) + advance(letter) > room {
                lines.push(std::mem::take(&mut line));
            }
            line.push(letter);
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    if lines.len() > most {
        lines.truncate(most);
        if let Some(last) = lines.last_mut() {
            while !last.is_empty() && width(last.trim_end()) + advance('…') > room {
                last.pop();
            }
            last.truncate(last.trim_end().len());
            last.push('…');
        }
    }
    lines
}

/// Where a tag of `size` goes with its `position` point on `at`, nudged to
/// stay `EDGE` px inside an area of `area`. `None` only if the area is too
/// small to hold it.
#[allow(clippy::cast_precision_loss)] // screen coordinates are far below 2^24
fn place(
    at: Point,
    position: Position,
    (w, h): (f32, f32),
    (area_w, area_h): (f32, f32),
) -> Option<Rect> {
    let (across, down) = position.halves();
    let x = (at.x as f32 - w * across as f32 / 2.0)
        .round()
        .clamp(EDGE, (area_w - w - EDGE).max(EDGE));
    let y = (at.y as f32 - h * down as f32 / 2.0)
        .round()
        .clamp(EDGE, (area_h - h - EDGE).max(EDGE));
    Rect::from_xywh(x, y, w, h)
}

/// Where `[input]` puts a box of `size` on the screen, `MARGIN` px in from
/// its edges. If that, or a box of `message` size [`beside`] it, covers
/// the current match, the box goes to the other half of the screen, where
/// its own vertical offset doesn't apply.
#[allow(clippy::cast_possible_truncation)] // logical sizes fit an i32
fn input_spot(
    frame: &Frame,
    style: &Style,
    size: (f32, f32),
    message: Option<(f32, f32)>,
    (w, h): (f32, f32),
) -> Option<Rect> {
    let inset = BoxRect::new(
        MARGIN,
        MARGIN,
        (w as i32 - 2 * MARGIN).max(0),
        (h as i32 - 2 * MARGIN).max(0),
    );
    let [x, y] = style.offset;
    let spot = |position: Position, y: i32| {
        let at = position.on(inset).offset(Point::new(x, y));
        place(at, position, size, (w, h))
    };
    let hits = |rect: Rect| {
        frame
            .highlights
            .iter()
            .any(|h| h.current && whole_px(rect).intersect(h.rect).is_some())
    };
    let covers =
        |rect: Rect| hits(rect) || message.is_some_and(|size| hits(beside(rect, size, (w, h))));
    let first = spot(style.position, y)?;
    if !covers(first) {
        return Some(first);
    }
    dodges(style.position)
        .iter()
        .filter_map(|&position| spot(position, 0))
        .find(|&rect| !covers(rect))
        .or(Some(first))
}

/// A box of `size` centred on `input`, over it when `input` sits in the
/// screen's lower half and under it otherwise, kept on the screen.
fn beside(input: Rect, size: (f32, f32), (w, h): (f32, f32)) -> Rect {
    let x =
        (input.left() + (input.width() - size.0) / 2.0).clamp(EDGE, (w - size.0 - EDGE).max(EDGE));
    let y = if input.top() + input.height() / 2.0 > h / 2.0 {
        input.top() - LEGEND_GAP - size.1
    } else {
        input.bottom() + LEGEND_GAP
    };
    Rect::from_xywh(x, y.max(EDGE), size.0, size.1).unwrap_or(input)
}

/// Where the input box tries instead of `position`, in order: the same
/// side of the screen's other half.
const fn dodges(position: Position) -> &'static [Position] {
    match position {
        Position::TopLeft => &[Position::BottomLeft],
        Position::Top => &[Position::Bottom],
        Position::TopRight => &[Position::BottomRight],
        Position::BottomLeft => &[Position::TopLeft],
        Position::Bottom => &[Position::Top],
        Position::BottomRight => &[Position::TopRight],
        Position::Left => &[Position::BottomLeft, Position::TopLeft],
        Position::Auto | Position::Center => &[Position::Bottom, Position::Top],
        Position::Right => &[Position::BottomRight, Position::TopRight],
    }
}

/// Every pixel at `alpha` of its opacity: what a held peek key leaves of
/// what it fades. The buffer is premultiplied, so every channel scales alike.
pub fn fade(pixmap: &mut Pixmap, alpha: u8) {
    for byte in pixmap.data_mut() {
        let faded = (u16::from(*byte) * u16::from(alpha) + 127) / 255;
        *byte = u8::try_from(faded).unwrap_or(u8::MAX);
    }
}

/// A drawn box in whole px, as placement counts.
#[allow(clippy::cast_possible_truncation)] // logical sizes fit an i32
fn whole_px(rect: Rect) -> BoxRect {
    BoxRect::new(
        rect.x() as i32,
        rect.y() as i32,
        rect.width() as i32,
        rect.height() as i32,
    )
}

/// A box filled and bordered in `look`'s colours: the fill, then the border
/// stroked half a width inside, so the whole line stays within the box.
/// Its padding is the caller's business. `rect` is in logical px, which
/// `transform` takes to the buffer's.
fn paint_box(pixmap: &mut Pixmap, rect: Rect, look: &Mark, transform: Transform) {
    let inset = look.border_width / 2.0;
    if let Some(path) = rounded_rect(rect, look.radius) {
        pixmap.fill_path(
            &path,
            &paint(look.background),
            FillRule::Winding,
            transform,
            None,
        );
    }
    if look.border_width > 0.0
        && let Some(inner) = Rect::from_ltrb(
            rect.left() + inset,
            rect.top() + inset,
            rect.right() - inset,
            rect.bottom() - inset,
        )
        && let Some(path) = rounded_rect(inner, (look.radius - inset).max(0.0))
    {
        let stroke = Stroke {
            width: look.border_width,
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &paint(look.border), &stroke, transform, None);
    }
}

/// Draw the configured shadow outside the box, keeping translucent fills uniform.
#[allow(clippy::cast_precision_loss)] // logical offsets and physical screen coordinates fit an f32
fn paint_shadow(pixmap: &mut Pixmap, rect: Rect, style: &Style, transform: Transform) {
    let color = style.shadow;
    if color.a == 0 {
        return;
    }
    let [dx, dy] = style.shadow_offset.map(|value| value as f32);
    let size = style.shadow_size;
    let Some(area) = Rect::from_ltrb(
        rect.left() + dx - size,
        rect.top() + dy - size,
        rect.right() + dx + size,
        rect.bottom() + dy + size,
    )
    .and_then(|r| r.transform(transform))
    .and_then(|r| r.round_out())
    .zip(IntRect::from_xywh(0, 0, pixmap.width(), pixmap.height()))
    .and_then(|(r, screen)| r.intersect(&screen)) else {
        return;
    };
    let Some(mut layer) = Pixmap::new(area.width(), area.height()) else {
        return;
    };
    let Some(mut outside) = Mask::new(area.width(), area.height()) else {
        return;
    };
    let transform = transform.post_translate(-area.left() as f32, -area.top() as f32);
    if let Some(shape) = rounded_rect(rect, style.radius) {
        outside.fill_path(&shape, FillRule::Winding, true, transform);
    }
    outside.invert();
    // A ring for every px of its size, at least three, stacked: each pixel
    // darkens by one faint layer for every ring that reaches it, so the
    // shadow fades evenly, with no steps, toward its outer edge.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // a size of 0-100 px
    let rings = size.ceil().max(3.0) as u8;
    let layer_alpha = (u16::from(color.a) * 9 / 10 / (u16::from(rings) + 1)).max(1);
    let fill = paint(Color {
        a: u8::try_from(layer_alpha).unwrap_or(u8::MAX),
        ..color
    });
    for ring in (0..=rings).rev() {
        let spread = size * f32::from(ring) / f32::from(rings);
        let shadow = Rect::from_ltrb(
            rect.left() + dx - spread,
            rect.top() + dy - spread,
            rect.right() + dx + spread,
            rect.bottom() + dy + spread,
        );
        if let Some(path) = shadow.and_then(|r| rounded_rect(r, style.radius + spread)) {
            layer.fill_path(&path, &fill, FillRule::Winding, transform, None);
        }
    }
    layer.apply_mask(&outside);
    pixmap.draw_pixmap(
        area.left(),
        area.top(),
        layer.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );
}

/// A point as tiny-skia coordinates: the centre of its pixel, not the
/// corner.
#[allow(clippy::cast_precision_loss)] // screen coordinates are far below 2^24
fn centre(at: Point) -> (f32, f32) {
    (at.x as f32 + 0.5, at.y as f32 + 0.5)
}

/// Centered or clamped hints omit arrows through their own control.
fn control_edge(rect: Rect, control: BoxRect) -> Option<(f32, f32)> {
    let target = padded(control, [0.0, 0.0])?;
    if rect.intersect(&target).is_some() {
        return None;
    }
    nearest_edge(
        target,
        0.0,
        (
            rect.x() + rect.width() / 2.0,
            rect.y() + rect.height() / 2.0,
        ),
    )
}

/// Move the bubble and attached arrow together, for both placement and painting.
fn shift_tag(rect: Rect, radius: f32, toward: Option<(f32, f32)>) -> (Rect, Option<(f32, f32)>) {
    if let Some(to) = toward
        && let Some(from) = nearest_edge(rect, radius, to)
    {
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let distance = dx.hypot(dy);
        let (dx, dy) = (4.0 * dx / distance, 4.0 * dy / distance);
        let rect =
            Rect::from_xywh(rect.x() + dx, rect.y() + dy, rect.width(), rect.height()).unwrap();
        return (rect, Some((to.0 + dx, to.1 + dy)));
    }
    (rect, toward)
}

/// The closest point on a rounded tag's outline. A target inside the tag
/// needs no arrow through its background and letters.
fn nearest_edge(rect: Rect, radius: f32, (x, y): (f32, f32)) -> Option<(f32, f32)> {
    let radius = radius.min(rect.width() / 2.0).min(rect.height() / 2.0);
    let inner_x = x.clamp(rect.left() + radius, rect.right() - radius);
    let inner_y = y.clamp(rect.top() + radius, rect.bottom() - radius);
    let (dx, dy) = (x - inner_x, y - inner_y);
    let distance = dx.hypot(dy);
    if distance <= radius {
        return None;
    }
    Some((
        inner_x + dx * radius / distance,
        inner_y + dy * radius / distance,
    ))
}

/// A triangular extension of a hint's nearest straight edge.
struct Pointer {
    side: Side,
    center: f32,
    half: f32,
    tip: (f32, f32),
}

impl Pointer {
    fn new(rect: Rect, radius: f32, to: (f32, f32), length: f32) -> Option<Self> {
        let from = nearest_edge(rect, radius, to)?;
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let side = if dx.abs() > dy.abs() {
            if dx < 0.0 { Side::Left } else { Side::Right }
        } else if dy < 0.0 {
            Side::Above
        } else {
            Side::Below
        };
        let radius = radius.min(rect.width() / 2.0).min(rect.height() / 2.0);
        let vertical = matches!(side, Side::Left | Side::Right);
        let (start, end, along) = if vertical {
            (rect.top() + radius, rect.bottom() - radius, to.1)
        } else {
            (rect.left() + radius, rect.right() - radius, to.0)
        };
        let half = (length * 0.8).min((end - start) / 2.0);
        if length <= 0.0 || half <= 0.0 {
            return None;
        }
        let center = along.clamp(start + half, end - half);
        let base = match side {
            Side::Left => (rect.left(), center),
            Side::Right => (rect.right(), center),
            Side::Above => (center, rect.top()),
            Side::Below => (center, rect.bottom()),
            Side::Center => unreachable!(),
        };
        let distance = (to.0 - base.0).hypot(to.1 - base.1);
        let length = length.min(distance);
        Some(Self {
            side,
            center,
            half,
            tip: (
                base.0 + (to.0 - base.0) / distance * length,
                base.1 + (to.1 - base.1) / distance * length,
            ),
        })
    }

    fn base(&self, rect: Rect) -> ((f32, f32), (f32, f32)) {
        let (low, high) = (self.center - self.half, self.center + self.half);
        match self.side {
            Side::Above => ((low, rect.top()), (high, rect.top())),
            Side::Right => ((rect.right(), low), (rect.right(), high)),
            Side::Below => ((high, rect.bottom()), (low, rect.bottom())),
            Side::Left => ((rect.left(), high), (rect.left(), low)),
            Side::Center => unreachable!(),
        }
    }

    fn append(&self, path: &mut PathBuilder, rect: Rect, side: Side) {
        if self.side != side {
            return;
        }
        let (a, b) = self.base(rect);
        path.line_to(a.0, a.1);
        path.line_to(self.tip.0, self.tip.1);
        path.line_to(b.0, b.1);
    }
}

/// Draw an inward geometric border, then smooth the shared box/pointer silhouette once.
#[allow(clippy::cast_precision_loss)] // local buffer dimensions fit an f32
fn paint_bubble(
    pixmap: &mut Pixmap,
    rect: Rect,
    style: &Style,
    pointer: &Pointer,
    transform: Transform,
) {
    let Some(shape) = bubble_path(rect, style.radius, Some(pointer)) else {
        return;
    };
    let Some(area) = shape
        .bounds()
        .transform(transform)
        // Round edges independently: tiny-skia's round_out rounds the size,
        // which can clip the last row or column at a fractional origin.
        .and_then(|r| {
            Rect::from_ltrb(
                r.left().floor(),
                r.top().floor(),
                r.right().ceil(),
                r.bottom().ceil(),
            )
        })
        .and_then(|r| r.round_out())
        .zip(IntRect::from_xywh(0, 0, pixmap.width(), pixmap.height()))
        .and_then(|(r, screen)| r.intersect(&screen))
    else {
        return;
    };
    let Some(mut layer) = Pixmap::new(area.width(), area.height()) else {
        return;
    };
    let transform = transform.post_translate(-area.left() as f32, -area.top() as f32);
    let mut mask = Mask::new(area.width(), area.height()).unwrap();
    mask.fill_path(&shape, FillRule::Winding, true, transform);
    let bounds = Rect::from_xywh(0.0, 0.0, area.width() as f32, area.height() as f32).unwrap();
    layer.fill_rect(
        bounds,
        &paint(style.background),
        Transform::identity(),
        None,
    );
    let body = rect.transform(transform).unwrap();
    if let Some(color) = style.arrow.color {
        let mut outside = Mask::new(area.width(), area.height()).unwrap();
        let mut path = PathBuilder::new();
        path.push_rect(body);
        outside.fill_path(
            &path.finish().unwrap(),
            FillRule::Winding,
            false,
            Transform::identity(),
        );
        outside.invert();
        replace_masked(&mut layer, &outside, color);
    }
    for (outside, width, color) in [
        (false, style.border_width, style.border),
        (
            true,
            style.arrow.outline_width,
            style.arrow.outline.unwrap_or(style.border),
        ),
    ] {
        if width <= 0.0 {
            continue;
        }
        let stroke = Stroke {
            width: width * 2.0,
            ..Stroke::default()
        };
        let Some(rim) = shape.stroke(&stroke, transform.sx) else {
            continue;
        };
        let mut border = Mask::new(area.width(), area.height()).unwrap();
        border.fill_path(&rim, FillRule::Winding, true, transform);
        for y in 0..area.height() {
            for x in 0..area.width() {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let in_body = px >= body.left()
                    && px < body.right()
                    && py >= body.top()
                    && py < body.bottom();
                if in_body == outside {
                    border.data_mut()[(y * area.width() + x) as usize] = 0;
                }
            }
        }
        replace_masked(&mut layer, &border, color);
    }
    layer.apply_mask(&mask);
    pixmap.draw_pixmap(
        area.left(),
        area.top(),
        layer.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );
}

/// Replace covered pixels without adding opacity to translucent fills or borders.
fn replace_masked(layer: &mut Pixmap, mask: &Mask, color: Color) {
    let color = tiny_skia::ColorU8::from_rgba(color.r, color.g, color.b, color.a).premultiply();
    for (pixel, &cover) in layer.pixels_mut().iter_mut().zip(mask.data()) {
        if cover == 0 {
            continue;
        }
        let mix = |source, destination| {
            let value = u16::from(source) * u16::from(cover)
                + u16::from(destination) * u16::from(255 - cover);
            u8::try_from((value + 127) / 255).unwrap()
        };
        *pixel = PremultipliedColorU8::from_rgba(
            mix(color.red(), pixel.red()),
            mix(color.green(), pixel.green()),
            mix(color.blue(), pixel.blue()),
            mix(color.alpha(), pixel.alpha()),
        )
        .unwrap();
    }
}

/// A rectangle with rounded corners, as a path. Each corner is a cubic
/// Bézier curve; `KAPPA` is the control-point distance that makes a cubic
/// the closest match to a quarter circle.
fn rounded_rect(rect: Rect, radius: f32) -> Option<Path> {
    bubble_path(rect, radius, None)
}

/// A single closed perimeter shared by the box and its optional pointer.
fn bubble_path(rect: Rect, radius: f32, pointer: Option<&Pointer>) -> Option<Path> {
    const KAPPA: f32 = 0.552_284_8;
    let radius = radius.min(rect.width() / 2.0).min(rect.height() / 2.0);
    let (left, top, right, bottom) = (rect.left(), rect.top(), rect.right(), rect.bottom());
    // How far each control point sits from the corner itself.
    let pull = radius * (1.0 - KAPPA);
    let mut path = PathBuilder::new();
    path.move_to(left + radius, top);
    if let Some(p) = pointer {
        p.append(&mut path, rect, Side::Above);
    }
    path.line_to(right - radius, top);
    path.cubic_to(right - pull, top, right, top + pull, right, top + radius);
    if let Some(p) = pointer {
        p.append(&mut path, rect, Side::Right);
    }
    path.line_to(right, bottom - radius);
    path.cubic_to(
        right,
        bottom - pull,
        right - pull,
        bottom,
        right - radius,
        bottom,
    );
    if let Some(p) = pointer {
        p.append(&mut path, rect, Side::Below);
    }
    path.line_to(left + radius, bottom);
    path.cubic_to(
        left + pull,
        bottom,
        left,
        bottom - pull,
        left,
        bottom - radius,
    );
    if let Some(p) = pointer {
        p.append(&mut path, rect, Side::Left);
    }
    path.line_to(left, top + radius);
    path.cubic_to(left, top + pull, left + pull, top, left + radius, top);
    path.close();
    path.finish()
}

/// One part of an arrow: `path` stroked `width` px wide, or filled when
/// `width` is `None`.
struct Part {
    path: Path,
    width: Option<f32>,
    color: Color,
}

/// Paints `parts` on a layer of their own, each replacing what's under it,
/// then lays the layer over `pixmap`. A translucent arrow then shows
/// the window behind it, not the outline it sits in. The parts are in
/// logical px, drawn at `scale` buffer px each.
fn paint_layer(pixmap: &mut Pixmap, parts: &[Part], scale: f32) {
    let corners: Vec<_> = parts
        .iter()
        .flat_map(|part| {
            // Half the stroke, and a buffer pixel for the anti-aliased edge.
            let grow = part.width.unwrap_or(0.0) / 2.0 + 1.0 / scale;
            let b = part.path.bounds();
            [
                tiny_skia::Point::from_xy((b.left() - grow) * scale, (b.top() - grow) * scale),
                tiny_skia::Point::from_xy((b.right() + grow) * scale, (b.bottom() + grow) * scale),
            ]
        })
        .collect();
    let Some(area) = Rect::from_points(&corners)
        .and_then(|r| r.round_out())
        .zip(IntRect::from_xywh(0, 0, pixmap.width(), pixmap.height()))
        .and_then(|(r, screen)| r.intersect(&screen))
    else {
        return;
    };
    let Some(mut layer) = Pixmap::new(area.width(), area.height()) else {
        return;
    };
    #[allow(clippy::cast_precision_loss)] // monitor sizes are far below 2^24
    let shift =
        Transform::from_scale(scale, scale).post_translate(-area.left() as f32, -area.top() as f32);
    for part in parts {
        let mut paint = paint(part.color);
        paint.blend_mode = BlendMode::Source;
        match part.width {
            Some(width) => {
                let stroke = Stroke {
                    width,
                    ..Stroke::default()
                };
                layer.stroke_path(&part.path, &paint, &stroke, shift, None);
            }
            None => layer.fill_path(&part.path, &paint, FillRule::Winding, shift, None),
        }
    }
    pixmap.draw_pixmap(
        area.left(),
        area.top(),
        layer.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );
}

fn paint(color: Color) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(color.r, color.g, color.b, color.a);
    paint
}

/// A glyph's coverage map as a pixmap in `color`. Pixmaps store
/// premultiplied colour (each channel already multiplied by alpha), which is
/// what makes blending a single multiply-add.
fn tint(coverage: &[u8], width: usize, height: usize, color: Color) -> Option<Pixmap> {
    let mut pixmap = Pixmap::new(u32::try_from(width).ok()?, u32::try_from(height).ok()?)?;
    let scale = |channel: u8, by: u8| {
        u8::try_from(u16::from(channel) * u16::from(by) / 255).unwrap_or(u8::MAX)
    };
    for (pixel, &cover) in pixmap.pixels_mut().iter_mut().zip(coverage) {
        let alpha = scale(color.a, cover);
        let premultiplied = PremultipliedColorU8::from_rgba(
            scale(color.r, alpha),
            scale(color.g, alpha),
            scale(color.b, alpha),
            alpha,
        );
        *pixel = premultiplied.unwrap_or(PremultipliedColorU8::TRANSPARENT);
    }
    Some(pixmap)
}

/// Copies a pixmap into a `wl_shm` buffer. tiny-skia stores bytes as R, G,
/// B, A; Wayland's ARGB8888 is a little-endian 32-bit number, which in
/// memory is B, G, R, A. Both are premultiplied, so only red and blue swap.
pub fn to_argb8888(pixmap: &Pixmap, out: &mut [u8]) {
    // `as_chunks::<4>` views the bytes as `[u8; 4]` arrays, one per pixel,
    // so each can be taken apart by name; the second half of the pair is
    // the leftover bytes, none here.
    let (pixels, _) = pixmap.data().as_chunks::<4>();
    let (slots, _) = out.as_chunks_mut::<4>();
    for (&[r, g, b, a], slot) in pixels.iter().zip(slots) {
        *slot = [b, g, r, a];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::Notice;

    fn plain_tag(x: i32, y: i32, text: &str) -> Tag {
        Tag {
            at: Point::new(x, y),
            position: Position::TopLeft,
            control: None,
            text: text.into(),
            typed: 0,
            target: None,
            object: None,
            kind: Kind::Plain,
        }
    }

    #[test]
    fn query_has_its_own_font_colours_and_box_above_the_marks() {
        let tags = Style {
            size: 8.0,
            text: Color::rgba(0xff, 0, 0, 0xff),
            ..Style::default()
        };
        let mut marks = Marks::new(&tags);
        marks.all.background = Color::rgba(0, 0, 0xff, 0xff);
        marks.all.padding = [0.0, 0.0];
        marks.all.radius = 0.0;
        marks.current = Mark {
            background: Color::rgba(0xff, 0, 0xff, 0xff),
            ..marks.all
        };
        let input = Style {
            font: "serif".into(),
            size: 28.0,
            text: Color::rgba(0, 0xff, 0, 0xff),
            background: Color::rgba(0x11, 0x11, 0x11, 0xff),
            border: Color::rgba(0xff, 0xff, 0, 0xff),
            border_width: 2.0,
            radius: 0.0,
            padding: [8.0, 12.0],
            position: Position::TopLeft,
            offset: [20, 20],
            ..crate::style::Input::new(&tags).style
        };
        let mut painter = Painter::new(&tags, &marks, &input, &Info::default(), 1.0).unwrap();
        let mut pixmap = Pixmap::new(300, 160).unwrap();
        assert!(painter.input.size("AB").0 > painter.tags.size("AB").0);
        let mut frame = Frame {
            highlights: vec![
                Highlight {
                    rect: BoxRect::new(0, 0, 300, 160),
                    current: false,
                },
                Highlight {
                    rect: BoxRect::new(200, 100, 50, 20),
                    current: true,
                },
            ],
            status: Status::dimmed("A", "B"),
            ..Frame::default()
        };
        painter.paint(&mut pixmap, &frame);
        let rgb = |map: &Pixmap, x, y| {
            let p = map.pixel(x, y).unwrap();
            (p.red(), p.green(), p.blue())
        };
        assert_eq!(rgb(&pixmap, 290, 150), (0, 0, 255), "ordinary mark");
        assert_eq!(rgb(&pixmap, 220, 110), (255, 0, 255), "selected mark");
        // At the top left, `MARGIN` in, then the offset.
        assert_eq!(rgb(&pixmap, 60, 60), (255, 255, 0), "input border");
        assert_eq!(rgb(&pixmap, 64, 64), (17, 17, 17), "input background");
        assert!(
            pixmap
                .pixels()
                .iter()
                .any(|p| p.green() > 200 && p.red() < 30 && p.blue() < 30),
            "input text"
        );
        frame.status = Status::default();
        painter.paint(&mut pixmap, &frame);
        assert_eq!(
            rgb(&pixmap, 64, 64),
            (0, 0, 255),
            "no query left when returning to hints"
        );
    }

    #[test]
    fn the_match_count_sits_right_in_a_box_that_keeps_its_width() {
        let mut painter = boxed([10, 10]);
        painter.resting = vec![Status::idle(true, false).offering_help(Some("?"))];
        let white = |p: PremultipliedColorU8| {
            (p.red(), p.green(), p.blue(), p.alpha()) == (255, 255, 255, 255)
        };
        let paint = |painter: &mut Painter, query: &str| {
            let mut pixmap = Pixmap::new(800, 200).unwrap();
            let frame = Frame {
                status: Status::text(None, false, Some(query), Some((1, 3))),
                ..Frame::default()
            };
            painter.paint(&mut pixmap, &frame);
            pixmap
        };
        let counted = paint(&mut painter, "save");
        painter.count = false;
        let bare = paint(&mut painter, "save");
        let boxed = bounds(&bare, |p| p.alpha() > 0x80);
        assert_eq!(bounds(&counted, |p| p.alpha() > 0x80), boxed, "same box");
        // Where the count drew: right of the middle, inside the box.
        let differs: Vec<i32> = (0..800)
            .filter(|&x| (0..200).any(|y| counted.pixel(x, y) != bare.pixel(x, y)))
            .filter_map(|x| i32::try_from(x).ok())
            .collect();
        let (from, to) = (differs[0], *differs.last().unwrap());
        assert!(
            from > i32::midpoint(boxed[0], boxed[2]) && to < boxed[2],
            "{from}..{to} in {boxed:?}"
        );

        painter.count = true;
        let long = paint(&mut painter, &"w".repeat(80));
        assert_eq!(
            bounds(&long, |p| p.alpha() > 0x80),
            boxed,
            "the box doesn't grow"
        );
        let typed = bounds(&long, white);
        assert!(
            typed[2] < from,
            "the text gives way before the count: {typed:?} {from}"
        );
    }

    #[test]
    fn a_miss_is_marked_where_the_count_goes_and_said_without_a_box() {
        let tags = Style::default();
        let input = Style {
            size: 30.0,
            ..boxed([10, 10]).input.style.clone()
        };
        let mut painter =
            Painter::new(&tags, &Marks::new(&tags), &input, &Info::default(), 1.0).unwrap();
        painter.resting = vec![Status::idle(true, false)];
        let typed = Status::text(None, false, Some("sxyz"), Some((0, 0)));
        let missed = Status {
            info: Some(Message::new(Notice::NoMatch, "No match")),
            ..typed.clone()
        };
        let paint = |painter: &mut Painter, status: Status| {
            let mut pixmap = Pixmap::new(800, 200).unwrap();
            let frame = Frame {
                status,
                ..Frame::default()
            };
            painter.paint(&mut pixmap, &frame);
            pixmap
        };
        let red = Info::color(Notice::NoMatch);
        let is_red = |p: PremultipliedColorU8| {
            (p.red(), p.green(), p.blue(), p.alpha()) == (red.r, red.g, red.b, 255)
        };
        let plain = paint(&mut painter, typed);
        let marked = paint(&mut painter, missed.clone());
        let boxed = bounds(&plain, |p| p.alpha() > 0x80);
        assert_eq!(
            bounds(&marked, |p| p.alpha() > 0x80),
            boxed,
            "no message box beside it"
        );
        let mark = bounds(&marked, is_red);
        assert!(
            mark[0] > i32::midpoint(boxed[0], boxed[2]) && mark[2] < boxed[2],
            "right-aligned in the box: {mark:?} {boxed:?}"
        );
        let (x, y) = (
            i32::midpoint(mark[0], mark[2]),
            i32::midpoint(mark[1], mark[3]),
        );
        let stem = marked
            .pixel(x.cast_unsigned(), (y - 4).cast_unsigned())
            .unwrap();
        assert_eq!(
            (stem.red(), stem.green(), stem.blue()),
            (60, 60, 60),
            "the exclamation mark shows the box"
        );

        let alone = paint(&mut painter, missed.visible(false, true));
        let said = bounds(&alone, is_red);
        assert!(said[2] - said[0] > mark[2] - mark[0], "said in words");
    }

    #[test]
    fn the_box_names_the_mode_and_hides_only_between_rounds() {
        let style = Style::default();
        let input = crate::style::Input::new(&style);
        let mut painter = Painter::new(
            &style,
            &Marks::new(&style),
            &input.style,
            &Info::default(),
            1.0,
        )
        .unwrap();
        let drawn = |painter: &mut Painter, frame: &Frame| {
            let mut pixmap = Pixmap::new(800, 600).unwrap();
            painter.paint(&mut pixmap, frame);
            pixmap.pixels().iter().any(|pixel| pixel.alpha() > 0)
        };
        for query in [None, Some(""), Some("x")] {
            for message in [false, true] {
                let frame = Frame {
                    status: Status {
                        info: message.then(|| Message::new(Notice::NoTargets, "no targets")),
                        ..Status::text(None, false, query, None)
                    },
                    ..Frame::default()
                };
                let rows = painter.rows(&frame, 800.0);
                assert_eq!(rows.len(), 1 + usize::from(message), "{query:?} {message}");
                assert!(drawn(&mut painter, &frame), "{query:?} {message}");
            }
        }
        let hints = Frame {
            status: Status::tags(String::new(), None, false),
            ..Frame::default()
        };
        assert_eq!(painter.rows(&hints, 800.0)[0].text, crate::status::HINTS);
        assert!(
            !drawn(&mut painter, &Frame::default()),
            "nothing between rounds"
        );
    }

    #[test]
    fn the_box_dot_is_the_modes_colour_and_its_border_stays_grey() {
        let style = Style::default();
        let marks = Marks::new(&style);
        let input = crate::style::Input::new(&style);
        let mut painter =
            Painter::new(&style, &marks, &input.style, &Info::default(), 1.0).unwrap();
        assert_eq!(painter.accent(Some(Mode::Text)), crate::style::FIND);
        assert_eq!(painter.accent(Some(Mode::Tags)), crate::style::HINT);
        assert_eq!(painter.accent(None), input.style.dimmed);
        let mut pixmap = Pixmap::new(800, 600).unwrap();
        let frame = Frame {
            status: Status::tags(String::new(), None, false),
            ..Frame::default()
        };
        painter.paint(&mut pixmap, &frame);
        let yellow = |p: PremultipliedColorU8| p.red() > 200 && p.green() > 150 && p.blue() < 60;
        let [left, top, right, bottom] = bounds(&pixmap, yellow);
        assert!(
            (right - left - 8).abs() <= 1 && (bottom - top - 8).abs() <= 1,
            "one dot, 8 px: {left} {top} {right} {bottom}"
        );
        let box_left = bounds(&pixmap, |p| p.alpha() > 0)[0];
        assert!(left > box_left, "the dot is inside the box");
    }

    #[test]
    fn a_box_sits_at_its_position_and_signed_offset_as_its_text_grows() {
        let style = Style::default();
        let mut pixmap = Pixmap::new(800, 600).unwrap();
        for position in [
            Position::TopLeft,
            Position::Top,
            Position::TopRight,
            Position::Left,
            Position::Center,
            Position::Right,
            Position::BottomLeft,
            Position::Bottom,
            Position::BottomRight,
        ] {
            let (across, down) = position.halves();
            let offset = Point::new(
                if across == 2 { -12 } else { 12 },
                if down == 2 { -16 } else { 16 },
            );
            let input = Style {
                radius: 0.0,
                shadow: Color::rgba(0, 0, 0, 0),
                background: Color::rgba(30, 30, 30, 255),
                position,
                offset: [offset.x, offset.y],
                ..style.clone()
            };
            let mut painter =
                Painter::new(&style, &Marks::new(&style), &input, &Info::default(), 1.0).unwrap();
            for text in ["a", "a longer query  1/2"] {
                let frame = Frame {
                    status: Status::plain(text),
                    ..Frame::default()
                };
                painter.paint(&mut pixmap, &frame);
                let ink: Vec<_> = pixmap
                    .pixels()
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| p.alpha() > 0)
                    .map(|(i, _)| (i % 800, i / 800))
                    .collect();
                let left = i32::try_from(ink.iter().map(|p| p.0).min().unwrap()).unwrap();
                let right = i32::try_from(ink.iter().map(|p| p.0).max().unwrap()).unwrap() + 1;
                let top = i32::try_from(ink.iter().map(|p| p.1).min().unwrap()).unwrap();
                let bottom = i32::try_from(ink.iter().map(|p| p.1).max().unwrap()).unwrap() + 1;
                let near = |got: i32, want: i32| {
                    assert!((got - want).abs() <= 1, "{position:?}: {got} != {want}");
                };
                // Anchored `MARGIN` in from the screen's edges.
                let inset = |half: i32, size: i32| MARGIN + (size - 2 * MARGIN) * half / 2;
                near(
                    match across {
                        0 => left,
                        1 => left.midpoint(right),
                        _ => right,
                    },
                    inset(across, 800) + offset.x,
                );
                near(
                    match down {
                        0 => top,
                        1 => top.midpoint(bottom),
                        _ => bottom,
                    },
                    inset(down, 600) + offset.y,
                );
            }
        }
    }

    /// The smallest box around the pixels `keep` picks, as left, top,
    /// right, bottom; right and bottom one past the last.
    fn bounds(pixmap: &Pixmap, keep: impl Fn(PremultipliedColorU8) -> bool) -> [i32; 4] {
        let width = pixmap.width() as usize;
        let mut out = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
        for (i, &p) in pixmap.pixels().iter().enumerate() {
            if keep(p) {
                let (x, y) = (
                    i32::try_from(i % width).unwrap(),
                    i32::try_from(i / width).unwrap(),
                );
                out = [
                    out[0].min(x),
                    out[1].min(y),
                    out[2].max(x + 1),
                    out[3].max(y + 1),
                ];
            }
        }
        out
    }

    #[test]
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::cast_sign_loss
    )]
    fn a_scaled_monitor_shows_the_same_picture_bigger() {
        let mut style = Style {
            text: Color::rgba(240, 20, 30, 255),
            background: Color::rgba(30, 30, 30, 255),
            shadow: Color::rgba(0, 0, 0, 0),
            radius: 0.0,
            border_width: 0.0,
            padding: [4.0, 6.0],
            ..Style::default()
        };
        style.arrow.color = Some(Color::rgba(255, 255, 255, 255));
        style.arrow.outline = Some(Color::rgba(255, 255, 255, 255));
        let mut marks = Marks::new(&style);
        marks.all.background = Color::rgba(0, 0, 255, 255);
        marks.all.border_width = 0.0;
        marks.all.radius = 0.0;
        marks.all.padding = [0.0, 0.0];
        let frame = Frame {
            tags: vec![Tag {
                at: Point::new(20, 20),
                position: Position::TopLeft,
                control: None,
                text: "AB".into(),
                typed: 0,
                target: None,
                object: None,
                kind: Kind::Plain,
            }],
            highlights: vec![Highlight {
                rect: BoxRect::new(20, 100, 40, 20),
                current: false,
            }],
            arrows: vec![ArrowTarget {
                from: Point::new(150, 20),
                at: Point::new(150, 100),
                tag: None,
            }],
            ..Frame::default()
        };
        let render = |scale: f32| {
            let mut painter =
                Painter::new(&style, &marks, &style, &Info::default(), scale).unwrap();
            let mut pixmap = Pixmap::new((200.0 * scale) as u32, (150.0 * scale) as u32).unwrap();
            painter.paint(&mut pixmap, &frame);
            pixmap
        };
        let (one, big) = (render(1.0), render(1.5));
        let rgba = |p: PremultipliedColorU8| (p.red(), p.green(), p.blue(), p.alpha());
        let colour = |rgb: (u8, u8, u8)| {
            move |p: PremultipliedColorU8| rgba(p) == (rgb.0, rgb.1, rgb.2, 255)
        };

        let mark = |m: &Pixmap| bounds(m, colour((0, 0, 255)));
        assert_eq!(mark(&one), [20, 100, 60, 120]);
        assert_eq!(mark(&big), [30, 150, 90, 180], "logical px times 1.5");

        let tag = |m: &Pixmap| bounds(m, colour((30, 30, 30)));
        for (small, large) in tag(&one).into_iter().zip(tag(&big)) {
            assert!(
                (small as f32 * 1.5 - large as f32).abs() <= 1.0,
                "{small} {large}"
            );
        }
        // The letters are rasterized at 1.5 times their size: as tall again
        // and a half, not stretched pixels.
        let letters = |m: &Pixmap| {
            let [left, top, right, bottom] = tag(m);
            let ink = bounds(m, |p| p.red() > 120 && p.green() < 60);
            assert!(ink[0] >= left && ink[2] <= right && ink[1] >= top && ink[3] <= bottom);
            (ink[3] - ink[1]) as f32
        };
        assert!((letters(&one) * 1.5 - letters(&big)).abs() <= 2.0);

        // The arrow stays at its anchor at either scale; no tail or target dot.
        for (image, scale) in [(&one, 1.0), (&big, 1.5)] {
            let at = |x: f32, y: f32| {
                image
                    .pixel((x * scale) as u32, (y * scale) as u32)
                    .unwrap()
                    .alpha()
            };
            assert!(at(150.0, 21.0) > 0);
            assert_eq!(at(150.0, 60.0), 0);
            assert_eq!(at(150.0, 100.0), 0);
        }
    }

    #[test]
    fn messages_wrap_to_two_lines_and_say_when_cut() {
        let wrap = |text, room| wrap(text, room, 2, |_| 10.0);
        assert_eq!(wrap("scanning", 100.0), ["scanning"]);
        assert_eq!(wrap("no tag starts with x", 100.0), ["no tag", "starts…"]);
        assert_eq!(
            wrap("abcdefghijklmno", 100.0),
            ["abcdefghij", "klmno"],
            "a word wider than a line breaks inside"
        );
        assert_eq!(
            wrap("aaaaaaaaaa bbbbbbbbbb cc", 100.0),
            ["aaaaaaaaaa", "bbbbbbbbb…"],
            "the cut mark fits in the line"
        );
    }

    /// A painter whose input box sits `offset` from the top-left corner,
    /// white on opaque grey.
    fn boxed(offset: [i32; 2]) -> Painter {
        let tags = Style::default();
        let input = Style {
            text: Color::rgba(255, 255, 255, 255),
            background: Color::rgba(60, 60, 60, 255),
            shadow: Color::rgba(0, 0, 0, 0),
            border_width: 0.0,
            position: Position::TopLeft,
            offset,
            ..tags.clone()
        };
        Painter::new(&tags, &Marks::new(&tags), &input, &Info::default(), 1.0).unwrap()
    }

    #[test]
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_possible_wrap
    )] // a small test pixmap
    fn a_slow_scan_spins_where_the_keys_go_and_fades_the_placeholder() {
        let mut painter = boxed([10, 10]);
        let idle = Status::idle(false, false).offering_help(Some("?"));
        painter.resting = vec![idle.clone()];
        let paint = |painter: &mut Painter, status: &Status| {
            let mut pixmap = Pixmap::new(800, 200).unwrap();
            let frame = Frame {
                status: status.clone(),
                ..Frame::default()
            };
            painter.paint(&mut pixmap, &frame);
            pixmap
        };
        // How much ink is on the box between `from` and `to`, of its
        // width: how far its pixels are from the box's grey.
        let ink = |pixmap: &Pixmap, (from, to): (f32, f32)| -> u32 {
            let [left, top, right, bottom] = bounds(pixmap, |p| p.alpha() > 0);
            let span = (right - left) as f32;
            let width = pixmap.width() as usize;
            pixmap
                .pixels()
                .iter()
                .enumerate()
                .filter(|&(i, _)| {
                    let (x, y) = ((i % width) as i32, (i / width) as i32);
                    (top..bottom).contains(&y)
                        && (left as f32 + span * from..left as f32 + span * to)
                            .contains(&(x as f32))
                })
                .map(|(_, p)| u32::from(p.red().abs_diff(60)))
                .sum()
        };
        let before = paint(&mut painter, &idle);
        let loading = Status {
            loading: true,
            ..idle.clone()
        };
        painter.spin = Some(Spin { lit: 0, shown: 1.0 });
        let spinning = paint(&mut painter, &loading);
        let ([left, _, right, bottom], [was_left, _, was_right, was_bottom]) = (
            bounds(&spinning, |p| p.alpha() > 0),
            bounds(&before, |p| p.alpha() > 0),
        );
        assert_eq!(
            (left, right),
            (was_left, was_right),
            "the box keeps its width"
        );
        assert!(
            bottom <= was_bottom,
            "and the spinner gets no box of its own"
        );
        let placeholder = (0.0, 0.5);
        assert!(
            ink(&spinning, placeholder) < ink(&before, placeholder),
            "the placeholder fades while keys wait"
        );
        painter.spin = Some(Spin { lit: 0, shown: 0.0 });
        let coming = paint(&mut painter, &loading);
        let slot = (0.85, 1.0);
        assert!(
            ink(&coming, slot) < ink(&spinning, slot),
            "the spinner fades in"
        );
        assert!(
            ink(&coming, slot) < ink(&before, slot),
            "and the keys are gone"
        );
    }

    #[test]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn translucent_input_fill_is_even_inside_the_border_while_the_outer_shadow_remains() {
        let input = Style {
            background: Color::rgba(0x11, 0x11, 0x11, 0x70),
            border_width: 1.0,
            radius: 12.0,
            shadow: Color::rgba(0, 0, 0, 0x40),
            ..crate::style::Input::new(&Style::default()).style
        };
        for scale in [1.0, 1.25, 2.0] {
            let style = &input;
            let mut pixmap = Pixmap::new(320, 240).unwrap();
            let rect = Rect::from_xywh(30.0, 30.0, 80.0, 40.0).unwrap();
            let mut text = TextPainter::new(style, scale).unwrap();
            text.draw(&mut pixmap, rect, &[], None);
            let x = (70.0 * scale).round() as u32;
            for y in [31.5, 33.0, 50.0, 67.0] {
                let y = (y * scale).round() as u32;
                assert_eq!(
                    pixmap.pixel(x, y).unwrap().alpha(),
                    style.background.a,
                    "shadow must not darken the translucent fill at scale {scale}, y={y}"
                );
            }
            let y = (72.0 * scale).round() as u32;
            assert!(
                pixmap.pixel(x, y).unwrap().alpha() > 0,
                "lower shadow is retained at scale {scale}"
            );
        }
    }

    #[test]
    fn shadow_offset_and_size_control_extent_and_can_remove_the_top_fringe() {
        let input = Style {
            shadow: Color::rgba(0, 0, 0, 0x40),
            shadow_offset: [0, 4],
            shadow_size: 3.0,
            radius: 8.0,
            ..crate::style::Input::new(&Style::default()).style
        };
        let rect = Rect::from_xywh(30.0, 30.0, 80.0, 40.0).unwrap();
        let render = |style: &Style| {
            let mut pixmap = Pixmap::new(160, 200).unwrap();
            paint_shadow(&mut pixmap, rect, style, Transform::identity());
            pixmap
        };
        let style = &input;
        let down = render(style);
        let mut original = style.clone();
        original.shadow_offset = [0, 2];
        let original = render(&original);
        assert!(
            original.pixel(70, 29).unwrap().alpha() > 0,
            "the old shadow has a one-pixel top fringe"
        );
        assert!(
            down.pixels()[..30 * 160].iter().all(|p| p.alpha() == 0),
            "no shadow above the input"
        );
        assert!(
            down.pixel(70, 72).unwrap().alpha() > 0,
            "the lower shadow remains"
        );
        let separated = Style {
            shadow_offset: [0, 70],
            ..style.clone()
        };
        let base = render(&separated);
        let shifted = render(&Style {
            shadow_offset: [7, 63],
            ..separated.clone()
        });
        let a = bounds(&base, |p| p.alpha() > 0);
        let b = bounds(&shifted, |p| p.alpha() > 0);
        assert_eq!(b, [a[0] + 7, a[1] - 7, a[2] + 7, a[3] - 7]);
        let larger = render(&Style {
            shadow_size: 8.0,
            ..separated.clone()
        });
        let b = bounds(&larger, |p| p.alpha() > 0);
        assert!(b[0] < a[0] && b[1] < a[1] && b[2] > a[2] && b[3] > a[3]);
        let hard = render(&Style {
            shadow_size: 0.0,
            ..separated
        });
        let b = bounds(&hard, |p| p.alpha() > 0);
        assert_eq!((b[2] - b[0], b[3] - b[1]), (80, 40));
    }

    #[test]
    fn messages_keep_their_own_size_beside_large_input_and_when_shown_alone() {
        let tags = Style::default();
        let input = Style {
            size: 30.0,
            padding: [12.0, 18.0],
            position: Position::TopLeft,
            offset: [10, 10],
            ..crate::style::Input::new(&tags).style
        };
        let info = Info {
            size: 12.0,
            ..Info::default()
        };
        let mut painter = Painter::new(&tags, &Marks::new(&tags), &input, &info, 1.0).unwrap();
        let mut pixmap = Pixmap::new(800, 200).unwrap();
        let status = Status {
            info: Some(Message::new(Notice::NoTargets, "MMMM")),
            ..Status::plain("MMMM")
        };
        painter.paint(
            &mut pixmap,
            &Frame {
                status: status.clone(),
                ..Frame::default()
            },
        );
        let ink = |color: Color| {
            bounds(&pixmap, |p| {
                p.alpha() == 255
                    && p.red() == color.r
                    && p.green() == color.g
                    && p.blue() == color.b
            })
        };
        let typed = ink(input.text);
        let message = ink(Info::color(Notice::NoTargets));
        assert!(message[1] > typed[3], "message follows the large query");
        assert!(
            message[3] - message[1] < typed[3] - typed[1],
            "message glyphs stay small"
        );
        painter.paint(
            &mut pixmap,
            &Frame {
                status: status.visible(false, true),
                ..Frame::default()
            },
        );
        // The box itself, not its soft shadow.
        let shown = bounds(&pixmap, |p| p.alpha() > 0x80);
        assert!(
            shown[3] - shown[1] < 40,
            "message-only box uses compact padding: {shown:?}"
        );
    }

    #[test]
    fn the_message_gets_its_own_box_centred_under_the_input_box() {
        let mut painter = boxed([200, 10]);
        let red = Info::color(Notice::NoTargets);
        let is = |c: Color| {
            move |p: PremultipliedColorU8| {
                (p.red(), p.green(), p.blue(), p.alpha()) == (c.r, c.g, c.b, 255)
            }
        };
        let mut pixmap = Pixmap::new(800, 200).unwrap();
        painter.paint(&mut pixmap, &Frame::default());
        assert!(pixmap.pixels().iter().all(|p| p.alpha() == 0), "no box");

        painter.paint(
            &mut pixmap,
            &Frame {
                status: Status::plain("abc"),
                ..Frame::default()
            },
        );
        let alone = bounds(&pixmap, |p| p.alpha() > 0x80);
        let frame = Frame {
            status: Status {
                info: Some(Message::new(
                    Notice::NoTargets,
                    "no targets on this monitor",
                )),
                ..Status::plain("abc")
            },
            ..Frame::default()
        };
        painter.paint(&mut pixmap, &frame);
        let message = bounds(&pixmap, is(red));
        assert!(message[1] > alone[3], "the message is under the box");
        let centre = i32::midpoint(alone[0], alone[2]);
        let middle = i32::midpoint(message[0], message[2]);
        assert!((centre - middle).abs() <= 3, "centred: {centre} {middle}");
        let both = bounds(&pixmap, |p| p.alpha() > 0x80);
        assert_eq!(both[1], alone[1], "the input box stays put");
        let shown = bounds(&pixmap, |p| p.alpha() > 0);
        assert!(shown[0] >= 10 && shown[1] >= 10, "where [input] puts it");

        // A long message on a narrow screen: two lines, inside the screen.
        let mut narrow = Pixmap::new(160, 200).unwrap();
        let long = Frame {
            status: Status::saying(
                Notice::NoTargets,
                "no text on this monitor matches what you typed, so the key was dropped",
            ),
            ..Frame::default()
        };
        painter.paint(&mut narrow, &long);
        let shown = bounds(&narrow, |p| p.alpha() > 0);
        assert!(shown[2] <= 160 - 2, "inside the screen: {shown:?}");
        let (_, two) = painter.messages.size_of(&painter.rows(&long, 160.0));
        assert_eq!(painter.rows(&long, 160.0).len(), 2);
        #[allow(clippy::cast_possible_truncation)]
        let height = two as i32;
        assert_eq!(shown[3] - shown[1], height);
    }

    #[test]
    fn the_input_box_leaves_the_current_match_uncovered() {
        let tags = Style::default();
        let input = crate::style::Input::new(&tags).style;
        let mut painter =
            Painter::new(&tags, &Marks::new(&tags), &input, &Info::default(), 1.0).unwrap();
        let box_at = |painter: &mut Painter, highlights: Vec<Highlight>| {
            let mut pixmap = Pixmap::new(800, 600).unwrap();
            let frame = Frame {
                highlights,
                status: Status::text(None, false, Some("save"), Some((1, 1))),
                ..Frame::default()
            };
            painter.paint(&mut pixmap, &frame);
            // The box's own dark fill, not the marks' mint or its letters.
            bounds(&pixmap, |p| p.alpha() > 0x80 && p.green() < 0x40)
        };
        let free = box_at(&mut painter, Vec::new());
        assert!(
            free[3] <= 600 - MARGIN + 1 && free[3] > 500,
            "at the bottom: {free:?}"
        );
        let under = |current| Highlight {
            rect: BoxRect::new(380, free[1] + 4, 40, 16),
            current,
        };
        assert_eq!(
            box_at(&mut painter, vec![under(false)]),
            free,
            "another match stays covered"
        );
        let moved = box_at(&mut painter, vec![under(true)]);
        assert!(moved[1] < 100, "the box went to the top: {moved:?}");
    }

    #[test]
    fn the_shake_moves_only_the_input_box_sideways() {
        let tags = Style::default();
        let input = crate::style::Input::new(&tags).style;
        let mut painter =
            Painter::new(&tags, &Marks::new(&tags), &input, &Info::default(), 1.0).unwrap();
        let box_at = |painter: &mut Painter| {
            let mut pixmap = Pixmap::new(800, 600).unwrap();
            let frame = Frame {
                status: Status::idle(true, false),
                ..Frame::default()
            };
            painter.paint(&mut pixmap, &frame);
            bounds(&pixmap, |p| p.alpha() > 0x80 && p.green() < 0x40)
        };
        let still = box_at(&mut painter);
        painter.shake = -7.0;
        let shaken = box_at(&mut painter);
        assert_eq!(
            shaken,
            [still[0] - 7, still[1], still[2] - 7, still[3]],
            "{still:?} -> {shaken:?}"
        );
    }

    #[test]
    fn the_box_coming_in_is_drawn_whole_shadow_and_all() {
        let tags = Style::default();
        let input = crate::style::Input::new(&tags).style;
        let mut painter =
            Painter::new(&tags, &Marks::new(&tags), &input, &Info::default(), 2.0).unwrap();
        let frame = Frame {
            status: Status::idle(true, false),
            ..Frame::default()
        };
        let mut rest = Pixmap::new(800, 600).unwrap();
        painter.paint(&mut rest, &frame);
        // Its own layer, cut to the box, at full size: as drawn at rest.
        painter.entrance = Entrance {
            scale: 1.0,
            opacity: 0.999,
        };
        let mut layered = Pixmap::new(800, 600).unwrap();
        painter.paint(&mut layered, &frame);
        let near = |a: u8, b: u8| a.abs_diff(b) <= 1;
        assert!(
            rest.pixels()
                .iter()
                .zip(layered.pixels())
                .all(|(a, b)| near(a.alpha(), b.alpha())
                    && near(a.red(), b.red())
                    && near(a.green(), b.green())
                    && near(a.blue(), b.blue())),
            "the box or its shadow was cut"
        );
        // Coming in, it's smaller about its centre, and fainter.
        painter.entrance = Entrance {
            scale: 0.9,
            opacity: 0.5,
        };
        let mut coming = Pixmap::new(800, 600).unwrap();
        painter.paint(&mut coming, &frame);
        let [l, t, r, b] = bounds(&rest, |p| p.alpha() > 0x40);
        let [cl, ct, cr, cb] = bounds(&coming, |p| p.alpha() > 0x20);
        assert!(
            cl > l && cr < r && ct > t && cb < b,
            "{:?} in {:?}",
            [cl, ct, cr, cb],
            [l, t, r, b]
        );
        assert!((cl - l).abs_diff(r - cr) <= 2, "grown about its centre");
    }

    #[test]
    fn the_legend_opens_beside_the_input_box_without_moving_it() {
        let tags = Style::default();
        let input = crate::style::Input::new(&tags).style;
        let help = Message::new(Notice::Help, "Left click\thint\nClose\tEsc");
        for (position, above) in [(Position::Bottom, true), (Position::Top, false)] {
            let input = Style {
                position,
                ..input.clone()
            };
            let mut painter =
                Painter::new(&tags, &Marks::new(&tags), &input, &Info::default(), 1.0).unwrap();
            let idle = Status::idle(false, false).offering_help(Some("/"));
            let paint = |painter: &mut Painter, status: Status| {
                let mut pixmap = Pixmap::new(800, 600).unwrap();
                let frame = Frame {
                    status,
                    ..Frame::default()
                };
                let rows = painter.rows(&frame, 800.0);
                painter.paint(&mut pixmap, &frame);
                (pixmap, rows)
            };
            let fill = |p: PremultipliedColorU8| p.alpha() > 0x80 && p.green() < 0x40;
            let (alone, _) = paint(&mut painter, idle.clone());
            let alone = bounds(&alone, fill);
            let (both, rows) = paint(
                &mut painter,
                Status {
                    info: Some(help.clone()),
                    ..idle.clone()
                },
            );
            let both = bounds(&both, fill);
            assert_eq!(rows[0].text, crate::status::HINTS);
            if above {
                assert_eq!(both[3], alone[3], "{position:?}: same bottom edge");
                assert!(
                    both[1] < alone[1] - 20,
                    "{position:?}: the legend is over it"
                );
            } else {
                assert_eq!(both[1], alone[1], "{position:?}: same top edge");
                assert!(
                    both[3] > alone[3] + 20,
                    "{position:?}: the legend is under it"
                );
            }
        }
    }

    #[test]
    fn fading_scales_every_premultiplied_channel() {
        let mut pixmap = Pixmap::new(2, 1).unwrap();
        pixmap.fill(tiny_skia::Color::from_rgba8(200, 100, 0, 255));
        fade(&mut pixmap, 0x80);
        let p = pixmap.pixel(0, 0).unwrap();
        assert_eq!((p.red(), p.green(), p.blue(), p.alpha()), (100, 50, 0, 128));
    }

    #[test]
    fn a_peek_fades_the_input_box_first_and_the_tags_after() {
        let tags = Style::default();
        let input = crate::style::Input::new(&tags).style;
        let mut painter =
            Painter::new(&tags, &Marks::new(&tags), &input, &Info::default(), 1.0).unwrap();
        let frame = Frame {
            tags: vec![plain_tag(100, 100, "A")],
            status: Status::text(None, false, Some("save"), None),
            ..Frame::default()
        };
        // The most opaque pixel in the top half (the tag) and the bottom
        // half (the input box).
        let mut opacity = |faded: Faded| {
            painter.opacity = faded.opacity();
            let mut pixmap = Pixmap::new(800, 600).unwrap();
            painter.paint(&mut pixmap, &frame);
            let most = |rows: std::ops::Range<u32>| {
                rows.flat_map(|y| (0..800).map(move |x| (x, y)))
                    .filter_map(|(x, y)| pixmap.pixel(x, y))
                    .map(PremultipliedColorU8::alpha)
                    .max()
                    .unwrap_or(0)
            };
            (most(0..300), most(300..600))
        };
        let (tag, input) = opacity(Faded::Nothing);
        assert!(tag > 0xc0 && input > 0xc0, "both drawn: {tag} {input}");
        let (tag_now, input_now) = opacity(Faded::Input);
        assert_eq!(tag_now, tag, "the tags stay");
        assert!(input_now <= PEEK, "the box fades: {input_now}");
        let (tag_now, input_now) = opacity(Faded::All);
        assert!(
            tag_now <= PEEK && input_now <= PEEK,
            "{tag_now} {input_now}"
        );
    }

    #[test]
    fn the_key_list_lines_up_its_columns_across_lines() {
        let mut painter = boxed([10, 10]);
        let legend = "a\tlong x\nlonger a\tx";
        let frame = Frame {
            status: Status::saying(Notice::Help, legend),
            ..Frame::default()
        };
        assert_eq!(
            painter.rows(&frame, 400.0).len(),
            2,
            "shown whole, unwrapped"
        );
        let mut pixmap = Pixmap::new(400, 200).unwrap();
        painter.paint(&mut pixmap, &frame);
        let pad = painter.messages.style.padding[0];
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss
        )]
        let split = ((MARGIN + 10) as f32 + pad + painter.messages.line_height).round() as u32;
        // The bounds of what `keep` finds between `rows`.
        let edges = |rows: std::ops::Range<u32>, keep: &dyn Fn(PremultipliedColorU8) -> bool| {
            let mut band = Pixmap::new(400, rows.end - rows.start).unwrap();
            band.draw_pixmap(
                0,
                -i32::try_from(rows.start).unwrap(),
                pixmap.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
            bounds(&band, keep)
        };
        // Letters, the keys' dimmed ones too, inside the opaque grey box:
        // each line ends in the same letter, at the same right edge, as a
        // menu's shortcuts do, though one key is far longer.
        let letters = |p: PremultipliedColorU8| p.alpha() == 255 && p.blue().abs_diff(60) > 4;
        assert_eq!(edges(0..split, &letters)[2], edges(split..200, &letters)[2]);
        // The actions, bright, start at the same left edge.
        let actions = |p: PremultipliedColorU8| p.alpha() == 255 && p.red() > 0xd0;
        assert_eq!(
            edges(0..split, &actions)[0],
            edges(split..200, &actions)[0],
            "left-aligned, as menu items are"
        );
    }

    #[test]
    fn the_legend_puts_an_icon_before_every_action() {
        let config =
            crate::config::Config::parse("", &crate::keys::Layout::named("us", "")).unwrap();
        let tags = Style::default();
        let input = crate::style::Input::new(&tags).style;
        let mut painter =
            Painter::new(&tags, &Marks::new(&tags), &input, &Info::default(), 2.0).unwrap();
        for legend in [config.verbs.legend(true), config.verbs.text_legend()] {
            let words = Message::new(Notice::Help, legend.text.clone());
            let frame = |info: Message| Frame {
                status: Status {
                    info: Some(info),
                    ..Status::default()
                },
                ..Frame::default()
            };
            let rows = painter.rows(&frame(legend.clone()), 800.0);
            for row in &rows {
                assert_eq!(
                    row.icon.is_some(),
                    row.text.contains('\t'),
                    "{:?}",
                    row.text
                );
            }
            // The icons take a column of their own: a line-high square
            // and a gap, the words unmoved past it.
            let plain = painter.rows(&frame(words), 800.0);
            let (with, without) = (
                painter.messages.size_of(&rows),
                painter.messages.size_of(&plain),
            );
            let room = painter.messages.line_height + ICON_GAP;
            assert!(
                (with.0 - without.0 - room).abs() <= 1.0,
                "{with:?} {without:?}"
            );
            if let Ok(path) = std::env::var("WAYHINT_LEGEND_PREVIEW") {
                let mut pixmap = Pixmap::new(800, 1000).unwrap();
                painter.paint(&mut pixmap, &frame(legend.clone()));
                let mut preview = Pixmap::new(800, 1000).unwrap();
                preview.fill(tiny_skia::Color::from_rgba8(90, 110, 140, 255));
                preview.draw_pixmap(
                    0,
                    0,
                    pixmap.as_ref(),
                    &PixmapPaint::default(),
                    Transform::identity(),
                    None,
                );
                let find = if legend.text.contains("Next match") {
                    "find"
                } else {
                    "hints"
                };
                preview.save_png(format!("{path}-{find}.png")).unwrap();
            }
        }
    }

    #[test]
    fn the_armed_token_leads_with_its_actions_icon() {
        let mut painter = boxed([10, 10]);
        let paint = |painter: &mut Painter, verb: &'static str| {
            let mut pixmap = Pixmap::new(800, 200).unwrap();
            let frame = Frame {
                status: Status::tags("AB".into(), Some(verb), false),
                ..Frame::default()
            };
            painter.paint(&mut pixmap, &frame);
            pixmap
        };
        // "Right" reads the same in the token, but names no action.
        let with = bounds(&paint(&mut painter, "right"), |p| p.alpha() > 0x80);
        let without = bounds(&paint(&mut painter, "Right"), |p| p.alpha() > 0x80);
        let room = painter.input.line_height + ICON_GAP;
        #[allow(clippy::cast_precision_loss)]
        let grew = (with[2] - with[0] - (without[2] - without[0])) as f32;
        assert!((grew - room).abs() <= 1.0, "{grew} vs {room}");

        if let Ok(path) = std::env::var("WAYHINT_TOKEN_PREVIEW") {
            let tags = Style::default();
            let input = crate::style::Input::new(&tags).style;
            let mut painter =
                Painter::new(&tags, &Marks::new(&tags), &input, &Info::default(), 2.0).unwrap();
            let mut preview = Pixmap::new(900, 500).unwrap();
            preview.fill(tiny_skia::Color::from_rgba8(90, 110, 140, 255));
            let statuses = [
                Status::tags("AB".into(), Some("right"), false),
                Status::tags(String::new(), Some("double"), false),
                Status::text(Some("scroll_down"), false, Some("save"), Some((1, 3))),
                Status::tags(String::new(), None, true),
            ];
            for (i, status) in statuses.into_iter().enumerate() {
                let mut pixmap = Pixmap::new(900, 500).unwrap();
                let frame = Frame {
                    status,
                    ..Frame::default()
                };
                painter.paint(&mut pixmap, &frame);
                #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
                let y = i as i32 * 110 - 300;
                preview.draw_pixmap(
                    0,
                    y,
                    pixmap.as_ref(),
                    &PixmapPaint::default(),
                    Transform::identity(),
                    None,
                );
            }
            preview.save_png(path).unwrap();
        }
    }

    #[test]
    fn tags_put_their_position_on_their_point() {
        let at = |position| {
            let r = place(Point::new(100, 50), position, (20.0, 10.0), (800.0, 600.0)).unwrap();
            (r.x(), r.y())
        };
        assert_eq!(at(Position::Center), (90.0, 45.0));
        assert_eq!(at(Position::TopLeft), (100.0, 50.0));
        assert_eq!(at(Position::Bottom), (90.0, 40.0));
        assert_eq!(at(Position::BottomRight), (80.0, 40.0));
    }

    #[test]
    fn tags_are_nudged_inside_the_edges() {
        let place = |at| place(at, Position::Center, (20.0, 10.0), (800.0, 600.0)).unwrap();
        let top_left = place(Point::new(0, 0));
        assert_eq!((top_left.x(), top_left.y()), (EDGE, EDGE));
        let bottom_right = place(Point::new(800, 600));
        assert_eq!(
            (bottom_right.right(), bottom_right.bottom()),
            (800.0 - EDGE, 600.0 - EDGE)
        );
    }

    #[test]
    fn connection_follows_the_closest_edge_and_rounded_corner() {
        let rect = Rect::from_xywh(20.0, 30.0, 40.0, 20.0).unwrap();
        for (point, edge) in [
            ((5.0, 38.0), (20.0, 38.0)),
            ((75.0, 42.0), (60.0, 42.0)),
            ((35.0, 5.0), (35.0, 30.0)),
            ((45.0, 75.0), (45.0, 50.0)),
        ] {
            assert_eq!(nearest_edge(rect, 4.0, point), Some(edge));
        }
        let corner = nearest_edge(rect, 4.0, (12.0, 22.0)).unwrap();
        let expected = 4.0 / 2.0_f32.sqrt();
        assert!((corner.0 - (24.0 - expected)).abs() < 0.001);
        assert!((corner.1 - (34.0 - expected)).abs() < 0.001);
        assert_eq!(nearest_edge(rect, 4.0, (35.0, 40.0)), None);
        assert_eq!(nearest_edge(rect, 0.0, (20.0, 30.0)), None);
        assert_eq!(nearest_edge(rect, 0.0, (5.0, 5.0)), Some((20.0, 30.0)));
        assert_eq!(nearest_edge(rect, 100.0, (40.0, 5.0)), Some((40.0, 30.0)));
    }

    #[test]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn default_arrow_is_filled_and_connected_to_its_hint() {
        let style = Style {
            text: Color::rgba(0, 0, 0, 0),
            ..Style::default()
        };
        let mut painter =
            Painter::new(&style, &Marks::new(&style), &style, &Info::default(), 2.0).unwrap();
        let mut frame = Frame::default();
        let mut samples = Vec::new();
        for (i, (x, y)) in [(60, 50), (180, 50), (60, 120), (180, 120)]
            .into_iter()
            .enumerate()
        {
            let mut tag = plain_tag(x, y, "CH");
            let rect = whole_px(
                place(
                    tag.at,
                    tag.position,
                    painter.tags.size(&tag.text),
                    (320.0, 200.0),
                )
                .unwrap(),
            );
            let middle = rect.center();
            let (control, sample) = match i {
                0 => (
                    BoxRect::new(rect.x - 32, middle.y - 10, 20, 20),
                    Point::new(rect.x - 1, middle.y),
                ),
                1 => (
                    BoxRect::new(middle.x - 10, rect.y - 32, 20, 20),
                    Point::new(middle.x, rect.y - 1),
                ),
                2 => (
                    BoxRect::new(rect.right() + 12, middle.y - 10, 20, 20),
                    Point::new(rect.right(), middle.y),
                ),
                _ => (
                    BoxRect::new(middle.x - 10, rect.bottom() + 12, 20, 20),
                    Point::new(middle.x, rect.bottom()),
                ),
            };
            tag.control = Some(control);
            frame.tags.push(tag);
            let mouth = match i {
                0 => Point::new(rect.x, middle.y),
                1 => Point::new(middle.x, rect.y),
                2 => Point::new(rect.right() - 1, middle.y),
                _ => Point::new(middle.x, rect.bottom() - 1),
            };
            samples.push((sample, mouth));
        }
        let mut map = Pixmap::new(640, 400).unwrap();
        painter.paint(&mut map, &frame);
        if let Ok(path) = std::env::var("WAYHINT_ARROW_PREVIEW") {
            let mut preview = Pixmap::new(640, 400).unwrap();
            preview.fill(tiny_skia::Color::from_rgba8(245, 245, 245, 255));
            preview.draw_pixmap(
                0,
                0,
                map.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
            preview.save_png(path).unwrap();
        }
        for (sample, mouth) in samples {
            let p = map
                .pixel((sample.x * 2) as u32, (sample.y * 2) as u32)
                .unwrap();
            assert!(
                p.alpha() > 240 && p.red() > 170 && p.green() > 170,
                "filled yellow pointer next to hint at {sample:?}: {p:?}"
            );
            let p = map
                .pixel((mouth.x * 2) as u32, (mouth.y * 2) as u32)
                .unwrap();
            assert!(
                p.alpha() == 255 && p.red() > 230 && p.green() > 200,
                "no border across pointer mouth at {mouth:?}: {p:?}"
            );
        }
    }

    #[test]
    fn hint_borders_cover_exposed_fill_at_oblique_angles() {
        let style = Style {
            size: 11.0,
            padding: [1.0, 3.0],
            background: Color::rgba(255, 255, 255, 255),
            border: Color::rgba(0, 0, 0, 255),
            shadow: Color::rgba(0, 0, 0, 0),
            ..Style::default()
        };
        for scale in [1.0, 1.25, 2.0] {
            let mut painter = TextPainter::new(&style, scale).unwrap();
            let mut map = Pixmap::new(160, 160).unwrap();
            for step in 0..72_u16 {
                let angle = f32::from(step) * std::f32::consts::TAU / 72.0;
                let target = (40.0 + angle.cos() * 30.0, 40.0 + angle.sin() * 30.0);
                map.fill(tiny_skia::Color::TRANSPARENT);
                painter.paint_tag(
                    &mut map,
                    &plain_tag(35, 35, "T"),
                    (80.0, 80.0),
                    Some(target),
                );
                for y in 1..map.height() - 1 {
                    for x in 1..map.width() - 1 {
                        let p = map.pixel(x, y).unwrap();
                        if p.alpha() == 255 && p.red() == 255 {
                            for (nx, ny) in [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)] {
                                assert!(
                                    map.pixel(nx, ny).unwrap().alpha() > 0,
                                    "exposed light fill at ({x},{y}), {scale}x, angle step {step}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    #[ignore = "requires an output path for a native-size angle gallery"]
    #[allow(clippy::cast_precision_loss, clippy::cast_sign_loss)]
    fn render_hint_angle_capture() {
        let config = std::env::var("WAYHINT_STYLE_FILE")
            .ok()
            .map_or_else(String::new, |p| std::fs::read_to_string(p).unwrap());
        let config =
            crate::config::Config::parse(&config, &crate::keys::Layout::named("us", "")).unwrap();
        let mut painter = TextPainter::new(&config.style, 1.0).unwrap();
        let mut map = Pixmap::new(480, 240).unwrap();
        map.fill(tiny_skia::Color::from_rgba8(30, 30, 46, 255));
        for step in 0..72 {
            let at = Point::new(12 + 40 * (step % 12), 12 + 40 * (step / 12));
            let angle = step as f32 * std::f32::consts::TAU / 72.0;
            let target = (
                at.x as f32 + 7.0 + angle.cos() * 30.0,
                at.y as f32 + 9.0 + angle.sin() * 30.0,
            );
            let label = ["T", "I", "N", "C", "S", "U"][(step / 12) as usize];
            painter.paint_tag(
                &mut map,
                &plain_tag(at.x, at.y, label),
                (480.0, 240.0),
                Some(target),
            );
        }
        map.save_png(std::env::var("WAYHINT_ANGLE_OUTPUT").unwrap())
            .unwrap();
    }

    #[test]
    fn hint_edges_and_arrows_have_antialiased_coverage() {
        let style = Style {
            shadow: Color::rgba(0, 0, 0, 0),
            ..Style::default()
        };
        for scale in [1.0, 1.25, 2.0] {
            let mut painter = TextPainter::new(&style, scale).unwrap();
            let mut map = Pixmap::new(200, 160).unwrap();
            for toward in [
                None,
                Some((0.5, 25.5)),
                Some((30.5, 0.5)),
                Some((90.5, 25.5)),
                Some((30.5, 70.5)),
            ] {
                map.fill(tiny_skia::Color::TRANSPARENT);
                painter.paint_tag(&mut map, &plain_tag(20, 20, "   "), (100.0, 80.0), toward);
                assert!(map.pixels().iter().any(|p| p.alpha() == 255));
                assert!(
                    map.pixels().iter().any(|p| matches!(p.alpha(), 1..=254)),
                    "smooth corner and arrow edges at {scale}x toward {toward:?}"
                );
            }
            let parts = Painter::arrow((20.5, 20.5), (70.5, 35.5), &style);
            map.fill(tiny_skia::Color::TRANSPARENT);
            paint_layer(&mut map, &parts, scale);
            assert!(map.pixels().iter().any(|p| p.alpha() == 255));
            assert!(
                map.pixels().iter().any(|p| matches!(p.alpha(), 1..=254)),
                "standalone arrows also have smooth edges at {scale}x"
            );
        }
    }

    #[test]
    fn antialiased_hint_coverage_preserves_configured_transparency() {
        let mut style = Style {
            background: Color::rgba(255, 255, 194, 128),
            border: Color::rgba(0, 0, 0, 128),
            shadow: Color::rgba(0, 0, 0, 0),
            ..Style::default()
        };
        for width in [0.0, 1.0] {
            style.border_width = width;
            style.arrow.outline_width = width;
            for scale in [1.0, 1.25, 2.0] {
                for color in [None, Some(Color::rgba(255, 0, 0, 128))] {
                    style.arrow.color = color;
                    let mut painter = TextPainter::new(&style, scale).unwrap();
                    let mut map = Pixmap::new(200, 160).unwrap();
                    painter.paint_tag(
                        &mut map,
                        &plain_tag(20, 20, "   "),
                        (100.0, 80.0),
                        Some((0.5, 25.5)),
                    );
                    assert!(map.pixels().iter().any(|p| p.alpha() == 128));
                    assert!(
                        map.pixels().iter().all(|p| p.alpha() <= 128),
                        "smoothing keeps fill and border alpha at {scale}x, width {width}, colour {color:?}"
                    );
                    assert!(map.pixels().iter().any(|p| matches!(p.alpha(), 1..=127)));
                }
            }
        }
    }

    #[test]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn tiny_arrows_follow_all_four_tag_edges_without_a_tail_or_dot() {
        let style = Style {
            padding: [8.0, 20.0],
            radius: 6.0,
            ..Style::default()
        };
        let mut painter =
            Painter::new(&style, &Marks::new(&style), &style, &Info::default(), 1.0).unwrap();
        let mut pixmap = Pixmap::new(240, 200).unwrap();
        let mut frame = Frame {
            tags: vec![Tag {
                at: Point::new(100, 80),
                position: Position::TopLeft,
                control: None,
                text: "AA".into(),
                typed: 0,
                target: None,
                object: None,
                kind: Kind::Plain,
            }],
            arrows: vec![ArrowTarget {
                from: Point::new(100, 80),
                at: Point::default(),
                tag: Some(0),
            }],
            ..Frame::default()
        };
        let rect = whole_px(
            place(
                frame.tags[0].at,
                Position::TopLeft,
                painter.tags.size("AA"),
                (240.0, 200.0),
            )
            .unwrap(),
        );
        let middle = rect.center();
        for (target, near, gap) in [
            (
                Point::new(60, middle.y),
                Point::new(rect.x - 1, middle.y),
                Point::new(80, middle.y),
            ),
            (
                Point::new(middle.x, 40),
                Point::new(middle.x, rect.y - 1),
                Point::new(middle.x, 60),
            ),
            (
                Point::new(220, middle.y),
                Point::new(rect.right() + 1, middle.y),
                Point::new(210, middle.y),
            ),
            (
                Point::new(middle.x, 180),
                Point::new(middle.x, rect.bottom() + 1),
                Point::new(middle.x, 160),
            ),
        ] {
            frame.arrows[0].at = target;
            painter.paint(&mut pixmap, &frame);
            assert!(
                pixmap.pixel(near.x as u32, near.y as u32).unwrap().alpha() > 0,
                "arrow toward {target:?}"
            );
            for at in [gap, target] {
                assert_eq!(
                    pixmap.pixel(at.x as u32, at.y as u32).unwrap().alpha(),
                    0,
                    "no tail or dot at {at:?}"
                );
            }
        }
        // Clamping uses the drawn box, rather than its offscreen anchor.
        frame.tags[0].at = Point::new(-100, 80);
        frame.arrows[0].at = Point::new(25, 180);
        painter.paint(&mut pixmap, &frame);
        assert!(
            pixmap
                .pixel(25, (rect.bottom() + 1) as u32)
                .unwrap()
                .alpha()
                > 0
        );
    }

    #[test]
    fn a_translucent_arrow_shows_the_window_through_its_fill() {
        let mut style = Style::default();
        style.arrow.color = Some(Color::rgba(255, 0, 0, 128));
        style.arrow.outline = Some(Color::rgba(0, 0, 255, 255));
        let mut painter =
            Painter::new(&style, &Marks::new(&style), &style, &Info::default(), 1.0).unwrap();
        let mut pixmap = Pixmap::new(200, 200).unwrap();
        let frame = Frame {
            arrows: vec![ArrowTarget {
                from: Point::new(100, 20),
                at: Point::new(100, 160),
                tag: None,
            }],
            ..Frame::default()
        };
        painter.paint(&mut pixmap, &frame);
        let p = pixmap.pixel(100, 21).unwrap();
        assert_eq!((p.red(), p.green(), p.blue(), p.alpha()), (128, 0, 0, 128));
        assert_eq!(pixmap.pixel(100, 90).unwrap().alpha(), 0);
        assert_eq!(pixmap.pixel(100, 160).unwrap().alpha(), 0);
    }

    #[test]
    fn argb_swaps_red_and_blue() {
        let mut pixmap = Pixmap::new(1, 1).unwrap();
        pixmap.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
        let mut out = [0u8; 4];
        to_argb8888(&pixmap, &mut out);
        assert_eq!(out, [0, 0, 255, 255], "B, G, R, A");
    }

    #[test]
    fn coverage_becomes_premultiplied_colour() {
        let half = tint(&[128], 1, 1, Color::rgba(255, 255, 255, 255)).unwrap();
        let p = half.pixels()[0];
        assert_eq!((p.red(), p.alpha()), (128, 128));
    }

    #[test]
    fn rounded_rect_never_exceeds_half_the_box() {
        let rect = Rect::from_xywh(0.0, 0.0, 10.0, 4.0).unwrap();
        let path = rounded_rect(rect, 50.0).unwrap();
        let bounds = path.bounds();
        assert!(bounds.width() <= 10.0 && bounds.height() <= 4.0);
    }
}

#[cfg(test)]
mod collision_tests {
    use super::*;

    const AREA: BoxRect = BoxRect::new(0, 0, 400, 300);
    const BUTTON: BoxRect = BoxRect::new(100, 100, 60, 20);

    /// A painter over `AREA`, with fixed label dimensions for the collision fixtures.
    fn among(controls: &[BoxRect]) -> Painter {
        let style = Style {
            size: 13.0,
            padding: [1.0, 4.0],
            ..Style::default()
        };
        let mut painter =
            Painter::new(&style, &Marks::new(&style), &style, &Info::default(), 1.0).unwrap();
        painter.set_space(AREA, &[], vec![(AREA, AREA)], controls.to_vec());
        painter
    }

    /// Where `painter` puts an `Auto` tag reading `text` on `control`, and
    /// whether placement added an arrow target.
    fn auto(painter: &mut Painter, control: BoxRect, text: &str) -> (BoxRect, bool) {
        let tag = auto_tag(control, text);
        let frame = Frame {
            tags: vec![tag],
            ..Frame::default()
        };
        let arranged = painter.arrange(&frame, (400.0, 300.0));
        let placed = &arranged.tags[0];
        let wh = painter.tags.size(text);
        let rect = whole_px(place(placed.at, placed.position, wh, (400.0, 300.0)).unwrap());
        (rect, !arranged.arrows.is_empty())
    }

    fn auto_tag(control: BoxRect, text: &str) -> Tag {
        Tag {
            at: Position::Auto.on(control),
            position: Position::Auto,
            control: Some(control),
            text: text.into(),
            typed: 0,
            target: Some(control.center()),
            object: None,
            kind: Kind::Plain,
        }
    }

    #[test]
    fn window_label_yields_to_controls_and_ordinary_tags_without_an_arrow() {
        let area = BoxRect::new(0, 0, 400, 300);
        let close = BoxRect::new(350, 5, 40, 25);
        let regular = auto_tag(close, "A");
        let window = Tag {
            at: Point::new(390, 10),
            position: Position::TopRight,
            control: Some(area),
            target: Some(Point::new(200, 150)),
            kind: Kind::Window,
            text: "W".into(),
            ..regular.clone()
        };
        let mut painter = among(&[close]);
        let frame = Frame {
            tags: vec![window, regular.clone()],
            ..Frame::default()
        };
        let placed = painter.arrange(&frame, (400.0, 300.0));
        let rect = |tag: &Tag| {
            whole_px(
                place(
                    tag.at,
                    tag.position,
                    painter.tags.size(&tag.text),
                    (400.0, 300.0),
                )
                .unwrap(),
            )
        };
        let (window_box, control_box) = (rect(&placed.tags[0]), rect(&placed.tags[1]));
        assert!(!placement::touches(window_box, control_box));
        assert!(!placement::touches(window_box, close));
        assert_eq!(window_box.intersect(area.inset(2)), Some(window_box));
        assert!(placed.arrows.iter().all(|a| a.tag != Some(0)));
        let only = painter.arrange(
            &Frame {
                tags: vec![regular],
                ..Frame::default()
            },
            (400.0, 300.0),
        );
        assert_eq!(placed.tags[1].at, only.tags[0].at);
    }

    /// The box `side` gives a tag reading `text` on `control`.
    fn on(side: Side, control: BoxRect, text: &str) -> BoxRect {
        let (at, position) = side.anchor(control);
        let wh = among(&[]).tags.size(text);
        whole_px(place(at, position, wh, (400.0, 300.0)).unwrap())
    }

    #[test]
    fn first_characters_draw_solid_lines_and_dots_and_see_through_boxes() {
        let style = Style::default();
        let letter = BoxRect::new(20, 20, 10, 16);
        let (solid, soft) = (Some(0xff), Some(0x4d));
        for (mark, middle, lower, dot) in [
            (StartMark::Off, None, None, None),
            (StartMark::Underline, None, solid, None),
            (StartMark::Box, soft, soft, None),
            (StartMark::Dot, None, None, solid),
        ] {
            let mut marks = Marks::new(&style);
            marks.starts.mark = mark;
            marks.starts.thickness = 6.0;
            marks.starts.diameter = 6.0;
            marks.starts.look.border_width = 0.0;
            let mut painter = Painter::new(&style, &marks, &style, &Info::default(), 1.0).unwrap();
            let mut pixmap = Pixmap::new(60, 60).unwrap();
            let frame = Frame {
                starts: vec![letter],
                ..Frame::default()
            };
            painter.paint(&mut pixmap, &frame);
            let at = |x, y| Some(pixmap.pixel(x, y).unwrap().alpha()).filter(|&a| a > 0);
            assert_eq!(at(25, 26), middle, "{mark:?}: the letter's middle");
            assert_eq!(at(25, 33), lower, "{mark:?}: its lower part");
            // The dot's top sits 1 px above the box's bottom edge (36).
            assert_eq!(at(25, 38), dot, "{mark:?}: the dot's centre");
            assert_eq!(at(21, 38), None, "{mark:?}: outside the dot diameter");
        }
    }

    #[test]
    fn auto_centers_along_the_control_edge_even_when_the_click_is_elsewhere() {
        let mut painter = among(&[BUTTON]);
        let mut tag = auto_tag(BUTTON, "EA");
        tag.target = Some(Point::new(155, 115));
        let frame = Frame {
            tags: vec![tag],
            ..Frame::default()
        };
        let arranged = painter.arrange(&frame, (400.0, 300.0));
        let rect = whole_px(
            place(
                arranged.tags[0].at,
                Position::TopLeft,
                painter.tags.size("EA"),
                (400.0, 300.0),
            )
            .unwrap(),
        );
        assert_eq!(rect.right(), BUTTON.x - BESIDE);
        assert_eq!(rect.center().y, BUTTON.center().y);
        assert_eq!(arranged.tags[0].target, Some(Point::new(155, 115)));
    }

    #[test]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn auto_hints_and_arrows_move_four_pixels_into_all_four_target_edges() {
        for (vertical, near) in [(true, true), (true, false), (false, true), (false, false)] {
            let controls: Vec<_> = (0..3)
                .map(|i| {
                    if vertical {
                        BoxRect::new(if near { 50 } else { 320 }, 60 + i * 60, 24, 20)
                    } else {
                        BoxRect::new(90 + i * 70, if near { 40 } else { 240 }, 24, 20)
                    }
                })
                .collect();
            let mut painter = among(&controls);
            painter.tags.style.arrow.outline_width = 0.0;
            let frame = Frame {
                tags: controls.iter().map(|&r| auto_tag(r, "EA")).collect(),
                ..Frame::default()
            };
            let arranged = painter.arrange(&frame, (400.0, 300.0));
            let mut pixmap = Pixmap::new(400, 300).unwrap();
            painter.paint(&mut pixmap, &frame);
            for (tag, control) in arranged.tags.iter().zip(controls) {
                let rect = whole_px(
                    place(
                        tag.at,
                        tag.position,
                        painter.tags.size(&tag.text),
                        (400.0, 300.0),
                    )
                    .unwrap(),
                );
                assert!(
                    rect.intersect(control).is_none(),
                    "clearance is checked before the visual shift"
                );
                let middle = control.center();
                let touch = match (vertical, near) {
                    (true, true) => Point::new(control.x + 3, middle.y),
                    (true, false) => Point::new(control.right() - 4, middle.y),
                    (false, true) => Point::new(middle.x, control.y + 3),
                    (false, false) => Point::new(middle.x, control.bottom() - 4),
                };
                assert!(
                    pixmap
                        .pixel(touch.x as u32, touch.y as u32)
                        .unwrap()
                        .alpha()
                        > 0,
                    "arrow touches {touch:?}"
                );
                assert_eq!(
                    pixmap
                        .pixel(middle.x as u32, middle.y as u32)
                        .unwrap()
                        .alpha(),
                    0,
                    "no arrow toward the target center"
                );
            }
        }
    }

    #[test]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn hint_and_arrow_keep_their_shape_when_shifted_at_each_scale() {
        for scale in [1.0, 1.25, 2.0] {
            for (dx, dy) in [(4_i16, 0_i16), (-4, 0), (0, 4), (0, -4)] {
                let style = Style::default();
                let mut painter = TextPainter::new(&style, scale).unwrap();
                let mut tag = auto_tag(BUTTON, "EA");
                tag.at = Point::new(100, 100);
                tag.position = Position::TopLeft;
                let area = (400.0, 300.0);
                let rect = place(tag.at, tag.position, painter.size(&tag.text), area).unwrap();
                let to = (
                    rect.x() + rect.width() / 2.0 + f32::from(dx) * 25.0,
                    rect.y() + rect.height() / 2.0 + f32::from(dy) * 25.0,
                );
                let mut original =
                    Pixmap::new((area.0 * scale) as u32, (area.1 * scale) as u32).unwrap();
                let mut shifted = original.clone();
                let row = painter.row(&tag.text, 0, tag.typed);
                painter.draw(&mut original, rect, &[row], Some(to));
                painter.paint_tag(&mut shifted, &tag, area, Some(to));
                let (dx, dy) = (
                    (f32::from(dx) * scale) as i32,
                    (f32::from(dy) * scale) as i32,
                );
                for y in 0..original.height() {
                    for x in 0..original.width() {
                        let before = original.pixel(x, y).unwrap();
                        let after = shifted
                            .pixel(x.wrapping_add_signed(dx), y.wrapping_add_signed(dy))
                            .map_or(0, PremultipliedColorU8::alpha);
                        assert_eq!(before.alpha(), after, "shape at {scale}x, ({dx}, {dy})");
                    }
                }
            }
        }
    }

    #[test]
    fn a_boxed_in_shared_row_stays_centered_inside_its_targets() {
        let controls = [
            BoxRect::new(60, 120, 24, 20),
            BoxRect::new(180, 120, 24, 20),
        ];
        let mut painter = among(&controls);
        // Other controls surround both centers, blocking every side.
        painter.controls.extend(controls.iter().flat_map(|r| {
            let p = r.center();
            [
                BoxRect::new(r.x - 29, p.y - 10, 26, 20),
                BoxRect::new(r.right() + 3, p.y - 10, 26, 20),
                BoxRect::new(p.x - 13, r.y - 23, 26, 20),
                BoxRect::new(p.x - 13, r.bottom() + 3, 26, 20),
            ]
        }));
        let frame = Frame {
            tags: controls.iter().map(|&r| auto_tag(r, "EA")).collect(),
            ..Frame::default()
        };
        let arranged = painter.arrange(&frame, (400.0, 300.0));
        for (tag, control) in arranged.tags.iter().zip(controls) {
            let rect = whole_px(
                place(
                    tag.at,
                    Position::TopLeft,
                    painter.tags.size("EA"),
                    (400.0, 300.0),
                )
                .unwrap(),
            );
            assert_eq!(rect.center(), control.center());
        }
    }

    #[test]
    fn independent_hints_keep_tolerated_overlap_and_move_above_the_limit() {
        for max_cover in [0, 50, 100] {
            let mut painter = among(&[]);
            painter.tags.style.max_cover = max_cover;
            let size = painter.tags.size("EA");
            let width = whole_px(
                place(
                    Point::new(100, 100),
                    Position::TopLeft,
                    size,
                    (400.0, 300.0),
                )
                .unwrap(),
            )
            .w;
            let shift = width - width / 2;
            let frame = Frame {
                tags: [100, 100 + shift]
                    .into_iter()
                    .enumerate()
                    .map(|(i, x)| Tag {
                        at: Point::new(x, 100),
                        position: Position::TopLeft,
                        control: None,
                        target: Some(Point::new(300 + i32::try_from(i).unwrap() * 40, 250)),
                        ..auto_tag(BUTTON, "EA")
                    })
                    .collect(),
                ..Frame::default()
            };
            let arranged = painter.arrange(&frame, (400.0, 300.0));
            assert_eq!(arranged.tags[0].at, frame.tags[0].at);
            assert_eq!(arranged.tags[1].at == frame.tags[1].at, max_cover >= 50);
            let boxes: Vec<_> = arranged
                .tags
                .iter()
                .map(|tag| whole_px(place(tag.at, tag.position, size, (400.0, 300.0)).unwrap()))
                .collect();
            assert!(!placement::overlaps(boxes[0], boxes[1], max_cover));
        }
    }

    #[test]
    fn shared_page_header_moves_below_browser_hints_before_the_visual_shift() {
        let screen = BoxRect::new(0, 0, 2560, 1440);
        let window = BoxRect::new(8, 38, 2095, 1394);
        let controls = [
            BoxRect::new(1950, 46, 20, 20),
            BoxRect::new(1970, 46, 20, 20),
            BoxRect::new(1999, 38, 32, 36),
            BoxRect::new(2033, 42, 32, 28),
            BoxRect::new(2067, 38, 36, 36),
            BoxRect::new(1922, 82, 103, 40), // Create
            BoxRect::new(2033, 85, 54, 34),  // Account
        ];
        let style = Style {
            size: 11.0,
            padding: [1.0, 3.0],
            ..Style::default()
        };
        let mut painter =
            Painter::new(&style, &Marks::new(&style), &style, &Info::default(), 1.0).unwrap();
        painter.set_space(screen, &[], vec![(window, window)], controls.to_vec());
        let frame = Frame {
            tags: controls
                .iter()
                .enumerate()
                .map(|(i, &r)| auto_tag(r, if i == 6 { "HM" } else { "HP" }))
                .collect(),
            ..Frame::default()
        };
        let arranged = painter.arrange(&frame, (2560.0, 1440.0));
        for i in [5, 6] {
            assert_eq!(
                arranged.tags[i].at.y,
                controls[i].bottom() + BESIDE,
                "the whole header row must use the free side below"
            );
        }
        let filtered = Frame {
            tags: vec![frame.tags[6].clone()],
            ..Frame::default()
        };
        assert_eq!(
            painter.arrange(&filtered, (2560.0, 1440.0)).tags[0].at,
            arranged.tags[6].at
        );
    }

    #[test]
    fn shared_side_survives_a_collision_and_filtering() {
        for (controls, side) in [
            (
                [BoxRect::new(100, 80, 2, 12), BoxRect::new(100, 96, 2, 12)],
                Side::Left,
            ),
            (
                [BoxRect::new(100, 80, 2, 12), BoxRect::new(116, 80, 2, 12)],
                Side::Above,
            ),
        ] {
            let mut painter = among(&controls);
            painter.tags.style.max_cover = 0;
            let frame = Frame {
                tags: controls.iter().map(|&r| auto_tag(r, "EA")).collect(),
                ..Frame::default()
            };
            let arranged = painter.arrange(&frame, (400.0, 300.0));
            for (tag, control) in arranged.tags.iter().zip(controls) {
                assert_eq!(tag.at, on(side, control, "EA").origin());
            }
            let filtered = Frame {
                tags: vec![frame.tags[1].clone()],
                ..Frame::default()
            };
            assert_eq!(
                painter.arrange(&filtered, (400.0, 300.0)).tags[0].at,
                arranged.tags[1].at
            );
        }
    }

    #[test]
    fn auto_tags_go_left_then_under_then_over_then_right_then_center() {
        let left = BoxRect::new(80, 109, 1, 2);
        let below = BoxRect::new(129, 133, 2, 1);
        let above = BoxRect::new(129, 85, 2, 1);
        // A list round the button is no neighbour.
        let around = BoxRect::new(50, 50, 200, 200);
        for (others, side) in [
            (vec![around], Side::Left),
            (vec![left], Side::Below),
            (vec![left, below], Side::Above),
            (vec![left, below, above], Side::Right),
            (
                vec![left, below, above, BoxRect::new(177, 109, 1, 2)],
                Side::Center,
            ),
        ] {
            let mut painter = among(&[[BUTTON].as_slice(), &others].concat());
            let (got, moved) = auto(&mut painter, BUTTON, "EA");
            assert_eq!(got, on(side, BUTTON, "EA"), "{side:?}");
            assert!(!moved, "{side:?}: its own spot, no arrow");
        }
        let (left, _) = auto(&mut among(&[BUTTON]), BUTTON, "EA");
        assert_eq!(
            left.right(),
            BUTTON.x - BESIDE,
            "ends outside the left edge"
        );
        assert_eq!(left.center().y, BUTTON.center().y, "middles in line");
    }

    #[test]
    fn auto_uses_right_when_left_bottom_and_top_are_blocked() {
        let controls = [
            BUTTON,
            BoxRect::new(80, 109, 1, 2),
            BoxRect::new(129, 133, 2, 1),
            BoxRect::new(129, 85, 2, 1),
        ];
        let (got, moved) = auto(&mut among(&controls), BUTTON, "EA");
        assert_eq!(got.x, BUTTON.right() + BESIDE);
        assert_eq!(got.center().y, BUTTON.center().y);
        assert!(!moved);
    }

    #[test]
    fn auto_aligned_targets_share_the_side_toward_the_screen_edge() {
        for (vertical, near) in [(true, true), (true, false), (false, true), (false, false)] {
            let controls: Vec<_> = (0..3)
                .map(|i| {
                    if vertical {
                        BoxRect::new(if near { 50 } else { 320 }, 60 + i * 60, 24, 20)
                    } else {
                        BoxRect::new(90 + i * 70, if near { 40 } else { 240 }, 24, 20)
                    }
                })
                .collect();
            let mut painter = among(&controls);
            let frame = Frame {
                tags: controls.iter().map(|&r| auto_tag(r, "EA")).collect(),
                ..Frame::default()
            };
            let arranged = painter.arrange(&frame, (400.0, 300.0));
            for (tag, control) in arranged.tags.iter().zip(&controls) {
                let wh = painter.tags.size(&tag.text);
                let rect = whole_px(place(tag.at, tag.position, wh, (400.0, 300.0)).unwrap());
                match (vertical, near) {
                    (true, true) => assert_eq!(rect.right(), control.x - BESIDE),
                    (true, false) => assert_eq!(rect.x, control.right() + BESIDE),
                    (false, true) => assert_eq!(rect.bottom(), control.y - BESIDE),
                    (false, false) => assert_eq!(rect.y, control.bottom() + BESIDE),
                }
                assert_eq!(tag.target, Some(control.center()));
            }
        }
    }

    #[test]
    fn auto_columns_take_the_side_without_text_beside_them() {
        // Checkboxes on the right half with their labels after them, and
        // the mirror: labels before checkboxes on the left half.
        for (x, label_x, side) in [(320, 340, Side::Left), (60, 10, Side::Right)] {
            let column: Vec<_> = (0..3)
                .map(|i| BoxRect::new(x, 60 + i * 24, 16, 16))
                .collect();
            let labels: Vec<_> = column
                .iter()
                .map(|c| BoxRect::new(label_x, c.y + 2, 46, 12))
                .collect();
            let mut painter = among(&column);
            painter.set_space(AREA, &labels, vec![(AREA, AREA)], column.clone());
            let frame = Frame {
                tags: column.iter().map(|&r| auto_tag(r, "EA")).collect(),
                ..Frame::default()
            };
            let arranged = painter.arrange(&frame, (400.0, 300.0));
            for (tag, &control) in arranged.tags.iter().zip(&column) {
                assert_eq!(tag.at, on(side, control, "EA").origin(), "column at {x}");
            }
        }
    }

    #[test]
    fn auto_flips_a_line_only_when_two_members_are_blocked() {
        let column = [
            BoxRect::new(100, 60, 24, 20),
            BoxRect::new(100, 120, 24, 20),
            BoxRect::new(100, 180, 24, 20),
        ];
        let blockers = [BoxRect::new(65, 60, 34, 20), BoxRect::new(65, 120, 34, 20)];
        for blocked in 0..=2 {
            let mut painter = among(&[column.as_slice(), &blockers[..blocked]].concat());
            let frame = Frame {
                tags: column.iter().map(|&r| auto_tag(r, "EA")).collect(),
                ..Frame::default()
            };
            let arranged = painter.arrange(&frame, (400.0, 300.0));
            for (i, (tag, &control)) in arranged.tags.iter().zip(&column).enumerate() {
                let side = if blocked == 2 {
                    Side::Below
                } else {
                    Side::Left
                };
                assert_eq!(
                    tag.at,
                    on(side, control, "EA").origin(),
                    "{blocked} blocked, member {i}"
                );
            }
            let filtered = Frame {
                tags: vec![frame.tags[2].clone()],
                ..Frame::default()
            };
            assert_eq!(
                painter.arrange(&filtered, (400.0, 300.0)).tags[0].at,
                arranged.tags[2].at
            );
        }
    }

    #[test]
    fn auto_lines_allow_varied_sizes_but_do_not_join_windows_or_scattered_targets() {
        let column = [
            BoxRect::new(300, 60, 24, 20),
            BoxRect::new(302, 120, 40, 20),
            BoxRect::new(301, 180, 60, 20),
        ];
        let scattered = [
            BoxRect::new(280, 40, 24, 20),
            BoxRect::new(330, 110, 24, 20),
            BoxRect::new(250, 220, 24, 20),
        ];
        let windows = [BoxRect::new(90, 40, 24, 20), BoxRect::new(230, 40, 24, 20)];
        for (controls, regions, side) in [
            (column.as_slice(), vec![AREA], Side::Right),
            (scattered.as_slice(), vec![AREA], Side::Left),
            (
                windows.as_slice(),
                vec![BoxRect::new(0, 0, 200, 300), BoxRect::new(200, 0, 200, 300)],
                Side::Left,
            ),
        ] {
            let mut painter = among(controls);
            painter.set_space(
                AREA,
                &[],
                regions.into_iter().map(|r| (r, r)).collect(),
                controls.to_vec(),
            );
            let frame = Frame {
                tags: controls.iter().rev().map(|&r| auto_tag(r, "EA")).collect(),
                ..Frame::default()
            };
            let arranged = painter.arrange(&frame, (400.0, 300.0));
            for (tag, &control) in arranged.tags.iter().zip(controls.iter().rev()) {
                let (at, position) = side.anchor(control);
                let expected =
                    whole_px(place(at, position, painter.tags.size("EA"), (400.0, 300.0)).unwrap());
                assert_eq!(tag.at, expected.origin());
            }
        }
    }

    #[test]
    fn auto_rows_are_not_split_by_chance_columns() {
        // Vial's tab words and layer digits, as the pixel detector found
        // them, and a speck far below that ends where "Matrix tester" does.
        let tabs = [
            BoxRect::new(20, 104, 48, 16),
            BoxRect::new(91, 104, 40, 16),
            BoxRect::new(154, 103, 44, 14),
            BoxRect::new(221, 103, 48, 18),
            BoxRect::new(291, 103, 62, 14),
            BoxRect::new(376, 103, 49, 13),
            BoxRect::new(448, 104, 82, 16),
            BoxRect::new(552, 104, 86, 16),
            BoxRect::new(660, 104, 79, 16),
            BoxRect::new(762, 103, 73, 14),
        ];
        let digits = [
            BoxRect::new(61, 140, 9, 14),
            BoxRect::new(93, 140, 9, 13),
            BoxRect::new(125, 140, 9, 13),
            BoxRect::new(157, 139, 9, 14),
            BoxRect::new(189, 140, 9, 13),
            BoxRect::new(221, 139, 9, 14),
        ];
        let speck = BoxRect::new(820, 991, 12, 13);
        let area = BoxRect::new(0, 0, 2560, 1440);
        let controls = [tabs.as_slice(), &digits, &[speck]].concat();
        let mut painter = among(&controls);
        painter.set_space(area, &[], vec![(area, area)], controls.clone());
        let frame = Frame {
            tags: controls.iter().map(|&r| auto_tag(r, "EA")).collect(),
            ..Frame::default()
        };
        painter.arrange(&frame, (2560.0, 1440.0));
        let side = |i: usize| painter.sides[&frame.tags[i].placement_key().unwrap()];
        for (row, members) in [
            ("tabs", 0..tabs.len()),
            ("digits", tabs.len()..tabs.len() + digits.len()),
        ] {
            let first = side(members.start);
            assert!(members.clone().all(|i| side(i) == first), "{row} split");
        }
    }

    #[test]
    fn auto_rows_keep_members_that_also_line_up_with_a_long_column() {
        // Firefox: workspace icons over the vertical tabs, the first icon's
        // left edge 4 px from theirs; Google's search bar over its results,
        // the search box 1 px from their left edge.
        let icons: Vec<_> = (0..6)
            .map(|k| BoxRect::new(20 + 29 * k, 79, 28, 28))
            .collect();
        let tabs: Vec<_> = (0..8)
            .map(|k| BoxRect::new(24, 121 + 29 * k, 270, 29))
            .collect();
        let header = [
            BoxRect::new(635, 101, 20, 50),
            BoxRect::new(655, 101, 658, 50),
            BoxRect::new(1313, 101, 48, 50),
            BoxRect::new(1366, 101, 40, 50),
            BoxRect::new(1406, 101, 40, 50),
            BoxRect::new(1450, 101, 44, 50),
        ];
        let results = [
            BoxRect::new(654, 394, 652, 28),
            BoxRect::new(654, 548, 124, 20),
            BoxRect::new(654, 679, 196, 22),
            BoxRect::new(654, 755, 652, 50),
            BoxRect::new(654, 874, 579, 46),
            BoxRect::new(654, 980, 70, 22),
            BoxRect::new(654, 1009, 342, 18),
            BoxRect::new(654, 1031, 321, 18),
        ];
        let area = BoxRect::new(0, 0, 2560, 1440);
        let controls = [icons.as_slice(), &tabs, &header, &results].concat();
        let mut painter = among(&controls);
        painter.set_space(area, &[], vec![(area, area)], controls.clone());
        let frame = Frame {
            tags: controls.iter().map(|&r| auto_tag(r, "EA")).collect(),
            ..Frame::default()
        };
        painter.arrange(&frame, (2560.0, 1440.0));
        let key = |i: usize| frame.tags[i].placement_key().unwrap();
        let mut start = 0;
        for (line, len) in [
            ("icons", icons.len()),
            ("tabs", tabs.len()),
            ("header", header.len()),
            ("results", results.len()),
        ] {
            let members = start..start + len;
            start += len;
            let first = painter.sides[&key(members.start)];
            assert!(
                members
                    .clone()
                    .all(|i| painter.shared.contains(&key(i)) && painter.sides[&key(i)] == first),
                "{line} split"
            );
        }
    }

    #[test]
    fn auto_checks_clearance_after_applying_the_offset() {
        let blocker = BoxRect::new(98, 108, 1, 4);
        let mut painter = among(&[BUTTON, blocker]);
        painter.tags.style.offset = [8, 0];
        let (got, _) = auto(&mut painter, BUTTON, "EA");
        assert_eq!(got.y, BUTTON.bottom() + BESIDE);
        assert_eq!(got.x, on(Side::Below, BUTTON, "EA").x + 8);
    }

    #[test]
    fn auto_top_bar_keeps_one_row_beside_the_surface() {
        let style = Style {
            size: 10.0,
            padding: [0.0, 2.0],
            ..Style::default()
        };
        let mut painter =
            Painter::new(&style, &Marks::new(&style), &style, &Info::default(), 1.0).unwrap();
        let screen = BoxRect::new(0, 0, 2560, 1440);
        let bar = BoxRect::new(0, 0, 2560, 38);
        let controls = [
            BoxRect::new(10, 4, 20, 30),
            BoxRect::new(30, 4, 20, 30),
            BoxRect::new(50, 4, 20, 30),
        ];
        painter.set_space(
            screen,
            &controls,
            vec![label_region(
                bar,
                crate::desktop::Kind::Layer { level: 1 },
                screen,
            )],
            controls.to_vec(),
        );
        let frame = Frame {
            tags: controls.iter().map(|&r| auto_tag(r, "EA")).collect(),
            ..Frame::default()
        };
        let arranged = painter.arrange(&frame, (2560.0, 1440.0));
        let wh = painter.tags.size("EA");
        for (tag, control) in arranged.tags.iter().zip(controls) {
            let rect = whole_px(place(tag.at, tag.position, wh, (2560.0, 1440.0)).unwrap());
            assert_eq!(
                rect.y,
                control.bottom() + BESIDE,
                "top bar hints must share the clear row below"
            );
        }
    }

    #[test]
    fn a_lone_bar_control_puts_its_tag_off_the_bar() {
        // The bar's media button, 2026-12-03: its track title is drawn
        // beside it, where the tag went (left), but the bar has no picture.
        let bar = BoxRect::new(0, 0, 400, 38);
        let media = BoxRect::new(180, 0, 38, 38);
        let mut painter = among(&[media]);
        painter.regions = vec![label_region(
            bar,
            crate::desktop::Kind::Layer { level: 1 },
            AREA,
        )];
        let (got, _) = auto(&mut painter, media, "WC");
        assert_eq!(got.y, media.bottom() + BESIDE, "below the bar");
        // A client's control keeps the first clear side: left.
        let mut painter = among(&[media]);
        let (got, _) = auto(&mut painter, media, "WC");
        assert_eq!(got.right(), media.x - BESIDE);
    }

    #[test]
    fn auto_bar_keeps_its_side_when_hints_cover_at_most_half_a_toolbar_target() {
        let bar = BoxRect::new(0, 0, 400, 38);
        let controls = [BoxRect::new(23, 4, 13, 30), BoxRect::new(40, 4, 13, 30)];
        let toolbar = BoxRect::new(8, 38, 100, 36);
        let frame = Frame {
            tags: controls.iter().map(|&r| auto_tag(r, "EA")).collect(),
            ..Frame::default()
        };
        for max_cover in [0, 50, 100] {
            let mut painter = among(&[controls.as_slice(), &[toolbar]].concat());
            painter.tags.style.max_cover = max_cover;
            painter.regions = vec![label_region(
                bar,
                crate::desktop::Kind::Layer { level: 1 },
                AREA,
            )];
            let arranged = painter.arrange(&frame, (400.0, 300.0));
            assert!(
                arranged
                    .tags
                    .iter()
                    .all(|tag| (tag.at.y == 37) == (max_cover >= 50))
            );
        }
    }

    #[test]
    fn single_hint_uses_the_configured_coverage_limit() {
        let neighbour = on(Side::Left, BUTTON, "EA");
        for max_cover in [0, 50, 100] {
            let mut painter = among(&[BUTTON, neighbour]);
            painter.tags.style.max_cover = max_cover;
            let (got, _) = auto(&mut painter, BUTTON, "EA");
            assert_eq!(got == neighbour, max_cover == 100);
        }
    }

    #[test]
    fn neighbouring_targets_allow_configured_coverage_but_not_more() {
        let control = BoxRect::new(10, 10, 20, 20);
        let neighbour = BoxRect::new(40, 10, 20, 20);
        for max_cover in [0, 25, 50, 100] {
            let around = Around {
                controls: &[control, neighbour],
                tags: &[],
                bounds: AREA,
                max_cover,
            };
            for width in 1..=20 {
                assert_eq!(
                    around.clear(BoxRect::new(40, 10, width, 20), control),
                    width * 5 <= i32::from(max_cover),
                    "{width}/20 covered with max_cover = {max_cover}"
                );
            }
        }
    }

    #[test]
    fn shared_toolbar_hints_limit_overlap_with_bar_labels() {
        let bar = BoxRect::new(0, 0, 400, 38);
        let window = BoxRect::new(8, 38, 392, 262);
        let controls = [
            BoxRect::new(23, 4, 13, 30),
            BoxRect::new(95, 4, 14, 30),
            BoxRect::new(49, 46, 20, 20),
            BoxRect::new(49, 79, 28, 28),
        ];
        let mut painter = among(&controls);
        painter.regions = vec![
            label_region(bar, crate::desktop::Kind::Layer { level: 1 }, AREA),
            (window, window),
        ];
        let frame = Frame {
            tags: controls.iter().map(|&r| auto_tag(r, "EA")).collect(),
            ..Frame::default()
        };
        let arranged = painter.arrange(&frame, (400.0, 300.0));
        let boxes: Vec<_> = arranged
            .tags
            .iter()
            .map(|tag| {
                whole_px(
                    place(
                        tag.at,
                        tag.position,
                        painter.tags.size(&tag.text),
                        (400.0, 300.0),
                    )
                    .unwrap(),
                )
            })
            .collect();
        for (i, &rect) in boxes.iter().enumerate() {
            assert!(boxes[i + 1..].iter().all(|&other| !placement::overlaps(
                rect,
                other,
                painter.tags.style.max_cover
            )));
        }
    }

    #[test]
    fn auto_slightly_overlapping_hit_boxes_still_share_a_row() {
        let controls = [
            BoxRect::new(90, 240, 31, 30),
            BoxRect::new(120, 240, 31, 30),
            BoxRect::new(150, 240, 31, 30),
        ];
        let mut painter = among(&controls);
        let frame = Frame {
            tags: controls.iter().map(|&r| auto_tag(r, "EA")).collect(),
            ..Frame::default()
        };
        let arranged = painter.arrange(&frame, (400.0, 300.0));
        assert!(
            arranged.tags.iter().all(|tag| tag.at.y == 273),
            "one-pixel hit-box overlaps must not split the row"
        );
    }

    #[test]
    fn coincident_accessible_objects_keep_separate_placements_when_filtered() {
        let config =
            crate::config::Config::parse("", &crate::keys::Layout::named("us", "")).unwrap();
        let targets: Vec<_> = ["/first", "/second"]
            .into_iter()
            .map(|path| crate::snapshot::Target {
                object: Some(crate::desktop::tree::ObjectId {
                    bus: ":1.2".into(),
                    path: path.into(),
                }),
                window: 0,
                rect: BUTTON,
                visible: BUTTON,
                hit: BUTTON.center(),
                role: "section".into(),
                name: String::new(),
                editable: false,
                clips: vec![],
                opens: vec![],
            })
            .collect();
        let frame = Frame {
            tags: targets
                .iter()
                .zip(["EA", "ET"])
                .map(|(t, text)| crate::pick::tag(t, text.into(), 0, &config))
                .collect(),
            ..Frame::default()
        };
        let mut painter = among(&[BUTTON]);
        let arranged = painter.arrange(&frame, (400.0, 300.0));
        assert_ne!(arranged.tags[0].at, arranged.tags[1].at);
        let filtered = Frame {
            tags: vec![frame.tags[1].clone()],
            ..Frame::default()
        };
        assert_eq!(
            painter.arrange(&filtered, (400.0, 300.0)).tags[0].at,
            arranged.tags[1].at
        );
    }

    #[test]
    fn auto_tags_stay_in_their_window_and_keep_their_side() {
        // At the window's left edge: no room on the left.
        let edge = BoxRect::new(3, 100, 34, 20);
        let (got, _) = auto(&mut among(&[edge]), edge, "EA");
        assert_eq!(got, on(Side::Below, edge, "EA"));
        // Room on the left for one letter, not two: the tag goes under, and
        // stays there as typing shortens it.
        let one = among(&[]).tags.size("A").0;
        let two = among(&[]).tags.size("EA").0;
        #[allow(clippy::cast_possible_truncation)]
        let gap = f32::midpoint(one, two) as i32 + BESIDE;
        let neighbour = BoxRect::new(BUTTON.x - gap - 2, 100, 2, 20);
        let mut painter = among(&[BUTTON, neighbour]);
        assert_eq!(
            auto(&mut painter, BUTTON, "EA").0,
            on(Side::Below, BUTTON, "EA")
        );
        assert_eq!(
            auto(&mut painter, BUTTON, "A").0,
            on(Side::Below, BUTTON, "A")
        );
        assert_eq!(
            auto(&mut among(&[BUTTON, neighbour]), BUTTON, "A").0,
            on(Side::Left, BUTTON, "A"),
            "fresh, one letter fits"
        );
    }

    #[test]
    #[allow(clippy::cast_possible_truncation)]
    fn production_painter_separates_sidebar_row_and_close() {
        let style = Style {
            size: 11.0,
            padding: [1.0, 4.0],
            offset: [3, 3],
            max_cover: 0,
            ..Style::default()
        };
        let mut painter =
            Painter::new(&style, &Marks::new(&style), &style, &Info::default(), 1.0).unwrap();
        let mut pixmap = Pixmap::new(300, 600).unwrap();
        painter.set_space(
            BoxRect::new(0, 0, 300, 600),
            &[
                BoxRect::new(30, 180, 160, 15),
                BoxRect::new(246, 180, 26, 26),
            ],
            vec![],
            vec![],
        );
        let frame = Frame {
            tags: [
                (Point::new(276, 211), Point::new(148, 193), "EA"),
                (Point::new(275, 209), Point::new(259, 193), "ET"),
            ]
            .into_iter()
            .map(|(at, hit, text)| Tag {
                at,
                target: Some(hit),
                object: None,
                position: Position::BottomRight,
                control: None,
                text: text.into(),
                typed: 0,
                kind: Kind::Plain,
            })
            .collect(),
            ..Frame::default()
        };
        painter.paint(&mut pixmap, &frame);
        let arranged = painter.arrange(&frame, (300.0, 600.0));
        let boxes: Vec<_> = arranged
            .tags
            .iter()
            .map(|t| place(t.at, t.position, painter.tags.size(&t.text), (300.0, 600.0)).unwrap())
            .collect();
        assert!(
            boxes[0].intersect(&boxes[1]).is_none(),
            "sidebar row and close must have readable labels"
        );
        assert_eq!(arranged.arrows.len(), 1);
        assert_eq!(arranged.arrows[0].at, Point::new(259, 193));
        let moved = BoxRect::new(
            boxes[1].x() as i32,
            boxes[1].y() as i32,
            boxes[1].width() as i32,
            boxes[1].height() as i32,
        );
        assert_eq!(painter.space.as_ref().unwrap().ink(moved), 0);
        let one = Frame {
            tags: vec![frame.tags[1].clone()],
            ..Frame::default()
        };
        let filtered = painter.arrange(&one, (300.0, 600.0));
        assert_eq!(
            filtered.tags[0].at, arranged.tags[1].at,
            "typing must keep displaced labels stable"
        );
        // A verb typed in front of the letters: the displaced tag stays off
        // the row it would cover, and keeps its arrow; the other gets none.
        let with_verb = |tag: &Tag| Frame {
            tags: vec![Tag {
                text: format!("r{}", tag.text),
                typed: 2,
                ..tag.clone()
            }],
            ..Frame::default()
        };
        let moved = painter.arrange(&with_verb(&frame.tags[1]), (300.0, 600.0));
        assert_eq!(moved.tags[0].at.y, arranged.tags[1].at.y);
        assert_eq!(moved.arrows.len(), 1, "still pointing back at its target");
        let kept = painter.arrange(&with_verb(&frame.tags[0]), (300.0, 600.0));
        assert_eq!(kept.arrows, [], "a tag never moved needs no arrow");
        let nudged = Frame {
            arrows: vec![ArrowTarget {
                from: frame.tags[1].at,
                at: Point::new(269, 203),
                tag: Some(1),
            }],
            ..frame.clone()
        };
        let nudged = painter.arrange(&nudged, (300.0, 600.0));
        assert_eq!(nudged.arrows.len(), 1);
        assert_eq!(nudged.arrows[0].at, Point::new(269, 203));
    }
}

#[cfg(test)]
mod capture_replay {
    use super::*;
    use std::{path::Path, time::Instant};

    /// Text mode's marks over a saved picture, for looking at: the boxes
    /// in `WAYHINT_MARKS_RECTS` (`x,y,w,h;...`, the first one current) over
    /// the PNG `WAYHINT_MARKS_IMAGE`, in the marks of `WAYHINT_STYLE_FILE`
    /// if given, saved to `WAYHINT_MARKS_OUTPUT`.
    #[test]
    #[ignore = "requires a picture, boxes and an output path"]
    fn render_text_marks() {
        let var = |name| std::env::var(name).unwrap();
        let mut picture = Pixmap::load_png(var("WAYHINT_MARKS_IMAGE")).unwrap();
        let config = std::env::var("WAYHINT_STYLE_FILE")
            .ok()
            .map_or_else(String::new, |p| std::fs::read_to_string(p).unwrap());
        let config =
            crate::config::Config::parse(&config, &crate::keys::Layout::named("us", "")).unwrap();
        let number = |n: &str| n.trim().parse::<i32>().unwrap();
        let highlights = var("WAYHINT_MARKS_RECTS")
            .split(';')
            .enumerate()
            .map(|(i, rect)| {
                let v: Vec<i32> = rect.split(',').map(number).collect();
                Highlight {
                    rect: BoxRect::new(v[0], v[1], v[2], v[3]),
                    current: i == 0,
                }
            })
            .collect();
        let frame = Frame {
            highlights,
            ..Frame::default()
        };
        let mut painter = Painter::new(
            &config.style,
            &config.marks,
            &config.input.style,
            &config.info,
            1.0,
        )
        .unwrap();
        let mut marks = Pixmap::new(picture.width(), picture.height()).unwrap();
        painter.paint(&mut marks, &frame);
        picture.draw_pixmap(
            0,
            0,
            marks.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );
        picture.save_png(var("WAYHINT_MARKS_OUTPUT")).unwrap();
    }

    /// Render a captured snapshot with the real font, style and placement.
    #[test]
    #[ignore = "requires a saved snapshot and output path"]
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        clippy::cast_precision_loss,
        clippy::too_many_lines
    )]
    fn render_layout_capture() {
        let snapshot = std::env::var("WAYHINT_LAYOUT_SNAPSHOT").unwrap();
        let output = std::env::var("WAYHINT_LAYOUT_OUTPUT").unwrap();
        let snapshot = crate::snapshot::Snapshot::load(Path::new(&snapshot)).unwrap();
        assert!(!snapshot.windows.is_empty());
        let config = std::env::var("WAYHINT_STYLE_FILE")
            .ok()
            .map_or_else(String::new, |p| std::fs::read_to_string(p).unwrap());
        let config =
            crate::config::Config::parse(&config, &crate::keys::Layout::named("us", "")).unwrap();
        let window = &snapshot.windows[0].window;
        let viewport = std::env::var("WAYHINT_LAYOUT_MONITOR")
            .ok()
            .map_or(window.rect, |s| {
                serde_json::from_str::<BoxRect>(&s).unwrap()
            });
        let origin = viewport.origin();
        let shift = Point::new(-origin.x, -origin.y);
        let area = viewport.offset(shift);
        let selector = crate::selection::Selector::new(
            snapshot.targets.len(),
            config.alphabet.len(),
            config.verbs.default_action(),
        );
        let tags = snapshot
            .targets
            .iter()
            .zip(selector.labels())
            .map(|(target, label)| {
                let text = label
                    .iter()
                    .map(|&i| crate::style::upper(config.alphabet.letters()[i].label))
                    .collect();
                let tag = crate::pick::tag(target, text, 0, &config);
                Tag {
                    at: tag.at.offset(shift),
                    control: tag.control.map(|r| r.offset(shift)),
                    target: tag.target.map(|p| p.offset(shift)),
                    ..tag
                }
            })
            .collect();
        let frame = Frame {
            tags,
            ..Frame::default()
        };
        let mut painter = Painter::new(
            &config.style,
            &config.marks,
            &config.input.style,
            &config.info,
            1.0,
        )
        .unwrap();
        let obstacles: Vec<_> = snapshot.obstacles.iter().map(|r| r.offset(shift)).collect();
        let controls = snapshot
            .targets
            .iter()
            .map(|t| t.shown().offset(shift))
            .collect();
        painter.set_space(
            area,
            &obstacles,
            snapshot
                .windows
                .iter()
                .map(|w| label_region(w.window.rect.offset(shift), w.window.kind, area))
                .collect(),
            controls,
        );
        let size = (area.w as f32, area.h as f32);
        let boxes = |p: &Painter, f: &Frame| {
            f.tags
                .iter()
                .map(|t| {
                    let r = place(t.at, t.position, p.tags.size(&t.text), size).unwrap();
                    BoxRect::new(
                        r.x() as i32,
                        r.y() as i32,
                        r.width() as i32,
                        r.height() as i32,
                    )
                })
                .collect::<Vec<_>>()
        };
        let before = boxes(&painter, &frame);
        let started = Instant::now();
        let placed = painter.arrange(&frame, size);
        let layout_ms = started.elapsed().as_secs_f64() * 1000.0;
        let after = boxes(&painter, &placed);
        let filtered = Frame {
            tags: frame.tags.iter().step_by(2).cloned().collect(),
            ..Frame::default()
        };
        let filtered = painter.arrange(&filtered, size);
        for (index, (kept, original)) in filtered
            .tags
            .iter()
            .zip(placed.tags.iter().step_by(2))
            .enumerate()
        {
            assert_eq!(
                kept.at,
                original.at,
                "filtering moved hint {} with control {:?}",
                index * 2,
                kept.control
            );
        }
        let overlaps = |rs: &[BoxRect]| {
            rs.iter()
                .enumerate()
                .map(|(i, a)| {
                    rs[i + 1..]
                        .iter()
                        .filter(|b| a.intersect(**b).is_some())
                        .count()
                })
                .sum::<usize>()
        };
        // A tag moved off its own spot, `auto`'s side or its position, has
        // an arrow target.
        let moved = placed.arrows.len();
        let covered = placed
            .arrows
            .iter()
            .filter_map(|d| d.tag)
            .filter(|&i| painter.space.as_ref().unwrap().ink(after[i]) != 0)
            .count();
        assert_eq!(covered, 0, "a moved label covers captured content");
        let mut pixmap = Pixmap::new(area.w as u32, area.h as u32).unwrap();
        painter.paint(&mut pixmap, &frame);
        if let Ok(background) = std::env::var("WAYHINT_LAYOUT_BACKGROUND") {
            let mut picture = Pixmap::load_png(background).unwrap();
            assert_eq!(
                (picture.width(), picture.height()),
                (pixmap.width(), pixmap.height())
            );
            picture.draw_pixmap(
                0,
                0,
                pixmap.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
            picture.save_png(&output).unwrap();
        } else {
            pixmap.save_png(&output).unwrap();
        }
        let data = serde_json::json!({"labels":after,"original":before,"targets":frame.tags.iter().map(|t|t.target).collect::<Vec<_>>(),
            "overlaps_before":overlaps(&before),"overlaps_after":overlaps(&after),"moved":moved,"moved_over_ink":covered,"layout_ms":layout_ms});
        std::fs::write(
            format!("{output}.json"),
            serde_json::to_vec_pretty(&data).unwrap(),
        )
        .unwrap();
        eprintln!(
            "targets={} overlaps={}->{} moved={moved} ink_hits={covered} layout={layout_ms:.2}ms",
            frame.tags.len(),
            overlaps(&before),
            overlaps(&after)
        );
    }
}

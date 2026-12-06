//! Where each hint goes. An automatic one takes a side of its target, and
//! a row or column of targets shares one; then only colliding labels move,
//! keeping their target coordinates. Nearby candidates must clear captured
//! ink and controls, and limit label overlap.

use std::collections::{HashMap, HashSet};

use super::draw::{self, ArrowTarget, Frame, Kind, Tag};
use crate::{
    desktop::tree::ObjectId,
    geometry::{Point, Rect},
    space::Space,
    style::{Position, Style},
};

#[derive(Clone, Copy)]
pub struct Label {
    pub rect: Rect,
    pub target: Option<Point>,
    pub bounds: Rect,
    /// Shared group placements reserve their targets without moving individually.
    pub fixed: bool,
}

/// Keep a window label near its corner while yielding to other targets.
pub fn window(rect: Rect, bounds: Rect, blocked: &[Rect], hints: &[Rect], max_cover: u8) -> Rect {
    let clear = |r: Rect| {
        r.intersect(bounds) == Some(r)
            && blocked.iter().all(|&other| !touches(r, other))
            && hints.iter().all(|&other| !overlaps(r, other, max_cover))
    };
    if clear(rect) {
        return rect;
    }
    let blocked: Vec<_> = blocked.iter().chain(hints).map(|&r| expand(r, 3)).collect();
    let space = Space::rectangles(bounds, &blocked);
    space
        .spot(bounds, (rect.w, rect.h), rect.center(), 1)
        .filter(|&r| space.ink(r) == 0)
        .unwrap_or(rect)
}

/// Deterministic, bounded search. Retaining an original position when no
/// legal gap exists is preferable to moving a hint onto text or controls.
pub fn resolve(labels: &[Label], space: &Space, max_cover: u8) -> Vec<Rect> {
    let mut placed: Vec<_> = labels.iter().map(|l| l.rect).collect();
    let mut gaps = HashMap::new();
    // Preserve earlier labels first. If a later label is trapped, revisit the
    // remaining collisions in reverse so an earlier, movable label can yield.
    let order = (0..labels.len()).chain((0..labels.len()).rev());
    for (step, i) in order.enumerate() {
        let label = &labels[i];
        let end = if step < labels.len() { i } else { labels.len() };
        if label.fixed
            || label.target.is_none()
            || !placed[..end]
                .iter()
                .enumerate()
                .any(|(j, &r)| i != j && overlaps(placed[i], r, max_cover))
        {
            continue;
        }
        if !*gaps
            .entry((label.bounds, label.rect.w, label.rect.h))
            .or_insert_with(|| {
                space.fits(expand(label.bounds, 2), label.rect.w + 4, label.rect.h + 4)
            })
        {
            continue;
        }
        let clear = |r: Rect| {
            r.intersect(label.bounds) == Some(r)
                && space.ink(expand(r, 2)) == 0
                && placed
                    .iter()
                    .enumerate()
                    .all(|(j, &other)| i == j || !overlaps(r, other, max_cover))
                && labels
                    .iter()
                    .all(|other| other.target.is_none_or(|p| !expand(r, 5).contains(p)))
        };
        'search: for radius in (4..=256).step_by(4) {
            // Test the closest cardinal slots first, then each ring's edges.
            for (dx, dy) in [(0, -radius), (-radius, 0), (radius, 0), (0, radius)] {
                let r = label.rect.offset(Point::new(dx, dy));
                if clear(r) {
                    placed[i] = r;
                    break 'search;
                }
            }
            for shift in (-radius..=radius).step_by(4) {
                for (dx, dy) in [
                    (shift, -radius),
                    (-radius, shift),
                    (radius, shift),
                    (shift, radius),
                ] {
                    let r = label.rect.offset(Point::new(dx, dy));
                    if clear(r) {
                        placed[i] = r;
                        break 'search;
                    }
                }
            }
        }
    }
    placed
}

fn expand(r: Rect, by: i32) -> Rect {
    Rect::new(r.x - by, r.y - by, r.w + 2 * by, r.h + 2 * by)
}

/// Whether `rect` covers more than the configured percentage of `other`.
pub fn exceeds_cover(rect: Rect, other: Rect, max_cover: u8) -> bool {
    rect.intersect(other).is_some_and(|overlap| {
        100 * i128::from(overlap.w) * i128::from(overlap.h)
            > i128::from(max_cover) * i128::from(other.w) * i128::from(other.h)
    })
}

/// Hint overlap is limited against both labels, so smaller hints stay readable.
pub fn overlaps(a: Rect, b: Rect, max_cover: u8) -> bool {
    exceeds_cover(a, b, max_cover) || exceeds_cover(b, a, max_cover)
}

/// Whether two labels are too close to read apart.
pub fn touches(a: Rect, b: Rect) -> bool {
    expand(a, 2).intersect(b).is_some()
}

type PlacementKey = (Point, Point, Option<ObjectId>);

impl Tag {
    /// The control whose edge automatic placement follows.
    fn auto_control(&self) -> Option<Rect> {
        self.control.filter(|_| self.position == Position::Auto)
    }

    /// Keep placement tied to its object as labels shorten or gain a verb.
    fn placement_key(&self) -> Option<PlacementKey> {
        self.target.map(|hit| (self.at, hit, self.object.clone()))
    }
}

/// Where a `Position::Auto` tag goes by its control, tried in this order:
/// left, below, above, right, centred along each edge, then centred inside.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Side {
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
    controls: &'a [Rect],
    tags: &'a [Rect],
    bounds: Rect,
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
    const fn anchor(self, control: Rect) -> (Point, Position) {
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
    fn clear(&self, rect: Rect, control: Rect) -> bool {
        rect.intersect(self.bounds) == Some(rect)
            && rect.intersect(control).is_none()
            && self.controls.iter().all(|&other| {
                other.intersect(control) == Some(control)
                    || !exceeds_cover(rect, other, self.max_cover)
            })
            && !self
                .tags
                .iter()
                .any(|&other| overlaps(rect, other, self.max_cover))
    }
}

/// The space between `a` and the later `b` along a row, or a column if
/// `vertical`; negative where they overlap.
const fn gap(a: Rect, b: Rect, vertical: bool) -> i32 {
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
fn line_runs(candidates: &[(usize, Rect)], vertical: bool) -> Vec<Vec<(usize, Rect)>> {
    let size = |r: Rect| r.w.max(r.h);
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
fn nearest_gaps(line: &[(usize, Rect)], vertical: bool) -> Vec<i32> {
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
    surface: Rect,
    kind: crate::desktop::Kind,
    screen: Rect,
) -> (Rect, Rect) {
    let labels = if matches!(kind, crate::desktop::Kind::Layer { .. }) {
        screen
    } else {
        surface
    };
    (surface, labels)
}

/// Where the tags go, kept between frames: a fresh scan starts over, and
/// typing keeps every tag where it was. Each tag comes measured: placement
/// needs its size, not its font.
pub struct Placer {
    space: Option<Space>,
    /// Each target surface and the area its labels may use.
    regions: Vec<(Rect, Rect)>,
    /// Every target's box: automatic hints limit coverage to `max_cover`.
    controls: Vec<Rect>,
    /// How far each tag was moved off its own box, keyed by its object,
    /// anchor and click point: a verb typed in front changes the text
    /// and the box's size, never where the tag points.
    placed: HashMap<PlacementKey, Point>,
    /// Which side of its control each `Auto` tag took, with the same key
    /// and for the same reason: a shorter tag must not hop to the left.
    sides: HashMap<PlacementKey, Side>,
    /// Shared placements stay anchored, including after filtering.
    shared: HashSet<PlacementKey>,
    /// From the tags' look: how far a tag sits off its anchor, its corner
    /// radius, and how much of a neighbour it may cover, in percent.
    offset: [i32; 2],
    radius: f32,
    max_cover: u8,
}

impl Placer {
    pub(super) fn new(style: &Style) -> Self {
        Self {
            space: None,
            regions: Vec::new(),
            controls: Vec::new(),
            placed: HashMap::new(),
            sides: HashMap::new(),
            shared: HashSet::new(),
            offset: style.offset,
            radius: style.radius,
            max_cover: style.max_cover,
        }
    }

    /// A fresh scan invalidates placement; typing keeps the same positions.
    pub(super) fn set_space(
        &mut self,
        area: Rect,
        obstacles: &[Rect],
        regions: Vec<(Rect, Rect)>,
        controls: Vec<Rect>,
    ) {
        self.space = Some(Space::rectangles(area, obstacles));
        self.regions = regions;
        self.controls = controls;
        self.placed.clear();
        self.sides.clear();
        self.shared.clear();
    }

    /// The captured ink and controls, as the last scan left them.
    #[cfg(test)]
    pub(super) fn space(&self) -> Option<&Space> {
        self.space.as_ref()
    }

    /// Rows and columns share an outward side. One control obstruction is
    /// tolerated; hint collisions move the whole line to another side.
    #[allow(clippy::cast_precision_loss, clippy::too_many_lines)]
    fn line_sides(
        &self,
        frame: &Frame,
        measured: &[(f32, f32)],
        bounds: &[Rect],
        controls: &[Rect],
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
                let cross = |r: Rect| {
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
                    if self.inked(measured, &line, preferred, area)
                        > self.inked(measured, &line, other, area)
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
                            let rect = self.side_rect(measured[i], control, side, area);
                            let drawn = self.side_footprint(measured[i], control, side, area);
                            rect.intersect(bounds[i]) == Some(rect)
                                && drawn.intersect(bounds[i]) == Some(drawn)
                                && occupied
                                    .iter()
                                    .all(|&other| !overlaps(drawn, other, self.max_cover))
                        }) && line
                            .iter()
                            .filter(|&&(i, control)| {
                                !Around {
                                    controls,
                                    tags: &[],
                                    bounds: bounds[i],
                                    max_cover: self.max_cover,
                                }
                                .clear(self.side_rect(measured[i], control, side, area), control)
                            })
                            .take(2)
                            .count()
                            < 2
                })
                .unwrap();
            for (i, control) in line {
                sides[i] = Some(side);
                occupied.push(self.side_footprint(measured[i], control, side, area));
            }
        }
        sides
    }

    /// How many of `line`'s members show ink where `side` puts their tag,
    /// leaving out the cell nearest the control: its own edge is ink too.
    fn inked(
        &self,
        measured: &[(f32, f32)],
        line: &[(usize, Rect)],
        side: Side,
        area: (f32, f32),
    ) -> usize {
        let Some(space) = &self.space else {
            return 0;
        };
        line.iter()
            .filter(|&&(i, control)| {
                let mut probe = self.side_rect(measured[i], control, side, area);
                probe.w -= 4;
                if side == Side::Right {
                    probe.x += 4;
                }
                space.ink(probe) > 0
            })
            .count()
    }

    /// Shared rows reserve the bubble's rendered position, including its shift.
    fn side_footprint(
        &self,
        dimensions: (f32, f32),
        control: Rect,
        side: Side,
        area: (f32, f32),
    ) -> Rect {
        draw::drawn_box(
            self.side_rect(dimensions, control, side, area),
            control,
            self.radius,
        )
    }

    /// The final candidate includes the configured offset before clearance is checked.
    fn side_rect(
        &self,
        dimensions: (f32, f32),
        control: Rect,
        side: Side,
        area: (f32, f32),
    ) -> Rect {
        let (at, position) = side.anchor(control);
        let [x, y] = self.offset;
        let at = at.offset(Point::new(x, y));
        if side == Side::Center {
            return draw::tag_box(at, position, dimensions, area);
        }
        // Check the requested side before monitor-edge clamping can hide it.
        draw::unclamped_box(at, position, dimensions)
    }

    #[allow(clippy::cast_possible_truncation)]
    pub(super) fn arrange(
        &mut self,
        frame: &Frame,
        measured: &[(f32, f32)],
        area: (f32, f32),
    ) -> Frame {
        let screen = Rect::new(0, 0, area.0 as i32, area.1 as i32).inset(2);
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
        let sides = self.line_sides(frame, measured, &bounds, &controls, area);
        // Each tag's own spot, clear of the tags placed before it.
        let mut originals = Vec::with_capacity(frame.tags.len());
        let mut ordinary_originals = Vec::with_capacity(frame.tags.len());
        for (((tag, &dimensions), &bounds), side) in
            frame.tags.iter().zip(measured).zip(&bounds).zip(sides)
        {
            let rect = match tag.auto_control() {
                Some(control) => {
                    let around = Around {
                        controls: &controls,
                        tags: &ordinary_originals,
                        bounds,
                        max_cover: self.max_cover,
                    };
                    self.beside(tag, dimensions, control, side, &around, area)
                }
                None => draw::tag_box(tag.at, tag.position, dimensions, area),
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
        let mut ordinary = resolve(&labels, space, self.max_cover).into_iter();
        let mut boxes: Vec<_> = frame
            .tags
            .iter()
            .map(|tag| {
                if tag.kind == Kind::Window {
                    Rect::default()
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
                    at: tag.control.map_or(at, Rect::center),
                    tag: Some(i),
                });
            }
        }
        result
    }

    /// Keep labels on their window's exposed region, clipped to the monitor.
    fn label_bounds(&self, tag: &Tag, screen: Rect) -> Rect {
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
    fn layer_of(&self, tag: &Tag) -> Option<Rect> {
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
        originals: &[Rect],
        bounds: &[Rect],
        controls: &[Rect],
        boxes: &mut [Rect],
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
            boxes[i] = window(kept, bounds[i], &blocked, &hints, self.max_cover);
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
        dimensions: (f32, f32),
        control: Rect,
        shared: Option<Side>,
        around: &Around,
        area: (f32, f32),
    ) -> Rect {
        let rect = |side: Side| self.side_rect(dimensions, control, side, area);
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hint_overlap_checks_the_smaller_label_in_both_orders() {
        let large = Rect::new(10, 10, 40, 20);
        for max_cover in [0, 25, 50, 100] {
            for width in 1..=20 {
                let small = Rect::new(50 - width, 10, 20, 20);
                let exceeds = width * 5 > i32::from(max_cover);
                assert_eq!(overlaps(large, small, max_cover), exceeds);
                assert_eq!(overlaps(small, large, max_cover), exceeds);
            }
        }
    }

    #[test]
    fn window_hints_keep_tolerated_overlap_and_yield_above_it() {
        let area = Rect::new(0, 0, 100, 80);
        let rect = Rect::new(10, 10, 20, 20);
        let other = Rect::new(20, 10, 20, 20);
        for max_cover in [0, 50, 100] {
            let out = window(rect, area, &[], &[other], max_cover);
            assert_eq!(out == rect, max_cover >= 50);
            assert!(!overlaps(out, other, max_cover));
        }
    }

    #[test]
    fn independent_hint_yields_to_a_fixed_group() {
        let area = Rect::new(0, 0, 100, 80);
        let fixed = Label {
            rect: Rect::new(10, 10, 20, 20),
            target: Some(Point::new(70, 60)),
            bounds: area,
            fixed: true,
        };
        let movable = Label {
            fixed: false,
            ..fixed
        };
        for labels in [[fixed, movable], [movable, fixed]] {
            let out = resolve(&labels, &Space::rectangles(area, &[]), 50);
            let fixed_index = usize::from(!labels[0].fixed);
            assert_eq!(out[fixed_index], fixed.rect);
            assert_ne!(out[1 - fixed_index], movable.rect);
            assert!(!overlaps(out[0], out[1], 50));
        }
    }

    #[test]
    fn a_trapped_later_label_can_be_cleared_by_moving_the_earlier_one() {
        let area = Rect::new(0, 0, 100, 80);
        let labels = [
            Label {
                fixed: false,
                rect: Rect::new(40, 20, 24, 19),
                target: Some(Point::new(90, 70)),
                bounds: area,
            },
            Label {
                fixed: false,
                rect: Rect::new(40, 30, 24, 19),
                target: Some(Point::new(55, 45)),
                bounds: Rect::new(40, 30, 24, 19),
            },
        ];
        let out = resolve(&labels, &Space::rectangles(area, &[]), 0);
        assert!(!touches(out[0], out[1]));
        assert_eq!(out[1], labels[1].rect);
    }

    #[test]
    fn dense_blocked_layout_keeps_targets_and_reports_cost() {
        let area = Rect::new(0, 0, 800, 400);
        let labels: Vec<_> = (0..1000)
            .map(|i| Label {
                fixed: false,
                rect: Rect::new(i % 50 * 16, i / 50 * 16, 24, 19),
                target: Some(Point::new(i % 50 * 16 + 4, i / 50 * 16 + 4)),
                bounds: area,
            })
            .collect();
        let controls: Vec<_> = (0..1250)
            .map(|i| Rect::new(i % 50 * 16 + 3, i / 50 * 16 + 3, 9, 9))
            .collect();
        let space = Space::rectangles(area, &controls);
        let start = std::time::Instant::now();
        let out = resolve(&labels, &space, 0);
        eprintln!(
            "dense blocked placement: {:.2}ms",
            start.elapsed().as_secs_f64() * 1000.0
        );
        assert_eq!(out, labels.iter().map(|l| l.rect).collect::<Vec<_>>());
    }

    #[test]
    fn sidebar_row_and_close_keep_distinct_labels_and_targets() {
        let area = Rect::new(0, 0, 300, 600);
        let ink = [Rect::new(30, 180, 160, 15), Rect::new(246, 180, 26, 26)];
        let labels = [
            Label {
                fixed: false,
                rect: Rect::new(252, 192, 24, 19),
                target: Some(Point::new(148, 193)),
                bounds: area,
            },
            Label {
                fixed: false,
                rect: Rect::new(252, 190, 23, 19),
                target: Some(Point::new(259, 193)),
                bounds: area,
            },
            Label {
                fixed: false,
                rect: Rect::new(252, 220, 23, 19),
                target: Some(Point::new(259, 222)),
                bounds: area,
            },
        ];
        let space = Space::rectangles(area, &ink);
        let out = resolve(&labels, &space, 0);
        assert_eq!(out[0], labels[0].rect);
        assert_ne!(out[1], labels[1].rect);
        assert_eq!(out[2], labels[2].rect);
        assert_eq!(space.ink(expand(out[1], 2)), 0);
        for (i, &a) in out.iter().enumerate() {
            for &b in &out[i + 1..] {
                assert!(!overlaps(a, b, 0));
            }
        }
        assert_eq!(out, resolve(&labels, &space, 0));
    }

    #[test]
    fn no_clear_gap_never_moves_a_label_onto_content() {
        let area = Rect::new(-200, -100, 100, 80);
        let labels = [Label {
            fixed: false,
            rect: Rect::new(-180, -80, 24, 19),
            target: Some(Point::new(-170, -70)),
            bounds: area,
        }; 2];
        assert_eq!(
            resolve(&labels, &Space::rectangles(area, &[area]), 0),
            vec![labels[0].rect; 2]
        );
    }
}

#[cfg(test)]
mod collision_tests {
    use super::*;
    use crate::{
        overlay::draw::{Painter, tag_box},
        style::{Info, Marks},
    };

    const AREA: Rect = Rect::new(0, 0, 400, 300);
    const BUTTON: Rect = Rect::new(100, 100, 60, 20);

    /// A painter over `AREA`, with fixed label dimensions for the collision fixtures.
    fn among(controls: &[Rect]) -> Painter {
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
    fn auto(painter: &mut Painter, control: Rect, text: &str) -> (Rect, bool) {
        let tag = auto_tag(control, text);
        let frame = Frame {
            tags: vec![tag],
            ..Frame::default()
        };
        let arranged = painter.arrange(&frame, (400.0, 300.0));
        let placed = &arranged.tags[0];
        let wh = painter.tag_size(text);
        let rect = tag_box(placed.at, placed.position, wh, (400.0, 300.0));
        (rect, !arranged.arrows.is_empty())
    }

    fn auto_tag(control: Rect, text: &str) -> Tag {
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
        let area = Rect::new(0, 0, 400, 300);
        let close = Rect::new(350, 5, 40, 25);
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
            tag_box(
                tag.at,
                tag.position,
                painter.tag_size(&tag.text),
                (400.0, 300.0),
            )
        };
        let (window_box, control_box) = (rect(&placed.tags[0]), rect(&placed.tags[1]));
        assert!(!touches(window_box, control_box));
        assert!(!touches(window_box, close));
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
    fn on(side: Side, control: Rect, text: &str) -> Rect {
        let (at, position) = side.anchor(control);
        let wh = among(&[]).tag_size(text);
        tag_box(at, position, wh, (400.0, 300.0))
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
        let rect = tag_box(
            arranged.tags[0].at,
            Position::TopLeft,
            painter.tag_size("EA"),
            (400.0, 300.0),
        );
        assert_eq!(rect.right(), BUTTON.x - BESIDE);
        assert_eq!(rect.center().y, BUTTON.center().y);
        assert_eq!(arranged.tags[0].target, Some(Point::new(155, 115)));
    }

    #[test]
    fn a_boxed_in_shared_row_stays_centered_inside_its_targets() {
        let controls = [Rect::new(60, 120, 24, 20), Rect::new(180, 120, 24, 20)];
        let mut painter = among(&controls);
        // Other controls surround both centers, blocking every side.
        painter
            .placer
            .controls
            .extend(controls.iter().flat_map(|r| {
                let p = r.center();
                [
                    Rect::new(r.x - 29, p.y - 10, 26, 20),
                    Rect::new(r.right() + 3, p.y - 10, 26, 20),
                    Rect::new(p.x - 13, r.y - 23, 26, 20),
                    Rect::new(p.x - 13, r.bottom() + 3, 26, 20),
                ]
            }));
        let frame = Frame {
            tags: controls.iter().map(|&r| auto_tag(r, "EA")).collect(),
            ..Frame::default()
        };
        let arranged = painter.arrange(&frame, (400.0, 300.0));
        for (tag, control) in arranged.tags.iter().zip(controls) {
            let rect = tag_box(
                tag.at,
                Position::TopLeft,
                painter.tag_size("EA"),
                (400.0, 300.0),
            );
            assert_eq!(rect.center(), control.center());
        }
    }

    #[test]
    fn independent_hints_keep_tolerated_overlap_and_move_above_the_limit() {
        for max_cover in [0, 50, 100] {
            let mut painter = among(&[]);
            painter.placer.max_cover = max_cover;
            let size = painter.tag_size("EA");
            let width = tag_box(
                Point::new(100, 100),
                Position::TopLeft,
                size,
                (400.0, 300.0),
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
                .map(|tag| tag_box(tag.at, tag.position, size, (400.0, 300.0)))
                .collect();
            assert!(!overlaps(boxes[0], boxes[1], max_cover));
        }
    }

    #[test]
    fn shared_page_header_moves_below_browser_hints_before_the_visual_shift() {
        let screen = Rect::new(0, 0, 2560, 1440);
        let window = Rect::new(8, 38, 2095, 1394);
        let controls = [
            Rect::new(1950, 46, 20, 20),
            Rect::new(1970, 46, 20, 20),
            Rect::new(1999, 38, 32, 36),
            Rect::new(2033, 42, 32, 28),
            Rect::new(2067, 38, 36, 36),
            Rect::new(1922, 82, 103, 40), // Create
            Rect::new(2033, 85, 54, 34),  // Account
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
                [Rect::new(100, 80, 2, 12), Rect::new(100, 96, 2, 12)],
                Side::Left,
            ),
            (
                [Rect::new(100, 80, 2, 12), Rect::new(116, 80, 2, 12)],
                Side::Above,
            ),
        ] {
            let mut painter = among(&controls);
            painter.placer.max_cover = 0;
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
        let left = Rect::new(80, 109, 1, 2);
        let below = Rect::new(129, 133, 2, 1);
        let above = Rect::new(129, 85, 2, 1);
        // A list round the button is no neighbour.
        let around = Rect::new(50, 50, 200, 200);
        for (others, side) in [
            (vec![around], Side::Left),
            (vec![left], Side::Below),
            (vec![left, below], Side::Above),
            (vec![left, below, above], Side::Right),
            (
                vec![left, below, above, Rect::new(177, 109, 1, 2)],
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
            Rect::new(80, 109, 1, 2),
            Rect::new(129, 133, 2, 1),
            Rect::new(129, 85, 2, 1),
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
                        Rect::new(if near { 50 } else { 320 }, 60 + i * 60, 24, 20)
                    } else {
                        Rect::new(90 + i * 70, if near { 40 } else { 240 }, 24, 20)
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
                let wh = painter.tag_size(&tag.text);
                let rect = tag_box(tag.at, tag.position, wh, (400.0, 300.0));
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
            let column: Vec<_> = (0..3).map(|i| Rect::new(x, 60 + i * 24, 16, 16)).collect();
            let labels: Vec<_> = column
                .iter()
                .map(|c| Rect::new(label_x, c.y + 2, 46, 12))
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
            Rect::new(100, 60, 24, 20),
            Rect::new(100, 120, 24, 20),
            Rect::new(100, 180, 24, 20),
        ];
        let blockers = [Rect::new(65, 60, 34, 20), Rect::new(65, 120, 34, 20)];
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
            Rect::new(300, 60, 24, 20),
            Rect::new(302, 120, 40, 20),
            Rect::new(301, 180, 60, 20),
        ];
        let scattered = [
            Rect::new(280, 40, 24, 20),
            Rect::new(330, 110, 24, 20),
            Rect::new(250, 220, 24, 20),
        ];
        let windows = [Rect::new(90, 40, 24, 20), Rect::new(230, 40, 24, 20)];
        for (controls, regions, side) in [
            (column.as_slice(), vec![AREA], Side::Right),
            (scattered.as_slice(), vec![AREA], Side::Left),
            (
                windows.as_slice(),
                vec![Rect::new(0, 0, 200, 300), Rect::new(200, 0, 200, 300)],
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
                let expected = tag_box(at, position, painter.tag_size("EA"), (400.0, 300.0));
                assert_eq!(tag.at, expected.origin());
            }
        }
    }

    #[test]
    fn auto_rows_are_not_split_by_chance_columns() {
        // Vial's tab words and layer digits, as the pixel detector found
        // them, and a speck far below that ends where "Matrix tester" does.
        let tabs = [
            Rect::new(20, 104, 48, 16),
            Rect::new(91, 104, 40, 16),
            Rect::new(154, 103, 44, 14),
            Rect::new(221, 103, 48, 18),
            Rect::new(291, 103, 62, 14),
            Rect::new(376, 103, 49, 13),
            Rect::new(448, 104, 82, 16),
            Rect::new(552, 104, 86, 16),
            Rect::new(660, 104, 79, 16),
            Rect::new(762, 103, 73, 14),
        ];
        let digits = [
            Rect::new(61, 140, 9, 14),
            Rect::new(93, 140, 9, 13),
            Rect::new(125, 140, 9, 13),
            Rect::new(157, 139, 9, 14),
            Rect::new(189, 140, 9, 13),
            Rect::new(221, 139, 9, 14),
        ];
        let speck = Rect::new(820, 991, 12, 13);
        let area = Rect::new(0, 0, 2560, 1440);
        let controls = [tabs.as_slice(), &digits, &[speck]].concat();
        let mut painter = among(&controls);
        painter.set_space(area, &[], vec![(area, area)], controls.clone());
        let frame = Frame {
            tags: controls.iter().map(|&r| auto_tag(r, "EA")).collect(),
            ..Frame::default()
        };
        painter.arrange(&frame, (2560.0, 1440.0));
        let side = |i: usize| painter.placer.sides[&frame.tags[i].placement_key().unwrap()];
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
        let icons: Vec<_> = (0..6).map(|k| Rect::new(20 + 29 * k, 79, 28, 28)).collect();
        let tabs: Vec<_> = (0..8)
            .map(|k| Rect::new(24, 121 + 29 * k, 270, 29))
            .collect();
        let header = [
            Rect::new(635, 101, 20, 50),
            Rect::new(655, 101, 658, 50),
            Rect::new(1313, 101, 48, 50),
            Rect::new(1366, 101, 40, 50),
            Rect::new(1406, 101, 40, 50),
            Rect::new(1450, 101, 44, 50),
        ];
        let results = [
            Rect::new(654, 394, 652, 28),
            Rect::new(654, 548, 124, 20),
            Rect::new(654, 679, 196, 22),
            Rect::new(654, 755, 652, 50),
            Rect::new(654, 874, 579, 46),
            Rect::new(654, 980, 70, 22),
            Rect::new(654, 1009, 342, 18),
            Rect::new(654, 1031, 321, 18),
        ];
        let area = Rect::new(0, 0, 2560, 1440);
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
            let first = painter.placer.sides[&key(members.start)];
            assert!(
                members
                    .clone()
                    .all(|i| painter.placer.shared.contains(&key(i))
                        && painter.placer.sides[&key(i)] == first),
                "{line} split"
            );
        }
    }

    #[test]
    fn auto_checks_clearance_after_applying_the_offset() {
        let blocker = Rect::new(98, 108, 1, 4);
        let mut painter = among(&[BUTTON, blocker]);
        painter.placer.offset = [8, 0];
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
        let screen = Rect::new(0, 0, 2560, 1440);
        let bar = Rect::new(0, 0, 2560, 38);
        let controls = [
            Rect::new(10, 4, 20, 30),
            Rect::new(30, 4, 20, 30),
            Rect::new(50, 4, 20, 30),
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
        let wh = painter.tag_size("EA");
        for (tag, control) in arranged.tags.iter().zip(controls) {
            let rect = tag_box(tag.at, tag.position, wh, (2560.0, 1440.0));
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
        let bar = Rect::new(0, 0, 400, 38);
        let media = Rect::new(180, 0, 38, 38);
        let mut painter = among(&[media]);
        painter.placer.regions = vec![label_region(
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
        let bar = Rect::new(0, 0, 400, 38);
        let controls = [Rect::new(23, 4, 13, 30), Rect::new(40, 4, 13, 30)];
        let toolbar = Rect::new(8, 38, 100, 36);
        let frame = Frame {
            tags: controls.iter().map(|&r| auto_tag(r, "EA")).collect(),
            ..Frame::default()
        };
        for max_cover in [0, 50, 100] {
            let mut painter = among(&[controls.as_slice(), &[toolbar]].concat());
            painter.placer.max_cover = max_cover;
            painter.placer.regions = vec![label_region(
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
            painter.placer.max_cover = max_cover;
            let (got, _) = auto(&mut painter, BUTTON, "EA");
            assert_eq!(got == neighbour, max_cover == 100);
        }
    }

    #[test]
    fn neighbouring_targets_allow_configured_coverage_but_not_more() {
        let control = Rect::new(10, 10, 20, 20);
        let neighbour = Rect::new(40, 10, 20, 20);
        for max_cover in [0, 25, 50, 100] {
            let around = Around {
                controls: &[control, neighbour],
                tags: &[],
                bounds: AREA,
                max_cover,
            };
            for width in 1..=20 {
                assert_eq!(
                    around.clear(Rect::new(40, 10, width, 20), control),
                    width * 5 <= i32::from(max_cover),
                    "{width}/20 covered with max_cover = {max_cover}"
                );
            }
        }
    }

    #[test]
    fn shared_toolbar_hints_limit_overlap_with_bar_labels() {
        let bar = Rect::new(0, 0, 400, 38);
        let window = Rect::new(8, 38, 392, 262);
        let controls = [
            Rect::new(23, 4, 13, 30),
            Rect::new(95, 4, 14, 30),
            Rect::new(49, 46, 20, 20),
            Rect::new(49, 79, 28, 28),
        ];
        let mut painter = among(&controls);
        painter.placer.regions = vec![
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
                tag_box(
                    tag.at,
                    tag.position,
                    painter.tag_size(&tag.text),
                    (400.0, 300.0),
                )
            })
            .collect();
        for (i, &rect) in boxes.iter().enumerate() {
            assert!(boxes[i + 1..].iter().all(|&other| !overlaps(
                rect,
                other,
                painter.placer.max_cover
            )));
        }
    }

    #[test]
    fn auto_slightly_overlapping_hit_boxes_still_share_a_row() {
        let controls = [
            Rect::new(90, 240, 31, 30),
            Rect::new(120, 240, 31, 30),
            Rect::new(150, 240, 31, 30),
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
        let edge = Rect::new(3, 100, 34, 20);
        let (got, _) = auto(&mut among(&[edge]), edge, "EA");
        assert_eq!(got, on(Side::Below, edge, "EA"));
        // Room on the left for one letter, not two: the tag goes under, and
        // stays there as typing shortens it.
        let one = among(&[]).tag_size("A").0;
        let two = among(&[]).tag_size("EA").0;
        #[allow(clippy::cast_possible_truncation)]
        let gap = f32::midpoint(one, two) as i32 + BESIDE;
        let neighbour = Rect::new(BUTTON.x - gap - 2, 100, 2, 20);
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
        let mut pixmap = tiny_skia::Pixmap::new(300, 600).unwrap();
        painter.set_space(
            Rect::new(0, 0, 300, 600),
            &[Rect::new(30, 180, 160, 15), Rect::new(246, 180, 26, 26)],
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
            .map(|t| tag_box(t.at, t.position, painter.tag_size(&t.text), (300.0, 600.0)))
            .collect();
        assert!(
            boxes[0].intersect(boxes[1]).is_none(),
            "sidebar row and close must have readable labels"
        );
        assert_eq!(arranged.arrows.len(), 1);
        assert_eq!(arranged.arrows[0].at, Point::new(259, 193));
        assert_eq!(painter.placer.space.as_ref().unwrap().ink(boxes[1]), 0);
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

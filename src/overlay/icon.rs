//! The legend's icons: small line drawings on a [`GRID`]-unit square,
//! stroked [`LINE`] units wide and filled in their line's colour, as a
//! menu draws its symbols beside its items.

use tiny_skia::{Path, PathBuilder};

use crate::{action::Action, style::Icon};

/// The square an icon is drawn in, in its own units.
pub const GRID: f32 = 16.0;
/// How wide its lines are, in the same units: about a bold letter's stem.
pub const LINE: f32 = 1.6;

/// One part of an icon: a line stroked [`LINE`] wide with round ends, or a
/// shape filled even-odd, so an inner ring cuts a hole.
pub enum Ink {
    Line(Path),
    Fill(Path),
}

/// The parts of `icon`, on the [`GRID`].
pub fn draw(icon: Icon) -> Vec<Ink> {
    match icon {
        Icon::Action(action) => match action {
            Action::Left => mouse(Button::Left),
            Action::Right => mouse(Button::Right),
            Action::Middle => mouse(Button::Wheel),
            Action::Double => double(),
            Action::Hover => vec![Ink::Line(pointer((4.5, 2.0), 1.0))],
            Action::Back => lines(&[&[(10.0, 3.0), (5.0, 8.0), (10.0, 13.0)]]),
            Action::Forward => lines(&[&[(6.0, 3.0), (11.0, 8.0), (6.0, 13.0)]]),
            Action::ScrollUp => lines(&[
                &[(8.0, 14.0), (8.0, 2.5)],
                &[(3.5, 7.0), (8.0, 2.5), (12.5, 7.0)],
            ]),
            Action::ScrollDown => lines(&[
                &[(8.0, 2.0), (8.0, 13.5)],
                &[(3.5, 9.0), (8.0, 13.5), (12.5, 9.0)],
            ]),
            Action::Hold => hold(),
        },
        Icon::Repeat => repeat(),
        Icon::Pointer => at_pointer(),
        Icon::Move => four_ways(),
        Icon::Next => lines(&[
            &[(1.5, 8.0), (11.0, 8.0)],
            &[(7.0, 4.0), (11.0, 8.0), (7.0, 12.0)],
            &[(14.0, 3.0), (14.0, 13.0)],
        ]),
        Icon::Peek => eye(),
        Icon::Settings => vec![Ink::Fill(gear())],
        Icon::Close => lines(&[&[(3.5, 3.5), (12.5, 12.5)], &[(12.5, 3.5), (3.5, 12.5)]]),
    }
}

/// Open polylines, one per list of points.
fn lines(polylines: &[&[(f32, f32)]]) -> Vec<Ink> {
    polylines
        .iter()
        .filter_map(|points| {
            let mut path = PathBuilder::new();
            let (first, rest) = points.split_first()?;
            path.move_to(first.0, first.1);
            for &(x, y) in rest {
                path.line_to(x, y);
            }
            path.finish().map(Ink::Line)
        })
        .collect()
}

/// The point `r` from `(cx, cy)` at `degrees`, clockwise from the right,
/// as y grows downwards.
fn at((cx, cy): (f32, f32), r: f32, degrees: f32) -> (f32, f32) {
    let a = degrees.to_radians();
    (cx + r * a.cos(), cy + r * a.sin())
}

/// A circular arc on from where `path` is, at `from` degrees around
/// `centre`, to `to`, in cubic pieces of at most a quarter turn.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn arc(path: &mut PathBuilder, centre: (f32, f32), r: f32, from: f32, to: f32) {
    let pieces = ((to - from).abs() / 90.0).ceil().max(1.0) as usize;
    let step = (to - from) / pieces as f32;
    for i in 0..pieces {
        let (a, b) = (from + step * i as f32, from + step * (i + 1) as f32);
        // How far each control point sits along the tangent.
        let k = 4.0 / 3.0 * (step.to_radians() / 4.0).tan() * r;
        let (ra, rb) = (a.to_radians(), b.to_radians());
        let (x0, y0) = at(centre, r, a);
        let (x3, y3) = at(centre, r, b);
        path.cubic_to(
            x0 - k * ra.sin(),
            y0 + k * ra.cos(),
            x3 + k * rb.sin(),
            y3 - k * rb.cos(),
            x3,
            y3,
        );
    }
}

/// Which part of a mouse is lit.
#[derive(Clone, Copy)]
enum Button {
    Left,
    Right,
    Wheel,
}

/// A mouse `width` wide, its left edge at `left` and top at `top`: a
/// capsule cut across under its buttons, `button` filled.
fn mouse_at(left: f32, top: f32, width: f32, height: f32, button: Button) -> Vec<Ink> {
    let r = width / 2.0;
    let (middle, split) = (left + r, top + height * 0.42);
    let right = left + width;
    let mut body = PathBuilder::new();
    body.move_to(left, top + r);
    arc(&mut body, (middle, top + r), r, 180.0, 360.0);
    body.line_to(right, top + height - r);
    arc(&mut body, (middle, top + height - r), r, 0.0, 180.0);
    body.close();
    let mut parts: Vec<Ink> = body.finish().map(Ink::Line).into_iter().collect();
    parts.extend(lines(&[&[(left, split), (right, split)]]));
    let lit = match button {
        Button::Wheel => {
            let wheel = tiny_skia::Rect::from_xywh(middle - 0.9, top + 1.8, 1.8, split - top - 3.4);
            wheel.map(PathBuilder::from_rect)
        }
        Button::Left | Button::Right => {
            parts.extend(lines(&[&[(middle, top), (middle, split)]]));
            let (edge, from, to) = match button {
                Button::Left => (left, 180.0, 270.0),
                _ => (right, 360.0, 270.0),
            };
            let mut key = PathBuilder::new();
            key.move_to(middle, split);
            key.line_to(edge, split);
            key.line_to(edge, top + r);
            arc(&mut key, (middle, top + r), r, from, to);
            key.close();
            key.finish()
        }
    };
    parts.extend(lit.map(Ink::Fill));
    parts
}

fn mouse(button: Button) -> Vec<Ink> {
    mouse_at(4.0, 1.5, 8.0, 13.0, button)
}

/// A mouse with its left button lit and two ripples off that button.
fn double() -> Vec<Ink> {
    let mut parts = mouse_at(6.0, 2.5, 7.0, 12.0, Button::Left);
    for r in [2.6, 5.0] {
        let centre = (6.2, 6.0);
        let mut ripple = PathBuilder::new();
        let (x, y) = at(centre, r, 195.0);
        ripple.move_to(x, y);
        arc(&mut ripple, centre, r, 195.0, 255.0);
        parts.extend(ripple.finish().map(Ink::Line));
    }
    parts
}

/// The pointer's outline, its tip at `tip`, `scale` times full size.
fn pointer(tip: (f32, f32), scale: f32) -> Path {
    const OUTLINE: [(f32, f32); 7] = [
        (0.0, 0.0),
        (0.0, 11.0),
        (2.8, 8.4),
        (4.7, 12.4),
        (6.4, 11.6),
        (4.5, 7.7),
        (8.3, 7.6),
    ];
    let mut path = PathBuilder::new();
    for (i, (x, y)) in OUTLINE.into_iter().enumerate() {
        let (x, y) = (tip.0 + x * scale, tip.1 + y * scale);
        if i == 0 {
            path.move_to(x, y);
        } else {
            path.line_to(x, y);
        }
    }
    path.close();
    path.finish().expect("a closed outline")
}

/// The pointer with rays off its tip: acting where it is.
fn at_pointer() -> Vec<Ink> {
    let tip = (6.5, 4.5);
    let mut parts = vec![Ink::Line(pointer(tip, 0.85))];
    for degrees in [180.0, 225.0, 270.0] {
        let (a, b) = (at(tip, 1.8, degrees), at(tip, 3.5, degrees));
        parts.extend(lines(&[&[a, b]]));
    }
    parts
}

/// The pointer with a dashed trail behind it: held and dragged.
fn hold() -> Vec<Ink> {
    let mut parts = vec![Ink::Line(pointer((6.5, 4.5), 0.85))];
    parts.extend(lines(&[
        &[(1.5, 1.0), (2.5, 1.7)],
        &[(3.9, 2.7), (4.9, 3.4)],
    ]));
    parts
}

/// A circle nearly closed, its arrowhead at the top pointing on.
fn repeat() -> Vec<Ink> {
    let (centre, r) = ((8.0, 8.5), 5.5);
    let mut circle = PathBuilder::new();
    let (x, y) = at(centre, r, -20.0);
    circle.move_to(x, y);
    arc(&mut circle, centre, r, -20.0, 270.0);
    let mut parts: Vec<Ink> = circle.finish().map(Ink::Line).into_iter().collect();
    parts.extend(lines(&[&[(5.6, 0.9), (8.0, 3.0), (5.6, 5.1)]]));
    parts
}

/// Arrows out four ways from the middle.
fn four_ways() -> Vec<Ink> {
    lines(&[
        &[(8.0, 1.5), (8.0, 14.5)],
        &[(1.5, 8.0), (14.5, 8.0)],
        &[(5.8, 3.7), (8.0, 1.5), (10.2, 3.7)],
        &[(5.8, 12.3), (8.0, 14.5), (10.2, 12.3)],
        &[(3.7, 5.8), (1.5, 8.0), (3.7, 10.2)],
        &[(12.3, 5.8), (14.5, 8.0), (12.3, 10.2)],
    ])
}

/// An almond with its pupil filled.
fn eye() -> Vec<Ink> {
    let mut lids = PathBuilder::new();
    lids.move_to(1.0, 8.0);
    lids.quad_to(8.0, 0.5, 15.0, 8.0);
    lids.quad_to(8.0, 15.5, 1.0, 8.0);
    lids.close();
    let mut parts: Vec<Ink> = lids.finish().map(Ink::Line).into_iter().collect();
    parts.extend(PathBuilder::from_circle(8.0, 8.0, 2.5).map(Ink::Fill));
    parts
}

/// Eight teeth round a ring with a hole through it.
fn gear() -> Path {
    const TEETH: usize = 8;
    let centre = (8.0, 8.0);
    let mut path = PathBuilder::new();
    #[allow(clippy::cast_precision_loss)]
    for i in 0..TEETH {
        let a = 360.0 / TEETH as f32 * i as f32;
        let points = [
            (5.2, a - 15.0),
            (7.2, a - 9.0),
            (7.2, a + 9.0),
            (5.2, a + 15.0),
        ];
        for (j, (r, degrees)) in points.into_iter().enumerate() {
            let (x, y) = at(centre, r, degrees);
            if i == 0 && j == 0 {
                path.move_to(x, y);
            } else {
                path.line_to(x, y);
            }
        }
    }
    path.close();
    path.push_circle(centre.0, centre.1, 2.3);
    path.finish().expect("a closed gear")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_stays_on_its_grid() {
        let icons = Action::ALL.into_iter().map(Icon::Action).chain([
            Icon::Repeat,
            Icon::Pointer,
            Icon::Move,
            Icon::Next,
            Icon::Peek,
            Icon::Settings,
            Icon::Close,
        ]);
        for icon in icons {
            let parts = draw(icon);
            assert!(!parts.is_empty(), "{icon:?}");
            for part in parts {
                let (Ink::Line(path) | Ink::Fill(path)) = part;
                let b = path.compute_tight_bounds().unwrap();
                let grow = LINE / 2.0;
                assert!(
                    b.left() - grow >= 0.0
                        && b.top() - grow >= 0.0
                        && b.right() + grow <= GRID
                        && b.bottom() + grow <= GRID,
                    "{icon:?}: {b:?}"
                );
            }
        }
    }

    #[test]
    fn a_quarter_arc_ends_where_it_should() {
        let mut path = PathBuilder::new();
        path.move_to(10.0, 5.0);
        arc(&mut path, (5.0, 5.0), 5.0, 0.0, 90.0);
        let end = path.last_point().unwrap();
        assert!(
            (end.x - 5.0).abs() < 1e-4 && (end.y - 10.0).abs() < 1e-4,
            "{end:?}"
        );
    }
}

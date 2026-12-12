//! The icons of the legend and the input box's token: Phosphor's bold
//! set, from `assets/icons` (MIT, its licence beside them), and a held
//! drag's hand in its regular weight. Each is one
//! path on a [`GRID`]-unit square, filled nonzero in its line's colour.

use svgtypes::{SimplePathSegment as Segment, SimplifyingPathParser};
use tiny_skia::{Path, PathBuilder};

use crate::{action::Action, style::Icon};

/// The square an icon is drawn on, in its own units.
pub const GRID: f32 = 256.0;

/// The outline of `icon`, on the [`GRID`].
pub fn path(icon: Icon) -> Option<Path> {
    parse(svg(icon))
}

fn svg(icon: Icon) -> &'static str {
    macro_rules! file {
        ($name:literal) => {
            include_str!(concat!("../../assets/icons/", $name, ".svg"))
        };
    }
    match icon {
        Icon::Action(action) => match action {
            Action::Left => file!("mouse-left-click"),
            Action::Right => file!("mouse-right-click"),
            Action::Middle => file!("mouse-middle-click"),
            Action::Double => file!("number-circle-two"),
            Action::Triple => file!("number-circle-three"),
            Action::Hover => file!("hand-pointing"),
            Action::Back => file!("caret-left"),
            Action::Forward => file!("caret-right"),
            Action::ScrollUp => file!("arrow-up"),
            Action::ScrollDown => file!("arrow-down"),
            Action::Drag => file!("hand-grabbing"),
        },
        Icon::Repeat => file!("arrow-clockwise"),
        Icon::Pointer => file!("cursor-click"),
        Icon::Move => file!("arrows-out-cardinal"),
        Icon::Next => file!("arrow-line-right"),
        Icon::Peek => file!("eye"),
        Icon::All => file!("text-aa"),
        Icon::Lines => file!("text-align-left"),
        Icon::Extend => file!("arrows-down-up"),
        Icon::Settings => file!("gear-six"),
        Icon::Close => file!("x"),
        Icon::Grab => file!("hand-grabbing-regular"),
    }
}

/// The data of `svg`'s one `<path>`, as a tiny-skia path: arcs and
/// relative steps come out as absolute lines and curves.
#[allow(clippy::cast_possible_truncation)] // a 256-unit grid
fn parse(svg: &str) -> Option<Path> {
    let (_, rest) = svg.split_once(" d=\"")?;
    let (data, _) = rest.split_once('"')?;
    let mut path = PathBuilder::new();
    for segment in SimplifyingPathParser::from(data) {
        match segment.ok()? {
            Segment::MoveTo { x, y } => path.move_to(x as f32, y as f32),
            Segment::LineTo { x, y } => path.line_to(x as f32, y as f32),
            Segment::Quadratic { x1, y1, x, y } => {
                path.quad_to(x1 as f32, y1 as f32, x as f32, y as f32);
            }
            Segment::CurveTo {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => path.cubic_to(
                x1 as f32, y1 as f32, x2 as f32, y2 as f32, x as f32, y as f32,
            ),
            Segment::ClosePath => path.close(),
        }
    }
    path.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_reads_and_stays_on_its_grid() {
        let icons = Action::ALL.into_iter().map(Icon::Action).chain([
            Icon::Repeat,
            Icon::Pointer,
            Icon::Move,
            Icon::Next,
            Icon::Peek,
            Icon::All,
            Icon::Lines,
            Icon::Extend,
            Icon::Settings,
            Icon::Close,
            Icon::Grab,
        ]);
        for icon in icons {
            let b = path(icon)
                .and_then(|p| p.compute_tight_bounds())
                .unwrap_or_else(|| panic!("{icon:?} doesn't read"));
            // Some touch an edge, give or take rounding.
            let (low, high) = (-0.01, GRID + 0.01);
            assert!(
                b.left() >= low && b.top() >= low && b.right() <= high && b.bottom() <= high,
                "{icon:?}: {b:?}"
            );
        }
    }
}

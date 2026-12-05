//! How a tag looks: the `[hints]` table.
//!
//! Every field has a default that looks fine untouched, so the file only
//! holds what you change. Opacity is each colour's alpha: a translucent
//! background with solid text is `background = "#1e1e2ef0"`.

use std::{fmt, time::Duration};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::geometry::{Point, Rect};

/// A colour from `#RGB`, `#RGBA`, `#RRGGBB` or `#RRGGBBAA`.
///
/// `try_from = "String"` makes serde read a string and hand it to our
/// `TryFrom<String>`, so a bad colour fails while the file loads, with our
/// message, and no other code ever sees an unparsed colour. `into` does the
/// same backwards for printing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// This colour at opacity `a`.
    pub const fn alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    /// Whether dark text reads better on it than light: its perceived
    /// brightness is over half.
    fn light(self) -> bool {
        let [r, g, b] = [self.r, self.g, self.b].map(f32::from);
        0.2126 * r + 0.7152 * g + 0.0722 * b > 127.5
    }
}

/// Find mode's colour, `[words] color`: the matches, the words' first
/// letters and the input box's mode dot. The colours come from one
/// dark-mode palette, so they sit together: mint here, yellow for hints, red
/// for what went wrong.
pub const FIND: Color = Color::rgba(0x66, 0xd4, 0xcf, 0xff);

/// Hint mode's colour, `[hints] color`: the tags and the input box's mode dot.
pub const HINT: Color = Color::rgba(0xff, 0xd6, 0x0a, 0xff);

/// Letters on a light tag: near black, softer than pure black.
const INK: Color = Color::rgba(0x1d, 0x1d, 0x1f, 0xff);
/// Letters on a dark tag, and what's typed in the input box.
const PAPER: Color = Color::rgba(0xf5, 0xf5, 0xf7, 0xff);
/// Secondary text in the input box: a placeholder, a count.
const SECONDARY: Color = Color::rgba(0xeb, 0xeb, 0xf5, 0x99);

impl TryFrom<String> for Color {
    type Error = String;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        let bad = || format!("{text:?} isn't a colour: write #RGB, #RGBA, #RRGGBB or #RRGGBBAA");
        let hex = text.strip_prefix('#').ok_or_else(bad)?;
        if !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(bad());
        }
        // A channel written with one digit is that digit twice: #f80 is #ff8800.
        let (digits, scale) = match hex.len() {
            3 | 4 => (1, 0x11),
            6 | 8 => (2, 1),
            _ => return Err(bad()),
        };
        let channel = |i: usize| {
            u8::from_str_radix(&hex[i * digits..(i + 1) * digits], 16)
                .map(|value| value * scale)
                .map_err(|_| bad())
        };
        let a = if hex.len() == 4 * digits {
            channel(3)?
        } else {
            0xff
        };
        Ok(Self::rgba(channel(0)?, channel(1)?, channel(2)?, a))
    }
}

impl From<Color> for String {
    fn from(c: Color) -> Self {
        c.to_string()
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "#{:02x}{:02x}{:02x}{:02x}",
            self.r, self.g, self.b, self.a
        )
    }
}

/// Where a tag sits on its target: `[hints] position`. The tag's own
/// matching point goes on the target's, so `BottomRight` puts the tag in
/// the box's bottom-right corner, inside it if it fits.
///
/// `Auto` starts as `Left`, at the box's start, then the overlay moves the
/// tag outside an edge, aligned to its centre: left, below, above, then right. Aligned rows
/// and columns share the side toward their screen edge, unless a column
/// has more text beside it on that side: then it takes the other; two blocked
/// members make the whole line try another side. Boxed in, it stays at
/// the centre. The input box has no `Auto`: nothing is beside it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Position {
    #[default]
    Auto,
    TopLeft,
    Top,
    TopRight,
    Left,
    Center,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

impl Position {
    /// How far across and down a box this point is, in halves: 0 is the
    /// left or top edge, 1 the middle, 2 the right or bottom edge.
    pub const fn halves(self) -> (i32, i32) {
        match self {
            Self::TopLeft => (0, 0),
            Self::Top => (1, 0),
            Self::TopRight => (2, 0),
            Self::Auto | Self::Left => (0, 1),
            Self::Center => (1, 1),
            Self::Right => (2, 1),
            Self::BottomLeft => (0, 2),
            Self::Bottom => (1, 2),
            Self::BottomRight => (2, 2),
        }
    }

    /// This point on `rect`.
    pub const fn on(self, rect: Rect) -> Point {
        let (across, down) = self.halves();
        Point::new(rect.x + rect.w * across / 2, rect.y + rect.h * down / 2)
    }

    /// As the config writes it: `"bottom-right"`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::TopLeft => "top-left",
            Self::Top => "top",
            Self::TopRight => "top-right",
            Self::Left => "left",
            Self::Center => "center",
            Self::Right => "right",
            Self::BottomLeft => "bottom-left",
            Self::Bottom => "bottom",
            Self::BottomRight => "bottom-right",
        }
    }
}

/// The farthest `[hints] offset` moves a tag, either way, in px.
const OFFSET: i32 = 500;

/// The direction from a gradient's first colour to its second. A drawing
/// primitive: the defaults use two, the renderer's tests every one.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Direction {
    Left,
    #[default]
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Direction {
    /// Start and end in fractions of the gradient's width and height.
    pub const fn ends(self) -> ((f32, f32), (f32, f32)) {
        match self {
            Self::Left => ((1.0, 0.0), (0.0, 0.0)),
            Self::Right => ((0.0, 0.0), (1.0, 0.0)),
            Self::Top => ((0.0, 1.0), (0.0, 0.0)),
            Self::Bottom => ((0.0, 0.0), (0.0, 1.0)),
            Self::TopLeft => ((1.0, 1.0), (0.0, 0.0)),
            Self::TopRight => ((0.0, 1.0), (1.0, 0.0)),
            Self::BottomLeft => ((1.0, 0.0), (0.0, 1.0)),
            Self::BottomRight => ((0.0, 0.0), (1.0, 1.0)),
        }
    }
}

/// The `[hints]` table. `#[serde(default)]` fills every missing field from
/// `Style::default()`, and `deny_unknown_fields` rejects `colour = ...`.
#[derive(Debug, Clone, PartialEq)]
pub struct Style {
    /// A fontconfig pattern, as `fc-match` takes it: `"Inter:bold"`.
    pub font: String,
    /// Text size in px.
    pub size: f32,
    pub text: Color,
    /// A second colour enables a gradient on hint letters.
    pub text_end: Option<Color>,
    pub text_direction: Direction,
    /// Letters already typed, a placeholder.
    pub dimmed: Color,
    /// An armed verb: its key in front of a tag's letters, its name or
    /// `drop` in the input box.
    pub verb: Color,
    pub background: Color,
    /// A second colour enables a gradient on hint backgrounds.
    pub background_end: Option<Color>,
    pub background_direction: Direction,
    pub border: Color,
    /// A soft shadow below the box; zero alpha disables it.
    pub shadow: Color,
    /// Shadow displacement, right then down, in logical pixels.
    pub shadow_offset: [i32; 2],
    /// Outward fade distance in logical pixels; zero gives a hard edge.
    pub shadow_size: f32,
    pub border_width: f32,
    pub radius: f32,
    /// Vertical, then horizontal, in px.
    pub padding: [f32; 2],
    pub position: Position,
    /// Maximum percentage of a neighbouring target or hint an automatic hint may cover.
    pub max_cover: u8,
    /// Moves every tag from its position, right then down, in px.
    pub offset: [i32; 2],
    /// The tiny arrow toward a tag's target.
    pub arrow: Arrow,
}

/// `letter` in upper case, as the tags show it, when that's one character
/// (`ß` upper is `SS`, which would make a tag longer than the keys that
/// type it).
pub fn upper(letter: char) -> char {
    let mut cased = letter.to_uppercase();
    match (cased.next(), cased.next()) {
        (Some(c), None) => c,
        _ => letter,
    }
}

/// A short arrow from a hint toward its target.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Arrow {
    pub color: Option<Color>,
    pub outline: Option<Color>,
    pub length: f32,
    pub outline_width: f32,
}

impl Default for Arrow {
    fn default() -> Self {
        Self {
            color: None,
            outline: None,
            length: 3.0,
            outline_width: 1.0,
        }
    }
}

impl Arrow {
    /// Unset colors follow the hint's background and border.
    pub fn colors(&self, style: &Style) -> (Color, Color) {
        (
            self.color.unwrap_or(style.background),
            self.outline.unwrap_or(style.border),
        )
    }
}

impl Default for Style {
    fn default() -> Self {
        Self {
            font: "sans-serif:bold".into(),
            size: 11.0,
            // The colours below come from `HINT`, through `tinted`.
            text: INK,
            text_end: None,
            text_direction: Direction::default(),
            dimmed: INK.alpha(0x66),
            verb: Color::rgba(0x9a, 0x34, 0x12, 0xff),
            background: HINT,
            background_end: None,
            background_direction: Direction::Bottom,
            border: HINT,
            // Close and dark: it lifts a tag off a light app and a dark one.
            shadow: Color::rgba(0, 0, 0, 0x55),
            shadow_offset: [0, 1],
            shadow_size: 2.0,
            border_width: 1.0,
            radius: 3.0,
            padding: [1.0, 3.0],
            position: Position::default(),
            max_cover: 50,
            offset: [0, 0],
            arrow: Arrow::default(),
        }
        .tinted(HINT)
    }
}

impl Style {
    /// Numbers serde can't check by type alone.
    pub fn validate(&self) -> Result<()> {
        if self.max_cover > 100 {
            bail!(
                "[hints] max_cover: {} percent is outside 0-100",
                self.max_cover
            );
        }
        self.validate_table("hints")
    }

    /// Tags in `accent`, `[hints] color`: filled flat with it, edged by a
    /// faint hairline, with near-black or white letters, whichever reads
    /// on it. Typed letters fade.
    pub fn tinted(self, accent: Color) -> Self {
        let (ink, edge) = if accent.light() {
            (INK, Color::rgba(0, 0, 0, 0x40))
        } else {
            (PAPER, Color::rgba(0xff, 0xff, 0xff, 0x40))
        };
        Self {
            background: accent,
            background_end: None,
            border: edge,
            text: ink,
            dimmed: ink.alpha(0x66),
            ..self
        }
    }

    /// Validate a tag or input style, naming the table that supplied it.
    pub fn validate_table(&self, table: &str) -> Result<()> {
        if !(4.0..=200.0).contains(&self.size) {
            bail!("[{table}] size: {} px is outside 4-200", self.size);
        }
        let lengths = [
            ("border_width", self.border_width),
            ("radius", self.radius),
            ("shadow_size", self.shadow_size),
            ("padding", self.padding[0]),
            ("padding", self.padding[1]),
        ];
        for (name, value) in lengths {
            if !(0.0..=100.0).contains(&value) {
                bail!("[{table}] {name}: {value} px is outside 0-100");
            }
        }
        for (name, offset) in [
            ("offset", self.offset),
            ("shadow_offset", self.shadow_offset),
        ] {
            for value in offset {
                if !(-OFFSET..=OFFSET).contains(&value) {
                    bail!("[{table}] {name}: {value} px is outside -{OFFSET} to {OFFSET}");
                }
            }
        }
        if self.font.trim().is_empty() {
            bail!("[{table}] font: empty");
        }
        Ok(())
    }
}

/// The input box, resolved from `[input]`: what's typed. An armed verb's
/// name, `drop` while a hold is down, the tag letters typed so far, and
/// text mode's query with its decorations, and its match count on the
/// right. `[messages]`'s messages get a box of their own beside it.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent settings
pub struct Input {
    /// Whether the overlay draws the box's first line. Hidden, it's still
    /// sent to a listener (`feed.rs`).
    pub visible: bool,
    /// Whether find mode's match count shows, right-aligned in the box.
    pub count: bool,
    /// Hide the first line after this much inactivity; zero keeps it visible.
    pub autohide: Duration,
    /// Whether typed tag letters show here, and leave the tags.
    pub hints: bool,
    pub style: Style,
}

impl Input {
    /// A neutral dark glass box at the bottom of the screen, in the hints'
    /// font: the colour belongs to the tags and the matches, and the box
    /// shows the mode only by its dot.
    pub fn new(tags: &Style) -> Self {
        Self {
            visible: true,
            count: true,
            hints: true,
            autohide: Duration::ZERO,
            style: Style {
                size: 18.0,
                text: PAPER,
                dimmed: SECONDARY,
                verb: Color::rgba(0xff, 0x9f, 0x0a, 0xff),
                background: Color::rgba(0x1c, 0x1c, 0x1e, 0xe0),
                border: Color::rgba(0xff, 0xff, 0xff, 0x1a),
                border_width: 1.0,
                shadow: Color::rgba(0, 0, 0, 0x59),
                shadow_offset: [0, 4],
                shadow_size: 9.0,
                radius: 12.0,
                padding: [6.0, 9.0],
                position: Position::Bottom,
                offset: [0, 0],
                ..tags.clone()
            },
        }
    }
}

/// What wayhint has to say, in a box over or under the input box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Notice {
    /// The windows are being read, and it's taking a while.
    Scanning,
    /// Nothing on the monitor has a tag.
    NoTargets,
    /// A key matched no tag, or a character no text, and was dropped.
    NoMatch,
    /// Every key and what it does.
    Help,
}

/// `[messages]`: which messages the input box's second line shows and in which colours.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent switches, as the file has them
pub struct Info {
    /// Whether the overlay draws the messages. Hidden, they're still
    /// sent to a listener (`feed.rs`).
    pub visible: bool,
    /// Message text size, independent of the typed input.
    pub size: f32,
    /// `scanning`, once a scan takes long enough to notice.
    pub scanning: bool,
    /// `no targets`, while nothing on the monitor has a tag.
    pub no_targets: bool,
    /// A key that matches no tag, or a character no text: the key is
    /// dropped, and the input box shows a red mark.
    pub no_match: bool,
}

impl Default for Info {
    /// Every message on.
    fn default() -> Self {
        Self {
            visible: true,
            size: 13.0,
            scanning: true,
            no_targets: true,
            no_match: true,
        }
    }
}

impl Info {
    /// What went wrong: the palette's red.
    const WRONG: Color = Color::rgba(0xff, 0x45, 0x3a, 0xff);

    /// A message's colour: what went wrong in red, the key list in the
    /// input box's text colour, and `scanning` as secondary text.
    pub const fn color(notice: Notice) -> Color {
        match notice {
            Notice::NoTargets | Notice::NoMatch => Self::WRONG,
            Notice::Help => PAPER,
            Notice::Scanning => SECONDARY,
        }
    }
}

/// How text mode marks a match: a translucent box over its text, which
/// shows through: one for every match, a stronger one for the selected
/// one (see [`Marks::tinted`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mark {
    pub background: Color,
    pub background_end: Option<Color>,
    pub background_direction: Direction,
    pub border: Color,
    pub border_width: f32,
    pub radius: f32,
    /// Vertical, then horizontal, in px, around the text's box.
    pub padding: [f32; 2],
}

/// Every match's mark, the current one's, and the words' first letters'.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Marks {
    pub all: Mark,
    pub current: Mark,
    pub starts: Starts,
}

impl Marks {
    /// Every mark in shades of `accent`, `[words] color`: a soft fill with
    /// no outline on every match; on the current one a stronger fill ringed
    /// in the accent itself, so the eye lands there; and the accent on the
    /// words' first letters, as `mark` draws them. The matches' corners
    /// round as much as the tags', `radius`. The fills stay translucent:
    /// the match's own text shows through.
    pub const fn tinted(accent: Color, radius: f32, mark: StartMark) -> Self {
        let all = Mark {
            background: accent.alpha(0x4d),
            background_end: None,
            background_direction: Direction::Right,
            border: accent.alpha(0),
            border_width: 0.0,
            radius,
            padding: [0.0, 2.0],
        };
        Self {
            all,
            current: Mark {
                background: accent.alpha(0x80),
                border: accent.alpha(0xff),
                border_width: 1.5,
                ..all
            },
            starts: Starts {
                mark,
                thickness: 1.0,
                diameter: 4.0,
                look: Mark {
                    background: accent,
                    border: accent,
                    radius: 3.0,
                    padding: [0.0, 1.0],
                    ..all
                },
            },
        }
    }

    /// Find mode's own marks, the tags' `style` rounding them.
    #[cfg(test)]
    pub const fn new(style: &Style) -> Self {
        Self::tinted(FIND, style.radius, StartMark::Off)
    }
}

/// How find mode marks the first letter of each word, what typing starts a
/// match from, while nothing is typed: `[words] first_character`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Starts {
    pub mark: StartMark,
    /// Underline height, in logical px.
    pub thickness: f32,
    /// Dot diameter, in logical px.
    pub diameter: f32,
    /// The underline's and dot's fill; radius and padding shape boxes,
    /// which take every match's soft fill so the letter shows through.
    pub look: Mark,
}

/// Which mark `[words] first_character` draws.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StartMark {
    #[default]
    Off,
    Underline,
    Box,
    Dot,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_case_keeps_one_character() {
        assert_eq!(upper('a'), 'A');
        assert_eq!(upper('α'), 'Α');
        assert_eq!(upper(';'), ';');
        assert_eq!(upper('ß'), 'ß', "SS would be two");
    }

    #[test]
    fn marks_are_shades_of_the_find_colour() {
        let red = Color::rgba(0xff, 0, 0, 0xff);
        let marks = Marks::tinted(red, 5.0, StartMark::Box);
        assert_eq!(marks.all.background, red.alpha(0x4d));
        assert_eq!(marks.all.border_width, 0.0, "no outline on every match");
        assert_eq!(marks.all.radius, 5.0, "rounded as the tags are");
        assert_eq!(
            marks.current,
            Mark {
                background: red.alpha(0x80),
                border: red,
                border_width: 1.5,
                ..marks.all
            },
            "the current match is stronger, and ringed"
        );
        assert_eq!(marks.starts.mark, StartMark::Box);
        assert_eq!(
            (marks.starts.look.background, marks.starts.look.border),
            (red, red)
        );
        assert_eq!(
            Marks::new(&Style::default()).all.background,
            FIND.alpha(0x4d)
        );
    }

    #[test]
    fn a_hint_colour_fills_the_tags_flat_with_letters_that_read_on_it() {
        let accent = Color::rgba(0xff, 0xee, 0x88, 0xff);
        let light = Style::default().tinted(accent);
        assert_eq!(light.background, accent, "flat");
        assert_eq!(light.background_end, None, "no gradient");
        assert_eq!(
            light.border,
            Color::rgba(0, 0, 0, 0x40),
            "a faint dark hairline"
        );
        assert_eq!(light.text, INK);
        assert_eq!(light.dimmed, INK.alpha(0x66), "typed letters fade");
        assert_eq!(
            Style::default(),
            Style::default().tinted(HINT),
            "the default is HINT's"
        );
        let dark = Style::default().tinted(Color::rgba(0x20, 0x30, 0x60, 0xcc));
        assert_eq!(dark.text, PAPER);
        assert_eq!(dark.dimmed, PAPER.alpha(0x66));
        assert_eq!(
            dark.border,
            Color::rgba(0xff, 0xff, 0xff, 0x40),
            "a light hairline"
        );
    }

    #[test]
    fn the_input_box_is_neutral_and_sits_at_the_bottom() {
        let input = Input::new(&Style::default());
        let style = &input.style;
        assert_eq!(style.position, Position::Bottom);
        for color in [style.background, style.border] {
            assert!(
                color.r.abs_diff(color.g) <= 2 && color.g.abs_diff(color.b) <= 2,
                "{color} is grey: the colour is the mode's"
            );
        }
        assert_eq!(Info::color(Notice::NoMatch), Info::WRONG);
        assert_eq!(Info::color(Notice::Scanning), SECONDARY);
    }

    #[test]
    fn colours_parse_with_and_without_alpha() {
        assert_eq!(
            Color::try_from("#1e1e2e".to_string()),
            Ok(Color::rgba(0x1e, 0x1e, 0x2e, 0xff))
        );
        assert_eq!(
            Color::try_from("#ffffff66".to_string()),
            Ok(Color::rgba(255, 255, 255, 0x66))
        );
        assert_eq!(
            Color::try_from("#f80".to_string()),
            Ok(Color::rgba(0xff, 0x88, 0x00, 0xff))
        );
        assert_eq!(
            Color::try_from("#f808".to_string()),
            Ok(Color::rgba(0xff, 0x88, 0x00, 0x88))
        );
        assert!(Color::try_from("1e1e2e".to_string()).is_err());
        assert!(Color::try_from("#12345".to_string()).is_err());
        assert!(Color::try_from("#12".to_string()).is_err());
        assert!(
            Color::try_from("#+1+2+3".to_string()).is_err(),
            "a sign isn't a digit"
        );
        assert!(Color::try_from("#gggggg".to_string()).is_err());
        assert!(
            Color::try_from("#ééé".to_string()).is_err(),
            "non-ASCII never slices mid-character"
        );
    }

    #[test]
    fn out_of_range_numbers_are_rejected() {
        assert!(
            Style {
                size: 0.0,
                ..Style::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            Style {
                radius: -1.0,
                ..Style::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            Style {
                offset: [0, 501],
                ..Style::default()
            }
            .validate()
            .is_err()
        );
        assert!(Style::default().validate().is_ok());
    }

    #[test]
    fn positions_name_points_on_a_box() {
        let rect = Rect::new(10, 20, 40, 30);
        assert_eq!(
            Position::Auto.on(rect),
            Position::Left.on(rect),
            "the start"
        );
        assert_eq!(Position::TopLeft.on(rect), Point::new(10, 20));
        assert_eq!(Position::Center.on(rect), rect.center());
        assert_eq!(Position::Right.on(rect), Point::new(50, 35));
        assert_eq!(Position::BottomRight.on(rect), Point::new(50, 50));
    }
}

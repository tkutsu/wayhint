//! Line mode: the lines key puts a tag before every line of text on
//! screen, and two picks select a range of them, as a drag across them
//! would.
//!
//! ```text
//! lines key -> text read -> a tag per visible line, lined up per block
//!                |
//!   a line's tag: it's the first, tinted; the tags left are its window's
//!     another tag: select through it, at once
//!     Up / Down: the range grows or shrinks a line, past the first too
//!     Enter: select the range
//!     Backspace: the letters typed, then the first line, then back
//!   lines key or Tab: back to the mode it came from
//!   close key: leave
//! ```
//!
//! A line is a line as the screen shows it, wrapped: each paragraph of a
//! text is located as find mode locates a match, a box per line. Only text
//! a drag can select gets tags: a terminal's, or an object's own that
//! isn't a button, a menu item, a link's words or a label.
//!
//! Nothing touches the app until the range is chosen: the tint is the
//! overlay's. Then `run.rs` reads both ends again and drags once, from the
//! first line's start to the last's end, and the run ends so the keys go
//! to the app, for a copy.

use anyhow::{Result, bail};

use crate::{
    action::{Action, Mods},
    config::Config,
    geometry::{Point, Rect},
    keys::{Key, KeyCode},
    overlay::{Event, Frame, Highlight, Kind, Overlay, Tag},
    pick::{Pick, Source},
    selection::{Input, Selector, Step},
    snapshot::{Snapshot, Target},
    status::{Message, Status},
    style::{Notice, Position},
    text::{Check, Located, Place, Span, Text},
};

/// The space between a line's tag and its block's leading edge, in px.
const GAP: i32 = 4;
/// A held arrow steps one line every this many of its ticks (25 ms each,
/// `overlay/hold.rs`): about 13 lines a second, slow enough to stop on one.
const HELD_STEP: u16 = 3;
/// Roles whose text is the interface's, not a document's: a drag over it
/// selects nothing.
const UI_ROLES: [&str; 2] = ["label", "status bar"];

/// One line of text as the screen shows it: part of a paragraph, `span`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line {
    pub span: Span,
    /// Where it shows: global, cut to where its text can show.
    pub rect: Rect,
    /// Its window, as an index into the snapshot's windows.
    pub window: usize,
    /// Its block's leading edge, where the tags of the block line up.
    pub column: i32,
}

/// A range of lines to select: a drag from `from`'s hit to `to`'s, each
/// end read again first, as a find match is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Range {
    pub from: End,
    pub to: End,
}

/// One end of a [`Range`]: where the drag goes down or up, and what the
/// text there must still read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct End {
    pub target: Target,
    pub check: Check,
}

/// Whether line mode tags `text`: a terminal's, or an object's own text
/// that a drag across selects (see the module's doc).
fn selectable(text: &Text, shown: &Snapshot) -> bool {
    match text.place {
        Place::Cells(_) => true,
        Place::Object(index) => {
            let source = &shown.texts[index];
            let interface = UI_ROLES.contains(&source.role.as_str());
            !source.named
                && source.button.is_none()
                && source.menu.is_none()
                && (source.editable || source.owner.is_none() && !interface)
        }
    }
}

/// Each text's paragraphs with something in them, for `keep`'s texts: its
/// lines split at line breaks, leading space kept (a selection of code
/// keeps its indent), trailing space left out.
fn paragraphs(texts: &[Text], keep: impl Fn(&Text) -> bool) -> Vec<Span> {
    let mut spans = Vec::new();
    for (index, text) in texts.iter().enumerate().filter(|(_, t)| keep(t)) {
        let mut at = text.start;
        for paragraph in text.content.split('\n') {
            let count = u32::try_from(paragraph.chars().count()).unwrap_or(u32::MAX);
            let kept = paragraph.trim_end().chars().count();
            let kept = u32::try_from(kept).unwrap_or(u32::MAX);
            if !paragraph.trim().is_empty() {
                spans.push(Span {
                    text: index,
                    start: at,
                    end: at + kept,
                });
            }
            at += count + 1;
        }
    }
    spans
}

/// The lines `spans` show, as `boxes` locates them (a box per line), cut
/// to where their text shows and kept where `shows` says their middle is
/// in view. In reading order: by window, by block (its first line's top,
/// then its left), then as the block reads. Each block's lines get its
/// leftmost edge as their column.
fn lines(
    texts: &[Text],
    spans: &[Span],
    boxes: Vec<Located>,
    shows: &dyn Fn(usize, Point) -> bool,
) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    for (span, parts) in spans.iter().zip(boxes) {
        let text = &texts[span.text];
        let parts = parts.unwrap_or_default();
        let visible = parts
            .iter()
            .filter_map(|&part| text.clip(part))
            .filter(|part| !part.is_empty() && shows(text.window, part.center()));
        lines.extend(visible.map(|rect| Line {
            span: *span,
            rect,
            window: text.window,
            column: rect.x,
        }));
    }
    let block = |text: usize, lines: &[Line]| {
        let mine = lines.iter().filter(|l| l.span.text == text);
        let column = mine.clone().map(|l| l.rect.x).min().unwrap_or(0);
        let top = mine.map(|l| l.rect.y).min().unwrap_or(0);
        (top, column)
    };
    let blocks: Vec<(i32, i32)> = (0..texts.len()).map(|t| block(t, &lines)).collect();
    for line in &mut lines {
        line.column = blocks[line.span.text].1;
    }
    // A stable sort: a block's lines stay as its paragraphs read.
    lines.sort_by_key(|l| {
        let (top, column) = blocks[l.span.text];
        (l.window, top, column, l.span.text)
    });
    lines
}

/// What line mode has picked: the first line, `anchor`, and the line the
/// range reaches, `far`, both indices into the lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Picked {
    anchor: usize,
    far: usize,
}

impl Picked {
    /// The range, first line to last, in reading order.
    fn range(self) -> std::ops::RangeInclusive<usize> {
        self.anchor.min(self.far)..=self.anchor.max(self.far)
    }

    /// The range one line further `down` (or up): the far end moves, past
    /// the first line too, kept within the first line's window.
    fn step(self, down: bool, lines: &[Line]) -> Self {
        let window = lines[self.anchor].window;
        let far = if down {
            self.far + 1
        } else {
            self.far.wrapping_sub(1)
        };
        match lines.get(far) {
            Some(line) if line.window == window => Self { far, ..self },
            _ => self,
        }
    }
}

/// Line mode as it stands: the lines, what's typed and picked, and what
/// the box beside the input box says.
struct State<'a> {
    lines: &'a [Line],
    selector: Selector,
    picked: Option<Picked>,
    help: bool,
    missed: bool,
}

impl State<'_> {
    /// Whether line `index` has a tag now: once the first line is picked,
    /// only its window's do, as a range stays in one window.
    fn tagged(&self, index: usize) -> bool {
        self.picked
            .is_none_or(|p| self.lines[index].window == self.lines[p.anchor].window)
    }

    /// The tags left after what's typed, the range tinted as matches are
    /// (a native selection's quiet fill, not the current match's ring), and
    /// the input box: the mode's colour is find mode's if `text`.
    fn frame(&self, config: &Config, text: bool) -> Frame {
        let letters = config.alphabet.letters();
        let letter = |&i: &usize| crate::style::upper(letters[i].label);
        let typed = self.selector.typed().len();
        let tags = self
            .selector
            .labels()
            .iter()
            .zip(self.lines)
            .enumerate()
            .filter(|&(index, (label, _))| self.tagged(index) && self.selector.matches(label))
            .map(|(_, (label, line))| tag(line, label[typed..].iter().map(letter).collect()))
            .collect();
        let highlights = self
            .picked
            .map(|p| {
                self.lines[p.range()]
                    .iter()
                    .map(|line| Highlight {
                        rect: line.rect,
                        current: false,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let input = self.selector.typed().iter().map(letter).collect();
        let mut status = Status::lines(
            text,
            input,
            self.picked.is_some(),
            config.verbs.help_label(),
        );
        status.info = if self.help {
            Some(config.verbs.lines_legend(self.picked.is_some()))
        } else if self.missed && config.info.no_match {
            Some(Message::new(Notice::NoMatch, "No matching hint"))
        } else {
            None
        };
        if self.lines.is_empty() {
            status = status.nothing_to_select();
        }
        Frame {
            tags,
            highlights,
            status,
            ..Frame::default()
        }
    }
}

/// `line`'s tag, reading `text`: just before its block's leading edge,
/// level with the line's middle.
fn tag(line: &Line, text: String) -> Tag {
    let middle = line.rect.center().y;
    Tag {
        at: Point::new(line.column - GAP, middle),
        position: Position::Right,
        control: None,
        target: Some(Point::new(line.rect.x, middle)),
        object: None,
        text,
        typed: 0,
        kind: Kind::Plain,
    }
}

/// Line mode, on the text `shown`'s windows show, until a range is chosen
/// or the run leaves. `None` goes back to the mode the run is in: find
/// mode if `text`, whose colour line mode keeps.
#[allow(clippy::too_many_lines)] // one loop over the keys: its arms read best together
pub fn pick(
    overlay: &mut Overlay,
    config: &Config,
    shown: &Snapshot,
    text: bool,
    source: &mut dyn Source,
) -> Result<Option<Pick>> {
    // The box first, as the text is read.
    let reading = Status {
        loading: true,
        ..Status::lines(text, String::new(), false, None)
    };
    overlay.update(&Frame {
        status: reading,
        ..Frame::default()
    })?;
    let texts = source.read_text(shown);
    let spans = paragraphs(&texts, |t| selectable(t, shown));
    let boxes = source.locate(shown, &texts, &spans);
    let lines = lines(&texts, &spans, boxes, &|window, at| {
        source.shows(shown, window, at)
    });
    let fresh = || {
        Selector::new(lines.len(), config.alphabet.len(), Action::Left)
            .with_auto_accept(config.hint_auto_accept)
    };
    let mut now = State {
        lines: &lines,
        selector: fresh(),
        picked: None,
        help: false,
        missed: false,
    };
    // The hints open the keys: a letter typed before them was aimed at none.
    overlay.show(&now.frame(config, text))?;
    loop {
        let Some(event) = overlay.next_event(None)? else {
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
            // A held arrow steps on, a line every few ticks.
            Event::Held(direction, ticks) => {
                if let Some(picked) = now.picked
                    && direction.y != 0
                    && ticks % HELD_STEP == 0
                {
                    now.picked = Some(picked.step(direction.y > 0, &lines));
                    overlay.update(&now.frame(config, text))?;
                }
                continue;
            }
            Event::Typed(..) | Event::Wheel(..) => continue,
            Event::Interrupted | Event::Closed | Event::KeyboardLost => {
                return Ok(Some(Pick::Leave));
            }
            Event::Monitors => bail!("the monitors changed; run wayhint again"),
            Event::Workspace => return Ok(Some(Pick::Rescan)),
            Event::Clicked => return Ok(Some(Pick::Clicked)),
            Event::Settings => return Ok(Some(Pick::Reopen)),
        };
        if config.verbs.is_close(key) {
            return Ok(Some(Pick::Leave));
        }
        if config.verbs.is_help(key) {
            now.help = !now.help;
            overlay.update(&now.frame(config, text))?;
            continue;
        }
        if config.verbs.is_settings(key) {
            return Ok(Some(Pick::Settings));
        }
        if config.verbs.is_lines(key) || key.code == KeyCode::TAB {
            return Ok(None);
        }
        now.help = false;
        now.missed = false;
        let typing = !now.selector.typed().is_empty();
        match key.code {
            KeyCode::UP | KeyCode::DOWN => match now.picked {
                Some(picked) if !typing => {
                    now.picked = Some(picked.step(key.code == KeyCode::DOWN, &lines));
                }
                _ => overlay.shake()?,
            },
            KeyCode::BACKSPACE if typing => {
                now.selector.press(Input::Backspace);
            }
            KeyCode::BACKSPACE if now.picked.is_some() => now.picked = None,
            KeyCode::BACKSPACE => return Ok(None),
            KeyCode::ENTER if !typing => match now.picked {
                Some(picked) => return Ok(Some(chosen(&lines, picked, &texts, shown))),
                None => overlay.shake()?,
            },
            code => {
                let letter = if code == KeyCode::ENTER {
                    Some(Input::Confirm(mods))
                } else {
                    config
                        .alphabet
                        .index_of(code)
                        .map(|i| Input::Letter(i, Mods::NONE))
                };
                // Any other key, a verb's or a scroll's among them, has
                // nothing to do here.
                let Some(input) = letter else {
                    overlay.shake()?;
                    continue;
                };
                match now.selector.press(input) {
                    Step::Picked { index, .. } if now.tagged(index) => {
                        now.selector = fresh();
                        match now.picked {
                            None => {
                                now.picked = Some(Picked {
                                    anchor: index,
                                    far: index,
                                });
                            }
                            Some(picked) => {
                                let picked = Picked {
                                    far: index,
                                    ..picked
                                };
                                return Ok(Some(chosen(&lines, picked, &texts, shown)));
                            }
                        }
                    }
                    Step::Typing => {}
                    _ => {
                        now.selector = fresh();
                        now.missed = true;
                    }
                }
            }
        }
        overlay.update(&now.frame(config, text))?;
    }
}

/// The range `picked` as a pick: from the first line's start to the last
/// line's end.
fn chosen(lines: &[Line], picked: Picked, texts: &[Text], shown: &Snapshot) -> Pick {
    let range = picked.range();
    let (first, last) = (&lines[*range.start()], &lines[*range.end()]);
    let start = Point::new(first.rect.x, first.rect.center().y);
    let end = Point::new(last.rect.right() - 1, last.rect.center().y);
    Pick::Lines(Box::new(Range {
        from: end_at(first, start, texts, shown),
        to: end_at(last, end, texts, shown),
    }))
}

/// One end of a range: `line`'s text's object as the target, hit at `at`,
/// and its paragraph to read again, as a find match's text is.
fn end_at(line: &Line, at: Point, texts: &[Text], shown: &Snapshot) -> End {
    let text = &texts[line.span.text];
    let Span { start, end, .. } = line.span;
    let check = Check {
        place: text.place.clone(),
        start,
        end,
        text: text.chars(start, end),
        whole: false,
    };
    let (object, role, editable, clips) = match text.place {
        Place::Object(index) => {
            let source = &shown.texts[index];
            let object = Some(source.object.clone());
            let clips = source.clips.clone();
            (object, source.role.clone(), source.editable, clips)
        }
        Place::Cells(_) => (None, "terminal".into(), false, Vec::new()),
    };
    End {
        target: Target {
            object,
            window: text.window,
            rect: text.rect,
            visible: line.rect,
            hit: at,
            role,
            name: text.name.clone(),
            editable,
            clips,
            opens: Vec::new(),
        },
        check,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty() -> Snapshot {
        Snapshot {
            scan: 1,
            monitor: 0,
            windows: Vec::new(),
            targets: Vec::new(),
            obstacles: Vec::new(),
            texts: Vec::new(),
        }
    }

    fn text(content: &str, window: usize, rect: Rect) -> Text {
        Text {
            place: Place::Object(0),
            window,
            name: String::new(),
            rect,
            area: Rect::new(0, 0, 2000, 2000),
            start: 0,
            content: content.into(),
        }
    }

    #[test]
    fn paragraphs_keep_their_indent_and_skip_blank_lines() {
        let texts = [text("fn a() {\n    b();\n\n}  \n", 0, Rect::default())];
        let spans = paragraphs(&texts, |_| true);
        let read: Vec<String> = spans
            .iter()
            .map(|s| texts[0].chars(s.start, s.end))
            .collect();
        assert_eq!(read, ["fn a() {", "    b();", "}"]);
    }

    #[test]
    fn a_text_read_from_its_visible_part_counts_from_there() {
        let mut long = text("x\nyz", 0, Rect::default());
        long.start = 100;
        let spans = paragraphs(&[long], |_| true);
        assert_eq!(
            spans.iter().map(|s| (s.start, s.end)).collect::<Vec<_>>(),
            [(100, 101), (102, 104)]
        );
    }

    /// Two blocks in one window, the second above and right of the first,
    /// and one in another window: lines as their boxes say.
    fn scene() -> Vec<Line> {
        let texts = [
            text("one\ntwo", 0, Rect::new(10, 100, 300, 60)),
            text("top", 0, Rect::new(400, 50, 300, 20)),
            text("other", 1, Rect::new(10, 0, 300, 20)),
        ];
        let spans = paragraphs(&texts, |_| true);
        let boxes = vec![
            Some(vec![Rect::new(20, 100, 30, 20)]),
            // Wrapped: two lines, the second further left.
            Some(vec![Rect::new(20, 120, 30, 20), Rect::new(10, 140, 30, 20)]),
            Some(vec![Rect::new(400, 50, 30, 20)]),
            Some(vec![Rect::new(10, 0, 50, 20)]),
        ];
        lines(&texts, &spans, boxes, &|_, _| true)
    }

    #[test]
    fn lines_read_by_window_then_block_and_share_their_block_column() {
        let lines = scene();
        let rows: Vec<(usize, i32, i32)> = lines
            .iter()
            .map(|l| (l.window, l.rect.y, l.column))
            .collect();
        assert_eq!(
            rows,
            [
                (0, 50, 400),
                (0, 100, 10),
                (0, 120, 10),
                (0, 140, 10),
                (1, 0, 10)
            ]
        );
        let tag = tag(&lines[1], "A".into());
        assert_eq!(
            (tag.position, tag.at),
            (Position::Right, Point::new(6, 110))
        );
    }

    #[test]
    fn lines_out_of_view_get_no_tag() {
        let texts = [text("a\nb", 0, Rect::new(0, 0, 100, 40))];
        let spans = paragraphs(&texts, |_| true);
        let boxes = vec![
            Some(vec![Rect::new(0, 0, 10, 20)]),
            Some(vec![Rect::new(0, 20, 10, 20)]),
        ];
        let lines = lines(&texts, &spans, boxes, &|_, at| at.y < 20);
        assert_eq!(lines.len(), 1);
    }

    #[test]
    fn the_arrows_move_the_far_end_past_the_first_line_within_its_window() {
        let lines = scene();
        let picked = Picked { anchor: 1, far: 1 };
        let down = picked.step(true, &lines).step(true, &lines);
        assert_eq!(down.range(), 1..=3);
        assert_eq!(down.step(true, &lines), down, "line 4 is another window's");
        let up = picked.step(false, &lines);
        assert_eq!(up.range(), 0..=1, "above the first line, it's the last");
        assert_eq!(up.step(false, &lines), up, "nothing above the top");
        let first = Picked { anchor: 0, far: 0 };
        assert_eq!(first.step(false, &lines), first);
    }

    #[test]
    fn a_range_drags_from_its_first_lines_start_to_its_last_lines_end() {
        let lines = scene();
        let texts = [
            text("one\ntwo", 0, Rect::new(10, 100, 300, 60)),
            text("top", 0, Rect::new(400, 50, 300, 20)),
        ];
        let mut shown = empty();
        shown.texts.push(crate::snapshot::TextSource {
            object: crate::desktop::tree::ObjectId {
                bus: ":1.1".into(),
                path: "/t".into(),
            },
            window: 0,
            role: "text".into(),
            editable: false,
            named: false,
            area: Rect::new(0, 0, 2000, 2000),
            clips: Vec::new(),
            owner: None,
            button: None,
            menu: None,
        });
        let backwards = Picked { anchor: 3, far: 1 };
        let Pick::Lines(range) = chosen(&lines, backwards, &texts, &shown) else {
            panic!("no range");
        };
        assert_eq!(range.from.target.hit, Point::new(20, 110));
        assert_eq!(range.to.target.hit, Point::new(39, 150));
        assert_eq!(range.to.check.text, "two");
    }

    #[test]
    fn only_text_a_drag_selects_gets_lines() {
        let mut shown = empty();
        let source = |role: &str| crate::snapshot::TextSource {
            object: crate::desktop::tree::ObjectId {
                bus: ":1.1".into(),
                path: "/t".into(),
            },
            window: 0,
            role: role.into(),
            editable: false,
            named: false,
            area: Rect::default(),
            clips: Vec::new(),
            owner: None,
            button: None,
            menu: None,
        };
        let link = crate::snapshot::TextSource {
            owner: Some(crate::desktop::tree::ObjectId {
                bus: ":1.1".into(),
                path: "/link".into(),
            }),
            ..source("text")
        };
        let field = crate::snapshot::TextSource {
            editable: true,
            ..link.clone()
        };
        shown.texts = vec![source("paragraph"), source("label"), link, field];
        let at = |index| Text {
            place: Place::Object(index),
            ..text("x", 0, Rect::default())
        };
        let kept: Vec<bool> = (0..4).map(|i| selectable(&at(i), &shown)).collect();
        assert_eq!(kept, [true, false, false, true]);
    }
}

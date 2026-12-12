//! Text mode's matching. Pure: texts and a query in, ordered matches out.
//!
//! What you type and what the screen says rarely match byte for byte, so
//! both are folded the same way first:
//!
//! - Accents go: `é` is `e` plus a combining accent (Unicode's canonical
//!   decomposition), and the accent is dropped, so `α` finds `άλλο`. So do
//!   Hebrew points and Arabic vowel marks. Other scripts' marks, such as
//!   Hindi vowel signs or Thai vowels, are letters to their readers and stay.
//! - Case goes: a query finds text in any case. Shift is for verbs,
//!   never for the text. A final letter (Greek `ς`, Hebrew `ם`) is the
//!   letter it ends a word with.
//! - Every run of white space is one space, so a space finds a line break.
//!
//! AT-SPI counts in characters, Rust strings in bytes, and folding changes
//! lengths (`é` is two bytes, `e` one; `ß` lowercases to itself, `İ` to two
//! characters). So a folded text keeps, for each of its bytes, the original
//! character it came from: a match folds back to the original's character
//! offsets, which is what the app's geometry calls take.
//!
//! [`Search`] is the state of one text mode: the query, where its matches
//! are, which one is current. Where a match is comes from the app, one
//! request per match, so it's asked for only once ([`Search::wanted`]);
//! in a terminal, from the cells its characters sit in ([`Cells`]).

use std::{collections::HashMap, ops::Range};

use serde::Deserialize;
use unicode_normalization::char::{decompose_canonical, is_combining_mark};
use unicode_segmentation::UnicodeSegmentation as _;

use crate::geometry::{Point, Rect};

/// A text this short is a label, a link or a cell: when the app can't say
/// where a match in it is, the object's own box is close enough.
const SHORT: usize = 100;

/// The smallest visible part of a match worth a highlight, in px.
const MIN_SIZE: i32 = 2;

/// Which text boundaries can begin a query: `[words] match_start`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MatchStart {
    #[default]
    Word,
    Line,
    Sentence,
}

impl MatchStart {
    /// Keep each segment's first non-space character and first word, so
    /// quoted text can be found with or without its opening punctuation.
    fn offsets(self, text: &str) -> Vec<usize> {
        let boundaries: Vec<_> = match self {
            Self::Word => return Vec::new(),
            Self::Line => std::iter::once(0)
                .chain(text.char_indices().filter_map(|(at, c)| {
                    matches!(c, '\n' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}')
                        .then_some(at + c.len_utf8())
                }))
                .collect(),
            Self::Sentence => text
                .split_sentence_bound_indices()
                .map(|(at, _)| at)
                .collect(),
        };
        let mut starts = Vec::new();
        for (i, &from) in boundaries.iter().enumerate() {
            let end = boundaries.get(i + 1).copied().unwrap_or(text.len());
            let segment = &text[from..end];
            if let Some(first) = segment.find(|c: char| !c.is_whitespace() && !is_combining_mark(c))
            {
                starts.push(from + first);
                if let Some(word) = segment.find(in_word).filter(|&word| word != first) {
                    starts.push(from + word);
                }
            }
        }
        starts
    }
}

/// One object's text, as read when text mode starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Text {
    /// Where it came from: what to ask where a match is.
    pub place: Place,
    /// Its window, as an index into the snapshot's windows.
    pub window: usize,
    /// Its accessible name, for the re-check.
    pub name: String,
    /// Its box, and the part of the screen it can show in (its window, cut
    /// by the scroll areas above it). Global.
    pub rect: Rect,
    pub area: Rect,
    /// The character offset of `content` in the object: a long text is
    /// read from where its visible part starts.
    pub start: u32,
    pub content: String,
}

impl Text {
    /// Its characters `start..end`, counted from the start of the object.
    pub fn chars(&self, start: u32, end: u32) -> String {
        let skip = start.saturating_sub(self.start) as usize;
        let take = end.saturating_sub(start) as usize;
        self.content.chars().skip(skip).take(take).collect()
    }

    /// The line characters `start..end` sit on: from the line break before
    /// them to the one after.
    fn line(&self, start: u32, end: u32) -> String {
        let chars: Vec<char> = self.content.chars().collect();
        let start = (start.saturating_sub(self.start) as usize).min(chars.len());
        let end = (end.saturating_sub(self.start) as usize).clamp(start, chars.len());
        let from = chars[..start]
            .iter()
            .rposition(|&c| c == '\n')
            .map_or(0, |at| at + 1);
        let to = chars[end..]
            .iter()
            .position(|&c| c == '\n')
            .map_or(chars.len(), |at| end + at);
        chars[from..to].iter().collect()
    }

    /// Clips a character box to the object's box and its containing area.
    /// An empty object box is unknown, so only the area clips it then.
    pub(crate) fn clip(&self, part: Rect) -> Option<Rect> {
        let part = part.intersect(self.area)?;
        let part = if self.rect.is_empty() {
            part
        } else {
            part.intersect(self.rect)?
        };
        (part.w >= MIN_SIZE && part.h >= MIN_SIZE).then_some(part)
    }
}

/// Where a text came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// An accessible object, as an index into
    /// [`crate::snapshot::Snapshot::texts`]: the app says where a match is.
    Object(usize),
    /// A terminal's cells: where a match is is arithmetic.
    Cells(Cells),
}

/// Characters `start..end` of the text at `place`, and what they held:
/// what a match must still read before it's acted on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub place: Place,
    pub start: u32,
    pub end: u32,
    pub text: String,
    /// The match was its object's own box ([`Match::whole`]): where its
    /// characters are can't be asked, and the object's box is checked.
    pub whole: bool,
}

/// A terminal pane's text laid out in its cells. A terminal has no
/// accessibility tree, but it knows its grid: kitty says what each row
/// shows and where its first cell is (see `desktop::kitty`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cells {
    /// The pane, as kitty numbers it, to read again before acting.
    pub pane: u64,
    /// Its window's top-left, global logical px.
    pub window: Point,
    /// The first cell's top-left in the window, and a cell's size, in the
    /// window's physical px.
    pub first: Point,
    pub cell: (i32, i32),
    /// Physical px to logical px: `scale.0` of the first make `scale.1`.
    pub scale: (i32, i32),
    /// For each character of the text: its row, and the columns
    /// `start..end` it covers. A line break covers none.
    pub at: Vec<(u16, u16, u16)>,
}

impl Cells {
    /// Where characters `start..end` are: a box per row, global.
    pub fn boxes(&self, start: u32, end: u32) -> Vec<Rect> {
        let mut rows: Vec<(u16, u16, u16)> = Vec::new();
        let chars = self.at.iter().skip(start as usize);
        for &(row, from, to) in chars.take(end.saturating_sub(start) as usize) {
            match rows.last_mut() {
                _ if to <= from => {}
                Some(last) if last.0 == row => last.2 = last.2.max(to),
                _ => rows.push((row, from, to)),
            }
        }
        rows.into_iter()
            .map(|(row, from, to)| {
                let (x, y) = (i32::from(from), i32::from(row));
                self.rect(x, y, i32::from(to) - x, 1)
            })
            .collect()
    }

    /// Whether characters `start..end` sit in the same cells, at the same
    /// place on screen, in `other`.
    pub fn same_place(&self, other: &Self, start: u32, end: u32) -> bool {
        let range = start as usize..end as usize;
        (self.window, self.first, self.cell, self.scale)
            == (other.window, other.first, other.cell, other.scale)
            && self.at.get(range.clone()) == other.at.get(range)
    }

    /// The box of every row and column with a character in it.
    pub fn whole(&self) -> Rect {
        let rows = self.at.last().map_or(0, |&(row, ..)| row + 1);
        let columns = self.at.iter().map(|&(.., to)| to).max().unwrap_or(0);
        self.rect(0, 0, i32::from(columns), i32::from(rows))
    }

    /// Columns `x..x + w` of rows `y..y + h`, global logical px.
    fn rect(&self, x: i32, y: i32, w: i32, h: i32) -> Rect {
        let (cw, ch) = self.cell;
        #[allow(clippy::cast_possible_truncation)]
        let logical = |px: i32| {
            (f64::from(px) * f64::from(self.scale.1) / f64::from(self.scale.0)).round() as i32
        };
        let left = logical(self.first.x + x * cw);
        let top = logical(self.first.y + y * ch);
        let right = logical(self.first.x + (x + w) * cw);
        let bottom = logical(self.first.y + (y + h) * ch);
        Rect::new(left, top, right - left, bottom - top).offset(self.window)
    }
}

/// Where a match is: characters `start..end` of text `text`, counted from
/// the start of the object (not of what was read of it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Span {
    pub text: usize,
    pub start: u32,
    pub end: u32,
}

/// One match on screen: its span and its visible parts, a line each, in
/// reading order. Never empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    pub span: Span,
    pub parts: Vec<Rect>,
    /// The leading symbol was used as a verb rather than matched as text.
    pub verb: bool,
    /// Its part is its text's own box: the app gave no character boxes
    /// for this short text (see `visible`).
    pub whole: bool,
}

impl Match {
    /// Where a click on it goes: the middle of its first visible part.
    pub fn point(&self) -> Point {
        self.parts[0].center()
    }
}

/// Whether `c` is part of a word: letters, numbers and `_`. Anything else
/// (spaces, `-`, `/`, brackets) parts words, except an apostrophe inside
/// one: `can't` is one word.
fn in_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Whether `c` is a mark that only decorates its letter, which matching
/// drops: Latin, Greek and Cyrillic accents, Hebrew points, Arabic vowel
/// marks. A Hindi vowel sign or a Japanese voicing mark changes the
/// letter, so it stays.
fn is_accent(c: char) -> bool {
    is_combining_mark(c)
        && matches!(c,
            '\u{300}'..='\u{36F}'       // combining diacritics
            | '\u{483}'..='\u{489}'     // Cyrillic
            | '\u{591}'..='\u{5C7}'     // Hebrew
            | '\u{610}'..='\u{61A}' | '\u{64B}'..='\u{65F}' | '\u{670}' | '\u{6D6}'..='\u{6ED}' // Arabic
            | '\u{1AB0}'..='\u{1AFF}' | '\u{1DC0}'..='\u{1DFF}' // more diacritics
            | '\u{20D0}'..='\u{20FF}' | '\u{FE20}'..='\u{FE2F}' // symbols', half marks
        )
}

/// A word-final letter as the letter it is: Greek `ς` is `σ`, Hebrew `ם`
/// is `מ`.
fn unfinal(c: char) -> char {
    match c {
        'ς' => 'σ',
        'ך' => 'כ',
        'ם' => 'מ',
        'ן' => 'נ',
        'ף' => 'פ',
        'ץ' => 'צ',
        _ => c,
    }
}

/// Whether `c` belongs to a script written without spaces between words:
/// Thai, Lao, Tibetan, Myanmar, Khmer, and Chinese and Japanese.
fn unspaced(c: char) -> bool {
    matches!(c,
        '\u{E00}'..='\u{FFF}'           // Thai, Lao, Tibetan
        | '\u{1000}'..='\u{109F}'       // Myanmar
        | '\u{1780}'..='\u{17FF}'       // Khmer
        | '\u{3040}'..='\u{30FF}'       // kana
        | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' // Han
        | '\u{FF66}'..='\u{FF9F}'       // half-width kana
        | '\u{20000}'..='\u{3FFFF}'     // rarer Han
    )
}

/// A text folded for matching, with the way back to the original.
#[derive(Debug, Clone)]
pub struct Folded {
    text: String,
    /// For each byte of `text`, the original character it came from.
    from: Vec<u32>,
    /// Eligible starts in `text`, in bytes, first to last.
    starts: Vec<usize>,
    boundary: MatchStart,
}

impl Folded {
    /// `text` folded, lower case.
    pub fn new(text: &str) -> Self {
        Self::with_start(text, MatchStart::Word)
    }

    /// Find boundaries in the original text before whitespace is folded.
    fn with_start(text: &str, boundary: MatchStart) -> Self {
        let mut folded = Self {
            text: String::with_capacity(text.len()),
            from: Vec::with_capacity(text.len()),
            starts: Vec::new(),
            boundary,
        };
        let offsets = boundary.offsets(text);
        let mut offsets = offsets.into_iter().peekable();
        let mut after_space = false;
        // Words are found in the original, before accents go: `é` is one
        // word character, never a base letter and a separator.
        let mut word = false;
        // `zip(0..)` counts characters as `u32`, the width AT-SPI uses.
        for ((byte, c), at) in text.char_indices().zip(0u32..) {
            if offsets.peek() == Some(&byte) {
                folded.starts.push(folded.text.len());
                offsets.next();
            }
            if in_word(c) {
                if !word && boundary == MatchStart::Word {
                    folded.starts.push(folded.text.len());
                }
                word = true;
            } else if !(is_combining_mark(c) || word && matches!(c, '\'' | '’')) {
                word = false;
            }
            if c.is_whitespace() {
                if !after_space {
                    folded.push(' ', at);
                }
                after_space = true;
                continue;
            }
            after_space = false;
            // The callback gets each character `c` decomposes into: `é`
            // gives `e` then U+0301, the accent, which is dropped.
            decompose_canonical(c, |part| {
                if is_accent(part) {
                    return;
                }
                for lower in part.to_lowercase() {
                    folded.push(unfinal(lower), at);
                }
            });
        }
        folded
    }

    fn push(&mut self, c: char, from: u32) {
        self.text.push(c);
        self.from.resize(self.text.len(), from);
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Where `query`, folded the same way, occurs from an eligible start:
    /// character ranges of the original, first to last, none overlapping.
    /// `con` finds `contact` and `Control`, not `falcon`; it may go on
    /// into a phrase (`save fi`). A query that starts with something other
    /// than a word character (`--help`, `/home`) can't start inside a word,
    /// so word mode finds it anywhere; so is one in a script written
    /// without spaces (Thai, Japanese), whose words nothing marks. Line and
    /// sentence modes restrict these queries to their starts too. None for
    /// an empty query, which would match between every two characters.
    pub fn find<'a>(&'a self, query: &'a str) -> impl Iterator<Item = Range<u32>> + 'a {
        let starts: Box<dyn Iterator<Item = usize>> = match query.chars().next() {
            None => Box::new(std::iter::empty()),
            Some(c) if in_word(c) && !unspaced(c) || self.boundary != MatchStart::Word => {
                Box::new(self.starts.iter().copied())
            }
            Some(_) => Box::new(self.text.match_indices(query).map(|(at, _)| at)),
        };
        let mut free = 0;
        starts
            .filter(move |&at| {
                let found = at >= free && self.text[at..].starts_with(query);
                if found {
                    free = at + query.len();
                }
                found
            })
            .map(move |at| self.from[at]..self.from[at + query.len() - 1] + 1)
    }
}

/// Where a span is, a box per line, as the app said; `None` if it ran out
/// of time to say.
pub type Located = Option<Vec<Rect>>;

/// The current match as the eye knows it, to find it again in text read
/// afresh: the line it's on, and where it showed.
pub struct Anchor {
    line: String,
    at: Point,
}

/// One text mode: the texts it searches, what's typed, the matches and the
/// current one.
pub struct Search {
    texts: Vec<Text>,
    /// Each text folded, in `texts`' order.
    folded: Vec<Folded>,
    query: String,
    /// Also search without the leading symbol, which may be a verb.
    verb_prefix: bool,
    /// Where each span asked about is, as the app said: global boxes, a line
    /// each, empty if it couldn't say. Kept for the whole text mode, so a
    /// longer query or a Backspace asks nothing it asked before.
    located: HashMap<Span, Vec<Rect>>,
    matches: Vec<Match>,
    current: usize,
    /// Where the first letter of each word shows, for `[words] first_character`.
    starts: Vec<Rect>,
}

impl Search {
    #[cfg(test)]
    pub fn new(texts: Vec<Text>) -> Self {
        Self::with_start(texts, MatchStart::Word)
    }

    /// Apply the same boundaries to matches, fallback hints and markers.
    pub fn with_start(texts: Vec<Text>, boundary: MatchStart) -> Self {
        Self {
            folded: texts
                .iter()
                .map(|t| Folded::with_start(&t.content, boundary))
                .collect(),
            texts,
            query: String::new(),
            verb_prefix: false,
            located: HashMap::new(),
            matches: Vec::new(),
            current: 0,
            starts: Vec::new(),
        }
    }

    pub fn texts(&self) -> &[Text] {
        &self.texts
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    /// Types one more character.
    pub fn push(&mut self, c: char) {
        self.query.push(c);
    }

    /// Keeps a leading verb symbol in the query and searches both readings.
    pub fn push_verb(&mut self, c: char) {
        debug_assert_eq!(self.query, "");
        self.push(c);
        self.verb_prefix = true;
    }

    /// The query with its tentative verb removed, also used by fallback hints.
    pub fn verb_query(&self) -> &str {
        if self.verb_prefix {
            &self.query[self.query.chars().next().map_or(0, char::len_utf8)..]
        } else {
            &self.query
        }
    }

    /// Types what `before` had typed, its leading verb symbol too: the
    /// same query over text read again.
    pub fn retype(&mut self, before: &Self) {
        self.query.clone_from(&before.query);
        self.verb_prefix = before.verb_prefix;
    }

    /// The current match's [`Anchor`], if there's one.
    pub fn anchor(&self) -> Option<Anchor> {
        let found = self.current()?;
        let text = &self.texts[found.span.text];
        Some(Anchor {
            line: text.line(found.span.start, found.span.end),
            at: found.point(),
        })
    }

    /// Makes the match `anchor` names current again: one on the same line,
    /// so a line that scrolled keeps it, else the nearest to where it was.
    pub fn keep(&mut self, anchor: &Anchor) {
        let distance = |at: Point| {
            let (dx, dy) = (
                i64::from(at.x) - i64::from(anchor.at.x),
                i64::from(at.y) - i64::from(anchor.at.y),
            );
            dx * dx + dy * dy
        };
        let nearest = self.matches.iter().enumerate().min_by_key(|(_, found)| {
            let text = &self.texts[found.span.text];
            let moved = text.line(found.span.start, found.span.end) != anchor.line;
            (moved, distance(found.point()))
        });
        if let Some((index, _)) = nearest {
            self.current = index;
        }
    }

    /// Takes back the last character; `false` if there was none.
    pub fn pop(&mut self) -> bool {
        let popped = self.query.pop().is_some();
        if self.query.is_empty() {
            self.verb_prefix = false;
        }
        popped
    }

    /// Every occurrence of the query in the texts, in no particular order.
    fn spans(&self) -> Vec<(Span, bool)> {
        let query = Folded::new(&self.query);
        let verb_query = Folded::new(self.verb_query());
        self.folded
            .iter()
            .zip(&self.texts)
            .enumerate()
            .flat_map(|(i, (text, read))| {
                let span = |found: Range<u32>| Span {
                    text: i,
                    start: read.start + found.start,
                    end: read.start + found.end,
                };
                let literal: Vec<_> = text.find(query.as_str()).map(span).collect();
                let verbs = self.verb_prefix.then(|| {
                    text.find(verb_query.as_str())
                        .map(span)
                        // `.hello` has one literal match, not another on `hello`.
                        .filter(|found| {
                            !literal
                                .iter()
                                .any(|full| full.start < found.start && full.end == found.end)
                        })
                        .collect::<Vec<_>>()
                });
                literal
                    .into_iter()
                    .map(|span| (span, false))
                    .chain(verbs.into_iter().flatten().map(|span| (span, true)))
            })
            .collect()
    }

    /// The occurrences of the query whose place isn't known yet: what to
    /// ask the app before [`Search::update`].
    pub fn wanted(&self) -> Vec<Span> {
        let mut spans: Vec<_> = self.spans().into_iter().map(|(span, _)| span).collect();
        spans.retain(|span| !self.located.contains_key(span));
        spans
    }

    /// What the app said about `spans`: for each, its boxes, a line each.
    /// One it had no time for (`None`) stays wanted.
    pub fn located(&mut self, spans: &[Span], boxes: Vec<Located>) {
        let answered = spans.iter().copied().zip(boxes);
        self.located
            .extend(answered.filter_map(|(span, boxes)| Some((span, boxes?))));
    }

    /// The first word character at each eligible start: the spans a one-letter query
    /// finds, so once located, typing that letter asks the app nothing.
    pub fn word_starts(&self) -> Vec<Span> {
        self.folded
            .iter()
            .zip(&self.texts)
            .enumerate()
            .flat_map(|(i, (text, read))| {
                text.starts.iter().filter_map(move |&at| {
                    if !text.text[at..].chars().next().is_some_and(in_word) {
                        return None;
                    }
                    let start = read.start + text.from[at];
                    Some(Span {
                        text: i,
                        start,
                        end: start + 1,
                    })
                })
            })
            .collect()
    }

    /// Keeps where `spans`, located, show: what [`Search::starts`] gives.
    /// Only a box the app gave counts, never a fallback to the text's own:
    /// a mark must sit on its letter.
    pub fn mark_starts(&mut self, spans: &[Span], shows: &dyn Fn(usize, Point) -> bool) {
        self.starts = spans
            .iter()
            .filter_map(|span| {
                let text = &self.texts[span.text];
                let part = text.clip(*self.located.get(span)?.first()?)?;
                shows(text.window, part.center()).then_some(part)
            })
            .collect();
    }

    /// Where each word's first letter shows, if [`Search::mark_starts`]
    /// was asked.
    pub fn starts(&self) -> &[Rect] {
        &self.starts
    }

    /// The matches for the query as it is now, the first one current. A
    /// match's parts are its boxes cut to where its text can show, and
    /// those whose middle `shows`, given the text's window; a match with
    /// none left is out. They're in reading order, top to bottom, then left
    /// to right, by their first parts' middles, as tags are. One place
    /// reported twice (a label and its parent with the same text) is one
    /// match.
    pub fn update(&mut self, shows: &dyn Fn(usize, Point) -> bool) {
        let mut matches: Vec<Match> = self
            .spans()
            .into_iter()
            .filter_map(|(span, verb)| {
                let text = &self.texts[span.text];
                let boxes = self.located.get(&span)?;
                let parts = visible(text, boxes)
                    .into_iter()
                    .filter(|part| shows(text.window, part.center()))
                    .collect::<Vec<_>>();
                let whole = boxes.is_empty();
                (!parts.is_empty()).then_some(Match {
                    span,
                    parts,
                    verb,
                    whole,
                })
            })
            .collect();
        matches.sort_by_key(|m| (m.point().y, m.point().x));
        let mut kept: Vec<Match> = Vec::with_capacity(matches.len());
        for found in matches {
            let again = kept
                .iter()
                .any(|k| k.parts[0].contains(found.point()) && found.parts[0].contains(k.point()));
            if !again {
                kept.push(found);
            }
        }
        self.matches = kept;
        self.current = 0;
    }

    pub fn matches(&self) -> &[Match] {
        &self.matches
    }

    /// The current match, if there's any match.
    pub fn current(&self) -> Option<&Match> {
        self.matches.get(self.current)
    }

    /// Which match is current, from 1, and how many there are: `3/7`, and
    /// `0/0` with none.
    pub fn position(&self) -> (usize, usize) {
        let count = self.matches.len();
        (if count == 0 { 0 } else { self.current + 1 }, count)
    }

    /// The next match, from the last back to the first.
    pub fn next(&mut self) {
        if !self.matches.is_empty() {
            self.current = (self.current + 1) % self.matches.len();
        }
    }

    /// The previous match, from the first round to the last.
    pub fn previous(&mut self) {
        if !self.matches.is_empty() {
            self.current = (self.current + self.matches.len() - 1) % self.matches.len();
        }
    }

    /// Selects the nearest match in the half-plane ahead of `direction`,
    /// without wrapping. True when arrows belong to matches, even at an
    /// edge; false when they should move the pointer instead.
    pub fn navigate(&mut self, direction: Point) -> bool {
        if self.verb_query().is_empty() {
            return false;
        }
        let Some(current) = self.current() else {
            return false;
        };
        let at = current.point();
        let (x, y) = (
            i128::from(direction.x.signum()),
            i128::from(direction.y.signum()),
        );
        let next = self
            .matches
            .iter()
            .enumerate()
            .filter_map(|(index, found)| {
                let point = found.point();
                let dx = i128::from(point.x) - i128::from(at.x);
                let dy = i128::from(point.y) - i128::from(at.y);
                let forward = dx * x + dy * y;
                (forward > 0).then_some((dx * dx + dy * dy, index))
            })
            .min();
        if let Some((_, index)) = next {
            self.current = index;
        }
        true
    }
}

/// The parts of a match's `boxes` that can show: each cut to its text's
/// area and object box. A short text whose app gave no character box is
/// matched on its own box.
fn visible(text: &Text, boxes: &[Rect]) -> Vec<Rect> {
    let fallback = [text.rect];
    let boxes = if boxes.is_empty() && text.content.chars().count() <= SHORT {
        &fallback[..]
    } else {
        boxes
    };
    boxes.iter().filter_map(|&b| text.clip(b)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where `query` is in `text`, folded as a search would fold both: the
    /// character ranges as `(start, end)`.
    fn find(text: &str, query: &str) -> Vec<(u32, u32)> {
        find_from(text, query, MatchStart::Word)
    }

    fn find_from(text: &str, query: &str, boundary: MatchStart) -> Vec<(u32, u32)> {
        let folded = Folded::with_start(text, boundary);
        let query = Folded::new(query);
        folded
            .find(query.as_str())
            .map(|r| (r.start, r.end))
            .collect()
    }

    #[test]
    fn accents_fold_both_ways() {
        assert_eq!(find("άλλο", "α"), [(0, 1)]);
        assert_eq!(find("été été", "e"), [(0, 1), (4, 5)]);
        assert_eq!(
            find("cafe", "café"),
            [(0, 4)],
            "an accent typed is folded too"
        );
        assert_eq!(
            find("naïve café", "cafe"),
            [(6, 10)],
            "offsets count characters"
        );
    }

    #[test]
    fn case_is_ignored() {
        assert_eq!(find("contact Control", "con"), [(0, 3), (8, 11)]);
        assert_eq!(find("contact Control", "Con"), [(0, 3), (8, 11)]);
        assert_eq!(find("ΑΛΛΟ", "αλλο"), [(0, 4)]);
        assert_eq!(find("λόγος", "λογοσ"), [(0, 5)], "a final sigma is a sigma");
        assert_eq!(find("İstanbul", "ist"), [(0, 3)], "a dotted capital I");
    }

    #[test]
    fn white_space_runs_are_one_space() {
        assert_eq!(find("Save\n   as", "save as"), [(0, 10)]);
        assert_eq!(find("a  b", "a b"), [(0, 4)]);
    }

    #[test]
    fn an_empty_query_finds_nothing_and_matches_never_overlap() {
        assert_eq!(find("abc", ""), []);
        assert_eq!(find("aa aa aa", "aa aa"), [(0, 5)]);
        assert_eq!(find("--a--a", "--a"), [(0, 3), (3, 6)]);
    }

    #[test]
    fn a_query_starts_where_a_word_does() {
        assert_eq!(find("contact Control falcon", "con"), [(0, 3), (8, 11)]);
        assert_eq!(find("Save file", "fi"), [(5, 7)]);
        assert_eq!(find("Save file", "ave"), []);
        assert_eq!(find("Save file", "save fi"), [(0, 7)], "into a phrase");
        assert_eq!(find("can't", "t"), [], "an apostrophe keeps the word");
        assert_eq!(find("'quoted'", "quo"), [(1, 4)]);
        assert_eq!(find("file-name/path", "name"), [(5, 9)]);
        assert_eq!(find("file-name/path", "path"), [(10, 14)]);
        assert_eq!(find("snake_case camelCase", "case"), []);
        assert_eq!(find("άλλο", "αλ"), [(0, 2)]);
        assert_eq!(find("e\u{301}te", "ete"), [(0, 4)], "a combining accent");
        assert_eq!(find("x2 22", "2"), [(3, 4)], "numbers are words too");
    }

    #[test]
    fn a_query_that_starts_with_punctuation_is_found_anywhere() {
        assert_eq!(find("run --help", "--help"), [(4, 10)]);
        assert_eq!(find("~/home", "/home"), [(1, 6)]);
    }

    #[test]
    fn hebrew_points_and_final_letters_fold() {
        assert_eq!(find("שָׁלוֹם", "שלום"), [(0, 7)], "points dropped");
        assert_eq!(find("שלום עולם", "עולמ"), [(5, 9)], "final mem is mem");
        assert_eq!(find("שלום", "של"), [(0, 2)]);
    }

    #[test]
    fn vowel_signs_that_change_the_letter_stay() {
        assert_eq!(find("किताब", "कि"), [(0, 2)]);
        assert_eq!(find("किताब", "का"), [], "a different vowel");
        assert_eq!(find("كِتَاب", "كتاب"), [(0, 6)], "Arabic vowel marks drop");
        assert_eq!(find("がっこう", "かっ"), [], "voicing changes the kana");
    }

    #[test]
    fn scripts_without_spaces_match_anywhere() {
        assert_eq!(find("สวัสดีครับ", "ครับ"), [(6, 10)]);
        assert_eq!(find("東京都に住む", "京都"), [(1, 3)]);
        assert_eq!(
            find_from("東京都", "京都", MatchStart::Line),
            [],
            "line mode keeps its starts"
        );
    }

    #[test]
    fn line_matching_uses_original_breaks_and_skips_indentation_and_quotes() {
        let content = "Save file\r\n \t'Άλλο αρχείο'\n\nNext";
        let find = |query| find_from(content, query, MatchStart::Line);
        assert_eq!(find("save"), [(0, 4)]);
        assert_eq!(find("file"), []);
        assert_eq!(find("αλλο"), [(14, 18)]);
        assert_eq!(find("'αλλο"), [(13, 18)]);
        assert_eq!(find("αρχ"), []);
        assert_eq!(find("next"), [(28, 32)]);
        assert_eq!(
            find_from("Save\n    file", "save fi", MatchStart::Line),
            [(0, 11)],
            "queries can cross lines"
        );
        for separator in ['\r', '\u{85}', '\u{2028}', '\u{2029}'] {
            assert_eq!(
                find_from(&format!("Save{separator}Next"), "next", MatchStart::Line),
                [(5, 9)]
            );
        }
    }

    #[test]
    fn sentence_matching_uses_unicode_boundaries_and_original_character_offsets() {
        let content = "Café noir. Άλλο εδώ! Third part? 保存。 Next.";
        let find = |query| find_from(content, query, MatchStart::Sentence);
        assert_eq!(find("cafe"), [(0, 4)]);
        assert_eq!(find("αλλο"), [(11, 15)]);
        assert_eq!(find("third"), [(21, 26)]);
        assert_eq!(find("保存"), [(33, 35)]);
        assert_eq!(find("next"), [(37, 41)]);
        for query in ["noir", "εδω", "part", "存"] {
            assert_eq!(find(query), [], "{query} is inside a sentence");
        }
        assert_eq!(
            find_from("Value 3.14 stays. Next.", "14", MatchStart::Sentence),
            [],
            "a decimal point does not end a sentence"
        );
        assert_eq!(
            find_from("First word. Next", "first word. ne", MatchStart::Sentence),
            [(0, 14)],
            "queries can cross sentences"
        );
    }

    #[test]
    fn punctuation_queries_respect_line_and_sentence_starts() {
        assert_eq!(
            find_from("run --help\n --help", "--help", MatchStart::Line),
            [(12, 18)]
        );
        assert_eq!(
            find_from("'First word.' 'Second word!'", "'sec", MatchStart::Sentence),
            [(14, 18)]
        );
        for boundary in [MatchStart::Line, MatchStart::Sentence] {
            assert_eq!(find_from("word /path", "/path", boundary), []);
            assert_eq!(find_from("   \n\t\r\n", "", boundary), []);
            assert_eq!(find_from("\u{301}Été", "ete", boundary), [(1, 4)]);
        }
    }

    #[test]
    fn selected_boundaries_apply_to_markers_and_literal_and_verb_queries() {
        for (boundary, expected) in [
            (MatchStart::Line, vec![41, 70]),
            (MatchStart::Sentence, vec![41, 55, 70]),
        ] {
            let mut read = text(
                "'Alpha beta.' '_Alpha more.'\n Alpha end",
                Rect::new(0, 0, 600, 20),
            );
            read.start = 40;
            let mut search = Search::with_start(vec![read], boundary);
            let starts: Vec<_> = search.word_starts().iter().map(|span| span.start).collect();
            assert_eq!(starts, expected);
            search.push_verb('_');
            for c in "alpha".chars() {
                search.push(c);
            }
            let spans = search.spans();
            let literal = spans.iter().filter(|(_, verb)| !verb).count();
            let verbs = spans.iter().filter(|(_, verb)| *verb).count();
            assert_eq!(literal, usize::from(boundary == MatchStart::Sentence));
            assert_eq!(verbs, 2);
        }
    }

    fn text(content: &str, rect: Rect) -> Text {
        Text {
            place: Place::Object(0),
            window: 0,
            name: String::new(),
            rect,
            area: Rect::new(0, 0, 1000, 1000),
            start: 0,
            content: content.into(),
        }
    }

    /// Answers every wanted span with one box per character offset, 10 px
    /// a character on its text's own row.
    fn locate(search: &mut Search) {
        let wanted = search.wanted();
        let boxes = wanted
            .iter()
            .map(|s| {
                let y = search.texts[s.text].rect.y;
                #[allow(clippy::cast_possible_wrap)]
                let (x, w) = (s.start as i32 * 10, (s.end - s.start) as i32 * 10);
                vec![Rect::new(x, y, w, 10)]
            })
            .map(Some)
            .collect();
        search.located(&wanted, boxes);
    }

    fn everywhere(_: usize, _: Point) -> bool {
        true
    }

    #[test]
    fn symbol_prefixes_keep_literal_and_verb_spans_distinct() {
        for symbol in ['_', '.', '/', '§', '🦀'] {
            let content = format!("{symbol}hello.md hellooooo");
            let mut search = Search::new(vec![text(&content, Rect::new(0, 0, 300, 20))]);
            search.push_verb(symbol);
            "hello".chars().for_each(|c| search.push(c));
            locate(&mut search);
            search.update(&everywhere);
            let found: Vec<_> = search
                .matches()
                .iter()
                .map(|found| (found.span.start, found.span.end, found.verb))
                .collect();
            assert_eq!(found, [(0, 6, false), (10, 15, true)], "{symbol}");
        }
    }

    #[test]
    fn unbound_symbols_are_literal_and_symbols_inside_queries_stay_literal() {
        for query in ["_hello", ".hello", "hello_world"] {
            let mut search = Search::new(vec![text(query, Rect::new(0, 0, 300, 20))]);
            query.chars().for_each(|c| search.push(c));
            locate(&mut search);
            search.update(&everywhere);
            assert_eq!(search.matches().len(), 1, "{query}");
            assert!(!search.current().unwrap().verb);
        }
    }

    #[test]
    fn word_starts_are_what_a_first_letter_finds_and_only_shown_ones_mark() {
        let mut search = Search::new(vec![
            text("Save as… can't", Rect::new(0, 0, 200, 10)),
            text("é-x", Rect::new(0, 20, 200, 10)),
        ]);
        let spans = search.word_starts();
        let at: Vec<_> = spans.iter().map(|s| (s.text, s.start, s.end)).collect();
        assert_eq!(at, [(0, 0, 1), (0, 5, 6), (0, 9, 10), (1, 0, 1), (1, 2, 3)]);
        search.push('a');
        assert!(
            search.wanted().iter().all(|s| spans.contains(s)),
            "a first letter's matches are word starts"
        );
        let boxes = spans
            .iter()
            .map(|s| {
                #[allow(clippy::cast_possible_wrap)]
                let x = s.start as i32 * 10;
                let y = search.texts[s.text].rect.y;
                // The app can't say for the last one.
                if s.text == 1 && s.start == 2 {
                    vec![]
                } else {
                    vec![Rect::new(x, y, 10, 10)]
                }
            })
            .map(Some)
            .collect();
        search.located(&spans, boxes);
        assert!(search.wanted().is_empty(), "typing `a` asks nothing more");
        // The first text's window is covered past x = 80.
        search.mark_starts(&spans, &|window, at| window == 1 || at.x < 80);
        assert_eq!(
            search.starts(),
            [
                Rect::new(0, 0, 10, 10),
                Rect::new(50, 0, 10, 10),
                Rect::new(0, 20, 10, 10)
            ]
        );
    }

    #[test]
    fn matches_come_in_reading_order_and_navigation_wraps() {
        let mut search = Search::new(vec![
            text("down here con", Rect::new(0, 100, 200, 10)),
            text("con up con", Rect::new(0, 0, 200, 10)),
        ]);
        "con".chars().for_each(|c| search.push(c));
        locate(&mut search);
        search.update(&everywhere);
        let starts: Vec<(usize, u32)> = search
            .matches()
            .iter()
            .map(|m| (m.span.text, m.span.start))
            .collect();
        assert_eq!(starts, [(1, 0), (1, 7), (0, 10)], "top line first");
        assert_eq!(search.position(), (1, 3));
        search.previous();
        assert_eq!(search.position(), (3, 3), "back from the first is the last");
        search.next();
        assert_eq!(search.position(), (1, 3), "on from the last is the first");
    }

    #[test]
    fn a_reread_keeps_the_query_and_the_current_line_through_a_scroll() {
        let mut before = Search::new(vec![
            text("cargo build", Rect::new(0, 0, 200, 10)),
            text("cargo test", Rect::new(0, 10, 200, 10)),
        ]);
        "cargo".chars().for_each(|c| before.push(c));
        locate(&mut before);
        before.update(&everywhere);
        before.next();
        let anchor = before.anchor().expect("a current match");

        // One line up, and a new match where the current one was.
        let mut after = Search::new(vec![
            text("cargo build", Rect::new(0, -10, 200, 10)),
            text("cargo test", Rect::new(0, 0, 200, 10)),
            text("cargo run", Rect::new(0, 10, 200, 10)),
        ]);
        after.retype(&before);
        locate(&mut after);
        after.update(&everywhere);
        after.keep(&anchor);
        assert_eq!(after.query(), "cargo");
        assert_eq!(
            after.current().map(|m| m.span.text),
            Some(1),
            "its line, moved"
        );
        assert_eq!(after.current().map(|m| m.parts[0].y), Some(0));

        // Its line gone: the nearest match to where it was.
        let mut gone = Search::new(vec![text("cargo run", Rect::new(0, 20, 200, 10))]);
        gone.retype(&before);
        locate(&mut gone);
        gone.update(&everywhere);
        gone.keep(&anchor);
        assert_eq!(gone.position(), (1, 1));
    }

    #[test]
    fn a_line_runs_between_breaks() {
        let read = Text {
            start: 4,
            ..text("one\ntwo three\nfour", Rect::new(0, 0, 10, 10))
        };
        assert_eq!(read.line(8, 11), "two three");
        assert_eq!(read.line(4, 5), "one");
        assert_eq!(read.line(20, 22), "four");
    }

    fn spatial_search(points: &[(i32, i32)]) -> Search {
        let mut search = Search::new(
            points
                .iter()
                .map(|&(x, y)| text("word", Rect::new(x, y, 20, 10)))
                .collect(),
        );
        search.push('w');
        let spans = search.wanted();
        let boxes = spans
            .iter()
            .map(|s| vec![search.texts[s.text].rect])
            .map(Some)
            .collect();
        search.located(&spans, boxes);
        search.update(&everywhere);
        search
    }

    #[test]
    fn arrows_select_matches_in_space_and_stay_at_edges() {
        let mut search = spatial_search(&[
            (0, 0),
            (100, 0),
            (200, 0),
            (0, 100),
            (100, 100),
            (200, 100),
            (0, 200),
            (100, 200),
            (200, 200),
        ]);
        for (direction, expected) in [
            (Point::new(0, -10), 1),
            (Point::new(-10, 0), 3),
            (Point::new(10, 0), 5),
            (Point::new(0, 10), 7),
        ] {
            search.current = 4;
            assert!(search.navigate(direction));
            assert_eq!(search.position(), (expected + 1, 9));
            assert!(
                search.navigate(direction),
                "an edge still consumes the arrow"
            );
            assert_eq!(search.position(), (expected + 1, 9), "no wrapping");
            assert_eq!(search.query(), "w", "navigation keeps the query");
        }
        search.current = 8;
        search.next();
        assert_eq!(search.position(), (1, 9), "Tab still wraps");
        search.previous();
        assert_eq!(search.position(), (9, 9), "Shift+Tab still wraps");
    }

    #[test]
    fn arrows_reach_offset_matches_anywhere_in_the_requested_direction() {
        for (direction, offset, farther, behind, beside) in [
            (
                Point::new(0, -1),
                (400, 290),
                (300, 50),
                (310, 310),
                (310, 300),
            ),
            (
                Point::new(0, 1),
                (400, 310),
                (300, 550),
                (310, 290),
                (310, 300),
            ),
            (
                Point::new(-1, 0),
                (290, 400),
                (50, 300),
                (310, 310),
                (300, 310),
            ),
            (
                Point::new(1, 0),
                (310, 400),
                (550, 300),
                (290, 310),
                (300, 310),
            ),
        ] {
            let mut search = spatial_search(&[(300, 300), offset, farther, behind, beside]);
            search.current = search
                .matches
                .iter()
                .position(|m| m.span.text == 0)
                .unwrap();
            assert!(search.navigate(direction));
            assert_eq!(
                search.current().unwrap().span.text,
                1,
                "choose the closest match in {direction:?}, even far off-axis"
            );
        }
    }

    #[test]
    fn arrows_choose_nearby_matches_in_their_direction_and_repeat() {
        let mut search = spatial_search(&[(0, 0), (100, 5), (10, 100), (20, 200)]);
        assert!(search.navigate(Point::new(0, 1)));
        assert_eq!(
            search.current().unwrap().point(),
            Point::new(110, 10),
            "Down includes the closest match even when it is mostly to the right"
        );
        assert!(search.navigate(Point::new(0, 1)));
        assert_eq!(
            search.current().unwrap().point(),
            Point::new(20, 105),
            "held arrows continue from the newly selected match"
        );
        assert!(search.navigate(Point::new(0, 1)));
        assert_eq!(search.current().unwrap().point(), Point::new(30, 205));
        assert!(search.navigate(Point::new(0, 1)));
        assert_eq!(search.current().unwrap().point(), Point::new(30, 205));

        let mut search = spatial_search(&[(0, 0), (100, 100), (200, 200)]);
        assert!(search.navigate(Point::new(1, 1)), "combined held arrows");
        assert_eq!(search.position(), (2, 3));
        assert!(
            search.navigate(Point::new(0, 0)),
            "opposite held arrows cancel"
        );
        assert_eq!(search.position(), (2, 3));
        assert!(search.navigate(Point::new(1, 1)));
        assert_eq!(search.position(), (3, 3));
    }

    #[test]
    fn arrows_move_the_pointer_without_a_query_or_match() {
        let direction = Point::new(1, 0);
        let mut search = spatial_search(&[(0, 0)]);
        assert!(
            search.navigate(direction),
            "one match consumes arrows at its edge"
        );
        search.pop();
        search.update(&everywhere);
        assert!(!search.navigate(direction), "empty input");
        search.push_verb('_');
        search.update(&everywhere);
        assert!(!search.navigate(direction), "just a verb");
        search.push('z');
        search.update(&everywhere);
        assert!(!search.navigate(direction), "no matches");

        let mut literal = Search::new(vec![text("_word", Rect::new(0, 0, 100, 10))]);
        literal.push_verb('_');
        locate(&mut literal);
        literal.update(&everywhere);
        assert!(
            literal.current().is_some(),
            "the symbol also matches literally"
        );
        assert!(
            !literal.navigate(direction),
            "a verb alone still moves the pointer"
        );
        literal.push('w');
        locate(&mut literal);
        literal.update(&everywhere);
        assert!(
            literal.navigate(direction),
            "a verb and query navigate matches"
        );
    }

    #[test]
    fn a_query_edit_asks_only_for_new_spans_and_starts_at_the_first() {
        let mut search = Search::new(vec![text("contact control", Rect::new(0, 0, 200, 10))]);
        "co".chars().for_each(|c| search.push(c));
        assert_eq!(search.wanted().len(), 2);
        locate(&mut search);
        search.update(&everywhere);
        search.next();
        search.push('n');
        assert_eq!(search.wanted().len(), 2, "con is a longer span: asked once");
        locate(&mut search);
        search.update(&everywhere);
        assert_eq!(search.position(), (1, 2), "an edit selects the first");
        search.pop();
        assert!(search.wanted().is_empty(), "co was asked before");
        assert!(search.pop() && search.pop() && !search.pop());
        search.update(&everywhere);
        assert_eq!(search.position(), (0, 0), "nothing typed, nothing current");
        search.next();
        assert_eq!(search.current(), None);
    }

    #[test]
    fn hidden_parts_go_and_short_texts_fall_back_to_their_box() {
        let label = Rect::new(500, 500, 60, 20);
        let mut search = Search::new(vec![
            text("OK", label),
            text("ok but scrolled away", Rect::new(0, 2000, 300, 20)),
            text("covered ok", Rect::new(0, 0, 300, 20)),
        ]);
        search.push('o');
        search.push('k');
        let wanted = search.wanted();
        let boxes = wanted
            .iter()
            .map(|s| match s.text {
                // The app can't say where in the label.
                0 => Vec::new(),
                1 => vec![Rect::new(0, 2000, 20, 20)],
                _ => vec![Rect::new(80, 0, 20, 20)],
            })
            .map(Some)
            .collect();
        search.located(&wanted, boxes);
        search.update(&|_, at: Point| at.x != 90);
        let parts: Vec<&[Rect]> = search.matches().iter().map(|m| &m.parts[..]).collect();
        assert_eq!(parts, [&[label][..]], "only the label shows");
        assert!(
            search.matches()[0].whole,
            "on its own box, for the re-check"
        );
    }

    #[test]
    fn a_clipped_title_suffix_has_no_match_or_word_marker() {
        // Firefox reports hidden Sidebery characters beyond the title's box.
        let mut search = Search::new(vec![text("hidden", Rect::new(43, 148, 216, 15))]);
        search.push('h');
        let spans = search.wanted();
        search.located(&spans, vec![Some(vec![Rect::new(294, 148, 24, 15)])]);
        search.update(&everywhere);
        search.mark_starts(&spans, &everywhere);
        assert!(
            search.matches().is_empty(),
            "the suffix is outside the title"
        );
        assert!(search.starts().is_empty(), "its first letter is hidden too");
    }

    #[test]
    fn a_partly_clipped_character_keeps_only_its_visible_part() {
        let mut search = Search::new(vec![text("h", Rect::new(0, 0, 40, 20))]);
        search.push('h');
        let spans = search.wanted();
        search.located(&spans, vec![Some(vec![Rect::new(30, 0, 20, 20)])]);
        search.update(&everywhere);
        search.mark_starts(&spans, &everywhere);
        let shown = Rect::new(30, 0, 10, 20);
        assert_eq!(search.current().expect("part still shows").parts, [shown]);
        assert_eq!(search.starts(), [shown]);
    }

    #[test]
    fn unknown_object_bounds_still_allow_character_geometry() {
        // Firefox also exposes containers with empty or unavailable boxes.
        for bounds in [Rect::new(0, 0, 0, 0), Rect::new(-1, -1, -1, -1)] {
            let mut search = Search::new(vec![text("h", bounds)]);
            search.push('h');
            let spans = search.wanted();
            let shown = Rect::new(30, 0, 10, 20);
            search.located(&spans, vec![Some(vec![shown])]);
            search.update(&everywhere);
            search.mark_starts(&spans, &everywhere);
            assert_eq!(search.current().expect("character shows").parts, [shown]);
            assert_eq!(search.starts(), [shown]);
        }
    }

    #[test]
    fn one_place_reported_twice_is_one_match() {
        let row = Rect::new(0, 0, 200, 10);
        let mut search = Search::new(vec![text("save", row), text("save", row)]);
        search.push('s');
        locate(&mut search);
        search.update(&everywhere);
        assert_eq!(search.matches().len(), 1);
    }

    #[test]
    fn a_wrapped_match_keeps_a_part_per_line() {
        let mut search = Search::new(vec![text("save as", Rect::new(0, 0, 40, 20))]);
        "save as".chars().for_each(|c| search.push(c));
        let wanted = search.wanted();
        let lines = vec![Some(vec![
            Rect::new(0, 0, 40, 10),
            Rect::new(0, 10, 20, 10),
        ])];
        search.located(&wanted, lines);
        search.update(&everywhere);
        let found = search.current().expect("one match");
        assert_eq!(found.parts.len(), 2);
        assert_eq!(
            found.point(),
            Point::new(20, 5),
            "clicked on its first line"
        );
    }

    /// `ab` then a wide `你` on row 0, a line break, `xy` on row 1: cells
    /// 10x20 physical px from (4, 6), at scale 2, in a window at (100, 50).
    fn cells() -> Cells {
        Cells {
            pane: 1,
            window: Point::new(100, 50),
            first: Point::new(4, 6),
            cell: (10, 20),
            scale: (2, 1),
            at: vec![
                (0, 0, 1),
                (0, 1, 2),
                (0, 2, 4),
                (0, 4, 4),
                (1, 0, 1),
                (1, 1, 2),
            ],
        }
    }

    #[test]
    fn cells_give_a_box_per_row_in_logical_px() {
        let cells = cells();
        assert_eq!(cells.boxes(1, 3), [Rect::new(107, 53, 15, 10)]);
        assert_eq!(
            cells.boxes(2, 6),
            [Rect::new(112, 53, 10, 10), Rect::new(102, 63, 10, 10)],
            "the line break has no box"
        );
        assert_eq!(cells.whole(), Rect::new(102, 53, 20, 20));
    }
}

//! The input box as data: what the overlay draws in it, and what `feed`
//! sends to another program, Quickshell's bar for one, to show its own
//! way. Both read the same [`Status`], so they can't disagree.
//!
//! The first line is a list of segments, each with its role and whether
//! it's dimmed; the dimmed ones come first. Joined, they read as the box's
//! first line. The raw values come too: what's typed, the armed verb, a
//! hold.

use serde::Serialize;

use crate::style::{Icon, Notice};

/// What the box says in find mode with nothing typed: the box is always
/// there while a run takes keys, so the mode is never a guess.
pub const FIND: &str = "Type to find";

/// The same in hint mode.
pub const HINTS: &str = "Type a hint";

/// Hint mode's placeholder while nothing on the monitor has a hint: said
/// in the box, as a search field says it found nothing.
pub const NO_HINTS: &str = "No hints here";

/// The key that switches modes with nothing typed, offered beside the
/// placeholder.
pub const SWITCH: &str = "Tab";

/// What a drag's held button says it waits for: whatever is picked next
/// is where it drops.
pub const DROP: &str = "Drop";

/// Line mode's token: every line of text has a tag.
pub const LINES: &str = "Lines";

/// Line mode's placeholder before the first line is picked, and after.
pub const FIRST_LINE: &str = "Choose a line";
pub const LAST_LINE: &str = "Choose the last line";

/// Line mode's placeholder while no line on the monitor can be selected.
pub const NO_LINES: &str = "No text to select here";

/// The input box, whole: which mode, what's typed, its first line, the
/// match count, the message.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Status {
    /// `None` before a run's first round and after its last. Between
    /// rounds the box stays in the run's mode, with nothing typed.
    pub mode: Option<Mode>,
    /// The tag letters typed, in upper case, or the text query.
    pub input: String,
    /// The armed verb's name.
    pub verb: Option<&'static str>,
    /// A drag keeps a button down: whatever is picked next is the drop.
    pub holding: bool,
    /// Line mode: the tags are on lines of text, and pick a range.
    pub lines: bool,
    /// The first line as the box shows it.
    pub segments: Vec<Segment>,
    /// Keys the placeholder offers, drawn as keycaps where the count goes:
    /// [`SWITCH`], then the help key. Empty once something is typed.
    pub keys: Vec<String>,
    /// Text mode's position among its matches, once something is typed.
    pub matches: Option<Matches>,
    /// The windows are being read, and it's taking a while: keys wait,
    /// and the box shows a spinner where the count goes.
    pub loading: bool,
    /// The second line.
    pub info: Option<Message>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Tags,
    Text,
}

/// A run of the first line's text with one meaning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Segment {
    pub role: Role,
    pub text: String,
    pub dimmed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// The armed verb's name, capitalised, and a space when letters
    /// follow: the box draws it as a token.
    Verb,
    /// [`DROP`], while a drag keeps a button down.
    Drop,
    /// [`LINES`], in line mode.
    Lines,
    /// The tag letters typed.
    TagInput,
    Query,
    /// [`FIND`] or [`HINTS`], while nothing is typed.
    Placeholder,
}

/// Which match is current, from 1, of how many: both `None` while the
/// query's matches are being found (`pending`). No match is `0/0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Matches {
    pub current: Option<usize>,
    pub total: Option<usize>,
    pub pending: bool,
}

/// What wayhint has to say, under the first line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Message {
    pub kind: Notice,
    pub text: String,
    /// Each line's icon, for the overlay to draw: a bar gets the words.
    #[serde(skip)]
    pub icons: Vec<Option<Icon>>,
}

impl Message {
    pub fn new(kind: Notice, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
            icons: Vec::new(),
        }
    }

    /// The help key's legend: one `what\tkey` line each, with its icon.
    pub fn legend(lines: impl IntoIterator<Item = (Option<Icon>, String)>) -> Self {
        let (icons, lines): (Vec<_>, Vec<_>) = lines.into_iter().unzip();
        Self {
            kind: Notice::Help,
            text: lines.join("\n"),
            icons,
        }
    }
}

impl Segment {
    fn new(role: Role, text: impl Into<String>, dimmed: bool) -> Self {
        Self {
            role,
            text: text.into(),
            dimmed,
        }
    }

    /// The armed verb, or [`DROP`] while `holding`, capitalised as the
    /// box's token, with `gap` after it.
    fn lead(verb: Option<&str>, holding: bool, gap: &str) -> Option<Self> {
        let (role, name) = if holding {
            (Role::Drop, DROP)
        } else {
            (Role::Verb, verb?)
        };
        let mut letters = name.chars();
        let first = letters.next()?.to_uppercase();
        let text = format!("{first}{}{gap}", letters.as_str());
        Some(Self::new(role, text, true))
    }

    /// The placeholder, and the switch key it offers.
    fn placeholder(text: &str) -> (Self, Vec<String>) {
        (
            Self::new(Role::Placeholder, text, true),
            vec![SWITCH.to_owned()],
        )
    }
}

impl Status {
    /// Nothing typed or armed, in find mode if `text`, else in hint mode:
    /// the box between rounds. [`DROP`] stays in it while `holding`.
    pub fn idle(text: bool, holding: bool) -> Self {
        if text {
            Self::text(None, holding, Some(""), None)
        } else {
            Self::tags(String::new(), None, holding)
        }
    }

    /// With the tags up: `typed`, the letters typed so far, show after
    /// [`DROP`] while `holding`, else after the armed `verb`, both
    /// dimmed. With nothing typed, [`HINTS`], unless a verb is armed: a
    /// drop is still to be picked, a verb is already input.
    pub fn tags(typed: String, verb: Option<&'static str>, holding: bool) -> Self {
        let gap = if typed.is_empty() && !holding {
            ""
        } else {
            " "
        };
        let mut segments: Vec<Segment> = Segment::lead(verb, holding, gap).into_iter().collect();
        if !typed.is_empty() {
            segments.push(Segment::new(Role::TagInput, typed.as_str(), false));
        }
        let mut keys = Vec::new();
        if typed.is_empty() && (segments.is_empty() || holding) {
            let (placeholder, offered) = Segment::placeholder(HINTS);
            segments.push(placeholder);
            keys = offered;
        }
        Self {
            mode: Some(Mode::Tags),
            input: typed,
            verb,
            holding,
            segments,
            keys,
            ..Self::default()
        }
    }

    /// Text mode: [`DROP`] while `holding`, else the armed `verb`, dimmed,
    /// then the `query`. Its `position` is the match count ([`Self::count`]);
    /// `None` while matches are being found. With nothing typed or armed,
    /// or nothing typed for a drop, [`FIND`], dimmed. `query` is `None`
    /// while the windows' text is being read.
    pub fn text(
        verb: Option<&'static str>,
        holding: bool,
        query: Option<&str>,
        position: Option<(usize, usize)>,
    ) -> Self {
        let mut segments: Vec<Segment> = Segment::lead(verb, holding, " ").into_iter().collect();
        let mut keys = Vec::new();
        let pending = Matches {
            current: None,
            total: None,
            pending: true,
        };
        let matches = match query {
            None | Some("") => {
                if segments.is_empty() || holding {
                    let (placeholder, offered) = Segment::placeholder(FIND);
                    segments.push(placeholder);
                    keys = offered;
                }
                query.is_none().then_some(pending)
            }
            Some(query) => {
                segments.push(Segment::new(Role::Query, query, false));
                Some(position.map_or(pending, |(at, of)| Matches {
                    current: Some(at),
                    total: Some(of),
                    pending: false,
                }))
            }
        };
        Self {
            mode: Some(Mode::Text),
            input: query.unwrap_or_default().to_owned(),
            verb,
            holding,
            segments,
            keys,
            matches,
            ..Self::default()
        }
    }

    /// Line mode, in the colour of find mode if `text`, else of hint mode:
    /// the [`LINES`] token, then the tag letters `typed`, or with none,
    /// [`FIRST_LINE`] or, once one is `anchored`, [`LAST_LINE`]. The
    /// placeholder offers the arrows and Enter once a line is picked, and
    /// the `help` key.
    pub fn lines(text: bool, typed: String, anchored: bool, help: Option<&str>) -> Self {
        let mut segments = vec![Segment::new(Role::Lines, format!("{LINES} "), true)];
        let mut keys = Vec::new();
        if typed.is_empty() {
            let placeholder = if anchored { LAST_LINE } else { FIRST_LINE };
            segments.push(Segment::new(Role::Placeholder, placeholder, true));
            if anchored {
                keys = vec!["↑↓".to_owned(), "Enter".to_owned()];
            }
            keys.extend(help.map(str::to_owned));
        } else {
            segments.push(Segment::new(Role::TagInput, typed.as_str(), false));
        }
        Self {
            mode: Some(if text { Mode::Text } else { Mode::Tags }),
            input: typed,
            lines: true,
            segments,
            keys,
            ..Self::default()
        }
    }

    /// The match count as the box shows it, `2 of 5`: `None` before
    /// anything is found, while matches are being found and with none (the
    /// no-match mark says so).
    pub fn count(&self) -> Option<String> {
        let Matches {
            current: Some(at),
            total: Some(of),
            ..
        } = self.matches?
        else {
            return None;
        };
        (of > 0).then(|| format!("{at} of {of}"))
    }

    /// The placeholder, if it shows, offers the help `key` too, after the
    /// switch key.
    #[must_use]
    pub fn offering_help(mut self, key: Option<&str>) -> Self {
        if let (false, Some(key)) = (self.keys.is_empty(), key) {
            self.keys.push(key.to_owned());
        }
        self
    }

    /// [`NO_HINTS`] in place of the placeholder: nothing on the monitor
    /// has a hint. What's typed or armed stays.
    pub fn nothing_to_hint(mut self) -> Self {
        for segment in &mut self.segments {
            if matches!(segment.role, Role::Placeholder) {
                NO_HINTS.clone_into(&mut segment.text);
            }
        }
        self
    }

    /// [`NO_LINES`] in place of line mode's placeholder.
    pub fn nothing_to_select(mut self) -> Self {
        for segment in &mut self.segments {
            if matches!(segment.role, Role::Placeholder) {
                NO_LINES.clone_into(&mut segment.text);
            }
        }
        self
    }

    /// Whether the last key or query matched nothing: the box shows a red
    /// mark where the count goes.
    pub fn missed(&self) -> bool {
        self.info
            .as_ref()
            .is_some_and(|m| m.kind == Notice::NoMatch)
    }

    /// Whether the help key's legend is up.
    pub fn showing_help(&self) -> bool {
        self.info.as_ref().is_some_and(|m| m.kind == Notice::Help)
    }

    /// The first line as one string, and how many of its leading
    /// characters are dimmed; `None` with nothing to show.
    pub fn line(&self) -> Option<(String, usize)> {
        if self.segments.is_empty() {
            return None;
        }
        let text = self.segments.iter().map(|s| s.text.as_str()).collect();
        let dimmed = self
            .segments
            .iter()
            .take_while(|s| s.dimmed)
            .map(|s| s.text.chars().count())
            .sum();
        Some((text, dimmed))
    }

    /// Whether the first line is the placeholder: nothing typed or armed.
    pub fn placeholder(&self) -> bool {
        self.segments
            .iter()
            .any(|s| matches!(s.role, Role::Placeholder))
    }

    /// How many of the first line's leading characters name the armed
    /// verb, or [`DROP`] while a drag is down: drawn as a token.
    pub fn verb_len(&self) -> usize {
        self.segments
            .iter()
            .take_while(|s| matches!(s.role, Role::Verb | Role::Drop | Role::Lines))
            .map(|s| s.text.chars().count())
            .sum()
    }

    /// What the overlay draws of it with the input box shown or not
    /// (`[input] visible`). Hidden, only the legend stays, as it was asked
    /// for: a bar has no room for it. The feed always gets the whole.
    pub fn visible(&self, input: bool) -> Self {
        Self {
            segments: if input {
                self.segments.clone()
            } else {
                Vec::new()
            },
            keys: if input { self.keys.clone() } else { Vec::new() },
            info: self.info.clone().filter(|_| input || self.showing_help()),
            ..self.clone()
        }
    }
}

#[cfg(test)]
impl Status {
    /// A first line of plain `text`, and nothing else.
    pub fn plain(text: &str) -> Self {
        Self {
            segments: vec![Segment::new(Role::Query, text, false)],
            ..Self::default()
        }
    }

    /// Only a message.
    pub fn saying(kind: Notice, text: &str) -> Self {
        Self {
            info: Some(Message::new(kind, text)),
            ..Self::default()
        }
    }

    /// A first line of `dimmed` then `rest`.
    pub fn dimmed(dimmed: &str, rest: &str) -> Self {
        Self {
            segments: vec![
                Segment::new(Role::Verb, dimmed, true),
                Segment::new(Role::Query, rest, false),
            ],
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roles(status: &Status) -> Vec<(Role, &str, bool)> {
        status
            .segments
            .iter()
            .map(|s| (s.role, s.text.as_str(), s.dimmed))
            .collect()
    }

    /// The dimmed segments lead, as the overlay draws only a dimmed start.
    fn dimmed_first(status: &Status) -> bool {
        status
            .segments
            .iter()
            .skip_while(|s| s.dimmed)
            .all(|s| !s.dimmed)
    }

    #[test]
    fn line_mode_leads_with_its_token_and_asks_for_the_first_then_the_last_line() {
        let first = Status::lines(true, String::new(), false, Some("?"));
        assert_eq!(first.mode, Some(Mode::Text), "find mode's colour");
        assert_eq!(
            roles(&first),
            [
                (Role::Lines, "Lines ", true),
                (Role::Placeholder, FIRST_LINE, true)
            ]
        );
        assert_eq!(first.keys, ["?"]);
        assert_eq!(first.verb_len(), "Lines ".len(), "drawn as a token");
        let last = Status::lines(false, String::new(), true, Some("?"));
        assert_eq!(last.mode, Some(Mode::Tags));
        assert_eq!(last.line().unwrap().0, format!("Lines {LAST_LINE}"));
        assert_eq!(last.keys, ["↑↓", "Enter", "?"]);
        let typing = Status::lines(true, "F".into(), true, Some("?"));
        assert_eq!(
            roles(&typing),
            [(Role::Lines, "Lines ", true), (Role::TagInput, "F", false)]
        );
        assert!(typing.keys.is_empty() && dimmed_first(&typing));
        let none = Status::lines(true, String::new(), false, None).nothing_to_select();
        assert_eq!(none.line().unwrap().0, format!("Lines {NO_LINES}"));
    }

    #[test]
    fn between_rounds_the_box_keeps_the_runs_mode_and_its_prompt() {
        let find = Status::idle(true, false);
        assert_eq!(find.mode, Some(Mode::Text));
        assert_eq!(roles(&find), [(Role::Placeholder, FIND, true)]);
        assert_eq!((find.matches, find.info), (None, None));
        let hints = Status::idle(false, false);
        assert_eq!(hints.mode, Some(Mode::Tags));
        assert_eq!(roles(&hints), [(Role::Placeholder, HINTS, true)]);
        let empty = hints.nothing_to_hint();
        assert_eq!(roles(&empty), [(Role::Placeholder, NO_HINTS, true)]);
        let typed = Status::tags("A".into(), None, false);
        assert_eq!(typed.clone().nothing_to_hint(), typed);
        // A drag's Drop stays between rounds, so it doesn't blink, with
        // the mode's placeholder after it: the drop is still to be picked.
        for (text, placeholder) in [(true, FIND), (false, HINTS)] {
            let held = Status::idle(text, true).offering_help(Some("?"));
            assert_eq!(
                roles(&held),
                [
                    (Role::Drop, "Drop ", true),
                    (Role::Placeholder, placeholder, true)
                ]
            );
            assert_eq!(held.keys, ["Tab", "?"]);
            assert_eq!(held.verb_len(), DROP.len() + 1);
        }
    }

    #[test]
    fn the_placeholder_offers_the_switch_and_help_keys_and_nothing_else_does() {
        let hints = Status::idle(false, false).offering_help(Some("?"));
        assert_eq!(hints.line().unwrap().0, HINTS);
        assert_eq!(hints.keys, ["Tab", "?"]);
        let find = Status::idle(true, false).offering_help(Some("?"));
        assert_eq!(find.line().unwrap().0, FIND);
        assert_eq!(find.keys, ["Tab", "?"]);
        assert_eq!(Status::idle(false, false).offering_help(None).keys, ["Tab"]);
        let typed = Status::tags("A".into(), None, false);
        assert_eq!(typed.clone().offering_help(Some("?")), typed);
        assert_eq!(typed.keys, [] as [std::string::String; 0]);
        let armed = Status::tags(String::new(), Some("right"), false);
        assert!(
            armed.offering_help(Some("?")).keys.is_empty(),
            "a verb is input"
        );
        assert_eq!(hints.visible(false).keys, [] as [std::string::String; 0]);
        assert!(dimmed_first(&hints));
    }

    #[test]
    fn tag_letters_follow_the_verb_or_drop() {
        let armed = Status::tags("AB".into(), Some("right"), false);
        assert_eq!(
            roles(&armed),
            [(Role::Verb, "Right ", true), (Role::TagInput, "AB", false)]
        );
        assert_eq!(armed.line(), Some(("Right AB".into(), 6)));
        let held = Status::tags("AB".into(), Some("right"), true);
        assert_eq!(
            held.line(),
            Some(("Drop AB".into(), 5)),
            "a drag beats a verb"
        );
        assert_eq!(held.verb, Some("right"), "still armed underneath");
        assert_eq!(
            Status::tags(String::new(), None, false).line(),
            Some((HINTS.into(), HINTS.chars().count())),
            "nothing typed: the mode, dimmed"
        );
        assert_eq!(
            Status::tags("A".into(), None, false).line(),
            Some(("A".into(), 0))
        );
    }

    #[test]
    fn text_mode_reads_then_counts() {
        let reading = Status::text(Some("double"), false, None, None);
        assert_eq!(reading.line(), Some(("Double ".into(), 7)));
        assert_eq!(reading.info, None, "nothing typed yet");
        assert!(reading.matches.unwrap().pending);
        let holding = Status::text(Some("double"), true, Some(""), None);
        assert_eq!(
            holding.line(),
            Some((format!("Drop {FIND}"), 5 + FIND.chars().count())),
            "a drag beats a verb"
        );
        assert!(holding.holding);
        let empty = Status::text(None, false, Some(""), Some((0, 0)));
        assert_eq!(empty.line(), Some((FIND.into(), FIND.chars().count())));
        assert_eq!(empty.matches, None, "nothing typed, nothing counted");
        let found = Status::text(Some("double"), false, Some("αλλ"), Some((1, 2)));
        assert_eq!(
            roles(&found),
            [(Role::Verb, "Double ", true), (Role::Query, "αλλ", false),]
        );
        assert_eq!(found.input, "αλλ");
        assert_eq!(found.info, None, "the count goes in the box");
        assert_eq!(found.count().as_deref(), Some("1 of 2"));
        assert_eq!(
            found.matches,
            Some(Matches {
                current: Some(1),
                total: Some(2),
                pending: false
            })
        );
        let finding = Status::text(None, false, Some("αλλ"), None);
        assert_eq!(finding.line().unwrap().0, "αλλ");
        assert_eq!(finding.count(), None, "no count while finding");
        assert_eq!(
            finding.matches,
            Some(Matches {
                current: None,
                total: None,
                pending: true
            }),
            "unknown counts are null, not zero"
        );
        let plain = Status::text(None, false, Some("x"), Some((0, 0)));
        assert_eq!(roles(&plain), [(Role::Query, "x", false)]);
        assert_eq!(plain.count(), None, "no match: the message says so");
        let single = Status::text(None, false, Some("x"), Some((1, 1)));
        assert_eq!(single.count().as_deref(), Some("1 of 1"));
        assert_eq!(Status::idle(true, false).count(), None);
        let json = serde_json::to_value(&found).unwrap();
        assert_eq!(json["matches"]["total"], 2);
        for status in [reading, empty, found, finding, plain] {
            assert!(dimmed_first(&status), "{status:?}");
        }
    }

    #[test]
    fn hiding_the_box_keeps_only_the_legend() {
        let status = Status {
            info: Some(Message::new(Notice::NoMatch, "No matching hint")),
            ..Status::tags("A".into(), Some("right"), false)
        };
        assert_eq!(status.visible(true), status);
        let hidden = status.visible(false);
        assert_eq!((hidden.line(), hidden.info), (None, None));
        assert_eq!(hidden.input, "A", "the raw values stay");
        let legend = Status {
            info: Some(Message::legend([(None, "Click\tEnter".to_owned())])),
            ..status.clone()
        };
        assert_eq!(legend.visible(false).info, legend.info, "asked for");
    }

    #[test]
    fn it_reads_as_json_a_bar_can_use() {
        let status = Status {
            info: Some(Message::new(Notice::NoMatch, "No matching hint")),
            ..Status::tags("AB".into(), Some("right"), false)
        };
        let json = serde_json::to_value(&status).unwrap();
        assert_eq!(json["mode"], "tags");
        assert_eq!(json["segments"][0]["role"], "verb");
        assert_eq!(json["segments"][1]["role"], "tag_input");
        assert_eq!(json["matches"], serde_json::Value::Null);
        assert_eq!(json["info"]["kind"], "no_match");
        assert_eq!(
            serde_json::to_value(Status::default()).unwrap()["mode"],
            serde_json::Value::Null
        );
    }
}

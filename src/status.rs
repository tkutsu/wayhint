//! The input box as data: what the overlay draws in it, and what `feed`
//! sends to another program, Quickshell's bar for one, to show its own
//! way. Both read the same [`Status`], so they can't disagree.
//!
//! The first line is a list of segments, each with its role and whether
//! it's dimmed; the dimmed ones come first. Joined, they read as the box's
//! first line. The raw values come too: what's typed even when the tags
//! show it instead (`Input::hints` off), the armed verb, a hold.

use serde::Serialize;

use crate::style::{Icon, Notice};

/// What the box says in find mode with nothing typed: the box is always
/// there while a run takes keys, so the mode is never a guess.
pub const FIND: &str = "Type to find";

/// The same in hint mode.
pub const HINTS: &str = "Type a hint";

/// The key that switches modes with nothing typed, offered beside the
/// placeholder.
pub const SWITCH: &str = "Tab";

/// What a held button says it waits for: whatever is picked next lets go.
pub const RELEASE: &str = "Release";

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
    /// A hold keeps a button down: whatever is picked next lets go.
    pub holding: bool,
    /// The first line as the box shows it.
    pub segments: Vec<Segment>,
    /// Keys the placeholder offers, drawn as keycaps where the count goes:
    /// [`SWITCH`], then the help key. Empty once something is typed.
    pub keys: Vec<String>,
    /// Text mode's position among its matches, once something is typed.
    pub matches: Option<Matches>,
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
    /// [`RELEASE`], while a hold keeps a button down.
    Drop,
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

    /// The armed verb, or [`RELEASE`] while `holding`, capitalised as the
    /// box's token, with `gap` after it.
    fn lead(verb: Option<&str>, holding: bool, gap: &str) -> Option<Self> {
        let (role, name) = if holding {
            (Role::Drop, RELEASE)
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
    /// the box between rounds. [`RELEASE`] stays in it while `holding`.
    pub fn idle(text: bool, holding: bool) -> Self {
        if text {
            Self::text(None, holding, Some(""), None)
        } else {
            Self::tags(String::new(), None, holding, true)
        }
    }

    /// With the tags up: `typed`, the letters typed so far, show after
    /// [`RELEASE`] while `holding`, else after the armed `verb`, both
    /// dimmed. Without `hints` the letters stay on the tags, and the line
    /// has only the verb. With nothing typed or armed, [`HINTS`].
    pub fn tags(typed: String, verb: Option<&'static str>, holding: bool, hints: bool) -> Self {
        let shown = if hints { typed.as_str() } else { "" };
        let gap = if shown.is_empty() { "" } else { " " };
        let mut segments: Vec<Segment> = Segment::lead(verb, holding, gap).into_iter().collect();
        if !shown.is_empty() {
            segments.push(Segment::new(Role::TagInput, shown, false));
        }
        let mut keys = Vec::new();
        if segments.is_empty() && typed.is_empty() {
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

    /// Text mode: [`RELEASE`] while `holding`, else the armed `verb`, dimmed,
    /// then the `query`. Its `position` is the match count ([`Self::count`]);
    /// `None` while matches are being found. With nothing typed or armed,
    /// [`FIND`], dimmed. `query` is `None` while the windows' text is being
    /// read.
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
                if segments.is_empty() {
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
            info: None,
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
    /// verb, or [`RELEASE`] while a hold is down: drawn as a token.
    pub fn verb_len(&self) -> usize {
        self.segments
            .iter()
            .take_while(|s| matches!(s.role, Role::Verb | Role::Drop))
            .map(|s| s.text.chars().count())
            .sum()
    }

    /// What the overlay draws of it: the first line only if `input`
    /// (`[input] visible`), the message only if `info` (`[messages]
    /// visible`), but a miss with the first line, as its mark is drawn in
    /// the box. The feed always gets the whole.
    pub fn visible(&self, input: bool, info: bool) -> Self {
        Self {
            segments: if input {
                self.segments.clone()
            } else {
                Vec::new()
            },
            keys: if input { self.keys.clone() } else { Vec::new() },
            info: self
                .info
                .clone()
                .filter(|_| info || (input && self.missed())),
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
    fn between_rounds_the_box_keeps_the_runs_mode_and_its_prompt() {
        let find = Status::idle(true, false);
        assert_eq!(find.mode, Some(Mode::Text));
        assert_eq!(roles(&find), [(Role::Placeholder, FIND, true)]);
        assert_eq!((find.matches, find.info), (None, None));
        let hints = Status::idle(false, false);
        assert_eq!(hints.mode, Some(Mode::Tags));
        assert_eq!(roles(&hints), [(Role::Placeholder, HINTS, true)]);
        // A hold's Release stays between rounds, so it doesn't blink.
        for text in [true, false] {
            let held = Status::idle(text, true);
            assert_eq!(held.segments[0].role, Role::Drop);
            assert!(held.segments[0].text.starts_with(RELEASE));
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
        let typed = Status::tags("A".into(), None, false, true);
        assert_eq!(typed.clone().offering_help(Some("?")), typed);
        assert_eq!(typed.keys, [] as [std::string::String; 0]);
        let armed = Status::tags(String::new(), Some("right"), false, true);
        assert!(
            armed.offering_help(Some("?")).keys.is_empty(),
            "a verb is input"
        );
        assert_eq!(
            hints.visible(false, true).keys,
            [] as [std::string::String; 0]
        );
        assert!(dimmed_first(&hints));
    }

    #[test]
    fn tag_letters_follow_the_verb_or_release() {
        let armed = Status::tags("AB".into(), Some("right"), false, true);
        assert_eq!(
            roles(&armed),
            [(Role::Verb, "Right ", true), (Role::TagInput, "AB", false)]
        );
        assert_eq!(armed.line(), Some(("Right AB".into(), 6)));
        let held = Status::tags("AB".into(), Some("right"), true, true);
        assert_eq!(
            held.line(),
            Some(("Release AB".into(), 8)),
            "a hold beats a verb"
        );
        assert_eq!(held.verb, Some("right"), "still armed underneath");
        assert_eq!(
            Status::tags(String::new(), None, false, true).line(),
            Some((HINTS.into(), HINTS.chars().count())),
            "nothing typed: the mode, dimmed"
        );
        assert_eq!(
            Status::tags("A".into(), None, false, true).line(),
            Some(("A".into(), 0))
        );
    }

    #[test]
    fn without_hints_the_letters_stay_out_of_the_line_but_not_the_input() {
        let status = Status::tags("AB".into(), Some("right"), false, false);
        assert_eq!(status.line(), Some(("Right".into(), 5)));
        assert_eq!(status.input, "AB");
        assert_eq!(Status::tags("AB".into(), None, false, false).line(), None);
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
            Some(("Release ".into(), 8)),
            "a hold beats a verb"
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
    fn hiding_a_line_keeps_the_rest() {
        let status = Status {
            info: Some(Message::new(Notice::NoTargets, "No targets")),
            ..Status::tags("A".into(), Some("right"), false, true)
        };
        assert_eq!(status.visible(true, true), status);
        let no_input = status.visible(false, true);
        assert_eq!(no_input.line(), None);
        assert_eq!(no_input.info, status.info);
        let no_info = status.visible(true, false);
        assert_eq!(no_info.segments, status.segments);
        assert_eq!(no_info.info, None);
        let neither = status.visible(false, false);
        assert_eq!((neither.line(), neither.info), (None, None));
        assert_eq!(neither.input, "A", "the raw values stay");
        let missed = Status {
            info: Some(Message::new(Notice::NoMatch, "No matching hint")),
            ..status.clone()
        };
        assert!(missed.missed() && !status.missed());
        assert_eq!(
            missed.visible(true, false).info,
            missed.info,
            "a miss is marked in the box"
        );
        assert_eq!(missed.visible(false, false).info, None);
    }

    #[test]
    fn it_reads_as_json_a_bar_can_use() {
        let status = Status {
            info: Some(Message::new(Notice::NoTargets, "No targets")),
            ..Status::tags("AB".into(), Some("right"), false, true)
        };
        let json = serde_json::to_value(&status).unwrap();
        assert_eq!(json["mode"], "tags");
        assert_eq!(json["segments"][0]["role"], "verb");
        assert_eq!(json["segments"][1]["role"], "tag_input");
        assert_eq!(json["matches"], serde_json::Value::Null);
        assert_eq!(json["info"]["kind"], "no_targets");
        assert_eq!(
            serde_json::to_value(Status::default()).unwrap()["mode"],
            serde_json::Value::Null
        );
    }
}

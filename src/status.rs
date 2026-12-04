//! The input box as data: what the overlay draws in it, and what `feed`
//! sends to another program, Quickshell's bar for one, to show its own
//! way. Both read the same [`Status`], so they can't disagree.
//!
//! The first line is a list of segments, each with its role and whether
//! it's dimmed; the dimmed ones come first. Joined, they read as the box's
//! first line. The raw values come too: what's typed even when the tags
//! show it instead (`Input::hints` off), the armed verb, a hold.

use serde::Serialize;

use crate::style::Notice;

/// What the box says in find mode with nothing typed: the box is always
/// there while a run takes keys, so the mode is never a guess.
pub const FIND: &str = "Find";

/// The same in hint mode.
pub const HINTS: &str = "Hints";

/// Under [`FIND`], where the match count goes once something is typed:
/// the key to the other mode.
pub const TO_HINTS: &str = "Tab for hints";

/// The same under [`HINTS`].
pub const TO_FIND: &str = "Tab to find";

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
    /// The armed verb's name, and a space when letters follow.
    Verb,
    /// `drop`, while a hold keeps a button down.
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
}

impl Message {
    pub fn new(kind: Notice, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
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
}

impl Status {
    /// Nothing typed or armed, in find mode if `text`, else in hint mode:
    /// the box between rounds.
    pub fn idle(text: bool) -> Self {
        if text {
            Self::text(None, false, Some(""), None)
        } else {
            Self::tags(String::new(), None, false, true)
        }
    }

    /// With the tags up: `typed`, the letters typed so far, show after
    /// `drop` while `holding`, else after the armed `verb`, both dimmed.
    /// Without `hints` the letters stay on the tags, and the line has only
    /// the verb. With nothing typed or armed, [`HINTS`] over [`TO_FIND`].
    pub fn tags(typed: String, verb: Option<&'static str>, holding: bool, hints: bool) -> Self {
        let lead = if holding {
            Some((Role::Drop, "drop"))
        } else {
            verb.map(|verb| (Role::Verb, verb))
        };
        let shown = if hints { typed.as_str() } else { "" };
        let mut segments = Vec::new();
        if let Some((role, name)) = lead {
            let gap = if shown.is_empty() { "" } else { " " };
            segments.push(Segment::new(role, format!("{name}{gap}"), true));
        }
        if !shown.is_empty() {
            segments.push(Segment::new(Role::TagInput, shown, false));
        }
        let idle = segments.is_empty() && typed.is_empty();
        if idle {
            segments.push(Segment::new(Role::Placeholder, HINTS, true));
        }
        Self {
            mode: Some(Mode::Tags),
            input: typed,
            verb,
            holding,
            segments,
            info: idle.then(|| Message::new(Notice::Info, TO_FIND)),
            ..Self::default()
        }
    }

    /// Text mode: `drop` while `holding`, else the armed `verb`, dimmed,
    /// then the `query`. Its
    /// `position` goes in the info line; `None` while matches are being
    /// found. With nothing typed or armed, [`FIND`], dimmed, over
    /// [`TO_HINTS`]. `query` is `None` while the windows' text is being
    /// read.
    pub fn text(
        verb: Option<&'static str>,
        holding: bool,
        query: Option<&str>,
        position: Option<(usize, usize)>,
    ) -> Self {
        let mut segments = Vec::new();
        if holding {
            segments.push(Segment::new(Role::Drop, "drop ", true));
        } else if let Some(verb) = verb {
            segments.push(Segment::new(Role::Verb, format!("{verb} "), true));
        }
        let pending = Matches {
            current: None,
            total: None,
            pending: true,
        };
        let idle = segments.is_empty() && query.is_none_or(str::is_empty);
        let matches = match query {
            None | Some("") => {
                if idle {
                    segments.push(Segment::new(Role::Placeholder, FIND, true));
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
            matches,
            info: if idle {
                Some(Message::new(Notice::Info, TO_HINTS))
            } else {
                query.filter(|query| !query.is_empty()).map(|_| {
                    let text = match position {
                        None => "finding matches".into(),
                        Some((_, 0)) => "0 matches".into(),
                        Some((1, 1)) => "1 match".into(),
                        Some((at, of)) => format!("match {at} of {of}"),
                    };
                    Message::new(Notice::Info, text)
                })
            },
        }
    }

    /// Under the placeholder, if it shows, the help `key` follows the key
    /// to the other mode: `Tab to find · / for help`.
    #[must_use]
    pub fn offering_help(mut self, key: Option<&str>) -> Self {
        let placeholder = self.segments.iter().any(|s| s.role == Role::Placeholder);
        if let (true, Some(key), Some(info)) = (placeholder, key, &mut self.info) {
            info.text = format!("{} · {key} for help", info.text);
        }
        self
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

    /// How many of the first line's leading characters name the armed
    /// verb, or `drop` while a hold is down: drawn in the verb colour.
    pub fn verb_len(&self) -> usize {
        self.segments
            .iter()
            .take_while(|s| matches!(s.role, Role::Verb | Role::Drop))
            .map(|s| s.text.chars().count())
            .sum()
    }

    /// What the overlay draws of it: the first line only if `input`
    /// (`[input] visible`), the message only if `info` (`[messages]
    /// visible`). The feed always gets the whole.
    pub fn visible(&self, input: bool, info: bool) -> Self {
        Self {
            segments: if input {
                self.segments.clone()
            } else {
                Vec::new()
            },
            info: self.info.clone().filter(|_| info),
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
        let find = Status::idle(true);
        assert_eq!(find.mode, Some(Mode::Text));
        assert_eq!(roles(&find), [(Role::Placeholder, FIND, true)]);
        assert_eq!(find.matches, None);
        assert_eq!(find.info, Some(Message::new(Notice::Info, TO_HINTS)));
        let hints = Status::idle(false);
        assert_eq!(hints.mode, Some(Mode::Tags));
        assert_eq!(roles(&hints), [(Role::Placeholder, HINTS, true)]);
    }

    #[test]
    fn under_the_placeholder_go_the_mode_and_help_keys_and_nowhere_else() {
        let hints = Status::idle(false).offering_help(Some("/"));
        assert_eq!(hints.line().unwrap().0, "Hints");
        assert_eq!(hints.info.unwrap().text, "Tab to find · / for help");
        let find = Status::idle(true).offering_help(Some("?"));
        assert_eq!(find.line().unwrap().0, "Find");
        assert_eq!(find.info.unwrap().text, "Tab for hints · ? for help");
        assert_eq!(Status::idle(false).offering_help(None), Status::idle(false));
        let typed = Status::tags("A".into(), None, false, true);
        assert_eq!(typed.info, None);
        assert_eq!(typed.clone().offering_help(Some("/")), typed);
        let armed = Status::text(Some("double"), false, Some(""), None);
        assert_eq!(armed.info, None, "a verb fills the first line");
        let found = Status::text(None, false, Some("x"), Some((1, 1)));
        assert_eq!(found.clone().offering_help(Some("/")), found);
    }

    #[test]
    fn tag_letters_follow_the_verb_or_drop() {
        let armed = Status::tags("AB".into(), Some("right"), false, true);
        assert_eq!(
            roles(&armed),
            [(Role::Verb, "right ", true), (Role::TagInput, "AB", false)]
        );
        assert_eq!(armed.line(), Some(("right AB".into(), 6)));
        let held = Status::tags("AB".into(), Some("right"), true, true);
        assert_eq!(
            held.line(),
            Some(("drop AB".into(), 5)),
            "drop beats a verb"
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
        assert_eq!(status.line(), Some(("right".into(), 5)));
        assert_eq!(status.input, "AB");
        assert_eq!(Status::tags("AB".into(), None, false, false).line(), None);
    }

    #[test]
    fn text_mode_reads_then_counts() {
        let reading = Status::text(Some("double"), false, None, None);
        assert_eq!(reading.line(), Some(("double ".into(), 7)));
        assert_eq!(reading.info, None, "nothing typed yet");
        let loading = Status::text(None, false, None, None);
        assert_eq!(loading.line(), Some((FIND.into(), FIND.chars().count())));
        assert_eq!(loading.info, Some(Message::new(Notice::Info, TO_HINTS)));
        assert!(reading.matches.unwrap().pending);
        let holding = Status::text(Some("double"), true, Some(""), None);
        assert_eq!(
            holding.line(),
            Some(("drop ".into(), 5)),
            "drop beats a verb"
        );
        assert!(holding.holding);
        let empty = Status::text(None, false, Some(""), Some((0, 0)));
        assert_eq!(empty.line(), Some((FIND.into(), FIND.chars().count())));
        assert_eq!(empty.matches, None, "nothing typed, nothing counted");
        let found = Status::text(Some("double"), false, Some("αλλ"), Some((1, 2)));
        assert_eq!(
            roles(&found),
            [(Role::Verb, "double ", true), (Role::Query, "αλλ", false),]
        );
        assert_eq!(found.input, "αλλ");
        assert_eq!(found.info, Some(Message::new(Notice::Info, "match 1 of 2")));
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
        assert_eq!(
            finding.info,
            Some(Message::new(Notice::Info, "finding matches"))
        );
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
        assert_eq!(plain.info, Some(Message::new(Notice::Info, "0 matches")));
        let single = Status::text(None, false, Some("x"), Some((1, 1)));
        assert_eq!(single.info, Some(Message::new(Notice::Info, "1 match")));
        let json = serde_json::to_value(&found).unwrap();
        assert_eq!(json["info"]["kind"], "info");
        assert_eq!(json["matches"]["total"], 2);
        for status in [reading, empty, found, finding, plain] {
            assert!(dimmed_first(&status), "{status:?}");
        }
    }

    #[test]
    fn hiding_a_line_keeps_the_rest() {
        let status = Status {
            info: Some(Message::new(Notice::NoMatch, "no matching hint")),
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
    }

    #[test]
    fn it_reads_as_json_a_bar_can_use() {
        let status = Status {
            info: Some(Message::new(Notice::NoTargets, "no targets")),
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

//! The settings file, `~/.config/wayhint/config.toml`.
//!
//! Two layers, on purpose:
//!
//! - [`File`] is the TOML as written: every field optional, nothing checked
//!   yet. A key it doesn't have (`alpahbet`, or one from a newer build) is
//!   skipped and named in [`Config::skipped`], so one stray line never
//!   stops a run.
//! - [`Config`] is what the rest of wayhint sees: every value resolved and
//!   validated, so no other module ever handles a missing or broken setting.
//!
//! An empty or missing file is all defaults. Everything is decoded once,
//! here, before any keyboard grab, so a typo can never leave you with a
//! grabbed keyboard and no way to type the tags.

use std::{
    borrow::Cow,
    collections::BTreeMap,
    fmt::Write as _,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context as _, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::{
    action::Action,
    desktop::ScanOptions,
    exclude::Exclude,
    keys::{self, DEFAULT_ALPHABET, Key, KeyCode, Layout},
    pixels::Detector,
    status::Message,
    style::{self, Color, Icon, Info, Input, Marks, Position, StartMark, Style},
    text::MatchStart,
};

/// The default config, every setting explained and commented out:
/// `wayhint config --default`, and `config.default.toml` in the repo. A
/// test keeps it equal to the defaults.
pub const DEFAULT: &str = include_str!("../config.default.toml");

/// The file as written. `#[serde(default)]` lets every table and field be
/// left out; `Default` says what "left out" means.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct File {
    keys: FileKeys,
    hints: FileHints,
    pointer: FilePointer,
    pixels: FilePixels,
    scan: FileScan,
    words: FileWords,
    input: FileInput,
    exclude: FileExclude,
}

impl File {
    /// What a scan tags, from `[pixels]`, `[hints]` and `[words]`.
    fn scan_options(&self) -> Result<ScanOptions> {
        self.pixels.validate()?;
        Ok(ScanOptions {
            pixels: match self.pixels.detector {
                Pixels::Full => Some(Detector::Full),
                Pixels::Fast => Some(Detector::Fast),
                Pixels::Off => None,
            },
            terminal_hint: self.pixels.terminal_hint,
            window_hint: self.hints.window_hint.unwrap_or(true),
            hide_hidden: self.hints.hide_hidden.unwrap_or(true),
            icon_names: self.words.icon_names.unwrap_or(false),
            terminals: self.pixels.terminal_processes.clone(),
            exclude: self.exclude.resolve()?,
        })
    }
}

/// `[hints]`: hint mode's tags.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct FileHints {
    auto_accept: Option<bool>,
    window_hint: Option<bool>,
    hide_hidden: Option<bool>,
    /// No tags on targets find mode reaches by their text.
    skip_findable: Option<bool>,
    font: Option<String>,
    size: Option<f32>,
    position: Option<Position>,
    offset: Option<[i32; 2]>,
    /// Hint mode's colour, the tags shaded from it.
    color: Option<Color>,
}

impl FileHints {
    /// The tags' look, before the input box takes its font from it.
    fn resolve(&self) -> Style {
        let base = Style::default();
        let style = Style {
            font: self.font.clone().unwrap_or(base.font),
            size: self.size.unwrap_or(base.size),
            position: self.position.unwrap_or(base.position),
            offset: self.offset.unwrap_or(base.offset),
            ..base
        };
        match self.color {
            Some(accent) => style.tinted(accent),
            None => style,
        }
    }
}

/// `[words]`: find mode.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct FileWords {
    match_start: MatchStart,
    cursor: TextCursor,
    /// Act on the only match left, without Enter.
    auto_accept: bool,
    /// Take back a typed character that leaves no match.
    drop_no_match: Option<bool>,
    /// Search buttons by name even when they show only an icon.
    icon_names: Option<bool>,
    first_character: StartMark,
    /// Find mode's colour, for every mark.
    color: Option<Color>,
}

/// `[input]`: where the box for what's typed goes. It looks the same
/// everywhere, in the tags' font.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct FileInput {
    /// The mode a launch opens in, which the box's dot shows.
    start: StartMode,
    visible: Option<bool>,
    /// Find mode's match count, right-aligned in the box.
    count: Option<bool>,
    /// A see-through box and drag ghost, for a compositor's blur.
    translucent: Option<bool>,
    position: Option<Position>,
    offset: Option<[i32; 2]>,
}

impl FileInput {
    fn resolve(self, tags: &Style) -> Result<Input> {
        let mut base = Input::new(tags);
        if self.translucent.unwrap_or(base.translucent) {
            base = base.glass();
        }
        let style = Style {
            position: self.position.unwrap_or(base.style.position),
            offset: self.offset.unwrap_or(base.style.offset),
            ..base.style
        };
        style.validate_table("input")?;
        if style.position == Position::Auto {
            bail!(
                "[input] position: auto is for hints; give center, top, bottom, left, right or a corner"
            );
        }
        Ok(Input {
            visible: self.visible.unwrap_or(base.visible),
            count: self.count.unwrap_or(base.count),
            translucent: base.translucent,
            style,
        })
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct FileScan {
    /// Ms from the end of one scan to the next while the tags are up, `0`
    /// for no rescans but the one after each click. It doubles, up to 2 s,
    /// while nothing changes (`pick::IDLE_REFRESH`).
    #[serde(rename = "refresh_ms")]
    refresh: Option<u32>,
    /// Logical px between nearby hint centers, `0` to keep every hint.
    #[serde(rename = "merge_distance_px")]
    merge_distance: Option<u16>,
}

/// How often the tags are brought up to date, in ms, unless the file says.
const REFRESH: u32 = 500;
/// The shortest wait between rescans: less only keeps the CPU and the
/// apps busy, a scan taking about this long.
const REFRESH_MIN: u32 = 100;
const MERGE_DISTANCE: u16 = 0;

#[derive(Debug, Deserialize)]
#[serde(default)]
struct FilePixels {
    detector: Pixels,
    terminal_hint: bool,
    terminal_processes: Vec<String>,
}

impl Default for FilePixels {
    fn default() -> Self {
        Self {
            detector: Pixels::default(),
            terminal_hint: false,
            terminal_processes: [
                "kitty",
                "foot",
                "footclient",
                "alacritty",
                "ghostty",
                "com.mitchellh.ghostty",
                "wezterm",
                "wezterm-gui",
                "org.wezfurlong.wezterm",
                "xterm",
            ]
            .map(str::to_owned)
            .into(),
        }
    }
}

impl FilePixels {
    fn validate(&self) -> Result<()> {
        if self
            .terminal_processes
            .iter()
            .any(|name| name.trim().is_empty() || name.contains('/'))
        {
            bail!(
                "[pixels] terminal_processes: use executable names or window classes, without paths or empty names"
            );
        }
        Ok(())
    }
}

/// `[exclude]`: windows that get no hints.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct FileExclude {
    apps: Vec<String>,
    games: Option<bool>,
}

impl FileExclude {
    fn resolve(&self) -> Result<Exclude> {
        if self
            .apps
            .iter()
            .any(|name| name.trim().is_empty() || name.contains('/'))
        {
            bail!(
                "[exclude] apps: use window classes or executable names, without paths or empty names"
            );
        }
        Ok(Exclude {
            apps: self.apps.clone(),
            games: self.games.unwrap_or(Exclude::default().games),
        })
    }
}

/// What a scan tags, for dumps: as a run reads it, without decoding the keys.
pub fn scan_options(explicit: Option<&Path>) -> Result<ScanOptions> {
    unkeyed(explicit)?.scan_options()
}

/// Text dumps use the run's matching boundaries without decoding key bindings.
pub fn match_start(explicit: Option<&Path>) -> Result<MatchStart> {
    Ok(unkeyed(explicit)?.words.match_start)
}

/// The file at `explicit`, else the default one if it's there, else all
/// defaults: undecoded, since the keys need a keymap.
fn unkeyed(explicit: Option<&Path>) -> Result<File> {
    let path = explicit
        .map(Path::to_path_buf)
        .or_else(|| default_path().filter(|p| p.exists()));
    let Some(path) = path else {
        return Ok(File::default());
    };
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("reading config {}", path.display()))?;
    let (file, _) = tables(&text).with_context(|| format!("config {}", path.display()))?;
    Ok(file)
}

/// The file's tables, undecoded, and a sentence for each key this build
/// doesn't know. Those are skipped rather than refused: often they're from
/// a newer build, and the rest of the file still works.
fn tables(text: &str) -> Result<(File, Vec<String>)> {
    // "line 2, cursor: unknown variant ...": the line and its key, without
    // the parser's multi-line snippet, which reads badly in one line.
    let broken = |e: toml::de::Error| {
        let Some(span) = e.span() else {
            return anyhow!("{}", e.message());
        };
        let before = &text[..span.start.min(text.len())];
        let n = before.matches('\n').count() + 1;
        let key = text.lines().nth(n - 1).and_then(|l| l.split_once('='));
        match key.map(|(k, _)| k.trim()).filter(|k| !k.starts_with('[')) {
            Some(key) => anyhow!("line {n}, {key}: {}", e.message()),
            None => anyhow!("line {n}: {}", e.message()),
        }
    };
    let mut unknown = Vec::new();
    let tables = toml::Deserializer::parse(text).map_err(broken)?;
    let file = serde_ignored::deserialize(tables, |path| unknown.push(path.to_string()))
        .map_err(broken)?;
    let skipped = unknown.iter().map(|path| skipped(text, path)).collect();
    Ok((file, skipped))
}

/// What a run says about the unknown key at `path` ("keys.settings").
fn skipped(text: &str, path: &str) -> String {
    let (table, key) = path.rsplit_once('.').unwrap_or(("", path));
    let (what, kind) = if table.is_empty() {
        (format!("[{key}]"), "table")
    } else {
        (format!("\"{key}\" in [{table}]"), "setting")
    };
    let at = line_of(text, table, key).map_or(String::new(), |n| format!(" (line {n})"));
    format!("Skipped {what}{at}: this version of wayhint has no such {kind}.")
}

/// The line, from 1, where `key` is set under `[table]`, or where table
/// `key` starts when `table` is empty. `None` for spellings this doesn't
/// follow, such as dotted keys.
fn line_of(text: &str, table: &str, key: &str) -> Option<usize> {
    let mut current = "";
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        let header = line
            .strip_prefix('[')
            .and_then(|l| l.split_once(']'))
            .map(|(name, _)| name.trim());
        if let Some(header) = header {
            if table.is_empty() && header.split('.').next() == Some(key) {
                return Some(i + 1);
            }
            current = header;
        } else if current == table
            && line
                .split_once('=')
                .is_some_and(|(k, _)| k.trim().trim_matches('"') == key)
        {
            return Some(i + 1);
        }
    }
    None
}

/// Tags for windows with no accessibility tree, found in their pixels:
/// `[pixels] detector`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Pixels {
    /// Both passes: the most targets, the fewest stray tags.
    #[default]
    Full,
    /// One pass instead of two, about half the work, for slower CPUs.
    Fast,
    /// No tags in those windows.
    Off,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct FileKeys {
    /// Tag letters, easiest to press first, as the first layout prints them.
    alphabet: Option<String>,
    aliases: BTreeMap<String, String>,
    /// The action performed by a bare tag or Enter with nothing typed.
    default_action: Option<Action>,
    left: Option<Binding>,
    right: Option<Binding>,
    middle: Option<Binding>,
    double: Option<Binding>,
    triple: Option<Binding>,
    hover: Option<Binding>,
    back: Option<Binding>,
    forward: Option<Binding>,
    scroll_up: Option<Binding>,
    scroll_down: Option<Binding>,
    drag: Option<Binding>,
    repeat: Option<Binding>,
    help: Option<Binding>,
    /// Held, fades the overlay to see what's under it.
    peek: Option<Binding>,
    /// Closes wayhint and opens the settings window.
    settings: Option<Binding>,
    /// Flips `[hints] skip_findable` until the run ends.
    all: Option<Binding>,
    /// Puts a tag on every line of text, to select lines.
    lines: Option<Binding>,
    /// Closing must always have a key.
    close: Option<String>,
}

/// A shortcut key, or `false` to leave it unbound.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Binding {
    Key(String),
    Disabled(bool),
}

impl Binding {
    fn key(&self, command: &str) -> Result<Option<&str>> {
        match self {
            Self::Key(key) if !key.is_empty() => Ok(Some(key)),
            Self::Disabled(false) => Ok(None),
            _ => bail!(
                "[keys] {command}: give a key or false; use default_action for a hint typed alone"
            ),
        }
    }
}

impl FileKeys {
    /// The configured shortcut for an action, if present.
    fn verb(&self, action: Action) -> Option<&Binding> {
        match action {
            Action::Left => &self.left,
            Action::Right => &self.right,
            Action::Middle => &self.middle,
            Action::Double => &self.double,
            Action::Triple => &self.triple,
            Action::Hover => &self.hover,
            Action::Back => &self.back,
            Action::Forward => &self.forward,
            Action::ScrollUp => &self.scroll_up,
            Action::ScrollDown => &self.scroll_down,
            Action::Drag => &self.drag,
        }
        .as_ref()
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct FilePointer {
    restore_on_action: Option<bool>,
    restore_on_exit: Option<bool>,
    move_on_select: bool,
    /// A held drag's hand on what it drops on.
    drag_hand: Option<bool>,
    /// Px per arrow press. `u16`, so serde itself refuses a negative.
    #[serde(rename = "nudge_px")]
    nudge: Option<u16>,
    /// Wheel notches per scroll.
    #[serde(rename = "scroll_steps")]
    scroll: Option<u16>,
    /// Ms the app gets to react to a click before the windows are read
    /// again.
    #[serde(rename = "settle_ms")]
    settle: Option<u16>,
}

/// How far one arrow press moves the pointer, in px, unless the file says.
const NUDGE: u16 = 12;
/// How many wheel notches a scroll turns, unless the file says.
pub const SCROLL: u16 = 2;
/// How long the app gets to react to a click before the rescan, in ms,
/// unless the file says: a menu's opening animation is mostly done by
/// then. What the app changes later, the next refresh picks up.
const SETTLE: u16 = 150;
/// The longest settle, in ms: past this a run feels stuck between clicks.
const SETTLE_MAX: u16 = 2000;

/// Where an action lands on the selected text match: `[words] cursor`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TextCursor {
    Start,
    #[default]
    Center,
    End,
}

/// The mode `wayhint` opens in: `[input] start`. `--hints` always opens
/// hint mode, as a one-off screen.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StartMode {
    #[default]
    Find,
    Hints,
}

impl StartMode {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Find => "find",
            Self::Hints => "hints",
        }
    }
}

/// Default shortcuts by position on the first layout. Capitals leave
/// their lowercase letters available for hints and text.
const DEFAULT_VERBS: [(Action, Option<KeyCode>, bool); 11] = [
    (Action::Left, None, false),
    (Action::Right, Some(KeyCode::from_evdev(19)), true),
    (Action::Middle, Some(KeyCode::from_evdev(50)), true),
    (Action::Double, Some(KeyCode::from_evdev(32)), true),
    (Action::Triple, Some(KeyCode::from_evdev(20)), true),
    (Action::Hover, Some(KeyCode::from_evdev(35)), true),
    (Action::Back, Some(KeyCode::from_evdev(48)), true),
    (Action::Forward, Some(KeyCode::from_evdev(33)), true),
    (Action::ScrollUp, Some(KeyCode::from_evdev(104)), false),
    (Action::ScrollDown, Some(KeyCode::from_evdev(109)), false),
    (Action::Drag, Some(KeyCode::from_evdev(34)), true),
];

/// What picks a hint: its letters, and Enter without `auto_accept`.
const fn hint_pick(auto_accept: bool) -> &'static str {
    if auto_accept { "hint" } else { "hint Enter" }
}

/// `label` as the legend shows it: a lone capital gets `⇧`, as a menu
/// shortcut writes Shift, so `⇧R` can't pass for the hint `R`.
fn keycap(label: &str) -> Cow<'_, str> {
    let mut chars = label.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_uppercase() => Cow::Owned(format!("⇧{c}")),
        _ => Cow::Borrowed(label),
    }
}

/// The help key is `?` on US: shifted, so the settings key keeps `/`.
const HELP_KEY: KeyCode = KeyCode::from_evdev(53);
/// The settings key is unshifted `/` on US.
const SETTINGS_KEY: KeyCode = KeyCode::from_evdev(53);
/// The peek key is `P` on US, for peek: shifted, so `p` stays a tag letter.
const PEEK_KEY: KeyCode = KeyCode::from_evdev(25);
/// The all key is `A` on US, for all: shifted, so `a` stays a tag letter.
const ALL_KEY: KeyCode = KeyCode::from_evdev(30);
/// The lines key is `L` on US, for lines: shifted, so `l` stays a tag letter.
const LINES_KEY: KeyCode = KeyCode::from_evdev(38);

/// Keys every mode reads itself, so no verb may take them, and how the
/// message that says so lists them.
const BUILT_IN: [KeyCode; 7] = [
    KeyCode::BACKSPACE,
    KeyCode::ENTER,
    KeyCode::TAB,
    KeyCode::UP,
    KeyCode::DOWN,
    KeyCode::LEFT,
    KeyCode::RIGHT,
];
const BUILT_IN_NAMES: &str = "Backspace, Enter, Tab and the arrows";

/// Everything wayhint needs from the settings, checked.
#[derive(Debug, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent settings, including each mode's acceptance
pub struct Config {
    pub alphabet: Alphabet,
    pub verbs: Verbs,
    /// Act on a completed tag without Enter, including text mode's tags.
    pub hint_auto_accept: bool,
    /// Hint mode leaves out what find mode reaches by its text,
    /// `[hints] skip_findable`.
    pub hint_skip_findable: bool,
    /// The name of the layout the keys were decoded with ("English (US)"),
    /// for `wayhint config`.
    pub layout: String,
    pub style: Style,
    /// Hint mode's colour, `[hints] color`: the tags are shades of it.
    pub hint_color: Color,
    /// Find mode's colour, `[words] color`: every mark is a shade of it.
    pub find_color: Color,
    /// How find mode marks its matches, in shades of `find_color`.
    pub marks: Marks,
    /// The box for an armed verb, `drop` and text mode's query: `[input]`.
    pub input: Input,
    /// The mode `wayhint` opens in: `[input] start`.
    pub start: StartMode,
    /// The box for what wayhint has to say beside the input box.
    pub info: Info,
    /// Where an action lands within a text match: `[words] cursor`.
    pub text_cursor: TextCursor,
    /// Act on the only match left once the query is long enough, without
    /// Enter: `[words] auto_accept`.
    pub text_auto_accept: bool,
    /// Take back a typed character that leaves no match, with a shake:
    /// `[words] drop_no_match`.
    pub text_drop_no_match: bool,
    /// Boundaries where a query may begin: `[words] match_start`.
    pub text_match_start: MatchStart,
    /// Return to the pre-command position after an action: `[pointer] restore_on_action`.
    pub restore_on_action: bool,
    /// Return to the launch position when the session ends: `[pointer] restore_on_exit`.
    pub restore_on_exit: bool,
    /// Move to the current text match before acting: `[pointer] move_on_select`.
    pub move_on_select: bool,
    /// A held drag's hand where it started and its cap on the
    /// current match: `[pointer] drag_hand`.
    pub drag_hand: bool,
    /// Px one arrow press moves the pointer: `[pointer] nudge_px`.
    pub nudge: i32,
    /// Wheel notches one scroll turns: `[pointer] scroll_steps`.
    pub scroll: u16,
    /// How long the app gets to react to a click before the rescan:
    /// `[pointer] settle_ms`.
    pub settle: Duration,
    /// What a scan tags: `[pixels]`, `[hints] window_hint` and
    /// `hide_hidden`, `[words] icon_names`.
    pub scan: ScanOptions,
    /// How long the tags stay up before the windows are scanned again,
    /// `None` for only after a click: `[scan] refresh_ms`.
    pub refresh: Option<Duration>,
    /// Nearby hint centers share one tag: `[scan] merge_distance_px`.
    pub merge_distance: u16,
    /// A sentence for each key in the file this build doesn't know, which
    /// it skipped: "Skipped "settings" in [keys] (line 21): ...".
    pub skipped: Vec<String>,
}

/// One tag letter: the key to press and the character drawn for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Letter {
    pub code: KeyCode,
    pub label: char,
}

/// The tag letters, earliest first, plus the alias keys that type them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alphabet {
    letters: Vec<Letter>,
    aliases: Vec<Alias>,
    /// Letters left out because a command has their key, with the
    /// command's name, for `wayhint config`.
    dropped: Vec<(char, &'static str)>,
    /// Every letter, the left-out ones too, in order: what `wayhint config`
    /// writes back. Without the left-out ones a default verb would take a
    /// key on reload that the alphabet had kept it off.
    written: String,
}

/// Another key that types a letter: the Ferris Greek layer sends `;` from
/// the `c` position, so `";" = "c"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Alias {
    code: KeyCode,
    label: char,
    letter: usize,
}

impl Alphabet {
    pub fn letters(&self) -> &[Letter] {
        &self.letters
    }

    pub fn len(&self) -> usize {
        self.letters.len()
    }

    /// Which letter a key types, aliases included.
    pub fn index_of(&self, code: KeyCode) -> Option<usize> {
        self.letters
            .iter()
            .position(|l| l.code == code)
            .or_else(|| {
                self.aliases
                    .iter()
                    .find(|a| a.code == code)
                    .map(|a| a.letter)
            })
    }

    /// Decodes `[keys] alphabet`, or the default key positions, and checks no
    /// key is in it twice.
    fn decode_letters(written: Option<&str>, layout: &Layout) -> Result<Vec<Letter>> {
        let letters: Vec<Letter> = match written {
            Some(text) => text
                .chars()
                .map(|ch| decode_unshifted(ch, layout).map(|code| Letter { code, label: ch }))
                .collect::<Result<Vec<_>>>()
                .context("[keys] alphabet")?,
            // Defaults are positions; omit dead keys that cannot label a tag.
            None => DEFAULT_ALPHABET
                .iter()
                .filter_map(|&code| layout.char_at(code).map(|label| Letter { code, label }))
                .collect(),
        };
        for (i, letter) in letters.iter().enumerate() {
            if let Some(earlier) = letters[..i].iter().find(|l| l.code == letter.code) {
                bail!(
                    "[keys] alphabet: {:?} and {:?} are the same key",
                    earlier.label,
                    letter.label
                );
            }
        }
        Ok(letters)
    }

    /// Builds the alphabet from its decoded `letters` and `[keys.aliases]`.
    /// Keys in `taken` belong to a command (a verb, or repeat): a key is a
    /// tag letter or a command, never both, so their letters are left out.
    fn resolve(
        mut letters: Vec<Letter>,
        aliases: &BTreeMap<String, String>,
        layout: &Layout,
        taken: &[(KeyCode, &'static str)],
    ) -> Result<Self> {
        let command_of = |code: KeyCode| taken.iter().find(|t| t.0 == code).map(|t| t.1);
        let written = letters.iter().map(|l| l.label).collect();
        let mut dropped = Vec::new();
        // `retain` keeps what the closure returns `true` for; this closure
        // also writes down each letter it throws out.
        letters.retain(|l| match command_of(l.code) {
            Some(command) => {
                dropped.push((l.label, command));
                false
            }
            None => true,
        });
        if letters.len() < 2 {
            let why = if dropped.is_empty() {
                ""
            } else {
                " once command keys are left out"
            };
            bail!(
                "[keys] alphabet: needs at least two letters, got {}{why}",
                letters.len()
            );
        }

        let mut alphabet = Self {
            letters,
            aliases: Vec::new(),
            dropped,
            written,
        };
        for (from, to) in aliases {
            let label = single_char(from, "[keys.aliases]")?;
            let code = decode_unshifted(label, layout).context("[keys.aliases]")?;
            let target = decode_unshifted(single_char(to, "[keys.aliases]")?, layout)
                .context("[keys.aliases]")?;
            if let Some(command) = command_of(code).or_else(|| command_of(target)) {
                bail!("[keys.aliases] {from:?} = {to:?}: that key is {command}'s");
            }
            let Some(letter) = alphabet.letters.iter().position(|l| l.code == target) else {
                bail!("[keys.aliases] {from:?} = {to:?}: {to:?} isn't in the alphabet");
            };
            if alphabet.index_of(code).is_some() {
                bail!("[keys.aliases] {from:?}: already a hint letter or an alias");
            }
            alphabet.aliases.push(Alias {
                code,
                label,
                letter,
            });
        }
        Ok(alphabet)
    }
}

/// Shortcut keys and the independent action performed by a bare tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verbs {
    default: Action,
    close: (Key, String),
    /// Each bound verb, its key, and the key as `wayhint config` prints it.
    keys: Vec<(Action, Key, String)>,
    /// Verbs whose default key clashes or types a lower-case letter or digit on this
    /// layout, with that default, for `wayhint config`.
    unbound: Vec<(Action, String)>,
    /// The repeat key and how it was written, if the file gives one. It
    /// lives with the verbs because it's checked against them: one key,
    /// one command.
    repeat: Option<(Key, String)>,
    /// The help key and how it's printed, and its default if it has none
    /// because a tag or a command has that.
    help: Option<(Key, String)>,
    help_unbound: Option<String>,
    /// The peek key, the same way. The overlay reads it, not `pick`.
    peek: Option<(Key, String)>,
    peek_unbound: Option<String>,
    /// The settings key, the same way.
    settings: Option<(Key, String)>,
    settings_unbound: Option<String>,
    /// The all key, the same way: hint mode's alone.
    all: Option<(Key, String)>,
    all_unbound: Option<String>,
    /// The lines key, the same way: both modes'.
    lines: Option<(Key, String)>,
    lines_unbound: Option<String>,
}

impl Verbs {
    /// The key that leaves wayhint.
    pub const fn close(&self) -> Key {
        self.close.0
    }

    /// Named close keys accept modifiers too, as Esc always has.
    pub fn is_close(&self, key: Key) -> bool {
        self.close.0 == key
            || (keys::name_of(self.close.0.code).is_some() && self.close.0.code == key.code)
    }

    /// Whether the Escape helper should give this mode's Escape to wayhint.
    pub fn uses_escape(&self, typing: bool) -> bool {
        let key = Key {
            code: KeyCode::ESC,
            shift: false,
        };
        self.is_close(key)
            || (!typing
                && (self.action_of(key).is_some()
                    || self.is_repeat(key)
                    || self.is_help(key)
                    || self.is_settings(key)))
    }

    /// The action a bare tag (or Enter with nothing typed) does.
    pub fn default_action(&self) -> Action {
        self.default
    }

    /// The verb a key arms. Shift is part of the key: `_` isn't `-`.
    pub fn action_of(&self, key: Key) -> Option<Action> {
        self.keys.iter().find(|v| v.1 == key).map(|v| v.0)
    }

    /// The keys that scroll, by position: held, they scroll on.
    pub fn scroll_keys(&self) -> Vec<KeyCode> {
        let scrolls = self.keys.iter().filter(|v| v.0.scrolls());
        scrolls.map(|v| v.1.code).collect()
    }

    /// Whether `key` is the repeat key.
    pub fn is_repeat(&self, key: Key) -> bool {
        self.repeat.as_ref().is_some_and(|(k, _)| *k == key)
    }

    /// Whether `key` is the help key.
    pub fn is_help(&self, key: Key) -> bool {
        self.help.as_ref().is_some_and(|(k, _)| *k == key)
    }

    /// The key that, held, fades the overlay.
    pub fn peek(&self) -> Option<Key> {
        self.peek.as_ref().map(|(key, _)| *key)
    }

    fn is_peek(&self, key: Key) -> bool {
        self.peek() == Some(key)
    }

    /// Whether `key` is the settings key.
    pub fn is_settings(&self, key: Key) -> bool {
        self.settings.as_ref().is_some_and(|(k, _)| *k == key)
    }

    /// Whether `key` is the all key, which shows or hides the hints
    /// `[hints] skip_findable` leaves out.
    pub fn is_all(&self, key: Key) -> bool {
        self.all.as_ref().is_some_and(|(k, _)| *k == key)
    }

    /// Whether `key` is the lines key, which tags every line of text.
    pub fn is_lines(&self, key: Key) -> bool {
        self.lines.as_ref().is_some_and(|(k, _)| *k == key)
    }

    /// The help key as `wayhint config` prints it, for the input box's
    /// placeholder; `None` when it has no key.
    pub fn help_label(&self) -> Option<&str> {
        self.help.as_ref().map(|(_, label)| label.as_str())
    }

    /// Hint mode's legend (see [`Self::legend_with`]): a hint picks, or a
    /// hint and Enter without `auto_accept`. The all key says what it
    /// would do: show the hints `skipping` leaves out, or hide them.
    /// Tab switches to find mode.
    pub fn legend(&self, auto_accept: bool, skipping: bool) -> Message {
        let pick = hint_pick(auto_accept);
        let all = if skipping {
            "Show all hints"
        } else {
            "Show fewer hints"
        };
        let mut moves = vec![
            (Icon::Next, "Tab".into(), "Find mode"),
            (Icon::Move, "arrows".into(), "Move the pointer"),
        ];
        if let Some((_, label)) = &self.all {
            moves.push((Icon::All, keycap(label), all));
        }
        self.legend_with(pick, &self.with_lines(moves))
    }

    /// Find mode's: text and Enter pick, and Tab and the arrows go
    /// between matches; Tab with nothing typed switches mode.
    pub fn text_legend(&self) -> Message {
        let moves = vec![
            (Icon::Next, "Tab".into(), "Next match / hint mode"),
            (Icon::Move, "arrows".into(), "Next match / move pointer"),
        ];
        self.legend_with("text Enter", &self.with_lines(moves))
    }

    /// `moves` and, if it has a key, the lines key.
    fn with_lines<'a>(
        &'a self,
        mut moves: Vec<(Icon, Cow<'a, str>, &'static str)>,
    ) -> Vec<(Icon, Cow<'a, str>, &'static str)> {
        if let Some((_, label)) = &self.lines {
            moves.push((Icon::Lines, keycap(label), "Select lines"));
        }
        moves
    }

    /// Line mode's legend: a hint picks the first line, then, once one
    /// is picked (`anchored`), the last, or the arrows extend it and
    /// Enter selects. Backspace steps back, and the close key leaves.
    pub fn lines_legend(&self, anchored: bool) -> Message {
        let line = |icon, what: &str, key: &str| (Some(icon), format!("{what}\t{key}"));
        let mut lines = if anchored {
            vec![
                line(Icon::Lines, "Select through", "hint"),
                line(Icon::Extend, "Extend", "↑ ↓"),
                line(Icon::Pointer, "Select", "Enter"),
            ]
        } else {
            vec![line(Icon::Lines, "First line", "hint")]
        };
        lines.push(line(Icon::Action(Action::Back), "Back", "Backspace"));
        lines.push(line(Icon::Close, "Close", &keycap(&self.close.1)));
        Message::legend(lines)
    }

    /// The legend while a drag holds the button down: only the keys that
    /// end it, a drop picked as find mode (`text`) or hint mode picks.
    pub fn drag_legend(&self, text: bool, auto_accept: bool) -> Message {
        let pick = if text {
            "text Enter"
        } else {
            hint_pick(auto_accept)
        };
        let line = |icon, what: &str, key: &str| (Some(icon), format!("{what}\t{key}"));
        let built_in = [
            (Icon::Pointer, "Enter", "Drop at pointer"),
            (Icon::Move, "arrows", "Move the pointer"),
        ]
        .into_iter()
        .filter(|(_, key, _)| keys::named(key) != Some(self.close.0.code))
        .map(|(icon, key, what)| line(icon, what, key));
        let lines = std::iter::once(line(Icon::Action(Action::Drag), "Drop", pick))
            .chain(built_in)
            .chain([line(Icon::Close, "Cancel", &keycap(&self.close.1))]);
        Message::legend(lines)
    }

    /// The help key's legend, one `what\tkey` line each, as a menu lists
    /// its shortcuts, each with its icon: every verb and the repeat key,
    /// then, after a blank line, Enter, the mode's own keys in `moves`,
    /// peek and close, and a note on what action keys look like. A scroll
    /// acts at once, so its key stands alone. Tab's mode switch is left to
    /// the input box's placeholder.
    fn legend_with(&self, pick: &str, moves: &[(Icon, Cow<'_, str>, &str)]) -> Message {
        let default = self.default.short();
        let line = |icon, what: &str, key: &str| (Some(icon), format!("{what}\t{key}"));
        let mut lines = vec![line(Icon::Action(self.default), default, pick)];
        for (action, _, label) in &self.keys {
            let label = keycap(label);
            let keys = if action.scrolls() {
                label.into_owned()
            } else {
                format!("{label} {pick}")
            };
            lines.push(line(Icon::Action(*action), action.short(), &keys));
        }
        if let Some((_, label)) = &self.repeat {
            lines.push(line(Icon::Repeat, "Repeat last command", &keycap(label)));
        }
        lines.push((None, String::new()));
        let at_pointer = format!("{default} at pointer");
        let built_in = std::iter::once((Icon::Pointer, "Enter", at_pointer.as_str()))
            .chain(
                moves
                    .iter()
                    .map(|(icon, key, what)| (*icon, key.as_ref(), *what)),
            )
            .filter(|(_, key, _)| keys::named(key) != Some(self.close.0.code));
        lines.extend(built_in.map(|(icon, key, what)| line(icon, what, key)));
        if let Some((_, label)) = &self.peek {
            lines.push(line(
                Icon::Peek,
                "Peek underneath",
                &format!("hold {}", keycap(label)),
            ));
        }
        if let Some((_, label)) = &self.settings {
            lines.push(line(Icon::Settings, "Settings", &keycap(label)));
        }
        lines.push(line(Icon::Close, "Close", &keycap(&self.close.1)));
        Message::legend(lines)
    }

    /// The key that arms `action`, as `wayhint config` prints it (`k`,
    /// `_`, `Home`), for the prefix drawn in front of the tags. `None` for
    /// a verb with no key, such as the default action.
    pub fn label(&self, action: Action) -> Option<&str> {
        self.keys
            .iter()
            .find(|v| v.0 == action)
            .map(|v| v.2.as_str())
    }

    /// Decodes the verb, repeat, help and close fields, fills in the defaults,
    /// checks them.
    ///
    /// The keys the file writes come first, and each must be free: not
    /// built in, not another command's. A written key takes its letter out
    /// of the alphabet. Then each command the file leaves out gets its
    /// default key, unless that's one of `tag_keys` (the alphabet's letters,
    /// written or default, and aliases) or a key the file gave another
    /// command. Capital defaults keep their unshifted letters available for tags.
    fn resolve(file: &FileKeys, layout: &Layout, tag_keys: &[KeyCode]) -> Result<Self> {
        let text = file.close.as_deref().unwrap_or("Esc");
        let key = decode_key(text, layout).context("[keys] close")?;
        let label = keys::name_of(key.code).map_or_else(|| text.into(), String::from);
        let mut verbs = Self {
            default: file.default_action.unwrap_or(Action::Left),
            close: (key, label),
            keys: Vec::new(),
            unbound: Vec::new(),
            repeat: None,
            help: None,
            help_unbound: None,
            peek: None,
            peek_unbound: None,
            settings: None,
            settings_unbound: None,
            all: None,
            all_unbound: None,
            lines: None,
            lines_unbound: None,
        };
        for action in Action::ALL {
            if let Some(binding) = file.verb(action)
                && let Some(text) = binding.key(action.name())?
            {
                let (key, label) = verbs.written(action.name(), text, layout)?;
                verbs.keys.push((action, key, label));
            }
        }
        verbs.repeat = verbs.written_command("repeat", file.repeat.as_ref(), layout)?;
        verbs.help = verbs.written_command("help", file.help.as_ref(), layout)?;
        verbs.peek = verbs.written_command("peek", file.peek.as_ref(), layout)?;
        verbs.settings = verbs.written_command("settings", file.settings.as_ref(), layout)?;
        verbs.all = verbs.written_command("all", file.all.as_ref(), layout)?;
        verbs.lines = verbs.written_command("lines", file.lines.as_ref(), layout)?;
        for (action, default, shift) in DEFAULT_VERBS {
            if file.verb(action).is_some() || action == verbs.default {
                continue;
            }
            let Some(code) = default else { continue };
            let (key, label) = default_key(action.name(), Key { code, shift }, layout)?;
            if !is_verb_key(&label) || verbs.taken_by(key, tag_keys) {
                verbs.unbound.push((action, label));
            } else {
                verbs.keys.push((action, key, label));
            }
        }
        if file.repeat.is_none() {
            let key = decode_key("Space", layout)?;
            if !verbs.taken_by(key, tag_keys) {
                verbs.repeat = Some((key, "Space".into()));
            }
        }
        if file.help.is_none() {
            let key = Key {
                code: HELP_KEY,
                shift: true,
            };
            (verbs.help, verbs.help_unbound) =
                verbs.default_command("help", key, layout, tag_keys)?;
        }
        if file.peek.is_none() {
            let key = Key {
                code: PEEK_KEY,
                shift: true,
            };
            (verbs.peek, verbs.peek_unbound) =
                verbs.default_command("peek", key, layout, tag_keys)?;
        }
        if file.settings.is_none() {
            let key = Key {
                code: SETTINGS_KEY,
                shift: false,
            };
            (verbs.settings, verbs.settings_unbound) =
                verbs.default_command("settings", key, layout, tag_keys)?;
        }
        if file.all.is_none() {
            let key = Key {
                code: ALL_KEY,
                shift: true,
            };
            (verbs.all, verbs.all_unbound) = verbs.default_command("all", key, layout, tag_keys)?;
        }
        if file.lines.is_none() {
            let key = Key {
                code: LINES_KEY,
                shift: true,
            };
            (verbs.lines, verbs.lines_unbound) =
                verbs.default_command("lines", key, layout, tag_keys)?;
        }
        // In `Action::ALL`'s order, however they were bound, so the same
        // keys compare equal and print the same.
        verbs.keys.sort_by_key(|v| v.0);
        verbs.unbound.sort_by_key(|v| v.0);
        Ok(verbs)
    }

    /// The key the file writes for `command`, and how it's printed, if no
    /// command bound so far has it. Shift is part of the key: `-` and `_`
    /// can be two commands.
    fn written(&self, command: &str, text: &str, layout: &Layout) -> Result<(Key, String)> {
        let key = decode_key(text, layout).with_context(|| format!("[keys] {command}"))?;
        // A name is printed back as the table spells it: "home" is "Home".
        let label = keys::name_of(key.code).map_or_else(|| text.into(), String::from);
        if BUILT_IN.contains(&key.code) {
            bail!("[keys] {command} = {label:?}: {BUILT_IN_NAMES} are built in");
        }
        let clash = self
            .keys
            .iter()
            .find(|v| v.1 == key)
            .map(|v| v.0.name())
            .or_else(|| self.is_repeat(key).then_some("repeat"))
            .or_else(|| self.is_help(key).then_some("help"))
            .or_else(|| self.is_peek(key).then_some("peek"))
            .or_else(|| self.is_settings(key).then_some("settings"))
            .or_else(|| self.is_all(key).then_some("all"))
            .or_else(|| self.is_lines(key).then_some("lines"))
            .or_else(|| self.is_close(key).then_some("close"));
        if let Some(other) = clash {
            bail!("[keys] {other} and {command} are both {label:?}");
        }
        if !is_verb_key(&label) {
            bail!(
                "[keys] {command} = {text:?}: use a capital, a symbol or a named key, not a lower-case letter or digit"
            );
        }
        Ok((key, label))
    }

    /// The key the file writes for `command`'s `binding`, if it writes one
    /// (see [`Self::written`]).
    fn written_command(
        &self,
        command: &str,
        binding: Option<&Binding>,
        layout: &Layout,
    ) -> Result<Option<(Key, String)>> {
        match binding.map(|b| b.key(command)).transpose()?.flatten() {
            Some(text) => self.written(command, text, layout).map(Some),
            None => Ok(None),
        }
    }

    /// Written commands take priority over defaults; shifted keys keep their tags.
    fn taken_by(&self, key: Key, tag_keys: &[KeyCode]) -> bool {
        (!key.shift && tag_keys.contains(&key.code))
            || self.keys.iter().any(|(_, bound, _)| *bound == key)
            || self.is_repeat(key)
            || self.is_help(key)
            || self.is_peek(key)
            || self.is_settings(key)
            || self.is_all(key)
            || self.is_lines(key)
            || self.close.0 == key
    }

    /// `command`'s default `key`, bound; or, when this layout types no
    /// symbol there or another command has it, only how it's printed, for
    /// `wayhint config` to say so.
    #[allow(clippy::type_complexity)] // the two fields it fills
    fn default_command(
        &self,
        command: &str,
        key: Key,
        layout: &Layout,
        tag_keys: &[KeyCode],
    ) -> Result<(Option<(Key, String)>, Option<String>)> {
        let (key, label) = default_key(command, key, layout)?;
        Ok(if !is_verb_key(&label) || self.taken_by(key, tag_keys) {
            (None, Some(label))
        } else {
            (Some((key, label)), None)
        })
    }

    /// The help, peek, settings, all and lines keys' lines in `[keys]`, for
    /// `wayhint config`.
    fn render_commands(&self) -> String {
        let line = |name: &str,
                    about: &str,
                    bound: &Option<(Key, String)>,
                    unbound: &Option<String>| {
            match (bound, unbound) {
                (Some((_, label)), _) => format!("{name} = {}   # {about}\n", quote(label)),
                (None, Some(label)) => format!(
                    "# {name} has no key: its default, {label:?}, is unavailable on this layout or taken by another command\n"
                ),
                (None, None) => format!("{name} = false   # {about}\n"),
            }
        };
        line(
            "help",
            "every key and what it does",
            &self.help,
            &self.help_unbound,
        ) + &line(
            "peek",
            "held, fades wayhint to see what's under it",
            &self.peek,
            &self.peek_unbound,
        ) + &line(
            "settings",
            "closes wayhint and opens the settings window",
            &self.settings,
            &self.settings_unbound,
        ) + &line(
            "all",
            "hint mode: shows or hides the hints skip_findable leaves out, until wayhint closes",
            &self.all,
            &self.all_unbound,
        ) + &line(
            "lines",
            "tags every line of text: pick one, then the last, or extend with the arrows",
            &self.lines,
            &self.lines_unbound,
        )
    }

    /// The bound unshifted keys' positions and their commands' names: these
    /// leave the alphabet. A shifted key leaves its base letter there:
    /// Shift is part of the key, never a click's, so `A` and `a` are two
    /// keys, a verb and a tag letter.
    fn taken(&self) -> Vec<(KeyCode, &'static str)> {
        let verbs = self.keys.iter().map(|v| (v.1, v.0.name()));
        verbs
            .chain(self.repeat.iter().map(|(key, _)| (*key, "repeat")))
            .chain(self.help.iter().map(|(key, _)| (*key, "help")))
            .chain(self.peek.iter().map(|(key, _)| (*key, "peek")))
            .chain(self.settings.iter().map(|(key, _)| (*key, "settings")))
            .chain(self.all.iter().map(|(key, _)| (*key, "all")))
            .chain(self.lines.iter().map(|(key, _)| (*key, "lines")))
            .chain([(self.close.0, "close")])
            .filter(|(key, _)| !key.shift)
            .map(|(key, command)| (key.code, command))
            .collect()
    }
}

/// One key field: one character is a printable key as the layout types
/// it, Shift allowed (`"_"`); anything longer is a key name (`"Home"`).
fn decode_key(text: &str, layout: &Layout) -> Result<Key> {
    let mut chars = text.chars();
    if let (Some(ch), None) = (chars.next(), chars.next()) {
        return layout.decode(ch).ok_or_else(|| {
            anyhow!(
                "{ch:?} isn't a key on layout {} (main block only)",
                layout.name()
            )
        });
    }
    let code = keys::named(text).ok_or_else(|| {
        let names: Vec<_> = keys::names().collect();
        anyhow!(
            "{text:?} isn't a key name; the names are {}",
            names.join(", ")
        )
    })?;
    Ok(Key { code, shift: false })
}

/// Verbs reserve capitals, symbols and named keys, leaving lower-case
/// letters and digits for text.
fn is_verb_key(text: &str) -> bool {
    let mut chars = text.chars();
    let symbol = |ch: char| !ch.is_alphanumeric() && !ch.is_whitespace() && !ch.is_control();
    keys::named(text).is_some()
        || matches!(
            (chars.next(), chars.next()),
            (Some(ch), None) if ch.is_uppercase() || symbol(ch)
        )
}

/// `command`'s default key, at its position, and how it's printed: a named key by
/// its name (`PageUp`), else the character this layout types there, which
/// every Latin layout has.
fn default_key(command: &str, key: Key, layout: &Layout) -> Result<(Key, String)> {
    let label = keys::name_of(key.code)
        .map(String::from)
        .or_else(|| {
            if key.shift {
                layout.shifted_char_at(key.code)
            } else {
                layout.char_at(key.code)
            }
            .map(String::from)
        })
        .with_context(|| {
            format!(
                "[keys] {command}: its default key types nothing on layout {}; give it a key",
                layout.name()
            )
        })?;
    Ok((key, label))
}

/// A config key string that must be exactly one character.
fn single_char(text: &str, table: &str) -> Result<char> {
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(ch), None) => Ok(ch),
        _ => bail!("{table}: {text:?} must be one character"),
    }
}

/// The unshifted key that types `ch`. Tags stay unshifted because Shift on
/// a letter types a capital, which may be a verb's.
fn decode_unshifted(ch: char, layout: &Layout) -> Result<KeyCode> {
    match layout.decode(ch) {
        Some(key) if !key.shift => Ok(key.code),
        Some(_) => bail!(
            "{ch:?} needs Shift on layout {}; hint letters are unshifted keys",
            layout.name()
        ),
        None => bail!(
            "{ch:?} isn't a key on layout {} (main block only)",
            layout.name()
        ),
    }
}

impl Config {
    /// Reads the file at `explicit`, or the default path if there is one.
    /// A missing default file is fine (all defaults); a missing explicit one
    /// is an error. Keys are decoded with `layout`, your keyboard's first.
    pub fn load(explicit: Option<&Path>, layout: &Layout) -> Result<Self> {
        let path = match explicit {
            Some(path) => path.to_path_buf(),
            None => match default_path() {
                Some(path) if path.exists() => path,
                _ => return Self::parse("", layout),
            },
        };
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading config {}", path.display()))?;
        Self::parse(&text, layout).with_context(|| format!("config {}", path.display()))
    }

    /// Parses and validates config text. Separate from `load` so tests need
    /// no files.
    pub fn parse(text: &str, layout: &Layout) -> Result<Self> {
        let (file, skipped) = tables(text)?;
        let letters = Alphabet::decode_letters(file.keys.alphabet.as_deref(), layout)?;
        // The keys the file made tag keys, so default verbs can stay off
        // them. A broken alias is skipped here; `Alphabet::resolve` says why.
        let tag_keys: Vec<KeyCode> = letters
            .iter()
            .map(|l| l.code)
            .chain(file.keys.aliases.keys().filter_map(|from| {
                let ch = single_char(from, "").ok()?;
                decode_unshifted(ch, layout).ok()
            }))
            .collect();
        let verbs = Verbs::resolve(&file.keys, layout, &tag_keys)?;
        let alphabet = Alphabet::resolve(letters, &file.keys.aliases, layout, &verbs.taken())?;
        let hint_auto_accept = file.hints.auto_accept.unwrap_or(true);
        let scan = file.scan_options()?;
        let style = file.hints.resolve();
        style.validate()?;
        let find_color = file.words.color.unwrap_or(style::FIND);
        let marks = Marks::tinted(find_color, style.radius, file.words.first_character);
        let start = file.input.start;
        let input = file.input.resolve(&style)?;
        let nudge = file.pointer.nudge.unwrap_or(NUDGE);
        if nudge == 0 {
            bail!("[pointer] nudge_px = 0: an arrow press must move at least 1 px");
        }
        let scroll = file.pointer.scroll.unwrap_or(SCROLL);
        if !(1..=50).contains(&scroll) {
            bail!("[pointer] scroll_steps = {scroll}: give 1-50 wheel notches");
        }
        let settle = file.pointer.settle.unwrap_or(SETTLE);
        if settle > SETTLE_MAX {
            bail!("[pointer] settle_ms = {settle}: give 0-{SETTLE_MAX} ms");
        }
        Ok(Self {
            alphabet,
            verbs,
            hint_auto_accept,
            hint_skip_findable: file.hints.skip_findable.unwrap_or(true),
            layout: layout.name().to_string(),
            style,
            hint_color: file.hints.color.unwrap_or(style::HINT),
            find_color,
            marks,
            input,
            start,
            info: Info::default(),
            text_cursor: file.words.cursor,
            text_auto_accept: file.words.auto_accept,
            text_drop_no_match: file.words.drop_no_match.unwrap_or(true),
            text_match_start: file.words.match_start,
            restore_on_action: file.pointer.restore_on_action.unwrap_or(false),
            restore_on_exit: file.pointer.restore_on_exit.unwrap_or(false),
            move_on_select: file.pointer.move_on_select,
            drag_hand: file.pointer.drag_hand.unwrap_or(true),
            nudge: nudge.into(),
            scroll,
            settle: Duration::from_millis(settle.into()),
            scan,
            refresh: match file.scan.refresh.unwrap_or(REFRESH) {
                0 => None,
                ms if ms < REFRESH_MIN => {
                    bail!("[scan] refresh_ms = {ms}: give 0 or at least {REFRESH_MIN} ms")
                }
                ms => Some(Duration::from_millis(ms.into())),
            },
            merge_distance: file.scan.merge_distance.unwrap_or(MERGE_DISTANCE),
            skipped,
        })
    }

    /// `[hints]`, for `render`.
    fn render_hints(&self) -> String {
        let s = &self.style;
        format!(
            "\n[hints]\n\
             auto_accept = {}   # act as soon as a hint is complete; false waits for Enter\n\
             window_hint = {}   # a hint to focus each window\n\
             hide_hidden = {}   # no hints on controls the app reports fully transparent\n\
             skip_findable = {}   # no hints on what find mode reaches by its text; fields keep theirs\n\
             font = {}   # a fontconfig pattern, as fc-match takes it\n\
             size = {}\n\
             position = \"{}\"   # on the target: auto beside it, or center, top, bottom, left, right, or a corner as top-left\n\
             offset = [{}, {}]   # px from there, right and down\n\
             color = \"{}\"   # the hints, and the input box's dot in hint mode\n",
            self.hint_auto_accept,
            self.scan.window_hint,
            self.scan.hide_hidden,
            self.hint_skip_findable,
            quote(&s.font),
            s.size,
            s.position.name(),
            s.offset[0],
            s.offset[1],
            self.hint_color,
        )
    }

    /// `[words]`, for `render`.
    fn render_words(&self) -> String {
        let match_start = match self.text_match_start {
            MatchStart::Word => "word",
            MatchStart::Line => "line",
            MatchStart::Sentence => "sentence",
        };
        let cursor = match self.text_cursor {
            TextCursor::Start => "start",
            TextCursor::Center => "center",
            TextCursor::End => "end",
        };
        let first = match self.marks.starts.mark {
            StartMark::Off => "off",
            StartMark::Underline => "underline",
            StartMark::Box => "box",
            StartMark::Dot => "dot",
        };
        format!(
            "\n[words]\n\
             match_start = \"{match_start}\"   # begin matching at word, line or sentence starts\n\
             cursor = \"{cursor}\"   # start, center or end of the selected match\n\
             auto_accept = {}   # act on the only match left, once {} characters are typed; false requires Enter\n\
             drop_no_match = {}   # take back a typed character that leaves no match, and shake the box\n\
             icon_names = {}   # search icon buttons by their accessibility names\n\
             first_character = \"{first}\"   # mark each word's first letter while nothing is typed: off, underline, box or dot\n\
             color = \"{}\"   # the matches, those marks and the input box's dot in find mode\n",
            self.text_auto_accept,
            crate::search::UNIQUE,
            self.text_drop_no_match,
            self.scan.icon_names,
            self.find_color,
        )
    }

    /// `[input]`, for `render`.
    fn render_box(&self) -> String {
        let style = &self.input.style;
        format!(
            "\n[input]\n\
             start = \"{}\"   # the mode wayhint opens in: find or hints; Tab switches\n\
             visible = {}   # false: not drawn, still sent to a listener such as a bar\n\
             count = {}   # find mode's match count, right-aligned in the box\n\
             translucent = {}   # see-through box and drag ghost, for a compositor that blurs behind them\n\
             position = \"{}\"   # on the screen: center, top, bottom, left, right, or a corner as top-left\n\
             offset = [{}, {}]   # px from there, right and down\n",
            self.start.name(),
            self.input.visible,
            self.input.count,
            self.input.translucent,
            style.position.name(),
            style.offset[0],
            style.offset[1],
        )
    }

    /// The config in effect, as a TOML file you could save: `wayhint config`.
    pub fn render(&self) -> String {
        let mut out =
            String::from("# wayhint config in effect: defaults merged with your file\n\n");
        out.push_str(&self.render_keys());
        out.push_str(&self.render_hints());
        out.push_str(&self.render_words());
        out.push_str(&self.render_box());
        let _ = write!(
            out,
            "\n[pointer]\nrestore_on_action = {}   # return to the pre-command cursor position after an action, except hover; after a drag, once it drops\nnudge_px = {}   # px one arrow press moves the pointer; held, it goes on, faster\n",
            self.restore_on_action, self.nudge
        );
        let _ = writeln!(
            out,
            "restore_on_exit = {}   # return to the cursor position saved at launch",
            self.restore_on_exit
        );
        let _ = writeln!(
            out,
            "move_on_select = {}   # move the cursor when the current text match changes; false moves only when acting",
            self.move_on_select
        );
        let _ = writeln!(
            out,
            "drag_hand = {}   # while a drag is held, a hand where it started and a cap on the current match",
            self.drag_hand
        );
        let _ = writeln!(
            out,
            "scroll_steps = {}   # wheel notches one scroll_up or scroll_down turns",
            self.scroll
        );
        let _ = writeln!(
            out,
            "settle_ms = {}   # ms the app gets to react to a click before the windows are read again",
            self.settle.as_millis()
        );
        let detector = match self.scan.pixels {
            Some(Detector::Full) => "full",
            Some(Detector::Fast) => "fast",
            None => "off",
        };
        let _ = write!(
            out,
            "\n[pixels]\ndetector = \"{detector}\"   # windows with no accessibility tree: \"full\", \"fast\" for slower CPUs, or \"off\"\n"
        );
        let _ = writeln!(
            out,
            "terminal_hint = {}   # terminal cursor/fallback hint, independent of window hints and detector",
            self.scan.terminal_hint
        );
        let _ = writeln!(
            out,
            "terminal_processes = [{}]   # replaces the default list; [] disables terminal detection",
            self.scan
                .terminals
                .iter()
                .map(|name| quote(name))
                .collect::<Vec<_>>()
                .join(", ")
        );
        let refresh = self.refresh.map_or(0, |every| every.as_millis());
        let _ = write!(
            out,
            "\n[scan]\nrefresh_ms = {refresh}   # ms the hints stay up before a rescan, doubling up to 2 s while nothing changes; 0 for only after a click\n"
        );
        let _ = writeln!(
            out,
            "merge_distance_px = {}   # logical px between nearby hint centers; 0 keeps every hint",
            self.merge_distance
        );
        let _ = write!(
            out,
            "\n[exclude]\napps = [{}]   # window classes or executables that get no hints or find matches\n",
            self.scan
                .exclude
                .apps
                .iter()
                .map(|name| quote(name))
                .collect::<Vec<_>>()
                .join(", ")
        );
        let _ = writeln!(
            out,
            "games = {}   # no hints on Steam, Proton and Wine games, or on emulators' games",
            self.scan.exclude.games
        );
        out
    }

    /// `[keys]`, and `[keys.aliases]` if there are any, for `render`.
    fn render_keys(&self) -> String {
        let mut out = String::from("[keys]\n");
        let _ = writeln!(
            out,
            "alphabet = {}   # easiest to press first; easy letters carry prefixes",
            quote(&self.alphabet.written)
        );
        // A comment, not a setting: the layout is your keyboard's own.
        let _ = writeln!(
            out,
            "# keys are read with your keyboard's first layout, {}",
            self.layout
        );
        if !self.alphabet.dropped.is_empty() {
            let dropped: Vec<String> = self
                .alphabet
                .dropped
                .iter()
                .map(|(label, command)| format!("{label} ({command})"))
                .collect();
            let _ = writeln!(out, "# left out of the alphabet: {}", dropped.join(", "));
        }
        let _ = writeln!(out, "default_action = {}", quote(self.verbs.default.name()));
        for action in Action::ALL {
            let (name, about) = (action.name(), action.about());
            if let Some(label) = self.verbs.label(action) {
                let _ = writeln!(out, "{name} = {}   # {about}", quote(label));
            } else if let Some((_, label)) = self.verbs.unbound.iter().find(|v| v.0 == action) {
                let why = if is_verb_key(label) {
                    "is one of your hint letters or another command's key"
                } else {
                    "is not a symbol on this layout; choose a capital, a symbol or a named key"
                };
                let _ = writeln!(out, "# {name} has no key: its default, {label:?}, {why}");
            } else {
                let _ = writeln!(out, "{name} = false   # {about}");
            }
        }
        let repeat = self
            .verbs
            .repeat
            .as_ref()
            .map_or_else(|| "false".into(), |(_, label)| quote(label));
        let _ = writeln!(
            out,
            "repeat = {repeat}   # repeat the last command on its target"
        );
        out.push_str(&self.verbs.render_commands());
        let _ = writeln!(
            out,
            "close = {}   # leave wayhint, from hint or find mode",
            quote(&self.verbs.close.1)
        );
        if !self.alphabet.aliases.is_empty() {
            out.push_str("\n[keys.aliases]\n");
            for alias in &self.alphabet.aliases {
                let letter = self.alphabet.letters[alias.letter].label.to_string();
                let _ = writeln!(
                    out,
                    "{} = {}",
                    quote(&alias.label.to_string()),
                    quote(&letter)
                );
            }
        }
        out
    }
}

/// `text` as a TOML string, quoted and escaped by the TOML crate itself.
/// Rust's `{:?}` looks the same for plain text but escapes some characters
/// in ways TOML can't read (`\u{17d2}`, found 2026-10-23).
pub fn quote(text: &str) -> String {
    toml::Value::String(text.into()).to_string()
}

/// `$XDG_CONFIG_HOME/wayhint/config.toml`, else `~/.config/wayhint/config.toml`.
/// Two environment variables don't need a crate.
pub fn default_path() -> Option<PathBuf> {
    Some(config_home()?.join("wayhint").join("config.toml"))
}

/// `$XDG_CONFIG_HOME`, else `~/.config`.
pub fn config_home() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn us() -> Layout {
        Layout::named("us", "")
    }

    fn labels(config: &Config) -> String {
        config.alphabet.letters().iter().map(|l| l.label).collect()
    }

    #[test]
    fn empty_file_is_all_defaults() {
        let config = Config::parse("", &us()).unwrap();
        assert_eq!(labels(&config), "fjdkslaghrueiwoqptyvmcxzbn");
        assert_eq!(config.layout, "English (US)");
    }

    #[test]
    fn unknown_keys_are_skipped_and_named_with_their_line() {
        let text =
            "[keys]\nalphabet = \"asdf\"\nnewer = \"/\"  # a later build's\n\n[later]\nx = 1\n";
        let config = Config::parse(text, &us()).unwrap();
        assert_eq!(labels(&config), "asdf", "the rest of the file still counts");
        assert_eq!(
            config.skipped,
            [
                "Skipped \"newer\" in [keys] (line 3): this version of wayhint has no such setting.",
                "Skipped [later] (line 5): this version of wayhint has no such table.",
            ]
        );
        assert_eq!(
            Config::parse("", &us()).unwrap().skipped,
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_broken_value_names_its_line_without_the_parser_snippet() {
        let err = format!(
            "{:#}",
            Config::parse("[words]\n\nmatch_start = 1", &us()).unwrap_err()
        );
        assert!(err.starts_with("line 3, match_start: "), "{err}");
        assert!(!err.contains('|'), "{err}");
    }

    #[test]
    fn close_defaults_to_escape_and_a_written_close_key_leaves_the_alphabet() {
        let default = Config::parse("", &us()).unwrap();
        assert!(default.verbs.is_close(key(1, false)));
        assert!(default.verbs.is_close(key(1, true)));
        let config = Config::parse("[keys]\nalphabet = \"asq\"\nclose = \"q\"", &us()).unwrap();
        assert_eq!(labels(&config), "as");
        assert!(config.verbs.is_close(key(16, false)));
        assert!(!config.verbs.is_close(key(1, false)));
        assert!(!config.verbs.uses_escape(false));
        assert!(!config.verbs.uses_escape(true));
        assert!(config.verbs.legend(true, true).text.contains("Close\tq"));
        assert!(!config.verbs.legend(true, true).text.contains("Close\tEsc"));
        assert_eq!(
            Config::parse(&config.render(), &us()).unwrap().verbs,
            config.verbs
        );
    }

    #[test]
    fn close_keys_override_built_ins_and_free_escape_for_other_commands() {
        for name in [
            "Backspace",
            "Space",
            "Enter",
            "Tab",
            "Up",
            "Home",
            "Delete",
            "F1",
            "F12",
            "F24",
            "?",
            "Esc",
            "Escape",
        ] {
            let config = Config::parse(&format!("[keys]\nclose = {name:?}"), &us()).unwrap();
            assert!(
                config.verbs.is_close(decode_key(name, &us()).unwrap()),
                "{name}"
            );
        }
        let config = Config::parse("[keys]\nclose = \"q\"\nhover = \"Esc\"", &us()).unwrap();
        assert!(config.verbs.uses_escape(false));
        assert!(!config.verbs.uses_escape(true));
        assert_eq!(config.verbs.action_of(key(1, false)), Some(Action::Hover));
        let clash = Config::parse("[keys]\nclose = \"q\"\nhover = \"q\"", &us()).unwrap_err();
        assert!(format!("{clash:#}").contains("close and hover"));
        assert!(Config::parse("[keys]\nclose = \"\"", &us()).is_err());
    }

    #[test]
    fn alphabet_is_decoded_in_order() {
        let config = Config::parse("[keys]\nalphabet = \"ciaehtns\"", &us()).unwrap();
        assert_eq!(labels(&config), "ciaehtns");
        assert_eq!(config.alphabet.letters()[0].code, KeyCode::from_evdev(46));
    }

    #[test]
    fn aliases_type_their_letter() {
        let config = Config::parse(
            "[keys]\nalphabet = \"ciaehtns\"\n[keys.aliases]\n\";\" = \"c\"",
            &us(),
        )
        .unwrap();
        assert_eq!(config.alphabet.index_of(KeyCode::from_evdev(39)), Some(0));
    }

    #[test]
    fn broken_files_say_why() {
        let err = |text: &str| format!("{:#}", Config::parse(text, &us()).unwrap_err());
        let typo = Config::parse("[keys]\nalpahbet = \"ab\"", &us()).unwrap();
        assert!(
            typo.skipped[0].contains("\"alpahbet\""),
            "{:?}",
            typo.skipped
        );
        assert!(err("[keys\n").contains("TOML") || err("[keys\n").contains("expected"));
        assert!(err("[keys]\nalphabet = \"aA\"").contains("needs Shift"));
        assert!(err("[keys]\nalphabet = \"aa\"").contains("same key"));
        assert!(err("[keys]\nalphabet = \"a\"").contains("at least two"));
        assert!(err("[hints]\nposition = \"middle\"").contains("bottom-right"));
        assert!(err("[keys]\nalphabet = \"aé\"").contains("isn't a key"));
        assert!(
            err("[keys]\nalphabet = \"ab\"\n[keys.aliases]\n\";\" = \"c\"")
                .contains("isn't in the alphabet")
        );
        assert!(
            err("[keys]\nalphabet = \"ab\"\n[keys.aliases]\n\"b\" = \"a\"").contains("already")
        );
    }

    fn key(code: u32, shift: bool) -> Key {
        Key {
            code: KeyCode::from_evdev(code),
            shift,
        }
    }

    #[test]
    fn default_verbs_use_capitals_without_taking_hint_letters() {
        let config = Config::parse("", &us()).unwrap();
        assert_eq!(config.verbs.default_action(), Action::Left);
        assert_eq!(config.verbs.action_of(key(19, true)), Some(Action::Right));
        assert_eq!(
            config.verbs.action_of(key(19, false)),
            None,
            "r stays a hint letter"
        );
        assert!(config.verbs.is_repeat(key(57, false)));
        assert_eq!(
            labels(&config),
            "fjdkslaghrueiwoqptyvmcxzbn",
            "nothing left out"
        );
        assert!(!config.restore_on_action, "the arrows' moves stay");
    }

    #[test]
    fn cursor_restoration_on_exit_defaults_off_and_is_independent_of_clicks() {
        assert!(!Config::parse("", &us()).unwrap().restore_on_exit);
        for restore_on_action in [false, true] {
            for restore in [true, false] {
                let config = Config::parse(
                    &format!("[pointer]\nrestore_on_action = {restore_on_action}\nrestore_on_exit = {restore}"),
                    &us(),
                )
                .unwrap();
                assert_eq!(config.restore_on_exit, restore);
                assert_eq!(config.restore_on_action, restore_on_action);
                assert_eq!(Config::parse(&config.render(), &us()).unwrap(), config);
            }
        }
        assert!(Config::parse("[pointer]\nrestore_on_exit = 'true'", &us()).is_err());
    }

    #[test]
    fn pointer_selection_movement_defaults_off_and_round_trips() {
        assert!(!Config::parse("", &us()).unwrap().move_on_select);
        for enabled in [false, true] {
            let config =
                Config::parse(&format!("[pointer]\nmove_on_select = {enabled}"), &us()).unwrap();
            assert_eq!(config.move_on_select, enabled);
            assert_eq!(Config::parse(&config.render(), &us()).unwrap(), config);
        }
        for key in ["move_on_select", "restore_on_action"] {
            assert!(Config::parse(&format!("[pointer]\n{key} = 'true'"), &us()).is_err());
        }
    }

    #[test]
    fn symbol_and_named_verb_bindings_load() {
        let config = Config::parse(
            "[keys]\nalphabet = \"ehatincsulodypmgf\"\ndefault_action = \"right\"\nleft = \".\"\n\
             double = \"!\"\nmiddle = \"/\"\nhover = \"_\"\nback = \"home\"\nforward = \"End\"\n\
             [pointer]\nrestore_on_action = false",
            &us(),
        )
        .unwrap();
        assert_eq!(config.verbs.default_action(), Action::Right);
        assert_eq!(config.verbs.action_of(key(52, false)), Some(Action::Left));
        assert_eq!(config.verbs.action_of(key(12, true)), Some(Action::Hover));
        assert_eq!(config.verbs.action_of(key(102, false)), Some(Action::Back));
        assert_eq!(labels(&config), "ehatincsulodypmgf");
        assert!(!config.restore_on_action);
    }

    #[test]
    fn a_written_verb_key_leaves_the_alphabet() {
        let config = Config::parse(
            "[keys]\nalphabet = \"asd-\"\nright = \"-\"\nhover = \"_\"",
            &us(),
        )
        .unwrap();
        assert_eq!(labels(&config), "asd");
        assert!(
            config
                .render()
                .contains("# left out of the alphabet: - (right)")
        );
        assert_eq!(config.verbs.action_of(key(12, true)), Some(Action::Hover));
    }

    #[test]
    fn a_capital_verb_leaves_its_letter_a_tag() {
        // Shift is part of the key: `A` is the verb, `a` still a tag letter.
        let config = Config::parse("[keys]\nhover = \"A\"\nalphabet = \"asdf\"", &us()).unwrap();
        assert_eq!(labels(&config), "asdf");
        assert_eq!(config.verbs.action_of(key(30, true)), Some(Action::Hover));
        assert_eq!(config.verbs.action_of(key(30, false)), None);
        let again = Config::parse(&config.render(), &us()).unwrap();
        assert_eq!(again.verbs, config.verbs);
    }

    #[test]
    fn space_is_available_for_verbs_and_repeat() {
        for command in Action::ALL.into_iter().map(Action::name).chain(["repeat"]) {
            let config = Config::parse(&format!("[keys]\n{command} = \"Space\""), &us()).unwrap();
            let space = key(57, false);
            if command == "repeat" {
                assert!(config.verbs.is_repeat(space));
                assert!(
                    config
                        .verbs
                        .legend(true, true)
                        .text
                        .contains("Repeat last command\tSpace")
                );
                assert!(
                    config
                        .verbs
                        .text_legend()
                        .text
                        .contains("Repeat last command\tSpace")
                );
            } else {
                assert_eq!(config.verbs.action_of(space).unwrap().name(), command);
            }
            assert_eq!(Config::parse(&config.render(), &us()).unwrap(), config);
        }
        let clash =
            Config::parse("[keys]\nhover = \"Space\"\nrepeat = \"Space\"", &us()).unwrap_err();
        assert!(format!("{clash:#}").contains("hover and repeat"));
    }

    #[test]
    fn capital_defaults_keep_their_lowercase_hint_letters() {
        let config = Config::parse("[keys]\nalphabet = \"asdfghjkl;\"", &us()).unwrap();
        assert_eq!(labels(&config), "asdfghjkl;");
        assert_eq!(config.verbs.action_of(key(34, true)), Some(Action::Drag));
        assert_eq!(config.verbs.action_of(key(34, false)), None);
        let again = Config::parse(&config.render(), &us()).unwrap();
        assert_eq!(again.verbs, config.verbs);
    }

    #[test]
    fn broken_verbs_say_why() {
        let err = |text: &str| format!("{:#}", Config::parse(text, &us()).unwrap_err());
        assert!(err("[keys]\ndefault_action = \"unknown\"").contains("unknown variant"));
        assert!(err("[keys]\nright = \"\"").contains("give a key or false"));
        assert!(err("[keys]\nhover = \"esc\"").contains("close and hover"));
        assert!(err("[keys]\nright = \",\"\nmiddle = \",\"").contains("both"));
        assert!(err("[keys]\nback = \"PageUpp\"").contains("the names are Up, Down"));
        assert!(err("[keys]\nhover = \"é\"").contains("isn't a key"));
        assert!(
            err("[keys]\nalphabet = \"a;\"\nhover = \";\"")
                .contains("once command keys are left out")
        );
        assert!(err("[keys]\nright = \",\"\n[keys.aliases]\n\",\" = \"a\"").contains("right's"));
        assert!(err("[keys]\nright = \",\"\nrepeat = \",\"").contains("right and repeat"));
        assert!(err("[keys]\nrepeat = \"Enter\"").contains("built in"));
        assert!(err("[keys]\nback = \"Left\"").contains("and the arrows are built in"));
    }

    #[test]
    fn every_verb_repeat_and_help_reject_lower_case_letters_and_digits() {
        for (name, variant, letters) in [("us", "", "az09"), ("fr", "", "éà"), ("gr", "", "αω")]
        {
            let layout = Layout::named(name, variant);
            for command in Action::ALL
                .into_iter()
                .map(Action::name)
                .chain(["repeat", "help"])
            {
                for ch in letters.chars() {
                    let text = format!("[keys]\n{command} = \"{ch}\"");
                    let err = format!("{:#}", Config::parse(&text, &layout).unwrap_err());
                    assert!(
                        err.contains("use a capital, a symbol or a named key"),
                        "{text}: {err}"
                    );
                    assert!(err.contains(command), "{err}");
                }
            }
        }
    }

    #[test]
    fn nudge_is_12_px_unless_set() {
        assert_eq!(Config::parse("", &us()).unwrap().nudge, 12);
        let five = Config::parse("[pointer]\nnudge_px = 5", &us()).unwrap();
        assert_eq!(five.nudge, 5);
        let err = |text: &str| format!("{:#}", Config::parse(text, &us()).unwrap_err());
        assert!(err("[pointer]\nnudge_px = 0").contains("at least 1 px"));
        assert!(err("[pointer]\nnudge_px = -3").contains("invalid value"));
    }

    #[test]
    fn pixel_tags_are_full_unless_set() {
        let read = |text: &str| Config::parse(text, &us()).unwrap().scan.pixels;
        assert_eq!(read(""), Some(Detector::Full));
        assert_eq!(read("[pixels]\ndetector = \"fast\""), Some(Detector::Fast));
        assert_eq!(read("[pixels]\ndetector = \"off\""), None);
        let err = format!(
            "{:#}",
            Config::parse("[pixels]\ndetector = \"quick\"", &us()).unwrap_err()
        );
        assert!(err.contains("unknown variant"));
        for text in [
            "",
            "[pixels]\ndetector = \"fast\"",
            "[pixels]\ndetector = \"off\"",
        ] {
            let config = Config::parse(text, &us()).unwrap();
            let again = Config::parse(&config.render(), &us()).unwrap();
            assert_eq!(
                again.scan.pixels, config.scan.pixels,
                "{text:?} reads back the same"
            );
        }
    }

    #[test]
    fn match_starts_default_to_words_and_round_trip() {
        assert_eq!(
            Config::parse("", &us()).unwrap().text_match_start,
            MatchStart::Word
        );
        for (name, expected) in [
            ("word", MatchStart::Word),
            ("line", MatchStart::Line),
            ("sentence", MatchStart::Sentence),
        ] {
            let config = Config::parse(&format!("[words]\nmatch_start = {name:?}"), &us()).unwrap();
            assert_eq!(config.text_match_start, expected);
            assert_eq!(Config::parse(&config.render(), &us()).unwrap(), config);
        }
        for value in ["\"paragraph\"", "true", "3"] {
            assert!(Config::parse(&format!("[words]\nmatch_start = {value}"), &us()).is_err());
        }
    }

    #[test]
    fn icon_names_default_off_and_round_trip() {
        assert!(!Config::parse("", &us()).unwrap().scan.icon_names);
        for enabled in [true, false] {
            let config = Config::parse(&format!("[words]\nicon_names = {enabled}"), &us()).unwrap();
            assert_eq!(config.scan.icon_names, enabled);
            let again = Config::parse(&config.render(), &us()).unwrap();
            assert_eq!(again.scan.icon_names, enabled);
        }
        assert!(Config::parse("[words]\nicon_names = 1", &us()).is_err());
    }

    #[test]
    fn text_cursor_defaults_to_center_and_round_trips() {
        assert_eq!(
            Config::parse("", &us()).unwrap().text_cursor,
            TextCursor::Center
        );
        for (name, cursor) in [
            ("start", TextCursor::Start),
            ("center", TextCursor::Center),
            ("end", TextCursor::End),
        ] {
            let config = Config::parse(&format!("[words]\ncursor = {name:?}"), &us()).unwrap();
            assert_eq!(config.text_cursor, cursor);
            let again = Config::parse(&config.render(), &us()).unwrap();
            assert_eq!(again.text_cursor, cursor);
        }
        let err = Config::parse("[words]\ncursor = \"middle\"", &us()).unwrap_err();
        let err = format!("{err:#}");
        assert!(err.contains("cursor"), "{err}");
        for name in ["start", "center", "end"] {
            assert!(err.contains(name), "{err}");
        }
    }

    #[test]
    fn terminal_process_lists_replace_defaults_and_round_trip() {
        let default = Config::parse("", &us()).unwrap();
        assert!(default.scan.terminals.iter().any(|s| s == "kitty"));
        for list in ["[]", "[\"custom-term\", \"kitty\"]", "[\"foot\"]"] {
            let config =
                Config::parse(&format!("[pixels]\nterminal_processes = {list}"), &us()).unwrap();
            let again = Config::parse(&config.render(), &us()).unwrap();
            assert_eq!(config.scan.terminals, again.scan.terminals);
        }
        for list in ["[\"\"]", "[\"  \"]", "[\"/usr/bin/kitty\"]"] {
            assert!(
                Config::parse(&format!("[pixels]\nterminal_processes = {list}"), &us()).is_err()
            );
        }
    }

    #[test]
    fn window_and_terminal_hints_have_independent_switches_and_round_trip() {
        let defaults = Config::parse("", &us()).unwrap();
        assert!(defaults.scan.window_hint);
        assert!(!defaults.scan.terminal_hint);
        for window in [true, false] {
            for terminal in [true, false] {
                let config = Config::parse(&format!(
                    "[hints]\nwindow_hint = {window}\n[pixels]\nterminal_hint = {terminal}\ndetector = \"off\""
                ), &us()).unwrap();
                let again = Config::parse(&config.render(), &us()).unwrap();
                assert_eq!(
                    (again.scan.window_hint, again.scan.terminal_hint),
                    (window, terminal)
                );
            }
        }
        assert!(Config::parse("[hints]\nwindow_hint = \"on\"", &us()).is_err());
    }

    #[test]
    fn terminal_hint_is_independent_of_the_pixel_detector() {
        assert!(!Config::parse("", &us()).unwrap().scan.terminal_hint);
        for detector in ["full", "fast", "off"] {
            for enabled in [true, false] {
                let text = format!("[pixels]\ndetector = {detector:?}\nterminal_hint = {enabled}");
                let config = Config::parse(&text, &us()).unwrap();
                assert_eq!(config.scan.terminal_hint, enabled);
                let again = Config::parse(&config.render(), &us()).unwrap();
                assert_eq!(again.scan.terminal_hint, enabled);
                assert_eq!(again.scan.pixels, config.scan.pixels);
            }
        }
        assert!(Config::parse("[pixels]\nterminal_hint = \"off\"", &us()).is_err());
    }

    #[test]
    fn nearby_hint_merging_is_disabled_unless_set() {
        for (text, expected) in [
            ("", 0),
            ("[scan]\nmerge_distance_px = 5", 5),
            ("[scan]\nmerge_distance_px = 12", 12),
            ("[scan]\nmerge_distance_px = 0", 0),
        ] {
            let config = Config::parse(text, &us()).unwrap();
            assert_eq!(config.merge_distance, expected);
            let again = Config::parse(&config.render(), &us()).unwrap();
            assert_eq!(again.merge_distance, expected);
        }
        for value in ["-1", "65536", "1.5"] {
            assert!(Config::parse(&format!("[scan]\nmerge_distance_px = {value}"), &us()).is_err());
        }
    }

    #[test]
    fn tags_refresh_every_half_second_unless_set() {
        let read = |text: &str| Config::parse(text, &us()).unwrap().refresh;
        assert_eq!(read(""), Some(Duration::from_millis(500)));
        assert_eq!(
            read("[scan]\nrefresh_ms = 250"),
            Some(Duration::from_millis(250))
        );
        assert_eq!(read("[scan]\nrefresh_ms = 0"), None);
        let err = |text: &str| format!("{:#}", Config::parse(text, &us()).unwrap_err());
        assert!(err("[scan]\nrefresh_ms = -1").contains("invalid value"));
        assert!(err("[scan]\nrefresh_ms = 5").contains("at least 100"));
        let typo = Config::parse("[scan]\nrefrash = 9", &us()).unwrap();
        assert_eq!(typo.refresh, Some(Duration::from_millis(500)));
        assert_eq!(typo.skipped.len(), 1);
        for text in ["", "[scan]\nrefresh_ms = 250", "[scan]\nrefresh_ms = 0"] {
            let config = Config::parse(text, &us()).unwrap();
            let again = Config::parse(&config.render(), &us()).unwrap();
            assert_eq!(
                again.refresh, config.refresh,
                "{text:?} reads back the same"
            );
        }
    }

    #[test]
    fn disabled_shortcuts_are_independent_of_the_default_action() {
        let config = Config::parse("[keys]\ndefault_action = \"right\"\nright = false\nleft = \".\"\nhelp = false\nrepeat = false", &us()).unwrap();
        assert_eq!(config.verbs.default_action(), Action::Right);
        assert_eq!(config.verbs.label(Action::Right), None);
        assert_eq!(config.verbs.action_of(key(52, false)), Some(Action::Left));
        assert!(!config.verbs.is_help(key(53, true)));
        assert_eq!(Config::parse(&config.render(), &us()).unwrap(), config);
        for action in Action::ALL {
            let config =
                Config::parse(&format!("[keys]\n{} = false", action.name()), &us()).unwrap();
            assert_eq!(config.verbs.label(action), None);
            assert_eq!(Config::parse(&config.render(), &us()).unwrap(), config);
        }
        for command in ["right", "repeat", "help"] {
            for value in ["true", "\"\""] {
                let err =
                    Config::parse(&format!("[keys]\n{command} = {value}"), &us()).unwrap_err();
                assert!(
                    format!("{err:#}").contains(&format!("[keys] {command}: give a key or false"))
                );
            }
        }
        assert!(Config::parse("[keys]\nclose = false", &us()).is_err());
    }

    #[test]
    fn a_capital_repeat_key_leaves_its_letter_a_tag() {
        let config = Config::parse("[keys]\nalphabet = \"asdf\"\nrepeat = \"F\"", &us()).unwrap();
        let f = key(33, true);
        assert!(config.verbs.is_repeat(f));
        assert!(!config.verbs.is_repeat(key(33, false)));
        assert_eq!(labels(&config), "asdf");
        assert_eq!(Config::parse(&config.render(), &us()).unwrap(), config);
        let off = Config::parse("[keys]\nrepeat = false", &us()).unwrap();
        assert!(!off.verbs.is_repeat(f));
    }

    #[test]
    fn repeat_and_help_accept_capitals_symbols_and_named_keys() {
        for command in ["repeat", "help"] {
            for binding in ["R", "_", "F1"] {
                let config =
                    Config::parse(&format!("[keys]\n{command} = {binding:?}"), &us()).unwrap();
                let key = decode_key(binding, &us()).unwrap();
                if command == "repeat" {
                    assert!(config.verbs.is_repeat(key));
                    assert!(!config.verbs.is_repeat(Key {
                        shift: !key.shift,
                        ..key
                    }));
                } else {
                    assert!(config.verbs.is_help(key));
                    assert!(!config.verbs.is_help(Key {
                        shift: !key.shift,
                        ..key
                    }));
                }
                assert_eq!(Config::parse(&config.render(), &us()).unwrap(), config);
            }
        }
    }

    #[test]
    fn text_mode_has_no_key() {
        // Tab switches modes, and `[input] start` picks the first: no
        // key of its own goes to text mode.
        let skipped = Config::parse("[keys]\ntext = \"q\"", &us())
            .unwrap()
            .skipped;
        assert!(
            skipped[0].starts_with("Skipped \"text\" in [keys]"),
            "{skipped:?}"
        );
        let legend = Config::parse("", &us())
            .unwrap()
            .verbs
            .legend(true, true)
            .text;
        assert!(!legend.contains("text mode"), "{legend}");
    }

    #[test]
    fn a_launch_opens_in_find_mode_unless_the_file_says_hints() {
        let start = |text: &str| Config::parse(text, &us()).map(|config| config.start);
        assert_eq!(start("").unwrap(), StartMode::Find);
        assert_eq!(
            start("[input]\nstart = \"hints\"").unwrap(),
            StartMode::Hints
        );
        assert!(start("[input]\nstart = \"tags\"").is_err());
    }

    #[test]
    fn tags_go_beside_their_control_unless_placed_and_the_input_box_never_does() {
        assert_eq!(
            Config::parse("", &us()).unwrap().style.position,
            Position::Auto
        );
        let placed = Config::parse("[hints]\nposition = \"bottom-right\"", &us()).unwrap();
        assert_eq!(placed.style.position, Position::BottomRight);
        let again = Config::parse(&placed.render(), &us()).unwrap();
        assert_eq!(again.style.position, Position::BottomRight);
        let err = format!(
            "{:#}",
            Config::parse("[input]\nposition = \"auto\"", &us()).unwrap_err()
        );
        assert!(err.contains("[input] position: auto is for hints"), "{err}");
    }

    #[test]
    fn hidden_hint_filter_defaults_on_and_round_trips() {
        assert!(Config::parse("", &us()).unwrap().scan.hide_hidden);
        let config = Config::parse("[hints]\nhide_hidden = false", &us()).unwrap();
        assert!(!config.scan.hide_hidden);
        assert!(
            !Config::parse(&config.render(), &us())
                .unwrap()
                .scan
                .hide_hidden
        );
    }

    #[test]
    fn skipping_findable_targets_defaults_on_and_round_trips() {
        assert!(Config::parse("", &us()).unwrap().hint_skip_findable);
        let config = Config::parse("[hints]\nskip_findable = false", &us()).unwrap();
        assert!(!config.hint_skip_findable);
        assert!(
            !Config::parse(&config.render(), &us())
                .unwrap()
                .hint_skip_findable
        );
    }

    #[test]
    fn each_mode_has_one_colour_and_both_read_back_the_same() {
        let defaults = Config::parse("", &us()).unwrap();
        assert_eq!(defaults.hint_color, style::HINT);
        assert_eq!(defaults.style, Style::default());
        assert_eq!(defaults.find_color, style::FIND);
        assert_eq!(
            defaults.marks,
            Marks::tinted(style::FIND, 3.0, StartMark::Off)
        );
        let mine = Config::parse(
            "[hints]\ncolor = \"#335\"\n[words]\ncolor = \"#f80\"\nfirst_character = \"dot\"",
            &us(),
        )
        .unwrap();
        let blue = Color::rgba(0x33, 0x33, 0x55, 0xff);
        assert_eq!(mine.style, defaults.style.clone().tinted(blue));
        assert_eq!(
            mine.style.text,
            Color::rgba(0xf5, 0xf5, 0xf7, 0xff),
            "white on dark"
        );
        let orange = Color::rgba(0xff, 0x88, 0, 0xff);
        assert_eq!(mine.marks, Marks::tinted(orange, 3.0, StartMark::Dot));
        assert_eq!(Config::parse(&mine.render(), &us()).unwrap(), mine);
        assert_eq!(Config::parse(&defaults.render(), &us()).unwrap(), defaults);
    }

    #[test]
    fn the_looks_of_each_part_are_no_settings() {
        for gone in [
            "[hints]\nbackground = \"#fff\"",
            "[hints]\ngradient = \"global\"",
            "[hints]\ncase = \"lower\"",
            "[hints.pixels]\nsize = 12",
            "[hints.arrow]\nlength = 4",
            "[words.matches]\nborder_width = 2",
            "[words.first_character]\nmark = \"dot\"",
            "[input]\nsize = 20",
            "[input]\nprefix = \"find: \"",
            "[messages]\nno_match_color = \"#f00\"",
            "[messages]\nduration_ms = 2000",
            "[messages]\nvisible = false",
        ] {
            let ignored = Config::parse(gone, &us()).map_or(true, |c| !c.skipped.is_empty());
            assert!(ignored, "{gone}");
        }
    }

    #[test]
    fn the_input_box_goes_where_it_is_told_but_never_beside_a_target() {
        let config = Config::parse("[input]\nposition = \"top\"\noffset = [0, 40]", &us()).unwrap();
        assert_eq!(config.input.style.position, Position::Top);
        assert_eq!(config.input.style.offset, [0, 40]);
        assert_eq!(config.input.style.font, config.style.font, "the tags' font");
        assert_eq!(Config::parse(&config.render(), &us()).unwrap(), config);
        let err = format!(
            "{:#}",
            Config::parse("[input]\nposition = \"auto\"", &us()).unwrap_err()
        );
        assert!(err.contains("auto is for hints"), "{err}");
    }

    #[test]
    fn rendered_config_reads_back_the_same() {
        let text = "[keys]\nalphabet = \"ciaehtns\"\ndefault_action = \"right\"\nleft = \".\"\nhover = '\"'\nrepeat = \"Q\"\n\
                    [keys.aliases]\n\";\" = \"c\"\n[hints]\nsize = 15\nposition = \"top\"\noffset = [3, -2]\n[pointer]\nrestore_on_action = false\nnudge_px = 9";
        let config = Config::parse(text, &us()).unwrap();
        let again = Config::parse(&config.render(), &us()).unwrap();
        assert_eq!(again.alphabet, config.alphabet);
        assert_eq!(again.verbs, config.verbs);
        assert_eq!(again.style, config.style);
        assert_eq!(again.input, config.input);
        assert_eq!(again.restore_on_action, config.restore_on_action);
        assert_eq!(again.nudge, 9);
    }

    #[test]
    fn a_left_out_letter_is_written_back_so_it_stays_out() {
        // Repeat takes `,` from the alphabet and right's default. Rendering
        // must retain the written alphabet so the same defaults stay unbound.
        let config = Config::parse("[keys]\nalphabet = \"as,\"\nrepeat = \",\"", &us()).unwrap();
        assert_eq!(labels(&config), "as");
        let rendered = config.render();
        assert!(rendered.contains("alphabet = \"as,\""), "{rendered}");
        let again = Config::parse(&rendered, &us()).unwrap();
        assert_eq!(again.alphabet, config.alphabet);
        assert_eq!(again.verbs, config.verbs);
    }

    #[test]
    fn defaults_read_back_the_same_on_latin_layouts() {
        // Defaults follow physical positions; rendered bindings must retain
        // both their layout-specific labels and Shift on every readback.
        for (name, variant) in [
            ("us", ""),
            ("us", "dvorak"),
            ("us", "colemak"),
            ("fr", ""),
            ("fr", "bepo"),
            ("de", "neo"),
        ] {
            let layout = Layout::named(name, variant);
            let config = Config::parse("", &layout).unwrap();
            assert!(
                config
                    .verbs
                    .keys
                    .iter()
                    .all(|(_, _, label)| is_verb_key(label)),
                "{name}({variant}): every default verb must be a capital, symbol or named key"
            );
            let rendered = config.render();
            let again = Config::parse(&rendered, &layout)
                .unwrap_or_else(|e| panic!("{name}({variant}): {e:#}\n{rendered}"));
            assert_eq!(again.alphabet, config.alphabet, "{name}({variant})");
            assert_eq!(again.verbs, config.verbs, "{name}({variant})");
        }
        let config = Config::parse("", &Layout::named("fr", "")).unwrap();
        assert_eq!(config.verbs.label(Action::Drag), Some("G"));
    }

    #[test]
    fn missing_explicit_file_is_an_error() {
        assert!(Config::load(Some(Path::new("/nonexistent/wayhint.toml")), &us()).is_err());
    }

    /// The settings in `text`, commented out or not, as TOML: `# size = 13`
    /// reads as `size = 13`. Prose and examples (`# ";" = "c"`) stay
    /// comments: only a lower-case name before `=` is a setting.
    fn settings(text: &str) -> toml::Table {
        let is_name = |key: &str| {
            let key = key.trim();
            !key.is_empty() && key.chars().all(|c| c.is_ascii_lowercase() || c == '_')
        };
        let lines: Vec<&str> = text
            .lines()
            .map(|line| {
                line.strip_prefix("# ")
                    .filter(|rest| rest.split_once('=').is_some_and(|(key, _)| is_name(key)))
                    .unwrap_or(line)
            })
            .collect();
        toml::from_str(&lines.join("\n")).unwrap()
    }

    #[test]
    fn the_default_file_shows_every_setting_at_its_default() {
        let defaults = Config::parse("", &us()).unwrap();
        assert_eq!(
            settings(DEFAULT),
            settings(&defaults.render()),
            "config.default.toml lists every setting `wayhint config` prints, at its default"
        );
        let uncommented = toml::to_string(&settings(DEFAULT)).unwrap();
        let written = Config::parse(&uncommented, &us()).unwrap();
        assert_eq!(
            settings(&written.render()),
            settings(&defaults.render()),
            "uncommented, the same values"
        );
        let copied = Config::parse(DEFAULT, &us()).unwrap();
        assert_eq!(copied.render(), defaults.render(), "copied as it is, too");
    }

    #[test]
    fn scrolling_hover_and_drag_use_the_personal_defaults() {
        let config = Config::parse("", &us()).unwrap();
        let verbs = &config.verbs;
        assert_eq!(
            verbs.action_of(key(104, false)),
            Some(Action::ScrollUp),
            "PageUp"
        );
        assert_eq!(verbs.action_of(key(109, false)), Some(Action::ScrollDown));
        assert_eq!(verbs.action_of(key(35, true)), Some(Action::Hover), "H");
        assert_eq!(verbs.action_of(key(34, true)), Some(Action::Drag), "G");
        assert_eq!(verbs.action_of(key(32, true)), Some(Action::Double), "D");
        assert_eq!(verbs.action_of(key(20, true)), Some(Action::Triple), "T");
        assert_eq!(config.scroll, 2);
        let mine = Config::parse(
            "[keys]\nscroll_up = \"PgUp\"\nscroll_down = \"pagedown\"\ndrag = \"_\"\n[pointer]\nscroll_steps = 3",
            &us(),
        )
        .unwrap();
        assert_eq!(mine.verbs.label(Action::ScrollUp), Some("PageUp"));
        assert_eq!(mine.verbs.action_of(key(12, true)), Some(Action::Drag));
        assert_eq!(mine.scroll, 3);
        let err = |text: &str| format!("{:#}", Config::parse(text, &us()).unwrap_err());
        assert!(err("[pointer]\nscroll_steps = 0").contains("1-50"));
        assert!(err("[pointer]\nscroll_steps = 51").contains("1-50"));
    }

    #[test]
    fn a_default_key_gives_way_to_a_key_the_file_writes() {
        let config = Config::parse("[keys]\nhover = \"R\"\nback = \"M\"", &us()).unwrap();
        assert_eq!(config.verbs.action_of(key(19, true)), Some(Action::Hover));
        assert_eq!(config.verbs.label(Action::Right), None);
        assert_eq!(config.verbs.label(Action::Middle), None);
        let rendered = config.render();
        assert!(
            rendered.contains("# right has no key: its default, \"R\""),
            "{rendered}"
        );
        let again = Config::parse(&rendered, &us()).unwrap();
        assert_eq!(again.verbs, config.verbs);
    }

    #[test]
    fn old_names_are_skipped() {
        for old in [
            "[hints]\nmatched = \"#11223344\"",
            "[words.style]\nbackground = \"#55667788\"",
            "[words.input]\nsize = 9",
            "[words]\npick_unique = true",
            "[pointer]\nafter = \"leave\"",
        ] {
            assert!(skips(old), "{old}");
        }
    }

    /// Whether `text` parses with a key skipped.
    fn skips(text: &str) -> bool {
        !Config::parse(text, &us()).unwrap().skipped.is_empty()
    }

    #[test]
    fn acceptance_settings_are_independent_and_round_trip() {
        let defaults = Config::parse("", &us()).unwrap();
        assert!(defaults.hint_auto_accept);
        assert!(!defaults.text_auto_accept);
        for hints in [false, true] {
            for text in [false, true] {
                let written =
                    format!("[hints]\nauto_accept = {hints}\n[words]\nauto_accept = {text}");
                let config = Config::parse(&written, &us()).unwrap();
                let again = Config::parse(&config.render(), &us()).unwrap();
                assert_eq!(again.hint_auto_accept, hints);
                assert_eq!(again.text_auto_accept, text);
            }
        }
        for invalid in [
            "[hints]\nauto_accept = \"enter\"",
            "[words]\nauto_accept = 1",
        ] {
            assert!(Config::parse(invalid, &us()).is_err(), "{invalid}");
        }
        assert!(skips("[hints]\nauto_acceppt = false"));
    }

    #[test]
    fn settle_is_150_ms_unless_set() {
        assert_eq!(
            Config::parse("", &us()).unwrap().settle,
            Duration::from_millis(150)
        );
        let config = Config::parse("[pointer]\nsettle_ms = 400", &us()).unwrap();
        assert_eq!(config.settle, Duration::from_millis(400));
        let again = Config::parse(&config.render(), &us()).unwrap();
        assert_eq!(again.settle, config.settle);
        let err = format!(
            "{:#}",
            Config::parse("[pointer]\nsettle_ms = 2001", &us()).unwrap_err()
        );
        assert!(err.contains("settle"), "{err}");
    }

    #[test]
    fn help_uses_question_mark_unless_that_is_taken() {
        let config = Config::parse("", &us()).unwrap();
        assert!(config.verbs.is_help(key(53, true)), "?");
        assert!(!config.verbs.is_help(key(53, false)));
        assert_eq!(config.verbs.action_of(key(50, true)), Some(Action::Middle));
        assert_eq!(
            Config::parse(&config.render(), &us()).unwrap().verbs,
            config.verbs
        );
        let written = Config::parse("[keys]\nhelp = \"!\"", &us()).unwrap();
        assert!(written.verbs.is_help(key(2, true)));
        let none = Config::parse("[keys]\nhelp = false", &us()).unwrap();
        assert!(!none.verbs.is_help(key(53, true)));
        let taken = Config::parse("[keys]\nhover = \"?\"", &us()).unwrap();
        assert!(!taken.verbs.is_help(key(53, true)));
        let rendered = taken.render();
        assert!(rendered.contains("# help has no key"), "{rendered}");
        assert_eq!(Config::parse(&rendered, &us()).unwrap().verbs, taken.verbs);
        let legend = config.verbs.legend(true, true).text;
        assert!(legend.starts_with("Left click\thint\n"), "{legend}");
        assert!(legend.contains("Right click\t⇧R hint"), "{legend}");
    }

    #[test]
    fn settings_uses_slash_unless_that_is_taken() {
        let config = Config::parse("", &us()).unwrap();
        assert!(config.verbs.is_settings(key(53, false)), "/");
        assert!(config.verbs.legend(true, true).text.contains("Settings\t/"));
        // An older file that put help on `/` still loads: settings steps aside.
        let old = Config::parse("[keys]\nhelp = \"/\"", &us()).unwrap();
        assert!(old.verbs.is_help(key(53, false)));
        assert!(!old.verbs.is_settings(key(53, false)));
        assert!(old.render().contains("# settings has no key"));
        let letter = Config::parse("[keys]\nalphabet = \"asdf/\"", &us()).unwrap();
        assert!(!letter.verbs.is_settings(key(53, false)));
        assert_eq!(labels(&letter), "asdf/");
        assert_eq!(
            Config::parse(&letter.render(), &us()).unwrap().verbs,
            letter.verbs
        );
        let clash = Config::parse("[keys]\nsettings = \"R\"\nright = \"R\"", &us()).unwrap_err();
        assert!(
            format!("{clash:#}").contains("right and settings"),
            "{clash:#}"
        );
        let off = Config::parse("[keys]\nsettings = false", &us()).unwrap();
        assert!(!off.verbs.is_settings(key(53, false)));
        assert!(!off.verbs.legend(true, true).text.contains("Settings"));
    }

    #[test]
    fn the_lines_key_is_a_capital_l_in_both_legends_with_its_own() {
        let config = Config::parse("", &us()).unwrap();
        assert!(config.verbs.is_lines(key(38, true)), "L");
        assert!(
            !config.verbs.is_lines(key(38, false)),
            "l stays a hint letter"
        );
        assert!(
            config
                .verbs
                .legend(true, true)
                .text
                .contains("Select lines\t⇧L")
        );
        assert!(config.verbs.text_legend().text.contains("Select lines\t⇧L"));
        let first = config.verbs.lines_legend(false).text;
        assert!(first.starts_with("First line\thint\n"), "{first}");
        assert!(!first.contains("Extend"), "{first}");
        let last = config.verbs.lines_legend(true).text;
        assert!(last.contains("Extend\t↑ ↓"), "{last}");
        assert!(last.ends_with("Close\tEsc"), "{last}");
        let clash = Config::parse("[keys]\nlines = \"R\"\nright = \"R\"", &us()).unwrap_err();
        assert!(
            format!("{clash:#}").contains("right and lines"),
            "{clash:#}"
        );
        let off = Config::parse("[keys]\nlines = false", &us()).unwrap();
        assert!(!off.verbs.is_lines(key(38, true)));
        assert!(off.render().contains("lines = false"));
        assert!(!off.verbs.text_legend().text.contains("Select lines"));
    }

    #[test]
    fn the_all_key_is_a_capital_a_and_its_legend_says_what_it_would_do() {
        let config = Config::parse("", &us()).unwrap();
        assert!(config.verbs.is_all(key(30, true)), "A");
        assert!(
            !config.verbs.is_all(key(30, false)),
            "a stays a hint letter"
        );
        let legend = |skipping| config.verbs.legend(true, skipping).text;
        assert!(legend(true).contains("Show all hints\t⇧A"));
        assert!(legend(false).contains("Show fewer hints\t⇧A"));
        assert!(!config.verbs.text_legend().text.contains("hints\t⇧A"));
        let clash = Config::parse("[keys]\nall = \"R\"\nright = \"R\"", &us()).unwrap_err();
        assert!(format!("{clash:#}").contains("right and all"), "{clash:#}");
        let off = Config::parse("[keys]\nall = false", &us()).unwrap();
        assert!(!off.verbs.is_all(key(30, true)));
        assert!(off.render().contains("all = false"));
        assert!(!off.verbs.legend(true, true).text.contains("Show all"));
    }

    #[test]
    fn the_legend_writes_shift_on_capitals_only() {
        assert_eq!(keycap("R"), "⇧R");
        assert_eq!(keycap("Ω"), "⇧Ω");
        for plain in [",", "?", "Home", "Esc", "PageUp"] {
            assert_eq!(keycap(plain), plain);
        }
    }

    #[test]
    fn a_drag_lists_only_what_ends_it() {
        let verbs = Config::parse("", &us()).unwrap().verbs;
        assert_eq!(
            verbs.drag_legend(false, true).text,
            "Drop\thint\nDrop at pointer\tEnter\nMove the pointer\tarrows\nCancel\tEsc"
        );
        assert!(
            verbs
                .drag_legend(false, false)
                .text
                .starts_with("Drop\thint Enter\n")
        );
        assert!(
            verbs
                .drag_legend(true, true)
                .text
                .starts_with("Drop\ttext Enter\n")
        );
        assert!(verbs.legend(true, true).text.contains("Drag\t⇧G hint"));
    }

    #[test]
    fn peek_is_a_capital_by_default_and_any_free_key_when_written() {
        let defaults = Config::parse("", &us()).unwrap();
        assert_eq!(defaults.verbs.peek(), Some(key(25, true)), "P");
        assert!(labels(&defaults).contains('p'), "p stays a tag letter");
        assert!(
            defaults
                .verbs
                .legend(true, true)
                .text
                .contains("Peek underneath\thold ⇧P")
        );
        assert!(defaults.verbs.text_legend().text.contains("\thold ⇧P"));

        let mine = Config::parse("[keys]\npeek = \"W\"", &us()).unwrap();
        assert_eq!(mine.verbs.peek(), Some(key(17, true)));
        assert_eq!(
            Config::parse(&mine.render(), &us()).unwrap().verbs,
            mine.verbs
        );
        let off = Config::parse("[keys]\npeek = false", &us()).unwrap();
        assert_eq!(off.verbs.peek(), None);
        assert!(off.render().contains("peek = false"));
        assert_eq!(
            Config::parse(&off.render(), &us()).unwrap().verbs,
            off.verbs
        );

        let clash = Config::parse("[keys]\npeek = \"R\"\nright = \"R\"", &us()).unwrap_err();
        assert!(format!("{clash:#}").contains("right and peek"), "{clash:#}");
        let lower = Config::parse("[keys]\npeek = \"w\"", &us()).unwrap_err();
        assert!(format!("{lower:#}").contains("lower-case"), "{lower:#}");
        let taken = Config::parse("[keys]\nright = \"P\"", &us()).unwrap();
        assert_eq!(
            taken.verbs.peek(),
            None,
            "a written key wins over a default"
        );
        assert!(taken.render().contains("# peek has no key"));
    }

    #[test]
    fn the_input_box_can_be_hidden() {
        assert!(
            Config::parse("", &us()).unwrap().input.visible,
            "drawn by default"
        );
        let hidden = Config::parse("[input]\nvisible = false", &us()).unwrap();
        assert!(!hidden.input.visible);
        let again = Config::parse(&hidden.render(), &us()).unwrap();
        assert!(!again.input.visible);
    }

    #[test]
    fn the_input_box_is_solid_unless_translucent() {
        let solid = Config::parse("", &us()).unwrap().input;
        assert!(!solid.translucent);
        assert_eq!(solid.style.background.a, 0xff, "solid by default");
        let glass = Config::parse("[input]\ntranslucent = true", &us()).unwrap();
        assert!(glass.input.translucent);
        let a = glass.input.style.background.a;
        assert!(a > 0x8c && a < 0xff, "over Hyprland's 0.55 blur floor: {a}");
        let again = Config::parse(&glass.render(), &us()).unwrap();
        assert!(again.input.translucent);
    }
}

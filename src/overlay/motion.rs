//! The overlay's motion: the input box's entrance and shake, the peek's
//! fade, the arrows' glyph, the current match's pop, a drag's lift, the
//! caret's blink and the spinner. Each is a pure function of time. All
//! but the caret and the spinner settle within a fraction of a second;
//! those two step a few times a second, so the overlay is never busy
//! drawing for long, and holds still once all is at rest.

use std::{
    f32::consts::{PI, TAU},
    time::{Duration, Instant},
};

use super::draw::{Entrance, Faded, Opacity};
use crate::geometry::Point;

/// The time between a motion's frames: about one a refresh.
pub const FRAME: Duration = Duration::from_millis(16);

/// How long a shake lasts: by then its swing is under a third of a px.
const SHAKE: Duration = Duration::from_millis(600);
/// How often the spring swings each way, per second.
const SHAKE_HZ: f32 = 5.5;
/// The spring's damping ratio: low enough for three swings you can see.
const SHAKE_DAMPING: f32 = 0.2;
/// The spring's reach, in px; its first swing goes about 12.
const SHAKE_PX: f32 = 16.0;

/// The input box struck sideways on a spring, as a field refusing a
/// password shakes. A kick while it swings doesn't start it over: one
/// more strike waits, and lands two swings in, while a key is still down.
/// So a key held or hammered keeps one shake going, and once every key is
/// up the shake already going dies down and nothing follows.
#[derive(Debug, Default)]
pub struct Shake {
    /// When each strike still swinging landed, oldest first: two at most,
    /// as the next lands in the last one's tail.
    struck: Vec<Instant>,
    again: bool,
}

impl Shake {
    pub fn kick(&mut self, now: Instant) {
        self.advance(now, true);
        match self.struck.last() {
            Some(&last) if now < last + again_after() => self.again = true,
            _ => self.struck.push(now),
        }
    }

    /// How far the box is moved sideways at `now`, in px; `None` at rest.
    /// The strike waiting lands only if a key is `held`.
    pub fn offset(&mut self, now: Instant, held: bool) -> Option<f32> {
        self.advance(now, held);
        (!self.struck.is_empty()).then(|| {
            self.struck
                .iter()
                .map(|&at| swing(now.saturating_duration_since(at)))
                .sum()
        })
    }

    /// Lands the waiting strike once it's due, and lets go of the strikes
    /// that have died down.
    fn advance(&mut self, now: Instant, held: bool) {
        if let Some(&last) = self.struck.last()
            && self.again
            && now >= last + again_after()
        {
            self.again = false;
            // When it was due, not when it was looked at: a late frame
            // doesn't put the two out of step.
            if held {
                self.struck.push(last + again_after());
            }
        }
        self.struck.retain(|&at| now < at + SHAKE);
    }

    pub fn moving(&self) -> bool {
        !self.struck.is_empty()
    }
}

/// The spring's damped frequency, in radians a second, and how fast its
/// swing dies down.
fn spring() -> (f32, f32) {
    let natural = TAU * SHAKE_HZ;
    let decay = SHAKE_DAMPING * natural;
    let damped = natural * (1.0 - SHAKE_DAMPING * SHAKE_DAMPING).sqrt();
    (damped, decay)
}

/// When the next strike lands: two whole swings in, as the box passes
/// the middle heading the way a strike pushes it, so the two add up into
/// one shake instead of reading as two.
fn again_after() -> Duration {
    let (damped, _) = spring();
    Duration::from_secs_f32(2.0 * TAU / damped)
}

/// A damped spring's swing `elapsed` after it was struck: from rest, out
/// and back, each swing a little over half the last.
fn swing(elapsed: Duration) -> f32 {
    let t = elapsed.as_secs_f32();
    let (damped, decay) = spring();
    SHAKE_PX * (-decay * t).exp() * (damped * t).sin()
}

/// How long the overlay takes to fade for a peek, and to come back: back
/// is quicker, because the next key is on its way.
const FADE_OUT: Duration = Duration::from_millis(200);
const FADE_IN: Duration = Duration::from_millis(120);

/// An opacity out of 255, easing toward a peek's level and back, or the
/// arrows' glyph in and out. A change of mind halfway turns around from
/// where it is.
#[derive(Debug)]
pub struct Level {
    from: f32,
    to: u8,
    since: Instant,
}

impl Level {
    /// At rest at `at`.
    pub fn new(at: u8, now: Instant) -> Self {
        Self {
            from: f32::from(at),
            to: at,
            since: now,
        }
    }

    /// What it's headed toward.
    pub fn target(&self) -> u8 {
        self.to
    }

    /// Heads toward `to`, unless it's already headed there.
    pub fn toward(&mut self, to: u8, now: Instant) {
        if to != self.to {
            self.from = self.value(now);
            self.to = to;
            self.since = now;
        }
    }

    /// The opacity at `now`.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // between 0 and 255
    pub fn at(&self, now: Instant) -> u8 {
        self.value(now).round() as u8
    }

    pub fn moving(&self, now: Instant) -> bool {
        let still = (self.from - f32::from(self.to)).abs() < 0.5;
        !still && self.progress(now) < 1.0
    }

    fn value(&self, now: Instant) -> f32 {
        let eased = 1.0 - (1.0 - self.progress(now)).powi(3);
        self.from + (f32::from(self.to) - self.from) * eased
    }

    fn progress(&self, now: Instant) -> f32 {
        let length = if f32::from(self.to) < self.from {
            FADE_OUT
        } else {
            FADE_IN
        };
        let elapsed = now.saturating_duration_since(self.since);
        (elapsed.as_secs_f32() / length.as_secs_f32()).min(1.0)
    }
}

/// The tags' and the input box's opacity, each easing on its own toward
/// what a held peek key fades: the box goes first, the tags after it.
#[derive(Debug)]
pub struct Fade {
    faded: Faded,
    tags: Level,
    input: Level,
}

impl Fade {
    pub fn new(now: Instant) -> Self {
        Self {
            faded: Faded::Nothing,
            tags: Level::new(u8::MAX, now),
            input: Level::new(u8::MAX, now),
        }
    }

    /// Heads toward what's `faded`, unless it's already headed there.
    pub fn toward(&mut self, faded: Faded, now: Instant) {
        self.faded = faded;
        let to = faded.opacity();
        self.tags.toward(to.tags, now);
        self.input.toward(to.input, now);
    }

    /// What it's headed toward.
    pub fn target(&self) -> Faded {
        self.faded
    }

    /// The opacity at `now`.
    pub fn at(&self, now: Instant) -> Opacity {
        Opacity {
            tags: self.tags.at(now),
            input: self.input.at(now),
        }
    }

    pub fn moving(&self, now: Instant) -> bool {
        self.tags.moving(now) || self.input.moving(now)
    }
}

/// How long the current match's pop lasts, and how far its mark grows
/// each side at the top, in px: a fixed reach, so a long line pops no
/// more than a short word.
const POP: Duration = Duration::from_millis(240);
const POP_PX: f32 = 3.0;

/// The current match's mark growing and settling back when a key moves
/// the match somewhere new, as the Find indicator bounces: the eye follows
/// it there. Typing more of the same match leaves it be, and so does a
/// refresh that finds its text moved.
#[derive(Debug, Default)]
pub struct Pop {
    /// Where the current match last started.
    at: Option<Point>,
    since: Option<Instant>,
}

impl Pop {
    /// Pops if the current match now starts somewhere new, unless a
    /// `refresh` moved it there. No current match keeps the last place:
    /// the match a rescan brings back where it was doesn't pop.
    pub fn watch(&mut self, current: Option<Point>, refresh: bool, now: Instant) {
        if current.is_some() && current != self.at {
            self.at = current;
            if !refresh {
                self.since = Some(now);
            }
        }
    }

    /// How far the mark grows each side at `now`, in px; `None` at rest.
    pub fn grow(&mut self, now: Instant) -> Option<f32> {
        let elapsed = now.saturating_duration_since(self.since?);
        let t = elapsed.as_secs_f32() / POP.as_secs_f32();
        if t >= 1.0 {
            self.since = None;
            return None;
        }
        // Quickly out, then gently down: it lands without a bump.
        let eased = 1.0 - (1.0 - t).powi(2);
        Some(POP_PX * (PI * eased).sin())
    }

    pub fn moving(&self) -> bool {
        self.since.is_some()
    }
}

/// How long the input box takes to come in, and to become opaque: it
/// reads before it has finished growing.
const INTRO: Duration = Duration::from_millis(320);
const INTRO_FADE: Duration = Duration::from_millis(180);
/// How big the box starts, of its size.
const INTRO_SCALE: f32 = 0.95;
/// The spring it grows on, in the terms SwiftUI gives one: how long a
/// swing takes, in s, and how much of the bounce is damped away. This one
/// lands without a bounce you can see.
const INTRO_RESPONSE: f32 = 0.3;
const INTRO_DAMPING: f32 = 0.75;

/// The input box coming in as a run starts:
/// fading in while it grows the last few percent to its size. Once only:
/// the box stays up between rounds, and a run reopened for new settings
/// skips it.
#[derive(Debug, Default)]
pub struct Intro {
    since: Option<Instant>,
    over: bool,
}

impl Intro {
    /// No entrance: the box shows as it is.
    pub fn skip(&mut self) {
        self.over = true;
    }

    /// The box shows for the first time.
    pub fn start(&mut self, now: Instant) {
        if !self.over {
            self.over = true;
            self.since = Some(now);
        }
    }

    /// How far in the box has come at `now`.
    pub fn at(&mut self, now: Instant) -> Entrance {
        let Some(since) = self.since else {
            return Entrance::REST;
        };
        let elapsed = now.saturating_duration_since(since);
        if elapsed >= INTRO {
            self.since = None;
            return Entrance::REST;
        }
        let t = elapsed.as_secs_f32();
        let faded = (t / INTRO_FADE.as_secs_f32()).min(1.0);
        Entrance {
            scale: INTRO_SCALE + (1.0 - INTRO_SCALE) * settle(t, INTRO_RESPONSE, INTRO_DAMPING),
            opacity: ease(faded),
        }
    }

    pub fn moving(&self) -> bool {
        self.since.is_some()
    }
}

/// A damped spring's way from 0 to 1, `t` s after it's let go, with a
/// swing taking `response` s and `damping` of the bounce damped away.
fn settle(t: f32, response: f32, damping: f32) -> f32 {
    let natural = TAU / response;
    let decay = damping * natural;
    let damped = natural * (1.0 - damping * damping).sqrt();
    1.0 - (-decay * t).exp() * ((damped * t).cos() + decay / damped * (damped * t).sin())
}

/// Quick at first, gentle at the end: `t` from 0 to 1.
fn ease(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// How long a grab's lift takes to settle, and to fade to what's left
/// behind; and how long that takes to fade away once it drops.
const LIFT: Duration = Duration::from_millis(450);
const LIFT_FADE: Duration = Duration::from_millis(250);
const LAND: Duration = Duration::from_millis(200);
/// The lift's spring: a small bounce, as a lifted item has.
const LIFT_RESPONSE: f32 = 0.35;
const LIFT_DAMPING: f32 = 0.65;

/// A drag's start while its button is down: it grows on a spring from
/// where it was picked to its own size, fading to a ghost of itself, as
/// a lifted item leaves its place dimmed. When it drops, the ghost fades
/// away.
#[derive(Debug, Default)]
pub struct Lift {
    down: bool,
    since: Option<Instant>,
}

impl Lift {
    /// The button went down, or came up.
    pub fn watch(&mut self, down: bool, now: Instant) {
        if down != self.down {
            self.down = down;
            self.since = Some(now);
        }
    }

    pub fn down(&self) -> bool {
        self.down
    }

    /// How the start shows at `now`; `None` once it's gone.
    pub fn at(&mut self, now: Instant) -> Option<Lifted> {
        let elapsed = now.saturating_duration_since(self.since?);
        let t = elapsed.as_secs_f32();
        if !self.down {
            let gone = t / LAND.as_secs_f32();
            if gone >= 1.0 {
                self.since = None;
                return None;
            }
            return Some(Lifted {
                grown: 1.0,
                faded: 1.0,
                shown: 1.0 - ease(gone),
            });
        }
        if elapsed >= LIFT {
            return Some(Lifted::REST);
        }
        Some(Lifted {
            grown: settle(t, LIFT_RESPONSE, LIFT_DAMPING),
            faded: ease(t / LIFT_FADE.as_secs_f32()),
            shown: 1.0,
        })
    }

    pub fn moving(&self, now: Instant) -> bool {
        self.since.is_some_and(|since| {
            let length = if self.down { LIFT } else { LAND };
            now < since + length
        })
    }
}

/// A drag's start as it lifts: how far it has `grown` from its picked
/// size to its own (past 1 as it bounces), how far it has `faded` to a
/// ghost, from 0 to 1, and how much of that ghost is still `shown` as it
/// goes once dropped.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lifted {
    pub grown: f32,
    pub faded: f32,
    pub shown: f32,
}

impl Lifted {
    pub const REST: Self = Self {
        grown: 1.0,
        faded: 1.0,
        shown: 1.0,
    };
}

/// How long the caret shows, and then hides, as it blinks: half a
/// second each way.
const BLINK: Duration = Duration::from_millis(500);

/// The input box's insertion point, which says the keys come here: solid
/// while typing, blinking once the keys stop, on and off with no fade
/// between.
#[derive(Debug)]
pub struct Caret {
    /// The last key typed: the blink starts over, shown, from there.
    since: Instant,
}

impl Caret {
    pub fn new(now: Instant) -> Self {
        Self { since: now }
    }

    /// Something was typed: solid again for a while.
    pub fn typed(&mut self, now: Instant) {
        self.since = now;
    }

    /// Whether it shows at `now`.
    pub fn shows(&self, now: Instant) -> bool {
        self.blinks(now).is_multiple_of(2)
    }

    /// When it next shows or hides.
    pub fn flips(&self, now: Instant) -> Instant {
        self.since + BLINK * (self.blinks(now) + 1)
    }

    /// How many half-blinks have gone by at `now`.
    fn blinks(&self, now: Instant) -> u32 {
        let elapsed = now.saturating_duration_since(self.since);
        u32::try_from(elapsed.as_millis() / BLINK.as_millis()).unwrap_or(u32::MAX - 1)
    }
}

/// How long the spinner takes to fade in, and to step on one spoke: it
/// turns once a second.
const SPIN_FADE: Duration = Duration::from_millis(200);
const SPIN_STEP: Duration = Duration::from_millis(125);

/// The spinner's spokes.
pub const SPOKES: u32 = 8;

/// The input box's activity indicator while the windows are read: it
/// fades in, then its brightest spoke steps round. Nothing moves between
/// steps, so it wants a frame a step, not one a refresh.
#[derive(Debug, Default)]
pub struct Spinner {
    /// When it started; `None` while nothing loads.
    since: Option<Instant>,
}

/// The spinner as it stands: which spoke is brightest, and how far it
/// has faded in, from 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spin {
    pub lit: u32,
    pub shown: f32,
}

impl Spinner {
    /// Starts it with the first frame that's `loading`, and stops it with
    /// the first that isn't.
    pub fn watch(&mut self, loading: bool, now: Instant) {
        if !loading {
            self.since = None;
        } else if self.since.is_none() {
            self.since = Some(now);
        }
    }

    /// How it stands at `now`, while it runs.
    pub fn at(&self, now: Instant) -> Option<Spin> {
        let elapsed = now.saturating_duration_since(self.since?);
        Some(Spin {
            lit: Self::steps(elapsed) % SPOKES,
            shown: (elapsed.as_secs_f32() / SPIN_FADE.as_secs_f32()).min(1.0),
        })
    }

    /// When it next changes after `now`: a frame a refresh while it fades
    /// in, then the next step.
    pub fn next(&self, now: Instant) -> Option<Instant> {
        let since = self.since?;
        let elapsed = now.saturating_duration_since(since);
        Some(if elapsed < SPIN_FADE {
            now + FRAME
        } else {
            since + SPIN_STEP * (Self::steps(elapsed) + 1)
        })
    }

    /// How many steps have gone by in `elapsed`.
    fn steps(elapsed: Duration) -> u32 {
        u32::try_from(elapsed.as_millis() / SPIN_STEP.as_millis()).unwrap_or(u32::MAX - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spinner_fades_in_then_steps_a_spoke_at_a_time() {
        let start = Instant::now();
        let mut spinner = Spinner::default();
        assert_eq!((spinner.at(start), spinner.next(start)), (None, None));
        spinner.watch(true, start);
        let first = spinner.at(start).unwrap();
        assert_eq!((first.lit, first.shown), (0, 0.0));
        assert_eq!(spinner.next(start), Some(start + FRAME), "fading in");
        spinner.watch(true, start + ms(100));
        assert_eq!(
            spinner.at(start + ms(100)).unwrap().shown,
            0.5,
            "kept going"
        );
        let on = start + ms(300);
        assert_eq!(spinner.at(on), Some(Spin { lit: 2, shown: 1.0 }));
        assert_eq!(spinner.next(on), Some(start + ms(375)), "the next step");
        assert_eq!(
            spinner.at(start + ms(1000)).unwrap().lit,
            0,
            "a turn a second"
        );
        spinner.watch(false, on);
        assert_eq!((spinner.at(on), spinner.next(on)), (None, None));
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn the_box_comes_in_once_growing_and_fading_in() {
        let start = Instant::now();
        let mut intro = Intro::default();
        intro.start(start);
        let first = intro.at(start);
        assert!((first.scale - INTRO_SCALE).abs() < 1e-3 && first.opacity == 0.0);
        let mid = intro.at(start + ms(90));
        assert!(mid.scale > 0.97 && mid.scale < 1.0, "{mid:?}");
        assert!(mid.opacity > 0.5 && mid.opacity < 1.0, "{mid:?}");
        let late = intro.at(start + ms(300));
        assert!(
            (late.scale - 1.0).abs() < 0.002 && (late.opacity - 1.0).abs() < 1e-6,
            "{late:?}"
        );
        assert_eq!(intro.at(start + ms(320)), Entrance::REST);
        assert!(!intro.moving());
        intro.start(start + ms(400));
        assert!(!intro.moving(), "once only");
    }

    #[test]
    fn a_grab_lifts_on_a_spring_to_a_ghost_and_fades_away_once_dropped() {
        let start = Instant::now();
        let mut lift = Lift::default();
        assert_eq!(lift.at(start), None, "nothing held");
        lift.watch(true, start);
        let first = lift.at(start).unwrap();
        assert_eq!((first.grown, first.faded, first.shown), (0.0, 0.0, 1.0));
        let peak = (0..450)
            .map(|n| lift.at(start + ms(n)).unwrap().grown)
            .fold(0.0, f32::max);
        assert!(peak > 1.0 && peak < 1.1, "a small bounce: {peak}");
        assert_eq!(lift.at(start + ms(250)).unwrap().faded, 1.0);
        assert_eq!(lift.at(start + ms(450)), Some(Lifted::REST));
        assert!(!lift.moving(start + ms(450)));
        lift.watch(true, start + ms(500));
        assert!(!lift.moving(start + ms(500)), "still down: no new lift");

        lift.watch(false, start + ms(600));
        let landing = lift.at(start + ms(650)).unwrap();
        assert!(landing.shown > 0.0 && landing.shown < 1.0, "{landing:?}");
        assert_eq!((landing.grown, landing.faded), (1.0, 1.0));
        assert_eq!(lift.at(start + ms(800)), None, "gone");
        assert!(!lift.moving(start + ms(800)));
    }

    #[test]
    fn a_skipped_intro_never_starts() {
        let mut intro = Intro::default();
        intro.skip();
        intro.start(Instant::now());
        assert!(!intro.moving());
        assert_eq!(intro.at(Instant::now()), Entrance::REST);
    }

    #[test]
    fn the_caret_stays_on_while_typing_and_blinks_after() {
        let start = Instant::now();
        let mut caret = Caret::new(start);
        assert!(caret.shows(start + ms(499)));
        assert!(!caret.shows(start + ms(500)));
        assert!(caret.shows(start + ms(1000)));
        assert_eq!(caret.flips(start + ms(700)), start + ms(1000));
        caret.typed(start + ms(700));
        assert!(caret.shows(start + ms(1100)), "a key starts it over, shown");
    }

    #[test]
    fn a_shake_swings_both_ways_dies_down_and_ends() {
        let start = Instant::now();
        let mut shake = Shake::default();
        shake.kick(start);
        let swings: Vec<f32> = (0..600)
            .map(|n| shake.offset(start + ms(n), false).unwrap())
            .collect();
        assert_eq!(swings[0], 0.0, "starts at rest");
        let high = swings.iter().copied().fold(0.0, f32::max);
        let low = swings.iter().copied().fold(0.0, f32::min);
        assert!((10.0..14.0).contains(&high), "first swing {high}");
        assert!(low < -5.0, "swings back: {low}");
        assert!(swings[500..].iter().all(|x| x.abs() < 1.0), "dies down");
        assert_eq!(shake.offset(start + ms(600), false), None, "over");
        assert!(!shake.moving());
    }

    #[test]
    fn a_kick_while_held_lands_two_swings_in_and_adds_up() {
        let start = Instant::now();
        let again = again_after();
        assert!((ms(350)..ms(400)).contains(&again), "{again:?}");
        let mut shake = Shake::default();
        shake.kick(start);
        let before = shake.offset(start + ms(100), true);
        shake.kick(start + ms(100));
        shake.kick(start + ms(200));
        assert_eq!(shake.offset(start + ms(100), true), before, "not restarted");
        // Both swing at once, with no jump where the second lands.
        let mut at = |t: Duration| shake.offset(start + t, true).unwrap();
        assert!(at(again).abs() < 0.5, "lands as the box passes the middle");
        let both = swing(again + ms(50)) + swing(ms(50));
        assert!((at(again + ms(50)) - both).abs() < 1e-4);
        // Only one waited: once the first is still, the second ends alone.
        assert_eq!(shake.offset(start + again + ms(600), true), None);
    }

    #[test]
    fn with_no_key_down_the_waiting_strike_never_lands() {
        let start = Instant::now();
        let mut shake = Shake::default();
        shake.kick(start);
        shake.kick(start + ms(100));
        let later = again_after() + ms(50);
        assert_eq!(shake.offset(start + later, false), Some(swing(later)));
        assert_eq!(
            shake.offset(start + ms(600), true),
            None,
            "ends with the first"
        );
    }

    #[test]
    fn a_kick_in_the_tail_lands_at_once() {
        let start = Instant::now();
        let mut shake = Shake::default();
        shake.kick(start);
        shake.kick(start + ms(450));
        let both = swing(ms(500)) + swing(ms(50));
        assert_eq!(shake.offset(start + ms(500), false), Some(both));
    }

    #[test]
    fn a_kick_at_rest_starts_a_shake() {
        let start = Instant::now();
        let mut shake = Shake::default();
        shake.kick(start);
        shake.kick(start + ms(700));
        assert_eq!(shake.offset(start + ms(750), false), Some(swing(ms(50))));
    }

    #[test]
    fn the_level_eases_down_and_back_from_where_it_is() {
        let start = Instant::now();
        let mut level = Level::new(u8::MAX, start);
        assert!(!level.moving(start));
        level.toward(0x20, start);
        let halfway = level.at(start + ms(100));
        assert!(halfway < 0x80 && halfway > 0x20, "eases out: {halfway}");
        assert_eq!(level.at(start + ms(200)), 0x20);
        assert!(!level.moving(start + ms(200)));
        // Let go halfway: back up from there, without a jump.
        let mut turned = Level::new(u8::MAX, start);
        turned.toward(0x20, start);
        let from = turned.at(start + ms(50));
        turned.toward(u8::MAX, start + ms(50));
        assert_eq!(turned.at(start + ms(50)), from);
        assert_eq!(turned.at(start + ms(170)), u8::MAX);
    }

    #[test]
    fn a_fade_eases_the_box_first_then_the_tags() {
        let start = Instant::now();
        let mut fade = Fade::new(start);
        assert_eq!(fade.at(start), Opacity::FULL);
        fade.toward(Faded::Input, start);
        let half = fade.at(start + ms(100));
        assert_eq!(half.tags, u8::MAX, "the tags stay");
        assert!(half.input < u8::MAX && half.input > 0x20, "eases: {half:?}");
        assert_eq!(fade.at(start + ms(200)), Faded::Input.opacity());
        fade.toward(Faded::All, start + ms(1000));
        assert_eq!(fade.at(start + ms(1000)).input, 0x20, "the box stays faded");
        assert_eq!(fade.at(start + ms(1200)), Faded::All.opacity());
        assert!(!fade.moving(start + ms(1200)));
        fade.toward(Faded::Nothing, start + ms(1300));
        assert_eq!(fade.at(start + ms(1420)), Opacity::FULL, "back together");
    }

    #[test]
    fn a_match_pops_where_it_moves_to_and_not_where_it_stays() {
        let start = Instant::now();
        let mut pop = Pop::default();
        let here = Some(Point::new(10, 20));
        pop.watch(here, false, start);
        let peak = (0..240)
            .filter_map(|n| pop.grow(start + ms(n)))
            .fold(0.0, f32::max);
        assert!(peak > 2.5 && peak <= POP_PX, "{peak}");
        assert_eq!(pop.grow(start + ms(240)), None);
        // Gone between rounds and back in the same place: no pop.
        pop.watch(None, false, start + ms(300));
        pop.watch(here, false, start + ms(400));
        assert!(!pop.moving());
        pop.watch(Some(Point::new(10, 60)), false, start + ms(500));
        assert!(pop.grow(start + ms(560)).is_some());
    }

    #[test]
    fn a_match_its_text_carries_does_not_pop() {
        let start = Instant::now();
        let mut pop = Pop::default();
        pop.watch(Some(Point::new(10, 20)), false, start);
        assert_eq!(pop.grow(start + ms(240)), None);
        // A terminal printed a line: the refresh finds the match higher up.
        pop.watch(Some(Point::new(10, 4)), true, start + ms(500));
        assert!(!pop.moving());
        // A key back to where it is now doesn't pop either; one elsewhere does.
        pop.watch(Some(Point::new(10, 4)), false, start + ms(600));
        assert!(!pop.moving());
        pop.watch(Some(Point::new(10, 40)), false, start + ms(700));
        assert!(pop.moving());
    }
}

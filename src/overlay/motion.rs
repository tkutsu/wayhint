//! The overlay's motion: the input box's shake, the peek's fade and the
//! current match's pop. Each is a pure function of time that settles
//! within a fraction of a second, so the overlay is never busy drawing
//! for long, and each holds still once it's at rest.

use std::{
    f32::consts::{PI, TAU},
    time::{Duration, Instant},
};

use super::draw::{Faded, Opacity};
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
/// more shake waits, and follows once this one is still, so a key
/// hammered keeps it going and a single press shakes once.
#[derive(Debug, Default)]
pub struct Shake {
    since: Option<Instant>,
    again: bool,
}

impl Shake {
    pub fn kick(&mut self, now: Instant) {
        if self.offset(now).is_some() {
            self.again = true;
        } else {
            self.since = Some(now);
        }
    }

    /// How far the box is moved sideways at `now`, in px; `None` at rest.
    pub fn offset(&mut self, now: Instant) -> Option<f32> {
        let since = self.since?;
        let elapsed = now.saturating_duration_since(since);
        if elapsed < SHAKE {
            return Some(swing(elapsed));
        }
        self.since = None;
        if std::mem::take(&mut self.again) {
            // The next shake starts where this one ended, not where it
            // was looked at: a late frame doesn't stretch the pause.
            self.since = Some(since + SHAKE);
            return self.offset(now);
        }
        None
    }

    pub fn moving(&self) -> bool {
        self.since.is_some()
    }
}

/// A damped spring's swing `elapsed` after it was struck: from rest, out
/// and back, each swing a little over half the last.
fn swing(elapsed: Duration) -> f32 {
    let t = elapsed.as_secs_f32();
    let natural = TAU * SHAKE_HZ;
    let decay = SHAKE_DAMPING * natural;
    let damped = natural * (1.0 - SHAKE_DAMPING * SHAKE_DAMPING).sqrt();
    SHAKE_PX * (-decay * t).exp() * (damped * t).sin()
}

/// How long the overlay takes to fade for a peek, and to come back: back
/// is quicker, because the next key is on its way.
const FADE_OUT: Duration = Duration::from_millis(200);
const FADE_IN: Duration = Duration::from_millis(120);

/// The overlay's opacity out of 255, easing toward a peek's level and
/// back. A change of mind halfway turns around from where it is.
#[derive(Debug)]
pub struct Level {
    from: f32,
    to: u8,
    since: Instant,
}

impl Level {
    pub fn new(now: Instant) -> Self {
        Self {
            from: f32::from(u8::MAX),
            to: u8::MAX,
            since: now,
        }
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
            tags: Level::new(now),
            input: Level::new(now),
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

/// The current match's mark growing and settling back when the match
/// moves somewhere new, as the Find indicator bounces: the eye follows it
/// there. Typing more of the same match leaves it be.
#[derive(Debug, Default)]
pub struct Pop {
    /// Where the current match last started.
    at: Option<Point>,
    since: Option<Instant>,
}

impl Pop {
    /// Pops if the current match now starts somewhere new. No current
    /// match keeps the last place: the match a rescan brings back where
    /// it was doesn't pop.
    pub fn watch(&mut self, current: Option<Point>, now: Instant) {
        if current.is_some() && current != self.at {
            self.at = current;
            self.since = Some(now);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn a_shake_swings_both_ways_dies_down_and_ends() {
        let start = Instant::now();
        let mut shake = Shake::default();
        shake.kick(start);
        let swings: Vec<f32> = (0..600)
            .map(|n| shake.offset(start + ms(n)).unwrap())
            .collect();
        assert_eq!(swings[0], 0.0, "starts at rest");
        let high = swings.iter().copied().fold(0.0, f32::max);
        let low = swings.iter().copied().fold(0.0, f32::min);
        assert!((10.0..14.0).contains(&high), "first swing {high}");
        assert!(low < -5.0, "swings back: {low}");
        assert!(swings[500..].iter().all(|x| x.abs() < 1.0), "dies down");
        assert_eq!(shake.offset(start + ms(600)), None, "over");
        assert!(!shake.moving());
    }

    #[test]
    fn kicks_while_shaking_add_one_shake_after_it_not_a_restart() {
        let start = Instant::now();
        let mut shake = Shake::default();
        shake.kick(start);
        let before = shake.offset(start + ms(100));
        shake.kick(start + ms(100));
        shake.kick(start + ms(200));
        assert_eq!(shake.offset(start + ms(100)), before, "not restarted");
        // The second starts where the first ends, and is the only one.
        assert_eq!(shake.offset(start + ms(650)), Some(swing(ms(50))));
        assert_eq!(shake.offset(start + ms(1200)), None);
    }

    #[test]
    fn a_kick_at_rest_starts_a_shake() {
        let start = Instant::now();
        let mut shake = Shake::default();
        shake.kick(start);
        shake.kick(start + ms(700));
        assert_eq!(shake.offset(start + ms(750)), Some(swing(ms(50))));
    }

    #[test]
    fn the_level_eases_down_and_back_from_where_it_is() {
        let start = Instant::now();
        let mut level = Level::new(start);
        assert!(!level.moving(start));
        level.toward(0x20, start);
        let halfway = level.at(start + ms(100));
        assert!(halfway < 0x80 && halfway > 0x20, "eases out: {halfway}");
        assert_eq!(level.at(start + ms(200)), 0x20);
        assert!(!level.moving(start + ms(200)));
        // Let go halfway: back up from there, without a jump.
        let mut turned = Level::new(start);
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
        pop.watch(here, start);
        let peak = (0..240)
            .filter_map(|n| pop.grow(start + ms(n)))
            .fold(0.0, f32::max);
        assert!(peak > 2.5 && peak <= POP_PX, "{peak}");
        assert_eq!(pop.grow(start + ms(240)), None);
        // Gone between rounds and back in the same place: no pop.
        pop.watch(None, start + ms(300));
        pop.watch(here, start + ms(400));
        assert!(!pop.moving());
        pop.watch(Some(Point::new(10, 60)), start + ms(500));
        assert!(pop.grow(start + ms(560)).is_some());
    }
}

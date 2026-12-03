//! The real mouse's buttons, read from `/dev/input`, so a click the user
//! makes by hand ends the run.
//!
//! Wayland shows a client no clicks outside its own surfaces, and the
//! overlay takes none. The kernel's event devices see every button of
//! every mouse, on every monitor, before the compositor does, and they
//! never see wayhint's own clicks: those go through the compositor's
//! virtual pointer. Reading them needs the `input` group.
//!
//! Only devices with a left button are opened, so no keyboard is read,
//! and none made by software (uinput, under `/sys/devices/virtual`):
//! `ydotoold` or a keyboard-driven mouse clicks for a program, not a hand.
//! A touchpad's tap is turned into a click by the compositor, so only its
//! physical button counts.

use std::{fs, os::fd::OwnedFd, path::Path};

use anyhow::{Result, bail};
use rustix::fs::{Mode, OFlags};

/// `struct input_event`: a `timeval` of two longs, then the type, the code
/// and the value.
const TIME: usize = 2 * size_of::<usize>();
pub const SIZE: usize = TIME + 8;
const EV_KEY: u16 = 1;
/// `BTN_LEFT` to `BTN_TASK`: a mouse's buttons.
const BUTTONS: std::ops::RangeInclusive<u16> = 0x110..=0x117;

/// The mice whose buttons can be read. An error if there are mice but
/// none can be opened: the user isn't in the `input` group.
pub fn open() -> Result<Vec<OwnedFd>> {
    let mut mice = Vec::new();
    let mut refused = None;
    for entry in fs::read_dir("/sys/class/input")?.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str().filter(|n| n.starts_with("event")) else {
            continue;
        };
        if !is_mouse(&entry.path()) {
            continue;
        }
        let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC;
        match rustix::fs::open(Path::new("/dev/input").join(name), flags, Mode::empty()) {
            Ok(fd) => mice.push(fd),
            Err(e) => refused = Some(e),
        }
    }
    if let (true, Some(e)) = (mice.is_empty(), refused) {
        bail!("can't read the mice in /dev/input ({e}); add yourself to the input group");
    }
    Ok(mice)
}

/// Whether the device at `sys` (`/sys/class/input/eventN`) is a real one
/// with a left button.
fn is_mouse(sys: &Path) -> bool {
    let real = fs::canonicalize(sys.join("device"))
        .is_ok_and(|device| !device.starts_with("/sys/devices/virtual"));
    real && fs::read_to_string(sys.join("device/capabilities/key"))
        .is_ok_and(|keys| has_left_button(&keys))
}

/// Whether sysfs's key bitmap, words of a `long` in hex with the highest
/// first, has `BTN_LEFT`.
fn has_left_button(keys: &str) -> bool {
    let bit = usize::from(*BUTTONS.start());
    let word = usize::BITS as usize;
    keys.split_whitespace()
        .rev()
        .nth(bit / word)
        .and_then(|w| u64::from_str_radix(w, 16).ok())
        .is_some_and(|w| w >> (bit % word) & 1 == 1)
}

/// Whether the events read in `bytes` press a mouse button.
pub fn pressed(bytes: &[u8]) -> bool {
    bytes.as_chunks::<SIZE>().0.iter().any(|event| {
        let [kind, code] =
            [0, 2].map(|at| u16::from_ne_bytes([event[TIME + at], event[TIME + at + 1]]));
        let value = i32::from_ne_bytes([
            event[TIME + 4],
            event[TIME + 5],
            event[TIME + 6],
            event[TIME + 7],
        ]);
        kind == EV_KEY && BUTTONS.contains(&code) && value == 1
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: u16, code: u16, value: i32) -> Vec<u8> {
        let mut bytes = vec![0; TIME];
        bytes.extend(kind.to_ne_bytes());
        bytes.extend(code.to_ne_bytes());
        bytes.extend(value.to_ne_bytes());
        bytes
    }

    #[test]
    fn a_button_press_counts_and_its_release_and_keys_do_not() {
        let left = event(EV_KEY, 0x110, 1);
        let side = event(EV_KEY, 0x113, 1);
        let release = event(EV_KEY, 0x110, 0);
        let key = event(EV_KEY, 30, 1);
        let sync = event(0, 0, 0);
        assert!(pressed(&[release.clone(), left, sync.clone()].concat()));
        assert!(pressed(&side));
        assert!(!pressed(&[release, key, sync].concat()));
    }

    #[test]
    fn a_mouse_has_the_left_button_bit_and_a_keyboard_does_not() {
        // A Razer mouse and a keyboard, as this machine's sysfs has them.
        assert!(has_left_button("1f0000 0 0 0 0"));
        assert!(!has_left_button(
            "1000000000007 ff98007a000007ff febeffdfffefffff fffffffffffffffe"
        ));
        assert!(!has_left_button("0"));
    }
}

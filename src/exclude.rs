//! Windows that get no hints and no find matches, `[exclude]`. Wayhint
//! still opens over them; they only cover what's under them, as a window
//! it can't read does. `apps` names them by window class or executable;
//! `games` adds whatever looks like a game, found by how it was started
//! rather than by name:
//!
//! - Steam starts every game, native or Proton, with `SteamGameId` set,
//!   and Proton's windows are classed `steam_app_<id>`.
//! - Wine and Proton run as `wine*` executables, and Wine's X11 windows
//!   are classed after the `.exe`. Lutris, Heroic, Bottles and jc141's
//!   Windows releases all run through it.
//! - jc141's native releases run from their mounted `files/groot`.
//! - gamescope, by name.
//!
//! An emulator, by name from the list below, keeps the hints on its menus
//! and loses only what would land on the game: the hints read from its
//! pixels, the only way the game's picture ever gets any, and the window
//! hint of a window with nothing else to hint (its game window).

use std::path::Path;

use crate::desktop::{self, Window};

/// Emulators and frontends, by executable or class (or a reverse-DNS
/// class's last part: `org.DolphinEmu.dolphin-emu`), in lower case.
const EMULATORS: &[&str] = &[
    "ares",
    "azahar",
    "bsnes",
    "cemu",
    "citra",
    "citra-qt",
    "citron",
    "desmume",
    "dolphin-emu",
    "dosbox",
    "dosbox-staging",
    "duckstation",
    "duckstation-qt",
    "eden",
    "es-de",
    "fceux",
    "flycast",
    "gopher64",
    "lime3ds",
    "mame",
    "mednafen",
    "melonds",
    "mgba",
    "mgba-qt",
    "mupen64plus",
    "pcsx2",
    "pcsx2-qt",
    "ppsspp",
    "ppssppqt",
    "ppssppsdl",
    "primehack",
    "redream",
    "retroarch",
    "rmg",
    "rpcs3",
    "ryujinx",
    "scummvm",
    "shadps4",
    "simple64",
    "snes9x",
    "snes9x-gtk",
    "sudachi",
    "vita3k",
    "xemu",
    "xenia",
    "xenia_canary",
];

/// What a scan leaves out of a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    /// Everything: no hints, no window hint, no text for find mode.
    Window,
    /// Hints from its pixels, and its window hint when nothing else in it
    /// gets one: an emulator's game, not its menus.
    Pixels,
}

/// What `[exclude]` leaves alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exclude {
    /// Window classes or executable names, matched whole, any case.
    pub apps: Vec<String>,
    /// Games and emulators too.
    pub games: bool,
}

impl Default for Exclude {
    fn default() -> Self {
        Self {
            apps: Vec::new(),
            games: true,
        }
    }
}

impl Exclude {
    /// What a scan leaves out of `window`, if anything.
    pub fn skip(&self, window: &Window) -> Option<Skip> {
        if desktop::named(window, &self.apps) {
            Some(Skip::Window)
        } else if self.games {
            game(window)
        } else {
            None
        }
    }
}

/// Whether `window` looks like a game ([`Skip::Window`]) or an emulator
/// ([`Skip::Pixels`]).
pub fn game(window: &Window) -> Option<Skip> {
    let exe = std::fs::read_link(format!("/proc/{}/exe", window.pid)).ok();
    let environ = std::fs::read(format!("/proc/{}/environ", window.pid)).unwrap_or_default();
    looks_like_game(&window.class, exe.as_deref(), &environ)
}

/// [`game`] on what it read, for tests. An emulator Steam started is
/// still an emulator, with menus of its own.
fn looks_like_game(class: &str, exe: Option<&Path>, environ: &[u8]) -> Option<Skip> {
    let class = class.to_lowercase();
    let program = exe
        .and_then(Path::file_name)
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_lowercase();
    let emulator = |name: &str| {
        EMULATORS.contains(&name)
            || name
                .rsplit_once('.')
                .is_some_and(|(_, last)| EMULATORS.contains(&last))
    };
    let steam = environ.split(|&b| b == 0).any(|var| {
        var.strip_prefix(b"SteamGameId=")
            .is_some_and(|id| !id.is_empty() && id != b"0")
    });
    if emulator(&class) || emulator(&program) {
        return Some(Skip::Pixels);
    }
    let game = class.starts_with("steam_app_")
        || Path::new(&class).extension().is_some_and(|e| e == "exe")
        || class == "gamescope"
        || program.starts_with("wine")
        || program == "gamescope"
        || exe.is_some_and(|p| p.to_string_lossy().contains("/files/groot/"))
        || steam;
    game.then_some(Skip::Window)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skip(class: &str, exe: &str, environ: &str) -> Option<Skip> {
        let exe = (!exe.is_empty()).then(|| Path::new(exe));
        looks_like_game(class, exe, environ.replace(' ', "\0").as_bytes())
    }

    fn game(class: &str, exe: &str, environ: &str) -> bool {
        skip(class, exe, environ) == Some(Skip::Window)
    }

    fn emulator(class: &str, exe: &str, environ: &str) -> bool {
        skip(class, exe, environ) == Some(Skip::Pixels)
    }

    #[test]
    fn steam_and_proton_games_are_games() {
        let proton = "/home/u/.local/share/Steam/steamapps/common/Proton - Experimental/files/lib/wine/i386-unix/wine64-preloader";
        assert!(game("steam_app_3175395258", proton, ""));
        assert!(game("Game", "/usr/bin/game", "HOME=/h SteamGameId=1234"));
        assert!(game("eldenring.exe", "", ""));
        assert!(game("x", "/opt/wine/bin/wine", ""), "a Wayland Wine window");
    }

    #[test]
    fn steam_itself_and_ordinary_apps_are_not() {
        let steam = "/home/u/.local/share/Steam/steamrt64/steam";
        assert_eq!(skip("steam", steam, "HOME=/h SteamGameId=0"), None);
        assert_eq!(skip("firefox", "/usr/lib/firefox/firefox", "HOME=/h"), None);
        assert_eq!(skip("kitty", "/usr/bin/kitty", "SteamGameIdx=1"), None);
        assert_eq!(
            skip("org.kde.dolphin", "/usr/bin/dolphin", ""),
            None,
            "the file manager"
        );
    }

    #[test]
    fn emulators_keep_their_menus_even_from_steam() {
        assert!(emulator(
            "org.DolphinEmu.dolphin-emu",
            "/app/bin/dolphin-emu",
            ""
        ));
        assert!(emulator(
            "RetroArch",
            "/usr/bin/retroarch",
            "SteamGameId=1118310"
        ));
        assert!(emulator("x", "/usr/bin/pcsx2-qt", ""));
    }

    #[test]
    fn jc141_and_gamescope_are_games() {
        assert!(game("Game", "/mnt/g/Some Game/files/groot/game.x86_64", ""));
        assert!(game("gamescope", "/usr/bin/gamescope", ""));
    }
}

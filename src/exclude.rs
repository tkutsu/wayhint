//! Apps the shortcut leaves alone, `[exclude]`: while one has focus, a
//! launch exits before it takes the keyboard, so the app keeps every key.
//! `apps` names them by window class or executable; `games` adds whatever
//! looks like a game, found by how it was started rather than by name:
//!
//! - Steam starts every game, native or Proton, with `SteamGameId` set,
//!   and Proton's windows are classed `steam_app_<id>`.
//! - Wine and Proton run as `wine*` executables, and Wine's X11 windows
//!   are classed after the `.exe`. Lutris, Heroic, Bottles and jc141's
//!   Windows releases all run through it.
//! - jc141's native releases run from their mounted `files/groot`.
//! - gamescope, and the emulators below, by name.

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
    /// Whether the shortcut leaves `window` alone.
    pub fn covers(&self, window: &Window) -> bool {
        desktop::named(window, &self.apps) || (self.games && game(window))
    }
}

/// Whether `window` looks like a game or an emulator.
pub fn game(window: &Window) -> bool {
    let exe = std::fs::read_link(format!("/proc/{}/exe", window.pid)).ok();
    let environ = std::fs::read(format!("/proc/{}/environ", window.pid)).unwrap_or_default();
    looks_like_game(&window.class, exe.as_deref(), &environ)
}

/// [`game`] on what it read, for tests.
fn looks_like_game(class: &str, exe: Option<&Path>, environ: &[u8]) -> bool {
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
    class.starts_with("steam_app_")
        || Path::new(&class).extension().is_some_and(|e| e == "exe")
        || class == "gamescope"
        || program.starts_with("wine")
        || program == "gamescope"
        || exe.is_some_and(|p| p.to_string_lossy().contains("/files/groot/"))
        || emulator(&class)
        || emulator(&program)
        || steam
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(class: &str, exe: &str, environ: &str) -> bool {
        let exe = (!exe.is_empty()).then(|| Path::new(exe));
        looks_like_game(class, exe, environ.replace(' ', "\0").as_bytes())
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
        assert!(!game("steam", steam, "HOME=/h SteamGameId=0"));
        assert!(!game("firefox", "/usr/lib/firefox/firefox", "HOME=/h"));
        assert!(!game("kitty", "/usr/bin/kitty", "SteamGameIdx=1"));
        assert!(
            !game("org.kde.dolphin", "/usr/bin/dolphin", ""),
            "the file manager"
        );
    }

    #[test]
    fn emulators_and_jc141_games_are_games() {
        assert!(game(
            "org.DolphinEmu.dolphin-emu",
            "/app/bin/dolphin-emu",
            ""
        ));
        assert!(game("RetroArch", "/usr/bin/retroarch", ""));
        assert!(game("x", "/usr/bin/pcsx2-qt", ""));
        assert!(game("Game", "/mnt/g/Some Game/files/groot/game.x86_64", ""));
        assert!(game("gamescope", "/usr/bin/gamescope", ""));
    }
}

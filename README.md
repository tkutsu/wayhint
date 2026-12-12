# <img src="docs/icon.svg" alt="" width="40" align="top"> wayhint

[![CI](https://github.com/tkutsu/wayhint/actions/workflows/ci.yml/badge.svg)](https://github.com/tkutsu/wayhint/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)

Click anything on your Hyprland desktop from the keyboard.

![Typing "key" marks every match across Chromium, Dolphin and Neovim; Tab steps through them and Enter clicks](docs/media/find.webp)

## Two ways to click

**Find mode** is where wayhint opens. Type a word you see, and every match
lights up. `Enter` clicks the current one, and `Tab` steps to the next.

**Hint mode** puts a short hint on every button, link and field that has no
text to find. Press `Tab` to switch to it, then type a hint to click it.

![Tab switches to hint mode; typing a hint clicks its button](docs/media/hints.webp)

## Install

```sh
cargo install --locked --git https://github.com/tkutsu/wayhint
wayhint doctor
```

It needs Rust 1.88 or newer. `wayhint doctor` checks everything else and tells
you how to fix what fails. Then bind wayhint in your Hyprland config:

```lua
hl.bind("SUPER + W", hl.dsp.exec_cmd("wayhint"))
```

## Make your apps visible

wayhint reads the accessibility tree that screen readers use. Apps that hide
theirs still get hints, guessed from their pixels.

| App | Setup |
|---|---|
| Qt | `hl.env("QT_LINUX_ACCESSIBILITY_ALWAYS_ON", "1")` in your Hyprland config |
| Chromium, Electron | `--force-renderer-accessibility` in `~/.config/chromium-flags.conf` or `electron-flags.conf`, and `hl.env("ACCESSIBILITY_ENABLED", "1")` |
| GTK, Firefox | Nothing, or `gsettings set org.gnome.desktop.interface toolkit-accessibility true` if controls are missing |
| Kitty | `allow_remote_control socket-only` and `listen_on unix:${XDG_RUNTIME_DIR}/kitty-{kitty_pid}.sock` in `kitty.conf` |

Reopen an app after changing its setup. An `hl.env` line reaches apps that
your bar or launcher opens only after you log in again.

`wayhint doctor` lists which open apps are missing what, and
`wayhint doctor --fix <setting>` adds the line for you.

## Keys

| Key | Action |
|---|---|
| Letters | Find text, or type a hint in hint mode |
| `Enter` | Click the match |
| `Tab` | Switch between find and hint mode; next match once you've typed |
| Arrows | Nearest match, or move the pointer |
| `Esc` | Close |
| `?` | Show every key |
| `/` | Open settings |
| Hold `P` | Fade wayhint to see what's under it |
| `A` | In hint mode, show hints on buttons with text too, or hide them again |
| `L` | Select lines: pick the first line, then the last, or extend with `↑` `↓` and `Enter` |

### Actions

Type a capital letter anywhere before `Enter` to change the click:

| Key | Action |
|---|---|
| `R` | Right click |
| `M` | Middle click |
| `D` | Double click |
| `T` | Triple click |
| `H` | Hover |
| `G` | Drag: the next pick drops it, `Esc` cancels |

![G picks up a file by name, and the next pick drops it into a folder](docs/media/drag.webp)

### When it closes

wayhint stays open after a click, so you can keep going. It closes on `Esc`,
on its shortcut again, after a click into a text field, after selecting lines
(so `Ctrl+C` reaches the app), or when you click with the mouse yourself (that
needs your user in the `input` group).

To open in hint mode instead, set `start = "hints"` under `[input]`.
`wayhint --hints` shows a single hint screen: one action, and it's gone.

## Settings

![? lists every key, / opens the settings window](docs/media/settings.webp)

The settings window saves as you go, keeps your file's comments, and fixes app
setup with a click. It needs WebKitGTK (`webkit2gtk-4.1`):

```sh
cargo install --locked --git https://github.com/tkutsu/wayhint wayhint-settings
```

`wayhint settings` opens it, or brings it forward if it's already open, so it
can have its own shortcut:

```lua
hl.bind("SUPER + COMMA", hl.dsp.exec_cmd("wayhint settings"))
```

Prefer a file? `wayhint config --default` prints every option with an
explanation. Put the ones you change in `~/.config/wayhint/config.toml`.

### Frosted glass

Turn on Translucent in the settings (`translucent = true` under `[input]`) and
let Hyprland blur behind the input box:

```lua
hl.layer_rule({ match = { namespace = "^wayhint$" }, blur = true, blur_popups = true, ignore_alpha = 0.55 })
```

## License

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE). The pixel detector builds on
[wl-kbptr](https://github.com/moverest/wl-kbptr) and
[Neru](https://github.com/y3owk1n/neru) ([notice](src/pixels/LICENSE-NERU)).
The Hyprland protocol in [protocols/](protocols/) is BSD 3-clause.

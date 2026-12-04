//! Wayhint's settings window: a page in a webview over the config file.
//!
//! The page (`ui/`) edits `~/.config/wayhint/config.toml` in place. Each
//! change is written to a draft beside it, `wayhint config --check` reads
//! the draft, and only a draft that passes replaces the file. The
//! accessibility pane shows `wayhint doctor --json` and runs its fixes.
//! Wayhint is the one beside this binary, else the one on the PATH.

mod file;

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use serde::Serialize;
use serde_json::{Map, Value};

const DEFAULTS: &str = include_str!("../../config.default.toml");

/// What the page opens with.
#[derive(Serialize)]
struct Loaded {
    path: String,
    values: Map<String, Value>,
    defaults: Map<String, Value>,
    /// Why the file couldn't be read: the page then edits nothing.
    error: Option<String>,
}

#[tauri::command]
async fn load() -> Result<Loaded, String> {
    blocking(|| {
        let path = config_path()?;
        let text = fs::read_to_string(&path).unwrap_or_default();
        let (values, error) = match file::values(&text) {
            Ok(values) => (values, None),
            Err(e) => (Map::new(), Some(e)),
        };
        Ok(Loaded {
            path: path.display().to_string(),
            values,
            defaults: file::defaults(DEFAULTS),
            error,
        })
    })
    .await
}

/// Writes `changes` in, if wayhint accepts the result; else says why.
#[tauri::command]
async fn save(changes: Vec<(String, Value)>) -> Result<(), String> {
    blocking(move || {
        let path = config_path()?;
        // Through a link to the file it names, which keeps the link.
        let path = fs::canonicalize(&path).unwrap_or(path);
        let text = fs::read_to_string(&path).unwrap_or_default();
        let new = file::edit(&text, &changes)?;
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let draft = path.with_extension("toml.draft");
        fs::write(&draft, new).map_err(|e| e.to_string())?;
        let checked = wayhint(&["--config", &draft.to_string_lossy(), "config", "--check"]);
        let result = match checked {
            Ok(out) if out.status.success() => fs::rename(&draft, &path).map_err(|e| e.to_string()),
            Ok(out) => Err(said(&out).replace(&format!("config {}: ", draft.display()), "")),
            Err(e) => Err(e),
        };
        let _ = fs::remove_file(&draft);
        result
    })
    .await
}

/// `wayhint doctor --json`.
#[tauri::command]
async fn doctor() -> Result<Value, String> {
    blocking(|| {
        let out = wayhint(&["doctor", "--json"])?;
        serde_json::from_slice(&out.stdout).map_err(|_| said(&out))
    })
    .await
}

/// Applies one accessibility setting and says what changed.
#[tauri::command]
async fn fix(id: String) -> Result<String, String> {
    blocking(move || {
        let out = wayhint(&["doctor", "--fix", &id])?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
        } else {
            Err(said(&out))
        }
    })
    .await
}

/// Opens the config file in the default editor.
#[tauri::command]
fn edit_file() -> Result<(), String> {
    Command::new("xdg-open")
        .arg(config_path()?)
        .spawn()
        .map(drop)
        .map_err(|e| format!("xdg-open: {e}"))
}

/// Runs `work` off the main thread, which draws the window.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

/// Wayhint's config file, as wayhint finds it.
fn config_path() -> Result<PathBuf, String> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .ok_or("neither XDG_CONFIG_HOME nor HOME is set")?;
    Ok(base.join("wayhint").join("config.toml"))
}

fn wayhint(args: &[&str]) -> Result<Output, String> {
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join("wayhint")))
        .filter(|path| path.is_file());
    let program = beside.as_deref().unwrap_or(Path::new("wayhint"));
    Command::new(program)
        .args(args)
        .output()
        .map_err(|e| format!("can't run {}: {e}", program.display()))
}

/// What a failed run said: its error goes to stdout when it's quiet.
fn said(out: &Output) -> String {
    let text = [&out.stdout[..], &out.stderr[..]].concat();
    let text = String::from_utf8_lossy(&text);
    text.trim().trim_start_matches("wayhint: ").to_owned()
}

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![load, save, doctor, fix, edit_file])
        .run(tauri::generate_context!())
        .expect("the settings window failed to start");
}

//! Finding and loading the tag font.
//!
//! `fc-match` (fontconfig) turns a pattern like `"Inter:bold"` into a font
//! file, honouring the user's own fontconfig aliases and substitutions, the
//! same way every other app on the desktop finds its fonts. `fontdue` then
//! rasterizes that file: tags are a few ASCII letters, so no text shaping is
//! needed. A letter the font lacks, as typed Hebrew or Thai, comes from the
//! font fontconfig picks for it in the same style.

use std::process::Command;

use anyhow::{Context as _, Result, bail};

/// A font file and which of its fonts, for a .ttc that holds several.
pub type File = (String, u32);

/// Loads the font `pattern` resolves to, at `size` px.
pub fn load(pattern: &str, size: f32) -> Result<fontdue::Font> {
    open(&matching(pattern)?, size)
}

/// The font that draws `letter` in `pattern`'s style: what fontconfig
/// picks when the pattern's own font lacks it.
pub fn covering(pattern: &str, letter: char) -> Result<File> {
    matching(&format!("{pattern}:charset={:x}", u32::from(letter)))
}

/// The font file `pattern` resolves to.
fn matching(pattern: &str) -> Result<File> {
    let output = Command::new("fc-match")
        .args(["--format", "%{file}\n%{index}", pattern])
        .output()
        .context("running fc-match to find fonts: install fontconfig")?;
    if !output.status.success() {
        bail!(
            "fc-match {pattern:?} failed ({}): give a font `fc-list` shows",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let reply = String::from_utf8(output.stdout).context("fc-match printed a non-UTF-8 path")?;
    let (path, index) = reply.split_once('\n').unwrap_or((reply.as_str(), "0"));
    Ok((path.to_string(), index.trim().parse().unwrap_or(0)))
}

/// Loads `file` at `size` px.
pub fn open((path, index): &File, size: f32) -> Result<fontdue::Font> {
    let bytes = std::fs::read(path).with_context(|| format!("reading font {path}"))?;
    let settings = fontdue::FontSettings {
        collection_index: *index,
        // Rasterizing is tuned for this size; other sizes still work.
        scale: size,
        ..fontdue::FontSettings::default()
    };
    // fontdue's error is a `&str` without `std::error::Error`, so it's
    // turned into one by hand.
    fontdue::Font::from_bytes(bytes, settings).map_err(|e| anyhow::anyhow!("font {path}: {e}"))
}

//! Pluggable theme importers and file dispatch.

use std::path::Path;

use crate::theme::{ThemeSpec, TmThemeImporter, is_reserved_theme_name};

/// Parser turning an external theme file format into a canonical [`ThemeSpec`].
pub trait ThemeImporter: Send + Sync {
    /// Short stable identifier for this importer (e.g. `"toml"`, `"tmtheme"`).
    fn id(&self) -> &'static str;

    /// Lowercase file extensions handled by this importer (without leading `.`).
    fn extensions(&self) -> &'static [&'static str];

    /// Parse `content` into a [`ThemeSpec`], using `name_hint` as a fallback
    /// for `[meta].name` when the file itself does not specify one.
    fn parse(&self, name_hint: &str, content: &str) -> Result<ThemeSpec, String>;
}

/// Native beachcomber TOML theme importer (`*.toml`).
#[derive(Debug, Default, Clone, Copy)]
pub struct CombTomlImporter;

impl ThemeImporter for CombTomlImporter {
    fn id(&self) -> &'static str {
        "toml"
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["toml"]
    }

    fn parse(&self, name_hint: &str, content: &str) -> Result<ThemeSpec, String> {
        let mut spec: ThemeSpec =
            toml::from_str(content).map_err(|e| format!("invalid theme TOML: {e}"))?;
        if spec.meta.name.is_none() && !name_hint.is_empty() {
            spec.meta.name = Some(name_hint.to_string());
        }
        Ok(spec)
    }
}

/// The built-in theme importers shipped with `libbeachcomber`.
pub fn default_importers() -> Vec<Box<dyn ThemeImporter>> {
    vec![Box::new(CombTomlImporter), Box::new(TmThemeImporter)]
}

/// Normalize a raw theme name or file stem into a canonical lowercase slug
/// (e.g. `"Tokyo Night"` -> `"tokyo-night"`, `"Monokai_Pro"` -> `"monokai-pro"`).
pub fn normalize_theme_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

/// Parse a theme file on disk (given its `path` and UTF-8 `content`), deriving
/// its canonical lowercase slug name from the file stem, rejecting
/// [`crate::theme::RESERVED_THEME_NAMES`], and dispatching to the matching
/// [`ThemeImporter`] by case-insensitive file extension.
pub fn parse_theme_file(path: &Path, content: &str) -> Result<(String, ThemeSpec), String> {
    parse_theme_file_with(path, content, &default_importers())
}

/// Same as [`parse_theme_file`] with an explicit importer list (useful for
/// testing or custom importers).
pub fn parse_theme_file_with(
    path: &Path,
    content: &str,
    importers: &[Box<dyn ThemeImporter>],
) -> Result<(String, ThemeSpec), String> {
    let stem = path.file_stem().and_then(|s| s.to_str()).ok_or_else(|| {
        format!(
            "theme file {} has no valid UTF-8 filename stem",
            path.display()
        )
    })?;
    let name = normalize_theme_name(stem);
    if name.is_empty() {
        return Err(format!(
            "theme file {} produces an empty theme name",
            path.display()
        ));
    }
    if is_reserved_theme_name(&name) {
        return Err(format!(
            "theme name {name:?} (from {}) is reserved and cannot be overridden",
            path.display()
        ));
    }

    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .ok_or_else(|| format!("theme file {} has no extension", path.display()))?;

    let importer = importers
        .iter()
        .find(|imp| {
            imp.extensions()
                .iter()
                .any(|e| e.eq_ignore_ascii_case(&ext))
        })
        .ok_or_else(|| {
            format!(
                "unsupported theme extension \".{ext}\" for {}",
                path.display()
            )
        })?;

    let spec = importer.parse(&name, content)?;
    Ok((name, spec))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Appearance, ColorToken};
    use std::path::Path;

    #[test]
    fn comb_toml_importer_parses_full_and_partial_specs() {
        let imp = CombTomlImporter;
        let full = r##"
[meta]
name = "monokai"
author = "NavistAu"
appearance = "dark"
description = "Classic Monokai dark palette"

[fg]
text = "#f8f8f2"
muted = "dim"
accent = "#66d9ef"
product = "#66d9ef"
facet = "#66d9ef"
template = "#ae81ff"
active = "#a6e22e"
warn = "#e6db74"
error = "#f92672"
tainted = "#fd971f"

[json]
key = "dim"
string = "#a6e22e"
number = "#ae81ff"
literal = "#f92672"

[log]
fatal = "#f92672"
error = "#f92672"
warn = "#e6db74"
info = "#66d9ef"
debug = "#75715e"

[surface]
header = "#1e1f1c"
selected = "#49483e"
subtree = "#22231e"
error = "#3c1f29"
stripe = "#272822"

[pill]
live = { fg = "#a6e22e", bg = "#2a351e" }
paused = { fg = "#ae81ff", bg = "#302840" }
warn = { fg = "#e6db74", bg = "#3a361e" }
error = { fg = "#f92672", bg = "#3c1f29" }
scope = { fg = "#66d9ef", bg = "#1f3238" }
filter = { fg = "#f8f8f2", bg = "#383830" }
"##;
        let spec = imp.parse("ignored", full).unwrap();
        assert_eq!(spec.meta.name.as_deref(), Some("monokai"));
        assert_eq!(spec.meta.appearance, Some(Appearance::Dark));
        assert_eq!(spec.fg.error, ColorToken::parse("#f92672").ok());
        assert_eq!(
            spec.pill.live.unwrap().bg,
            ColorToken::parse("#2a351e").ok()
        );

        // Partial spec fills meta.name from name_hint.
        let partial = "[fg]\naccent = \"cyan\"\n";
        let p = imp.parse("minimal", partial).unwrap();
        assert_eq!(p.meta.name.as_deref(), Some("minimal"));
        assert_eq!(p.fg.accent, ColorToken::parse("cyan").ok());
        assert_eq!(p.fg.error, None);
    }

    #[test]
    fn comb_toml_importer_rejects_invalid_tokens_and_unknown_fields() {
        let imp = CombTomlImporter;

        let bad_color = "[fg]\naccent = \"#zzz\"\n";
        assert!(imp.parse("bad", bad_color).is_err());

        let unknown_fg = "[fg]\nnot_a_token = \"#ffffff\"\n";
        assert!(imp.parse("bad", unknown_fg).is_err());

        let unknown_root = "[extra]\nfoo = 1\n";
        assert!(imp.parse("bad", unknown_root).is_err());
    }

    #[test]
    fn parse_theme_file_normalizes_stems_and_rejects_reserved_names() {
        let minimal_toml = "[fg]\naccent = \"#66d9ef\"\n";

        let (name, spec) =
            parse_theme_file(Path::new("/themes/Tokyo_Night.toml"), minimal_toml).unwrap();
        assert_eq!(name, "tokyo-night");
        assert_eq!(spec.meta.name.as_deref(), Some("tokyo-night"));

        let (name2, _) =
            parse_theme_file(Path::new("/themes/My  Theme!!.TOML"), minimal_toml).unwrap();
        assert_eq!(name2, "my-theme");

        // Reserved names must be rejected.
        for reserved in [
            "auto.toml",
            "dark.toml",
            "LIGHT.toml",
            "ansi.tmTheme",
            "mono.toml",
        ] {
            let err = parse_theme_file(Path::new(reserved), minimal_toml).unwrap_err();
            assert!(
                err.contains("reserved"),
                "expected reserved error for {reserved}, got: {err}"
            );
        }

        // Unsupported extension rejected.
        let err = parse_theme_file(Path::new("monokai.yaml"), minimal_toml).unwrap_err();
        assert!(err.contains("unsupported"));
    }

    #[test]
    fn parse_theme_file_handles_case_insensitive_tmtheme_extension() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
  <key>name</key>
  <string>Solarized Dark</string>
  <key>settings</key>
  <array>
    <dict>
      <key>settings</key>
      <dict>
        <key>background</key>
        <string>#002b36</string>
        <key>foreground</key>
        <string>#839496</string>
      </dict>
    </dict>
  </array>
</dict>
</plist>"#;

        for filename in [
            "Solarized Dark.tmTheme",
            "solarized-dark.tmtheme",
            "SOLARIZED_DARK.TMTHEME",
        ] {
            let (name, spec) = parse_theme_file(Path::new(filename), xml).unwrap();
            assert_eq!(name, "solarized-dark");
            assert_eq!(spec.meta.appearance, Some(Appearance::Dark));
            assert_eq!(spec.fg.text, ColorToken::parse("#839496").ok());
        }
    }
}

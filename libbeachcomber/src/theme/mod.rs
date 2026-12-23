//! Canonical semantic theme tokens, importers, and 4-tier terminal degradation.
//!
//! Both `comb` CLI (`status`, `inspect`, logs) and `comb-ui` (`combtop`) render
//! from [`ResolvedTheme`], built from an optional [`ThemeSpec`] (loaded from
//! native `.toml` or TextMate `.tmTheme` files) or the compiled `"auto"`
//! terminal-default inference.
//!
//! Guarantees:
//! - `Ansi(8)` (`bright_black` / `DarkGray`) is never emitted by [`ResolvedTheme`];
//!   muted/grey tokens degrade to [`ResolvedColor::Dim`] instead.
//! - When `mono == true` (`NO_COLOR` / `--color never` / `--theme mono`), zero
//!   colours are emitted anywhere.

pub mod importer;
pub mod tmtheme;

use std::fmt;

use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::term::{self, Colour, Depth, Ground};

pub use importer::{
    CombTomlImporter, ThemeImporter, default_importers, normalize_theme_name, parse_theme_file,
};
pub use tmtheme::TmThemeImporter;

/// Built-in selector names that cannot be overridden by theme files.
pub const RESERVED_THEME_NAMES: &[&str] = &["auto", "dark", "light", "ansi", "mono"];

/// Returns `true` if `name` (case-insensitive, trimmed) is a reserved built-in
/// theme selector name.
pub fn is_reserved_theme_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    RESERVED_THEME_NAMES.contains(&lower.as_str())
}

const ANSI_NAMES: [&str; 8] = [
    "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
];

/// A single colour token as authored in a theme spec or `[theme.*]` override.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorToken {
    /// Reset / terminal default colour.
    Reset,
    /// SGR dim intensity (`\x1b[2m` / `Modifier::DIM`). Valid for foregrounds only.
    Dim,
    /// Concrete colour (ANSI-16 name, xterm-256 index, or 24-bit `#rrggbb`).
    Color(Colour),
}

impl ColorToken {
    /// Parse a colour token from text:
    /// - `"reset"`
    /// - `"dim"`
    /// - `"#rrggbb"` (24-bit hex)
    /// - ANSI-16 names (`"black"`..`"white"`, `"bright_black"`..`"bright_white"`)
    /// - xterm-256 indices (`"0"`..=`"255"`)
    pub fn parse(input: &str) -> Result<Self, String> {
        let s = input.trim();
        if s.is_empty() {
            return Err("invalid color token \"\": empty string".to_string());
        }
        if s == "reset" {
            return Ok(Self::Reset);
        }
        if s == "dim" {
            return Ok(Self::Dim);
        }
        if let Ok(c) = Colour::parse(s) {
            return Ok(Self::Color(c));
        }
        if s.bytes().all(|b| b.is_ascii_digit())
            && let Ok(idx) = s.parse::<u8>()
        {
            return Ok(Self::Color(Colour::Index(idx)));
        }
        Err(format!(
            "invalid color token {input:?}: expected \"reset\", \"dim\", #rrggbb, ANSI color name, or 0..=255"
        ))
    }

    /// SGR parameters for applying this token as a foreground at `depth`.
    pub fn sgr_fg(self, depth: Depth) -> Option<String> {
        match self {
            Self::Reset => None,
            Self::Dim => Some("2".to_string()),
            Self::Color(c) => Some(c.params(Ground::Fore, depth)),
        }
    }

    /// SGR parameters for applying this token as a background at `depth`.
    ///
    /// [`ColorToken::Dim`] is invalid as a background and returns `None`.
    pub fn sgr_bg(self, depth: Depth) -> Option<String> {
        match self {
            Self::Reset | Self::Dim => None,
            Self::Color(c) => Some(c.params(Ground::Back, depth)),
        }
    }

    /// Wrap `text` with this token's foreground SGR sequence when `enabled` is `true`.
    pub fn wrap_fg(self, text: &str, depth: Depth, enabled: bool) -> String {
        if !enabled {
            return text.to_string();
        }
        match self.sgr_fg(depth) {
            Some(params) => term::sgr(&params, text),
            None => text.to_string(),
        }
    }
}

impl fmt::Display for ColorToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Reset => f.write_str("reset"),
            Self::Dim => f.write_str("dim"),
            Self::Color(Colour::Rgb(r, g, b)) => write!(f, "#{r:02x}{g:02x}{b:02x}"),
            Self::Color(Colour::Index(n)) => write!(f, "{n}"),
            Self::Color(Colour::Ansi(n)) => {
                if n < 8 {
                    f.write_str(ANSI_NAMES[n as usize])
                } else if n < 16 {
                    write!(f, "bright_{}", ANSI_NAMES[(n - 8) as usize])
                } else {
                    write!(f, "{n}")
                }
            }
        }
    }
}

impl Serialize for ColorToken {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for ColorToken {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ColorTokenVisitor;

        impl<'de> Visitor<'de> for ColorTokenVisitor {
            type Value = ColorToken;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(
                    "a color string (\"reset\", \"dim\", #rrggbb, ANSI name, or 0..=255) or integer 0..=255",
                )
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                ColorToken::parse(v).map_err(E::custom)
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                u8::try_from(v)
                    .map(|idx| ColorToken::Color(Colour::Index(idx)))
                    .map_err(|_| E::custom(format!("color index {v} out of range 0..=255")))
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                u8::try_from(v)
                    .map(|idx| ColorToken::Color(Colour::Index(idx)))
                    .map_err(|_| E::custom(format!("color index {v} out of range 0..=255")))
            }
        }

        deserializer.deserialize_any(ColorTokenVisitor)
    }
}

fn deserialize_bg_color<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<ColorToken>, D::Error> {
    let opt = Option::<ColorToken>::deserialize(deserializer)?;
    if matches!(opt, Some(ColorToken::Dim)) {
        return Err(de::Error::custom(
            "\"dim\" is not valid for a background color",
        ));
    }
    Ok(opt)
}

/// Foreground/background/bold specification for a UI status pill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PillToken {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fg: Option<ColorToken>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_bg_color"
    )]
    pub bg: Option<ColorToken>,
    #[serde(default)]
    pub bold: bool,
}

impl PillToken {
    fn apply_override(base: Option<Self>, over: Option<Self>) -> Option<Self> {
        match (base, over) {
            (None, None) => None,
            (Some(b), None) => Some(b),
            (None, Some(o)) => Some(o),
            (Some(b), Some(o)) => Some(Self {
                fg: o.fg.or(b.fg),
                bg: o.bg.or(b.bg),
                bold: o.bold || b.bold,
            }),
        }
    }
}

/// Polarity / colour-model hint for a theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    #[default]
    Dark,
    Light,
    Ansi,
}

/// Optional metadata block `[meta]` in a theme spec.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThemeMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub appearance: Option<Appearance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Foreground semantic tokens `[fg]`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThemeFg {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<ColorToken>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub muted: Option<ColorToken>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent: Option<ColorToken>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub product: Option<ColorToken>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facet: Option<ColorToken>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<ColorToken>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<ColorToken>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warn: Option<ColorToken>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ColorToken>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tainted: Option<ColorToken>,
}

/// JSON value syntax tokens `[json]`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThemeJson {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<ColorToken>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub string: Option<ColorToken>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<ColorToken>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub literal: Option<ColorToken>,
}

/// Log severity tokens `[log]`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThemeLog {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fatal: Option<ColorToken>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ColorToken>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warn: Option<ColorToken>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub info: Option<ColorToken>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub debug: Option<ColorToken>,
}

/// Background surface wash tokens `[surface]`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThemeSurface {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_bg_color"
    )]
    pub header: Option<ColorToken>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_bg_color"
    )]
    pub selected: Option<ColorToken>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_bg_color"
    )]
    pub subtree: Option<ColorToken>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_bg_color"
    )]
    pub error: Option<ColorToken>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_bg_color"
    )]
    pub stripe: Option<ColorToken>,
}

/// Status pill tokens `[pill]`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThemePills {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live: Option<PillToken>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused: Option<PillToken>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warn: Option<PillToken>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<PillToken>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<PillToken>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<PillToken>,
}

/// Canonical declarative theme specification.
///
/// Every token is optional so partial themes and `[theme.*]` config overrides
/// deserialize cleanly. Two distinct theme files always replace atomically;
/// use [`ThemeSpec::apply_overrides`] only for layering `[theme.*]` config
/// overrides on top of a selected base theme.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThemeSpec {
    #[serde(default)]
    pub meta: ThemeMeta,
    #[serde(default)]
    pub fg: ThemeFg,
    #[serde(default)]
    pub json: ThemeJson,
    #[serde(default)]
    pub log: ThemeLog,
    #[serde(default)]
    pub surface: ThemeSurface,
    #[serde(default)]
    pub pill: ThemePills,
}

impl ThemeSpec {
    /// Layer `overrides` (e.g. from user/project `[theme.*]` config tables)
    /// on top of `self`. Any `Some` token in `overrides` replaces the
    /// corresponding token in `self`; `None` preserves `self`.
    pub fn apply_overrides(&self, overrides: &ThemeSpec) -> ThemeSpec {
        ThemeSpec {
            meta: ThemeMeta {
                name: overrides
                    .meta
                    .name
                    .clone()
                    .or_else(|| self.meta.name.clone()),
                author: overrides
                    .meta
                    .author
                    .clone()
                    .or_else(|| self.meta.author.clone()),
                appearance: overrides.meta.appearance.or(self.meta.appearance),
                description: overrides
                    .meta
                    .description
                    .clone()
                    .or_else(|| self.meta.description.clone()),
            },
            fg: ThemeFg {
                text: overrides.fg.text.or(self.fg.text),
                muted: overrides.fg.muted.or(self.fg.muted),
                accent: overrides.fg.accent.or(self.fg.accent),
                product: overrides.fg.product.or(self.fg.product),
                facet: overrides.fg.facet.or(self.fg.facet),
                template: overrides.fg.template.or(self.fg.template),
                active: overrides.fg.active.or(self.fg.active),
                warn: overrides.fg.warn.or(self.fg.warn),
                error: overrides.fg.error.or(self.fg.error),
                tainted: overrides.fg.tainted.or(self.fg.tainted),
            },
            json: ThemeJson {
                key: overrides.json.key.or(self.json.key),
                string: overrides.json.string.or(self.json.string),
                number: overrides.json.number.or(self.json.number),
                literal: overrides.json.literal.or(self.json.literal),
            },
            log: ThemeLog {
                fatal: overrides.log.fatal.or(self.log.fatal),
                error: overrides.log.error.or(self.log.error),
                warn: overrides.log.warn.or(self.log.warn),
                info: overrides.log.info.or(self.log.info),
                debug: overrides.log.debug.or(self.log.debug),
            },
            surface: ThemeSurface {
                header: overrides.surface.header.or(self.surface.header),
                selected: overrides.surface.selected.or(self.surface.selected),
                subtree: overrides.surface.subtree.or(self.surface.subtree),
                error: overrides.surface.error.or(self.surface.error),
                stripe: overrides.surface.stripe.or(self.surface.stripe),
            },
            pill: ThemePills {
                live: PillToken::apply_override(self.pill.live, overrides.pill.live),
                paused: PillToken::apply_override(self.pill.paused, overrides.pill.paused),
                warn: PillToken::apply_override(self.pill.warn, overrides.pill.warn),
                error: PillToken::apply_override(self.pill.error, overrides.pill.error),
                scope: PillToken::apply_override(self.pill.scope, overrides.pill.scope),
                filter: PillToken::apply_override(self.pill.filter, overrides.pill.filter),
            },
        }
    }
}

/// Determine whether an RGB colour is light using Rec. 709 relative luminance.
pub fn is_light_rgb(r: u8, g: u8, b: u8) -> bool {
    let luma = 0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b);
    luma >= 128.0
}

/// Blend `tint` over `base` by `alpha` in `[0.0, 1.0]`.
pub fn blend_rgb(base: (u8, u8, u8), tint: (u8, u8, u8), alpha: f32) -> (u8, u8, u8) {
    let a = alpha.clamp(0.0, 1.0);
    let mix = |b: u8, t: u8| -> u8 {
        (f32::from(b) * (1.0 - a) + f32::from(t) * a)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    (
        mix(base.0, tint.0),
        mix(base.1, tint.1),
        mix(base.2, tint.2),
    )
}

/// A resolved, depth-degraded terminal colour.
///
/// Invariants:
/// - `Ansi(8)` (`bright_black` / `DarkGray`) is never constructed by [`ResolvedTheme`].
/// - `Dim` is never placed in a background slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedColor {
    /// No explicit colour (terminal default).
    Reset,
    /// SGR dim intensity (`\x1b[2m` / `Modifier::DIM`).
    Dim,
    /// ANSI-16 colour index (`0..=7` or `9..=15`; never `8`).
    Ansi(u8),
    /// xterm-256 palette index (`0..=255`).
    Index(u8),
    /// 24-bit RGB colour.
    Rgb(u8, u8, u8),
}

impl ResolvedColor {
    /// Returns `true` if this value carries an actual colour (`Ansi`, `Index`,
    /// or `Rgb`), as opposed to `Reset` or `Dim`.
    pub fn is_color(self) -> bool {
        matches!(self, Self::Ansi(_) | Self::Index(_) | Self::Rgb(_, _, _))
    }

    /// Approximate RGB value of this colour, if concrete.
    pub fn to_rgb(self) -> Option<(u8, u8, u8)> {
        match self {
            Self::Reset | Self::Dim => None,
            Self::Ansi(n) => Some(term::palette_rgb(n)),
            Self::Index(n) => Some(term::palette_rgb(n)),
            Self::Rgb(r, g, b) => Some((r, g, b)),
        }
    }

    /// SGR parameter string for foreground use (without `\x1b[` / `m`).
    pub fn sgr_fg(self) -> Option<String> {
        match self {
            Self::Reset => None,
            Self::Dim => Some("2".to_string()),
            Self::Ansi(n) => Some(Colour::Ansi(n).params(Ground::Fore, Depth::Basic)),
            Self::Index(n) => Some(Colour::Index(n).params(Ground::Fore, Depth::Palette)),
            Self::Rgb(r, g, b) => Some(Colour::Rgb(r, g, b).params(Ground::Fore, Depth::TrueColor)),
        }
    }

    /// SGR parameter string for background use (without `\x1b[` / `m`).
    pub fn sgr_bg(self) -> Option<String> {
        match self {
            Self::Reset | Self::Dim => None,
            Self::Ansi(n) => Some(Colour::Ansi(n).params(Ground::Back, Depth::Basic)),
            Self::Index(n) => Some(Colour::Index(n).params(Ground::Back, Depth::Palette)),
            Self::Rgb(r, g, b) => Some(Colour::Rgb(r, g, b).params(Ground::Back, Depth::TrueColor)),
        }
    }

    /// Full ANSI escape sequence to set this colour as background (e.g. `"\x1b[48;5;234m"`).
    pub fn bg_escape(self) -> Option<String> {
        self.sgr_bg().map(|p| format!("\x1b[{p}m"))
    }

    /// Wrap `text` with this colour as foreground, closed with `\x1b[0m`.
    /// Returns `text` unchanged for [`ResolvedColor::Reset`].
    pub fn wrap_fg(self, text: &str) -> String {
        match self.sgr_fg() {
            Some(params) => term::sgr(&params, text),
            None => text.to_string(),
        }
    }

    /// Wrap `text` with bold + this colour as foreground, closed with `\x1b[0m`.
    pub fn wrap_fg_bold(self, text: &str) -> String {
        match self.sgr_fg() {
            Some(params) => term::sgr(&format!("1;{params}"), text),
            None => term::sgr("1", text),
        }
    }
}

/// Resolved style for a compact status pill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedPill {
    pub fg: ResolvedColor,
    pub bg: Option<ResolvedColor>,
    pub bold: bool,
    pub reversed: bool,
    pub underlined: bool,
}

impl ResolvedPill {
    /// Wrap `text` with this pill's ANSI SGR attributes, closed with `\x1b[0m`.
    pub fn wrap(self, text: &str) -> String {
        let mut parts: Vec<String> = Vec::with_capacity(5);
        if self.bold {
            parts.push("1".to_string());
        }
        if self.underlined {
            parts.push("4".to_string());
        }
        if self.reversed {
            parts.push("7".to_string());
        }
        if let Some(fg) = self.fg.sgr_fg() {
            parts.push(fg);
        }
        if let Some(bg) = self.bg.and_then(ResolvedColor::sgr_bg) {
            parts.push(bg);
        }
        if parts.is_empty() {
            text.to_string()
        } else {
            term::sgr(&parts.join(";"), text)
        }
    }
}

/// Resolved foreground semantic colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedFg {
    pub text: ResolvedColor,
    pub muted: ResolvedColor,
    pub accent: ResolvedColor,
    pub product: ResolvedColor,
    pub facet: ResolvedColor,
    pub template: ResolvedColor,
    pub active: ResolvedColor,
    pub warn: ResolvedColor,
    pub error: ResolvedColor,
    pub tainted: ResolvedColor,
}

/// Resolved JSON syntax colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedJson {
    pub key: ResolvedColor,
    pub string: ResolvedColor,
    pub number: ResolvedColor,
    pub literal: ResolvedColor,
}

/// Resolved log severity colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedLog {
    pub fatal: ResolvedColor,
    pub error: ResolvedColor,
    pub warn: ResolvedColor,
    pub info: ResolvedColor,
    pub debug: ResolvedColor,
}

/// Resolved subtle background washes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedSurface {
    pub header: Option<ResolvedColor>,
    pub selected: Option<ResolvedColor>,
    pub subtree: Option<ResolvedColor>,
    pub error: Option<ResolvedColor>,
    pub stripe: Option<ResolvedColor>,
}

/// Resolved compact status pills.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedPills {
    pub live: ResolvedPill,
    pub paused: ResolvedPill,
    pub warn: ResolvedPill,
    pub error: ResolvedPill,
    pub scope: ResolvedPill,
    pub filter: ResolvedPill,
}

/// Fully resolved theme ready for rendering in `comb` CLI or `comb-ui`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTheme {
    pub fg: ResolvedFg,
    pub json: ResolvedJson,
    pub log: ResolvedLog,
    pub surface: ResolvedSurface,
    pub pill: ResolvedPills,
    pub appearance: Appearance,
    pub depth: Depth,
    pub mono: bool,
}

impl ResolvedTheme {
    /// Resolve a concrete theme for the given terminal capabilities.
    ///
    /// - `spec`: `None` selects `"auto"` (ANSI-16 foregrounds + WCAG-AAA 256 log
    ///   levels + OSC-11-blended or dark/light surfaces & pills). `Some(s)`
    ///   applies `s`'s tokens, derives omitted tokens from `s`'s palette, and
    ///   downsamples to `depth`.
    /// - `depth`: terminal colour depth (`TrueColor`, `Palette`, `Basic`).
    /// - `mono`: when `true`, strips all colours (`NO_COLOR` / `--color never` /
    ///   `--theme mono`).
    /// - `light_bg`: fallback background polarity when `osc_rgb` is `None`.
    /// - `osc_rgb`: terminal background RGB detected via OSC 11, if available.
    pub fn resolve(
        spec: Option<&ThemeSpec>,
        depth: Depth,
        mono: bool,
        light_bg: bool,
        osc_rgb: Option<(u8, u8, u8)>,
    ) -> Self {
        let inferred_light = osc_rgb
            .map(|(r, g, b)| is_light_rgb(r, g, b))
            .unwrap_or(light_bg);

        if mono {
            let appearance = spec
                .and_then(|s| s.meta.appearance)
                .unwrap_or(if inferred_light {
                    Appearance::Light
                } else {
                    Appearance::Dark
                });
            return Self::mono_theme(depth, appearance);
        }

        let Some(s) = spec else {
            return Self::auto_theme(depth, inferred_light, osc_rgb);
        };

        let appearance = s.meta.appearance.unwrap_or(if inferred_light {
            Appearance::Light
        } else {
            Appearance::Dark
        });
        let light = appearance == Appearance::Light;
        let auto = Self::auto_theme(depth, light, osc_rgb);

        // Foreground tokens with intra-spec derivations.
        let text =
            s.fg.text
                .map(|t| downsample_fg(t, depth))
                .unwrap_or(auto.fg.text);
        let muted =
            s.fg.muted
                .map(|t| downsample_fg(t, depth))
                .unwrap_or(auto.fg.muted);
        let accent =
            s.fg.accent
                .map(|t| downsample_fg(t, depth))
                .unwrap_or(auto.fg.accent);
        let product =
            s.fg.product
                .or(s.fg.accent)
                .map(|t| downsample_fg(t, depth))
                .unwrap_or(auto.fg.product);
        let facet =
            s.fg.facet
                .or(s.fg.accent)
                .map(|t| downsample_fg(t, depth))
                .unwrap_or(auto.fg.facet);
        let template =
            s.fg.template
                .map(|t| downsample_fg(t, depth))
                .unwrap_or(auto.fg.template);
        let active =
            s.fg.active
                .map(|t| downsample_fg(t, depth))
                .unwrap_or(auto.fg.active);
        let warn =
            s.fg.warn
                .map(|t| downsample_fg(t, depth))
                .unwrap_or(auto.fg.warn);
        let error =
            s.fg.error
                .map(|t| downsample_fg(t, depth))
                .unwrap_or(auto.fg.error);
        let tainted =
            s.fg.tainted
                .or(s.fg.warn)
                .map(|t| downsample_fg(t, depth))
                .unwrap_or(auto.fg.tainted);

        let fg = ResolvedFg {
            text,
            muted,
            accent,
            product,
            facet,
            template,
            active,
            warn,
            error,
            tainted,
        };

        // JSON tokens derived from fg when omitted.
        let json = ResolvedJson {
            key: s
                .json
                .key
                .or(s.fg.muted)
                .map(|t| downsample_fg(t, depth))
                .unwrap_or(auto.json.key),
            string: s
                .json
                .string
                .or(s.fg.active)
                .map(|t| downsample_fg(t, depth))
                .unwrap_or(auto.json.string),
            number: s
                .json
                .number
                .or(s.fg.template)
                .or(s.fg.accent)
                .map(|t| downsample_fg(t, depth))
                .unwrap_or(auto.json.number),
            literal: s
                .json
                .literal
                .or(s.fg.error)
                .map(|t| downsample_fg(t, depth))
                .unwrap_or(auto.json.literal),
        };

        // Log tokens derived from fg when omitted.
        let log = ResolvedLog {
            fatal: s
                .log
                .fatal
                .or(s.log.error)
                .or(s.fg.error)
                .map(|t| downsample_fg(t, depth))
                .unwrap_or(auto.log.fatal),
            error: s
                .log
                .error
                .or(s.fg.error)
                .map(|t| downsample_fg(t, depth))
                .unwrap_or(auto.log.error),
            warn: s
                .log
                .warn
                .or(s.fg.warn)
                .map(|t| downsample_fg(t, depth))
                .unwrap_or(auto.log.warn),
            info: s
                .log
                .info
                .or(s.fg.accent)
                .map(|t| downsample_fg(t, depth))
                .unwrap_or(auto.log.info),
            debug: s
                .log
                .debug
                .or(s.fg.muted)
                .map(|t| downsample_fg(t, depth))
                .unwrap_or(auto.log.debug),
        };

        // Base background RGB for deriving omitted surfaces and pill backgrounds.
        let base_rgb = s
            .surface
            .header
            .or(s.surface.stripe)
            .or(s.surface.subtree)
            .and_then(token_to_rgb)
            .or(osc_rgb)
            .unwrap_or(if light { (246, 247, 249) } else { (22, 25, 34) });

        // Surfaces: suppressed in Basic (16-colour), otherwise explicit or blended.
        let surface = if depth == Depth::Basic {
            ResolvedSurface {
                header: None,
                selected: None,
                subtree: None,
                error: None,
                stripe: None,
            }
        } else {
            let resolve_surf = |explicit: Option<ColorToken>, fallback_rgb: (u8, u8, u8)| {
                if let Some(tok) = explicit {
                    downsample_bg(tok, depth)
                } else {
                    downsample_rgb_bg(fallback_rgb, depth)
                }
            };
            let accent_rgb = accent.to_rgb().unwrap_or((90, 150, 235));
            let err_rgb = error.to_rgb().unwrap_or((220, 60, 60));
            let lift_tint = if light { (40, 60, 90) } else { (140, 160, 200) };

            ResolvedSurface {
                header: resolve_surf(
                    s.surface.header,
                    blend_rgb(base_rgb, lift_tint, if light { 0.08 } else { 0.12 }),
                ),
                selected: resolve_surf(
                    s.surface.selected,
                    blend_rgb(base_rgb, accent_rgb, if light { 0.22 } else { 0.26 }),
                ),
                subtree: resolve_surf(
                    s.surface.subtree,
                    blend_rgb(base_rgb, lift_tint, if light { 0.04 } else { 0.06 }),
                ),
                error: resolve_surf(
                    s.surface.error,
                    blend_rgb(base_rgb, err_rgb, if light { 0.12 } else { 0.16 }),
                ),
                stripe: resolve_surf(
                    s.surface.stripe,
                    blend_rgb(base_rgb, lift_tint, if light { 0.04 } else { 0.05 }),
                ),
            }
        };

        // Pills: explicit PillToken or derived from fg + base_rgb.
        let pill = ResolvedPills {
            live: resolve_pill(s.pill.live, fg.active, base_rgb, light, depth, true, false),
            paused: resolve_pill(
                s.pill.paused,
                fg.template,
                base_rgb,
                light,
                depth,
                true,
                false,
            ),
            warn: resolve_pill(s.pill.warn, fg.warn, base_rgb, light, depth, true, false),
            error: resolve_pill(s.pill.error, fg.error, base_rgb, light, depth, true, false),
            scope: resolve_pill(s.pill.scope, fg.accent, base_rgb, light, depth, true, false),
            filter: resolve_pill(s.pill.filter, fg.text, base_rgb, light, depth, false, true),
        };

        ResolvedTheme {
            fg,
            json,
            log,
            surface,
            pill,
            appearance,
            depth,
            mono: false,
        }
    }

    /// Alias for [`ResolvedTheme::resolve`].
    pub fn from_spec(
        spec: Option<&ThemeSpec>,
        depth: Depth,
        mono: bool,
        light_bg: bool,
        osc_rgb: Option<(u8, u8, u8)>,
    ) -> Self {
        Self::resolve(spec, depth, mono, light_bg, osc_rgb)
    }

    /// Returns `true` when this theme emits colours (i.e. `!self.mono`).
    pub fn has_color(&self) -> bool {
        !self.mono
    }

    /// Wrap `text` in `color` as foreground, returning `text` unchanged when
    /// `self.mono` is `true`.
    pub fn wrap_fg(&self, color: ResolvedColor, text: &str) -> String {
        if self.mono {
            return text.to_string();
        }
        color.wrap_fg(text)
    }

    /// Wrap `text` in bold + `color` as foreground, returning `text` unchanged
    /// when `self.mono` is `true`.
    pub fn wrap_fg_bold(&self, color: ResolvedColor, text: &str) -> String {
        if self.mono {
            return text.to_string();
        }
        color.wrap_fg_bold(text)
    }

    fn mono_theme(depth: Depth, appearance: Appearance) -> Self {
        Self {
            fg: ResolvedFg {
                text: ResolvedColor::Reset,
                muted: ResolvedColor::Dim,
                accent: ResolvedColor::Reset,
                product: ResolvedColor::Reset,
                facet: ResolvedColor::Reset,
                template: ResolvedColor::Reset,
                active: ResolvedColor::Reset,
                warn: ResolvedColor::Reset,
                error: ResolvedColor::Reset,
                tainted: ResolvedColor::Reset,
            },
            json: ResolvedJson {
                key: ResolvedColor::Dim,
                string: ResolvedColor::Reset,
                number: ResolvedColor::Reset,
                literal: ResolvedColor::Reset,
            },
            log: ResolvedLog {
                fatal: ResolvedColor::Reset,
                error: ResolvedColor::Reset,
                warn: ResolvedColor::Reset,
                info: ResolvedColor::Reset,
                debug: ResolvedColor::Dim,
            },
            surface: ResolvedSurface {
                header: None,
                selected: None,
                subtree: None,
                error: None,
                stripe: None,
            },
            pill: ResolvedPills {
                live: ResolvedPill {
                    fg: ResolvedColor::Reset,
                    bg: None,
                    bold: true,
                    reversed: false,
                    underlined: false,
                },
                paused: ResolvedPill {
                    fg: ResolvedColor::Reset,
                    bg: None,
                    bold: true,
                    reversed: false,
                    underlined: false,
                },
                warn: ResolvedPill {
                    fg: ResolvedColor::Reset,
                    bg: None,
                    bold: true,
                    reversed: false,
                    underlined: false,
                },
                error: ResolvedPill {
                    fg: ResolvedColor::Reset,
                    bg: None,
                    bold: true,
                    reversed: true,
                    underlined: false,
                },
                scope: ResolvedPill {
                    fg: ResolvedColor::Reset,
                    bg: None,
                    bold: true,
                    reversed: false,
                    underlined: false,
                },
                filter: ResolvedPill {
                    fg: ResolvedColor::Reset,
                    bg: None,
                    bold: false,
                    reversed: false,
                    underlined: true,
                },
            },
            appearance,
            depth,
            mono: true,
        }
    }

    fn auto_theme(depth: Depth, light: bool, osc_rgb: Option<(u8, u8, u8)>) -> Self {
        let appearance = if depth == Depth::Basic {
            Appearance::Ansi
        } else if light {
            Appearance::Light
        } else {
            Appearance::Dark
        };

        let fg = ResolvedFg {
            text: ResolvedColor::Reset,
            muted: ResolvedColor::Dim,
            accent: ResolvedColor::Ansi(6),   // cyan
            product: ResolvedColor::Ansi(6),  // cyan
            facet: ResolvedColor::Ansi(6),    // cyan
            template: ResolvedColor::Ansi(5), // magenta
            active: if light {
                ResolvedColor::Ansi(2) // green
            } else {
                ResolvedColor::Ansi(10) // bright_green
            },
            warn: ResolvedColor::Ansi(3),  // yellow
            error: ResolvedColor::Ansi(1), // red
            tainted: if light {
                ResolvedColor::Ansi(3) // yellow
            } else {
                ResolvedColor::Ansi(11) // bright_yellow
            },
        };

        let json = ResolvedJson {
            key: ResolvedColor::Dim,
            string: ResolvedColor::Ansi(2),  // green
            number: ResolvedColor::Ansi(6),  // cyan
            literal: ResolvedColor::Ansi(5), // magenta
        };

        // WCAG-AAA 256-colour log levels matching `src/cli/status_format/ansi.rs`,
        // degraded to ANSI-16 (without DarkGray) in Depth::Basic.
        let log = if depth == Depth::Basic {
            ResolvedLog {
                fatal: if light {
                    ResolvedColor::Ansi(1)
                } else {
                    ResolvedColor::Ansi(9)
                },
                error: if light {
                    ResolvedColor::Ansi(1)
                } else {
                    ResolvedColor::Ansi(9)
                },
                warn: ResolvedColor::Ansi(3),
                info: ResolvedColor::Ansi(6),
                debug: ResolvedColor::Dim,
            }
        } else if light {
            ResolvedLog {
                fatal: ResolvedColor::Index(124),
                error: ResolvedColor::Index(124),
                warn: ResolvedColor::Index(90),
                info: ResolvedColor::Index(18),
                debug: ResolvedColor::Index(240),
            }
        } else {
            ResolvedLog {
                fatal: ResolvedColor::Index(210),
                error: ResolvedColor::Index(210),
                warn: ResolvedColor::Index(228),
                info: ResolvedColor::Index(117),
                debug: ResolvedColor::Index(248),
            }
        };

        let (surface, pill) = match depth {
            Depth::TrueColor => {
                if light {
                    let base = osc_rgb.unwrap_or((246, 247, 249));
                    let rgb = |tint, a| {
                        let (r, g, b) = blend_rgb(base, tint, a);
                        ResolvedColor::Rgb(r, g, b)
                    };
                    (
                        ResolvedSurface {
                            header: Some(rgb((30, 50, 80), 0.08)),
                            selected: Some(rgb((40, 110, 210), 0.22)),
                            subtree: Some(rgb((40, 60, 90), 0.04)),
                            error: Some(rgb((210, 45, 45), 0.12)),
                            stripe: Some(rgb((40, 60, 90), 0.04)),
                        },
                        ResolvedPills {
                            live: ResolvedPill {
                                fg: ResolvedColor::Ansi(2),
                                bg: Some(rgb((34, 150, 80), 0.16)),
                                bold: true,
                                reversed: false,
                                underlined: false,
                            },
                            paused: ResolvedPill {
                                fg: ResolvedColor::Ansi(3),
                                bg: Some(rgb((190, 135, 10), 0.18)),
                                bold: true,
                                reversed: false,
                                underlined: false,
                            },
                            warn: ResolvedPill {
                                fg: ResolvedColor::Ansi(3),
                                bg: Some(rgb((190, 135, 10), 0.18)),
                                bold: true,
                                reversed: false,
                                underlined: false,
                            },
                            error: ResolvedPill {
                                fg: ResolvedColor::Ansi(1),
                                bg: Some(rgb((205, 45, 45), 0.18)),
                                bold: true,
                                reversed: false,
                                underlined: false,
                            },
                            scope: ResolvedPill {
                                fg: ResolvedColor::Ansi(6),
                                bg: Some(rgb((25, 125, 180), 0.14)),
                                bold: true,
                                reversed: false,
                                underlined: false,
                            },
                            filter: ResolvedPill {
                                fg: ResolvedColor::Reset,
                                bg: Some(rgb((60, 80, 110), 0.12)),
                                bold: false,
                                reversed: false,
                                underlined: false,
                            },
                        },
                    )
                } else {
                    let base = osc_rgb.unwrap_or((22, 25, 34));
                    let rgb = |tint, a| {
                        let (r, g, b) = blend_rgb(base, tint, a);
                        ResolvedColor::Rgb(r, g, b)
                    };
                    (
                        ResolvedSurface {
                            header: Some(rgb((140, 160, 200), 0.12)),
                            selected: Some(rgb((90, 150, 235), 0.28)),
                            subtree: Some(rgb((140, 160, 200), 0.06)),
                            error: Some(rgb((220, 60, 60), 0.14)),
                            stripe: Some(rgb((140, 160, 200), 0.05)),
                        },
                        ResolvedPills {
                            live: ResolvedPill {
                                fg: ResolvedColor::Ansi(2),
                                bg: Some(rgb((46, 204, 113), 0.20)),
                                bold: true,
                                reversed: false,
                                underlined: false,
                            },
                            paused: ResolvedPill {
                                fg: ResolvedColor::Ansi(3),
                                bg: Some(rgb((241, 196, 15), 0.20)),
                                bold: true,
                                reversed: false,
                                underlined: false,
                            },
                            warn: ResolvedPill {
                                fg: ResolvedColor::Ansi(3),
                                bg: Some(rgb((241, 196, 15), 0.20)),
                                bold: true,
                                reversed: false,
                                underlined: false,
                            },
                            error: ResolvedPill {
                                fg: ResolvedColor::Ansi(9),
                                bg: Some(rgb((231, 76, 60), 0.24)),
                                bold: true,
                                reversed: false,
                                underlined: false,
                            },
                            scope: ResolvedPill {
                                fg: ResolvedColor::Ansi(6),
                                bg: Some(rgb((52, 172, 224), 0.18)),
                                bold: true,
                                reversed: false,
                                underlined: false,
                            },
                            filter: ResolvedPill {
                                fg: ResolvedColor::Reset,
                                bg: Some(rgb((160, 175, 205), 0.16)),
                                bold: false,
                                reversed: false,
                                underlined: false,
                            },
                        },
                    )
                }
            }
            Depth::Palette => {
                if light {
                    (
                        ResolvedSurface {
                            header: Some(ResolvedColor::Index(254)),
                            selected: Some(ResolvedColor::Index(153)),
                            subtree: Some(ResolvedColor::Index(255)),
                            error: Some(ResolvedColor::Index(224)),
                            stripe: Some(ResolvedColor::Index(254)),
                        },
                        ResolvedPills {
                            live: ResolvedPill {
                                fg: ResolvedColor::Ansi(2),
                                bg: Some(ResolvedColor::Index(194)),
                                bold: true,
                                reversed: false,
                                underlined: false,
                            },
                            paused: ResolvedPill {
                                fg: ResolvedColor::Ansi(3),
                                bg: Some(ResolvedColor::Index(229)),
                                bold: true,
                                reversed: false,
                                underlined: false,
                            },
                            warn: ResolvedPill {
                                fg: ResolvedColor::Ansi(3),
                                bg: Some(ResolvedColor::Index(229)),
                                bold: true,
                                reversed: false,
                                underlined: false,
                            },
                            error: ResolvedPill {
                                fg: ResolvedColor::Ansi(1),
                                bg: Some(ResolvedColor::Index(224)),
                                bold: true,
                                reversed: false,
                                underlined: false,
                            },
                            scope: ResolvedPill {
                                fg: ResolvedColor::Ansi(6),
                                bg: Some(ResolvedColor::Index(195)),
                                bold: true,
                                reversed: false,
                                underlined: false,
                            },
                            filter: ResolvedPill {
                                fg: ResolvedColor::Reset,
                                bg: Some(ResolvedColor::Index(253)),
                                bold: false,
                                reversed: false,
                                underlined: false,
                            },
                        },
                    )
                } else {
                    (
                        ResolvedSurface {
                            header: Some(ResolvedColor::Index(236)),
                            selected: Some(ResolvedColor::Index(24)),
                            subtree: Some(ResolvedColor::Index(234)),
                            error: Some(ResolvedColor::Index(52)),
                            stripe: Some(ResolvedColor::Index(234)),
                        },
                        ResolvedPills {
                            live: ResolvedPill {
                                fg: ResolvedColor::Ansi(2),
                                bg: Some(ResolvedColor::Index(22)),
                                bold: true,
                                reversed: false,
                                underlined: false,
                            },
                            paused: ResolvedPill {
                                fg: ResolvedColor::Ansi(3),
                                bg: Some(ResolvedColor::Index(58)),
                                bold: true,
                                reversed: false,
                                underlined: false,
                            },
                            warn: ResolvedPill {
                                fg: ResolvedColor::Ansi(3),
                                bg: Some(ResolvedColor::Index(58)),
                                bold: true,
                                reversed: false,
                                underlined: false,
                            },
                            error: ResolvedPill {
                                fg: ResolvedColor::Ansi(9),
                                bg: Some(ResolvedColor::Index(52)),
                                bold: true,
                                reversed: false,
                                underlined: false,
                            },
                            scope: ResolvedPill {
                                fg: ResolvedColor::Ansi(6),
                                bg: Some(ResolvedColor::Index(23)),
                                bold: true,
                                reversed: false,
                                underlined: false,
                            },
                            filter: ResolvedPill {
                                fg: ResolvedColor::Reset,
                                bg: Some(ResolvedColor::Index(237)),
                                bold: false,
                                reversed: false,
                                underlined: false,
                            },
                        },
                    )
                }
            }
            Depth::Basic => (
                ResolvedSurface {
                    header: None,
                    selected: None,
                    subtree: None,
                    error: None,
                    stripe: None,
                },
                ResolvedPills {
                    live: ResolvedPill {
                        fg: ResolvedColor::Ansi(2),
                        bg: None,
                        bold: true,
                        reversed: true,
                        underlined: false,
                    },
                    paused: ResolvedPill {
                        fg: ResolvedColor::Ansi(3),
                        bg: None,
                        bold: true,
                        reversed: true,
                        underlined: false,
                    },
                    warn: ResolvedPill {
                        fg: ResolvedColor::Ansi(3),
                        bg: None,
                        bold: true,
                        reversed: true,
                        underlined: false,
                    },
                    error: ResolvedPill {
                        fg: ResolvedColor::Ansi(1),
                        bg: None,
                        bold: true,
                        reversed: true,
                        underlined: false,
                    },
                    scope: ResolvedPill {
                        fg: ResolvedColor::Ansi(6),
                        bg: None,
                        bold: true,
                        reversed: false,
                        underlined: false,
                    },
                    filter: ResolvedPill {
                        fg: ResolvedColor::Reset,
                        bg: None,
                        bold: false,
                        reversed: false,
                        underlined: true,
                    },
                },
            ),
        };

        ResolvedTheme {
            fg,
            json,
            log,
            surface,
            pill,
            appearance,
            depth,
            mono: false,
        }
    }
}

fn token_to_rgb(token: ColorToken) -> Option<(u8, u8, u8)> {
    match token {
        ColorToken::Reset | ColorToken::Dim => None,
        ColorToken::Color(Colour::Rgb(r, g, b)) => Some((r, g, b)),
        ColorToken::Color(Colour::Index(n)) => Some(term::palette_rgb(n)),
        ColorToken::Color(Colour::Ansi(n)) => Some(term::palette_rgb(n)),
    }
}

/// Downsample a foreground [`ColorToken`] to `depth`, guaranteeing `Ansi(8)`
/// (`DarkGray`) is never emitted.
fn downsample_fg(token: ColorToken, depth: Depth) -> ResolvedColor {
    match token {
        ColorToken::Reset => ResolvedColor::Reset,
        ColorToken::Dim => ResolvedColor::Dim,
        ColorToken::Color(Colour::Ansi(8) | Colour::Index(8)) => ResolvedColor::Dim,
        ColorToken::Color(Colour::Ansi(n)) => ResolvedColor::Ansi(n),
        ColorToken::Color(Colour::Index(n)) => match depth {
            Depth::TrueColor | Depth::Palette => ResolvedColor::Index(n),
            Depth::Basic => nearest_ansi_fg(term::palette_rgb(n)),
        },
        ColorToken::Color(Colour::Rgb(r, g, b)) => match depth {
            Depth::TrueColor => ResolvedColor::Rgb(r, g, b),
            Depth::Palette => ResolvedColor::Index(term::nearest(r, g, b, 16..256)),
            Depth::Basic => nearest_ansi_fg((r, g, b)),
        },
    }
}

fn nearest_ansi_fg((r, g, b): (u8, u8, u8)) -> ResolvedColor {
    let idx = term::nearest(r, g, b, 0..16);
    if idx == 8 {
        ResolvedColor::Dim
    } else {
        ResolvedColor::Ansi(idx)
    }
}

/// Downsample a background [`ColorToken`] to `depth`.
///
/// `Reset`, `Dim`, `Ansi(8)`, and all backgrounds at `Depth::Basic` return `None`.
fn downsample_bg(token: ColorToken, depth: Depth) -> Option<ResolvedColor> {
    if depth == Depth::Basic {
        return None;
    }
    match token {
        ColorToken::Reset | ColorToken::Dim => None,
        ColorToken::Color(Colour::Ansi(8) | Colour::Index(8)) => None,
        ColorToken::Color(Colour::Ansi(n)) => Some(ResolvedColor::Ansi(n)),
        ColorToken::Color(Colour::Index(n)) => Some(ResolvedColor::Index(n)),
        ColorToken::Color(Colour::Rgb(r, g, b)) => downsample_rgb_bg((r, g, b), depth),
    }
}

fn downsample_rgb_bg((r, g, b): (u8, u8, u8), depth: Depth) -> Option<ResolvedColor> {
    match depth {
        Depth::TrueColor => Some(ResolvedColor::Rgb(r, g, b)),
        Depth::Palette => Some(ResolvedColor::Index(term::nearest(r, g, b, 16..256))),
        Depth::Basic => None,
    }
}

fn resolve_pill(
    explicit: Option<PillToken>,
    derived_fg: ResolvedColor,
    base_rgb: (u8, u8, u8),
    light: bool,
    depth: Depth,
    default_bold: bool,
    is_filter: bool,
) -> ResolvedPill {
    let fg = explicit
        .and_then(|p| p.fg)
        .map(|t| downsample_fg(t, depth))
        .unwrap_or(derived_fg);
    let bold = explicit.map(|p| p.bold).unwrap_or(default_bold);

    if depth == Depth::Basic {
        return ResolvedPill {
            fg,
            bg: None,
            bold,
            reversed: !is_filter && default_bold,
            underlined: is_filter,
        };
    }

    let bg = if let Some(bg_tok) = explicit.and_then(|p| p.bg) {
        downsample_bg(bg_tok, depth)
    } else {
        let tint = fg.to_rgb().unwrap_or(if light {
            (60, 80, 110)
        } else {
            (160, 175, 205)
        });
        let alpha = if is_filter {
            if light { 0.12 } else { 0.16 }
        } else if light {
            0.16
        } else {
            0.20
        };
        downsample_rgb_bg(blend_rgb(base_rgb, tint, alpha), depth)
    };

    ResolvedPill {
        fg,
        bg,
        bold,
        reversed: false,
        underlined: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_no_darkgray(theme: &ResolvedTheme) {
        let colors = [
            theme.fg.text,
            theme.fg.muted,
            theme.fg.accent,
            theme.fg.product,
            theme.fg.facet,
            theme.fg.template,
            theme.fg.active,
            theme.fg.warn,
            theme.fg.error,
            theme.fg.tainted,
            theme.json.key,
            theme.json.string,
            theme.json.number,
            theme.json.literal,
            theme.log.fatal,
            theme.log.error,
            theme.log.warn,
            theme.log.info,
            theme.log.debug,
            theme.pill.live.fg,
            theme.pill.paused.fg,
            theme.pill.warn.fg,
            theme.pill.error.fg,
            theme.pill.scope.fg,
            theme.pill.filter.fg,
        ];
        for c in colors {
            assert_ne!(
                c,
                ResolvedColor::Ansi(8),
                "must never emit Ansi(8)/DarkGray"
            );
        }
        let bgs = [
            theme.surface.header,
            theme.surface.selected,
            theme.surface.subtree,
            theme.surface.error,
            theme.surface.stripe,
            theme.pill.live.bg,
            theme.pill.paused.bg,
            theme.pill.warn.bg,
            theme.pill.error.bg,
            theme.pill.scope.bg,
            theme.pill.filter.bg,
        ];
        for bg in bgs.into_iter().flatten() {
            assert_ne!(
                bg,
                ResolvedColor::Ansi(8),
                "bg must never emit Ansi(8)/DarkGray"
            );
            assert_ne!(bg, ResolvedColor::Dim, "bg must never emit Dim");
        }
    }

    fn assert_mono_has_zero_colors(theme: &ResolvedTheme) {
        assert!(theme.mono);
        assert!(!theme.has_color());
        let colors = [
            theme.fg.text,
            theme.fg.muted,
            theme.fg.accent,
            theme.fg.product,
            theme.fg.facet,
            theme.fg.template,
            theme.fg.active,
            theme.fg.warn,
            theme.fg.error,
            theme.fg.tainted,
            theme.json.key,
            theme.json.string,
            theme.json.number,
            theme.json.literal,
            theme.log.fatal,
            theme.log.error,
            theme.log.warn,
            theme.log.info,
            theme.log.debug,
            theme.pill.live.fg,
            theme.pill.paused.fg,
            theme.pill.warn.fg,
            theme.pill.error.fg,
            theme.pill.scope.fg,
            theme.pill.filter.fg,
        ];
        for c in colors {
            assert!(!c.is_color(), "mono theme must not emit color {c:?}");
        }
        assert_eq!(theme.surface.header, None);
        assert_eq!(theme.surface.selected, None);
        assert_eq!(theme.surface.subtree, None);
        assert_eq!(theme.surface.error, None);
        assert_eq!(theme.surface.stripe, None);
        assert_eq!(theme.pill.live.bg, None);
        assert_eq!(theme.pill.paused.bg, None);
        assert_eq!(theme.pill.warn.bg, None);
        assert_eq!(theme.pill.error.bg, None);
        assert_eq!(theme.pill.scope.bg, None);
        assert_eq!(theme.pill.filter.bg, None);
        assert_eq!(theme.wrap_fg(theme.fg.error, "err"), "err");
        assert_eq!(theme.wrap_fg_bold(theme.fg.accent, "hi"), "hi");
    }

    #[test]
    fn reserved_theme_names_match_spec() {
        for name in ["auto", "dark", "light", "ansi", "mono", "AUTO", " Dark "] {
            assert!(is_reserved_theme_name(name), "expected reserved: {name}");
        }
        for name in ["monokai", "catppuccin-mocha", "auto-dark", "dark2"] {
            assert!(
                !is_reserved_theme_name(name),
                "expected non-reserved: {name}"
            );
        }
    }

    #[test]
    fn color_token_parses_all_valid_formats_and_roundtrips() {
        assert_eq!(ColorToken::parse("reset").unwrap(), ColorToken::Reset);
        assert_eq!(ColorToken::parse("dim").unwrap(), ColorToken::Dim);
        assert_eq!(
            ColorToken::parse("#f8f8f2").unwrap(),
            ColorToken::Color(Colour::Rgb(0xf8, 0xf8, 0xf2))
        );
        assert_eq!(
            ColorToken::parse("#AABBCC").unwrap(),
            ColorToken::Color(Colour::Rgb(0xaa, 0xbb, 0xcc))
        );
        assert_eq!(
            ColorToken::parse("cyan").unwrap(),
            ColorToken::Color(Colour::Ansi(6))
        );
        assert_eq!(
            ColorToken::parse("bright_green").unwrap(),
            ColorToken::Color(Colour::Ansi(10))
        );
        assert_eq!(
            ColorToken::parse("0").unwrap(),
            ColorToken::Color(Colour::Index(0))
        );
        assert_eq!(
            ColorToken::parse("210").unwrap(),
            ColorToken::Color(Colour::Index(210))
        );
        assert_eq!(
            ColorToken::parse("255").unwrap(),
            ColorToken::Color(Colour::Index(255))
        );

        // Display roundtrip
        for raw in ["reset", "dim", "#f8f8f2", "cyan", "bright_green", "210"] {
            let tok = ColorToken::parse(raw).unwrap();
            assert_eq!(tok.to_string(), raw);
        }
    }

    #[test]
    fn color_token_rejects_invalid_inputs() {
        for bad in [
            "",
            "   ",
            "#fff",
            "#1234567",
            "#gggggg",
            "f8f8f2",
            "256",
            "-1",
            "+10",
            "purple",
            "bright_purple",
            "Reset",
            "DIM",
            "rgb(1,2,3)",
        ] {
            assert!(
                ColorToken::parse(bad).is_err(),
                "expected error for {bad:?}"
            );
        }
    }

    #[test]
    fn color_token_sgr_helpers_and_dim_bg_rejection() {
        assert_eq!(ColorToken::Reset.sgr_fg(Depth::TrueColor), None);
        assert_eq!(ColorToken::Reset.sgr_bg(Depth::TrueColor), None);
        assert_eq!(ColorToken::Dim.sgr_fg(Depth::TrueColor), Some("2".into()));
        assert_eq!(ColorToken::Dim.sgr_bg(Depth::TrueColor), None);
        assert_eq!(
            ColorToken::Dim.wrap_fg("hi", Depth::Basic, true),
            "\x1b[2mhi\x1b[0m"
        );
        assert_eq!(ColorToken::Dim.wrap_fg("hi", Depth::Basic, false), "hi");

        let hex = ColorToken::parse("#f92672").unwrap();
        assert_eq!(
            hex.sgr_fg(Depth::TrueColor),
            Some("38;2;249;38;114".to_string())
        );
        assert_eq!(
            hex.sgr_bg(Depth::TrueColor),
            Some("48;2;249;38;114".to_string())
        );
        assert_eq!(
            hex.wrap_fg("err", Depth::TrueColor, true),
            "\x1b[38;2;249;38;114merr\x1b[0m"
        );

        // Deserializing `bg = "dim"` in PillToken or ThemeSurface must fail.
        let bad_pill: Result<PillToken, _> = toml::from_str(r#"bg = "dim""#);
        assert!(bad_pill.is_err());
        let bad_surf: Result<ThemeSurface, _> = toml::from_str(r#"header = "dim""#);
        assert!(bad_surf.is_err());
    }

    #[test]
    fn apply_overrides_layers_only_specified_tokens() {
        let base: ThemeSpec = toml::from_str(
            r##"
            [meta]
            name = "monokai"
            appearance = "dark"

            [fg]
            text = "#f8f8f2"
            accent = "#66d9ef"
            error = "#f92672"

            [pill]
            live = { fg = "#a6e22e", bg = "#2a351e", bold = true }
            "##,
        )
        .unwrap();

        let overrides: ThemeSpec = toml::from_str(
            r##"
            [fg]
            accent = "#00ffaa"

            [pill]
            live = { fg = "#00ff00" }
            "##,
        )
        .unwrap();

        let merged = base.apply_overrides(&overrides);
        assert_eq!(merged.meta.name.as_deref(), Some("monokai"));
        assert_eq!(merged.fg.text, ColorToken::parse("#f8f8f2").ok());
        assert_eq!(merged.fg.accent, ColorToken::parse("#00ffaa").ok());
        assert_eq!(merged.fg.error, ColorToken::parse("#f92672").ok());
        let live = merged.pill.live.unwrap();
        assert_eq!(live.fg, ColorToken::parse("#00ff00").ok());
        assert_eq!(live.bg, ColorToken::parse("#2a351e").ok());
        assert!(live.bold);
    }

    #[test]
    fn resolved_auto_across_all_four_tiers() {
        // TrueColor dark with OSC 11
        let tc_dark =
            ResolvedTheme::resolve(None, Depth::TrueColor, false, false, Some((26, 27, 38)));
        assert_eq!(tc_dark.appearance, Appearance::Dark);
        assert_eq!(tc_dark.fg.accent, ResolvedColor::Ansi(6));
        assert_eq!(tc_dark.fg.active, ResolvedColor::Ansi(10));
        assert_eq!(tc_dark.log.warn, ResolvedColor::Index(228));
        assert!(matches!(
            tc_dark.surface.header,
            Some(ResolvedColor::Rgb(_, _, _))
        ));
        assert_no_darkgray(&tc_dark);

        // TrueColor light via OSC 11 overrides light_bg=false
        let tc_light =
            ResolvedTheme::resolve(None, Depth::TrueColor, false, false, Some((253, 246, 227)));
        assert_eq!(tc_light.appearance, Appearance::Light);
        assert_eq!(tc_light.fg.active, ResolvedColor::Ansi(2));
        assert_eq!(tc_light.log.warn, ResolvedColor::Index(90));
        assert_no_darkgray(&tc_light);

        // Palette (256) dark & light
        let p_dark = ResolvedTheme::resolve(None, Depth::Palette, false, false, None);
        assert_eq!(p_dark.surface.stripe, Some(ResolvedColor::Index(234)));
        assert_eq!(p_dark.surface.header, Some(ResolvedColor::Index(236)));
        assert_no_darkgray(&p_dark);

        let p_light = ResolvedTheme::resolve(None, Depth::Palette, false, true, None);
        assert_eq!(p_light.surface.stripe, Some(ResolvedColor::Index(254)));
        assert_no_darkgray(&p_light);

        // Basic (16)
        let basic = ResolvedTheme::resolve(None, Depth::Basic, false, false, None);
        assert_eq!(basic.appearance, Appearance::Ansi);
        assert_eq!(basic.surface.header, None);
        assert_eq!(basic.surface.stripe, None);
        assert!(basic.pill.live.reversed);
        assert!(basic.pill.filter.underlined);
        assert_no_darkgray(&basic);

        // Mono
        let mono = ResolvedTheme::resolve(None, Depth::TrueColor, true, false, Some((26, 27, 38)));
        assert_mono_has_zero_colors(&mono);
    }

    #[test]
    fn resolved_named_dark_and_light_themes_across_all_four_tiers() {
        let monokai: ThemeSpec = toml::from_str(
            r##"
            [meta]
            name = "monokai"
            appearance = "dark"

            [fg]
            text = "#f8f8f2"
            muted = "bright_black"
            accent = "#66d9ef"
            template = "#ae81ff"
            active = "#a6e22e"
            warn = "#e6db74"
            error = "#f92672"

            [surface]
            header = "#1e1f1c"
            "##,
        )
        .unwrap();

        let tc = ResolvedTheme::resolve(Some(&monokai), Depth::TrueColor, false, false, None);
        assert_eq!(tc.appearance, Appearance::Dark);
        assert_eq!(tc.fg.accent, ResolvedColor::Rgb(0x66, 0xd9, 0xef));
        // bright_black (Ansi(8)) must degrade to Dim!
        assert_eq!(tc.fg.muted, ResolvedColor::Dim);
        // Derived tokens: product/facet from accent, json.string from active, log.error from error
        assert_eq!(tc.fg.product, tc.fg.accent);
        assert_eq!(tc.json.string, tc.fg.active);
        assert_eq!(tc.log.error, tc.fg.error);
        // Omitted pills derived with RGB background
        assert!(matches!(tc.pill.live.bg, Some(ResolvedColor::Rgb(_, _, _))));
        assert_no_darkgray(&tc);

        // Palette (256) downsamples RGB to Index
        let pal = ResolvedTheme::resolve(Some(&monokai), Depth::Palette, false, false, None);
        assert!(matches!(pal.fg.accent, ResolvedColor::Index(_)));
        assert!(matches!(pal.surface.header, Some(ResolvedColor::Index(_))));
        assert_no_darkgray(&pal);

        // Basic (16) downsamples RGB to Ansi (never 8) and clears surfaces
        let basic = ResolvedTheme::resolve(Some(&monokai), Depth::Basic, false, false, None);
        assert!(matches!(basic.fg.accent, ResolvedColor::Ansi(_)));
        assert_eq!(basic.surface.header, None);
        assert_eq!(basic.pill.live.bg, None);
        assert!(basic.pill.live.reversed);
        assert_no_darkgray(&basic);

        // Mono strips every colour even when a named theme is active
        let mono = ResolvedTheme::resolve(Some(&monokai), Depth::TrueColor, true, false, None);
        assert_mono_has_zero_colors(&mono);

        // Light named theme
        let latte: ThemeSpec = toml::from_str(
            r##"
            [meta]
            name = "catppuccin-latte"
            appearance = "light"

            [fg]
            text = "#4c4f69"
            muted = "#8c8fa1"
            accent = "#1e66f5"
            error = "#d20f39"

            [surface]
            header = "#eff1f5"
            "##,
        )
        .unwrap();

        for depth in [Depth::TrueColor, Depth::Palette, Depth::Basic] {
            let resolved = ResolvedTheme::resolve(Some(&latte), depth, false, false, None);
            assert_eq!(resolved.appearance, Appearance::Light);
            assert_no_darkgray(&resolved);
        }
    }
}

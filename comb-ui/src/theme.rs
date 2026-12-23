//! Adaptive terminal colour palette for `comb-ui` (`combtop`), unified on
//! [`libbeachcomber::theme::ResolvedTheme`].
//!
//! Detects terminal colour depth (`TrueColor`, `Ansi256`, `Ansi16`, `Mono`) and
//! background polarity (via OSC 11 terminal query with `COLORFGBG` fallback and
//! `--theme` / `COMB_THEME` / daemon `_.theme` overrides), caches startup
//! terminal capabilities so live daemon `_` theme updates never re-query the
//! terminal, and degrades gracefully across all four tiers without ever
//! emitting `Color::DarkGray`.

use crate::rows::address_chain;
use libbeachcomber::protocol::{CacheRow, RowKind};
use libbeachcomber::term::Depth;
use libbeachcomber::theme::{
    Appearance, ResolvedColor, ResolvedPill, ResolvedTheme, ThemeSpec, is_reserved_theme_name,
};
use ratatui::style::{Color, Modifier, Style};
use std::str::FromStr;
use std::time::Duration;

/// Default timeout for the OSC 11 terminal background query.
pub const OSC11_TIMEOUT: Duration = Duration::from_millis(55);

/// Detected or overridden terminal colour capability tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorDepth {
    Mono,
    Ansi16,
    Ansi256,
    #[default]
    TrueColor,
}

/// Terminal background polarity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TermBg {
    #[default]
    Dark,
    Light,
}

/// User-selectable `--theme` / `COMB_THEME` / `_.theme` selector.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ThemeMode {
    /// Detect colour depth and dark/light background automatically.
    #[default]
    Auto,
    /// Force dark palette (at detected colour depth).
    Dark,
    /// Force light palette (at detected colour depth).
    Light,
    /// Force 16-colour ANSI palette (safe minimal backgrounds / REVERSED).
    Ansi,
    /// Force monochrome (BOLD / DIM / REVERSED only, no colours).
    Mono,
    /// Named theme loaded from daemon `_.themes.<name>` (falls back to `Auto`
    /// if the theme is unavailable or the daemon is offline).
    Named(String),
}

impl FromStr for ThemeMode {
    type Err = std::convert::Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let lower = s.trim().to_ascii_lowercase();
        Ok(match lower.as_str() {
            "" | "auto" => Self::Auto,
            "dark" => Self::Dark,
            "light" => Self::Light,
            "ansi" => Self::Ansi,
            "mono" => Self::Mono,
            _ => Self::Named(lower),
        })
    }
}

/// Resolve the explicit theme override from `--theme` and `COMB_THEME`.
///
/// Precedence: explicit `--theme` > non-empty `COMB_THEME` > `None` (defer to
/// daemon `_.theme`, falling back to `"auto"`).
pub fn resolve_theme_override(
    cli_theme: Option<ThemeMode>,
    comb_theme_env: Option<&str>,
) -> Option<ThemeMode> {
    if cli_theme.is_some() {
        return cli_theme;
    }
    comb_theme_env
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse::<ThemeMode>().ok())
}

/// Startup-detected terminal colour capabilities, cached so live theme
/// re-resolution on daemon `_` invalidations never re-queries the terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalCaps {
    pub depth: ColorDepth,
    pub light_bg: bool,
    pub osc_rgb: Option<(u8, u8, u8)>,
    pub mono: bool,
}

impl Default for TerminalCaps {
    fn default() -> Self {
        Self {
            depth: ColorDepth::TrueColor,
            light_bg: false,
            osc_rgb: None,
            mono: false,
        }
    }
}

impl TerminalCaps {
    /// Detect terminal colour capabilities once at startup (before entering
    /// alternate screen so OSC 11 never races with crossterm's event reader).
    ///
    /// - `mode_override`: explicit `--theme` or `COMB_THEME` selection, if any.
    /// - `color_enabled`: resolved from `--color`, `NO_COLOR`, `CLICOLOR_FORCE`, and TTY.
    /// - `force_color`: `true` when `--color always` or `CLICOLOR_FORCE` forces colour.
    /// - `is_tty`: whether stdout (and stdin for OSC 11) is a terminal.
    pub fn detect(
        mode_override: Option<&ThemeMode>,
        color_enabled: bool,
        force_color: bool,
        is_tty: bool,
    ) -> Self {
        if !color_enabled || matches!(mode_override, Some(ThemeMode::Mono)) {
            return Self {
                depth: ColorDepth::Mono,
                light_bg: false,
                osc_rgb: None,
                mono: true,
            };
        }

        let depth = ColorDepth::detect_with(|k| std::env::var(k).ok(), force_color);
        let effective_depth = if depth == ColorDepth::Mono && force_color {
            ColorDepth::Ansi16
        } else {
            depth
        };
        if effective_depth == ColorDepth::Mono {
            return Self {
                depth: ColorDepth::Mono,
                light_bg: false,
                osc_rgb: None,
                mono: true,
            };
        }

        let should_query_osc11 = is_tty
            && matches!(effective_depth, ColorDepth::TrueColor | ColorDepth::Ansi256)
            && !matches!(
                mode_override,
                Some(ThemeMode::Ansi | ThemeMode::Dark | ThemeMode::Light)
            );
        let osc_rgb = if should_query_osc11 {
            query_osc11_bg(OSC11_TIMEOUT)
        } else {
            None
        };

        let colorfgbg = std::env::var("COLORFGBG").ok();
        let light_bg = osc_rgb
            .map(|(r, g, b)| is_light_rgb(r, g, b))
            .unwrap_or_else(|| {
                colorfgbg.as_deref().and_then(parse_colorfgbg) == Some(TermBg::Light)
            });

        Self {
            depth: effective_depth,
            light_bg,
            osc_rgb,
            mono: false,
        }
    }
}

const TRUECOLOR_ENV_HINTS: [&str; 5] = [
    "ITERM_SESSION_ID",
    "KITTY_WINDOW_ID",
    "WEZTERM_PANE",
    "GHOSTTY_RESOURCES_DIR",
    "WT_SESSION",
];

impl ColorDepth {
    /// Map to [`libbeachcomber::term::Depth`].
    pub fn to_term_depth(self) -> Depth {
        match self {
            Self::TrueColor => Depth::TrueColor,
            Self::Ansi256 => Depth::Palette,
            Self::Ansi16 | Self::Mono => Depth::Basic,
        }
    }

    /// Detect colour depth from the current process environment.
    pub fn detect_from_env() -> Self {
        Self::detect_with(|k| std::env::var(k).ok(), false)
    }

    /// Detect colour depth using an injectable environment lookup.
    ///
    /// When `ignore_no_color` is `true` (e.g. `--color always`), `NO_COLOR` is
    /// skipped so the terminal's actual colour capability is still detected.
    pub fn detect_with<F>(get: F, ignore_no_color: bool) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        if !ignore_no_color && get("NO_COLOR").is_some_and(|v| !v.is_empty()) {
            return Self::Mono;
        }

        if let Some(ct) = get("COLORTERM") {
            let lower = ct.to_ascii_lowercase();
            if lower.contains("truecolor") || lower.contains("24bit") {
                return Self::TrueColor;
            }
        }

        let term = get("TERM").unwrap_or_default();
        if term.ends_with("-direct") {
            return Self::TrueColor;
        }

        for hint in TRUECOLOR_ENV_HINTS {
            if get(hint).is_some_and(|v| !v.is_empty()) {
                return Self::TrueColor;
            }
        }

        if term.contains("256color") {
            return Self::Ansi256;
        }

        Self::Ansi16
    }
}

/// Determine whether an RGB colour is light using Rec. 709 relative luminance.
pub fn is_light_rgb(r: u8, g: u8, b: u8) -> bool {
    let luma = 0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b);
    luma >= 128.0
}

/// Parse a `COLORFGBG` environment value (e.g. `"15;0"`, `"0;15"`, `"15;default;0"`).
///
/// The last semicolon-separated integer is the background colour index:
/// `bg < 7 || bg == 8` is dark; `bg >= 7 && bg != 8` is light.
pub fn parse_colorfgbg(value: &str) -> Option<TermBg> {
    let bg_str = value.rsplit(';').next()?.trim();
    let bg: u16 = bg_str.parse().ok()?;
    if bg < 7 || bg == 8 {
        Some(TermBg::Dark)
    } else {
        Some(TermBg::Light)
    }
}

/// Parse an OSC 11 response payload containing `rgb:RRRR/GGGG/BBBB` (or 2-digit
/// `rgb:RR/GG/BB`, 1-digit, or 3-digit hex components), with BEL (`\x07`), ST
/// (`\x1b\\`), or tmux DCS passthrough framing.
pub fn parse_osc11_response(bytes: &[u8]) -> Option<(u8, u8, u8)> {
    let s = std::str::from_utf8(bytes).ok()?;
    let lower = s.to_ascii_lowercase();

    // Prefer locating `]11;` first so unrelated text before the OSC sequence is ignored,
    // falling back to a direct `rgb:` search for stripped/unit-test payloads.
    let search_from = lower.find("]11;").map(|i| i + 4).unwrap_or(0);
    let tail = &lower[search_from..];
    let rgb_pos = tail.find("rgb:")?;
    let after_rgb = &tail[rgb_pos + 4..];

    // Slice up to the first terminator (BEL, ESC, or non-hex/non-slash).
    let end = after_rgb
        .find(|c: char| !c.is_ascii_hexdigit() && c != '/')
        .unwrap_or(after_rgb.len());
    let spec = &after_rgb[..end];

    let mut parts = spec.split('/');
    let r = parse_x11_hex_component(parts.next()?)?;
    let g = parse_x11_hex_component(parts.next()?)?;
    let b = parse_x11_hex_component(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some((r, g, b))
}

fn parse_x11_hex_component(hex: &str) -> Option<u8> {
    if hex.is_empty() || hex.len() > 4 {
        return None;
    }
    let val = u16::from_str_radix(hex, 16).ok()?;
    let scaled = match hex.len() {
        1 => (val * 0x11) as u8,
        2 => val as u8,
        3 => (val >> 4) as u8,
        4 => (val >> 8) as u8,
        _ => return None,
    };
    Some(scaled)
}

/// Query the terminal's background RGB colour via OSC 11.
///
/// Must be called *before* entering alternate screen / starting the `crossterm`
/// event loop. Only sends the query when both stdin and stdout are TTYs, uses a
/// short timeout (`OSC11_TIMEOUT`), and always restores terminal raw mode on exit.
#[cfg(unix)]
pub fn query_osc11_bg(timeout: Duration) -> Option<(u8, u8, u8)> {
    use std::io::{self, IsTerminal, Write};
    use std::os::fd::AsRawFd;
    use std::time::Instant;

    let stdin = io::stdin();
    let mut stdout = io::stdout();
    if !stdin.is_terminal() || !stdout.is_terminal() {
        return None;
    }

    struct RawModeGuard;
    impl Drop for RawModeGuard {
        fn drop(&mut self) {
            let _ = crossterm::terminal::disable_raw_mode();
        }
    }

    if crossterm::terminal::enable_raw_mode().is_err() {
        return None;
    }
    let _raw_guard = RawModeGuard;

    let in_tmux = std::env::var_os("TMUX").is_some_and(|v| !v.is_empty());
    let query: &[u8] = if in_tmux {
        b"\x1bPtmux;\x1b\x1b]11;?\x07\x1b\\"
    } else {
        b"\x1b]11;?\x07"
    };

    if stdout.write_all(query).is_err() || stdout.flush().is_err() {
        return None;
    }

    let fd = stdin.as_raw_fd();
    let deadline = Instant::now() + timeout;
    let mut response = Vec::with_capacity(64);
    let mut buf = [0u8; 64];
    let mut saw_terminator = false;

    while response.len() < 256 {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let wait_ms = if saw_terminator {
            // Brief drain for any trailing ST bytes (e.g. tmux DCS close).
            2
        } else if remaining.is_zero() {
            break;
        } else {
            remaining.as_millis().clamp(1, i32::MAX as u128) as i32
        };

        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` is a valid pointer to a single `pollfd` struct.
        let rc = unsafe { libc::poll(&mut pfd, 1, wait_ms) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }
        if rc == 0 {
            break;
        }
        if (pfd.revents & libc::POLLIN) == 0 {
            break;
        }

        // SAFETY: `buf` is a valid writable buffer of length `buf.len()`.
        let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
        if n <= 0 {
            break;
        }
        response.extend_from_slice(&buf[..n as usize]);

        if !saw_terminator && has_osc11_terminator(&response) {
            saw_terminator = true;
            if !in_tmux {
                break;
            }
        }
    }

    parse_osc11_response(&response)
}

#[cfg(not(unix))]
pub fn query_osc11_bg(_timeout: Duration) -> Option<(u8, u8, u8)> {
    None
}

fn has_osc11_terminator(buf: &[u8]) -> bool {
    let Some(start) = buf.windows(4).position(|w| w == b"]11;") else {
        return false;
    };
    let tail = &buf[start + 4..];
    tail.contains(&0x07) || tail.windows(2).any(|w| w == b"\x1b\\")
}

/// Blend `tint` over `base` by `alpha` in `[0.0, 1.0]`.
pub fn blend_rgb(base: (u8, u8, u8), tint: (u8, u8, u8), alpha: f32) -> Color {
    let a = alpha.clamp(0.0, 1.0);
    let mix = |b: u8, t: u8| -> u8 {
        (f32::from(b) * (1.0 - a) + f32::from(t) * a)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color::Rgb(
        mix(base.0, tint.0),
        mix(base.1, tint.1),
        mix(base.2, tint.2),
    )
}

fn ansi_to_color(n: u8) -> Color {
    match n {
        0 => Color::Black,
        1 => Color::Red,
        2 => Color::Green,
        3 => Color::Yellow,
        4 => Color::Blue,
        5 => Color::Magenta,
        6 => Color::Cyan,
        7 => Color::Gray,
        8 => Color::Reset, // Never emit Color::DarkGray.
        9 => Color::LightRed,
        10 => Color::LightGreen,
        11 => Color::LightYellow,
        12 => Color::LightBlue,
        13 => Color::LightMagenta,
        14 => Color::LightCyan,
        15 => Color::White,
        other => Color::Indexed(other),
    }
}

fn resolved_color_to_fg(c: ResolvedColor, mono: bool) -> Style {
    if mono {
        return match c {
            ResolvedColor::Dim => Style::default().add_modifier(Modifier::DIM),
            _ => Style::default(),
        };
    }
    match c {
        ResolvedColor::Reset => Style::default(),
        ResolvedColor::Dim | ResolvedColor::Ansi(8) => Style::default().add_modifier(Modifier::DIM),
        ResolvedColor::Ansi(n) => Style::default().fg(ansi_to_color(n)),
        ResolvedColor::Index(n) => Style::default().fg(Color::Indexed(n)),
        ResolvedColor::Rgb(r, g, b) => Style::default().fg(Color::Rgb(r, g, b)),
    }
}

fn resolved_color_to_bg(c: ResolvedColor, mono: bool) -> Option<Color> {
    if mono {
        return None;
    }
    match c {
        ResolvedColor::Reset | ResolvedColor::Dim | ResolvedColor::Ansi(8) => None,
        ResolvedColor::Ansi(n) => Some(ansi_to_color(n)),
        ResolvedColor::Index(n) => Some(Color::Indexed(n)),
        ResolvedColor::Rgb(r, g, b) => Some(Color::Rgb(r, g, b)),
    }
}

fn resolved_pill_to_style(pill: ResolvedPill, mono: bool) -> Style {
    let mut s = resolved_color_to_fg(pill.fg, mono);
    if let Some(bg) = pill.bg.and_then(|c| resolved_color_to_bg(c, mono)) {
        s = s.bg(bg);
    }
    if pill.bold {
        s = s.add_modifier(Modifier::BOLD);
    }
    if pill.reversed {
        s = s.add_modifier(Modifier::REVERSED);
    }
    if pill.underlined {
        s = s.add_modifier(Modifier::UNDERLINED);
    }
    s
}

/// Semantic terminal colour palette covering all four colour capability tiers.
///
/// Built from [`libbeachcomber::theme::ResolvedTheme`].
///
/// Guarantees:
/// - `Color::DarkGray` is never emitted anywhere (dim text uses `Modifier::DIM`).
/// - In `Mono` mode, every `Option<Color>` is `None` and every `Style` has
///   `fg == None` and `bg == None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub depth: ColorDepth,
    pub bg: TermBg,

    // Subtle background washes for key UI roles.
    pub header_bg: Option<Color>,
    pub selected_bg: Option<Color>,
    pub subtree_bg: Option<Color>,
    pub error_bg: Option<Color>,

    // Compact status / state pills.
    pub pill_live: Style,
    pub pill_paused: Style,
    pub pill_warn: Style,
    pub pill_err: Style,
    pub pill_scope: Style,
    pub pill_filter: Style,

    // Semantic foreground styles resolved from `ResolvedTheme`.
    fg_text: Style,
    fg_muted: Style,
    fg_accent: Style,
    fg_product: Style,
    fg_facet: Style,
    fg_template: Style,
    fg_active: Style,
    fg_warn: Style,
    fg_error: Style,
    fg_tainted: Style,
}

impl Default for Palette {
    fn default() -> Self {
        Self::truecolor(TermBg::Dark, None)
    }
}

impl Palette {
    /// Convert a [`ResolvedTheme`] from `libbeachcomber::theme` into a `ratatui`
    /// [`Palette`], guaranteeing `Color::DarkGray` is never emitted and `Mono`
    /// emits zero colours.
    pub fn from_resolved(resolved: &ResolvedTheme) -> Self {
        let mono = resolved.mono;
        let depth = if mono {
            ColorDepth::Mono
        } else {
            match resolved.depth {
                Depth::TrueColor => ColorDepth::TrueColor,
                Depth::Palette => ColorDepth::Ansi256,
                Depth::Basic => ColorDepth::Ansi16,
            }
        };
        let bg = if resolved.appearance == Appearance::Light {
            TermBg::Light
        } else {
            TermBg::Dark
        };

        Self {
            depth,
            bg,
            header_bg: resolved
                .surface
                .header
                .and_then(|c| resolved_color_to_bg(c, mono)),
            selected_bg: resolved
                .surface
                .selected
                .and_then(|c| resolved_color_to_bg(c, mono)),
            subtree_bg: resolved
                .surface
                .subtree
                .and_then(|c| resolved_color_to_bg(c, mono)),
            error_bg: resolved
                .surface
                .error
                .and_then(|c| resolved_color_to_bg(c, mono)),
            pill_live: resolved_pill_to_style(resolved.pill.live, mono),
            pill_paused: resolved_pill_to_style(resolved.pill.paused, mono),
            pill_warn: resolved_pill_to_style(resolved.pill.paused, mono),
            pill_err: resolved_pill_to_style(resolved.pill.error, mono),
            pill_scope: resolved_pill_to_style(resolved.pill.scope, mono),
            pill_filter: resolved_pill_to_style(resolved.pill.filter, mono),
            fg_text: resolved_color_to_fg(resolved.fg.text, mono),
            fg_muted: resolved_color_to_fg(resolved.fg.muted, mono),
            fg_accent: resolved_color_to_fg(resolved.fg.accent, mono),
            fg_product: resolved_color_to_fg(resolved.fg.product, mono),
            fg_facet: resolved_color_to_fg(resolved.fg.facet, mono),
            fg_template: resolved_color_to_fg(resolved.fg.template, mono),
            fg_active: resolved_color_to_fg(resolved.fg.active, mono),
            fg_warn: resolved_color_to_fg(resolved.fg.warn, mono),
            fg_error: resolved_color_to_fg(resolved.fg.error, mono),
            fg_tainted: resolved_color_to_fg(resolved.fg.tainted, mono),
        }
    }

    /// Detect and construct a `Palette` for the current terminal environment.
    ///
    /// - `mode`: `--theme` CLI flag (`Auto`, `Dark`, `Light`, `Ansi`, `Mono`, or `Named`).
    /// - `color_enabled`: resolved from `--color`, `NO_COLOR`, `CLICOLOR_FORCE`, and TTY.
    /// - `force_color`: `true` when `--color always` or `CLICOLOR_FORCE` forces colour.
    /// - `is_tty`: whether stdout (and stdin for OSC 11) is a terminal.
    pub fn detect(mode: ThemeMode, color_enabled: bool, force_color: bool, is_tty: bool) -> Self {
        let caps = TerminalCaps::detect(Some(&mode), color_enabled, force_color, is_tty);
        Self::resolve_from_rows(caps, Some(&mode), &[], None)
    }

    /// Pure deterministic palette resolution from explicit inputs (ideal for tests).
    pub fn resolve(
        mode: ThemeMode,
        depth: ColorDepth,
        osc_rgb: Option<(u8, u8, u8)>,
        colorfgbg: Option<&str>,
    ) -> Self {
        let light_bg = osc_rgb
            .map(|(r, g, b)| is_light_rgb(r, g, b))
            .unwrap_or_else(|| colorfgbg.and_then(parse_colorfgbg) == Some(TermBg::Light));
        let caps = TerminalCaps {
            depth,
            light_bg,
            osc_rgb,
            mono: depth == ColorDepth::Mono,
        };
        Self::resolve_from_rows(caps, Some(&mode), &[], None)
    }

    /// Resolve the active `Palette` from startup-detected [`TerminalCaps`], an
    /// optional CLI/`COMB_THEME` override, and the daemon's current snapshot
    /// rows (reading `provider == "_"` for `_.theme`, `_.themes.<name>`, and
    /// optional `_.theme_overrides` / `_.palette` overrides).
    ///
    /// Precedence:
    /// 1. `caps.mono` (`--color never` / `NO_COLOR`) always wins -> `Mono`.
    /// 2. Explicit `mode_override` (`--theme` or `COMB_THEME`).
    /// 3. Daemon `_.theme` row.
    /// 4. Fallback `"auto"`.
    pub fn resolve_from_rows(
        caps: TerminalCaps,
        mode_override: Option<&ThemeMode>,
        rows: &[CacheRow],
        cwd: Option<&str>,
    ) -> Self {
        if caps.mono || caps.depth == ColorDepth::Mono {
            return Self::mono();
        }

        let effective_mode = match mode_override {
            Some(m) => m.clone(),
            None => extract_active_theme_mode(rows, cwd).unwrap_or(ThemeMode::Auto),
        };

        let depth = caps.depth.to_term_depth();
        let overrides = extract_theme_overrides(rows, cwd);
        match effective_mode {
            ThemeMode::Mono => Self::mono(),
            ThemeMode::Ansi => Self::from_resolved(&ResolvedTheme::resolve(
                overrides.as_ref(),
                Depth::Basic,
                false,
                caps.light_bg,
                None,
            )),
            ThemeMode::Dark => Self::from_resolved(&ResolvedTheme::resolve(
                overrides.as_ref(),
                depth,
                false,
                false,
                None,
            )),
            ThemeMode::Light => Self::from_resolved(&ResolvedTheme::resolve(
                overrides.as_ref(),
                depth,
                false,
                true,
                None,
            )),
            ThemeMode::Auto => Self::from_resolved(&ResolvedTheme::resolve(
                overrides.as_ref(),
                depth,
                false,
                caps.light_bg,
                caps.osc_rgb,
            )),
            ThemeMode::Named(ref name) => {
                let spec = extract_named_theme_spec(rows, name).map(|base| match &overrides {
                    Some(over) => base.apply_overrides(over),
                    None => base,
                });
                let effective_spec = spec.as_ref().or(overrides.as_ref());
                Self::from_resolved(&ResolvedTheme::resolve(
                    effective_spec,
                    depth,
                    false,
                    caps.light_bg,
                    caps.osc_rgb,
                ))
            }
        }
    }

    /// TrueColor palette with subtle tints blended against `detected_rgb` (or a
    /// tuned dark/light baseline when OSC 11 is unavailable).
    pub fn truecolor(bg: TermBg, detected_rgb: Option<(u8, u8, u8)>) -> Self {
        Self::from_resolved(&ResolvedTheme::resolve(
            None,
            Depth::TrueColor,
            false,
            bg == TermBg::Light,
            detected_rgb,
        ))
    }

    /// 256-colour palette using xterm-256 grayscale and 6×6×6 cube indices.
    pub fn ansi256(bg: TermBg) -> Self {
        Self::from_resolved(&ResolvedTheme::resolve(
            None,
            Depth::Palette,
            false,
            bg == TermBg::Light,
            None,
        ))
    }

    /// 16-colour ANSI palette using safe minimal backgrounds and `REVERSED`.
    pub fn ansi16() -> Self {
        Self::from_resolved(&ResolvedTheme::resolve(
            None,
            Depth::Basic,
            false,
            false,
            None,
        ))
    }

    /// Monochrome palette (`NO_COLOR` / `--theme mono`): modifiers only, zero colours.
    pub fn mono() -> Self {
        Self::from_resolved(&ResolvedTheme::resolve(
            None,
            Depth::Basic,
            true,
            false,
            None,
        ))
    }

    /// Whether this palette emits any ANSI colours.
    pub fn has_color(&self) -> bool {
        self.depth != ColorDepth::Mono
    }

    pub fn bold(&self) -> Style {
        Style::default().add_modifier(Modifier::BOLD)
    }

    pub fn dim(&self) -> Style {
        self.fg_muted
    }

    pub fn facet(&self, facet: &str) -> Style {
        if !self.has_color() {
            return self.bold();
        }
        if facet == "template" || facet.starts_with("template:") {
            self.fg_template
        } else {
            self.fg_facet
        }
    }

    pub fn title(&self) -> Style {
        if self.has_color() {
            self.fg_accent.add_modifier(Modifier::BOLD)
        } else {
            self.bold()
        }
    }

    pub fn header_style(&self) -> Style {
        let mut s = self.fg_text;
        if let Some(bg) = self.header_bg {
            s = s.bg(bg);
        }
        s
    }

    pub fn warn(&self) -> Style {
        self.fg_warn
    }

    pub fn error(&self) -> Style {
        self.fg_error
    }

    pub fn accent(&self) -> Style {
        self.fg_accent
    }

    pub fn active(&self) -> Style {
        self.fg_active
    }

    pub fn decay_warn(&self) -> Style {
        self.fg_tainted
    }

    pub fn value_flash(&self) -> Style {
        if self.has_color() {
            self.fg_product.add_modifier(Modifier::BOLD)
        } else {
            self.bold()
        }
    }

    /// Style applied to the selected cursor bar.
    pub fn selected(&self) -> Style {
        match self.selected_bg {
            Some(bg) => Style::default().bg(bg).add_modifier(Modifier::BOLD),
            None if self.has_color() => {
                Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
            }
            None => Style::default().add_modifier(Modifier::REVERSED),
        }
    }

    pub fn table_header(&self) -> Style {
        if self.has_color() {
            Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        } else {
            Style::default().add_modifier(Modifier::BOLD)
        }
    }
}

fn extract_active_theme_mode(rows: &[CacheRow], cwd: Option<&str>) -> Option<ThemeMode> {
    let chain = cwd.map(|dir| {
        let canonical = std::fs::canonicalize(dir)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| dir.to_string());
        address_chain(&canonical)
    });

    let mut best: Option<(usize, bool, &str)> = None;
    for row in rows {
        if row.provider != "_" || row.field != "theme" || row.shadowed {
            continue;
        }
        let Some(name) = row.value.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let rank = match &chain {
            Some(c) => match c.iter().position(|p| p == &row.path) {
                Some(pos) => pos,
                None => continue,
            },
            None => {
                if row.path.is_none() {
                    0
                } else {
                    1
                }
            }
        };
        let is_rendered = matches!(row.kind, Some(RowKind::Rendered));
        let better = match best {
            None => true,
            Some((best_rank, best_rendered, _)) => {
                rank < best_rank || (rank == best_rank && is_rendered && !best_rendered)
            }
        };
        if better {
            best = Some((rank, is_rendered, name));
        }
    }

    best.and_then(|(_, _, name)| name.parse::<ThemeMode>().ok())
}

fn extract_named_theme_spec(rows: &[CacheRow], name: &str) -> Option<ThemeSpec> {
    let target = name.trim().to_ascii_lowercase();
    if target.is_empty() || is_reserved_theme_name(&target) {
        return None;
    }

    let exact_field = format!("themes.{target}");
    let prefix = format!("themes.{target}.");
    let mut reconstructed = serde_json::Map::new();

    for row in rows {
        if row.provider != "_" || row.shadowed {
            continue;
        }
        if row.field == exact_field {
            if let Ok(spec) = serde_json::from_value::<ThemeSpec>(row.value.clone()) {
                return Some(spec);
            }
        } else if row.field == "themes" {
            if let Some(val) = row.value.as_object().and_then(|m| m.get(&target))
                && let Ok(spec) = serde_json::from_value::<ThemeSpec>(val.clone())
            {
                return Some(spec);
            }
        } else if let Some(rest) = row.field.strip_prefix(&prefix) {
            let segs: Vec<String> = libbeachcomber::key::segments(rest)
                .into_iter()
                .map(|s| s.into_owned())
                .collect();
            insert_json_path(&mut reconstructed, &segs, row.value.clone());
        }
    }

    if !reconstructed.is_empty() {
        return serde_json::from_value::<ThemeSpec>(serde_json::Value::Object(reconstructed)).ok();
    }
    None
}

fn extract_theme_overrides(rows: &[CacheRow], cwd: Option<&str>) -> Option<ThemeSpec> {
    extract_spec_from_field(rows, "theme_overrides", cwd)
        .or_else(|| extract_spec_from_field(rows, "palette", cwd))
}

fn extract_spec_from_field(
    rows: &[CacheRow],
    root_field: &str,
    cwd: Option<&str>,
) -> Option<ThemeSpec> {
    let chain = cwd.map(|dir| {
        let canonical = std::fs::canonicalize(dir)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| dir.to_string());
        address_chain(&canonical)
    });

    let prefix = format!("{root_field}.");
    // Group rows by address_chain rank (0 = nearest / cwd, highest = farthest / global None).
    // Rows outside cwd's chain are ignored so unrelated directories never leak overrides.
    let mut by_rank: std::collections::BTreeMap<
        usize,
        (
            Option<ThemeSpec>,
            serde_json::Map<String, serde_json::Value>,
        ),
    > = std::collections::BTreeMap::new();

    for row in rows {
        if row.provider != "_" || row.shadowed {
            continue;
        }
        let rank = match &chain {
            Some(c) => match c.iter().position(|p| p == &row.path) {
                Some(pos) => pos,
                None => continue,
            },
            None => {
                if row.path.is_none() {
                    0
                } else {
                    continue;
                }
            }
        };

        if row.field == root_field {
            if let Ok(spec) = serde_json::from_value::<ThemeSpec>(row.value.clone()) {
                let entry = by_rank.entry(rank).or_default();
                entry.0 = Some(spec);
            }
        } else if let Some(rest) = row.field.strip_prefix(&prefix) {
            let segs: Vec<String> = libbeachcomber::key::segments(rest)
                .into_iter()
                .map(|s| s.into_owned())
                .collect();
            let entry = by_rank.entry(rank).or_default();
            insert_json_path(&mut entry.1, &segs, row.value.clone());
        }
    }

    // Merge from farthest (highest rank, global) to nearest (rank 0, cwd).
    let mut merged: Option<ThemeSpec> = None;
    for (_rank, (whole, reconstructed)) in by_rank.into_iter().rev() {
        let layer_spec = whole.or_else(|| {
            if reconstructed.is_empty() {
                None
            } else {
                serde_json::from_value::<ThemeSpec>(serde_json::Value::Object(reconstructed)).ok()
            }
        });
        if let Some(spec) = layer_spec {
            merged = Some(match merged {
                Some(base) => base.apply_overrides(&spec),
                None => spec,
            });
        }
    }
    merged
}

fn insert_json_path(
    root: &mut serde_json::Map<String, serde_json::Value>,
    segs: &[String],
    value: serde_json::Value,
) {
    let Some((head, tail)) = segs.split_first() else {
        return;
    };
    if tail.is_empty() {
        root.insert(head.clone(), value);
        return;
    }
    let entry = root
        .entry(head.clone())
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    if !entry.is_object() {
        *entry = serde_json::Value::Object(serde_json::Map::new());
    }
    if let Some(map) = entry.as_object_mut() {
        insert_json_path(map, tail, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env_map<'a>(pairs: &[(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        let map: HashMap<&str, &str> = pairs.iter().copied().collect();
        move |k: &str| map.get(k).map(|v| (*v).to_string())
    }

    #[test]
    fn color_depth_detects_no_color_truecolor_256_and_ansi16() {
        assert_eq!(
            ColorDepth::detect_with(
                env_map(&[("NO_COLOR", "1"), ("COLORTERM", "truecolor")]),
                false
            ),
            ColorDepth::Mono
        );
        // Empty NO_COLOR is ignored per no-color.org spec.
        assert_eq!(
            ColorDepth::detect_with(
                env_map(&[("NO_COLOR", ""), ("COLORTERM", "truecolor")]),
                false
            ),
            ColorDepth::TrueColor
        );
        // ignore_no_color (--color always) skips NO_COLOR.
        assert_eq!(
            ColorDepth::detect_with(env_map(&[("NO_COLOR", "1"), ("COLORTERM", "24bit")]), true),
            ColorDepth::TrueColor
        );
        assert_eq!(
            ColorDepth::detect_with(env_map(&[("COLORTERM", "TrueColor")]), false),
            ColorDepth::TrueColor
        );
        assert_eq!(
            ColorDepth::detect_with(env_map(&[("TERM", "xterm-direct")]), false),
            ColorDepth::TrueColor
        );
        assert_eq!(
            ColorDepth::detect_with(env_map(&[("TERM", "tmux-direct")]), false),
            ColorDepth::TrueColor
        );
        for hint in TRUECOLOR_ENV_HINTS {
            assert_eq!(
                ColorDepth::detect_with(env_map(&[(hint, "1"), ("TERM", "xterm")]), false),
                ColorDepth::TrueColor,
                "expected TrueColor for {hint}"
            );
        }
        assert_eq!(
            ColorDepth::detect_with(env_map(&[("TERM", "xterm-256color")]), false),
            ColorDepth::Ansi256
        );
        assert_eq!(
            ColorDepth::detect_with(env_map(&[("TERM", "tmux-256color")]), false),
            ColorDepth::Ansi256
        );
        assert_eq!(
            ColorDepth::detect_with(env_map(&[("TERM", "xterm")]), false),
            ColorDepth::Ansi16
        );
        assert_eq!(
            ColorDepth::detect_with(env_map(&[]), false),
            ColorDepth::Ansi16
        );
    }

    #[test]
    fn parse_osc11_handles_4digit_2digit_st_bel_and_tmux_variants() {
        // 4-digit BEL-terminated (Tokyo Night dark)
        assert_eq!(
            parse_osc11_response(b"\x1b]11;rgb:1a1a/1b1b/2626\x07"),
            Some((0x1a, 0x1b, 0x26))
        );
        // 4-digit ST-terminated (Solarized Light)
        assert_eq!(
            parse_osc11_response(b"\x1b]11;rgb:fdfd/f6f6/e3e3\x1b\\"),
            Some((0xfd, 0xf6, 0xe3))
        );
        // 2-digit hex form
        assert_eq!(
            parse_osc11_response(b"\x1b]11;rgb:28/2c/34\x07"),
            Some((0x28, 0x2c, 0x34))
        );
        // 1-digit and 3-digit XParseColor forms
        assert_eq!(
            parse_osc11_response(b"\x1b]11;rgb:f/8/0\x07"),
            Some((0xff, 0x88, 0x00))
        );
        assert_eq!(
            parse_osc11_response(b"\x1b]11;rgb:1a0/2b0/3c0\x07"),
            Some((0x1a, 0x2b, 0x3c))
        );
        // Tmux DCS-wrapped response
        assert_eq!(
            parse_osc11_response(b"\x1bPtmux;\x1b\x1b]11;rgb:1e1e/2222/2a2a\x07\x1b\\"),
            Some((0x1e, 0x22, 0x2a))
        );
        // Uppercase RGB
        assert_eq!(
            parse_osc11_response(b"\x1b]11;RGB:FFFF/FFFF/FFFF\x1b\\"),
            Some((0xff, 0xff, 0xff))
        );
        // Invalid / truncated payloads
        assert_eq!(parse_osc11_response(b""), None);
        assert_eq!(parse_osc11_response(b"\x1b]11;rgb:1a1a/1b1b\x07"), None);
        assert_eq!(
            parse_osc11_response(b"\x1b]11;rgb:zzzz/0000/0000\x07"),
            None
        );
    }

    #[test]
    fn luminance_classifies_dark_and_light_backgrounds() {
        assert!(!is_light_rgb(0x1a, 0x1b, 0x26)); // Tokyo Night dark
        assert!(!is_light_rgb(0x00, 0x2b, 0x36)); // Solarized Dark
        assert!(!is_light_rgb(0x28, 0x2c, 0x34)); // One Dark
        assert!(is_light_rgb(0xfd, 0xf6, 0xe3)); // Solarized Light
        assert!(is_light_rgb(0xff, 0xff, 0xff)); // Pure white
        assert!(is_light_rgb(0xd8, 0xd8, 0xd8)); // Light gray
    }

    #[test]
    fn parse_colorfgbg_distinguishes_dark_and_light() {
        assert_eq!(parse_colorfgbg("15;0"), Some(TermBg::Dark));
        assert_eq!(parse_colorfgbg("7;0"), Some(TermBg::Dark));
        assert_eq!(parse_colorfgbg("15;8"), Some(TermBg::Dark));
        assert_eq!(parse_colorfgbg("15;default;0"), Some(TermBg::Dark));
        assert_eq!(parse_colorfgbg("0;15"), Some(TermBg::Light));
        assert_eq!(parse_colorfgbg("0;7"), Some(TermBg::Light));
        assert_eq!(parse_colorfgbg("0;14"), Some(TermBg::Light));
        assert_eq!(parse_colorfgbg(""), None);
        assert_eq!(parse_colorfgbg("invalid"), None);
    }

    fn assert_no_dark_gray(p: &Palette) {
        let opts = [p.header_bg, p.selected_bg, p.subtree_bg, p.error_bg];
        for c in opts.into_iter().flatten() {
            assert_ne!(c, Color::DarkGray, "palette emitted Color::DarkGray");
        }
        let styles = [
            p.pill_live,
            p.pill_paused,
            p.pill_err,
            p.pill_scope,
            p.pill_filter,
            p.bold(),
            p.dim(),
            p.facet("template"),
            p.facet("config"),
            p.title(),
            p.header_style(),
            p.warn(),
            p.error(),
            p.accent(),
            p.active(),
            p.decay_warn(),
            p.value_flash(),
            p.selected(),
            p.table_header(),
        ];
        for s in styles {
            assert_ne!(s.fg, Some(Color::DarkGray), "style fg emitted DarkGray");
            assert_ne!(s.bg, Some(Color::DarkGray), "style bg emitted DarkGray");
        }
    }

    #[test]
    fn palettes_cover_all_four_tiers_and_never_emit_dark_gray() {
        let tc_dark = Palette::resolve(
            ThemeMode::Auto,
            ColorDepth::TrueColor,
            Some((0x1a, 0x1b, 0x26)),
            None,
        );
        assert_eq!(tc_dark.depth, ColorDepth::TrueColor);
        assert_eq!(tc_dark.bg, TermBg::Dark);
        assert!(tc_dark.selected_bg.is_some());
        assert_ne!(tc_dark.selected_bg, tc_dark.subtree_bg);
        assert_ne!(tc_dark.selected_bg, tc_dark.error_bg);
        assert_ne!(tc_dark.subtree_bg, tc_dark.error_bg);
        assert_no_dark_gray(&tc_dark);

        let tc_light = Palette::resolve(
            ThemeMode::Auto,
            ColorDepth::TrueColor,
            Some((0xfd, 0xf6, 0xe3)),
            None,
        );
        assert_eq!(tc_light.depth, ColorDepth::TrueColor);
        assert_eq!(tc_light.bg, TermBg::Light);
        assert_ne!(tc_light.header_bg, tc_dark.header_bg);
        assert_ne!(tc_light.selected_bg, tc_light.subtree_bg);
        assert_ne!(tc_light.selected_bg, tc_light.error_bg);
        assert_no_dark_gray(&tc_light);

        let a256_dark = Palette::resolve(ThemeMode::Auto, ColorDepth::Ansi256, None, Some("15;0"));
        assert_eq!(a256_dark.depth, ColorDepth::Ansi256);
        assert_eq!(a256_dark.bg, TermBg::Dark);
        assert!(matches!(a256_dark.header_bg, Some(Color::Indexed(_))));
        assert_no_dark_gray(&a256_dark);

        let a256_light = Palette::resolve(ThemeMode::Auto, ColorDepth::Ansi256, None, Some("0;15"));
        assert_eq!(a256_light.depth, ColorDepth::Ansi256);
        assert_eq!(a256_light.bg, TermBg::Light);
        assert!(matches!(a256_light.header_bg, Some(Color::Indexed(_))));
        assert_no_dark_gray(&a256_light);

        let ansi16 = Palette::resolve(ThemeMode::Ansi, ColorDepth::TrueColor, None, None);
        assert_eq!(ansi16.depth, ColorDepth::Ansi16);
        assert_eq!(ansi16.header_bg, None);
        assert_eq!(ansi16.selected_bg, None);
        assert!(ansi16.selected().add_modifier.contains(Modifier::REVERSED));
        assert_no_dark_gray(&ansi16);

        let mono = Palette::resolve(ThemeMode::Mono, ColorDepth::TrueColor, None, None);
        assert_eq!(mono.depth, ColorDepth::Mono);
        assert!(!mono.has_color());
        assert_no_dark_gray(&mono);
        // Mono must emit zero colours anywhere.
        assert_eq!(mono.header_bg, None);
        assert_eq!(mono.selected_bg, None);
        assert_eq!(mono.subtree_bg, None);
        assert_eq!(mono.error_bg, None);
        for s in [
            mono.pill_live,
            mono.pill_paused,
            mono.pill_err,
            mono.pill_scope,
            mono.pill_filter,
            mono.title(),
            mono.facet("template"),
            mono.warn(),
            mono.error(),
            mono.accent(),
            mono.active(),
            mono.decay_warn(),
            mono.value_flash(),
            mono.selected(),
            mono.table_header(),
        ] {
            assert_eq!(s.fg, None, "mono style emitted fg colour");
            assert_eq!(s.bg, None, "mono style emitted bg colour");
        }
    }

    #[test]
    fn resolve_honors_theme_overrides_and_fallbacks() {
        // OSC 11 failed -> COLORFGBG light wins
        let p = Palette::resolve(ThemeMode::Auto, ColorDepth::TrueColor, None, Some("0;15"));
        assert_eq!(p.bg, TermBg::Light);

        // OSC 11 failed & COLORFGBG missing -> defaults to Dark
        let p = Palette::resolve(ThemeMode::Auto, ColorDepth::TrueColor, None, None);
        assert_eq!(p.bg, TermBg::Dark);

        // --theme light overrides dark OSC 11
        let p = Palette::resolve(
            ThemeMode::Light,
            ColorDepth::TrueColor,
            Some((0x10, 0x10, 0x10)),
            Some("15;0"),
        );
        assert_eq!(p.bg, TermBg::Light);

        // --theme dark overrides light COLORFGBG
        let p = Palette::resolve(ThemeMode::Dark, ColorDepth::Ansi256, None, Some("0;15"));
        assert_eq!(p.depth, ColorDepth::Ansi256);
        assert_eq!(p.bg, TermBg::Dark);
    }

    #[test]
    fn ui_render_smoke_across_all_themes_and_states() {
        use crate::app::{AppState, ConnectionMode, Snapshot, row_key};
        use crate::ui::render;
        use libbeachcomber::protocol::{CacheRow, FailureSnapshot, RowKind};
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        use serde_json::json;

        let ok_row = CacheRow {
            provider: "git".into(),
            path: Some("/ws/repo".into()),
            source: "source(head)".into(),
            field: "branch".into(),
            value: json!("main"),
            age_ms: Some(3_000),
            kind: Some(RowKind::Lifecycle {
                decay: 0,
                depth: 4,
                watches_files: true,
            }),
            ..CacheRow::default()
        };
        let failing_row = CacheRow {
            provider: "aws".into(),
            path: Some("/ws/repo".into()),
            source: "source(cli)".into(),
            field: "profile".into(),
            value: json!(null),
            age_ms: Some(12_000),
            failure: Some(FailureSnapshot {
                consecutive_failures: 9,
                stopped: true,
                last_error: Some("token expired".into()),
                suppressed_until_unix_ms: None,
            }),
            ..CacheRow::default()
        };
        let ok_key = row_key(&ok_row);
        let fail_key = row_key(&failing_row);

        let palettes = [
            Palette::resolve(
                ThemeMode::Auto,
                ColorDepth::TrueColor,
                Some((0x1a, 0x1b, 0x26)),
                None,
            ),
            Palette::resolve(
                ThemeMode::Auto,
                ColorDepth::TrueColor,
                Some((0xfd, 0xf6, 0xe3)),
                None,
            ),
            Palette::ansi256(TermBg::Dark),
            Palette::ansi256(TermBg::Light),
            Palette::ansi16(),
            Palette::mono(),
        ];

        for palette in palettes {
            let mut app = AppState::new();
            app.connection = ConnectionMode::Live;
            app.all = true;
            app.apply_snapshot(Snapshot {
                rows: vec![ok_row.clone(), failing_row.clone()],
                ..Snapshot::default()
            });
            app.palette = palette;
            app.color = palette.has_color();
            app.paused = true;
            app.filter_expr = "path=/ws/repo".into();
            app.rebuild_view();
            app.expanded.insert(ok_key.clone());
            app.expanded.insert(fail_key.clone());
            // Select ok_row so failing_row is unselected and shows error_bg.
            let ok_vis = app
                .visible
                .iter()
                .position(|&i| app.rows[i].provider == "git")
                .expect("git row visible");
            app.selected = ok_vis;
            app.selected_sub = None;

            let backend = TestBackend::new(120, 24);
            let mut terminal = Terminal::new(backend).expect("create test terminal");
            terminal
                .draw(|frame| render(frame, &mut app))
                .expect("render frame");

            let buf = terminal.backend().buffer();
            let mut saw_header_bg = false;
            let mut saw_selected_bg = false;
            let mut saw_subtree_bg = false;
            let mut saw_error_bg = false;

            for y in 0..buf.area.height {
                for x in 0..buf.area.width {
                    let cell = &buf[(x, y)];
                    assert_ne!(
                        cell.fg,
                        Color::DarkGray,
                        "DarkGray fg in {:?} at ({x},{y})",
                        palette.depth
                    );
                    assert_ne!(
                        cell.bg,
                        Color::DarkGray,
                        "DarkGray bg in {:?} at ({x},{y})",
                        palette.depth
                    );
                    if palette.depth == ColorDepth::Mono {
                        assert_eq!(cell.fg, Color::Reset, "Mono emitted fg at ({x},{y})");
                        assert_eq!(cell.bg, Color::Reset, "Mono emitted bg at ({x},{y})");
                    }
                    if palette.header_bg == Some(cell.bg) {
                        saw_header_bg = true;
                    }
                    if palette.selected_bg == Some(cell.bg) {
                        saw_selected_bg = true;
                    }
                    if palette.subtree_bg == Some(cell.bg) {
                        saw_subtree_bg = true;
                    }
                    if palette.error_bg == Some(cell.bg) {
                        saw_error_bg = true;
                    }
                }
            }

            if matches!(palette.depth, ColorDepth::TrueColor | ColorDepth::Ansi256) {
                assert!(saw_header_bg, "expected header_bg in {:?}", palette.depth);
                assert!(
                    saw_selected_bg,
                    "expected selected_bg in {:?}",
                    palette.depth
                );
                assert!(saw_subtree_bg, "expected subtree_bg in {:?}", palette.depth);
                assert!(saw_error_bg, "expected error_bg in {:?}", palette.depth);

                // Now select the failing row and verify error_bg yields to selected_bg on that row.
                let fail_vis = app
                    .visible
                    .iter()
                    .position(|&i| app.rows[i].provider == "aws")
                    .expect("aws row visible");
                app.selected = fail_vis;
                app.selected_sub = None;
                terminal
                    .draw(|frame| render(frame, &mut app))
                    .expect("render selected failing row");
                let buf = terminal.backend().buffer();
                // Find the row with the selection marker `▶`
                let sel_y = (0..buf.area.height)
                    .find(|&y| buf[(0, y)].symbol() == "▶")
                    .expect("selected failing row y");
                assert_eq!(
                    buf[(0, sel_y)].bg,
                    palette.selected_bg.unwrap(),
                    "selected failing row must yield error_bg to selected_bg"
                );
            }
        }
    }

    #[test]
    fn from_resolved_handles_named_dark_light_partial_and_mono_without_dark_gray() {
        use libbeachcomber::theme::{
            ColorToken, PillToken, ThemeFg, ThemeMeta, ThemePills, ThemeSurface,
        };

        let monokai = ThemeSpec {
            meta: ThemeMeta {
                name: Some("monokai".into()),
                appearance: Some(Appearance::Dark),
                ..ThemeMeta::default()
            },
            fg: ThemeFg {
                text: Some(ColorToken::parse("#f8f8f2").unwrap()),
                muted: Some(ColorToken::parse("bright_black").unwrap()), // must never emit DarkGray!
                accent: Some(ColorToken::parse("#66d9ef").unwrap()),
                template: Some(ColorToken::parse("#ae81ff").unwrap()),
                active: Some(ColorToken::parse("#a6e22e").unwrap()),
                warn: Some(ColorToken::parse("#e6db74").unwrap()),
                error: Some(ColorToken::parse("#f92672").unwrap()),
                ..ThemeFg::default()
            },
            surface: ThemeSurface {
                header: Some(ColorToken::parse("#1e1f1c").unwrap()),
                selected: Some(ColorToken::parse("#49483e").unwrap()),
                ..ThemeSurface::default()
            },
            pill: ThemePills {
                live: Some(PillToken {
                    fg: Some(ColorToken::parse("#a6e22e").unwrap()),
                    bg: Some(ColorToken::parse("#2a351e").unwrap()),
                    bold: true,
                }),
                ..ThemePills::default()
            },
            ..ThemeSpec::default()
        };

        let light = ThemeSpec {
            meta: ThemeMeta {
                name: Some("catppuccin-latte".into()),
                appearance: Some(Appearance::Light),
                ..ThemeMeta::default()
            },
            fg: ThemeFg {
                accent: Some(ColorToken::parse("#1e66f5").unwrap()),
                error: Some(ColorToken::parse("#d20f39").unwrap()),
                ..ThemeFg::default()
            },
            surface: ThemeSurface {
                header: Some(ColorToken::parse("#e6e9ef").unwrap()),
                ..ThemeSurface::default()
            },
            ..ThemeSpec::default()
        };

        let partial = ThemeSpec {
            fg: ThemeFg {
                accent: Some(ColorToken::parse("#ff79c6").unwrap()),
                ..ThemeFg::default()
            },
            ..ThemeSpec::default()
        };

        // TrueColor Monokai
        let p_mono_tc = Palette::from_resolved(&ResolvedTheme::resolve(
            Some(&monokai),
            Depth::TrueColor,
            false,
            false,
            None,
        ));
        assert_eq!(p_mono_tc.depth, ColorDepth::TrueColor);
        assert_eq!(p_mono_tc.bg, TermBg::Dark);
        assert_eq!(p_mono_tc.accent().fg, Some(Color::Rgb(0x66, 0xd9, 0xef)));
        assert_eq!(
            p_mono_tc.facet("template").fg,
            Some(Color::Rgb(0xae, 0x81, 0xff))
        );
        assert_eq!(p_mono_tc.active().fg, Some(Color::Rgb(0xa6, 0xe2, 0x2e)));
        assert_eq!(p_mono_tc.error().fg, Some(Color::Rgb(0xf9, 0x26, 0x72)));
        assert_eq!(p_mono_tc.header_bg, Some(Color::Rgb(0x1e, 0x1f, 0x1c)));
        assert_eq!(p_mono_tc.selected_bg, Some(Color::Rgb(0x49, 0x48, 0x3e)));
        assert_eq!(p_mono_tc.pill_live.fg, Some(Color::Rgb(0xa6, 0xe2, 0x2e)));
        assert_eq!(p_mono_tc.pill_live.bg, Some(Color::Rgb(0x2a, 0x35, 0x1e)));
        assert!(p_mono_tc.dim().add_modifier.contains(Modifier::DIM));
        assert_no_dark_gray(&p_mono_tc);

        // Ansi256 & Ansi16 degradation of Monokai
        for depth in [Depth::Palette, Depth::Basic] {
            let p = Palette::from_resolved(&ResolvedTheme::resolve(
                Some(&monokai),
                depth,
                false,
                false,
                None,
            ));
            assert_no_dark_gray(&p);
        }

        // Light theme
        let p_light = Palette::from_resolved(&ResolvedTheme::resolve(
            Some(&light),
            Depth::TrueColor,
            false,
            false,
            None,
        ));
        assert_eq!(p_light.bg, TermBg::Light);
        assert_eq!(p_light.accent().fg, Some(Color::Rgb(0x1e, 0x66, 0xf5)));
        assert_eq!(p_light.header_bg, Some(Color::Rgb(0xe6, 0xe9, 0xef)));
        assert_no_dark_gray(&p_light);

        // Partial spec inherits derived/auto defaults without panicking
        let p_partial = Palette::from_resolved(&ResolvedTheme::resolve(
            Some(&partial),
            Depth::TrueColor,
            false,
            false,
            None,
        ));
        assert_eq!(p_partial.accent().fg, Some(Color::Rgb(0xff, 0x79, 0xc6)));
        assert_eq!(
            p_partial.value_flash().fg,
            Some(Color::Rgb(0xff, 0x79, 0xc6))
        );
        assert_no_dark_gray(&p_partial);

        // Mono mode strips all colours even with a rich ThemeSpec
        let p_mono = Palette::from_resolved(&ResolvedTheme::resolve(
            Some(&monokai),
            Depth::TrueColor,
            true,
            false,
            None,
        ));
        assert_eq!(p_mono.depth, ColorDepth::Mono);
        assert!(!p_mono.has_color());
        assert_eq!(p_mono.header_bg, None);
        assert_eq!(p_mono.selected_bg, None);
        assert_eq!(p_mono.subtree_bg, None);
        assert_eq!(p_mono.error_bg, None);
        for s in [
            p_mono.pill_live,
            p_mono.pill_paused,
            p_mono.pill_err,
            p_mono.pill_scope,
            p_mono.pill_filter,
            p_mono.title(),
            p_mono.facet("template"),
            p_mono.dim(),
            p_mono.warn(),
            p_mono.error(),
            p_mono.accent(),
            p_mono.active(),
            p_mono.decay_warn(),
            p_mono.value_flash(),
            p_mono.selected(),
            p_mono.table_header(),
        ] {
            assert_eq!(s.fg, None, "mono emitted fg");
            assert_eq!(s.bg, None, "mono emitted bg");
        }
    }

    #[test]
    fn precedence_no_color_cli_env_daemon_and_auto_fallback() {
        use serde_json::json;

        let monokai_row = CacheRow {
            provider: "_".into(),
            field: "themes.monokai".into(),
            value: json!({
                "meta": { "name": "monokai", "appearance": "dark" },
                "fg": { "accent": "#66d9ef", "error": "#f92672" }
            }),
            ..CacheRow::default()
        };
        let dracula_row = CacheRow {
            provider: "_".into(),
            field: "themes".into(),
            value: json!({
                "dracula": {
                    "meta": { "name": "dracula", "appearance": "dark" },
                    "fg": { "accent": "#bd93f9", "error": "#ff5555" }
                }
            }),
            ..CacheRow::default()
        };
        let daemon_active = CacheRow {
            provider: "_".into(),
            field: "theme".into(),
            value: json!("dracula"),
            ..CacheRow::default()
        };
        let rows = vec![monokai_row, dracula_row, daemon_active];
        let tc_caps = TerminalCaps {
            depth: ColorDepth::TrueColor,
            light_bg: false,
            osc_rgb: None,
            mono: false,
        };
        let mono_caps = TerminalCaps {
            depth: ColorDepth::Mono,
            light_bg: false,
            osc_rgb: None,
            mono: true,
        };

        // 1. NO_COLOR (mono_caps) always wins even over explicit --theme monokai.
        let cli_monokai =
            resolve_theme_override(Some(ThemeMode::Named("monokai".into())), Some("dracula"));
        assert_eq!(cli_monokai, Some(ThemeMode::Named("monokai".into())));
        let p = Palette::resolve_from_rows(mono_caps, cli_monokai.as_ref(), &rows, None);
        assert_eq!(p.depth, ColorDepth::Mono);
        assert!(!p.has_color());

        // 2. Explicit --theme wins over COMB_THEME and daemon _.theme.
        let p = Palette::resolve_from_rows(tc_caps, cli_monokai.as_ref(), &rows, None);
        assert_eq!(p.accent().fg, Some(Color::Rgb(0x66, 0xd9, 0xef)));

        // 3. COMB_THEME wins over daemon _.theme when --theme is omitted.
        let env_monokai = resolve_theme_override(None, Some("monokai"));
        assert_eq!(env_monokai, Some(ThemeMode::Named("monokai".into())));
        let p = Palette::resolve_from_rows(tc_caps, env_monokai.as_ref(), &rows, None);
        assert_eq!(p.accent().fg, Some(Color::Rgb(0x66, 0xd9, 0xef)));

        // 4. Empty COMB_THEME defers to daemon _.theme (dracula nested under `themes`).
        let no_override = resolve_theme_override(None, Some(""));
        assert_eq!(no_override, None);
        let p = Palette::resolve_from_rows(tc_caps, no_override.as_ref(), &rows, None);
        assert_eq!(p.accent().fg, Some(Color::Rgb(0xbd, 0x93, 0xf9)));

        // 5. Missing theme / offline daemon falls back cleanly to "auto".
        let p_offline = Palette::resolve_from_rows(tc_caps, cli_monokai.as_ref(), &[], None);
        assert_eq!(p_offline, Palette::truecolor(TermBg::Dark, None));

        // 6. Theme overrides (`_.theme_overrides`) layer cleanly on top of base theme.
        let mut with_override = rows.clone();
        with_override.push(CacheRow {
            provider: "_".into(),
            field: "theme_overrides".into(),
            value: json!({ "fg": { "error": "#112233" } }),
            ..CacheRow::default()
        });
        let p_over = Palette::resolve_from_rows(tc_caps, None, &with_override, None);
        assert_eq!(p_over.accent().fg, Some(Color::Rgb(0xbd, 0x93, 0xf9)));
        assert_eq!(p_over.error().fg, Some(Color::Rgb(0x11, 0x22, 0x33)));
    }
}

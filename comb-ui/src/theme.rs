//! Adaptive terminal colour palette for `comb-ui` (`combtop`).
//!
//! Detects terminal colour depth (`TrueColor`, `Ansi256`, `Ansi16`, `Mono`) and
//! background polarity (via OSC 11 terminal query with `COLORFGBG` fallback and
//! `--theme` override), blends subtle background tints against the detected
//! terminal RGB when TrueColor + OSC 11 are available, and degrades gracefully
//! across all four tiers without ever emitting `Color::DarkGray`.

use clap::ValueEnum;
use ratatui::style::{Color, Modifier, Style};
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

/// User-selectable `--theme` CLI override.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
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
}

const TRUECOLOR_ENV_HINTS: [&str; 5] = [
    "ITERM_SESSION_ID",
    "KITTY_WINDOW_ID",
    "WEZTERM_PANE",
    "GHOSTTY_RESOURCES_DIR",
    "WT_SESSION",
];

impl ColorDepth {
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
    Color::Rgb(mix(base.0, tint.0), mix(base.1, tint.1), mix(base.2, tint.2))
}

/// Semantic terminal colour palette covering all four colour capability tiers.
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
    pub pill_err: Style,
    pub pill_scope: Style,
    pub pill_filter: Style,
}

impl Default for Palette {
    fn default() -> Self {
        Self::truecolor(TermBg::Dark, None)
    }
}

impl Palette {
    /// Detect and construct a `Palette` for the current terminal environment.
    ///
    /// - `mode`: `--theme` CLI flag (`Auto`, `Dark`, `Light`, `Ansi`, `Mono`).
    /// - `color_enabled`: resolved from `--color`, `NO_COLOR`, `CLICOLOR_FORCE`, and TTY.
    /// - `force_color`: `true` when `--color always` or `CLICOLOR_FORCE` forces colour.
    /// - `is_tty`: whether stdout (and stdin for OSC 11) is a terminal.
    pub fn detect(mode: ThemeMode, color_enabled: bool, force_color: bool, is_tty: bool) -> Self {
        if !color_enabled || mode == ThemeMode::Mono {
            return Self::mono();
        }
        if mode == ThemeMode::Ansi {
            return Self::ansi16();
        }

        let depth = ColorDepth::detect_with(|k| std::env::var(k).ok(), force_color);
        let effective_depth = if depth == ColorDepth::Mono && force_color {
            ColorDepth::Ansi16
        } else {
            depth
        };

        let osc_rgb = if mode == ThemeMode::Auto
            && is_tty
            && matches!(effective_depth, ColorDepth::TrueColor | ColorDepth::Ansi256)
        {
            query_osc11_bg(OSC11_TIMEOUT)
        } else {
            None
        };

        let colorfgbg = std::env::var("COLORFGBG").ok();
        Self::resolve(mode, effective_depth, osc_rgb, colorfgbg.as_deref())
    }

    /// Pure deterministic palette resolution from explicit inputs (ideal for tests).
    pub fn resolve(
        mode: ThemeMode,
        depth: ColorDepth,
        osc_rgb: Option<(u8, u8, u8)>,
        colorfgbg: Option<&str>,
    ) -> Self {
        match mode {
            ThemeMode::Mono => return Self::mono(),
            ThemeMode::Ansi => return Self::ansi16(),
            ThemeMode::Dark => return Self::for_depth_and_bg(depth, TermBg::Dark, None),
            ThemeMode::Light => return Self::for_depth_and_bg(depth, TermBg::Light, None),
            ThemeMode::Auto => {}
        }

        match depth {
            ColorDepth::Mono => Self::mono(),
            ColorDepth::Ansi16 => Self::ansi16(),
            ColorDepth::Ansi256 | ColorDepth::TrueColor => {
                if let Some(rgb) = osc_rgb {
                    let bg = if is_light_rgb(rgb.0, rgb.1, rgb.2) {
                        TermBg::Light
                    } else {
                        TermBg::Dark
                    };
                    Self::for_depth_and_bg(depth, bg, Some(rgb))
                } else {
                    let bg = colorfgbg.and_then(parse_colorfgbg).unwrap_or(TermBg::Dark);
                    Self::for_depth_and_bg(depth, bg, None)
                }
            }
        }
    }

    fn for_depth_and_bg(depth: ColorDepth, bg: TermBg, detected_rgb: Option<(u8, u8, u8)>) -> Self {
        match depth {
            ColorDepth::Mono => Self::mono(),
            ColorDepth::Ansi16 => Self::ansi16(),
            ColorDepth::Ansi256 => Self::ansi256(bg),
            ColorDepth::TrueColor => Self::truecolor(bg, detected_rgb),
        }
    }

    /// TrueColor palette with subtle tints blended against `detected_rgb` (or a
    /// tuned dark/light baseline when OSC 11 is unavailable).
    pub fn truecolor(bg: TermBg, detected_rgb: Option<(u8, u8, u8)>) -> Self {
        match bg {
            TermBg::Dark => {
                let base = detected_rgb.unwrap_or((22, 25, 34));
                Self {
                    depth: ColorDepth::TrueColor,
                    bg: TermBg::Dark,
                    header_bg: Some(blend_rgb(base, (140, 160, 200), 0.12)),
                    selected_bg: Some(blend_rgb(base, (90, 150, 235), 0.28)),
                    subtree_bg: Some(blend_rgb(base, (140, 160, 200), 0.06)),
                    error_bg: Some(blend_rgb(base, (220, 60, 60), 0.14)),
                    pill_live: Style::default()
                        .fg(Color::Green)
                        .bg(blend_rgb(base, (46, 204, 113), 0.20))
                        .add_modifier(Modifier::BOLD),
                    pill_paused: Style::default()
                        .fg(Color::Yellow)
                        .bg(blend_rgb(base, (241, 196, 15), 0.20))
                        .add_modifier(Modifier::BOLD),
                    pill_err: Style::default()
                        .fg(Color::LightRed)
                        .bg(blend_rgb(base, (231, 76, 60), 0.24))
                        .add_modifier(Modifier::BOLD),
                    pill_scope: Style::default()
                        .fg(Color::Cyan)
                        .bg(blend_rgb(base, (52, 172, 224), 0.18))
                        .add_modifier(Modifier::BOLD),
                    pill_filter: Style::default().bg(blend_rgb(base, (160, 175, 205), 0.16)),
                }
            }
            TermBg::Light => {
                let base = detected_rgb.unwrap_or((246, 247, 249));
                Self {
                    depth: ColorDepth::TrueColor,
                    bg: TermBg::Light,
                    header_bg: Some(blend_rgb(base, (30, 50, 80), 0.08)),
                    selected_bg: Some(blend_rgb(base, (40, 110, 210), 0.22)),
                    subtree_bg: Some(blend_rgb(base, (40, 60, 90), 0.04)),
                    error_bg: Some(blend_rgb(base, (210, 45, 45), 0.12)),
                    pill_live: Style::default()
                        .fg(Color::Green)
                        .bg(blend_rgb(base, (34, 150, 80), 0.16))
                        .add_modifier(Modifier::BOLD),
                    pill_paused: Style::default()
                        .fg(Color::Yellow)
                        .bg(blend_rgb(base, (190, 135, 10), 0.18))
                        .add_modifier(Modifier::BOLD),
                    pill_err: Style::default()
                        .fg(Color::Red)
                        .bg(blend_rgb(base, (205, 45, 45), 0.18))
                        .add_modifier(Modifier::BOLD),
                    pill_scope: Style::default()
                        .fg(Color::Cyan)
                        .bg(blend_rgb(base, (25, 125, 180), 0.14))
                        .add_modifier(Modifier::BOLD),
                    pill_filter: Style::default().bg(blend_rgb(base, (60, 80, 110), 0.12)),
                }
            }
        }
    }

    /// 256-colour palette using xterm-256 grayscale and 6×6×6 cube indices.
    pub fn ansi256(bg: TermBg) -> Self {
        match bg {
            TermBg::Dark => Self {
                depth: ColorDepth::Ansi256,
                bg: TermBg::Dark,
                header_bg: Some(Color::Indexed(236)),
                selected_bg: Some(Color::Indexed(24)),
                subtree_bg: Some(Color::Indexed(234)),
                error_bg: Some(Color::Indexed(52)),
                pill_live: Style::default()
                    .fg(Color::Green)
                    .bg(Color::Indexed(22))
                    .add_modifier(Modifier::BOLD),
                pill_paused: Style::default()
                    .fg(Color::Yellow)
                    .bg(Color::Indexed(58))
                    .add_modifier(Modifier::BOLD),
                pill_err: Style::default()
                    .fg(Color::LightRed)
                    .bg(Color::Indexed(52))
                    .add_modifier(Modifier::BOLD),
                pill_scope: Style::default()
                    .fg(Color::Cyan)
                    .bg(Color::Indexed(23))
                    .add_modifier(Modifier::BOLD),
                pill_filter: Style::default().bg(Color::Indexed(237)),
            },
            TermBg::Light => Self {
                depth: ColorDepth::Ansi256,
                bg: TermBg::Light,
                header_bg: Some(Color::Indexed(254)),
                selected_bg: Some(Color::Indexed(153)),
                subtree_bg: Some(Color::Indexed(255)),
                error_bg: Some(Color::Indexed(224)),
                pill_live: Style::default()
                    .fg(Color::Green)
                    .bg(Color::Indexed(194))
                    .add_modifier(Modifier::BOLD),
                pill_paused: Style::default()
                    .fg(Color::Yellow)
                    .bg(Color::Indexed(229))
                    .add_modifier(Modifier::BOLD),
                pill_err: Style::default()
                    .fg(Color::Red)
                    .bg(Color::Indexed(224))
                    .add_modifier(Modifier::BOLD),
                pill_scope: Style::default()
                    .fg(Color::Cyan)
                    .bg(Color::Indexed(195))
                    .add_modifier(Modifier::BOLD),
                pill_filter: Style::default().bg(Color::Indexed(253)),
            },
        }
    }

    /// 16-colour ANSI palette using safe minimal backgrounds and `REVERSED`.
    pub fn ansi16() -> Self {
        Self {
            depth: ColorDepth::Ansi16,
            bg: TermBg::Dark,
            header_bg: None,
            selected_bg: None,
            subtree_bg: None,
            error_bg: None,
            pill_live: Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::REVERSED | Modifier::BOLD),
            pill_paused: Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::REVERSED | Modifier::BOLD),
            pill_err: Style::default()
                .fg(Color::Red)
                .add_modifier(Modifier::REVERSED | Modifier::BOLD),
            pill_scope: Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
            pill_filter: Style::default().add_modifier(Modifier::UNDERLINED),
        }
    }

    /// Monochrome palette (`NO_COLOR` / `--theme mono`): modifiers only, zero colours.
    pub fn mono() -> Self {
        Self {
            depth: ColorDepth::Mono,
            bg: TermBg::Dark,
            header_bg: None,
            selected_bg: None,
            subtree_bg: None,
            error_bg: None,
            pill_live: Style::default().add_modifier(Modifier::BOLD),
            pill_paused: Style::default().add_modifier(Modifier::BOLD),
            pill_err: Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD),
            pill_scope: Style::default().add_modifier(Modifier::BOLD),
            pill_filter: Style::default().add_modifier(Modifier::UNDERLINED),
        }
    }

    /// Whether this palette emits any ANSI colours.
    pub fn has_color(&self) -> bool {
        self.depth != ColorDepth::Mono
    }

    pub fn bold(&self) -> Style {
        Style::default().add_modifier(Modifier::BOLD)
    }

    pub fn dim(&self) -> Style {
        Style::default().add_modifier(Modifier::DIM)
    }

    pub fn facet(&self, facet: &str) -> Style {
        if !self.has_color() {
            return self.bold();
        }
        if facet == "template" {
            Style::default().fg(Color::Magenta)
        } else {
            Style::default().fg(Color::Cyan)
        }
    }

    pub fn title(&self) -> Style {
        if self.has_color() {
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            self.bold()
        }
    }

    pub fn header_style(&self) -> Style {
        match self.header_bg {
            Some(bg) => Style::default().bg(bg),
            None => Style::default(),
        }
    }

    pub fn warn(&self) -> Style {
        if self.has_color() {
            Style::default().fg(Color::Yellow)
        } else {
            Style::default()
        }
    }

    pub fn error(&self) -> Style {
        if self.has_color() {
            Style::default().fg(Color::Red)
        } else {
            Style::default()
        }
    }

    pub fn accent(&self) -> Style {
        if self.has_color() {
            Style::default().fg(Color::Cyan)
        } else {
            Style::default()
        }
    }

    pub fn active(&self) -> Style {
        if self.has_color() {
            match self.bg {
                TermBg::Dark => Style::default().fg(Color::LightGreen),
                TermBg::Light => Style::default().fg(Color::Green),
            }
        } else {
            Style::default()
        }
    }

    pub fn decay_warn(&self) -> Style {
        if self.has_color() {
            match self.bg {
                TermBg::Dark => Style::default().fg(Color::LightYellow),
                TermBg::Light => Style::default().fg(Color::Yellow),
            }
        } else {
            Style::default()
        }
    }

    pub fn value_flash(&self) -> Style {
        if self.has_color() {
            let fg = match self.bg {
                TermBg::Dark => Color::LightCyan,
                TermBg::Light => Color::Cyan,
            };
            Style::default().fg(fg).add_modifier(Modifier::BOLD)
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
            ColorDepth::detect_with(env_map(&[("NO_COLOR", "1"), ("COLORTERM", "truecolor")]), false),
            ColorDepth::Mono
        );
        // Empty NO_COLOR is ignored per no-color.org spec.
        assert_eq!(
            ColorDepth::detect_with(env_map(&[("NO_COLOR", ""), ("COLORTERM", "truecolor")]), false),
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
        assert_eq!(parse_osc11_response(b"\x1b]11;rgb:zzzz/0000/0000\x07"), None);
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
            app.palette = palette;
            app.color = palette.has_color();
            app.apply_snapshot(Snapshot {
                rows: vec![ok_row.clone(), failing_row.clone()],
                ..Snapshot::default()
            });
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
}

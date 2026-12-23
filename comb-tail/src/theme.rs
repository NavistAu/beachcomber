//! Passive `_` theme loading, `libbeachcomber::theme::ResolvedTheme` adapter,
//! and OSC 11 terminal background detection (mirroring `comb-ui/src/theme.rs`).

use crate::entry::LogLevel;
use libbeachcomber::term::Depth;
pub use libbeachcomber::theme::{Appearance, ResolvedColor, ResolvedTheme, ThemeSpec};
use libbeachcomber::theme::{ResolvedPill, is_reserved_theme_name};
use libbeachcomber::{Client, ClientConfig};
use ratatui::style::{Color, Modifier, Style};
use std::path::Path;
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

impl ColorDepth {
    pub fn to_term_depth(self) -> Depth {
        match self {
            Self::TrueColor => Depth::TrueColor,
            Self::Ansi256 => Depth::Palette,
            Self::Ansi16 | Self::Mono => Depth::Basic,
        }
    }

    pub fn detect_from_env() -> Self {
        Self::detect_with(|k| std::env::var(k).ok(), false)
    }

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

const TRUECOLOR_ENV_HINTS: [&str; 5] = [
    "ITERM_SESSION_ID",
    "KITTY_WINDOW_ID",
    "WEZTERM_PANE",
    "GHOSTTY_RESOURCES_DIR",
    "WT_SESSION",
];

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
    #[default]
    Auto,
    Dark,
    Light,
    Ansi,
    Mono,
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
/// re-resolution on daemon `_` events never re-queries the terminal.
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

/// Determine whether an RGB colour is light using Rec. 709 relative luminance.
pub fn is_light_rgb(r: u8, g: u8, b: u8) -> bool {
    libbeachcomber::theme::is_light_rgb(r, g, b)
}

/// Parse a `COLORFGBG` environment value (e.g. `"15;0"`, `"0;15"`).
pub fn parse_colorfgbg(value: &str) -> Option<TermBg> {
    let bg_str = value.rsplit(';').next()?.trim();
    let bg: u16 = bg_str.parse().ok()?;
    if bg < 7 || bg == 8 {
        Some(TermBg::Dark)
    } else {
        Some(TermBg::Light)
    }
}

/// Parse an OSC 11 response payload containing `rgb:RRRR/GGGG/BBBB` (or 1/2/3-digit hex).
pub fn parse_osc11_response(bytes: &[u8]) -> Option<(u8, u8, u8)> {
    let s = std::str::from_utf8(bytes).ok()?;
    let lower = s.to_ascii_lowercase();
    let search_from = lower.find("]11;").map(|i| i + 4).unwrap_or(0);
    let tail = &lower[search_from..];
    let rgb_pos = tail.find("rgb:")?;
    let after_rgb = &tail[rgb_pos + 4..];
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
        // SAFETY: `pfd` points to one valid `pollfd` struct.
        let rc = unsafe { libc::poll(&mut pfd, 1, wait_ms) };
        if rc < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }
        if rc == 0 || (pfd.revents & libc::POLLIN) == 0 {
            break;
        }

        // SAFETY: `buf` is valid writable storage of length `buf.len()`.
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

/// Resolved theme shared by pretty streaming output (`ResolvedTheme`) and the
/// interactive TUI (`ratatui::style::Style` accessors).
///
/// Guarantees `Color::DarkGray` is never emitted and `Mono` emits zero colours.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailTheme {
    pub resolved: ResolvedTheme,
    pub depth: ColorDepth,
    pub bg: TermBg,

    pub header_bg: Option<Color>,
    pub selected_bg: Option<Color>,
    pub subtree_bg: Option<Color>,
    pub error_bg: Option<Color>,

    pub pill_live: Style,
    pub pill_paused: Style,
    pub pill_warn: Style,
    pub pill_err: Style,
    pub pill_scope: Style,
    pub pill_filter: Style,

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

impl Default for TailTheme {
    fn default() -> Self {
        Self::from_resolved(ResolvedTheme::resolve(
            None,
            Depth::TrueColor,
            false,
            false,
            None,
        ))
    }
}

impl TailTheme {
    pub fn from_resolved(resolved: ResolvedTheme) -> Self {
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
            pill_warn: resolved_pill_to_style(resolved.pill.warn, mono),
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
            resolved,
        }
    }

    pub fn mono() -> Self {
        Self::from_resolved(ResolvedTheme::resolve(
            None,
            Depth::Basic,
            true,
            false,
            None,
        ))
    }

    /// Resolve a [`TailTheme`] from cached [`TerminalCaps`], optional CLI/`COMB_THEME`
    /// override, and the JSON object returned by a passive `get("_", cwd)` read.
    pub fn resolve_from_self_value(
        caps: TerminalCaps,
        mode_override: Option<&ThemeMode>,
        self_val: Option<&serde_json::Value>,
    ) -> Self {
        if caps.mono || caps.depth == ColorDepth::Mono {
            return Self::mono();
        }

        let effective_mode = match mode_override {
            Some(m) => m.clone(),
            None => self_val
                .and_then(|v| v.get("theme"))
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .and_then(|s| s.parse::<ThemeMode>().ok())
                .unwrap_or(ThemeMode::Auto),
        };

        let overrides = self_val.and_then(|v| {
            v.get("theme_overrides")
                .or_else(|| v.get("palette"))
                .and_then(|spec| serde_json::from_value::<ThemeSpec>(spec.clone()).ok())
        });

        let depth = caps.depth.to_term_depth();
        match effective_mode {
            ThemeMode::Mono => Self::mono(),
            ThemeMode::Ansi => Self::from_resolved(ResolvedTheme::resolve(
                overrides.as_ref(),
                Depth::Basic,
                false,
                caps.light_bg,
                None,
            )),
            ThemeMode::Dark => Self::from_resolved(ResolvedTheme::resolve(
                overrides.as_ref(),
                depth,
                false,
                false,
                None,
            )),
            ThemeMode::Light => Self::from_resolved(ResolvedTheme::resolve(
                overrides.as_ref(),
                depth,
                false,
                true,
                None,
            )),
            ThemeMode::Auto => Self::from_resolved(ResolvedTheme::resolve(
                overrides.as_ref(),
                depth,
                false,
                caps.light_bg,
                caps.osc_rgb,
            )),
            ThemeMode::Named(ref name) => {
                let named_spec = self_val.and_then(|v| extract_named_theme_spec(v, name));
                let combined = named_spec.map(|base| match &overrides {
                    Some(over) => base.apply_overrides(over),
                    None => base,
                });
                let effective = combined.as_ref().or(overrides.as_ref());
                Self::from_resolved(ResolvedTheme::resolve(
                    effective,
                    depth,
                    false,
                    caps.light_bg,
                    caps.osc_rgb,
                ))
            }
        }
    }

    pub fn appearance(&self) -> Appearance {
        self.resolved.appearance
    }

    pub fn has_color(&self) -> bool {
        !self.resolved.mono && self.depth != ColorDepth::Mono
    }

    pub fn bold(&self) -> Style {
        Style::default().add_modifier(Modifier::BOLD)
    }

    pub fn dim(&self) -> Style {
        self.fg_muted
    }

    pub fn fg_text(&self) -> Style {
        self.fg_text
    }

    pub fn fg_muted(&self) -> Style {
        self.fg_muted
    }

    pub fn fg_accent(&self) -> Style {
        self.fg_accent
    }

    pub fn fg_product(&self) -> Style {
        self.fg_product
    }

    pub fn fg_facet(&self) -> Style {
        self.fg_facet
    }

    pub fn fg_template(&self) -> Style {
        self.fg_template
    }

    pub fn fg_active(&self) -> Style {
        self.fg_active
    }

    pub fn fg_warn(&self) -> Style {
        self.fg_warn
    }

    pub fn fg_error(&self) -> Style {
        self.fg_error
    }

    pub fn fg_tainted(&self) -> Style {
        self.fg_tainted
    }

    pub fn log_style(&self, level: LogLevel) -> Style {
        let color = match level {
            LogLevel::Error => self.resolved.log.error,
            LogLevel::Warn => self.resolved.log.warn,
            LogLevel::Info => self.resolved.log.info,
            LogLevel::Debug => self.resolved.log.debug,
            LogLevel::Trace => self.resolved.fg.muted,
        };
        resolved_color_to_fg(color, self.resolved.mono)
    }

    pub fn header_style(&self) -> Style {
        let mut s = self.fg_text;
        if let Some(bg) = self.header_bg {
            s = s.bg(bg);
        }
        s
    }

    pub fn selected(&self) -> Style {
        match self.selected_bg {
            Some(bg) => Style::default().bg(bg).add_modifier(Modifier::BOLD),
            None if self.has_color() => {
                Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
            }
            None => Style::default().add_modifier(Modifier::REVERSED),
        }
    }
}

fn extract_named_theme_spec(self_val: &serde_json::Value, name: &str) -> Option<ThemeSpec> {
    let target = name.trim().to_ascii_lowercase();
    if target.is_empty() || is_reserved_theme_name(&target) {
        return None;
    }
    let themes = self_val.get("themes")?.as_object()?;
    let val = themes.get(&target).or_else(|| {
        themes
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(&target))
            .map(|(_, v)| v)
    })?;
    serde_json::from_value::<ThemeSpec>(val.clone()).ok()
}

/// Passively fetch `_` (`auto_start: false`, `passive: true`) from `socket` for `cwd`
/// and resolve a [`TailTheme`]. Silently falls back to compiled `"auto"` if the daemon
/// is offline or does not support passive reads.
pub fn load_passive_theme(
    socket: &Path,
    cwd: Option<&str>,
    caps: TerminalCaps,
    mode_override: Option<&ThemeMode>,
) -> TailTheme {
    if caps.mono || caps.depth == ColorDepth::Mono || matches!(mode_override, Some(ThemeMode::Mono))
    {
        return TailTheme::mono();
    }

    let client = Client::with_config(ClientConfig {
        timeout: Duration::from_millis(250),
        auto_start: false,
        exec: false,
    })
    .with_connect_timeout(Duration::ZERO)
    .with_socket_path(socket.to_path_buf());

    let self_val = client.session().ok().and_then(|mut session| {
        session.set_passive(true);
        session.get("_", cwd).ok().flatten()
    });

    TailTheme::resolve_from_self_value(caps, mode_override, self_val.as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;

    #[test]
    fn passive_theme_resolves_named_overrides_and_never_emits_dark_gray() {
        let self_val = json!({
            "theme": "custom",
            "themes": {
                "custom": {
                    "meta": { "name": "custom", "appearance": "dark" },
                    "fg": {
                        "muted": "bright_black",
                        "accent": "#66d9ef",
                        "tainted": "#ff5555"
                    }
                }
            },
            "theme_overrides": {
                "fg": { "accent": "#ae81ff" }
            }
        });
        let theme =
            TailTheme::resolve_from_self_value(TerminalCaps::default(), None, Some(&self_val));
        assert_eq!(theme.fg_accent().fg, Some(Color::Rgb(0xae, 0x81, 0xff)));
        assert_eq!(theme.fg_tainted().fg, Some(Color::Rgb(0xff, 0x55, 0x55)));
        assert_ne!(theme.fg_muted().fg, Some(Color::DarkGray));
        assert!(theme.fg_muted().add_modifier.contains(Modifier::DIM));

        // Mono strips all colors even when daemon supplies a rich theme.
        let mono = TailTheme::resolve_from_self_value(
            TerminalCaps {
                depth: ColorDepth::Mono,
                mono: true,
                ..Default::default()
            },
            None,
            Some(&self_val),
        );
        assert!(!mono.has_color());
        assert_eq!(mono.fg_accent().fg, None);
        assert_eq!(mono.fg_tainted().fg, None);
    }

    #[test]
    fn load_passive_theme_sends_passive_true_and_never_autostarts_daemon() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.sock");
        let fallback = load_passive_theme(&missing, None, TerminalCaps::default(), None);
        assert!(!missing.exists(), "must never auto-start daemon");
        assert!(fallback.has_color());

        let sock_path = dir.path().join("theme.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();
        let srv = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut writer = stream;
            let mut saw_passive = false;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 {
                    break;
                }
                let req: serde_json::Value = serde_json::from_str(&line).unwrap();
                match req.get("op").and_then(|v| v.as_str()) {
                    Some("hello") => {
                        writeln!(
                            writer,
                            r#"{{"ok":true,"data":{{"protocol_version":"2.4","daemon_version":"0.14.0"}}}}"#
                        )
                        .unwrap();
                    }
                    Some("get") => {
                        saw_passive = req.get("passive").and_then(|v| v.as_bool()) == Some(true)
                            && req.get("key").and_then(|v| v.as_str()) == Some("_");
                        writeln!(
                            writer,
                            r#"{{"ok":true,"data":{{"theme":"light"}},"age_ms":0}}"#
                        )
                        .unwrap();
                    }
                    _ => break,
                }
                writer.flush().unwrap();
            }
            saw_passive
        });

        let loaded = load_passive_theme(&sock_path, Some("/tmp"), TerminalCaps::default(), None);
        let saw_passive = srv.join().unwrap();
        assert!(saw_passive, "theme read must send passive: true for `_`");
        assert_eq!(loaded.appearance(), Appearance::Light);
    }
}

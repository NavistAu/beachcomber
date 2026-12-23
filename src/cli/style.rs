//! How comb's own output looks, decided once per run: whether it is
//! coloured, and which glyphs it draws with.
//!
//! The global `--color` wins over `NO_COLOR`, which counts only when it is
//! set to something (an empty `NO_COLOR` is unset, as no-color.org has it).
//! `main` writes the flag into the environment before anything runs, so the
//! template filters (`fg`, `bg`, `bold`, `dim`), which read `NO_COLOR` from
//! the render's environment, and every `_.exec()` child see the same choice.
//! A table is coloured only on a terminal unless `--color always` says so; a
//! template filter is not, since a prompt reads it through a pipe.

use std::ffi::OsStr;

/// `--color`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum ColorChoice {
    /// Colour on a terminal, unless `NO_COLOR` is set
    #[default]
    Auto,
    /// Colour, whatever `NO_COLOR` says
    Always,
    /// No colour
    Never,
}

impl ColorChoice {
    /// Settle `NO_COLOR` in the process environment to match the flag, so
    /// everything that reads it agrees. Call before any thread starts.
    pub fn apply_to_env(self) {
        match self {
            ColorChoice::Auto => {}
            // SAFETY: `main` calls this first, while the process has one thread.
            ColorChoice::Always => unsafe { std::env::remove_var("NO_COLOR") },
            ColorChoice::Never => unsafe { std::env::set_var("NO_COLOR", "1") },
        }
    }
}

/// Whether a `NO_COLOR` value turns colour off: any value but the empty one.
pub fn no_color(value: Option<&OsStr>) -> bool {
    value.is_some_and(|v| !v.is_empty())
}

/// The glyphs a table, tree or legend is drawn with.
#[derive(Debug, PartialEq, Eq)]
pub struct Glyphs {
    /// An Active entry.
    pub star: &'static str,
    /// A failing entry.
    pub warn: &'static str,
    /// AGE × polls.
    pub times: &'static str,
    /// An entry that watches its files while it is Active.
    pub dot: &'static str,
    /// A value rendered here.
    pub rendered: &'static str,
    /// A value whose text was sanitised.
    pub tainted: &'static str,
    /// A tree branch with more below it, and the last one.
    pub branch: &'static str,
    pub last_branch: &'static str,
    /// The bar that carries a tree down past a branch with more below it.
    pub pipe: &'static str,
    /// A log line's mark: it belongs to the row above, and is no layer.
    pub line: &'static str,
    pub ellipsis: &'static str,
    /// The dash of a sentence, and of a cell with nothing in it.
    pub dash: &'static str,
}

pub const UNICODE: Glyphs = Glyphs {
    star: "\u{2605}",
    warn: "\u{26a0}",
    times: "\u{00d7}",
    dot: "\u{2219}",
    rendered: "\u{25b8}",
    tainted: "\u{203c}",
    branch: "\u{251c}\u{2500}",
    last_branch: "\u{2514}\u{2500}",
    pipe: "\u{2502}",
    line: "\u{2506}",
    ellipsis: "\u{2026}",
    dash: "\u{2014}",
};

pub const ASCII: Glyphs = Glyphs {
    star: "*",
    warn: "!",
    times: "x",
    dot: "-",
    rendered: ">",
    tainted: "!!",
    branch: "|-",
    last_branch: "`-",
    pipe: "|",
    line: ":",
    ellipsis: "...",
    dash: "-",
};

impl Glyphs {
    pub fn of(ascii: bool) -> &'static Glyphs {
        if ascii { &ASCII } else { &UNICODE }
    }
}

/// Colour and glyphs for one run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Style {
    pub color: bool,
    pub ascii: bool,
}

impl Style {
    /// `choice` decides, then `NO_COLOR`, then whether stdout is a terminal.
    ///
    /// `auto` deliberately has no environment-based escape hatch for pipes. An
    /// earlier revision promoted `auto` to colour when `WATCH_INTERVAL` was set,
    /// on the belief that `watch(1)` exports it. It does not — procps-ng *reads*
    /// `WATCH_INTERVAL` to pick its own default interval and never passes it to
    /// the child. The promotion therefore never fired under `watch`, and when a
    /// user did export the variable for its documented purpose it fired at the
    /// worst time: plain `watch` (no `-c`) does not interpret SGR, so the table
    /// filled with literal escape text. Live viewers should ask for colour
    /// explicitly: `watch -c 'comb status --color=always'`.
    pub fn new(choice: ColorChoice, no_color: bool, is_tty: bool, ascii: bool) -> Style {
        let color = match choice {
            ColorChoice::Always => true,
            ColorChoice::Never => false,
            ColorChoice::Auto => !no_color && is_tty,
        };
        Style { color, ascii }
    }

    /// The style of this run, from its flags and its environment.
    pub fn detect(choice: ColorChoice, ascii: bool) -> Style {
        Style::new(
            choice,
            no_color(std::env::var_os("NO_COLOR").as_deref()),
            crate::cli::stdout_is_terminal(),
            ascii,
        )
    }

    /// The glyphs a `text` tree is drawn with.
    pub fn tree(self) -> libbeachcomber::render::Tree {
        let g = self.glyphs();
        libbeachcomber::render::Tree {
            branch: g.branch,
            last: g.last_branch,
            pipe: g.pipe,
        }
    }

    pub fn glyphs(self) -> &'static Glyphs {
        Glyphs::of(self.ascii)
    }

    /// `text` with its dashes drawn in this style: `check` relays the
    /// daemon's own sentences beside its own, so they are redrawn here, at
    /// the edge, rather than each where it is written.
    pub fn dashes(self, text: &str) -> std::borrow::Cow<'_, str> {
        if self.ascii {
            text.replace(UNICODE.dash, ASCII.dash).into()
        } else {
            text.into()
        }
    }
}

/// Timeout for passive theme resolution from the daemon so CLI startup never stalls.
const THEME_FETCH_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(150);

/// Built-in CLI `"auto"` theme reproducing `comb status`'s ANSI-16 foregrounds,
/// WCAG-AAA 256-colour log levels, and 256-colour grayscale zebra stripe.
pub fn cli_auto_theme(light_bg: bool) -> libbeachcomber::theme::ResolvedTheme {
    use libbeachcomber::term::Depth;
    use libbeachcomber::theme::{ResolvedColor, ResolvedTheme};

    let mut theme = ResolvedTheme::resolve(None, Depth::Palette, false, light_bg, None);
    theme.fg.active = ResolvedColor::Ansi(10); // bright_green
    theme.fg.tainted = ResolvedColor::Ansi(3); // yellow
    theme.json.string = ResolvedColor::Ansi(10); // bright_green
    theme.surface.stripe = Some(ResolvedColor::Index(if light_bg { 254 } else { 234 }));
    theme
}

/// Resolve the active [`libbeachcomber::theme::ResolvedTheme`] for `comb` CLI.
///
/// Precedence:
/// 1. `color_enabled == false` (`--color never` or `NO_COLOR` without `--color always`) -> `Mono`
/// 2. `cli_theme` (`--theme` > `COMB_THEME`)
/// 3. Passive, bounded daemon lookup of `_.theme` (evaluating `_:template.theme` if present),
///    `_.themes.<active>`, and `_.theme_overrides` (`auto_start: false`, short timeout)
/// 4. Compiled `"auto"` fallback
pub fn resolve_cli_theme(
    cli_theme: Option<&str>,
    color_enabled: bool,
    socket_path: Option<&std::path::Path>,
    cwd: Option<&str>,
) -> libbeachcomber::theme::ResolvedTheme {
    use libbeachcomber::term::Depth;
    use libbeachcomber::theme::{ResolvedTheme, ThemeSpec};

    let light_bg = crate::cli::status_format::ansi::light_background();
    if !color_enabled {
        return ResolvedTheme::resolve(None, Depth::Basic, true, light_bg, None);
    }

    let env = crate::cli::shell_env();
    let depth = Depth::of(libbeachcomber::env::Vars::vars(&env));

    let explicit = cli_theme
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);

    // Fast paths for explicit mono / ansi selectors (zero IPC).
    if explicit.as_deref() == Some("mono") {
        return ResolvedTheme::resolve(None, depth, true, light_bg, None);
    }
    if explicit.as_deref() == Some("ansi") {
        return ResolvedTheme::resolve(None, Depth::Basic, false, light_bg, None);
    }

    // Passive, bounded lookup on the daemon (never auto-starts, never stalls).
    let mut daemon_active: Option<String> = None;
    let mut daemon_spec: Option<ThemeSpec> = None;
    let mut daemon_overrides: Option<ThemeSpec> = None;

    if let Some(socket) = socket_path {
        let cfg = libbeachcomber::ClientConfig {
            timeout: THEME_FETCH_TIMEOUT,
            auto_start: false,
            ..libbeachcomber::ClientConfig::default()
        };
        if let Ok(mut session) = libbeachcomber::Client::with_config(cfg)
            .with_socket_path(socket.to_path_buf())
            .with_connect_timeout(THEME_FETCH_TIMEOUT)
            .session()
        {
            let dir = cwd.unwrap_or("");
            if explicit.is_none() {
                let mut inputs = crate::cli::inputs(
                    dir,
                    &env,
                    libbeachcomber::resolve::Slot::Cwd,
                    false,
                    libbeachcomber::Wait::For(std::time::Duration::from_millis(100)),
                );
                inputs.passive = true;
                if let Ok(traced) =
                    libbeachcomber::resolve::resolve_traced("_.theme", &inputs, &mut session)
                    && let Some(name) = traced.value.as_ref().and_then(|v| v.as_str())
                {
                    let trimmed = name.trim();
                    if !trimmed.is_empty() {
                        daemon_active = Some(trimmed.to_ascii_lowercase());
                    }
                }
            }

            let active_selector = explicit
                .as_deref()
                .or(daemon_active.as_deref())
                .unwrap_or("auto");

            // Fetch `[theme]` token overrides (if any), scoped to `cwd`.
            let path_opt = (!dir.is_empty()).then_some(dir);
            if let Ok(Some(val)) = session.get("_.theme_overrides", path_opt) {
                daemon_overrides = serde_json::from_value::<ThemeSpec>(val).ok();
            }

            // Fetch named theme spec if active selector is not a built-in keyword.
            if !libbeachcomber::theme::is_reserved_theme_name(active_selector) {
                let key = format!("_.themes.{active_selector}");
                if let Ok(Some(val)) = session.get(&key, None) {
                    daemon_spec = serde_json::from_value::<ThemeSpec>(val).ok();
                }
            }
        }
    }

    let active = explicit
        .as_deref()
        .or(daemon_active.as_deref())
        .unwrap_or("auto");

    resolve_from_parts(
        active,
        daemon_spec.as_ref(),
        daemon_overrides.as_ref(),
        depth,
        light_bg,
    )
}

/// Pure helper resolving the final [`libbeachcomber::theme::ResolvedTheme`]
/// from selector name, optional loaded spec, optional `[theme]` overrides,
/// terminal depth, and background polarity.
pub fn resolve_from_parts(
    active: &str,
    spec: Option<&libbeachcomber::theme::ThemeSpec>,
    overrides: Option<&libbeachcomber::theme::ThemeSpec>,
    depth: libbeachcomber::term::Depth,
    light_bg: bool,
) -> libbeachcomber::theme::ResolvedTheme {
    use libbeachcomber::term::Depth;
    use libbeachcomber::theme::ResolvedTheme;

    match active {
        "mono" => ResolvedTheme::resolve(None, depth, true, light_bg, None),
        "ansi" => ResolvedTheme::resolve(overrides, Depth::Basic, false, light_bg, None),
        "dark" => match overrides {
            Some(ov) => ResolvedTheme::resolve(Some(ov), depth, false, false, None),
            None => cli_auto_theme(false),
        },
        "light" => match overrides {
            Some(ov) => ResolvedTheme::resolve(Some(ov), depth, false, true, None),
            None => cli_auto_theme(true),
        },
        "auto" => match overrides {
            Some(ov) => ResolvedTheme::resolve(Some(ov), depth, false, light_bg, None),
            None => cli_auto_theme(light_bg),
        },
        _ => match (spec, overrides) {
            (Some(base), Some(ov)) => {
                let effective = base.apply_overrides(ov);
                ResolvedTheme::resolve(Some(&effective), depth, false, light_bg, None)
            }
            (Some(base), None) => ResolvedTheme::resolve(Some(base), depth, false, light_bg, None),
            (None, Some(ov)) => ResolvedTheme::resolve(Some(ov), depth, false, light_bg, None),
            (None, None) => cli_auto_theme(light_bg),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flag_decides_then_no_color_then_the_terminal() {
        let color = |choice, no_color, tty| Style::new(choice, no_color, tty, false).color;
        assert!(color(ColorChoice::Always, true, false));
        assert!(!color(ColorChoice::Never, false, true));
        assert!(color(ColorChoice::Auto, false, true));
        assert!(!color(ColorChoice::Auto, true, true));
        // A pipe with no explicit --color: no colour. There is no
        // environment escape hatch — `watch(1)` never exported
        // WATCH_INTERVAL, it reads it.
        assert!(!color(ColorChoice::Auto, false, false));
    }

    #[test]
    fn an_empty_no_color_is_unset() {
        assert!(!no_color(None));
        assert!(!no_color(Some(OsStr::new(""))));
        assert!(no_color(Some(OsStr::new("1"))));
        assert!(no_color(Some(OsStr::new("0"))));
    }

    #[test]
    fn color_disabled_always_forces_mono_even_with_explicit_theme() {
        let resolved = resolve_cli_theme(Some("monokai"), false, None, None);
        assert!(resolved.mono);
        assert_eq!(resolved.surface.stripe, None);
    }

    #[test]
    fn named_theme_resolves_rgb_and_overrides_layer_cleanly() {
        use libbeachcomber::term::{Colour, Depth};
        use libbeachcomber::theme::{ColorToken, ResolvedColor, ThemeSpec};

        let mut base = ThemeSpec::default();
        base.fg.active = Some(ColorToken::Color(Colour::Rgb(0xa6, 0xe2, 0x2e)));
        base.surface.stripe = Some(ColorToken::Color(Colour::Rgb(0x27, 0x28, 0x22)));

        let mut ov = ThemeSpec::default();
        ov.fg.error = Some(ColorToken::Color(Colour::Rgb(0xff, 0x00, 0x55)));

        let resolved = resolve_from_parts("monokai", Some(&base), Some(&ov), Depth::TrueColor, false);
        assert!(!resolved.mono);
        assert_eq!(resolved.fg.active, ResolvedColor::Rgb(0xa6, 0xe2, 0x2e));
        assert_eq!(resolved.fg.error, ResolvedColor::Rgb(0xff, 0x00, 0x55));
        assert_eq!(
            resolved.surface.stripe,
            Some(ResolvedColor::Rgb(0x27, 0x28, 0x22))
        );
    }
}

//! What comb tells the user when something goes wrong: one form for every
//! command, on stderr, the form clap's own usage errors take.
//!
//! - `error: <who>: <why>` — `who` names what the error is about: a key,
//!   `daemon`, a flag, the current directory.
//! - `error: <why>` — for a message that already names its subject, as a
//!   resolver error does (`git.bad: template compile error: …`).
//! - `warning: <why>` — a diagnostic that does not fail the command.

use crate::cli::style::{ColorChoice, Style};
use libbeachcomber::CombError;
use libbeachcomber::resolve::ResolveError;
use libbeachcomber::term::Depth;
use libbeachcomber::theme::ResolvedTheme;
use libbeachcomber::watch::WatchError;
use std::fmt::Display;
use std::sync::RwLock;

/// Colour enablement and resolved theme for CLI diagnostics emitted on stderr.
#[derive(Clone, Debug)]
pub struct ReportStyle {
    pub color: bool,
    pub theme: ResolvedTheme,
}

impl ReportStyle {
    /// Construct a diagnostic style; a `mono` theme always disables colour.
    pub fn new(color: bool, theme: ResolvedTheme) -> Self {
        Self {
            color: color && !theme.mono,
            theme,
        }
    }

    /// Decide stderr colour from `--color`, `NO_COLOR`, stderr TTY status, and
    /// an already-resolved theme.
    pub fn detect(
        choice: ColorChoice,
        no_color: bool,
        stderr_is_tty: bool,
        theme: ResolvedTheme,
    ) -> Self {
        let color = Style::new(choice, no_color, stderr_is_tty, false).color;
        Self::new(color, theme)
    }

    /// Safe fallback when [`init`] has not been called (e.g. unit tests or
    /// pre-parse usage errors): stderr TTY + `NO_COLOR` + compiled `"auto"`
    /// theme, with zero IPC.
    pub fn detect_default() -> Self {
        let no_color = crate::cli::style::no_color(std::env::var_os("NO_COLOR").as_deref());
        let color = !no_color && crate::cli::stderr_is_terminal();
        let light_bg = crate::cli::status_format::ansi::light_background();
        let theme = if color {
            crate::cli::style::cli_auto_theme(light_bg)
        } else {
            ResolvedTheme::resolve(None, Depth::Basic, true, light_bg, None)
        };
        Self::new(color, theme)
    }

    /// Styled `error:` prefix (`theme.log.error`, bold) or plain `"error:"`.
    pub fn error_prefix(&self) -> String {
        if !self.color || self.theme.mono {
            "error:".to_string()
        } else {
            self.theme.log.error.wrap_fg_bold("error:")
        }
    }

    /// Styled `warning:` prefix (`theme.log.warn`, bold) or plain `"warning:"`.
    pub fn warning_prefix(&self) -> String {
        if !self.color || self.theme.mono {
            "warning:".to_string()
        } else {
            self.theme.log.warn.wrap_fg_bold("warning:")
        }
    }

    /// Format `error: <who>: <why>`.
    pub fn format_error(&self, who: &str, why: impl Display) -> String {
        format!("{} {who}: {why}", self.error_prefix())
    }

    /// Format `error: <message>`.
    pub fn format_error_named(&self, message: impl Display) -> String {
        format!("{} {message}", self.error_prefix())
    }

    /// Format `warning: <why>`.
    pub fn format_warning(&self, why: impl Display) -> String {
        format!("{} {why}", self.warning_prefix())
    }
}

static REPORT_STYLE: RwLock<Option<ReportStyle>> = RwLock::new(None);

/// Initialise the process-wide stderr diagnostic style from `--color`,
/// `NO_COLOR`, stderr TTY detection, and `--theme` / `COMB_THEME`.
///
/// Zero-IPC: never spawns or connects to the daemon on diagnostic paths.
pub fn init(choice: ColorChoice, cli_theme: Option<&str>) {
    let no_color = crate::cli::style::no_color(std::env::var_os("NO_COLOR").as_deref());
    let stderr_color =
        Style::new(choice, no_color, crate::cli::stderr_is_terminal(), false).color;
    let theme = crate::cli::style::resolve_cli_theme(cli_theme, stderr_color, None, None);
    set_style(ReportStyle::new(stderr_color, theme));
}

/// Replace the active process-wide [`ReportStyle`].
pub fn set_style(style: ReportStyle) {
    *REPORT_STYLE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(style);
}

/// Update the active theme for stderr diagnostics (for example once a command
/// has resolved a named theme from the daemon) while preserving stderr colour
/// enablement.
pub fn set_theme(theme: ResolvedTheme) {
    let mut guard = REPORT_STYLE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match guard.as_mut() {
        Some(style) => {
            style.color = style.color && !theme.mono;
            style.theme = theme;
        }
        None => {
            let mut style = ReportStyle::detect_default();
            style.color = style.color && !theme.mono;
            style.theme = theme;
            *guard = Some(style);
        }
    }
}

fn current_style() -> ReportStyle {
    REPORT_STYLE
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .unwrap_or_else(ReportStyle::detect_default)
}

/// `error: <who>: <why>`.
pub fn error(who: &str, why: impl Display) {
    eprintln!("{}", current_style().format_error(who, why));
}

/// `error: <message>`, for a message that names its own subject.
pub fn error_named(message: impl Display) {
    eprintln!("{}", current_style().format_error_named(message));
}

/// `warning: <why>`.
pub fn warning(why: impl Display) {
    eprintln!("{}", current_style().format_warning(why));
}

/// The daemon could not be started.
pub fn daemon_start(e: impl Display) {
    error("daemon", format_args!("could not start: {e}"));
}

/// The daemon could not be reached once started.
pub fn daemon_unreachable(e: impl Display) {
    error("daemon", e);
}

/// A resolution of `key` failed. A failure to reach the daemon, or the
/// daemon's refusal of the key, is about `key`; any other failure already
/// names the field it is about. Said as a person reads it ([`humane`]).
pub fn resolve_error(key: &str, e: &ResolveError) {
    eprint!("{}", resolve_text(key, e, None));
}

/// [`resolve_error`] for `comb get`: a failure of the value's own lines also points at
/// `comb get <key> -v`, unless the read was verbose already.
pub fn get_error(key: &str, e: &ResolveError, verbose: bool) {
    let again = match e {
        ResolveError::Fetch(_) => None,
        _ if verbose => None,
        _ => Some(format!("comb get {key} -v")),
    };
    eprint!("{}", resolve_text(key, e, again));
}

fn resolve_text(key: &str, e: &ResolveError, again: Option<String>) -> String {
    let message = match e {
        ResolveError::Fetch(fetch) => format!("{key}: {fetch}"),
        named => named.to_string(),
    };
    let style = current_style();
    humane_with_style(&message, again, &style)
}

/// An error as a person reads it: `error: <message>` with the engine's phase labels
/// (`expression eval error:`, `template render error:`) left out, then, indented, each
/// command that helps beside what it does: `comb trust <file>` for a file that is not
/// trusted, and `again` (a verbose read) when given. Commands are bold on a terminal.
pub fn humane(message: &str, again: Option<String>, color: bool) -> String {
    let style = if color {
        let light_bg = crate::cli::status_format::ansi::light_background();
        ReportStyle::new(true, crate::cli::style::cli_auto_theme(light_bg))
    } else {
        ReportStyle::new(
            false,
            ResolvedTheme::resolve(None, Depth::Basic, true, false, None),
        )
    };
    humane_with_style(message, again, &style)
}

fn humane_with_style(message: &str, again: Option<String>, style: &ReportStyle) -> String {
    let mut text = message.to_string();
    for (label, said) in [
        ("expression eval error: ", ""),
        ("template render error: ", ""),
        ("expression compile error: ", "does not compile: "),
        ("template compile error: ", "does not compile: "),
    ] {
        text = text.replace(label, said);
    }
    let mut hints: Vec<(String, &str)> = Vec::new();
    if let Some(file) = untrusted_file(&text) {
        hints.push((format!("comb trust {file}"), "review and approve it"));
    }
    if let Some(again) = again {
        hints.push((again, "see how this value was read"));
    }
    let mut out = format!("{}\n", style.format_error_named(&text));
    let width = hints
        .iter()
        .map(|(c, _)| libbeachcomber::term::width(c))
        .max()
        .unwrap_or(0);
    for (command, what) in hints {
        let pad = " ".repeat(width - libbeachcomber::term::width(&command));
        let command = crate::cli::status_format::ansi::wrap(
            &command,
            crate::cli::status_format::ansi::Color::Bold,
            style.color,
        );
        out.push_str(&format!("  {command}{pad}    {what}\n"));
    }
    out
}

/// The file in `<…>: <file> is not trusted`, the refusal of an acting call.
fn untrusted_file(text: &str) -> Option<&str> {
    let end = text.find(" is not trusted")?;
    let head = &text[..end];
    let start = head.rfind(": ").map_or(0, |at| at + 2);
    Some(&head[start..]).filter(|f| !f.is_empty() && !f.contains(' '))
}

/// A watch on `key` failed: a resolution as [`resolve_error`] reports one,
/// the daemon's refusal of `key` in its words alone, as a `get`'s is, and
/// anything else about `key`.
pub fn watch_error(key: &str, e: &WatchError) {
    match e {
        WatchError::Resolve(resolve) => resolve_error(key, resolve),
        WatchError::Transport(CombError::ServerError(refusal)) => error(key, refusal),
        other => error(key, other),
    }
}

/// `comb: <what>` — something comb did on its own that the user should know
/// of, as restarting an older daemon.
pub fn note(what: impl Display) {
    eprintln!("comb: {what}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use libbeachcomber::term::Colour;
    use libbeachcomber::theme::{ColorToken, ThemeSpec};

    #[test]
    fn an_untrusted_refusal_reads_as_a_person_reads_it() {
        let got = humane(
            "prompt.version: expression eval error: exec() is off: ~/ws/shop/.comb.toml is not \
             trusted",
            Some("comb get prompt.version -v".into()),
            false,
        );
        assert_eq!(
            got,
            "error: prompt.version: exec() is off: ~/ws/shop/.comb.toml is not trusted\n\
             \x20 comb trust ~/ws/shop/.comb.toml    review and approve it\n\
             \x20 comb get prompt.version -v         see how this value was read\n"
        );
    }

    #[test]
    fn a_compile_error_says_so_without_the_engine_label() {
        let got = humane("p.f: template compile error: unexpected end", None, false);
        assert_eq!(got, "error: p.f: does not compile: unexpected end\n");
    }

    #[test]
    fn plain_output_when_color_off_non_tty_no_color_or_mono() {
        let auto_dark = crate::cli::style::cli_auto_theme(false);
        let mono = ResolvedTheme::resolve(None, Depth::TrueColor, true, false, None);

        let cases = [
            // --color never on a TTY
            ReportStyle::detect(ColorChoice::Never, false, true, auto_dark.clone()),
            // --color auto on non-TTY stderr
            ReportStyle::detect(ColorChoice::Auto, false, false, auto_dark.clone()),
            // --color auto with NO_COLOR on a TTY
            ReportStyle::detect(ColorChoice::Auto, true, true, auto_dark),
            // Mono theme even with --color always
            ReportStyle::detect(ColorChoice::Always, false, true, mono),
        ];

        for style in cases {
            assert!(!style.color);
            assert_eq!(style.warning_prefix(), "warning:");
            assert_eq!(style.error_prefix(), "error:");
            assert_eq!(style.format_warning("stale cache"), "warning: stale cache");
            assert_eq!(
                style.format_error("daemon", "connection refused"),
                "error: daemon: connection refused"
            );
            assert_eq!(
                style.format_error_named("bad flag"),
                "error: bad flag"
            );
        }
    }

    #[test]
    fn colored_prefixes_use_auto_theme_log_tokens_bold() {
        let dark = ReportStyle::detect(
            ColorChoice::Auto,
            false,
            true,
            crate::cli::style::cli_auto_theme(false),
        );
        assert!(dark.color);
        assert_eq!(dark.warning_prefix(), "\x1b[1;38;5;228mwarning:\x1b[0m");
        assert_eq!(dark.error_prefix(), "\x1b[1;38;5;210merror:\x1b[0m");
        assert_eq!(
            dark.format_warning("using fallback"),
            "\x1b[1;38;5;228mwarning:\x1b[0m using fallback"
        );
        assert_eq!(
            dark.format_error("daemon", "unreachable"),
            "\x1b[1;38;5;210merror:\x1b[0m daemon: unreachable"
        );

        let light = ReportStyle::detect(
            ColorChoice::Always,
            true,
            false,
            crate::cli::style::cli_auto_theme(true),
        );
        assert!(light.color);
        assert_eq!(light.warning_prefix(), "\x1b[1;38;5;90mwarning:\x1b[0m");
        assert_eq!(light.error_prefix(), "\x1b[1;38;5;124merror:\x1b[0m");
    }

    #[test]
    fn colored_prefixes_use_named_theme_rgb_tokens_bold() {
        let mut monokai = ThemeSpec::default();
        monokai.log.warn = Some(ColorToken::Color(Colour::Rgb(0xe6, 0xdb, 0x74)));
        monokai.log.error = Some(ColorToken::Color(Colour::Rgb(0xf9, 0x26, 0x72)));

        let resolved = crate::cli::style::resolve_from_parts(
            "monokai",
            Some(&monokai),
            None,
            Depth::TrueColor,
            false,
        );
        let style = ReportStyle::detect(ColorChoice::Always, false, false, resolved);

        assert_eq!(
            style.warning_prefix(),
            "\x1b[1;38;2;230;219;116mwarning:\x1b[0m"
        );
        assert_eq!(
            style.error_prefix(),
            "\x1b[1;38;2;249;38;114merror:\x1b[0m"
        );
        assert_eq!(
            style.format_warning("deprecated key"),
            "\x1b[1;38;2;230;219;116mwarning:\x1b[0m deprecated key"
        );
        assert_eq!(
            style.format_error("git.branch", "not a repo"),
            "\x1b[1;38;2;249;38;114merror:\x1b[0m git.branch: not a repo"
        );
        // Never emits DarkGray (ANSI 90)
        assert!(!style.warning_prefix().contains(";90m"));
        assert!(!style.error_prefix().contains(";90m"));
    }

    #[test]
    fn humane_styles_error_prefix_and_commands_when_color_enabled() {
        let style = ReportStyle::detect(
            ColorChoice::Always,
            false,
            false,
            crate::cli::style::cli_auto_theme(false),
        );
        let got = humane_with_style(
            "p.f: template compile error: unexpected end",
            Some("comb get p.f -v".into()),
            &style,
        );
        assert_eq!(
            got,
            "\x1b[1;38;5;210merror:\x1b[0m p.f: does not compile: unexpected end\n\
             \x20 \x1b[1mcomb get p.f -v\x1b[0m    see how this value was read\n"
        );
    }
}

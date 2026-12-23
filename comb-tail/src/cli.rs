//! CLI argument definitions and forwarded environment variable resolution.

use crate::entry::LogLevel;
use crate::log_parse::parse_rfc3339_ms;
use clap::{Parser, ValueEnum};
use std::path::PathBuf;

/// Color output mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub enum ColorChoice {
    #[default]
    Auto,
    Always,
    Never,
}

/// Chronological log and state-change tailer for the beachcomber daemon.
#[derive(Debug, Clone, Default, Parser)]
#[command(
    name = "comb-tail",
    version,
    about = "Chronological log and state-change tailer for the beachcomber daemon"
)]
pub struct Args {
    /// Optional scope filter(s): `<key>`, `<path>`, or `<key>@<path>` (OR-ed).
    #[arg(value_name = "SCOPE")]
    pub scopes: Vec<String>,

    /// Stay attached and stream live entries (off by default, like Unix tail).
    #[arg(short = 'f', long = "follow")]
    pub follow: bool,

    /// Launch fullscreen interactive TUI (implies --follow).
    #[arg(long = "ui")]
    pub ui: bool,

    /// Number of matching timeline entries to display initially.
    #[arg(short = 'n', long = "lines", value_name = "N")]
    pub lines: Option<usize>,

    /// Maximum bytes to scan backward in daemon.log during initial backfill.
    #[arg(long = "max-scan-bytes", value_name = "BYTES")]
    pub max_scan_bytes: Option<u64>,

    /// Maximum entries retained in the TUI scrollback buffer.
    #[arg(long = "max-tui-entries", value_name = "N")]
    pub max_tui_entries: Option<usize>,

    /// Restrict output to daemon log entries only.
    #[arg(long = "logs", conflicts_with = "events")]
    pub logs: bool,

    /// Restrict output to daemon state/lifecycle/stats events only.
    #[arg(long = "events", conflicts_with = "logs")]
    pub events: bool,

    /// Minimum log level to display (error, warn, info, debug, trace).
    #[arg(long = "level", value_enum, value_name = "LEVEL")]
    pub level: Option<LogLevel>,

    /// Only include entries at or after this duration ago (e.g. 5m, 1h) or RFC 3339 timestamp.
    #[arg(long = "since", value_name = "DURATION|TIMESTAMP")]
    pub since: Option<String>,

    /// Include filter predicate (repeatable, e.g. provider=git, kind=write).
    #[arg(short = 'i', long = "include", value_name = "KEY=VALUE")]
    pub include: Vec<String>,

    /// Exclude filter predicate (repeatable, e.g. kind=log, provider=git).
    #[arg(short = 'x', long = "exclude", value_name = "KEY=VALUE")]
    pub exclude: Vec<String>,

    /// Disable default noise filters (show provider=_ and kind=stats).
    #[arg(short = 'a', long = "all")]
    pub all: bool,

    /// Hide global daemon logs when one or more <scope> arguments are given.
    #[arg(long = "no-global-logs")]
    pub no_global_logs: bool,

    /// Emit normalized flattened NDJSON (one object per TailEntry).
    #[arg(long = "json")]
    pub json: bool,

    /// Color theme name or mode (auto, dark, light, ansi, mono, or named theme).
    #[arg(long = "theme", value_name = "THEME")]
    pub theme: Option<String>,

    /// Color output mode: auto (respects NO_COLOR / CLICOLOR_FORCE), always, or never.
    #[arg(short = 'c', long = "color", value_enum)]
    pub color: Option<ColorChoice>,

    /// Use ASCII fallback glyphs only.
    #[arg(long = "ascii")]
    pub ascii: bool,

    /// Override daemon Unix socket path.
    #[arg(long = "socket", value_name = "PATH")]
    pub socket: Option<PathBuf>,

    /// Override daemon.log file path.
    #[arg(long = "log-file", value_name = "PATH")]
    pub log_file: Option<PathBuf>,
}

fn non_empty_env(env: &dyn Fn(&str) -> Option<String>, key: &str) -> Option<String> {
    env(key).filter(|v| !v.is_empty())
}

fn truthy_env(env: &dyn Fn(&str) -> Option<String>, key: &str) -> bool {
    non_empty_env(env, key)
        .is_some_and(|v| !matches!(v.to_ascii_lowercase().as_str(), "0" | "false" | "no"))
}

impl Args {
    /// Resolve daemon socket path: `--socket` > `BEACHCOMBER_SOCKET` > `COMB_SOCKET` > default.
    pub fn resolve_socket(&self) -> PathBuf {
        self.resolve_socket_with(&|k| std::env::var(k).ok())
    }

    /// Resolve daemon socket path using a custom environment lookup.
    pub fn resolve_socket_with(&self, env: &dyn Fn(&str) -> Option<String>) -> PathBuf {
        if let Some(p) = &self.socket {
            return p.clone();
        }
        if let Some(p) =
            non_empty_env(env, "BEACHCOMBER_SOCKET").or_else(|| non_empty_env(env, "COMB_SOCKET"))
        {
            return PathBuf::from(p);
        }
        libbeachcomber::socket::default_path()
    }

    /// Resolve daemon log file path: `--log-file` > `COMB_TAIL_LOG_FILE` > default.
    pub fn resolve_log_file(&self) -> PathBuf {
        self.resolve_log_file_with(&|k| std::env::var(k).ok())
    }

    /// Resolve daemon log file path using a custom environment lookup.
    pub fn resolve_log_file_with(&self, env: &dyn Fn(&str) -> Option<String>) -> PathBuf {
        if let Some(p) = &self.log_file {
            return p.clone();
        }
        if let Some(p) = non_empty_env(env, "COMB_TAIL_LOG_FILE") {
            return PathBuf::from(p);
        }
        libbeachcomber::spawn::log_path()
    }

    /// Resolve ASCII mode: `--ascii` || `BEACHCOMBER_ASCII` || `COMB_ASCII`.
    pub fn resolve_ascii(&self) -> bool {
        self.resolve_ascii_with(&|k| std::env::var(k).ok())
    }

    /// Resolve ASCII mode using a custom environment lookup.
    pub fn resolve_ascii_with(&self, env: &dyn Fn(&str) -> Option<String>) -> bool {
        self.ascii || truthy_env(env, "BEACHCOMBER_ASCII") || truthy_env(env, "COMB_ASCII")
    }

    /// Resolve the effective [`ColorChoice`] from `--color` and `COMB_COLOR`.
    pub fn resolve_color_choice(&self) -> ColorChoice {
        self.resolve_color_choice_with(&|k| std::env::var(k).ok())
    }

    /// Resolve the effective [`ColorChoice`] using a custom environment lookup.
    pub fn resolve_color_choice_with(&self, env: &dyn Fn(&str) -> Option<String>) -> ColorChoice {
        self.color.unwrap_or_else(|| {
            match non_empty_env(env, "COMB_COLOR")
                .as_deref()
                .map(str::to_ascii_lowercase)
                .as_deref()
            {
                Some("always") => ColorChoice::Always,
                Some("never") => ColorChoice::Never,
                _ => ColorChoice::Auto,
            }
        })
    }

    /// Resolve whether ANSI color should be enabled.
    pub fn resolve_color(&self, is_tty: bool) -> bool {
        self.resolve_color_with(is_tty, &|k| std::env::var(k).ok())
    }

    /// Resolve whether ANSI color should be enabled using a custom environment lookup.
    pub fn resolve_color_with(&self, is_tty: bool, env: &dyn Fn(&str) -> Option<String>) -> bool {
        match self.resolve_color_choice_with(env) {
            ColorChoice::Always => true,
            ColorChoice::Never => false,
            ColorChoice::Auto => {
                if non_empty_env(env, "NO_COLOR").is_some() {
                    return false;
                }
                if non_empty_env(env, "CLICOLOR_FORCE").is_some_and(|v| v != "0") {
                    return true;
                }
                is_tty
            }
        }
    }

    /// Resolve whether `NO_COLOR` should be ignored when detecting terminal color depth.
    pub fn resolve_force_color(&self) -> bool {
        self.resolve_force_color_with(&|k| std::env::var(k).ok())
    }

    /// Resolve whether `NO_COLOR` should be ignored using a custom environment lookup.
    pub fn resolve_force_color_with(&self, env: &dyn Fn(&str) -> Option<String>) -> bool {
        match self.resolve_color_choice_with(env) {
            ColorChoice::Always => true,
            ColorChoice::Never => false,
            ColorChoice::Auto => non_empty_env(env, "CLICOLOR_FORCE").is_some_and(|v| v != "0"),
        }
    }

    /// Resolve theme override: `--theme` > `COMB_THEME`.
    pub fn resolve_theme(&self) -> Option<String> {
        self.resolve_theme_with(&|k| std::env::var(k).ok())
    }

    /// Resolve theme override using a custom environment lookup.
    pub fn resolve_theme_with(&self, env: &dyn Fn(&str) -> Option<String>) -> Option<String> {
        self.theme
            .clone()
            .filter(|s| !s.is_empty())
            .or_else(|| non_empty_env(env, "COMB_THEME"))
    }
}

/// Parse a `--since` value as either a relative duration (`5m`, `1h30m`, `30s`)
/// subtracted from `now_ms`, or an absolute RFC 3339 timestamp.
pub fn parse_since(raw: &str, now_ms: u64) -> Result<u64, String> {
    let trimmed = raw.trim();
    if let Some(dur) = libbeachcomber::duration::parse(trimmed) {
        let ms = u64::try_from(dur.as_millis()).unwrap_or(u64::MAX);
        return Ok(now_ms.saturating_sub(ms));
    }
    if let Some(ts) = parse_rfc3339_ms(trimmed) {
        return Ok(ts);
    }
    Err(format!(
        "invalid --since `{raw}`: expected a duration ({}) or RFC 3339 timestamp",
        libbeachcomber::duration::GRAMMAR
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env_map(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |k: &str| map.get(k).cloned()
    }

    #[test]
    fn env_forwarding_precedence_and_color_resolution() {
        let args = Args::default();
        let env = env_map(&[
            ("BEACHCOMBER_SOCKET", "/tmp/bc.sock"),
            ("COMB_SOCKET", "/tmp/comb.sock"),
            ("BEACHCOMBER_ASCII", "1"),
            ("COMB_THEME", "monokai"),
            ("NO_COLOR", "1"),
            ("CLICOLOR_FORCE", "1"),
            ("COMB_TAIL_LOG_FILE", "/tmp/custom.log"),
        ]);

        assert_eq!(
            args.resolve_socket_with(&env),
            PathBuf::from("/tmp/bc.sock")
        );
        assert_eq!(
            args.resolve_log_file_with(&env),
            PathBuf::from("/tmp/custom.log")
        );
        assert!(args.resolve_ascii_with(&env));
        assert_eq!(args.resolve_theme_with(&env).as_deref(), Some("monokai"));
        // NO_COLOR beats CLICOLOR_FORCE in Auto mode.
        assert!(!args.resolve_color_with(true, &env));

        // Explicit CLI flags beat env vars.
        let cli_args = Args {
            socket: Some(PathBuf::from("/tmp/flag.sock")),
            color: Some(ColorChoice::Always),
            theme: Some("dark".into()),
            ..Default::default()
        };
        assert_eq!(
            cli_args.resolve_socket_with(&env),
            PathBuf::from("/tmp/flag.sock")
        );
        assert!(cli_args.resolve_color_with(false, &env));
        assert!(cli_args.resolve_force_color_with(&env));
        assert_eq!(cli_args.resolve_theme_with(&env).as_deref(), Some("dark"));

        // COMB_COLOR=always overrides NO_COLOR=1 for both color enablement and force_color.
        let comb_always_env = env_map(&[("COMB_COLOR", "always"), ("NO_COLOR", "1")]);
        assert!(args.resolve_color_with(false, &comb_always_env));
        assert!(args.resolve_force_color_with(&comb_always_env));
        assert_eq!(
            args.resolve_color_choice_with(&comb_always_env),
            ColorChoice::Always
        );

        let comb_never_env = env_map(&[("COMB_COLOR", "never"), ("CLICOLOR_FORCE", "1")]);
        assert!(!args.resolve_color_with(true, &comb_never_env));
        assert!(!args.resolve_force_color_with(&comb_never_env));
    }

    #[test]
    fn parse_since_handles_durations_and_timestamps() {
        assert_eq!(parse_since("5m", 1_000_000).unwrap(), 700_000);
        assert_eq!(
            parse_since("1970-01-01T00:00:05Z", 1_000_000).unwrap(),
            5_000
        );
        assert!(parse_since("yesterday", 1_000_000).is_err());
    }
}

//! `comb-tail` binary entrypoint: CLI -> `TailConfig` -> passive theme -> streaming mode or `--ui` stub.

use clap::Parser;
use comb_tail::cli::{Args, ColorChoice};
use comb_tail::config::load_tail_config;
use comb_tail::filter::FilterSet;
use comb_tail::stream::{FormatOptions, format_entry_json, format_entry_pretty};
use comb_tail::theme::{TerminalCaps, ThemeMode, load_passive_theme, resolve_theme_override};
use comb_tail::worker::{
    ConnectionState, DEFAULT_POLL_INTERVAL, DEFAULT_RECONNECT_INITIAL, DEFAULT_RECONNECT_MAX,
    WorkerConfig, WorkerEvent, spawn_worker,
};
use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn emit_entry(
    out: &mut impl Write,
    entry: &comb_tail::entry::TailEntry,
    json: bool,
    fmt_opts: &FormatOptions,
) -> io::Result<()> {
    let line = if json {
        format_entry_json(entry)
    } else {
        format_entry_pretty(entry, fmt_opts)
    };
    writeln!(out, "{line}")
}

fn main() -> ExitCode {
    let args = Args::parse();
    let cfg = load_tail_config(&args);
    let filter = match FilterSet::from_args_and_config(&args, &cfg, now_ms()) {
        Ok(f) => f,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::from(2);
        }
    };

    let cwd = std::env::current_dir()
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    let home = std::env::var("HOME").ok();
    let is_tty = io::stdout().is_terminal();
    let color_enabled = !args.json && args.resolve_color(is_tty);
    let force_color = !args.json
        && (matches!(args.color, Some(ColorChoice::Always))
            || std::env::var("CLICOLOR_FORCE").is_ok_and(|v| !v.is_empty() && v != "0"));
    let ascii = args.resolve_ascii();

    let cli_or_env_theme = args
        .resolve_theme()
        .and_then(|s| s.parse::<ThemeMode>().ok());
    let theme_override = resolve_theme_override(cli_or_env_theme, None);
    let theme_caps = TerminalCaps::detect(
        theme_override.as_ref(),
        color_enabled,
        force_color,
        is_tty && !args.json,
    );
    let initial_theme = load_passive_theme(
        &cfg.socket,
        cwd.as_deref(),
        theme_caps,
        theme_override.as_ref(),
    );

    if args.ui {
        eprintln!("error: --ui interactive mode is not yet implemented");
        return ExitCode::from(1);
    }

    let width = if is_tty && !args.json {
        crossterm::terminal::size()
            .ok()
            .map(|(w, _)| usize::from(w))
    } else {
        None
    };

    let worker_cfg = WorkerConfig {
        socket: cfg.socket,
        log_file: cfg.log_file,
        cwd,
        lines: cfg.lines,
        max_scan_bytes: cfg.max_scan_bytes,
        filter,
        follow: args.follow,
        theme_caps,
        theme_override,
        poll_interval: DEFAULT_POLL_INTERVAL,
        reconnect_initial: DEFAULT_RECONNECT_INITIAL,
        reconnect_max: DEFAULT_RECONNECT_MAX,
    };

    let mut fmt_opts = FormatOptions {
        theme: initial_theme,
        ascii,
        width,
        home,
    };

    let (rx, handle) = spawn_worker(worker_cfg);
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    let mut last_state: Option<ConnectionState> = None;

    while let Ok(event) = rx.recv() {
        match event {
            WorkerEvent::Snapshot(entries) => {
                for entry in &entries {
                    if let Err(err) = emit_entry(&mut out, entry, args.json, &fmt_opts) {
                        if err.kind() == io::ErrorKind::BrokenPipe {
                            handle.join();
                            return ExitCode::SUCCESS;
                        }
                        eprintln!("error: write failed: {err}");
                        handle.join();
                        return ExitCode::FAILURE;
                    }
                }
                if let Err(err) = out.flush() {
                    if err.kind() == io::ErrorKind::BrokenPipe {
                        handle.join();
                        return ExitCode::SUCCESS;
                    }
                    eprintln!("error: flush failed: {err}");
                    handle.join();
                    return ExitCode::FAILURE;
                }
            }
            WorkerEvent::Entry(entry) => {
                let res =
                    emit_entry(&mut out, &entry, args.json, &fmt_opts).and_then(|()| out.flush());
                if let Err(err) = res {
                    if err.kind() == io::ErrorKind::BrokenPipe {
                        handle.join();
                        return ExitCode::SUCCESS;
                    }
                    eprintln!("error: write failed: {err}");
                    handle.join();
                    return ExitCode::FAILURE;
                }
            }
            WorkerEvent::Theme(theme) => {
                fmt_opts.theme = theme;
            }
            WorkerEvent::Status { state, detail } => {
                if args.follow && !args.json && last_state != Some(state) {
                    if last_state.is_some() {
                        let msg = match state {
                            ConnectionState::Live => detail.as_deref().unwrap_or("connected"),
                            ConnectionState::LogOnly => "log-only (daemon disconnected)",
                            ConnectionState::Disconnected => "disconnected",
                        };
                        eprintln!("[{msg}]");
                    }
                    last_state = Some(state);
                } else {
                    last_state = Some(state);
                }
            }
            WorkerEvent::ReplayDone => break,
        }
    }

    handle.join();
    ExitCode::SUCCESS
}

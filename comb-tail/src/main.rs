//! `comb-tail` binary entrypoint: CLI -> `TailConfig` -> passive theme -> streaming mode or `--ui` TUI.

use clap::Parser;
use comb_tail::app::AppState;
use comb_tail::cli::Args;
use comb_tail::config::{TailConfig, load_tail_config};
use comb_tail::entry::EntryKind;
use comb_tail::filter::FilterSet;
use comb_tail::stream::{FormatOptions, format_entry_json, format_entry_pretty};
use comb_tail::theme::{
    TailTheme, TerminalCaps, ThemeMode, load_passive_theme, resolve_theme_override,
};
use comb_tail::ui::render;
use comb_tail::worker::{
    ConnectionState, DEFAULT_POLL_INTERVAL, DEFAULT_RECONNECT_INITIAL, DEFAULT_RECONNECT_MAX,
    WorkerConfig, WorkerEvent, spawn_worker,
};
use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Position;
use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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

fn restore_terminal() {
    let _ = disable_raw_mode();
    let mut stdout = io::stdout();
    let _ = execute!(
        stdout,
        DisableMouseCapture,
        crossterm::cursor::Show,
        LeaveAlternateScreen
    );
}

fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        default_hook(info);
    }));
}

struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        if let Err(err) = execute!(stdout, EnterAlternateScreen, EnableMouseCapture) {
            let _ = disable_raw_mode();
            return Err(err);
        }
        Ok(Self)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

/// Decide whether a crossterm key event should be dispatched to [`handle_key`].
///
/// Navigation, detail scrolling, and filter text-editing keys accept
/// `Press | Repeat`; toggles (`Space`, `1-4`, `a`, `l`, `d`, `Enter`, `?`, `q`, etc.)
/// remain press-only.
fn accepts_key_event(app: &AppState, key: KeyEvent) -> bool {
    match key.kind {
        KeyEventKind::Press => true,
        KeyEventKind::Release => false,
        KeyEventKind::Repeat => {
            if app.help_open {
                return false;
            }
            if app.filter_editing {
                return matches!(
                    key.code,
                    KeyCode::Left
                        | KeyCode::Right
                        | KeyCode::Home
                        | KeyCode::End
                        | KeyCode::Backspace
                        | KeyCode::Delete
                        | KeyCode::Char(_)
                ) && !key.modifiers.contains(KeyModifiers::CONTROL);
            }
            matches!(
                key.code,
                KeyCode::Down
                    | KeyCode::Up
                    | KeyCode::Char('j')
                    | KeyCode::Char('k')
                    | KeyCode::Char('J')
                    | KeyCode::Char('K')
                    | KeyCode::PageDown
                    | KeyCode::PageUp
                    | KeyCode::Char('g')
                    | KeyCode::Char('G')
                    | KeyCode::Home
                    | KeyCode::End
            )
        }
    }
}

/// Handle one key press (or allowed repeat) in `--ui` mode. Returns `true` when the TUI should exit.
fn handle_key(app: &mut AppState, key: KeyEvent, page_size: usize) -> bool {
    if key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char('c')) {
        return true;
    }

    if app.help_open {
        match key.code {
            KeyCode::Char('?') | KeyCode::Esc | KeyCode::Char('q') => {
                app.help_open = false;
            }
            _ => {}
        }
        return false;
    }

    if app.filter_editing {
        match key.code {
            KeyCode::Enter | KeyCode::Esc => {
                app.filter_editing = false;
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                app.filter_clear();
            }
            KeyCode::Char('a') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                app.filter_move_home();
            }
            KeyCode::Char('e') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                app.filter_move_end();
            }
            KeyCode::Left => app.filter_move_left(),
            KeyCode::Right => app.filter_move_right(),
            KeyCode::Home => app.filter_move_home(),
            KeyCode::End => app.filter_move_end(),
            KeyCode::Backspace => app.filter_backspace(),
            KeyCode::Delete => app.filter_delete(),
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                app.filter_insert_char(c);
            }
            _ => {}
        }
        return false;
    }

    match key.code {
        KeyCode::Char('q') => return true,
        KeyCode::Char('?') => app.help_open = true,
        KeyCode::Char('/') => {
            app.filter_move_end();
            app.filter_editing = true;
        }
        KeyCode::Down if key.modifiers.contains(KeyModifiers::SHIFT) => app.scroll_detail_down(1),
        KeyCode::Up if key.modifiers.contains(KeyModifiers::SHIFT) => app.scroll_detail_up(1),
        KeyCode::Char('J') => app.scroll_detail_down(1),
        KeyCode::Char('K') => app.scroll_detail_up(1),
        KeyCode::Down | KeyCode::Char('j') => app.select_next(),
        KeyCode::Up | KeyCode::Char('k') => app.select_prev(),
        KeyCode::PageDown => app.page_down(page_size),
        KeyCode::PageUp => app.page_up(page_size),
        KeyCode::Char('g') | KeyCode::Home => app.select_first(),
        KeyCode::Char('G') | KeyCode::End => app.jump_to_bottom(),
        KeyCode::Char(' ') => app.toggle_pause(),
        KeyCode::Char('1') => app.toggle_kind(EntryKind::Log),
        KeyCode::Char('2') => app.toggle_kind(EntryKind::Write),
        KeyCode::Char('3') => app.toggle_kind(EntryKind::Lifecycle),
        KeyCode::Char('4') => app.toggle_kind(EntryKind::Stats),
        KeyCode::Char('a') => app.toggle_all(),
        KeyCode::Char('l') => app.cycle_min_level(),
        KeyCode::Char('c') => app.clear_entries(),
        KeyCode::Enter | KeyCode::Char('d') => app.toggle_detail(),
        KeyCode::Esc => {
            if app.detail_open {
                app.detail_open = false;
            } else if !app.filter_input.is_empty() {
                app.filter_clear();
            }
        }
        _ => {}
    }

    false
}

fn handle_mouse(app: &mut AppState, mouse: MouseEvent) {
    let pos = Position {
        x: mouse.column,
        y: mouse.row,
    };

    match mouse.kind {
        MouseEventKind::ScrollUp if !app.help_open => {
            app.select_prev();
        }
        MouseEventKind::ScrollDown if !app.help_open => {
            app.select_next();
        }
        MouseEventKind::Down(MouseButton::Left) => {
            if app.help_open {
                if app.help_area.is_none_or(|r| !r.contains(pos)) {
                    app.help_open = false;
                }
                return;
            }

            if app.filter_area.height > 0 && mouse.row == app.filter_area.y {
                if !app.filter_editing {
                    app.filter_move_end();
                    app.filter_editing = true;
                }
                return;
            }

            if app.filter_editing {
                app.filter_editing = false;
            }

            let body_y = app.timeline_area.y.saturating_add(1);
            let body_end = app.timeline_area.y.saturating_add(app.timeline_area.height);
            if app.timeline_area.height > 1 && mouse.row >= body_y && mouse.row < body_end {
                let target_idx = app.scroll_offset + (mouse.row - body_y) as usize;
                app.select_index(target_idx);
            }
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn run_ui(
    args: &Args,
    cfg: TailConfig,
    filter: FilterSet,
    cwd: Option<String>,
    home: Option<String>,
    ascii: bool,
    theme_caps: TerminalCaps,
    theme_override: Option<ThemeMode>,
    initial_theme: TailTheme,
) -> io::Result<()> {
    let scope_label = if args.scopes.is_empty() {
        "global".to_string()
    } else {
        args.scopes.join(", ")
    };

    let mut app = AppState::new(cfg.max_tui_entries, initial_theme);
    app.scope_label = scope_label;
    app.ascii = ascii;
    app.home = home;
    app.show_logs = !args.events;
    app.show_writes = !args.logs;
    app.show_lifecycle = !args.logs;
    app.show_stats = args.all && !args.logs;
    app.show_underscore = args.all
        || filter
            .scopes
            .iter()
            .any(|s| s.provider.as_deref() == Some("_"));
    app.min_level = cfg.level;

    // Keep fixed startup filters (scopes, -i/-x, --since, --no-global-logs) on the worker,
    // while letting interactive TUI toggles (1-4, a, l) control kinds, `_`, and log level live.
    let worker_filter = FilterSet {
        logs_only: false,
        events_only: false,
        min_level: None,
        all: true,
        ..filter
    };

    let worker_cfg = WorkerConfig {
        socket: cfg.socket,
        log_file: cfg.log_file,
        cwd,
        lines: cfg.lines,
        max_scan_bytes: cfg.max_scan_bytes,
        filter: worker_filter,
        follow: true,
        theme_caps,
        theme_override,
        poll_interval: DEFAULT_POLL_INTERVAL,
        reconnect_initial: DEFAULT_RECONNECT_INITIAL,
        reconnect_max: DEFAULT_RECONNECT_MAX,
    };

    install_panic_hook();
    let _guard = TerminalGuard::enter()?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    let (rx, handle) = spawn_worker(worker_cfg);

    loop {
        while let Ok(ev) = rx.try_recv() {
            app.handle_worker_event(ev);
        }

        terminal.draw(|frame| render(frame, &mut app))?;

        let page_size = app.viewport_height.max(1);
        if event::poll(Duration::from_millis(50))? {
            match event::read()? {
                Event::Key(key)
                    if accepts_key_event(&app, key) && handle_key(&mut app, key, page_size) =>
                {
                    break;
                }
                Event::Mouse(mouse) => {
                    handle_mouse(&mut app, mouse);
                }
                _ => {}
            }
        }
    }

    handle.join();
    Ok(())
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
    let force_color = !args.json && args.resolve_force_color();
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
        return match run_ui(
            &args,
            cfg,
            filter,
            cwd,
            home,
            ascii,
            theme_caps,
            theme_override,
            initial_theme,
        ) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("comb-tail: {err}");
                ExitCode::FAILURE
            }
        };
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

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, modifiers: KeyModifiers, kind: KeyEventKind) -> KeyEvent {
        KeyEvent::new_with_kind(code, modifiers, kind)
    }

    #[test]
    fn detail_scroll_keys_scroll_only_when_drawer_is_open() {
        let mut app = AppState::new(100, TailTheme::default());
        assert!(!app.detail_open);
        assert_eq!(app.detail_scroll, 0);

        handle_key(
            &mut app,
            key(KeyCode::Char('J'), KeyModifiers::SHIFT, KeyEventKind::Press),
            10,
        );
        handle_key(
            &mut app,
            key(KeyCode::Down, KeyModifiers::SHIFT, KeyEventKind::Press),
            10,
        );
        assert_eq!(app.detail_scroll, 0);

        app.detail_open = true;
        handle_key(
            &mut app,
            key(KeyCode::Char('J'), KeyModifiers::SHIFT, KeyEventKind::Press),
            10,
        );
        handle_key(
            &mut app,
            key(KeyCode::Down, KeyModifiers::SHIFT, KeyEventKind::Press),
            10,
        );
        assert_eq!(app.detail_scroll, 2);

        handle_key(
            &mut app,
            key(KeyCode::Char('K'), KeyModifiers::SHIFT, KeyEventKind::Press),
            10,
        );
        assert_eq!(app.detail_scroll, 1);

        handle_key(
            &mut app,
            key(KeyCode::Up, KeyModifiers::SHIFT, KeyEventKind::Press),
            10,
        );
        handle_key(
            &mut app,
            key(KeyCode::Up, KeyModifiers::SHIFT, KeyEventKind::Press),
            10,
        );
        assert_eq!(app.detail_scroll, 0);
    }

    #[test]
    fn accepts_key_event_allows_repeat_for_nav_scroll_and_filter_editing_only() {
        let mut app = AppState::new(100, TailTheme::default());
        for code in [
            KeyCode::Down,
            KeyCode::Up,
            KeyCode::Char('j'),
            KeyCode::Char('k'),
            KeyCode::Char('J'),
            KeyCode::Char('K'),
            KeyCode::PageDown,
            KeyCode::PageUp,
            KeyCode::Char('g'),
            KeyCode::Char('G'),
            KeyCode::Home,
            KeyCode::End,
        ] {
            assert!(
                accepts_key_event(&app, key(code, KeyModifiers::NONE, KeyEventKind::Repeat)),
                "expected {code:?} repeat to be accepted"
            );
            assert!(!accepts_key_event(
                &app,
                key(code, KeyModifiers::NONE, KeyEventKind::Release)
            ));
        }

        for code in [
            KeyCode::Char(' '),
            KeyCode::Char('1'),
            KeyCode::Char('2'),
            KeyCode::Char('3'),
            KeyCode::Char('4'),
            KeyCode::Char('a'),
            KeyCode::Char('l'),
            KeyCode::Char('d'),
            KeyCode::Char('?'),
            KeyCode::Char('q'),
            KeyCode::Enter,
        ] {
            assert!(
                !accepts_key_event(&app, key(code, KeyModifiers::NONE, KeyEventKind::Repeat)),
                "expected toggle {code:?} repeat to be rejected"
            );
            assert!(accepts_key_event(
                &app,
                key(code, KeyModifiers::NONE, KeyEventKind::Press)
            ));
        }

        app.filter_editing = true;
        assert!(accepts_key_event(
            &app,
            key(KeyCode::Char('x'), KeyModifiers::NONE, KeyEventKind::Repeat)
        ));
        assert!(accepts_key_event(
            &app,
            key(KeyCode::Backspace, KeyModifiers::NONE, KeyEventKind::Repeat)
        ));
        assert!(accepts_key_event(
            &app,
            key(KeyCode::Left, KeyModifiers::NONE, KeyEventKind::Repeat)
        ));
        assert!(!accepts_key_event(
            &app,
            key(
                KeyCode::Char('u'),
                KeyModifiers::CONTROL,
                KeyEventKind::Repeat
            )
        ));
        assert!(!accepts_key_event(
            &app,
            key(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Repeat)
        ));
    }
}

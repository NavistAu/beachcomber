//! `comb-ui` (`combtop`) — live interactive terminal UI for the beachcomber daemon.

use beachcomber::trust::ui::Staged;
use clap::{Parser, ValueEnum};
use comb_ui::app::{AppState, OptionalCol, WorkerCmd};
use comb_ui::rows::SortCol;
use comb_ui::theme::{TerminalCaps, ThemeMode, resolve_theme_override};
use comb_ui::ui::render;
use comb_ui::worker::{WorkerConfig, spawn_worker};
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
use std::io::{self, IsTerminal};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
enum ColorChoice {
    #[default]
    Auto,
    Always,
    Never,
}

#[derive(Debug, Parser)]
#[command(
    name = "comb-ui",
    version,
    about = "Live interactive terminal UI (combtop) for the beachcomber daemon"
)]
struct Cli {
    /// Override daemon Unix socket path.
    #[arg(long, env = "BEACHCOMBER_SOCKET", value_name = "PATH")]
    socket: Option<PathBuf>,

    /// Start scoped to a directory's ancestor chain.
    #[arg(short = 'p', long = "path", value_name = "DIR")]
    path: Option<PathBuf>,

    /// Start in directory-scoped inspect mode (defaults to current directory).
    #[arg(long = "inspect", num_args = 0..=1, default_missing_value = ".", value_name = "DIR")]
    inspect: Option<PathBuf>,

    /// Show all rows on startup (facets, shadowed, and null values).
    #[arg(short = 'a', long = "all")]
    all: bool,

    /// Include filter predicate (repeatable, e.g. provider=git).
    #[arg(short = 'i', long = "include", value_name = "KEY=VALUE")]
    include: Vec<String>,

    /// Exclude filter predicate (repeatable, e.g. lifecycle=static).
    #[arg(short = 'e', long = "exclude", value_name = "KEY=VALUE")]
    exclude: Vec<String>,

    /// Initial sort column.
    #[arg(short = 's', long = "sort", value_enum, default_value_t = SortCol::Default)]
    sort: SortCol,

    /// Local tick and polling-fallback cadence (e.g. 1s, 500ms).
    #[arg(long = "interval", default_value = "1s", value_parser = parse_duration_nonzero)]
    interval: Duration,

    /// Auto-render cadence for visible :template rows (0 disables auto re-render).
    #[arg(long = "template-interval", default_value = "10s", value_parser = parse_duration_any)]
    template_interval: Duration,

    /// Disable _.exec() when rendering :template rows.
    #[arg(long = "no-exec", env = "BEACHCOMBER_NO_EXEC")]
    no_exec: bool,

    /// Use ASCII fallback glyphs only.
    #[arg(long = "ascii", env = "BEACHCOMBER_ASCII")]
    ascii: bool,

    /// Color output mode: auto (respects NO_COLOR / CLICOLOR_FORCE), always, or never.
    #[arg(short = 'c', long = "color", value_enum, default_value_t = ColorChoice::Auto)]
    color: ColorChoice,

    /// Color theme: auto, dark, light, ansi, mono, or a named theme (e.g. monokai).
    #[arg(long = "theme", value_name = "THEME")]
    theme: Option<ThemeMode>,
}

fn parse_duration_any(s: &str) -> Result<Duration, String> {
    libbeachcomber::duration::parse(s).ok_or_else(|| {
        format!(
            "invalid duration `{s}`: {}",
            libbeachcomber::duration::GRAMMAR
        )
    })
}

fn parse_duration_nonzero(s: &str) -> Result<Duration, String> {
    let d = parse_duration_any(s)?;
    if d.is_zero() {
        return Err("interval must be greater than 0".to_string());
    }
    Ok(d)
}

fn resolve_color(
    choice: ColorChoice,
    no_color: Option<&str>,
    clicolor_force: Option<&str>,
    is_tty: bool,
) -> bool {
    match choice {
        ColorChoice::Always => true,
        ColorChoice::Never => false,
        ColorChoice::Auto => {
            if no_color.is_some_and(|v| !v.is_empty()) {
                return false;
            }
            if clicolor_force.is_some_and(|v| !v.is_empty() && v != "0") {
                return true;
            }
            is_tty
        }
    }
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

fn main() {
    let cli = Cli::parse();
    if let Err(err) = run(cli) {
        eprintln!("comb-ui: {err}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> io::Result<()> {
    let explicit_dir = cli.path.or(cli.inspect);
    let scope_to_cwd = explicit_dir.is_some();
    let cwd = explicit_dir
        .or_else(|| std::env::current_dir().ok())
        .map(|p| {
            std::fs::canonicalize(&p)
                .unwrap_or(p)
                .to_string_lossy()
                .into_owned()
        });

    let no_color = std::env::var("NO_COLOR").ok();
    let clicolor_force = std::env::var("CLICOLOR_FORCE").ok();
    let is_tty = io::stdout().is_terminal();
    let color = resolve_color(
        cli.color,
        no_color.as_deref(),
        clicolor_force.as_deref(),
        is_tty,
    );
    let force_color = cli.color == ColorChoice::Always
        || (cli.color == ColorChoice::Auto
            && clicolor_force
                .as_deref()
                .is_some_and(|v| !v.is_empty() && v != "0"));
    let comb_theme = std::env::var("COMB_THEME").ok();
    let theme_override = resolve_theme_override(cli.theme, comb_theme.as_deref());
    // Query terminal background / detect capabilities BEFORE entering alternate
    // screen so OSC 11 never races with crossterm's event reader, and cache
    // them so live daemon `_` theme updates never re-query the terminal.
    let theme_caps = TerminalCaps::detect(theme_override.as_ref(), color, force_color, is_tty);

    let mut app = AppState::new();
    app.all = cli.all;
    app.include_filters = cli.include;
    app.exclude_filters = cli.exclude;
    app.sort_col = cli.sort;
    app.cwd = cwd.clone();
    app.scope_to_cwd = scope_to_cwd;
    app.ascii = cli.ascii;
    app.set_theme_config(theme_caps, theme_override);

    let worker_cfg = WorkerConfig {
        socket_path: cli.socket,
        interval: cli.interval,
        template_interval: cli.template_interval,
        no_exec: cli.no_exec,
        cwd,
        ..WorkerConfig::default()
    };

    install_panic_hook();
    let _guard = TerminalGuard::enter()?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    let (cmd_tx, msg_rx) = spawn_worker(worker_cfg);
    let mut last_tick = Instant::now();
    let mut saved_filter = String::new();

    loop {
        while let Ok(msg) = msg_rx.try_recv() {
            for cmd in app.handle_worker_msg(msg) {
                let _ = cmd_tx.send(cmd);
            }
        }

        let now = Instant::now();
        let elapsed = now.saturating_duration_since(last_tick);
        if elapsed >= cli.interval {
            app.tick_local(elapsed.as_millis() as u64);
            last_tick = now;
        }

        terminal.draw(|frame| render(frame, &mut app))?;

        let page_size = terminal
            .size()
            .map(|r| r.height.saturating_sub(6).max(1) as usize)
            .unwrap_or(10);

        let poll_timeout = cli
            .interval
            .saturating_sub(last_tick.elapsed())
            .min(Duration::from_millis(50));

        if event::poll(poll_timeout)? {
            match event::read()? {
                Event::Key(key)
                    if key.kind == KeyEventKind::Press
                        && handle_key(&mut app, key, page_size, &mut saved_filter, &cmd_tx) =>
                {
                    let _ = cmd_tx.send(WorkerCmd::Shutdown);
                    break;
                }
                Event::Mouse(mouse) => {
                    handle_mouse(&mut app, mouse, &mut saved_filter, &cmd_tx);
                }
                _ => {}
            }
        }
    }

    Ok(())
}

/// Handle one key press. Returns `true` when the application should exit.
fn handle_key(
    app: &mut AppState,
    key: KeyEvent,
    page_size: usize,
    saved_filter: &mut String,
    cmd_tx: &mpsc::Sender<WorkerCmd>,
) -> bool {
    if key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char('c')) {
        return true;
    }

    if app.trust_modal.is_some() {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                app.close_trust_modal();
            }
            KeyCode::Char('a') => {
                if let Some(modal) = app.trust_modal.as_mut() {
                    modal.stage_current(Staged::Approve);
                }
            }
            KeyCode::Char('d') => {
                if let Some(modal) = app.trust_modal.as_mut() {
                    modal.stage_current(Staged::Deny);
                }
            }
            KeyCode::Char('u') => {
                if let Some(modal) = app.trust_modal.as_mut() {
                    modal.stage_current(Staged::Undecided);
                }
            }
            KeyCode::Char('A') => {
                if let Some(modal) = app.trust_modal.as_mut() {
                    modal.stage_all(Staged::Approve);
                }
            }
            KeyCode::Char('D') => {
                if let Some(modal) = app.trust_modal.as_mut() {
                    modal.stage_all(Staged::Deny);
                }
            }
            KeyCode::Char('e') | KeyCode::Char(' ') => {
                if let Some(modal) = app.trust_modal.as_mut() {
                    modal.cycle_expand();
                }
            }
            KeyCode::Tab => {
                if let Some(modal) = app.trust_modal.as_mut() {
                    modal.next_item();
                }
            }
            KeyCode::BackTab => {
                if let Some(modal) = app.trust_modal.as_mut() {
                    modal.prev_item();
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if let Some(modal) = app.trust_modal.as_mut() {
                    modal.scroll_down(1);
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if let Some(modal) = app.trust_modal.as_mut() {
                    modal.scroll_up(1);
                }
            }
            KeyCode::PageDown => {
                if let Some(modal) = app.trust_modal.as_mut() {
                    modal.scroll_down(8);
                }
            }
            KeyCode::PageUp => {
                if let Some(modal) = app.trust_modal.as_mut() {
                    modal.scroll_up(8);
                }
            }
            KeyCode::Enter => {
                if let Some(cmd) = app.commit_trust_modal() {
                    let _ = cmd_tx.send(cmd);
                }
            }
            _ => {}
        }
        return false;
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

    if app.columns_open {
        match key.code {
            KeyCode::Esc | KeyCode::Char('C') | KeyCode::Char('q') => {
                app.columns_open = false;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                app.columns_move_down();
            }
            KeyCode::Up | KeyCode::Char('k') => {
                app.columns_move_up();
            }
            KeyCode::Char(' ') | KeyCode::Enter => {
                app.toggle_selected_col();
            }
            KeyCode::Char('r') => {
                app.reset_cols();
            }
            KeyCode::Char(c @ '1'..='7') => {
                app.columns_cursor = (c as usize) - ('1' as usize);
                app.toggle_selected_col();
            }
            _ => {}
        }
        return false;
    }

    if app.filter_editing {
        match key.code {
            KeyCode::Enter => {
                app.filter_editing = false;
            }
            KeyCode::Esc => {
                app.filter_expr = saved_filter.clone();
                app.filter_move_end();
                app.filter_editing = false;
                app.rebuild_view();
            }
            KeyCode::Left => {
                app.filter_move_left();
            }
            KeyCode::Right => {
                app.filter_move_right();
            }
            KeyCode::Home => {
                app.filter_move_home();
            }
            KeyCode::End => {
                app.filter_move_end();
            }
            KeyCode::Char('a') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                app.filter_move_home();
            }
            KeyCode::Char('e') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                app.filter_move_end();
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                app.filter_clear_before_cursor();
            }
            KeyCode::Char('w') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                app.filter_delete_word();
            }
            KeyCode::Backspace => {
                app.filter_backspace();
            }
            KeyCode::Delete => {
                app.filter_delete();
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                app.filter_insert_char(c);
            }
            _ => {}
        }
        return false;
    }

    app.notice = None;

    match key.code {
        KeyCode::Char('q') => return true,
        KeyCode::Char('?') => {
            app.help_open = true;
        }
        KeyCode::Char('/') => {
            *saved_filter = app.filter_expr.clone();
            app.filter_move_end();
            app.filter_editing = true;
        }
        KeyCode::Down | KeyCode::Char('j') => {
            app.select_next();
        }
        KeyCode::Up | KeyCode::Char('k') => {
            app.select_prev();
        }
        KeyCode::PageDown => {
            app.page_down(page_size);
        }
        KeyCode::PageUp => {
            app.page_up(page_size);
        }
        KeyCode::Char('g') | KeyCode::Home => {
            app.select_first();
        }
        KeyCode::Char('G') | KeyCode::End => {
            app.select_last();
        }
        KeyCode::Enter => {
            if app.selected_sub.is_some() {
                app.toggle_meta_selected();
            } else if let Some(cmd) = app.toggle_expand_selected() {
                let _ = cmd_tx.send(cmd);
            }
        }
        KeyCode::Right | KeyCode::Char('l') => {
            if app.selected_sub.is_some() {
                app.expand_meta_selected();
            } else if let Some(cmd) = app.expand_selected() {
                let _ = cmd_tx.send(cmd);
            }
        }
        KeyCode::Left | KeyCode::Char('h') => {
            app.collapse_selected();
        }
        KeyCode::Esc => {
            if app.has_any_expanded() {
                app.collapse_all();
            } else {
                app.clear_filter();
            }
        }
        KeyCode::Char('s') => {
            app.cycle_sort();
        }
        KeyCode::Char('S') => {
            app.toggle_sort_desc();
        }
        KeyCode::Char('a') => {
            app.toggle_all();
        }
        KeyCode::Char('i') => {
            app.toggle_scope();
        }
        KeyCode::Char('p') => {
            app.filter_selected_provider(false);
        }
        KeyCode::Char('P') => {
            app.filter_selected_provider(true);
        }
        KeyCode::Char('d') => {
            app.filter_selected_path(false);
        }
        KeyCode::Char('D') => {
            app.filter_selected_path(true);
        }
        KeyCode::Char('c') => {
            app.clear_filter();
        }
        KeyCode::Char('C') => {
            app.columns_open = true;
        }
        KeyCode::Char('t') => {
            app.toggle_time_mode();
        }
        KeyCode::Char('v') => {
            app.cycle_view_mode();
        }
        KeyCode::Char(' ') => {
            for cmd in app.toggle_pause() {
                let _ = cmd_tx.send(cmd);
            }
        }
        KeyCode::Char('r') => {
            if let Some(cmd) = app.request_refresh_selected() {
                let _ = cmd_tx.send(cmd);
            }
        }
        KeyCode::Char('R') => {
            let _ = cmd_tx.send(WorkerCmd::RenderTemplates);
            app.notice = Some("rendering templates...".to_string());
        }
        KeyCode::Char('T') => {
            app.open_trust_modal();
        }
        KeyCode::Char('U') => {
            app.toggle_untrusted_filter();
        }
        _ => {}
    }

    false
}

/// Handle mouse wheel and left-click events using the geometry saved by `render`.
fn handle_mouse(
    app: &mut AppState,
    mouse: MouseEvent,
    saved_filter: &mut String,
    cmd_tx: &mpsc::Sender<WorkerCmd>,
) {
    let pos = Position {
        x: mouse.column,
        y: mouse.row,
    };

    match mouse.kind {
        MouseEventKind::ScrollUp if app.trust_modal.is_some() => {
            if let Some(modal) = app.trust_modal.as_mut() {
                modal.scroll_up(1);
            }
        }
        MouseEventKind::ScrollDown if app.trust_modal.is_some() => {
            if let Some(modal) = app.trust_modal.as_mut() {
                modal.scroll_down(1);
            }
        }
        MouseEventKind::ScrollUp if !app.help_open && !app.columns_open => {
            app.scroll_view_up(1);
        }
        MouseEventKind::ScrollDown if !app.help_open && !app.columns_open => {
            app.scroll_view_down(1);
        }
        MouseEventKind::Down(MouseButton::Left) => {
            if app.trust_modal.is_some() {
                if app.trust_modal_area.is_none_or(|r| !r.contains(pos)) {
                    app.close_trust_modal();
                }
                return;
            }

            if app.columns_open {
                match app.columns_area {
                    Some(area) if area.contains(pos) => {
                        let first_row = area.y.saturating_add(1);
                        let last_row = first_row.saturating_add(OptionalCol::ALL.len() as u16);
                        if mouse.row >= first_row && mouse.row < last_row {
                            app.columns_cursor = (mouse.row - first_row) as usize;
                            app.toggle_selected_col();
                        }
                    }
                    _ => {
                        app.columns_open = false;
                    }
                }
                return;
            }

            if app.help_open {
                if app.help_area.is_none_or(|r| !r.contains(pos)) {
                    app.help_open = false;
                }
                return;
            }

            if app.filter_area.height > 0 && mouse.row == app.filter_area.y {
                if !app.filter_editing {
                    *saved_filter = app.filter_expr.clone();
                    app.filter_move_end();
                    app.filter_editing = true;
                }
                return;
            }

            if app.filter_editing {
                app.filter_editing = false;
            }

            if app.table_area.height > 0 && mouse.row == app.table_area.y {
                if let Some(&(_, _, col)) = app
                    .column_bounds
                    .iter()
                    .find(|&&(start, end, _)| mouse.column >= start && mouse.column < end)
                {
                    app.sort_by_col(col);
                }
                return;
            }

            let body_y = app.table_area.y.saturating_add(1);
            let body_end = app.table_area.y.saturating_add(app.table_area.height);
            if app.table_area.height > 1 && mouse.row >= body_y && mouse.row < body_end {
                let visual_idx = app.scroll_offset + (mouse.row - body_y) as usize;
                let Some(rendered_row) = app.rendered_visual_rows.get(visual_idx).cloned() else {
                    return;
                };
                if rendered_row.is_child {
                    app.select_visual(rendered_row.vis_idx, rendered_row.sub);
                } else if app.selected == rendered_row.vis_idx
                    && app.selected_sub == rendered_row.sub
                {
                    if rendered_row.sub.is_some() {
                        app.toggle_meta_selected();
                    } else if let Some(cmd) = app.toggle_expand_selected() {
                        let _ = cmd_tx.send(cmd);
                    }
                } else {
                    app.select_visual(rendered_row.vis_idx, rendered_row.sub);
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_resolution_honors_flag_no_color_and_clicolor_force() {
        assert!(resolve_color(ColorChoice::Always, Some("1"), None, false));
        assert!(!resolve_color(ColorChoice::Never, None, Some("1"), true));
        assert!(!resolve_color(
            ColorChoice::Auto,
            Some("1"),
            Some("1"),
            true
        ));
        assert!(resolve_color(ColorChoice::Auto, Some(""), None, true));
        assert!(resolve_color(ColorChoice::Auto, None, Some("1"), false));
        assert!(!resolve_color(ColorChoice::Auto, None, Some("0"), false));
        assert!(!resolve_color(ColorChoice::Auto, None, None, false));
    }

    #[test]
    fn cli_parses_all_documented_flags() {
        let cli = Cli::try_parse_from([
            "comb-ui",
            "--socket",
            "/tmp/test.sock",
            "--inspect",
            "/tmp/repo",
            "-a",
            "-i",
            "provider=git",
            "-e",
            "lifecycle=static",
            "-s",
            "age",
            "--interval",
            "2s",
            "--template-interval",
            "0",
            "--no-exec",
            "--ascii",
            "-c",
            "never",
            "--theme",
            "light",
        ])
        .expect("parse flags");

        assert_eq!(cli.socket, Some(PathBuf::from("/tmp/test.sock")));
        assert_eq!(cli.inspect, Some(PathBuf::from("/tmp/repo")));
        assert!(cli.all);
        assert_eq!(cli.include, vec!["provider=git"]);
        assert_eq!(cli.exclude, vec!["lifecycle=static"]);
        assert_eq!(cli.sort, SortCol::Age);
        assert_eq!(cli.interval, Duration::from_secs(2));
        assert_eq!(cli.template_interval, Duration::ZERO);
        assert!(cli.no_exec);
        assert!(cli.ascii);
        assert_eq!(cli.color, ColorChoice::Never);
        assert_eq!(cli.theme, Some(ThemeMode::Light));
    }

    #[test]
    fn cli_theme_accepts_named_themes_and_defaults_to_none() {
        let default_cli = Cli::try_parse_from(["comb-ui"]).expect("parse defaults");
        assert_eq!(default_cli.theme, None);

        let named_cli =
            Cli::try_parse_from(["comb-ui", "--theme", "catppuccin-mocha"]).expect("parse named");
        assert_eq!(
            named_cli.theme,
            Some(ThemeMode::Named("catppuccin-mocha".into()))
        );
    }

    #[test]
    fn cli_inspect_without_dir_defaults_to_dot() {
        let cli = Cli::try_parse_from(["comb-ui", "--inspect"]).expect("parse --inspect");
        assert_eq!(cli.inspect, Some(PathBuf::from(".")));
    }

    #[test]
    fn inline_expand_collapse_and_esc_keybindings_work_across_multiple_rows() {
        use comb_ui::app::{Snapshot, row_key};
        use libbeachcomber::protocol::CacheRow;

        let r_aws = CacheRow {
            provider: "aws".into(),
            field: "profile".into(),
            value: serde_json::json!("dev"),
            ..CacheRow::default()
        };
        let r_git = CacheRow {
            provider: "git".into(),
            field: "branch".into(),
            value: serde_json::json!("main"),
            ..CacheRow::default()
        };
        let k_aws = row_key(&r_aws);
        let k_git = row_key(&r_git);

        let mut app = AppState::new();
        app.set_view_mode(comb_ui::app::ViewMode::Sourced);
        app.apply_snapshot(Snapshot {
            rows: vec![r_aws, r_git],
            ..Snapshot::default()
        });

        let (cmd_tx, cmd_rx) = mpsc::channel();
        let mut saved_filter = String::new();

        // Enter expands aws and emits FetchDetail
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        assert!(app.is_expanded(&k_aws));
        let cmd = cmd_rx.try_recv().expect("Enter must emit FetchDetail");
        assert!(matches!(cmd, WorkerCmd::FetchDetail { ref provider, .. } if provider == "aws"));

        // Move down past aws's expanded sub-rows (Stats, Cache, Value) to git and expand with 'l'
        for _ in 0..4 {
            handle_key(
                &mut app,
                KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE),
                10,
                &mut saved_filter,
                &cmd_tx,
            );
        }
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        assert!(app.is_expanded(&k_aws));
        assert!(app.is_expanded(&k_git));
        let cmd = cmd_rx.try_recv().expect("'l' must emit FetchDetail");
        assert!(matches!(cmd, WorkerCmd::FetchDetail { ref provider, .. } if provider == "git"));

        // 'h' collapses only git
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        assert!(app.is_expanded(&k_aws));
        assert!(!app.is_expanded(&k_git));

        // Esc collapses all remaining expanded rows first, then second Esc clears filter
        app.filter_expr = "provider=aws".into();
        app.rebuild_view();
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        assert!(app.expanded.is_empty());
        assert_eq!(app.filter_expr, "provider=aws");

        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        assert!(app.filter_expr.is_empty());
    }

    #[test]
    fn mouse_clicks_filter_header_sort_row_select_inline_meta_and_wheel_scroll() {
        use comb_ui::app::{DetailData, Snapshot, SubRowId, row_key};
        use comb_ui::ui::render;
        use libbeachcomber::protocol::CacheRow;
        use ratatui::backend::TestBackend;

        let r_aws = CacheRow {
            provider: "aws".into(),
            field: "profile".into(),
            value: serde_json::json!("dev"),
            age_ms: Some(2_000),
            ..CacheRow::default()
        };
        let r_git = CacheRow {
            provider: "git".into(),
            field: "branch".into(),
            value: serde_json::json!("main"),
            age_ms: Some(10_000),
            ..CacheRow::default()
        };
        let k_aws = row_key(&r_aws);

        let mut app = AppState::new();
        app.set_view_mode(comb_ui::app::ViewMode::Sourced);
        app.apply_snapshot(Snapshot {
            rows: vec![r_aws, r_git],
            ..Snapshot::default()
        });

        let draw = |app: &mut AppState| {
            let backend = TestBackend::new(120, 24);
            let mut terminal = Terminal::new(backend).expect("test terminal");
            terminal.draw(|f| render(f, app)).expect("draw");
        };
        draw(&mut app);

        let (cmd_tx, cmd_rx) = mpsc::channel();
        let mut saved_filter = String::new();
        let click = |column: u16, row: u16| MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row,
            modifiers: KeyModifiers::NONE,
        };

        // Click filter bar (y == 1) enters filter editing mode.
        handle_mouse(&mut app, click(5, 1), &mut saved_filter, &cmd_tx);
        assert!(app.filter_editing);

        // Click CYCLE column header (y == 2) exits filter editing and sorts by Lifecycle; second click reverses.
        let cycle_x = app
            .column_bounds
            .iter()
            .find(|&&(_, _, col)| col == SortCol::Lifecycle)
            .expect("CYCLE column bounds")
            .0;
        handle_mouse(&mut app, click(cycle_x, 2), &mut saved_filter, &cmd_tx);
        assert!(!app.filter_editing);
        assert_eq!(app.sort_col, SortCol::Lifecycle);
        assert!(!app.sort_desc);
        handle_mouse(&mut app, click(cycle_x, 2), &mut saved_filter, &cmd_tx);
        assert_eq!(app.sort_col, SortCol::Lifecycle);
        assert!(app.sort_desc);

        // Sort back to Default so aws is first (y == 3).
        app.sort_by_col(SortCol::Default);
        draw(&mut app);

        // Clicking already-selected parent row (y == 3) expands it.
        handle_mouse(&mut app, click(4, 3), &mut saved_filter, &cmd_tx);
        assert!(app.is_expanded(&k_aws));
        assert!(cmd_rx.try_recv().is_ok());
        app.details.insert(
            k_aws.clone(),
            DetailData {
                key: k_aws.clone(),
                cache: Some(serde_json::json!({"decay": 0, "executing": false})),
                loading: false,
                ..DetailData::default()
            },
        );
        draw(&mut app);

        // Clicking :cache sub-row selects it; clicking again toggles Level-2 inline expansion.
        let cache_visual = app
            .rendered_visual_rows
            .iter()
            .position(|r| r.vis_idx == 0 && r.sub == Some(SubRowId::Cache) && !r.is_child)
            .expect(":cache sub-row rendered");
        let cache_y = 3 + cache_visual as u16;
        handle_mouse(&mut app, click(4, cache_y), &mut saved_filter, &cmd_tx);
        assert_eq!(app.selected_sub, Some(SubRowId::Cache));
        assert!(!app.is_meta_expanded(&k_aws, &SubRowId::Cache));
        handle_mouse(&mut app, click(4, cache_y), &mut saved_filter, &cmd_tx);
        assert!(app.is_meta_expanded(&k_aws, &SubRowId::Cache));
        draw(&mut app);

        // Clicking a Level-2 child line under :cache does not collapse it.
        let child_visual = app
            .rendered_visual_rows
            .iter()
            .position(|r| r.vis_idx == 0 && r.sub == Some(SubRowId::Cache) && r.is_child)
            .expect(":cache Level-2 child rendered");
        handle_mouse(
            &mut app,
            click(6, 3 + child_visual as u16),
            &mut saved_filter,
            &cmd_tx,
        );
        assert!(app.is_meta_expanded(&k_aws, &SubRowId::Cache));

        // Enter on selected :cache meta node collapses Level-2 inline expansion.
        let quit = handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        assert!(!quit);
        assert!(!app.is_meta_expanded(&k_aws, &SubRowId::Cache));

        // Mouse wheel scrolls viewport independently without changing selection.
        let extra: Vec<CacheRow> = (0..12)
            .map(|i| CacheRow {
                provider: format!("p{i:02}"),
                field: "k".into(),
                value: serde_json::json!("v"),
                ..CacheRow::default()
            })
            .collect();
        app.apply_snapshot(Snapshot {
            rows: extra,
            ..Snapshot::default()
        });
        let backend = TestBackend::new(120, 8);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        terminal.draw(|f| render(f, &mut app)).expect("draw");
        assert_eq!(app.selected, 0);
        assert_eq!(app.scroll_offset, 0);

        let wheel = |kind| MouseEvent {
            kind,
            column: 10,
            row: 4,
            modifiers: KeyModifiers::NONE,
        };
        handle_mouse(
            &mut app,
            wheel(MouseEventKind::ScrollDown),
            &mut saved_filter,
            &cmd_tx,
        );
        assert_eq!(app.scroll_offset, 1);
        assert_eq!(app.selected, 0);
        terminal.draw(|f| render(f, &mut app)).expect("draw");
        assert_eq!(app.scroll_offset, 1);
        assert_eq!(app.selected, 0);

        handle_mouse(
            &mut app,
            wheel(MouseEventKind::ScrollUp),
            &mut saved_filter,
            &cmd_tx,
        );
        assert_eq!(app.scroll_offset, 0);
        assert_eq!(app.selected, 0);
    }

    #[test]
    fn bottom_viewport_expand_and_down_arrow_scroll_into_level2_children() {
        use comb_ui::app::{Snapshot, SubRowId};
        use comb_ui::ui::render;
        use libbeachcomber::protocol::CacheRow;
        use ratatui::backend::TestBackend;

        let mut rows: Vec<CacheRow> = (0..6)
            .map(|i| CacheRow {
                provider: format!("p{i:02}"),
                field: "k".into(),
                value: serde_json::json!(format!("v{i}")),
                ..CacheRow::default()
            })
            .collect();
        rows[5].value = serde_json::json!("c1\nc2\nc3\nc4\nc5\nc6");

        let mut app = AppState::new();
        app.set_view_mode(comb_ui::app::ViewMode::Sourced);
        app.apply_snapshot(Snapshot {
            rows,
            ..Snapshot::default()
        });

        let (cmd_tx, _cmd_rx) = mpsc::channel();
        let mut saved_filter = String::new();
        let backend = TestBackend::new(100, 9); // viewport_height = 5
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let draw_text = |terminal: &mut Terminal<TestBackend>, app: &mut AppState| {
            terminal.draw(|f| render(f, app)).expect("draw");
            let buf = terminal.backend().buffer();
            let mut s = String::new();
            for y in 0..buf.area.height {
                for x in 0..buf.area.width {
                    s.push_str(buf[(x, y)].symbol());
                }
                s.push('\n');
            }
            s
        };

        // Jump to bottom row (p05) and expand via Enter.
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('G'), KeyModifiers::NONE),
            5,
            &mut saved_filter,
            &cmd_tx,
        );
        let _ = draw_text(&mut terminal, &mut app);
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            5,
            &mut saved_filter,
            &cmd_tx,
        );
        let screen = draw_text(&mut terminal, &mut app);
        assert!(screen.contains("├▶   value"), "{screen}");

        // Move to `:cache` (last selectable row) and expand its Level-2 body via Enter.
        // Give the row a 6-key cache object so its children overflow the 5-line viewport.
        let last_key = comb_ui::app::row_key(&app.rows[*app.visible.last().unwrap()]);
        app.details.insert(
            last_key.clone(),
            comb_ui::app::DetailData {
                key: last_key,
                cache: Some(serde_json::json!({
                    "k1": "c1", "k2": "c2", "k3": "c3", "k4": "c4", "k5": "c5", "k6": "c6"
                })),
                loading: false,
                ..comb_ui::app::DetailData::default()
            },
        );
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('G'), KeyModifiers::NONE),
            5,
            &mut saved_filter,
            &cmd_tx,
        );
        assert_eq!(app.selected_sub, Some(SubRowId::Cache));
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            5,
            &mut saved_filter,
            &cmd_tx,
        );
        let screen = draw_text(&mut terminal, &mut app);
        assert!(screen.contains("└▼   :cache"), "{screen}");
        assert!(
            screen
                .lines()
                .any(|l| l.contains("├─ k4") && l.contains("\"c4\"")),
            "{screen}"
        );
        assert!(
            !screen
                .lines()
                .any(|l| l.contains("└─ k6") && l.contains("\"c6\"")),
            "{screen}"
        );

        // Pressing j / Down at the last selectable row scrolls down to reveal k5 and k6.
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE),
            5,
            &mut saved_filter,
            &cmd_tx,
        );
        let screen = draw_text(&mut terminal, &mut app);
        assert!(
            screen
                .lines()
                .any(|l| l.contains("├─ k5") && l.contains("\"c5\"")),
            "{screen}"
        );

        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
            5,
            &mut saved_filter,
            &cmd_tx,
        );
        let screen = draw_text(&mut terminal, &mut app);
        assert!(
            screen
                .lines()
                .any(|l| l.contains("└─ k6") && l.contains("\"c6\"")),
            "{screen}"
        );
        assert_eq!(app.selected_sub, Some(SubRowId::Cache));
    }

    #[test]
    fn column_picker_keybindings_and_click_outside_close_without_quitting() {
        use comb_ui::ui::render;
        use ratatui::backend::TestBackend;

        let mut app = AppState::new();
        let (cmd_tx, _cmd_rx) = mpsc::channel();
        let mut saved_filter = String::new();
        let draw = |app: &mut AppState| {
            let backend = TestBackend::new(120, 24);
            let mut terminal = Terminal::new(backend).expect("test terminal");
            terminal.draw(|f| render(f, app)).expect("draw");
        };

        // 'C' opens the column picker.
        assert!(!handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('C'), KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        ));
        assert!(app.columns_open);
        draw(&mut app);
        assert!(app.columns_area.is_some());

        // '4' directly toggles AGE (index 3, off by default -> on).
        assert!(!handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('4'), KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        ));
        assert!(app.is_col_visible(OptionalCol::Age, true));

        // 'j' moves to POLL (index 4), Space toggles it on.
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        assert!(app.is_col_visible(OptionalCol::Poll, true));

        // 'r' resets back to auto defaults.
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        assert!(app.col_overrides.is_empty());
        assert!(!app.is_col_visible(OptionalCol::Age, true));
        assert!(!app.is_col_visible(OptionalCol::Poll, true));

        // 'q' closes the picker without quitting the app.
        assert!(!handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        ));
        assert!(!app.columns_open);

        // Re-open and click outside to close.
        app.columns_open = true;
        draw(&mut app);
        handle_mouse(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 0,
                row: 0,
                modifiers: KeyModifiers::NONE,
            },
            &mut saved_filter,
            &cmd_tx,
        );
        assert!(!app.columns_open);
    }

    #[test]
    fn t_key_toggles_time_mode_between_smart_and_seconds() {
        use comb_ui::rows::TimeMode;

        let mut app = AppState::new();
        assert_eq!(app.time_mode, TimeMode::Smart);

        let (cmd_tx, _cmd_rx) = mpsc::channel();
        let mut saved_filter = String::new();

        assert!(!handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        ));
        assert_eq!(app.time_mode, TimeMode::Seconds);

        assert!(!handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        ));
        assert_eq!(app.time_mode, TimeMode::Smart);
    }

    #[test]
    fn v_key_cycles_view_mode_tree_sourced_flat_and_esc_collapses_tree() {
        use comb_ui::app::{Snapshot, ViewMode};
        use libbeachcomber::protocol::CacheRow;

        let mut app = AppState::new();
        assert_eq!(app.view_mode, ViewMode::Tree);
        app.apply_snapshot(Snapshot {
            rows: vec![CacheRow {
                provider: "showcase".into(),
                field: "cluster.healthy".into(),
                value: serde_json::json!(true),
                ..CacheRow::default()
            }],
            ..Snapshot::default()
        });

        let (cmd_tx, _cmd_rx) = mpsc::channel();
        let mut saved_filter = String::new();

        // Enter expands provider in default Tree view; Esc collapses it.
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        assert!(app.expanded_tree_nodes.contains("showcase"));
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        assert!(app.expanded_tree_nodes.is_empty());

        // 'v' cycles Tree -> Sourced -> Flat -> Tree.
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('v'), KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        assert_eq!(app.view_mode, ViewMode::Sourced);
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('v'), KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        assert_eq!(app.view_mode, ViewMode::Flat);
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('v'), KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        assert_eq!(app.view_mode, ViewMode::Tree);
    }

    #[test]
    fn trust_review_modal_state_machine_stages_cycles_cancels_and_commits_pinned_sha() {
        use beachcomber::trust::Decision;
        use beachcomber::trust::ui::ExpandLevel;
        use comb_ui::app::{DisplayEntry, Snapshot, ViewMode};
        use libbeachcomber::protocol::{CacheRow, PendingTrustItem};

        let p1 = PendingTrustItem {
            kind: "put".into(),
            scope: "put:tools:template@~".into(),
            provider: "tools".into(),
            leaf: "greet".into(),
            path: None,
            text: "{{ _.exec('echo hi') }}".into(),
            was: None,
            sha256: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            calls: vec!["exec".into()],
            detail: None,
        };
        let p2 = PendingTrustItem {
            kind: "file".into(),
            scope: "/proj/.comb.toml".into(),
            provider: "git".into(),
            leaf: "client.providers.git.template.url".into(),
            path: Some("/proj".into()),
            text: "{{ _.url('https://example.com') }}".into(),
            was: None,
            sha256: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
            calls: vec!["url".into()],
            detail: Some("~/proj/.comb.toml".into()),
        };

        let mut app = AppState::new();
        app.set_view_mode(ViewMode::Sourced);
        app.apply_snapshot(Snapshot {
            rows: vec![CacheRow {
                provider: "git".into(),
                field: "branch".into(),
                value: serde_json::json!("main"),
                ..CacheRow::default()
            }],
            pending_trust: vec![p1.clone(), p2.clone()],
            ..Snapshot::default()
        });

        let (cmd_tx, cmd_rx) = mpsc::channel();
        let mut saved_filter = String::new();

        // Pressing 'a' / 'd' in the main table must NEVER emit ApplyTrustDecisions.
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        assert!(cmd_rx.try_recv().is_err());

        // 'U' toggles untrusted-only filter and focuses the first untrusted row.
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('U'), KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        assert!(app.filter_untrusted_only);
        assert!(matches!(
            app.selected_display_entry(),
            Some(DisplayEntry::Untrusted { trust_idx: 0, .. })
        ));

        // 'T' opens the Trust Review Modal focused on item 0.
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('T'), KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        assert!(app.trust_modal.is_some());
        assert_eq!(app.trust_modal.as_ref().unwrap().cursor, 0);

        // 'e' / 'Space' cycles Compact -> Full -> Cascade -> Compact.
        assert_eq!(
            app.trust_modal.as_ref().unwrap().current().unwrap().expand,
            ExpandLevel::Compact
        );
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        assert_eq!(
            app.trust_modal.as_ref().unwrap().current().unwrap().expand,
            ExpandLevel::Full
        );
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        assert_eq!(
            app.trust_modal.as_ref().unwrap().current().unwrap().expand,
            ExpandLevel::Cascade
        );
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        assert_eq!(
            app.trust_modal.as_ref().unwrap().current().unwrap().expand,
            ExpandLevel::Compact
        );

        // 'a' stages approve without committing; 'u' clears; 'A'/'D' stage all; Esc cancels without emitting.
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        assert_eq!(app.trust_modal.as_ref().unwrap().counts(), (1, 0, 1));
        assert!(cmd_rx.try_recv().is_err());

        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        assert_eq!(app.trust_modal.as_ref().unwrap().counts(), (0, 0, 2));

        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('A'), KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        assert_eq!(app.trust_modal.as_ref().unwrap().counts(), (2, 0, 0));

        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        assert!(app.trust_modal.is_none());
        assert!(cmd_rx.try_recv().is_err());

        // Re-open, stage item 0 approve, Tab to item 1, stage deny, press Enter -> emits ApplyTrustDecisions.
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('T'), KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        assert_eq!(app.trust_modal.as_ref().unwrap().cursor, 1);
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        assert!(app.trust_modal.is_none());
        let cmd = cmd_rx
            .try_recv()
            .expect("Enter with staged decisions must emit ApplyTrustDecisions");
        assert_eq!(
            cmd,
            WorkerCmd::ApplyTrustDecisions(vec![(p1, Decision::Approve), (p2, Decision::Deny)])
        );
    }
}

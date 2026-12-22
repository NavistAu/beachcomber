//! `comb-ui` (`combtop`) — live interactive terminal UI for the beachcomber daemon.

use clap::{Parser, ValueEnum};
use comb_ui::app::{AppState, DetailTab, WorkerCmd, row_key};
use comb_ui::rows::SortCol;
use comb_ui::ui::{flatten_json_tree, render};
use comb_ui::worker::{WorkerConfig, spawn_worker};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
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
    let _ = execute!(stdout, crossterm::cursor::Show, LeaveAlternateScreen);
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
        if let Err(err) = execute!(stdout, EnterAlternateScreen) {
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
    let color = resolve_color(
        cli.color,
        no_color.as_deref(),
        clicolor_force.as_deref(),
        io::stdout().is_terminal(),
    );

    let mut app = AppState::new();
    app.all = cli.all;
    app.include_filters = cli.include;
    app.exclude_filters = cli.exclude;
    app.sort_col = cli.sort;
    app.cwd = cwd.clone();
    app.scope_to_cwd = scope_to_cwd;
    app.ascii = cli.ascii;
    app.color = color;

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
            if let Some(cmd) = app.handle_worker_msg(msg) {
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

        if event::poll(poll_timeout)?
            && let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
            && handle_key(&mut app, key, page_size, &mut saved_filter, &cmd_tx)
        {
            let _ = cmd_tx.send(WorkerCmd::Shutdown);
            break;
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

    if app.help_open {
        match key.code {
            KeyCode::Char('?') | KeyCode::Esc | KeyCode::Char('q') => {
                app.help_open = false;
            }
            _ => {}
        }
        return false;
    }

    let prev_visible_key = app.selected_row().map(row_key);

    if app.filter_editing {
        match key.code {
            KeyCode::Enter => {
                app.filter_editing = false;
            }
            KeyCode::Esc => {
                app.filter_expr = saved_filter.clone();
                app.filter_editing = false;
                app.rebuild_view();
            }
            KeyCode::Backspace => {
                app.filter_expr.pop();
                app.rebuild_view();
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                app.filter_expr.clear();
                app.rebuild_view();
            }
            KeyCode::Char(c) => {
                app.filter_expr.push(c);
                app.rebuild_view();
            }
            _ => {}
        }
        if app.detail_open && app.selected_row().map(row_key) != prev_visible_key {
            app.reset_value_tree_cursor();
            if let Some(cmd) = app.fetch_detail_cmd_for_selected() {
                let _ = cmd_tx.send(cmd);
            }
        }
        return false;
    }

    app.notice = None;
    let mut force_detail_refresh = false;

    match key.code {
        KeyCode::Char('q') => return true,
        KeyCode::Char('?') => {
            app.help_open = true;
        }
        KeyCode::Char('/') => {
            *saved_filter = app.filter_expr.clone();
            app.filter_editing = true;
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if app.detail_open && app.detail_focused && app.detail_tab == DetailTab::Value {
                move_value_tree(app, 1);
            } else {
                app.select_next();
            }
        }
        KeyCode::Up | KeyCode::Char('k') => {
            if app.detail_open && app.detail_focused && app.detail_tab == DetailTab::Value {
                move_value_tree(app, -1);
            } else {
                app.select_prev();
            }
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
            if !app.detail_open {
                if let Some(cmd) = app.toggle_detail() {
                    let _ = cmd_tx.send(cmd);
                }
            } else if !app.detail_focused {
                app.detail_focused = true;
            } else if app.detail_tab == DetailTab::Value {
                toggle_value_tree_node(app);
            } else {
                app.detail_focused = false;
            }
        }
        KeyCode::Char('1') => {
            select_detail_tab(app, DetailTab::Value, cmd_tx);
        }
        KeyCode::Char('2') => {
            select_detail_tab(app, DetailTab::Layers, cmd_tx);
        }
        KeyCode::Char('3') => {
            select_detail_tab(app, DetailTab::Stats, cmd_tx);
        }
        KeyCode::Tab if app.detail_open => {
            let next = match app.detail_tab {
                DetailTab::Value => DetailTab::Layers,
                DetailTab::Layers => DetailTab::Stats,
                DetailTab::Stats | DetailTab::History => DetailTab::Value,
            };
            app.detail_tab = next;
        }
        KeyCode::BackTab if app.detail_open => {
            let prev = match app.detail_tab {
                DetailTab::Value => DetailTab::Stats,
                DetailTab::Layers => DetailTab::Value,
                DetailTab::Stats | DetailTab::History => DetailTab::Layers,
            };
            app.detail_tab = prev;
        }
        KeyCode::Esc => {
            if app.detail_focused {
                app.detail_focused = false;
            } else if app.detail_open {
                app.detail_open = false;
            } else if !app.filter_expr.is_empty() {
                app.filter_expr.clear();
                app.rebuild_view();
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
        KeyCode::Char(' ') => {
            force_detail_refresh = app.toggle_pause();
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
        _ => {}
    }

    let new_visible_key = app.selected_row().map(row_key);
    if app.detail_open && (new_visible_key != prev_visible_key || force_detail_refresh) {
        if new_visible_key != prev_visible_key {
            app.reset_value_tree_cursor();
        }
        if let Some(cmd) = app.fetch_detail_cmd_for_selected() {
            let _ = cmd_tx.send(cmd);
        }
    }

    false
}

fn select_detail_tab(app: &mut AppState, tab: DetailTab, cmd_tx: &mpsc::Sender<WorkerCmd>) {
    app.detail_tab = tab;
    if !app.detail_open
        && let Some(cmd) = app.toggle_detail()
    {
        let _ = cmd_tx.send(cmd);
    }
}

fn move_value_tree(app: &mut AppState, delta: isize) {
    let Some(row) = app.selected_row() else {
        return;
    };
    let len = flatten_json_tree(&row.value, &app.value_tree_collapsed, app.ascii).len();
    if len == 0 {
        app.value_tree_selected = 0;
        return;
    }
    let next = (app.value_tree_selected as isize + delta).clamp(0, (len - 1) as isize);
    app.value_tree_selected = next as usize;
}

fn toggle_value_tree_node(app: &mut AppState) {
    let Some(row) = app.selected_row() else {
        return;
    };
    let tree = flatten_json_tree(&row.value, &app.value_tree_collapsed, app.ascii);
    let Some(node) = tree.get(app.value_tree_selected) else {
        return;
    };
    if !node.collapsible {
        return;
    }
    if !app.value_tree_collapsed.remove(&node.path) {
        app.value_tree_collapsed.insert(node.path.clone());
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
    }

    #[test]
    fn cli_inspect_without_dir_defaults_to_dot() {
        let cli = Cli::try_parse_from(["comb-ui", "--inspect"]).expect("parse --inspect");
        assert_eq!(cli.inspect, Some(PathBuf::from(".")));
    }

    #[test]
    fn filter_edit_sends_fetch_detail_when_selection_changes_while_detail_open() {
        use comb_ui::app::Snapshot;
        use libbeachcomber::protocol::CacheRow;

        let mut app = AppState::new();
        app.apply_snapshot(Snapshot {
            rows: vec![
                CacheRow {
                    provider: "aws".into(),
                    field: "profile".into(),
                    value: serde_json::json!("dev"),
                    ..CacheRow::default()
                },
                CacheRow {
                    provider: "git".into(),
                    field: "branch".into(),
                    value: serde_json::json!("main"),
                    ..CacheRow::default()
                },
            ],
            ..Snapshot::default()
        });
        assert!(app.toggle_detail().is_some());
        assert_eq!(app.selected_row().map(|r| r.provider.as_str()), Some("aws"));

        let (cmd_tx, cmd_rx) = mpsc::channel();
        let mut saved_filter = String::new();
        app.filter_editing = true;
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE),
            10,
            &mut saved_filter,
            &cmd_tx,
        );
        assert_eq!(app.selected_row().map(|r| r.provider.as_str()), Some("git"));
        let cmd = cmd_rx
            .try_recv()
            .expect("filter edit shifting selection must emit FetchDetail");
        assert!(
            matches!(cmd, WorkerCmd::FetchDetail { ref provider, .. } if provider == "git"),
            "expected FetchDetail for git, got {cmd:?}"
        );
    }
}

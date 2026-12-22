//! `ratatui` rendering for `combtop` (`comb-ui`): header bar, filter bar,
//! main table with row-flash highlights, collapsible Value tree / Layers /
//! Stats+History detail pane, and `?` help modal.

use crate::app::{AppState, ConnectionMode, DetailTab, row_key};
use crate::rows::{
    format_age, format_age_with_polls, format_poll, format_run, format_ttl, sanitize_cell,
    shown_path, shown_value,
};
use libbeachcomber::path::Home;
use libbeachcomber::protocol::{CacheRow, RowKind};
use libbeachcomber::render;
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::border;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Clear, Paragraph, Row, Table, Wrap};
use std::collections::HashSet;
use std::time::Duration;
use unicode_width::UnicodeWidthStr;

const ASCII_BORDER: border::Set = border::Set {
    top_left: "+",
    top_right: "+",
    bottom_left: "+",
    bottom_right: "+",
    vertical_left: "|",
    vertical_right: "|",
    horizontal_top: "-",
    horizontal_bottom: "-",
};

/// One flattened display line in the `[1] Value` collapsible JSON tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonTreeLine {
    /// Stable node path (e.g. `"$"`, `"$.nested"`, `"$.items[0]"`).
    pub path: String,
    /// Rendered display text for this line.
    pub text: String,
    /// True if this line is an object or array header that can be collapsed/expanded.
    pub collapsible: bool,
    /// True if this node is currently collapsed.
    pub collapsed: bool,
}

/// Flatten a JSON value into display lines, respecting `collapsed` node paths.
pub fn flatten_json_tree(
    value: &serde_json::Value,
    collapsed: &HashSet<String>,
    ascii: bool,
) -> Vec<JsonTreeLine> {
    let mut out = Vec::new();
    push_json_node("$", None, value, 0, collapsed, ascii, &mut out);
    out
}

fn push_json_node(
    path: &str,
    label: Option<&str>,
    value: &serde_json::Value,
    indent: usize,
    collapsed: &HashSet<String>,
    ascii: bool,
    out: &mut Vec<JsonTreeLine>,
) {
    let pad = "  ".repeat(indent);
    let (open_glyph, closed_glyph, ellipsis) = if ascii {
        ("v", ">", "...")
    } else {
        ("▾", "▸", "…")
    };
    let key_prefix = label.map_or_else(String::new, |k| format!("{k}: "));

    match value {
        serde_json::Value::Object(map) if !map.is_empty() => {
            let is_collapsed = collapsed.contains(path);
            if is_collapsed {
                let noun = if map.len() == 1 { "key" } else { "keys" };
                out.push(JsonTreeLine {
                    path: path.to_string(),
                    text: format!(
                        "{pad}{closed_glyph} {key_prefix}{{{ellipsis}}} ({} {noun})",
                        map.len()
                    ),
                    collapsible: true,
                    collapsed: true,
                });
            } else {
                out.push(JsonTreeLine {
                    path: path.to_string(),
                    text: format!("{pad}{open_glyph} {key_prefix}{{"),
                    collapsible: true,
                    collapsed: false,
                });
                for (k, v) in map {
                    let child_path = format!("{path}.{k}");
                    push_json_node(&child_path, Some(k), v, indent + 1, collapsed, ascii, out);
                }
                out.push(JsonTreeLine {
                    path: format!("{path}.__close"),
                    text: format!("{pad}  }}"),
                    collapsible: false,
                    collapsed: false,
                });
            }
        }
        serde_json::Value::Array(items) if !items.is_empty() => {
            let is_collapsed = collapsed.contains(path);
            if is_collapsed {
                let noun = if items.len() == 1 { "item" } else { "items" };
                out.push(JsonTreeLine {
                    path: path.to_string(),
                    text: format!(
                        "{pad}{closed_glyph} {key_prefix}[{ellipsis}] ({} {noun})",
                        items.len()
                    ),
                    collapsible: true,
                    collapsed: true,
                });
            } else {
                out.push(JsonTreeLine {
                    path: path.to_string(),
                    text: format!("{pad}{open_glyph} {key_prefix}["),
                    collapsible: true,
                    collapsed: false,
                });
                for (idx, item) in items.iter().enumerate() {
                    let child_path = format!("{path}[{idx}]");
                    let idx_label = format!("[{idx}]");
                    push_json_node(
                        &child_path,
                        Some(&idx_label),
                        item,
                        indent + 1,
                        collapsed,
                        ascii,
                        out,
                    );
                }
                out.push(JsonTreeLine {
                    path: format!("{path}.__close"),
                    text: format!("{pad}  ]"),
                    collapsible: false,
                    collapsed: false,
                });
            }
        }
        _ => {
            let leaf = match value {
                serde_json::Value::String(s) => format!("{:?}", s),
                other => other.to_string(),
            };
            out.push(JsonTreeLine {
                path: path.to_string(),
                text: format!("{pad}  {key_prefix}{leaf}"),
                collapsible: false,
                collapsed: false,
            });
        }
    }
}

#[derive(Clone, Copy)]
struct Theme {
    color: bool,
}

impl Theme {
    fn new(color: bool) -> Self {
        Self { color }
    }

    fn bold(&self) -> Style {
        Style::default().add_modifier(Modifier::BOLD)
    }

    fn dim(&self) -> Style {
        if self.color {
            Style::default().fg(Color::DarkGray)
        } else {
            Style::default().add_modifier(Modifier::DIM)
        }
    }

    fn title(&self) -> Style {
        if self.color {
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            self.bold()
        }
    }

    fn header_bg(&self) -> Style {
        if self.color {
            Style::default().fg(Color::White).bg(Color::Rgb(28, 32, 42))
        } else {
            Style::default()
        }
    }

    fn badge_live(&self) -> Style {
        if self.color {
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD)
        } else {
            self.bold()
        }
    }

    fn badge_polling(&self) -> Style {
        if self.color {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            self.bold()
        }
    }

    fn badge_paused(&self) -> Style {
        if self.color {
            Style::default()
                .fg(Color::Magenta)
                .add_modifier(Modifier::BOLD)
        } else {
            self.bold()
        }
    }

    fn badge_disconnected(&self) -> Style {
        if self.color {
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)
        } else {
            self.bold()
        }
    }

    fn warn(&self) -> Style {
        if self.color {
            Style::default().fg(Color::Yellow)
        } else {
            Style::default()
        }
    }

    fn error(&self) -> Style {
        if self.color {
            Style::default().fg(Color::Red)
        } else {
            Style::default()
        }
    }

    fn accent(&self) -> Style {
        if self.color {
            Style::default().fg(Color::Cyan)
        } else {
            Style::default()
        }
    }

    fn active(&self) -> Style {
        if self.color {
            Style::default().fg(Color::LightGreen)
        } else {
            Style::default()
        }
    }

    fn decay_warn(&self) -> Style {
        if self.color {
            Style::default().fg(Color::LightYellow)
        } else {
            Style::default()
        }
    }

    fn value_flash(&self) -> Style {
        if self.color {
            Style::default()
                .fg(Color::LightCyan)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().add_modifier(Modifier::BOLD)
        }
    }

    fn selected(&self) -> Style {
        if self.color {
            Style::default()
                .bg(Color::Rgb(42, 54, 72))
                .fg(Color::White)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().add_modifier(Modifier::REVERSED)
        }
    }

    fn table_header(&self) -> Style {
        if self.color {
            Style::default()
                .fg(Color::Gray)
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        } else {
            Style::default().add_modifier(Modifier::BOLD)
        }
    }

    fn tab_active(&self) -> Style {
        if self.color {
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        } else {
            Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        }
    }

    fn border(&self, focused: bool) -> Style {
        if focused { self.title() } else { self.dim() }
    }
}

fn bordered_block(ascii: bool) -> Block<'static> {
    let block = Block::default().borders(Borders::ALL);
    if ascii {
        block.border_set(ASCII_BORDER)
    } else {
        block
    }
}

/// Render the entire `combtop` UI into `frame`.
pub fn render(frame: &mut Frame, app: &mut AppState) {
    let area = frame.area();
    if area.width == 0 || area.height == 0 {
        return;
    }

    let theme = Theme::new(app.color);
    let home = Home::from_env();

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Header
            Constraint::Length(1), // Filter & sort bar
            Constraint::Min(3),    // Main table (+ optional detail pane)
            Constraint::Length(1), // Footer
        ])
        .split(area);

    render_header(frame, chunks[0], app, &theme, &home);
    render_filter_bar(frame, chunks[1], app, &theme);

    let show_detail = app.detail_open && app.selected_row().is_some() && chunks[2].height >= 8;
    if show_detail {
        let split = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
            .split(chunks[2]);
        render_table(frame, split[0], app, &theme, &home);
        render_detail(frame, split[1], app, &theme, &home);
    } else {
        render_table(frame, chunks[2], app, &theme, &home);
    }

    render_footer(frame, chunks[3], app, &theme);

    if app.help_open {
        render_help_modal(frame, area, app, &theme);
    }
}

fn render_header(frame: &mut Frame, area: Rect, app: &AppState, theme: &Theme, home: &Home) {
    let mut left_spans = vec![Span::styled(" combtop ", theme.title())];

    let version = app
        .health
        .as_ref()
        .map(|h| h.version.as_str())
        .or_else(|| app.hello.as_ref().map(|h| h.daemon_version.as_str()));
    if let Some(ver) = version {
        let formatted = if ver.starts_with('v') {
            ver.to_string()
        } else {
            format!("v{ver}")
        };
        left_spans.push(Span::raw(format!(" {formatted} ")));
    }

    if let Some(health) = app.health.as_ref() {
        left_spans.push(Span::raw(format!(" pid {} ", health.pid)));
        let up = render::duration(Duration::from_secs(health.uptime_secs));
        left_spans.push(Span::raw(format!(" up {up} ")));

        let watch_style = if health.watch_backend == "native" {
            Style::default()
        } else {
            theme.warn()
        };
        left_spans.push(Span::styled(
            format!(" watch:{} ", health.watch_backend),
            watch_style,
        ));

        let bad_verdicts = health.verdicts.iter().filter(|v| v.level != "PASS").count();
        if bad_verdicts > 0 {
            left_spans.push(Span::styled(
                format!(" !{bad_verdicts} warn "),
                theme.warn(),
            ));
        }
    }

    if !app.config_errors.is_empty() {
        left_spans.push(Span::styled(
            format!(" cfg:{} err ", app.config_errors.len()),
            theme.error(),
        ));
    }

    let row_count = if app.visible.len() == app.rows.len() {
        format!(" {} rows ", app.visible.len())
    } else {
        format!(" {}/{} rows ", app.visible.len(), app.rows.len())
    };
    left_spans.push(Span::raw(row_count));

    let scope = if app.scope_to_cwd {
        match app.cwd.as_deref() {
            Some(dir) => format!(" [cwd: {}] ", home.compact(dir)),
            None => " [cwd] ".to_string(),
        }
    } else {
        " [global] ".to_string()
    };
    left_spans.push(Span::styled(scope, theme.accent()));

    let mut right_spans = Vec::new();
    let mut right_width: usize = 0;
    if app.paused {
        let paused_text = " [paused] ";
        right_width += UnicodeWidthStr::width(paused_text);
        right_spans.push(Span::styled(paused_text, theme.badge_paused()));
    }

    let (conn_label, conn_style) = match app.connection {
        ConnectionMode::Live => ("[live]", theme.badge_live()),
        ConnectionMode::Polling => ("[polling]", theme.badge_polling()),
        ConnectionMode::Disconnected => ("[disconnected]", theme.badge_disconnected()),
    };
    let conn_text = format!(" {conn_label} ");
    right_width += UnicodeWidthStr::width(conn_text.as_str());
    right_spans.push(Span::styled(conn_text, conn_style));

    let badge_w = (right_width as u16).min(area.width);
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(0), Constraint::Length(badge_w)])
        .split(area);

    let left = Paragraph::new(Line::from(left_spans)).style(theme.header_bg());
    let right = Paragraph::new(Line::from(right_spans)).style(theme.header_bg());
    frame.render_widget(left, cols[0]);
    frame.render_widget(right, cols[1]);
}

fn render_filter_bar(frame: &mut Frame, area: Rect, app: &AppState, theme: &Theme) {
    let arrow = match (app.sort_desc, app.ascii) {
        (false, false) => "↑",
        (true, false) => "↓",
        (false, true) => "^",
        (true, true) => "v",
    };
    let all_label = if app.all { "on" } else { "off" };
    let right_text = format!(
        "sort: {} {}  [a]ll:{} ",
        app.sort_col.name(),
        arrow,
        all_label
    );
    let right_width = (UnicodeWidthStr::width(right_text.as_str()) as u16).min(area.width);

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(1), Constraint::Length(right_width)])
        .split(area);

    let filter_style = if app.filter_editing {
        theme.title()
    } else if app.filter_expr.is_empty() {
        theme.dim()
    } else {
        Style::default()
    };
    let left_line = if app.filter_expr.is_empty() && !app.filter_editing {
        Line::from(Span::styled(
            sanitize_cell(
                " / filter: (press / to filter; p/P provider, d/D path)",
                cols[0].width as usize,
                app.ascii,
            ),
            filter_style,
        ))
    } else if app.filter_expr.is_empty() && app.filter_editing {
        let prefix = " / filter: _";
        let hint = "  (text or key=val / key!=val: provider, field, source, path, value, lifecycle, facet)";
        let prefix_w = UnicodeWidthStr::width(prefix);
        let avail_hint = (cols[0].width as usize).saturating_sub(prefix_w);
        if avail_hint >= 8 {
            Line::from(vec![
                Span::styled(prefix, filter_style),
                Span::styled(sanitize_cell(hint, avail_hint, app.ascii), theme.dim()),
            ])
        } else {
            Line::from(Span::styled(
                sanitize_cell(prefix, cols[0].width as usize, app.ascii),
                filter_style,
            ))
        }
    } else {
        let cursor = if app.filter_editing { "_" } else { "" };
        let text = format!(" / filter: {}{cursor}", app.filter_expr);
        Line::from(Span::styled(
            sanitize_cell(&text, cols[0].width as usize, app.ascii),
            filter_style,
        ))
    };
    let left = Paragraph::new(left_line);
    let right = Paragraph::new(Line::from(Span::styled(right_text, theme.dim())));
    frame.render_widget(left, cols[0]);
    frame.render_widget(right, cols[1]);
}

fn render_table(frame: &mut Frame, area: Rect, app: &mut AppState, theme: &Theme, home: &Home) {
    let wide = area.width >= 112;
    let highlight_sym = if app.ascii { "> " } else { "▶ " };
    let usable_w = area.width.saturating_sub(2) as usize;

    let (headers, widths): (Vec<&str>, Vec<usize>) = if wide {
        let fixed = 12 + 12 + 13 + 16 + 7 + 6 + 16 + 7; // sum = 89 + 8 gaps
        let value_w = usable_w.saturating_sub(fixed + 8).max(12);
        (
            vec![
                "PROVIDER", "FIELD", "SOURCE", "VALUE", "PATH", "AGE", "POLL", "TTL", "RUN",
            ],
            vec![12, 12, 13, value_w, 16, 7, 6, 16, 7],
        )
    } else {
        let fixed = 10 + 10 + 6 + 5 + 11; // sum = 42 + 5 gaps
        let value_w = usable_w.saturating_sub(fixed + 5).max(8);
        (
            vec!["PROVIDER", "FIELD", "VALUE", "AGE", "POLL", "TTL"],
            vec![10, 10, value_w, 6, 5, 11],
        )
    };

    let constraints: Vec<Constraint> = widths
        .iter()
        .map(|&w| Constraint::Length(w as u16))
        .collect();

    if app.visible.is_empty() {
        let header_row = Row::new(headers.into_iter().map(Cell::from)).style(theme.table_header());
        let empty_table = Table::new(Vec::<Row>::new(), constraints).header(header_row);
        frame.render_widget(empty_table, area);

        if area.height >= 3 {
            let msg = if app.rows.is_empty() {
                if app.connection == ConnectionMode::Disconnected {
                    "No cached rows (disconnected — waiting for daemon...)"
                } else {
                    "No cached rows"
                }
            } else {
                "No rows match current filter"
            };
            let msg_area = Rect {
                x: area.x + 2,
                y: area.y + 2,
                width: area.width.saturating_sub(4),
                height: area.height.saturating_sub(2),
            };
            let placeholder =
                Paragraph::new(sanitize_cell(msg, msg_area.width as usize, app.ascii))
                    .style(theme.dim());
            frame.render_widget(placeholder, msg_area);
        }
        app.table_state.select(None);
        return;
    }

    let disconnected = app.connection == ConnectionMode::Disconnected;
    let ascii = app.ascii;
    let now_unix_ms = app.now_unix_ms;

    let table_rows: Vec<Row> = app
        .visible
        .iter()
        .map(|&idx| {
            let row = &app.rows[idx];
            let key = row_key(row);
            let flashing = app.is_flashing(&key);
            let muted = disconnected || row.shadowed;

            let val_raw = shown_value(row).unwrap_or_else(|| "-".to_string());
            let age_raw = format_age_with_polls(row.age_ms, row.polls_elapsed, ascii);
            let poll_raw = format_poll(row, now_unix_ms);
            let ttl_raw = format_ttl(row, ascii);

            let prov_s = if muted { theme.dim() } else { Style::default() };
            let field_s = prov_s;
            let src_s = source_cell_style(row, muted, theme);
            let val_s = value_cell_style(row, &val_raw, muted, flashing, theme);
            let path_s = theme.dim();
            let age_s = if muted || age_raw == "-" {
                theme.dim()
            } else {
                Style::default()
            };
            let poll_s = poll_cell_style(row, &poll_raw, muted, theme);
            let ttl_s = ttl_cell_style(row, muted, theme);

            let cells: Vec<Cell> = if wide {
                let path_raw = shown_path(row.path.as_deref(), home);
                let run_raw = format_run(row);
                let run_s = run_cell_style(row, &run_raw, muted, theme);
                vec![
                    Cell::from(sanitize_cell(&row.provider, widths[0], ascii)).style(prov_s),
                    Cell::from(sanitize_cell(&row.field, widths[1], ascii)).style(field_s),
                    Cell::from(sanitize_cell(&row.source, widths[2], ascii)).style(src_s),
                    Cell::from(sanitize_cell(&val_raw, widths[3], ascii)).style(val_s),
                    Cell::from(sanitize_cell(&path_raw, widths[4], ascii)).style(path_s),
                    Cell::from(sanitize_cell(&age_raw, widths[5], ascii)).style(age_s),
                    Cell::from(sanitize_cell(&poll_raw, widths[6], ascii)).style(poll_s),
                    Cell::from(sanitize_cell(&ttl_raw, widths[7], ascii)).style(ttl_s),
                    Cell::from(sanitize_cell(&run_raw, widths[8], ascii)).style(run_s),
                ]
            } else {
                vec![
                    Cell::from(sanitize_cell(&row.provider, widths[0], ascii)).style(prov_s),
                    Cell::from(sanitize_cell(&row.field, widths[1], ascii)).style(field_s),
                    Cell::from(sanitize_cell(&val_raw, widths[2], ascii)).style(val_s),
                    Cell::from(sanitize_cell(&age_raw, widths[3], ascii)).style(age_s),
                    Cell::from(sanitize_cell(&poll_raw, widths[4], ascii)).style(poll_s),
                    Cell::from(sanitize_cell(&ttl_raw, widths[5], ascii)).style(ttl_s),
                ]
            };

            Row::new(cells)
        })
        .collect();

    let header_row = Row::new(headers.into_iter().map(Cell::from)).style(theme.table_header());
    let table = Table::new(table_rows, constraints)
        .header(header_row)
        .column_spacing(1)
        .highlight_symbol(highlight_sym)
        .row_highlight_style(theme.selected());

    app.table_state
        .select(Some(app.selected.min(app.visible.len() - 1)));
    frame.render_stateful_widget(table, area, &mut app.table_state);
}

fn source_cell_style(row: &CacheRow, muted: bool, theme: &Theme) -> Style {
    if muted {
        return theme.dim();
    }
    if matches!(row.kind, Some(RowKind::Rendered)) || row.source == "memo" {
        return theme.accent();
    }
    if matches!(row.kind, Some(RowKind::Static)) {
        return theme.dim();
    }
    Style::default()
}

fn value_cell_style(
    row: &CacheRow,
    val_raw: &str,
    muted: bool,
    flashing: bool,
    theme: &Theme,
) -> Style {
    if muted {
        return theme.dim();
    }
    if row.failure.is_some() {
        return theme.error();
    }
    if flashing {
        return theme.value_flash();
    }
    if val_raw == "-" {
        return theme.dim();
    }
    if matches!(row.kind, Some(RowKind::Rendered)) {
        return theme.accent();
    }
    Style::default()
}

fn poll_cell_style(row: &CacheRow, poll_raw: &str, muted: bool, theme: &Theme) -> Style {
    if muted || poll_raw == "-" {
        return theme.dim();
    }
    if row.failure.is_some() {
        return theme.error();
    }
    Style::default()
}

fn ttl_cell_style(row: &CacheRow, muted: bool, theme: &Theme) -> Style {
    if muted {
        return theme.dim();
    }
    if row.failure.is_some() {
        return theme.error();
    }
    match row.kind {
        Some(RowKind::Lifecycle { decay: 0, .. }) => theme.active(),
        Some(RowKind::Lifecycle { decay, depth, .. }) => {
            let rem = depth.saturating_sub(decay);
            match rem {
                0 => theme.error(),
                1 => theme.decay_warn(),
                2 => theme.warn(),
                _ => theme.dim(),
            }
        }
        Some(RowKind::Once) => theme.accent(),
        Some(RowKind::Static | RowKind::Transient | RowKind::Rendered) | None => theme.dim(),
    }
}

fn run_cell_style(row: &CacheRow, run_raw: &str, muted: bool, theme: &Theme) -> Style {
    if muted || run_raw == "-" {
        return theme.dim();
    }
    if row.slow || row.warn.is_some() {
        return theme.warn();
    }
    theme.active()
}

fn render_detail(frame: &mut Frame, area: Rect, app: &mut AppState, theme: &Theme, home: &Home) {
    let Some(row) = app.selected_row().cloned() else {
        return;
    };

    let key_title = if row.field.is_empty() {
        row.provider.clone()
    } else {
        format!("{}.{}", row.provider, row.field)
    };
    let path_str = shown_path(row.path.as_deref(), home);

    let tab1_style = if app.detail_tab == DetailTab::Value {
        theme.tab_active()
    } else {
        theme.dim()
    };
    let tab2_style = if app.detail_tab == DetailTab::Layers {
        theme.tab_active()
    } else {
        theme.dim()
    };
    let tab3_style = if matches!(app.detail_tab, DetailTab::Stats | DetailTab::History) {
        theme.tab_active()
    } else {
        theme.dim()
    };

    let sep = if app.ascii { " -- " } else { " ── " };
    let title = Line::from(vec![
        Span::styled(format!(" {key_title} @ {path_str}{sep}"), theme.bold()),
        Span::styled("[1] Value", tab1_style),
        Span::raw("  "),
        Span::styled("[2] Layers", tab2_style),
        Span::raw("  "),
        Span::styled("[3] Stats/History", tab3_style),
        Span::raw(" "),
    ]);

    let block = bordered_block(app.ascii)
        .title(title)
        .border_style(theme.border(app.detail_focused));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    match app.detail_tab {
        DetailTab::Value => render_detail_value(frame, inner, &row, app, theme),
        DetailTab::Layers => render_detail_layers(frame, inner, app, theme, home),
        DetailTab::Stats | DetailTab::History => {
            render_detail_stats_history(frame, inner, &row, app, theme)
        }
    }
}

fn render_detail_value(
    frame: &mut Frame,
    area: Rect,
    row: &CacheRow,
    app: &mut AppState,
    theme: &Theme,
) {
    let tree = flatten_json_tree(&row.value, &app.value_tree_collapsed, app.ascii);
    if tree.is_empty() {
        return;
    }
    if app.value_tree_selected >= tree.len() {
        app.value_tree_selected = tree.len() - 1;
    }

    let visible_h = area.height as usize;
    let start = if app.value_tree_selected >= visible_h {
        app.value_tree_selected + 1 - visible_h
    } else {
        0
    };

    let lines: Vec<Line> = tree
        .iter()
        .enumerate()
        .skip(start)
        .take(visible_h)
        .map(|(i, item)| {
            let text = sanitize_cell(&item.text, area.width as usize, app.ascii);
            let style = if app.detail_focused && i == app.value_tree_selected {
                theme.selected()
            } else if item.collapsible {
                theme.accent()
            } else {
                Style::default()
            };
            Line::from(Span::styled(text, style))
        })
        .collect();

    frame.render_widget(Paragraph::new(lines), area);
}

fn render_detail_layers(frame: &mut Frame, area: Rect, app: &AppState, theme: &Theme, home: &Home) {
    let layers = app.selected_layers();
    if layers.is_empty() {
        let matching_detail = app
            .detail
            .as_ref()
            .filter(|d| app.selected_key.as_ref() == Some(&d.key));
        let msg = if matching_detail.is_some_and(|d| d.loading) {
            "Loading layers..."
        } else {
            "No layer stack available"
        };
        frame.render_widget(Paragraph::new(msg).style(theme.dim()), area);
        return;
    }

    let (ans_glyph, shad_glyph, arrow) = if app.ascii {
        ("*", "o", "->")
    } else {
        ("●", "○", "→")
    };

    let lines: Vec<Line> = layers
        .iter()
        .take(area.height as usize)
        .map(|layer| {
            let glyph = if layer.answered {
                ans_glyph
            } else {
                shad_glyph
            };
            let tag = if layer.answered {
                "(answered)"
            } else {
                "(shadowed)"
            };
            let path = shown_path(layer.path.as_deref(), home);
            let val = render::csv_cell(Some(&layer.value));
            let age = format_age(layer.age_ms);
            let raw = format!(
                " {glyph} {:<14} {:<18} {arrow} {}  [{age}] {tag}",
                layer.label, path, val
            );
            let text = sanitize_cell(&raw, area.width as usize, app.ascii);
            let style = if layer.answered {
                theme.bold()
            } else {
                theme.dim()
            };
            Line::from(Span::styled(text, style))
        })
        .collect();

    frame.render_widget(Paragraph::new(lines), area);
}

fn render_detail_stats_history(
    frame: &mut Frame,
    area: Rect,
    row: &CacheRow,
    app: &AppState,
    theme: &Theme,
) {
    let mut lines: Vec<Line> = Vec::new();
    let max_w = area.width as usize;
    let matching_detail = app
        .detail
        .as_ref()
        .filter(|d| app.selected_key.as_ref() == Some(&d.key));

    // 1. Stats summary line
    let stats_val = matching_detail.and_then(|d| d.stats.as_ref());
    let stats_line = format_stats_summary(stats_val, row);
    lines.push(Line::from(Span::styled(
        sanitize_cell(&stats_line, max_w, app.ascii),
        theme.bold(),
    )));

    // 2. Warning / Failure lines
    if let Some(warn) = row.warn.as_deref() {
        let msg = format!(" Warn: {warn}");
        lines.push(Line::from(Span::styled(
            sanitize_cell(&msg, max_w, app.ascii),
            theme.warn(),
        )));
    }
    if let Some(f) = row.failure.as_ref() {
        let state = if f.stopped { "stopped" } else { "backoff" };
        let err = f.last_error.as_deref().unwrap_or("unknown error");
        let msg = format!(
            " Failure: {} consecutive ({state}) - {err}",
            f.consecutive_failures
        );
        lines.push(Line::from(Span::styled(
            sanitize_cell(&msg, max_w, app.ascii),
            theme.error(),
        )));
    }
    if let Some(err) = matching_detail.and_then(|d| d.error.as_deref()) {
        let msg = format!(" Detail error: {err}");
        lines.push(Line::from(Span::styled(
            sanitize_cell(&msg, max_w, app.ascii),
            theme.warn(),
        )));
    }

    // 3. History sparkline + recent samples
    if let Some(detail) = matching_detail {
        if detail.loading && detail.history.is_empty() && detail.stats.is_none() {
            lines.push(Line::from(Span::styled(
                " Loading stats & history...",
                theme.dim(),
            )));
        } else if detail.history.is_empty() {
            lines.push(Line::from(Span::styled(
                " History: no persisted samples",
                theme.dim(),
            )));
        } else {
            // History entries are newest-first; reverse for chronological sparkline.
            let nums: Vec<f64> = detail
                .history
                .iter()
                .rev()
                .filter_map(|e| {
                    e.value
                        .as_f64()
                        .or_else(|| e.value.as_str().and_then(|s| s.parse::<f64>().ok()))
                })
                .collect();
            if !nums.is_empty() {
                let spark = render_sparkline(&nums, app.ascii);
                let min = nums.iter().copied().fold(f64::INFINITY, f64::min);
                let max = nums.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                let spark_line = format!(
                    " History ({}): {spark}  (min {min:.1} max {max:.1})",
                    detail.history.len()
                );
                lines.push(Line::from(Span::styled(
                    sanitize_cell(&spark_line, max_w, app.ascii),
                    theme.accent(),
                )));
            } else {
                lines.push(Line::from(Span::styled(
                    format!(" History: {} samples", detail.history.len()),
                    theme.accent(),
                )));
            }

            let remaining = (area.height as usize).saturating_sub(lines.len());
            for entry in detail.history.iter().take(remaining) {
                let age = if app.now_unix_ms >= entry.at {
                    format_age((app.now_unix_ms - entry.at) as u128)
                } else {
                    "0s".to_string()
                };
                let val = render::csv_cell(Some(&entry.value));
                let sample = format!("   -{age:<6} {val}");
                lines.push(Line::from(Span::styled(
                    sanitize_cell(&sample, max_w, app.ascii),
                    theme.dim(),
                )));
            }
        }
    }

    frame.render_widget(Paragraph::new(lines), area);
}

fn format_stats_summary(stats: Option<&serde_json::Value>, row: &CacheRow) -> String {
    let mut parts = Vec::new();
    if let Some(obj) = stats.and_then(|v| v.as_object()) {
        if let Some(v) = obj.get("run_ms").and_then(|v| v.as_u64()) {
            parts.push(format!("last {v}ms"));
        }
        if let Some(v) = obj.get("p50_ms").and_then(|v| v.as_u64()) {
            parts.push(format!("p50 {v}ms"));
        }
        if let Some(v) = obj.get("p95_ms").and_then(|v| v.as_u64()) {
            parts.push(format!("p95 {v}ms"));
        }
        if let Some(v) = obj.get("max_ms").and_then(|v| v.as_u64()) {
            parts.push(format!("max {v}ms"));
        }
        if let Some(v) = obj.get("runs").and_then(|v| v.as_u64()) {
            parts.push(format!("runs {v}"));
        }
        if let Some(v) = obj.get("slow").and_then(|v| v.as_u64()) {
            parts.push(format!("slow {v}"));
        }
        if let Some(v) = obj.get("failed").and_then(|v| v.as_u64()) {
            parts.push(format!("failed {v}"));
        }
        if let Some(v) = obj.get("slow_ms").and_then(|v| v.as_u64()) {
            parts.push(format!("slow>{v}ms"));
        }
    }
    if parts.is_empty() {
        if let Some(ms) = row.run_ms {
            parts.push(format!("last {ms}ms"));
        }
        if let Some(p95) = row.p95_ms {
            parts.push(format!("p95 {p95}ms"));
        }
    }
    if parts.is_empty() {
        " Stats: no run timings recorded".to_string()
    } else {
        format!(" Stats: {}", parts.join("  "))
    }
}

fn render_sparkline(values: &[f64], ascii: bool) -> String {
    const UNICODE_BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    const ASCII_BARS: [char; 8] = ['.', '_', '-', '=', '+', '*', '#', '%'];
    let bars = if ascii { &ASCII_BARS } else { &UNICODE_BARS };

    let min = values.iter().copied().fold(f64::INFINITY, f64::min);
    let max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let span = max - min;

    values
        .iter()
        .map(|&v| {
            let idx = if span <= f64::EPSILON {
                bars.len() / 2
            } else {
                let norm = ((v - min) / span).clamp(0.0, 1.0);
                ((norm * (bars.len() - 1) as f64).round() as usize).min(bars.len() - 1)
            };
            bars[idx]
        })
        .collect()
}

fn render_footer(frame: &mut Frame, area: Rect, app: &AppState, theme: &Theme) {
    let text = if let Some(notice) = app.notice.as_deref() {
        format!(" {notice}  |  [?] help  [q] quit")
    } else if app.ascii {
        " [j/k] nav  [Enter] detail  [/] filter  [p/P] prov  [d/D] path  [c] clear  [s/S] sort  [a] all  [i] cwd  [r/R] refresh  [?] help  [q] quit".to_string()
    } else {
        " [↑↓] nav  [Enter] detail  [/] filter  [p/P] prov  [d/D] path  [c] clear  [s/S] sort  [a] all  [i] cwd  [r/R] refresh  [?] help  [q] quit".to_string()
    };
    let footer =
        Paragraph::new(sanitize_cell(&text, area.width as usize, app.ascii)).style(theme.dim());
    frame.render_widget(footer, area);
}

fn render_help_modal(frame: &mut Frame, area: Rect, app: &AppState, theme: &Theme) {
    let width = area.width.saturating_sub(6).clamp(20, 74).min(area.width);
    let height = area.height.saturating_sub(4).clamp(10, 27).min(area.height);
    let x = area.x + (area.width.saturating_sub(width)) / 2;
    let y = area.y + (area.height.saturating_sub(height)) / 2;
    let modal_area = Rect {
        x,
        y,
        width,
        height,
    };

    let (star, warn, dot, ans, shad, sel, exp, col_g, times) = if app.ascii {
        ("*", "!", "-", "*", "o", ">", "v", ">", "x")
    } else {
        ("★", "⚠", "∙", "●", "○", "▶", "▾", "▸", "×")
    };

    let lines = vec![
        Line::from(Span::styled("Keybindings", theme.bold())),
        Line::from("  j/k, Up/Down, PgUp/PgDn, g/G   Navigate rows (or JSON tree)"),
        Line::from("  Enter                          Open/focus detail or toggle JSON node"),
        Line::from("  1 / 2 / 3 / Tab                Switch detail tabs"),
        Line::from("  Esc                            Unfocus/close detail or clear filter"),
        Line::from("  /                              Filter (text, key=val, key!=val; * globs)"),
        Line::from("  p / P                          Filter to / exclude selected row's provider"),
        Line::from("  d / D                          Filter to / exclude selected row's path"),
        Line::from("  c                              Clear active filter"),
        Line::from("  s / S                          Cycle sort column / reverse direction"),
        Line::from("  a / i / Space                  Toggle --all / cwd scope / pause"),
        Line::from("  r / R                          Force-refresh row / render templates"),
        Line::from("  ? / q / Ctrl-C                 Toggle help / quit"),
        Line::from(""),
        Line::from(Span::styled("Glyph Legend", theme.bold())),
        Line::from(format!("  {star}   Active lifecycle entry (decay 0)")),
        Line::from("  1..N Decay steps remaining before eviction"),
        Line::from(format!("  {dot}   File-watched Source (FSEvents/inotify)")),
        Line::from(format!("  {warn}   Source failure / warning / backoff")),
        Line::from(format!(
            "  {times}   Polls elapsed or poll count multiplier"
        )),
        Line::from(format!("  {ans} / {shad} Answering layer / shadowed layer")),
        Line::from(format!(
            "  {sel}   Selected row   {exp}/{col_g} Expanded/collapsed JSON node"
        )),
    ];

    frame.render_widget(Clear, modal_area);
    let block = bordered_block(app.ascii)
        .title(" Help & Glyph Legend (press ? or Esc to close) ")
        .border_style(theme.title());
    let body = Paragraph::new(lines)
        .block(block)
        .wrap(Wrap { trim: false });
    frame.render_widget(body, modal_area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{ConnectionMode, DetailData, DetailTab, Snapshot, row_key};
    use crate::rows::LayerRecord;
    use libbeachcomber::protocol::{
        CacheRow, DaemonHealth, FailureSnapshot, HistoryEntry, RowKind,
    };
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use serde_json::json;

    fn render_to_string(app: &mut AppState, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).expect("create test terminal");
        terminal
            .draw(|frame| render(frame, app))
            .expect("draw frame");
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    fn sample_health() -> DaemonHealth {
        DaemonHealth {
            pid: 4812,
            version: "0.15.0".into(),
            uptime_secs: 3 * 3600 + 14 * 60,
            socket_path: "/tmp/beachcomber-501/sock".into(),
            config_path: None,
            requests_total: 100,
            in_flight: 0,
            active_watchers: 3,
            cache_entries: 42,
            watch_backend: "native".into(),
            reaper: None,
            verdicts: Vec::new(),
            stats_dropped: 0,
        }
    }

    fn sample_row(provider: &str, field: &str, value: serde_json::Value) -> CacheRow {
        CacheRow {
            provider: provider.into(),
            path: Some("/ws/beachcomber".into()),
            source: "source(head)".into(),
            field: field.into(),
            value,
            age_ms: Some(4_000),
            kind: Some(RowKind::Lifecycle {
                decay: 0,
                depth: 4,
                watches_files: true,
            }),
            poll_interval_secs: Some(60),
            poll_count: Some(12),
            polls_elapsed: Some(0),
            next_poll_in_secs: Some(56),
            run_ms: Some(12),
            p95_ms: Some(18),
            ..CacheRow::default()
        }
    }

    #[test]
    fn header_renders_daemon_metadata_scope_and_connection_states() {
        let mut app = AppState::new();
        app.connection = ConnectionMode::Live;
        app.cwd = Some("/ws/beachcomber".into());
        app.apply_snapshot(Snapshot {
            rows: vec![sample_row("git", "branch", json!("main"))],
            health: Some(sample_health()),
            now_unix_ms: 1_700_000_000_000,
            ..Snapshot::default()
        });

        let screen = render_to_string(&mut app, 120, 30);
        assert!(screen.contains("0.15.0"), "missing version:\n{screen}");
        assert!(screen.contains("4812"), "missing pid:\n{screen}");
        assert!(screen.contains("3h14m"), "missing uptime:\n{screen}");
        assert!(
            screen.contains("watch:native"),
            "missing watch backend:\n{screen}"
        );
        assert!(screen.contains("1 rows"), "missing row count:\n{screen}");
        assert!(
            screen.contains("[global]"),
            "missing global scope:\n{screen}"
        );
        assert!(screen.contains("[live]"), "missing live badge:\n{screen}");

        // Scope -> cwd, Connection -> polling
        app.scope_to_cwd = true;
        app.connection = ConnectionMode::Polling;
        app.rebuild_view();
        let screen = render_to_string(&mut app, 120, 30);
        assert!(screen.contains("[cwd"), "missing cwd scope:\n{screen}");
        assert!(
            screen.contains("[polling]"),
            "missing polling badge:\n{screen}"
        );

        // Paused
        app.paused = true;
        let screen = render_to_string(&mut app, 120, 30);
        assert!(
            screen.contains("[paused]"),
            "missing paused badge:\n{screen}"
        );

        // Disconnected
        app.paused = false;
        app.connection = ConnectionMode::Disconnected;
        let screen = render_to_string(&mut app, 120, 30);
        assert!(
            screen.contains("[disconnected]"),
            "missing disconnected badge:\n{screen}"
        );
    }

    #[test]
    fn table_renders_on_wide_120x30_and_narrow_70x20_without_panic() {
        let mut app = AppState::new();
        app.connection = ConnectionMode::Live;
        let tricky = sample_row(
            "git",
            "status",
            json!("\x1b[31mfeat/日本語🚀\nsecond line\twith\x07ctrl\x1b[0m"),
        );
        let normal = sample_row("battery", "percent", json!(84));
        app.apply_snapshot(Snapshot {
            rows: vec![tricky, normal],
            health: Some(sample_health()),
            now_unix_ms: 1_700_000_000_000,
            ..Snapshot::default()
        });

        let wide = render_to_string(&mut app, 120, 30);
        assert!(wide.contains("PROVIDER"), "missing header on wide:\n{wide}");
        assert!(wide.contains("git"), "missing git row on wide:\n{wide}");
        assert!(
            wide.contains("battery"),
            "missing battery row on wide:\n{wide}"
        );
        assert!(
            !wide.contains('\x1b'),
            "ANSI escape leaked into wide buffer:\n{wide}"
        );

        let narrow = render_to_string(&mut app, 70, 20);
        assert!(
            narrow.contains("PROVIDER"),
            "missing header on narrow:\n{narrow}"
        );
        assert!(
            narrow.contains("git"),
            "missing git row on narrow:\n{narrow}"
        );
        assert!(
            !narrow.contains('\x1b'),
            "ANSI escape leaked into narrow buffer:\n{narrow}"
        );
    }

    #[test]
    fn empty_zero_row_state_renders_clean_placeholder_without_panic() {
        let mut app = AppState::new();
        app.connection = ConnectionMode::Live;
        app.apply_snapshot(Snapshot {
            rows: Vec::new(),
            health: Some(sample_health()),
            now_unix_ms: 1_700_000_000_000,
            ..Snapshot::default()
        });

        let screen = render_to_string(&mut app, 100, 24);
        assert!(screen.contains("0 rows"), "missing 0 rows count:\n{screen}");
        assert!(
            screen.contains("No cached rows"),
            "missing empty placeholder:\n{screen}"
        );
    }

    #[test]
    fn detail_pane_renders_value_tree_layers_and_stats_history_tabs() {
        let mut app = AppState::new();
        app.connection = ConnectionMode::Live;
        let mut row = sample_row(
            "git",
            "info",
            json!({
                "branch": "main",
                "ahead": 2,
                "nested": { "dirty": true }
            }),
        );
        row.warn = Some("slow git status".into());
        row.failure = Some(FailureSnapshot {
            consecutive_failures: 1,
            suppressed_until_unix_ms: None,
            stopped: false,
            last_error: Some("transient error".into()),
        });
        let key = row_key(&row);
        app.apply_snapshot(Snapshot {
            rows: vec![row],
            health: Some(sample_health()),
            now_unix_ms: 1_700_000_000_000,
            ..Snapshot::default()
        });
        app.detail_open = true;
        app.detail = Some(DetailData {
            key,
            layers: vec![
                LayerRecord {
                    label: "source(head)".into(),
                    facet: None,
                    path: Some("/ws/beachcomber".into()),
                    value: json!("main"),
                    age_ms: 4_000,
                    answered: true,
                },
                LayerRecord {
                    label: "config".into(),
                    facet: None,
                    path: None,
                    value: json!(null),
                    age_ms: 60_000,
                    answered: false,
                },
            ],
            stats: Some(json!({
                "run_ms": 12,
                "p50_ms": 9,
                "p95_ms": 18,
                "max_ms": 25,
                "runs": 142,
                "slow": 2,
                "failed": 1,
                "window": 32,
                "slow_ms": 1000
            })),
            history: vec![
                HistoryEntry {
                    at: 1_700_000_000_000,
                    value: json!(84),
                },
                HistoryEntry {
                    at: 1_699_999_940_000,
                    value: json!(62),
                },
                HistoryEntry {
                    at: 1_699_999_880_000,
                    value: json!(40),
                },
            ],
            loading: false,
            error: None,
        });

        // [1] Value tab with expanded JSON tree
        app.detail_tab = DetailTab::Value;
        let val_screen = render_to_string(&mut app, 120, 32);
        assert!(val_screen.contains("[1] Value"), "{val_screen}");
        assert!(val_screen.contains("branch"), "{val_screen}");
        assert!(val_screen.contains("dirty"), "{val_screen}");

        // Collapse nested object node and confirm its child is hidden
        app.value_tree_collapsed.insert("$.nested".into());
        let collapsed_screen = render_to_string(&mut app, 120, 32);
        assert!(collapsed_screen.contains("nested"), "{collapsed_screen}");
        assert!(
            !collapsed_screen.contains("dirty"),
            "collapsed child should be hidden:\n{collapsed_screen}"
        );

        // [2] Layers tab (answered vs shadowed)
        app.detail_tab = DetailTab::Layers;
        let layers_screen = render_to_string(&mut app, 120, 32);
        assert!(layers_screen.contains("[2] Layers"), "{layers_screen}");
        assert!(layers_screen.contains("source(head)"), "{layers_screen}");
        assert!(layers_screen.contains("answered"), "{layers_screen}");
        assert!(layers_screen.contains("shadowed"), "{layers_screen}");

        // [3] Stats/History tab (timings, warnings/failures, sparkline)
        app.detail_tab = DetailTab::Stats;
        let stats_screen = render_to_string(&mut app, 120, 32);
        assert!(stats_screen.contains("[3] Stats/History"), "{stats_screen}");
        assert!(stats_screen.contains("last 12ms"), "{stats_screen}");
        assert!(stats_screen.contains("p50 9ms"), "{stats_screen}");
        assert!(stats_screen.contains("p95 18ms"), "{stats_screen}");
        assert!(stats_screen.contains("max 25ms"), "{stats_screen}");
        assert!(stats_screen.contains("runs 142"), "{stats_screen}");
        assert!(stats_screen.contains("slow 2"), "{stats_screen}");
        assert!(stats_screen.contains("failed 1"), "{stats_screen}");
        assert!(stats_screen.contains("slow>1000ms"), "{stats_screen}");
        assert!(
            stats_screen.contains("slow git status"),
            "missing warning:\n{stats_screen}"
        );
        assert!(
            stats_screen.contains("transient error"),
            "missing failure:\n{stats_screen}"
        );
        assert!(
            stats_screen.contains('▁') || stats_screen.contains('█'),
            "missing sparkline:\n{stats_screen}"
        );
    }

    #[test]
    fn help_modal_renders_glyph_legend_for_unicode_and_ascii() {
        let mut app = AppState::new();
        app.help_open = true;
        app.ascii = false;
        let unicode_help = render_to_string(&mut app, 100, 30);
        assert!(unicode_help.contains("Help"), "{unicode_help}");
        assert!(
            unicode_help.contains('★'),
            "missing unicode star:\n{unicode_help}"
        );
        assert!(
            unicode_help.contains('⚠'),
            "missing unicode warn:\n{unicode_help}"
        );
        assert!(
            unicode_help.contains('●'),
            "missing unicode dot:\n{unicode_help}"
        );

        app.ascii = true;
        let ascii_help = render_to_string(&mut app, 100, 30);
        assert!(ascii_help.contains("Help"), "{ascii_help}");
        assert!(
            !ascii_help.contains('★') && !ascii_help.contains('⚠'),
            "unicode glyphs should not appear in --ascii help:\n{ascii_help}"
        );
        assert!(
            ascii_help.contains('*'),
            "missing ascii star:\n{ascii_help}"
        );
        assert!(
            ascii_help.contains('!'),
            "missing ascii warn:\n{ascii_help}"
        );
    }

    #[test]
    fn header_badges_stay_visible_on_70_col_terminal_and_wide_table_fits_ttl_and_run() {
        let mut app = AppState::new();
        app.connection = ConnectionMode::Live;
        app.scope_to_cwd = true;
        app.cwd = Some("/very/long/workspace/path/to/beachcomber".into());
        app.apply_snapshot(Snapshot {
            rows: vec![sample_row("git", "branch", json!("main"))],
            health: Some(sample_health()),
            now_unix_ms: 1_700_000_000_000,
            ..Snapshot::default()
        });
        app.paused = true;

        let narrow_70 = render_to_string(&mut app, 70, 20);
        assert!(
            narrow_70.contains("[paused]"),
            "missing [paused] badge at 70 cols:\n{narrow_70}"
        );
        assert!(
            narrow_70.contains("[live]"),
            "missing [live] badge at 70 cols:\n{narrow_70}"
        );

        app.connection = ConnectionMode::Disconnected;
        let disc_70 = render_to_string(&mut app, 70, 20);
        assert!(
            disc_70.contains("[disconnected]"),
            "missing [disconnected] badge at 70 cols:\n{disc_70}"
        );

        // At 112 cols (wide breakpoint), TTL includes watch dot `∙` and RUN column is not clipped.
        app.scope_to_cwd = false;
        app.rebuild_view();
        let wide_112 = render_to_string(&mut app, 112, 24);
        assert!(
            wide_112.contains("RUN"),
            "RUN header clipped at 112 cols:\n{wide_112}"
        );
        assert!(
            wide_112.contains("★ 60s×12 (12m) ∙"),
            "TTL watch dot truncated at 112 cols:\n{wide_112}"
        );
    }

    #[test]
    fn stale_detail_for_other_row_is_not_rendered_in_stats_history_tab() {
        let mut app = AppState::new();
        app.connection = ConnectionMode::Live;
        let row = sample_row("git", "branch", json!("main"));
        app.apply_snapshot(Snapshot {
            rows: vec![row],
            health: Some(sample_health()),
            now_unix_ms: 1_700_000_000_000,
            ..Snapshot::default()
        });
        app.detail_open = true;
        app.detail_tab = DetailTab::Stats;
        app.detail = Some(DetailData {
            key: (
                "other".into(),
                None,
                "secret".into(),
                "source(other)".into(),
            ),
            stats: Some(json!({ "runs": 9999 })),
            error: Some("stale error".into()),
            history: vec![HistoryEntry {
                at: 1_700_000_000_000,
                value: json!("stale-history-val"),
            }],
            ..DetailData::default()
        });

        let screen = render_to_string(&mut app, 120, 30);
        assert!(
            !screen.contains("runs 9999"),
            "stale stats leaked:\n{screen}"
        );
        assert!(
            !screen.contains("stale error"),
            "stale detail error leaked:\n{screen}"
        );
        assert!(
            !screen.contains("stale-history-val"),
            "stale history leaked:\n{screen}"
        );
    }
}

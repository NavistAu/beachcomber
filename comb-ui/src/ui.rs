//! `ratatui` rendering for `combtop` (`comb-ui`): header bar, filter bar,
//! main table with row-flash highlights and inline multi-row tree expansion,
//! and `?` help modal.

use crate::app::{AppState, ConnectionMode, DetailData, row_key};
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
use std::time::Duration;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Maximum number of inline value lines rendered beneath a single expanded row.
const MAX_INLINE_VALUE_LINES: usize = 12;

/// Maximum number of wrapped lines for inline warning/error messages.
const MAX_INLINE_MSG_LINES: usize = 3;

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
            Constraint::Min(3),    // Main table with inline row expansion
            Constraint::Length(1), // Footer
        ])
        .split(area);

    render_header(frame, chunks[0], app, &theme, &home);
    render_filter_bar(frame, chunks[1], app, &theme);
    render_table(frame, chunks[2], app, &theme, &home);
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
    } else if app.filter_editing {
        let prefix = " / filter: ";
        let chars: Vec<char> = app.filter_expr.chars().collect();
        let cur = app.filter_cursor.min(chars.len());
        let before: String = chars[..cur].iter().collect();
        let caret_style = filter_style.add_modifier(Modifier::REVERSED);
        let mut spans = vec![
            Span::styled(prefix, filter_style),
            Span::styled(before, filter_style),
        ];
        if cur < chars.len() {
            let at: String = chars[cur..cur + 1].iter().collect();
            let after: String = chars[cur + 1..].iter().collect();
            spans.push(Span::styled(at, caret_style));
            if !after.is_empty() {
                spans.push(Span::styled(after, filter_style));
            }
        } else {
            spans.push(Span::styled("_", filter_style));
        }
        Line::from(spans)
    } else {
        let text = format!(" / filter: {}", app.filter_expr);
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
    let selected_vis = app.selected.min(app.visible.len() - 1);
    let mut selected_visual_idx = 0usize;
    let mut table_rows: Vec<Row> = Vec::with_capacity(app.visible.len());

    for (vis_pos, &idx) in app.visible.iter().enumerate() {
        if vis_pos == selected_vis {
            selected_visual_idx = table_rows.len();
        }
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

        table_rows.push(Row::new(cells));

        if app.is_expanded(&key) {
            let subrows = build_inline_subrows(
                row,
                &val_raw,
                app.layers_for(row),
                app.detail_for(&key),
                &widths,
                wide,
                now_unix_ms,
                ascii,
                home,
            );
            let total = subrows.len();
            for (sub_idx, sub) in subrows.into_iter().enumerate() {
                let is_last = sub_idx + 1 == total;
                table_rows.push(render_inline_subrow(
                    sub, is_last, &widths, wide, muted, ascii, theme,
                ));
            }
        }
    }

    let header_row = Row::new(headers.into_iter().map(Cell::from)).style(theme.table_header());
    let table = Table::new(table_rows, constraints)
        .header(header_row)
        .column_spacing(1)
        .highlight_symbol(highlight_sym)
        .row_highlight_style(theme.selected());

    app.table_state.select(Some(selected_visual_idx));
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

enum InlineSubRow {
    Value {
        first: bool,
        text: String,
        dim: bool,
    },
    Layer {
        label: String,
        value: String,
        path: String,
        age: String,
        answered: bool,
    },
    Stats {
        first: bool,
        cells: Vec<String>,
        dim: bool,
    },
    Warn {
        first: bool,
        text: String,
    },
    Error {
        first: bool,
        status: String,
        text: String,
    },
    History {
        count: String,
        spark_or_val: String,
        range: String,
        age: String,
    },
}

#[allow(clippy::too_many_arguments)]
fn build_inline_subrows(
    row: &CacheRow,
    val_raw: &str,
    layers: Option<&[crate::rows::LayerRecord]>,
    detail: Option<&DetailData>,
    widths: &[usize],
    wide: bool,
    now_unix_ms: u64,
    ascii: bool,
    home: &Home,
) -> Vec<InlineSubRow> {
    let mut out = Vec::new();
    let value_w = if wide { widths[3] } else { widths[2] };

    // 1. Expanded value lines (JSON objects/arrays, or strings wider than VALUE / multiline)
    let val_lines = expanded_value_lines(&row.value, val_raw, value_w, ascii);
    let val_len = val_lines.len();
    for (i, (text, is_overflow)) in val_lines.into_iter().enumerate() {
        out.push(InlineSubRow::Value {
            first: i == 0,
            text,
            dim: is_overflow && i + 1 == val_len,
        });
    }

    // 2. Layer stack lines aligned to table columns
    if let Some(layer_list) = layers {
        for layer in layer_list {
            out.push(InlineSubRow::Layer {
                label: layer.label.clone(),
                value: render::csv_cell(Some(&layer.value)),
                path: shown_path(layer.path.as_deref(), home),
                age: format_age(layer.age_ms),
                answered: layer.answered,
            });
        }
    }

    // 3. Stats / Warning / Error / History lines
    let stats_val = detail.and_then(|d| d.stats.as_ref());
    let stats_tokens = collect_stats_tokens(stats_val, row);
    let trailing_widths = &widths[2..];
    if !stats_tokens.is_empty() {
        let packed = pack_tokens_into_columns(&stats_tokens, trailing_widths);
        for (i, cells) in packed.into_iter().enumerate() {
            out.push(InlineSubRow::Stats {
                first: i == 0,
                cells,
                dim: false,
            });
        }
    } else if detail.is_some_and(|d| d.loading) {
        out.push(InlineSubRow::Stats {
            first: true,
            cells: vec!["loading...".to_string()],
            dim: true,
        });
    } else {
        out.push(InlineSubRow::Stats {
            first: true,
            cells: vec!["no timings".to_string()],
            dim: true,
        });
    }

    if let Some(warn) = row.warn.as_deref() {
        for (i, line) in wrap_text_lines(warn, value_w, MAX_INLINE_MSG_LINES, ascii)
            .into_iter()
            .enumerate()
        {
            out.push(InlineSubRow::Warn {
                first: i == 0,
                text: line,
            });
        }
    }
    if let Some(err) = detail.and_then(|d| d.error.as_deref()) {
        let msg = format!("detail: {err}");
        for (i, line) in wrap_text_lines(&msg, value_w, MAX_INLINE_MSG_LINES, ascii)
            .into_iter()
            .enumerate()
        {
            out.push(InlineSubRow::Warn {
                first: i == 0,
                text: line,
            });
        }
    }

    if let Some(f) = row.failure.as_ref() {
        let status = if f.stopped {
            "stopped".to_string()
        } else {
            format!("#{} backoff", f.consecutive_failures)
        };
        let err = f.last_error.as_deref().unwrap_or("unknown error");
        for (i, line) in wrap_text_lines(err, value_w, MAX_INLINE_MSG_LINES, ascii)
            .into_iter()
            .enumerate()
        {
            out.push(InlineSubRow::Error {
                first: i == 0,
                status: status.clone(),
                text: line,
            });
        }
    }

    if let Some(detail) = detail
        && !detail.history.is_empty()
    {
        let n = detail.history.len();
        let count = if n == 1 {
            "1 sample".to_string()
        } else {
            format!("{n} samples")
        };
        let latest = &detail.history[0];
        let age = if now_unix_ms >= latest.at {
            format_age((now_unix_ms - latest.at) as u128)
        } else {
            "0s".to_string()
        };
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
        let (spark_or_val, range) = if !nums.is_empty() {
            let spark = render_sparkline(&nums, ascii);
            let min = nums.iter().copied().fold(f64::INFINITY, f64::min);
            let max = nums.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            (spark, format!("{min:.1}..{max:.1}"))
        } else {
            (render::csv_cell(Some(&latest.value)), String::new())
        };
        out.push(InlineSubRow::History {
            count,
            spark_or_val,
            range,
            age,
        });
    }

    out
}

fn render_inline_subrow(
    sub: InlineSubRow,
    is_last: bool,
    widths: &[usize],
    wide: bool,
    muted: bool,
    ascii: bool,
    theme: &Theme,
) -> Row<'static> {
    let conn = match (is_last, ascii) {
        (false, false) => "├─",
        (true, false) => "└─",
        (false, true) => "|-",
        (true, true) => "\\-",
    };
    let dim = theme.dim();

    if wide {
        let cells: Vec<Cell> = match sub {
            InlineSubRow::Value {
                first,
                text,
                dim: is_dim,
            } => {
                let tag = if first {
                    format!("{conn} value")
                } else {
                    conn.to_string()
                };
                let val_s = if muted || is_dim {
                    dim
                } else {
                    Style::default()
                };
                vec![
                    Cell::from(""),
                    Cell::from(sanitize_cell(&tag, widths[1], ascii)).style(dim),
                    Cell::from(""),
                    Cell::from(sanitize_cell(&text, widths[3], ascii)).style(val_s),
                    Cell::from(""),
                    Cell::from(""),
                    Cell::from(""),
                    Cell::from(""),
                    Cell::from(""),
                ]
            }
            InlineSubRow::Layer {
                label,
                value,
                path,
                age,
                answered,
            } => {
                let glyph = match (answered, ascii) {
                    (true, false) => "●",
                    (false, false) => "○",
                    (true, true) => "*",
                    (false, true) => "o",
                };
                let active = answered && !muted;
                let src_s = if active { theme.accent() } else { dim };
                let val_s = if active { Style::default() } else { dim };
                let age_s = if active { Style::default() } else { dim };
                vec![
                    Cell::from(""),
                    Cell::from(sanitize_cell(&format!("{conn} layer"), widths[1], ascii))
                        .style(dim),
                    Cell::from(sanitize_cell(&format!("{glyph} {label}"), widths[2], ascii))
                        .style(src_s),
                    Cell::from(sanitize_cell(&value, widths[3], ascii)).style(val_s),
                    Cell::from(sanitize_cell(&path, widths[4], ascii)).style(dim),
                    Cell::from(sanitize_cell(&age, widths[5], ascii)).style(age_s),
                    Cell::from(""),
                    Cell::from(""),
                    Cell::from(""),
                ]
            }
            InlineSubRow::Stats {
                first,
                cells: stat_cells,
                dim: is_dim,
            } => {
                let tag = if first {
                    format!("{conn} stats")
                } else {
                    conn.to_string()
                };
                let style = if muted || is_dim {
                    dim
                } else {
                    Style::default()
                };
                let mut row_cells = Vec::with_capacity(9);
                row_cells.push(Cell::from(""));
                row_cells.push(Cell::from(sanitize_cell(&tag, widths[1], ascii)).style(dim));
                for (i, &w) in widths[2..].iter().enumerate() {
                    let txt = stat_cells
                        .get(i)
                        .map(|s| sanitize_cell(s, w, ascii))
                        .unwrap_or_default();
                    row_cells.push(Cell::from(txt).style(style));
                }
                row_cells
            }
            InlineSubRow::Warn { first, text } => {
                let tag = if first {
                    format!("{conn} warn")
                } else {
                    conn.to_string()
                };
                let style = if muted { dim } else { theme.warn() };
                vec![
                    Cell::from(""),
                    Cell::from(sanitize_cell(&tag, widths[1], ascii)).style(style),
                    Cell::from(""),
                    Cell::from(sanitize_cell(&text, widths[3], ascii)).style(style),
                    Cell::from(""),
                    Cell::from(""),
                    Cell::from(""),
                    Cell::from(""),
                    Cell::from(""),
                ]
            }
            InlineSubRow::Error {
                first,
                status,
                text,
            } => {
                let tag = if first {
                    format!("{conn} error")
                } else {
                    conn.to_string()
                };
                let style = if muted { dim } else { theme.error() };
                let status_cell = if first {
                    sanitize_cell(&status, widths[2], ascii)
                } else {
                    String::new()
                };
                vec![
                    Cell::from(""),
                    Cell::from(sanitize_cell(&tag, widths[1], ascii)).style(style),
                    Cell::from(status_cell).style(style),
                    Cell::from(sanitize_cell(&text, widths[3], ascii)).style(style),
                    Cell::from(""),
                    Cell::from(""),
                    Cell::from(""),
                    Cell::from(""),
                    Cell::from(""),
                ]
            }
            InlineSubRow::History {
                count,
                spark_or_val,
                range,
                age,
            } => {
                let spark_s = if muted { dim } else { theme.accent() };
                vec![
                    Cell::from(""),
                    Cell::from(sanitize_cell(&format!("{conn} history"), widths[1], ascii))
                        .style(dim),
                    Cell::from(sanitize_cell(&count, widths[2], ascii)).style(dim),
                    Cell::from(sanitize_cell(&spark_or_val, widths[3], ascii)).style(spark_s),
                    Cell::from(sanitize_cell(&range, widths[4], ascii)).style(dim),
                    Cell::from(sanitize_cell(&age, widths[5], ascii)).style(dim),
                    Cell::from(""),
                    Cell::from(""),
                    Cell::from(""),
                ]
            }
        };
        Row::new(cells)
    } else {
        let cells: Vec<Cell> = match sub {
            InlineSubRow::Value {
                first,
                text,
                dim: is_dim,
            } => {
                let tag = if first {
                    format!("{conn} value")
                } else {
                    conn.to_string()
                };
                let val_s = if muted || is_dim {
                    dim
                } else {
                    Style::default()
                };
                vec![
                    Cell::from(""),
                    Cell::from(sanitize_cell(&tag, widths[1], ascii)).style(dim),
                    Cell::from(sanitize_cell(&text, widths[2], ascii)).style(val_s),
                    Cell::from(""),
                    Cell::from(""),
                    Cell::from(""),
                ]
            }
            InlineSubRow::Layer {
                label,
                value,
                path: _,
                age,
                answered,
            } => {
                let glyph = match (answered, ascii) {
                    (true, false) => "●",
                    (false, false) => "○",
                    (true, true) => "*",
                    (false, true) => "o",
                };
                let active = answered && !muted;
                let src_s = if active { theme.accent() } else { dim };
                let val_s = if active { Style::default() } else { dim };
                let age_s = if active { Style::default() } else { dim };
                vec![
                    Cell::from(sanitize_cell(conn, widths[0], ascii)).style(dim),
                    Cell::from(sanitize_cell(&format!("{glyph} {label}"), widths[1], ascii))
                        .style(src_s),
                    Cell::from(sanitize_cell(&value, widths[2], ascii)).style(val_s),
                    Cell::from(sanitize_cell(&age, widths[3], ascii)).style(age_s),
                    Cell::from(""),
                    Cell::from(""),
                ]
            }
            InlineSubRow::Stats {
                first,
                cells: stat_cells,
                dim: is_dim,
            } => {
                let tag = if first {
                    format!("{conn} stats")
                } else {
                    conn.to_string()
                };
                let style = if muted || is_dim {
                    dim
                } else {
                    Style::default()
                };
                let mut row_cells = Vec::with_capacity(6);
                row_cells.push(Cell::from(""));
                row_cells.push(Cell::from(sanitize_cell(&tag, widths[1], ascii)).style(dim));
                for (i, &w) in widths[2..].iter().enumerate() {
                    let txt = stat_cells
                        .get(i)
                        .map(|s| sanitize_cell(s, w, ascii))
                        .unwrap_or_default();
                    row_cells.push(Cell::from(txt).style(style));
                }
                row_cells
            }
            InlineSubRow::Warn { first, text } => {
                let tag = if first {
                    format!("{conn} warn")
                } else {
                    conn.to_string()
                };
                let style = if muted { dim } else { theme.warn() };
                vec![
                    Cell::from(""),
                    Cell::from(sanitize_cell(&tag, widths[1], ascii)).style(style),
                    Cell::from(sanitize_cell(&text, widths[2], ascii)).style(style),
                    Cell::from(""),
                    Cell::from(""),
                    Cell::from(""),
                ]
            }
            InlineSubRow::Error {
                first,
                status,
                text,
            } => {
                let tag = if first {
                    format!("{conn} error")
                } else {
                    conn.to_string()
                };
                let style = if muted { dim } else { theme.error() };
                let body = if first && !status.is_empty() {
                    format!("{status}: {text}")
                } else {
                    text
                };
                vec![
                    Cell::from(""),
                    Cell::from(sanitize_cell(&tag, widths[1], ascii)).style(style),
                    Cell::from(sanitize_cell(&body, widths[2], ascii)).style(style),
                    Cell::from(""),
                    Cell::from(""),
                    Cell::from(""),
                ]
            }
            InlineSubRow::History {
                count,
                spark_or_val,
                range: _,
                age,
            } => {
                let spark_s = if muted { dim } else { theme.accent() };
                vec![
                    Cell::from(""),
                    Cell::from(sanitize_cell(&format!("{conn} history"), widths[1], ascii))
                        .style(dim),
                    Cell::from(sanitize_cell(
                        &format!("{spark_or_val} ({count})"),
                        widths[2],
                        ascii,
                    ))
                    .style(spark_s),
                    Cell::from(sanitize_cell(&age, widths[3], ascii)).style(dim),
                    Cell::from(""),
                    Cell::from(""),
                ]
            }
        };
        Row::new(cells)
    }
}

/// Produce inline expanded value lines when `value` is a non-empty JSON object
/// or array, OR when `val_raw` was truncated by `value_w` (or contains newlines).
///
/// Returns `(line_text, is_overflow_marker)` pairs, capped at [`MAX_INLINE_VALUE_LINES`].
fn expanded_value_lines(
    value: &serde_json::Value,
    val_raw: &str,
    value_w: usize,
    ascii: bool,
) -> Vec<(String, bool)> {
    let mut lines = Vec::new();
    match value {
        serde_json::Value::Object(map) if !map.is_empty() => {
            push_inline_json_entries(value, 0, &mut lines);
        }
        serde_json::Value::Array(items) if !items.is_empty() => {
            push_inline_json_entries(value, 0, &mut lines);
        }
        _ => {
            let needs_expand = UnicodeWidthStr::width(val_raw) > value_w
                || value.as_str().is_some_and(|s| s.contains('\n'));
            if needs_expand {
                let raw_src = value.as_str().unwrap_or(val_raw);
                for segment in raw_src.split('\n') {
                    let wrapped = wrap_single_line(segment, value_w.max(8));
                    lines.extend(wrapped);
                }
            }
        }
    }

    if lines.len() > MAX_INLINE_VALUE_LINES {
        let omitted = lines.len() - (MAX_INLINE_VALUE_LINES - 1);
        lines.truncate(MAX_INLINE_VALUE_LINES - 1);
        let ellipsis = if ascii { "..." } else { "…" };
        let mut out: Vec<(String, bool)> = lines.into_iter().map(|s| (s, false)).collect();
        out.push((format!("{ellipsis} (+{omitted} more)"), true));
        out
    } else {
        lines.into_iter().map(|s| (s, false)).collect()
    }
}

fn push_inline_json_entries(value: &serde_json::Value, indent: usize, out: &mut Vec<String>) {
    let pad = "  ".repeat(indent);
    match value {
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                match v {
                    serde_json::Value::Object(inner) if !inner.is_empty() => {
                        out.push(format!("{pad}{k}:"));
                        push_inline_json_entries(v, indent + 1, out);
                    }
                    serde_json::Value::Array(items) if !items.is_empty() => {
                        out.push(format!("{pad}{k}:"));
                        push_inline_json_entries(v, indent + 1, out);
                    }
                    _ => {
                        out.push(format!("{pad}{k}: {}", format_json_leaf(v)));
                    }
                }
            }
        }
        serde_json::Value::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                match item {
                    serde_json::Value::Object(inner) if !inner.is_empty() => {
                        out.push(format!("{pad}[{idx}]:"));
                        push_inline_json_entries(item, indent + 1, out);
                    }
                    serde_json::Value::Array(inner) if !inner.is_empty() => {
                        out.push(format!("{pad}[{idx}]:"));
                        push_inline_json_entries(item, indent + 1, out);
                    }
                    _ => {
                        out.push(format!("{pad}[{idx}]: {}", format_json_leaf(item)));
                    }
                }
            }
        }
        _ => out.push(format!("{pad}{}", format_json_leaf(value))),
    }
}

fn format_json_leaf(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => format!("{s:?}"),
        other => other.to_string(),
    }
}

fn wrap_single_line(s: &str, max_cols: usize) -> Vec<String> {
    let stripped = libbeachcomber::term::strip_escapes(s);
    let mut cleaned = String::with_capacity(stripped.len());
    for c in stripped.chars() {
        match c {
            '\r' | '\t' => cleaned.push(' '),
            c if c.is_control() => {}
            c => cleaned.push(c),
        }
    }
    if cleaned.is_empty() {
        return vec![String::new()];
    }
    let width_limit = max_cols.max(1);
    let mut lines = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0usize;
    for ch in cleaned.chars() {
        let ch_w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if cur_w + ch_w > width_limit && !cur.is_empty() {
            lines.push(std::mem::take(&mut cur));
            cur_w = 0;
        }
        cur.push(ch);
        cur_w += ch_w;
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

fn wrap_text_lines(s: &str, max_cols: usize, max_lines: usize, ascii: bool) -> Vec<String> {
    let mut lines = wrap_single_line(s, max_cols.max(8));
    if lines.len() > max_lines && max_lines > 0 {
        let last = lines[max_lines - 1].clone();
        lines.truncate(max_lines - 1);
        lines.push(sanitize_cell(&last, max_cols.max(8), ascii));
    }
    lines
}

fn collect_stats_tokens(stats: Option<&serde_json::Value>, row: &CacheRow) -> Vec<String> {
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
    parts
}

/// Greedily pack short stat tokens across trailing table columns so every token
/// fits intact inside a cell, spilling onto a continuation sub-row if needed.
fn pack_tokens_into_columns(tokens: &[String], col_widths: &[usize]) -> Vec<Vec<String>> {
    if col_widths.is_empty() {
        return Vec::new();
    }
    let mut rows: Vec<Vec<String>> = vec![vec![String::new(); col_widths.len()]];
    let mut col = 0usize;

    for token in tokens {
        let tok_w = UnicodeWidthStr::width(token.as_str());
        let mut placed = false;
        while col < col_widths.len() {
            let cur = &mut rows.last_mut().expect("non-empty")[col];
            let cur_w = UnicodeWidthStr::width(cur.as_str());
            let needed = if cur.is_empty() {
                tok_w
            } else {
                cur_w + 1 + tok_w
            };
            if needed <= col_widths[col] {
                if !cur.is_empty() {
                    cur.push(' ');
                }
                cur.push_str(token);
                placed = true;
                break;
            }
            col += 1;
        }
        if !placed {
            let mut new_row = vec![String::new(); col_widths.len()];
            // Place in the first column wide enough, or fall back to the widest column.
            let target_col = col_widths
                .iter()
                .position(|&w| tok_w <= w)
                .unwrap_or_else(|| {
                    col_widths
                        .iter()
                        .enumerate()
                        .max_by_key(|&(_, w)| w)
                        .map_or(0, |(i, _)| i)
                });
            new_row[target_col] = token.clone();
            rows.push(new_row);
            col = target_col;
        }
    }

    rows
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
        " [j/k] nav  [Enter/l/h] expand  [Esc] collapse  [/] filter  [p/P] prov  [d/D] path  [c] clear  [s/S] sort  [a] all  [i] cwd  [r/R] refresh  [?] help  [q] quit".to_string()
    } else {
        " [↑↓] nav  [Enter/→/←] expand  [Esc] collapse  [/] filter  [p/P] prov  [d/D] path  [c] clear  [s/S] sort  [a] all  [i] cwd  [r/R] refresh  [?] help  [q] quit".to_string()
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

    let (star, warn, dot, ans, shad, sel, tree_mid, tree_end, times) = if app.ascii {
        ("*", "!", "-", "*", "o", ">", "|-", "\\-", "x")
    } else {
        ("★", "⚠", "∙", "●", "○", "▶", "├─", "└─", "×")
    };

    let lines = vec![
        Line::from(Span::styled("Keybindings", theme.bold())),
        Line::from("  j/k, Up/Down, PgUp/PgDn, g/G   Navigate rows"),
        Line::from("  Enter                          Toggle inline row expansion"),
        Line::from("  l / Right, h / Left            Expand / collapse selected row"),
        Line::from("  Esc                            Collapse all expanded rows, or clear filter"),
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
            "  {sel}   Selected row   {tree_mid}/{tree_end} Inline expanded row details"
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
    use crate::app::{ConnectionMode, DetailData, Snapshot, row_key};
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
    fn inline_expansion_renders_object_value_layers_stats_warnings_errors_and_history() {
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
        app.expanded.insert(key.clone());
        app.details.insert(
            key,
            DetailData {
                key: (
                    "git".into(),
                    Some("/ws/beachcomber".into()),
                    "info".into(),
                    "source(head)".into(),
                ),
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
            },
        );

        let screen = render_to_string(&mut app, 130, 32);
        // No old split-pane tabs
        assert!(!screen.contains("[1] Value"), "{screen}");
        // Tree connectors present
        assert!(screen.contains("├─"), "missing tree branch:\n{screen}");
        assert!(screen.contains("└─"), "missing tree end:\n{screen}");
        // Expanded JSON object value lines
        assert!(screen.contains("branch: \"main\""), "{screen}");
        assert!(screen.contains("dirty: true"), "{screen}");
        // Layers aligned in columns with ● / ○
        assert!(screen.contains("● source("), "{screen}");
        assert!(screen.contains("○ config"), "{screen}");
        // Stats summary tokens
        assert!(screen.contains("last 12ms"), "{screen}");
        assert!(screen.contains("p50 9ms"), "{screen}");
        assert!(screen.contains("p95 18ms"), "{screen}");
        assert!(screen.contains("max 25ms"), "{screen}");
        assert!(screen.contains("runs 142"), "{screen}");
        assert!(screen.contains("slow 2"), "{screen}");
        assert!(screen.contains("failed 1"), "{screen}");
        // Warnings & failures
        assert!(screen.contains("slow git status"), "{screen}");
        assert!(screen.contains("transient error"), "{screen}");
        // History sparkline + sample count
        assert!(screen.contains("3 samples"), "{screen}");
        assert!(
            screen.contains('▁') || screen.contains('█'),
            "missing sparkline:\n{screen}"
        );

        // ASCII mode uses |- and \- connectors and * / o layer glyphs
        app.ascii = true;
        let ascii_screen = render_to_string(&mut app, 130, 32);
        assert!(ascii_screen.contains("|-"), "{ascii_screen}");
        assert!(ascii_screen.contains("\\-"), "{ascii_screen}");
        assert!(ascii_screen.contains("* source("), "{ascii_screen}");
        assert!(ascii_screen.contains("o config"), "{ascii_screen}");
    }

    #[test]
    fn inline_expansion_wraps_truncated_strings_and_supports_multiple_expanded_rows() {
        let mut app = AppState::new();
        app.connection = ConnectionMode::Live;
        let long_str =
            "this-is-a-very-long-branch-name-that-exceeds-the-value-column-width-by-a-lot";
        let r1 = sample_row("aws", "profile", json!("prod"));
        let r2 = sample_row("git", "branch", json!(long_str));
        let k1 = row_key(&r1);
        let k2 = row_key(&r2);
        app.apply_snapshot(Snapshot {
            rows: vec![r1, r2],
            health: Some(sample_health()),
            now_unix_ms: 1_700_000_000_000,
            ..Snapshot::default()
        });
        app.expanded.insert(k1.clone());
        app.expanded.insert(k2.clone());
        app.details.insert(
            k1,
            DetailData {
                stats: Some(json!({ "run_ms": 5 })),
                ..DetailData::default()
            },
        );
        app.details.insert(
            k2,
            DetailData {
                stats: Some(json!({ "run_ms": 11 })),
                ..DetailData::default()
            },
        );

        let screen = render_to_string(&mut app, 120, 30);
        // Short scalar "prod" should not emit a "├─ value" line, while long_str should.
        assert!(screen.contains("last 5ms"), "{screen}");
        assert!(screen.contains("last 11ms"), "{screen}");
        assert!(screen.contains("├─ value"), "{screen}");
        assert!(screen.contains("by-a-lot"), "{screen}");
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
    fn details_for_unexpanded_rows_are_not_rendered() {
        let mut app = AppState::new();
        app.connection = ConnectionMode::Live;
        let row = sample_row("git", "branch", json!("main"));
        let key = row_key(&row);
        app.apply_snapshot(Snapshot {
            rows: vec![row],
            health: Some(sample_health()),
            now_unix_ms: 1_700_000_000_000,
            ..Snapshot::default()
        });
        app.details.insert(
            key,
            DetailData {
                stats: Some(json!({ "runs": 9999 })),
                error: Some("stale error".into()),
                history: vec![HistoryEntry {
                    at: 1_700_000_000_000,
                    value: json!("stale-history-val"),
                }],
                ..DetailData::default()
            },
        );

        let screen = render_to_string(&mut app, 120, 30);
        assert!(
            !screen.contains("runs 9999"),
            "unexpanded stats leaked:\n{screen}"
        );
        assert!(
            !screen.contains("stale error"),
            "unexpanded detail error leaked:\n{screen}"
        );
        assert!(
            !screen.contains("stale-history-val"),
            "unexpanded history leaked:\n{screen}"
        );
    }
}

//! `ratatui` rendering for `comb tail --ui`: header bar, filter & kind-toggle bar,
//! scrollable auto-following timeline, expandable detail drawer, footer bar, and `?` help modal.

use crate::app::AppState;
use crate::entry::{EntryKind, LogLevel, TailEntry};
use crate::stream::{format_time_local_ms, sanitize_control_chars};
use crate::theme::TailTheme;
use crate::worker::ConnectionState;
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::symbols::border;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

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

fn bordered_block(ascii: bool) -> Block<'static> {
    let block = Block::default().borders(Borders::ALL);
    if ascii {
        block.border_set(ASCII_BORDER)
    } else {
        block
    }
}

/// Convert `input` into sanitized `Span`s where control characters are escaped and
/// styled with `tainted`, ensuring raw ESC/BEL/CR/DEL/C1 bytes never reach `ratatui` cells.
fn sanitized_spans(input: &str, normal: Style, tainted: Style) -> Vec<Span<'static>> {
    sanitize_control_chars(input)
        .into_iter()
        .map(|seg| Span::styled(seg.text, if seg.tainted { tainted } else { normal }))
        .collect()
}

fn spans_width(spans: &[Span<'_>]) -> usize {
    spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum()
}

fn clip_spans(spans: Vec<Span<'static>>, max_cols: usize, ascii: bool) -> Vec<Span<'static>> {
    if max_cols == 0 {
        return Vec::new();
    }
    let total_w = spans_width(&spans);
    if total_w <= max_cols {
        return spans;
    }
    let ellipsis = if ascii { "..." } else { "…" };
    let ell_w = UnicodeWidthStr::width(ellipsis);
    if max_cols <= ell_w {
        let mut out = String::new();
        let mut used = 0;
        for ch in ellipsis.chars() {
            let w = UnicodeWidthChar::width(ch).unwrap_or(0);
            if used + w > max_cols {
                break;
            }
            out.push(ch);
            used += w;
        }
        return vec![Span::raw(out)];
    }

    let mut budget = max_cols - ell_w;
    let mut out = Vec::new();
    let mut last_style = Style::default();
    for span in spans {
        if budget == 0 {
            break;
        }
        let mut buf = String::new();
        for ch in span.content.chars() {
            let w = UnicodeWidthChar::width(ch).unwrap_or(0);
            if w > budget {
                budget = 0;
                break;
            }
            buf.push(ch);
            budget -= w;
        }
        if !buf.is_empty() {
            last_style = span.style;
            out.push(Span::styled(buf, span.style));
        }
    }
    out.push(Span::styled(ellipsis.to_string(), last_style));
    out
}

fn pad_spans(spans: Vec<Span<'static>>, width: usize, ascii: bool) -> Vec<Span<'static>> {
    let mut clipped = clip_spans(spans, width, ascii);
    let used = spans_width(&clipped);
    if used < width {
        clipped.push(Span::raw(" ".repeat(width - used)));
    }
    clipped
}

fn compact_path(path: &str, home: Option<&str>) -> String {
    if let Some(h) = home.filter(|h| !h.is_empty() && *h != "/") {
        let h_trim = h.trim_end_matches('/');
        if path == h_trim {
            return "~".to_string();
        }
        if let Some(rest) = path.strip_prefix(h_trim)
            && rest.starts_with('/')
        {
            return format!("~{rest}");
        }
    }
    path.to_string()
}

fn compact_facet(facet: &str) -> &str {
    match facet.strip_prefix(':').unwrap_or(facet) {
        "comb:source" | "" => "",
        "comb:put" => "put",
        other => other,
    }
}

fn format_scope_col(entry: &TailEntry, home: Option<&str>) -> String {
    let short_path = entry.path.as_deref().map(|p| compact_path(p, home));
    match entry.kind {
        EntryKind::Log => {
            if let Some(provider) = entry.provider.as_deref() {
                match short_path {
                    Some(p) => format!("{provider}@{p}"),
                    None => provider.to_string(),
                }
            } else if let Some(target) = entry.target.as_deref() {
                target.to_string()
            } else if let Some(p) = short_path {
                format!("@{p}")
            } else {
                "daemon".to_string()
            }
        }
        EntryKind::Status => String::new(),
        _ => {
            let mut key = entry.provider.clone().unwrap_or_default();
            if let Some(facet) = entry.facet.as_deref() {
                let compact = compact_facet(facet);
                let already_suffixed = !compact.is_empty()
                    && key
                        .strip_suffix(compact)
                        .is_some_and(|prefix| prefix.ends_with(':'));
                if !compact.is_empty() && !already_suffixed {
                    key.push(':');
                    key.push_str(compact);
                }
            }
            if let Some(field) = entry.field.as_deref() {
                if !key.is_empty() && !field.starts_with('[') {
                    key.push('.');
                }
                key.push_str(field);
            }
            match short_path {
                Some(p) if !key.is_empty() => format!("{key}@{p}"),
                Some(p) => format!("@{p}"),
                None => key,
            }
        }
    }
}

/// Render the fullscreen interactive `comb tail --ui` interface.
pub fn render(frame: &mut Frame, app: &mut AppState) {
    let area = frame.area();
    if area.width == 0 || area.height == 0 {
        return;
    }

    let theme = app.theme.clone();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Header
            Constraint::Length(1), // Filter & toggle bar
            Constraint::Min(3),    // Timeline (+ optional detail drawer)
            Constraint::Length(1), // Footer
        ])
        .split(area);

    render_header(frame, chunks[0], app, &theme);
    app.filter_area = chunks[1];
    render_filter_bar(frame, chunks[1], app, &theme);

    let body = chunks[2];
    if app.detail_open && body.height >= 8 {
        let drawer_h = (body.height * 4 / 10).clamp(6, 16);
        let split = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(3), Constraint::Length(drawer_h)])
            .split(body);
        render_timeline(frame, split[0], app, &theme);
        render_detail_drawer(frame, split[1], app, &theme);
    } else {
        render_timeline(frame, body, app, &theme);
    }

    render_footer(frame, chunks[3], app, &theme);

    if app.help_open {
        let help_area = render_help_modal(frame, area, app, &theme);
        app.help_area = Some(help_area);
    } else {
        app.help_area = None;
    }
}

fn render_header(frame: &mut Frame, area: Rect, app: &AppState, theme: &TailTheme) {
    let title_style = theme.fg_accent().add_modifier(Modifier::BOLD);
    let mut left_spans = vec![Span::styled(" comb tail ", title_style)];

    let scope_text = format!(" [{}] ", app.scope_label);
    left_spans.extend(sanitized_spans(
        &scope_text,
        theme.pill_scope,
        theme.fg_tainted(),
    ));

    let count_text = if app.visible.len() == app.entries.len() {
        let noun = if app.entries.len() == 1 {
            "entry"
        } else {
            "entries"
        };
        format!(" {} {noun} ", app.entries.len())
    } else {
        format!(" {}/{} entries ", app.visible.len(), app.entries.len())
    };
    left_spans.push(Span::styled(count_text, theme.fg_muted()));

    let mut right_spans = Vec::new();
    let mut right_width = 0usize;

    if app.paused {
        let paused_text = format!(" [PAUSED (+{})] ", app.paused_new_count);
        right_width += UnicodeWidthStr::width(paused_text.as_str());
        right_spans.push(Span::styled(paused_text, theme.pill_paused));
    }

    let (conn_label, conn_style) = match app.connection {
        ConnectionState::Live => ("[live]", theme.pill_live),
        ConnectionState::LogOnly => ("[log-only]", theme.pill_warn),
        ConnectionState::Disconnected => ("[disconnected]", theme.pill_err),
    };
    let conn_text = format!(" {conn_label} ");
    right_width += UnicodeWidthStr::width(conn_text.as_str());
    right_spans.push(Span::styled(conn_text, conn_style));

    let badge_w = (right_width as u16).min(area.width);
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(0), Constraint::Length(badge_w)])
        .split(area);

    let left = Paragraph::new(Line::from(left_spans)).style(theme.header_style());
    let right = Paragraph::new(Line::from(right_spans)).style(theme.header_style());
    frame.render_widget(left, cols[0]);
    frame.render_widget(right, cols[1]);
}

fn render_filter_bar(frame: &mut Frame, area: Rect, app: &AppState, theme: &TailTheme) {
    let on_style = theme.fg_active().add_modifier(Modifier::BOLD);
    let off_style = theme.fg_muted();
    let lvl_label = app.min_level.map_or("all", LogLevel::as_str);

    let toggle_spans = vec![
        Span::styled(" [1]log ", if app.show_logs { on_style } else { off_style }),
        Span::styled(
            "[2]write ",
            if app.show_writes { on_style } else { off_style },
        ),
        Span::styled(
            "[3]life ",
            if app.show_lifecycle {
                on_style
            } else {
                off_style
            },
        ),
        Span::styled(
            "[4]stats ",
            if app.show_stats { on_style } else { off_style },
        ),
        Span::styled(
            format!("[l]lvl:{lvl_label} "),
            if app.min_level.is_some() {
                theme.fg_warn().add_modifier(Modifier::BOLD)
            } else {
                off_style
            },
        ),
    ];
    let right_width = (spans_width(&toggle_spans) as u16).min(area.width);

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(1), Constraint::Length(right_width)])
        .split(area);

    let filter_style = if app.filter_editing {
        theme.fg_accent().add_modifier(Modifier::BOLD)
    } else if app.filter_input.is_empty() {
        theme.fg_muted()
    } else {
        theme.fg_text()
    };

    let left_spans = if app.filter_input.is_empty() && !app.filter_editing {
        clip_spans(
            vec![Span::styled(
                " / filter: (press / to filter: text or key=val / key!=val)",
                filter_style,
            )],
            cols[0].width as usize,
            app.ascii,
        )
    } else if app.filter_editing {
        let chars: Vec<char> = app.filter_input.chars().collect();
        let cur = app.filter_cursor.min(chars.len());
        let before: String = chars[..cur].iter().collect();
        let caret_style = filter_style.add_modifier(Modifier::REVERSED);
        let mut spans = vec![Span::styled(" / filter: ", filter_style)];
        spans.extend(sanitized_spans(&before, filter_style, theme.fg_tainted()));
        if cur < chars.len() {
            let at: String = chars[cur..cur + 1].iter().collect();
            let after: String = chars[cur + 1..].iter().collect();
            spans.extend(sanitized_spans(&at, caret_style, theme.fg_tainted()));
            if !after.is_empty() {
                spans.extend(sanitized_spans(&after, filter_style, theme.fg_tainted()));
            }
        } else {
            spans.push(Span::styled("_", filter_style));
        }
        clip_spans(spans, cols[0].width as usize, app.ascii)
    } else {
        let mut spans = vec![Span::styled(" / filter: ", theme.fg_muted())];
        for (i, tok) in app.filter_input.split_whitespace().enumerate() {
            if i > 0 {
                spans.push(Span::raw(" "));
            }
            spans.extend(sanitized_spans(tok, theme.pill_filter, theme.fg_tainted()));
        }
        clip_spans(spans, cols[0].width as usize, app.ascii)
    };

    frame.render_widget(Paragraph::new(Line::from(left_spans)), cols[0]);
    frame.render_widget(Paragraph::new(Line::from(toggle_spans)), cols[1]);
}

fn badge_for_entry(entry: &TailEntry, theme: &TailTheme) -> (&'static str, Style) {
    match entry.kind {
        EntryKind::Log => match entry.level {
            Some(LogLevel::Error) => ("ERROR", theme.log_style(LogLevel::Error)),
            Some(LogLevel::Warn) => ("WARN ", theme.log_style(LogLevel::Warn)),
            Some(LogLevel::Info) => ("INFO ", theme.log_style(LogLevel::Info)),
            Some(LogLevel::Debug) => ("DEBUG", theme.log_style(LogLevel::Debug)),
            Some(LogLevel::Trace) => ("TRACE", theme.log_style(LogLevel::Trace)),
            None => ("LOG  ", theme.fg_muted()),
        },
        EntryKind::Write => ("WRITE", theme.fg_accent()),
        EntryKind::Stats => ("STATS", theme.fg_muted()),
        EntryKind::Lifecycle => ("LIFE ", theme.fg_active()),
        EntryKind::Reload => ("RELD ", theme.fg_warn()),
        EntryKind::Status => ("NOTE ", theme.fg_warn()),
    }
}

fn push_json_string_spans(s: &str, normal: Style, tainted: Style, out: &mut Vec<Span<'static>>) {
    out.push(Span::styled("\"", normal));
    for seg in sanitize_control_chars(s) {
        if seg.tainted {
            out.push(Span::styled(seg.text, tainted));
        } else {
            let escaped = seg.text.replace('\\', "\\\\").replace('"', "\\\"");
            out.push(Span::styled(escaped, normal));
        }
    }
    out.push(Span::styled("\"", normal));
}

fn push_json_compact_spans(
    val: &serde_json::Value,
    normal: Style,
    tainted: Style,
    out: &mut Vec<Span<'static>>,
) {
    match val {
        serde_json::Value::Null => out.push(Span::styled("null", normal)),
        serde_json::Value::Bool(b) => {
            out.push(Span::styled(if *b { "true" } else { "false" }, normal));
        }
        serde_json::Value::Number(n) => out.push(Span::styled(n.to_string(), normal)),
        serde_json::Value::String(s) => push_json_string_spans(s, normal, tainted, out),
        serde_json::Value::Array(items) => {
            out.push(Span::styled("[", normal));
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(Span::styled(",", normal));
                }
                push_json_compact_spans(item, normal, tainted, out);
            }
            out.push(Span::styled("]", normal));
        }
        serde_json::Value::Object(map) => {
            out.push(Span::styled("{", normal));
            for (i, (k, v)) in map.iter().enumerate() {
                if i > 0 {
                    out.push(Span::styled(",", normal));
                }
                push_json_string_spans(k, normal, tainted, out);
                out.push(Span::styled(":", normal));
                push_json_compact_spans(v, normal, tainted, out);
            }
            out.push(Span::styled("}", normal));
        }
    }
}

fn push_json_pretty_lines(
    val: &serde_json::Value,
    prefix: &str,
    indent: usize,
    normal: Style,
    tainted: Style,
    out: &mut Vec<Line<'static>>,
) {
    let pad = " ".repeat(indent);
    match val {
        serde_json::Value::Object(map) if !map.is_empty() => {
            out.push(Line::from(Span::styled(format!("{prefix}{pad}{{"), normal)));
            let len = map.len();
            for (i, (k, v)) in map.iter().enumerate() {
                let comma = if i + 1 < len { "," } else { "" };
                let child_pad = " ".repeat(indent + 2);
                match v {
                    serde_json::Value::Object(inner) if !inner.is_empty() => {
                        let mut spans = vec![Span::styled(format!("{prefix}{child_pad}"), normal)];
                        push_json_string_spans(k, normal, tainted, &mut spans);
                        spans.push(Span::styled(": {", normal));
                        out.push(Line::from(spans));
                        push_json_object_entries(inner, prefix, indent + 4, normal, tainted, out);
                        out.push(Line::from(Span::styled(
                            format!("{prefix}{child_pad}}}{comma}"),
                            normal,
                        )));
                    }
                    serde_json::Value::Array(inner) if !inner.is_empty() => {
                        let mut spans = vec![Span::styled(format!("{prefix}{child_pad}"), normal)];
                        push_json_string_spans(k, normal, tainted, &mut spans);
                        spans.push(Span::styled(": [", normal));
                        out.push(Line::from(spans));
                        push_json_array_items(inner, prefix, indent + 4, normal, tainted, out);
                        out.push(Line::from(Span::styled(
                            format!("{prefix}{child_pad}]{comma}"),
                            normal,
                        )));
                    }
                    _ => {
                        let mut spans = vec![Span::styled(format!("{prefix}{child_pad}"), normal)];
                        push_json_string_spans(k, normal, tainted, &mut spans);
                        spans.push(Span::styled(": ", normal));
                        push_json_compact_spans(v, normal, tainted, &mut spans);
                        if !comma.is_empty() {
                            spans.push(Span::styled(comma, normal));
                        }
                        out.push(Line::from(spans));
                    }
                }
            }
            out.push(Line::from(Span::styled(format!("{prefix}{pad}}}"), normal)));
        }
        serde_json::Value::Array(items) if !items.is_empty() => {
            out.push(Line::from(Span::styled(format!("{prefix}{pad}["), normal)));
            push_json_array_items(items, prefix, indent + 2, normal, tainted, out);
            out.push(Line::from(Span::styled(format!("{prefix}{pad}]"), normal)));
        }
        _ => {
            let mut spans = vec![Span::styled(format!("{prefix}{pad}"), normal)];
            push_json_compact_spans(val, normal, tainted, &mut spans);
            out.push(Line::from(spans));
        }
    }
}

fn push_json_object_entries(
    map: &serde_json::Map<String, serde_json::Value>,
    prefix: &str,
    indent: usize,
    normal: Style,
    tainted: Style,
    out: &mut Vec<Line<'static>>,
) {
    let pad = " ".repeat(indent);
    let len = map.len();
    for (i, (k, v)) in map.iter().enumerate() {
        let comma = if i + 1 < len { "," } else { "" };
        let mut spans = vec![Span::styled(format!("{prefix}{pad}"), normal)];
        push_json_string_spans(k, normal, tainted, &mut spans);
        spans.push(Span::styled(": ", normal));
        push_json_compact_spans(v, normal, tainted, &mut spans);
        if !comma.is_empty() {
            spans.push(Span::styled(comma, normal));
        }
        out.push(Line::from(spans));
    }
}

fn push_json_array_items(
    items: &[serde_json::Value],
    prefix: &str,
    indent: usize,
    normal: Style,
    tainted: Style,
    out: &mut Vec<Line<'static>>,
) {
    let pad = " ".repeat(indent);
    let len = items.len();
    for (i, item) in items.iter().enumerate() {
        let comma = if i + 1 < len { "," } else { "" };
        let mut spans = vec![Span::styled(format!("{prefix}{pad}"), normal)];
        push_json_compact_spans(item, normal, tainted, &mut spans);
        if !comma.is_empty() {
            spans.push(Span::styled(comma, normal));
        }
        out.push(Line::from(spans));
    }
}

fn detail_preview_spans(entry: &TailEntry, theme: &TailTheme, ascii: bool) -> Vec<Span<'static>> {
    let tainted = theme.fg_tainted();
    let arrow = if ascii { " -> " } else { " → " };

    match entry.kind {
        EntryKind::Write => {
            let mut spans = Vec::new();
            match (&entry.old, &entry.new) {
                (Some(old), Some(new)) => {
                    push_json_compact_spans(old, theme.fg_muted(), tainted, &mut spans);
                    spans.push(Span::styled(arrow, theme.fg_muted()));
                    push_json_compact_spans(new, theme.fg_text(), tainted, &mut spans);
                }
                (None, Some(new)) => {
                    spans.push(Span::styled("+ ", theme.fg_active()));
                    push_json_compact_spans(new, theme.fg_text(), tainted, &mut spans);
                }
                (Some(old), None) => {
                    spans.push(Span::styled("- ", theme.fg_error()));
                    push_json_compact_spans(old, theme.fg_muted(), tainted, &mut spans);
                }
                (None, None) => {
                    let msg = entry.message.as_deref().unwrap_or("write");
                    spans.extend(sanitized_spans(msg, theme.fg_text(), tainted));
                }
            }
            if entry.truncated {
                let marker = if ascii { " [truncated]" } else { " …" };
                spans.push(Span::styled(marker, tainted));
            }
            spans
        }
        EntryKind::Log => {
            let msg = entry.message.as_deref().unwrap_or("");
            sanitized_spans(msg, theme.fg_text(), tainted)
        }
        EntryKind::Lifecycle => {
            let raw = entry.message.as_deref().unwrap_or("");
            let msg = if ascii {
                raw.replace('→', "->")
            } else {
                raw.to_string()
            };
            sanitized_spans(&msg, theme.fg_text(), tainted)
        }
        EntryKind::Stats | EntryKind::Reload | EntryKind::Status => {
            let msg = entry.message.as_deref().unwrap_or("");
            let base = if entry.kind == EntryKind::Status {
                theme.fg_warn()
            } else {
                theme.fg_muted()
            };
            sanitized_spans(msg, base, tainted)
        }
    }
}

fn render_timeline(frame: &mut Frame, area: Rect, app: &mut AppState, theme: &TailTheme) {
    app.timeline_area = area;
    if area.height == 0 {
        app.viewport_height = 0;
        return;
    }

    let total_w = area.width as usize;
    let header_style = theme.fg_muted().add_modifier(Modifier::BOLD);
    let header_text = format!(
        "  {:<12}  {:<5}  {:<22}  {}",
        "TIME", "KIND", "SCOPE", "DETAIL"
    );
    let header_line = Line::from(pad_spans(
        vec![Span::styled(header_text, header_style)],
        total_w,
        app.ascii,
    ));
    frame.render_widget(
        Paragraph::new(header_line),
        Rect {
            x: area.x,
            y: area.y,
            width: area.width,
            height: 1,
        },
    );

    let viewport_height = area.height.saturating_sub(1) as usize;
    app.viewport_height = viewport_height;
    if viewport_height == 0 {
        return;
    }

    let body_area = Rect {
        x: area.x,
        y: area.y + 1,
        width: area.width,
        height: area.height - 1,
    };

    if app.visible.is_empty() {
        app.scroll_offset = 0;
        let msg = if app.entries.is_empty() {
            match app.connection {
                ConnectionState::Disconnected => "Waiting for daemon or log entries...",
                ConnectionState::LogOnly => "No log entries yet (daemon offline)...",
                ConnectionState::Live => "No timeline entries yet...",
            }
        } else {
            "No entries match current filter / kind toggles"
        };
        let placeholder = Paragraph::new(Line::from(clip_spans(
            vec![Span::styled(format!("  {msg}"), theme.fg_muted())],
            total_w,
            app.ascii,
        )));
        frame.render_widget(placeholder, body_area);
        return;
    }

    let selected = app.selected.min(app.visible.len() - 1);
    app.selected = selected;
    if selected < app.scroll_offset {
        app.scroll_offset = selected;
    } else if selected >= app.scroll_offset + viewport_height {
        app.scroll_offset = selected + 1 - viewport_height;
    }
    let max_offset = app.visible.len().saturating_sub(viewport_height);
    if app.scroll_offset > max_offset {
        app.scroll_offset = max_offset;
    }

    let end = (app.scroll_offset + viewport_height).min(app.visible.len());
    let gutter_sel = if app.ascii { "> " } else { "▶ " };
    let scope_col_w = 22usize;
    let prefix_w = 2 + 12 + 2 + 5 + 2 + scope_col_w + 2;
    let detail_w = total_w.saturating_sub(prefix_w);

    let mut lines = Vec::with_capacity(end - app.scroll_offset);
    for vis_idx in app.scroll_offset..end {
        let entry = &app.entries[app.visible[vis_idx]];
        let is_selected = vis_idx == selected;

        let ts = format_time_local_ms(entry.at_ms);
        let (badge, badge_style) = badge_for_entry(entry, theme);
        let scope_raw = format_scope_col(entry, app.home.as_deref());
        let scope_spans = pad_spans(
            sanitized_spans(&scope_raw, theme.fg_product(), theme.fg_tainted()),
            scope_col_w,
            app.ascii,
        );
        let detail_spans = clip_spans(
            detail_preview_spans(entry, theme, app.ascii),
            detail_w,
            app.ascii,
        );

        let mut row_spans = Vec::with_capacity(scope_spans.len() + detail_spans.len() + 8);
        row_spans.push(Span::raw(if is_selected { gutter_sel } else { "  " }));
        row_spans.push(Span::styled(ts, theme.fg_muted()));
        row_spans.push(Span::raw("  "));
        row_spans.push(Span::styled(badge, badge_style));
        row_spans.push(Span::raw("  "));
        row_spans.extend(scope_spans);
        row_spans.push(Span::raw("  "));
        row_spans.extend(detail_spans);

        let used = spans_width(&row_spans);
        if used < total_w {
            row_spans.push(Span::raw(" ".repeat(total_w - used)));
        }

        if is_selected {
            let sel_style = theme.selected();
            for span in &mut row_spans {
                if let Some(bg) = theme.selected_bg {
                    span.style = span
                        .style
                        .patch(Style::default().bg(bg).add_modifier(Modifier::BOLD));
                } else {
                    span.style = span.style.patch(sel_style);
                }
            }
        }

        lines.push(Line::from(row_spans));
    }

    frame.render_widget(Paragraph::new(lines), body_area);
}

fn render_detail_drawer(frame: &mut Frame, area: Rect, app: &AppState, theme: &TailTheme) {
    let Some(entry) = app.selected_entry() else {
        let block = bordered_block(app.ascii)
            .title(" Detail ")
            .border_style(theme.fg_muted());
        let p = Paragraph::new(Line::from(Span::styled(
            "No entry selected",
            theme.fg_muted(),
        )))
        .block(block);
        frame.render_widget(p, area);
        return;
    };

    let mut title = format!(" Detail: {} ", entry.kind.as_str().to_uppercase());
    if let Some(lvl) = entry.level {
        title.push_str(&format!("({}) ", lvl.as_str()));
    }
    if let Some(gen_id) = entry.generation {
        title.push_str(&format!("#{gen_id} "));
    }

    let block = bordered_block(app.ascii)
        .title(title)
        .border_style(theme.fg_accent());

    let mut lines: Vec<Line<'static>> = Vec::new();
    let tainted = theme.fg_tainted();

    // Metadata header line.
    let mut meta_parts = vec![format!("time={}", format_time_local_ms(entry.at_ms))];
    if let Some(p) = &entry.provider {
        meta_parts.push(format!("provider={p}"));
    }
    if let Some(f) = &entry.facet {
        meta_parts.push(format!("facet={f}"));
    }
    if let Some(s) = &entry.source {
        meta_parts.push(format!("source={s}"));
    }
    if let Some(field) = &entry.field {
        meta_parts.push(format!("field={field}"));
    }
    if let Some(t) = &entry.target {
        meta_parts.push(format!("target={t}"));
    }
    if let Some(path) = &entry.path {
        meta_parts.push(format!("path={}", compact_path(path, app.home.as_deref())));
    }
    if entry.truncated {
        meta_parts.push("truncated=true".to_string());
    }
    lines.push(Line::from(sanitized_spans(
        &meta_parts.join("  "),
        theme.fg_muted(),
        tainted,
    )));

    match entry.kind {
        EntryKind::Write => {
            if let Some(old) = &entry.old {
                lines.push(Line::from(Span::styled(
                    "old:",
                    theme.fg_error().add_modifier(Modifier::BOLD),
                )));
                push_json_pretty_lines(old, "- ", 0, theme.fg_error(), tainted, &mut lines);
            }
            if let Some(new) = &entry.new {
                lines.push(Line::from(Span::styled(
                    "new:",
                    theme.fg_active().add_modifier(Modifier::BOLD),
                )));
                push_json_pretty_lines(new, "+ ", 0, theme.fg_active(), tainted, &mut lines);
            }
            if entry.old.is_none()
                && entry.new.is_none()
                && let Some(msg) = &entry.message
            {
                lines.push(Line::from(sanitized_spans(msg, theme.fg_text(), tainted)));
            }
        }
        EntryKind::Log => {
            if let Some(msg) = &entry.message {
                let mut spans = vec![Span::styled("message: ", theme.fg_muted())];
                spans.extend(sanitized_spans(msg, theme.fg_text(), tainted));
                lines.push(Line::from(spans));
            }
            if let Some(raw) = &entry.raw_json {
                lines.push(Line::from(Span::styled(
                    "fields:",
                    theme.fg_accent().add_modifier(Modifier::BOLD),
                )));
                push_json_pretty_lines(raw, "", 0, theme.fg_text(), tainted, &mut lines);
            }
        }
        EntryKind::Lifecycle | EntryKind::Stats | EntryKind::Reload | EntryKind::Status => {
            if let Some(msg) = &entry.message {
                lines.push(Line::from(sanitized_spans(msg, theme.fg_text(), tainted)));
            }
            if let Some(raw) = &entry.raw_json {
                push_json_pretty_lines(raw, "", 0, theme.fg_muted(), tainted, &mut lines);
            }
        }
    }

    let p = Paragraph::new(lines)
        .block(block)
        .wrap(Wrap { trim: false })
        .scroll((app.detail_scroll, 0));
    frame.render_widget(p, area);
}

fn render_footer(frame: &mut Frame, area: Rect, app: &AppState, theme: &TailTheme) {
    let text = if app.filter_editing {
        " Filter: type text or key=val / key!=val | Enter:apply Ctrl-u:clear Esc:exit"
    } else {
        " j/k:move G/Space:follow /:filter 1-4/a:kinds l:level Enter/d:detail c:clear ?:help q:quit"
    };
    let line = Line::from(clip_spans(
        vec![Span::styled(text, theme.fg_muted())],
        area.width as usize,
        app.ascii,
    ));
    frame.render_widget(Paragraph::new(line), area);
}

fn render_help_modal(frame: &mut Frame, area: Rect, app: &AppState, theme: &TailTheme) -> Rect {
    let w = 64u16.min(area.width.saturating_sub(4)).max(20);
    let h = 18u16.min(area.height.saturating_sub(2)).max(8);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    let modal_area = Rect {
        x,
        y,
        width: w,
        height: h,
    };

    let rows = [
        (
            "j / k, Up / Down",
            "Move selection (scrolling up pauses auto-follow)",
        ),
        (
            "PgUp / PgDn, g / G",
            "Page up/down, jump to top / resume bottom",
        ),
        ("Space", "Toggle pause / resume auto-follow"),
        ("/", "Edit live filter (text or key=val / key!=val)"),
        ("Ctrl-u / Esc", "Clear filter / exit filter edit"),
        ("1 / 2 / 3 / 4", "Toggle Logs / Writes / Lifecycle / Stats"),
        ("a", "Toggle all kinds + internal `_` provider"),
        ("l", "Cycle minimum log level"),
        ("Enter / d", "Toggle detail drawer (JSON diff / log fields)"),
        ("J / K, S-Down/Up", "Scroll detail drawer when open"),
        ("c", "Clear timeline buffer"),
        ("? / q / Ctrl-c", "Toggle help / quit"),
    ];

    let mut lines = Vec::with_capacity(rows.len() + 1);
    for (keys, desc) in rows {
        lines.push(Line::from(vec![
            Span::styled(
                format!(" {:<18} ", keys),
                theme.fg_accent().add_modifier(Modifier::BOLD),
            ),
            Span::styled(desc, theme.fg_text()),
        ]));
    }

    let block = bordered_block(app.ascii)
        .title(" comb tail --ui Help (press ? or Esc to close) ")
        .border_style(theme.fg_accent());

    frame.render_widget(Clear, modal_area);
    frame.render_widget(
        Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false }),
        modal_area,
    );
    modal_area
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::{EntryKind, TailEntry};
    use crate::theme::TailTheme;
    use crate::worker::ConnectionState;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use serde_json::json;

    #[test]
    fn ui_renders_header_timeline_detail_drawer_and_sanitizes_control_chars() {
        let mut app = AppState::new(100, TailTheme::default());
        app.connection = ConnectionState::Live;
        app.scope_label = "myapp".to_string();
        app.detail_open = true;
        app.push_entry(TailEntry {
            at_ms: 1_700_000_000_123,
            generation: Some(42),
            kind: EntryKind::Write,
            level: None,
            provider: Some("myapp".into()),
            facet: Some(":comb:put".into()),
            source: Some("put".into()),
            field: Some("status".into()),
            path: Some("/tmp/proj".into()),
            target: None,
            old: Some(json!({"state": "idle"})),
            new: Some(json!({"state": "boom \x1b[31mred\x1b[0m\x07"})),
            truncated: false,
            message: None,
            raw_json: None,
        });

        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        terminal
            .draw(|frame| render(frame, &mut app))
            .expect("draw");

        let buf = terminal.backend().buffer();
        let mut all_text = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                let sym = buf[(x, y)].symbol();
                assert!(
                    !sym.contains('\x1b') && !sym.contains('\x07') && !sym.contains('\r'),
                    "raw control character leaked into cell ({x}, {y}): {sym:?}"
                );
                all_text.push_str(sym);
            }
            all_text.push('\n');
        }

        assert!(
            all_text.contains("[live]"),
            "header must show [live] badge:\n{all_text}"
        );
        assert!(
            all_text.contains("\\x1b"),
            "sanitized ESC glyph must appear in rendered output:\n{all_text}"
        );
        assert!(
            all_text.contains("\"idle\"") && all_text.contains("\"state\""),
            "detail drawer must render pretty JSON old vs new diff:\n{all_text}"
        );
    }

    #[test]
    fn ui_renders_paused_badge_help_modal_and_log_fields_drawer() {
        let mut app = AppState::new(100, TailTheme::default());
        app.connection = ConnectionState::LogOnly;
        app.paused = true;
        app.paused_new_count = 3;
        app.detail_open = true;
        app.push_entry(TailEntry {
            at_ms: 1_700_000_000_500,
            generation: None,
            kind: EntryKind::Log,
            level: Some(LogLevel::Warn),
            provider: Some("git".into()),
            facet: None,
            source: None,
            field: None,
            path: Some("/tmp/repo".into()),
            target: Some("daemon::runner".into()),
            old: None,
            new: None,
            truncated: false,
            message: Some("slow command".into()),
            raw_json: Some(json!({"elapsed_ms": 420, "cmd": "git status"})),
        });

        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        terminal
            .draw(|frame| render(frame, &mut app))
            .expect("draw");

        let buf = terminal.backend().buffer();
        let mut text = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                text.push_str(buf[(x, y)].symbol());
            }
            text.push('\n');
        }

        assert!(text.contains("[log-only]"), "missing [log-only]:\n{text}");
        assert!(
            text.contains("[PAUSED (+4)]"),
            "push_entry while paused increments paused_new_count to 4:\n{text}"
        );
        assert!(
            text.contains("daemon::runner"),
            "missing log target:\n{text}"
        );
        assert!(
            text.contains("elapsed_ms"),
            "missing structured fields:\n{text}"
        );

        // Help modal renders over the layout.
        app.help_open = true;
        terminal
            .draw(|frame| render(frame, &mut app))
            .expect("draw help");
        let buf = terminal.backend().buffer();
        let mut help_text = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                help_text.push_str(buf[(x, y)].symbol());
            }
            help_text.push('\n');
        }
        assert!(
            help_text.contains("comb tail --ui Help"),
            "help modal must render:\n{help_text}"
        );
        assert!(
            help_text.contains("J / K, S-Down/Up"),
            "help modal must document detail scroll keys:\n{help_text}"
        );
    }

    #[test]
    fn ui_clamps_scroll_offset_without_trailing_blank_rows_when_visible_shrinks() {
        let mut app = AppState::new(100, TailTheme::default());
        app.connection = ConnectionState::Live;
        for i in 0..10u64 {
            app.push_entry(TailEntry {
                at_ms: 1_700_000_000_000 + i * 2,
                generation: Some(i),
                kind: EntryKind::Write,
                level: None,
                provider: Some("myapp".into()),
                facet: None,
                source: None,
                field: Some(format!("f{i}")),
                path: None,
                target: None,
                old: None,
                new: Some(json!(i)),
                truncated: false,
                message: None,
                raw_json: None,
            });
            app.push_entry(TailEntry {
                at_ms: 1_700_000_000_001 + i * 2,
                generation: None,
                kind: EntryKind::Log,
                level: Some(LogLevel::Info),
                provider: Some("myapp".into()),
                facet: None,
                source: None,
                field: None,
                path: None,
                target: Some("daemon::test".into()),
                old: None,
                new: None,
                truncated: false,
                message: Some(format!("log {i}")),
                raw_json: None,
            });
        }

        // Height 12 -> 1 header + 1 filter + 1 col header + 8 timeline body rows + 1 footer.
        let backend = TestBackend::new(100, 12);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        terminal
            .draw(|frame| render(frame, &mut app))
            .expect("draw");
        assert_eq!(app.viewport_height, 8);
        assert_eq!(app.scroll_offset, 12);

        // Pause near bottom, then hide logs so visible shrinks from 20 to 10 (> viewport 8).
        app.toggle_pause();
        app.toggle_kind(EntryKind::Log);
        assert_eq!(app.visible.len(), 10);

        terminal
            .draw(|frame| render(frame, &mut app))
            .expect("redraw after shrink");
        assert_eq!(
            app.scroll_offset, 2,
            "scroll_offset must clamp to visible.len() - viewport_height"
        );

        let buf = terminal.backend().buffer();
        // Timeline body rows are y = 3..11 (8 rows); every row must have a WRITE entry.
        for y in 3..11 {
            let row: String = (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect();
            assert!(
                row.contains("WRITE"),
                "row {y} should not be blank after shrinking visible:\n{row:?}"
            );
        }
    }
}

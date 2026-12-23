//! `ratatui` rendering for `combtop` (`comb-ui`): header bar, filter bar,
//! main table with row-flash highlights and inline multi-row tree expansion,
//! and `?` help modal.

use crate::app::{
    AppState, ConnectionMode, DetailData, DisplayEntry, OptionalCol, RenderedRow, SubRowId,
};
use crate::rows::{
    CycleWidths, FacetNode, LayerRecord, SortCol, TimeMode, build_facet_tree, format_age,
    format_age_with_polls, format_cycle, format_cycle_segments, format_poll, format_run,
    format_ttl, layer_facet_path, layer_is_expandable, layer_source_truncated,
    needs_expanded_value, row_base, row_facet, sanitize_cell, sanitize_plain, shown_path,
    shown_value,
};
use crate::theme::Palette;
use beachcomber::trust::ui::{ExpandLevel, ReviewItem, Staged, badge_for_call};
use libbeachcomber::path::Home;
use libbeachcomber::protocol::{CacheRow, PendingTrustItem, RowKind};
use libbeachcomber::render;
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::border;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use std::time::Duration;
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

type Theme = Palette;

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

    let theme = if app.color {
        app.palette
    } else {
        Palette::mono()
    };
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
    app.filter_area = chunks[1];
    render_filter_bar(frame, chunks[1], app, &theme);
    render_table(frame, chunks[2], app, &theme, &home);
    render_footer(frame, chunks[3], app, &theme);

    if app.help_open {
        let help_area = render_help_modal(frame, area, app, &theme);
        app.help_area = Some(help_area);
    } else {
        app.help_area = None;
    }

    if app.columns_open {
        let cols_area = render_columns_modal(frame, area, app, &theme);
        app.columns_area = Some(cols_area);
    } else {
        app.columns_area = None;
    }

    if app.trust_modal.is_some() {
        let trust_area = render_trust_modal(frame, area, app, &theme, &home);
        app.trust_modal_area = Some(trust_area);
    } else {
        app.trust_modal_area = None;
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
            theme.pill_err,
        ));
    }

    if !app.pending_trust.is_empty() {
        left_spans.push(Span::styled(
            format!(" !{} untrusted ", app.pending_trust.len()),
            theme.pill_warn,
        ));
    }

    if app.filter_untrusted_only {
        left_spans.push(Span::styled(" [untrusted] ", theme.pill_filter));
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
    left_spans.push(Span::styled(scope, theme.pill_scope));

    let mut right_spans = Vec::new();
    let mut right_width: usize = 0;
    if app.paused {
        let paused_text = " [paused] ";
        right_width += UnicodeWidthStr::width(paused_text);
        right_spans.push(Span::styled(paused_text, theme.pill_paused));
    }

    let (conn_label, conn_style) = match app.connection {
        ConnectionMode::Live => ("[live]", theme.pill_live),
        ConnectionMode::Polling => ("[polling]", theme.pill_paused),
        ConnectionMode::Disconnected => ("[disconnected]", theme.pill_err),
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

fn render_filter_bar(frame: &mut Frame, area: Rect, app: &AppState, theme: &Theme) {
    let arrow = match (app.sort_desc, app.ascii) {
        (false, false) => "↑",
        (true, false) => "↓",
        (false, true) => "^",
        (true, true) => "v",
    };
    let all_label = if app.all { "on" } else { "off" };
    let right_text = format!(
        "sort: {} {}  [a]ll:{}  [v]iew:{}  [t]ime:{} ",
        app.sort_col.name(),
        arrow,
        all_label,
        app.view_mode.label(),
        app.time_mode.label()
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
        let mut segs = vec![(" / filter: ".to_string(), theme.dim())];
        for (i, tok) in app.filter_expr.split_whitespace().enumerate() {
            if i > 0 {
                segs.push((" ".to_string(), Style::default()));
            }
            segs.push((sanitize_plain(tok), theme.pill_filter));
        }
        clip_styled_segments(&segs, cols[0].width as usize, app.ascii)
    };
    let left = Paragraph::new(left_line);
    let right = Paragraph::new(Line::from(Span::styled(right_text, theme.dim())));
    frame.render_widget(left, cols[0]);
    frame.render_widget(right, cols[1]);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TableCol {
    Key,
    Optional(OptionalCol),
    Value,
}

impl TableCol {
    fn is_right_aligned(self) -> bool {
        matches!(
            self,
            TableCol::Optional(OptionalCol::Age | OptionalCol::Poll | OptionalCol::Run)
        )
    }
}

struct TableLayout {
    wide: bool,
    cols: Vec<TableCol>,
    headers: Vec<&'static str>,
    widths: Vec<usize>,
    source_w: usize,
    value_w: usize,
    column_bounds: Vec<(u16, u16, SortCol)>,
}

fn compute_table_layout(area: Rect, app: &AppState, cycle_col_w: usize) -> TableLayout {
    let wide = area.width >= 100;
    let usable_w = area.width.saturating_sub(2) as usize;

    let visible_opt: Vec<OptionalCol> = OptionalCol::ALL
        .into_iter()
        .filter(|&c| app.is_col_visible(c, wide))
        .collect();
    let has_path = visible_opt.contains(&OptionalCol::Path);

    let source_w = if usable_w >= 114 {
        17
    } else if usable_w >= 106 {
        15
    } else {
        13
    };
    let fixed_opt_w = |col: OptionalCol| -> usize {
        match col {
            OptionalCol::Source => source_w,
            OptionalCol::Path => 0, // flex
            OptionalCol::Cycle => cycle_col_w,
            OptionalCol::Age => 8,
            OptionalCol::Poll => 6,
            OptionalCol::Ttl => 17,
            OptionalCol::Run => 7,
        }
    };

    let fixed_sum: usize = visible_opt.iter().map(|&c| fixed_opt_w(c)).sum();
    let num_cols = 2 + visible_opt.len();
    let gaps = num_cols.saturating_sub(1);
    let flex = usable_w.saturating_sub(fixed_sum + gaps);

    let (key_w, path_w, value_w) = if has_path {
        if flex >= 30 {
            let k = (flex * 34 / 100).clamp(12, 28);
            let p = (flex * 28 / 100).clamp(10, 24);
            let v = flex.saturating_sub(k + p).max(8);
            (k, p, v)
        } else {
            let k = (flex / 3).max(1);
            let p = (flex / 3).max(1);
            let v = flex.saturating_sub(k + p).max(1);
            (k, p, v)
        }
    } else if flex >= 20 {
        let k = (flex * 40 / 100).clamp(12, 26);
        let v = flex.saturating_sub(k).max(1);
        (k, 0, v)
    } else {
        let k = (flex / 2).max(1);
        let v = flex.saturating_sub(k).max(1);
        (k, 0, v)
    };

    let mut cols = Vec::with_capacity(num_cols);
    let mut headers = Vec::with_capacity(num_cols);
    let mut widths = Vec::with_capacity(num_cols);
    let mut sort_cols = Vec::with_capacity(num_cols);

    let push_opt = |opt: OptionalCol,
                    cols: &mut Vec<TableCol>,
                    headers: &mut Vec<&'static str>,
                    widths: &mut Vec<usize>,
                    sort_cols: &mut Vec<SortCol>| {
        cols.push(TableCol::Optional(opt));
        headers.push(opt.header());
        widths.push(if opt == OptionalCol::Path {
            path_w
        } else {
            fixed_opt_w(opt)
        });
        sort_cols.push(opt.sort_col());
    };

    cols.push(TableCol::Key);
    headers.push("KEY");
    widths.push(key_w);
    sort_cols.push(SortCol::Default);

    // Optional columns before VALUE: PATH, SOURCE
    for &opt in &visible_opt {
        if matches!(opt, OptionalCol::Path | OptionalCol::Source) {
            push_opt(opt, &mut cols, &mut headers, &mut widths, &mut sort_cols);
        }
    }

    cols.push(TableCol::Value);
    headers.push("VALUE");
    widths.push(value_w);
    sort_cols.push(SortCol::Value);

    // Optional columns after VALUE: CYCLE, AGE, POLL, TTL, RUN
    for &opt in &visible_opt {
        if !matches!(opt, OptionalCol::Path | OptionalCol::Source) {
            push_opt(opt, &mut cols, &mut headers, &mut widths, &mut sort_cols);
        }
    }

    let mut x = area.x.saturating_add(2); // highlight gutter width ("▶ " / "> ")
    let mut column_bounds = Vec::with_capacity(widths.len());
    for (&w, &col) in widths.iter().zip(sort_cols.iter()) {
        let start = x;
        let end = x.saturating_add(w as u16);
        column_bounds.push((start, end, col));
        x = end.saturating_add(1); // single-space gap between columns
    }

    let shown_source_w = if visible_opt.contains(&OptionalCol::Source) {
        source_w
    } else {
        0
    };

    TableLayout {
        wide,
        cols,
        headers,
        widths,
        source_w: shown_source_w,
        value_w,
        column_bounds,
    }
}

fn clip_styled_segments(
    segments: &[(String, Style)],
    max_cols: usize,
    ascii: bool,
) -> Line<'static> {
    if max_cols == 0 {
        return Line::default();
    }
    let total_w: usize = segments
        .iter()
        .map(|(s, _)| UnicodeWidthStr::width(s.as_str()))
        .sum();
    let ellipsis = if ascii { "..." } else { "\u{2026}" };
    let ell_w = UnicodeWidthStr::width(ellipsis);
    if total_w <= max_cols {
        return Line::from(
            segments
                .iter()
                .filter(|(s, _)| !s.is_empty())
                .map(|(s, style)| Span::styled(s.clone(), *style))
                .collect::<Vec<_>>(),
        );
    }
    if max_cols <= ell_w {
        return Line::from(Span::raw(libbeachcomber::term::cut(ellipsis, max_cols, "")));
    }
    let mut budget = max_cols - ell_w;
    let mut spans = Vec::new();
    let mut last_style = Style::default();
    for (seg, style) in segments {
        if budget == 0 {
            break;
        }
        let mut buf = String::new();
        for ch in seg.chars() {
            let w = UnicodeWidthChar::width(ch).unwrap_or(0);
            if w > budget {
                budget = 0;
                break;
            }
            buf.push(ch);
            budget -= w;
        }
        if !buf.is_empty() {
            last_style = *style;
            spans.push(Span::styled(buf, *style));
        }
    }
    spans.push(Span::styled(ellipsis.to_string(), last_style));
    Line::from(spans)
}

fn spans_width(spans: &[Span<'_>]) -> usize {
    spans
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum()
}

fn push_padded_segments(
    out: &mut Vec<Span<'static>>,
    segments: &[(String, Style)],
    width: usize,
    ascii: bool,
) {
    if width == 0 {
        return;
    }
    let clipped = clip_styled_segments(segments, width, ascii);
    let used = spans_width(&clipped.spans);
    out.extend(clipped.spans);
    if used < width {
        out.push(Span::raw(" ".repeat(width - used)));
    }
}

fn push_padded_cell(
    out: &mut Vec<Span<'static>>,
    text: &str,
    width: usize,
    style: Style,
    ascii: bool,
) {
    if width == 0 {
        return;
    }
    let clipped = sanitize_cell(text, width, ascii);
    let used = UnicodeWidthStr::width(clipped.as_str());
    if !clipped.is_empty() {
        out.push(Span::styled(clipped, style));
    }
    if used < width {
        out.push(Span::raw(" ".repeat(width - used)));
    }
}

fn push_right_padded_cell(
    out: &mut Vec<Span<'static>>,
    text: &str,
    width: usize,
    style: Style,
    ascii: bool,
) {
    if width == 0 {
        return;
    }
    let clipped = sanitize_cell(text, width, ascii);
    let used = UnicodeWidthStr::width(clipped.as_str());
    if used < width {
        out.push(Span::raw(" ".repeat(width - used)));
    }
    if !clipped.is_empty() {
        out.push(Span::styled(clipped, style));
    }
}

fn key_cell_segments(
    provider: &str,
    field: &str,
    muted: bool,
    theme: &Theme,
) -> Vec<(String, Style)> {
    let clean_prov = sanitize_plain(provider);
    let clean_field = sanitize_plain(field);
    let joined = libbeachcomber::key::join(&clean_prov, &clean_field);
    if muted || row_facet(&clean_prov).is_none() {
        let style = if muted { theme.dim() } else { Style::default() };
        return vec![(joined, style)];
    }

    let colon = clean_prov.find(':').expect("row_facet returned Some");
    let prov_end = clean_prov.len();
    let base = joined[..colon].to_string();
    let facet_seg = joined[colon..prov_end].to_string();
    let facet_style = theme.facet(&facet_seg[1..]);
    let rest = joined[prov_end..].to_string();
    vec![
        (base, Style::default()),
        (facet_seg, facet_style),
        (rest, Style::default()),
    ]
}

fn build_header_line(
    cols: &[TableCol],
    headers: &[&'static str],
    widths: &[usize],
    total_w: usize,
    theme: &Theme,
    ascii: bool,
) -> Line<'static> {
    let mut text = String::with_capacity(total_w);
    text.push_str("  ");
    for (i, ((&col, &label), &w)) in cols
        .iter()
        .zip(headers.iter())
        .zip(widths.iter())
        .enumerate()
    {
        if i > 0 {
            text.push(' ');
        }
        let clipped = sanitize_cell(label, w, ascii);
        let used = UnicodeWidthStr::width(clipped.as_str());
        if col.is_right_aligned() {
            if used < w {
                for _ in 0..(w - used) {
                    text.push(' ');
                }
            }
            text.push_str(&clipped);
        } else {
            text.push_str(&clipped);
            if used < w {
                for _ in 0..(w - used) {
                    text.push(' ');
                }
            }
        }
    }
    let used = UnicodeWidthStr::width(text.as_str());
    if used < total_w {
        for _ in 0..(total_w - used) {
            text.push(' ');
        }
    }
    Line::from(Span::styled(text, theme.table_header()))
}

fn finalize_body_line(
    mut spans: Vec<Span<'static>>,
    selected: bool,
    row_bg: Option<Color>,
    total_w: usize,
    highlight_sym: &'static str,
    theme: &Theme,
) -> Line<'static> {
    let sel_style = theme.selected();
    let gutter = if selected {
        Span::styled(highlight_sym, sel_style)
    } else if let Some(bg) = row_bg {
        Span::styled("  ", Style::default().bg(bg))
    } else {
        Span::raw("  ")
    };
    let mut full = Vec::with_capacity(spans.len() + 2);
    full.push(gutter);
    if selected {
        for span in &mut spans {
            if let Some(bg) = theme.selected_bg {
                span.style = span
                    .style
                    .patch(Style::default().bg(bg).add_modifier(Modifier::BOLD));
            } else if theme.has_color() {
                span.style = span.style.add_modifier(Modifier::REVERSED | Modifier::BOLD);
            } else {
                span.style = span.style.add_modifier(Modifier::REVERSED);
            }
        }
    } else if let Some(bg) = row_bg {
        for span in &mut spans {
            if span.style.bg.is_none() {
                span.style = span.style.bg(bg);
            }
        }
    }
    full.append(&mut spans);
    let used = spans_width(&full);
    if used < total_w {
        let pad = " ".repeat(total_w - used);
        if selected {
            full.push(Span::styled(pad, sel_style));
        } else if let Some(bg) = row_bg {
            full.push(Span::styled(pad, Style::default().bg(bg)));
        } else {
            full.push(Span::raw(pad));
        }
    }
    Line::from(full)
}

fn cycle_cell_segments(
    row: &CacheRow,
    now_unix_ms: u64,
    time_mode: TimeMode,
    cycle_widths: CycleWidths,
    ascii: bool,
    base_style: Style,
) -> Vec<(String, Style)> {
    let dim_style = base_style.add_modifier(Modifier::DIM);
    format_cycle_segments(row, now_unix_ms, time_mode, cycle_widths, ascii)
        .into_iter()
        .map(|(text, is_dim)| (text, if is_dim { dim_style } else { base_style }))
        .collect()
}

fn tree_prefix_from_ancestors(ancestors_is_last: &[bool], glyphs: &TreeGlyphs) -> String {
    let mut s = String::with_capacity(ancestors_is_last.len() * 3);
    for &is_last in ancestors_is_last {
        s.push_str(glyphs.cont(is_last));
    }
    s
}

fn render_table(frame: &mut Frame, area: Rect, app: &mut AppState, theme: &Theme, home: &Home) {
    let time_mode = app.time_mode;
    let cycle_widths =
        CycleWidths::from_rows(app.visible.iter().map(|&idx| &app.rows[idx]), time_mode);
    let max_cycle_w = app
        .visible
        .iter()
        .map(|&idx| {
            let s = format_cycle(
                &app.rows[idx],
                app.now_unix_ms,
                time_mode,
                cycle_widths,
                app.ascii,
            );
            UnicodeWidthStr::width(s.as_str())
        })
        .max()
        .unwrap_or(0);
    let cycle_col_w = max_cycle_w.clamp(18, 28);

    let layout = compute_table_layout(area, app, cycle_col_w);
    let cols = layout.cols;
    let widths = layout.widths;
    let highlight_sym = if app.ascii { "> " } else { "▶ " };
    let total_w = area.width as usize;
    let viewport_height = area.height.saturating_sub(1) as usize;
    let full_body_w = area.width.saturating_sub(2) as usize;

    app.table_area = area;
    app.viewport_height = viewport_height;
    app.column_bounds = layout.column_bounds;
    app.last_source_width = layout.source_w;
    app.last_value_width = layout.value_w;
    app.last_table_wide = layout.wide;
    app.rendered_visual_rows.clear();

    if area.height > 0 {
        let header_line =
            build_header_line(&cols, &layout.headers, &widths, total_w, theme, app.ascii);
        let header_area = Rect {
            x: area.x,
            y: area.y,
            width: area.width,
            height: 1,
        };
        frame.render_widget(Paragraph::new(header_line), header_area);
    }

    if app.display_entries.is_empty() {
        app.scroll_offset = 0;
        app.pending_scroll_to_selected = false;
        app.pending_reveal_expanded = false;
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
        return;
    }

    let disconnected = app.connection == ConnectionMode::Disconnected;
    let ascii = app.ascii;
    let now_unix_ms = app.now_unix_ms;
    let glyphs = TreeGlyphs::new(ascii);
    let selected_entry = app.selected.min(app.display_entries.len() - 1);
    let selected_sub = app.selected_sub.clone();
    let mut selected_visual_idx = 0usize;
    let mut visual_lines: Vec<Line<'static>> = Vec::with_capacity(app.display_entries.len());
    let mut rendered_rows: Vec<RenderedRow> = Vec::with_capacity(app.display_entries.len());

    for (entry_pos, entry) in app.display_entries.iter().enumerate() {
        if entry_pos == selected_entry && selected_sub.is_none() {
            selected_visual_idx = visual_lines.len();
        }
        let is_selected = entry_pos == selected_entry && selected_sub.is_none();

        match entry {
            DisplayEntry::TreeGroup {
                raw_provider,
                label,
                depth,
                ancestors_is_last,
                is_last,
                expanded,
                leaf_count,
                error_count,
                untrusted_count,
                uniform_path,
                distinct_paths,
                ..
            } => {
                let dim = theme.dim();
                let mut key_segs = Vec::new();
                if *depth == 0 {
                    let chev = match (*expanded, ascii) {
                        (false, false) => "▶ ",
                        (true, false) => "▼ ",
                        (false, true) => "> ",
                        (true, true) => "v ",
                    };
                    key_segs.push((chev.to_string(), dim));
                    key_segs.extend(key_cell_segments(raw_provider, "", disconnected, theme));
                } else {
                    let prefix = tree_prefix_from_ancestors(ancestors_is_last, &glyphs);
                    let conn = glyphs.conn_expandable(*is_last, *expanded);
                    key_segs.push((format!("{prefix}{conn}"), dim));
                    key_segs.push((
                        sanitize_plain(label),
                        if disconnected { dim } else { Style::default() },
                    ));
                }

                let path_text = match uniform_path {
                    Some(p) => shown_path(p.as_deref(), home),
                    None if *distinct_paths > 1 => format!("{distinct_paths} paths"),
                    None => String::new(),
                };
                let sep = if ascii { " | " } else { " · " };
                let mut val_segs = Vec::new();
                if *leaf_count > 0 || *untrusted_count == 0 {
                    let field_word = if *leaf_count == 1 { "field" } else { "fields" };
                    val_segs.push((format!("{leaf_count} {field_word}"), dim));
                }
                if *error_count > 0 {
                    if !val_segs.is_empty() {
                        val_segs.push((sep.to_string(), dim));
                    }
                    val_segs.push((
                        format!("{error_count} err"),
                        if disconnected { dim } else { theme.error() },
                    ));
                }
                if *untrusted_count > 0 {
                    if !val_segs.is_empty() {
                        val_segs.push((sep.to_string(), dim));
                    }
                    val_segs.push((
                        format!("{untrusted_count} untrusted"),
                        if disconnected { dim } else { theme.warn() },
                    ));
                }

                let mut spans = Vec::with_capacity(cols.len() * 2);
                for (col_idx, (&col, &w)) in cols.iter().zip(widths.iter()).enumerate() {
                    if col_idx > 0 {
                        spans.push(Span::raw(" "));
                    }
                    match col {
                        TableCol::Key => {
                            push_padded_segments(&mut spans, &key_segs, w, ascii);
                        }
                        TableCol::Optional(OptionalCol::Path) => {
                            push_padded_cell(&mut spans, &path_text, w, dim, ascii);
                        }
                        TableCol::Value => {
                            push_padded_segments(&mut spans, &val_segs, w, ascii);
                        }
                        TableCol::Optional(_) => {
                            if w > 0 {
                                spans.push(Span::raw(" ".repeat(w)));
                            }
                        }
                    }
                }

                visual_lines.push(finalize_body_line(
                    spans,
                    is_selected,
                    None,
                    total_w,
                    highlight_sym,
                    theme,
                ));
                rendered_rows.push(RenderedRow {
                    vis_idx: entry_pos,
                    sub: None,
                    is_child: false,
                });
            }

            DisplayEntry::Leaf {
                vis_idx,
                key,
                tree_label,
                ancestors_is_last,
                is_last,
                ..
            } => {
                let row = &app.rows[app.visible[*vis_idx]];
                let flashing = app.is_flashing(key);
                let muted = disconnected || row.shadowed;
                let leaf_open = app.is_expanded(key);

                let val_raw = shown_value(row).unwrap_or_else(|| "-".to_string());
                let (key_segs, subrow_lead) = if let Some(label) = tree_label {
                    let prefix = tree_prefix_from_ancestors(ancestors_is_last, &glyphs);
                    let conn = glyphs.conn_expandable(*is_last, leaf_open);
                    let segs = vec![
                        (format!("{prefix}{conn}"), theme.dim()),
                        (
                            sanitize_plain(label),
                            if muted { theme.dim() } else { Style::default() },
                        ),
                    ];
                    let lead = format!("{prefix}{}", glyphs.cont(*is_last));
                    (segs, lead)
                } else {
                    (
                        key_cell_segments(&row.provider, &row.field, muted, theme),
                        "  ".to_string(),
                    )
                };

                let src_s = source_cell_style(row, muted, theme);
                let val_s = value_cell_style(row, &val_raw, muted, flashing, theme);
                let path_s = if muted { theme.dim() } else { Style::default() };
                let lifecycle_s = ttl_cell_style(row, muted, theme);

                let mut spans = Vec::with_capacity(cols.len() * 2);
                for (col_idx, (&col, &w)) in cols.iter().zip(widths.iter()).enumerate() {
                    if col_idx > 0 {
                        spans.push(Span::raw(" "));
                    }
                    match col {
                        TableCol::Key => {
                            push_padded_segments(&mut spans, &key_segs, w, ascii);
                        }
                        TableCol::Optional(OptionalCol::Source) => {
                            push_padded_cell(&mut spans, &row.source, w, src_s, ascii);
                        }
                        TableCol::Optional(OptionalCol::Path) => {
                            let path_raw = shown_path(row.path.as_deref(), home);
                            push_padded_cell(&mut spans, &path_raw, w, path_s, ascii);
                        }
                        TableCol::Optional(OptionalCol::Cycle) => {
                            let cycle_s = if !muted && row.failure.is_some() {
                                theme.pill_err
                            } else {
                                lifecycle_s
                            };
                            let cycle_segs = cycle_cell_segments(
                                row,
                                now_unix_ms,
                                time_mode,
                                cycle_widths,
                                ascii,
                                cycle_s,
                            );
                            push_padded_segments(&mut spans, &cycle_segs, w, ascii);
                        }
                        TableCol::Optional(OptionalCol::Age) => {
                            let age_raw = format_age_with_polls(
                                row.age_ms,
                                row.polls_elapsed,
                                time_mode,
                                ascii,
                            );
                            let age_s = if muted || age_raw == "-" {
                                theme.dim()
                            } else {
                                Style::default()
                            };
                            push_right_padded_cell(&mut spans, &age_raw, w, age_s, ascii);
                        }
                        TableCol::Optional(OptionalCol::Poll) => {
                            let poll_raw = format_poll(row, now_unix_ms, time_mode);
                            let poll_s = poll_cell_style(row, &poll_raw, muted, theme);
                            push_right_padded_cell(&mut spans, &poll_raw, w, poll_s, ascii);
                        }
                        TableCol::Optional(OptionalCol::Ttl) => {
                            let ttl_raw = format_ttl(row, time_mode, ascii);
                            push_padded_cell(&mut spans, &ttl_raw, w, lifecycle_s, ascii);
                        }
                        TableCol::Optional(OptionalCol::Run) => {
                            let run_raw = format_run(row);
                            let run_s = run_cell_style(row, &run_raw, muted, theme);
                            push_right_padded_cell(&mut spans, &run_raw, w, run_s, ascii);
                        }
                        TableCol::Value => {
                            push_padded_cell(&mut spans, &val_raw, w, val_s, ascii);
                        }
                    }
                }

                let top_row_bg = if !muted && row.failure.is_some() {
                    theme.error_bg
                } else {
                    None
                };
                visual_lines.push(finalize_body_line(
                    spans,
                    is_selected,
                    top_row_bg,
                    total_w,
                    highlight_sym,
                    theme,
                ));
                rendered_rows.push(RenderedRow {
                    vis_idx: entry_pos,
                    sub: None,
                    is_child: false,
                });

                if leaf_open {
                    let effective_layers = app.effective_layers_for(row);
                    let facet_tree = build_facet_tree(&effective_layers, app.facet_mode);
                    let error_owner = app
                        .template_error_owner(key, row, &facet_tree)
                        .map(str::to_string);
                    let show_value = app.needs_value_subrow(row);
                    let sub_lines = build_full_width_subrows(
                        row,
                        key,
                        &val_raw,
                        show_value,
                        &facet_tree,
                        error_owner.as_deref(),
                        app.detail_for(key),
                        &app.expanded_meta,
                        &subrow_lead,
                        &cols,
                        &widths,
                        layout.source_w,
                        layout.value_w,
                        full_body_w,
                        now_unix_ms,
                        time_mode,
                        muted,
                        ascii,
                        theme,
                        home,
                    );
                    for (sub_spans, id, is_child) in sub_lines {
                        let row_selected = entry_pos == selected_entry
                            && selected_sub.as_ref() == Some(&id)
                            && !is_child;
                        if row_selected {
                            selected_visual_idx = visual_lines.len();
                        }
                        let is_facet_error_child = is_child
                            && error_owner.as_deref().is_some_and(
                                |owner| matches!(&id, SubRowId::Facet(f) if f == owner),
                            )
                            && sub_spans.last().is_some_and(|s| s.style == theme.error());
                        let sub_row_bg =
                            if !muted && (id == SubRowId::Error || is_facet_error_child) {
                                theme.error_bg
                            } else {
                                theme.subtree_bg
                            };
                        visual_lines.push(finalize_body_line(
                            sub_spans,
                            row_selected,
                            sub_row_bg,
                            total_w,
                            highlight_sym,
                            theme,
                        ));
                        rendered_rows.push(RenderedRow {
                            vis_idx: entry_pos,
                            sub: Some(id),
                            is_child,
                        });
                    }
                }
            }

            DisplayEntry::FlatLayer {
                vis_idx,
                key,
                layer_idx,
            } => {
                let row = &app.rows[app.visible[*vis_idx]];
                let effective_layers = app.effective_layers_for(row);
                let Some(layer) = effective_layers.get(*layer_idx) else {
                    continue;
                };
                let flashing = layer.answered && app.is_flashing(key);
                let muted = disconnected || row.shadowed || !layer.answered;

                let facet_prov = format!(
                    "{}:{}",
                    row_base(&row.provider),
                    layer_facet_path(layer).join(":")
                );
                let key_segs = key_cell_segments(&facet_prov, &row.field, muted, theme);
                let path_raw = shown_path(layer.path.as_deref(), home);
                let src_raw = sanitize_plain(&layer.label);
                let val_raw = if layer.answered && row.value.is_null() && row.failure.is_some() {
                    shown_value(row).unwrap_or_else(|| "-".to_string())
                } else {
                    render::csv_cell(Some(&layer.value))
                };

                let path_s = if muted { theme.dim() } else { Style::default() };
                let src_s = if muted {
                    theme.dim()
                } else {
                    source_cell_style(row, false, theme)
                };
                let val_s = if muted {
                    theme.dim()
                } else if layer.answered {
                    value_cell_style(row, &val_raw, false, flashing, theme)
                } else {
                    Style::default()
                };
                let lifecycle_s = if layer.answered {
                    ttl_cell_style(row, muted, theme)
                } else {
                    theme.dim()
                };

                let mut spans = Vec::with_capacity(cols.len() * 2);
                for (col_idx, (&col, &w)) in cols.iter().zip(widths.iter()).enumerate() {
                    if col_idx > 0 {
                        spans.push(Span::raw(" "));
                    }
                    match col {
                        TableCol::Key => {
                            push_padded_segments(&mut spans, &key_segs, w, ascii);
                        }
                        TableCol::Optional(OptionalCol::Source) => {
                            push_padded_cell(&mut spans, &src_raw, w, src_s, ascii);
                        }
                        TableCol::Optional(OptionalCol::Path) => {
                            push_padded_cell(&mut spans, &path_raw, w, path_s, ascii);
                        }
                        TableCol::Optional(OptionalCol::Cycle) => {
                            if layer.answered {
                                let cycle_s = if !muted && row.failure.is_some() {
                                    theme.pill_err
                                } else {
                                    lifecycle_s
                                };
                                let cycle_segs = cycle_cell_segments(
                                    row,
                                    now_unix_ms,
                                    time_mode,
                                    cycle_widths,
                                    ascii,
                                    cycle_s,
                                );
                                push_padded_segments(&mut spans, &cycle_segs, w, ascii);
                            } else {
                                let age = format_age(layer.age_ms, time_mode);
                                push_padded_cell(
                                    &mut spans,
                                    &format!("--- {age}"),
                                    w,
                                    theme.dim(),
                                    ascii,
                                );
                            }
                        }
                        TableCol::Optional(OptionalCol::Age) => {
                            let age_raw = if layer.answered {
                                format_age_with_polls(
                                    row.age_ms,
                                    row.polls_elapsed,
                                    time_mode,
                                    ascii,
                                )
                            } else {
                                format_age(layer.age_ms, time_mode)
                            };
                            let age_s = if muted || age_raw == "-" {
                                theme.dim()
                            } else {
                                Style::default()
                            };
                            push_right_padded_cell(&mut spans, &age_raw, w, age_s, ascii);
                        }
                        TableCol::Optional(OptionalCol::Poll) => {
                            let poll_raw = if layer.answered {
                                format_poll(row, now_unix_ms, time_mode)
                            } else {
                                "-".to_string()
                            };
                            let poll_s = if layer.answered {
                                poll_cell_style(row, &poll_raw, muted, theme)
                            } else {
                                theme.dim()
                            };
                            push_right_padded_cell(&mut spans, &poll_raw, w, poll_s, ascii);
                        }
                        TableCol::Optional(OptionalCol::Ttl) => {
                            let ttl_raw = if layer.answered {
                                format_ttl(row, time_mode, ascii)
                            } else {
                                "---".to_string()
                            };
                            push_padded_cell(&mut spans, &ttl_raw, w, lifecycle_s, ascii);
                        }
                        TableCol::Optional(OptionalCol::Run) => {
                            let run_raw = if layer.answered {
                                format_run(row)
                            } else {
                                "-".to_string()
                            };
                            let run_s = if layer.answered {
                                run_cell_style(row, &run_raw, muted, theme)
                            } else {
                                theme.dim()
                            };
                            push_right_padded_cell(&mut spans, &run_raw, w, run_s, ascii);
                        }
                        TableCol::Value => {
                            push_padded_cell(&mut spans, &val_raw, w, val_s, ascii);
                        }
                    }
                }

                let top_row_bg = if !muted && layer.answered && row.failure.is_some() {
                    theme.error_bg
                } else {
                    None
                };
                visual_lines.push(finalize_body_line(
                    spans,
                    is_selected,
                    top_row_bg,
                    total_w,
                    highlight_sym,
                    theme,
                ));
                rendered_rows.push(RenderedRow {
                    vis_idx: entry_pos,
                    sub: None,
                    is_child: false,
                });

                if app.is_flat_expanded(key, *layer_idx) {
                    let sub_lines = build_flat_layer_subrows(
                        row,
                        key,
                        layer,
                        app.detail_for(key),
                        &app.expanded_meta,
                        &cols,
                        &widths,
                        layout.source_w,
                        layout.value_w,
                        full_body_w,
                        now_unix_ms,
                        time_mode,
                        disconnected || row.shadowed,
                        ascii,
                        theme,
                    );
                    for (sub_spans, id, is_child) in sub_lines {
                        let row_selected = entry_pos == selected_entry
                            && selected_sub.as_ref() == Some(&id)
                            && !is_child;
                        if row_selected {
                            selected_visual_idx = visual_lines.len();
                        }
                        let sub_row_bg = if !disconnected && id == SubRowId::Error {
                            theme.error_bg
                        } else {
                            theme.subtree_bg
                        };
                        visual_lines.push(finalize_body_line(
                            sub_spans,
                            row_selected,
                            sub_row_bg,
                            total_w,
                            highlight_sym,
                            theme,
                        ));
                        rendered_rows.push(RenderedRow {
                            vis_idx: entry_pos,
                            sub: Some(id),
                            is_child,
                        });
                    }
                }
            }

            DisplayEntry::Untrusted {
                trust_idx,
                key,
                tree_label,
                ancestors_is_last,
                is_last,
                ..
            } => {
                let Some(item) = app.pending_trust.get(*trust_idx) else {
                    continue;
                };
                let review = ReviewItem::from_pending(item);
                let muted = disconnected;
                let open = app.is_untrusted_expanded(key);
                let dim = theme.dim();
                let warn_s = if muted { dim } else { theme.warn() };
                let src_s = if muted { dim } else { theme.pill_warn };

                let (key_segs, subrow_lead) = if let Some(label) = tree_label {
                    let prefix = tree_prefix_from_ancestors(ancestors_is_last, &glyphs);
                    let conn = glyphs.conn_expandable(*is_last, open);
                    let segs = vec![
                        (format!("{prefix}{conn}"), dim),
                        (sanitize_plain(label), warn_s),
                    ];
                    let lead = format!("{prefix}{}", glyphs.cont(*is_last));
                    (segs, lead)
                } else {
                    (
                        vec![(sanitize_plain(&review.display_key()), warn_s)],
                        "  ".to_string(),
                    )
                };

                let val_segs =
                    untrusted_value_preview_segments(&review, layout.value_w, muted, ascii, theme);
                let path_raw = shown_path(item.path.as_deref(), home);
                let cycle_text = if ascii { "! trust" } else { "⚠ trust" };

                let mut spans = Vec::with_capacity(cols.len() * 2);
                for (col_idx, (&col, &w)) in cols.iter().zip(widths.iter()).enumerate() {
                    if col_idx > 0 {
                        spans.push(Span::raw(" "));
                    }
                    match col {
                        TableCol::Key => {
                            push_padded_segments(&mut spans, &key_segs, w, ascii);
                        }
                        TableCol::Optional(OptionalCol::Source) => {
                            push_padded_cell(&mut spans, "untrusted", w, src_s, ascii);
                        }
                        TableCol::Optional(OptionalCol::Path) => {
                            push_padded_cell(&mut spans, &path_raw, w, dim, ascii);
                        }
                        TableCol::Optional(OptionalCol::Cycle) => {
                            push_padded_cell(&mut spans, cycle_text, w, warn_s, ascii);
                        }
                        TableCol::Optional(
                            OptionalCol::Age | OptionalCol::Poll | OptionalCol::Run,
                        ) => {
                            push_right_padded_cell(&mut spans, "-", w, dim, ascii);
                        }
                        TableCol::Optional(OptionalCol::Ttl) => {
                            push_padded_cell(&mut spans, cycle_text, w, warn_s, ascii);
                        }
                        TableCol::Value => {
                            push_padded_segments(&mut spans, &val_segs, w, ascii);
                        }
                    }
                }

                visual_lines.push(finalize_body_line(
                    spans,
                    is_selected,
                    None,
                    total_w,
                    highlight_sym,
                    theme,
                ));
                rendered_rows.push(RenderedRow {
                    vis_idx: entry_pos,
                    sub: None,
                    is_child: false,
                });

                if open {
                    let sub_lines = build_untrusted_subrows(
                        item,
                        &review,
                        &subrow_lead,
                        &cols,
                        &widths,
                        full_body_w,
                        muted,
                        ascii,
                        theme,
                    );
                    for (sub_spans, id, is_child) in sub_lines {
                        visual_lines.push(finalize_body_line(
                            sub_spans,
                            false,
                            theme.subtree_bg,
                            total_w,
                            highlight_sym,
                            theme,
                        ));
                        rendered_rows.push(RenderedRow {
                            vis_idx: entry_pos,
                            sub: Some(id),
                            is_child,
                        });
                    }
                }
            }
        }
    }

    app.rendered_visual_rows = rendered_rows;

    let max_scroll = visual_lines.len().saturating_sub(viewport_height);
    if app.pending_scroll_to_selected || app.pending_reveal_expanded {
        if selected_visual_idx < app.scroll_offset {
            app.scroll_offset = selected_visual_idx;
        } else if viewport_height > 0 && selected_visual_idx >= app.scroll_offset + viewport_height
        {
            app.scroll_offset = selected_visual_idx + 1 - viewport_height;
        }
        if app.pending_reveal_expanded && viewport_height > 0 {
            let mut reveal_end_idx = selected_visual_idx;
            let selected_group_depth = match app.display_entries.get(selected_entry) {
                Some(DisplayEntry::TreeGroup { depth, .. }) if selected_sub.is_none() => {
                    Some(*depth)
                }
                _ => None,
            };
            for (i, rr) in app
                .rendered_visual_rows
                .iter()
                .enumerate()
                .skip(selected_visual_idx + 1)
            {
                let belongs = if let Some(g_depth) = selected_group_depth {
                    match app.display_entries.get(rr.vis_idx) {
                        Some(DisplayEntry::TreeGroup { depth, .. }) => *depth > g_depth,
                        Some(DisplayEntry::Leaf { .. } | DisplayEntry::Untrusted { .. }) => true,
                        _ => false,
                    }
                } else {
                    match selected_sub.as_ref() {
                        None => rr.vis_idx == selected_entry,
                        Some(SubRowId::Facet(id)) => {
                            rr.vis_idx == selected_entry
                                && match rr.sub.as_ref() {
                                    Some(SubRowId::Facet(other)) => {
                                        (other == id && rr.is_child)
                                            || other.starts_with(&format!("{id}/"))
                                            || other.starts_with(&format!("{id}#"))
                                    }
                                    _ => false,
                                }
                        }
                        Some(sub) => {
                            rr.vis_idx == selected_entry
                                && rr.sub.as_ref() == Some(sub)
                                && rr.is_child
                        }
                    }
                };
                if belongs {
                    reveal_end_idx = i;
                } else {
                    break;
                }
            }
            if reveal_end_idx >= app.scroll_offset + viewport_height {
                let desired = reveal_end_idx + 1 - viewport_height;
                app.scroll_offset = desired.min(selected_visual_idx);
            }
        }
        app.pending_scroll_to_selected = false;
        app.pending_reveal_expanded = false;
    }
    app.scroll_offset = app.scroll_offset.min(max_scroll);

    if viewport_height > 0 {
        let end = (app.scroll_offset + viewport_height).min(visual_lines.len());
        let visible_slice = visual_lines[app.scroll_offset..end].to_vec();
        let body_area = Rect {
            x: area.x,
            y: area.y.saturating_add(1),
            width: area.width,
            height: viewport_height as u16,
        };
        frame.render_widget(Paragraph::new(visible_slice), body_area);
    }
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

struct TreeGlyphs {
    mid: &'static str,
    end: &'static str,
    mid_closed: &'static str,
    end_closed: &'static str,
    mid_open: &'static str,
    end_open: &'static str,
    cont_mid: &'static str,
    cont_end: &'static str,
    answered: &'static str,
    shadowed: &'static str,
}

impl TreeGlyphs {
    fn new(ascii: bool) -> Self {
        if ascii {
            Self {
                mid: "|- ",
                end: "\\- ",
                mid_closed: "|> ",
                end_closed: "\\> ",
                mid_open: "|v ",
                end_open: "\\v ",
                cont_mid: "|  ",
                cont_end: "   ",
                answered: "*",
                shadowed: "o",
            }
        } else {
            Self {
                mid: "├─ ",
                end: "└─ ",
                mid_closed: "├▶ ",
                end_closed: "└▶ ",
                mid_open: "├▼ ",
                end_open: "└▼ ",
                cont_mid: "│  ",
                cont_end: "   ",
                answered: "●",
                shadowed: "○",
            }
        }
    }

    fn conn(&self, is_last: bool) -> &'static str {
        if is_last { self.end } else { self.mid }
    }

    fn conn_expandable(&self, is_last: bool, open: bool) -> &'static str {
        match (is_last, open) {
            (false, false) => self.mid_closed,
            (true, false) => self.end_closed,
            (false, true) => self.mid_open,
            (true, true) => self.end_open,
        }
    }

    fn cont(&self, is_last: bool) -> &'static str {
        if is_last {
            self.cont_end
        } else {
            self.cont_mid
        }
    }
}

struct SubRowWriter<'a> {
    out: Vec<(Vec<Span<'static>>, SubRowId, bool)>,
    cols: &'a [TableCol],
    widths: &'a [usize],
    full_w: usize,
    glyphs: TreeGlyphs,
    muted: bool,
    ascii: bool,
    theme: &'a Theme,
}

impl<'a> SubRowWriter<'a> {
    /// Available width for text starting at the `VALUE` column (spanning into
    /// trailing columns up to `full_w`). When `TableCol::Value` is absent from
    /// `self.cols`, degrades gracefully to the space starting after `KEY`,
    /// `PATH`, and `SOURCE`.
    fn value_avail_width(&self) -> usize {
        let mut used_w = 0usize;
        for (col_idx, (&col, &w)) in self.cols.iter().zip(self.widths.iter()).enumerate() {
            if col_idx > 0 {
                used_w += 1;
            }
            match col {
                TableCol::Value => {
                    return self.full_w.saturating_sub(used_w);
                }
                TableCol::Key | TableCol::Optional(OptionalCol::Path | OptionalCol::Source) => {
                    used_w += w;
                }
                TableCol::Optional(_) => {
                    if !self.cols.contains(&TableCol::Value) {
                        return self.full_w.saturating_sub(used_w);
                    }
                    used_w += w;
                }
            }
        }
        if used_w + 1 < self.full_w {
            self.full_w.saturating_sub(used_w + 1)
        } else {
            0
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_aligned_segments(
        &mut self,
        id: SubRowId,
        is_child: bool,
        key_segs: Vec<(String, Style)>,
        path: &str,
        path_style: Style,
        source: &str,
        source_style: Style,
        value_segs: &[(String, Style)],
    ) {
        let has_value_col = self.cols.contains(&TableCol::Value);
        let mut spans = Vec::with_capacity(self.cols.len() * 2);
        let mut used_w = 0usize;
        let mut wrote_value = false;
        for (col_idx, (&col, &w)) in self.cols.iter().zip(self.widths.iter()).enumerate() {
            if col_idx > 0 {
                spans.push(Span::raw(" "));
                used_w += 1;
            }
            match col {
                TableCol::Key => {
                    push_padded_segments(&mut spans, &key_segs, w, self.ascii);
                    used_w += w;
                }
                TableCol::Optional(OptionalCol::Path) => {
                    push_padded_cell(&mut spans, path, w, path_style, self.ascii);
                    used_w += w;
                }
                TableCol::Optional(OptionalCol::Source) => {
                    push_padded_cell(&mut spans, source, w, source_style, self.ascii);
                    used_w += w;
                }
                TableCol::Value => {
                    let avail = self.full_w.saturating_sub(used_w);
                    let clipped = clip_styled_segments(value_segs, avail, self.ascii);
                    spans.extend(clipped.spans);
                    wrote_value = true;
                    break;
                }
                TableCol::Optional(_) => {
                    if !has_value_col {
                        let avail = self.full_w.saturating_sub(used_w);
                        let clipped = clip_styled_segments(value_segs, avail, self.ascii);
                        spans.extend(clipped.spans);
                        wrote_value = true;
                        break;
                    }
                    spans.push(Span::raw(" ".repeat(w)));
                    used_w += w;
                }
            }
        }
        if !wrote_value && !value_segs.is_empty() && used_w + 1 < self.full_w {
            spans.push(Span::raw(" "));
            used_w += 1;
            let avail = self.full_w.saturating_sub(used_w);
            let clipped = clip_styled_segments(value_segs, avail, self.ascii);
            spans.extend(clipped.spans);
        }
        self.out.push((spans, id, is_child));
    }

    #[allow(clippy::too_many_arguments)]
    fn push_aligned_row(
        &mut self,
        id: SubRowId,
        is_child: bool,
        key_segs: Vec<(String, Style)>,
        path: &str,
        path_style: Style,
        source: &str,
        source_style: Style,
        value: &str,
        value_style: Style,
    ) {
        let clean_val = sanitize_plain(value);
        let value_segs = if clean_val.is_empty() {
            Vec::new()
        } else {
            vec![(clean_val, value_style)]
        };
        self.push_aligned_segments(
            id,
            is_child,
            key_segs,
            path,
            path_style,
            source,
            source_style,
            &value_segs,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn push_aligned_wrapped_entry(
        &mut self,
        id: &SubRowId,
        is_child: bool,
        first_key_segs: Vec<(String, Style)>,
        cont_key_segs: Vec<(String, Style)>,
        source: &str,
        source_style: Style,
        text: &str,
        text_style: Style,
    ) {
        let val_avail = self.value_avail_width();
        let mut wrapped = Vec::new();
        if val_avail == 0 {
            wrapped.push(sanitize_plain(text));
        } else {
            for seg in text.split('\n') {
                wrapped.extend(wrap_single_line(seg, val_avail));
            }
        }
        if wrapped.is_empty() {
            wrapped.push(String::new());
        }
        let dim = self.theme.dim();
        for (i, line) in wrapped.into_iter().enumerate() {
            let key_segs = if i == 0 {
                first_key_segs.clone()
            } else {
                cont_key_segs.clone()
            };
            let (src, src_s) = if i == 0 {
                (source, source_style)
            } else {
                ("", dim)
            };
            let val_segs = if line.is_empty() {
                Vec::new()
            } else {
                vec![(line, text_style)]
            };
            self.push_aligned_segments(
                id.clone(),
                is_child || i > 0,
                key_segs,
                "",
                dim,
                src,
                src_s,
                &val_segs,
            );
        }
    }

    fn push_aligned_entries(
        &mut self,
        id: &SubRowId,
        lead_prefix: &str,
        has_following_siblings: bool,
        entries: Vec<(Option<String>, String, Style)>,
    ) {
        let dim = self.theme.dim();
        let count = entries.len();
        for (ci, (label_opt, val_text, val_style)) in entries.into_iter().enumerate() {
            let entry_is_last = !has_following_siblings && ci + 1 == count;
            let mut first_key = vec![(
                format!("{lead_prefix}{}", self.glyphs.conn(entry_is_last)),
                dim,
            )];
            if let Some(label) = label_opt {
                first_key.push((sanitize_plain(&label), dim));
            }
            let cont_key = vec![(
                format!("{lead_prefix}{}", self.glyphs.cont(entry_is_last)),
                dim,
            )];
            self.push_aligned_wrapped_entry(
                id, true, first_key, cont_key, "", dim, &val_text, val_style,
            );
        }
    }

    fn push_cache_detail_children(
        &mut self,
        id: &SubRowId,
        lead_prefix: &str,
        cache_val: &serde_json::Value,
        text_style: Style,
    ) {
        let mut entries: Vec<(Option<String>, String, Style)> = Vec::new();
        match cache_val {
            serde_json::Value::Object(map) if !map.is_empty() => {
                for (k, v) in map {
                    entries.push((Some(k.clone()), format_json_leaf(v), text_style));
                }
            }
            val => {
                let pretty = serde_json::to_string_pretty(val).unwrap_or_else(|_| val.to_string());
                for raw_line in pretty.lines() {
                    entries.push((None, raw_line.to_string(), text_style));
                }
            }
        }
        if !entries.is_empty() {
            self.push_aligned_entries(id, lead_prefix, false, entries);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_layer_detail_children(
        &mut self,
        id: &SubRowId,
        lead_prefix: &str,
        has_following_siblings: bool,
        layer: &LayerRecord,
        source_w: usize,
        value_w: usize,
        text_style: Style,
    ) {
        let mut entries: Vec<(Option<String>, String, Style)> = Vec::new();

        if layer_source_truncated(layer, source_w) {
            entries.push((
                Some("source".to_string()),
                sanitize_plain(&layer.label),
                text_style,
            ));
        }

        let val_raw = render::csv_cell(Some(&layer.value));
        if needs_expanded_value(&layer.value, &val_raw, value_w) {
            for (label_opt, val_line) in format_expanded_value_entries(&layer.value, &val_raw) {
                entries.push((label_opt, val_line, text_style));
            }
        }

        if !entries.is_empty() {
            self.push_aligned_entries(id, lead_prefix, has_following_siblings, entries);
        }
    }

    fn push_error_children(
        &mut self,
        id: &SubRowId,
        lead_prefix: &str,
        has_following_siblings: bool,
        err_text: &str,
    ) {
        let dim = self.theme.dim();
        let style = if self.muted { dim } else { self.theme.error() };
        let first_key = vec![
            (
                format!("{lead_prefix}{}", self.glyphs.conn(!has_following_siblings)),
                dim,
            ),
            ("error".into(), style),
        ];
        let cont_key = vec![(
            format!("{lead_prefix}{}", self.glyphs.cont(!has_following_siblings)),
            dim,
        )];
        self.push_aligned_wrapped_entry(id, true, first_key, cont_key, "", dim, err_text, style);
    }

    #[allow(clippy::too_many_arguments)]
    fn push_meta_header(
        &mut self,
        id: &SubRowId,
        lead_prefix: &str,
        is_last: bool,
        open: bool,
        label: &str,
        label_style: Style,
        summary_segs: &[(String, Style)],
    ) {
        let dim = self.theme.dim();
        // `lead_prefix` + 3-col connector (`├▶ ` / `├▼ `) + 2-col status slot (`  `)
        // matches facet rows (`<lead>├▶ ● :facet`) so every label aligns vertically.
        let lead = format!(
            "{lead_prefix}{}  ",
            self.glyphs.conn_expandable(is_last, open)
        );
        let key_segs = vec![
            (lead, dim),
            (
                label.to_string(),
                if self.muted { dim } else { label_style },
            ),
        ];
        self.push_aligned_segments(id.clone(), false, key_segs, "", dim, "", dim, summary_segs);
    }
}

#[allow(clippy::too_many_arguments)]
fn render_facet_nodes(
    writer: &mut SubRowWriter<'_>,
    nodes: &[FacetNode<'_>],
    lead_prefix: &str,
    has_following_siblings: bool,
    key: &crate::app::RowKey,
    row: &CacheRow,
    error_owner: Option<&str>,
    expanded_meta: &std::collections::HashSet<(crate::app::RowKey, SubRowId)>,
    source_w: usize,
    value_w: usize,
    muted: bool,
    theme: &Theme,
    home: &Home,
) {
    let dim = theme.dim();
    let count = nodes.len();
    for (idx, node) in nodes.iter().enumerate() {
        let is_last = !has_following_siblings && idx + 1 == count;
        let sub = SubRowId::Facet(node.id.clone());
        let expandable = node.is_expandable(source_w, value_w);
        let open = expandable && expanded_meta.contains(&(key.clone(), sub.clone()));
        let conn = if expandable {
            writer.glyphs.conn_expandable(is_last, open)
        } else {
            writer.glyphs.conn(is_last)
        };
        let child_lead = format!("{lead_prefix}{}", writer.glyphs.cont(is_last));

        if let Some(cache_val) = node.cache_meta {
            let (summary_text, is_dim) = summarize_cache(Some(cache_val), false, writer.ascii);
            let summary_style = if muted || is_dim {
                dim
            } else {
                Style::default()
            };
            let key_segs = vec![
                (format!("{lead_prefix}{conn}  "), dim),
                (node.label.clone(), dim),
            ];
            writer.push_aligned_segments(
                sub.clone(),
                false,
                key_segs,
                "",
                dim,
                "",
                dim,
                &[(summary_text, summary_style)],
            );
            if open {
                writer.push_cache_detail_children(
                    &sub,
                    &child_lead,
                    cache_val,
                    if muted { dim } else { Style::default() },
                );
            }
            continue;
        }

        let active = node.answered && !muted;
        let glyph = if node.answered {
            writer.glyphs.answered
        } else {
            writer.glyphs.shadowed
        };
        let accent = if active {
            if node.root_facet == "template" {
                theme.facet("template")
            } else {
                theme.accent()
            }
        } else {
            dim
        };
        let text_style = if active { Style::default() } else { dim };
        let key_segs = vec![
            (format!("{lead_prefix}{conn}"), dim),
            (format!("{glyph} "), accent),
            (node.label.clone(), accent),
        ];
        let path_clean = shown_path(node.winner.path.as_deref(), home);
        let source_clean = sanitize_plain(&node.winner.label);
        let val_clean = sanitize_plain(&render::csv_cell(Some(&node.winner.value)));

        writer.push_aligned_row(
            sub.clone(),
            false,
            key_segs,
            &path_clean,
            text_style,
            &source_clean,
            accent,
            &val_clean,
            text_style,
        );

        let owns_error = error_owner == Some(node.id.as_str());
        let has_open_body = open
            && (!node.children.is_empty()
                || layer_source_truncated(node.winner, source_w)
                || needs_expanded_value(
                    &node.winner.value,
                    &render::csv_cell(Some(&node.winner.value)),
                    value_w,
                ));

        if owns_error && let Some(err) = row.failure.as_ref().and_then(|f| f.last_error.as_deref())
        {
            writer.push_error_children(&sub, &child_lead, has_open_body, err);
        }

        if open {
            let has_non_cache_children = node.children.iter().any(|c| c.cache_meta.is_none());
            if !has_non_cache_children {
                writer.push_layer_detail_children(
                    &sub,
                    &child_lead,
                    !node.children.is_empty(),
                    node.winner,
                    source_w,
                    value_w,
                    text_style,
                );
            }
            if !node.children.is_empty() {
                render_facet_nodes(
                    writer,
                    &node.children,
                    &child_lead,
                    false,
                    key,
                    row,
                    error_owner,
                    expanded_meta,
                    source_w,
                    value_w,
                    muted,
                    theme,
                    home,
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_full_width_subrows(
    row: &CacheRow,
    key: &crate::app::RowKey,
    val_raw: &str,
    show_value: bool,
    facet_tree: &[FacetNode<'_>],
    error_owner: Option<&str>,
    detail: Option<&DetailData>,
    expanded_meta: &std::collections::HashSet<(crate::app::RowKey, SubRowId)>,
    lead_prefix: &str,
    cols: &[TableCol],
    widths: &[usize],
    source_w: usize,
    value_w: usize,
    full_w: usize,
    now_unix_ms: u64,
    time_mode: TimeMode,
    muted: bool,
    ascii: bool,
    theme: &Theme,
    home: &Home,
) -> Vec<(Vec<Span<'static>>, SubRowId, bool)> {
    let mut writer = SubRowWriter {
        out: Vec::new(),
        cols,
        widths,
        full_w,
        glyphs: TreeGlyphs::new(ascii),
        muted,
        ascii,
        theme,
    };
    let dim = theme.dim();
    let is_rendered = matches!(row.kind, Some(RowKind::Rendered));
    let is_open = |sub: &SubRowId| expanded_meta.contains(&(key.clone(), sub.clone()));

    let has_layer_cache = facet_tree.iter().any(facet_node_has_cache);

    let mut meta_nodes: Vec<SubRowId> = Vec::new();
    meta_nodes.push(SubRowId::Stats);
    if detail.is_some_and(|d| !d.history.is_empty()) {
        meta_nodes.push(SubRowId::History);
    }
    if !has_layer_cache {
        meta_nodes.push(SubRowId::Cache);
    }
    if row.warn.is_some() || detail.is_some_and(|d| d.error.is_some()) {
        meta_nodes.push(SubRowId::Warn);
    }
    if row.failure.is_some() && error_owner.is_none() {
        meta_nodes.push(SubRowId::Error);
    }

    if show_value {
        let id = SubRowId::Value;
        let is_last = facet_tree.is_empty() && meta_nodes.is_empty();
        let open = is_open(&id);
        let label = if is_rendered { "product" } else { "value" };
        let preview = if row.value.is_null() {
            "(null)".to_string()
        } else {
            sanitize_plain(val_raw)
        };
        let preview_style = if muted || row.value.is_null() {
            dim
        } else if is_rendered {
            theme.accent()
        } else {
            Style::default()
        };
        let lead = format!(
            "{lead_prefix}{}  ",
            writer.glyphs.conn_expandable(is_last, open)
        );
        let key_segs = vec![(lead, dim), (label.into(), dim)];
        writer.push_aligned_row(
            id.clone(),
            false,
            key_segs,
            "",
            dim,
            "",
            dim,
            &preview,
            preview_style,
        );
        if open {
            let val_style = if muted || row.value.is_null() {
                dim
            } else {
                Style::default()
            };
            let child_lead = format!("{lead_prefix}{}", writer.glyphs.cont(is_last));
            let entries: Vec<(Option<String>, String, Style)> =
                format_expanded_value_entries(&row.value, val_raw)
                    .into_iter()
                    .map(|(k, v)| (k, v, val_style))
                    .collect();
            writer.push_aligned_entries(&id, &child_lead, false, entries);
        }
    }

    if !facet_tree.is_empty() {
        render_facet_nodes(
            &mut writer,
            facet_tree,
            lead_prefix,
            !meta_nodes.is_empty(),
            key,
            row,
            error_owner,
            expanded_meta,
            source_w,
            value_w,
            muted,
            theme,
            home,
        );
    }

    render_meta_subrows(
        &mut writer,
        meta_nodes,
        row,
        key,
        detail,
        None,
        expanded_meta,
        lead_prefix,
        cols,
        now_unix_ms,
        time_mode,
        muted,
        ascii,
        theme,
    );
    writer.out
}

#[allow(clippy::too_many_arguments)]
fn build_flat_layer_subrows(
    row: &CacheRow,
    key: &crate::app::RowKey,
    layer: &LayerRecord,
    detail: Option<&DetailData>,
    expanded_meta: &std::collections::HashSet<(crate::app::RowKey, SubRowId)>,
    cols: &[TableCol],
    widths: &[usize],
    source_w: usize,
    value_w: usize,
    full_w: usize,
    now_unix_ms: u64,
    time_mode: TimeMode,
    muted: bool,
    ascii: bool,
    theme: &Theme,
) -> Vec<(Vec<Span<'static>>, SubRowId, bool)> {
    let mut writer = SubRowWriter {
        out: Vec::new(),
        cols,
        widths,
        full_w,
        glyphs: TreeGlyphs::new(ascii),
        muted,
        ascii,
        theme,
    };
    let dim = theme.dim();
    let lead_prefix = "  ";
    let is_open = |sub: &SubRowId| expanded_meta.contains(&(key.clone(), sub.clone()));

    let mut meta_nodes: Vec<SubRowId> = Vec::new();
    meta_nodes.push(SubRowId::Stats);
    if detail.is_some_and(|d| !d.history.is_empty()) {
        meta_nodes.push(SubRowId::History);
    }
    meta_nodes.push(SubRowId::Cache);
    if row.warn.is_some() || detail.is_some_and(|d| d.error.is_some()) {
        meta_nodes.push(SubRowId::Warn);
    }
    if layer.answered && row.failure.is_some() {
        meta_nodes.push(SubRowId::Error);
    }

    if layer_is_expandable(layer, source_w, value_w) {
        let id = SubRowId::Value;
        let is_last = meta_nodes.is_empty();
        let open = is_open(&id);
        let val_raw = render::csv_cell(Some(&layer.value));
        let preview = sanitize_plain(&val_raw);
        let preview_style = if muted { dim } else { Style::default() };
        let lead = format!(
            "{lead_prefix}{}  ",
            writer.glyphs.conn_expandable(is_last, open)
        );
        let key_segs = vec![(lead, dim), ("value".into(), dim)];
        writer.push_aligned_row(
            id.clone(),
            false,
            key_segs,
            "",
            dim,
            "",
            dim,
            &preview,
            preview_style,
        );
        if open {
            let child_lead = format!("{lead_prefix}{}", writer.glyphs.cont(is_last));
            writer.push_layer_detail_children(
                &id,
                &child_lead,
                false,
                layer,
                source_w,
                value_w,
                if muted { dim } else { Style::default() },
            );
        }
    }

    render_meta_subrows(
        &mut writer,
        meta_nodes,
        row,
        key,
        detail,
        layer.cache.as_ref(),
        expanded_meta,
        lead_prefix,
        cols,
        now_unix_ms,
        time_mode,
        muted,
        ascii,
        theme,
    );
    writer.out
}

#[allow(clippy::too_many_arguments)]
fn render_meta_subrows(
    writer: &mut SubRowWriter<'_>,
    meta_nodes: Vec<SubRowId>,
    row: &CacheRow,
    key: &crate::app::RowKey,
    detail: Option<&DetailData>,
    cache_override: Option<&serde_json::Value>,
    expanded_meta: &std::collections::HashSet<(crate::app::RowKey, SubRowId)>,
    lead_prefix: &str,
    cols: &[TableCol],
    now_unix_ms: u64,
    time_mode: TimeMode,
    muted: bool,
    ascii: bool,
    theme: &Theme,
) {
    let dim = theme.dim();
    let is_open = |sub: &SubRowId| expanded_meta.contains(&(key.clone(), sub.clone()));
    let total_meta = meta_nodes.len();
    for (idx, id) in meta_nodes.into_iter().enumerate() {
        let is_last = idx + 1 == total_meta;
        match id {
            SubRowId::Stats => {
                let open = is_open(&id);
                let stats_val = detail.and_then(|d| d.stats.as_ref());
                let stats_tokens = collect_stats_tokens(stats_val, row);
                let (summary_text, is_dim) = if !stats_tokens.is_empty() {
                    (stats_tokens.join("  "), false)
                } else if detail.is_some_and(|d| d.loading) {
                    ("loading...".to_string(), true)
                } else {
                    ("no timings".to_string(), true)
                };
                let summary_style = if muted || is_dim {
                    dim
                } else {
                    Style::default()
                };
                writer.push_meta_header(
                    &id,
                    lead_prefix,
                    is_last,
                    open,
                    ":stats",
                    dim,
                    &[(summary_text, summary_style)],
                );
                if open {
                    let child_lead = format!("{lead_prefix}{}", writer.glyphs.cont(is_last));
                    let metric_rows = collect_stats_metric_rows(stats_val, row);
                    let val_style = if muted { dim } else { Style::default() };
                    let entries: Vec<(Option<String>, String, Style)> = if !metric_rows.is_empty() {
                        metric_rows
                            .into_iter()
                            .map(|(name, val)| (Some(name), val, val_style))
                            .collect()
                    } else if detail.is_some_and(|d| d.loading) {
                        vec![(None, "loading...".into(), dim)]
                    } else {
                        vec![(None, "no timings".into(), dim)]
                    };
                    writer.push_aligned_entries(&id, &child_lead, false, entries);
                }
            }
            SubRowId::History => {
                if let Some(detail) = detail
                    && !detail.history.is_empty()
                {
                    let open = is_open(&id);
                    let n = detail.history.len();
                    let count_str = if n == 1 {
                        "1 sample".to_string()
                    } else {
                        format!("{n} samples")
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
                    let spark_opt = (!nums.is_empty()).then(|| render_sparkline(&nums, ascii));
                    let mut summary: Vec<(String, Style)> = Vec::new();
                    if let Some(ref spark) = spark_opt {
                        summary.push((spark.clone(), if muted { dim } else { theme.accent() }));
                        summary.push((format!("  ({count_str})"), dim));
                    } else {
                        let latest_val =
                            sanitize_plain(&render::csv_cell(Some(&detail.history[0].value)));
                        summary.push((latest_val, if muted { dim } else { Style::default() }));
                        summary.push((format!("  ({count_str})"), dim));
                    }
                    writer.push_meta_header(
                        &id,
                        lead_prefix,
                        is_last,
                        open,
                        ":history",
                        dim,
                        &summary,
                    );
                    if open {
                        let child_lead = format!("{lead_prefix}{}", writer.glyphs.cont(is_last));
                        let count = detail.history.len();
                        let val_style = if muted { dim } else { Style::default() };
                        for (ci, entry) in detail.history.iter().enumerate() {
                            let ts = format_unix_ms_utc(entry.at);
                            let age = if now_unix_ms >= entry.at {
                                format_age((now_unix_ms - entry.at) as u128, time_mode)
                            } else {
                                "0s".to_string()
                            };
                            let val = sanitize_plain(&render::csv_cell(Some(&entry.value)));
                            let key_segs = vec![
                                (
                                    format!("{child_lead}{}", writer.glyphs.conn(ci + 1 == count)),
                                    dim,
                                ),
                                (ts, dim),
                            ];
                            let value_segs =
                                vec![(val, val_style), (format!("  ({age} ago)"), dim)];
                            writer.push_aligned_segments(
                                id.clone(),
                                true,
                                key_segs,
                                "",
                                dim,
                                "",
                                dim,
                                &value_segs,
                            );
                        }
                    }
                }
            }
            SubRowId::Cache => {
                let open = is_open(&id);
                let cache_val = cache_override.or_else(|| detail.and_then(|d| d.cache.as_ref()));
                let (summary_text, is_dim) =
                    summarize_cache(cache_val, detail.is_some_and(|d| d.loading), ascii);
                let summary_style = if muted || is_dim {
                    dim
                } else {
                    Style::default()
                };
                writer.push_meta_header(
                    &id,
                    lead_prefix,
                    is_last,
                    open,
                    ":cache",
                    dim,
                    &[(summary_text, summary_style)],
                );
                if open {
                    let child_lead = format!("{lead_prefix}{}", writer.glyphs.cont(is_last));
                    let val_style = if muted { dim } else { Style::default() };
                    let mut entries: Vec<(Option<String>, String, Style)> = Vec::new();
                    match cache_val {
                        Some(serde_json::Value::Object(map)) if !map.is_empty() => {
                            for (k, v) in map {
                                entries.push((Some(k.clone()), format_json_leaf(v), val_style));
                            }
                        }
                        Some(val) => {
                            let pretty = serde_json::to_string_pretty(val)
                                .unwrap_or_else(|_| val.to_string());
                            for raw_line in pretty.lines() {
                                entries.push((None, raw_line.to_string(), val_style));
                            }
                        }
                        None if detail.is_some_and(|d| d.loading) => {
                            entries.push((None, "loading...".into(), dim));
                        }
                        None => {
                            entries.push((None, "none".into(), dim));
                        }
                    }
                    writer.push_aligned_entries(&id, &child_lead, false, entries);
                }
            }
            SubRowId::Warn => {
                let style = if muted { dim } else { theme.warn() };
                let mut msg_parts = Vec::new();
                if let Some(warn) = row.warn.as_deref() {
                    msg_parts.push(warn.to_string());
                }
                if let Some(err) = detail.and_then(|d| d.error.as_deref()) {
                    msg_parts.push(format!("detail: {err}"));
                }
                let combined = msg_parts.join("\n");
                let first_key = vec![
                    (
                        format!("{lead_prefix}{}  ", writer.glyphs.conn(is_last)),
                        dim,
                    ),
                    ("warn".into(), style),
                ];
                let cont_key = vec![(format!("{lead_prefix}{}", writer.glyphs.cont(is_last)), dim)];
                writer.push_aligned_wrapped_entry(
                    &id, false, first_key, cont_key, "", dim, &combined, style,
                );
            }
            SubRowId::Error => {
                if let Some(f) = row.failure.as_ref() {
                    let style = if muted { dim } else { theme.error() };
                    let badge = if f.stopped {
                        "stopped".to_string()
                    } else {
                        format!("#{} backoff", f.consecutive_failures)
                    };
                    let err = f.last_error.as_deref().unwrap_or("unknown error");
                    let has_source_col = cols.contains(&TableCol::Optional(OptionalCol::Source));
                    let (src, msg) = if has_source_col {
                        (badge.as_str(), err.to_string())
                    } else {
                        ("", format!("{badge}: {err}"))
                    };
                    let first_key = vec![
                        (
                            format!("{lead_prefix}{}  ", writer.glyphs.conn(is_last)),
                            dim,
                        ),
                        ("error".into(), style),
                    ];
                    let cont_key =
                        vec![(format!("{lead_prefix}{}", writer.glyphs.cont(is_last)), dim)];
                    writer.push_aligned_wrapped_entry(
                        &id, false, first_key, cont_key, src, style, &msg, style,
                    );
                }
            }
            SubRowId::Value | SubRowId::Facet(_) | SubRowId::TrustDetail => {}
        }
    }
}

fn capability_badge_style(badge: &str, muted: bool, theme: &Theme) -> Style {
    if muted {
        return theme.dim();
    }
    if !theme.has_color() {
        return theme.bold();
    }
    match badge {
        "EXEC" => theme.warn().add_modifier(Modifier::BOLD),
        "HTTP" | "NET" => theme.accent().add_modifier(Modifier::BOLD),
        "SECRET" => theme.facet("template").add_modifier(Modifier::BOLD),
        "SQL" => theme.facet("config").add_modifier(Modifier::BOLD),
        "PLUGIN" | "BIN" => theme.error().add_modifier(Modifier::BOLD),
        "PERSIST" => theme.active().add_modifier(Modifier::BOLD),
        _ => theme.bold(),
    }
}

fn untrusted_value_preview_segments(
    review: &ReviewItem,
    value_w: usize,
    muted: bool,
    ascii: bool,
    theme: &Theme,
) -> Vec<(String, Style)> {
    let dim = theme.dim();
    let payloads = review.payloads();
    let mut segs: Vec<(String, Style)> = Vec::new();
    let mut used = 0usize;

    for (idx, (badge, payload)) in payloads.iter().enumerate() {
        if idx > 0 {
            let sep = "  ";
            segs.push((sep.to_string(), dim));
            used += sep.len();
        }
        let b_str = format!("[{badge}]");
        used += UnicodeWidthStr::width(b_str.as_str());
        segs.push((b_str, capability_badge_style(badge, muted, theme)));
        segs.push((" ".to_string(), dim));
        used += 1;
        let clean = sanitize_plain(payload);
        used += UnicodeWidthStr::width(clean.as_str());
        segs.push((clean, if muted { dim } else { Style::default() }));
    }

    let hint = if ascii { " | press T" } else { " · press T" };
    let hint_w = UnicodeWidthStr::width(hint);
    if used + hint_w <= value_w {
        segs.push((hint.to_string(), dim));
    }
    segs
}

#[allow(clippy::too_many_arguments)]
fn build_untrusted_subrows(
    item: &PendingTrustItem,
    review: &ReviewItem,
    lead_prefix: &str,
    cols: &[TableCol],
    widths: &[usize],
    full_w: usize,
    muted: bool,
    ascii: bool,
    theme: &Theme,
) -> Vec<(Vec<Span<'static>>, SubRowId, bool)> {
    let mut writer = SubRowWriter {
        out: Vec::new(),
        cols,
        widths,
        full_w,
        glyphs: TreeGlyphs::new(ascii),
        muted,
        ascii,
        theme,
    };
    let dim = theme.dim();
    let val_style = if muted { dim } else { Style::default() };
    let warn_style = if muted { dim } else { theme.warn() };
    let id = SubRowId::TrustDetail;

    enum TrustSubRow {
        Segments(&'static str, Vec<(String, Style)>),
        Wrapped(&'static str, String),
    }

    let mut rows_spec: Vec<TrustSubRow> = Vec::new();
    rows_spec.push(TrustSubRow::Segments(
        "source",
        vec![(sanitize_plain(&review.source_label()), val_style)],
    ));
    rows_spec.push(TrustSubRow::Segments(
        "kind",
        vec![(sanitize_plain(&item.kind), val_style)],
    ));
    rows_spec.push(TrustSubRow::Wrapped("scope", item.scope.clone()));

    if !item.calls.is_empty() {
        let mut badge_segs = Vec::new();
        for (i, c) in item.calls.iter().enumerate() {
            if i > 0 {
                badge_segs.push((" ".to_string(), dim));
            }
            let badge = badge_for_call(c);
            badge_segs.push((
                format!("[{badge}]"),
                capability_badge_style(badge, muted, theme),
            ));
        }
        rows_spec.push(TrustSubRow::Segments("calls", badge_segs));
    }

    rows_spec.push(TrustSubRow::Segments(
        "sha256",
        vec![(sanitize_plain(&item.sha256), dim)],
    ));

    for (badge, payload) in review.payloads() {
        rows_spec.push(TrustSubRow::Segments(
            "payload",
            vec![
                (
                    format!("[{badge}] "),
                    capability_badge_style(badge, muted, theme),
                ),
                (sanitize_plain(&payload), val_style),
            ],
        ));
    }

    rows_spec.push(TrustSubRow::Wrapped("text", item.text.clone()));
    if let Some(was) = &item.was {
        rows_spec.push(TrustSubRow::Wrapped("was", was.clone()));
    }
    rows_spec.push(TrustSubRow::Segments(
        "action",
        vec![("press T to review".to_string(), warn_style)],
    ));

    let total = rows_spec.len();
    for (idx, spec) in rows_spec.into_iter().enumerate() {
        let is_last = idx + 1 == total;
        let cont_key = vec![(format!("{lead_prefix}{}", writer.glyphs.cont(is_last)), dim)];
        match spec {
            TrustSubRow::Wrapped(label, text) => {
                let first_key = vec![
                    (format!("{lead_prefix}{}", writer.glyphs.conn(is_last)), dim),
                    (label.to_string(), dim),
                ];
                writer.push_aligned_wrapped_entry(
                    &id, true, first_key, cont_key, "", dim, &text, val_style,
                );
            }
            TrustSubRow::Segments(label, segs) => {
                let first_key = vec![
                    (format!("{lead_prefix}{}", writer.glyphs.conn(is_last)), dim),
                    (label.to_string(), dim),
                ];
                writer.push_aligned_segments(id.clone(), true, first_key, "", dim, "", dim, &segs);
            }
        }
    }

    writer.out
}

fn facet_node_has_cache(node: &FacetNode<'_>) -> bool {
    node.cache_meta.is_some() || node.children.iter().any(facet_node_has_cache)
}

fn format_expanded_value_entries(
    value: &serde_json::Value,
    val_raw: &str,
) -> Vec<(Option<String>, String)> {
    let mut entries = Vec::new();
    match value {
        serde_json::Value::Null => {
            entries.push((None, "(null)".to_string()));
        }
        serde_json::Value::Object(map) if !map.is_empty() => {
            push_inline_json_entries(value, 0, &mut entries);
        }
        serde_json::Value::Array(items) if !items.is_empty() => {
            push_inline_json_entries(value, 0, &mut entries);
        }
        _ => {
            let src = value.as_str().unwrap_or(val_raw);
            for seg in src.split('\n') {
                entries.push((None, seg.to_string()));
            }
        }
    }
    entries
}

fn summarize_cache(
    cache: Option<&serde_json::Value>,
    loading: bool,
    ascii: bool,
) -> (String, bool) {
    match cache {
        None if loading => ("loading...".to_string(), true),
        None => ("none".to_string(), true),
        Some(serde_json::Value::Object(map)) => {
            let mut parts = Vec::new();
            for key in [
                "source",
                "ttl",
                "decay",
                "executing",
                "hash",
                "persist",
                "watch",
            ] {
                if let Some(val) = map.get(key) {
                    let rendered = if key == "hash" {
                        let s = render::csv_cell(Some(val));
                        if s.chars().count() > 8 {
                            let ell = if ascii { "..." } else { "…" };
                            format!("{}{ell}", s.chars().take(8).collect::<String>())
                        } else {
                            s
                        }
                    } else {
                        render::csv_cell(Some(val))
                    };
                    parts.push(format!("{key}={rendered}"));
                }
            }
            if parts.is_empty() {
                (render::csv_cell(Some(cache.unwrap())), false)
            } else {
                (parts.join(" "), false)
            }
        }
        Some(val) => (render::csv_cell(Some(val)), false),
    }
}

fn push_inline_json_entries(
    value: &serde_json::Value,
    indent: usize,
    out: &mut Vec<(Option<String>, String)>,
) {
    let pad = "  ".repeat(indent);
    match value {
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                match v {
                    serde_json::Value::Object(inner) if !inner.is_empty() => {
                        out.push((Some(format!("{pad}{k}")), String::new()));
                        push_inline_json_entries(v, indent + 1, out);
                    }
                    serde_json::Value::Array(items) if !items.is_empty() => {
                        out.push((Some(format!("{pad}{k}")), String::new()));
                        push_inline_json_entries(v, indent + 1, out);
                    }
                    _ => {
                        out.push((Some(format!("{pad}{k}")), format_json_leaf(v)));
                    }
                }
            }
        }
        serde_json::Value::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                match item {
                    serde_json::Value::Object(inner) if !inner.is_empty() => {
                        out.push((Some(format!("{pad}[{idx}]")), String::new()));
                        push_inline_json_entries(item, indent + 1, out);
                    }
                    serde_json::Value::Array(inner) if !inner.is_empty() => {
                        out.push((Some(format!("{pad}[{idx}]")), String::new()));
                        push_inline_json_entries(item, indent + 1, out);
                    }
                    _ => {
                        out.push((Some(format!("{pad}[{idx}]")), format_json_leaf(item)));
                    }
                }
            }
        }
        _ => out.push((None, format!("{pad}{}", format_json_leaf(value)))),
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

fn collect_stats_metric_rows(
    stats: Option<&serde_json::Value>,
    row: &CacheRow,
) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    if let Some(obj) = stats.and_then(|v| v.as_object()) {
        for (field, label, suffix) in [
            ("run_ms", "last", "ms"),
            ("p50_ms", "p50", "ms"),
            ("p95_ms", "p95", "ms"),
            ("max_ms", "max", "ms"),
            ("runs", "runs", ""),
            ("slow", "slow", ""),
            ("failed", "failed", ""),
            ("slow_ms", "slow_ms", "ms"),
        ] {
            if let Some(v) = obj.get(field).and_then(|v| v.as_u64()) {
                rows.push((label.to_string(), format!("{v}{suffix}")));
            }
        }
    }
    if rows.is_empty() {
        if let Some(ms) = row.run_ms {
            rows.push(("last".to_string(), format!("{ms}ms")));
        }
        if let Some(p95) = row.p95_ms {
            rows.push(("p95".to_string(), format!("{p95}ms")));
        }
    }
    rows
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
    let trust_hint = if !app.pending_trust.is_empty() {
        "  [T] trust  [U] untrusted"
    } else {
        ""
    };
    let text = if let Some(notice) = app.notice.as_deref() {
        format!(" {notice}  |  [?] help  [q] quit")
    } else if app.ascii {
        format!(
            " [j/k] nav  [Enter/l/h] expand  [Esc] collapse  [/] filter  [p/P] prov  [d/D] path  [c] clear  [C] cols  [v] view  [t] time  [s/S] sort  [a] all  [i] cwd  [r/R] refresh{trust_hint}  [?] help  [q] quit"
        )
    } else {
        format!(
            " [↑↓] nav  [Enter/→/←] expand  [Esc] collapse  [/] filter  [p/P] prov  [d/D] path  [c] clear  [C] cols  [v] view  [t] time  [s/S] sort  [a] all  [i] cwd  [r/R] refresh{trust_hint}  [?] help  [q] quit"
        )
    };
    let footer =
        Paragraph::new(sanitize_cell(&text, area.width as usize, app.ascii)).style(theme.dim());
    frame.render_widget(footer, area);
}

fn render_trust_modal(
    frame: &mut Frame,
    area: Rect,
    app: &AppState,
    theme: &Theme,
    home: &Home,
) -> Rect {
    let width = area.width.saturating_sub(6).clamp(36, 96).min(area.width);
    let height = area.height.saturating_sub(4).clamp(14, 34).min(area.height);
    let x = area.x + (area.width.saturating_sub(width)) / 2;
    let y = area.y + (area.height.saturating_sub(height)) / 2;
    let modal_area = Rect {
        x,
        y,
        width,
        height,
    };

    let Some(modal) = app.trust_modal.as_ref() else {
        return modal_area;
    };
    let Some(item) = modal.current() else {
        return modal_area;
    };

    let glyph = item.staged.glyph(app.ascii);
    let title = format!(
        " Trust Review ({}/{}) [{}] — {} [{}] ",
        modal.cursor + 1,
        modal.items.len(),
        glyph,
        sanitize_plain(&item.display_key()),
        item.expand.label(),
    );

    frame.render_widget(Clear, modal_area);
    let block = bordered_block(app.ascii)
        .title(sanitize_cell(
            &title,
            width.saturating_sub(2) as usize,
            app.ascii,
        ))
        .border_style(theme.warn());
    let inner = block.inner(modal_area);
    frame.render_widget(block, modal_area);

    if inner.height < 3 || inner.width < 4 {
        return modal_area;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(5), // Metadata header
            Constraint::Min(1),    // Scrollable body
            Constraint::Length(1), // Footer controls
        ])
        .split(inner);

    let dim = theme.dim();
    let (approved, denied, undecided) = modal.counts();
    let stage_style = match item.staged {
        Staged::Approve => theme.active().add_modifier(Modifier::BOLD),
        Staged::Deny => theme.error().add_modifier(Modifier::BOLD),
        Staged::Undecided => dim,
    };

    let mut calls_spans = vec![Span::styled("  calls:  ", dim)];
    for (idx, badge) in item.badges().into_iter().enumerate() {
        if idx > 0 {
            calls_spans.push(Span::raw(" "));
        }
        calls_spans.push(Span::styled(
            format!("[{badge}]"),
            capability_badge_style(badge, false, theme),
        ));
    }

    let meta_lines = vec![
        Line::from(vec![
            Span::styled("  source: ", dim),
            Span::styled(sanitize_plain(&item.source_label()), Style::default()),
            Span::styled("   path: ", dim),
            Span::styled(shown_path(item.path.as_deref(), home), Style::default()),
            Span::styled("   status: ", dim),
            Span::styled(format!("[{glyph}]"), stage_style),
        ]),
        Line::from(vec![
            Span::styled("  scope:  ", dim),
            Span::styled(sanitize_plain(&item.scope), Style::default()),
        ]),
        Line::from(calls_spans),
        Line::from(vec![
            Span::styled("  sha256: ", dim),
            Span::styled(sanitize_plain(&item.sha256), dim),
        ]),
        Line::from(vec![
            Span::styled("  staged: ", dim),
            Span::styled(
                format!(
                    "{approved}{} {denied}{} {undecided}{}",
                    Staged::Approve.glyph(app.ascii),
                    Staged::Deny.glyph(app.ascii),
                    Staged::Undecided.glyph(app.ascii),
                ),
                theme.bold(),
            ),
            Span::styled(format!("   view: {}", item.expand.label()), dim),
        ]),
    ];
    frame.render_widget(Paragraph::new(meta_lines), chunks[0]);

    let mut body_lines: Vec<Line<'static>> = Vec::new();
    body_lines.push(Line::from(Span::styled(
        "─".repeat(chunks[1].width as usize),
        dim,
    )));
    match item.expand {
        ExpandLevel::Compact => {
            for (badge, payload) in item.payloads() {
                body_lines.push(Line::from(vec![
                    Span::raw("  "),
                    Span::styled(
                        format!("{badge:<7} "),
                        capability_badge_style(badge, false, theme),
                    ),
                    Span::styled(sanitize_plain(&payload), Style::default()),
                ]));
            }
            if let Some(was) = &item.was {
                body_lines.push(Line::from(""));
                body_lines.push(Line::from(vec![
                    Span::styled("  was: ", dim),
                    Span::styled(sanitize_plain(was), dim),
                ]));
            }
        }
        ExpandLevel::Full => {
            if let Some(was) = &item.was {
                body_lines.push(Line::from(Span::styled("  --- previous (trusted)", dim)));
                for line in was.lines() {
                    body_lines.push(Line::from(Span::styled(
                        format!("  - {}", sanitize_plain(line)),
                        theme.error(),
                    )));
                }
                body_lines.push(Line::from(Span::styled("  +++ current", dim)));
                for line in item.text.lines() {
                    body_lines.push(Line::from(Span::styled(
                        format!("  + {}", sanitize_plain(line)),
                        theme.active(),
                    )));
                }
            } else {
                for line in item.text.lines() {
                    body_lines.push(Line::from(vec![
                        Span::styled("  | ", dim),
                        Span::styled(sanitize_plain(line), Style::default()),
                    ]));
                }
            }
        }
        ExpandLevel::Cascade => {
            if let Some(cascade) = &item.cascade {
                for line in cascade.lines() {
                    body_lines.push(Line::from(Span::styled(
                        format!("  {}", sanitize_plain(line)),
                        Style::default(),
                    )));
                }
            } else {
                body_lines.push(Line::from(Span::styled(
                    format!("  (cascade unavailable for {} item)", item.kind.label()),
                    dim,
                )));
            }
        }
    }

    let body = Paragraph::new(body_lines)
        .scroll((modal.scroll, 0))
        .wrap(Wrap { trim: false });
    frame.render_widget(body, chunks[1]);

    let footer_text = " [a] approve  [d] deny  [u] clear  [A/D] all  [e] expand  [Tab] next  [Enter] apply  [Esc] cancel";
    let footer = Paragraph::new(sanitize_cell(
        footer_text,
        chunks[2].width as usize,
        app.ascii,
    ))
    .style(dim);
    frame.render_widget(footer, chunks[2]);

    modal_area
}

fn render_columns_modal(frame: &mut Frame, area: Rect, app: &AppState, theme: &Theme) -> Rect {
    let width = area.width.saturating_sub(4).clamp(24, 48).min(area.width);
    let height = (OptionalCol::ALL.len() as u16 + 4).min(area.height);
    let x = area.x + (area.width.saturating_sub(width)) / 2;
    let y = area.y + (area.height.saturating_sub(height)) / 2;
    let modal_area = Rect {
        x,
        y,
        width,
        height,
    };

    let marker = if app.ascii { "> " } else { "▶ " };
    let inner_w = width.saturating_sub(2) as usize;
    let mut lines = Vec::with_capacity(OptionalCol::ALL.len() + 2);
    for (idx, col) in OptionalCol::ALL.iter().enumerate() {
        let selected = idx == app.columns_cursor;
        let visible = app.is_col_visible(*col, app.last_table_wide);
        let check = if visible { "[x]" } else { "[ ]" };
        let prefix = if selected { marker } else { "  " };
        let text = format!("{prefix}{} {check} {}", idx + 1, col.label());
        let clipped = sanitize_cell(&text, inner_w, app.ascii);
        let used = UnicodeWidthStr::width(clipped.as_str());
        let padded = if used < inner_w {
            format!("{clipped}{}", " ".repeat(inner_w - used))
        } else {
            clipped
        };
        let style = if selected {
            theme.selected()
        } else if visible {
            Style::default()
        } else {
            theme.dim()
        };
        lines.push(Line::from(Span::styled(padded, style)));
    }

    lines.push(Line::from(""));
    let hint = if app.ascii {
        " Space/1-7 toggle | r reset | Esc close"
    } else {
        " Space/1-7 toggle · r reset · Esc close"
    };
    lines.push(Line::from(Span::styled(
        sanitize_cell(hint, inner_w, app.ascii),
        theme.dim(),
    )));

    frame.render_widget(Clear, modal_area);
    let title = if width >= 36 {
        " Columns (KEY & VALUE pinned) "
    } else {
        " Columns "
    };
    let block = bordered_block(app.ascii)
        .title(title)
        .border_style(theme.title());
    let body = Paragraph::new(lines).block(block);
    frame.render_widget(body, modal_area);
    modal_area
}

fn render_help_modal(frame: &mut Frame, area: Rect, app: &AppState, theme: &Theme) -> Rect {
    let width = area.width.saturating_sub(6).clamp(20, 78).min(area.width);
    let height = area.height.saturating_sub(4).clamp(10, 30).min(area.height);
    let x = area.x + (area.width.saturating_sub(width)) / 2;
    let y = area.y + (area.height.saturating_sub(height)) / 2;
    let modal_area = Rect {
        x,
        y,
        width,
        height,
    };

    let (star, warn, dot, ans, shad, sel, tree_mid, tree_end, chev, times) = if app.ascii {
        ("*", "!", "-", "*", "o", ">", "|-", "\\-", ">", "x")
    } else {
        ("★", "⚠", "∙", "●", "○", "▶", "├─", "└─", "▸", "×")
    };

    let lines = vec![
        Line::from(Span::styled("Keybindings & Mouse", theme.bold())),
        Line::from("  j/k, Up/Down, PgUp/PgDn, g/G   Navigate rows & Level-1 sub-rows"),
        Line::from("  Enter                          Toggle inline row / Level-2 meta node"),
        Line::from("  l / Right, h / Left            Expand inline / collapse meta or parent"),
        Line::from("  Esc                            Collapse all expanded rows or clear filter"),
        Line::from("  /                              Filter (text, key=val, key!=val; * globs)"),
        Line::from("  p / P, d / D, c                Quick filter provider / path / clear"),
        Line::from("  C                              Toggle column picker (show/hide columns)"),
        Line::from("  v                              Cycle view mode (tree / sourced / flat)"),
        Line::from("  t                              Toggle time format (smart <600s / seconds)"),
        Line::from("  s / S                          Cycle sort column / reverse direction"),
        Line::from("  a / i / Space                  Toggle --all / cwd scope / pause"),
        Line::from("  r / R                          Force-refresh row / render templates"),
        Line::from("  T / U                          Open trust review modal / filter untrusted"),
        Line::from("  Mouse                          Wheel scrolls viewport; click sorts/expands"),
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
            "  {sel}   Selected row   {tree_mid}/{tree_end} Inline tree   {chev} Expandable meta"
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
    modal_area
}

fn format_unix_ms_utc(ms: u64) -> String {
    let secs = ms / 1000;
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    // Howard Hinnant's civil_from_days (UTC)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02} {hour:02}:{min:02}:{sec:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{ConnectionMode, DetailData, Snapshot, ViewMode, row_key};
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
        app.set_view_mode(ViewMode::Sourced);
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
        let header_line = wide.lines().nth(2).expect("table header line");
        let positions: Vec<usize> = ["KEY", "PATH", "SOURCE", "VALUE", "CYCLE"]
            .into_iter()
            .map(|h| {
                header_line
                    .find(h)
                    .unwrap_or_else(|| panic!("missing {h} in {header_line}"))
            })
            .collect();
        assert!(
            positions.windows(2).all(|w| w[0] < w[1]),
            "unexpected wide column order in header: {header_line}"
        );
        assert!(
            !header_line.contains("RUN"),
            "RUN should be hidden by default on wide:\n{header_line}"
        );
        assert!(
            wide.contains("git.status"),
            "missing git.status row on wide:\n{wide}"
        );
        assert!(
            wide.contains("battery.percent"),
            "missing battery.percent row on wide:\n{wide}"
        );
        assert!(
            !wide.contains('\x1b'),
            "ANSI escape leaked into wide buffer:\n{wide}"
        );

        let narrow = render_to_string(&mut app, 70, 20);
        let nheader = narrow.lines().nth(2).expect("narrow table header line");
        let npositions: Vec<usize> = ["KEY", "VALUE", "CYCLE"]
            .into_iter()
            .map(|h| {
                nheader
                    .find(h)
                    .unwrap_or_else(|| panic!("missing {h} in {nheader}"))
            })
            .collect();
        assert!(
            npositions.windows(2).all(|w| w[0] < w[1]),
            "unexpected narrow column order in header: {nheader}"
        );
        assert!(
            narrow.contains("git.status"),
            "missing git.status row on narrow:\n{narrow}"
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
        app.set_view_mode(ViewMode::Sourced);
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
                        tier: None,
                        cache: None,
                    },
                    LayerRecord {
                        label: "config(~/c.toml)".into(),
                        facet: None,
                        path: None,
                        value: json!("fallback"),
                        age_ms: 60_000,
                        answered: false,
                        tier: Some("user".into()),
                        cache: None,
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
                cache: Some(json!({
                    "decay": 0,
                    "executing": false,
                    "hash": "9c6001d328a94690"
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

        let screen = render_to_string(&mut app, 130, 40);
        // No old split-pane tabs
        assert!(!screen.contains("[1] Value"), "{screen}");
        // Tree connectors present
        assert!(screen.contains("├─"), "missing tree branch:\n{screen}");
        assert!(screen.contains("└─"), "missing tree end:\n{screen}");
        // Layers aligned under KEY (with real facet names) / PATH / SOURCE / VALUE
        let header_line = screen.lines().nth(2).expect("header line");
        let path_col = header_line.find("PATH").expect("PATH header");
        let source_col = header_line.find("SOURCE").expect("SOURCE header");
        let value_col = header_line.find("VALUE").expect("VALUE header");
        let layer0_line = screen
            .lines()
            .find(|l| l.contains("● :source"))
            .expect("answered :source layer line");
        let layer1_line = screen
            .lines()
            .find(|l| l.contains("○ :config"))
            .expect("shadowed :config layer line");
        let stats_line = screen
            .lines()
            .find(|l| l.contains(":stats"))
            .expect(":stats line");
        let char_col = |line: &str, needle: &str| -> usize {
            let byte_idx = line
                .find(needle)
                .unwrap_or_else(|| panic!("missing {needle:?} in {line:?}"));
            UnicodeWidthStr::width(&line[..byte_idx])
        };
        // Every facet and metadata label aligns vertically on the exact same column!
        assert_eq!(
            char_col(layer0_line, ":source"),
            char_col(layer1_line, ":config"),
            "facet labels must align:\n{layer0_line}\n{layer1_line}"
        );
        assert_eq!(
            char_col(layer0_line, ":source"),
            char_col(stats_line, ":stats"),
            "meta labels must align with facet labels:\n{layer0_line}\n{stats_line}"
        );
        assert_eq!(char_col(layer0_line, "/ws/beachcomber"), path_col);
        assert_eq!(char_col(layer0_line, "source(head)"), source_col);
        assert_eq!(char_col(layer0_line, "main"), value_col);
        assert_eq!(char_col(layer1_line, "~"), path_col);
        assert_eq!(char_col(layer1_line, "config(~/c.toml)"), source_col);
        assert_eq!(char_col(layer1_line, "fallback"), value_col);
        // Sub-rows must not include cycle data
        assert!(!layer0_line.contains("56s/60s"), "{layer0_line}");
        // Collapsed Level-1 meta nodes carry fixed-width `├▶   ` connector and align summaries at VALUE
        assert!(screen.contains("├▶   :stats"), "{screen}");
        assert!(screen.contains("├▶   :history"), "{screen}");
        assert!(screen.contains("├▶   :cache"), "{screen}");
        assert_eq!(
            char_col(stats_line, "last 12ms"),
            value_col,
            ":stats summary must align to VALUE column:\n{header_line}\n{stats_line}"
        );
        let history_line = screen
            .lines()
            .find(|l| l.contains("├▶   :history"))
            .expect(":history line");
        let cache_line = screen
            .lines()
            .find(|l| l.contains("├▶   :cache"))
            .expect(":cache line");
        assert_eq!(
            char_col(cache_line, "decay=0"),
            value_col,
            ":cache summary must align to VALUE column:\n{header_line}\n{cache_line}"
        );
        let spark_char = history_line
            .chars()
            .find(|&c| c == '▁' || c == '█')
            .expect("sparkline char in :history");
        assert_eq!(
            char_col(history_line, &spark_char.to_string()),
            value_col,
            ":history sparkline must align to VALUE column:\n{header_line}\n{history_line}"
        );
        // No redundant `value` sub-row when data layers already exist for a non-rendered key
        assert!(!screen.contains("├▶   value"), "{screen}");
        // Stats summary tokens (spanning from VALUE into trailing columns, gracefully truncated)
        assert!(screen.contains("last 12ms"), "{screen}");
        assert!(screen.contains("p50 9ms"), "{screen}");
        assert!(screen.contains("p95 18ms"), "{screen}");
        assert!(screen.contains("max 25ms"), "{screen}");
        assert!(screen.contains("runs 142"), "{screen}");
        // Warnings & failures obey the column grid
        let warn_line = screen
            .lines()
            .find(|l| l.contains("├─   warn"))
            .expect("warn line");
        assert_eq!(
            char_col(warn_line, "slow git status"),
            value_col,
            "warn message must align to VALUE column:\n{header_line}\n{warn_line}"
        );
        let error_line = screen
            .lines()
            .find(|l| l.contains("└─   error"))
            .expect("error line");
        assert_eq!(
            char_col(error_line, "#1 backoff"),
            source_col,
            "error backoff badge must align to SOURCE column:\n{header_line}\n{error_line}"
        );
        assert_eq!(
            char_col(error_line, "transient error"),
            value_col,
            "error message must align to VALUE column:\n{header_line}\n{error_line}"
        );
        // History sparkline + sample count
        assert!(screen.contains("3 samples"), "{screen}");

        // Expand Level-2 inline details for :stats, :history, and :cache
        let key = row_key(&app.rows[0]);
        app.expanded_meta.insert((key.clone(), SubRowId::Stats));
        app.expanded_meta.insert((key.clone(), SubRowId::History));
        app.expanded_meta.insert((key.clone(), SubRowId::Cache));
        let expanded_l2 = render_to_string(&mut app, 130, 50);
        let l2_header = expanded_l2.lines().nth(2).expect("l2 header");
        let l2_value_col = l2_header.find("VALUE").expect("l2 VALUE header");
        assert!(expanded_l2.contains("├▼   :stats"), "{expanded_l2}");
        let last_line = expanded_l2
            .lines()
            .find(|l| l.contains("│  ├─ last"))
            .expect("expanded :stats last child");
        assert_eq!(
            char_col(last_line, "12ms"),
            l2_value_col,
            ":stats child value must align to VALUE:\n{l2_header}\n{last_line}"
        );
        let slow_ms_line = expanded_l2
            .lines()
            .find(|l| l.contains("│  └─ slow_ms"))
            .expect("expanded :stats slow_ms child");
        assert_eq!(
            char_col(slow_ms_line, "1000ms"),
            l2_value_col,
            ":stats slow_ms value must align to VALUE:\n{l2_header}\n{slow_ms_line}"
        );
        assert!(expanded_l2.contains("├▼   :history"), "{expanded_l2}");
        let hist_child = expanded_l2
            .lines()
            .find(|l| l.contains("2023-11-14") && l.contains("84"))
            .expect("expanded :history child");
        assert_eq!(
            char_col(hist_child, "84"),
            l2_value_col,
            ":history child value must align to VALUE:\n{l2_header}\n{hist_child}"
        );
        assert!(expanded_l2.contains("├▼   :cache"), "{expanded_l2}");
        let hash_line = expanded_l2
            .lines()
            .find(|l| l.contains("└─ hash"))
            .expect("expanded :cache hash child");
        assert_eq!(
            char_col(hash_line, "\"9c6001d328a94690\""),
            l2_value_col,
            ":cache child value must align to VALUE:\n{l2_header}\n{hash_line}"
        );

        // ASCII mode uses |- / \- / |> / |v connectors and * / o layer glyphs
        app.ascii = true;
        let ascii_screen = render_to_string(&mut app, 130, 50);
        assert!(ascii_screen.contains("|-"), "{ascii_screen}");
        assert!(ascii_screen.contains("\\-"), "{ascii_screen}");
        assert!(
            ascii_screen
                .lines()
                .any(|l| l.contains("|- * :source") && l.contains("source(head)")),
            "{ascii_screen}"
        );
        assert!(
            ascii_screen
                .lines()
                .any(|l| l.contains("|- o :config") && l.contains("config(~/c.toml)")),
            "{ascii_screen}"
        );
        assert!(ascii_screen.contains("|v   :stats"), "{ascii_screen}");
    }

    #[test]
    fn inline_expansion_wraps_truncated_strings_and_supports_multiple_expanded_rows() {
        let mut app = AppState::new();
        app.set_view_mode(ViewMode::Sourced);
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
            k2.clone(),
            DetailData {
                stats: Some(json!({ "run_ms": 11 })),
                ..DetailData::default()
            },
        );

        let screen = render_to_string(&mut app, 120, 30);
        let header = screen.lines().nth(2).expect("header line");
        let value_col = header.find("VALUE").expect("VALUE header");
        // Short scalar "prod" omits redundant `value` sub-row; long_str emits column-aligned `value`.
        assert!(screen.contains("last 5ms"), "{screen}");
        assert!(screen.contains("last 11ms"), "{screen}");
        assert!(!screen.contains("value      prod"), "{screen}");
        let val_line = screen
            .lines()
            .find(|l| l.contains("├▶   value"))
            .expect("truncated value sub-row");
        let val_pos =
            UnicodeWidthStr::width(&val_line[..val_line.find("this-is-a-very-long").unwrap()]);
        assert_eq!(
            val_pos, value_col,
            "value sub-row must align to VALUE column:\n{header}\n{val_line}"
        );
        // Level-2 expanded long value renders full wrapped text aligned at VALUE with no truncation.
        app.expanded_meta.insert((k2, SubRowId::Value));
        let l2 = render_to_string(&mut app, 120, 30);
        let l2_header = l2.lines().nth(2).expect("l2 header");
        let l2_val_col = l2_header.find("VALUE").expect("l2 VALUE header");
        let l2_lines: Vec<&str> = l2.lines().collect();
        let val_hdr_idx = l2_lines
            .iter()
            .position(|l| l.contains("├▼   value"))
            .expect("expanded value header");
        let wrapped_0 = l2_lines[val_hdr_idx + 1];
        let wrapped_1 = l2_lines[val_hdr_idx + 2];
        let joined_wrapped = format!(
            "{}{}",
            wrapped_0
                .chars()
                .skip(l2_val_col)
                .collect::<String>()
                .trim(),
            wrapped_1
                .chars()
                .skip(l2_val_col)
                .collect::<String>()
                .trim()
        );
        assert_eq!(
            joined_wrapped, long_str,
            "expanded long value must wrap cleanly at VALUE column:\n{l2}"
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
        app.set_view_mode(ViewMode::Sourced);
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

        // At 112 cols (wide breakpoint), CYCLE includes watch dot `∙`, RUN is hidden by default,
        // and toggling RUN on renders it cleanly without clipping.
        app.scope_to_cwd = false;
        app.rebuild_view();
        let wide_112 = render_to_string(&mut app, 112, 24);
        assert!(
            !wide_112.lines().nth(2).unwrap().contains("RUN"),
            "RUN should be hidden by default at 112 cols:\n{wide_112}"
        );
        assert!(
            wide_112.contains("56/60s  12/12/★ ∙"),
            "CYCLE watch dot truncated at 112 cols:\n{wide_112}"
        );

        app.toggle_col(OptionalCol::Run);
        let wide_112_run = render_to_string(&mut app, 112, 24);
        assert!(
            wide_112_run.lines().nth(2).unwrap().contains("RUN"),
            "RUN header clipped when toggled on at 112 cols:\n{wide_112_run}"
        );
        assert!(
            wide_112_run.contains("12ms"),
            "RUN value missing when toggled on at 112 cols:\n{wide_112_run}"
        );
    }

    #[test]
    fn columns_picker_overlay_renders_and_toggled_columns_update_table_headers() {
        let mut app = AppState::new();
        app.connection = ConnectionMode::Live;
        app.apply_snapshot(Snapshot {
            rows: vec![sample_row("git", "branch", json!("main"))],
            health: Some(sample_health()),
            now_unix_ms: 1_700_000_000_000,
            ..Snapshot::default()
        });

        // Open column picker and verify overlay checkboxes render in natural order.
        app.columns_open = true;
        let overlay = render_to_string(&mut app, 120, 24);
        assert!(overlay.contains("Columns"), "{overlay}");
        assert!(overlay.contains("1 [x] PATH"), "{overlay}");
        assert!(overlay.contains("2 [x] SOURCE"), "{overlay}");
        assert!(overlay.contains("3 [x] CYCLE"), "{overlay}");
        assert!(overlay.contains("4 [ ] AGE"), "{overlay}");
        assert!(overlay.contains("7 [ ] RUN"), "{overlay}");
        assert!(overlay.contains("[C] cols"), "{overlay}");
        assert!(overlay.contains("[v] view"), "{overlay}");
        assert!(overlay.contains("[v]iew:tree"), "{overlay}");
        assert!(overlay.contains("[t]ime:smart"), "{overlay}");

        // Toggle AGE on and SOURCE off, close overlay, and verify table header updates.
        app.toggle_col(OptionalCol::Age);
        app.toggle_col(OptionalCol::Source);
        app.columns_open = false;
        let updated = render_to_string(&mut app, 120, 24);
        let header = updated.lines().nth(2).expect("header line");
        assert!(header.contains("KEY"), "{header}");
        assert!(!header.contains("SOURCE"), "{header}");
        assert!(header.contains("AGE"), "{header}");
        assert!(header.contains("VALUE"), "{header}");

        // Reset restores defaults.
        app.reset_cols();
        let reset = render_to_string(&mut app, 120, 24);
        let reset_header = reset.lines().nth(2).expect("header line");
        assert!(reset_header.contains("SOURCE"), "{reset_header}");
        assert!(!reset_header.contains("AGE"), "{reset_header}");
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

    #[test]
    fn facet_key_styling_dim_modifier_template_expr_and_modals_render_cleanly() {
        let mut app = AppState::new();
        app.set_view_mode(ViewMode::Sourced);
        app.connection = ConnectionMode::Live;
        app.all = true;
        let tpl = CacheRow {
            provider: "showcase:template".into(),
            path: Some("/ws/app".into()),
            source: "config(~/c.toml)".into(),
            field: "badge".into(),
            value: json!("{{ comb.git.branch }}"),
            ..CacheRow::default()
        };
        let prod = CacheRow {
            provider: "showcase".into(),
            path: Some("/ws/app".into()),
            source: "product".into(),
            field: "badge".into(),
            value: json!("main"),
            kind: Some(RowKind::Rendered),
            ..CacheRow::default()
        };
        let prod_key = row_key(&prod);
        app.daemon_rows = vec![tpl];
        app.rendered_rows = vec![prod];
        app.rebuild_view();
        app.expanded.insert(prod_key.clone());
        app.details.insert(
            prod_key.clone(),
            DetailData {
                key: prod_key.clone(),
                layers: vec![LayerRecord {
                    label: "config(~/.config/beachcomber/conf.d/99-showcase.toml)".into(),
                    facet: Some("template".into()),
                    path: Some("/ws/app".into()),
                    value: json!("{{ comb.git.branch }}"),
                    age_ms: 4_000,
                    answered: true,
                    tier: Some("user".into()),
                    cache: None,
                }],
                cache: Some(json!({ "decay": 0, "executing": false, "hash": "1234567890abcdef" })),
                history: vec![
                    HistoryEntry {
                        at: 1_700_000_000_000,
                        value: json!(42),
                    },
                    HistoryEntry {
                        at: 1_699_999_940_000,
                        value: json!(12),
                    },
                ],
                loading: false,
                ..DetailData::default()
            },
        );
        app.now_unix_ms = 1_700_000_010_000;

        let backend = TestBackend::new(145, 30);
        let mut terminal = Terminal::new(backend).expect("create test terminal");
        terminal.draw(|f| render(f, &mut app)).expect("draw");
        let buf = terminal.backend().buffer();

        // Verify :template facet cell in KEY column is colored Magenta, not default or DarkGray.
        let mut saw_magenta_facet = false;
        let mut saw_dark_gray = false;
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                let cell = &buf[(x, y)];
                if cell.fg == Color::DarkGray {
                    saw_dark_gray = true;
                }
                if cell.fg == Color::Magenta && cell.symbol() == ":" {
                    saw_magenta_facet = true;
                }
            }
        }
        assert!(
            saw_magenta_facet,
            "expected magenta :template facet styling"
        );
        assert!(!saw_dark_gray, "Color::DarkGray must not appear anywhere");

        // Collapsed :template shows winning template's PATH, SOURCE, and actual template
        // string in the VALUE column — with no duplicate config(...) layer sibling underneath.
        let mut text = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                text.push_str(buf[(x, y)].symbol());
            }
            text.push('\n');
        }
        let header_line = text.lines().nth(2).expect("header line");
        let path_col = header_line.find("PATH").expect("PATH header");
        let source_col = header_line.find("SOURCE").expect("SOURCE header");
        let value_col = header_line.find("VALUE").expect("VALUE header");
        let tpl_line = text
            .lines()
            .find(|l| l.contains("├▶ ● :template"))
            .expect(":template sub-row line");
        let char_col = |line: &str, needle: &str| -> usize {
            let byte_idx = line
                .find(needle)
                .unwrap_or_else(|| panic!("missing {needle:?} in {line:?}"));
            UnicodeWidthStr::width(&line[..byte_idx])
        };
        assert_eq!(char_col(tpl_line, "/ws/app"), path_col, "{tpl_line}");
        assert_eq!(char_col(tpl_line, "config("), source_col, "{tpl_line}");
        assert_eq!(
            char_col(tpl_line, "{{ comb.git.branch }}"),
            value_col,
            "collapsed :template must show actual template in VALUE column:\n{tpl_line}"
        );
        // No redundant `product` sub-row for short non-truncated scalar `main`.
        assert!(!text.contains("├▶   product"), "{text}");

        // Expanding Level-2 :template, :history, and :cache renders all details inline,
        // including full untruncated `source` under :template aligned at VALUE and only ONE sparkline in :history.
        app.expanded_meta
            .insert((prod_key.clone(), SubRowId::Facet("template".into())));
        app.expanded_meta
            .insert((prod_key.clone(), SubRowId::History));
        app.expanded_meta.insert((prod_key, SubRowId::Cache));
        let inline_l2 = render_to_string(&mut app, 120, 34);
        let l2_header = inline_l2.lines().nth(2).expect("l2 header");
        let l2_val_col = l2_header.find("VALUE").expect("l2 VALUE header");
        let l2_lines: Vec<&str> = inline_l2.lines().collect();
        let src_idx = l2_lines
            .iter()
            .position(|l| l.contains("└─ source"))
            .expect("expanded :template source child");
        let src_full = format!(
            "{}{}",
            l2_lines[src_idx]
                .chars()
                .skip(l2_val_col)
                .collect::<String>()
                .trim(),
            l2_lines[src_idx + 1]
                .chars()
                .skip(l2_val_col)
                .collect::<String>()
                .trim()
        );
        assert_eq!(
            src_full, "config(~/.config/beachcomber/conf.d/99-showcase.toml)",
            "expanded :template should reveal full untruncated source path at VALUE:\n{inline_l2}"
        );
        assert!(
            inline_l2.contains("{{ comb.git.branch }}"),
            "expanded :template should render template body:\n{inline_l2}"
        );
        assert!(
            inline_l2.contains("2 sample(s)") || inline_l2.contains("2 samples"),
            "{inline_l2}"
        );
        assert!(inline_l2.contains("2023-11-14"), "{inline_l2}");
        assert!(inline_l2.contains("\"1234567890abcdef\""), "{inline_l2}");
        let spark_lines = inline_l2
            .lines()
            .filter(|l| l.contains('▁') || l.contains('█'))
            .count();
        assert_eq!(
            spark_lines, 1,
            "expanded :history must not duplicate the sparkline:\n{inline_l2}"
        );
    }

    #[test]
    fn bottom_of_viewport_expansion_auto_reveals_children_and_clamps_header() {
        let mut app = AppState::new();
        app.set_view_mode(ViewMode::Sourced);
        app.connection = ConnectionMode::Live;
        app.all = true;
        let mut rows: Vec<CacheRow> = (0..8)
            .map(|i| sample_row(&format!("p{i:02}"), "val", json!(format!("v{i}"))))
            .collect();
        // Make last row have a multiline value (6 lines) to test Level-2 clamping too.
        rows[7].value = json!("line1\nline2\nline3\nline4\nline5\nline6");
        app.apply_snapshot(Snapshot {
            rows,
            health: Some(sample_health()),
            now_unix_ms: 1_700_000_000_000,
            ..Snapshot::default()
        });

        // Terminal height 9 -> header(1) + filter(1) + table(6: 1 col header + 5 body rows) + footer(1).
        let _ = render_to_string(&mut app, 120, 9);
        assert_eq!(app.viewport_height, 5);

        // Jump to last row (p07 at index 7): scroll_offset = 3 (showing p03..=p07).
        app.select_last();
        let _ = render_to_string(&mut app, 120, 9);
        assert_eq!(app.scroll_offset, 3);

        // Expand p07 at the bottom of the viewport -> auto-reveals its 3 Level-1 children
        // (:stats, :cache, value) while keeping p07 visible in the viewport.
        let _ = app.expand_selected();
        let screen = render_to_string(&mut app, 120, 9);
        assert_eq!(app.scroll_offset, 6);
        assert!(
            screen.contains("p07.val"),
            "header stayed visible:\n{screen}"
        );
        assert!(
            screen.contains("├▶   value"),
            "expanded children revealed:\n{screen}"
        );

        // Navigate to `value` (first sub-row at visual idx 8) and expand its 6-line body.
        // Because 1 header + 6 children = 7 > viewport_height (5), scroll_offset clamps to
        // selected_visual_idx (8) so the `├▼   value` header stays at the top of the viewport.
        app.select_next();
        assert_eq!(app.selected_sub, Some(SubRowId::Value));
        assert!(app.expand_meta_selected());
        let l2_screen = render_to_string(&mut app, 120, 9);
        assert_eq!(app.scroll_offset, 8);
        assert!(l2_screen.contains("├▼   value"), "{l2_screen}");
        assert!(l2_screen.contains("line1"), "{l2_screen}");
        assert!(l2_screen.contains("line4"), "{l2_screen}");
    }

    #[test]
    fn template_override_shows_winning_put_on_header_and_nested_facet_layers_when_expanded() {
        let mut app = AppState::new();
        app.set_view_mode(ViewMode::Sourced);
        app.connection = ConnectionMode::Live;
        let prod = CacheRow {
            provider: "showcase".into(),
            path: Some("/ws/app".into()),
            source: "product".into(),
            field: "badge".into(),
            value: json!("override"),
            kind: Some(RowKind::Rendered),
            ..CacheRow::default()
        };
        let prod_key = row_key(&prod);
        app.rendered_rows = vec![prod];
        app.rebuild_view();
        app.expanded.insert(prod_key.clone());
        app.details.insert(
            prod_key.clone(),
            DetailData {
                key: prod_key.clone(),
                layers: vec![
                    LayerRecord {
                        label: "put".into(),
                        facet: Some("template".into()),
                        path: Some("/ws/app".into()),
                        value: json!("{{ override }}"),
                        age_ms: 1_000,
                        answered: true,
                        tier: None,
                        cache: None,
                    },
                    LayerRecord {
                        label: "config(~/.config/beachcomber/conf.d/99-showcase.toml)".into(),
                        facet: Some("template".into()),
                        path: None,
                        value: json!("{{ default_badge }}"),
                        age_ms: 60_000,
                        answered: false,
                        tier: Some("user".into()),
                        cache: None,
                    },
                ],
                loading: false,
                ..DetailData::default()
            },
        );

        let collapsed = render_to_string(&mut app, 130, 20);
        assert!(collapsed.contains("[v]iew:sourced"), "{collapsed}");
        let tpl_line = collapsed
            .lines()
            .find(|l| l.contains("├▶ ● :template"))
            .expect(":template header");
        // Winning layer is :put -> :template header MUST reflect :put's path, source, and value.
        assert!(tpl_line.contains("/ws/app"), "{tpl_line}");
        assert!(tpl_line.contains("put"), "{tpl_line}");
        assert!(tpl_line.contains("{{ override }}"), "{tpl_line}");
        assert!(!tpl_line.contains("config("), "{tpl_line}");

        // Expanding :template reveals nested ● :put and ○ :config layers.
        app.expanded_meta
            .insert((prod_key.clone(), SubRowId::Facet("template".into())));
        let expanded = render_to_string(&mut app, 130, 20);
        assert!(
            expanded
                .lines()
                .any(|l| l.contains("├─ ● :put") && l.contains("{{ override }}")),
            "{expanded}"
        );
        assert!(
            expanded
                .lines()
                .any(|l| l.contains("└▶ ○ :config") && l.contains("{{ default_badge }}")),
            "{expanded}"
        );

        // Expanding the shadowed :config layer reveals its full untruncated config path at VALUE.
        app.expanded_meta
            .insert((prod_key.clone(), SubRowId::Facet("template/config".into())));
        let l3 = render_to_string(&mut app, 130, 22);
        let l3_header = l3.lines().nth(2).expect("l3 header");
        let l3_val_col = l3_header.find("VALUE").expect("l3 VALUE header");
        let src_line = l3
            .lines()
            .find(|l| l.contains("└─ source"))
            .expect("expanded :config source child");
        let src_pos =
            UnicodeWidthStr::width(&src_line[..src_line.find("config(~/.config").unwrap()]);
        assert_eq!(
            src_pos, l3_val_col,
            "expanded :config source must align at VALUE:\n{l3_header}\n{src_line}"
        );
        assert!(
            src_line.contains("config(~/.config/beachcomber/conf.d/99-showcase.toml)"),
            "{l3}"
        );

        // Toggling facet_mode switches to flat facet mode showing :template:put and :template:config:user at Level 1.
        app.toggle_facet_mode();
        let flat = render_to_string(&mut app, 130, 22);
        assert!(
            flat.lines()
                .any(|l| l.contains("├─ ● :template:put") && l.contains("{{ override }}")),
            "{flat}"
        );
        assert!(
            flat.lines()
                .any(|l| l.contains("├▶ ○ :template:config:user")
                    && l.contains("{{ default_badge }}")),
            "{flat}"
        );
    }

    #[test]
    fn nested_config_facets_and_red_template_eval_error_render_under_causing_node() {
        let mut app = AppState::new();
        app.set_view_mode(ViewMode::Sourced);
        app.connection = ConnectionMode::Live;

        // 1. Nested :config layers (:user > :ditty > :default) group under :config in Nested mode.
        let cfg_row = sample_row("aws", "region", json!("ap-southeast-2"));
        let cfg_key = row_key(&cfg_row);
        // 2. Failed template product renders in red with `⚠ err` and error under winning :template.
        let bad_prod = CacheRow {
            provider: "showcase".into(),
            path: Some("/ws/app".into()),
            source: "product".into(),
            field: "badge".into(),
            value: json!(null),
            failure: Some(FailureSnapshot {
                consecutive_failures: 1,
                suppressed_until_unix_ms: None,
                stopped: false,
                last_error: Some("_.get is unknown".into()),
            }),
            kind: Some(RowKind::Rendered),
            ..CacheRow::default()
        };
        let bad_key = row_key(&bad_prod);

        app.daemon_rows = vec![cfg_row];
        app.rendered_rows = vec![bad_prod];
        app.rebuild_view();
        app.expanded.insert(cfg_key.clone());
        app.expanded.insert(bad_key.clone());
        app.details.insert(
            cfg_key.clone(),
            DetailData {
                key: cfg_key.clone(),
                layers: vec![
                    LayerRecord {
                        label: "config(~/user.toml)".into(),
                        facet: None,
                        path: None,
                        value: json!("ap-southeast-2"),
                        age_ms: 1000,
                        answered: true,
                        tier: Some("user".into()),
                        cache: None,
                    },
                    LayerRecord {
                        label: "config(ditty.toml)".into(),
                        facet: None,
                        path: None,
                        value: json!("us-east-1"),
                        age_ms: 2000,
                        answered: false,
                        tier: Some("ditty(cove/aws)".into()),
                        cache: None,
                    },
                ],
                loading: false,
                ..DetailData::default()
            },
        );
        app.details.insert(
            bad_key.clone(),
            DetailData {
                key: bad_key.clone(),
                layers: vec![
                    LayerRecord {
                        label: "put".into(),
                        facet: Some("template".into()),
                        path: Some("/ws/app".into()),
                        value: json!("{{ _.get('x') }}"),
                        age_ms: 1000,
                        answered: true,
                        tier: None,
                        cache: None,
                    },
                    LayerRecord {
                        label: "config(~/s.toml)".into(),
                        facet: Some("template".into()),
                        path: None,
                        value: json!("{{ ok }}"),
                        age_ms: 2000,
                        answered: false,
                        tier: Some("user".into()),
                        cache: None,
                    },
                ],
                loading: false,
                ..DetailData::default()
            },
        );

        let screen = render_to_string(&mut app, 130, 26);
        // Multi-tier :config groups under `├▶ ● :config` in Nested mode.
        assert!(screen.contains("├▶ ● :config"), "{screen}");
        // Failed product shows `⚠ err` in CYCLE, suppresses cyan `product`, and puts `error:` directly under `:template`.
        assert!(screen.contains("⚠ err"), "{screen}");
        assert!(!screen.contains("├▶   product"), "{screen}");
        let lines: Vec<&str> = screen.lines().collect();
        let hdr_val_col = lines[2].find("VALUE").expect("VALUE header");
        let tpl_idx = lines
            .iter()
            .position(|l| l.contains("├▶ ● :template"))
            .expect(":template line");
        let tpl_err = lines[tpl_idx + 1];
        assert!(
            tpl_err.contains("└─ error") && tpl_err.contains("_.get is unknown"),
            "template error must render directly under winning :template:\n{screen}"
        );
        assert_eq!(
            UnicodeWidthStr::width(&tpl_err[..tpl_err.find("_.get is unknown").unwrap()]),
            hdr_val_col,
            "template error message must align at VALUE:\n{}\n{tpl_err}",
            lines[2]
        );

        // Expanding :config reveals :user and :ditty children.
        app.expanded_meta
            .insert((cfg_key, SubRowId::Facet("config".into())));
        // Expanding :template moves the error directly under the winning `:put` child!
        app.expanded_meta
            .insert((bad_key, SubRowId::Facet("template".into())));
        let expanded = render_to_string(&mut app, 130, 30);
        assert!(expanded.contains("├▶ ● :user"), "{expanded}");
        assert!(expanded.contains("└▶ ○ :ditty"), "{expanded}");
        let exp_lines: Vec<&str> = expanded.lines().collect();
        let exp_val_col = exp_lines[2].find("VALUE").expect("expanded VALUE header");
        let put_idx = exp_lines
            .iter()
            .position(|l| l.contains("├─ ● :put"))
            .expect(":put child under :template");
        let put_err = exp_lines[put_idx + 1];
        assert!(
            put_err.contains("└─ error") && put_err.contains("_.get is unknown"),
            "expanded :template must move error under winning :put child:\n{expanded}"
        );
        assert_eq!(
            UnicodeWidthStr::width(&put_err[..put_err.find("_.get is unknown").unwrap()]),
            exp_val_col,
            "expanded template error message must align at VALUE:\n{}\n{put_err}",
            exp_lines[2]
        );
    }

    #[test]
    fn cycle_column_aligns_mixed_width_rows_and_time_mode_toggle_switches_units() {
        let mut app = AppState::new();
        app.set_view_mode(ViewMode::Sourced);
        app.connection = ConnectionMode::Live;

        let mut r_fast = sample_row("alpha", "fast", json!("ok"));
        r_fast.kind = Some(RowKind::Lifecycle {
            decay: 0,
            depth: 4,
            watches_files: false,
        });
        r_fast.poll_interval_secs = Some(3);
        r_fast.next_poll_in_secs = Some(2);
        r_fast.poll_count = Some(12);
        r_fast.polls_elapsed = Some(0);
        r_fast.age_ms = Some(90_000);
        r_fast.run_ms = Some(4);

        let mut r_long = sample_row("beta", "long", json!("ok"));
        r_long.kind = Some(RowKind::Lifecycle {
            decay: 0,
            depth: 4,
            watches_files: true,
        });
        r_long.poll_interval_secs = Some(600);
        r_long.next_poll_in_secs = Some(599);
        r_long.poll_count = Some(8);
        r_long.polls_elapsed = Some(2);
        r_long.age_ms = Some(720_000);
        r_long.run_ms = Some(125);

        app.apply_snapshot(Snapshot {
            rows: vec![r_fast, r_long],
            health: Some(sample_health()),
            now_unix_ms: 1_700_000_000_000,
            ..Snapshot::default()
        });

        // Smart mode: 599s stays seconds, 600s -> 10m; mixed units show left unit on every row & align '/'.
        let smart = render_to_string(&mut app, 120, 12);
        assert!(smart.contains("[t]ime:smart"), "{smart}");
        let fast_line = smart
            .lines()
            .find(|l| l.contains("alpha.fast"))
            .expect("alpha.fast line");
        let long_line = smart
            .lines()
            .find(|l| l.contains("beta.long"))
            .expect("beta.long line");
        assert!(fast_line.contains("002s/03s  12/12/★"), "{fast_line}");
        assert!(long_line.contains("599s/10m  06/08/★ ∙"), "{long_line}");

        let slash_cols = |line: &str| -> Vec<usize> {
            let mut cols = Vec::new();
            let mut col = 0;
            // Start after the VALUE column so path slashes don't interfere
            let cycle_start = smart.lines().nth(2).unwrap().find("CYCLE").unwrap();
            for ch in line.chars() {
                if col >= cycle_start && ch == '/' {
                    cols.push(col);
                }
                col += UnicodeWidthChar::width(ch).unwrap_or(0);
            }
            cols
        };
        assert_eq!(slash_cols(fast_line), slash_cols(long_line));

        // Toggle to Seconds mode: all units are 's', so left unit is omitted everywhere & slashes align!
        app.toggle_time_mode();
        let secs = render_to_string(&mut app, 120, 12);
        assert!(secs.contains("[t]ime:sec"), "{secs}");
        let fast_sec = secs
            .lines()
            .find(|l| l.contains("alpha.fast"))
            .expect("alpha.fast sec line");
        let long_sec = secs
            .lines()
            .find(|l| l.contains("beta.long"))
            .expect("beta.long sec line");
        assert!(fast_sec.contains("002/003s  12/12/★"), "{fast_sec}");
        assert!(long_sec.contains("599/600s  06/08/★ ∙"), "{long_sec}");

        // Right-aligned AGE, POLL, RUN columns align their trailing units vertically.
        app.toggle_col(OptionalCol::Age);
        app.toggle_col(OptionalCol::Poll);
        app.toggle_col(OptionalCol::Run);
        let with_num = render_to_string(&mut app, 140, 12);
        let l1 = with_num
            .lines()
            .find(|l| l.contains("alpha.fast"))
            .expect("l1");
        let l2 = with_num
            .lines()
            .find(|l| l.contains("beta.long"))
            .expect("l2");
        let run_end = |line: &str| -> usize {
            let idx = line.rfind("ms").expect("ms in RUN column");
            UnicodeWidthStr::width(&line[..idx]) + 2
        };
        assert_eq!(run_end(l1), run_end(l2), "RUN right-alignment:\n{l1}\n{l2}");
    }

    #[test]
    fn meta_and_error_rows_align_when_optional_columns_hidden_and_in_flat_mode() {
        let mut app = AppState::new();
        app.set_view_mode(ViewMode::Sourced);
        app.connection = ConnectionMode::Live;
        let mut row = sample_row("git", "status", json!("clean"));
        row.failure = Some(FailureSnapshot {
            consecutive_failures: 2,
            suppressed_until_unix_ms: None,
            stopped: false,
            last_error: Some("socket timeout".into()),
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
            key.clone(),
            DetailData {
                key: key.clone(),
                layers: vec![LayerRecord {
                    label: "put".into(),
                    facet: Some("template".into()),
                    path: Some("/ws/beachcomber".into()),
                    value: json!("clean"),
                    age_ms: 1_000,
                    answered: true,
                    tier: None,
                    cache: None,
                }],
                stats: Some(json!({ "run_ms": 14, "p50_ms": 10, "runs": 7 })),
                cache: Some(json!({ "ttl": 60, "decay": 0 })),
                history: vec![
                    HistoryEntry {
                        at: 1_700_000_000_000,
                        value: json!("clean"),
                    },
                    HistoryEntry {
                        at: 1_699_999_940_000,
                        value: json!("dirty"),
                    },
                ],
                loading: false,
                error: None,
            },
        );

        // Hide PATH and SOURCE via column picker toggles and switch to Flat facet mode.
        app.toggle_col(OptionalCol::Path);
        app.toggle_col(OptionalCol::Source);
        app.toggle_facet_mode();
        app.expanded_meta.insert((key.clone(), SubRowId::Stats));
        app.expanded_meta.insert((key.clone(), SubRowId::History));
        app.expanded_meta.insert((key, SubRowId::Cache));

        let screen = render_to_string(&mut app, 110, 32);
        let header = screen.lines().nth(2).expect("header");
        assert!(!header.contains("PATH"), "{header}");
        assert!(!header.contains("SOURCE"), "{header}");
        let value_col = header.find("VALUE").expect("VALUE header");
        let char_col = |line: &str, needle: &str| -> usize {
            let byte_idx = line
                .find(needle)
                .unwrap_or_else(|| panic!("missing {needle:?} in {line:?}"));
            UnicodeWidthStr::width(&line[..byte_idx])
        };

        let stats_hdr = screen
            .lines()
            .find(|l| l.contains("├▼   :stats"))
            .expect(":stats header");
        assert_eq!(char_col(stats_hdr, "last 14ms"), value_col, "{stats_hdr}");
        let stats_child = screen
            .lines()
            .find(|l| l.contains("│  ├─ last"))
            .expect(":stats child");
        assert_eq!(char_col(stats_child, "14ms"), value_col, "{stats_child}");

        let hist_hdr = screen
            .lines()
            .find(|l| l.contains("├▼   :history"))
            .expect(":history header");
        assert_eq!(char_col(hist_hdr, "clean"), value_col, "{hist_hdr}");
        let hist_child = screen
            .lines()
            .find(|l| l.contains("2023-11-14") && l.contains("dirty"))
            .expect(":history child");
        assert_eq!(char_col(hist_child, "dirty"), value_col, "{hist_child}");

        let cache_hdr = screen
            .lines()
            .find(|l| l.contains("├▼   :cache"))
            .expect(":cache header");
        assert_eq!(char_col(cache_hdr, "ttl=60"), value_col, "{cache_hdr}");
        let cache_child = screen
            .lines()
            .find(|l| l.contains("│  ├─ ttl") || l.contains("│  └─ ttl"))
            .expect(":cache child");
        assert_eq!(char_col(cache_child, "60"), value_col, "{cache_child}");

        // With SOURCE hidden, error sub-row prefixes `#2 backoff: ` in VALUE so badge isn't lost.
        let err_line = screen
            .lines()
            .find(|l| l.contains("└─   error"))
            .expect("error line");
        assert_eq!(
            char_col(err_line, "#2 backoff: socket timeout"),
            value_col,
            "{err_line}"
        );
        // Flat facet mode still renders `:template:put` aligned cleanly.
        assert!(screen.contains(":template:put"), "{screen}");
    }

    #[test]
    fn subrows_degrade_gracefully_without_value_column_or_with_tiny_width() {
        let mut row = sample_row("git", "branch", json!("main"));
        row.failure = Some(FailureSnapshot {
            consecutive_failures: 3,
            suppressed_until_unix_ms: None,
            stopped: true,
            last_error: Some("permission denied".into()),
        });
        let key = row_key(&row);
        let detail = DetailData {
            key: key.clone(),
            layers: Vec::new(),
            stats: Some(json!({ "run_ms": 9, "runs": 4 })),
            cache: Some(json!({ "ttl": 30, "decay": 0 })),
            history: vec![HistoryEntry {
                at: 1_700_000_000_000,
                value: json!(42),
            }],
            loading: false,
            error: None,
        };
        let mut expanded_meta = std::collections::HashSet::new();
        expanded_meta.insert((key.clone(), SubRowId::Stats));
        expanded_meta.insert((key.clone(), SubRowId::History));
        expanded_meta.insert((key.clone(), SubRowId::Cache));

        let theme = Theme::default();
        let home = Home::from_env();

        // Case 1: VALUE column omitted, trailing CYCLE column present.
        let cols_no_val = [
            TableCol::Key,
            TableCol::Optional(OptionalCol::Path),
            TableCol::Optional(OptionalCol::Source),
            TableCol::Optional(OptionalCol::Cycle),
        ];
        let widths_no_val = [22, 14, 15, 22];
        let full_w = 76;
        let rows = build_full_width_subrows(
            &row,
            &key,
            "main",
            false,
            &[],
            None,
            Some(&detail),
            &expanded_meta,
            "  ",
            &cols_no_val,
            &widths_no_val,
            15,
            0,
            full_w,
            1_700_000_000_000,
            TimeMode::Smart,
            false,
            false,
            &theme,
            &home,
        );
        assert!(!rows.is_empty());
        for (spans, _, _) in &rows {
            let line_w = spans_width(spans);
            assert!(
                line_w <= full_w,
                "row exceeded full_w ({line_w} > {full_w}): {:?}",
                spans
            );
        }
        let rendered_lines: Vec<String> = rows
            .iter()
            .map(|(spans, _, _)| spans.iter().map(|s| s.content.as_ref()).collect::<String>())
            .collect();
        let cycle_start = 22 + 1 + 14 + 1 + 15 + 1;
        let stats_row = rendered_lines
            .iter()
            .find(|l| l.contains(":stats"))
            .expect(":stats row");
        assert_eq!(
            UnicodeWidthStr::width(&stats_row[..stats_row.find("last 9ms").unwrap()]),
            cycle_start,
            "when VALUE is omitted, summary should start cleanly after SOURCE without overlap:\n{stats_row}"
        );
        let err_row = rendered_lines
            .iter()
            .find(|l| l.contains("error"))
            .expect("error row");
        assert!(err_row.contains("stopped"), "{err_row}");
        assert!(err_row.contains("permission denied"), "{err_row}");

        // Case 2: Only KEY column present (no VALUE, no trailing columns) and tiny width 0.
        for (cols, widths, fw) in [
            (&[TableCol::Key][..], &[20usize][..], 20usize),
            (&[TableCol::Key][..], &[0usize][..], 0usize),
        ] {
            let out = build_full_width_subrows(
                &row,
                &key,
                "main",
                false,
                &[],
                None,
                Some(&detail),
                &expanded_meta,
                "  ",
                cols,
                widths,
                0,
                0,
                fw,
                1_700_000_000_000,
                TimeMode::Smart,
                false,
                false,
                &theme,
                &home,
            );
            for (spans, _, _) in &out {
                assert!(spans_width(spans) <= fw);
            }
        }
    }

    #[test]
    fn per_facet_cache_renders_under_owning_facets_in_nested_and_flat_modes() {
        let mut app = AppState::new();
        app.set_view_mode(ViewMode::Sourced);
        app.connection = ConnectionMode::Live;
        let row = CacheRow {
            provider: "git".into(),
            path: Some("/ws/app".into()),
            source: "memo".into(),
            field: "branch".into(),
            value: json!("main"),
            age_ms: Some(1_000),
            kind: Some(RowKind::Rendered),
            ..CacheRow::default()
        };
        let key = crate::app::row_key(&row);
        app.apply_snapshot(Snapshot {
            rows: vec![row],
            now_unix_ms: 1_700_000_000_000,
            ..Snapshot::default()
        });
        app.expanded.insert(key.clone());
        app.details.insert(
            key.clone(),
            DetailData {
                key: key.clone(),
                layers: vec![
                    LayerRecord {
                        label: "memo".into(),
                        facet: Some("memo".into()),
                        path: Some("/ws/app".into()),
                        value: json!("main"),
                        age_ms: 100,
                        answered: true,
                        tier: None,
                        cache: Some(json!({
                            "source": "memo",
                            "hash": "deadbeef1234",
                            "decay": 1
                        })),
                    },
                    LayerRecord {
                        label: "source(head)".into(),
                        facet: None,
                        path: Some("/ws/app".into()),
                        value: json!("main"),
                        age_ms: 500,
                        answered: false,
                        tier: None,
                        cache: Some(json!({
                            "source": "source(head)",
                            "executing": false,
                            "decay": 4
                        })),
                    },
                ],
                cache: Some(json!({"source": "memo", "hash": "deadbeef1234"})),
                loading: false,
                ..DetailData::default()
            },
        );

        // Nested mode: `:memo` and `:source` are expandable; no duplicate root `:cache` row.
        let collapsed = render_to_string(&mut app, 110, 20);
        assert!(collapsed.contains("├▶ ● :memo"), "{collapsed}");
        assert!(collapsed.contains("├▶ ○ :source"), "{collapsed}");
        assert!(
            !collapsed.contains("├▶   :cache") && !collapsed.contains("└▶   :cache"),
            "no redundant root :cache when per-layer cache is present:\n{collapsed}"
        );

        // Expand `:memo`, `:memo/cache`, and `:source` to verify distinct per-facet cache trees.
        app.expanded_meta
            .insert((key.clone(), SubRowId::Facet("memo".into())));
        app.expanded_meta
            .insert((key.clone(), SubRowId::Facet("memo/cache".into())));
        app.expanded_meta
            .insert((key.clone(), SubRowId::Facet("source".into())));
        let nested_open = render_to_string(&mut app, 110, 24);
        assert!(
            nested_open
                .lines()
                .any(|l| l.contains("└▼   :cache") && l.contains("source=memo")),
            "{nested_open}"
        );
        assert!(
            nested_open
                .lines()
                .any(|l| l.contains("hash") && l.contains("\"deadbeef1234\"")),
            "{nested_open}"
        );
        assert!(
            nested_open
                .lines()
                .any(|l| l.contains("└▶   :cache") && l.contains("source=source(head)")),
            "{nested_open}"
        );

        // Flat mode: `:memo:cache` and `:source:cache` render flat at Level 1.
        app.toggle_facet_mode();
        let flat = render_to_string(&mut app, 110, 24);
        assert!(
            flat.lines()
                .any(|l| l.contains(":memo:cache") && l.contains("source=memo")),
            "{flat}"
        );
        assert!(
            flat.lines()
                .any(|l| l.contains(":source:cache") && l.contains("source=source(head)")),
            "{flat}"
        );
        assert!(
            !flat.contains("├▶   :cache") && !flat.contains("└▶   :cache"),
            "no redundant root :cache in Flat mode:\n{flat}"
        );
    }

    #[test]
    fn default_tree_view_renders_providers_branches_leaves_inline_facets_and_filter_auto_expand() {
        let mut app = AppState::new();
        assert_eq!(app.view_mode, ViewMode::Tree);
        app.connection = ConnectionMode::Live;

        let r_git = sample_row("git", "branch", json!("main"));
        let mut r_healthy = sample_row("showcase", "cluster.healthy", json!(true));
        r_healthy.failure = Some(FailureSnapshot {
            consecutive_failures: 1,
            suppressed_until_unix_ms: None,
            stopped: false,
            last_error: Some("probe failed".into()),
        });
        let r_region = sample_row("showcase", "cluster.region", json!("ap-southeast-2"));
        let r_badge = CacheRow {
            provider: "showcase".into(),
            path: Some("/ws/beachcomber".into()),
            source: "product".into(),
            field: "badge".into(),
            value: json!("ok"),
            kind: Some(RowKind::Rendered),
            ..CacheRow::default()
        };
        let k_badge = row_key(&r_badge);

        app.apply_snapshot(Snapshot {
            rows: vec![r_git, r_badge, r_healthy, r_region],
            health: Some(sample_health()),
            now_unix_ms: 1_700_000_000_000,
            ..Snapshot::default()
        });
        app.details.insert(
            k_badge.clone(),
            DetailData {
                key: k_badge.clone(),
                layers: vec![LayerRecord {
                    label: "put".into(),
                    facet: Some("template".into()),
                    path: Some("/ws/beachcomber".into()),
                    value: json!("{{ ok }}"),
                    age_ms: 1_000,
                    answered: true,
                    tier: None,
                    cache: None,
                }],
                stats: Some(json!({ "run_ms": 7 })),
                cache: Some(json!({ "decay": 0 })),
                loading: false,
                ..DetailData::default()
            },
        );

        // Top level shows collapsed providers with field & error counts.
        let top = render_to_string(&mut app, 120, 20);
        assert!(top.contains("[v]iew:tree"), "{top}");
        assert!(
            top.lines()
                .any(|l| l.contains("▶ git") && l.contains("1 field")),
            "{top}"
        );
        assert!(
            top.lines()
                .any(|l| l.contains("▶ showcase") && l.contains("3 fields · 1 err")),
            "{top}"
        );
        assert!(
            !top.contains("cluster"),
            "branch should start collapsed:\n{top}"
        );

        // Expand provider -> branch -> leaf -> inline facet/meta!
        app.expanded_tree_nodes.insert("showcase".into());
        app.expanded_tree_nodes.insert("showcase.cluster".into());
        app.expanded.insert(k_badge);
        app.rebuild_display_entries();

        let open = render_to_string(&mut app, 120, 24);
        assert!(open.contains("▼ showcase"), "{open}");
        assert!(open.contains("├▼ badge"), "{open}");
        assert!(open.contains("│  ├─ ● :template"), "{open}");
        assert!(open.contains("│  ├▶   :stats"), "{open}");
        assert!(open.contains("└▼ cluster"), "{open}");
        assert!(open.contains("   ├▶ healthy"), "{open}");
        assert!(open.contains("   └▶ region"), "{open}");

        // Collapse manual tree nodes and apply a filter -> auto-expands matching provider & branch!
        app.collapse_all();
        app.filter_expr = "region".into();
        app.rebuild_view();
        let filtered = render_to_string(&mut app, 120, 20);
        assert!(filtered.contains("▼ showcase"), "{filtered}");
        assert!(filtered.contains("└▼ cluster"), "{filtered}");
        assert!(filtered.contains("└▶ region"), "{filtered}");
        assert!(filtered.contains("ap-southeast-2"), "{filtered}");
    }

    #[test]
    fn flat_view_flattens_value_bearing_facets_and_expands_meta_inline() {
        let mut app = AppState::new();
        app.connection = ConnectionMode::Live;

        let r_badge = CacheRow {
            provider: "showcase".into(),
            path: Some("/ws/app".into()),
            source: "product".into(),
            field: "badge".into(),
            value: json!("rendered"),
            kind: Some(RowKind::Rendered),
            ..CacheRow::default()
        };
        let r_layered = sample_row("showcase", "layered", json!("override"));
        let k_badge = row_key(&r_badge);
        let k_layered = row_key(&r_layered);

        let mut layer_stacks = std::collections::HashMap::new();
        layer_stacks.insert(
            k_badge.clone(),
            vec![LayerRecord {
                label: "put".into(),
                facet: Some("template".into()),
                path: Some("/ws/app".into()),
                value: json!("{{ comb.git.branch }}"),
                age_ms: 1_000,
                answered: true,
                tier: None,
                cache: None,
            }],
        );
        layer_stacks.insert(
            k_layered.clone(),
            vec![
                LayerRecord {
                    label: "put".into(),
                    facet: None,
                    path: Some("/ws/app".into()),
                    value: json!("override"),
                    age_ms: 500,
                    answered: true,
                    tier: None,
                    cache: Some(json!({ "source": "put", "decay": 0 })),
                },
                LayerRecord {
                    label: "persist".into(),
                    facet: None,
                    path: Some("/ws/app".into()),
                    value: json!("saved"),
                    age_ms: 2_000,
                    answered: false,
                    tier: None,
                    cache: None,
                },
                LayerRecord {
                    label: "source(main)".into(),
                    facet: None,
                    path: Some("/ws/app".into()),
                    value: json!("base"),
                    age_ms: 5_000,
                    answered: false,
                    tier: None,
                    cache: None,
                },
            ],
        );

        app.apply_snapshot(Snapshot {
            rows: vec![r_badge, r_layered],
            layer_stacks,
            health: Some(sample_health()),
            now_unix_ms: 1_700_000_000_000,
            ..Snapshot::default()
        });
        app.details.insert(
            k_layered.clone(),
            DetailData {
                key: k_layered.clone(),
                stats: Some(json!({ "run_ms": 8 })),
                history: vec![HistoryEntry {
                    at: 1_700_000_000_000,
                    value: json!("override"),
                }],
                loading: false,
                ..DetailData::default()
            },
        );

        // Cycle Tree -> Sourced -> Flat
        app.cycle_view_mode();
        assert_eq!(app.view_mode, ViewMode::Sourced);
        app.cycle_view_mode();
        assert_eq!(app.view_mode, ViewMode::Flat);

        // Expand `showcase:put.layered` (layer 0) to verify inline meta facets!
        app.expanded_flat.insert((k_layered, 0));

        let screen = render_to_string(&mut app, 130, 24);
        assert!(screen.contains("[v]iew:flat"), "{screen}");
        assert!(screen.contains("showcase:template:put.badge"), "{screen}");
        assert!(screen.contains("showcase:put.layered"), "{screen}");
        assert!(screen.contains("showcase:persist.layered"), "{screen}");
        assert!(screen.contains("showcase:source.layered"), "{screen}");
        assert!(screen.contains("├▶   :stats"), "{screen}");
        assert!(screen.contains("├▶   :history"), "{screen}");
        assert!(screen.contains("└▶   :cache"), "{screen}");
        assert!(screen.contains("source=put"), "{screen}");
    }

    #[test]
    fn cycle_column_dims_leading_zeros_without_dark_gray_and_aligns_shared_vs_mixed_units() {
        let mut app = AppState::new();
        app.set_view_mode(ViewMode::Sourced);
        app.connection = ConnectionMode::Live;

        let mut r1 = sample_row("alpha", "fast", json!("ok"));
        r1.kind = Some(RowKind::Lifecycle {
            decay: 0,
            depth: 4,
            watches_files: false,
        });
        r1.poll_interval_secs = Some(15);
        r1.next_poll_in_secs = Some(11);
        r1.poll_count = Some(8);
        r1.polls_elapsed = Some(1);

        let mut r2 = sample_row("beta", "decay", json!("ok"));
        r2.kind = Some(RowKind::Lifecycle {
            decay: 2,
            depth: 4,
            watches_files: false,
        });
        r2.poll_interval_secs = Some(8);
        r2.next_poll_in_secs = Some(2);
        r2.poll_count = Some(2);
        r2.polls_elapsed = Some(1);

        app.apply_snapshot(Snapshot {
            rows: vec![r1.clone(), r2.clone()],
            health: Some(sample_health()),
            now_unix_ms: 1_700_000_000_000,
            ..Snapshot::default()
        });
        // Move selection off r2 so r2's cells aren't highlighted with selection bg/bold.
        app.select_first();

        let backend = TestBackend::new(120, 12);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        terminal.draw(|f| render(f, &mut app)).expect("draw");
        let buf = terminal.backend().buffer();

        // Find r2's row (y == 4) and verify `02/08s  01/02/3` has Modifier::DIM on leading '0's,
        // normal brightness on significant digits, and zero Color::DarkGray cells.
        let mut row_text = String::new();
        let mut saw_dark_gray = false;
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                if buf[(x, y)].fg == Color::DarkGray {
                    saw_dark_gray = true;
                }
            }
        }
        assert!(!saw_dark_gray, "Color::DarkGray must never be emitted");

        for x in 0..buf.area.width {
            row_text.push_str(buf[(x, 4)].symbol());
        }
        let cycle_pos = row_text
            .find("02/08s  01/02/2")
            .unwrap_or_else(|| panic!("expected shared-unit cycle in:\n{row_text}"));
        let x0 = cycle_pos as u16;
        // '0' in "02" is DIM, '2' is NOT DIM
        assert!(buf[(x0, 4)].modifier.contains(Modifier::DIM));
        assert!(!buf[(x0 + 1, 4)].modifier.contains(Modifier::DIM));
        // '0' in "08" is DIM, '8' is NOT DIM
        assert!(buf[(x0 + 3, 4)].modifier.contains(Modifier::DIM));
        assert!(!buf[(x0 + 4, 4)].modifier.contains(Modifier::DIM));
        // '0' in "01" is DIM, '1' is NOT DIM
        assert!(buf[(x0 + 8, 4)].modifier.contains(Modifier::DIM));
        assert!(!buf[(x0 + 9, 4)].modifier.contains(Modifier::DIM));
        // '0' in "02" is DIM, '2' is NOT DIM
        assert!(buf[(x0 + 11, 4)].modifier.contains(Modifier::DIM));
        assert!(!buf[(x0 + 12, 4)].modifier.contains(Modifier::DIM));

        // Now add a mixed-unit row (45s/10m) and verify every row shows its left unit with '/' aligned!
        let mut r3 = sample_row("gamma", "mixed", json!("ok"));
        r3.kind = Some(RowKind::Lifecycle {
            decay: 0,
            depth: 4,
            watches_files: false,
        });
        r3.poll_interval_secs = Some(600);
        r3.next_poll_in_secs = Some(45);
        r3.poll_count = Some(8);
        r3.polls_elapsed = Some(1);

        app.apply_snapshot(Snapshot {
            rows: vec![r1, r2, r3],
            health: Some(sample_health()),
            now_unix_ms: 1_700_000_000_000,
            ..Snapshot::default()
        });
        let mixed_screen = render_to_string(&mut app, 120, 12);
        assert!(mixed_screen.contains("11s/15s  07/08/★"), "{mixed_screen}");
        assert!(mixed_screen.contains("02s/08s  01/02/2"), "{mixed_screen}");
        assert!(mixed_screen.contains("45s/10m  07/08/★"), "{mixed_screen}");
    }

    fn sample_pending_trust(
        provider: &str,
        leaf: &str,
        kind: &str,
        text: &str,
        was: Option<&str>,
    ) -> PendingTrustItem {
        PendingTrustItem {
            kind: kind.into(),
            scope: format!("{kind}:{provider}:template@~"),
            provider: provider.into(),
            leaf: leaf.into(),
            path: Some("/ws/beachcomber".into()),
            text: text.into(),
            was: was.map(str::to_string),
            sha256: "deadbeef0123456789abcdef0123456789abcdef0123456789abcdef01234567".into(),
            calls: vec!["exec".into()],
            detail: Some("~/proj/.comb.toml".into()),
        }
    }

    #[test]
    fn header_badge_tree_summary_and_all_three_views_render_untrusted_items() {
        let mut app = AppState::new();
        app.connection = ConnectionMode::Live;
        let pending = sample_pending_trust(
            "git",
            "client.providers.git.template.whoami",
            "file",
            "{{ _.exec('whoami') | trim }}",
            Some("{{ _.exec('id -un') }}"),
        );
        app.apply_snapshot(Snapshot {
            rows: vec![sample_row("git", "branch", json!("main"))],
            pending_trust: vec![pending.clone()],
            health: Some(sample_health()),
            now_unix_ms: 1_700_000_000_000,
            ..Snapshot::default()
        });

        // Tree view (collapsed): header pill `!1 untrusted` + provider summary `· 1 untrusted`.
        let tree_collapsed = render_to_string(&mut app, 130, 20);
        assert!(
            tree_collapsed.contains("!1 untrusted"),
            "missing header pill:\n{tree_collapsed}"
        );
        assert!(
            tree_collapsed.contains("1 field · 1 untrusted"),
            "missing tree provider untrusted summary:\n{tree_collapsed}"
        );

        // Tree view (expanded): shows stripped segment `whoami`, `untrusted`, `[EXEC]`, `'whoami'`, `⚠ trust`.
        app.expanded_tree_nodes.insert("git".into());
        app.rebuild_display_entries();
        let tree_open = render_to_string(&mut app, 130, 20);
        assert!(tree_open.contains("whoami"), "{tree_open}");
        assert!(tree_open.contains("untrusted"), "{tree_open}");
        assert!(tree_open.contains("[EXEC]"), "{tree_open}");
        assert!(tree_open.contains("'whoami'"), "{tree_open}");
        assert!(tree_open.contains("⚠ trust"), "{tree_open}");
        assert!(
            !tree_open.contains("client.providers.git.template."),
            "redundant prefix should be stripped:\n{tree_open}"
        );

        // Sourced view: shows `git.whoami` inline with untrusted styling.
        app.set_view_mode(ViewMode::Sourced);
        let sourced = render_to_string(&mut app, 130, 20);
        assert!(sourced.contains("git.whoami"), "{sourced}");
        assert!(sourced.contains("untrusted"), "{sourced}");
        assert!(sourced.contains("[EXEC]"), "{sourced}");
        assert!(sourced.contains("⚠ trust"), "{sourced}");

        // Flat view: shows `git.whoami` inline as well.
        app.set_view_mode(ViewMode::Flat);
        let flat = render_to_string(&mut app, 130, 20);
        assert!(flat.contains("git.whoami"), "{flat}");
        assert!(flat.contains("untrusted"), "{flat}");
        assert!(flat.contains("⚠ trust"), "{flat}");

        // Expand untrusted row inline and check column-aligned sub-rows (source, kind, scope, calls, sha256, payload, text, was, action).
        let ukey = crate::app::untrusted_key(&pending);
        app.expanded_untrusted.insert(ukey);
        let expanded_screen = render_to_string(&mut app, 130, 24);
        assert!(expanded_screen.contains("source"), "{expanded_screen}");
        assert!(
            expanded_screen.contains("config(~/proj/.comb.toml)"),
            "{expanded_screen}"
        );
        assert!(expanded_screen.contains("kind"), "{expanded_screen}");
        assert!(expanded_screen.contains("scope"), "{expanded_screen}");
        assert!(expanded_screen.contains("calls"), "{expanded_screen}");
        assert!(expanded_screen.contains("sha256"), "{expanded_screen}");
        assert!(expanded_screen.contains("deadbeef"), "{expanded_screen}");
        assert!(expanded_screen.contains("payload"), "{expanded_screen}");
        assert!(expanded_screen.contains("text"), "{expanded_screen}");
        assert!(expanded_screen.contains("was"), "{expanded_screen}");
        assert!(expanded_screen.contains("id -un"), "{expanded_screen}");
        assert!(
            expanded_screen.contains("press T to review"),
            "{expanded_screen}"
        );
    }

    #[test]
    fn trust_review_modal_renders_compact_full_diff_and_cascade() {
        let mut app = AppState::new();
        app.connection = ConnectionMode::Live;
        let pending = sample_pending_trust(
            "git",
            "client.providers.git.template.whoami",
            "file",
            "{{ _.exec('whoami') }}",
            Some("{{ _.exec('old') }}"),
        );
        app.apply_snapshot(Snapshot {
            rows: vec![sample_row("git", "branch", json!("main"))],
            pending_trust: vec![pending],
            health: Some(sample_health()),
            now_unix_ms: 1_700_000_000_000,
            ..Snapshot::default()
        });

        assert!(app.open_trust_modal());

        // Level 0: Compact
        let compact = render_to_string(&mut app, 120, 28);
        assert!(
            compact.contains("Trust Review (1/1) [·] — git.whoami [compact]"),
            "{compact}"
        );
        assert!(compact.contains("EXEC"), "{compact}");
        assert!(compact.contains("'whoami'"), "{compact}");
        assert!(compact.contains("[Enter] apply"), "{compact}");

        // Level 1: Full (with - was / + now diff)
        app.trust_modal.as_mut().unwrap().cycle_expand();
        let full = render_to_string(&mut app, 120, 28);
        assert!(full.contains("[full]"), "{full}");
        assert!(full.contains("--- previous (trusted)"), "{full}");
        assert!(full.contains("- {{ _.exec('old') }}"), "{full}");
        assert!(full.contains("+ {{ _.exec('whoami') }}"), "{full}");

        // Level 2: Cascade
        app.trust_modal.as_mut().unwrap().cycle_expand();
        let cascade = render_to_string(&mut app, 120, 28);
        assert!(cascade.contains("[cascade]"), "{cascade}");
        assert!(cascade.contains("cascade for git.whoami"), "{cascade}");
    }
}

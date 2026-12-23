//! Pretty themed streaming formatter, control-char sanitization (`fg.tainted`),
//! TTY width awareness, and flattened NDJSON output.

use crate::entry::{EntryKind, LogLevel, TailEntry};
use crate::theme::TailTheme;
use libbeachcomber::theme::ResolvedColor;
use serde_json::Value;
use unicode_width::UnicodeWidthChar;

/// A contiguous run of sanitized text produced by [`sanitize_control_chars`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SanitizedSegment {
    pub text: String,
    pub tainted: bool,
}

/// Formatting options for [`format_entry_pretty`].
#[derive(Debug, Clone)]
pub struct FormatOptions {
    pub theme: TailTheme,
    pub ascii: bool,
    /// Terminal column width when stdout is a TTY (`None` when piped: never truncates).
    pub width: Option<usize>,
    /// Optional `$HOME` prefix for compacting paths (`/Users/me/proj` -> `~/proj`).
    pub home: Option<String>,
}

fn is_control_char(c: char) -> bool {
    let code = c as u32;
    code <= 0x1f || code == 0x7f || (0x80..=0x9f).contains(&code)
}

fn escape_control_char(c: char) -> String {
    match c {
        '\r' => "\\r".to_string(),
        '\n' => "\\n".to_string(),
        '\t' => "\\t".to_string(),
        other => format!("\\x{:02x}", other as u32),
    }
}

/// Sanitize C0 (`\x00..=\x1f`), DEL (`\x7f`), and C1 (`\x80..=\x9f`) control
/// characters into visible escaped glyphs tagged with `tainted: true`.
pub fn sanitize_control_chars(input: &str) -> Vec<SanitizedSegment> {
    let mut segments: Vec<SanitizedSegment> = Vec::new();
    let mut buf = String::new();
    let mut buf_tainted = false;

    for c in input.chars() {
        let tainted = is_control_char(c);
        if !buf.is_empty() && buf_tainted != tainted {
            segments.push(SanitizedSegment {
                text: std::mem::take(&mut buf),
                tainted: buf_tainted,
            });
        }
        buf_tainted = tainted;
        if tainted {
            buf.push_str(&escape_control_char(c));
        } else {
            buf.push(c);
        }
    }

    if !buf.is_empty() {
        segments.push(SanitizedSegment {
            text: buf,
            tainted: buf_tainted,
        });
    }
    segments
}

/// Format a [`TailEntry`] as one flattened NDJSON line (without trailing newline).
pub fn format_entry_json(entry: &TailEntry) -> String {
    serde_json::to_string(entry).expect("TailEntry always serializes to JSON")
}

/// Format a [`TailEntry`] in pretty themed streaming layout:
/// `HH:MM:SS.mmm  KIND/LVL  scope/target  detail`.
pub fn format_entry_pretty(entry: &TailEntry, opts: &FormatOptions) -> String {
    let resolved = &opts.theme.resolved;
    let color = !resolved.mono;
    let wrap = |c: ResolvedColor, s: &str| {
        if color { c.wrap_fg(s) } else { s.to_string() }
    };

    let ts = format_time_local_ms(entry.at_ms);
    let ts_col = wrap(resolved.fg.muted, &ts);

    let (badge_text, badge_color) = match entry.kind {
        EntryKind::Log => match entry.level {
            Some(LogLevel::Error) => ("ERROR", resolved.log.error),
            Some(LogLevel::Warn) => ("WARN ", resolved.log.warn),
            Some(LogLevel::Info) => ("INFO ", resolved.log.info),
            Some(LogLevel::Debug) => ("DEBUG", resolved.log.debug),
            Some(LogLevel::Trace) => ("TRACE", resolved.fg.muted),
            None => ("LOG  ", resolved.fg.muted),
        },
        EntryKind::Write => ("WRITE", resolved.fg.accent),
        EntryKind::Stats => ("STATS", resolved.fg.muted),
        EntryKind::Lifecycle => ("LIFE ", resolved.fg.active),
        EntryKind::Reload => ("RELD ", resolved.fg.warn),
        EntryKind::Status => ("NOTE ", resolved.fg.warn),
    };
    let badge_col = wrap(badge_color, badge_text);

    let scope_raw = format_scope_col(entry, opts.home.as_deref());
    let scope_segs = sanitize_control_chars(&scope_raw);
    let scope_sanitized =
        render_sanitized_segments(&scope_segs, resolved.fg.product, resolved.fg.tainted, color);
    let scope_width = segments_width(&scope_segs);
    let scope_pad = 22usize.saturating_sub(scope_width);

    let arrow = if opts.ascii { "->" } else { "→" };
    let detail = match entry.kind {
        EntryKind::Write => {
            let mut body = match (&entry.old, &entry.new) {
                (Some(old), Some(new)) => format!(
                    "{} {} {}",
                    format_json_sanitized(old, resolved.json, resolved.fg.tainted, color),
                    wrap(resolved.fg.muted, arrow),
                    format_json_sanitized(new, resolved.json, resolved.fg.tainted, color),
                ),
                (None, Some(new)) => format!(
                    "{} {}",
                    wrap(resolved.fg.active, "+"),
                    format_json_sanitized(new, resolved.json, resolved.fg.tainted, color),
                ),
                (Some(old), None) => format!(
                    "{} {}",
                    wrap(resolved.fg.error, "-"),
                    format_json_sanitized(old, resolved.json, resolved.fg.tainted, color),
                ),
                (None, None) => {
                    let msg = entry.message.as_deref().unwrap_or("write");
                    render_sanitized(msg, resolved.fg.text, resolved.fg.tainted, color)
                }
            };
            if entry.truncated {
                let marker = if opts.ascii { " [truncated]" } else { " …" };
                body.push_str(&wrap(resolved.fg.tainted, marker));
            }
            body
        }
        EntryKind::Log => {
            let msg = entry.message.as_deref().unwrap_or("");
            render_sanitized(msg, resolved.fg.text, resolved.fg.tainted, color)
        }
        EntryKind::Lifecycle => {
            let raw = entry.message.as_deref().unwrap_or("");
            let msg = if opts.ascii {
                raw.replace('→', "->")
            } else {
                raw.to_string()
            };
            render_sanitized(&msg, resolved.fg.text, resolved.fg.tainted, color)
        }
        EntryKind::Stats | EntryKind::Reload | EntryKind::Status => {
            let msg = entry.message.as_deref().unwrap_or("");
            let base = if entry.kind == EntryKind::Status {
                resolved.fg.warn
            } else {
                resolved.fg.muted
            };
            render_sanitized(msg, base, resolved.fg.tainted, color)
        }
    };

    let line = format!(
        "{ts_col}  {badge_col}  {scope_sanitized}{}  {detail}",
        " ".repeat(scope_pad)
    );
    match opts.width {
        Some(max_cols) => truncate_ansi_width(&line, max_cols, opts.ascii),
        None => line,
    }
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

fn segments_width(segs: &[SanitizedSegment]) -> usize {
    segs.iter()
        .map(|seg| {
            seg.text
                .chars()
                .map(|c| UnicodeWidthChar::width(c).unwrap_or(0))
                .sum::<usize>()
        })
        .sum()
}

fn render_sanitized_segments(
    segs: &[SanitizedSegment],
    normal: ResolvedColor,
    tainted: ResolvedColor,
    color: bool,
) -> String {
    let mut out = String::new();
    for seg in segs {
        if !color {
            out.push_str(&seg.text);
        } else if seg.tainted {
            out.push_str(&tainted.wrap_fg(&seg.text));
        } else {
            out.push_str(&normal.wrap_fg(&seg.text));
        }
    }
    out
}

fn render_sanitized(
    input: &str,
    normal: ResolvedColor,
    tainted: ResolvedColor,
    color: bool,
) -> String {
    let segs = sanitize_control_chars(input);
    render_sanitized_segments(&segs, normal, tainted, color)
}

fn format_json_sanitized(
    val: &Value,
    json_theme: libbeachcomber::theme::ResolvedJson,
    tainted: ResolvedColor,
    color: bool,
) -> String {
    let mut out = String::new();
    write_json_sanitized(val, json_theme, tainted, color, &mut out);
    out
}

fn write_json_string_sanitized(
    s: &str,
    normal: ResolvedColor,
    tainted: ResolvedColor,
    color: bool,
    out: &mut String,
) {
    let wrap = |c: ResolvedColor, txt: &str| {
        if color {
            c.wrap_fg(txt)
        } else {
            txt.to_string()
        }
    };
    out.push_str(&wrap(normal, "\""));
    let mut buf = String::new();
    let mut buf_tainted = false;
    for c in s.chars() {
        if is_control_char(c) {
            if !buf.is_empty() && !buf_tainted {
                out.push_str(&wrap(normal, &buf));
                buf.clear();
            }
            buf_tainted = true;
            buf.push_str(&escape_control_char(c));
        } else {
            if !buf.is_empty() && buf_tainted {
                out.push_str(&wrap(tainted, &buf));
                buf.clear();
            }
            buf_tainted = false;
            match c {
                '"' => buf.push_str("\\\""),
                '\\' => buf.push_str("\\\\"),
                other => buf.push(other),
            }
        }
    }
    if !buf.is_empty() {
        out.push_str(&wrap(if buf_tainted { tainted } else { normal }, &buf));
    }
    out.push_str(&wrap(normal, "\""));
}

fn write_json_sanitized(
    val: &Value,
    json_theme: libbeachcomber::theme::ResolvedJson,
    tainted: ResolvedColor,
    color: bool,
    out: &mut String,
) {
    let wrap = |c: ResolvedColor, txt: &str| {
        if color {
            c.wrap_fg(txt)
        } else {
            txt.to_string()
        }
    };
    match val {
        Value::Null => out.push_str(&wrap(json_theme.literal, "null")),
        Value::Bool(b) => {
            out.push_str(&wrap(json_theme.literal, if *b { "true" } else { "false" }))
        }
        Value::Number(n) => out.push_str(&wrap(json_theme.number, &n.to_string())),
        Value::String(s) => write_json_string_sanitized(s, json_theme.string, tainted, color, out),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_json_sanitized(item, json_theme, tainted, color, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            for (i, (k, v)) in map.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_json_string_sanitized(k, json_theme.key, tainted, color, out);
                out.push(':');
                write_json_sanitized(v, json_theme, tainted, color, out);
            }
            out.push('}');
        }
    }
}

fn visible_width(s: &str) -> usize {
    let mut width = 0usize;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            for nc in chars.by_ref() {
                if ('@'..='~').contains(&nc) {
                    break;
                }
            }
        } else {
            width += UnicodeWidthChar::width(c).unwrap_or(0);
        }
    }
    width
}

fn truncate_ansi_width(s: &str, max_width: usize, ascii: bool) -> String {
    if max_width == 0 {
        return String::new();
    }
    if visible_width(s) <= max_width {
        return s.to_string();
    }
    let ellipsis = if ascii { "..." } else { "…" };
    let ellipsis_w = if ascii { 3 } else { 1 };
    let budget = max_width.saturating_sub(ellipsis_w);

    let mut out = String::with_capacity(s.len());
    let mut col = 0usize;
    let mut saw_escape = false;
    let mut chars = s.chars().peekable();

    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            saw_escape = true;
            out.push(c);
            out.push(chars.next().unwrap());
            for nc in chars.by_ref() {
                out.push(nc);
                if ('@'..='~').contains(&nc) {
                    break;
                }
            }
            continue;
        }
        let cw = UnicodeWidthChar::width(c).unwrap_or(0);
        if col + cw > budget {
            break;
        }
        out.push(c);
        col += cw;
    }

    if saw_escape {
        out.push_str("\x1b[0m");
    }
    if max_width >= ellipsis_w {
        out.push_str(ellipsis);
    }
    out
}

/// Format Unix epoch milliseconds as local wall-clock `HH:MM:SS.mmm`.
pub fn format_time_local_ms(at_ms: u64) -> String {
    let secs = (at_ms / 1_000) as i64;
    let millis = at_ms % 1_000;
    let (h, m, s) = local_hms(secs);
    format!("{h:02}:{m:02}:{s:02}.{millis:03}")
}

#[cfg(unix)]
fn local_hms(secs: i64) -> (u32, u32, u32) {
    let t = secs as libc::time_t;
    let mut tm = std::mem::MaybeUninit::<libc::tm>::zeroed();
    // SAFETY: `t` and `tm` are valid pointers; `localtime_r` is thread-safe.
    let ptr = unsafe { libc::localtime_r(&t, tm.as_mut_ptr()) };
    if ptr.is_null() {
        return utc_hms(secs);
    }
    // SAFETY: `localtime_r` returned non-null, initializing `tm`.
    let tm = unsafe { tm.assume_init() };
    (tm.tm_hour as u32, tm.tm_min as u32, tm.tm_sec as u32)
}

#[cfg(not(unix))]
fn local_hms(secs: i64) -> (u32, u32, u32) {
    utc_hms(secs)
}

fn utc_hms(secs: i64) -> (u32, u32, u32) {
    let day_secs = secs.rem_euclid(86_400) as u32;
    (day_secs / 3_600, (day_secs % 3_600) / 60, day_secs % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::{EntryKind, LogLevel};
    use serde_json::json;

    #[test]
    fn sanitize_control_chars_escapes_ansi_osc_and_cr() {
        let input = "ok \x1b[31mred\x1b[0m \x1b]0;pwn\x07 back\r\x7f\u{9b}end";
        let segs = sanitize_control_chars(input);

        let rendered: String = segs.iter().map(|s| s.text.as_str()).collect();
        assert!(!rendered.contains('\x1b'), "raw ESC leaked: {rendered:?}");
        assert!(!rendered.contains('\x07'), "raw BEL leaked: {rendered:?}");
        assert!(!rendered.contains('\r'), "raw CR leaked: {rendered:?}");
        assert!(!rendered.contains('\x7f'), "raw DEL leaked: {rendered:?}");
        assert!(
            !rendered.contains('\u{9b}'),
            "raw C1 CSI leaked: {rendered:?}"
        );

        let tainted_texts: Vec<&str> = segs
            .iter()
            .filter(|s| s.tainted)
            .map(|s| s.text.as_str())
            .collect();
        assert!(
            tainted_texts.iter().any(|t| t.contains("\\x1b")),
            "expected escaped ESC tagged tainted: {segs:?}"
        );
        assert!(
            tainted_texts.iter().any(|t| t.contains("\\x07")),
            "expected escaped BEL tagged tainted: {segs:?}"
        );
        assert!(
            tainted_texts.iter().any(|t| t.contains("\\r")),
            "expected escaped CR tagged tainted: {segs:?}"
        );
        assert!(
            segs.iter().any(|s| !s.tainted && s.text.contains("pwn")),
            "printable text should remain untainted: {segs:?}"
        );
    }

    #[test]
    fn format_entry_json_emits_flattened_ndjson_with_old_new_generation() {
        let entry = TailEntry {
            at_ms: 1_700_000_000_123,
            generation: Some(42),
            kind: EntryKind::Write,
            level: None,
            provider: Some("myapp".into()),
            facet: Some(":comb:put".into()),
            source: Some("put".into()),
            field: Some("step".into()),
            path: Some("/Users/me/proj".into()),
            target: None,
            old: Some(json!("idle")),
            new: Some(json!("running")),
            truncated: false,
            message: None,
            raw_json: None,
        };
        let line = format_entry_json(&entry);
        assert!(!line.contains('\n'));
        let val: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(val["generation"], 42);
        assert_eq!(val["old"], "idle");
        assert_eq!(val["new"], "running");
        assert_eq!(val["field"], "step");
        assert_eq!(val["provider"], "myapp");
    }

    #[test]
    fn format_entry_pretty_highlights_tainted_and_handles_mono_and_width() {
        let entry = TailEntry {
            at_ms: 1_700_000_000_123,
            generation: None,
            kind: EntryKind::Log,
            level: Some(LogLevel::Warn),
            provider: None,
            facet: None,
            source: None,
            field: None,
            path: None,
            target: Some("daemon::test".into()),
            old: None,
            new: None,
            truncated: false,
            message: Some("boom \x1b[31mred \x1b]0;title\x07\r".into()),
            raw_json: None,
        };
        let themed = FormatOptions {
            theme: TailTheme::default(),
            ascii: false,
            width: None,
            home: Some("/Users/me".into()),
        };
        let out = format_entry_pretty(&entry, &themed);
        assert!(out.contains("\\x1b"));
        assert!(out.contains("\\x07"));
        assert!(out.contains("\\r"));
        assert!(!out.contains("\x1b[31m"), "untrusted ANSI must not leak");
        let tainted_wrap = themed.theme.resolved.fg.tainted.wrap_fg("\\x1b");
        assert!(
            out.contains(&tainted_wrap),
            "escaped control glyph must be styled with fg.tainted: {out:?}"
        );

        let mono = FormatOptions {
            theme: TailTheme::mono(),
            ascii: true,
            width: None,
            home: Some("/Users/me".into()),
        };
        let mono_out = format_entry_pretty(&entry, &mono);
        assert!(
            !mono_out.contains('\x1b'),
            "mono mode must emit zero ANSI escapes: {mono_out:?}"
        );

        // JSON write value preview also sanitizes control chars and preserves full value when piped.
        let long_write = TailEntry {
            at_ms: 1_700_000_000_456,
            generation: Some(9),
            kind: EntryKind::Write,
            level: None,
            provider: Some("app".into()),
            facet: Some(":comb:put".into()),
            source: Some("put".into()),
            field: Some("msg".into()),
            path: Some("/Users/me/proj".into()),
            target: None,
            old: None,
            new: Some(json!(format!("hi\x1b[31m-{}", "a".repeat(120)))),
            truncated: false,
            message: None,
            raw_json: None,
        };
        let piped = format_entry_pretty(&long_write, &mono);
        assert!(piped.contains("app:put.msg@~/proj"));
        assert!(piped.contains("\\x1b"));
        assert!(
            piped.contains(&"a".repeat(120)),
            "piped output must not truncate"
        );

        let tty_narrow = FormatOptions {
            width: Some(50),
            ..mono.clone()
        };
        let narrow_out = format_entry_pretty(&long_write, &tty_narrow);
        assert!(visible_width(&narrow_out) <= 50);
        assert!(narrow_out.ends_with("..."));

        // Daemon wire facets omit the leading `:` and `:cache` providers repeat `facet: "cache"`.
        let bare_put = TailEntry {
            facet: Some("comb:put".into()),
            ..long_write.clone()
        };
        assert!(format_entry_pretty(&bare_put, &mono).contains("app:put.msg@~/proj"));

        let dup_cache = TailEntry {
            provider: Some("showcase:cache".into()),
            facet: Some("cache".into()),
            field: Some("spark.persist".into()),
            path: None,
            ..long_write
        };
        let dup_out = format_entry_pretty(&dup_cache, &mono);
        assert!(
            dup_out.contains("showcase:cache.spark.persist "),
            "duplicate facet suffix must not repeat: {dup_out}"
        );
    }

    #[test]
    fn format_entry_pretty_aligns_scope_column_using_sanitized_width() {
        let mono = FormatOptions {
            theme: TailTheme::mono(),
            ascii: true,
            width: None,
            home: None,
        };
        let tainted_entry = TailEntry {
            at_ms: 1_700_000_000_000,
            generation: None,
            kind: EntryKind::Log,
            level: Some(LogLevel::Info),
            provider: Some("a\x1b[31mb".into()),
            facet: None,
            source: None,
            field: None,
            path: None,
            target: None,
            old: None,
            new: None,
            truncated: false,
            message: Some("msg".into()),
            raw_json: None,
        };
        // Sanitized scope is `a\x1b[31mb` (10 visible columns), matching `0123456789`.
        let clean_entry = TailEntry {
            provider: Some("0123456789".into()),
            ..tainted_entry.clone()
        };
        let tainted_line = format_entry_pretty(&tainted_entry, &mono);
        let clean_line = format_entry_pretty(&clean_entry, &mono);
        assert_eq!(
            tainted_line.find("msg"),
            clean_line.find("msg"),
            "control chars in scope must not shift the detail column:\n{tainted_line:?}\n{clean_line:?}"
        );
    }
}

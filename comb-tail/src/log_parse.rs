//! Log line parser supporting JSONL, legacy `tracing_subscriber::fmt` plain text, and raw fallback.

use crate::entry::{EntryKind, LogLevel, TailEntry};
use std::str::FromStr;

/// Parse an RFC 3339 / ISO-8601 UTC or offset timestamp into Unix epoch milliseconds.
///
/// Accepts `YYYY-MM-DDTHH:MM:SS(.frac)?(Z|[+-]HH:MM)`.
pub fn parse_rfc3339_ms(s: &str) -> Option<u64> {
    let s = s.trim();
    let bytes = s.as_bytes();
    if bytes.len() < 20 {
        return None;
    }
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't' | b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let hour: u32 = s.get(11..13)?.parse().ok()?;
    let min: u32 = s.get(14..16)?.parse().ok()?;
    let sec: u32 = s.get(17..19)?.parse().ok()?;

    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 60 {
        return None;
    }

    let mut rest = &s[19..];
    let mut millis: u64 = 0;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let frac_len = after_dot.bytes().take_while(|b| b.is_ascii_digit()).count();
        if frac_len == 0 {
            return None;
        }
        let frac = &after_dot[..frac_len];
        // Take up to 3 digits, right-padding with zeros for milliseconds.
        let mut scale = 100u64;
        for b in frac.bytes().take(3) {
            millis += u64::from(b - b'0') * scale;
            scale /= 10;
        }
        rest = &after_dot[frac_len..];
    }

    let offset_secs: i64 = if rest.eq_ignore_ascii_case("Z") {
        0
    } else if rest.len() == 6
        && matches!(rest.as_bytes()[0], b'+' | b'-')
        && rest.as_bytes()[3] == b':'
    {
        let sign: i64 = if rest.as_bytes()[0] == b'+' { 1 } else { -1 };
        let oh: i64 = rest[1..3].parse().ok()?;
        let om: i64 = rest[4..6].parse().ok()?;
        if oh > 23 || om > 59 {
            return None;
        }
        sign * (oh * 3600 + om * 60)
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day);
    let secs_utc = days
        .checked_mul(86_400)?
        .checked_add(i64::from(hour) * 3600 + i64::from(min) * 60 + i64::from(sec))?
        .checked_sub(offset_secs)?;
    if secs_utc < 0 {
        return None;
    }
    (secs_utc as u64).checked_mul(1_000)?.checked_add(millis)
}

/// Howard Hinnant's civil-date-to-days-since-Unix-epoch algorithm.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + u64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Strip ANSI CSI escape sequences for legacy plain-text log parsing.
fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for nc in chars.by_ref() {
                if ('@'..='~').contains(&nc) {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Parse one line from `daemon.log` into a [`TailEntry`].
///
/// Tries JSONL first, then legacy `tracing_subscriber::fmt` plain text, and
/// finally emits a raw log entry inheriting `prev_ts` (or `recv_ts`).
pub fn parse_log_line(line: &str, prev_ts: Option<u64>, recv_ts: u64) -> TailEntry {
    parse_log_line_with_ts(line, prev_ts, recv_ts).0
}

/// Like [`parse_log_line`], also returning `Some(ts)` when the line carried an
/// explicit parseable timestamp (vs falling back to `prev_ts` or `recv_ts`).
pub fn parse_log_line_with_ts(
    line: &str,
    prev_ts: Option<u64>,
    recv_ts: u64,
) -> (TailEntry, Option<u64>) {
    let trimmed = line.trim_end_matches(['\r', '\n']);

    if let Some(parsed) = try_parse_jsonl(trimmed, prev_ts, recv_ts) {
        return parsed;
    }

    if let Some(parsed) = try_parse_legacy(trimmed) {
        return parsed;
    }

    (
        TailEntry {
            at_ms: prev_ts.unwrap_or(recv_ts),
            generation: None,
            kind: EntryKind::Log,
            level: None,
            provider: None,
            facet: None,
            source: None,
            field: None,
            path: None,
            target: None,
            old: None,
            new: None,
            truncated: false,
            message: Some(trimmed.to_string()),
            raw_json: None,
        },
        None,
    )
}

fn try_parse_jsonl(
    line: &str,
    prev_ts: Option<u64>,
    recv_ts: u64,
) -> Option<(TailEntry, Option<u64>)> {
    if !line.starts_with('{') {
        return None;
    }
    let val: serde_json::Value = serde_json::from_str(line).ok()?;
    let obj = val.as_object()?;
    if !obj.contains_key("fields") && !obj.contains_key("level") && !obj.contains_key("timestamp") {
        return None;
    }

    let explicit_ts = obj
        .get("timestamp")
        .and_then(serde_json::Value::as_str)
        .and_then(parse_rfc3339_ms);
    let at_ms = explicit_ts.or(prev_ts).unwrap_or(recv_ts);

    let level = obj
        .get("level")
        .and_then(serde_json::Value::as_str)
        .and_then(|s| LogLevel::from_str(s).ok());

    let target = obj
        .get("target")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let fields = obj.get("fields").and_then(serde_json::Value::as_object);
    let message = fields
        .and_then(|f| f.get("message"))
        .map(|v| match v {
            serde_json::Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .or_else(|| {
            obj.get("message")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        });

    let provider = fields
        .and_then(|f| f.get("provider"))
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let path = fields
        .and_then(|f| f.get("path"))
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    Some((
        TailEntry {
            at_ms,
            generation: None,
            kind: EntryKind::Log,
            level,
            provider,
            facet: None,
            source: None,
            field: None,
            path,
            target,
            old: None,
            new: None,
            truncated: false,
            message,
            raw_json: Some(val),
        },
        explicit_ts,
    ))
}

fn try_parse_legacy(line: &str) -> Option<(TailEntry, Option<u64>)> {
    let clean = if line.contains('\x1b') {
        strip_ansi(line)
    } else {
        line.to_string()
    };
    let clean = clean.trim_start();
    let (ts_token, after_ts) = split_ws_once(clean)?;
    let at_ms = parse_rfc3339_ms(ts_token)?;

    let after_ts = after_ts.trim_start();
    let (lvl_token, after_lvl) = split_ws_once(after_ts)?;
    let level = LogLevel::from_str(lvl_token).ok()?;

    let rest = after_lvl.trim_start();
    let (target, message) = if let Some((t, m)) = rest.split_once(": ") {
        if !t.is_empty() && !t.contains(char::is_whitespace) {
            (Some(t.to_string()), Some(m.to_string()))
        } else {
            (None, Some(rest.to_string()))
        }
    } else {
        (None, Some(rest.to_string()))
    };

    Some((
        TailEntry {
            at_ms,
            generation: None,
            kind: EntryKind::Log,
            level: Some(level),
            provider: None,
            facet: None,
            source: None,
            field: None,
            path: None,
            target,
            old: None,
            new: None,
            truncated: false,
            message,
            raw_json: None,
        },
        Some(at_ms),
    ))
}

fn split_ws_once(s: &str) -> Option<(&str, &str)> {
    let idx = s.find(char::is_whitespace)?;
    Some((&s[..idx], &s[idx..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_parse_handles_jsonl_legacy_and_raw_lines() {
        let jsonl = r#"{"timestamp":"2026-12-23T19:04:12.304Z","level":"WARN","fields":{"message":"source failed","provider":"git","path":"/Users/me/proj"},"target":"beachcomber::scheduler"}"#;
        let e1 = parse_log_line(jsonl, None, 9999);
        assert_eq!(e1.kind, EntryKind::Log);
        assert_eq!(e1.level, Some(LogLevel::Warn));
        assert_eq!(e1.provider.as_deref(), Some("git"));
        assert_eq!(e1.path.as_deref(), Some("/Users/me/proj"));
        assert_eq!(e1.target.as_deref(), Some("beachcomber::scheduler"));
        assert_eq!(e1.message.as_deref(), Some("source failed"));
        assert!(e1.raw_json.is_some());
        assert_ne!(e1.at_ms, 9999);

        let legacy = "2026-12-23T19:04:12.304Z  INFO beachcomber::daemon: listening on /tmp/sock";
        let e2 = parse_log_line(legacy, None, 9999);
        assert_eq!(e2.kind, EntryKind::Log);
        assert_eq!(e2.level, Some(LogLevel::Info));
        assert_eq!(e2.target.as_deref(), Some("beachcomber::daemon"));
        assert_eq!(e2.message.as_deref(), Some("listening on /tmp/sock"));
        assert_eq!(e2.at_ms, e1.at_ms);

        let raw = "thread 'main' panicked at src/main.rs:10:5:";
        let e3 = parse_log_line(raw, Some(e1.at_ms), 9999);
        assert_eq!(e3.kind, EntryKind::Log);
        assert_eq!(e3.at_ms, e1.at_ms);
        assert_eq!(e3.message.as_deref(), Some(raw));
        assert!(e3.raw_json.is_none());
    }

    #[test]
    fn rfc3339_timestamp_parser_handles_epoch_and_offsets() {
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:01.25Z"), Some(1_250));
        assert_eq!(parse_rfc3339_ms("1970-01-01T01:00:00+01:00"), Some(0));
        assert_eq!(
            parse_rfc3339_ms("2026-12-23T19:04:12.304999Z"),
            parse_rfc3339_ms("2026-12-23T19:04:12.304Z")
        );
        assert_eq!(parse_rfc3339_ms("not-a-timestamp"), None);
    }

    #[test]
    fn raw_line_falls_back_to_recv_ts_when_no_prev_ts() {
        let e = parse_log_line("stack backtrace:", None, 42_000);
        assert_eq!(e.at_ms, 42_000);
        assert_eq!(e.level, None);
        assert_eq!(e.message.as_deref(), Some("stack backtrace:"));
    }
}

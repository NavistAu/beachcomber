//! History queries and time-series aggregation filters: `_.history(...)`,
//! `values`, `avg`, `delta`, and `rate(per='1h')`.

use super::{UNDEFINED, arguments, is_absent, whole};
use crate::engine::{EngineCtx, ctx, op_error};
use crate::library::host::HistoryQuery;
use minijinja::value::{Kwargs, Rest, Serde, Value as MjValue, ValueKind};
use minijinja::{Environment, Error};
use std::str::FromStr;

pub(super) fn add_history(env: &mut Environment<'_>) {
    env.add_function(
        "history",
        |args: Rest<MjValue>, kwargs: Kwargs| -> Result<MjValue, Error> {
            history(&ctx(), &args, &kwargs)
        },
    );
}

pub(super) fn add_values(env: &mut Environment<'_>) {
    env.add_filter("values", values);
}

pub(super) fn add_avg(env: &mut Environment<'_>) {
    env.add_filter("avg", avg);
}

pub(super) fn add_delta(env: &mut Environment<'_>) {
    env.add_filter("delta", delta);
}

pub(super) fn add_rate(env: &mut Environment<'_>) {
    env.add_filter(
        "rate",
        |value: MjValue, args: Rest<MjValue>, kwargs: Kwargs| -> Result<MjValue, Error> {
            rate(value, &args, &kwargs)
        },
    );
}

/// Parse a duration string with units `y`, `w`, `d`, `h`, `m`, `s`, `ms`
/// (largest first, each at most once) or a bare integer number of seconds,
/// returning milliseconds.
pub fn parse_duration_ms(s: &str) -> Result<u64, String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err("invalid duration ``: expected units y, w, d, h, m, s, ms".into());
    }
    if let Ok(secs) = trimmed.parse::<u64>() {
        return secs
            .checked_mul(1_000)
            .ok_or_else(|| format!("duration `{trimmed}` overflows"));
    }
    const UNITS: [(&str, u64); 7] = [
        ("y", 365 * 86_400_000),
        ("w", 7 * 86_400_000),
        ("d", 86_400_000),
        ("h", 3_600_000),
        ("m", 60_000),
        ("s", 1_000),
        ("ms", 1),
    ];
    let err = || format!("invalid duration `{trimmed}`: expected units y, w, d, h, m, s, ms");
    let mut rest = trimmed;
    let mut total_ms: u64 = 0;
    let mut next_unit = 0;
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        if digits == 0 {
            return Err(err());
        }
        let n: u64 = rest[..digits].parse().map_err(|_| err())?;
        rest = &rest[digits..];
        // Match longest unit first so `ms` is not read as `m` + `s`.
        let Some((i, (unit, scale))) = UNITS
            .iter()
            .enumerate()
            .skip(next_unit)
            .filter(|(_, (u, _))| rest.starts_with(u))
            .max_by_key(|(_, (u, _))| u.len())
        else {
            return Err(err());
        };
        rest = &rest[unit.len()..];
        let added = n.checked_mul(*scale).ok_or_else(err)?;
        total_ms = total_ms.checked_add(added).ok_or_else(err)?;
        next_unit = i + 1;
    }
    Ok(total_ms)
}

/// Parse a CLI `--since` / `--until` bound string into Unix milliseconds:
/// - a bare non-negative integer: Unix epoch milliseconds if `>= 100_000_000_000`
///   (12+ digits), otherwise Unix epoch seconds (`* 1000`),
/// - a duration with units (`y`, `w`, `d`, `h`, `m`, `s`, `ms`, e.g. `1h`, `30m`, `7d`)
///   relative to `now_ms`, or
/// - an ISO-8601 timestamp (`2026-01-01T00:00:00Z`).
pub fn parse_bound_arg_ms(s: &str, now_ms: u64) -> Result<u64, String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err("empty time bound: expected a duration (e.g. 1h, 7d), ISO-8601 timestamp, or Unix epoch s/ms".into());
    }
    if let Ok(n) = trimmed.parse::<u64>() {
        if n >= 100_000_000_000 {
            return Ok(n);
        }
        return n
            .checked_mul(1_000)
            .ok_or_else(|| format!("timestamp `{trimmed}` overflows"));
    }
    if let Ok(dur_ms) = parse_duration_ms(trimmed) {
        return Ok(now_ms.saturating_sub(dur_ms));
    }
    if let Ok(ts) = jiff::Timestamp::from_str(trimmed) {
        let ms = ts.as_millisecond();
        return u64::try_from(ms)
            .map_err(|_| format!("timestamp `{trimmed}` is before Unix epoch"));
    }
    Err(format!(
        "invalid time bound `{trimmed}`: expected a duration (e.g. 1h, 30m, 7d), ISO-8601 timestamp, or Unix epoch s/ms"
    ))
}

/// Format a Unix millisecond timestamp as an RFC-3339 / ISO-8601 UTC string.
pub fn format_timestamp_ms(at_ms: u64) -> String {
    i64::try_from(at_ms)
        .ok()
        .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())
        .map(|ts| ts.to_string())
        .unwrap_or_else(|| at_ms.to_string())
}

/// Parse a `since` or `until` bound into Unix milliseconds:
/// - a duration string (`'1h'`, `'30m'`, `'7d'`, ...) relative to `now_ms`,
/// - an ISO-8601 timestamp string (`'2026-01-01T00:00:00Z'`), or
/// - a non-negative integer timestamp in Unix milliseconds.
fn parse_bound_ms(name: &str, now_ms: u64, value: &MjValue) -> Result<u64, Error> {
    if let Some(s) = value.as_str() {
        if let Ok(dur_ms) = parse_duration_ms(s) {
            return Ok(now_ms.saturating_sub(dur_ms));
        }
        if let Ok(ts) = jiff::Timestamp::from_str(s.trim()) {
            let ms = ts.as_millisecond();
            return u64::try_from(ms).map_err(|_| {
                op_error(format!("history(): {name} timestamp `{s}` is before epoch"))
            });
        }
        return Err(op_error(format!(
            "history(): invalid {name} `{s}`: expected a duration or ISO-8601 timestamp"
        )));
    }
    if value.kind() == ValueKind::Number {
        let n = whole("history", name, value)?;
        return u64::try_from(n)
            .map_err(|_| op_error(format!("history(): {name} must be a non-negative integer")));
    }
    Err(op_error(format!(
        "history(): {name} must be a duration, ISO-8601 timestamp, or unix ms"
    )))
}

/// `_.history(key, limit=50, since=none, until=none, store=none, layer=none)`:
/// returns a newest-first list of `{at, value}` dicts from the active [`Host`].
fn history(ctx: &EngineCtx, args: &[MjValue], kwargs: &Kwargs) -> Result<MjValue, Error> {
    let [key, limit, since, until, store, layer] = arguments(
        "history",
        args,
        kwargs,
        ["key", "limit", "since", "until", "store", "layer"],
    )?;

    let Some(key_val) = key else {
        return Err(op_error("history(): takes a key"));
    };
    if is_absent(&key_val) {
        return Ok(UNDEFINED);
    }
    let key = key_val
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| op_error("history(): key must be a non-empty string"))?
        .to_string();

    let limit = match limit.filter(|v| !is_absent(v)) {
        None => Some(50),
        Some(v) => {
            let n = whole("history", "limit", &v)?;
            let n = u64::try_from(n)
                .map_err(|_| op_error("history(): limit must be a non-negative integer"))?;
            Some(n)
        }
    };

    let now_ms = ctx.now_millis() as u64;
    let since_ms = match since.filter(|v| !is_absent(v)) {
        None => None,
        Some(v) => Some(parse_bound_ms("since", now_ms, &v)?),
    };
    let until_ms = match until.filter(|v| !is_absent(v)) {
        None => None,
        Some(v) => Some(parse_bound_ms("until", now_ms, &v)?),
    };

    let store = match store.filter(|v| !is_absent(v)) {
        None => None,
        Some(v) => Some(
            v.as_str()
                .ok_or_else(|| op_error("history(): store must be a string"))?
                .to_string(),
        ),
    };
    let layer = match layer.filter(|v| !is_absent(v)) {
        None => None,
        Some(v) => Some(
            v.as_str()
                .ok_or_else(|| op_error("history(): layer must be a string"))?
                .to_string(),
        ),
    };

    let query = HistoryQuery {
        key,
        path: ctx.cwd.as_ref().map(|p| p.to_string_lossy().into_owned()),
        layer,
        store,
        limit,
        since_ms,
        until_ms,
    };

    let entries = match &ctx.host {
        Some(host) => host
            .history(&query)
            .map_err(|e| op_error(format!("history(): {e}")))?,
        None => Vec::new(),
    };

    let list: Vec<MjValue> = entries
        .into_iter()
        .map(|entry| {
            MjValue::from_pairs([
                ("at", MjValue::from(entry.at)),
                ("value", MjValue::from(Serde(entry.value))),
            ])
        })
        .collect();
    Ok(MjValue::from(list))
}

fn ensure_list(name: &str, value: &MjValue) -> Result<(), Error> {
    if matches!(value.kind(), ValueKind::Seq | ValueKind::Iterable) {
        Ok(())
    } else {
        Err(op_error(format!("{name}(): expected a list")))
    }
}

/// Extract the value from either a `{at, value}` dict or a bare item.
fn extract_value(item: &MjValue) -> MjValue {
    if item.kind() == ValueKind::Map
        && let Ok(v) = item.get_attr("value")
        && !v.is_undefined()
    {
        return v;
    }
    item.clone()
}

/// Extract a finite `f64` from a MiniJinja numeric value.
fn as_f64(v: &MjValue) -> Option<f64> {
    if v.kind() != ValueKind::Number {
        return None;
    }
    f64::try_from(v.clone()).ok().filter(|n| n.is_finite())
}

/// Extract `(at_ms, numeric_value)` from a `{at, value}` dict.
fn extract_timestamped_number(item: &MjValue) -> Option<(u64, f64)> {
    if item.kind() != ValueKind::Map {
        return None;
    }
    let at_val = item.get_attr("at").ok()?;
    let val = item.get_attr("value").ok()?;
    let at = at_val.as_i64().and_then(|n| u64::try_from(n).ok())?;
    let num = as_f64(&val)?;
    Some((at, num))
}

/// `series | values`: extract `.value` from `{at, value}` dicts, or pass plain
/// elements through unchanged.
fn values(value: MjValue) -> Result<MjValue, Error> {
    if is_absent(&value) {
        return Ok(UNDEFINED);
    }
    ensure_list("values", &value)?;
    let mut out = Vec::new();
    for item in value.try_iter()? {
        out.push(extract_value(&item));
    }
    Ok(MjValue::from(out))
}

/// `series | avg`: arithmetic mean of numeric samples (`Undefined` on empty).
fn avg(value: MjValue) -> Result<MjValue, Error> {
    if is_absent(&value) {
        return Ok(UNDEFINED);
    }
    ensure_list("avg", &value)?;
    let mut sum = 0.0;
    let mut count: usize = 0;
    for item in value.try_iter()? {
        let extracted = extract_value(&item);
        if let Some(n) = as_f64(&extracted) {
            sum += n;
            count += 1;
        }
    }
    if count == 0 {
        return Ok(UNDEFINED);
    }
    Ok(MjValue::from(sum / count as f64))
}

/// `series | delta`: `newest - oldest` (`Undefined` if fewer than 2 numeric samples).
///
/// For `{at, value}` dicts, `newest` is the sample with the largest `at` and
/// `oldest` is the sample with the smallest `at`. For plain numbers (matching
/// newest-first `_.history() | values`), `first - last`.
fn delta(value: MjValue) -> Result<MjValue, Error> {
    if is_absent(&value) {
        return Ok(UNDEFINED);
    }
    ensure_list("delta", &value)?;
    let mut timestamped: Vec<(u64, f64)> = Vec::new();
    let mut plain: Vec<f64> = Vec::new();
    for item in value.try_iter()? {
        if let Some(sample) = extract_timestamped_number(&item) {
            timestamped.push(sample);
        } else {
            let extracted = extract_value(&item);
            if let Some(n) = as_f64(&extracted) {
                plain.push(n);
            }
        }
    }
    if timestamped.len() >= 2 {
        let newest = timestamped
            .iter()
            .copied()
            .reduce(|acc, cur| if cur.0 > acc.0 { cur } else { acc })
            .unwrap();
        let oldest = timestamped
            .iter()
            .copied()
            .reduce(|acc, cur| if cur.0 <= acc.0 { cur } else { acc })
            .unwrap();
        return Ok(MjValue::from(newest.1 - oldest.1));
    }
    if plain.len() >= 2 {
        return Ok(MjValue::from(plain[0] - plain[plain.len() - 1]));
    }
    Ok(UNDEFINED)
}

/// `series | rate(per='1h')`: `(newest - oldest) / elapsed_in_unit`
/// (`Undefined` if `< 2` timestamped numeric samples or `elapsed == 0`).
fn rate(value: MjValue, args: &[MjValue], kwargs: &Kwargs) -> Result<MjValue, Error> {
    let [per] = arguments("rate", args, kwargs, ["per"])?;
    let unit_ms = match per.filter(|v| !is_absent(v)) {
        None => 3_600_000u64,
        Some(v) => {
            let ms = if let Some(s) = v.as_str() {
                parse_duration_ms(s).map_err(|e| op_error(format!("rate(): {e}")))?
            } else if v.kind() == ValueKind::Number {
                let n = whole("rate", "per", &v)?;
                let secs = u64::try_from(n)
                    .map_err(|_| op_error("rate(): per must be a positive duration"))?;
                secs.checked_mul(1_000)
                    .ok_or_else(|| op_error("rate(): per duration overflows"))?
            } else {
                return Err(op_error("rate(): per must be a duration string like '1h'"));
            };
            if ms == 0 {
                return Err(op_error("rate(): per must be a positive duration"));
            }
            ms
        }
    };

    if is_absent(&value) {
        return Ok(UNDEFINED);
    }
    ensure_list("rate", &value)?;

    let mut timestamped: Vec<(u64, f64)> = Vec::new();
    for item in value.try_iter()? {
        if let Some(sample) = extract_timestamped_number(&item) {
            timestamped.push(sample);
        }
    }
    if timestamped.len() < 2 {
        return Ok(UNDEFINED);
    }
    let newest = timestamped
        .iter()
        .copied()
        .reduce(|acc, cur| if cur.0 > acc.0 { cur } else { acc })
        .unwrap();
    let oldest = timestamped
        .iter()
        .copied()
        .reduce(|acc, cur| if cur.0 <= acc.0 { cur } else { acc })
        .unwrap();
    let elapsed_ms = newest.0.saturating_sub(oldest.0);
    if elapsed_ms == 0 {
        return Ok(UNDEFINED);
    }
    let elapsed_in_unit = elapsed_ms as f64 / unit_ms as f64;
    Ok(MjValue::from((newest.1 - oldest.1) / elapsed_in_unit))
}

#[cfg(test)]
mod tests {
    use crate::library::host::{HistoryQuery, Host};
    use crate::library::testing::{ctx_with, eval, eval_in, eval_json};
    use crate::protocol::HistoryEntry;
    use serde_json::json;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, UNIX_EPOCH};

    struct RecordingHost {
        queries: Mutex<Vec<HistoryQuery>>,
        entries: Vec<HistoryEntry>,
    }

    impl Host for RecordingHost {
        fn history(&self, query: &HistoryQuery) -> Result<Vec<HistoryEntry>, String> {
            self.queries.lock().unwrap().push(query.clone());
            Ok(self.entries.clone())
        }
    }

    #[test]
    fn values_avg_delta_rate_work_on_history_records_and_plain_numbers() {
        // History records (newest-first)
        let records =
            "[{'at': 7200000, 'value': 80}, {'at': 3600000, 'value': 90}, {'at': 0, 'value': 100}]";
        assert_eq!(eval_json(&format!("{records} | values")), "[80,90,100]");
        assert_eq!(eval(&format!("{records} | avg")).unwrap(), "90.0");
        assert_eq!(eval(&format!("{records} | delta")).unwrap(), "-20.0");
        assert_eq!(
            eval(&format!("{records} | rate(per='1h')")).unwrap(),
            "-10.0"
        );

        // Plain numbers
        assert_eq!(eval_json("[10, 20, 30] | values"), "[10,20,30]");
        assert_eq!(eval("[10, 20, 30] | avg").unwrap(), "20.0");
        assert_eq!(eval("[80, 90, 100] | delta").unwrap(), "-20.0");
        assert_eq!(eval("[80, 90, 100] | rate is undefined").unwrap(), "True");

        // Empty / absent
        assert_eq!(eval("[] | avg is undefined").unwrap(), "True");
        assert_eq!(eval("[] | delta is undefined").unwrap(), "True");
        assert_eq!(eval("none | values is undefined").unwrap(), "True");
        assert_eq!(eval("none | avg is undefined").unwrap(), "True");
        assert_eq!(eval("none | delta is undefined").unwrap(), "True");
        assert_eq!(eval("none | rate is undefined").unwrap(), "True");
    }

    #[test]
    fn rate_computes_percent_per_hour_and_returns_undefined_for_single_point() {
        // 100 -> 80 over 2 hours = -10.0 per hour, -5.0 per 30m
        let two_hours = "[{'at': 7200000, 'value': 80}, {'at': 0, 'value': 100}]";
        assert_eq!(eval(&format!("{two_hours} | rate")).unwrap(), "-10.0");
        assert_eq!(
            eval(&format!("{two_hours} | rate(per='30m')")).unwrap(),
            "-5.0"
        );

        // Single point -> undefined
        assert_eq!(
            eval("[{'at': 1000, 'value': 50}] | rate is undefined").unwrap(),
            "True"
        );
        // Zero elapsed -> undefined
        assert_eq!(
            eval("[{'at': 1000, 'value': 80}, {'at': 1000, 'value': 100}] | rate is undefined")
                .unwrap(),
            "True"
        );
        // Single point delta -> undefined
        assert_eq!(
            eval("[{'at': 1000, 'value': 50}] | delta is undefined").unwrap(),
            "True"
        );
    }

    #[test]
    fn history_function_parses_relative_since_duration_and_calls_host() {
        let host = Arc::new(RecordingHost {
            queries: Mutex::new(Vec::new()),
            entries: vec![
                HistoryEntry {
                    at: 10_000_000,
                    value: json!(80),
                },
                HistoryEntry {
                    at: 6_400_000,
                    value: json!(90),
                },
            ],
        });
        let mut ctx = ctx_with(&[], Some(std::path::Path::new("/repo")));
        {
            let c = Arc::get_mut(&mut ctx).unwrap();
            c.now = UNIX_EPOCH + Duration::from_millis(10_000_000);
            c.host = Some(host.clone());
        }

        let out = eval_in(
            ctx,
            "_.history('battery.percent', limit=10, since='1h', store='history', layer='source') | rate",
        )
        .unwrap();
        assert_eq!(out, "-10.0");

        let queries = host.queries.lock().unwrap();
        assert_eq!(queries.len(), 1);
        assert_eq!(
            queries[0],
            HistoryQuery {
                key: "battery.percent".into(),
                path: Some("/repo".into()),
                layer: Some("source".into()),
                store: Some("history".into()),
                limit: Some(10),
                since_ms: Some(10_000_000 - 3_600_000),
                until_ms: None,
            }
        );
    }
}

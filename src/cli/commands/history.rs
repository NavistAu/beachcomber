//! Handler for the `history` subcommand.

use crate::cli::exit::Outcome;
use crate::cli::output_format::{Format, Preset};
use crate::cli::style::Style;
use libbeachcomber::library::history::{format_timestamp_ms, parse_bound_arg_ms};
use libbeachcomber::{CombError, HistoryEntry, HistoryOptions};

pub struct HistoryArgs<'a> {
    pub key: &'a str,
    pub path: Option<&'a str>,
    pub layer: Option<&'a str>,
    pub store: Option<&'a str>,
    pub limit: Option<u64>,
    pub since: Option<&'a str>,
    pub until: Option<&'a str>,
    pub format: &'a Format,
    pub style: Style,
}

pub fn run_history(daemon: &crate::cli::connect::Daemon<'_>, args: &HistoryArgs<'_>) -> Outcome {
    let now_ms = crate::persist::now_ms();
    let since_ms = match args.since {
        Some(raw) => match parse_bound_arg_ms(raw, now_ms) {
            Ok(ms) => Some(ms),
            Err(e) => {
                crate::cli::report::error("--since", e);
                return Outcome::Error;
            }
        },
        None => None,
    };
    let until_ms = match args.until {
        Some(raw) => match parse_bound_arg_ms(raw, now_ms) {
            Ok(ms) => Some(ms),
            Err(e) => {
                crate::cli::report::error("--until", e);
                return Outcome::Error;
            }
        },
        None => None,
    };

    let socket_path = match crate::cli::connect::connect(daemon) {
        Ok(socket) => socket,
        Err(outcome) => return outcome,
    };
    let client = crate::client::Client::new(socket_path);
    let mut session = match client.connect() {
        Ok(session) => session,
        Err(e) => {
            crate::cli::report::daemon_unreachable(e);
            return Outcome::Error;
        }
    };

    let opts = HistoryOptions {
        path: args.path,
        layer: args.layer,
        store: args.store,
        limit: args.limit,
        since_ms,
        until_ms,
    };
    let entries = match session.history(args.key, &opts) {
        Ok(entries) => entries,
        Err(CombError::ServerError(msg)) => {
            crate::cli::report::error(args.key, msg);
            return Outcome::Error;
        }
        Err(e) => {
            crate::cli::report::daemon_unreachable(e);
            return Outcome::Error;
        }
    };

    let out = format_entries(&entries, args.format, args.style, now_ms);
    print!("{out}");
    Outcome::Done
}

fn format_entries(entries: &[HistoryEntry], format: &Format, style: Style, now_ms: u64) -> String {
    match format.preset().unwrap_or(Preset::Human) {
        Preset::Json => {
            let mut s = serde_json::to_string(entries).unwrap_or_else(|_| "[]".to_string());
            s.push('\n');
            s
        }
        Preset::Csv => render_delimited(entries, ',', false),
        Preset::CsvHeader => render_delimited(entries, ',', true),
        Preset::Tsv => render_delimited(entries, '\t', false),
        Preset::TsvHeader => render_delimited(entries, '\t', true),
        Preset::Human => render_table(entries, style.color, now_ms),
        Preset::Table | Preset::Text | Preset::Sh => render_table(entries, false, now_ms),
    }
}

fn render_delimited(entries: &[HistoryEntry], sep: char, header: bool) -> String {
    let mut out = String::new();
    if header {
        out.push_str("at");
        out.push(sep);
        out.push_str("value\n");
    }
    for entry in entries {
        let val = libbeachcomber::render::csv_cell(Some(&entry.value));
        let escaped = if sep == ',' {
            escape_csv(&val)
        } else {
            val.replace(['\t', '\n', '\r'], " ")
        };
        out.push_str(&format!("{}{sep}{escaped}\n", entry.at));
    }
    out
}

fn escape_csv(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn format_age_compact(age_ms: u64) -> String {
    let secs = age_ms / 1_000;
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3_600 {
        format!("{}m", secs / 60)
    } else if secs < 86_400 {
        format!("{}h", secs / 3_600)
    } else {
        format!("{}d", secs / 86_400)
    }
}

fn render_table(entries: &[HistoryEntry], color: bool, now_ms: u64) -> String {
    if entries.is_empty() {
        return String::new();
    }
    let rows: Vec<(String, String, String)> = entries
        .iter()
        .map(|e| {
            let at = format_timestamp_ms(e.at);
            let age = format_age_compact(now_ms.saturating_sub(e.at));
            let val = libbeachcomber::render::csv_cell(Some(&e.value));
            (at, age, val)
        })
        .collect();

    let at_w = rows.iter().map(|r| r.0.len()).max().unwrap_or(0).max(2);
    let age_w = rows.iter().map(|r| r.1.len()).max().unwrap_or(0).max(3);

    let mut out = String::new();
    let header = format!("{:<at_w$}  {:>age_w$}  VALUE", "AT", "AGE");
    if color {
        out.push_str(&format!("\x1b[2m{header}\x1b[0m\n"));
    } else {
        out.push_str(&header);
        out.push('\n');
    }
    for (at, age, val) in rows {
        out.push_str(&format!("{at:<at_w$}  {age:>age_w$}  {val}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_entries() -> Vec<HistoryEntry> {
        vec![
            HistoryEntry {
                at: 1_700_000_060_000,
                value: json!(30),
            },
            HistoryEntry {
                at: 1_700_000_000_000,
                value: json!("hello, world"),
            },
        ]
    }

    #[test]
    fn formats_json_csv_tsv_and_table() {
        let entries = sample_entries();
        let now_ms = 1_700_000_120_000;
        let plain = Style {
            color: false,
            ascii: false,
        };

        let json_out = format_entries(&entries, &Format::Preset(Preset::Json), plain, now_ms);
        let parsed: serde_json::Value = serde_json::from_str(&json_out).unwrap();
        assert_eq!(parsed[0]["value"], json!(30));
        assert_eq!(parsed[1]["value"], json!("hello, world"));

        let csv_out = format_entries(&entries, &Format::Preset(Preset::CsvHeader), plain, now_ms);
        assert_eq!(
            csv_out,
            "at,value\n1700000060000,30\n1700000000000,\"hello, world\"\n"
        );

        let tsv_out = format_entries(&entries, &Format::Preset(Preset::TsvHeader), plain, now_ms);
        assert_eq!(
            tsv_out,
            "at\tvalue\n1700000060000\t30\n1700000000000\thello, world\n"
        );

        let table_out = format_entries(&entries, &Format::Preset(Preset::Table), plain, now_ms);
        assert!(table_out.starts_with("AT"));
        assert!(table_out.contains("1m"));
        assert!(table_out.contains("2m"));
        assert!(table_out.contains("30"));
        assert!(table_out.contains("hello, world"));
    }
}

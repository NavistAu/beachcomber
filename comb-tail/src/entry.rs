//! Unified chronological timeline entry model and `DaemonEvent` flattening.

use clap::ValueEnum;
use libbeachcomber::protocol::{DaemonEvent, EventKind};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

fn is_false(b: &bool) -> bool {
    !*b
}

/// Log severity level, ordered from least to most severe (`Trace < Debug < Info < Warn < Error`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ValueEnum,
)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

impl LogLevel {
    pub const fn as_str(self) -> &'static str {
        match self {
            LogLevel::Trace => "trace",
            LogLevel::Debug => "debug",
            LogLevel::Info => "info",
            LogLevel::Warn => "warn",
            LogLevel::Error => "error",
        }
    }
}

impl fmt::Display for LogLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for LogLevel {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "trace" => Ok(LogLevel::Trace),
            "debug" => Ok(LogLevel::Debug),
            "info" => Ok(LogLevel::Info),
            "warn" | "warning" => Ok(LogLevel::Warn),
            "error" | "err" | "fatal" => Ok(LogLevel::Error),
            other => Err(format!(
                "invalid log level `{other}`: expected trace, debug, info, warn, or error"
            )),
        }
    }
}

/// Kind of entry in the unified `comb-tail` timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    Log,
    Write,
    Stats,
    Lifecycle,
    Reload,
    Status,
}

impl EntryKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            EntryKind::Log => "log",
            EntryKind::Write => "write",
            EntryKind::Stats => "stats",
            EntryKind::Lifecycle => "lifecycle",
            EntryKind::Reload => "reload",
            EntryKind::Status => "status",
        }
    }
}

impl fmt::Display for EntryKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for EntryKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "log" | "logs" => Ok(EntryKind::Log),
            "write" | "writes" => Ok(EntryKind::Write),
            "stats" | "stat" => Ok(EntryKind::Stats),
            "lifecycle" | "life" => Ok(EntryKind::Lifecycle),
            "reload" => Ok(EntryKind::Reload),
            "status" => Ok(EntryKind::Status),
            other => Err(format!(
                "invalid entry kind `{other}`: expected log, write, stats, lifecycle, reload, or status"
            )),
        }
    }
}

/// One normalized row in the unified chronological timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailEntry {
    pub at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<u64>,
    pub kind: EntryKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<LogLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facet: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_json: Option<serde_json::Value>,
}

impl TailEntry {
    /// Construct a synthetic timeline status marker (e.g. `[gap: ...]`, `[reconnected]`).
    pub fn status(at_ms: u64, message: impl Into<String>) -> Self {
        Self {
            at_ms,
            generation: None,
            kind: EntryKind::Status,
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
            message: Some(message.into()),
            raw_json: None,
        }
    }
}

/// Flatten a [`DaemonEvent`] into zero or more [`TailEntry`] rows (1:1 per [`FieldChange`]).
pub fn flatten_event(event: &DaemonEvent, recv_ts: u64) -> Vec<TailEntry> {
    let at_ms = event.at_ms.unwrap_or(recv_ts);
    match event.kind {
        EventKind::Connected | EventKind::ReplayDone | EventKind::Resync => Vec::new(),
        EventKind::Write => {
            if let Some(changes) = &event.changes
                && !changes.is_empty()
            {
                return changes
                    .iter()
                    .map(|change| TailEntry {
                        at_ms,
                        generation: Some(event.generation),
                        kind: EntryKind::Write,
                        level: None,
                        provider: event.provider.clone(),
                        facet: change.facet.clone(),
                        source: change.source.clone(),
                        field: Some(change.field.clone()),
                        path: event.path.clone(),
                        target: None,
                        old: change.old.clone(),
                        new: change.new.clone(),
                        truncated: change.truncated,
                        message: None,
                        raw_json: None,
                    })
                    .collect();
            }
            // Coarse Write event (e.g. older daemon without `changes`).
            vec![TailEntry {
                at_ms,
                generation: Some(event.generation),
                kind: EntryKind::Write,
                level: None,
                provider: event.provider.clone(),
                facet: None,
                source: None,
                field: None,
                path: event.path.clone(),
                target: None,
                old: None,
                new: None,
                truncated: false,
                message: event.summary.clone(),
                raw_json: None,
            }]
        }
        EventKind::Stats => vec![TailEntry {
            at_ms,
            generation: Some(event.generation),
            kind: EntryKind::Stats,
            level: None,
            provider: event.provider.clone(),
            facet: None,
            source: None,
            field: None,
            path: event.path.clone(),
            target: None,
            old: None,
            new: None,
            truncated: false,
            message: event.summary.clone(),
            raw_json: None,
        }],
        EventKind::Lifecycle => vec![TailEntry {
            at_ms,
            generation: Some(event.generation),
            kind: EntryKind::Lifecycle,
            level: None,
            provider: event.provider.clone(),
            facet: None,
            source: None,
            field: None,
            path: event.path.clone(),
            target: None,
            old: None,
            new: None,
            truncated: false,
            message: event.summary.clone(),
            raw_json: None,
        }],
        EventKind::Reload => vec![TailEntry {
            at_ms,
            generation: Some(event.generation),
            kind: EntryKind::Reload,
            level: None,
            provider: event.provider.clone(),
            facet: None,
            source: None,
            field: None,
            path: event.path.clone(),
            target: None,
            old: None,
            new: None,
            truncated: false,
            message: event
                .summary
                .clone()
                .or_else(|| Some("config reloaded".to_string())),
            raw_json: None,
        }],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libbeachcomber::protocol::FieldChange;
    use serde_json::json;

    #[test]
    fn flatten_event_expands_multi_field_write_preserving_generation() {
        let event = DaemonEvent {
            generation: 42,
            kind: EventKind::Write,
            provider: Some("myapp".into()),
            path: Some("/Users/me/proj".into()),
            at_ms: Some(1_700_000_000_123),
            daemon_id: None,
            watermark: None,
            oldest_retained_gen: None,
            changes: Some(vec![
                FieldChange {
                    field: "step".into(),
                    facet: Some(":comb:put".into()),
                    source: Some("put".into()),
                    old: Some(json!("idle")),
                    new: Some(json!("syncing")),
                    truncated: false,
                },
                FieldChange {
                    field: "count".into(),
                    facet: Some(":comb:put".into()),
                    source: Some("put".into()),
                    old: None,
                    new: Some(json!(1)),
                    truncated: false,
                },
                FieldChange {
                    field: "done".into(),
                    facet: Some(":comb:put:persist".into()),
                    source: Some("persist".into()),
                    old: Some(json!(true)),
                    new: None,
                    truncated: true,
                },
            ]),
            summary: None,
        };

        let entries = flatten_event(&event, 9_999_999);
        assert_eq!(entries.len(), 3);
        for e in &entries {
            assert_eq!(e.generation, Some(42));
            assert_eq!(e.at_ms, 1_700_000_000_123);
            assert_eq!(e.kind, EntryKind::Write);
            assert_eq!(e.provider.as_deref(), Some("myapp"));
            assert_eq!(e.path.as_deref(), Some("/Users/me/proj"));
        }
        assert_eq!(entries[0].field.as_deref(), Some("step"));
        assert_eq!(entries[0].facet.as_deref(), Some(":comb:put"));
        assert_eq!(entries[0].old, Some(json!("idle")));
        assert_eq!(entries[0].new, Some(json!("syncing")));
        assert_eq!(entries[1].field.as_deref(), Some("count"));
        assert_eq!(entries[1].old, None);
        assert_eq!(entries[1].new, Some(json!(1)));
        assert_eq!(entries[2].field.as_deref(), Some("done"));
        assert_eq!(entries[2].facet.as_deref(), Some(":comb:put:persist"));
        assert!(entries[2].truncated);
    }

    #[test]
    fn flatten_event_handles_coarse_write_and_control_frames() {
        let coarse = DaemonEvent {
            generation: 7,
            kind: EventKind::Write,
            provider: Some("git".into()),
            path: Some("/repo".into()),
            at_ms: None,
            daemon_id: None,
            watermark: None,
            oldest_retained_gen: None,
            changes: None,
            summary: None,
        };
        let rows = flatten_event(&coarse, 5_555);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].at_ms, 5_555);
        assert_eq!(rows[0].field, None);
        assert_eq!(rows[0].provider.as_deref(), Some("git"));

        for kind in [
            EventKind::Connected,
            EventKind::ReplayDone,
            EventKind::Resync,
        ] {
            let ctrl = DaemonEvent {
                kind,
                ..coarse.clone()
            };
            assert!(flatten_event(&ctrl, 5_555).is_empty());
        }
    }
}

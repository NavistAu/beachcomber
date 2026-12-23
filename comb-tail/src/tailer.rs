//! Backward 64 KiB chunk scan and live `daemon.log` tailer (`notify` + poll fallback).

use crate::entry::TailEntry;
use crate::filter::FilterSet;
use crate::log_parse::parse_log_line_with_ts;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::borrow::Cow;
use std::fs::{self, File, Metadata};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::mpsc;

/// Chunk size used for backward log scanning (64 KiB).
pub const SCAN_CHUNK_SIZE: usize = 64 * 1024;

/// Cursor representing the exact byte handoff between backfill and live tailing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LogCursor {
    pub inode: Option<u64>,
    pub offset: u64,
}

/// Result of a backward log backfill scan.
#[derive(Debug, Clone, Default)]
pub struct BackfillResult {
    pub entries: Vec<TailEntry>,
    pub cursor: LogCursor,
    pub last_ts: Option<u64>,
    pub truncated_by_scan_cap: bool,
}

#[cfg(unix)]
fn file_inode(meta: &Metadata) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    Some(meta.ino())
}

#[cfg(not(unix))]
fn file_inode(_meta: &Metadata) -> Option<u64> {
    None
}

fn decode_line(bytes: &[u8]) -> Cow<'_, str> {
    std::str::from_utf8(bytes)
        .map(Cow::Borrowed)
        .unwrap_or_else(|_| String::from_utf8_lossy(bytes))
}

/// Scan `path` backward in 64 KiB chunks, returning up to `limit` newest matching log entries
/// in chronological (oldest-to-newest) order plus the exact [`LogCursor`] for live handoff.
///
/// Missing files are tolerated (returning empty entries and offset `0`). Incomplete trailing
/// lines (not yet terminated by `\n`) are excluded from backfill and left behind `cursor.offset`
/// so the live tailer buffers and emits them exactly once when completed.
pub fn backfill_log(
    path: &Path,
    limit: usize,
    max_scan_bytes: u64,
    filter: &FilterSet,
    recv_ts: u64,
) -> BackfillResult {
    let Ok(mut file) = File::open(path) else {
        return BackfillResult::default();
    };
    let Ok(meta) = file.metadata() else {
        return BackfillResult::default();
    };
    let inode = file_inode(&meta);
    let eof_offset = meta.len();
    if eof_offset == 0 {
        return BackfillResult {
            cursor: LogCursor { inode, offset: 0 },
            ..BackfillResult::default()
        };
    }

    let mut pos = eof_offset;
    let mut bytes_scanned = 0u64;
    let mut carry: Vec<u8> = Vec::new();
    let mut first_chunk = true;
    let mut handoff_offset: Option<u64> = None;
    let mut matched: Vec<TailEntry> = Vec::new();
    let mut pending_raw: Vec<TailEntry> = Vec::new();
    let mut last_ts: Option<u64> = None;
    let mut hit_since = false;
    let mut stopped = false;

    while pos > 0 && !stopped {
        if handoff_offset.is_some()
            && (limit == 0
                || bytes_scanned >= max_scan_bytes
                || (matched.len() >= limit && pending_raw.is_empty()))
        {
            break;
        }
        let remaining_cap = max_scan_bytes.saturating_sub(bytes_scanned);
        if remaining_cap == 0 {
            if handoff_offset.is_none() {
                // With a 0-byte scan cap, perform an O(1) trailing-newline check only if needed.
                handoff_offset = Some(eof_offset);
            }
            break;
        }

        let want = pos.min(SCAN_CHUNK_SIZE as u64).min(remaining_cap) as usize;
        let start = pos - want as u64;
        if file.seek(SeekFrom::Start(start)).is_err() {
            break;
        }
        let mut buf = read_chunk_truncated(&mut file, want);
        if buf.is_empty() {
            break;
        }
        let chunk_end = start + buf.len() as u64;
        bytes_scanned = bytes_scanned.saturating_add(buf.len() as u64);
        pos = start;

        if !carry.is_empty() {
            buf.extend_from_slice(&carry);
            carry.clear();
        }

        if handoff_offset.is_none() {
            if first_chunk && buf.ends_with(b"\n") {
                handoff_offset = Some(chunk_end);
            } else if let Some(last_nl) = buf.iter().rposition(|&b| b == b'\n') {
                handoff_offset = Some(start + last_nl as u64 + 1);
                buf.truncate(last_nl + 1);
            } else if start == 0 {
                // Entire file is a single incomplete line with no '\n'; defer to live tailer.
                handoff_offset = Some(0);
                buf.clear();
            } else {
                // Trailing incomplete line spans into an earlier chunk; keep scanning back.
                first_chunk = false;
                carry = buf;
                continue;
            }
            first_chunk = false;
        }

        if limit == 0 {
            break;
        }

        let complete_slice = if start > 0 {
            let Some(first_nl) = buf.iter().position(|&b| b == b'\n') else {
                // Whole chunk belongs to a single line spanning further back.
                carry = buf;
                continue;
            };
            carry.extend_from_slice(&buf[..first_nl]);
            &buf[first_nl + 1..]
        } else {
            &buf[..]
        };

        for raw_line in complete_slice.split(|&b| b == b'\n').rev() {
            let line_bytes = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
            if line_bytes.is_empty() {
                continue;
            }
            let text = decode_line(line_bytes);
            let (entry, explicit_ts) = parse_log_line_with_ts(&text, None, recv_ts);

            match explicit_ts {
                Some(ts) => {
                    if last_ts.is_none() {
                        last_ts = Some(ts);
                    }
                    if let Some(since_ms) = filter.since_ms
                        && ts < since_ms
                    {
                        pending_raw.clear();
                        hit_since = true;
                        stopped = true;
                        break;
                    }
                    // Pending raw lines appeared *after* this timestamped line in the file
                    // (so they are newer than `entry` and inherit `ts`).
                    for mut raw in pending_raw.drain(..) {
                        raw.at_ms = ts;
                        if matched.len() < limit && filter.matches(&raw) {
                            matched.push(raw);
                        }
                    }
                    if matched.len() < limit && filter.matches(&entry) {
                        matched.push(entry);
                    }
                    if matched.len() >= limit {
                        stopped = true;
                        break;
                    }
                }
                None => {
                    pending_raw.push(entry);
                }
            }
        }
    }

    if !hit_since && !pending_raw.is_empty() && matched.len() < limit {
        for mut raw in pending_raw.drain(..) {
            raw.at_ms = recv_ts;
            if matched.len() < limit && filter.matches(&raw) {
                matched.push(raw);
            }
        }
    }

    matched.reverse();
    let truncated_by_scan_cap =
        pos > 0 && bytes_scanned >= max_scan_bytes && matched.len() < limit && !hit_since;

    BackfillResult {
        entries: matched,
        cursor: LogCursor {
            inode,
            offset: handoff_offset.unwrap_or(eof_offset),
        },
        last_ts,
        truncated_by_scan_cap,
    }
}

fn read_chunk_truncated(file: &mut File, want: usize) -> Vec<u8> {
    let mut buf = vec![0u8; want];
    let n = read_exact_short(file, &mut buf);
    buf.truncate(n);
    buf
}

fn read_exact_short(file: &mut File, buf: &mut [u8]) -> usize {
    let mut filled = 0usize;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    buf.len().min(filled)
}

/// Live `daemon.log` tailer handling partial lines, split UTF-8, truncation, rename, and missing files.
pub struct LogTailer {
    path: PathBuf,
    file: Option<File>,
    inode: Option<u64>,
    offset: u64,
    partial: Vec<u8>,
    prev_ts: Option<u64>,
}

impl LogTailer {
    /// Open a live tailer resuming strictly from `cursor`.
    pub fn open(path: PathBuf, cursor: LogCursor, prev_ts: Option<u64>) -> Self {
        let mut tailer = Self {
            path,
            file: None,
            inode: None,
            offset: 0,
            partial: Vec::new(),
            prev_ts,
        };
        if let Ok(mut file) = File::open(&tailer.path)
            && let Ok(meta) = file.metadata()
        {
            let cur_ino = file_inode(&meta);
            let start_offset = if cursor.inode == cur_ino && meta.len() >= cursor.offset {
                cursor.offset
            } else {
                0
            };
            if file.seek(SeekFrom::Start(start_offset)).is_ok() {
                tailer.file = Some(file);
                tailer.inode = cur_ino;
                tailer.offset = start_offset;
            }
        }
        tailer
    }

    /// Poll for newly completed `\n`-terminated log lines, handling missing files,
    /// in-place truncation, and rename/recreate cleanly.
    pub fn poll(&mut self, recv_ts: u64) -> Vec<TailEntry> {
        let mut out = Vec::new();
        let path_meta = fs::metadata(&self.path).ok();

        match (self.file.is_some(), path_meta) {
            (false, None) => return out,
            (false, Some(meta)) => {
                self.reopen_from_start(file_inode(&meta));
            }
            (true, None) => {
                // Drain any final complete lines from the unlinked fd, then wait for recreation.
                self.drain_current(recv_ts, &mut out);
                self.file = None;
                self.inode = None;
                self.offset = 0;
                self.partial.clear();
                return out;
            }
            (true, Some(meta)) => {
                let cur_ino = file_inode(&meta);
                let cur_len = meta.len();
                if cur_ino != self.inode {
                    // File was renamed/replaced: drain remaining lines from old fd, then switch.
                    self.drain_current(recv_ts, &mut out);
                    self.reopen_from_start(cur_ino);
                } else if cur_len < self.offset {
                    // File was truncated in place (`: > daemon.log` / `set_len(0)`).
                    if let Some(file) = self.file.as_mut() {
                        let _ = file.seek(SeekFrom::Start(0));
                    }
                    self.offset = 0;
                    self.partial.clear();
                }
            }
        }

        self.drain_current(recv_ts, &mut out);
        out
    }

    fn reopen_from_start(&mut self, expected_ino: Option<u64>) {
        self.file = None;
        self.inode = None;
        self.offset = 0;
        self.partial.clear();
        if let Ok(file) = File::open(&self.path) {
            let ino = file.metadata().ok().and_then(|m| file_inode(&m));
            self.inode = ino.or(expected_ino);
            self.file = Some(file);
        }
    }

    fn drain_current(&mut self, recv_ts: u64, out: &mut Vec<TailEntry>) {
        let Some(file) = self.file.as_mut() else {
            return;
        };
        let mut chunk = [0u8; 8192];
        loop {
            match file.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    self.partial.extend_from_slice(&chunk[..n]);
                    self.offset = self.offset.saturating_add(n as u64);
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }

        while let Some(nl) = self.partial.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.partial.drain(..=nl).collect();
            let without_nl = line.strip_suffix(b"\n").unwrap_or(&line);
            let trimmed = without_nl.strip_suffix(b"\r").unwrap_or(without_nl);
            if trimmed.is_empty() {
                continue;
            }
            let text = decode_line(trimmed);
            let (entry, explicit_ts) = parse_log_line_with_ts(&text, self.prev_ts, recv_ts);
            if explicit_ts.is_some() {
                self.prev_ts = explicit_ts;
            }
            out.push(entry);
        }
    }
}

/// Spawn a non-recursive `notify` watcher on `path`'s parent directory, filtering
/// wakeups to events touching `path`'s filename. Returns `None` if watching fails
/// (caller falls back to periodic polling).
pub fn spawn_log_watcher(path: &Path) -> Option<(RecommendedWatcher, mpsc::Receiver<()>)> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if !parent.exists() {
        return None;
    }
    let target_name = path.file_name()?.to_os_string();
    let (tx, rx) = mpsc::sync_channel::<()>(1);

    let mut watcher = notify::recommended_watcher(move |res: Result<Event, notify::Error>| {
        let Ok(event) = res else {
            return;
        };
        if matches!(event.kind, EventKind::Access(_)) {
            return;
        }
        let relevant = event.paths.is_empty()
            || event
                .paths
                .iter()
                .any(|p| p.file_name() == Some(target_name.as_os_str()));
        if relevant {
            let _ = tx.try_send(());
        }
    })
    .ok()?;

    watcher.watch(parent, RecursiveMode::NonRecursive).ok()?;
    Some((watcher, rx))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::LogLevel;
    use std::fs::OpenOptions;
    use std::io::Write;

    #[test]
    fn backward_scan_handles_split_utf8_across_64k_chunk_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("daemon.log");
        let mut f = fs::File::create(&log_path).unwrap();

        let oldest = r#"{"timestamp":"2026-12-23T19:00:00.000Z","level":"INFO","fields":{"message":"oldest-🎉"},"target":"test"}"#;
        let boundary_line = r#"{"timestamp":"2026-12-23T19:00:01.000Z","level":"INFO","fields":{"message":"café 🦀 boundary"},"target":"test"}"#;
        let boundary_nl = format!("{boundary_line}\n");
        let emoji_start = boundary_nl.find("🦀").unwrap();
        // Place EOF - 64 KiB strictly inside the 4-byte emoji `🦀`.
        let after_mid_emoji = boundary_nl.len() - (emoji_start + 2);
        let needed_tail = SCAN_CHUNK_SIZE - after_mid_emoji;

        let min_json = r#"{"timestamp":"2026-12-23T19:00:02.000Z","level":"INFO","fields":{"message":""},"target":"test"}"#;
        let msg_pad = needed_tail
            .checked_sub(min_json.len() + 1)
            .expect("64 KiB tail must fit one filler JSONL line");
        let exact_tail = format!(
            r#"{{"timestamp":"2026-12-23T19:00:02.000Z","level":"INFO","fields":{{"message":"{}"}},"target":"test"}}"#,
            "z".repeat(msg_pad)
        ) + "\n";
        assert_eq!(exact_tail.len(), needed_tail);

        let full = format!("{oldest}\n{boundary_nl}{exact_tail}");
        let split_byte = full.len() - SCAN_CHUNK_SIZE;
        assert!(
            !full.is_char_boundary(split_byte),
            "test setup must place 64 KiB boundary strictly inside a UTF-8 character"
        );
        f.write_all(full.as_bytes()).unwrap();
        f.flush().unwrap();

        let filter = FilterSet {
            include_global_logs: true,
            ..Default::default()
        };
        let res = backfill_log(&log_path, 10_000, 10 * 1024 * 1024, &filter, 9_999);
        assert_eq!(res.entries[0].message.as_deref(), Some("oldest-🎉"));
        assert_eq!(
            res.entries[1].message.as_deref(),
            Some("café 🦀 boundary"),
            "split UTF-8 line across 64 KiB chunk boundary must decode losslessly"
        );
        assert_eq!(res.cursor.offset, full.len() as u64);
    }

    #[test]
    fn live_tailer_buffers_incomplete_trailing_line_and_handles_truncation_and_rename() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("daemon.log");
        let rotated_path = dir.path().join("daemon.log.1");

        let line1 = r#"{"timestamp":"2026-12-23T19:00:01.000Z","level":"INFO","fields":{"message":"one"},"target":"t"}"#;
        let line2_part_a =
            r#"{"timestamp":"2026-12-23T19:00:02.000Z","level":"WARN","fields":{"message":"caf"#;
        let line2_part_b = "é two\"},\"target\":\"t\"}\n";
        fs::write(&log_path, format!("{line1}\n{line2_part_a}")).unwrap();

        let filter = FilterSet {
            include_global_logs: true,
            ..Default::default()
        };
        let backfill = backfill_log(&log_path, 10, 1024 * 1024, &filter, 1_000);
        assert_eq!(backfill.entries.len(), 1);
        assert_eq!(backfill.entries[0].message.as_deref(), Some("one"));

        let mut tailer = LogTailer::open(log_path.clone(), backfill.cursor, backfill.last_ts);
        assert!(tailer.poll(2_000).is_empty());

        let part_b_bytes = line2_part_b.as_bytes();
        {
            let mut f = OpenOptions::new().append(true).open(&log_path).unwrap();
            f.write_all(&part_b_bytes[..1]).unwrap();
            f.flush().unwrap();
        }
        assert!(tailer.poll(2_100).is_empty());
        {
            let mut f = OpenOptions::new().append(true).open(&log_path).unwrap();
            f.write_all(&part_b_bytes[1..]).unwrap();
            f.flush().unwrap();
        }
        let got = tailer.poll(2_200);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].level, Some(LogLevel::Warn));
        assert_eq!(got[0].message.as_deref(), Some("café two"));

        // Truncate in place (`set_len(0)`), then write line 3.
        {
            let f = OpenOptions::new().write(true).open(&log_path).unwrap();
            f.set_len(0).unwrap();
        }
        assert!(tailer.poll(3_000).is_empty());
        let line3 = r#"{"timestamp":"2026-12-23T19:00:03.000Z","level":"INFO","fields":{"message":"after-truncate"},"target":"t"}"#;
        fs::write(&log_path, format!("{line3}\n")).unwrap();
        let got = tailer.poll(3_100);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].message.as_deref(), Some("after-truncate"));

        // Rename and recreate log file, then write line 4.
        fs::rename(&log_path, &rotated_path).unwrap();
        let line4 = r#"{"timestamp":"2026-12-23T19:00:04.000Z","level":"ERROR","fields":{"message":"after-rename"},"target":"t"}"#;
        fs::write(&log_path, format!("{line4}\n")).unwrap();
        let got = tailer.poll(4_000);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].level, Some(LogLevel::Error));
        assert_eq!(got[0].message.as_deref(), Some("after-rename"));
    }

    #[test]
    fn filtered_backfill_collects_n_matching_entries_despite_95_percent_noise() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("daemon.log");
        let mut content = String::new();
        let mut match_idx = 0usize;
        for i in 0..215 {
            if i % 14 == 0 && match_idx < 15 {
                match_idx += 1;
                content.push_str(&format!(
                    r#"{{"timestamp":"2026-12-23T19:{:02}:{:02}.000Z","level":"WARN","fields":{{"message":"match-{match_idx:02}"}},"target":"test"}}"#,
                    i / 60,
                    i % 60
                ));
            } else {
                content.push_str(&format!(
                    r#"{{"timestamp":"2026-12-23T19:{:02}:{:02}.000Z","level":"INFO","fields":{{"message":"noise-{i}"}},"target":"test"}}"#,
                    i / 60,
                    i % 60
                ));
            }
            content.push('\n');
        }
        assert_eq!(match_idx, 15);
        fs::write(&log_path, content).unwrap();

        let filter = FilterSet {
            min_level: Some(LogLevel::Warn),
            include_global_logs: true,
            ..Default::default()
        };
        let res = backfill_log(&log_path, 10, 10 * 1024 * 1024, &filter, 9_999);
        let msgs: Vec<_> = res
            .entries
            .iter()
            .filter_map(|e| e.message.as_deref())
            .collect();
        assert_eq!(
            msgs,
            vec![
                "match-06", "match-07", "match-08", "match-09", "match-10", "match-11", "match-12",
                "match-13", "match-14", "match-15"
            ]
        );
    }

    #[test]
    fn missing_at_startup_log_file_recovers_when_created() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("daemon.log");
        let filter = FilterSet {
            include_global_logs: true,
            ..Default::default()
        };
        let backfill = backfill_log(&log_path, 10, 1024 * 1024, &filter, 1_000);
        assert!(backfill.entries.is_empty());
        assert_eq!(backfill.cursor.inode, None);
        assert_eq!(backfill.cursor.offset, 0);

        let mut tailer = LogTailer::open(log_path.clone(), backfill.cursor, backfill.last_ts);
        assert!(tailer.poll(1_100).is_empty());

        let line = r#"{"timestamp":"2026-12-23T19:00:05.000Z","level":"INFO","fields":{"message":"born"},"target":"t"}"#;
        fs::write(&log_path, format!("{line}\n")).unwrap();
        let got = tailer.poll(1_200);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].message.as_deref(), Some("born"));
    }

    #[test]
    fn backward_scan_respects_max_scan_bytes_and_raw_line_inheritance() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("daemon.log");
        let mut content = String::new();
        for i in 0..50 {
            content.push_str(&format!(
                r#"{{"timestamp":"2026-12-23T19:00:{i:02}.000Z","level":"INFO","fields":{{"message":"line-{i:02}-pad-{}"}},"target":"t"}}"#,
                "x".repeat(40)
            ));
            content.push('\n');
        }
        content.push_str("raw panic continuation line\n");
        fs::write(&log_path, &content).unwrap();

        let filter = FilterSet {
            include_global_logs: true,
            ..Default::default()
        };
        let res = backfill_log(&log_path, 100, 400, &filter, 9_999);
        assert!(res.truncated_by_scan_cap);
        assert!(!res.entries.is_empty());
        assert!(res.entries.len() < 10);
        let last = res.entries.last().unwrap();
        let prev = &res.entries[res.entries.len() - 2];
        assert_eq!(last.message.as_deref(), Some("raw panic continuation line"));
        assert_eq!(
            last.at_ms, prev.at_ms,
            "raw line must inherit previous timestamp"
        );
    }

    #[test]
    fn read_chunk_truncated_drops_unfilled_trailing_nul_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("short.log");
        fs::write(&path, "abc\n").unwrap();
        let mut f = File::open(&path).unwrap();
        let chunk = read_chunk_truncated(&mut f, 64);
        assert_eq!(chunk, b"abc\n");
    }
}

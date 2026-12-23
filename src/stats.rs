//! Run timings: a ring of the last 32 run durations per Source (or memo),
//! with lifetime counters, answered as the `:stats` facet. Nothing here
//! allocates after creation or touches SQLite.

use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const WINDOW: usize = 32;

#[derive(Default)]
struct Ring {
    ms: [u32; WINDOW],
    len: usize,
    next: usize,
    runs: u64,
    slow: u64,
    failed: u64,
    last_slow: bool,
}

impl Ring {
    fn last(&self) -> Option<u32> {
        (self.len > 0).then(|| self.ms[(self.next + WINDOW - 1) % WINDOW])
    }

    /// The window sorted ascending, and its length.
    fn sorted(&self) -> ([u32; WINDOW], usize) {
        let mut copy = self.ms;
        copy[..self.len].sort_unstable();
        (copy, self.len)
    }
}

/// Nearest-rank percentile of an ascending `sorted[..n]` (`n > 0`).
fn nearest_rank(sorted: &[u32], n: usize, p: usize) -> u32 {
    sorted[(p * n).div_ceil(100).max(1) - 1]
}

/// Whole milliseconds, saturating at `u32::MAX`; under 1 ms is `0`.
pub fn whole_ms(d: Duration) -> u32 {
    u32::try_from(d.as_millis()).unwrap_or(u32::MAX)
}

/// The run-time ring of one Source instance or memo.
#[derive(Default)]
pub struct Stats(Mutex<Ring>);

/// What `CacheRow` carries: the last run, the window's p95, and whether the
/// last run was slow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatsRow {
    pub run_ms: u32,
    pub p95_ms: u32,
    pub slow: bool,
}

impl Stats {
    pub fn new() -> Self {
        Self::default()
    }

    /// Count one finished run. Slow is strictly `took > slow_ms` at full
    /// precision, against the threshold in force now. Returns whether it was
    /// slow.
    pub fn record(&self, took: Duration, failed: bool, slow_ms: Duration) -> bool {
        let slow = took > slow_ms;
        let mut r = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let at = r.next;
        r.ms[at] = whole_ms(took);
        r.next = (at + 1) % WINDOW;
        r.len = (r.len + 1).min(WINDOW);
        r.runs += 1;
        r.slow += u64::from(slow);
        r.failed += u64::from(failed);
        r.last_slow = slow;
        slow
    }

    /// The `:stats` value. A memo's has no `failed`.
    pub fn value(&self, slow_ms: Duration, memo: bool) -> Value {
        let r = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let (sorted, n) = r.sorted();
        let mut v = serde_json::Map::new();
        if let Some(last) = r.last() {
            v.insert("run_ms".into(), json!(last));
            v.insert("max_ms".into(), json!(sorted[n - 1]));
            v.insert("p50_ms".into(), json!(nearest_rank(&sorted, n, 50)));
            v.insert("p95_ms".into(), json!(nearest_rank(&sorted, n, 95)));
        }
        v.insert("runs".into(), json!(r.runs));
        v.insert("slow".into(), json!(r.slow));
        if !memo {
            v.insert("failed".into(), json!(r.failed));
        }
        v.insert("window".into(), json!(n));
        v.insert("slow_ms".into(), json!(whole_ms(slow_ms)));
        Value::Object(v)
    }

    /// `None` before any run.
    pub fn row(&self) -> Option<StatsRow> {
        let r = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let run_ms = r.last()?;
        let (sorted, n) = r.sorted();
        Some(StatsRow {
            run_ms,
            p95_ms: nearest_rank(&sorted, n, 95),
            slow: r.last_slow,
        })
    }

    /// Snapshot of lifetime run count, whether the latest run was slow, and
    /// the raw sample window (in ms) for pooled cross-source aggregation.
    pub fn snapshot(&self) -> (u64, bool, Vec<u32>) {
        let r = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let samples = r.ms[..r.len].to_vec();
        (r.runs, r.last_slow, samples)
    }
}

/// Which series a sample belongs to (the persist row's identity).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeriesId {
    pub layer: &'static str,
    pub key: Arc<str>,
    pub path: Option<Arc<str>>,
    pub source_name: Arc<str>,
}

/// One Source's or memo's identity and its ring.
pub struct Series {
    pub id: SeriesId,
    pub stats: Stats,
}

/// `[daemon.stats]` and the Source-level `stats` table, resolved.
#[derive(Clone, Debug, PartialEq)]
pub struct StatsSettings {
    pub slow_ms: Duration,
    pub history: bool,
    pub store: Arc<str>,
    pub max_rows: Option<u64>,
    pub max_age: Option<crate::config::MaxAge>,
    pub dedupe: Option<bool>,
}

impl Default for StatsSettings {
    fn default() -> Self {
        Self {
            slow_ms: Duration::from_secs(1),
            history: false,
            store: "stats".into(),
            max_rows: None,
            max_age: None,
            dedupe: None,
        }
    }
}

/// One finished run, queued for the history writer: `Arc` clones only.
pub struct StatsSample {
    pub at_ms: u64,
    pub series: Arc<Series>,
    pub run_ms: u32,
    pub slow: bool,
    pub failed: bool,
    pub settings: Arc<StatsSettings>,
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);
    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn an_empty_ring_has_no_row_and_value_holds_counts_only() {
        let s = Stats::new();
        assert_eq!(s.row(), None);
        assert_eq!(
            s.value(S, false),
            json!({"runs": 0, "slow": 0, "failed": 0, "window": 0, "slow_ms": 1000})
        );
    }

    #[test]
    fn one_run_is_every_percentile() {
        let s = Stats::new();
        s.record(ms(41), false, S);
        let v = s.value(S, false);
        for k in ["run_ms", "max_ms", "p50_ms", "p95_ms"] {
            assert_eq!(v[k], 41, "{k}");
        }
        assert_eq!(v["window"], 1);
        assert_eq!(v["runs"], 1);
    }

    #[test]
    fn a_wrapped_ring_keeps_the_last_32() {
        let s = Stats::new();
        for n in 1..=40 {
            s.record(ms(n), false, S);
        }
        let v = s.value(S, false);
        assert_eq!(v["window"], 32);
        assert_eq!(v["max_ms"], 40);
        assert_eq!(v["p50_ms"], 24);
        assert_eq!(v["p95_ms"], 39);
        assert_eq!(v["run_ms"], 40);
        assert_eq!(v["runs"], 40);
    }

    #[test]
    fn slow_is_strictly_longer_at_full_precision() {
        let s = Stats::new();
        assert!(!s.record(S, false, S));
        assert!(s.record(S + Duration::from_nanos(1), false, S));
        let v = s.value(S, false);
        assert_eq!(v["run_ms"], 1000);
        assert_eq!(v["slow"], 1);
    }

    #[test]
    fn under_a_millisecond_is_zero_and_huge_saturates() {
        assert_eq!(whole_ms(Duration::from_micros(999)), 0);
        assert_eq!(whole_ms(Duration::from_secs(u64::MAX / 2)), u32::MAX);
        let s = Stats::new();
        s.record(Duration::from_micros(10), false, S);
        assert_eq!(s.value(S, false)["run_ms"], 0);
    }

    #[test]
    fn a_memo_value_has_no_failed() {
        let s = Stats::new();
        s.record(ms(5), false, S);
        assert!(s.value(S, true).get("failed").is_none());
        assert_eq!(s.value(S, false)["failed"], 0);
    }

    #[test]
    fn row_reports_last_run_p95_and_last_slow() {
        let s = Stats::new();
        s.record(ms(2000), true, S);
        s.record(ms(10), false, S);
        assert_eq!(
            s.row(),
            Some(StatsRow {
                run_ms: 10,
                p95_ms: 2000,
                slow: false
            })
        );
        s.record(ms(1500), false, S);
        assert!(s.row().unwrap().slow);
        assert_eq!(s.value(S, false)["failed"], 1);
    }
}

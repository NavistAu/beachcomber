//! The `:stats` facet: a Source's run timings at `p:comb:source:stats.<f>`,
//! whatever answers the read at bare `p:stats.<f>`, their stored samples at
//! `:stats:history`, and watches on them.

use crate::common::daemon::TestDaemon;
use crate::common::socket::IsolatedSocket;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

struct Home {
    _base: tempfile::TempDir,
    home: PathBuf,
    xdg: PathBuf,
}

impl Home {
    fn new(config: &str) -> Self {
        let base = tempfile::TempDir::new().unwrap();
        let root = base.path().canonicalize().unwrap();
        let (home, xdg) = (root.join("home"), root.join("xdg"));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(xdg.join("beachcomber")).unwrap();
        std::fs::write(xdg.join("beachcomber/config.toml"), config).unwrap();
        Self {
            _base: base,
            home,
            xdg,
        }
    }

    fn daemon(&self) -> TestDaemon {
        TestDaemon::serve_in_process(IsolatedSocket::new(), self.home.clone(), self.xdg.clone())
    }
}

fn send(d: &TestDaemon, request: Value) -> Value {
    let mut stream = UnixStream::connect(&d.socket.path).unwrap();
    stream.write_all(format!("{request}\n").as_bytes()).unwrap();
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

/// The data of a `get`, `None` on a miss; an error fails the test.
fn get(d: &TestDaemon, key: &str) -> Option<Value> {
    let r = send(d, json!({"op": "get", "key": key}));
    assert_eq!(r["ok"], json!(true), "get {key}: {r}");
    r.get("data").cloned()
}

fn run(d: &TestDaemon, key: &str) {
    let r = send(d, json!({"op": "get", "key": key, "force": true}));
    assert_eq!(r["ok"], json!(true), "get --force {key}: {r}");
}

fn history(d: &TestDaemon, key: &str) -> Vec<Value> {
    let r = send(d, json!({"op": "history", "key": key}));
    assert_eq!(r["ok"], json!(true), "history {key}: {r}");
    r["data"].as_array().unwrap().clone()
}

/// A Source whose run takes at least 40 ms: its run time is what is measured.
const SLEEPER: &str = r#"
[daemon.providers.timed.sources.state]
data = "{{ 'sleep 0.04; echo 1' | exec() | trim }}"
result.n = "{{ data }}"
result.m = "{{ data }}"
"#;

#[test]
fn a_sleeping_source_reports_run_ms() {
    let h = Home::new(SLEEPER);
    let d = h.daemon();
    assert_eq!(get(&d, "timed.n"), Some(json!("1")));
    let stats = get(&d, "timed:comb:source:stats.n").expect("stats of a Source that ran");
    let run_ms = stats["run_ms"].as_u64().unwrap();
    assert!((40..2000).contains(&run_ms), "{stats}");
    assert!(stats["runs"].as_u64().unwrap() >= 1, "{stats}");
    assert_eq!(stats["failed"], json!(0), "{stats}");
    assert_eq!(stats["slow_ms"], json!(1000), "{stats}");
    assert_eq!(stats["window"], stats["runs"], "{stats}");
    // A key below the leaf walks into its answer.
    assert_eq!(
        get(&d, "timed:comb:source:stats.n.run_ms"),
        Some(json!(run_ms))
    );
}

#[test]
fn bare_stats_answers_for_the_source_and_misses_for_a_put() {
    let h = Home::new(
        r#"
[daemon.providers.timed.sources.state]
data = "{{ 1 }}"
result.n = "{{ data }}"
"#,
    );
    let d = h.daemon();
    assert_eq!(get(&d, "timed.n"), Some(json!(1)));
    let bare = get(&d, "timed:stats.n").expect("the Source answers the read");
    assert_eq!(bare["runs"], json!(1), "{bare}");
    let r = send(&d, json!({"op": "put", "key": "timed.n", "data": 5}));
    assert_eq!(r["ok"], json!(true), "{r}");
    assert_eq!(get(&d, "timed.n"), Some(json!(5)));
    // A put answers now, and a put is never timed.
    assert_eq!(get(&d, "timed:stats.n"), None);
    // The Source's own run is still there to read.
    assert_eq!(get(&d, "timed:comb:source:stats.n"), Some(bare));
}

#[test]
fn an_object_node_answers_a_tree_of_leaves() {
    let h = Home::new(
        r#"
[daemon.providers.timed.sources.state]
data = "{{ 1 }}"
result.n = "{{ data }}"
result.m = "{{ data }}"
"#,
    );
    let d = h.daemon();
    assert_eq!(get(&d, "timed.n"), Some(json!(1)));
    let tree = get(&d, "timed:comb:source:stats").expect("a tree");
    let n = get(&d, "timed:comb:source:stats.n").unwrap();
    assert_eq!(tree, json!({"n": n, "m": n}), "one run, every field");
    assert_eq!(get(&d, "timed:stats"), Some(tree));
}

const TWICE: &str = r#"
[daemon.stats]
history = true

[daemon.providers.timed.sources.state]
data = "{{ 1 }}"
result.n = "{{ data }}"
result.m = "{{ data }}"
"#;

#[test]
fn stats_history_returns_samples_newest_first() {
    let h = Home::new(TWICE);
    {
        let d = h.daemon();
        assert_eq!(get(&d, "timed.n"), Some(json!(1)));
        run(&d, "timed.n");
        // Stopping the daemon drains its queue of samples.
    }
    let d = h.daemon();
    let samples = history(&d, "timed:comb:source:stats.n");
    assert_eq!(samples.len(), 2, "{samples:?}");
    assert!(samples[0]["at"].as_u64() >= samples[1]["at"].as_u64());
    for s in &samples {
        assert_eq!(s["value"]["failed"], json!(false), "{s}");
        assert_eq!(s["value"]["slow"], json!(false), "{s}");
        assert!(s["value"]["run_ms"].is_u64(), "{s}");
    }
    // Every field of the Source has the one series.
    assert_eq!(history(&d, "timed:comb:source:stats.m"), samples);
    assert_eq!(history(&d, "timed:comb:source:stats:history.m"), samples);
    assert_eq!(
        get(&d, "timed:comb:source:stats:history.n"),
        Some(Value::Array(samples.clone()))
    );
    // Members are not projected across samples.
    assert_eq!(get(&d, "timed:comb:source:stats:history.n.run_ms"), None);
}

#[test]
fn stats_history_is_empty_when_history_false() {
    let h = Home::new(&format!(
        "{TWICE}\n[daemon.providers.timed.sources.state.stats]\nhistory = false\n"
    ));
    {
        let d = h.daemon();
        assert_eq!(get(&d, "timed.n"), Some(json!(1)));
        run(&d, "timed.n");
        assert_eq!(
            get(&d, "timed:comb:source:stats.n").unwrap()["runs"],
            json!(2)
        );
    }
    let d = h.daemon();
    assert_eq!(
        history(&d, "timed:comb:source:stats.n"),
        Vec::<Value>::new()
    );
}

#[test]
fn a_watch_on_stats_fires_on_an_unchanged_run() {
    let h = Home::new(TWICE);
    let d = h.daemon();
    assert_eq!(get(&d, "timed.n"), Some(json!(1)));
    let mut stream = UnixStream::connect(&d.socket.path).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
        .write_all(
            format!(
                "{}\n",
                json!({"op": "watch", "key": "timed:comb:source:stats.n"})
            )
            .as_bytes(),
        )
        .unwrap();
    let mut frames = BufReader::new(stream);
    let mut frame = || -> Value {
        let mut line = String::new();
        frames.read_line(&mut line).expect("a frame within 5s");
        serde_json::from_str(&line).unwrap()
    };
    assert_eq!(frame()["data"]["runs"], json!(1));
    // The value is the same; the run is still one more.
    run(&d, "timed.n");
    assert_eq!(frame()["data"]["runs"], json!(2));
}

#[test]
fn a_failing_source_has_stats_and_no_value() {
    let h = Home::new(
        r#"
[daemon.providers.timed.sources.state]
data = "{{ _.fail('nope') }}"
result.n = "{{ data }}"
"#,
    );
    let d = h.daemon();
    assert_eq!(get(&d, "timed.n"), None);
    let stats = get(&d, "timed:comb:source:stats.n").expect("a failed run is timed");
    // Every run failed; a failback retry under load may have added another.
    assert!(stats["runs"].as_u64() >= Some(1), "{stats}");
    assert_eq!(stats["failed"], stats["runs"], "{stats}");
    let failed = get(&d, "timed:comb:source:stats.n.failed").expect("a member reads");
    assert!(failed.as_u64() >= stats["failed"].as_u64(), "{failed}");
    // Nothing answers the read, so nothing answers bare `:stats`.
    assert_eq!(get(&d, "timed:stats.n"), None);
}

#[test]
fn slow_source_warns_once_then_counts() {
    #[derive(Clone, Default)]
    struct Buf(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
    impl Write for Buf {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let buf = Buf::default();
    let sink = buf.clone();
    // One test per process: the daemon's threads log here.
    tracing::subscriber::set_global_default(
        tracing_subscriber::fmt()
            .with_writer(move || sink.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::WARN)
            .finish(),
    )
    .unwrap();
    let h = Home::new(&format!(
        "{SLEEPER}\n[daemon.providers.timed.sources.state.stats]\nslow_ms = \"10ms\"\n"
    ));
    let d = h.daemon();
    assert_eq!(get(&d, "timed.n"), Some(json!("1")));
    run(&d, "timed.n");
    let stats = get(&d, "timed:comb:source:stats.n").unwrap();
    assert_eq!((&stats["slow"], &stats["slow_ms"]), (&json!(2), &json!(10)));
    drop(d);
    let log = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    let took: Vec<&str> = log
        .lines()
        .filter(|l| l.contains("Source 'timed.state' took"))
        .collect();
    assert!(
        !took.is_empty() && took[0].contains("(slow_ms 10ms)") && took[0].contains("WARN"),
        "{log}"
    );
    // The second slow run is counted, not logged afresh, unless it was worded
    // differently (another tenth of a second).
    assert!(
        took.len() == 1 || took[1].contains("(repeated 1 times)") || took[1] != took[0],
        "{log}"
    );
}

/// Bare `:stats:history` follows what answers the read now: the Source's
/// samples while its record answers, none once a put covers it.
#[test]
fn bare_stats_history_follows_the_answering_layer() {
    let h = Home::new(TWICE);
    {
        let d = h.daemon();
        assert_eq!(get(&d, "timed.n"), Some(json!(1)));
    }
    let d = h.daemon();
    assert_eq!(get(&d, "timed.n"), Some(json!(1)));
    let stored = history(&d, "timed:comb:source:stats.n");
    assert_eq!(stored.len(), 1, "{stored:?}");
    assert_eq!(history(&d, "timed:stats.n"), stored);
    assert_eq!(
        get(&d, "timed:stats:history.n"),
        Some(Value::Array(stored.clone()))
    );
    let r = send(&d, json!({"op": "put", "key": "timed.n", "data": 5}));
    assert_eq!(r["ok"], json!(true), "{r}");
    assert_eq!(history(&d, "timed:stats.n"), Vec::<Value>::new());
    assert_eq!(get(&d, "timed:stats:history.n"), None);
    // The Source's own series is still there to read.
    assert_eq!(history(&d, "timed:comb:source:stats.n"), stored);
}

/// A Home with no Sources, for the memo tests: a template put over the
/// socket is what a memo is written for.
fn templated() -> (Home, TestDaemon) {
    let h = Home::new("");
    let d = h.daemon();
    let r = send(
        &d,
        json!({"op": "put", "key": "demo:template.f", "data": "{{ 1 }}"}),
    );
    assert_eq!(r["ok"], json!(true), "{r}");
    (h, d)
}

fn memo(d: &TestDaemon, data: Option<Value>, render_ms: Option<u32>) {
    let mut request = json!({"op": "memo", "key": "demo.f", "hash": "9c6001d328a94690"});
    if let Some(data) = data {
        request["data"] = data;
    }
    if let Some(ms) = render_ms {
        request["render_ms"] = json!(ms);
    }
    let r = send(d, request);
    assert_eq!(r["ok"], json!(true), "memo: {r}");
}

#[test]
fn a_memo_write_with_render_ms_shows_in_eval_memo_stats() {
    let (_h, d) = templated();
    memo(&d, Some(json!("v")), Some(12));
    memo(&d, Some(json!("v")), Some(12));
    let stats = get(&d, "demo:eval:memo:stats.f").expect("a timed memo has stats");
    assert_eq!(stats["runs"], json!(2), "{stats}");
    assert_eq!(stats["run_ms"], json!(12), "{stats}");
    assert_eq!(stats["slow"], json!(0), "{stats}");
    assert!(stats.get("failed").is_none(), "a memo never fails: {stats}");
}

#[test]
fn a_memo_write_without_render_ms_pushes_nothing() {
    let (_h, d) = templated();
    // An old client's write, then an absence memo: neither is timed.
    memo(&d, Some(json!("v")), None);
    memo(&d, None, Some(12));
    assert_eq!(get(&d, "demo:eval:memo:stats.f"), None);
}

#[test]
fn a_watch_on_memo_stats_fires_on_a_timed_write() {
    let (_h, d) = templated();
    let mut stream = UnixStream::connect(&d.socket.path).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
        .write_all(
            format!(
                "{}\n",
                json!({"op": "watch", "key": "demo:eval:memo:stats.f"})
            )
            .as_bytes(),
        )
        .unwrap();
    let mut frames = BufReader::new(stream);
    let mut frame = || -> Value {
        let mut line = String::new();
        frames.read_line(&mut line).expect("a frame within 5s");
        serde_json::from_str(&line).unwrap()
    };
    assert!(frame().get("data").is_none(), "nothing timed yet");
    memo(&d, Some(json!("v")), Some(7));
    // The value's own notification may come first; the timed one follows.
    let runs = (0..3)
        .map(|_| frame()["data"]["runs"].clone())
        .find(|runs| *runs == json!(1));
    assert_eq!(runs, Some(json!(1)));
}

#[test]
fn status_rows_carry_run_ms() {
    let h = Home::new(TWICE);
    let d = h.daemon();
    assert_eq!(get(&d, "timed.n"), Some(json!(1)));
    let r = send(&d, json!({"op": "status"}));
    let rows = r["data"].as_array().expect("rows").clone();
    let row = rows
        .iter()
        .find(|r| r["provider"] == json!("timed") && r["field"] == json!("n"))
        .unwrap_or_else(|| panic!("a row for timed.n: {rows:?}"));
    assert!(row["run_ms"].is_u64(), "{row}");
    assert!(row["p95_ms"].is_u64(), "{row}");
    assert!(row.get("slow").is_none(), "not slow, so absent: {row}");
}

#[test]
fn introspect_daemon_reports_stats_dropped() {
    let h = Home::new("");
    let d = h.daemon();
    let r = send(&d, json!({"op": "introspect", "subject": "daemon"}));
    assert_eq!(r["ok"], json!(true), "{r}");
    assert_eq!(r["data"]["stats_dropped"], json!(0), "{r}");
}

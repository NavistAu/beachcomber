//! End-to-end integration tests for daemon Source field persistence,
//! `:comb:source:persist` fallback, `:eval:memo:persist`, `:history` facet / `Request::History` op,
//! `Request::Put.store`, untrusted `.comb.toml` write gate, and
//! `_.sql("store:<name>")`.

use crate::common::daemon::TestDaemon;
use crate::common::fetch::fetch;
use crate::common::poll::poll_until;
use crate::common::socket::IsolatedSocket;
use beachcomber::client::Client;
use beachcomber::protocol::{Request, Response, Wait};
use libbeachcomber::HistoryOptions;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

struct Home {
    _base: tempfile::TempDir,
    home: PathBuf,
    xdg: PathBuf,
}

impl Home {
    fn new() -> Self {
        let base = tempfile::TempDir::new().unwrap();
        let root = base.path().canonicalize().unwrap();
        let home = root.join("home");
        let xdg = root.join("xdg");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(xdg.join("beachcomber")).unwrap();
        Self {
            home,
            xdg,
            _base: base,
        }
    }

    fn write_config(&self, toml: &str) {
        std::fs::write(self.xdg.join("beachcomber/config.toml"), toml).unwrap();
    }

    fn daemon(&self) -> TestDaemon {
        TestDaemon::serve_in_process(IsolatedSocket::new(), self.home.clone(), self.xdg.clone())
    }
}

fn send_raw(sock: &Path, req: &Request) -> Response {
    let mut stream = UnixStream::connect(sock).unwrap();
    let line = format!("{}\n", serde_json::to_string(req).unwrap());
    stream.write_all(line.as_bytes()).unwrap();
    stream.flush().unwrap();
    let mut resp_line = String::new();
    BufReader::new(stream).read_line(&mut resp_line).unwrap();
    serde_json::from_str(&resp_line).unwrap()
}

fn get(d: &TestDaemon, key: &str, path: Option<&str>) -> Option<Value> {
    fetch(&d.socket.path, key, path)
        .unwrap()
        .and_then(|g| g.data)
}

fn get_force(d: &TestDaemon, key: &str, path: Option<&str>) -> Option<Value> {
    let mut session = Client::new(d.socket.path.clone()).connect().unwrap();
    libbeachcomber::resolve::Fetch::get(&mut session, key, path, true, Wait::Forever)
        .unwrap()
        .and_then(|g| g.data)
}

fn history(
    d: &TestDaemon,
    key: &str,
    opts: &HistoryOptions<'_>,
) -> Vec<libbeachcomber::HistoryEntry> {
    let mut session = Client::new(d.socket.path.clone()).connect().unwrap();
    session.history(key, opts).unwrap()
}

#[test]
fn source_field_persist_survives_daemon_restart_via_latest_fallback() {
    let h = Home::new();
    let val_file = h.home.join("sensor.txt");
    std::fs::write(&val_file, "87").unwrap();

    h.write_config(&format!(
        r#"
[daemon.providers.sensor.sources.state]
data = "{{{{ ('{path}' | read or _.fail('missing')) | trim }}}}"
result.level = "{{{{ data | int | persist('history') }}}}"
result.raw = "{{{{ data }}}}"
"#,
        path = val_file.display()
    ));

    {
        let d = h.daemon();
        assert_eq!(get(&d, "sensor.level", None), Some(json!(87)));
        assert_eq!(get(&d, "sensor.raw", None), Some(json!("87")));

        // Wait for async background persistence write to land in SQLite.
        poll_until(
            "sensor.level persisted to history",
            "at least 1 history entry",
            Duration::from_secs(5),
            Duration::from_millis(20),
            || {
                history(
                    &d,
                    "sensor.level",
                    &HistoryOptions {
                        store: Some("history"),
                        ..Default::default()
                    },
                )
            },
            |rows| !rows.is_empty() && rows[0].value == json!(87),
        );
    }

    // Remove the input file so the Source fails on cold start after restart.
    std::fs::remove_file(&val_file).unwrap();

    let d2 = h.daemon();
    // Explicit :source:persist facet returns the persisted value (type-uniform).
    assert_eq!(
        get(&d2, "sensor:source:persist.level", None),
        Some(json!(87))
    );
    assert_eq!(
        get(&d2, "sensor:comb:source:persist.level", None),
        Some(json!(87))
    );
    // Normal cold get falls back to :comb:source:persist when initial Source run fails.
    assert_eq!(get(&d2, "sensor.level", None), Some(json!(87)));
    // Unpersisted sibling does not survive restart.
    assert_eq!(get(&d2, "sensor.raw", None), None);
}

#[test]
fn noisy_unpersisted_sibling_does_not_defeat_field_dedupe() {
    let h = Home::new();
    let tick_file = h.home.join("tick.txt");
    std::fs::write(&tick_file, "1").unwrap();

    h.write_config(&format!(
        r#"
[daemon.providers.meter.sources.tick]
data = "{{{{ '{path}' | read | trim }}}}"
result.stable = "{{{{ 42 | persist('history') }}}}"
result.noisy = "{{{{ data }}}}"
"#,
        path = tick_file.display()
    ));

    let d = h.daemon();

    for n in ["1", "2", "3"] {
        std::fs::write(&tick_file, n).unwrap();
        assert_eq!(get_force(&d, "meter.noisy", None), Some(json!(n)));
        assert_eq!(get(&d, "meter.stable", None), Some(json!(42)));
    }

    // Wait for background write of at least 1 row, then verify dedupe kept it at 1.
    let rows = poll_until(
        "meter.stable persisted to history",
        "1 deduped entry",
        Duration::from_secs(5),
        Duration::from_millis(20),
        || {
            history(
                &d,
                "meter.stable",
                &HistoryOptions {
                    store: Some("history"),
                    ..Default::default()
                },
            )
        },
        |rows| !rows.is_empty(),
    );

    assert_eq!(
        rows.len(),
        1,
        "noisy unpersisted sibling must not defeat per-field dedupe: {rows:?}"
    );
    assert_eq!(rows[0].value, json!(42));

    // Also verify noisy sibling was never persisted.
    let noisy_rows = history(
        &d,
        "meter.noisy",
        &HistoryOptions {
            store: Some("history"),
            ..Default::default()
        },
    );
    assert!(
        noisy_rows.is_empty(),
        "unpersisted sibling must not be written: {noisy_rows:?}"
    );
}

#[test]
fn history_facet_and_op_walk_ancestor_paths_and_respect_limit_and_since() {
    let h = Home::new();
    let parent_dir = h.home.join("workspace");
    let child_dir = parent_dir.join("sub/deep");
    std::fs::create_dir_all(&child_dir).unwrap();

    let d = h.daemon();
    let parent_str = parent_dir.to_str().unwrap();
    let child_str = child_dir.to_str().unwrap();

    for val in [10, 20, 30] {
        let resp = send_raw(
            &d.socket.path,
            &Request::Put {
                key: "metric.val".to_string(),
                data: json!(val),
                ttl: None,
                path: Some(parent_str.to_string()),
                persist: true,
                store: Some("history".to_string()),
            },
        );
        assert!(resp.ok, "put failed: {resp:?}");
    }

    // Request::History walks up from child_dir to parent_dir and respects limit (newest-first).
    let limited = history(
        &d,
        "metric.val",
        &HistoryOptions {
            path: Some(child_str),
            store: Some("history"),
            limit: Some(2),
            ..Default::default()
        },
    );
    assert_eq!(limited.len(), 2, "expected limit=2: {limited:?}");
    assert_eq!(limited[0].value, json!(30));
    assert_eq!(limited[1].value, json!(20));

    // since_ms in the future excludes all samples.
    let future_ms = beachcomber::persist::now_ms() + 3_600_000;
    let none_future = history(
        &d,
        "metric.val",
        &HistoryOptions {
            path: Some(child_str),
            store: Some("history"),
            since_ms: Some(future_ms),
            ..Default::default()
        },
    );
    assert!(
        none_future.is_empty(),
        "future since_ms should return empty: {none_future:?}"
    );

    // :history facet via `get` walks ancestor paths and returns newest-first [{at, value}, ...].
    let facet_val = get(&d, "metric:comb:persist:history.val", Some(child_str))
        .expect("expected :history facet data");
    let arr = facet_val
        .as_array()
        .expect("expected JSON array from :history");
    assert_eq!(arr.len(), 3, "expected 3 samples: {arr:?}");
    assert_eq!(arr[0]["value"], json!(30));
    assert_eq!(arr[1]["value"], json!(20));
    assert_eq!(arr[2]["value"], json!(10));
    assert!(arr[0]["at"].as_u64().is_some());

    // Subscript addressing into :history facet works with existing key grammar.
    assert_eq!(
        get(
            &d,
            "metric:comb:persist:history.val[0].value",
            Some(child_str)
        ),
        Some(json!(30))
    );
}

#[test]
fn untrusted_project_comb_toml_cannot_write_to_persist_store() {
    let h = Home::new();
    h.write_config("");
    let repo = h.home.join("repo");
    std::fs::create_dir_all(&repo).unwrap();

    // Untrusted .comb.toml attempting both Source-level `persist = "history"`
    // and per-field `| persist('history')`.
    std::fs::write(
        repo.join(".comb.toml"),
        r#"
[daemon.providers.untrusted_src.sources.table_persist]
persist = "history"
data = "{{ 'from-table' }}"
result.a = "{{ data }}"

[daemon.providers.untrusted_src.sources.filter_persist]
data = "{{ 'from-filter' }}"
result.b = "{{ data | persist('history') }}"
"#,
    )
    .unwrap();

    let d = h.daemon();
    let repo_str = repo.to_str().unwrap();

    // Read both fields from the untrusted project directory.
    let _ = get(&d, "untrusted_src.a", Some(repo_str));
    let filter_res = get(&d, "untrusted_src.b", Some(repo_str));
    // Per-field `| persist(...)` is refused in an untrusted project file.
    assert_eq!(
        filter_res, None,
        "untrusted | persist() must be refused, got {filter_res:?}"
    );

    // Neither Source may have written anything to the persist store.
    let rows_a = history(
        &d,
        "untrusted_src.a",
        &HistoryOptions {
            path: Some(repo_str),
            store: Some("history"),
            ..Default::default()
        },
    );
    let rows_b = history(
        &d,
        "untrusted_src.b",
        &HistoryOptions {
            path: Some(repo_str),
            store: Some("history"),
            ..Default::default()
        },
    );
    assert!(
        rows_a.is_empty(),
        "untrusted Source-level persist must not write to store: {rows_a:?}"
    );
    assert!(
        rows_b.is_empty(),
        "untrusted filter persist must not write to store: {rows_b:?}"
    );
}

#[test]
fn sql_store_alias_reads_history_table_read_only() {
    let h = Home::new();
    let val_file = h.home.join("level.txt");
    std::fs::write(&val_file, "91").unwrap();

    h.write_config(&format!(
        r#"
[daemon.providers.sensor.sources.state]
data = "{{{{ ('{path}' | read or _.fail('missing')) | trim }}}}"
result.level = "{{{{ data | int | persist('history') }}}}"

[daemon.providers.report.sources.reader]
data = "{{{{ _.sql('store:history', 'SELECT key, data FROM records WHERE key = ? ORDER BY id DESC LIMIT 5', ['sensor.level']) }}}}"
result.count = "{{{{ data | length }}}}"
result.first_key = "{{{{ data[0].key }}}}"
result.first_data = "{{{{ data[0].data }}}}"

[daemon.providers.report.sources.mutator]
data = "{{{{ _.sql('store:history', 'DELETE FROM records') }}}}"
result.ok = "{{{{ true }}}}"
"#,
        path = val_file.display()
    ));

    let d = h.daemon();
    assert_eq!(get(&d, "sensor.level", None), Some(json!(91)));

    // Wait for background write to land in history.db.
    poll_until(
        "sensor.level in history.db",
        "at least 1 row",
        Duration::from_secs(5),
        Duration::from_millis(20),
        || {
            history(
                &d,
                "sensor.level",
                &HistoryOptions {
                    store: Some("history"),
                    ..Default::default()
                },
            )
        },
        |rows| !rows.is_empty(),
    );

    assert_eq!(get_force(&d, "report.count", None), Some(json!(1)));
    assert_eq!(
        get(&d, "report.first_key", None),
        Some(json!("sensor.level"))
    );
    assert_eq!(get(&d, "report.first_data", None), Some(json!("91")));

    // Write/DELETE query against `store:history` must be refused (read-only).
    assert_eq!(get_force(&d, "report.ok", None), None);
    let remaining = history(
        &d,
        "sensor.level",
        &HistoryOptions {
            store: Some("history"),
            ..Default::default()
        },
    );
    assert_eq!(remaining.len(), 1, "read-only SQL must not mutate history");
}

#[test]
fn put_with_store_without_persist_is_refused() {
    let h = Home::new();
    let d = h.daemon();

    let resp = send_raw(
        &d.socket.path,
        &Request::Put {
            key: "foo.bar".to_string(),
            data: json!(123),
            ttl: None,
            path: None,
            persist: false,
            store: Some("history".to_string()),
        },
    );
    assert!(
        !resp.ok,
        "put with store but persist=false must be refused: {resp:?}"
    );
    let err = resp.error.unwrap_or_default().to_lowercase();
    assert!(
        err.contains("persist") || err.contains("store"),
        "expected error mentioning persist/store, got: {err}"
    );
}

#[test]
fn named_store_persist_replay_does_not_leak_into_default_store_on_restart() {
    let h = Home::new();

    {
        let d = h.daemon();
        let resp = send_raw(
            &d.socket.path,
            &Request::Put {
                key: "deploy.tag".to_string(),
                data: json!("v1"),
                ttl: None,
                path: None,
                persist: true,
                store: Some("history".to_string()),
            },
        );
        assert!(resp.ok, "put failed: {resp:?}");
    }

    // Restart daemon: replay must hydrate cache from `history` without
    // duplicating the entry into `default`.
    let d2 = h.daemon();
    assert_eq!(get(&d2, "deploy.tag", None), Some(json!("v1")));

    let default_rows = history(
        &d2,
        "deploy.tag",
        &HistoryOptions {
            store: Some("default"),
            ..Default::default()
        },
    );
    assert!(
        default_rows.is_empty(),
        "replay must not leak named-store entry into default store: {default_rows:?}"
    );

    let history_rows = history(
        &d2,
        "deploy.tag",
        &HistoryOptions {
            store: Some("history"),
            ..Default::default()
        },
    );
    assert_eq!(history_rows.len(), 1, "history store should retain 1 row");
    assert_eq!(history_rows[0].value, json!("v1"));
}

fn resolve_client(
    d: &TestDaemon,
    key: &str,
    path: Option<&str>,
    force: bool,
    wait: Wait,
) -> libbeachcomber::resolve::Traced {
    let mut session = Client::new(d.socket.path.clone()).connect().unwrap();
    let env = std::collections::HashMap::<String, String>::new();
    let slot = match path {
        Some(p) => libbeachcomber::resolve::Slot::Path(p.to_string()),
        None => libbeachcomber::resolve::Slot::Global,
    };
    let inputs = libbeachcomber::resolve::Inputs {
        cwd: path.unwrap_or(""),
        env: &env,
        slot,
        force,
        wait,
        allow_exec: true,
        now: std::time::SystemTime::now(),
        passive: false,
    };
    let traced = libbeachcomber::resolve::resolve_traced(key, &inputs, &mut session).unwrap();
    libbeachcomber::resolve::write_back_for(&inputs, &traced.memos, &mut session);
    traced
}

#[test]
fn persisted_client_memo_hydrates_across_daemon_restart() {
    let h = Home::new();
    let counter = h.home.join("runs.txt");

    // Use `_.exec` after `cache() | persist('history')` so a hit never runs it.
    h.write_config(&format!(
        r#"
[client.providers.memo_p]
template.val = "{{% set _k = 'stable-input' | ttl('10m') | cache() | persist('history') %}}{{{{ _.exec('echo x >> {counter}; wc -l < {counter}') | trim }}}}"
"#,
        counter = counter.display()
    ));

    {
        let d = h.daemon();
        let first = resolve_client(&d, "memo_p.val", None, false, Wait::Forever);
        assert!(!first.memo_hit, "cold read should miss memo");
        assert_eq!(first.value, Some(json!("1")));

        // Second read before restart should hit memo in memory.
        let second = resolve_client(&d, "memo_p.val", None, false, Wait::Forever);
        assert!(second.memo_hit, "warm read should hit memo");
        assert_eq!(second.value, Some(json!("1")));

        // Wait for background SQLite write to land.
        poll_until(
            "memo_p.val persisted to eval:memo",
            "at least 1 eval:memo entry",
            Duration::from_secs(5),
            Duration::from_millis(20),
            || {
                history(
                    &d,
                    "memo_p.val",
                    &HistoryOptions {
                        layer: Some("eval:memo"),
                        store: Some("history"),
                        ..Default::default()
                    },
                )
            },
            |rows| !rows.is_empty() && rows[0].value == json!("1"),
        );
    }

    // Restart daemon: hydrated memo must serve a hit without re-running exec.
    let d2 = h.daemon();
    let after_restart = resolve_client(&d2, "memo_p.val", None, false, Wait::Forever);
    assert!(
        after_restart.memo_hit,
        "hydrated memo should hit after daemon restart"
    );
    assert_eq!(after_restart.value, Some(json!("1")));
    let lines = std::fs::read_to_string(&counter).unwrap().lines().count();
    assert_eq!(lines, 1, "exec must not re-run after memo hydration");
}

#[test]
fn persisted_memo_of_absence_replays_as_absent_not_deleted() {
    let h = Home::new();
    let counter = h.home.join("absent_runs.txt");

    h.write_config(&format!(
        r#"
[client.providers.absent_p]
template.missing = "{{% set _k = 'absent-key' | ttl('10m') | cache() | persist('history') %}}{{% set _r = _.exec('echo x >> {counter}') %}}{{{{ none }}}}"

[daemon.providers.probe.sources.db]
data = "{{{{ _.sql('store:history', 'SELECT key, data, deleted FROM records WHERE layer = ? AND key = ?', ['eval:memo', 'absent_p.missing']) }}}}"
result.rows = "{{{{ data }}}}"
"#,
        counter = counter.display()
    ));

    {
        let d = h.daemon();
        let first = resolve_client(&d, "absent_p.missing", None, false, Wait::Forever);
        assert!(!first.memo_hit, "cold read should miss memo");
        assert_eq!(first.value, None, "leaf should render as absent");

        // Wait for the memo-of-absence row (data = NULL, deleted = 0) to land in SQLite.
        let rows = poll_until(
            "absent_p.missing persisted to history.db",
            "1 non-deleted eval:memo row with NULL data",
            Duration::from_secs(5),
            Duration::from_millis(20),
            || get_force(&d, "probe.rows", None),
            |val| {
                val.as_ref()
                    .and_then(|v| v.as_array())
                    .is_some_and(|arr| !arr.is_empty())
            },
        );
        let rows_val = rows.unwrap();
        let row = &rows_val.as_array().unwrap()[0];
        assert_eq!(row["key"], json!("absent_p.missing"));
        assert_eq!(row["data"], Value::Null);
        assert_eq!(row["deleted"], json!(0));
    }

    // Restart daemon: memo of absence must replay as absent (memo_hit = true, value = None),
    // NOT as deleted/cold (which would re-run exec).
    let d2 = h.daemon();
    let after_restart = resolve_client(&d2, "absent_p.missing", None, false, Wait::Forever);
    assert!(
        after_restart.memo_hit,
        "persisted memo of absence must replay as a hit after restart"
    );
    assert_eq!(after_restart.value, None);
    let lines = std::fs::read_to_string(&counter).unwrap().lines().count();
    assert_eq!(
        lines, 1,
        "exec must not re-run when memo of absence replays"
    );
}

#[test]
fn persisted_memo_logs_history_for_pseudo_rollup_template() {
    let h = Home::new();

    h.write_config(
        r#"
[client.providers.rollup]
template.stars_delta = "{{ _.history('github.stars', since='24h', store='history') | delta | ttl('24h') | cache() | persist('history', dedupe=false) }}"
"#,
    );

    let d = h.daemon();

    // Seed two persisted samples for github.stars: 100 then 125.
    for val in [100, 125] {
        let resp = send_raw(
            &d.socket.path,
            &Request::Put {
                key: "github.stars".to_string(),
                data: json!(val),
                ttl: None,
                path: None,
                persist: true,
                store: Some("history".to_string()),
            },
        );
        assert!(resp.ok, "put failed: {resp:?}");
        // sleep-justified: advance wall-clock ms so consecutive persisted samples have distinct recorded_at timestamps
        std::thread::sleep(Duration::from_millis(5));
    }

    let first = resolve_client(&d, "rollup.stars_delta", None, false, Wait::Forever);
    assert!(!first.memo_hit);
    assert_eq!(first.value, Some(json!(25)));

    poll_until(
        "first rollup.stars_delta sample logged",
        "1 eval:memo entry with value 25",
        Duration::from_secs(5),
        Duration::from_millis(20),
        || {
            history(
                &d,
                "rollup.stars_delta",
                &HistoryOptions {
                    layer: Some("eval:memo"),
                    store: Some("history"),
                    ..Default::default()
                },
            )
        },
        |rows| rows.len() == 1 && rows[0].value == json!(25),
    );

    // Add a third sample: 140 (delta over 24h is now 40).
    // sleep-justified: advance wall-clock ms so the third persisted sample has a strictly newer recorded_at timestamp
    std::thread::sleep(Duration::from_millis(5));
    let resp = send_raw(
        &d.socket.path,
        &Request::Put {
            key: "github.stars".to_string(),
            data: json!(140),
            ttl: None,
            path: None,
            persist: true,
            store: Some("history".to_string()),
        },
    );
    assert!(resp.ok, "put failed: {resp:?}");

    let second = resolve_client(&d, "rollup.stars_delta", None, false, Wait::Forever);
    assert!(!second.memo_hit, "changed delta input should miss memo");
    assert_eq!(second.value, Some(json!(40)));

    let rows = poll_until(
        "second rollup.stars_delta sample logged",
        "2 eval:memo entries [40, 25]",
        Duration::from_secs(5),
        Duration::from_millis(20),
        || {
            history(
                &d,
                "rollup.stars_delta",
                &HistoryOptions {
                    layer: Some("eval:memo"),
                    store: Some("history"),
                    ..Default::default()
                },
            )
        },
        |rows| rows.len() >= 2,
    );
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].value, json!(40));
    assert_eq!(rows[1].value, json!(25));
}

#[test]
fn persisted_memo_marks_stale_when_watched_file_changes_while_daemon_down() {
    let h = Home::new();
    let watched = h.home.join("watched.txt");
    std::fs::write(&watched, "v1").unwrap();

    h.write_config(&format!(
        r#"
[client.providers.watched_p]
template.val = "{{{{ '{path}' | watch | ttl('10m') | cache() | persist('history') | read | trim }}}}"
"#,
        path = watched.display()
    ));

    {
        let d = h.daemon();
        let first = resolve_client(&d, "watched_p.val", None, false, Wait::Forever);
        assert!(!first.memo_hit);
        assert_eq!(first.value, Some(json!("v1")));

        poll_until(
            "watched_p.val persisted to eval:memo",
            "at least 1 eval:memo entry",
            Duration::from_secs(5),
            Duration::from_millis(20),
            || {
                history(
                    &d,
                    "watched_p.val",
                    &HistoryOptions {
                        layer: Some("eval:memo"),
                        store: Some("history"),
                        ..Default::default()
                    },
                )
            },
            |rows| !rows.is_empty() && rows[0].value == json!("v1"),
        );
    }

    // Modify the watched file while the daemon is down.
    std::fs::write(&watched, "v2-updated").unwrap();

    let d2 = h.daemon();

    // Hydrated memo half must be marked stale.
    let raw = fetch(&d2.socket.path, "watched_p.val", None)
        .unwrap()
        .expect("expected template+memo response");
    let memo_half = raw.memo.expect("expected hydrated memo half");
    assert_eq!(
        memo_half["stale"],
        json!(true),
        "hydrated memo must be marked stale when watched file changed while daemon was down: {memo_half:?}"
    );

    // --wait 0 can still serve the stale hydrated memo without re-rendering.
    let zero_wait = resolve_client(&d2, "watched_p.val", None, false, Wait::For(Duration::ZERO));
    assert!(zero_wait.memo_hit, "--wait 0 should serve stale memo");
    assert_eq!(zero_wait.value, Some(json!("v1")));

    // Normal read misses the stale memo and refreshes from the modified file.
    let refreshed = resolve_client(&d2, "watched_p.val", None, false, Wait::Forever);
    assert!(!refreshed.memo_hit, "normal read must refresh stale memo");
    assert_eq!(refreshed.value, Some(json!("v2-updated")));
}

#[test]
fn cli_comb_persist_store_and_comb_history_round_trip() {
    let h = Home::new();
    let d = h.daemon();

    for val in ["10", "20", "30"] {
        let out = d
            .comb(&h.home)
            .args([
                "persist",
                "--store",
                "history",
                "metric.val",
                val,
                "--global",
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "comb persist --store history failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // `comb history` with --limit, --since, --store, -f json
    let json_out = d
        .comb(&h.home)
        .args([
            "history",
            "metric.val",
            "--store",
            "history",
            "--limit",
            "2",
            "--since",
            "1h",
            "--global",
            "-f",
            "json",
        ])
        .output()
        .unwrap();
    assert!(
        json_out.status.success(),
        "comb history -f json failed: {}",
        String::from_utf8_lossy(&json_out.stderr)
    );
    let rows: Value = serde_json::from_slice(&json_out.stdout).expect("valid JSON array");
    let arr = rows.as_array().expect("JSON array");
    assert_eq!(arr.len(), 2, "expected limit=2 rows: {arr:?}");
    assert_eq!(arr[0]["value"], json!(30));
    assert_eq!(arr[1]["value"], json!(20));
    assert!(arr[0]["at"].as_u64().is_some());

    // Format suffix `history.j` works identically.
    let suffix_out = d
        .comb(&h.home)
        .args(["history.j", "metric.val", "--store", "history", "--global"])
        .output()
        .unwrap();
    assert!(
        suffix_out.status.success(),
        "comb history.j failed: {}",
        String::from_utf8_lossy(&suffix_out.stderr)
    );
    let suffix_rows: Value = serde_json::from_slice(&suffix_out.stdout).expect("valid JSON array");
    assert_eq!(suffix_rows.as_array().unwrap().len(), 3);

    // Default human table output renders all values cleanly.
    let human_out = d
        .comb(&h.home)
        .args(["history", "metric.val", "--store", "history", "--global"])
        .output()
        .unwrap();
    assert!(
        human_out.status.success(),
        "comb history human failed: {}",
        String::from_utf8_lossy(&human_out.stderr)
    );
    let human_str = String::from_utf8_lossy(&human_out.stdout);
    assert!(human_str.contains("30"), "expected 30 in:\n{human_str}");
    assert!(human_str.contains("20"), "expected 20 in:\n{human_str}");
    assert!(human_str.contains("10"), "expected 10 in:\n{human_str}");

    // `comb rm --store history` removes the persisted value.
    let rm_out = d
        .comb(&h.home)
        .args(["rm", "--store", "history", "metric.val", "--global"])
        .output()
        .unwrap();
    assert!(
        rm_out.status.success(),
        "comb rm --store history failed: {}",
        String::from_utf8_lossy(&rm_out.stderr)
    );
    assert_eq!(get(&d, "metric.val", None), None);
}

#[test]
fn cli_comb_get_vv_shows_comb_latest_layer() {
    let h = Home::new();
    let val_file = h.home.join("sensor.txt");
    std::fs::write(&val_file, "87").unwrap();

    h.write_config(&format!(
        r#"
[daemon.providers.sensor.sources.state]
data = "{{{{ ('{path}' | read or _.fail('missing')) | trim }}}}"
result.level = "{{{{ data | int | persist('history') }}}}"
"#,
        path = val_file.display()
    ));

    {
        let d = h.daemon();
        assert_eq!(get(&d, "sensor.level", None), Some(json!(87)));
        poll_until(
            "sensor.level persisted to history",
            "at least 1 history entry",
            Duration::from_secs(5),
            Duration::from_millis(20),
            || {
                history(
                    &d,
                    "sensor.level",
                    &HistoryOptions {
                        store: Some("history"),
                        ..Default::default()
                    },
                )
            },
            |rows| !rows.is_empty() && rows[0].value == json!(87),
        );

        // Warm read: `-vv` shows `source(state)` answering and `:comb:source:persist` shadowed below it.
        let warm = d
            .comb(&h.home)
            .args(["get", "-vv", "sensor.level", "--global"])
            .output()
            .unwrap();
        assert!(warm.status.success());
        assert_eq!(String::from_utf8_lossy(&warm.stdout).trim(), "87");
        let warm_err = String::from_utf8_lossy(&warm.stderr);
        assert!(
            warm_err.contains("source(state)"),
            "expected source(state) in warm -vv stderr:\n{warm_err}"
        );
        assert!(
            warm_err.contains(":comb:source:persist"),
            "expected :comb:source:persist in warm -vv stderr:\n{warm_err}"
        );
    }

    // Remove input file so Source fails on cold start after restart.
    std::fs::remove_file(&val_file).unwrap();

    let d2 = h.daemon();
    let cold = d2
        .comb(&h.home)
        .args(["get", "-vv", "sensor.level", "--global"])
        .output()
        .unwrap();
    assert!(
        cold.status.success(),
        "comb get -vv failed: {}",
        String::from_utf8_lossy(&cold.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&cold.stdout).trim(), "87");
    let cold_err = String::from_utf8_lossy(&cold.stderr);
    assert!(
        cold_err.contains(":comb:source:persist"),
        "expected :comb:source:persist in cold -vv stderr:\n{cold_err}"
    );

    // JSON metadata shows `:comb:source:persist` as the answering layer.
    let cold_json = d2
        .comb(&h.home)
        .args(["get", "-vv", "-f", "json", "sensor.level", "--global"])
        .output()
        .unwrap();
    assert!(cold_json.status.success());
    let meta: Value = serde_json::from_slice(&cold_json.stderr).expect("valid JSON stderr");
    let chain = meta["_"]["chain"].as_array().expect("chain array");
    assert!(
        chain
            .iter()
            .any(|row| row["layer"] == ":comb:source:persist"
                && row["answered"] == true
                && row["value"] == 87),
        "expected :comb:source:persist answering row in chain: {chain:?}"
    );
}

#[test]
fn cli_comb_get_vv_latest_reports_matched_row_path_from_subdirectory() {
    let h = Home::new();
    let val_file = h.home.join("global_sensor.txt");
    std::fs::write(&val_file, "42").unwrap();

    let nested_sub = h.home.join("nested/sub");
    std::fs::create_dir_all(&nested_sub).unwrap();

    let repo_root = h.home.join("repo");
    let repo_sub = repo_root.join("a/b");
    std::fs::create_dir_all(&repo_sub).unwrap();
    let marker_file = repo_root.join("marker.txt");
    std::fs::write(&marker_file, "99").unwrap();

    h.write_config(&format!(
        r#"
[daemon.providers.gsensor.sources.state]
data = "{{{{ ('{global_path}' | read or _.fail('missing')) | trim }}}}"
result.level = "{{{{ data | int | persist('history') }}}}"

[daemon.providers.rsensor.sources.scoped]
root = "{{{{ _.lup('marker.txt') | dirname }}}}"
data = "{{{{ ('marker.txt' | read or _.fail('missing')) | trim }}}}"
result.val = "{{{{ data | int | persist('history') }}}}"
"#,
        global_path = val_file.display()
    ));

    {
        let d = h.daemon();
        assert_eq!(
            get(&d, "gsensor.level", Some(nested_sub.to_str().unwrap())),
            Some(json!(42))
        );
        assert_eq!(
            get(&d, "rsensor.val", Some(repo_sub.to_str().unwrap())),
            Some(json!(99))
        );

        poll_until(
            "gsensor.level persisted to history",
            "at least 1 history entry",
            Duration::from_secs(5),
            Duration::from_millis(20),
            || {
                history(
                    &d,
                    "gsensor.level",
                    &HistoryOptions {
                        store: Some("history"),
                        ..Default::default()
                    },
                )
            },
            |rows| !rows.is_empty(),
        );
        poll_until(
            "rsensor.val persisted to history",
            "at least 1 history entry",
            Duration::from_secs(5),
            Duration::from_millis(20),
            || {
                history(
                    &d,
                    "rsensor.val",
                    &HistoryOptions {
                        path: Some(repo_sub.to_str().unwrap()),
                        store: Some("history"),
                        ..Default::default()
                    },
                )
            },
            |rows| !rows.is_empty(),
        );

        // Warm query of global Source from ~/nested/sub without --global:
        // both `source(state)` and `:comb:source:persist` must report path `~`.
        let g_warm = d
            .comb(&nested_sub)
            .args(["get", "-vv", "-f", "json", "gsensor.level"])
            .output()
            .unwrap();
        assert!(g_warm.status.success());
        let g_meta: Value = serde_json::from_slice(&g_warm.stderr).expect("valid JSON stderr");
        let g_chain = g_meta["_"]["chain"].as_array().expect("chain array");
        let g_latest = g_chain
            .iter()
            .find(|r| r["layer"] == ":comb:source:persist")
            .expect("expected :comb:source:persist in warm chain");
        assert_eq!(
            g_latest["path"],
            json!("~"),
            "global :comb:source:persist must report path '~', not caller cwd: {g_chain:?}"
        );

        // Warm query of repo-scoped Source from ~/repo/a/b without --global:
        // `:comb:source:persist` must report `~/repo`, matching `source(scoped)`.
        let r_warm = d
            .comb(&repo_sub)
            .args(["get", "-vv", "-f", "json", "rsensor.val"])
            .output()
            .unwrap();
        assert!(r_warm.status.success());
        let r_meta: Value = serde_json::from_slice(&r_warm.stderr).expect("valid JSON stderr");
        let r_chain = r_meta["_"]["chain"].as_array().expect("chain array");
        let r_latest = r_chain
            .iter()
            .find(|r| r["layer"] == ":comb:source:persist")
            .expect("expected :comb:source:persist in warm scoped chain");
        assert_eq!(
            r_latest["path"],
            json!("~/repo"),
            "scoped :comb:source:persist must report matched ancestor '~/repo', not caller cwd: {r_chain:?}"
        );
    }

    // Remove input files so both Sources fail on cold start after restart.
    std::fs::remove_file(&val_file).unwrap();
    std::fs::remove_file(&marker_file).unwrap();

    let d2 = h.daemon();

    // Cold fallback query of global Source from ~/nested/sub without --global.
    let g_cold = d2
        .comb(&nested_sub)
        .args(["get", "-vv", "-f", "json", "gsensor.level"])
        .output()
        .unwrap();
    assert!(g_cold.status.success());
    assert_eq!(String::from_utf8_lossy(&g_cold.stdout).trim(), "42");
    let g_meta: Value = serde_json::from_slice(&g_cold.stderr).expect("valid JSON stderr");
    let g_chain = g_meta["_"]["chain"].as_array().expect("chain array");
    assert!(
        g_chain.iter().any(|r| r["layer"] == ":comb:source:persist"
            && r["answered"] == true
            && r["path"] == "~"
            && r["value"] == 42),
        "expected cold global :comb:source:persist with path '~': {g_chain:?}"
    );

    // Cold fallback query of repo-scoped Source from ~/repo/a/b without --global.
    let r_cold = d2
        .comb(&repo_sub)
        .args(["get", "-vv", "-f", "json", "rsensor.val"])
        .output()
        .unwrap();
    assert!(r_cold.status.success());
    assert_eq!(String::from_utf8_lossy(&r_cold.stdout).trim(), "99");
    let r_meta: Value = serde_json::from_slice(&r_cold.stderr).expect("valid JSON stderr");
    let r_chain = r_meta["_"]["chain"].as_array().expect("chain array");
    assert!(
        r_chain.iter().any(|r| r["layer"] == ":comb:source:persist"
            && r["answered"] == true
            && r["path"] == "~/repo"
            && r["value"] == 99),
        "expected cold scoped :comb:source:persist with path '~/repo': {r_chain:?}"
    );
}

#[test]
fn warm_persisted_source_returning_none_does_not_resurrect_stale_latest() {
    let h = Home::new();
    let val_file = h.home.join("status.txt");
    std::fs::write(&val_file, "present").unwrap();

    h.write_config(&format!(
        r#"
[daemon.providers.live_check.sources.state]
persist = "history"
data = "{{{{ '{path}' | read | trim }}}}"
result.status = "{{{{ data if data else none }}}}"
result.always = "{{{{ 'ok' }}}}"
"#,
        path = val_file.display()
    ));

    let d = h.daemon();
    assert_eq!(get(&d, "live_check.status", None), Some(json!("present")));
    poll_until(
        "live_check.status persisted to history",
        "at least 1 history entry",
        Duration::from_secs(5),
        Duration::from_millis(20),
        || {
            history(
                &d,
                "live_check.status",
                &HistoryOptions {
                    store: Some("history"),
                    ..Default::default()
                },
            )
        },
        |rows| !rows.is_empty() && rows[0].value == json!("present"),
    );

    // Clear the file so the warm Source now legitimately returns `none` for `status`
    // while still returning `always = "ok"`.
    std::fs::write(&val_file, "").unwrap();
    let force_out = d
        .comb(&h.home)
        .args(["get", "--force", "live_check.always", "--global"])
        .output()
        .unwrap();
    assert!(force_out.status.success());

    // Warm field read and whole-provider read must treat `status` as absent, NOT
    // resurrect the stale `:comb:source:persist` value from SQLite.
    assert_eq!(
        get(&d, "live_check.status", None),
        None,
        "warm Source returning none must not resurrect stale :comb:source:persist"
    );
    assert_eq!(
        get(&d, "live_check", None),
        Some(json!({ "always": "ok" })),
        "whole-provider warm read must not inject stale :comb:source:persist for absent field"
    );
    // Explicit `:source:persist` facet still serves the last recorded value.
    assert_eq!(
        get(&d, "live_check:source:persist.status", None),
        Some(json!("present"))
    );
}

#[test]
fn comb_rm_eval_memo_tombstones_sqlite_and_validates_store() {
    let h = Home::new();
    let input_file = h.home.join("memo_in.txt");
    std::fs::write(&input_file, "cached-v1").unwrap();

    h.write_config(&format!(
        r#"
[client.providers.rm_memo.template]
val = "{{{{ '{path}' | read | trim | cache('1h') | persist('history') }}}}"
"#,
        path = input_file.display()
    ));

    {
        let d = h.daemon();
        let first = resolve_client(&d, "rm_memo.val", None, false, Wait::Forever);
        assert_eq!(first.value, Some(json!("cached-v1")));

        poll_until(
            "rm_memo.val persisted to eval:memo",
            "at least 1 eval:memo entry",
            Duration::from_secs(5),
            Duration::from_millis(20),
            || {
                history(
                    &d,
                    "rm_memo.val",
                    &HistoryOptions {
                        layer: Some("eval:memo"),
                        store: Some("history"),
                        ..Default::default()
                    },
                )
            },
            |rows| !rows.is_empty() && rows[0].value == json!("cached-v1"),
        );

        // Unknown --store must be rejected on `:eval:memo`.
        let bad_store = d
            .comb(&h.home)
            .args([
                "rm",
                "--store",
                "nonexistent",
                "rm_memo:eval:memo.val",
                "--global",
            ])
            .output()
            .unwrap();
        assert!(
            !bad_store.status.success(),
            "comb rm --store nonexistent on :eval:memo must fail"
        );
        let bad_err = String::from_utf8_lossy(&bad_store.stderr);
        assert!(
            bad_err.contains("unknown persist store"),
            "expected unknown persist store error, got:\n{bad_err}"
        );

        // Remove the memo (clears RAM and tombstones SQLite).
        let rm_out = d
            .comb(&h.home)
            .args(["rm", "rm_memo:eval:memo.val", "--global"])
            .output()
            .unwrap();
        assert!(
            rm_out.status.success(),
            "comb rm rm_memo:eval:memo.val failed: {}",
            String::from_utf8_lossy(&rm_out.stderr)
        );
    }

    // Restart daemon and verify the removed memo does NOT resurrect from SQLite.
    let d2 = h.daemon();
    let raw = fetch(&d2.socket.path, "rm_memo.val", None)
        .unwrap()
        .expect("expected template response");
    assert!(
        raw.memo.is_none(),
        "removed :eval:memo must not resurrect after daemon restart: {:?}",
        raw.memo
    );
}

#[test]
fn whole_result_persisted_source_supports_whole_provider_latest_history_and_cold_fallback() {
    let h = Home::new();
    let json_file = h.home.join("whole.json");
    std::fs::write(&json_file, r#"{"alpha": 10, "beta": "hi"}"#).unwrap();

    h.write_config(&format!(
        r#"
[daemon.providers.wholep.sources.all]
persist = "history"
data = "{{{{ '{path}' | read or _.fail('missing') }}}}"
result = "{{{{ data | fromjson }}}}"
"#,
        path = json_file.display()
    ));

    {
        let d = h.daemon();
        assert_eq!(
            get(&d, "wholep", None),
            Some(json!({ "alpha": 10, "beta": "hi" }))
        );
        poll_until(
            "wholep fields persisted to history",
            "both alpha and beta persisted",
            Duration::from_secs(5),
            Duration::from_millis(20),
            || get(&d, "wholep:source:persist", None),
            |v| v == &Some(json!({ "alpha": 10, "beta": "hi" })),
        );

        // Whole-provider `:history` discovers fields recorded by the Whole source.
        let hist = get(&d, "wholep:history", None).expect("expected wholep:history object");
        assert_eq!(hist["alpha"][0]["value"], json!(10));
        assert_eq!(hist["beta"][0]["value"], json!("hi"));

        // `comb get -vv wholep` attaches `:comb:source:persist` for discovered Whole fields.
        let vv = d
            .comb(&h.home)
            .args(["get", "-vv", "wholep", "--global"])
            .output()
            .unwrap();
        assert!(vv.status.success());
        let vv_err = String::from_utf8_lossy(&vv.stderr);
        assert!(
            vv_err.contains(":comb:source:persist"),
            "expected :comb:source:persist in wholep -vv stderr:\n{vv_err}"
        );
    }

    // Remove input file so Source fails on cold start after restart.
    std::fs::remove_file(&json_file).unwrap();

    let d2 = h.daemon();
    assert_eq!(
        get(&d2, "wholep", None),
        Some(json!({ "alpha": 10, "beta": "hi" })),
        "cold-start whole-provider read must fall back to :comb:source:persist for ResultSpec::Whole"
    );
}

#[test]
fn eval_memo_persist_read_rm_and_latest_rejection() {
    let h = Home::new();
    let input_file = h.home.join("mp_in.txt");
    std::fs::write(&input_file, "memo-v1").unwrap();

    h.write_config(&format!(
        r#"
[client.providers.mp.template]
val = "{{{{ '{path}' | read | trim | cache('1h') | persist('history') }}}}"
"#,
        path = input_file.display()
    ));

    {
        let d = h.daemon();
        let first = resolve_client(&d, "mp.val", None, false, Wait::Forever);
        assert_eq!(first.value, Some(json!("memo-v1")));

        // `:eval:memo:persist` and `:memo:persist` read the persisted memo from SQLite.
        poll_until(
            "mp:eval:memo:persist.val available",
            "value memo-v1",
            Duration::from_secs(5),
            Duration::from_millis(20),
            || get(&d, "mp:eval:memo:persist.val", None),
            |v| v == &Some(json!("memo-v1")),
        );
        assert_eq!(get(&d, "mp:memo:persist.val", None), Some(json!("memo-v1")));
        assert_eq!(
            get(&d, "mp:eval:memo:persist", None),
            Some(json!({ "val": "memo-v1" }))
        );

        // `put` with non-null data on `:eval:memo:persist` and `:source:persist` is refused.
        for ro in ["mp:eval:memo:persist.val", "mp:comb:source:persist.val"] {
            let out = d
                .comb(&h.home)
                .args(["put", ro, "\"x\"", "--global"])
                .output()
                .unwrap();
            assert!(!out.status.success(), "put on {ro} must be refused");
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(
                err.contains("read-only"),
                "expected read-only error for {ro}, got:\n{err}"
            );
        }

        // Legacy `:latest` and `:comb:latest` are rejected as invalid facet keys.
        for legacy in ["mp:latest.val", "mp:comb:latest.val"] {
            let out = d
                .comb(&h.home)
                .args(["get", legacy, "--global"])
                .output()
                .unwrap();
            assert!(!out.status.success(), "get {legacy} must be rejected");
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(
                err.contains("invalid facet key"),
                "expected invalid facet key for {legacy}, got:\n{err}"
            );
        }

        // `comb rm mp:eval:memo:persist.val` tombstones SQLite without evicting RAM.
        let rm_out = d
            .comb(&h.home)
            .args(["rm", "mp:eval:memo:persist.val", "--global"])
            .output()
            .unwrap();
        assert!(
            rm_out.status.success(),
            "comb rm mp:eval:memo:persist.val failed: {}",
            String::from_utf8_lossy(&rm_out.stderr)
        );
        // SQLite persisted memo is gone...
        assert_eq!(get(&d, "mp:eval:memo:persist.val", None), None);
        // ...while in-memory `:eval:memo` still holds the value!
        assert_eq!(get(&d, "mp:eval:memo.val", None), Some(json!("memo-v1")));
    }

    // After restart, tombstoned `:eval:memo:persist` does not resurrect.
    let d2 = h.daemon();
    let raw = fetch(&d2.socket.path, "mp.val", None)
        .unwrap()
        .expect("expected template response");
    assert!(
        raw.memo.is_none(),
        "tombstoned :eval:memo:persist must not resurrect after restart: {:?}",
        raw.memo
    );
}

/// Samples queued by real runs reach the stats store at the daemon's stop:
/// its 5 s batch never falls due here, so only the final drain writes them.
#[test]
fn source_run_stats_reach_the_stats_store_at_shutdown() {
    let h = Home::new();
    h.write_config(
        r#"
[daemon.stats]
history = true

[daemon.providers.timed.sources.state]
data = "{{ 1 }}"
result.n = "{{ data }}"
"#,
    );
    {
        let d = h.daemon();
        assert_eq!(get(&d, "timed.n", None), Some(json!(1)));
        assert_eq!(get_force(&d, "timed.n", None), Some(json!(1)));
    }
    let db = h.home.join(".cache/beachcomber/stats.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    let (rows, failed): (i64, i64) = conn
        .query_row(
            "SELECT count(*), sum(json_extract(data, '$.failed')) FROM records \
             WHERE layer = 'stats' AND key = 'timed.state' AND source_name = 'state'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((rows, failed), (2, 0));
}

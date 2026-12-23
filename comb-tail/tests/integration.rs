//! Integration tests for `comb-tail` offline streaming, ReplayDone exit, reconnect, and theme refresh.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_comb-tail")
}

#[test]
fn streaming_mode_works_offline_with_zero_daemon_autostart() {
    let dir = tempfile::tempdir().unwrap();
    let log_path = dir.path().join("daemon.log");
    let missing_socket = dir.path().join("does-not-exist.sock");

    let mut content = String::new();
    for i in 1..=8 {
        content.push_str(&format!(
            r#"{{"timestamp":"2026-12-23T19:00:0{i}.000Z","level":"INFO","fields":{{"message":"offline-line-{i}"}},"target":"daemon::boot"}}"#
        ));
        content.push('\n');
    }
    fs::write(&log_path, content).unwrap();

    let output = Command::new(bin())
        .arg("--log-file")
        .arg(&log_path)
        .arg("--socket")
        .arg(&missing_socket)
        .arg("-n")
        .arg("5")
        .arg("--color")
        .arg("never")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "expected exit 0, got {:?}, stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 5, "expected 5 lines, got:\n{stdout}");
    assert!(stdout.contains("offline-line-4"));
    assert!(stdout.contains("offline-line-8"));
    assert!(!stdout.contains("offline-line-3"));
    assert!(
        !missing_socket.exists(),
        "offline streaming mode must never auto-start daemon or create socket"
    );
}

#[test]
fn streaming_mode_exits_cleanly_on_replay_done_and_emits_valid_json() {
    let dir = tempfile::tempdir().unwrap();
    let sock_path = dir.path().join("mock-daemon.sock");
    let log_path = dir.path().join("empty.log");
    fs::write(&log_path, "").unwrap();

    let listener = UnixListener::bind(&sock_path).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();

    let srv = thread::spawn(move || {
        while !stop_srv.load(Ordering::Relaxed) {
            let Ok((stream, _)) = listener.accept() else {
                break;
            };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut writer = stream;
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let req: serde_json::Value = serde_json::from_str(&line).unwrap();
                match req.get("op").and_then(|v| v.as_str()) {
                    Some("hello") => {
                        writeln!(
                            writer,
                            r#"{{"ok":true,"data":{{"protocol_version":"2.4","daemon_version":"0.14.0"}}}}"#
                        )
                        .unwrap();
                    }
                    Some("get") => {
                        writeln!(writer, r#"{{"ok":true,"data":null}}"#).unwrap();
                    }
                    Some("events") => {
                        let frames = [
                            r#"{"ok":true,"data":{"generation":3,"kind":"connected","daemon_id":"d-test","watermark":3,"oldest_retained_gen":1,"at_ms":1700000000000}}"#,
                            r#"{"ok":true,"data":{"generation":1,"kind":"write","provider":"myapp","path":"/tmp/p","at_ms":1700000000010,"changes":[{"field":"step","facet":":comb:put","source":"put","old":"idle","new":"running"}]}}"#,
                            r#"{"ok":true,"data":{"generation":2,"kind":"write","provider":"myapp","path":"/tmp/p","at_ms":1700000000020,"changes":[{"field":"count","facet":":comb:put","source":"put","old":0,"new":1},{"field":"done","facet":":comb:put","source":"put","old":false,"new":true}]}}"#,
                            r#"{"ok":true,"data":{"generation":3,"kind":"replay_done","daemon_id":"d-test","watermark":3,"oldest_retained_gen":1,"at_ms":1700000000030}}"#,
                        ];
                        for f in frames {
                            writeln!(writer, "{f}").unwrap();
                        }
                        writer.flush().unwrap();
                        // Keep socket open until client exits on ReplayDone (not EOF).
                        let _ = done_rx.recv_timeout(std::time::Duration::from_secs(5));
                        break;
                    }
                    _ => break,
                }
                writer.flush().unwrap();
            }
        }
    });

    let output = Command::new(bin())
        .arg("--socket")
        .arg(&sock_path)
        .arg("--log-file")
        .arg(&log_path)
        .arg("-n")
        .arg("20")
        .arg("--json")
        .output()
        .unwrap();

    let _ = done_tx.send(());
    stop.store(true, Ordering::Relaxed);
    let _ = std::os::unix::net::UnixStream::connect(&sock_path);
    let _ = srv.join();

    assert!(
        output.status.success(),
        "expected exit 0, got {:?}, stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let rows: Vec<serde_json::Value> = stdout
        .lines()
        .map(|l| serde_json::from_str(l).expect("valid NDJSON line"))
        .collect();
    assert_eq!(
        rows.len(),
        3,
        "expected 3 flattened FieldChange rows: {rows:?}"
    );
    assert_eq!(rows[0]["generation"], 1);
    assert_eq!(rows[0]["field"], "step");
    assert_eq!(rows[0]["old"], "idle");
    assert_eq!(rows[0]["new"], "running");
    assert_eq!(rows[1]["generation"], 2);
    assert_eq!(rows[1]["field"], "count");
    assert_eq!(rows[1]["old"], 0);
    assert_eq!(rows[1]["new"], 1);
    assert_eq!(rows[2]["generation"], 2);
    assert_eq!(rows[2]["field"], "done");
    assert_eq!(rows[2]["old"], false);
    assert_eq!(rows[2]["new"], true);
}

#[test]
fn filtered_backfill_merges_logs_and_events_and_trims_to_n() {
    let dir = tempfile::tempdir().unwrap();
    let sock_path = dir.path().join("merge.sock");
    let log_path = dir.path().join("daemon.log");

    // 200 noise INFO lines + 6 WARN lines at even timestamps 10..20s.
    let mut log_body = String::new();
    for i in 0..200 {
        log_body.push_str(&format!(
            r#"{{"timestamp":"2026-12-23T19:00:{:02}.000Z","level":"INFO","fields":{{"message":"noise-{i}"}},"target":"daemon"}}"#,
            i % 60
        ));
        log_body.push('\n');
    }
    for s in [10, 12, 14, 16, 18, 20] {
        log_body.push_str(&format!(
            r#"{{"timestamp":"2026-12-23T19:01:{s:02}.000Z","level":"WARN","fields":{{"message":"log-{s}"}},"target":"daemon"}}"#
        ));
        log_body.push('\n');
    }
    fs::write(&log_path, log_body).unwrap();

    // Events at odd timestamps 11..21s (using the exact same base epoch as 2026-12-23T19:01:00Z).
    let base_ms = comb_tail::log_parse::parse_rfc3339_ms("2026-12-23T19:01:00.000Z").unwrap();
    let listener = UnixListener::bind(&sock_path).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();

    let srv = thread::spawn(move || {
        while !stop_srv.load(Ordering::Relaxed) {
            let Ok((stream, _)) = listener.accept() else {
                break;
            };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut writer = stream;
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let req: serde_json::Value = serde_json::from_str(&line).unwrap();
                match req.get("op").and_then(|v| v.as_str()) {
                    Some("hello") => {
                        writeln!(
                            writer,
                            r#"{{"ok":true,"data":{{"protocol_version":"2.4","daemon_version":"0.14.0"}}}}"#
                        )
                        .unwrap();
                    }
                    Some("get") => {
                        writeln!(writer, r#"{{"ok":true,"data":null}}"#).unwrap();
                    }
                    Some("events") => {
                        writeln!(
                            writer,
                            r#"{{"ok":true,"data":{{"generation":6,"kind":"connected","daemon_id":"d-m","watermark":6,"oldest_retained_gen":1}}}}"#
                        )
                        .unwrap();
                        for (idx, s) in [11u64, 13, 15, 17, 19, 21].into_iter().enumerate() {
                            let ev = serde_json::json!({
                                "ok": true,
                                "data": {
                                    "generation": idx + 1,
                                    "kind": "write",
                                    "provider": "app",
                                    "at_ms": base_ms + s * 1000,
                                    "changes": [{
                                        "field": format!("k{s}"),
                                        "new": s
                                    }]
                                }
                            });
                            writeln!(writer, "{ev}").unwrap();
                        }
                        writeln!(
                            writer,
                            r#"{{"ok":true,"data":{{"generation":6,"kind":"replay_done","daemon_id":"d-m","watermark":6,"oldest_retained_gen":1}}}}"#
                        )
                        .unwrap();
                        writer.flush().unwrap();
                        let _ = done_rx.recv_timeout(std::time::Duration::from_secs(5));
                        break;
                    }
                    _ => break,
                }
                writer.flush().unwrap();
            }
        }
    });

    let output = Command::new(bin())
        .arg("--socket")
        .arg(&sock_path)
        .arg("--log-file")
        .arg(&log_path)
        .arg("--level")
        .arg("warn")
        .arg("-n")
        .arg("5")
        .arg("--json")
        .output()
        .unwrap();

    let _ = done_tx.send(());
    stop.store(true, Ordering::Relaxed);
    let _ = std::os::unix::net::UnixStream::connect(&sock_path);
    let _ = srv.join();

    assert!(output.status.success());
    let rows: Vec<serde_json::Value> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows.len(), 5, "expected 5 merged entries: {rows:?}");
    let labels: Vec<String> = rows
        .iter()
        .map(|r| {
            r.get("message")
                .or_else(|| r.get("field"))
                .and_then(|v| v.as_str())
                .unwrap()
                .to_string()
        })
        .collect();
    assert_eq!(labels, vec!["k17", "log-18", "k19", "log-20", "k21"]);
}

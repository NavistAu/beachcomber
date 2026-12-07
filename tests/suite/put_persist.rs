//! `comb put --persist`: puts kept across a daemon restart in
//! `$XDG_CACHE_HOME/beachcomber/puts.json`, best effort.

use crate::common::daemon::{TestDaemon, isolate};
use crate::common::fetch::fetch;
use crate::common::socket::IsolatedSocket;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A `$HOME` and `$XDG_CONFIG_HOME` that outlive each daemon started on them,
/// so a second daemon finds what the first persisted.
struct Home {
    _base: tempfile::TempDir,
    home: PathBuf,
    xdg: PathBuf,
}

impl Home {
    fn new() -> Self {
        let base = tempfile::TempDir::new().unwrap();
        let root = base.path().canonicalize().unwrap();
        Self {
            home: root.join("home"),
            xdg: root.join("xdg"),
            _base: base,
        }
    }

    fn daemon(&self) -> TestDaemon {
        TestDaemon::serve_in_process(IsolatedSocket::new(), self.home.clone(), self.xdg.clone())
    }

    fn file(&self) -> PathBuf {
        self.home.join(".cache/beachcomber/persist.db")
    }

    fn manager(&self) -> beachcomber::persist::PersistManager {
        let mut stores = std::collections::BTreeMap::new();
        stores.insert(
            "default".to_string(),
            beachcomber::config::ResolvedStoreConfig {
                name: "default".to_string(),
                path: self.file(),
                max_rows: 1,
                max_age: beachcomber::config::MaxAge::Unlimited,
                dedupe: false,
            },
        );
        beachcomber::persist::PersistManager::open(&stores, "default", None)
    }

    fn entries(&self) -> Vec<Value> {
        self.manager()
            .load_all_overlays()
            .into_iter()
            .map(|e| serde_json::to_value(e).unwrap())
            .collect()
    }
}

/// `comb <args>` against `d`, which must succeed.
fn comb(d: &TestDaemon, home: &Path, args: &[&str]) {
    d.comb(home).args(args).assert().success();
}

fn get(d: &TestDaemon, key: &str, path: Option<&str>) -> Option<Value> {
    fetch(&d.socket.path, key, path)
        .unwrap()
        .and_then(|g| g.data)
}

#[test]
fn a_persisted_put_survives_a_restart_and_a_plain_one_does_not() {
    let h = Home::new();
    let dir = h.home.join("proj");
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.to_str().unwrap();
    {
        let d = h.daemon();
        comb(&d, &h.home, &["persist", "note", r#"{"msg": "hi"}"#]);
        comb(&d, &h.home, &["persist", "note.here", r#""proj""#, dir]);
        comb(&d, &h.home, &["put", "gone", r#"{"x": 1}"#]);
    }
    let d = h.daemon();
    assert_eq!(get(&d, "note.msg", None), Some(json!("hi")));
    assert_eq!(get(&d, "note.here", Some(dir)), Some(json!("proj")));
    assert_eq!(get(&d, "note.here", None), None);
    assert_eq!(get(&d, "gone.x", None), None);
    // Replayed as the put it was, so it is still marked.
    assert_eq!(get(&d, "note:cache.msg.persist", None), Some(json!(true)));
}

#[test]
fn a_persisted_ttl_put_comes_back_with_its_remaining_time_unless_it_expired() {
    let h = Home::new();
    {
        let d = h.daemon();
        comb(&d, &h.home, &["persist", "--ttl", "600s", "t.live", "1"]);
        comb(&d, &h.home, &["persist", "--ttl", "600s", "t.dead", "2"]);
    }
    // The daemon is down: one entry's expiry passes, the other's is 100s away.
    let now = beachcomber::persist::now_ms();
    let mgr = h.manager();
    for mut e in mgr.load_all_overlays() {
        let left: i64 = if e.key == "t.dead" { -1_000 } else { 100_000 };
        e.expires = Some((now as i64 + left) as u64);
        mgr.write(
            None,
            beachcomber::persist::RecordWrite {
                key: e.key,
                path: e.path,
                layer: "persist".to_string(),
                source_name: String::new(),
                data: Some(e.data),
                meta: None,
                expires: e.expires,
                schema: e.schema,
            },
            None,
        );
    }

    let d = h.daemon();
    assert_eq!(get(&d, "t.dead", None), None);
    assert_eq!(get(&d, "t.live", None), Some(json!(1)));
    assert_eq!(
        get(&d, "t:cache.live.poll.interval", None),
        Some(json!("100s"))
    );
}

#[test]
fn put_shadows_persist_non_destructively_and_rm_clears_each_tier() {
    let h = Home::new();
    {
        let d = h.daemon();
        comb(&d, &h.home, &["persist", "a.x", "1"]);
        comb(&d, &h.home, &["persist", "a.y", "2"]);
        comb(&d, &h.home, &["persist", "--ttl", "5s", "a.z", "3"]);
        assert_eq!(h.entries().len(), 3);
        // Ephemeral `put` shadows `persist` without destroying it.
        comb(&d, &h.home, &["put", "a.x", "10"]);
        assert_eq!(get(&d, "a.x", None), Some(json!(10)));
        assert_eq!(get(&d, "a:put.x", None), Some(json!(10)));
        assert_eq!(get(&d, "a:persist.x", None), Some(json!(1)));
        // `comb rm a:put.x` removes only `:put`, uncovering `:persist` again.
        comb(&d, &h.home, &["rm", "a:put.x"]);
        assert_eq!(get(&d, "a.x", None), Some(json!(1)));
        // `comb rm a.y` clears both `:put` and `:persist`.
        comb(&d, &h.home, &["rm", "a.y"]);
        assert_eq!(get(&d, "a.y", None), None);
        // The ttl on `a.z` runs out (valid 5s, stale 5s more), and its persisted entry goes.
        crate::common::poll::poll_until(
            "puts.json",
            "only a.x left",
            Duration::from_secs(5),
            Duration::from_millis(5),
            || {
                d.advance(Duration::from_secs(6));
                h.entries()
            },
            |e| e.len() == 1 && e[0]["key"] == "a.x",
        );
    }
    // After restart, `a.x`'s persisted value comes back.
    let d = h.daemon();
    assert_eq!(get(&d, "a.x", None), Some(json!(1)));
    assert_eq!(get(&d, "a.y", None), None);
    assert_eq!(get(&d, "a.z", None), None);
}

#[test]
fn a_corrupt_file_is_warned_about_ignored_and_replaced() {
    let h = Home::new();
    std::fs::create_dir_all(h.file().parent().unwrap()).unwrap();
    std::fs::write(h.file(), b"{not json").unwrap();
    let socket = IsolatedSocket::new();
    let log = socket.dir.path().join("daemon.log");
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_comb"));
    isolate(&mut cmd, &h.home, &h.xdg, &socket.path)
        .env("RUST_LOG", "warn")
        .args(["daemon", "--exit-with-parent", "--socket"])
        .arg(&socket.path);
    let mut child =
        libbeachcomber::spawn::launch(&mut cmd, Some(&log), libbeachcomber::spawn::READY_TIMEOUT)
            .expect("the daemon starts");
    let put = isolate(
        &mut std::process::Command::new(env!("CARGO_BIN_EXE_comb")),
        &h.home,
        &h.xdg,
        &socket.path,
    )
    .current_dir(&h.home)
    .args(["persist", "p.v", "1"])
    .status()
    .unwrap();
    crate::common::daemon::stop(&mut child);
    assert!(put.success());
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(
        text.contains("persisted sqlite") && text.contains("ignored"),
        "{text}"
    );
    assert_eq!(
        h.entries(),
        vec![json!({"key": "p.v", "data": 1, "schema": 2})]
    );
}

#[test]
fn cache_reports_persist_on_a_persisted_node_and_refuses_a_put_to_it() {
    let h = Home::new();
    let d = h.daemon();
    comb(&d, &h.home, &["persist", "ns.a", "1"]);
    comb(&d, &h.home, &["put", "ns.b", "2"]);
    comb(&d, &h.home, &["persist", "root", r#"{"k": 1}"#]);
    assert_eq!(get(&d, "ns:cache.a.persist", None), Some(json!(true)));
    assert_eq!(get(&d, "ns:cache.b.persist", None), None);
    assert_eq!(get(&d, "root:cache.k.persist", None), Some(json!(true)));
    let out = d
        .comb(&h.home)
        .args(["put", "ns:cache.a.persist", "false"])
        .assert()
        .failure();
    let stderr = String::from_utf8_lossy(&out.get_output().stderr).into_owned();
    assert!(stderr.contains("is written by the daemon"), "{stderr}");
}

#[test]
fn an_equal_persisted_put_does_not_rewrite_the_file() {
    let h = Home::new();
    {
        let d = h.daemon();
        comb(&d, &h.home, &["persist", "eq", r#"{"a": 1, "b": null}"#]);
        std::fs::remove_file(h.file()).unwrap();
        comb(&d, &h.home, &["persist", "eq", r#"{"a": 1, "b": null}"#]);
        assert!(!h.file().exists(), "an equal put rewrote the file");
        assert_eq!(get(&d, "eq.a", None), Some(json!(1)));
        assert_eq!(get(&d, "eq:cache.a.persist", None), Some(json!(true)));
        comb(&d, &h.home, &["persist", "eq", r#"{"a": 2}"#]);
        assert_eq!(h.entries().len(), 1);
    }
    let d = h.daemon();
    assert_eq!(get(&d, "eq.a", None), Some(json!(2)));
}

#[test]
fn an_equal_persisted_ttl_put_keeps_its_expiry_right() {
    let h = Home::new();
    let expires = |h: &Home| h.entries()[0]["expires"].as_u64().unwrap();
    let d = h.daemon();
    comb(&d, &h.home, &["persist", "--ttl", "600s", "t.v", "1"]);
    let first = expires(&h);
    comb(&d, &h.home, &["persist", "--ttl", "600s", "t.v", "1"]);
    assert!(
        expires(&h) >= first,
        "the persisted expiry moved with the renewal"
    );
    // An ephemeral `put` shadows without dropping the persisted entry; `rm t:persist.v` drops it.
    comb(&d, &h.home, &["put", "--ttl", "600s", "t.v", "2"]);
    assert_eq!(h.entries().len(), 1);
    assert_eq!(get(&d, "t.v", None), Some(json!(2)));
    comb(&d, &h.home, &["rm", "t:persist.v"]);
    assert!(h.entries().is_empty());
}

#[test]
fn final_put_and_eval_and_comb_facets_resolve_in_order() {
    let h = Home::new();
    let d = h.daemon();
    // Put a daemon value and a template that formats it.
    comb(&d, &h.home, &["put", "app.name", r#""world""#]);
    comb(
        &d,
        &h.home,
        &["put", "app:template.name", r#""hello {{ comb.app.name }}""#],
    );
    // `:comb` returns daemon value; `:template` returns raw Jinja; `:final` / bare renders.
    assert_eq!(get(&d, "app:comb.name", None), Some(json!("world")));
    assert_eq!(
        get(&d, "app:template.name", None),
        Some(json!("hello {{ comb.app.name }}"))
    );
    let rendered = d
        .comb(&h.home)
        .args(["get", "-f", "json", "app.name"])
        .output()
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&rendered.stdout).unwrap(),
        json!("hello world")
    );
    // `:eval` and `:eval:live` evaluate the template stage.
    let eval_out = d
        .comb(&h.home)
        .args(["get", "-f", "json", "app:eval:live.name"])
        .output()
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&eval_out.stdout).unwrap(),
        json!("hello world")
    );
    // `:final:put` forces a typed scalar over `:eval` and `:comb` without running Jinja.
    comb(&d, &h.home, &["put", "app:final.name", "42"]);
    let forced = d
        .comb(&h.home)
        .args(["get", "-f", "json", "app.name"])
        .output()
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&forced.stdout).unwrap(),
        json!(42)
    );
    // Removing `:final:put` uncovers the template again.
    comb(&d, &h.home, &["rm", "app:final:put.name"]);
    let restored = d
        .comb(&h.home)
        .args(["get", "-f", "json", "app.name"])
        .output()
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&restored.stdout).unwrap(),
        json!("hello world")
    );
}

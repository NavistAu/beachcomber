//! Integration tests for daemon `:acl` policy enforcement, read-only `:acl`
//! inspection, atomic root/subtree pre-checks, and startup `put_replay` guards.

use crate::common::daemon::TestDaemon;
use crate::common::socket::IsolatedSocket;
use serde_json::json;
use std::path::Path;

fn run_comb(d: &TestDaemon, cwd: &Path, args: &[&str]) -> (i32, String, String) {
    let out = d.comb(cwd).args(args).output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn self_telemetry_writes_and_removals_are_denied_while_theme_keys_remain_writable() {
    let d = TestDaemon::serve();

    // `comb put _.version "fake"` -> denied by acl.self.readonly
    let (code, _, stderr) = run_comb(&d, &d.home, &["put", "_.version", "\"fake\""]);
    assert_ne!(code, 0, "expected non-zero exit for put _.version");
    assert!(
        stderr.contains("denied by acl.self.readonly"),
        "expected denied by acl.self.readonly, got stderr: {stderr}"
    );

    // `comb persist _.pid 999` -> denied by acl.self.readonly
    let (code, _, stderr) = run_comb(&d, &d.home, &["persist", "_.pid", "999"]);
    assert_ne!(code, 0, "expected non-zero exit for persist _.pid");
    assert!(
        stderr.contains("denied by acl.self.readonly"),
        "expected denied by acl.self.readonly, got stderr: {stderr}"
    );

    // `comb put _ '{"pid": 123, "theme": "monokai"}'` -> denied atomically
    // (neither `pid` nor `theme` mutated!)
    let (code, _, stderr) = run_comb(
        &d,
        &d.home,
        &["put", "_", r#"{"pid": 123, "theme": "monokai"}"#],
    );
    assert_ne!(code, 0, "expected non-zero exit for root put _");
    assert!(
        stderr.contains("denied by acl.self.readonly"),
        "expected denied by acl.self.readonly, got stderr: {stderr}"
    );
    let (code, theme_after, _) = run_comb(&d, &d.home, &["get", "_.theme"]);
    assert_eq!(code, 0);
    assert_eq!(
        theme_after.trim(),
        "auto",
        "atomic deny must not mutate _.theme"
    );

    // `comb rm _.version` and `comb put _.version null` -> denied by acl.self.readonly
    let (code, _, stderr) = run_comb(&d, &d.home, &["rm", "_.version"]);
    assert_ne!(code, 0, "expected non-zero exit for rm _.version");
    assert!(
        stderr.contains("denied by acl.self.readonly"),
        "expected denied by acl.self.readonly, got stderr: {stderr}"
    );

    let (code, _, stderr) = run_comb(&d, &d.home, &["put", "_.version", "null"]);
    assert_ne!(code, 0, "expected non-zero exit for put _.version null");
    assert!(
        stderr.contains("denied by acl.self.readonly"),
        "expected denied by acl.self.readonly, got stderr: {stderr}"
    );

    // `comb put _.theme monokai` -> succeeds
    let (code, _, stderr) = run_comb(&d, &d.home, &["put", "_.theme", "monokai"]);
    assert_eq!(code, 0, "put _.theme failed: {stderr}");
    let (code, theme, _) = run_comb(&d, &d.home, &["get", "_.theme"]);
    assert_eq!(code, 0);
    assert_eq!(theme.trim(), "monokai");

    // `comb put _.theme_overrides.fg.accent "#ff0000"` -> succeeds
    let (code, _, stderr) = run_comb(
        &d,
        &d.home,
        &["put", "_.theme_overrides.fg.accent", "\"#ff0000\""],
    );
    assert_eq!(
        code, 0,
        "put _.theme_overrides.fg.accent failed: {stderr}"
    );
    let (code, accent, _) = run_comb(&d, &d.home, &["get", "_.theme_overrides.fg.accent"]);
    assert_eq!(code, 0);
    assert_eq!(accent.trim(), "#ff0000");

    // `comb put _:template.theme "{{ 'monokai' }}"` -> succeeds
    let (code, _, stderr) = run_comb(
        &d,
        &d.home,
        &["put", "_:template.theme", "\"{{ 'monokai' }}\""],
    );
    assert_eq!(code, 0, "put _:template.theme failed: {stderr}");
}

#[test]
fn acl_facet_is_read_only_and_inspectable() {
    let d = TestDaemon::serve();

    // `comb put _:acl '{"x":1}'` and `comb put *:acl '{"x":1}'` -> denied by acl.self.protect_acl
    for key in ["_:acl", "*:acl"] {
        let (code, _, stderr) = run_comb(&d, &d.home, &["put", key, r#"{"x":1}"#]);
        assert_ne!(code, 0, "expected non-zero exit for put {key}");
        assert!(
            stderr.contains("denied by acl.self.protect_acl"),
            "expected denied by acl.self.protect_acl for {key}, got stderr: {stderr}"
        );
    }

    // `comb get _:acl` returns JSON with `self.readonly` and `version: 1`
    let (code, stdout, stderr) = run_comb(&d, &d.home, &["get", "-f", "json", "_:acl"]);
    assert_eq!(code, 0, "get _:acl failed: {stderr}");
    let self_acl: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(self_acl["_"]["rules"]["self"]["readonly"]["version"], 1);
    assert_eq!(
        self_acl["_"]["rules"]["self"]["readonly"]["effect"],
        "deny"
    );

    // Sub-path inspection: `comb get _:acl._.rules.self.readonly`
    let (code, stdout, stderr) = run_comb(
        &d,
        &d.home,
        &["get", "-f", "json", "_:acl._.rules.self.readonly"],
    );
    assert_eq!(code, 0, "get _:acl._.rules.self.readonly failed: {stderr}");
    let rule: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(rule["version"], 1);
    assert_eq!(rule["effect"], "deny");

    // `comb get *:acl` returns JSON with `self.protect_acl` and `version: 1`
    let (code, stdout, stderr) = run_comb(&d, &d.home, &["get", "-f", "json", "*:acl"]);
    assert_eq!(code, 0, "get *:acl failed: {stderr}");
    let global_acl: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        global_acl["_"]["rules"]["self"]["protect_acl"]["version"],
        1
    );
    assert_eq!(
        global_acl["_"]["rules"]["self"]["protect_acl"]["effect"],
        "deny"
    );

    // Unattached provider returns `{}`
    let (code, stdout, stderr) = run_comb(&d, &d.home, &["get", "-f", "json", "git:acl"]);
    assert_eq!(code, 0, "get git:acl failed: {stderr}");
    let git_acl: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(git_acl, json!({}));
}

#[test]
fn startup_put_replay_blocks_tampered_persisted_self_telemetry() {
    let base = tempfile::TempDir::new().unwrap();
    let root = base.path().canonicalize().unwrap();
    let home = root.join("home");
    let xdg = root.join("xdg");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&xdg).unwrap();

    // Seed a tampered persisted SQLite row for `_.version` (and a legitimate
    // `_.theme` row) BEFORE daemon startup.
    let db_path = home.join(".cache/beachcomber/persist.db");
    let mut stores = std::collections::BTreeMap::new();
    stores.insert(
        "default".to_string(),
        beachcomber::config::ResolvedStoreConfig {
            name: "default".to_string(),
            path: db_path,
            max_rows: 1,
            max_age: beachcomber::config::MaxAge::Unlimited,
            dedupe: false,
        },
    );
    let mgr = beachcomber::persist::PersistManager::open(&stores, "default", None);
    let (put_store, _) = beachcomber::persist::PutStore::from_arc(std::sync::Arc::new(mgr));
    put_store.record_in_store(
        Some("default"),
        "_.version",
        None,
        Some(beachcomber::persist::Persisted {
            key: "_.version".to_string(),
            path: None,
            data: json!("tampered-0.0.0"),
            expires: None,
            schema: beachcomber::config::migrate::current(),
        }),
    );
    put_store.record_in_store(
        Some("default"),
        "_.theme",
        None,
        Some(beachcomber::persist::Persisted {
            key: "_.theme".to_string(),
            path: None,
            data: json!("dracula"),
            expires: None,
            schema: beachcomber::config::migrate::current(),
        }),
    );
    drop(put_store);

    let d = TestDaemon::serve_in_process(IsolatedSocket::new(), home, xdg);

    // `_.version` must still return the real daemon version (tampered row was blocked by `:acl`).
    let (code, version, stderr) = run_comb(&d, &d.home, &["get", "_.version"]);
    assert_eq!(code, 0, "get _.version failed: {stderr}");
    assert_eq!(version.trim(), libbeachcomber::VERSION);

    // Meanwhile, legitimate persisted `_.theme` replayed cleanly.
    let (code, theme, stderr) = run_comb(&d, &d.home, &["get", "_.theme"]);
    assert_eq!(code, 0, "get _.theme failed: {stderr}");
    assert_eq!(theme.trim(), "dracula");
}

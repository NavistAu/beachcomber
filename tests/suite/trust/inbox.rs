//! End-to-end integration tests for granular per-leaf trust, `Origin::Persist`
//! acting-call gating, zero-arg `comb trust` pending inbox, ditty `[[bins]]`
//! discovery, and `comb trust --list` / `comb untrust`.

use crate::common::daemon::TestDaemon;
use crate::common::socket::IsolatedSocket;
use beachcomber::trust::{Decision, How, Registry, overlay_scope, sha256_hex};
use predicates::prelude::PredicateBooleanExt;

fn trust_registry_for(d: &TestDaemon) -> Registry {
    let state_home = d.home.join(".local/state");
    Registry::load(state_home.join("beachcomber/trust.json")).unwrap()
}

#[test]
fn persist_template_with_exec_is_blocked_until_leaf_approved() {
    let d = TestDaemon::serve();
    let tpl = "{{ _.exec('echo persisted_ok') | trim }}";

    d.comb(&d.home)
        .args(["persist", "--global", "my:template.cmd", tpl])
        .assert()
        .success();

    // Untrusted `comb persist` acting template must be refused.
    let out = d
        .comb(&d.home)
        .args(["get", "--global", "my.cmd"])
        .output()
        .expect("run comb get");
    assert!(!out.status.success(), "untrusted persist exec should fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("is not trusted"), "{stderr}");

    // Approve that exact leaf in trust.json under the `persist:` scope.
    let mut reg = trust_registry_for(&d);
    let scope = overlay_scope(true, "my:template", None);
    reg.apply_leaf_decisions(
        &[(
            scope,
            "cmd".into(),
            sha256_hex(tpl.as_bytes()),
            Some(Decision::Approve),
        )],
        How::Terminal,
    )
    .unwrap();

    // Now it runs and returns the exec output.
    d.comb(&d.home)
        .args(["get", "--global", "my.cmd"])
        .assert()
        .success()
        .stdout("persisted_ok");
}

#[test]
fn untrusted_put_above_untrusted_persist_falls_back_to_config() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let xdg = home.join(".config");
    std::fs::create_dir_all(xdg.join("beachcomber")).unwrap();
    std::fs::write(
        xdg.join("beachcomber/config.toml"),
        "[client.providers.my]\ntemplate.cmd = \"{{ 'from_config' }}\"\n",
    )
    .unwrap();
    let d = TestDaemon::serve_in_process(IsolatedSocket::new(), home, xdg);

    // Write an untrusted acting `persist` and an untrusted acting `put` above it.
    d.comb(&d.home)
        .args([
            "persist",
            "--global",
            "my:template.cmd",
            "{{ _.exec('echo from_persist') | trim }}",
        ])
        .assert()
        .success();
    d.comb(&d.home)
        .args([
            "put",
            "--global",
            "my:template.cmd",
            "{{ _.exec('echo from_put') | trim }}",
        ])
        .assert()
        .success();

    // Must fall back all the way to the trusted config template, never to the untrusted persist.
    d.comb(&d.home)
        .args(["get", "--global", "my.cmd"])
        .assert()
        .success()
        .stdout("from_config");
}

#[test]
fn per_leaf_approve_and_deny_in_single_project_file() {
    let d = TestDaemon::serve();
    let proj = d.home.join("ws/proj");
    std::fs::create_dir_all(&proj).unwrap();
    let expr_a = "{{ _.exec('echo leaf_a') | trim }}";
    let expr_b = "{{ _.exec('echo leaf_b') | trim }}";
    let file = proj.join(".comb.toml");
    std::fs::write(
        &file,
        format!("[client.providers.my]\ntemplate.a = \"{expr_a}\"\ntemplate.b = \"{expr_b}\"\n"),
    )
    .unwrap();

    // Trigger project load; both leaves are blocked initially.
    assert!(
        !d.comb(&proj)
            .args(["get", "my.a"])
            .output()
            .unwrap()
            .status
            .success()
    );

    // Approve leaf `a`, deny leaf `b`.
    let mut reg = trust_registry_for(&d);
    let canon = file.canonicalize().unwrap();
    let scope = canon.to_string_lossy().into_owned();
    reg.apply_leaf_decisions(
        &[
            (
                scope.clone(),
                "client.providers.my.template.a".into(),
                sha256_hex(expr_a.as_bytes()),
                Some(Decision::Approve),
            ),
            (
                scope,
                "client.providers.my.template.b".into(),
                sha256_hex(expr_b.as_bytes()),
                Some(Decision::Deny),
            ),
        ],
        How::Terminal,
    )
    .unwrap();

    // Leaf `a` runs; leaf `b` remains blocked.
    d.comb(&proj)
        .args(["get", "my.a"])
        .assert()
        .success()
        .stdout("leaf_a");
    let out_b = d.comb(&proj).args(["get", "my.b"]).output().unwrap();
    assert!(!out_b.status.success(), "denied leaf b must remain blocked");
    assert!(
        String::from_utf8_lossy(&out_b.stderr).contains("is not trusted"),
        "{}",
        String::from_utf8_lossy(&out_b.stderr)
    );

    // Bare `comb trust` should have nothing pending (a is approved, b is denied).
    d.comb(&proj)
        .args(["trust"])
        .assert()
        .success()
        .stdout(predicates::str::contains("Nothing pending trust."));
}

#[test]
fn zero_arg_comb_trust_lists_pending_put_persist_and_ditty_bin() {
    let d = TestDaemon::serve();
    d.comb(&d.home)
        .args([
            "put",
            "--global",
            "my:template.cmd",
            "{{ _.exec('echo hi') | trim }}",
        ])
        .assert()
        .success();

    // Plant an untrusted managed ditty binary + record.json under $XDG_DATA_HOME/beachcomber/ditties/.
    let ditty_dir = d.home.join(".local/share/beachcomber/ditties/cove/demo");
    let bin_dir = ditty_dir.join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let bin_path = bin_dir.join("comb-demo");
    std::fs::write(&bin_path, b"\x7fELFfakebin").unwrap();
    let record = serde_json::json!({
        "id": "cove/demo",
        "version": "0.1.0",
        "bins": [{ "path": bin_path }]
    });
    std::fs::write(ditty_dir.join("record.json"), record.to_string()).unwrap();

    // Non-TTY `comb trust` prints the unified overview of pending items and exits 2 (no terminal).
    let out = d
        .comb(&d.home)
        .env("XDG_DATA_HOME", d.home.join(".local/share"))
        .args(["trust"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stdout.contains("EXEC"), "{stdout}");
    assert!(stdout.contains("'echo hi'"), "{stdout}");
    assert!(stdout.contains("my.cmd"), "{stdout}");
    assert!(stdout.contains("put(~)"), "{stdout}");
    assert!(stdout.contains("BIN"), "{stdout}");
    assert!(stdout.contains("bin(cove/demo v0.1.0)"), "{stdout}");
    assert!(stderr.contains("no terminal to ask on"), "{stderr}");
}

#[test]
fn comb_trust_list_shows_per_leaf_decisions_and_untrust_clears_them() {
    let d = TestDaemon::serve();
    let tpl = "{{ _.exec('echo ok') | trim }}";
    let scope = overlay_scope(false, "my:template", None);
    let mut reg = trust_registry_for(&d);
    reg.apply_leaf_decisions(
        &[(
            scope.clone(),
            "cmd".into(),
            sha256_hex(tpl.as_bytes()),
            Some(Decision::Approve),
        )],
        How::Terminal,
    )
    .unwrap();

    d.comb(&d.home)
        .args(["trust", "--list"])
        .assert()
        .success()
        .stdout(
            predicates::str::contains("approved")
                .and(predicates::str::contains("put:my:template@~")),
        );

    d.comb(&d.home)
        .args(["untrust", &scope])
        .assert()
        .success()
        .stdout(predicates::str::contains("no longer trusted"));

    d.comb(&d.home)
        .args(["trust", "--list"])
        .assert()
        .success()
        .stdout(predicates::str::contains("Nothing is trusted."));
}

#[test]
fn untrusted_put_above_untrusted_project_template_does_not_bypass_trust() {
    let d = TestDaemon::serve();
    let proj = d.home.join("ws/untrusted_fallback");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(
        proj.join(".comb.toml"),
        "[client.providers.my]\ntemplate.cmd = \"{{ _.exec('echo from_untrusted_project') | trim }}\"\n",
    )
    .unwrap();
    d.comb(&proj)
        .args([
            "put",
            "my:template.cmd",
            "{{ _.exec('echo from_put') | trim }}",
        ])
        .assert()
        .success();

    // Neither the untrusted put nor the untrusted .comb.toml beneath it may run.
    let out = d.comb(&proj).args(["get", "my.cmd"]).output().unwrap();
    assert!(!out.status.success(), "untrusted fallback must not execute");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("is not trusted"), "{stderr}");
}

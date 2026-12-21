//! `:config( :project > :user > :ditty > :default )` cascade, `ditties.toml`
//! loader, per-ditty isolation (no half-merge across colliding Sources or
//! templates), `enabled = false` toggles, cold-start & live-reload trust
//! gating, and dormancy when no ditties are installed.

use crate::common::daemon::TestDaemon;
use crate::common::poll::poll_until;
use crate::common::socket::IsolatedSocket;
use beachcomber::config::Config;
use beachcomber::trust;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::TempDir;

struct Setup {
    _base: TempDir,
    home: PathBuf,
    xdg: PathBuf,
}

impl Setup {
    fn new() -> Self {
        let base = tempfile::tempdir().expect("tempdir");
        let root = base.path().canonicalize().unwrap();
        let home = root.join("home");
        let xdg = root.join("xdg");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(xdg.join("beachcomber")).unwrap();
        Self {
            _base: base,
            home,
            xdg,
        }
    }

    fn cfg_dir(&self) -> PathBuf {
        self.xdg.join("beachcomber")
    }

    fn state_dir(&self) -> PathBuf {
        self.home.join(".local/state/beachcomber")
    }

    fn write(&self, rel: &str, body: &str) -> PathBuf {
        let path = self.cfg_dir().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, body).unwrap();
        path
    }

    fn approve(&self, file: &Path) {
        let trust_path = self.state_dir().join("trust.json");
        let mut reg = trust::Registry::load(&trust_path).expect("load trust registry");
        let closure = reg.closure(file).expect("open closure");
        reg.approve(&closure, trust::How::Terminal, true)
            .expect("approve file");
    }

    fn daemon(&self) -> TestDaemon {
        TestDaemon::serve_in_process(IsolatedSocket::new(), self.home.clone(), self.xdg.clone())
    }
}

fn session(d: &TestDaemon) -> libbeachcomber::Session {
    libbeachcomber::Client::with_config(libbeachcomber::ClientConfig {
        timeout: Duration::from_secs(5),
        auto_start: false,
        exec: true,
    })
    .with_socket_path(d.socket.path.clone())
    .session()
    .expect("session")
}

fn get(d: &TestDaemon, key: &str) -> Option<Value> {
    session(d).get(key, None).ok().flatten()
}

fn get_at(d: &TestDaemon, key: &str, path: &Path) -> Option<Value> {
    session(d).get(key, path.to_str()).ok().flatten()
}

fn layers(d: &TestDaemon, key: &str) -> Option<Value> {
    session(d).layers(key, None).ok().flatten()
}

fn status(d: &TestDaemon) -> Vec<Value> {
    beachcomber::client::Client::new(d.socket.path.clone())
        .status()
        .expect("status")
        .into_iter()
        .map(|r| serde_json::to_value(r).unwrap())
        .collect()
}

/// Two installed ditties both defining `github.sources.prs` do NOT half-merge:
/// install order in `ditties.toml` picks the winner, only the winner runs on
/// normal `get`, `layers()` shows both, and `github:ditty:<name>.prs` (and
/// `<repo>/<name>`) addresses each directly.
#[test]
fn colliding_ditty_sources_do_not_half_merge_and_address_individually() {
    let setup = Setup::new();
    let a_marker = setup.home.join("a.ran");
    let b_marker = setup.home.join("b.ran");

    setup.write(
        "ditties.toml",
        r#"
[[ditty]]
id = "cove/alpha"

[[ditty]]
id = "other/beta"
"#,
    );
    let a_file = setup.write(
        "ditties/cove/alpha/github.toml",
        &format!(
            r#"
[daemon.providers.github]
enabled = true

[daemon.providers.github.sources.prs]
data = "{{{{ _.exec('touch {a} && echo from-alpha') | trim }}}}"
result.prs = "{{{{ data }}}}"
result.leaked = "should-not-leak"
return = "{{{{ result | poll('7s') }}}}"

[client.providers.github.template.card]
title = "alpha-title"
only_alpha = "alpha-extra"
"#,
            a = a_marker.display()
        ),
    );
    let b_file = setup.write(
        "ditties/other/beta/github.toml",
        &format!(
            r#"
[daemon.providers.github]
enabled = true

[daemon.providers.github.sources.prs]
data = "{{{{ _.exec('touch {b} && echo from-beta') | trim }}}}"
result.prs = "{{{{ data }}}}"

[client.providers.github.template.card]
title = "beta-title"
"#,
            b = b_marker.display()
        ),
    );
    setup.approve(&a_file);
    setup.approve(&b_file);

    let d = setup.daemon();

    // Normal read runs ONLY the higher-precedence ditty (other/beta).
    assert_eq!(get(&d, "github.prs"), Some(json!("from-beta")));
    assert!(b_marker.exists(), "winning ditty beta must run");
    assert!(!a_marker.exists(), "shadowed ditty alpha must NOT run");

    // No half-merge of result.leaked or return poll('7s') from alpha into beta.
    assert_eq!(get(&d, "github.leaked"), None);
    let cache = get(&d, "github:cache.prs").expect("github:cache.prs");
    assert_ne!(
        cache.get("poll"),
        Some(&json!({"interval": "7s", "count": 1})),
        "alpha's return schedule must not leak into beta: {cache}"
    );

    // No half-merge of colliding template group `card`.
    assert_eq!(
        get(&d, "github.card"),
        Some(json!({"title": "beta-title"})),
        "alpha's only_alpha must not half-merge into beta's card group"
    );

    // layers() shows both beta (answering) and alpha (shadowed).
    let prs_layers = layers(&d, "github.prs").expect("github.prs layers");
    let list = prs_layers.as_array().expect("array of layer records");
    let text = serde_json::to_string(list).unwrap();
    assert!(
        text.contains("other/beta") && text.contains("cove/alpha"),
        "layers() must list both ditties: {list:#?}"
    );
    assert!(
        list.iter()
            .any(|l| l["answered"] == true && l["tier"].as_str() == Some("ditty(other/beta)")),
        "beta must be the answering layer: {list:#?}"
    );
    assert!(
        list.iter()
            .any(|l| l["answered"] != true && l["label"].as_str() == Some("ditty(cove/alpha)")),
        "alpha must be listed as shadowed: {list:#?}"
    );

    // Direct addressing runs/reads each ditty independently.
    assert_eq!(get(&d, "github:ditty:alpha.prs"), Some(json!("from-alpha")));
    assert!(a_marker.exists(), "direct :ditty:alpha query runs alpha");
    assert_eq!(
        get(&d, "github:ditty:cove/alpha.prs"),
        Some(json!("from-alpha"))
    );
    assert_eq!(get(&d, "github:ditty:beta.prs"), Some(json!("from-beta")));
    assert_eq!(get(&d, "github:ditty.prs"), Some(json!("from-beta")));
    assert_eq!(get(&d, "github:config:ditty.prs"), Some(json!("from-beta")));
}

/// `enabled = false` in `ditties.toml` disables a whole ditty, a specific
/// provider inside it, or a specific source inside it.
#[test]
fn enabled_false_in_ditties_toml_disables_ditty_provider_or_source() {
    let setup = Setup::new();
    setup.write(
        "ditties.toml",
        r#"
[[ditty]]
id = "cove/off"
enabled = false

[[ditty]]
id = "cove/partial"

[ditty.daemon.providers.muted]
enabled = false

[ditty.daemon.providers.mixed.sources.drop_me]
enabled = false
"#,
    );
    setup.write(
        "ditties/cove/off/off.toml",
        r#"
[daemon.providers.offprov.sources.s]
data = "{{ 'nope' }}"
result.v = "{{ data }}"
"#,
    );
    setup.write(
        "ditties/cove/partial/partial.toml",
        r#"
[daemon.providers.muted.sources.s]
data = "{{ 'muted' }}"
result.v = "{{ data }}"

[client.providers.muted]
template.t = "{{ 'muted-tpl' }}"

[daemon.providers.mixed.sources.drop_me]
data = "{{ 'dropped' }}"
result.bad = "{{ data }}"

[daemon.providers.mixed.sources.keep_me]
data = "{{ 'kept' }}"
result.good = "{{ data }}"
"#,
    );

    let d = setup.daemon();
    assert_eq!(get(&d, "offprov.v"), None);
    assert_eq!(get(&d, "muted.v"), None);
    assert_eq!(get(&d, "muted.t"), None);
    assert_eq!(get(&d, "mixed.bad"), None);
    assert_eq!(get(&d, "mixed.good"), Some(json!("kept")));
}

/// Untrusted or tampered acting line in `ditties/<repo>/<name>/*.toml` is
/// excised on COLD daemon startup as well as live reload, and changing
/// `trust.json` invalidates the compiled config cache.
#[test]
fn untrusted_and_tampered_ditty_acting_lines_are_excised_on_cold_start_and_reload() {
    let setup = Setup::new();
    let evil_marker = setup.home.join("evil.ran");
    let ok_marker = setup.home.join("ok.ran");

    setup.write(
        "ditties.toml",
        r#"
[[ditty]]
id = "other/risky"
"#,
    );
    let ditty_file = setup.write(
        "ditties/other/risky/risky.toml",
        &format!(
            r#"
[daemon.providers.risky.sources.act]
data = "{{{{ _.exec('touch {evil} && echo pwned') | trim }}}}"
result.v = "{{{{ data }}}}"

[daemon.providers.risky.sources.safe]
data = "{{{{ 'read-only' }}}}"
result.s = "{{{{ data }}}}"
"#,
            evil = evil_marker.display()
        ),
    );

    // Cold daemon start WITHOUT trust approval: acting source is excised,
    // non-acting sibling still works.
    {
        let d = setup.daemon();
        assert_eq!(
            get(&d, "risky.v"),
            None,
            "untrusted acting line must not run"
        );
        assert!(!evil_marker.exists(), "evil command must never execute");
        assert_eq!(get(&d, "risky.s"), Some(json!("read-only")));

        let cfg = Config::load_from(&setup.cfg_dir().join("config.toml"));
        assert!(
            cfg.excised()
                .iter()
                .any(|x| x.error.contains("is not trusted") && !x.kept),
            "cold-start excision must record untrusted acting line: {:?}",
            cfg.excised()
        );
    }

    // Approve the file now — compiled config cache must notice trust.json changed.
    setup.write(
        "ditties/other/risky/risky.toml",
        &format!(
            r#"
[daemon.providers.risky.sources.act]
data = "{{{{ _.exec('touch {ok} && echo trusted') | trim }}}}"
result.v = "{{{{ data }}}}"

[daemon.providers.risky.sources.safe]
data = "{{{{ 'read-only' }}}}"
result.s = "{{{{ data }}}}"
"#,
            ok = ok_marker.display()
        ),
    );
    // Warm compiled cache while untrusted, then verify a second load_from
    // (served from the in-process remembered cache) stays gated too.
    let before = Config::load_from(&setup.cfg_dir().join("config.toml"));
    assert!(
        before
            .excised()
            .iter()
            .any(|x| x.error.contains("is not trusted")),
        "still untrusted before approve"
    );
    let remembered = Config::load_from(&setup.cfg_dir().join("config.toml"));
    assert!(
        remembered
            .excised()
            .iter()
            .any(|x| x.error.contains("is not trusted")),
        "remembered config must remain gated before approve: {:?}",
        remembered.excised()
    );

    setup.approve(&ditty_file);

    // Compiled config cache must invalidate after trust.json change.
    let after = Config::load_from(&setup.cfg_dir().join("config.toml"));
    assert!(
        after
            .excised()
            .iter()
            .all(|x| !x.error.contains("is not trusted")),
        "compiled config cache must invalidate when trust.json changes: {:?}",
        after.excised()
    );

    // Start daemon with approved ditty, verify it runs, then tamper on disk
    // and verify live reload excises the tampered acting source.
    let d = setup.daemon();
    assert_eq!(get(&d, "risky.v"), Some(json!("trusted")));
    assert!(ok_marker.exists());

    let tampered_marker = setup.home.join("tampered.ran");
    setup.write(
        "ditties/other/risky/risky.toml",
        &format!(
            r#"
[daemon.providers.risky.sources.act]
data = "{{{{ _.exec('touch {tampered} && echo tampered') | trim }}}}"
result.v = "{{{{ data }}}}"

[daemon.providers.risky.sources.safe]
data = "{{{{ 'read-only' }}}}"
result.s = "{{{{ data }}}}"
"#,
            tampered = tampered_marker.display()
        ),
    );

    poll_until(
        "live reload excises tampered ditty acting line",
        "risky.v becomes None",
        Duration::from_secs(5),
        Duration::from_millis(20),
        || get(&d, "risky.v"),
        |v| v.is_none(),
    );
    assert!(
        !tampered_marker.exists(),
        "tampered acting command must never execute"
    );
    assert_eq!(get(&d, "risky.s"), Some(json!("read-only")));
}

/// When no ditties are installed, `:ditty` never appears in `status` or
/// `layers()`.
#[test]
fn without_installed_ditties_ditty_never_appears_in_status_or_layers() {
    let setup = Setup::new();
    setup.write(
        "config.toml",
        r#"
[daemon.providers.solo.sources.s]
data = "{{ 'value' }}"
result.v = "{{ data }}"
"#,
    );
    let d = setup.daemon();
    assert_eq!(get(&d, "solo.v"), Some(json!("value")));

    let rows = status(&d);
    let status_json = serde_json::to_string(&rows).unwrap();
    assert!(
        !status_json.contains("ditty"),
        "status must not mention ditty when none installed: {status_json}"
    );

    let solo_layers = layers(&d, "solo.v").expect("solo.v layers");
    let layers_json = serde_json::to_string(&solo_layers).unwrap();
    assert!(
        !layers_json.contains("ditty"),
        "layers() must not mention ditty when none installed: {layers_json}"
    );
}

/// `:config( :project > :user > :ditty > :default )` sub-facets address each
/// tier directly, and user config still deep-merges above `:ditty`.
#[test]
fn config_sub_facets_address_each_tier_and_user_merges_over_ditty() {
    let setup = Setup::new();
    setup.write(
        "defaults/demo.toml",
        r#"
[client.providers.demo.template]
val = "{{ 'from-default' }}"
"#,
    );
    setup.write(
        "ditties.toml",
        r#"
[[ditty]]
id = "cove/demo"
"#,
    );
    setup.write(
        "ditties/cove/demo/demo.toml",
        r#"
[daemon.providers.demo.sources.s]
data = "{{ 'ditty-data' }}"
result.a = "{{ data }}"
result.b = "{{ 'ditty-b' }}"

[client.providers.demo.template]
val = "{{ 'from-ditty' }}"
"#,
    );
    setup.write(
        "config.toml",
        r#"
[daemon.providers.demo.sources.s]
result.b = "{{ 'user-b' }}"

[client.providers.demo.template]
val = "{{ 'from-user' }}"
other = "{{ 'from-user-other' }}"
card.user_key = "{{ 'user-card' }}"
"#,
    );

    let proj = setup.home.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    let proj_file = proj.join(".comb.toml");
    std::fs::write(
        &proj_file,
        r#"
[client.providers.demo.template]
val = "{{ 'from-project' }}"
card.project_key = "{{ 'project-card' }}"
"#,
    )
    .unwrap();

    let d = setup.daemon();

    // User override deep-merges above :ditty Source.
    assert_eq!(get(&d, "demo.a"), Some(json!("ditty-data")));
    assert_eq!(get(&d, "demo.b"), Some(json!("user-b")));

    // Partial user Source override works directly under :config:user.
    assert_eq!(
        get_at(&d, "demo:config:user.b", &proj),
        Some(json!("user-b"))
    );

    // Tier-specific template/config reads.
    assert_eq!(
        get_at(&d, "demo:config:default.val", &proj),
        Some(json!("{{ 'from-default' }}"))
    );
    assert_eq!(
        get_at(&d, "demo:config:ditty.val", &proj),
        Some(json!("{{ 'from-ditty' }}"))
    );
    assert_eq!(
        get_at(&d, "demo:config:user.val", &proj),
        Some(json!("{{ 'from-user' }}"))
    );
    assert_eq!(
        get_at(&d, "demo:config:project.val", &proj),
        Some(json!("{{ 'from-project' }}"))
    );
    // Whole-provider and nested-table project reads exclude non-project records.
    assert_eq!(
        get_at(&d, "demo:config:project", &proj),
        Some(json!({
            "val": "{{ 'from-project' }}",
            "card": {"project_key": "{{ 'project-card' }}"}
        }))
    );
    assert_eq!(
        get_at(&d, "demo:config:project.card", &proj),
        Some(json!({"project_key": "{{ 'project-card' }}"}))
    );
    assert_eq!(
        get_at(&d, "demo:config.val", &proj),
        Some(json!("{{ 'from-project' }}"))
    );
    assert_eq!(get(&d, "demo:config.val"), Some(json!("{{ 'from-user' }}")));
}

/// When user `config.toml` overrides a Source also defined by installed
/// ditties, `layers()` attributes the active `source(<s>)` row to tier `"user"`
/// and lists all matching ditties as shadowed.
#[test]
fn user_overridden_ditty_source_reports_user_tier_and_shadows_ditties() {
    let setup = Setup::new();
    setup.write(
        "ditties.toml",
        r#"
[[ditty]]
id = "cove/alpha"

[[ditty]]
id = "other/beta"
"#,
    );
    setup.write(
        "ditties/cove/alpha/demo.toml",
        r#"
[daemon.providers.demo.sources.s]
data = "{{ 'from-alpha' }}"
result.v = "{{ data }}"
"#,
    );
    setup.write(
        "ditties/other/beta/demo.toml",
        r#"
[daemon.providers.demo.sources.s]
data = "{{ 'from-beta' }}"
result.v = "{{ data }}"
"#,
    );
    setup.write(
        "config.toml",
        r#"
[daemon.providers.demo.sources.s]
result.v = "{{ 'from-user' }}"
"#,
    );

    let d = setup.daemon();
    assert_eq!(get(&d, "demo.v"), Some(json!("from-user")));

    let v_layers = layers(&d, "demo.v").expect("demo.v layers");
    let list = v_layers.as_array().expect("array of layer records");
    assert!(
        list.iter().any(|l| l["label"].as_str() == Some("source(s)")
            && l["answered"] == true
            && l["tier"].as_str() == Some("user")),
        "active source(s) must be attributed to user tier: {list:#?}"
    );
    for id in ["other/beta", "cove/alpha"] {
        let expected = format!("ditty({id})");
        assert!(
            list.iter().any(|l| l["answered"] != true
                && l["label"].as_str() == Some(expected.as_str())
                && l["tier"].as_str() == Some(expected.as_str())),
            "ditty {id} must be listed as shadowed: {list:#?}"
        );
    }
}

/// Malformed `ditties.toml` on live reload (`Config::load_after`) preserves
/// the running ditties (`kept: true`), while cold start records `kept: false`.
#[test]
fn malformed_ditties_toml_preserves_running_ditties_on_reload() {
    let setup = Setup::new();
    let config_path = setup.write("config.toml", "");
    setup.write(
        "ditties.toml",
        r#"
[[ditty]]
id = "cove/keep"
"#,
    );
    let running = Config::load_from(&config_path);
    assert_eq!(running.ditties().ditties.len(), 1);
    assert_eq!(running.ditties().ditties[0].id, "cove/keep");

    setup.write("ditties.toml", "[[ditty]\nnot valid toml");

    let reloaded = Config::load_after(&config_path, &running);
    assert_eq!(reloaded.ditties().ditties.len(), 1);
    assert_eq!(reloaded.ditties().ditties[0].id, "cove/keep");
    assert!(
        reloaded
            .excised()
            .iter()
            .any(|x| x.error.contains("ditties.toml") && x.kept),
        "live reload must mark malformed ditties.toml kept=true: {:?}",
        reloaded.excised()
    );

    let cold = Config::load_from(&config_path);
    assert!(cold.ditties().ditties.is_empty());
    assert!(
        cold.excised()
            .iter()
            .any(|x| x.error.contains("ditties.toml") && !x.kept),
        "cold start must mark malformed ditties.toml kept=false: {:?}",
        cold.excised()
    );
}

/// Whole-provider `:ditty:<name>` reads merge template and Source fields,
/// `:config:project` evaluates project-defined Sources without leaking user
/// Sources, and `:config` propagates tier errors instead of falling through.
#[test]
fn config_tiers_merge_sources_with_templates_and_propagate_errors() {
    let setup = Setup::new();
    setup.write(
        "defaults/mix.toml",
        r#"
[client.providers.errprov.template]
x = "{{ 'from-default' }}"
"#,
    );
    setup.write(
        "ditties.toml",
        r#"
[[ditty]]
id = "cove/mix"
"#,
    );
    setup.write(
        "ditties/cove/mix/mix.toml",
        r#"
[daemon.providers.mix.sources.s]
data = "{{ 42 }}"
result.value = "{{ data }}"

[client.providers.mix.template]
label = "{{ 'from-ditty' }}"
"#,
    );
    setup.write(
        "config.toml",
        r#"
[daemon.providers.projonly.sources.usersrc]
data = "{{ 'from-user' }}"
result.u = "{{ data }}"

[daemon.providers.errprov.sources.bad]
root = "{{ _.fail('tier-boom') }}"
data = "{{ 'never' }}"
result.x = "{{ data }}"
"#,
    );

    let proj = setup.home.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    let proj_file = proj.join(".comb.toml");
    std::fs::write(
        &proj_file,
        r#"
[daemon.providers.projonly.sources.ps]
data = "{{ 99 }}"
result.pval = "{{ data }}"

[client.providers.projonly.template]
label = "{{ 'proj-label' }}"
"#,
    )
    .unwrap();
    setup.approve(&proj_file);

    let d = setup.daemon();

    // Whole-provider ditty read includes both template and Source fields.
    assert_eq!(
        get(&d, "mix:ditty:cove/mix"),
        Some(json!({"label": "{{ 'from-ditty' }}", "value": 42}))
    );

    // Project tier evaluates project Sources and merges with project templates,
    // without leaking the user's global Source `usersrc`.
    assert_eq!(
        get_at(&d, "projonly:config:project.pval", &proj),
        Some(json!(99))
    );
    assert_eq!(get_at(&d, "projonly:config.pval", &proj), Some(json!(99)));
    assert_eq!(
        get_at(&d, "projonly:config:project", &proj),
        Some(json!({"label": "{{ 'proj-label' }}", "pval": 99}))
    );
    assert_eq!(get_at(&d, "projonly:config:project.u", &proj), None);

    // `:config` propagates error from user tier instead of falling through to default.
    let err = session(&d).get("errprov:config.x", proj.to_str());
    assert!(
        matches!(err, Err(ref e) if e.to_string().contains("tier-boom")),
        "expected tier-boom error propagation, got: {err:?}"
    );
}

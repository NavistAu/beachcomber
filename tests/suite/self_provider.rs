//! Integration tests for the protected built-in `_` self-data provider,
//! `[theme]` root config (including trust-free `.comb.toml`), theme hot-reload,
//! default hiding in `comb status`, and `comb --theme` rendering.

use crate::common::daemon::TestDaemon;
use crate::common::poll::poll_for;
use crate::common::socket::IsolatedSocket;
use std::path::Path;
use std::time::Duration;

fn run_comb(d: &TestDaemon, cwd: &Path, args: &[&str], envs: &[(&str, &str)]) -> (i32, String) {
    let mut cmd = d.comb(cwd);
    cmd.env_remove("NO_COLOR")
        .env_remove("COMB_THEME")
        .args(args);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.code() != Some(2),
        "comb {args:?} failed:\n{stderr}"
    );
    (
        out.status.code().unwrap(),
        String::from_utf8(out.stdout).unwrap(),
    )
}

#[test]
fn telemetry_keys_and_put_persist_layering_work_on_self_provider() {
    let d = TestDaemon::serve();

    // _.version
    let (code, version) = run_comb(&d, &d.home, &["get", "_.version"], &[]);
    assert_eq!(code, 0);
    assert_eq!(version.trim(), libbeachcomber::VERSION);

    // _.pid
    let (code, pid) = run_comb(&d, &d.home, &["get", "_.pid"], &[]);
    assert_eq!(code, 0);
    assert!(pid.trim().parse::<u32>().is_ok(), "pid={pid:?}");

    // _.uptime_secs
    let (code, uptime) = run_comb(&d, &d.home, &["get", "_.uptime_secs"], &[]);
    assert_eq!(code, 0);
    assert!(uptime.trim().parse::<u64>().is_ok(), "uptime={uptime:?}");

    // _.cache & _.stats (JSON)
    let (code, cache_raw) = run_comb(&d, &d.home, &["get", "-f", "json", "_.cache"], &[]);
    assert_eq!(code, 0);
    let cache_json: serde_json::Value = serde_json::from_str(&cache_raw).unwrap();
    assert!(cache_json["entries"].is_u64());
    assert!(cache_json["providers"].is_u64());
    assert!(cache_json["sources"].is_u64());
    assert!(cache_json["persisted"].is_u64());

    let (code, stats_raw) = run_comb(&d, &d.home, &["get", "-f", "json", "_.stats"], &[]);
    assert_eq!(code, 0);
    let stats_json: serde_json::Value = serde_json::from_str(&stats_raw).unwrap();
    assert!(stats_json["runs"].is_u64());
    assert!(stats_json["failing_sources"].is_u64());
    assert!(stats_json["stopped_sources"].is_u64());
    assert!(stats_json["slow_sources"].is_u64());
    assert!(stats_json["avg_run_ms"].is_number());
    assert!(stats_json["p95_run_ms"].is_u64());

    // _.theme defaults to "auto"
    let (code, theme) = run_comb(&d, &d.home, &["get", "_.theme"], &[]);
    assert_eq!(code, 0);
    assert_eq!(theme.trim(), "auto");

    // comb persist _.theme dracula -> shadows built-in "auto"
    let (code, _) = run_comb(&d, &d.home, &["persist", "_.theme", "\"dracula\""], &[]);
    assert_eq!(code, 0);
    let (_, theme) = run_comb(&d, &d.home, &["get", "_.theme"], &[]);
    assert_eq!(theme.trim(), "dracula");

    // comb put _.theme monokai -> shadows :persist
    let (code, _) = run_comb(&d, &d.home, &["put", "_.theme", "\"monokai\""], &[]);
    assert_eq!(code, 0);
    let (_, theme) = run_comb(&d, &d.home, &["get", "_.theme"], &[]);
    assert_eq!(theme.trim(), "monokai");

    // _:source.theme still reads the built-in default "auto"
    let (_, src_theme) = run_comb(&d, &d.home, &["get", "_:source.theme"], &[]);
    assert_eq!(src_theme.trim(), "auto");

    // comb rm _:put.theme drops only :put, revealing :persist ("dracula")
    let (code, _) = run_comb(&d, &d.home, &["rm", "_:put.theme"], &[]);
    assert_eq!(code, 0);
    let (_, theme) = run_comb(&d, &d.home, &["get", "_.theme"], &[]);
    assert_eq!(theme.trim(), "dracula");
}

#[test]
fn theme_file_hot_reload_and_cli_theme_rendering() {
    let socket = IsolatedSocket::new();
    let home = socket.dir.path().join("home");
    let xdg = socket.dir.path().join("xdg");
    let cfg_dir = xdg.join("beachcomber");
    let themes_dir = cfg_dir.join("themes");
    std::fs::create_dir_all(&themes_dir).unwrap();
    std::fs::write(cfg_dir.join("config.toml"), "").unwrap();

    let d = TestDaemon::serve_in(socket, home, xdg);

    // Put a couple of user rows so `comb status` has visible data rows & striping.
    run_comb(&d, &d.home, &["put", "app.first", "\"one\""], &[]);
    run_comb(&d, &d.home, &["put", "app.second", "\"two\""], &[]);

    // Write monokai.toml after daemon startup -> hot-reloaded into _.themes.monokai!
    let monokai_path = themes_dir.join("monokai.toml");
    std::fs::write(
        &monokai_path,
        r##"
[meta]
name = "monokai"
appearance = "dark"

[fg]
active = "#a6e22e"
error = "#f92672"

[surface]
stripe = "#272822"
"##,
    )
    .unwrap();

    let appeared = poll_for(Duration::from_secs(3), Duration::from_millis(25), || {
        let (_, raw) = run_comb(&d, &d.home, &["get", "_.themes.monokai.fg.active"], &[]);
        raw.trim() == "#a6e22e"
    });
    assert!(
        appeared,
        "monokai theme should hot-reload into _.themes.monokai"
    );

    // `comb status` hides `_` by default, shows it with `-a` and `-i provider=_`.
    let (_, default_status) = run_comb(&d, &d.home, &["status", "-f", "json"], &[]);
    assert!(
        !default_status.contains("\"provider\":\"_\""),
        "default comb status must hide _: {default_status}"
    );
    let (_, all_status) = run_comb(&d, &d.home, &["status", "-a", "-f", "json"], &[]);
    assert!(
        all_status.contains("\"provider\":\"_\""),
        "comb status -a must show _: {all_status}"
    );
    let (_, filter_status) = run_comb(
        &d,
        &d.home,
        &["status", "-i", "provider=_", "-f", "json"],
        &[],
    );
    assert!(
        filter_status.contains("\"provider\":\"_\""),
        "comb status -i provider=_ must show _: {filter_status}"
    );
    assert!(
        !filter_status.contains("\"provider\":\"app\""),
        "comb status -i provider=_ should only show _: {filter_status}"
    );

    // `comb --color always --theme monokai status` renders Monokai RGB active & stripe!
    let (_, monokai_out) = run_comb(
        &d,
        &d.home,
        &["--color", "always", "--theme", "monokai", "status"],
        &[("COLORTERM", "truecolor")],
    );
    // #a6e22e -> (166, 226, 46); #272822 -> (39, 40, 34)
    assert!(
        monokai_out.contains("\x1b[38;2;166;226;46m"),
        "expected monokai active RGB in status:\n{monokai_out:?}"
    );
    assert!(
        monokai_out.contains("\x1b[48;2;39;40;34m"),
        "expected monokai stripe RGB in status:\n{monokai_out:?}"
    );

    // `--color never` beats `--theme monokai` (zero ANSI escapes).
    let (_, mono_out) = run_comb(
        &d,
        &d.home,
        &["--color", "never", "--theme", "monokai", "status"],
        &[("COLORTERM", "truecolor")],
    );
    assert!(
        !mono_out.contains("\x1b["),
        "--color never must strip all ANSI even with --theme monokai:\n{mono_out:?}"
    );

    // Deleting monokai.toml removes it from _.themes.
    std::fs::remove_file(&monokai_path).unwrap();
    let removed = poll_for(Duration::from_secs(3), Duration::from_millis(25), || {
        let (_, raw) = run_comb(&d, &d.home, &["get", "_.themes.monokai"], &[]);
        raw.trim().is_empty()
    });
    assert!(
        removed,
        "deleting monokai.toml must remove _.themes.monokai"
    );
}

#[test]
fn prototype_isolation_and_project_theme_without_trust() {
    let socket = IsolatedSocket::new();
    let home = socket.dir.path().join("home");
    let xdg = socket.dir.path().join("xdg");
    let cfg_dir = xdg.join("beachcomber");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    // User defines a `[daemon.providers._]` prototype return override + `[theme] active`.
    // `_` must NOT be mutated by `[daemon.providers._] return`.
    std::fs::write(
        cfg_dir.join("config.toml"),
        r#"
[theme]
active = "nord"

[daemon.providers._]
return = "{{ {'hijacked': true} }}"
"#,
    )
    .unwrap();

    let proj = home.join("myproj");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(proj.join(".comb.toml"), "[theme]\nactive = \"gruvbox\"\n").unwrap();

    let d = TestDaemon::serve_in(socket, home, xdg);

    // Global reads see config.toml's `[theme] active = "nord"`, and `_.version` is intact.
    let (_, global_theme) = run_comb(&d, &d.home, &["get", "_.theme"], &[]);
    assert_eq!(global_theme.trim(), "nord");
    let (_, ver) = run_comb(&d, &d.home, &["get", "_.version"], &[]);
    assert_eq!(ver.trim(), libbeachcomber::VERSION);

    // Inside `myproj`, `.comb.toml`'s `[theme]` applies WITHOUT `comb trust`!
    let (_, proj_theme) = run_comb(&d, &proj, &["get", "_.theme"], &[]);
    assert_eq!(proj_theme.trim(), "gruvbox");
}

//! A configuration error costs exactly what it breaks (DEC-261123071611):
//! the daemon starts without the units its errors name, `comb check config`
//! fails naming each, `comb get -v` says why an excised key is missing,
//! `comb status` counts them, and a reload keeps a unit that broke at its
//! last good definition.

use crate::common::config::stamped;
use crate::common::daemon::TestDaemon;
use crate::common::poll::poll_until;
use crate::common::socket::IsolatedSocket;
use std::path::{Path, PathBuf};
use std::time::Duration;

const MAIN: &str = r#"
[daemon.providers.good.sources.main]
data = "{{ 'g' }}"
result.v = "{{ data }}"

[daemon.providers.broken.sources.main]
data = "{{ 'unclosed' "
result.v = "{{ data }}"

[daemon.providers.both.sources.ok]
data = "{{ 'o' }}"
result.a = "{{ data }}"

[daemon.providers.both.sources.bad]
data = "{{ 'unclosed' "
result.b = "{{ data }}"

[daemon.providers.both.sources.caller]
data = "{{ sources.bad() }}"
result.c = "{{ data.b }}"

[client.providers.reader]
template.of_broken = "{{ broken.v }}"
template.of_good = "{{ good.v }}"
"#;

/// The incident's shape: a generated drop-in whose two templates call a
/// function that was renamed, beside leaves that are fine.
const SCANLINE: &str = r#"
[client.providers.scanline]
template.cache_hit = "{{ (now() - 1) }}"
template.cache_churn = "{{ now() }}"
template.title = "{{ 'scan' }}"
"#;

/// A daemon over `MAIN`, `SCANLINE`, a drop-in that is no TOML and one after
/// it that is fine, served in this process.
fn daemon() -> TestDaemon {
    let socket = IsolatedSocket::new();
    let home = socket.dir.path().join("home");
    let xdg = socket.dir.path().join("xdg");
    let dir = xdg.join("beachcomber");
    std::fs::create_dir_all(dir.join("conf.d")).unwrap();
    // At the current schema, as the incident's generated file was: a file
    // behind it is migrated, its bare calls written through `_`.
    std::fs::write(dir.join("config.toml"), stamped(MAIN)).unwrap();
    std::fs::write(dir.join("conf.d/10-scanline.toml"), stamped(SCANLINE)).unwrap();
    std::fs::write(dir.join("conf.d/20-junk.toml"), "this is [ not toml\n").unwrap();
    std::fs::write(
        dir.join("conf.d/30-after.toml"),
        stamped("[client.providers.late]\ntemplate.x = \"{{ 'late' }}\"\n"),
    )
    .unwrap();
    TestDaemon::serve_in(socket, home, xdg)
}

/// `comb get <args>`: stdout and stderr.
fn get(d: &TestDaemon, args: &[&str]) -> (String, String) {
    let out = d.command(&d.home).arg("get").args(args).output().unwrap();
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn value(d: &TestDaemon, key: &str) -> String {
    get(d, &[key]).0
}

#[test]
fn the_daemon_starts_without_what_its_errors_name() {
    let d = daemon();

    // A broken template leaf drops that leaf: the provider's other leaves and
    // every other provider resolve.
    assert_eq!(value(&d, "scanline.title"), "scan");
    assert_eq!(value(&d, "scanline.cache_hit"), "");
    assert_eq!(value(&d, "scanline.cache_churn"), "");
    let tree = value(&d, "scanline:template");
    assert!(
        tree.contains("title") && !tree.contains("cache_hit") && !tree.contains("cache_churn"),
        "only the two leaves are missing: {tree}"
    );

    // A broken Source drops that Source; the others run, its provider's too.
    assert_eq!(value(&d, "good.v"), "g");
    assert_eq!(value(&d, "broken.v"), "");
    assert_eq!(value(&d, "both.a"), "o");
    assert_eq!(value(&d, "both.b"), "");

    // A file that does not parse drops that file; the files after it apply.
    assert_eq!(value(&d, "late.x"), "late");

    // What reads an excised unit is not excised: it reads absent at its use.
    assert_eq!(value(&d, "reader.of_good"), "g");
    assert_eq!(value(&d, "reader.of_broken"), "");
    assert_eq!(value(&d, "both.c"), "", "a call of an excised Source fails");

    // A plain read stays quiet; `-v` says why.
    let (out, err) = get(&d, &["scanline.cache_hit"]);
    assert_eq!((out.as_str(), err.as_str()), ("", ""));
    let (_, err) = get(&d, &["-v", "scanline.cache_hit"]);
    assert!(
        err.contains("now() is now _.now()")
            && err.contains("(excised: the template scanline.cache_hit)"),
        "{err}"
    );
    assert!(!err.contains("cache_churn"), "only its own leaf: {err}");
    let (_, err) = get(&d, &["-v", "broken.v"]);
    assert!(err.contains("(excised: the Source broken.main)"), "{err}");
    assert!(
        !err.contains("a typo?") && !err.contains("20-junk.toml"),
        "what took it out, alone: {err}"
    );
    let (_, err) = get(&d, &["-v", "both.c"]);
    assert!(
        !err.contains("(excised: the Source both.caller)"),
        "the caller is not excised: {err}"
    );
    let (_, err) = get(&d, &["-v", "nothing.here"]);
    assert!(
        err.contains("(excised: the file config(") && err.contains("20-junk.toml"),
        "a read that finds nothing hears of the file that may have held it: {err}"
    );

    // `comb check config` fails, naming every error and what it cost.
    let check = d
        .command(&d.home)
        .args(["check", "config"])
        .output()
        .unwrap();
    let report = String::from_utf8_lossy(&check.stdout);
    assert_eq!(check.status.code(), Some(2), "{report}");
    for cost in [
        "(excised: the template scanline.cache_hit)",
        "(excised: the template scanline.cache_churn)",
        "(excised: the Source broken.main)",
        "(excised: the Source both.bad)",
        "20-junk.toml): TOML parse error",
    ] {
        assert!(report.contains(cost), "{cost} in\n{report}");
    }
    assert!(!report.contains("both.caller"), "{report}");

    // `comb status` counts them.
    let status = d.command(&d.home).arg("status").output().unwrap();
    let warned = String::from_utf8_lossy(&status.stderr);
    assert!(
        warned.contains("config: the running configuration has 5 error(s): 5 unit(s) excised"),
        "{warned}"
    );
}

/// Rewrite `path` in one rename, stamped into the future, so the watch sees
/// it once whatever the clock's granularity.
fn rewrite(path: &Path, body: &str) {
    crate::seed::rewrite(path, body);
}

fn config_toml(d: &TestDaemon) -> PathBuf {
    d.xdg.join("beachcomber/config.toml")
}

/// A reload: a unit that breaks keeps its last good definition, a good
/// change beside it applies, a new broken unit is excised, and a fixed unit
/// comes back.
#[test]
fn a_reload_keeps_what_broke_at_its_last_good_definition() {
    let socket = IsolatedSocket::new();
    let home = socket.dir.path().join("home");
    let xdg = socket.dir.path().join("xdg");
    std::fs::create_dir_all(xdg.join("beachcomber")).unwrap();
    std::fs::write(
        xdg.join("beachcomber/config.toml"),
        stamped("[client.providers.r]\ntemplate.a = \"{{ 'a1' }}\"\ntemplate.b = \"{{ 'b1' }}\"\n"),
    )
    .unwrap();
    let d = TestDaemon::serve_in(socket, home, xdg);
    assert_eq!(value(&d, "r.a"), "a1");

    rewrite(
        &config_toml(&d),
        "[client.providers.r]\ntemplate.a = \"{{ now() }}\"\ntemplate.b = \"{{ 'b2' }}\"\n\
         template.c = \"{{ now() }}\"\n",
    );
    let wait = |key: &str, want: &str| {
        poll_until(
            key,
            want,
            Duration::from_secs(5),
            Duration::from_millis(10),
            || value(&d, key),
            |v| v == want,
        )
    };
    wait("r.b", "b2");
    assert_eq!(value(&d, "r.a"), "a1", "a broke: its last good definition");
    assert_eq!(value(&d, "r.c"), "", "c is new and broken: excised");
    let (_, err) = get(&d, &["-v", "r.c"]);
    assert!(err.contains("(excised: the template r.c)"), "{err}");
    let (_, err) = get(&d, &["-v", "r.a"]);
    assert!(
        err.contains("[warn] config:")
            && err.contains("(kept: the template r.a, its last good definition)"),
        "a kept unit answers, and says its file no longer does: {err}"
    );
    let status = d.command(&d.home).arg("status").output().unwrap();
    let warned = String::from_utf8_lossy(&status.stderr);
    assert!(
        warned.contains("2 error(s): 1 unit(s) excised, 1 kept at their last good definition"),
        "{warned}"
    );

    // Fixed, a comes back; c, still broken, stays out.
    rewrite(
        &config_toml(&d),
        "[client.providers.r]\ntemplate.a = \"{{ 'a3' }}\"\ntemplate.b = \"{{ 'b2' }}\"\n\
         template.c = \"{{ now() }}\"\n",
    );
    wait("r.a", "a3");
    assert_eq!(value(&d, "r.c"), "");
}

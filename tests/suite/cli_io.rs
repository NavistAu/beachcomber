//! `comb io <put key> <get key>`, and `comb get <get key> --stdin <put key>`:
//! put stdin, then read, in one call.

use crate::common::daemon::TestDaemon;

fn daemon() -> TestDaemon {
    let d = TestDaemon::serve();
    let put = |key: &str, data: &str| {
        d.comb(&d.home)
            .args(["put", "--global", key, data])
            .assert()
            .success();
    };
    // One template reads the put through `comb`, one reads the input itself.
    put("view:template.via_put", "\"{{ comb.sess.s1.n }}\"");
    put("view:template.via_input", "\"{{ input.n }}\"");
    put("view:template.fixed", "\"fixed\"");
    put("view:template.a", "\"leaf a\"");
    d
}

fn io(d: &TestDaemon, args: &[&str], stdin: &str) -> assert_cmd::assert::Assert {
    d.comb(&d.home)
        .arg("io")
        .args(args)
        .write_stdin(stdin)
        .assert()
}

fn out(a: &assert_cmd::assert::Assert) -> String {
    String::from_utf8_lossy(&a.get_output().stdout).into_owned()
}

fn err(a: &assert_cmd::assert::Assert) -> String {
    String::from_utf8_lossy(&a.get_output().stderr).into_owned()
}

const INPUT: &str = r#"{"session_id":"s1","n":5,"leaf":"a"}"#;

#[test]
fn the_put_is_visible_to_the_read_of_this_call() {
    let d = daemon();
    let a = io(&d, &["sess.{session_id}", "view.via_put"], INPUT).success();
    assert_eq!(out(&a), "5");
    // A later call's input replaces it, and is what it reads.
    let a = io(
        &d,
        &["sess.{session_id}", "view.via_put"],
        r#"{"session_id":"s1","n":6}"#,
    )
    .success();
    assert_eq!(out(&a), "6");
}

#[test]
fn a_template_reads_the_input_as_input() {
    let d = daemon();
    let a = io(&d, &["sess.{session_id}", "view.via_input"], INPUT).success();
    assert_eq!(out(&a), "5");
}

#[test]
fn the_get_key_is_filled_from_the_input_too() {
    let d = daemon();
    let a = io(&d, &["sess.{session_id}", "view.{leaf}"], INPUT).success();
    assert_eq!(out(&a), "leaf a");
}

#[test]
fn input_is_absent_on_an_ordinary_get() {
    let d = daemon();
    io(&d, &["sess.{session_id}", "view.fixed"], INPUT).success();
    let a = d
        .comb(&d.home)
        .args(["get", "--global", "--strict", "view.via_input"])
        .assert()
        .failure();
    assert_eq!(out(&a), "");
}

#[test]
fn bad_input_stores_nothing_and_still_renders() {
    let d = daemon();
    for bad in ["nope", "[1,2]"] {
        let a = io(&d, &["sess.x", "view.fixed"], bad).success();
        assert_eq!(out(&a), "fixed");
        assert_eq!(err(&a), "", "the reason is for -v");
    }
    let a = io(&d, &["sess.x", "view.fixed", "-v"], "nope").success();
    assert!(
        err(&a).contains("warning: input is not valid JSON"),
        "{}",
        err(&a)
    );
    let a = io(&d, &["sess.x", "view.fixed", "-v"], "[1]").success();
    assert!(err(&a).contains("not a JSON object"), "{}", err(&a));
    d.comb(&d.home)
        .args(["get", "--global", "--strict", "sess.x"])
        .assert()
        .failure();
}

#[test]
fn a_missing_placeholder_field_is_an_error_that_stores_and_renders_nothing() {
    let d = daemon();
    for (args, input) in [
        (["sess.{session_id}", "view.fixed"], r#"{"n":1}"#),
        (
            ["sess.{session_id}", "view.fixed"],
            r#"{"session_id":{"a":1}}"#,
        ),
        (["sess.s9", "view.{leaf}"], r#"{"n":1}"#),
    ] {
        let a = io(&d, &args, input).failure();
        assert_eq!(out(&a), "");
        assert!(err(&a).contains("error:"), "{}", err(&a));
    }
    d.comb(&d.home)
        .args(["get", "--global", "--strict", "sess.s9"])
        .assert()
        .failure();
}

#[test]
fn get_stdin_is_the_same_operation() {
    let d = daemon();
    for key in ["view.via_put", "view.via_input", "view.{leaf}"] {
        let spelled_io = io(&d, &["sess.{session_id}", key], INPUT).success();
        let spelled_get = d
            .comb(&d.home)
            .args(["get", key, "--stdin", "sess.{session_id}"])
            .write_stdin(INPUT)
            .assert()
            .success();
        assert_eq!(out(&spelled_io), out(&spelled_get), "{key}");
    }
}

#[test]
fn io_is_global_unless_a_path_is_given() {
    let d = daemon();
    let dir = d.home.join("proj");
    std::fs::create_dir_all(&dir).unwrap();
    d.comb(&dir)
        .args(["io", "sess.{session_id}", "view.via_put"])
        .write_stdin(INPUT)
        .assert()
        .success();
    // Put at the global entry: a plain read from the directory sees it.
    let a = d.comb(&dir).args(["get", "sess.s1.n"]).assert().success();
    assert_eq!(out(&a), "5");
    d.comb(&dir)
        .args(["io", "scoped.{session_id}", "view.fixed", "--path", "."])
        .write_stdin(INPUT)
        .assert()
        .success();
    d.comb(&d.home)
        .args(["get", "--global", "--strict", "scoped.s1.n"])
        .assert()
        .failure();
    let a = d.comb(&dir).args(["get", "scoped.s1.n"]).assert().success();
    assert_eq!(out(&a), "5");
}

/// The put's expiry as the daemon reports it: a ttl put is a lifecycle entry
/// whose `poll.interval` is the ttl.
fn ttl_of(d: &TestDaemon, key: &str) -> String {
    out(&d
        .comb(&d.home)
        .args(["get", "--global", key])
        .assert()
        .success())
}

#[test]
fn io_ttl_expires_the_put_and_without_it_the_put_is_static() {
    let d = daemon();
    io(
        &d,
        &["--ttl", "15s", "sess.{session_id}", "view.fixed"],
        INPUT,
    )
    .success();
    assert_eq!(ttl_of(&d, "sess:cache.s1.n.poll.interval"), "15s");
    // A re-put without --ttl drops the expiry.
    io(&d, &["sess.{session_id}", "view.fixed"], INPUT).success();
    assert_eq!(ttl_of(&d, "sess:cache.s1.n.poll.interval"), "");
}

#[test]
fn get_stdin_ttl_is_the_same_put() {
    let d = daemon();
    d.comb(&d.home)
        .args([
            "get",
            "--stdin",
            "sess.{session_id}",
            "--ttl",
            "15s",
            "view.fixed",
        ])
        .write_stdin(INPUT)
        .assert()
        .success();
    assert_eq!(ttl_of(&d, "sess:cache.s1.n.poll.interval"), "15s");
}

#[test]
fn a_bad_ttl_is_refused_and_the_flags_need_a_put() {
    let d = daemon();
    let a = io(&d, &["--ttl", "500ms", "sess.x", "view.fixed"], INPUT).failure();
    assert!(
        err(&a).contains("--ttl: must be a whole number of seconds"),
        "{}",
        err(&a)
    );
    d.comb(&d.home)
        .args(["get", "--global", "--ttl", "15s", "view.fixed"])
        .assert()
        .failure();
    d.comb(&d.home)
        .args(["get", "--global", "--persist", "view.fixed"])
        .assert()
        .failure();
}

#[test]
fn io_persist_survives_a_daemon_restart() {
    use crate::common::daemon::TestDaemon;
    use crate::common::socket::IsolatedSocket;
    let base = tempfile::TempDir::new().unwrap();
    let root = base.path().canonicalize().unwrap();
    let (home, xdg) = (root.join("home"), root.join("xdg"));
    let serve = || TestDaemon::serve_in_process(IsolatedSocket::new(), home.clone(), xdg.clone());
    {
        let d = serve();
        io(&d, &["--persist", "sess.{session_id}", "view.fixed"], INPUT).success();
        io(&d, &["sess.other", "view.fixed"], INPUT).success();
    }
    let d = serve();
    let a = d
        .comb(&home)
        .args(["get", "--global", "sess.s1.n"])
        .assert()
        .success();
    assert_eq!(out(&a), "5");
    let a = d
        .comb(&home)
        .args(["get", "--global", "sess:cache.s1.n.persist"])
        .assert()
        .success();
    assert_eq!(out(&a), "true");
}

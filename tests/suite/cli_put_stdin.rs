//! `comb put <key> -` reads the data from stdin, within a size and a time bound.

use crate::common::daemon::TestDaemon;
use std::process::Stdio;

fn get(d: &TestDaemon, args: &[&str]) -> String {
    let out = d.comb(&d.home).arg("get").args(args).assert().success();
    String::from_utf8(out.get_output().stdout.clone()).unwrap()
}

#[test]
fn put_dash_reads_the_data_from_stdin() {
    let d = TestDaemon::serve();
    d.comb(&d.home)
        .args(["put", "app", "-", "--global"])
        .write_stdin("{\"n\":7}\n")
        .assert()
        .success();
    assert_eq!(get(&d, &["app.n", "--global"]), "7");
}

#[test]
fn put_dash_takes_the_same_flags_and_judges_json_as_inline_data_is() {
    let d = TestDaemon::serve();
    let out = d
        .comb(&d.home)
        .args(["put", "app", "-", "--global"])
        .write_stdin("{not json")
        .assert()
        .failure();
    let err = String::from_utf8_lossy(&out.get_output().stderr).into_owned();
    assert!(err.contains("invalid JSON"), "{err}");
}

#[test]
fn stdin_over_a_megabyte_is_refused_naming_the_bound() {
    let d = TestDaemon::serve();
    let big = format!("{{\"a\":\"{}\"}}", "x".repeat(1 << 20));
    let out = d
        .comb(&d.home)
        .args(["put", "app", "-", "--global"])
        .write_stdin(big)
        .assert()
        .failure();
    let err = String::from_utf8_lossy(&out.get_output().stderr).into_owned();
    assert!(err.contains("1048576-byte limit"), "{err}");
}

#[test]
fn stdin_that_never_ends_is_refused_naming_the_bound() {
    let d = TestDaemon::serve();
    let mut child = d
        .command(&d.home)
        .args(["put", "app", "-", "--global"])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // `wait` closes the child's stdin, so hold it: only the bound ends the call.
    let _open = child.stdin.take();
    let status = child.wait().unwrap();
    let mut err = String::new();
    std::io::Read::read_to_string(&mut child.stderr.take().unwrap(), &mut err).unwrap();
    assert!(!status.success());
    assert!(err.contains("did not reach EOF within 1s"), "{err}");
}

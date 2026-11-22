//! A Source looping over files with `fromjson(strict=false)`: one file caught
//! mid-write is absent and a warning at `comb get -v`; the others stay current.
//! Strict `fromjson` fails the whole run.

use crate::common::daemon::TestDaemon;
use crate::common::socket::IsolatedSocket;

fn daemon(strict: &str) -> (TestDaemon, std::path::PathBuf) {
    let socket = IsolatedSocket::new();
    let home = socket.dir.path().join("home");
    let xdg = socket.dir.path().join("xdg");
    std::fs::create_dir_all(xdg.join("beachcomber")).unwrap();
    let dir = home.join("reg");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.json"), r#"{"n": 1}"#).unwrap();
    std::fs::write(dir.join("b.json"), r#"{"n": 2}"#).unwrap();
    std::fs::write(dir.join("c.json"), r#"{"n": 3, "half-written"#).unwrap();
    std::fs::write(
        xdg.join("beachcomber").join("config.toml"),
        format!(
            r#"
[daemon.providers.reg.sources.main]
data = "{{{{ '{dir}/*.json' | glob }}}}"
result.total = """
{{%- set ns = namespace(n=0) -%}}
{{%- for f in data -%}}
  {{%- set j = (f | read) | fromjson({strict}) -%}}
  {{%- if j -%}}{{%- set ns.n = ns.n + j.n -%}}{{%- endif -%}}
{{%- endfor -%}}{{{{ ns.n }}}}"""
"#,
            dir = dir.display()
        ),
    )
    .unwrap();
    (TestDaemon::serve_in(socket, home.clone(), xdg), home)
}

#[test]
fn a_malformed_file_is_absent_and_warned_the_rest_resolve() {
    let (d, home) = daemon("strict=false");
    let out = d
        .comb(&home)
        .args(["get", "reg.total", "-v", "-f", "json"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "3");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("\"warn\"") && err.contains("half-written"),
        "{err}"
    );
}

#[test]
fn strict_fromjson_still_fails_the_run() {
    let (d, home) = daemon("");
    let out = d.comb(&home).args(["get", "reg.total"]).output().unwrap();
    assert_ne!(String::from_utf8_lossy(&out.stdout).trim(), "3");
}

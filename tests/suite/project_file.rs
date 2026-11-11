//! `.comb.toml`: a project's config for its directory and below, applied as a layer nearer
//! than the user's, its acting calls off until `comb trust` approves its exact content.

use crate::common::daemon::TestDaemon;
use crate::common::socket::IsolatedSocket;
use std::path::{Path, PathBuf};

fn daemon() -> (TestDaemon, PathBuf) {
    let socket = IsolatedSocket::new();
    let home = socket.dir.path().join("home");
    let xdg = socket.dir.path().join("xdg");
    std::fs::create_dir_all(xdg.join("beachcomber")).unwrap();
    for d in ["a/sub", "b", "c", "d", "e", "f/sub", "g", "h/sub"] {
        std::fs::create_dir_all(home.join("ws").join(d)).unwrap();
    }
    std::fs::write(
        xdg.join("beachcomber").join("config.toml"),
        "[client.providers.pt]\ntemplate.tools = \"every tool\"\n\
         [daemon.providers.us.sources.s]\ndata = \"{{ 'user' }}\"\nresult.v = \"{{ data }}\"\n",
    )
    .unwrap();
    (TestDaemon::serve_in(socket, home.clone(), xdg), home)
}

/// The cases, one daemon between them: each in a directory of its own under `~/ws`.
#[test]
fn the_cases_share_one_daemon() {
    let (d, home) = daemon();
    a_project_file_is_a_nearer_layer_for_its_directory_and_below(&d, &home);
    untrusted_its_acting_calls_fail_naming_comb_trust_and_trusted_they_run(&d, &home);
    an_include_is_in_the_closure_and_a_removed_file_drops_its_layer(&d, &home);
    comb_trust_reviews_and_refuses_without_a_terminal(&d, &home);
    a_cached_leaf_keeps_its_last_value_once_its_file_is_untrusted(&d, &home);
    a_project_file_defines_sources_for_its_directory_and_below(&d, &home);
    a_watch_stream_sees_a_project_file_edit(&d, &home);
    a_project_file_redefines_a_users_source_beneath_it_alone(&d, &home);
}

fn get(d: &TestDaemon, cwd: &Path, key: &str) -> std::process::Output {
    d.comb(cwd).args(["get", key]).output().unwrap()
}

fn text(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn err(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Approve `file` as `comb trust` would, in the registry the daemon over `home` reads.
fn approve(home: &Path, file: &Path) {
    let mut reg =
        beachcomber::trust::Registry::load(home.join(".local/state/beachcomber/trust.json"))
            .unwrap();
    let read = beachcomber::project::read(&reg, file, home.to_str()).unwrap();
    reg.approve(
        &read.closure,
        beachcomber::trust::How::Api {
            note: "test".into(),
        },
        true,
    )
    .unwrap();
}

fn a_project_file_is_a_nearer_layer_for_its_directory_and_below(d: &TestDaemon, home: &Path) {
    let a = home.join("ws/a");
    std::fs::write(
        a.join(".comb.toml"),
        "[client.providers.pt]\ntemplate.tools = \"node {{ 1 + 1 }}\"\n\
         [daemon]\nlog_level = \"debug\"\n",
    )
    .unwrap();
    assert_eq!(text(&get(d, home, "pt.tools")), "every tool");
    assert_eq!(text(&get(d, &a, "pt.tools")), "node 2");
    assert_eq!(text(&get(d, &a.join("sub"), "pt.tools")), "node 2");
    assert_eq!(text(&get(d, &home.join("ws/b"), "pt.tools")), "every tool");

    // A read-only edit applies at once, untrusted as it is.
    std::fs::write(
        a.join(".comb.toml"),
        "[client.providers.pt]\ntemplate.tools = \"node and go\"\n[daemon]\nlog_level = \"x\"\n",
    )
    .unwrap();
    assert_eq!(text(&get(d, &a, "pt.tools")), "node and go");

    // What it may not set is a warning on -v, never on stdout.
    let out = d
        .comb(&a)
        .args(["get", "-v", "-f", "json", "pt.tools"])
        .output()
        .unwrap();
    assert_eq!(text(&out).trim_end(), "\"node and go\"");
    let e = err(&out);
    assert!(e.contains("log_level is ignored"), "{e}");
    assert!(
        e.contains("not trusted, its acting calls are off: comb trust ~/ws/a/.comb.toml"),
        "{e}"
    );
}

fn untrusted_its_acting_calls_fail_naming_comb_trust_and_trusted_they_run(
    d: &TestDaemon,
    home: &Path,
) {
    let b = home.join("ws/b");
    let file = b.join(".comb.toml");
    std::fs::write(
        &file,
        "[client.providers.px]\ntemplate.cmd = \"{{ _.exec('echo ran') | trim }}\"\n\
         template.plain = \"read-only\"\n",
    )
    .unwrap();
    let out = get(d, &b, "px.cmd");
    assert!(!out.status.success());
    // Said once, the command that fixes it beside it.
    let e = err(&out);
    assert!(
        e.contains("exec() is off: ~/ws/b/.comb.toml is not trusted\n")
            && e.contains("  comb trust ~/ws/b/.comb.toml")
            && e.contains("comb get px.cmd -v"),
        "{e}"
    );
    assert_eq!(text(&get(d, &b, "px.plain")), "read-only");

    approve(home, &file);
    assert_eq!(text(&get(d, &b, "px.cmd")), "ran");

    // An edit, however small, turns the acting calls off until approved again.
    std::fs::write(
        &file,
        "[client.providers.px]\ntemplate.cmd = \"{{ _.exec('echo ran') | trim }}\"\n\
         template.plain = \"edited\"\n",
    )
    .unwrap();
    assert!(!get(d, &b, "px.cmd").status.success());
    assert_eq!(text(&get(d, &b, "px.plain")), "edited");
    approve(home, &file);
    assert_eq!(text(&get(d, &b, "px.cmd")), "ran");
}

fn an_include_is_in_the_closure_and_a_removed_file_drops_its_layer(d: &TestDaemon, home: &Path) {
    let c = home.join("ws/c");
    std::fs::create_dir_all(c.join(".comb")).unwrap();
    std::fs::write(
        c.join(".comb/extra.toml"),
        "[client.providers.pi]\ntemplate.cmd = \"{{ _.exec('echo inc') | trim }}\"\n",
    )
    .unwrap();
    std::fs::write(c.join(".comb.toml"), "include = [\".comb/*.toml\"]\n").unwrap();
    assert!(!get(d, &c, "pi.cmd").status.success());
    approve(home, &c.join(".comb.toml"));
    assert_eq!(text(&get(d, &c, "pi.cmd")), "inc");

    // The included file is part of what was approved.
    std::fs::write(
        c.join(".comb/extra.toml"),
        "[client.providers.pi]\ntemplate.cmd = \"{{ _.exec('echo changed') | trim }}\"\n",
    )
    .unwrap();
    let out = get(d, &c, "pi.cmd");
    assert!(err(&out).contains("is not trusted"), "{}", err(&out));

    // Gone, its layer goes: the user's own template answers again.
    std::fs::write(
        c.join(".comb.toml"),
        "[client.providers.pt]\ntemplate.tools = \"c's\"\n",
    )
    .unwrap();
    assert_eq!(text(&get(d, &c, "pt.tools")), "c's");
    std::fs::remove_file(c.join(".comb.toml")).unwrap();
    assert_eq!(text(&get(d, &c, "pt.tools")), "every tool");
}

fn comb_trust_reviews_and_refuses_without_a_terminal(d: &TestDaemon, home: &Path) {
    let e = home.join("ws/e");
    let file = e.join(".comb.toml");
    std::fs::write(
        &file,
        "[client.providers.pr]\ntemplate.cmd = \"{{ _.exec('ls') }}\"\ntemplate.t = \"x\"\n",
    )
    .unwrap();
    let out = d.comb(&e).args(["trust", ".comb.toml"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2), "no terminal: refused");
    let review = text(&out);
    assert!(
        review.contains("pr:template") && review.contains("! exec"),
        "{review}"
    );
    assert!(
        review.contains("not trusted (never approved here)"),
        "{review}"
    );
    assert!(err(&out).contains("no terminal"), "{}", err(&out));

    approve(home, &file);
    std::fs::write(
        &file,
        "[client.providers.pr]\ntemplate.cmd = \"{{ _.exec('ls -a') }}\"\ntemplate.t = \"x\"\n",
    )
    .unwrap();
    let review = text(&d.comb(&e).args(["trust", ".comb.toml"]).output().unwrap());
    assert!(
        review.contains("~ cmd") && review.contains("was"),
        "{review}"
    );
    assert!(review.contains("changed since it was trusted"), "{review}");

    let list = text(&d.comb(&e).args(["trust", "--list"]).output().unwrap());
    assert!(
        list.contains("changed") && list.contains("ws/e/.comb.toml"),
        "{list}"
    );
    d.comb(&e)
        .args(["untrust", ".comb.toml"])
        .assert()
        .success();
    let list = text(&d.comb(&e).args(["trust", "--list"]).output().unwrap());
    assert!(!list.contains("ws/e/.comb.toml"), "{list}");
}

fn a_cached_leaf_keeps_its_last_value_once_its_file_is_untrusted(d: &TestDaemon, home: &Path) {
    let dir = home.join("ws/d");
    let file = dir.join(".comb.toml");
    std::fs::write(
        &file,
        "[client.providers.pm]\ntemplate.v = \"{{ 'echo one' | cache() | exec | trim }}\"\n",
    )
    .unwrap();
    approve(home, &file);
    assert_eq!(text(&get(d, &dir, "pm.v")), "one");
    std::fs::write(
        &file,
        "[client.providers.pm]\ntemplate.v = \"{{ 'echo two' | cache() | exec | trim }}\"\n",
    )
    .unwrap();
    let out = d.comb(&dir).args(["get", "-v", "pm.v"]).output().unwrap();
    assert!(out.status.success());
    assert_eq!(text(&out), "one");
    assert!(err(&out).contains("its last value stands"), "{}", err(&out));
}

const SOURCES: &str = "[daemon.providers.proj.sources.v]\ndata = \"{{ 'read-only' }}\"\n\
                       result.v = \"{{ data }}\"\n\
                       [daemon.providers.proj.sources.x]\n\
                       data = \"{{ _.exec('echo ran') | trim }}\"\nresult.x = \"{{ data }}\"\n";

fn a_project_file_defines_sources_for_its_directory_and_below(d: &TestDaemon, home: &Path) {
    let f = home.join("ws/f");
    let file = f.join(".comb.toml");
    std::fs::write(&file, SOURCES).unwrap();

    // Untrusted, a Source reads; one that acts fails, as a failed run does (no value), naming
    // the file to trust.
    assert_eq!(text(&get(d, &f, "proj.v")), "read-only");
    assert_eq!(text(&get(d, &f.join("sub"), "proj.v")), "read-only");
    let out = d.comb(&f).args(["get", "-v", "proj.x"]).output().unwrap();
    assert_eq!(text(&out), "", "{}", err(&out));
    assert!(
        err(&out).contains("comb trust ~/ws/f/.comb.toml"),
        "{}",
        err(&out)
    );
    // Outside its directory the Source is nowhere.
    let out = get(d, &home.join("ws/g"), "proj.v");
    assert_eq!(text(&out), "", "{}", err(&out));

    // The review lists each Source leaf, the acting one marked.
    let review = text(&d.comb(&f).args(["trust", ".comb.toml"]).output().unwrap());
    assert!(
        review.contains("proj:source") && review.contains("! exec"),
        "{review}"
    );

    approve(home, &file);
    assert_eq!(text(&get(d, &f, "proj.x")), "ran");

    // An edit re-evaluates against the new text with the acting calls off: the read-only
    // Source takes the edit, the acting one keeps its last good value.
    std::fs::write(&file, SOURCES.replace("read-only", "edited")).unwrap();
    assert_eq!(text(&get(d, &f, "proj.v")), "edited");
    let out = d.comb(&f).args(["get", "-v", "proj.x"]).output().unwrap();
    assert_eq!(text(&out), "ran", "{}", err(&out));

    // Gone, its Sources go with it.
    std::fs::remove_file(&file).unwrap();
    assert_eq!(text(&get(d, &f, "proj.v")), "");
}

fn a_watch_stream_sees_a_project_file_edit(d: &TestDaemon, home: &Path) {
    use std::io::BufRead;
    let g = home.join("ws/g");
    let file = g.join(".comb.toml");
    std::fs::write(
        &file,
        "[client.providers.pt]\ntemplate.tools = \"before\"\n",
    )
    .unwrap();
    assert_eq!(text(&get(d, &g, "pt.tools")), "before");
    let mut child = d
        .command(&g)
        .args(["watch", "pt.tools"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let stdout = child.stdout.take().unwrap();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stdout)
            .lines()
            .map_while(Result::ok)
        {
            let _ = tx.send(line);
        }
    });
    let first = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
    assert!(first.contains("before"), "{first}");
    // No read beneath it: the watch on the file is what sees the edit.
    std::fs::write(&file, "[client.providers.pt]\ntemplate.tools = \"after\"\n").unwrap();
    let seen = (0..20)
        .map_while(|_| rx.recv_timeout(std::time::Duration::from_secs(5)).ok())
        .any(|line| line.contains("after"));
    let _ = child.kill();
    let _ = child.wait();
    assert!(seen, "the stream saw the edit");
}

fn a_project_file_redefines_a_users_source_beneath_it_alone(d: &TestDaemon, home: &Path) {
    let h = home.join("ws/h");
    assert_eq!(text(&get(d, &h, "us.v")), "user");
    std::fs::write(
        h.join(".comb.toml"),
        "[daemon.providers.us.sources.s]\ndata = \"{{ 'project' }}\"\n",
    )
    .unwrap();
    assert_eq!(text(&get(d, &h.join("sub"), "us.v")), "project");
    assert_eq!(text(&get(d, &h, "us.v")), "project");
    assert_eq!(text(&get(d, home, "us.v")), "user");
    assert_eq!(text(&get(d, &home.join("ws/b"), "us.v")), "user");

    // The user's config edited: the project file's Source stands over the new one as over the
    // old, and the new one is the user's everywhere else.
    let config = home.parent().unwrap().join("xdg/beachcomber/config.toml");
    let was = std::fs::read_to_string(&config).unwrap();
    crate::common::mtime::write_ahead(&config, &was.replace("'user'", "'edited'"));
    crate::common::poll::poll_until_eq(
        "the user's edit in force",
        std::time::Duration::from_secs(10),
        std::time::Duration::from_millis(20),
        || text(&get(d, home, "us.v")),
        "edited".to_string(),
    );
    assert_eq!(text(&get(d, &h, "us.v")), "project");
    std::fs::remove_file(h.join(".comb.toml")).unwrap();
    assert_eq!(text(&get(d, &h, "us.v")), "edited");
}

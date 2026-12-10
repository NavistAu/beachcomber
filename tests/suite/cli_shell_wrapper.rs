//! `eval "$(comb init <shell>)"`: the `comb` function answers `get` and
//! `eval` through the shared resolver, and what it prints and exits with is
//! the binary's, byte for byte. Each case runs both ways in one real shell
//! against one daemon; a shell this machine lacks (or a bash before 4.4,
//! which the wrapper leaves alone) is skipped.

use crate::common::daemon::TestDaemon;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The first `name` on this process's `PATH` that `ok` accepts.
fn find_shell(name: &str, ok: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(name))
        .find(|p| {
            p.is_file()
                && Command::new(p)
                    .args(["-c", ok])
                    .output()
                    .is_ok_and(|o| o.status.success())
        })
}

/// Each case: the binary's stdout, stderr and status, then the wrapper's,
/// then which path answered. `check_sent` runs a warm-up call first so the
/// second call reports what it sent (`learned` vs `full`).
const CASES: &str = r#"
check() {
  local a b
  a=$(command comb "$@" 2>&1; echo "rc=$?")
  b=$(comb "$@" 2>&1; echo "rc=$?")
  # `$(...)` runs the wrapper in a subshell; one call in the shell itself
  # records `_comb_via`.
  comb "$@" >/dev/null 2>&1
  if [[ "$a" == "$b" ]]; then printf 'same via=%s sent=%s: %s\n' "$_comb_via" "${_comb_sent:-}" "$*"; else printf 'DIFF: %s\n  binary:  %s\n  wrapper: %s\n' "$*" "$a" "$b"; fi
}
check_sent() {
  local a b
  a=$(command comb "$@" 2>&1; echo "rc=$?")
  b=$(comb "$@" 2>&1; echo "rc=$?")
  comb "$@" >/dev/null 2>&1
  _comb_sent=
  comb "$@" >/dev/null 2>&1
  if [[ "$a" == "$b" ]]; then printf 'same via=%s sent=%s: %s\n' "$_comb_via" "${_comb_sent:-}" "$*"; else printf 'DIFF: %s\n  binary:  %s\n  wrapper: %s\n' "$*" "$a" "$b"; fi
}
export ODD=$'multi\nline "q" $x \\ \001 é'
check eval '{{ env.ODD }}'
check_sent get hostname.name
check get -f json hostname
check get nosuch.provider
check --strict get nosuch.provider
check get bogus..key
check_sent eval '{{ hostname.name | upper }}'
check g.j hostname
UNEXPORTED=1 check eval '{{ env.UNEXPORTED }}'
NOT_EXPORTED=x; check eval '{{ env.NOT_EXPORTED | default("unset") }}'
check_sent eval "{{ 'echo ran' | exec() }}"
check_sent eval '{{ env.ODD | length }}'
check_sent eval '{{ env | length > 0 }}'
export out=USER_OUT mode=USER_MODE k=USER_K t=USER_T
check eval '{{ env.out }}|{{ env.mode }}|{{ env.k }}|{{ env.t }}'
cd /tmp && check eval '{{ "." | relpath("/") }}'; cd - >/dev/null
[[ -n ${BASH_VERSION-} ]] && { f() { :; }; export -f f; }
check eval '{{ "line\n" * 600 }}'
check eval '{{ env | length }}'
check eval '{{ env._ }}'
check get --no-such-flag
check --version
"#;

/// `comb_into VAR …` against `VAR=$(command comb …)`, in a function with
/// `VAR` local, as a prompt would call it.
const INTO: &str = r#"
into() {
  local v w r1 r2
  v=$(command comb "$@" 2>/dev/null); r1=$?
  comb_into w "$@" 2>/dev/null; r2=$?
  if [[ "$v|$r1" == "$w|$r2" ]]; then echo "into same via=$_comb_via: $*"; else echo "into DIFF: $*"; echo "  binary:  $v|$r1"; echo "  into:    $w|$r2"; fi
}
into get hostname.name
into get -f json hostname
into get nosuch.provider
into --strict get nosuch.provider
into get --no-such-flag
w=untouched; f() { local w; comb_into w get hostname.name; }; f; echo "into kept the caller's local: $w"
"#;

/// What can go wrong between a shell and the resolver, each recovered from.
const TROUBLE: &str = r#"
# A `$(comb …)` killed holding the token: the next prompt replaces it.
if [[ -n ${ZSH_VERSION-} ]]; then ( IFS= read -r -k 1 -u $_comb_l t ); else ( IFS= read -r -n 1 -u "$_comb_l" t ); fi
comb get hostname.name >/dev/null; echo "token lost: via=$_comb_via"
_comb_prompt; comb get hostname.name >/dev/null; echo "token replaced: via=$_comb_via"
# What a subshell learns reaches its parent at the next prompt.
( comb get nosuch.learned_in_a_subshell >/dev/null )
# The worker answers the shell first and the resolver, which keeps the map,
# a moment later: a prompt that comes sooner has it the prompt after. So
# prompt until it is there, for at most a few seconds.
learned=no
for i in {1..100}; do
  _comb_prompt
  [[ -n ${_comb_need[kget nosuch.learned_in_a_subshell]+set} ]] && { learned=yes; break; }
  sleep 0.05
done
echo "learned in a subshell: $learned"
# A frame the resolver cannot read: the call is not left hanging.
printf 'garbage\0' >&$_comb_q
comb get hostname.name >/dev/null; echo "garbled: via=$_comb_via"
_comb_prompt; comb get hostname.name >/dev/null; echo "garbled, next prompt: via=$_comb_via"
"#;

fn run(shell: &Path, name: &str) {
    let d = TestDaemon::spawn();
    let dir = Path::new(env!("CARGO_BIN_EXE_comb")).parent().unwrap();
    let cmd = d.command(&d.home);
    let path = std::env::join_paths(
        std::iter::once(dir.to_path_buf()).chain(std::env::split_paths(
            cmd.get_envs()
                .find(|(k, _)| *k == "PATH")
                .unwrap()
                .1
                .unwrap(),
        )),
    )
    .unwrap();
    let script = format!("eval \"$(comb init {name})\"\n{CASES}\n{INTO}\n{TROUBLE}");
    let out = Command::new(shell)
        .args(["-c", &script])
        .envs(
            cmd.get_envs()
                .filter_map(|(k, v)| v.map(|v| (k.to_owned(), v.to_owned()))),
        )
        .env("PATH", &path)
        .current_dir(&d.home)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{name} failed: {text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!text.contains("DIFF"), "{name}:\n{text}");
    let (into, rest): (Vec<&str>, Vec<&str>) = text.lines().partition(|l| l.starts_with("into"));
    assert_eq!(
        into,
        [
            "into same via=resolver: get hostname.name",
            "into same via=resolver: get -f json hostname",
            "into same via=resolver: get nosuch.provider",
            "into same via=resolver: --strict get nosuch.provider",
            "into same via=binary: get --no-such-flag",
            "into kept the caller's local: untouched",
        ],
        "{name}:\n{text}"
    );
    let (cases, trouble): (Vec<&str>, Vec<&str>) = rest
        .into_iter()
        .partition(|l| l.starts_with("same ") || l.starts_with("DIFF"));
    assert_eq!(
        trouble,
        [
            "token lost: via=binary",
            "token replaced: via=resolver",
            "learned in a subshell: yes",
            "garbled: via=binary",
            "garbled, next prompt: via=resolver",
        ],
        "{name}:\n{text}"
    );
    for line in cases {
        // `--version` is no read, and a usage error is the binary's to print:
        // the binary answers both. So it does a read needing bash's whole env
        // once a function is exported: only bash encodes those for a child.
        let exported_function = name == "bash"
            && (line.ends_with(": eval {{ env | length }}")
                || line.ends_with(": eval {{ env._ }}"));
        let binary = line.ends_with(": --version")
            || line.ends_with(": get --no-such-flag")
            || exported_function;
        let via = if binary { "binary" } else { "resolver" };
        assert!(
            line.starts_with(&format!("same via={via} ")),
            "{name}: {line}\n{text}"
        );
    }
    // A read sends what it read last time (`learned`); a command or the
    // whole `env` sends everything.
    for (case, sent) in [
        ("get hostname.name", "learned"),
        ("eval {{ hostname.name | upper }}", "learned"),
        ("eval {{ 'echo ran' | exec() }}", "full"),
        // Read once with the whole env, which named it: then sent by name.
        ("eval {{ env.ODD | length }}", "learned"),
        ("eval {{ env | length > 0 }}", "full"),
    ] {
        assert!(
            text.lines()
                .any(|l| l == format!("same via=resolver sent={sent}: {case}")),
            "{name}: {case} should send {sent}:\n{text}"
        );
    }
    assert_eq!(text.lines().count(), 31, "{name}:\n{text}");
    // The daemon goes with the test; the resolver follows it within a second.
}

/// With no daemon running the binary answers, so the daemon it starts has
/// the caller's whole env, never a worker's part of it. The script waits for
/// the stopped daemon to have exited (a zombie, since the test spawned it, or
/// gone), which closes the connection a worker kept to it.
fn no_daemon(shell: &Path, name: &str) {
    let d = TestDaemon::spawn();
    let dir = Path::new(env!("CARGO_BIN_EXE_comb")).parent().unwrap();
    let cmd = d.command(&d.home);
    let path = std::env::join_paths(
        std::iter::once(dir.to_path_buf()).chain(std::env::split_paths(
            cmd.get_envs()
                .find(|(k, _)| *k == "PATH")
                .unwrap()
                .1
                .unwrap(),
        )),
    )
    .unwrap();
    let script = format!(
        "eval \"$(comb init {name})\"\ncomb get hostname.name >/dev/null; echo \"up: via=$_comb_via\"\n\
         p=$(command comb kill 2>&1); p=${{p##*pid }}; p=${{p%%)*}}\n\
         while [[ $(ps -o stat= -p \"$p\") == [^Z]* ]]; do sleep 0.02; done\n\
         comb get hostname.name >/dev/null; echo \"down: via=$_comb_via\"\n\
         command comb kill >/dev/null 2>&1\n"
    );
    let out = Command::new(shell)
        .args(["-c", &script])
        .envs(
            cmd.get_envs()
                .filter_map(|(k, v)| v.map(|v| (k.to_owned(), v.to_owned()))),
        )
        .env("PATH", &path)
        .current_dir(&d.home)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        text.lines().collect::<Vec<_>>(),
        ["up: via=resolver", "down: via=binary"],
        "{name}:\n{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn bash_with_no_daemon_the_binary_starts_it() {
    if let Some(bash) = find_shell(
        "bash",
        "(( BASH_VERSINFO[0] * 100 + BASH_VERSINFO[1] >= 404 ))",
    ) {
        no_daemon(&bash, "bash");
    }
}

#[test]
fn zsh_with_no_daemon_the_binary_starts_it() {
    if let Some(zsh) = find_shell("zsh", "true") {
        no_daemon(&zsh, "zsh");
    }
}

#[test]
fn bash_wrapper_answers_as_the_binary_does() {
    match find_shell(
        "bash",
        "(( BASH_VERSINFO[0] * 100 + BASH_VERSINFO[1] >= 404 ))",
    ) {
        Some(bash) => run(&bash, "bash"),
        None => eprintln!("skipped: no bash 4.4 or later on PATH"),
    }
}

#[test]
fn zsh_wrapper_answers_as_the_binary_does() {
    match find_shell("zsh", "true") {
        Some(zsh) => run(&zsh, "zsh"),
        None => eprintln!("skipped: no zsh on PATH"),
    }
}

/// fish: the same comparisons in its own syntax. `set x (comb …)` already
/// forks nothing in fish, so there is no `comb_into`.
const FISH_CASES: &str = r#"
function check
    set -l a (command comb $argv 2>&1 | string collect -N); set -l ra $pipestatus[1]
    set -l b (comb $argv 2>&1 | string collect -N); set -l rb $pipestatus[1]
    comb $argv >/dev/null 2>&1
    if test "$a|$ra" = "$b|$rb"
        printf 'same via=%s sent=%s: %s\n' $_comb_via "$_comb_sent" "$argv"
    else
        printf 'DIFF: %s\n  binary:  %s|%s\n  wrapper: %s|%s\n' "$argv" "$a" $ra "$b" $rb
    end
end
function check_sent
    set -l a (command comb $argv 2>&1 | string collect -N); set -l ra $pipestatus[1]
    set -l b (comb $argv 2>&1 | string collect -N); set -l rb $pipestatus[1]
    comb $argv >/dev/null 2>&1
    set -g _comb_sent ''
    comb $argv >/dev/null 2>&1
    if test "$a|$ra" = "$b|$rb"
        printf 'same via=%s sent=%s: %s\n' $_comb_via "$_comb_sent" "$argv"
    else
        printf 'DIFF: %s\n  binary:  %s|%s\n  wrapper: %s|%s\n' "$argv" "$a" $ra "$b" $rb
    end
end
set -gx ODD (printf 'multi\nline "q" \\ \001 é')
check eval '{{ env.ODD }}'
check_sent get hostname.name
check get -f json hostname
check get nosuch.provider
check --strict get nosuch.provider
check eval '{{ hostname.name | upper }}'
check eval '{{ "line\n" * 600 }}'
check_sent eval "{{ 'echo ran' | exec() }}"
check_sent eval '{{ env | length }}'
set -gx MYPATH /a /b
set -gx MYLIST a b
check eval '{{ env.MYPATH }}|{{ env.MYLIST }}'
set -g NOT_EXPORTED x
check eval '{{ env.NOT_EXPORTED | default("unset") }}'
cd /tmp; and check eval '{{ "." | relpath("/") }}'; cd -
check get --no-such-flag
check --version
"#;

#[test]
fn fish_wrapper_answers_as_the_binary_does() {
    let Some(fish) = find_shell("fish", "true") else {
        eprintln!("skipped: no fish on PATH");
        return;
    };
    let d = TestDaemon::spawn();
    let dir = Path::new(env!("CARGO_BIN_EXE_comb")).parent().unwrap();
    let cmd = d.command(&d.home);
    let path = std::env::join_paths(
        std::iter::once(dir.to_path_buf()).chain(std::env::split_paths(
            cmd.get_envs()
                .find(|(k, _)| *k == "PATH")
                .unwrap()
                .1
                .unwrap(),
        )),
    )
    .unwrap();
    let script = format!("comb init fish | source\n{FISH_CASES}");
    let out = Command::new(&fish)
        .args(["--no-config", "-c", &script])
        .envs(
            cmd.get_envs()
                .filter_map(|(k, v)| v.map(|v| (k.to_owned(), v.to_owned()))),
        )
        .env("PATH", &path)
        .current_dir(&d.home)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        !text.contains("DIFF"),
        "fish:\n{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    for line in text.lines() {
        let binary = line.ends_with(": --version") || line.ends_with(": get --no-such-flag");
        let via = if binary { "binary" } else { "resolver" };
        assert!(
            line.starts_with(&format!("same via={via} ")),
            "fish: {line}\n{text}"
        );
    }
    assert_eq!(text.lines().count(), 14, "fish:\n{text}");
    for (case, sent) in [
        ("get hostname.name", "learned"),
        ("eval {{ 'echo ran' | exec() }}", "full"),
        ("eval {{ env | length }}", "full"),
    ] {
        assert!(
            text.lines()
                .any(|l| l == format!("same via=resolver sent={sent}: {case}")),
            "fish: {case} should send {sent}:\n{text}"
        );
    }
}

/// `comb init --install`: `$SHELL`'s rc file gets the line, once; a shell
/// named wins over `$SHELL`; one it cannot tell is an error naming the choices.
#[test]
fn init_install_adds_the_line_to_the_shells_rc_file_once() {
    let home = tempfile::tempdir().unwrap();
    let comb = |args: &[&str], shell: &str| {
        Command::new(env!("CARGO_BIN_EXE_comb"))
            .args(args)
            .env("HOME", home.path())
            .env("XDG_CONFIG_HOME", home.path().join(".config"))
            .env("SHELL", shell)
            .env_remove("ZDOTDIR")
            .output()
            .unwrap()
    };
    let out = comb(&["init", "--install"], "/bin/zsh");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let zshrc = std::fs::read_to_string(home.path().join(".zshrc")).unwrap();
    assert!(zshrc.ends_with("eval \"$(comb init zsh)\"\n"), "{zshrc}");
    let again = comb(&["init", "--install"], "/bin/zsh");
    assert!(String::from_utf8_lossy(&again.stdout).contains("already has comb init zsh"));
    assert_eq!(
        std::fs::read_to_string(home.path().join(".zshrc")).unwrap(),
        zshrc
    );

    let out = comb(&["init", "--install", "fish"], "/bin/zsh");
    assert!(out.status.success());
    let fish = std::fs::read_to_string(home.path().join(".config/fish/config.fish")).unwrap();
    assert!(fish.ends_with("comb init fish | source\n"), "{fish}");

    let out = comb(&["init", "--install"], "/usr/bin/tcsh");
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("bash|zsh|fish"));
}

/// The files and open fds a resolver of `dir`'s socket holds.
fn resolver_footprint(dir: &Path) -> (Vec<String>, Option<usize>) {
    let mut files: Vec<String> = std::fs::read_dir(dir)
        .map(|d| {
            d.filter_map(|e| e.ok()?.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    let pid = Command::new("pgrep")
        .args([
            "-f",
            &format!("{} resolver serve", dir.join("sock").display()),
        ])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.lines().next().map(str::to_string));
    let fds = pid.and_then(|pid| {
        if Path::new("/proc").join(&pid).is_dir() {
            std::fs::read_dir(format!("/proc/{pid}/fd"))
                .ok()
                .map(|d| d.count())
        } else {
            let out = Command::new("lsof").args(["-p", &pid]).output().ok()?;
            Some(String::from_utf8_lossy(&out.stdout).lines().count())
        }
    });
    (files, fds)
}

/// Several shells at once on one resolver, with a slow read beside fast ones
/// (the pool grows past one worker) and background calls in one shell (they
/// contend for its token, and the losers run the binary): every answer right,
/// none left waiting, and once the shells are gone, their FIFOs gone and the
/// resolver's fds back to what they were.
#[test]
fn shells_at_once_are_answered_right_and_leave_nothing_behind() {
    let d = TestDaemon::spawn();
    let dir = Path::new(env!("CARGO_BIN_EXE_comb")).parent().unwrap();
    let cmd = d.command(&d.home);
    let path = std::env::join_paths(
        std::iter::once(dir.to_path_buf()).chain(std::env::split_paths(
            cmd.get_envs()
                .find(|(k, _)| *k == "PATH")
                .unwrap()
                .1
                .unwrap(),
        )),
    )
    .unwrap();
    let run = |shell: &Path, script: String| {
        Command::new(shell)
            .args(["-c", &script])
            .envs(
                cmd.get_envs()
                    .filter_map(|(k, v)| v.map(|v| (k.to_owned(), v.to_owned()))),
            )
            .env("PATH", &path)
            .current_dir(&d.home)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    };
    let expected = String::from_utf8(
        d.command(&d.home)
            .args(["get", "hostname.name"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let loop_body = |n: usize| {
        format!(
            "bad=0; for ((i=0;i<{n};i++)); do v=$(comb get hostname.name); [[ \"$v\" == \"{}\" ]] || bad=$((bad+1)); \
             w=$(comb eval '{{{{ 1 + 1 }}}}'); [[ \"$w\" == 2 ]] || bad=$((bad+1)); done; echo \"bad=$bad\"",
            expected.trim_end()
        )
    };
    let bash = find_shell(
        "bash",
        "(( BASH_VERSINFO[0] * 100 + BASH_VERSINFO[1] >= 404 ))",
    );
    let zsh = find_shell("zsh", "true");
    let fish = find_shell("fish", "true");
    let Some(bash) = bash else {
        eprintln!("skipped: no bash 4.4 or later on PATH");
        return;
    };
    // Attach once first and wait for that shell to detach, so the baseline
    // footprint is taken with a warm resolver and zero attached shells.
    let warm = run(
        &bash,
        "eval \"$(comb init bash)\"; comb get hostname.name >/dev/null".into(),
    );
    assert!(warm.wait_with_output().unwrap().status.success());
    let sock_dir = d.socket.path.parent().unwrap().to_path_buf();
    let (_, fds_before) = crate::common::poll::poll_until(
        "the warm shell detaching",
        "no shell files",
        std::time::Duration::from_secs(5),
        std::time::Duration::from_millis(50),
        || resolver_footprint(&sock_dir),
        |(files, _)| !files.iter().any(|f| f.starts_with("shell-")),
    );

    let mut children = vec![
        (
            "bash",
            run(
                &bash,
                format!("eval \"$(comb init bash)\"; {}", loop_body(10)),
            ),
        ),
        // Background calls in one shell, with an exec() read beside them.
        (
            "bash-bg",
            run(
                &bash,
                format!(
                    "eval \"$(comb init bash)\"; for i in 1 2 3 4 5 6; do comb get hostname.name > /dev/null & done; \
                     comb eval \"{{{{ 'echo slow' | exec() }}}}\" >/dev/null; wait; {}",
                    loop_body(5)
                ),
            ),
        ),
    ];
    if let Some(zsh) = &zsh {
        children.push((
            "zsh",
            run(zsh, format!("eval \"$(comb init zsh)\"; {}", loop_body(10))),
        ));
    }
    if let Some(fish) = &fish {
        let want = expected.trim_end();
        children.push((
            "fish",
            run(
                fish,
                format!(
                    "comb init fish | source; set bad 0; for i in (seq 10); \
                     test (comb get hostname.name) = '{want}'; or set bad (math $bad + 1); \
                     test (comb eval '{{{{ 1 + 1 }}}}') = 2; or set bad (math $bad + 1); end; echo bad=$bad"
                ),
            ),
        ));
    }
    for (name, mut child) in children {
        crate::common::poll::poll_until(
            &format!("{name} finishing (else a call hung)"),
            "exited",
            std::time::Duration::from_secs(40),
            std::time::Duration::from_millis(20),
            || child.try_wait().unwrap().is_some(),
            |done| *done,
        );
        let out = child.wait_with_output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            text.trim_end().ends_with("bad=0"),
            "{name}: {text}{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    // Shells gone: the resolver lets their FIFOs go within a second or so.
    // The worker pool (at most 8 workers, 1 UnixStream fd each) may keep up to
    // 7 extra workers warm beyond the 1 started by the warm-up shell.
    let fd_bound = fds_before.map(|b| b + 7);
    let (files, fds) = crate::common::poll::poll_until(
        "the resolver letting the shells go",
        "no shell files, and fds bounded by the worker pool",
        std::time::Duration::from_secs(5),
        std::time::Duration::from_millis(100),
        || resolver_footprint(&sock_dir),
        |(files, fds)| !files.iter().any(|f| f.starts_with("shell-")) && *fds <= fd_bound,
    );
    eprintln!("resolver fds: {fds_before:?} before, {fds:?} after; files {files:?}");
    assert!(
        !files.iter().any(|f| f.starts_with("shell-")),
        "FIFOs left behind: {files:?}"
    );
    if let (Some(bound), Some(after)) = (fd_bound, fds) {
        assert!(
            after <= bound,
            "the resolver holds {after} fds (bound {bound}, baseline {fds_before:?})"
        );
    }
}

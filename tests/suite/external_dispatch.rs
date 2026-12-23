//! Integration tests for git-style external command dispatch (`comb <name> [args...]`).

use beachcomber::trust::{How, Registry};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

fn comb_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_comb"))
}

fn write_exec_script(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    let mut perms = fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).unwrap();
}

fn approve_file(state_home: &Path, file: &Path) {
    let trust_path = state_home.join("beachcomber").join("trust.json");
    let mut reg = Registry::load(&trust_path).unwrap();
    let closure = reg.closure(file).unwrap();
    reg.approve(
        &closure,
        How::Api {
            note: "test".into(),
        },
        false,
    )
    .unwrap();
}

/// Copy (or hard-link) `comb` into `dir/comb` so tests can place sibling binaries
/// beside it without touching `target/`.
fn copy_comb_into(dir: &Path) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    let dest = dir.join("comb");
    if fs::hard_link(comb_bin(), &dest).is_err() {
        fs::copy(comb_bin(), &dest).unwrap();
    }
    dest
}

struct TestEnv {
    _tmp: TempDir,
    data_home: PathBuf,
    state_home: PathBuf,
    config_home: PathBuf,
    cache_home: PathBuf,
    path_dir: PathBuf,
    sibling_dir: PathBuf,
    comb: PathBuf,
}

impl TestEnv {
    fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let data_home = tmp.path().join("data");
        let state_home = tmp.path().join("state");
        let config_home = tmp.path().join("config");
        let cache_home = tmp.path().join("cache");
        let path_dir = tmp.path().join("path_bin");
        let sibling_dir = tmp.path().join("sibling_bin");
        fs::create_dir_all(&data_home).unwrap();
        fs::create_dir_all(&state_home).unwrap();
        fs::create_dir_all(&config_home).unwrap();
        fs::create_dir_all(&cache_home).unwrap();
        fs::create_dir_all(&path_dir).unwrap();
        let comb = copy_comb_into(&sibling_dir);
        Self {
            _tmp: tmp,
            data_home,
            state_home,
            config_home,
            cache_home,
            path_dir,
            sibling_dir,
            comb,
        }
    }

    fn managed_bin_dir(&self) -> PathBuf {
        self.data_home.join("beachcomber").join("bin")
    }

    fn official_ditty_bin(&self, ditty: &str, bin_name: &str) -> PathBuf {
        let dir = self
            .data_home
            .join("beachcomber")
            .join("ditties")
            .join("cove")
            .join(ditty);
        fs::create_dir_all(dir.join("bin")).unwrap();
        fs::write(
            dir.join("ditty.toml"),
            format!("name = \"{ditty}\"\nversion = \"0.1.0\"\nauthor = \"https://github.com/NavistAu\"\n"),
        )
        .unwrap();
        fs::write(
            dir.join("record.json"),
            r#"{"origin":{"kind":"official_cove","repo":"NavistAu/beachcomber-cove","branch":"main"}}"#,
        )
        .unwrap();
        dir.join("bin").join(bin_name)
    }

    fn cmd(&self) -> Command {
        let mut c = Command::new(&self.comb);
        c.env("XDG_DATA_HOME", &self.data_home)
            .env("XDG_STATE_HOME", &self.state_home)
            .env("XDG_CONFIG_HOME", &self.config_home)
            .env("XDG_CACHE_HOME", &self.cache_home)
            .env("PATH", format!("{}:/usr/bin:/bin", self.path_dir.display()))
            .env_remove("BEACHCOMBER_SOCKET")
            .env_remove("BEACHCOMBER_ASCII")
            .env_remove("BEACHCOMBER_NO_EXEC")
            .env_remove("BEACHCOMBER_NO_AUTOSTART")
            .env_remove("BEACHCOMBER_STRICT")
            .env_remove("BEACHCOMBER_VERBOSE")
            .env_remove("NO_COLOR")
            .env_remove("CLICOLOR_FORCE");
        c
    }
}

#[test]
fn builtins_always_win_over_external_binaries() {
    let env = TestEnv::new();
    for name in ["status", "s", "d", "g"] {
        let bin = format!("comb-{name}");
        let managed = env.managed_bin_dir().join(&bin);
        write_exec_script(&managed, "echo EXTERNAL_HIT; exit 42");
        approve_file(&env.state_home, &managed);

        let on_path = env.path_dir.join(&bin);
        write_exec_script(&on_path, "echo EXTERNAL_HIT; exit 42");

        let sibling = env.sibling_dir.join(&bin);
        write_exec_script(&sibling, "echo EXTERNAL_HIT; exit 42");

        let out = env.cmd().args([name, "--help"]).output().unwrap();
        assert!(
            out.status.success(),
            "built-in `{name} --help` should succeed, got {:?}, stderr={}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            !stdout.contains("EXTERNAL_HIT"),
            "built-in `{name}` was shadowed by external binary"
        );
    }
}

#[test]
fn resolution_order_sibling_official_managed_path() {
    let env = TestEnv::new();

    // Level 4: PATH
    let path_bin = env.path_dir.join("comb-demo");
    write_exec_script(&path_bin, "echo from-path");

    // Level 3: Other installed ditty managed bin (approved)
    let managed_bin = env.managed_bin_dir().join("comb-demo");
    write_exec_script(&managed_bin, "echo from-managed");
    approve_file(&env.state_home, &managed_bin);

    // Level 2: Official NavistAu ditty managed bin (approved)
    let official_bin = env.official_ditty_bin("demo", "comb-demo");
    write_exec_script(&official_bin, "echo from-official");
    approve_file(&env.state_home, &official_bin);

    // Level 1: Sibling binary beside comb (no trust.json approval needed)
    let sibling_bin = env.sibling_dir.join("comb-demo");
    write_exec_script(&sibling_bin, "echo from-sibling");

    // 1. Sibling wins over everything
    let out = env.cmd().arg("demo").output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "from-sibling");

    // 2. Remove sibling -> official NavistAu ditty wins over managed bin and PATH
    fs::remove_file(&sibling_bin).unwrap();
    let out = env.cmd().arg("demo").output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "from-official");

    // 3. Remove official -> other managed bin wins over PATH
    fs::remove_file(&official_bin).unwrap();
    let out = env.cmd().arg("demo").output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "from-managed");

    // 4. Remove managed -> PATH wins (no trust.json approval needed)
    fs::remove_file(&managed_bin).unwrap();
    let out = env.cmd().arg("demo").output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "from-path");
}

#[test]
fn managed_bin_symlink_to_approved_ditty_target_executes() {
    let env = TestEnv::new();
    let target = env
        .data_home
        .join("beachcomber")
        .join("ditties")
        .join("thirdparty")
        .join("tool")
        .join("bin")
        .join("comb-symtool");
    write_exec_script(&target, "echo from-symlink-target");
    approve_file(&env.state_home, &target);

    fs::create_dir_all(env.managed_bin_dir()).unwrap();
    let link = env.managed_bin_dir().join("comb-symtool");
    std::os::unix::fs::symlink(&target, &link).unwrap();

    let out = env.cmd().arg("symtool").output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "from-symlink-target"
    );
}

#[test]
fn repointed_approved_managed_bin_to_another_approved_binary_is_refused() {
    let env = TestEnv::new();

    // Target B is a separate approved binary elsewhere.
    let target_b = env
        .data_home
        .join("beachcomber")
        .join("ditties")
        .join("other")
        .join("b")
        .join("bin")
        .join("comb-other");
    write_exec_script(&target_b, "echo FROM_TARGET_B");
    approve_file(&env.state_home, &target_b);

    // Case 1: Regular file approved at managed bin path, later replaced with a
    // symlink to approved target B -> must be refused (`Standing::Changed`).
    let managed = env.managed_bin_dir().join("comb-repoint");
    write_exec_script(&managed, "echo FROM_ORIGINAL");
    approve_file(&env.state_home, &managed);

    fs::remove_file(&managed).unwrap();
    std::os::unix::fs::symlink(&target_b, &managed).unwrap();

    let out = env.cmd().arg("repoint").output().unwrap();
    assert!(
        !out.status.success(),
        "replacing approved managed bin with symlink to another approved binary must be refused"
    );
    assert!(
        out.stdout.is_empty(),
        "repointed binary must not execute: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("modified since approval"),
        "expected modified-since-approval error on stderr, got: {stderr}"
    );

    // Case 2: Symlink approved at managed bin path pointing to target A, later
    // repointed to approved target B -> must also be refused (`Standing::Changed`).
    let target_a = env
        .data_home
        .join("beachcomber")
        .join("ditties")
        .join("other")
        .join("a")
        .join("bin")
        .join("comb-symrepoint");
    write_exec_script(&target_a, "echo FROM_TARGET_A");
    let managed_link = env.managed_bin_dir().join("comb-symrepoint");
    std::os::unix::fs::symlink(&target_a, &managed_link).unwrap();
    approve_file(&env.state_home, &managed_link);

    fs::remove_file(&managed_link).unwrap();
    std::os::unix::fs::symlink(&target_b, &managed_link).unwrap();

    let out = env.cmd().arg("symrepoint").output().unwrap();
    assert!(
        !out.status.success(),
        "repointing approved symlink to another approved binary must be refused"
    );
    assert!(
        out.stdout.is_empty(),
        "repointed symlink must not execute: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("modified since approval"),
        "expected modified-since-approval error on stderr, got: {stderr}"
    );
}

#[test]
fn managed_bin_refused_when_untrusted_or_modified() {
    let env = TestEnv::new();

    // Put a decoy on PATH too: untrusted managed bin must refuse, NOT fall through to PATH.
    let path_bin = env.path_dir.join("comb-guarded");
    write_exec_script(&path_bin, "echo PATH_FALLBACK");

    let managed_bin = env.managed_bin_dir().join("comb-guarded");
    write_exec_script(&managed_bin, "echo MANAGED_OK");

    // 1. Missing from trust.json -> refused
    let out = env.cmd().arg("guarded").output().unwrap();
    assert!(
        !out.status.success(),
        "untrusted managed bin must be refused"
    );
    assert!(
        out.stdout.is_empty(),
        "must not execute managed bin or fall through to PATH: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("trust") || stderr.contains("approved"),
        "expected trust error on stderr, got: {stderr}"
    );

    // 2. Approved in trust.json -> executes
    approve_file(&env.state_home, &managed_bin);
    let out = env.cmd().arg("guarded").output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "MANAGED_OK");

    // 3. Modified on disk after approval -> refused
    write_exec_script(&managed_bin, "echo TAMPERED");
    let out = env.cmd().arg("guarded").output().unwrap();
    assert!(
        !out.status.success(),
        "tampered managed bin must be refused"
    );
    assert!(
        out.stdout.is_empty(),
        "tampered managed bin must not execute: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("modified") || stderr.contains("changed") || stderr.contains("trust"),
        "expected tamper/trust error on stderr, got: {stderr}"
    );
}

#[test]
fn global_flags_forward_via_env_and_do_not_leak_into_argv() {
    let env = TestEnv::new();
    let script = env.path_dir.join("comb-foo");
    write_exec_script(
        &script,
        r#"printf 'ARGV=%s\n' "$*"
printf 'SOCKET=%s\n' "${BEACHCOMBER_SOCKET:-}"
printf 'ASCII=%s\n' "${BEACHCOMBER_ASCII:-}"
printf 'NO_EXEC=%s\n' "${BEACHCOMBER_NO_EXEC:-}"
printf 'NO_AUTOSTART=%s\n' "${BEACHCOMBER_NO_AUTOSTART:-}"
printf 'STRICT=%s\n' "${BEACHCOMBER_STRICT:-}"
printf 'VERBOSE=%s\n' "${BEACHCOMBER_VERBOSE:-}"
printf 'NO_COLOR=%s\n' "${NO_COLOR:-}"
printf 'CLICOLOR_FORCE=%s\n' "${CLICOLOR_FORCE:-}""#,
    );

    let out = env
        .cmd()
        .args([
            "--socket",
            "/tmp/x",
            "--ascii",
            "--no-exec",
            "--no-autostart",
            "--strict",
            "-vv",
            "--color",
            "never",
            "foo",
            "--bar",
            "baz",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("ARGV=--bar baz\n"), "{stdout}");
    assert!(stdout.contains("SOCKET=/tmp/x\n"), "{stdout}");
    assert!(stdout.contains("ASCII=1\n"), "{stdout}");
    assert!(stdout.contains("NO_EXEC=1\n"), "{stdout}");
    assert!(stdout.contains("NO_AUTOSTART=1\n"), "{stdout}");
    assert!(stdout.contains("STRICT=1\n"), "{stdout}");
    assert!(stdout.contains("VERBOSE=2\n"), "{stdout}");
    assert!(stdout.contains("NO_COLOR=1\n"), "{stdout}");
    assert!(stdout.contains("CLICOLOR_FORCE=\n"), "{stdout}");

    // `--color always` forwards CLICOLOR_FORCE=1 and clears NO_COLOR.
    let out = env
        .cmd()
        .env("NO_COLOR", "1")
        .args(["--color", "always", "foo", "--only"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("ARGV=--only\n"), "{stdout}");
    assert!(stdout.contains("NO_COLOR=\n"), "{stdout}");
    assert!(stdout.contains("CLICOLOR_FORCE=1\n"), "{stdout}");

    // Flags AFTER `<name>` (even if they share names with comb global flags)
    // pass verbatim into the external binary's argv and are not consumed by comb.
    let out = env
        .cmd()
        .args(["foo", "--ascii", "--socket", "/tmp/child", "-v"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("ARGV=--ascii --socket /tmp/child -v\n"),
        "{stdout}"
    );
    assert!(stdout.contains("ASCII=\n"), "{stdout}");
    assert!(stdout.contains("SOCKET=\n"), "{stdout}");
    assert!(stdout.contains("VERBOSE=\n"), "{stdout}");
}

#[test]
fn external_subcommand_with_dot_is_not_broken_by_rewrite_suffix() {
    let env = TestEnv::new();
    let script = env.path_dir.join("comb-foo.bar");
    write_exec_script(&script, "echo dotted-ok");

    let out = env.cmd().arg("foo.bar").output().unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "dotted-ok");
}

#[test]
fn path_traversal_in_external_command_name_is_refused() {
    let env = TestEnv::new();
    let out = env.cmd().arg("../evil").output().unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("invalid command name"),
        "expected invalid command name error, got: {stderr}"
    );
}

#[test]
fn exit_code_passes_through_from_external_command() {
    let env = TestEnv::new();
    let script = env.path_dir.join("comb-exitcode");
    write_exec_script(&script, "exit 37");

    let out = env.cmd().arg("exitcode").output().unwrap();
    assert_eq!(out.status.code(), Some(37));
}

#[test]
fn missing_comb_ui_on_non_tty_prints_install_hint_and_exits_nonzero() {
    let env = TestEnv::new();
    // Provide a stub `comb-ditty` sibling so `comb-ditty` is available.
    let ditty = env.sibling_dir.join("comb-ditty");
    write_exec_script(&ditty, "echo SHOULD_NOT_RUN; exit 0");

    let out = env.cmd().arg("ui").output().unwrap();
    assert!(!out.status.success(), "missing comb-ui must exit non-zero");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("comb-ui is not installed"),
        "expected missing comb-ui notice on stderr, got: {stderr}"
    );
    assert!(
        stderr.contains("comb ditty add comb/ui"),
        "expected `comb ditty add comb/ui` hint on stderr, got: {stderr}"
    );
}

//! Git-style external command dispatch (`comb <name> [args...]`).
//!
//! Resolves `comb-<name>` in precedence order:
//! 1. Sibling binary beside the running `comb` executable (direct `exec`).
//! 2. Official `NavistAu` ditties' managed binaries under
//!    `$XDG_DATA_HOME/beachcomber/ditties/cove/**/bin/comb-<name>` (verified
//!    against `trust.json`).
//! 3. Other installed ditties' managed binaries under
//!    `$XDG_DATA_HOME/beachcomber/bin/comb-<name>` (verified against
//!    `trust.json`).
//! 4. `PATH` lookup for `comb-<name>` (direct `exec`).
//!
//! Global flags parsed by `comb` before `<name>` are forwarded via
//! `BEACHCOMBER_*` / `COMB_THEME` / `NO_COLOR` / `CLICOLOR_FORCE` environment
//! variables and never injected into `<name>`'s argv.

use crate::cli::args::Cli;
use crate::cli::exit::Outcome;
use crate::cli::style::ColorChoice;
use crate::trust::Standing;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Known official ditties eligible for first-run install handoff via `comb-ditty`,
/// mapping `<command>` to its canonical path in `NavistAu/beachcomber-cove`.
const OFFICIAL_DITTIES: &[(&str, &str)] = &[("ui", "comb/ui"), ("tail", "comb/tail")];

/// Canonical HTTPS author URL reserved for official `NavistAu` ditties in `cove`.
const OFFICIAL_AUTHOR: &str = "https://github.com/NavistAu";

/// Branch pinned for official `NavistAu` ditties in `cove`.
const OFFICIAL_BRANCH: &str = "main";

#[derive(Debug, PartialEq, Eq)]
enum Resolved {
    /// Sibling beside `comb` or found on `PATH`: executes directly like `git-<cmd>`.
    Direct(PathBuf),
    /// Managed by a ditty: SHA-256 must match `trust.json` before `exec`.
    Managed(PathBuf),
}

/// Dispatch `comb <name> [args...]` to `comb-<name>`.
pub fn dispatch(cli: &Cli, args: &[OsString]) -> Outcome {
    let Some((first, rest)) = args.split_first() else {
        crate::cli::report::error("comb", "missing external command name");
        return Outcome::Error;
    };
    let name = match validate_command_name(first) {
        Ok(name) => name,
        Err(msg) => {
            crate::cli::report::error("comb", msg);
            return Outcome::Error;
        }
    };

    if let Some(resolved) = resolve_command(name) {
        return run_resolved(name, resolved, cli, rest);
    }

    if let Some((_, spec)) = OFFICIAL_DITTIES.iter().find(|(cmd, _)| *cmd == name) {
        return handle_missing_official_ditty(name, spec, cli, rest);
    }

    crate::cli::report::error(
        name,
        format_args!("unknown command (comb-{name} not found)"),
    );
    Outcome::Error
}

fn validate_command_name(raw: &OsString) -> Result<&str, String> {
    let name = raw
        .to_str()
        .ok_or_else(|| "external command name is not valid UTF-8".to_string())?;
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
    {
        return Err(format!("invalid command name '{name}'"));
    }
    Ok(name)
}

fn data_dir() -> PathBuf {
    let xdg = xdg::BaseDirectories::with_prefix("beachcomber");
    xdg.get_data_home().unwrap_or_else(|| {
        let home = std::env::var("HOME").unwrap_or_default();
        PathBuf::from(format!("{home}/.local/share/beachcomber"))
    })
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file())
}

fn resolve_command(name: &str) -> Option<Resolved> {
    let bin_name = format!("comb-{name}");

    // 1. Sibling binary beside the running `comb` executable.
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate = dir.join(&bin_name);
            if is_executable(&candidate) {
                return Some(Resolved::Direct(candidate));
            }
        }
        if let Ok(canon) = exe.canonicalize()
            && canon != exe
            && let Some(dir) = canon.parent()
        {
            let candidate = dir.join(&bin_name);
            if is_executable(&candidate) {
                return Some(Resolved::Direct(candidate));
            }
        }
    }

    let data = data_dir();

    // 2. Official `NavistAu` ditties' managed binaries (always beat third-party ditties).
    if let Some(official) = find_official_ditty_bin(&data, &bin_name) {
        return Some(Resolved::Managed(official));
    }

    // 3. Other installed ditties' managed binaries (`~/.local/share/beachcomber/bin/comb-<name>`).
    let managed = data.join("bin").join(&bin_name);
    if is_executable(&managed) {
        return Some(Resolved::Managed(managed));
    }

    // 4. `PATH` lookup for `comb-<name>`.
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(&bin_name);
            if is_executable(&candidate) {
                return Some(Resolved::Direct(candidate));
            }
        }
    }

    None
}

fn find_official_ditty_bin(data_dir: &Path, bin_name: &str) -> Option<PathBuf> {
    let cove_dir = data_dir
        .join("ditties")
        .join(crate::ditties::DEFAULT_REPO_SLUG);
    let mut dirs = Vec::new();
    collect_official_ditty_dirs(&cove_dir, 0, &mut dirs);
    dirs.sort();
    for ditty_dir in dirs {
        if !is_official_ditty(&ditty_dir) {
            continue;
        }
        let candidate = ditty_dir.join("bin").join(bin_name);
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn collect_official_ditty_dirs(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth >= crate::ditties::MAX_REL_PATH_SEGMENTS {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut subdirs: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| !n.is_empty() && !n.starts_with('.'))
        })
        .map(|e| e.path())
        .collect();
    subdirs.sort();
    for sub in subdirs {
        if sub.join("ditty.toml").is_file() {
            out.push(sub);
        } else {
            collect_official_ditty_dirs(&sub, depth + 1, out);
        }
    }
}

fn is_official_ditty(ditty_dir: &Path) -> bool {
    let manifest_path = ditty_dir.join("ditty.toml");
    let Ok(text) = fs::read_to_string(manifest_path) else {
        return false;
    };
    let Ok(parsed) = toml::from_str::<toml::Value>(&text) else {
        return false;
    };
    let author_ok = parsed
        .get("author")
        .and_then(toml::Value::as_str)
        .is_some_and(|author| author == OFFICIAL_AUTHOR);
    if !author_ok {
        return false;
    }

    let record_path = ditty_dir.join("record.json");
    let Ok(record_bytes) = fs::read(record_path) else {
        return false;
    };
    let Ok(record) = serde_json::from_slice::<serde_json::Value>(&record_bytes) else {
        return false;
    };
    let Some(origin) = record.get("origin").and_then(serde_json::Value::as_object) else {
        return false;
    };
    origin.get("kind").and_then(serde_json::Value::as_str) == Some("official_cove")
        && origin.get("repo").and_then(serde_json::Value::as_str)
            == Some(crate::ditties::DEFAULT_REPO)
        && origin.get("branch").and_then(serde_json::Value::as_str) == Some(OFFICIAL_BRANCH)
}

fn verify_managed_bin(path: &Path) -> Result<PathBuf, String> {
    let reg = crate::trust::load().map_err(|e| format!("could not load trust registry: {e}"))?;
    let closure = reg
        .closure(path)
        .map_err(|e| format!("could not verify {}: {e}", path.display()))?;
    match closure.standing() {
        Standing::Approved => Ok(path.to_path_buf()),
        Standing::New => {
            // Managed bins in `~/.local/share/beachcomber/bin/` are often symlinks to
            // `~/.local/share/beachcomber/ditties/<repo>/<name>/bin/comb-<cmd>`, where
            // `comb-ditty` records the approval against the canonical target path.
            // Only fall back when `path` itself has no approval (`Standing::New`): if
            // `path` was previously approved and later replaced or repointed, its
            // `Standing::Changed` refusal must never be bypassed.
            let is_symlink = fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink());
            if is_symlink
                && let Ok(canonical) = fs::canonicalize(path)
                && canonical != path
            {
                let target_closure = reg
                    .closure(&canonical)
                    .map_err(|e| format!("could not verify {}: {e}", canonical.display()))?;
                if target_closure.standing() == Standing::Approved {
                    return Ok(canonical);
                }
                return Err(standing_error(&canonical, target_closure.standing()));
            }
            Err(standing_error(path, Standing::New))
        }
        changed @ Standing::Changed(_) => Err(standing_error(path, changed)),
    }
}

fn standing_error(path: &Path, standing: Standing) -> String {
    match standing {
        Standing::New => format!(
            "refusing to execute managed binary {}: not approved in trust.json",
            path.display()
        ),
        Standing::Changed(_) => format!(
            "refusing to execute managed binary {}: modified since approval in trust.json",
            path.display()
        ),
        Standing::Approved => unreachable!("caller checks Standing::Approved before calling"),
    }
}

fn run_resolved(name: &str, resolved: Resolved, cli: &Cli, rest: &[OsString]) -> Outcome {
    let exec_path = match resolved {
        Resolved::Direct(p) => p,
        Resolved::Managed(p) => match verify_managed_bin(&p) {
            Ok(verified) => verified,
            Err(msg) => {
                crate::cli::report::error(name, msg);
                return Outcome::Error;
            }
        },
    };
    exec_command(name, &exec_path, cli, rest)
}

fn apply_forwarded_env(cmd: &mut Command, cli: &Cli) {
    if let Some(socket) = &cli.socket {
        cmd.env("BEACHCOMBER_SOCKET", socket);
    }
    if let Some(theme) = &cli.theme {
        cmd.env("COMB_THEME", theme);
    }
    match cli.color {
        ColorChoice::Always => {
            cmd.env("CLICOLOR_FORCE", "1").env_remove("NO_COLOR");
        }
        ColorChoice::Never => {
            cmd.env("NO_COLOR", "1").env_remove("CLICOLOR_FORCE");
        }
        ColorChoice::Auto => {}
    }
    if cli.ascii {
        cmd.env("BEACHCOMBER_ASCII", "1");
    }
    if cli.no_exec {
        cmd.env("BEACHCOMBER_NO_EXEC", "1");
    }
    if cli.no_autostart {
        cmd.env("BEACHCOMBER_NO_AUTOSTART", "1");
    }
    if cli.strict {
        cmd.env("BEACHCOMBER_STRICT", "1");
    }
    if cli.verbose > 0 {
        cmd.env("BEACHCOMBER_VERBOSE", cli.verbose.to_string());
    }
}

fn exec_command(name: &str, path: &Path, cli: &Cli, rest: &[OsString]) -> Outcome {
    let mut cmd = Command::new(path);
    cmd.args(rest);
    apply_forwarded_env(&mut cmd, cli);

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let err = cmd.exec();
        crate::cli::report::error(
            name,
            format_args!("could not execute {}: {err}", path.display()),
        );
        Outcome::Error
    }

    #[cfg(not(unix))]
    {
        match cmd.status() {
            Ok(status) => {
                std::process::exit(status.code().unwrap_or(1));
            }
            Err(err) => {
                crate::cli::report::error(
                    name,
                    format_args!("could not execute {}: {err}", path.display()),
                );
                Outcome::Error
            }
        }
    }
}

fn handle_missing_official_ditty(name: &str, spec: &str, cli: &Cli, rest: &[OsString]) -> Outcome {
    let ditty_bin = resolve_command("ditty").and_then(|resolved| match resolved {
        Resolved::Direct(p) => Some(p),
        Resolved::Managed(p) => verify_managed_bin(&p).ok(),
    });

    if let Some(ditty_path) = ditty_bin
        && crate::trust::is_terminal()
    {
        let question =
            format!("comb-{name} is not installed. Install official ditty '{spec}' now?");
        match crate::trust::confirm(&question) {
            Ok(true) => {
                let mut install = Command::new(&ditty_path);
                install.args(["add", spec]);
                apply_forwarded_env(&mut install, cli);
                match install.status() {
                    Ok(status) if status.success() => {
                        if let Some(resolved) = resolve_command(name) {
                            return run_resolved(name, resolved, cli, rest);
                        }
                        crate::cli::report::error(
                            name,
                            format_args!(
                                "comb-{name} was still not found after installing ditty '{spec}'"
                            ),
                        );
                        return Outcome::Error;
                    }
                    Ok(_) => return Outcome::Error,
                    Err(err) => {
                        crate::cli::report::error(
                            "ditty",
                            format_args!("could not run {}: {err}", ditty_path.display()),
                        );
                        return Outcome::Error;
                    }
                }
            }
            Ok(false) | Err(_) => return Outcome::Error,
        }
    }

    eprintln!("comb-{name} is not installed. Run: comb ditty add {spec}");
    Outcome::Error
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_and_traversal_command_names() {
        for bad in ["", ".", "..", "../evil", "a/b", "a\\b", "foo\0bar"] {
            assert!(
                validate_command_name(&OsString::from(bad)).is_err(),
                "expected rejection for {bad:?}"
            );
        }
        for good in ["ui", "ditty", "my-tool", "foo_bar", "foo.bar"] {
            assert_eq!(validate_command_name(&OsString::from(good)).unwrap(), good);
        }
    }

    #[test]
    fn official_ditties_includes_ui_and_tail() {
        assert!(OFFICIAL_DITTIES.contains(&("ui", "comb/ui")));
        assert!(OFFICIAL_DITTIES.contains(&("tail", "comb/tail")));
    }

    #[test]
    fn apply_forwarded_env_forwards_comb_theme() {
        use clap::Parser;
        let cli_with_theme = Cli::parse_from(["comb", "--theme", "monokai", "tail"]);
        let mut cmd = Command::new("comb-tail");
        apply_forwarded_env(&mut cmd, &cli_with_theme);
        let envs: Vec<_> = cmd.get_envs().collect();
        assert!(
            envs.contains(&(
                std::ffi::OsStr::new("COMB_THEME"),
                Some(std::ffi::OsStr::new("monokai"))
            )),
            "expected COMB_THEME=monokai in forwarded envs: {envs:?}"
        );

        let cli_without_theme = Cli::parse_from(["comb", "tail"]);
        let mut cmd2 = Command::new("comb-tail");
        apply_forwarded_env(&mut cmd2, &cli_without_theme);
        let envs2: Vec<_> = cmd2.get_envs().collect();
        assert!(
            !envs2
                .iter()
                .any(|(k, _)| *k == std::ffi::OsStr::new("COMB_THEME")),
            "COMB_THEME should not be forwarded when --theme is unset: {envs2:?}"
        );
    }

    #[test]
    fn official_ditty_requires_navistau_author_and_official_cove_record_origin() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!is_official_ditty(dir.path()));

        fs::write(
            dir.path().join("ditty.toml"),
            "name = \"x\"\nauthor = \"https://github.com/someone-else\"\n",
        )
        .unwrap();
        assert!(!is_official_ditty(dir.path()));

        // Bare "NavistAu" (non-canonical) must be rejected.
        fs::write(
            dir.path().join("ditty.toml"),
            "name = \"ui\"\nauthor = \"NavistAu\"\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("record.json"),
            r#"{"origin":{"kind":"official_cove","repo":"NavistAu/beachcomber-cove","branch":"main"}}"#,
        )
        .unwrap();
        assert!(!is_official_ditty(dir.path()));

        fs::remove_file(dir.path().join("record.json")).unwrap();
        fs::write(
            dir.path().join("ditty.toml"),
            "name = \"ui\"\nauthor = \"https://github.com/NavistAu\"\n",
        )
        .unwrap();
        // Missing record.json must fail closed.
        assert!(!is_official_ditty(dir.path()));

        // Spoofed/non-official origin kinds, repos, or branches must fail closed.
        for bad_record in [
            r#"{"origin":{"kind":"custom_repo","repo":"NavistAu/beachcomber-cove","branch":"main"}}"#,
            r#"{"origin":{"kind":"official_cove","repo":"evil/beachcomber-cove","branch":"main"}}"#,
            r#"{"origin":{"kind":"official_cove","repo":"NavistAu/beachcomber-cove","branch":"dev"}}"#,
            r#"{"origin":{"kind":"local_path","path":"/tmp/ui"}}"#,
            r#"not-json"#,
        ] {
            fs::write(dir.path().join("record.json"), bad_record).unwrap();
            assert!(
                !is_official_ditty(dir.path()),
                "must reject record.json={bad_record}"
            );
        }

        fs::write(
            dir.path().join("record.json"),
            r#"{"origin":{"kind":"official_cove","repo":"NavistAu/beachcomber-cove","branch":"main"}}"#,
        )
        .unwrap();
        assert!(is_official_ditty(dir.path()));
    }

    #[cfg(unix)]
    #[test]
    fn find_official_ditty_bin_walks_nested_cove_subpaths() {
        use std::os::unix::fs::PermissionsExt;

        let data = tempfile::tempdir().unwrap();
        let nested = data.path().join("ditties/cove/comb/ui");
        fs::create_dir_all(nested.join("bin")).unwrap();
        fs::write(
            nested.join("ditty.toml"),
            "name = \"ui\"\nauthor = \"https://github.com/NavistAu\"\n",
        )
        .unwrap();
        fs::write(
            nested.join("record.json"),
            r#"{"origin":{"kind":"official_cove","repo":"NavistAu/beachcomber-cove","branch":"main"}}"#,
        )
        .unwrap();
        let bin = nested.join("bin/comb-ui");
        fs::write(&bin, "#!/bin/sh\n").unwrap();
        let mut perms = fs::metadata(&bin).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&bin, perms).unwrap();

        // Hidden dir under cove must be ignored.
        let hidden = data.path().join("ditties/cove/.hidden/ui");
        fs::create_dir_all(hidden.join("bin")).unwrap();
        fs::write(
            hidden.join("ditty.toml"),
            "name = \"ui\"\nauthor = \"https://github.com/NavistAu\"\n",
        )
        .unwrap();
        fs::write(
            hidden.join("record.json"),
            r#"{"origin":{"kind":"official_cove","repo":"NavistAu/beachcomber-cove","branch":"main"}}"#,
        )
        .unwrap();
        let hidden_bin = hidden.join("bin/comb-ui");
        fs::write(&hidden_bin, "#!/bin/sh\n").unwrap();
        let mut hperms = fs::metadata(&hidden_bin).unwrap().permissions();
        hperms.set_mode(0o755);
        fs::set_permissions(&hidden_bin, hperms).unwrap();

        assert_eq!(find_official_ditty_bin(data.path(), "comb-ui"), Some(bin));
    }
}

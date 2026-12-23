//! Passive configuration loading for `comb-tail`:
//! compiled defaults ← passive `_.ditty.tail` (`auto_start(false)`) ← `COMB_TAIL_*` ← CLI flags.

use crate::cli::Args;
use crate::entry::LogLevel;
use libbeachcomber::{Client, ClientConfig};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

pub const DEFAULT_LINES_CLI: usize = 100;
pub const DEFAULT_LINES_TUI: usize = 500;
pub const DEFAULT_MAX_SCAN_BYTES: u64 = 10 * 1024 * 1024;
pub const DEFAULT_MAX_TUI_ENTRIES: usize = 10_000;
pub const DEFAULT_GLOBAL_LOGS: bool = true;

/// Resolved runtime configuration for `comb-tail`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailConfig {
    pub lines: usize,
    pub max_scan_bytes: u64,
    pub max_tui_entries: usize,
    pub level: Option<LogLevel>,
    pub global_logs: bool,
    pub socket: PathBuf,
    pub log_file: PathBuf,
}

/// Load `comb-tail` configuration passively without ever auto-starting the daemon.
pub fn load_tail_config(args: &Args) -> TailConfig {
    let cwd = std::env::current_dir()
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    load_tail_config_with(args, cwd.as_deref(), &|k| std::env::var(k).ok())
}

/// Load `comb-tail` configuration with injectable `cwd` and environment lookup (for tests).
pub fn load_tail_config_with(
    args: &Args,
    cwd: Option<&str>,
    env: &dyn Fn(&str) -> Option<String>,
) -> TailConfig {
    let socket = args.resolve_socket_with(env);
    let log_file = args.resolve_log_file_with(env);

    // 1. Compiled defaults.
    let mut cfg = TailConfig {
        lines: if args.ui {
            DEFAULT_LINES_TUI
        } else {
            DEFAULT_LINES_CLI
        },
        max_scan_bytes: DEFAULT_MAX_SCAN_BYTES,
        max_tui_entries: DEFAULT_MAX_TUI_ENTRIES,
        level: None,
        global_logs: DEFAULT_GLOBAL_LOGS,
        socket: socket.clone(),
        log_file,
    };

    // 2. Passive `_.ditty.tail` read (`auto_start: false`, `passive: true`).
    if let Some(ditty_cfg) = fetch_passive_ditty_config(&socket, cwd) {
        apply_json_config(&mut cfg, &ditty_cfg);
    }

    // 3. `COMB_TAIL_*` environment overrides.
    apply_env_config(&mut cfg, env);

    // 4. Explicit CLI flags always win.
    if let Some(lines) = args.lines {
        cfg.lines = lines;
    }
    if let Some(max_scan_bytes) = args.max_scan_bytes {
        cfg.max_scan_bytes = max_scan_bytes;
    }
    if let Some(max_tui_entries) = args.max_tui_entries {
        cfg.max_tui_entries = max_tui_entries;
    }
    if let Some(level) = args.level {
        cfg.level = Some(level);
    }
    if args.no_global_logs {
        cfg.global_logs = false;
    }

    cfg
}

fn fetch_passive_ditty_config(socket: &Path, cwd: Option<&str>) -> Option<serde_json::Value> {
    let client = Client::with_config(ClientConfig {
        timeout: Duration::from_millis(250),
        auto_start: false,
        exec: false,
    })
    .with_connect_timeout(Duration::ZERO)
    .with_socket_path(socket.to_path_buf());

    let mut session = client.session().ok()?;
    session.set_passive(true);
    session.get("_.ditty.tail", cwd).ok().flatten()
}

fn apply_json_config(cfg: &mut TailConfig, val: &serde_json::Value) {
    let Some(obj) = val.as_object() else {
        return;
    };
    if let Some(n) = obj.get("lines").and_then(serde_json::Value::as_u64)
        && let Ok(n) = usize::try_from(n)
    {
        cfg.lines = n;
    }
    if let Some(b) = obj
        .get("max_scan_bytes")
        .and_then(serde_json::Value::as_u64)
    {
        cfg.max_scan_bytes = b;
    }
    if let Some(n) = obj
        .get("max_tui_entries")
        .and_then(serde_json::Value::as_u64)
        && let Ok(n) = usize::try_from(n)
    {
        cfg.max_tui_entries = n;
    }
    if let Some(lvl) = obj
        .get("level")
        .and_then(serde_json::Value::as_str)
        .and_then(|s| LogLevel::from_str(s).ok())
    {
        cfg.level = Some(lvl);
    }
    if let Some(b) = obj.get("global_logs").and_then(serde_json::Value::as_bool) {
        cfg.global_logs = b;
    }
}

fn apply_env_config(cfg: &mut TailConfig, env: &dyn Fn(&str) -> Option<String>) {
    if let Some(v) = env("COMB_TAIL_LINES").and_then(|s| s.parse::<usize>().ok()) {
        cfg.lines = v;
    }
    if let Some(v) = env("COMB_TAIL_MAX_SCAN_BYTES").and_then(|s| s.parse::<u64>().ok()) {
        cfg.max_scan_bytes = v;
    }
    if let Some(v) = env("COMB_TAIL_MAX_TUI_ENTRIES").and_then(|s| s.parse::<usize>().ok()) {
        cfg.max_tui_entries = v;
    }
    if let Some(v) = env("COMB_TAIL_LEVEL").and_then(|s| LogLevel::from_str(&s).ok()) {
        cfg.level = Some(v);
    }
    if let Some(v) = env("COMB_TAIL_GLOBAL_LOGS") {
        match v.trim().to_ascii_lowercase().as_str() {
            "0" | "false" | "no" => cfg.global_logs = false,
            "1" | "true" | "yes" => cfg.global_logs = true,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;

    #[test]
    fn load_tail_config_uses_compiled_defaults_when_daemon_offline() {
        let dir = tempfile::tempdir().unwrap();
        let missing_socket = dir.path().join("no-such-daemon.sock");
        let args = Args {
            socket: Some(missing_socket.clone()),
            ..Default::default()
        };

        let cfg = load_tail_config_with(&args, None, &|_| None);
        assert_eq!(cfg.lines, 100);
        assert_eq!(cfg.max_scan_bytes, 10 * 1024 * 1024);
        assert_eq!(cfg.max_tui_entries, 10_000);
        assert!(cfg.global_logs);
        assert_eq!(cfg.level, None);
        assert!(!missing_socket.exists(), "must never auto-start daemon");
    }

    #[test]
    fn load_tail_config_reads_passive_ditty_tail_and_layers_env_and_cli() {
        let dir = tempfile::tempdir().unwrap();
        let sock_path = dir.path().join("mock.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();

        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut writer = stream;
            let mut saw_passive = false;

            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 {
                    break;
                }
                let req: serde_json::Value = serde_json::from_str(&line).unwrap();
                match req.get("op").and_then(|v| v.as_str()) {
                    Some("hello") => {
                        writeln!(
                            writer,
                            r#"{{"ok":true,"data":{{"protocol_version":"2.4","daemon_version":"0.14.0"}}}}"#
                        )
                        .unwrap();
                    }
                    Some("get") => {
                        saw_passive = req.get("passive").and_then(|v| v.as_bool()) == Some(true);
                        writeln!(
                            writer,
                            r#"{{"ok":true,"data":{{"lines":250,"max_scan_bytes":2097152,"max_tui_entries":5000,"level":"warn","global_logs":false}},"age_ms":0}}"#
                        )
                        .unwrap();
                    }
                    _ => break,
                }
                writer.flush().unwrap();
            }
            saw_passive
        });

        let env_vals: HashMap<&str, &str> = HashMap::from([("COMB_TAIL_LINES", "300")]);
        let args = Args {
            socket: Some(sock_path),
            max_tui_entries: Some(2500),
            ..Default::default()
        };

        let cfg = load_tail_config_with(&args, Some("/tmp"), &|k| {
            env_vals.get(k).map(|v| (*v).to_string())
        });
        let saw_passive = server.join().unwrap();

        assert!(saw_passive, "_.ditty.tail read must send passive: true");
        // Env overrides _.ditty.tail (250 -> 300)
        assert_eq!(cfg.lines, 300);
        // _.ditty.tail overrides compiled defaults
        assert_eq!(cfg.max_scan_bytes, 2_097_152);
        assert_eq!(cfg.level, Some(LogLevel::Warn));
        assert!(!cfg.global_logs);
        // CLI flag overrides _.ditty.tail (5000 -> 2500)
        assert_eq!(cfg.max_tui_entries, 2500);
    }
}

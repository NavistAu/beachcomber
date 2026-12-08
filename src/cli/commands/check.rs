//! Handler for the `check` subcommand.
//!
//! Moved from `src/main.rs` in Task 2.7.
//!
//! # CheckCommands placement (Option B)
//!
//! The `CheckCommands` clap enum is defined here (in the library crate) rather
//! than in `src/main.rs`.  Clap's derive macros work fine in library code; the
//! binary simply re-exports the type via a `use` import so the `Commands::Check`
//! variant in `main.rs` can reference it.  This keeps all check-related code in
//! one module and avoids a cross-binary-to-library dependency inversion.

use crate::cli::exit::Outcome;
use crate::cli::style::Style;
use crate::config::Config;
use clap::Subcommand;
use libbeachcomber::protocol::{DaemonHealth, Verdict};
use std::time::Duration;

/// `check procs --duration`: the one duration grammar, in whole seconds of at
/// least one, which is what the sampler counts in.
fn procs_duration(s: &str) -> Result<u64, String> {
    let d = crate::config::duration_arg(s)?;
    libbeachcomber::duration::whole_seconds(d).map_err(|e| format!("procs --duration: {e}"))
}

/// Subcommands for `comb check`.
#[derive(Subcommand, Clone)]
pub enum CheckCommands {
    /// Run all health checks
    All,
    /// Check daemon connectivity and stats
    Daemon,
    /// Show config path and parse status
    Config {
        /// Show how the composed configuration came together instead: every
        /// key, the file that set it, and the earlier files it overrode
        /// (marked shadowed). With KEY, only that key and what is below it.
        /// Read from the files; needs no daemon
        #[arg(long, value_name = "KEY", num_args = 0..=1, default_missing_value = "")]
        origins: Option<String>,
        #[arg(
            short,
            long,
            value_name = "FORMAT",
            default_value = "human",
            value_parser = crate::cli::output_format::origins_format,
            help = crate::cli::output_format::ORIGINS.help(),
            requires = "origins"
        )]
        format: crate::cli::output_format::Format,
    },
    /// Check provider health and lifecycle state
    Providers,
    /// Check cache entry counts
    Cache,
    /// Show providers currently in a decay lifecycle state
    Lifecycle,
    /// Show active filesystem watches
    Watches,
    /// Show active poll timers
    Timers,
    /// Show demand-tracked keys
    Demand,
    /// Snapshot process spawns to measure beachcomber impact
    Procs {
        /// How long to sample: whole seconds, at least 1s, e.g. `60s` or `2m`
        #[arg(
            short,
            long,
            value_name = "DURATION",
            default_value = "60s",
            value_parser = procs_duration
        )]
        duration: u64,
    },
}

pub fn run_check(
    config: &Config,
    check_cmd: Option<CheckCommands>,
    connect_timeout: Duration,
    style: Style,
) -> Outcome {
    const ALL_SUBJECTS: &[&str] = &[
        "daemon",
        "config",
        "providers",
        "cache",
        "watches",
        "lifecycle",
        "timers",
        "demand",
        "procs",
    ];

    if let Some(CheckCommands::Config {
        origins: Some(key),
        format,
    }) = &check_cmd
    {
        return run_origins(config, key, format, style);
    }

    let (subjects, procs_duration): (Vec<&str>, Option<u64>) = match &check_cmd {
        None | Some(CheckCommands::All) => (ALL_SUBJECTS.to_vec(), None),
        Some(CheckCommands::Daemon) => (vec!["daemon"], None),
        Some(CheckCommands::Config { .. }) => (vec!["config"], None),
        Some(CheckCommands::Providers) => (vec!["providers"], None),
        Some(CheckCommands::Cache) => (vec!["cache"], None),
        Some(CheckCommands::Lifecycle) => (vec!["lifecycle"], None),
        Some(CheckCommands::Watches) => (vec!["watches"], None),
        Some(CheckCommands::Timers) => (vec!["timers"], None),
        Some(CheckCommands::Demand) => (vec!["demand"], None),
        Some(CheckCommands::Procs { duration }) => (vec!["procs"], Some(*duration)),
    };

    run_check_subjects(config, &subjects, procs_duration, connect_timeout, style)
}

/// `comb check config --origins [KEY]`: how the composed configuration came
/// together, read from the files with no daemon. A file that could not be
/// read or parsed, or breaks a rule, is reported as `check config` reports it
/// — in the human table's place beneath it, or on stderr beside JSON — and
/// fails the check; the files that did load are still shown.
fn run_origins(
    config: &Config,
    key: &str,
    format: &crate::cli::output_format::Format,
    style: Style,
) -> Outcome {
    use crate::cli::config_origins;
    use crate::cli::output_format::{Format, Preset};

    let origins = match config_origins::select(config_origins::origins(config), key) {
        Ok(origins) => origins,
        Err(e) => {
            crate::cli::report::error_named(e);
            return Outcome::Error;
        }
    };
    let errors: Vec<serde_json::Value> = config
        .errors()
        .into_iter()
        .map(|e| serde_json::json!({"level": "FAIL", "message": e}))
        .collect();
    let (error_lines, worst) = render_verdicts(&errors, Some(LOCAL_VIEW));

    if format == &Format::Preset(Preset::Json) {
        print!("{}", config_origins::render_json(&origins));
        eprint!("{error_lines}");
    } else {
        if origins.is_empty() {
            println!("  (nothing in the configuration is at or below {key})");
        } else {
            print!(
                "{}",
                config_origins::render_human(&origins, style.color, style.ascii)
            );
        }
        if !error_lines.is_empty() {
            print!("\nConfig\n{error_lines}");
        }
    }
    worst
}

/// `connect_timeout` bounds the whole search for a daemon: a check exists to
/// report reachability, so it should not inherit the client's full restart-
/// window retry budget unless asked to.
pub fn run_check_subjects(
    config: &Config,
    subjects: &[&str],
    procs_duration: Option<u64>,
    connect_timeout: Duration,
    style: Style,
) -> Outcome {
    let socket_path = config.resolve_socket_path();
    let client = crate::client::Client::with_connect_timeout(socket_path, connect_timeout);
    let mut worst = Outcome::Done;

    for &subject in subjects {
        let duration = if subject == "procs" {
            procs_duration
        } else {
            None
        };

        // The config file is validated here as well as by the daemon: the
        // files may have changed since it loaded them, and a config it refuses
        // to start on is exactly the one there is no daemon left to ask about. The two views join one verdict list, under one
        // count, so a disagreement reads as information rather than as two
        // unrelated blocks.
        let local = if subject == "config" {
            local_config_verdicts(config)
        } else {
            Vec::new()
        };
        let (local_lines, local_worst) = render_verdicts(&local, Some(LOCAL_VIEW));
        worst = worst.max(local_worst);

        match client.introspect(subject, duration) {
            Ok(resp) if resp.ok => {
                let payload = resp
                    .data
                    .as_ref()
                    .cloned()
                    .unwrap_or(serde_json::Value::Null);
                let (text, code) = render_subject(subject, &payload, &local);
                print!("{}", style.dashes(&text));
                worst = worst.max(code);
            }
            Ok(resp) => {
                let title = subject_title(subject);
                let err = resp.error.as_deref().unwrap_or("unknown error");
                let line = verdict_line("FAIL", daemon_view(&local), err);
                print!(
                    "{}",
                    style.dashes(&format!("\n{title}\n{local_lines}{line}"))
                );
                worst = worst.max(Outcome::Error);
            }
            Err(e) => {
                let title = subject_title(subject);
                let line = verdict_line(
                    "FAIL",
                    daemon_view(&local),
                    &format!("daemon not responding: {e}"),
                );
                print!(
                    "{}",
                    style.dashes(&format!("\n{title}\n{local_lines}{line}"))
                );
                worst = worst.max(Outcome::Error);
                // No point continuing if daemon is unreachable.
                break;
            }
        }
    }

    worst
}

/// Validate the config file, as `run_daemon_with_cancel` does at startup:
/// every error FAILs, saying what a daemon started on it runs without.
///
/// The provider set is `ProviderRegistry::load`'s. A Source's `_.plugin()` calls
/// are linted, not run, so nothing is `dlopen`ed in the checking process.
fn local_config_verdicts(config: &Config) -> Vec<serde_json::Value> {
    // The composition and loader the daemon uses, with the variables a daemon
    // started on this configuration would have. `config` is the one `comb`
    // composed at start (`Config::load`), which plans the `defaults/`
    // directory as a daemon start would (`defaults::plan`): the files it would
    // write stand in for the ones on disk.
    let load = crate::provider::registry::ProviderRegistry::load(config, &config.vars());
    // Each error with what a daemon started now runs without because of it.
    let excised = load.config.excised();
    let mut out: Vec<serde_json::Value> = load
        .errors
        .into_iter()
        .map(|e| {
            let line = excised
                .iter()
                .find(|x| x.error == e)
                .map_or(e, crate::config::excise::Excision::line);
            serde_json::json!({"level": "FAIL", "message": line})
        })
        .collect();
    // Silence would be ambiguous — a reader could not tell a clean config from
    // a check that never ran.
    if out.is_empty() {
        out.push(serde_json::json!({"level": "PASS", "message": "config file valid"}));
    }
    out.extend(
        load.warnings
            .into_iter()
            .map(|w| serde_json::json!({"level": "WARN", "message": w})),
    );
    out.extend(
        config
            .env_file_problems()
            .into_iter()
            .map(|w| serde_json::json!({"level": "WARN", "message": w})),
    );
    out.extend(defaults_verdicts(config));
    out
}

/// The managed-defaults directory (spec §3.3), read without writing anything:
/// whether every shipped file is present at this binary's version, whether
/// the directory holds files comb did not write, and whether the daemon could
/// write it — the one thing that stops it starting.
fn defaults_verdicts(config: &Config) -> Vec<serde_json::Value> {
    use crate::daemon::defaults::{SHIPPED, VERSION as version, plan};
    let dir = Config::defaults_dir_for(config.config_file().unwrap_or(&Config::config_path()));
    let shown = libbeachcomber::path::Home::from_env().compact_path(&dir);
    let found = plan(&dir, version);
    let (stale, unmanaged) = (found.stale(), found.unmanaged());

    let mut out = Vec::new();
    if stale.is_empty() {
        out.push(serde_json::json!({
            "level": "PASS",
            "message": format!("defaults {shown} ({} files, comb {version})", SHIPPED.len()),
        }));
    } else {
        out.push(serde_json::json!({
            "level": "WARN",
            "message": format!(
                "defaults {shown}: {} shipped file(s) missing or stale — the daemon writes \
                 them on its next start",
                stale.len()
            ),
        }));
    }
    if !unmanaged.is_empty() {
        out.push(serde_json::json!({
            "level": "WARN",
            "message": format!(
                "defaults {shown} holds {} file(s) comb did not write",
                unmanaged.len()
            ),
        }));
    }
    // A dry probe of whether the daemon could write here: open one file for
    // writing and remove it, in the directory if it exists, else in the nearest
    // ancestor that does — the one `create_dir_all` would have to write into.
    // A check leaves nothing behind, so it never creates the directory itself.
    let mut target = dir.as_path();
    while !target.exists() {
        match target.parent() {
            Some(parent) => target = parent,
            None => break,
        }
    }
    // Named per process so two concurrent checks never remove each other's probe.
    let probe = target.join(format!(".comb-probe.{}", std::process::id()));
    let writable = std::fs::File::create(&probe).and_then(|_| std::fs::remove_file(&probe));
    if let Err(e) = writable {
        out.push(serde_json::json!({
            "level": "FAIL",
            "message": format!(
                "defaults {shown} not writable: {e} — the daemon cannot rewrite them on upgrade"
            ),
        }));
    }
    out
}

fn subject_title(subject: &str) -> &'static str {
    match subject {
        "daemon" => "Daemon",
        "config" => "Config",
        "providers" => "Providers",
        "cache" => "Cache",
        "lifecycle" => "Lifecycle",
        "watches" => "Watches",
        "timers" => "Timers",
        "demand" => "Demand",
        "procs" => "Procs",
        _ => "Unknown",
    }
}

/// Render a subject's introspect payload into a formatted block.
/// Returns the text and the worst of its verdicts ([`Outcome::of_level`]).
///
/// `local` carries verdicts the client produced itself rather than reading off
/// the daemon — only `config` has any. They join the block's own verdict list
/// and the count beneath it, so one mistake is reported once.
fn render_subject(
    subject: &str,
    payload: &serde_json::Value,
    local: &[serde_json::Value],
) -> (String, Outcome) {
    let verdicts = payload
        .get("verdicts")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let (mut lines, worst) = match subject {
        "daemon" => render_daemon(payload),
        "providers" => render_providers(payload, &verdicts),
        "config" => render_config(payload, &verdicts, local),
        "cache" => render_cache(payload, &verdicts),
        "lifecycle" => render_lifecycle(payload, &verdicts),
        "watches" => render_watches(payload, &verdicts),
        "timers" => render_timers(payload, &verdicts),
        "demand" => render_demand(payload, &verdicts),
        "procs" => render_procs(payload, &verdicts),
        other => render_unknown(other),
    };

    // Append aggregate summary if there are warnings or failures. `local` is
    // empty for every subject but `config`, where its verdicts are part of the
    // same list and so of the same count.
    let counted = || verdicts.iter().chain(local.iter());
    let warn_count = counted()
        .filter(|v| v.get("level").and_then(|l| l.as_str()) == Some("WARN"))
        .count();
    let fail_count = counted()
        .filter(|v| v.get("level").and_then(|l| l.as_str()) == Some("FAIL"))
        .count();
    if worst >= Outcome::Warning {
        lines.push('\n');
        match (fail_count, warn_count) {
            (f, _) if f > 0 => lines.push_str(&format!("({f} failure(s))\n")),
            (_, w) if w > 0 => lines.push_str(&format!("({w} warning(s))\n")),
            _ => {}
        }
    }

    lines.push('\n');
    (lines, worst)
}

/// The `daemon` block: its detail lines, then its daemon verdicts.
fn render_daemon(payload: &serde_json::Value) -> (String, Outcome) {
    let mut worst = Outcome::Done;
    let mut lines = String::new();
    // Parse into DaemonHealth once so all field accesses are typed.
    // This prevents the class of bug (e.g. `comb kill` reading a pid
    // out of a Status response that changed shape) by failing loudly at
    // the serde boundary rather than silently returning a wrong default.
    match serde_json::from_value::<DaemonHealth>(payload.clone()) {
        Ok(d) => {
            let uptime_fmt = secs(d.uptime_secs);
            let (vlines, vworst) = render_typed_verdicts(&d.verdicts);
            worst = worst.max(vworst);

            lines.push_str("Daemon\n");
            lines.push_str(&format!(
                "  [PASS] beachcomber {} — pid {} — uptime {uptime_fmt}\n",
                d.version, d.pid
            ));
            lines.push_str(&format!("  [PASS] socket   {}\n", d.socket_path));
            if let Some(cp) = &d.config_path {
                lines.push_str(&format!("  [PASS] config   {cp}\n"));
            } else {
                lines.push_str("  [INFO] config   no config.toml\n");
            }
            let dropped = match d.stats_dropped {
                0 => String::new(),
                n => format!("  stats_dropped={n}"),
            };
            lines.push_str(&format!(
                "  [PASS] requests_total={}  in_flight={}  active_watchers={}  cache_entries={}{dropped}\n",
                d.requests_total, d.in_flight, d.active_watchers, d.cache_entries
            ));
            lines.push_str(&vlines);
        }
        Err(e) => {
            // Deserialisation failure means the protocol schema has
            // changed incompatibly.  Surface it as a FAIL so `comb
            // check daemon` exits 2 and the operator knows to upgrade.
            lines.push_str("Daemon\n");
            lines.push_str(&format!(
                "  [FAIL] could not parse introspect{{daemon}} response: {e}\n"
            ));
            worst = worst.max(Outcome::Error);
        }
    }
    (lines, worst)
}

/// The `providers` block: its detail lines, then its daemon verdicts.
fn render_providers(
    payload: &serde_json::Value,
    verdicts: &[serde_json::Value],
) -> (String, Outcome) {
    let mut worst = Outcome::Done;
    let mut lines = String::new();
    let providers = payload
        .get("providers")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let count = providers.len();

    let (vlines, vworst) = render_verdicts(verdicts, None);
    worst = worst.max(vworst);

    lines.push_str(&format!("Providers ({count} registered)\n"));
    for p in &providers {
        let name = p.get("name").and_then(|v| v.as_str()).unwrap_or("?");
        let source = p.get("source").and_then(|v| v.as_str()).unwrap_or("?");
        let fields: Vec<&str> = p
            .get("fields")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|f| f.get("name").and_then(|n| n.as_str()))
                    .collect()
            })
            .unwrap_or_default();
        let fields_str = if fields.is_empty() {
            "—".to_string()
        } else {
            fields.join(",")
        };
        let invalidation = p
            .get("invalidation")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        let in_backoff = !p.get("in_backoff").map(|v| v.is_null()).unwrap_or(true);

        if let Some(f) = p.get("failing").filter(|f| !f.is_null()) {
            let n = f
                .get("consecutive_failures")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let sources: Vec<&str> = f
                .get("sources")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|s| s.as_str()).collect())
                .unwrap_or_default();
            lines.push_str(&format!(
                "  [WARN] {source:<8} {name:<12} fields={fields_str:<30} {invalidation} — failing {n} in a row ({})\n",
                sources.join(",")
            ));
            worst = worst.max(Outcome::Warning);
        } else if in_backoff {
            let stage = p
                .get("in_backoff")
                .and_then(|b| b.get("stage"))
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let elapsed = p
                .get("in_backoff")
                .and_then(|b| b.get("elapsed_secs"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            lines.push_str(&format!(
                "  [WARN] {source:<8} {name:<12} fields={fields_str:<30} {invalidation} — in backoff {} (stage={stage})\n", secs(elapsed)
            ));
            worst = worst.max(Outcome::Warning);
        } else {
            lines.push_str(&format!(
                "  [PASS] {source:<8} {name:<12} fields={fields_str:<30} {invalidation}\n"
            ));
        }
    }
    lines.push_str(&vlines);
    (lines, worst)
}

/// The `config` block: its detail lines, then its daemon verdicts.
fn render_config(
    payload: &serde_json::Value,
    verdicts: &[serde_json::Value],
    local: &[serde_json::Value],
) -> (String, Outcome) {
    let mut worst = Outcome::Done;
    let mut lines = String::new();
    let path = payload.get("path").and_then(|v| v.as_str());
    let parsed = payload
        .get("parsed")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let errors: Vec<&str> = payload
        .get("errors")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|e| e.as_str()).collect())
        .unwrap_or_default();
    let source_count = payload
        .get("config_source_count")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);

    let (vlines, vworst) = render_verdicts(verdicts, Some(DAEMON_VIEW));
    worst = worst.max(vworst);
    let (local_lines, local_worst) = render_verdicts(local, Some(LOCAL_VIEW));
    worst = worst.max(local_worst);

    // Two views in one block: the config the *daemon* loaded at startup,
    // which may predate the file on disk, and the client's own reading
    // of that file. Tagged so a disagreement reads as information.
    lines.push_str("Config\n");
    let daemon = Some(DAEMON_VIEW);
    match path {
        Some(p) => lines.push_str(&verdict_line(
            "PASS",
            daemon,
            &format!("path {}", libbeachcomber::path::Home::from_env().compact(p)),
        )),
        None => lines.push_str(&verdict_line("INFO", daemon, "no config.toml")),
    }
    if parsed {
        lines.push_str(&verdict_line(
            "PASS",
            daemon,
            &format!("parsed ok — {source_count} config Sources"),
        ));
    } else {
        lines.push_str(&verdict_line("FAIL", daemon, "parsed FAILED"));
        worst = worst.max(Outcome::Error);
    }
    for err in &errors {
        lines.push_str(&verdict_line("FAIL", daemon, err));
        worst = worst.max(Outcome::Error);
    }
    lines.push_str(&vlines);
    lines.push_str(&local_lines);
    (lines, worst)
}

/// The `cache` block: its detail lines, then its daemon verdicts.
fn render_cache(payload: &serde_json::Value, verdicts: &[serde_json::Value]) -> (String, Outcome) {
    let mut worst = Outcome::Done;
    let mut lines = String::new();
    let total = payload
        .get("total_entries")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);

    let (vlines, vworst) = render_verdicts(verdicts, None);
    worst = worst.max(vworst);

    lines.push_str("Cache\n");
    lines.push_str(&format!("  [PASS] entries   {total} total\n"));
    lines.push_str(&vlines);
    (lines, worst)
}

/// The `lifecycle` block: its detail lines, then its daemon verdicts.
fn render_lifecycle(
    payload: &serde_json::Value,
    verdicts: &[serde_json::Value],
) -> (String, Outcome) {
    let mut worst = Outcome::Done;
    let mut lines = String::new();
    let entries = payload
        .get("lifecycle")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let (vlines, vworst) = render_verdicts(verdicts, None);
    worst = worst.max(vworst);

    lines.push_str("Lifecycle\n");
    if entries.is_empty() {
        lines.push_str("  [PASS] no providers in decay\n");
    } else {
        for entry in &entries {
            let provider = entry
                .get("provider")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let stage = entry.get("stage").and_then(|v| v.as_str()).unwrap_or("?");
            let elapsed = entry
                .get("elapsed_secs")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let path = entry.get("path").and_then(|v| v.as_str());
            // A static address (a memo, a put) is named by its node.
            let name = match entry.get("node").and_then(|v| v.as_str()) {
                Some(node) => format!("{provider}.{node}"),
                None => provider.to_string(),
            };
            let label = match path {
                Some(p) => {
                    format!(
                        "{name} ({})",
                        libbeachcomber::path::Home::from_env().compact(p)
                    )
                }
                None => name,
            };
            lines.push_str(&format!(
                "  [WARN] {label}   stage={stage} elapsed={}\n",
                secs(elapsed)
            ));
            worst = worst.max(Outcome::Warning);
        }
    }
    lines.push_str(&vlines);
    (lines, worst)
}

/// The `watches` block: its detail lines, then its daemon verdicts.
fn render_watches(
    payload: &serde_json::Value,
    verdicts: &[serde_json::Value],
) -> (String, Outcome) {
    let mut worst = Outcome::Done;
    let mut lines = String::new();
    let watches = payload
        .get("watches")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let (vlines, vworst) = render_verdicts(verdicts, None);
    worst = worst.max(vworst);

    lines.push_str(&format!("Watches ({} paths)\n", watches.len()));
    if !watches.is_empty() {
        let home = libbeachcomber::path::Home::from_env();
        let text = |key: &str, w: &serde_json::Value| {
            w.get(key).and_then(|v| v.as_str()).map(|s| s.to_string())
        };
        for w in &watches {
            let p = home.compact(&text("path", w).unwrap_or_else(|| "?".into()));
            match text("state", w).as_deref() {
                Some("active") => match text("via", w) {
                    Some(via) => lines.push_str(&format!(
                        "  [PASS] {p} (through {} until it exists)\n",
                        home.compact(&via)
                    )),
                    None => lines.push_str(&format!("  [PASS] {p}\n")),
                },
                Some("pending") => lines.push_str(&format!("  [INFO] {p} (registering)\n")),
                _ => {
                    let error = text("error", w).unwrap_or_else(|| "failed".into());
                    lines.push_str(&format!("  [WARN] {p} — {error}\n"));
                    worst = worst.max(Outcome::Warning);
                }
            }
        }
    }
    lines.push_str(&vlines);
    (lines, worst)
}

/// The `timers` block: its detail lines, then its daemon verdicts.
fn render_timers(payload: &serde_json::Value, verdicts: &[serde_json::Value]) -> (String, Outcome) {
    let mut worst = Outcome::Done;
    let mut lines = String::new();
    let timers = payload
        .get("timers")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let (vlines, vworst) = render_verdicts(verdicts, None);
    worst = worst.max(vworst);

    lines.push_str(&format!("Timers ({} poll timers)\n", timers.len()));
    for timer in &timers {
        let provider = timer
            .get("provider")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        let interval = timer
            .get("interval_secs")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let last = timer
            .get("last_run_secs_ago")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let path = timer.get("path").and_then(|v| v.as_str());
        let label = match path {
            Some(p) => format!(
                "{provider} ({})",
                libbeachcomber::path::Home::from_env().compact(p)
            ),
            None => provider.to_string(),
        };
        let overdue = interval > 0 && last > interval * 2;
        if overdue {
            lines.push_str(&format!(
                "  [WARN] {label}   interval={}  last={} ago  OVERDUE\n",
                secs(interval),
                secs(last)
            ));
            worst = worst.max(Outcome::Warning);
        } else {
            lines.push_str(&format!(
                "  [PASS] {label}   interval={}  last={} ago\n",
                secs(interval),
                secs(last)
            ));
        }
    }
    if timers.is_empty() {
        lines.push_str("  [INFO] no active poll timers\n");
    }
    lines.push_str(&vlines);
    (lines, worst)
}

/// The `demand` block: its detail lines, then its daemon verdicts.
fn render_demand(payload: &serde_json::Value, verdicts: &[serde_json::Value]) -> (String, Outcome) {
    let mut worst = Outcome::Done;
    let mut lines = String::new();
    let keys = payload
        .get("demand")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let (vlines, vworst) = render_verdicts(verdicts, None);
    worst = worst.max(vworst);

    lines.push_str(&format!("Demand ({} active keys)\n", keys.len()));
    for key in &keys {
        let provider = key.get("provider").and_then(|v| v.as_str()).unwrap_or("?");
        let ago = key
            .get("last_query_secs_ago")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        // A static address (a memo, a put) is named by its node.
        let name = match key.get("node").and_then(|v| v.as_str()) {
            Some(node) => format!("{provider}.{node}"),
            None => provider.to_string(),
        };
        let label = match key.get("path").and_then(|v| v.as_str()) {
            Some(p) => format!(
                "{name} ({})",
                libbeachcomber::path::Home::from_env().compact(p)
            ),
            None => name,
        };
        lines.push_str(&format!(
            "  [INFO] {label}   last_query={} ago\n",
            secs(ago)
        ));
    }
    if keys.is_empty() {
        lines.push_str("  [INFO] no keys currently tracked by demand\n");
    }
    lines.push_str(&vlines);
    (lines, worst)
}

/// The `procs` block: its detail lines, then its daemon verdicts.
fn render_procs(payload: &serde_json::Value, verdicts: &[serde_json::Value]) -> (String, Outcome) {
    let mut worst = Outcome::Done;
    let mut lines = String::new();
    let duration = payload
        .get("duration_secs")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let samples = payload
        .get("samples")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let suggestions = payload
        .get("replacement_suggestions")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let (vlines, vworst) = render_verdicts(verdicts, None);
    worst = worst.max(vworst);

    let total: u64 = samples
        .iter()
        .map(|s| s.get("count").and_then(|v| v.as_u64()).unwrap_or(0))
        .sum();
    lines.push_str(&format!(
        "Procs ({} sample — {total} exec events)\n",
        secs(duration)
    ));

    for s in &samples {
        let cmd = s.get("command").and_then(|v| v.as_str()).unwrap_or("?");
        let count = s.get("count").and_then(|v| v.as_u64()).unwrap_or(0);
        let category = s.get("category").and_then(|v| v.as_str());
        let covered = category.map(|cat| {
            suggestions.iter().any(|r| {
                r.get("command_pattern")
                    .and_then(|v| v.as_str())
                    .map(|p| p == cat)
                    .unwrap_or(false)
            })
        });
        match covered {
            Some(true) => {
                lines.push_str(&format!(
                    "  [WARN] {cmd:<20} {count:>8}  beachcomber can replace\n"
                ));
                worst = worst.max(Outcome::Warning);
            }
            Some(false) => {
                lines.push_str(&format!("  [INFO] {cmd:<20} {count:>8}\n"));
            }
            None => {
                lines.push_str(&format!("  [INFO] {cmd:<20} {count:>8}\n"));
            }
        }
    }
    if !suggestions.is_empty() {
        lines.push_str(&format!(
            "  [WARN] {} command(s) could be replaced by `comb get`\n",
            suggestions.len()
        ));
        worst = worst.max(Outcome::Warning);
    }
    lines.push_str(&vlines);
    (lines, worst)
}

/// The block for a subject no renderer exists for.
fn render_unknown(other: &str) -> (String, Outcome) {
    let lines = format!("Unknown subject: {other}\n  [FAIL] no renderer for this subject\n");
    (lines, Outcome::Error)
}

/// Render verdicts array into formatted lines and the worst of them
/// ([`Outcome::of_level`]). `tag` names the view that produced them,
/// for a subject whose block carries more than one.
fn render_verdicts(verdicts: &[serde_json::Value], tag: Option<&str>) -> (String, Outcome) {
    let mut out = String::new();
    let mut worst = Outcome::Done;
    for v in verdicts {
        let level = v.get("level").and_then(|l| l.as_str()).unwrap_or("INFO");
        let msg = v.get("message").and_then(|m| m.as_str()).unwrap_or("");
        worst = worst.max(Outcome::of_level(level));
        // Only emit verdicts that aren't already captured by the per-subject rendering above.
        // We include them for completeness but callers may suppress if they prefer.
        out.push_str(&verdict_line(level, tag, msg));
    }
    (out, worst)
}

/// Tag a daemon-sourced line only when the block also carries client-sourced
/// ones — a subject with a single view needs no column telling the reader which
/// one it is.
fn daemon_view(local: &[serde_json::Value]) -> Option<&'static str> {
    (!local.is_empty()).then_some(DAEMON_VIEW)
}

/// Which view of a subject produced a line. Padded to one width so the message
/// column lines up whichever view it was.
const DAEMON_VIEW: &str = "daemon";
const LOCAL_VIEW: &str = "local";
const VIEW_WIDTH: usize = 6;

/// One `  [LEVEL] <view>   message` line, or `  [LEVEL] message` when the
/// subject has only one view.
fn verdict_line(level: &str, tag: Option<&str>, msg: &str) -> String {
    match tag {
        Some(t) => format!("  [{level}] {t:<VIEW_WIDTH$}   {msg}\n"),
        None => format!("  [{level}] {msg}\n"),
    }
}

/// Typed variant of render_verdicts for subjects parsed into structured types.
/// Accepts `&[Verdict]` directly so the caller never needs to touch raw JSON.
fn render_typed_verdicts(verdicts: &[Verdict]) -> (String, Outcome) {
    let mut out = String::new();
    let mut worst = Outcome::Done;
    for v in verdicts {
        let level = &v.level;
        let msg = &v.message;
        worst = worst.max(Outcome::of_level(&v.level));
        out.push_str(&format!("  [{level}] {msg}\n"));
    }
    (out, worst)
}

/// A count of seconds, as every duration comb shows reads.
fn secs(n: u64) -> String {
    libbeachcomber::render::duration(Duration::from_secs(n))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `check`'s own durations read as `status`'s do: `1h`, `1m30s`.
    #[test]
    fn a_duration_reads_as_status_writes_one() {
        let payload = serde_json::json!({
            "timers": [{"provider": "p", "interval_secs": 3600, "last_run_secs_ago": 90}],
            "verdicts": [],
        });
        let (text, _) = render_subject("timers", &payload, &[]);
        assert!(text.contains("interval=1h  last=1m30s ago"), "{text}");

        let payload = serde_json::json!({
            "lifecycle": [{"provider": "p", "stage": "decay", "elapsed_secs": 3720}],
            "verdicts": [],
        });
        let (text, _) = render_subject("lifecycle", &payload, &[]);
        assert!(text.contains("elapsed=1h2m"), "{text}");
    }

    /// A decaying memo is named by its leaf.
    #[test]
    fn a_decaying_memo_is_named_by_its_node() {
        let payload = serde_json::json!({
            "lifecycle": [{"provider": "kubecontext", "path": "/w", "source": "memo",
                           "node": "context", "stage": "Decay1", "elapsed_secs": 60}],
            "verdicts": [],
        });
        let (text, _) = render_subject("lifecycle", &payload, &[]);
        assert!(
            text.contains("[WARN] kubecontext.context (/w)   stage=Decay1"),
            "{text}"
        );
    }

    /// A demand entry is named as lifecycle's is and shows its last query.
    #[test]
    fn a_demand_entry_renders_its_real_fields() {
        let payload = serde_json::json!({
            "demand": [{"provider": "git", "path": "/w", "source": "git",
                        "last_query_secs_ago": 90}],
            "verdicts": [],
        });
        let (text, _) = render_subject("demand", &payload, &[]);
        assert!(
            text.contains("  [INFO] git (/w)   last_query=1m30s ago\n"),
            "{text}"
        );
    }

    fn daemon_payload(dropped: u64) -> serde_json::Value {
        serde_json::json!({
            "pid": 1, "version": "x", "uptime_secs": 5, "socket_path": "/s",
            "requests_total": 1, "in_flight": 0, "active_watchers": 0, "cache_entries": 0,
            "watch_backend": "native", "verdicts": [], "stats_dropped": dropped,
        })
    }

    #[test]
    fn the_daemon_line_shows_stats_dropped_when_nonzero() {
        let (text, _) = render_daemon(&daemon_payload(7));
        assert!(
            text.contains("cache_entries=0  stats_dropped=7\n"),
            "{text}"
        );
        let (text, _) = render_daemon(&daemon_payload(0));
        assert!(!text.contains("stats_dropped"), "{text}");
    }
}

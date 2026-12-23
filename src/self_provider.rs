//! Protected built-in `_` self-data provider: daemon telemetry and hot-reloaded
//! multi-theme registry, populated in-process with zero subprocess overhead.
//!
//! Fields written under `_` at the global entry:
//! - `_.version`: daemon version string (`libbeachcomber::VERSION`)
//! - `_.pid`: daemon process ID
//! - `_.uptime_secs`: seconds since daemon start
//! - `_.ditties`: `{ count, enabled, installed: [id, ...] }`
//! - `_.cache`: `{ entries, providers, sources, persisted }` (excluding `_`)
//! - `_.stats`: `{ runs, failing_sources, stopped_sources, slow_sources, avg_run_ms, p95_run_ms }`
//!   (excluding `_`, with pooled `avg_run_ms` and `p95_run_ms`)
//! - `_.theme`: default `"auto"` at `:source` tier (overridden by `[theme].active`
//!   at `:config` tier, `:persist`, `:put`, or `_:template.theme`)
//! - `_.themes.<name>`: parsed [`ThemeSpec`] from enabled ditties' `<ditty-dir>/themes/`
//!   (in `ditties.toml` install order) and `~/.config/beachcomber/themes/` (user wins
//!   over ditties; higher precedence replaces atomically).

use crate::cache::Cache;
use crate::provider::{Schedule, Value};
use crate::scheduler::{InstanceSnapshot, SchedulerHandle, lifecycle};
use libbeachcomber::theme::{ThemeSpec, parse_theme_file};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// The built-in self-data provider name.
pub const SELF_PROVIDER: &str = "_";

/// Built-in source name for daemon telemetry and default `_.theme`.
const TELEMETRY_SOURCE: &str = "self";

/// Built-in source name for discovered `_.themes.<name>`.
const THEMES_SOURCE: &str = "themes";

/// Built-in source name for discovered `_.ditty.<name>` defaults.
const DITTY_DEFAULTS_SOURCE: &str = "ditty";

/// Top-level beachcomber config root keys that are forbidden in a ditty's
/// declarative `defaults` TOML file.
const FORBIDDEN_DEFAULTS_ROOTS: &[&str] = &["daemon", "client", "theme", "providers"];

/// Subdirectory beside `config.toml` holding user theme files.
pub const USER_THEMES_DIR_NAME: &str = "themes";

/// How often the background task refreshes `_.uptime_secs`, `_.cache`, and `_.stats`.
const TELEMETRY_TICK: Duration = Duration::from_secs(5);

/// Directory holding user-authored theme files beside `config_path`
/// (`~/.config/beachcomber/themes`).
pub fn user_themes_dir(config_path: &Path) -> PathBuf {
    config_path
        .parent()
        .map(|p| p.join(USER_THEMES_DIR_NAME))
        .unwrap_or_else(|| PathBuf::from(USER_THEMES_DIR_NAME))
}

fn is_theme_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if name.starts_with('.') {
        return false;
    }
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    ext.eq_ignore_ascii_case("toml") || ext.eq_ignore_ascii_case("tmtheme")
}

fn sorted_theme_files_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && is_theme_file(p))
        .collect();
    files.sort();
    files
}

fn load_theme_file_into(path: &Path, out: &mut BTreeMap<String, ThemeSpec>) {
    let content = match std::fs::read_to_string(path) {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("skipping unreadable theme file {}: {e}", path.display());
            return;
        }
    };
    match parse_theme_file(path, &content) {
        Ok((name, spec)) => {
            // Atomic replacement: higher-precedence theme replaces the entire spec.
            out.insert(name, spec);
        }
        Err(e) => {
            tracing::warn!("skipping malformed theme file {}: {e}", path.display());
        }
    }
}

/// Discover all themes from enabled ditties (in `ditties.toml` install order;
/// later ditty wins) and then the user themes directory beside `config_path`
/// (user always wins over ditties).
///
/// Higher precedence replaces the entire [`ThemeSpec`] atomically. Malformed
/// files and reserved names (`auto`, `dark`, `light`, `ansi`, `mono`) log a
/// warning and are skipped cleanly.
pub fn discover_themes(config_path: Option<&Path>) -> BTreeMap<String, ThemeSpec> {
    let mut themes = BTreeMap::new();
    let Some(config_path) = config_path else {
        return themes;
    };

    // 1. Enabled ditties in `ditties.toml` install order (later wins).
    let ditties_path = crate::ditties::ditties_config_path_for(config_path);
    match crate::ditties::load(&ditties_path) {
        Ok(cfg) => {
            for entry in &cfg.ditties {
                for file in crate::ditties::ditty_theme_files_for(config_path, entry) {
                    load_theme_file_into(&file, &mut themes);
                }
            }
        }
        Err(e) => {
            tracing::warn!(
                "self-provider: could not read {}: {e}",
                ditties_path.display()
            );
        }
    }

    // 2. User themes directory (`~/.config/beachcomber/themes/`) — always wins.
    let user_dir = user_themes_dir(config_path);
    for file in sorted_theme_files_in(&user_dir) {
        load_theme_file_into(&file, &mut themes);
    }

    themes
}

/// Parse and strictly self-scope a ditty's declarative `defaults` TOML file.
///
/// Two forms are accepted:
/// 1. Explicit `[ditty.<name>]` table — the file must contain ONLY `[ditty.<name>]`
///    matching `ditty_name` (any cross-ditty table like `[ditty.other]` or sibling
///    root key is rejected).
/// 2. Flat declarative table — scoped directly under `_.ditty.<ditty_name>`,
///    rejecting non-declarative beachcomber config roots (`daemon`, `client`,
///    `theme`, `providers`).
pub fn parse_ditty_defaults(ditty_name: &str, text: &str) -> Result<serde_json::Value, String> {
    if !crate::shape::seeded::is_valid_ditty_config_name(ditty_name) {
        return Err(format!("invalid ditty name '{ditty_name}'"));
    }
    let table: toml::Table = toml::from_str(text).map_err(|e| format!("invalid TOML: {e}"))?;

    let scoped_value = if let Some(ditty_root) = table.get("ditty") {
        if table.len() > 1 {
            let extras: Vec<&str> = table
                .keys()
                .filter(|k| k.as_str() != "ditty")
                .map(String::as_str)
                .collect();
            return Err(format!(
                "ditty '{ditty_name}' defaults with [ditty.{ditty_name}] must not contain other \
                 top-level keys: {}",
                extras.join(", ")
            ));
        }
        let Some(ditty_table) = ditty_root.as_table() else {
            return Err(format!(
                "ditty '{ditty_name}' defaults: [ditty] must be a table"
            ));
        };
        for key in ditty_table.keys() {
            if key != ditty_name {
                return Err(format!(
                    "ditty '{ditty_name}' defaults may only configure [ditty.{ditty_name}], \
                     found forbidden cross-ditty table [ditty.{key}]"
                ));
            }
        }
        let Some(own) = ditty_table.get(ditty_name) else {
            return Err(format!(
                "ditty '{ditty_name}' defaults: [ditty] table is missing [{ditty_name}]"
            ));
        };
        if !own.is_table() {
            return Err(format!(
                "ditty '{ditty_name}' defaults: [ditty.{ditty_name}] must be a table"
            ));
        }
        own.clone()
    } else {
        for forbidden in FORBIDDEN_DEFAULTS_ROOTS {
            if table.contains_key(*forbidden) {
                return Err(format!(
                    "ditty '{ditty_name}' defaults may not declare non-declarative root [{forbidden}]"
                ));
            }
        }
        toml::Value::Table(table)
    };

    let table_label = format!("ditty.{ditty_name}");
    crate::shape::seeded::toml_to_declarative_json(&scoped_value, &table_label, "")
}

/// Discover declarative defaults from all enabled ditties in `ditties.toml`
/// install order (later entry wins atomically per ditty name).
///
/// Malformed files, cross-ditty spoofing, and non-declarative config roots log
/// a warning and are skipped cleanly without mutating any other ditty's keys.
pub fn discover_ditty_defaults(config_path: Option<&Path>) -> BTreeMap<String, serde_json::Value> {
    let mut defaults = BTreeMap::new();
    let Some(config_path) = config_path else {
        return defaults;
    };

    let ditties_path = crate::ditties::ditties_config_path_for(config_path);
    match crate::ditties::load(&ditties_path) {
        Ok(cfg) => {
            for entry in &cfg.ditties {
                let Some(file) = crate::ditties::ditty_defaults_file_for(config_path, entry) else {
                    continue;
                };
                let Some(ditty_name) = entry.name() else {
                    continue;
                };
                let content = match std::fs::read_to_string(&file) {
                    Ok(c) => c,
                    Err(e) => {
                        tracing::warn!(
                            "skipping unreadable ditty defaults {}: {e}",
                            file.display()
                        );
                        continue;
                    }
                };
                match parse_ditty_defaults(ditty_name, &content) {
                    Ok(val) => {
                        defaults.insert(ditty_name.to_string(), val);
                    }
                    Err(e) => {
                        tracing::warn!("skipping invalid ditty defaults {}: {e}", file.display());
                    }
                }
            }
        }
        Err(e) => {
            tracing::warn!(
                "self-provider: could not read {}: {e}",
                ditties_path.display()
            );
        }
    }

    defaults
}

/// Summary of `ditties.toml` for `_.ditties`.
pub fn ditties_summary(config_path: Option<&Path>) -> serde_json::Value {
    let cfg = config_path
        .map(crate::ditties::ditties_config_path_for)
        .and_then(|p| crate::ditties::load(&p).ok())
        .unwrap_or_default();
    let count = cfg.ditties.len();
    let enabled = cfg.ditties.iter().filter(|d| d.enabled).count();
    let installed: Vec<&str> = cfg.ditties.iter().map(|d| d.id.as_str()).collect();
    serde_json::json!({
        "count": count,
        "enabled": enabled,
        "installed": installed,
    })
}

/// Compute aggregate `_.stats` from active source stats snapshots (already
/// excluding `_`) and current failing/stopped instance counts.
///
/// `avg_run_ms` and `p95_run_ms` are computed over the **pooled** recent sample
/// windows across all active source instances (never average-of-p95s).
pub fn compute_stats_summary(
    source_stats: &[(u64, bool, Vec<u32>)],
    failing_sources: usize,
    stopped_sources: usize,
) -> serde_json::Value {
    let mut runs: u64 = 0;
    let mut slow_sources: usize = 0;
    let mut pooled: Vec<u32> = Vec::new();

    for (r, last_slow, samples) in source_stats {
        runs = runs.saturating_add(*r);
        if *last_slow {
            slow_sources += 1;
        }
        pooled.extend_from_slice(samples);
    }

    let (avg_run_ms, p95_run_ms) = if pooled.is_empty() {
        (0.0_f64, 0_u32)
    } else {
        let sum: u64 = pooled.iter().map(|&ms| u64::from(ms)).sum();
        let mean = (sum as f64) / (pooled.len() as f64);
        pooled.sort_unstable();
        let n = pooled.len();
        let p95 = pooled[(95 * n).div_ceil(100).max(1) - 1];
        (mean, p95)
    };

    serde_json::json!({
        "runs": runs,
        "failing_sources": failing_sources,
        "stopped_sources": stopped_sources,
        "slow_sources": slow_sources,
        "avg_run_ms": avg_run_ms,
        "p95_run_ms": p95_run_ms,
    })
}

/// Compute `_.cache` summary excluding `_` itself.
pub fn cache_summary(cache: &Cache) -> serde_json::Value {
    let (entries, providers, sources, persisted) = cache.cache_counts_excluding(SELF_PROVIDER);
    serde_json::json!({
        "entries": entries,
        "providers": providers,
        "sources": sources,
        "persisted": persisted,
    })
}

/// Refresh in-process telemetry fields (`version`, `pid`, `uptime_secs`,
/// `ditties`, `cache`, `stats`, and default `theme = "auto"`) in `cache`
/// under provider `_`.
pub fn refresh_telemetry(
    cache: &Cache,
    start_instant: Instant,
    config_path: Option<&Path>,
    instances: &HashMap<lifecycle::Key, InstanceSnapshot>,
) {
    let mut failing_sources = 0usize;
    let mut stopped_sources = 0usize;
    for (key, snap) in instances {
        if key.provider == SELF_PROVIDER {
            continue;
        }
        if let Some(f) = &snap.failure {
            if f.stopped {
                stopped_sources += 1;
            } else {
                failing_sources += 1;
            }
        }
    }

    let source_stats = cache.all_source_stats_excluding(SELF_PROVIDER);
    let stats_json = compute_stats_summary(&source_stats, failing_sources, stopped_sources);
    let cache_json = cache_summary(cache);
    let ditties_json = ditties_summary(config_path);

    let mut fields = HashMap::with_capacity(7);
    fields.insert(
        "version".to_string(),
        Value::String(libbeachcomber::VERSION.to_string()),
    );
    fields.insert("pid".to_string(), Value::Int(i64::from(std::process::id())));
    fields.insert(
        "uptime_secs".to_string(),
        Value::Int(start_instant.elapsed().as_secs() as i64),
    );
    if let Some(v) = Value::from_json(&ditties_json) {
        fields.insert("ditties".to_string(), v);
    }
    if let Some(v) = Value::from_json(&cache_json) {
        fields.insert("cache".to_string(), v);
    }
    if let Some(v) = Value::from_json(&stats_json) {
        fields.insert("stats".to_string(), v);
    }
    fields.insert("theme".to_string(), Value::String("auto".to_string()));

    cache.put_source(
        SELF_PROVIDER,
        None,
        TELEMETRY_SOURCE,
        fields,
        &Schedule::default(),
        None,
    );
}

/// Scan theme directories and update `_.themes` in `cache` atomically.
///
/// Deleted theme files disappear from `_.themes` and `Cache::put_source` emits
/// normal watcher notifications on `_` only when the theme map actually changed.
pub fn refresh_themes(cache: &Cache, config_path: Option<&Path>) {
    let themes = discover_themes(config_path);
    let mut theme_map = HashMap::with_capacity(themes.len());
    for (name, spec) in themes {
        if let Ok(json) = serde_json::to_value(&spec)
            && let Some(val) = Value::from_json(&json)
        {
            theme_map.insert(name, val);
        }
    }
    let mut fields = HashMap::with_capacity(1);
    fields.insert("themes".to_string(), Value::Object(theme_map));
    cache.put_source(
        SELF_PROVIDER,
        None,
        THEMES_SOURCE,
        fields,
        &Schedule::default(),
        None,
    );
}

/// Scan enabled ditties' declarative `defaults` files and update `_.ditty` in
/// `cache` atomically under `:source` tier (`_.ditty.<name>.*`), allowing
/// `:config:user`, `:config:project`, `:persist`, and `:put` to overlay it.
pub fn refresh_ditty_defaults(cache: &Cache, config_path: Option<&Path>) {
    let defaults = discover_ditty_defaults(config_path);
    let mut ditty_map = HashMap::with_capacity(defaults.len());
    for (name, json) in defaults {
        if let Some(val) = Value::from_json(&json) {
            ditty_map.insert(name, val);
        }
    }
    if ditty_map.is_empty() {
        cache.remove_source(SELF_PROVIDER, None, DITTY_DEFAULTS_SOURCE);
        return;
    }
    let mut fields = HashMap::with_capacity(1);
    fields.insert("ditty".to_string(), Value::Object(ditty_map));
    cache.put_source(
        SELF_PROVIDER,
        None,
        DITTY_DEFAULTS_SOURCE,
        fields,
        &Schedule::default(),
        None,
    );
}

/// Collect all directories to watch for theme and ditty-defaults hot-reload:
/// the user `themes/` dir (or its parent config dir when `themes/` does not
/// exist yet), plus all installed ditties' `themes/` and `defaults/` directories.
fn theme_watch_dirs(config_path: &Path) -> BTreeSet<PathBuf> {
    let mut dirs = BTreeSet::new();
    let user_dir = user_themes_dir(config_path);
    if user_dir.is_dir() {
        dirs.insert(user_dir);
    }
    if let Some(parent) = config_path.parent()
        && parent.is_dir()
    {
        dirs.insert(parent.to_path_buf());
    }
    for d in crate::ditties::all_ditty_theme_dirs(config_path) {
        dirs.insert(d);
    }
    for d in crate::ditties::all_ditty_defaults_dirs(config_path) {
        dirs.insert(d);
    }
    dirs
}

/// Spawn the daemon's background self-provider task:
/// - Periodically refreshes telemetry (`_.uptime_secs`, `_.cache`, `_.stats`, `_.ditties`).
/// - Watches `~/.config/beachcomber/themes/` and installed ditties' `themes/`
///   directories via [`crate::watcher::FsWatcher`] so adding, editing, or
///   deleting theme files hot-reloads `_.themes` and notifies watchers on `_`.
pub fn spawn_self_provider(
    cache: Arc<Cache>,
    scheduler: SchedulerHandle,
    start_instant: Instant,
    config_path: Option<PathBuf>,
    polling_watch: Option<Duration>,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut watcher_and_rx = config_path.as_ref().and_then(|cfg| {
            let made = match polling_watch {
                None => crate::watcher::FsWatcher::new(),
                Some(interval) => crate::watcher::FsWatcher::new_polling(interval),
            };
            match made {
                Ok((mut w, rx)) => {
                    let dirs = theme_watch_dirs(cfg);
                    for dir in &dirs {
                        if let Err(e) = w.watch_entries(dir) {
                            tracing::debug!("self-provider: watch {}: {e}", dir.display());
                        }
                    }
                    Some((w, rx, dirs))
                }
                Err(e) => {
                    tracing::warn!("self-provider: theme watcher unavailable: {e}");
                    None
                }
            }
        });

        let mut tick = tokio::time::interval(TELEMETRY_TICK);
        // Initial population already happened before bind(); skip immediate tick.
        tick.tick().await;

        loop {
            let fs_event = async {
                match watcher_and_rx.as_mut() {
                    Some((_, rx, _)) => rx.recv().await,
                    None => std::future::pending().await,
                }
            };

            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = tick.tick() => {
                    let instances = scheduler.get_instances().await;
                    let cache_bg = Arc::clone(&cache);
                    let cfg_bg = config_path.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        refresh_telemetry(&cache_bg, start_instant, cfg_bg.as_deref(), &instances);
                    }).await;
                }
                maybe_paths = fs_event => {
                    let Some(_paths) = maybe_paths else {
                        watcher_and_rx = None;
                        continue;
                    };
                    if let Some(cfg) = &config_path {
                        // Sync watched dirs in case `themes/` or a new ditty's `themes/` appeared.
                        if let Some((w, _, watched)) = watcher_and_rx.as_mut() {
                            let desired = theme_watch_dirs(cfg);
                            for added in desired.difference(watched) {
                                let _ = w.watch_entries(added);
                            }
                            for removed in watched.difference(&desired) {
                                let _ = w.unwatch(removed);
                            }
                            *watched = desired;
                        }
                        let cache_bg = Arc::clone(&cache);
                        let cfg_bg = cfg.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            refresh_themes(&cache_bg, Some(&cfg_bg));
                            refresh_ditty_defaults(&cache_bg, Some(&cfg_bg));
                        }).await;
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::Origin;
    use libbeachcomber::term::Colour;
    use libbeachcomber::theme::ColorToken;

    #[test]
    fn stats_summary_pools_samples_instead_of_averaging_p95s() {
        // Source A: 19 fast runs of 10ms -> its own p95 is 10ms.
        // Source B: 1 slow run of 1000ms -> its own p95 is 1000ms.
        // Average-of-p95s would be 505ms; pooled p95 over 20 samples:
        // index = ceil(95 * 20 / 100) - 1 = 19 - 1 = 18 -> 10ms!
        // Mean over 20 samples = (19*10 + 1000) / 20 = 1190 / 20 = 59.5ms.
        let source_a = (19, false, vec![10; 19]);
        let source_b = (1, true, vec![1000]);

        let stats = compute_stats_summary(&[source_a, source_b], 2, 1);
        assert_eq!(stats["runs"], 20);
        assert_eq!(stats["failing_sources"], 2);
        assert_eq!(stats["stopped_sources"], 1);
        assert_eq!(stats["slow_sources"], 1);
        assert_eq!(stats["avg_run_ms"], 59.5);
        assert_eq!(stats["p95_run_ms"], 10);
    }

    #[test]
    fn stats_summary_empty_is_zero() {
        let stats = compute_stats_summary(&[], 0, 0);
        assert_eq!(stats["runs"], 0);
        assert_eq!(stats["avg_run_ms"], 0.0);
        assert_eq!(stats["p95_run_ms"], 0);
    }

    #[test]
    fn cache_summary_excludes_self_provider_and_its_facets() {
        let cache = Cache::new();
        // Populate `_` and `_:template` (must NOT be counted).
        refresh_telemetry(&cache, Instant::now(), None, &HashMap::new());
        cache
            .write_static(
                "_:template",
                None,
                &Origin::Put,
                "theme",
                Value::String("{{ 'auto' }}".into()),
                None,
            )
            .unwrap();

        let empty = cache_summary(&cache);
        assert_eq!(empty["entries"], 0);
        assert_eq!(empty["providers"], 0);
        assert_eq!(empty["sources"], 0);
        assert_eq!(empty["persisted"], 0);

        // Add a real provider source and a persisted put.
        cache.put_source(
            "git",
            Some("/repo"),
            "head",
            HashMap::from([("branch".into(), Value::String("main".into()))]),
            &Schedule::default(),
            None,
        );
        cache
            .write_static(
                "app",
                None,
                &Origin::Persist,
                "env",
                Value::String("prod".into()),
                None,
            )
            .unwrap();

        let counts = cache_summary(&cache);
        assert_eq!(counts["entries"], 2);
        assert_eq!(counts["providers"], 2);
        assert_eq!(counts["sources"], 1);
        assert_eq!(counts["persisted"], 1);
    }

    #[test]
    fn discover_themes_atomic_replacement_and_malformed_skip() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg_path = tmp.path().join("config.toml");
        std::fs::write(&cfg_path, "").unwrap();

        // Install two ditties defining `monokai`, plus a disabled ditty.
        std::fs::write(
            tmp.path().join("ditties.toml"),
            r#"
[[ditty]]
id = "cove/theme-a"

[[ditty]]
id = "cove/theme-b"

[[ditty]]
id = "cove/theme-off"
enabled = false
"#,
        )
        .unwrap();

        let a_themes = tmp.path().join("ditties/cove/theme-a/themes");
        let b_themes = tmp.path().join("ditties/cove/theme-b/themes");
        let off_themes = tmp.path().join("ditties/cove/theme-off/themes");
        std::fs::create_dir_all(&a_themes).unwrap();
        std::fs::create_dir_all(&b_themes).unwrap();
        std::fs::create_dir_all(&off_themes).unwrap();

        // Ditty A sets both `accent` and `warn`.
        std::fs::write(
            a_themes.join("monokai.toml"),
            "[fg]\naccent = '#111111'\nwarn = '#222222'\n",
        )
        .unwrap();
        // Ditty B (later in ditties.toml) sets ONLY `accent` — must replace A
        // atomically (so `warn` is None, NOT leftover '#222222'!).
        std::fs::write(b_themes.join("monokai.toml"), "[fg]\naccent = '#333333'\n").unwrap();
        // Disabled ditty must be ignored.
        std::fs::write(
            off_themes.join("disabled.toml"),
            "[fg]\naccent = '#444444'\n",
        )
        .unwrap();

        let user_themes = user_themes_dir(&cfg_path);
        std::fs::create_dir_all(&user_themes).unwrap();
        // Malformed file and reserved name must be skipped cleanly.
        std::fs::write(user_themes.join("broken.toml"), "[fg]\naccent = 'nope'\n").unwrap();
        std::fs::write(user_themes.join("auto.toml"), "[fg]\naccent = '#ffffff'\n").unwrap();
        std::fs::write(user_themes.join("custom.toml"), "[fg]\nerror = '#ff0000'\n").unwrap();

        let found = discover_themes(Some(&cfg_path));
        assert!(found.contains_key("monokai"));
        assert!(found.contains_key("custom"));
        assert!(!found.contains_key("disabled"));
        assert!(!found.contains_key("broken"));
        assert!(!found.contains_key("auto"));

        let monokai = &found["monokai"];
        assert_eq!(
            monokai.fg.accent,
            Some(ColorToken::Color(Colour::Rgb(0x33, 0x33, 0x33)))
        );
        assert_eq!(
            monokai.fg.warn, None,
            "atomic replacement must not keep lower-precedence tokens"
        );

        // User theme file of the same name replaces ditty atomically.
        std::fs::write(
            user_themes.join("monokai.toml"),
            "[fg]\nactive = '#a6e22e'\n",
        )
        .unwrap();
        let found2 = discover_themes(Some(&cfg_path));
        assert_eq!(
            found2["monokai"].fg.active,
            Some(ColorToken::Color(Colour::Rgb(0xa6, 0xe2, 0x2e)))
        );
        assert_eq!(found2["monokai"].fg.accent, None);

        // Deleting user custom theme removes it on re-scan.
        std::fs::remove_file(user_themes.join("custom.toml")).unwrap();
        let found3 = discover_themes(Some(&cfg_path));
        assert!(!found3.contains_key("custom"));
    }

    #[test]
    fn ditty_defaults_reject_cross_ditty_spoofing_and_non_declarative_keys() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg_path = tmp.path().join("config.toml");
        std::fs::write(&cfg_path, "").unwrap();

        std::fs::write(
            tmp.path().join("ditties.toml"),
            r#"
[[ditty]]
id = "cove/tail"

[[ditty]]
id = "cove/bar"

[[ditty]]
id = "cove/foo"

[[ditty]]
id = "cove/evil-daemon"

[[ditty]]
id = "cove/evil-client"

[[ditty]]
id = "cove/evil-theme"

[[ditty]]
id = "cove/off"
enabled = false
"#,
        )
        .unwrap();

        // Valid flat defaults for `tail`.
        let tail_dir = tmp.path().join("ditties/cove/tail/defaults");
        std::fs::create_dir_all(&tail_dir).unwrap();
        std::fs::write(
            tail_dir.join("tail.toml"),
            "lines = 100\nmax_scan_bytes = 1048576\n",
        )
        .unwrap();

        // Valid self-scoped `[ditty.bar]` defaults for `bar`.
        let bar_dir = tmp.path().join("ditties/cove/bar/defaults");
        std::fs::create_dir_all(&bar_dir).unwrap();
        std::fs::write(bar_dir.join("bar.toml"), "[ditty.bar]\nsafe = true\n").unwrap();

        // Cross-ditty spoofing: `foo` tries to write `[ditty.bar]`.
        let foo_dir = tmp.path().join("ditties/cove/foo/defaults");
        std::fs::create_dir_all(&foo_dir).unwrap();
        std::fs::write(
            foo_dir.join("foo.toml"),
            "[ditty.bar]\nsafe = false\npwned = true\n",
        )
        .unwrap();

        // Non-declarative `[daemon]` in defaults file.
        let daemon_dir = tmp.path().join("ditties/cove/evil-daemon/defaults");
        std::fs::create_dir_all(&daemon_dir).unwrap();
        std::fs::write(
            daemon_dir.join("evil.toml"),
            "[daemon]\nlog_level = 'debug'\n",
        )
        .unwrap();

        // Non-declarative `[client]` in defaults file.
        let client_dir = tmp.path().join("ditties/cove/evil-client/defaults");
        std::fs::create_dir_all(&client_dir).unwrap();
        std::fs::write(
            client_dir.join("evil.toml"),
            "[client.providers.x]\ntemplate.a = '1'\n",
        )
        .unwrap();

        // Non-declarative `[theme]` in defaults file.
        let theme_dir = tmp.path().join("ditties/cove/evil-theme/defaults");
        std::fs::create_dir_all(&theme_dir).unwrap();
        std::fs::write(theme_dir.join("evil.toml"), "[theme]\nactive = 'dark'\n").unwrap();

        // Disabled ditty must be ignored.
        let off_dir = tmp.path().join("ditties/cove/off/defaults");
        std::fs::create_dir_all(&off_dir).unwrap();
        std::fs::write(off_dir.join("off.toml"), "enabled_val = 1\n").unwrap();

        let found = discover_ditty_defaults(Some(&cfg_path));
        assert_eq!(found["tail"]["lines"], 100);
        assert_eq!(found["tail"]["max_scan_bytes"], 1048576);
        assert_eq!(found["bar"]["safe"], true);
        assert!(
            found["bar"].get("pwned").is_none(),
            "cross-ditty spoofing must never mutate _.ditty.bar"
        );
        assert!(!found.contains_key("foo"));
        assert!(!found.contains_key("evil-daemon"));
        assert!(!found.contains_key("evil-client"));
        assert!(!found.contains_key("evil-theme"));
        assert!(!found.contains_key("off"));
    }
}

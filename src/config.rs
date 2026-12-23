use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub mod compiled;
pub mod excise;
pub mod migrate;

/// Deep-merge `overlay` onto `base`: matching table keys recurse; everything
/// else (scalars, arrays, and table/non-table type mismatches) is last-wins
/// — `overlay`'s value replaces whatever was at that slot in `base`.
///
/// This is the composition primitive behind conf.d drop-ins (canon
/// `docs/roadmap.md` conf.d convention): a drop-in overriding one key of
/// `[daemon.providers.x]` must not clobber the rest of that block, which is exactly
/// what table recursion gives us — only overlapping keys are touched.
pub fn deep_merge_toml(base: &mut toml::Value, overlay: toml::Value) {
    match (base, overlay) {
        (toml::Value::Table(base_table), toml::Value::Table(overlay_table)) => {
            for (key, val) in overlay_table {
                match base_table.get_mut(&key) {
                    Some(existing) => deep_merge_toml(existing, val),
                    None => {
                        base_table.insert(key, val);
                    }
                }
            }
        }
        (base_slot, overlay_val) => {
            *base_slot = overlay_val;
        }
    }
}

/// Compose configuration layers respecting `:config` tier rules:
/// - `defaults/` files deep-merge with each other.
/// - Files belonging to the *same* ditty deep-merge with each other.
/// - Across *different* ditties (in `ditties.toml` install order), colliding
///   Sources (`daemon.providers.<p>.sources.<s>`), provider non-`sources` keys,
///   and top-level `client.providers.<p>.{template,macro,var}.<k>` subtrees
///   replace whole rather than half-merging.
/// - User layers (`config.toml`, `conf.d/`) deep-merge on top of `:ditty`.
pub fn compose_toml(layers: &[(PathBuf, toml::Value)], config_path: Option<&Path>) -> toml::Value {
    let mut defaults_merged = empty_table();
    let mut ditties_in_order: Vec<(String, toml::Value)> = Vec::new();
    let mut user_layers: Vec<&toml::Value> = Vec::new();

    for (file, layer) in layers {
        match Config::tier_of(config_path, file) {
            ConfigTier::Default => deep_merge_toml(&mut defaults_merged, layer.clone()),
            ConfigTier::Ditty(id) => {
                if let Some((last_id, last_val)) = ditties_in_order.last_mut()
                    && *last_id == id
                {
                    deep_merge_toml(last_val, layer.clone());
                } else {
                    ditties_in_order.push((id, layer.clone()));
                }
            }
            ConfigTier::User | ConfigTier::Project => user_layers.push(layer),
        }
    }

    let mut ditties_merged = empty_table();
    for (_, ditty_val) in ditties_in_order {
        merge_ditty_layer(&mut ditties_merged, ditty_val);
    }

    let mut merged = defaults_merged;
    deep_merge_toml(&mut merged, ditties_merged);
    for user in user_layers {
        deep_merge_toml(&mut merged, user.clone());
    }
    merged
}

/// Merge one ditty's combined TOML onto earlier ditties without half-merging
/// colliding Sources, provider keys, or top-level client template/macro/var keys.
fn merge_ditty_layer(base: &mut toml::Value, overlay: toml::Value) {
    let (toml::Value::Table(base_top), toml::Value::Table(overlay_top)) = (base, overlay) else {
        return;
    };
    for (root, val) in overlay_top {
        match (root.as_str(), base_top.get_mut(&root), val) {
            ("daemon", Some(toml::Value::Table(b_daemon)), toml::Value::Table(o_daemon)) => {
                for (k, v) in o_daemon {
                    match (k.as_str(), b_daemon.get_mut(&k), v) {
                        (
                            "providers",
                            Some(toml::Value::Table(b_provs)),
                            toml::Value::Table(o_provs),
                        ) => {
                            for (p, p_val) in o_provs {
                                match (b_provs.get_mut(&p), p_val) {
                                    (Some(toml::Value::Table(b_p)), toml::Value::Table(o_p)) => {
                                        for (pk, pv) in o_p {
                                            match (pk.as_str(), b_p.get_mut(&pk), pv) {
                                                (
                                                    "sources",
                                                    Some(toml::Value::Table(b_srcs)),
                                                    toml::Value::Table(o_srcs),
                                                ) => {
                                                    // Replace each colliding Source whole.
                                                    for (s, sv) in o_srcs {
                                                        b_srcs.insert(s, sv);
                                                    }
                                                }
                                                (_, _, pv) => {
                                                    // Replace provider keys whole (no half-merge).
                                                    b_p.insert(pk, pv);
                                                }
                                            }
                                        }
                                    }
                                    (_, p_val) => {
                                        b_provs.insert(p, p_val);
                                    }
                                }
                            }
                        }
                        (_, Some(existing), v) => deep_merge_toml(existing, v),
                        (_, None, v) => {
                            b_daemon.insert(k, v);
                        }
                    }
                }
            }
            ("client", Some(toml::Value::Table(b_client)), toml::Value::Table(o_client)) => {
                for (k, v) in o_client {
                    match (k.as_str(), b_client.get_mut(&k), v) {
                        (
                            "providers",
                            Some(toml::Value::Table(b_provs)),
                            toml::Value::Table(o_provs),
                        ) => {
                            for (p, p_val) in o_provs {
                                match (b_provs.get_mut(&p), p_val) {
                                    (Some(toml::Value::Table(b_p)), toml::Value::Table(o_p)) => {
                                        for (section, sval) in o_p {
                                            match (section.as_str(), b_p.get_mut(&section), sval) {
                                                (
                                                    "template" | "macro" | "var",
                                                    Some(toml::Value::Table(b_sec)),
                                                    toml::Value::Table(o_sec),
                                                ) => {
                                                    // Replace each colliding top-level key whole.
                                                    for (leaf, lv) in o_sec {
                                                        b_sec.insert(leaf, lv);
                                                    }
                                                }
                                                (_, _, sval) => {
                                                    b_p.insert(section, sval);
                                                }
                                            }
                                        }
                                    }
                                    (_, p_val) => {
                                        b_provs.insert(p, p_val);
                                    }
                                }
                            }
                        }
                        (_, Some(existing), v) => deep_merge_toml(existing, v),
                        (_, None, v) => {
                            b_client.insert(k, v);
                        }
                    }
                }
            }
            (_, Some(existing), v) => deep_merge_toml(existing, v),
            (_, None, v) => {
                base_top.insert(root, v);
            }
        }
    }
}

/// The one duration grammar ([`libbeachcomber::duration`]): every flag,
/// `[daemon]` key, decorator and keyword argument that takes a duration reads
/// it, and every refusal states it.
pub use libbeachcomber::duration::{GRAMMAR as DURATION_GRAMMAR, parse as parse_duration};

/// [`parse_duration`] as clap's value parser: every duration flag takes the
/// one grammar and refuses anything else in the same words.
pub fn duration_arg(s: &str) -> Result<Duration, String> {
    parse_duration(s).ok_or_else(|| libbeachcomber::duration::refuse_parse(s))
}

/// A duration a config value holds: a string in the one grammar, or an
/// integer, which like a bare number is seconds.
pub fn duration_value(value: &toml::Value) -> Option<Duration> {
    match value {
        toml::Value::String(s) => parse_duration(s),
        toml::Value::Integer(n) => u64::try_from(*n).ok().map(Duration::from_secs),
        _ => None,
    }
}

/// [`parse_duration`], but `None` unless the duration is a whole number of
/// seconds: what every seconds-only consumer (intervals, `put --ttl`) accepts.
pub fn parse_whole_seconds(s: &str) -> Option<Duration> {
    parse_duration(s).filter(|d| d.subsec_nanos() == 0)
}

/// The `[daemon] log_level` names, lowercase; the check accepts them in any
/// case.
pub const LOG_LEVELS: [&str; 6] = ["off", "error", "warn", "info", "debug", "trace"];

/// The filter a `log_level` names, or `None` if it is not one of
/// [`LOG_LEVELS`] (case aside).
pub fn log_level_filter(name: &str) -> Option<tracing_subscriber::filter::LevelFilter> {
    use tracing_subscriber::filter::LevelFilter;
    let level = name.to_ascii_lowercase();
    LOG_LEVELS.iter().position(|l| *l == level).map(|i| {
        [
            LevelFilter::OFF,
            LevelFilter::ERROR,
            LevelFilter::WARN,
            LevelFilter::INFO,
            LevelFilter::DEBUG,
            LevelFilter::TRACE,
        ][i]
    })
}

fn deserialize_log_level<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<tracing_subscriber::filter::LevelFilter, D::Error> {
    let name = String::deserialize(d)?;
    log_level_filter(&name).ok_or_else(|| {
        serde::de::Error::custom(format!(
            "log_level must be one of {}",
            LOG_LEVELS.join(", ")
        ))
    })
}

/// A duration setting as written: a string in the one grammar, or an integer,
/// which like a bare number is seconds. Whether it is a duration at all is the
/// configuration check's to say ([`duration_value`]).
fn deserialize_duration_text<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<String>, D::Error> {
    Ok(match Option::<toml::Value>::deserialize(d)? {
        Some(toml::Value::String(s)) => Some(s),
        Some(toml::Value::Integer(n)) => Some(n.to_string()),
        Some(other) => Some(other.to_string()),
        None => None,
    })
}

/// Which tier of the `:config( :project > :user > :ditty > :default )` cascade
/// a configuration file belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigTier {
    Default,
    Ditty(String),
    User,
    Project,
}

/// The configuration: settings composed from layers, and everything wrong
/// with them. Built only by [`Config::load_from`], [`Config::from_layers`] and
/// [`Config::from_toml`] (or `Default`, which is valid by construction), so
/// every `Config` there is has had the same checks run on it; its settings are
/// read through [`Config::daemon`] and [`Config::client`].
#[derive(Debug, Clone)]
pub struct Config {
    daemon: std::sync::Arc<DaemonConfig>,
    /// `[client]`: what a client reads from the daemon's configuration; today
    /// only `providers` (`[client.providers.<p>] template.<leaf> = "…"`, seeded
    /// as `<p>:template.<leaf>`). A `toml::Value`, so that a `[client]` of the
    /// wrong type still composes and the per-file check can report it.
    client: std::sync::Arc<toml::Value>,
    /// The `config.toml` this config was loaded from, whether or not the file
    /// exists — `Config::conf_d_dir_for` gives the other half of the composed
    /// set, so the filename is spelled in one place. `Some` only for a
    /// `Config::load_from` (and so `Config::load`); `None` for one built from
    /// layers or in memory, which corresponds to no file at all.
    ///
    /// The daemon seeds the config-seeded facets and watches for changes only when this is
    /// `Some`, so an embedded or test daemon handed a hand-built `Config` reads
    /// nothing from the ambient `~/.config/beachcomber`.
    config_path: Option<PathBuf>,
    /// The layers this configuration was composed from, in composition order:
    /// the one source of truth. `errors()` were found in them and the daemon
    /// seeds its facets from them, so an edit after the load cannot slip past
    /// the check or be seeded unchecked. Empty for the default.
    layers: std::sync::Arc<Vec<(PathBuf, toml::Value)>>,
    /// `layers` deep-merged in order ([`deep_merge_toml`]): what the settings
    /// were read from, merged once.
    composed: std::sync::Arc<toml::Value>,
    /// Everything wrong with `layers`, found once when they were composed: a
    /// file that could not be read or parsed, a rule a file breaks, a value
    /// the composition cannot hold.
    errors: Vec<String>,
    /// The CLI's `--socket`: not configuration, but the one setting that beats
    /// it ([`Config::resolve_socket_path_with_source`]).
    socket_flag: Option<PathBuf>,
    /// Where this daemon keeps persisted puts ([`Config::persist_puts`]):
    /// `None`, keeping none, unless the daemon process asked for its file, so
    /// an embedded or test daemon never reads or writes the ambient one.
    puts_file: Option<PathBuf>,
    /// The files this load migrated ([`migrate`]).
    migrated: Vec<migrate::Change>,
    /// What each of `errors` took out of `layers` ([`excise`]): `layers` are
    /// what is in force, every unit an error names already gone from them.
    excised: Vec<excise::Excision>,
    /// Held-back acting leaves from `gate_ditties` / `gate_acting_edits` for `introspect trust`.
    pending_trust: std::sync::Arc<Vec<libbeachcomber::protocol::PendingTrustItem>>,
    /// The layers of the configuration in force before this one, when this is
    /// a reload's: where a unit that broke keeps its last good definition.
    last: Option<std::sync::Arc<excise::Layers>>,
    /// The parsed `ditties.toml` registry loaded alongside `config_path`.
    ditties: std::sync::Arc<crate::ditties::DittiesConfig>,
}

/// What the composed layers deserialize to: the two roots. Private, so the
/// only way to a `Config` is through `compose`.
#[derive(Deserialize)]
#[serde(default)]
struct Composed {
    daemon: DaemonConfig,
    #[serde(default = "empty_table")]
    client: toml::Value,
}

impl Default for Composed {
    fn default() -> Self {
        Self {
            daemon: DaemonConfig::default(),
            client: empty_table(),
        }
    }
}

/// The configuration files that compose, each parsed on its own, and the
/// errors of those that could not be: [`Config::read_layers`]'s one answer.
#[derive(Debug, Default)]
pub struct ReadLayers {
    /// In composition order, labelled by the file each came from.
    pub layers: Vec<(PathBuf, toml::Value)>,
    /// One per file that exists but could not be read or parsed, each prefixed
    /// with the file's `config:<path>` label.
    pub errors: Vec<String>,
    /// The files migrated as they were read ([`migrate::Migrator::load`]).
    pub migrated: Vec<migrate::Change>,
    /// One per error: the file it took out, or kept as it was last loaded.
    pub excised: Vec<excise::Excision>,
    /// The parsed `ditties.toml` registry, when loaded beside a `config_path`.
    pub ditties: crate::ditties::DittiesConfig,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct DaemonConfig {
    pub socket_path: Option<String>,
    /// One of [`LOG_LEVELS`], any case; the configuration check refuses
    /// anything else, so a `Config` that loaded holds a valid level.
    #[serde(deserialize_with = "deserialize_log_level")]
    pub log_level: tracing_subscriber::filter::LevelFilter,
    /// How long one run of a Source may take before it is cut off, for every
    /// Source whose `return` does not say (`timeout(...)`); see
    /// [`DaemonConfig::timeout`]. A duration in the one grammar.
    #[serde(deserialize_with = "deserialize_duration_text")]
    pub timeout: Option<String>,
    /// Path to an env file loaded at daemon startup.
    /// Each line is KEY=VALUE (or KEY="VALUE"). Blank lines and #comments are ignored.
    /// These vars are injected into the daemon's environment before any providers execute,
    /// making them reach a Source's lines as `env.VAR` (an unset one renders empty)
    /// and the commands its `_.exec()` runs.
    /// Default: `env` beside the config file.
    pub env_file: Option<String>,
    /// How often the watchdog checks the scheduler heartbeat. Default: disabled (None).
    /// Whole seconds, at least 1s, in the one duration grammar. Example: "30s", "1m", 30.
    #[serde(deserialize_with = "deserialize_duration_text")]
    pub watchdog_interval: Option<String>,
    /// How long the heartbeat can be stale before the watchdog restarts the scheduler.
    /// Default: 3x watchdog_interval; never below the interval, and not set
    /// without one.
    /// Example: "90s", "3m".
    #[serde(deserialize_with = "deserialize_duration_text")]
    pub watchdog_threshold: Option<String>,
    /// How long with no client before the daemon shuts down. Default: never.
    /// Whole seconds, at least 1s, in the one duration grammar.
    #[serde(deserialize_with = "deserialize_duration_text")]
    pub idle_shutdown: Option<String>,
    /// How long a read of a record past its lifetime waits for the record's
    /// run before answering with what is stored, for every Source whose
    /// `return` does not say (`budget(...)`); see [`DaemonConfig::budget`].
    #[serde(deserialize_with = "deserialize_duration_text")]
    pub budget: Option<String>,
    /// `[daemon.providers.<p>]`: what the daemon holds about a provider:
    /// `cache` (`[daemon.providers.<p>.cache._] decay = N`, seeded as
    /// `<p>:cache._.decay`, and `*:cache` for `<p> = _`) and `sources`
    /// (`[daemon.providers.<p>.sources.<s>]`, built by `crate::shape::build`). A `toml::Value` for
    /// the reason `Config::client` is one; the per-file check is
    /// `Config::errors`.
    #[serde(default = "empty_table")]
    pub providers: toml::Value,
    /// `[daemon.plugin]`: where `_.plugin(name, ...)` finds libraries, `path`
    /// only (`Config::plugin_path`). A `toml::Value` for the reason
    /// `Config::client` is one.
    #[serde(default = "empty_table")]
    pub plugin: toml::Value,
    /// `[daemon.limits]`: resource and safety caps applied by the daemon and
    /// template engine.
    #[serde(default)]
    pub limits: LimitsConfig,
    /// `[daemon.http]`: default per-host rate limiting and jitter for `_.url()`.
    #[serde(default)]
    pub http: HttpConfig,
    /// `[daemon.persist]`: SQLite persistence stores and retention defaults.
    #[serde(default)]
    pub persist: PersistConfig,
    /// `[daemon.secrets]`: scoped secrets backends (`env`, `file`, `shuhi`, `cmd`).
    #[serde(default)]
    pub secrets: SecretsConfig,
    /// `[daemon.stats]`: run statistics, every Source's and memo's
    /// ([`DaemonConfig::stats_settings`]).
    #[serde(default)]
    pub stats: StatsConfig,
    /// `[daemon.events]`: ring-buffer capacities and diff budgets for `events`.
    #[serde(default)]
    pub events: EventsConfig,
}

/// `[daemon.events]`: ring-buffer capacities and bounded diff budgets for the
/// daemon `events` stream.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct EventsConfig {
    pub state_ring_capacity: usize,
    pub stats_ring_capacity: usize,
    pub max_changes_per_event: usize,
    pub max_value_bytes: usize,
    pub max_event_bytes: usize,
}

impl Default for EventsConfig {
    fn default() -> Self {
        Self {
            state_ring_capacity: 512,
            stats_ring_capacity: 256,
            max_changes_per_event: 32,
            max_value_bytes: 4096,
            max_event_bytes: 16384,
        }
    }
}

/// Configuration for `[daemon.secrets]`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SecretsConfig {
    /// Prefix for the prescriptive `env` and `file` backends.
    /// Defaults to `"COMB_SECRET_"`.
    pub env_prefix: Option<String>,
    /// Optional path to a `0600`-checked `KEY=VALUE` secrets file.
    pub file: Option<String>,
    /// Optional command argv template for the `cmd` escape-hatch backend.
    pub cmd: Option<Vec<String>>,
    /// Optional provider (or `provider.source`) -> `shuhi` set name mapping.
    #[serde(default)]
    pub shuhi_sets: std::collections::HashMap<String, String>,
    /// Cache TTL in seconds for resolved secrets (default: 300s).
    pub ttl_secs: Option<u64>,
}

impl SecretsConfig {
    pub fn env_prefix(&self) -> &str {
        self.env_prefix.as_deref().unwrap_or("COMB_SECRET_")
    }

    pub fn ttl(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.ttl_secs.unwrap_or(300))
    }
}

/// Retention age cap for a persistence store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaxAge {
    Unlimited,
    Duration(Duration),
}

/// Parse a persistence `max_age` value: `"unlimited"` (case-insensitive) or a
/// duration using units `y`, `w`, `d`, `h`, `m`, `s`, `ms` (largest first,
/// each at most once).
pub fn parse_max_age(s: &str) -> Result<MaxAge, String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(
            "invalid max_age ``: expected \"unlimited\" or a duration (ms, s, m, h, d, w, y)"
                .into(),
        );
    }
    if trimmed.eq_ignore_ascii_case("unlimited") {
        return Ok(MaxAge::Unlimited);
    }
    const UNITS: [(&str, u64); 7] = [
        ("y", 365 * 86_400_000),
        ("w", 7 * 86_400_000),
        ("d", 86_400_000),
        ("h", 3_600_000),
        ("m", 60_000),
        ("s", 1_000),
        ("ms", 1),
    ];
    let err = || {
        format!(
            "invalid max_age `{trimmed}`: expected \"unlimited\" or a duration with units y, w, d, h, m, s, ms"
        )
    };
    let mut rest = trimmed;
    let mut total_ms: u64 = 0;
    let mut next_unit = 0;
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        if digits == 0 {
            return Err(err());
        }
        let n: u64 = rest[..digits].parse().map_err(|_| err())?;
        rest = &rest[digits..];
        // Match longest unit first so `ms` is not read as `m` + `s`.
        let Some((i, (unit, scale))) = UNITS
            .iter()
            .enumerate()
            .skip(next_unit)
            .filter(|(_, (u, _))| rest.starts_with(u))
            .max_by_key(|(_, (u, _))| u.len())
        else {
            return Err(err());
        };
        rest = &rest[unit.len()..];
        let added = n.checked_mul(*scale).ok_or_else(err)?;
        total_ms = total_ms.checked_add(added).ok_or_else(err)?;
        next_unit = i + 1;
    }
    Ok(MaxAge::Duration(Duration::from_millis(total_ms)))
}

/// `[daemon.persist.stores.<name>]`: per-store overrides for path and retention.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct PersistStoreConfig {
    pub path: Option<String>,
    pub max_rows: Option<u64>,
    pub max_age: Option<String>,
    pub dedupe: Option<bool>,
}

/// Fully resolved configuration for a single named SQLite persistence store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedStoreConfig {
    pub name: String,
    pub path: PathBuf,
    pub max_rows: u64,
    pub max_age: MaxAge,
    pub dedupe: bool,
}

/// `[daemon.persist]`: SQLite persistence defaults and named stores.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct PersistConfig {
    pub path: Option<String>,
    pub default_store: Option<String>,
    pub max_rows: Option<u64>,
    pub max_age: Option<String>,
    pub dedupe: Option<bool>,
    #[serde(default)]
    pub stores: BTreeMap<String, PersistStoreConfig>,
}

/// `[daemon.stats]`, and a Source's `stats` table: each key set here
/// overrides the same key of what it is laid over ([`StatsConfig::over`]).
/// Absent retention keys fall through to the store's own.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct StatsConfig {
    pub slow_ms: Option<String>,
    pub history: Option<bool>,
    pub store: Option<String>,
    pub max_rows: Option<u64>,
    pub max_age: Option<String>,
    pub dedupe: Option<bool>,
}

impl StatsConfig {
    /// `base` with each key this sets laid over it, key by key. `None` when a
    /// value does not parse: the file check's error to report.
    pub fn over(&self, base: &crate::stats::StatsSettings) -> Option<crate::stats::StatsSettings> {
        let mut out = base.clone();
        if let Some(s) = &self.slow_ms {
            out.slow_ms = parse_duration(s)?;
        }
        if let Some(h) = self.history {
            out.history = h;
        }
        if let Some(s) = &self.store {
            out.store = s.trim().into();
        }
        if let Some(n) = self.max_rows {
            out.max_rows = Some(n);
        }
        if let Some(s) = &self.max_age {
            out.max_age = Some(parse_max_age(s).ok()?);
        }
        if let Some(d) = self.dedupe {
            out.dedupe = Some(d);
        }
        Some(out)
    }
}

/// `[daemon.http]`: default per-host rate limiting and jitter for `_.url()`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct HttpConfig {
    /// Minimum interval between requests to the same host, as a rate
    /// (`"2/s"`, `"30/m"`, `"60/h"`) or a duration (`"250ms"`, `"1s"`).
    pub rate: Option<String>,
    /// Maximum random jitter added to each per-host request slot
    /// (a duration such as `"100ms"`).
    pub jitter: Option<String>,
}

/// `[daemon.limits]`: configurable resource and safety caps.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct LimitsConfig {
    /// Maximum bytes read by the `read` filter (default: 4 MiB).
    pub max_read_bytes: Option<u64>,
    /// Maximum NDJSON request line size in bytes (default: 16 MiB).
    pub max_request_bytes: Option<usize>,
    /// Maximum concurrent client socket connections (default: 256).
    pub max_connections: Option<usize>,
    /// Maximum entries returned by `glob` (default: 10,000).
    pub max_glob_entries: Option<usize>,
    /// MiniJinja execution fuel per template render (default: 500,000).
    pub template_fuel: Option<u64>,
    /// Maximum HTTP response body size in bytes for `_.url()` (default: 10 MiB).
    pub max_http_bytes: Option<u64>,
    /// Maximum rows returned by a single history query (default: 10,000).
    pub max_history_rows: Option<usize>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            daemon: Default::default(),
            client: std::sync::Arc::new(empty_table()),
            config_path: None,
            layers: Default::default(),
            composed: std::sync::Arc::new(empty_table()),
            errors: Vec::new(),
            socket_flag: None,
            puts_file: None,
            migrated: Vec::new(),
            excised: Vec::new(),
            pending_trust: std::sync::Arc::new(Vec::new()),
            last: None,
            ditties: Default::default(),
        }
    }
}

fn empty_table() -> toml::Value {
    toml::Value::Table(toml::Table::new())
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            socket_path: None,
            log_level: tracing_subscriber::filter::LevelFilter::INFO,
            timeout: None,
            env_file: None,
            watchdog_interval: None,
            watchdog_threshold: None,
            idle_shutdown: None,
            budget: None,
            providers: empty_table(),
            plugin: empty_table(),
            limits: LimitsConfig::default(),
            http: HttpConfig::default(),
            persist: PersistConfig::default(),
            secrets: SecretsConfig::default(),
            stats: StatsConfig::default(),
            events: EventsConfig::default(),
        }
    }
}

impl DaemonConfig {
    pub const DEFAULT_MAX_REQUEST_BYTES: usize = 16 * 1024 * 1024;
    pub const DEFAULT_MAX_CONNECTIONS: usize = 256;
    pub const DEFAULT_MAX_HISTORY_ROWS: usize = 10_000;

    pub fn max_read_bytes(&self) -> u64 {
        self.limits
            .max_read_bytes
            .unwrap_or(libbeachcomber::engine::DEFAULT_MAX_READ_BYTES)
    }

    pub fn max_request_bytes(&self) -> usize {
        self.limits
            .max_request_bytes
            .unwrap_or(Self::DEFAULT_MAX_REQUEST_BYTES)
            .max(1024)
    }

    pub fn max_connections(&self) -> usize {
        self.limits
            .max_connections
            .unwrap_or(Self::DEFAULT_MAX_CONNECTIONS)
            .max(1)
    }

    pub fn max_glob_entries(&self) -> usize {
        self.limits
            .max_glob_entries
            .unwrap_or(libbeachcomber::engine::DEFAULT_MAX_GLOB_ENTRIES)
    }

    pub fn template_fuel(&self) -> u64 {
        self.limits
            .template_fuel
            .unwrap_or(libbeachcomber::engine::DEFAULT_TEMPLATE_FUEL)
    }

    pub fn max_http_bytes(&self) -> u64 {
        self.limits
            .max_http_bytes
            .unwrap_or(crate::boundaries::http::DEFAULT_MAX_HTTP_BYTES)
    }

    pub fn max_history_rows(&self) -> usize {
        self.limits
            .max_history_rows
            .unwrap_or(Self::DEFAULT_MAX_HISTORY_ROWS)
            .max(1)
    }

    pub fn http_pacing(&self) -> crate::boundaries::http::HttpPacing {
        let min_interval = self
            .http
            .rate
            .as_deref()
            .and_then(|s| crate::boundaries::http::parse_rate(s).ok())
            .unwrap_or(Duration::ZERO);
        let max_jitter = self
            .http
            .jitter
            .as_deref()
            .and_then(parse_duration)
            .unwrap_or(Duration::ZERO);
        crate::boundaries::http::HttpPacing {
            min_interval,
            max_jitter,
        }
    }

    /// Apply configured safety limits to process-wide engine and HTTP boundaries.
    pub fn apply_limits(&self) {
        libbeachcomber::engine::set_limits(
            self.max_read_bytes(),
            self.max_glob_entries(),
            self.template_fuel(),
        );
        crate::boundaries::http::set_max_http_bytes(self.max_http_bytes());
        crate::boundaries::http::set_default_pacing(self.http_pacing());
    }
    /// Whole seconds, at least 1: a zero interval would panic the timer, so
    /// the accessor refuses it as well as the configuration check.
    pub fn watchdog_interval_duration(&self) -> Option<Duration> {
        self.watchdog_interval
            .as_ref()
            .and_then(|s| parse_whole_seconds(s))
            .filter(|d| !d.is_zero())
    }

    pub fn watchdog_threshold_duration(&self) -> Option<Duration> {
        if let Some(ref s) = self.watchdog_threshold {
            parse_whole_seconds(s).filter(|d| !d.is_zero())
        } else {
            // Default: 3x the watchdog interval
            self.watchdog_interval_duration().map(|d| d * 3)
        }
    }

    /// `[daemon.stats]` over the defaults: what a memo's stats use, and what
    /// every Source's `stats` table is laid over. A value that does not parse
    /// is `Config::errors`'s to report (and excised); it reads as absent here.
    pub fn stats_settings(&self) -> crate::stats::StatsSettings {
        let base = crate::stats::StatsSettings::default();
        self.stats.over(&base).unwrap_or(base)
    }

    /// `[daemon] budget`: how long a read waits for a Source before answering
    /// with what it has, for every Source whose `return` does not say. A value
    /// of the wrong shape is `Config::errors`'s to report; it reads as absent
    /// here.
    pub fn budget(&self) -> Duration {
        self.budget
            .as_deref()
            .and_then(parse_duration)
            .filter(|d| !d.is_zero())
            .unwrap_or(crate::scheduler::lifecycle::DEFAULT_BUDGET)
    }

    /// `[daemon] timeout`: how long one run of a Source may take before it is
    /// cut off, for every Source whose `return` does not say. Ten seconds
    /// unless the files say otherwise.
    pub fn timeout(&self) -> Duration {
        self.timeout
            .as_deref()
            .and_then(parse_duration)
            .filter(|d| !d.is_zero())
            .unwrap_or(crate::scheduler::lifecycle::DEFAULT_TIMEOUT)
    }

    /// `[daemon] idle_shutdown`: how long with no client before the daemon
    /// shuts down, or `None` for never.
    pub fn idle_shutdown(&self) -> Option<Duration> {
        self.idle_shutdown
            .as_deref()
            .and_then(parse_whole_seconds)
            .filter(|d| !d.is_zero())
    }
}

impl Config {
    /// The directories `_.plugin(name, ...)` searches for `lib<name>.<ext>`, in
    /// order: `[daemon.plugin] path` with a leading `~` written as `home`, or,
    /// when the list is not given, the `plugins` directory beside the config
    /// file (none for a `Config` built in memory, which reads nothing ambient).
    /// A list is replaced whole by a later layer, as any array is. A value of
    /// the wrong shape is `Config::errors`'s to report; it reads as
    /// absent here.
    pub fn plugin_path(&self, home: Option<&str>) -> Result<Vec<PathBuf>, String> {
        let listed: Option<Vec<&str>> = self
            .daemon
            .plugin
            .get("path")
            .and_then(toml::Value::as_array)
            .and_then(|list| list.iter().map(toml::Value::as_str).collect());
        match listed {
            Some(dirs) => dirs
                .into_iter()
                .map(|dir| {
                    libbeachcomber::path::expand_tilde(dir, home)
                        .map_err(|e| format!("[daemon.plugin] path entry {e}"))
                })
                .collect(),
            None => Ok(self
                .config_path
                .as_deref()
                .and_then(Path::parent)
                .map(|dir| vec![dir.join("plugins")])
                .unwrap_or_default()),
        }
    }

    /// The configuration at the default location, for a client: the config
    /// home's `config.toml` composed, a file behind the current schema read as
    /// migrated but left as it is ([`migrate::Migrator::in_memory`]). Reading
    /// config never writes it; [`Self::load_for_daemon`] does.
    pub fn load() -> Self {
        Self::load_with(&Self::config_path(), &migrate::Migrator::in_memory())
    }

    /// [`Self::load`] for the daemon, which migrates the files migration is
    /// on for ([`Self::load_from`]).
    pub fn load_for_daemon() -> Self {
        Self::load_from(&Self::config_path())
    }

    /// Compose what a daemon started now would load beside `config_path`: the
    /// `defaults/` directory as [`crate::daemon::defaults::plan`] decides the
    /// daemon leaves it (a shipped file it would write is this binary's body,
    /// one it would leave, edited or not, and any other `*.toml` are the files
    /// on disk), then the file itself, then every `conf.d/*.toml`, each
    /// directory in lexical filename order, each layer deep-merged onto the
    /// accumulated value. Nothing is written: the daemon writes the plan
    /// before it calls this, and `comb check config` calls it without.
    /// `config_path` is recorded even when no file exists there: it is where
    /// this config resolved to, and a conf.d-only installation is legitimate.
    ///
    /// Always returns a `Config`, and every problem with the files (one that
    /// cannot be read or parsed, a rule it breaks, a value the composition
    /// cannot hold) is in [`Self::errors`], what each took out of the layers
    /// in [`Self::excised`]: the daemon runs on the rest, and `comb check
    /// config` fails. Only [`Self::refusals`] stop a start.
    pub fn load_from(config_path: &Path) -> Self {
        // A process that watches its inputs ([`compiled::set_watching`])
        // and has seen no change since its last load uses that load; one that
        // saw a change reads the sources.
        let changed = match compiled::watched(config_path) {
            compiled::Watched::Quiet(config) => return config,
            compiled::Watched::Changed => true,
            compiled::Watched::Unwatched => false,
        };
        // Watched, then stamped, before the read: an edit during it is a
        // miss next time.
        let watch = compiled::Watch::new(config_path);
        let inputs = compiled::inputs(config_path);
        if !changed && let Some(config) = compiled::remembered(config_path, &inputs) {
            return config;
        }
        let kept = if changed {
            None
        } else {
            compiled::read(config_path, &inputs)
        };
        let read = match kept {
            Some(read) => read,
            None => {
                let read = Self::read_layers_with(
                    Some(&Self::defaults_dir_for(config_path)),
                    Some(config_path),
                    &Self::conf_d_dir_for(config_path),
                    &migrate::Migrator::default(),
                    None,
                    None,
                    None,
                );
                compiled::write(config_path, inputs.clone(), &read);
                read
            }
        };
        let migrated = !read.migrated.is_empty();
        let mut config = Self::compose(read, Some(config_path.to_path_buf()), None);
        config.gate_ditties(config_path);
        if !migrated {
            compiled::remember(config_path, inputs, &config, watch);
        }
        config
    }

    /// [`Self::load_from`], migrating with `migrator`. Writing the files it
    /// migrates is the daemon's: [`Self::load_from`] does, and
    /// [`migrate::Migrator::in_memory`] does not.
    pub fn load_with(config_path: &Path, migrator: &migrate::Migrator) -> Self {
        let read = Self::read_layers_with(
            Some(&Self::defaults_dir_for(config_path)),
            Some(config_path),
            &Self::conf_d_dir_for(config_path),
            migrator,
            None,
            None,
            None,
        );
        let mut config = Self::compose(read, Some(config_path.to_path_buf()), None);
        config.gate_ditties(config_path);
        config
    }

    /// [`Self::load_from`] for a reload of `running`, the configuration in
    /// force: a unit that breaks keeps its definition in `running`'s layer of
    /// the same file, where it has one ([`excise`]).
    pub fn load_after(config_path: &Path, running: &Config) -> Self {
        let last = std::sync::Arc::clone(&running.layers);
        let read = Self::read_layers_with(
            Some(&Self::defaults_dir_for(config_path)),
            Some(config_path),
            &Self::conf_d_dir_for(config_path),
            &migrate::Migrator::default(),
            None,
            Some(&last),
            Some(&running.ditties),
        );
        let mut config = Self::compose(read, Some(config_path.to_path_buf()), Some(last));
        config.gate_ditties(config_path);
        config
    }

    /// The configuration `layers` compose to, in order, with no file behind
    /// it: what an embedder or a test builds. The one constructor besides
    /// [`Self::load_from`], so the same checks run on every `Config`.
    pub fn from_layers(layers: Vec<(PathBuf, toml::Value)>) -> Self {
        Self::compose(
            ReadLayers {
                layers,
                ..ReadLayers::default()
            },
            None,
            None,
        )
    }

    fn compose(
        read: ReadLayers,
        config_path: Option<PathBuf>,
        last: Option<std::sync::Arc<excise::Layers>>,
    ) -> Self {
        let ReadLayers {
            mut layers,
            errors,
            migrated,
            excised,
            ditties,
        } = read;
        // A file's `schema` is about the file: it does not compose.
        for (_, layer) in &mut layers {
            if let Some(table) = layer.as_table_mut() {
                table.remove("schema");
            }
        }
        let mut config = Self::composed_from(layers, config_path, migrated);
        config.ditties = std::sync::Arc::new(ditties);
        let own = std::mem::replace(&mut config.errors, errors);
        config.excised = excised;
        config.last = last;
        config.excise(&own);
        config
    }

    /// Take out of the layers the unit each of `errors` names ([`excise`]),
    /// composing again and taking out what that composition's own checks then
    /// find, until nothing more is taken out. Every error is kept in
    /// [`Self::errors`], each with what it cost in [`Self::excised`]. Whether
    /// the layers changed: a caller that checks more than the composition
    /// (the provider load) checks them again.
    pub fn excise(&mut self, errors: &[String]) -> bool {
        let handled =
            |excised: &[excise::Excision], e: &String| excised.iter().any(|x| x.error == *e);
        let mut pending: Vec<String> = errors
            .iter()
            .filter(|e| !handled(&self.excised, e))
            .cloned()
            .collect();
        let mut changed_any = false;
        // Each round takes something out of finite layers, or grafts a unit
        // once: it ends. The bound is a backstop.
        for _ in 0..64 {
            if pending.is_empty() {
                break;
            }
            let changed = excise::apply(
                std::sync::Arc::make_mut(&mut self.layers),
                &pending,
                self.last.as_deref(),
                &mut self.excised,
            );
            for e in pending.drain(..) {
                if !self.errors.contains(&e) {
                    self.errors.push(e);
                }
            }
            if !changed {
                break;
            }
            changed_any = true;
            let next =
                Self::composed_from((*self.layers).clone(), self.config_path.clone(), Vec::new());
            self.daemon = next.daemon;
            self.client = next.client;
            self.composed = next.composed;
            pending = next
                .errors
                .into_iter()
                .filter(|e| !handled(&self.excised, e))
                .collect();
        }
        changed_any
    }

    /// Gate acting lines (`exec`, `execa`, `url`, `plugin`, `sql`, `persist`,
    /// remote `listening`) in `ditties/<repo>/<name>/*.toml` on every load
    /// (cold daemon startup and live reload).
    ///
    /// Held-back acting leaves from user config / ditty trust gates (for `introspect trust`).
    pub fn pending_trust(&self) -> &[libbeachcomber::protocol::PendingTrustItem] {
        &self.pending_trust
    }

    /// Any acting call in a ditty file not approved at its current content in
    /// `trust.json` is excised without grafting a prior version, so untrusted,
    /// tampered, or revoked acting lines never execute.
    pub fn gate_ditties(&mut self, config_path: &Path) {
        use crate::trust::{Decision, Standing, review, sha256_hex};

        let trust_reg = crate::trust::load().ok();
        let home = libbeachcomber::path::Home::from_env();
        let mut errors = Vec::new();
        for (file, layer) in self.layers.iter() {
            let Some(ditty_id) = crate::ditties::ditty_id_of_path(config_path, file) else {
                continue;
            };
            let acts: Vec<review::Item> = crate::project::items(layer, None)
                .into_iter()
                .filter(|it| it.class == review::Class::Acts)
                .collect();
            if acts.is_empty() {
                continue;
            }
            let approved = trust_reg
                .as_ref()
                .and_then(|r| r.open(file).ok())
                .is_some_and(|v| v.standing == Standing::Approved);
            if approved {
                continue;
            }
            let file_scope = file.to_string_lossy().into_owned();
            let label = Self::error_label(file);
            let shown = home.compact_path(file);
            for item in acts {
                let Some((leaf, table)) = item.key.split_last() else {
                    continue;
                };
                if table.is_empty() {
                    continue;
                }
                let leaf_key = item.key.join(".");
                let decision = trust_reg
                    .as_ref()
                    .and_then(|r| r.leaf_decision(&file_scope, &leaf_key, &item.text));
                if decision == Some(Decision::Approve) {
                    continue;
                }
                let table_name = table.join(".");
                let leaf_q = libbeachcomber::key::quote(leaf);
                errors.push(format!(
                    "{label}: [{table_name}] {leaf_q}: acting call in ditty is not trusted \
                     (run: comb trust {shown})"
                ));
                if decision != Some(Decision::Deny) {
                    let provider = item.key.get(2).cloned().unwrap_or_default();
                    let calls = crate::project::acting_calls(&item.text)
                        .into_iter()
                        .map(String::from)
                        .collect();
                    std::sync::Arc::make_mut(&mut self.pending_trust).push(
                        libbeachcomber::protocol::PendingTrustItem {
                            kind: "ditty".into(),
                            scope: file_scope.clone(),
                            provider,
                            leaf: leaf_key,
                            path: None,
                            sha256: sha256_hex(item.text.as_bytes()),
                            text: item.text,
                            was: None,
                            calls,
                            detail: Some(format!("ditty {ditty_id}")),
                        },
                    );
                }
            }
        }
        if !errors.is_empty() {
            // Never graft a prior version of a tampered or revoked ditty acting line.
            let saved_last = self.last.take();
            self.excise(&errors);
            self.last = saved_last;
        }
    }

    /// Gate live-reloaded acting-call edits (`exec`, `execa`, `url`, `plugin`,
    /// `secret`, `sql`, `persist`, remote `listening`) in user config files
    /// (`config.toml` and `conf.d/`).
    pub fn gate_acting_edits(&mut self, config_path: &Path, running: &Config) {
        use crate::trust::{Decision, Standing, review, sha256_hex};

        let defaults_dir = Self::defaults_dir_for(config_path);
        let ditties_dir = crate::ditties::ditties_dir_for(config_path);
        let prev_by_path: HashMap<&Path, &toml::Value> = running
            .layers
            .iter()
            .map(|(p, v)| (p.as_path(), v))
            .collect();
        let trust_reg = crate::trust::load().ok();
        let home = libbeachcomber::path::Home::from_env();

        let mut errors = Vec::new();
        for (file, layer) in self.layers.iter() {
            if file.starts_with(&defaults_dir) || file.starts_with(&ditties_dir) {
                continue;
            }
            let cur_acts: Vec<review::Item> = crate::project::items(layer, None)
                .into_iter()
                .filter(|it| it.class == review::Class::Acts)
                .collect();
            if cur_acts.is_empty() {
                continue;
            }
            let prev_acts: Vec<review::Item> = prev_by_path
                .get(file.as_path())
                .map(|v| {
                    crate::project::items(v, None)
                        .into_iter()
                        .filter(|it| it.class == review::Class::Acts)
                        .collect()
                })
                .unwrap_or_default();

            let changed: Vec<review::Entry> = review::diff(&prev_acts, &cur_acts)
                .into_iter()
                .filter(|e| matches!(e.diff, review::Diff::Added | review::Diff::Changed { .. }))
                .collect();
            if changed.is_empty() {
                continue;
            }

            let approved = trust_reg
                .as_ref()
                .and_then(|r| r.open(file).ok())
                .is_some_and(|v| v.standing == Standing::Approved);
            if approved {
                continue;
            }

            let file_scope = file.to_string_lossy().into_owned();
            let label = format!("config({})", file.display());
            let shown = home.compact_path(file);
            for entry in changed {
                let Some((leaf, table)) = entry.item.key.split_last() else {
                    continue;
                };
                if table.is_empty() {
                    continue;
                }
                let leaf_key = entry.item.key.join(".");
                let decision = trust_reg
                    .as_ref()
                    .and_then(|r| r.leaf_decision(&file_scope, &leaf_key, &entry.item.text));
                if decision == Some(Decision::Approve) {
                    continue;
                }
                let table_name = table.join(".");
                errors.push(format!(
                    "{label}: [{table_name}] {leaf}: acting call changed and is not trusted \
                     (run: comb trust {shown})"
                ));
                if decision != Some(Decision::Deny) {
                    let was = match &entry.diff {
                        review::Diff::Changed { was } => Some(was.text.clone()),
                        _ => None,
                    };
                    let provider = entry.item.key.get(2).cloned().unwrap_or_default();
                    let calls = crate::project::acting_calls(&entry.item.text)
                        .into_iter()
                        .map(String::from)
                        .collect();
                    std::sync::Arc::make_mut(&mut self.pending_trust).push(
                        libbeachcomber::protocol::PendingTrustItem {
                            kind: "file".into(),
                            scope: file_scope.clone(),
                            provider,
                            leaf: leaf_key,
                            path: None,
                            sha256: sha256_hex(entry.item.text.as_bytes()),
                            text: entry.item.text,
                            was,
                            calls,
                            detail: Some(shown.clone()),
                        },
                    );
                }
            }
        }

        if !errors.is_empty() {
            self.excise(&errors);
        }
    }

    /// Classify which `:config` tier `file` belongs to.
    pub fn tier_of(config_path: Option<&Path>, file: &Path) -> ConfigTier {
        if let Some(cfg) = config_path {
            if file.starts_with(Self::defaults_dir_for(cfg)) {
                return ConfigTier::Default;
            }
            if let Some(id) = crate::ditties::ditty_id_of_path(cfg, file) {
                return ConfigTier::Ditty(id);
            }
            return ConfigTier::User;
        }
        if file.starts_with("/defaults/") {
            ConfigTier::Default
        } else {
            ConfigTier::User
        }
    }

    /// One composition of `layers`, its errors its own checks': the rules
    /// each file breaks, a value the composition cannot hold, the watchdog.
    fn composed_from(
        layers: Vec<(PathBuf, toml::Value)>,
        config_path: Option<PathBuf>,
        migrated: Vec<migrate::Change>,
    ) -> Self {
        let mut errors = Self::validate_layers(&layers);
        let merged = compose_toml(&layers, config_path.as_deref());
        let composed = match Composed::deserialize(merged.clone()) {
            Ok(composed) => composed,
            Err(e) => {
                if errors.is_empty() {
                    errors.push(format!(
                        "config: the composed configuration does not load: {e}"
                    ));
                }
                // A setting that does not deserialize (its file's error says
                // which) leaves the settings at their defaults, but not the
                // tables: the providers and templates are still checked, so
                // one mistake hides no other.
                let table = |root: &str, key: Option<&str>| {
                    let node = merged.get(root);
                    let node = match key {
                        Some(key) => node.and_then(|n| n.get(key)),
                        None => node,
                    };
                    node.cloned().unwrap_or_else(empty_table)
                };
                let mut fallback = Composed::default();
                fallback.daemon.providers = table("daemon", Some("providers"));
                fallback.daemon.plugin = table("daemon", Some("plugin"));
                fallback.client = table("client", None);
                fallback
            }
        };
        let mut config = Config {
            daemon: std::sync::Arc::new(composed.daemon),
            client: std::sync::Arc::new(composed.client),
            config_path,
            layers: std::sync::Arc::new(layers),
            composed: std::sync::Arc::new(merged),
            errors: Vec::new(),
            socket_flag: None,
            puts_file: None,
            migrated,
            excised: Vec::new(),
            pending_trust: std::sync::Arc::new(Vec::new()),
            last: None,
            ditties: Default::default(),
        };
        errors.extend(config.watchdog_errors());
        errors.extend(
            config
                .stats_store_errors()
                .into_iter()
                .map(|e| config.locate(e)),
        );
        if let Err(persist_errors) = config.resolved_persist_stores() {
            for e in persist_errors {
                errors.push(config.locate(e));
            }
        }
        config.errors = errors;
        config
    }

    /// What each error took out of the configuration in force, or kept.
    pub fn excised(&self) -> &[excise::Excision] {
        &self.excised
    }

    /// The errors a daemon cannot start over: one that names no file, which
    /// cannot be excised ([`excise::Unit::Unnamed`]), and an excised `[daemon]
    /// socket_path`. Clients read it from the files themselves
    /// ([`Self::socket_only`]), so a daemon on the default socket in its place
    /// would serve where they do not look, or take another daemon's socket.
    pub fn refusals(&self) -> Vec<String> {
        self.excised
            .iter()
            .filter(|x| {
                !x.kept
                    && match &x.unit {
                        excise::Unit::At { path, .. } => {
                            path.len() == 2 && path[0] == "daemon" && path[1] == "socket_path"
                        }
                        excise::Unit::Unnamed => true,
                        _ => false,
                    }
            })
            .map(|x| x.error.clone())
            .collect()
    }

    /// A configuration from the text of one layer that has no file, labelled
    /// `config(<in memory>)`: what an embedder or a test builds. Text that is
    /// not TOML is an error in [`Self::errors`], as a file's would be.
    pub fn from_toml(text: &str) -> Self {
        let path = PathBuf::from("<in memory>");
        match toml::from_str::<toml::Value>(text) {
            Ok(layer) => Self::from_layers(vec![(path, layer)]),
            Err(e) => {
                let error = Self::parse_error(&path, &e, text);
                Self::compose(
                    ReadLayers {
                        excised: vec![excise::Excision {
                            error: error.clone(),
                            unit: excise::Unit::File(Self::error_label(&path)),
                            kept: false,
                        }],
                        errors: vec![error],
                        ..ReadLayers::default()
                    },
                    None,
                    None,
                )
            }
        }
    }

    /// The `[daemon]` settings.
    pub fn daemon(&self) -> &DaemonConfig {
        &self.daemon
    }

    /// The parsed `ditties.toml` registry (empty when no ditties are installed).
    pub fn ditties(&self) -> &crate::ditties::DittiesConfig {
        &self.ditties
    }

    /// `[client]`, as the value it composed to.
    pub fn client(&self) -> &toml::Value {
        &self.client
    }

    /// The `config.toml` path this configuration was loaded from (the file
    /// may not exist; see [`Self::loaded_path`]).
    pub fn config_file(&self) -> Option<&Path> {
        self.config_path.as_deref()
    }

    /// One line for a TOML parse error: the file's label, the error's own
    /// first line, which carries the line and column, and the reason, which
    /// the toml crate puts below its snippet. Verdict lists, the daemon's
    /// refusal and the reload log all show this one line.
    fn parse_error(file: &Path, e: &toml::de::Error, src: &str) -> String {
        let text = e.to_string();
        let at = text.lines().next().unwrap_or_default().trim_end();
        // The reason may run to several lines ("invalid string", "expected
        // ..."): folded, so the error stays one line.
        let reason = libbeachcomber::toml_text::reason(e, src)
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join("; ");
        if reason.is_empty() || at.contains(&reason) {
            format!("{}: {at}", Self::error_label(file))
        } else {
            format!("{}: {at}: {reason}", Self::error_label(file))
        }
    }

    /// The files this load migrated, for the daemon to log once its logger is
    /// up (each was logged as it happened, to whatever logger there was).
    pub fn migrated(&self) -> &[migrate::Change] {
        &self.migrated
    }

    /// The layers this configuration was composed from, for seeding.
    pub fn composed_layers(&self) -> &[(PathBuf, toml::Value)] {
        &self.layers
    }

    /// The layers deep-merged in order: a table merges key by key, anything
    /// else is the last file's. What the settings were read from.
    pub fn composed(&self) -> &toml::Value {
        &self.composed
    }

    /// `[daemon]`'s bare settings as comb applies them, each read through the
    /// accessor the code that applies it reads: a file's value where one is
    /// set, comb's own where none is. A setting comb gives no value of its own
    /// is absent where no file sets it: `socket_path` (`$BEACHCOMBER_SOCKET`
    /// or the per-user default decide), the watchdog, `idle_shutdown`, and, for
    /// a configuration with no file behind it, the env file and plugin path.
    pub fn applied(&self) -> toml::Value {
        let text = |s: String| toml::Value::String(s);
        let duration = |d: Duration| text(libbeachcomber::render::duration(d));
        let d = &self.daemon;
        let mut daemon = toml::Table::new();
        let mut set = |key: &str, value: Option<toml::Value>| {
            if let Some(value) = value {
                daemon.insert(key.to_string(), value);
            }
        };
        set("socket_path", d.socket_path.clone().map(text));
        set(
            "log_level",
            Some(text(d.log_level.to_string().to_lowercase())),
        );
        set("timeout", Some(duration(d.timeout())));
        set("budget", Some(duration(d.budget())));
        set(
            "env_file",
            self.env_file_path().map(|p| text(p.display().to_string())),
        );
        set(
            "watchdog_interval",
            d.watchdog_interval_duration().map(duration),
        );
        set(
            "watchdog_threshold",
            d.watchdog_threshold_duration().map(duration),
        );
        set("idle_shutdown", d.idle_shutdown().map(duration));
        if let Ok(dirs) = self.plugin_path(None)
            && !dirs.is_empty()
        {
            let dirs = dirs.into_iter().map(|p| text(p.display().to_string()));
            let mut plugin = toml::Table::new();
            plugin.insert("path".into(), toml::Value::Array(dirs.collect()));
            daemon.insert("plugin".into(), toml::Value::Table(plugin));
        }
        let mut limits = toml::Table::new();
        limits.insert(
            "max_read_bytes".into(),
            toml::Value::Integer(d.max_read_bytes() as i64),
        );
        limits.insert(
            "max_request_bytes".into(),
            toml::Value::Integer(d.max_request_bytes() as i64),
        );
        limits.insert(
            "max_connections".into(),
            toml::Value::Integer(d.max_connections() as i64),
        );
        limits.insert(
            "max_glob_entries".into(),
            toml::Value::Integer(d.max_glob_entries() as i64),
        );
        limits.insert(
            "template_fuel".into(),
            toml::Value::Integer(d.template_fuel() as i64),
        );
        limits.insert(
            "max_http_bytes".into(),
            toml::Value::Integer(d.max_http_bytes() as i64),
        );
        limits.insert(
            "max_history_rows".into(),
            toml::Value::Integer(d.max_history_rows() as i64),
        );
        daemon.insert("limits".into(), toml::Value::Table(limits));
        if d.http.rate.is_some() || d.http.jitter.is_some() {
            let pacing = d.http_pacing();
            let mut http = toml::Table::new();
            if let Some(ref rate) = d.http.rate {
                http.insert("rate".into(), text(rate.clone()));
            }
            if d.http.jitter.is_some() {
                http.insert("jitter".into(), duration(pacing.max_jitter));
            }
            daemon.insert("http".into(), toml::Value::Table(http));
        }
        let mut out = toml::Table::new();
        out.insert("daemon".into(), toml::Value::Table(daemon));
        toml::Value::Table(out)
    }

    /// The configuration files that compose, in composition order — every
    /// `defaults/*.toml` (when `defaults` is given), then the main config file
    /// (when `config_path` is given), then every `conf.d/*.toml`, each
    /// directory in lexical filename order — each parsed on its own. A file
    /// that does not exist is nothing (a conf.d-only installation is
    /// legitimate); one that cannot be read or does not parse is an error
    /// beside the layers that did.
    ///
    /// Settings compose by deep merge, but facet tables are seeded per layer so
    /// each record keeps the label of the file that set it — which is only
    /// possible while the layers are still separable.
    ///
    /// The main file and each `conf.d/` file is brought to the current schema
    /// as it is read ([`migrate::Migrator::load`]); `config.toml`'s
    /// `schema.migrate` is the default for `conf.d/`. The managed `defaults/`
    /// are this binary's and are not migrated.
    pub fn read_layers(
        defaults: Option<&Path>,
        config_path: Option<&Path>,
        conf_d: &Path,
    ) -> ReadLayers {
        Self::read_layers_with(
            defaults,
            config_path,
            conf_d,
            &migrate::Migrator::default(),
            None,
            None,
            None,
        )
    }

    /// A file that cannot be read, parsed or migrated is one error and is
    /// excised whole, or, given `last` (a reload's configuration in force),
    /// keeps the layer it had there.
    fn read_layers_with(
        defaults: Option<&Path>,
        config_path: Option<&Path>,
        conf_d: &Path,
        migrator: &migrate::Migrator,
        only: Option<&str>,
        last: Option<&excise::Layers>,
        last_ditties: Option<&crate::ditties::DittiesConfig>,
    ) -> ReadLayers {
        enum EntryKind {
            Default,
            Ditty(usize),
            User,
        }
        let mut files: Vec<(PathBuf, Option<&str>, EntryKind)> = Vec::new();
        let plan =
            defaults.map(|d| crate::daemon::defaults::plan(d, crate::daemon::defaults::VERSION));
        if let Some(plan) = &plan {
            files.extend(
                plan.loaded()
                    .into_iter()
                    .map(|(p, text)| (p, text, EntryKind::Default)),
            );
        }
        let mut out = ReadLayers::default();
        if let Some(p) = config_path {
            let ditties_path = crate::ditties::ditties_config_path_for(p);
            match crate::ditties::load(&ditties_path) {
                Ok(cfg) => out.ditties = cfg,
                Err(e) => {
                    let label = Self::error_label(&ditties_path);
                    let error = format!("{label}: {e}");
                    let kept = last_ditties.is_some();
                    if let Some(prev) = last_ditties {
                        out.ditties = prev.clone();
                    }
                    out.excised.push(excise::Excision {
                        error: error.clone(),
                        unit: excise::Unit::File(label),
                        kept,
                    });
                    out.errors.push(error);
                }
            }
            for (idx, entry) in out.ditties.ditties.iter().enumerate() {
                if !entry.enabled {
                    continue;
                }
                files.extend(
                    crate::ditties::ditty_files_for(p, entry)
                        .into_iter()
                        .map(|file| (file, None, EntryKind::Ditty(idx))),
                );
            }
            files.push((p.to_path_buf(), None, EntryKind::User));
        }
        files.extend(
            Self::conf_d_files(conf_d)
                .into_iter()
                .map(|file| (file, None, EntryKind::User)),
        );
        let excise_file = |out: &mut ReadLayers, file: PathBuf, error: String| {
            let kept = last
                .and_then(|last| last.iter().find(|(f, _)| *f == file))
                .map(|(_, layer)| layer.clone());
            out.excised.push(excise::Excision {
                error: error.clone(),
                unit: excise::Unit::File(Self::error_label(&file)),
                kept: kept.is_some(),
            });
            out.errors.push(error);
            if let Some(layer) = kept {
                out.layers.push((file, layer));
            }
        };
        let mut inherited = true;
        for (file, text, kind) in files {
            let content = match text {
                Some(text) => text.to_string(),
                None => match std::fs::read_to_string(&file) {
                    Ok(c) => c,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e) => {
                        let error = format!("{}: could not read: {e}", Self::error_label(&file));
                        excise_file(&mut out, file, error);
                        continue;
                    }
                },
            };
            // Only the files that could hold `only` are parsed: `config.toml`
            // always is, for the `schema.migrate` it sets for `conf.d/`.
            if only.is_some_and(|word| !content.contains(word))
                && config_path != Some(file.as_path())
            {
                continue;
            }
            let shipped = matches!(kind, EntryKind::Default)
                .then(|| file.file_name().and_then(|n| n.to_str()))
                .flatten()
                .and_then(|name| crate::daemon::defaults::parsed_as_written(name, &content));
            let parsed = match shipped {
                Some(layer) => Ok(layer),
                None => toml::from_str::<toml::Value>(&content),
            };
            let mut layer = match parsed {
                Ok(layer) => layer,
                Err(e) => {
                    let error = Self::parse_error(&file, &e, &content);
                    excise_file(&mut out, file, error);
                    continue;
                }
            };
            match kind {
                EntryKind::Default => {
                    out.layers.push((file, layer));
                    continue;
                }
                EntryKind::Ditty(idx) => {
                    // Ditty files are immutable installed artifacts; never migrate on disk.
                    out.ditties.ditties[idx].apply_toggles(&mut layer);
                    out.layers.push((file, layer));
                    continue;
                }
                EntryKind::User => {}
            }
            let main = config_path == Some(file.as_path());
            if main {
                inherited = migrate::schema(&layer)
                    .ok()
                    .and_then(|s| s.migrate)
                    .unwrap_or(true);
            }
            match migrator.load(&file, layer, main || inherited) {
                Ok((layer, change)) => {
                    out.layers.push((file, layer));
                    out.migrated.extend(change);
                }
                Err(e) => excise_file(&mut out, file, e),
            }
        }
        out
    }

    /// Everything wrong with the layers this configuration was composed from:
    /// a file that could not be read or parsed, then, in the two roots the
    /// daemon seeds from and the bare `[daemon]` keys
    /// (`crate::shape::seeded::read`), the rules each file breaks — checked
    /// per file because seeding is per file, so a rule broken in one file is
    /// not hidden by another file's value winning the merge — then what only
    /// the composition shows (the watchdog's two values against each other).
    pub fn errors(&self) -> Vec<String> {
        self.errors.clone()
    }

    /// The per-file rules over `layers`.
    pub fn validate_layers(layers: &[(PathBuf, toml::Value)]) -> Vec<String> {
        layers
            .iter()
            .flat_map(|(file, layer)| crate::shape::seeded::read(file, layer).errors)
            .collect()
    }

    /// Each `store` of `[daemon.stats]` and of a Source's `stats` table that
    /// names no configured store: its samples would be dropped at every drain.
    fn stats_store_errors(&self) -> Vec<String> {
        let known = |name: &str| {
            ["default", "history", "stats"].contains(&name)
                || self.daemon.persist.stores.contains_key(name)
        };
        let mut tables = vec![(
            "[daemon.stats]".to_string(),
            self.daemon.stats.store.clone(),
        )];
        if let Some(providers) = self.daemon.providers.as_table() {
            for (p, provider) in providers {
                let Some(sources) = provider.get("sources").and_then(|s| s.as_table()) else {
                    continue;
                };
                for (s, source) in sources {
                    let store = source
                        .get("stats")
                        .and_then(|t| t.get("store"))
                        .and_then(|v| v.as_str());
                    tables.push((
                        format!("[daemon.providers.{p}.sources.{s}.stats]"),
                        store.map(String::from),
                    ));
                }
            }
        }
        tables
            .into_iter()
            .filter_map(|(table, store)| {
                let name = store?.trim().to_string();
                (!name.is_empty() && !known(&name))
                    .then(|| format!("{table} store: unknown store `{name}`"))
            })
            .collect()
    }

    /// What the composed watchdog values say together, naming the file that
    /// set each: a threshold without an interval has nothing to check against,
    /// and one below the interval would restart a healthy scheduler.
    fn watchdog_errors(&self) -> Vec<String> {
        let set_by = |key: &str| {
            self.layers
                .iter()
                .rev()
                .find(|(_, layer)| layer.get("daemon").and_then(|d| d.get(key)).is_some())
                .map(|(file, _)| Self::error_label(file))
                .unwrap_or_default()
        };
        let (interval, threshold) = (
            self.daemon.watchdog_interval_duration(),
            self.daemon.watchdog_threshold.as_deref(),
        );
        // A value that does not parse is its file's error; the two are judged
        // together only when each says something.
        let unread = |text: Option<&str>| {
            text.is_some_and(|t| parse_whole_seconds(t).is_none_or(|d| d.is_zero()))
        };
        if unread(self.daemon.watchdog_interval.as_deref()) || unread(threshold) {
            return Vec::new();
        }
        match (interval, threshold) {
            (None, Some(t)) => vec![format!(
                "{}: [daemon] watchdog_threshold ({t}) is set without watchdog_interval: the \
                 watchdog is off",
                set_by("watchdog_threshold")
            )],
            (Some(i), Some(_))
                if self
                    .daemon
                    .watchdog_threshold_duration()
                    .is_some_and(|t| t < i) =>
            {
                vec![format!(
                    "{}: [daemon] watchdog_threshold ({}) is below watchdog_interval ({}, set in \
                     {}): the watchdog would restart a healthy scheduler",
                    set_by("watchdog_threshold"),
                    threshold.unwrap_or_default(),
                    self.daemon.watchdog_interval.as_deref().unwrap_or_default(),
                    set_by("watchdog_interval"),
                )]
            }
            _ => Vec::new(),
        }
    }

    /// Whether `[client.providers]` names `provider`.
    pub fn client_names(&self, provider: &str) -> bool {
        self.client
            .get("providers")
            .and_then(|t| t.get(provider))
            .is_some()
    }

    /// The names the two roots give providers, `_` excluded: a provider exists
    /// if either root names it. The registry registers those no code or source
    /// block already stands behind, with zero Sources.
    pub fn named_providers(&self) -> Vec<String> {
        let mut names = Vec::new();
        for (root, client) in [(&*self.client, true), (&self.daemon.providers, false)] {
            // `[client]` nests the table under `providers`; `[daemon.providers]` is it.
            let table = if client {
                root.get("providers")
            } else {
                Some(root)
            };
            for name in table
                .and_then(|t| t.as_table())
                .into_iter()
                .flat_map(|t| t.keys())
            {
                if name != "_"
                    && crate::shape::seeded::provider_name_error("", name, client).is_none()
                {
                    names.push(name.clone());
                }
            }
        }
        names.sort();
        names.dedup();
        names
    }

    /// The composed value with both `providers` roots removed: the bare keys
    /// of `[daemon]` and `[client]`, which the process reads once at startup.
    /// The config self-watch compares this before and after
    /// (`crate::daemon::config_watch::ChangeKind`): a difference restarts the
    /// daemon, and a change to anything under `[daemon.providers]` or
    /// `[client.providers]` is applied in place. Only the two roots exist
    /// (`crate::shape::seeded::read` refuses any other), so nothing else is kept.
    pub fn settings(&self) -> toml::Value {
        let mut composed = (*self.composed).clone();
        if let Some(table) = composed.as_table_mut() {
            table.retain(|root, _| root == "client" || root == "daemon");
            for root in ["client", "daemon"] {
                let Some(bare) = table.get_mut(root).and_then(|v| v.as_table_mut()) else {
                    continue;
                };
                bare.remove("providers");
                if bare.is_empty() {
                    table.remove(root);
                }
            }
        }
        composed
    }

    /// How an error names the file `path`: its label as every surface shows
    /// it, `config(~/.config/beachcomber/conf.d/10-mine.toml)`.
    pub fn error_label(path: &Path) -> String {
        Self::config_label(path).presented_label()
    }

    /// `message`, an error about a table of this configuration
    /// (`[daemon.providers.p.sources.s] data: …`), named by the file that set
    /// that table last: `config(<file>): [daemon.providers.p.sources.s] data:
    /// …`, the form every configuration error takes. A message that already
    /// names its file, or that names no table, is returned as it is.
    pub fn locate(&self, message: String) -> String {
        if message.starts_with("config(") {
            return message;
        }
        let Some(table) = message
            .strip_prefix('[')
            .and_then(|rest| rest.split_once(']'))
            .map(|(table, _)| table)
        else {
            return message;
        };
        let path: Vec<&str> = table.split('.').collect();
        let file = self.layers.iter().rev().find_map(|(file, layer)| {
            let mut node = Some(layer);
            for segment in &path {
                node = node.and_then(|n| n.get(*segment));
            }
            node.map(|_| file)
        });
        match file {
            Some(file) => format!("{}: {message}", Self::error_label(file)),
            None => message,
        }
    }

    /// The writer of a record seeded from `path`: the file, its path with
    /// `$HOME` written as `~` (`~/.config/beachcomber/conf.d/10-mine.toml`).
    pub fn config_label(path: &Path) -> crate::cache::Origin {
        let shown = labelling_home().compact_path(path);
        crate::cache::Origin::Config(std::sync::Arc::from(&*shown))
    }

    /// The conf.d directory for a given main config file path:
    /// `<config-file-parent>/conf.d`. Derived from the path itself, not from
    /// whether the config file (or the conf.d directory) actually exists.
    pub fn conf_d_dir_for(config_path: &Path) -> PathBuf {
        config_path
            .parent()
            .map(|p| p.join("conf.d"))
            .unwrap_or_else(|| PathBuf::from("conf.d"))
    }

    /// The managed-defaults directory for a given main config file path:
    /// `<config-file-parent>/defaults`, the lowest layer of composition and the
    /// directory the daemon writes the shipped templates into
    /// (`crate::daemon::defaults`). Derived like `conf_d_dir_for`.
    pub fn defaults_dir_for(config_path: &Path) -> PathBuf {
        config_path
            .parent()
            .map(|p| p.join("defaults"))
            .unwrap_or_else(|| PathBuf::from("defaults"))
    }

    /// List `*.toml` files directly inside `dir`, sorted in lexical filename
    /// order (spec: drop-ins compose "in lexical filename order"). Returns an
    /// empty list if `dir` doesn't exist or can't be read — a conf.d
    /// directory is optional. The same listing serves the `defaults/`
    /// directory, which composes by the same rule.
    pub fn conf_d_files(dir: &Path) -> Vec<PathBuf> {
        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(_) => return Vec::new(),
        };
        let mut files: Vec<PathBuf> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("toml"))
            .collect();
        files.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
        files
    }

    /// Return the default config file path (may not exist).
    pub fn config_path() -> std::path::PathBuf {
        let xdg = xdg::BaseDirectories::with_prefix("beachcomber");
        xdg.get_config_home()
            .unwrap_or_else(|| {
                let home = std::env::var("HOME").unwrap_or_default();
                std::path::PathBuf::from(format!("{home}/.config/beachcomber"))
            })
            .join("config.toml")
    }

    /// The `config.toml` this configuration was loaded from, if the file
    /// exists: the path status and `introspect` report. Never a file elsewhere.
    pub fn loaded_path(&self) -> Option<&Path> {
        self.config_path.as_deref().filter(|p| p.is_file())
    }

    /// The env file: `[daemon] env_file`, or the `env` beside the config file.
    /// A `Config` with no file behind it reads nothing ambient.
    pub fn env_file_path(&self) -> Option<PathBuf> {
        match &self.daemon.env_file {
            Some(p) => match home_relative(p) {
                Ok(path) => Some(path),
                Err(e) => {
                    tracing::warn!("[daemon] env_file {e}");
                    None
                }
            },
            None => self.config_path.as_deref().map(|p| p.with_file_name("env")),
        }
    }

    /// Load environment variables from the env file ([`Self::env_file_path`]).
    /// Sets them in the process environment, so they reach a Source's lines as
    /// `env.VAR` (an unset one renders empty) and the commands its `_.exec()` runs.
    /// Returns the number of variables loaded. `comb daemon` calls it once,
    /// before its runtime starts.
    ///
    /// # Safety
    ///
    /// As for [`std::env::set_var`]: no other thread may read or write the
    /// environment while it runs. Call it while the process has one thread,
    /// before any runtime or thread is started.
    pub unsafe fn load_env_file(&self) -> usize {
        let vars = self.env_file_vars();
        for (key, value) in &vars {
            // SAFETY: the caller guarantees no other thread touches the
            // environment while this runs.
            unsafe {
                std::env::set_var(key, value);
            }
        }
        vars.len()
    }

    /// The variables a daemon started on this configuration has: this
    /// process's, with the env file's over them. Nothing is set: what the
    /// daemon's Sources would see, for the checks it would run.
    pub fn vars(&self) -> HashMap<String, String> {
        let mut vars: HashMap<String, String> = std::env::vars().collect();
        vars.extend(self.env_file_vars());
        vars
    }

    /// The env file's `KEY=VALUE` lines, in order: blanks and `#` comments
    /// skipped, one pair of surrounding quotes stripped. No file is none. A
    /// line it cannot use is logged and left out ([`Self::env_file_problems`]).
    fn env_file_vars(&self) -> Vec<(String, String)> {
        let (vars, problems) = self.read_env_file();
        for problem in problems {
            tracing::warn!("[daemon] {problem}");
        }
        vars
    }

    /// What is wrong with the env file, one message per problem: a configured
    /// file that cannot be read, and each line left out (with its number and
    /// why). `comb check config` shows them as warnings.
    pub fn env_file_problems(&self) -> Vec<String> {
        self.read_env_file().1
    }

    fn read_env_file(&self) -> (Vec<(String, String)>, Vec<String>) {
        let Some(path) = self.env_file_path() else {
            return (Vec::new(), Vec::new());
        };
        let shown = libbeachcomber::path::Home::from_env().compact_path(&path);
        let content = match std::fs::read_to_string(&path) {
            Ok(content) => content,
            // The `env` beside the config file is optional; a file named in
            // `[daemon] env_file` is meant to be there.
            Err(e) if self.daemon.env_file.is_some() => {
                return (Vec::new(), vec![format!("env_file {shown}: {e}")]);
            }
            Err(_) => return (Vec::new(), Vec::new()),
        };
        let (mut vars, mut problems) = (Vec::new(), Vec::new());
        for (n, line) in content.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let skipped = |why: &str| format!("env_file {shown}:{}: {why}: skipped", n + 1);
            let Some((key, value)) = line.split_once('=') else {
                problems.push(skipped("no '='"));
                continue;
            };
            let key = key.trim();
            let value = value.trim();
            // Strip one pair of surrounding quotes (both ends, so a lone `"` stays)
            let value = if value.len() >= 2
                && ((value.starts_with('"') && value.ends_with('"'))
                    || (value.starts_with('\'') && value.ends_with('\'')))
            {
                &value[1..value.len() - 1]
            } else {
                value
            };
            // set_var panics on an empty key or a NUL byte.
            if key.is_empty() {
                problems.push(skipped("empty key"));
            } else if key.contains('\0') || value.contains('\0') {
                problems.push(skipped("NUL byte"));
            } else {
                vars.push((key.to_string(), value.to_string()));
            }
        }
        (vars, problems)
    }

    pub fn resolve_socket_path(&self) -> PathBuf {
        self.resolve_socket_path_with_source().0
    }

    /// The socket, and which step chose it ([`libbeachcomber::socket::resolve`]):
    /// `--socket`, then `[daemon] socket_path`, then `$BEACHCOMBER_SOCKET`,
    /// then the per-user default. Auto-spawn flags a daemon on a socket this
    /// process chose (`--socket`, `$BEACHCOMBER_SOCKET`) `--no-reap`.
    pub fn resolve_socket_path_with_source(
        &self,
    ) -> (PathBuf, libbeachcomber::socket::SocketSource) {
        libbeachcomber::socket::resolve(
            self.socket_flag.as_deref(),
            socket_in(&self.layers).as_deref(),
        )
    }

    /// [`Self::resolve_socket_path_with_source`] without composing the
    /// configuration: the one setting a client that finds a daemon serving
    /// needs from it. The same files in the same order (`defaults/`,
    /// `config.toml`, `conf.d/*.toml`), read by the same code as a full load
    /// ([`Self::read_layers_with`]) and the setting taken from the layers by
    /// the same function ([`socket_in`]), so the two cannot disagree; it only
    /// skips parsing the files that do not mention `socket_path`. A file that
    /// does not load (it does not parse, it is behind with migration off, it
    /// is for a newer comb) is no layer, here and in a full load; loading
    /// reports it when a daemon has to be started.
    pub fn socket_only(flag: Option<&Path>) -> (PathBuf, libbeachcomber::socket::SocketSource) {
        Self::socket_only_from(&Self::config_path(), flag)
    }

    fn socket_only_from(
        config_path: &Path,
        flag: Option<&Path>,
    ) -> (PathBuf, libbeachcomber::socket::SocketSource) {
        let read = Self::read_layers_with(
            Some(&Self::defaults_dir_for(config_path)),
            Some(config_path),
            &Self::conf_d_dir_for(config_path),
            &migrate::Migrator::in_memory(),
            Some("socket_path"),
            None,
            None,
        );
        libbeachcomber::socket::resolve(flag, socket_in(&read.layers).as_deref())
    }

    /// The CLI's `--socket`, which beats every other way of naming the socket.
    pub fn set_socket_flag(&mut self, socket: Option<PathBuf>) {
        self.socket_flag = socket;
    }

    /// Env-free resolution backing the reaper role (canon singleton.md §"Who
    /// reaps"): config override → per-user default. `$BEACHCOMBER_SOCKET` is
    /// deliberately excluded — it is per-process, and honoring it here would
    /// let two daemons of one uid each self-assess "canonical" and reap each
    /// other (fratricide).
    pub fn resolve_reaper_socket_path(&self) -> PathBuf {
        if let Some(ref path) = self.daemon.socket_path {
            return configured_socket(path);
        }
        libbeachcomber::socket::default_path()
    }

    /// The daemon's log ([`libbeachcomber::spawn::log_path`]): where the daemon
    /// writes, and where a spawn sends its stderr. No setting moves it, so
    /// finding it loads nothing.
    pub fn log_path() -> PathBuf {
        libbeachcomber::spawn::log_path()
    }

    /// Cache directory for beachcomber runtime artifacts (`$XDG_CACHE_HOME/beachcomber`,
    /// else `~/.cache/beachcomber`).
    pub fn cache_dir() -> PathBuf {
        let xdg = xdg::BaseDirectories::with_prefix("beachcomber");
        xdg.get_cache_home().unwrap_or_else(|| {
            let home = std::env::var("HOME").unwrap_or_default();
            PathBuf::from(format!("{home}/.cache/beachcomber"))
        })
    }

    /// Cache directory for persistence stores (`$XDG_CACHE_HOME/beachcomber`,
    /// else `~/.cache/beachcomber`).
    fn persist_cache_dir() -> PathBuf {
        Self::cache_dir()
    }

    /// The legacy persisted puts path: `$XDG_CACHE_HOME/beachcomber/puts.json`.
    pub fn puts_path() -> PathBuf {
        Self::persist_cache_dir().join("puts.json")
    }

    /// Name of the default persistence store (default: `"default"`).
    pub fn default_persist_store_name(&self) -> &str {
        self.daemon
            .persist
            .default_store
            .as_deref()
            .unwrap_or("default")
    }

    /// Resolve all configured persistence stores, merging built-in `"default"`,
    /// `"history"` and `"stats"` stores with user-defined `[daemon.persist.stores.<name>]`
    /// tables and top-level `[daemon.persist]` defaults.
    pub fn resolved_persist_stores(
        &self,
    ) -> Result<BTreeMap<String, ResolvedStoreConfig>, Vec<String>> {
        let persist = &self.daemon.persist;
        let cache_dir = Self::persist_cache_dir();
        let mut errors = Vec::new();

        let top_max_age = match persist.max_age.as_deref() {
            Some(s) => match parse_max_age(s) {
                Ok(v) => Some(v),
                Err(e) => {
                    errors.push(format!("[daemon.persist] max_age: {e}"));
                    None
                }
            },
            None => None,
        };
        let top_path = match persist.path.as_deref() {
            Some(p) => match home_relative(p) {
                Ok(expanded) => Some(expanded),
                Err(e) => {
                    errors.push(format!("[daemon.persist] path: {e}"));
                    None
                }
            },
            None => None,
        };

        let mut stores = BTreeMap::new();

        // Built-in "default" store: max_rows = 1, max_age = unlimited, dedupe = false, persist.db
        {
            let override_cfg = persist.stores.get("default");
            let path = match override_cfg.and_then(|s| s.path.as_deref()) {
                Some(p) => match home_relative(p) {
                    Ok(expanded) => expanded,
                    Err(e) => {
                        errors.push(format!("[daemon.persist.stores.default] path: {e}"));
                        cache_dir.join("persist.db")
                    }
                },
                None => top_path
                    .clone()
                    .unwrap_or_else(|| cache_dir.join("persist.db")),
            };
            let max_rows = override_cfg
                .and_then(|s| s.max_rows)
                .or(persist.max_rows)
                .unwrap_or(1);
            let max_age = match override_cfg.and_then(|s| s.max_age.as_deref()) {
                Some(s) => match parse_max_age(s) {
                    Ok(v) => v,
                    Err(e) => {
                        errors.push(format!("[daemon.persist.stores.default] max_age: {e}"));
                        MaxAge::Unlimited
                    }
                },
                None => top_max_age.unwrap_or(MaxAge::Unlimited),
            };
            let dedupe = override_cfg
                .and_then(|s| s.dedupe)
                .or(persist.dedupe)
                .unwrap_or(false);
            stores.insert(
                "default".to_string(),
                ResolvedStoreConfig {
                    name: "default".to_string(),
                    path,
                    max_rows,
                    max_age,
                    dedupe,
                },
            );
        }

        // Built-in "history" (history.db: 1000 rows, 7d, dedupe) and "stats"
        // (stats.db: 2000 rows, 7d, no dedupe) stores.
        for (name, max_rows, dedupe) in [("history", 1000, true), ("stats", 2000, false)] {
            let override_cfg = persist.stores.get(name);
            let default_age = MaxAge::Duration(Duration::from_secs(7 * 86_400));
            let file = cache_dir.join(format!("{name}.db"));
            let path = match override_cfg.and_then(|s| s.path.as_deref()) {
                Some(p) => match home_relative(p) {
                    Ok(expanded) => expanded,
                    Err(e) => {
                        errors.push(format!("[daemon.persist.stores.{name}] path: {e}"));
                        file
                    }
                },
                None => file,
            };
            let max_rows = override_cfg.and_then(|s| s.max_rows).unwrap_or(max_rows);
            let max_age = match override_cfg.and_then(|s| s.max_age.as_deref()) {
                Some(s) => match parse_max_age(s) {
                    Ok(v) => v,
                    Err(e) => {
                        errors.push(format!("[daemon.persist.stores.{name}] max_age: {e}"));
                        default_age
                    }
                },
                None => default_age,
            };
            let dedupe = override_cfg.and_then(|s| s.dedupe).unwrap_or(dedupe);
            stores.insert(
                name.to_string(),
                ResolvedStoreConfig {
                    name: name.to_string(),
                    path,
                    max_rows,
                    max_age,
                    dedupe,
                },
            );
        }

        // User-defined named stores inherit top-level [daemon.persist] defaults.
        for (name, cfg) in &persist.stores {
            if matches!(name.as_str(), "default" | "history" | "stats") {
                continue;
            }
            let path = match cfg.path.as_deref() {
                Some(p) => match home_relative(p) {
                    Ok(expanded) => expanded,
                    Err(e) => {
                        errors.push(format!("[daemon.persist.stores.{name}] path: {e}"));
                        cache_dir.join(format!("{name}.db"))
                    }
                },
                None => cache_dir.join(format!("{name}.db")),
            };
            let max_rows = cfg.max_rows.or(persist.max_rows).unwrap_or(1);
            let max_age = match cfg.max_age.as_deref() {
                Some(s) => match parse_max_age(s) {
                    Ok(v) => v,
                    Err(e) => {
                        errors.push(format!("[daemon.persist.stores.{name}] max_age: {e}"));
                        MaxAge::Unlimited
                    }
                },
                None => top_max_age.unwrap_or(MaxAge::Unlimited),
            };
            let dedupe = cfg.dedupe.or(persist.dedupe).unwrap_or(false);
            stores.insert(
                name.clone(),
                ResolvedStoreConfig {
                    name: name.clone(),
                    path,
                    max_rows,
                    max_age,
                    dedupe,
                },
            );
        }

        if let Some(default_name) = persist.default_store.as_deref()
            && !stores.contains_key(default_name)
        {
            errors.push(format!(
                "[daemon.persist] default_store: unknown store `{default_name}`"
            ));
        }

        if errors.is_empty() {
            Ok(stores)
        } else {
            Err(errors)
        }
    }

    /// Keep persisted puts in [`Config::resolved_persist_path`], as `comb daemon` does.
    pub fn persist_puts(&mut self) {
        self.puts_file = Some(self.resolved_persist_path());
    }

    /// The resolved path for the default persistence store (`persist.db` by
    /// default, honouring `[daemon.persist]` and `[daemon.persist.stores.*]`).
    pub fn resolved_persist_path(&self) -> PathBuf {
        if let Ok(stores) = self.resolved_persist_stores()
            && let Some(store) = stores.get(self.default_persist_store_name())
        {
            return store.path.clone();
        }
        Self::persist_cache_dir().join("persist.db")
    }

    /// The file this daemon keeps persisted puts in, if any.
    pub fn puts_file(&self) -> Option<&Path> {
        self.puts_file.as_deref()
    }
}

/// A configured path with a leading `~` written as this process's `$HOME`.
/// `[daemon] socket_path` of the layers: the last layer to set it wins, as
/// composing has it. The one reading of it, for a loaded configuration and
/// for [`Config::socket_only`].
fn socket_in(layers: &[(PathBuf, toml::Value)]) -> Option<PathBuf> {
    layers
        .iter()
        .filter_map(|(_, layer)| layer.get("daemon")?.get("socket_path")?.as_str())
        .next_back()
        .map(configured_socket)
}

fn home_relative(path: &str) -> Result<PathBuf, libbeachcomber::path::PathError> {
    libbeachcomber::path::expand_tilde(path, std::env::var("HOME").ok().as_deref())
}

/// `[daemon] socket_path`, `~` expanded. Validation refuses a `~user` there,
/// so the only failure left is a `~` with no `$HOME`, which names no
/// directory: the text as written is all there is to try.
fn configured_socket(path: &str) -> PathBuf {
    home_relative(path).unwrap_or_else(|_| PathBuf::from(path))
}

/// This process's [`libbeachcomber::path::Home`], looked up once per `$HOME`
/// rather than once per label (a load labels every layer, twice). A `$HOME`
/// not there yet is looked up again next time, as it may be by then.
fn labelling_home() -> libbeachcomber::path::Home {
    use libbeachcomber::path::Home;
    static KEPT: std::sync::Mutex<Option<(String, Home)>> = std::sync::Mutex::new(None);
    let Ok(raw) = std::env::var("HOME") else {
        return Home::from_env();
    };
    let mut kept = KEPT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((at, home)) = kept.as_ref()
        && *at == raw
    {
        return home.clone();
    }
    let home = Home::of(Some(&raw));
    if std::path::Path::new(&raw).is_dir() {
        *kept = Some((raw, home.clone()));
    }
    home
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beachcomber_socket_env_var_takes_precedence_over_xdg() {
        temp_env::with_vars(
            [
                ("BEACHCOMBER_SOCKET", Some("/explicit/test/path.sock")),
                ("XDG_RUNTIME_DIR", Some("/should/be/ignored")),
            ],
            || {
                let cfg = Config::default();
                let path = cfg.resolve_socket_path();
                assert_eq!(path, std::path::PathBuf::from("/explicit/test/path.sock"));
            },
        );
    }

    #[test]
    fn a_config_socket_path_expands_a_leading_tilde() {
        let home = std::env::var("HOME").expect("HOME set");
        let cfg = Config::from_toml("[daemon]\nsocket_path = \"~/s.sock\"\n");
        assert_eq!(
            cfg.resolve_socket_path(),
            std::path::Path::new(&home).join("s.sock")
        );
    }

    #[test]
    fn config_file_socket_path_takes_precedence_over_env() {
        let cfg = Config::from_toml("[daemon]\nsocket_path = \"/from/config/file.sock\"\n");
        temp_env::with_var("BEACHCOMBER_SOCKET", Some("/from/env.sock"), || {
            let path = cfg.resolve_socket_path();
            assert_eq!(path, std::path::PathBuf::from("/from/config/file.sock"));
        });
    }

    // ── deep_merge_toml unit tests ────────────────────────────────────────

    fn toml_val(s: &str) -> toml::Value {
        toml::from_str(s).unwrap()
    }

    #[test]
    fn deep_merge_recurses_into_matching_tables() {
        let mut base = toml_val("[daemon]\nlog_level = \"info\"\nsocket_path = \"/a\"\n");
        let overlay = toml_val("[daemon]\nlog_level = \"debug\"\n");
        deep_merge_toml(&mut base, overlay);
        let daemon = base.get("daemon").unwrap();
        assert_eq!(daemon.get("socket_path").unwrap().as_str(), Some("/a"));
        assert_eq!(daemon.get("log_level").unwrap().as_str(), Some("debug"));
    }
    #[test]
    fn deep_merge_scalar_is_last_wins() {
        let mut base = toml_val("x = 1\n");
        let overlay = toml_val("x = 2\n");
        deep_merge_toml(&mut base, overlay);
        assert_eq!(base.get("x").unwrap().as_integer(), Some(2));
    }

    #[test]
    fn deep_merge_array_is_last_wins_not_appended() {
        let mut base = toml_val("arr = [1, 2, 3]\n");
        let overlay = toml_val("arr = [9]\n");
        deep_merge_toml(&mut base, overlay);
        let arr = base.get("arr").unwrap().as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0].as_integer(), Some(9));
    }

    #[test]
    fn deep_merge_adds_new_keys_without_touching_siblings() {
        let mut base = toml_val("[a]\nb = 1\n");
        let overlay = toml_val("[a]\nc = 2\n[d]\ne = 3\n");
        deep_merge_toml(&mut base, overlay);
        assert_eq!(
            base.get("a").unwrap().get("b").unwrap().as_integer(),
            Some(1)
        );
        assert_eq!(
            base.get("a").unwrap().get("c").unwrap().as_integer(),
            Some(2)
        );
        assert_eq!(
            base.get("d").unwrap().get("e").unwrap().as_integer(),
            Some(3)
        );
    }

    // ── conf_d_files ordering ─────────────────────────────────────────────

    #[test]
    fn conf_d_files_are_sorted_lexically_by_filename() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("10-a.toml"), "").unwrap();
        std::fs::write(tmp.path().join("2-b.toml"), "").unwrap();
        std::fs::write(tmp.path().join("z.toml"), "").unwrap();
        std::fs::write(tmp.path().join("not-toml.txt"), "").unwrap();
        let files = Config::conf_d_files(tmp.path());
        let names: Vec<_> = files
            .iter()
            .map(|p| p.file_name().unwrap().to_str().unwrap())
            .collect();
        // Lexical, not numeric: "10-a.toml" < "2-b.toml" because '1' < '2'.
        assert_eq!(names, vec!["10-a.toml", "2-b.toml", "z.toml"]);
    }

    #[test]
    fn socket_only_agrees_with_a_full_load() {
        let tmp = tempfile::tempdir().unwrap();
        let main = tmp.path().join("config.toml");
        let conf_d = tmp.path().join("conf.d");
        let defaults = Config::defaults_dir_for(&main);
        std::fs::create_dir(&conf_d).unwrap();
        std::fs::create_dir(&defaults).unwrap();
        let socket = |text: &str| format!("[daemon]\nsocket_path = \"{text}\"\n");
        // A full load and `socket_only` over the same files, with and
        // without the flag, resolve the same socket.
        let check = |flag: Option<&Path>| {
            let mut full = Config::load_from(&main);
            full.set_socket_flag(flag.map(Path::to_path_buf));
            let (full, only) = (
                full.resolve_socket_path_with_source(),
                Config::socket_only_from(&main, flag),
            );
            assert_eq!(full, only);
            full.0
        };
        // Nothing configured: the environment or the default.
        check(None);
        // `defaults/` is the first layer: an unmanaged file there names it.
        std::fs::write(defaults.join("mine.toml"), socket("/d.sock")).unwrap();
        assert_eq!(check(None), PathBuf::from("/d.sock"));
        // `config.toml` beats it, a later conf.d file beats that.
        std::fs::write(&main, socket("/a.sock")).unwrap();
        assert_eq!(check(None), PathBuf::from("/a.sock"));
        std::fs::write(conf_d.join("10.toml"), socket("/b.sock")).unwrap();
        assert_eq!(check(None), PathBuf::from("/b.sock"));
        // A file that does not parse is no layer in either: the rest decide.
        std::fs::write(conf_d.join("20.toml"), "[daemon]\nsocket_path = \n").unwrap();
        assert_eq!(check(None), PathBuf::from("/b.sock"));
        // ... and so is one for a newer comb.
        std::fs::write(
            conf_d.join("30.toml"),
            format!("schema.version = 99\n{}", socket("/c.sock")),
        )
        .unwrap();
        assert_eq!(check(None), PathBuf::from("/b.sock"));
        // The flag beats the files.
        assert_eq!(check(Some(Path::new("/f.sock"))), PathBuf::from("/f.sock"));
    }

    #[test]
    fn conf_d_files_missing_dir_is_empty() {
        let files = Config::conf_d_files(std::path::Path::new("/no/such/conf.d/dir"));
        assert!(files.is_empty());
    }

    // ── load_from / read_layers ─────────────────────────────────────────

    fn config_dir() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let conf_d = tmp.path().join("conf.d");
        std::fs::create_dir(&conf_d).unwrap();
        let main = tmp.path().join("config.toml");
        (tmp, main, conf_d)
    }

    #[test]
    fn load_from_drop_in_overrides_one_key_rest_of_block_preserved() {
        let (_tmp, main, conf_d) = config_dir();
        std::fs::write(
            conf_d.join("01-override.toml"),
            "[daemon]\nlog_level = \"debug\"\n",
        )
        .unwrap();
        std::fs::write(
            &main,
            "[daemon]\nlog_level = \"warn\"\nsocket_path = \"/s\"\n",
        )
        .unwrap();
        let cfg = Config::load_from(&main);
        assert_eq!(
            cfg.daemon().log_level,
            tracing_subscriber::filter::LevelFilter::from_level(tracing::Level::DEBUG)
        );
        assert_eq!(cfg.daemon().socket_path.as_deref(), Some("/s"));
        assert_eq!(cfg.config_file(), Some(main.as_path()));
    }

    #[test]
    fn load_from_conf_d_with_no_main_file() {
        let (_tmp, main, conf_d) = config_dir();
        std::fs::write(
            conf_d.join("01-daemon.toml"),
            "[daemon]\nlog_level = \"debug\"\n",
        )
        .unwrap();
        assert_eq!(
            Config::load_from(&main).daemon().log_level,
            tracing_subscriber::filter::LevelFilter::DEBUG
        );
    }

    #[test]
    fn load_from_skips_an_invalid_drop_in_and_composes_the_rest() {
        let (_tmp, main, conf_d) = config_dir();
        std::fs::write(conf_d.join("01-bad.toml"), "this is not [ valid toml").unwrap();
        std::fs::write(
            conf_d.join("02-good.toml"),
            "[daemon]\nlog_level = \"debug\"\n",
        )
        .unwrap();
        assert_eq!(
            Config::load_from(&main).daemon().log_level,
            tracing_subscriber::filter::LevelFilter::DEBUG
        );
    }

    #[test]
    fn a_toml_syntax_error_is_a_load_error_and_the_rest_still_composes() {
        let (_tmp, main, conf_d) = config_dir();
        std::fs::write(&main, "[daemon]\nlog_level = \"debug\"\n").unwrap();
        std::fs::write(conf_d.join("01-bad.toml"), "[daemon]\nsocket_path = \n").unwrap();
        let config = Config::load_from(&main);
        assert_eq!(
            config.daemon().log_level,
            tracing_subscriber::filter::LevelFilter::from_level(tracing::Level::DEBUG)
        );
        let errors = config.errors();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0].starts_with("config(") && errors[0].contains("01-bad.toml): "),
            "{errors:?}"
        );
        assert!(!errors[0].contains('\n'), "one line per error: {errors:?}");

        // The main file too: it is not skipped in silence.
        std::fs::write(&main, "[daemon]\nsocket_path = \n").unwrap();
        let errors = Config::load_from(&main).errors();
        assert!(
            errors.iter().any(|e| e.contains("config.toml): ")),
            "{errors:?}"
        );
    }

    #[test]
    fn a_missing_main_file_is_not_an_error() {
        let (_tmp, main, conf_d) = config_dir();
        std::fs::write(
            conf_d.join("01-daemon.toml"),
            "[daemon]\nlog_level = \"debug\"\n",
        )
        .unwrap();
        let config = Config::load_from(&main);
        assert_eq!(config.errors(), Vec::<String>::new());
        assert_eq!(
            config.daemon().log_level,
            tracing_subscriber::filter::LevelFilter::from_level(tracing::Level::DEBUG)
        );
    }

    #[test]
    fn a_composition_that_does_not_deserialize_is_an_error() {
        let (_tmp, main, _conf_d) = config_dir();
        std::fs::write(&main, "[daemon]\nsocket_path = 3\n").unwrap();
        assert_eq!(Config::load_from(&main).errors().len(), 1);
    }

    // ── persist stores, max_age, and max_history_rows ────────────────────

    #[test]
    fn parse_max_age_supports_units_and_unlimited() {
        assert_eq!(
            parse_max_age("500ms"),
            Ok(MaxAge::Duration(Duration::from_millis(500)))
        );
        assert_eq!(
            parse_max_age("30s"),
            Ok(MaxAge::Duration(Duration::from_secs(30)))
        );
        assert_eq!(
            parse_max_age("5m"),
            Ok(MaxAge::Duration(Duration::from_secs(300)))
        );
        assert_eq!(
            parse_max_age("2h"),
            Ok(MaxAge::Duration(Duration::from_secs(7200)))
        );
        assert_eq!(
            parse_max_age("7d"),
            Ok(MaxAge::Duration(Duration::from_secs(7 * 86_400)))
        );
        assert_eq!(
            parse_max_age("2w"),
            Ok(MaxAge::Duration(Duration::from_secs(14 * 86_400)))
        );
        assert_eq!(
            parse_max_age("10y"),
            Ok(MaxAge::Duration(Duration::from_secs(3650 * 86_400)))
        );
        assert_eq!(parse_max_age("unlimited"), Ok(MaxAge::Unlimited));
        assert_eq!(parse_max_age("UNLIMITED"), Ok(MaxAge::Unlimited));

        for bad in ["", "forever", "-1d", "5x", "1d2w", "1d1d", "abc"] {
            assert!(parse_max_age(bad).is_err(), "expected Err for `{bad}`");
        }
    }

    #[test]
    fn resolved_persist_stores_provides_builtin_default_and_history() {
        let cfg = Config::from_toml("[daemon.persist]\n");
        assert!(cfg.errors().is_empty(), "{:?}", cfg.errors());
        assert_eq!(cfg.default_persist_store_name(), "default");

        let stores = cfg.resolved_persist_stores().expect("valid stores");
        let default_store = stores.get("default").expect("builtin default store");
        assert_eq!(default_store.name, "default");
        assert_eq!(default_store.max_rows, 1);
        assert_eq!(default_store.max_age, MaxAge::Unlimited);
        assert!(!default_store.dedupe);
        assert_eq!(
            default_store.path.file_name().and_then(|n| n.to_str()),
            Some("persist.db")
        );

        let history_store = stores.get("history").expect("builtin history store");
        assert_eq!(history_store.name, "history");
        assert_eq!(history_store.max_rows, 1000);
        assert_eq!(
            history_store.max_age,
            MaxAge::Duration(Duration::from_secs(7 * 86_400))
        );
        assert!(history_store.dedupe);
        assert_eq!(
            history_store.path.file_name().and_then(|n| n.to_str()),
            Some("history.db")
        );
    }

    #[test]
    fn resolved_persist_stores_merges_user_named_stores_and_rejects_bad_max_age() {
        let cfg = Config::from_toml(
            r#"
[daemon.persist]
max_rows = 250
max_age = "2w"
dedupe = true

[daemon.persist.stores.metrics]
path = "/tmp/custom-metrics.db"

[daemon.persist.stores.audit]
max_rows = 5000
max_age = "unlimited"
dedupe = false
"#,
        );
        assert!(cfg.errors().is_empty(), "{:?}", cfg.errors());
        let stores = cfg.resolved_persist_stores().expect("valid stores");

        let metrics = stores.get("metrics").expect("metrics store");
        assert_eq!(metrics.path, PathBuf::from("/tmp/custom-metrics.db"));
        assert_eq!(metrics.max_rows, 250);
        assert_eq!(
            metrics.max_age,
            MaxAge::Duration(Duration::from_secs(14 * 86_400))
        );
        assert!(metrics.dedupe);

        let audit = stores.get("audit").expect("audit store");
        assert_eq!(
            audit.path.file_name().and_then(|n| n.to_str()),
            Some("audit.db")
        );
        assert_eq!(audit.max_rows, 5000);
        assert_eq!(audit.max_age, MaxAge::Unlimited);
        assert!(!audit.dedupe);

        let bad = Config::from_toml(
            r#"
[daemon.persist.stores.broken]
max_age = "not-a-duration"
"#,
        );
        assert!(
            !bad.errors().is_empty(),
            "expected config error for bad max_age"
        );
        assert!(
            bad.errors()
                .iter()
                .any(|e| e.contains("max_age") && e.contains("broken")),
            "unexpected errors: {:?}",
            bad.errors()
        );
    }

    #[test]
    fn max_history_rows_limit_defaults_and_overrides() {
        let default_cfg = Config::default();
        assert_eq!(default_cfg.daemon().max_history_rows(), 10_000);

        let custom_cfg = Config::from_toml("[daemon.limits]\nmax_history_rows = 2500\n");
        assert!(custom_cfg.errors().is_empty(), "{:?}", custom_cfg.errors());
        assert_eq!(custom_cfg.daemon().max_history_rows(), 2500);
    }
}

#[cfg(test)]
mod stats_tests {
    use super::*;

    #[test]
    fn the_stats_store_is_built_in() {
        let stores = Config::from_toml("").resolved_persist_stores().unwrap();
        let stats = &stores["stats"];
        assert_eq!(stats.path, Config::persist_cache_dir().join("stats.db"));
        assert_eq!(stats.max_rows, 2000);
        assert_eq!(
            stats.max_age,
            MaxAge::Duration(Duration::from_secs(7 * 86_400))
        );
        assert!(!stats.dedupe);

        let over = Config::from_toml(
            "[daemon.persist.stores.stats]\nmax_rows = 5\nmax_age = \"1d\"\ndedupe = true\n",
        );
        assert!(over.errors().is_empty(), "{:?}", over.errors());
        let stats = &over.resolved_persist_stores().unwrap()["stats"];
        assert_eq!(stats.max_rows, 5);
        assert_eq!(stats.max_age, MaxAge::Duration(Duration::from_secs(86_400)));
        assert!(stats.dedupe);
    }

    /// A stats `store` naming no configured store is an error at load, and
    /// only that key (or that Source) is taken out.
    #[test]
    fn an_unknown_stats_store_is_an_error() {
        let cfg = Config::from_toml(
            "[daemon.stats]
store = 'stast'
slow_ms = '2s'
[daemon.persist.stores.mine]
[daemon.providers.p.sources.s]
data = '1'
stats.store = 'nope'
[daemon.providers.p.sources.ok]
data = '1'
stats.store = 'mine'
",
        );
        let errors = cfg.errors();
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(
            errors
                .iter()
                .any(|e| e.ends_with("[daemon.stats] store: unknown store `stast`")),
            "{errors:?}"
        );
        assert!(
            errors
                .iter()
                .any(|e| e
                    .ends_with("[daemon.providers.p.sources.s.stats] store: unknown store `nope`")),
            "{errors:?}"
        );
        let stats = cfg.daemon().stats_settings();
        assert_eq!(stats.store.as_ref() as &str, "stats");
        assert_eq!(stats.slow_ms, Duration::from_secs(2));
    }

    /// A `[daemon.stats]` key the file check refuses is taken out alone: the
    /// rest of the table applies.
    #[test]
    fn a_bad_daemon_stats_key_is_excised() {
        let cfg = Config::from_toml(
            "[daemon.stats]
slow_ms = 'soon'
history = 'yes'
max_rows = 3
",
        );
        assert_eq!(cfg.errors().len(), 2, "{:?}", cfg.errors());
        let stats = cfg.daemon().stats_settings();
        assert_eq!(stats.slow_ms, Duration::from_secs(1));
        assert!(!stats.history, "history is off by default");
        assert_eq!(stats.max_rows, Some(3));
    }
}

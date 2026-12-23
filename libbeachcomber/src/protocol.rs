//! The wire: the requests the daemon takes, the response every op answers
//! with, and the payloads `status`, `introspect` and `hello` carry.
//!
//! One definition. The daemon deserialises requests and serialises responses
//! with these types (its `protocol` module re-exports them); this crate's
//! clients build the same requests and parse the same responses; the C ABI
//! hands the payloads to the SDKs as these types serialise. A request field
//! an op does not take is refused. A response field a client does not know
//! is ignored, so a newer daemon may add one.

use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Wire protocol version. Semver: minor = additive, major = breaking.
/// See `website/docs/reference/protocol-reference.md` for what counts as additive vs breaking.
pub const PROTOCOL_VERSION: &str = "2.4";

fn is_false(b: &bool) -> bool {
    !*b
}

/// How long a `get` waits for a run it needs, past which it answers what is
/// stored and the run goes on and records itself.
///
/// It is written the same on every surface: `comb get --wait <DURATION|forever>`,
/// the wire's `"wait"`, the C ABI's options JSON and every SDK's `wait`, each
/// a duration in the one grammar ([`crate::duration`]) or `forever`. Leaving
/// it out is [`Wait::Budget`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Wait {
    /// The read's default: a stored record's Source's `budget`; a cold read
    /// and a `--force` wait for their run's end, which its `timeout` bounds.
    #[default]
    Budget,
    /// At most this long, counted from when the read began, whatever it finds.
    For(Duration),
    /// To the run's end.
    Forever,
}

impl Wait {
    pub fn is_budget(&self) -> bool {
        *self == Wait::Budget
    }

    /// How much longer than a client's own timeout an answer to a read that
    /// waits so may take: `None` is no deadline at all.
    pub fn beyond_timeout(self) -> Option<Duration> {
        match self {
            Wait::Budget => Some(Duration::ZERO),
            Wait::For(d) => Some(d),
            Wait::Forever => None,
        }
    }
}

/// `forever`, or a duration in the one grammar. The budget has no spelling:
/// it is a wait left out.
impl std::str::FromStr for Wait {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        if s == "forever" {
            return Ok(Wait::Forever);
        }
        crate::duration::parse(s).map(Wait::For).ok_or_else(|| {
            format!(
                "invalid wait `{s}`: `forever`, or a duration: {}",
                crate::duration::GRAMMAR
            )
        })
    }
}

/// A wait as the wire carries it: `forever`, or the duration in every unit it
/// has, so it reads back exactly. The budget is never written: a request
/// leaves it out.
impl Serialize for Wait {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Wait::Budget => serializer.serialize_none(),
            Wait::For(d) => serializer.serialize_str(&crate::render::duration_with(
                *d,
                crate::duration::Unit::ALL.len(),
                crate::duration::Unit::Milli,
            )),
            Wait::Forever => serializer.serialize_str("forever"),
        }
    }
}

impl<'de> Deserialize<'de> for Wait {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// A request's `wait`: `null` is absent, as everywhere, so it is the budget.
fn wait_or_absent<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Wait, D::Error> {
    Option::<Wait>::deserialize(deserializer).map(Option::unwrap_or_default)
}

/// One request line. A field the op does not take is refused, never ignored:
/// a retired or misspelt field is an error the client hears.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
pub enum Request {
    Get {
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        #[serde(default, skip_serializing_if = "is_false")]
        force: bool,
        /// Absent (or `null`) is the budget.
        #[serde(
            default,
            deserialize_with = "wait_or_absent",
            skip_serializing_if = "Wait::is_budget"
        )]
        wait: Wait,
        /// The least level of log line the response carries, beside `data`
        /// ([`Response::log`]). Absent is none, and costs nothing.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        log: Option<Level>,
        /// True when `path` is already a physical canonical path (e.g. from
        /// `getcwd`), allowing the daemon to skip `realpath`.
        #[serde(default, skip_serializing_if = "is_false")]
        physical: bool,
        /// When true (`--fresh`), synchronously validate recorded input files,
        /// walked root directories, and tree-watch barriers before answering.
        /// Default (`false`) serves warm cache entries directly from memory and
        /// relies on background file watchers and poll timers for invalidation.
        #[serde(default, skip_serializing_if = "is_false")]
        fresh: bool,
        /// When true, read only what is already in the cache without executing
        /// cold Sources or signalling scheduler demand (`QueryActivity`).
        #[serde(default, skip_serializing_if = "is_false")]
        passive: bool,
    },
    Refresh {
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    /// An empty struct variant, not a unit one, so a field it does not take
    /// is refused like any other op's (`deny_unknown_fields` passes unit
    /// variants by).
    Status {},
    Put {
        key: String,
        data: serde_json::Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ttl: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        /// Keep the put across a daemon restart, best effort.
        #[serde(default, skip_serializing_if = "is_false")]
        persist: bool,
        /// Target named persist store (only valid when `persist` is true).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        store: Option<String>,
    },
    Watch {
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    /// Store what a template leaf's `| cache()` computed: the leaf's memo at
    /// `key` (a `provider.field`, never a facet) for the reader's `path`.
    /// `hash` is the sixteen lowercase hex digits the client computed over
    /// the leaf's inputs; `data` the leaf's final output, absent for a leaf
    /// that rendered nothing (a memo of absence); `watch` the absolute paths
    /// the leaf named; `ttl` its lifetime in whole seconds. The resolver
    /// writes it back after a render; no SDK binds it.
    Memo {
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        hash: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data: Option<serde_json::Value>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        watch: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ttl: Option<String>,
        /// The lines the leaf's render raised (`info` and above, `debug`
        /// too when its read asked for them), which a later `get` that asks
        /// for its log is sent in the memo half, for a hit to replay.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        log: Vec<LogLine>,
        /// Target named persist store when the template used `| persist(...)`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        persist_store: Option<String>,
        /// Optional retention override: max rows per (key, path, layer).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_rows: Option<u64>,
        /// Optional retention override: max age in milliseconds.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_age_ms: Option<u64>,
        /// True when retention explicitly disabled max-age pruning (`max_age='0'`).
        #[serde(default, skip_serializing_if = "is_false")]
        max_age_unlimited: bool,
        /// Optional deduplication override for consecutive identical values.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dedupe: Option<bool>,
        /// The leaf's render time in whole milliseconds, from after its
        /// dependencies were bound to its rendered value: what
        /// `<p>:eval:memo:stats` counts. Since 2.2; a client sends it only
        /// to a daemon whose `hello` reports 2.2 or later.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        render_ms: Option<u32>,
    },
    Introspect {
        subject: IntrospectSubject,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_secs: Option<u64>,
    },
    /// The daemon's protocol version and build version, so a client can
    /// verify compatibility.
    Hello {},
    /// The stack of layers a read of `key` from `path` consults, per leaf:
    /// a tree shaped like the value with an ordered array at each leaf.
    /// Warms nothing and signals no demand. A diagnostic for
    /// `comb status --tree`: no SDK binds it.
    Layers {
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    /// Subscribe to the daemon's passive event stream: emits [`DaemonEvent`]
    /// frames as cache writes, stats updates, lifecycle transitions, and
    /// config reloads occur, without signalling scheduler demand.
    Events {
        #[serde(default, skip_serializing_if = "is_false")]
        detail: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recent: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since_generation: Option<u64>,
    },
    /// Query persisted historical samples for `key` (newest-first).
    History {
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        layer: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        store: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until_ms: Option<u64>,
    },
}

impl Request {
    /// How much longer than a client's own timeout the daemon may take to
    /// answer: a `get`'s [`Wait`] ([`Wait::beyond_timeout`]), an `introspect`'s
    /// sample; every other op is answered within the timeout.
    pub fn beyond_timeout(&self) -> Option<Duration> {
        match self {
            Request::Get { wait, .. } => wait.beyond_timeout(),
            Request::Introspect {
                duration_secs: Some(secs),
                ..
            } => Some(Duration::from_secs(*secs)),
            _ => Some(Duration::ZERO),
        }
    }
}

/// What an `introspect` request asks about. See
/// `website/docs/reference/protocol-reference.md` for each subject's shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IntrospectSubject {
    Daemon,
    Providers,
    Config,
    Cache,
    Lifecycle,
    Watches,
    Timers,
    Demand,
    Procs,
    Trust,
}

impl IntrospectSubject {
    /// Every subject, in the order `comb check` reports them.
    pub const ALL: [IntrospectSubject; 9] = [
        IntrospectSubject::Daemon,
        IntrospectSubject::Providers,
        IntrospectSubject::Config,
        IntrospectSubject::Cache,
        IntrospectSubject::Lifecycle,
        IntrospectSubject::Watches,
        IntrospectSubject::Timers,
        IntrospectSubject::Demand,
        IntrospectSubject::Procs,
    ];

    /// The subject's wire name: `daemon`, `providers`, …
    pub fn name(self) -> &'static str {
        match self {
            IntrospectSubject::Daemon => "daemon",
            IntrospectSubject::Providers => "providers",
            IntrospectSubject::Config => "config",
            IntrospectSubject::Cache => "cache",
            IntrospectSubject::Lifecycle => "lifecycle",
            IntrospectSubject::Watches => "watches",
            IntrospectSubject::Timers => "timers",
            IntrospectSubject::Demand => "demand",
            IntrospectSubject::Procs => "procs",
            IntrospectSubject::Trust => "trust",
        }
    }
}

/// A subject by its wire name; anything else is `unknown introspect subject`.
impl std::str::FromStr for IntrospectSubject {
    type Err = String;

    fn from_str(name: &str) -> Result<Self, String> {
        if name == "trust" {
            return Ok(IntrospectSubject::Trust);
        }
        IntrospectSubject::ALL
            .into_iter()
            .find(|s| s.name() == name)
            .ok_or_else(|| format!("unknown introspect subject: {name}"))
    }
}

/// One pending untrusted item reported by `introspect trust`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingTrustItem {
    /// `"file" | "ditty" | "plugin" | "bin" | "put" | "persist"`
    pub kind: String,
    /// Canonical scope in `trust.json` (file/binary path, or `"put:<ns>@<path>"` / `"persist:<ns>@<path>"`).
    pub scope: String,
    /// Provider name (empty for plugin/bin).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider: String,
    /// Leaf key (e.g. `"prompt"`, `"sources.main.data"`, `"*"` for plugin/bin).
    pub leaf: String,
    /// Target directory or `"~"` for global.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Full current template/expression text (or binary summary).
    pub text: String,
    /// Prior approved text if changed since last approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub was: Option<String>,
    /// SHA-256 hex digest of `text` (or of the binary file for plugin/bin).
    pub sha256: String,
    /// Acting call labels (`["exec", "url", ...]` or `["plugin"]` / `["bin"]`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<String>,
    /// Optional origin detail (e.g. `"ditty cove/foo v0.1.0"`, `"ttl 5m"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// One response line, for every op and every watch frame. Fields with no
/// value are omitted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub age_ms: Option<u128>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The template half of a `get`: the node at the requested address in the
    /// `template` facet of the same namespace. A JSON tree whose string leaves
    /// are value expressions the *client* renders, and whose objects are
    /// groups. Absent when the namespace has no template at that address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<serde_json::Value>,
    /// The unused remainder of the key when the template walk stopped on a
    /// string with segments left over — the address to apply to whatever that
    /// expression renders.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rest: Option<String>,
    /// The memo half of a `get`, present only beside a template half: what
    /// `| cache()` stored for the template's leaves, read from the requested
    /// path up the chain, nearest first. For a string template one object,
    /// `{"hash", "stale", "age_ms", "data"}` (`hash` absent once an
    /// invalidation dropped it, `data` absent for a memo of absence); for a
    /// group a tree shaped like the template, that object at each leaf that
    /// has a memo. Absent when no leaf has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memo: Option<serde_json::Value>,
    /// The var half of a `get`, present only beside a template half and only
    /// when the provider has vars: its `var.<name>` bindings, each a value
    /// expression the client renders at most once per read, by name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub var: Option<serde_json::Value>,
    /// The memos `| cache()` stored for the vars, by name, each shaped as a
    /// leaf's memo half is. Absent when no var has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub var_memo: Option<serde_json::Value>,
    /// The log lines behind a `get`'s answer, at or above the level the
    /// request's `log` asked for. Absent when it asked for none, or there
    /// are none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub log: Vec<LogLine>,
}

/// A log line's level, least first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Debug,
    Info,
    Warn,
    Error,
    Fatal,
}

impl Level {
    pub fn name(self) -> &'static str {
        match self {
            Level::Debug => "debug",
            Level::Info => "info",
            Level::Warn => "warn",
            Level::Error => "error",
            Level::Fatal => "fatal",
        }
    }
}

/// One line of a log ([`Response::log`]): its level, its text, where it came
/// from (`source(<name>)`, `template`, `memo`, `client`), and how many times
/// it came, when more than once. `path` is the directory of the Source
/// instance that raised it (absent: the global entry, or no instance);
/// `key` the leaf a client's render raised it for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogLine {
    pub level: Level,
    pub msg: String,
    pub origin: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

impl LogLine {
    /// A line at `level` from `origin`, about nothing in particular.
    pub fn new(level: Level, origin: &str, msg: impl Into<String>) -> Self {
        LogLine {
            level,
            msg: msg.into(),
            origin: origin.to_string(),
            count: None,
            path: None,
            key: None,
        }
    }
}

/// A `get`'s memo half with each memo's `age_ms` taken out, walked beside the
/// `template` half it was built from: a string template's half is one memo, a
/// group's a tree of them, so a key of a group is never mistaken for one.
/// What a watch compares a frame's memo half by, on both sides of the socket:
/// a dropped hash is a change, a memo that only grew older is not.
pub fn memo_without_ages(
    template: Option<&serde_json::Value>,
    memo: &serde_json::Value,
) -> serde_json::Value {
    match (template, memo) {
        (Some(serde_json::Value::Object(group)), serde_json::Value::Object(tree)) => tree
            .iter()
            .map(|(k, v)| (k.clone(), memo_without_ages(group.get(k), v)))
            .collect::<serde_json::Map<_, _>>()
            .into(),
        (_, serde_json::Value::Object(leaf)) => {
            let mut leaf = leaf.clone();
            leaf.remove("age_ms");
            leaf.into()
        }
        (_, other) => other.clone(),
    }
}

impl Response {
    pub fn ok(data: serde_json::Value, age_ms: u128) -> Self {
        Self {
            data: Some(data),
            age_ms: Some(age_ms),
            ..Self::miss()
        }
    }

    pub fn miss() -> Self {
        Self {
            ok: true,
            data: None,
            age_ms: None,
            error: None,
            template: None,
            rest: None,
            memo: None,
            var: None,
            var_memo: None,
            log: Vec::new(),
        }
    }

    pub fn error(msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: Some(msg.into()),
            ..Self::miss()
        }
    }

    /// Attach the template half and the memo half beside it. All three are
    /// `None` on a node with no template; `rest` is set only when the walk
    /// stopped on a string with segments left over, and `memo` only when a
    /// leaf of the template has a memo.
    pub fn with_halves(
        mut self,
        template: Option<serde_json::Value>,
        rest: Option<String>,
        memo: Option<serde_json::Value>,
    ) -> Self {
        self.template = template;
        self.rest = rest;
        self.memo = memo;
        self
    }

    /// Attach the var half and its memos ([`Response::var`]).
    pub fn with_vars(
        mut self,
        var: Option<serde_json::Value>,
        var_memo: Option<serde_json::Value>,
    ) -> Self {
        self.var = var;
        self.var_memo = var_memo;
        self
    }
}

/// The `hello` payload: the daemon's protocol and build versions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloInfo {
    pub protocol_version: String,
    pub daemon_version: String,
}

/// What kind of daemon event an `events` stream frame represents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Connected,
    Write,
    Stats,
    Lifecycle,
    Reload,
    Resync,
    ReplayDone,
}

/// One field-level cache diff emitted on a detailed `events` stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldChange {
    pub field: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facet: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
}

/// One event emitted by the daemon on an `events` stream (`{"op":"events"}`),
/// carried in [`Response::data`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonEvent {
    pub generation: u64,
    pub kind: EventKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watermark: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oldest_retained_gen: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes: Option<Vec<FieldChange>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

/// One historical sample returned by the `history` op (newest-first):
/// its Unix timestamp in milliseconds (`at`) and JSON `value`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub at: u64,
    pub value: serde_json::Value,
}

/// One row of the `status` payload — one per (provider, path, source, field).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CacheRow {
    pub provider: String,
    /// The directory the row is stored at; `null` for the global entry.
    pub path: Option<String>,
    /// What produced this field. Inside the daemon it is the stored label
    /// (`head`, `put`, `config:<file>`), which keys the per-row lifecycle
    /// snapshot lookup so the renderer can format glyphs and TTL columns
    /// according to the owning Source's strategy, not the provider's. The
    /// `status` response presents it (`source(head)`, `put`,
    /// `config(<file>)`), and a row `comb status` renders itself says
    /// `rendered`.
    pub source: String,
    pub field: String,
    pub value: serde_json::Value,
    /// How old the value is. Every stored record has an age; a row
    /// `comb status` renders is as old as the oldest cached input behind it,
    /// and has none when it read no cached value at all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub age_ms: Option<u128>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<RowKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll_interval_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub polls_elapsed: Option<u32>,
    /// Seconds until this source's next scheduled poll. `None` for pure Watch
    /// sources (no poll path) or when the lifecycle registry has no entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_poll_in_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<FailureSnapshot>,
    /// A record the read from the caller's directory does not take: another
    /// layer of the same leaf answers, or the read answers nothing there.
    /// `comb status` works this out for itself (the daemon never sets it), and
    /// hides such rows unless asked (`--filter shadowed=true`, `-a`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shadowed: bool,
    /// The latest `warn` (or worse) line the Source's stored run raised
    /// (`_.log.warn`), while that run stands; `None` for any other row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warn: Option<String>,
    /// The owning Source instance's last run, in whole milliseconds; `None`
    /// for a row no Source run made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_ms: Option<u32>,
    /// The 95th percentile of that Source's recent runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p95_ms: Option<u32>,
    /// That Source's last run took longer than its `slow_ms`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub slow: bool,
}

/// How a row's entry lives: the status formatter's choice of rendering.
/// `Lifecycle` entries get TTL countdown rendering; others render `---`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RowKind {
    Lifecycle {
        /// 0 = Active, 1..=`depth` = Decay step.
        decay: u8,
        /// The entry's own decay depth: steps from Active to eviction.
        depth: u8,
        watches_files: bool,
    },
    Once,
    Static,
    Transient,
    /// A row the CLI rendered from a template leaf for the caller's own
    /// directory and environment. Produced by the CLI, never by the daemon:
    /// a template is data the daemon holds at `<p>:template` and never
    /// evaluates, so `list_rows` never emits this kind and nothing carrying
    /// it comes off the wire.
    Rendered,
}

impl RowKind {
    /// The kind as `status` shows it: its serialised name.
    pub fn name(&self) -> &'static str {
        match self {
            RowKind::Lifecycle { .. } => "lifecycle",
            RowKind::Once => "once",
            RowKind::Static => "static",
            RowKind::Transient => "transient",
            RowKind::Rendered => "rendered",
        }
    }
}

/// Failure state for a cache entry, embedded in status rows: how many
/// consecutive execution failures have occurred, whether the provider is
/// currently suppressed (back-off in effect), and what the latest one said.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailureSnapshot {
    pub consecutive_failures: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suppressed_until_unix_ms: Option<u64>,
    /// A `log.fatal` stopped the Source: it runs no more until an input it
    /// read changes, the configuration reloads, or it is refreshed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stopped: bool,
    /// The latest failure's message: its first line, cut short.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// The `introspect` `daemon` payload: the daemon's own health.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DaemonHealth {
    pub pid: i64,
    pub version: String,
    pub uptime_secs: u64,
    pub socket_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_path: Option<String>,
    pub requests_total: u64,
    pub in_flight: u64,
    pub active_watchers: u64,
    pub cache_entries: u64,
    /// `native`, `polling`, `disabled` or `unknown`.
    pub watch_backend: String,
    /// The reaper's capability; absent on an embedded or test server, which
    /// has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reaper: Option<ReaperStatus>,
    pub verdicts: Vec<Verdict>,
    /// Run-stat samples dropped before reaching their store: a full queue,
    /// or a batch write that failed.
    #[serde(default)]
    pub stats_dropped: u64,
}

/// The reaper's capability, in [`DaemonHealth`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReaperStatus {
    pub armed: bool,
    /// `system-wide` or `confined`.
    pub visibility: String,
    pub sweeps: u64,
    pub reaped: u64,
    pub kill_denied: u64,
}

/// One health verdict: `PASS`, `WARN` or `FAIL`, and what it found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verdict {
    pub level: String,
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A request serialises as the daemon reads it: absent options omitted,
    /// and every op round-trips.
    #[test]
    fn a_request_is_written_as_it_is_read() {
        let get = Request::Get {
            key: "git.branch".into(),
            path: None,
            force: false,
            wait: Wait::Budget,
            log: None,
            physical: false,
            fresh: false,
            passive: false,
        };
        assert_eq!(
            serde_json::to_value(&get).unwrap(),
            serde_json::json!({"op": "get", "key": "git.branch"})
        );
        assert_eq!(
            serde_json::to_value(Request::Status {}).unwrap(),
            serde_json::json!({"op": "status"})
        );
        // A memo of absence with no triggers is the key, the path and the
        // hash alone.
        assert_eq!(
            serde_json::to_value(Request::Memo {
                key: "p.f".into(),
                path: None,
                hash: "0000000000000000".into(),
                data: None,
                watch: Vec::new(),
                ttl: None,
                log: Vec::new(),
                persist_store: None,
                max_rows: None,
                max_age_ms: None,
                max_age_unlimited: false,
                dedupe: None,
                render_ms: None,
            })
            .unwrap(),
            serde_json::json!({"op": "memo", "key": "p.f", "hash": "0000000000000000"})
        );
        let waits = |wait| Request::Get {
            key: "git".into(),
            path: Some("/r".into()),
            force: true,
            wait,
            log: None,
            physical: false,
            fresh: false,
            passive: false,
        };
        for request in [
            get,
            waits(Wait::For(Duration::ZERO)),
            waits(Wait::For(Duration::from_millis(50))),
            waits(Wait::For(Duration::from_millis(90_061_001))),
            waits(Wait::Forever),
            Request::Get {
                key: "git.branch".into(),
                path: None,
                force: false,
                wait: Wait::Budget,
                log: Some(Level::Debug),
                physical: true,
                fresh: false,
                passive: true,
            },
            Request::Hello {},
            Request::Events {
                detail: false,
                recent: None,
                since_generation: None,
            },
            Request::Introspect {
                subject: IntrospectSubject::Procs,
                duration_secs: Some(1),
            },
            Request::Put {
                key: "p".into(),
                data: serde_json::json!({"x": 1}),
                ttl: Some("1m".into()),
                path: Some("/r".into()),
                persist: true,
                store: Some("history".into()),
            },
            Request::Memo {
                key: "kubecontext.context".into(),
                path: Some("/r".into()),
                hash: "9c6001d328a94690".into(),
                data: Some(serde_json::json!("prod")),
                watch: vec!["/h/.kube/config".into()],
                ttl: Some("10m".into()),
                log: vec![LogLine::new(Level::Warn, "template", "slow")],
                persist_store: Some("history".into()),
                max_rows: Some(100),
                max_age_ms: Some(3_600_000),
                max_age_unlimited: false,
                dedupe: Some(true),
                render_ms: Some(3),
            },
            Request::History {
                key: "battery.percent".into(),
                path: Some("/r".into()),
                layer: Some("comb:source".into()),
                store: Some("history".into()),
                limit: Some(50),
                since_ms: Some(1_700_000_000_000),
                until_ms: Some(1_700_003_600_000),
            },
        ] {
            let line = serde_json::to_string(&request).unwrap();
            assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        }
    }

    /// A `get`'s wait is a duration or `forever`, written so it reads back.
    /// The boolean it replaced, and anything else, is an invalid request.
    #[test]
    fn a_wait_is_a_duration_or_forever() {
        let wait = |line: &str| match serde_json::from_str::<Request>(line) {
            Ok(Request::Get { wait, .. }) => Ok(wait),
            Ok(other) => panic!("not a get: {other:?}"),
            Err(e) => Err(e.to_string()),
        };
        assert_eq!(wait(r#"{"op":"get","key":"k"}"#), Ok(Wait::Budget));
        assert_eq!(
            wait(r#"{"op":"get","key":"k","wait":"0"}"#),
            Ok(Wait::For(Duration::ZERO))
        );
        assert_eq!(
            wait(r#"{"op":"get","key":"k","wait":"1m30s"}"#),
            Ok(Wait::For(Duration::from_secs(90)))
        );
        assert_eq!(
            wait(r#"{"op":"get","key":"k","wait":"forever"}"#),
            Ok(Wait::Forever)
        );
        assert_eq!(
            wait(r#"{"op":"get","key":"k","wait":null}"#),
            Ok(Wait::Budget),
            "null is absent"
        );
        for refused in ["true", "false", "50", r#""soon""#, r#""""#, r#""budget""#] {
            let line = format!(r#"{{"op":"get","key":"k","wait":{refused}}}"#);
            assert!(wait(&line).is_err(), "{line} must be refused");
        }
        assert!(
            wait(r#"{"op":"get","key":"k","wait":"soon"}"#)
                .unwrap_err()
                .contains("invalid wait `soon`: `forever`, or a duration"),
        );
        assert_eq!(
            serde_json::to_value(Request::Get {
                key: "k".into(),
                path: None,
                force: false,
                wait: Wait::For(Duration::from_millis(1500)),
                log: None,
                physical: false,
                fresh: false,
                passive: false,
            })
            .unwrap()["wait"],
            serde_json::json!("1s500ms")
        );
    }

    /// A client's read of a `get` may take its timeout plus the wait;
    /// `forever` has no deadline, and every other op has the timeout alone.
    #[test]
    fn a_read_waits_past_the_timeout_by_its_wait() {
        let get = |wait| Request::Get {
            key: "k".into(),
            path: None,
            force: false,
            wait,
            log: None,
            physical: false,
            fresh: false,
            passive: false,
        };
        assert_eq!(get(Wait::Budget).beyond_timeout(), Some(Duration::ZERO));
        assert_eq!(
            get(Wait::For(Duration::from_secs(2))).beyond_timeout(),
            Some(Duration::from_secs(2))
        );
        assert_eq!(get(Wait::Forever).beyond_timeout(), None);
        assert_eq!(Request::Status {}.beyond_timeout(), Some(Duration::ZERO));
        let sample = Request::Introspect {
            subject: IntrospectSubject::Procs,
            duration_secs: Some(90),
        };
        assert_eq!(sample.beyond_timeout(), Some(Duration::from_secs(90)));
    }

    #[test]
    fn a_subject_is_read_by_its_wire_name() {
        for subject in IntrospectSubject::ALL {
            assert_eq!(subject.name().parse(), Ok(subject));
            assert_eq!(
                serde_json::to_value(subject).unwrap(),
                serde_json::json!(subject.name())
            );
        }
        assert_eq!(
            "nope".parse::<IntrospectSubject>(),
            Err("unknown introspect subject: nope".to_string())
        );
    }

    /// The current protocol version.
    #[test]
    fn protocol_version_is_2_4() {
        assert_eq!(PROTOCOL_VERSION, "2.4");
    }

    /// A memo's render time goes on the wire when the client took it, and
    /// is absent (not null) when it did not.
    #[test]
    fn a_memo_carries_render_ms_and_omits_it_when_absent() {
        let memo = |render_ms| Request::Memo {
            key: "p.f".into(),
            path: None,
            hash: "0000000000000000".into(),
            data: Some(serde_json::json!("v")),
            watch: Vec::new(),
            ttl: None,
            log: Vec::new(),
            persist_store: None,
            max_rows: None,
            max_age_ms: None,
            max_age_unlimited: false,
            dedupe: None,
            render_ms,
        };
        let timed = serde_json::to_value(memo(Some(12))).unwrap();
        assert_eq!(timed["render_ms"], serde_json::json!(12));
        assert_eq!(
            serde_json::from_value::<Request>(timed).unwrap(),
            memo(Some(12))
        );
        let untimed = serde_json::to_value(memo(None)).unwrap();
        assert!(untimed.get("render_ms").is_none(), "{untimed}");
        assert_eq!(
            serde_json::from_value::<Request>(untimed).unwrap(),
            memo(None)
        );
    }

    #[test]
    fn events_request_and_daemon_event_roundtrip() {
        let req: Request = serde_json::from_str(r#"{"op":"events"}"#).unwrap();
        assert_eq!(
            req,
            Request::Events {
                detail: false,
                recent: None,
                since_generation: None,
            }
        );
        let ev = DaemonEvent {
            generation: 7,
            kind: EventKind::Write,
            provider: Some("git".into()),
            path: Some("/repo".into()),
            at_ms: None,
            daemon_id: None,
            watermark: None,
            oldest_retained_gen: None,
            changes: None,
            summary: None,
        };
        let json = serde_json::to_string(&ev).unwrap();
        assert_eq!(serde_json::from_str::<DaemonEvent>(&json).unwrap(), ev);
    }

    #[test]
    fn plain_events_request_serializes_without_optional_fields() {
        let req = Request::Events {
            detail: false,
            recent: None,
            since_generation: None,
        };
        assert_eq!(serde_json::to_string(&req).unwrap(), r#"{"op":"events"}"#);
        assert_eq!(
            serde_json::from_str::<Request>(r#"{"op":"events"}"#).unwrap(),
            req
        );
    }

    #[test]
    fn detailed_events_request_and_replay_done_round_trip() {
        let req = Request::Events {
            detail: true,
            recent: Some(100),
            since_generation: Some(42),
        };
        let req_json = serde_json::to_value(&req).unwrap();
        assert_eq!(
            req_json,
            serde_json::json!({
                "op": "events",
                "detail": true,
                "recent": 100,
                "since_generation": 42
            })
        );
        assert_eq!(serde_json::from_value::<Request>(req_json).unwrap(), req);

        let change = FieldChange {
            field: "branch".into(),
            facet: Some("cache".into()),
            source: Some("source(head)".into()),
            old: Some(serde_json::json!("main")),
            new: Some(serde_json::json!("feat/comb-tail")),
            truncated: true,
        };
        let write_ev = DaemonEvent {
            generation: 43,
            kind: EventKind::Write,
            provider: Some("git".into()),
            path: Some("/repo".into()),
            at_ms: Some(1_700_000_000_123),
            daemon_id: None,
            watermark: None,
            oldest_retained_gen: None,
            changes: Some(vec![change]),
            summary: Some("updated branch".into()),
        };
        let write_json = serde_json::to_string(&write_ev).unwrap();
        assert_eq!(
            serde_json::from_str::<DaemonEvent>(&write_json).unwrap(),
            write_ev
        );

        let replay_done = DaemonEvent {
            generation: 43,
            kind: EventKind::ReplayDone,
            provider: None,
            path: None,
            at_ms: Some(1_700_000_000_200),
            daemon_id: Some("daemon-abc".into()),
            watermark: Some(43),
            oldest_retained_gen: Some(10),
            changes: None,
            summary: None,
        };
        let replay_val = serde_json::to_value(&replay_done).unwrap();
        assert_eq!(replay_val["kind"], serde_json::json!("replay_done"));
        assert_eq!(replay_val["watermark"], serde_json::json!(43));
        assert_eq!(replay_val["oldest_retained_gen"], serde_json::json!(10));
        assert_eq!(replay_val["daemon_id"], serde_json::json!("daemon-abc"));
        assert_eq!(
            serde_json::from_value::<DaemonEvent>(replay_val).unwrap(),
            replay_done
        );
    }

    #[test]
    fn get_request_passive_defaults_false_and_omits_when_false() {
        let req: Request = serde_json::from_str(r#"{"op":"get","key":"git.branch"}"#).unwrap();
        assert!(matches!(req, Request::Get { passive: false, .. }));
        let wire = serde_json::to_string(&req).unwrap();
        assert!(!wire.contains("passive"));
        let passive: Request =
            serde_json::from_str(r#"{"op":"get","key":"git.branch","passive":true}"#).unwrap();
        assert!(matches!(passive, Request::Get { passive: true, .. }));
    }
}

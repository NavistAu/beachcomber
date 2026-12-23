//! Storage: the `Cache` and its entry types.

use super::*;
use crate::provider::Value;
use crate::watcher_registry::WatcherRegistry;
use dashmap::DashMap;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use tokio::time::Instant;

pub(super) type CacheKey = String;

/// What a read finds of one instance's record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordState {
    /// Nothing is stored: the read runs the Source and waits for the run.
    Cold,
    /// Within its lifetime and its inputs as they were: answered as it is.
    Valid,
    /// Past its lifetime (`stale`).
    Stale,
    /// An input changed since the run that made it.
    Invalid,
}

/// The namespace holding `facet` of `namespace`: `git` and [`Facet::Cache`]
/// make `git:cache`. Every facet namespace the daemon stores or reads is built here.
pub(crate) fn facet_of(namespace: &str, facet: Facet) -> String {
    format!("{namespace}:{}", facet.name())
}

/// Whether two canonical addresses overlap: one is the other, or lies below it.
pub(crate) fn overlaps(a: &str, b: &str) -> bool {
    libbeachcomber::key::within(a, b) || libbeachcomber::key::within(b, a)
}

/// Whether `tail` is at or below the `_` prototype node of a `:cache` facet.
pub(super) fn is_prototype(tail: &str) -> bool {
    tail == "_" || tail.starts_with("_.")
}

/// A Source instance's `run_stats` key, by its parts, so a lookup borrows
/// them rather than building a key (`(provider, root, source)` as
/// `&dyn RunKeyParts` finds a `RunKey`).
#[derive(Clone)]
struct RunKey {
    provider: Arc<str>,
    root: Option<Arc<str>>,
    source: Arc<str>,
}

trait RunKeyParts {
    fn parts(&self) -> (&str, Option<&str>, &str);
}

impl RunKeyParts for RunKey {
    fn parts(&self) -> (&str, Option<&str>, &str) {
        (&self.provider, self.root.as_deref(), &self.source)
    }
}

impl RunKeyParts for (&str, Option<&str>, &str) {
    fn parts(&self) -> (&str, Option<&str>, &str) {
        *self
    }
}

impl std::hash::Hash for dyn RunKeyParts + '_ {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        self.parts().hash(h);
    }
}

impl PartialEq for dyn RunKeyParts + '_ {
    fn eq(&self, other: &Self) -> bool {
        self.parts() == other.parts()
    }
}

impl Eq for dyn RunKeyParts + '_ {}

// Hash and Eq agree with the borrowed form's, as `Borrow` requires.
impl std::hash::Hash for RunKey {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        self.parts().hash(h);
    }
}

impl PartialEq for RunKey {
    fn eq(&self, other: &Self) -> bool {
        self.parts() == other.parts()
    }
}

impl Eq for RunKey {}

impl<'a> std::borrow::Borrow<dyn RunKeyParts + 'a> for RunKey {
    fn borrow(&self) -> &(dyn RunKeyParts + 'a) {
        self
    }
}

/// Build a compact cache key from a provider name and optional path.
/// Uses a null byte as separator since it cannot appear in valid paths.
pub(super) fn make_cache_key(provider: &str, path: Option<&str>) -> CacheKey {
    match path {
        Some(p) => format!("{provider}\0{p}"),
        None => provider.to_string(),
    }
}

/// One source's contribution to a cache entry. Tracks its own refresh timestamp
/// and staleness independently from sibling sources.
#[derive(Debug, Clone)]
pub struct CacheSourceEntry {
    pub fields: HashMap<String, Value>,
    pub last_refreshed: Instant,
    pub expected_interval_secs: Option<u64>,
    /// What a read checks before answering from a Source's record; `None`
    /// for a static record and a Source with no stat inputs.
    pub validity: Option<Validity>,
    /// Canonical ditty id (`"<repo>/<name>"`) when this config map came from
    /// an installed ditty, so colliding top-level template/macro/var keys
    /// across different ditties replace whole instead of half-merging.
    pub ditty: Option<Arc<str>>,
}

impl CacheSourceEntry {
    /// An empty static map, written at `now`: its records' freshness is
    /// their stamps' to own.
    pub(super) fn static_at(now: Instant) -> Self {
        Self {
            fields: HashMap::new(),
            last_refreshed: now,
            expected_interval_secs: None,
            validity: None,
            ditty: None,
        }
    }

    pub fn age_ms(&self) -> u128 {
        self.last_refreshed.elapsed().as_millis()
    }

    /// Returns true if the source is older than its expected refresh interval.
    pub fn is_stale(&self) -> bool {
        match self.expected_interval_secs {
            Some(interval) => {
                self.last_refreshed.elapsed() > std::time::Duration::from_secs(interval)
            }
            None => false,
        }
    }
}

/// Where one record came from: the name of the source map it was read from,
/// and that map's freshness reduced to the two numbers a response reports. A
/// record's freshness is its own — never the entry's, and never the chain's.
#[derive(Debug, Clone)]
pub struct RecordFreshness {
    /// The record's one writer: a Source of the namespace's provider (`head`,
    /// `refs`, …), or a static writer (`put`, a configuration file). This is
    /// the `source` of `get <p>:cache.<key>`, presented. Its names are shared
    /// rather than owned: one source map contributes many records and they
    /// all name it, so a name is allocated once per map and refcounted per
    /// record.
    pub source: Origin,
    /// The directory entry the record's map lives at (`None`: the global
    /// entry) — where the `:cache` facet reads the keys stored beside it.
    pub entry: Option<Arc<str>>,
    pub last_refreshed: Instant,
    pub expected_interval_secs: Option<u64>,
}

impl RecordFreshness {
    pub fn age_ms(&self) -> u128 {
        self.last_refreshed.elapsed().as_millis()
    }

    pub fn is_stale(&self) -> bool {
        match self.expected_interval_secs {
            Some(interval) => {
                self.last_refreshed.elapsed() > std::time::Duration::from_secs(interval)
            }
            None => false,
        }
    }
}

/// When one put or memo address was written, and its ttl, if any.
#[derive(Debug, Clone, PartialEq)]
pub struct PutStamp {
    pub written: Instant,
    pub interval_secs: Option<u64>,
    pub forced_stale: bool,
}

impl PutStamp {
    pub fn age_ms(&self) -> u128 {
        self.written.elapsed().as_millis()
    }

    pub fn is_stale(&self) -> bool {
        self.forced_stale
            || self.interval_secs.is_some_and(|interval| {
                self.written.elapsed() > std::time::Duration::from_secs(interval)
            })
    }
}

/// A complete cache entry for a (provider, path) key: one map per writer
/// ([`Origin`]) that stored records here. Sources are disjoint by field name —
/// validated at registration time.
#[derive(Debug, Clone)]
pub struct CacheEntry {
    /// The map of each Source of the provider, by Source name.
    pub sources: HashMap<Arc<str>, CacheSourceEntry>,
    /// The `put` map: every value a `put` wrote here. Boxed, as `memo` is, to
    /// keep an entry with neither small: a read clones what it finds.
    pub put: Option<Box<CacheSourceEntry>>,
    /// Persisted user overlays (`persist` tier, shadowed by `put`).
    pub persist: Option<Box<CacheSourceEntry>>,
    /// The memo map, on a `<p>:memo` entry (its values) or a `<p>:cache` entry
    /// (their stored keys).
    pub memo: Option<Box<CacheSourceEntry>>,
    /// The map of each configuration file seeded here, by the file, in the
    /// order the files compose — `defaults/`, then the main file, then
    /// `conf.d/` — which is the order they are written in. Each file keeps its
    /// own records, so two may hold the same one; a read takes the later file's.
    pub configs: Vec<(Arc<str>, CacheSourceEntry)>,
    /// One stamp per address a `put` wrote at (`""` for the namespace root).
    /// The `put` map holds the values; this holds when each address was
    /// written and how long it is valid for.
    pub puts: BTreeMap<String, PutStamp>,
    /// One stamp per address a `persist` wrote at (`""` for the namespace root).
    pub persists: BTreeMap<String, PutStamp>,
    /// On a `<p>:memo` entry, one stamp per template leaf with a memo here
    /// (its canonical address): the memo's record. Its value, when it has
    /// one, is in the `memo` map; a memo of absence has the stamp alone. Its
    /// stored keys are in the `<p>:cache` entry at the same path.
    pub memos: BTreeMap<String, PutStamp>,
    /// Recent alternate hashes kept for each template leaf on a `<p>:memo`
    /// entry (bounded LRU, newest first).
    pub alt_memos: HashMap<String, Vec<AltMemo>>,
    pub created_at: Instant,
}

/// An alternate recent memo entry kept beside the primary memo for a template
/// leaf so alternating environments (e.g. `$KUBECONFIG`, `$AWS_PROFILE`) in
/// one directory share hits without thrashing a single slot.
#[derive(Debug, Clone)]
pub struct AltMemo {
    pub data: Option<Value>,
    pub stamp: PutStamp,
    pub keys: HashMap<String, Value>,
}

impl CacheEntry {
    /// An entry holding nothing yet, made at `now`.
    pub(super) fn empty(now: Instant) -> Self {
        Self {
            sources: HashMap::new(),
            put: None,
            persist: None,
            memo: None,
            configs: Vec::new(),
            puts: BTreeMap::new(),
            persists: BTreeMap::new(),
            memos: BTreeMap::new(),
            alt_memos: HashMap::new(),
            created_at: now,
        }
    }

    /// Every map this entry holds, with its writer: Sources, then the
    /// configuration seeds in composition order, the memo map, and `put`.
    pub fn maps(&self) -> impl Iterator<Item = (Origin, &CacheSourceEntry)> {
        let sources = self
            .sources
            .iter()
            .map(|(name, src)| (Origin::Source(name.clone()), src));
        let configs = self
            .configs
            .iter()
            .map(|(file, src)| (Origin::Config(file.clone()), src));
        let memo = self.memo.iter().map(|src| (Origin::Memo, &**src));
        let persist = self.persist.iter().map(|src| (Origin::Persist, &**src));
        let put = self.put.iter().map(|src| (Origin::Put, &**src));
        sources.chain(configs).chain(memo).chain(persist).chain(put)
    }

    /// Whether it holds no map at all.
    pub fn holds_no_map(&self) -> bool {
        self.sources.is_empty()
            && self.configs.is_empty()
            && self.memo.is_none()
            && self.persist.is_none()
            && self.put.is_none()
    }

    /// The map `origin` wrote here. A computed leaf is never stored.
    pub fn map_of(&self, origin: &Origin) -> Option<&CacheSourceEntry> {
        match origin {
            Origin::Source(name) => self.sources.get(name),
            Origin::Put => self.put.as_deref(),
            Origin::Persist => self.persist.as_deref(),
            Origin::Memo => self.memo.as_deref(),
            Origin::Config(file) => self.configs.iter().find(|(f, _)| f == file).map(|(_, s)| s),
            Origin::Computed(_) => None,
        }
    }

    /// The map `origin` wrote here, to change.
    pub fn map_of_mut(&mut self, origin: &Origin) -> Option<&mut CacheSourceEntry> {
        match origin {
            Origin::Source(name) => self.sources.get_mut(name),
            Origin::Put => self.put.as_deref_mut(),
            Origin::Persist => self.persist.as_deref_mut(),
            Origin::Memo => self.memo.as_deref_mut(),
            Origin::Config(file) => self
                .configs
                .iter_mut()
                .find(|(f, _)| f == file)
                .map(|(_, s)| s),
            Origin::Computed(_) => None,
        }
    }

    /// The map `origin` writes here, made by `make` when it has none yet; a
    /// new configuration file's goes after the files already here.
    pub(super) fn map_or_insert(
        &mut self,
        origin: &Origin,
        make: impl FnOnce() -> CacheSourceEntry,
    ) -> &mut CacheSourceEntry {
        match origin {
            Origin::Source(name) => self.sources.entry(name.clone()).or_insert_with(make),
            Origin::Put => self.put.get_or_insert_with(|| Box::new(make())),
            Origin::Persist => self.persist.get_or_insert_with(|| Box::new(make())),
            Origin::Memo => self.memo.get_or_insert_with(|| Box::new(make())),
            Origin::Config(file) => {
                let at = match self.configs.iter().position(|(f, _)| f == file) {
                    Some(at) => at,
                    None => {
                        self.configs.push((file.clone(), make()));
                        self.configs.len() - 1
                    }
                };
                &mut self.configs[at].1
            }
            Origin::Computed(_) => unreachable!("a computed leaf is never stored"),
        }
    }

    /// Merge every map's fields into one tree, recursing into objects the
    /// maps share. Not a read: two configuration maps may hold the same
    /// record, and only [`Cache::read_merged`] stacks them in composition order.
    pub fn flatten_fields(&self) -> HashMap<String, Value> {
        let mut out = HashMap::new();
        for (_, src) in self.maps() {
            libbeachcomber::merge::deep_merge(&mut out, src.fields.clone());
        }
        out
    }

    /// The writer of the map occupying the address `tail`, or `None` if no map
    /// does. A map occupies the address when it holds the node itself, or when
    /// it holds a non-object on an ancestor segment — that scalar is what
    /// stands in the way of the address below it.
    ///
    /// An empty tail names the entry root, which no single map owns: `None`.
    pub fn owner_of(&self, tail: &str) -> Option<Origin> {
        if tail.is_empty() {
            return None;
        }
        self.maps()
            .find(|(_, src)| occupies(&src.fields, tail))
            .map(|(origin, _)| origin)
    }

    /// The put address governing the record at `tail`: at or above it, nearest
    /// first.
    pub(super) fn put_address_for(&self, tail: &str) -> Option<&str> {
        let mut at = tail.to_string();
        loop {
            if let Some((addr, _)) = self.puts.get_key_value(&at) {
                return Some(addr.as_str());
            }
            at = libbeachcomber::key::parent(&at)?;
        }
    }

    pub(super) fn persist_address_for(&self, tail: &str) -> Option<&str> {
        let mut at = tail.to_string();
        loop {
            if let Some((addr, _)) = self.persists.get_key_value(&at) {
                return Some(addr.as_str());
            }
            at = libbeachcomber::key::parent(&at)?;
        }
    }

    /// Returns the `Instant` of the source that was refreshed least recently,
    /// or `None` if there are no sources yet.
    pub fn oldest_refreshed(&self) -> Option<Instant> {
        self.maps().map(|(_, s)| s.last_refreshed).min()
    }

    /// Age in milliseconds from the oldest source, or from `created_at` if no sources.
    /// Used by `list_entries()` to produce a single representative age for the entry.
    pub fn age_ms(&self) -> u128 {
        self.oldest_refreshed()
            .map(|t| t.elapsed().as_millis())
            .unwrap_or_else(|| self.created_at.elapsed().as_millis())
    }

    /// True if *any* source is stale.
    pub fn is_stale(&self) -> bool {
        self.maps().any(|(_, s)| s.is_stale())
    }
}

/// Whether this field map occupies the address `tail` — see [`CacheEntry::owner_of`].
fn occupies(fields: &HashMap<String, Value>, tail: &str) -> bool {
    let mut current: Option<&Value> = None;
    for segment in libbeachcomber::key::segments(tail) {
        current = match current {
            None => fields.get(segment.as_ref()),
            Some(Value::Object(map)) => map.get(segment.as_ref()),
            // A non-object ancestor: this map holds what stands at the address.
            Some(_) => return true,
        };
        if current.is_none() {
            return false;
        }
    }
    true
}

/// Whether the put address `addr` is `node` or lies below it (`""` is the
/// namespace root, which every address is at or below).
pub(crate) fn is_at_or_below(addr: &str, node: &str) -> bool {
    node.is_empty()
        || addr == node
        || addr
            .strip_prefix(node)
            .is_some_and(|rest| rest.starts_with('.'))
}

pub struct Cache {
    pub(super) entries: DashMap<CacheKey, CacheEntry>,
    pub(super) watchers: Option<Arc<WatcherRegistry>>,
    /// The directories each provider has a memo at: where an invalidation
    /// looks for the memos it drops the hashes of. A write to a provider with
    /// none is one lookup. The eviction of a directory's last memo unlists it
    /// ([`Cache::evict_memo`]), and a provider's last directory the provider.
    pub(super) memo_paths: DashMap<String, std::collections::HashSet<Option<String>>>,
    /// The file events of each instance whose tree is watched now.
    pub(super) trees: DashMap<CacheKey, Arc<TreeEvents>>,
    pub(super) trees_watchable: std::sync::atomic::AtomicBool,
    /// How a read knows the file events of before it have arrived; set by a
    /// scheduler whose watcher delivers in order.
    barrier: std::sync::OnceLock<Arc<crate::watcher::Barrier>>,
    /// Where persisted puts are kept; set by a daemon that keeps them.
    pub(super) put_store: std::sync::OnceLock<crate::persist::PutStore>,
    /// When each Source record last took a value unlike the one before it,
    /// by entry and Source: a caller stored before then read an older one.
    changed: DashMap<(CacheKey, String), Instant>,
    /// When a `:comb:put` or `:comb:persist` overlay on a provider last
    /// changed, so Sources that read `comb.<provider>` rerun on next read.
    comb_overlay_changed: DashMap<String, Instant>,
    /// Per-socket directory holding zero-byte overlay marker files
    /// (`<socket>.overlays/<provider>`) so client-local fast-path reads can
    /// verify no `:put`/`:persist` overlay exists without a socket round trip.
    overlay_dir: std::sync::OnceLock<std::path::PathBuf>,
    /// Each Source instance's run timings, by entry and Source name: beside
    /// the entry, not in it, so the clones a read makes never copy them.
    run_stats: DashMap<RunKey, Arc<crate::stats::Series>>,
    /// Each memo's render timings, by entry (`make_cache_key(provider, path)`)
    /// and the memo's canonical leaf address.
    pub(super) memo_stats: DashMap<(CacheKey, String), Arc<crate::stats::Series>>,
}

/// Overlay marker directory path derived from a daemon socket path (stored in
/// the temp directory keyed by socket path hash so the socket directory itself
/// has no extra entries).
pub fn overlay_dir_for_socket(socket_path: &std::path::Path) -> std::path::PathBuf {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    socket_path.hash(&mut hasher);
    std::env::temp_dir().join(format!("beachcomber-overlays-{:016x}", hasher.finish()))
}

impl Default for Cache {
    fn default() -> Self {
        Self::new()
    }
}

/// Reading a whole entry or one field back out of the cache, for the tests
/// that check what a run stored. Nothing in the daemon reads this way: it
/// reads through [`Cache::read_merged`], which layers and merges.
#[cfg(any(test, feature = "test-helpers"))]
impl Cache {
    /// Look up a specific field across all sources for (provider, path).
    /// Returns the field value from whichever source owns it, or `None` if not found.
    ///
    /// `field` may be a dotted sub-path (e.g. `"project.rust"`): the first segment is the
    /// top-level field name and subsequent segments traverse nested `Value::Object` maps.
    ///
    /// Returns the value plus the owning source's `last_refreshed` timestamp so callers
    /// can report per-field freshness (each field's age is the freshness of its
    /// owning Source's last successful refresh).
    pub fn get_field(
        &self,
        provider: &str,
        path: Option<&str>,
        field: &str,
    ) -> Option<(Value, Instant)> {
        let key = make_cache_key(provider, path);
        let entry = self.entries.get(&key)?;
        for (_, src) in entry.maps() {
            if let Some(value) = crate::provider::lookup_path(&src.fields, field) {
                return Some((value.clone(), src.last_refreshed));
            }
        }
        None
    }

    /// Return a clone of the full `CacheEntry` for (provider, path), or `None`.
    /// Replaces the old `get()`.
    pub fn get_entry(&self, provider: &str, path: Option<&str>) -> Option<CacheEntry> {
        let key = make_cache_key(provider, path);
        self.entries.get(&key).map(|e| e.clone())
    }
}

impl Cache {
    pub fn new() -> Self {
        Self {
            entries: DashMap::new(),
            watchers: None,
            memo_paths: DashMap::new(),
            trees: DashMap::new(),
            trees_watchable: Default::default(),
            barrier: std::sync::OnceLock::new(),
            put_store: std::sync::OnceLock::new(),
            changed: DashMap::new(),
            comb_overlay_changed: DashMap::new(),
            overlay_dir: std::sync::OnceLock::new(),
            run_stats: DashMap::new(),
            memo_stats: DashMap::new(),
        }
    }

    pub fn with_watchers(watchers: Arc<WatcherRegistry>) -> Self {
        Self {
            entries: DashMap::new(),
            watchers: Some(watchers),
            memo_paths: DashMap::new(),
            trees: DashMap::new(),
            trees_watchable: Default::default(),
            barrier: std::sync::OnceLock::new(),
            put_store: std::sync::OnceLock::new(),
            changed: DashMap::new(),
            comb_overlay_changed: DashMap::new(),
            overlay_dir: std::sync::OnceLock::new(),
            run_stats: DashMap::new(),
            memo_stats: DashMap::new(),
        }
    }

    /// Configure the per-socket overlay marker directory (`<socket>.overlays`)
    /// and reset any stale markers from a prior run.
    pub fn set_overlay_dir(&self, dir: std::path::PathBuf) {
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let _ = self.overlay_dir.set(dir);
    }

    /// Update `<overlay_dir>/<base_provider>` to reflect whether any `:put` or
    /// `:persist` overlay currently exists for `base_provider` across `:comb`,
    /// `:final`, `:template`, or `:macro`.
    pub(super) fn sync_overlay_marker(&self, namespace: &str) {
        let Some(dir) = self.overlay_dir.get() else {
            return;
        };
        let base = namespace.split(':').next().unwrap_or(namespace);
        if base.is_empty() || base.contains(['/', '\\']) || base == "." || base == ".." {
            return;
        }
        let has_any = self.entries.iter().any(|entry| {
            let ns = entry.key().split('\0').next().unwrap_or("");
            let entry_base = ns.split(':').next().unwrap_or(ns);
            entry_base == base && (entry.value().put.is_some() || entry.value().persist.is_some())
        });
        let marker = dir.join(base);
        if has_any {
            let _ = std::fs::write(&marker, b"");
        } else {
            let _ = std::fs::remove_file(&marker);
        }
    }

    pub fn set_barrier(&self, barrier: Arc<crate::watcher::Barrier>) {
        let _ = self.barrier.set(barrier);
    }

    pub fn barrier(&self) -> Option<&Arc<crate::watcher::Barrier>> {
        self.barrier.get()
    }

    pub(super) fn diff_budget(&self) -> Option<diff::DiffBudget> {
        self.watchers
            .as_ref()
            .filter(|w| w.should_capture_diff())
            .map(|w| diff::DiffBudget::new(w.diff_limits()))
    }

    /// Write a single source's result into the cache entry for (provider, path).
    /// Other sources at the same (provider, path) are not touched.
    /// Creates the entry if absent; updates only `source_name`'s record if present.
    ///
    /// The `schedule`, with the run's `validity`, is written into the `<provider>:cache` entry at the same
    /// path, under the same label, one object per top-level field, before the
    /// record itself: a reader that sees the record sees its schedule. One
    /// notification, the record's.
    pub fn put_source(
        &self,
        provider: &str,
        path: Option<&str>,
        source_name: &str,
        fields: HashMap<String, Value>,
        schedule: &crate::provider::Schedule,
        validity: Option<Validity>,
    ) {
        let now = Instant::now();
        let mut budget = self.diff_budget();
        let stored = schedule.stored_keys(validity.as_ref());
        let mut schedule_same = true;
        let mut cache_diff: Option<(HashMap<String, Value>, HashMap<String, Value>)> = None;
        if !stored.is_empty() {
            let facet_key = make_cache_key(&facet_of(provider, Facet::Cache), path);
            // A record rewritten with the schedule it already carries only has
            // its clock moved.
            let unchanged = self
                .entries
                .get_mut(&facet_key)
                .and_then(|mut entry| {
                    let held = entry.sources.get_mut(source_name)?;
                    let same = held.fields.len() == fields.len()
                        && fields.keys().all(|f| {
                            matches!(held.fields.get(f), Some(Value::Object(o)) if *o == stored)
                        });
                    if same {
                        held.last_refreshed = now;
                    }
                    Some(same)
                })
                .unwrap_or(false);
            schedule_same = unchanged;
            if !unchanged {
                let per_field: HashMap<String, Value> = fields
                    .keys()
                    .map(|f| (f.clone(), Value::Object(stored.clone())))
                    .collect();
                let next_cache = budget.is_some().then(|| per_field.clone());
                let prev_cache = self
                    .entries
                    .entry(facet_key)
                    .or_insert_with(|| CacheEntry::empty(now))
                    .sources
                    .insert(
                        Arc::from(source_name),
                        CacheSourceEntry {
                            fields: per_field,
                            last_refreshed: now,
                            expected_interval_secs: None,
                            validity: None,
                            ditty: None,
                        },
                    )
                    .map(|e| e.fields);
                if let Some(next_cache) = next_cache {
                    cache_diff = Some((prev_cache.unwrap_or_default(), next_cache));
                }
            }
        }
        let written: Vec<String> = if self.memo_paths.contains_key(provider) {
            fields
                .keys()
                .map(|f| libbeachcomber::key::quote(f).into_owned())
                .collect()
        } else {
            Vec::new()
        };
        let key = make_cache_key(provider, path);
        let origin = Origin::source(source_name);
        let facet_label = diff::stored_facet(provider, &origin);
        let source_label = origin.presented_label();
        let (same, renewal) = match self.entries.entry(key.clone()) {
            dashmap::Entry::Occupied(mut occupied) => {
                let entry = occupied.get_mut();
                if let Some(held) = entry.sources.get_mut(source_name) {
                    let same = held.fields == fields;
                    let renewal = same && schedule_same;
                    if !renewal {
                        if let Some(ref mut b) = budget {
                            diff::diff_maps_into(
                                &held.fields,
                                &fields,
                                facet_label,
                                Some(&source_label),
                                b,
                            );
                            if let Some((old_cache, new_cache)) = cache_diff.take() {
                                diff::diff_maps_into(
                                    &old_cache,
                                    &new_cache,
                                    Facet::Cache.canonical_name(),
                                    Some(&source_label),
                                    b,
                                );
                            }
                        }
                        if let Some(ref watchers) = self.watchers {
                            let changes = budget
                                .take()
                                .map(diff::DiffBudget::finish)
                                .unwrap_or_default();
                            watchers.record_write(provider, path, changes);
                        }
                    }
                    held.fields = fields;
                    held.last_refreshed = now;
                    held.expected_interval_secs = schedule.expected_interval_secs();
                    held.validity = validity;
                    held.ditty = None;
                    (same, renewal)
                } else {
                    if let Some(ref mut b) = budget {
                        let empty = HashMap::new();
                        diff::diff_maps_into(&empty, &fields, facet_label, Some(&source_label), b);
                        if let Some((old_cache, new_cache)) = cache_diff.take() {
                            diff::diff_maps_into(
                                &old_cache,
                                &new_cache,
                                Facet::Cache.canonical_name(),
                                Some(&source_label),
                                b,
                            );
                        }
                    }
                    if let Some(ref watchers) = self.watchers {
                        let changes = budget
                            .take()
                            .map(diff::DiffBudget::finish)
                            .unwrap_or_default();
                        watchers.record_write(provider, path, changes);
                    }
                    entry.sources.insert(
                        Arc::from(source_name),
                        CacheSourceEntry {
                            fields,
                            last_refreshed: now,
                            expected_interval_secs: schedule.expected_interval_secs(),
                            validity,
                            ditty: None,
                        },
                    );
                    (false, false)
                }
            }
            dashmap::Entry::Vacant(vacant) => {
                if let Some(ref mut b) = budget {
                    let empty = HashMap::new();
                    diff::diff_maps_into(&empty, &fields, facet_label, Some(&source_label), b);
                    if let Some((old_cache, new_cache)) = cache_diff.take() {
                        diff::diff_maps_into(
                            &old_cache,
                            &new_cache,
                            Facet::Cache.canonical_name(),
                            Some(&source_label),
                            b,
                        );
                    }
                }
                if let Some(ref watchers) = self.watchers {
                    let changes = budget
                        .take()
                        .map(diff::DiffBudget::finish)
                        .unwrap_or_default();
                    watchers.record_write(provider, path, changes);
                }
                let mut entry = CacheEntry::empty(now);
                entry.sources.insert(
                    Arc::from(source_name),
                    CacheSourceEntry {
                        fields,
                        last_refreshed: now,
                        expected_interval_secs: schedule.expected_interval_secs(),
                        validity,
                        ditty: None,
                    },
                );
                vacant.insert(entry);
                (false, false)
            }
        };
        if !same {
            self.changed.insert((key, source_name.to_string()), now);
        }
        // A result equal to the stored one, under the same schedule, only moves
        // its clock: nothing to wake a watcher for or to drop a memo of.
        if renewal {
            return;
        }
        if let Some(ref watchers) = self.watchers {
            watchers.wake_write(provider, path);
        }
        for field in written {
            self.drop_memo_hashes_under(provider, &field);
        }
    }

    /// Return a clone of a specific source's entry, or `None` if the (provider, path) key
    /// or the named source within it doesn't exist.
    pub fn get_source(
        &self,
        provider: &str,
        path: Option<&str>,
        source_name: &str,
    ) -> Option<CacheSourceEntry> {
        let key = make_cache_key(provider, path);
        let entry = self.entries.get(&key)?;
        entry.sources.get(source_name).cloned()
    }

    /// Whether a live [`CacheSourceEntry`] exists in RAM for `(provider, path, source_name)`.
    pub fn has_source(&self, provider: &str, path: Option<&str>, source_name: &str) -> bool {
        let key = make_cache_key(provider, path);
        self.entries
            .get(&key)
            .is_some_and(|entry| entry.sources.contains_key(source_name))
    }

    /// The keys stored beside the record at `tail` of `provider`'s entry `at`,
    /// written by `label`: `poll`, `watch` and `decay` as its writer stored
    /// them. A Source stores them per top-level field; a put stores them at
    /// its address, so a leaf takes those of the nearest put address at or
    /// above it. `None` when the record has none.
    pub fn stored_keys(
        &self,
        provider: &str,
        at: Option<&str>,
        origin: &Origin,
        tail: &str,
    ) -> Option<HashMap<String, Value>> {
        if matches!(origin, Origin::Config(_)) {
            return None;
        }
        let head = libbeachcomber::key::segments(tail).first().map_or_else(
            || tail.to_string(),
            |h| libbeachcomber::key::quote(h).into_owned(),
        );
        let address = if *origin == Origin::Put {
            let entry = self.entries.get(&make_cache_key(provider, at))?;
            let address = entry.put_address_for(tail)?.to_string();
            if address.is_empty() {
                head.to_string()
            } else {
                address
            }
        } else if *origin == Origin::Persist {
            let entry = self.entries.get(&make_cache_key(provider, at))?;
            let address = entry.persist_address_for(tail)?.to_string();
            if address.is_empty() {
                head.to_string()
            } else {
                address
            }
        } else {
            head.to_string()
        };
        let facet = self
            .entries
            .get(&make_cache_key(&facet_of(provider, Facet::Cache), at))?;
        match crate::provider::lookup_path(&facet.map_of(origin)?.fields, &address)? {
            Value::Object(keys) => Some(keys.clone()),
            _ => None,
        }
    }

    /// How many decay steps a Source of `provider` at `path` takes before
    /// eviction: the `_.decay` prototype, found like any value — up the
    /// directory chain from `path`, nearest wins, and at one directory
    /// `<provider>:cache` beats `*:cache` — else
    /// [`DEFAULT_DECAY`](crate::scheduler::lifecycle::DEFAULT_DECAY).
    pub fn resolve_decay(
        &self,
        provider: &str,
        path: &crate::query::Dir,
        home: &crate::query::Home,
    ) -> u8 {
        let namespaces = [
            facet_of(provider, Facet::Cache),
            facet_of("*", Facet::Cache),
        ];
        path.chain(home)
            .iter()
            .find_map(|layer| {
                namespaces.iter().find_map(|namespace| {
                    let entry = self
                        .entries
                        .get(&make_cache_key(namespace, layer.address()))?;
                    let mut out = MergedRead {
                        fields: HashMap::new(),
                        records: HashMap::new(),
                    };
                    Self::merge_static_records(&entry, None, &mut out);
                    match crate::provider::lookup_path(&out.fields, "_.decay")? {
                        Value::Int(n)
                            if (1..=crate::scheduler::lifecycle::MAX_DECAY).contains(n) =>
                        {
                            u8::try_from(*n).ok()
                        }
                        _ => None,
                    }
                })
            })
            .unwrap_or(crate::scheduler::lifecycle::DEFAULT_DECAY)
    }

    /// Resolve `watch.ttl` (in seconds) from `<provider>:cache._.watch.ttl`
    /// or `*:cache._.watch.ttl` along `path`'s cascade, else
    /// [`DEFAULT_WATCH_TTL_SECS`](crate::scheduler::lifecycle::DEFAULT_WATCH_TTL_SECS).
    pub fn resolve_watch_ttl(
        &self,
        provider: &str,
        path: &crate::query::Dir,
        home: &crate::query::Home,
    ) -> u64 {
        let namespaces = [
            facet_of(provider, Facet::Cache),
            facet_of("*", Facet::Cache),
        ];
        path.chain(home)
            .iter()
            .find_map(|layer| {
                namespaces.iter().find_map(|namespace| {
                    let entry = self
                        .entries
                        .get(&make_cache_key(namespace, layer.address()))?;
                    let mut out = MergedRead {
                        fields: HashMap::new(),
                        records: HashMap::new(),
                    };
                    Self::merge_static_records(&entry, None, &mut out);
                    match crate::provider::lookup_path(&out.fields, "_.watch.ttl")? {
                        Value::Int(n) if *n >= 1 => u64::try_from(*n).ok(),
                        _ => None,
                    }
                })
            })
            .unwrap_or(crate::scheduler::lifecycle::DEFAULT_WATCH_TTL_SECS)
    }

    /// Resolve `memo.lru` (max alternate hashes kept per memo leaf) from
    /// `<provider>:cache._.memo.lru` or `*:cache._.memo.lru` along `path`'s
    /// cascade, else [`DEFAULT_MEMO_LRU`](super::DEFAULT_MEMO_LRU).
    pub fn resolve_memo_lru(
        &self,
        provider: &str,
        path: &crate::query::Dir,
        home: &crate::query::Home,
    ) -> usize {
        let namespaces = [
            facet_of(provider, Facet::Cache),
            facet_of("*", Facet::Cache),
        ];
        path.chain(home)
            .iter()
            .find_map(|layer| {
                namespaces.iter().find_map(|namespace| {
                    let entry = self
                        .entries
                        .get(&make_cache_key(namespace, layer.address()))?;
                    let mut out = MergedRead {
                        fields: HashMap::new(),
                        records: HashMap::new(),
                    };
                    Self::merge_static_records(&entry, None, &mut out);
                    match crate::provider::lookup_path(&out.fields, "_.memo.lru")? {
                        Value::Int(n) if (0..=super::MAX_MEMO_LRU as i64).contains(n) => {
                            usize::try_from(*n).ok()
                        }
                        _ => None,
                    }
                })
            })
            .unwrap_or(super::DEFAULT_MEMO_LRU)
    }

    /// Whether the entry at `(provider, path)` holds a map written by `source`.
    ///
    /// Coldness is per Source, not per provider: a sibling Source being warm
    /// says nothing about this one, and neither does a static record — that is
    /// not the provider's own data, one inherited from up the chain least of
    /// all.
    pub fn has_provider_records_for(
        &self,
        provider: &str,
        path: Option<&str>,
        source: &str,
    ) -> bool {
        self.entries
            .get(&make_cache_key(provider, path))
            .is_some_and(|e| e.sources.contains_key(source))
    }

    /// What a read finds of the record `source` wrote at `(provider, path)`:
    /// none, or one past its lifetime, or one whose stat inputs changed since
    /// its run (checked now, by stat), or one it can answer from. An input
    /// that changed outranks the lifetime: it needs a run that sees the
    /// change.
    ///
    /// The state is per Source: each record carries the lifetime and the
    /// inputs of its own Source, and a sibling that is overdue or changed says
    /// nothing about this one.
    pub fn record_state(&self, provider: &str, path: Option<&str>, source: &str) -> RecordState {
        self.record_state_with(provider, path, source, true)
    }

    /// Like [`Self::record_state`], but when `fresh` is `false`, skips
    /// per-read `stat()` syscalls on recorded input files (checking only
    /// in-memory watcher invalidation, spent markers, and poll/TTL staleness).
    pub fn record_state_with(
        &self,
        provider: &str,
        path: Option<&str>,
        source: &str,
        fresh: bool,
    ) -> RecordState {
        let (stale, validity) = {
            let Some(entry) = self.entries.get(&make_cache_key(provider, path)) else {
                return RecordState::Cold;
            };
            let Some(record) = entry.sources.get(source) else {
                return RecordState::Cold;
            };
            (record.is_stale(), record.validity.clone())
        };
        let invalid = if fresh {
            // Stamped with no lock held: a stat is a syscall.
            validity.is_some_and(|v| v.check() == libbeachcomber::validity::Check::Invalid)
        } else {
            validity
                .is_some_and(|v| v.check_events_only() == libbeachcomber::validity::Check::Invalid)
        };
        if invalid {
            RecordState::Invalid
        } else if stale {
            RecordState::Stale
        } else {
            RecordState::Valid
        }
    }

    /// Record that a `:comb:put` or `:comb:persist` overlay on `provider`
    /// changed so dependent callers reading `comb.<provider>` rerun.
    pub(super) fn note_comb_overlay_change(&self, provider: &str) {
        self.comb_overlay_changed
            .insert(provider.to_string(), Instant::now());
    }

    /// When the record `source` wrote at `(provider, path)` (or a `:comb`
    /// user overlay on `provider`) last took a value unlike the one before it;
    /// `None` when neither has changed.
    pub fn changed_at(&self, provider: &str, path: Option<&str>, source: &str) -> Option<Instant> {
        let src = self
            .changed
            .get(&(make_cache_key(provider, path), source.to_string()))
            .map(|at| *at);
        let overlay = self.comb_overlay_changed.get(provider).map(|at| *at);
        match (src, overlay) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    /// Remove a single source's contribution from the (provider, path) entry.
    /// If that was the last source, the whole entry is removed. No-op if the
    /// entry or the named source is absent — in which case no watcher
    /// notification is emitted (nothing changed).
    pub fn remove_source(&self, provider: &str, path: Option<&str>, source: &str) {
        let mut budget = self.diff_budget();
        // Its stored `:cache` keys go with it; they describe nothing else.
        let facet_key = make_cache_key(&facet_of(provider, Facet::Cache), path);
        let removed_cache = if let Some(mut entry) = self.entries.get_mut(&facet_key) {
            entry.sources.remove(source).map(|e| e.fields)
        } else {
            None
        };
        self.entries
            .remove_if(&facet_key, |_, entry| entry.holds_no_map());

        let key = make_cache_key(provider, path);
        self.changed.remove(&(key.clone(), source.to_string()));
        self.run_stats
            .remove(&(provider, path, source) as &dyn RunKeyParts);
        // Drop the source under the shard lock, recording whether anything
        // actually changed and publishing into EventHub before releasing the
        // guard so concurrent same-key writes cannot invert diff order.
        let mut removed = false;
        if let Some(mut entry) = self.entries.get_mut(&key)
            && let Some(old_data) = entry.sources.remove(source).map(|e| e.fields)
        {
            removed = true;
            if let Some(ref mut b) = budget {
                let origin = Origin::source(source);
                let source_label = origin.presented_label();
                let empty = HashMap::new();
                diff::diff_maps_into(
                    &old_data,
                    &empty,
                    diff::stored_facet(provider, &origin),
                    Some(&source_label),
                    b,
                );
                if let Some(old_cache) = removed_cache {
                    diff::diff_maps_into(
                        &old_cache,
                        &empty,
                        Facet::Cache.canonical_name(),
                        Some(&source_label),
                        b,
                    );
                }
            }
            if let Some(ref watchers) = self.watchers {
                let changes = budget.map(diff::DiffBudget::finish).unwrap_or_default();
                watchers.record_write(provider, path, changes);
            }
        }
        if removed {
            // Drop the entry only if it is *still* empty when re-checked under
            // the shard lock — `remove_if` guards against a concurrent
            // `put_source` repopulating it in the window after the guard above
            // was released (it won't remove a non-empty entry).
            self.entries
                .remove_if(&key, |_, entry| entry.holds_no_map());
            if let Some(ref watchers) = self.watchers {
                watchers.wake_write(provider, path);
            }
        }
    }

    /// Remove `source`'s contribution at every path it is stored at, whether or
    /// not the scheduler keeps a lifecycle entry for the instance.
    pub fn remove_source_everywhere(&self, provider: &str, source: &str) {
        for path in self.source_paths(provider, source) {
            self.remove_source(provider, path.as_deref(), source);
        }
        // An instance that has only failed has stats and no record.
        self.run_stats
            .retain(|k, _| !(&*k.source == source && &*k.provider == provider));
    }

    /// The run timings of `source` at `(provider, root)`, from its first
    /// counted run until it is evicted.
    pub fn source_stats(
        &self,
        provider: &str,
        root: Option<&str>,
        source: &str,
    ) -> Option<Arc<crate::stats::Series>> {
        self.run_stats
            .get(&(provider, root, source) as &dyn RunKeyParts)
            .map(|s| Arc::clone(&s))
    }

    /// Snapshot of `(runs, last_slow, recent_ms_samples)` for every active
    /// source instance whose provider is not `exclude_provider`.
    pub fn all_source_stats_excluding(&self, exclude_provider: &str) -> Vec<(u64, bool, Vec<u32>)> {
        self.run_stats
            .iter()
            .filter(|entry| &*entry.key().provider != exclude_provider)
            .map(|entry| entry.value().stats.snapshot())
            .collect()
    }

    /// Aggregate `(entries, providers, sources, persisted)` counts across the
    /// cache, excluding `exclude_provider` and all of its facets.
    pub fn cache_counts_excluding(&self, exclude_provider: &str) -> (usize, usize, usize, usize) {
        let mut entries = 0usize;
        let mut providers = std::collections::HashSet::new();
        let mut sources = 0usize;
        let mut persisted = 0usize;
        for entry in self.entries.iter() {
            let key = entry.key();
            let ns = key.find('\0').map_or(key.as_str(), |sep| &key[..sep]);
            let base = ns.split_once(':').map_or(ns, |(b, _)| b);
            if base == exclude_provider {
                continue;
            }
            entries += 1;
            if base != "*" {
                providers.insert(base.to_string());
            }
            let ce = entry.value();
            sources += ce.sources.len();
            persisted += ce.persists.len();
        }
        (entries, providers.len(), sources, persisted)
    }

    /// Count one finished run of `source` at `(provider, root)` into its
    /// stats, made at its first run, and queue its sample when `settings`
    /// keep history and the daemon keeps a store. Returns whether it was slow.
    pub fn record_run(
        &self,
        provider: &str,
        root: Option<&str>,
        source: &str,
        took: std::time::Duration,
        failed: bool,
        settings: &Arc<crate::stats::StatsSettings>,
    ) -> bool {
        // A read lock and no allocation once the series exists; the entry
        // (a shard write lock) only on the first run.
        let found = self
            .run_stats
            .get(&(provider, root, source) as &dyn RunKeyParts)
            .map(|s| Arc::clone(&s));
        let series = found.unwrap_or_else(|| {
            let key = RunKey {
                provider: provider.into(),
                root: root.map(Arc::from),
                source: source.into(),
            };
            let id = crate::stats::SeriesId {
                layer: "stats",
                key: format!("{provider}.{source}").into(),
                path: key.root.clone(),
                source_name: Arc::clone(&key.source),
            };
            Arc::clone(&self.run_stats.entry(key).or_insert_with(|| {
                Arc::new(crate::stats::Series {
                    id,
                    stats: crate::stats::Stats::new(),
                })
            }))
        });
        self.count(series, took, failed, settings)
    }

    /// Count one client render of the memo at `field` of `(provider, path)`
    /// into its stats, made at its first timed write, and queue its sample
    /// as [`Self::record_run`] does. Returns whether it was slow.
    pub fn record_memo_render(
        &self,
        provider: &str,
        path: Option<&str>,
        field: &str,
        took: std::time::Duration,
        settings: &Arc<crate::stats::StatsSettings>,
    ) -> bool {
        let series = Arc::clone(
            &self
                .memo_stats
                .entry((make_cache_key(provider, path), field.to_string()))
                .or_insert_with(|| {
                    Arc::new(crate::stats::Series {
                        id: crate::stats::SeriesId {
                            layer: "memo:stats",
                            key: libbeachcomber::key::join(provider, field).into(),
                            path: path.map(Arc::from),
                            source_name: "".into(),
                        },
                        stats: crate::stats::Stats::new(),
                    })
                }),
        );
        self.count(series, took, false, settings)
    }

    /// Count one run into `series`, and queue its sample when `settings`
    /// keep history and the daemon keeps a store.
    fn count(
        &self,
        series: Arc<crate::stats::Series>,
        took: std::time::Duration,
        failed: bool,
        settings: &Arc<crate::stats::StatsSettings>,
    ) -> bool {
        let slow = series.stats.record(took, failed, settings.slow_ms);
        if settings.history
            && let Some(store) = self.put_store.get()
        {
            store.manager().push_stats(crate::stats::StatsSample {
                at_ms: crate::persist::now_ms(),
                series,
                run_ms: crate::stats::whole_ms(took),
                slow,
                failed,
                settings: Arc::clone(settings),
            });
        }
        slow
    }

    /// A run of a Source at `(provider, root)` was counted: wake the `:stats`
    /// watches there, whether or not its value changed.
    pub fn stats_ran(&self, provider: &str, root: Option<&str>) {
        self.stats_ran_with(provider, root, String::new);
    }

    /// [`Self::stats_ran`], carrying a human-readable summary for detailed
    /// `events` streams.
    pub fn stats_ran_detail(&self, provider: &str, root: Option<&str>, summary: String) {
        self.stats_ran_with(provider, root, move || summary);
    }

    /// [`Self::stats_ran`], evaluating `summary` only when a `:stats` watch or
    /// `events` subscriber needs the detail payload.
    pub fn stats_ran_with(
        &self,
        provider: &str,
        root: Option<&str>,
        summary: impl FnOnce() -> String,
    ) {
        if let Some(watchers) = &self.watchers {
            watchers.notify_stats_with(provider, root, summary);
        }
    }

    /// The render timings of the memo at `leaf` entered exactly at `entry`
    /// (`None` the global entry): an ancestor's are another memo's.
    pub fn memo_stats(
        &self,
        provider: &str,
        entry: Option<&str>,
        leaf: &str,
    ) -> Option<Arc<crate::stats::Series>> {
        if self.memo_stats.is_empty() {
            return None;
        }
        self.memo_stats
            .get(&(make_cache_key(provider, entry), leaf.to_string()))
            .map(|s| Arc::clone(&s))
    }

    /// Every path `source` of `provider` has a record at.
    pub fn source_paths(&self, provider: &str, source: &str) -> Vec<Option<String>> {
        self.entries
            .iter()
            .filter(|entry| entry.value().sources.contains_key(source))
            .filter_map(|entry| {
                let mut parts = entry.key().splitn(2, '\0');
                (parts.next() == Some(provider)).then(|| parts.next().map(str::to_string))
            })
            .collect()
    }

    /// The record `source` wrote at `(provider, path)` is no longer what its Source would
    /// make: the next read runs it again, and its value stands until a run replaces it.
    pub fn invalidate_source(&self, provider: &str, path: Option<&str>, source: &str) {
        if let Some(mut entry) = self.entries.get_mut(&make_cache_key(provider, path))
            && let Some(record) = entry.sources.get_mut(source)
        {
            record.validity = Some(super::Validity::spent());
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Live `Origin::Put` and `Origin::Persist` `:template` / `:macro` overlay leaves
    /// that contain acting calls and are neither `Approve` nor `Deny` in `trust`.
    pub fn untrusted_overlay_templates(
        &self,
        trust: Option<&crate::trust::Registry>,
    ) -> Vec<libbeachcomber::protocol::PendingTrustItem> {
        use crate::trust::{overlay_scope, sha256_hex};

        fn collect_strings(
            fields: &HashMap<String, crate::provider::Value>,
            prefix: &str,
            out: &mut Vec<(String, String)>,
        ) {
            for (k, v) in fields {
                let addr = if prefix.is_empty() {
                    k.clone()
                } else {
                    libbeachcomber::key::push(prefix, k)
                };
                match v {
                    crate::provider::Value::String(s) => out.push((addr, s.clone())),
                    crate::provider::Value::Object(map) => collect_strings(map, &addr, out),
                    _ => {}
                }
            }
        }

        let mut out = Vec::new();
        for entry_ref in self.entries.iter() {
            let key = entry_ref.key();
            let (ns, path_raw) = key.split_once('\0').unwrap_or((key.as_str(), ""));
            let Ok((provider, Some(facet))) = libbeachcomber::key::split_facet(ns) else {
                continue;
            };
            if !matches!(
                facet,
                libbeachcomber::key::Facet::Template | libbeachcomber::key::Facet::Macro
            ) {
                continue;
            }
            let path_opt = (!path_raw.is_empty()).then(|| path_raw.to_string());
            let entry = entry_ref.value();
            for (is_persist, record_opt) in [
                (false, entry.put.as_deref()),
                (true, entry.persist.as_deref()),
            ] {
                let Some(record) = record_opt else {
                    continue;
                };
                let mut leaves = Vec::new();
                collect_strings(&record.fields, "", &mut leaves);
                let scope = overlay_scope(is_persist, ns, path_opt.as_deref());
                for (leaf, text) in leaves {
                    let calls = crate::project::acting_calls(&text);
                    if calls.is_empty() {
                        continue;
                    }
                    if trust
                        .and_then(|r| r.leaf_decision(&scope, &leaf, &text))
                        .is_some()
                    {
                        continue;
                    }
                    let kind = if is_persist { "persist" } else { "put" };
                    let detail = Some(format!(
                        "comb {kind} @ {}",
                        path_opt.as_deref().unwrap_or("~")
                    ));
                    out.push(libbeachcomber::protocol::PendingTrustItem {
                        kind: kind.into(),
                        scope: scope.clone(),
                        provider: provider.to_string(),
                        leaf,
                        path: path_opt.clone(),
                        sha256: sha256_hex(text.as_bytes()),
                        text,
                        was: None,
                        calls: calls.into_iter().map(String::from).collect(),
                        detail,
                    });
                }
            }
        }
        out
    }

    /// Whether the cache holds nothing but what the daemon seeded from its
    /// own configuration (configuration-seed maps): no Source record, put or
    /// memo. Idle shutdown asks this; a seed alone does not keep a daemon up.
    pub fn holds_only_config_seeds(&self) -> bool {
        self.entries.iter().all(|entry| {
            entry.puts.is_empty()
                && entry.memos.is_empty()
                && entry.sources.is_empty()
                && entry.memo.is_none()
                && entry.put.is_none()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[allow(unused_imports)]
    use crate::cache::test_support::*;

    /// B2: Writing source "A" must not touch any fields owned by source "B"
    /// at the same (provider, path) key.
    #[test]
    fn put_source_overwrites_only_named_source() {
        let cache = Cache::new();

        // Populate two disjoint sources.
        cache.put_source(
            "git",
            Some("/repo"),
            "base",
            make_fields(&[("branch", "main"), ("sha", "abc123")]),
            &crate::provider::Schedule::default(),
            None,
        );
        cache.put_source(
            "git",
            Some("/repo"),
            "extras",
            make_fields(&[("dirty", "false")]),
            &crate::provider::Schedule::default(),
            None,
        );

        // Overwrite only "base" with new data.
        cache.put_source(
            "git",
            Some("/repo"),
            "base",
            make_fields(&[("branch", "feat/x"), ("sha", "def456")]),
            &crate::provider::Schedule::default(),
            None,
        );

        // "extras" source must be untouched.
        let extra_src = cache
            .get_source("git", Some("/repo"), "extras")
            .expect("extras source must still exist");
        assert_eq!(
            extra_src.fields.get("dirty").unwrap().as_text(),
            "false",
            "extras.dirty must be unchanged after overwriting base"
        );

        // "base" source must reflect the new values.
        let base_src = cache
            .get_source("git", Some("/repo"), "base")
            .expect("base source must exist");
        assert_eq!(
            base_src.fields.get("branch").unwrap().as_text(),
            "feat/x",
            "base.branch must be updated"
        );
        assert_eq!(
            base_src.fields.get("sha").unwrap().as_text(),
            "def456",
            "base.sha must be updated"
        );
    }

    #[test]
    fn remove_source_drops_only_named_source() {
        let cache = Cache::new();
        cache.put_source(
            "git",
            Some("/repo"),
            "refs",
            make_fields(&[("branch", "main")]),
            &crate::provider::Schedule::default(),
            None,
        );
        cache.put_source(
            "git",
            Some("/repo"),
            "diff",
            make_fields(&[("dirty", "true")]),
            &crate::provider::Schedule::default(),
            None,
        );

        cache.remove_source("git", Some("/repo"), "refs");

        // refs gone, diff intact, entry still present.
        assert!(
            cache.get_source("git", Some("/repo"), "refs").is_none(),
            "refs removed"
        );
        let (dirty, _) = cache
            .get_field("git", Some("/repo"), "dirty")
            .expect("diff.dirty survives");
        assert_eq!(dirty.as_text(), "true");
        assert!(
            cache.get_entry("git", Some("/repo")).is_some(),
            "entry survives while diff remains"
        );
    }

    #[test]
    fn remove_source_removes_entry_when_last() {
        let cache = Cache::new();
        cache.put_source(
            "git",
            Some("/repo"),
            "refs",
            make_fields(&[("branch", "main")]),
            &crate::provider::Schedule::default(),
            None,
        );

        cache.remove_source("git", Some("/repo"), "refs");

        assert!(
            cache.get_entry("git", Some("/repo")).is_none(),
            "entry removed when last source gone"
        );
    }

    #[test]
    fn remove_source_nonexistent_is_noop() {
        let cache = Cache::new();
        cache.put_source(
            "git",
            Some("/repo"),
            "refs",
            make_fields(&[("branch", "main")]),
            &crate::provider::Schedule::default(),
            None,
        );
        cache.remove_source("git", Some("/repo"), "nope");
        assert!(
            cache.get_source("git", Some("/repo"), "refs").is_some(),
            "unrelated source untouched"
        );
    }

    /// B2: `get_field` must find a field regardless of which source owns it.
    #[test]
    fn get_field_routes_through_source() {
        let cache = Cache::new();

        cache.put_source(
            "git",
            Some("/repo"),
            "base",
            make_fields(&[("branch", "main")]),
            &crate::provider::Schedule::default(),
            None,
        );
        cache.put_source(
            "git",
            Some("/repo"),
            "extras",
            make_fields(&[("dirty", "true")]),
            &crate::provider::Schedule::default(),
            None,
        );

        // "branch" lives in "base" — get_field should find it.
        let (branch, _) = cache
            .get_field("git", Some("/repo"), "branch")
            .expect("get_field must find branch");
        assert_eq!(branch.as_text(), "main");

        // "dirty" lives in "extras" — get_field should find it too.
        let (dirty, _) = cache
            .get_field("git", Some("/repo"), "dirty")
            .expect("get_field must find dirty");
        assert_eq!(dirty.as_text(), "true");

        // A field that doesn't exist in any source returns None.
        assert!(
            cache
                .get_field("git", Some("/repo"), "nonexistent")
                .is_none(),
            "get_field must return None for unknown field"
        );
    }

    /// `owner_of` names the map holding the record — including when the record
    /// sits inside an object that map holds.
    #[test]
    fn owner_of_finds_the_map_holding_a_nested_record() {
        let mut entry = CacheEntry::empty(Instant::now());
        let mut nested = HashMap::new();
        crate::provider::insert_path(&mut nested, "some.value", Value::Int(5));
        entry.put = Some(Box::new(CacheSourceEntry {
            fields: nested,
            last_refreshed: Instant::now(),
            expected_interval_secs: None,
            validity: None,
            ditty: None,
        }));
        entry.sources.insert(
            "head".into(),
            CacheSourceEntry {
                fields: make_fields(&[("branch", "main")]),
                last_refreshed: Instant::now(),
                expected_interval_secs: None,
                validity: None,
                ditty: None,
            },
        );

        assert_eq!(entry.owner_of("some.value"), Some(Origin::Put));
        assert_eq!(entry.owner_of("some"), Some(Origin::Put));
        assert_eq!(entry.owner_of("branch"), Some(Origin::source("head")));
        assert_eq!(entry.owner_of("nothing"), None);
        assert_eq!(entry.owner_of("some.nope"), None);
        // A scalar in the way owns the address below it.
        assert_eq!(entry.owner_of("branch.sub"), Some(Origin::source("head")));
    }

    /// `flatten_fields` deep-merges, so two maps contributing to the same
    /// object node both show up in a whole-entry read.
    #[test]
    fn flatten_fields_deep_merges_across_sources() {
        let mut entry = CacheEntry::empty(Instant::now());
        let mut a = HashMap::new();
        crate::provider::insert_path(&mut a, "tree.left", Value::Int(1));
        let mut b = HashMap::new();
        crate::provider::insert_path(&mut b, "tree.right", Value::Int(2));
        for (name, fields) in [("one", a), ("two", b)] {
            entry.sources.insert(
                name.into(),
                CacheSourceEntry {
                    fields,
                    last_refreshed: Instant::now(),
                    expected_interval_secs: None,
                    validity: None,
                    ditty: None,
                },
            );
        }

        let mut expected = HashMap::new();
        crate::provider::insert_path(&mut expected, "tree.left", Value::Int(1));
        crate::provider::insert_path(&mut expected, "tree.right", Value::Int(2));
        assert_eq!(entry.flatten_fields(), expected);
    }

    #[test]
    fn resolve_decay_prefers_the_provider_prototype() {
        let cache = Cache::new();
        assert_eq!(
            cache.resolve_decay(
                "git",
                &crate::query::Dir::Global,
                &crate::query::Home::default()
            ),
            crate::scheduler::lifecycle::DEFAULT_DECAY
        );
        cache
            .write_static(
                "*:cache",
                None,
                &crate::cache::Origin::Config("00-comb.toml".into()),
                "_.decay",
                Value::Int(6),
                None,
            )
            .unwrap();
        assert_eq!(
            cache.resolve_decay(
                "git",
                &crate::query::Dir::Global,
                &crate::query::Home::default()
            ),
            6,
            "the star prototype"
        );
        cache
            .write_static(
                "git:cache",
                None,
                &crate::cache::Origin::Put,
                "_.decay",
                Value::Int(2),
                None,
            )
            .unwrap();
        assert_eq!(
            cache.resolve_decay(
                "git",
                &crate::query::Dir::Global,
                &crate::query::Home::default()
            ),
            2,
            "the provider's own"
        );
        assert_eq!(
            cache.resolve_decay(
                "mise",
                &crate::query::Dir::Global,
                &crate::query::Home::default()
            ),
            6
        );
    }

    #[test]
    fn resolve_decay_follows_the_directory_chain_nearest_first() {
        let cache = Cache::new();
        let put = |ns: &str, at: Option<&str>, n: i64| {
            cache
                .write_static(
                    ns,
                    at,
                    &crate::cache::Origin::Put,
                    "_.decay",
                    Value::Int(n),
                    None,
                )
                .unwrap();
        };
        put("*:cache", None, 3);
        put("git:cache", Some("/w/proj"), 6);
        assert_eq!(
            cache.resolve_decay(
                "git",
                &crate::query::Dir::At("/w/proj".into()),
                &crate::query::Home::default()
            ),
            6
        );
        assert_eq!(
            cache.resolve_decay(
                "git",
                &crate::query::Dir::At("/w/proj/sub".into()),
                &crate::query::Home::default()
            ),
            6
        );
        assert_eq!(
            cache.resolve_decay(
                "git",
                &crate::query::Dir::At("/w/other".into()),
                &crate::query::Home::default()
            ),
            3
        );
        assert_eq!(
            cache.resolve_decay(
                "git",
                &crate::query::Dir::Global,
                &crate::query::Home::default()
            ),
            3
        );
        assert_eq!(
            cache.resolve_decay(
                "mise",
                &crate::query::Dir::At("/w/proj/sub".into()),
                &crate::query::Home::default()
            ),
            3
        );

        put("*:cache", Some("/w/proj/sub"), 5);
        assert_eq!(
            cache.resolve_decay(
                "git",
                &crate::query::Dir::At("/w/proj/sub/x".into()),
                &crate::query::Home::default()
            ),
            5,
            "a nearer star beats a farther provider prototype"
        );
        put("git:cache", Some("/w/proj/sub"), 2);
        assert_eq!(
            cache.resolve_decay(
                "git",
                &crate::query::Dir::At("/w/proj/sub".into()),
                &crate::query::Home::default()
            ),
            2
        );
    }

    /// A memo's stats are its own entry's: never an ancestor memo's.
    #[test]
    fn memo_stats_are_the_entrys_own() {
        let cache = Cache::new();
        let series = |path: Option<&str>| {
            let s = Arc::new(crate::stats::Series {
                id: crate::stats::SeriesId {
                    layer: "memo:stats",
                    key: "p.f".into(),
                    path: path.map(Arc::from),
                    source_name: "".into(),
                },
                stats: crate::stats::Stats::new(),
            });
            cache
                .memo_stats
                .insert((make_cache_key("p", path), "f".into()), Arc::clone(&s));
            s
        };
        assert!(cache.memo_stats("p", Some("/a/b"), "f").is_none());
        let global = series(None);
        let a = series(Some("/a"));
        let at = |path| cache.memo_stats("p", path, "f").map(|s| s.id.path.clone());
        assert_eq!(at(Some("/a")), Some(a.id.path.clone()));
        assert_eq!(at(None), Some(global.id.path.clone()));
        assert_eq!(
            at(Some("/a/b")),
            None,
            "the memo at /a/b has none of its own"
        );
        assert_eq!(at(Some("/x")), None);
        assert!(cache.memo_stats("p", Some("/a"), "g").is_none());
    }
}

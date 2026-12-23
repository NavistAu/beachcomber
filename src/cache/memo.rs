//! Memos: a template leaf's stored `| cache()` value, its stamp and its keys.

use super::*;
use crate::provider::Value;
use std::collections::HashMap;
use tokio::time::Instant;

struct DroppedMemos {
    gone: Vec<String>,
    old_memos: Vec<(String, Option<Value>)>,
    old_caches: Vec<(String, Option<Value>)>,
}

/// What a `memo` op stores for one template leaf.
#[derive(Debug, Clone, PartialEq)]
pub struct MemoWrite {
    /// The leaf's value; `None` for a leaf that rendered nothing.
    pub data: Option<Value>,
    /// The client's hash of the leaf's inputs, 16 lowercase hex digits.
    pub hash: String,
    /// The absolute paths whose change invalidates it.
    pub watch: Vec<String>,
    /// How long it is valid for, in seconds.
    pub ttl_secs: Option<u64>,
    /// The lines the leaf's render raised.
    pub log: Vec<libbeachcomber::protocol::LogLine>,
}

/// Maximum alternate hashes retained beside the primary memo per leaf (8 total).
/// Default number of alternate hashes kept per memo leaf (`memo.lru`).
pub const DEFAULT_MEMO_LRU: usize = 7;

/// Hard upper bound for `[daemon.providers.<p>.cache._] memo.lru`.
pub const MAX_MEMO_LRU: usize = 64;

/// A template leaf's memo as a read finds it ([`Cache::memo_record`]): the
/// nearest one up the chain from the directory read.
#[derive(Debug, Clone, PartialEq)]
pub struct MemoRecord {
    /// The value; `None` for a memo of absence.
    pub data: Option<Value>,
    /// The keys stored for it: `hash` until an invalidation drops it, and
    /// `watch`, `poll` and `decay` as its write gave them.
    pub keys: HashMap<String, Value>,
    pub age_ms: u128,
    pub stale: bool,
    /// The directory it is stored at; `None` for the global entry.
    pub entry: Option<String>,
    /// Alternate recent hashes kept for this leaf at the same directory.
    pub alts: Vec<MemoRecord>,
}

/// Where a memo's lines are kept among its stored keys: sent in a memo half
/// to a read that asks for its log, and not part of its `:cache` answer.
const LOG_KEY: &str = "log";

impl MemoRecord {
    /// The stored hash, while an invalidation has not dropped it.
    pub fn hash(&self) -> Option<&str> {
        match self.keys.get("hash") {
            Some(Value::String(hash)) => Some(hash),
            _ => None,
        }
    }

    /// Whether a reader whose hash matches may take it: it has its hash and
    /// is within its lifetime.
    pub fn is_live(&self) -> bool {
        self.hash().is_some() && !self.stale
    }

    /// The memo as a `get`'s memo half carries it: `hash` (while it has
    /// one), `stale`, `age_ms` and `data` (absent for a memo of absence);
    /// with `log`, the lines its render raised (absent when none).
    pub fn half(&self, log: bool) -> serde_json::Value {
        let mut half = serde_json::Map::new();
        if let Some(hash) = self.hash() {
            half.insert("hash".into(), hash.into());
        }
        half.insert("stale".into(), self.stale.into());
        half.insert("age_ms".into(), (self.age_ms as u64).into());
        if let Some(data) = self
            .data
            .as_ref()
            .and_then(|d| serde_json::to_value(d).ok())
        {
            half.insert("data".into(), data);
        }
        if log
            && let Some(lines) = self
                .keys
                .get(LOG_KEY)
                .and_then(|l| serde_json::to_value(l).ok())
        {
            half.insert(LOG_KEY.into(), lines);
        }
        if !self.alts.is_empty() {
            let lru: Vec<serde_json::Value> = self.alts.iter().map(|a| a.half(log)).collect();
            half.insert("lru".into(), serde_json::Value::Array(lru));
        }
        half.into()
    }

    /// The memo as `<p>:cache.<field>` answers for it: `source` `memo`, its
    /// `age_ms`, and its stored keys.
    pub fn cache_answer(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut answer = serde_json::Map::new();
        answer.insert("age_ms".into(), (self.age_ms as u64).into());
        answer.insert("source".into(), Origin::Memo.presented_label().into());
        for (key, v) in self.keys.iter().filter(|(k, _)| *k != LOG_KEY) {
            if let Ok(v) = serde_json::to_value(v) {
                answer.insert(key.clone(), v);
            }
        }
        answer
    }
}

impl Cache {
    /// Store `memo` as the memo of `provider`'s template leaf `field` (a
    /// canonical address) for a reader at `path`: its value, when it has one,
    /// in `<provider>:memo`, the address's stamp beside it, and its stored
    /// keys (`hash`, `watch`, and with a ttl `poll` and `decay` 1) in
    /// `<provider>:cache`. Whatever memo stood at that address there goes
    /// first, and so does any at an address above or below it: memos sit at
    /// template leaves, and one leaf's address never holds another's. One
    /// notification, at `path`.
    ///
    /// Invalidates nothing: the value is what the template made of the data
    /// as it is.
    pub fn write_memo(&self, provider: &str, path: Option<&str>, field: &str, memo: MemoWrite) {
        let now = Instant::now();
        let new_hash = memo.hash.clone();
        let mut keys = HashMap::from([("hash".to_string(), Value::String(memo.hash))]);
        if let Some(ttl_secs) = memo.ttl_secs {
            keys.insert("poll".to_string(), poll_key(ttl_secs, 0));
            keys.insert("decay".to_string(), Value::Int(1));
        }
        if !memo.log.is_empty() {
            // Off the socket: kept within a log's bounds whatever was sent.
            let mut log = Vec::new();
            libbeachcomber::library::log::merge(&mut log, memo.log);
            if let Some(log) = serde_json::to_value(log)
                .ok()
                .and_then(|l| Value::from_json(&l))
            {
                keys.insert(LOG_KEY.to_string(), log);
            }
        }
        if !memo.watch.is_empty() {
            keys.insert(
                "watch".to_string(),
                Value::Array(memo.watch.into_iter().map(Value::String).collect()),
            );
        }
        // Held until the memo is stored, so an eviction at this directory
        // (`evict_memo`) cannot see it empty and unlist it in between.
        let mut listed = self.memo_paths.entry(provider.to_string()).or_default();
        listed.insert(path.map(str::to_string));

        // Preserve previous distinct hashes at this exact leaf as alternates
        // so alternating environments (`$KUBECONFIG`, `$AWS_PROFILE`) don't
        // thrash a single slot.
        let preserved_alts = self.capture_alt_memos(provider, path, field, &new_hash);

        let mut budget = self.diff_budget();
        let dropped = self.drop_memos_capturing(
            provider,
            path,
            |address| overlaps(address, field),
            budget.is_some(),
        );
        // A memo this one displaces takes its stats; this address keeps its own.
        if dropped.gone.iter().any(|a| a != field) {
            let key = make_cache_key(provider, path);
            for address in dropped.gone.into_iter().filter(|a| a != field) {
                self.memo_stats.remove(&(key.clone(), address));
            }
        }
        if let Some(ref mut b) = budget {
            let memo_facet = Facet::Memo.canonical_name();
            let memo_source = Origin::Memo.presented_label();
            let mut old_at_field = None;
            for (addr, old_v) in &dropped.old_memos {
                if addr == field {
                    old_at_field = old_v.as_ref();
                } else if old_v.is_some() {
                    diff::diff_at_into(
                        addr,
                        old_v.as_ref(),
                        None,
                        memo_facet,
                        Some(&memo_source),
                        b,
                    );
                }
            }
            diff::diff_at_into(
                field,
                old_at_field,
                memo.data.as_ref(),
                memo_facet,
                Some(&memo_source),
                b,
            );
        }
        {
            let mut entry = self
                .entries
                .entry(make_cache_key(&facet_of(provider, Facet::Memo), path))
                .or_insert_with(|| CacheEntry::empty(now));
            entry.memos.insert(
                field.to_string(),
                PutStamp {
                    written: now,
                    interval_secs: memo.ttl_secs,
                    forced_stale: false,
                },
            );
            if !preserved_alts.is_empty() {
                entry.alt_memos.insert(field.to_string(), preserved_alts);
            }
            if let Some(value) = memo.data {
                let src = entry
                    .memo
                    .get_or_insert_with(|| Box::new(CacheSourceEntry::static_at(now)));
                crate::provider::insert_path(&mut src.fields, field, value);
                src.last_refreshed = now;
            }
        }
        let new_keys = Value::Object(keys);
        if let Some(ref mut b) = budget {
            let cache_facet = Facet::Cache.canonical_name();
            let memo_source = Origin::Memo.presented_label();
            let mut old_keys_at_field = None;
            for (addr, old_k) in &dropped.old_caches {
                if addr == field {
                    old_keys_at_field = old_k.as_ref();
                } else if old_k.is_some() {
                    diff::diff_at_into(
                        addr,
                        old_k.as_ref(),
                        None,
                        cache_facet,
                        Some(&memo_source),
                        b,
                    );
                }
            }
            diff::diff_at_into(
                field,
                old_keys_at_field,
                Some(&new_keys),
                cache_facet,
                Some(&memo_source),
                b,
            );
        }
        {
            let mut entry = self
                .entries
                .entry(make_cache_key(&facet_of(provider, Facet::Cache), path))
                .or_insert_with(|| CacheEntry::empty(now));
            let src = entry
                .memo
                .get_or_insert_with(|| Box::new(CacheSourceEntry::static_at(now)));
            crate::provider::insert_path(&mut src.fields, field, new_keys);
            src.last_refreshed = now;
        }
        if let Some(ref watchers) = self.watchers {
            let changes = budget.map(diff::DiffBudget::finish).unwrap_or_default();
            watchers.record_write(provider, path, changes);
        }
        drop(listed);
        if let Some(ref watchers) = self.watchers {
            watchers.wake_write(provider, path);
        }
    }

    /// Evict the memo of `provider`'s template leaf `field` at `path` at the
    /// end of its lifecycle: its value, its stamp and its stored keys go, and
    /// the namespace is notified at `path`; a memo at any other address
    /// stays. A directory left holding no memo of `provider` is no longer
    /// listed for it. Whether there was one.
    pub fn evict_memo(&self, provider: &str, path: Option<&str>, field: &str) -> bool {
        let mut budget = self.diff_budget();
        let evicted = {
            // Under the provider's listing, as `write_memo` stores under it.
            let listed = self.memo_paths.entry(provider.to_string());
            let dropped = self.drop_memos_capturing(
                provider,
                path,
                |address| address == field,
                budget.is_some(),
            );
            let evicted = !dropped.gone.is_empty();
            self.memo_stats
                .remove(&(make_cache_key(provider, path), field.to_string()));
            if let dashmap::Entry::Occupied(mut listed) = listed
                && !self
                    .entries
                    .contains_key(&make_cache_key(&facet_of(provider, Facet::Memo), path))
            {
                listed.get_mut().remove(&path.map(str::to_string));
                if listed.get().is_empty() {
                    listed.remove();
                }
            }
            if evicted && let Some(ref mut b) = budget {
                let memo_facet = Facet::Memo.canonical_name();
                let cache_facet = Facet::Cache.canonical_name();
                let memo_source = Origin::Memo.presented_label();
                for (addr, old_v) in &dropped.old_memos {
                    if old_v.is_some() {
                        diff::diff_at_into(
                            addr,
                            old_v.as_ref(),
                            None,
                            memo_facet,
                            Some(&memo_source),
                            b,
                        );
                    }
                }
                for (addr, old_k) in &dropped.old_caches {
                    if old_k.is_some() {
                        diff::diff_at_into(
                            addr,
                            old_k.as_ref(),
                            None,
                            cache_facet,
                            Some(&memo_source),
                            b,
                        );
                    }
                }
            }
            if evicted && let Some(ref watchers) = self.watchers {
                let changes = budget.map(diff::DiffBudget::finish).unwrap_or_default();
                watchers.record_write(provider, path, changes);
            }
            evicted
        };
        if evicted && let Some(ref watchers) = self.watchers {
            watchers.wake_write(provider, path);
        }
        evicted
    }

    /// Remove every memo of `provider` at `path` whose address `which` names
    /// — its stamp, its value and its stored keys — and return their
    /// addresses plus optional old values/keys for diffing. Each entry is held
    /// on its own; an entry left holding nothing goes.
    fn drop_memos_capturing(
        &self,
        provider: &str,
        path: Option<&str>,
        which: impl Fn(&str) -> bool,
        capture: bool,
    ) -> DroppedMemos {
        let mut gone: Vec<String> = Vec::new();
        let mut old_memos: Vec<(String, Option<Value>)> = Vec::new();
        let mut old_caches: Vec<(String, Option<Value>)> = Vec::new();
        if let dashmap::Entry::Occupied(mut occupied) = self
            .entries
            .entry(make_cache_key(&facet_of(provider, Facet::Memo), path))
        {
            let entry = occupied.get_mut();
            gone = entry.memos.keys().filter(|a| which(a)).cloned().collect();
            for address in &gone {
                entry.memos.remove(address);
                entry.alt_memos.remove(address);
            }
            if let Some(src) = entry.memo.as_mut() {
                for address in &gone {
                    let removed = crate::provider::remove_path(&mut src.fields, address);
                    if capture {
                        old_memos.push((address.clone(), removed));
                    }
                }
                if src.fields.is_empty() {
                    entry.memo = None;
                }
            }
            if entry.holds_no_map() && entry.memos.is_empty() {
                occupied.remove();
            }
        }
        if gone.is_empty() {
            return DroppedMemos {
                gone,
                old_memos,
                old_caches,
            };
        }
        if let dashmap::Entry::Occupied(mut occupied) = self
            .entries
            .entry(make_cache_key(&facet_of(provider, Facet::Cache), path))
        {
            let entry = occupied.get_mut();
            if let Some(src) = entry.memo.as_mut() {
                for address in &gone {
                    let removed = crate::provider::remove_path(&mut src.fields, address);
                    if capture {
                        old_caches.push((address.clone(), removed));
                    }
                }
                if src.fields.is_empty() {
                    entry.memo = None;
                }
            }
            if entry.holds_no_map() {
                occupied.remove();
            }
        }
        DroppedMemos {
            gone,
            old_memos,
            old_caches,
        }
    }

    /// Whether `provider` has ever been given a memo: when not, a read has
    /// no memo half to look for.
    pub fn has_memos(&self, provider: &str) -> bool {
        self.memo_paths.contains_key(provider)
    }

    /// The memo of `provider`'s template leaf `tail` (a canonical address) a
    /// read from `chain_from` finds: up its directory chain, nearest first,
    /// The memo record stored at the exact directory `at` (or global when `None`)
    /// for `provider`'s template leaf `tail`, if any.
    pub fn memo_record_at(
        &self,
        provider: &str,
        at: Option<&str>,
        tail: &str,
    ) -> Option<MemoRecord> {
        if !self.has_memos(provider) {
            return None;
        }
        let memo_facet = facet_of(provider, Facet::Memo);
        let (stamp, data, raw_alts) = {
            let entry = self.entries.get(&make_cache_key(&memo_facet, at))?;
            let stamp = entry.memos.get(tail)?;
            let data = entry
                .memo
                .as_ref()
                .and_then(|src| crate::provider::lookup_path(&src.fields, tail))
                .cloned();
            let raw_alts = entry.alt_memos.get(tail).cloned().unwrap_or_default();
            (stamp.clone(), data, raw_alts)
        };
        let keys = self
            .entries
            .get(&make_cache_key(&facet_of(provider, Facet::Cache), at))
            .and_then(|entry| {
                match crate::provider::lookup_path(&entry.memo.as_ref()?.fields, tail)? {
                    Value::Object(keys) => Some(keys.clone()),
                    _ => None,
                }
            })
            .unwrap_or_default();
        let entry_addr = at.map(str::to_string);
        let alts = raw_alts
            .into_iter()
            .map(|alt| MemoRecord {
                data: alt.data,
                keys: alt.keys,
                age_ms: alt.stamp.age_ms(),
                stale: alt.stamp.is_stale(),
                entry: entry_addr.clone(),
                alts: Vec::new(),
            })
            .collect();
        Some(MemoRecord {
            data,
            keys,
            age_ms: stamp.age_ms(),
            stale: stamp.is_stale(),
            entry: entry_addr,
            alts,
        })
    }

    /// the first directory holding a memo record at `tail` deciding. `None`
    /// when there is none — and at once for a provider never given a memo.
    pub fn memo_record(
        &self,
        provider: &str,
        chain_from: &crate::query::Dir,
        home: &crate::query::Home,
        tail: &str,
    ) -> Option<MemoRecord> {
        if !self.has_memos(provider) {
            return None;
        }
        for link in chain_from.chain(home) {
            if let Some(record) = self.memo_record_at(provider, link.address(), tail) {
                return Some(record);
            }
        }
        None
    }

    /// Snapshot the current primary memo (if its hash differs from `new_hash`
    /// and wasn't invalidated) plus existing alternates at `(provider, path,
    /// field)` into a bounded LRU list.
    fn capture_alt_memos(
        &self,
        provider: &str,
        path: Option<&str>,
        field: &str,
        new_hash: &str,
    ) -> Vec<AltMemo> {
        let memo_facet = facet_of(provider, Facet::Memo);
        let Some((prev_stamp, prev_data, mut alts)) = self
            .entries
            .get(&make_cache_key(&memo_facet, path))
            .and_then(|entry| {
                let stamp = entry.memos.get(field)?.clone();
                let data = entry
                    .memo
                    .as_ref()
                    .and_then(|src| crate::provider::lookup_path(&src.fields, field))
                    .cloned();
                let alts = entry.alt_memos.get(field).cloned().unwrap_or_default();
                Some((stamp, data, alts))
            })
        else {
            return Vec::new();
        };
        // Remove any prior alt matching the hash being written now.
        alts.retain(|a| {
            a.keys.get("hash").and_then(|v| match v {
                Value::String(s) => Some(s.as_str()),
                _ => None,
            }) != Some(new_hash)
        });
        let prev_keys = self
            .entries
            .get(&make_cache_key(&facet_of(provider, Facet::Cache), path))
            .and_then(|entry| {
                match crate::provider::lookup_path(&entry.memo.as_ref()?.fields, field)? {
                    Value::Object(keys) => Some(keys.clone()),
                    _ => None,
                }
            })
            .unwrap_or_default();
        let prev_hash = prev_keys.get("hash").and_then(|v| match v {
            Value::String(s) => Some(s.as_str()),
            _ => None,
        });
        if let Some(h) = prev_hash
            && h != new_hash
            && !prev_stamp.is_stale()
        {
            alts.insert(
                0,
                AltMemo {
                    data: prev_data,
                    stamp: prev_stamp,
                    keys: prev_keys,
                },
            );
        }
        let max_lru = self.resolve_memo_lru(
            provider,
            &crate::query::Dir::keyed(path),
            &crate::query::Home::from_env(),
        );
        if max_lru == 0 {
            return Vec::new();
        }
        alts.truncate(max_lru);
        alts
    }

    /// Mark `provider`'s memo at `field` at `path` stale (e.g., hydrated past
    /// its TTL or with a watched file modified while the daemon was down).
    /// Returns whether a memo existed at that address.
    pub fn mark_memo_stale(&self, provider: &str, path: Option<&str>, field: &str) -> bool {
        self.entries
            .get_mut(&make_cache_key(&facet_of(provider, Facet::Memo), path))
            .is_some_and(|mut entry| {
                if let Some(stamp) = entry.memos.get_mut(field) {
                    stamp.forced_stale = true;
                    true
                } else {
                    false
                }
            })
    }

    /// Drop the hash of `provider`'s memo at `field` at `path`, keeping the
    /// rest of its record and its value: a reader then misses it, and the
    /// next render writes a new one. Notifies the namespace at `path` when a
    /// hash went. Whether one did.
    pub fn drop_memo_hash(&self, provider: &str, path: Option<&str>, field: &str) -> bool {
        let mut budget = self.diff_budget();
        // Serialize with `write_memo` / `evict_memo` via `memo_paths -> entries -> EventHub`.
        let listed = self.memo_paths.get(provider);
        let dropped = if let Some(mut entry) = self
            .entries
            .get_mut(&make_cache_key(&facet_of(provider, Facet::Cache), path))
        {
            let removed_hash = entry.memo.as_mut().and_then(|src| {
                match crate::provider::lookup_path_mut(&mut src.fields, field) {
                    Some(Value::Object(keys)) => keys.remove("hash"),
                    _ => None,
                }
            });
            if let Some(old_hash) = removed_hash {
                if let Some(b) = &mut budget {
                    let hash_path = libbeachcomber::key::push(field, "hash");
                    let memo_source = Origin::Memo.presented_label();
                    diff::diff_at_into(
                        &hash_path,
                        Some(&old_hash),
                        None,
                        Facet::Cache.canonical_name(),
                        Some(&memo_source),
                        b,
                    );
                }
                if let Some(ref watchers) = self.watchers {
                    let changes = budget.map(diff::DiffBudget::finish).unwrap_or_default();
                    watchers.record_write(provider, path, changes);
                }
                true
            } else {
                false
            }
        } else {
            false
        };
        if let Some(mut entry) = self
            .entries
            .get_mut(&make_cache_key(&facet_of(provider, Facet::Memo), path))
        {
            entry.alt_memos.remove(field);
        }
        drop(listed);
        if dropped && let Some(ref watchers) = self.watchers {
            watchers.wake_write(provider, path);
        }
        dropped
    }

    /// Drop the hash of every memo of `provider` whose address overlaps
    /// `node` (`""`: every one), at every directory: an invalidation of the
    /// field, which every reader below any of them shares. Whether any such
    /// memo exists, hash or not.
    pub fn drop_memo_hashes_under(&self, provider: &str, node: &str) -> bool {
        let Some(paths) = self
            .memo_paths
            .get(provider)
            .map(|paths| paths.iter().cloned().collect::<Vec<_>>())
        else {
            return false;
        };
        let memo_facet = facet_of(provider, Facet::Memo);
        let mut found = false;
        for path in paths {
            let addresses: Vec<String> = match self
                .entries
                .get(&make_cache_key(&memo_facet, path.as_deref()))
            {
                Some(entry) => entry
                    .memos
                    .keys()
                    .filter(|a| overlaps(a, node))
                    .cloned()
                    .collect(),
                None => continue,
            };
            found |= !addresses.is_empty();
            for address in addresses {
                self.drop_memo_hash(provider, path.as_deref(), &address);
            }
        }
        found
    }

    /// A write at `node` of `namespace` (a provider's data, or its
    /// `:template`) invalidates the memos whose leaves it overlaps: their
    /// hashes go. A write to any other facet moves no memo.
    pub(super) fn memos_follow_write(&self, namespace: &str, node: &str) {
        use libbeachcomber::key::Facet;
        if let Ok((base, None | Some(Facet::Template))) =
            libbeachcomber::key::split_facet(namespace)
        {
            self.drop_memo_hashes_under(base, node);
        }
    }
}

/// Stable 16-hex-digit digest of `path`'s current filesystem stamp
/// (`libbeachcomber::fs::stamp`), stored alongside persisted `:eval:memo`
/// entries so startup hydration can detect watched files modified or deleted
/// while the daemon was down.
pub fn watch_stamp_hex(path: &str) -> String {
    let mut h = libbeachcomber::validity::Hasher::default();
    h.part(&libbeachcomber::fs::stamp(std::path::Path::new(path)).encode());
    libbeachcomber::validity::hex(h.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[allow(unused_imports)]
    use crate::cache::test_support::*;
    use crate::watcher_registry::WatcherRegistry;
    use std::sync::Arc;

    fn memo(hash: &str, data: Option<Value>, ttl_secs: Option<u64>) -> MemoWrite {
        MemoWrite {
            data,
            hash: hash.to_string(),
            watch: Vec::new(),
            ttl_secs,
            log: Vec::new(),
        }
    }

    const H1: &str = "9c6001d328a94690";

    const H2: &str = "0123456789abcdef";

    #[test]
    fn a_memo_is_a_value_a_stamp_and_its_keys() {
        let cache = Cache::new();
        cache.write_memo(
            "k",
            None,
            "context",
            MemoWrite {
                watch: vec!["/h/.kube/config".into()],
                ..memo(H1, Some(Value::String("prod".into())), Some(600))
            },
        );
        let record = cache
            .memo_record(
                "k",
                &crate::query::Dir::Global,
                &crate::query::Home::default(),
                "context",
            )
            .expect("a record");
        assert_eq!(record.data, Some(Value::String("prod".into())));
        assert_eq!(record.hash(), Some(H1));
        assert!(record.is_live());
        assert_eq!(record.entry, None);
        assert_eq!(
            record.keys["poll"],
            poll_key(600, 0),
            "a ttl is a poll of count 0"
        );
        assert_eq!(record.keys["decay"], Value::Int(1));
        assert_eq!(
            record.keys["watch"],
            Value::Array(vec![Value::String("/h/.kube/config".into())])
        );
        assert!(
            cache
                .memo_record(
                    "k",
                    &crate::query::Dir::Global,
                    &crate::query::Home::default(),
                    "namespace"
                )
                .is_none()
        );
        assert!(
            cache
                .memo_record(
                    "other",
                    &crate::query::Dir::Global,
                    &crate::query::Home::default(),
                    "context"
                )
                .is_none()
        );
    }

    #[test]
    fn a_memo_of_absence_is_a_record_with_no_value() {
        let cache = Cache::new();
        cache.write_memo("k", None, "context", memo(H1, None, None));
        let record = cache
            .memo_record(
                "k",
                &crate::query::Dir::Global,
                &crate::query::Home::default(),
                "context",
            )
            .expect("a record");
        assert_eq!(record.data, None);
        assert_eq!(record.hash(), Some(H1));
        assert_eq!(
            record.half(false),
            serde_json::json!({"hash": H1, "stale": false, "age_ms": record.age_ms as u64}),
            "no data, never null"
        );
        // Nothing in `<p>:memo` holds a value for it.
        let entry = cache.get_entry("k:memo", None).expect("the stamp's entry");
        assert!(entry.holds_no_map());
        assert!(entry.memos.contains_key("context"));
    }

    #[test]
    fn a_memo_is_found_up_the_chain_nearest_first() {
        let cache = Cache::new();
        cache.write_memo("k", Some("/m/a"), "f", memo(H1, Some(Value::Int(1)), None));
        let record = cache
            .memo_record(
                "k",
                &crate::query::Dir::At("/m/a/b".into()),
                &crate::query::Home::default(),
                "f",
            )
            .unwrap();
        assert_eq!(
            (record.entry.as_deref(), record.data),
            (Some("/m/a"), Some(Value::Int(1)))
        );
        assert!(
            cache
                .memo_record(
                    "k",
                    &crate::query::Dir::At("/m".into()),
                    &crate::query::Home::default(),
                    "f"
                )
                .is_none()
        );
        cache.write_memo(
            "k",
            Some("/m/a/b"),
            "f",
            memo(H2, Some(Value::Int(2)), None),
        );
        let record = cache
            .memo_record(
                "k",
                &crate::query::Dir::At("/m/a/b".into()),
                &crate::query::Home::default(),
                "f",
            )
            .unwrap();
        assert_eq!(
            (record.hash(), record.data.clone()),
            (Some(H2), Some(Value::Int(2)))
        );
    }

    #[test]
    fn a_memo_write_replaces_every_memo_it_overlaps_there() {
        let cache = Cache::new();
        cache.write_memo("k", None, "g.x", memo(H1, Some(Value::Int(1)), Some(5)));
        cache.write_memo("k", None, "g.y", memo(H1, Some(Value::Int(2)), None));
        cache.write_memo("k", None, "h", memo(H1, Some(Value::Int(3)), None));
        cache.write_memo("k", None, "g", memo(H2, None, None));
        assert!(
            cache
                .memo_record(
                    "k",
                    &crate::query::Dir::Global,
                    &crate::query::Home::default(),
                    "g.x"
                )
                .is_none()
        );
        assert!(
            cache
                .memo_record(
                    "k",
                    &crate::query::Dir::Global,
                    &crate::query::Home::default(),
                    "g.y"
                )
                .is_none()
        );
        let g = cache
            .memo_record(
                "k",
                &crate::query::Dir::Global,
                &crate::query::Home::default(),
                "g",
            )
            .unwrap();
        assert_eq!((g.hash(), g.data.clone()), (Some(H2), None));
        assert!(
            !g.keys.contains_key("poll"),
            "the old memo's keys went with it"
        );
        assert_eq!(
            cache
                .memo_record(
                    "k",
                    &crate::query::Dir::Global,
                    &crate::query::Home::default(),
                    "h"
                )
                .unwrap()
                .data,
            Some(Value::Int(3)),
            "a sibling stays"
        );
        // And the other way: one below replaces the one above.
        cache.write_memo("k", None, "g.z", memo(H1, Some(Value::Int(4)), None));
        assert!(
            cache
                .memo_record(
                    "k",
                    &crate::query::Dir::Global,
                    &crate::query::Home::default(),
                    "g"
                )
                .is_none()
        );
        assert_eq!(
            cache
                .memo_record(
                    "k",
                    &crate::query::Dir::Global,
                    &crate::query::Home::default(),
                    "g.z"
                )
                .unwrap()
                .data,
            Some(Value::Int(4))
        );
    }

    /// A memo's render stats go with it when it is evicted, and stay when
    /// its value is replaced.
    #[test]
    fn evicting_a_memo_drops_its_render_stats() {
        let cache = Cache::new();
        let settings = Arc::new(crate::stats::StatsSettings::default());
        let ms = std::time::Duration::from_millis(5);
        cache.write_memo("k", None, "f", memo(H1, Some(Value::Int(1)), None));
        cache.record_memo_render("k", None, "f", ms, &settings);
        cache.write_memo("k", None, "f", memo(H2, Some(Value::Int(2)), None));
        cache.record_memo_render("k", None, "f", ms, &settings);
        let series = cache.memo_stats("k", None, "f").expect("timed");
        assert_eq!(series.id.key.as_ref(), "k.f");
        assert_eq!(series.id.layer, "memo:stats");
        assert_eq!(series.stats.row().map(|r| r.run_ms), Some(5));
        assert!(cache.evict_memo("k", None, "f"));
        assert!(cache.memo_stats("k", None, "f").is_none());
    }

    /// A write over a parent or child memo drops the stats of the memos it
    /// displaces, and keeps its own address's and an unrelated one's.
    #[test]
    fn a_write_drops_the_stats_of_the_memos_it_replaces() {
        let cache = Cache::new();
        let settings = Arc::new(crate::stats::StatsSettings::default());
        let ms = std::time::Duration::from_millis(5);
        for f in ["g.x", "g.y", "h"] {
            cache.write_memo("k", None, f, memo(H1, Some(Value::Int(1)), None));
            cache.record_memo_render("k", None, f, ms, &settings);
        }
        cache.write_memo("k", None, "g", memo(H1, Some(Value::Int(2)), None));
        cache.record_memo_render("k", None, "g", ms, &settings);
        cache.write_memo("k", None, "g", memo(H2, Some(Value::Int(3)), None));
        assert!(cache.memo_stats("k", None, "g.x").is_none());
        assert!(cache.memo_stats("k", None, "g.y").is_none());
        assert!(cache.memo_stats("k", None, "g").is_some(), "its own stays");
        assert!(cache.memo_stats("k", None, "h").is_some());
    }

    /// An evicted memo takes its value, its stamp and its keys and wakes the
    /// namespace there; a memo at another address, or the same address at
    /// another directory, stays. The last memo of a directory unlists it, and
    /// the provider's last its listing.
    #[test]
    fn evicting_a_memo_removes_that_address_only() {
        let watchers = Arc::new(WatcherRegistry::new());
        let cache = Cache::with_watchers(watchers.clone());
        cache.write_memo("k", None, "f", memo(H1, Some(Value::Int(1)), Some(60)));
        cache.write_memo("k", None, "g", memo(H1, None, None));
        cache.write_memo("k", Some("/m"), "f", memo(H2, Some(Value::Int(2)), None));
        let mut woken = watchers.subscribe("k", None);

        assert!(cache.evict_memo("k", None, "f"));
        assert!(woken.try_recv().is_ok(), "the namespace was notified");
        assert!(!cache.evict_memo("k", None, "f"), "only once");
        assert!(woken.try_recv().is_err(), "nothing went the second time");
        assert!(
            cache
                .memo_record(
                    "k",
                    &crate::query::Dir::Global,
                    &crate::query::Home::default(),
                    "f"
                )
                .is_none()
        );
        assert!(
            cache
                .stored_keys("k", None, &crate::cache::Origin::Memo, "f")
                .is_none()
        );
        assert!(
            cache
                .stored_keys("k", None, &crate::cache::Origin::Memo, "g")
                .is_some()
        );
        assert!(
            cache
                .memo_record(
                    "k",
                    &crate::query::Dir::Global,
                    &crate::query::Home::default(),
                    "g"
                )
                .is_some()
        );
        assert_eq!(
            cache
                .memo_record(
                    "k",
                    &crate::query::Dir::At("/m".into()),
                    &crate::query::Home::default(),
                    "f"
                )
                .unwrap()
                .data,
            Some(Value::Int(2))
        );

        cache.evict_memo("k", None, "g");
        assert!(cache.get_entry("k:memo", None).is_none());
        assert!(cache.get_entry("k:cache", None).is_none());
        assert!(cache.has_memos("k"), "/m holds one still");
        cache.evict_memo("k", Some("/m"), "f");
        assert!(!cache.has_memos("k"), "none left anywhere");
    }

    #[test]
    fn a_dropped_hash_leaves_the_record_and_its_value() {
        let cache = Cache::new();
        cache.write_memo("k", None, "f", memo(H1, Some(Value::Int(1)), Some(60)));
        assert!(cache.drop_memo_hash("k", None, "f"));
        assert!(!cache.drop_memo_hash("k", None, "f"), "only once");
        let record = cache
            .memo_record(
                "k",
                &crate::query::Dir::Global,
                &crate::query::Home::default(),
                "f",
            )
            .unwrap();
        assert_eq!(record.hash(), None);
        assert!(!record.is_live());
        assert_eq!(record.data, Some(Value::Int(1)));
        assert_eq!(record.keys["poll"], poll_key(60, 0));
    }

    #[test]
    fn a_write_overlapping_a_memo_drops_its_hash_at_every_directory() {
        let cache = Cache::new();
        let live = |path: Option<&str>, f: &str| {
            cache
                .memo_record("k", &crate::query::Dir::keyed(path), &Default::default(), f)
                .is_some_and(|r| r.hash().is_some())
        };
        let write_all = || {
            for (path, f) in [(None, "f"), (Some("/m/a"), "f"), (None, "g")] {
                cache.write_memo("k", path, f, memo(H1, Some(Value::Int(1)), None));
            }
        };

        write_all();
        cache
            .write_static(
                "k",
                Some("/elsewhere"),
                &crate::cache::Origin::Put,
                "f.below",
                Value::Int(1),
                None,
            )
            .unwrap();
        assert!(!live(None, "f") && !live(Some("/m/a"), "f"), "data under f");
        assert!(live(None, "g"), "a sibling stays");

        write_all();
        cache
            .write_static(
                "k:template",
                None,
                &crate::cache::Origin::Put,
                "",
                Value::Object(HashMap::from([(
                    "g".to_string(),
                    Value::String("{{ 1 }}".into()),
                )])),
                None,
            )
            .unwrap();
        assert!(
            !live(None, "f") && !live(None, "g"),
            "a template write at the root"
        );

        write_all();
        cache.remove_put("k", Some("/elsewhere"), "f.below");
        assert!(!live(None, "f"), "a removal moves data too");
        assert!(live(None, "g"));

        write_all();
        cache.put_source(
            "k",
            Some("/m/a"),
            "s",
            make_fields(&[("g", "v")]),
            &crate::provider::Schedule::default(),
            None,
        );
        assert!(!live(None, "g"), "a Source's run");
        assert!(live(None, "f"));

        write_all();
        cache
            .write_static(
                "k:macro",
                None,
                &crate::cache::Origin::Put,
                "lib",
                Value::String("".into()),
                None,
            )
            .unwrap();
        cache
            .write_static(
                "k:cache",
                None,
                &crate::cache::Origin::Put,
                "_.decay",
                Value::Int(2),
                None,
            )
            .unwrap();
        assert!(
            live(None, "f") && live(None, "g"),
            "no other facet moves a memo"
        );

        write_all();
        cache
            .reseed_static(
                "k:template",
                None,
                vec![(
                    crate::cache::Origin::Config("/c.toml".into()),
                    Value::Object(HashMap::from([(
                        "f".to_string(),
                        Value::String("{{ 2 }}".into()),
                    )])),
                )],
            )
            .unwrap();
        assert!(!live(None, "f"), "a reseed that changed f");
        assert!(live(None, "g"), "and only f");
        write_all();
        cache
            .reseed_static(
                "k:template",
                None,
                vec![(
                    crate::cache::Origin::Config("/c.toml".into()),
                    Value::Object(HashMap::from([(
                        "f".to_string(),
                        Value::String("{{ 2 }}".into()),
                    )])),
                )],
            )
            .unwrap();
        assert!(
            live(None, "f"),
            "a reseed that changed nothing moves nothing"
        );
    }

    #[test]
    fn a_read_of_the_memo_facet_ages_each_memo_by_its_own_stamp() {
        let cache = Cache::new();
        let registry = crate::provider::registry::ProviderRegistry::new();
        cache.write_memo("k", None, "f", memo(H1, Some(Value::Int(1)), Some(30)));
        cache.write_memo("k", None, "g", memo(H1, Some(Value::Int(2)), None));
        cache.write_memo("k", None, "none", memo(H1, None, None));
        let read = cache
            .read_merged(
                "k:memo",
                &crate::query::Dir::Global,
                &[],
                &registry,
                Layers::All,
            )
            .expect("a hit");
        assert_eq!(
            read.fields,
            HashMap::from([
                ("f".to_string(), Value::Int(1)),
                ("g".to_string(), Value::Int(2)),
            ]),
            "a memo of absence holds no value"
        );
        assert_eq!(read.records["f"].expected_interval_secs, Some(30));
        assert_eq!(read.records["g"].expected_interval_secs, None);
        assert_eq!(read.records["f"].source, Origin::Memo);
        assert_eq!(Origin::Memo.presented_label(), "memo");
        assert!(Origin::Memo.is_static());
    }

    #[test]
    fn a_memo_with_a_value_is_a_row_of_its_facet_and_its_keys_are_none() {
        let cache = Cache::new();
        cache.write_memo(
            "k",
            Some("/m"),
            "f",
            memo(H1, Some(Value::Int(1)), Some(30)),
        );
        cache.write_memo("k", Some("/m"), "none", memo(H1, None, None));
        let rows = cache.list_rows();
        assert_eq!(rows.len(), 1, "{rows:?}");
        let (origin, row) = &rows[0];
        assert_eq!(*origin, Origin::Memo);
        assert_eq!(
            (
                row.provider.as_str(),
                row.path.as_deref(),
                row.source.as_str(),
                row.field.as_str()
            ),
            ("k:memo", Some("/m"), "memo", "f")
        );
        assert_eq!(row.value, serde_json::json!(1));
        assert!(row.kind.is_none(), "the server fills it in");
    }

    #[test]
    fn alternating_hashes_keep_previous_live_memo_as_alt_and_invalidation_clears_all() {
        let cache = Cache::new();
        let home = crate::query::Home::literal(Some("/home/u"));
        cache.write_memo(
            "k",
            None,
            "ctx",
            memo(H1, Some(Value::String("dev".into())), Some(60)),
        );
        cache.write_memo(
            "k",
            None,
            "ctx",
            memo(H2, Some(Value::String("prod".into())), Some(60)),
        );
        let rec = cache
            .memo_record("k", &crate::query::Dir::Global, &home, "ctx")
            .expect("primary memo");
        assert_eq!(rec.hash(), Some(H2));
        assert_eq!(rec.data, Some(Value::String("prod".into())));
        assert_eq!(rec.alts.len(), 1);
        assert_eq!(rec.alts[0].hash(), Some(H1));
        assert_eq!(rec.alts[0].data, Some(Value::String("dev".into())));

        let half = rec.half(false);
        assert!(half.get("lru").is_some(), "wire key is 'lru': {half}");
        assert!(half.get("alts").is_none(), "legacy 'alts' is not emitted");
        let parsed = libbeachcomber::library::memo::Memo::from_half(&half).expect("parsed memo");
        assert_eq!(parsed.hash.as_deref(), Some(H2));
        assert_eq!(parsed.alts.len(), 1);
        assert_eq!(parsed.alts[0].hash.as_deref(), Some(H1));

        // Legacy `alts` wire key is still accepted by clients.
        let legacy = serde_json::json!({
            "hash": H2,
            "stale": false,
            "age_ms": 1,
            "data": "prod",
            "alts": [{"hash": H1, "stale": false, "age_ms": 2, "data": "dev"}]
        });
        let from_legacy =
            libbeachcomber::library::memo::Memo::from_half(&legacy).expect("legacy alts");
        assert_eq!(from_legacy.alts.len(), 1);
        assert_eq!(from_legacy.alts[0].hash.as_deref(), Some(H1));

        // Invalidation clears both primary hash and alternates.
        assert!(cache.drop_memo_hash("k", None, "ctx"));
        let after = cache
            .memo_record("k", &crate::query::Dir::Global, &home, "ctx")
            .expect("memo record after drop");
        assert_eq!(after.hash(), None);
        assert!(after.alts.is_empty());
    }

    #[test]
    fn memo_lru_config_caps_or_disables_alternates() {
        let cache = Cache::new();
        let home = crate::query::Home::literal(Some("/home/u"));

        // `memo.lru = 0` keeps only the primary memo.
        cache
            .write_static(
                "k:cache",
                None,
                &crate::cache::Origin::Put,
                "_.memo.lru",
                Value::Int(0),
                None,
            )
            .unwrap();
        cache.write_memo(
            "k",
            None,
            "ctx",
            memo(H1, Some(Value::String("a".into())), Some(60)),
        );
        cache.write_memo(
            "k",
            None,
            "ctx",
            memo(H2, Some(Value::String("b".into())), Some(60)),
        );
        let rec = cache
            .memo_record("k", &crate::query::Dir::Global, &home, "ctx")
            .unwrap();
        assert!(rec.alts.is_empty());

        // `memo.lru = 1` keeps at most one alternate.
        cache
            .write_static(
                "k:cache",
                None,
                &crate::cache::Origin::Put,
                "_.memo.lru",
                Value::Int(1),
                None,
            )
            .unwrap();
        cache.write_memo(
            "k",
            None,
            "ctx",
            memo(H1, Some(Value::String("a".into())), Some(60)),
        );
        cache.write_memo(
            "k",
            None,
            "ctx",
            memo(H2, Some(Value::String("b".into())), Some(60)),
        );
        cache.write_memo(
            "k",
            None,
            "ctx",
            memo(
                "3333333333333333",
                Some(Value::String("c".into())),
                Some(60),
            ),
        );
        let rec = cache
            .memo_record("k", &crate::query::Dir::Global, &home, "ctx")
            .unwrap();
        assert_eq!(rec.alts.len(), 1);
        assert_eq!(rec.alts[0].hash(), Some(H2));
    }
}

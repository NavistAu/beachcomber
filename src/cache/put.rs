//! The put store: static writes (`put`, config seeds), their removal and persistence.

use super::*;
use crate::provider::Value;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use tokio::time::Instant;

/// Why a static write was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PutError {
    /// The root of a namespace is a map of records, not a single value.
    RootNotObject,
}

impl std::fmt::Display for PutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PutError::RootNotObject => write!(f, "put data at the root must be an object"),
        }
    }
}

impl std::error::Error for PutError {}

/// Drop the subtree at `node` (`""` for everything) from the `put` map,
/// pruning it if it empties, unless `keep` — a write is about to land in it. Every put address at or below `node` goes with it, and so does
/// any address the removal left holding nothing. Every other layer — Source
/// maps and configuration seeds — is left alone, so the layer below a removed put
/// shows through at once. Returns whether anything was removed.
fn drop_overlay_subtree(
    map: &mut Option<Box<CacheSourceEntry>>,
    stamps: &mut BTreeMap<String, PutStamp>,
    node: &str,
    keep: bool,
) -> bool {
    let mut removed = false;
    if let Some(src) = map.as_mut() {
        if node.is_empty() {
            removed |= !src.fields.is_empty();
            src.fields.clear();
        } else {
            removed |= crate::provider::remove_path(&mut src.fields, node).is_some();
        }
        if src.fields.is_empty() && !keep {
            *map = None;
        }
    }
    stamps.retain(|addr, _| !is_at_or_below(addr, node));
    let held = map.as_ref().map(|src| &src.fields);
    stamps.retain(|addr, _| {
        held.is_some_and(|fields| {
            if addr.is_empty() {
                !fields.is_empty()
            } else {
                crate::provider::lookup_path(fields, addr).is_some()
            }
        })
    });
    removed
}

fn drop_overlay_address(
    map: &mut Option<Box<CacheSourceEntry>>,
    stamps: &mut BTreeMap<String, PutStamp>,
    node: &str,
) -> bool {
    let deeper: Vec<String> = stamps
        .keys()
        .filter(|addr| *addr != node && is_at_or_below(addr, node))
        .cloned()
        .collect();
    if deeper.is_empty() {
        return drop_overlay_subtree(map, stamps, node, false);
    }
    let kept: Vec<(String, Value)> = map
        .as_ref()
        .map(|src| {
            deeper
                .iter()
                .filter_map(|addr| {
                    crate::provider::lookup_path(&src.fields, addr)
                        .map(|v| (addr.clone(), v.clone()))
                })
                .collect()
        })
        .unwrap_or_default();
    let kept_stamps: Vec<(String, PutStamp)> = deeper
        .iter()
        .filter_map(|addr| stamps.get(addr).map(|s| (addr.clone(), s.clone())))
        .collect();
    let removed = drop_overlay_subtree(map, stamps, node, true);
    if let Some(src) = map.as_mut() {
        for (addr, v) in kept {
            crate::provider::insert_path(&mut src.fields, &addr, v);
        }
        if src.fields.is_empty() {
            *map = None;
        }
    }
    stamps.extend(kept_stamps);
    removed
}

fn drop_put_subtree(entry: &mut CacheEntry, node: &str, keep: bool) -> bool {
    drop_overlay_subtree(&mut entry.put, &mut entry.puts, node, keep)
}

fn drop_put_address(entry: &mut CacheEntry, node: &str) -> bool {
    drop_overlay_address(&mut entry.put, &mut entry.puts, node)
}

fn drop_put_subtree_all(entry: &mut CacheEntry, node: &str) -> bool {
    drop_put_subtree(entry, node, false)
}

fn drop_persist_subtree(entry: &mut CacheEntry, node: &str, keep: bool) -> bool {
    drop_overlay_subtree(&mut entry.persist, &mut entry.persists, node, keep)
}

fn drop_persist_address(entry: &mut CacheEntry, node: &str) -> bool {
    drop_overlay_address(&mut entry.persist, &mut entry.persists, node)
}

fn drop_persist_subtree_all(entry: &mut CacheEntry, node: &str) -> bool {
    drop_persist_subtree(entry, node, false)
}

/// Apply one static write to an entry already under a write guard.
fn apply_static_write(
    entry: &mut CacheEntry,
    origin: &Origin,
    node: &str,
    leaves: Vec<(String, Value)>,
    interval_secs: Option<u64>,
    now: Instant,
    ditty: Option<Arc<str>>,
) {
    let is_overlay = matches!(*origin, Origin::Put | Origin::Persist);
    if is_overlay {
        let (map, stamps) = match *origin {
            Origin::Put => (&mut entry.put, &mut entry.puts),
            Origin::Persist => (&mut entry.persist, &mut entry.persists),
            _ => unreachable!(),
        };
        let element = !leaves.is_empty()
            && map
                .as_ref()
                .is_some_and(|src| is_array_element(&src.fields, node));
        if element {
            stamps.retain(|addr, _| !is_at_or_below(addr, node));
            if let Some(src) = map.as_mut() {
                crate::provider::insert_path(&mut src.fields, node, Value::Object(HashMap::new()));
            }
        } else {
            drop_overlay_subtree(map, stamps, node, !leaves.is_empty());
        }
    }

    // Every configuration file keeps its own records, a record two files set
    // included: the later file's wins at read time, and the earlier one's is
    // what it overrode. Files are written in composition order, so the order
    // of first writes ([`CacheEntry::configs`]) is that order.
    if leaves.is_empty() {
        return;
    }
    if is_overlay {
        let (map, stamps) = match *origin {
            Origin::Put => (&entry.put, &mut entry.puts),
            Origin::Persist => (&entry.persist, &mut entry.persists),
            _ => unreachable!(),
        };
        let mut at = node.to_string();
        while let Some(up) = libbeachcomber::key::parent(&at).filter(|up| !up.is_empty()) {
            let below = libbeachcomber::key::last(&at).unwrap_or_default();
            at = up;
            let held = map.as_ref().map(|src| &src.fields);
            if held
                .and_then(|fields| crate::provider::lookup_path(fields, &at))
                .is_some_and(|v| in_the_way(v, &below))
            {
                stamps.remove(&at);
            }
        }
        stamps.insert(
            node.to_string(),
            PutStamp {
                written: now,
                interval_secs,
                forced_stale: false,
            },
        );
    }
    let src = entry.map_or_insert(origin, || CacheSourceEntry {
        fields: HashMap::new(),
        last_refreshed: now,
        // The `put`/`persist` map's freshness is its address stamps' to own.
        expected_interval_secs: (!is_overlay).then_some(interval_secs).flatten(),
        validity: None,
        ditty: None,
    });
    if matches!(origin, Origin::Config(_)) {
        src.ditty = ditty;
    }
    for (tail, v) in leaves {
        crate::provider::insert_path(&mut src.fields, &tail, v);
    }
    src.last_refreshed = now;
    if !is_overlay && interval_secs.is_some() {
        src.expected_interval_secs = interval_secs;
    }
}

/// Whether `node` names an element inside an array `fields` holds.
fn is_array_element(fields: &HashMap<String, Value>, node: &str) -> bool {
    let Some(up) = libbeachcomber::key::parent(node).filter(|up| !up.is_empty()) else {
        return false;
    };
    let below = libbeachcomber::key::last(node).unwrap_or_default();
    matches!(
        crate::provider::lookup_path(fields, &up),
        Some(Value::Array(items))
            if crate::provider::index_of(&below, items.len()).is_some_and(|i| i < items.len())
    )
}

/// Whether a write to the child `segment` of `value` replaces `value` rather
/// than writing into it: anything but an object, or an array the segment
/// indexes (inside it, or one past its end).
fn in_the_way(value: &Value, segment: &str) -> bool {
    match value {
        Value::Object(_) => false,
        Value::Array(items) => {
            crate::provider::index_of(segment, items.len()).is_none_or(|i| i > items.len())
        }
        _ => true,
    }
}

/// The root address whose value changes when writing at `node`: `node` itself
/// unless a non-object ancestor sits in the way and gets replaced.
fn diff_root_for(fields: &HashMap<String, Value>, node: &str) -> String {
    if node.is_empty() {
        return String::new();
    }
    let segs = libbeachcomber::key::segments(node);
    let mut prefix = String::new();
    for i in 0..segs.len().saturating_sub(1) {
        prefix = libbeachcomber::key::push(&prefix, segs[i].as_ref());
        if let Some(v) = crate::provider::lookup_path(fields, &prefix)
            && in_the_way(v, segs[i + 1].as_ref())
        {
            return prefix;
        }
    }
    node.to_string()
}

/// Record the freshness of every leaf of a put value at `tail`, from the put
/// address that governs it: the nearest at or above it, `above` being the one
/// governing `tail`'s parent. A leaf no stamp covers keeps the map's own.
pub(super) fn note_stamp_records(
    stamps: &BTreeMap<String, PutStamp>,
    origin: Origin,
    at: &Option<Arc<str>>,
    records: &mut HashMap<String, RecordFreshness>,
    tail: &str,
    value: &Value,
    above: Option<&PutStamp>,
) {
    let stamp = stamps.get(tail).or(above);
    match value {
        Value::Object(map) if !map.is_empty() => {
            for (k, v) in map {
                let below = libbeachcomber::key::push(tail, k);
                note_stamp_records(stamps, origin.clone(), at, records, &below, v, stamp);
            }
        }
        _ => {
            if let Some(stamp) = stamp {
                records.insert(
                    tail.to_string(),
                    RecordFreshness {
                        source: origin,
                        entry: at.clone(),
                        last_refreshed: stamp.written,
                        expected_interval_secs: stamp.interval_secs,
                    },
                );
            }
        }
    }
}

/// Drop the provenance of the node at `tail` and everything below it — the
/// records a nearer layer has just overwritten.
pub(super) fn forget_records(records: &mut HashMap<String, RecordFreshness>, tail: &str) {
    records.retain(|k, _| !libbeachcomber::key::within(k, tail));
}

impl Cache {
    /// Keep persisted puts in `store` from now on.
    pub fn set_put_store(&self, store: crate::persist::PutStore) {
        let _ = self.put_store.set(store);
    }

    /// The persisted puts, when this cache's daemon keeps them.
    pub fn put_store(&self) -> Option<&crate::persist::PutStore> {
        self.put_store.get()
    }

    /// The shared [`crate::persist::PersistManager`], when persistence is active.
    pub fn persist_manager(&self) -> Option<std::sync::Arc<crate::persist::PersistManager>> {
        self.put_store
            .get()
            .map(|store| std::sync::Arc::clone(store.manager()))
    }

    /// Write static data at `node`, the dotted tail below `namespace` (`""` for
    /// the namespace root), as written by the static writer `origin`.
    ///
    /// Every leaf of `value` becomes one record. A `put` states the value at
    /// `node`: the subtree there (and every put address below it) is dropped
    /// from the `put` map first, so nothing merges implicitly — nothing else
    /// is removed. A configuration file adds its leaves to its own map.
    ///
    /// There is no ownership: every supplier writes a layer of its own and a
    /// read stacks them (source, then configuration seeds, then `put`). Each
    /// configuration file keeps its own map, written in composition order, and a
    /// read takes a record two files set from the later one.
    #[allow(clippy::too_many_arguments)]
    pub fn write_static(
        &self,
        namespace: &str,
        path: Option<&str>,
        origin: &Origin,
        node: &str,
        value: Value,
        interval_secs: Option<u64>,
    ) -> Result<(), PutError> {
        self.write_static_in(namespace, path, origin, node, value, interval_secs, None)
    }

    /// [`Self::write_static`], tagging a config seed with its owning ditty id
    /// so colliding top-level keys across different ditties do not half-merge.
    #[allow(clippy::too_many_arguments)]
    pub fn write_static_in(
        &self,
        namespace: &str,
        path: Option<&str>,
        origin: &Origin,
        node: &str,
        value: Value,
        interval_secs: Option<u64>,
        ditty: Option<Arc<str>>,
    ) -> Result<(), PutError> {
        if node.is_empty() && !matches!(value, Value::Object(_)) {
            return Err(PutError::RootNotObject);
        }
        if matches!(*origin, Origin::Put | Origin::Persist)
            && self.renew_overlay(namespace, path, origin, node, &value, interval_secs)
        {
            return Ok(());
        }
        if matches!(*origin, Origin::Put | Origin::Persist) && Self::stores_overlay_cache(namespace)
        {
            self.write_overlay_schedule(namespace, path, origin, node, &value, interval_secs);
        }
        let mut leaves = Vec::new();
        walk_leaves(node, value, &mut leaves);
        let key = make_cache_key(namespace, path);
        let now = Instant::now();
        let mut budget = self.diff_budget();
        let facet_label = diff::stored_facet(namespace, origin);
        let source_label = origin.presented_label();

        match self.entries.entry(key) {
            dashmap::Entry::Occupied(mut occupied) => {
                let entry = occupied.get_mut();
                let prev = budget.as_ref().map(|_| {
                    let existing = entry.map_of(origin).map(|s| &s.fields);
                    let diff_root = existing
                        .map(|fields| diff_root_for(fields, node))
                        .unwrap_or_else(|| node.to_string());
                    let old_val = existing.and_then(|fields| {
                        if diff_root.is_empty() {
                            Some(Value::Object(fields.clone()))
                        } else {
                            crate::provider::lookup_path(fields, &diff_root).cloned()
                        }
                    });
                    (diff_root, old_val)
                });
                apply_static_write(entry, origin, node, leaves, interval_secs, now, ditty);
                if let (Some(b), Some((diff_root, old_val))) = (&mut budget, prev) {
                    let new_fields = entry.map_of(origin).map(|s| &s.fields);
                    if diff_root.is_empty() {
                        let empty = HashMap::new();
                        let old_map = match old_val.as_ref() {
                            Some(Value::Object(m)) => m,
                            _ => &empty,
                        };
                        let new_map = new_fields.unwrap_or(&empty);
                        diff::diff_maps_into(old_map, new_map, facet_label, Some(&source_label), b);
                    } else {
                        let new_val = new_fields
                            .and_then(|fields| crate::provider::lookup_path(fields, &diff_root));
                        diff::diff_at_into(
                            &diff_root,
                            old_val.as_ref(),
                            new_val,
                            facet_label,
                            Some(&source_label),
                            b,
                        );
                    }
                }
                if let Some(ref watchers) = self.watchers {
                    let changes = budget.map(diff::DiffBudget::finish).unwrap_or_default();
                    watchers.record_write(namespace, path, changes);
                }
                if entry.holds_no_map() {
                    occupied.remove();
                }
            }
            dashmap::Entry::Vacant(vacant) => {
                // A write with no leaves (`put ns '{}'`) has nothing to store
                // and, with no entry here yet, nothing to drop either: it must
                // not conjure an entry.
                if leaves.is_empty() {
                    return Ok(());
                }
                let mut fresh = CacheEntry::empty(now);
                apply_static_write(&mut fresh, origin, node, leaves, interval_secs, now, ditty);
                if let (Some(b), Some(src)) = (&mut budget, fresh.map_of(origin)) {
                    if node.is_empty() {
                        let empty = HashMap::new();
                        diff::diff_maps_into(
                            &empty,
                            &src.fields,
                            facet_label,
                            Some(&source_label),
                            b,
                        );
                    } else {
                        let new_val = crate::provider::lookup_path(&src.fields, node);
                        diff::diff_at_into(
                            node,
                            None,
                            new_val,
                            facet_label,
                            Some(&source_label),
                            b,
                        );
                    }
                }
                if let Some(ref watchers) = self.watchers {
                    let changes = budget.map(diff::DiffBudget::finish).unwrap_or_default();
                    watchers.record_write(namespace, path, changes);
                }
                vacant.insert(fresh);
            }
        }

        if let Some(ref watchers) = self.watchers {
            watchers.wake_write(namespace, path);
        }
        if matches!(*origin, Origin::Put | Origin::Persist) {
            if !namespace.contains(':') {
                self.note_comb_overlay_change(namespace);
            }
            self.sync_overlay_marker(namespace);
        }
        self.memos_follow_write(namespace, node);
        Ok(())
    }

    fn renew_overlay(
        &self,
        namespace: &str,
        path: Option<&str>,
        origin: &Origin,
        node: &str,
        value: &Value,
        interval_secs: Option<u64>,
    ) -> bool {
        let Some(mut entry) = self.entries.get_mut(&make_cache_key(namespace, path)) else {
            return false;
        };
        let entry = &mut *entry;
        let (map, stamps) = match *origin {
            Origin::Put => (&mut entry.put, &mut entry.puts),
            Origin::Persist => (&mut entry.persist, &mut entry.persists),
            _ => return false,
        };
        let Some(src) = map.as_mut() else {
            return false;
        };
        let equal = match value {
            Value::Object(map) if node.is_empty() => src.fields == *map,
            _ => crate::provider::lookup_path(&src.fields, node) == Some(value),
        };
        let alone = stamps.keys().all(|a| a == node || !is_at_or_below(a, node));
        let now = Instant::now();
        match stamps.get_mut(node) {
            Some(stamp) if equal && alone && stamp.interval_secs == interval_secs => {
                stamp.written = now;
                src.last_refreshed = now;
                true
            }
            _ => false,
        }
    }

    /// Whether puts/persists in `namespace` store overlay cache metadata
    /// (`poll`, `decay`, `persist`) in `<namespace>:cache`.
    fn stores_overlay_cache(namespace: &str) -> bool {
        !namespace.contains(':')
            || namespace.ends_with(":template")
            || namespace.ends_with(":final")
    }

    /// Remove the `put` subtree at `node` — the dotted tail below `namespace`,
    /// `""` for the namespace root. The layers below (`persist`, Sources,
    /// `config:` seeds) are untouched and show through at once.
    pub fn remove_put(&self, namespace: &str, path: Option<&str>, node: &str) -> bool {
        self.remove_put_with(namespace, path, node, drop_put_subtree_all)
    }

    /// Evict one put address on expiry: only the leaves no deeper put
    /// address owns go.
    pub fn evict_put(&self, namespace: &str, path: Option<&str>, node: &str) -> bool {
        self.remove_put_with(namespace, path, node, drop_put_address)
    }

    /// Remove the `persist` subtree at `node`, leaving `put`, Sources, and
    /// config seeds untouched.
    pub fn remove_persist(&self, namespace: &str, path: Option<&str>, node: &str) -> bool {
        self.remove_persist_with(namespace, path, node, drop_persist_subtree_all)
    }

    /// Evict one persist address on expiry.
    pub fn evict_persist(&self, namespace: &str, path: Option<&str>, node: &str) -> bool {
        self.remove_persist_with(namespace, path, node, drop_persist_address)
    }

    fn remove_persist_with(
        &self,
        namespace: &str,
        path: Option<&str>,
        node: &str,
        drop: fn(&mut CacheEntry, &str) -> bool,
    ) -> bool {
        self.remove_overlay_with(namespace, path, &Origin::Persist, node, drop)
    }

    /// Write the schedule of a put into `<namespace>:cache` in its `put`
    /// map, ahead of the put itself: a ttl'd put is a poll of no count (live
    /// for its ttl, never polled) that decays in one step as long. The put replaces whatever stood at `node` and below
    /// it, so their schedules go first. A root put has no address of its own, so
    /// each top-level key carries the schedule.
    fn write_overlay_schedule(
        &self,
        namespace: &str,
        path: Option<&str>,
        origin: &Origin,
        node: &str,
        value: &Value,
        ttl_secs: Option<u64>,
    ) {
        let drop_fn = match *origin {
            Origin::Put => drop_put_subtree_all,
            Origin::Persist => drop_persist_subtree_all,
            _ => return,
        };
        self.drop_overlay_schedule(namespace, path, origin, node, drop_fn);
        let Some(ttl_secs) = ttl_secs else {
            return;
        };
        let facet = facet_of(namespace, Facet::Cache);
        for address in schedule_addresses(node, value) {
            let stored = Value::Object(HashMap::from([
                ("poll".to_string(), poll_key(ttl_secs, 0)),
                ("decay".to_string(), Value::Int(1)),
            ]));
            self.write_static(&facet, path, origin, &address, stored, None)
                .expect("a stored schedule is a well-formed put");
        }
    }

    /// Mark the persisted put just written at `node` (`value`, as written)
    /// persisted: `persist: true` beside its schedule in `<namespace>:cache`.
    pub fn mark_persisted(&self, namespace: &str, path: Option<&str>, node: &str, value: &Value) {
        if !Self::stores_overlay_cache(namespace) {
            return;
        }
        let facet = facet_of(namespace, Facet::Cache);
        for address in schedule_addresses(node, value) {
            let mut keys = self
                .entries
                .get(&make_cache_key(&facet, path))
                .and_then(|entry| {
                    match crate::provider::lookup_path(&entry.persist.as_ref()?.fields, &address)? {
                        Value::Object(keys) => Some(keys.clone()),
                        _ => None,
                    }
                })
                .unwrap_or_default();
            keys.insert("persist".to_string(), Value::Bool(true));
            self.write_static(
                &facet,
                path,
                &Origin::Persist,
                &address,
                Value::Object(keys),
                None,
            )
            .expect("a stored schedule is a well-formed persist");
        }
    }

    /// Take the `persist` mark off the put at `node`: a put that is not
    /// `--persist` no longer is kept, and an equal one leaves the mark of the
    /// put it renews.
    pub fn unmark_persisted(&self, namespace: &str, path: Option<&str>, node: &str, value: &Value) {
        if !Self::stores_overlay_cache(namespace) {
            return;
        }
        let facet = facet_of(namespace, Facet::Cache);
        for address in schedule_addresses(node, value) {
            let held = self
                .entries
                .get(&make_cache_key(&facet, path))
                .and_then(|entry| {
                    match crate::provider::lookup_path(&entry.put.as_ref()?.fields, &address)? {
                        Value::Object(keys) if keys.contains_key("persist") => Some(keys.clone()),
                        _ => None,
                    }
                });
            let Some(mut keys) = held else {
                continue;
            };
            keys.remove("persist");
            if keys.is_empty() {
                self.drop_put_schedule(namespace, path, &address, drop_put_subtree_all);
            } else {
                self.write_static(
                    &facet,
                    path,
                    &Origin::Put,
                    &address,
                    Value::Object(keys),
                    None,
                )
                .expect("a stored schedule is a well-formed put");
            }
        }
    }

    /// Remove the stored schedule of the put at `node` from
    /// `<namespace>:cache`, never the `_` prototypes beside it. The root has no
    /// schedule of its own: it is every top-level key's.
    fn drop_overlay_schedule(
        &self,
        namespace: &str,
        path: Option<&str>,
        origin: &Origin,
        node: &str,
        drop: fn(&mut CacheEntry, &str) -> bool,
    ) {
        let key = make_cache_key(&facet_of(namespace, Facet::Cache), path);
        let dashmap::Entry::Occupied(mut occupied) = self.entries.entry(key) else {
            return;
        };
        let entry = occupied.get_mut();
        let addresses: Vec<String> = if node.is_empty() {
            entry
                .map_of(origin)
                .map(|src| src.fields.keys().cloned().collect())
                .unwrap_or_default()
        } else {
            vec![node.to_string()]
        };
        for address in addresses.iter().filter(|a| !is_prototype(a)) {
            drop(entry, address);
        }
        if occupied.get().holds_no_map() {
            occupied.remove();
        }
    }

    fn drop_put_schedule(
        &self,
        namespace: &str,
        path: Option<&str>,
        node: &str,
        drop: fn(&mut CacheEntry, &str) -> bool,
    ) {
        self.drop_overlay_schedule(namespace, path, &Origin::Put, node, drop);
    }

    fn remove_put_with(
        &self,
        namespace: &str,
        path: Option<&str>,
        node: &str,
        drop: fn(&mut CacheEntry, &str) -> bool,
    ) -> bool {
        self.remove_overlay_with(namespace, path, &Origin::Put, node, drop)
    }

    fn remove_overlay_with(
        &self,
        namespace: &str,
        path: Option<&str>,
        origin: &Origin,
        node: &str,
        drop: fn(&mut CacheEntry, &str) -> bool,
    ) -> bool {
        if Self::stores_overlay_cache(namespace) {
            self.drop_overlay_schedule(namespace, path, origin, node, drop);
        }
        let key = make_cache_key(namespace, path);
        let mut budget = self.diff_budget();
        let mut removed = false;
        if let dashmap::Entry::Occupied(mut occupied) = self.entries.entry(key) {
            let entry = occupied.get_mut();
            let old_val = budget.as_ref().and_then(|_| {
                let fields = &entry.map_of(origin)?.fields;
                if node.is_empty() {
                    Some(Value::Object(fields.clone()))
                } else {
                    crate::provider::lookup_path(fields, node).cloned()
                }
            });
            removed = drop(entry, node);
            if removed && let Some(ref mut b) = budget {
                let facet_label = diff::stored_facet(namespace, origin);
                let source_label = origin.presented_label();
                let new_fields = entry.map_of(origin).map(|s| &s.fields);
                if node.is_empty() {
                    let empty = HashMap::new();
                    let old_map = match old_val.as_ref() {
                        Some(Value::Object(m)) => m,
                        _ => &empty,
                    };
                    let new_map = new_fields.unwrap_or(&empty);
                    diff::diff_maps_into(old_map, new_map, facet_label, Some(&source_label), b);
                } else {
                    let new_val =
                        new_fields.and_then(|fields| crate::provider::lookup_path(fields, node));
                    diff::diff_at_into(
                        node,
                        old_val.as_ref(),
                        new_val,
                        facet_label,
                        Some(&source_label),
                        b,
                    );
                }
            }
            if removed && let Some(ref watchers) = self.watchers {
                let changes = budget.map(diff::DiffBudget::finish).unwrap_or_default();
                watchers.record_write(namespace, path, changes);
            }
            if entry.holds_no_map() {
                occupied.remove();
            }
        }

        if removed && let Some(ref watchers) = self.watchers {
            watchers.wake_write(namespace, path);
        }
        if removed {
            if !namespace.contains(':') {
                self.note_comb_overlay_change(namespace);
            }
            self.sync_overlay_marker(namespace);
            self.memos_follow_write(namespace, node);
        }
        removed
    }

    /// The namespaces at the **global entry** holding a configuration seed —
    /// the namespaces a re-seed has to visit even when nothing writes to them
    /// any more.
    ///
    /// Global-only because configuration seeds at the global path: a facet
    /// table in configuration is not addressed to a directory. A path-scoped
    /// entry could not hold one to find.
    pub fn global_namespaces_with_config_seeds(&self) -> Vec<String> {
        self.entries
            .iter()
            .filter(|entry| !entry.value().configs.is_empty())
            // A key with no null byte in it is the global entry
            // ([`make_cache_key`]); anything else carries a path.
            .filter(|entry| !entry.key().contains('\0'))
            .map(|entry| entry.key().clone())
            .collect()
    }

    /// Swap one entry's configuration seeds for `writes`, each a
    /// configuration file's ([`Origin::Config`]), under a single write guard:
    /// every configuration file's map goes, then each `(file, value)` is
    /// deep-merged at the namespace root in order, exactly as
    /// [`Cache::write_static`] would write it.
    ///
    /// One guard is the point. A drop followed by a separate write leaves a
    /// window in which a concurrent `get` sees neither — a re-seed would blink
    /// every template off and on again. Records a Source produces are never
    /// touched, and neither is the `put` map: it sits above the seeds, so
    /// configuration seeds a default and a `put` is the operator saying
    /// otherwise.
    ///
    /// An empty `writes` is a removal: the namespace's config records go and
    /// nothing replaces them.
    ///
    /// A file whose records here come back exactly as they were keeps its
    /// time: a record's age says when its file last changed it, not when the
    /// daemon last reloaded. Ages are per file map, so an edit to one leaf
    /// of a file restamps that file's other records in this namespace too.
    pub fn reseed_static(
        &self,
        namespace: &str,
        path: Option<&str>,
        writes: Vec<(Origin, Value)>,
    ) -> Result<(), PutError> {
        let writes = writes
            .into_iter()
            .map(|(origin, value)| (origin, None, value))
            .collect();
        self.reseed_static_in(namespace, path, writes)
    }

    /// [`Self::reseed_static`], tagging each config seed with its owning ditty
    /// id when loaded from `ditties/<repo>/<name>/*.toml`.
    pub fn reseed_static_in(
        &self,
        namespace: &str,
        path: Option<&str>,
        writes: Vec<(Origin, Option<Arc<str>>, Value)>,
    ) -> Result<(), PutError> {
        // Every write is validated and flattened before the guard is taken, so
        // a malformed one refuses without having held a lock.
        type PlannedSeed = (Origin, Option<Arc<str>>, Vec<(String, Value)>);
        let mut planned: Vec<PlannedSeed> = Vec::with_capacity(writes.len());
        for (origin, ditty, value) in writes {
            debug_assert!(matches!(origin, Origin::Config(_)), "a reseed writes seeds");
            if !matches!(value, Value::Object(_)) {
                return Err(PutError::RootNotObject);
            }
            let mut leaves = Vec::new();
            walk_leaves("", value, &mut leaves);
            planned.push((origin, ditty, leaves));
        }
        let key = make_cache_key(namespace, path);
        let now = Instant::now();
        let mut budget = self.diff_budget();
        let mut changed = false;
        // The top-level keys whose records the reseed moved: the memos under
        // them are of what they were.
        let mut moved: Vec<String> = Vec::new();
        match self.entries.entry(key) {
            dashmap::Entry::Occupied(mut occupied) => {
                let entry = occupied.get_mut();
                let before = std::mem::take(&mut entry.configs);
                changed |= !before.is_empty();
                for (origin, ditty, leaves) in planned {
                    changed |= !leaves.is_empty();
                    apply_static_write(entry, &origin, "", leaves, None, now, ditty);
                }
                let was_of = |file: &Arc<str>| before.iter().find(|(f, _)| f == file);
                for (file, src) in entry.configs.iter_mut() {
                    if let Some((_, was)) = was_of(file)
                        && was.fields == src.fields
                    {
                        src.last_refreshed = was.last_refreshed;
                    }
                }
                fn fields_of<'a>(
                    maps: &'a [(Arc<str>, CacheSourceEntry)],
                    file: &Arc<str>,
                ) -> Option<&'a HashMap<String, Value>> {
                    maps.iter()
                        .find(|(f, _)| f == file)
                        .map(|(_, src)| &src.fields)
                }
                let empty = HashMap::new();
                let files: std::collections::BTreeSet<&Arc<str>> = before
                    .iter()
                    .chain(entry.configs.iter())
                    .map(|(file, _)| file)
                    .collect();
                for file in files {
                    let was = fields_of(&before, file).unwrap_or(&empty);
                    let is = fields_of(&entry.configs, file).unwrap_or(&empty);
                    if let Some(ref mut b) = budget {
                        let origin = Origin::Config(file.clone());
                        let source_label = origin.presented_label();
                        diff::diff_maps_into(
                            was,
                            is,
                            diff::stored_facet(namespace, &origin),
                            Some(&source_label),
                            b,
                        );
                    }
                    for k in was.keys().chain(is.keys()) {
                        if was.get(k) != is.get(k) {
                            moved.push(libbeachcomber::key::quote(k).into_owned());
                        }
                    }
                }
                if changed && let Some(ref watchers) = self.watchers {
                    let changes = budget.map(diff::DiffBudget::finish).unwrap_or_default();
                    watchers.record_write(namespace, path, changes);
                }
                if occupied.get().holds_no_map() {
                    occupied.remove();
                }
            }
            dashmap::Entry::Vacant(vacant) => {
                let mut fresh = CacheEntry::empty(now);
                for (origin, ditty, leaves) in planned {
                    changed |= !leaves.is_empty();
                    apply_static_write(&mut fresh, &origin, "", leaves, None, now, ditty);
                }
                let empty = HashMap::new();
                if let Some(ref mut b) = budget {
                    for (file, src) in &fresh.configs {
                        let origin = Origin::Config(file.clone());
                        let source_label = origin.presented_label();
                        diff::diff_maps_into(
                            &empty,
                            &src.fields,
                            diff::stored_facet(namespace, &origin),
                            Some(&source_label),
                            b,
                        );
                    }
                }
                moved.extend(
                    fresh
                        .configs
                        .iter()
                        .flat_map(|(_, src)| src.fields.keys())
                        .map(|k| libbeachcomber::key::quote(k).into_owned()),
                );
                if changed && let Some(ref watchers) = self.watchers {
                    let changes = budget.map(diff::DiffBudget::finish).unwrap_or_default();
                    watchers.record_write(namespace, path, changes);
                }
                if !fresh.holds_no_map() {
                    vacant.insert(fresh);
                }
            }
        }

        // Woken after the guard is released: waking a watcher while holding
        // a shard guard invites a reader on the same shard to deadlock behind it.
        if changed && let Some(ref watchers) = self.watchers {
            watchers.wake_write(namespace, path);
        }
        moved.sort();
        moved.dedup();
        for node in moved {
            self.memos_follow_write(namespace, &node);
        }
        Ok(())
    }

    /// What the `put` layer of `namespace`'s entry `at` holds at `node` (the
    /// whole layer for the root), or `None`.
    pub fn put_value(&self, namespace: &str, at: Option<&str>, node: &str) -> Option<Value> {
        let entry = self.entries.get(&make_cache_key(namespace, at))?;
        let fields = &entry.put.as_ref()?.fields;
        if node.is_empty() {
            Some(Value::Object(fields.clone()))
        } else {
            crate::provider::lookup_path(fields, node).cloned()
        }
    }

    /// What the `persist` layer of `namespace`'s entry `at` holds at `node`
    /// (the whole layer for the root), or `None`.
    pub fn persist_value(&self, namespace: &str, at: Option<&str>, node: &str) -> Option<Value> {
        let entry = self.entries.get(&make_cache_key(namespace, at))?;
        let fields = &entry.persist.as_ref()?.fields;
        if node.is_empty() {
            Some(Value::Object(fields.clone()))
        } else {
            crate::provider::lookup_path(fields, node).cloned()
        }
    }

    /// Whether a put at `provider`'s entry `at` states the record at `tail`: a
    /// put address at or above it hides whatever a Source holds there.
    pub fn put_answers(&self, provider: &str, at: Option<&str>, tail: &str) -> bool {
        self.entries
            .get(&make_cache_key(provider, at))
            .is_some_and(|e| e.put_address_for(tail).is_some())
    }

    /// The provider names that hold a `put` anywhere (facets excluded): a
    /// namespace a reload removes from configuration but whose puts remain.
    pub fn names_with_puts(&self) -> std::collections::HashSet<String> {
        self.entries
            .iter()
            .filter(|entry| entry.value().put.is_some())
            .map(|entry| {
                let key = entry.key();
                key.split('\0').next().unwrap_or(key).to_string()
            })
            .filter(|name| !name.contains(':'))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[allow(unused_imports)]
    use crate::cache::test_support::*;
    use crate::query::Instance;

    /// A Source refreshing under a put changes only its own layer: the merged
    /// read keeps showing the put, and the Source's map shows the new value.
    #[test]
    fn a_source_refresh_does_not_disturb_a_put_over_it() {
        let cache = Cache::new();
        let registry =
            crate::provider::registry::ProviderRegistry::shipped(&std::env::vars().collect());

        cache.put_source(
            "git",
            Some("/repo"),
            "head",
            make_fields(&[("branch", "main")]),
            &crate::provider::Schedule::default(),
            None,
        );
        cache
            .write_static(
                "git",
                Some("/repo"),
                &crate::cache::Origin::Put,
                "branch",
                Value::String("pinned".into()),
                None,
            )
            .expect("a put over a Source field is accepted");
        cache.put_source(
            "git",
            Some("/repo"),
            "head",
            make_fields(&[("branch", "dev")]),
            &crate::provider::Schedule::default(),
            None,
        );

        let read = cache
            .read_merged(
                "git",
                &crate::query::Dir::At("/repo".into()),
                &[
                    Instance::new("head", Some("/repo")),
                    Instance::new("head", None),
                ],
                &registry,
                Layers::All,
            )
            .expect("both layers");
        assert_eq!(
            read.fields.get("branch"),
            Some(&Value::String("pinned".into()))
        );
        assert_eq!(read.records["branch"].source, Origin::Put);
        let head = cache
            .get_source("git", Some("/repo"), "head")
            .expect("the Source's own layer");
        assert_eq!(
            head.fields.get("branch"),
            Some(&Value::String("dev".into()))
        );
    }

    /// Removing a put deletes only the put layer; the Source's value shows
    /// through at once.
    #[test]
    fn removing_a_put_shows_the_layer_below_at_once() {
        let cache = Cache::new();
        let registry =
            crate::provider::registry::ProviderRegistry::shipped(&std::env::vars().collect());

        cache.put_source(
            "git",
            Some("/repo"),
            "head",
            make_fields(&[("branch", "main")]),
            &crate::provider::Schedule::default(),
            None,
        );
        cache
            .write_static(
                "git",
                Some("/repo"),
                &crate::cache::Origin::Put,
                "branch",
                Value::String("pinned".into()),
                None,
            )
            .unwrap();
        assert!(cache.remove_put("git", Some("/repo"), "branch"));

        let read = cache
            .read_merged(
                "git",
                &crate::query::Dir::At("/repo".into()),
                &[
                    Instance::new("head", Some("/repo")),
                    Instance::new("head", None),
                ],
                &registry,
                Layers::All,
            )
            .expect("the Source's layer");
        assert_eq!(
            read.fields.get("branch"),
            Some(&Value::String("main".into()))
        );
    }

    /// A directory-layer fixture: a `git` Source map `head` holding
    /// `tools: {node: 18, go: 1}` at `/repo`, the shape a put replaces into.
    fn cache_with_tools() -> Cache {
        let cache = Cache::new();
        let mut fields = HashMap::new();
        crate::provider::insert_path(&mut fields, "tools.node", Value::Int(18));
        crate::provider::insert_path(&mut fields, "tools.go", Value::Int(1));
        cache.put_source(
            "git",
            Some("/repo"),
            "head",
            fields,
            &crate::provider::Schedule::default(),
            None,
        );
        cache
    }

    fn put(cache: &Cache, node: &str, value: Value) {
        cache
            .write_static(
                "git",
                Some("/repo"),
                &crate::cache::Origin::Put,
                node,
                value,
                None,
            )
            .expect("put accepted");
    }

    fn read_tools(cache: &Cache) -> MergedRead {
        let registry =
            crate::provider::registry::ProviderRegistry::shipped(&std::env::vars().collect());
        cache
            .read_merged(
                "git",
                &crate::query::Dir::At("/repo".into()),
                &[
                    Instance::new("head", Some("/repo")),
                    Instance::new("head", None),
                ],
                &registry,
                Layers::All,
            )
            .expect("a layer holds records")
    }

    fn tools(entries: &[(&str, Value)]) -> Value {
        Value::Object(
            entries
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect(),
        )
    }

    /// A put at a leaf replaces that leaf; a put of an object at the node
    /// replaces the whole node, hiding the Source's other members.
    #[test]
    fn a_put_at_a_node_replaces_the_sources_node() {
        let cache = cache_with_tools();
        put(&cache, "tools.node", Value::Int(20));
        assert_eq!(
            read_tools(&cache).fields["tools"],
            tools(&[("node", Value::Int(20)), ("go", Value::Int(1))]),
            "a leaf put replaces that leaf only"
        );

        put(
            &cache,
            "tools",
            tools(&[("node", Value::String("20".into()))]),
        );
        let read = read_tools(&cache);
        assert_eq!(
            read.fields["tools"],
            tools(&[("node", Value::String("20".into()))]),
            "an object put replaces the node: the Source's `go` is hidden"
        );
        assert!(!read.records.contains_key("tools.go"));
    }

    /// A root put states the whole namespace at its directory.
    #[test]
    fn a_root_put_replaces_the_namespace_at_its_directory() {
        let cache = cache_with_tools();
        cache.put_source(
            "git",
            Some("/repo"),
            "refs",
            make_fields(&[("branch", "main")]),
            &crate::provider::Schedule::default(),
            None,
        );
        put(&cache, "", tools(&[("note", Value::Int(2))]));
        let read = read_tools(&cache);
        assert_eq!(read.fields.len(), 1, "{:?}", read.fields);
        assert_eq!(read.fields["note"], Value::Int(2));
        // The Source maps are still there, only hidden.
        assert!(cache.get_source("git", Some("/repo"), "head").is_some());
    }

    /// A write at N absorbs every put address strictly below N, and a later
    /// put at the same address replaces the earlier one, siblings included.
    #[test]
    fn a_write_absorbs_put_addresses_below_it() {
        let cache = Cache::new();
        put(&cache, "o.a", Value::Int(1));
        put(&cache, "o.b", Value::Int(2));
        let entry = cache.get_entry("git", Some("/repo")).unwrap();
        assert_eq!(entry.puts.keys().collect::<Vec<_>>(), ["o.a", "o.b"]);

        put(&cache, "o", tools(&[("c", Value::Int(3))]));
        let entry = cache.get_entry("git", Some("/repo")).unwrap();
        assert_eq!(entry.puts.keys().collect::<Vec<_>>(), ["o"]);
        let registry =
            crate::provider::registry::ProviderRegistry::shipped(&std::env::vars().collect());
        let read = cache
            .read_merged(
                "git",
                &crate::query::Dir::At("/repo".into()),
                &[
                    Instance::new("refs", Some("/repo")),
                    Instance::new("refs", None),
                ],
                &registry,
                Layers::All,
            )
            .unwrap();
        assert_eq!(read.fields["o"], tools(&[("c", Value::Int(3))]));
    }

    /// `{"o":{"x":null}}` states all of `o`: it is empty afterwards, and the
    /// earlier sibling `o.y` is gone with the rest of the old `o`.
    #[test]
    fn a_put_states_the_whole_value_at_its_address() {
        let cache = Cache::new();
        put(&cache, "o.y", Value::Int(1));
        put(&cache, "o", tools(&[]));
        let read = read_tools(&cache);
        assert_eq!(read.fields["o"], tools(&[]));
    }

    /// An empty object put is a value of its own: it is a record, not a
    /// subtree to walk.
    #[test]
    fn a_put_of_an_empty_object_is_recorded_as_a_leaf() {
        let cache = Cache::new();
        cache
            .write_static(
                "git",
                Some("/repo"),
                &crate::cache::Origin::Put,
                "o",
                tools(&[]),
                Some(30),
            )
            .unwrap();
        let read = read_tools(&cache);
        assert_eq!(read.records["o"].expected_interval_secs, Some(30));
    }

    /// Removing a leaf below an address keeps the address while it holds
    /// anything, and drops it once nothing is left.
    #[test]
    fn null_below_an_address_removes_the_leaf_and_keeps_the_address() {
        let cache = cache_with_tools();
        put(
            &cache,
            "o",
            tools(&[("x", Value::Int(1)), ("y", Value::Int(2))]),
        );
        assert!(cache.remove_put("git", Some("/repo"), "o.x"));
        let entry = cache.get_entry("git", Some("/repo")).unwrap();
        assert_eq!(entry.puts.keys().collect::<Vec<_>>(), ["o"]);
        assert_eq!(
            read_tools(&cache).fields["o"],
            tools(&[("y", Value::Int(2))])
        );

        assert!(cache.remove_put("git", Some("/repo"), "o.y"));
        let entry = cache.get_entry("git", Some("/repo")).unwrap();
        assert!(entry.puts.is_empty(), "an address holding nothing is gone");
        assert!(!read_tools(&cache).fields.contains_key("o"));
    }

    /// Removing a node drops the put subtree there and every address at or
    /// below it, and nothing else.
    #[test]
    fn removing_drops_addresses_at_and_below() {
        let cache = Cache::new();
        put(&cache, "o", tools(&[("x", Value::Int(1))]));
        put(&cache, "o.y", Value::Int(2));
        put(&cache, "p", Value::Int(3));
        assert!(cache.remove_put("git", Some("/repo"), "o"));
        let entry = cache.get_entry("git", Some("/repo")).unwrap();
        assert_eq!(entry.puts.keys().collect::<Vec<_>>(), ["p"]);
        assert!(cache.remove_put("git", Some("/repo"), ""));
        assert!(cache.get_entry("git", Some("/repo")).is_none());
    }

    /// A put never evicts a config seed, and removing the put leaves the seed.
    #[test]
    fn a_put_does_not_evict_a_config_seed() {
        let cache = Cache::new();
        let registry = crate::provider::registry::ProviderRegistry::new();
        let write = |origin: Origin, v: &str| {
            cache
                .write_static("p", None, &origin, "x", Value::String(v.into()), None)
                .unwrap();
        };
        write(Origin::Config("a.toml".into()), "seed");
        write(Origin::Put, "put");
        let read = cache
            .read_merged("p", &crate::query::Dir::Global, &[], &registry, Layers::All)
            .unwrap();
        assert_eq!(read.fields.get("x"), Some(&Value::String("put".into())));
        assert!(cache.remove_put("p", None, "x"));
        let read = cache
            .read_merged("p", &crate::query::Dir::Global, &[], &registry, Layers::All)
            .unwrap();
        assert_eq!(read.fields.get("x"), Some(&Value::String("seed".into())));
    }

    #[test]
    fn a_ttl_put_writes_its_stored_keys() {
        let cache = Cache::new();
        cache
            .write_static(
                "build",
                None,
                &crate::cache::Origin::Put,
                "status",
                Value::String("ok".into()),
                Some(300),
            )
            .unwrap();
        let keys = cache
            .stored_keys("build", None, &crate::cache::Origin::Put, "status")
            .unwrap();
        assert_eq!(
            json(&Value::Object(keys)),
            serde_json::json!({"poll": {"interval": "300s", "count": 0}, "decay": 1})
        );

        // A leaf below the address takes the address's keys.
        let mut tree = HashMap::new();
        tree.insert("c".to_string(), Value::String("1".into()));
        cache
            .write_static(
                "build",
                None,
                &crate::cache::Origin::Put,
                "info",
                Value::Object(tree),
                Some(60),
            )
            .unwrap();
        assert!(
            cache
                .stored_keys("build", None, &crate::cache::Origin::Put, "info.c")
                .is_some()
        );
        assert!(
            cache
                .stored_keys("build", None, &crate::cache::Origin::Put, "other")
                .is_none()
        );

        // A root put stores its keys per top-level key.
        let mut root = HashMap::new();
        root.insert("k".to_string(), Value::String("v".into()));
        cache
            .write_static(
                "root",
                None,
                &crate::cache::Origin::Put,
                "",
                Value::Object(root),
                Some(10),
            )
            .unwrap();
        assert!(
            cache
                .stored_keys("root", None, &crate::cache::Origin::Put, "k")
                .is_some()
        );
    }

    #[test]
    fn removing_a_put_removes_its_stored_keys() {
        let cache = Cache::new();
        cache
            .write_static(
                "build",
                None,
                &crate::cache::Origin::Put,
                "status",
                Value::String("ok".into()),
                Some(300),
            )
            .unwrap();
        cache
            .write_static(
                "build:cache",
                None,
                &crate::cache::Origin::Put,
                "_.decay",
                Value::Int(2),
                None,
            )
            .unwrap();

        cache.remove_put("build", None, "status");
        assert!(
            cache
                .stored_keys("build", None, &crate::cache::Origin::Put, "status")
                .is_none()
        );
        assert_eq!(
            cache.resolve_decay(
                "build",
                &crate::query::Dir::Global,
                &crate::query::Home::default()
            ),
            2,
            "the prototype stays"
        );

        // Expiry and a re-put without a ttl take them too.
        cache
            .write_static(
                "build",
                None,
                &crate::cache::Origin::Put,
                "a",
                Value::Int(1),
                Some(5),
            )
            .unwrap();
        cache.evict_put("build", None, "a");
        assert!(
            cache
                .stored_keys("build", None, &crate::cache::Origin::Put, "a")
                .is_none()
        );
        cache
            .write_static(
                "build",
                None,
                &crate::cache::Origin::Put,
                "b",
                Value::Int(1),
                Some(5),
            )
            .unwrap();
        cache
            .write_static(
                "build",
                None,
                &crate::cache::Origin::Put,
                "b",
                Value::Int(2),
                None,
            )
            .unwrap();
        assert!(
            cache
                .stored_keys("build", None, &crate::cache::Origin::Put, "b")
                .is_none()
        );
    }

    /// A `--ttl` put's interval belongs to its own address stamp: a later
    /// no-ttl put at another address does not inherit it, so the entry is not
    /// counted stale on the first address's account.
    #[tokio::test(start_paused = true)]
    async fn a_ttl_put_does_not_make_the_put_map_expire() {
        let cache = Cache::new();
        cache
            .write_static(
                "git",
                Some("/repo"),
                &crate::cache::Origin::Put,
                "a",
                Value::Int(1),
                Some(1),
            )
            .unwrap();
        cache
            .write_static(
                "git",
                Some("/repo"),
                &crate::cache::Origin::Put,
                "b",
                Value::Int(2),
                None,
            )
            .unwrap();
        tokio::time::advance(std::time::Duration::from_secs(5)).await;
        assert!(!cache.get_entry("git", Some("/repo")).unwrap().is_stale());
    }
    fn put_at(cache: &Cache, node: &str, value: Value, ttl: Option<u64>) {
        cache
            .write_static("k", None, &crate::cache::Origin::Put, node, value, ttl)
            .unwrap();
    }

    fn obj(pairs: &[(&str, Value)]) -> Value {
        Value::Object(
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect(),
        )
    }

    /// A cache with a watcher on `k` and a memo of `k.x` whose hash is live.
    fn watched_with_memo() -> (Cache, crate::watcher_registry::Subscription) {
        let watchers = Arc::new(crate::watcher_registry::WatcherRegistry::new());
        let cache = Cache::with_watchers(watchers.clone());
        let woken = watchers.subscribe("k", None);
        put_at(&cache, "x", Value::Int(1), None);
        cache.write_memo(
            "k",
            None,
            "x",
            crate::cache::MemoWrite {
                data: Some(Value::Int(1)),
                hash: "0123456789abcdef".into(),
                watch: Vec::new(),
                ttl_secs: None,
                log: Vec::new(),
            },
        );
        let mut woken = woken;
        while woken.try_recv().is_ok() {}
        (cache, woken)
    }

    /// An equal put wakes no watcher and drops no memo; a different one does
    /// both.
    #[test]
    fn an_equal_put_notifies_nobody_and_keeps_the_memo() {
        let (cache, mut woken) = watched_with_memo();
        put_at(&cache, "x", Value::Int(1), None);
        assert!(woken.try_recv().is_err(), "an equal put wakes no watcher");
        assert!(
            cache.drop_memo_hash("k", None, "x"),
            "the memo's hash stayed"
        );

        let (cache, mut woken) = watched_with_memo();
        put_at(&cache, "x", Value::Int(2), None);
        assert!(
            woken.try_recv().is_ok(),
            "a different put wakes the watcher"
        );
        assert!(!cache.drop_memo_hash("k", None, "x"), "its hash went");
    }

    /// The stamp moves forward on an equal put: a put near the end of its ttl
    /// is live again.
    #[tokio::test(start_paused = true)]
    async fn an_equal_put_renews_its_ttl() {
        let (cache, mut woken) = watched_with_memo();
        put_at(&cache, "t", Value::Int(1), Some(10));
        while woken.try_recv().is_ok() {}
        tokio::time::advance(std::time::Duration::from_secs(8)).await;
        let age = |c: &Cache| c.get_entry("k", None).unwrap().puts["t"].age_ms();
        assert!(age(&cache) >= 8000);
        put_at(&cache, "t", Value::Int(1), Some(10));
        assert!(age(&cache) < 1000, "the expiry moved forward");
        assert!(woken.try_recv().is_err(), "and nobody was told");
        // Another ttl is a different put.
        put_at(&cache, "t", Value::Int(1), Some(20));
        assert!(woken.try_recv().is_ok());
    }

    /// `null` leaves are absent, so a repeated put holding them is equal; the
    /// comparison is with the put layer at that address, not what a read of
    /// it merges.
    #[test]
    fn nulls_normalise_and_only_the_put_at_the_address_counts() {
        let (cache, mut woken) = watched_with_memo();
        let stated = |v: &serde_json::Value| Value::from_json(v).unwrap();
        let with_null = stated(&serde_json::json!({"a": 1, "b": null}));
        put_at(&cache, "n", with_null.clone(), None);
        while woken.try_recv().is_ok() {}
        put_at(&cache, "n", with_null, None);
        assert!(woken.try_recv().is_err(), "equal after normalisation");
        // A deeper put makes the value at `n` differ from what a repeat states.
        put_at(&cache, "n.a", Value::Int(5), None);
        while woken.try_recv().is_ok() {}
        put_at(&cache, "n", obj(&[("a", Value::Int(1))]), None);
        assert!(woken.try_recv().is_ok(), "replaces the deeper put");
        // Equal data, but the stamp is at a parent: not the same address.
        put_at(&cache, "n.a", Value::Int(1), None);
        while woken.try_recv().is_ok() {}
        put_at(&cache, "n.a", Value::Int(1), None);
        assert!(woken.try_recv().is_err());
    }

    /// A Source storing the result it holds, under the schedule it carries,
    /// wakes no watcher; a changed result does.
    #[test]
    fn a_source_storing_an_equal_result_notifies_nobody() {
        let watchers = Arc::new(crate::watcher_registry::WatcherRegistry::new());
        let cache = Cache::with_watchers(watchers.clone());
        let mut woken = watchers.subscribe("p", None);
        let store = |v: &str| {
            cache.put_source(
                "p",
                None,
                "s",
                make_fields(&[("f", v)]),
                &crate::provider::Schedule::default(),
                None,
            )
        };
        store("a");
        assert!(woken.try_recv().is_ok());
        store("a");
        assert!(woken.try_recv().is_err(), "equal result");
        store("b");
        assert!(woken.try_recv().is_ok(), "changed result");
    }
}

//! `history` op, `:history` facet, and `:comb:source:persist` / `:eval:memo:persist` on-demand SQLite reads.
//!
//! All SQLite reads here run on demand (never on the warm-read hot path) and
//! execute on Tokio's blocking pool when invoked from async server handlers.

use super::Ctx;
use crate::persist::{HistoryQuery, PersistManager};
use crate::protocol::Response;
use crate::provider::registry::ProviderRegistry;
use crate::query::{Dir, QueryPlan};
use libbeachcomber::key::Facet;
use libbeachcomber::protocol::HistoryEntry;
use serde_json::{Map as JsonMap, Value as Json};
use std::sync::Arc;

/// Default number of samples returned by `Request::History` and `:history`.
pub(crate) const DEFAULT_HISTORY_LIMIT: usize = 50;

/// Resolve `(db_layer, db_key, default_store)` from a canonical `(base, field)`
/// and an optional requested layer string.
fn resolve_layer_and_key(
    registry: &ProviderRegistry,
    base: &str,
    field: &str,
    layer: Option<&str>,
) -> (Option<String>, String, Option<String>) {
    let field_key = libbeachcomber::key::join(base, field);
    let source_store = source_persist_store(registry, base, field);

    match layer {
        Some("comb:source" | "source" | "comb:source:persist" | "source:persist") => (
            Some("comb:source".to_string()),
            field_key,
            source_store.flatten(),
        ),
        Some("comb:put:persist" | "comb:persist" | "persist") => {
            (Some("persist".to_string()), field_key, None)
        }
        Some("final:put:persist" | "final:persist") => (
            Some("persist".to_string()),
            libbeachcomber::key::join(&format!("{base}:final"), field),
            None,
        ),
        Some("template:put:persist" | "template:persist") => (
            Some("persist".to_string()),
            libbeachcomber::key::join(&format!("{base}:template"), field),
            None,
        ),
        Some("eval:memo" | "memo" | "eval:memo:persist" | "memo:persist") => {
            (Some("eval:memo".to_string()), field_key, None)
        }
        Some(other) => (Some(other.to_string()), field_key, None),
        None => {
            if let Some(store_opt) = source_store {
                (Some("comb:source".to_string()), field_key, store_opt)
            } else {
                (None, field_key, None)
            }
        }
    }
}

/// Find the configured persist store for `(provider, field)` across the
/// provider's registered Sources.
///
/// Returns:
/// - `None`: no Source of `provider` declares persistence for `field`.
/// - `Some(None)`: persisted to the default store.
/// - `Some(Some(name))`: persisted to named store `name`.
pub(crate) fn source_persist_store(
    registry: &ProviderRegistry,
    provider: &str,
    field: &str,
) -> Option<Option<String>> {
    let field_opt = (!field.is_empty()).then_some(field);
    if !field.is_empty() {
        for source_name in registry.sources_for_key(provider, field) {
            if let Some(source) = registry.source(provider, source_name)
                && let Some(store) = source.persist_store(field_opt)
            {
                return Some(store);
            }
        }
    }
    if let Some(meta) = registry.provider_metadata(provider) {
        for sm in &meta.sources {
            if let Some(source) = registry.source(provider, &sm.name)
                && let Some(store) = source.persist_store(field_opt)
            {
                return Some(store);
            }
        }
    }
    None
}

/// Whether `provider` has any Source with persistence enabled.
pub(crate) fn provider_has_persist(registry: &ProviderRegistry, provider: &str) -> bool {
    registry.provider_metadata(provider).is_some_and(|meta| {
        meta.sources.iter().any(|sm| {
            registry
                .source(provider, &sm.name)
                .is_some_and(|s| s.has_persist())
        })
    })
}

/// Return persisted field names for `source` of `provider`. For
/// `ResultSpec::Whole` sources without an explicit `fields` allowlist,
/// discovers recorded field names on demand from SQLite.
pub(crate) fn source_persisted_fields(
    mgr: &PersistManager,
    source: &dyn crate::provider::Source,
    provider: &str,
    source_name: &str,
) -> Vec<String> {
    let fields = source.persisted_fields();
    if !fields.is_empty() || !source.has_persist() {
        return fields;
    }
    let store_opt = source.persist_store(None).flatten();
    mgr.discover_source_fields(store_opt.as_deref(), provider, source_name)
}

/// Map a `:history` layer facet (`split_history_layer`) to its canonical layer string.
fn facet_to_layer_name(facet: Option<Facet>) -> Option<&'static str> {
    match facet {
        None => None,
        Some(Facet::Source | Facet::SourcePersist) => Some("comb:source"),
        Some(Facet::Persist) => Some("comb:persist"),
        Some(Facet::Memo | Facet::MemoPersist) => Some("eval:memo"),
        Some(Facet::FinalPersist) => Some("final:persist"),
        Some(Facet::TemplatePersist) => Some("template:persist"),
        _ => None,
    }
}

/// Execute a history query against `mgr`, resolving layer/store defaults and
/// walking ancestor paths nearest-first. Shared by `Request::History`,
/// `:history` facet reads, and daemon-side `_.history(...)`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn query_history_entries(
    mgr: &PersistManager,
    registry: &ProviderRegistry,
    key: &str,
    path: Option<&str>,
    layer: Option<&str>,
    store: Option<&str>,
    limit: usize,
    since_ms: Option<u64>,
    until_ms: Option<u64>,
) -> Result<Vec<HistoryEntry>, String> {
    let (head, field) = libbeachcomber::key::split_key(key)?;
    libbeachcomber::key::check_head(head)?;
    // A `:stats` head names a run-time series, not a value layer.
    if let Some((base, layer, _)) = libbeachcomber::key::split_stats_layer(head) {
        let at = Dir::requested(path, registry.home())?.into_address();
        let window = (limit, since_ms, until_ms);
        return Ok(stats_history(
            mgr, registry, base, layer, &field, at, store, window,
        ));
    }
    let (base, facet_layer) = match libbeachcomber::key::split_history_layer(head) {
        Some((b, f)) => (b, facet_to_layer_name(f)),
        None => {
            let (b, _) = libbeachcomber::key::split_facet(head)?;
            (b, None)
        }
    };
    let effective_layer = layer.or(facet_layer);
    let resolved_path = Dir::requested(path, registry.home())?.into_address();

    let (db_layer, db_key, inferred_store) =
        resolve_layer_and_key(registry, base, &field, effective_layer);

    let effective_store = store.map(str::to_string).or(inferred_store);

    let run_query = |store_override: Option<String>, layer_override: Option<String>| {
        let q = HistoryQuery {
            key: db_key.clone(),
            path: resolved_path.clone(),
            layer: layer_override,
            source_name: None,
            store: store_override,
            limit,
            since_ms,
            until_ms,
        };
        mgr.query_history(&q)
    };

    let mut samples = if let Some(s) = effective_store {
        run_query(Some(s), db_layer.clone())
    } else {
        // Try default store first; if empty, check remaining stores (e.g. "history")
        // so bare `:history` / `comb persist --store history` reads work without
        // requiring the caller to repeat the store name.
        let mut found = run_query(None, db_layer.clone());
        if found.is_empty() {
            for name in mgr.store_names() {
                found = run_query(Some(name.to_string()), db_layer.clone());
                if !found.is_empty() {
                    break;
                }
            }
        }
        found
    };

    // Bare query with no explicit layer that found nothing under inferred
    // "comb:source" falls back to `:comb:persist` ("persist").
    if samples.is_empty() && effective_layer.is_none() && db_layer.as_deref() == Some("comb:source")
    {
        if let Some(s) = store {
            samples = run_query(Some(s.to_string()), Some("persist".to_string()));
        } else {
            samples = run_query(None, Some("persist".to_string()));
            if samples.is_empty() {
                for name in mgr.store_names() {
                    samples = run_query(Some(name.to_string()), Some("persist".to_string()));
                    if !samples.is_empty() {
                        break;
                    }
                }
            }
        }
    }

    Ok(samples
        .into_iter()
        .map(|s| HistoryEntry {
            at: s.at,
            value: s.value,
        })
        .collect())
}

/// `key` with a bare `:stats` head (`p:stats.f`, `p:stats:history.f`) made
/// the head of the layer that answers a read of `p.f` from `path` now
/// ([`super::stats_facet::answering_stats_layer`]); `None` when nothing timed
/// answers (a put, a config seed, a template with no memo). Any other key is
/// returned as it is.
pub(crate) fn explicit_stats_key(
    cache: &crate::cache::Cache,
    registry: &ProviderRegistry,
    key: &str,
    path: Option<&str>,
) -> Result<Option<String>, String> {
    let (head, field) = libbeachcomber::key::split_key(key)?;
    let Some((base, None, history)) = libbeachcomber::key::split_stats_layer(head) else {
        return Ok(Some(key.to_string()));
    };
    let requested = Dir::requested(path, registry.home())?;
    let segments: Vec<String> = libbeachcomber::key::segments(&field)
        .into_iter()
        .map(|s| s.to_string())
        .collect();
    let layer =
        super::stats_facet::answering_stats_layer(cache, registry, base, &segments, &requested);
    Ok(layer.map(|layer| {
        let facet = match layer {
            Facet::Memo => "eval:memo:stats",
            _ => "comb:source:stats",
        };
        let suffix = if history { ":history" } else { "" };
        libbeachcomber::key::join(&format!("{base}:{facet}{suffix}"), &field)
    }))
}

/// The stored samples of the series a `:stats` head names for `field`:
/// `:comb:source:stats` the run of the Source that owns it (every field of a
/// Source shares one), `:eval:memo:stats` the memo's renders. Each is read from the store its settings name, unless
/// `store` names one.
#[allow(clippy::too_many_arguments)]
fn stats_history(
    mgr: &PersistManager,
    registry: &ProviderRegistry,
    base: &str,
    layer: Option<Facet>,
    field: &str,
    path: Option<String>,
    store: Option<&str>,
    (limit, since_ms, until_ms): (usize, Option<u64>, Option<u64>),
) -> Vec<HistoryEntry> {
    let query = |layer: &str, key: String, source_name: &str, default_store: &str| {
        mgr.query_history(&HistoryQuery {
            key,
            path: path.clone(),
            layer: Some(layer.to_string()),
            source_name: Some(source_name.to_string()),
            store: Some(store.unwrap_or(default_store).to_string()),
            limit,
            since_ms,
            until_ms,
        })
    };
    let memo = || {
        let key = libbeachcomber::key::join(base, field);
        query("memo:stats", key, "", &registry.daemon_stats().store)
    };
    let source = || {
        let segments = libbeachcomber::key::segments(field);
        super::stats_facet::stats_owners(registry, base, &segments)
            .into_iter()
            .flatten()
            .map(|owner| {
                let store = registry
                    .source_at(base, owner, path.as_deref())
                    .map_or_else(
                        || registry.daemon_stats().store.clone(),
                        |s| s.metadata().stats.store.clone(),
                    );
                query("stats", format!("{base}.{owner}"), owner, &store)
            })
            .find(|samples| !samples.is_empty())
            .unwrap_or_default()
    };
    // A bare head is made explicit first ([`explicit_stats_key`]).
    let samples = match layer {
        Some(Facet::Memo) => memo(),
        _ => source(),
    };
    samples
        .into_iter()
        .map(|s| HistoryEntry {
            at: s.at,
            value: s.value,
        })
        .collect()
}

/// Handle `Request::History`.
#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_history(
    ctx: &Ctx,
    registry: &Arc<ProviderRegistry>,
    key: &str,
    path: Option<&str>,
    layer: Option<&str>,
    store: Option<&str>,
    limit: Option<u64>,
    since_ms: Option<u64>,
    until_ms: Option<u64>,
) -> Response {
    let max_rows = ctx.config.daemon().max_history_rows();
    let effective_limit = limit
        .map(|n| usize::try_from(n).unwrap_or(usize::MAX))
        .unwrap_or(DEFAULT_HISTORY_LIMIT)
        .min(max_rows);

    let Some(mgr) = ctx.cache.persist_manager() else {
        return Response::ok(Json::Array(Vec::new()), 0);
    };

    let key = match explicit_stats_key(&ctx.cache, registry, key, path) {
        Ok(Some(key)) => key,
        Ok(None) => return Response::ok(Json::Array(Vec::new()), 0),
        Err(e) => return Response::error(e),
    };
    let registry = Arc::clone(registry);
    let path = path.map(str::to_string);
    let layer = layer.map(str::to_string);
    let store = store.map(str::to_string);

    let result = tokio::task::spawn_blocking(move || {
        query_history_entries(
            &mgr,
            &registry,
            &key,
            path.as_deref(),
            layer.as_deref(),
            store.as_deref(),
            effective_limit,
            since_ms,
            until_ms,
        )
    })
    .await;

    match result {
        Ok(Ok(entries)) => match serde_json::to_value(&entries) {
            Ok(data) => Response::ok(data, 0),
            Err(e) => Response::error(format!("history: failed to serialize entries: {e}")),
        },
        Ok(Err(e)) => Response::error(e),
        Err(e) => Response::error(format!("history query failed: {e}")),
    }
}

/// Walk `segments` into a JSON value (supporting array index subscripts like `0`
/// and object member names).
fn walk_json<'a>(mut cur: &'a Json, segments: &[String]) -> Option<&'a Json> {
    for seg in segments {
        match cur {
            Json::Array(items) => {
                let idx: usize = seg.parse().ok()?;
                cur = items.get(idx)?;
            }
            Json::Object(map) => {
                cur = map.get(seg)?;
            }
            _ => return None,
        }
    }
    Some(cur)
}

/// Handle `comb get <p>:history[.addr]` (and `<p>:<layer>:history[.addr]`).
pub(super) async fn handle_history_facet(
    ctx: &Ctx,
    registry: &Arc<ProviderRegistry>,
    raw_key: &str,
    plan: &QueryPlan,
) -> Response {
    let Some(mgr) = ctx.cache.persist_manager() else {
        return Response::miss();
    };
    let head = libbeachcomber::key::head_of(raw_key);
    if libbeachcomber::key::split_stats_layer(head).is_some() {
        let limit = DEFAULT_HISTORY_LIMIT.min(ctx.config.daemon().max_history_rows());
        let dir = plan.requested_path.address().map(str::to_string);
        let key = match explicit_stats_key(&ctx.cache, registry, raw_key, dir.as_deref()) {
            Ok(Some(key)) => key,
            Ok(None) => return Response::miss(),
            Err(e) => return Response::error(e),
        };
        let registry = Arc::clone(registry);
        let found = tokio::task::spawn_blocking(move || {
            query_history_entries(
                &mgr,
                &registry,
                &key,
                dir.as_deref(),
                None,
                None,
                limit,
                None,
                None,
            )
        })
        .await;
        return match found {
            Ok(Ok(entries)) if entries.is_empty() => Response::miss(),
            Ok(Ok(entries)) => serde_json::to_value(&entries)
                .map_or_else(|e| Response::error(e.to_string()), |v| Response::ok(v, 0)),
            Ok(Err(e)) => Response::error(e),
            Err(e) => Response::error(format!("history facet query failed: {e}")),
        };
    }
    let layer_str = libbeachcomber::key::split_history_layer(head)
        .and_then(|(_, f)| facet_to_layer_name(f))
        .map(str::to_string);
    let limit = DEFAULT_HISTORY_LIMIT.min(ctx.config.daemon().max_history_rows());
    let provider = plan.provider.clone();
    let target_path = plan.target.path.clone();
    let dir = plan.requested_path.address().map(str::to_string);
    let registry = Arc::clone(registry);

    let result = tokio::task::spawn_blocking(move || -> Result<Option<Json>, String> {
        // Whole-provider query (`battery:history`): merge persisted child fields into an object.
        if target_path.is_empty() {
            let mut tree = JsonMap::new();
            if let Some(meta) = registry.provider_metadata(&provider) {
                for sm in &meta.sources {
                    if let Some(source) = registry.source(&provider, &sm.name) {
                        for field in
                            source_persisted_fields(&mgr, source.as_ref(), &provider, &sm.name)
                        {
                            if tree.contains_key(&field) {
                                continue;
                            }
                            let key = libbeachcomber::key::join(&provider, &field);
                            let entries = query_history_entries(
                                &mgr,
                                &registry,
                                &key,
                                dir.as_deref(),
                                layer_str.as_deref(),
                                None,
                                limit,
                                None,
                                None,
                            )?;
                            if !entries.is_empty()
                                && let Ok(v) = serde_json::to_value(&entries)
                            {
                                tree.insert(field, v);
                            }
                        }
                    }
                }
            }
            return Ok((!tree.is_empty()).then_some(Json::Object(tree)));
        }

        // Try longest-to-shortest prefix of `target_path` so subscript indexing
        // like `metric:comb:persist:history.val[0].value` works cleanly.
        for split in (1..=target_path.len()).rev() {
            let addr = libbeachcomber::key::format_address(&target_path[..split]);
            let key = libbeachcomber::key::join(&provider, &addr);
            let entries = query_history_entries(
                &mgr,
                &registry,
                &key,
                dir.as_deref(),
                layer_str.as_deref(),
                None,
                limit,
                None,
                None,
            )?;
            if !entries.is_empty() {
                let arr = serde_json::to_value(&entries)
                    .map_err(|e| format!("history: serialize failed: {e}"))?;
                if split == target_path.len() {
                    return Ok(Some(arr));
                }
                return Ok(walk_json(&arr, &target_path[split..]).cloned());
            }
        }
        Ok(None)
    })
    .await;

    match result {
        Ok(Ok(Some(data))) => Response::ok(data, 0),
        Ok(Ok(None)) => Response::miss(),
        Ok(Err(e)) => Response::error(e),
        Err(e) => Response::error(format!("history facet query failed: {e}")),
    }
}

/// Query the latest persisted `:comb:source` value for `(provider, field)` from
/// its configured store, returning `(value, recorded_at_ms, matched_path)`.
pub(crate) fn query_latest_field_with_path(
    mgr: &PersistManager,
    registry: &ProviderRegistry,
    provider: &str,
    field: &str,
    path: Option<&str>,
) -> Option<(Json, u64, Option<String>)> {
    let store_opt = source_persist_store(registry, provider, field)?;
    let key = libbeachcomber::key::join(provider, field);
    mgr.query_latest_with_path(store_opt.as_deref(), "comb:source", &key, path)
}

/// Query the latest persisted `:comb:source` value for `(provider, field)` from
/// its configured store, returning `(value, recorded_at_ms)`.
pub(crate) fn query_latest_field(
    mgr: &PersistManager,
    registry: &ProviderRegistry,
    provider: &str,
    field: &str,
    path: Option<&str>,
) -> Option<(Json, u64)> {
    query_latest_field_with_path(mgr, registry, provider, field, path).map(|(v, at, _)| (v, at))
}

/// Query `:comb:source:persist` for a field target (supporting nested segments inside a
/// persisted object field), returning `(value, recorded_at_ms, matched_path)`.
pub(crate) fn query_latest_field_target_with_path(
    mgr: &PersistManager,
    registry: &ProviderRegistry,
    provider: &str,
    target_path: &[String],
    path: Option<&str>,
) -> Option<(Json, u64, Option<String>)> {
    for split in (1..=target_path.len()).rev() {
        let addr = libbeachcomber::key::format_address(&target_path[..split]);
        if let Some((val, at, matched_path)) =
            query_latest_field_with_path(mgr, registry, provider, &addr, path)
        {
            if split == target_path.len() {
                return Some((val, at, matched_path));
            }
            if let Some(nested) = walk_json(&val, &target_path[split..]) {
                return Some((nested.clone(), at, matched_path));
            }
        }
    }
    None
}

/// Query `:comb:source:persist` for a whole provider or field path (supporting nested
/// segments inside a persisted object field).
pub(crate) fn query_latest_for_target(
    mgr: &PersistManager,
    registry: &ProviderRegistry,
    provider: &str,
    target_path: &[String],
    path: Option<&str>,
) -> Option<(Json, u64)> {
    if target_path.is_empty() {
        let meta = registry.provider_metadata(provider)?;
        let mut obj = JsonMap::new();
        let mut oldest_recorded_at: Option<u64> = None;
        for sm in &meta.sources {
            if let Some(source) = registry.source(provider, &sm.name) {
                for field in source_persisted_fields(mgr, source.as_ref(), provider, &sm.name) {
                    if obj.contains_key(&field) {
                        continue;
                    }
                    if let Some((val, at)) =
                        query_latest_field(mgr, registry, provider, &field, path)
                    {
                        obj.insert(field, val);
                        oldest_recorded_at =
                            Some(oldest_recorded_at.map_or(at, |prev| prev.min(at)));
                    }
                }
            }
        }
        if obj.is_empty() {
            return None;
        }
        return Some((Json::Object(obj), oldest_recorded_at.unwrap_or(0)));
    }

    for split in (1..=target_path.len()).rev() {
        let addr = libbeachcomber::key::format_address(&target_path[..split]);
        if let Some((val, at)) = query_latest_field(mgr, registry, provider, &addr, path) {
            if split == target_path.len() {
                return Some((val, at));
            }
            if let Some(nested) = walk_json(&val, &target_path[split..]) {
                return Some((nested.clone(), at));
            }
        }
    }
    None
}

/// Handle explicit `comb get <p>:source:persist[.addr]` / `<p>:comb:source:persist[.addr]`.
pub(super) async fn handle_source_persist_facet(
    ctx: &Ctx,
    registry: &Arc<ProviderRegistry>,
    plan: &QueryPlan,
) -> Response {
    let Some(mgr) = ctx.cache.persist_manager() else {
        return Response::miss();
    };
    let provider = plan.provider.clone();
    let target_path = plan.target.path.clone();
    let dir = plan.requested_path.address().map(str::to_string);
    let registry = Arc::clone(registry);

    let result = tokio::task::spawn_blocking(move || {
        query_latest_for_target(&mgr, &registry, &provider, &target_path, dir.as_deref())
    })
    .await;

    match result {
        Ok(Some((val, recorded_at))) => {
            let age_ms = u128::from(crate::persist::now_ms().saturating_sub(recorded_at));
            Response::ok(val, age_ms)
        }
        Ok(None) => Response::miss(),
        Err(e) => Response::error(format!("source:persist query failed: {e}")),
    }
}

/// Query the latest persisted `:eval:memo` value for `(provider, field)` across
/// all configured stores, returning `(value, recorded_at_ms)`.
pub(crate) fn query_memo_persist_field(
    mgr: &PersistManager,
    provider: &str,
    field: &str,
    path: Option<&str>,
) -> Option<(Json, u64)> {
    let key = libbeachcomber::key::join(provider, field);
    let mut best: Option<(Json, u64)> = None;
    for store_name in mgr.store_names() {
        if let Some((val, at)) = mgr.query_latest(Some(store_name), "eval:memo", &key, path)
            && best.as_ref().is_none_or(|(_, prev_at)| at >= *prev_at)
        {
            best = Some((val, at));
        }
    }
    best
}

/// Query `:eval:memo:persist` for a whole provider or field path (supporting
/// nested segments inside a persisted memo object).
pub(crate) fn query_memo_persist_for_target(
    mgr: &PersistManager,
    provider: &str,
    target_path: &[String],
    path: Option<&str>,
) -> Option<(Json, u64)> {
    if target_path.is_empty() {
        let prefix = format!("{provider}.");
        let mut fields = Vec::new();
        for memo in mgr.load_all_memos() {
            if let Some(field) = memo.key.strip_prefix(&prefix)
                && !fields.iter().any(|f| f == field)
            {
                fields.push(field.to_string());
            }
        }
        let mut obj = JsonMap::new();
        let mut oldest_recorded_at: Option<u64> = None;
        for field in fields {
            if let Some((val, at)) = query_memo_persist_field(mgr, provider, &field, path) {
                obj.insert(field, val);
                oldest_recorded_at = Some(oldest_recorded_at.map_or(at, |prev| prev.min(at)));
            }
        }
        if obj.is_empty() {
            return None;
        }
        return Some((Json::Object(obj), oldest_recorded_at.unwrap_or(0)));
    }

    for split in (1..=target_path.len()).rev() {
        let addr = libbeachcomber::key::format_address(&target_path[..split]);
        if let Some((val, at)) = query_memo_persist_field(mgr, provider, &addr, path) {
            if split == target_path.len() {
                return Some((val, at));
            }
            if let Some(nested) = walk_json(&val, &target_path[split..]) {
                return Some((nested.clone(), at));
            }
        }
    }
    None
}

/// Handle explicit `comb get <p>:memo:persist[.addr]` / `<p>:eval:memo:persist[.addr]`.
pub(super) async fn handle_memo_persist_facet(ctx: &Ctx, plan: &QueryPlan) -> Response {
    let Some(mgr) = ctx.cache.persist_manager() else {
        return Response::miss();
    };
    let provider = plan.provider.clone();
    let target_path = plan.target.path.clone();
    let dir = plan.requested_path.address().map(str::to_string);

    let result = tokio::task::spawn_blocking(move || {
        query_memo_persist_for_target(&mgr, &provider, &target_path, dir.as_deref())
    })
    .await;

    match result {
        Ok(Some((val, recorded_at))) => {
            let age_ms = u128::from(crate::persist::now_ms().saturating_sub(recorded_at));
            Response::ok(val, age_ms)
        }
        Ok(None) => Response::miss(),
        Err(e) => Response::error(format!("memo:persist query failed: {e}")),
    }
}

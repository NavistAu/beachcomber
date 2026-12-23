//! `put` and `memo`: writing static records and memoised template values.

use super::Ctx;
use crate::cache::Cache;
use crate::protocol::Response;
use crate::provider::registry::ProviderRegistry;
use crate::scheduler::SchedulerHandle;
use libbeachcomber::protocol::{Level, LogLine};
use std::sync::Arc;

/// A request's `ttl`: whole seconds and at least one, or none. One reading
/// for a `put` and a `memo`.
pub(super) fn parse_ttl(ttl: Option<&str>) -> Result<Option<u64>, String> {
    let Some(t) = ttl else {
        return Ok(None);
    };
    let d = libbeachcomber::duration::parse(t)
        .ok_or_else(|| format!("ttl: {}", libbeachcomber::duration::refuse_parse(t)))?;
    libbeachcomber::duration::whole_seconds(d)
        .map(Some)
        .map_err(|e| format!("ttl: {e}"))
}

/// What a `memo` request writes, checked: the provider, the directory, the
/// leaf's canonical address and the memo; or why it is refused. The key is
/// a provider's field, never a facet or a bare provider; the hash sixteen
/// lowercase hex digits; each watch path absolute; the ttl as a `put`'s.
#[allow(clippy::too_many_arguments)]
pub(super) fn memo_write(
    key: &str,
    path: Option<&str>,
    hash: &str,
    data: Option<&serde_json::Value>,
    watch: &[String],
    ttl: Option<&str>,
    log: &[libbeachcomber::protocol::LogLine],
    home: &crate::query::Home,
) -> Result<(String, Option<String>, String, crate::cache::MemoWrite), String> {
    let (provider, field) = libbeachcomber::key::split_key(key)?;
    libbeachcomber::key::check_head(provider)?;
    if libbeachcomber::key::split_facet(provider)?.1.is_some() {
        return Err(format!(
            "memo takes a provider.field key, not a facet: {key}"
        ));
    }
    if field.is_empty() {
        return Err(format!(
            "memo takes a provider.field key: {key} names no field"
        ));
    }
    if libbeachcomber::key::segments(&field).len() > crate::provider::MAX_JSON_DEPTH {
        return Err(format!(
            "memo key is nested too deeply (limit {} segments)",
            crate::provider::MAX_JSON_DEPTH
        ));
    }
    let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    if hash.len() != 16 || !hash.bytes().all(hex) {
        return Err(format!(
            "invalid memo hash: {hash} (sixteen lowercase hex digits)"
        ));
    }
    if let Some(relative) = watch
        .iter()
        .find(|p| !std::path::Path::new(p).is_absolute())
    {
        return Err(format!("a memo's watch paths are absolute: {relative}"));
    }
    let ttl_secs = parse_ttl(ttl)?;
    let path = crate::query::Dir::requested(path, home)?.into_address();
    let write = crate::cache::MemoWrite {
        data: data.and_then(crate::provider::Value::from_json),
        hash: hash.to_string(),
        watch: watch.to_vec(),
        ttl_secs,
        log: log.to_vec(),
    };
    Ok((provider.to_string(), path, field, write))
}

/// Whether an object anywhere in `data` has a member named `_`.
fn names_underscore(data: &serde_json::Value) -> bool {
    match data {
        serde_json::Value::Object(map) => map
            .iter()
            .any(|(k, v)| libbeachcomber::key::field_error(k).is_some() || names_underscore(v)),
        serde_json::Value::Array(items) => items.iter().any(names_underscore),
        _ => false,
    }
}

/// A `put`: the request's handling.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn put(
    cache: &Arc<Cache>,
    registry: &Arc<ProviderRegistry>,
    scheduler: &SchedulerHandle,
    acl: &Arc<libbeachcomber::acl::AclStore>,
    principal: &str,
    peer: Option<libbeachcomber::acl::PeerInfo>,
    key: &str,
    data: &serde_json::Value,
    ttl: Option<&str>,
    path: Option<&str>,
    persist: bool,
    store_name: Option<&str>,
) -> Response {
    put_inner(
        cache, registry, scheduler, acl, principal, peer, key, data, ttl, path, persist,
        store_name, true,
    )
    .await
}

/// Replay a persisted overlay at daemon startup: validates and seeds `cache` +
/// `scheduler` without re-writing to SQLite (avoiding cross-store duplication).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn put_replay(
    cache: &Arc<Cache>,
    registry: &Arc<ProviderRegistry>,
    scheduler: &SchedulerHandle,
    acl: &Arc<libbeachcomber::acl::AclStore>,
    key: &str,
    data: &serde_json::Value,
    ttl: Option<&str>,
    path: Option<&str>,
    store_name: Option<&str>,
) -> Response {
    put_inner(
        cache,
        registry,
        scheduler,
        acl,
        "tier:persist",
        None,
        key,
        data,
        ttl,
        path,
        true,
        store_name,
        false,
    )
    .await
}

fn format_acl_deny(rule_id: &str, reason: &str) -> String {
    if reason.contains(rule_id) {
        reason.to_string()
    } else {
        format!("denied by {rule_id}: {reason}")
    }
}

/// Collect all leaf field addresses under `at` for an incoming JSON value,
/// tagging whether each leaf is `null` (which deletes any existing value).
fn collect_json_leaves(data: &serde_json::Value, at: &str, out: &mut Vec<(String, bool)>) {
    match data {
        serde_json::Value::Object(map) if !map.is_empty() => {
            for (k, v) in map {
                let child = libbeachcomber::key::push(at, k);
                collect_json_leaves(v, &child, out);
            }
        }
        _ => {
            if !at.is_empty() {
                out.push((at.to_string(), data.is_null()));
            }
        }
    }
}

/// Collect all leaf field addresses under `at` for an existing cached [`crate::provider::Value`].
fn collect_value_leaves(value: &crate::provider::Value, at: &str, out: &mut Vec<String>) {
    match value {
        crate::provider::Value::Object(map) if !map.is_empty() => {
            for (k, v) in map {
                let child = libbeachcomber::key::push(at, k);
                collect_value_leaves(v, &child, out);
            }
        }
        _ => {
            if !at.is_empty() {
                out.push(at.to_string());
            }
        }
    }
}

/// Authorize a single `(provider, canonical_facet, field, path)` target.
#[allow(clippy::too_many_arguments)]
fn authorize_one(
    acl: &libbeachcomber::acl::AclStore,
    principal: &str,
    peer: Option<&libbeachcomber::acl::PeerInfo>,
    action: libbeachcomber::acl::Action,
    provider: &str,
    canonical_facet: &str,
    field: &str,
    path: Option<&str>,
) -> Result<(), String> {
    let req = libbeachcomber::acl::AclRequest {
        principal,
        action,
        provider,
        facet: Some(canonical_facet),
        field,
        path,
        peer: peer.cloned(),
        user: None,
    };
    match acl.evaluate(&req) {
        libbeachcomber::acl::Decision::Allow => Ok(()),
        libbeachcomber::acl::Decision::Deny { rule_id, reason } => {
            Err(format_acl_deny(&rule_id, &reason))
        }
    }
}

/// Atomic pre-write `:acl` authorization: checks the addressed target, every
/// leaf in an incoming JSON object, and any existing descendants in `existing`
/// that would be removed or overwritten.
#[allow(clippy::too_many_arguments)]
fn authorize_put_tree(
    acl: &libbeachcomber::acl::AclStore,
    principal: &str,
    peer: Option<&libbeachcomber::acl::PeerInfo>,
    provider: &str,
    canonical_facet: &str,
    node: &str,
    path: Option<&str>,
    data: &serde_json::Value,
    existing: Option<&crate::provider::Value>,
) -> Result<(), String> {
    use libbeachcomber::acl::Action;
    let action = if data.is_null() {
        Action::Delete
    } else {
        Action::Write
    };

    // 1. Authorize the addressed target itself.
    authorize_one(
        acl,
        principal,
        peer,
        action,
        provider,
        canonical_facet,
        node,
        path,
    )?;

    // 2. For incoming JSON objects, authorize every leaf address under `node`.
    //    `null` members strip/delete existing leaves, so authorize them as `Action::Delete`.
    let mut incoming_leaves = Vec::new();
    if data.is_object() {
        collect_json_leaves(data, node, &mut incoming_leaves);
        for (leaf, is_null) in &incoming_leaves {
            if leaf == node {
                continue;
            }
            let leaf_action = if *is_null {
                Action::Delete
            } else {
                Action::Write
            };
            authorize_one(
                acl,
                principal,
                peer,
                leaf_action,
                provider,
                canonical_facet,
                leaf,
                path,
            )?;
        }
    }

    // 3. For removals (`null`) or replacements of an existing subtree, authorize
    //    every existing descendant leaf that would be removed or overwritten.
    if let Some(before) = existing {
        let mut existing_leaves = Vec::new();
        collect_value_leaves(before, node, &mut existing_leaves);
        for leaf in &existing_leaves {
            if leaf == node {
                continue;
            }
            if !data.is_null()
                && incoming_leaves
                    .iter()
                    .any(|(inc, is_null)| inc == leaf && !*is_null)
            {
                continue;
            }
            authorize_one(
                acl,
                principal,
                peer,
                Action::Delete,
                provider,
                canonical_facet,
                leaf,
                path,
            )?;
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn put_inner(
    cache: &Arc<Cache>,
    registry: &Arc<ProviderRegistry>,
    scheduler: &SchedulerHandle,
    acl: &Arc<libbeachcomber::acl::AclStore>,
    principal: &str,
    peer: Option<libbeachcomber::acl::PeerInfo>,
    key: &str,
    data: &serde_json::Value,
    ttl: Option<&str>,
    path: Option<&str>,
    persist: bool,
    store_name: Option<&str>,
    write_store: bool,
) -> Response {
    // A put key addresses a node: `namespace` or `namespace.node…`,
    // the node in canonical form.
    let (namespace, node) = match libbeachcomber::key::split_key(key) {
        Ok(split) => split,
        Err(msg) => return Response::error(msg),
    };
    if let Err(msg) = libbeachcomber::key::check_head(namespace) {
        return Response::error(msg);
    }
    let node = node.as_str();

    use libbeachcomber::key::Facet;
    let (base, facet) = match libbeachcomber::key::split_facet(namespace) {
        Ok(pair) => pair,
        Err(msg) => return Response::error(msg),
    };

    // Determine target storage namespace and overlay tier (`Origin::Put` vs
    // `Origin::Persist`). `:put` and `:persist` are independent non-destructive
    // tiers: ephemeral `put` shadows `persist` without deleting it.
    let (storage_ns, is_persist) = match facet {
        None | Some(Facet::Comb) => (base.to_string(), persist),
        Some(Facet::Put) => {
            if data.is_null() {
                (base.to_string(), false)
            } else {
                return Response::error(format!(
                    "{base}:put and {base}:source are read-only; write {base}.<node>"
                ));
            }
        }
        Some(Facet::Persist) => (base.to_string(), true),
        Some(Facet::Source) => {
            return Response::error(format!(
                "{base}:put and {base}:source are read-only; write {base}.<node>"
            ));
        }
        Some(Facet::Final) => (format!("{base}:final"), persist),
        Some(Facet::FinalPut) => (format!("{base}:final"), false),
        Some(Facet::FinalPersist) => (format!("{base}:final"), true),
        Some(Facet::Template) => (format!("{base}:template"), persist),
        Some(Facet::TemplatePut) => (format!("{base}:template"), false),
        Some(Facet::TemplatePersist) => (format!("{base}:template"), true),
        Some(Facet::Macro) => (format!("{base}:macro"), persist),
        Some(Facet::Cache) => (format!("{base}:cache"), persist),
        Some(Facet::Memo) => {
            if data.is_null() {
                if let Some(target_store) = store_name {
                    if target_store.trim().is_empty() {
                        return Response::error("put: `store` name must not be empty");
                    }
                    if let Some(mgr) = cache.persist_manager()
                        && mgr.store_path(target_store).is_none()
                    {
                        return Response::error(format!("unknown persist store '{target_store}'"));
                    }
                }
                let effective_path: Option<String> =
                    match crate::query::Dir::requested(path, registry.home()) {
                        Ok(p) => p.into_address(),
                        Err(e) => return Response::error(e),
                    };
                if let Err(msg) = authorize_put_tree(
                    acl,
                    principal,
                    peer.as_ref(),
                    base,
                    "eval:memo",
                    node,
                    effective_path.as_deref(),
                    data,
                    None,
                ) {
                    return Response::error(msg);
                }
                cache.evict_memo(base, effective_path.as_deref(), node);
                if let Some(mgr) = cache.persist_manager() {
                    let canonical_key = libbeachcomber::key::join(base, node);
                    let store_owned = store_name.map(str::to_string);
                    let path_owned = effective_path;
                    let _ = tokio::task::spawn_blocking(move || match store_owned.as_deref() {
                        Some(s) => {
                            mgr.remove(Some(s), "eval:memo", &canonical_key, path_owned.as_deref())
                        }
                        None => mgr.remove_all_stores(
                            "eval:memo",
                            &canonical_key,
                            path_owned.as_deref(),
                        ),
                    })
                    .await;
                }
                return Response::miss();
            }
            return Response::error(format!(
                "{base}:memo is written by cache(); edit {base}:template.<f>, or refresh \
                 {base}"
            ));
        }
        Some(Facet::MemoPersist) => {
            if data.is_null() {
                if let Some(target_store) = store_name {
                    if target_store.trim().is_empty() {
                        return Response::error("put: `store` name must not be empty");
                    }
                    if let Some(mgr) = cache.persist_manager()
                        && mgr.store_path(target_store).is_none()
                    {
                        return Response::error(format!("unknown persist store '{target_store}'"));
                    }
                }
                let effective_path: Option<String> =
                    match crate::query::Dir::requested(path, registry.home()) {
                        Ok(p) => p.into_address(),
                        Err(e) => return Response::error(e),
                    };
                if let Err(msg) = authorize_put_tree(
                    acl,
                    principal,
                    peer.as_ref(),
                    base,
                    "eval:memo",
                    node,
                    effective_path.as_deref(),
                    data,
                    None,
                ) {
                    return Response::error(msg);
                }
                if let Some(mgr) = cache.persist_manager() {
                    let canonical_key = libbeachcomber::key::join(base, node);
                    let store_owned = store_name.map(str::to_string);
                    let path_owned = effective_path;
                    let _ = tokio::task::spawn_blocking(move || match store_owned.as_deref() {
                        Some(s) => {
                            mgr.remove(Some(s), "eval:memo", &canonical_key, path_owned.as_deref())
                        }
                        None => mgr.remove_all_stores(
                            "eval:memo",
                            &canonical_key,
                            path_owned.as_deref(),
                        ),
                    })
                    .await;
                }
                return Response::miss();
            }
            return Response::error(format!(
                "{namespace} is read-only and cannot be written directly"
            ));
        }
        Some(Facet::Acl) => {
            let effective_path: Option<String> =
                match crate::query::Dir::requested(path, registry.home()) {
                    Ok(p) => p.into_address(),
                    Err(e) => return Response::error(e),
                };
            if let Err(msg) = authorize_put_tree(
                acl,
                principal,
                peer.as_ref(),
                base,
                "acl",
                node,
                effective_path.as_deref(),
                data,
                None,
            ) {
                return Response::error(msg);
            }
            return Response::error(format!(
                "{namespace} is read-only and cannot be written directly"
            ));
        }
        Some(
            Facet::Eval
            | Facet::EvalLive
            | Facet::TemplateConfig
            | Facet::Config
            | Facet::ConfigProject
            | Facet::ConfigUser
            | Facet::ConfigDitty
            | Facet::ConfigDefault
            | Facet::SourcePersist
            | Facet::History
            | Facet::Stats,
        ) => {
            return Response::error(format!(
                "{namespace} is read-only and cannot be written directly"
            ));
        }
    };
    let namespace = storage_ns.as_str();
    let persist = is_persist;
    if let Some(target_store) = store_name {
        if !persist {
            return Response::error(
                "put: `store` is only valid when `persist` is true (or on a :persist facet)",
            );
        }
        if target_store.trim().is_empty() {
            return Response::error("put: `store` name must not be empty");
        }
        if let Some(mgr) = cache.persist_manager()
            && mgr.store_path(target_store).is_none()
        {
            return Response::error(format!("unknown persist store '{target_store}'"));
        }
    }
    let is_template_facet = matches!(
        facet,
        Some(Facet::Template | Facet::TemplatePut | Facet::TemplatePersist)
    );
    let is_template_macro = is_template_facet && node.starts_with("_.macro.");

    // The `:cache` keys a put may write are the prototype settings
    // (`_.decay`, `_.watch.ttl`, `_.memo.lru`). The rest is derived at a
    // read or stored by the daemon.
    if facet == Some(Facet::Cache) {
        let derived = ["age_ms", "source", "executing"]
            .iter()
            .any(|k| libbeachcomber::key::last(node).as_deref() == Some(k));
        if derived {
            return Response::error(format!("{key} is derived and cannot be written"));
        }
        match node {
            "_.decay" => {
                if !data.is_null()
                    && !data
                        .as_i64()
                        .is_some_and(|n| (1..=crate::scheduler::lifecycle::MAX_DECAY).contains(&n))
                {
                    return Response::error(crate::scheduler::lifecycle::decay_error(
                        key,
                        &data.to_string(),
                    ));
                }
            }
            "_.watch.ttl" => {
                if !data.is_null() && data.as_i64().is_none_or(|n| n < 1) {
                    return Response::error(format!(
                        "{key} must be a positive integer of seconds (got {data})"
                    ));
                }
            }
            "_.memo.lru" => {
                if !data.is_null()
                    && !data
                        .as_i64()
                        .is_some_and(|n| (0..=crate::cache::MAX_MEMO_LRU as i64).contains(&n))
                {
                    return Response::error(format!(
                        "{key} must be an integer from 0 to {} (got {data})",
                        crate::cache::MAX_MEMO_LRU
                    ));
                }
            }
            _ => {
                return Response::error(format!("{key} is written by the daemon"));
            }
        }
    }

    // `_` names no field, at the address or anywhere in what is written
    // there; in `:cache` it is the decay prototype, and in `:template` it
    // holds `_.macro.<name>`.
    if facet != Some(Facet::Cache)
        && !is_template_macro
        && (libbeachcomber::key::segments(node)
            .iter()
            .any(|s| libbeachcomber::key::field_error(s).is_some())
            || names_underscore(data))
    {
        return Response::error(format!(
            "invalid field in {key}: {}",
            libbeachcomber::key::NOT_A_FIELD
        ));
    }

    // A template is linted as a configured one is: one that does not
    // compile is refused. A name no provider has is not, since a later
    // put may make that provider.
    if is_template_facet && !is_template_macro {
        // A var is configuration only, for now: `[client.providers.<p>] var.<name>`.
        let var = crate::shape::seeded::VAR_NODE;
        let at_var = libbeachcomber::key::segments(node)
            .first()
            .map(|s| s.as_ref())
            == Some(var)
            || (node.is_empty() && data.get(var).is_some());
        if at_var {
            return Response::error(format!(
                "{key}: {var} is the vars' node, set in [client.providers.<p>] {var}.<name>; a \
                 put does not write a var"
            ));
        }
        let engine = libbeachcomber::eval::Probe::new(libbeachcomber::engine::engine_env());
        let at = libbeachcomber::key::join(namespace, node);
        if let Some(leaf) = crate::daemon::seed::non_string_template_leaf(data, &at) {
            // The CLI already prefixes the key it put to; name a leaf only
            // when it is below that key.
            let who = if leaf == at {
                String::new()
            } else {
                format!("{leaf} ")
            };
            return Response::error(format!("{who}must be a string (a value expression)"));
        }
        let known = libbeachcomber::eval::Known::default();
        let refused = crate::daemon::seed::lint_template_tree(&engine, data, &at, &known)
            .into_iter()
            .find(|(_, f)| matches!(f, libbeachcomber::eval::Finding::Compile(_)));
        if let Some((leaf, finding)) = refused {
            return Response::error(format!("{leaf}: {finding}"));
        }
    }
    // A macro library is checked as a configured one is: a string,
    // under a name, that compiles and prints nothing.
    if facet == Some(Facet::Macro)
        && let Err(msg) = crate::daemon::seed::check_macro_put(namespace, node, data)
    {
        return Response::error(msg);
    }

    // A key arrives off the socket with no length bound of its own, and
    // every segment of the node is one step of a tree walk. Cap the
    // node at the depth JSON conversion is already capped at, so a
    // pathological key cannot drive the daemon into a stack overflow
    // here or on the next read of what it wrote.
    if libbeachcomber::key::segments(node).len() > crate::provider::MAX_JSON_DEPTH {
        return Response::error(format!(
            "put key is nested too deeply (limit {} segments)",
            crate::provider::MAX_JSON_DEPTH
        ));
    }

    // Resolve optional path — canonicalize if provided. `$HOME`, like a
    // request carrying no path at all, is the global entry.
    let effective_path: Option<String> = match crate::query::Dir::requested(path, registry.home()) {
        Ok(p) => p.into_address(),
        Err(e) => return Response::error(e),
    };

    // Atomic pre-write `:acl` authorization on the effective canonical mutation
    // target, every incoming leaf, and any existing descendants being removed or
    // replaced — strictly before mutating memory or SQLite.
    let canonical_facet = match facet {
        None | Some(Facet::Comb | Facet::Put | Facet::Persist) => {
            if persist {
                "comb:put:persist"
            } else {
                "comb:put"
            }
        }
        Some(Facet::Final | Facet::FinalPut | Facet::FinalPersist) => {
            if persist {
                "final:put:persist"
            } else {
                "final:put"
            }
        }
        Some(Facet::Template | Facet::TemplatePut | Facet::TemplatePersist) => {
            if persist {
                "template:put:persist"
            } else {
                "template:put"
            }
        }
        Some(Facet::Macro) => "macro",
        Some(Facet::Cache) => "cache",
        _ => unreachable!("non-writable facets returned above"),
    };
    let existing_overlay = if persist {
        cache.persist_value(namespace, effective_path.as_deref(), node)
    } else {
        cache.put_value(namespace, effective_path.as_deref(), node)
    };
    if let Err(msg) = authorize_put_tree(
        acl,
        principal,
        peer.as_ref(),
        base,
        canonical_facet,
        node,
        effective_path.as_deref(),
        data,
        existing_overlay.as_ref(),
    ) {
        return Response::error(msg);
    }

    // A ttl is the put's lifecycle: valid for N, stale for N more, then
    // gone. It needs a value to expire.
    if ttl.is_some() && data.is_null() {
        return Response::error("a ttl on an absent value has no meaning");
    }
    let ttl_secs = match parse_ttl(ttl) {
        Ok(secs) => secs,
        Err(msg) => return Response::error(msg),
    };
    let put_written = || crate::scheduler::SchedulerMessage::PutWritten {
        provider: namespace.to_string(),
        path: effective_path.clone(),
        node: node.to_string(),
        ttl_secs,
        persist,
    };

    // `data: null` means "clear the addressed overlay tier" — `put` clears only
    // `:put`, `persist` clears only `:persist`. Neither touches the other.
    let address = libbeachcomber::key::join(namespace, node);
    let store = cache.put_store();
    if data.is_null() {
        if persist {
            cache.remove_persist(namespace, effective_path.as_deref(), node);
            if store.is_some() {
                let cache_bg = Arc::clone(cache);
                let store_owned = store_name.map(str::to_string);
                let address_owned = address.clone();
                let path_owned = effective_path.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    if let Some(store) = cache_bg.put_store() {
                        store.record_in_store(
                            store_owned.as_deref(),
                            &address_owned,
                            path_owned.as_deref(),
                            None,
                        );
                    }
                })
                .await;
            }
        } else {
            cache.remove_put(namespace, effective_path.as_deref(), node);
        }
        scheduler.send(put_written()).await;
        return Response::miss();
    }

    // `MAX_JSON_DEPTH` is counted from the record, not from the
    // namespace: at the root each top-level value is converted on its
    // own (as every other provider ingestion path does), and below the
    // root from the addressed node. A deep node's total tree depth can
    // therefore reach twice the bound — the node is capped at
    // MAX_JSON_DEPTH segments above, the value at MAX_JSON_DEPTH below
    // — which is what keeps the recursion bounded either way.
    //
    // The root's object check runs on the wire JSON, before conversion:
    // `Value::from_json` turns an array into an index-keyed object, so
    // checking afterwards would let `put ns [1,2]` through.
    let value = match data.as_object() {
        Some(obj) if node.is_empty() => crate::provider::Value::Object(
            crate::provider::SourceResult::from_json_object(obj).fields,
        ),
        None if node.is_empty() => {
            return Response::error(crate::cache::PutError::RootNotObject.to_string());
        }
        _ => crate::provider::Value::from_json(data).expect("null data handled above"),
    };

    let persisted = store.is_some().then(|| value.clone());
    // What was put at or below the node here, and is not in the new value:
    // replaced with it, and said.
    let before = cache.put_value(namespace, effective_path.as_deref(), node);
    let mut went = Vec::new();
    if let Some(before) = &before {
        leaves(before, &address, &mut went);
        let mut now = Vec::new();
        leaves(&value, &address, &mut now);
        went.retain(|leaf| !now.contains(leaf));
    }
    let mut log = Vec::new();
    if !went.is_empty() {
        log.push(LogLine::new(
            Level::Warn,
            "put",
            format!("{address}: replaced, so these went: {}", went.join(", ")),
        ));
    }
    let origin = if persist {
        crate::cache::Origin::Persist
    } else {
        crate::cache::Origin::Put
    };
    if let Err(e) = cache.write_static(
        namespace,
        effective_path.as_deref(),
        &origin,
        node,
        value,
        ttl_secs,
    ) {
        return Response::error(e.to_string());
    }
    if persist {
        if let Some(store) = store {
            let kept = crate::persist::Persisted {
                key: address.clone(),
                path: effective_path.clone(),
                data: data.clone(),
                expires: ttl_secs.map(|secs| crate::persist::now_ms() + secs * 1000),
                schema: crate::config::migrate::current(),
            };
            if write_store {
                let cache_bg = Arc::clone(cache);
                let store_owned = store_name.map(str::to_string);
                let address_owned = address.clone();
                let path_owned = effective_path.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    if let Some(store) = cache_bg.put_store() {
                        store.record_in_store(
                            store_owned.as_deref(),
                            &address_owned,
                            path_owned.as_deref(),
                            Some(kept),
                        );
                    }
                })
                .await;
            } else {
                store.seed_replayed(store_name.map(str::to_string), kept);
            }
        }
        if let Some(value) = persisted {
            cache.mark_persisted(namespace, effective_path.as_deref(), node, &value);
        }
    }
    scheduler.send(put_written()).await;

    // A namespace no provider declares becomes a static one; a provider
    // namespace that merely gained a static record does not
    // (`register_static` refuses a registered name).
    registry.register_static(namespace);

    let mut response = Response::miss();
    response.log = log;
    response
}

/// Every leaf of `value`, by its full key under `at`.
fn leaves(value: &crate::provider::Value, at: &str, out: &mut Vec<String>) {
    match value {
        crate::provider::Value::Object(map) if !map.is_empty() => {
            for (k, v) in map {
                leaves(v, &libbeachcomber::key::push(at, k), out);
            }
        }
        _ => out.push(at.to_string()),
    }
}

/// `memo`: store a rendered template's value under its hash, and tell the
/// scheduler what it watches.
#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_memo(
    ctx: &Ctx,
    principal: &str,
    peer: Option<libbeachcomber::acl::PeerInfo>,
    key: &str,
    path: Option<&str>,
    hash: &str,
    data: Option<&serde_json::Value>,
    watch: &[String],
    ttl: Option<&str>,
    log: &[libbeachcomber::protocol::LogLine],
    persist_store: Option<&str>,
    max_rows: Option<u64>,
    max_age_ms: Option<u64>,
    max_age_unlimited: bool,
    dedupe: Option<bool>,
    render_ms: Option<u32>,
) -> Response {
    let registry = ctx.registry.current();
    let home = registry.home().clone();
    match memo_write(key, path, hash, data, watch, ttl, log, &home) {
        Ok((provider, path, field, write)) => {
            if let Err(msg) = authorize_one(
                &ctx.acl,
                principal,
                peer.as_ref(),
                libbeachcomber::acl::Action::Write,
                &provider,
                "eval:memo",
                &field,
                path.as_deref(),
            ) {
                return Response::error(msg);
            }
            // Timed before the value lands, so whatever its write wakes reads
            // the count. An absence memo, or an old client's, is not timed.
            if let Some(ms) = render_ms.filter(|_| data.is_some()) {
                ctx.cache.record_memo_render(
                    &provider,
                    path.as_deref(),
                    &field,
                    std::time::Duration::from_millis(ms.into()),
                    &registry.daemon_stats(),
                );
            }
            let ttl_secs = write.ttl_secs;
            let watch_paths = write.watch.clone();
            let written = crate::scheduler::SchedulerMessage::MemoWritten {
                provider: provider.clone(),
                path: path.clone(),
                node: field.clone(),
                ttl_secs,
                watch: watch_paths.clone(),
            };
            ctx.cache
                .write_memo(&provider, path.as_deref(), &field, write);
            if let Some(ms) = render_ms.filter(|_| data.is_some()) {
                ctx.cache.stats_ran_with(&provider, path.as_deref(), || {
                    format!("memo({field}) {ms}ms")
                });
            }
            ctx.scheduler.send(written).await;

            let should_persist = persist_store.is_some()
                || max_rows.is_some()
                || max_age_ms.is_some()
                || max_age_unlimited
                || dedupe.is_some();
            if should_persist && let Some(mgr) = ctx.cache.persist_manager() {
                let store_opt = persist_store.filter(|s| !s.is_empty()).map(str::to_string);
                let policy = if max_rows.is_some()
                    || max_age_ms.is_some()
                    || max_age_unlimited
                    || dedupe.is_some()
                {
                    mgr.store_policy(store_opt.as_deref()).map(|mut p| {
                        if let Some(mr) = max_rows {
                            p.max_rows = mr;
                        }
                        if max_age_unlimited {
                            p.max_age = crate::config::MaxAge::Unlimited;
                        } else if let Some(ms) = max_age_ms {
                            p.max_age = crate::config::MaxAge::Duration(
                                std::time::Duration::from_millis(ms),
                            );
                        }
                        if let Some(d) = dedupe {
                            p.dedupe = d;
                        }
                        p
                    })
                } else {
                    None
                };
                let canonical_key = libbeachcomber::key::join(&provider, &field);
                let watch_stamps: serde_json::Map<String, serde_json::Value> = watch_paths
                    .iter()
                    .map(|p| {
                        (
                            p.clone(),
                            serde_json::Value::String(crate::cache::watch_stamp_hex(p)),
                        )
                    })
                    .collect();
                let meta = serde_json::json!({
                    "hash": hash,
                    "watch": watch_paths,
                    "watch_stamps": watch_stamps,
                });
                let expires = ttl_secs.map(|s| crate::persist::now_ms() + s * 1000);
                mgr.write_in_background(
                    store_opt,
                    crate::persist::RecordWrite {
                        key: canonical_key,
                        path,
                        layer: "eval:memo".to_string(),
                        source_name: String::new(),
                        data: data.cloned(),
                        meta: Some(meta),
                        expires,
                        schema: crate::config::migrate::current(),
                    },
                    policy,
                );
            }

            Response::miss()
        }
        Err(msg) => Response::error(msg),
    }
}

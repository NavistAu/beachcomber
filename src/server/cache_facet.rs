//! The `p:cache` facet of `get` and the `layers` op: what is stored, and where, without running anything.

use super::Ctx;
use super::answer::{Answered, answer};
use super::read::all_instances;
use crate::cache::{Cache, Layers};
use crate::protocol::Response;
use crate::provider::registry::ProviderRegistry;
use crate::provider::source_call::instance_key;
use crate::query::{Dir, Instance, Key, QueryPlan};
use std::sync::Arc;
use tracing::warn;

/// The answer of `get p:cache.<path>`: the tree of what is known about the
/// records a read of `p.<path>` resolves to, shaped like that read's value, with
/// a leaf answer at each leaf. The address resolves exactly as the read does
/// (same chain, nearest record), and nothing is warmed or run.
///
/// A leaf answers `age_ms` and `source` (derived from the record that
/// answered) and, for a Source's record, `executing` (a run of its instance is
/// in flight), plus the keys stored beside it (`poll`, `watch`, `decay`). A leaf a
/// template answers is `{"source": "template"}`, with no
/// `age_ms`: the client renders it, so it is as old as the inputs the render
/// reads, which the daemon never sees. A template leaf with a memo answers for
/// the memo instead ([`crate::cache::MemoRecord::cache_answer`]): `source`
/// `memo`, its age, and its stored keys. A Source's record or a memo with no
/// `decay` stored answers the depth its lifecycle runs at
/// ([`Cache::resolve_decay`]). `p:cache._` is the prototype node,
/// which is not part of the value: it reads back as written.
pub(super) fn cache_facet_response(
    cache: &Cache,
    registry: &ProviderRegistry,
    target: &Key,
    requested: &Dir,
    reached: &[Instance],
) -> Response {
    let provider = &target.provider;
    let rest = target.rest();

    if rest == "_" || rest.starts_with("_.") {
        if matches!(
            target.cache_layer,
            None | Some(libbeachcomber::key::Facet::Source | libbeachcomber::key::Facet::Comb)
        ) {
            let prototypes = cache.read_merged(
                &crate::cache::facet_of(provider, libbeachcomber::key::Facet::Cache),
                requested,
                &[],
                registry,
                Layers::All,
            );
            return match prototypes.and_then(|m| {
                crate::provider::lookup_path(&m.fields, rest)
                    .and_then(|v| serde_json::to_value(v).ok())
            }) {
                Some(value) => Response::ok(value, 0),
                None => Response::miss(),
            };
        }
        return Response::miss();
    }

    // A key below a leaf (`p:cache.f.age_ms`) reads into that leaf's answer:
    // the deepest node of the key the read reaches answers, and the rest of
    // the key walks into that answer.
    let segments = &target.path;
    let answered = (segments.len().min(1)..=segments.len())
        .rev()
        .find_map(|n| {
            let tree = cache_facet_tree(
                cache,
                registry,
                provider,
                target.cache_layer,
                &segments[..n],
                requested,
                reached,
            )?;
            Some((tree, libbeachcomber::key::format_address(&segments[n..])))
        });
    match answered {
        Some((tree, left)) if left.is_empty() => Response::ok(tree, 0),
        Some((tree, left)) => libbeachcomber::resolve::walk(tree, &left)
            .map_or_else(Response::miss, |v| Response::ok(v, 0)),
        None => Response::miss(),
    }
}

/// Inherit the resolved `decay` prototype into a lifecycle cache answer when
/// no explicit `decay` key is stored.
fn inherit_decay(
    cache: &Cache,
    registry: &ProviderRegistry,
    provider: &str,
    answer: &mut serde_json::Map<String, serde_json::Value>,
    entry: Option<&str>,
) {
    answer.entry("decay").or_insert_with(|| {
        cache
            .resolve_decay(provider, &Dir::keyed(entry), registry.home())
            .into()
    });
}

/// Build the `:cache` JSON object for a single stored record (`source`, `put`,
/// `persist`, `config`, `computed`).
#[allow(clippy::too_many_arguments)]
fn record_cache_answer(
    cache: &Cache,
    registry: &ProviderRegistry,
    provider: &str,
    storage_ns: &str,
    tail: &str,
    entry: Option<&str>,
    origin: &crate::cache::Origin,
    age_ms: u128,
) -> serde_json::Value {
    let mut answer = serde_json::Map::new();
    answer.insert("age_ms".into(), (age_ms as u64).into());
    answer.insert("source".into(), origin.presented_label().into());
    // A Source's record is being brought up to date while a run of its
    // instance is in flight, whoever started it.
    if let Some(name) = origin.source_name() {
        let instance = instance_key(provider, name, entry);
        answer.insert(
            "executing".into(),
            registry.runs().is_running(&instance).into(),
        );
    }
    let stored = cache.stored_keys(storage_ns, entry, origin, tail);
    for (key, v) in stored.iter().flatten() {
        if let Ok(v) = serde_json::to_value(v) {
            answer.insert(key.clone(), v);
        }
    }
    if !origin.is_static() {
        inherit_decay(cache, registry, provider, &mut answer, entry);
    }
    answer.into()
}

/// Build the `:cache` JSON object for a [`crate::cache::MemoRecord`].
fn memo_cache_answer(
    cache: &Cache,
    registry: &ProviderRegistry,
    provider: &str,
    memo: &crate::cache::MemoRecord,
) -> serde_json::Value {
    let mut answer = memo.cache_answer();
    inherit_decay(
        cache,
        registry,
        provider,
        &mut answer,
        memo.entry.as_deref(),
    );
    answer.into()
}

/// Per-layer `:cache` metadata for a [`crate::cache::LayerRecord`] in `layers`.
/// Returns `Some` for layers that carry cache state (`:memo`, `:source`,
/// `:put`, `:persist`, `:template:put`, `:template:persist`, etc.), and `None`
/// for static config seeds, computed fields, or SQLite-only rows.
fn layer_cache_metadata(
    cache: &Cache,
    registry: &ProviderRegistry,
    provider: &str,
    tail: &str,
    record: &crate::cache::LayerRecord,
) -> Option<serde_json::Value> {
    use crate::cache::Origin;
    use libbeachcomber::key::Facet;

    if record.facet.as_deref() == Some("memo") {
        let memo = cache.memo_record_at(provider, record.path.as_deref(), tail)?;
        return Some(memo_cache_answer(cache, registry, provider, &memo));
    }

    let storage_ns = match record.facet.as_deref() {
        Some("template") => crate::cache::facet_of(provider, Facet::Template),
        Some("final") => crate::cache::facet_of(provider, Facet::Final),
        _ => provider.to_string(),
    };

    if let Some(name) = record
        .label
        .strip_prefix("source(")
        .and_then(|s| s.strip_suffix(')'))
    {
        let origin = Origin::source(name);
        return Some(record_cache_answer(
            cache,
            registry,
            provider,
            &storage_ns,
            tail,
            record.path.as_deref(),
            &origin,
            record.age_ms,
        ));
    }
    if record.label == "put" {
        return Some(record_cache_answer(
            cache,
            registry,
            provider,
            &storage_ns,
            tail,
            record.path.as_deref(),
            &Origin::Put,
            record.age_ms,
        ));
    }
    if record.label == "persist" {
        return Some(record_cache_answer(
            cache,
            registry,
            provider,
            &storage_ns,
            tail,
            record.path.as_deref(),
            &Origin::Persist,
            record.age_ms,
        ));
    }
    None
}

/// The `:cache` tree at `path`, an address's segments, or `None` when the read does not reach a node
/// there ([`cache_facet_response`]).
///
/// When `cache_layer` is `None` (bare `<p>:cache`), resolves the winning layer's
/// cache metadata across templates/memos and data layers. When `Some(layer)`,
/// scopes the lookup strictly to that owning layer (e.g. `:memo:cache`,
/// `:source:cache`, `:put:cache`, `:persist:cache`, `:template:cache`).
pub(super) fn cache_facet_tree(
    cache: &Cache,
    registry: &ProviderRegistry,
    provider: &str,
    cache_layer: Option<libbeachcomber::key::Facet>,
    path: &[String],
    requested: &Dir,
    reached: &[Instance],
) -> Option<serde_json::Value> {
    use libbeachcomber::key::Facet;

    let rest = &libbeachcomber::key::format_address(path);

    if let Some(layer) = cache_layer {
        return match layer {
            Facet::Memo => {
                if !rest.is_empty()
                    && let Some(memo) =
                        cache.memo_record(provider, requested, registry.home(), rest)
                {
                    return Some(memo_cache_answer(cache, registry, provider, &memo));
                }
                let memo_ns = crate::cache::facet_of(provider, Facet::Memo);
                let merged = cache.read_merged(&memo_ns, requested, &[], registry, Layers::All);
                let value = merged.as_ref().and_then(|m| {
                    if path.is_empty() {
                        Some(crate::provider::Value::Object(m.fields.clone()))
                    } else {
                        crate::provider::lookup_segments(&m.fields, path).cloned()
                    }
                })?;
                let memo_leaf = |tail: &str| -> Option<serde_json::Value> {
                    let memo = cache.memo_record(provider, requested, registry.home(), tail)?;
                    Some(memo_cache_answer(cache, registry, provider, &memo))
                };
                cache_facet_node(rest, Some(&value), None, &memo_leaf, &|_| None)
            }
            Facet::Source | Facet::Put | Facet::Persist | Facet::Comb => {
                let (layers, instances): (Layers, &[Instance]) = match layer {
                    Facet::Source => (Layers::Source, reached),
                    Facet::Put => (Layers::Put, &[]),
                    Facet::Persist => (Layers::Persist, &[]),
                    Facet::Comb => (Layers::Comb, reached),
                    _ => unreachable!(),
                };
                let merged = cache.read_merged(provider, requested, instances, registry, layers)?;
                let value = if path.is_empty() {
                    Some(crate::provider::Value::Object(merged.fields.clone()))
                } else {
                    crate::provider::lookup_segments(&merged.fields, path).cloned()
                }?;
                let leaf = |tail: &str| -> Option<serde_json::Value> {
                    let record = merged.records.get(tail)?;
                    Some(record_cache_answer(
                        cache,
                        registry,
                        provider,
                        provider,
                        tail,
                        record.entry.as_deref(),
                        &record.source,
                        record.age_ms(),
                    ))
                };
                cache_facet_node(rest, Some(&value), None, &leaf, &|_| None)
            }
            Facet::Template | Facet::TemplatePut | Facet::TemplatePersist => {
                let layers = match layer {
                    Facet::Template => Layers::All,
                    Facet::TemplatePut => Layers::Put,
                    Facet::TemplatePersist => Layers::Persist,
                    _ => unreachable!(),
                };
                let tpl_ns = crate::cache::facet_of(provider, Facet::Template);
                let merged = cache.read_merged(&tpl_ns, requested, &[], registry, layers)?;
                let value = if path.is_empty() {
                    Some(crate::provider::Value::Object(merged.fields.clone()))
                } else {
                    crate::provider::lookup_segments(&merged.fields, path).cloned()
                }?;
                let leaf = |tail: &str| -> Option<serde_json::Value> {
                    let record = merged.records.get(tail)?;
                    Some(record_cache_answer(
                        cache,
                        registry,
                        provider,
                        &tpl_ns,
                        tail,
                        record.entry.as_deref(),
                        &record.source,
                        record.age_ms(),
                    ))
                };
                cache_facet_node(rest, Some(&value), None, &leaf, &|_| None)
            }
            Facet::Final | Facet::FinalPut | Facet::FinalPersist => {
                let layers = match layer {
                    Facet::Final => Layers::All,
                    Facet::FinalPut => Layers::Put,
                    Facet::FinalPersist => Layers::Persist,
                    _ => unreachable!(),
                };
                let final_ns = crate::cache::facet_of(provider, Facet::Final);
                let merged = cache.read_merged(&final_ns, requested, &[], registry, layers)?;
                let value = if path.is_empty() {
                    Some(crate::provider::Value::Object(merged.fields.clone()))
                } else {
                    crate::provider::lookup_segments(&merged.fields, path).cloned()
                }?;
                let leaf = |tail: &str| -> Option<serde_json::Value> {
                    let record = merged.records.get(tail)?;
                    Some(record_cache_answer(
                        cache,
                        registry,
                        provider,
                        &final_ns,
                        tail,
                        record.entry.as_deref(),
                        &record.source,
                        record.age_ms(),
                    ))
                };
                cache_facet_node(rest, Some(&value), None, &leaf, &|_| None)
            }
            _ => None,
        };
    }

    let merged = cache.read_merged(provider, requested, reached, registry, Layers::All);
    let Answered { merged, half } =
        answer(cache, registry, provider, path, requested, merged, false);
    let value = merged.as_ref().and_then(|m| {
        if path.is_empty() {
            Some(crate::provider::Value::Object(m.fields.clone()))
        } else {
            crate::provider::lookup_segments(&m.fields, path).cloned()
        }
    });
    // A template string reached with key left over answers at its own, shallower
    // node, as a read renders it there.
    if half.rest.is_some() || (value.is_none() && half.template.is_none()) {
        return None;
    }
    let leaf = |tail: &str| -> Option<serde_json::Value> {
        let record = merged.as_ref()?.records.get(tail)?;
        Some(record_cache_answer(
            cache,
            registry,
            provider,
            provider,
            tail,
            record.entry.as_deref(),
            &record.source,
            record.age_ms(),
        ))
    };

    let template_leaf = |tail: &str| -> Option<serde_json::Value> {
        Some(
            match cache.memo_record(provider, requested, registry.home(), tail) {
                // Every memo is a lifecycle entry (`apply_memo_written`).
                Some(memo) => memo_cache_answer(cache, registry, provider, &memo),
                None => serde_json::json!({"source": "template"}),
            },
        )
    };

    cache_facet_node(
        rest,
        value.as_ref(),
        half.template.as_ref(),
        &leaf,
        &template_leaf,
    )
}

/// The tree of leaf answers for the node at `tail`: the one place the answer
/// for an object node lives. `value` is the data at the node, `template` the
/// template tree at it; a template wins over data at the same leaf, as it does
/// in a read, and `template_leaf` answers for it. A leaf either closure has no
/// answer for is left out, and an object with no answer anywhere below it is
/// no answer.
pub(super) fn cache_facet_node(
    tail: &str,
    value: Option<&crate::provider::Value>,
    template: Option<&serde_json::Value>,
    leaf: &dyn Fn(&str) -> Option<serde_json::Value>,
    template_leaf: &dyn Fn(&str) -> Option<serde_json::Value>,
) -> Option<serde_json::Value> {
    use crate::provider::Value;
    let child = |key: &str| libbeachcomber::key::push(tail, key);
    match (value, template) {
        (_, Some(serde_json::Value::Object(group))) => {
            let data = match value {
                Some(Value::Object(map)) => Some(map),
                _ => None,
            };
            let mut keys: Vec<&String> = group
                .keys()
                .chain(data.into_iter().flat_map(|m| m.keys()))
                .collect();
            keys.sort();
            keys.dedup();
            let tree: serde_json::Map<String, serde_json::Value> = keys
                .into_iter()
                .filter_map(|k| {
                    let answer = cache_facet_node(
                        &child(k),
                        data.and_then(|m| m.get(k)),
                        group.get(k),
                        leaf,
                        template_leaf,
                    )?;
                    Some((k.clone(), answer))
                })
                .collect();
            (!tree.is_empty()).then(|| tree.into())
        }
        (_, Some(_)) => template_leaf(tail),
        (Some(Value::Object(map)), None) if !map.is_empty() => {
            let tree: serde_json::Map<String, serde_json::Value> = map
                .iter()
                .filter_map(|(k, v)| {
                    Some((
                        k.clone(),
                        cache_facet_node(&child(k), Some(v), None, leaf, template_leaf)?,
                    ))
                })
                .collect();
            (!tree.is_empty()).then(|| tree.into())
        }
        (Some(_), None) => leaf(tail),
        (None, None) => None,
    }
}

/// The `layers` answer for `plan`: per leaf of the node the key names, every
/// layer a read from the requested directory consults, in order — memo
/// records, template records, then a leaf a provider line computed, then each
/// link's `put`, `config(…)` seeds and Source records ([`Cache::layer_stacks`])
/// — with the one the read takes marked `answered`: at a template leaf the
/// nearest memo while it is live, else the template; under a template string
/// that stands above the leaf, the data the read falls through to. A leaf's list also holds a record
/// standing as a scalar on an ancestor of it, which hides the leaf in that
/// layer. A tree shaped like the value, an array at each leaf; a leaf key is
/// its array alone.
pub(super) fn layers_response(
    cache: &Cache,
    registry: &ProviderRegistry,
    plan: &QueryPlan,
    instances: &[Instance],
) -> Response {
    use crate::cache::LayerRecord;
    let provider = plan.provider.as_str();
    let requested = &plan.requested_path;
    let merged = cache.read_merged(provider, requested, instances, registry, Layers::All);
    let Answered { merged, half } =
        answer(cache, registry, provider, &[], requested, merged, false);

    // The address of the template string that answers `tail`: `tail`
    // itself, or the string above it the walk stops on.
    let template_string = |tail: &str| -> Option<String> {
        let mut node = half.template.as_ref();
        let mut at = String::new();
        for segment in libbeachcomber::key::segments(tail) {
            match node {
                Some(serde_json::Value::String(_)) => return Some(at),
                Some(serde_json::Value::Object(map)) => node = map.get(segment.as_ref()),
                _ => return None,
            }
            at = libbeachcomber::key::push(&at, &segment);
        }
        matches!(node, Some(serde_json::Value::String(_))).then_some(at)
    };

    let stacked = cache.layer_stacks(provider, requested, instances, registry.home());
    // A memo is read only through its template: one at an address no template
    // string stands at is no layer of anything.
    let (mut ordered, data): (Vec<_>, Vec<_>) = stacked
        .into_iter()
        .filter(|(tail, r)| {
            r.facet.as_deref() != Some("memo") || template_string(tail).as_deref() == Some(tail)
        })
        .partition(|(_, r)| r.facet.is_some());
    // A leaf a provider line computed belongs to no record: it sits under
    // the templates and over the data it was computed from.
    if let Some(m) = &merged {
        let mut computed: Vec<(&String, &crate::cache::RecordFreshness)> = m
            .records
            .iter()
            .filter(|(_, r)| matches!(r.source, crate::cache::Origin::Computed(_)))
            .collect();
        computed.sort_by(|a, b| a.0.cmp(b.0));
        for (tail, record) in computed {
            let Some(value) = crate::provider::lookup_path(&m.fields, tail) else {
                continue;
            };
            ordered.push((
                tail.clone(),
                LayerRecord::new(
                    &record.source,
                    None,
                    record.entry.as_deref(),
                    value,
                    record.age_ms(),
                ),
            ));
        }
    }
    ordered.extend(data);
    for (tail, record) in &mut ordered {
        record.cache = layer_cache_metadata(cache, registry, provider, tail, record);
    }

    // Tails are canonical addresses: `a['b.c']` lies under `a`.
    let under = |tail: &str, at: &str| tail != at && libbeachcomber::key::within(tail, at);
    // Only the key's own tree and what stands above it bear on its leaves;
    // the steps below compare every tail with every other.
    let rest = plan.target.rest();
    if !rest.is_empty() {
        ordered.retain(|(t, _)| t == rest || under(t, rest) || under(rest, t));
    }
    let mut tails: Vec<&str> = ordered.iter().map(|(t, _)| t.as_str()).collect();
    tails.sort();
    tails.dedup();
    let leaves: Vec<&str> = tails
        .iter()
        .copied()
        .filter(|t| !tails.iter().any(|other| under(other, t)))
        .collect();

    let answering = |tail: &str| -> Option<(String, Option<String>)> {
        let records = &merged.as_ref()?.records;
        let mut at = tail.to_string();
        loop {
            if let Some(r) = records.get(&at) {
                return Some((
                    r.source.presented_label(),
                    r.entry.as_deref().map(str::to_string),
                ));
            }
            at = libbeachcomber::key::parent(&at).filter(|p| !p.is_empty())?;
        }
    };

    let mut tree = serde_json::Map::new();
    let mut alone: Option<serde_json::Value> = None;
    for leaf in leaves {
        if !rest.is_empty() && leaf != rest && !under(leaf, rest) {
            continue;
        }
        let mut list: Vec<LayerRecord> = ordered
            .iter()
            .filter(|(t, _)| t == leaf || under(leaf, t))
            .map(|(_, r)| r.clone())
            .collect();
        // A template string above the leaf answers it only if what it renders
        // holds the leaf, which only a client render can tell; the read falls
        // through to the layers below where it does not, so the data answers.
        if let Some(string) = template_string(leaf).filter(|s| s == leaf) {
            let live = cache
                .memo_record(provider, requested, registry.home(), &string)
                .filter(crate::cache::MemoRecord::is_live);
            let memo = live.and_then(|memo| {
                list.iter()
                    .position(|r| r.facet.as_deref() == Some("memo") && r.path == memo.entry)
            });
            let template = list
                .iter()
                .position(|r| r.facet.as_deref() == Some("template"));
            if let Some(i) = memo.or(template) {
                list[i].answered = true;
            }
        } else if let Some((label, path)) = answering(leaf)
            && let Some(hit) = list
                .iter_mut()
                .find(|r| r.facet.is_none() && r.label == label && r.path == path)
        {
            hit.answered = true;
        }
        let list = serde_json::to_value(list).unwrap_or_default();
        if leaf == rest {
            alone = Some(list);
            continue;
        }
        let below = libbeachcomber::key::segments(rest).len();
        let relative: Vec<_> = libbeachcomber::key::segments(leaf)
            .into_iter()
            .skip(below)
            .collect();
        insert_at(&mut tree, &relative, list);
    }
    match alone {
        Some(list) => Response::ok(list, 0),
        None if tree.is_empty() => Response::miss(),
        None => Response::ok(serde_json::Value::Object(tree), 0),
    }
}

/// Set `value` at the address `segments` of `tree`, making the objects on
/// the way. Each segment is a key as stored, never split again.
pub(super) fn insert_at<S: AsRef<str>>(
    tree: &mut serde_json::Map<String, serde_json::Value>,
    segments: &[S],
    value: serde_json::Value,
) {
    match segments {
        [] => {}
        [last] => {
            tree.insert(last.as_ref().to_string(), value);
        }
        [head, below @ ..] => {
            let child = tree
                .entry(head.as_ref().to_string())
                .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
            if let serde_json::Value::Object(map) = child {
                insert_at(map, below, value);
            }
        }
    }
}

/// `layers`: the records behind a key, without warming anything.
pub(super) async fn handle_layers(
    ctx: &Ctx,
    registry: &Arc<ProviderRegistry>,
    key: &str,
    path: Option<&str>,
) -> Response {
    let cache = &ctx.cache;
    let requested = path;
    let plan = match QueryPlan::build(key, requested, registry) {
        Ok(plan) => plan,
        Err(msg) => return Response::error(msg),
    };
    match crate::query::parse_facet(&plan.provider) {
        Ok(None) if plan.layers == crate::cache::Layers::All => {}
        Ok(_) => {
            return Response::error(format!(
                "layers takes a provider or field key, not a facet: {key}"
            ));
        }
        Err(msg) => return Response::error(msg),
    }
    // Like `p:cache`: the instances a read would reach, found
    // without warming any of them or signalling demand.
    let instances = match all_instances(registry, &plan).await {
        Ok(instances) => instances,
        Err(msg) => {
            warn!("layers {key}: {msg}");
            return Response::error(msg);
        }
    };
    let mut response = layers_response(cache, registry, &plan, &instances);
    if !registry.ditty_layers().is_empty() {
        let project_origins = ctx.projects.project_origins(&plan.requested_path);
        attach_ditty_layers(
            &mut response,
            registry,
            &ctx.projects,
            &plan,
            &project_origins,
        );
    }
    if super::history::provider_has_persist(registry, &plan.provider)
        && let Some(mgr) = cache.persist_manager()
    {
        attach_latest_layers(&mut response, &mgr, registry, &plan).await;
    }
    response
}

/// Classify a `config(<file>)` layer label into its `:config` tier when
/// ditties are installed.
fn tier_of_label(
    label: &str,
    config_path: Option<&std::path::Path>,
    project_origins: &[String],
) -> Option<String> {
    let shown = label.strip_prefix("config(")?.strip_suffix(')')?;
    if project_origins.iter().any(|o| o == label) {
        return Some("project".to_string());
    }
    let home = libbeachcomber::path::Home::from_env();
    let expanded = home
        .dir()
        .and_then(|h| {
            shown
                .strip_prefix("~/")
                .map(|rest| std::path::PathBuf::from(h).join(rest))
        })
        .unwrap_or_else(|| std::path::PathBuf::from(shown));
    if let Some(cfg) = config_path {
        if expanded.starts_with(crate::config::Config::defaults_dir_for(cfg)) {
            return Some("default".to_string());
        }
        if let Some(id) = crate::ditties::ditty_id_of_path(cfg, &expanded) {
            return Some(format!("ditty({id})"));
        }
    }
    Some("user".to_string())
}

/// Whether a user-tier config file (`config.toml` or `conf.d/*.toml`) defines
/// `daemon.providers.<provider>.sources.<source>`.
fn user_defines_source(
    config: Option<&crate::config::Config>,
    provider: &str,
    source: &str,
) -> bool {
    let Some(cfg) = config else {
        return false;
    };
    let config_path = cfg.config_file();
    cfg.composed_layers().iter().any(|(file, val)| {
        crate::config::Config::tier_of(config_path, file) == crate::config::ConfigTier::User
            && val
                .get("daemon")
                .and_then(|d| d.get("providers"))
                .and_then(|p| p.get(provider))
                .and_then(|p| p.get("sources"))
                .and_then(|s| s.get(source))
                .is_some()
    })
}

/// Annotate config-tier records and attach shadowed ditty Source layers when
/// ditties are installed (`registry.ditty_layers()` is non-empty).
fn attach_ditty_layers(
    response: &mut Response,
    registry: &ProviderRegistry,
    projects: &crate::project::Projects,
    plan: &QueryPlan,
    project_origins: &[String],
) {
    let config_path = registry.config().and_then(|c| c.config_file());
    let tag_tiers = |list: &mut [serde_json::Value]| {
        for item in list.iter_mut() {
            let Some(label) = item.get("label").and_then(serde_json::Value::as_str) else {
                continue;
            };
            if let Some(tier) = tier_of_label(label, config_path, project_origins)
                && let Some(obj) = item.as_object_mut()
            {
                obj.entry("tier".to_string())
                    .or_insert(serde_json::Value::String(tier));
            }
        }
    };

    match response.data.as_mut() {
        Some(serde_json::Value::Array(list)) => tag_tiers(list),
        Some(serde_json::Value::Object(tree)) => {
            fn walk(
                node: &mut serde_json::Map<String, serde_json::Value>,
                f: &dyn Fn(&mut [serde_json::Value]),
            ) {
                for v in node.values_mut() {
                    match v {
                        serde_json::Value::Array(list) => f(list),
                        serde_json::Value::Object(sub) => walk(sub, f),
                        _ => {}
                    }
                }
            }
            walk(tree, &tag_tiers);
        }
        _ => {}
    }

    let provider = plan.provider.as_str();
    let ditty_layers = registry.ditty_layers();

    // Find all ditties declaring a Source that matches `field_path` (highest
    // precedence first) or shares the winning Source name.
    let matching_ditties =
        |field_path: &[String]| -> Vec<(&crate::provider::registry::DittyLayer, Vec<String>)> {
            let active_sources: std::collections::HashSet<&str> = registry
                .sources_for_path(provider, field_path)
                .into_iter()
                .collect();
            ditty_layers
                .iter()
                .rev()
                .filter_map(|dl| {
                    let mut names: Vec<String> = dl
                        .registry
                        .sources_for_path(provider, field_path)
                        .into_iter()
                        .filter(|s| {
                            dl.declared_sources
                                .contains(&(provider.to_string(), (*s).to_string()))
                        })
                        .map(str::to_string)
                        .collect();
                    for s in &active_sources {
                        if dl
                            .declared_sources
                            .contains(&(provider.to_string(), (*s).to_string()))
                            && !names.iter().any(|n| n == *s)
                        {
                            names.push((*s).to_string());
                        }
                    }
                    (!names.is_empty()).then_some((dl, names))
                })
                .collect()
        };

    let cached_ditty_value = |dl: &crate::provider::registry::DittyLayer,
                              field_path: &[String]|
     -> (serde_json::Value, u128) {
        let visited: Vec<Instance> = dl
            .declared_sources
            .iter()
            .filter(|(p, _)| p == provider)
            .map(|(_, s)| Instance {
                source: s.clone(),
                root: Dir::Global,
            })
            .collect();
        let merged = dl.cache.read_merged(
            provider,
            &plan.requested_path,
            &visited,
            &dl.registry,
            Layers::All,
        );
        let Some(merged) = merged else {
            return (serde_json::Value::Null, 0);
        };
        let val = crate::provider::lookup_segments(&merged.fields, field_path)
            .and_then(|v| serde_json::to_value(v).ok())
            .unwrap_or(serde_json::Value::Null);
        let tail = libbeachcomber::key::format_address(field_path);
        let age = merged.records.get(&tail).map_or(0, |r| r.age_ms());
        (val, age)
    };

    let apply_to_list = |list: &mut Vec<serde_json::Value>, field_path: &[String]| {
        let matched = matching_ditties(field_path);
        if matched.is_empty() {
            return;
        }
        let mut insert_at = list.len();
        let (winner, winner_srcs) = &matched[0];
        let winner_tier = format!("ditty({})", winner.id);
        let mut winner_marked = false;
        for (i, item) in list.iter_mut().enumerate() {
            if item.get("facet").is_some() {
                continue;
            }
            let Some(label) = item.get("label").and_then(serde_json::Value::as_str) else {
                continue;
            };
            let Some(matched_src) = winner_srcs.iter().find(|s| label == format!("source({s})"))
            else {
                continue;
            };
            if projects.project_defines_source(&plan.requested_path, provider, matched_src) {
                if let Some(obj) = item.as_object_mut() {
                    obj.insert(
                        "tier".to_string(),
                        serde_json::Value::String("project".into()),
                    );
                }
                insert_at = i + 1;
                break;
            }
            if user_defines_source(registry.config(), provider, matched_src) {
                if let Some(obj) = item.as_object_mut() {
                    obj.insert("tier".to_string(), serde_json::Value::String("user".into()));
                }
                insert_at = i + 1;
                break;
            }
            if let Some(obj) = item.as_object_mut() {
                obj.insert(
                    "tier".to_string(),
                    serde_json::Value::String(winner_tier.clone()),
                );
            }
            insert_at = i + 1;
            winner_marked = true;
            break;
        }
        let mut extra = Vec::new();
        let start = usize::from(winner_marked);
        for (dl, _) in &matched[start..] {
            let (value, age_ms) = cached_ditty_value(dl, field_path);
            let tier = format!("ditty({})", dl.id);
            let rec = crate::cache::LayerRecord {
                label: tier.clone(),
                facet: None,
                path: None,
                value,
                age_ms,
                answered: false,
                tier: Some(tier),
                cache: None,
            };
            if let Ok(v) = serde_json::to_value(rec) {
                extra.push(v);
            }
        }
        if !extra.is_empty() {
            list.splice(insert_at..insert_at, extra);
        }
    };

    if plan.target.is_field() {
        let matched = matching_ditties(&plan.target.path);
        if matched.is_empty() {
            return;
        }
        match response.data.as_mut() {
            Some(serde_json::Value::Array(list)) => apply_to_list(list, &plan.target.path),
            None => {
                let mut list = Vec::new();
                apply_to_list(&mut list, &plan.target.path);
                if !list.is_empty() {
                    *response = Response::ok(serde_json::Value::Array(list), 0);
                }
            }
            _ => {}
        }
        return;
    }

    let mut fields: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for dl in ditty_layers {
        if let Some(srcs) = dl.registry.provider_sources(provider) {
            for sm in srcs {
                if dl
                    .declared_sources
                    .contains(&(provider.to_string(), sm.name.clone()))
                {
                    for f in &sm.fields {
                        if !crate::provider::is_sentinel(&f.name) {
                            fields.insert(f.name.clone());
                        }
                    }
                }
            }
        }
    }
    if fields.is_empty() {
        return;
    }
    let mut tree = match response.data.take() {
        Some(serde_json::Value::Object(map)) => map,
        other => {
            response.data = other;
            serde_json::Map::new()
        }
    };
    fn ensure_and_apply(
        node: &mut serde_json::Map<String, serde_json::Value>,
        rest: &[String],
        full: &[String],
        apply: &dyn Fn(&mut Vec<serde_json::Value>, &[String]),
    ) {
        let Some((head, tail)) = rest.split_first() else {
            return;
        };
        if tail.is_empty() {
            let entry = node
                .entry(head.clone())
                .or_insert_with(|| serde_json::Value::Array(Vec::new()));
            if let serde_json::Value::Array(list) = entry {
                apply(list, full);
            }
            return;
        }
        let entry = node
            .entry(head.clone())
            .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
        if let serde_json::Value::Object(child) = entry {
            ensure_and_apply(child, tail, full, apply);
        }
    }

    for field in fields {
        let segs: Vec<String> = libbeachcomber::key::segments(&field)
            .into_iter()
            .map(|s| s.into_owned())
            .collect();
        ensure_and_apply(&mut tree, &segs, &segs, &apply_to_list);
    }
    if !tree.is_empty() {
        *response = Response::ok(serde_json::Value::Object(tree), 0);
    }
}

/// Append `:comb:source:persist` provenance records from SQLite into a `layers`
/// response for any persisted Source fields of `plan.provider`. Marks
/// `:comb:source:persist` as `answered: true` when no higher in-memory layer answered.
async fn attach_latest_layers(
    response: &mut Response,
    mgr: &Arc<crate::persist::PersistManager>,
    registry: &Arc<ProviderRegistry>,
    plan: &QueryPlan,
) {
    use crate::cache::LayerRecord;

    let dir = plan.requested_path.address().map(str::to_string);
    let prov = plan.provider.clone();
    let mgr = Arc::clone(mgr);
    let reg = Arc::clone(registry);

    if plan.target.is_field() {
        let tpath = plan.target.path.clone();
        let found = tokio::task::spawn_blocking(move || {
            super::history::query_latest_field_target_with_path(
                &mgr,
                &reg,
                &prov,
                &tpath,
                dir.as_deref(),
            )
        })
        .await
        .ok()
        .flatten();
        let Some((val, recorded_at, matched_path)) = found else {
            return;
        };
        let age_ms = u128::from(crate::persist::now_ms().saturating_sub(recorded_at));
        let mut record = LayerRecord {
            label: ":comb:source:persist".to_string(),
            facet: None,
            path: matched_path,
            value: val,
            age_ms,
            answered: false,
            tier: None,
            cache: None,
        };
        match response.data {
            Some(serde_json::Value::Array(ref mut list)) => {
                let already_answered = list
                    .iter()
                    .any(|r| r.get("answered") == Some(&serde_json::Value::Bool(true)));
                if !already_answered {
                    record.answered = true;
                }
                if let Ok(v) = serde_json::to_value(record) {
                    list.push(v);
                }
            }
            None => {
                record.answered = true;
                if let Ok(v) = serde_json::to_value(record) {
                    *response = Response::ok(serde_json::Value::Array(vec![v]), 0);
                }
            }
            _ => {}
        }
        return;
    }

    let found = tokio::task::spawn_blocking(move || {
        let mut fields = Vec::new();
        if let Some(meta) = reg.provider_metadata(&prov) {
            for sm in &meta.sources {
                if let Some(source) = reg.source(&prov, &sm.name) {
                    for f in super::history::source_persisted_fields(
                        &mgr,
                        source.as_ref(),
                        &prov,
                        &sm.name,
                    ) {
                        if !fields.contains(&f) {
                            fields.push(f);
                        }
                    }
                }
            }
        }
        fields
            .into_iter()
            .filter_map(|f| {
                super::history::query_latest_field_with_path(&mgr, &reg, &prov, &f, dir.as_deref())
                    .map(|(v, at, matched_path)| (f, v, at, matched_path))
            })
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    if found.is_empty() {
        return;
    }

    let now = crate::persist::now_ms();
    let mut tree = match response.data.take() {
        Some(serde_json::Value::Object(map)) => map,
        other => {
            response.data = other;
            serde_json::Map::new()
        }
    };
    for (field, val, recorded_at, matched_path) in found {
        let age_ms = u128::from(now.saturating_sub(recorded_at));
        let record = LayerRecord {
            label: ":comb:source:persist".to_string(),
            facet: None,
            path: matched_path,
            value: val,
            age_ms,
            answered: false,
            tier: None,
            cache: None,
        };
        let segs = libbeachcomber::key::segments(&field);
        append_layer_at(&mut tree, &segs, record);
    }
    if !tree.is_empty() {
        *response = Response::ok(serde_json::Value::Object(tree), 0);
    }
}

/// Append `record` to the layer array at `segments` inside `tree`, creating
/// intermediate objects and marking `record.answered = true` if no existing
/// layer at that leaf has `answered: true`.
fn append_layer_at<S: AsRef<str>>(
    tree: &mut serde_json::Map<String, serde_json::Value>,
    segments: &[S],
    mut record: crate::cache::LayerRecord,
) {
    match segments {
        [] => {}
        [last] => match tree.get_mut(last.as_ref()) {
            Some(serde_json::Value::Array(list)) => {
                let already_answered = list
                    .iter()
                    .any(|r| r.get("answered") == Some(&serde_json::Value::Bool(true)));
                if !already_answered {
                    record.answered = true;
                }
                if let Ok(v) = serde_json::to_value(record) {
                    list.push(v);
                }
            }
            None => {
                record.answered = true;
                if let Ok(v) = serde_json::to_value(record) {
                    tree.insert(last.as_ref().to_string(), serde_json::Value::Array(vec![v]));
                }
            }
            _ => {}
        },
        [head, below @ ..] => {
            let child = tree
                .entry(head.as_ref().to_string())
                .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
            if let serde_json::Value::Object(map) = child {
                append_layer_at(map, below, record);
            }
        }
    }
}

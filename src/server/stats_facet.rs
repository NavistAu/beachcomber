//! The `:stats` facet of `get` and `watch`: the run timings of what answers a
//! read, without running anything.

use super::answer::{Answered, answer};
use super::cache_facet::cache_facet_node;
use crate::cache::{Cache, Layers};
use crate::protocol::Response;
use crate::provider::registry::ProviderRegistry;
use crate::query::{Dir, Instance, Key};
use crate::stats::Series;
use libbeachcomber::key::Facet;

/// The `:stats` head a key names: `None` for bare `p:stats`, `Some(Source)`
/// for `p:comb:source:stats`, `Some(Memo)` for `p:eval:memo:stats`. Any other
/// key is bare.
pub(super) fn stats_head(key: &str) -> Option<Facet> {
    libbeachcomber::key::split_stats_layer(libbeachcomber::key::head_of(key))
        .and_then(|(_, layer, _)| layer)
}

/// The Sources that own the node `path` of `provider` when `path` is the
/// node they are declared at (or, for a Source declaring no fields, the top
/// one): not a key below it, such as `f.run_ms`. Every field of a Source
/// shares its one series.
pub(crate) fn stats_owners<'a, S: AsRef<str>>(
    registry: &'a ProviderRegistry,
    provider: &str,
    path: &[S],
) -> Option<Vec<&'a str>> {
    let (_, above) = path.split_last()?;
    let owners = registry.sources_for_path(provider, path);
    (!owners.is_empty()
        && (above.is_empty() || registry.sources_for_path(provider, above) != owners))
        .then_some(owners)
}

/// A Source series' value, against the `slow_ms` the Source that runs that
/// instance has now.
fn source_value(registry: &ProviderRegistry, provider: &str, series: &Series) -> serde_json::Value {
    let slow_ms = registry
        .source_at(provider, &series.id.source_name, series.id.path.as_deref())
        .map_or_else(
            || registry.daemon_stats().slow_ms,
            |s| s.metadata().stats.slow_ms,
        );
    series.stats.value(slow_ms, false)
}

/// The answer of `get <p>:stats.<path>` (and its `:comb:source` and
/// `:eval:memo` heads): shaped as `:cache` answers ([`super::cache_facet`]),
/// the deepest node the read reaches answering and the rest of the key walking
/// into that answer. A leaf a Source's record answers is that Source
/// instance's stats; one a memo answers, the memo's; anything else (a put, a
/// config seed, a template with no timed memo) has none.
pub(super) fn stats_facet_response(
    cache: &Cache,
    registry: &ProviderRegistry,
    head: Option<Facet>,
    target: &Key,
    requested: &Dir,
    reached: &[Instance],
) -> Response {
    let rest = target.rest();
    if rest == "_" || rest.starts_with("_.") {
        return Response::miss();
    }
    let segments = &target.path;
    let answered = (segments.len().min(1)..=segments.len())
        .rev()
        .find_map(|n| {
            let tree = stats_facet_tree(
                cache,
                registry,
                head,
                &target.provider,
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

/// The `:stats` tree at `path`, or `None` when nothing timed answers there.
fn stats_facet_tree(
    cache: &Cache,
    registry: &ProviderRegistry,
    head: Option<Facet>,
    provider: &str,
    path: &[String],
    requested: &Dir,
    reached: &[Instance],
) -> Option<serde_json::Value> {
    let source_only = head == Some(Facet::Source);
    let layers = if source_only {
        Layers::Source
    } else {
        Layers::All
    };
    let merged = cache.read_merged(provider, requested, reached, registry, layers);
    let (merged, template) = if source_only {
        (merged, None)
    } else {
        let Answered { merged, half } =
            answer(cache, registry, provider, path, requested, merged, false);
        if half.rest.is_some() {
            return None;
        }
        (merged, half.template)
    };
    let value = match head {
        Some(Facet::Memo) => None,
        _ => merged.as_ref().and_then(|m| {
            if path.is_empty() {
                Some(crate::provider::Value::Object(m.fields.clone()))
            } else {
                crate::provider::lookup_segments(&m.fields, path).cloned()
            }
        }),
    };
    // The nearest instance of one of `owners` that has run: how a Source with
    // no record (it has only failed) is found.
    let nearest = |owners: &[&str]| {
        owners.iter().find_map(|owner| {
            reached
                .iter()
                .filter(|i| i.source == *owner)
                .find_map(|i| cache.source_stats(provider, i.root.address(), owner))
        })
    };
    if value.is_none() && template.is_none() {
        if !source_only {
            return None;
        }
        let owners = stats_owners(registry, provider, path)?;
        return nearest(&owners).map(|s| source_value(registry, provider, &s));
    }
    let leaf = |tail: &str| -> Option<serde_json::Value> {
        let record = merged.as_ref()?.records.get(tail)?;
        let name = record.source.source_name()?;
        // Its own instance's: a persisted seed before any run has none.
        let series = cache.source_stats(provider, record.entry.as_deref(), name)?;
        Some(source_value(registry, provider, &series))
    };
    let template_leaf = |tail: &str| -> Option<serde_json::Value> {
        let memo = cache.memo_record(provider, requested, registry.home(), tail)?;
        let series = cache.memo_stats(provider, memo.entry.as_deref(), tail)?;
        Some(series.stats.value(registry.daemon_stats().slow_ms, true))
    };
    cache_facet_node(
        &libbeachcomber::key::format_address(path),
        value.as_ref(),
        template.as_ref(),
        &leaf,
        &template_leaf,
    )
}

/// The layer a read of `provider` at `path` from `requested` is answered by,
/// as far as `:stats` is concerned: `Memo` where a template leaf has a memo,
/// `Source` where a Source's record answers (at the node, above it, or, for
/// an object node, below it), and `None` for anything untimed. What a bare
/// `:stats:history` follows ([`super::history::explicit_stats_key`]).
pub(crate) fn answering_stats_layer(
    cache: &Cache,
    registry: &ProviderRegistry,
    provider: &str,
    path: &[String],
    requested: &Dir,
) -> Option<Facet> {
    // shortcut: every Source at every link of the chain stands in for the
    // instances a read reaches (whose roots take an async walk to find); a
    // record at a link is an instance there. A root above `$HOME` is missed.
    let chain = requested.chain(registry.home());
    let visited: Vec<Instance> = registry
        .provider_sources(provider)
        .into_iter()
        .flatten()
        .flat_map(|sm| {
            chain.iter().map(|root| Instance {
                source: sm.name.clone(),
                root: root.clone(),
            })
        })
        .collect();
    let merged = cache.read_merged(provider, requested, &visited, registry, Layers::All);
    let Answered { merged, half } =
        answer(cache, registry, provider, path, requested, merged, false);
    let at = libbeachcomber::key::format_address(path);
    if half.rest.is_some() {
        return None;
    }
    if half.template.is_some() {
        return cache
            .memo_record(provider, requested, registry.home(), &at)
            .map(|_| Facet::Memo);
    }
    let records = &merged?.records;
    let is_source = |r: &crate::cache::RecordFreshness| r.source.source_name().is_some();
    let mut tail = at.clone();
    loop {
        if let Some(record) = records.get(&tail) {
            return is_source(record).then_some(Facet::Source);
        }
        match libbeachcomber::key::parent(&tail).filter(|p| !p.is_empty()) {
            Some(up) => tail = up,
            None => break,
        }
    }
    records
        .iter()
        .any(|(t, r)| libbeachcomber::key::within(t, &at) && is_source(r))
        .then_some(Facet::Source)
}

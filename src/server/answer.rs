//! Assembling a read's response: the data half, the template half, the memo half, and the freshness they report.

use super::cache_facet::cache_facet_response;
use super::read::lookup_merged;
use crate::cache::{Cache, MergedRead};
use crate::protocol::Response;
use crate::provider::registry::ProviderRegistry;
use crate::query::{Dir, Home, Instance, Key};
use std::collections::HashMap;

/// A data hit, carrying the freshness [`freshness`] found for it.
///
/// Every node of a merged tree has at least one record at or below it, so a hit
/// with no freshness is a bug in the merge rather than a value to report. The
/// fields are omitted rather than filled in with a zero that would read as
/// "just refreshed".
pub(super) fn hit_response(data: serde_json::Value, freshness: Option<u128>) -> Response {
    debug_assert!(
        freshness.is_some(),
        "a data hit with no record behind it: the merge lost provenance"
    );
    match freshness {
        Some(age_ms) => Response::ok(data, age_ms),
        None => Response {
            data: Some(data),
            ..Response::miss()
        },
    }
}

/// The `age_ms` to report for the node at `rest` (`""` for the
/// whole namespace) in a merged read.
///
/// A leaf is answered by its own record's source entry. An object is
/// answered by the records under it together: the largest of their ages.
/// `None` when no record sits at or below the address, which is also when
/// there is no `data` to report freshness for.
pub(super) fn freshness(read: &MergedRead, rest: &str) -> Option<u128> {
    if let Some(record) = read.records.get(rest) {
        return Some(record.age_ms());
    }
    let mut oldest: Option<u128> = None;
    for (tail, record) in &read.records {
        if !libbeachcomber::key::within(tail, rest) {
            continue;
        }
        let age = record.age_ms();
        oldest = Some(oldest.map_or(age, |o| o.max(age)));
    }
    if oldest.is_some() {
        return oldest;
    }
    // Inside a leaf — an array's element: the record is the array's own.
    let mut at = rest.to_string();
    while let Some(up) = libbeachcomber::key::parent(&at) {
        if let Some(record) = read.records.get(&up) {
            return Some(record.age_ms());
        }
        if up.is_empty() {
            break;
        }
        at = up;
    }
    None
}

/// What the template half of a `get` found, and the memo half beside it.
/// `Default` is "nothing attached", which is every early return in
/// [`template_half`].
#[derive(Default)]
pub(super) struct TemplateHalf {
    /// The node at the requested address in the `template` facet's merged tree.
    pub(super) template: Option<serde_json::Value>,
    /// The part of the address the walk could not consume.
    pub(super) rest: Option<String>,
    /// The address `template` stands at: the requested one, or that of the
    /// string the walk stopped on.
    at: String,
    /// The memos of the template's leaves ([`memo_half`]).
    memo: Option<serde_json::Value>,
    /// The provider's vars, beside a template half when it has any.
    var: Option<serde_json::Value>,
    /// The vars' memos, by name.
    var_memo: Option<serde_json::Value>,
}

/// What a `get` answers once the provider's `return` has read the data: the
/// data it hands out, and the template half beside it.
pub(super) struct Answered {
    pub(super) merged: Option<MergedRead>,
    pub(super) half: TemplateHalf,
}

/// The provider's `return` over `result`, the data its records gave (spec
/// §3.4): the data it answers, and the template half, the node at `path` in
/// the tree the line attaches as the `template` facet.
///
/// The line is read once per answer, over the data read (`result`) and the
/// merged tree of `provider:template` at the same address (`template`), which
/// is a static record: it resolves up the chain from the one path the caller
/// named, and no instance is involved. A return that never calls
/// `facet('template', ...)` attaches nothing, and so does one that fails to
/// render (logged once); one that fails leaves the data as it was.
///
/// A group (object) or a value expression (string) at the address is the
/// template. A string reached with segments still to go is the template too,
/// and the remainder comes back as `rest` for the client to apply to whatever
/// the expression renders. Anything else — a miss, or a non-string scalar in
/// the way — attaches nothing.
pub(super) fn answer(
    cache: &Cache,
    registry: &ProviderRegistry,
    provider: &str,
    address: &[String],
    path: &Dir,
    result: Option<MergedRead>,
    log: bool,
) -> Answered {
    let mut returned =
        crate::shape::provider::returned_over(cache, registry, provider, path, result);
    // The vars are no field: out of the tree a read walks, and beside any
    // template half it sends, for the leaves it holds to read.
    let var = returned
        .template
        .as_mut()
        .and_then(|fields| fields.remove(crate::shape::seeded::VAR_NODE))
        .and_then(|vars| serde_json::to_value(&vars).ok())
        .filter(serde_json::Value::is_object);
    let mut half = template_half(returned.template, address);
    if let Some(template) = &half.template
        && cache.has_memos(provider)
    {
        half.memo = memo_half(
            cache,
            provider,
            path,
            registry.home(),
            template,
            &half.at,
            log,
        );
    }
    if half.template.is_some()
        && let Some(var) = var
    {
        if cache.has_memos(provider) {
            half.var_memo = memo_half(
                cache,
                provider,
                path,
                registry.home(),
                &var,
                crate::shape::seeded::VAR_NODE,
                log,
            );
        }
        half.var = Some(var);
    }
    Answered {
        half,
        merged: returned.read,
    }
}

impl TemplateHalf {
    /// Mark in the memo half each leaf set by an untrusted project file or a
    /// runtime `comb put` with acting calls ([`mark_untrusted`]). When a `put`
    /// acting template covers a prior trusted (non-put) template, the prior
    /// trusted template stands and a `trust` warning is returned.
    pub(super) fn mark(
        &mut self,
        cache: &Cache,
        registry: &ProviderRegistry,
        provider: &str,
        path: &Dir,
        untrusted: &crate::project::Untrusted,
    ) -> Vec<libbeachcomber::protocol::LogLine> {
        let mut warnings = Vec::new();
        if self.template.is_none() && self.var.is_none() {
            return warnings;
        }
        let facet_ns = crate::cache::facet_of(provider, libbeachcomber::key::Facet::Template);
        let records = cache
            .read_merged(&facet_ns, path, &[], registry, crate::cache::Layers::All)
            .map(|read| read.records)
            .unwrap_or_default();
        let has_overlay = records.values().any(|r| {
            matches!(
                r.source,
                crate::cache::Origin::Put | crate::cache::Origin::Persist
            )
        });
        if untrusted.0.is_empty() && !has_overlay {
            return warnings;
        }
        // Only load trust.json and prior layers when there is actually an untrusted
        // project file or an overlay leaf that contains acting calls.
        let overlay_has_acting = has_overlay
            && (self.template.as_ref().is_some_and(tree_has_acting)
                || self.var.as_ref().is_some_and(tree_has_acting));
        if untrusted.0.is_empty() && !overlay_has_acting {
            return warnings;
        }
        let trust_reg = crate::trust::load().ok();
        let prior_persist = overlay_has_acting
            .then(|| {
                cache
                    .read_merged(
                        &facet_ns,
                        path,
                        &[],
                        registry,
                        crate::cache::Layers::Persist,
                    )
                    .map(|r| r.fields)
            })
            .flatten();
        let prior_config = overlay_has_acting
            .then(|| {
                cache.read_merged(&facet_ns, path, &[], registry, crate::cache::Layers::Config)
            })
            .flatten();
        let path_addr = match path {
            Dir::At(p) => Some(p.as_str()),
            Dir::Global => None,
        };
        if let Some(template) = &mut self.template {
            self.memo = mark_untrusted(
                self.memo.take(),
                template,
                provider,
                &facet_ns,
                path_addr,
                &self.at,
                &records,
                prior_persist.as_ref(),
                prior_config.as_ref(),
                trust_reg.as_ref(),
                untrusted,
                &mut warnings,
            );
        }
        if let Some(var) = &mut self.var {
            self.var_memo = mark_untrusted(
                self.var_memo.take(),
                var,
                provider,
                &facet_ns,
                path_addr,
                crate::shape::seeded::VAR_NODE,
                &records,
                prior_persist.as_ref(),
                prior_config.as_ref(),
                trust_reg.as_ref(),
                untrusted,
                &mut warnings,
            );
        }
        warnings
    }
}

fn tree_has_acting(v: &serde_json::Value) -> bool {
    match v {
        serde_json::Value::String(s) => !crate::project::acting_calls(s).is_empty(),
        serde_json::Value::Object(m) => m.values().any(tree_has_acting),
        _ => false,
    }
}

/// Check whether `src` at `at` in `file` is per-leaf approved in `trust_reg`
/// across `client.providers.<p>.template.<at>`, `daemon.providers.<p>.template.<at>`,
/// `client.providers.<p>.var.<name>`, and bare `<at>`.
fn file_leaf_approved(
    trust_reg: Option<&crate::trust::Registry>,
    file: &std::path::Path,
    provider: &str,
    at: &str,
    src: &str,
) -> bool {
    let Some(r) = trust_reg else {
        return false;
    };
    let file_scope = file.to_string_lossy();
    let check = |leaf: &str| {
        r.leaf_decision(&file_scope, leaf, src) == Some(crate::trust::Decision::Approve)
    };
    if let Some(var_name) = at.strip_prefix("var.")
        && check(&format!("client.providers.{provider}.var.{var_name}"))
    {
        return true;
    }
    check(&format!("client.providers.{provider}.template.{at}"))
        || check(&format!("daemon.providers.{provider}.template.{at}"))
        || check(at)
}

/// The memo half with each leaf an untrusted project file or acting `comb put`
/// / `comb persist` set marked `untrusted: <source>` (made where it had no
/// memo). For an acting overlay leaf that is not per-leaf approved, falls back
/// only to a trusted `persist` (for `put`) or trusted `config` template if present.
#[allow(clippy::too_many_arguments)]
fn mark_untrusted(
    memo: Option<serde_json::Value>,
    template: &mut serde_json::Value,
    provider: &str,
    facet_ns: &str,
    path_addr: Option<&str>,
    at: &str,
    records: &HashMap<String, crate::cache::RecordFreshness>,
    prior_persist: Option<&HashMap<String, crate::provider::Value>>,
    prior_config: Option<&MergedRead>,
    trust_reg: Option<&crate::trust::Registry>,
    untrusted: &crate::project::Untrusted,
    warnings: &mut Vec<libbeachcomber::protocol::LogLine>,
) -> Option<serde_json::Value> {
    match template {
        serde_json::Value::String(src) => {
            let rec = records.get(at);
            let overlay_origin = rec.and_then(|r| match r.source {
                crate::cache::Origin::Put => Some(false),
                crate::cache::Origin::Persist => Some(true),
                _ => None,
            });
            if let Some(is_persist) = overlay_origin
                && !crate::project::acting_calls(src).is_empty()
            {
                let scope = crate::trust::overlay_scope(is_persist, facet_ns, path_addr);
                if trust_reg.and_then(|r| r.leaf_decision(&scope, at, src))
                    == Some(crate::trust::Decision::Approve)
                {
                    return memo;
                }
                let segs: Vec<String> = libbeachcomber::key::segments(at)
                    .into_iter()
                    .map(|s| s.into_owned())
                    .collect();
                let lookup_str = |map: Option<&HashMap<String, crate::provider::Value>>| {
                    map.and_then(|fields| crate::provider::lookup_segments(fields, &segs))
                        .and_then(|v| match v {
                            crate::provider::Value::String(s) => Some(s.clone()),
                            _ => None,
                        })
                };
                // For an untrusted `put`, only fall back to `persist` if `persist` is itself
                // read-only or per-leaf approved; otherwise fall back to config.
                let trusted_persist = (!is_persist)
                    .then(|| lookup_str(prior_persist))
                    .flatten()
                    .filter(|p_src| {
                        crate::project::acting_calls(p_src).is_empty()
                            || trust_reg.and_then(|r| {
                                let p_scope =
                                    crate::trust::overlay_scope(true, facet_ns, path_addr);
                                r.leaf_decision(&p_scope, at, p_src)
                            }) == Some(crate::trust::Decision::Approve)
                    });
                // Never fall back to an untrusted project `.comb.toml` acting leaf.
                let trusted_config = prior_config.and_then(|cfg| {
                    let cfg_src = lookup_str(Some(&cfg.fields))?;
                    if crate::project::acting_calls(&cfg_src).is_empty() {
                        return Some(cfg_src);
                    }
                    let cfg_rec = cfg.records.get(at);
                    if let Some(u_file) =
                        cfg_rec.and_then(|r| untrusted.0.get(&r.source.presented_label()))
                        && !file_leaf_approved(trust_reg, u_file, provider, at, &cfg_src)
                    {
                        return None;
                    }
                    Some(cfg_src)
                });
                let fallback = trusted_persist.or(trusted_config);
                let verb = if is_persist {
                    "comb persist"
                } else {
                    "comb put"
                };
                if let Some(trusted_src) = fallback {
                    *src = trusted_src;
                    let key_label = libbeachcomber::key::join(provider, at);
                    let clear_key = format!("{}:template.{}", provider, at);
                    let mut line = libbeachcomber::protocol::LogLine::new(
                        libbeachcomber::protocol::Level::Warn,
                        "trust",
                        format!(
                            "{key_label}: untrusted {verb} with acting call skipped; prior trusted template stands (clear with: comb rm {clear_key})"
                        ),
                    );
                    line.key = Some(key_label);
                    warnings.push(line);
                    return memo;
                }
                return match memo {
                    Some(serde_json::Value::Object(mut m)) => {
                        m.insert("untrusted".into(), verb.into());
                        Some(m.into())
                    }
                    _ => Some(serde_json::json!({"untrusted": verb})),
                };
            }
            let file = rec.and_then(|r| untrusted.0.get(&r.source.presented_label()));
            if let Some(file) = file
                && file_leaf_approved(trust_reg, file, provider, at, src)
            {
                return memo;
            }
            match (memo, file) {
                (memo, None) => memo,
                (Some(serde_json::Value::Object(mut m)), Some(file)) => {
                    m.insert("untrusted".into(), file.display().to_string().into());
                    Some(m.into())
                }
                (_, Some(file)) => {
                    Some(serde_json::json!({"untrusted": file.display().to_string()}))
                }
            }
        }
        serde_json::Value::Object(group) => {
            let mut tree = match memo {
                Some(serde_json::Value::Object(m)) => m,
                _ => serde_json::Map::new(),
            };
            for (k, t) in group {
                let below = libbeachcomber::key::push(at, k);
                if let Some(marked) = mark_untrusted(
                    tree.remove(k),
                    t,
                    provider,
                    facet_ns,
                    path_addr,
                    &below,
                    records,
                    prior_persist,
                    prior_config,
                    trust_reg,
                    untrusted,
                    warnings,
                ) {
                    tree.insert(k.clone(), marked);
                }
            }
            (!tree.is_empty()).then(|| tree.into())
        }
        _ => memo,
    }
}

/// The memo half for `template`, which stands at `at`: for a string, the
/// memo of that leaf a read from `path` finds ([`Cache::memo_record`]); for a
/// group, the tree of its leaves' memos, a leaf with none left out. `None`
/// when no leaf has one. With `log`, each carries the lines its render raised.
pub(super) fn memo_half(
    cache: &Cache,
    provider: &str,
    path: &Dir,
    home: &Home,
    template: &serde_json::Value,
    at: &str,
    log: bool,
) -> Option<serde_json::Value> {
    match template {
        serde_json::Value::String(_) => cache
            .memo_record(provider, path, home, at)
            .map(|memo| memo.half(log)),
        serde_json::Value::Object(group) => {
            let tree: serde_json::Map<String, serde_json::Value> = group
                .iter()
                .filter_map(|(k, t)| {
                    let below = libbeachcomber::key::push(at, k);
                    Some((
                        k.clone(),
                        memo_half(cache, provider, path, home, t, &below, log)?,
                    ))
                })
                .collect();
            (!tree.is_empty()).then(|| tree.into())
        }
        _ => None,
    }
}

/// The node at `path`, an address's segments, in the `template` facet a
/// `return` attached.
pub(super) fn template_half(
    attached: Option<HashMap<String, crate::provider::Value>>,
    path: &[String],
) -> TemplateHalf {
    use crate::provider::Value;
    use libbeachcomber::key::format_address;
    let Some(fields) = attached else {
        return TemplateHalf::default();
    };
    let Some((head, below)) = path.split_first() else {
        return TemplateHalf {
            template: serde_json::to_value(&fields).ok(),
            ..TemplateHalf::default()
        };
    };
    let Some(mut current) = fields.get(head) else {
        return TemplateHalf::default();
    };
    for (i, segment) in below.iter().enumerate() {
        match current {
            Value::Object(map) => match map.get(segment) {
                Some(v) => current = v,
                None => return TemplateHalf::default(),
            },
            // A value expression with the address unconsumed: the client
            // renders it and walks the remainder into the result.
            Value::String(_) => {
                return TemplateHalf {
                    template: serde_json::to_value(current).ok(),
                    rest: Some(format_address(&below[i..])),
                    at: format_address(&path[..=i]),
                    memo: None,
                    ..TemplateHalf::default()
                };
            }
            _ => return TemplateHalf::default(),
        }
    }
    match current {
        Value::Object(_) | Value::String(_) => TemplateHalf {
            template: serde_json::to_value(current).ok(),
            rest: None,
            at: format_address(path),
            memo: None,
            ..TemplateHalf::default()
        },
        _ => TemplateHalf::default(),
    }
}

/// Assemble the response for a resolved read: the data half out of `merged`
/// with its own freshness, and the template and memo halves attached to it.
///
/// `get` and `watch` share this, so a streamed value and a fetched one cannot
/// answer the same key differently. The only thing they do apart is warming:
/// `get` runs sources on a cold miss, `watch` waits for the scheduler.
///
/// An address nothing answers is a miss, at any depth: `p.project.nonesuch`
/// where `project` exists but has no `nonesuch`, or `p.lit.x` where `lit` is a
/// scalar, miss exactly as `p.nonesuch` does. That is the same rule the client
/// applies when it walks an address past a template (a scalar reached with
/// segments left is a miss), so the two halves of the tree agree.
pub(super) fn resolve_halves(
    merged: &Option<MergedRead>,
    target: &Key,
    half: TemplateHalf,
) -> Response {
    let response = match merged {
        Some(m) if target.is_field() => lookup_merged(merged, &target.path)
            .map_or_else(Response::miss, |data| {
                hit_response(data, freshness(m, target.rest()))
            }),
        Some(m) => serde_json::to_value(&m.fields)
            .ok()
            .map_or_else(Response::miss, |data| hit_response(data, freshness(m, ""))),
        None => Response::miss(),
    };
    response
        .with_halves(half.template, half.rest, half.memo)
        .with_vars(half.var, half.var_memo)
}

// Watch reads only from cache — it starts no run on a cold miss (unlike Get).
// A cache miss in a streaming context means the scheduler has not populated the
// entry yet; the caller receives an update when it does.
pub(super) fn read_watch_value(
    cache: &Cache,
    registry: &ProviderRegistry,
    target: &Key,
    requested: &Dir,
    reached: &[Instance],
    layers: crate::cache::Layers,
    untrusted: &crate::project::Untrusted,
) -> Response {
    if layers == crate::cache::Layers::Cache {
        return cache_facet_response(cache, registry, target, requested, reached);
    }
    let provider = &target.provider;
    // A watch frame carries the same two halves a `get` does.
    let merged = cache.read_merged(provider, requested, reached, registry, layers);
    let Answered { merged, mut half } =
        answer_read(cache, registry, target, requested, layers, merged, false);
    let _ = half.mark(cache, registry, provider, requested, untrusted);
    resolve_halves(&merged, target, half)
}

/// What a read of `target` from `requested` answers over `merged`, the data
/// its instances gave: the one step after warming that `get` and `watch`
/// share. A layer facet, or a key already inside a facet, is a plain read and
/// gets no template half; any other is answered through the provider's
/// `return` ([`answer`]), whose template decides whether an unresolvable
/// sub-path is a hit or a miss. Templates are static records, so the template
/// half resolves up the chain from the directory the caller named, not from an
/// instance's root.
pub(super) fn answer_read(
    cache: &Cache,
    registry: &ProviderRegistry,
    target: &Key,
    requested: &Dir,
    layers: crate::cache::Layers,
    merged: Option<MergedRead>,
    log: bool,
) -> Answered {
    use crate::cache::Layers;
    let provider = &target.provider;
    let is_facet = crate::query::parse_facet(provider).ok().flatten().is_some();
    if is_facet {
        return Answered {
            merged,
            half: TemplateHalf::default(),
        };
    }
    match layers {
        Layers::All => {
            // Check `:final` hard overrides (`:final:put > :final:persist`) first:
            // when present at this leaf, they short-circuit `:eval` and `:comb`.
            let final_ns = format!("{provider}:final");
            if let Some(final_merged) =
                cache.read_merged(&final_ns, requested, &[], registry, Layers::All)
            {
                let has_target = if target.path.is_empty() {
                    !final_merged.fields.is_empty()
                } else {
                    crate::provider::lookup_path(&final_merged.fields, target.rest()).is_some()
                };
                if has_target {
                    return Answered {
                        merged: Some(final_merged),
                        half: TemplateHalf::default(),
                    };
                }
            }
            answer(
                cache,
                registry,
                provider,
                &target.path,
                requested,
                merged,
                log,
            )
        }
        Layers::Eval => answer(
            cache,
            registry,
            provider,
            &target.path,
            requested,
            None,
            log,
        ),
        Layers::EvalLive => {
            let mut res = answer(
                cache,
                registry,
                provider,
                &target.path,
                requested,
                None,
                log,
            );
            res.half.memo = None;
            res.half.var_memo = None;
            res
        }
        Layers::Comb
        | Layers::Put
        | Layers::Persist
        | Layers::Config
        | Layers::ConfigAll
        | Layers::ConfigProject
        | Layers::ConfigUser
        | Layers::ConfigDitty
        | Layers::ConfigDefault
        | Layers::Source
        | Layers::NoPut
        | Layers::Cache
        | Layers::Stats
        | Layers::SourcePersist
        | Layers::MemoPersist
        | Layers::History
        | Layers::Acl => Answered {
            merged,
            half: TemplateHalf::default(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_watch_value_field_target_finds_field() {
        use crate::cache::Cache;
        use crate::provider::Value;
        use std::collections::HashMap;

        let cache = Cache::new();
        let mut refs_fields = HashMap::new();
        refs_fields.insert("branch".to_string(), Value::String("main".to_string()));
        cache.put_source(
            "git",
            Some("/repo"),
            "refs",
            refs_fields,
            &crate::provider::Schedule::default(),
            None,
        );

        let registry = ProviderRegistry::shipped(&std::env::vars().collect());
        let (target, _) = Key::parse("git.branch").unwrap();
        let resp = read_watch_value(
            &cache,
            &registry,
            &target,
            &Dir::At("/repo".into()),
            &[Instance::new("refs", Some("/repo"))],
            crate::cache::Layers::All,
            &Default::default(),
        );
        assert!(resp.ok);
        assert_eq!(
            resp.data.unwrap(),
            serde_json::Value::String("main".to_string())
        );
    }

    /// Freshness is per record, not per entry: a leaf reports its own record's
    /// source entry, and an object reports the largest age among the records
    /// under it and is stale if any one of them is.
    ///
    /// Two static maps in one entry, written five seconds apart with TTLs that
    /// make the first stale and the second fresh. The clock is paused so the
    /// gap is exactly five seconds every run.
    #[tokio::test(start_paused = true)]
    async fn freshness_is_the_record_s_own_then_the_oldest_of_an_object_s() {
        use crate::cache::Cache;
        use crate::provider::Value;

        let cache = Cache::new();
        let registry = ProviderRegistry::new();
        // `put` carrying `--ttl 1s`, and a config seed with a long one.
        cache
            .write_static(
                "p",
                None,
                &crate::cache::Origin::Put,
                "x",
                Value::Int(1),
                Some(1),
            )
            .expect("put accepted");
        tokio::time::advance(std::time::Duration::from_secs(5)).await;
        cache
            .write_static(
                "p",
                None,
                &crate::cache::Origin::Config("t.toml".into()),
                "",
                Value::Object([("y".to_string(), Value::Int(2))].into_iter().collect()),
                Some(100),
            )
            .expect("put accepted");

        let read = cache
            .read_merged(
                "p",
                &crate::query::Dir::Global,
                &[],
                &registry,
                crate::cache::Layers::All,
            )
            .expect("both maps");

        assert_eq!(
            freshness(&read, "x"),
            Some(5000),
            "the older record's own age"
        );
        assert_eq!(freshness(&read, "y"), Some(0), "the newer record's own age");
        assert_eq!(
            freshness(&read, ""),
            Some(5000),
            "the assembled object takes the largest age"
        );
        assert_eq!(freshness(&read, "nope"), None, "no record, no freshness");
    }

    /// An empty object is a record at its own tail, so a farther layer's `{}`
    /// used to leave provenance standing at a node a nearer layer had filled —
    /// and the node then reported the empty record's age instead of the age of
    /// what actually answers there.
    #[tokio::test(start_paused = true)]
    async fn a_shadowed_empty_object_leaves_no_phantom_provenance() {
        use crate::cache::Cache;
        use crate::provider::Value;
        use std::collections::HashMap;

        let cache = Cache::new();
        let registry = ProviderRegistry::new();
        // The far layer: the global entry, holding `tree` as an empty node.
        cache
            .write_static(
                "p",
                None,
                &crate::cache::Origin::Put,
                "tree",
                Value::Object(HashMap::new()),
                None,
            )
            .expect("put accepted");
        tokio::time::advance(std::time::Duration::from_secs(9)).await;
        // The near layer: a directory below it, filling that node in.
        cache
            .write_static(
                "p",
                Some("/x/y"),
                &crate::cache::Origin::Put,
                "tree.left",
                Value::Int(1),
                None,
            )
            .expect("put accepted");

        let read = cache
            .read_merged(
                "p",
                &crate::query::Dir::At("/x/y".into()),
                &[],
                &registry,
                crate::cache::Layers::All,
            )
            .expect("both layers");

        assert_eq!(
            freshness(&read, "tree"),
            Some(0),
            "the node reports the record that answers it, not the empty one it replaced"
        );
        assert_eq!(
            freshness(&read, ""),
            Some(0),
            "and so does the root the node sits in"
        );
    }
}

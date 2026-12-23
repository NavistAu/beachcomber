//! `get`: bringing each demanded Source up to date along its instance chain, then answering from what is stored. `watch` reads the same chains.

use super::Ctx;
use super::answer::{Answered, answer_read, resolve_halves};
use super::cache_facet::cache_facet_response;
use crate::cache::{Cache, MergedRead};
use crate::protocol::{Response, Wait};
use crate::provider::registry::ProviderRegistry;
use crate::provider::source_call::instance_key;
use crate::query::{Ask, Dir, Found, Instance, InstanceWalk, Key, QueryPlan};
use crate::run::{Outcome, Want};
use crate::scheduler::SchedulerMessage;
use libbeachcomber::protocol::{Level, LogLine};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tracing::warn;

/// The root of `provider`'s Source `source` for `dir`
/// ([`ProviderRegistry::instance_root`]), and whether its line was rendered to
/// find it, without holding an async worker for a render: a config Source's
/// `root` line can run a command (`exec`, up to its timeout), fetch a URL or
/// call a plugin. The registry keeps each rendered root per directory while
/// the directories on its walk are as they were (one `stat` each, here), so
/// only the first request for a directory, and the first after a marker on
/// its walk came or went, pays for the render, on the blocking pool; a kept
/// root, and a test Source's own, resolve in place.
pub(super) async fn root_for_with(
    registry: &Arc<ProviderRegistry>,
    provider: &str,
    source: &str,
    dir: &str,
    fresh: bool,
) -> Result<(Found, bool), String> {
    if registry.renders_root(provider, source) {
        if let Some(kept) = registry.kept_root_with(provider, source, dir, fresh) {
            return Ok((kept, false));
        }
        let (registry, provider, source, dir) = (
            Arc::clone(registry),
            provider.to_string(),
            source.to_string(),
            dir.to_string(),
        );
        return tokio::task::spawn_blocking(move || {
            registry.instance_root(&provider, &source, &dir)
        })
        .await
        .map_err(|e| format!("resolving the root failed: {e}"))?
        .map(|found| (found, true));
    }
    registry
        .instance_root(provider, source, dir)
        .map(|found| (found, false))
}

/// The roots found so far by one request, so Sources that find theirs the same
/// way ([`crate::provider::Source::root_key`]) ask once per directory.
#[derive(Default)]
pub(super) struct RootMemo {
    known: HashMap<(String, String, String), Found>,
    /// Whether any root was rendered, not answered from a kept one.
    rendered: bool,
}

/// The next instance of `walk`'s chain, or `None` when the chain is over.
pub(super) async fn next_instance(
    walk: &mut InstanceWalk,
    registry: &Arc<ProviderRegistry>,
    provider: &str,
    source: &str,
    memo: &mut RootMemo,
) -> Result<Option<Dir>, String> {
    next_instance_with(walk, registry, provider, source, memo, true).await
}

pub(super) async fn next_instance_with(
    walk: &mut InstanceWalk,
    registry: &Arc<ProviderRegistry>,
    provider: &str,
    source: &str,
    memo: &mut RootMemo,
    fresh: bool,
) -> Result<Option<Dir>, String> {
    let answer = match walk.ask() {
        Ask::Done => return Ok(None),
        Ask::Home => Found::Home,
        Ask::Root(dir) => {
            let how = registry
                .source(provider, source)
                .map_or_else(|| source.to_string(), |s| s.root_key());
            let key = (provider.to_string(), how, dir.clone());
            match memo.known.get(&key) {
                Some(known) => known.clone(),
                None => {
                    let (found, rendered) =
                        root_for_with(registry, provider, source, &dir, fresh).await?;
                    memo.rendered |= rendered;
                    memo.known.insert(key, found.clone());
                    found
                }
            }
        }
    };
    walk.step(answer)
}

/// The Sources a plan reads, for the instances that matter to its layers: the
/// `put` layer is what `put` wrote, so no Source is involved.
pub(super) fn read_demand(plan: &QueryPlan) -> crate::query::SourceDemand {
    if plan.layers.skips_warming() {
        crate::query::SourceDemand::Sources(Vec::new())
    } else {
        plan.demand.clone()
    }
}

/// Every instance of every Source `plan` reads, each Source's chain in full:
/// what a read that cannot stop at the first hit (a whole namespace, a `watch`,
/// the `:cache` report) consults. An error is a `root` that could not be worked
/// out.
pub(super) async fn all_instances(
    registry: &Arc<ProviderRegistry>,
    plan: &QueryPlan,
) -> Result<Vec<Instance>, String> {
    let mut out = Vec::new();
    let mut memo = RootMemo::default();
    for source in crate::query::demanded_source_names(registry, &plan.provider, &read_demand(plan))
    {
        let dir = &plan.requested_path;
        out.extend(chain(registry, &plan.provider, &source, dir, &mut memo).await?);
    }
    Ok(out)
}

/// Every instance of `provider`'s Source `source` a read from `dir` reaches,
/// nearest first, its roots found through `memo`.
async fn chain(
    registry: &Arc<ProviderRegistry>,
    provider: &str,
    source: &str,
    dir: &Dir,
    memo: &mut RootMemo,
) -> Result<Vec<Instance>, String> {
    let mut walk = registry.instance_walk(provider, source, dir);
    let mut found = Vec::new();
    while let Some(root) = next_instance(&mut walk, registry, provider, source, memo).await? {
        found.push(Instance {
            source: source.to_string(),
            root,
        });
    }
    Ok(found)
}

/// What a read asks of each instance it reaches.
#[derive(Clone, Copy, Debug)]
pub(super) struct Read {
    /// `--force`: a run that begins now, past the failback backoff.
    force: bool,
    /// `--fresh`: synchronously validate inputs, walked root dirs, and tree barriers.
    fresh: bool,
    /// How long the read waits for each run it needs.
    wait: Wait,
    /// When the read began: every wait counts from here.
    began: tokio::time::Instant,
}

impl Read {
    fn new(force: bool, fresh: bool, wait: Wait) -> Self {
        Self {
            force,
            fresh,
            wait,
            began: tokio::time::Instant::now(),
        }
    }

    /// Until when the read waits for a run, given what it waits for when the
    /// call says nothing (`budget`: `Some` for a record it has, `None`, the
    /// run's end, for a cold one or a forced run); `None` is to the run's
    /// end.
    fn until(&self, budget: Option<Duration>) -> Option<tokio::time::Instant> {
        match self.wait {
            Wait::Budget => budget.map(|budget| self.began + budget),
            Wait::For(wait) => Some(self.began + wait),
            Wait::Forever => None,
        }
    }
}

/// A run a read started or took, and how long it waits for it: `None` is to
/// its end.
pub(super) struct Pending {
    run: crate::run::Run,
    until: Option<tokio::time::Instant>,
}

/// Start the run, or take the one in flight, that one instance of a Source
/// needs for `read`, and say how long the read waits for it. `None` when it
/// needs none: its record is valid (within its lifetime, its stat inputs as
/// its run found them), or it is in failback backoff (only `--force` runs past
/// that). `root` is the instance: the cache entry its records live at.
///
/// | The read finds | It runs | It waits for |
/// |---|---|---|
/// | a valid record | nothing | nothing |
/// | a record whose inputs changed | the run in flight if it sees them as they are, or one | the call's `wait`, else the Source's budget |
/// | a record past its lifetime (`stale`) | the run in flight, or one | as above |
/// | nothing stored | the run in flight, or one | the call's `wait`, else the run's end |
/// | anything, with `--force` | one that begins now | as above |
///
/// The check stats the record's inputs on the request task: one `stat` per
/// input, bounded by their count, not by time.
///
/// The decision is per instance, never per provider: a warm sibling says
/// nothing about this one. A run replaces the instance's map when it succeeds
/// and leaves it when it fails, so the static records sharing the entry, and
/// the last good value, stand either way.
pub(super) async fn start_for_read(
    registry: &Arc<ProviderRegistry>,
    cache: &Arc<Cache>,
    provider: &str,
    source_name: &str,
    root: Option<&str>,
    read: Read,
) -> Option<Pending> {
    let source = registry.source_at(provider, source_name, root)?;
    let want = if read.force {
        Want::Forced
    } else {
        // A valid instance is the common read: answered before anything
        // shared is locked.
        Want::for_read(crate::provider::source_call::record_state_with(
            registry,
            cache,
            provider,
            source_name,
            root,
            read.fresh,
        ))?
    };
    // A record it has is waited for up to the Source's budget; a cold one,
    // or a forced run, to the run's end — except when a cold persisted Source
    // has a `:comb:source:persist` row available to fall back to, in which case we
    // wait up to the Source's budget (or `--wait`) and fall back if still in
    // flight. Warm reads never touch SQLite, and cold-miss probes run on
    // Tokio's blocking pool.
    let has_latest_fallback = if matches!(want, Want::Cold) && !read.force && source.has_persist() {
        if let Some(mgr) = cache.persist_manager() {
            let reg = Arc::clone(registry);
            let src = Arc::clone(&source);
            let prov = provider.to_string();
            let sname = source_name.to_string();
            let dir = root.map(str::to_string);
            tokio::task::spawn_blocking(move || {
                let fields =
                    super::history::source_persisted_fields(&mgr, src.as_ref(), &prov, &sname);
                fields.iter().any(|f| {
                    super::history::query_latest_field(&mgr, &reg, &prov, f, dir.as_deref())
                        .is_some()
                })
            })
            .await
            .unwrap_or(false)
        } else {
            false
        }
    } else {
        false
    };
    let until = read.until(
        (matches!(want, Want::Changed | Want::Any) || has_latest_fallback)
            .then(|| source.metadata().schedule.budget),
    );
    let key = instance_key(provider, source_name, root);
    let run = registry.runs().start(want, registry, cache, &key)?;
    Some(Pending { run, until })
}

/// A read of an instance whose Source watches its tree waits until the file
/// events from before it have arrived: a change in the tree, which no stat
/// sees, is then in the record's state for [`start_for_read`] to find.
pub(super) async fn hear_tree(
    registry: &Arc<ProviderRegistry>,
    cache: &Arc<Cache>,
    provider: &str,
    source_name: &str,
    root: Option<&str>,
    read: Read,
) {
    if read.force || !read.fresh {
        return;
    }
    if let Some(barrier) =
        crate::provider::source_call::tree_barrier(registry, cache, provider, source_name, root)
    {
        barrier.pass(read.began).await;
    }
}

/// Wait for each of `pending`, all under way together, until its deadline:
/// whether any ended in time. A run that is not over by then goes on and
/// records itself; the read answers with what is stored.
///
/// A run that failed is a miss (its failure is logged where it is recorded),
/// and the read goes on to the rest of the chain. One that failed because a
/// Source it calls failed, or called itself, is a fault in the lines, not in
/// the world: the read shows it, as it shows a `root` that fails.
pub(super) async fn settle(pending: Vec<Pending>) -> Result<bool, String> {
    let mut ended = false;
    for Pending { run, until } in pending {
        let outcome = match until {
            None => Some(run.outcome().await),
            Some(deadline) => run.outcome_by(deadline).await,
        };
        match outcome {
            Some(Outcome::Failed {
                message,
                fault: true,
            }) => return Err(message),
            Some(_) => ended = true,
            None => {}
        }
    }
    Ok(ended)
}

/// The instances, by provider, of the Sources `provider`'s `result` and
/// `return` lines call, as a read from `dir` reaches them, and whether a `root`
/// was rendered to find them, not answered from a kept one. A `root` that
/// needs rendering is rendered here, off the async workers.
pub(super) async fn called_instances(
    registry: &Arc<ProviderRegistry>,
    provider: &str,
    dir: &Dir,
) -> Result<(Vec<(String, Vec<Instance>)>, bool), String> {
    let called: Vec<(String, String)> = registry.lines().all_calls(provider).to_vec();
    let mut out: Vec<(String, Vec<Instance>)> = Vec::new();
    let mut memo = RootMemo::default();
    for (called_provider, source) in &called {
        // A disabled provider or Source has no instances: the Source is not
        // run for a call, and the call is a miss.
        if registry.is_disabled(called_provider)
            || registry.is_source_disabled(called_provider, source)
        {
            continue;
        }
        let found = chain(registry, called_provider, source, dir, &mut memo).await?;
        match out.iter_mut().find(|(p, _)| p == called_provider) {
            Some((_, instances)) => instances.extend(found),
            None => out.push((called_provider.clone(), found)),
        }
    }
    Ok((out, memo.rendered))
}

/// Bring up to date, as `read` asks, every Source of another provider that
/// `provider`'s `result` and `return` lines call, at each instance a read from
/// `dir` reaches (their runs started together, then waited for), and say
/// which those were and whether the read must be made again: a run ended, or
/// a root was resolved that the first read did not have. What the lines then
/// render over is stored. These calls are part of the read: its budget
/// applies to them.
pub(super) async fn warm_called(
    registry: &Arc<ProviderRegistry>,
    cache: &Arc<Cache>,
    provider: &str,
    dir: &Dir,
    read: Read,
) -> Result<(Vec<(String, Vec<Instance>)>, bool), String> {
    let (called, resolved) = called_instances(registry, provider, dir).await?;
    for (called_provider, instances) in &called {
        for instance in instances {
            let root = instance.root.address();
            hear_tree(
                registry,
                cache,
                called_provider,
                &instance.source,
                root,
                read,
            )
            .await;
        }
    }
    let mut pending = Vec::new();
    for (called_provider, instances) in &called {
        for instance in instances {
            if let Some(p) = start_for_read(
                registry,
                cache,
                called_provider,
                &instance.source,
                instance.root.address(),
                read,
            )
            .await
            {
                pending.push(p);
            }
        }
    }
    let ended = settle(pending).await?;
    Ok((called, resolved || ended))
}

/// What a climb does at each instance it reaches.
#[derive(Clone, Copy)]
pub(super) enum Climb {
    /// Bring the instance up to date as the read asks, then read.
    Warm(Read),
    /// Only find the instances; run nothing (`refresh` hands them to the
    /// scheduler).
    Select,
}

/// Where a climb got to.
pub(super) struct Climbed {
    /// The instances brought up to date and demanded, nearest first: every
    /// one visited but those a `put` answered.
    pub(super) reached: Vec<Instance>,
    /// Every instance visited, one a `put` answered included (which is not in
    /// `reached`: nothing runs or is kept warm for it).
    visited: Vec<Instance>,
    /// The merged read at the end.
    merged: Option<MergedRead>,
}

/// One demanded Source's walk up its instances, with the next root found but
/// not yet visited.
pub(super) struct Walking {
    name: String,
    walk: InstanceWalk,
    next: Option<Dir>,
    over: bool,
}

/// How near a root is to the directory read: deeper is nearer, and the
/// instance at `~` is the farthest of all.
pub(super) fn nearness(root: &Dir) -> i64 {
    match root {
        Dir::At(root) => std::path::Path::new(root).components().count() as i64,
        Dir::Global => -1,
    }
}

/// Whether a merged read answers a field read: only a leaf does. An object is
/// the union of what each instance says, so it is complete only at `~`, the
/// same as a namespace read.
pub(super) fn answers_field(merged: &Option<MergedRead>, target: &Key) -> bool {
    target.is_field()
        && merged.as_ref().is_some_and(|m| {
            crate::provider::lookup_segments(&m.fields, &target.path)
                .is_some_and(|v| !matches!(v, crate::provider::Value::Object(_)))
        })
}

/// The instance chains of every demanded Source, climbed together nearest
/// first, until the merged read answers or every chain is over.
///
/// Every Source is asked for its next root before any instance is visited, and
/// the nearest root among them is visited next, `~` last. A Source whose next
/// root is far cannot therefore answer before another Source's nearer one.
/// After each visit the merged read is tried: a field read stops on a leaf; a
/// namespace read, and a field that is an object, take every level.
///
/// Each instance's run starts as the climb reaches it, and the read waits for
/// the runs of a level together before it tries the merged read there. A read
/// that cannot stop early (a namespace, or a provider whose lines decide what
/// exists) starts every run it needs before it waits for any.
///
/// `honor_put` lets a field a `put` states at an instance be answered there,
/// without running the Source it hides.
pub(super) async fn climb(
    registry: &Arc<ProviderRegistry>,
    cache: &Arc<Cache>,
    plan: &QueryPlan,
    demanded: &[String],
    mode: Climb,
    honor_put: bool,
) -> Result<Climbed, String> {
    let provider = plan.provider.as_str();
    // Under the shipped lines a field is its Source's, and a `put` or a hit
    // settles it early. Under any other a line decides what exists, so a read
    // takes every level and honours no put's shortcut.
    let by_default = registry.reads_by_default(provider);
    let honor_put = honor_put && by_default;
    let mut walking: Vec<Walking> = demanded
        .iter()
        .map(|name| Walking {
            name: name.clone(),
            walk: registry.instance_walk(provider, name, &plan.requested_path),
            next: None,
            over: false,
        })
        .collect();
    let mut memo = RootMemo::default();
    let mut out = Climbed {
        reached: Vec::new(),
        visited: Vec::new(),
        merged: None,
    };
    let stops_early = by_default && plan.target.is_field();
    let mut pending = Vec::new();
    let climb_fresh = matches!(mode, Climb::Warm(r) if r.fresh);
    loop {
        for w in walking.iter_mut() {
            if w.next.is_none() && !w.over {
                match next_instance_with(
                    &mut w.walk,
                    registry,
                    provider,
                    &w.name,
                    &mut memo,
                    climb_fresh,
                )
                .await?
                {
                    Some(root) => w.next = Some(root),
                    None => w.over = true,
                }
            }
        }
        let nearest = walking
            .iter()
            .filter_map(|w| w.next.as_ref().map(nearness))
            .max();
        let Some(nearest) = nearest else {
            if !pending.is_empty() || out.merged.is_none() {
                settle(std::mem::take(&mut pending)).await?;
                out.merged = read_chain_merged(cache, registry, plan, &out.visited);
            }
            return Ok(out);
        };
        for w in walking.iter_mut() {
            if w.next.as_ref().is_none_or(|root| nearness(root) != nearest) {
                continue;
            }
            let root = w.next.take().expect("checked above");
            out.visited.push(Instance {
                source: w.name.clone(),
                root: root.clone(),
            });
            if honor_put
                && plan.target.is_field()
                && cache.put_answers(provider, root.address(), plan.target.rest())
            {
                continue;
            }
            if let Climb::Warm(read) = mode {
                hear_tree(registry, cache, provider, &w.name, root.address(), read).await;
                pending.extend(
                    start_for_read(registry, cache, provider, &w.name, root.address(), read).await,
                );
            }
            out.reached.push(Instance {
                source: w.name.clone(),
                root,
            });
        }
        if stops_early {
            settle(std::mem::take(&mut pending)).await?;
            out.merged = read_chain_merged(cache, registry, plan, &out.visited);
            if answers_field(&out.merged, &plan.target) {
                return Ok(out);
            }
        }
    }
}

/// The merged read of `plan`'s address over the `visited` instances.
pub(super) fn read_chain_merged(
    cache: &Cache,
    registry: &ProviderRegistry,
    plan: &QueryPlan,
    visited: &[Instance],
) -> Option<MergedRead> {
    cache.read_merged(
        &plan.provider,
        &plan.requested_path,
        visited,
        registry,
        plan.layers,
    )
}

/// The value at `field` in a merged read, as wire JSON.
///
/// `provider::Value` is `#[serde(untagged)]` over JSON-native shapes, so the
/// conversion cannot fail; `.ok()` rather than a `Null` stand-in so that if it
/// somehow did, the address reads as absent instead of as a stored null. Every
/// conversion out of a merged tree takes that line.
pub(super) fn lookup_merged(
    merged: &Option<MergedRead>,
    path: &[String],
) -> Option<serde_json::Value> {
    let value = crate::provider::lookup_segments(&merged.as_ref()?.fields, path)?;
    serde_json::to_value(value).ok()
}

/// `get`: the key's plan, then each demanded Source brought up to date along
/// its instance chain, nearest first, and the halves assembled from what is
/// stored.
#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_get(
    ctx: &Ctx,
    registry: &Arc<ProviderRegistry>,
    key: &str,
    path: Option<&str>,
    force: bool,
    wait: Wait,
    log: Option<Level>,
    physical: bool,
    fresh: bool,
    passive: bool,
) -> Response {
    let (cache, scheduler) = (&ctx.cache, &ctx.scheduler);
    // One source-aware plan drives the whole request: provider, resolved
    // path, parsed target, and the warming demand. Get and Watch both
    // build this so they share identical key semantics.
    let requested = path;
    let mut plan = match QueryPlan::build_with(key, requested, physical, registry) {
        Ok(plan) => plan,
        Err(msg) => return Response::error(msg),
    };
    // The project files on the read's chain are in force before anything is read: when that
    // put their Sources in force, the read is planned again under the registry that has them.
    // Passive reads skip `ensure` so they never mutate project layer timestamps, sweep layers,
    // or trigger a registry reload.
    let swapped = if passive {
        None
    } else {
        ctx.projects
            .ensure(&plan.requested_path, plan.walked.as_ref(), cache, registry)
            .await
    };
    let registry = match &swapped {
        Some(next) => {
            plan = match QueryPlan::build_with(key, requested, physical, next) {
                Ok(plan) => plan,
                Err(msg) => return Response::error(msg),
            };
            next
        }
        None => registry,
    };
    let provider_name = plan.provider.as_str();

    // Refresh in-process telemetry on non-passive reads of `_` (skipping when
    // reading only theme keys so passive theme lookups stay lock-free/instant).
    if provider_name == crate::self_provider::SELF_PROVIDER
        && !passive
        && plan.layers.includes_sources()
        && !matches!(
            plan.target.path.first().map(String::as_str),
            Some("theme" | "themes" | "theme_overrides" | "ditty")
        )
    {
        let instances = scheduler.get_instances().await;
        crate::self_provider::refresh_telemetry(
            cache,
            ctx.start_instant,
            ctx.config.config_file(),
            &instances,
        );
    }

    // `p:cache` reports on what is cached: nothing is warmed, no demand
    // is signalled, and no template is attached. It reports the records
    // a read would find, so it follows every chain in full.
    if plan.layers == crate::cache::Layers::Cache {
        let instances = match all_instances(registry, &plan).await {
            Ok(instances) => instances,
            Err(msg) => {
                warn!(
                    provider = %provider_name,
                    path = plan.requested_path.address(),
                    "get {key}: {msg}"
                );
                return Response::error(msg);
            }
        };
        return cache_facet_response(
            cache,
            registry,
            &plan.target,
            &plan.requested_path,
            &instances,
        );
    }

    // `p:stats` reports run timings as `p:cache` reports records: nothing is
    // warmed and no demand is signalled.
    if plan.layers == crate::cache::Layers::Stats {
        let instances = match all_instances(registry, &plan).await {
            Ok(instances) => instances,
            Err(msg) => {
                warn!(
                    provider = %provider_name,
                    path = plan.requested_path.address(),
                    "get {key}: {msg}"
                );
                return Response::error(msg);
            }
        };
        return super::stats_facet::stats_facet_response(
            cache,
            registry,
            super::stats_facet::stats_head(key),
            &plan.target,
            &plan.requested_path,
            &instances,
        );
    }

    // `p:history`, `p:source:persist`, and `p:memo:persist` read on demand from
    // SQLite: nothing is warmed, no demand is signalled, and no template is attached.
    if plan.layers == crate::cache::Layers::History {
        return super::history::handle_history_facet(ctx, registry, key, &plan).await;
    }
    if plan.layers == crate::cache::Layers::SourcePersist {
        return super::history::handle_source_persist_facet(ctx, registry, &plan).await;
    }
    if plan.layers == crate::cache::Layers::MemoPersist {
        return super::history::handle_memo_persist_facet(ctx, &plan).await;
    }
    if plan.layers == crate::cache::Layers::Acl {
        return handle_acl_facet(ctx, &plan);
    }
    if matches!(
        plan.layers,
        crate::cache::Layers::ConfigAll
            | crate::cache::Layers::ConfigProject
            | crate::cache::Layers::ConfigUser
            | crate::cache::Layers::ConfigDitty
            | crate::cache::Layers::ConfigDefault
    ) {
        let read = Read::new(force, fresh, wait);
        return handle_config_tier_get(ctx, registry, &plan, read).await;
    }

    // The two halves are addressed from different places. A template is
    // a static record, and static records resolve up the chain from the
    // directory the caller is standing in — so the template half reads
    // from the requested path, which the plan already canonicalised. The
    // data half reads the instances the walk below reaches.
    let template_path = &plan.requested_path;

    // `--force` re-executes below, per instance; nothing is evicted
    // here. Evicting the addressed entry wholesale used to take the
    // static records with it.
    if force && registry.is_disabled(provider_name) {
        return Response::error(format!(
            "cannot --force disabled provider '{provider_name}': no source to re-execute \
             (enabled = false)"
        ));
    }

    // Every Source the key demands is brought up to date on its own
    // terms — one cold source is no longer covered for by a warm
    // sibling — and each at its instances, nearest first. `plan.demand`
    // is every Source for a bare namespace and the owning Source for a
    // field, which is what makes this one loop serve both — and what
    // makes it the same set `refresh` re-executes. The `put` layer is
    // what `put` wrote: no Source has anything to run for it.
    let demanded =
        crate::query::demanded_source_names(registry, provider_name, &read_demand(&plan));
    if force
        && let Some(off) =
            crate::query::only_disabled_sources(registry, provider_name, &read_demand(&plan))
    {
        return Response::error(format!(
            "cannot --force disabled source {off}: no source to re-execute (enabled = false)"
        ));
    }
    // How long the read waits for each run it needs: its budgets
    // count from now.
    let read = Read::new(force, fresh, wait);
    let debug_started =
        !passive && log == Some(Level::Debug) && registry.logs.want_debug(provider_name);

    // The instance chains, climbed together nearest first ([`climb`]):
    // each instance is brought up to date and the merged read asked for
    // the address. A field read stops on a leaf; a namespace read has no
    // single address to satisfy, so it takes every level.
    // Passive reads only select instances and read what is already cached,
    // never executing cold or stale Sources.
    let climb_mode = if passive {
        Climb::Select
    } else {
        Climb::Warm(read)
    };
    let Climbed {
        reached,
        visited,
        mut merged,
    } = match climb(
        registry,
        cache,
        &plan,
        &demanded,
        climb_mode,
        !force && plan.layers != crate::cache::Layers::Source,
    )
    .await
    {
        Ok(climbed) => climbed,
        Err(msg) => {
            warn!(
                provider = %provider_name,
                path = plan.requested_path.address(),
                "get {key}: {msg}"
            );
            return Response::error(msg);
        }
    };

    // The Sources the provider's lines call are brought up to date
    // before the lines render, which do no IO: a cold one runs here,
    // once. After the provider's own, so a callee that reads the
    // provider (`comb.<p>`) finds it warm. A provider whose lines call
    // nothing pays nothing.
    let called = if !passive
        && plan.layers != crate::cache::Layers::Put
        && registry.lines().has_calls(provider_name)
    {
        match warm_called(registry, cache, provider_name, &plan.requested_path, read).await {
            Ok((called, changed)) => {
                // The first read of the lines found no root resolved
                // for the called Sources, or them cold: read again.
                if changed {
                    merged = read_chain_merged(cache, registry, &plan, &visited);
                }
                called
            }
            Err(msg) => {
                warn!(
                    provider = %provider_name,
                    path = plan.requested_path.address(),
                    "get {key}: {msg}"
                );
                return Response::error(msg);
            }
        }
    } else {
        Vec::new()
    };

    // A field the Source's last run left absent is absent until it runs
    // again, as a field it produced is present until then: the read is
    // answered from that run, never by running the Source once more.

    // Demand every instance the read reached, so each is kept warm and,
    // the first time, its schedule is registered. The Sources the
    // lines call are kept warm the same way, while they are called.
    // The instances whose lines a read that asks for its log is told.
    let logged: Vec<(String, Instance)> = match log {
        None => Vec::new(),
        Some(_) => reached
            .iter()
            .map(|i| (provider_name.to_string(), i.clone()))
            .chain(
                called
                    .iter()
                    .flat_map(|(p, is)| is.iter().map(move |i| (p.clone(), i.clone()))),
            )
            .collect(),
    };
    if !passive {
        for (called_provider, instances) in called {
            scheduler
                .send(SchedulerMessage::QueryActivity {
                    provider: called_provider,
                    instances,
                })
                .await;
        }
        if !reached.is_empty() {
            scheduler
                .send(SchedulerMessage::QueryActivity {
                    provider: provider_name.to_string(),
                    instances: reached,
                })
                .await;
        }
    }

    // The template half is what the provider's `return` attaches over
    // the data read: `get box.widgets.foo` where `box.widgets` is an
    // object without a `foo` is a hit when a template answers there, a
    // miss otherwise. Both halves, assembled the one way `watch`
    // assembles them.
    let Answered { merged, mut half } = answer_read(
        cache,
        registry,
        &plan.target,
        template_path,
        plan.layers,
        merged,
        log.is_some(),
    );
    let untrusted = ctx.projects.untrusted(&plan.requested_path);
    let mut trust_warnings = half.mark(cache, registry, provider_name, template_path, &untrusted);
    // `--force` computes the value afresh: a Source re-executes, and
    // a template renders past its memo on the client. A static
    // namespace has no Source, so only a template half gives a forced
    // read something to do.
    if force && half.template.is_none() && registry.is_static_namespace(provider_name) {
        return Response::error(format!(
            "cannot --force static namespace '{provider_name}': no source to re-execute from"
        ));
    }
    let mut response = resolve_halves(&merged, &plan.target, half);
    // `:comb:source:persist` fallback on cold miss / decay eviction / initial Source failure.
    // Warm reads whose owning Source(s) already have a live `CacheSourceEntry` in RAM
    // treat missing fields as legitimately absent and never touch SQLite.
    if matches!(
        plan.layers,
        crate::cache::Layers::All | crate::cache::Layers::Comb
    ) && super::history::provider_has_persist(registry, provider_name)
        && let Some(mgr) = cache.persist_manager()
    {
        let source_is_warm = |sname: &str| {
            visited.iter().any(|inst| {
                inst.source == sname && cache.has_source(provider_name, inst.root.address(), sname)
            })
        };
        let cold_persisted_sources: Vec<String> = demanded
            .iter()
            .filter(|sname| {
                registry
                    .source(provider_name, sname)
                    .is_some_and(|s| s.has_persist())
                    && !source_is_warm(sname)
            })
            .cloned()
            .collect();

        if !cold_persisted_sources.is_empty() {
            if plan.target.is_field() {
                if response.data.is_none() {
                    let reg = Arc::clone(registry);
                    let prov = provider_name.to_string();
                    let tpath = plan.target.path.clone();
                    let dir = plan.requested_path.address().map(str::to_string);
                    if let Ok(Some((val, recorded_at))) = tokio::task::spawn_blocking(move || {
                        super::history::query_latest_for_target(
                            &mgr,
                            &reg,
                            &prov,
                            &tpath,
                            dir.as_deref(),
                        )
                    })
                    .await
                    {
                        response.data = Some(val);
                        response.age_ms = Some(u128::from(
                            crate::persist::now_ms().saturating_sub(recorded_at),
                        ));
                    }
                }
            } else {
                let existing_keys: std::collections::HashSet<String> = match &response.data {
                    Some(serde_json::Value::Object(map)) => map.keys().cloned().collect(),
                    _ => std::collections::HashSet::new(),
                };
                let reg = Arc::clone(registry);
                let prov = provider_name.to_string();
                let dir = plan.requested_path.address().map(str::to_string);
                if let Ok(found) = tokio::task::spawn_blocking(move || {
                    let mut missing_fields = Vec::new();
                    for sname in &cold_persisted_sources {
                        if let Some(source) = reg.source(&prov, sname) {
                            for f in super::history::source_persisted_fields(
                                &mgr,
                                source.as_ref(),
                                &prov,
                                sname,
                            ) {
                                if !existing_keys.contains(&f) && !missing_fields.contains(&f) {
                                    missing_fields.push(f);
                                }
                            }
                        }
                    }
                    missing_fields
                        .into_iter()
                        .filter_map(|f| {
                            super::history::query_latest_field(
                                &mgr,
                                &reg,
                                &prov,
                                &f,
                                dir.as_deref(),
                            )
                            .map(|(v, at)| (f, v, at))
                        })
                        .collect::<Vec<_>>()
                })
                .await
                    && !found.is_empty()
                {
                    if response.data.is_none() {
                        let mut obj = serde_json::Map::new();
                        let mut oldest_recorded_at: Option<u64> = None;
                        for (f, v, at) in found {
                            obj.insert(f, v);
                            oldest_recorded_at =
                                Some(oldest_recorded_at.map_or(at, |prev| prev.min(at)));
                        }
                        response.data = Some(serde_json::Value::Object(obj));
                        response.age_ms = Some(u128::from(
                            crate::persist::now_ms()
                                .saturating_sub(oldest_recorded_at.unwrap_or(0)),
                        ));
                    } else if let Some(serde_json::Value::Object(ref mut map)) = response.data {
                        for (f, v, _) in found {
                            map.entry(f).or_insert(v);
                        }
                    }
                }
            }
        }
    }
    if response.memo.is_none()
        && matches!(
            libbeachcomber::key::split_facet(provider_name),
            Ok((_, Some(libbeachcomber::key::Facet::Macro)))
        )
        && let Some(m) = &merged
    {
        let addr = libbeachcomber::key::format_address(&plan.target.path);
        let rec = if addr.is_empty() {
            m.records.values().next()
        } else {
            m.records.get(&addr)
        };
        let overlay_origin = rec.and_then(|r| match r.source {
            crate::cache::Origin::Put => Some(false),
            crate::cache::Origin::Persist => Some(true),
            _ => None,
        });
        if let Some(is_persist) = overlay_origin
            && let Some(src) = response.data.as_ref().and_then(serde_json::Value::as_str)
            && !crate::project::acting_calls(src).is_empty()
        {
            let trust_reg = crate::trust::load().ok();
            let path_addr = match template_path {
                Dir::At(p) => Some(p.as_str()),
                Dir::Global => None,
            };
            let scope = crate::trust::overlay_scope(is_persist, provider_name, path_addr);
            if trust_reg
                .as_ref()
                .and_then(|r| r.leaf_decision(&scope, &addr, src))
                != Some(crate::trust::Decision::Approve)
            {
                let lookup_layer = |layers: crate::cache::Layers| {
                    cache
                        .read_merged(provider_name, template_path, &[], registry, layers)
                        .and_then(|pm| {
                            crate::provider::lookup_segments(&pm.fields, &plan.target.path).cloned()
                        })
                        .and_then(|v| match v {
                            crate::provider::Value::String(s) => Some(s),
                            _ => None,
                        })
                };
                let trusted_persist = (!is_persist)
                    .then(|| lookup_layer(crate::cache::Layers::Persist))
                    .flatten()
                    .filter(|p_src| {
                        crate::project::acting_calls(p_src).is_empty()
                            || trust_reg.as_ref().and_then(|r| {
                                let p_scope =
                                    crate::trust::overlay_scope(true, provider_name, path_addr);
                                r.leaf_decision(&p_scope, &addr, p_src)
                            }) == Some(crate::trust::Decision::Approve)
                    });
                let trusted_config = cache
                    .read_merged(
                        provider_name,
                        template_path,
                        &[],
                        registry,
                        crate::cache::Layers::Config,
                    )
                    .and_then(|pm| {
                        let cfg_src =
                            crate::provider::lookup_segments(&pm.fields, &plan.target.path)
                                .and_then(|v| match v {
                                    crate::provider::Value::String(s) => Some(s.clone()),
                                    _ => None,
                                })?;
                        if crate::project::acting_calls(&cfg_src).is_empty() {
                            return Some(cfg_src);
                        }
                        let cfg_rec = if addr.is_empty() {
                            pm.records.values().next()
                        } else {
                            pm.records.get(&addr)
                        };
                        if let Some(u_file) =
                            cfg_rec.and_then(|r| untrusted.0.get(&r.source.presented_label()))
                        {
                            let file_scope = u_file.to_string_lossy();
                            let approved = trust_reg.as_ref().is_some_and(|r| {
                                r.leaf_decision(&file_scope, &addr, &cfg_src)
                                    == Some(crate::trust::Decision::Approve)
                            });
                            if !approved {
                                return None;
                            }
                        }
                        Some(cfg_src)
                    });
                let prior = trusted_persist.or(trusted_config);
                let verb = if is_persist {
                    "comb persist"
                } else {
                    "comb put"
                };
                if let Some(trusted_macro) = prior {
                    response.data = Some(serde_json::Value::String(trusted_macro));
                    let mut line = LogLine::new(
                        Level::Warn,
                        "trust",
                        format!(
                            "{key}: untrusted {verb} macro with acting call skipped; prior trusted macro stands (clear with: comb rm {key})"
                        ),
                    );
                    line.key = Some(key.to_string());
                    trust_warnings.push(line);
                } else {
                    response.memo = Some(serde_json::json!({"untrusted": verb}));
                }
            }
        } else if !untrusted.0.is_empty() {
            let file = if addr.is_empty() {
                m.records
                    .values()
                    .find_map(|r| untrusted.0.get(&r.source.presented_label()))
            } else {
                m.records
                    .get(&addr)
                    .and_then(|r| untrusted.0.get(&r.source.presented_label()))
            };
            if let Some(file) = file {
                let leaf_approved = response
                    .data
                    .as_ref()
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|src| {
                        let scope = file.to_string_lossy();
                        let base = libbeachcomber::key::split_facet(provider_name)
                            .map(|(b, _)| b)
                            .unwrap_or(provider_name);
                        crate::trust::load().ok().is_some_and(|r| {
                            r.leaf_decision(
                                &scope,
                                &format!("client.providers.{base}.macro.{addr}"),
                                src,
                            ) == Some(crate::trust::Decision::Approve)
                                || r.leaf_decision(&scope, &addr, src)
                                    == Some(crate::trust::Decision::Approve)
                        })
                    });
                if !leaf_approved {
                    response.memo = Some(serde_json::json!({
                        "untrusted": file.display().to_string(),
                    }));
                }
            }
        }
    }
    if !trust_warnings.is_empty() {
        response.log.extend(trust_warnings);
    }
    if log.is_none() && !registry.excised.is_empty() {
        let base = provider_name
            .split_once(':')
            .map_or(provider_name, |(b, _)| b);
        let field: Vec<String> = libbeachcomber::key::split_key(key)
            .map(|(_, address)| {
                libbeachcomber::key::segments(&address)
                    .into_iter()
                    .map(|s| s.into_owned())
                    .collect()
            })
            .unwrap_or_default();
        for x in registry
            .excised
            .iter()
            .filter(|x| x.error.contains("is not trusted") && x.covers(base, &field))
        {
            response
                .log
                .push(LogLine::new(Level::Warn, "trust", x.line()));
        }
    }
    if let Some(level) = log {
        let mut lines = read_log(registry, &logged, level);
        lines.extend(response.log);
        response.log = lines;
        // Probable mistakes in the key itself, said where a read asks.
        let base = provider_name
            .split_once(':')
            .map_or(provider_name, |(b, _)| b);
        // What the configuration's errors took out of this read: a leaf, a
        // Source, a line of the provider; else, for a read that found
        // nothing, each file that did not load, which may have held it.
        let field: Vec<String> = libbeachcomber::key::split_key(key)
            .map(|(_, address)| {
                libbeachcomber::key::segments(&address)
                    .into_iter()
                    .map(|s| s.into_owned())
                    .collect()
            })
            .unwrap_or_default();
        let found_nothing = response.data.is_none() && response.template.is_none();
        let mut excised: Vec<&crate::config::excise::Excision> = registry
            .excised
            .iter()
            .filter(|x| x.covers(base, &field))
            .collect();
        let covered = !excised.is_empty();
        if !covered && found_nothing {
            excised.extend(
                registry
                    .excised
                    .iter()
                    .filter(|x| !x.kept && matches!(x.unit, crate::config::excise::Unit::File(_))),
            );
        }
        let said = if let Some(why) = registry.disabled_reason(base) {
            Some(format!("{base} is {why}: no Source of it runs"))
        } else if found_nothing && !registry.is_registered(base) && !covered {
            Some(format!("no provider is named '{base}' (a typo?)"))
        } else {
            None
        };
        if let Some(msg) = said.filter(|_| level <= Level::Warn) {
            response.log.push(LogLine::new(Level::Warn, "read", msg));
        }
        // A unit kept at its last good definition answers, from a file that
        // no longer says it: a warning.
        for x in excised {
            let at = if x.kept { Level::Warn } else { Level::Error };
            if level <= at {
                response.log.push(LogLine::new(at, "config", x.line()));
            }
        }
        // What the project files on the read's chain ignore, and which are untrusted.
        if level <= Level::Warn {
            for msg in ctx.projects.notes(&plan.requested_path) {
                response.log.push(LogLine::new(Level::Warn, "project", msg));
            }
        }
        // A stored run from before this ask kept none of its debug lines.
        let debugged = response
            .log
            .iter()
            .any(|l| l.level == Level::Debug && l.origin.starts_with("source("));
        if debug_started && !logged.is_empty() && !debugged {
            response.log.push(LogLine::new(
                Level::Info,
                "comb",
                "debug lines are kept from now: they appear after the next run \
                 (comb get -vvv --force, or comb refresh)",
            ));
        }
    }
    response
}

/// Answer a `:config` / `:config:project` / `:config:user` / `:config:ditty` /
/// `:config:default` / `:ditty` / `:ditty:<name>` read directly from the
/// requested config tier without mixing in runtime `put`/`persist` overlays.
async fn handle_config_tier_get(
    ctx: &Ctx,
    registry: &Arc<ProviderRegistry>,
    plan: &QueryPlan,
    read: Read,
) -> Response {
    use crate::cache::Layers;

    match plan.layers {
        Layers::ConfigDitty => {
            if let Some(target) = &plan.target.ditty_target {
                let matches: Vec<_> = registry
                    .ditty_layers()
                    .iter()
                    .filter(|dl| crate::ditties::matches_target(&dl.id, target))
                    .collect();
                match matches.as_slice() {
                    [] => Response::miss(),
                    [dl] => query_ditty_layer(dl, plan, read).await,
                    many => {
                        let ids: Vec<&str> = many.iter().map(|dl| dl.id.as_str()).collect();
                        Response::error(format!(
                            "ambiguous ditty '{target}': matches {}; use <repo>/<subpath>",
                            ids.join(", ")
                        ))
                    }
                }
            } else {
                for dl in registry.ditty_layers().iter().rev() {
                    let resp = query_ditty_layer(dl, plan, read).await;
                    if resp.data.is_some() || !resp.ok {
                        return resp;
                    }
                }
                Response::miss()
            }
        }
        Layers::ConfigProject => {
            query_project_tier(&ctx.cache, &ctx.projects, registry, plan, read).await
        }
        Layers::ConfigUser => match registry.user_tier() {
            Some(dl) => query_ditty_layer(dl, plan, read).await,
            None => Response::miss(),
        },
        Layers::ConfigDefault => match registry.default_tier() {
            Some(dl) => query_ditty_layer(dl, plan, read).await,
            None => Response::miss(),
        },
        Layers::ConfigAll => {
            let proj = query_project_tier(&ctx.cache, &ctx.projects, registry, plan, read).await;
            if proj.data.is_some() || !proj.ok {
                return proj;
            }
            if let Some(dl) = registry.user_tier() {
                let user = query_ditty_layer(dl, plan, read).await;
                if user.data.is_some() || !user.ok {
                    return user;
                }
            }
            for dl in registry.ditty_layers().iter().rev() {
                let resp = query_ditty_layer(dl, plan, read).await;
                if resp.data.is_some() || !resp.ok {
                    return resp;
                }
            }
            match registry.default_tier() {
                Some(dl) => query_ditty_layer(dl, plan, read).await,
                None => Response::miss(),
            }
        }
        _ => Response::miss(),
    }
}

/// Look up `client.providers.<provider>.template.<path>` across `layers`
/// (deep-merged in order), returning JSON if found.
fn lookup_template_in_layers(
    layers: &[(std::path::PathBuf, toml::Value)],
    provider: &str,
    path: &[String],
) -> Option<serde_json::Value> {
    let mut merged = toml::Value::Table(toml::Table::new());
    for (_, layer) in layers {
        crate::config::deep_merge_toml(&mut merged, layer.clone());
    }
    let mut node = merged
        .get("client")?
        .get("providers")?
        .get(provider)?
        .get("template")?;
    for seg in path {
        node = node.get(seg)?;
    }
    serde_json::to_value(node).ok()
}

fn merge_json_object(base: &mut serde_json::Value, overlay: serde_json::Value) {
    match (base, overlay) {
        (serde_json::Value::Object(b), serde_json::Value::Object(o)) => {
            for (k, v) in o {
                match b.get_mut(&k) {
                    Some(existing) => merge_json_object(existing, v),
                    None => {
                        b.insert(k, v);
                    }
                }
            }
        }
        (slot, val) => *slot = val,
    }
}

fn merge_template_over_response(
    mut resp: Response,
    tmpl: Option<(serde_json::Value, u128)>,
) -> Response {
    let Some((tval, tage)) = tmpl else {
        return resp;
    };
    if !resp.ok {
        return resp;
    }
    match resp.data.as_mut() {
        Some(existing) if existing.is_object() && tval.is_object() => {
            merge_json_object(existing, tval);
            if resp.age_ms.is_none() {
                resp.age_ms = Some(tage);
            }
            resp
        }
        _ => Response::ok(tval, tage),
    }
}

/// Query a single isolated [`crate::provider::registry::DittyLayer`].
async fn query_ditty_layer(
    dl: &crate::provider::registry::DittyLayer,
    plan: &QueryPlan,
    read: Read,
) -> Response {
    let provider = plan.provider.as_str();
    let tmpl = lookup_template_in_layers(&dl.layers, provider, &plan.target.path).map(|v| (v, 0));
    if plan.target.is_field()
        && let Some((ref val, age)) = tmpl
        && !val.is_object()
    {
        return Response::ok(val.clone(), age);
    }
    let declared: Vec<String> = if plan.target.is_field() {
        dl.registry
            .sources_for_path(provider, &plan.target.path)
            .into_iter()
            .filter(|s| {
                dl.declared_sources
                    .contains(&(provider.to_string(), (*s).to_string()))
            })
            .map(str::to_string)
            .collect()
    } else {
        dl.registry
            .provider_sources(provider)
            .map(|srcs| {
                srcs.iter()
                    .filter(|sm| {
                        dl.declared_sources
                            .contains(&(provider.to_string(), sm.name.clone()))
                    })
                    .map(|sm| sm.name.clone())
                    .collect()
            })
            .unwrap_or_default()
    };
    if declared.is_empty() {
        return tmpl.map_or_else(Response::miss, |(v, age)| Response::ok(v, age));
    }
    let sub_plan = QueryPlan {
        provider: plan.provider.clone(),
        requested_path: plan.requested_path.clone(),
        walked: plan.walked.clone(),
        target: plan.target.clone(),
        demand: crate::query::SourceDemand::Sources(declared.clone()),
        layers: crate::cache::Layers::All,
    };
    let src_resp = match climb(
        &dl.registry,
        &dl.cache,
        &sub_plan,
        &declared,
        Climb::Warm(read),
        false,
    )
    .await
    {
        Ok(climbed) => resolve_halves(
            &climbed.merged,
            &sub_plan.target,
            super::answer::TemplateHalf::default(),
        ),
        Err(msg) => return Response::error(msg),
    };
    merge_template_over_response(src_resp, tmpl)
}

/// Query the `:config:project` tier from `.comb.toml` template records and
/// project-defined Sources active on `plan.requested_path`'s chain, filtering
/// out records from non-project layers.
async fn query_project_tier(
    cache: &Arc<Cache>,
    projects: &crate::project::Projects,
    registry: &Arc<ProviderRegistry>,
    plan: &QueryPlan,
    read: Read,
) -> Response {
    let provider = plan.provider.as_str();
    let origins = projects.project_origins(&plan.requested_path);
    if origins.is_empty() {
        return Response::miss();
    }
    let origin_set: std::collections::HashSet<&str> = origins.iter().map(String::as_str).collect();
    let template_ns = crate::cache::facet_of(provider, libbeachcomber::key::Facet::Template);
    let tmpl = cache
        .read_merged(
            &template_ns,
            &plan.requested_path,
            &[],
            registry,
            crate::cache::Layers::Config,
        )
        .and_then(|merged| {
            if plan.target.is_field()
                && let Some(rec) = merged.records.get(plan.target.rest())
            {
                if !origin_set.contains(rec.source.presented_label().as_str()) {
                    return None;
                }
                let age_ms = rec.age_ms();
                return lookup_merged(&Some(merged), &plan.target.path).map(|v| (v, age_ms));
            }
            let mut filtered = std::collections::HashMap::new();
            for (addr, rec) in &merged.records {
                if origin_set.contains(rec.source.presented_label().as_str())
                    && let Some(val) = crate::provider::lookup_path(&merged.fields, addr)
                {
                    crate::provider::insert_path(&mut filtered, addr, val.clone());
                }
            }
            if filtered.is_empty() {
                return None;
            }
            if plan.target.is_field() {
                crate::provider::lookup_segments(&filtered, &plan.target.path)
                    .and_then(|v| serde_json::to_value(v).ok())
                    .map(|v| (v, 0))
            } else {
                serde_json::to_value(&filtered).ok().map(|v| (v, 0))
            }
        });
    if plan.target.is_field()
        && let Some((ref val, age)) = tmpl
        && !val.is_object()
    {
        return Response::ok(val.clone(), age);
    }

    let source_scopes: std::collections::HashMap<String, Vec<std::path::PathBuf>> = if plan
        .target
        .is_field()
    {
        registry
            .sources_for_path(provider, &plan.target.path)
            .into_iter()
            .filter_map(|s| {
                let dirs = projects.project_source_dirs(&plan.requested_path, provider, s);
                (!dirs.is_empty()).then(|| (s.to_string(), dirs))
            })
            .collect()
    } else {
        registry
            .provider_sources(provider)
            .map(|srcs| {
                srcs.iter()
                    .filter_map(|sm| {
                        let dirs =
                            projects.project_source_dirs(&plan.requested_path, provider, &sm.name);
                        (!dirs.is_empty()).then(|| (sm.name.clone(), dirs))
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    if source_scopes.is_empty() {
        return tmpl.map_or_else(Response::miss, |(v, age)| Response::ok(v, age));
    }

    let mut source_names: Vec<String> = source_scopes.keys().cloned().collect();
    source_names.sort();
    let sub_plan = QueryPlan {
        provider: plan.provider.clone(),
        requested_path: plan.requested_path.clone(),
        walked: plan.walked.clone(),
        target: plan.target.clone(),
        demand: crate::query::SourceDemand::Sources(source_names.clone()),
        layers: crate::cache::Layers::Source,
    };
    let climbed = match climb(
        registry,
        cache,
        &sub_plan,
        &source_names,
        Climb::Warm(read),
        false,
    )
    .await
    {
        Ok(c) => c,
        Err(msg) => return Response::error(msg),
    };
    let filtered_merged = climbed.merged.and_then(|merged| {
        let mut fields = std::collections::HashMap::new();
        let mut records = std::collections::HashMap::new();
        for (addr, rec) in &merged.records {
            let crate::cache::Origin::Source(sname) = &rec.source else {
                continue;
            };
            let Some(scope_dirs) = source_scopes.get(sname.as_ref()) else {
                continue;
            };
            let entry_path = match rec.entry.as_deref() {
                Some(p) => std::path::Path::new(p),
                None => match registry.home().dir() {
                    Some(h) => std::path::Path::new(h),
                    None => continue,
                },
            };
            if !scope_dirs.iter().any(|sd| entry_path.starts_with(sd)) {
                continue;
            }
            if let Some(val) = crate::provider::lookup_path(&merged.fields, addr) {
                crate::provider::insert_path(&mut fields, addr, val.clone());
                records.insert(addr.clone(), rec.clone());
            }
        }
        (!fields.is_empty()).then_some(MergedRead { fields, records })
    });
    let src_resp = resolve_halves(
        &filtered_merged,
        &sub_plan.target,
        super::answer::TemplateHalf::default(),
    );
    merge_template_over_response(src_resp, tmpl)
}

/// The lines behind a read of `instances`, at `level` and above: each
/// instance's latest stored run's, then its failure, if it is failing: an
/// `error` (the last good value stands), or a `fatal` that stopped it.
fn read_log(
    registry: &ProviderRegistry,
    instances: &[(String, Instance)],
    level: Level,
) -> Vec<LogLine> {
    let mut log = Vec::new();
    for (provider, instance) in instances {
        let key = instance_key(provider, &instance.source, instance.root.address());
        let origin = format!("source({})", instance.source);
        let mut lines = registry.logs.of(&key);
        let (failure, backoff) = registry
            .failures
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&key)
            .map_or((None, None), |state| {
                (state.snapshot(), state.backoff_left())
            });
        if let Some((left, n)) = backoff.filter(|_| failure.as_ref().is_some_and(|f| !f.stopped)) {
            lines.push(LogLine::new(
                Level::Warn,
                &origin,
                format!(
                    "not run: in failback backoff for {} more, after {n} failures in a row",
                    libbeachcomber::render::duration(left)
                ),
            ));
        }
        if let Some(failure) = failure {
            let msg = failure.last_error.unwrap_or_default();
            let n = u64::from(failure.consecutive_failures);
            let mut line = if failure.stopped {
                LogLine::new(
                    Level::Fatal,
                    &origin,
                    format!(
                        "{msg}: stopped, until an input its run read changes, the configuration \
                         reloads, or a refresh"
                    ),
                )
            } else {
                LogLine::new(Level::Error, &origin, msg)
            };
            line.count = (n > 1).then_some(n);
            lines.push(line);
        }
        let path = instance.root.address().map(str::to_string);
        for line in &mut lines {
            line.path.clone_from(&path);
        }
        lines.retain(|line| line.level >= level);
        libbeachcomber::library::log::merge(&mut log, lines);
    }
    log
}

/// Serve read-only `:acl` inspection (`comb get _:acl`, `comb get *:acl`,
/// `comb get <p>:acl`, `comb get _:acl._.rules.self.readonly`, or field-scoped
/// `<p>:acl.<field>[._.rules.<group>.<rule>]`).
fn handle_acl_facet(ctx: &Ctx, plan: &QueryPlan) -> Response {
    let provider = plan.provider.as_str();
    let segs = &plan.target.path;

    if segs.is_empty() {
        return Response::ok(ctx.acl.inspect_node(provider, ""), 0);
    }

    // Find the first `_` segment separating any field-attachment address from
    // the unambiguous `_.rules.<group>.<rule>` metadata subtree.
    if let Some(meta_idx) = segs.iter().position(|s| s == "_") {
        let field = if meta_idx == 0 {
            String::new()
        } else {
            libbeachcomber::key::format_address(&segs[..meta_idx])
        };
        let node = ctx.acl.inspect_node(provider, &field);
        return match pluck_json_segments(&node, &segs[meta_idx..]) {
            Some(val) => Response::ok(val.clone(), 0),
            None => Response::miss(),
        };
    }

    // No `_` segment: inspect rules attached directly to `(provider, field)`.
    Response::ok(ctx.acl.inspect_node(provider, plan.target.rest()), 0)
}

fn pluck_json_segments<'a>(
    root: &'a serde_json::Value,
    segs: &[String],
) -> Option<&'a serde_json::Value> {
    let mut cur = root;
    for seg in segs {
        match cur {
            serde_json::Value::Object(map) => cur = map.get(seg)?,
            serde_json::Value::Array(arr) => {
                let idx = seg.parse::<usize>().ok()?;
                cur = arr.get(idx)?;
            }
            _ => return None,
        }
    }
    Some(cur)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A config Source whose run appends to `<dir>/runs`, touches
    /// `<dir>/started`, then waits for `<dir>/go` and answers 1.
    fn gated(dir: &std::path::Path) -> (Arc<ProviderRegistry>, Arc<Cache>) {
        let cache = Arc::new(Cache::new());
        let registry = ProviderRegistry::with_config(
            &crate::config_tests::with_shipped_defaults(&format!(
                "[daemon.providers.demo.sources.s]\n\
                 data = \"{{{{ _.exec(['sh', '-c', 'echo run >> {d}/runs; touch {d}/started; \
                 while [ ! -f {d}/go ]; do sleep 0.01; done; echo 1']) | trim }}}}\"\n\
                 result.v = \"{{{{ data }}}}\"\n",
                d = dir.display()
            )),
            &std::env::vars().collect(),
        )
        .unwrap()
        .share(&cache);
        (registry, cache)
    }

    /// A read of the instance at `~` of `demo.s`, as a `get` makes it.
    async fn read_of(registry: &Arc<ProviderRegistry>, cache: &Arc<Cache>) -> Result<bool, String> {
        let pending = start_for_read(
            registry,
            cache,
            "demo",
            "s",
            None,
            Read::new(false, true, Wait::Budget),
        )
        .await;
        settle(pending.into_iter().collect()).await
    }

    async fn until(what: &str, done: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !done() {
            assert!(std::time::Instant::now() < deadline, "never: {what}");
            tokio::task::yield_now().await;
        }
    }

    /// A read that finds its instance cold while a run of it is under way
    /// (here a poll's) takes that run rather than running the Source beside it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_read_takes_the_run_in_flight() {
        let dir = tempfile::tempdir().unwrap();
        let (registry, cache) = gated(dir.path());
        let key = instance_key("demo", "s", None);
        let poll = registry
            .runs()
            .start(Want::Any, &registry, &cache, &key)
            .unwrap();
        until("the poll's run to begin", || {
            dir.path().join("started").exists()
        })
        .await;

        let read = tokio::spawn({
            let (registry, cache) = (registry.clone(), cache.clone());
            async move { read_of(&registry, &cache).await }
        });
        until("the read to take the poll's run", || {
            registry.runs().callers(&key) == Some(2)
        })
        .await;
        std::fs::write(dir.path().join("go"), "").unwrap();
        assert_eq!(read.await.unwrap(), Ok(true), "the read waited for a run");
        assert_eq!(poll.outcome().await, Outcome::Stored);
        let runs = std::fs::read_to_string(dir.path().join("runs")).unwrap();
        assert_eq!(runs.lines().count(), 1, "the Source ran once, for both");
    }

    /// A read that stops waiting part-way through the run it started (its
    /// connection gone, say) takes nothing with it: the run records itself.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_read_that_stops_waiting_takes_nothing_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let (registry, cache) = gated(dir.path());
        {
            let read = read_of(&registry, &cache);
            tokio::pin!(read);
            tokio::select! {
                done = &mut read => panic!("the gated run ended: {done:?}"),
                () = until("the read's run to begin", || dir.path().join("started").exists()) => {}
            }
        }
        std::fs::write(dir.path().join("go"), "").unwrap();
        until("the run to store its record", || {
            cache.has_provider_records_for("demo", None, "s")
        })
        .await;
        assert!(registry.runs().in_flight().is_empty());
    }

    /// The provider `g` of one Source `s`, whose run is held at its start
    /// until the test sends on its channel (as a process slow to spawn would
    /// hold it), and then answers 1.
    struct SlowStart(Arc<std::sync::Mutex<std::sync::mpsc::Receiver<()>>>);

    impl crate::provider::Source for SlowStart {
        fn metadata(&self) -> &crate::provider::SourceMetadata {
            static META: std::sync::OnceLock<crate::provider::SourceMetadata> =
                std::sync::OnceLock::new();
            META.get_or_init(|| crate::provider::SourceMetadata {
                name: "s".into(),
                fields: vec![crate::provider::FieldSchema { name: "n".into() }],
                schedule: crate::provider::Schedule {
                    failback: crate::provider::FailbackConfig {
                        reattempts: 3,
                        interval_secs: 3600,
                    },
                    budget: Duration::from_secs(3600),
                    timeout: Duration::from_secs(600),
                    ..crate::provider::Schedule::poll(60, 2)
                },
                stats: Default::default(),
            })
        }

        fn execute(&self, _: Option<&str>) -> Result<crate::provider::SourceResult, String> {
            self.0.lock().unwrap().recv().map_err(|e| e.to_string())?;
            let mut result = crate::provider::SourceResult::new();
            result.insert("n", crate::provider::Value::Int(1));
            Ok(result)
        }
    }

    impl SlowStart {
        fn sources(&self) -> Vec<Box<dyn crate::provider::Source>> {
            vec![Box::new(SlowStart(Arc::clone(&self.0)))]
        }
    }

    /// A `--wait 0` read starts the run it needs and is answered on its first
    /// poll, however long the run takes to get going: it waits on nothing,
    /// the run and the runtime's timer (which turns in whole milliseconds)
    /// alike. Nothing ended in time, so the read answers what is stored; the
    /// run goes on and records itself. One worker, so nothing turns the timer
    /// between the read's start and its poll.
    #[tokio::test]
    async fn a_wait_0_read_is_answered_at_once_with_its_run_held_at_its_start() {
        let (go, held) = std::sync::mpsc::channel();
        let mut registry = ProviderRegistry::new();
        registry
            .register_sources(
                "g",
                SlowStart(Arc::new(std::sync::Mutex::new(held))).sources(),
            )
            .unwrap();
        let (registry, cache) = (Arc::new(registry), Arc::new(Cache::new()));
        let read = Read::new(false, true, Wait::For(Duration::ZERO));
        let pending = start_for_read(&registry, &cache, "g", "s", None, read)
            .await
            .expect("a cold instance runs");
        let run = pending.run.clone();
        let answered = tokio_test::task::spawn(settle(vec![pending])).poll();
        go.send(()).unwrap();
        assert_eq!(
            answered,
            std::task::Poll::Ready(Ok(false)),
            "answered at once, no run ended"
        );
        assert_eq!(run.outcome().await, Outcome::Stored);
    }
}

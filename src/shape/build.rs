//! Building the config Sources of a composed `[daemon.providers]` table.
//!
//! Per-file rules (unknown keys, value types) are `seeded::read`'s, with the
//! file's label; every caller of [`build`] runs them too. A line of the wrong
//! type is therefore not reported here: the Source it belongs to is skipped.
//! What is checked here needs the composed tree: the prototype chain each
//! Source resolves through, its `return` chain rendered once into a schedule,
//! and the rules between Sources of one provider.

use crate::config::StatsConfig;
use crate::provider::Schedule;
use crate::provider::config_source::{ConfigSourceSpec, ResultSpec, SourcePersistConfig};
use crate::shape::decorators::{EngineDefaults, record_return, return_env};
use crate::shape::prototype::{Kind, Link, chain, effective, source_prototypes, super_chain};
use crate::stats::StatsSettings;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

/// A provider and the config Sources composed for it.
#[derive(Debug, Clone)]
pub struct ProviderDecl {
    pub name: String,
    pub sources: Vec<ConfigSourceSpec>,
}

/// The lines a `_` Source table holds itself. They apply to config Sources
/// only, and are checked as a Source's own lines are, once.
#[derive(Debug, Clone)]
pub struct PrototypeLines {
    /// `[daemon.providers.git.sources._]`
    pub path: String,
    pub root: Option<String>,
    pub data: Option<String>,
    pub result: Option<ResultSpec>,
}

fn as_table(v: Option<&toml::Value>) -> Option<&toml::Table> {
    v.and_then(toml::Value::as_table)
}

/// What a line key holds: nothing, a string, or something else (the file
/// check's error, and the Source is skipped).
enum Line {
    Absent,
    Text(String),
    Wrong,
}

fn line(links: &[Link<'_>], key: &str) -> Line {
    match effective(links, key) {
        None => Line::Absent,
        Some(toml::Value::String(s)) => Line::Text(s.clone()),
        Some(_) => Line::Wrong,
    }
}

fn parse_source_persist(value: &toml::Value) -> Option<Option<SourcePersistConfig>> {
    match value {
        toml::Value::Boolean(false) => Some(None),
        toml::Value::Boolean(true) => Some(Some(SourcePersistConfig::default())),
        toml::Value::String(s) if !s.trim().is_empty() => Some(Some(SourcePersistConfig {
            store: Some(s.trim().to_string()),
            ..SourcePersistConfig::default()
        })),
        toml::Value::Table(tbl) => {
            let store = match tbl.get("store") {
                None => None,
                Some(toml::Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
                Some(_) => return None,
            };
            let max_rows = match tbl.get("max_rows") {
                None => None,
                Some(toml::Value::Integer(n)) if *n >= 0 => Some(*n as u64),
                Some(_) => return None,
            };
            let max_age = match tbl.get("max_age") {
                None => None,
                Some(toml::Value::String(s)) => Some(crate::config::parse_max_age(s).ok()?),
                Some(_) => return None,
            };
            let dedupe = match tbl.get("dedupe") {
                None => None,
                Some(toml::Value::Boolean(b)) => Some(*b),
                Some(_) => return None,
            };
            let fields = match tbl.get("fields") {
                None => None,
                Some(toml::Value::Array(items)) => Some(
                    items
                        .iter()
                        .map(|v| v.as_str().map(str::to_string))
                        .collect::<Option<Vec<_>>>()?,
                ),
                Some(_) => return None,
            };
            let exclude = match tbl.get("exclude") {
                None => Vec::new(),
                Some(toml::Value::Array(items)) => items
                    .iter()
                    .map(|v| v.as_str().map(str::to_string))
                    .collect::<Option<Vec<_>>>()?,
                Some(_) => return None,
            };
            Some(Some(SourcePersistConfig {
                store,
                max_rows,
                max_age,
                dedupe,
                fields,
                exclude,
            }))
        }
        _ => None,
    }
}

/// A Source's `stats`: each key resolves on its own, the nearest table of the
/// chain that sets it over the farther ones, all over `base` (`[daemon.stats]`
/// resolved). `None` when a table's value is of the wrong type: the file
/// check's error, and the Source is skipped.
fn source_stats(links: &[Link<'_>], base: &StatsSettings) -> Option<StatsSettings> {
    links
        .iter()
        .rev()
        .filter_map(|link| link.table.get("stats"))
        .try_fold(base.clone(), |under, table| {
            table.clone().try_into::<StatsConfig>().ok()?.over(&under)
        })
}

fn result_spec(value: &toml::Value) -> Option<ResultSpec> {
    match value {
        toml::Value::String(s) => Some(ResultSpec::Whole(s.clone())),
        toml::Value::Table(fields) => Some(ResultSpec::Fields(
            fields
                .iter()
                .map(|(name, line)| Some((name.clone(), line.as_str()?.to_string())))
                .collect::<Option<_>>()?,
        )),
        _ => None,
    }
}

/// Render the `return` chain of `links` in `env` and name the table that
/// failed. `Ok(None)` is a line that is not a string, for the file check to
/// report.
fn check_return(
    links: &[Link<'_>],
    name: &str,
    defaults: &EngineDefaults,
    vars: &Arc<HashMap<String, String>>,
    env: &minijinja::Environment<'static>,
) -> Result<Option<Schedule>, String> {
    let lines = super_chain(links, "return");
    let mut strs: Vec<&str> = Vec::new();
    for (_, value) in &lines {
        match value.as_str() {
            Some(s) => strs.push(s),
            None => return Ok(None),
        }
    }
    // No return applies: poll and watch are opt-in, so the Source is the bare
    // result, watch-only, with the engine's failback and budget.
    if strs.is_empty() {
        strs.push("{{ result }}");
    }
    record_return(&strs, name, defaults, vars, env)
        .map(Some)
        .map_err(|e| {
            let at = lines.get(e.level).map_or(0, |(at, _)| *at);
            format!("{} return: {}", links[at].path, e.message)
        })
}

/// The lines each `_` Source table holds, for the caller to compile.
pub fn prototype_lines(providers: &toml::Table) -> Vec<PrototypeLines> {
    providers
        .iter()
        .filter_map(|(name, provider)| {
            let table = as_table(as_table(Some(provider))?.get("sources"))?;
            let proto = as_table(table.get("_"))?;
            let text = |key: &str| proto.get(key).and_then(|v| v.as_str()).map(String::from);
            Some(PrototypeLines {
                path: format!("[daemon.providers.{name}.sources._]"),
                root: text("root"),
                data: text("data"),
                result: proto.get("result").and_then(result_spec),
            })
        })
        .collect()
}

/// The config Sources `providers` (the composed `[daemon.providers]`) declare.
/// `defaults` is what a Source gets for a decorator its `return` chain does not
/// name, `stats` the `[daemon.stats]` every Source's `stats` table is laid
/// over, and `vars` the variables a `watch()` path expands from, shared by
/// every render.
///
/// What builds is returned beside every error found, so a table that does
/// not build hides none of the others: each is checked further on its own.
pub fn build(
    providers: &toml::Table,
    defaults: &EngineDefaults,
    stats: &StatsSettings,
    vars: &Arc<HashMap<String, String>>,
) -> (Vec<ProviderDecl>, Vec<String>) {
    let mut errors: BTreeSet<String> = BTreeSet::new();
    let mut err = |e: String| {
        errors.insert(e);
    };
    // Every `return` line below renders in a copy of the one engine.
    let env = return_env();

    // Every `_` return line loads, even one no Source's `| super` reaches.
    for name in providers.keys() {
        let links = source_prototypes(providers, name);
        if !links.is_empty()
            && let Err(e) = check_return(&links, "_", defaults, vars, &env)
        {
            err(e);
        }
    }

    let mut decls = Vec::new();
    for (provider, ptable) in providers {
        if provider == "_"
            || crate::shape::seeded::provider_name_error("daemon.providers", provider, false)
                .is_some()
        {
            continue;
        }
        let Some(sources) = as_table(ptable.as_table().and_then(|p| p.get("sources"))) else {
            continue;
        };
        let mut specs = Vec::new();
        for (source, stable) in sources {
            if !stable.is_table() || source == "_" {
                continue;
            }
            let at = format!("[daemon.providers.{provider}.sources.{source}]");
            let links = chain(providers, Kind::Source, provider, source);
            // A line of the wrong type is the file check's error: skip.
            let root = line(&links, "root");
            let data = line(&links, "data");
            let result = effective(&links, "result");
            if matches!(data, Line::Absent) {
                err(format!("{at} has no data line"));
            }
            if result.is_none() {
                err(format!(
                    "{at} has no result (a line, or result.<field> lines)"
                ));
            }
            let recorded = match check_return(&links, source, defaults, vars, &env) {
                Ok(recorded) => recorded,
                Err(e) => {
                    err(e);
                    None
                }
            };
            let (Line::Text(data), Some(Some(result)), Some(recorded)) =
                (data, result.map(result_spec), recorded)
            else {
                continue;
            };
            let root = match root {
                Line::Text(s) => Some(s),
                Line::Absent => None,
                Line::Wrong => continue,
            };
            let persist = match effective(&links, "persist") {
                None => None,
                Some(v) => match parse_source_persist(v) {
                    Some(cfg) => cfg,
                    None => continue,
                },
            };
            let Some(stats) = source_stats(&links, stats) else {
                continue;
            };
            specs.push(ConfigSourceSpec {
                provider: provider.clone(),
                name: source.clone(),
                root,
                data,
                result,
                recorded,
                persist,
                stats: Arc::new(stats),
                project: None,
            });
        }
        if specs.is_empty() {
            continue;
        }
        decls.push(ProviderDecl {
            name: provider.clone(),
            sources: specs,
        });
    }

    (decls, errors.into_iter().collect())
}

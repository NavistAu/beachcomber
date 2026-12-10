//! Generic client-local fast path for pure-file / pure-env reads.
//!
//! When a `comb get` request addresses only fields backed by pure-file Sources
//! (or pure `[client.providers.*]` templates) that have:
//! - zero `comb.*` / external provider references,
//! - zero acting calls (`exec`, `execa`, `url`, `plugin`, `sql`, `secret`, `listening`, `log`, `fail`),
//! - zero `| cache()` memo filters,
//! - no `enabled = false` or dynamic `enabled.template`,
//! - no active daemon `:put` / `:persist` overlay marker at `<socket>.overlays/<provider>`,
//! - no `.comb.toml` project file on the directory chain,
//!
//! the client evaluates the pre-compiled template directly in-process with
//! **zero Unix-socket I/O**.

use libbeachcomber::engine::{EngineCtx, engine_env, with_ctx};
use libbeachcomber::key::{Facet, split_facet, split_key};
use minijinja::value::{Serde, Value as MjValue};
use serde_json::Value as Json;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Debug, Clone)]
enum CompiledLine {
    /// A single `{{ expr }}` — evaluated directly to a typed JSON value.
    Expr(String),
    /// A multi-tag / statement template — rendered via pre-compiled `Template`.
    Template(String),
}

#[derive(Debug, Clone)]
enum LocalEntry {
    Source {
        data: CompiledLine,
        result: CompiledLine,
    },
    Template {
        expr: CompiledLine,
        uses_env: bool,
    },
}

/// Pre-indexed set of client-local-eligible `(provider, field)` entries built
/// from the compiled configuration, paired with a reusable `minijinja::Environment`
/// holding every eligible template pre-compiled.
pub struct LocalIndex {
    env: minijinja::Environment<'static>,
    entries: HashMap<(String, String), LocalEntry>,
}

const DISALLOWED_CALLS: &[&str] = &[
    "exec",
    "execa",
    "url",
    "plugin",
    "sql",
    "secret",
    "listening",
    "cache",
    "log",
    "fail",
    "history",
    "persist",
    "rand",
    "choice",
];

fn has_ident(src: &str, name: &str) -> bool {
    let bytes = src.as_bytes();
    let is_ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut from = 0;
    while let Some(pos) = src[from..].find(name) {
        let start = from + pos;
        let end = start + name.len();
        let left_ok = start == 0 || !is_ident(bytes[start - 1]);
        let right_ok = end == bytes.len() || !is_ident(bytes[end]);
        if left_ok && right_ok {
            return true;
        }
        from = end;
    }
    false
}

fn is_pure_local_expr(
    expr: &str,
    env: &minijinja::Environment<'_>,
    allow_data: bool,
    allow_env: bool,
) -> Option<bool> {
    if DISALLOWED_CALLS.iter().any(|c| has_ident(expr, c)) {
        return None;
    }
    if expr.contains("{%") && (expr.contains("import") || expr.contains("from")) {
        return None;
    }
    let tmpl = env.template_from_str(expr).ok()?;
    let undeclared = tmpl.undeclared_variables(false);
    let mut uses_env = false;
    for v in &undeclared {
        if v == "_" || (allow_data && v == "data") {
            continue;
        }
        if allow_env && v == "env" {
            uses_env = true;
            continue;
        }
        return None;
    }
    Some(uses_env)
}

fn provider_has_enable_gate(table: &toml::Table) -> bool {
    match table.get("enabled") {
        None => false,
        Some(toml::Value::Boolean(true)) => false,
        Some(_) => true,
    }
}

fn source_has_persist(proto: Option<&toml::Table>, stbl: &toml::Table) -> bool {
    let effective = stbl
        .get("persist")
        .or_else(|| proto.and_then(|u| u.get("persist")));
    matches!(effective, Some(v) if *v != toml::Value::Boolean(false))
}

/// Extract the inner expression if `src` is a single `{{ expr }}` tag (so we
/// can evaluate it directly to a typed `MjValue` via `compile_expression`).
fn single_expr(src: &str) -> Option<&str> {
    let trimmed = src.trim();
    let inner = trimmed.strip_prefix("{{")?.strip_suffix("}}")?;
    if inner.contains("{{") || inner.contains("}}") || inner.contains("{%") {
        return None;
    }
    Some(inner.trim())
}

fn compile_line(
    env: &mut minijinja::Environment<'static>,
    id: String,
    src: &str,
) -> Option<CompiledLine> {
    if let Some(inner) = single_expr(src) {
        // Validate expression syntax upfront.
        env.compile_expression(inner).ok()?;
        Some(CompiledLine::Expr(inner.to_string()))
    } else {
        env.add_template_owned(id.clone(), src.to_string()).ok()?;
        Some(CompiledLine::Template(id))
    }
}

fn eval_compiled(
    env: &minijinja::Environment<'static>,
    line: &CompiledLine,
    ctx: MjValue,
) -> Result<Option<Json>, String> {
    match line {
        CompiledLine::Expr(inner) => {
            let val = env
                .compile_expression(inner)
                .map_err(|e| e.to_string())?
                .eval(ctx)
                .map_err(|e| e.to_string())?;
            if val.is_undefined() || val.is_none() {
                Ok(None)
            } else {
                serde_json::to_value(&val)
                    .map(Some)
                    .map_err(|e| e.to_string())
            }
        }
        CompiledLine::Template(id) => {
            let rendered = env
                .get_template(id)
                .map_err(|e| e.to_string())?
                .render(ctx)
                .map_err(|e| e.to_string())?;
            if rendered.trim().is_empty() {
                Ok(None)
            } else {
                Ok(Some(Json::String(rendered)))
            }
        }
    }
}

impl LocalIndex {
    fn build(config: &crate::config::Config) -> Self {
        let mut env = engine_env();
        let mut entries: HashMap<(String, String), LocalEntry> = HashMap::new();
        // If any config file on disk has errors, fall through to the daemon
        // (which keeps the last-good definition in memory across broken reloads).
        if !config.excised().is_empty() || !config.refusals().is_empty() {
            return Self { env, entries };
        }
        let mut disabled_providers: HashSet<String> = HashSet::new();

        if let Some(providers) = config.daemon().providers.as_table() {
            for (provider, pval) in providers {
                if provider == "_" {
                    continue;
                }
                let Some(ptbl) = pval.as_table() else {
                    continue;
                };
                if provider_has_enable_gate(ptbl) {
                    disabled_providers.insert(provider.clone());
                    continue;
                }
                if ptbl.contains_key("template")
                    || ptbl.contains_key("result")
                    || ptbl.contains_key("return")
                {
                    continue;
                }
                let Some(sources) = ptbl.get("sources").and_then(toml::Value::as_table) else {
                    continue;
                };
                let proto = sources.get("_").and_then(toml::Value::as_table);
                let proto_has_root = proto.is_some_and(|u| u.contains_key("root"));
                for (sname, sval) in sources {
                    if sname == "_" {
                        continue;
                    }
                    let Some(stbl) = sval.as_table() else {
                        continue;
                    };
                    if provider_has_enable_gate(stbl) || source_has_persist(proto, stbl) {
                        continue;
                    }
                    let Some(data) = stbl.get("data").and_then(toml::Value::as_str) else {
                        continue;
                    };
                    // If the Source has a `root` line and `data` does not locate
                    // its own root via `lup`, it depends on `cwd == root` and
                    // stays on the daemon.
                    if (proto_has_root || stbl.contains_key("root")) && !has_ident(data, "lup") {
                        continue;
                    }
                    // Daemon Sources read the daemon's env, not the caller's.
                    if is_pure_local_expr(data, &env, false, false).is_none() {
                        continue;
                    }
                    let Some(res_tbl) = stbl.get("result").and_then(toml::Value::as_table) else {
                        continue;
                    };
                    let Some(compiled_data) =
                        compile_line(&mut env, format!("src:{provider}:{sname}:data"), data)
                    else {
                        continue;
                    };
                    for (field, fval) in res_tbl {
                        let Some(res_expr) = fval.as_str() else {
                            continue;
                        };
                        if is_pure_local_expr(res_expr, &env, true, false).is_none() {
                            continue;
                        }
                        let Some(compiled_res) = compile_line(
                            &mut env,
                            format!("src:{provider}:{sname}:res:{field}"),
                            res_expr,
                        ) else {
                            continue;
                        };
                        entries.insert(
                            (provider.clone(), field.clone()),
                            LocalEntry::Source {
                                data: compiled_data.clone(),
                                result: compiled_res,
                            },
                        );
                    }
                }
            }
        }

        if let Some(providers) = config
            .client()
            .as_table()
            .and_then(|c| c.get("providers"))
            .and_then(toml::Value::as_table)
        {
            for (provider, pval) in providers {
                if disabled_providers.contains(provider) {
                    continue;
                }
                let Some(ptbl) = pval.as_table() else {
                    continue;
                };
                let Some(tpl_tbl) = ptbl.get("template").and_then(toml::Value::as_table) else {
                    continue;
                };
                // If any sibling template in this provider has a syntax/compile
                // error (e.g. broken reload where the daemon keeps last-good),
                // skip the whole provider so we fall through to the daemon.
                let provider_broken = tpl_tbl.values().any(|v| {
                    v.as_str().is_some_and(|expr| {
                        env.template_from_str(expr).ok().is_none_or(|t| {
                            t.undeclared_variables(false)
                                .iter()
                                .any(|u| u == "now" || u == "exec" || u == "lup")
                        })
                    })
                });
                if provider_broken {
                    entries.retain(|(p, _), _| p != provider);
                    continue;
                }
                for (field, fval) in tpl_tbl {
                    let Some(expr) = fval.as_str() else {
                        entries.remove(&(provider.clone(), field.clone()));
                        continue;
                    };
                    if let Some(uses_env) = is_pure_local_expr(expr, &env, false, true) {
                        if let Some(compiled) =
                            compile_line(&mut env, format!("tpl:{provider}:{field}"), expr)
                        {
                            entries.insert(
                                (provider.clone(), field.clone()),
                                LocalEntry::Template {
                                    expr: compiled,
                                    uses_env,
                                },
                            );
                        }
                    } else {
                        entries.remove(&(provider.clone(), field.clone()));
                    }
                }
            }
        }

        Self { env, entries }
    }

    fn eval_entry(
        &self,
        entry: &LocalEntry,
        cwd: &Path,
        vars: &HashMap<String, String>,
    ) -> Result<Option<Json>, String> {
        let uses_env = matches!(entry, LocalEntry::Template { uses_env: true, .. });
        let ctx = EngineCtx {
            env: if uses_env {
                vars.clone()
            } else {
                HashMap::new()
            },
            cwd: Some(cwd.to_path_buf()),
            allow_exec: false,
            ..EngineCtx::default()
        };
        let underscore = libbeachcomber::library::underscore_with(&self.env, &[]);
        with_ctx(Arc::new(ctx), || match entry {
            LocalEntry::Template { expr, uses_env } => {
                let context = if *uses_env {
                    MjValue::from_pairs([("env", MjValue::from(Serde(vars))), ("_", underscore)])
                } else {
                    MjValue::from_pairs([("_", underscore)])
                };
                eval_compiled(&self.env, expr, context)
            }
            LocalEntry::Source { data, result } => {
                let data_ctx = MjValue::from_pairs([("_", underscore.clone())]);
                let data_val = eval_compiled(&self.env, data, data_ctx)?;
                let res_ctx = MjValue::from_pairs([
                    ("data", MjValue::from(Serde(&data_val))),
                    ("_", underscore),
                ]);
                eval_compiled(&self.env, result, res_ctx)
            }
        })
    }
}

type CachedIndex = Option<(Option<(PathBuf, u64)>, Arc<LocalIndex>)>;

fn cached_index() -> Arc<LocalIndex> {
    static CACHE: OnceLock<Mutex<CachedIndex>> = OnceLock::new();
    let generation = crate::config::compiled::current_generation();
    let slot = CACHE.get_or_init(|| Mutex::new(None));
    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((ref saved_gen, ref idx)) = *guard
        && saved_gen.is_some()
        && *saved_gen == generation
    {
        return idx.clone();
    }
    let config = crate::config::Config::load();
    let idx = Arc::new(LocalIndex::build(&config));
    *guard = Some((generation, idx.clone()));
    idx
}

fn has_project_file_on_chain(dir: &Path, home: Option<&Path>) -> bool {
    let mut cur = Some(dir);
    while let Some(d) = cur {
        if d.join(".comb.toml").is_file() {
            return true;
        }
        if home.is_some_and(|h| h == d) {
            break;
        }
        cur = d.parent();
    }
    false
}

pub fn try_eval_local(
    socket_path: &Path,
    keys: &[String],
    path: Option<&str>,
    vars: &HashMap<String, String>,
) -> Option<Vec<Option<Json>>> {
    if keys.is_empty() {
        return None;
    }
    let cwd: PathBuf = match path {
        Some(p) => PathBuf::from(p),
        None => std::env::current_dir().ok()?,
    };
    let overlay_dir = crate::cache::overlay_dir_for_socket(socket_path);
    if !overlay_dir.is_dir() {
        return None;
    }

    let home = vars.get("HOME").map(PathBuf::from);
    if has_project_file_on_chain(&cwd, home.as_deref()) {
        return None;
    }

    let index = cached_index();
    let mut plan: Vec<(&str, &LocalEntry)> = Vec::with_capacity(keys.len());
    let mut checked_providers: HashSet<&str> = HashSet::new();

    for key in keys {
        let (head, rest) = split_key(key).ok()?;
        let (provider, facet) = split_facet(head).ok()?;
        if !matches!(
            facet,
            None | Some(Facet::Final | Facet::Comb | Facet::Source | Facet::Eval | Facet::EvalLive)
        ) {
            return None;
        }
        if rest.is_empty() || rest.contains('.') || rest.contains('[') {
            return None;
        }
        let entry = index.entries.get(&(provider.to_string(), rest))?;
        if checked_providers.insert(provider) && overlay_dir.join(provider).exists() {
            return None;
        }
        plan.push((provider, entry));
    }

    let mut out = Vec::with_capacity(plan.len());
    for (_, entry) in plan {
        let val = index.eval_entry(entry, &cwd, vars).ok()?;
        out.push(val);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn bench_client_local_git_branch() {
        // The shipped defaults, not the user's config: an override there must not fail this.
        let config = crate::config::Config::from_layers(crate::daemon::defaults::shipped_layers());
        let index = LocalIndex::build(&config);
        let entry = index
            .entries
            .get(&("git".to_string(), "branch".to_string()))
            .expect("git.branch must be client-local eligible");
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join(".git")).unwrap();
        std::fs::write(tmp.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        let cwd = tmp.path();
        let vars: HashMap<String, String> = std::env::vars().collect();

        let first = index.eval_entry(entry, cwd, &vars).unwrap();
        assert_eq!(first, Some(serde_json::json!("main")));

        let iters = 2_000;
        let t0 = Instant::now();
        for _ in 0..iters {
            let v = index.eval_entry(entry, cwd, &vars).unwrap();
            std::hint::black_box(v);
        }
        let elapsed = t0.elapsed();
        let per_call_us = elapsed.as_secs_f64() * 1e6 / iters as f64;
        eprintln!(
            "precompiled local_fast git.branch: {iters} calls in {:?} ({per_call_us:.2} µs/call), val={first:?}",
            elapsed
        );
    }

    #[test]
    fn local_fast_excludes_persisted_sources_and_history_or_persist_calls() {
        let cfg = crate::config::Config::from_toml(
            r#"
[daemon.providers.plain.sources.s]
data = "{{ 'a' }}"
result.ok = "{{ data }}"

[daemon.providers.direct_persist.sources.s]
persist = true
data = "{{ 'a' }}"
result.val = "{{ data }}"

[daemon.providers.named_persist.sources.s]
persist = "history"
data = "{{ 'a' }}"
result.val = "{{ data }}"

[daemon.providers.proto_persist.sources._]
persist = true

[daemon.providers.proto_persist.sources.inherited]
data = "{{ 'a' }}"
result.a = "{{ data }}"

[daemon.providers.proto_persist.sources.opted_out]
persist = false
data = "{{ 'a' }}"
result.b = "{{ data }}"

[daemon.providers.filter_persist.sources.s]
data = "{{ 'a' }}"
result.val = "{{ data | persist('history') }}"

[client.providers.tpl.template]
hist = "{{ _.history('plain.ok') }}"
ok = "{{ 'hello' }}"
"#,
        );
        let index = LocalIndex::build(&cfg);

        assert!(
            index.entries.contains_key(&("plain".into(), "ok".into())),
            "plain pure-file source should remain client-local eligible"
        );
        assert!(
            !index
                .entries
                .contains_key(&("direct_persist".into(), "val".into())),
            "source with persist = true must not use local fast path"
        );
        assert!(
            !index
                .entries
                .contains_key(&("named_persist".into(), "val".into())),
            "source with persist = 'history' must not use local fast path"
        );
        assert!(
            !index
                .entries
                .contains_key(&("proto_persist".into(), "a".into())),
            "source inheriting sources._.persist must not use local fast path"
        );
        assert!(
            index
                .entries
                .contains_key(&("proto_persist".into(), "b".into())),
            "source overriding persist = false may remain client-local eligible"
        );
        assert!(
            !index
                .entries
                .contains_key(&("filter_persist".into(), "val".into())),
            "source calling persist() filter must not use local fast path"
        );
        assert!(
            !index.entries.contains_key(&("tpl".into(), "hist".into())),
            "template calling _.history() must not use local fast path"
        );
        assert!(
            index.entries.contains_key(&("tpl".into(), "ok".into())),
            "pure client template should remain client-local eligible"
        );
    }

    #[test]
    fn local_fast_excludes_rand_and_choice() {
        let cfg = crate::config::Config::from_toml(
            r#"
[daemon.providers.dice.sources.s]
data = "{{ _.rand(1, 6) }}"
result.n = "{{ data }}"

[client.providers.tpl.template]
pick = "{{ ['a', 'b'] | choice }}"
low = "{{ 3.7 | floor }}"
"#,
        );
        let index = LocalIndex::build(&cfg);
        let has = |p: &str, f: &str| index.entries.contains_key(&(p.into(), f.into()));
        assert!(
            !has("dice", "n"),
            "a Source drawing rand stays on the daemon"
        );
        assert!(!has("tpl", "pick"), "choice stays on the daemon");
        assert!(has("tpl", "low"), "floor is pure and stays local");
    }
}

//! `ConfigSource`: a Source whose body is jinja.
//!
//! `root` says which directory an instance answers for, `data` is the body
//! (one engine call, cwd = the root, env = the daemon's own), `result` is the
//! field lines over `data`. The schedule comes from the Source's `return`
//! chain, already recorded as [`Schedule`](crate::provider::Schedule).
//!
//! The files the `data` and `result` lines read (`read`, `stat`, `realpath`,
//! `lup`, `glob`) are the record's stat inputs, beside its `watch(...)`
//! declaration: each is stamped before it is read, into the account of the run
//! executing the lines ([`crate::run::reads_here`]), and a read checks them
//! before it answers from the record. The `root` line's walk is not: the root
//! a directory finds is kept by the registry, not checked per record.
//!
//! Each line sees only what its stage may (the spec's evaluation table), and
//! every line also sees `_`, the prototype's own name (`_.name`):
//!
//! | line | sees |
//! |---|---|
//! | `root` | `env`, `_` |
//! | `data` | `env`, `comb`, `sources`, `daemon`, `_`, each provider by name |
//! | `result.*` | `data`, `comb`, `_`, each provider by name |
//!
//! In `data` and `result.*` a plain provider name reads what `comb.<p>` does,
//! the stored value; the line's own words win over a provider of the same name,
//! which `comb.<name>` still reads. A name no provider has is a load warning (a
//! `put` may make it); on the other lines a name outside the list is a load
//! error, not a silent `none`.
//!
//! `data` calls other Sources: `sources.<s>()` for a sibling and
//! `daemon.providers.<p>.sources.<s>()` for any provider's. A call answers
//! with the called Source's record as a read from this instance's directory
//! would find it (see [`crate::provider::source_call`]); one that has nothing
//! stored is run once, and the call waits for it. A Source cannot call itself,
//! and a cycle through others is an error when it runs.

use crate::engine::{CallFn, Calls, PluginSet, daemon_engine_env, daemon_engine_env_with_persist};
use crate::provider::source_call::{Called, Running, calls_in};
use crate::provider::{FieldSchema, Source, SourceMetadata, SourceResult, Value};
use crate::secrets::SecretManager;
use libbeachcomber::engine::{EngineCtx, with_ctx};
use libbeachcomber::eval::{
    Finding, Known, Line, LineError, Probe, eval_line_with, lint, refs_in, undeclared_names,
};
use libbeachcomber::fs::{MOST_TOUCHED, Touched};
use libbeachcomber::virtual_fields::Ref;
use minijinja::value::{Serde, Value as MjValue};
use serde_json::Value as Json;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// A daemon-side read of one provider node at a directory entry: put over
/// source, up the directory chain, through the provider's `return` line,
/// never a template. What `comb.<p>` sees.
///
/// `read` is a read like any other: a cold Source of the provider runs first,
/// once. A Source never waits on itself, so `comb.<own provider>` in a
/// `data` line, or a ring of such reads, finds the running Source's own last
/// stored value. A Source call (`sources.<s>()`) differs where that is the
/// point: it reads one Source's raw records, without a `put` over them or the
/// provider's lines, and calling oneself is an error.
pub trait DaemonRead: Send + Sync {
    /// `Ok(None)` is nothing stored. `Err` is a read that could not be
    /// answered (a root that failed to work out, a fault in a line it ran);
    /// it fails the `data` render.
    fn read(
        &self,
        provider: &str,
        dir: Option<&str>,
    ) -> Result<Option<HashMap<String, Value>>, String>;

    /// A run of the Source at `dir` has ended having called `called`: what the
    /// daemon takes that instance to call from now on, in place of what its
    /// last run called.
    fn ran_calling(
        &self,
        provider: &str,
        source: &str,
        dir: Option<&str>,
        called: crate::provider::registry::CalleeMap,
    );

    /// The record of `provider`'s Source `source` as a read from `dir` would
    /// find it (`None`: nothing stored), running a cold instance once first.
    /// The caller is a `data` line, on a blocking thread.
    fn call(&self, provider: &str, source: &str, dir: Option<&str>)
    -> Result<Option<Json>, String>;

    /// The daemon's [`crate::persist::PersistManager`], when persistence is enabled.
    fn persist_manager(&self) -> Option<Arc<crate::persist::PersistManager>> {
        None
    }

    /// Maximum serialized bytes allowed for a single persisted Source field.
    fn max_read_bytes(&self) -> usize {
        10 * 1024 * 1024
    }

    /// Query persisted history for `_.history(...)` called inside a daemon Source.
    fn query_history(
        &self,
        _query: &libbeachcomber::library::host::HistoryQuery,
    ) -> Result<Vec<libbeachcomber::protocol::HistoryEntry>, String> {
        Ok(Vec::new())
    }
}

struct DaemonHost {
    reader: Arc<dyn DaemonRead>,
}

impl libbeachcomber::library::host::Host for DaemonHost {
    fn history(
        &self,
        query: &libbeachcomber::library::host::HistoryQuery,
    ) -> Result<Vec<libbeachcomber::protocol::HistoryEntry>, String> {
        self.reader.query_history(query)
    }
}

/// A provider's stored records as the JSON a line reads, `Null` for nothing
/// stored.
fn representable(provider: &str, node: Option<HashMap<String, Value>>) -> Result<Json, String> {
    match node {
        Some(node) => serde_json::to_value(node)
            .map_err(|e| format!("comb.{provider} is not representable: {e}")),
        None => Ok(Json::Null),
    }
}

/// A `data` line's `comb`: every provider is a member, read at the instance's
/// directory when the line first asks for it — `comb.<p>`, `comb['<p>']` or a
/// computed `comb[name]` alike — and kept for the rest of the render. A read
/// only reads stored records and never runs a Source. An engine object cannot
/// return an error, so a read that fails is kept and fails the render
/// afterwards.
struct LazyComb {
    reader: Arc<dyn DaemonRead>,
    dir: Option<String>,
    /// What has been read, `Null` for nothing stored.
    read: Mutex<serde_json::Map<String, Json>>,
    failed: Mutex<Option<String>>,
}

impl std::fmt::Debug for LazyComb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<comb>")
    }
}

impl minijinja::value::Object for LazyComb {
    fn repr(self: &Arc<Self>) -> minijinja::value::ObjectRepr {
        minijinja::value::ObjectRepr::Map
    }

    fn get_value(self: &Arc<Self>, key: &MjValue) -> Option<MjValue> {
        let name = key.as_str()?;
        // A member is a provider head; anything else names nothing.
        if !matches!(libbeachcomber::key::split_key(name), Ok((head, rest)) if head == name && rest.is_empty())
        {
            return None;
        }
        let mut read = self.read.lock().ok()?;
        if !read.contains_key(name) {
            let node = self
                .reader
                .read(name, self.dir.as_deref())
                .map_err(|e| format!("comb.{name}: {e}"))
                .and_then(|node| representable(name, node));
            match node {
                Ok(node) => {
                    read.insert(name.to_string(), node);
                }
                Err(e) => {
                    if let Ok(mut failed) = self.failed.lock() {
                        failed.get_or_insert(e);
                    }
                    return None;
                }
            }
        }
        read.get(name)
            .filter(|node| !node.is_null())
            .map(|v| MjValue::from(Serde(v)))
    }

    fn enumerate(self: &Arc<Self>) -> minijinja::value::Enumerator {
        minijinja::value::Enumerator::NonEnumerable
    }

    fn is_true(self: &Arc<Self>) -> bool {
        true
    }
}

/// The `result` of a Source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResultSpec {
    /// One line over `data` whose object owns the provider node.
    Whole(String),
    /// `(field, line)` pairs.
    Fields(Vec<(String, String)>),
}

/// Source-level persistence configuration from `[daemon.providers.<p>.sources.<s>] persist`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourcePersistConfig {
    pub store: Option<String>,
    pub max_rows: Option<u64>,
    pub max_age: Option<crate::config::MaxAge>,
    pub dedupe: Option<bool>,
    pub fields: Option<Vec<String>>,
    pub exclude: Vec<String>,
}

impl SourcePersistConfig {
    /// Whether Source-level persistence applies to `field`.
    pub fn covers_field(&self, field: &str) -> bool {
        if self.exclude.iter().any(|e| e == field) {
            return false;
        }
        match &self.fields {
            Some(list) => list.iter().any(|f| f == field),
            None => true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ConfigSourceSpec {
    pub provider: String,
    pub name: String,
    /// Jinja line, already prototype-resolved.
    pub root: Option<String>,
    pub data: String,
    pub result: ResultSpec,
    pub recorded: crate::provider::Schedule,
    /// Source-level persistence configuration, if any.
    pub persist: Option<SourcePersistConfig>,
    /// `stats`, each key resolved along the chain over `[daemon.stats]`.
    pub stats: Arc<crate::stats::StatsSettings>,
    /// Set when a project file defines the Source: where it applies.
    pub project: Option<Scope>,
}

/// Where a Source a project file defines applies: its file's directory and below. Its
/// instances are rooted there or beneath (a `root` that finds a directory above, or `~`, is
/// the scope itself; a Source with no `root` line has the scope as its one root), so an
/// instance's root names the one definition that runs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    /// The project file's directory, canonical.
    pub dir: String,
    /// The file to trust, while the file (or one it is layered over) is not trusted: the
    /// Source's acting calls fail naming it.
    pub untrusted: Option<String>,
}

pub struct ConfigSource {
    spec: ConfigSourceSpec,
    meta: SourceMetadata,
    env: Arc<HashMap<String, String>>,
    plugins: Arc<PluginSet>,
    secrets: Arc<SecretManager>,
    reader: Arc<dyn DaemonRead>,
    /// The providers the `data` line reads through `comb` or by plain name,
    /// each once.
    comb_providers: Vec<String>,
    /// The providers the `data` line reads by plain name.
    plain: Vec<String>,
    /// Whether the `data` line reads through `comb` at all, by name or by a
    /// computed `comb[...]`, or a provider by plain name: a read runs cold
    /// Sources, which the run notes.
    reads_comb: bool,
    /// The Sources the `data` line calls.
    calls: Vec<Called>,
    /// Whether a run has said its lines read more files than a record is
    /// checked for: said once per Source.
    said_capped: AtomicBool,
    /// Per-field static store targets extracted from `| persist(...)` filters
    /// in `result.<field>` lines (`None` = default store, `Some(name)` = named store).
    field_persist_stores: HashMap<String, Option<String>>,
    /// Static store target extracted from `| persist(...)` in a `ResultSpec::Whole` line.
    whole_persist_store: Option<Option<String>>,
}

/// `<provider>.<source>: <stage>: <message>`: the one shape of every error,
/// at load and at run. A line's message comes from the one evaluator, which
/// has already taken the engine's frame off it, so a render that fails
/// because a Source it calls failed shows no frame per Source down the chain.
fn stage_error(spec: &ConfigSourceSpec, stage: &str, message: impl std::fmt::Display) -> String {
    format!("{}.{}: {stage}: {message}", spec.provider, spec.name)
}

/// What a load reads every Source's lines in: the daemon's engine for them,
/// `plugins` its libraries, which is never run. Made once per load, for every
/// Source and `_` table it checks.
pub fn load_probe(plugins: &Arc<PluginSet>) -> Probe<'static> {
    Probe::new(daemon_engine_env(plugins.clone()))
}

/// The load check of a Source's lines ([`lint`]), read in `probe`
/// ([`load_probe`]): each compiles and reads only names its stage sees, and
/// `data` reads `comb` and calls `sources` the one way it can. Every line is
/// checked, and each fault is one error prefixed `{who} {stage}: ` (`who` the
/// Source's table, or a `_` table's); any line may be absent, as in a
/// prototype. Nothing is rendered.
pub fn lint_lines(
    probe: &Probe<'_>,
    who: &str,
    root: Option<&str>,
    data: Option<&str>,
    result: Option<&ResultSpec>,
) -> Vec<String> {
    let mut lines: Vec<(String, &str, Line)> = Vec::new();
    if let Some(root) = root {
        lines.push(("root".into(), root, Line::Root));
    }
    if let Some(data) = data {
        lines.push(("data".into(), data, Line::Data));
    }
    match result {
        Some(ResultSpec::Whole(line)) => lines.push(("result".into(), line, Line::Result)),
        Some(ResultSpec::Fields(pairs)) => lines.extend(
            pairs
                .iter()
                .map(|(n, l)| (format!("result.{n}"), l.as_str(), Line::Result)),
        ),
        None => {}
    }
    let mut errors = Vec::new();
    for (stage, line, kind) in lines {
        let found = lint(probe, line, kind, &Known::default());
        let compiles = !found.iter().any(|f| matches!(f, Finding::Compile(_)));
        // A `data` line reads providers by name, and what it reads that may
        // be absent is a warning the load says once it knows every provider
        // ([`data_warnings`]).
        errors.extend(
            found
                .iter()
                .filter(|f| kind != Line::Data || matches!(f, Finding::Compile(_)))
                .map(|f| format!("{who} {stage}: {f}")),
        );
        if kind == Line::Data && compiles {
            errors.extend(lint_data(probe, line).map(|e| format!("{who} data: {e}")));
        }
    }
    errors
}

/// What a load warns of in the `data` line of the Source at `who`, `known`
/// the world around it: each name it reads that no provider has, and each
/// value it reads that only a client template gives.
pub fn data_warnings(probe: &Probe<'_>, who: &str, data: &str, known: &Known<'_>) -> Vec<String> {
    lint(probe, data, Line::Data, known)
        .into_iter()
        .filter(|f| matches!(f, Finding::Unknown(_)))
        .map(|f| format!("{who} data: {f}"))
        .collect()
}

/// The load warning for a `root` line at `who` that calls `exec`, `execa`, `url`
/// or `plugin`: every distinct directory read runs the line, so the call forks
/// (or fetches) once per new directory. Allowed, but `_.lup()` is what finds a
/// root without leaving the process.
pub fn root_warnings(who: &str, root: &str) -> Vec<String> {
    let used = libbeachcomber::eval::used_names(root);
    ["exec", "execa", "url", "plugin"]
        .into_iter()
        .filter(|name| {
            matches!(
                used.get(*name),
                Some(libbeachcomber::eval::Use::Call | libbeachcomber::eval::Use::Both)
            )
        })
        .map(|name| {
            format!(
                "{who} root: _.{name}() runs for every new directory read; find the root with \
                 _.lup() instead"
            )
        })
        .collect()
}

/// What only a `data` line can get wrong, once it compiles: reading
/// `sources` other than by calling one, or calling a Source no way names.
fn lint_data(probe: &Probe<'_>, data: &str) -> Option<String> {
    let used = undeclared_names(probe, data, true).ok()?;
    if used.contains("sources") {
        return Some(
            "a sibling Source is called, sources.<source>(); sources[...] and sources as a \
             whole are not supported"
                .into(),
        );
    }
    calls_in(&used).err()
}

/// What a value is, for an error message that must not carry the value (a
/// `_.url()` body can carry tokens).
fn kind(value: &Json) -> &'static str {
    match value {
        Json::Null => "none",
        Json::Bool(_) => "a bool",
        Json::Number(_) => "a number",
        Json::String(_) => "a string",
        Json::Array(_) => "a list",
        Json::Object(_) => "a map",
    }
}

impl ConfigSource {
    /// What the Source is made of apart from when it runs: its `root`, `data`
    /// and `result` lines as resolved, `_` prototypes included. Two Sources
    /// with the same definition compute the same records.
    pub fn definition(&self) -> String {
        match &self.spec.project {
            None => self.body(),
            Some(scope) => format!("{}\nscope: {scope:?}", self.body()),
        }
    }

    /// The `root`, `data` and `result` lines alone: what a project file's Source is compared
    /// with the user's by, to tell one it changed from one it only inherits.
    pub fn body(&self) -> String {
        format!(
            "root: {:?}\ndata: {:?}\nresult: {:?}",
            self.spec.root, self.spec.data, self.spec.result
        )
    }

    /// Where a project file's Source applies; `None` for the user's own.
    pub fn scope(&self) -> Option<&Scope> {
        self.spec.project.as_ref()
    }

    /// The Source `spec` describes, its lines checked in `probe`, the load's
    /// ([`load_probe`] of `env` and `plugins`).
    pub fn new(
        spec: ConfigSourceSpec,
        env: Arc<HashMap<String, String>>,
        plugins: Arc<PluginSet>,
        reader: Arc<dyn DaemonRead>,
        probe: &Probe<'_>,
    ) -> Result<Self, Vec<String>> {
        // A load error names the Source's table, as every configuration error
        // does; a run's error (`stage_error`) names the Source.
        let at = format!("[daemon.providers.{}.sources.{}]", spec.provider, spec.name);
        let load_error = |stage: &str, message: &str| vec![format!("{at} {stage}: {message}")];
        let fields = match &spec.result {
            ResultSpec::Whole(_) => vec![FieldSchema {
                name: "<node>".into(),
            }],
            ResultSpec::Fields(pairs) if pairs.is_empty() => {
                return Err(load_error("result", "declares no fields"));
            }
            ResultSpec::Fields(pairs) => {
                let mut fields = Vec::new();
                for (name, _) in pairs {
                    if let Some(reason) = libbeachcomber::key::field_error(name) {
                        return Err(load_error("result", &format!("field name: {reason}")));
                    }
                    if name.is_empty() || name.starts_with('<') {
                        return Err(load_error(
                            "result",
                            &format!(
                                "field name '{name}' must be non-empty and not start with '<'"
                            ),
                        ));
                    }
                    fields.push(FieldSchema {
                        // A declared field is an address; this one is a
                        // single name, so a `.` in it is quoted (`['c.d']`).
                        name: libbeachcomber::key::quote(name).into_owned(),
                    });
                }
                fields
            }
        };

        let errors = lint_lines(
            probe,
            &at,
            spec.root.as_deref(),
            Some(&spec.data),
            Some(&spec.result),
        );
        if !errors.is_empty() {
            return Err(errors);
        }

        // What `data` and `result.*` read, collected once: the providers their
        // `comb` names reference, `data`'s plain provider names, and the
        // Sources `data` calls.
        let used = undeclared_names(probe, &spec.data, true).map_err(|e| load_error("data", &e))?;
        let mut all_used: BTreeSet<String> = used.iter().cloned().collect();
        let plain: Vec<String> = undeclared_names(probe, &spec.data, false)
            .map_err(|e| load_error("data", &e))?
            .into_iter()
            .filter(|name| !Line::Data.sees().contains(&name.as_str()))
            .collect();
        match &spec.result {
            ResultSpec::Whole(line) => {
                for name in undeclared_names(probe, line, true)
                    .map_err(|e| load_error("result", &e))?
                {
                    all_used.insert(name);
                }
            }
            ResultSpec::Fields(pairs) => {
                for (field, line) in pairs {
                    let stage = format!("result.{field}");
                    for name in undeclared_names(probe, line, true)
                        .map_err(|e| load_error(&stage, &e))?
                    {
                        all_used.insert(name);
                    }
                }
            }
        }
        let refs = refs_in(all_used);
        let reads_comb = !plain.is_empty()
            || refs.iter().any(|r| {
                matches!(r, Ref::CombProvider(_) | Ref::CombField(..))
                    || *r == Ref::Dynamic("comb".to_string())
            });
        let comb_providers: Vec<String> = refs
            .into_iter()
            .filter_map(|r| match r {
                Ref::CombProvider(p) | Ref::CombField(p, _) => Some(p),
                _ => None,
            })
            .chain(plain.iter().cloned())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();

        let who = format!("{}.{}", spec.provider, spec.name);
        let calls = calls_in(&used).map_err(|e| load_error("data", &e))?;
        let itself = |c: &Called| match c {
            Called::Sibling(s) => *s == spec.name,
            Called::Of(p, s) => *p == spec.provider && *s == spec.name,
        };
        if calls.iter().any(itself) {
            return Err(load_error("data", &format!("{who} cannot call itself")));
        }

        if spec.root.is_none()
            && spec.project.is_none()
            && let Some(problem) = crate::provider::one_instance_problem(
                &format!("{}.{}", spec.provider, spec.name),
                &spec.recorded,
            )
        {
            return Err(load_error("return", &problem));
        }
        let mut field_persist_stores = HashMap::new();
        let mut whole_persist_store = None;
        match &spec.result {
            ResultSpec::Whole(line) => {
                whole_persist_store = extract_static_persist_store(line);
            }
            ResultSpec::Fields(pairs) => {
                for (name, line) in pairs {
                    if let Some(store) = extract_static_persist_store(line) {
                        field_persist_stores.insert(name.clone(), store);
                    }
                }
            }
        }
        // An untrusted project file's Source keeps no history, as it writes no persist.
        let stats = match &spec.project {
            Some(Scope {
                untrusted: Some(_), ..
            }) if spec.stats.history => Arc::new(crate::stats::StatsSettings {
                history: false,
                ..(*spec.stats).clone()
            }),
            _ => spec.stats.clone(),
        };
        let meta = SourceMetadata {
            name: spec.name.clone(),
            fields,
            schedule: spec.recorded.clone(),
            stats,
        };
        Ok(Self {
            spec,
            meta,
            env,
            plugins,
            secrets: Arc::new(SecretManager::default()),
            reader,
            comb_providers,
            plain,
            reads_comb,
            calls,
            said_capped: AtomicBool::new(false),
            field_persist_stores,
            whole_persist_store,
        })
    }

    /// Attach a [`SecretManager`] to this Source (used by `ProviderRegistry`).
    pub fn with_secrets(mut self, secrets: Arc<SecretManager>) -> Self {
        self.secrets = secrets;
        self
    }

    /// The `data` line, as resolved.
    pub fn data(&self) -> &str {
        &self.spec.data
    }

    /// The `root` line, if the Source has one.
    pub fn root_line(&self) -> Option<&str> {
        self.spec.root.as_deref()
    }

    /// The Sources the `data` line calls.
    pub fn calls(&self) -> &[Called] {
        &self.calls
    }

    /// The root as the scope does not yet bound it ([`Self::root`]): the Source's own `root`
    /// line rendered with cwd = `dir`.
    fn rendered_root(&self, dir: &str) -> Result<Option<String>, String> {
        let Some(line) = self.spec.root.as_deref() else {
            return Ok(None);
        };
        // A root is no run's input: what the walk finds is kept per directory
        // (`ProviderRegistry`'s kept roots), not checked as a record's files.
        let jinja = daemon_engine_env_with_persist(
            self.plugins.clone(),
            self.secrets.clone(),
            self.reader.persist_manager(),
        );
        let context = MjValue::from_pairs([
            ("env", MjValue::from(Serde(&*self.env))),
            ("_", self.underscore(&jinja)),
        ]);
        let origin = format!("{}.{}", self.spec.provider, self.spec.name);
        let rendered = with_ctx(
            source_ctx(
                &self.env,
                Some(dir.into()),
                None,
                origin,
                self.untrusted(),
                self.reader.clone(),
            ),
            || eval_line_with(&jinja, line, context),
        )
        .map_err(|e| self.secrets.redact(&stage_error(&self.spec, "root", e)))?;
        match rendered {
            None => Ok(None),
            Some(Json::String(s)) if s.is_empty() => Ok(None),
            Some(Json::String(s)) if Path::new(&s).is_absolute() => Ok(Some(s)),
            Some(other) => {
                let got = match other {
                    Json::String(_) => "a relative path",
                    other => kind(&other),
                };
                Err(stage_error(
                    &self.spec,
                    "root",
                    format!("must render an absolute directory, got {got}"),
                ))
            }
        }
    }

    /// The project file to trust before the Source's acting calls run, while it is not.
    fn untrusted(&self) -> Option<String> {
        self.spec.project.as_ref()?.untrusted.clone()
    }

    /// The `~` instance's directory: the daemon's own `HOME`.
    fn home(&self) -> Option<&str> {
        self.env.get("HOME").map(String::as_str)
    }

    /// The line's `_`: `jinja`'s functions and `_.name`.
    fn underscore(&self, jinja: &minijinja::Environment<'_>) -> MjValue {
        libbeachcomber::library::underscore_with(
            jinja,
            &[("name", MjValue::from(self.spec.name.as_str()))],
        )
    }

    /// The `data` line's `comb`: one daemon read at `dir` per provider the
    /// line names, and a lazy read of any provider `comb[...]` names as the
    /// render asks for it.
    fn comb(&self, dir: Option<&str>) -> Result<LazyComb, String> {
        let mut read = serde_json::Map::new();
        for provider in &self.comb_providers {
            let node = self
                .reader
                .read(provider, dir)
                .map_err(|e| stage_error(&self.spec, "data", format!("comb.{provider}: {e}")))?;
            read.insert(
                provider.clone(),
                representable(provider, node).map_err(|e| stage_error(&self.spec, "data", e))?,
            );
        }
        Ok(LazyComb {
            reader: self.reader.clone(),
            dir: dir.map(str::to_string),
            read: Mutex::new(read),
            failed: Mutex::new(None),
        })
    }

    /// Run the lines, and when the run ends, however it ends, say what it
    /// called: that, and no more, is what this instance calls.
    fn run(&self, path: Option<&str>) -> Result<SourceResult, String> {
        let running = Running::enter(&self.spec.provider, &self.spec.name);
        let result = self.run_lines(path);
        if !self.calls.is_empty() || self.reads_comb {
            self.reader.ran_calling(
                &self.spec.provider,
                &self.spec.name,
                path,
                running.take_calls(),
            );
        }
        self.say_if_capped();
        result
    }

    /// A run whose lines read more files than a record is checked for says
    /// so, once per Source: past [`MOST_TOUCHED`], a change goes unseen by a
    /// read until the watch or the poll.
    fn say_if_capped(&self) {
        let Some(reads) = crate::run::reads_here() else {
            return;
        };
        let read = reads.count();
        if read > MOST_TOUCHED && !self.said_capped.swap(true, Ordering::Relaxed) {
            tracing::warn!(
                "{}.{}: {read} files read; the first {MOST_TOUCHED} are checked on read",
                self.spec.provider,
                self.spec.name
            );
        }
    }

    fn run_lines(&self, path: Option<&str>) -> Result<SourceResult, String> {
        let cwd: PathBuf = match path {
            Some(p) => p.into(),
            None => self
                .home()
                .ok_or_else(|| {
                    stage_error(
                        &self.spec,
                        "cwd",
                        "the daemon has no HOME for the ~ instance",
                    )
                })?
                .into(),
        };
        // What the lines read is the run's to check its record by: noted in
        // the account the run keeps on this thread.
        let ctx = source_ctx(
            &self.env,
            Some(cwd),
            crate::run::reads_here(),
            format!("{}.{}", self.spec.provider, self.spec.name),
            self.untrusted(),
            self.reader.clone(),
        );
        with_ctx(ctx, || self.render_lines(path))
    }

    /// A line's failure as the run's error. A `log.fatal` is noted for the run
    /// ([`mark_fatal`]), which stops the instance.
    fn line_error(&self, stage: &str, e: LineError) -> String {
        if e.fatal {
            crate::provider::source_call::mark_fatal();
        }
        self.secrets.redact(&stage_error(&self.spec, stage, e))
    }

    /// The `data` and `result` lines, rendered in the run's context.
    fn render_lines(&self, path: Option<&str>) -> Result<SourceResult, String> {
        let mut jinja = daemon_engine_env_with_persist(
            self.plugins.clone(),
            self.secrets.clone(),
            self.reader.persist_manager(),
        );
        if !self.calls.is_empty() {
            let (reader, dir) = (self.reader.clone(), path.map(str::to_string));
            let call: CallFn =
                Arc::new(move |provider, source| reader.call(provider, source, dir.as_deref()));
            jinja.add_global(
                "sources",
                Calls::sources_of(&self.spec.provider, call.clone()),
            );
            jinja.add_global("daemon", Calls::daemon(call));
        }
        let comb = Arc::new(self.comb(path)?);
        // A plain provider name is what `comb.<p>` is: bound only when stored,
        // so an absent one is undefined and `or` fires on it.
        let plain: Vec<(&str, MjValue)> = self
            .plain
            .iter()
            .filter_map(|name| {
                minijinja::value::Object::get_value(&comb, &MjValue::from(name.as_str()))
                    .map(|node| (name.as_str(), node))
            })
            .collect();
        let data_context = MjValue::from_pairs(
            [
                ("env", MjValue::from(Serde(&*self.env))),
                ("comb", MjValue::from_dyn_object(comb.clone())),
                ("_", self.underscore(&jinja)),
            ]
            .into_iter()
            .chain(plain.iter().cloned()),
        );
        let data = eval_line_with(&jinja, &self.spec.data, data_context);
        if let Some(failed) = comb.failed.lock().ok().and_then(|mut f| f.take()) {
            return Err(stage_error(&self.spec, "data", failed));
        }
        let data = data.map_err(|e| self.line_error("data", e))?;
        let result_context = MjValue::from_pairs([
            ("data", MjValue::from(Serde(&data))),
            ("comb", MjValue::from_dyn_object(comb.clone())),
            ("_", self.underscore(&jinja)),
        ]);

        let mut pending_persists: Vec<(
            String,
            Json,
            Option<libbeachcomber::library::memo::PersistDirective>,
        )> = Vec::new();
        let result = match &self.spec.result {
            ResultSpec::Whole(line) => {
                let stage = |e: LineError| self.line_error("result", e);
                libbeachcomber::engine::ctx().take_persist();
                let evaluated = eval_line_with(&jinja, line, result_context.clone());
                if let Some(failed) = comb.failed.lock().ok().and_then(|mut f| f.take()) {
                    return Err(stage_error(&self.spec, "result", failed));
                }
                let evaluated = evaluated.map_err(stage)?;
                let directive = libbeachcomber::engine::ctx().take_persist();
                match evaluated {
                    Some(Json::Object(map)) => {
                        let source_result = SourceResult::from_json_object(&map);
                        for (field_name, json_val) in map {
                            if !json_val.is_null()
                                && (directive.is_some()
                                    || self
                                        .spec
                                        .persist
                                        .as_ref()
                                        .is_some_and(|p| p.covers_field(&field_name)))
                            {
                                pending_persists.push((field_name, json_val, directive.clone()));
                            }
                        }
                        source_result
                    }
                    None => SourceResult::new(),
                    Some(other) => {
                        return Err(stage(
                            format!("a whole node must be an object, got {}", kind(&other)).into(),
                        ));
                    }
                }
            }
            ResultSpec::Fields(pairs) => {
                let mut out = SourceResult::new();
                for (name, line) in pairs {
                    libbeachcomber::engine::ctx().take_persist();
                    let json = eval_line_with(&jinja, line, result_context.clone());
                    if let Some(failed) = comb.failed.lock().ok().and_then(|mut f| f.take()) {
                        return Err(stage_error(&self.spec, &format!("result.{name}"), failed));
                    }
                    let json = json.map_err(|e| self.line_error(&format!("result.{name}"), e))?;
                    let directive = libbeachcomber::engine::ctx().take_persist();
                    if let Some(json_val) = json {
                        if let Some(v) = Value::from_json(&json_val) {
                            out.insert(name.clone(), v);
                        }
                        if directive.is_some()
                            || self
                                .spec
                                .persist
                                .as_ref()
                                .is_some_and(|p| p.covers_field(name))
                        {
                            pending_persists.push((name.clone(), json_val, directive));
                        }
                    }
                }
                out
            }
        };
        if let Ok(serialized) = serde_json::to_string(&result.fields)
            && self.secrets.contains_secret(&serialized)
        {
            return Err(stage_error(
                &self.spec,
                "result",
                "output refused: would leak a resolved secret",
            ));
        }
        if !pending_persists.is_empty() {
            if let Some(untrusted) = self.untrusted() {
                tracing::warn!(
                    "{}.{}: refusing persist write from untrusted project file {untrusted}",
                    self.spec.provider,
                    self.spec.name
                );
            } else if let Some(mgr) = self.reader.persist_manager() {
                let max_bytes = self.reader.max_read_bytes();
                let schema = crate::config::migrate::current();
                for (field_name, json_val, directive) in pending_persists {
                    let size = serde_json::to_vec(&json_val).map_or(0, |b| b.len());
                    if size > max_bytes {
                        tracing::warn!(
                            "{}.{}: refusing persist write for field '{field_name}' ({size} bytes exceeds max_read_bytes {max_bytes})",
                            self.spec.provider,
                            self.spec.name
                        );
                        continue;
                    }
                    let store_name = directive
                        .as_ref()
                        .and_then(|d| d.store.clone())
                        .or_else(|| self.spec.persist.as_ref().and_then(|p| p.store.clone()));
                    let policy = resolve_field_policy(
                        &mgr,
                        store_name.as_deref(),
                        self.spec.persist.as_ref(),
                        directive.as_ref(),
                    );
                    let key = libbeachcomber::key::join(&self.spec.provider, &field_name);
                    let persist_path =
                        crate::query::Dir::named(path, &crate::query::Home::of(self.home()))
                            .into_address();
                    mgr.write_in_background(
                        store_name,
                        crate::persist::RecordWrite {
                            key,
                            path: persist_path,
                            layer: "comb:source".to_string(),
                            source_name: self.spec.name.clone(),
                            data: Some(json_val),
                            meta: None,
                            expires: None,
                            schema,
                        },
                        policy,
                    );
                }
            }
        }
        Ok(result)
    }
}

impl Source for ConfigSource {
    fn metadata(&self) -> &SourceMetadata {
        &self.meta
    }

    /// A render error is a failure (`Err`): the scheduler's failure accounting
    /// turns it into `failback`. A `result` that renders nothing is a result:
    /// the instance stores no fields.
    fn execute(&self, dir: Option<&str>) -> Result<SourceResult, String> {
        self.run(dir)
    }

    /// The `root` line rendered with cwd = `dir`: `Ok(Some(directory))`, or
    /// `Ok(None)` for the `~` instance (no root line, or it renders empty or
    /// none). A line that fails to render, or renders something other than an
    /// absolute directory, is an `Err`: never the instance at `~`.
    fn root(&self, dir: &str) -> Result<Option<String>, String> {
        let found = self.rendered_root(dir)?;
        let Some(scope) = &self.spec.project else {
            return Ok(found);
        };
        // A project file's Source is rooted at its scope or below: a nearest one that found
        // nothing has no instance, anything else outside the scope is the scope.
        Ok(match found {
            Some(root) if Path::new(&root).starts_with(&scope.dir) => Some(root),
            None if self.spec.root.is_some() && self.meta.schedule.nearest => None,
            _ => Some(scope.dir.clone()),
        })
    }

    /// The `root` line: Sources of one provider with the same line find their
    /// root alike, so one request renders it once.
    fn root_key(&self) -> String {
        let key = self
            .spec
            .root
            .clone()
            .unwrap_or_else(|| self.spec.name.clone());
        match &self.spec.project {
            None => key,
            Some(scope) => format!("{}\0{key}", scope.dir),
        }
    }

    fn has_root(&self) -> bool {
        self.spec.root.is_some() || self.spec.project.is_some()
    }

    fn has_persist(&self) -> bool {
        self.spec.persist.is_some()
            || !self.field_persist_stores.is_empty()
            || self.whole_persist_store.is_some()
    }

    fn persist_store(&self, field: Option<&str>) -> Option<Option<String>> {
        if let Some(f) = field {
            if let Some(store) = self.field_persist_stores.get(f) {
                return Some(store.clone());
            }
            if let Some(store) = &self.whole_persist_store {
                return Some(store.clone());
            }
            if let Some(p) = &self.spec.persist
                && p.covers_field(f)
            {
                return Some(p.store.clone());
            }
            return None;
        }
        if let Some(store) = &self.whole_persist_store {
            return Some(store.clone());
        }
        if let Some(p) = &self.spec.persist {
            return Some(p.store.clone());
        }
        self.field_persist_stores.values().next().cloned()
    }

    fn persisted_fields(&self) -> Vec<String> {
        let mut out = Vec::new();
        match &self.spec.result {
            ResultSpec::Fields(pairs) => {
                for (name, _) in pairs {
                    if self.field_persist_stores.contains_key(name)
                        || self
                            .spec
                            .persist
                            .as_ref()
                            .is_some_and(|p| p.covers_field(name))
                    {
                        out.push(name.clone());
                    }
                }
            }
            ResultSpec::Whole(_) => {
                if let Some(p) = &self.spec.persist
                    && let Some(fields) = &p.fields
                {
                    out.extend(fields.iter().cloned());
                }
            }
        }
        out
    }
}

/// Merge store default retention policy with Source-level and per-field overrides.
fn resolve_field_policy(
    mgr: &crate::persist::PersistManager,
    store: Option<&str>,
    source_cfg: Option<&SourcePersistConfig>,
    directive: Option<&libbeachcomber::library::memo::PersistDirective>,
) -> Option<crate::persist::RetentionPolicy> {
    let has_override = source_cfg
        .is_some_and(|c| c.max_rows.is_some() || c.max_age.is_some() || c.dedupe.is_some())
        || directive
            .is_some_and(|d| d.max_rows.is_some() || d.max_age.is_some() || d.dedupe.is_some());
    if !has_override {
        return None;
    }
    let mut policy = mgr.store_policy(store)?;
    if let Some(cfg) = source_cfg {
        if let Some(mr) = cfg.max_rows {
            policy.max_rows = mr;
        }
        if let Some(ma) = cfg.max_age {
            policy.max_age = ma;
        }
        if let Some(d) = cfg.dedupe {
            policy.dedupe = d;
        }
    }
    if let Some(dir) = directive {
        if let Some(mr) = dir.max_rows {
            policy.max_rows = mr;
        }
        if let Some(ma) = dir.max_age.as_deref()
            && let Ok(parsed) = crate::config::parse_max_age(ma)
        {
            policy.max_age = parsed;
        }
        if let Some(d) = dir.dedupe {
            policy.dedupe = d;
        }
    }
    Some(policy)
}

/// Statically detect `| persist(...)` in a Jinja expression and extract any
/// string-literal store argument (`persist('history', ...)` or `persist(store='history')`).
/// Returns `None` if `| persist` is not present, `Some(None)` if present with
/// the default store, or `Some(Some(name))` if a named store literal was found.
fn extract_static_persist_store(line: &str) -> Option<Option<String>> {
    let bytes = line.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    for (at, _) in line.match_indices("persist") {
        let end = at + "persist".len();
        if (at > 0 && word(bytes[at - 1])) || (end < bytes.len() && word(bytes[end])) {
            continue;
        }
        let before = line[..at].trim_end();
        if !before.ends_with('|') {
            continue;
        }
        let after = line[end..].trim_start();
        let Some(rest) = after.strip_prefix('(') else {
            return Some(None);
        };
        let Some(close) = rest.find(')') else {
            return Some(None);
        };
        let args_str = rest[..close].trim();
        if args_str.is_empty() {
            return Some(None);
        }
        // Check explicit `store='...'` or `store="..."` kwarg first.
        for part in args_str.split(',') {
            let trimmed = part.trim();
            if let Some(rhs) = trimmed.strip_prefix("store") {
                let rhs = rhs.trim_start();
                if let Some(val) = rhs.strip_prefix('=')
                    && let Some(s) = unquote_literal(val.trim())
                {
                    return Some(Some(s));
                }
            }
        }
        // Otherwise check first positional arg if it is a quoted string literal.
        let first = args_str.split(',').next().unwrap_or("").trim();
        if !first.contains('=')
            && let Some(s) = unquote_literal(first)
        {
            return Some(Some(s));
        }
        return Some(None);
    }
    None
}

fn unquote_literal(s: &str) -> Option<String> {
    let inner = s
        .strip_prefix('\'')
        .and_then(|t| t.strip_suffix('\''))
        .or_else(|| s.strip_prefix('"').and_then(|t| t.strip_suffix('"')))?;
    if inner.is_empty() {
        None
    } else {
        Some(inner.to_string())
    }
}

/// What a Source's lines render with: its environment, `exec` on, the
/// network on, `cwd` its directory, noting what its file items read in
/// `touched` (a run's account).
fn source_ctx(
    env: &HashMap<String, String>,
    cwd: Option<PathBuf>,
    touched: Option<Arc<Touched>>,
    origin: String,
    untrusted: Option<String>,
    reader: Arc<dyn DaemonRead>,
) -> Arc<EngineCtx> {
    let ctx = EngineCtx {
        env: env.clone(),
        // The daemon's own environment, whole.
        partial: None,
        cwd,
        allow_exec: true,
        // One clock for the run these lines are rendered in.
        now: libbeachcomber::engine::clock_now(),
        touched,
        // A Source's records are the daemon's: no leaf to memoise, so
        // `cache()`, `watch()` and `ttl()` refuse (and its load does first).
        memo: None,
        // Where its `log.*` lines are said to come from.
        origin: std::sync::Mutex::new(Some(origin)),
        // Where `_.url()` is: the network is a Source's.
        network: true,
        net: Default::default(),
        // A Source an untrusted project file defines reads, but does not act.
        untrusted: std::sync::Mutex::new(untrusted),
        host: Some(Arc::new(DaemonHost { reader })),
        ..Default::default()
    };
    Arc::new(ctx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boundaries::library::MockLibraryLoader;
    use crate::provider::{FailbackConfig, Poll, Schedule};
    use std::sync::Mutex;
    use std::time::Duration;

    #[derive(Default)]
    struct FakeReader {
        calls: Mutex<Vec<(String, Option<String>)>>,
        answer: HashMap<String, HashMap<String, Value>>,
        /// `(provider, source, dir)` of each Source call.
        called: Mutex<Vec<(String, String, Option<String>)>>,
        records: HashMap<(String, String), Json>,
    }

    impl DaemonRead for FakeReader {
        fn ran_calling(
            &self,
            _: &str,
            _: &str,
            _: Option<&str>,
            _: crate::provider::registry::CalleeMap,
        ) {
        }

        fn call(
            &self,
            provider: &str,
            source: &str,
            dir: Option<&str>,
        ) -> Result<Option<Json>, String> {
            self.called.lock().unwrap().push((
                provider.to_string(),
                source.to_string(),
                dir.map(str::to_string),
            ));
            Ok(self
                .records
                .get(&(provider.to_string(), source.to_string()))
                .cloned())
        }

        fn read(
            &self,
            provider: &str,
            dir: Option<&str>,
        ) -> Result<Option<HashMap<String, Value>>, String> {
            self.calls
                .lock()
                .unwrap()
                .push((provider.to_string(), dir.map(str::to_string)));
            Ok(self.answer.get(provider).cloned())
        }
    }

    fn recorded() -> Schedule {
        Schedule {
            failback: FailbackConfig {
                reattempts: 3,
                interval_secs: 1,
            },
            budget: Duration::from_millis(50),
            ..Schedule::poll(60, 12)
        }
    }

    fn spec(root: Option<&str>, data: &str, result: ResultSpec) -> ConfigSourceSpec {
        ConfigSourceSpec {
            provider: "demo".into(),
            name: "s".into(),
            root: root.map(str::to_string),
            data: data.into(),
            result,
            recorded: recorded(),
            persist: None,
            stats: Default::default(),
            project: None,
        }
    }

    fn fields(pairs: &[(&str, &str)]) -> ResultSpec {
        ResultSpec::Fields(
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        )
    }

    fn daemon_env() -> Arc<HashMap<String, String>> {
        Arc::new(std::env::vars().collect())
    }

    /// `spec` built with `snapshot` as the daemon's environment and no
    /// plugins, read as a load reads it.
    fn built(
        spec: ConfigSourceSpec,
        snapshot: Arc<HashMap<String, String>>,
        reader: Arc<dyn DaemonRead>,
    ) -> Result<ConfigSource, Vec<String>> {
        let plugins = Arc::new(PluginSet::new(vec![], Arc::new(MockLibraryLoader::new())));
        let probe = load_probe(&plugins);
        ConfigSource::new(spec, snapshot, plugins, reader, &probe)
    }

    fn build(spec: ConfigSourceSpec, reader: Arc<dyn DaemonRead>) -> ConfigSource {
        built(spec, daemon_env(), reader).unwrap()
    }

    fn source(spec: ConfigSourceSpec) -> ConfigSource {
        build(spec, Arc::new(FakeReader::default()))
    }

    fn s(v: &str) -> Value {
        Value::String(v.into())
    }

    fn with_env(spec: ConfigSourceSpec, snapshot: HashMap<String, String>) -> ConfigSource {
        built(spec, Arc::new(snapshot), Arc::new(FakeReader::default())).unwrap()
    }

    fn new_err(spec: ConfigSourceSpec) -> String {
        match built(spec, daemon_env(), Arc::new(FakeReader::default())) {
            Ok(_) => panic!("expected a load error"),
            Err(e) => e.join("\n"),
        }
    }

    fn text(got: &HashMap<String, Value>, field: &str) -> String {
        match got.get(field) {
            Some(Value::String(s)) => s.clone(),
            other => panic!("{field}: not a string: {other:?}"),
        }
    }

    /// A project Source's stats history waits on trust, as its persist writes do; the rest
    /// of its settings stand.
    #[test]
    fn an_untrusted_project_source_keeps_no_stats_history() {
        let with = |untrusted: Option<&str>| {
            let mut spec = spec(None, "{{ 1 }}", fields(&[("f", "{{ data }}")]));
            spec.stats = Arc::new(crate::stats::StatsSettings {
                slow_ms: Duration::from_secs(5),
                history: true,
                ..Default::default()
            });
            spec.project = Some(Scope {
                dir: "/p".into(),
                untrusted: untrusted.map(String::from),
            });
            source(spec).metadata().stats.clone()
        };
        let untrusted = with(Some("/p/.comb.toml"));
        assert!(!untrusted.history);
        assert_eq!(untrusted.slow_ms, Duration::from_secs(5));
        assert!(with(None).history);
    }

    #[test]
    fn data_runs_in_the_root_with_the_daemon_env() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        temp_env::with_var("X", Some("daemon-x"), || {
            let src = source(spec(
                None,
                "{{ _.exec('pwd') ~ ':' ~ env.X }}",
                fields(&[("out", "{{ data }}")]),
            ));
            let got = src.execute(Some(root.to_str().unwrap())).unwrap();
            assert_eq!(
                text(&got.fields, "out").trim(),
                format!("{}:daemon-x", root.display())
            );
        });
    }

    #[test]
    fn env_is_the_daemons_never_a_callers() {
        temp_env::with_var("X", Some("daemon-x"), || {
            let src = source(spec(
                None,
                "{{ env.X ~ '/' ~ _.exec('echo $X') }}",
                fields(&[("out", "{{ data }}")]),
            ));
            // The environment moves on after the snapshot; the Source keeps
            // the daemon's own.
            temp_env::with_var("X", Some("changed"), || {
                let got = src.execute(None).unwrap();
                assert_eq!(text(&got.fields, "out").trim(), "daemon-x/daemon-x");
            });
        });
    }

    #[test]
    fn execute_at_home_is_the_home_instance() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let mut snapshot: HashMap<String, String> = (*daemon_env()).clone();
        snapshot.insert("HOME".into(), home.to_str().unwrap().into());
        let src = with_env(
            spec(
                Some(""),
                "{{ _.exec('pwd') }}",
                fields(&[("out", "{{ data }}")]),
            ),
            snapshot,
        );
        // Production passes Some($HOME) for the global entry, not None.
        let got = src.execute(Some(home.to_str().unwrap())).unwrap();
        assert_eq!(text(&got.fields, "out").trim(), home.to_str().unwrap());
        assert_eq!(src.execute(None).unwrap().fields, got.fields);
    }

    #[test]
    fn result_fields_type_naturally() {
        let src = source(spec(
            None,
            "{{ 1 }}",
            fields(&[
                ("i", "{{ 1 }}"),
                ("a", "{{ 'a' }}"),
                ("m", "x{{ 1 }}"),
                ("l", "lit"),
            ]),
        ));
        let got = src.execute(None).unwrap().fields;
        assert_eq!(got.get("i"), Some(&Value::Int(1)));
        assert_eq!(got.get("a"), Some(&s("a")));
        assert_eq!(got.get("m"), Some(&s("x1")));
        assert_eq!(got.get("l"), Some(&s("lit")));
    }

    #[test]
    fn a_whole_node_source_declares_the_node_sentinel() {
        let src = source(spec(
            None,
            "{{ {'a': 1, 'b': 'two'} }}",
            ResultSpec::Whole("{{ data }}".into()),
        ));
        let names: Vec<_> = src.metadata().fields.iter().map(|f| &f.name).collect();
        assert_eq!(names, vec!["<node>"]);
        assert!(crate::provider::is_sentinel(names[0]));
        let got = src.execute(None).unwrap().fields;
        assert_eq!(got.get("a"), Some(&Value::Int(1)));
        assert_eq!(got.get("b"), Some(&s("two")));
    }

    #[test]
    fn a_whole_node_must_be_an_object_and_none_is_empty() {
        let src = source(spec(
            None,
            "{{ 'secret-token' }}",
            ResultSpec::Whole("{{ data }}".into()),
        ));
        assert!(src.execute(None).is_err());
        let src = source(spec(
            None,
            "{{ none }}",
            ResultSpec::Whole("{{ data }}".into()),
        ));
        assert!(
            src.execute(None).unwrap().fields.is_empty(),
            "a node that renders nothing is a successful empty result"
        );
    }

    #[test]
    fn a_fields_source_declares_its_fields_and_the_schedule() {
        let src = source(spec(None, "x", fields(&[("a", "1"), ("b", "2")])));
        let meta = src.metadata();
        let names: Vec<_> = meta.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, vec!["a", "b"]);
        assert_eq!(meta.schedule, recorded());
    }

    #[test]
    fn the_recorded_schedule_passes_through() {
        let strategies = [
            Schedule::watch(vec![".git/HEAD".into()], vec![]),
            Schedule {
                poll: Some(Poll {
                    interval_secs: 30,
                    count: 2,
                }),
                ..Schedule::watch(vec![".git/HEAD".into()], vec![])
            },
            Schedule::poll(30, 2),
        ];
        for invalidation in strategies {
            let mut sp = spec(Some("/r"), "x", fields(&[("a", "1")]));
            sp.recorded = Schedule {
                failback: FailbackConfig {
                    reattempts: 7,
                    interval_secs: 9,
                },
                decay: Some(1),
                budget: Duration::from_millis(321),
                ..invalidation.clone()
            };
            let meta = source(sp).metadata().schedule.clone();
            assert_eq!(meta.invalidation(), invalidation.invalidation());
            assert_eq!(meta.failback.reattempts, 7);
            assert_eq!(meta.failback.interval_secs, 9);
            assert_eq!(meta.budget, Duration::from_millis(321));
            assert_eq!(meta.decay, Some(1));
        }
    }

    #[test]
    fn a_relative_watch_needs_a_root_to_be_relative_to() {
        let mut sp = spec(None, "x", fields(&[("a", "1")]));
        sp.recorded = Schedule::watch(vec![".git/HEAD".into()], vec![]);
        let err = new_err(sp.clone());
        assert!(
            err.starts_with(
                "[daemon.providers.demo.sources.s] return: watch('.git/HEAD') is relative, but demo.s has one instance"
            ),
            "{err}"
        );
        // With a root line the same watch is fine, and so is an absolute one
        // without.
        sp.root = Some("{{ _.lup('.git') | dirname }}".into());
        assert!(source(sp.clone()).has_root());
        sp.root = None;
        sp.recorded = Schedule::watch(vec![], vec!["/etc/hosts".into()]);
        assert!(!source(sp).has_root());
    }

    #[test]
    fn a_result_field_named_underscore_is_refused() {
        let err = new_err(spec(None, "1", fields(&[("_", "{{ data }}")])));
        assert!(err.contains("'_' is reserved"), "{err}");
    }

    #[test]
    fn a_none_field_is_absent() {
        let src = source(spec(
            None,
            "{{ none }}",
            fields(&[("gone", "{{ data }}"), ("kept", "k")]),
        ));
        let got = src.execute(None).unwrap().fields;
        assert!(!got.contains_key("gone"));
        assert_eq!(got.get("kept"), Some(&s("k")));
    }

    #[test]
    fn a_render_error_fails_the_execute() {
        let src = source(spec(
            None,
            "{{ _.exec('false') }}",
            fields(&[("kept", "k")]),
        ));
        let err = src.execute(None).unwrap_err();
        assert!(err.starts_with("demo.s: data: "), "{err}");
        let src = source(spec(None, "{{ 1 }}", fields(&[("a", "{{ 'a' + 1 }}")])));
        let err = src.execute(None).unwrap_err();
        assert!(err.starts_with("demo.s: result.a: "), "{err}");
    }

    #[test]
    fn fail_fails_the_run_with_the_users_message() {
        let src = source(spec(
            None,
            "{% if true %}{{ _.fail('no ssh agent') }}{% endif %}{{ 1 }}",
            fields(&[("kept", "k")]),
        ));
        assert_eq!(src.execute(None).unwrap_err(), "demo.s: data: no ssh agent");
    }

    #[test]
    fn empty_root_is_the_home_instance() {
        let with_home = |root: &str| {
            let mut snapshot: HashMap<String, String> = (*daemon_env()).clone();
            snapshot.insert("HOME".into(), "/home/someone".into());
            with_env(spec(Some(root), "x", fields(&[("a", "1")])), snapshot)
        };
        for root in ["", "{{ none }}"] {
            let src = with_home(root);
            assert_eq!(src.root("/tmp"), Ok(None));
        }
    }

    #[test]
    fn a_root_that_fails_to_render_is_an_error_not_the_home_instance() {
        let src = source(spec(
            Some("{{ _.exec('false') }}"),
            "{{ 1 }}",
            fields(&[("a", "1")]),
        ));
        let err = src.root("/tmp").unwrap_err();
        assert!(err.starts_with("demo.s: root: "), "{err}");
    }

    #[test]
    fn a_root_must_render_an_absolute_directory() {
        for (root, kind) in [
            ("{{ 1 }}", "a number"),
            ("{{ true }}", "a bool"),
            ("{{ ['/a'] }}", "a list"),
            ("{{ {'a': 1} }}", "a map"),
            ("a/b", "a relative path"),
        ] {
            let src = source(spec(Some(root), "x", fields(&[("a", "1")])));
            let err = src.root("/tmp").unwrap_err();
            assert_eq!(
                err,
                format!("demo.s: root: must render an absolute directory, got {kind}"),
                "{root}"
            );
        }
    }

    #[test]
    fn a_root_line_renders_in_the_requested_directory() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().canonicalize().unwrap();
        std::fs::create_dir(repo.join(".git")).unwrap();
        let sub = repo.join("a/b");
        std::fs::create_dir_all(&sub).unwrap();
        let src = source(spec(
            Some("{{ _.lup('.git') | dirname }}"),
            "x",
            fields(&[("a", "1")]),
        ));
        let want = repo.to_str().unwrap().to_string();
        assert_eq!(src.root(sub.to_str().unwrap()), Ok(Some(want.clone())));
    }

    #[test]
    fn comb_ref_reads_put_over_source() {
        let mut answer = HashMap::new();
        answer.insert(
            "aws".to_string(),
            HashMap::from([("region".to_string(), s("eu-1"))]),
        );
        let reader = Arc::new(FakeReader {
            answer,
            ..Default::default()
        });
        let src = build(
            spec(
                None,
                "{{ comb.aws.region ~ comb.aws.region ~ comb.missing.x }}",
                fields(&[("r", "{{ data }}")]),
            ),
            reader.clone(),
        );
        let got = src.execute(Some("/work/proj")).unwrap().fields;
        assert_eq!(got.get("r"), Some(&s("eu-1eu-1")));
        // One read per provider the data line names, a miss included, at the
        // directory being executed.
        let mut calls = reader.calls.lock().unwrap().clone();
        calls.sort();
        assert_eq!(
            calls,
            vec![
                ("aws".to_string(), Some("/work/proj".to_string())),
                ("missing".to_string(), Some("/work/proj".to_string())),
            ]
        );
    }

    /// A plain provider name in a `data` line reads what `comb.<p>` reads:
    /// the stored value, through the same one read per provider; a name
    /// nothing stores is absent, so `or` fires on it.
    #[test]
    fn a_plain_name_reads_what_comb_reads() {
        let mut answer = HashMap::new();
        answer.insert(
            "aws".to_string(),
            HashMap::from([("region".to_string(), s("eu-1"))]),
        );
        let reader = Arc::new(FakeReader {
            answer,
            ..Default::default()
        });
        let src = build(
            spec(
                None,
                "{{ aws.region ~ '/' ~ comb.aws.region ~ '/' ~ aws['region'] ~ '/' ~ \
                 (missing.x or 'none') }}",
                fields(&[("r", "{{ data }}")]),
            ),
            reader.clone(),
        );
        let got = src.execute(Some("/work/proj")).unwrap().fields;
        assert_eq!(got.get("r"), Some(&s("eu-1/eu-1/eu-1/none")));
        let mut calls = reader.calls.lock().unwrap().clone();
        calls.sort();
        assert_eq!(
            calls,
            vec![
                ("aws".to_string(), Some("/work/proj".to_string())),
                ("missing".to_string(), Some("/work/proj".to_string())),
            ]
        );
    }

    /// `result.*` lines can read other providers via `comb.<p>`, sharing the
    /// same one-read-per-provider `LazyComb` as `data`.
    #[test]
    fn result_lines_read_comb() {
        let mut answer = HashMap::new();
        answer.insert(
            "git".to_string(),
            HashMap::from([("branch".to_string(), s("main"))]),
        );
        let reader = Arc::new(FakeReader {
            answer,
            ..Default::default()
        });
        let src = build(
            spec(
                None,
                "{{ {'name': 'shop'} }}",
                fields(&[
                    ("via_comb", "{{ data.name ~ '@' ~ comb.git.branch }}"),
                    (
                        "conditional",
                        "{{ data.name if comb.git.branch == 'main' else 'other' }}",
                    ),
                    ("fallback", "{{ comb.missing.x or 'none' }}"),
                ]),
            ),
            reader.clone(),
        );
        let got = src.execute(Some("/work/proj")).unwrap().fields;
        assert_eq!(got.get("via_comb"), Some(&s("shop@main")));
        assert_eq!(got.get("conditional"), Some(&s("shop")));
        assert_eq!(got.get("fallback"), Some(&s("none")));
        let mut calls = reader.calls.lock().unwrap().clone();
        calls.sort();
        assert_eq!(
            calls,
            vec![
                ("git".to_string(), Some("/work/proj".to_string())),
                ("missing".to_string(), Some("/work/proj".to_string())),
            ]
        );
    }

    #[test]
    fn a_comb_read_error_fails_the_data_render() {
        struct Failing;
        impl DaemonRead for Failing {
            fn ran_calling(
                &self,
                _: &str,
                _: &str,
                _: Option<&str>,
                _: crate::provider::registry::CalleeMap,
            ) {
            }
            fn call(&self, _: &str, _: &str, _: Option<&str>) -> Result<Option<Json>, String> {
                Ok(None)
            }
            fn read(
                &self,
                _provider: &str,
                _dir: Option<&str>,
            ) -> Result<Option<HashMap<String, Value>>, String> {
                Err("q.s: root: boom".into())
            }
        }
        let src = build(
            spec(None, "{{ comb.q.x }}", fields(&[("r", "{{ data }}")])),
            Arc::new(Failing),
        );
        assert_eq!(
            src.execute(Some("/work")).unwrap_err(),
            "demo.s: data: comb.q: q.s: root: boom"
        );
    }

    #[test]
    fn the_prototype_name_is_in_every_line() {
        let src = source(spec(
            Some("{{ '/r' if _.name == 's' else '' }}"),
            "{{ _.name }}",
            fields(&[("n", "{{ data ~ _.name }}")]),
        ));
        assert_eq!(src.root("/tmp"), Ok(Some("/r".into())));
        assert_eq!(text(&src.execute(None).unwrap().fields, "n"), "ss");
    }

    #[test]
    fn a_line_may_only_name_what_its_stage_sees() {
        let cases: [(ConfigSourceSpec, &str, &str); 5] = [
            (
                spec(Some("{{ comb.x }}"), "x", fields(&[("a", "1")])),
                "root:",
                "comb",
            ),
            (
                spec(None, "x", fields(&[("a", "{{ sources.other() }}")])),
                "result.a:",
                "sources",
            ),
            (
                spec(Some("{{ daemon.x }}"), "x", fields(&[("a", "1")])),
                "root:",
                "daemon",
            ),
            (
                spec(None, "x", fields(&[("a", "{{ env.X }}")])),
                "result.a:",
                "env",
            ),
            (
                spec(None, "x", fields(&[("a", "{{ dta.x }}")])),
                "result.a:",
                "dta",
            ),
        ];
        for (sp, stage, name) in cases {
            let err = new_err(sp);
            assert!(
                err.starts_with(&format!("[daemon.providers.demo.sources.s] {stage} "))
                    && err.contains(name),
                "{err}"
            );
        }
    }

    /// `comb['<p>']` and a computed `comb[name]` read the provider they name,
    /// lazily, as `comb.<p>` does: stored records at the directory, once per
    /// render.
    #[test]
    fn comb_takes_a_subscript_and_reads_the_provider_it_names() {
        let reader = Arc::new(FakeReader {
            answer: HashMap::from([
                (
                    "aws".to_string(),
                    HashMap::from([("region".to_string(), s("eu-1"))]),
                ),
                (
                    "git:template".to_string(),
                    HashMap::from([("branch".to_string(), s("{{ x }}"))]),
                ),
            ]),
            ..FakeReader::default()
        });
        let src = build(
            spec(
                None,
                "{{ comb['aws'].region ~ '/' ~ comb[['a', 'ws'] | join].region ~ '/' ~ \
                 comb['git:template'].branch ~ '/' ~ (comb['nope'] or 'none') }}",
                fields(&[("r", "{{ data }}")]),
            ),
            reader.clone(),
        );
        let got = src.execute(Some("/work/proj")).unwrap().fields;
        assert_eq!(got.get("r"), Some(&s("eu-1/eu-1/{{ x }}/none")));
        let mut calls = reader.calls.lock().unwrap().clone();
        calls.sort();
        assert_eq!(
            calls,
            vec![
                ("aws".to_string(), Some("/work/proj".to_string())),
                ("git:template".to_string(), Some("/work/proj".to_string())),
                ("nope".to_string(), Some("/work/proj".to_string())),
            ],
            "each provider is read once, however it is named"
        );
    }

    #[test]
    fn a_lazy_comb_read_error_fails_the_data_render() {
        struct Failing;
        impl DaemonRead for Failing {
            fn ran_calling(
                &self,
                _: &str,
                _: &str,
                _: Option<&str>,
                _: crate::provider::registry::CalleeMap,
            ) {
            }
            fn call(&self, _: &str, _: &str, _: Option<&str>) -> Result<Option<Json>, String> {
                Ok(None)
            }
            fn read(
                &self,
                _provider: &str,
                _dir: Option<&str>,
            ) -> Result<Option<HashMap<String, Value>>, String> {
                Err("q.s: root: boom".into())
            }
        }
        let src = build(
            spec(
                None,
                "{{ comb['q'].x or 'fallback' }}",
                fields(&[("r", "{{ data }}")]),
            ),
            Arc::new(Failing),
        );
        assert_eq!(
            src.execute(Some("/work")).unwrap_err(),
            "demo.s: data: comb.q: q.s: root: boom"
        );
    }

    #[test]
    fn comb_is_read_as_comb_provider_field() {
        let src = source(spec(
            None,
            "{{ comb.aws['region'] }}",
            fields(&[("a", "{{ data }}")]),
        ));
        assert_eq!(src.comb_providers, vec!["aws".to_string()]);
    }

    #[test]
    fn a_line_that_does_not_compile_is_a_load_error_naming_its_stage() {
        for (sp, stage) in [
            (spec(Some("{{ "), "x", fields(&[("a", "1")])), "root"),
            (spec(None, "{{ ", fields(&[("a", "1")])), "data"),
            (spec(None, "x", fields(&[("a", "{{ ")])), "result.a"),
            (spec(None, "x", ResultSpec::Whole("{{ ".into())), "result"),
        ] {
            let err = new_err(sp);
            assert!(
                err.starts_with(&format!("[daemon.providers.demo.sources.s] {stage}: ")),
                "{err}"
            );
        }
    }

    /// A macro defined and called within one line runs on the daemon too;
    /// importing a library is the client's alone, and a load error here.
    #[test]
    fn a_data_line_may_define_and_call_a_macro() {
        let src = source(spec(
            None,
            "{% macro twice(x) %}{{ x * 2 }}{{ caller() if caller }}{% endmacro %}\
             {% call twice(20) %}!{% endcall %}+{{ twice(21) }}",
            fields(&[(
                "out",
                "{% macro tag(x) %}<{{ x }}>{% endmacro %}{{ tag(data) }}",
            )]),
        ));
        let got = src.execute(None).unwrap().fields;
        assert_eq!(got.get("out"), Some(&s("<40!+42>")));

        for (sp, stage) in [
            (
                spec(
                    None,
                    "{% import 'p:macro.x' as x %}{{ x.m() }}",
                    fields(&[("a", "1")]),
                ),
                "data",
            ),
            (
                spec(
                    None,
                    "x",
                    fields(&[("a", "{% from 'p:macro.x' import m %}{{ m() }}")]),
                ),
                "result.a",
            ),
        ] {
            assert_eq!(
                new_err(sp),
                format!(
                    "[daemon.providers.demo.sources.s] {stage}: macros are client templates: a \
                     Source's line cannot import"
                )
            );
        }
    }

    /// A `data` line of statements and one `{{ }}` keeps the expression's
    /// type, so a list built in a loop is a list, with no JSON round trip.
    #[test]
    fn a_data_line_of_statements_returns_a_list() {
        let src = source(spec(
            None,
            "{%- set ns = namespace(out=[]) -%}\n\
             {%- for x in [1, 2] -%}{%- set ns.out = ns.out + [x * 10] -%}{%- endfor -%}\n\
             {{- ns.out -}}",
            fields(&[("n", "{{ data | length }}"), ("first", "{{ data[0] }}")]),
        ));
        let got = src.execute(None).unwrap().fields;
        assert_eq!(got.get("n"), Some(&Value::Int(2)));
        assert_eq!(got.get("first"), Some(&Value::Int(10)));
    }

    #[test]
    fn result_fields_are_validated_at_load() {
        let err = new_err(spec(None, "x", ResultSpec::Fields(vec![])));
        assert!(err.contains("no fields"), "{err}");
        for bad in ["", "<node>"] {
            let err = new_err(spec(None, "x", fields(&[(bad, "1")])));
            assert!(
                err.starts_with("[daemon.providers.demo.sources.s] result: "),
                "{bad}: {err}"
            );
        }
        // A name holding a `.` is one field, read as `['a.b']`.
        source(spec(None, "x", fields(&[("a.b", "1")])));
    }

    #[test]
    fn a_failed_execute_does_not_log_values() {
        // The kind is named, never the value (a url() body can carry tokens).
        let src = source(spec(
            None,
            "{{ 'secret-token' }}",
            ResultSpec::Whole("{{ data }}".into()),
        ));
        let err = src.run(None).unwrap_err();
        assert!(!err.contains("secret-token"), "{err}");
        assert!(err.starts_with("demo.s: result: "), "{err}");
    }

    #[test]
    fn sources_call_reads_a_siblings_record() {
        let reader = Arc::new(FakeReader {
            records: HashMap::from([
                (("demo".into(), "other".into()), serde_json::json!({"x": 4})),
                (("zed".into(), "t".into()), serde_json::json!({"y": 5})),
            ]),
            ..Default::default()
        });
        let src = build(
            spec(
                None,
                "{{ sources.other().x + daemon.providers.zed.sources.t().y }}",
                fields(&[("out", "{{ data }}")]),
            ),
            reader.clone(),
        );
        let got = src.execute(Some("/w")).unwrap().fields;
        assert_eq!(got.get("out"), Some(&Value::Int(9)));
        assert_eq!(
            *reader.called.lock().unwrap(),
            vec![
                (
                    "demo".to_string(),
                    "other".to_string(),
                    Some("/w".to_string())
                ),
                ("zed".to_string(), "t".to_string(), Some("/w".to_string())),
            ],
            "each call asks for the Source at the directory this one runs for"
        );
    }

    #[test]
    fn a_source_calling_itself_is_a_load_error() {
        for line in [
            "{{ sources.s().x }}",
            "{{ daemon.providers.demo.sources.s().x }}",
        ] {
            let err = new_err(spec(None, line, fields(&[("a", "{{ data }}")])));
            assert_eq!(
                err, "[daemon.providers.demo.sources.s] data: demo.s cannot call itself",
                "{line}"
            );
        }
        // Another provider's Source of the same name is not itself.
        source(spec(
            None,
            "{{ daemon.providers.other.sources.s() }}",
            fields(&[("a", "{{ data }}")]),
        ));
    }

    #[test]
    fn a_source_is_called_the_one_way() {
        for line in ["{{ sources }}", "{{ sources['b'] }}", "{{ daemon }}"] {
            let err = new_err(spec(None, line, fields(&[("a", "{{ data }}")])));
            assert!(
                err.starts_with("[daemon.providers.demo.sources.s] data: "),
                "{line}: {err}"
            );
        }
    }
}

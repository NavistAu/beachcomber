//! A provider's own lines: `template`, `result` and `return`.
//!
//! `[daemon.providers.<p>]` takes the three as jinja lines, and an absent one
//! comes whole from `[daemon.providers._]`, the abstract provider
//! `defaults/00-comb.toml` writes.
//!
//! - `template` is read when the facets are seeded, once per configuration
//!   layer, over that layer's `[client]` tree. What it gives is the provider's
//!   `<p>:template` records.
//! - `result` is read when the provider's records are read, once per directory
//!   layer, over the provider's own Sources (`sources`). What it gives is that
//!   layer's Source records.
//! - `return` is read when a `get` is answered, once, over the data read
//!   (`result`) and the `template` facet at the requested path. What it gives
//!   is what the provider answers; the facets it attaches with
//!   `facet(name, obj)` ride beside the data, and only `template` is consumed.
//!
//! `result` and `return` may also call another provider's Source,
//! `daemon.providers.<p>.sources.<s>()`. The lines render without IO, so the
//! call is answered from what is stored; the read that renders them first
//! warms what they call.
//!
//! `| super` pipes a value into the line one step up the chain, and is
//! meaningful on `return` alone: a `template` or `result` line is the whole
//! value, and takes nothing piped in.
//!
//! The abstract provider is read like any other table: from the configuration
//! as composed, the managed `defaults/` layer included. A configuration with
//! no such layer has no `template` and no `return` line, so no `:template`
//! facet is seeded or attached; its `result` is the one line the code
//! supplies, `{{ _.merge(sources) }}` ([`DEFAULT_RESULT`]).
//!
//! The shipped lines are what nearly every read runs, so the renderer is
//! skipped for them: a `result` that is the default merge is the per-Source
//! merge done natively, and a `return` that is the identity (with or without
//! the `template` facet) hands the data on as it is. Both are the same answer
//! the lines would give.
//!
//! Schedule decorators (`poll`, `watch`, ...) belong to a Source's `return`; on
//! a provider's line they are a load error. So are `exec`, `read`, `lup`, `url`
//! and `plugin`: these lines run on a read, which does no IO.

use crate::cache::{
    Cache, Layers, MergedRead, Origin, RecordFreshness, merge_layer, merge_read, note_records,
    walk_leaves,
};
use crate::engine::{CallFn, Calls, FACET_SINK, FacetSink, facet_name_error, provider_engine_env};
use crate::provider::Value;
use crate::provider::registry::ProviderRegistry;
use crate::provider::source_call::source_call;
use crate::provider::source_call::{CallOutcome, Called, CalledRecord, called_in};
use crate::shape::decorators::named_decorators;
use crate::shape::prototype::{Kind, Link, chain, super_chain};
use dashmap::DashSet;
use libbeachcomber::engine::with_ctx;
use libbeachcomber::eval::{
    Known, Line, Probe, Use, evaluate, lint, single_tag_expression, undeclared_names, used_names,
};
use libbeachcomber::library::{Surface, first_refused};
use minijinja::Environment;
use minijinja::value::{Serde, Value as MjValue};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::time::Instant;

/// The `data` of a provider whose chain has no line: the merge of its Sources.
pub const DEFAULT_DATA: &str = "{{ _.merge(sources) }}";

/// The `result` of a provider whose chain has no line: the merge of `data` and
/// any provider-level `result.<field>` entries.
pub const DEFAULT_RESULT: &str = "{{ _.merge(data, result) }}";

/// The shipped abstract provider's `template` line (`defaults/00-comb.toml`):
/// the layer's own `[client.providers.<p>.template]`. Read natively where it
/// is a provider's whole chain ([`ProviderLines::template_tree`]).
pub const SHIPPED_TEMPLATE: &str = "{{ client.providers[_.name].template }}";

/// The `result` of a provider with `enabled = false`: it produces nothing.
pub const DISABLED_RESULT: &str = "{{ {} }}";

/// The `return` of a provider with `enabled = false`: the data as it is, and
/// no `template` facet beside it, so no template half rides along on a `get`.
/// (The `<p>:template` facet is still seeded and readable by its own name.)
pub const DISABLED_RETURN: &str = "{{ result }}";

/// Whether `providers` (a composed `[daemon.providers]`) switch `name` off. On
/// `_` it is a file error, so no prototype holds one.
pub fn is_disabled_in(providers: &toml::Table, name: &str) -> bool {
    name != "_"
        && providers
            .get(name)
            .and_then(|p| p.get("enabled"))
            .and_then(toml::Value::as_bool)
            == Some(false)
}

/// `name`'s `enabled.template` among `providers`, if it has one: a check
/// that switches it off and on. Never on `_` (a file error).
pub fn gate_in<'t>(providers: &'t toml::Table, name: &str) -> Option<&'t str> {
    (name != "_")
        .then(|| {
            providers
                .get(name)?
                .get("enabled")?
                .get("template")?
                .as_str()
        })
        .flatten()
}

/// How many distinct render failures are remembered, so each is logged once. A
/// name no `[daemon.providers.<p>]` table owns can fail too, and the set must
/// not grow with the names a client asks for.
const MAX_LOGGED: usize = 256;

/// A line of a provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Template,
    Data,
    Result,
    Return,
}

impl Key {
    /// The four keys, in the order a file lists them.
    pub const ALL: [Key; 4] = [Key::Template, Key::Data, Key::Result, Key::Return];

    /// The key as the file spells it.
    pub fn name(self) -> &'static str {
        match self {
            Key::Template => "template",
            Key::Data => "data",
            Key::Result => "result",
            Key::Return => "return",
        }
    }

    fn index(self) -> usize {
        match self {
            Key::Template => 0,
            Key::Data => 1,
            Key::Result => 2,
            Key::Return => 3,
        }
    }

    /// What kind of line it is, for the names it sees ([`Line::sees`]).
    fn line(self) -> Line {
        match self {
            Key::Template => Line::ProviderTemplate,
            Key::Data => Line::ProviderData,
            Key::Result => Line::ProviderResult,
            Key::Return => Line::ProviderReturn,
        }
    }
}

/// What a provider's `return` does, told from its effective line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReturnKind {
    /// The data as read, and no facet. No line, and `{{ result }}`.
    #[default]
    Identity,
    /// The data as read, with the `template` facet beside it: the shipped line.
    IdentityWithTemplate,
    /// Any other line: rendered once per `get`.
    Line,
}

/// One line of a chain, and the table that wrote it.
#[derive(Debug, Clone)]
struct Level {
    path: String,
    line: String,
}

/// The lines a provider's `template`, `data`, `result` and `return` resolve to,
/// nearest first: its own, then the abstract provider's.
#[derive(Debug, Default)]
pub struct Chains {
    levels: [Vec<Level>; 4],
    /// What the renderer is handed per key: the effective line.
    lines: [Arc<Vec<String>>; 4],
    /// Per-field `result.<field>` lines when a provider sets `result` as a table.
    result_fields: Vec<(String, String)>,
    result_fields_path: String,
    return_kind: ReturnKind,
    data_default: bool,
    result_default: bool,
    /// `enabled = false`: `result` is the empty one, `return` carries no
    /// template, and no Source is selected, called or run.
    disabled: bool,
    /// Whether the `return` line reads `result` / `template`.
    return_reads_result: bool,
    return_reads_template: bool,
    /// The other providers' Sources the `data`, `result`, and `return` lines call,
    /// as `(provider, source)`, each once: together, and by stage.
    calls: Vec<(String, String)>,
    /// Whether `calls` is not empty: the one flag a read of a provider that
    /// calls nothing looks at.
    has_calls: bool,
    result_calls: Vec<(String, String)>,
    return_calls: Vec<(String, String)>,
}

impl Chains {
    fn of(&self, key: Key) -> &[Level] {
        &self.levels[key.index()]
    }

    /// The text of `key`'s effective line (its nearest), if any applies.
    pub fn effective(&self, key: Key) -> Option<&str> {
        self.of(key).first().map(|l| l.line.as_str())
    }

    /// Whether `result` is the default merge of the provider's Sources.
    pub fn result_is_default(&self) -> bool {
        self.result_default
    }

    pub fn return_kind(&self) -> ReturnKind {
        self.return_kind
    }

    /// Whether the provider is switched off (`enabled = false`): its `result`
    /// is [`DISABLED_RESULT`], its `return` [`DISABLED_RETURN`], and no Source
    /// of it is selected, called or run.
    pub fn is_disabled(&self) -> bool {
        self.disabled
    }

    /// Whether a read of the provider is the Sources' records as they are
    /// stored: the default `result` and an identity `return`. Then a field is
    /// owned by the Source that declares it; otherwise a line decides what
    /// exists, and any Source may be behind any field.
    pub fn reads_by_default(&self) -> bool {
        self.result_default && self.return_kind != ReturnKind::Line
    }

    /// Isolated chains for the built-in `_` self-data provider: never inherits
    /// user `[daemon.providers._]` prototype `result`/`return`/`template` lines,
    /// while still attaching `_:template` natively on read.
    fn builtin_self() -> Self {
        Self {
            levels: Default::default(),
            lines: Default::default(),
            result_fields: Vec::new(),
            result_fields_path: String::new(),
            return_kind: ReturnKind::IdentityWithTemplate,
            data_default: true,
            result_default: true,
            disabled: false,
            return_reads_result: true,
            return_reads_template: true,
            calls: Vec::new(),
            has_calls: false,
            result_calls: Vec::new(),
            return_calls: Vec::new(),
        }
    }
}

fn links<'t>(providers: &'t toml::Table, name: &str) -> Vec<Link<'t>> {
    if name == "_" {
        return providers
            .get("_")
            .and_then(toml::Value::as_table)
            .map(|table| Link {
                path: "[daemon.providers._]".into(),
                table,
            })
            .into_iter()
            .collect();
    }
    chain(providers, Kind::Provider, name, "")
}

/// Whether `name`'s own table (not the abstract provider's) says anything its
/// chains read: a line, or `enabled = false`. One that says neither resolves to
/// the abstract provider's chains, line for line.
fn has_own_lines(providers: &toml::Table, name: &str) -> bool {
    name != "_"
        && (is_disabled_in(providers, name)
            || providers
                .get(name)
                .and_then(toml::Value::as_table)
                .is_some_and(|table| Key::ALL.iter().any(|key| table.contains_key(key.name()))))
}

/// The chains of `name` among `providers` (a composed `[daemon.providers]`). A
/// line of the wrong type is the file check's error, and is not in a chain.
/// `disabled` says whether it is switched off: by `enabled = false`, or by its
/// `enabled.template`.
fn chains(probe: &Probe<'_>, providers: &toml::Table, name: &str, disabled: bool) -> Chains {
    let links = links(providers, name);
    let mut result_fields = Vec::new();
    let mut result_fields_path = String::new();
    if !disabled
        && let Some(first_link) = links.first()
        && let Some(toml::Value::Table(tbl)) = first_link.table.get("result")
    {
        result_fields_path = first_link.path.clone();
        for (field, val) in tbl {
            if let Some(s) = val.as_str() {
                result_fields.push((field.clone(), s.to_string()));
            }
        }
    }
    let levels = |key: Key| -> Vec<Level> {
        let mut found: Vec<Level> = super_chain(&links, key.name())
            .into_iter()
            .filter_map(|(at, value)| {
                Some(Level {
                    path: links[at].path.clone(),
                    line: value.as_str()?.to_string(),
                })
            })
            .collect();
        if disabled && matches!(key, Key::Result | Key::Return) {
            // The switch is the nearest `result` and `return`: any other is
            // not read.
            let line = if key == Key::Result {
                DISABLED_RESULT
            } else {
                DISABLED_RETURN
            };
            found.insert(
                0,
                Level {
                    path: links[0].path.clone(),
                    line: line.into(),
                },
            );
        }
        if found.is_empty() && key == Key::Data {
            found.push(Level {
                path: "(built in)".into(),
                line: DEFAULT_DATA.into(),
            });
        }
        if found.is_empty() && key == Key::Result {
            found.push(Level {
                path: "(built in)".into(),
                line: DEFAULT_RESULT.into(),
            });
        }
        found
    };
    let levels = [
        levels(Key::Template),
        levels(Key::Data),
        levels(Key::Result),
        levels(Key::Return),
    ];
    let lines_of = |key: Key| -> Arc<Vec<String>> {
        Arc::new(
            levels[key.index()]
                .iter()
                .map(|l| l.line.clone())
                .take(1)
                .collect(),
        )
    };
    let lines = [
        lines_of(Key::Template),
        lines_of(Key::Data),
        lines_of(Key::Result),
        lines_of(Key::Return),
    ];
    let reads: BTreeSet<String> = lines[Key::Return.index()]
        .iter()
        .filter_map(|line| undeclared_names(probe, line, false).ok())
        .flatten()
        .collect();
    let calls_in_lines = |src_lines: &[&str]| -> Vec<(String, String)> {
        let found: BTreeSet<(String, String)> = src_lines
            .iter()
            .flat_map(|line| called_in(probe, line).unwrap_or_default())
            .filter_map(|called| match called {
                Called::Of(provider, source) => Some((provider, source)),
                Called::Sibling(_) => None,
            })
            .collect();
        found.into_iter().collect()
    };
    let result_src: Vec<&str> = lines[Key::Data.index()]
        .iter()
        .chain(lines[Key::Result.index()].iter())
        .chain(result_fields.iter().map(|(_, l)| l))
        .map(String::as_str)
        .collect();
    let return_src: Vec<&str> = lines[Key::Return.index()]
        .iter()
        .map(String::as_str)
        .collect();
    let result_calls = calls_in_lines(&result_src);
    let return_calls = calls_in_lines(&return_src);
    let calls: Vec<(String, String)> = result_calls
        .iter()
        .chain(&return_calls)
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let return_kind = match lines[Key::Return.index()].first() {
        None => ReturnKind::Identity,
        Some(line) => return_kind_of(line),
    };
    let data_default = !disabled
        && lines[Key::Data.index()]
            .first()
            .is_some_and(|l| is_default_data(l));
    let result_default = !disabled
        && data_default
        && result_fields.is_empty()
        && lines[Key::Result.index()]
            .first()
            .is_some_and(|l| is_default_result(l));
    Chains {
        levels,
        lines,
        result_fields,
        result_fields_path,
        return_kind,
        data_default,
        result_default,
        disabled,
        return_reads_result: reads.contains("result"),
        return_reads_template: reads.contains("template"),
        has_calls: !calls.is_empty(),
        calls,
        result_calls,
        return_calls,
    }
}

/// `line` with its whitespace gone and its quotes made single: what two
/// spellings of the same short line have in common.
fn squeezed(line: &str) -> String {
    line.chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| if c == '"' { '\'' } else { c })
        .collect()
}

/// Whether `line` is the default `data`: `{{ _.merge(sources) }}`.
pub fn is_default_data(line: &str) -> bool {
    single_tag_expression(line).is_some_and(|expr| squeezed(expr) == "_.merge(sources)")
}

/// Whether `line` is the default `result`: `{{ _.merge(data, result) }}` (or
/// the legacy `{{ _.merge(sources) }}`).
pub fn is_default_result(line: &str) -> bool {
    single_tag_expression(line).is_some_and(|expr| {
        matches!(
            squeezed(expr).as_str(),
            "_.merge(data,result)" | "_.merge(sources)"
        )
    })
}

/// The two `return` lines that hand the data on as it is (the second also
/// attaching the `template` facet), told by text for the reason
/// [`is_default_result`] is.
fn return_kind_of(line: &str) -> ReturnKind {
    let Some(expr) = single_tag_expression(line) else {
        return ReturnKind::Line;
    };
    match squeezed(expr).as_str() {
        "result" => ReturnKind::Identity,
        "result|facet('template',template)" => ReturnKind::IdentityWithTemplate,
        _ => ReturnKind::Line,
    }
}

/// What a line gave, and the facets it attached on the way.
#[derive(Debug, Default)]
pub struct Evaluated {
    /// `None`: the line gave none (or an undefined).
    pub value: Option<MjValue>,
    /// `facet(name, obj)` calls in order; the last of a name is its value.
    pub facets: Vec<(String, serde_json::Value)>,
}

/// One of a provider's Sources as a read found it.
pub struct Bound<'a> {
    pub name: &'a str,
    /// The Source's stored map at the entry being read, with its freshness;
    /// `None` when the read did not visit its instance or it holds nothing.
    pub held: Option<(&'a HashMap<String, Value>, RecordFreshness)>,
}

/// What `return` gave: the data the provider answers, and the `template` facet
/// beside it.
#[derive(Debug)]
pub struct Returned {
    pub read: Option<MergedRead>,
    pub template: Option<HashMap<String, Value>>,
}

/// A provider's compiled lines, for one composed configuration. The chains are
/// resolved once per provider whose table sets a line or switches it off;
/// every other name, a table that sets neither included, shares the abstract
/// provider's, resolved once.
pub struct ProviderLines {
    /// The engine the lines render in, which they are read in at load too.
    probe: Arc<Probe<'static>>,
    own: HashMap<String, Arc<Chains>>,
    /// The chains of each provider with an `enabled.template`, switched off:
    /// what it reads while [`Self::off`] names it.
    gated_off: HashMap<String, Arc<Chains>>,
    /// The gated providers whose check last rendered false, and the Sources
    /// switched off (`p.s`: by `enabled = false`, or a check).
    off: std::collections::HashSet<String>,
    shared: Arc<Chains>,
    /// Isolated chains for the built-in `_` self-data provider.
    builtin_self: Arc<Chains>,
    /// Whether any provider's lines call a Source: when none does, a read looks
    /// no further.
    any_calls: bool,
    /// Whether any provider is switched off: when none is, a read looks no
    /// further.
    any_disabled: bool,
    logged: DashSet<String>,
    /// Whether the log said that it stopped remembering failures.
    suppressed: AtomicBool,
}

impl ProviderLines {
    /// The lines `providers` (a composed `[daemon.providers]`) say. Every line
    /// of every table, `_`'s included, is checked here: a schedule decorator,
    /// a call that does IO, a `| super` where it means nothing, a name the line
    /// may not read, or text that does not compile is a load error.
    pub fn new(providers: &toml::Table) -> Result<Self, Vec<String>> {
        let env = provider_engine_env();
        let probe = Probe::new(env);
        let own: HashMap<String, Arc<Chains>> = providers
            .keys()
            .filter(|name| has_own_lines(providers, name))
            .map(|name| {
                let disabled = is_disabled_in(providers, name);
                (
                    name.clone(),
                    Arc::new(chains(&probe, providers, name, disabled)),
                )
            })
            .collect();
        let gated_off = providers
            .keys()
            .filter(|name| gate_in(providers, name).is_some())
            .map(|name| {
                (
                    name.clone(),
                    Arc::new(chains(&probe, providers, name, true)),
                )
            })
            .collect();
        let shared = Arc::new(chains(&probe, providers, "_", false));
        let builtin_self = Arc::new(Chains::builtin_self());
        let any_calls = shared.has_calls || own.values().any(|c| c.has_calls);
        let any_disabled = own.values().any(|c| c.disabled);
        let lines = Self {
            probe: Arc::new(probe),
            own,
            gated_off,
            off: Default::default(),
            shared,
            builtin_self,
            any_calls,
            any_disabled,
            logged: DashSet::new(),
            suppressed: AtomicBool::new(false),
        };
        let errors = lines.lint();
        if errors.is_empty() {
            Ok(lines)
        } else {
            Err(errors)
        }
    }

    fn lint(&self) -> Vec<String> {
        let mut errors = BTreeSet::new();
        let mut check_line = |path: &str, stage: &str, kind: Line, line: &str| {
            let at = format!("{path} {stage}");
            if let Some(decorator) = named_decorators(line).first() {
                errors.insert(format!(
                    "{at}: {decorator}() is a schedule decorator: it belongs on a \
                     Source's return, not a provider's line"
                ));
                return;
            }
            let used = used_names(line);
            if let Some(item) = first_refused(Surface::Provider, |n| used.contains_key(n)) {
                let name = item.name;
                errors.insert(format!(
                    "{at}: {name} is not available in a provider's line: these lines \
                     run on every read and do no IO"
                ));
                return;
            }
            if used.get("super") == Some(&Use::Filter) {
                errors.insert(format!(
                    "{at}: | super is not available on a provider's line: it belongs on a \
                     Source's return (use data and result.<field> on a provider instead)"
                ));
                return;
            }
            if let Some(message) = literal_facet_names(line)
                .into_iter()
                .find_map(facet_name_error)
            {
                errors.insert(format!("{at}: {message}"));
                return;
            }
            match called_in(&self.probe, line) {
                Err(e) => {
                    errors.insert(format!("{at}: {e}"));
                    return;
                }
                Ok(called) if path == "[daemon.providers._]" => {
                    if let Some(Called::Sibling(source)) =
                        called.iter().find(|c| matches!(c, Called::Sibling(_)))
                    {
                        errors.insert(format!(
                            "{at}: sources.{source}(): the abstract provider applies to \
                             every provider, so it cannot name one of their Sources: use \
                             _.merge(sources)"
                        ));
                        return;
                    }
                }
                Ok(_) => {}
            }
            for finding in lint(&self.probe, line, kind, &Known::default()) {
                errors.insert(format!("{at}: {finding}"));
            }
        };
        for chains in self.own.values().chain(std::iter::once(&self.shared)) {
            for key in Key::ALL {
                for Level { path, line } in chains.of(key) {
                    check_line(path, key.name(), key.line(), line);
                }
            }
            for (field, line) in &chains.result_fields {
                check_line(
                    &chains.result_fields_path,
                    &format!("result.{field}"),
                    Line::ProviderResult,
                    line,
                );
            }
        }
        errors.into_iter().collect()
    }

    /// Every Source a `data`, `result`, `result.<field>`, or `return` line calls.
    pub fn calls(&self) -> Vec<(String, Option<String>, Called)> {
        let mut found = BTreeSet::new();
        let owned = self.own.iter().map(|(n, c)| (Some(n.as_str()), c));
        for (name, chains) in owned.chain(std::iter::once((None, &self.shared))) {
            for key in [Key::Data, Key::Result, Key::Return] {
                for Level { path, line } in chains.of(key) {
                    let owner = name
                        .filter(|n| *n != "_" && *path == format!("[daemon.providers.{n}]"))
                        .map(str::to_string);
                    for called in called_in(&self.probe, line).unwrap_or_default() {
                        found.insert((format!("{path} {}", key.name()), owner.clone(), called));
                    }
                }
            }
            for (field, line) in &chains.result_fields {
                let owner = name
                    .filter(|n| {
                        *n != "_" && chains.result_fields_path == format!("[daemon.providers.{n}]")
                    })
                    .map(str::to_string);
                for called in called_in(&self.probe, line).unwrap_or_default() {
                    found.insert((
                        format!("{} result.{field}", chains.result_fields_path),
                        owner.clone(),
                        called,
                    ));
                }
            }
        }
        found.into_iter().collect()
    }

    /// The other providers' Sources `provider`'s `result` line calls, as
    /// `(provider, source)`.
    pub fn result_calls(&self, provider: &str) -> &[(String, String)] {
        &self.pick(provider).result_calls
    }

    /// Whether `provider`'s `result` or `return` line calls any Source.
    pub fn has_calls(&self, provider: &str) -> bool {
        self.any_calls && self.pick(provider).has_calls
    }

    /// The other providers' Sources `provider`'s `result` and `return` lines
    /// call: what a read brings up to date before the lines render.
    pub fn all_calls(&self, provider: &str) -> &[(String, String)] {
        &self.pick(provider).calls
    }

    /// Whether `provider` is switched off: `enabled = false`, or its
    /// `enabled.template` last rendered false.
    pub fn is_disabled(&self, provider: &str) -> bool {
        (self.any_disabled && self.own.get(provider).is_some_and(|c| c.disabled))
            || self.is_switched_off(provider)
    }

    /// Whether `provider`'s `enabled.template` has switched it off; or, for a
    /// `p.s`, whether the Source is switched off, by `enabled = false` or its
    /// check.
    pub fn is_switched_off(&self, provider: &str) -> bool {
        !self.off.is_empty() && self.off.contains(provider)
    }

    /// Whether `provider`'s Source `source` is switched off. The set is a
    /// handful, so no name is built to look it up.
    pub fn is_source_off(&self, provider: &str, source: &str) -> bool {
        self.off
            .iter()
            .any(|n| n.split_once('.') == Some((provider, source)))
    }

    /// These lines with `provider`, which has an `enabled.template`, switched
    /// off or on; or, for a `p.s`, with that Source switched off or on.
    /// Everything compiled is shared, not rebuilt.
    pub fn switched(&self, provider: &str, off: bool) -> Self {
        let mut set = self.off.clone();
        if off {
            set.insert(provider.to_string());
        } else {
            set.remove(provider);
        }
        Self {
            probe: Arc::clone(&self.probe),
            own: self.own.clone(),
            gated_off: self.gated_off.clone(),
            off: set,
            shared: Arc::clone(&self.shared),
            builtin_self: Arc::clone(&self.builtin_self),
            any_calls: self.any_calls,
            any_disabled: self.any_disabled,
            logged: self.logged.clone(),
            suppressed: AtomicBool::new(self.suppressed.load(Ordering::Relaxed)),
        }
    }

    /// The chains `provider` reads now: isolated built-in for `_`, switched
    /// off, its own, or the abstract provider's.
    fn pick(&self, provider: &str) -> &Arc<Chains> {
        if provider == "_" {
            return &self.builtin_self;
        }
        if self.is_switched_off(provider)
            && let Some(off) = self.gated_off.get(provider)
        {
            return off;
        }
        self.own.get(provider).unwrap_or(&self.shared)
    }

    /// The resolved chains of `provider`: its own when the configuration has a
    /// table for it, the abstract provider's otherwise.
    pub fn chains_for(&self, provider: &str) -> Arc<Chains> {
        self.pick(provider).clone()
    }

    /// Render `provider`'s `key` line against `vars`, plus `_.name`. An absent
    /// line gives none.
    pub fn eval(
        &self,
        provider: &str,
        key: Key,
        vars: Vec<(&'static str, MjValue)>,
    ) -> Result<Evaluated, String> {
        let lines = self.chains_for(provider).lines[key.index()].clone();
        let Some(line) = lines.first() else {
            return Ok(Evaluated::default());
        };
        self.eval_expr(provider, key.name(), line, vars)
    }

    fn eval_expr(
        &self,
        provider: &str,
        stage: &str,
        line: &str,
        vars: Vec<(&'static str, MjValue)>,
    ) -> Result<Evaluated, String> {
        let mut vars: Vec<(String, MjValue)> =
            vars.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        vars.push((
            "_".into(),
            libbeachcomber::library::underscore_with(
                self.probe.env(),
                &[("name", MjValue::from(provider))],
            ),
        ));
        let sink = MjValue::from_object(FacetSink::default());
        let value = render_line(self.probe.env(), line, &vars, &sink)
            .map_err(|e| format!("{provider} {stage}: {e}"))?;
        let facets = sink
            .downcast_object_ref::<FacetSink>()
            .map(FacetSink::take)
            .unwrap_or_default();
        Ok(Evaluated { value, facets })
    }

    /// The `<p>:template` records `provider`'s `template` line gives over one
    /// layer's `[client]` tree, `client`, as the engine reads it (made once
    /// per layer, for every provider): `Ok(None)` when it gives none, an error
    /// when what it gives is not a table of value expressions.
    pub fn template_tree(
        &self,
        provider: &str,
        client: &MjValue,
    ) -> Result<Option<serde_json::Value>, String> {
        // Named by its table, as every configuration error is.
        let at = format!("[daemon.providers.{provider}] template");
        // Every load reads every provider's line over every layer: the
        // shipped one is looked up, not rendered, giving what it would.
        let value = if self.chains_for(provider).lines[Key::Template.index()]
            .iter()
            .map(String::as_str)
            .eq([SHIPPED_TEMPLATE])
        {
            let found = client
                .get_attr("providers")
                .and_then(|p| p.get_item(&MjValue::from(provider)))
                .and_then(|p| p.get_attr("template"))
                .ok()
                .filter(|v| !v.is_undefined() && !v.is_none());
            let Some(value) = found else {
                return Ok(None);
            };
            value
        } else {
            let vars = vec![("client", client.clone())];
            let evaluated = self.eval(provider, Key::Template, vars).map_err(|e| {
                let named = format!("{provider} template: ");
                format!("{at}: {}", e.strip_prefix(&named).unwrap_or(&e))
            })?;
            let Some(value) = evaluated.value else {
                return Ok(None);
            };
            value
        };
        let tree = serde_json::to_value(&value).map_err(|e| e.to_string())?;
        match check_tree(&tree, "") {
            Ok(()) if tree.is_object() => Ok(Some(tree)),
            Ok(()) => Err(format!("{at}: gave a value, not a table")),
            Err(leaf) => Err(format!(
                "{at}: '{leaf}' is not a value expression or a group"
            )),
        }
    }

    /// Note that a line failed to render, logging `message` the first time it
    /// is seen. A message names its provider and key, so this is once per
    /// (provider, key, message): a later, different failure is logged too.
    /// Returns whether this was the first.
    pub fn note_error(&self, message: &str) -> bool {
        if self.logged.len() >= MAX_LOGGED && !self.logged.contains(message) {
            if !self.suppressed.swap(true, Ordering::Relaxed) {
                tracing::error!("further provider-line failures suppressed");
            }
            return false;
        }
        let first = self.logged.insert(message.to_string());
        if first {
            tracing::error!("{message}");
        }
        first
    }

    #[cfg(test)]
    fn suppressed_notice_given(&self) -> bool {
        self.suppressed.load(Ordering::Relaxed)
    }

    /// Merge `provider`'s records at one entry into `out`: its `result` over
    /// the Sources `bound` found there. Returns whether anything merged.
    ///
    /// The default `result` is the old merge, done natively in declaration
    /// order straight into `out`: each Source's leaves keep that Source's
    /// freshness. Any other line is rendered, and each leaf it gives takes the
    /// freshness of the one Source holding that very value there; a leaf no
    /// single Source holds is computed, and is as old as the oldest input
    /// behind it.
    pub fn assemble(
        &self,
        provider: &str,
        at: Option<&str>,
        bound: &[Bound<'_>],
        call: &dyn Fn(&str, &str) -> CallOutcome,
        out: &mut MergedRead,
    ) -> Result<bool, String> {
        let chains = self.chains_for(provider);
        if chains.result_default {
            let mut any = false;
            for (fields, fresh) in bound.iter().filter_map(|b| b.held.as_ref()) {
                merge_layer(&mut out.fields, &mut out.records, fields, fresh, "");
                any = true;
            }
            return Ok(any);
        }
        let calls = bound
            .iter()
            .map(|b| {
                (
                    b.name.to_string(),
                    b.held
                        .as_ref()
                        .and_then(|(fields, _)| serde_json::to_value(fields).ok()),
                )
            })
            .collect();
        let sources = MjValue::from_object(crate::engine::Sources::new(calls));
        let called = self.result_calls(provider);
        let used = Used::default();
        let daemon = (!called.is_empty()).then(|| daemon_of(called, call, &used));

        // 1. Evaluate `data` (default: native merge of Sources).
        let data_val = if chains.data_default {
            let mut merged = serde_json::Map::new();
            for (fields, _) in bound.iter().filter_map(|b| b.held.as_ref()) {
                if let Ok(serde_json::Value::Object(map)) = serde_json::to_value(fields) {
                    for (k, v) in map {
                        merged.insert(k, v);
                    }
                }
            }
            MjValue::from(Serde(&merged))
        } else {
            let mut data_vars = vec![("sources", sources.clone())];
            if let Some(d) = &daemon {
                data_vars.push(("daemon", d.clone()));
            }
            self.eval(provider, Key::Data, data_vars)?
                .value
                .unwrap_or_else(|| MjValue::from(()))
        };

        // 2. Evaluate any provider-level `result.<field>` entries against `data`.
        let mut field_map = serde_json::Map::new();
        for (field, line) in &chains.result_fields {
            let mut field_vars = vec![("data", data_val.clone()), ("sources", sources.clone())];
            if let Some(d) = &daemon {
                field_vars.push(("daemon", d.clone()));
            }
            let evaluated =
                self.eval_expr(provider, &format!("result.{field}"), line, field_vars)?;
            if let Some(v) = evaluated.value
                && let Ok(json_v) = serde_json::to_value(&v)
                && !json_v.is_null()
            {
                field_map.insert(field.clone(), json_v);
            }
        }
        let result_fields_val = if field_map.is_empty() {
            MjValue::from(())
        } else {
            MjValue::from(Serde(&field_map))
        };

        // 3. Evaluate `result` (default: `_.merge(data, result)`).
        let mut vars = vec![
            ("data", data_val),
            ("result", result_fields_val),
            ("sources", sources),
        ];
        if let Some(d) = daemon {
            vars.push(("daemon", d));
        }
        let evaluated = self.eval(provider, Key::Result, vars)?;
        let Some(value) = evaluated.value else {
            return Ok(false);
        };
        let Some(Value::Object(fields)) = serde_json::to_value(&value)
            .ok()
            .as_ref()
            .and_then(Value::from_json)
        else {
            return Err(format!(
                "{provider} result: a provider's result is a map of fields"
            ));
        };
        if fields.is_empty() {
            return Ok(false);
        }
        let mut inputs: Vec<Input> = bound
            .iter()
            .filter_map(|b| {
                let (held, fresh) = b.held.as_ref()?;
                let mut records = HashMap::new();
                for (k, v) in *held {
                    note_records(&mut records, k, v, fresh);
                }
                Some(Input::new(held, records))
            })
            .collect();
        inputs.extend(used.inputs());
        let records = attribute(&fields, &inputs, at, "result");
        merge_read(&mut out.fields, &mut out.records, &fields, &records, "");
        Ok(true)
    }

    /// What `provider` answers: its `return` over `result`, the data its
    /// records gave, and the `template` facet (read only when the line reads
    /// it). The identity lines are not rendered.
    pub fn returned(
        &self,
        provider: &str,
        result: Option<MergedRead>,
        template: impl FnOnce() -> Option<HashMap<String, Value>>,
        call: &dyn Fn(&str, &str) -> CallOutcome,
    ) -> Returned {
        let chains = self.chains_for(provider);
        match chains.return_kind {
            ReturnKind::Identity => {
                return Returned {
                    read: result,
                    template: None,
                };
            }
            ReturnKind::IdentityWithTemplate => {
                return Returned {
                    read: result,
                    template: template(),
                };
            }
            ReturnKind::Line => {}
        }
        let as_value = |fields: Option<&HashMap<String, Value>>| {
            fields.map_or_else(|| MjValue::from(()), |v| MjValue::from(Serde(v)))
        };
        let mut vars = Vec::new();
        if chains.return_reads_result {
            vars.push(("result", as_value(result.as_ref().map(|r| &r.fields))));
        }
        if chains.return_reads_template {
            vars.push(("template", as_value(template().as_ref())));
        }
        let used = Used::default();
        if !chains.return_calls.is_empty() {
            vars.push(("daemon", daemon_of(&chains.return_calls, call, &used)));
        }
        let prepared = self.eval(provider, Key::Return, vars);
        let evaluated = match prepared {
            Ok(evaluated) => evaluated,
            Err(message) => {
                self.note_error(&message);
                return Returned {
                    read: None,
                    template: None,
                };
            }
        };
        let attached = evaluated
            .facets
            .into_iter()
            .rev()
            .find(|(name, _)| name == "template")
            .and_then(|(_, tree)| match Value::from_json(&tree) {
                Some(Value::Object(fields)) => Some(fields),
                _ => None,
            });
        let read = match evaluated.value {
            None => None,
            Some(value) => match serde_json::to_value(&value)
                .ok()
                .as_ref()
                .and_then(Value::from_json)
            {
                Some(Value::Object(fields)) if fields.is_empty() => None,
                Some(Value::Object(fields)) => {
                    let mut inputs: Vec<Input> = result
                        .iter()
                        .map(|r| Input::new(&r.fields, r.records.clone()))
                        .collect();
                    inputs.extend(used.inputs());
                    let records = attribute(&fields, &inputs, None, "return");
                    Some(MergedRead { fields, records })
                }
                _ => {
                    self.note_error(&format!(
                        "{provider} return: a provider's return is a map of fields"
                    ));
                    return Returned {
                        read: None,
                        template: None,
                    };
                }
            },
        };
        Returned {
            read,
            template: attached,
        }
    }
}

/// What `provider` answers over `result`, the data its records gave at
/// `path`: its `return`, with the `provider:template` facet read at `path`
/// only if the line reads it. The one place the data half of an answer is
/// made, for a `get`, a `watch` frame, `p:cache` and a Source's `comb.<p>`.
pub fn returned_over(
    cache: &Cache,
    registry: &ProviderRegistry,
    provider: &str,
    path: &crate::query::Dir,
    result: Option<MergedRead>,
) -> Returned {
    registry.lines().returned(
        provider,
        result,
        || {
            cache
                .read_merged(
                    &crate::cache::facet_of(provider, libbeachcomber::key::Facet::Template),
                    path,
                    &[],
                    registry,
                    Layers::All,
                )
                .map(|facet| facet.fields)
        },
        &|p, s| source_call(registry, cache, p, s, path.address()),
    )
}

/// The records of the Sources a line called, as it called them.
#[derive(Clone, Default)]
struct Used(Arc<std::sync::Mutex<Vec<CalledRecord>>>);

impl Used {
    /// Each as an input to the line's output: only its age counts.
    fn inputs(&self) -> Vec<Input> {
        let used = self.0.lock().unwrap_or_else(|e| e.into_inner());
        used.iter().map(Input::called).collect()
    }
}

/// `daemon`, over the Sources a line calls. Their records are read now, stored
/// only (the line renders on the read path and runs nothing); a read that
/// failed fails the line only if the line calls it.
fn daemon_of(
    called: &[(String, String)],
    call: &dyn Fn(&str, &str) -> CallOutcome,
    used: &Used,
) -> MjValue {
    let records: HashMap<(String, String), CallOutcome> = called
        .iter()
        .map(|(p, s)| ((p.clone(), s.clone()), call(p, s)))
        .collect();
    let used = used.clone();
    let answer: CallFn = Arc::new(
        move |p, s| match records.get(&(p.to_string(), s.to_string())) {
            Some(Ok(Some(record))) => {
                used.0
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(record.clone());
                Ok(Some(record.value.clone()))
            }
            Some(Err(e)) => Err(e.clone()),
            _ => Ok(None),
        },
    );
    Calls::daemon(answer)
}

/// The facet names `line` writes as a literal first argument of `facet(...)`,
/// so a name outside the set is a load error where it is written. A text
/// scan, like [`named_decorators`]; a name computed in the line is checked
/// when it renders.
fn literal_facet_names(line: &str) -> Vec<&str> {
    let mut found = Vec::new();
    for (at, _) in line.match_indices("facet") {
        if line[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '.') {
            continue;
        }
        let Some(args) = line[at + "facet".len()..].trim_start().strip_prefix('(') else {
            continue;
        };
        let args = args.trim_start();
        let Some(quote) = args.chars().next().filter(|c| matches!(c, '\'' | '"')) else {
            continue;
        };
        if let Some(end) = args[1..].find(quote) {
            found.push(&args[1..1 + end]);
        }
    }
    found
}

/// One input to a line, for telling which Source a leaf it gave came from.
struct Input {
    leaves: HashMap<String, Value>,
    records: HashMap<String, RecordFreshness>,
    /// The record last refreshed longest ago.
    oldest: Option<RecordFreshness>,
}

impl Input {
    /// A called Source's record: it holds no leaf of its own to attribute, but
    /// what a line computes from it is as old as it is.
    fn called(record: &CalledRecord) -> Self {
        let mut leaves = Vec::new();
        if let Some(Value::Object(fields)) = Value::from_json(&record.value) {
            walk_leaves("", Value::Object(fields), &mut leaves);
        }
        Self {
            leaves: leaves.into_iter().collect(),
            records: HashMap::new(),
            oldest: Some(record.fresh.clone()),
        }
    }

    fn new(fields: &HashMap<String, Value>, records: HashMap<String, RecordFreshness>) -> Self {
        let mut leaves = Vec::new();
        walk_leaves("", Value::Object(fields.clone()), &mut leaves);
        let oldest = records.values().min_by_key(|r| r.last_refreshed).cloned();
        Self {
            leaves: leaves.into_iter().collect(),
            records,
            oldest,
        }
    }
}

/// The freshness of each leaf of `fields`, a line's output over `inputs`. A
/// leaf exactly one input holds with that very value is that input's record.
/// Any other is computed by the line: labelled as such ([`Origin::Computed`], with no
/// Source or schedule behind it) and as old as the oldest of the inputs that
/// hold it, or of all of them when none does.
fn attribute(
    fields: &HashMap<String, Value>,
    inputs: &[Input],
    at: Option<&str>,
    line: &str,
) -> HashMap<String, RecordFreshness> {
    let mut leaves = Vec::new();
    walk_leaves("", Value::Object(fields.clone()), &mut leaves);
    let label = Origin::Computed(Arc::from(line));
    let entry: Option<Arc<str>> = at.map(Arc::from);
    let computed = |pool: &[&Input]| {
        let oldest = pool
            .iter()
            .filter_map(|i| i.oldest.as_ref())
            .min_by_key(|r| r.last_refreshed);
        RecordFreshness {
            source: label.clone(),
            entry: entry.clone(),
            last_refreshed: oldest.map_or_else(Instant::now, |r| r.last_refreshed),
            expected_interval_secs: oldest.and_then(|r| r.expected_interval_secs),
        }
    };
    let all: Vec<&Input> = inputs.iter().collect();
    let mut records = HashMap::new();
    for (tail, value) in leaves {
        let holders: Vec<&Input> = inputs
            .iter()
            .filter(|i| i.leaves.get(&tail) == Some(&value))
            .collect();
        let record = match holders.as_slice() {
            [only] => only.records.get(&tail).cloned(),
            _ => None,
        }
        .unwrap_or_else(|| computed(if holders.len() > 1 { &holders } else { &all }));
        records.insert(tail, record);
    }
    records
}

/// A rendered template tree is tables and string leaves, with non-empty keys.
/// A key may hold a `.`: it is one name, addressed as a quoted segment.
/// `Err` is the address of the first thing that is not.
fn check_tree(value: &serde_json::Value, at: &str) -> Result<(), String> {
    match value {
        serde_json::Value::String(_) => Ok(()),
        serde_json::Value::Object(map) => {
            for (key, sub) in map {
                let here = libbeachcomber::key::push(at, key);
                if key.is_empty() {
                    return Err(here);
                }
                check_tree(sub, &here)?;
            }
            Ok(())
        }
        _ => Err(at.to_string()),
    }
}

/// Render `line` over `vars`; `None` when it gives none.
fn render_line(
    env: &Environment<'_>,
    line: &str,
    vars: &[(String, MjValue)],
    sink: &MjValue,
) -> Result<Option<MjValue>, String> {
    let mut context: Vec<(String, MjValue)> = vars.to_vec();
    context.push((FACET_SINK.into(), sink.clone()));
    // A provider's line knows nothing of where it runs: not the context of a
    // Source run whose `comb` read reached it.
    with_ctx(Arc::default(), || {
        evaluate(env, line, MjValue::from_pairs(context))
    })
    .map_err(|e| e.message().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Sources;
    use serde_json::json;

    fn table(text: &str) -> toml::Table {
        toml::from_str(text).unwrap()
    }

    /// `[daemon.providers]` as the shipped `00-comb.toml` writes it, with
    /// `text` (a `[daemon.providers]` body) merged over: the managed defaults
    /// layer under a user's lines, composed as the daemon composes them.
    fn over_shipped(text: &str) -> toml::Table {
        let (_, shipped) = crate::daemon::defaults::comb_layer();
        let mut out = shipped["daemon"]["providers"].clone();
        crate::config::deep_merge_toml(&mut out, toml::Value::Table(table(text)));
        match out {
            toml::Value::Table(t) => t,
            _ => unreachable!(),
        }
    }

    fn lines(text: &str) -> ProviderLines {
        ProviderLines::new(&over_shipped(text)).unwrap_or_else(|e| panic!("loads: {e:?}"))
    }

    fn errors(text: &str) -> Vec<String> {
        match ProviderLines::new(&over_shipped(text)) {
            Ok(_) => Vec::new(),
            Err(e) => e,
        }
    }

    fn sources(records: &[(&str, Option<serde_json::Value>)]) -> MjValue {
        MjValue::from_object(Sources::new(
            records
                .iter()
                .map(|(name, record)| (name.to_string(), record.clone()))
                .collect(),
        ))
    }

    fn result(lines: &ProviderLines, provider: &str, records: MjValue) -> serde_json::Value {
        let data = lines
            .eval(provider, Key::Data, vec![("sources", records.clone())])
            .unwrap()
            .value
            .unwrap_or_else(|| MjValue::from(()));
        let value = lines
            .eval(
                provider,
                Key::Result,
                vec![
                    ("data", data),
                    ("result", MjValue::from(())),
                    ("sources", records),
                ],
            )
            .unwrap()
            .value;
        value.map_or(serde_json::Value::Null, |v| {
            serde_json::to_value(&v).unwrap()
        })
    }

    #[test]
    fn the_abstract_provider_is_what_the_defaults_layer_writes() {
        let chains = lines("").chains_for("git");
        assert_eq!(
            chains.effective(Key::Template),
            Some("{{ client.providers[_.name].template }}")
        );
        assert_eq!(chains.effective(Key::Data), Some("{{ _.merge(sources) }}"));
        assert_eq!(
            chains.effective(Key::Result),
            Some("{{ _.merge(data, result) }}")
        );
        assert_eq!(
            chains.effective(Key::Return),
            Some("{{ result | facet('template', template) }}")
        );
    }

    #[test]
    fn an_own_line_is_the_whole_value_and_an_absent_one_is_the_abstracts() {
        let git = lines("[git]\nreturn = \"{{ result }}\"").chains_for("git");
        assert_eq!(git.effective(Key::Return), Some("{{ result }}"));
        assert_eq!(git.effective(Key::Data), Some("{{ _.merge(sources) }}"));
        assert_eq!(
            git.effective(Key::Result),
            Some("{{ _.merge(data, result) }}")
        );
    }

    #[test]
    fn the_default_merge_calls_every_source_in_order() {
        let lines = lines("");
        let got = result(
            &lines,
            "demo",
            sources(&[
                ("one", Some(json!({"a": 1, "shared": {"x": 1}}))),
                ("none", None),
                ("two", Some(json!({"b": 2, "shared": {"y": 2}}))),
            ]),
        );
        assert_eq!(got, json!({"a": 1, "b": 2, "shared": {"x": 1, "y": 2}}));
    }

    #[test]
    fn a_provider_with_no_sources_answers_nothing() {
        let got = result(&lines(""), "bare", sources(&[]));
        assert_eq!(got, serde_json::Value::Null, "an empty record, no hit");
    }

    #[test]
    fn no_defaults_layer_leaves_no_template_or_return_and_a_code_default_result() {
        let bare = ProviderLines::new(&toml::Table::new()).unwrap();
        let chains = bare.chains_for("git");
        assert_eq!(chains.effective(Key::Template), None);
        assert_eq!(chains.effective(Key::Return), None);
        assert_eq!(chains.effective(Key::Result), Some(DEFAULT_RESULT));
        let got = result(
            &bare,
            "git",
            sources(&[
                ("one", Some(json!({"a": 1}))),
                ("two", Some(json!({"b": 2}))),
            ]),
        );
        assert_eq!(got, json!({"a": 1, "b": 2}));
    }

    #[test]
    fn explicit_merge_last_wins() {
        let lines = lines("[demo]\nresult = \"{{ _.merge(sources.a(), sources.b()) }}\"");
        let got = result(
            &lines,
            "demo",
            sources(&[
                ("a", Some(json!({"x": "a", "keep": 1}))),
                ("b", Some(json!({"x": "b"}))),
            ]),
        );
        assert_eq!(got, json!({"x": "b", "keep": 1}));
        let got = result(
            &lines,
            "demo",
            sources(&[("a", Some(json!({"x": "a"}))), ("b", None)]),
        );
        assert_eq!(got, json!({"x": "a"}), "a Source with nothing adds nothing");
    }

    #[test]
    fn name_is_the_provider_the_line_is_applied_to() {
        let lines = lines("");
        let client = MjValue::from(Serde(
            json!({"providers": {"aws": {"template": {"p": "x"}}}}),
        ));
        assert_eq!(
            lines.template_tree("aws", &client).unwrap(),
            Some(json!({"p": "x"}))
        );
        assert_eq!(lines.template_tree("gcp", &client).unwrap(), None);
    }

    /// The shipped line, read natively, gives what rendering it gives: the
    /// same line in other words (so rendered) over the same trees.
    #[test]
    fn the_shipped_template_line_read_natively_is_the_line_rendered() {
        let (_, shipped) = crate::daemon::defaults::comb_layer();
        assert_eq!(
            shipped["daemon"]["providers"]["_"]["template"].as_str(),
            Some(SHIPPED_TEMPLATE)
        );
        let native = lines("");
        let rendered = lines("[_]\ntemplate = \"{{ (client.providers[_.name].template) }}\"");
        for tree in [
            json!({}),
            json!({"providers": {}}),
            json!({"providers": {"aws": {}}}),
            json!({"providers": {"aws": {"template": {"p": "x", "g": {"q": "y"}}}}}),
            json!({"providers": {"aws": {"template": 1}}}),
            json!({"providers": {"aws": {"template": {"a": 1}}}}),
        ] {
            let client = MjValue::from(Serde(tree.clone()));
            assert_eq!(
                native.template_tree("aws", &client),
                rendered.template_tree("aws", &client),
                "{tree}"
            );
        }
    }

    #[test]
    fn a_template_line_may_read_another_providers_client_tree() {
        let lines = lines("[git]\ntemplate = \"{{ client.providers.aws.template }}\"");
        let client = MjValue::from(Serde(
            json!({"providers": {"aws": {"template": {"p": "x"}}}}),
        ));
        assert_eq!(
            lines.template_tree("git", &client).unwrap(),
            Some(json!({"p": "x"}))
        );
    }

    #[test]
    fn a_template_line_that_gives_a_non_table_is_an_error() {
        let lines = lines("[git]\ntemplate = \"{{ 1 }}\"");
        let err = lines
            .template_tree("git", &MjValue::from(Serde(json!({}))))
            .unwrap_err();
        assert!(
            err.starts_with("[daemon.providers.git] template: "),
            "{err}"
        );
        let lines = self::lines("[git]\ntemplate = \"{{ {'a': 1} }}\"");
        let err = lines
            .template_tree("git", &MjValue::from(Serde(json!({}))))
            .unwrap_err();
        assert!(err.contains("'a'"), "{err}");
    }

    fn returned(lines: &ProviderLines, provider: &str) -> Evaluated {
        lines
            .eval(
                provider,
                Key::Return,
                vec![
                    ("result", MjValue::from(Serde(json!({"a": 1})))),
                    ("template", MjValue::from(Serde(json!({"t": "x"})))),
                ],
            )
            .unwrap()
    }

    #[test]
    fn the_abstract_return_attaches_the_template() {
        let got = returned(&lines(""), "demo");
        assert_eq!(
            got.facets,
            vec![("template".to_string(), json!({"t": "x"}))]
        );
        assert_eq!(
            serde_json::to_value(got.value.unwrap()).unwrap(),
            json!({"a": 1}),
            "the data is handed on"
        );
    }

    #[test]
    fn a_return_without_facet_attaches_nothing() {
        let got = returned(&lines("[demo]\nreturn = \"{{ result }}\""), "demo");
        assert!(got.facets.is_empty());
    }

    /// `macro` is a facet, so a `return` may name it; only the `template`
    /// facet is read off a `return`, so it is ignored: a library is seeded
    /// from configuration, never handed out by a provider.
    #[test]
    fn a_macro_facet_on_a_return_is_accepted_and_ignored() {
        let lines = lines("[demo]\nreturn = \"{{ result | facet('macro', {'m': 'x'}) }}\"");
        let got = lines.returned("demo", None, || None, &|_, _| Ok(None));
        assert!(got.template.is_none(), "{:?}", got.template);
    }

    #[test]
    fn provider_result_fields_merge_onto_data_without_super() {
        let lines = lines("[pkg]\nresult.label = \"{{ data.name ~ '@' ~ data.version }}\"\n");
        let held = HashMap::from([
            ("name".to_string(), Value::String("shop".into())),
            ("version".to_string(), Value::String("1.4.0".into())),
        ]);
        let fresh = RecordFreshness {
            source: Origin::Source(Arc::from("main")),
            entry: None,
            last_refreshed: Instant::now(),
            expected_interval_secs: None,
        };
        let bound = [Bound {
            name: "main",
            held: Some((&held, fresh)),
        }];
        let mut out = MergedRead {
            fields: HashMap::new(),
            records: HashMap::new(),
        };
        assert!(
            lines
                .assemble("pkg", None, &bound, &|_, _| Ok(None), &mut out)
                .unwrap()
        );
        assert_eq!(out.fields.get("name"), Some(&Value::String("shop".into())));
        assert_eq!(
            out.fields.get("version"),
            Some(&Value::String("1.4.0".into()))
        );
        assert_eq!(
            out.fields.get("label"),
            Some(&Value::String("shop@1.4.0".into()))
        );
        assert_eq!(
            lines.chains_for("pkg").return_kind(),
            ReturnKind::IdentityWithTemplate,
            "return still attaches :template automatically"
        );
    }

    /// The facets are a closed set: a name outside it is a load error where
    /// the line writes it, and a render error where it is computed.
    #[test]
    fn facet_takes_only_a_facet_name() {
        for line in [
            "{{ result | facet('mine', 1) }}",
            "{{ result | facet( \\\"mine\\\", 1) | facet('template', template) }}",
        ] {
            let errs = errors(&format!("[demo]\nreturn = \"{line}\""));
            assert_eq!(
                errs,
                vec![format!(
                    "[daemon.providers.demo] return: facet(): 'mine' is not a facet ({})",
                    libbeachcomber::key::Facet::LIST
                )],
                "{line}"
            );
        }
        let lines = lines("[demo]\nreturn = \"{{ result | facet(_.name, 1) }}\"");
        let err = lines
            .eval(
                "demo",
                Key::Return,
                vec![("result", MjValue::from(Serde(json!({"a": 1}))))],
            )
            .unwrap_err();
        assert!(
            err.contains(&format!(
                "facet(): 'demo' is not a facet ({})",
                libbeachcomber::key::Facet::LIST
            )),
            "{err}"
        );
    }

    /// A line read inside a Source's run renders as it does anywhere: the
    /// run's environment (here `NO_COLOR`) is not the line's.
    #[test]
    fn a_line_renders_without_the_context_it_is_read_in() {
        let lines = lines("[_]\nreturn = \"{{ result | bold }}\"");
        let run = libbeachcomber::engine::EngineCtx {
            env: HashMap::from([("NO_COLOR".to_string(), "1".to_string())]),
            ..Default::default()
        };
        let got = with_ctx(Arc::new(run), || {
            lines.eval("demo", Key::Return, vec![("result", MjValue::from("x"))])
        })
        .unwrap();
        assert_eq!(got.value.unwrap().to_string(), "\x1b[1mx\x1b[0m");
    }

    #[test]
    fn a_schedule_decorator_on_a_provider_line_is_a_load_error() {
        for (key, line) in [
            ("return", "{{ result | poll('5s') }}"),
            (
                "return",
                "{{ result | watch('a') | facet('template', template) }}",
            ),
            ("result", "{{ _.merge(sources) | ttl(5) }}"),
            ("return", "{{ result | nearest }}"),
        ] {
            let errs = errors(&format!("[demo]\n{key} = \"{line}\""));
            assert!(
                errs.len() == 1
                    && errs[0].starts_with(&format!("[daemon.providers.demo] {key}: "))
                    && errs[0].contains("schedule decorator"),
                "{line}: {errs:?}"
            );
        }
    }

    #[test]
    fn the_abstract_providers_lines_load_too() {
        let errs = errors("[_]\nreturn = \"{{ result | failback('1s', 3) }}\"");
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(
            errs[0].starts_with("[daemon.providers._] return: "),
            "{errs:?}"
        );
    }

    #[test]
    fn a_line_may_only_read_what_its_key_sees() {
        let errs = errors("[demo]\nresult = \"{{ client.x }}\"");
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(errs[0].contains("unknown name 'client'"), "{errs:?}");
        let errs = errors("[demo]\ntemplate = \"{{ sources.a() }}\"");
        assert!(errs[0].contains("unknown name 'sources'"), "{errs:?}");
        let errs = errors("[demo]\nreturn = \"{{ {{ \"");
        assert_eq!(errs.len(), 1, "a line that does not compile: {errs:?}");
        assert!(
            errs[0].starts_with("[daemon.providers.demo] return: "),
            "{errs:?}"
        );
    }

    #[test]
    fn a_render_failure_is_logged_once_per_message() {
        let lines = lines("[demo]\nresult = \"{{ 1 // 0 }}\"");
        let err = lines
            .eval("demo", Key::Result, vec![("sources", sources(&[]))])
            .unwrap_err();
        assert!(err.starts_with("demo result: "), "{err}");
        assert!(lines.note_error(&err), "the first is logged");
        assert!(!lines.note_error(&err), "and no later one");
        assert!(
            lines.note_error("demo result: a different failure"),
            "a later, different failure of the same line is logged too"
        );
    }

    #[test]
    fn the_default_result_is_told_by_its_text() {
        assert!(is_default_result("{{ _.merge(sources) }}"));
        assert!(is_default_result("{{_.merge( sources )}}"));
        assert!(!is_default_result(
            "{{ _.merge(sources.a(), sources.b()) }}"
        ));
    }

    #[test]
    fn super_is_rejected_on_every_provider_line() {
        for (key, line) in [
            ("template", "{{ {'extra': 'x'} | super }}"),
            ("data", "{{ _.merge(sources) | super }}"),
            ("result", "{{ {'extra': 1} | super }}"),
            ("result.label", "{{ data.name | super }}"),
            ("return", "{{ result | super }}"),
        ] {
            let errs = errors(&format!("[demo]\n{key} = \"{line}\""));
            assert_eq!(errs.len(), 1, "{key} {line}: {errs:?}");
            assert!(
                errs[0].contains("| super is not available on a provider's line"),
                "{key}: {errs:?}"
            );
        }
    }

    #[test]
    fn a_template_or_data_line_cannot_read_result() {
        let errs = errors("[demo]\ntemplate = \"{{ result }}\"");
        assert!(errs[0].contains("unknown name 'result'"), "{errs:?}");
        let errs = errors("[demo]\ndata = \"{{ result }}\"");
        assert!(errs[0].contains("unknown name 'result'"), "{errs:?}");
    }

    #[test]
    fn a_provider_line_cannot_call_anything_that_does_io() {
        for line in [
            "{{ _.exec('echo') }}",
            "{{ 'a' | exec }}",
            "{{ 'x' | read }}",
            "{{ 'x' | stat }}",
            "{{ 'x' | realpath }}",
            "{{ 'x*' | glob }}",
            "{{ _.lup('a') }}",
            "{{ _.url('http://x') }}",
            "{{ _.plugin('a', 'b') }}",
        ] {
            for key in ["template", "result", "return"] {
                let errs = errors(&format!("[demo]\n{key} = \"{line}\""));
                assert_eq!(errs.len(), 1, "{key} {line}: {errs:?}");
                assert!(
                    errs[0].contains("is not available in a provider's line"),
                    "{key} {line}: {errs:?}"
                );
            }
        }
        assert!(
            errors("[demo]\nreturn = \"{{ 'read' }}\"").is_empty(),
            "a word in a string is no call"
        );
    }

    /// `cache()` is a client template's: a provider's lines run on every
    /// read, and have no leaf to memoise. (`watch(...)` and `ttl(...)` there
    /// are the misplaced decorators.)
    #[test]
    fn a_provider_line_cannot_cache() {
        for key in ["template", "result", "return"] {
            assert_eq!(
                errors(&format!("[demo]\n{key} = \"{{{{ 'x' | cache() }}}}\"")),
                [format!(
                    "[daemon.providers.demo] {key}: cache is not available in a provider's \
                     line: these lines run on every read and do no IO"
                )],
                "{key}"
            );
        }
    }

    /// A provider's lines may define and call a macro within one line, and may
    /// not import a library: macros are client templates.
    #[test]
    fn a_provider_line_cannot_import() {
        for key in ["template", "result", "return"] {
            let errs = errors(&format!(
                "[demo]\n{key} = \"{{% from 'p:macro.x' import m %}}{{{{ m() }}}}\""
            ));
            assert_eq!(
                errs,
                [format!(
                    "[daemon.providers.demo] {key}: macros are client templates: a provider's \
                     line cannot import"
                )],
                "{key}"
            );
        }
        assert_eq!(
            errors("[demo]\nresult = \"{% macro two() %}2{% endmacro %}{{ two() }}\""),
            Vec::<String>::new(),
            "an inline macro loads"
        );
    }

    /// A `return` of statements and one `{{ }}` gives a map, not its text: a
    /// provider line may set names before what it answers.
    #[test]
    fn a_return_of_statements_is_a_map() {
        let lines = lines(
            "[demo]\nreturn = \"{% set extra = {'x': result.a + 1} %}{{ result | merge(extra) }}\"",
        );
        let got = returned(&lines, "demo");
        assert_eq!(
            serde_json::to_value(got.value.unwrap()).unwrap(),
            json!({"a": 1, "x": 2})
        );
    }

    /// The refusal is a reading of the library's tier table, not a list of its
    /// own: every item the table does not make available on a provider's line
    /// is refused by name, in whichever form it is called.
    #[test]
    fn a_provider_line_cannot_read_the_clock() {
        for line in [
            "{{ _.now() }}",
            "{{ 1 | strftime('%F') }}",
            "{{ 'x' | fromiso }}",
            "{{ 1 | ago }}",
            "{{ _.spinner('ab') }}",
        ] {
            for key in ["template", "result", "return"] {
                let errs = errors(&format!("[demo]\n{key} = \"{line}\""));
                assert_eq!(errs.len(), 1, "{key} {line}: {errs:?}");
                assert!(
                    errs[0].contains("is not available in a provider's line"),
                    "{key} {line}: {errs:?}"
                );
            }
        }
    }

    #[test]
    fn the_refusal_is_the_tier_table() {
        use libbeachcomber::library::{ITEMS, Surface};
        let mut refused = 0;
        for item in ITEMS {
            let available = item.tier.available(Surface::Provider);
            let call = match item.form {
                libbeachcomber::library::Form::Filter => format!("{{{{ 'x' | {} }}}}", item.name),
                libbeachcomber::library::Form::Value => format!("{{{{ _.{}.x }}}}", item.name),
                _ => format!("{{{{ _.{}('x') }}}}", item.name),
            };
            let errs = errors(&format!("[demo]\nresult = \"{call}\""));
            let named = errs.iter().any(|e| {
                e.contains(&format!(
                    "{} is not available in a provider's line",
                    item.name
                ))
            });
            assert_eq!(named, !available, "{}: {errs:?}", item.name);
            refused += usize::from(!available);
        }
        assert!(refused >= 5, "exec, read, lup, url and plugin at least");
    }

    #[test]
    fn names_no_table_owns_share_the_abstract_providers_chains() {
        let lines = lines("[git]\nreturn = \"{{ result }}\"");
        assert!(Arc::ptr_eq(
            &lines.chains_for("nosuch1"),
            &lines.chains_for("nosuch2")
        ));
        assert!(!Arc::ptr_eq(
            &lines.chains_for("git"),
            &lines.chains_for("nosuch1")
        ));
        assert_eq!(
            lines.chains_for("nosuch1").effective(Key::Return),
            Some("{{ result | facet('template', template) }}")
        );
    }

    #[test]
    fn the_merge_filter_skips_none_like_the_function() {
        let lines = lines("[demo]\nresult = \"{{ sources.a() | merge(sources.b()) }}\"");
        let got = result(
            &lines,
            "demo",
            sources(&[("a", Some(json!({"x": "a"}))), ("b", None)]),
        );
        assert_eq!(got, json!({"x": "a"}), "a Source with nothing adds nothing");
    }

    #[test]
    fn the_return_line_kinds_are_told_apart() {
        let kind = |text: &str| lines(text).chains_for("demo").return_kind();
        assert_eq!(
            kind(""),
            ReturnKind::IdentityWithTemplate,
            "the shipped line"
        );
        assert_eq!(
            kind("[demo]\nreturn = \"{{result|facet(\\\"template\\\", template)}}\""),
            ReturnKind::IdentityWithTemplate,
            "whitespace and quotes aside"
        );
        assert_eq!(
            kind("[demo]\nreturn = \"{{ result }}\""),
            ReturnKind::Identity
        );
        assert_eq!(
            kind("[demo]\nreturn = \"{{ result | merge({'x': 1}) }}\""),
            ReturnKind::Line
        );
        assert_eq!(
            ProviderLines::new(&toml::Table::new())
                .unwrap()
                .chains_for("demo")
                .return_kind(),
            ReturnKind::Identity,
            "no line at all"
        );
        assert!(lines("").chains_for("demo").reads_by_default());
        assert!(
            !lines("[demo]\nresult = \"{{ {} }}\"")
                .chains_for("demo")
                .reads_by_default()
        );
        assert!(
            !lines("[demo]\nreturn = \"{{ result | merge({'x': 1}) }}\"")
                .chains_for("demo")
                .reads_by_default()
        );
    }

    fn fresh(source: &str, secs_ago: u64) -> RecordFreshness {
        RecordFreshness {
            source: Origin::source(source),
            entry: None,
            last_refreshed: Instant::now() - std::time::Duration::from_secs(secs_ago),
            expected_interval_secs: Some(60),
        }
    }

    fn read_of(pairs: &[(&str, i64)], from: &RecordFreshness) -> MergedRead {
        MergedRead {
            fields: pairs
                .iter()
                .map(|(k, v)| (k.to_string(), Value::Int(*v)))
                .collect(),
            records: pairs
                .iter()
                .map(|(k, _)| (k.to_string(), from.clone()))
                .collect(),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_returned_line_hands_out_its_value_with_honest_freshness() {
        let lines = lines(
            "[demo]\nreturn = \"{{ result | merge({'x': 1, 'a': 5}) | facet('template', template) }}\"",
        );
        let result = read_of(&[("a", 5), ("b", 6)], &fresh("one", 30));
        let tmpl = HashMap::from([("t".to_string(), Value::String("{{ 1 }}".into()))]);
        let got = lines.returned("demo", Some(result), || Some(tmpl.clone()), &|_, _| {
            Ok(None)
        });
        let read = got.read.expect("a value");
        assert_eq!(read.fields["x"], Value::Int(1));
        assert_eq!(read.fields["b"], Value::Int(6));
        assert_eq!(got.template, Some(tmpl));
        assert_eq!(
            read.records["a"].source,
            Origin::source("one"),
            "handed on as it was"
        );
        assert_eq!(read.records["b"].source, Origin::source("one"));
        assert_eq!(
            read.records["x"].source,
            Origin::Computed("return".into()),
            "a leaf the line made has no Source behind it"
        );
        assert!(read.records["x"].source.is_static());
        assert_eq!(
            read.records["x"].last_refreshed, read.records["a"].last_refreshed,
            "as old as what it was computed from"
        );
    }

    #[test]
    fn the_identity_returns_hand_the_data_on_untouched() {
        let lines = lines("");
        let here = fresh("one", 0);
        let got = lines.returned(
            "demo",
            Some(read_of(&[("a", 1)], &here)),
            || None,
            &|_, _| Ok(None),
        );
        assert_eq!(got.read.unwrap().fields["a"], Value::Int(1));
        assert!(got.template.is_none(), "no facet to attach");
        let got = lines.returned(
            "demo",
            None,
            || Some(HashMap::from([("t".to_string(), Value::Int(1))])),
            &|_, _| Ok(None),
        );
        assert!(got.read.is_none());
        assert!(
            got.template.is_some(),
            "a template answers where the data does not"
        );
        let got = self::lines("[demo]\nreturn = \"{{ result }}\"").returned(
            "demo",
            None,
            || panic!("a return that never reads the template does not ask for it"),
            &|_, _| Ok(None),
        );
        assert!(got.template.is_none());
    }

    #[test]
    fn a_return_that_fails_or_gives_no_map_is_a_miss_logged_once() {
        let here = fresh("one", 0);
        let lines = lines("[demo]\nreturn = \"{{ 1 // 0 }}\"");
        let got = lines.returned(
            "demo",
            Some(read_of(&[("a", 1)], &here)),
            || None,
            &|_, _| Ok(None),
        );
        assert!(got.read.is_none(), "no silent fallback to the data");
        assert!(got.template.is_none());
        let message = lines.eval("demo", Key::Return, vec![]).unwrap_err();
        assert!(!lines.note_error(&message), "already logged by the first");

        let lines = self::lines("[demo]\nreturn = \"{{ 5 }}\"");
        let got = lines.returned(
            "demo",
            Some(read_of(&[("a", 1)], &here)),
            || None,
            &|_, _| Ok(None),
        );
        assert!(got.read.is_none(), "a return that is not a map is a miss");
        assert!(
            !lines.note_error("demo return: a provider's return is a map of fields"),
            "and was logged"
        );
    }

    #[test]
    fn a_full_error_log_says_so_once() {
        let lines = lines("");
        for i in 0..MAX_LOGGED {
            assert!(lines.note_error(&format!("failure {i}")));
        }
        assert!(!lines.note_error("one more"), "not logged as itself");
        assert!(
            lines.suppressed_notice_given(),
            "but the suppression was noted"
        );
    }

    #[test]
    fn a_dict_literal_does_not_end_a_tag_early() {
        let errs = errors("[demo]\nresult = \"{{ {'a': {'b': 1}} | merge(_.exec('x')) }}\"");
        assert!(errs[0].contains("is not available"), "{errs:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn what_a_line_computes_from_a_called_record_is_as_old_as_it() {
        let lines =
            lines("[demo]\nreturn = \"{{ result | merge(daemon.providers.q.sources.t()) }}\"");
        let old = fresh("t", 100);
        let record = CalledRecord {
            value: json!({"now": 5}),
            fresh: old.clone(),
        };
        let got = lines.returned(
            "demo",
            Some(read_of(&[("a", 1)], &fresh("one", 0))),
            || None,
            &|p, s| {
                assert_eq!((p, s), ("q", "t"));
                Ok(Some(record.clone()))
            },
        );
        let read = got.read.expect("a value");
        assert_eq!(read.fields["now"], Value::Int(5));
        assert_eq!(
            read.records["now"].last_refreshed, old.last_refreshed,
            "a leaf from a called record is as old as the record"
        );
    }

    #[test]
    fn a_call_that_fails_fails_the_line_only_if_the_line_makes_it() {
        let lines = self::lines(
            "[demo]\nreturn = \"{{ {'x': 1} if true else daemon.providers.q.sources.t() }}\"",
        );
        let got = lines.returned("demo", None, || None, &|_, _| Err("boom".into()));
        assert_eq!(got.read.expect("a value").fields["x"], Value::Int(1));
        let lines = self::lines("[demo]\nreturn = \"{{ daemon.providers.q.sources.t() }}\"");
        let got = lines.returned("demo", None, || None, &|_, _| Err("boom".into()));
        assert!(got.read.is_none(), "a call the line makes fails it");
    }

    #[test]
    fn a_disabled_provider_reads_the_empty_result() {
        let off = lines("[demo]\nenabled = false");
        let chains = off.chains_for("demo");
        assert!(chains.is_disabled());
        assert!(!chains.result_is_default());
        assert_eq!(
            result(&off, "demo", sources(&[("s", Some(json!({"a": 1})))])),
            json!({}),
            "its Sources' records are not read"
        );
        assert!(
            !lines("[demo]\nenabled = true")
                .chains_for("demo")
                .is_disabled()
        );
        assert!(!lines("[demo]").chains_for("demo").is_disabled());
        assert!(!lines("").chains_for("other").is_disabled());
    }

    #[test]
    fn disabled_wins_over_a_result_of_the_same_provider() {
        let off = lines("[demo]\nenabled = false\nresult = \"{{ {'a': 1} }}\"");
        assert!(off.chains_for("demo").is_disabled());
        assert_eq!(result(&off, "demo", sources(&[])), json!({}));
        // The result is still checked, whether or not it is read.
        let errs = errors("[demo]\nenabled = false\nresult = \"{{ nosuch }}\"");
        assert!(
            errs.iter().any(|e| e.contains("unknown name 'nosuch'")),
            "{errs:?}"
        );
    }

    #[test]
    fn a_disabled_provider_returns_the_data_with_no_template() {
        let off = lines("[demo]\nenabled = false");
        let chains = off.chains_for("demo");
        assert_eq!(chains.return_kind(), ReturnKind::Identity);
        let got = returned(&off, "demo");
        assert!(got.facets.is_empty(), "{:?}", got.facets);
        // A `return` of its own is not read either.
        let own = lines("[demo]\nenabled = false\nreturn = \"{{ {'x': 1} }}\"");
        assert_eq!(own.chains_for("demo").return_kind(), ReturnKind::Identity);
    }

    #[test]
    fn a_disabled_provider_merges_nothing() {
        for (text, default) in [
            ("[demo]\nenabled = false", false),
            (
                "[demo]\nenabled = false\nresult = \"{{ _.merge(sources) }}\"",
                false,
            ),
            ("[demo]\nenabled = true", true),
            ("[demo]", true),
            ("[demo]\nresult = \"{{ {} }}\"", false),
        ] {
            let lines = ProviderLines::new(&over_shipped(text)).unwrap();
            assert_eq!(
                lines.chains_for("demo").result_is_default(),
                default,
                "{text}"
            );
        }
    }

    #[test]
    fn sources_is_not_a_name_a_return_sees() {
        let errs = errors("[demo]\nreturn = \"{{ _.merge(sources) }}\"");
        assert!(
            errs.len() == 1 && errs[0].contains("unknown name 'sources'"),
            "{errs:?}"
        );
    }

    #[test]
    fn the_abstract_provider_cannot_call_a_source_by_name() {
        for key in ["result", "return"] {
            let errs = errors(&format!("[_]\n{key} = \"{{{{ sources.head() }}}}\""));
            assert!(
                errs.iter().any(|e| e.starts_with(&format!(
                    "[daemon.providers._] {key}: sources.head(): the abstract provider applies to \
                     every provider"
                )) && e.ends_with("use _.merge(sources)")),
                "{key}: {errs:?}"
            );
        }
        assert!(errors("[_]\nresult = \"{{ _.merge(sources) }}\"").is_empty());
    }
}

//! What one configuration file says in the two roots the daemon seeds from.
//!
//! Seeding is per file, so the rules are checked per file too: [`read`] is the
//! one typed parse of a single layer, and returns both the errors in it and
//! the writes it makes. Startup, `comb check config`, reload and the seeding
//! itself all go through it, so a file is accepted exactly when what it seeds
//! was checked, and nothing is written that did not validate.
//!
//! - `[client.providers.<p>] template` is fenced here: a tree of tables whose
//!   string leaves are value expressions. What it seeds is the provider's
//!   `template` line's to say ([`crate::shape::provider`], run by the seeding
//!   itself over the layer's `[client]` tree), so a file is checked here and
//!   nothing is written from it.
//! - `[client.providers.<p>] macro.<name>` is a macro library: a string, under
//!   a name the name rule allows. Each is kept ([`Seeded::macros`]) for the
//!   seeding to lint and write at `<p>:macro`.
//! - `[client.providers.<p>] var.<name>` is a binding the provider's templates
//!   read bare: a string under a name [`var_name_error`] allows, kept
//!   ([`Seeded::vars`]) for the seeding to lint and write at
//!   `<p>:template.var.<name>`. `[client.providers._]` holds only `var`.
//! - `[daemon.providers.<p>.cache._] decay` seeds `<p>:cache`, an integer from
//!   1 to [`MAX_DECAY`]; the abstract provider `_` seeds `*:cache`, the
//!   prototype every provider without its own falls back to.
//!
//! `[daemon.providers.<p>]` also takes the provider's own lines, `template`,
//! `result` and `return`, each a jinja line (what they mean, and the load
//! errors that need the composed tree, are [`crate::shape::provider`]'s).
//! `enabled = false` is a bool on a named provider: sugar for the empty
//! `result`, so a provider that produces nothing and runs no Source. Or
//! `enabled` is a table, `template` (a check, [`crate::provider::gate`]) and
//! `poll`; on `_` only `poll`.
//! `[daemon.providers.<p>.sources.<s>]` is fenced here too (`root`, `data`,
//! `result`, `return`, each a jinja line, `enabled` as a provider's, only
//! `enabled.poll` on a `_`, and the `persist` and `stats` tables); what a
//! Source means is
//! [`crate::shape::build`]'s, from the composed tree.
//!
//! `[daemon.plugin] path` is checked here too, though nothing is seeded from it:
//! a list of directory strings, each absolute or under `~`.
//!
//! So is the rest of the file's shape: the closed list of bare `[daemon]` keys
//! with their types (`budget.execute` among them, and `[daemon.stats]`), and the two roots themselves.
//! A top-level table other than `client` and `daemon` is an error, naming where
//! its contents went when it held something.
//!
//! Every error is prefixed with the file's `config:<path>` label.

use crate::config::{Config, LOG_LEVELS, duration_value, log_level_filter};
use crate::scheduler::lifecycle::{MAX_DECAY, decay_error};
use libbeachcomber::duration::{refuse_below, refuse_parse, whole_seconds};
use std::path::Path;

/// A config value as the text the refusal quotes: a string without its quotes.
fn duration_text(value: &toml::Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_string)
}

/// What one layer seeds, and what is wrong with it.
#[derive(Debug, Default)]
pub struct Seeded {
    /// Each prefixed with the file's `config:<path>` label.
    pub errors: Vec<String>,
    /// `(namespace, tree)`: only trees that validated.
    pub writes: Vec<(String, serde_json::Value)>,
    /// The providers whose `[client.providers.<p>] template` failed the fence
    /// above: already reported, so the `template` line is not run over it.
    pub fenced: std::collections::BTreeSet<String>,
    /// `(provider, libraries)`: each provider's macro libraries that are a
    /// string under a name the name rule allows, by name.
    pub macros: Vec<(String, serde_json::Map<String, serde_json::Value>)>,
    /// `(provider, vars)`: each provider's `var.<name>` bindings that are a
    /// string under a name [`var_name_error`] allows, by name. `_` is the
    /// prototype, whose vars every provider sees.
    pub vars: Vec<(String, serde_json::Map<String, serde_json::Value>)>,
}

/// The node a provider's `var.<name>` bindings are seeded at in its
/// `:template` tree, `<p>:template.var.<name>`: reserved there, so no
/// template field is called it.
pub const VAR_NODE: &str = libbeachcomber::resolve::VAR_NODE;

/// Why `name` is no var name, or `None` when it is one: a jinja identifier,
/// which a template reads bare, and not one of the names every template
/// already has or the engine reads as a word of its own.
pub fn var_name_error(name: &str) -> Option<&'static str> {
    let mut chars = name.chars();
    let identifier = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !identifier {
        return Some(
            "a var name is a jinja identifier: letters, digits and '_', not first a digit",
        );
    }
    const TAKEN: [&str; 17] = [
        "_", "comb", "env", "true", "false", "none", "True", "False", "None", "and", "or", "not",
        "in", "is", "if", "else", "loop",
    ];
    TAKEN
        .contains(&name)
        .then_some("'_', 'comb', 'env', 'loop' and the engine's own words are taken")
}

/// Why `text` at `name` is no macro library, or `None` when it is one: a
/// string, under a name the name rule allows (`libbeachcomber::key`), so its
/// address `<p>:macro.<name>` is one bare segment. The one rule for a layer's
/// `[client.providers.<p>] macro.<name>` and a `put` to `<p>:macro.<name>`;
/// each caller prefixes where it is.
pub fn library_error(name: &str, text: Option<&str>) -> Option<String> {
    if let Some(reason) = libbeachcomber::key::name_error(name) {
        return Some(format!("is not a library name: {reason}"));
    }
    text.is_none()
        .then(|| "must be a string (a macro library)".to_string())
}

/// A provider name as a config key, or the reason it is not one. `client`
/// says which root: `_`, the prototype's name, is a provider only in the
/// daemon root's `cache` prototype and never in the client's. Any other
/// `_`-prefixed name (`_foo`) is banned in all external configs (reserved for
/// built-in internal providers).
pub fn provider_name_error(root: &str, name: &str, client: bool) -> Option<String> {
    // `_` is the daemon root's prototype table; every other name follows the
    // one rule keys and `put` follow (`libbeachcomber::key`).
    if name == "_" && !client {
        return None;
    }
    if name.starts_with('_') && name != "_" {
        return Some(format!(
            "invalid provider name '{name}' in [{root}]: provider names starting with '_' are \
             reserved for built-in internal providers"
        ));
    }
    let reason = libbeachcomber::key::reserved(name)
        .or_else(|| libbeachcomber::key::name_error(name).map(str::to_string))?;
    Some(format!(
        "invalid provider name '{name}' in [{root}]: {reason}"
    ))
}

/// Validate and convert a pure declarative TOML value (`bool`, `int`, finite
/// `float`, `string`, arrays/tables of declarative values) to JSON.
///
/// Rejects TOML `Datetime` values, non-finite floats, and invalid table field
/// names so every error points to `[table] key: ...`.
pub fn toml_to_declarative_json(
    value: &toml::Value,
    table_label: &str,
    path: &str,
) -> Result<serde_json::Value, String> {
    let loc = |suffix: &str| {
        if path.is_empty() {
            format!("[{table_label}] {suffix}")
        } else {
            format!("[{table_label}] {path}: {suffix}")
        }
    };
    match value {
        toml::Value::Boolean(b) => Ok(serde_json::Value::Bool(*b)),
        toml::Value::Integer(n) => Ok(serde_json::Value::Number((*n).into())),
        toml::Value::Float(f) => serde_json::Number::from_f64(*f)
            .map(serde_json::Value::Number)
            .ok_or_else(|| loc("non-finite float is not allowed")),
        toml::Value::String(s) => Ok(serde_json::Value::String(s.clone())),
        toml::Value::Datetime(_) => {
            Err(loc("datetime values are not allowed in declarative config"))
        }
        toml::Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(toml_to_declarative_json(item, table_label, path)?);
            }
            Ok(serde_json::Value::Array(out))
        }
        toml::Value::Table(tbl) => {
            let mut out = serde_json::Map::with_capacity(tbl.len());
            for (k, v) in tbl {
                let child_path = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                if let Some(reason) = libbeachcomber::key::field_error(k) {
                    return Err(format!("[{table_label}] {child_path}: {reason}"));
                }
                out.insert(
                    k.clone(),
                    toml_to_declarative_json(v, table_label, &child_path)?,
                );
            }
            Ok(serde_json::Value::Object(out))
        }
    }
}

/// Whether `name` is a valid ditty config namespace (`[ditty.<name>]`):
/// lowercase ASCII alphanumeric with `-` or `_`, starting with a lowercase
/// ASCII letter or digit.
pub fn is_valid_ditty_config_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

struct Reader {
    label: String,
    out: Seeded,
}

impl Reader {
    fn err(&mut self, message: String) {
        self.out.errors.push(format!("{}: {message}", self.label));
    }

    fn client(&mut self, client: &toml::Value) {
        let Some(table) = client.as_table() else {
            return self.err("[client] must be a table".into());
        };
        for (key, value) in table {
            if key != "providers" {
                self.err(format!("unknown key '{key}' in [client]"));
                continue;
            }
            let Some(providers) = value.as_table() else {
                self.err("[client.providers] must be a table".into());
                continue;
            };
            for (name, provider) in providers {
                // `_` is the prototype: its vars reach every provider.
                if name == "_" {
                    self.client_prototype(provider);
                    continue;
                }
                match provider_name_error("client.providers", name, true) {
                    Some(e) => self.err(e),
                    None => self.client_provider(name, provider),
                }
            }
        }
    }

    fn client_provider(&mut self, name: &str, value: &toml::Value) {
        let Some(table) = value.as_table() else {
            return self.err(format!("[client.providers.{name}] must be a table"));
        };
        for (key, sub) in table {
            if key == "macro" {
                self.macros(name, sub);
                continue;
            }
            if key == "var" {
                self.vars(name, sub);
                continue;
            }
            if key != "template" {
                self.err(format!("unknown key '{key}' in [client.providers.{name}]"));
                continue;
            }
            let Some(tree) = sub.as_table() else {
                self.err(format!(
                    "[client.providers.{name}] template must be a table of value expressions"
                ));
                continue;
            };
            let before = self.out.errors.len();
            self.template_tree(name, "", tree);
            if self.out.errors.len() > before {
                self.out.fenced.insert(name.to_string());
            }
        }
    }

    /// `[client.providers._]`: the prototype, which holds only `var`.
    fn client_prototype(&mut self, value: &toml::Value) {
        let Some(table) = value.as_table() else {
            return self.err("[client.providers._] must be a table".into());
        };
        for (key, sub) in table {
            if key == "var" {
                self.vars("_", sub);
            } else {
                self.err(format!(
                    "unknown key '{key}' in [client.providers._] (the prototype holds only var)"
                ));
            }
        }
    }

    /// `[client.providers.<p>] var`: a table of bindings, each a string (a
    /// value expression) under a name [`var_name_error`] allows.
    fn vars(&mut self, provider: &str, value: &toml::Value) {
        let Some(table) = value.as_table() else {
            return self.err(format!(
                "[client.providers.{provider}] var must be a table of value expressions \
                 (var.<name> = \"{{{{ … }}}}\")"
            ));
        };
        let mut vars = serde_json::Map::new();
        for (name, text) in table {
            let refused = var_name_error(name)
                .or_else(|| (!text.is_str()).then_some("must be a string (a value expression)"));
            match refused {
                Some(e) => self.err(format!("[client.providers.{provider}] var.{name}: {e}")),
                None => {
                    vars.insert(name.clone(), text.as_str().unwrap_or_default().into());
                }
            }
        }
        if !vars.is_empty() {
            self.out.vars.push((provider.to_string(), vars));
        }
    }

    /// `[client.providers.<p>] macro`: a table of macro libraries, each kept
    /// when it is one ([`library_error`]).
    fn macros(&mut self, provider: &str, value: &toml::Value) {
        let Some(table) = value.as_table() else {
            return self.err(format!(
                "[client.providers.{provider}] macro must be a table of macro libraries \
                 (macro.<name> = '''{{% macro … %}}''')"
            ));
        };
        let mut libraries = serde_json::Map::new();
        for (name, text) in table {
            match library_error(name, text.as_str()) {
                Some(e) => self.err(format!(
                    "[client.providers.{provider}] {} {e}",
                    libbeachcomber::key::push("macro", name)
                )),
                None => {
                    libraries.insert(name.clone(), text.as_str().unwrap_or_default().into());
                }
            }
        }
        if !libraries.is_empty() {
            self.out.macros.push((provider.to_string(), libraries));
        }
    }

    /// Walk a template's tree. A dotted key is an error: nesting is tables, so
    /// `"a.b"` names one record while addressing another, and the cache
    /// refuses the write anyway. So is an empty key, and a leaf that is
    /// neither a string nor a table (not a value expression).
    fn template_tree(&mut self, provider: &str, prefix: &str, table: &toml::Table) {
        for (key, value) in table {
            let addressed = if prefix.is_empty() {
                key.clone()
            } else {
                format!("{prefix}.{key}")
            };
            if key.is_empty() {
                let at = if prefix.is_empty() {
                    "template".to_string()
                } else {
                    format!("template.{prefix}")
                };
                self.err(format!(
                    "[client.providers.{provider}] {at} has an empty key"
                ));
                continue;
            }
            if let Some(reason) = libbeachcomber::key::field_error(key) {
                self.err(format!(
                    "[client.providers.{provider}] template '{addressed}': {reason}"
                ));
                continue;
            }
            if prefix.is_empty() && key == VAR_NODE {
                self.err(format!(
                    "[client.providers.{provider}] template.{VAR_NODE} is reserved: a binding \
                     the templates share is var.<name>"
                ));
                continue;
            }
            match value {
                toml::Value::Table(sub) => self.template_tree(provider, &addressed, sub),
                toml::Value::String(_) => {}
                other => self.err(format!(
                    "[client.providers.{provider}] template '{addressed}' is {}, not a value \
                     expression or a group.",
                    other.type_str()
                )),
            }
        }
    }

    /// `[daemon] plugin`: a table holding only `path`, a list of non-empty
    /// directory strings, each absolute or beginning `~/`.
    fn daemon_plugin(&mut self, plugin: &toml::Value) {
        let Some(table) = plugin.as_table() else {
            return self.err("[daemon] plugin must be a table".into());
        };
        for (key, value) in table {
            if key != "path" {
                self.err(format!("unknown key '{key}' in [daemon.plugin]"));
                continue;
            }
            let dirs: Option<Vec<&str>> = value
                .as_array()
                .and_then(|list| list.iter().map(toml::Value::as_str).collect());
            let Some(dirs) = dirs else {
                self.err("[daemon.plugin] path must be a list of directory strings".into());
                continue;
            };
            for dir in dirs {
                if dir.is_empty() {
                    self.err("[daemon.plugin] path has an empty entry".into());
                } else if !(dir.starts_with('/') || dir == "~" || dir.starts_with("~/")) {
                    self.err(format!(
                        "[daemon.plugin] path entry '{dir}' must be an absolute directory or \
                         start with ~/"
                    ));
                }
            }
        }
    }

    /// `[daemon]`'s bare keys: the list is closed, and each value has its type
    /// and range checked here, so a mistyped one is an error in the file that
    /// wrote it and never a silent fall back to the default configuration.
    /// `providers` and `plugin` are read by their own checks.
    fn daemon_bare(&mut self, daemon: &toml::Value) {
        let Some(table) = daemon.as_table() else {
            return self.err("[daemon] must be a table".into());
        };
        for (key, value) in table {
            match key.as_str() {
                "providers" | "plugin" | "persist" | "secrets" => {}
                "stats" => self.stats("[daemon] stats", "[daemon.stats] ", "[daemon.stats]", value),
                "events" => self.daemon_events(value),
                "limits" => self.daemon_limits(value),
                "http" => self.daemon_http(value),
                "socket_path" | "env_file" => match value.as_str() {
                    Some("") => self.err(format!("[daemon] {key} must not be empty")),
                    Some(path) => {
                        if let Err(e @ libbeachcomber::path::PathError::OtherUser(_)) =
                            libbeachcomber::path::expand_tilde(path, Some("/"))
                        {
                            self.err(format!("[daemon] {key} {e}"));
                        }
                    }
                    None => self.err(format!(
                        "[daemon] {key} must be a string, not {}",
                        value.type_str()
                    )),
                },
                "log_level" => {
                    if value.as_str().and_then(log_level_filter).is_none() {
                        self.err(format!(
                            "[daemon] log_level must be one of {}, got {value}",
                            LOG_LEVELS.join(", ")
                        ));
                    }
                }
                // A Source's run and a reader's wait: any duration of at
                // least 1ms.
                "budget" if value.is_table() => self.err(
                    "[daemon.budget] is removed: write [daemon] budget = \"50ms\" (a duration)"
                        .into(),
                ),
                "timeout" | "budget" => {
                    let refused = match duration_value(value) {
                        None => Some(refuse_parse(&duration_text(value))),
                        Some(d) if d.is_zero() => Some(refuse_below("1ms")),
                        Some(_) => None,
                    };
                    if let Some(why) = refused {
                        self.err(format!("[daemon] {key}: {why}"));
                    }
                }
                "provider_timeout_secs" => self.err(
                    "[daemon] provider_timeout_secs is removed: write [daemon] timeout = \"10s\" \
                     (a duration)"
                        .into(),
                ),
                "idle_shutdown_secs" => self.err(
                    "[daemon] idle_shutdown_secs is removed: write [daemon] idle_shutdown = \"5m\" \
                     (a duration)"
                        .into(),
                ),
                "watchdog_interval" | "watchdog_threshold" | "idle_shutdown" => {
                    let refused = match duration_value(value) {
                        None => Some(refuse_parse(&duration_text(value))),
                        Some(d) => whole_seconds(d).err(),
                    };
                    if let Some(why) = refused {
                        self.err(format!("[daemon] {key}: {why}"));
                    }
                }
                _ => self.err(format!("unknown key '{key}' in [daemon]")),
            }
        }
    }

    /// `[daemon.events]`: ring-buffer capacities and bounded diff budgets.
    fn daemon_events(&mut self, events: &toml::Value) {
        let Some(table) = events.as_table() else {
            return self.err("[daemon.events] must be a table".into());
        };
        for (key, value) in table {
            let max = match key.as_str() {
                "state_ring_capacity" | "stats_ring_capacity" => 65_536,
                "max_changes_per_event" => 1_024,
                "max_value_bytes" => 1_048_576,
                "max_event_bytes" => 4_194_304,
                _ => {
                    self.err(format!("unknown key '{key}' in [daemon.events]"));
                    continue;
                }
            };
            match value.as_integer() {
                Some(n) if (1..=max).contains(&n) => {}
                Some(n) => self.err(format!(
                    "[daemon.events] {key} must be between 1 and {max}, got {n}"
                )),
                None => self.err(format!(
                    "[daemon.events] {key} must be an integer, not {}",
                    value.type_str()
                )),
            }
        }
    }

    /// `[daemon.limits]`: resource and safety caps. Closed set of positive
    /// integer keys, each checked against its minimum floor.
    fn daemon_limits(&mut self, limits: &toml::Value) {
        let Some(table) = limits.as_table() else {
            return self.err("[daemon.limits] must be a table".into());
        };
        for (key, value) in table {
            let min = match key.as_str() {
                "max_read_bytes" | "max_request_bytes" | "max_http_bytes" => 1024,
                "max_connections" | "max_glob_entries" | "max_history_rows" => 1,
                "template_fuel" => 1000,
                _ => {
                    self.err(format!("unknown key '{key}' in [daemon.limits]"));
                    continue;
                }
            };
            match value.as_integer() {
                Some(n) if n >= min => {}
                Some(n) => self.err(format!(
                    "[daemon.limits] {key} must be at least {min}, got {n}"
                )),
                None => self.err(format!(
                    "[daemon.limits] {key} must be an integer, not {}",
                    value.type_str()
                )),
            }
        }
    }

    /// `[daemon.http]`: default per-host rate limiting and jitter for `_.url()`.
    fn daemon_http(&mut self, http: &toml::Value) {
        let Some(table) = http.as_table() else {
            return self.err("[daemon.http] must be a table".into());
        };
        for (key, value) in table {
            match key.as_str() {
                "rate" => match value.as_str() {
                    Some(s) => {
                        if let Err(why) = crate::boundaries::http::parse_rate(s) {
                            self.err(format!("[daemon.http] rate: {why}"));
                        }
                    }
                    None => self.err(format!(
                        "[daemon.http] rate must be a string, not {}",
                        value.type_str()
                    )),
                },
                "jitter" => match value.as_str() {
                    Some(s) => {
                        if libbeachcomber::duration::parse(s).is_none() {
                            self.err(format!("[daemon.http] jitter: {}", refuse_parse(s)));
                        }
                    }
                    None => self.err(format!(
                        "[daemon.http] jitter must be a string, not {}",
                        value.type_str()
                    )),
                },
                _ => self.err(format!("unknown key '{key}' in [daemon.http]")),
            }
        }
    }

    /// `[theme]`: declarative colour theme selector and token overrides.
    ///
    /// - `active = "<name>"`: maps to `_.theme` at this config layer's tier.
    /// - `[theme.fg]`, `[theme.json]`, `[theme.log]`, `[theme.surface]`,
    ///   `[theme.pill]`: validated via [`libbeachcomber::theme::ThemeSpec`] and
    ///   seeded at `_.theme_overrides`.
    fn theme(&mut self, value: &toml::Value) {
        let Some(table) = value.as_table() else {
            return self.err(format!("[theme] must be a table, not {}", value.type_str()));
        };
        let mut active: Option<String> = None;
        let mut spec_table = toml::Table::new();
        let before_errors = self.out.errors.len();
        for (key, sub) in table {
            match key.as_str() {
                "active" => match sub.as_str() {
                    Some(s) if !s.trim().is_empty() => active = Some(s.trim().to_string()),
                    Some(_) => self.err("[theme] active must not be empty".into()),
                    None => self.err(format!(
                        "[theme] active must be a string, not {}",
                        sub.type_str()
                    )),
                },
                "fg" | "json" | "log" | "surface" | "pill" => {
                    if sub.is_table() {
                        spec_table.insert(key.clone(), sub.clone());
                    } else {
                        self.err(format!(
                            "[theme.{key}] must be a table, not {}",
                            sub.type_str()
                        ));
                    }
                }
                other => self.err(format!("unknown key '{other}' in [theme]")),
            }
        }
        let validated_overrides: Option<serde_json::Value> = if spec_table.is_empty() {
            None
        } else {
            match toml::Value::Table(spec_table).try_into::<libbeachcomber::theme::ThemeSpec>() {
                Ok(spec) => match serde_json::to_value(&spec) {
                    Ok(serde_json::Value::Object(mut obj)) => {
                        obj.retain(
                            |_, v| !matches!(v, serde_json::Value::Object(m) if m.is_empty()),
                        );
                        (!obj.is_empty()).then_some(serde_json::Value::Object(obj))
                    }
                    Ok(_) => None,
                    Err(e) => {
                        self.err(format!("[theme]: failed to serialize theme overrides: {e}"));
                        None
                    }
                },
                Err(e) => {
                    self.err(format!("[theme]: {e}"));
                    None
                }
            }
        };
        if self.out.errors.len() > before_errors {
            return;
        }
        let mut writes = serde_json::Map::new();
        if let Some(name) = active {
            writes.insert("theme".into(), serde_json::Value::String(name));
        }
        if let Some(overrides) = validated_overrides {
            writes.insert("theme_overrides".into(), overrides);
        }
        if !writes.is_empty() {
            self.out
                .writes
                .push(("_".to_string(), serde_json::Value::Object(writes)));
        }
    }

    /// `[ditty.<name>]`: pure declarative per-ditty configuration table,
    /// seeded under `_.ditty.<name>` at this config layer's tier without
    /// requiring `comb trust`.
    fn ditty(&mut self, value: &toml::Value) {
        let Some(table) = value.as_table() else {
            return self.err(format!("[ditty] must be a table, not {}", value.type_str()));
        };
        let mut ditties = serde_json::Map::new();
        for (name, sub) in table {
            if !is_valid_ditty_config_name(name) {
                self.err(format!(
                    "[ditty.{name}] is not a valid ditty name: must be lowercase ASCII \
                     alphanumeric with '-' or '_'"
                ));
                continue;
            }
            if !sub.is_table() {
                self.err(format!(
                    "[ditty.{name}] must be a table, not {}",
                    sub.type_str()
                ));
                continue;
            }
            let table_label = format!("ditty.{name}");
            match toml_to_declarative_json(sub, &table_label, "") {
                Ok(json_val) => {
                    ditties.insert(name.clone(), json_val);
                }
                Err(msg) => self.err(msg),
            }
        }
        if !ditties.is_empty() {
            let mut root = serde_json::Map::new();
            root.insert("ditty".into(), serde_json::Value::Object(ditties));
            self.out
                .writes
                .push(("_".to_string(), serde_json::Value::Object(root)));
        }
    }

    /// A top-level table other than `client`, `daemon`, `theme`, and `ditty`: removed
    /// or never existed. The ones that held something say where it went.
    fn top_level(&mut self, key: &str, value: &toml::Value) {
        let moved = match key {
            "providers" => {
                ": a provider's settings are [daemon.providers.<p>] (the daemon's) and \
                 [client.providers.<p>] (the client's); a Source's schedule is \
                 [daemon.providers.<p>.sources.<s>] return; templates live in \
                 [client.providers.<p>] template.<leaf>, decay in \
                 [daemon.providers.<p>.cache._]"
            }
            "lifecycle" => {
                ": idle_shutdown_secs is [daemon] idle_shutdown; a Source sets its \
                 schedule on its return line"
            }
            "failback" => ": a Source sets failback on its return line",
            "tree" => ": removed, nothing reads it",
            _ => "",
        };
        if value.is_table() {
            self.err(format!("unknown table [{key}]{moved}"));
        } else {
            self.err(format!("unknown key '{key}' at the top level{moved}"));
        }
    }

    fn daemon_providers(&mut self, providers: &toml::Value) {
        let Some(providers) = providers.as_table() else {
            return self.err("[daemon.providers] must be a table".into());
        };
        for (name, provider) in providers {
            match provider_name_error("daemon.providers", name, false) {
                Some(e) => self.err(e),
                None => self.daemon_provider(name, provider),
            }
        }
    }

    /// `enabled` at `at` (`[daemon.providers.<p>]`, or a Source's table): a
    /// bool, or a table of `template` (a string) and `poll` (whole seconds).
    /// On a prototype (`abstract_of` names what it stands for) only
    /// `enabled.poll`: a switch there would switch every one.
    fn enabled(&mut self, at: &str, abstract_of: Option<(&str, &str)>, value: &toml::Value) {
        let refuse_on_abstract = |what: &str, example: &str| {
            let (kind, named) = abstract_of.unwrap_or_default();
            format!(
                "{at} {what}: the abstract {kind} applies to every {kind}: name the {kind}, \
                 {named} {what} = {example}"
            )
        };
        let Some(table) = value.as_table() else {
            if abstract_of.is_some() {
                self.err(refuse_on_abstract("enabled", "false"));
            } else if !value.is_bool() {
                self.err(format!(
                    "{at} enabled must be true or false, or a table of template and poll, not {}",
                    value.type_str()
                ));
            }
            return;
        };
        for (key, sub) in table {
            match key.as_str() {
                "template" if abstract_of.is_some() => {
                    self.err(refuse_on_abstract("enabled.template", "\"{{ … }}\""))
                }
                "template" if !sub.is_str() => self.err(format!(
                    "{at} enabled.template must be a string (a jinja line), not {}",
                    sub.type_str()
                )),
                "template" => {}
                "poll" => {
                    let refused = match duration_value(sub) {
                        None => Some(refuse_parse(&duration_text(sub))),
                        Some(d) => whole_seconds(d).err(),
                    };
                    if let Some(why) = refused {
                        self.err(format!("{at} enabled.poll: {why}"));
                    }
                }
                _ => self.err(format!(
                    "unknown key '{key}' in {}.enabled]",
                    at.trim_end_matches(']')
                )),
            }
        }
    }

    /// `[daemon.providers.<p>]` holds `cache` (which holds only `_`, which
    /// holds only `decay`), `sources`, the provider's lines: `template`,
    /// `result` and `return`, each a string, and `enabled` ([`Self::enabled`]).
    fn daemon_provider(&mut self, name: &str, value: &toml::Value) {
        let Some(table) = value.as_table() else {
            return self.err(format!("[daemon.providers.{name}] must be a table"));
        };
        let namespace = if name == "_" {
            crate::cache::facet_of("*", libbeachcomber::key::Facet::Cache)
        } else {
            crate::cache::facet_of(name, libbeachcomber::key::Facet::Cache)
        };
        for (key, sub) in table {
            if key == "sources" {
                self.sources(name, sub);
                continue;
            }
            if key == "enabled" {
                let abstract_of = (name == "_").then_some(("provider", "[daemon.providers.<p>]"));
                self.enabled(&format!("[daemon.providers.{name}]"), abstract_of, sub);
                continue;
            }
            if matches!(key.as_str(), "template" | "data" | "return") {
                if !sub.is_str() {
                    self.err(format!(
                        "[daemon.providers.{name}] {key} must be a string (a jinja line), not {}",
                        sub.type_str()
                    ));
                }
                continue;
            }
            if key == "result" {
                match sub {
                    toml::Value::String(_) => {}
                    toml::Value::Table(fields) => {
                        for (field, val) in fields {
                            if let Some(reason) = libbeachcomber::key::field_error(field) {
                                self.err(format!(
                                    "[daemon.providers.{name}] result.{field}: field name: {reason}"
                                ));
                            } else if !val.is_str() {
                                self.err(format!(
                                    "[daemon.providers.{name}] result.{field} must be a string (a jinja line), not {}",
                                    val.type_str()
                                ));
                            }
                        }
                    }
                    other => {
                        self.err(format!(
                            "[daemon.providers.{name}] result must be a string or table of jinja lines, not {}",
                            other.type_str()
                        ));
                    }
                }
                continue;
            }
            if key != "cache" {
                self.err(format!("unknown key '{key}' in [daemon.providers.{name}]"));
                continue;
            }
            let Some(cache) = sub.as_table() else {
                self.err(format!("[daemon.providers.{name}.cache] must be a table"));
                continue;
            };
            for (key, sub) in cache {
                if key != "_" {
                    self.err(format!(
                        "unknown key '{key}' in [daemon.providers.{name}.cache]"
                    ));
                    continue;
                }
                let Some(proto) = sub.as_table() else {
                    self.err(format!("[daemon.providers.{name}.cache._] must be a table"));
                    continue;
                };
                for (key, sub) in proto {
                    match key.as_str() {
                        "decay" => {
                            if let toml::Value::Integer(n) = sub
                                && (1..=MAX_DECAY).contains(n)
                            {
                                self.out.writes.push((
                                    namespace.clone(),
                                    serde_json::json!({"_": {"decay": n}}),
                                ));
                            } else {
                                self.err(decay_error(
                                    &format!("{namespace}._.decay"),
                                    &sub.to_string(),
                                ));
                            }
                        }
                        "watch" => {
                            let Some(watch_tbl) = sub.as_table() else {
                                self.err(format!(
                                    "[daemon.providers.{name}.cache._.watch] must be a table"
                                ));
                                continue;
                            };
                            for (wkey, wval) in watch_tbl {
                                if wkey != "ttl" {
                                    self.err(format!(
                                        "unknown key '{wkey}' in [daemon.providers.{name}.cache._.watch]"
                                    ));
                                } else if let Some(s) = wval.as_str()
                                    && let Some(secs) = crate::config::parse_duration(s)
                                        .map(|d| d.as_secs())
                                        .filter(|&s| s >= 1)
                                {
                                    self.out.writes.push((
                                        namespace.clone(),
                                        serde_json::json!({"_": {"watch": {"ttl": secs}}}),
                                    ));
                                } else {
                                    self.err(format!(
                                        "{namespace}._.watch.ttl must be a duration of at least 1s (got {wval})"
                                    ));
                                }
                            }
                        }
                        "memo" => {
                            let Some(memo_tbl) = sub.as_table() else {
                                self.err(format!(
                                    "[daemon.providers.{name}.cache._.memo] must be a table"
                                ));
                                continue;
                            };
                            for (mkey, mval) in memo_tbl {
                                if mkey != "lru" {
                                    self.err(format!(
                                        "unknown key '{mkey}' in [daemon.providers.{name}.cache._.memo]"
                                    ));
                                } else if let toml::Value::Integer(n) = mval
                                    && (0..=crate::cache::MAX_MEMO_LRU as i64).contains(n)
                                {
                                    self.out.writes.push((
                                        namespace.clone(),
                                        serde_json::json!({"_": {"memo": {"lru": n}}}),
                                    ));
                                } else {
                                    self.err(format!(
                                        "{namespace}._.memo.lru must be an integer from 0 to {} (got {mval})",
                                        crate::cache::MAX_MEMO_LRU
                                    ));
                                }
                            }
                        }
                        _ => {
                            self.err(format!(
                                "unknown key '{key}' in [daemon.providers.{name}.cache._]"
                            ));
                        }
                    }
                }
            }
        }
    }
}

impl Reader {
    /// `[daemon.providers.<p>.sources]`: a table of Source tables, `_` the
    /// prototype. The abstract provider has only the abstract Source.
    fn sources(&mut self, provider: &str, value: &toml::Value) {
        let at = format!("[daemon.providers.{provider}.sources]");
        let Some(sources) = value.as_table() else {
            return self.err(format!("{at} must be a table"));
        };
        for (name, source) in sources {
            if provider == "_" && name != "_" {
                self.err(format!(
                    "{at} holds only '_' (the abstract Source): '{name}' would be a Source of \
                     every provider"
                ));
                continue;
            }
            if let Some(reason) = libbeachcomber::key::name_error(name) {
                self.err(format!("invalid Source name '{name}' in {at}: {reason}"));
                continue;
            }
            self.source(provider, name, source);
        }
    }

    /// `[daemon.providers.<p>.sources.<s>]` holds `root`, `data`, `result`
    /// (a line, or a table of field lines) and `return`; each a string;
    /// `enabled`, as a provider's ([`Self::enabled`]); `persist`
    /// ([`Self::source_persist`]) and `stats` ([`Self::stats`]).
    fn source(&mut self, provider: &str, name: &str, value: &toml::Value) {
        let at = format!("[daemon.providers.{provider}.sources.{name}]");
        let Some(table) = value.as_table() else {
            return self.err(format!("{at} must be a table"));
        };
        for (key, line) in table {
            if key == "enabled" {
                let abstract_of =
                    (name == "_").then_some(("Source", "[daemon.providers.<p>.sources.<s>]"));
                self.enabled(&at, abstract_of, line);
                continue;
            }
            if key == "persist" {
                self.source_persist(&at, line);
                continue;
            }
            if key == "stats" {
                let table = format!("{}.stats]", &at[..at.len() - 1]);
                self.stats(
                    &format!("{at} stats"),
                    &format!("{at} stats."),
                    &table,
                    line,
                );
                continue;
            }
            match (key.as_str(), line) {
                ("root" | "data" | "return", toml::Value::String(_)) => {}
                ("result", toml::Value::String(_)) => {}
                ("result", toml::Value::Table(fields)) => {
                    for (field, line) in fields {
                        if !line.is_str() {
                            self.err(format!(
                                "{at} result.{field} must be a string (a jinja line), not {}",
                                line.type_str()
                            ));
                        }
                    }
                }
                ("root" | "data" | "return", other) => self.err(format!(
                    "{at} {key} must be a string (a jinja line), not {}",
                    other.type_str()
                )),
                ("result", other) => self.err(format!(
                    "{at} result must be a string or a table of field lines, not {}",
                    other.type_str()
                )),
                _ => self.err(format!("unknown key '{key}' in {at}")),
            }
        }
    }

    /// `[daemon.providers.<p>.sources.<s>] persist`: `true`, `false`, a store
    /// name string, or a table `{store?, max_rows?, max_age?, dedupe?, fields?, exclude?}`.
    fn source_persist(&mut self, at: &str, value: &toml::Value) {
        match value {
            toml::Value::Boolean(_) => {}
            toml::Value::String(s) if !s.trim().is_empty() => {}
            toml::Value::String(_) => {
                self.err(format!("{at} persist store name must not be empty"));
            }
            toml::Value::Table(tbl) => {
                for (k, v) in tbl {
                    match (k.as_str(), v) {
                        ("store", toml::Value::String(s)) if !s.trim().is_empty() => {}
                        ("store", toml::Value::String(_)) => {
                            self.err(format!("{at} persist.store must not be empty"));
                        }
                        ("store", other) => self.err(format!(
                            "{at} persist.store must be a string, not {}",
                            other.type_str()
                        )),
                        ("max_rows", toml::Value::Integer(n)) if *n >= 0 => {}
                        ("max_rows", toml::Value::Integer(_)) => {
                            self.err(format!("{at} persist.max_rows must be non-negative"));
                        }
                        ("max_rows", other) => self.err(format!(
                            "{at} persist.max_rows must be an integer, not {}",
                            other.type_str()
                        )),
                        ("max_age", toml::Value::String(s)) => {
                            if let Err(e) = crate::config::parse_max_age(s) {
                                self.err(format!("{at} persist.max_age: {e}"));
                            }
                        }
                        ("max_age", other) => self.err(format!(
                            "{at} persist.max_age must be a string, not {}",
                            other.type_str()
                        )),
                        ("dedupe", toml::Value::Boolean(_)) => {}
                        ("dedupe", other) => self.err(format!(
                            "{at} persist.dedupe must be a boolean, not {}",
                            other.type_str()
                        )),
                        ("fields" | "exclude", toml::Value::Array(items)) => {
                            for item in items {
                                if !item.is_str() {
                                    self.err(format!(
                                        "{at} persist.{k} entries must be strings, not {}",
                                        item.type_str()
                                    ));
                                }
                            }
                        }
                        ("fields" | "exclude", other) => self.err(format!(
                            "{at} persist.{k} must be an array of strings, not {}",
                            other.type_str()
                        )),
                        _ => self.err(format!(
                            "unknown key '{k}' in {}.persist]",
                            &at[..at.len() - 1]
                        )),
                    }
                }
            }
            other => self.err(format!(
                "{at} persist must be true, false, a store name, or a table, not {}",
                other.type_str()
            )),
        }
    }
}

impl Reader {
    /// `[daemon.stats]`, or a Source's `stats` table (`whole` and `table`
    /// name it; each error about a key is `{lead}{key}`): `slow_ms` (a duration), `history`
    /// (a bool), `store` (a store name), and the retention keys `max_rows`,
    /// `max_age` and `dedupe`, as `persist` takes them.
    fn stats(&mut self, whole: &str, lead: &str, table: &str, value: &toml::Value) {
        let Some(tbl) = value.as_table() else {
            return self.err(format!("{whole} must be a table, not {}", value.type_str()));
        };
        for (k, v) in tbl {
            let refused = match (k.as_str(), v) {
                ("slow_ms", toml::Value::String(s))
                    if crate::config::parse_duration(s).is_some() =>
                {
                    None
                }
                ("slow_ms", other) => Some(format!(": {}", refuse_parse(&duration_text(other)))),
                ("history" | "dedupe", toml::Value::Boolean(_)) => None,
                ("history" | "dedupe", other) => {
                    Some(format!(" must be a boolean, not {}", other.type_str()))
                }
                ("store", toml::Value::String(s)) if !s.trim().is_empty() => None,
                ("store", toml::Value::String(_)) => Some(" must not be empty".into()),
                ("store", other) => Some(format!(" must be a string, not {}", other.type_str())),
                ("max_rows", toml::Value::Integer(n)) if *n >= 0 => None,
                ("max_rows", toml::Value::Integer(_)) => Some(" must be non-negative".into()),
                ("max_rows", other) => {
                    Some(format!(" must be an integer, not {}", other.type_str()))
                }
                ("max_age", toml::Value::String(s)) => crate::config::parse_max_age(s)
                    .err()
                    .map(|e| format!(": {e}")),
                ("max_age", other) => Some(format!(" must be a string, not {}", other.type_str())),
                _ => {
                    self.err(format!("unknown key '{k}' in {table}"));
                    continue;
                }
            };
            if let Some(why) = refused {
                self.err(format!("{lead}{k}{why}"));
            }
        }
    }
}

/// Read one layer: the file it came from (for the label) and its parsed TOML.
pub fn read(file: &Path, layer: &toml::Value) -> Seeded {
    read_labelled(Config::error_label(file), layer)
}

/// [`read`] for a layer with a label of its own: a configuration built in
/// memory corresponds to no file.
pub fn read_labelled(label: String, layer: &toml::Value) -> Seeded {
    let mut r = Reader {
        label,
        out: Seeded::default(),
    };
    let Some(top) = layer.as_table() else {
        r.err("top-level value must be a table".into());
        return r.out;
    };
    for (key, value) in top {
        match key.as_str() {
            "client" => r.client(value),
            "daemon" => {
                r.daemon_bare(value);
                if let Some(providers) = value.get("providers") {
                    r.daemon_providers(providers);
                }
                if let Some(plugin) = value.get("plugin") {
                    r.daemon_plugin(plugin);
                }
            }
            "theme" => r.theme(value),
            "ditty" => r.ditty(value),
            other => r.top_level(other, value),
        }
    }
    r.out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_text(text: &str) -> Seeded {
        read(Path::new("/f.toml"), &toml::from_str(text).unwrap())
    }

    #[test]
    fn a_template_leaf_or_group_named_underscore_is_refused() {
        let read = read_text("[client.providers.q]\ntemplate.g._ = 'x'\ntemplate.ok = 'y'\n");
        assert_eq!(read.errors.len(), 1, "{:?}", read.errors);
        assert!(
            read.errors[0].contains("template 'g._'"),
            "{:?}",
            read.errors
        );
    }

    /// A macro library is a string named by the name rule; anything else is
    /// a load error naming it, and only what is one is kept.
    #[test]
    fn a_macro_is_a_string_named_by_the_name_rule() {
        let read = read_text(
            "[client.providers.p]\nmacro.ok = '{% macro m() %}{% endmacro %}'\nmacro.n = 1\n\
             macro.t = {}\nmacro.\"a.b\" = 'x'\n\n[client.providers.q]\nmacro = 'x'\n",
        );
        assert_eq!(
            read.errors,
            [
                "config(/f.toml): [client.providers.p] macro['a.b'] is not a library name: a \
                 name is non-empty, holds no ':', '.', '[', ']' or '*', and does not start \
                 with '/', '~' or '<'",
                "config(/f.toml): [client.providers.p] macro.n must be a string (a macro library)",
                "config(/f.toml): [client.providers.p] macro.t must be a string (a macro library)",
                "config(/f.toml): [client.providers.q] macro must be a table of macro \
                 libraries (macro.<name> = '''{% macro … %}''')",
            ]
        );
        assert_eq!(
            read.macros,
            [(
                "p".to_string(),
                serde_json::json!({"ok": "{% macro m() %}{% endmacro %}"})
                    .as_object()
                    .unwrap()
                    .clone()
            )]
        );
        assert!(read.writes.is_empty(), "the seeding writes it, once linted");
        assert_eq!(
            read_text("[daemon.providers.p]\nmacro.x = 'x'\n").errors,
            ["config(/f.toml): unknown key 'macro' in [daemon.providers.p]"],
            "macros are the client's alone"
        );
    }

    #[test]
    fn an_unknown_stats_key_is_an_error() {
        assert_eq!(
            read_text("[daemon.stats]\nslow = '1s'\n").errors,
            ["config(/f.toml): unknown key 'slow' in [daemon.stats]"]
        );
        assert_eq!(
            read_text("[daemon.providers.p.sources.s.stats]\nfields = []\n").errors,
            ["config(/f.toml): unknown key 'fields' in [daemon.providers.p.sources.s.stats]"]
        );
        assert_eq!(
            read_text("[daemon]\nstats = true\n").errors,
            ["config(/f.toml): [daemon] stats must be a table, not boolean"]
        );
        assert!(
            read_text(
                "[daemon.stats]\nslow_ms = '500ms'\nhistory = false\nstore = 'x'\nmax_rows = 9\n\
                 max_age = 'unlimited'\ndedupe = true\n\
                 [daemon.providers._.sources._.stats]\nslow_ms = '2s'\n"
            )
            .errors
            .is_empty()
        );
    }

    #[test]
    fn a_mistyped_slow_ms_is_an_error() {
        assert_eq!(
            read_text("[daemon.stats]\nslow_ms = 'soon'\nhistory = 'yes'\n").errors,
            [
                "config(/f.toml): [daemon.stats] history must be a boolean, not string".to_string(),
                format!(
                    "config(/f.toml): [daemon.stats] slow_ms: {}",
                    refuse_parse("soon")
                ),
            ]
        );
        assert_eq!(
            read_text("[daemon.providers.p.sources.s.stats]\nslow_ms = 5\nmax_age = 'x'\n")
                .errors
                .len(),
            2
        );
    }

    #[test]
    fn underscore_prefixed_providers_are_banned_in_daemon_and_client() {
        let d = read_text(
            "[daemon.providers._evil.sources.s]\ndata = '{{ 1 }}'\nresult.x = '{{ data }}'\n",
        );
        assert_eq!(d.errors.len(), 1, "{:?}", d.errors);
        assert!(
            d.errors[0].contains("_evil") && d.errors[0].contains("reserved"),
            "{:?}",
            d.errors
        );

        let c = read_text("[client.providers._hidden]\ntemplate.x = '1'\n");
        assert_eq!(c.errors.len(), 1, "{:?}", c.errors);
        assert!(
            c.errors[0].contains("_hidden") && c.errors[0].contains("reserved"),
            "{:?}",
            c.errors
        );

        // Abstract prototype `[daemon.providers._]` and `[client.providers._]` remain allowed.
        let proto = read_text(
            "[daemon.providers._.cache._]\ndecay = 4\n[client.providers._.var]\nsep = ' '\n",
        );
        assert!(proto.errors.is_empty(), "{:?}", proto.errors);
    }

    #[test]
    fn theme_root_table_validates_and_seeds_under_self_provider() {
        let ok = read_text(
            r##"
[theme]
active = "monokai"

[theme.fg]
accent = "#66d9ef"
muted = "dim"

[theme.surface]
stripe = "#272822"
"##,
        );
        assert!(ok.errors.is_empty(), "{:?}", ok.errors);
        assert_eq!(ok.writes.len(), 1);
        assert_eq!(ok.writes[0].0, "_");
        assert_eq!(ok.writes[0].1["theme"], "monokai");
        assert_eq!(ok.writes[0].1["theme_overrides"]["fg"]["accent"], "#66d9ef");
        assert_eq!(
            ok.writes[0].1["theme_overrides"]["surface"]["stripe"],
            "#272822"
        );
        assert!(ok.writes[0].1["theme_overrides"].get("json").is_none());

        // Rejects unknown key, invalid color token, and `dim` background.
        let bad_key = read_text("[theme]\nbogus = 1\n");
        assert!(!bad_key.errors.is_empty());
        assert!(bad_key.writes.is_empty());

        let bad_color = read_text("[theme.fg]\naccent = 'not-a-color'\n");
        assert!(!bad_color.errors.is_empty());
        assert!(bad_color.writes.is_empty());

        let bad_bg = read_text("[theme.surface]\nstripe = 'dim'\n");
        assert!(!bad_bg.errors.is_empty());
        assert!(bad_bg.writes.is_empty());
    }

    #[test]
    fn ditty_root_table_validates_and_seeds_under_self_provider() {
        let ok = read_text(
            r#"
[ditty.tail]
lines = 200
max_scan_bytes = 2097152
follow = true
ratio = 0.5
tags = ["app", "err"]

[ditty.tail.format]
prefix = ">>"
"#,
        );
        assert!(ok.errors.is_empty(), "{:?}", ok.errors);
        assert_eq!(ok.writes.len(), 1);
        assert_eq!(ok.writes[0].0, "_");
        assert_eq!(ok.writes[0].1["ditty"]["tail"]["lines"], 200);
        assert_eq!(ok.writes[0].1["ditty"]["tail"]["max_scan_bytes"], 2097152);
        assert_eq!(ok.writes[0].1["ditty"]["tail"]["follow"], true);
        assert_eq!(ok.writes[0].1["ditty"]["tail"]["format"]["prefix"], ">>");

        // Rejects non-table [ditty], invalid ditty name, non-table [ditty.<name>], and datetime.
        assert!(!read_text("ditty = 1\n").errors.is_empty());
        assert!(!read_text("[ditty._evil]\nx = 1\n").errors.is_empty());
        assert!(!read_text("[ditty.BadName]\nx = 1\n").errors.is_empty());
        assert!(!read_text("[ditty]\ntail = 123\n").errors.is_empty());
        assert!(
            !read_text("[ditty.tail]\nwhen = 2026-01-01T00:00:00Z\n")
                .errors
                .is_empty()
        );
    }

    #[test]
    fn daemon_events_validates_bounds_types_and_unknown_keys() {
        let ok = read_text(
            "[daemon.events]\n\
             state_ring_capacity = 65536\n\
             stats_ring_capacity = 65536\n\
             max_changes_per_event = 1024\n\
             max_value_bytes = 1048576\n\
             max_event_bytes = 4194304\n",
        );
        assert!(ok.errors.is_empty(), "{:?}", ok.errors);

        let min_ok = read_text(
            "[daemon.events]\n\
             state_ring_capacity = 1\n\
             stats_ring_capacity = 1\n\
             max_changes_per_event = 1\n\
             max_value_bytes = 1\n\
             max_event_bytes = 1\n",
        );
        assert!(min_ok.errors.is_empty(), "{:?}", min_ok.errors);

        let zero = read_text(
            "[daemon.events]\n\
             state_ring_capacity = 0\n\
             stats_ring_capacity = 0\n\
             max_changes_per_event = 0\n\
             max_value_bytes = 0\n\
             max_event_bytes = 0\n",
        );
        assert_eq!(zero.errors.len(), 5, "{:?}", zero.errors);
        assert!(zero.errors.iter().all(|e| e.contains("between 1 and")));

        let over = read_text(
            "[daemon.events]\n\
             state_ring_capacity = 65537\n\
             stats_ring_capacity = 65537\n\
             max_changes_per_event = 1025\n\
             max_value_bytes = 1048577\n\
             max_event_bytes = 4194305\n",
        );
        assert_eq!(over.errors.len(), 5, "{:?}", over.errors);
        assert!(over.errors.iter().all(|e| e.contains("between 1 and")));

        let bad_type = read_text("[daemon.events]\nstate_ring_capacity = 'big'\n");
        assert_eq!(bad_type.errors.len(), 1, "{:?}", bad_type.errors);
        assert!(bad_type.errors[0].contains("must be an integer"));

        let not_table = read_text("[daemon]\nevents = true\n");
        assert_eq!(not_table.errors.len(), 1, "{:?}", not_table.errors);
        assert!(not_table.errors[0].contains("must be a table"));

        let unknown = read_text("[daemon.events]\nbogus = 10\n");
        assert_eq!(
            unknown.errors,
            ["config(/f.toml): unknown key 'bogus' in [daemon.events]"]
        );
    }
}

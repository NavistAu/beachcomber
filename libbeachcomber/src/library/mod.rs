//! The template library: every filter and function a template can call, in one
//! table.
//!
//! [`ITEMS`] is the registry. Each item names itself, says whether it is a
//! filter, a function or both, says what it needs ([`Tier`]) and carries the
//! function that installs it. The engine builders install by tier, and a
//! surface that must do no IO (a provider's lines, a decorator render) is a
//! reading of the same table ([`Surface`], [`first_refused`]): no second list
//! of what is available where exists.
//!
//! The items live in modules by what they work on: [`style`] (colour, text),
//! [`number`] (numbers shown), [`data`] (objects and lists), [`path`] (path text), [`fs`] (files) and
//! [`parse`] (text to data), [`icons`] (Nerd Fonts glyphs), [`memo`] (a leaf's memo), [`check`] (`which`, `pgrep`, `listening`), [`host`] (`_.os`, `_.net`). `exec` is bound to a
//! render's process rules and lives in [`crate::engine`]; `url` and `plugin`
//! live in the daemon.

pub mod absent;
pub mod bar;
pub mod check;
pub mod data;
pub mod docs;
mod entropy;
pub mod exit;
pub mod fs;
pub mod hash;
pub mod history;
pub mod host;
pub mod icons;
pub mod log;
pub mod measure;
pub mod memo;
pub mod number;
pub mod parse;
pub mod path;
pub mod spark;
pub mod style;
pub mod time;

pub use docs::{DocInventory, DocItem, FILTERS, FUNCTIONS, TESTS, doc_inventory};

use crate::engine::op_error;
use minijinja::value::{Enumerator, Kwargs, Object, ObjectRepr, Rest, Value as MjValue};
use minijinja::{Environment, Error, State};
use std::collections::BTreeMap;
use std::sync::Arc;

/// What an item reads, and so where it may run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    /// Its arguments, and the render `env` for `~` and the colour depth.
    Pure,
    /// The render's clock, time zone or randomness.
    Clock,
    /// Files.
    Io,
    /// Processes. A client render gates it on `allow_exec`.
    Exec,
    /// The memo of the template leaf being rendered (`cache`, `watch`,
    /// `ttl`): a client template's alone. On a Source's lines they are a load
    /// error, and `watch` and `ttl` on a `return` are the decorators.
    Memo,
    /// The network and plugins: only the daemon has them.
    Daemon,
}

/// Where a template runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    /// The client: a template leaf, `-f`, `comb eval`, `status` rows, SDKs.
    Client,
    /// A Source's `root`, `data` and `result` lines.
    Source,
    /// A provider's `template`, `result` and `return` lines.
    Provider,
    /// The decorator render of a Source's `return`.
    Decorator,
    /// A provider's `enabled.template`: polled in the daemon, so it may read
    /// files and the clock but runs nothing.
    Check,
}

impl Tier {
    /// Whether an item of this tier is available on `surface`. A client's
    /// [`Tier::Daemon`] items exist only to refuse clearly: not available; so
    /// do the [`Tier::Memo`] items of a Source's lines, which share the
    /// client's builder.
    pub fn available(self, surface: Surface) -> bool {
        matches!(
            (self, surface),
            (Tier::Pure, _)
                | (
                    Tier::Clock | Tier::Io | Tier::Exec,
                    Surface::Client | Surface::Source
                )
                | (Tier::Clock | Tier::Io, Surface::Check)
                | (Tier::Memo, Surface::Client)
                | (Tier::Daemon, Surface::Source)
        )
    }
}

/// How an item is called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    Filter,
    Function,
    /// Both spellings of one item (`merge`, `exec`, `execa`).
    Both,
    /// A value under `_`, read and not called (`_.os.name`, `_.net.route`).
    Value,
}

/// One entry of the library.
pub struct Item {
    pub name: &'static str,
    pub form: Form,
    pub tier: Tier,
    /// Installs the item into an environment. What it reads of the render is
    /// the render's context at the call ([`crate::engine::ctx`]).
    add: fn(&mut Environment<'_>),
}

macro_rules! item {
    ($name:literal, $form:ident, $tier:ident, $add:expr) => {
        Item {
            name: $name,
            form: Form::$form,
            tier: Tier::$tier,
            add: $add,
        }
    };
}

/// Every item of the library, and the only list of them.
pub const ITEMS: &[Item] = &[
    item!("truncate", Filter, Pure, measure::add_truncate),
    item!("width", Filter, Pure, measure::add_width),
    item!("pad", Filter, Pure, measure::add_pad),
    item!("hash", Filter, Pure, hash::add_hash),
    item!("b64encode", Filter, Pure, hash::add_b64encode),
    item!("b64decode", Filter, Pure, hash::add_b64decode),
    item!("spark", Function, Pure, spark::add_spark),
    item!("values", Filter, Pure, history::add_values),
    item!("avg", Filter, Pure, history::add_avg),
    item!("delta", Filter, Pure, history::add_delta),
    item!("rate", Filter, Pure, history::add_rate),
    item!("ramp", Filter, Pure, number::add_ramp),
    item!("pct", Filter, Pure, number::add_pct),
    item!("compact", Filter, Pure, number::add_compact),
    item!("bytes", Filter, Pure, number::add_bytes),
    item!("rand", Function, Clock, number::add_rand),
    item!("choice", Filter, Clock, number::add_choice),
    item!("floor", Filter, Pure, number::add_floor),
    item!("ceil", Filter, Pure, number::add_ceil),
    item!("fg", Filter, Pure, style::add_fg),
    item!("bg", Filter, Pure, style::add_bg),
    item!("bold", Filter, Pure, style::add_bold),
    item!("dim", Filter, Pure, style::add_dim),
    item!("italic", Filter, Pure, style::add_italic),
    item!("underline", Filter, Pure, style::add_underline),
    item!("invert", Filter, Pure, style::add_invert),
    item!("hyperlink", Function, Pure, style::add_hyperlink),
    item!("icon", Function, Pure, icons::add_icon),
    item!("file_icon", Function, Pure, icons::add_file_icon),
    item!("bar", Function, Pure, bar::add_bar),
    item!("expanduser", Filter, Pure, path::add_expanduser),
    item!("ext", Filter, Pure, path::add_ext),
    item!("relpath", Filter, Pure, path::add_relpath),
    item!("shorten_path", Filter, Pure, path::add_shorten_path),
    item!("basename", Filter, Pure, path::add_basename),
    item!("dirname", Filter, Pure, path::add_dirname),
    item!("pluck", Filter, Pure, data::add_pluck),
    item!("merge", Both, Pure, data::add_merge),
    item!("log", Function, Pure, log::add_log),
    item!("fail", Function, Pure, log::add_fail),
    item!("map", Filter, Pure, data::add_map),
    item!("pick", Filter, Pure, data::add_pick),
    item!("omit", Filter, Pure, data::add_omit),
    item!("clamp", Filter, Pure, data::add_clamp),
    item!("truthy", Filter, Pure, data::add_truthy),
    item!("fmt", Filter, Pure, data::add_fmt),
    item!("exit", Both, Pure, exit::add_exit),
    item!("self", Function, Pure, add_self),
    // Read once per process, so it is the same on every read.
    item!("os", Value, Pure, host::add_os),
    item!("now", Function, Clock, time::add_now),
    item!("strftime", Filter, Clock, time::add_strftime),
    item!("fromiso", Filter, Clock, time::add_fromiso),
    item!("ago", Filter, Clock, time::add_ago),
    item!("spinner", Function, Clock, time::add_spinner),
    item!("seconds", Filter, Pure, time::add_seconds),
    item!("duration", Filter, Pure, time::add_duration),
    item!("fromjson", Filter, Pure, parse::add_fromjson),
    item!("fromini", Filter, Pure, parse::add_fromini),
    item!("fromtoml", Filter, Pure, parse::add_fromtoml),
    item!("fromyaml", Filter, Pure, parse::add_fromyaml),
    item!("regex_search", Filter, Pure, parse::add_regex_search),
    item!("regex_replace", Filter, Pure, parse::add_regex_replace),
    item!("read", Filter, Io, fs::add_read),
    item!("stat", Filter, Io, fs::add_stat),
    item!("realpath", Filter, Io, fs::add_realpath),
    item!("glob", Filter, Io, fs::add_glob),
    item!("lup", Function, Io, fs::add_lup),
    item!("which", Filter, Io, check::add_which),
    item!("pgrep", Filter, Io, check::add_pgrep),
    item!("listening", Filter, Io, check::add_listening),
    item!("net", Value, Io, host::add_net),
    item!("history", Function, Io, history::add_history),
    item!("persist", Filter, Io, memo::add_persist),
    item!("exec", Both, Exec, crate::engine::add_exec),
    item!("execa", Both, Exec, crate::engine::add_execa),
    item!("watch", Filter, Memo, memo::add_watch),
    item!("ttl", Filter, Memo, memo::add_ttl),
    item!("cache", Filter, Memo, memo::add_cache),
    item!("url", Function, Daemon, add_url_refusal),
    item!("plugin", Function, Daemon, add_plugin_refusal),
    item!("secret", Function, Daemon, add_secret_refusal),
    item!("sql", Function, Daemon, add_sql_refusal),
];

/// The item called `name`.
pub fn item(name: &str) -> Option<&'static Item> {
    ITEMS.iter().find(|i| i.name == name)
}

/// Install every item of `tier` into `env`.
pub(crate) fn install(env: &mut Environment<'_>, tier: Tier) {
    for item in ITEMS.iter().filter(|i| i.tier == tier) {
        (item.add)(env);
    }
}

/// Every item called as a function, or read as a value, reached through `_`
/// only: `_.lup(...)`, `_.log.warn(...)`, `_.os.name`. A bare name in a
/// template is a provider; a filter form (`| exec`, `| merge`) stays bare,
/// filters having names of their own.
pub fn functions() -> impl Iterator<Item = &'static Item> {
    ITEMS.iter().filter(|i| i.form != Form::Filter)
}

/// The `_` global: the library's functions, by name, and on a line whose
/// context says more of itself (`_.name`), that too. A method call runs the
/// function of that name.
#[derive(Debug, Clone, Default)]
pub struct Underscore {
    functions: Arc<BTreeMap<String, MjValue>>,
    own: BTreeMap<String, MjValue>,
}

impl Object for Underscore {
    fn repr(self: &Arc<Self>) -> ObjectRepr {
        ObjectRepr::Map
    }

    fn get_value(self: &Arc<Self>, key: &MjValue) -> Option<MjValue> {
        let key = key.as_str()?;
        self.own
            .get(key)
            .or_else(|| self.functions.get(key))
            .cloned()
    }

    fn enumerate(self: &Arc<Self>) -> Enumerator {
        let keys: Vec<MjValue> = self
            .own
            .keys()
            .chain(self.functions.keys())
            .map(|k| MjValue::from(k.as_str()))
            .collect();
        Enumerator::Values(keys)
    }

    fn call_method(
        self: &Arc<Self>,
        state: &mut State<'_, '_>,
        method: &str,
        args: &[MjValue],
    ) -> Result<MjValue, Error> {
        match self.functions.get(method) {
            Some(function) => function.call(state, args),
            None => Err(op_error(format!("_.{method} is unknown"))),
        }
    }
}

/// Move each function `env` holds as a bare global under its `_`, which is
/// made when there is none. A builder calls it after installing, and again
/// after it adds or replaces one (the daemon's `url`, a provider's `merge`).
pub fn gather(env: &mut Environment<'_>) {
    let mut gathered = underscore_of(env)
        .map(|u| (*u.functions).clone())
        .unwrap_or_default();
    for item in functions() {
        let found = env.globals().find(|(n, _)| *n == item.name).map(|(_, v)| v);
        if let Some(value) = found {
            env.remove_global(item.name);
            gathered.insert(item.name.to_string(), value);
        }
    }
    env.add_global(
        "_",
        MjValue::from_object(Underscore {
            functions: Arc::new(gathered),
            own: BTreeMap::new(),
        }),
    );
}

fn underscore_of(env: &Environment<'_>) -> Option<Underscore> {
    let (_, value) = env.globals().find(|(n, _)| *n == "_")?;
    value.downcast_object_ref::<Underscore>().cloned()
}

/// `env`'s `_` with `own` besides: a line's context binds it as `_`, which
/// hides the global, so it carries the functions too.
pub fn underscore_with(env: &Environment<'_>, own: &[(&str, MjValue)]) -> MjValue {
    let mut u = underscore_of(env).unwrap_or_default();
    u.own = own
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect();
    MjValue::from_object(u)
}

/// The first item `used` reports a use of that `surface` may not call.
pub fn first_refused(surface: Surface, used: impl Fn(&str) -> bool) -> Option<&'static Item> {
    ITEMS
        .iter()
        .find(|i| !i.tier.available(surface) && used(i.name))
}

/// `_.self()` returns `{ key, provider, facet, field, path }` for the current
/// template evaluation target from [`crate::engine::ctx`].
fn add_self(env: &mut Environment<'_>) {
    env.add_function(
        "self",
        |args: Rest<MjValue>, kwargs: Kwargs| -> Result<MjValue, Error> {
            if !args.is_empty() || kwargs.args().next().is_some() {
                return Err(op_error("self(): takes no arguments"));
            }
            let ctx = crate::engine::ctx();
            let origin = ctx.origin();
            let (key, provider, facet, field) = match origin {
                Some(ref raw) => match crate::key::split_key(raw) {
                    Ok((head, field)) => match crate::key::split_facet(head) {
                        Ok((provider, facet)) => (
                            Some(raw.as_str()),
                            Some(provider),
                            facet.map(|f| f.canonical_name()),
                            Some(field),
                        ),
                        Err(_) => (Some(raw.as_str()), None, None, None),
                    },
                    Err(_) => (Some(raw.as_str()), None, None, None),
                },
                None => (None, None, None, None),
            };
            let path = ctx.cwd.as_ref().map(|p| p.to_string_lossy().into_owned());
            Ok(minijinja::context! {
                key => key,
                provider => provider,
                facet => facet,
                field => field,
                path => path,
            })
        },
    );
}

/// A client has no `url` or `plugin`: it says why, rather than "unknown
/// function". The daemon's environment replaces both.
fn add_url_refusal(env: &mut Environment<'_>) {
    env.add_function(
        "url",
        |_: Rest<MjValue>, _: Kwargs| -> Result<MjValue, Error> {
            Err(op_error("_.url() runs only in a Source's lines"))
        },
    );
}

fn add_plugin_refusal(env: &mut Environment<'_>) {
    env.add_function(
        "plugin",
        |_: Rest<MjValue>, _: Kwargs| -> Result<MjValue, Error> {
            Err(op_error("_.plugin() runs only in a Source's lines"))
        },
    );
}

fn add_secret_refusal(env: &mut Environment<'_>) {
    env.add_function(
        "secret",
        |_: Rest<MjValue>, _: Kwargs| -> Result<MjValue, Error> {
            Err(op_error("_.secret() runs only in a Source's lines"))
        },
    );
}

fn add_sql_refusal(env: &mut Environment<'_>) {
    env.add_function(
        "sql",
        |_: Rest<MjValue>, _: Kwargs| -> Result<MjValue, Error> {
            Err(op_error("_.sql() runs only in a Source's lines"))
        },
    );
}

/// What an item gives when it has nothing to give: undefined, so `| default(x)`
/// fires and `~` joins it as nothing.
pub(crate) const UNDEFINED: MjValue = MjValue::UNDEFINED;

/// Whether `v` is absent: undefined or `none`.
pub(crate) fn is_absent(v: &MjValue) -> bool {
    v.is_undefined() || v.is_none()
}

/// Whether `v` is absent, or the empty string. The parse and path filters read
/// `''` as absent.
/// The arguments of a call, as `name(a, b=..)` writes them: up to `N`
/// positional, each also givable by the keyword in `names`, none twice, no
/// other keyword. Too many, a repeat or an unknown keyword is an error
/// `name(): ...`.
pub(crate) fn arguments<const N: usize>(
    name: &str,
    args: &[MjValue],
    kwargs: &Kwargs,
    names: [&str; N],
) -> Result<[Option<MjValue>; N], Error> {
    if args.len() > N {
        return Err(op_error(format!(
            "{name}(): takes at most {N} argument{} ({})",
            if N == 1 { "" } else { "s" },
            names.join(", ")
        )));
    }
    let mut out: [Option<MjValue>; N] = std::array::from_fn(|i| args.get(i).cloned());
    for (i, key) in names.iter().enumerate() {
        if let Some(v) = kwargs.get::<Option<MjValue>>(key)? {
            if out[i].is_some() {
                return Err(op_error(format!("{name}(): {key} given twice")));
            }
            out[i] = Some(v);
        }
    }
    kwargs.assert_all_used().map_err(|_| {
        op_error(format!(
            "{name}(): unknown argument (takes {})",
            names.join(", ")
        ))
    })?;
    Ok(out)
}

/// A whole number argument.
pub(crate) fn whole(name: &str, what: &str, v: &MjValue) -> Result<i64, Error> {
    v.as_i64()
        .filter(|_| !is_absent(v))
        .ok_or_else(|| op_error(format!("{name}(): {what} must be a whole number")))
}

pub(crate) fn is_absent_text(v: &MjValue) -> bool {
    is_absent(v) || v.as_str() == Some("")
}

/// `v` as the text a text filter works on: a string is itself, a number or a
/// bool is its text, anything else is an error `name(): ...`.
pub(crate) fn text(name: &str, v: &MjValue) -> Result<String, Error> {
    use minijinja::value::ValueKind;
    match v.kind() {
        ValueKind::String => Ok(v.as_str().unwrap_or_default().to_string()),
        // A bool reads `True`/`False`, as minijinja's own `~` and `string` print it.
        ValueKind::Number | ValueKind::Bool => Ok(v.to_string()),
        ValueKind::Seq | ValueKind::Iterable => {
            Err(op_error(format!("{name}(): expected text, not a list")))
        }
        ValueKind::Map => Err(op_error(format!("{name}(): expected text, not a map"))),
        _ => Err(op_error(format!("{name}(): expected text"))),
    }
}

/// `v` as a number, or an error `name(): <what> <v> is not a number`.
pub(crate) fn number(name: &str, what: &str, v: &MjValue) -> Result<f64, Error> {
    use minijinja::value::ValueKind;
    match v.kind() {
        ValueKind::Number => f64::try_from(v.clone())
            .map_err(|_| op_error(format!("{name}(): {what} {v} is not a number"))),
        _ => Err(op_error(format!("{name}(): {what} {v} is not a number"))),
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use crate::engine::{EngineCtx, engine_env, with_ctx};
    use minijinja::value::{Serde, Value as MjValue};
    use std::collections::HashMap;
    use std::sync::Arc;

    pub fn ctx_with(env: &[(&str, &str)], cwd: Option<&std::path::Path>) -> Arc<EngineCtx> {
        let mut map = HashMap::from([("PATH".to_string(), "/usr/bin:/bin".to_string())]);
        map.extend(env.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        Arc::new(EngineCtx {
            env: map,
            cwd: cwd.map(Into::into),
            allow_exec: true,
            ..Default::default()
        })
    }

    pub fn eval_in(ctx: Arc<EngineCtx>, expr: &str) -> Result<String, String> {
        let env = engine_env();
        let compiled = env.compile_expression(expr).map_err(|e| e.to_string())?;
        let value = with_ctx(ctx, || {
            compiled.eval(MjValue::from(Serde(serde_json::json!({}))))
        })
        .map_err(|e| e.to_string())?;
        Ok(value.to_string())
    }

    /// The expression's value as compact JSON (keys sorted).
    pub fn eval_json(expr: &str) -> String {
        let value = with_ctx(ctx_with(&[], None), || {
            engine_env()
                .compile_expression(expr)
                .unwrap()
                .eval(MjValue::from(Serde(serde_json::json!({}))))
                .unwrap()
        });
        serde_json::to_string(&value).unwrap()
    }

    pub fn eval(expr: &str) -> Result<String, String> {
        eval_in(ctx_with(&[], None), expr)
    }

    /// `expr` with `vars` as the render's environment and its clock at `now`
    /// milliseconds since the epoch.
    pub fn eval_at(now: u64, vars: &[(&str, &str)], expr: &str) -> Result<String, String> {
        let mut ctx = ctx_with(vars, None);
        Arc::get_mut(&mut ctx).unwrap().now =
            std::time::UNIX_EPOCH + std::time::Duration::from_millis(now);
        eval_in(ctx, expr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{engine_env, pure_engine_env};
    use minijinja::ErrorKind;

    fn has_filter(env: &Environment<'_>, name: &str) -> bool {
        env.empty_state()
            .apply_filter(name, &[])
            .map_or_else(|e| e.kind() != ErrorKind::UnknownFilter, |_| true)
    }

    /// Whether `env`'s `_` has `name`; no function is a bare global.
    fn has_function(env: &Environment<'_>, name: &str) -> bool {
        assert!(!env.globals().any(|(n, _)| n == name), "{name} is bare");
        env.globals()
            .find(|(n, _)| *n == "_")
            .and_then(|(_, u)| u.get_attr(name).ok())
            .is_some_and(|f| !f.is_undefined())
    }

    fn present(env: &Environment<'_>, item: &Item) -> bool {
        match item.form {
            Form::Filter => has_filter(env, item.name),
            Form::Function | Form::Value => has_function(env, item.name),
            Form::Both => has_filter(env, item.name) && has_function(env, item.name),
        }
    }

    fn absent(env: &Environment<'_>, item: &Item) -> bool {
        match item.form {
            Form::Filter => !has_filter(env, item.name),
            Form::Function | Form::Value => !has_function(env, item.name),
            Form::Both => !has_filter(env, item.name) && !has_function(env, item.name),
        }
    }

    #[test]
    fn every_item_is_on_its_surfaces_and_refused_elsewhere() {
        let pure = pure_engine_env();
        let client = engine_env();
        for item in ITEMS {
            // The pure builder is the provider and decorator surfaces.
            for surface in [Surface::Provider, Surface::Decorator] {
                if item.tier.available(surface) {
                    assert!(present(&pure, item), "{} missing on {surface:?}", item.name);
                } else {
                    assert!(absent(&pure, item), "{} leaked onto {surface:?}", item.name);
                }
            }
            // The client's builder has every item, and so the daemon's, which
            // extends it: what one of them may not call is a clear refusal.
            assert!(
                present(&client, item),
                "{} missing on the client",
                item.name
            );
            match item.tier {
                Tier::Daemon => {
                    assert!(!item.tier.available(Surface::Client));
                    assert!(item.tier.available(Surface::Source), "{}", item.name);
                    let err = client
                        .compile_expression(&format!("_.{}()", item.name))
                        .unwrap()
                        .eval(())
                        .unwrap_err()
                        .to_string();
                    assert!(
                        err.contains(&format!("_.{}() runs only in a Source's lines", item.name)),
                        "{err}"
                    );
                }
                // A render with no memo frames is the daemon's.
                Tier::Memo => {
                    assert!(item.tier.available(Surface::Client), "{}", item.name);
                    assert!(!item.tier.available(Surface::Source), "{}", item.name);
                    let err = client
                        .compile_expression(&format!("1 | {}", item.name))
                        .unwrap()
                        .eval(())
                        .unwrap_err()
                        .to_string();
                    assert!(
                        err.contains(&format!(
                            "{}(): a client template's filter; a Source's records are the daemon's",
                            item.name
                        )),
                        "{err}"
                    );
                }
                _ => {
                    assert!(item.tier.available(Surface::Client), "{}", item.name);
                    assert!(item.tier.available(Surface::Source), "{}", item.name);
                }
            }
        }
    }

    /// Every error an item raises for bad input reads `name(): why`.
    #[test]
    fn every_error_is_name_then_why() {
        use super::testing::eval;
        for (name, bad) in [
            ("truncate", "[1] | truncate(3)"),
            ("fg", "'x' | fg('nope')"),
            ("bg", "'x' | bg('nope')"),
            ("bold", "{} | bold"),
            ("dim", "[1] | dim"),
            ("basename", "[1] | basename"),
            ("dirname", "{} | dirname"),
            ("pluck", "{} | pluck('a[')"),
            ("map", "{'a': 1} | map(attribute='x')"),
            ("fromtoml", "'a = ' | fromtoml"),
            ("fromyaml", "'a: [1' | fromyaml"),
            ("regex_search", "'a' | regex_search('(')"),
            ("regex_replace", "'a' | regex_replace('(', 'x')"),
            ("expanduser", "'~bob' | expanduser"),
            ("ext", "[1] | ext"),
            ("relpath", "'/a' | relpath"),
            ("shorten_path", "'/a' | shorten_path(-1)"),
            ("stat", "[1] | stat"),
            ("realpath", "[1] | realpath"),
            ("glob", "'[' | glob"),
            ("hash", "'x' | hash('nope')"),
            ("b64encode", "[1] | b64encode"),
            ("b64decode", "'!' | b64decode"),
            ("spark", "_.spark(5)"),
            ("icon", "_.icon('nope')"),
            ("ramp", "1 | ramp([2, 1], [1, 2, 3])"),
            ("pct", "'x' | pct"),
            ("compact", "'x' | compact"),
            ("bytes", "-1 | bytes"),
            ("rand", "_.rand(5, 1)"),
            ("choice", "{} | choice"),
            ("floor", "'x' | floor"),
            ("ceil", "'x' | ceil"),
            ("pick", "[1] | pick('a')"),
            ("omit", "[1] | omit('a')"),
            ("clamp", "'x' | clamp(0, 1)"),
            ("truthy", "'maybe' | truthy"),
            ("fmt", "'x' | fmt(1)"),
            ("fromjson", "'{' | fromjson"),
            ("fromini", "[1] | fromini"),
            ("read", "[1] | read"),
            ("lup", "_.lup('x', files=true, dirs=true)"),
            ("bar", "_.bar(-1)"),
            ("exec", "_.exec(1)"),
            ("execa", "_.execa(1)"),
            ("cache", "1 | cache"),
            ("watch", "1 | watch"),
            ("ttl", "1 | ttl"),
            ("persist", "1 | persist(max_rows=-1)"),
            ("history", "_.history()"),
            ("values", "5 | values"),
            ("avg", "5 | avg"),
            ("delta", "5 | delta"),
            ("rate", "[] | rate(per='0s')"),
            ("which", "[1] | which"),
            ("pgrep", "'(' | pgrep(regex=true)"),
            ("listening", "'nope' | listening"),
            ("self", "_.self(1)"),
        ] {
            let err = eval(bad).unwrap_err();
            let why = err.strip_prefix("invalid operation: ").unwrap_or(&err);
            assert!(
                why.starts_with(&format!("{name}(): ")),
                "{name}: `{bad}` gave `{err}`"
            );
        }
    }

    #[test]
    fn a_name_is_listed_once() {
        for item in ITEMS {
            assert_eq!(
                ITEMS.iter().filter(|i| i.name == item.name).count(),
                1,
                "{} listed twice",
                item.name
            );
            assert_eq!(super::item(item.name).unwrap().name, item.name);
        }
    }

    #[test]
    fn first_refused_reads_the_tier_table() {
        let used = |n: &str| n == "read" || n == "dirname";
        assert_eq!(first_refused(Surface::Provider, used).unwrap().name, "read");
        assert!(first_refused(Surface::Source, used).is_none());
        assert!(first_refused(Surface::Decorator, |n| n == "dirname").is_none());
    }

    #[test]
    fn minijinja_builtins_still_work_on_the_pure_env() {
        let env = pure_engine_env();
        let out = env
            .render_str(
                "{{ missing | default('fallback') }} {{ s | upper }}",
                minijinja::context!(s => "abc"),
            )
            .unwrap();
        assert_eq!(out, "fallback ABC");
    }

    #[test]
    fn doc_inventory_matches_registered_items() {
        use std::collections::BTreeSet;

        let env = engine_env();
        let inv = doc_inventory();

        // Expected sets from ITEMS.
        let expected_filters: BTreeSet<&str> = ITEMS
            .iter()
            .filter(|i| matches!(i.form, Form::Filter | Form::Both))
            .map(|i| i.name)
            .collect();
        let expected_functions: BTreeSet<&str> = ITEMS
            .iter()
            .filter(|i| matches!(i.form, Form::Function | Form::Both | Form::Value))
            .map(|i| i.name)
            .collect();

        // Check no duplicates and non-empty fields in FUNCTIONS, FILTERS, TESTS.
        let mut seen_filters = BTreeSet::new();
        for item in inv.filters {
            assert!(!item.name.is_empty(), "empty filter name");
            assert!(!item.signature.is_empty(), "{}: empty signature", item.name);
            assert!(!item.summary.is_empty(), "{}: empty summary", item.name);
            assert!(
                seen_filters.insert(item.name),
                "duplicate filter in FILTERS: {}",
                item.name
            );
            assert!(
                has_filter(&env, item.name),
                "documented filter '{}' is not registered on Environment",
                item.name
            );
        }
        assert_eq!(
            seen_filters, expected_filters,
            "FILTERS metadata does not match registered filter items"
        );

        let mut seen_functions = BTreeSet::new();
        for item in inv.functions {
            assert!(!item.name.is_empty(), "empty function name");
            assert!(!item.signature.is_empty(), "{}: empty signature", item.name);
            assert!(!item.summary.is_empty(), "{}: empty summary", item.name);
            assert!(
                seen_functions.insert(item.name),
                "duplicate function in FUNCTIONS: {}",
                item.name
            );
            assert!(
                has_function(&env, item.name),
                "documented function '{}' is not registered under `_` on Environment",
                item.name
            );
        }
        assert_eq!(
            seen_functions, expected_functions,
            "FUNCTIONS metadata does not match registered function/value items"
        );

        // Verify every documented custom test is actually registered on the Environment.
        let mut seen_tests = BTreeSet::new();
        for item in inv.tests {
            assert!(!item.name.is_empty(), "empty test name");
            assert!(!item.signature.is_empty(), "{}: empty signature", item.name);
            assert!(!item.summary.is_empty(), "{}: empty summary", item.name);
            assert!(
                seen_tests.insert(item.name),
                "duplicate test in TESTS: {}",
                item.name
            );
            let exists = env
                .empty_state()
                .perform_test(item.name, &[MjValue::from(1)])
                .map_or_else(|e| e.kind() != ErrorKind::UnknownTest, |_| true);
            assert!(
                exists,
                "documented test '{}' is not registered on Environment",
                item.name
            );
        }
    }

    #[test]
    fn underscore_self_returns_target_context() {
        use super::testing::{ctx_with, eval_in};
        use std::path::Path;

        let ctx = ctx_with(&[], Some(Path::new("/tmp/ws")));
        ctx.set_origin(Some("git:template.branch".to_string()));
        assert_eq!(
            eval_in(ctx.clone(), "_.self().key").unwrap(),
            "git:template.branch"
        );
        assert_eq!(eval_in(ctx.clone(), "_.self().provider").unwrap(), "git");
        assert_eq!(eval_in(ctx.clone(), "_.self().facet").unwrap(), "template");
        assert_eq!(eval_in(ctx.clone(), "_.self().field").unwrap(), "branch");
        assert_eq!(eval_in(ctx, "_.self().path").unwrap(), "/tmp/ws");

        let empty = ctx_with(&[], None);
        assert_eq!(
            eval_in(empty.clone(), "_.self().provider is none").unwrap(),
            "True"
        );
        assert_eq!(eval_in(empty, "_.self().path is none").unwrap(), "True");
    }
}

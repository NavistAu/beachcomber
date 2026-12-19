//! Excision: a configuration error costs exactly what it breaks
//! (DEC-261123071611).
//!
//! Every configuration error names what it is about, `config(<file>): [table]
//! key: …`, the one form every error takes ([`super::Config::locate`]). The
//! unit an error names is taken out of the file it names, and the rest of the
//! configuration runs:
//!
//! - a file that cannot be read, parsed or migrated: the whole file;
//! - a Source, `[daemon.providers.<p>.sources.<s>]`, whatever in it is wrong;
//! - any other table or key an error names, whole: one client template leaf
//!   (`[client.providers.<p>] template.<leaf>`), one macro library, one var, one
//!   provider line (`[daemon.providers.<p>] result`), one `[daemon]` setting
//!   (its default applies).
//!
//! What reads an excised unit is not excised with it: a template reading
//! `comb.<p>` of an excised Source, a `sources.<s>()` call, an import of an
//! excised library fails or reads absent where it is used, as it would for a
//! provider that was never configured.
//!
//! An error whose text names nothing smaller in its file takes the whole
//! file; one that names no file at all cannot be located, so it is a refusal
//! ([`super::Config::refusals`]). Every error a check makes should name its
//! `[table] key`: in a test build a message that does not is a panic, so a
//! new error site cannot quietly cost a whole file ([`allow_fallback`]).
//!
//! On a reload a unit that breaks keeps its last good definition, when the
//! configuration in force has one at the same place in the same file: it is
//! grafted from there (`kept`). A unit with none, new or already excised, is
//! excised.

use std::path::PathBuf;

/// The layers of a configuration, in composition order.
pub type Layers = Vec<(PathBuf, toml::Value)>;

/// One error, and what it took out of the configuration in force.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Excision {
    /// The error, as every surface shows it.
    pub error: String,
    pub unit: Unit,
    /// A reload kept the unit's last good definition in its place.
    pub kept: bool,
}

/// What an error names.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Unit {
    /// A whole file, by its label (`config(<file>)`).
    File(String),
    /// A table or key of the file labelled `label`, by its path from the root.
    At { label: String, path: Vec<String> },
    /// The error names the file labelled so, and nothing smaller in it: the
    /// whole file is taken out.
    Whole(String),
    /// The error names no file: it cannot be excised, and stops a start.
    Unnamed,
}

/// Whether a test means to make an error that names no unit (the fallback
/// is what it tests). Set once per process: nextest runs each test in its own.
#[cfg(any(test, feature = "test-helpers"))]
static FALLBACK_ALLOWED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Let this process's errors fall back to a whole file or a refusal without
/// the test-build panic ([`Unit::of`]).
#[cfg(any(test, feature = "test-helpers"))]
pub fn allow_fallback() {
    FALLBACK_ALLOWED.store(true, std::sync::atomic::Ordering::Relaxed);
}

impl Unit {
    /// The unit `error` names (see the module docs).
    pub fn of(error: &str) -> Unit {
        let unit = match split_label(error) {
            None => Unit::Unnamed,
            Some((label, message)) => match named_path(message) {
                Some(path) => Unit::At {
                    label: label.to_string(),
                    path: source_unit(path),
                },
                None => Unit::Whole(label.to_string()),
            },
        };
        // The guard: an error a check makes names its `[table] key`.
        #[cfg(any(test, feature = "test-helpers"))]
        if !matches!(unit, Unit::At { .. })
            && !FALLBACK_ALLOWED.load(std::sync::atomic::Ordering::Relaxed)
        {
            panic!(
                "a configuration error names no `[table] key`, so it would cost {}: {error}",
                match unit {
                    Unit::Unnamed => "a refusal to start",
                    _ => "its whole file",
                }
            );
        }
        unit
    }

    /// The unit as a reader looks for it: `the template scanline.cache_hit`,
    /// `the Source git.status`, `[daemon] log_level`, `the file config(…)`.
    pub fn describe(&self) -> String {
        let Unit::At { path, .. } = self else {
            return match self {
                Unit::File(label) => format!("the file {label}"),
                Unit::Whole(label) => {
                    format!("the file {label}, as the error names nothing smaller in it")
                }
                _ => "nothing".into(),
            };
        };
        let s: Vec<&str> = path.iter().map(String::as_str).collect();
        let address = |segments: &[&str]| libbeachcomber::key::format_address(segments);
        match s.as_slice() {
            ["daemon", "providers", p, "sources", source, ..] => {
                format!("the Source {p}.{source}")
            }
            [
                "daemon",
                "providers",
                p,
                line @ ("template" | "data" | "result" | "return"),
            ] => {
                format!("the {line} line of provider {p}")
            }
            ["daemon", "providers", p, rest @ ..] if !rest.is_empty() => {
                format!("[daemon.providers.{p}] {}", address(rest))
            }
            ["client", "providers", p, "template", leaf @ ..] if !leaf.is_empty() => {
                format!("the template {p}.{}", address(leaf))
            }
            ["client", "providers", p, "macro", name] => {
                format!("the macro library {p}:macro.{name}")
            }
            ["client", "providers", p, "var", name] => format!("the var {p}.var.{name}"),
            ["daemon", "watchdog_interval" | "watchdog_threshold"] => {
                "the watchdog ([daemon] watchdog_interval and watchdog_threshold: off)".into()
            }
            ["daemon", key] => format!("[daemon] {key} (its default applies)"),
            [] => "nothing".into(),
            [one] => format!("[{one}]"),
            [table @ .., key] => format!("[{}] {key}", table.join(".")),
        }
    }
}

impl Excision {
    /// The one line every surface shows for it: the error, then what it cost.
    pub fn line(&self) -> String {
        match (&self.unit, self.kept) {
            (Unit::Unnamed, _) => format!(
                "{} (refused: the error names no file, so nothing can be excised for it)",
                self.error
            ),
            (unit, true) => format!(
                "{} (kept: {}, its last good definition)",
                self.error,
                unit.describe()
            ),
            (unit, false) => format!("{} (excised: {})", self.error, unit.describe()),
        }
    }

    /// Whether a read of `field` (segments below the provider) of `provider`
    /// may be missing what this took out, or be answered by what it kept: a
    /// template leaf on its own path, any other unit of the provider or of the
    /// prototype `_` anywhere in it.
    pub fn covers(&self, provider: &str, field: &[String]) -> bool {
        let Unit::At { path, .. } = &self.unit else {
            return false;
        };
        let s: Vec<&str> = path.iter().map(String::as_str).collect();
        match s.as_slice() {
            [root @ ("daemon" | "client"), "providers", p, rest @ ..]
                if *p == provider || *p == "_" =>
            {
                match rest {
                    ["template", leaf @ ..] if *root == "client" => {
                        let n = leaf.len().min(field.len());
                        leaf[..n].iter().zip(&field[..n]).all(|(a, b)| *a == b)
                    }
                    _ => true,
                }
            }
            _ => false,
        }
    }

    /// Whether this took out `provider`'s Source `source`.
    pub fn is_source(&self, provider: &str, source: &str) -> bool {
        matches!(&self.unit, Unit::At { path, .. }
            if !self.kept && path.len() == 5 && path[0] == "daemon" && path[2] == provider
                && path[3] == "sources" && path[4] == source)
    }

    /// Whether this took out anything under `[daemon.providers.<provider>]`.
    pub fn is_under_provider(&self, provider: &str) -> bool {
        matches!(&self.unit, Unit::At { path, .. }
            if path.len() > 3 && path[0] == "daemon" && path[1] == "providers" && path[2] == provider)
    }
}

/// `config(<file>)` and the message after it.
fn split_label(error: &str) -> Option<(&str, &str)> {
    let rest = error.strip_prefix("config(")?;
    let close = rest.find("): ")?;
    Some((&error[..close + "config()".len()], &rest[close + 3..]))
}

/// The path from the root that `message` names: `[table] key …`, `unknown
/// key 'k' in [table]`, `unknown table [t]`, `unknown key 'k' at the top
/// level`, `invalid provider name 'n' in [table]`.
fn named_path(message: &str) -> Option<Vec<String>> {
    let table = |t: &str| -> Vec<String> { t.split('.').map(str::to_string).collect() };
    if let Some(rest) = message.strip_prefix("unknown key '") {
        let (key, rest) = rest.split_once('\'')?;
        if rest.starts_with(" at the top level") {
            return Some(vec![key.to_string()]);
        }
        let mut path = table(rest.strip_prefix(" in [")?.split_once(']')?.0);
        path.push(key.to_string());
        return Some(path);
    }
    if let Some(rest) = message.strip_prefix("unknown table [") {
        return Some(table(rest.split_once(']')?.0));
    }
    if let Some(rest) = message.strip_prefix("invalid provider name '") {
        let (name, rest) = rest.split_once('\'')?;
        let mut path = table(rest.strip_prefix(" in [")?.split_once(']')?.0);
        path.push(name.to_string());
        return Some(path);
    }
    // `git:cache._.decay must be …`, `git:cache._.watch.ttl must be …`,
    // `git:cache._.memo.lru must be …` (`*:cache` for the prototype `_`).
    for (suffix, tail) in [
        (":cache._.decay ", &["decay"][..]),
        (":cache._.watch.ttl ", &["watch", "ttl"][..]),
        (":cache._.memo.lru ", &["memo", "lru"][..]),
    ] {
        if let Some((provider, rest)) = message.split_once(suffix)
            && !provider.contains(' ')
            && rest.starts_with("must")
        {
            let provider = if provider == "*" { "_" } else { provider };
            let mut path = ["daemon", "providers", provider, "cache", "_"]
                .map(str::to_string)
                .to_vec();
            path.extend(tail.iter().map(|s| (*s).to_string()));
            return Some(path);
        }
    }
    let (t, tail) = message.strip_prefix('[')?.split_once(']')?;
    let mut path = table(t);
    path.extend(key_token(tail.trim_start()));
    Some(path)
}

/// The words an error says of its table itself, never a key of it.
const WORDS: [&str; 6] = ["must", "has", "is", "holds", "takes", "cannot"];

/// The key a `[table] …` message goes on to name: `template.cache_hit:`,
/// `log_level must …`, `template 'a.b' is …` (a key quoted as written). A
/// word about the table itself names none.
fn key_token(tail: &str) -> Vec<String> {
    let mut depth = 0;
    let end = tail
        .char_indices()
        .find(|&(_, c)| {
            match c {
                '[' => depth += 1,
                ']' => depth -= 1,
                _ => {}
            }
            depth == 0 && (c == ':' || c == ' ')
        })
        .map_or(tail.len(), |(i, _)| i);
    let token = &tail[..end];
    if token.is_empty() || WORDS.contains(&token) {
        return Vec::new();
    }
    let mut path = libbeachcomber::key::parse_address(token)
        .unwrap_or_else(|| token.split('.').map(str::to_string).collect());
    // `template 'grp.leaf' is …`: the leaf as the error quotes it.
    if let Some(quoted) = tail[end..]
        .strip_prefix(" '")
        .and_then(|r| r.split_once('\'').map(|(q, _)| q))
    {
        path.extend(quoted.split('.').map(str::to_string));
    }
    path
}

/// A Source is one unit: whatever in it is wrong takes the Source.
fn source_unit(mut path: Vec<String>) -> Vec<String> {
    if path.len() > 5 && path[0] == "daemon" && path[1] == "providers" && path[3] == "sources" {
        path.truncate(5);
    }
    path
}

/// The paths that go with `path`: itself, and for either watchdog setting
/// both, which mean something only together.
fn together(path: &[String]) -> Vec<Vec<String>> {
    const WATCHDOG: [&str; 2] = ["watchdog_interval", "watchdog_threshold"];
    match path {
        [daemon, key] if daemon == "daemon" && WATCHDOG.contains(&key.as_str()) => WATCHDOG
            .iter()
            .map(|k| vec!["daemon".to_string(), k.to_string()])
            .collect(),
        _ => vec![path.to_vec()],
    }
}

fn get<'v>(node: &'v toml::Value, path: &[String]) -> Option<&'v toml::Value> {
    path.iter().try_fold(node, |n, k| n.get(k.as_str()))
}

/// Take the node at `path` out, and each table above it that it leaves
/// empty: a table that held only what was excised says nothing.
fn remove(node: &mut toml::Value, path: &[String]) -> bool {
    let Some((first, rest)) = path.split_first() else {
        return false;
    };
    let Some(table) = node.as_table_mut() else {
        return false;
    };
    if rest.is_empty() {
        return table.remove(first).is_some();
    }
    let Some(child) = table.get_mut(first) else {
        return false;
    };
    let removed = remove(child, rest);
    if removed && child.as_table().is_some_and(toml::Table::is_empty) {
        table.remove(first);
    }
    removed
}

fn set(node: &mut toml::Value, path: &[String], value: toml::Value) {
    let Some((last, parents)) = path.split_last() else {
        return;
    };
    let mut at = node;
    for k in parents {
        let Some(table) = at.as_table_mut() else {
            return;
        };
        at = table
            .entry(k.clone())
            .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    }
    if let Some(table) = at.as_table_mut() {
        table.insert(last.clone(), value);
    }
}

/// The path of the unit `path` names that `layer` holds: the path itself, or,
/// for an error about a key of a table that is not one (`[daemon.providers.p]
/// must be a table`), the deepest node on it that is not a table. `None` when
/// the layer holds no such unit: a leaf a provider's `template` line made, an
/// error located in another file. Those are left to the check that found
/// them, which keeps them out of what it builds.
fn held(layer: &toml::Value, path: &[String]) -> Option<Vec<String>> {
    if get(layer, path).is_some() {
        return Some(path.to_vec());
    }
    (1..path.len())
        .rev()
        .find(|&n| get(layer, &path[..n]).is_some_and(|v| !v.is_table()))
        .map(|n| path[..n].to_vec())
}

/// Record what each of `errors` takes out of `layers`, and take it out: from
/// the file it names, or in its place the unit's definition in `last`'s layer
/// of that file (a reload's last good one), at most once per unit. Whether any
/// layer changed, so the configuration must be composed and checked again.
pub fn apply(
    layers: &mut Layers,
    errors: &[String],
    last: Option<&Layers>,
    excised: &mut Vec<Excision>,
) -> bool {
    let label_of = |file: &PathBuf| super::Config::error_label(file);
    let mut changed = false;
    for error in errors {
        let mut unit = Unit::of(error);
        let mut kept = false;
        if let Unit::Whole(label) = &unit
            && let Some(index) = layers.iter().position(|(f, _)| label_of(f) == *label)
        {
            let grafted_before = excised.iter().any(|x| x.kept && x.unit == unit);
            let old = last
                .filter(|_| !grafted_before)
                .and_then(|last| last.iter().find(|(f, _)| *f == layers[index].0))
                .map(|(_, old)| old.clone());
            match old {
                Some(old) if old != layers[index].1 => {
                    layers[index].1 = old;
                    kept = true;
                }
                _ => {
                    layers.remove(index);
                }
            }
            changed = true;
            if grafted_before {
                excised.retain(|x| !(x.kept && x.unit == unit));
            }
        }
        let place = match &unit {
            Unit::At { label, path } => layers
                .iter()
                .position(|(f, _)| label_of(f) == *label)
                .and_then(|i| Some((i, held(&layers[i].1, path)?))),
            _ => None,
        };
        if let Some((index, at)) = place {
            if let Unit::At { path, .. } = &mut unit {
                *path = at.clone();
            }
            let grafted_before = excised.iter().any(|x| x.kept && x.unit == unit);
            let old = last
                .filter(|_| !grafted_before)
                .and_then(|last| last.iter().find(|(f, _)| *f == layers[index].0))
                .map(|(_, old)| old);
            let good = old.and_then(|old| get(old, &at)).cloned();
            let layer = &mut layers[index].1;
            match good {
                Some(value) if get(layer, &at) != Some(&value) => {
                    // `at` is among them.
                    for path in together(&at) {
                        match old.and_then(|old| get(old, &path)).cloned() {
                            Some(value) => set(layer, &path, value),
                            None => {
                                remove(layer, &path);
                            }
                        }
                    }
                    kept = true;
                    changed = true;
                }
                _ => {
                    for path in together(&at) {
                        changed |= remove(layer, &path);
                    }
                }
            }
            // A graft that broke again is excised now: the earlier record goes.
            if grafted_before {
                excised.retain(|x| !(x.kept && x.unit == unit));
            }
        }
        excised.push(Excision {
            error: error.clone(),
            unit,
            kept,
        });
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(label: &str, path: &[&str]) -> Unit {
        Unit::At {
            label: label.into(),
            path: path.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn each_error_form_names_its_unit() {
        let f = "config(~/c.toml)";
        for (error, path) in [
            (
                "[client.providers.s] template.cache_hit: now() is now _.now()",
                &["client", "providers", "s", "template", "cache_hit"][..],
            ),
            (
                "[client.providers.s] template['a b']: syntax error",
                &["client", "providers", "s", "template", "a b"],
            ),
            (
                "[client.providers.s] template 'grp.x' is integer, not a value expression",
                &["client", "providers", "s", "template", "grp", "x"],
            ),
            (
                "[client.providers.s] macro.usage: a macro library prints nothing",
                &["client", "providers", "s", "macro", "usage"],
            ),
            (
                "[daemon.providers.p.sources.s] data: unknown name 'nope'",
                &["daemon", "providers", "p", "sources", "s"],
            ),
            (
                "[daemon.providers.p] result: syntax error",
                &["daemon", "providers", "p", "result"],
            ),
            (
                "[daemon] log_level must be one of error, got 5",
                &["daemon", "log_level"],
            ),
            (
                "[daemon.providers.p] must be a table",
                &["daemon", "providers", "p"],
            ),
            ("unknown key 'x' in [daemon]", &["daemon", "x"]),
            (
                "unknown key 'x' in [daemon.providers.p.sources.s.enabled]",
                &["daemon", "providers", "p", "sources", "s"],
            ),
            ("unknown table [providers]: moved", &["providers"]),
            ("unknown key 'tree' at the top level", &["tree"]),
            (
                "invalid provider name 'a.b' in [client.providers]",
                &["client", "providers", "a.b"],
            ),
            (
                "git:cache._.decay must be an integer from 1 to 16 (got 0)",
                &["daemon", "providers", "git", "cache", "_", "decay"],
            ),
            (
                "*:cache._.decay must be an integer from 1 to 16 (got 0)",
                &["daemon", "providers", "_", "cache", "_", "decay"],
            ),
            (
                "[daemon.providers.git] template: gave a value, not a table",
                &["daemon", "providers", "git", "template"],
            ),
        ] {
            assert_eq!(Unit::of(&format!("{f}: {error}")), at(f, path), "{error}");
        }
    }

    /// An error that names nothing smaller than its file takes the file, or
    /// on a reload keeps the file's last layer; one that names no file is a
    /// refusal.
    #[test]
    fn an_error_naming_no_unit_falls_back_safe() {
        allow_fallback();
        assert_eq!(
            Unit::of("config: the composed configuration does not load"),
            Unit::Unnamed
        );
        let unnamed = Excision {
            error: "config: x".into(),
            unit: Unit::Unnamed,
            kept: false,
        };
        assert!(
            unnamed
                .line()
                .ends_with("(refused: the error names no file, so nothing can be excised for it)")
        );

        let (a, b) = (PathBuf::from("/a.toml"), PathBuf::from("/b.toml"));
        let label = super::super::Config::error_label(&a);
        let error = format!("{label}: something went wrong");
        assert_eq!(Unit::of(&error), Unit::Whole(label.clone()));
        let fresh = || {
            vec![
                (
                    a.clone(),
                    layer("[client.providers.s.template]\nt = 'now'\n"),
                ),
                (b.clone(), layer("[client.providers.u.template]\nt = 'b'\n")),
            ]
        };
        let mut layers = fresh();
        let mut excised = Vec::new();
        assert!(apply(
            &mut layers,
            std::slice::from_ref(&error),
            None,
            &mut excised
        ));
        assert_eq!(layers.len(), 1, "the file goes, the other stays");
        assert_eq!(layers[0].0, b);
        assert!(excised[0].line().contains(
            "(excised: the file config(/a.toml), as the error names nothing smaller in it)"
        ));

        let last = vec![(
            a.clone(),
            layer("[client.providers.s.template]\nt = 'then'\n"),
        )];
        let mut layers = fresh();
        let mut excised = Vec::new();
        assert!(apply(&mut layers, &[error], Some(&last), &mut excised));
        assert_eq!(
            layers[0].1, last[0].1,
            "a reload keeps the file's last layer"
        );
        assert!(excised[0].kept);

        let config = crate::config::Config::from_toml("[daemon]\n");
        let mut config = config;
        config.excise(&["config: nothing to name".to_string()]);
        assert_eq!(
            config.refusals(),
            vec!["config: nothing to name".to_string()]
        );
    }

    #[test]
    fn a_unit_is_described_as_a_reader_looks_for_it() {
        let f = "config(~/c.toml)";
        let described = |path: &[&str]| at(f, path).describe();
        assert_eq!(
            described(&["client", "providers", "s", "template", "cache_hit"]),
            "the template s.cache_hit"
        );
        assert_eq!(
            described(&["daemon", "providers", "git", "sources", "status"]),
            "the Source git.status"
        );
        assert_eq!(
            described(&["daemon", "log_level"]),
            "[daemon] log_level (its default applies)"
        );
        assert_eq!(Unit::File(f.into()).describe(), format!("the file {f}"));
    }

    fn layer(text: &str) -> toml::Value {
        toml::from_str(text).unwrap()
    }

    #[test]
    fn an_error_takes_out_its_unit_and_nothing_beside_it() {
        let file = PathBuf::from("/c.toml");
        let label = super::super::Config::error_label(&file);
        let mut layers = vec![(
            file,
            layer("[client.providers.s.template]\nbad = '{{ now() }}'\ngood = '{{ 1 }}'\n"),
        )];
        let error = format!("{label}: [client.providers.s] template.bad: now() is now _.now()");
        let mut excised = Vec::new();
        assert!(apply(
            &mut layers,
            std::slice::from_ref(&error),
            None,
            &mut excised
        ));
        assert_eq!(
            layers[0].1,
            layer("[client.providers.s.template]\ngood = '{{ 1 }}'\n")
        );
        assert!(!excised[0].kept);
        assert_eq!(
            excised[0].line(),
            format!("{error} (excised: the template s.bad)")
        );
        // Taken out already: a second pass changes nothing.
        assert!(!apply(&mut layers, &[error], None, &mut Vec::new()));
    }

    #[test]
    fn a_reload_keeps_the_last_good_definition_once() {
        let file = PathBuf::from("/c.toml");
        let label = super::super::Config::error_label(&file);
        let last = vec![(
            file.clone(),
            layer("[client.providers.s.template]\nt = '{{ 1 }}'\n"),
        )];
        let mut layers = vec![(
            file,
            layer("[client.providers.s.template]\nt = '{{ now() }}'\n"),
        )];
        let error = format!("{label}: [client.providers.s] template.t: now() is now _.now()");
        let mut excised = Vec::new();
        assert!(apply(
            &mut layers,
            std::slice::from_ref(&error),
            Some(&last),
            &mut excised
        ));
        assert_eq!(layers[0].1, last[0].1);
        assert!(excised[0].kept);
        // The graft broke again (its context changed): excised, the kept record gone.
        let again = format!("{label}: [client.providers.s] template.t: unknown");
        assert!(apply(&mut layers, &[again], Some(&last), &mut excised));
        assert_eq!(excised.len(), 1);
        assert!(!excised[0].kept);
        assert_eq!(
            layers[0].1,
            layer(""),
            "and the tables it leaves empty with it"
        );
    }

    #[test]
    fn a_unit_the_file_does_not_hold_is_left_to_its_check() {
        let file = PathBuf::from("/c.toml");
        let label = super::super::Config::error_label(&file);
        let mut layers = vec![(
            file,
            layer("[client.providers.s.template]\nt = '{{ 1 }}'\n"),
        )];
        let error = format!("{label}: [client.providers.s] template.made: syntax error");
        let mut excised = Vec::new();
        assert!(!apply(&mut layers, &[error], None, &mut excised));
        assert_eq!(excised.len(), 1);
    }

    #[test]
    fn a_read_is_covered_by_its_own_leaf_and_its_providers_other_units() {
        let f = "config(~/c.toml)";
        let ex = |path: &[&str]| Excision {
            error: String::new(),
            unit: at(f, path),
            kept: false,
        };
        let field = |s: &str| -> Vec<String> { s.split('.').map(str::to_string).collect() };
        let leaf = ex(&["client", "providers", "s", "template", "cache_hit"]);
        assert!(leaf.covers("s", &field("cache_hit")));
        assert!(leaf.covers("s", &[]));
        assert!(!leaf.covers("s", &field("cache_churn")));
        assert!(!leaf.covers("t", &field("cache_hit")));
        let source = ex(&["daemon", "providers", "git", "sources", "status"]);
        assert!(source.covers("git", &field("dirty")));
        assert!(source.is_source("git", "status"));
        assert!(!ex(&["daemon", "log_level"]).covers("git", &[]));
    }
}

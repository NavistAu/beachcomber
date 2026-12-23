//! A project's config file, `.comb.toml`: config for its directory and below, from whoever wrote
//! the repository.
//!
//! One file, the same TOML as `config.toml`, that may set `[daemon.providers.…]` and `[client]`
//! only: what one repository sets must not change comb everywhere, so a process-wide setting
//! (`[daemon] socket_path`, `log_level`, `budget`, `[daemon.plugin]`, `[daemon.stats]`, …) is
//! ignored with a warning, as are a Source's `stats` `store` and retention keys. `include =
//! [...]` names more files (globs, relative to the file's directory, `~` expanded), read after
//! it in order, a later one winning; each is part of the file's approval closure, wherever it
//! lives.
//!
//! The file is read through the trust registry ([`read`]), so what is checked is what applies.
//! An untrusted file applies its read-only parts; its acting calls ([`acting_calls`]) are off
//! until `comb trust <file>`. The daemon finds and keeps the files a read's directory has on its
//! chain ([`Projects`]); `comb trust` reviews one ([`items`]).

mod daemon;

pub use daemon::{Projects, Untrusted};

use crate::trust::{self, review};
use std::io;
use std::path::{Path, PathBuf};

/// The name the daemon looks for, in each directory from a read's up to `$HOME`.
pub const FILE_NAME: &str = ".comb.toml";

/// A project file as read: its closure (the file and what it includes, each read once) and the
/// config that applies, with what was ignored.
pub struct Read {
    pub closure: trust::Closure,
    /// The file's `[daemon.providers]` and `[client]`, its includes merged in.
    pub layer: toml::Value,
    /// What is ignored, and why: a setting it may not make, an include that matched nothing.
    pub warnings: Vec<String>,
    /// What stops the file applying at all: TOML that does not parse.
    pub errors: Vec<String>,
}

/// Read `file` and its includes through `registry`, measured against its approval.
pub fn read(registry: &trust::Registry, file: &Path, home: Option<&str>) -> io::Result<Read> {
    let mut closure = registry.closure(file)?;
    let root = closure.root().clone();
    let mut warnings = Vec::new();
    let mut errors = Vec::new();
    let shown = root.path.display().to_string();
    let parsed = parse(&shown, &root.bytes, &mut errors);
    let dir = root.path.parent().unwrap_or(Path::new("/")).to_path_buf();
    let mut includes = Vec::new();
    for path in include_paths(&parsed, &dir, home, &shown, &mut warnings) {
        match closure.add(&path) {
            Ok(member) => includes.push((member.path.display().to_string(), member.bytes.clone())),
            Err(e) => warnings.push(format!("{shown}: include {}: {e}", path.display())),
        }
    }
    let layer = compose(&shown, parsed, &includes, &mut warnings, &mut errors);
    Ok(Read {
        closure,
        layer,
        warnings,
        errors,
    })
}

/// The layer an approved closure applied: its root's and members' content from the snapshot
/// store, the members after the root in path order. `None` when the content was not kept.
pub fn approved_layer(registry: &trust::Registry, closure: &trust::Closure) -> Option<toml::Value> {
    let approval = closure.approval()?;
    let root = closure.root();
    let root_key = closure.approved(&root.path).map(|m| m.sha256.clone())?;
    let bytes = registry.snapshot(&root_key).ok()??;
    let (mut warnings, mut errors) = (Vec::new(), Vec::new());
    let shown = root.path.display().to_string();
    let parsed = parse(&shown, &bytes, &mut errors);
    let main = trust::main_checkout(&root.path);
    let mut includes = Vec::new();
    for (path, member) in &approval.members {
        if *path == root.path || Some(path) == main.as_ref() {
            continue;
        }
        if let Ok(Some(b)) = registry.snapshot(&member.sha256) {
            includes.push((path.display().to_string(), b));
        }
    }
    Some(compose(
        &shown,
        parsed,
        &includes,
        &mut warnings,
        &mut errors,
    ))
}

fn parse(shown: &str, bytes: &[u8], errors: &mut Vec<String>) -> toml::Table {
    match std::str::from_utf8(bytes)
        .map_err(|e| e.to_string())
        .and_then(|t| toml::from_str::<toml::Table>(t).map_err(|e| e.to_string()))
    {
        Ok(table) => table,
        Err(e) => {
            errors.push(format!("{shown}: {}", e.trim_end()));
            toml::Table::new()
        }
    }
}

/// The files `include` names, each glob's matches in name order.
fn include_paths(
    root: &toml::Table,
    dir: &Path,
    home: Option<&str>,
    shown: &str,
    warnings: &mut Vec<String>,
) -> Vec<PathBuf> {
    let patterns = match root.get("include") {
        None => return Vec::new(),
        Some(toml::Value::Array(list)) => list,
        Some(other) => {
            warnings.push(format!(
                "{shown}: include must be a list of paths, not {}",
                other.type_str()
            ));
            return Vec::new();
        }
    };
    let mut out = Vec::new();
    for pattern in patterns {
        let Some(pattern) = pattern.as_str() else {
            warnings.push(format!("{shown}: include: {pattern} is not a path"));
            continue;
        };
        let Ok(expanded) = libbeachcomber::path::expand_tilde(pattern, home) else {
            warnings.push(format!(
                "{shown}: include {pattern}: no $HOME to expand ~ by"
            ));
            continue;
        };
        let full = dir.join(expanded);
        let found: Vec<PathBuf> = glob::glob(&full.to_string_lossy())
            .map(|paths| paths.flatten().filter(|p| p.is_file()).collect())
            .unwrap_or_default();
        if found.is_empty() {
            warnings.push(format!("{shown}: include {pattern} matches no file"));
        }
        out.extend(found);
    }
    out
}

/// The root's allowed parts, then each include's over them; what is not allowed, warned of.
fn compose(
    shown: &str,
    root: toml::Table,
    includes: &[(String, Vec<u8>)],
    warnings: &mut Vec<String>,
    errors: &mut Vec<String>,
) -> toml::Value {
    let mut layer = toml::Value::Table(allowed(shown, root, true, warnings));
    for (path, bytes) in includes {
        let table = parse(path, bytes, errors);
        crate::config::deep_merge_toml(
            &mut layer,
            toml::Value::Table(allowed(path, table, false, warnings)),
        );
    }
    layer
}

/// `[daemon.providers]`, `[client]`, `[theme]`, and `[ditty]` of `table`; everything else warned of as ignored.
fn allowed(shown: &str, table: toml::Table, root: bool, warnings: &mut Vec<String>) -> toml::Table {
    let mut out = toml::Table::new();
    for (key, value) in table {
        match (key.as_str(), value) {
            ("include", _) if root => {}
            ("include", _) => warnings.push(format!(
                "{shown}: include is read in the project file only, not in a file it includes"
            )),
            ("client" | "theme" | "ditty", value) => {
                out.insert(key, value);
            }
            ("daemon", toml::Value::Table(daemon)) => {
                let mut kept = toml::Table::new();
                for (k, v) in daemon {
                    if k == "providers" {
                        let mut v = v;
                        refuse_stats_store(shown, &mut v, warnings);
                        kept.insert(k, v);
                    } else {
                        warnings.push(format!(
                            "{shown}: [daemon] {k} is ignored: a project file may not change \
                             comb's process-wide settings"
                        ));
                    }
                }
                out.insert(key, toml::Value::Table(kept));
            }
            (other, _) => warnings.push(format!(
                "{shown}: {other} is ignored: a project file sets [daemon.providers], [client], \
                 [theme] and [ditty] only"
            )),
        }
    }
    out
}

/// A Source's `stats` table keeps `slow_ms` and `history` only: its `store` and retention name
/// stores the daemon opens at start, which are the user's to choose, not a repository's.
fn refuse_stats_store(shown: &str, providers: &mut toml::Value, warnings: &mut Vec<String>) {
    let Some(providers) = providers.as_table_mut() else {
        return;
    };
    for (p, provider) in providers {
        let Some(sources) = provider
            .get_mut("sources")
            .and_then(toml::Value::as_table_mut)
        else {
            continue;
        };
        for (s, source) in sources {
            let Some(stats) = source.get_mut("stats").and_then(toml::Value::as_table_mut) else {
                continue;
            };
            stats.retain(|key, _| {
                let keep = matches!(key, "slow_ms" | "history");
                if !keep {
                    warnings.push(format!(
                        "{shown}: [daemon.providers.{p}.sources.{s}.stats] {key} is ignored: a \
                         project file sets a Source's stats slow_ms and history only"
                    ));
                }
                keep
            });
        }
    }
}

/// The acting calls in a line: what runs a program (`exec`, `execa`), sends data out (`url`, a
/// `listening` probe of another host), runs a library's code (`plugin`), queries SQL (`sql`),
/// reads a secret (`secret`), or writes to a persist store (`persist`). What a project file may
/// not do until it is trusted, and what a review marks.
pub fn acting_calls(text: &str) -> Vec<&'static str> {
    let mut found = Vec::new();
    for name in ["execa", "exec", "url", "plugin", "sql", "secret", "persist"] {
        if calls(text, name) {
            found.push(name);
        }
    }
    if remote_listening(text) {
        found.push("listening");
    }
    found
}

/// `text` calls `name`: as `_.name(`, a bare `name(` or a filter `| name`, by whole word.
fn calls(text: &str, name: &str) -> bool {
    let bytes = text.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    text.match_indices(name).any(|(at, _)| {
        let end = at + name.len();
        if (at > 0 && word(bytes[at - 1])) || (end < bytes.len() && word(bytes[end])) {
            return false;
        }
        let before = text[..at].trim_end();
        let after = text[end..].trim_start();
        before.ends_with("_.") || before.ends_with('|') || after.starts_with('(')
    })
}

/// A `listening` probe whose operand names a host that may not be this one: `'host:port' |
/// listening` with a host other than `localhost` or a loopback address, or one not written out.
fn remote_listening(text: &str) -> bool {
    text.match_indices("listening").any(|(at, _)| {
        let before = text[..at].trim_end();
        let Some(before) = before.strip_suffix('|') else {
            return false;
        };
        let operand = before.trim_end();
        let Some(quote) = operand.chars().last().filter(|c| *c == '\'' || *c == '"') else {
            return true; // not a literal: any host
        };
        let inner = &operand[..operand.len() - 1];
        let Some(start) = inner.rfind(quote) else {
            return true;
        };
        let literal = &inner[start + 1..];
        match literal.rsplit_once(':') {
            None => false, // a port alone: this machine
            Some((host, _)) => {
                let host = host.trim_matches(['[', ']']);
                !matches!(host, "" | "localhost" | "127.0.0.1" | "::1")
            }
        }
    })
}

/// What a layer sets, one item per leaf, keyed by its path in the file; a string that calls
/// something acting is an `acts` item labelled with what it calls. The includes are items too,
/// under `include`, so the review names every file the closure holds.
pub fn items(layer: &toml::Value, closure: Option<&trust::Closure>) -> Vec<review::Item> {
    let mut out = Vec::new();
    if let Some(closure) = closure {
        for member in closure.members().iter().skip(1) {
            out.push(review::Item::new(
                &["include"],
                member.path.display().to_string(),
                review::Class::Reads,
            ));
        }
    }
    walk(layer, &mut Vec::new(), &mut out);
    out
}

fn walk(value: &toml::Value, at: &mut Vec<String>, out: &mut Vec<review::Item>) {
    match value {
        toml::Value::Table(table) => {
            for (k, v) in table {
                at.push(k.clone());
                walk(v, at, out);
                at.pop();
            }
        }
        toml::Value::String(text) => {
            let declarative_root = at
                .first()
                .is_some_and(|root| root == "theme" || root == "ditty");
            let acts = if declarative_root {
                Vec::new()
            } else {
                acting_calls(text)
            };
            let class = if acts.is_empty() {
                review::Class::Reads
            } else {
                review::Class::Acts
            };
            let key: Vec<&str> = at.iter().map(String::as_str).collect();
            let mut item = review::Item::new(&key, text.clone(), class);
            if !acts.is_empty() {
                item = item.label(acts.join(", "));
            }
            out.push(item);
        }
        other => {
            let key: Vec<&str> = at.iter().map(String::as_str).collect();
            out.push(review::Item::new(
                &key,
                other.to_string(),
                review::Class::Reads,
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acting_calls_are_found_by_whole_word_in_every_spelling() {
        assert_eq!(acting_calls("{{ _.exec('ls') }}"), ["exec"]);
        assert_eq!(acting_calls("{{ ['mise'] | execa }}"), ["execa"]);
        assert_eq!(acting_calls("{{ exec('x') }}"), ["exec"]);
        assert_eq!(acting_calls("{{ _.url('https://x') }}"), ["url"]);
        assert_eq!(acting_calls("{{ _.plugin('p', 's') }}"), ["plugin"]);
        assert!(acting_calls("{{ git.branch ~ ' executes' }}").is_empty());
        assert!(acting_calls("{{ my_exec(1) }}").is_empty());
        assert!(acting_calls("{{ 'execute' }}").is_empty());
    }

    #[test]
    fn only_a_listening_probe_of_another_host_acts() {
        assert!(acting_calls("{{ '5432' | listening }}").is_empty());
        assert!(acting_calls("{{ 'localhost:5432' | listening }}").is_empty());
        assert!(acting_calls("{{ '[::1]:5432' | listening }}").is_empty());
        assert_eq!(
            acting_calls("{{ 'db.example:5432' | listening }}"),
            ["listening"]
        );
        assert_eq!(acting_calls("{{ addr | listening }}"), ["listening"]);
    }

    #[test]
    fn a_project_file_keeps_providers_and_client_and_warns_of_the_rest() {
        let mut warnings = Vec::new();
        let table: toml::Table = toml::from_str(
            "[daemon]\nlog_level = 'debug'\n[daemon.providers.p]\nx = 1\n[client.providers.q]\n\
             template.a = 'b'\n[other]\ny = 2\n",
        )
        .unwrap();
        let kept = allowed("f", table, true, &mut warnings);
        assert!(kept["daemon"].get("providers").is_some());
        assert!(kept["daemon"].get("log_level").is_none());
        assert!(kept.contains_key("client") && !kept.contains_key("other"));
        assert_eq!(warnings.len(), 2, "{warnings:?}");
    }

    #[test]
    fn daemon_stats_in_a_project_file_is_ignored_with_a_warning() {
        let mut warnings = Vec::new();
        let table: toml::Table = toml::from_str("[daemon.stats]\nslow_ms = '9s'\n").unwrap();
        let kept = allowed("f", table, true, &mut warnings);
        assert!(kept["daemon"].get("stats").is_none());
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].contains("[daemon] stats is ignored"),
            "{warnings:?}"
        );
    }

    #[test]
    fn daemon_http_in_a_project_file_is_ignored_with_a_warning() {
        let mut warnings = Vec::new();
        let table: toml::Table =
            toml::from_str("[daemon.http]\nrate = '2/s'\njitter = '100ms'\n").unwrap();
        let kept = allowed("f", table, true, &mut warnings);
        assert!(kept["daemon"].get("http").is_none());
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].contains("[daemon] http is ignored"),
            "{warnings:?}"
        );
    }

    #[test]
    fn a_project_source_stats_store_is_refused_with_a_warning() {
        let mut warnings = Vec::new();
        let table: toml::Table = toml::from_str(
            "[daemon.providers.p.sources.s.stats]\nslow_ms = '5s'\nhistory = false\n\
             store = 'mine'\nmax_rows = 1\nmax_age = '1d'\ndedupe = true\n",
        )
        .unwrap();
        let kept = allowed("f", table, true, &mut warnings);
        let stats = kept["daemon"]["providers"]["p"]["sources"]["s"]["stats"]
            .as_table()
            .unwrap();
        assert_eq!(
            stats.keys().map(String::as_str).collect::<Vec<_>>(),
            ["history", "slow_ms"]
        );
        assert_eq!(warnings.len(), 4, "{warnings:?}");
        for key in ["store", "max_rows", "max_age", "dedupe"] {
            assert!(
                warnings.iter().any(|w| w.contains(&format!(
                    "[daemon.providers.p.sources.s.stats] {key} is ignored"
                ))),
                "{key}: {warnings:?}"
            );
        }
    }

    #[test]
    fn acting_calls_detects_secret() {
        assert_eq!(acting_calls("{{ _.secret('token') }}"), vec!["secret"]);
        assert_eq!(
            acting_calls("{{ _.url('https://x', headers={'A': _.secret('tok')}) }}"),
            vec!["url", "secret"]
        );
    }

    #[test]
    fn a_project_file_keeps_theme_without_trust_or_warnings() {
        let mut warnings = Vec::new();
        let table: toml::Table =
            toml::from_str("[theme]\nactive = 'monokai'\n[theme.fg]\naccent = '#66d9ef'\n")
                .unwrap();
        let kept = allowed("f", table, true, &mut warnings);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(kept["theme"]["active"].as_str(), Some("monokai"));
        assert_eq!(kept["theme"]["fg"]["accent"].as_str(), Some("#66d9ef"));
        let review_items = items(&toml::Value::Table(kept), None);
        assert!(
            review_items
                .iter()
                .all(|it| it.class == review::Class::Reads),
            "theme must be pure declarative data requiring no trust: {review_items:?}"
        );
    }

    #[test]
    fn a_project_file_keeps_ditty_without_trust_or_warnings() {
        let mut warnings = Vec::new();
        let table: toml::Table = toml::from_str(
            "[ditty.tail]\nlines = 200\nmax_scan_bytes = 2097152\nlabel = 'exec(demo)'\n",
        )
        .unwrap();
        let kept = allowed("f", table, true, &mut warnings);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(kept["ditty"]["tail"]["lines"].as_integer(), Some(200));
        assert_eq!(
            kept["ditty"]["tail"]["max_scan_bytes"].as_integer(),
            Some(2097152)
        );
        let review_items = items(&toml::Value::Table(kept), None);
        assert!(
            review_items
                .iter()
                .all(|it| it.class == review::Class::Reads),
            "ditty must be pure declarative data requiring no trust: {review_items:?}"
        );
    }
}

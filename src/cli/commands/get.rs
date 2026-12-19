//! Handler for the `get` (`g`) subcommand.
//!
//! `comb get` is a client of [`libbeachcomber::resolve`]. It parses keys, a
//! path and a format, makes sure the daemon is running, and hands every key to
//! the library's one resolver with this process's environment and directory
//! and `_.exec()` enabled. Nothing here decides what a key is worth: a template
//! the daemon holds is rendered in the library, a cached value comes back as
//! it is, `env.*` is answered from the environment. This module only renders
//! what comes back, per output format, and then writes back the memos the
//! keys' cached templates rendered: the output is out first.

use crate::cli::exit::Outcome;
use crate::cli::output_format::{Format, render_template};
use libbeachcomber::render::{render_value_in, render_values_in};
use libbeachcomber::resolve::{Slot, resolve_logged_with, write_back_for};
use serde_json::Value;

/// Whether `s` is a directory rather than a key: it starts with `/`, `~` or
/// `.`. No key can — a key's head is a provider name, and a provider name
/// holds no `.` and starts with neither `/` nor `~` — so this is syntax, not
/// a guess. A key may hold a `/` anywhere after its head
/// (`mise.npm:@scope/pkg`).
pub fn is_path_like(s: &str) -> bool {
    s.starts_with(['/', '~', '.'])
}

/// Separate keys from an optional trailing path positional.
///
/// 1. With `--path`, every positional is a key.
/// 2. Otherwise, when more than one positional is given and the last is a
///    directory (per `is_path_like`), it is the path.
/// 3. Otherwise there is no path, and the caller reads the current directory.
pub fn split_keys_and_path(
    mut positionals: Vec<String>,
    explicit_path: Option<String>,
) -> (Vec<String>, Option<String>) {
    if explicit_path.is_some() {
        return (positionals, explicit_path);
    }
    if positionals.len() > 1
        && let Some(last) = positionals.last()
        && is_path_like(last)
    {
        let path = positionals.pop();
        return (positionals, path);
    }
    (positionals, None)
}

/// Safety cap on total keys expanded from a single brace expression.
const MAX_BRACE_EXPANSIONS: usize = 256;

/// Expand brace-grouped key shorthands like `git.{branch,dirty,ahead}` or
/// `git.{branch, dirty, ahead}` into individual keys.
///
/// Works for quoted arguments, `fish`, and non-shell callers (in zsh/bash,
/// unquoted `git.{a,b}` is expanded by the shell before `comb` sees it).
/// Unbalanced or empty braces are left untouched as literal keys.
pub fn expand_brace_keys(keys: Vec<String>) -> Vec<String> {
    let mut out = Vec::with_capacity(keys.len());
    for key in keys {
        expand_one_brace_key(&key, &mut out);
    }
    out
}

fn expand_one_brace_key(key: &str, out: &mut Vec<String>) {
    let Some(open) = key.find('{') else {
        out.push(key.to_string());
        return;
    };
    // Find the matching `}` for the first `{`, respecting nesting.
    let mut depth = 0usize;
    let mut close = None;
    let mut commas = Vec::new();
    for (rel, ch) in key[open..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(open + rel);
                    break;
                }
            }
            ',' if depth == 1 => commas.push(open + rel),
            _ => {}
        }
    }
    let Some(close) = close else {
        out.push(key.to_string());
        return;
    };
    // Require at least one comma at depth 1 (matching bash/zsh brace expansion)
    // so single `{field}` placeholders (e.g. `comb io` / `comb get --stdin`)
    // pass through untouched.
    if commas.is_empty() {
        out.push(key.to_string());
        return;
    }

    let prefix = &key[..open];
    let suffix = &key[close + 1..];
    let mut parts = Vec::with_capacity(commas.len() + 1);
    let mut start = open + 1;
    for comma in commas {
        let item = key[start..comma].trim();
        if !item.is_empty() {
            parts.push(item);
        }
        start = comma + 1;
    }
    let tail = key[start..close].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }

    if parts.is_empty() {
        out.push(key.to_string());
        return;
    }

    let start_len = out.len();
    for part in parts {
        if out.len() - start_len >= MAX_BRACE_EXPANSIONS {
            break;
        }
        let combined = format!("{prefix}{part}{suffix}");
        if combined.contains('{') {
            expand_one_brace_key(&combined, out);
        } else {
            out.push(combined);
        }
    }
}

/// `path` is what `main.rs` already settled: `None` for `--global`, otherwise
/// `--path`, the trailing positional, or the current directory. `put_key` is
/// `comb io`, with the put's ttl and persist: stdin is put there first, and bound as `input` in the render.
#[allow(clippy::too_many_arguments)]
pub fn run_get(
    daemon: &crate::cli::connect::Daemon<'_>,
    put: Option<(&str, Option<std::time::Duration>, bool)>,
    keys: &[String],
    path: Option<&str>,
    format: Format,
    force: bool,
    fresh: bool,
    wait: libbeachcomber::Wait,
    style: crate::cli::style::Style,
    verbose: u8,
    err_color: bool,
) -> Outcome {
    // Stdin first, before a daemon is started for a call that cannot go on.
    // Input that is not a JSON object stores nothing and the read goes on;
    // its reason is a hidden failure, shown at -v.
    let mut input = None;
    let mut ttl = None;
    if let Some((_, t, _)) = put {
        ttl = match super::put::ttl_arg(t) {
            Ok(t) => t,
            Err(outcome) => return outcome,
        };
        match crate::cli::stdin::read() {
            Ok(text) => match libbeachcomber::io::parse(&text) {
                Ok(value) => input = Some(value),
                Err(e) if verbose > 0 => crate::cli::report::warning(e),
                Err(_) => {}
            },
            Err(e) => {
                crate::cli::report::error_named(e);
                return Outcome::Error;
            }
        }
    }
    // Client-local fast path for pure-file / pure-env keys when no daemon
    // overlay marker exists for their provider (zero Unix-socket I/O).
    if put.is_none()
        && verbose == 0
        && !force
        && wait.is_budget()
        && let Format::Preset(preset) = format
        && let Some(val_fmt) = preset.value_format()
    {
        let env = crate::cli::shell_env();
        if let Some(values) = crate::cli::local_fast::try_eval_local(
            &daemon.socket.0,
            keys,
            path,
            libbeachcomber::env::Vars::vars(&env),
        ) {
            let slots: Vec<(&str, Option<&Value>)> = keys
                .iter()
                .zip(values.iter())
                .map(|(k, v)| (k.as_str(), v.as_ref()))
                .collect();
            let out = match slots.as_slice() {
                [(key, value)] => render_value_in(key, *value, val_fmt, &style.tree()),
                many => render_values_in(many, val_fmt, &style.tree()),
            };
            print!("{out}");
            let _ = std::io::Write::flush(&mut std::io::stdout());
            let any_hit = values.iter().any(Option::is_some);
            return if any_hit {
                Outcome::Done
            } else {
                Outcome::Miss
            };
        }
    }

    // `comb` always requires the daemon (design §2), a key whose answer needs
    // no request (`env.HOME`) included.
    let socket_path = match crate::cli::connect::connect(daemon) {
        Ok(socket) => socket,
        Err(outcome) => return outcome,
    };
    let mut pooled = match crate::client::Client::new(socket_path).connect_pooled() {
        Ok(s) => s,
        Err(e) => {
            crate::cli::report::daemon_unreachable(e);
            return Outcome::Error;
        }
    };
    let session: &mut libbeachcomber::Session = &mut pooled;

    let filled;
    let keys = match put {
        Some((put_key, _, persist)) => {
            let put = libbeachcomber::io::Put {
                ttl: ttl.as_deref(),
                persist,
                path,
            };
            match libbeachcomber::io::prepare(session, put_key, keys, input.as_ref(), put) {
                Ok(keys) => {
                    filled = keys;
                    &filled[..]
                }
                Err(e) => {
                    crate::cli::report::error_named(e);
                    return Outcome::Error;
                }
            }
        }
        None => keys,
    };

    let cwd = crate::cli::current_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let env = crate::cli::shell_env();
    let slot = match path {
        Some(p) => Slot::Path(p.to_string()),
        None => Slot::Global,
    };
    let inputs = crate::cli::inputs(&cwd, &env, slot, force, wait);

    // One slot per key, `None` where it produced no value, so a multi-key
    // document keeps its positions. What the keys came to is decided here,
    // before any format is applied: a miss is a miss in every format.
    let mut slots: Vec<(&str, Option<Value>)> = Vec::with_capacity(keys.len());
    let mut memos = Vec::new();
    let mut outcome = Outcome::Done;
    let level = super::verbose::level(verbose);
    session.set_log(level);
    session.set_physical(path.is_some_and(|p| p == cwd && !cwd.is_empty()));
    session.set_fresh(fresh);
    if let Some(level) = level {
        super::verbose::trace_client(level);
    }
    // What `-v` says of each key that resolved: its age and its lines.
    let mut reads = Vec::new();
    for key in keys {
        let value = match resolve_logged_with(key, &inputs, session, level, input.as_ref()) {
            Ok(traced) => {
                memos.extend(traced.memos);
                if level.is_some() {
                    reads.push((
                        key.as_str(),
                        traced.oldest_input_ms,
                        traced.log,
                        traced.value.clone(),
                        traced.renders,
                    ));
                } else {
                    for line in &traced.log {
                        if line.origin == "trust" {
                            eprintln!("warning: {}", line.msg);
                        }
                    }
                }
                if traced.value.is_none() {
                    outcome = outcome.max(Outcome::Miss);
                }
                traced.value
            }
            Err(e) => {
                crate::cli::report::get_error(key, &e, level.is_some());
                outcome = Outcome::Error;
                None
            }
        };
        slots.push((key, value));
    }

    let rendered = match &format {
        // A template renders as `comb eval` renders one, with the values
        // bound beside every name a template reads.
        Format::Template(template) => {
            render_template(template, &slots, &inputs, session, input.as_ref())
        }
        Format::Preset(preset) => {
            let format = preset
                .value_format()
                .expect("get's formats are value formats");
            Ok(match slots.as_slice() {
                // A key that failed has no answer to print: its error is it.
                [_] if outcome == Outcome::Error => String::new(),
                [(key, value)] => render_value_in(key, value.as_ref(), format, &style.tree()),
                many => {
                    let slots: Vec<(&str, Option<&Value>)> =
                        many.iter().map(|(k, v)| (*k, v.as_ref())).collect();
                    render_values_in(&slots, format, &style.tree())
                }
            })
        }
    };
    // Whether stdout ended mid-line, as a scalar does.
    let mut open_line = false;
    match rendered {
        Ok(out) => {
            open_line = !out.is_empty() && !out.ends_with('\n');
            print!("{out}");
            // The caller has its answer before the memos go back.
            let _ = std::io::Write::flush(&mut std::io::stdout());
        }
        Err(e) => {
            crate::cli::report::error_named(e);
            outcome = Outcome::Error;
        }
    }
    if level.is_some() {
        session.set_log(None);
        session.set_physical(false);
        session.set_fresh(false);
        let defs = (verbose >= 2).then(|| super::verbose::Defs::of((daemon.config)()));
        let metas: Vec<Meta<'_>> = reads
            .into_iter()
            .map(|(key, age, log, value, renders)| {
                let meta = super::verbose::metadata(
                    session,
                    key,
                    path,
                    age,
                    log,
                    &renders,
                    verbose,
                    defs.as_ref(),
                );
                (key, meta, value)
            })
            .collect();
        let shown = Shown {
            dir: path,
            count: verbose,
            color: err_color,
            style,
        };
        match verbose_text(&metas, &format, &inputs, session, &shown) {
            Ok(text) => {
                // On one terminal the metadata starts on a line of its own;
                // stdout stays as it is.
                if open_line && crate::cli::stdout_is_terminal() && crate::cli::stderr_is_terminal()
                {
                    eprintln!();
                }
                eprint!("{text}");
            }
            Err(e) => {
                crate::cli::report::error_named(e);
                outcome = Outcome::Error;
            }
        }
    }
    if crate::cli::deliver(outcome) {
        write_back_for(&inputs, &memos, session);
    }
    outcome
}

/// A key read under `-v`: the key, its metadata, and the value it came to.
type Meta<'a> = (&'a str, super::verbose::Node, Option<Value>);

/// How `-v`'s `text` is drawn: the directory read from, the count, and
/// stderr's colour.
struct Shown<'a> {
    dir: Option<&'a str>,
    count: u8,
    color: bool,
    style: crate::cli::style::Style,
}

/// The metadata of every key read, as `format` prints a value: one document,
/// a key's own for one key, keyed by key for several; under `text` the rows
/// `comb status --tree` draws ([`super::verbose::human`]), fitted to
/// stderr's width.
fn verbose_text(
    metas: &[Meta<'_>],
    format: &Format,
    inputs: &libbeachcomber::resolve::Inputs<'_>,
    session: &mut libbeachcomber::Session,
    shown: &Shown<'_>,
) -> Result<String, String> {
    if metas.is_empty() {
        return Ok(String::new());
    }
    let style = shown.style;
    match format {
        Format::Template(template) => {
            let slots: Vec<(&str, Option<Value>)> = metas
                .iter()
                .map(|(k, m, _)| (*k, Some(m.to_json())))
                .collect();
            render_template(template, &slots, inputs, session, None)
        }
        Format::Preset(crate::cli::output_format::Preset::Text) => {
            // POLL and TTL, at -vvv, are what `comb status` says of the rows.
            let status = if shown.count >= 3 {
                session.status().unwrap_or_default()
            } else {
                Vec::new()
            };
            let cols =
                terminal_size::terminal_size_of(std::io::stderr()).map(|(w, _)| w.0 as usize);
            let width = crate::cli::status_format::resolve_max_width(None, cols)
                .expect("no --max-width to refuse");
            let reads: Vec<super::verbose::Read<'_>> = metas
                .iter()
                .map(|(key, node, value)| super::verbose::Read {
                    key,
                    node,
                    value: value.as_ref(),
                })
                .collect();
            Ok(super::verbose::human(
                &reads,
                &super::verbose::Drawing {
                    dir: shown.dir,
                    count: shown.count,
                    ascii: style.ascii,
                    color: shown.color,
                    width: Some(width),
                    status: &status,
                },
            ))
        }
        Format::Preset(preset) => {
            let format = preset
                .value_format()
                .expect("get's formats are value formats");
            let (key, doc) = match metas {
                [(key, meta, _)] => (*key, meta.to_json()),
                many => (
                    "",
                    many.iter()
                        .map(|(k, m, _)| (k.to_string(), m.to_json()))
                        .collect::<serde_json::Map<_, _>>()
                        .into(),
                ),
            };
            Ok(render_value_in(key, Some(&doc), format, &style.tree()))
        }
    }
}

#[cfg(test)]
mod path_disambiguation_tests {
    use super::{is_path_like, split_keys_and_path};

    // --- is_path_like ---

    #[test]
    fn dot_alone_is_path_like() {
        assert!(is_path_like("."));
    }

    #[test]
    fn dot_prefix_is_path_like() {
        assert!(is_path_like("./subdir"));
        assert!(is_path_like(".hidden"));
    }

    #[test]
    fn tilde_prefix_is_path_like() {
        assert!(is_path_like("~/repos"));
        assert!(is_path_like("~"));
    }

    #[test]
    fn absolute_path_is_path_like() {
        assert!(is_path_like("/home/me/repo"));
        assert!(is_path_like("/"));
    }

    #[test]
    fn a_key_holding_a_slash_is_not_path_like() {
        assert!(!is_path_like("mise.npm:@scope/pkg"));
        assert!(!is_path_like("mise['go:golang.org/x/tools/gopls']"));
        assert!(!is_path_like("some/dir"));
    }

    #[test]
    fn provider_key_is_not_path_like() {
        assert!(!is_path_like("git.branch"));
        assert!(!is_path_like("hostname.name"));
        assert!(!is_path_like("git"));
        assert!(!is_path_like("user"));
    }

    // --- split_keys_and_path ---

    fn keys(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn single_key_trailing_dot_is_path() {
        // `comb get git.branch .` → key=git.branch, path=.
        let (ks, path) = split_keys_and_path(keys(&["git.branch", "."]), None);
        assert_eq!(ks, vec!["git.branch"]);
        assert_eq!(path.as_deref(), Some("."));
    }

    #[test]
    fn single_key_trailing_absolute_path_is_path() {
        // `comb get git.branch /home/me/repo`
        let (ks, path) = split_keys_and_path(keys(&["git.branch", "/home/me/repo"]), None);
        assert_eq!(ks, vec!["git.branch"]);
        assert_eq!(path.as_deref(), Some("/home/me/repo"));
    }

    #[test]
    fn single_key_trailing_relative_dot_prefix_is_path() {
        // `comb get git.branch ./subdir`
        let (ks, path) = split_keys_and_path(keys(&["git.branch", "./subdir"]), None);
        assert_eq!(ks, vec!["git.branch"]);
        assert_eq!(path.as_deref(), Some("./subdir"));
    }

    #[test]
    fn two_keys_no_path_returns_no_path() {
        // `comb get git.branch git.sha` → no path extracted; caller defaults to CWD
        let (ks, path) = split_keys_and_path(keys(&["git.branch", "git.sha"]), None);
        assert_eq!(ks, vec!["git.branch", "git.sha"]);
        assert!(path.is_none());
    }

    #[test]
    fn two_keys_trailing_dot_pops_path() {
        // `comb get git.branch user.name .`
        let (ks, path) = split_keys_and_path(keys(&["git.branch", "user.name", "."]), None);
        assert_eq!(ks, vec!["git.branch", "user.name"]);
        assert_eq!(path.as_deref(), Some("."));
    }

    #[test]
    fn explicit_flag_overrides_positional_dot() {
        // `--path /other` is set; the positional `.` is NOT treated as path — flag wins.
        let (ks, path) =
            split_keys_and_path(keys(&["git.branch", "."]), Some("/other".to_string()));
        // With explicit flag, no positional popping occurs — `.` stays as a key.
        assert_eq!(ks, vec!["git.branch", "."]);
        assert_eq!(path.as_deref(), Some("/other"));
    }

    #[test]
    fn single_key_that_looks_like_key_returns_no_path() {
        // `comb get git.branch` → key only, no path extracted
        let (ks, path) = split_keys_and_path(keys(&["git.branch"]), None);
        assert_eq!(ks, vec!["git.branch"]);
        assert!(path.is_none());
    }

    #[test]
    fn provider_only_key_is_not_path_like() {
        // `comb get git` — bare provider name, no dot, no slash
        let (ks, path) = split_keys_and_path(keys(&["git"]), None);
        assert_eq!(ks, vec!["git"]);
        assert!(path.is_none());
    }

    #[test]
    fn a_lone_positional_is_a_key_whatever_it_looks_like() {
        // `comb get mise.npm:@scope/pkg` and even `comb get .` name a key.
        for only in ["mise.npm:@scope/pkg", "."] {
            let (ks, path) = split_keys_and_path(keys(&[only]), None);
            assert_eq!(ks, vec![only]);
            assert!(path.is_none());
        }
    }

    #[test]
    fn a_trailing_key_holding_a_slash_stays_a_key() {
        let (ks, path) = split_keys_and_path(keys(&["git.branch", "mise.npm:@scope/pkg"]), None);
        assert_eq!(ks, vec!["git.branch", "mise.npm:@scope/pkg"]);
        assert!(path.is_none());
    }

    #[test]
    fn tilde_path_is_popped() {
        let (ks, path) = split_keys_and_path(keys(&["git.branch", "~/myrepo"]), None);
        assert_eq!(ks, vec!["git.branch"]);
        assert_eq!(path.as_deref(), Some("~/myrepo"));
    }

    // --- expand_brace_keys ---

    #[test]
    fn brace_expansion_basic_and_whitespace() {
        use super::expand_brace_keys;
        assert_eq!(
            expand_brace_keys(keys(&["git.{branch,dirty,ahead}"])),
            vec!["git.branch", "git.dirty", "git.ahead"]
        );
        assert_eq!(
            expand_brace_keys(keys(&["git.{branch, dirty, ahead}"])),
            vec!["git.branch", "git.dirty", "git.ahead"]
        );
    }

    #[test]
    fn brace_expansion_facets_suffix_and_multiple_groups() {
        use super::expand_brace_keys;
        assert_eq!(
            expand_brace_keys(keys(&["git:comb.{branch,dirty}"])),
            vec!["git:comb.branch", "git:comb.dirty"]
        );
        assert_eq!(
            expand_brace_keys(keys(&["a.{b,c}.{x,y}"])),
            vec!["a.b.x", "a.b.y", "a.c.x", "a.c.y"]
        );
        assert_eq!(
            expand_brace_keys(keys(&["git.{branch, dirty,}"])),
            vec!["git.branch", "git.dirty"]
        );
    }

    #[test]
    fn brace_expansion_passthrough_for_plain_empty_or_unbalanced() {
        use super::expand_brace_keys;
        assert_eq!(expand_brace_keys(keys(&["git.branch"])), vec!["git.branch"]);
        assert_eq!(expand_brace_keys(keys(&["git.{}"])), vec!["git.{}"]);
        assert_eq!(
            expand_brace_keys(keys(&["view.{leaf}"])),
            vec!["view.{leaf}"]
        );
        assert_eq!(
            expand_brace_keys(keys(&["git.{branch"])),
            vec!["git.{branch"]
        );
        assert_eq!(
            expand_brace_keys(keys(&["git.branch}"])),
            vec!["git.branch}"]
        );
    }
}

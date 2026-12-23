//! Handler for the `put` subcommand.
//!
//! Moved from `src/main.rs` in Task 2.4.

use crate::cli::exit::Outcome;

/// A ttl is whole seconds of at least one; refused before a daemon is
/// started for a put that cannot happen. Shared by `put`, `io` and `get --stdin`.
pub fn ttl_arg(ttl: Option<std::time::Duration>) -> Result<Option<String>, Outcome> {
    ttl.map(|d| {
        libbeachcomber::duration::whole_seconds(d)
            .map(|secs| format!("{secs}s"))
            .map_err(|e| {
                crate::cli::report::error("--ttl", &e);
                Outcome::Error
            })
    })
    .transpose()
}

#[allow(clippy::too_many_arguments)]
pub fn run_put(
    daemon: &crate::cli::connect::Daemon<'_>,
    key: &str,
    data_str: &str,
    ttl: Option<std::time::Duration>,
    persist: bool,
    store: Option<&str>,
    path: Option<&str>,
    verbose: bool,
) -> Outcome {
    let ttl = match ttl_arg(ttl) {
        Ok(ttl) => ttl,
        Err(outcome) => return outcome,
    };
    // `-` is the data, from stdin; read before a daemon is started for it.
    let stdin;
    let data_str = if data_str == "-" {
        stdin = match crate::cli::stdin::read() {
            Ok(text) => text,
            Err(e) => {
                crate::cli::report::error(key, e);
                return Outcome::Error;
            }
        };
        &stdin
    } else {
        data_str
    };
    let socket_path = match crate::cli::connect::connect(daemon) {
        Ok(socket) => socket,
        Err(outcome) => return outcome,
    };

    let client = crate::client::Client::new(socket_path);

    let data: serde_json::Value = match parse_put_value(data_str) {
        Ok(v) => v,
        Err(e) => {
            crate::cli::report::error(key, format_args!("invalid JSON: {e}"));
            return Outcome::Error;
        }
    };

    // Whether this JSON is legal here depends on the node the key
    // addresses — an object at the root, anything below it — which only the
    // daemon knows. It reports the mismatch.
    let removes = data.is_null();
    match client.put_with_store(key, data, ttl.as_deref(), path, persist, store) {
        Ok(response) => {
            if response.ok {
                // The daemon's own warnings (what the put dropped), then
                // what it now hides or is hidden by.
                for line in &response.log {
                    crate::cli::report::warning(&line.msg);
                }
                if !removes {
                    for warning in layer_warnings(&client, key, path, verbose) {
                        crate::cli::report::warning(warning);
                    }
                }
                Outcome::Done
            } else {
                crate::cli::report::error(key, response.error.unwrap_or_default());
                Outcome::Error
            }
        }
        Err(e) => {
            crate::cli::report::daemon_unreachable(e);
            Outcome::Error
        }
    }
}

/// Remove user overlays (`:put`, `:persist`) or evict a cached `:eval:memo` at
/// `key`. Addressing a stage (`foo.bar`, `foo:final.bar`, `foo:template.bar`)
/// clears both its `:put` and `:persist` tiers; addressing a specific tier
/// (`foo:put.bar`, `foo:persist.bar`, `foo:final:put.bar`, `foo:eval:memo.bar`)
/// clears only that tier.
pub fn run_rm(
    daemon: &crate::cli::connect::Daemon<'_>,
    key: &str,
    store: Option<&str>,
    path: Option<&str>,
) -> Outcome {
    use libbeachcomber::key::Facet;
    let (head, _) = match libbeachcomber::key::split_key(key) {
        Ok(split) => split,
        Err(msg) => {
            crate::cli::report::error(key, msg);
            return Outcome::Error;
        }
    };
    let (_, facet) = match libbeachcomber::key::split_facet(head) {
        Ok(pair) => pair,
        Err(msg) => {
            crate::cli::report::error(key, msg);
            return Outcome::Error;
        }
    };
    let targets: Vec<(bool, Option<&str>)> = match facet {
        None | Some(Facet::Comb | Facet::Final | Facet::Template | Facet::Macro) => {
            vec![(false, None), (true, store)]
        }
        Some(
            Facet::Put
            | Facet::FinalPut
            | Facet::TemplatePut
            | Facet::Memo
            | Facet::Cache
            | Facet::Acl,
        ) => {
            vec![(false, store)]
        }
        Some(
            Facet::Persist | Facet::FinalPersist | Facet::TemplatePersist | Facet::MemoPersist,
        ) => {
            vec![(true, store)]
        }
        Some(
            Facet::Source
            | Facet::SourcePersist
            | Facet::TemplateConfig
            | Facet::Config
            | Facet::ConfigProject
            | Facet::ConfigUser
            | Facet::ConfigDitty
            | Facet::ConfigDefault
            | Facet::Eval
            | Facet::EvalLive
            | Facet::History
            | Facet::Stats,
        ) => {
            crate::cli::report::error(
                key,
                format_args!("{head} is read-only and cannot be removed"),
            );
            return Outcome::Error;
        }
    };
    let socket_path = match crate::cli::connect::connect(daemon) {
        Ok(socket) => socket,
        Err(outcome) => return outcome,
    };
    let client = crate::client::Client::new(socket_path);
    for (persist, target_store) in targets {
        match client.put_with_store(
            key,
            serde_json::Value::Null,
            None,
            path,
            persist,
            target_store,
        ) {
            Ok(response) if response.ok => {}
            Ok(response) => {
                crate::cli::report::error(key, response.error.unwrap_or_default());
                return Outcome::Error;
            }
            Err(e) => {
                crate::cli::report::daemon_unreachable(e);
                return Outcome::Error;
            }
        }
    }
    Outcome::Done
}

/// What a put of `key` now hides, or is hidden by, as its `layers` say: at
/// each leaf, a template (or its memo) that answers over a put leaves the put
/// unread (always warned); a put that answers over a Source's record hides it
/// (warned only when `verbose` is set). A key the `layers` op does not take
/// (a facet's) says nothing.
fn layer_warnings(
    client: &crate::client::Client,
    key: &str,
    path: Option<&str>,
    verbose: bool,
) -> Vec<String> {
    let Some(layers) = client
        .connect()
        .ok()
        .and_then(|mut session| session.layers(key, path).ok().flatten())
    else {
        return Vec::new();
    };
    let home = libbeachcomber::path::Home::from_env();
    let mut out = Vec::new();
    let mut leaves = Vec::new();
    stacks(key, &layers, &mut leaves);
    for (leaf, stack) in leaves {
        let label = |r: &serde_json::Value| {
            r.get("facet")
                .or_else(|| r.get("label"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("?")
                .to_string()
        };
        let at = |r: &serde_json::Value| {
            r.get("path")
                .and_then(serde_json::Value::as_str)
                .map_or_else(|| "~".to_string(), |p| home.compact(p))
        };
        let Some(answered) = stack
            .iter()
            .find(|r| r.get("answered") == Some(&true.into()))
        else {
            continue;
        };
        match label(answered).as_str() {
            "put" if verbose => {
                for hidden in stack.iter().filter(|r| label(r).starts_with("source(")) {
                    out.push(format!(
                        "{leaf}: the put hides {} at {}",
                        label(hidden),
                        at(hidden)
                    ));
                }
            }
            "template" | "memo" if stack.iter().any(|r| label(r) == "put") => {
                out.push(format!(
                    "{leaf}: a template answers here, over the put: a read never sees it"
                ));
            }
            _ => {}
        }
    }
    out
}

/// Every leaf's stack in a `layers` answer, by its full key.
fn stacks<'v>(
    key: &str,
    node: &'v serde_json::Value,
    out: &mut Vec<(String, &'v [serde_json::Value])>,
) {
    match node {
        serde_json::Value::Array(stack) => out.push((key.to_string(), stack)),
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                stacks(&libbeachcomber::key::push(key, k), v, out);
            }
        }
        _ => {}
    }
}

/// Parse a CLI `comb put` / `comb persist` value argument.
///
/// Valid JSON (`true`, `false`, `null`, numbers, `"quoted strings"`, `{...}`,
/// `[...]`) keeps its parsed JSON type. Non-JSON text falls back to a JSON
/// string — including Jinja expressions (`{{`, `{%`, `{#`) — unless it starts
/// with `{`, `[`, or `"`, in which case the JSON syntax error is surfaced so
/// malformed objects, arrays, and strings fail loudly.
fn parse_put_value(raw: &str) -> Result<serde_json::Value, serde_json::Error> {
    match serde_json::from_str(raw) {
        Ok(v) => Ok(v),
        Err(e) => {
            let trimmed = raw.trim_start();
            let is_jinja =
                trimmed.starts_with("{{") || trimmed.starts_with("{%") || trimmed.starts_with("{#");
            if !is_jinja && trimmed.starts_with(['{', '[', '"']) {
                Err(e)
            } else {
                Ok(serde_json::Value::String(raw.to_string()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse_put_value;
    use serde_json::json;

    #[test]
    fn parses_json_primitives_and_containers() {
        assert_eq!(parse_put_value("true").unwrap(), json!(true));
        assert_eq!(parse_put_value("false").unwrap(), json!(false));
        assert_eq!(parse_put_value("null").unwrap(), json!(null));
        assert_eq!(parse_put_value("42").unwrap(), json!(42));
        assert_eq!(parse_put_value("3.5").unwrap(), json!(3.5));
        assert_eq!(parse_put_value(r#"{"a":1}"#).unwrap(), json!({"a": 1}));
        assert_eq!(parse_put_value("[1,2]").unwrap(), json!([1, 2]));
    }

    #[test]
    fn explicit_json_quotes_force_string_type() {
        assert_eq!(parse_put_value(r#""true""#).unwrap(), json!("true"));
        assert_eq!(parse_put_value(r#""42""#).unwrap(), json!("42"));
        assert_eq!(parse_put_value(r#""null""#).unwrap(), json!("null"));
        assert_eq!(parse_put_value(r#""platform""#).unwrap(), json!("platform"));
    }

    #[test]
    fn bare_words_fall_back_to_string() {
        assert_eq!(parse_put_value("platform").unwrap(), json!("platform"));
        assert_eq!(parse_put_value("#ops").unwrap(), json!("#ops"));
        assert_eq!(
            parse_put_value("hello world").unwrap(),
            json!("hello world")
        );
        assert_eq!(parse_put_value("v1.2.3").unwrap(), json!("v1.2.3"));
    }

    #[test]
    fn bare_jinja_templates_fall_back_to_string() {
        assert_eq!(
            parse_put_value("{{ comb.terraform.workspace | upper }}").unwrap(),
            json!("{{ comb.terraform.workspace | upper }}")
        );
        assert_eq!(
            parse_put_value("{% if git.branch %}{{ git.branch }}{% endif %}").unwrap(),
            json!("{% if git.branch %}{{ git.branch }}{% endif %}")
        );
        assert_eq!(
            parse_put_value("{# comment #}{{ git.branch }}").unwrap(),
            json!("{# comment #}{{ git.branch }}")
        );
    }

    #[test]
    fn malformed_json_containers_and_strings_still_error() {
        assert!(parse_put_value("{bad").is_err());
        assert!(parse_put_value(r#"{"a":1,}"#).is_err());
        assert!(parse_put_value("[1, 2").is_err());
        assert!(parse_put_value(r#""unterminated"#).is_err());
    }
}

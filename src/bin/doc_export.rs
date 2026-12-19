//! Export structured metadata from beachcomber's workspace crates as a single
//! deterministic, sorted-key JSON document on stdout.
//!
//! Invoked by `cargo xtask gen-docs [--check]` with `--features doc-gen`.

use beachcomber::cli::args::Cli;
use beachcomber::config::Config;
use clap::CommandFactory;
use libbeachcomber::library::{DocItem, doc_inventory};
use libbeachcomber::protocol::PROTOCOL_VERSION;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Serialize)]
struct DocExport {
    cli: CliExport,
    config: ConfigExport,
    polyfill: PolyfillExport,
    protocol: ProtocolExport,
    providers: ProvidersExport,
    templates: TemplatesExport,
}

// ---------------------------------------------------------------------------
// 1. CLI
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct CliExport {
    about: Option<String>,
    global_args: Vec<ArgExport>,
    name: String,
    subcommands: Vec<SubcmdExport>,
}

#[derive(Serialize)]
struct SubcmdExport {
    about: Option<String>,
    aliases: Vec<String>,
    args: Vec<ArgExport>,
    name: String,
    subcommands: Vec<SubcmdExport>,
}

#[derive(Serialize)]
struct ArgExport {
    default_value: Option<String>,
    env: Option<String>,
    help: Option<String>,
    is_positional: bool,
    long: Option<String>,
    name: String,
    required: bool,
    short: Option<String>,
    value_name: Option<String>,
}

fn export_cli() -> CliExport {
    let cmd = Cli::command();
    let global_ids: BTreeSet<String> = cmd
        .get_arguments()
        .filter(|a| a.is_global_set() && !a.is_hide_set() && !is_builtin_arg(a))
        .map(|a| a.get_id().as_str().to_string())
        .collect();

    let global_args: Vec<ArgExport> = cmd
        .get_arguments()
        .filter(|a| a.is_global_set() && !a.is_hide_set() && !is_builtin_arg(a))
        .map(export_arg)
        .collect();

    let subcommands = export_subcommands(&cmd, &global_ids);

    CliExport {
        name: cmd.get_name().to_string(),
        about: cmd.get_about().map(|s| s.to_string()),
        global_args,
        subcommands,
    }
}

fn is_builtin_arg(arg: &clap::Arg) -> bool {
    matches!(arg.get_id().as_str(), "help" | "version")
}

fn export_subcommands(
    parent: &clap::Command,
    inherited_globals: &BTreeSet<String>,
) -> Vec<SubcmdExport> {
    parent
        .get_subcommands()
        .filter(|sub| !sub.is_hide_set() && sub.get_name() != "help")
        .map(|sub| {
            let mut next_inherited = inherited_globals.clone();
            let args: Vec<ArgExport> = sub
                .get_arguments()
                .filter(|a| {
                    !a.is_hide_set()
                        && !is_builtin_arg(a)
                        && !inherited_globals.contains(a.get_id().as_str())
                })
                .map(|a| {
                    if a.is_global_set() {
                        next_inherited.insert(a.get_id().as_str().to_string());
                    }
                    export_arg(a)
                })
                .collect();

            let aliases: Vec<String> = sub.get_visible_aliases().map(str::to_string).collect();
            let subcommands = export_subcommands(sub, &next_inherited);

            SubcmdExport {
                name: sub.get_name().to_string(),
                aliases,
                about: sub.get_about().map(|s| s.to_string()),
                args,
                subcommands,
            }
        })
        .collect()
}

fn export_arg(arg: &clap::Arg) -> ArgExport {
    let takes_values = arg.get_action().takes_values();
    let value_name = if takes_values {
        arg.get_value_names()
            .and_then(|names| names.first())
            .map(|n| n.to_string())
    } else {
        None
    };

    let default_value = if takes_values {
        let vals: Vec<String> = arg
            .get_default_values()
            .iter()
            .map(|v| v.to_string_lossy().into_owned())
            .collect();
        if vals.is_empty() {
            None
        } else {
            Some(vals.join(", "))
        }
    } else {
        None
    };

    ArgExport {
        name: arg.get_id().as_str().to_string(),
        short: arg.get_short().map(|c| c.to_string()),
        long: arg.get_long().map(str::to_string),
        value_name,
        env: arg.get_env().map(|e| e.to_string_lossy().into_owned()),
        default_value,
        help: arg.get_help().map(|h| h.to_string()),
        is_positional: arg.is_positional(),
        required: arg.is_required_set(),
    }
}

// ---------------------------------------------------------------------------
// 2. Polyfill
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct PolyfillExport {
    keys: Vec<PolyfillKey>,
}

#[derive(Serialize)]
struct PolyfillKey {
    fallback: String,
    key: String,
}

fn export_polyfill(root: &Path) -> PolyfillExport {
    let path = root.join("scripts/polyfill.sh");
    let content = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));

    let mut keys = Vec::new();
    let mut pending_doc: Option<String> = None;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if let Some(doc) = line.strip_prefix("# doc:") {
            pending_doc = Some(doc.trim().to_string());
            continue;
        }
        if let Some(fallback) = pending_doc.as_ref() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(pattern) = line.strip_suffix(')') {
                for key in pattern.split('|') {
                    let key = key.trim();
                    if !key.is_empty() && key != "*" {
                        keys.push(PolyfillKey {
                            key: key.to_string(),
                            fallback: fallback.clone(),
                        });
                    }
                }
                pending_doc = None;
            }
        }
    }

    PolyfillExport { keys }
}

// ---------------------------------------------------------------------------
// 3. Templates (functions, filters, tests, macros)
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct TemplatesExport {
    filters: &'static [DocItem],
    functions: &'static [DocItem],
    macros: Vec<MacroDoc>,
    tests: &'static [DocItem],
}

#[derive(Serialize)]
struct MacroDoc {
    file: String,
    name: String,
    signature: String,
    summary: String,
}

fn export_templates(root: &Path) -> TemplatesExport {
    let inv = doc_inventory();
    let macros = parse_shipped_macros(root);
    TemplatesExport {
        functions: inv.functions,
        filters: inv.filters,
        tests: inv.tests,
        macros,
    }
}

fn parse_shipped_macros(root: &Path) -> Vec<MacroDoc> {
    let defaults_dir = root.join("defaults");
    let mut entries: Vec<PathBuf> = fs::read_dir(&defaults_dir)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", defaults_dir.display()))
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("toml"))
        .collect();
    entries.sort();

    let mut macros = Vec::new();
    for path in entries {
        let filename = path.file_name().unwrap().to_string_lossy().into_owned();
        let rel_file = format!("defaults/{filename}");
        let raw = fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        let parsed: toml::Value = toml::from_str(&raw)
            .unwrap_or_else(|e| panic!("failed to parse {}: {e}", path.display()));

        let Some(providers) = parsed
            .get("client")
            .and_then(|c| c.get("providers"))
            .and_then(toml::Value::as_table)
        else {
            continue;
        };

        for (provider, pval) in providers {
            let Some(macro_tbl) = pval.get("macro").and_then(toml::Value::as_table) else {
                continue;
            };
            for (lib_name, body_val) in macro_tbl {
                let Some(body) = body_val.as_str() else {
                    continue;
                };
                let summary = extract_toml_key_comment(&raw, lib_name).unwrap_or_else(|| {
                    format!("Shipped macro library `{provider}:macro.{lib_name}`.")
                });
                let signatures = extract_jinja_macro_signatures(body);
                if signatures.is_empty() {
                    macros.push(MacroDoc {
                        name: format!("{provider}:macro.{lib_name}"),
                        file: rel_file.clone(),
                        signature: format!("{lib_name}()"),
                        summary,
                    });
                } else {
                    for sig in signatures {
                        macros.push(MacroDoc {
                            name: format!("{provider}:macro.{lib_name}"),
                            file: rel_file.clone(),
                            signature: sig,
                            summary: summary.clone(),
                        });
                    }
                }
            }
        }
    }

    macros.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then_with(|| a.signature.cmp(&b.signature))
    });
    macros
}

fn extract_jinja_macro_signatures(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = body;
    while let Some(start) = rest.find("{%") {
        rest = &rest[start + 2..];
        let Some(end) = rest.find("%}") else {
            break;
        };
        let tag = rest[..end]
            .trim()
            .trim_start_matches('-')
            .trim_end_matches('-')
            .trim();
        if let Some(sig) = tag.strip_prefix("macro ") {
            let sig = sig.trim();
            if !sig.is_empty() {
                out.push(sig.to_string());
            }
        }
        rest = &rest[end + 2..];
    }
    out
}

fn extract_toml_key_comment(raw: &str, key: &str) -> Option<String> {
    let lines: Vec<&str> = raw.lines().collect();
    let prefix = format!("{key} =");
    let prefix_tight = format!("{key}=");
    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if (trimmed.starts_with(&prefix) || trimmed.starts_with(&prefix_tight)) && idx > 0 {
            let prev = lines[idx - 1].trim();
            if let Some(comment) = prev.strip_prefix('#') {
                let text = comment.trim();
                if !text.is_empty() {
                    return Some(text.to_string());
                }
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// 4. Protocol
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct ProtocolExport {
    ops: Vec<ProtocolOp>,
    version: &'static str,
}

#[derive(Serialize)]
struct ProtocolOp {
    name: String,
    request_fields: Vec<ProtocolField>,
    response_fields: Vec<ProtocolField>,
}

#[derive(Serialize)]
struct ProtocolField {
    name: String,
    optional: bool,
    #[serde(rename = "type")]
    ty: String,
}

fn export_protocol(root: &Path) -> ProtocolExport {
    let path = root.join("libbeachcomber/tests/wire_shape.json");
    let raw = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    let val: serde_json::Value = serde_json::from_str(&raw)
        .unwrap_or_else(|e| panic!("failed to parse {}: {e}", path.display()));

    let shape = val
        .get("shape")
        .and_then(serde_json::Value::as_object)
        .expect("wire_shape.json missing `shape` object");

    let response_obj = shape
        .get("response")
        .and_then(serde_json::Value::as_object)
        .expect("wire_shape.json missing `shape.response` object");

    let shared_response_fields: Vec<ProtocolField> = response_obj
        .iter()
        .map(|(name, v)| ProtocolField {
            name: name.clone(),
            ty: wire_type_label(v),
            optional: name != "ok",
        })
        .collect();

    let request_map = shape
        .get("request")
        .and_then(serde_json::Value::as_object)
        .expect("wire_shape.json missing `shape.request` object");

    let mut ops = Vec::new();
    for (op_name, fields_val) in request_map {
        let fields_obj = fields_val
            .as_object()
            .unwrap_or_else(|| panic!("request.{op_name} is not an object"));
        let mut request_fields = Vec::new();
        for (field_name, field_val) in fields_obj {
            let ty = if field_name == "op" {
                "string".to_string()
            } else {
                wire_type_label(field_val)
            };
            request_fields.push(ProtocolField {
                name: field_name.clone(),
                ty,
                optional: !is_required_request_field(op_name, field_name),
            });
        }
        ops.push(ProtocolOp {
            name: op_name.clone(),
            request_fields,
            response_fields: shared_response_fields.clone(),
        });
    }

    ProtocolExport {
        version: PROTOCOL_VERSION,
        ops,
    }
}

fn wire_type_label(val: &serde_json::Value) -> String {
    match val {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(_) => "array".to_string(),
        serde_json::Value::Object(_) => "object".to_string(),
        serde_json::Value::Bool(_) => "bool".to_string(),
        serde_json::Value::Number(_) => "number".to_string(),
        serde_json::Value::Null => "null".to_string(),
    }
}

fn is_required_request_field(op: &str, field: &str) -> bool {
    if field == "op" {
        return true;
    }
    match op {
        "get" | "refresh" | "watch" | "layers" | "history" => field == "key",
        "put" => matches!(field, "key" | "data"),
        "memo" => matches!(field, "key" | "hash"),
        "introspect" => field == "subject",
        "status" | "hello" => false,
        _ => false,
    }
}

impl Clone for ProtocolField {
    fn clone(&self) -> Self {
        Self {
            name: self.name.clone(),
            optional: self.optional,
            ty: self.ty.clone(),
        }
    }
}

// ---------------------------------------------------------------------------
// 5. Config
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct ConfigExport {
    client_defaults: Vec<ConfigDefault>,
    daemon_defaults: Vec<ConfigDefault>,
    source_keys: Vec<SourceKeyDoc>,
}

#[derive(Serialize)]
struct ConfigDefault {
    default: String,
    key: String,
    #[serde(rename = "type")]
    ty: String,
}

#[derive(Serialize)]
struct SourceKeyDoc {
    allowed_in_project: bool,
    key: String,
    summary: String,
}

fn export_config(root: &Path) -> ConfigExport {
    let cfg = Config::default();
    let d = cfg.daemon();
    let stats = d.stats_settings();

    // Also pull shipped prototype cache defaults from defaults/00-comb.toml.
    let base_toml_path = root.join("defaults/00-comb.toml");
    let base_toml: toml::Value = toml::from_str(
        &fs::read_to_string(&base_toml_path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", base_toml_path.display())),
    )
    .expect("failed to parse defaults/00-comb.toml");

    let cache_proto = base_toml
        .get("daemon")
        .and_then(|v| v.get("providers"))
        .and_then(|v| v.get("_"))
        .and_then(|v| v.get("cache"))
        .and_then(|v| v.get("_"));

    let decay_default = cache_proto
        .and_then(|v| v.get("decay"))
        .and_then(toml::Value::as_integer)
        .map(|n| n.to_string())
        .unwrap_or_else(|| "4".to_string());
    let watch_ttl_default = cache_proto
        .and_then(|v| v.get("watch"))
        .and_then(|v| v.get("ttl"))
        .and_then(toml::Value::as_str)
        .unwrap_or("12m")
        .to_string();
    let memo_lru_default = cache_proto
        .and_then(|v| v.get("memo"))
        .and_then(|v| v.get("lru"))
        .and_then(toml::Value::as_integer)
        .map(|n| n.to_string())
        .unwrap_or_else(|| "7".to_string());

    let daemon_defaults = vec![
        ConfigDefault {
            key: "daemon.socket_path".into(),
            default: "$XDG_RUNTIME_DIR/beachcomber.sock".into(),
            ty: "string".into(),
        },
        ConfigDefault {
            key: "daemon.log_level".into(),
            default: d.log_level.to_string().to_ascii_lowercase(),
            ty: "string".into(),
        },
        ConfigDefault {
            key: "daemon.timeout".into(),
            default: format!("{}s", d.timeout().as_secs()),
            ty: "duration".into(),
        },
        ConfigDefault {
            key: "daemon.budget".into(),
            default: format!("{}ms", d.budget().as_millis()),
            ty: "duration".into(),
        },
        ConfigDefault {
            key: "daemon.env_file".into(),
            default: "env (beside config.toml)".into(),
            ty: "string".into(),
        },
        ConfigDefault {
            key: "daemon.idle_shutdown".into(),
            default: "none".into(),
            ty: "duration".into(),
        },
        ConfigDefault {
            key: "daemon.watchdog_interval".into(),
            default: "none".into(),
            ty: "duration".into(),
        },
        ConfigDefault {
            key: "daemon.watchdog_threshold".into(),
            default: "3x watchdog_interval".into(),
            ty: "duration".into(),
        },
        ConfigDefault {
            key: "daemon.limits.max_read_bytes".into(),
            default: d.max_read_bytes().to_string(),
            ty: "integer".into(),
        },
        ConfigDefault {
            key: "daemon.limits.max_request_bytes".into(),
            default: d.max_request_bytes().to_string(),
            ty: "integer".into(),
        },
        ConfigDefault {
            key: "daemon.limits.max_connections".into(),
            default: d.max_connections().to_string(),
            ty: "integer".into(),
        },
        ConfigDefault {
            key: "daemon.limits.max_glob_entries".into(),
            default: d.max_glob_entries().to_string(),
            ty: "integer".into(),
        },
        ConfigDefault {
            key: "daemon.limits.template_fuel".into(),
            default: d.template_fuel().to_string(),
            ty: "integer".into(),
        },
        ConfigDefault {
            key: "daemon.limits.max_http_bytes".into(),
            default: d.max_http_bytes().to_string(),
            ty: "integer".into(),
        },
        ConfigDefault {
            key: "daemon.limits.max_history_rows".into(),
            default: d.max_history_rows().to_string(),
            ty: "integer".into(),
        },
        ConfigDefault {
            key: "daemon.http.rate".into(),
            default: "none".into(),
            ty: "rate".into(),
        },
        ConfigDefault {
            key: "daemon.http.jitter".into(),
            default: "0ms".into(),
            ty: "duration".into(),
        },
        ConfigDefault {
            key: "daemon.secrets.env_prefix".into(),
            default: d.secrets.env_prefix().to_string(),
            ty: "string".into(),
        },
        ConfigDefault {
            key: "daemon.secrets.ttl_secs".into(),
            default: d.secrets.ttl().as_secs().to_string(),
            ty: "integer".into(),
        },
        ConfigDefault {
            key: "daemon.stats.slow_ms".into(),
            default: format!("{}ms", stats.slow_ms.as_millis()),
            ty: "duration".into(),
        },
        ConfigDefault {
            key: "daemon.stats.history".into(),
            default: stats.history.to_string(),
            ty: "bool".into(),
        },
        ConfigDefault {
            key: "daemon.stats.store".into(),
            default: stats.store.to_string(),
            ty: "string".into(),
        },
        ConfigDefault {
            key: "daemon.providers._.cache._.decay".into(),
            default: decay_default,
            ty: "integer".into(),
        },
        ConfigDefault {
            key: "daemon.providers._.cache._.watch.ttl".into(),
            default: watch_ttl_default,
            ty: "duration".into(),
        },
        ConfigDefault {
            key: "daemon.providers._.cache._.memo.lru".into(),
            default: memo_lru_default,
            ty: "integer".into(),
        },
    ];

    let client_defaults = vec![
        ConfigDefault {
            key: "client.providers.<p>.template".into(),
            default: "{}".into(),
            ty: "table".into(),
        },
        ConfigDefault {
            key: "client.providers.<p>.macro".into(),
            default: "{}".into(),
            ty: "table".into(),
        },
        ConfigDefault {
            key: "client.providers.<p>.var".into(),
            default: "{}".into(),
            ty: "table".into(),
        },
        ConfigDefault {
            key: "client.providers._.var".into(),
            default: "{}".into(),
            ty: "table".into(),
        },
    ];

    // Allowed keys in `[daemon.providers.<p>.sources.<s>]` (from `src/shape/seeded.rs`)
    // and their `.comb.toml` project-file allowlist (from `src/project/mod.rs`).
    let source_keys = vec![
        SourceKeyDoc {
            key: "root".into(),
            allowed_in_project: true,
            summary: "Jinja expression computing the directory root for a scoped Source instance.".into(),
        },
        SourceKeyDoc {
            key: "data".into(),
            allowed_in_project: true,
            summary: "Jinja expression that gathers raw data for the Source (runs in the daemon).".into(),
        },
        SourceKeyDoc {
            key: "result".into(),
            allowed_in_project: true,
            summary: "Jinja expression or table of field expressions shaping `data` into cached fields.".into(),
        },
        SourceKeyDoc {
            key: "return".into(),
            allowed_in_project: true,
            summary: "Jinja decorator pipeline (`poll`, `watch`, `failback`, `budget`, `timeout`, `nearest`).".into(),
        },
        SourceKeyDoc {
            key: "enabled".into(),
            allowed_in_project: true,
            summary: "Boolean toggle or `{ template, poll }` gate controlling whether the Source runs.".into(),
        },
        SourceKeyDoc {
            key: "persist".into(),
            allowed_in_project: true,
            summary: "Boolean, store name, or `{ store, max_rows, max_age, dedupe, fields, exclude }` retention config (requires trust in `.comb.toml`).".into(),
        },
        SourceKeyDoc {
            key: "stats.slow_ms".into(),
            allowed_in_project: true,
            summary: "Duration threshold above which Source runs are marked slow.".into(),
        },
        SourceKeyDoc {
            key: "stats.history".into(),
            allowed_in_project: true,
            summary: "Whether to persist run timing samples for this Source.".into(),
        },
        SourceKeyDoc {
            key: "stats.store".into(),
            allowed_in_project: false,
            summary: "Named persist store for Source run stats (ignored in `.comb.toml`).".into(),
        },
        SourceKeyDoc {
            key: "stats.max_rows".into(),
            allowed_in_project: false,
            summary: "Maximum persisted stats rows per Source (ignored in `.comb.toml`).".into(),
        },
        SourceKeyDoc {
            key: "stats.max_age".into(),
            allowed_in_project: false,
            summary: "Maximum retention age for persisted stats rows (ignored in `.comb.toml`).".into(),
        },
        SourceKeyDoc {
            key: "stats.dedupe".into(),
            allowed_in_project: false,
            summary: "Whether to deduplicate consecutive identical stats rows (ignored in `.comb.toml`).".into(),
        },
    ];

    ConfigExport {
        daemon_defaults,
        client_defaults,
        source_keys,
    }
}

// ---------------------------------------------------------------------------
// 6. Providers
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct ProvidersExport {
    list: Vec<ProviderDoc>,
}

#[derive(Serialize)]
struct ProviderDoc {
    enabled_by_default: bool,
    fields: Vec<String>,
    file: String,
    name: String,
    sources: Vec<ProviderSourceDoc>,
    templates: Vec<String>,
}

#[derive(Serialize)]
struct ProviderSourceDoc {
    has_poll: bool,
    has_root: bool,
    has_watch: bool,
    name: String,
}

fn export_providers(root: &Path) -> ProvidersExport {
    let defaults_dir = root.join("defaults");
    let mut entries: Vec<PathBuf> = fs::read_dir(&defaults_dir)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", defaults_dir.display()))
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("toml"))
        .collect();
    entries.sort();

    // Read the default source return line from 00-comb.toml so we know inherited poll/watch.
    let base_return = fs::read_to_string(defaults_dir.join("00-comb.toml"))
        .ok()
        .and_then(|s| toml::from_str::<toml::Value>(&s).ok())
        .and_then(|v| {
            v.get("daemon")?
                .get("providers")?
                .get("_")?
                .get("sources")?
                .get("_")?
                .get("return")?
                .as_str()
                .map(str::to_string)
        })
        .unwrap_or_default();

    let mut providers_by_name: BTreeMap<String, ProviderDoc> = BTreeMap::new();

    for path in entries {
        let filename = path.file_name().unwrap().to_string_lossy().into_owned();
        if filename == "00-comb.toml" {
            continue;
        }
        let rel_file = format!("defaults/{filename}");
        let raw = fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        let parsed: toml::Value = toml::from_str(&raw)
            .unwrap_or_else(|e| panic!("failed to parse {}: {e}", path.display()));

        // Gather daemon.providers.<name>
        if let Some(daemon_provs) = parsed
            .get("daemon")
            .and_then(|d| d.get("providers"))
            .and_then(toml::Value::as_table)
        {
            for (name, pval) in daemon_provs {
                if name == "_" {
                    continue;
                }
                let entry = providers_by_name
                    .entry(name.clone())
                    .or_insert_with(|| ProviderDoc {
                        name: name.clone(),
                        file: rel_file.clone(),
                        enabled_by_default: true,
                        sources: Vec::new(),
                        fields: Vec::new(),
                        templates: Vec::new(),
                    });

                if let Some(enabled) = pval.get("enabled").and_then(toml::Value::as_bool) {
                    entry.enabled_by_default = enabled;
                }

                let mut field_set: BTreeSet<String> = entry.fields.iter().cloned().collect();

                if let Some(result_tbl) = pval.get("result").and_then(toml::Value::as_table) {
                    for k in result_tbl.keys() {
                        field_set.insert(k.clone());
                    }
                }

                if let Some(sources_tbl) = pval.get("sources").and_then(toml::Value::as_table) {
                    let proto = sources_tbl.get("_");
                    let proto_has_root = proto.and_then(|p| p.get("root")).is_some();
                    let proto_return = proto
                        .and_then(|p| p.get("return"))
                        .and_then(toml::Value::as_str);

                    for (sname, sval) in sources_tbl {
                        if sname == "_" {
                            continue;
                        }
                        let has_root = proto_has_root || sval.get("root").is_some();
                        let ret_line = sval
                            .get("return")
                            .and_then(toml::Value::as_str)
                            .or(proto_return)
                            .unwrap_or(&base_return);
                        let has_watch =
                            ret_line.contains("| watch(") || ret_line.contains("| watch ");
                        let has_poll = ret_line.contains("| poll(") || ret_line.contains("| poll ");

                        if let Some(res_tbl) = sval.get("result").and_then(toml::Value::as_table) {
                            for k in res_tbl.keys() {
                                field_set.insert(k.clone());
                            }
                        }

                        entry.sources.push(ProviderSourceDoc {
                            name: sname.clone(),
                            has_root,
                            has_watch,
                            has_poll,
                        });
                    }
                }

                entry.sources.sort_by(|a, b| a.name.cmp(&b.name));
                entry.fields = field_set.into_iter().collect();
            }
        }

        // Gather client.providers.<name>
        if let Some(client_provs) = parsed
            .get("client")
            .and_then(|c| c.get("providers"))
            .and_then(toml::Value::as_table)
        {
            for (name, pval) in client_provs {
                if name == "_" {
                    continue;
                }
                let entry = providers_by_name
                    .entry(name.clone())
                    .or_insert_with(|| ProviderDoc {
                        name: name.clone(),
                        file: rel_file.clone(),
                        enabled_by_default: true,
                        sources: Vec::new(),
                        fields: Vec::new(),
                        templates: Vec::new(),
                    });

                if let Some(tmpl_tbl) = pval.get("template").and_then(toml::Value::as_table) {
                    let mut tmpl_set: BTreeSet<String> = entry.templates.iter().cloned().collect();
                    collect_template_leaves("", tmpl_tbl, &mut tmpl_set);
                    entry.templates = tmpl_set.into_iter().collect();
                }
            }
        }
    }

    ProvidersExport {
        list: providers_by_name.into_values().collect(),
    }
}

fn collect_template_leaves(prefix: &str, table: &toml::Table, out: &mut BTreeSet<String>) {
    for (key, val) in table {
        let full = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        match val {
            toml::Value::Table(sub) => collect_template_leaves(&full, sub, out),
            toml::Value::String(_) => {
                out.insert(full);
            }
            _ => {}
        }
    }
}

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let export = DocExport {
        cli: export_cli(),
        polyfill: export_polyfill(&root),
        templates: export_templates(&root),
        protocol: export_protocol(&root),
        config: export_config(&root),
        providers: export_providers(&root),
    };

    // Convert through serde_json::Value so all object keys are sorted deterministically.
    let value = serde_json::to_value(&export).expect("failed to serialize DocExport");
    let json = serde_json::to_string_pretty(&value).expect("failed to format JSON");
    println!("{json}");
}

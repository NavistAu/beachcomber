//! `comb-ditty` CLI commands: `add`, `rm`, `list`, `update`, `search`, `run`, `init`, `check`, `index`, `trust`, `untrust`.

use crate::fetch::{
    FetchError, SourceBase, StagedDitty, Transport, config_basename, fetch_config_digests,
    fetch_defaults_digest, fetch_manifest, fetch_manifest_for_update, fetch_theme_digests,
    join_safe_relative, parse_spec, plugin_file_name, resolve_index_url,
    resolve_index_url_for_origin, resolve_origin, resolve_subpath, stage_from_manifest,
    theme_basename,
};
use crate::manifest::{
    DittyManifest, ManifestOrigin, display_author, is_official_auto_trusted, parse_manifest,
    validate_ditty_author, validate_ditty_name, validate_manifest, validate_manifest_for_origin,
};
use crate::registry::{
    AssetKind, AuthorTrustStore, DittyStore, InstalledFile, InstalledRecord, RegistryError,
    resolve_target_asset,
};
use beachcomber::trust::{self, How, Registry, Standing, review};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use thiserror::Error;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Execution environment injected by `main.rs` or integration tests.
pub struct Env<'a> {
    pub store: DittyStore,
    pub trust_path: PathBuf,
    pub transport: &'a dyn Transport,
    pub host_target: String,
    pub is_terminal: bool,
    pub repo_override: Option<String>,
    pub ascii: bool,
    pub color: bool,
    pub confirm: &'a dyn Fn(&str) -> io::Result<bool>,
}

/// Errors returned by `comb-ditty` commands.
#[derive(Debug, Error)]
pub enum CommandError {
    #[error(transparent)]
    Fetch(#[from] FetchError),
    #[error(transparent)]
    Registry(#[from] RegistryError),
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("trust error: {0}")]
    Trust(String),
    #[error("{0}")]
    Refused(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Ambiguous(String),
    #[error("{0}")]
    InvalidInput(String),
    #[error("{0}")]
    Cancelled(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexFile {
    #[serde(default, rename = "ditty")]
    pub ditties: Vec<IndexEntry>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub renames: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexEntry {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default)]
    pub assets: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deprecated: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub archived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved_to: Option<String>,
}

/// Backup of a single destination file or symlink used to roll back partial installs.
enum Backup {
    Absent(PathBuf),
    File {
        path: PathBuf,
        bytes: Vec<u8>,
        mode: u32,
    },
    Symlink {
        path: PathBuf,
        target: PathBuf,
    },
}

/// Install plan computed before touching the filesystem or prompting.
struct InstallPlan {
    repo_slug: String,
    rel_path: String,
    id: String,
    official: bool,
    manifest_dest: PathBuf,
    configs: Vec<(PathBuf, usize)>,
    themes: Vec<(PathBuf, usize)>,
    defaults: Option<PathBuf>,
    plugins: Vec<(PathBuf, usize)>,
    bins: Vec<(PathBuf, usize)>,
    /// `(symlink_path, target_path)` for top-level bins this ditty should expose.
    symlinks: Vec<(PathBuf, PathBuf)>,
    warnings: Vec<String>,
}

/// Install a ditty from `spec`.
pub fn cmd_add(
    env: &Env<'_>,
    spec: &str,
    allow_bin: bool,
    force: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), CommandError> {
    let parsed = parse_spec(spec)?;
    let subpath = resolve_subpath(&parsed);
    let (origin, base) = resolve_origin(&parsed, env.repo_override.as_deref())?;
    let (manifest, manifest_bytes) = fetch_manifest(&base, &origin, env.transport)?;

    let repo_slug = origin.repo_slug();
    let rel_path = subpath.as_deref().unwrap_or(&manifest.name).to_string();
    let id = format!("{repo_slug}/{rel_path}");

    if let Some(target) = &manifest.moved_to {
        return Err(CommandError::Refused(format!(
            "ditty '{id}' has moved to '{}' — run: comb ditty add {}",
            sanitize_terminal_text(target),
            sanitize_terminal_text(target)
        )));
    }
    warn_lifecycle(&id, &manifest, err);

    let official = is_official_auto_trusted(&manifest, &origin);

    // Refuse non-official bins before downloading any binary assets.
    if !manifest.bins.is_empty() && !official && !allow_bin {
        return Err(CommandError::Refused(format!(
            "refusing to install non-official ditty '{id}' containing [[bins]]: pass --allow-bin to allow executables"
        )));
    }

    let existing = env.store.load_record(&repo_slug, &rel_path)?;
    if existing.is_some() && !force {
        return Err(CommandError::Refused(format!(
            "ditty '{id}' is already installed (use --force to reinstall or 'comb ditty update {id}')"
        )));
    }

    let staging_parent = env.store.data_dir().join("staging");
    let staged = stage_from_manifest(
        manifest,
        manifest_bytes,
        origin,
        &base,
        &env.host_target,
        env.transport,
        &staging_parent,
    )?;

    install_staged(
        env,
        &staged,
        subpath.as_deref(),
        existing.as_ref(),
        official,
        out,
        err,
    )?;
    let _ = writeln!(out, "Installed {id} ({}).", staged.manifest.version);
    Ok(())
}

/// Remove an installed ditty by `<name>`, `<subpath>`, or `<repo>/<subpath>`.
pub fn cmd_rm(
    env: &Env<'_>,
    name: &str,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), CommandError> {
    let record = resolve_single_record(&env.store, name)?;
    let all_records = env.store.list_records()?;
    let mut reg = load_trust(&env.trust_path)?;

    let mut revoke_paths = Vec::new();
    for cfg in &record.configs {
        remove_if_exists(&cfg.path)?;
        revoke_paths.push(cfg.path.clone());
    }
    for theme in &record.themes {
        remove_if_exists(&theme.path)?;
    }
    if let Some(def) = &record.defaults {
        remove_if_exists(&def.path)?;
    }
    for plug in &record.plugins {
        remove_if_exists(&plug.path)?;
        revoke_paths.push(plug.path.clone());
    }

    let cfg = env.store.load_config()?;
    let order: BTreeMap<&str, usize> = cfg
        .ditties
        .iter()
        .enumerate()
        .map(|(i, e)| (e.id.as_str(), i))
        .collect();

    for bin in &record.bins {
        if let Some(bin_name) = bin.path.file_name().and_then(|s| s.to_str()) {
            let link_path = env.store.managed_bin_dir().join(bin_name);
            if symlink_points_to(&link_path, &bin.path) {
                remove_if_exists(&link_path)?;
                if let Some(promoted) =
                    pick_fallback_bin_owner(&all_records, &record.id, bin_name, &order)
                {
                    atomic_symlink(&link_path, &promoted.1)?;
                    let _ = writeln!(
                        err,
                        "note: promoted '{}' to top-level command {bin_name}",
                        promoted.0
                    );
                }
            }
        }
        remove_if_exists(&bin.path)?;
        revoke_paths.push(bin.path.clone());
    }

    let mut trust_errors = Vec::new();
    for path in &revoke_paths {
        if let Err(e) = reg.revoke(path)
            && e.kind() != io::ErrorKind::NotFound
        {
            trust_errors.push(format!("{}: {e}", path.display()));
        }
    }

    let rel_path = record.rel_path();
    remove_if_exists(&env.store.ditty_manifest_path(&record.repo_slug, rel_path))?;
    env.store.remove_record(&record.repo_slug, rel_path)?;
    env.store.unregister_ditty(&record.id)?;

    // Remove directories only when empty so unmanaged user files are never deleted.
    let cfg_root = env.store.config_dir().join(beachcomber::ditties::DIR_NAME);
    prune_empty_dir(&env.store.ditty_themes_dir(&record.repo_slug, rel_path));
    prune_empty_dir(&env.store.ditty_defaults_dir(&record.repo_slug, rel_path));
    prune_empty_ancestors(
        &env.store.ditty_config_dir(&record.repo_slug, rel_path),
        &cfg_root,
    );
    let data_root = env.store.data_dir().join(beachcomber::ditties::DIR_NAME);
    prune_empty_dir(&env.store.ditty_bin_dir(&record.repo_slug, rel_path));
    prune_empty_ancestors(
        &env.store.ditty_data_dir(&record.repo_slug, rel_path),
        &data_root,
    );

    if !trust_errors.is_empty() {
        return Err(CommandError::Trust(format!(
            "removed '{}' but failed to revoke some trust entries: {}",
            record.id,
            trust_errors.join("; ")
        )));
    }

    let _ = writeln!(out, "Removed {}.", record.id);
    Ok(())
}

/// List all installed ditties and their trust standings.
pub fn cmd_list(env: &Env<'_>, out: &mut dyn Write) -> Result<(), CommandError> {
    let records = env.store.list_records()?;
    if records.is_empty() {
        let _ = writeln!(out, "No ditties installed.");
        return Ok(());
    }
    let cfg = env.store.load_config()?;
    let reg = load_trust(&env.trust_path)?;

    let mut rows: Vec<[String; 6]> = Vec::with_capacity(records.len());
    for rec in &records {
        let enabled = cfg
            .ditties
            .iter()
            .find(|e| e.id == rec.id)
            .is_none_or(|e| e.enabled);
        let mut kinds = Vec::new();
        if !rec.configs.is_empty() {
            kinds.push("config");
        }
        if !rec.themes.is_empty() {
            kinds.push("theme");
        }
        if rec.defaults.is_some() {
            kinds.push("defaults");
        }
        if !rec.plugins.is_empty() {
            kinds.push("plugin");
        }
        if !rec.bins.is_empty() {
            kinds.push("bin");
        }
        let assets = if kinds.is_empty() {
            "-".to_string()
        } else {
            kinds.join(",")
        };
        let mut standing = if !enabled {
            "disabled".to_string()
        } else {
            record_trust_label(&reg, rec).to_string()
        };
        if rec.deprecated.is_some() {
            standing.push_str(" [deprecated]");
        }
        if rec.archived {
            standing.push_str(" [archived]");
        }
        rows.push([
            sanitize_terminal_text(&rec.id),
            sanitize_terminal_text(&rec.version),
            sanitize_terminal_text(display_author(&rec.author)),
            assets,
            standing,
            sanitize_terminal_text(&rec.origin.repo_key()),
        ]);
    }

    let headers = ["ID", "VERSION", "AUTHOR", "ASSETS", "TRUST", "SOURCE"];
    let mut widths: [usize; 6] = headers.map(str::len);
    for row in &rows {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.len());
        }
    }

    let _ = writeln!(
        out,
        "{:<w0$}  {:<w1$}  {:<w2$}  {:<w3$}  {:<w4$}  {}",
        headers[0],
        headers[1],
        headers[2],
        headers[3],
        headers[4],
        headers[5],
        w0 = widths[0],
        w1 = widths[1],
        w2 = widths[2],
        w3 = widths[3],
        w4 = widths[4],
    );
    for row in &rows {
        let _ = writeln!(
            out,
            "{:<w0$}  {:<w1$}  {:<w2$}  {:<w3$}  {:<w4$}  {}",
            row[0],
            row[1],
            row[2],
            row[3],
            row[4],
            row[5],
            w0 = widths[0],
            w1 = widths[1],
            w2 = widths[2],
            w3 = widths[3],
            w4 = widths[4],
        );
    }
    Ok(())
}

/// Update one installed ditty or all installed ditties.
pub fn cmd_update(
    env: &Env<'_>,
    name: Option<&str>,
    allow_bin: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), CommandError> {
    let targets = match name {
        Some(target) => vec![resolve_single_record(&env.store, target)?],
        None => {
            let list = env.store.list_records()?;
            if list.is_empty() {
                let _ = writeln!(out, "No ditties installed.");
                return Ok(());
            }
            list
        }
    };

    let staging_parent = env.store.data_dir().join("staging");
    let mut index_cache: BTreeMap<String, Option<IndexFile>> = BTreeMap::new();
    for existing in &targets {
        let (base, manifest, manifest_bytes) = match fetch_manifest_for_update(
            &existing.origin,
            existing.subpath.as_deref(),
            &existing.name,
            env.transport,
        ) {
            Ok(fetched) => fetched,
            Err(orig @ FetchError::HttpStatus { status: 404, .. }) => {
                if let Some(target) =
                    lookup_rename_for_record(&mut index_cache, existing, env.transport)
                {
                    let _ = writeln!(
                        err,
                        "notice: ditty '{}' has moved to '{}' — run: comb ditty add {} && comb ditty rm {}",
                        existing.id,
                        sanitize_terminal_text(&target),
                        sanitize_terminal_text(&target),
                        existing.id
                    );
                    continue;
                }
                return Err(orig.into());
            }
            Err(e) => return Err(e.into()),
        };

        if let Some(target) = &manifest.moved_to {
            let _ = writeln!(
                err,
                "notice: ditty '{}' has moved to '{}' — run: comb ditty add {} && comb ditty rm {}",
                existing.id,
                sanitize_terminal_text(target),
                sanitize_terminal_text(target),
                existing.id
            );
            continue;
        }
        warn_lifecycle(&existing.id, &manifest, err);

        if manifest.name != existing.name {
            return Err(CommandError::Refused(format!(
                "refusing update for '{}': remote manifest name changed to '{}'",
                existing.id, manifest.name
            )));
        }

        let official = is_official_auto_trusted(&manifest, &existing.origin);
        if !manifest.bins.is_empty() && !official && !allow_bin {
            if manifest_matches_existing(
                existing,
                &manifest,
                &base,
                &env.host_target,
                env.transport,
            )? {
                let _ = writeln!(
                    out,
                    "{} is already up to date ({}).",
                    existing.id, existing.version
                );
                continue;
            }
            return Err(CommandError::Refused(format!(
                "refusing to update non-official ditty '{}' containing [[bins]]: pass --allow-bin to allow executables",
                existing.id
            )));
        }

        let staged = stage_from_manifest(
            manifest,
            manifest_bytes,
            existing.origin.clone(),
            &base,
            &env.host_target,
            env.transport,
            &staging_parent,
        )?;

        if is_unchanged(existing, &staged) {
            if existing.deprecated != staged.manifest.deprecated
                || existing.archived != staged.manifest.archived
            {
                let mut refreshed = existing.clone();
                refreshed.deprecated = staged.manifest.deprecated.clone();
                refreshed.archived = staged.manifest.archived;
                env.store.save_record(&refreshed)?;
            }
            let _ = writeln!(
                out,
                "{} is already up to date ({}).",
                existing.id, existing.version
            );
            continue;
        }

        install_staged(
            env,
            &staged,
            existing.subpath.as_deref(),
            Some(existing),
            official,
            out,
            err,
        )?;
        let _ = writeln!(
            out,
            "Updated {} ({} -> {}).",
            existing.id, existing.version, staged.manifest.version
        );
    }
    Ok(())
}

/// Fetch `index.toml` from the community repository and filter by `query`.
///
/// Archived and `moved_to` entries are hidden by default unless `all` is `true`.
pub fn cmd_search(
    env: &Env<'_>,
    query: Option<&str>,
    all: bool,
    out: &mut dyn Write,
) -> Result<(), CommandError> {
    let url = resolve_index_url(env.repo_override.as_deref())?;
    let bytes = env.transport.get_bytes(&url)?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|e| FetchError::InvalidIndex(format!("not valid UTF-8: {e}")))?;
    let index: IndexFile =
        toml::from_str(text).map_err(|e| FetchError::InvalidIndex(e.to_string()))?;

    let needle = query.map(|q| q.to_ascii_lowercase());
    let matches: Vec<&IndexEntry> = index
        .ditties
        .iter()
        .filter(|entry| all || (!entry.archived && entry.moved_to.is_none()))
        .filter(|entry| match &needle {
            None => true,
            Some(q) => {
                entry.path.to_ascii_lowercase().contains(q)
                    || entry.name.to_ascii_lowercase().contains(q)
                    || entry.description.to_ascii_lowercase().contains(q)
                    || entry.author.to_ascii_lowercase().contains(q)
            }
        })
        .collect();

    if matches.is_empty() {
        let _ = writeln!(out, "No matching ditties found.");
        return Ok(());
    }

    let rows: Vec<[String; 5]> = matches
        .into_iter()
        .map(|e| {
            let assets = if e.assets.is_empty() {
                "-".to_string()
            } else {
                e.assets
                    .iter()
                    .map(|a| sanitize_terminal_text(a))
                    .collect::<Vec<_>>()
                    .join(",")
            };
            let display_path = if e.path.is_empty() { &e.name } else { &e.path };
            let mut desc_tags = Vec::new();
            if let Some(target) = &e.moved_to {
                desc_tags.push(format!("[moved -> {}]", sanitize_terminal_text(target)));
            }
            if e.deprecated.is_some() {
                desc_tags.push("[deprecated]".to_string());
            }
            if e.archived {
                desc_tags.push("[archived]".to_string());
            }
            let raw_desc = sanitize_terminal_text(&e.description);
            let description = if desc_tags.is_empty() {
                raw_desc
            } else if raw_desc.is_empty() {
                desc_tags.join(" ")
            } else {
                format!("{} {raw_desc}", desc_tags.join(" "))
            };
            [
                sanitize_terminal_text(display_path),
                sanitize_terminal_text(&e.version),
                sanitize_terminal_text(display_author(&e.author)),
                assets,
                description,
            ]
        })
        .collect();

    let headers = ["PATH", "VERSION", "AUTHOR", "ASSETS", "DESCRIPTION"];
    let mut widths: [usize; 5] = headers.map(str::len);
    for row in &rows {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.len());
        }
    }

    let _ = writeln!(
        out,
        "{:<w0$}  {:<w1$}  {:<w2$}  {:<w3$}  {}",
        headers[0],
        headers[1],
        headers[2],
        headers[3],
        headers[4],
        w0 = widths[0],
        w1 = widths[1],
        w2 = widths[2],
        w3 = widths[3],
    );
    for row in &rows {
        let _ = writeln!(
            out,
            "{:<w0$}  {:<w1$}  {:<w2$}  {:<w3$}  {}",
            row[0],
            row[1],
            row[2],
            row[3],
            row[4],
            w0 = widths[0],
            w1 = widths[1],
            w2 = widths[2],
            w3 = widths[3],
        );
    }
    Ok(())
}

/// Verify and execute a specific ditty's managed binary
/// (`<repo>/<subpath...>/<cmd>` or `<subpath...>/<cmd>` or `<name>/<cmd>`).
///
/// On Unix this replaces the current process on success and only returns on error.
pub fn cmd_run(env: &Env<'_>, target: &str, args: &[OsString]) -> Result<(), CommandError> {
    let invalid = || {
        CommandError::InvalidInput(format!(
            "invalid run target '{target}': expected '<repo>/<subpath...>/<cmd>' or '<name>/<cmd>'"
        ))
    };
    let (ditty_target, cmd_name) = target.rsplit_once('/').ok_or_else(invalid)?;
    if cmd_name.is_empty()
        || cmd_name == "."
        || cmd_name == ".."
        || cmd_name.contains(['\\', '\0'])
        || cmd_name
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(invalid());
    }
    let seg_count = ditty_target.split('/').count();
    if seg_count == 0
        || seg_count > beachcomber::ditties::MAX_ID_SEGMENTS
        || (seg_count == 1 && !beachcomber::ditties::is_valid_rel_path(ditty_target))
        || (seg_count > 1 && beachcomber::ditties::parse_id(ditty_target).is_err())
    {
        return Err(invalid());
    }

    let record = resolve_single_record(&env.store, ditty_target)?;
    let normalized = if cmd_name.starts_with("comb-") {
        cmd_name.to_string()
    } else {
        format!("comb-{cmd_name}")
    };
    let bin_entry = record
        .bins
        .iter()
        .find(|b| {
            b.path
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|f| f == cmd_name || f == normalized)
        })
        .ok_or_else(|| {
            CommandError::NotFound(format!(
                "ditty '{}' does not provide command '{cmd_name}'",
                record.id
            ))
        })?;

    let reg = load_trust(&env.trust_path)?;
    let closure = reg.closure(&bin_entry.path).map_err(|e| {
        CommandError::Trust(format!(
            "could not verify {}: {e}",
            bin_entry.path.display()
        ))
    })?;
    match closure.standing() {
        Standing::Approved => {}
        Standing::New => {
            return Err(CommandError::Refused(format!(
                "refusing to execute managed binary {}: not approved in trust.json",
                bin_entry.path.display()
            )));
        }
        Standing::Changed(_) => {
            return Err(CommandError::Refused(format!(
                "refusing to execute managed binary {}: modified since approval in trust.json",
                bin_entry.path.display()
            )));
        }
    }

    let mut cmd = Command::new(&bin_entry.path);
    cmd.args(args);

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let err = cmd.exec();
        Err(CommandError::Io {
            path: bin_entry.path.clone(),
            source: err,
        })
    }

    #[cfg(not(unix))]
    {
        let status = cmd.status().map_err(|source| CommandError::Io {
            path: bin_entry.path.clone(),
            source,
        })?;
        std::process::exit(status.code().unwrap_or(1));
    }
}

/// Scaffold a new ditty directory containing a starter `ditty.toml` and `<name>.toml`.
pub fn cmd_init(
    name: &str,
    dir: Option<&Path>,
    author: Option<&str>,
    description: Option<&str>,
    out: &mut dyn Write,
) -> Result<(), CommandError> {
    validate_ditty_name(name).map_err(FetchError::from)?;
    let author = author.unwrap_or("https://github.com/your-name");
    validate_ditty_author(author).map_err(FetchError::from)?;
    let description = description
        .map(str::to_string)
        .unwrap_or_else(|| format!("{name} provider for beachcomber"));

    let parent = dir.unwrap_or_else(|| Path::new("."));
    let target_dir = parent.join(name);
    let manifest_path = target_dir.join("ditty.toml");
    if path_exists_any(&manifest_path) {
        return Err(CommandError::Refused(format!(
            "refusing to overwrite existing {}",
            manifest_path.display()
        )));
    }

    let config_filename = format!("{name}.toml");
    let config_path = target_dir.join(&config_filename);
    if path_exists_any(&config_path) {
        return Err(CommandError::Refused(format!(
            "refusing to overwrite existing {}",
            config_path.display()
        )));
    }

    let manifest_content = format!(
        r#"# Ditty manifest — see https://beachcomber.sh/docs/ditties/authoring
name = {name_val}
version = "0.1.0"
description = {desc_val}
author = {author_val}

# Config files relative to this ditty directory
configs = [{cfg_val}]

# Required when declaring [[plugins]] or [[bins]]:
# source = "https://github.com/<owner>/<repo>"
"#,
        name_val = toml::Value::String(name.to_string()),
        desc_val = toml::Value::String(description),
        author_val = toml::Value::String(author.to_string()),
        cfg_val = toml::Value::String(config_filename),
    );

    let config_content = format!(
        r#"# Starter provider config for {name}.
# Edit this file to define your daemon Sources and client templates.

[daemon.providers.{name}.sources.status]
data = "{{{{ 'hello from {name}' }}}}"
result.message = "{{{{ data }}}}"
return = "{{{{ result | poll('60s') }}}}"
"#
    );

    atomic_write_file(&manifest_path, manifest_content.as_bytes(), false)?;
    atomic_write_file(&config_path, config_content.as_bytes(), false)?;

    let display_dir = match dir {
        None => format!("./{name}"),
        Some(_) => {
            let s = target_dir.display().to_string();
            if s.starts_with('/') || s.starts_with("./") || s.starts_with("../") {
                s
            } else {
                format!("./{s}")
            }
        }
    };

    let _ = writeln!(out, "Created ditty '{name}' in {}:", target_dir.display());
    let _ = writeln!(out, "  {}", manifest_path.display());
    let _ = writeln!(out, "  {}", config_path.display());
    let _ = writeln!(out);
    let _ = writeln!(out, "Next steps:");
    let _ = writeln!(out, "  comb ditty check {display_dir}");
    let _ = writeln!(out, "  comb ditty add {display_dir}");
    Ok(())
}

/// Validate a single ditty directory (if `PATH/ditty.toml` exists) or all ditties
/// in a multi-ditty repository (`<name>/ditty.toml` and `<topic>/<name>/ditty.toml`).
pub fn cmd_check(
    path: Option<&Path>,
    official: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), CommandError> {
    let root = path.unwrap_or_else(|| Path::new("."));
    if !root.exists() {
        return Err(CommandError::NotFound(format!(
            "path '{}' does not exist",
            root.display()
        )));
    }

    if root.join("ditty.toml").is_file() {
        let manifest = validate_single_ditty_dir(root, official)?;
        let _ = writeln!(
            out,
            "OK {} ({} {})",
            root.display(),
            manifest.name,
            manifest.version
        );
        return Ok(());
    }

    if !root.is_dir() {
        return Err(CommandError::InvalidInput(format!(
            "path '{}' is not a directory",
            root.display()
        )));
    }

    let discovered = discover_ditty_dirs(root)?;
    if discovered.is_empty() {
        return Err(CommandError::NotFound(format!(
            "no ditties found under '{}'",
            root.display()
        )));
    }

    let mut seen_names: BTreeMap<String, String> = BTreeMap::new();
    let mut failures = 0usize;

    for (rel_id, ditty_dir) in &discovered {
        match validate_single_ditty_dir(ditty_dir, official) {
            Ok(manifest) => {
                if manifest.moved_to.is_none()
                    && let Some(first) = seen_names.insert(manifest.name.clone(), rel_id.clone())
                {
                    failures += 1;
                    let _ = writeln!(
                        err,
                        "FAIL {rel_id}: duplicate ditty name '{}' (already defined in {first})",
                        manifest.name
                    );
                } else {
                    let _ = writeln!(out, "OK {rel_id} ({} {})", manifest.name, manifest.version);
                }
            }
            Err(e) => {
                failures += 1;
                let _ = writeln!(err, "FAIL {rel_id}: {e}");
            }
        }
    }

    if failures > 0 {
        return Err(CommandError::InvalidInput(format!(
            "{failures} of {} ditty check(s) failed",
            discovered.len()
        )));
    }

    let noun = if discovered.len() == 1 {
        "ditty"
    } else {
        "ditties"
    };
    let _ = writeln!(out, "Checked {} {noun}: OK.", discovered.len());
    Ok(())
}

/// Trust a ditty author (optionally scoped to `--repo` and/or `--path`), or list trusted authors.
pub fn cmd_trust(
    env: &Env<'_>,
    author: Option<&str>,
    repo: Option<&str>,
    path: Option<&str>,
    list: bool,
    out: &mut dyn Write,
) -> Result<(), CommandError> {
    if list || author.is_none() || (author == Some("list") && repo.is_none() && path.is_none()) {
        return cmd_trust_list(env, out);
    }

    let author = author.expect("checked above").trim();
    validate_ditty_author(author).map_err(FetchError::from)?;

    let repo = match repo {
        Some(r) => {
            let trimmed = r.trim();
            if trimmed.is_empty() || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
                return Err(CommandError::InvalidInput(format!(
                    "invalid --repo '{r}': must be non-empty with no whitespace or control characters"
                )));
            }
            Some(trimmed)
        }
        None => None,
    };
    let path = match path {
        Some(p) => {
            let trimmed = p.trim();
            if !beachcomber::ditties::is_valid_rel_path(trimmed) {
                return Err(CommandError::InvalidInput(format!(
                    "invalid --path '{p}': expected a safe relative ditty path (1 to 4 slug segments)"
                )));
            }
            Some(trimmed)
        }
        None => None,
    };

    let mut store = AuthorTrustStore::load(env.store.author_trust_path())?;
    let scope_label = format_trust_scope(repo, path);

    if store.has_exact(author, repo, path) {
        let _ = writeln!(
            out,
            "{} ({scope_label}): already trusted.",
            display_author(author)
        );
        return Ok(());
    }

    let _ = writeln!(out, "author  {author}");
    let _ = writeln!(out, "repo    {}", repo.unwrap_or("* (any repository)"));
    let _ = writeln!(out, "path    {}", path.unwrap_or("* (any subpath)"));
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "Trusting this author skips interactive re-approval for matching config and plugin \
         installs/updates (SHA-256 verification still runs; [[bins]] still require --allow-bin \
         and explicit review)."
    );
    let _ = writeln!(out);
    let _ = out.flush();

    if !env.is_terminal {
        return Err(CommandError::Refused(format!(
            "refusing to trust author '{author}' without an interactive terminal"
        )));
    }

    let approved =
        (env.confirm)(&format!("Trust author '{author}' ({scope_label})?")).map_err(|source| {
            CommandError::Io {
                path: env.store.author_trust_path(),
                source,
            }
        })?;
    if !approved {
        return Err(CommandError::Cancelled(format!(
            "trusting author '{author}' cancelled"
        )));
    }

    store.trust(author, repo, path)?;
    let _ = writeln!(out, "Trusted {} ({scope_label}).", display_author(author));
    Ok(())
}

/// Revoke trust for a ditty author matching the exact `(author, repo, path)` scope.
pub fn cmd_untrust(
    env: &Env<'_>,
    author: &str,
    repo: Option<&str>,
    path: Option<&str>,
    out: &mut dyn Write,
) -> Result<(), CommandError> {
    let author = author.trim();
    if author.is_empty() {
        return Err(CommandError::InvalidInput(
            "author must not be empty".to_string(),
        ));
    }
    let repo = repo.map(str::trim).filter(|s| !s.is_empty());
    let path = path.map(str::trim).filter(|s| !s.is_empty());
    let scope_label = format_trust_scope(repo, path);

    let mut store = AuthorTrustStore::load(env.store.author_trust_path())?;
    if store.untrust(author, repo, path)? {
        let _ = writeln!(
            out,
            "Removed trust for {} ({scope_label}).",
            display_author(author)
        );
    } else {
        let _ = writeln!(
            out,
            "{} ({scope_label}): was not trusted.",
            display_author(author)
        );
    }
    Ok(())
}

/// Print all trusted ditty authors from `ditty-authors.json`.
pub fn cmd_trust_list(env: &Env<'_>, out: &mut dyn Write) -> Result<(), CommandError> {
    let store = AuthorTrustStore::load(env.store.author_trust_path())?;
    let entries = store.list();
    if entries.is_empty() {
        let _ = writeln!(out, "No trusted ditty authors.");
        return Ok(());
    }

    let rows: Vec<[String; 3]> = entries
        .iter()
        .map(|entry| {
            [
                sanitize_terminal_text(display_author(&entry.author)),
                sanitize_terminal_text(entry.repo.as_deref().unwrap_or("*")),
                sanitize_terminal_text(entry.path.as_deref().unwrap_or("*")),
            ]
        })
        .collect();

    let headers = ["AUTHOR", "REPO", "PATH"];
    let mut widths: [usize; 3] = headers.map(str::len);
    for row in &rows {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.len());
        }
    }

    let _ = writeln!(
        out,
        "{:<w0$}  {:<w1$}  {}",
        headers[0],
        headers[1],
        headers[2],
        w0 = widths[0],
        w1 = widths[1],
    );
    for row in &rows {
        let _ = writeln!(
            out,
            "{:<w0$}  {:<w1$}  {}",
            row[0],
            row[1],
            row[2],
            w0 = widths[0],
            w1 = widths[1],
        );
    }
    Ok(())
}

fn format_trust_scope(repo: Option<&str>, path: Option<&str>) -> String {
    match (repo, path) {
        (None, None) => "any repo, any path".to_string(),
        (Some(r), None) => format!("repo {r}"),
        (None, Some(p)) => format!("any repo, path {p}"),
        (Some(r), Some(p)) => format!("repo {r}, path {p}"),
    }
}

/// Generate or verify `index.toml` and `index.json` for a multi-ditty repository directory.
pub fn cmd_index(
    dir: Option<&Path>,
    check: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), CommandError> {
    let root = dir.unwrap_or_else(|| Path::new("."));
    if !root.is_dir() {
        return Err(CommandError::NotFound(format!(
            "directory '{}' does not exist",
            root.display()
        )));
    }

    let discovered = discover_ditty_dirs(root)?;
    let mut seen_names: BTreeMap<String, String> = BTreeMap::new();
    let mut entries: Vec<IndexEntry> = Vec::with_capacity(discovered.len());
    let mut renames: BTreeMap<String, String> = BTreeMap::new();

    for (rel_id, ditty_dir) in &discovered {
        let manifest_path = ditty_dir.join("ditty.toml");
        let text = fs::read_to_string(&manifest_path).map_err(|source| CommandError::Io {
            path: manifest_path.clone(),
            source,
        })?;
        let manifest = parse_manifest(&text)
            .map_err(|e| CommandError::InvalidInput(format!("{rel_id}: {e}")))?;
        validate_manifest(&manifest)
            .map_err(|e| CommandError::InvalidInput(format!("{rel_id}: {e}")))?;
        if manifest.moved_to.is_none()
            && let Some(first) = seen_names.insert(manifest.name.clone(), rel_id.clone())
        {
            return Err(CommandError::InvalidInput(format!(
                "{rel_id}: duplicate ditty name '{}' (already defined in {first})",
                manifest.name
            )));
        }
        if let Some(target) = &manifest.moved_to {
            renames.insert(rel_id.clone(), target.clone());
        }
        entries.push(IndexEntry {
            path: rel_id.clone(),
            name: manifest.name.clone(),
            version: manifest.version.clone(),
            description: manifest.description.clone(),
            author: manifest.author.clone(),
            source: manifest.source.clone(),
            assets: manifest_asset_kinds(&manifest),
            deprecated: manifest.deprecated.clone(),
            archived: manifest.archived,
            moved_to: manifest.moved_to.clone(),
        });
    }

    entries.sort_by(|a, b| a.path.cmp(&b.path));
    let count = entries.len();
    let index = IndexFile {
        ditties: entries,
        renames,
    };
    let rendered_toml = render_index_toml(&index)?;
    let rendered_json = render_index_json(&index)?;
    let toml_path = root.join("index.toml");
    let json_path = root.join("index.json");

    if check {
        let mut stale = Vec::new();
        for (label, path, expected) in [
            ("index.toml", &toml_path, &rendered_toml),
            ("index.json", &json_path, &rendered_json),
        ] {
            match fs::read_to_string(path) {
                Ok(existing) if existing == *expected => {}
                Ok(existing) => {
                    write_line_diff(err, label, &existing, expected);
                    stale.push(format!("{} is out of date", path.display()));
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    stale.push(format!("{} is missing", path.display()));
                }
                Err(source) => {
                    return Err(CommandError::Io {
                        path: path.clone(),
                        source,
                    });
                }
            }
        }
        if !stale.is_empty() {
            return Err(CommandError::InvalidInput(format!(
                "{}; run 'comb ditty index' to regenerate",
                stale.join("; ")
            )));
        }
        let noun = if count == 1 { "ditty" } else { "ditties" };
        let _ = writeln!(
            out,
            "{} and {} are up to date ({count} {noun}).",
            toml_path.display(),
            json_path.display()
        );
        return Ok(());
    }

    atomic_write_file(&toml_path, rendered_toml.as_bytes(), false)?;
    atomic_write_file(&json_path, rendered_json.as_bytes(), false)?;
    let noun = if count == 1 { "ditty" } else { "ditties" };
    let _ = writeln!(
        out,
        "Wrote {} and {} ({count} {noun}).",
        toml_path.display(),
        json_path.display()
    );
    Ok(())
}

fn validate_single_ditty_dir(dir: &Path, official: bool) -> Result<DittyManifest, CommandError> {
    let canonical_dir = dir.canonicalize().map_err(|source| CommandError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    let manifest_path = canonical_dir.join("ditty.toml");
    let text = fs::read_to_string(&manifest_path).map_err(|source| CommandError::Io {
        path: manifest_path.clone(),
        source,
    })?;
    let manifest = parse_manifest(&text).map_err(FetchError::from)?;
    let origin = if official {
        ManifestOrigin::official_cove()
    } else {
        ManifestOrigin::LocalPath {
            path: canonical_dir.clone(),
        }
    };
    if !official
        && manifest
            .author
            .trim()
            .eq_ignore_ascii_case(crate::manifest::OFFICIAL_AUTHOR)
    {
        return Err(
            FetchError::from(crate::manifest::ManifestError::SpoofedOfficialAuthor {
                author: manifest.author.clone(),
                origin: origin.repo_key(),
            })
            .into(),
        );
    }
    validate_manifest_for_origin(&manifest, &origin).map_err(FetchError::from)?;

    let mut seen_basenames: BTreeMap<String, String> = BTreeMap::new();
    for rel in &manifest.configs {
        let basename = config_basename(rel)?;
        if let Some(first) = seen_basenames.insert(basename.clone(), rel.clone()) {
            return Err(FetchError::ConfigCollision {
                basename,
                first,
                second: rel.clone(),
            }
            .into());
        }

        let joined = join_safe_relative(&canonical_dir, rel)?;
        let canonical_cfg = joined.canonicalize().map_err(|source| {
            CommandError::InvalidInput(format!("config '{rel}' is missing or unreadable: {source}"))
        })?;
        if !canonical_cfg.starts_with(&canonical_dir) {
            return Err(CommandError::InvalidInput(format!(
                "config '{rel}' escapes ditty directory '{}'",
                canonical_dir.display()
            )));
        }
        if !canonical_cfg.is_file() {
            return Err(CommandError::InvalidInput(format!(
                "config '{rel}' is not a regular file"
            )));
        }

        let cfg_text = fs::read_to_string(&canonical_cfg).map_err(|source| CommandError::Io {
            path: canonical_cfg.clone(),
            source,
        })?;
        validate_ditty_config_toml(rel, &cfg_text)?;
    }

    let mut seen_theme_basenames: BTreeMap<String, String> = BTreeMap::new();
    for rel in &manifest.themes {
        let basename = theme_basename(rel)?;
        if let Some(first) = seen_theme_basenames.insert(basename.clone(), rel.clone()) {
            return Err(FetchError::ThemeCollision {
                basename,
                first,
                second: rel.clone(),
            }
            .into());
        }

        let joined = join_safe_relative(&canonical_dir, rel)?;
        let canonical_theme = joined.canonicalize().map_err(|source| {
            CommandError::InvalidInput(format!("theme '{rel}' is missing or unreadable: {source}"))
        })?;
        if !canonical_theme.starts_with(&canonical_dir) {
            return Err(CommandError::InvalidInput(format!(
                "theme '{rel}' escapes ditty directory '{}'",
                canonical_dir.display()
            )));
        }
        if !canonical_theme.is_file() {
            return Err(CommandError::InvalidInput(format!(
                "theme '{rel}' is not a regular file"
            )));
        }

        let theme_text = fs::read_to_string(&canonical_theme).map_err(|source| {
            CommandError::InvalidInput(format!("theme '{rel}' is not valid UTF-8: {source}"))
        })?;
        if rel.ends_with(".toml") {
            let _: toml::Table = toml::from_str(&theme_text).map_err(|e| {
                CommandError::InvalidInput(format!("theme '{rel}' is not valid TOML: {e}"))
            })?;
        } else if theme_text.trim().is_empty() {
            return Err(CommandError::InvalidInput(format!(
                "theme '{rel}' must not be empty"
            )));
        }
    }

    if let Some(rel) = &manifest.defaults {
        let joined = join_safe_relative(&canonical_dir, rel)?;
        let canonical_defaults = joined.canonicalize().map_err(|source| {
            CommandError::InvalidInput(format!(
                "defaults '{rel}' is missing or unreadable: {source}"
            ))
        })?;
        if !canonical_defaults.starts_with(&canonical_dir) {
            return Err(CommandError::InvalidInput(format!(
                "defaults '{rel}' escapes ditty directory '{}'",
                canonical_dir.display()
            )));
        }
        if !canonical_defaults.is_file() {
            return Err(CommandError::InvalidInput(format!(
                "defaults '{rel}' is not a regular file"
            )));
        }
        let defaults_text = fs::read_to_string(&canonical_defaults).map_err(|source| {
            CommandError::InvalidInput(format!("defaults '{rel}' is not valid UTF-8: {source}"))
        })?;
        beachcomber::self_provider::parse_ditty_defaults(&manifest.name, &defaults_text)
            .map_err(|e| CommandError::InvalidInput(format!("defaults '{rel}' is invalid: {e}")))?;
    }

    Ok(manifest)
}

fn validate_ditty_config_toml(rel: &str, cfg_text: &str) -> Result<(), CommandError> {
    let table: toml::Table = toml::from_str(cfg_text).map_err(|e| {
        CommandError::InvalidInput(format!("config '{rel}' is not valid TOML: {e}"))
    })?;
    for (key, val) in &table {
        if key != "daemon" && key != "client" {
            return Err(CommandError::InvalidInput(format!(
                "config '{rel}': unknown top-level key '{key}' (only 'daemon' and 'client' are allowed)"
            )));
        }
        let Some(section) = val.as_table() else {
            return Err(CommandError::InvalidInput(format!(
                "config '{rel}': top-level key '{key}' must be a table"
            )));
        };
        if let Some(providers) = section.get("providers").and_then(toml::Value::as_table) {
            for provider in providers.keys() {
                if provider.starts_with('_') {
                    return Err(CommandError::InvalidInput(format!(
                        "config '{rel}': provider '{provider}' in [{key}.providers] is forbidden \
                         (ditties may not define '_' or '_'-prefixed providers)"
                    )));
                }
            }
        }
    }
    Ok(())
}

/// Discover ditty directories under `root`, walking arbitrary safe relative
/// subdirectories up to [`beachcomber::ditties::MAX_REL_PATH_SEGMENTS`] deep,
/// skipping hidden directories and stopping inside any directory that contains `ditty.toml`.
fn discover_ditty_dirs(root: &Path) -> Result<Vec<(String, PathBuf)>, CommandError> {
    let mut found = Vec::new();
    discover_ditty_dirs_rec(root, Vec::new(), &mut found)?;
    Ok(found)
}

fn discover_ditty_dirs_rec(
    dir: &Path,
    segs: Vec<String>,
    found: &mut Vec<(String, PathBuf)>,
) -> Result<(), CommandError> {
    if segs.len() >= beachcomber::ditties::MAX_REL_PATH_SEGMENTS {
        return Ok(());
    }
    for (name, path) in sorted_visible_subdirs(dir)? {
        let mut next = segs.clone();
        next.push(name);
        let rel_id = next.join("/");
        if !beachcomber::ditties::is_valid_rel_path(&rel_id) {
            continue;
        }
        if path.join("ditty.toml").is_file() {
            found.push((rel_id, path));
        } else {
            discover_ditty_dirs_rec(&path, next, found)?;
        }
    }
    Ok(())
}

fn sorted_visible_subdirs(dir: &Path) -> Result<Vec<(String, PathBuf)>, CommandError> {
    let mut subdirs = Vec::new();
    let entries = fs::read_dir(dir).map_err(|source| CommandError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| CommandError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let file_type = entry.file_type().map_err(|source| CommandError::Io {
            path: entry.path(),
            source,
        })?;
        if !file_type.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        subdirs.push((name, entry.path()));
    }
    subdirs.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(subdirs)
}

fn manifest_asset_kinds(manifest: &DittyManifest) -> Vec<String> {
    let mut kinds = Vec::new();
    if !manifest.configs.is_empty() {
        kinds.push("config".to_string());
    }
    if !manifest.themes.is_empty() {
        kinds.push("theme".to_string());
    }
    if manifest.defaults.is_some() {
        kinds.push("defaults".to_string());
    }
    if !manifest.plugins.is_empty() {
        kinds.push("plugin".to_string());
    }
    if !manifest.bins.is_empty() {
        kinds.push("bin".to_string());
    }
    kinds
}

fn render_index_toml(index: &IndexFile) -> Result<String, CommandError> {
    let body = toml::to_string_pretty(index)
        .map_err(|e| CommandError::InvalidInput(format!("failed to serialize index.toml: {e}")))?;
    Ok(format!(
        "# Generated by comb-ditty index — do not edit by hand.\n\n{body}"
    ))
}

fn render_index_json(index: &IndexFile) -> Result<String, CommandError> {
    let mut body = serde_json::to_string_pretty(index)
        .map_err(|e| CommandError::InvalidInput(format!("failed to serialize index.json: {e}")))?;
    body.push('\n');
    Ok(body)
}

fn write_line_diff(err: &mut dyn Write, label: &str, existing: &str, expected: &str) {
    let old_lines: Vec<&str> = existing.lines().collect();
    let new_lines: Vec<&str> = expected.lines().collect();
    let max_len = old_lines.len().max(new_lines.len());
    let _ = writeln!(err, "--- {label} (existing)");
    let _ = writeln!(err, "+++ {label} (expected)");
    for i in 0..max_len {
        let old = old_lines.get(i).copied();
        let new = new_lines.get(i).copied();
        if old != new {
            if let Some(o) = old {
                let _ = writeln!(err, "-{o}");
            }
            if let Some(n) = new {
                let _ = writeln!(err, "+{n}");
            }
        }
    }
}

fn warn_lifecycle(id: &str, manifest: &DittyManifest, err: &mut dyn Write) {
    if let Some(msg) = &manifest.deprecated {
        let _ = writeln!(
            err,
            "warning: ditty '{id}' is deprecated: {}",
            sanitize_terminal_text(msg)
        );
    }
    if manifest.archived {
        let _ = writeln!(
            err,
            "warning: ditty '{id}' is archived and no longer maintained"
        );
    }
}

fn lookup_rename_for_record(
    cache: &mut BTreeMap<String, Option<IndexFile>>,
    record: &InstalledRecord,
    transport: &dyn Transport,
) -> Option<String> {
    let key = record.origin.repo_key();
    let index_opt = cache.entry(key).or_insert_with(|| {
        let url = resolve_index_url_for_origin(&record.origin).ok()??;
        let bytes = transport.get_bytes(&url).ok()?;
        let text = std::str::from_utf8(&bytes).ok()?;
        toml::from_str::<IndexFile>(text).ok()
    });
    let index = index_opt.as_ref()?;
    if let Some(sub) = record.subpath.as_deref()
        && let Some(target) = index.renames.get(sub)
    {
        return Some(target.clone());
    }
    index.renames.get(record.rel_path()).cloned()
}

fn install_staged(
    env: &Env<'_>,
    staged: &StagedDitty,
    subpath: Option<&str>,
    existing: Option<&InstalledRecord>,
    official: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), CommandError> {
    // Validate staged config TOML files (e.g. reject forbidden `_`-prefixed providers)
    // before prompting or touching the filesystem.
    for cfg in &staged.configs {
        let cfg_text = std::str::from_utf8(&cfg.bytes).map_err(|e| {
            CommandError::InvalidInput(format!("config '{}' is not valid UTF-8: {e}", cfg.rel_path))
        })?;
        validate_ditty_config_toml(&cfg.rel_path, cfg_text)?;
    }
    if let Some(def) = &staged.defaults {
        let def_text = std::str::from_utf8(&def.bytes).map_err(|e| {
            CommandError::InvalidInput(format!(
                "defaults '{}' is not valid UTF-8: {e}",
                def.rel_path
            ))
        })?;
        beachcomber::self_provider::parse_ditty_defaults(&staged.manifest.name, def_text).map_err(
            |e| CommandError::InvalidInput(format!("defaults '{}' is invalid: {e}", def.rel_path)),
        )?;
    }

    let all_records = env.store.list_records()?;
    let rel_path = subpath.unwrap_or(&staged.manifest.name);
    let plan = build_install_plan(
        &env.store,
        staged,
        rel_path,
        existing,
        &all_records,
        official,
    )?;

    let mut reg = load_trust(&env.trust_path)?;
    let authors = AuthorTrustStore::load(env.store.author_trust_path())?;
    let author_trusted =
        authors.is_trusted(&staged.manifest.author, &staged.origin.repo_key(), rel_path);
    let has_bins = !staged.bins.is_empty();

    let has_exec_assets =
        !plan.configs.is_empty() || !plan.plugins.is_empty() || !plan.bins.is_empty();
    let is_pure_declarative =
        !has_exec_assets && (!plan.themes.is_empty() || plan.defaults.is_some());
    let all_already_approved =
        has_exec_assets
            && plan.configs.iter().all(|(p, i)| {
                reg.lookup(p, &staged.configs[*i].sha256, None) == Standing::Approved
            })
            && plan.plugins.iter().all(|(p, i)| {
                reg.lookup(p, &staged.plugins[*i].sha256, None) == Standing::Approved
            })
            && plan
                .bins
                .iter()
                .all(|(p, i)| reg.lookup(p, &staged.bins[*i].sha256, None) == Standing::Approved);

    let how_opt: Option<How> = if is_pure_declarative {
        None
    } else if official {
        Some(How::Api {
            note: format!(
                "official NavistAu ditty {}@{}",
                plan.id, staged.manifest.version
            ),
        })
    } else if !has_bins && author_trusted {
        Some(How::Api {
            note: format!(
                "trusted author {} in {} ({}@{})",
                staged.manifest.author,
                staged.origin.repo_key(),
                plan.id,
                staged.manifest.version
            ),
        })
    } else if all_already_approved {
        None
    } else {
        let review_text = render_unified_review(&plan, staged, env.ascii, env.color);
        let _ = write!(out, "{review_text}");
        let _ = out.flush();
        if !env.is_terminal {
            return Err(CommandError::Refused(format!(
                "refusing to approve untrusted ditty '{}' without an interactive terminal",
                plan.id
            )));
        }
        let approved = (env.confirm)(&format!("Trust ditty '{}'?", plan.id)).map_err(|source| {
            CommandError::Io {
                path: env.trust_path.clone(),
                source,
            }
        })?;
        if !approved {
            return Err(CommandError::Cancelled(format!(
                "installation of '{}' cancelled (not trusted)",
                plan.id
            )));
        }
        Some(How::Terminal)
    };

    for warning in &plan.warnings {
        let _ = writeln!(err, "warning: {warning}");
    }

    // Apply all filesystem writes with full rollback on any error.
    let mut backups: Vec<Backup> = Vec::new();
    let ditties_toml_path = env.store.ditties_toml_path();
    let old_ditties_toml = match fs::read(&ditties_toml_path) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(source) => {
            return Err(CommandError::Io {
                path: ditties_toml_path,
                source,
            });
        }
    };
    let old_record_path = env.store.ditty_record_path(&plan.repo_slug, &plan.rel_path);

    let install_res = (|| -> Result<(), CommandError> {
        let mut all_new_paths: BTreeSet<PathBuf> = BTreeSet::new();

        // 1. Install ditty.toml manifest copy.
        backup_path(&mut backups, &plan.manifest_dest)?;
        atomic_write_file(&plan.manifest_dest, &staged.manifest_bytes, false)?;

        // 2. Install configs (flat basenames inside ditties/<repo>/<name>/).
        for (dest, idx) in &plan.configs {
            backup_path(&mut backups, dest)?;
            atomic_write_file(dest, &staged.configs[*idx].bytes, false)?;
            all_new_paths.insert(dest.clone());
        }

        // 2b. Install themes into <ditty-dir>/themes/<filename> (never <ditty-dir>/*.toml).
        for (dest, idx) in &plan.themes {
            backup_path(&mut backups, dest)?;
            atomic_write_file(dest, &staged.themes[*idx].bytes, false)?;
            all_new_paths.insert(dest.clone());
        }

        // 2c. Install declarative defaults into <ditty-dir>/defaults/<filename>.
        if let (Some(dest), Some(def)) = (&plan.defaults, &staged.defaults) {
            backup_path(&mut backups, dest)?;
            atomic_write_file(dest, &def.bytes, false)?;
            all_new_paths.insert(dest.clone());
        }

        // 3. Install plugins into <config_dir>/plugins/.
        for (dest, idx) in &plan.plugins {
            let bytes =
                fs::read(&staged.plugins[*idx].staged_path).map_err(|source| CommandError::Io {
                    path: staged.plugins[*idx].staged_path.clone(),
                    source,
                })?;
            backup_path(&mut backups, dest)?;
            atomic_write_file(dest, &bytes, false)?;
            all_new_paths.insert(dest.clone());
        }

        // 4. Install bins into <data_dir>/ditties/<repo>/<name>/bin/.
        for (dest, idx) in &plan.bins {
            let bytes =
                fs::read(&staged.bins[*idx].staged_path).map_err(|source| CommandError::Io {
                    path: staged.bins[*idx].staged_path.clone(),
                    source,
                })?;
            backup_path(&mut backups, dest)?;
            atomic_write_file(dest, &bytes, true)?;
            all_new_paths.insert(dest.clone());
        }

        // 5. Update top-level managed bin symlinks for uncontested/winning bins.
        for (link_path, target_path) in &plan.symlinks {
            backup_path(&mut backups, link_path)?;
            atomic_symlink(link_path, target_path)?;
        }

        // 6. Save record.json and register in ditties.toml before mutating trust.json,
        // so failures in steps 1-6 leave trust.json completely untouched.
        backup_path(&mut backups, &old_record_path)?;
        let record = InstalledRecord {
            id: plan.id.clone(),
            repo_slug: plan.repo_slug.clone(),
            name: staged.manifest.name.clone(),
            version: staged.manifest.version.clone(),
            author: staged.manifest.author.clone(),
            description: if staged.manifest.description.is_empty() {
                None
            } else {
                Some(staged.manifest.description.clone())
            },
            source: staged.manifest.source.clone(),
            origin: staged.origin.clone(),
            subpath: subpath.map(str::to_string),
            deprecated: staged.manifest.deprecated.clone(),
            archived: staged.manifest.archived,
            installed_at: unix_now(),
            configs: plan
                .configs
                .iter()
                .map(|(p, i)| InstalledFile {
                    path: p.clone(),
                    sha256: staged.configs[*i].sha256.clone(),
                    target: None,
                })
                .collect(),
            themes: plan
                .themes
                .iter()
                .map(|(p, i)| InstalledFile {
                    path: p.clone(),
                    sha256: staged.themes[*i].sha256.clone(),
                    target: None,
                })
                .collect(),
            defaults: plan.defaults.as_ref().and_then(|p| {
                staged.defaults.as_ref().map(|def| InstalledFile {
                    path: p.clone(),
                    sha256: def.sha256.clone(),
                    target: None,
                })
            }),
            plugins: plan
                .plugins
                .iter()
                .map(|(p, i)| InstalledFile {
                    path: p.clone(),
                    sha256: staged.plugins[*i].sha256.clone(),
                    target: Some(staged.plugins[*i].target.clone()),
                })
                .collect(),
            bins: plan
                .bins
                .iter()
                .map(|(p, i)| InstalledFile {
                    path: p.clone(),
                    sha256: staged.bins[*i].sha256.clone(),
                    target: Some(staged.bins[*i].target.clone()),
                })
                .collect(),
        };
        env.store.save_record(&record)?;
        env.store.register_ditty(&plan.id)?;

        // 7. Open closures, verify SHA-256 against staged digests (TOCTOU defense), and approve.
        if let Some(how) = how_opt {
            let mut closures = Vec::new();
            for (dest, idx) in &plan.configs {
                let c = reg.closure(dest).map_err(|e| {
                    CommandError::Trust(format!("could not read {}: {e}", dest.display()))
                })?;
                verify_closure_hash(&c, &staged.configs[*idx].sha256)?;
                closures.push(c);
            }
            for (dest, idx) in &plan.plugins {
                let c = reg.closure(dest).map_err(|e| {
                    CommandError::Trust(format!("could not read {}: {e}", dest.display()))
                })?;
                verify_closure_hash(&c, &staged.plugins[*idx].sha256)?;
                closures.push(c);
            }
            for (dest, idx) in &plan.bins {
                let c = reg.closure(dest).map_err(|e| {
                    CommandError::Trust(format!("could not read {}: {e}", dest.display()))
                })?;
                verify_closure_hash(&c, &staged.bins[*idx].sha256)?;
                closures.push(c);
            }
            if !closures.is_empty() {
                reg.approve_all(closures.iter().map(|c| (c, how.clone())), true)
                    .map_err(|e| CommandError::Trust(e.to_string()))?;
            }
        }

        // 8. Remove stale files previously owned by this ditty and revoke their trust entries.
        if let Some(old) = existing {
            let stale: Vec<PathBuf> = old
                .configs
                .iter()
                .chain(&old.themes)
                .chain(&old.defaults)
                .chain(&old.plugins)
                .chain(&old.bins)
                .map(|f| f.path.clone())
                .filter(|p| !all_new_paths.contains(p))
                .collect();
            let cfg = env.store.load_config()?;
            let order: BTreeMap<&str, usize> = cfg
                .ditties
                .iter()
                .enumerate()
                .map(|(i, e)| (e.id.as_str(), i))
                .collect();
            for stale_path in stale {
                if old.bins.iter().any(|b| b.path == stale_path)
                    && let Some(bin_name) = stale_path.file_name().and_then(|s| s.to_str())
                {
                    let link_path = env.store.managed_bin_dir().join(bin_name);
                    if symlink_points_to(&link_path, &stale_path) {
                        if let Err(e) = remove_if_exists(&link_path) {
                            let _ = writeln!(
                                err,
                                "warning: failed to remove stale symlink {}: {e}",
                                link_path.display()
                            );
                        } else if let Some(promoted) =
                            pick_fallback_bin_owner(&all_records, &old.id, bin_name, &order)
                        {
                            match atomic_symlink(&link_path, &promoted.1) {
                                Ok(()) => {
                                    let _ = writeln!(
                                        err,
                                        "note: promoted '{}' to top-level command {bin_name}",
                                        promoted.0
                                    );
                                }
                                Err(e) => {
                                    let _ = writeln!(
                                        err,
                                        "warning: failed to promote '{}' to top-level command {bin_name}: {e}",
                                        promoted.0
                                    );
                                }
                            }
                        }
                    }
                }
                if let Err(e) = remove_if_exists(&stale_path) {
                    let _ = writeln!(
                        err,
                        "warning: failed to remove stale asset {}: {e}",
                        stale_path.display()
                    );
                }
                if let Err(e) = reg.revoke(&stale_path)
                    && e.kind() != io::ErrorKind::NotFound
                {
                    let _ = writeln!(
                        err,
                        "warning: failed to revoke trust entry for {}: {e}",
                        stale_path.display()
                    );
                }
            }
            if plan.themes.is_empty() && !old.themes.is_empty() {
                prune_empty_dir(&env.store.ditty_themes_dir(&plan.repo_slug, &plan.rel_path));
            }
            if plan.defaults.is_none() && old.defaults.is_some() {
                prune_empty_dir(
                    &env.store
                        .ditty_defaults_dir(&plan.repo_slug, &plan.rel_path),
                );
            }
        }

        Ok(())
    })();

    if let Err(e) = install_res {
        rollback(&backups);
        if let Some(old_cfg) = old_ditties_toml {
            let _ = atomic_write_file(&env.store.ditties_toml_path(), &old_cfg, false);
        } else {
            let _ = remove_if_exists(&env.store.ditties_toml_path());
        }
        return Err(e);
    }

    Ok(())
}

fn build_install_plan(
    store: &DittyStore,
    staged: &StagedDitty,
    rel_path: &str,
    existing: Option<&InstalledRecord>,
    all_records: &[InstalledRecord],
    official: bool,
) -> Result<InstallPlan, CommandError> {
    let repo_slug = staged.origin.repo_slug();
    let id = format!("{repo_slug}/{rel_path}");

    let own_configs: BTreeSet<&Path> = existing
        .into_iter()
        .flat_map(|r| r.configs.iter().map(|f| f.path.as_path()))
        .collect();
    let own_themes: BTreeSet<&Path> = existing
        .into_iter()
        .flat_map(|r| r.themes.iter().map(|f| f.path.as_path()))
        .collect();
    let own_defaults: Option<&Path> = existing
        .and_then(|r| r.defaults.as_ref())
        .map(|f| f.path.as_path());
    let own_plugins: BTreeSet<&Path> = existing
        .into_iter()
        .flat_map(|r| r.plugins.iter().map(|f| f.path.as_path()))
        .collect();

    let mut plugin_owners: BTreeMap<&Path, &InstalledRecord> = BTreeMap::new();
    let mut bin_owners: BTreeMap<String, Vec<&InstalledRecord>> = BTreeMap::new();
    for rec in all_records {
        if rec.id == id {
            continue;
        }
        for plug in &rec.plugins {
            plugin_owners.insert(plug.path.as_path(), rec);
        }
        for bin in &rec.bins {
            if let Some(f) = bin.path.file_name().and_then(|s| s.to_str()) {
                bin_owners.entry(f.to_string()).or_default().push(rec);
            }
        }
    }

    let mut warnings = Vec::new();

    // Config destinations (flat basenames inside ditties/<repo>/<rel_path>/).
    let cfg_dir = store.ditty_config_dir(&repo_slug, rel_path);
    let mut configs = Vec::with_capacity(staged.configs.len());
    for (idx, cfg) in staged.configs.iter().enumerate() {
        let dest = cfg_dir.join(&cfg.file_name);
        if path_exists_any(&dest) && !own_configs.contains(dest.as_path()) {
            return Err(CommandError::Refused(format!(
                "refusing to overwrite unmanaged file {}",
                dest.display()
            )));
        }
        configs.push((dest, idx));
    }

    // Theme destinations (inside ditties/<repo>/<rel_path>/themes/<filename>).
    let themes_dir = store.ditty_themes_dir(&repo_slug, rel_path);
    let mut themes = Vec::with_capacity(staged.themes.len());
    for (idx, theme) in staged.themes.iter().enumerate() {
        let dest = themes_dir.join(&theme.file_name);
        if path_exists_any(&dest) && !own_themes.contains(dest.as_path()) {
            return Err(CommandError::Refused(format!(
                "refusing to overwrite unmanaged file {}",
                dest.display()
            )));
        }
        themes.push((dest, idx));
    }

    // Declarative defaults destination (inside ditties/<repo>/<rel_path>/defaults/<filename>).
    let defaults = if let Some(def) = &staged.defaults {
        let dest = store
            .ditty_defaults_dir(&repo_slug, rel_path)
            .join(&def.file_name);
        if path_exists_any(&dest) && own_defaults != Some(dest.as_path()) {
            return Err(CommandError::Refused(format!(
                "refusing to overwrite unmanaged file {}",
                dest.display()
            )));
        }
        Some(dest)
    } else {
        None
    };

    // Plugin destinations (<config_dir>/plugins/lib<name>.<ext>).
    let plugins_dir = store.plugins_dir();
    let mut plugins = Vec::with_capacity(staged.plugins.len());
    for (idx, plug) in staged.plugins.iter().enumerate() {
        let dest = plugins_dir.join(&plug.file_name);
        if let Some(owner) = plugin_owners.get(dest.as_path()) {
            return Err(CommandError::Refused(format!(
                "plugin '{}' conflicts with file {} owned by ditty '{}'",
                plug.name,
                dest.display(),
                owner.id
            )));
        }
        if path_exists_any(&dest) && !own_plugins.contains(dest.as_path()) {
            return Err(CommandError::Refused(format!(
                "refusing to overwrite unmanaged user plugin {}",
                dest.display()
            )));
        }
        plugins.push((dest, idx));
    }

    // Bin destinations and top-level symlink ownership rules.
    let bin_dir = store.ditty_bin_dir(&repo_slug, rel_path);
    let managed_bin_dir = store.managed_bin_dir();
    let mut bins = Vec::with_capacity(staged.bins.len());
    let mut symlinks = Vec::new();

    for (idx, bin) in staged.bins.iter().enumerate() {
        let dest = bin_dir.join(&bin.file_name);
        let link_path = managed_bin_dir.join(&bin.file_name);
        let own_existing_bin = existing.and_then(|r| {
            r.bins
                .iter()
                .find(|f| f.path == dest)
                .map(|f| f.path.as_path())
        });
        if path_exists_any(&dest) && own_existing_bin.is_none() {
            return Err(CommandError::Refused(format!(
                "refusing to overwrite unmanaged file {}",
                dest.display()
            )));
        }
        let other_owners = bin_owners.get(&bin.file_name);

        let link_exists = path_exists_any(&link_path);
        let link_belongs_to_self =
            own_existing_bin.is_some_and(|p| symlink_points_to(&link_path, p));
        let link_owner = other_owners.and_then(|owners| {
            owners.iter().copied().find(|r| {
                r.bins
                    .iter()
                    .any(|b| symlink_points_to(&link_path, &b.path))
            })
        });

        if link_exists && !link_belongs_to_self && link_owner.is_none() {
            return Err(CommandError::Refused(format!(
                "refusing to overwrite unmanaged file {}",
                link_path.display()
            )));
        }

        if let Some(owner) = link_owner {
            let owner_official = is_record_official(owner);
            if official && !owner_official {
                warnings.push(format!(
                    "official ditty '{id}' takes over top-level command '{}' from '{}' (still runnable via 'comb ditty run {}/{}')",
                    bin.file_name,
                    owner.id,
                    owner.id,
                    bin.file_name.strip_prefix("comb-").unwrap_or(&bin.file_name)
                ));
                symlinks.push((link_path, dest.clone()));
            } else {
                warnings.push(format!(
                    "command '{}' is already provided by '{}'; installing '{id}' binary under {} (run via 'comb ditty run {}/{}')",
                    bin.file_name,
                    owner.id,
                    dest.display(),
                    id,
                    bin.file_name.strip_prefix("comb-").unwrap_or(&bin.file_name)
                ));
            }
        } else {
            symlinks.push((link_path, dest.clone()));
        }

        bins.push((dest, idx));
    }

    // Warn on clashing Source / template / macro keys against other installed ditties.
    warn_config_key_collisions(staged, &id, all_records, &mut warnings);

    Ok(InstallPlan {
        repo_slug,
        rel_path: rel_path.to_string(),
        id,
        official,
        manifest_dest: store.ditty_manifest_path(&staged.origin.repo_slug(), rel_path),
        configs,
        themes,
        defaults,
        plugins,
        bins,
        symlinks,
        warnings,
    })
}

fn warn_config_key_collisions(
    staged: &StagedDitty,
    self_id: &str,
    all_records: &[InstalledRecord],
    warnings: &mut Vec<String>,
) {
    let mut new_keys = BTreeSet::new();
    for cfg in &staged.configs {
        if let Ok(text) = std::str::from_utf8(&cfg.bytes)
            && let Ok(val) = toml::from_str::<toml::Value>(text)
        {
            collect_source_and_template_keys(&val, &mut new_keys);
        }
    }
    if new_keys.is_empty() {
        return;
    }

    for rec in all_records {
        if rec.id == self_id {
            continue;
        }
        let mut other_keys = BTreeSet::new();
        for cfg in &rec.configs {
            if let Ok(text) = fs::read_to_string(&cfg.path)
                && let Ok(val) = toml::from_str::<toml::Value>(&text)
            {
                collect_source_and_template_keys(&val, &mut other_keys);
            }
        }
        for key in new_keys.intersection(&other_keys) {
            warnings.push(format!(
                "key '{key}' is also defined by '{}'; order in ditties.toml controls precedence (inspect with 'comb status --tree')",
                rec.id
            ));
        }
    }
}

fn collect_source_and_template_keys(val: &toml::Value, out: &mut BTreeSet<String>) {
    for section in ["daemon", "client"] {
        let Some(providers) = val
            .get(section)
            .and_then(|v| v.get("providers"))
            .and_then(toml::Value::as_table)
        else {
            continue;
        };
        for (provider, pval) in providers {
            if section == "daemon"
                && let Some(sources) = pval.get("sources").and_then(toml::Value::as_table)
            {
                for source in sources.keys() {
                    out.insert(format!("{provider}.sources.{source}"));
                }
            }
            for facet in ["template", "macro"] {
                if let Some(entries) = pval.get(facet).and_then(toml::Value::as_table) {
                    for key in entries.keys() {
                        out.insert(format!("{provider}:{facet}.{key}"));
                    }
                }
            }
        }
    }
}

fn render_unified_review(
    plan: &InstallPlan,
    staged: &StagedDitty,
    ascii: bool,
    color: bool,
) -> String {
    let mut out = String::new();
    let tag = if plan.official { " (official)" } else { "" };
    out.push_str(&format!(
        "ditty  {}  {}  by {}{tag}\n",
        sanitize_terminal_text(&plan.id),
        sanitize_terminal_text(&staged.manifest.version),
        sanitize_terminal_text(&staged.manifest.author)
    ));
    out.push_str(&format!(
        "origin {}\n",
        sanitize_terminal_text(&staged.origin.repo_key())
    ));
    if let Some(src) = &staged.manifest.source {
        out.push_str(&format!("source {}\n", sanitize_terminal_text(src)));
    }
    out.push('\n');

    let style = review::Style {
        ascii,
        ansi: color,
        changes_only: false,
    };

    for (dest, idx) in &plan.configs {
        let cfg = &staged.configs[*idx];
        out.push_str(&format!(
            "config  {}  sha256 {}\n",
            dest.display(),
            cfg.sha256
        ));
        if let Ok(text) = std::str::from_utf8(&cfg.bytes)
            && let Ok(layer) = toml::from_str::<toml::Value>(text)
        {
            let items = beachcomber::project::items(&layer, None);
            if items.is_empty() {
                out.push_str("  (no settings)\n");
            } else {
                let entries = review::diff(&[], &items);
                out.push_str(&review::render(&entries, &style));
            }
        } else {
            out.push_str("  (unparseable TOML)\n");
        }
        out.push('\n');
    }

    for (dest, idx) in &plan.themes {
        let theme = &staged.themes[*idx];
        out.push_str(&format!(
            "theme   {}  sha256 {}\n\n",
            dest.display(),
            theme.sha256
        ));
    }

    if let (Some(dest), Some(def)) = (&plan.defaults, &staged.defaults) {
        out.push_str(&format!(
            "defaults  {}  sha256 {}\n\n",
            dest.display(),
            def.sha256
        ));
    }

    for (dest, idx) in &plan.plugins {
        let plug = &staged.plugins[*idx];
        out.push_str(&format!(
            "plugin  {}  {}  sha256 {}\n  url    {}\n",
            dest.display(),
            human_size(plug.size),
            plug.sha256,
            sanitize_terminal_text(&plug.url)
        ));
        if let Some(src) = &staged.manifest.source {
            out.push_str(&format!("  source {}\n", sanitize_terminal_text(src)));
        }
        match exported_functions(&plug.staged_path) {
            Ok(exports) if exports.is_empty() => {
                out.push_str("  exports (none)\n");
            }
            Ok(exports) => {
                out.push_str(&format!("! exports {}\n", exports.join(", ")));
            }
            Err(e) => {
                out.push_str(&format!("  exports unavailable ({e})\n"));
            }
        }
        out.push('\n');
    }

    for (dest, idx) in &plan.bins {
        let bin = &staged.bins[*idx];
        out.push_str(&format!(
            "! bin     {}  {}  target {}  {}  sha256 {}\n  url    {}\n",
            bin.file_name,
            dest.display(),
            bin.target,
            human_size(bin.size),
            bin.sha256,
            sanitize_terminal_text(&bin.url)
        ));
        if let Some(src) = &staged.manifest.source {
            out.push_str(&format!("  source {}\n", sanitize_terminal_text(src)));
        }
        out.push('\n');
    }

    out
}

fn exported_functions(path: &Path) -> Result<Vec<String>, String> {
    let args: &[&str] = if cfg!(target_os = "macos") {
        &["-gU", "-j"]
    } else {
        &["-D", "--defined-only", "-j"]
    };
    let out = Command::new("nm")
        .args(args)
        .arg(path)
        .output()
        .map_err(|e| format!("nm: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    let mut names: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| {
            let stripped = l
                .strip_prefix('_')
                .filter(|_| cfg!(target_os = "macos"))
                .unwrap_or(l);
            sanitize_terminal_text(stripped)
        })
        .filter(|l| !l.is_empty())
        .collect();
    names.sort();
    names.dedup();
    Ok(names)
}

fn resolve_single_record(
    store: &DittyStore,
    target: &str,
) -> Result<InstalledRecord, CommandError> {
    let mut matches = store.find_records(target)?;
    match matches.len() {
        0 => Err(CommandError::NotFound(format!(
            "ditty '{target}' is not installed"
        ))),
        1 => Ok(matches.remove(0)),
        _ => {
            let ids: Vec<&str> = matches.iter().map(|r| r.id.as_str()).collect();
            Err(CommandError::Ambiguous(format!(
                "ambiguous ditty '{target}'; specify one of: {}",
                ids.join(", ")
            )))
        }
    }
}

fn manifest_matches_existing(
    existing: &InstalledRecord,
    manifest: &DittyManifest,
    base: &SourceBase,
    host_target: &str,
    transport: &dyn Transport,
) -> Result<bool, CommandError> {
    if existing.version != manifest.version
        || existing.configs.len() != manifest.configs.len()
        || existing.themes.len() != manifest.themes.len()
        || existing.defaults.is_some() != manifest.defaults.is_some()
        || existing.plugins.len() != manifest.plugins.len()
        || existing.bins.len() != manifest.bins.len()
    {
        return Ok(false);
    }

    for (old, spec) in existing.plugins.iter().zip(&manifest.plugins) {
        let Some(resolved) = resolve_target_asset(&spec.targets, host_target, AssetKind::Plugin)
        else {
            return Ok(false);
        };
        let file_name = plugin_file_name(&spec.name, &resolved.target);
        if old.path.file_name().and_then(|s| s.to_str()) != Some(file_name.as_str())
            || old.sha256 != resolved.asset.sha256.to_ascii_lowercase()
            || old.target.as_deref() != Some(resolved.target.as_str())
        {
            return Ok(false);
        }
    }

    for (old, spec) in existing.bins.iter().zip(&manifest.bins) {
        let Some(resolved) = resolve_target_asset(&spec.targets, host_target, AssetKind::Bin)
        else {
            return Ok(false);
        };
        if old.path.file_name().and_then(|s| s.to_str()) != Some(spec.name.as_str())
            || old.sha256 != resolved.asset.sha256.to_ascii_lowercase()
            || old.target.as_deref() != Some(resolved.target.as_str())
        {
            return Ok(false);
        }
    }

    let cfg_digests = fetch_config_digests(manifest, base, transport)?;
    if !existing
        .configs
        .iter()
        .zip(&cfg_digests)
        .all(|(old, (file_name, sha256))| {
            old.path.file_name().and_then(|s| s.to_str()) == Some(file_name.as_str())
                && old.sha256 == *sha256
        })
    {
        return Ok(false);
    }
    let theme_digests = fetch_theme_digests(manifest, base, transport)?;
    if !existing
        .themes
        .iter()
        .zip(&theme_digests)
        .all(|(old, (file_name, sha256))| {
            old.path.file_name().and_then(|s| s.to_str()) == Some(file_name.as_str())
                && old.sha256 == *sha256
        })
    {
        return Ok(false);
    }
    let defaults_digest = fetch_defaults_digest(manifest, base, transport)?;
    Ok(match (&existing.defaults, &defaults_digest) {
        (None, None) => true,
        (Some(old), Some((file_name, sha256))) => {
            old.path.file_name().and_then(|s| s.to_str()) == Some(file_name.as_str())
                && old.sha256 == *sha256
        }
        _ => false,
    })
}

fn is_unchanged(existing: &InstalledRecord, staged: &StagedDitty) -> bool {
    if existing.version != staged.manifest.version {
        return false;
    }
    let cfg_key: Vec<(Option<&str>, &str)> = existing
        .configs
        .iter()
        .map(|f| {
            (
                f.path.file_name().and_then(|s| s.to_str()),
                f.sha256.as_str(),
            )
        })
        .collect();
    let new_cfg_key: Vec<(Option<&str>, &str)> = staged
        .configs
        .iter()
        .map(|f| (Some(f.file_name.as_str()), f.sha256.as_str()))
        .collect();
    if cfg_key != new_cfg_key {
        return false;
    }
    let theme_key: Vec<(Option<&str>, &str)> = existing
        .themes
        .iter()
        .map(|f| {
            (
                f.path.file_name().and_then(|s| s.to_str()),
                f.sha256.as_str(),
            )
        })
        .collect();
    let new_theme_key: Vec<(Option<&str>, &str)> = staged
        .themes
        .iter()
        .map(|f| (Some(f.file_name.as_str()), f.sha256.as_str()))
        .collect();
    if theme_key != new_theme_key {
        return false;
    }
    let def_key = existing.defaults.as_ref().map(|f| {
        (
            f.path.file_name().and_then(|s| s.to_str()),
            f.sha256.as_str(),
        )
    });
    let new_def_key = staged
        .defaults
        .as_ref()
        .map(|f| (Some(f.file_name.as_str()), f.sha256.as_str()));
    if def_key != new_def_key {
        return false;
    }
    let plug_key: Vec<(Option<&str>, &str, Option<&str>)> = existing
        .plugins
        .iter()
        .map(|f| {
            (
                f.path.file_name().and_then(|s| s.to_str()),
                f.sha256.as_str(),
                f.target.as_deref(),
            )
        })
        .collect();
    let new_plug_key: Vec<(Option<&str>, &str, Option<&str>)> = staged
        .plugins
        .iter()
        .map(|f| {
            (
                Some(f.file_name.as_str()),
                f.sha256.as_str(),
                Some(f.target.as_str()),
            )
        })
        .collect();
    if plug_key != new_plug_key {
        return false;
    }
    let bin_key: Vec<(Option<&str>, &str, Option<&str>)> = existing
        .bins
        .iter()
        .map(|f| {
            (
                f.path.file_name().and_then(|s| s.to_str()),
                f.sha256.as_str(),
                f.target.as_deref(),
            )
        })
        .collect();
    let new_bin_key: Vec<(Option<&str>, &str, Option<&str>)> = staged
        .bins
        .iter()
        .map(|f| {
            (
                Some(f.file_name.as_str()),
                f.sha256.as_str(),
                Some(f.target.as_str()),
            )
        })
        .collect();
    bin_key == new_bin_key
}

fn is_record_official(rec: &InstalledRecord) -> bool {
    rec.author == crate::manifest::OFFICIAL_AUTHOR && rec.origin.is_default_cove()
}

fn pick_fallback_bin_owner<'a>(
    records: &'a [InstalledRecord],
    removed_id: &str,
    bin_name: &str,
    order: &BTreeMap<&str, usize>,
) -> Option<(&'a str, PathBuf)> {
    let mut candidates: Vec<(bool, usize, &'a str, PathBuf)> = Vec::new();
    for rec in records {
        if rec.id == removed_id {
            continue;
        }
        if let Some(bin) = rec
            .bins
            .iter()
            .find(|b| b.path.file_name().and_then(|s| s.to_str()) == Some(bin_name))
        {
            candidates.push((
                !is_record_official(rec),
                order.get(rec.id.as_str()).copied().unwrap_or(usize::MAX),
                rec.id.as_str(),
                bin.path.clone(),
            ));
        }
    }
    candidates.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(b.2))
    });
    candidates
        .into_iter()
        .next()
        .map(|(_, _, id, path)| (id, path))
}

fn record_trust_label(reg: &Registry, rec: &InstalledRecord) -> &'static str {
    let files: Vec<&InstalledFile> = rec
        .configs
        .iter()
        .chain(&rec.plugins)
        .chain(&rec.bins)
        .collect();
    if files.is_empty() {
        return "-";
    }
    let mut any_new = false;
    for f in files {
        match reg.closure(&f.path) {
            Ok(c) => match c.standing() {
                Standing::Approved => {}
                Standing::New => any_new = true,
                Standing::Changed(_) => return "changed",
            },
            Err(_) => return "missing",
        }
    }
    if any_new { "untrusted" } else { "trusted" }
}

fn verify_closure_hash(
    closure: &trust::Closure,
    expected_sha256: &str,
) -> Result<(), CommandError> {
    let actual = &closure.root().sha256;
    if actual != expected_sha256 {
        return Err(CommandError::Fetch(FetchError::Sha256Mismatch {
            asset: closure.root().path.display().to_string(),
            expected: expected_sha256.to_string(),
            actual: actual.clone(),
        }));
    }
    Ok(())
}

fn load_trust(path: &Path) -> Result<Registry, CommandError> {
    Registry::load(path).map_err(|e| CommandError::Trust(format!("{}: {e}", path.display())))
}

fn backup_path(backups: &mut Vec<Backup>, path: &Path) -> Result<(), CommandError> {
    if backups.iter().any(|b| match b {
        Backup::Absent(p) | Backup::File { path: p, .. } | Backup::Symlink { path: p, .. } => {
            p == path
        }
    }) {
        return Ok(());
    }
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            let target = fs::read_link(path).map_err(|source| CommandError::Io {
                path: path.to_path_buf(),
                source,
            })?;
            backups.push(Backup::Symlink {
                path: path.to_path_buf(),
                target,
            });
        }
        Ok(meta) if meta.is_file() => {
            let bytes = fs::read(path).map_err(|source| CommandError::Io {
                path: path.to_path_buf(),
                source,
            })?;
            #[cfg(unix)]
            let mode = {
                use std::os::unix::fs::PermissionsExt;
                meta.permissions().mode()
            };
            #[cfg(not(unix))]
            let mode = 0o644;
            backups.push(Backup::File {
                path: path.to_path_buf(),
                bytes,
                mode,
            });
        }
        Ok(_) => {
            return Err(CommandError::Refused(format!(
                "refusing to overwrite non-file entry {}",
                path.display()
            )));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            backups.push(Backup::Absent(path.to_path_buf()));
        }
        Err(source) => {
            return Err(CommandError::Io {
                path: path.to_path_buf(),
                source,
            });
        }
    }
    Ok(())
}

fn rollback(backups: &[Backup]) {
    for item in backups.iter().rev() {
        match item {
            Backup::Absent(p) => {
                let _ = remove_if_exists(p);
            }
            Backup::File { path, bytes, mode } => {
                let _ = atomic_write_file(path, bytes, (mode & 0o111) != 0);
            }
            Backup::Symlink { path, target } => {
                let _ = atomic_symlink(path, target);
            }
        }
    }
}

fn atomic_write_file(path: &Path, bytes: &[u8], executable: bool) -> Result<(), CommandError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|source| CommandError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut tmp_name = path.as_os_str().to_os_string();
    tmp_name.push(format!(".tmp.{}.{seq}", std::process::id()));
    let tmp_path = PathBuf::from(tmp_name);

    let write_res = (|| -> io::Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(if executable { 0o755 } else { 0o644 });
        }
        let mut f = opts.open(&tmp_path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        fs::rename(&tmp_path, path)
    })();

    if let Err(source) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(CommandError::Io {
            path: path.to_path_buf(),
            source,
        });
    }
    Ok(())
}

fn atomic_symlink(link_path: &Path, target: &Path) -> Result<(), CommandError> {
    if let Some(parent) = link_path.parent() {
        fs::create_dir_all(parent).map_err(|source| CommandError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut tmp_name = link_path.as_os_str().to_os_string();
    tmp_name.push(format!(".lnk.{}.{seq}", std::process::id()));
    let tmp_path = PathBuf::from(tmp_name);
    let _ = fs::remove_file(&tmp_path);

    #[cfg(unix)]
    let res = std::os::unix::fs::symlink(target, &tmp_path)
        .and_then(|()| fs::rename(&tmp_path, link_path));
    #[cfg(not(unix))]
    let res = fs::copy(target, &tmp_path).and_then(|_| fs::rename(&tmp_path, link_path));

    if let Err(source) = res {
        let _ = fs::remove_file(&tmp_path);
        return Err(CommandError::Io {
            path: link_path.to_path_buf(),
            source,
        });
    }
    Ok(())
}

fn path_exists_any(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn symlink_points_to(link_path: &Path, target: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(link_path) else {
        return false;
    };
    if !meta.file_type().is_symlink() {
        return false;
    }
    let Ok(actual) = fs::read_link(link_path) else {
        return false;
    };
    if actual == target {
        return true;
    }
    matches!(
        (fs::canonicalize(link_path), fs::canonicalize(target)),
        (Ok(a), Ok(b)) if a == b
    )
}

fn remove_if_exists(path: &Path) -> Result<(), CommandError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(CommandError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn prune_empty_dir(path: &Path) {
    let _ = fs::remove_dir(path);
}

fn prune_empty_ancestors(start: &Path, stop_before: &Path) {
    let mut cur = start;
    while cur != stop_before && cur.starts_with(stop_before) {
        if fs::remove_dir(cur).is_err() {
            break;
        }
        let Some(parent) = cur.parent() else {
            break;
        };
        cur = parent;
    }
}

/// Strip ANSI escape sequences and C0/C1 control characters from untrusted
/// text before rendering it to a terminal.
fn sanitize_terminal_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for ch in chars.by_ref() {
                        if ('@'..='~').contains(&ch) {
                            break;
                        }
                    }
                }
                Some(']' | 'P' | 'X' | '^' | '_') => {
                    chars.next();
                    while let Some(ch) = chars.next() {
                        if ch == '\x07' {
                            break;
                        }
                        if ch == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
            continue;
        }
        if c == '\u{009b}' {
            for ch in chars.by_ref() {
                if ('@'..='~').contains(&ch) {
                    break;
                }
            }
            continue;
        }
        if c.is_control() {
            continue;
        }
        out.push(c);
    }
    out
}

fn human_size(n: usize) -> String {
    match n {
        n if n < 1024 => format!("{n} B"),
        n if n < 1024 * 1024 => format!("{} KiB", (n + 512) / 1024),
        n => format!("{:.1} MiB", n as f64 / (1024.0 * 1024.0)),
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_terminal_text_strips_ansi_and_controls() {
        assert_eq!(
            sanitize_terminal_text(
                "ok\x1b[31mred\x1b[0m\x1b]0;title\x07\x1b]52;c;abc\x1b\\\u{009b}1m!\r\n\t\x7f\u{0085}"
            ),
            "okred!"
        );
        assert_eq!(sanitize_terminal_text("plain text 1.0"), "plain text 1.0");
    }

    struct PanicTransport;
    impl Transport for PanicTransport {
        fn get_bytes(&self, url: &str) -> Result<Vec<u8>, FetchError> {
            panic!("unexpected network fetch for local ditty: {url}");
        }
    }

    #[test]
    fn defaults_only_ditty_installs_updates_and_removes_without_trust_prompt() {
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("src/tail");
        fs::create_dir_all(&src_dir).unwrap();
        fs::write(
            src_dir.join("ditty.toml"),
            r#"
name = "tail"
version = "0.1.0"
description = "Log tail defaults"
author = "https://github.com/alice"
defaults = "tail.toml"
"#,
        )
        .unwrap();
        fs::write(src_dir.join("tail.toml"), "lines = 100\n").unwrap();

        let env = Env {
            store: DittyStore::new(tmp.path().join("config"), tmp.path().join("data")),
            trust_path: tmp.path().join("config/trust.json"),
            transport: &PanicTransport,
            host_target: "aarch64-apple-darwin".to_string(),
            is_terminal: false,
            repo_override: None,
            ascii: true,
            color: false,
            confirm: &|prompt| panic!("declarative defaults must not prompt for trust: {prompt}"),
        };

        let mut out = Vec::new();
        let mut err = Vec::new();
        // cmd_check passes for valid defaults.
        cmd_check(Some(&src_dir), false, &mut out, &mut err).unwrap();

        // cmd_add installs without terminal/trust prompt into <ditty-dir>/defaults/tail.toml.
        cmd_add(
            &env,
            src_dir.to_str().unwrap(),
            false,
            false,
            &mut out,
            &mut err,
        )
        .unwrap();
        let installed_defaults = env
            .store
            .ditty_defaults_dir("local", "tail")
            .join("tail.toml");
        assert_eq!(
            fs::read_to_string(&installed_defaults).unwrap(),
            "lines = 100\n"
        );
        assert!(
            !env.trust_path.exists(),
            "pure declarative defaults must not touch trust.json"
        );

        // Updating defaults file updates installed copy on cmd_update.
        fs::write(src_dir.join("tail.toml"), "lines = 250\n").unwrap();
        cmd_update(&env, Some("tail"), false, &mut out, &mut err).unwrap();
        assert_eq!(
            fs::read_to_string(&installed_defaults).unwrap(),
            "lines = 250\n"
        );

        // Cross-ditty spoofing in defaults is rejected on cmd_check and cmd_update.
        fs::write(src_dir.join("tail.toml"), "[ditty.other]\npwned = true\n").unwrap();
        assert!(cmd_check(Some(&src_dir), false, &mut out, &mut err).is_err());
        assert!(cmd_update(&env, Some("tail"), false, &mut out, &mut err).is_err());

        // cmd_rm removes the defaults file and prunes the empty defaults dir.
        cmd_rm(&env, "tail", &mut out, &mut err).unwrap();
        assert!(!installed_defaults.exists());
        assert!(!env.store.ditty_defaults_dir("local", "tail").exists());
    }
}

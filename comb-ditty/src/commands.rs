//! `comb-ditty` CLI commands: `add`, `rm`, `list`, `update`, `search`, `run`.

use crate::fetch::{
    FetchError, SourceBase, StagedDitty, Transport, fetch_config_digests, fetch_manifest,
    fetch_manifest_for_update, parse_spec, plugin_file_name, resolve_index_url, resolve_origin,
    resolve_subpath, stage_from_manifest,
};
use crate::manifest::{DittyManifest, is_official_auto_trusted};
use crate::registry::{
    AssetKind, AuthorTrustStore, DittyStore, InstalledFile, InstalledRecord, RegistryError,
    resolve_target_asset,
};
use beachcomber::trust::{self, How, Registry, Standing, review};
use serde::Deserialize;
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

#[derive(Debug, Deserialize)]
struct IndexFile {
    #[serde(default, rename = "ditty")]
    ditties: Vec<IndexEntry>,
}

#[derive(Debug, Deserialize)]
struct IndexEntry {
    name: String,
    version: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    assets: Vec<String>,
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
    id: String,
    official: bool,
    manifest_dest: PathBuf,
    configs: Vec<(PathBuf, usize)>,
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
    let id = format!("{repo_slug}/{}", manifest.name);
    let official = is_official_auto_trusted(&manifest, &origin);

    // Refuse non-official bins before downloading any binary assets.
    if !manifest.bins.is_empty() && !official && !allow_bin {
        return Err(CommandError::Refused(format!(
            "refusing to install non-official ditty '{id}' containing [[bins]]: pass --allow-bin to allow executables"
        )));
    }

    let existing = env.store.load_record(&repo_slug, &manifest.name)?;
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

/// Remove an installed ditty by `<name>` or `<repo>/<name>`.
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

    remove_if_exists(
        &env.store
            .ditty_manifest_path(&record.repo_slug, &record.name),
    )?;
    env.store.remove_record(&record.repo_slug, &record.name)?;
    env.store.unregister_ditty(&record.id)?;

    // Remove directories only when empty so unmanaged user files are never deleted.
    prune_empty_dir(&env.store.ditty_config_dir(&record.repo_slug, &record.name));
    prune_empty_dir(
        &env.store
            .config_dir()
            .join(beachcomber::ditties::DIR_NAME)
            .join(&record.repo_slug),
    );
    prune_empty_dir(&env.store.ditty_bin_dir(&record.repo_slug, &record.name));
    prune_empty_dir(&env.store.ditty_data_dir(&record.repo_slug, &record.name));
    prune_empty_dir(
        &env.store
            .data_dir()
            .join(beachcomber::ditties::DIR_NAME)
            .join(&record.repo_slug),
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
        let standing = if !enabled {
            "disabled"
        } else {
            record_trust_label(&reg, rec)
        };
        rows.push([
            sanitize_terminal_text(&rec.id),
            sanitize_terminal_text(&rec.version),
            sanitize_terminal_text(&rec.author),
            assets,
            standing.to_string(),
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
    for existing in &targets {
        let (base, manifest, manifest_bytes) = fetch_manifest_for_update(
            &existing.origin,
            existing.subpath.as_deref(),
            &existing.name,
            env.transport,
        )?;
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
pub fn cmd_search(
    env: &Env<'_>,
    query: Option<&str>,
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
        .filter(|entry| match &needle {
            None => true,
            Some(q) => {
                entry.name.to_ascii_lowercase().contains(q)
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
            [
                sanitize_terminal_text(&e.name),
                sanitize_terminal_text(&e.version),
                sanitize_terminal_text(&e.author),
                assets,
                sanitize_terminal_text(&e.description),
            ]
        })
        .collect();

    let headers = ["NAME", "VERSION", "AUTHOR", "ASSETS", "DESCRIPTION"];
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

/// Verify and execute a specific ditty's managed binary (`<repo>/<ditty>/<cmd>` or `<ditty>/<cmd>`).
///
/// On Unix this replaces the current process on success and only returns on error.
pub fn cmd_run(env: &Env<'_>, target: &str, args: &[OsString]) -> Result<(), CommandError> {
    let parts: Vec<&str> = target.split('/').collect();
    let (ditty_target, cmd_name) = match parts.as_slice() {
        [repo, ditty, cmd] if !repo.is_empty() && !ditty.is_empty() && !cmd.is_empty() => {
            (format!("{repo}/{ditty}"), *cmd)
        }
        [ditty, cmd] if !ditty.is_empty() && !cmd.is_empty() => ((*ditty).to_string(), *cmd),
        _ => {
            return Err(CommandError::InvalidInput(format!(
                "invalid run target '{target}': expected '<repo>/<ditty>/<cmd>' or '<ditty>/<cmd>'"
            )));
        }
    };

    let record = resolve_single_record(&env.store, &ditty_target)?;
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

fn install_staged(
    env: &Env<'_>,
    staged: &StagedDitty,
    subpath: Option<&str>,
    existing: Option<&InstalledRecord>,
    official: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), CommandError> {
    let all_records = env.store.list_records()?;
    let plan = build_install_plan(&env.store, staged, existing, &all_records, official)?;

    let mut reg = load_trust(&env.trust_path)?;
    let authors = AuthorTrustStore::load(env.store.author_trust_path())?;
    let author_trusted = authors.is_trusted(&staged.manifest.author, &staged.origin.repo_key());
    let has_bins = !staged.bins.is_empty();

    let has_any_assets =
        !plan.configs.is_empty() || !plan.plugins.is_empty() || !plan.bins.is_empty();
    let all_already_approved =
        has_any_assets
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

    let how_opt: Option<How> = if official {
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
    let old_record_path = env
        .store
        .ditty_record_path(&plan.repo_slug, &staged.manifest.name);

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
    existing: Option<&InstalledRecord>,
    all_records: &[InstalledRecord],
    official: bool,
) -> Result<InstallPlan, CommandError> {
    let repo_slug = staged.origin.repo_slug();
    let name = &staged.manifest.name;
    let id = format!("{repo_slug}/{name}");

    let own_configs: BTreeSet<&Path> = existing
        .into_iter()
        .flat_map(|r| r.configs.iter().map(|f| f.path.as_path()))
        .collect();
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

    // Config destinations (flat basenames inside ditties/<repo>/<name>/).
    let cfg_dir = store.ditty_config_dir(&repo_slug, name);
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
    let bin_dir = store.ditty_bin_dir(&repo_slug, name);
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
        id,
        official,
        manifest_dest: store.ditty_manifest_path(&staged.origin.repo_slug(), name),
        configs,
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
    Ok(existing
        .configs
        .iter()
        .zip(&cfg_digests)
        .all(|(old, (file_name, sha256))| {
            old.path.file_name().and_then(|s| s.to_str()) == Some(file_name.as_str())
                && old.sha256 == *sha256
        }))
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
}

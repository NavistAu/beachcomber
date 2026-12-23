//! `comb trust PATH`, `comb trust --list`, `comb untrust PATH`: approval of a project file
//! (`.comb.toml`, with what it includes) or a plugin library, by its exact content.
//!
//! The review is what the file would do, read through the trust registry, so what is approved
//! is what was shown: a project file's leaves laid out as `comb status --tree` lays out layers
//! (PROVIDER, FIELD, SOURCE, VALUE, PATH), acting lines marked `!` and named in SOURCE, and for
//! a file changed since it was approved, `+` / `~` / `-` with the approved text under a changed
//! leaf; a plugin's path, size, hash and exported functions, each with the config lines that
//! call it, laid out the same way. It asks on a terminal (one keypress) and refuses without
//! one: an approval is a person's.

use crate::cache::CacheRow;
use crate::cli::exit::Outcome;
use crate::cli::status_format::ChildMark;
use crate::cli::status_format::ansi;
use crate::cli::status_format::{STATUS_REVIEW, draw, pad_cols};
use crate::cli::style::Style;
use crate::trust::review::{Class, Diff, Entry, Item};
use crate::trust::{self, How, Registry, Standing};
use std::path::{Path, PathBuf};

/// Whether `path` is a plugin library (Mach-O or ELF), by its first bytes.
fn is_library(bytes: &[u8]) -> bool {
    matches!(
        bytes.get(..4),
        Some([0x7f, b'E', b'L', b'F'])
            | Some([0xcf, 0xfa, 0xed, 0xfe])
            | Some([0xce, 0xfa, 0xed, 0xfe])
            | Some([0xca, 0xfe, 0xba, 0xbe])
    )
}

/// `path` as `comb status` writes it: from `~` under `$HOME`.
fn shown(path: &Path) -> String {
    libbeachcomber::path::Home::from_env().compact_path(path)
}

/// What `root`'s standing is, in words; a change to the root itself is said without its path,
/// which the line already names.
fn standing_text(standing: &Standing, root: &Path) -> String {
    match standing {
        Standing::Approved => "trusted".into(),
        Standing::New => "not trusted (never approved here)".into(),
        Standing::Changed(changes) => {
            let what: Vec<String> = changes
                .iter()
                .map(|c| {
                    let how = match c.what {
                        trust::What::Content => "edited",
                        trust::What::Link => "now a different link",
                        trust::What::Added => "added",
                        trust::What::Removed => "removed",
                    };
                    if c.path == root {
                        how.to_string()
                    } else {
                        format!("{} {how}", shown(&c.path))
                    }
                })
                .collect();
            format!("changed since it was trusted: {}", what.join(", "))
        }
    }
}

pub fn run_trust(
    daemon: &crate::cli::connect::Daemon<'_>,
    path: Option<PathBuf>,
    list: bool,
    no_trunc: bool,
    config: &crate::config::Config,
    style: Style,
) -> Outcome {
    let mut registry = match trust::load() {
        Ok(r) => r,
        Err(e) => {
            crate::cli::report::error(
                "trust",
                format!("{}: {e}", trust::registry_path().display()),
            );
            return Outcome::Error;
        }
    };
    if list {
        return run_list(&registry);
    }
    let Some(path) = path else {
        return run_pending_inbox(daemon, &mut registry, style);
    };
    let home = std::env::var("HOME").ok();
    let head = match registry.open(&path) {
        Ok(v) => v,
        Err(e) => {
            crate::cli::report::error("trust", format!("{}: {e}", path.display()));
            return Outcome::Error;
        }
    };
    let is_bin = is_library(&head.bytes) || is_managed_ditty_bin(&head.path);
    let (closure, keep, mut items, read_only) = if is_bin {
        let closure = match registry.closure(&path) {
            Ok(c) => c,
            Err(e) => {
                crate::cli::report::error("trust", format!("{}: {e}", path.display()));
                return Outcome::Error;
            }
        };
        print!(
            "{}",
            plugin_review(&registry, &closure, &path, config, no_trunc, style)
        );
        let scope = closure.root().path.to_string_lossy().into_owned();
        let sha256 = closure.root().sha256.clone();
        let kind = if is_managed_ditty_bin(&closure.root().path) {
            trust::ui::ItemKind::Bin
        } else {
            trust::ui::ItemKind::Plugin
        };
        let call = if kind == trust::ui::ItemKind::Bin {
            "bin"
        } else {
            "plugin"
        };
        let staged = if closure.standing() == Standing::Approved {
            trust::ui::Staged::Approve
        } else {
            trust::ui::Staged::from_decision(registry.leaf_decision_hash(&scope, "*", &sha256))
        };
        let item = trust::ui::ReviewItem {
            kind,
            scope,
            provider: String::new(),
            leaf: "*".into(),
            path: None,
            text: format!(
                "{} ({} bytes, sha256:{})",
                shown(&closure.root().path),
                closure.root().bytes.len(),
                &sha256[..12.min(sha256.len())]
            ),
            was: None,
            sha256,
            calls: vec![call.into()],
            detail: Some(shown(&closure.root().path)),
            staged,
            expand: trust::ui::ExpandLevel::Compact,
            cascade: None,
        };
        (closure, true, vec![item], Vec::new())
    } else {
        let read = match crate::project::read(&registry, &path, home.as_deref()) {
            Ok(r) => r,
            Err(e) => {
                crate::cli::report::error("trust", format!("{}: {e}", path.display()));
                return Outcome::Error;
            }
        };
        print!("{}", project_review(&registry, &read, style));
        let (items, read_only) = build_project_review_items(&registry, &read);
        (read.closure, true, items, read_only)
    };
    let standing = closure.standing();
    println!();
    println!(
        "{}: {}",
        shown(&closure.root().path),
        standing_text(&standing, &closure.root().path)
    );
    if standing == Standing::Approved {
        return Outcome::Done;
    }
    if !trust::is_terminal() {
        crate::cli::report::error(
            "trust",
            "no terminal to ask on: run comb trust in a terminal to approve this",
        );
        return Outcome::Error;
    }
    // If a file has no acting leaves at all, keep the fast single-file confirmation.
    if items.is_empty() {
        return match trust::confirm(&format!("Trust {}?", shown(&closure.root().path))) {
            Ok(true) => match registry.approve(&closure, How::Terminal, keep) {
                Ok(()) => {
                    println!("Trusted. The daemon applies it in full from its next read.");
                    Outcome::Done
                }
                Err(e) => {
                    crate::cli::report::error("trust", e);
                    Outcome::Error
                }
            },
            Ok(false) => {
                println!("Not trusted.");
                Outcome::Done
            }
            Err(e) => {
                crate::cli::report::error("trust", e);
                Outcome::Error
            }
        };
    }
    // Ensure interactive review starts cleanly on the file's flagged leaves.
    for it in &mut items {
        it.expand = trust::ui::ExpandLevel::Compact;
    }
    let mut session = trust::ui::ReviewSession::new(items, read_only);
    let outcome = match trust::ui::run_interactive(
        &mut session,
        |item| fetch_cascade(daemon, item, style),
        style.color,
        style.ascii,
    ) {
        Ok(o) => o,
        Err(e) => {
            crate::cli::report::error("trust", e);
            return Outcome::Error;
        }
    };
    if outcome == trust::ui::ReviewOutcome::Cancel {
        println!("Not trusted.");
        return Outcome::Done;
    }
    // If every flagged leaf in this file was approved, approve the whole file closure.
    let all_approved = !session.items.is_empty()
        && session
            .items
            .iter()
            .all(|it| it.staged == trust::ui::Staged::Approve);
    if all_approved {
        match registry.approve(&closure, How::Terminal, keep) {
            Ok(()) => {
                println!("Trusted. The daemon applies it in full from its next read.");
                Outcome::Done
            }
            Err(e) => {
                crate::cli::report::error("trust", e);
                Outcome::Error
            }
        }
    } else {
        apply_staged_decisions(&mut registry, &session.items)
    }
}

pub fn run_untrust(path: &Path) -> Outcome {
    let mut registry = match trust::load() {
        Ok(r) => r,
        Err(e) => {
            crate::cli::report::error("untrust", e);
            return Outcome::Error;
        }
    };
    let raw = path.to_string_lossy();
    if raw.starts_with("put:") || raw.starts_with("persist:") {
        return match registry.clear_scope_leaves(&raw) {
            Ok(true) => {
                println!("{raw}: no longer trusted.");
                Outcome::Done
            }
            Ok(false) => {
                println!("{raw}: was not trusted.");
                Outcome::Done
            }
            Err(e) => {
                crate::cli::report::error("untrust", format!("{raw}: {e}"));
                Outcome::Error
            }
        };
    }
    match registry.revoke(path) {
        Ok(true) => {
            println!("{}: no longer trusted.", path.display());
            Outcome::Done
        }
        Ok(false) => {
            println!("{}: was not trusted.", path.display());
            Outcome::Done
        }
        Err(e) => {
            crate::cli::report::error("untrust", format!("{}: {e}", path.display()));
            Outcome::Error
        }
    }
}

/// Zero-arg `comb trust`: query the daemon for all pending untrusted items
/// plus scan installed ditty `record.json` files for untrusted plugins and `[[bins]]`.
fn run_pending_inbox(
    daemon: &crate::cli::connect::Daemon<'_>,
    registry: &mut Registry,
    style: Style,
) -> Outcome {
    let mut items = Vec::new();
    let mut seen_scopes: std::collections::BTreeSet<(String, String)> =
        std::collections::BTreeSet::new();

    // 1. Query daemon `introspect trust`.
    let mut daemon_err: Option<String> = None;
    match crate::cli::connect::connect(daemon) {
        Ok(socket_path) => {
            let client = crate::client::build_client(&socket_path);
            match client.introspect(libbeachcomber::IntrospectSubject::Trust, None) {
                Ok(libbeachcomber::IntrospectResponse::Other(data)) => {
                    if let Some(pending) = data.get("pending")
                        && let Ok(parsed) = serde_json::from_value::<
                            Vec<libbeachcomber::protocol::PendingTrustItem>,
                        >(pending.clone())
                    {
                        for p in parsed {
                            seen_scopes.insert((p.scope.clone(), p.leaf.clone()));
                            items.push(trust::ui::ReviewItem {
                                kind: trust::ui::ItemKind::from_str_kind(&p.kind),
                                scope: p.scope,
                                provider: p.provider,
                                leaf: p.leaf,
                                path: p.path,
                                text: p.text,
                                was: p.was,
                                sha256: p.sha256,
                                calls: p.calls,
                                detail: p.detail,
                                staged: trust::ui::Staged::Undecided,
                                expand: trust::ui::ExpandLevel::Compact,
                                cascade: None,
                            });
                        }
                    }
                }
                Ok(_) => {}
                Err(e) => daemon_err = Some(e.to_string()),
            }
        }
        Err(_) => daemon_err = Some("daemon unreachable".into()),
    }

    // 2. Scan installed ditty `record.json` manifests for untrusted plugins and `[[bins]]`.
    for ditty_item in scan_pending_ditty_artifacts(registry) {
        if seen_scopes.insert((ditty_item.scope.clone(), ditty_item.leaf.clone())) {
            items.push(ditty_item);
        }
    }

    if items.is_empty() {
        if let Some(err) = daemon_err {
            crate::cli::report::error("trust", format!("could not query daemon ({err})"));
            return Outcome::Error;
        }
        println!("Nothing pending trust.");
        return Outcome::Done;
    }

    let mut session = trust::ui::ReviewSession::new(items, Vec::new());
    if !trust::is_terminal() {
        print!("{}", session.render_overview(style.color, style.ascii));
        crate::cli::report::error(
            "trust",
            "no terminal to ask on: run comb trust in a terminal to approve this",
        );
        return Outcome::Error;
    }

    let outcome = match trust::ui::run_interactive(
        &mut session,
        |item| fetch_cascade(daemon, item, style),
        style.color,
        style.ascii,
    ) {
        Ok(o) => o,
        Err(e) => {
            crate::cli::report::error("trust", e);
            return Outcome::Error;
        }
    };
    if outcome == trust::ui::ReviewOutcome::Cancel {
        println!("No changes made.");
        return Outcome::Done;
    }
    apply_staged_decisions(registry, &session.items)
}

/// Apply staged `Approve` / `Deny` decisions to `trust.json`:
/// - Approved plugins/bins write a normal `Closure` approval (and clear any `"*"` denial).
/// - All other decisions write per-leaf entries atomically via `apply_leaf_decisions`.
fn apply_staged_decisions(registry: &mut Registry, items: &[trust::ui::ReviewItem]) -> Outcome {
    let mut approved_count = 0usize;
    let mut denied_count = 0usize;
    let mut leaf_updates: Vec<(String, String, String, Option<trust::Decision>)> = Vec::new();
    let mut binary_approvals: Vec<trust::Closure> = Vec::new();

    for item in items {
        let Some(dec) = item.staged.to_decision() else {
            continue;
        };
        match dec {
            trust::Decision::Approve => approved_count += 1,
            trust::Decision::Deny => denied_count += 1,
        }
        if matches!(
            item.kind,
            trust::ui::ItemKind::Plugin | trust::ui::ItemKind::Bin
        ) && dec == trust::Decision::Approve
        {
            match registry.closure(&item.scope) {
                Ok(c) => binary_approvals.push(c),
                Err(e) => {
                    crate::cli::report::error("trust", format!("{}: {e}", item.scope));
                    return Outcome::Error;
                }
            }
        } else {
            leaf_updates.push((
                item.scope.clone(),
                item.leaf.clone(),
                item.sha256.clone(),
                Some(dec),
            ));
        }
    }

    if !binary_approvals.is_empty() {
        let pairs: Vec<(&trust::Closure, How)> = binary_approvals
            .iter()
            .map(|c| (c, How::Terminal))
            .collect();
        if let Err(e) = registry.approve_all(pairs, true) {
            crate::cli::report::error("trust", e);
            return Outcome::Error;
        }
    }
    if !leaf_updates.is_empty()
        && let Err(e) = registry.apply_leaf_decisions(&leaf_updates, How::Terminal)
    {
        crate::cli::report::error("trust", e);
        return Outcome::Error;
    }

    println!("Applied: {approved_count} approved, {denied_count} denied.");
    Outcome::Done
}

fn is_managed_ditty_bin(path: &Path) -> bool {
    let xdg = xdg::BaseDirectories::with_prefix("beachcomber");
    let data_dir = xdg.get_data_home().unwrap_or_else(|| {
        let home = std::env::var("HOME").unwrap_or_default();
        PathBuf::from(format!("{home}/.local/share/beachcomber"))
    });
    let data_dir = data_dir.canonicalize().unwrap_or(data_dir);
    let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    canon.starts_with(data_dir.join("bin"))
        || (canon.starts_with(data_dir.join("ditties"))
            && canon.parent().and_then(|p| p.file_name()) == Some(std::ffi::OsStr::new("bin")))
}

/// Scan `$XDG_DATA_HOME/beachcomber/ditties/<repo>/<name>/record.json` for
/// installed ditty plugins and managed `[[bins]]` that are pending trust.
fn scan_pending_ditty_artifacts(registry: &Registry) -> Vec<trust::ui::ReviewItem> {
    #[derive(serde::Deserialize)]
    struct RecordFile {
        path: PathBuf,
    }
    #[derive(serde::Deserialize)]
    struct DittyRecord {
        id: String,
        version: String,
        #[serde(default)]
        plugins: Vec<RecordFile>,
        #[serde(default)]
        bins: Vec<RecordFile>,
    }

    let xdg = xdg::BaseDirectories::with_prefix("beachcomber");
    let data_dir = xdg.get_data_home().unwrap_or_else(|| {
        let home = std::env::var("HOME").unwrap_or_default();
        PathBuf::from(format!("{home}/.local/share/beachcomber"))
    });
    let ditties_root = data_dir.join("ditties");
    let Ok(repos) = std::fs::read_dir(&ditties_root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for repo_entry in repos.flatten() {
        let Ok(ditties) = std::fs::read_dir(repo_entry.path()) else {
            continue;
        };
        for ditty_entry in ditties.flatten() {
            let record_path = ditty_entry.path().join("record.json");
            let Ok(bytes) = std::fs::read(&record_path) else {
                continue;
            };
            let Ok(rec) = serde_json::from_slice::<DittyRecord>(&bytes) else {
                continue;
            };
            let iter = rec
                .plugins
                .into_iter()
                .map(|f| (trust::ui::ItemKind::Plugin, "plugin", f.path))
                .chain(
                    rec.bins
                        .into_iter()
                        .map(|f| (trust::ui::ItemKind::Bin, "bin", f.path)),
                );
            for (kind, call, path) in iter {
                let Ok(verified) = registry.open(&path) else {
                    continue;
                };
                if verified.standing == Standing::Approved {
                    continue;
                }
                let scope = verified.path.to_string_lossy().into_owned();
                if registry.leaf_decision_hash(&scope, "*", &verified.sha256)
                    == Some(trust::Decision::Deny)
                {
                    continue;
                }
                let bin_name = verified
                    .path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("binary");
                let text = if kind == trust::ui::ItemKind::Bin {
                    let cmd_hint = bin_name
                        .strip_prefix("comb-")
                        .map(|c| format!("comb {c}"))
                        .unwrap_or_else(|| format!("comb ditty run {}/{bin_name}", rec.id));
                    format!(
                        "{cmd_hint} -> {} ({} bytes, sha256:{})",
                        shown(&verified.path),
                        verified.bytes.len(),
                        &verified.sha256[..12.min(verified.sha256.len())]
                    )
                } else {
                    format!(
                        "{} ({} bytes, sha256:{})",
                        shown(&verified.path),
                        verified.bytes.len(),
                        &verified.sha256[..12.min(verified.sha256.len())]
                    )
                };
                out.push(trust::ui::ReviewItem {
                    kind,
                    scope,
                    provider: String::new(),
                    leaf: "*".into(),
                    path: None,
                    text,
                    was: None,
                    sha256: verified.sha256,
                    calls: vec![call.into()],
                    detail: Some(format!("ditty {} v{}", rec.id, rec.version)),
                    staged: trust::ui::Staged::Undecided,
                    expand: trust::ui::ExpandLevel::Compact,
                    cascade: None,
                });
            }
        }
    }
    out
}

fn build_project_review_items(
    registry: &Registry,
    read: &crate::project::Read,
) -> (Vec<trust::ui::ReviewItem>, Vec<String>) {
    let file_scope = read.closure.root().path.to_string_lossy().into_owned();
    let shown_path = shown(&read.closure.root().path);
    let approved_items: Vec<Item> = crate::project::approved_layer(registry, &read.closure)
        .map(|v| crate::project::items(&v, None))
        .unwrap_or_default();
    let current_items = crate::project::items(&read.layer, None);
    let mut acting = Vec::new();
    let mut read_only = Vec::new();
    for entry in trust::review::diff(&approved_items, &current_items) {
        if matches!(entry.diff, Diff::Removed) {
            continue;
        }
        let leaf_key = entry.item.key.join(".");
        if entry.item.class != Class::Acts {
            read_only.push(format!("{leaf_key} = {}", entry.item.text));
            continue;
        }
        let staged = trust::ui::Staged::from_decision(registry.leaf_decision(
            &file_scope,
            &leaf_key,
            &entry.item.text,
        ));
        let was = match &entry.diff {
            Diff::Changed { was } => Some(was.text.clone()),
            _ => None,
        };
        let provider = entry.item.key.get(2).cloned().unwrap_or_default();
        let calls = crate::project::acting_calls(&entry.item.text)
            .into_iter()
            .map(String::from)
            .collect();
        acting.push(trust::ui::ReviewItem {
            kind: trust::ui::ItemKind::File,
            scope: file_scope.clone(),
            provider,
            leaf: leaf_key,
            path: read
                .closure
                .root()
                .path
                .parent()
                .map(|p| p.to_string_lossy().into_owned()),
            sha256: trust::sha256_hex(entry.item.text.as_bytes()),
            text: entry.item.text,
            was,
            calls,
            detail: Some(shown_path.clone()),
            staged,
            expand: trust::ui::ExpandLevel::Compact,
            cascade: None,
        });
    }
    (acting, read_only)
}

/// Level 2 expand: fetch a `comb inspect`-like cascade view for `item` from the daemon.
fn fetch_cascade(
    daemon: &crate::cli::connect::Daemon<'_>,
    item: &trust::ui::ReviewItem,
    _style: Style,
) -> Option<String> {
    if item.provider.is_empty() || item.leaf == "*" {
        return Some(format!(
            "{} ({})\n  path:   {}\n  sha256: {}",
            item.kind.label(),
            item.detail.as_deref().unwrap_or(""),
            item.scope,
            item.sha256
        ));
    }
    let socket_path = crate::cli::connect::connect(daemon).ok()?;
    let client = crate::client::build_client(&socket_path);
    let rows = client.status().ok()?;
    let leaf_tail = item.leaf.rsplit('.').next().unwrap_or(&item.leaf);
    let matching: Vec<_> = rows
        .into_iter()
        .filter(|r| {
            r.provider == item.provider
                && (r.field == item.leaf || r.field == leaf_tail || item.leaf.ends_with(&r.field))
        })
        .collect();
    let mut out = String::new();
    out.push_str(&format!(
        "cascade for {}.{} ({})\n",
        item.provider,
        item.leaf,
        item.path.as_deref().unwrap_or("~")
    ));
    out.push_str(&format!(
        "  ▶ pending [{}] ({})\n",
        item.kind.label(),
        item.detail.as_deref().unwrap_or(&item.scope)
    ));
    if matching.is_empty() {
        out.push_str("  (no warm cache rows for this provider yet)\n");
    } else {
        for r in matching.iter().take(8) {
            let val = if r.value.is_null() {
                "—".to_string()
            } else {
                r.value.to_string()
            };
            let dir = r.path.as_deref().unwrap_or("~");
            out.push_str(&format!(
                "  ├─ {} ({})  {}  {}\n",
                r.field, r.source, dir, val
            ));
        }
    }
    Some(out)
}

pub fn run_trust_author(author: &str, repo: Option<&str>) -> Outcome {
    let path = crate::ditties::author_trust_path();
    let author = author.trim();
    let repo = repo.unwrap_or(crate::ditties::DEFAULT_REPO).trim();
    if author.is_empty() || author.chars().any(char::is_control) {
        crate::cli::report::error(
            "trust",
            "author must not be empty or contain control characters",
        );
        return Outcome::Error;
    }
    if repo.is_empty() || repo.chars().any(char::is_control) {
        crate::cli::report::error(
            "trust",
            "repo must not be empty or contain control characters",
        );
        return Outcome::Error;
    }
    let mut data = match crate::ditties::load_author_trust(&path) {
        Ok(d) => d,
        Err(e) => {
            crate::cli::report::error("trust", e);
            return Outcome::Error;
        }
    };
    println!("author  {author}");
    println!("repo    {repo}");
    println!();
    println!(
        "Trusting this author skips interactive re-approval for future config and plugin updates \
         from '{repo}' (SHA-256 verification still runs; [[bins]] still require --allow-bin and \
         explicit review)."
    );
    println!();
    if data.authors.iter().any(|entry| {
        entry.author == author && entry.repo.as_deref() == Some(repo) && entry.path.is_none()
    }) {
        println!("{author} ({repo}): trusted");
        return Outcome::Done;
    }
    println!("{author} ({repo}): not trusted");
    if !trust::is_terminal() {
        crate::cli::report::error(
            "trust",
            "no terminal to ask on: run comb trust in a terminal to approve this",
        );
        return Outcome::Error;
    }
    match trust::confirm(&format!("Trust author '{author}' in '{repo}'?")) {
        Ok(true) => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            if let Err(e) = trust_author_at(&path, &mut data, author, repo, now) {
                crate::cli::report::error("trust", e);
                return Outcome::Error;
            }
            println!("Trusted author '{author}' in '{repo}'.");
            Outcome::Done
        }
        Ok(false) => {
            println!("Not trusted.");
            Outcome::Done
        }
        Err(e) => {
            crate::cli::report::error("trust", e);
            Outcome::Error
        }
    }
}

pub fn run_untrust_author(author: &str, repo: Option<&str>) -> Outcome {
    let path = crate::ditties::author_trust_path();
    let author = author.trim();
    let repo = repo.unwrap_or(crate::ditties::DEFAULT_REPO).trim();
    if author.is_empty() || repo.is_empty() {
        crate::cli::report::error("untrust", "author and repo must not be empty");
        return Outcome::Error;
    }
    let mut data = match crate::ditties::load_author_trust(&path) {
        Ok(d) => d,
        Err(e) => {
            crate::cli::report::error("untrust", e);
            return Outcome::Error;
        }
    };
    match untrust_author_at(&path, &mut data, author, repo) {
        Ok(true) => {
            println!("{author} ({repo}): no longer trusted.");
            Outcome::Done
        }
        Ok(false) => {
            println!("{author} ({repo}): was not trusted.");
            Outcome::Done
        }
        Err(e) => {
            crate::cli::report::error("untrust", e);
            Outcome::Error
        }
    }
}

fn trust_author_at(
    path: &Path,
    data: &mut crate::ditties::AuthorTrustData,
    author: &str,
    repo: &str,
    approved_at: u64,
) -> Result<(), String> {
    if let Some(existing) = data
        .authors
        .iter_mut()
        .find(|e| e.author == author && e.repo.as_deref() == Some(repo) && e.path.is_none())
    {
        existing.approved_at = approved_at;
    } else {
        data.authors.push(crate::ditties::TrustedAuthor {
            author: author.to_string(),
            repo: Some(repo.to_string()),
            path: None,
            approved_at,
        });
        data.authors
            .sort_by(|a, b| a.repo.cmp(&b.repo).then_with(|| a.author.cmp(&b.author)));
    }
    crate::ditties::save_author_trust(path, data)
}

fn untrust_author_at(
    path: &Path,
    data: &mut crate::ditties::AuthorTrustData,
    author: &str,
    repo: &str,
) -> Result<bool, String> {
    let before = data.authors.len();
    data.authors.retain(|entry| {
        !(entry.author == author && entry.repo.as_deref() == Some(repo) && entry.path.is_none())
    });
    if data.authors.len() == before {
        return Ok(false);
    }
    crate::ditties::save_author_trust(path, data)?;
    Ok(true)
}

/// Every approval: its file, whether it still holds, when and how it was given,
/// followed by trusted ditty authors from `ditty-authors.json`.
fn run_list(registry: &Registry) -> Outcome {
    let home = std::env::var("HOME").ok();
    let now_s = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut any = false;
    for (root, approval) in registry.approvals() {
        any = true;
        let now = match registry.open(root) {
            Err(_) => "missing",
            Ok(head) if is_library(&head.bytes) => match registry.closure(root) {
                Ok(c) if c.standing() == Standing::Approved => "trusted",
                Ok(_) => "changed",
                Err(_) => "missing",
            },
            Ok(_) => match crate::project::read(registry, root, home.as_deref()) {
                Ok(r) if r.closure.standing() == Standing::Approved => "trusted",
                Ok(_) => "changed",
                Err(_) => "missing",
            },
        };
        let how = match &approval.how {
            How::Terminal => "terminal".to_string(),
            How::Grant { file, .. } => format!("grant {}", file.display()),
            How::Api { note } => format!("api ({note})"),
        };
        let at = format!(
            "{} ago",
            crate::cli::status_format::format_age(
                u128::from(now_s.saturating_sub(approval.at)) * 1000
            )
        );
        let extra = approval.members.len().saturating_sub(1);
        let members = if extra > 0 {
            format!(" (+{extra} included)")
        } else {
            String::new()
        };
        println!("{now:8} {}{members}  {at}  {how}", shown(root));
    }
    for (scope, leaf_map) in registry.leaves() {
        for (leaf, dec) in leaf_map {
            any = true;
            let status = match dec.decision {
                trust::Decision::Approve => "approved",
                trust::Decision::Deny => "denied",
            };
            let at = format!(
                "{} ago",
                crate::cli::status_format::format_age(
                    u128::from(now_s.saturating_sub(dec.at)) * 1000
                )
            );
            let how = match &dec.how {
                How::Terminal => "terminal".to_string(),
                How::Grant { file, .. } => format!("grant {}", file.display()),
                How::Api { note } => format!("api ({note})"),
            };
            let display_scope = if scope.starts_with("put:") || scope.starts_with("persist:") {
                scope.clone()
            } else {
                shown(Path::new(scope))
            };
            println!("{status:8} {display_scope} [{leaf}]  {at}  {how}");
        }
    }
    let authors_path = crate::ditties::author_trust_path();
    let authors = match crate::ditties::load_author_trust(&authors_path) {
        Ok(data) => data,
        Err(e) => {
            crate::cli::report::error("trust", e);
            return Outcome::Error;
        }
    };
    for entry in &authors.authors {
        any = true;
        let at = format!(
            "{} ago",
            crate::cli::status_format::format_age(
                u128::from(now_s.saturating_sub(entry.approved_at)) * 1000
            )
        );
        let repo_label = entry.repo.as_deref().unwrap_or("*");
        let scope = match &entry.path {
            Some(p) => format!("{repo_label}:{p}"),
            None => repo_label.to_string(),
        };
        println!(
            "{:8} {} in {}  {at}  ditty author",
            "author", entry.author, scope
        );
    }
    if !any {
        println!("Nothing is trusted.");
    }
    Outcome::Done
}

/// A plugin's review, drawn as a project file's is: a header line (path, size, hash; a changed
/// library marked `~` with what was approved on a `was` line), then each exported function
/// with the config lines that call it, `!` for what runs inside the daemon, `+` / `-` for an
/// export added or gone since approval, and a closing `!` line.
fn plugin_review(
    registry: &Registry,
    closure: &trust::Closure,
    asked: &Path,
    config: &crate::config::Config,
    no_trunc: bool,
    style: Style,
) -> String {
    let lib = closure.root();
    let hash = |sha: &str| match no_trunc {
        true => sha.to_string(),
        false => short_hash(sha, style.ascii),
    };
    let changed = matches!(closure.standing(), Standing::Changed(_));
    let was_sha = closure
        .approved(&lib.path)
        .filter(|_| changed)
        .map(|m| m.sha256.clone());
    let was = was_sha
        .as_deref()
        .and_then(|sha| registry.snapshot(sha).ok().flatten());
    let path = shown(&lib.path);
    let mark = if changed { "~ " } else { "" };
    let mut out = format!(
        "plugin  {mark}{path}   {}   sha256 {}\n",
        human_size(lib.bytes.len()),
        hash(&lib.sha256)
    );
    if changed {
        let indent = " ".repeat(mark.len() + term_width(&path));
        let size = was
            .as_ref()
            .map_or_else(|| "size not kept".to_string(), |b| human_size(b.len()));
        let sha = was_sha.as_deref().map_or_else(String::new, hash);
        out.push_str(&format!("    was {indent}   {size}   sha256 {sha}\n"));
    }
    if let Some(target) = &lib.link {
        out.push_str(&format!("link to {}\n", shown(target)));
    }
    out.push('\n');
    let names = match exported_functions(&lib.bytes) {
        Ok(names) => names,
        Err(e) => {
            out.push_str(&format!("Its exports could not be listed: {e}\n"));
            return out;
        }
    };
    let before = was
        .as_deref()
        .and_then(|b| exported_functions(b).ok())
        .unwrap_or_else(|| names.clone());
    let used = callers(registry, config, &[asked, &lib.path]);
    let mut rows: Vec<(bool, String, String)> = Vec::new();
    let mut all: Vec<&String> = names.iter().chain(&before).collect();
    all.sort();
    all.dedup();
    for name in all {
        let (now, then) = (names.contains(name), before.contains(name));
        let change = match (now, then) {
            (true, false) => "+ ",
            (false, true) => "- ",
            _ => "",
        };
        let by: Vec<&str> = used
            .iter()
            .filter(|(f, _)| f == name)
            .map(|(_, w)| w.as_str())
            .collect();
        let by = if by.is_empty() {
            "-".to_string()
        } else {
            by.join(", ")
        };
        rows.push((now, format!("{change}{name}"), by));
    }
    if rows.is_empty() {
        out.push_str("It exports nothing.\n");
        return out;
    }
    let width = rows
        .iter()
        .map(|(_, n, _)| term_width(n))
        .max()
        .unwrap_or(0)
        .max("FUNCTION".len());
    let header = format!("{}  USED BY", pad_cols("FUNCTION", width + 2));
    out.push_str(&ansi::wrap(&header, ansi::Color::Bold, style.color));
    out.push('\n');
    for (acts, name, by) in &rows {
        let lead = if *acts { "! " } else { "  " };
        let line = format!("{lead}{}  {by}", pad_cols(name, width));
        if *acts && style.color {
            out.push_str(&format!("\x1b[1m{line}\x1b[22m\n"));
        } else {
            out.push_str(&line);
            out.push('\n');
        }
    }
    out.push_str(&format!(
        "\n! {} function{} run{} inside the daemon as you. Trust only a library you built or whose \
         source you trust.\n",
        names.len(),
        if names.len() == 1 { "" } else { "s" },
        if names.len() == 1 { "s" } else { "" },
    ));
    out
}

/// Display columns of `s`.
fn term_width(s: &str) -> usize {
    libbeachcomber::term::width(s)
}

/// A size as a person reads it: bytes, KiB or MiB.
fn human_size(n: usize) -> String {
    match n {
        n if n < 1024 => format!("{n} B"),
        n if n < 1024 * 1024 => format!("{} KiB", (n + 512) / 1024),
        n => format!("{:.1} MiB", n as f64 / (1024.0 * 1024.0)),
    }
}

/// A sha256 cut to its first 8 and last 7 digits.
fn short_hash(sha: &str, ascii: bool) -> String {
    if sha.len() <= 16 {
        return sha.to_string();
    }
    let ell = if ascii { "..." } else { "\u{2026}" };
    format!("{}{ell}{}", &sha[..8], &sha[sha.len() - 7..])
}

/// The config lines that call a function of the library at `lib` (`_.plugin('<name>',
/// '<function>', ...)`, the name its path, its file name or the name the search path finds it
/// by), from the composed config and every project file approved: (function, where) with
/// where as `provider.source  leaf` or `provider:template  leaf`.
fn callers(
    registry: &Registry,
    config: &crate::config::Config,
    lib: &[&Path],
) -> Vec<(String, String)> {
    let mut texts: Vec<Item> = crate::project::items(config.composed(), None);
    let home = std::env::var("HOME").ok();
    for (root, _) in registry.approvals() {
        if let Ok(read) = crate::project::read(registry, root, home.as_deref()) {
            texts.extend(crate::project::items(&read.layer, None));
        }
    }
    let mut out = Vec::new();
    for item in texts {
        for (name, function) in plugin_calls(&item.text) {
            if lib.iter().any(|l| names_library(&name, l, home.as_deref())) {
                let (provider, field) = address(&item.key);
                let at = match provider.strip_suffix(":source") {
                    Some(p) => match field.split_once('.') {
                        Some((s, leaf)) => format!("{p}.{s}  {leaf}"),
                        None => format!("{p}.{field}"),
                    },
                    None => format!("{provider}  {field}"),
                };
                if !out.contains(&(function.clone(), at.clone())) {
                    out.push((function, at));
                }
            }
        }
    }
    out
}

/// The literal `(name, function)` of each `plugin('<name>', '<function>'` call in `text`.
fn plugin_calls(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (at, _) in text.match_indices("plugin(") {
        let rest = &text[at + "plugin(".len()..];
        let mut args = Vec::new();
        let mut chars = rest.trim_start();
        for _ in 0..2 {
            let Some(q) = chars.chars().next().filter(|c| *c == '\'' || *c == '"') else {
                break;
            };
            let Some(end) = chars[1..].find(q) else { break };
            args.push(chars[1..1 + end].to_string());
            chars = chars[end + 2..].trim_start();
            chars = chars.strip_prefix(',').unwrap_or(chars).trim_start();
        }
        if let [name, function] = args.as_slice() {
            out.push((name.clone(), function.clone()));
        }
    }
    out
}

/// Whether a `plugin()` name means the library at `lib`: its path (`~` expanded), its file
/// name, or the bare name the search path turns into `lib<name>.so` / `.dylib`.
fn names_library(name: &str, lib: &Path, home: Option<&str>) -> bool {
    if let Ok(p) = libbeachcomber::path::expand_tilde(name, home)
        && p.is_absolute()
    {
        return p == lib || std::fs::canonicalize(&p).is_ok_and(|p| p == lib);
    }
    let file = lib.file_name().and_then(|f| f.to_str()).unwrap_or("");
    file == name
        || ["so", "dylib"]
            .iter()
            .any(|ext| file == format!("lib{name}.{ext}") || file == format!("{name}.{ext}"))
}

/// The global functions `bytes` (a library) defines, read with `nm` from a private copy of
/// exactly those bytes, so what is listed is what is approved.
fn exported_functions(bytes: &[u8]) -> Result<Vec<String>, String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let copy = std::env::temp_dir().join(format!("comb-trust-{}.lib", std::process::id()));
    let _ = std::fs::remove_file(&copy);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&copy)
        .and_then(|mut f| f.write_all(bytes))
        .map_err(|e| e.to_string())?;
    struct Gone<'a>(&'a Path);
    impl Drop for Gone<'_> {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(self.0);
        }
    }
    let _gone = Gone(&copy);
    let args: &[&str] = if cfg!(target_os = "macos") {
        &["-gU", "-j"]
    } else {
        &["-D", "--defined-only", "-j"]
    };
    let out = std::process::Command::new("nm")
        .args(args)
        .arg(&copy)
        .output()
        .map_err(|e| format!("nm: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    let mut names: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .map(|l| {
            l.strip_prefix('_')
                .filter(|_| cfg!(target_os = "macos"))
                .unwrap_or(l)
                .to_string()
        })
        .collect();
    names.sort();
    names.dedup();
    Ok(names)
}

/// A project file's review: its leaves as rows, changes against the approved version marked,
/// acting lines marked `!`, then what it ignores.
fn project_review(registry: &Registry, read: &crate::project::Read, style: Style) -> String {
    let current = crate::project::items(&read.layer, Some(&read.closure));
    let entries: Vec<Entry> = match read.closure.standing() {
        Standing::Changed(_) => {
            let approved = crate::project::approved_layer(registry, &read.closure)
                .map(|layer| crate::project::items(&layer, None))
                .unwrap_or_default();
            // Includes compared by path, as items under `include`.
            let mut approved = approved;
            if let Some(a) = read.closure.approval() {
                let root = &read.closure.root().path;
                let main = trust::main_checkout(root);
                for p in a.members.keys() {
                    if p != root && Some(p) != main.as_ref() {
                        approved.insert(
                            0,
                            Item::new(&["include"], p.display().to_string(), Class::Reads),
                        );
                    }
                }
            }
            crate::trust::review::diff(&approved, &current)
        }
        _ => crate::trust::review::diff(&current, &current),
    };
    let dir = read
        .closure
        .root()
        .path
        .parent()
        .map(|d| d.display().to_string());
    let mut rows = Vec::new();
    let mut marks = Vec::new();
    let mut acting = Vec::new();
    for entry in &entries {
        let (provider, field) = address(&entry.item.key);
        let change = match entry.diff {
            Diff::Same => "  ",
            Diff::Added => "+ ",
            Diff::Removed => "- ",
            Diff::Changed { .. } => "~ ",
        };
        let acts = entry.item.class == Class::Acts;
        let source = match (&entry.item.label, acts) {
            (Some(l), true) => format!("! {l}"),
            _ => "  reads".to_string(),
        };
        acting.push(acts);
        rows.push(CacheRow {
            provider,
            field: format!("{change}{field}"),
            source,
            value: entry.item.text.clone().into(),
            path: dir.clone(),
            ..CacheRow::default()
        });
        marks.push(None);
        if let Diff::Changed { was } = &entry.diff {
            acting.push(was.class == Class::Acts);
            rows.push(CacheRow {
                source: match (&was.label, was.class) {
                    (Some(l), Class::Acts) => format!("! {l}"),
                    _ => "  reads".to_string(),
                },
                value: was.text.clone().into(),
                path: dir.clone(),
                ..CacheRow::default()
            });
            marks.push(Some(ChildMark {
                last: true,
                answered: false,
                template: false,
                line: None,
                under: None,
                origin: false,
                was: true,
            }));
        }
    }
    let mut out = String::new();
    out.push_str(&format!(
        "project file  {}\n",
        shown(&read.closure.root().path)
    ));
    for member in read.closure.members().iter().skip(1) {
        out.push_str(&format!("includes      {}\n", shown(&member.path)));
    }
    out.push('\n');
    if rows.is_empty() {
        out.push_str("It sets nothing.\n");
    } else {
        let table = draw(&rows, &marks, false, None, style.ascii, &STATUS_REVIEW);
        // Header first, then one line per row: an acting row in bold, never a colour, so it
        // keeps the terminal's own contrast.
        for (i, line) in table.lines().enumerate() {
            let bold = style.color && i > 0 && acting.get(i - 1).copied().unwrap_or(false);
            if bold {
                out.push_str(&format!("\x1b[1m{line}\x1b[22m\n"));
            } else {
                out.push_str(line);
                out.push('\n');
            }
        }
        let n = entries
            .iter()
            .filter(|e| e.diff != Diff::Removed && e.item.class == Class::Acts)
            .count();
        if n > 0 {
            out.push_str(&format!(
                "\n! {n} line(s) act: run a program, reach the network or load code. Untrusted, \
                 they are off and the rest applies.\n"
            ));
        }
    }
    for w in read.warnings.iter().chain(&read.errors) {
        out.push_str(&format!("warn: {w}\n"));
    }
    out
}

/// A leaf's PROVIDER and FIELD, as `comb status` names them: `prompt:template` and `tools`
/// for `[client.providers.prompt] template.tools`.
fn address(key: &[String]) -> (String, String) {
    let k: Vec<&str> = key.iter().map(String::as_str).collect();
    match k.as_slice() {
        [
            "client" | "daemon",
            "providers",
            p,
            facet @ ("template" | "macro"),
            rest @ ..,
        ] => (format!("{p}:{facet}"), rest.join(".")),
        ["daemon", "providers", p, "sources", rest @ ..] => (format!("{p}:source"), rest.join(".")),
        ["client" | "daemon", "providers", p, rest @ ..] => ((*p).to_string(), rest.join(".")),
        [first, rest @ ..] => ((*first).to_string(), rest.join(".")),
        [] => (String::new(), String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_leaf_is_named_as_status_names_it() {
        let k = |s: &str| s.split('.').map(String::from).collect::<Vec<_>>();
        assert_eq!(
            address(&k("client.providers.prompt.template.tools")),
            ("prompt:template".into(), "tools".into())
        );
        assert_eq!(
            address(&k("daemon.providers.p.sources.s.data")),
            ("p:source".into(), "s.data".into())
        );
        assert_eq!(address(&k("include")), ("include".into(), String::new()));
    }

    #[test]
    fn a_plugin_call_names_its_library_and_function() {
        assert_eq!(
            plugin_calls("{{ _.plugin('demo', 'bc_sum', 1) ~ plugin(\"/x/libd.so\",\"f\") }}"),
            [
                ("demo".to_string(), "bc_sum".to_string()),
                ("/x/libd.so".to_string(), "f".to_string())
            ]
        );
        let lib = Path::new("/p/libdemo.dylib");
        assert!(names_library("demo", lib, None));
        assert!(names_library("libdemo.dylib", lib, None));
        assert!(names_library("/p/libdemo.dylib", lib, None));
        assert!(!names_library("other", lib, None));
    }

    #[test]
    fn sizes_and_hashes_read_short() {
        assert_eq!(human_size(523_264), "511 KiB");
        assert_eq!(human_size(300), "300 B");
        assert_eq!(human_size(3 * 1024 * 1024), "3.0 MiB");
        let sha = "91c0572c00000000000000000000000000000000000000000000000000ae3819a";
        assert_eq!(short_hash(sha, false), "91c0572c\u{2026}ae3819a");
    }

    #[test]
    fn libraries_are_told_by_their_first_bytes() {
        assert!(is_library(b"\x7fELF...."));
        assert!(is_library(&[0xcf, 0xfa, 0xed, 0xfe, 0]));
        assert!(!is_library(b"[client]\n"));
    }

    #[test]
    fn author_trust_round_trips_exact_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = crate::ditties::author_trust_path_for(dir.path());
        let mut data = crate::ditties::load_author_trust(&path).unwrap();
        assert!(data.authors.is_empty());

        trust_author_at(&path, &mut data, "alice", crate::ditties::DEFAULT_REPO, 42).unwrap();
        trust_author_at(&path, &mut data, "bob", "other/repo", 99).unwrap();

        let json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(json["version"], 1);
        assert_eq!(
            json["authors"],
            serde_json::json!([
                {"author": "alice", "repo": "NavistAu/beachcomber-cove", "approved_at": 42},
                {"author": "bob", "repo": "other/repo", "approved_at": 99}
            ])
        );

        let mut reloaded = crate::ditties::load_author_trust(&path).unwrap();
        assert!(
            untrust_author_at(&path, &mut reloaded, "alice", crate::ditties::DEFAULT_REPO).unwrap()
        );
        assert!(!untrust_author_at(&path, &mut reloaded, "alice", "other/repo").unwrap());
        assert_eq!(reloaded.authors.len(), 1);
        assert_eq!(reloaded.authors[0].author, "bob");
    }
}

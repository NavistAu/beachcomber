//! Local ditty registry (`ditties.toml` + per-ditty install records), author
//! trust store (`ditty-authors.json`), and target asset resolution.

use crate::manifest::{ManifestOrigin, TargetAsset};
pub use beachcomber::ditties::{AUTHOR_TRUST_FILE_NAME, TrustedAuthor};
use beachcomber::ditties::{
    AUTHOR_TRUST_VERSION, AuthorTrustData, DittiesConfig, InstalledDittyEntry,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use thiserror::Error;

/// Filename of each ditty's install metadata under
/// `~/.local/share/beachcomber/ditties/<repo-slug>/<name>/`.
pub const RECORD_FILE_NAME: &str = "record.json";

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Kind of compiled asset being resolved for a host target triple.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetKind {
    /// Native C-ABI plugin library: requires an exact target/libc match.
    Plugin,
    /// Standalone CLI binary: on Linux `*-unknown-linux-gnu`, falls back to
    /// `*-unknown-linux-musl` when no exact `gnu` artifact is published.
    Bin,
}

/// Resolved target triple and asset reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTarget<'a> {
    pub target: String,
    pub asset: &'a TargetAsset,
}

/// Recorded destination path and SHA-256 of an installed ditty file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledFile {
    pub path: PathBuf,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

/// Per-ditty installation record persisted at
/// `<data_dir>/ditties/<repo-slug>/<name>/record.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledRecord {
    pub id: String,
    pub repo_slug: String,
    pub name: String,
    pub version: String,
    pub author: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub origin: ManifestOrigin,
    /// Relative ditty subdirectory inside `origin` when installed from a
    /// multi-ditty repo (`owner/repo:sub/path`) or cove lookup (`comb/ui`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subpath: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deprecated: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub archived: bool,
    pub installed_at: u64,
    #[serde(default)]
    pub configs: Vec<InstalledFile>,
    #[serde(default)]
    pub themes: Vec<InstalledFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defaults: Option<InstalledFile>,
    #[serde(default)]
    pub plugins: Vec<InstalledFile>,
    #[serde(default)]
    pub bins: Vec<InstalledFile>,
}

impl InstalledRecord {
    /// Relative ditty path under `ditties/<repo_slug>/` (e.g. `"comb/ui"`, `"spotify"`).
    pub fn rel_path(&self) -> &str {
        self.id
            .split_once('/')
            .map(|(_, rel)| rel)
            .unwrap_or(&self.name)
    }
}

/// Errors from registry and author-trust store operations.
#[derive(Debug, Error)]
pub enum RegistryError {
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid ditties.toml: {0}")]
    InvalidConfig(String),
    #[error("invalid data in {path}: {message}")]
    InvalidData { path: PathBuf, message: String },
    #[error("invalid input: {0}")]
    InvalidInput(String),
}

/// Resolve the matching compiled asset in `targets` for `host_target` and `kind`.
///
/// - [`AssetKind::Plugin`]: strictly requires an exact `host_target` match so
///   `dlopen` never loads a mismatched libc ABI on Linux.
/// - [`AssetKind::Bin`]: prefers an exact `host_target` match; on Linux
///   `*-unknown-linux-gnu`, falls back to `*-unknown-linux-musl` when no exact
///   `gnu` binary is published.
pub fn resolve_target_asset<'a>(
    targets: &'a BTreeMap<String, TargetAsset>,
    host_target: &str,
    kind: AssetKind,
) -> Option<ResolvedTarget<'a>> {
    if let Some(asset) = targets.get(host_target) {
        return Some(ResolvedTarget {
            target: host_target.to_string(),
            asset,
        });
    }
    if kind == AssetKind::Bin
        && let Some(arch) = host_target.strip_suffix("-unknown-linux-gnu")
    {
        let musl = format!("{arch}-unknown-linux-musl");
        if let Some(asset) = targets.get(&musl) {
            return Some(ResolvedTarget {
                target: musl,
                asset,
            });
        }
    }
    None
}

/// Compile-time host target triple for the running `comb-ditty` binary.
pub fn current_host_target() -> &'static str {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "aarch64-apple-darwin"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "x86_64-apple-darwin"
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
    {
        "x86_64-unknown-linux-gnu"
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64", target_env = "gnu"))]
    {
        "aarch64-unknown-linux-gnu"
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "musl"))]
    {
        "x86_64-unknown-linux-musl"
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64", target_env = "musl"))]
    {
        "aarch64-unknown-linux-musl"
    }
    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"),
        all(target_os = "linux", target_arch = "aarch64", target_env = "gnu"),
        all(target_os = "linux", target_arch = "x86_64", target_env = "musl"),
        all(target_os = "linux", target_arch = "aarch64", target_env = "musl"),
    )))]
    {
        "unknown"
    }
}

/// Local ditty store managing `~/.config/beachcomber/ditties.toml` and
/// `~/.local/share/beachcomber/ditties/<repo-slug>/<name>/record.json`.
#[derive(Debug, Clone)]
pub struct DittyStore {
    config_dir: PathBuf,
    data_dir: PathBuf,
}

impl DittyStore {
    pub fn new(config_dir: PathBuf, data_dir: PathBuf) -> Self {
        Self {
            config_dir,
            data_dir,
        }
    }

    pub fn from_xdg() -> Self {
        let xdg = xdg::BaseDirectories::with_prefix("beachcomber");
        let home = std::env::var("HOME").unwrap_or_default();
        let config_dir = xdg
            .get_config_home()
            .unwrap_or_else(|| PathBuf::from(format!("{home}/.config/beachcomber")));
        let data_dir = xdg
            .get_data_home()
            .unwrap_or_else(|| PathBuf::from(format!("{home}/.local/share/beachcomber")));
        Self {
            config_dir,
            data_dir,
        }
    }

    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn ditties_toml_path(&self) -> PathBuf {
        self.config_dir.join(beachcomber::ditties::FILE_NAME)
    }

    pub fn ditty_config_dir(&self, repo_slug: &str, rel_path: &str) -> PathBuf {
        join_rel_path(
            self.config_dir
                .join(beachcomber::ditties::DIR_NAME)
                .join(repo_slug),
            rel_path,
        )
    }

    pub fn ditty_themes_dir(&self, repo_slug: &str, rel_path: &str) -> PathBuf {
        self.ditty_config_dir(repo_slug, rel_path)
            .join(beachcomber::ditties::THEMES_DIR_NAME)
    }

    pub fn ditty_defaults_dir(&self, repo_slug: &str, rel_path: &str) -> PathBuf {
        self.ditty_config_dir(repo_slug, rel_path)
            .join(beachcomber::ditties::DEFAULTS_DIR_NAME)
    }

    pub fn plugins_dir(&self) -> PathBuf {
        self.config_dir.join("plugins")
    }

    pub fn ditty_data_dir(&self, repo_slug: &str, rel_path: &str) -> PathBuf {
        join_rel_path(
            self.data_dir
                .join(beachcomber::ditties::DIR_NAME)
                .join(repo_slug),
            rel_path,
        )
    }

    pub fn ditty_record_path(&self, repo_slug: &str, rel_path: &str) -> PathBuf {
        self.ditty_data_dir(repo_slug, rel_path)
            .join(RECORD_FILE_NAME)
    }

    pub fn ditty_manifest_path(&self, repo_slug: &str, rel_path: &str) -> PathBuf {
        self.ditty_data_dir(repo_slug, rel_path).join("ditty.toml")
    }

    pub fn ditty_bin_dir(&self, repo_slug: &str, rel_path: &str) -> PathBuf {
        self.ditty_data_dir(repo_slug, rel_path).join("bin")
    }

    pub fn managed_bin_dir(&self) -> PathBuf {
        self.data_dir.join("bin")
    }

    pub fn author_trust_path(&self) -> PathBuf {
        self.config_dir.join(AUTHOR_TRUST_FILE_NAME)
    }

    /// Load `~/.config/beachcomber/ditties.toml` using the daemon's exact schema.
    pub fn load_config(&self) -> Result<DittiesConfig, RegistryError> {
        beachcomber::ditties::load(&self.ditties_toml_path()).map_err(RegistryError::InvalidConfig)
    }

    /// Validate and atomically write `~/.config/beachcomber/ditties.toml`.
    pub fn save_config(&self, config: &DittiesConfig) -> Result<(), RegistryError> {
        let text = toml::to_string_pretty(config)
            .map_err(|e| RegistryError::InvalidConfig(e.to_string()))?;
        beachcomber::ditties::parse(&text).map_err(RegistryError::InvalidConfig)?;
        atomic_write(&self.ditties_toml_path(), text.as_bytes(), false)
    }

    /// Ensure `id` (`"<repo-slug>/<name>"`) is registered in `ditties.toml`.
    /// Preserves existing order and toggles if `id` is already present.
    pub fn register_ditty(&self, id: &str) -> Result<DittiesConfig, RegistryError> {
        beachcomber::ditties::parse_id(id).map_err(RegistryError::InvalidInput)?;
        let mut cfg = self.load_config()?;
        if !cfg.ditties.iter().any(|entry| entry.id == id) {
            cfg.ditties.push(InstalledDittyEntry {
                id: id.to_string(),
                enabled: true,
                daemon: Default::default(),
            });
            self.save_config(&cfg)?;
        }
        Ok(cfg)
    }

    /// Remove `id` from `ditties.toml`. Returns whether an entry was removed.
    pub fn unregister_ditty(&self, id: &str) -> Result<bool, RegistryError> {
        let mut cfg = self.load_config()?;
        let before = cfg.ditties.len();
        cfg.ditties.retain(|entry| entry.id != id);
        if cfg.ditties.len() == before {
            return Ok(false);
        }
        self.save_config(&cfg)?;
        Ok(true)
    }

    /// Effective repository override (`$BEACHCOMBER_DITTY_REPO` beats `ditties.toml` `repo`).
    /// Returns `None` when the built-in default `NavistAu/beachcomber-cove` is active.
    pub fn effective_repo(&self) -> Result<Option<String>, RegistryError> {
        if let Ok(env_repo) = std::env::var("BEACHCOMBER_DITTY_REPO") {
            let trimmed = env_repo.trim();
            if !trimmed.is_empty() {
                return Ok(Some(trimmed.to_string()));
            }
        }
        Ok(self.load_config()?.repo)
    }

    /// Load `<data_dir>/ditties/<repo_slug>/<name>/record.json`, returning `None` if absent.
    pub fn load_record(
        &self,
        repo_slug: &str,
        name: &str,
    ) -> Result<Option<InstalledRecord>, RegistryError> {
        let path = self.ditty_record_path(repo_slug, name);
        let bytes = match fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(source) => return Err(RegistryError::Io { path, source }),
        };
        let record: InstalledRecord =
            serde_json::from_slice(&bytes).map_err(|e| RegistryError::InvalidData {
                path,
                message: e.to_string(),
            })?;
        Ok(Some(record))
    }

    /// Atomically persist an [`InstalledRecord`].
    pub fn save_record(&self, record: &InstalledRecord) -> Result<(), RegistryError> {
        let path = self.ditty_record_path(&record.repo_slug, record.rel_path());
        let bytes = serde_json::to_vec_pretty(record).map_err(|e| RegistryError::InvalidData {
            path: path.clone(),
            message: e.to_string(),
        })?;
        atomic_write(&path, &bytes, false)
    }

    /// Delete `<data_dir>/ditties/<repo_slug>/<rel_path>/record.json`.
    pub fn remove_record(&self, repo_slug: &str, rel_path: &str) -> Result<bool, RegistryError> {
        let path = self.ditty_record_path(repo_slug, rel_path);
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(source) => Err(RegistryError::Io { path, source }),
        }
    }

    /// List all installed records, ordered by `ditties.toml` install order first,
    /// followed by any additional on-disk records sorted by id.
    pub fn list_records(&self) -> Result<Vec<InstalledRecord>, RegistryError> {
        let cfg = self.load_config()?;
        let mut records = Vec::new();
        let mut seen = BTreeSet::new();

        for entry in &cfg.ditties {
            if let Some((repo_slug, rel_path)) = entry.split_id()
                && let Some(rec) = self.load_record(repo_slug, rel_path)?
            {
                seen.insert(rec.id.clone());
                records.push(rec);
            }
        }

        let root = self.data_dir.join(beachcomber::ditties::DIR_NAME);
        let mut extras = Vec::new();
        let mut record_dirs = Vec::new();
        collect_record_dirs(&root, Vec::new(), &mut record_dirs);
        for segs in record_dirs {
            let repo_slug = &segs[0];
            let rel_path = segs[1..].join("/");
            if let Some(rec) = self.load_record(repo_slug, &rel_path)?
                && seen.insert(rec.id.clone())
            {
                extras.push(rec);
            }
        }
        extras.sort_by(|a, b| a.id.cmp(&b.id));
        records.extend(extras);
        Ok(records)
    }

    /// Find installed records matching `target` (`"<name>"`, `"<subpath>"`, or `"<repo-slug>/<subpath>"`).
    pub fn find_records(&self, target: &str) -> Result<Vec<InstalledRecord>, RegistryError> {
        let all = self.list_records()?;
        let exact: Vec<InstalledRecord> = all
            .iter()
            .filter(|rec| beachcomber::ditties::matches_target(&rec.id, target))
            .cloned()
            .collect();
        if !exact.is_empty() || !target.contains('/') {
            return Ok(exact);
        }
        Ok(all
            .into_iter()
            .filter(|rec| rec.rel_path() == target)
            .collect())
    }
}

/// Sibling author trust store persisted at `~/.config/beachcomber/ditty-authors.json`,
/// scoped to `(author, repo)` pairs so `trust.json` remains `VERSION = 1`.
#[derive(Debug, Clone)]
pub struct AuthorTrustStore {
    path: PathBuf,
    authors: Vec<TrustedAuthor>,
}

impl AuthorTrustStore {
    pub fn default_path(config_dir: &Path) -> PathBuf {
        config_dir.join(AUTHOR_TRUST_FILE_NAME)
    }

    /// Load `ditty-authors.json`; a missing file returns an empty store.
    /// Refuses files with a newer format version rather than overwriting them.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, RegistryError> {
        let path = path.as_ref().to_path_buf();
        let bytes = match fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self {
                    path,
                    authors: Vec::new(),
                });
            }
            Err(source) => return Err(RegistryError::Io { path, source }),
        };
        let data: AuthorTrustData =
            serde_json::from_slice(&bytes).map_err(|e| RegistryError::InvalidData {
                path: path.clone(),
                message: e.to_string(),
            })?;
        if data.version > AUTHOR_TRUST_VERSION {
            return Err(RegistryError::InvalidData {
                path,
                message: format!(
                    "format version {} is newer than supported version {AUTHOR_TRUST_VERSION}",
                    data.version
                ),
            });
        }
        Ok(Self {
            path,
            authors: data.authors,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether `(author, repo, rel_path)` is covered by any trusted author entry.
    pub fn is_trusted(&self, author: &str, repo: &str, rel_path: &str) -> bool {
        self.authors
            .iter()
            .any(|entry| entry.matches(author, repo, rel_path))
    }

    /// Whether an exact `(author, repo, path)` scope entry already exists.
    pub fn has_exact(&self, author: &str, repo: Option<&str>, path: Option<&str>) -> bool {
        self.authors.iter().any(|entry| {
            entry.author == author && entry.repo.as_deref() == repo && entry.path.as_deref() == path
        })
    }

    /// Record trust for `author` (optionally scoped to `repo` and/or `path` prefix)
    /// and persist atomically to `ditty-authors.json`.
    pub fn trust(
        &mut self,
        author: &str,
        repo: Option<&str>,
        path: Option<&str>,
    ) -> Result<(), RegistryError> {
        if author.trim().is_empty() {
            return Err(RegistryError::InvalidInput(
                "author must not be empty".to_string(),
            ));
        }
        let repo = match repo {
            Some(r) => {
                let trimmed = r.trim();
                if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
                    return Err(RegistryError::InvalidInput(
                        "repo must not be empty or contain control characters".to_string(),
                    ));
                }
                Some(trimmed.to_string())
            }
            None => None,
        };
        let path = match path {
            Some(p) => {
                let trimmed = p.trim();
                if !beachcomber::ditties::is_valid_rel_path(trimmed) {
                    return Err(RegistryError::InvalidInput(format!(
                        "invalid path scope '{p}': expected a safe relative ditty path (1 to 4 slug segments)"
                    )));
                }
                Some(trimmed.to_string())
            }
            None => None,
        };

        let now = unix_now();
        if let Some(existing) = self
            .authors
            .iter_mut()
            .find(|e| e.author == author && e.repo == repo && e.path == path)
        {
            existing.approved_at = now;
        } else {
            self.authors.push(TrustedAuthor {
                author: author.to_string(),
                repo,
                path,
                approved_at: now,
            });
            self.authors.sort_by(|a, b| {
                a.author
                    .cmp(&b.author)
                    .then_with(|| a.repo.cmp(&b.repo))
                    .then_with(|| a.path.cmp(&b.path))
            });
        }
        self.save()
    }

    /// Remove trust for the exact `(author, repo, path)` entry and persist atomically if it existed.
    pub fn untrust(
        &mut self,
        author: &str,
        repo: Option<&str>,
        path: Option<&str>,
    ) -> Result<bool, RegistryError> {
        let before = self.authors.len();
        self.authors.retain(|entry| {
            !(entry.author == author
                && entry.repo.as_deref() == repo
                && entry.path.as_deref() == path)
        });
        if self.authors.len() == before {
            return Ok(false);
        }
        self.save()?;
        Ok(true)
    }

    pub fn list(&self) -> &[TrustedAuthor] {
        &self.authors
    }

    fn save(&self) -> Result<(), RegistryError> {
        let data = AuthorTrustData {
            version: AUTHOR_TRUST_VERSION,
            authors: self.authors.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&data).map_err(|e| RegistryError::InvalidData {
            path: self.path.clone(),
            message: e.to_string(),
        })?;
        atomic_write(&self.path, &bytes, true)
    }
}

fn join_rel_path(mut base: PathBuf, rel_path: &str) -> PathBuf {
    for seg in rel_path.split('/') {
        if !seg.is_empty() && seg != "." && seg != ".." {
            base.push(seg);
        }
    }
    base
}

fn collect_record_dirs(dir: &Path, segs: Vec<String>, out: &mut Vec<Vec<String>>) {
    if segs.len() >= beachcomber::ditties::MAX_ID_SEGMENTS {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut subdirs: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            if name.is_empty() || name.starts_with('.') {
                return None;
            }
            Some((name, e.path()))
        })
        .collect();
    subdirs.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, path) in subdirs {
        let mut next = segs.clone();
        next.push(name);
        if next.len() >= 2 && path.join(RECORD_FILE_NAME).is_file() {
            out.push(next);
        } else {
            collect_record_dirs(&path, next, out);
        }
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn atomic_write(path: &Path, bytes: &[u8], private: bool) -> Result<(), RegistryError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|source| RegistryError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut tmp_name = path.as_os_str().to_os_string();
    tmp_name.push(format!(".tmp.{}.{seq}", std::process::id()));
    let tmp_path = PathBuf::from(tmp_name);

    let write_res = (|| -> std::io::Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        if private {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&tmp_path, path)
    })();

    if let Err(source) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(RegistryError::Io {
            path: path.to_path_buf(),
            source,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::DEFAULT_COVE_REPO;
    use beachcomber::ditties::{DittyDaemonOverrides, DittyProviderToggle, DittySourceToggle};

    fn asset(suffix: &str) -> TargetAsset {
        TargetAsset {
            url: format!("https://example.com/{suffix}"),
            sha256: "a".repeat(64),
        }
    }

    #[test]
    fn linux_bins_fall_back_gnu_to_musl_while_plugins_require_exact_match() {
        let musl_only = BTreeMap::from([
            ("x86_64-unknown-linux-musl".into(), asset("x86_64-musl")),
            ("aarch64-unknown-linux-musl".into(), asset("aarch64-musl")),
        ]);

        // Bins on Linux gnu fall back to musl.
        let resolved = resolve_target_asset(&musl_only, "x86_64-unknown-linux-gnu", AssetKind::Bin)
            .expect("bin should fall back from gnu to musl");
        assert_eq!(resolved.target, "x86_64-unknown-linux-musl");

        let resolved_arm =
            resolve_target_asset(&musl_only, "aarch64-unknown-linux-gnu", AssetKind::Bin)
                .expect("arm64 bin should fall back from gnu to musl");
        assert_eq!(resolved_arm.target, "aarch64-unknown-linux-musl");

        // Plugins on Linux gnu strictly require exact target/libc match.
        assert!(
            resolve_target_asset(&musl_only, "x86_64-unknown-linux-gnu", AssetKind::Plugin)
                .is_none(),
            "plugin must NOT fall back from gnu to musl"
        );

        // When exact gnu target is present, both Bin and Plugin pick gnu.
        let both = BTreeMap::from([
            ("x86_64-unknown-linux-gnu".into(), asset("x86_64-gnu")),
            ("x86_64-unknown-linux-musl".into(), asset("x86_64-musl")),
        ]);
        assert_eq!(
            resolve_target_asset(&both, "x86_64-unknown-linux-gnu", AssetKind::Bin)
                .unwrap()
                .target,
            "x86_64-unknown-linux-gnu"
        );
        assert_eq!(
            resolve_target_asset(&both, "x86_64-unknown-linux-gnu", AssetKind::Plugin)
                .unwrap()
                .target,
            "x86_64-unknown-linux-gnu"
        );

        // A musl host must NEVER fall back to gnu.
        let gnu_only = BTreeMap::from([("x86_64-unknown-linux-gnu".into(), asset("x86_64-gnu"))]);
        assert!(
            resolve_target_asset(&gnu_only, "x86_64-unknown-linux-musl", AssetKind::Bin).is_none()
        );
    }

    #[test]
    fn author_trust_store_scopes_to_author_repo_and_path_without_touching_trust_json() {
        let dir = tempfile::tempdir().unwrap();
        let trust_json_path = dir.path().join("trust.json");
        let original_trust_json = r#"{"version":1,"approvals":{},"merged":{}}"#;
        fs::write(&trust_json_path, original_trust_json).unwrap();

        let alice = "https://github.com/alice";
        let bob = "https://github.com/bob";
        let authors_path = AuthorTrustStore::default_path(dir.path());
        let mut store = AuthorTrustStore::load(&authors_path).unwrap();
        assert!(!store.is_trusted(alice, DEFAULT_COVE_REPO, "themes/monokai"));

        // Repo + path scoped trust.
        store
            .trust(alice, Some(DEFAULT_COVE_REPO), Some("themes"))
            .unwrap();
        assert!(store.is_trusted(alice, DEFAULT_COVE_REPO, "themes/monokai"));
        assert!(store.is_trusted(alice, DEFAULT_COVE_REPO, "themes"));
        assert!(!store.is_trusted(alice, DEFAULT_COVE_REPO, "themes2/monokai"));
        assert!(!store.is_trusted(alice, DEFAULT_COVE_REPO, "comb/ui"));
        assert!(
            !store.is_trusted(alice, "evil/cove", "themes/monokai"),
            "repo-scoped author trust must not leak to other repos"
        );
        assert!(!store.is_trusted(bob, DEFAULT_COVE_REPO, "themes/monokai"));

        // Global author trust (any repo, any path).
        store.trust(bob, None, None).unwrap();
        assert!(store.is_trusted(bob, DEFAULT_COVE_REPO, "comb/ui"));
        assert!(store.is_trusted(bob, "bob/my-cove", "anything"));

        // Persists across reload.
        let mut reloaded = AuthorTrustStore::load(&authors_path).unwrap();
        assert!(reloaded.is_trusted(alice, DEFAULT_COVE_REPO, "themes/monokai"));
        assert!(!reloaded.is_trusted(alice, "evil/cove", "themes/monokai"));
        assert!(reloaded.is_trusted(bob, "bob/my-cove", "anything"));

        // Exact-scope untrust.
        assert!(
            !reloaded
                .untrust(alice, Some(DEFAULT_COVE_REPO), None)
                .unwrap()
        );
        assert!(
            reloaded
                .untrust(alice, Some(DEFAULT_COVE_REPO), Some("themes"))
                .unwrap()
        );
        assert!(!reloaded.is_trusted(alice, DEFAULT_COVE_REPO, "themes/monokai"));
        assert!(
            !reloaded
                .untrust(alice, Some(DEFAULT_COVE_REPO), Some("themes"))
                .unwrap()
        );

        // Sibling trust.json remains untouched at VERSION = 1.
        assert_eq!(
            fs::read_to_string(&trust_json_path).unwrap(),
            original_trust_json
        );
    }

    #[test]
    fn author_trust_store_refuses_newer_format_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = AuthorTrustStore::default_path(dir.path());
        fs::write(&path, r#"{"version":99,"authors":[]}"#).unwrap();
        assert!(matches!(
            AuthorTrustStore::load(&path),
            Err(RegistryError::InvalidData { .. })
        ));
    }

    #[test]
    fn ditty_store_round_trips_ditties_toml_and_records() {
        let dir = tempfile::tempdir().unwrap();
        let store = DittyStore::new(dir.path().join("config"), dir.path().join("data"));

        // Missing ditties.toml loads as empty default.
        assert_eq!(store.load_config().unwrap(), DittiesConfig::default());

        // Register preserves install order and writes daemon-compatible ditties.toml.
        store.register_ditty("cove/github").unwrap();
        store.register_ditty("owner-repo/spotify").unwrap();
        let mut cfg = store.load_config().unwrap();
        assert_eq!(
            cfg.ditties
                .iter()
                .map(|d| d.id.as_str())
                .collect::<Vec<_>>(),
            vec!["cove/github", "owner-repo/spotify"]
        );

        // Preserve user toggles when re-registering an existing ditty.
        cfg.ditties[0].daemon = DittyDaemonOverrides {
            providers: BTreeMap::from([(
                "github".into(),
                DittyProviderToggle {
                    enabled: true,
                    sources: BTreeMap::from([("prs".into(), DittySourceToggle { enabled: false })]),
                },
            )]),
        };
        store.save_config(&cfg).unwrap();

        let re_registered = store.register_ditty("cove/github").unwrap();
        assert!(!re_registered.ditties[0].is_source_enabled("github", "prs"));

        // Verify the daemon's own parser accepts the file written by DittyStore.
        let daemon_parsed = beachcomber::ditties::load(&store.ditties_toml_path()).unwrap();
        assert_eq!(daemon_parsed, re_registered);

        // Save, list, find, and remove InstalledRecord.
        let rec = InstalledRecord {
            id: "cove/github".into(),
            repo_slug: "cove".into(),
            name: "github".into(),
            version: "1.0.0".into(),
            author: "alice".into(),
            description: Some("GitHub provider".into()),
            source: None,
            origin: ManifestOrigin::official_cove(),
            subpath: Some("github".into()),
            deprecated: None,
            archived: false,
            installed_at: 1_700_000_000,
            configs: vec![InstalledFile {
                path: store.ditty_config_dir("cove", "github").join("github.toml"),
                sha256: "b".repeat(64),
                target: None,
            }],
            themes: vec![],
            defaults: None,
            plugins: vec![],
            bins: vec![],
        };
        store.save_record(&rec).unwrap();
        assert_eq!(
            store.load_record("cove", "github").unwrap(),
            Some(rec.clone())
        );
        assert_eq!(store.list_records().unwrap(), vec![rec.clone()]);
        assert_eq!(store.find_records("github").unwrap(), vec![rec.clone()]);
        assert_eq!(store.find_records("cove/github").unwrap(), vec![rec]);

        assert!(store.remove_record("cove", "github").unwrap());
        assert!(store.load_record("cove", "github").unwrap().is_none());
        assert!(store.unregister_ditty("cove/github").unwrap());
        assert_eq!(store.load_config().unwrap().ditties.len(), 1);
    }

    #[test]
    fn ditty_store_handles_nested_subpaths_and_subpath_lookup() {
        let dir = tempfile::tempdir().unwrap();
        let store = DittyStore::new(dir.path().join("config"), dir.path().join("data"));

        store.register_ditty("cove/comb/ui").unwrap();
        let rec = InstalledRecord {
            id: "cove/comb/ui".into(),
            repo_slug: "cove".into(),
            name: "ui".into(),
            version: "0.15.0".into(),
            author: "NavistAu".into(),
            description: None,
            source: None,
            origin: ManifestOrigin::official_cove(),
            subpath: Some("comb/ui".into()),
            deprecated: None,
            archived: false,
            installed_at: 1_700_000_000,
            configs: vec![],
            themes: vec![],
            defaults: None,
            plugins: vec![],
            bins: vec![],
        };
        store.save_record(&rec).unwrap();
        assert_eq!(
            store.ditty_config_dir("cove", "comb/ui"),
            dir.path().join("config/ditties/cove/comb/ui")
        );
        assert_eq!(
            store.ditty_data_dir("cove", "comb/ui"),
            dir.path().join("data/ditties/cove/comb/ui")
        );
        assert_eq!(store.list_records().unwrap(), vec![rec.clone()]);
        assert_eq!(store.find_records("ui").unwrap(), vec![rec.clone()]);
        assert_eq!(store.find_records("comb/ui").unwrap(), vec![rec.clone()]);
        assert_eq!(store.find_records("cove/comb/ui").unwrap(), vec![rec]);
    }
}

//! HTTP / local fetching, target-spec resolution, staging, and SHA-256 verification.

use crate::manifest::{
    DEFAULT_COVE_BRANCH, DEFAULT_COVE_REPO, DittyManifest, ManifestError, ManifestOrigin,
    parse_manifest, validate_manifest_for_origin,
};
use crate::registry::{AssetKind, resolve_target_asset};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;
use thiserror::Error;

/// Default raw GitHub base URL for fetching manifests, configs, and `index.toml`.
pub const DEFAULT_RAW_GITHUB_BASE: &str = "https://raw.githubusercontent.com";

const HTTP_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_REDIRECTS: usize = 5;
const MAX_DOWNLOAD_BYTES: u64 = 128 * 1024 * 1024;

/// Errors produced while resolving, fetching, verifying, or staging a ditty.
#[derive(Debug, Error)]
pub enum FetchError {
    #[error("invalid target spec '{0}'")]
    InvalidSpec(String),
    #[error("refusing insecure non-HTTPS URL '{url}'")]
    InsecureUrl { url: String },
    #[error("HTTP request failed for '{url}': {message}")]
    Http { url: String, message: String },
    #[error("HTTP {status} fetching '{url}'")]
    HttpStatus { url: String, status: u16 },
    #[error("response from '{url}' exceeded size limit of {limit} bytes")]
    TooLarge { url: String, limit: u64 },
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("SHA-256 mismatch for {asset}: expected {expected}, got {actual}")]
    Sha256Mismatch {
        asset: String,
        expected: String,
        actual: String,
    },
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    #[error("no matching target asset for {kind} '{name}' on host target '{target}'")]
    MissingAsset {
        kind: &'static str,
        name: String,
        target: String,
    },
    #[error(
        "config basename collision on '{basename}': both '{first}' and '{second}' map to the same filename"
    )]
    ConfigCollision {
        basename: String,
        first: String,
        second: String,
    },
    #[error(
        "theme basename collision on '{basename}': both '{first}' and '{second}' map to the same filename"
    )]
    ThemeCollision {
        basename: String,
        first: String,
        second: String,
    },
    #[error("invalid asset filename derived from '{url}': {reason}")]
    InvalidAssetName { url: String, reason: String },
    #[error("invalid index.toml: {0}")]
    InvalidIndex(String),
}

/// Parsed user target specification for `comb-ditty add <SPEC>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetSpec {
    Bare(String),
    GitHub {
        owner: String,
        repo: String,
        name: Option<String>,
    },
    HttpsUrl(String),
    LocalPath(PathBuf),
}

/// Where a ditty's `ditty.toml` and relative config files are fetched from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceBase {
    HttpDir(String),
    LocalDir(PathBuf),
}

/// Abstraction over HTTP GET so unit and integration tests can inject `mockito`.
pub trait Transport {
    fn get_bytes(&self, url: &str) -> Result<Vec<u8>, FetchError>;
}

/// Production HTTPS-only `ureq` transport (rejects HTTP URLs and HTTP redirects).
#[derive(Debug, Default)]
pub struct HttpTransport;

impl HttpTransport {
    pub fn new() -> Self {
        Self
    }
}

impl Transport for HttpTransport {
    fn get_bytes(&self, url: &str) -> Result<Vec<u8>, FetchError> {
        let config = ureq::config::Config::builder()
            .timeout_global(Some(HTTP_TIMEOUT))
            .http_status_as_error(false)
            .max_redirects(0)
            .build();
        let agent: ureq::Agent = config.into();
        let mut current = url.to_string();

        for _ in 0..=MAX_REDIRECTS {
            ensure_https_url(&current)?;
            let mut resp = agent.get(&current).call().map_err(|e| FetchError::Http {
                url: current.clone(),
                message: e.to_string(),
            })?;
            let status = resp.status().as_u16();
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                let loc = resp
                    .headers()
                    .get("location")
                    .and_then(|v| v.to_str().ok())
                    .ok_or_else(|| FetchError::Http {
                        url: current.clone(),
                        message: format!("HTTP {status} redirect missing Location header"),
                    })?;
                current = resolve_redirect_url(&current, loc)?;
                continue;
            }
            if !(200..300).contains(&status) {
                return Err(FetchError::HttpStatus {
                    url: current,
                    status,
                });
            }
            let bytes = resp
                .body_mut()
                .with_config()
                .limit(MAX_DOWNLOAD_BYTES + 1)
                .read_to_vec()
                .map_err(|e| {
                    let msg = e.to_string();
                    if msg.contains("limit") {
                        FetchError::TooLarge {
                            url: current.clone(),
                            limit: MAX_DOWNLOAD_BYTES,
                        }
                    } else {
                        FetchError::Http {
                            url: current.clone(),
                            message: msg,
                        }
                    }
                })?;
            if bytes.len() as u64 > MAX_DOWNLOAD_BYTES {
                return Err(FetchError::TooLarge {
                    url: current,
                    limit: MAX_DOWNLOAD_BYTES,
                });
            }
            return Ok(bytes);
        }

        Err(FetchError::Http {
            url: url.to_string(),
            message: format!("too many redirects (limit {MAX_REDIRECTS})"),
        })
    }
}

/// Staged config file ready for review and installation.
#[derive(Debug, Clone)]
pub struct StagedConfig {
    pub rel_path: String,
    pub file_name: String,
    pub staged_path: PathBuf,
    pub bytes: Vec<u8>,
    pub sha256: String,
}

/// Staged compiled asset (plugin or bin) verified against its manifest SHA-256.
#[derive(Debug, Clone)]
pub struct StagedAsset {
    pub name: String,
    pub file_name: String,
    pub target: String,
    pub url: String,
    pub staged_path: PathBuf,
    pub size: usize,
    pub sha256: String,
}

/// Staged theme file ready for installation into `<ditty-dir>/themes/`.
pub type StagedTheme = StagedConfig;

/// Staged declarative defaults file ready for installation into `<ditty-dir>/defaults/`.
pub type StagedDefaults = StagedConfig;

/// All files of a ditty downloaded and SHA-256 verified inside a temporary staging dir.
/// Dropping this value cleans up the staging dir automatically.
#[derive(Debug)]
pub struct StagedDitty {
    pub staging_dir: tempfile::TempDir,
    pub manifest: DittyManifest,
    pub manifest_bytes: Vec<u8>,
    pub origin: ManifestOrigin,
    pub configs: Vec<StagedConfig>,
    pub themes: Vec<StagedTheme>,
    pub defaults: Option<StagedDefaults>,
    pub plugins: Vec<StagedAsset>,
    pub bins: Vec<StagedAsset>,
}

/// Compute lowercase hex SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Parse a `comb-ditty add <SPEC>` target string.
///
/// Rules:
/// - `./`, `../`, `/`, `~`, `.`, `..`, or containing `\`: local path.
/// - `https://...`: HTTPS directory URL (`http://` is refused).
/// - `cove:<subpath>`: official cove subpath (e.g. `cove:comb/ui`, `cove:github/prs`).
/// - `gh:<owner>/<repo>[:<subpath>]` or `github:<owner>/<repo>[:<subpath>]`: explicit GitHub repo.
/// - `<owner>/<repo>:<subpath>`: multi-ditty GitHub repo with arbitrary safe relative subpath.
/// - `comb/<path...>`: reserved official cove namespace (e.g. `comb/ui`, `comb/showcase`).
/// - `<owner>/<repo>`: single-ditty GitHub repo at root.
/// - `<name>`: bare name in official cove.
pub fn parse_spec(raw: &str) -> Result<TargetSpec, FetchError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(FetchError::InvalidSpec(raw.to_string()));
    }
    if trimmed.starts_with("http://") {
        return Err(FetchError::InsecureUrl {
            url: trimmed.to_string(),
        });
    }
    if trimmed.starts_with("https://") {
        ensure_https_url(trimmed)?;
        let normalized = normalize_https_dir(trimmed);
        return Ok(TargetSpec::HttpsUrl(normalized));
    }
    if is_local_path_syntax(trimmed) {
        return Ok(TargetSpec::LocalPath(expand_home(trimmed)));
    }
    if let Some(subpath) = trimmed.strip_prefix("cove:") {
        if !beachcomber::ditties::is_valid_rel_path(subpath) {
            return Err(FetchError::InvalidSpec(raw.to_string()));
        }
        return Ok(TargetSpec::Bare(subpath.to_string()));
    }
    if let Some(gh_rest) = trimmed
        .strip_prefix("github:")
        .or_else(|| trimmed.strip_prefix("gh:"))
    {
        let (repo_part, subpath) = match gh_rest.split_once(':') {
            Some((r, s)) => (r, Some(s)),
            None => (gh_rest, None),
        };
        let (owner, repo) = parse_owner_repo(repo_part, raw)?;
        if let Some(sub) = subpath
            && !beachcomber::ditties::is_valid_rel_path(sub)
        {
            return Err(FetchError::InvalidSpec(raw.to_string()));
        }
        return Ok(TargetSpec::GitHub {
            owner,
            repo,
            name: subpath.map(str::to_string),
        });
    }
    if let Some((repo_part, subpath)) = trimmed.split_once(':') {
        let (owner, repo) = parse_owner_repo(repo_part, raw)?;
        if !beachcomber::ditties::is_valid_rel_path(subpath) {
            return Err(FetchError::InvalidSpec(raw.to_string()));
        }
        return Ok(TargetSpec::GitHub {
            owner,
            repo,
            name: Some(subpath.to_string()),
        });
    }
    if trimmed.starts_with("comb/") {
        if !beachcomber::ditties::is_valid_rel_path(trimmed) {
            return Err(FetchError::InvalidSpec(raw.to_string()));
        }
        return Ok(TargetSpec::Bare(trimmed.to_string()));
    }
    if trimmed.contains('/') {
        let (owner, repo) = parse_owner_repo(trimmed, raw)?;
        return Ok(TargetSpec::GitHub {
            owner,
            repo,
            name: None,
        });
    }
    if !beachcomber::ditties::is_valid_rel_path(trimmed) {
        return Err(FetchError::InvalidSpec(raw.to_string()));
    }
    Ok(TargetSpec::Bare(trimmed.to_string()))
}

/// Resolve a [`TargetSpec`] and optional repository override into origin metadata and fetch base.
pub fn resolve_origin(
    spec: &TargetSpec,
    repo_override: Option<&str>,
) -> Result<(ManifestOrigin, SourceBase), FetchError> {
    match spec {
        TargetSpec::Bare(name) => match repo_override.map(str::trim).filter(|s| !s.is_empty()) {
            None => Ok((
                ManifestOrigin::official_cove(),
                SourceBase::HttpDir(format!(
                    "{DEFAULT_RAW_GITHUB_BASE}/{DEFAULT_COVE_REPO}/{DEFAULT_COVE_BRANCH}/{name}"
                )),
            )),
            Some(ov) if ov.starts_with("http://") => Err(FetchError::InsecureUrl {
                url: ov.to_string(),
            }),
            Some(ov) if ov.starts_with("https://") => {
                ensure_https_url(ov)?;
                let dir = normalize_https_dir(ov);
                Ok((
                    ManifestOrigin::CustomRepo {
                        repo: dir.clone(),
                        branch: None,
                    },
                    SourceBase::HttpDir(format!("{dir}/{name}")),
                ))
            }
            Some(ov) => {
                let (owner, repo) = parse_owner_repo(ov, ov)?;
                let full = format!("{owner}/{repo}");
                Ok((
                    ManifestOrigin::CustomRepo {
                        repo: full.clone(),
                        branch: Some(DEFAULT_COVE_BRANCH.to_string()),
                    },
                    SourceBase::HttpDir(format!(
                        "{DEFAULT_RAW_GITHUB_BASE}/{full}/{DEFAULT_COVE_BRANCH}/{name}"
                    )),
                ))
            }
        },
        TargetSpec::GitHub { owner, repo, name } => {
            let full = format!("{owner}/{repo}");
            let base_url = match name {
                Some(n) => format!("{DEFAULT_RAW_GITHUB_BASE}/{full}/{DEFAULT_COVE_BRANCH}/{n}"),
                None => format!("{DEFAULT_RAW_GITHUB_BASE}/{full}/{DEFAULT_COVE_BRANCH}"),
            };
            // Explicit GitHub shorthand is always treated as CustomRepo so only the
            // unmodified built-in bare cove lookup grants official auto-trust.
            Ok((
                ManifestOrigin::CustomRepo {
                    repo: full,
                    branch: Some(DEFAULT_COVE_BRANCH.to_string()),
                },
                SourceBase::HttpDir(base_url),
            ))
        }
        TargetSpec::HttpsUrl(url) => {
            let dir = normalize_https_dir(url);
            Ok((
                ManifestOrigin::CustomRepo {
                    repo: dir.clone(),
                    branch: None,
                },
                SourceBase::HttpDir(dir),
            ))
        }
        TargetSpec::LocalPath(path) => {
            let abs = path
                .canonicalize()
                .or_else(|_| std::path::absolute(path))
                .map_err(|source| FetchError::Io {
                    path: path.clone(),
                    source,
                })?;
            Ok((
                ManifestOrigin::LocalPath { path: abs.clone() },
                SourceBase::LocalDir(abs),
            ))
        }
    }
}

/// Resolve the relative repository subdirectory (`subpath`) persisted on
/// [`crate::registry::InstalledRecord`] so `update` never guesses between root
/// and `<name>/` layouts.
pub fn resolve_subpath(spec: &TargetSpec) -> Option<String> {
    match spec {
        TargetSpec::Bare(name) => Some(name.clone()),
        TargetSpec::GitHub { name, .. } => name.clone(),
        TargetSpec::HttpsUrl(_) | TargetSpec::LocalPath(_) => None,
    }
}

/// Derive the root [`SourceBase`] for an already-installed record's [`ManifestOrigin`].
pub fn source_base_for_origin(origin: &ManifestOrigin) -> Result<SourceBase, FetchError> {
    match origin {
        ManifestOrigin::OfficialCove { repo, branch } => Ok(SourceBase::HttpDir(format!(
            "{DEFAULT_RAW_GITHUB_BASE}/{repo}/{branch}"
        ))),
        ManifestOrigin::CustomRepo { repo, branch } => {
            if repo.starts_with("http://") {
                return Err(FetchError::InsecureUrl { url: repo.clone() });
            }
            if repo.starts_with("https://") {
                ensure_https_url(repo)?;
                return Ok(SourceBase::HttpDir(normalize_https_dir(repo)));
            }
            let (owner, name) = parse_owner_repo(repo, repo)?;
            let br = branch.as_deref().unwrap_or(DEFAULT_COVE_BRANCH);
            Ok(SourceBase::HttpDir(format!(
                "{DEFAULT_RAW_GITHUB_BASE}/{owner}/{name}/{br}"
            )))
        }
        ManifestOrigin::LocalPath { path } => Ok(SourceBase::LocalDir(path.clone())),
    }
}

/// Fetch manifest bytes for an installed record's origin and recorded `subpath`,
/// returning the exact [`SourceBase`] to use for its config files.
pub(crate) fn fetch_manifest_for_update(
    origin: &ManifestOrigin,
    subpath: Option<&str>,
    ditty_name: &str,
    transport: &dyn Transport,
) -> Result<(SourceBase, DittyManifest, Vec<u8>), FetchError> {
    let base = match origin {
        ManifestOrigin::OfficialCove { repo, branch } => {
            let sub = subpath.unwrap_or(ditty_name);
            if !beachcomber::ditties::is_valid_rel_path(sub) {
                return Err(FetchError::InvalidSpec(format!(
                    "invalid recorded ditty subpath '{sub}'"
                )));
            }
            SourceBase::HttpDir(format!("{DEFAULT_RAW_GITHUB_BASE}/{repo}/{branch}/{sub}"))
        }
        ManifestOrigin::LocalPath { path } => SourceBase::LocalDir(path.clone()),
        ManifestOrigin::CustomRepo { .. } => {
            let root = source_base_for_origin(origin)?;
            match subpath {
                Some(sub) => {
                    if !beachcomber::ditties::is_valid_rel_path(sub) {
                        return Err(FetchError::InvalidSpec(format!(
                            "invalid recorded ditty subpath '{sub}'"
                        )));
                    }
                    let SourceBase::HttpDir(root_url) = root else {
                        unreachable!()
                    };
                    SourceBase::HttpDir(format!("{root_url}/{sub}"))
                }
                None => root,
            }
        }
    };
    let (manifest, bytes) = fetch_manifest(&base, origin, transport)?;
    Ok((base, manifest, bytes))
}

/// Resolve the `index.toml` URL for `origin`, if it is a remote repository.
pub fn resolve_index_url_for_origin(origin: &ManifestOrigin) -> Result<Option<String>, FetchError> {
    match source_base_for_origin(origin)? {
        SourceBase::HttpDir(dir) => Ok(Some(format!("{}/index.toml", dir.trim_end_matches('/')))),
        SourceBase::LocalDir(_) => Ok(None),
    }
}

/// Resolve the `index.toml` URL for `comb-ditty search`.
pub fn resolve_index_url(repo_override: Option<&str>) -> Result<String, FetchError> {
    match repo_override.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(format!(
            "{DEFAULT_RAW_GITHUB_BASE}/{DEFAULT_COVE_REPO}/{DEFAULT_COVE_BRANCH}/index.toml"
        )),
        Some(ov) if ov.starts_with("http://") => Err(FetchError::InsecureUrl {
            url: ov.to_string(),
        }),
        Some(ov) if ov.starts_with("https://") => {
            ensure_https_url(ov)?;
            Ok(format!("{}/index.toml", normalize_https_dir(ov)))
        }
        Some(ov) => {
            let (owner, repo) = parse_owner_repo(ov, ov)?;
            Ok(format!(
                "{DEFAULT_RAW_GITHUB_BASE}/{owner}/{repo}/{DEFAULT_COVE_BRANCH}/index.toml"
            ))
        }
    }
}

/// Fetch and SHA-256-hash only the config files declared in `manifest`,
/// avoiding downloads of compiled plugin or binary assets.
pub(crate) fn fetch_config_digests(
    manifest: &DittyManifest,
    base: &SourceBase,
    transport: &dyn Transport,
) -> Result<Vec<(String, String)>, FetchError> {
    let mut digests = Vec::with_capacity(manifest.configs.len());
    for rel in &manifest.configs {
        let file_name = config_basename(rel)?;
        let bytes = read_relative(base, rel, transport)?;
        digests.push((file_name, sha256_hex(&bytes)));
    }
    Ok(digests)
}

/// Fetch and SHA-256-hash only the theme files declared in `manifest`.
pub(crate) fn fetch_theme_digests(
    manifest: &DittyManifest,
    base: &SourceBase,
    transport: &dyn Transport,
) -> Result<Vec<(String, String)>, FetchError> {
    let mut digests = Vec::with_capacity(manifest.themes.len());
    for rel in &manifest.themes {
        let file_name = theme_basename(rel)?;
        let bytes = read_relative(base, rel, transport)?;
        digests.push((file_name, sha256_hex(&bytes)));
    }
    Ok(digests)
}

/// Fetch and SHA-256-hash the optional declarative `defaults` file declared in `manifest`.
pub(crate) fn fetch_defaults_digest(
    manifest: &DittyManifest,
    base: &SourceBase,
    transport: &dyn Transport,
) -> Result<Option<(String, String)>, FetchError> {
    let Some(rel) = &manifest.defaults else {
        return Ok(None);
    };
    let file_name = config_basename(rel)?;
    let bytes = read_relative(base, rel, transport)?;
    Ok(Some((file_name, sha256_hex(&bytes))))
}

/// Fetch, parse, and validate `ditty.toml` for `origin`.
pub fn fetch_manifest(
    base: &SourceBase,
    origin: &ManifestOrigin,
    transport: &dyn Transport,
) -> Result<(DittyManifest, Vec<u8>), FetchError> {
    let bytes = read_relative(base, "ditty.toml", transport)?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|e| ManifestError::Parse(format!("ditty.toml is not valid UTF-8: {e}")))?;
    let manifest = parse_manifest(text)?;
    validate_manifest_for_origin(&manifest, origin)?;
    Ok((manifest, bytes))
}

/// Stage and SHA-256-verify all configs, plugins, and bins declared in `manifest`.
pub fn stage_from_manifest(
    manifest: DittyManifest,
    manifest_bytes: Vec<u8>,
    origin: ManifestOrigin,
    base: &SourceBase,
    host_target: &str,
    transport: &dyn Transport,
    staging_parent: &Path,
) -> Result<StagedDitty, FetchError> {
    // Reject config basename collisions before downloading anything.
    let mut seen_basenames: BTreeMap<String, String> = BTreeMap::new();
    for rel in &manifest.configs {
        let file_name = config_basename(rel)?;
        if let Some(first) = seen_basenames.insert(file_name.clone(), rel.clone()) {
            return Err(FetchError::ConfigCollision {
                basename: file_name,
                first,
                second: rel.clone(),
            });
        }
    }

    // Reject theme basename collisions before downloading anything.
    let mut seen_theme_basenames: BTreeMap<String, String> = BTreeMap::new();
    for rel in &manifest.themes {
        let file_name = theme_basename(rel)?;
        if let Some(first) = seen_theme_basenames.insert(file_name.clone(), rel.clone()) {
            return Err(FetchError::ThemeCollision {
                basename: file_name,
                first,
                second: rel.clone(),
            });
        }
    }

    fs::create_dir_all(staging_parent).map_err(|source| FetchError::Io {
        path: staging_parent.to_path_buf(),
        source,
    })?;
    let staging_dir =
        tempfile::TempDir::new_in(staging_parent).map_err(|source| FetchError::Io {
            path: staging_parent.to_path_buf(),
            source,
        })?;
    let configs_dir = staging_dir.path().join("configs");
    let themes_dir = staging_dir.path().join("themes");
    let defaults_dir = staging_dir.path().join("defaults");
    let plugins_dir = staging_dir.path().join("plugins");
    let bins_dir = staging_dir.path().join("bins");

    let mut configs = Vec::with_capacity(manifest.configs.len());
    if !manifest.configs.is_empty() {
        fs::create_dir_all(&configs_dir).map_err(|source| FetchError::Io {
            path: configs_dir.clone(),
            source,
        })?;
    }
    for rel in &manifest.configs {
        let file_name = config_basename(rel)?;
        let bytes = read_relative(base, rel, transport)?;
        let sha256 = sha256_hex(&bytes);
        let staged_path = configs_dir.join(&file_name);
        write_staged(&staged_path, &bytes, false)?;
        configs.push(StagedConfig {
            rel_path: rel.clone(),
            file_name,
            staged_path,
            bytes,
            sha256,
        });
    }

    let mut themes = Vec::with_capacity(manifest.themes.len());
    if !manifest.themes.is_empty() {
        fs::create_dir_all(&themes_dir).map_err(|source| FetchError::Io {
            path: themes_dir.clone(),
            source,
        })?;
    }
    for rel in &manifest.themes {
        let file_name = theme_basename(rel)?;
        let bytes = read_relative(base, rel, transport)?;
        let sha256 = sha256_hex(&bytes);
        let staged_path = themes_dir.join(&file_name);
        write_staged(&staged_path, &bytes, false)?;
        themes.push(StagedTheme {
            rel_path: rel.clone(),
            file_name,
            staged_path,
            bytes,
            sha256,
        });
    }

    let defaults = if let Some(rel) = &manifest.defaults {
        fs::create_dir_all(&defaults_dir).map_err(|source| FetchError::Io {
            path: defaults_dir.clone(),
            source,
        })?;
        let file_name = config_basename(rel)?;
        let bytes = read_relative(base, rel, transport)?;
        let sha256 = sha256_hex(&bytes);
        let staged_path = defaults_dir.join(&file_name);
        write_staged(&staged_path, &bytes, false)?;
        Some(StagedDefaults {
            rel_path: rel.clone(),
            file_name,
            staged_path,
            bytes,
            sha256,
        })
    } else {
        None
    };

    let mut plugins = Vec::with_capacity(manifest.plugins.len());
    if !manifest.plugins.is_empty() {
        fs::create_dir_all(&plugins_dir).map_err(|source| FetchError::Io {
            path: plugins_dir.clone(),
            source,
        })?;
    }
    for spec in &manifest.plugins {
        let resolved = resolve_target_asset(&spec.targets, host_target, AssetKind::Plugin)
            .ok_or_else(|| FetchError::MissingAsset {
                kind: "plugin",
                name: spec.name.clone(),
                target: host_target.to_string(),
            })?;
        let bytes = fetch_verified(
            transport,
            &format!("plugin '{}'", spec.name),
            &resolved.asset.url,
            &resolved.asset.sha256,
        )?;
        let sha256 = resolved.asset.sha256.to_ascii_lowercase();
        let file_name = plugin_file_name(&spec.name, &resolved.target);
        let staged_path = plugins_dir.join(&file_name);
        write_staged(&staged_path, &bytes, false)?;
        plugins.push(StagedAsset {
            name: spec.name.clone(),
            file_name,
            target: resolved.target,
            url: resolved.asset.url.clone(),
            staged_path,
            size: bytes.len(),
            sha256,
        });
    }

    let mut bins = Vec::with_capacity(manifest.bins.len());
    if !manifest.bins.is_empty() {
        fs::create_dir_all(&bins_dir).map_err(|source| FetchError::Io {
            path: bins_dir.clone(),
            source,
        })?;
    }
    for spec in &manifest.bins {
        let resolved = resolve_target_asset(&spec.targets, host_target, AssetKind::Bin)
            .ok_or_else(|| FetchError::MissingAsset {
                kind: "bin",
                name: spec.name.clone(),
                target: host_target.to_string(),
            })?;
        let bytes = fetch_verified(
            transport,
            &format!("bin '{}'", spec.name),
            &resolved.asset.url,
            &resolved.asset.sha256,
        )?;
        let sha256 = resolved.asset.sha256.to_ascii_lowercase();
        let file_name = spec.name.clone();
        let staged_path = bins_dir.join(&file_name);
        write_staged(&staged_path, &bytes, true)?;
        bins.push(StagedAsset {
            name: spec.name.clone(),
            file_name,
            target: resolved.target,
            url: resolved.asset.url.clone(),
            staged_path,
            size: bytes.len(),
            sha256,
        });
    }

    Ok(StagedDitty {
        staging_dir,
        manifest,
        manifest_bytes,
        origin,
        configs,
        themes,
        defaults,
        plugins,
        bins,
    })
}

/// Derive the installed plugin library filename (`lib<name>.dylib` or `lib<name>.so`),
/// matching `beachcomber::engine`'s bare plugin search convention.
pub fn plugin_file_name(plugin_name: &str, target: &str) -> String {
    let ext = if target.contains("apple-darwin") {
        "dylib"
    } else {
        "so"
    };
    format!("lib{plugin_name}.{ext}")
}

fn fetch_verified(
    transport: &dyn Transport,
    label: &str,
    url: &str,
    expected_sha256: &str,
) -> Result<Vec<u8>, FetchError> {
    let bytes = transport.get_bytes(url)?;
    let expected = expected_sha256.to_ascii_lowercase();
    let actual = sha256_hex(&bytes);
    if actual != expected {
        return Err(FetchError::Sha256Mismatch {
            asset: label.to_string(),
            expected,
            actual,
        });
    }
    Ok(bytes)
}

fn read_relative(
    base: &SourceBase,
    rel: &str,
    transport: &dyn Transport,
) -> Result<Vec<u8>, FetchError> {
    match base {
        SourceBase::HttpDir(dir) => {
            let url = format!("{}/{}", dir.trim_end_matches('/'), rel);
            transport.get_bytes(&url)
        }
        SourceBase::LocalDir(dir) => {
            let root = dir.canonicalize().map_err(|source| FetchError::Io {
                path: dir.clone(),
                source,
            })?;
            let joined = join_safe_relative(&root, rel)?;
            let canonical = joined.canonicalize().map_err(|source| FetchError::Io {
                path: joined.clone(),
                source,
            })?;
            if !canonical.starts_with(&root) {
                return Err(FetchError::InvalidSpec(format!(
                    "path '{rel}' escapes local ditty directory '{}'",
                    root.display()
                )));
            }
            fs::read(&canonical).map_err(|source| FetchError::Io {
                path: canonical,
                source,
            })
        }
    }
}

pub(crate) fn join_safe_relative(root: &Path, rel: &str) -> Result<PathBuf, FetchError> {
    let mut out = root.to_path_buf();
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(seg) => out.push(seg),
            _ => {
                return Err(FetchError::InvalidSpec(format!(
                    "unsafe relative path '{rel}'"
                )));
            }
        }
    }
    Ok(out)
}

pub(crate) fn config_basename(rel: &str) -> Result<String, FetchError> {
    let name = Path::new(rel)
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| FetchError::InvalidAssetName {
            url: rel.to_string(),
            reason: "config path has no valid UTF-8 filename".to_string(),
        })?;
    if name.is_empty() || name == ".toml" || name == "." || name == ".." {
        return Err(FetchError::InvalidAssetName {
            url: rel.to_string(),
            reason: format!("invalid config filename '{name}'"),
        });
    }
    Ok(name.to_string())
}

pub(crate) fn theme_basename(rel: &str) -> Result<String, FetchError> {
    let name = Path::new(rel)
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| FetchError::InvalidAssetName {
            url: rel.to_string(),
            reason: "theme path has no valid UTF-8 filename".to_string(),
        })?;
    let lower = name.to_ascii_lowercase();
    if name.is_empty() || lower == ".toml" || lower == ".tmtheme" || name == "." || name == ".." {
        return Err(FetchError::InvalidAssetName {
            url: rel.to_string(),
            reason: format!("invalid theme filename '{name}'"),
        });
    }
    Ok(name.to_string())
}

fn write_staged(path: &Path, bytes: &[u8], executable: bool) -> Result<(), FetchError> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(if executable { 0o755 } else { 0o644 });
    }
    let mut f = opts.open(path).map_err(|source| FetchError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    f.write_all(bytes).map_err(|source| FetchError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    f.sync_all().map_err(|source| FetchError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(())
}

fn url_scheme(s: &str) -> Option<String> {
    let head = s.split(['/', '?', '#']).next()?;
    let (scheme, _) = head.split_once(':')?;
    let mut chars = scheme.chars();
    let valid = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    valid.then(|| scheme.to_ascii_lowercase())
}

fn ensure_https_url(url: &str) -> Result<(), FetchError> {
    if url_scheme(url).as_deref() == Some("http") {
        return Err(FetchError::InsecureUrl {
            url: url.to_string(),
        });
    }
    if !url
        .get(..8)
        .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
        || url
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return Err(FetchError::InvalidSpec(url.to_string()));
    }
    Ok(())
}

fn resolve_redirect_url(current: &str, location: &str) -> Result<String, FetchError> {
    let loc = location.trim();
    if let Some(scheme) = url_scheme(loc) {
        if scheme == "http" {
            return Err(FetchError::InsecureUrl {
                url: loc.to_string(),
            });
        }
        if scheme == "https" {
            if !loc
                .get(..8)
                .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
            {
                return Err(FetchError::InvalidSpec(loc.to_string()));
            }
            let normalized = format!("https://{}", &loc[8..]);
            ensure_https_url(&normalized)?;
            return Ok(normalized);
        }
        return Err(FetchError::InvalidSpec(loc.to_string()));
    }
    if loc.starts_with("//") {
        let candidate = format!("https:{loc}");
        ensure_https_url(&candidate)?;
        return Ok(candidate);
    }
    let uri: ureq::http::Uri = current.parse().map_err(|_| FetchError::Http {
        url: current.to_string(),
        message: "invalid current URL".to_string(),
    })?;
    let authority = uri.authority().ok_or_else(|| FetchError::Http {
        url: current.to_string(),
        message: "current URL missing authority".to_string(),
    })?;
    let candidate = if loc.starts_with('/') {
        format!("https://{authority}{loc}")
    } else {
        let base_path = uri.path();
        let parent = base_path
            .rsplit_once('/')
            .map_or("/", |(p, _)| if p.is_empty() { "/" } else { p });
        format!("https://{authority}{}/{loc}", parent.trim_end_matches('/'))
    };
    ensure_https_url(&candidate)?;
    Ok(candidate)
}

fn normalize_https_dir(url: &str) -> String {
    let trimmed = url.trim_end_matches('/');
    trimmed
        .strip_suffix("/ditty.toml")
        .unwrap_or(trimmed)
        .trim_end_matches('/')
        .to_string()
}

fn is_local_path_syntax(s: &str) -> bool {
    s == "."
        || s == ".."
        || s.starts_with("./")
        || s.starts_with("../")
        || s.starts_with('/')
        || s.starts_with("~/")
        || s.contains('\\')
}

fn expand_home(s: &str) -> PathBuf {
    if let Some(rest) = s.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(s)
}

fn parse_owner_repo(part: &str, raw: &str) -> Result<(String, String), FetchError> {
    let Some((owner, repo)) = part.split_once('/') else {
        return Err(FetchError::InvalidSpec(raw.to_string()));
    };
    if repo.contains('/') || !is_safe_segment(owner) || !is_safe_segment(repo) {
        return Err(FetchError::InvalidSpec(raw.to_string()));
    }
    Ok((owner.to_string(), repo.to_string()))
}

fn is_safe_segment(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && !s.contains(['/', '\\', ':', '\0'])
        && !s.chars().any(|c| c.is_whitespace() || c.is_control())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_spec_accepts_expected_forms_and_rejects_bad_inputs() {
        assert_eq!(parse_spec("ui").unwrap(), TargetSpec::Bare("ui".into()));
        assert_eq!(
            parse_spec("comb/ui").unwrap(),
            TargetSpec::Bare("comb/ui".into())
        );
        assert_eq!(
            parse_spec("comb/showcase").unwrap(),
            TargetSpec::Bare("comb/showcase".into())
        );
        assert_eq!(
            parse_spec("cove:github/prs").unwrap(),
            TargetSpec::Bare("github/prs".into())
        );
        assert_eq!(
            parse_spec("alice/solo").unwrap(),
            TargetSpec::GitHub {
                owner: "alice".into(),
                repo: "solo".into(),
                name: None,
            }
        );
        assert_eq!(
            parse_spec("gh:alice/solo").unwrap(),
            TargetSpec::GitHub {
                owner: "alice".into(),
                repo: "solo".into(),
                name: None,
            }
        );
        assert_eq!(
            parse_spec("github:alice/solo:contrib/comb").unwrap(),
            TargetSpec::GitHub {
                owner: "alice".into(),
                repo: "solo".into(),
                name: Some("contrib/comb".into()),
            }
        );
        assert_eq!(
            parse_spec("bob/pack:weather").unwrap(),
            TargetSpec::GitHub {
                owner: "bob".into(),
                repo: "pack".into(),
                name: Some("weather".into()),
            }
        );
        assert_eq!(
            parse_spec("owner/tool:contrib/comb").unwrap(),
            TargetSpec::GitHub {
                owner: "owner".into(),
                repo: "tool".into(),
                name: Some("contrib/comb".into()),
            }
        );
        assert_eq!(
            parse_spec("owner/tool:a/b/c/d").unwrap(),
            TargetSpec::GitHub {
                owner: "owner".into(),
                repo: "tool".into(),
                name: Some("a/b/c/d".into()),
            }
        );
        assert_eq!(
            parse_spec("https://example.test/ditty/ditty.toml").unwrap(),
            TargetSpec::HttpsUrl("https://example.test/ditty".into())
        );
        assert_eq!(
            parse_spec("./local-ditty").unwrap(),
            TargetSpec::LocalPath(PathBuf::from("./local-ditty"))
        );

        assert!(matches!(
            parse_spec("http://example.test/ditty"),
            Err(FetchError::InsecureUrl { .. })
        ));
        for bad in [
            "",
            "  ",
            "owner/repo/extra",
            "owner/repo:",
            ":name",
            "cove:",
            "cove:../escape",
            "cove:.hidden/x",
            "comb/../escape",
            "comb/",
            "owner/tool:../escape",
            "owner/tool:.hidden/comb",
            "owner/tool:a//b",
            "owner/tool:a/b/c/d/e",
            "gh:",
            "gh:onlyone",
            "owner/..:x",
        ] {
            assert!(parse_spec(bad).is_err(), "expected error for {bad:?}");
        }
    }

    #[test]
    fn http_transport_and_redirects_refuse_non_https_urls() {
        let transport = HttpTransport::new();
        assert!(matches!(
            transport.get_bytes("http://example.com/ditty.toml"),
            Err(FetchError::InsecureUrl { .. })
        ));
        assert!(matches!(
            resolve_redirect_url("https://github.com/a/b", "http://evil.example/c"),
            Err(FetchError::InsecureUrl { .. })
        ));
        assert!(matches!(
            resolve_redirect_url("https://github.com/a/b", "HTTP://evil.example/c"),
            Err(FetchError::InsecureUrl { .. })
        ));
        assert!(matches!(
            resolve_redirect_url("https://github.com/a/b", "http:evil.example/c"),
            Err(FetchError::InsecureUrl { .. })
        ));
        for bad in [
            "ftp://evil.example/c",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/plain,hi",
            "HTTPS:no-slashes",
        ] {
            assert!(
                matches!(
                    resolve_redirect_url("https://github.com/a/b", bad),
                    Err(FetchError::InvalidSpec(_))
                ),
                "expected InvalidSpec for redirect {bad:?}"
            );
        }
        assert_eq!(
            resolve_redirect_url("https://github.com/a/b", "HTTPS://github.com/x/y").unwrap(),
            "https://github.com/x/y"
        );
        assert_eq!(
            resolve_redirect_url("https://github.com/a/b", "dir/a:b").unwrap(),
            "https://github.com/a/dir/a:b"
        );
        assert_eq!(
            resolve_redirect_url("https://github.com/a/b", "/x/y").unwrap(),
            "https://github.com/x/y"
        );
    }

    #[test]
    fn repo_override_disables_official_cove_origin() {
        let (origin, base) = resolve_origin(&TargetSpec::Bare("ui".into()), None).unwrap();
        assert!(origin.is_default_cove());
        assert_eq!(
            base,
            SourceBase::HttpDir(
                "https://raw.githubusercontent.com/NavistAu/beachcomber-cove/main/ui".into()
            )
        );

        let (override_origin, override_base) = resolve_origin(
            &TargetSpec::Bare("ui".into()),
            Some("NavistAu/beachcomber-cove"),
        )
        .unwrap();
        assert!(!override_origin.is_default_cove());
        assert_eq!(override_base, base);
    }
}

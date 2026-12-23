//! `ditty.toml` manifest schema, validation, and official auto-trust policy.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use thiserror::Error;

/// Official beachcomber author profile URL reserved for first-party ditties.
pub const OFFICIAL_AUTHOR: &str = "https://github.com/NavistAu";

/// Built-in default community repository (`owner/repo`).
pub const DEFAULT_COVE_REPO: &str = beachcomber::ditties::DEFAULT_REPO;

/// Built-in default community repository branch.
pub const DEFAULT_COVE_BRANCH: &str = "main";

/// Local repo slug for the built-in default community repository.
pub const DEFAULT_COVE_SLUG: &str = beachcomber::ditties::DEFAULT_REPO_SLUG;

/// Required URL prefix for compiled release assets of auto-trusted official ditties.
pub const OFFICIAL_RELEASE_URL_PREFIX: &str =
    "https://github.com/NavistAu/beachcomber/releases/download/";

/// Built-in `comb` subcommands, their aliases, and reserved command names that
/// a ditty `[[bins]]` entry (`comb-<name>`) is forbidden from shadowing.
pub const RESERVED_SUBCOMMANDS: &[&str] = &[
    "daemon", "d", "get", "g", "io", "status", "s", "inspect", "put", "p", "persist", "rm",
    "history", "refresh", "r", "watch", "w", "eval", "e", "init", "i", "resolver", "check", "c",
    "migrate", "trust", "untrust", "let", "kill", "k", "help", "ditty",
];

/// Reserved built-in theme selector names that a ditty theme file cannot override.
pub const RESERVED_THEME_NAMES: &[&str] = &["auto", "dark", "light", "ansi", "mono"];

/// Parsed `ditty.toml` manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DittyManifest {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    pub author: String,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub configs: Vec<String>,
    #[serde(default)]
    pub themes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defaults: Option<String>,
    #[serde(default)]
    pub plugins: Vec<PluginSpec>,
    #[serde(default)]
    pub bins: Vec<BinSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deprecated: Option<String>,
    #[serde(default)]
    pub archived: bool,
}

/// One `[[plugins]]` entry in `ditty.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginSpec {
    pub name: String,
    #[serde(default)]
    pub targets: BTreeMap<String, TargetAsset>,
}

/// One `[[bins]]` entry in `ditty.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BinSpec {
    pub name: String,
    #[serde(default)]
    pub targets: BTreeMap<String, TargetAsset>,
}

/// Per-target compiled asset descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetAsset {
    pub url: String,
    pub sha256: String,
}

/// Where a `ditty.toml` manifest was fetched from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ManifestOrigin {
    /// Fetched from the built-in default `NavistAu/beachcomber-cove` (`main`)
    /// with no `repo` override active.
    OfficialCove { repo: String, branch: String },
    /// Fetched from a custom or overridden repository (disables official auto-trust).
    CustomRepo {
        repo: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
    },
    /// Loaded from a local directory path (disables official auto-trust).
    LocalPath { path: PathBuf },
}

impl ManifestOrigin {
    /// Origin for the built-in default `NavistAu/beachcomber-cove` (`main`) repo.
    pub fn official_cove() -> Self {
        Self::OfficialCove {
            repo: DEFAULT_COVE_REPO.to_string(),
            branch: DEFAULT_COVE_BRANCH.to_string(),
        }
    }

    /// Whether this origin is the unmodified built-in `NavistAu/beachcomber-cove` (`main`).
    pub fn is_default_cove(&self) -> bool {
        matches!(
            self,
            Self::OfficialCove { repo, branch }
                if repo == DEFAULT_COVE_REPO && branch == DEFAULT_COVE_BRANCH
        )
    }

    /// Canonical repository scope key used in `ditty-authors.json`.
    pub fn repo_key(&self) -> String {
        match self {
            Self::OfficialCove { repo, .. } | Self::CustomRepo { repo, .. } => repo.clone(),
            Self::LocalPath { path } => format!("local:{}", path.display()),
        }
    }

    /// Deterministic local directory slug for `~/.config/beachcomber/ditties/<slug>/`.
    pub fn repo_slug(&self) -> String {
        match self {
            Self::OfficialCove { .. } => DEFAULT_COVE_SLUG.to_string(),
            Self::LocalPath { .. } => "local".to_string(),
            Self::CustomRepo { repo, .. } => slugify_repo(repo),
        }
    }
}

/// Errors produced when parsing or validating a `ditty.toml` manifest.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ManifestError {
    #[error("failed to parse ditty.toml: {0}")]
    Parse(String),
    #[error("invalid ditty name '{0}': must be lowercase ASCII alphanumeric with '-' or '_'")]
    InvalidName(String),
    #[error("invalid ditty version '{0}'")]
    InvalidVersion(String),
    #[error(
        "invalid ditty author '{0}': expected a canonical HTTPS profile/org URL (e.g. https://github.com/<user>)"
    )]
    InvalidAuthor(String),
    #[error("invalid config path '{0}': {1}")]
    InvalidConfigPath(String, String),
    #[error("duplicate config path '{0}'")]
    DuplicateConfigPath(String),
    #[error("invalid theme path '{0}': {1}")]
    InvalidThemePath(String, String),
    #[error("duplicate theme path '{0}'")]
    DuplicateThemePath(String),
    #[error("invalid defaults path '{0}': {1}")]
    InvalidDefaultsPath(String, String),
    #[error("missing required 'source' HTTPS URL (required when plugins or bins are declared)")]
    MissingSourceUrl,
    #[error("invalid HTTPS URL for {field}: '{url}'")]
    InvalidHttpsUrl { field: String, url: String },
    #[error("invalid plugin name '{0}': must be lowercase ASCII alphanumeric with '-' or '_'")]
    InvalidPluginName(String),
    #[error("duplicate plugin name '{0}'")]
    DuplicatePluginName(String),
    #[error("invalid bin name '{0}': {1}")]
    InvalidBinName(String, String),
    #[error("duplicate bin name '{0}'")]
    DuplicateBinName(String),
    #[error("{kind} '{name}' must declare at least one target")]
    EmptyTargets { kind: &'static str, name: String },
    #[error("invalid target triple '{target}' in {kind} '{name}'")]
    InvalidTargetTriple {
        kind: &'static str,
        name: String,
        target: String,
    },
    #[error("invalid sha256 for {kind} '{name}' target '{target}': expected 64 hex characters")]
    InvalidSha256 {
        kind: &'static str,
        name: String,
        target: String,
    },
    #[error(
        "invalid moved_to target '{0}': expected a safe relative ditty path (1 to 4 slug segments)"
    )]
    InvalidMovedTo(String),
    #[error("invalid deprecated notice '{0}': must be non-empty and contain no control characters")]
    InvalidDeprecated(String),
    #[error("rejected spoofed official author '{author}' from non-official origin '{origin}'")]
    SpoofedOfficialAuthor { author: String, origin: String },
    #[error(
        "official NavistAu ditty compiled asset URL '{url}' must be under {OFFICIAL_RELEASE_URL_PREFIX}"
    )]
    UnofficialReleaseUrl { url: String },
}

/// Parse raw `ditty.toml` text into a [`DittyManifest`] without running semantic validation.
pub fn parse_manifest(text: &str) -> Result<DittyManifest, ManifestError> {
    toml::from_str(text).map_err(|e| ManifestError::Parse(e.to_string()))
}

/// Validate a ditty name against the lowercase ASCII identifier rule.
pub fn validate_ditty_name(name: &str) -> Result<(), ManifestError> {
    if !is_valid_lowercase_id(name) {
        return Err(ManifestError::InvalidName(name.to_string()));
    }
    Ok(())
}

/// Validate a ditty author string as a canonical HTTPS profile/org URL
/// (e.g. `https://github.com/NavistAu`, `https://codeberg.org/alice`,
/// `https://gitlab.com/org/team`).
pub fn validate_ditty_author(author: &str) -> Result<(), ManifestError> {
    let invalid = || ManifestError::InvalidAuthor(author.to_string());
    if author.is_empty()
        || author != author.trim()
        || author
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '\\' || c == '?' || c == '#')
    {
        return Err(invalid());
    }
    let Some(rest) = author.strip_prefix("https://") else {
        return Err(invalid());
    };
    if rest.ends_with('/') {
        return Err(invalid());
    }
    let Some((authority, path)) = rest.split_once('/') else {
        return Err(invalid());
    };
    if !is_valid_author_host(authority) || path.is_empty() {
        return Err(invalid());
    }
    if !path
        .split('/')
        .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
    {
        return Err(invalid());
    }
    Ok(())
}

/// Compact display form of a ditty author URL for CLI tables (strips `https://`).
pub fn display_author(author: &str) -> &str {
    author.strip_prefix("https://").unwrap_or(author)
}

fn is_valid_author_host(authority: &str) -> bool {
    if authority.is_empty()
        || authority == "."
        || authority == ".."
        || authority.contains('@')
        || authority.starts_with('.')
        || authority.ends_with('.')
        || authority.contains("..")
    {
        return false;
    }
    let host = match authority.rsplit_once(':') {
        Some((h, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => h,
        Some(_) => return false,
        None => authority,
    };
    !host.is_empty()
        && host.contains('.')
        && host.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// Validate a [`DittyManifest`] against all schema, path, naming, URL, and SHA-256 rules.
pub fn validate_manifest(manifest: &DittyManifest) -> Result<(), ManifestError> {
    validate_ditty_name(&manifest.name)?;
    if manifest.version.trim().is_empty()
        || manifest
            .version
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(ManifestError::InvalidVersion(manifest.version.clone()));
    }
    validate_ditty_author(&manifest.author)?;

    if let Some(target) = &manifest.moved_to
        && !beachcomber::ditties::is_valid_rel_path(target)
    {
        return Err(ManifestError::InvalidMovedTo(target.clone()));
    }
    if let Some(msg) = &manifest.deprecated
        && (msg.trim().is_empty() || msg.chars().any(char::is_control))
    {
        return Err(ManifestError::InvalidDeprecated(msg.clone()));
    }

    let mut seen_configs = BTreeSet::new();
    for cfg in &manifest.configs {
        validate_config_path(cfg)?;
        if !seen_configs.insert(cfg.as_str()) {
            return Err(ManifestError::DuplicateConfigPath(cfg.clone()));
        }
    }

    let mut seen_themes = BTreeSet::new();
    for theme in &manifest.themes {
        validate_theme_path(theme)?;
        if !seen_themes.insert(theme.as_str()) {
            return Err(ManifestError::DuplicateThemePath(theme.clone()));
        }
    }

    if let Some(defaults) = &manifest.defaults {
        validate_defaults_path(defaults)?;
    }

    let has_compiled = !manifest.plugins.is_empty() || !manifest.bins.is_empty();
    match &manifest.source {
        Some(url) if !is_valid_https_url(url) => {
            return Err(ManifestError::InvalidHttpsUrl {
                field: "source".to_string(),
                url: url.clone(),
            });
        }
        None if has_compiled => return Err(ManifestError::MissingSourceUrl),
        Some(_) | None => {}
    }

    let mut seen_plugins = BTreeSet::new();
    for plugin in &manifest.plugins {
        if !is_valid_lowercase_id(&plugin.name) {
            return Err(ManifestError::InvalidPluginName(plugin.name.clone()));
        }
        if !seen_plugins.insert(plugin.name.as_str()) {
            return Err(ManifestError::DuplicatePluginName(plugin.name.clone()));
        }
        validate_targets("plugin", &plugin.name, &plugin.targets)?;
    }

    let mut seen_bins = BTreeSet::new();
    for bin in &manifest.bins {
        validate_bin_name(&bin.name)?;
        if !seen_bins.insert(bin.name.as_str()) {
            return Err(ManifestError::DuplicateBinName(bin.name.clone()));
        }
        validate_targets("bin", &bin.name, &bin.targets)?;
    }

    Ok(())
}

/// Validate a [`DittyManifest`] together with its [`ManifestOrigin`], rejecting
/// spoofed `author = "https://github.com/NavistAu"` claims on remote non-official
/// origins and unofficial release URLs. Local path checkouts are allowed for
/// development/testing, but never receive official auto-trust.
pub fn validate_manifest_for_origin(
    manifest: &DittyManifest,
    origin: &ManifestOrigin,
) -> Result<(), ManifestError> {
    validate_manifest(manifest)?;

    if manifest.author.trim().eq_ignore_ascii_case(OFFICIAL_AUTHOR) {
        let is_local = matches!(origin, ManifestOrigin::LocalPath { .. });
        if (!origin.is_default_cove() && !is_local) || manifest.author != OFFICIAL_AUTHOR {
            return Err(ManifestError::SpoofedOfficialAuthor {
                author: manifest.author.clone(),
                origin: origin.repo_key(),
            });
        }
        for url in compiled_asset_urls(manifest) {
            if !is_official_release_url(url) {
                return Err(ManifestError::UnofficialReleaseUrl {
                    url: url.to_string(),
                });
            }
        }
    }

    Ok(())
}

/// Return `true` **only** when `manifest` qualifies for strict official auto-trust:
/// - `author == "https://github.com/NavistAu"`
/// - fetched from the unmodified built-in `NavistAu/beachcomber-cove` (`main`)
/// - passes all manifest validation
/// - all compiled asset URLs (`plugins` and `bins`) are under
///   `https://github.com/NavistAu/beachcomber/releases/download/`.
pub fn is_official_auto_trusted(manifest: &DittyManifest, origin: &ManifestOrigin) -> bool {
    manifest.author == OFFICIAL_AUTHOR
        && origin.is_default_cove()
        && validate_manifest_for_origin(manifest, origin).is_ok()
}

fn compiled_asset_urls(manifest: &DittyManifest) -> impl Iterator<Item = &str> {
    manifest
        .plugins
        .iter()
        .flat_map(|p| p.targets.values())
        .chain(manifest.bins.iter().flat_map(|b| b.targets.values()))
        .map(|a| a.url.as_str())
}

fn is_valid_lowercase_id(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

fn validate_config_path(raw: &str) -> Result<(), ManifestError> {
    if raw.is_empty() {
        return Err(ManifestError::InvalidConfigPath(
            raw.to_string(),
            "path must not be empty".to_string(),
        ));
    }
    if raw.contains('\\') || raw.contains('\0') {
        return Err(ManifestError::InvalidConfigPath(
            raw.to_string(),
            "path must use forward slashes and contain no NUL bytes".to_string(),
        ));
    }
    if raw.starts_with('/') || raw.ends_with('/') {
        return Err(ManifestError::InvalidConfigPath(
            raw.to_string(),
            "path must be relative and not end with '/'".to_string(),
        ));
    }
    let path = Path::new(raw);
    let mut saw_normal = false;
    for comp in path.components() {
        match comp {
            Component::Normal(_) => saw_normal = true,
            Component::ParentDir => {
                return Err(ManifestError::InvalidConfigPath(
                    raw.to_string(),
                    "path traversal ('..') is forbidden".to_string(),
                ));
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(ManifestError::InvalidConfigPath(
                    raw.to_string(),
                    "absolute paths are forbidden".to_string(),
                ));
            }
            Component::CurDir => {
                return Err(ManifestError::InvalidConfigPath(
                    raw.to_string(),
                    "relative '.' segments are forbidden".to_string(),
                ));
            }
        }
    }
    if !saw_normal || !raw.ends_with(".toml") {
        return Err(ManifestError::InvalidConfigPath(
            raw.to_string(),
            "config path must be a relative .toml file".to_string(),
        ));
    }
    Ok(())
}

fn validate_defaults_path(raw: &str) -> Result<(), ManifestError> {
    validate_config_path(raw).map_err(|err| match err {
        ManifestError::InvalidConfigPath(path, reason) => {
            ManifestError::InvalidDefaultsPath(path, reason)
        }
        other => other,
    })
}

fn validate_theme_path(raw: &str) -> Result<(), ManifestError> {
    if raw.is_empty() {
        return Err(ManifestError::InvalidThemePath(
            raw.to_string(),
            "path must not be empty".to_string(),
        ));
    }
    if raw.contains('\\') || raw.contains('\0') {
        return Err(ManifestError::InvalidThemePath(
            raw.to_string(),
            "path must use forward slashes and contain no NUL bytes".to_string(),
        ));
    }
    if raw.starts_with('/') || raw.ends_with('/') {
        return Err(ManifestError::InvalidThemePath(
            raw.to_string(),
            "path must be relative and not end with '/'".to_string(),
        ));
    }
    let path = Path::new(raw);
    let mut saw_normal = false;
    for comp in path.components() {
        match comp {
            Component::Normal(_) => saw_normal = true,
            Component::ParentDir => {
                return Err(ManifestError::InvalidThemePath(
                    raw.to_string(),
                    "path traversal ('..') is forbidden".to_string(),
                ));
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(ManifestError::InvalidThemePath(
                    raw.to_string(),
                    "absolute paths are forbidden".to_string(),
                ));
            }
            Component::CurDir => {
                return Err(ManifestError::InvalidThemePath(
                    raw.to_string(),
                    "relative '.' segments are forbidden".to_string(),
                ));
            }
        }
    }
    let ext_ok = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext == "toml" || ext.eq_ignore_ascii_case("tmtheme"));
    if !saw_normal || !ext_ok {
        return Err(ManifestError::InvalidThemePath(
            raw.to_string(),
            "theme path must be a relative .toml or .tmTheme file".to_string(),
        ));
    }
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    if stem.is_empty() || stem.starts_with('.') || stem.chars().any(char::is_control) {
        return Err(ManifestError::InvalidThemePath(
            raw.to_string(),
            "theme filename stem must be non-empty and not hidden".to_string(),
        ));
    }
    let lower_stem = stem.to_ascii_lowercase();
    if RESERVED_THEME_NAMES.contains(&lower_stem.as_str()) {
        return Err(ManifestError::InvalidThemePath(
            raw.to_string(),
            format!("theme name '{lower_stem}' is reserved"),
        ));
    }
    Ok(())
}

fn validate_bin_name(name: &str) -> Result<(), ManifestError> {
    let Some(subcommand) = name.strip_prefix("comb-") else {
        return Err(ManifestError::InvalidBinName(
            name.to_string(),
            "bin name must start with 'comb-'".to_string(),
        ));
    };
    if !is_valid_lowercase_id(subcommand) {
        return Err(ManifestError::InvalidBinName(
            name.to_string(),
            "command suffix after 'comb-' must be lowercase ASCII alphanumeric with '-' or '_'"
                .to_string(),
        ));
    }
    if RESERVED_SUBCOMMANDS.contains(&subcommand) {
        return Err(ManifestError::InvalidBinName(
            name.to_string(),
            format!("cannot shadow reserved comb subcommand '{subcommand}'"),
        ));
    }
    Ok(())
}

fn validate_targets(
    kind: &'static str,
    name: &str,
    targets: &BTreeMap<String, TargetAsset>,
) -> Result<(), ManifestError> {
    if targets.is_empty() {
        return Err(ManifestError::EmptyTargets {
            kind,
            name: name.to_string(),
        });
    }
    for (target, asset) in targets {
        if !is_valid_target_triple(target) {
            return Err(ManifestError::InvalidTargetTriple {
                kind,
                name: name.to_string(),
                target: target.clone(),
            });
        }
        if !is_valid_https_url(&asset.url) {
            return Err(ManifestError::InvalidHttpsUrl {
                field: format!("{kind} '{name}' target '{target}'"),
                url: asset.url.clone(),
            });
        }
        if !is_valid_sha256(&asset.sha256) {
            return Err(ManifestError::InvalidSha256 {
                kind,
                name: name.to_string(),
                target: target.clone(),
            });
        }
    }
    Ok(())
}

fn is_valid_target_triple(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn is_valid_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_valid_https_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    if rest.is_empty()
        || rest
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    !authority.is_empty() && authority != "." && authority != ".."
}

fn is_official_release_url(url: &str) -> bool {
    if !is_valid_https_url(url) {
        return false;
    }
    let Some(rest) = url.strip_prefix(OFFICIAL_RELEASE_URL_PREFIX) else {
        return false;
    };
    let path_part = rest.split(['?', '#']).next().unwrap_or("");
    if path_part.is_empty() {
        return false;
    }
    let lower = path_part.to_ascii_lowercase();
    if lower.contains("%2e") || lower.contains("%2f") || lower.contains("%5c") {
        return false;
    }
    path_part
        .split('/')
        .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

fn slugify_repo(repo: &str) -> String {
    let without_scheme = repo
        .trim()
        .strip_prefix("https://")
        .or_else(|| repo.trim().strip_prefix("http://"))
        .unwrap_or(repo.trim())
        .trim_end_matches('/');
    let trimmed = without_scheme
        .strip_suffix(".git")
        .unwrap_or(without_scheme);

    let mut slug = String::with_capacity(trimmed.len());
    let mut prev_dash = false;
    for ch in trimmed.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !slug.is_empty() && !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    match slug.as_str() {
        "" => "custom".to_string(),
        DEFAULT_COVE_SLUG => format!("custom-{DEFAULT_COVE_SLUG}"),
        "local" => "custom-local".to_string(),
        _ => slug,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn valid_official_ui_toml() -> String {
        format!(
            r#"
name = "ui"
version = "0.15.0"
description = "Live TUI for beachcomber"
author = "https://github.com/NavistAu"
source = "https://github.com/NavistAu/beachcomber"
configs = ["ui.toml"]

[[bins]]
name = "comb-ui"
[bins.targets."aarch64-apple-darwin"]
url = "https://github.com/NavistAu/beachcomber/releases/download/v0.15.0/comb-ui-aarch64-apple-darwin"
sha256 = "{VALID_SHA}"
"#
        )
    }

    #[test]
    fn validates_canonical_https_author_urls_and_display_helper() {
        for ok in [
            "https://github.com/NavistAu",
            "https://codeberg.org/alice",
            "https://gitlab.com/org/team",
            "https://git.example.com:8443/user",
        ] {
            validate_ditty_author(ok).unwrap_or_else(|e| panic!("expected valid for {ok}: {e}"));
        }
        assert_eq!(
            display_author("https://github.com/NavistAu"),
            "github.com/NavistAu"
        );
        assert_eq!(display_author("plain"), "plain");

        for bad in [
            "",
            "NavistAu",
            "alice",
            "http://github.com/alice",
            "https://github.com",
            "https://github.com/",
            "https://github.com/alice/",
            "https://github.com/alice?tab=repos",
            "https://github.com/alice#bio",
            " https://github.com/alice",
            "https://github.com/alice ",
            "https://github.com/alice bob",
            "https://github.com/alice\n",
            "https://github.com/alice\\bob",
            "https://github.com/.",
            "https://github.com/..",
            "https://github.com/org/../alice",
            "https://github.com/org//alice",
            "https://localhost/alice",
            "https://./alice",
            "https://../alice",
            "https://user@github.com/alice",
        ] {
            assert!(
                matches!(
                    validate_ditty_author(bad),
                    Err(ManifestError::InvalidAuthor(_))
                ),
                "expected InvalidAuthor for {bad:?}"
            );
        }
    }

    #[test]
    fn valid_manifest_parses_and_validates() {
        let manifest = parse_manifest(&valid_official_ui_toml()).expect("valid ditty.toml");
        validate_manifest(&manifest).expect("manifest should validate");
        validate_manifest_for_origin(&manifest, &ManifestOrigin::official_cove())
            .expect("official manifest should validate for default cove");
        assert_eq!(manifest.name, "ui");
        assert_eq!(manifest.bins.len(), 1);
    }

    #[test]
    fn rejects_invalid_ditty_names() {
        for bad in ["", "Upper", "-dash", "_under", "a/b", "a b", "foo.bar"] {
            let m = DittyManifest {
                name: bad.to_string(),
                version: "1.0.0".into(),
                description: String::new(),
                author: "https://github.com/alice".into(),
                source: None,
                configs: vec!["ok.toml".into()],
                themes: vec![],
                defaults: None,
                plugins: vec![],
                bins: vec![],
                moved_to: None,
                deprecated: None,
                archived: false,
            };
            assert!(
                matches!(validate_manifest(&m), Err(ManifestError::InvalidName(_))),
                "expected InvalidName for {bad:?}"
            );
        }
    }

    #[test]
    fn rejects_traversal_and_absolute_config_paths() {
        for bad in [
            "../escape.toml",
            "sub/../../escape.toml",
            "/etc/passwd.toml",
            "/abs.toml",
            "./dot.toml",
            "a\\b.toml",
            "not_toml.txt",
            "",
        ] {
            let m = DittyManifest {
                name: "demo".into(),
                version: "1.0.0".into(),
                description: String::new(),
                author: "https://github.com/alice".into(),
                source: None,
                configs: vec![bad.to_string()],
                themes: vec![],
                defaults: None,
                plugins: vec![],
                bins: vec![],
                moved_to: None,
                deprecated: None,
                archived: false,
            };
            assert!(
                matches!(
                    validate_manifest(&m),
                    Err(ManifestError::InvalidConfigPath(_, _))
                ),
                "expected InvalidConfigPath for {bad:?}"
            );
        }
    }

    #[test]
    fn rejects_non_comb_and_colliding_bin_names() {
        for bad in [
            "ui",
            "comb",
            "comb-",
            "comb-UI",
            "comb-status",
            "comb-s",
            "comb-get",
            "comb-g",
            "comb-daemon",
            "comb-d",
            "comb-ditty",
            "comb-help",
            "comb-trust",
            "comb-let",
        ] {
            let m = DittyManifest {
                name: "demo".into(),
                version: "1.0.0".into(),
                description: String::new(),
                author: "https://github.com/alice".into(),
                source: Some("https://github.com/alice/demo".into()),
                configs: vec![],
                themes: vec![],
                defaults: None,
                plugins: vec![],
                bins: vec![BinSpec {
                    name: bad.to_string(),
                    targets: BTreeMap::from([(
                        "aarch64-apple-darwin".into(),
                        TargetAsset {
                            url: "https://github.com/alice/demo/releases/download/v1/bin".into(),
                            sha256: VALID_SHA.into(),
                        },
                    )]),
                }],
                moved_to: None,
                deprecated: None,
                archived: false,
            };
            assert!(
                matches!(
                    validate_manifest(&m),
                    Err(ManifestError::InvalidBinName(_, _))
                ),
                "expected InvalidBinName for {bad:?}"
            );
        }
    }

    #[test]
    fn rejects_missing_source_url_or_invalid_sha256_for_compiled_assets() {
        let missing_source = DittyManifest {
            name: "demo".into(),
            version: "1.0.0".into(),
            description: String::new(),
            author: "https://github.com/alice".into(),
            source: None,
            configs: vec![],
            themes: vec![],
            defaults: None,
            plugins: vec![PluginSpec {
                name: "demo".into(),
                targets: BTreeMap::from([(
                    "x86_64-unknown-linux-gnu".into(),
                    TargetAsset {
                        url: "https://github.com/alice/demo/releases/download/v1/libdemo.so".into(),
                        sha256: VALID_SHA.into(),
                    },
                )]),
            }],
            bins: vec![],
            moved_to: None,
            deprecated: None,
            archived: false,
        };
        assert_eq!(
            validate_manifest(&missing_source),
            Err(ManifestError::MissingSourceUrl)
        );

        let non_https_source = DittyManifest {
            source: Some("http://github.com/alice/demo".into()),
            ..missing_source.clone()
        };
        assert!(matches!(
            validate_manifest(&non_https_source),
            Err(ManifestError::InvalidHttpsUrl { .. })
        ));

        let bad_sha = DittyManifest {
            source: Some("https://github.com/alice/demo".into()),
            plugins: vec![PluginSpec {
                name: "demo".into(),
                targets: BTreeMap::from([(
                    "x86_64-unknown-linux-gnu".into(),
                    TargetAsset {
                        url: "https://github.com/alice/demo/releases/download/v1/libdemo.so".into(),
                        sha256: "not-a-valid-sha256".into(),
                    },
                )]),
            }],
            ..missing_source
        };
        assert!(matches!(
            validate_manifest(&bad_sha),
            Err(ManifestError::InvalidSha256 { .. })
        ));
    }

    #[test]
    fn official_auto_trust_is_strictly_pinned_and_rejects_spoofing() {
        let manifest = parse_manifest(&valid_official_ui_toml()).unwrap();

        // Default official cove + NavistAu + official release URL => auto-trusted.
        assert!(is_official_auto_trusted(
            &manifest,
            &ManifestOrigin::official_cove()
        ));

        // Non-main branch on OfficialCove => NOT auto-trusted and rejected.
        let wrong_branch = ManifestOrigin::OfficialCove {
            repo: DEFAULT_COVE_REPO.into(),
            branch: "dev".into(),
        };
        assert!(!is_official_auto_trusted(&manifest, &wrong_branch));
        assert!(matches!(
            validate_manifest_for_origin(&manifest, &wrong_branch),
            Err(ManifestError::SpoofedOfficialAuthor { .. })
        ));

        // Whitespace-padded official URL => rejected by validation and origin check.
        for padded in [
            " https://github.com/NavistAu",
            "https://github.com/NavistAu ",
            " https://github.com/navistau ",
        ] {
            let mut m = manifest.clone();
            m.author = padded.into();
            assert!(!is_official_auto_trusted(
                &m,
                &ManifestOrigin::official_cove()
            ));
            assert!(
                matches!(
                    validate_manifest_for_origin(&m, &ManifestOrigin::official_cove()),
                    Err(ManifestError::InvalidAuthor(_))
                ),
                "expected InvalidAuthor for {padded:?}"
            );
        }

        // Case-variant spoofing of official URL => rejected even in official cove.
        for wrong_case_url in ["https://github.com/navistau", "https://GITHUB.COM/NavistAu"] {
            let mut wrong_case = manifest.clone();
            wrong_case.author = wrong_case_url.into();
            assert!(!is_official_auto_trusted(
                &wrong_case,
                &ManifestOrigin::official_cove()
            ));
            assert!(matches!(
                validate_manifest_for_origin(&wrong_case, &ManifestOrigin::official_cove()),
                Err(ManifestError::SpoofedOfficialAuthor { .. })
            ));
        }

        // Any custom or overridden remote repo (even if pointing at NavistAu/beachcomber-cove) =>
        // disables auto-trust and rejects spoofed author = "https://github.com/NavistAu".
        for non_official in [
            ManifestOrigin::CustomRepo {
                repo: "evil/cove".into(),
                branch: Some("main".into()),
            },
            ManifestOrigin::CustomRepo {
                repo: DEFAULT_COVE_REPO.into(),
                branch: Some("main".into()),
            },
        ] {
            assert!(
                !is_official_auto_trusted(&manifest, &non_official),
                "must not auto-trust from {non_official:?}"
            );
            assert!(
                matches!(
                    validate_manifest_for_origin(&manifest, &non_official),
                    Err(ManifestError::SpoofedOfficialAuthor { .. })
                ),
                "must reject spoofed NavistAu from {non_official:?}"
            );
        }

        // Local path checkouts allow installing official manifests for local dev/testing,
        // but NEVER receive official auto-trust.
        let local_origin = ManifestOrigin::LocalPath {
            path: PathBuf::from("/tmp/beachcomber-cove/themes/monokai"),
        };
        assert!(!is_official_auto_trusted(&manifest, &local_origin));
        assert!(validate_manifest_for_origin(&manifest, &local_origin).is_ok());

        // Official cove + NavistAu, but release URL outside official prefix => rejected.
        let mut bad_url = manifest.clone();
        bad_url.bins[0]
            .targets
            .get_mut("aarch64-apple-darwin")
            .unwrap()
            .url = "https://github.com/evil/beachcomber/releases/download/v0.15.0/comb-ui".into();
        assert!(!is_official_auto_trusted(
            &bad_url,
            &ManifestOrigin::official_cove()
        ));
        assert!(matches!(
            validate_manifest_for_origin(&bad_url, &ManifestOrigin::official_cove()),
            Err(ManifestError::UnofficialReleaseUrl { .. })
        ));

        // Official cove + NavistAu with path traversal (literal or percent-encoded) => rejected.
        for evil_url in [
            "https://github.com/NavistAu/beachcomber/releases/download/../../evil/comb-ui",
            "https://github.com/NavistAu/beachcomber/releases/download/%2e%2e/evil/comb-ui",
        ] {
            let mut traversal_url = manifest.clone();
            traversal_url.bins[0]
                .targets
                .get_mut("aarch64-apple-darwin")
                .unwrap()
                .url = evil_url.into();
            assert!(!is_official_auto_trusted(
                &traversal_url,
                &ManifestOrigin::official_cove()
            ));
            assert!(matches!(
                validate_manifest_for_origin(&traversal_url, &ManifestOrigin::official_cove()),
                Err(ManifestError::UnofficialReleaseUrl { .. })
            ));
        }

        // Third-party author in official cove => valid, but NOT auto-trusted.
        let mut community = manifest;
        community.author = "https://github.com/community-dev".into();
        validate_manifest_for_origin(&community, &ManifestOrigin::official_cove())
            .expect("community author in cove is valid");
        assert!(!is_official_auto_trusted(
            &community,
            &ManifestOrigin::official_cove()
        ));
    }

    #[test]
    fn origin_repo_slugs_are_valid_ditty_id_segments() {
        assert_eq!(ManifestOrigin::official_cove().repo_slug(), "cove");
        assert_eq!(
            ManifestOrigin::LocalPath {
                path: PathBuf::from("/tmp/x")
            }
            .repo_slug(),
            "local"
        );
        let custom = ManifestOrigin::CustomRepo {
            repo: "Owner/My_Cove.git".into(),
            branch: None,
        };
        let slug = custom.repo_slug();
        assert_eq!(slug, "owner-my-cove");
        assert!(beachcomber::ditties::parse_id(&format!("{slug}/demo")).is_ok());

        for (repo, expected) in [
            ("cove", "custom-cove"),
            ("https://cove", "custom-cove"),
            ("COVE.git", "custom-cove"),
            ("local", "custom-local"),
        ] {
            let origin = ManifestOrigin::CustomRepo {
                repo: repo.into(),
                branch: None,
            };
            assert_eq!(origin.repo_slug(), expected, "repo={repo}");
        }
    }

    #[test]
    fn lifecycle_metadata_validates_redirect_stubs_and_rejects_bad_fields() {
        let stub = parse_manifest(
            r#"
name = "ui"
version = "0.15.0"
description = "Moved to comb/ui"
author = "https://github.com/NavistAu"
moved_to = "comb/ui"
"#,
        )
        .unwrap();
        validate_manifest_for_origin(&stub, &ManifestOrigin::official_cove()).unwrap();
        assert_eq!(stub.moved_to.as_deref(), Some("comb/ui"));

        let dep_arch = parse_manifest(
            r#"
name = "old"
version = "0.1.0"
author = "https://github.com/alice"
deprecated = "Use comb/new instead"
archived = true
"#,
        )
        .unwrap();
        validate_manifest(&dep_arch).unwrap();
        assert!(dep_arch.archived);
        assert_eq!(dep_arch.deprecated.as_deref(), Some("Use comb/new instead"));

        for bad in [
            "../escape",
            ".hidden/ui",
            "/comb/ui",
            "comb//ui",
            "comb/ui/",
            "a/b/c/d/e",
        ] {
            let mut m = stub.clone();
            m.moved_to = Some(bad.into());
            assert!(
                matches!(validate_manifest(&m), Err(ManifestError::InvalidMovedTo(_))),
                "expected InvalidMovedTo for {bad:?}"
            );
        }
        for bad_dep in ["", "   ", "bad\x1b[31m"] {
            let mut m = dep_arch.clone();
            m.deprecated = Some(bad_dep.into());
            assert!(
                matches!(
                    validate_manifest(&m),
                    Err(ManifestError::InvalidDeprecated(_))
                ),
                "expected InvalidDeprecated for {bad_dep:?}"
            );
        }
    }

    #[test]
    fn themes_manifest_validates_paths_extensions_duplicates_and_reserved_stems() {
        let valid = parse_manifest(
            r#"
name = "monokai"
version = "0.15.0"
description = "Classic Monokai dark palette"
author = "https://github.com/NavistAu"
themes = ["themes/monokai.toml", "themes/tokyo-night.tmTheme", "alt/nord.tmtheme"]
"#,
        )
        .unwrap();
        validate_manifest(&valid).unwrap();
        validate_manifest_for_origin(&valid, &ManifestOrigin::official_cove()).unwrap();
        assert_eq!(valid.themes.len(), 3);

        // Reject traversal, absolute paths, bad extensions, empty/hidden stems, reserved stems.
        for bad in [
            "",
            "../escape.toml",
            "themes/../../escape.toml",
            "/etc/monokai.toml",
            "./monokai.toml",
            "themes\\monokai.toml",
            "themes/monokai.yaml",
            "themes/.toml",
            "themes/.tmTheme",
            "themes/.hidden.toml",
            "themes/auto.toml",
            "themes/DARK.tmTheme",
            "themes/light.toml",
            "themes/ansi.toml",
            "themes/mono.tmtheme",
        ] {
            let mut m = valid.clone();
            m.themes = vec![bad.to_string()];
            assert!(
                matches!(
                    validate_manifest(&m),
                    Err(ManifestError::InvalidThemePath(_, _))
                ),
                "expected InvalidThemePath for {bad:?}"
            );
        }

        // Reject duplicate theme paths.
        let mut dup = valid;
        dup.themes = vec!["themes/monokai.toml".into(), "themes/monokai.toml".into()];
        assert!(matches!(
            validate_manifest(&dup),
            Err(ManifestError::DuplicateThemePath(_))
        ));
    }

    #[test]
    fn defaults_manifest_validates_relative_toml_path() {
        let valid = parse_manifest(
            r#"
name = "tail"
version = "0.1.0"
description = "Live log tailing"
author = "https://github.com/NavistAu"
defaults = "tail.toml"
"#,
        )
        .unwrap();
        validate_manifest(&valid).unwrap();
        validate_manifest_for_origin(&valid, &ManifestOrigin::official_cove()).unwrap();
        assert_eq!(valid.defaults.as_deref(), Some("tail.toml"));

        let nested = parse_manifest(
            r#"
name = "tail"
version = "0.1.0"
description = "Live log tailing"
author = "https://github.com/NavistAu"
defaults = "defaults/tail.toml"
"#,
        )
        .unwrap();
        validate_manifest(&nested).unwrap();

        for bad in [
            "",
            "../escape.toml",
            "sub/../../escape.toml",
            "/etc/tail.toml",
            "./tail.toml",
            "a\\b.toml",
            "tail.yaml",
            "tail/",
        ] {
            let mut m = valid.clone();
            m.defaults = Some(bad.to_string());
            assert!(
                matches!(
                    validate_manifest(&m),
                    Err(ManifestError::InvalidDefaultsPath(_, _))
                ),
                "expected InvalidDefaultsPath for {bad:?}"
            );
        }
    }

    #[test]
    fn official_comb_tail_manifest_validates_and_auto_trusts() {
        let text = format!(
            r#"
name = "tail"
version = "0.15.0"
description = "Chronological log and state-change tailer (CLI + TUI) for beachcomber"
author = "https://github.com/NavistAu"
source = "https://github.com/NavistAu/beachcomber"
defaults = "tail.toml"

[[bins]]
name = "comb-tail"
[bins.targets."aarch64-apple-darwin"]
url = "https://github.com/NavistAu/beachcomber/releases/download/v0.15.0/comb-tail-aarch64-apple-darwin"
sha256 = "{VALID_SHA}"
[bins.targets."x86_64-unknown-linux-gnu"]
url = "https://github.com/NavistAu/beachcomber/releases/download/v0.15.0/comb-tail-x86_64-unknown-linux-gnu"
sha256 = "{VALID_SHA}"
"#
        );
        let manifest = parse_manifest(&text).expect("valid comb/tail/ditty.toml");
        validate_manifest(&manifest).expect("manifest should validate");
        let origin = ManifestOrigin::official_cove();
        validate_manifest_for_origin(&manifest, &origin)
            .expect("official comb/tail manifest should validate for default cove");
        assert!(
            is_official_auto_trusted(&manifest, &origin),
            "official comb/tail manifest must qualify for official auto-trust"
        );
    }
}

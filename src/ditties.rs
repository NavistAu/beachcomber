//! User ditty registry (`~/.config/beachcomber/ditties.toml`) and installed
//! ditty config directory layout (`~/.config/beachcomber/ditties/<repo>/<path...>/*.toml`).
//!
//! Install order in `ditties.toml` determines precedence among ditties: later
//! entries override earlier ones (`defaults/ < ditties[0] < ditties[1] < ... <
//! config.toml < conf.d/ < .comb.toml`).

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

/// Filename of the user ditty registry beside `config.toml`.
pub const FILE_NAME: &str = "ditties.toml";

/// Subdirectory holding installed ditty config TOML files beside `config.toml`.
pub const DIR_NAME: &str = "ditties";

/// Subdirectory inside an installed ditty directory holding declarative theme files
/// (`<ditty-dir>/themes/*.{toml,tmTheme}`), kept separate from `<ditty-dir>/*.toml`
/// provider configs.
pub const THEMES_DIR_NAME: &str = "themes";

/// Subdirectory inside an installed ditty directory holding its declarative
/// defaults TOML file (`<ditty-dir>/defaults/*.toml`), kept separate from
/// `<ditty-dir>/*.toml` provider configs.
pub const DEFAULTS_DIR_NAME: &str = "defaults";

/// Default official/community ditty repository (`owner/repo`).
pub const DEFAULT_REPO: &str = "NavistAu/beachcomber-cove";

/// Local repo slug for [`DEFAULT_REPO`].
pub const DEFAULT_REPO_SLUG: &str = "cove";

/// Filename of the sibling author trust store under `~/.config/beachcomber/`.
pub const AUTHOR_TRUST_FILE_NAME: &str = "ditty-authors.json";

/// Schema version for `ditty-authors.json`.
pub const AUTHOR_TRUST_VERSION: u32 = 1;

/// One trusted author entry in `ditty-authors.json`, optionally scoped to a
/// specific repository and/or relative subpath prefix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedAuthor {
    /// Canonical HTTPS profile/org URL (e.g. `"https://github.com/alice"`).
    pub author: String,
    /// Optional repository scope (`None` = any repo for that author,
    /// `Some("owner/repo")` = pinned to that repo).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// Optional relative subpath scope (`None` = any subpath,
    /// `Some("themes")` or `Some("comb/ui")` = exact subpath or `<path>/...` prefix).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub approved_at: u64,
}

impl TrustedAuthor {
    /// Whether this trust entry covers a ditty by `author` in `repo` at `rel_path`.
    ///
    /// - `author` must match exactly.
    /// - When `self.repo` is `Some`, `repo` must match exactly.
    /// - When `self.path` is `Some(prefix)`, `rel_path` must equal `prefix` or start
    ///   with `<prefix>/` (preventing partial-segment false positives like `"comb"`
    ///   matching `"combo"`).
    pub fn matches(&self, author: &str, repo: &str, rel_path: &str) -> bool {
        if self.author != author {
            return false;
        }
        if let Some(ref scoped_repo) = self.repo
            && scoped_repo != repo
        {
            return false;
        }
        if let Some(ref scoped_path) = self.path {
            let prefix = scoped_path.trim_matches('/');
            if prefix.is_empty() {
                return false;
            }
            let rel = rel_path.trim_matches('/');
            let path_ok = rel == prefix
                || rel
                    .strip_prefix(prefix)
                    .is_some_and(|rest| rest.starts_with('/'));
            if !path_ok {
                return false;
            }
        }
        true
    }
}

/// On-disk schema for `ditty-authors.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthorTrustData {
    pub version: u32,
    #[serde(default)]
    pub authors: Vec<TrustedAuthor>,
}

impl Default for AuthorTrustData {
    fn default() -> Self {
        Self {
            version: AUTHOR_TRUST_VERSION,
            authors: Vec::new(),
        }
    }
}

/// Path to `ditty-authors.json` inside `config_dir`.
pub fn author_trust_path_for(config_dir: &Path) -> PathBuf {
    config_dir.join(AUTHOR_TRUST_FILE_NAME)
}

/// Default path to `ditty-authors.json` beside `config.toml`.
pub fn author_trust_path() -> PathBuf {
    let config_path = crate::config::Config::config_path();
    config_path
        .parent()
        .map(author_trust_path_for)
        .unwrap_or_else(|| PathBuf::from(AUTHOR_TRUST_FILE_NAME))
}

/// Load `ditty-authors.json` from `path`; a missing file returns an empty store.
/// Refuses files with a newer format version rather than overwriting them.
pub fn load_author_trust(path: &Path) -> Result<AuthorTrustData, String> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(AuthorTrustData::default());
        }
        Err(e) => return Err(format!("could not read {}: {e}", path.display())),
    };
    let data: AuthorTrustData =
        serde_json::from_slice(&bytes).map_err(|e| format!("invalid {}: {e}", path.display()))?;
    if data.version > AUTHOR_TRUST_VERSION {
        return Err(format!(
            "{}: format version {} is newer than supported version {AUTHOR_TRUST_VERSION}",
            path.display(),
            data.version
        ));
    }
    Ok(data)
}

/// Atomically persist `data` to `ditty-authors.json` with `0600` permissions on Unix.
pub fn save_author_trust(path: &Path, data: &AuthorTrustData) -> Result<(), String> {
    use std::io::Write;

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("could not create {}: {e}", parent.display()))?;
    }
    let bytes =
        serde_json::to_vec_pretty(data).map_err(|e| format!("could not serialize data: {e}"))?;
    let mut tmp_name = path.as_os_str().to_os_string();
    tmp_name.push(format!(".tmp.{}", std::process::id()));
    let tmp_path = PathBuf::from(tmp_name);
    let write_res = (|| -> std::io::Result<()> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp_path)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp_path, path)
    })();
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!("could not write {}: {e}", path.display()));
    }
    Ok(())
}

fn default_true() -> bool {
    true
}

/// Parsed `~/.config/beachcomber/ditties.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DittiesConfig {
    /// Optional community repository override (`"owner/repo"` or HTTPS URL).
    /// Setting this disables official `NavistAu` auto-trust.
    #[serde(default)]
    pub repo: Option<String>,
    /// Ordered list of installed ditties in install order. Later entries win
    /// over earlier ones on colliding Sources or template keys.
    #[serde(default, rename = "ditty")]
    pub ditties: Vec<InstalledDittyEntry>,
}

/// One `[[ditty]]` entry in `ditties.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstalledDittyEntry {
    /// Canonical identifier `"<repo-slug>/<name>"`.
    pub id: String,
    /// Whole-ditty toggle (default `true`). When `false`, none of this ditty's
    /// config files are loaded.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Optional per-provider / per-source toggles matching beachcomber's
    /// `[daemon.providers.<p>.sources.<s>] enabled = false` convention.
    #[serde(default)]
    pub daemon: DittyDaemonOverrides,
}

/// `[ditty.daemon]` overrides table inside a `[[ditty]]` entry.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DittyDaemonOverrides {
    #[serde(default)]
    pub providers: BTreeMap<String, DittyProviderToggle>,
}

/// `[ditty.daemon.providers.<p>]` toggle table inside a `[[ditty]]` entry.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DittyProviderToggle {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub sources: BTreeMap<String, DittySourceToggle>,
}

/// `[ditty.daemon.providers.<p>.sources.<s>]` toggle table inside a `[[ditty]]` entry.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DittySourceToggle {
    #[serde(default = "default_true")]
    pub enabled: bool,
}

/// Maximum number of slash-separated segments in a canonical ditty id
/// (`<repo-slug>/<path...>`, e.g. `cove/a/b/c/d`).
pub const MAX_ID_SEGMENTS: usize = 5;

/// Maximum number of slash-separated segments in a relative ditty path
/// inside a repository (e.g. `comb/ui`, `contrib/comb`, `a/b/c/d`).
pub const MAX_REL_PATH_SEGMENTS: usize = MAX_ID_SEGMENTS - 1;

fn valid_slug_segment(seg: &str) -> bool {
    let mut chars = seg.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Whether `path` is a safe relative ditty subpath (`1..=4` valid slug segments,
/// no empty segments, no `.`/`..`, no hidden `.` segments, no leading/trailing `/`).
pub fn is_valid_rel_path(path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    let mut count = 0usize;
    for seg in path.split('/') {
        count += 1;
        if count > MAX_REL_PATH_SEGMENTS || !valid_slug_segment(seg) {
            return false;
        }
    }
    count >= 1
}

/// Validate and split a canonical ditty id `"<repo-slug>/<path...>"`.
pub fn parse_id(id: &str) -> Result<(&str, &str), String> {
    let (repo, rel_path) = id
        .split_once('/')
        .ok_or_else(|| format!("invalid ditty id '{id}': expected '<repo>/<path>'"))?;
    if !valid_slug_segment(repo) || !is_valid_rel_path(rel_path) {
        return Err(format!(
            "invalid ditty id '{id}': expected 2 to {MAX_ID_SEGMENTS} segments starting with an \
             ASCII letter or digit and containing only ASCII letters, digits, '-' or '_'"
        ));
    }
    Ok((repo, rel_path))
}

/// Whether `target` (either a leaf `"<name>"` or full `"<repo>/<path...>"`) selects `id`.
pub fn matches_target(id: &str, target: &str) -> bool {
    if target.contains('/') {
        id == target
    } else {
        id.rsplit_once('/').is_some_and(|(_, leaf)| leaf == target)
    }
}

/// Parse and validate `ditties.toml` text.
pub fn parse(text: &str) -> Result<DittiesConfig, String> {
    let cfg: DittiesConfig = toml::from_str(text).map_err(|e| e.to_string())?;
    if let Some(repo) = &cfg.repo
        && repo.trim().is_empty()
    {
        return Err("repo must not be empty".to_string());
    }
    let mut seen = BTreeSet::new();
    for entry in &cfg.ditties {
        parse_id(&entry.id)?;
        if !seen.insert(&entry.id) {
            return Err(format!("duplicate ditty id '{}' in ditties.toml", entry.id));
        }
    }
    Ok(cfg)
}

/// Load `ditties.toml` from `path`. A missing file returns an empty config.
pub fn load(path: &Path) -> Result<DittiesConfig, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(DittiesConfig::default()),
        Err(e) => return Err(format!("could not read {}: {e}", path.display())),
    };
    parse(&text)
}

/// Path to `ditties.toml` beside `config_path`.
pub fn ditties_config_path_for(config_path: &Path) -> PathBuf {
    config_path
        .parent()
        .map(|p| p.join(FILE_NAME))
        .unwrap_or_else(|| PathBuf::from(FILE_NAME))
}

/// Path to the `ditties/` directory beside `config_path`.
pub fn ditties_dir_for(config_path: &Path) -> PathBuf {
    config_path
        .parent()
        .map(|p| p.join(DIR_NAME))
        .unwrap_or_else(|| PathBuf::from(DIR_NAME))
}

/// Directory holding config files for `id` (`<config-dir>/ditties/<repo>/<path...>`).
pub fn ditty_dir_for(config_path: &Path, id: &str) -> Option<PathBuf> {
    let (repo, rel_path) = parse_id(id).ok()?;
    let mut out = ditties_dir_for(config_path).join(repo);
    for seg in rel_path.split('/') {
        out.push(seg);
    }
    Some(out)
}

/// Sorted `*.toml` config files belonging to `entry`.
pub fn ditty_files_for(config_path: &Path, entry: &InstalledDittyEntry) -> Vec<PathBuf> {
    let Some(dir) = ditty_dir_for(config_path, &entry.id) else {
        return Vec::new();
    };
    crate::config::Config::conf_d_files(&dir)
}

/// Directory holding declarative theme files for `id` (`<ditty-dir>/themes`).
pub fn ditty_themes_dir_for(config_path: &Path, id: &str) -> Option<PathBuf> {
    ditty_dir_for(config_path, id).map(|d| d.join(THEMES_DIR_NAME))
}

/// Directory holding declarative defaults for `id` (`<ditty-dir>/defaults`).
pub fn ditty_defaults_dir_for(config_path: &Path, id: &str) -> Option<PathBuf> {
    ditty_dir_for(config_path, id).map(|d| d.join(DEFAULTS_DIR_NAME))
}

/// Declarative defaults TOML file inside `<ditty-dir>/defaults/` when
/// `entry.enabled` is `true`. Returns `None` if disabled or absent.
pub fn ditty_defaults_file_for(config_path: &Path, entry: &InstalledDittyEntry) -> Option<PathBuf> {
    if !entry.enabled {
        return None;
    }
    let dir = ditty_defaults_dir_for(config_path, &entry.id)?;
    crate::config::Config::conf_d_files(&dir).into_iter().next()
}

fn is_theme_file_name(name: &str) -> bool {
    if name.starts_with('.') {
        return false;
    }
    let Some(ext) = Path::new(name).extension().and_then(|e| e.to_str()) else {
        return false;
    };
    ext.eq_ignore_ascii_case("toml") || ext.eq_ignore_ascii_case("tmtheme")
}

/// Sorted `*.toml` and `*.tmTheme` files inside `<ditty-dir>/themes/` when
/// `entry.enabled` is `true`. Returns an empty list if disabled or absent.
pub fn ditty_theme_files_for(config_path: &Path, entry: &InstalledDittyEntry) -> Vec<PathBuf> {
    if !entry.enabled {
        return Vec::new();
    }
    let Some(dir) = ditty_themes_dir_for(config_path, &entry.id) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if is_theme_file_name(&name) {
            files.push(path);
        }
    }
    files.sort();
    files
}

fn walk_ditty_dirs(dir: &Path, depth: usize, out: &mut Vec<(usize, PathBuf)>) {
    if depth >= MAX_ID_SEGMENTS {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !valid_slug_segment(name_str) {
            continue;
        }
        let next_depth = depth + 1;
        // `<ditty-dir>/themes` and `<ditty-dir>/defaults` (depth >= 3, i.e. under
        // `<repo>/<ditty...>/{themes,defaults}`) hold declarative data files,
        // never daemon provider configs.
        if next_depth >= 3 && (name_str == THEMES_DIR_NAME || name_str == DEFAULTS_DIR_NAME) {
            continue;
        }
        let path = entry.path();
        out.push((next_depth, path.clone()));
        walk_ditty_dirs(&path, next_depth, out);
    }
}

/// All safe subdirectories under `<config-dir>/ditties/` up to [`MAX_ID_SEGMENTS`].
pub fn all_ditty_subdirs(config_path: &Path) -> Vec<PathBuf> {
    let root = ditties_dir_for(config_path);
    let mut dirs = Vec::new();
    walk_ditty_dirs(&root, 0, &mut dirs);
    let mut paths: Vec<PathBuf> = dirs.into_iter().map(|(_, p)| p).collect();
    paths.sort();
    paths
}

/// All `<ditty-dir>/themes` directories under `<config-dir>/ditties/` for watching.
pub fn all_ditty_theme_dirs(config_path: &Path) -> Vec<PathBuf> {
    let mut found = BTreeSet::new();
    // 1. Registered ditties from ditties.toml (covers full MAX_ID_SEGMENTS depth).
    if let Ok(cfg) = load(&ditties_config_path_for(config_path)) {
        for entry in &cfg.ditties {
            if let Some(themes_dir) = ditty_themes_dir_for(config_path, &entry.id)
                && themes_dir.is_dir()
            {
                found.insert(themes_dir);
            }
        }
    }
    // 2. Any `<ditty-dir>/themes` directory present under safe ditty subdirs.
    for dir in all_ditty_subdirs(config_path) {
        let themes_dir = dir.join(THEMES_DIR_NAME);
        if themes_dir.is_dir() {
            // Only treat as a ditty's themes dir if `dir` is at depth >= 2 (`<repo>/<ditty...>`).
            if let Ok(rel) = dir.strip_prefix(ditties_dir_for(config_path))
                && rel.components().count() >= 2
            {
                found.insert(themes_dir);
            }
        }
    }
    found.into_iter().collect()
}

/// All `<ditty-dir>/defaults` directories under `<config-dir>/ditties/` for watching.
pub fn all_ditty_defaults_dirs(config_path: &Path) -> Vec<PathBuf> {
    let mut found = BTreeSet::new();
    if let Ok(cfg) = load(&ditties_config_path_for(config_path)) {
        for entry in &cfg.ditties {
            if let Some(defaults_dir) = ditty_defaults_dir_for(config_path, &entry.id)
                && defaults_dir.is_dir()
            {
                found.insert(defaults_dir);
            }
        }
    }
    for dir in all_ditty_subdirs(config_path) {
        let defaults_dir = dir.join(DEFAULTS_DIR_NAME);
        if defaults_dir.is_dir()
            && let Ok(rel) = dir.strip_prefix(ditties_dir_for(config_path))
            && rel.components().count() >= 2
        {
            found.insert(defaults_dir);
        }
    }
    found.into_iter().collect()
}

/// All `*.toml` files under `<config-dir>/ditties/<repo>/<path...>/*.toml`
/// (depth `2..=MAX_ID_SEGMENTS`), excluding `<ditty-dir>/themes/*.toml`.
pub fn all_ditty_toml_files(config_path: &Path) -> Vec<PathBuf> {
    let root = ditties_dir_for(config_path);
    let mut dirs = Vec::new();
    walk_ditty_dirs(&root, 0, &mut dirs);
    let mut files = Vec::new();
    for (depth, dir_path) in dirs {
        if depth >= 2 {
            files.extend(crate::config::Config::conf_d_files(&dir_path));
        }
    }
    files.sort();
    files
}

/// Extract canonical ditty id `"<repo>/<path...>"` if `file` lies at
/// `<config-dir>/ditties/<repo>/<path...>/<file>.toml` (depth `2..=MAX_ID_SEGMENTS`),
/// excluding files inside `<ditty-dir>/themes/`.
pub fn ditty_id_of_path(config_path: &Path, file: &Path) -> Option<String> {
    let rel = file.strip_prefix(ditties_dir_for(config_path)).ok()?;
    let mut parts = Vec::new();
    for comp in rel.components() {
        let Component::Normal(seg) = comp else {
            return None;
        };
        parts.push(seg.to_str()?);
    }
    if parts.len() < 3 || parts.len() > MAX_ID_SEGMENTS + 1 {
        return None;
    }
    if parts.len() >= 4
        && (parts[parts.len() - 2] == THEMES_DIR_NAME
            || parts[parts.len() - 2] == DEFAULTS_DIR_NAME)
    {
        return None;
    }
    let id = parts[..parts.len() - 1].join("/");
    parse_id(&id).ok()?;
    Some(id)
}

impl InstalledDittyEntry {
    /// Split `id` into `(repo, rel_path)`.
    pub fn split_id(&self) -> Option<(&str, &str)> {
        parse_id(&self.id).ok()
    }

    /// Repo slug half of `id`.
    pub fn repo(&self) -> Option<&str> {
        self.split_id().map(|(r, _)| r)
    }

    /// Relative ditty path inside the repo (after `<repo>/`).
    pub fn rel_path(&self) -> Option<&str> {
        self.split_id().map(|(_, rel)| rel)
    }

    /// Leaf ditty name (final segment of `id`).
    pub fn name(&self) -> Option<&str> {
        self.rel_path().map(|r| r.rsplit('/').next().unwrap_or(r))
    }

    /// Whether `provider` is enabled for this ditty.
    pub fn is_provider_enabled(&self, provider: &str) -> bool {
        self.enabled
            && self
                .daemon
                .providers
                .get(provider)
                .is_none_or(|p| p.enabled)
    }

    /// Whether `provider`'s `source` is enabled for this ditty.
    pub fn is_source_enabled(&self, provider: &str, source: &str) -> bool {
        self.is_provider_enabled(provider)
            && self
                .daemon
                .providers
                .get(provider)
                .and_then(|p| p.sources.get(source))
                .is_none_or(|s| s.enabled)
    }

    /// Remove disabled providers and sources from a single parsed TOML layer
    /// of this ditty so they neither load nor shadow lower-precedence ditties.
    pub fn apply_toggles(&self, layer: &mut toml::Value) {
        if !self.enabled {
            *layer = toml::Value::Table(toml::Table::new());
            return;
        }
        for (provider, p_toggle) in &self.daemon.providers {
            if !p_toggle.enabled {
                remove_provider(layer, "daemon", provider);
                remove_provider(layer, "client", provider);
                continue;
            }
            for (source, s_toggle) in &p_toggle.sources {
                if !s_toggle.enabled {
                    remove_source(layer, provider, source);
                }
            }
        }
    }
}

fn remove_provider(layer: &mut toml::Value, root: &str, provider: &str) {
    let Some(top) = layer.as_table_mut() else {
        return;
    };
    let Some(section) = top.get_mut(root).and_then(toml::Value::as_table_mut) else {
        return;
    };
    let Some(providers) = section
        .get_mut("providers")
        .and_then(toml::Value::as_table_mut)
    else {
        return;
    };
    providers.remove(provider);
    if providers.is_empty() {
        section.remove("providers");
    }
    if section.is_empty() {
        top.remove(root);
    }
}

fn remove_source(layer: &mut toml::Value, provider: &str, source: &str) {
    let Some(top) = layer.as_table_mut() else {
        return;
    };
    let Some(daemon) = top.get_mut("daemon").and_then(toml::Value::as_table_mut) else {
        return;
    };
    let Some(providers) = daemon
        .get_mut("providers")
        .and_then(toml::Value::as_table_mut)
    else {
        return;
    };
    let Some(prov) = providers
        .get_mut(provider)
        .and_then(toml::Value::as_table_mut)
    else {
        return;
    };
    let Some(sources) = prov.get_mut("sources").and_then(toml::Value::as_table_mut) else {
        return;
    };
    sources.remove(source);
    if sources.is_empty() {
        prov.remove("sources");
    }
    if prov.is_empty() {
        providers.remove(provider);
    }
    if providers.is_empty() {
        daemon.remove("providers");
    }
    if daemon.is_empty() {
        top.remove("daemon");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_repo_entries_and_toggles() {
        let cfg = parse(
            r#"
repo = "owner/my-cove"

[[ditty]]
id = "cove/github"

[ditty.daemon.providers.github.sources.prs]
enabled = false

[[ditty]]
id = "owner-my-cove/spotify"
enabled = false

[[ditty]]
id = "local/demo"

[ditty.daemon.providers.demo]
enabled = false
"#,
        )
        .expect("valid ditties.toml");

        assert_eq!(cfg.repo.as_deref(), Some("owner/my-cove"));
        assert_eq!(cfg.ditties.len(), 3);

        let gh = &cfg.ditties[0];
        assert!(gh.enabled);
        assert!(gh.is_provider_enabled("github"));
        assert!(!gh.is_source_enabled("github", "prs"));
        assert!(gh.is_source_enabled("github", "issues"));

        let sp = &cfg.ditties[1];
        assert!(!sp.enabled);
        assert!(!sp.is_provider_enabled("spotify"));

        let demo = &cfg.ditties[2];
        assert!(demo.enabled);
        assert!(!demo.is_provider_enabled("demo"));
        assert!(!demo.is_source_enabled("demo", "any"));
    }

    #[test]
    fn rejects_bad_ids_duplicates_and_unknown_fields() {
        for bad in [
            "[[ditty]]\nid = \"no-slash\"\n",
            "[[ditty]]\nid = \"../escape\"\n",
            "[[ditty]]\nid = \"cove/../escape\"\n",
            "[[ditty]]\nid = \"cove/.hidden/ui\"\n",
            "[[ditty]]\nid = \"cove//ui\"\n",
            "[[ditty]]\nid = \"a/b/c/d/e/f\"\n",
            "[[ditty]]\nid = \"/name\"\n",
            "[[ditty]]\nid = \"repo/\"\n",
            "[[ditty]]\nid = \"cove/a\"\n[[ditty]]\nid = \"cove/a\"\n",
            "repo = \"\"\n",
            "unknown_key = 1\n",
            "[[ditty]]\nid = \"cove/a\"\nenable = false\n",
        ] {
            assert!(parse(bad).is_err(), "expected error for:\n{bad}");
        }
    }

    #[test]
    fn supports_multi_segment_subpaths_and_leaf_matching() {
        let cfg = parse(
            r#"
[[ditty]]
id = "cove/comb/ui"

[[ditty]]
id = "cove/comb/showcase"

[[ditty]]
id = "owner-tool/contrib/comb"

[[ditty]]
id = "cove/a/b/c/d"
"#,
        )
        .expect("multi-segment ids should parse");

        assert_eq!(cfg.ditties[0].repo(), Some("cove"));
        assert_eq!(cfg.ditties[0].rel_path(), Some("comb/ui"));
        assert_eq!(cfg.ditties[0].name(), Some("ui"));
        assert!(matches_target("cove/comb/ui", "ui"));
        assert!(matches_target("cove/comb/ui", "cove/comb/ui"));
        assert!(!matches_target("cove/comb/ui", "other/comb/ui"));
        assert!(!matches_target("cove/comb/ui", "comb"));
        assert!(matches_target("owner-tool/contrib/comb", "comb"));
        assert!(matches_target(
            "owner-tool/contrib/comb",
            "owner-tool/contrib/comb"
        ));
    }

    #[test]
    fn apply_toggles_strips_disabled_provider_and_source() {
        let cfg = parse(
            r#"
[[ditty]]
id = "cove/demo"

[ditty.daemon.providers.muted]
enabled = false

[ditty.daemon.providers.mixed.sources.off]
enabled = false
"#,
        )
        .unwrap();
        let mut layer: toml::Value = toml::from_str(
            r#"
[daemon.providers.muted.sources.s]
data = "1"
result.v = "1"

[client.providers.muted.template]
t = "1"

[daemon.providers.mixed.sources.off]
data = "1"
result.a = "1"

[daemon.providers.mixed.sources.on]
data = "2"
result.b = "2"
"#,
        )
        .unwrap();

        cfg.ditties[0].apply_toggles(&mut layer);
        assert!(layer["daemon"]["providers"].get("muted").is_none());
        assert!(layer.get("client").is_none());
        assert!(
            layer["daemon"]["providers"]["mixed"]["sources"]
                .get("off")
                .is_none()
        );
        assert!(
            layer["daemon"]["providers"]["mixed"]["sources"]
                .get("on")
                .is_some()
        );
    }

    #[test]
    fn ditty_id_of_path_matches_safe_subpaths_up_to_max_depth() {
        let cfg = Path::new("/xdg/beachcomber/config.toml");
        assert_eq!(
            ditty_id_of_path(cfg, Path::new("/xdg/beachcomber/ditties/cove/gh/gh.toml")),
            Some("cove/gh".into())
        );
        assert_eq!(
            ditty_id_of_path(
                cfg,
                Path::new("/xdg/beachcomber/ditties/cove/comb/ui/ui.toml")
            ),
            Some("cove/comb/ui".into())
        );
        assert_eq!(
            ditty_id_of_path(
                cfg,
                Path::new("/xdg/beachcomber/ditties/cove/a/b/c/d/x.toml")
            ),
            Some("cove/a/b/c/d".into())
        );
        assert_eq!(
            ditty_id_of_path(cfg, Path::new("/xdg/beachcomber/ditties/cove/gh.toml")),
            None
        );
        assert_eq!(
            ditty_id_of_path(cfg, Path::new("/xdg/beachcomber/conf.d/10.toml")),
            None
        );
        assert_eq!(
            ditty_id_of_path(
                cfg,
                Path::new("/xdg/beachcomber/ditties/cove/.hidden/ui/x.toml")
            ),
            None
        );
        assert_eq!(
            ditty_id_of_path(
                cfg,
                Path::new("/xdg/beachcomber/ditties/cove/a/b/c/d/e/x.toml")
            ),
            None
        );
        assert_eq!(
            ditty_id_of_path(
                cfg,
                Path::new("/xdg/beachcomber/ditties/cove/monokai/themes/monokai.toml")
            ),
            None
        );
        assert_eq!(
            ditty_id_of_path(
                cfg,
                Path::new("/xdg/beachcomber/ditties/cove/themes/monokai/themes/monokai.toml")
            ),
            None
        );
    }

    #[test]
    fn theme_discovery_and_all_ditty_toml_files_isolation() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg_path = tmp.path().join("config.toml");
        std::fs::write(&cfg_path, "").unwrap();

        // 1. Nested theme ditty: cove/themes/monokai
        let nested_dir = tmp.path().join("ditties/cove/themes/monokai");
        let nested_themes = nested_dir.join("themes");
        std::fs::create_dir_all(&nested_themes).unwrap();
        let monokai_toml = nested_themes.join("monokai.toml");
        let extra_tmtheme = nested_themes.join("extra.tmTheme");
        std::fs::write(&monokai_toml, "[meta]\nname = \"monokai\"\n").unwrap();
        std::fs::write(&extra_tmtheme, "<plist/>").unwrap();
        std::fs::write(nested_themes.join(".hidden.toml"), "").unwrap();
        std::fs::write(nested_themes.join("README.md"), "").unwrap();

        // 2. Flat mixed ditty: cove/mixed (has both provider config and a theme)
        let flat_dir = tmp.path().join("ditties/cove/mixed");
        let flat_themes = flat_dir.join("themes");
        std::fs::create_dir_all(&flat_themes).unwrap();
        let flat_cfg = flat_dir.join("mixed.toml");
        let flat_theme = flat_themes.join("nord.toml");
        std::fs::write(&flat_cfg, "[daemon]\n").unwrap();
        std::fs::write(&flat_theme, "[meta]\nname = \"nord\"\n").unwrap();

        // Write ditties.toml registering both.
        std::fs::write(
            tmp.path().join("ditties.toml"),
            r#"
[[ditty]]
id = "cove/themes/monokai"

[[ditty]]
id = "cove/mixed"
"#,
        )
        .unwrap();

        // CRITICAL: all_ditty_toml_files must NEVER return <ditty-dir>/themes/*.toml!
        let toml_files = all_ditty_toml_files(&cfg_path);
        assert_eq!(toml_files, vec![flat_cfg]);
        assert!(!toml_files.contains(&monokai_toml));
        assert!(!toml_files.contains(&flat_theme));

        // ditty_theme_files_for returns sorted .toml + .tmTheme files when enabled.
        let parsed = load(&ditties_config_path_for(&cfg_path)).unwrap();
        assert_eq!(
            ditty_theme_files_for(&cfg_path, &parsed.ditties[0]),
            vec![extra_tmtheme, monokai_toml]
        );
        assert_eq!(
            ditty_theme_files_for(&cfg_path, &parsed.ditties[1]),
            vec![flat_theme]
        );

        // Disabled ditty returns no theme files.
        let mut disabled = parsed.ditties[0].clone();
        disabled.enabled = false;
        assert!(ditty_theme_files_for(&cfg_path, &disabled).is_empty());

        // all_ditty_theme_dirs returns <ditty-dir>/themes dirs (never topic dir cove/themes).
        let theme_dirs = all_ditty_theme_dirs(&cfg_path);
        assert_eq!(theme_dirs, vec![flat_themes, nested_themes]);
    }

    #[test]
    fn trusted_author_matches_global_repo_and_path_scopes() {
        let global = TrustedAuthor {
            author: "https://github.com/alice".into(),
            repo: None,
            path: None,
            approved_at: 1,
        };
        assert!(global.matches("https://github.com/alice", DEFAULT_REPO, "comb/ui"));
        assert!(global.matches("https://github.com/alice", "alice/other", "themes/nord"));
        assert!(!global.matches("https://github.com/Alice", DEFAULT_REPO, "comb/ui"));
        assert!(!global.matches("https://github.com/bob", DEFAULT_REPO, "comb/ui"));

        let repo_scoped = TrustedAuthor {
            author: "https://github.com/alice".into(),
            repo: Some(DEFAULT_REPO.into()),
            path: None,
            approved_at: 2,
        };
        assert!(repo_scoped.matches("https://github.com/alice", DEFAULT_REPO, "themes/monokai"));
        assert!(!repo_scoped.matches("https://github.com/alice", "evil/cove", "themes/monokai"));

        let path_scoped = TrustedAuthor {
            author: "https://github.com/alice".into(),
            repo: None,
            path: Some("comb".into()),
            approved_at: 3,
        };
        assert!(path_scoped.matches("https://github.com/alice", DEFAULT_REPO, "comb"));
        assert!(path_scoped.matches("https://github.com/alice", DEFAULT_REPO, "comb/ui"));
        assert!(path_scoped.matches("https://github.com/alice", "any/repo", "comb/ui/extra"));
        // Partial-segment false positives must NOT match.
        assert!(!path_scoped.matches("https://github.com/alice", DEFAULT_REPO, "combo"));
        assert!(!path_scoped.matches("https://github.com/alice", DEFAULT_REPO, "combo/ui"));
        assert!(!path_scoped.matches("https://github.com/alice", DEFAULT_REPO, "other/comb"));

        let multi_seg_path = TrustedAuthor {
            author: "https://github.com/alice".into(),
            repo: Some("alice/cove".into()),
            path: Some("comb/ui".into()),
            approved_at: 4,
        };
        assert!(multi_seg_path.matches("https://github.com/alice", "alice/cove", "comb/ui"));
        assert!(multi_seg_path.matches("https://github.com/alice", "alice/cove", "comb/ui/sub"));
        assert!(!multi_seg_path.matches("https://github.com/alice", "alice/cove", "comb/ui2"));
        assert!(!multi_seg_path.matches("https://github.com/alice", "alice/cove", "comb"));
        assert!(!multi_seg_path.matches("https://github.com/alice", "other/cove", "comb/ui"));

        // Empty path scope defensively matches nothing.
        let empty_path = TrustedAuthor {
            author: "https://github.com/alice".into(),
            repo: None,
            path: Some("".into()),
            approved_at: 5,
        };
        assert!(!empty_path.matches("https://github.com/alice", DEFAULT_REPO, "comb/ui"));
    }

    #[test]
    fn trusted_author_json_is_backward_compatible_and_omits_none_fields() {
        // Legacy format with repo present and no path field.
        let legacy = r#"{"version":1,"authors":[{"author":"https://github.com/alice","repo":"NavistAu/beachcomber-cove","approved_at":42}]}"#;
        let parsed: AuthorTrustData = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.authors.len(), 1);
        assert_eq!(
            parsed.authors[0],
            TrustedAuthor {
                author: "https://github.com/alice".into(),
                repo: Some(DEFAULT_REPO.into()),
                path: None,
                approved_at: 42,
            }
        );

        // New format with global author omits repo and path when serialized.
        let global = TrustedAuthor {
            author: "https://github.com/alice".into(),
            repo: None,
            path: None,
            approved_at: 100,
        };
        let v: serde_json::Value = serde_json::to_value(&global).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"author": "https://github.com/alice", "approved_at": 100})
        );
    }
}

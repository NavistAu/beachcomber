//! User ditty registry (`~/.config/beachcomber/ditties.toml`) and installed
//! ditty config directory layout (`~/.config/beachcomber/ditties/<repo>/<name>/*.toml`).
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

/// Default official/community ditty repository (`owner/repo`).
pub const DEFAULT_REPO: &str = "NavistAu/beachcomber-cove";

/// Local repo slug for [`DEFAULT_REPO`].
pub const DEFAULT_REPO_SLUG: &str = "cove";

/// Filename of the sibling author trust store under `~/.config/beachcomber/`.
pub const AUTHOR_TRUST_FILE_NAME: &str = "ditty-authors.json";

/// Schema version for `ditty-authors.json`.
pub const AUTHOR_TRUST_VERSION: u32 = 1;

/// One trusted `(author, repo)` entry in `ditty-authors.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedAuthor {
    pub author: String,
    pub repo: String,
    pub approved_at: u64,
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

fn valid_slug_segment(seg: &str) -> bool {
    let mut chars = seg.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Validate and split a canonical ditty id `"<repo-slug>/<name>"`.
pub fn parse_id(id: &str) -> Result<(&str, &str), String> {
    let (repo, name) = id
        .split_once('/')
        .ok_or_else(|| format!("invalid ditty id '{id}': expected '<repo>/<name>'"))?;
    if name.contains('/') || !valid_slug_segment(repo) || !valid_slug_segment(name) {
        return Err(format!(
            "invalid ditty id '{id}': '<repo>' and '<name>' must start with an ASCII letter or \
             digit and contain only ASCII letters, digits, '-' or '_'"
        ));
    }
    Ok((repo, name))
}

/// Whether `target` (either `"<name>"` or `"<repo>/<name>"`) selects `id`.
pub fn matches_target(id: &str, target: &str) -> bool {
    if target.contains('/') {
        id == target
    } else {
        id.split_once('/').is_some_and(|(_, name)| name == target)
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

/// Directory holding config files for `id` (`<config-dir>/ditties/<repo>/<name>`).
pub fn ditty_dir_for(config_path: &Path, id: &str) -> Option<PathBuf> {
    let (repo, name) = parse_id(id).ok()?;
    Some(ditties_dir_for(config_path).join(repo).join(name))
}

/// Sorted `*.toml` config files belonging to `entry`.
pub fn ditty_files_for(config_path: &Path, entry: &InstalledDittyEntry) -> Vec<PathBuf> {
    let Some(dir) = ditty_dir_for(config_path, &entry.id) else {
        return Vec::new();
    };
    crate::config::Config::conf_d_files(&dir)
}

/// All `*.toml` files directly under `<config-dir>/ditties/<repo>/<name>/`.
pub fn all_ditty_toml_files(config_path: &Path) -> Vec<PathBuf> {
    let root = ditties_dir_for(config_path);
    let Ok(repos) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for repo in repos.flatten() {
        let repo_path = repo.path();
        if !repo_path.is_dir() {
            continue;
        }
        let Ok(names) = std::fs::read_dir(repo_path) else {
            continue;
        };
        for name in names.flatten() {
            let name_path = name.path();
            if !name_path.is_dir() {
                continue;
            }
            files.extend(crate::config::Config::conf_d_files(&name_path));
        }
    }
    files.sort();
    files
}

/// Extract canonical ditty id `"<repo>/<name>"` if `file` lies at
/// `<config-dir>/ditties/<repo>/<name>/<file>.toml`.
pub fn ditty_id_of_path(config_path: &Path, file: &Path) -> Option<String> {
    let rel = file.strip_prefix(ditties_dir_for(config_path)).ok()?;
    let mut parts = rel.components();
    let (Some(Component::Normal(repo)), Some(Component::Normal(name)), Some(Component::Normal(_))) =
        (parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    if parts.next().is_some() {
        return None;
    }
    let id = format!("{}/{}", repo.to_str()?, name.to_str()?);
    parse_id(&id).ok()?;
    Some(id)
}

impl InstalledDittyEntry {
    /// Split `id` into `(repo, name)`.
    pub fn split_id(&self) -> Option<(&str, &str)> {
        parse_id(&self.id).ok()
    }

    /// Repo slug half of `id`.
    pub fn repo(&self) -> Option<&str> {
        self.split_id().map(|(r, _)| r)
    }

    /// Flat ditty name half of `id`.
    pub fn name(&self) -> Option<&str> {
        self.split_id().map(|(_, n)| n)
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
            "[[ditty]]\nid = \"a/b/c\"\n",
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
    fn ditty_id_of_path_only_matches_depth_two_under_ditties() {
        let cfg = Path::new("/xdg/beachcomber/config.toml");
        assert_eq!(
            ditty_id_of_path(cfg, Path::new("/xdg/beachcomber/ditties/cove/gh/gh.toml")),
            Some("cove/gh".into())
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
                Path::new("/xdg/beachcomber/ditties/cove/gh/sub/x.toml")
            ),
            None
        );
    }
}

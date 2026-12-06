//! Scoped secrets resolution (`[daemon.secrets]`) for `_.secret(name)`.
//!
//! Comb does not act as a secrets vault: it enforces per-provider/per-source
//! scoping, in-memory-only caching, output-leak refusal, and log/error
//! redaction, while delegating secret lookup to pluggable [`SecretBackend`]s:
//! - [`EnvSecretBackend`]: prescriptive `<PREFIX><PROVIDER>[_<SOURCE>]_<NAME>`
//!   harvested from the daemon's environment at startup and immediately
//!   scrubbed via `std::env::remove_var` so normal `env.*` lookups and
//!   `_.exec()` children never see them.
//! - [`FileSecretBackend`]: `0600`-enforced `KEY=VALUE` file, reloadable.
//! - [`ShuhiSecretBackend`]: delegates vault/trust/Inkan handling to `shuhi`.
//! - [`CmdSecretBackend`]: generic command escape hatch.

use aho_corasick::AhoCorasick;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

/// The calling `(provider, source)` scope of a `_.secret(name)` lookup.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SecretScope {
    pub provider: String,
    pub source: Option<String>,
}

impl SecretScope {
    pub fn new(provider: impl Into<String>, source: Option<impl Into<String>>) -> Self {
        Self {
            provider: provider.into(),
            source: source.map(Into::into),
        }
    }

    /// Parse a `"provider.source"` or `"provider"` origin label into a scope.
    pub fn from_origin(origin: &str) -> Self {
        match origin.split_once('.') {
            Some((p, s)) if !s.is_empty() => Self::new(p, Some(s)),
            Some((p, _)) => Self::new(p, None::<String>),
            None => Self::new(origin, None::<String>),
        }
    }
}

/// Normalize an identifier (provider, source, or secret name) for prescriptive
/// env/file keys: uppercase ASCII, `-` and `.` mapped to `_`.
pub fn normalize_ident(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '-' | '.' => '_',
            other => other.to_ascii_uppercase(),
        })
        .collect()
}

/// Candidate keys for `(scope, name)` under `prefix`, most specific first:
/// 1. `<PREFIX><PROVIDER>_<SOURCE>_<NAME>` (when `scope.source` is set)
/// 2. `<PREFIX><PROVIDER>_<NAME>`
pub fn candidate_keys(prefix: &str, scope: &SecretScope, name: &str) -> Vec<String> {
    let p = normalize_ident(&scope.provider);
    let n = normalize_ident(name);
    let mut keys = Vec::with_capacity(2);
    if let Some(source) = &scope.source {
        let s = normalize_ident(source);
        keys.push(format!("{prefix}{p}_{s}_{n}"));
    }
    keys.push(format!("{prefix}{p}_{n}"));
    keys
}

/// A backend capable of resolving a scoped secret by name.
pub trait SecretBackend: Send + Sync {
    fn resolve(&self, scope: &SecretScope, name: &str) -> Result<Option<String>, String>;
}

/// Prescriptive environment backend (`COMB_SECRET_<PROVIDER>[_<SOURCE>]_<NAME>`).
///
/// Harvested at daemon startup while single-threaded and scrubbed from
/// `std::env` so `_.exec()` children and `env.*` templates never see secrets.
pub struct EnvSecretBackend {
    prefix: String,
    vars: HashMap<String, String>,
}

impl EnvSecretBackend {
    /// Harvest all environment variables starting with `prefix` into memory and
    /// remove them from the process environment.
    ///
    /// # Safety
    /// Calls `std::env::remove_var`; must be invoked while the process is
    /// single-threaded (before starting the Tokio runtime), matching
    /// `Config::load_env_file`.
    pub unsafe fn harvest_from_env(prefix: impl Into<String>) -> Self {
        let prefix = prefix.into();
        let mut vars = HashMap::new();
        let keys: Vec<(String, String)> = std::env::vars()
            .filter(|(k, _)| k.starts_with(&prefix))
            .collect();
        for (k, v) in keys {
            // SAFETY: caller guarantees single-threaded startup.
            unsafe { std::env::remove_var(&k) };
            vars.insert(k, v);
        }
        Self { prefix, vars }
    }

    /// Construct from an explicit map (for testing without mutating `std::env`).
    pub fn from_map(prefix: impl Into<String>, vars: HashMap<String, String>) -> Self {
        Self {
            prefix: prefix.into(),
            vars,
        }
    }
}

/// Process-wide harvested `COMB_SECRET_*` variables, populated once while
/// single-threaded in `comb daemon` before the Tokio runtime starts.
static HARVESTED_ENV: OnceLock<EnvSecretBackend> = OnceLock::new();

/// Harvest all environment variables matching `prefix` from `std::env` into
/// process-wide memory and remove them from `std::env`.
///
/// # Safety
/// Must be called while the process is single-threaded (before starting the
/// Tokio runtime).
pub unsafe fn harvest_process_env(prefix: &str) -> usize {
    let backend = unsafe { EnvSecretBackend::harvest_from_env(prefix) };
    let count = backend.vars.len();
    let _ = HARVESTED_ENV.set(backend);
    count
}

impl Clone for EnvSecretBackend {
    fn clone(&self) -> Self {
        Self {
            prefix: self.prefix.clone(),
            vars: self.vars.clone(),
        }
    }
}

impl SecretBackend for EnvSecretBackend {
    fn resolve(&self, scope: &SecretScope, name: &str) -> Result<Option<String>, String> {
        for key in candidate_keys(&self.prefix, scope, name) {
            if let Some(val) = self.vars.get(&key) {
                return Ok(Some(val.clone()));
            }
        }
        Ok(None)
    }
}

/// `0600`-enforced `KEY=VALUE` secret file backend (reloadable).
pub struct FileSecretBackend {
    prefix: String,
    path: PathBuf,
}

impl FileSecretBackend {
    pub fn new(prefix: impl Into<String>, path: PathBuf) -> Self {
        Self {
            prefix: prefix.into(),
            path,
        }
    }

    fn read_checked(&self) -> Result<HashMap<String, String>, String> {
        check_mode_0600(&self.path)?;
        let text = std::fs::read_to_string(&self.path)
            .map_err(|e| format!("secret file {}: {e}", self.path.display()))?;
        let mut out = HashMap::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let k = k.trim();
            let v = v.trim();
            let v = if v.len() >= 2
                && ((v.starts_with('"') && v.ends_with('"'))
                    || (v.starts_with('\'') && v.ends_with('\'')))
            {
                &v[1..v.len() - 1]
            } else {
                v
            };
            if !k.is_empty() {
                out.insert(k.to_string(), v.to_string());
            }
        }
        Ok(out)
    }
}

fn check_mode_0600(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta =
            std::fs::metadata(path).map_err(|e| format!("secret file {}: {e}", path.display()))?;
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(format!(
                "secret file {} has mode {:04o}; refusing group/world-readable file (chmod 600 required)",
                path.display(),
                mode
            ));
        }
    }
    Ok(())
}

impl SecretBackend for FileSecretBackend {
    fn resolve(&self, scope: &SecretScope, name: &str) -> Result<Option<String>, String> {
        if !self.path.exists() {
            return Ok(None);
        }
        let vars = self.read_checked()?;
        for key in candidate_keys(&self.prefix, scope, name) {
            if let Some(val) = vars.get(&key) {
                return Ok(Some(val.clone()));
            }
        }
        Ok(None)
    }
}

/// Delegates secret resolution to `shuhi` sets mapped per provider/source.
///
/// Uses `shuhi <set> run -- env` (capturing only the named variable for that
/// set), leaving vault integrations, `.shuhi.sh` trust, and Inkan approvals
/// entirely to `shuhi`.
pub struct ShuhiSecretBackend {
    sets: HashMap<String, String>,
    binary: String,
}

impl ShuhiSecretBackend {
    pub fn new(sets: HashMap<String, String>) -> Self {
        Self {
            sets,
            binary: "shuhi".to_string(),
        }
    }

    fn set_for(&self, scope: &SecretScope) -> Option<&str> {
        if let Some(source) = &scope.source {
            let full = format!("{}.{source}", scope.provider);
            if let Some(set) = self.sets.get(&full) {
                return Some(set.as_str());
            }
        }
        self.sets.get(&scope.provider).map(String::as_str)
    }
}

impl SecretBackend for ShuhiSecretBackend {
    fn resolve(&self, scope: &SecretScope, name: &str) -> Result<Option<String>, String> {
        let Some(set) = self.set_for(scope) else {
            return Ok(None);
        };
        let var_name = normalize_ident(name);
        let out = Command::new(&self.binary)
            .args([
                set,
                "run",
                "--",
                "sh",
                "-c",
                "eval \"printf '%s' \\\"\\${$1:-}\\\"\"",
                "_",
                &var_name,
            ])
            .output()
            .map_err(|e| format!("shuhi secret backend failed to spawn: {e}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(format!("shuhi set '{set}' failed: {}", stderr.trim()));
        }
        let val = String::from_utf8_lossy(&out.stdout).into_owned();
        if val.is_empty() {
            Ok(None)
        } else {
            Ok(Some(val))
        }
    }
}

/// Generic command escape-hatch secret backend.
pub struct CmdSecretBackend {
    command: Vec<String>,
}

impl CmdSecretBackend {
    pub fn new(command: Vec<String>) -> Self {
        Self { command }
    }
}

impl SecretBackend for CmdSecretBackend {
    fn resolve(&self, scope: &SecretScope, name: &str) -> Result<Option<String>, String> {
        let Some((program, base_args)) = self.command.split_first() else {
            return Ok(None);
        };
        let source = scope.source.as_deref().unwrap_or("");
        let out = Command::new(program)
            .args(base_args)
            .args([scope.provider.as_str(), source, name])
            .output()
            .map_err(|e| format!("secret cmd '{program}' failed to spawn: {e}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(format!("secret cmd '{program}' failed: {}", stderr.trim()));
        }
        let val = String::from_utf8_lossy(&out.stdout)
            .trim_end_matches(['\r', '\n'])
            .to_string();
        if val.is_empty() {
            Ok(None)
        } else {
            Ok(Some(val))
        }
    }
}

/// Manages scoped secret backends, an in-memory-only TTL cache, and an
/// Aho-Corasick redactor for leak prevention.
pub struct SecretManager {
    backends: Vec<Box<dyn SecretBackend>>,
    ttl: Duration,
    cache: Mutex<HashMap<(SecretScope, String), (String, Instant)>>,
    redactor: RwLock<Redactor>,
}

struct Redactor {
    values: Vec<String>,
    matcher: Option<AhoCorasick>,
}

impl Redactor {
    fn empty() -> Self {
        Self {
            values: Vec::new(),
            matcher: None,
        }
    }

    fn record(&mut self, secret: &str) {
        // Skip tiny strings (<4 chars) to avoid redacting ordinary punctuation/digits.
        if secret.len() < 4 || self.values.iter().any(|v| v == secret) {
            return;
        }
        self.values.push(secret.to_string());
        self.matcher = AhoCorasick::new(&self.values).ok();
    }

    fn redact(&self, text: &str) -> String {
        let Some(ref ac) = self.matcher else {
            return text.to_string();
        };
        let mut out = String::with_capacity(text.len());
        ac.replace_all_with(text, &mut out, |_, _, dst| {
            dst.push_str("[REDACTED]");
            true
        });
        out
    }

    fn contains_secret(&self, text: &str) -> bool {
        self.matcher.as_ref().is_some_and(|ac| ac.is_match(text))
    }
}

impl Default for SecretManager {
    fn default() -> Self {
        Self::new(Vec::new(), Duration::from_secs(300))
    }
}

impl SecretManager {
    pub fn new(backends: Vec<Box<dyn SecretBackend>>, ttl: Duration) -> Self {
        Self {
            backends,
            ttl,
            cache: Mutex::new(HashMap::new()),
            redactor: RwLock::new(Redactor::empty()),
        }
    }

    /// Resolve `name` within `scope`, using the in-memory cache when fresh.
    pub fn resolve(&self, scope: &SecretScope, name: &str) -> Result<String, String> {
        let cache_key = (scope.clone(), name.to_string());
        {
            let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((val, at)) = cache.get(&cache_key)
                && at.elapsed() < self.ttl
            {
                return Ok(val.clone());
            }
        }
        for backend in &self.backends {
            if let Some(val) = backend.resolve(scope, name)? {
                {
                    let mut r = self.redactor.write().unwrap_or_else(|e| e.into_inner());
                    r.record(&val);
                }
                {
                    let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
                    cache.insert(cache_key, (val.clone(), Instant::now()));
                }
                return Ok(val);
            }
        }
        Err(format!(
            "secret '{name}' not found for scope '{}{}'",
            scope.provider,
            scope
                .source
                .as_deref()
                .map(|s| format!(".{s}"))
                .unwrap_or_default()
        ))
    }

    /// Evict all cached secrets (called on `comb reload`).
    pub fn clear_cache(&self) {
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// Scrub all resolved secrets from `text` (logs, errors, `-vv` traces).
    pub fn redact(&self, text: &str) -> String {
        self.redactor
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .redact(text)
    }

    /// Return true if `text` contains any resolved secret value (output-leak check).
    pub fn contains_secret(&self, text: &str) -> bool {
        self.redactor
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains_secret(text)
    }

    /// Build a `SecretManager` from `[daemon.secrets]` config plus an optional
    /// pre-harvested `EnvSecretBackend`.
    pub fn from_config(
        cfg: &crate::config::SecretsConfig,
        env_backend: Option<EnvSecretBackend>,
        home: Option<&str>,
    ) -> Arc<Self> {
        let mut backends: Vec<Box<dyn SecretBackend>> = Vec::new();
        if let Some(env_b) = env_backend {
            backends.push(Box::new(env_b));
        }
        if let Some(file) = &cfg.file {
            let expanded = libbeachcomber::path::expand_tilde(file, home)
                .unwrap_or_else(|_| PathBuf::from(file));
            backends.push(Box::new(FileSecretBackend::new(cfg.env_prefix(), expanded)));
        }
        if !cfg.shuhi_sets.is_empty() {
            backends.push(Box::new(ShuhiSecretBackend::new(cfg.shuhi_sets.clone())));
        }
        if let Some(cmd) = &cfg.cmd
            && !cmd.is_empty()
        {
            backends.push(Box::new(CmdSecretBackend::new(cmd.clone())));
        }
        Arc::new(Self::new(backends, cfg.ttl()))
    }

    /// Build a `SecretManager` for a daemon load, preferring the process-wide
    /// harvested env secrets if `harvest_process_env` ran at startup, and
    /// otherwise extracting prefix-matching keys from `vars` (used by
    /// in-process daemons and tests).
    pub fn from_daemon_load(
        cfg: &crate::config::SecretsConfig,
        vars: &HashMap<String, String>,
    ) -> Arc<Self> {
        let prefix = cfg.env_prefix();
        let env_backend = if let Some(harvested) = HARVESTED_ENV.get() {
            Some(harvested.clone())
        } else {
            let matched: HashMap<String, String> = vars
                .iter()
                .filter(|(k, _)| k.starts_with(prefix))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            if matched.is_empty() {
                None
            } else {
                Some(EnvSecretBackend::from_map(prefix, matched))
            }
        };
        let home = vars.get("HOME").map(String::as_str);
        Self::from_config(cfg, env_backend, home)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_backend_enforces_provider_and_source_scoping() {
        let vars = HashMap::from([
            (
                "COMB_SECRET_MYDB_DSN".to_string(),
                "pg://shared".to_string(),
            ),
            (
                "COMB_SECRET_MYDB_PENDING_DSN".to_string(),
                "pg://pending".to_string(),
            ),
            (
                "COMB_SECRET_OTHER_TOKEN".to_string(),
                "other-secret".to_string(),
            ),
        ]);
        let mgr = SecretManager::new(
            vec![Box::new(EnvSecretBackend::from_map("COMB_SECRET_", vars))],
            Duration::from_secs(60),
        );
        // Exact (provider, source) wins over provider-wide.
        assert_eq!(
            mgr.resolve(&SecretScope::new("mydb", Some("pending")), "dsn")
                .unwrap(),
            "pg://pending"
        );
        // Other source in same provider falls back to provider-wide.
        assert_eq!(
            mgr.resolve(&SecretScope::new("mydb", Some("health")), "dsn")
                .unwrap(),
            "pg://shared"
        );
        // Cross-provider access is refused.
        assert!(
            mgr.resolve(&SecretScope::new("mydb", Some("pending")), "token")
                .is_err()
        );
    }

    #[test]
    fn file_backend_enforces_0600_permissions() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir = tempfile::TempDir::new().unwrap();
            let path = dir.path().join("secrets");
            std::fs::write(&path, "COMB_SECRET_GH_TOKEN=\"ghp_supersecret123\"\n").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

            let backend = FileSecretBackend::new("COMB_SECRET_", path.clone());
            let err = backend
                .resolve(&SecretScope::new("gh", None::<String>), "token")
                .unwrap_err();
            assert!(err.contains("chmod 600"), "{err}");

            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            assert_eq!(
                backend
                    .resolve(&SecretScope::new("gh", None::<String>), "token")
                    .unwrap(),
                Some("ghp_supersecret123".to_string())
            );
        }
    }

    #[test]
    fn redactor_scrubs_logs_and_detects_output_leaks() {
        let vars = HashMap::from([(
            "COMB_SECRET_API_TOKEN".to_string(),
            "tok_live_987654321".to_string(),
        )]);
        let mgr = SecretManager::new(
            vec![Box::new(EnvSecretBackend::from_map("COMB_SECRET_", vars))],
            Duration::from_secs(60),
        );
        let _ = mgr
            .resolve(&SecretScope::new("api", None::<String>), "token")
            .unwrap();
        assert!(mgr.contains_secret("Authorization: Bearer tok_live_987654321"));
        assert_eq!(
            mgr.redact("failed with tok_live_987654321 on host"),
            "failed with [REDACTED] on host"
        );
    }

    #[test]
    fn source_secret_scoping_leak_refusal_and_redaction() {
        use crate::config::Config;
        use crate::provider::registry::ProviderRegistry;

        let toml = r#"
[daemon.providers.api.sources.safe]
data = "{{ _.secret('token') | length }}"
result.len = "{{ data }}"

[daemon.providers.api.sources.leaky]
data = "{{ _.secret('token') }}"
result.leaked = "{{ data }}"

[daemon.providers.api.sources.env_check]
data = "{{ env.COMB_SECRET_API_TOKEN | default('scrubbed') }}"
result.val = "{{ data }}"

[daemon.providers.api.sources.err_redact]
data = "{{ _.fail('bad token: ' ~ _.secret('token')) }}"
result.err_val = "{{ data }}"

[daemon.providers.other.sources.snoop]
data = "{{ _.secret('token') }}"
result.val = "{{ data }}"
"#;
        let config = Config::from_toml(toml);
        let vars = HashMap::from([
            ("HOME".to_string(), "/tmp".to_string()),
            (
                "COMB_SECRET_API_TOKEN".to_string(),
                "super_secret_xyz987".to_string(),
            ),
        ]);
        let load = ProviderRegistry::load(&config, &vars);
        assert!(
            load.config.refusals().is_empty(),
            "unexpected refusals: {:?}",
            load.config.refusals()
        );
        assert!(
            load.config.excised().is_empty(),
            "unexpected excised: {:?}",
            load.config.excised()
        );
        let reg = load.registry;

        // 1. Safe use (doesn't leak secret in output) succeeds.
        let safe = reg.source("api", "safe").unwrap();
        let res = safe.execute(None).unwrap();
        assert_eq!(
            res.fields.get("len"),
            Some(&crate::provider::Value::Int(
                "super_secret_xyz987".len() as i64
            ))
        );

        // 2. Scrubbed from `env.*`: env_check sees 'scrubbed'.
        let env_check = reg.source("api", "env_check").unwrap();
        let res = env_check.execute(None).unwrap();
        assert_eq!(
            res.fields.get("val"),
            Some(&crate::provider::Value::String("scrubbed".to_string()))
        );

        // 3. Output-leak refusal blocks returning a resolved secret.
        let leaky = reg.source("api", "leaky").unwrap();
        let err = leaky.execute(None).unwrap_err();
        assert!(err.contains("output refused"), "got: {err}");
        assert!(!err.contains("super_secret_xyz987"), "leaked in err: {err}");

        // 4. Error messages containing a resolved secret are redacted.
        let err_redact = reg.source("api", "err_redact").unwrap();
        let err = err_redact.execute(None).unwrap_err();
        assert!(err.contains("[REDACTED]"), "got: {err}");
        assert!(!err.contains("super_secret_xyz987"), "leaked in err: {err}");

        // 5. Cross-provider lookup is refused.
        let snoop = reg.source("other", "snoop").unwrap();
        let err = snoop.execute(None).unwrap_err();
        assert!(err.contains("not found"), "got: {err}");
    }

    #[test]
    fn scope_from_origin_handles_empty_source_suffix() {
        assert_eq!(
            SecretScope::from_origin("api.fetch"),
            SecretScope::new("api", Some("fetch"))
        );
        assert_eq!(
            SecretScope::from_origin("api."),
            SecretScope::new("api", None::<String>)
        );
        assert_eq!(
            SecretScope::from_origin("api"),
            SecretScope::new("api", None::<String>)
        );
    }

    #[test]
    fn file_backend_parses_comments_blank_lines_and_quote_styles() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir = tempfile::TempDir::new().unwrap();
            let path = dir.path().join("secrets");
            std::fs::write(
                &path,
                "\n# comment line\n\
                 COMB_SECRET_APP_DOUBLE=\"double_val\"\n\
                 COMB_SECRET_APP_SINGLE='single_val'\n\
                 COMB_SECRET_APP_PLAIN=plain_val\n\
                 COMB_SECRET_APP_MISMATCH=\"half\n\
                 BADLINE_NO_EQUALS\n",
            )
            .unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();

            let backend = FileSecretBackend::new("COMB_SECRET_", path);
            let scope = SecretScope::new("app", None::<String>);
            assert_eq!(
                backend.resolve(&scope, "double").unwrap().as_deref(),
                Some("double_val")
            );
            assert_eq!(
                backend.resolve(&scope, "single").unwrap().as_deref(),
                Some("single_val")
            );
            assert_eq!(
                backend.resolve(&scope, "plain").unwrap().as_deref(),
                Some("plain_val")
            );
            assert_eq!(
                backend.resolve(&scope, "mismatch").unwrap().as_deref(),
                Some("\"half")
            );
        }
    }

    #[test]
    fn shuhi_and_cmd_backends_and_manager_cache_lifecycle() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            use std::sync::atomic::{AtomicUsize, Ordering};

            // 1. ShuhiSecretBackend::set_for precedence + resolve (success & error).
            let dir = tempfile::TempDir::new().unwrap();
            let fake_shuhi = dir.path().join("fake-shuhi");
            std::fs::write(
                &fake_shuhi,
                "#!/bin/sh\n\
                 set_name=\"$1\"\n\
                 if [ \"$set_name\" = \"failset\" ]; then echo 'boom' >&2; exit 1; fi\n\
                 printf 'shuhi_%s_%s' \"$set_name\" \"$8\"\n",
            )
            .unwrap();
            std::fs::set_permissions(&fake_shuhi, std::fs::Permissions::from_mode(0o755)).unwrap();

            let mut shuhi = ShuhiSecretBackend::new(HashMap::from([
                ("mydb".to_string(), "db-default".to_string()),
                ("mydb.special".to_string(), "db-special".to_string()),
                ("broken".to_string(), "failset".to_string()),
            ]));
            shuhi.binary = fake_shuhi.to_string_lossy().into_owned();

            assert_eq!(
                shuhi.set_for(&SecretScope::new("mydb", Some("special"))),
                Some("db-special")
            );
            assert_eq!(
                shuhi.set_for(&SecretScope::new("mydb", Some("other"))),
                Some("db-default")
            );
            assert_eq!(
                shuhi.set_for(&SecretScope::new("unmapped", None::<String>)),
                None
            );
            assert_eq!(
                shuhi
                    .resolve(&SecretScope::new("mydb", Some("special")), "dsn")
                    .unwrap()
                    .as_deref(),
                Some("shuhi_db-special_DSN")
            );
            assert!(
                shuhi
                    .resolve(&SecretScope::new("broken", None::<String>), "dsn")
                    .unwrap_err()
                    .contains("boom")
            );

            // 2. CmdSecretBackend (empty, success, failure).
            let empty_cmd = CmdSecretBackend::new(vec![]);
            assert_eq!(
                empty_cmd
                    .resolve(&SecretScope::new("p", None::<String>), "k")
                    .unwrap(),
                None
            );
            let ok_cmd = CmdSecretBackend::new(vec![
                "sh".to_string(),
                "-c".to_string(),
                "printf 'cmd_%s_%s' \"$1\" \"$3\"".to_string(),
                "_".to_string(),
            ]);
            assert_eq!(
                ok_cmd
                    .resolve(&SecretScope::new("svc", Some("src")), "tok")
                    .unwrap()
                    .as_deref(),
                Some("cmd_svc_tok")
            );
            let bad_cmd = CmdSecretBackend::new(vec![
                "sh".to_string(),
                "-c".to_string(),
                "echo 'cmd err' >&2; exit 2".to_string(),
            ]);
            assert!(
                bad_cmd
                    .resolve(&SecretScope::new("svc", None::<String>), "tok")
                    .unwrap_err()
                    .contains("cmd err")
            );

            // 3. Redactor minimum length (3 ignored, 4 recorded) and deduplication.
            let mut r = Redactor::empty();
            r.record("abc");
            assert!(!r.contains_secret("abc"));
            r.record("abcd");
            r.record("abcd");
            assert_eq!(r.values.len(), 1);
            assert_eq!(r.redact("x abcd y"), "x [REDACTED] y");

            // 4. SecretManager TTL caching, expiry, clear_cache, and from_config.
            struct CountingBackend(Arc<AtomicUsize>);
            impl SecretBackend for CountingBackend {
                fn resolve(
                    &self,
                    _scope: &SecretScope,
                    _name: &str,
                ) -> Result<Option<String>, String> {
                    let n = self.0.fetch_add(1, Ordering::SeqCst) + 1;
                    Ok(Some(format!("val_{n}")))
                }
            }
            let calls = Arc::new(AtomicUsize::new(0));
            let mgr = SecretManager::new(
                vec![Box::new(CountingBackend(calls.clone()))],
                Duration::from_secs(60),
            );
            let scope = SecretScope::new("p", None::<String>);
            assert_eq!(mgr.resolve(&scope, "k").unwrap(), "val_1");
            assert_eq!(mgr.resolve(&scope, "k").unwrap(), "val_1"); // cache hit
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            mgr.clear_cache();
            assert_eq!(mgr.resolve(&scope, "k").unwrap(), "val_2"); // re-fetched after clear
            assert_eq!(calls.load(Ordering::SeqCst), 2);

            // Zero TTL expires immediately.
            let mgr_zero = SecretManager::new(
                vec![Box::new(CountingBackend(calls.clone()))],
                Duration::ZERO,
            );
            assert_eq!(mgr_zero.resolve(&scope, "k").unwrap(), "val_3");
            assert_eq!(mgr_zero.resolve(&scope, "k").unwrap(), "val_4");

            // from_config wires shuhi_sets and cmd.
            let cfg = crate::config::SecretsConfig {
                env_prefix: None,
                file: None,
                cmd: Some(vec![
                    "sh".to_string(),
                    "-c".to_string(),
                    "printf 'from_cmd'".to_string(),
                ]),
                shuhi_sets: HashMap::from([("s".to_string(), "set1".to_string())]),
                ttl_secs: Some(60),
            };
            let built = SecretManager::from_config(&cfg, None, None);
            assert_eq!(built.backends.len(), 2);
            assert_eq!(
                built
                    .resolve(&SecretScope::new("other", None::<String>), "k")
                    .unwrap(),
                "from_cmd"
            );
        }
    }
}

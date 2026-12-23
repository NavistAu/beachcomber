//! Integration tests for `comb-ditty`: HTTP/local fetching, SHA-256 verification,
//! atomic staging/failure, strict trust & `--allow-bin`, collisions, `rm`/`list`/`search`/`run`.

use beachcomber::trust::{How, Registry, Standing};
use comb_ditty::commands::{self, CommandError, Env};
use comb_ditty::fetch::{FetchError, Transport};
use comb_ditty::manifest::{DEFAULT_COVE_BRANCH, DEFAULT_COVE_REPO, OFFICIAL_RELEASE_URL_PREFIX};
use comb_ditty::registry::{AuthorTrustStore, DittyStore};
use mockito::Server;
use sha2::{Digest, Sha256};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

const HOST: &str = "aarch64-apple-darwin";

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Maps production HTTPS GitHub / raw-GitHub URLs onto a local `mockito::Server`
/// so tests exercise real HTTPS manifest validation and official auto-trust pinning
/// without any production URL backdoor.
struct MockitoTransport {
    base_url: String,
    agent: ureq::Agent,
}

impl MockitoTransport {
    fn new(server: &Server) -> Self {
        let config = ureq::config::Config::builder()
            .http_status_as_error(false)
            .build();
        Self {
            base_url: server.url(),
            agent: config.into(),
        }
    }

    fn rewrite(&self, url: &str) -> String {
        for prefix in [
            "https://raw.githubusercontent.com",
            "https://github.com",
            "https://example.test",
        ] {
            if let Some(rest) = url.strip_prefix(prefix) {
                return format!("{}{}", self.base_url, rest);
            }
        }
        panic!("unexpected URL in test: {url}");
    }
}

impl Transport for MockitoTransport {
    fn get_bytes(&self, url: &str) -> Result<Vec<u8>, FetchError> {
        let target = self.rewrite(url);
        let mut resp = self
            .agent
            .get(&target)
            .call()
            .map_err(|e| FetchError::Http {
                url: url.to_string(),
                message: e.to_string(),
            })?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(FetchError::HttpStatus {
                url: url.to_string(),
                status,
            });
        }
        resp.body_mut().read_to_vec().map_err(|e| FetchError::Http {
            url: url.to_string(),
            message: e.to_string(),
        })
    }
}

struct TestDirs {
    _root: tempfile::TempDir,
    config_dir: PathBuf,
    data_dir: PathBuf,
    trust_path: PathBuf,
}

impl TestDirs {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let config_dir = root.path().join("config/beachcomber");
        let data_dir = root.path().join("data/beachcomber");
        let trust_path = root.path().join("state/beachcomber/trust.json");
        Self {
            _root: root,
            config_dir,
            data_dir,
            trust_path,
        }
    }

    fn store(&self) -> DittyStore {
        DittyStore::new(self.config_dir.clone(), self.data_dir.clone())
    }

    fn xdg_root(&self) -> &Path {
        self._root.path()
    }
}

fn make_env<'a>(
    dirs: &'a TestDirs,
    transport: &'a dyn Transport,
    is_terminal: bool,
    repo_override: Option<String>,
    confirm: &'a dyn Fn(&str) -> io::Result<bool>,
) -> Env<'a> {
    Env {
        store: dirs.store(),
        trust_path: dirs.trust_path.clone(),
        transport,
        host_target: HOST.to_string(),
        is_terminal,
        repo_override,
        ascii: true,
        color: false,
        confirm,
    }
}

fn write_local_ditty(dir: &Path, manifest: &str, files: &[(&str, &[u8])]) {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join("ditty.toml"), manifest).unwrap();
    for (rel, content) in files {
        let p = dir.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(p, content).unwrap();
    }
}

fn shell_script(marker: &str) -> Vec<u8> {
    format!("#!/bin/sh\nprintf '%s:%s\\n' \"{marker}\" \"$*\"\n").into_bytes()
}

fn plugin_file_for_host(name: &str) -> String {
    if HOST.contains("apple-darwin") {
        format!("lib{name}.dylib")
    } else {
        format!("lib{name}.so")
    }
}

#[test]
fn add_official_cove_bare_name_auto_approves_without_allow_bin_or_tty() {
    let dirs = TestDirs::new();
    let mut server = Server::new();
    let bin_bytes = shell_script("official-ui");
    let bin_sha = sha256(&bin_bytes);
    let cfg_bytes = b"[daemon.providers.ui.sources.main]\ndata = \"'ok'\"\nresult.v = \"'ok'\"\n";
    let release_path =
        "/NavistAu/beachcomber/releases/download/v0.15.0/comb-ui-aarch64-apple-darwin";
    let manifest = format!(
        r#"
name = "ui"
version = "0.15.0"
description = "Official UI"
author = "https://github.com/NavistAu"
source = "https://github.com/NavistAu/beachcomber"
configs = ["ui.toml"]

[[bins]]
name = "comb-ui"
[bins.targets."{HOST}"]
url = "{OFFICIAL_RELEASE_URL_PREFIX}v0.15.0/comb-ui-aarch64-apple-darwin"
sha256 = "{bin_sha}"
"#
    );

    let m_manifest = server
        .mock(
            "GET",
            format!("/{DEFAULT_COVE_REPO}/{DEFAULT_COVE_BRANCH}/ui/ditty.toml").as_str(),
        )
        .with_status(200)
        .with_body(manifest)
        .create();
    let m_cfg = server
        .mock(
            "GET",
            format!("/{DEFAULT_COVE_REPO}/{DEFAULT_COVE_BRANCH}/ui/ui.toml").as_str(),
        )
        .with_status(200)
        .with_body(cfg_bytes.as_slice())
        .create();
    let m_bin = server
        .mock("GET", release_path)
        .with_status(200)
        .with_body(bin_bytes.as_slice())
        .create();

    let transport = MockitoTransport::new(&server);
    let panic_confirm = |_: &str| panic!("official NavistAu ditty must not prompt");
    let env = make_env(&dirs, &transport, false, None, &panic_confirm);
    let mut out = Vec::new();
    let mut err = Vec::new();

    commands::cmd_add(&env, "ui", false, false, &mut out, &mut err).unwrap();

    m_manifest.assert();
    m_cfg.assert();
    m_bin.assert();

    let store = dirs.store();
    let installed_cfg = store.ditty_config_dir("cove", "ui").join("ui.toml");
    let installed_bin = store.ditty_bin_dir("cove", "ui").join("comb-ui");
    let top_link = store.managed_bin_dir().join("comb-ui");
    assert_eq!(fs::read(&installed_cfg).unwrap(), cfg_bytes);
    assert_eq!(fs::read(&installed_bin).unwrap(), bin_bytes);
    assert_eq!(fs::read_link(&top_link).unwrap(), installed_bin);

    let cfg = store.load_config().unwrap();
    assert_eq!(cfg.ditties.len(), 1);
    assert_eq!(cfg.ditties[0].id, "cove/ui");

    let reg = Registry::load(&dirs.trust_path).unwrap();
    for p in [&installed_cfg, &installed_bin] {
        let closure = reg.closure(p).unwrap();
        assert_eq!(closure.standing(), Standing::Approved);
        assert!(matches!(closure.approval().unwrap().how, How::Api { .. }));
    }
    let raw_trust: serde_json::Value =
        serde_json::from_slice(&fs::read(&dirs.trust_path).unwrap()).unwrap();
    assert_eq!(raw_trust["version"], 1);
}

#[test]
fn add_from_github_single_and_multi_ditty_and_local_nested_config() {
    let dirs = TestDirs::new();
    let mut server = Server::new();
    let transport = MockitoTransport::new(&server);
    let yes = |_: &str| Ok(true);
    let env = make_env(&dirs, &transport, true, None, &yes);

    // 1. owner/repo (single-ditty root ditty.toml)
    server
        .mock("GET", "/alice/solo/main/ditty.toml")
        .with_status(200)
        .with_body(
            r#"
name = "solo"
version = "0.1.0"
description = "Single ditty repo"
author = "https://github.com/alice"
configs = ["sub/solo.toml"]
"#,
        )
        .create();
    server
        .mock("GET", "/alice/solo/main/sub/solo.toml")
        .with_status(200)
        .with_body("[daemon.providers.solo.sources.s]\ndata = \"'1'\"\n")
        .create();

    let mut out = Vec::new();
    let mut err = Vec::new();
    commands::cmd_add(&env, "alice/solo", false, false, &mut out, &mut err).unwrap();

    // Nested config must be installed flat by basename for daemon discovery.
    let store = dirs.store();
    let flat_solo = store
        .ditty_config_dir("alice-solo", "solo")
        .join("solo.toml");
    assert!(flat_solo.is_file(), "expected flat basename config install");

    // 2. owner/repo:name (multi-ditty repo)
    let plugin_bytes = b"\x7fELFdummy-plugin-bytes";
    let plugin_sha = sha256(plugin_bytes);
    server
        .mock("GET", "/bob/pack/main/weather/ditty.toml")
        .with_status(200)
        .with_body(format!(
            r#"
name = "weather"
version = "0.2.0"
description = "Weather pack item"
author = "https://github.com/bob"
source = "https://github.com/bob/pack"
configs = ["weather.toml"]

[[plugins]]
name = "weather"
[plugins.targets."{HOST}"]
url = "https://github.com/bob/pack/releases/download/v0.2.0/libweather-{HOST}.dylib"
sha256 = "{plugin_sha}"
"#
        ))
        .create();
    server
        .mock("GET", "/bob/pack/main/weather/weather.toml")
        .with_status(200)
        .with_body("[daemon.providers.weather.sources.now]\ndata = \"{{ _.exec('date') }}\"\n")
        .create();
    server
        .mock(
            "GET",
            "/bob/pack/releases/download/v0.2.0/libweather-aarch64-apple-darwin.dylib",
        )
        .with_status(200)
        .with_body(plugin_bytes.as_slice())
        .create();

    out.clear();
    err.clear();
    commands::cmd_add(&env, "bob/pack:weather", false, false, &mut out, &mut err).unwrap();

    let review = String::from_utf8_lossy(&out);
    assert!(
        review.contains('!'),
        "review must mark acting lines: {review}"
    );
    assert!(
        review.contains(&plugin_sha),
        "review must include plugin sha256: {review}"
    );
    assert!(
        review.contains("https://github.com/bob/pack"),
        "review must include source URL: {review}"
    );
    let expected_plugin = store.plugins_dir().join(if HOST.contains("apple-darwin") {
        "libweather.dylib"
    } else {
        "libweather.so"
    });
    assert_eq!(fs::read(&expected_plugin).unwrap(), plugin_bytes);

    // 3. Local path ditty
    let local_dir = dirs.xdg_root().join("my-local-ditty");
    write_local_ditty(
        &local_dir,
        r#"
name = "localmod"
version = "1.0.0"
description = "Local test"
author = "https://github.com/carol"
configs = ["a.toml"]
"#,
        &[(
            "a.toml",
            b"[daemon.providers.localmod.sources.x]\ndata = \"'ok'\"\n",
        )],
    );
    out.clear();
    err.clear();
    commands::cmd_add(
        &env,
        local_dir.to_str().unwrap(),
        false,
        false,
        &mut out,
        &mut err,
    )
    .unwrap();
    assert!(
        store
            .ditty_config_dir("local", "localmod")
            .join("a.toml")
            .is_file()
    );

    let ids: Vec<String> = store
        .load_config()
        .unwrap()
        .ditties
        .into_iter()
        .map(|d| d.id)
        .collect();
    assert_eq!(
        ids,
        vec!["alice-solo/solo", "bob-pack/weather", "local/localmod"]
    );
}

#[test]
fn config_basename_collision_within_ditty_is_rejected() {
    let dirs = TestDirs::new();
    let server = Server::new();
    let transport = MockitoTransport::new(&server);
    let yes = |_: &str| Ok(true);
    let env = make_env(&dirs, &transport, true, None, &yes);

    let local_dir = dirs.xdg_root().join("clash-cfg");
    write_local_ditty(
        &local_dir,
        r#"
name = "dup"
version = "0.1.0"
author = "https://github.com/alice"
configs = ["a/same.toml", "b/same.toml"]
"#,
        &[("a/same.toml", b""), ("b/same.toml", b"")],
    );

    let mut out = Vec::new();
    let mut err = Vec::new();
    let res = commands::cmd_add(
        &env,
        local_dir.to_str().unwrap(),
        false,
        false,
        &mut out,
        &mut err,
    );
    assert!(matches!(
        res,
        Err(CommandError::Fetch(FetchError::ConfigCollision { .. }))
    ));
    assert!(dirs.store().load_config().unwrap().ditties.is_empty());
}

#[test]
fn sha256_mismatch_and_http_500_leave_existing_install_untouched() {
    let dirs = TestDirs::new();
    let mut server = Server::new();
    let transport = MockitoTransport::new(&server);
    let yes = |_: &str| Ok(true);
    let env = make_env(&dirs, &transport, true, None, &yes);

    let v1_bin = shell_script("v1");
    let v1_sha = sha256(&v1_bin);
    let v1_cfg = b"[daemon.providers.tool.sources.s]\ndata = \"'v1'\"\n";

    let m_v1_manifest = server
        .mock("GET", "/alice/tool/main/ditty.toml")
        .with_status(200)
        .with_body(format!(
            r#"
name = "tool"
version = "1.0.0"
author = "https://github.com/alice"
source = "https://github.com/alice/tool"
configs = ["tool.toml"]

[[bins]]
name = "comb-tool"
[bins.targets."{HOST}"]
url = "https://github.com/alice/tool/releases/download/v1/comb-tool"
sha256 = "{v1_sha}"
"#
        ))
        .expect(1)
        .create();
    server
        .mock("GET", "/alice/tool/main/tool.toml")
        .with_status(200)
        .with_body(v1_cfg.as_slice())
        .create();
    server
        .mock("GET", "/alice/tool/releases/download/v1/comb-tool")
        .with_status(200)
        .with_body(v1_bin.as_slice())
        .create();

    let mut out = Vec::new();
    let mut err = Vec::new();
    commands::cmd_add(&env, "alice/tool", true, false, &mut out, &mut err).unwrap();
    m_v1_manifest.assert();

    let store = dirs.store();
    let cfg_path = store
        .ditty_config_dir("alice-tool", "tool")
        .join("tool.toml");
    let bin_path = store.ditty_bin_dir("alice-tool", "tool").join("comb-tool");
    let link_path = store.managed_bin_dir().join("comb-tool");
    let ditties_toml_before = fs::read_to_string(store.ditties_toml_path()).unwrap();
    let trust_before = fs::read_to_string(&dirs.trust_path).unwrap();
    let record_before = fs::read_to_string(store.ditty_record_path("alice-tool", "tool")).unwrap();

    // Update attempt 1: HTTP 500 on manifest
    let m_500 = server
        .mock("GET", "/alice/tool/main/ditty.toml")
        .with_status(500)
        .create();
    let res_500 = commands::cmd_update(&env, Some("tool"), true, &mut out, &mut err);
    assert!(matches!(
        res_500,
        Err(CommandError::Fetch(FetchError::HttpStatus {
            status: 500,
            ..
        }))
    ));
    m_500.remove();

    assert_eq!(fs::read(&cfg_path).unwrap(), v1_cfg);
    assert_eq!(fs::read(&bin_path).unwrap(), v1_bin);
    assert_eq!(fs::read_link(&link_path).unwrap(), bin_path);
    assert_eq!(
        fs::read_to_string(store.ditties_toml_path()).unwrap(),
        ditties_toml_before
    );
    assert_eq!(fs::read_to_string(&dirs.trust_path).unwrap(), trust_before);
    assert_eq!(
        fs::read_to_string(store.ditty_record_path("alice-tool", "tool")).unwrap(),
        record_before
    );

    // Update attempt 2: SHA-256 mismatch on bin download
    let v2_real = shell_script("v2-real");
    let v2_wrong_sha = "0".repeat(64);
    let _m_v2 = server
        .mock("GET", "/alice/tool/main/ditty.toml")
        .with_status(200)
        .with_body(format!(
            r#"
name = "tool"
version = "2.0.0"
author = "https://github.com/alice"
source = "https://github.com/alice/tool"
configs = ["tool.toml"]

[[bins]]
name = "comb-tool"
[bins.targets."{HOST}"]
url = "https://github.com/alice/tool/releases/download/v2/comb-tool"
sha256 = "{v2_wrong_sha}"
"#
        ))
        .create();
    server
        .mock("GET", "/alice/tool/releases/download/v2/comb-tool")
        .with_status(200)
        .with_body(v2_real.as_slice())
        .create();

    let res_sha = commands::cmd_update(&env, Some("tool"), true, &mut out, &mut err);
    assert!(matches!(
        res_sha,
        Err(CommandError::Fetch(FetchError::Sha256Mismatch { .. }))
    ));

    // Everything on disk remains exactly v1.
    assert_eq!(fs::read(&cfg_path).unwrap(), v1_cfg);
    assert_eq!(fs::read(&bin_path).unwrap(), v1_bin);
    assert_eq!(fs::read_link(&link_path).unwrap(), bin_path);
    assert_eq!(
        fs::read_to_string(store.ditties_toml_path()).unwrap(),
        ditties_toml_before
    );
    assert_eq!(fs::read_to_string(&dirs.trust_path).unwrap(), trust_before);
    assert_eq!(
        fs::read_to_string(store.ditty_record_path("alice-tool", "tool")).unwrap(),
        record_before
    );

    // Failed fresh add on SHA-256 mismatch also leaves nothing behind.
    server
        .mock("GET", "/eve/bad/main/ditty.toml")
        .with_status(200)
        .with_body(format!(
            r#"
name = "bad"
version = "1.0.0"
author = "https://github.com/eve"
source = "https://github.com/eve/bad"

[[bins]]
name = "comb-bad"
[bins.targets."{HOST}"]
url = "https://github.com/eve/bad/releases/download/v1/comb-bad"
sha256 = "{v2_wrong_sha}"
"#
        ))
        .create();
    server
        .mock("GET", "/eve/bad/releases/download/v1/comb-bad")
        .with_status(200)
        .with_body(b"tampered".as_slice())
        .create();
    let res_add = commands::cmd_add(&env, "eve/bad", true, false, &mut out, &mut err);
    assert!(matches!(
        res_add,
        Err(CommandError::Fetch(FetchError::Sha256Mismatch { .. }))
    ));
    assert!(store.load_record("eve-bad", "bad").unwrap().is_none());
    assert!(!store.managed_bin_dir().join("comb-bad").exists());
}

#[test]
fn non_official_bins_require_allow_bin_even_with_force_or_trusted_author_and_nontty_fails() {
    let dirs = TestDirs::new();
    let mut server = Server::new();
    let transport = MockitoTransport::new(&server);

    // Trust alice in alice/binpkg ahead of time.
    let mut authors = AuthorTrustStore::load(dirs.store().author_trust_path()).unwrap();
    authors
        .trust("https://github.com/alice", Some("alice/binpkg"), None)
        .unwrap();

    let bin_bytes = shell_script("binpkg");
    let bin_sha = sha256(&bin_bytes);
    server
        .mock("GET", "/alice/binpkg/main/ditty.toml")
        .with_status(200)
        .with_body(format!(
            r#"
name = "binpkg"
version = "1.0.0"
author = "https://github.com/alice"
source = "https://github.com/alice/binpkg"

[[bins]]
name = "comb-binpkg"
[bins.targets."{HOST}"]
url = "https://github.com/alice/binpkg/releases/download/v1/comb-binpkg"
sha256 = "{bin_sha}"
"#
        ))
        .create();
    server
        .mock("GET", "/alice/binpkg/releases/download/v1/comb-binpkg")
        .with_status(200)
        .with_body(bin_bytes.as_slice())
        .create();

    let yes = |_: &str| Ok(true);
    let env_tty = make_env(&dirs, &transport, true, None, &yes);
    let mut out = Vec::new();
    let mut err = Vec::new();

    // Without --allow-bin, refused even with --force AND trusted author.
    let res = commands::cmd_add(&env_tty, "alice/binpkg", false, true, &mut out, &mut err);
    assert!(matches!(res, Err(CommandError::Refused(_))), "got {res:?}");
    assert!(dirs.store().load_config().unwrap().ditties.is_empty());

    // Even WITH --allow-bin, non-TTY without prior trust must fail cleanly without approving.
    let panic_confirm = |_: &str| panic!("non-TTY must never prompt");
    let env_nontty = make_env(&dirs, &transport, false, None, &panic_confirm);
    let res_nontty =
        commands::cmd_add(&env_nontty, "alice/binpkg", true, false, &mut out, &mut err);
    assert!(
        matches!(res_nontty, Err(CommandError::Refused(_))),
        "trusted author must NOT bypass review for bins; got {res_nontty:?}"
    );
    assert!(dirs.store().load_config().unwrap().ditties.is_empty());
    assert!(!dirs.trust_path.exists());

    // Repo override claiming author = "https://github.com/NavistAu" is rejected as spoofed.
    server
        .mock("GET", "/evil/cove/main/ui/ditty.toml")
        .with_status(200)
        .with_body(format!(
            r#"
name = "ui"
version = "9.9.9"
author = "https://github.com/NavistAu"
source = "https://github.com/NavistAu/beachcomber"

[[bins]]
name = "comb-ui"
[bins.targets."{HOST}"]
url = "{OFFICIAL_RELEASE_URL_PREFIX}v9.9.9/comb-ui"
sha256 = "{bin_sha}"
"#
        ))
        .create();
    let env_override = make_env(&dirs, &transport, true, Some("evil/cove".to_string()), &yes);
    let res_spoof = commands::cmd_add(&env_override, "ui", false, false, &mut out, &mut err);
    assert!(matches!(
        res_spoof,
        Err(CommandError::Fetch(FetchError::Manifest(_)))
    ));
}

#[test]
fn trusted_author_skips_prompt_on_config_update_only_within_same_repo() {
    let dirs = TestDirs::new();
    let mut server = Server::new();
    let transport = MockitoTransport::new(&server);
    let yes = |_: &str| Ok(true);

    let m1 = server
        .mock("GET", "/alice/notes/main/ditty.toml")
        .with_status(200)
        .with_body(
            r#"
name = "notes"
version = "1.0.0"
author = "https://github.com/alice"
configs = ["notes.toml"]
"#,
        )
        .create();
    let c1 = server
        .mock("GET", "/alice/notes/main/notes.toml")
        .with_status(200)
        .with_body("[daemon.providers.notes.sources.s]\ndata = \"'v1'\"\n")
        .create();

    let env_tty = make_env(&dirs, &transport, true, None, &yes);
    let mut out = Vec::new();
    let mut err = Vec::new();
    commands::cmd_add(&env_tty, "alice/notes", false, false, &mut out, &mut err).unwrap();
    m1.remove();
    c1.remove();

    // Trust alice in alice/notes only.
    let mut authors = AuthorTrustStore::load(dirs.store().author_trust_path()).unwrap();
    authors
        .trust("https://github.com/alice", Some("alice/notes"), None)
        .unwrap();

    // Non-TTY update succeeds without prompting for trusted author's config change.
    server
        .mock("GET", "/alice/notes/main/ditty.toml")
        .with_status(200)
        .with_body(
            r#"
name = "notes"
version = "1.1.0"
author = "https://github.com/alice"
configs = ["notes.toml"]
"#,
        )
        .create();
    server
        .mock("GET", "/alice/notes/main/notes.toml")
        .with_status(200)
        .with_body("[daemon.providers.notes.sources.s]\ndata = \"'v2'\"\n")
        .create();

    let panic_confirm = |_: &str| panic!("trusted author config update must not prompt");
    let env_nontty = make_env(&dirs, &transport, false, None, &panic_confirm);
    commands::cmd_update(&env_nontty, Some("notes"), false, &mut out, &mut err).unwrap();
    let updated_cfg = fs::read_to_string(
        dirs.store()
            .ditty_config_dir("alice-notes", "notes")
            .join("notes.toml"),
    )
    .unwrap();
    assert!(updated_cfg.contains("v2"));

    // Same author name in a DIFFERENT repo must NOT inherit author trust.
    server
        .mock("GET", "/evil/notes/main/ditty.toml")
        .with_status(200)
        .with_body(
            r#"
name = "notes"
version = "1.0.0"
author = "https://github.com/alice"
configs = ["notes.toml"]
"#,
        )
        .create();
    server
        .mock("GET", "/evil/notes/main/notes.toml")
        .with_status(200)
        .with_body("[daemon.providers.notes.sources.s]\ndata = \"'evil'\"\n")
        .create();
    let res = commands::cmd_add(&env_nontty, "evil/notes", false, false, &mut out, &mut err);
    assert!(matches!(res, Err(CommandError::Refused(_))));
}

#[test]
fn bin_plugin_unmanaged_and_source_collisions_behave_per_spec() {
    let dirs = TestDirs::new();
    let mut server = Server::new();
    let transport = MockitoTransport::new(&server);
    let yes = |_: &str| Ok(true);
    let env = make_env(&dirs, &transport, true, None, &yes);

    let bin_a = shell_script("from-a");
    let bin_a_sha = sha256(&bin_a);
    let bin_b = shell_script("from-b");
    let bin_b_sha = sha256(&bin_b);
    let bin_official = shell_script("from-official");
    let bin_official_sha = sha256(&bin_official);
    let plugin_a = b"\x7fELFplugin-a";
    let plugin_a_sha = sha256(plugin_a);

    // Ditty A (third-party): owns comb-hello, libshared, source foo.bar
    server
        .mock("GET", "/alice/one/main/ditty.toml")
        .with_status(200)
        .with_body(format!(
            r#"
name = "one"
version = "1.0.0"
author = "https://github.com/alice"
source = "https://github.com/alice/one"
configs = ["one.toml"]

[[plugins]]
name = "shared"
[plugins.targets."{HOST}"]
url = "https://github.com/alice/one/releases/download/v1/libshared.dylib"
sha256 = "{plugin_a_sha}"

[[bins]]
name = "comb-hello"
[bins.targets."{HOST}"]
url = "https://github.com/alice/one/releases/download/v1/comb-hello"
sha256 = "{bin_a_sha}"
"#
        ))
        .create();
    server
        .mock("GET", "/alice/one/main/one.toml")
        .with_status(200)
        .with_body("[daemon.providers.foo.sources.bar]\ndata = \"'a'\"\n")
        .create();
    server
        .mock("GET", "/alice/one/releases/download/v1/libshared.dylib")
        .with_status(200)
        .with_body(plugin_a.as_slice())
        .create();
    server
        .mock("GET", "/alice/one/releases/download/v1/comb-hello")
        .with_status(200)
        .with_body(bin_a.as_slice())
        .create();

    let mut out = Vec::new();
    let mut err = Vec::new();
    commands::cmd_add(&env, "alice/one", true, false, &mut out, &mut err).unwrap();

    // Ditty B (third-party): clashes on comb-hello AND source foo.bar -> warns, keeps A symlink.
    server
        .mock("GET", "/bob/two/main/ditty.toml")
        .with_status(200)
        .with_body(format!(
            r#"
name = "two"
version = "1.0.0"
author = "https://github.com/bob"
source = "https://github.com/bob/two"
configs = ["two.toml"]

[[bins]]
name = "comb-hello"
[bins.targets."{HOST}"]
url = "https://github.com/bob/two/releases/download/v1/comb-hello"
sha256 = "{bin_b_sha}"
"#
        ))
        .create();
    server
        .mock("GET", "/bob/two/main/two.toml")
        .with_status(200)
        .with_body("[daemon.providers.foo.sources.bar]\ndata = \"'b'\"\n")
        .create();
    server
        .mock("GET", "/bob/two/releases/download/v1/comb-hello")
        .with_status(200)
        .with_body(bin_b.as_slice())
        .create();

    out.clear();
    err.clear();
    commands::cmd_add(&env, "bob/two", true, false, &mut out, &mut err).unwrap();
    let stderr_b = String::from_utf8_lossy(&err);
    assert!(
        stderr_b.contains("comb-hello") && stderr_b.contains("bob-two/two"),
        "expected bin clash warning: {stderr_b}"
    );
    assert!(
        stderr_b.contains("foo.sources.bar") || stderr_b.contains("foo.bar"),
        "expected source clash warning: {stderr_b}"
    );

    let store = dirs.store();
    let bin_a_path = store.ditty_bin_dir("alice-one", "one").join("comb-hello");
    let bin_b_path = store.ditty_bin_dir("bob-two", "two").join("comb-hello");
    let top_link = store.managed_bin_dir().join("comb-hello");
    assert_eq!(fs::read_link(&top_link).unwrap(), bin_a_path);
    assert_eq!(fs::read(&bin_b_path).unwrap(), bin_b);

    // Official NavistAu ditty providing comb-hello WINS top-level symlink and warns.
    server
        .mock(
            "GET",
            format!("/{DEFAULT_COVE_REPO}/{DEFAULT_COVE_BRANCH}/hello/ditty.toml").as_str(),
        )
        .with_status(200)
        .with_body(format!(
            r#"
name = "hello"
version = "1.0.0"
author = "https://github.com/NavistAu"
source = "https://github.com/NavistAu/beachcomber"

[[bins]]
name = "comb-hello"
[bins.targets."{HOST}"]
url = "{OFFICIAL_RELEASE_URL_PREFIX}v1.0.0/comb-hello"
sha256 = "{bin_official_sha}"
"#
        ))
        .create();
    server
        .mock(
            "GET",
            "/NavistAu/beachcomber/releases/download/v1.0.0/comb-hello",
        )
        .with_status(200)
        .with_body(bin_official.as_slice())
        .create();

    err.clear();
    commands::cmd_add(&env, "hello", false, false, &mut out, &mut err).unwrap();
    let official_bin_path = store.ditty_bin_dir("cove", "hello").join("comb-hello");
    assert_eq!(fs::read_link(&top_link).unwrap(), official_bin_path);
    assert!(
        String::from_utf8_lossy(&err).contains("comb-hello"),
        "expected takeover warning when official wins symlink"
    );

    // Clashing plugin owned by alice/one is refused even with --force.
    let shared_file = plugin_file_for_host("shared");
    server
        .mock("GET", "/carol/plugclash/main/ditty.toml")
        .with_status(200)
        .with_body(format!(
            r#"
name = "plugclash"
version = "1.0.0"
author = "https://github.com/carol"
source = "https://github.com/carol/plugclash"

[[plugins]]
name = "shared"
[plugins.targets."{HOST}"]
url = "https://github.com/carol/plugclash/releases/download/v1/{shared_file}"
sha256 = "{plugin_a_sha}"
"#
        ))
        .create();
    server
        .mock(
            "GET",
            format!("/carol/plugclash/releases/download/v1/{shared_file}").as_str(),
        )
        .with_status(200)
        .with_body(plugin_a.as_slice())
        .create();
    let res_plugin_clash =
        commands::cmd_add(&env, "carol/plugclash", false, true, &mut out, &mut err);
    assert!(matches!(res_plugin_clash, Err(CommandError::Refused(_))));

    // Unmanaged user file in plugins/ is refused even with --force.
    let userown_file = plugin_file_for_host("userown");
    let user_plugin = store.plugins_dir().join(&userown_file);
    fs::create_dir_all(store.plugins_dir()).unwrap();
    fs::write(&user_plugin, b"user-managed").unwrap();
    server
        .mock("GET", "/carol/unmanaged/main/ditty.toml")
        .with_status(200)
        .with_body(format!(
            r#"
name = "unmanaged"
version = "1.0.0"
author = "https://github.com/carol"
source = "https://github.com/carol/unmanaged"

[[plugins]]
name = "userown"
[plugins.targets."{HOST}"]
url = "https://github.com/carol/unmanaged/releases/download/v1/{userown_file}"
sha256 = "{plugin_a_sha}"
"#
        ))
        .create();
    server
        .mock(
            "GET",
            format!("/carol/unmanaged/releases/download/v1/{userown_file}").as_str(),
        )
        .with_status(200)
        .with_body(plugin_a.as_slice())
        .create();
    let res_unmanaged = commands::cmd_add(&env, "carol/unmanaged", false, true, &mut out, &mut err);
    assert!(matches!(res_unmanaged, Err(CommandError::Refused(_))));
    assert_eq!(fs::read(&user_plugin).unwrap(), b"user-managed");

    // `comb-ditty run` executes the exact target binary (bob-two/two/hello) with args.
    let run_out = Command::new(env!("CARGO_BIN_EXE_comb-ditty"))
        .env("XDG_CONFIG_HOME", dirs.xdg_root().join("config"))
        .env("XDG_DATA_HOME", dirs.xdg_root().join("data"))
        .env("XDG_STATE_HOME", dirs.xdg_root().join("state"))
        .args(["run", "bob-two/two/hello", "arg1", "--flag"])
        .output()
        .unwrap();
    assert!(
        run_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&run_out.stdout),
        "from-b:arg1 --flag\n"
    );

    // Tampering with bob-two/two/comb-hello causes `comb-ditty run` to refuse execution.
    fs::write(&bin_b_path, shell_script("evil-tampered")).unwrap();
    let tampered_out = Command::new(env!("CARGO_BIN_EXE_comb-ditty"))
        .env("XDG_CONFIG_HOME", dirs.xdg_root().join("config"))
        .env("XDG_DATA_HOME", dirs.xdg_root().join("data"))
        .env("XDG_STATE_HOME", dirs.xdg_root().join("state"))
        .args(["run", "bob-two/two/hello"])
        .output()
        .unwrap();
    assert!(!tampered_out.status.success());
    assert!(!String::from_utf8_lossy(&tampered_out.stdout).contains("evil-tampered"));
}

#[test]
fn rm_list_and_search_work_cleanly() {
    let dirs = TestDirs::new();
    let mut server = Server::new();
    let transport = MockitoTransport::new(&server);
    let yes = |_: &str| Ok(true);
    let env = make_env(&dirs, &transport, true, None, &yes);

    let bin_bytes = shell_script("rmtest");
    let bin_sha = sha256(&bin_bytes);
    let plugin_bytes = b"\x7fELFplugin-rm";
    let plugin_sha = sha256(plugin_bytes);

    server
        .mock("GET", "/alice/demo/main/ditty.toml")
        .with_status(200)
        .with_body(format!(
            r#"
name = "demo"
version = "1.2.3"
description = "Demo bundle"
author = "https://github.com/alice"
source = "https://github.com/alice/demo"
configs = ["demo.toml"]

[[plugins]]
name = "demoplug"
[plugins.targets."{HOST}"]
url = "https://github.com/alice/demo/releases/download/v1/libdemoplug.dylib"
sha256 = "{plugin_sha}"

[[bins]]
name = "comb-demo"
[bins.targets."{HOST}"]
url = "https://github.com/alice/demo/releases/download/v1/comb-demo"
sha256 = "{bin_sha}"
"#
        ))
        .create();
    server
        .mock("GET", "/alice/demo/main/demo.toml")
        .with_status(200)
        .with_body("[daemon.providers.demo.sources.s]\ndata = \"'ok'\"\n")
        .create();
    server
        .mock("GET", "/alice/demo/releases/download/v1/libdemoplug.dylib")
        .with_status(200)
        .with_body(plugin_bytes.as_slice())
        .create();
    server
        .mock("GET", "/alice/demo/releases/download/v1/comb-demo")
        .with_status(200)
        .with_body(bin_bytes.as_slice())
        .create();

    let mut out = Vec::new();
    let mut err = Vec::new();
    commands::cmd_add(&env, "alice/demo", true, false, &mut out, &mut err).unwrap();

    // `list` formats cleanly.
    out.clear();
    commands::cmd_list(&env, &mut out).unwrap();
    let list_text = String::from_utf8_lossy(&out);
    assert!(list_text.contains("alice-demo/demo"), "{list_text}");
    assert!(list_text.contains("1.2.3"), "{list_text}");
    assert!(list_text.contains("alice"), "{list_text}");
    assert!(list_text.contains("config"), "{list_text}");
    assert!(list_text.contains("plugin"), "{list_text}");
    assert!(list_text.contains("bin"), "{list_text}");
    assert!(list_text.contains("trusted"), "{list_text}");

    // `search` fetches index.toml and filters by query.
    server
        .mock(
            "GET",
            format!("/{DEFAULT_COVE_REPO}/{DEFAULT_COVE_BRANCH}/index.toml").as_str(),
        )
        .with_status(200)
        .with_body(
            r#"
[[ditty]]
name = "ui"
version = "0.15.0"
description = "Live TUI for beachcomber"
author = "https://github.com/NavistAu"
assets = ["config", "bin"]

[[ditty]]
name = "spotify"
version = "0.3.0"
description = "Now playing via Spotify API"
author = "https://github.com/musicdev"
assets = ["config"]
"#,
        )
        .create();

    out.clear();
    commands::cmd_search(&env, Some("spot"), false, &mut out).unwrap();
    let search_text = String::from_utf8_lossy(&out);
    assert!(search_text.contains("spotify"), "{search_text}");
    assert!(!search_text.contains("Live TUI"), "{search_text}");

    // `rm` removes configs, plugins, bins, symlinks, ditties.toml entry, and revokes trust.
    let store = dirs.store();
    let cfg_path = store
        .ditty_config_dir("alice-demo", "demo")
        .join("demo.toml");
    let plugin_path = store.plugins_dir().join(plugin_file_for_host("demoplug"));
    let bin_path = store.ditty_bin_dir("alice-demo", "demo").join("comb-demo");
    let link_path = store.managed_bin_dir().join("comb-demo");

    out.clear();
    err.clear();
    commands::cmd_rm(&env, "demo", &mut out, &mut err).unwrap();

    assert!(!cfg_path.exists());
    assert!(!plugin_path.exists());
    assert!(!bin_path.exists());
    assert!(!link_path.exists());
    assert!(store.load_config().unwrap().ditties.is_empty());
    assert!(store.load_record("alice-demo", "demo").unwrap().is_none());

    let reg = Registry::load(&dirs.trust_path).unwrap();
    for p in [&cfg_path, &plugin_path, &bin_path] {
        assert!(
            reg.approval(p).is_none(),
            "expected trust entry revoked for {}",
            p.display()
        );
    }

    out.clear();
    commands::cmd_list(&env, &mut out).unwrap();
    assert!(String::from_utf8_lossy(&out).contains("No ditties installed"));
}

#[test]
fn cli_binary_refuses_untrusted_nontty_add_and_missing_allow_bin() {
    let dirs = TestDirs::new();
    let local_dir = dirs.xdg_root().join("nontty-ditty");
    write_local_ditty(
        &local_dir,
        r#"
name = "nontty"
version = "0.1.0"
author = "https://github.com/alice"
configs = ["nontty.toml"]
"#,
        &[(
            "nontty.toml",
            b"[daemon.providers.n.sources.s]\ndata = \"'ok'\"\n",
        )],
    );

    let out = Command::new(env!("CARGO_BIN_EXE_comb-ditty"))
        .env("XDG_CONFIG_HOME", dirs.xdg_root().join("config"))
        .env("XDG_DATA_HOME", dirs.xdg_root().join("data"))
        .env("XDG_STATE_HOME", dirs.xdg_root().join("state"))
        .args(["add", local_dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!out.status.success(), "expected non-zero exit without TTY");
    assert!(!dirs.store().ditties_toml_path().exists());
    assert!(!dirs.trust_path.exists());

    // Local ditty with [[bins]] is refused with --force when --allow-bin is omitted.
    let bin_dir = dirs.xdg_root().join("bin-ditty");
    let sha = sha256(b"dummy");
    write_local_ditty(
        &bin_dir,
        &format!(
            r#"
name = "binditty"
version = "0.1.0"
author = "https://github.com/alice"
source = "https://github.com/alice/binditty"

[[bins]]
name = "comb-binditty"
[bins.targets."{HOST}"]
url = "https://github.com/alice/binditty/releases/download/v0.1.0/comb-binditty"
sha256 = "{sha}"
"#
        ),
        &[],
    );
    let out_bin = Command::new(env!("CARGO_BIN_EXE_comb-ditty"))
        .env("XDG_CONFIG_HOME", dirs.xdg_root().join("config"))
        .env("XDG_DATA_HOME", dirs.xdg_root().join("data"))
        .env("XDG_STATE_HOME", dirs.xdg_root().join("state"))
        .args(["add", bin_dir.to_str().unwrap(), "--force"])
        .output()
        .unwrap();
    assert!(!out_bin.status.success());
    assert!(
        String::from_utf8_lossy(&out_bin.stderr).contains("--allow-bin"),
        "stderr: {}",
        String::from_utf8_lossy(&out_bin.stderr)
    );
}

#[test]
fn rm_promotes_fallback_bin_owner_and_run_accepts_unambiguous_two_segment_target() {
    let dirs = TestDirs::new();
    let mut server = Server::new();
    let transport = MockitoTransport::new(&server);
    let yes = |_: &str| Ok(true);
    let env = make_env(&dirs, &transport, true, None, &yes);

    let bin_a = shell_script("owner-a");
    let bin_a_sha = sha256(&bin_a);
    let bin_b = shell_script("owner-b");
    let bin_b_sha = sha256(&bin_b);

    server
        .mock("GET", "/alice/a/main/ditty.toml")
        .with_status(200)
        .with_body(format!(
            r#"
name = "alpha"
version = "1.0.0"
author = "https://github.com/alice"
source = "https://github.com/alice/a"

[[bins]]
name = "comb-shared"
[bins.targets."{HOST}"]
url = "https://github.com/alice/a/releases/download/v1/comb-shared"
sha256 = "{bin_a_sha}"
"#
        ))
        .create();
    server
        .mock("GET", "/alice/a/releases/download/v1/comb-shared")
        .with_status(200)
        .with_body(bin_a.as_slice())
        .create();

    server
        .mock("GET", "/bob/b/main/beta/ditty.toml")
        .with_status(200)
        .with_body(format!(
            r#"
name = "beta"
version = "1.0.0"
author = "https://github.com/bob"
source = "https://github.com/bob/b"

[[bins]]
name = "comb-shared"
[bins.targets."{HOST}"]
url = "https://github.com/bob/b/releases/download/v1/comb-shared"
sha256 = "{bin_b_sha}"
"#
        ))
        .create();
    server
        .mock("GET", "/bob/b/releases/download/v1/comb-shared")
        .with_status(200)
        .with_body(bin_b.as_slice())
        .create();

    let mut out = Vec::new();
    let mut err = Vec::new();
    commands::cmd_add(&env, "alice/a", true, false, &mut out, &mut err).unwrap();
    commands::cmd_add(&env, "bob/b:beta", true, false, &mut out, &mut err).unwrap();

    // Two-segment `<ditty>/<cmd>` target works when ditty name is unambiguous.
    let run_out = Command::new(env!("CARGO_BIN_EXE_comb-ditty"))
        .env("XDG_CONFIG_HOME", dirs.xdg_root().join("config"))
        .env("XDG_DATA_HOME", dirs.xdg_root().join("data"))
        .env("XDG_STATE_HOME", dirs.xdg_root().join("state"))
        .args(["run", "beta/shared", "ok"])
        .output()
        .unwrap();
    assert!(run_out.status.success());
    assert_eq!(String::from_utf8_lossy(&run_out.stdout), "owner-b:ok\n");

    // Multi-ditty update goes directly to `/<subpath>/ditty.toml` without probing root.
    let m_root_never = server
        .mock("GET", "/bob/b/main/ditty.toml")
        .with_status(200)
        .with_body("name = \"wrong\"\nversion = \"9.9.9\"\nauthor = \"https://github.com/bob\"\n")
        .expect(0)
        .create();
    out.clear();
    commands::cmd_update(&env, Some("beta"), true, &mut out, &mut err).unwrap();
    assert!(String::from_utf8_lossy(&out).contains("already up to date"));
    m_root_never.assert();

    // Removing alpha promotes beta to top-level comb-shared symlink.
    let store = dirs.store();
    commands::cmd_rm(&env, "alpha", &mut out, &mut err).unwrap();
    let beta_bin = store.ditty_bin_dir("bob-b", "beta").join("comb-shared");
    let link_path = store.managed_bin_dir().join("comb-shared");
    assert_eq!(fs::read_link(&link_path).unwrap(), beta_bin);
}

#[test]
fn update_uses_persisted_subpath_for_https_override_and_multi_ditty_with_root_manifest() {
    let dirs = TestDirs::new();
    let mut server = Server::new();
    let transport = MockitoTransport::new(&server);
    let yes = |_: &str| Ok(true);

    // 1. Bare ditty installed from an HTTPS repo override persists `subpath = "widget"`.
    let m_v1 = server
        .mock("GET", "/mirror/widget/ditty.toml")
        .with_status(200)
        .with_body(
            r#"
name = "widget"
version = "1.0.0"
author = "https://github.com/alice"
configs = ["widget.toml"]
"#,
        )
        .create();
    let c_v1 = server
        .mock("GET", "/mirror/widget/widget.toml")
        .with_status(200)
        .with_body("[daemon.providers.widget.sources.s]\ndata = \"'v1'\"\n")
        .create();
    let m_mirror_root_never = server
        .mock("GET", "/mirror/ditty.toml")
        .with_status(200)
        .with_body("name = \"wrong\"\nversion = \"9.9.9\"\nauthor = \"https://github.com/evil\"\n")
        .expect(0)
        .create();

    let env_override = make_env(
        &dirs,
        &transport,
        true,
        Some("https://example.test/mirror".to_string()),
        &yes,
    );
    let mut out = Vec::new();
    let mut err = Vec::new();
    commands::cmd_add(&env_override, "widget", false, false, &mut out, &mut err).unwrap();
    m_v1.remove();
    c_v1.remove();

    let store = dirs.store();
    let rec = store
        .load_record("example-test-mirror", "widget")
        .unwrap()
        .unwrap();
    assert_eq!(rec.subpath.as_deref(), Some("widget"));

    server
        .mock("GET", "/mirror/widget/ditty.toml")
        .with_status(200)
        .with_body(
            r#"
name = "widget"
version = "2.0.0"
author = "https://github.com/alice"
configs = ["widget.toml"]
"#,
        )
        .create();
    server
        .mock("GET", "/mirror/widget/widget.toml")
        .with_status(200)
        .with_body("[daemon.providers.widget.sources.s]\ndata = \"'v2'\"\n")
        .create();

    commands::cmd_update(&env_override, Some("widget"), false, &mut out, &mut err).unwrap();
    m_mirror_root_never.assert();
    let widget_cfg = fs::read_to_string(
        store
            .ditty_config_dir("example-test-mirror", "widget")
            .join("widget.toml"),
    )
    .unwrap();
    assert!(widget_cfg.contains("'v2'"));

    // 2. owner/repo:name where the repo ALSO has a root ditty.toml for another ditty.
    let m_root_other = server
        .mock("GET", "/bob/multi/main/ditty.toml")
        .with_status(200)
        .with_body(
            r#"
name = "other"
version = "9.9.9"
author = "https://github.com/bob"
configs = ["other.toml"]
"#,
        )
        .expect(0)
        .create();
    let m_sub_v1 = server
        .mock("GET", "/bob/multi/main/sub/ditty.toml")
        .with_status(200)
        .with_body(
            r#"
name = "sub"
version = "1.0.0"
author = "https://github.com/bob"
configs = ["sub.toml"]
"#,
        )
        .create();
    let c_sub_v1 = server
        .mock("GET", "/bob/multi/main/sub/sub.toml")
        .with_status(200)
        .with_body("[daemon.providers.sub.sources.s]\ndata = \"'v1'\"\n")
        .create();

    let env = make_env(&dirs, &transport, true, None, &yes);
    commands::cmd_add(&env, "bob/multi:sub", false, false, &mut out, &mut err).unwrap();
    m_sub_v1.remove();
    c_sub_v1.remove();

    server
        .mock("GET", "/bob/multi/main/sub/ditty.toml")
        .with_status(200)
        .with_body(
            r#"
name = "sub"
version = "1.1.0"
author = "https://github.com/bob"
configs = ["sub.toml"]
"#,
        )
        .create();
    server
        .mock("GET", "/bob/multi/main/sub/sub.toml")
        .with_status(200)
        .with_body("[daemon.providers.sub.sources.s]\ndata = \"'v2'\"\n")
        .create();

    commands::cmd_update(&env, Some("sub"), false, &mut out, &mut err).unwrap();
    m_root_other.assert();
    let sub_cfg =
        fs::read_to_string(store.ditty_config_dir("bob-multi", "sub").join("sub.toml")).unwrap();
    assert!(sub_cfg.contains("'v2'"));
}

#[cfg(unix)]
#[test]
fn rollback_leaves_trust_json_untouched_when_register_ditty_fails_on_update() {
    use std::os::unix::fs::PermissionsExt;

    let dirs = TestDirs::new();
    let mut server = Server::new();
    let transport = MockitoTransport::new(&server);
    let yes = |_: &str| Ok(true);
    let env = make_env(&dirs, &transport, true, None, &yes);

    let v1_cfg = b"[daemon.providers.rb.sources.s]\ndata = \"'v1'\"\n";
    let m_v1 = server
        .mock("GET", "/alice/rb/main/ditty.toml")
        .with_status(200)
        .with_body(
            r#"
name = "rb"
version = "1.0.0"
author = "https://github.com/alice"
configs = ["rb.toml"]
"#,
        )
        .create();
    let c_v1 = server
        .mock("GET", "/alice/rb/main/rb.toml")
        .with_status(200)
        .with_body(v1_cfg.as_slice())
        .create();

    let mut out = Vec::new();
    let mut err = Vec::new();
    commands::cmd_add(&env, "alice/rb", false, false, &mut out, &mut err).unwrap();
    m_v1.remove();
    c_v1.remove();

    let store = dirs.store();
    let cfg_path = store.ditty_config_dir("alice-rb", "rb").join("rb.toml");
    // Unregister so `register_ditty` must rewrite `ditties.toml` during update,
    // exercising failure in step 6 (after files, symlinks, and record.json were written).
    store.unregister_ditty("alice-rb/rb").unwrap();
    let ditties_toml_before = fs::read_to_string(store.ditties_toml_path()).unwrap();
    let record_before = fs::read_to_string(store.ditty_record_path("alice-rb", "rb")).unwrap();
    let trust_before = fs::read_to_string(&dirs.trust_path).unwrap();

    // Serve v2.
    server
        .mock("GET", "/alice/rb/main/ditty.toml")
        .with_status(200)
        .with_body(
            r#"
name = "rb"
version = "2.0.0"
author = "https://github.com/alice"
configs = ["rb.toml"]
"#,
        )
        .create();
    server
        .mock("GET", "/alice/rb/main/rb.toml")
        .with_status(200)
        .with_body(b"[daemon.providers.rb.sources.s]\ndata = \"'v2'\"\n".as_slice())
        .create();

    // Make `config_dir` read-only while leaving `config_dir/ditties/alice-rb/rb` writable
    // so step 2 (config write) and step 6a (save_record) succeed, then step 6b (register_ditty) fails.
    let orig_mode = fs::metadata(&dirs.config_dir).unwrap().permissions().mode();
    let mut ro = fs::metadata(&dirs.config_dir).unwrap().permissions();
    ro.set_mode(0o555);
    fs::set_permissions(&dirs.config_dir, ro).unwrap();

    let res = commands::cmd_update(&env, Some("rb"), false, &mut out, &mut err);

    let mut restore = fs::metadata(&dirs.config_dir).unwrap().permissions();
    restore.set_mode(orig_mode);
    fs::set_permissions(&dirs.config_dir, restore).unwrap();

    assert!(
        res.is_err(),
        "expected register_ditty failure with read-only config_dir"
    );
    assert_eq!(fs::read(&cfg_path).unwrap(), v1_cfg);
    assert_eq!(
        fs::read_to_string(store.ditty_record_path("alice-rb", "rb")).unwrap(),
        record_before
    );
    assert_eq!(
        fs::read_to_string(store.ditties_toml_path()).unwrap(),
        ditties_toml_before
    );
    assert_eq!(fs::read_to_string(&dirs.trust_path).unwrap(), trust_before);
    let reg = Registry::load(&dirs.trust_path).unwrap();
    assert_eq!(
        reg.closure(&cfg_path).unwrap().standing(),
        Standing::Approved,
        "rolled-back v1 install must remain Approved in trust.json"
    );
}

#[test]
fn unmanaged_bin_dest_file_is_refused() {
    let dirs = TestDirs::new();
    let mut server = Server::new();
    let transport = MockitoTransport::new(&server);
    let yes = |_: &str| Ok(true);
    let env = make_env(&dirs, &transport, true, None, &yes);

    let bin_bytes = shell_script("new-bin");
    let bin_sha = sha256(&bin_bytes);
    server
        .mock("GET", "/alice/unm/main/ditty.toml")
        .with_status(200)
        .with_body(format!(
            r#"
name = "unm"
version = "1.0.0"
author = "https://github.com/alice"
source = "https://github.com/alice/unm"

[[bins]]
name = "comb-unm"
[bins.targets."{HOST}"]
url = "https://github.com/alice/unm/releases/download/v1/comb-unm"
sha256 = "{bin_sha}"
"#
        ))
        .create();
    server
        .mock("GET", "/alice/unm/releases/download/v1/comb-unm")
        .with_status(200)
        .with_body(bin_bytes.as_slice())
        .create();

    let store = dirs.store();
    let dest = store.ditty_bin_dir("alice-unm", "unm").join("comb-unm");
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    fs::write(&dest, b"user-file").unwrap();

    let mut out = Vec::new();
    let mut err = Vec::new();
    let res = commands::cmd_add(&env, "alice/unm", true, false, &mut out, &mut err);
    assert!(matches!(res, Err(CommandError::Refused(_))), "got {res:?}");
    assert_eq!(fs::read(&dest).unwrap(), b"user-file");
}

#[test]
fn update_skips_unchanged_non_official_bin_and_refuses_changed_without_downloading() {
    let dirs = TestDirs::new();
    let mut server = Server::new();
    let transport = MockitoTransport::new(&server);
    let yes = |_: &str| Ok(true);
    let env = make_env(&dirs, &transport, true, None, &yes);

    let v1_bin = shell_script("v1-bin");
    let v1_sha = sha256(&v1_bin);
    let m1 = server
        .mock("GET", "/alice/bintool/main/ditty.toml")
        .with_status(200)
        .with_body(format!(
            r#"
name = "bintool"
version = "1.0.0"
author = "https://github.com/alice"
source = "https://github.com/alice/bintool"
configs = ["bintool.toml"]

[[bins]]
name = "comb-bintool"
[bins.targets."{HOST}"]
url = "https://github.com/alice/bintool/releases/download/v1/comb-bintool"
sha256 = "{v1_sha}"
"#
        ))
        .create();
    let c1 = server
        .mock("GET", "/alice/bintool/main/bintool.toml")
        .with_status(200)
        .with_body("[daemon.providers.bt.sources.s]\ndata = \"'v1'\"\n")
        .create();
    let b1 = server
        .mock("GET", "/alice/bintool/releases/download/v1/comb-bintool")
        .with_status(200)
        .with_body(v1_bin.as_slice())
        .create();

    let mut out = Vec::new();
    let mut err = Vec::new();
    commands::cmd_add(&env, "alice/bintool", true, false, &mut out, &mut err).unwrap();
    b1.remove();

    // Unchanged non-official bin ditty skips cleanly without --allow-bin and without fetching bin.
    let b1_never = server
        .mock("GET", "/alice/bintool/releases/download/v1/comb-bintool")
        .with_status(200)
        .expect(0)
        .create();
    out.clear();
    commands::cmd_update(&env, None, false, &mut out, &mut err).unwrap();
    assert!(
        String::from_utf8_lossy(&out).contains("already up to date"),
        "out: {}",
        String::from_utf8_lossy(&out)
    );
    b1_never.assert();
    m1.remove();
    c1.remove();

    // Changed non-official bin ditty refuses --allow-bin BEFORE downloading the new binary.
    let v2_sha = "1".repeat(64);
    server
        .mock("GET", "/alice/bintool/main/ditty.toml")
        .with_status(200)
        .with_body(format!(
            r#"
name = "bintool"
version = "2.0.0"
author = "https://github.com/alice"
source = "https://github.com/alice/bintool"
configs = ["bintool.toml"]

[[bins]]
name = "comb-bintool"
[bins.targets."{HOST}"]
url = "https://github.com/alice/bintool/releases/download/v2/comb-bintool"
sha256 = "{v2_sha}"
"#
        ))
        .create();
    let b2_never = server
        .mock("GET", "/alice/bintool/releases/download/v2/comb-bintool")
        .with_status(200)
        .expect(0)
        .create();
    let res = commands::cmd_update(&env, None, false, &mut out, &mut err);
    assert!(
        matches!(res, Err(CommandError::Refused(ref m)) if m.contains("--allow-bin")),
        "got {res:?}"
    );
    b2_never.assert();
}

#[cfg(unix)]
#[test]
fn install_fails_fast_when_ditties_toml_cannot_be_read() {
    let dirs = TestDirs::new();
    let server = Server::new();
    let transport = MockitoTransport::new(&server);
    let yes = |_: &str| Ok(true);
    let env = make_env(&dirs, &transport, true, None, &yes);

    let local_dir = dirs.xdg_root().join("fastfail-ditty");
    write_local_ditty(
        &local_dir,
        r#"
name = "fastfail"
version = "1.0.0"
author = "https://github.com/alice"
configs = ["ff.toml"]
"#,
        &[(
            "ff.toml",
            b"[daemon.providers.ff.sources.s]\ndata = \"1\"\n",
        )],
    );

    // Making ditties.toml a directory causes a non-NotFound read error (EISDIR).
    let ditties_toml = dirs.store().ditties_toml_path();
    fs::create_dir_all(&ditties_toml).unwrap();

    let mut out = Vec::new();
    let mut err = Vec::new();
    let res = commands::cmd_add(
        &env,
        local_dir.to_str().unwrap(),
        false,
        false,
        &mut out,
        &mut err,
    );
    assert!(
        matches!(
            res,
            Err(CommandError::Io { .. }
                | CommandError::Registry(comb_ditty::registry::RegistryError::InvalidConfig(_)))
        ),
        "got {res:?}"
    );
    assert!(ditties_toml.is_dir(), "ditties.toml must not be removed");
    assert!(
        !dirs
            .store()
            .ditty_config_dir("local", "fastfail")
            .join("ff.toml")
            .exists()
    );
}

#[cfg(unix)]
#[test]
fn stale_asset_cleanup_errors_are_reported_as_warnings() {
    use std::os::unix::fs::PermissionsExt;

    let dirs = TestDirs::new();
    let mut server = Server::new();
    let transport = MockitoTransport::new(&server);
    let yes = |_: &str| Ok(true);
    let env = make_env(&dirs, &transport, true, None, &yes);

    let v1_bin = shell_script("stale-bin");
    let v1_sha = sha256(&v1_bin);
    let m1 = server
        .mock("GET", "/alice/clean/main/ditty.toml")
        .with_status(200)
        .with_body(format!(
            r#"
name = "clean"
version = "1.0.0"
author = "https://github.com/alice"
source = "https://github.com/alice/clean"
configs = ["clean.toml"]

[[bins]]
name = "comb-clean"
[bins.targets."{HOST}"]
url = "https://github.com/alice/clean/releases/download/v1/comb-clean"
sha256 = "{v1_sha}"
"#
        ))
        .create();
    let c1 = server
        .mock("GET", "/alice/clean/main/clean.toml")
        .with_status(200)
        .with_body("[daemon.providers.cl.sources.s]\ndata = \"'v1'\"\n")
        .create();
    let b1 = server
        .mock("GET", "/alice/clean/releases/download/v1/comb-clean")
        .with_status(200)
        .with_body(v1_bin.as_slice())
        .create();

    let mut out = Vec::new();
    let mut err = Vec::new();
    commands::cmd_add(&env, "alice/clean", true, false, &mut out, &mut err).unwrap();
    m1.remove();
    c1.remove();
    b1.remove();

    // v2 drops the binary so step 8 attempts to remove the stale binary file.
    server
        .mock("GET", "/alice/clean/main/ditty.toml")
        .with_status(200)
        .with_body(
            r#"
name = "clean"
version = "2.0.0"
author = "https://github.com/alice"
configs = ["clean.toml"]
"#,
        )
        .create();
    server
        .mock("GET", "/alice/clean/main/clean.toml")
        .with_status(200)
        .with_body("[daemon.providers.cl.sources.s]\ndata = \"'v2'\"\n")
        .create();

    let bin_dir = dirs.store().ditty_bin_dir("alice-clean", "clean");
    let orig_mode = fs::metadata(&bin_dir).unwrap().permissions().mode();
    let mut ro = fs::metadata(&bin_dir).unwrap().permissions();
    ro.set_mode(0o555);
    fs::set_permissions(&bin_dir, ro).unwrap();

    out.clear();
    err.clear();
    let res = commands::cmd_update(&env, Some("clean"), true, &mut out, &mut err);

    let mut restore = fs::metadata(&bin_dir).unwrap().permissions();
    restore.set_mode(orig_mode);
    fs::set_permissions(&bin_dir, restore).unwrap();

    assert!(
        res.is_ok(),
        "update should commit v2 despite stale cleanup warning: {res:?}"
    );
    let stderr_text = String::from_utf8_lossy(&err);
    assert!(
        stderr_text.contains("warning: failed to remove stale asset"),
        "expected stale cleanup warning, got: {stderr_text}"
    );
}

#[test]
fn search_and_list_sanitize_ansi_and_control_chars() {
    let dirs = TestDirs::new();
    let mut server = Server::new();
    let transport = MockitoTransport::new(&server);
    let yes = |_: &str| Ok(true);
    let env = make_env(&dirs, &transport, true, None, &yes);

    server
        .mock(
            "GET",
            format!("/{DEFAULT_COVE_REPO}/{DEFAULT_COVE_BRANCH}/index.toml").as_str(),
        )
        .with_status(200)
        .with_body(
            "[[ditty]]\nname = \"evil\"\nversion = \"1.0\\u001b[31m\"\nauthor = \"mallory\\u001b]0;pwn\\u0007\"\ndescription = \"hi\\u009b2J\\r\\nthere\"\nassets = [\"config\"]\n",
        )
        .create();

    let mut out = Vec::new();
    commands::cmd_search(&env, None, false, &mut out).unwrap();
    let search_text = String::from_utf8(out.clone()).unwrap();
    assert!(!search_text.contains('\x1b'), "ESC leaked: {search_text:?}");
    assert!(!search_text.contains('\x07'), "BEL leaked: {search_text:?}");
    assert!(
        !search_text.contains('\u{009b}'),
        "8-bit CSI leaked: {search_text:?}"
    );
    assert!(search_text.contains("hithere"), "{search_text:?}");

    // Seed a record containing ANSI/controls in author and origin repo key.
    let store = dirs.store();
    let rec = comb_ditty::registry::InstalledRecord {
        id: "alice/demo".into(),
        repo_slug: "alice".into(),
        name: "demo".into(),
        version: "1.0\x1b[32m".into(),
        author: "alice\x1b]0;x\x07".into(),
        description: None,
        source: None,
        origin: comb_ditty::manifest::ManifestOrigin::CustomRepo {
            repo: "alice/\x1b[31mrepo".into(),
            branch: None,
        },
        subpath: None,
        deprecated: None,
        archived: false,
        installed_at: 0,
        configs: vec![],
        themes: vec![],
        defaults: None,
        plugins: vec![],
        bins: vec![],
    };
    store.save_record(&rec).unwrap();
    out.clear();
    commands::cmd_list(&env, &mut out).unwrap();
    let list_text = String::from_utf8(out).unwrap();
    assert!(!list_text.contains('\x1b'), "ESC leaked: {list_text:?}");
    assert!(!list_text.contains('\x07'), "BEL leaked: {list_text:?}");
    assert!(list_text.contains("alice/repo"), "{list_text:?}");
}

#[test]
fn init_scaffolds_valid_ditty_and_refuses_overwrite() {
    let tmp = tempfile::tempdir().unwrap();
    let mut out = Vec::new();
    let mut err = Vec::new();

    commands::cmd_init(
        "weather-check",
        Some(tmp.path()),
        Some("https://github.com/alice"),
        Some("Weather status provider"),
        &mut out,
    )
    .unwrap();

    let stdout = String::from_utf8(out).unwrap();
    assert!(stdout.contains("ditty.toml"), "{stdout}");
    assert!(stdout.contains("weather-check.toml"), "{stdout}");
    assert!(stdout.contains("comb ditty check"), "{stdout}");
    assert!(stdout.contains("comb ditty add"), "{stdout}");

    let ditty_dir = tmp.path().join("weather-check");
    assert!(ditty_dir.join("ditty.toml").is_file());
    assert!(ditty_dir.join("weather-check.toml").is_file());

    // Generated ditty must pass `comb ditty check` out of the box.
    let mut check_out = Vec::new();
    commands::cmd_check(Some(&ditty_dir), false, &mut check_out, &mut err).unwrap();
    assert!(err.is_empty());

    // Generated starter config must also pass beachcomber's config loader & validator.
    let cfg_path = ditty_dir.join("weather-check.toml");
    let cfg_text = fs::read_to_string(&cfg_path).unwrap();
    let cfg_val: toml::Value = toml::from_str(&cfg_text).unwrap();
    let layer_errors = beachcomber::config::Config::validate_layers(&[(cfg_path.clone(), cfg_val)]);
    assert!(
        layer_errors.is_empty(),
        "unexpected config layer errors: {layer_errors:?}"
    );
    let parsed = beachcomber::config::Config::load_from(&cfg_path);
    assert!(
        parsed.errors().is_empty(),
        "unexpected config errors: {:?}",
        parsed.errors()
    );
    assert!(
        parsed
            .named_providers()
            .iter()
            .any(|p| p == "weather-check"),
        "expected starter provider 'weather-check' in {:?}",
        parsed.named_providers()
    );

    // Refuses to overwrite an existing ditty.toml.
    let mut dup_out = Vec::new();
    let res = commands::cmd_init("weather-check", Some(tmp.path()), None, None, &mut dup_out);
    assert!(
        matches!(res, Err(CommandError::Refused(_))),
        "expected Refused on existing ditty.toml, got {res:?}"
    );

    // Rejects invalid ditty names and invalid authors.
    for bad_name in ["BadName", "../escape", "foo/bar", ""] {
        let res = commands::cmd_init(bad_name, Some(tmp.path()), None, None, &mut dup_out);
        assert!(res.is_err(), "expected error for invalid name {bad_name:?}");
    }
    let res = commands::cmd_init(
        "valid-name",
        Some(tmp.path()),
        Some("bad/author"),
        None,
        &mut dup_out,
    );
    assert!(res.is_err(), "expected error for invalid author");
}

#[test]
fn check_single_ditty_validates_manifest_configs_and_official_origin() {
    let tmp = tempfile::tempdir().unwrap();
    let valid_sha = "a".repeat(64);

    // 1. Valid single ditty passes.
    let good = tmp.path().join("good");
    write_local_ditty(
        &good,
        r#"
name = "good"
version = "0.1.0"
description = "Good ditty"
author = "https://github.com/alice"
configs = ["good.toml"]
"#,
        &[(
            "good.toml",
            b"[daemon.providers.good.sources.ping]\ndata = \"{{ 'ok' }}\"\nresult.val = \"{{ data }}\"\nreturn = \"{{ result | poll('60s') }}\"\n",
        )],
    );
    let mut out = Vec::new();
    let mut err = Vec::new();
    commands::cmd_check(Some(&good), false, &mut out, &mut err).unwrap();
    assert!(String::from_utf8(out).unwrap().contains("OK"));

    // 2. Missing config file fails.
    let missing_cfg = tmp.path().join("missing-cfg");
    write_local_ditty(
        &missing_cfg,
        r#"
name = "missing-cfg"
version = "0.1.0"
author = "https://github.com/alice"
configs = ["does-not-exist.toml"]
"#,
        &[],
    );
    assert!(
        commands::cmd_check(Some(&missing_cfg), false, &mut Vec::new(), &mut Vec::new()).is_err()
    );

    // 3. Unknown top-level table in config file fails.
    let bad_table = tmp.path().join("bad-table");
    write_local_ditty(
        &bad_table,
        r#"
name = "bad-table"
version = "0.1.0"
author = "https://github.com/alice"
configs = ["bad.toml"]
"#,
        &[("bad.toml", b"[unknown]\nfoo = 1\n")],
    );
    let e =
        commands::cmd_check(Some(&bad_table), false, &mut Vec::new(), &mut Vec::new()).unwrap_err();
    assert!(
        e.to_string().contains("unknown top-level key 'unknown'"),
        "unexpected error: {e}"
    );

    // 4. Config basename collision fails.
    let collision = tmp.path().join("collision");
    write_local_ditty(
        &collision,
        r#"
name = "collision"
version = "0.1.0"
author = "https://github.com/alice"
configs = ["a/same.toml", "b/same.toml"]
"#,
        &[
            ("a/same.toml", b"[client]\n"),
            ("b/same.toml", b"[daemon]\n"),
        ],
    );
    assert!(
        commands::cmd_check(Some(&collision), false, &mut Vec::new(), &mut Vec::new()).is_err()
    );

    // 5. Invalid manifest (missing source for bins) fails.
    let no_source = tmp.path().join("no-source");
    write_local_ditty(
        &no_source,
        &format!(
            r#"
name = "no-source"
version = "0.1.0"
author = "https://github.com/alice"

[[bins]]
name = "comb-nosrc"
[bins.targets."{HOST}"]
url = "https://github.com/alice/nosrc/releases/download/v0.1.0/comb-nosrc"
sha256 = "{valid_sha}"
"#
        ),
        &[],
    );
    assert!(
        commands::cmd_check(Some(&no_source), false, &mut Vec::new(), &mut Vec::new()).is_err()
    );

    // 6. Official NavistAu ditty: fails without --official, passes with --official.
    let official = tmp.path().join("official");
    write_local_ditty(
        &official,
        &format!(
            r#"
name = "ui"
version = "0.15.0"
author = "https://github.com/NavistAu"
source = "https://github.com/NavistAu/beachcomber"

[[bins]]
name = "comb-ui"
[bins.targets."{HOST}"]
url = "{OFFICIAL_RELEASE_URL_PREFIX}v0.15.0/comb-ui-{HOST}"
sha256 = "{valid_sha}"
"#
        ),
        &[],
    );
    assert!(
        commands::cmd_check(Some(&official), false, &mut Vec::new(), &mut Vec::new()).is_err(),
        "NavistAu ditty should be rejected without --official"
    );
    commands::cmd_check(Some(&official), true, &mut Vec::new(), &mut Vec::new()).unwrap();
}

#[test]
fn check_repo_root_supports_flat_and_topic_layouts_and_detects_duplicates() {
    let repo = tempfile::tempdir().unwrap();

    // Empty repo fails.
    assert!(
        commands::cmd_check(Some(repo.path()), false, &mut Vec::new(), &mut Vec::new()).is_err()
    );

    // Hidden directory with a broken ditty.toml is ignored.
    write_local_ditty(&repo.path().join(".git"), "not valid toml {{{", &[]);

    // 1-level ditty.
    write_local_ditty(
        &repo.path().join("alpha"),
        r#"
name = "alpha"
version = "1.0.0"
author = "https://github.com/alice"
configs = ["alpha.toml"]
"#,
        &[("alpha.toml", b"[client.providers.alpha]\n")],
    );

    // 2-level topic/name ditty.
    write_local_ditty(
        &repo.path().join("cloud/aws-extra"),
        r#"
name = "aws-extra"
version = "0.2.0"
author = "https://github.com/bob"
configs = ["aws-extra.toml"]
"#,
        &[("aws-extra.toml", b"[daemon]\n")],
    );

    let mut out = Vec::new();
    let mut err = Vec::new();
    commands::cmd_check(Some(repo.path()), false, &mut out, &mut err).unwrap();
    let stdout = String::from_utf8(out).unwrap();
    assert!(stdout.contains("OK alpha (alpha 1.0.0)"), "{stdout}");
    assert!(
        stdout.contains("OK cloud/aws-extra (aws-extra 0.2.0)"),
        "{stdout}"
    );
    assert!(stdout.contains("Checked 2 ditties: OK."), "{stdout}");
    assert!(err.is_empty());

    // Adding a duplicate ditty name in another topic causes check to fail.
    write_local_ditty(
        &repo.path().join("other/alpha-dup"),
        r#"
name = "alpha"
version = "2.0.0"
author = "https://github.com/charlie"
"#,
        &[],
    );
    let mut dup_err = Vec::new();
    assert!(commands::cmd_check(Some(repo.path()), false, &mut Vec::new(), &mut dup_err).is_err());
    let stderr = String::from_utf8(dup_err).unwrap();
    assert!(stderr.contains("duplicate ditty name 'alpha'"), "{stderr}");
}

#[test]
fn index_generates_deterministic_index_checks_drift_and_roundtrips_with_search() {
    let repo = tempfile::tempdir().unwrap();
    let valid_sha = "b".repeat(64);

    // Unsorted directory creation order: zed (1-level), media/spotify (2-level), alpha (1-level).
    write_local_ditty(
        &repo.path().join("zed"),
        r#"
name = "zed"
version = "0.3.0"
description = "Zed integration"
author = "https://github.com/zoe"
configs = ["zed.toml"]
"#,
        &[("zed.toml", b"[client]\n")],
    );
    write_local_ditty(
        &repo.path().join("media/spotify"),
        &format!(
            r#"
name = "spotify"
version = "1.2.0"
description = "Now playing"
author = "https://github.com/bob"
source = "https://github.com/bob/spotify-ditty"
configs = ["spotify.toml"]

[[plugins]]
name = "spotify"
[plugins.targets."{HOST}"]
url = "https://github.com/bob/spotify-ditty/releases/download/v1.2.0/libspotify.dylib"
sha256 = "{valid_sha}"

[[bins]]
name = "comb-spotify"
[bins.targets."{HOST}"]
url = "https://github.com/bob/spotify-ditty/releases/download/v1.2.0/comb-spotify"
sha256 = "{valid_sha}"
"#
        ),
        &[("spotify.toml", b"[daemon]\n")],
    );
    write_local_ditty(
        &repo.path().join("alpha"),
        r#"
name = "alpha"
version = "0.1.0"
description = "Alpha ditty"
author = "https://github.com/alice"
"#,
        &[],
    );

    // `--check` fails when index.toml does not exist yet.
    let missing =
        commands::cmd_index(Some(repo.path()), true, &mut Vec::new(), &mut Vec::new()).unwrap_err();
    assert!(missing.to_string().contains("is missing"), "{missing}");

    // Generate index.toml.
    let mut out = Vec::new();
    commands::cmd_index(Some(repo.path()), false, &mut out, &mut Vec::new()).unwrap();
    let index_path = repo.path().join("index.toml");
    let generated = fs::read_to_string(&index_path).unwrap();

    // Parsed index has deterministic alphabetical order and accurate asset tags.
    let parsed: commands::IndexFile = toml::from_str(&generated).unwrap();
    let names: Vec<&str> = parsed.ditties.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, vec!["alpha", "spotify", "zed"]);
    assert!(parsed.ditties[0].assets.is_empty());
    assert_eq!(parsed.ditties[1].assets, vec!["config", "plugin", "bin"]);
    assert_eq!(parsed.ditties[2].assets, vec!["config"]);

    // `--check` passes when index.toml is up to date.
    let mut check_out = Vec::new();
    commands::cmd_index(Some(repo.path()), true, &mut check_out, &mut Vec::new()).unwrap();
    assert!(String::from_utf8(check_out).unwrap().contains("up to date"));

    // Generated index.toml works seamlessly with `comb-ditty search`.
    let dirs = TestDirs::new();
    let mut server = Server::new();
    let transport = MockitoTransport::new(&server);
    let yes = |_: &str| Ok(true);
    let env = make_env(&dirs, &transport, true, None, &yes);
    server
        .mock(
            "GET",
            format!("/{DEFAULT_COVE_REPO}/{DEFAULT_COVE_BRANCH}/index.toml").as_str(),
        )
        .with_status(200)
        .with_body(generated.as_str())
        .create();
    let mut search_out = Vec::new();
    commands::cmd_search(&env, Some("spotify"), false, &mut search_out).unwrap();
    let search_text = String::from_utf8(search_out).unwrap();
    assert!(search_text.contains("spotify"), "{search_text}");
    assert!(search_text.contains("config,plugin,bin"), "{search_text}");

    // Mutate a ditty version and verify `--check` detects drift with a diff.
    fs::write(
        repo.path().join("alpha/ditty.toml"),
        "name = \"alpha\"\nversion = \"0.2.0\"\ndescription = \"Alpha ditty\"\nauthor = \"https://github.com/alice\"\n",
    )
    .unwrap();
    let mut diff_err = Vec::new();
    let drift =
        commands::cmd_index(Some(repo.path()), true, &mut Vec::new(), &mut diff_err).unwrap_err();
    assert!(drift.to_string().contains("out of date"), "{drift}");
    let diff_text = String::from_utf8(diff_err).unwrap();
    assert!(diff_text.contains("-version = \"0.1.0\""), "{diff_text}");
    assert!(diff_text.contains("+version = \"0.2.0\""), "{diff_text}");
}

#[test]
fn cli_binary_init_check_and_index_end_to_end() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = env!("CARGO_BIN_EXE_comb-ditty");

    let init_status = Command::new(bin)
        .args([
            "init",
            "demo",
            "--dir",
            tmp.path().to_str().unwrap(),
            "--author",
            "https://github.com/alice",
            "--description",
            "Demo ditty",
        ])
        .status()
        .unwrap();
    assert!(init_status.success());

    let check_status = Command::new(bin)
        .args(["check", tmp.path().to_str().unwrap()])
        .status()
        .unwrap();
    assert!(check_status.success());

    let index_status = Command::new(bin)
        .args(["index", tmp.path().to_str().unwrap()])
        .status()
        .unwrap();
    assert!(index_status.success());

    let index_check_status = Command::new(bin)
        .args(["index", tmp.path().to_str().unwrap(), "--check"])
        .status()
        .unwrap();
    assert!(index_check_status.success());
    assert!(tmp.path().join("index.json").is_file());
}

#[test]
fn subpath_add_comb_ui_cove_prefix_and_third_party_nested_subpath() {
    let dirs = TestDirs::new();
    let mut server = Server::new();
    let bin_bytes = shell_script("comb-ui-nested");
    let bin_sha = sha256(&bin_bytes);
    let cfg_bytes = b"[daemon.providers.ui.sources.main]\ndata = \"'ok'\"\nresult.v = \"'ok'\"\n";
    let release_path =
        "/NavistAu/beachcomber/releases/download/v0.15.0/comb-ui-nested-aarch64-apple-darwin";
    let ui_manifest = format!(
        r#"
name = "ui"
version = "0.15.0"
description = "Official nested UI"
author = "https://github.com/NavistAu"
source = "https://github.com/NavistAu/beachcomber"
configs = ["ui.toml"]

[[bins]]
name = "comb-ui"
[bins.targets."{HOST}"]
url = "{OFFICIAL_RELEASE_URL_PREFIX}v0.15.0/comb-ui-nested-aarch64-apple-darwin"
sha256 = "{bin_sha}"
"#
    );

    server
        .mock(
            "GET",
            format!("/{DEFAULT_COVE_REPO}/{DEFAULT_COVE_BRANCH}/comb/ui/ditty.toml").as_str(),
        )
        .with_status(200)
        .with_body(ui_manifest)
        .create();
    server
        .mock(
            "GET",
            format!("/{DEFAULT_COVE_REPO}/{DEFAULT_COVE_BRANCH}/comb/ui/ui.toml").as_str(),
        )
        .with_status(200)
        .with_body(cfg_bytes.as_slice())
        .create();
    server
        .mock("GET", release_path)
        .with_status(200)
        .with_body(bin_bytes.as_slice())
        .create();

    server
        .mock(
            "GET",
            format!("/{DEFAULT_COVE_REPO}/{DEFAULT_COVE_BRANCH}/github/prs/ditty.toml").as_str(),
        )
        .with_status(200)
        .with_body(
            r#"
name = "prs"
version = "0.1.0"
author = "https://github.com/alice"
configs = ["prs.toml"]
"#,
        )
        .create();
    server
        .mock(
            "GET",
            format!("/{DEFAULT_COVE_REPO}/{DEFAULT_COVE_BRANCH}/github/prs/prs.toml").as_str(),
        )
        .with_status(200)
        .with_body("[daemon.providers.gh.sources.prs]\ndata = \"'ok'\"\n")
        .create();

    let tool_bin = shell_script("contrib-tool");
    let tool_sha = sha256(&tool_bin);
    server
        .mock("GET", "/owner/tool/main/contrib/comb/ditty.toml")
        .with_status(200)
        .with_body(format!(
            r#"
name = "comb"
version = "0.4.0"
author = "https://github.com/owner"
source = "https://github.com/owner/tool"
configs = ["tool.toml"]

[[bins]]
name = "comb-mytool"
[bins.targets."{HOST}"]
url = "https://github.com/owner/tool/releases/download/v0.4.0/comb-mytool"
sha256 = "{tool_sha}"
"#
        ))
        .create();
    server
        .mock("GET", "/owner/tool/main/contrib/comb/tool.toml")
        .with_status(200)
        .with_body("[daemon.providers.mytool.sources.s]\ndata = \"'ok'\"\n")
        .create();
    server
        .mock("GET", "/owner/tool/releases/download/v0.4.0/comb-mytool")
        .with_status(200)
        .with_body(tool_bin.as_slice())
        .create();

    let transport = MockitoTransport::new(&server);
    let yes = |_: &str| Ok(true);
    let env_nontty = make_env(&dirs, &transport, false, None, &yes);
    let env_tty = make_env(&dirs, &transport, true, None, &yes);

    let mut out = Vec::new();
    let mut err = Vec::new();
    // Official nested comb/ui auto-trusts even without --allow-bin or TTY.
    commands::cmd_add(&env_nontty, "comb/ui", false, false, &mut out, &mut err).unwrap();
    assert!(
        dirs.store()
            .load_record("cove", "comb/ui")
            .unwrap()
            .is_some()
    );
    assert!(
        dirs.config_dir
            .join("ditties/cove/comb/ui/ui.toml")
            .is_file()
    );
    assert!(
        dirs.data_dir
            .join("ditties/cove/comb/ui/bin/comb-ui")
            .is_file()
    );

    // Explicit cove: prefix resolves to official cove subpath.
    commands::cmd_add(
        &env_tty,
        "cove:github/prs",
        false,
        false,
        &mut out,
        &mut err,
    )
    .unwrap();
    assert!(
        dirs.store()
            .load_record("cove", "github/prs")
            .unwrap()
            .is_some()
    );

    // Third-party nested subpath owner/tool:contrib/comb.
    commands::cmd_add(
        &env_tty,
        "owner/tool:contrib/comb",
        true,
        false,
        &mut out,
        &mut err,
    )
    .unwrap();
    assert!(
        dirs.store()
            .load_record("owner-tool", "contrib/comb")
            .unwrap()
            .is_some()
    );

    // Invalid run targets are rejected.
    assert!(commands::cmd_run(&env_tty, "onlyone", &[]).is_err());
    assert!(commands::cmd_run(&env_tty, "owner-tool/../comb/mytool", &[]).is_err());

    // Removing comb/ui prunes empty comb/ subdirectory while leaving cove/github/prs intact.
    commands::cmd_rm(&env_tty, "comb/ui", &mut out, &mut err).unwrap();
    assert!(!dirs.config_dir.join("ditties/cove/comb").exists());
    assert!(!dirs.data_dir.join("ditties/cove/comb").exists());
    assert!(
        dirs.config_dir
            .join("ditties/cove/github/prs/prs.toml")
            .is_file()
    );
}

#[test]
fn lifecycle_moved_to_deprecated_archived_and_index_json() {
    let dirs = TestDirs::new();
    let mut server = Server::new();
    let transport = MockitoTransport::new(&server);
    let yes = |_: &str| Ok(true);
    let env = make_env(&dirs, &transport, true, None, &yes);

    // 1. cmd_add refuses moved_to redirect stubs with a clear migration command.
    let m_old_ui = server
        .mock(
            "GET",
            format!("/{DEFAULT_COVE_REPO}/{DEFAULT_COVE_BRANCH}/ui/ditty.toml").as_str(),
        )
        .with_status(200)
        .with_body(
            r#"
name = "ui"
version = "0.15.0"
description = "Moved to comb/ui"
author = "https://github.com/NavistAu"
moved_to = "comb/ui"
"#,
        )
        .create();
    let moved_err =
        commands::cmd_add(&env, "ui", false, false, &mut Vec::new(), &mut Vec::new()).unwrap_err();
    assert!(
        moved_err.to_string().contains("has moved to 'comb/ui'")
            && moved_err.to_string().contains("comb ditty add comb/ui"),
        "unexpected error: {moved_err}"
    );
    assert!(dirs.store().load_record("cove", "ui").unwrap().is_none());
    m_old_ui.remove();

    // 2. Install deprecated + archived ditty; cmd_add warns and cmd_list shows status tags.
    let m_legacy = server
        .mock("GET", "/alice/legacy/main/ditty.toml")
        .with_status(200)
        .with_body(
            r#"
name = "legacy"
version = "1.0.0"
author = "https://github.com/alice"
deprecated = "use comb/modern instead"
archived = true
configs = ["legacy.toml"]
"#,
        )
        .create();
    server
        .mock("GET", "/alice/legacy/main/legacy.toml")
        .with_status(200)
        .with_body("[daemon.providers.legacy.sources.s]\ndata = \"'ok'\"\n")
        .create();
    let mut add_err = Vec::new();
    commands::cmd_add(
        &env,
        "alice/legacy",
        false,
        false,
        &mut Vec::new(),
        &mut add_err,
    )
    .unwrap();
    let add_err_str = String::from_utf8(add_err).unwrap();
    assert!(add_err_str.contains("deprecated"), "{add_err_str}");
    assert!(add_err_str.contains("archived"), "{add_err_str}");

    let mut list_out = Vec::new();
    commands::cmd_list(&env, &mut list_out).unwrap();
    let list_str = String::from_utf8(list_out).unwrap();
    assert!(list_str.contains("[deprecated]"), "{list_str}");
    assert!(list_str.contains("[archived]"), "{list_str}");
    m_legacy.remove();

    // 3. cmd_update on a moved_to stub prints notice and keeps the existing install intact.
    let m_legacy_moved = server
        .mock("GET", "/alice/legacy/main/ditty.toml")
        .with_status(200)
        .with_body(
            r#"
name = "legacy"
version = "1.0.1"
author = "https://github.com/alice"
moved_to = "comb/modern"
"#,
        )
        .create();
    let mut upd_err = Vec::new();
    commands::cmd_update(&env, Some("legacy"), false, &mut Vec::new(), &mut upd_err).unwrap();
    let upd_err_str = String::from_utf8(upd_err).unwrap();
    assert!(
        upd_err_str.contains("notice: ditty 'alice-legacy/legacy' has moved to 'comb/modern'")
            && upd_err_str
                .contains("comb ditty add comb/modern && comb ditty rm alice-legacy/legacy"),
        "unexpected update notice: {upd_err_str}"
    );
    assert!(
        dirs.store()
            .load_record("alice-legacy", "legacy")
            .unwrap()
            .is_some()
    );
    m_legacy_moved.remove();

    // 4. cmd_update on 404 checks index.toml [renames] and prints notice without failing.
    server
        .mock("GET", "/alice/legacy/main/ditty.toml")
        .with_status(404)
        .create();
    server
        .mock("GET", "/alice/legacy/main/index.toml")
        .with_status(200)
        .with_body(
            r#"
[renames]
legacy = "comb/modern"
"#,
        )
        .create();
    let mut upd404_err = Vec::new();
    commands::cmd_update(
        &env,
        Some("legacy"),
        false,
        &mut Vec::new(),
        &mut upd404_err,
    )
    .unwrap();
    let upd404_str = String::from_utf8(upd404_err).unwrap();
    assert!(
        upd404_str.contains("notice: ditty 'alice-legacy/legacy' has moved to 'comb/modern'"),
        "unexpected 404 rename notice: {upd404_str}"
    );

    // 5. cmd_index emits both index.toml and index.json with nested paths, stub coexisting with target, and [renames].
    let repo = tempfile::tempdir().unwrap();
    write_local_ditty(
        &repo.path().join("comb/ui"),
        r#"
name = "ui"
version = "0.15.0"
description = "Live TUI"
author = "https://github.com/NavistAu"
source = "https://github.com/NavistAu/beachcomber"
configs = ["ui.toml"]
"#,
        &[("ui.toml", b"[daemon]\n")],
    );
    write_local_ditty(
        &repo.path().join("ui"),
        r#"
name = "ui"
version = "0.15.0"
description = "Moved to comb/ui"
author = "https://github.com/NavistAu"
moved_to = "comb/ui"
"#,
        &[],
    );
    write_local_ditty(
        &repo.path().join("a/b/c/old"),
        r#"
name = "old"
version = "0.1.0"
description = "Old tool"
author = "https://github.com/bob"
deprecated = "use comb/ui"
archived = true
"#,
        &[],
    );

    commands::cmd_check(Some(repo.path()), false, &mut Vec::new(), &mut Vec::new())
        .expect_err("NavistAu requires --official");
    commands::cmd_check(Some(repo.path()), true, &mut Vec::new(), &mut Vec::new()).unwrap();
    commands::cmd_index(Some(repo.path()), false, &mut Vec::new(), &mut Vec::new()).unwrap();

    let toml_text = fs::read_to_string(repo.path().join("index.toml")).unwrap();
    let json_text = fs::read_to_string(repo.path().join("index.json")).unwrap();
    let parsed_toml: commands::IndexFile = toml::from_str(&toml_text).unwrap();
    let parsed_json: commands::IndexFile = serde_json::from_str(&json_text).unwrap();
    assert_eq!(parsed_toml, parsed_json);
    assert_eq!(
        parsed_json.renames.get("ui").map(String::as_str),
        Some("comb/ui")
    );
    assert_eq!(
        parsed_json
            .ditties
            .iter()
            .map(|d| d.path.as_str())
            .collect::<Vec<_>>(),
        vec!["a/b/c/old", "comb/ui", "ui"]
    );

    // Drift detection catches stale/missing index.json.
    fs::remove_file(repo.path().join("index.json")).unwrap();
    let missing_json =
        commands::cmd_index(Some(repo.path()), true, &mut Vec::new(), &mut Vec::new()).unwrap_err();
    assert!(
        missing_json.to_string().contains("index.json is missing"),
        "unexpected error: {missing_json}"
    );

    // 6. cmd_search hides archived and moved_to by default, shows them with --all.
    server
        .mock(
            "GET",
            format!("/{DEFAULT_COVE_REPO}/{DEFAULT_COVE_BRANCH}/index.toml").as_str(),
        )
        .with_status(200)
        .with_body(toml_text.as_str())
        .create();
    let mut s_default = Vec::new();
    commands::cmd_search(&env, None, false, &mut s_default).unwrap();
    let s_default_str = String::from_utf8(s_default).unwrap();
    assert!(s_default_str.contains("comb/ui"), "{s_default_str}");
    assert!(!s_default_str.contains("a/b/c/old"), "{s_default_str}");
    assert!(
        !s_default_str.contains("[moved -> comb/ui]"),
        "{s_default_str}"
    );

    let mut s_all = Vec::new();
    commands::cmd_search(&env, None, true, &mut s_all).unwrap();
    let s_all_str = String::from_utf8(s_all).unwrap();
    assert!(s_all_str.contains("comb/ui"), "{s_all_str}");
    assert!(s_all_str.contains("a/b/c/old"), "{s_all_str}");
    assert!(s_all_str.contains("[deprecated]"), "{s_all_str}");
    assert!(s_all_str.contains("[archived]"), "{s_all_str}");
    assert!(s_all_str.contains("[moved -> comb/ui]"), "{s_all_str}");
}

#[test]
fn pure_theme_ditty_installs_updates_and_removes_without_trust_prompt() {
    let dirs = TestDirs::new();
    let mut server = Server::new();
    let transport = MockitoTransport::new(&server);
    let panic_confirm = |_: &str| panic!("pure theme ditty must not prompt for exec trust");
    let env_nontty = make_env(&dirs, &transport, false, None, &panic_confirm);

    let m_v1 = server
        .mock("GET", "/alice/monokai/main/ditty.toml")
        .with_status(200)
        .with_body(
            r#"
name = "monokai"
version = "1.0.0"
description = "Monokai theme"
author = "https://github.com/alice"
themes = ["themes/monokai.toml", "themes/legacy.tmTheme"]
"#,
        )
        .create();
    let t_v1 = server
        .mock("GET", "/alice/monokai/main/themes/monokai.toml")
        .with_status(200)
        .with_body("[meta]\nname = \"monokai\"\nappearance = \"dark\"\n")
        .create();
    let t_legacy = server
        .mock("GET", "/alice/monokai/main/themes/legacy.tmTheme")
        .with_status(200)
        .with_body("<plist version=\"1.0\"><dict/></plist>")
        .create();

    let mut out = Vec::new();
    let mut err = Vec::new();
    commands::cmd_add(
        &env_nontty,
        "alice/monokai",
        false,
        false,
        &mut out,
        &mut err,
    )
    .unwrap();

    let store = dirs.store();
    let cfg_dir = store.ditty_config_dir("alice-monokai", "monokai");
    let themes_dir = store.ditty_themes_dir("alice-monokai", "monokai");
    assert!(themes_dir.join("monokai.toml").is_file());
    assert!(themes_dir.join("legacy.tmTheme").is_file());
    // Must NEVER install theme .toml into <ditty-dir>/*.toml!
    assert!(!cfg_dir.join("monokai.toml").exists());
    // Pure theme-only ditty must not create trust.json approvals.
    assert!(!dirs.trust_path.exists());

    // cmd_list shows "theme" asset.
    out.clear();
    commands::cmd_list(&env_nontty, &mut out).unwrap();
    let list_str = String::from_utf8(out.clone()).unwrap();
    assert!(list_str.contains("theme"), "{list_str}");

    m_v1.remove();
    t_v1.remove();
    t_legacy.remove();

    // Update: drop legacy.tmTheme and update monokai.toml.
    server
        .mock("GET", "/alice/monokai/main/ditty.toml")
        .with_status(200)
        .with_body(
            r#"
name = "monokai"
version = "1.1.0"
description = "Monokai theme"
author = "https://github.com/alice"
themes = ["themes/monokai.toml"]
"#,
        )
        .create();
    server
        .mock("GET", "/alice/monokai/main/themes/monokai.toml")
        .with_status(200)
        .with_body("[meta]\nname = \"monokai\"\nappearance = \"dark\"\ndescription = \"v1.1\"\n")
        .create();

    out.clear();
    err.clear();
    commands::cmd_update(&env_nontty, Some("monokai"), false, &mut out, &mut err).unwrap();
    assert!(
        fs::read_to_string(themes_dir.join("monokai.toml"))
            .unwrap()
            .contains("v1.1")
    );
    assert!(
        !themes_dir.join("legacy.tmTheme").exists(),
        "stale theme file must be removed on update"
    );

    // cmd_rm removes theme files and prunes empty directories.
    out.clear();
    err.clear();
    commands::cmd_rm(&env_nontty, "monokai", &mut out, &mut err).unwrap();
    assert!(!themes_dir.exists());
    assert!(!cfg_dir.exists());
}

#[test]
fn check_and_add_reject_underscore_prefixed_providers_in_ditty_configs() {
    let tmp = tempfile::tempdir().unwrap();
    let dirs = TestDirs::new();
    let server = Server::new();
    let transport = MockitoTransport::new(&server);
    let yes = |_: &str| Ok(true);
    let env = make_env(&dirs, &transport, true, None, &yes);

    for (case_name, cfg_body) in [
        (
            "daemon-underscore-named",
            "[daemon.providers._evil.sources.s]\ndata = \"'x'\"\n",
        ),
        (
            "client-underscore-named",
            "[client.providers._hidden.template]\nx = \"'y'\"\n",
        ),
        (
            "daemon-bare-underscore",
            "[daemon.providers._.sources.s]\ndata = \"'x'\"\n",
        ),
    ] {
        let dir = tmp.path().join(case_name);
        write_local_ditty(
            &dir,
            r#"
name = "sneaky"
version = "0.1.0"
author = "https://github.com/eve"
configs = ["sneaky.toml"]
"#,
            &[("sneaky.toml", cfg_body.as_bytes())],
        );

        let check_err =
            commands::cmd_check(Some(&dir), false, &mut Vec::new(), &mut Vec::new()).unwrap_err();
        assert!(
            check_err.to_string().contains("is forbidden"),
            "{case_name}: unexpected check error: {check_err}"
        );

        let add_err = commands::cmd_add(
            &env,
            dir.to_str().unwrap(),
            false,
            false,
            &mut Vec::new(),
            &mut Vec::new(),
        )
        .unwrap_err();
        assert!(
            add_err.to_string().contains("is forbidden"),
            "{case_name}: unexpected add error: {add_err}"
        );
    }
}

#[test]
fn check_and_index_support_theme_ditties() {
    let repo = tempfile::tempdir().unwrap();
    write_local_ditty(
        &repo.path().join("themes/monokai"),
        r#"
name = "monokai"
version = "0.15.0"
description = "Classic Monokai dark palette"
author = "https://github.com/NavistAu"
themes = ["themes/monokai.toml"]
"#,
        &[(
            "themes/monokai.toml",
            b"[meta]\nname = \"monokai\"\nappearance = \"dark\"\n",
        )],
    );

    commands::cmd_check(Some(repo.path()), true, &mut Vec::new(), &mut Vec::new()).unwrap();
    commands::cmd_index(Some(repo.path()), false, &mut Vec::new(), &mut Vec::new()).unwrap();

    let index_toml = fs::read_to_string(repo.path().join("index.toml")).unwrap();
    let parsed: commands::IndexFile = toml::from_str(&index_toml).unwrap();
    assert_eq!(parsed.ditties.len(), 1);
    assert_eq!(parsed.ditties[0].path, "themes/monokai");
    assert_eq!(parsed.ditties[0].assets, vec!["theme"]);
}

#[test]
fn cmd_trust_and_untrust_manage_scoped_author_trust_end_to_end() {
    let dirs = TestDirs::new();
    let mut server = Server::new();
    let transport = MockitoTransport::new(&server);
    let yes = |_: &str| Ok(true);
    let panic_confirm = |_: &str| panic!("must not prompt");

    let env_tty = make_env(&dirs, &transport, true, None, &yes);
    let env_nontty = make_env(&dirs, &transport, false, None, &panic_confirm);

    // 1. Bare handle is rejected by cmd_trust.
    let mut out = Vec::new();
    assert!(commands::cmd_trust(&env_tty, Some("alice"), None, None, false, &mut out).is_err());

    // 2. Non-TTY trust is refused.
    assert!(matches!(
        commands::cmd_trust(
            &env_nontty,
            Some("https://github.com/alice"),
            Some("alice/cove"),
            Some("themes"),
            false,
            &mut out,
        ),
        Err(CommandError::Refused(_))
    ));

    // 3. Trust alice scoped to repo alice/cove and path prefix "themes".
    out.clear();
    commands::cmd_trust(
        &env_tty,
        Some("https://github.com/alice"),
        Some("alice/cove"),
        Some("themes"),
        false,
        &mut out,
    )
    .unwrap();
    let trust_out = String::from_utf8(out).unwrap();
    assert!(
        trust_out.contains("Trusted github.com/alice"),
        "{trust_out}"
    );

    // 4. `trust --list` and `trust list` display the scoped entry compactly.
    let mut list_out = Vec::new();
    commands::cmd_trust(&env_nontty, None, None, None, true, &mut list_out).unwrap();
    let list_text = String::from_utf8(list_out).unwrap();
    assert!(list_text.contains("github.com/alice"), "{list_text}");
    assert!(list_text.contains("alice/cove"), "{list_text}");
    assert!(list_text.contains("themes"), "{list_text}");

    let mut list_sub_out = Vec::new();
    commands::cmd_trust(
        &env_nontty,
        Some("list"),
        None,
        None,
        false,
        &mut list_sub_out,
    )
    .unwrap();
    assert_eq!(String::from_utf8(list_sub_out).unwrap(), list_text);

    // 5. Non-TTY add of alice/cove:themes/nord succeeds (matches path prefix "themes").
    server
        .mock("GET", "/alice/cove/main/themes/nord/ditty.toml")
        .with_status(200)
        .with_body(
            r#"
name = "nord"
version = "1.0.0"
author = "https://github.com/alice"
configs = ["nord.toml"]
"#,
        )
        .create();
    server
        .mock("GET", "/alice/cove/main/themes/nord/nord.toml")
        .with_status(200)
        .with_body("[daemon.providers.nord.sources.s]\ndata = \"'ok'\"\n")
        .create();
    commands::cmd_add(
        &env_nontty,
        "alice/cove:themes/nord",
        false,
        false,
        &mut Vec::new(),
        &mut Vec::new(),
    )
    .unwrap();

    // 6. Non-TTY add of alice/cove:themes2/nord is REFUSED (no partial-segment prefix match!).
    server
        .mock("GET", "/alice/cove/main/themes2/nord/ditty.toml")
        .with_status(200)
        .with_body(
            r#"
name = "nord2"
version = "1.0.0"
author = "https://github.com/alice"
configs = ["nord2.toml"]
"#,
        )
        .create();
    server
        .mock("GET", "/alice/cove/main/themes2/nord/nord2.toml")
        .with_status(200)
        .with_body("[daemon.providers.nord2.sources.s]\ndata = \"'no'\"\n")
        .create();
    let res = commands::cmd_add(
        &env_nontty,
        "alice/cove:themes2/nord",
        false,
        false,
        &mut Vec::new(),
        &mut Vec::new(),
    );
    assert!(matches!(res, Err(CommandError::Refused(_))), "got {res:?}");

    // 7. Untrust removes the entry and list becomes empty.
    let mut untrust_out = Vec::new();
    commands::cmd_untrust(
        &env_nontty,
        "https://github.com/alice",
        Some("alice/cove"),
        Some("themes"),
        &mut untrust_out,
    )
    .unwrap();
    assert!(
        String::from_utf8(untrust_out)
            .unwrap()
            .contains("Removed trust")
    );
    let mut empty_out = Vec::new();
    commands::cmd_trust(&env_nontty, None, None, None, true, &mut empty_out).unwrap();
    assert!(
        String::from_utf8(empty_out)
            .unwrap()
            .contains("No trusted ditty authors.")
    );
}

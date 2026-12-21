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
    if cfg!(target_os = "macos") {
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
author = "NavistAu"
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
author = "alice"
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
author = "bob"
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
author = "carol"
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
author = "alice"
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
author = "alice"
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
author = "alice"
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
author = "eve"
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
    authors.trust("alice", "alice/binpkg").unwrap();

    let bin_bytes = shell_script("binpkg");
    let bin_sha = sha256(&bin_bytes);
    server
        .mock("GET", "/alice/binpkg/main/ditty.toml")
        .with_status(200)
        .with_body(format!(
            r#"
name = "binpkg"
version = "1.0.0"
author = "alice"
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

    // Repo override claiming author = "NavistAu" is rejected as spoofed.
    server
        .mock("GET", "/evil/cove/main/ui/ditty.toml")
        .with_status(200)
        .with_body(format!(
            r#"
name = "ui"
version = "9.9.9"
author = "NavistAu"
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
author = "alice"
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
    authors.trust("alice", "alice/notes").unwrap();

    // Non-TTY update succeeds without prompting for trusted author's config change.
    server
        .mock("GET", "/alice/notes/main/ditty.toml")
        .with_status(200)
        .with_body(
            r#"
name = "notes"
version = "1.1.0"
author = "alice"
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
author = "alice"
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
author = "alice"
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
author = "bob"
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
author = "NavistAu"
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
    server
        .mock("GET", "/carol/plugclash/main/ditty.toml")
        .with_status(200)
        .with_body(format!(
            r#"
name = "plugclash"
version = "1.0.0"
author = "carol"
source = "https://github.com/carol/plugclash"

[[plugins]]
name = "shared"
[plugins.targets."{HOST}"]
url = "https://github.com/carol/plugclash/releases/download/v1/libshared.dylib"
sha256 = "{plugin_a_sha}"
"#
        ))
        .create();
    server
        .mock(
            "GET",
            "/carol/plugclash/releases/download/v1/libshared.dylib",
        )
        .with_status(200)
        .with_body(plugin_a.as_slice())
        .create();
    let res_plugin_clash =
        commands::cmd_add(&env, "carol/plugclash", false, true, &mut out, &mut err);
    assert!(matches!(res_plugin_clash, Err(CommandError::Refused(_))));

    // Unmanaged user file in plugins/ is refused even with --force.
    let user_plugin = store.plugins_dir().join(plugin_file_for_host("userown"));
    fs::create_dir_all(store.plugins_dir()).unwrap();
    fs::write(&user_plugin, b"user-managed").unwrap();
    server
        .mock("GET", "/carol/unmanaged/main/ditty.toml")
        .with_status(200)
        .with_body(format!(
            r#"
name = "unmanaged"
version = "1.0.0"
author = "carol"
source = "https://github.com/carol/unmanaged"

[[plugins]]
name = "userown"
[plugins.targets."{HOST}"]
url = "https://github.com/carol/unmanaged/releases/download/v1/libuserown.dylib"
sha256 = "{plugin_a_sha}"
"#
        ))
        .create();
    server
        .mock(
            "GET",
            "/carol/unmanaged/releases/download/v1/libuserown.dylib",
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
author = "alice"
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
author = "NavistAu"
assets = ["config", "bin"]

[[ditty]]
name = "spotify"
version = "0.3.0"
description = "Now playing via Spotify API"
author = "musicdev"
assets = ["config"]
"#,
        )
        .create();

    out.clear();
    commands::cmd_search(&env, Some("spot"), &mut out).unwrap();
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
author = "alice"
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
author = "alice"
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
author = "alice"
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
author = "bob"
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
        .with_body("name = \"wrong\"\nversion = \"9.9.9\"\nauthor = \"bob\"\n")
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
author = "alice"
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
        .with_body("name = \"wrong\"\nversion = \"9.9.9\"\nauthor = \"evil\"\n")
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
author = "alice"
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
author = "bob"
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
author = "bob"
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
author = "bob"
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
author = "alice"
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
author = "alice"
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
author = "alice"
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
author = "alice"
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
author = "alice"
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
author = "alice"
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
author = "alice"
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
author = "alice"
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
    commands::cmd_search(&env, None, &mut out).unwrap();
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
        installed_at: 0,
        configs: vec![],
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

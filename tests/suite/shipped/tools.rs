//! `defaults/tools.toml`: a project's languages, by its markers, and their
//! tools' versions. The daemon runs a stand-in `mise` printing the
//! `.mise-ls.json` of the directory it runs in (else `{}`), and a stand-in
//! `npm` printing a version and a `ruby` printing none.

use super::mise::{daemon_path, entry, stub_mise};
use super::{Scenario, scenario, scenario_with};
use mockito::Matcher;
use serde_json::{Value, json};
use std::process::Command;
use tempfile::TempDir;

/// A scenario whose daemon runs the stand-ins.
fn with_stubs() -> (Scenario, TempDir) {
    let bin = stub_mise("/bin/cat ./.mise-ls.json 2>/dev/null || echo '{}'");
    crate::common::daemon::tool(bin.path(), "npm", "#!/bin/sh\necho 10.2.0\n");
    // A ruby on PATH that gives no version: the system's is not asked.
    crate::common::daemon::tool(bin.path(), "ruby", "#!/bin/sh\necho 'no version here'\n");
    daemon_path(Some(bin.path()));
    (scenario(), bin)
}

fn write(dir: &std::path::Path, name: &str, body: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(name), body).unwrap();
}

/// A Rust project shows rust from mise, global or not, and cargo at rust's
/// version; mise's other tools, a project override included, are left out.
/// cargo, in step with rust, is listed but not shown.
#[test]
fn a_rust_project_shows_rust_and_cargo_only() {
    let (s, _bin) = with_stubs();
    write(&s.project, "Cargo.toml", "");
    let ls = json!({
        "rust": entry("1.95.0", &s.project.join("mise.toml")),
        "cargo:cargo-nextest": entry("0.9.1", &s.project.join("mise.toml")),
        "go": entry("1.22.0", &s.project.join("mise.toml")),
    });
    write(&s.project, ".mise-ls.json", &ls.to_string());

    let src = s.project.join("src");
    std::fs::create_dir_all(&src).unwrap();
    assert_eq!(
        s.get("tools.languages.detected", &s.project),
        Some(json!(["rust"]))
    );
    assert_eq!(
        s.get("tools.all", &src),
        Some(json!({
            "rust": {
                "lang": "rust",
                "via": "mise",
                "version": {"full": "1.95.0", "major": 1, "minor": 95, "patch": 0},
            },
            "cargo": {
                "lang": "rust",
                "parent": "rust",
                "via": "mise",
                "version": {"full": "1.95.0", "major": 1, "minor": 95, "patch": 0},
            },
        }))
    );
    assert_eq!(s.get("tools.count", &s.project), Some(json!({"total": 2})));
    assert_eq!(
        s.get("tools.style.label.full", &s.project),
        Some(json!("rust 1.95.0"))
    );
    assert_eq!(
        s.get("tools.style.label.minor", &s.project),
        Some(json!("rust 1.95"))
    );
    assert_eq!(
        s.get("tools.style.label.major", &s.project),
        Some(json!("rust 1"))
    );
    assert_eq!(
        s.get("tools.style.emoji.minor", &s.project),
        Some(json!("🦀 1.95"))
    );
    assert_eq!(
        s.get("tools.prompt", &s.project),
        Some(json!("🦀 1.95")),
        "the prompt is the emoji style, major.minor"
    );
    let glyphs = s.get("tools.style.glyph.full", &s.project);
    assert!(
        glyphs
            .as_ref()
            .and_then(Value::as_str)
            .is_some_and(|g| g.ends_with(" 1.95.0") && !g.contains("rust")),
        "{glyphs:?}"
    );
}

/// The prompt is a redirect: a put of another style's name moves it.
#[test]
fn a_put_points_the_prompt_at_another_style() {
    let (s, _bin) = with_stubs();
    write(&s.project, "Cargo.toml", "");
    let ls = json!({"rust": entry("1.95.0", &s.project.join("mise.toml"))});
    write(&s.project, ".mise-ls.json", &ls.to_string());
    let out = s
        .daemon
        .command(&s.project)
        .args([
            "put",
            "--global",
            "tools:template.prompt",
            r#""{{ tools.style.label.full }}""#,
        ])
        .output()
        .expect("run comb put");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        s.get("tools.prompt", &s.project),
        Some(json!("rust 1.95.0"))
    );
}

/// The nearest marker is the project: a node package inside a Rust project
/// shows node, from mise, and npm, from PATH.
#[test]
fn a_nested_package_is_its_own_project() {
    let (s, _bin) = with_stubs();
    write(&s.project, "Cargo.toml", "");
    let site = s.project.join("website");
    write(&site, "package.json", "{}");
    let ls = json!({"node": entry("24.1.0", &s.daemon.xdg.join("mise/config.toml"))});
    write(&site, ".mise-ls.json", &ls.to_string());

    assert_eq!(
        s.get("tools.languages.detected", &site),
        Some(json!(["node"]))
    );
    assert_eq!(
        s.get("tools.all", &site),
        Some(json!({
            "node": {
                "lang": "node",
                "via": "mise",
                "version": {"full": "24.1.0", "major": 24, "minor": 1, "patch": 0},
            },
            "npm": {
                "lang": "node",
                "parent": "node",
                "via": "path",
                "version": {"full": "10.2.0", "major": 10, "minor": 2, "patch": 0},
            },
        }))
    );
    // npm, at a version of its own, shows beside node; node has no emoji,
    // so the emoji form gives its glyph, coloured (unless NO_COLOR).
    assert_eq!(
        s.get("tools.style.label.major", &site),
        Some(json!("node 24 npm 10"))
    );
    let emoji = s.get("tools.style.emoji.full", &site);
    assert!(
        emoji
            .as_ref()
            .and_then(Value::as_str)
            .is_some_and(|e| e.contains(" 24.1.0") && !e.contains("node")),
        "{emoji:?}"
    );
}

/// A tool with no version to be found is left out, and with no tools the
/// display fields are absent; a directory with no marker
/// above it has no tools.
#[test]
fn what_cannot_be_found_is_absent() {
    let (s, _bin) = with_stubs();
    write(&s.project, "Gemfile", "");
    assert_eq!(
        s.get("tools.languages.detected", &s.project),
        Some(json!(["ruby"]))
    );
    assert_eq!(s.get("tools.all", &s.project), None);
    assert_eq!(s.get("tools.count", &s.project), None);
    assert_eq!(s.get("tools.style.label.full", &s.project), None);
    let elsewhere = s.daemon.home.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    assert_eq!(s.get("tools.languages", &elsewhere), None);
    assert_eq!(s.get("tools.all", &elsewhere), None);
}

/// Helper: extract sorted `(name, version.full, via)` tuples from `tools.all`.
fn entries(s: &Scenario, dir: &std::path::Path) -> Vec<(String, String, String)> {
    let mut rows: Vec<(String, String, String)> = s
        .get("tools.all", dir)
        .unwrap_or(json!({}))
        .as_object()
        .unwrap()
        .iter()
        .map(|(name, t)| {
            (
                name.clone(),
                t["version"]["full"].as_str().unwrap().to_string(),
                t["via"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    rows.sort();
    rows
}

/// Polyglot version files: asdf `.tool-versions` (with `nodejs`/`golang`
/// aliases) and proto `.prototools`, with `mise` beating `asdf` beating `proto`.
#[test]
fn polyglot_version_files_asdf_and_proto_follow_precedence() {
    let (s, _bin) = with_stubs();
    let p_asdf = s.project.join("asdf-app");
    write(&p_asdf, "package.json", "{}");
    write(&p_asdf, "go.mod", "module example.com/a\n");
    write(&p_asdf, ".tool-versions", "nodejs 20.11.1\ngolang 1.22.5\n");
    assert_eq!(
        entries(&s, &p_asdf),
        vec![
            ("go".into(), "1.22.5".into(), "asdf".into()),
            ("node".into(), "20.11.1".into(), "asdf".into()),
            ("npm".into(), "10.2.0".into(), "path".into()),
        ]
    );

    let p_proto = s.project.join("proto-app");
    write(&p_proto, "package.json", "{}");
    write(
        &p_proto,
        ".prototools",
        "node = \"22.4.0\"\nnpm = \"10.8.1\"\n",
    );
    assert_eq!(
        entries(&s, &p_proto),
        vec![
            ("node".into(), "22.4.0".into(), "proto".into()),
            ("npm".into(), "10.8.1".into(), "proto".into()),
        ]
    );

    // Priority: mise > asdf > proto
    let p_prio = s.project.join("prio-app");
    write(&p_prio, "package.json", "{}");
    write(
        &p_prio,
        ".prototools",
        "node = \"18.0.0\"\nnpm = \"9.0.0\"\n",
    );
    write(&p_prio, ".tool-versions", "nodejs 20.0.0\n");
    let ls = json!({"node": entry("22.1.0", &p_prio.join("mise.toml"))});
    write(&p_prio, ".mise-ls.json", &ls.to_string());
    assert_eq!(
        entries(&s, &p_prio),
        vec![
            ("node".into(), "22.1.0".into(), "mise".into()),
            ("npm".into(), "9.0.0".into(), "proto".into()),
        ]
    );
}

/// Language-specific version files: rustup, volta, corepack, nvm, .node-version,
/// .python-version, pyvenv.cfg, .ruby-version, .go-version, go.mod toolchain,
/// .sdkmanrc, .java-version, and .php-version.
#[test]
fn language_specific_version_sources_resolve_before_path() {
    let (s, bin) = with_stubs();
    crate::common::daemon::tool(bin.path(), "rustc", "#!/bin/sh\necho 'rustc 1.85.0'\n");

    // rustup: numeric channel sets rust and cargo; non-numeric ("stable") falls through to PATH.
    let p_rust = s.project.join("rust-pinned");
    write(&p_rust, "Cargo.toml", "");
    write(
        &p_rust,
        "rust-toolchain.toml",
        "[toolchain]\nchannel = \"1.82.0\"\n",
    );
    assert_eq!(
        entries(&s, &p_rust),
        vec![
            ("cargo".into(), "1.82.0".into(), "rustup".into()),
            ("rust".into(), "1.82.0".into(), "rustup".into()),
        ]
    );

    let p_rust_stable = s.project.join("rust-stable");
    write(&p_rust_stable, "Cargo.toml", "");
    write(
        &p_rust_stable,
        "rust-toolchain.toml",
        "[toolchain]\nchannel = \"stable\"\n",
    );
    let rust_entries = entries(&s, &p_rust_stable);
    assert!(
        rust_entries
            .iter()
            .any(|(n, v, via)| n == "rust" && v == "1.85.0" && via == "path"),
        "non-numeric rustup channel falls through to rustc on PATH: {rust_entries:?}"
    );

    // volta + corepack
    let p_volta = s.project.join("node-volta");
    write(
        &p_volta,
        "package.json",
        r#"{"volta":{"node":"20.15.0","npm":"10.7.0"}}"#,
    );
    assert_eq!(
        entries(&s, &p_volta),
        vec![
            ("node".into(), "20.15.0".into(), "volta".into()),
            ("npm".into(), "10.7.0".into(), "volta".into()),
        ]
    );

    let p_nvm = s.project.join("node-nvm");
    write(&p_nvm, "package.json", r#"{"packageManager":"npm@10.9.0"}"#);
    write(&p_nvm, ".nvmrc", "v20.18.0\n");
    assert_eq!(
        entries(&s, &p_nvm),
        vec![
            ("node".into(), "20.18.0".into(), "nvm".into()),
            ("npm".into(), "10.9.0".into(), "corepack".into()),
        ]
    );

    let p_nv = s.project.join("node-file");
    write(&p_nv, "package.json", "{}");
    write(&p_nv, ".node-version", "22.2.0\n");
    let nv = entries(&s, &p_nv);
    assert_eq!(nv[0].0, "node");
    assert_eq!(nv[0].1, "22.2.0");
    assert!(["fnm", "nodenv", "node-version"].contains(&nv[0].2.as_str()));

    // python: .python-version and .venv/pyvenv.cfg
    let p_py = s.project.join("py-file");
    write(&p_py, "pyproject.toml", "");
    write(&p_py, ".python-version", "3.12.4\n");
    let py = entries(&s, &p_py);
    assert_eq!(py[0].0, "python");
    assert_eq!(py[0].1, "3.12.4");
    assert!(["pyenv", "uv", "python-version"].contains(&py[0].2.as_str()));

    let p_venv = s.project.join("py-venv");
    write(&p_venv, "pyproject.toml", "");
    write(&p_venv.join(".venv"), "pyvenv.cfg", "version = 3.11.9\n");
    assert_eq!(
        entries(&s, &p_venv),
        vec![("python".into(), "3.11.9".into(), "venv".into())]
    );

    // ruby: .ruby-version (strips ruby- prefix)
    let p_rb = s.project.join("rb-app");
    write(&p_rb, "Gemfile", "");
    write(&p_rb, ".ruby-version", "ruby-3.3.4\n");
    let rb = entries(&s, &p_rb);
    assert_eq!(rb[0].0, "ruby");
    assert_eq!(rb[0].1, "3.3.4");
    assert!(["rbenv", "rvm", "chruby", "ruby-version"].contains(&rb[0].2.as_str()));

    // go: .go-version and go.mod toolchain
    let p_go = s.project.join("go-mod");
    write(&p_go, "go.mod", "module x\n\ngo 1.22\ntoolchain go1.23.2\n");
    assert_eq!(
        entries(&s, &p_go),
        vec![("go".into(), "1.23.2".into(), "go.mod".into())]
    );
    write(&p_go, ".go-version", "1.24.0\n");
    let p_go2 = s.project.join("go-env");
    write(&p_go2, "go.mod", "module x\n");
    write(&p_go2, ".go-version", "go1.24.0\n");
    assert_eq!(
        entries(&s, &p_go2),
        vec![("go".into(), "1.24.0".into(), "goenv".into())]
    );

    // java: .sdkmanrc and .java-version
    let p_sdk = s.project.join("java-sdkman");
    write(&p_sdk, "pom.xml", "");
    write(&p_sdk, ".sdkmanrc", "java=21.0.4-tem\n");
    assert_eq!(
        entries(&s, &p_sdk),
        vec![("java".into(), "21.0.4".into(), "sdkman".into())]
    );
    let p_jenv = s.project.join("java-jenv");
    write(&p_jenv, "pom.xml", "");
    write(&p_jenv, ".java-version", "17.0.12\n");
    assert_eq!(
        entries(&s, &p_jenv),
        vec![("java".into(), "17.0.12".into(), "jenv".into())]
    );

    // php: .php-version
    let p_php = s.project.join("php-app");
    write(&p_php, "composer.json", "{}");
    write(&p_php, ".php-version", "8.3.10\n");
    assert_eq!(
        entries(&s, &p_php),
        vec![("php".into(), "8.3.10".into(), "phpenv".into())]
    );
}

fn git_ok(dir: &std::path::Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// `tools.sources.share`: language share by tracked file count inside a git
/// repository, skipping docs and config/lockfiles, with `dominant` and
/// `extras` (>= 5%, descending, excluding `dominant`). Absent outside git.
#[test]
fn share_reports_language_distribution_inside_git_repos() {
    let (s, _bin) = with_stubs();

    // Outside any git repository, language share fields are absent.
    let plain = s.daemon.home.join("no-git");
    std::fs::create_dir_all(&plain).unwrap();
    assert_eq!(s.get("tools.languages", &plain), None);

    // Build a git repo with 25 recognized source files:
    //   19 .rs        -> rust       = 0.76 (dominant)
    //    2 .ts + 1 .tsx -> typescript = 0.12 (extras[0])
    //    2 .py        -> python     = 0.08 (extras[1])
    //    1 .lua       -> lua        = 0.04 (< 0.05: in share, not in extras)
    // Plus docs & config files that must be ignored.
    let repo = s.project.join("polyglot");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    git_ok(&repo, &["init", "-q"]);
    for i in 0..19 {
        write(&repo.join("src"), &format!("f{i}.rs"), "fn f() {}\n");
    }
    write(&repo.join("web"), "a.ts", "export const a = 1;\n");
    write(&repo.join("web"), "b.ts", "export const b = 2;\n");
    write(
        &repo.join("web"),
        "App.tsx",
        "export const App = () => null;\n",
    );
    write(&repo.join("scripts"), "one.py", "x = 1\n");
    write(&repo.join("scripts"), "two.py", "y = 2\n");
    write(&repo.join("lua"), "init.lua", "return {}\n");
    // Skipped docs / config / lockfiles
    write(&repo, "README.md", "# Docs\n");
    write(&repo.join("docs"), "guide.mdx", "# Guide\n");
    write(&repo, "Cargo.toml", "[package]\nname = \"x\"\n");
    write(&repo, "Cargo.lock", "");
    write(&repo, "package.json", "{}");
    write(&repo, "config.yaml", "a: 1\n");
    git_ok(&repo, &["add", "."]);

    assert_eq!(
        s.get("tools.languages", &repo),
        Some(json!({
            "detected": ["rust", "node"],
            "dominant": "rust",
            "extras": ["typescript", "python"],
            "share": {
                "rust": 0.76,
                "typescript": 0.12,
                "python": 0.08,
                "lua": 0.04,
            },
        }))
    );
    // Nearest `.git` root answers from nested subdirectories.
    assert_eq!(
        s.get("tools.languages.dominant", &repo.join("src")),
        Some(json!("rust"))
    );

    // A git repo with only docs/config files has empty share/extras and absent dominant.
    let docs_only = s.project.join("docs-only");
    std::fs::create_dir_all(&docs_only).unwrap();
    git_ok(&docs_only, &["init", "-q"]);
    write(&docs_only, "README.md", "# Only docs\n");
    write(&docs_only, "Cargo.toml", "");
    git_ok(&docs_only, &["add", "."]);
    assert_eq!(s.get("tools.languages.share", &docs_only), Some(json!({})));
    assert_eq!(s.get("tools.languages.dominant", &docs_only), None);
    assert_eq!(s.get("tools.languages.extras", &docs_only), Some(json!([])));
}

/// `tools.sources.freshness` is opt-in (`enabled = false` by default).
#[test]
fn freshness_is_disabled_by_default() {
    let (s, _bin) = with_stubs();
    write(&s.project, "Cargo.toml", "");
    let ls = json!({"rust": entry("1.85.0", &s.project.join("mise.toml"))});
    write(&s.project, ".mise-ls.json", &ls.to_string());
    assert_eq!(
        s.get("tools.all.rust.version", &s.project),
        Some(json!({"full": "1.85.0", "major": 1, "minor": 85, "patch": 0}))
    );
    assert_eq!(s.get("tools.freshness", &s.project), None);
    assert_eq!(s.get("tools.count", &s.project), Some(json!({"total": 2})));
}

/// Format `UTC today + offset_days` as `YYYY-MM-DD` (Howard Hinnant's civil-from-days).
fn ymd_offset_days(offset_days: i64) -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let z = secs / 86_400 + offset_days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

/// `tools.sources.freshness` (when enabled) merges into `tools.all` and
/// `tools.count`, using identical `{full, major, minor, patch}` on `version`,
/// `latest`, and `outdated`, singular `cve`, `eol`/`eol_past`/`eol_soon`
/// (with configurable `eol_warn_days`), and tolerates per-tool API misses.
#[test]
fn freshness_reports_outdated_eol_and_cve_and_tolerates_api_misses() {
    let mut server = mockito::Server::new();
    let eol_soon_date = ymd_offset_days(90);
    let eol_far_date = ymd_offset_days(400);

    // endoflife.date mocks
    let _eol_node = server
        .mock("GET", "/api/nodejs.json")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(
            json!([
                {"cycle": "22", "latest": "22.14.0", "eol": eol_far_date},
                {"cycle": "18", "latest": "18.20.8", "eol": "2025-04-30"},
            ])
            .to_string(),
        )
        .create();
    let _eol_python = server
        .mock("GET", "/api/python.json")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(
            json!([
                {"cycle": "3.13", "latest": "3.13.2", "eol": eol_far_date},
                {"cycle": "3.12", "latest": "3.12.9", "eol": eol_soon_date},
            ])
            .to_string(),
        )
        .expect_at_least(1)
        .create();
    let _eol_go = server
        .mock("GET", "/api/go.json")
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(
            json!([
                {"cycle": "1.24", "latest": "1.24.3", "eol": false},
            ])
            .to_string(),
        )
        .create();
    let _eol_ruby = server
        .mock("GET", "/api/ruby.json")
        .with_status(404)
        .create();

    // OSV.dev mocks: node has 2 vulns, go returns 500 (must not crash), others return {} (0 CVEs)
    let _osv_node = server
        .mock("POST", "/v1/query")
        .match_body(Matcher::PartialJson(json!({"package": {"name": "node"}})))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body(json!({"vulns": [{"id": "CVE-2025-0001"}, {"id": "CVE-2025-0002"}]}).to_string())
        .create();
    let _osv_go = server
        .mock("POST", "/v1/query")
        .match_body(Matcher::PartialJson(json!({"package": {"name": "go"}})))
        .with_status(500)
        .create();
    let _osv_python = server
        .mock("POST", "/v1/query")
        .match_body(Matcher::PartialJson(json!({"package": {"name": "python"}})))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body("{}")
        .expect_at_least(1)
        .create();
    let _osv_npm = server
        .mock("POST", "/v1/query")
        .match_body(Matcher::PartialJson(json!({"package": {"name": "npm"}})))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body("{}")
        .create();
    let _osv_ruby = server
        .mock("POST", "/v1/query")
        .match_body(Matcher::PartialJson(json!({"package": {"name": "ruby"}})))
        .with_status(200)
        .with_header("content-type", "application/json")
        .with_body("{}")
        .create();

    // Rewrite only the API hosts in the real shipped `freshness.data` line.
    let shipped: toml::Value = toml::from_str(include_str!("../../../defaults/tools.toml"))
        .expect("parse defaults/tools.toml");
    let raw_data = shipped["daemon"]["providers"]["tools"]["sources"]["freshness"]["data"]
        .as_str()
        .expect("freshness.data");
    assert!(raw_data.contains("https://endoflife.date"));
    assert!(raw_data.contains("https://api.osv.dev"));
    let rewritten = raw_data
        .replace("https://endoflife.date", &server.url())
        .replace("https://api.osv.dev", &server.url());
    assert!(!rewritten.contains("'''"));
    let overlay = format!(
        "[daemon.providers.tools.sources.freshness]\nenabled = true\ndata = '''{rewritten}'''\n"
    );

    let bin = stub_mise(
        r#"case "$1" in
  ls) /bin/cat ./.mise-ls.json 2>/dev/null || echo '{}' ;;
  outdated) /bin/cat ./.mise-outdated.json 2>/dev/null || echo '{}' ;;
  *) echo '{}' ;;
esac"#,
    );
    crate::common::daemon::tool(bin.path(), "npm", "#!/bin/sh\necho 10.2.0\n");
    daemon_path(Some(bin.path()));

    let s = scenario_with(&[("conf.d/freshness.toml", &overlay)]);
    let proj = s.project.join("app");
    write(&proj, "package.json", "{}");
    write(&proj, ".nvmrc", "18.20.0\n");
    write(&proj, "pyproject.toml", "");
    write(&proj, ".python-version", "3.12.4\n");
    write(&proj, "go.mod", "module example.com/app\n");
    write(&proj, ".go-version", "1.24.1\n");
    write(&proj, "Gemfile", "");
    write(&proj, ".ruby-version", "3.3.0\n");
    write(
        &proj,
        ".mise-outdated.json",
        &json!({
            "node": {"name": "node", "current": "18.20.0", "latest": "22.14.0"},
            "npm": {"name": "npm", "current": "10.2.0", "latest": "10.2.0"},
        })
        .to_string(),
    );

    let all = s
        .get("tools.all", &proj)
        .expect("tools.all should populate when freshness is enabled");

    // node: major outdated via mise, past EOL -> eol_past=true, eol_soon=false, 2 CVEs
    assert_eq!(
        all["node"],
        json!({
            "lang": "node",
            "via": "nvm",
            "version":  {"full": "18.20.0", "major": 18, "minor": 20, "patch": 0},
            "latest":   {"full": "22.14.0", "major": 22, "minor": 14, "patch": 0},
            "outdated": {"full": "4.0.0",   "major": 4,  "minor": 0,  "patch": 0},
            "eol": "2025-04-30",
            "eol_past": true,
            "eol_soon": false,
            "cve": 2,
        })
    );

    // python: minor outdated via endoflife.date, EOL in 90d (< default 180d) -> eol_soon=true, {} -> cve=0
    assert_eq!(
        all["python"],
        json!({
            "lang": "python",
            "via": all["python"]["via"],
            "version":  {"full": "3.12.4", "major": 3, "minor": 12, "patch": 4},
            "latest":   {"full": "3.13.2", "major": 3, "minor": 13, "patch": 2},
            "outdated": {"full": "0.1.0",  "major": 0, "minor": 1,  "patch": 0},
            "eol": eol_soon_date,
            "eol_past": false,
            "eol_soon": true,
            "cve": 0,
        })
    );

    // go: patch outdated via endoflife.date, eol=false bool, OSV 500 -> cve absent (no crash)
    assert_eq!(
        all["go"],
        json!({
            "lang": "go",
            "via": "goenv",
            "version":  {"full": "1.24.1", "major": 1, "minor": 24, "patch": 1},
            "latest":   {"full": "1.24.3", "major": 1, "minor": 24, "patch": 3},
            "outdated": {"full": "0.0.2",  "major": 0, "minor": 0,  "patch": 2},
            "eol": false,
            "eol_past": false,
            "eol_soon": false,
        })
    );
    assert!(all["go"].get("cve").is_none());

    // npm: up to date via mise, parent=node, not on endoflife.date, {} -> cve=0
    assert_eq!(
        all["npm"],
        json!({
            "lang": "node",
            "parent": "node",
            "via": "path",
            "version":  {"full": "10.2.0", "major": 10, "minor": 2, "patch": 0},
            "latest":   {"full": "10.2.0", "major": 10, "minor": 2, "patch": 0},
            "outdated": {"full": "0.0.0",  "major": 0,  "minor": 0, "patch": 0},
            "cve": 0,
        })
    );

    // ruby: endoflife.date 404 + OSV {} -> version and cve=0 reported cleanly without crashing
    assert_eq!(
        all["ruby"],
        json!({
            "lang": "ruby",
            "via": all["ruby"]["via"],
            "version": {"full": "3.3.0", "major": 3, "minor": 3, "patch": 0},
            "cve": 0,
        })
    );

    // tools.count aggregates total, outdated (node + python + go = 3), eol (node = 1), eol_soon (python = 1), cve (2)
    assert_eq!(
        s.get("tools.count", &proj),
        Some(json!({
            "total": 5,
            "outdated": 3,
            "eol": 1,
            "eol_soon": 1,
            "cve": 2,
        }))
    );

    // Lowering `eol_warn_days` below 90 flips python's `eol_soon` to false and `count.eol_soon` to 0.
    let s_short = scenario_with(&[
        ("conf.d/freshness.toml", &overlay),
        (
            "conf.d/eol_warn.toml",
            "[client.providers.tools]\nvar.eol_warn_days = \"30\"\n",
        ),
    ]);
    let proj2 = s_short.project.join("app");
    write(&proj2, "pyproject.toml", "");
    write(&proj2, ".python-version", "3.12.4\n");
    assert_eq!(
        s_short.get("tools.all.python.eol_soon", &proj2),
        Some(json!(false))
    );
    assert_eq!(s_short.get("tools.count.eol_soon", &proj2), Some(json!(0)));
}

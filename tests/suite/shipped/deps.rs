//! `defaults/deps.toml`: opt-in project dependency outdated & CVE aggregator.

use super::mise::daemon_path;
use super::{scenario, scenario_with};
use serde_json::json;
use std::path::Path;
use tempfile::TempDir;

const ENABLE_DEPS: &str = "[daemon.providers.deps]\nenabled = true\n";

fn write(dir: &Path, name: &str, body: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(name), body).unwrap();
}

/// `deps` ships disabled by default so no registry/advisory commands run
/// unless the user opts in.
#[test]
fn disabled_by_default() {
    let bin = TempDir::new().unwrap();
    daemon_path(Some(bin.path()));
    let s = scenario();
    write(&s.project, "Cargo.toml", "[package]\nname = \"x\"\n");
    write(&s.project, "package.json", "{}");

    assert_eq!(s.get("deps.all", &s.project), None);
    assert_eq!(s.get("deps.count", &s.project), None);
    assert_eq!(s.get("deps.prompt", &s.project), None);
}

/// Enabled `deps` aggregates outdated packages and CVE counts across cargo,
/// npm, python, and go using stubbed CLIs, and renders `deps.prompt`.
#[test]
fn aggregates_outdated_and_cves_across_ecosystems() {
    let bin = TempDir::new().unwrap();
    crate::common::daemon::tool(
        bin.path(),
        "cargo",
        r#"#!/bin/sh
case "$1" in
  outdated)
    echo '{"crate_name":"app","dependencies":[{"name":"serde","project":"1.0.190","latest":"1.0.210"},{"name":"tokio","project":"1.35.0","latest":"1.42.0"}]}'
    ;;
  audit)
    echo '{"vulnerabilities":{"found":true,"count":1,"list":[{"advisory":{"id":"RUSTSEC-2025-0001"}}]}}'
    exit 1
    ;;
esac
"#,
    );
    crate::common::daemon::tool(bin.path(), "cargo-outdated", "#!/bin/sh\nexit 0\n");
    crate::common::daemon::tool(bin.path(), "cargo-audit", "#!/bin/sh\nexit 0\n");
    crate::common::daemon::tool(
        bin.path(),
        "npm",
        r#"#!/bin/sh
case "$1" in
  outdated)
    echo '{"lodash":{"current":"4.17.20","wanted":"4.17.21","latest":"4.17.21"}}'
    exit 1
    ;;
  audit)
    echo '{"metadata":{"vulnerabilities":{"info":0,"low":0,"moderate":1,"high":1,"critical":0,"total":2}}}'
    exit 1
    ;;
esac
"#,
    );
    crate::common::daemon::tool(
        bin.path(),
        "pip",
        r#"#!/bin/sh
echo '[{"name":"requests","version":"2.28.0","latest_version":"2.32.3"}]'
"#,
    );
    crate::common::daemon::tool(
        bin.path(),
        "pip-audit",
        r#"#!/bin/sh
echo '{"dependencies":[{"name":"requests","version":"2.28.0","vulns":[{"id":"PYSEC-2023-74"}]}]}'
exit 1
"#,
    );
    crate::common::daemon::tool(
        bin.path(),
        "go",
        r#"#!/bin/sh
printf '%s\n' \
  'example.com/app' \
  'github.com/pkg/errors v0.8.1 [v0.9.1]' \
  'golang.org/x/sys v0.28.0'
"#,
    );
    daemon_path(Some(bin.path()));

    let s = scenario_with(&[("conf.d/deps.toml", ENABLE_DEPS)]);

    // Multi-ecosystem project: cargo + npm
    let cargo_npm = s.project.join("cargo-npm");
    write(&cargo_npm, "Cargo.toml", "[package]\nname = \"app\"\n");
    write(&cargo_npm, "package.json", "{}");
    let nested = cargo_npm.join("src");
    std::fs::create_dir_all(&nested).unwrap();

    assert_eq!(
        s.get("deps.all", &cargo_npm),
        Some(json!({
            "cargo": {
                "outdated": {
                    "count": 2,
                    "packages": [
                        {"name": "serde", "current": "1.0.190", "latest": "1.0.210"},
                        {"name": "tokio", "current": "1.35.0", "latest": "1.42.0"},
                    ],
                },
                "cve": 1,
            },
            "npm": {
                "outdated": {
                    "count": 1,
                    "packages": [
                        {"name": "lodash", "current": "4.17.20", "latest": "4.17.21"},
                    ],
                },
                "cve": 2,
            },
        }))
    );
    assert_eq!(
        s.get("deps.count", &nested),
        Some(json!({"ecosystems": 2, "outdated": 3, "cve": 3}))
    );
    assert_eq!(
        s.get("deps.prompt", &cargo_npm),
        Some(json!("📦 3 outdated · 3 CVEs"))
    );

    // Python + Go project (govulncheck absent -> go has no `cve` key)
    let py_go = s.project.join("py-go");
    write(&py_go, "pyproject.toml", "[project]\nname = \"app\"\n");
    write(&py_go, "go.mod", "module example.com/app\n");

    assert_eq!(
        s.get("deps.all", &py_go),
        Some(json!({
            "python": {
                "outdated": {
                    "count": 1,
                    "packages": [
                        {"name": "requests", "current": "2.28.0", "latest": "2.32.3"},
                    ],
                },
                "cve": 1,
            },
            "go": {
                "outdated": {
                    "count": 1,
                    "packages": [
                        {"name": "github.com/pkg/errors", "current": "v0.8.1", "latest": "v0.9.1"},
                    ],
                },
            },
        }))
    );
    assert_eq!(
        s.get("deps.count", &py_go),
        Some(json!({"ecosystems": 2, "outdated": 2, "cve": 1}))
    );
    assert_eq!(
        s.get("deps.prompt", &py_go),
        Some(json!("📦 2 outdated · 1 CVE"))
    );
}

/// Missing CLIs, malformed JSON, zero counts, single-part prompts, and
/// non-project directories are handled cleanly without crashing.
#[test]
fn handles_absent_tools_malformed_output_and_prompt_omissions() {
    let bin = TempDir::new().unwrap();
    // npm returns clean (0 outdated, 0 CVEs)
    crate::common::daemon::tool(
        bin.path(),
        "npm",
        r#"#!/bin/sh
case "$1" in
  outdated) echo '{}' ;;
  audit) echo '{"metadata":{"vulnerabilities":{"total":0}}}' ;;
esac
"#,
    );
    // pip returns malformed JSON; pip-audit returns 1 CVE
    crate::common::daemon::tool(bin.path(), "pip", "#!/bin/sh\necho 'not valid json'\n");
    crate::common::daemon::tool(
        bin.path(),
        "pip-audit",
        r#"#!/bin/sh
echo '{"dependencies":[{"name":"flask","version":"2.0.0","vulns":[{"id":"CVE-2025-1"}]}]}'
exit 1
"#,
    );
    // go returns 1 outdated module; govulncheck is absent
    crate::common::daemon::tool(
        bin.path(),
        "go",
        "#!/bin/sh\necho 'github.com/foo/bar v1.0.0 [v1.2.0]'\n",
    );
    daemon_path(Some(bin.path()));

    let s = scenario_with(&[("conf.d/deps.toml", ENABLE_DEPS)]);

    // Clean npm project: both totals 0 -> prompt absent
    let clean = s.project.join("clean-npm");
    write(&clean, "package.json", "{}");
    assert_eq!(
        s.get("deps.all", &clean),
        Some(json!({
            "npm": {
                "outdated": {"count": 0, "packages": []},
                "cve": 0,
            },
        }))
    );
    assert_eq!(
        s.get("deps.count", &clean),
        Some(json!({"ecosystems": 1, "outdated": 0, "cve": 0}))
    );
    assert_eq!(s.get("deps.prompt", &clean), None);

    // Cargo + PHP project with neither cargo-outdated/cargo-audit nor composer on PATH:
    // both ecosystems still appear in `all` as empty objects so `all | length == count.ecosystems`.
    let no_tools = s.project.join("no-tools");
    write(&no_tools, "Cargo.toml", "[package]\nname = \"x\"\n");
    write(&no_tools, "composer.json", "{}");
    assert_eq!(
        s.get("deps.all", &no_tools),
        Some(json!({"cargo": {}, "php": {}}))
    );
    assert_eq!(
        s.get("deps.count", &no_tools),
        Some(json!({"ecosystems": 2, "outdated": 0, "cve": 0}))
    );
    assert_eq!(s.get("deps.prompt", &no_tools), None);

    // Malformed pip JSON is skipped, pip-audit CVE still reported -> CVE-only prompt
    let cve_only = s.project.join("cve-only");
    write(&cve_only, "requirements.txt", "flask==2.0.0\n");
    assert_eq!(
        s.get("deps.all", &cve_only),
        Some(json!({"python": {"cve": 1}}))
    );
    assert_eq!(
        s.get("deps.count", &cve_only),
        Some(json!({"ecosystems": 1, "outdated": 0, "cve": 1}))
    );
    assert_eq!(s.get("deps.prompt", &cve_only), Some(json!("📦 1 CVE")));

    // Outdated-only prompt (go outdated=1, govulncheck absent -> count.cve=0)
    let outdated_only = s.project.join("outdated-only");
    write(&outdated_only, "go.mod", "module example.com/only\n");
    assert_eq!(
        s.get("deps.count", &outdated_only),
        Some(json!({"ecosystems": 1, "outdated": 1, "cve": 0}))
    );
    assert_eq!(
        s.get("deps.prompt", &outdated_only),
        Some(json!("📦 1 outdated"))
    );

    // Directory outside any project manifest
    let elsewhere = s.daemon.home.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    assert_eq!(s.get("deps.all", &elsewhere), None);
    assert_eq!(s.get("deps.count", &elsewhere), None);
    assert_eq!(s.get("deps.prompt", &elsewhere), None);
}

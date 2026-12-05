//! `plugin()` through a real `dlopen` of the `test_provider_lib` cdylib
//! fixture, by way of the real `LibloadingLoader`.
//!
//! - `plugin_calls_a_real_cdylib` — `bc_sum` and `bc_echo_args`
//! - `plugin_failures_are_distinct_through_a_real_cdylib` — a missing symbol,
//!   a NULL return, invalid JSON and output that is not UTF-8 each have their
//!   own message
//! - `one_file_is_one_image_whatever_the_name` — symlinks and hard links to one
//!   file report one loaded image
//! - `load_nonexistent_path` — loading a path with no library fails
//!   gracefully
//! - `sys_and_a_cdylib_share_one_call_path` — the compiled-in `sys` and the
//!   cdylib answer, and fail, through the one call path

use crate::common::fixture::ensure_fixture_built;
use beachcomber::boundaries::library::{LibloadingLoader, LibraryLoader};

#[test]
fn load_nonexistent_path() {
    let result = LibloadingLoader.load("/nonexistent/path/libfoo.dylib".to_string());
    // Extract the error string without requiring Debug on Box<dyn LoadedLibrary>.
    let err = match result {
        Err(e) => e,
        Ok(_) => panic!("expected Err but got Ok"),
    };
    assert!(
        err.contains("failed to load library"),
        "error message should mention 'failed to load library', got: {err}"
    );
}

#[test]
fn plugin_calls_a_real_cdylib() {
    use beachcomber::engine::{PluginSet, daemon_engine_env};
    use std::sync::Arc;

    // A `/` in the name is the library path, which must be absolute.
    let path = ensure_fixture_built();
    let plugins = Arc::new(PluginSet::new(vec![], Arc::new(LibloadingLoader)));
    let env = daemon_engine_env(plugins);
    let p = path.to_string_lossy();
    let sum = env
        .render_str(
            &format!("{{{{ _.plugin('{p}', 'bc_sum', 1, 2, 3.5) }}}}"),
            (),
        )
        .expect("plugin bc_sum");
    assert_eq!(sum, "6.5");
    let echoed = env
        .render_str(
            &format!(
                "{{% set r = _.plugin('{p}', 'bc_echo_args', 1, 'a') %}}{{{{ r | length }}}}:{{{{ r[0] }}}}:{{{{ r[1] }}}}"
            ),
            (),
        )
        .expect("plugin bc_echo_args");
    assert_eq!(echoed, "2:1:a");
}

#[test]
fn plugin_failures_are_distinct_through_a_real_cdylib() {
    use beachcomber::engine::{PluginSet, daemon_engine_env};
    use std::sync::Arc;

    let path = ensure_fixture_built();
    let plugins = Arc::new(PluginSet::new(vec![], Arc::new(LibloadingLoader)));
    let env = daemon_engine_env(plugins);
    let p = path.to_string_lossy();
    let fails = |symbol: &str| {
        env.render_str(&format!("{{{{ _.plugin('{p}', '{symbol}') }}}}"), ())
            .unwrap_err()
            .to_string()
    };
    let missing = fails("bc_no_such_symbol");
    assert!(missing.contains("symbol not found"), "{missing}");
    let null = fails("bc_plugin_returns_null");
    assert!(null.contains("returned NULL"), "{null}");
    let bad = fails("bc_plugin_returns_malformed");
    assert!(bad.contains("returned invalid JSON"), "{bad}");
    // The strict-UTF-8 boundary: invalid bytes are an error, not U+FFFD.
    let utf8 = fails("bc_plugin_returns_invalid_utf8");
    assert!(utf8.contains("not UTF-8"), "{utf8}");
}

#[test]
fn one_file_is_one_image_whatever_the_name() {
    let fixture = ensure_fixture_built();
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a.lib");
    let b = dir.path().join("b.lib");
    std::os::unix::fs::symlink(&fixture, &a).unwrap();
    std::fs::hard_link(&fixture, &b).unwrap_or_else(|_| {
        // A different filesystem: a second symlink is the same file too.
        std::os::unix::fs::symlink(&fixture, &b).unwrap();
    });
    // Every handle is held until the comparisons are done: a library that was
    // unloaded could hand its address to the next one and fake a match.
    let load = |p: &std::path::Path| {
        LibloadingLoader
            .load(p.to_string_lossy().into_owned())
            .map_err(|e| e.to_string())
            .unwrap()
    };
    let copy = dir.path().join("copy.lib");
    std::fs::copy(&fixture, &copy).unwrap();
    let (la, lb, lf, lc) = (load(&a), load(&b), load(&fixture), load(&copy));
    assert_eq!(la.identity(), lb.identity());
    assert_eq!(la.identity(), lf.identity());
    // A copy is another file, so another image.
    assert_ne!(lc.identity(), lf.identity());
}

/// `sys` and a real cdylib are called down one path: through one plugin set,
/// the fixture's `bc_sum` (found by `dlsym`) and `sys`'s `loadavg` (found in
/// the compiled-in table) both answer, and a `NULL` from either reads the
/// same, the one message `call_symbol` gives.
#[test]
fn sys_and_a_cdylib_share_one_call_path() {
    use beachcomber::engine::{PluginSet, daemon_engine_env};
    use std::sync::Arc;

    let path = ensure_fixture_built();
    let plugins = Arc::new(PluginSet::new(vec![], Arc::new(LibloadingLoader)));
    let env = daemon_engine_env(plugins);
    let p = path.to_string_lossy();
    let render = |t: &str| env.render_str(t, ()).map_err(|e| e.to_string());
    assert_eq!(
        render(&format!("{{{{ _.plugin('{p}', 'bc_sum', 1, 2) }}}}")).unwrap(),
        "3"
    );
    assert_eq!(
        render("{{ _.plugin('sys', 'loadavg') | length }}").unwrap(),
        "3"
    );
    let cdylib = render(&format!(
        "{{{{ _.plugin('{p}', 'bc_plugin_returns_null') }}}}"
    ))
    .unwrap_err();
    let sys = render("{{ _.plugin('sys', 'loadavg', 1) }}").unwrap_err();
    assert!(
        cdylib.contains(&format!(
            "plugin(): bc_plugin_returns_null in {p}: returned NULL"
        )),
        "{cdylib}"
    );
    assert!(
        sys.contains("plugin(): loadavg in sys: returned NULL"),
        "{sys}"
    );
}

/// The daemon's loader opens a library only when the trust registry approves its exact content:
/// a new one is refused naming `comb trust`, an approved one loads (from a private copy of what
/// was checked), and the same file changed after approval is refused again.
#[test]
fn a_plugin_loads_only_when_its_content_is_trusted() {
    use beachcomber::boundaries::library::TrustedLoader;
    use beachcomber::trust::{How, Registry};
    let dir = tempfile::tempdir().unwrap();
    let lib = dir.path().join("libfixture.lib");
    std::fs::copy(ensure_fixture_built(), &lib).unwrap();
    let loader = TrustedLoader {
        registry: dir.path().join("state/trust.json"),
        copies: dir.path().join("state/plugins"),
    };
    let path = lib.to_string_lossy().into_owned();
    let refused = |what: &str| match loader.load(path.clone()) {
        Err(e) => assert!(e.contains(what) && e.contains("comb trust"), "{e}"),
        Ok(_) => panic!("loaded an untrusted library"),
    };
    refused("not trusted: comb trust ");

    let mut reg = Registry::load(&loader.registry).unwrap();
    let c = reg.closure(&lib).unwrap();
    reg.approve(
        &c,
        How::Api {
            note: "test".into(),
        },
        false,
    )
    .unwrap();
    let loaded = loader
        .load(path.clone())
        .map_err(|e| e.to_string())
        .unwrap();
    assert_eq!(
        loaded.call_json("bc_sum".into(), "[1,2]".into()).unwrap(),
        "3"
    );
    drop(loaded);

    use std::io::Write;
    std::fs::OpenOptions::new()
        .append(true)
        .open(&lib)
        .unwrap()
        .write_all(b"\0")
        .unwrap();
    refused("changed since it was trusted");
}

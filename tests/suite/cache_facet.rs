//! The `:cache` facet: `p:cache.<path>` answers what is known about the record
//! a read of `p.<path>` resolves to — its derived keys (`age_ms`,
//! `source`) and the stored ones (`poll`, `watch`, `decay`). Like every read, a
//! get of a node returns that part of the tree: an object node answers a tree
//! shaped like its value, with the leaf answer at each leaf.

use crate::common::git::GitRepoFixture;
use beachcomber::cache::Cache;
use beachcomber::protocol::Response;
use beachcomber::provider::registry::ProviderRegistry;
use beachcomber::provider::{Schedule, Value};
use beachcomber::watcher_registry::WatcherRegistry;
use serde_json::json;
use std::sync::Arc;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

fn setup() -> (
    TempDir,
    std::path::PathBuf,
    Arc<Cache>,
    Arc<ProviderRegistry>,
    Arc<WatcherRegistry>,
) {
    let tmp = TempDir::new().unwrap();
    let sock = tmp.path().join("test.sock");
    let watchers = Arc::new(WatcherRegistry::new());
    let cache = Arc::new(Cache::with_watchers(watchers.clone()));
    let registry = Arc::new(crate::common::registry::with_shipped_defaults());
    (tmp, sock, cache, registry, watchers)
}

async fn send(stream: &mut UnixStream, request: serde_json::Value) -> Response {
    stream
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    let mut reader = BufReader::new(&mut *stream);
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    serde_json::from_str(&line).unwrap()
}

async fn get(stream: &mut UnixStream, key: &str, path: Option<&str>) -> Response {
    send(stream, json!({"op":"get","key":key,"path":path})).await
}

async fn put(
    stream: &mut UnixStream,
    key: &str,
    data: serde_json::Value,
    ttl: Option<&str>,
    path: Option<&str>,
) -> Response {
    send(
        stream,
        json!({"op":"put","key":key,"data":data,"ttl":ttl,"path":path}),
    )
    .await
}

async fn serve() -> (
    TempDir,
    UnixStream,
    Arc<Cache>,
    tokio::task::JoinHandle<std::io::Result<()>>,
    std::path::PathBuf,
) {
    let (tmp, sock, cache, registry, watchers) = setup();
    serve_on(tmp, sock, cache, registry, watchers).await
}

async fn serve_on(
    tmp: TempDir,
    sock: std::path::PathBuf,
    cache: Arc<Cache>,
    registry: Arc<ProviderRegistry>,
    watchers: Arc<WatcherRegistry>,
) -> (
    TempDir,
    UnixStream,
    Arc<Cache>,
    tokio::task::JoinHandle<std::io::Result<()>>,
    std::path::PathBuf,
) {
    let handle = crate::common::scheduler::server(sock.clone(), cache.clone(), registry, watchers)
        .spawn()
        .unwrap();
    let stream = UnixStream::connect(&sock).await.unwrap();
    (tmp, stream, cache, handle, sock)
}

#[tokio::test]
async fn the_cache_facet_of_a_source_leaf_names_the_source_and_its_schedule() {
    let (_tmp, mut s, _cache, handle, _sock) = serve().await;
    let repo = GitRepoFixture::new();
    let p = repo.path_str();

    // A plain get runs the Source (cold miss) and caches its record.
    assert_eq!(
        get(&mut s, "git.branch", Some(p)).await.data.unwrap(),
        "main"
    );

    let r = get(&mut s, "git:cache.branch", Some(p)).await;
    assert!(r.ok, "{:?}", r.error);
    let leaf = r.data.unwrap();
    assert!(leaf["age_ms"].is_u64(), "{leaf}");
    assert_eq!(leaf["source"], json!("source(head)"));
    // head is a Watch Source on `.git/HEAD`; an array is an index-keyed object.
    assert_eq!(leaf["watch"], json!([".git/HEAD"]), "{leaf}");
    assert!(leaf.get("poll").is_none(), "head does not poll: {leaf}");
    // An in-process daemon loads no managed defaults: the lifecycle default.
    assert_eq!(leaf["decay"], json!(4));
    handle.abort();
}

/// `[daemon.providers.git.sources.diff] return = …` retunes the shipped
/// Source, and the `:cache` facet of its leaves shows the new `poll`.
#[tokio::test]
async fn a_retuned_shipped_source_shows_its_new_poll_in_the_cache_facet() {
    let (tmp, sock, cache, _stock, watchers) = setup();
    let config = crate::common::registry::config_over_shipped(vec![(
        std::path::PathBuf::from("/t.toml"),
        toml::from_str(
            "[daemon.providers.git.sources.diff]\nreturn = \"{{ result | poll('15s', 8) }}\"\n",
        )
        .unwrap(),
    )]);
    let registry =
        Arc::new(ProviderRegistry::with_config(&config, &std::env::vars().collect()).unwrap());
    let (_tmp, mut s, _cache, handle, _sock) = serve_on(tmp, sock, cache, registry, watchers).await;
    let repo = GitRepoFixture::new();
    let p = repo.path_str();

    assert!(get(&mut s, "git.lines_added", Some(p)).await.ok);
    let leaf = get(&mut s, "git:cache.lines_added", Some(p))
        .await
        .data
        .unwrap();
    assert_eq!(
        leaf["poll"],
        json!({"interval": "15s", "count": 8}),
        "{leaf}"
    );

    // A sibling the line does not name keeps its own schedule.
    assert!(get(&mut s, "git.branch", Some(p)).await.ok);
    let branch = get(&mut s, "git:cache.branch", Some(p)).await.data.unwrap();
    assert_eq!(branch["watch"], json!([".git/HEAD"]), "{branch}");
    handle.abort();
}

#[tokio::test]
async fn the_cache_facet_of_a_put_leaf_says_put() {
    let (_tmp, mut s, _cache, handle, _sock) = serve().await;
    assert!(put(&mut s, "ns.a", json!("1"), None, None).await.ok);

    let leaf = get(&mut s, "ns:cache.a", None).await.data.unwrap();
    assert!(leaf["age_ms"].is_u64(), "{leaf}");
    assert_eq!(leaf["source"], json!("put"));
    // A put without a ttl is not a lifecycle entry: no stored keys, no decay.
    for key in ["poll", "watch", "decay"] {
        assert!(leaf.get(key).is_none(), "{key} on a plain put: {leaf}");
    }
    handle.abort();
}

/// A template leaf with no memo: the client renders it, so the daemon knows
/// nothing of its age.
#[tokio::test]
async fn the_cache_facet_of_a_template_answer_has_derived_keys_only() {
    let (_tmp, mut s, _cache, handle, _sock) = serve().await;
    assert!(
        put(
            &mut s,
            "ns:template.greeting",
            json!("hi {{ 1 }}"),
            None,
            None
        )
        .await
        .ok
    );

    let leaf = get(&mut s, "ns:cache.greeting", None).await.data.unwrap();
    assert_eq!(leaf, json!({"source": "template"}));
    handle.abort();
}

#[tokio::test]
async fn the_cache_facet_of_a_miss_is_a_miss() {
    let (_tmp, mut s, _cache, handle, _sock) = serve().await;
    let r = get(&mut s, "nowhere:cache.x", None).await;
    assert!(r.ok && r.data.is_none(), "{r:?}");
    handle.abort();
}

#[tokio::test]
async fn the_cache_facet_pairs_with_the_record_the_read_resolves() {
    let (_tmp, mut s, _cache, handle, _sock) = serve().await;
    let near = TempDir::new().unwrap();
    let far = TempDir::new().unwrap();
    let near = near.path().canonicalize().unwrap();
    let near = near.to_str().unwrap();
    let far = far.path().canonicalize().unwrap();
    let far = far.to_str().unwrap();

    // The global record carries a ttl, the directory's does not: the stored
    // `poll` key says which record answered.
    assert!(
        put(&mut s, "ns.a", json!("global"), Some("60s"), None)
            .await
            .ok
    );
    assert!(
        put(&mut s, "ns.a", json!("near"), None, Some(near))
            .await
            .ok
    );

    let from_near = get(&mut s, "ns:cache.a", Some(near)).await.data.unwrap();
    assert_eq!(from_near["source"], json!("put"));
    assert!(from_near.get("poll").is_none(), "near record: {from_near}");

    let from_far = get(&mut s, "ns:cache.a", Some(far)).await.data.unwrap();
    assert_eq!(from_far["poll"], json!({"interval": "60s", "count": 0}));
    handle.abort();
}

#[tokio::test]
async fn a_ttl_put_reports_its_schedule_and_a_reput_without_one_drops_it() {
    let (_tmp, mut s, _cache, handle, _sock) = serve().await;
    assert!(
        put(&mut s, "build.status", json!("passing"), Some("300s"), None)
            .await
            .ok
    );

    let leaf = get(&mut s, "build:cache.status", None).await.data.unwrap();
    assert_eq!(leaf["poll"], json!({"interval": "300s", "count": 0}));
    assert_eq!(leaf["decay"], json!(1));

    assert!(
        put(&mut s, "build.status", json!("failing"), None, None)
            .await
            .ok
    );
    let leaf = get(&mut s, "build:cache.status", None).await.data.unwrap();
    for key in ["poll", "decay"] {
        assert!(
            leaf.get(key).is_none(),
            "{key} after a plain re-put: {leaf}"
        );
    }

    assert!(
        put(&mut s, "build.status", json!("again"), Some("5s"), None)
            .await
            .ok
    );
    assert!(
        put(&mut s, "build.status", json!(null), None, None)
            .await
            .ok
    );
    let r = get(&mut s, "build:cache.status", None).await;
    assert!(r.data.is_none(), "a removed put leaves nothing: {r:?}");
    handle.abort();
}

#[tokio::test]
async fn a_put_to_a_derived_cache_key_is_refused() {
    let (_tmp, mut s, _cache, handle, _sock) = serve().await;
    for key in ["age_ms", "source"] {
        let r = put(&mut s, &format!("ns:cache.x.{key}"), json!(1), None, None).await;
        assert!(!r.ok);
        assert_eq!(
            r.error.unwrap(),
            format!("ns:cache.x.{key} is derived and cannot be written")
        );
    }
    for key in ["hash", "watch", "poll.interval", "x"] {
        let r = put(&mut s, &format!("ns:cache.x.{key}"), json!(1), None, None).await;
        assert!(!r.ok);
        assert_eq!(
            r.error.unwrap(),
            format!("ns:cache.x.{key} is written by the daemon")
        );
    }
    handle.abort();
}

#[tokio::test]
async fn a_decay_prototype_put_is_accepted_and_reported() {
    let (_tmp, mut s, _cache, handle, _sock) = serve().await;
    let repo = GitRepoFixture::new();
    let p = repo.path_str();

    for bad in [
        json!(0),
        json!(-1),
        json!(17),
        json!("many"),
        json!({"a": 1}),
    ] {
        let r = put(&mut s, "git:cache._.decay", bad, None, None).await;
        assert!(
            !r.ok,
            "a decay that is not an integer from 1 to 16 is refused"
        );
    }

    assert!(
        put(&mut s, "*:cache._.decay", json!(3), None, None)
            .await
            .ok
    );
    assert_eq!(
        get(&mut s, "git.branch", Some(p)).await.data.unwrap(),
        "main"
    );
    let leaf = get(&mut s, "git:cache.branch", Some(p)).await.data.unwrap();
    assert_eq!(leaf["decay"], json!(3), "the star prototype: {leaf}");

    // The provider's own prototype beats the star one.
    assert!(
        put(&mut s, "git:cache._.decay", json!(2), None, None)
            .await
            .ok
    );
    let leaf = get(&mut s, "git:cache.branch", Some(p)).await.data.unwrap();
    assert_eq!(leaf["decay"], json!(2), "the provider prototype: {leaf}");

    // The prototype itself reads back.
    let r = get(&mut s, "git:cache._.decay", None).await;
    assert_eq!(r.data.unwrap(), json!(2));
    handle.abort();
}

#[tokio::test]
async fn the_cache_facet_names_the_source_behind_a_warm_provider_field() {
    let (_tmp, mut s, _cache, handle, _sock) = serve().await;
    assert!(get(&mut s, "hostname.name", None).await.ok);

    let leaf = get(&mut s, "hostname:cache.name", None).await.data.unwrap();
    assert_eq!(leaf["source"], json!("source(host)"), "{leaf}");
    handle.abort();
}

#[tokio::test]
async fn the_cache_age_of_a_record_grows_with_the_clock() {
    let (_tmp, mut s, _cache, handle, _sock) = serve().await;
    assert!(get(&mut s, "hostname.name", None).await.ok);

    // The cache stamps entries with `tokio::time::Instant`, so advancing the
    // paused clock ages the entry by exactly 5ms; the offset survives `resume`.
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_millis(5)).await;
    tokio::time::resume();

    let leaf = get(&mut s, "hostname:cache.name", None).await.data.unwrap();
    assert!(leaf["age_ms"].as_u64().unwrap() > 0, "{leaf}");
    handle.abort();
}

#[tokio::test]
async fn the_cache_facet_of_an_object_node_is_a_tree_of_leaf_answers() {
    let (_tmp, mut s, _cache, handle, _sock) = serve().await;
    assert!(put(&mut s, "ns.a", json!("1"), None, None).await.ok);
    assert!(
        put(
            &mut s,
            "ns.b",
            json!({"c": "2", "d": "3"}),
            Some("60s"),
            None
        )
        .await
        .ok
    );
    assert!(
        put(&mut s, "ns:template.t", json!("tpl"), None, None)
            .await
            .ok
    );

    let whole = get(&mut s, "ns:cache", None).await.data.unwrap();
    assert_eq!(whole["a"]["source"], json!("put"));
    assert!(whole["a"].get("poll").is_none());
    assert_eq!(whole["b"]["c"]["source"], json!("put"));
    assert_eq!(
        whole["b"]["c"]["poll"],
        json!({"interval": "60s", "count": 0}),
        "a leaf below a ttl'd address carries that address's schedule: {whole}"
    );
    assert_eq!(whole["b"]["d"]["decay"], json!(1));
    assert_eq!(whole["t"], json!({"source": "template"}));
    assert!(
        whole.get("_").is_none(),
        "the prototypes are not part of the value"
    );

    // A node returns that part of the tree, and a node's answer is the same
    // tree whether asked for whole or by its address (ages move; drop them).
    let node = get(&mut s, "ns:cache.b", None).await.data.unwrap();
    for leaf in ["c", "d"] {
        let (mut a, mut b) = (node[leaf].clone(), whole["b"][leaf].clone());
        a.as_object_mut().unwrap().remove("age_ms");
        b.as_object_mut().unwrap().remove("age_ms");
        assert_eq!(a, b);
    }
    handle.abort();
}

#[tokio::test]
async fn a_cache_facet_key_cannot_be_refreshed() {
    let (_tmp, mut s, _cache, handle, _sock) = serve().await;
    let r = send(&mut s, json!({"op":"refresh","key":"git:cache.branch"})).await;
    assert!(!r.ok);
    handle.abort();
}

#[tokio::test]
async fn a_watch_on_the_cache_facet_wakes_on_a_data_write() {
    let (_tmp, sock, cache, registry, watchers) = setup();
    let writer = cache.clone();
    let handle = crate::common::scheduler::server(sock.clone(), cache, registry, watchers)
        .spawn()
        .unwrap();

    let stream = UnixStream::connect(&sock).await.unwrap();
    let (reader, mut w) = stream.into_split();
    let mut reader = BufReader::new(reader);
    w.write_all(b"{\"op\":\"watch\",\"key\":\"nowhere:cache.x\"}\n")
        .await
        .unwrap();
    let first = next_frame(&mut reader).await;
    assert!(first.ok && first.data.is_none(), "{first:?}");

    writer
        .write_static(
            "nowhere",
            None,
            &beachcomber::cache::Origin::Put,
            "x",
            Value::String("1".into()),
            None,
        )
        .unwrap();
    let frame = next_frame(&mut reader).await;
    assert_eq!(frame.data.unwrap()["source"], json!("put"));
    handle.abort();
}

async fn next_frame(reader: &mut BufReader<tokio::net::unix::OwnedReadHalf>) -> Response {
    let mut line = String::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        reader.read_line(&mut line),
    )
    .await
    .expect("timed out waiting for a watch frame")
    .unwrap();
    serde_json::from_str(&line).unwrap()
}

// ── the `layers` op ──────────────────────────────────────────────────────────

async fn layers(stream: &mut UnixStream, key: &str, path: Option<&str>) -> Response {
    send(stream, json!({"op":"layers","key":key,"path":path})).await
}

/// `(label, path, answered)` of each layer in a leaf's list.
fn stack(list: &serde_json::Value) -> Vec<(String, Option<String>, bool)> {
    list.as_array()
        .expect("a leaf's layers are an array")
        .iter()
        .map(|l| {
            (
                l["label"].as_str().unwrap().to_string(),
                l["path"].as_str().map(str::to_string),
                l["answered"].as_bool().unwrap_or(false),
            )
        })
        .collect()
}

/// A put over a Source's field: both are layers of the leaf, the put first
/// and answering, and the op warms nothing.
#[tokio::test]
async fn layers_list_a_put_over_a_source_and_mark_the_put_answered() {
    let (_tmp, mut s, cache, handle, _sock) = serve().await;
    let mut fields = std::collections::HashMap::new();
    fields.insert("name".to_string(), Value::String("from-source".into()));
    cache.put_source(
        "hostname",
        None,
        "host",
        fields,
        &Schedule::poll(60, 1),
        None,
    );
    assert!(
        put(&mut s, "hostname.name", json!("from-put"), None, None)
            .await
            .ok
    );

    let resp = layers(&mut s, "hostname.name", None).await;
    assert!(resp.ok, "{resp:?}");
    let list = resp.data.unwrap();
    assert_eq!(
        stack(&list),
        vec![
            ("put".to_string(), None, true),
            ("source(host)".to_string(), None, false),
        ]
    );
    assert_eq!(list[0]["value"], json!("from-put"));
    assert_eq!(list[1]["value"], json!("from-source"));
    assert!(list[0]["age_ms"].is_u64());
    handle.abort();
}

/// A template at a leaf comes first and answers; the data beneath it is a
/// layer the template shadows. The template record says so with `facet`.
#[tokio::test]
async fn layers_put_a_template_record_first_and_answering() {
    let (_tmp, mut s, _cache, handle, _sock) = serve().await;
    assert!(
        put(&mut s, "ns:template.greet", json!("{{ 1 }}"), None, None)
            .await
            .ok
    );
    assert!(put(&mut s, "ns.greet", json!("data"), None, None).await.ok);

    let list = layers(&mut s, "ns.greet", None).await.data.unwrap();
    assert_eq!(
        stack(&list),
        vec![
            ("put".to_string(), None, true),
            ("put".to_string(), None, false),
        ]
    );
    assert_eq!(list[0]["facet"], json!("template"));
    assert_eq!(list[0]["value"], json!("{{ 1 }}"));
    assert!(list[1].get("facet").is_none(), "{list}");
    handle.abort();
}

/// Layers follow the directory chain nearest first: a put at the requested
/// directory answers over the global one, and a namespace key answers with a
/// tree shaped like the value.
#[tokio::test]
async fn layers_follow_the_chain_nearest_first_and_a_namespace_is_a_tree() {
    let (tmp, mut s, _cache, handle, _sock) = serve().await;
    let sub = tmp.path().join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    let sub = sub.canonicalize().unwrap().to_string_lossy().to_string();
    assert!(put(&mut s, "ns.a", json!("global"), None, None).await.ok);
    assert!(
        put(&mut s, "ns.a", json!("near"), None, Some(&sub))
            .await
            .ok
    );
    assert!(put(&mut s, "ns.b", json!({"c": 1}), None, None).await.ok);

    let tree = layers(&mut s, "ns", Some(&sub)).await.data.unwrap();
    assert_eq!(
        stack(&tree["a"]),
        vec![
            ("put".to_string(), Some(sub.clone()), true),
            ("put".to_string(), None, false),
        ]
    );
    assert_eq!(
        stack(&tree["b"]["c"]),
        vec![("put".to_string(), None, true)]
    );

    let b = layers(&mut s, "ns.b", Some(&sub)).await.data.unwrap();
    assert_eq!(stack(&b["c"]), vec![("put".to_string(), None, true)]);
    handle.abort();
}

#[tokio::test]
async fn layers_of_nothing_is_a_miss_and_a_facet_key_is_refused() {
    let (_tmp, mut s, _cache, handle, _sock) = serve().await;
    let miss = layers(&mut s, "nowhere.x", None).await;
    assert!(miss.ok && miss.data.is_none(), "{miss:?}");
    // A cold Source is not run to answer: layers report what is stored.
    let cold = layers(&mut s, "hostname.name", None).await;
    assert!(cold.ok && cold.data.is_none(), "{cold:?}");

    let refused = layers(&mut s, "ns:cache.x", None).await;
    assert!(!refused.ok, "{refused:?}");
    let refused = layers(&mut s, "ns:template", None).await;
    assert!(!refused.ok, "{refused:?}");
    handle.abort();
}

/// A template leaf's memo records come first in its layers, nearest first:
/// the nearest is the answer while it is live, and the template once its hash
/// is gone.
#[tokio::test]
async fn layers_list_the_memo_first() {
    let (_tmp, mut s, _cache, handle, _sock) = serve().await;
    let root = tempfile::tempdir().unwrap();
    let at = root.path().canonicalize().unwrap();
    let at = at.to_str().unwrap();
    assert!(
        put(&mut s, "demo:template.f", json!("{{ 1 }}"), None, None)
            .await
            .ok
    );
    for (path, data) in [(None, json!("far")), (Some(at), json!("near"))] {
        let r = send(
            &mut s,
            json!({"op": "memo", "key": "demo.f", "path": path,
                   "hash": "9c6001d328a94690", "data": data}),
        )
        .await;
        assert!(r.ok, "{:?}", r.error);
    }
    let layers = |r: Response| -> Vec<(String, Option<String>, serde_json::Value, bool)> {
        r.data
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .map(|l| {
                (
                    l["label"].as_str().unwrap().to_string(),
                    l["facet"].as_str().map(str::to_string),
                    l["value"].clone(),
                    l["answered"] == json!(true),
                )
            })
            .collect()
    };
    let got = layers(send(&mut s, json!({"op": "layers", "key": "demo.f", "path": at})).await);
    let memo = Some("memo".to_string());
    let template = Some("template".to_string());
    assert_eq!(
        got,
        vec![
            ("memo".into(), memo.clone(), json!("near"), true),
            ("memo".into(), memo.clone(), json!("far"), false),
            ("put".into(), template.clone(), json!("{{ 1 }}"), false),
        ]
    );

    assert!(
        send(&mut s, json!({"op": "refresh", "key": "demo.f"}))
            .await
            .ok
    );
    let got = layers(send(&mut s, json!({"op": "layers", "key": "demo.f", "path": at})).await);
    assert_eq!(
        got.iter().map(|l| l.3).collect::<Vec<_>>(),
        vec![false, false, true],
        "a memo with no hash answers nothing: {got:?}"
    );
    handle.abort();
}

/// Per-facet `:cache` queries (`:memo:cache`, `:source:cache`, `:put:cache`,
/// `:persist:cache`, `:template:cache`, plus canonical forms) return each
/// owning layer's distinct cache metadata, while root `<p>:cache` remains
/// backward-compatible and returns the winning layer's metadata.
#[tokio::test]
async fn per_facet_cache_resolves_distinct_layers_and_root_keeps_winner() {
    let (_tmp, mut s, _cache, handle, _sock) = serve().await;
    let repo = GitRepoFixture::new();
    let p = repo.path_str();

    // 1. Warm the underlying git Source (`source(head)`).
    assert_eq!(
        get(&mut s, "git.branch", Some(p)).await.data.unwrap(),
        "main"
    );
    // 2. Add an ephemeral `:put` with a 60s TTL.
    assert!(
        put(
            &mut s,
            "git.branch",
            json!("put-branch"),
            Some("60s"),
            Some(p)
        )
        .await
        .ok
    );
    // 3. Add a `:template:put` with a 120s TTL.
    assert!(
        put(
            &mut s,
            "git:template.branch",
            json!("{{ comb.git.branch }}"),
            Some("120s"),
            Some(p),
        )
        .await
        .ok
    );
    // 4. Write a `:memo` with a distinct hash and 30s TTL.
    let memo_resp = send(
        &mut s,
        json!({
            "op": "memo",
            "key": "git.branch",
            "path": p,
            "hash": "deadbeef12345678",
            "data": "memo-branch",
            "ttl": "30s"
        }),
    )
    .await;
    assert!(memo_resp.ok, "{:?}", memo_resp.error);

    // Root `git:cache.branch` keeps backward-compatible winning-layer semantics (memo).
    let root = get(&mut s, "git:cache.branch", Some(p)).await.data.unwrap();
    assert_eq!(root["source"], json!("memo"), "{root}");
    assert_eq!(root["hash"], json!("deadbeef12345678"), "{root}");

    // `:memo:cache` and `:eval:memo:cache` both return the memo's cache metadata.
    for key in ["git:memo:cache.branch", "git:eval:memo:cache.branch"] {
        let m = get(&mut s, key, Some(p)).await.data.unwrap();
        assert_eq!(m["source"], json!("memo"), "{key}: {m}");
        assert_eq!(m["hash"], json!("deadbeef12345678"), "{key}: {m}");
        assert_eq!(
            m["poll"],
            json!({"interval": "30s", "count": 0}),
            "{key}: {m}"
        );
        assert_eq!(m["decay"], json!(1), "{key}: {m}");
    }
    // Sub-key walk into `:memo:cache` works too.
    assert_eq!(
        get(&mut s, "git:memo:cache.branch.hash", Some(p))
            .await
            .data
            .unwrap(),
        json!("deadbeef12345678")
    );

    // `:source:cache` and `:comb:source:cache` return the underlying Source's cache metadata.
    for key in ["git:source:cache.branch", "git:comb:source:cache.branch"] {
        let src = get(&mut s, key, Some(p)).await.data.unwrap();
        assert_eq!(src["source"], json!("source(head)"), "{key}: {src}");
        assert_eq!(src["watch"], json!([".git/HEAD"]), "{key}: {src}");
        assert_eq!(src["executing"], json!(false), "{key}: {src}");
        assert_eq!(src["decay"], json!(4), "{key}: {src}");
        assert_ne!(src["hash"], json!("deadbeef12345678"), "{key}: {src}");
    }

    // `:put:cache` and `:comb:put:cache` return the `:put` layer's cache metadata.
    for key in ["git:put:cache.branch", "git:comb:put:cache.branch"] {
        let pcache = get(&mut s, key, Some(p)).await.data.unwrap();
        assert_eq!(pcache["source"], json!("put"), "{key}: {pcache}");
        assert_eq!(
            pcache["poll"],
            json!({"interval": "60s", "count": 0}),
            "{key}: {pcache}"
        );
        assert_eq!(pcache["decay"], json!(1), "{key}: {pcache}");
    }

    // `:template:cache` and `:template:put:cache` return the template record's cache metadata.
    for key in ["git:template:cache.branch", "git:template:put:cache.branch"] {
        let tcache = get(&mut s, key, Some(p)).await.data.unwrap();
        assert_eq!(tcache["source"], json!("put"), "{key}: {tcache}");
        assert_eq!(
            tcache["poll"],
            json!({"interval": "120s", "count": 0}),
            "{key}: {tcache}"
        );
        assert_eq!(tcache["decay"], json!(1), "{key}: {tcache}");
    }

    // `:persist:cache` misses when no persist layer exists.
    let persist = get(&mut s, "git:persist:cache.branch", Some(p)).await;
    assert!(persist.ok && persist.data.is_none(), "{persist:?}");

    handle.abort();
}

/// The `layers` op attaches per-layer `cache` metadata onto each `LayerRecord`
/// that carries cache state (`:memo`, `:template:put`, `:put`, `:source`),
/// keeping each layer's metadata distinct, while omitting `cache` on static
/// config layers.
#[tokio::test]
async fn layers_op_attaches_distinct_per_layer_cache_metadata() {
    let (_tmp, mut s, cache, handle, _sock) = serve().await;
    let repo = GitRepoFixture::new();
    let p = repo.path_str();

    // Warm git.branch source.
    assert_eq!(
        get(&mut s, "git.branch", Some(p)).await.data.unwrap(),
        "main"
    );
    // Seed a static config layer on git.branch.
    cache
        .write_static(
            "git",
            None,
            &beachcomber::cache::Origin::Config("user.toml".into()),
            "branch",
            Value::String("cfg-branch".into()),
            None,
        )
        .unwrap();
    // Add an ephemeral `:put` with a 60s TTL.
    assert!(
        put(
            &mut s,
            "git.branch",
            json!("put-branch"),
            Some("60s"),
            Some(p)
        )
        .await
        .ok
    );
    // Add a `:template:put` and a `:memo`.
    assert!(
        put(
            &mut s,
            "git:template.branch",
            json!("{{ comb.git.branch }}"),
            Some("120s"),
            Some(p),
        )
        .await
        .ok
    );
    assert!(
        send(
            &mut s,
            json!({
                "op": "memo",
                "key": "git.branch",
                "path": p,
                "hash": "cafebabe87654321",
                "data": "memo-branch",
                "ttl": "30s"
            }),
        )
        .await
        .ok
    );

    let r = send(
        &mut s,
        json!({"op": "layers", "key": "git.branch", "path": p}),
    )
    .await;
    assert!(r.ok, "{:?}", r.error);
    let layers: Vec<beachcomber::cache::LayerRecord> =
        serde_json::from_value(r.data.unwrap()).unwrap();

    let memo = layers
        .iter()
        .find(|l| l.facet.as_deref() == Some("memo"))
        .expect("memo layer");
    let memo_cache = memo.cache.as_ref().expect("memo layer carries cache");
    assert_eq!(memo_cache["source"], json!("memo"));
    assert_eq!(memo_cache["hash"], json!("cafebabe87654321"));
    assert_eq!(memo_cache["poll"], json!({"interval": "30s", "count": 0}));

    let tpl_put = layers
        .iter()
        .find(|l| l.facet.as_deref() == Some("template") && l.label == "put")
        .expect("template put layer");
    let tpl_cache = tpl_put.cache.as_ref().expect("template put carries cache");
    assert_eq!(tpl_cache["source"], json!("put"));
    assert_eq!(tpl_cache["poll"], json!({"interval": "120s", "count": 0}));

    let data_put = layers
        .iter()
        .find(|l| l.facet.is_none() && l.label == "put")
        .expect("data put layer");
    let put_cache = data_put.cache.as_ref().expect("data put carries cache");
    assert_eq!(put_cache["source"], json!("put"));
    assert_eq!(put_cache["poll"], json!({"interval": "60s", "count": 0}));

    let source = layers
        .iter()
        .find(|l| l.facet.is_none() && l.label == "source(head)")
        .expect("source layer");
    let src_cache = source.cache.as_ref().expect("source carries cache");
    assert_eq!(src_cache["source"], json!("source(head)"));
    assert_eq!(src_cache["watch"], json!([".git/HEAD"]));
    assert_eq!(src_cache["executing"], json!(false));

    let cfg = layers
        .iter()
        .find(|l| l.label == "config(user.toml)")
        .expect("config layer");
    assert!(
        cfg.cache.is_none(),
        "static config seed omits cache: {cfg:?}"
    );

    handle.abort();
}
